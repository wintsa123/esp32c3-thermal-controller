//! BLE 分帧协议与 UART0 命令行解析（`protocol/README.md` 第「BLE 分帧」「UART0 救援」节）。
//!
//! 所有外部输入都不 panic：长度、顺序、类型错误一律返回 [`FrameError`]，
//! 任何错误都会清空未完成事务（协议要求「发生错误后应从头重试」）。

use crate::config::{ConfigError, OutputId};
use crate::fan_test::FanMode;
use crate::{CONTROL_MAX_BYTES, SCHEMA_VERSION, WIFI_MAX_BYTES};
use alloc::string::String;
use alloc::vec::Vec;
use heapless;
use serde::Deserialize;

/// 写事务起始片类型。
pub const WRITE_START: u8 = 0x01;
/// 写事务数据片类型。
pub const WRITE_DATA: u8 = 0x02;
/// 单字节快照命令。
pub const CMD_SNAPSHOT: u8 = 0x03;
/// 读响应：还有后续。
pub const READ_MORE: u8 = 0x04;
/// 读响应：末帧。
pub const READ_LAST: u8 = 0x05;
/// 单次 GATT 写载荷上限（默认 ATT MTU 23）。
pub const ATT_WRITE_MAX: usize = 20;
/// 单个读帧的最大 JSON 分片长度。
pub const CHUNK_MAX: usize = 19;

/// 分帧错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// 帧类型字节非法（或 JSON 不是合法 UTF-8）。
    BadType,
    /// 空帧。
    Empty,
    /// 单帧超过 20 字节，或声明长度超过特征上限。
    TooLong,
    /// 拼接长度与声明长度不符。
    LengthMismatch,
    /// 分片顺序错误（事务已完成又收到数据片）。
    OutOfOrder,
    /// 未收到 `0x01` 起始片。
    NotStarted,
    /// 帧结构长度错误（`0x01` 必须 3 字节，`0x02` 至少 2 字节）。
    BadLength,
}

/// 写事务进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteProgress {
    /// 还缺数据片。
    Incomplete,
    /// 事务完成，`message()` 可取到 JSON。
    Complete,
}

/// 逐片组装 `0x01 + len` / `0x02 + data` 写事务。
#[derive(Debug, Clone)]
pub struct WriteAssembler {
    max_len: usize,
    expected: Option<usize>,
    done: bool,
    buffer: Vec<u8>,
    message: Option<String>,
}

impl WriteAssembler {
    /// `max_len` 为对应特征的 JSON 上限（配置 4096、控制 256 等）。
    pub fn new(max_len: usize) -> Self {
        Self {
            max_len,
            expected: None,
            done: false,
            buffer: Vec::new(),
            message: None,
        }
    }

    /// 清空未完成事务（新事务开始、断连或安全状态丢失时调用）。
    pub fn reset(&mut self) {
        self.expected = None;
        self.done = false;
        self.buffer.clear();
        self.message = None;
    }

    /// 压入一片。任何错误都会顺带 `reset()`，客户端必须从头重试。
    pub fn push(&mut self, chunk: &[u8]) -> Result<WriteProgress, FrameError> {
        let Some(kind) = chunk.first().copied() else {
            return Err(FrameError::Empty);
        };
        if chunk.len() > ATT_WRITE_MAX {
            self.reset();
            return Err(FrameError::TooLong);
        }
        match kind {
            WRITE_START => {
                let [_, low, high] = chunk else {
                    self.reset();
                    return Err(FrameError::BadLength);
                };
                let declared = u16::from_le_bytes([*low, *high]) as usize;
                if declared == 0 {
                    self.reset();
                    return Err(FrameError::BadLength);
                }
                if declared > self.max_len {
                    self.reset();
                    return Err(FrameError::TooLong);
                }
                self.reset();
                self.expected = Some(declared);
                Ok(WriteProgress::Incomplete)
            }
            WRITE_DATA => {
                let Some(expected) = self.expected else {
                    return Err(FrameError::NotStarted);
                };
                if self.done {
                    self.reset();
                    return Err(FrameError::OutOfOrder);
                }
                if chunk.len() < 2 {
                    self.reset();
                    return Err(FrameError::BadLength);
                }
                let data = &chunk[1..];
                if self.buffer.len() + data.len() > expected {
                    self.reset();
                    return Err(FrameError::LengthMismatch);
                }
                self.buffer.extend_from_slice(data);
                if self.buffer.len() == expected {
                    match core::str::from_utf8(&self.buffer) {
                        Ok(text) => {
                            self.message = Some(String::from(text));
                            self.done = true;
                            Ok(WriteProgress::Complete)
                        }
                        Err(_) => {
                            // 非法 UTF-8 视为类型错误并清空。
                            self.reset();
                            Err(FrameError::BadType)
                        }
                    }
                } else {
                    Ok(WriteProgress::Incomplete)
                }
            }
            _ => {
                self.reset();
                Err(FrameError::BadType)
            }
        }
    }

    /// `Complete` 之后的 UTF-8 JSON。
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

/// 校验单字节快照命令 `0x03`（STATUS / 配置 / 状态读取前必须先建快照）。
pub fn check_snapshot(chunk: &[u8]) -> Result<(), FrameError> {
    match chunk {
        [] => Err(FrameError::Empty),
        [kind] => {
            if *kind == CMD_SNAPSHOT {
                Ok(())
            } else {
                Err(FrameError::BadType)
            }
        }
        _ => Err(FrameError::TooLong),
    }
}

/// 读分帧：返回 `(是否末帧, 本帧 JSON 分片)`；`offset` 越界返回 `None`。
///
/// 末帧为 `true` 表示响应类型是 `0x05`（`READ_LAST`），否则是 `0x04`（`READ_MORE`）。
pub fn read_frame(json: &[u8], offset: usize) -> Option<(bool, heapless::Vec<u8, CHUNK_MAX>)> {
    if offset >= json.len() {
        return None;
    }
    let remaining = &json[offset..];
    let take = if remaining.len() > CHUNK_MAX {
        CHUNK_MAX
    } else {
        remaining.len()
    };
    let frame = &remaining[..take];
    let last = take == remaining.len();
    let mut out = heapless::Vec::new();
    for byte in frame {
        if out.push(*byte).is_err() {
            return None;
        }
    }
    Some((last, out))
}

/// UART0 行命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UartCommand {
    /// 空行（忽略）。
    Empty,
    /// 进入 ROM 下载模式。
    Download,
    /// 语法或字符错误。
    Invalid,
}

/// 解析 UART0 ASCII 行命令：仅接受 CR/LF/CRLF 结尾、大小写敏感、不忽略空白。
///
/// - `""`、`"\r\n"`、`"\n"`、`"\r"` → [`UartCommand::Empty`]
/// - `"DOWNLOAD\r\n"` / `"DOWNLOAD\n"` / `"DOWNLOAD\r"` → [`UartCommand::Download`]
/// - 缺少终止符、大小写不符、含空白或非 ASCII → [`UartCommand::Invalid`]
pub fn parse_uart_line(line: &str) -> UartCommand {
    if line.is_empty() {
        return UartCommand::Empty;
    }
    let body = if let Some(rest) = line.strip_suffix("\r\n") {
        rest
    } else if let Some(rest) = line.strip_suffix('\n') {
        rest
    } else if let Some(rest) = line.strip_suffix('\r') {
        rest
    } else {
        return UartCommand::Invalid;
    };
    if !body.is_ascii() {
        return UartCommand::Invalid;
    }
    if body.is_empty() {
        return UartCommand::Empty;
    }
    if body == "DOWNLOAD" {
        UartCommand::Download
    } else {
        UartCommand::Invalid
    }
}

/// 下载命令成功应答（复位前确认，不代表已进入 ROM 下载模式）。
pub const UART_OK_DOWNLOAD: &str = "OK DOWNLOAD GPIO9=LOW RESET\r\n";
/// 语法或字符错误应答。
pub const UART_ERR_COMMAND: &str = "ERR COMMAND\r\n";
/// 命令合法但执行失败应答。
pub const UART_ERR_EXECUTION: &str = "ERR EXECUTION\r\n";

/// 设备名长度上限（UTF-8 字符数），与 `deviceName` 一致。
const CONTROL_NAME_MAX_CHARS: usize = 24;
/// SSID 长度上限（UTF-8 字节数）。
const SSID_MAX_BYTES: usize = 32;
/// WPA2-PSK 口令长度下限（字节）。
const PASSWORD_MIN_BYTES: usize = 8;
/// WPA2-PSK 口令长度上限（字节；`esp-radio` 的 `Password` 同样是 64 字节上限，
/// 这里取 63 以符合 WPA2-PSK 的规范长度）。
const PASSWORD_MAX_BYTES: usize = 63;

/// 定时重启周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebootMode {
    Daily,
    Weekly,
}

/// App 下发的定时重启设置。
///
/// 设备没有联网对时，也不假设存在 RTC：`delay_seconds` 是 App 按手机本地时间算出的
/// “距下一次应重启时刻的秒数”，设备只保存配置并按倒计时执行；到点重启后设备按
/// [`Self::interval_seconds`] 自动顺延下一周期。重新连接 App 时会重新校准倒计时。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebootSchedule {
    pub enabled: bool,
    pub mode: RebootMode,
    /// 0 = 周一 … 6 = 周日；daily 模式忽略该字段（仍会校验范围）。
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    /// 距下一次重启的秒数（1..=[`REBOOT_DELAY_MAX_SECONDS`]）。
    pub delay_seconds: u32,
}

impl RebootSchedule {
    /// 一个周期的秒数：每天 86 400，每周 604 800。
    pub fn interval_seconds(self) -> u32 {
        match self.mode {
            RebootMode::Daily => 86_400,
            RebootMode::Weekly => 604_800,
        }
    }
}

/// 允许的最大首次倒计时（14 天），大于一个周周期，给 App 计算下次触发留余量。
pub const REBOOT_DELAY_MAX_SECONDS: u32 = 1_209_600;

/// CONTROL 特征对象（`protocol/README.md` 第「控制对象」节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlOp {
    Rename(String),
    OtaAuthorize,
    WifiSetEnabled(bool),
    FanStart(FanMode, OutputId),
    FanStop,
    /// 立即重启设备（先 ACK，再结束运行记录并软复位）。
    Reboot,
    /// 保存定时重启设置并重新校准倒计时。
    SetRebootSchedule(RebootSchedule),
}

/// 以 op 选择严格信封，拒绝缺失、重复与多余字段。
#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields, rename_all_fields = "camelCase")]
enum ControlWire {
    #[serde(rename = "rename")]
    Rename { schema_version: u32, name: String },
    #[serde(rename = "ota.authorize")]
    OtaAuthorize { schema_version: u32 },
    #[serde(rename = "wifi.setEnabled")]
    WifiSetEnabled { schema_version: u32, enabled: bool },
    #[serde(rename = "fan.selfTest")]
    FanSelfTest {
        schema_version: u32,
        output: OutputId,
    },
    #[serde(rename = "fan.fullSpeed")]
    FanFullSpeed {
        schema_version: u32,
        output: OutputId,
    },
    #[serde(rename = "fan.stop")]
    FanStop { schema_version: u32 },
    #[serde(rename = "system.reboot")]
    Reboot { schema_version: u32 },
    #[serde(rename = "reboot.schedule")]
    RebootSchedule {
        schema_version: u32,
        enabled: bool,
        mode: RebootModeWire,
        weekday: u8,
        hour: u8,
        minute: u8,
        delay_seconds: u32,
    },
}

/// 定时重启周期的线上表示。
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RebootModeWire {
    Daily,
    Weekly,
}

impl From<RebootModeWire> for RebootMode {
    fn from(mode: RebootModeWire) -> Self {
        match mode {
            RebootModeWire::Daily => RebootMode::Daily,
            RebootModeWire::Weekly => RebootMode::Weekly,
        }
    }
}

/// 解析并完整校验 CONTROL 命令。
pub fn parse_control(json: &str) -> Result<ControlOp, ConfigError> {
    if json.len() > CONTROL_MAX_BYTES {
        return Err(ConfigError::ControlOp);
    }
    let (version, op) = match serde_json::from_str(json).map_err(|_| ConfigError::ControlOp)? {
        ControlWire::Rename {
            schema_version,
            name,
        } => (schema_version, ControlOp::Rename(name)),
        ControlWire::OtaAuthorize { schema_version } => (schema_version, ControlOp::OtaAuthorize),
        ControlWire::WifiSetEnabled {
            schema_version,
            enabled,
        } => (schema_version, ControlOp::WifiSetEnabled(enabled)),
        ControlWire::FanSelfTest {
            schema_version,
            output,
        } => (
            schema_version,
            ControlOp::FanStart(FanMode::SelfTest, output),
        ),
        ControlWire::FanFullSpeed {
            schema_version,
            output,
        } => (
            schema_version,
            ControlOp::FanStart(FanMode::FullSpeed, output),
        ),
        ControlWire::FanStop { schema_version } => (schema_version, ControlOp::FanStop),
        ControlWire::Reboot { schema_version } => (schema_version, ControlOp::Reboot),
        ControlWire::RebootSchedule {
            schema_version,
            enabled,
            mode,
            weekday,
            hour,
            minute,
            delay_seconds,
        } => (
            schema_version,
            ControlOp::SetRebootSchedule(RebootSchedule {
                enabled,
                mode: mode.into(),
                weekday,
                hour,
                minute,
                delay_seconds,
            }),
        ),
    };
    if version != SCHEMA_VERSION || matches!(op, ControlOp::FanStart(_, OutputId::Pump)) {
        return Err(ConfigError::ControlOp);
    }
    if let ControlOp::Rename(name) = &op {
        if !(1..=CONTROL_NAME_MAX_CHARS).contains(&name.chars().count()) {
            return Err(ConfigError::DeviceName);
        }
    }
    if let ControlOp::SetRebootSchedule(schedule) = &op {
        if schedule.weekday > 6
            || schedule.hour > 23
            || schedule.minute > 59
            || schedule.delay_seconds == 0
            || schedule.delay_seconds > REBOOT_DELAY_MAX_SECONDS
        {
            return Err(ConfigError::ControlOp);
        }
    }
    Ok(op)
}

/// Wi-Fi 凭据对象：`{"ssid":"...","password":"..."}`，无 `schemaVersion`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiCredentials {
    pub ssid: String,
    pub password: String,
}

/// Wi-Fi 凭据 JSON 形状：字段必须齐全、不允许未知字段（含 `schemaVersion`）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WifiCredentialsWire {
    ssid: String,
    password: String,
}

/// 解析 Wi-Fi 凭据对象。
///
/// 无 `schemaVersion` 字段；SSID 1..=32 个 UTF-8 字节；密码为空（开放网络）或
/// 8..=63 字节（WPA2-PSK 的合法长度）；整个 JSON 不超过 [`WIFI_MAX_BYTES`]；
/// 密码字段必须存在；未知字段整体拒绝。
///
/// 口令长度必须在**这里**就拦住：越界值如果放过去，`esp-radio` 的 `Password`
/// 转换会失败，无线任务会把 `StationConfig::default()`（空 SSID、开放网络）
/// 写进控制器，把已经连上的路由器配置覆盖掉。
pub fn parse_wifi_credentials(json: &str) -> Result<WifiCredentials, ConfigError> {
    if json.len() > WIFI_MAX_BYTES {
        return Err(ConfigError::WifiCredentials);
    }
    let wire: WifiCredentialsWire =
        serde_json::from_str(json).map_err(|_| ConfigError::WifiCredentials)?;
    let ssid_bytes = wire.ssid.as_bytes().len();
    if ssid_bytes == 0 || ssid_bytes > SSID_MAX_BYTES {
        return Err(ConfigError::WifiCredentials);
    }
    let password_bytes = wire.password.as_bytes().len();
    if password_bytes != 0 && !(PASSWORD_MIN_BYTES..=PASSWORD_MAX_BYTES).contains(&password_bytes) {
        return Err(ConfigError::WifiCredentials);
    }
    Ok(WifiCredentials {
        ssid: wire.ssid,
        password: wire.password,
    })
}
