//! BLE GATT peripheral：加密/bonding 的配置、Wi-Fi 配网、状态与控制特征。
//!
//! 对外行为严格对齐 `protocol/README.md`：
//! - 服务 `a34f0000-7b8c-4d1a-9e22-6f83e0d10000` 的业务特征全部要求加密（bonding 由此建立）；旧 WIFI 保留句柄但拒写。
//! - 不使用 GATT 通知 / CCCD；读取一律「先写单字节 `0x03` 建快照，再反复读」。
//! - 分帧全部走 `thermal_core::protocol`：`0x01 + u16 LE 长度` / `0x02 + 1..=19 字节`，
//!   读响应 `0x04`(有后续) / `0x05`(末帧) + 1..=19 字节。
//!
//! 本模块不做任何持久化：JSON 的校验/应用/保存由 [`BleHandlers`] 的实现（app 层）负责，
//! 且必须在写响应成功之前完成——「末片成功响应表示 JSON 已校验并应用/持久化」。

use alloc::string::String;
use alloc::vec::Vec;
use core::{cell::RefCell, num::NonZeroU128};

use bt_hci::{
    controller::ExternalController,
    param::{AddrKind, BdAddr},
};
use embassy_time::Instant;
use esp_bootloader_esp_idf::partitions::FlashStorage;
use esp_radio::ble::controller::BleConnector;
use heapless::Vec as HeaplessVec;
use thermal_core::protocol::{
    self, CMD_SNAPSHOT, FrameError, READ_LAST, READ_MORE, WriteAssembler, WriteProgress,
};
use thermal_core::{CONFIG_MAX_BYTES, CONTROL_MAX_BYTES, STATUS_MAX_BYTES, WIFI_MAX_BYTES};
use thermal_core::{config::OutputId, fan_test::FanMode};
use trouble_host::{
    att::{AttClient, AttReq},
    prelude::*,
};

use super::http::{OtaError, OtaUpdate};
use crate::store::Storage;
use thermal_core::{OTA_IMAGE_MAX_BYTES, status::OtaState};

// 默认不运行 BLE 的逐帧、配对与广播日志；仅排障固件恢复它们。
macro_rules! ble_trace {
    ($args:expr) => {
        if cfg!(feature = "ble-trace") {
            super::diag::push(format_args!("ble: {}", $args));
        }
    };
}

// UUID 常量：`#[gatt_service]` / `#[characteristic]` 宏只接受字符串字面量，
// 因此这些常量不参与宏展开，仅作为固件侧的可读清单（与 `protocol/README.md` 一致）。
/// 自定义 GATT 服务 UUID。
#[allow(dead_code)]
pub const SERVICE_UUID: &str = "a34f0000-7b8c-4d1a-9e22-6f83e0d10000";
/// 配置特征（读写，≤4096）。
#[allow(dead_code)]
pub const CONFIG_UUID: &str = "a34f0001-7b8c-4d1a-9e22-6f83e0d10000";
/// 占位：保持升级前后的 GATT 特征句柄稳定，不再接受家庭网络凭据。
#[allow(dead_code)]
pub const WIFI_UUID: &str = "a34f0002-7b8c-4d1a-9e22-6f83e0d10000";
/// 状态特征（读写，≤1024，仅接受单字节 `0x03` 快照）。
#[allow(dead_code)]
pub const STATUS_UUID: &str = "a34f0003-7b8c-4d1a-9e22-6f83e0d10000";
/// 控制特征（写，≤256，rename / wifi.setEnabled / ota.authorize）。
#[allow(dead_code)]
pub const CONTROL_UUID: &str = "a34f0004-7b8c-4d1a-9e22-6f83e0d10000";

// 251 字节 L2CAP 包，除去 L2CAP 头 4 字节与 ATT 写入头 3 字节。
const OTA_FRAME_MAX: usize = 244;
const OTA_RESPONSE_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(3);
const OTA_IDLE_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(30);

/// HCI 命令槽位（trouble-host 要求先包 `ExternalController`）。
pub const BLE_HCI_SLOTS: usize = 8;
/// 单连接、单通道、单广播集，最多保存四台手机的配对信息。
pub type Radio = ExternalController<BleConnector<'static>, BLE_HCI_SLOTS>;
const MAX_BONDS: usize = 4;
pub type Resources = HostResources<Radio, DefaultPacketPool, 1, 1, 1, MAX_BONDS>;

/// 广播中的设备名（`GapConfig` 上限 22 字节；更名由 CONTROL 特征在连接后完成）。
const ADVERTISED_NAME: &str = "ThermalCtl";

/// 特征角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// CONFIG：读写。
    Config,
    /// STATUS：读写（写仅接受单字节 `0x03`）。
    Status,
    /// CONTROL：只写。
    Control,
    /// HISTORY：写选择命令，读单路分片快照。
    History,
}

/// 一片 GATT 写的处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chunk {
    /// 还缺数据片，直接接受。
    Incomplete,
    /// 完整 JSON 就绪（尚未校验；由 app 层校验后决定是否接受）。
    Json(String),
    /// 单字节 `0x03`：为该特征建立读快照。
    Snapshot,
    HistorySnapshot(OutputId),
}

/// 单个特征的读/写会话状态。
#[derive(Debug)]
pub struct Channel {
    assembler: WriteAssembler,
    snapshot: Vec<u8>,
    offset: usize,
}

impl Channel {
    /// `max_len` 取对应特征上限（4096/256/1024/256），由 `WriteAssembler` 强制执行。
    pub fn new(max_len: usize) -> Self {
        Self {
            assembler: WriteAssembler::new(max_len),
            snapshot: Vec::new(),
            offset: 0,
        }
    }

    /// 清除未完成事务与快照（新事务、断连或安全状态丢失时调用）。
    pub fn reset(&mut self) {
        self.assembler.reset();
        self.snapshot = Vec::new();
        self.offset = 0;
    }

    /// 压入一片写数据。错误一律先清空事务（客户端必须从头重试）。
    pub fn on_write(&mut self, chunk: &[u8]) -> Result<Chunk, FrameError> {
        // 单字节快照命令 `0x03`：读写特征共用的读前动作。
        if chunk.len() == 1 && chunk[0] == CMD_SNAPSHOT {
            self.assembler.reset();
            return Ok(Chunk::Snapshot);
        }
        match self.assembler.push(chunk)? {
            WriteProgress::Incomplete => Ok(Chunk::Incomplete),
            WriteProgress::Complete => {
                let json = self.assembler.message().ok_or(FrameError::OutOfOrder)?;
                Ok(Chunk::Json(String::from(json)))
            }
        }
    }

    /// 建立读快照（`0x03` 之后）。
    pub fn begin_snapshot(&mut self, json: String) {
        self.snapshot = json.into_bytes();
        self.offset = 0;
    }

    /// 取下一帧：`0x04`/`0x05` + 1..=19 字节；快照读完返回 `None`。
    pub fn next_frame(&mut self) -> Option<HeaplessVec<u8, 20>> {
        let (last, payload) = protocol::read_frame(&self.snapshot, self.offset)?;
        self.offset += payload.len();
        let mut frame: HeaplessVec<u8, 20> = HeaplessVec::new();
        frame.push(if last { READ_LAST } else { READ_MORE }).ok()?;
        frame.extend_from_slice(&payload).ok()?;
        if last {
            self.snapshot = Vec::new();
            self.offset = 0;
        }
        Some(frame)
    }
}

/// 分帧 JSON 特征的会话状态。
#[derive(Debug)]
pub struct Sessions {
    /// CONFIG。
    pub config: Channel,
    /// STATUS。
    pub status: Channel,
    /// CONTROL。
    pub control: Channel,
    pub history: Channel,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::new()
    }
}

impl Sessions {
    /// 按协议上限建立会话；HISTORY 不接收分帧写。
    pub fn new() -> Self {
        Self {
            config: Channel::new(CONFIG_MAX_BYTES),
            status: Channel::new(STATUS_MAX_BYTES),
            control: Channel::new(CONTROL_MAX_BYTES),
            history: Channel::new(0),
        }
    }

    /// 取某个角色的会话。
    pub fn channel(&mut self, role: Role) -> &mut Channel {
        match role {
            Role::Config => &mut self.config,
            Role::Status => &mut self.status,
            Role::Control => &mut self.control,
            Role::History => &mut self.history,
        }
    }

    /// 断连或安全状态丢失时清空全部未完成事务（协议要求）。
    pub fn reset_all(&mut self) {
        self.config.reset();
        self.status.reset();
        self.control.reset();
        self.history.reset();
    }
}

/// BLE 侧动作：由 app 层实现（校验、应用、持久化、随机数与令牌签发）。
pub trait BleHandlers {
    /// 读取配置 JSON（CONFIG 特征的读快照）。
    fn config_json(&mut self) -> Result<String, ()>;
    /// 校验并应用/持久化配置 JSON；`Err` 会让写请求被拒绝。
    fn apply_config(&mut self, json: &str) -> Result<(), ()>;
    /// 读取状态 JSON（STATUS 特征的读快照）。
    fn status_json(&mut self) -> Result<String, ()>;
    fn history_json(&mut self, output: OutputId) -> Result<String, ()>;
    fn start_fan(&mut self, mode: FanMode, output: OutputId) -> Result<(), ()>;
    fn stop_fan(&mut self);
    /// 设备重命名。
    fn rename(&mut self, name: &str) -> Result<(), ()>;
    /// 接收 ESP 热点开关请求；是否实际启动由状态快照报告。
    fn set_wifi_enabled(&mut self, enabled: bool) -> Result<(), ()>;
    /// 签发一次性 HTTP OTA 上传令牌。
    fn authorize_ota(&mut self) -> Result<(), ()>;
    /// 立即重启设备（先 ACK，再由主循环结束记录并复位）。
    fn reboot(&mut self) -> Result<(), ()>;
    /// 保存定时重启设置并请求主循环重新校准倒计时。
    fn set_reboot_schedule(&mut self, schedule: thermal_core::protocol::RebootSchedule) -> Result<(), ()>;
    /// 复位前请求立即结束运行记录（落盘 + 关闭检查点；默认无操作）。
    fn request_records_finish(&mut self) {}
}

/// GATT 服务定义。
///
/// 全部特征 `permissions(encrypted)`：读取与写入都要求已加密链路（配对后建立 bonding）。
/// 不使用 notify/indicate，因此不会生成 CCCD（符合「不使用 GATT 通知」）。
#[gatt_service(uuid = "a34f0000-7b8c-4d1a-9e22-6f83e0d10000")]
pub struct ThermalService {
    /// CONFIG：读写，≤4096。
    ///
    /// 值类型用字节向量而不是字符串：读响应是二进制分片帧（`0x04/0x05 + 载荷`），
    /// 而设备名允许中文，分片处可能切断多字节 UTF-8 序列，字符串会拒绝这类字节。
    #[characteristic(
        uuid = "a34f0001-7b8c-4d1a-9e22-6f83e0d10000",
        read,
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, CONFIG_MAX_BYTES>::new()
    )]
    config: HeaplessVec<u8, CONFIG_MAX_BYTES>,
    /// WIFI：写，≤256。
    #[characteristic(
        uuid = "a34f0002-7b8c-4d1a-9e22-6f83e0d10000",
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, WIFI_MAX_BYTES>::new()
    )]
    wifi: HeaplessVec<u8, WIFI_MAX_BYTES>,
    /// STATUS：读写，≤1024。
    #[characteristic(
        uuid = "a34f0003-7b8c-4d1a-9e22-6f83e0d10000",
        read,
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, STATUS_MAX_BYTES>::new()
    )]
    status: HeaplessVec<u8, STATUS_MAX_BYTES>,
    /// CONTROL：写，≤256。
    #[characteristic(
        uuid = "a34f0004-7b8c-4d1a-9e22-6f83e0d10000",
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, CONTROL_MAX_BYTES>::new()
    )]
    control: HeaplessVec<u8, CONTROL_MAX_BYTES>,
    /// OTA：加密的二进制写请求（不支持 Write Without Response）。
    #[characteristic(
        uuid = "a34f0005-7b8c-4d1a-9e22-6f83e0d10000",
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, OTA_FRAME_MAX>::new()
    )]
    ota: HeaplessVec<u8, OTA_FRAME_MAX>,
    /// HISTORY：追加在旧特征之后；属性容量是一帧，不是整个快照。
    #[characteristic(
        uuid = "a34f0006-7b8c-4d1a-9e22-6f83e0d10000",
        read,
        write,
        permissions(encrypted),
        value = HeaplessVec::<u8, 20>::new()
    )]
    history: HeaplessVec<u8, 20>,
}

/// GATT 服务端（含 GAP 服务）。
#[gatt_server]
pub struct ThermalServer {
    /// 温控器自定义服务。
    thermal: ThermalService,
}

/// 协议服务 UUID `a34f0000-7b8c-4d1a-9e22-6f83e0d10000` 的 128 位小端字节序。
///
/// BLE 广播里的 128 位 UUID 按小端传输（与 `protocol/README.md` 里的大端书写顺序相反）。
const SERVICE_UUID_LE: [u8; 16] = [
    0x00, 0x00, 0xd1, 0xe0, 0x83, 0x6f, 0x22, 0x9e, 0x1a, 0x4d, 0x8c, 0x7b, 0x00, 0x00, 0x4f, 0xa3,
];

/// 广播数据：**Flags 结构 + 128 位服务 UUID**，共 21 字节。
///
/// 三件事缺一不可：
///
/// 1. **Flags 必须放在第一项**：trouble-host 0.7 的 `Advertisement::is_valid()` 对可连接广播
///    强制要求 `adv_data[0] == 2 && adv_data[1] == 0x01 && (adv_data[2] & BR_EDR_NOT_SUPPORTED) != 0`，
///    否则 `advertise()` 立即返回 `Error::InvalidValue`。之前把设备名放在第一项，导致广播
///    永远起不来（调用处只是静默重试），手机两端都搜不到设备。
/// 2. **服务 UUID 必须留在广播包（而不是扫描响应）里**：Android
///    `ScanFilter.setServiceUuid` / iOS `scanForPeripherals(withServices:)` 都按广播包过滤。
/// 3. 设备名放**扫描响应**（`encode_scan_data`）：三个结构加起来会超过 31 字节的
///    legacy 广播上限（3 + 12 + 18 = 33），而扫描响应允许最多 31 字节。
fn encode_adv_data(out: &mut [u8; 31]) -> usize {
    // Flags：LE General Discoverable Mode | BR/EDR Not Supported
    out[0] = 2;
    out[1] = 0x01;
    out[2] = 0x06;
    // 128 位服务 UUID（完整列表）
    out[3] = 17;
    out[4] = 0x07;
    out[5..21].copy_from_slice(&SERVICE_UUID_LE);
    // 与 trouble-host 的 `Advertisement::is_valid()` 同一判据；改这段必须确认仍能通过校验。
    debug_assert!(out[0] == 2 && out[1] == 0x01 && (out[2] & 0x04) != 0);
    21
}

/// 扫描响应数据：完整本地名（AD 结构 `len | 0x09 | name`）。
///
/// `ConnectableScannableUndirected` 会被动响应扫描请求并返回这段数据，手机因此能从
/// 扫描响应里拿到设备名（Android `ScanRecord.getDeviceName()`、iOS `kCBAdvDataLocalName`）。
fn encode_scan_data(name: &str, out: &mut [u8; 31]) -> usize {
    let bytes = name.as_bytes();
    let take = bytes.len().min(out.len() - 2);
    out[0] = (take + 1) as u8;
    out[1] = 0x09;
    out[2..2 + take].copy_from_slice(&bytes[..take]);
    take + 2
}

/// 把 handle 映射到特征角色。
fn role_of(server: &ThermalServer<'_>, handle: u16) -> Option<Role> {
    if handle == server.thermal.config.handle {
        Some(Role::Config)
    } else if handle == server.thermal.status.handle {
        Some(Role::Status)
    } else if handle == server.thermal.control.handle {
        Some(Role::Control)
    } else if handle == server.thermal.history.handle {
        Some(Role::History)
    } else {
        None
    }
}

/// 把一帧读响应写进对应特征的属性值，供属性服务器应答读取。
///
/// 只写特征（WIFI / CONTROL）没有读快照，返回 `false`。
fn store_frame(server: &ThermalServer<'_>, role: Role, frame: &[u8]) -> bool {
    match role {
        Role::Config => {
            let mut value = HeaplessVec::<u8, CONFIG_MAX_BYTES>::new();
            value.extend_from_slice(frame).is_ok()
                && server.thermal.config.set(server, &value).is_ok()
        }
        Role::Status => {
            let mut value = HeaplessVec::<u8, STATUS_MAX_BYTES>::new();
            value.extend_from_slice(frame).is_ok()
                && server.thermal.status.set(server, &value).is_ok()
        }
        Role::History => {
            let mut value = HeaplessVec::<u8, 20>::new();
            value.extend_from_slice(frame).is_ok()
                && server.thermal.history.set(server, &value).is_ok()
        }
        Role::Control => false,
    }
}

/// 写事务完成后的语义动作；`Ok` 表示接受该写请求。
fn commit(
    handlers: &mut dyn BleHandlers,
    sessions: &mut Sessions,
    role: Role,
    chunk: Chunk,
) -> Result<(), ()> {
    match chunk {
        Chunk::HistorySnapshot(output) => {
            sessions
                .history
                .begin_snapshot(handlers.history_json(output)?);
            Ok(())
        }
        Chunk::Incomplete => Ok(()),
        Chunk::Json(json) => match role {
            Role::Config => handlers.apply_config(&json),
            Role::Control => match protocol::parse_control(&json) {
                Ok(protocol::ControlOp::Rename(name)) => handlers.rename(&name),
                Ok(protocol::ControlOp::OtaAuthorize) => handlers.authorize_ota(),
                Ok(protocol::ControlOp::WifiSetEnabled(enabled)) => {
                    handlers.set_wifi_enabled(enabled)
                }
                Ok(protocol::ControlOp::FanStart(mode, output)) => handlers.start_fan(mode, output),
                Ok(protocol::ControlOp::FanStop) => {
                    handlers.stop_fan();
                    Ok(())
                }
                Ok(protocol::ControlOp::Reboot) => handlers.reboot(),
                Ok(protocol::ControlOp::SetRebootSchedule(schedule)) => {
                    handlers.set_reboot_schedule(schedule)
                }
                Err(_) => Err(()),
            },
            // STATUS 只接受单字节 0x03，收到 JSON 一律拒绝。
            Role::Status | Role::History => Err(()),
        },
        Chunk::Snapshot => {
            let json = match role {
                Role::Config => handlers.config_json()?,
                Role::Status => handlers.status_json()?,
                // 只写特征不存在快照读取。
                Role::Control | Role::History => return Err(()),
            };
            ble_trace!(format_args!("快照 {:?} 就绪 {} 字节", role, json.len()));
            sessions.channel(role).begin_snapshot(json);
            Ok(())
        }
    }
}

/// 处理单个 GATT 事件。
async fn service_event(
    handlers: &mut dyn BleHandlers,
    server: &ThermalServer<'_>,
    sessions: &mut Sessions,
    ota: &mut BleUpload<'_>,
    event: GattEvent<'_, '_, DefaultPacketPool>,
) {
    match event {
        GattEvent::Read(read) => {
            // 不属于我们四个特征的读请求（标准 GAP Device Name `0x2A00`、Appearance、
            // 特征声明等）必须**交给属性服务器**按库的默认逻辑应答。
            // 早前这里一律 `reject(INVALID_HANDLE)`，导致手机/调试工具永远读不到设备名。
            let Some(role) = role_of(server, read.handle()) else {
                if let Ok(reply) = read.accept() {
                    reply.send().await;
                }
                return;
            };

            // ATT 长读（Read Blob，offset>0）会打乱"每片重读一次"的快照流：
            // 它会消费掉一个分片却按对端给的 offset 去切片，双方都拿不到正确数据。
            // 协议规定每个分片都是一次独立读，因此这里直接拒绝偏移读。
            if let AttClient::Request(AttReq::ReadBlob { offset, .. }) = read.payload().incoming() {
                if offset != 0 {
                    ble_trace!(format_args!("读 {:?} 拒绝偏移读 offset={}", role, offset));
                    if let Ok(reply) = read.reject(AttErrorCode::INVALID_OFFSET) {
                        reply.send().await;
                    }
                    return;
                }
            }

            match sessions.channel(role).next_frame() {
                Some(bytes) => {
                    let len = bytes.len();
                    // 把这一帧写进特征值，再由**属性服务器**按协商 MTU 正常应答读取。
                    //
                    // 不能用 `ReadEvent::accept_unprocessed()`：它按缓冲区长度（251 字节帧池）
                    // 而不是数据长度去切 `data.as_gatt()`，短于该长度的帧会直接越界 panic。
                    if store_frame(server, role, &bytes) {
                        match read.accept() {
                            Ok(reply) => {
                                ble_trace!(format_args!("读 {:?} 应答 {} 字节", role, len));
                                reply.send().await;
                            }
                            Err(error) => {
                                ble_trace!(format_args!("读 {:?} 应答失败: {:?}", role, error))
                            }
                        }
                    } else {
                        ble_trace!(format_args!("读 {:?} 无法写入特征值", role));
                        if let Ok(reply) = read.reject(AttErrorCode::UNLIKELY_ERROR) {
                            reply.send().await;
                        }
                    }
                }
                None => {
                    // 未先写 0x03 建快照，或快照已读完。
                    // 用 `VALUE_NOT_ALLOWED` 而不是 `INVALID_HANDLE`：handle 是合法的，
                    // 只是当前不可读；否则部分手机栈会把该特征当成"不存在"永久隐藏。
                    ble_trace!(format_args!("读 {:?} 拒绝（无快照/已读完）", role));
                    if let Ok(reply) = read.reject(AttErrorCode::VALUE_NOT_ALLOWED) {
                        reply.send().await;
                    }
                }
            }
        }
        GattEvent::Write(write) => {
            let handle = write.handle();
            if handle == server.thermal.wifi.handle {
                if let Ok(reply) = write.reject(AttErrorCode::WRITE_NOT_PERMITTED) {
                    reply.send().await;
                }
                return;
            }
            if handle == server.thermal.ota.handle {
                // 不把镜像块保存到 GATT 属性值中，也不处理不带应答的写命令。
                if !matches!(
                    write.payload().incoming(),
                    AttClient::Request(AttReq::Write { .. })
                ) {
                    ble_trace!(format_args!("OTA 写被拒：不支持无应答写"));
                    let _ = write.reject(AttErrorCode::WRITE_NOT_PERMITTED);
                    return;
                }
                let result = write.with_data(|_, data| ota.write_frame(data, Instant::now()));
                match result {
                    Ok(committed) => {
                        if let Ok(reply) = write.accept_unprocessed() {
                            let _ = embassy_time::with_timeout(OTA_RESPONSE_TIMEOUT, reply.send())
                                .await;
                        }
                        if committed {
                            ota.update.schedule_reboot();
                        }
                    }
                    Err(code) => {
                        ble_trace!(format_args!("OTA 写被拒：{:?}", code));
                        if let Ok(reply) = write.reject(code) {
                            reply.send().await;
                        }
                    }
                }
                return;
            }
            let Some(role) = role_of(server, handle) else {
                if let Ok(reply) = write.reject(AttErrorCode::INVALID_HANDLE) {
                    reply.send().await;
                }
                return;
            };

            // 先取出本片数据与分帧结果，再决定 accept/reject。
            let mut oversize = false;
            let mut parsed: Option<Result<Chunk, FrameError>> = None;
            write.with_data(|offset, data| {
                oversize = data.len() > protocol::ATT_WRITE_MAX;
                parsed = Some(if role == Role::History {
                    match (offset, data) {
                        (0, [CMD_SNAPSHOT, index]) => OutputId::ALL
                            .get(usize::from(*index))
                            .copied()
                            .map(Chunk::HistorySnapshot)
                            .ok_or(FrameError::OutOfOrder),
                        _ => Err(FrameError::OutOfOrder),
                    }
                } else {
                    sessions.channel(role).on_write(data)
                });
            });

            if oversize {
                ble_trace!(format_args!("写 {:?} 超长被拒", role));
                sessions.channel(role).reset();
                if let Ok(reply) = write.reject(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH) {
                    reply.send().await;
                }
                return;
            }

            let accepted = match parsed {
                // 长度、分片顺序、类型错误一律拒绝并清空事务。
                Some(Ok(chunk)) => commit(handlers, sessions, role, chunk),
                Some(Err(_)) | None => Err(()),
            };

            if accepted.is_ok() {
                ble_trace!(format_args!("写 {:?} 接受", role));
                if let Ok(reply) = write.accept() {
                    reply.send().await;
                }
            } else {
                ble_trace!(format_args!("写 {:?} 拒绝（帧/内容不合法）", role));
                sessions.channel(role).reset();
                if let Ok(reply) = write.reject(AttErrorCode::VALUE_NOT_ALLOWED) {
                    reply.send().await;
                }
            }
        }
        other => {
            if let Ok(reply) = other.accept() {
                reply.send().await;
            }
        }
    }
}

struct Transfer {
    expected: u32,
    received: u32,
    progress: u8,
    deadline: Instant,
}

struct BleUpload<'a> {
    update: &'a mut dyn OtaUpdate,
    transfer: Option<Transfer>,
}

impl BleUpload<'_> {
    /// 返回 `true` 表示已切槽；由调用处先发送 GATT 应答，再安排复位。
    fn write_frame(&mut self, frame: &[u8], now: Instant) -> Result<bool, AttErrorCode> {
        if self
            .transfer
            .as_ref()
            .is_some_and(|transfer| now >= transfer.deadline)
        {
            self.abort("ota_timeout");
        }
        if frame.len() > OTA_FRAME_MAX {
            return Err(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH);
        }
        match frame {
            [0x01, a, b, c, d] => {
                let expected = u32::from_le_bytes([*a, *b, *c, *d]);
                if expected == 0 || expected > OTA_IMAGE_MAX_BYTES || self.transfer.is_some() {
                    return Err(AttErrorCode::VALUE_NOT_ALLOWED);
                }
                match self.update.begin(expected) {
                    Ok(()) => {}
                    Err(OtaError::Busy) => return Err(AttErrorCode::VALUE_NOT_ALLOWED),
                    Err(_) => {
                        self.update.set_state(OtaState::Failed, 0, Some("ota_slot"));
                        return Err(AttErrorCode::UNLIKELY_ERROR);
                    }
                }
                self.transfer = Some(Transfer {
                    expected,
                    received: 0,
                    progress: 0,
                    deadline: now + OTA_IDLE_TIMEOUT,
                });
                Ok(false)
            }
            [0x02, data @ ..] if !data.is_empty() => {
                let transfer = self
                    .transfer
                    .as_mut()
                    .ok_or(AttErrorCode::VALUE_NOT_ALLOWED)?;
                let received = transfer.received + data.len() as u32;
                if received > transfer.expected {
                    self.abort("ota_length");
                    return Err(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH);
                }
                if let Err(error) = self.update.write(data) {
                    self.abort("ota_rejected");
                    return Err(ota_att_error(error));
                }
                transfer.received = received;
                transfer.deadline = now + OTA_IDLE_TIMEOUT;
                let progress = (received * 100 / transfer.expected) as u8;
                if progress != transfer.progress {
                    transfer.progress = progress;
                    self.update.set_state(OtaState::Receiving, progress, None);
                }
                Ok(false)
            }
            [0x03] => {
                let transfer = self
                    .transfer
                    .as_ref()
                    .ok_or(AttErrorCode::VALUE_NOT_ALLOWED)?;
                if transfer.received != transfer.expected {
                    self.abort("ota_length");
                    return Err(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH);
                }
                self.update.set_state(OtaState::Verifying, 100, None);
                match self.update.finish() {
                    Ok(()) => {
                        self.transfer = None;
                        self.update.set_state(OtaState::Applying, 100, None);
                        Ok(true)
                    }
                    Err(error) => {
                        self.abort("ota_rejected");
                        Err(ota_att_error(error))
                    }
                }
            }
            [0x04] => {
                self.abort("ota_aborted");
                Ok(false)
            }
            _ => Err(AttErrorCode::VALUE_NOT_ALLOWED),
        }
    }

    fn abort(&mut self, reason: &str) {
        // 只清理本 BLE 连接的事务，不改动 HTTP 会话或已切槽的结果。
        if self.transfer.take().is_some() {
            self.update.abort();
            self.update.set_state(OtaState::Failed, 0, Some(reason));
        }
    }
}

fn ota_att_error(error: OtaError) -> AttErrorCode {
    match error {
        OtaError::NotImage | OtaError::Busy => AttErrorCode::VALUE_NOT_ALLOWED,
        OtaError::Write => AttErrorCode::UNLIKELY_ERROR,
    }
}

// 固定格式：版本字节 + 最多四条 `安全等级 | 地址类型 | 地址[6] | LTK[16] | IRK[16]`。
const BOND_VERSION: u8 = 1;
const BOND_BYTES: usize = 40;
const BOND_SNAPSHOT_MAX: usize = 1 + MAX_BONDS * BOND_BYTES;

pub struct BondStore<'a, 'd> {
    storage: Option<&'a Storage>,
    flash: &'a RefCell<FlashStorage<'d>>,
}

impl<'a, 'd> BondStore<'a, 'd> {
    pub fn new(storage: Option<&'a Storage>, flash: &'a RefCell<FlashStorage<'d>>) -> Self {
        Self { storage, flash }
    }

    fn load(&self) -> Option<Vec<u8>> {
        self.storage?
            .load_ble_bonds(&mut self.flash.borrow_mut(), BOND_SNAPSHOT_MAX)
    }

    fn save(&self, snapshot: &[u8]) -> bool {
        self.storage.is_some_and(|storage| {
            storage
                .save_ble_bonds(&mut self.flash.borrow_mut(), snapshot)
                .is_ok()
        })
    }
}

fn encode_bond(bond: &BondInformation) -> Option<[u8; BOND_BYTES]> {
    if !bond.is_bonded || bond.ediv != 0 || bond.rand != [0; 8] || bond.encryption_key_len != 16 {
        return None;
    }
    let mut out = [0; BOND_BYTES];
    out[0] = match bond.security_level {
        SecurityLevel::Encrypted => 1,
        SecurityLevel::EncryptedAuthenticated => 2,
        SecurityLevel::NoEncryption => return None,
    };
    out[1] = bond.identity.addr.kind.as_raw() & 1;
    out[2..8].copy_from_slice(bond.identity.addr.addr.raw());
    out[8..24].copy_from_slice(&bond.ltk.0.to_le_bytes());
    if let Some(irk) = bond.identity.irk {
        out[24..40].copy_from_slice(&irk.0.get().to_le_bytes());
    }
    Some(out)
}

fn decode_bond(bytes: &[u8]) -> Option<BondInformation> {
    if bytes.len() != BOND_BYTES || bytes[1] > 1 {
        return None;
    }
    let security_level = match bytes[0] {
        1 => SecurityLevel::Encrypted,
        2 => SecurityLevel::EncryptedAuthenticated,
        _ => return None,
    };
    let identity = Identity {
        addr: Address::new(
            AddrKind::new(bytes[1]),
            BdAddr::new(bytes[2..8].try_into().ok()?),
        ),
        irk: NonZeroU128::new(u128::from_le_bytes(bytes[24..40].try_into().ok()?))
            .map(IdentityResolvingKey),
    };
    let ltk = LongTermKey(u128::from_le_bytes(bytes[8..24].try_into().ok()?));
    Some(BondInformation::new(identity, ltk, security_level, true))
}

/// BLE 常驻任务：广播 → 连接 → 处理 GATT 事件 → 断连重来。
///
/// `radio` 必须是 `ExternalController<BleConnector, _>`：esp-radio 的 `BleConnector`
/// 需要包一层才满足 trouble-host 的 `Controller` bound。
pub async fn run(
    handlers: &mut dyn BleHandlers,
    update: &mut dyn OtaUpdate,
    bonds: BondStore<'_, '_>,
    radio: Radio,
    resources: &mut Resources,
) -> ! {
    let stack = trouble_host::new(radio, resources)
        // 设备无显示屏/键盘：Just Works 配对，仍然得到加密链路 + bonding。
        .set_io_capabilities(IoCapabilities::NoInputNoOutput)
        // 拒绝 legacy pairing：只允许 LE Secure Connections（需要 trouble-host 的
        // `legacy-pairing` feature 才会编译出该 API）。
        .set_secure_connections_only(true)
        .build();

    // 不改变控制器原有 public address；在广播前恢复手机身份与密钥。
    let mut saved_bonds = bonds.load().unwrap_or_default();
    if saved_bonds.first() == Some(&BOND_VERSION) && (saved_bonds.len() - 1) % BOND_BYTES == 0 {
        for bond in saved_bonds[1..]
            .chunks_exact(BOND_BYTES)
            .filter_map(decode_bond)
        {
            let _ = stack.add_bond_information(bond);
        }
    }

    let server = ThermalServer::new_with_config(GapConfig::default(ADVERTISED_NAME));

    let mut peripheral = stack.peripheral();
    let mut runner = stack.runner();
    let mut sessions = Sessions::new();
    let mut ota = BleUpload {
        update,
        transfer: None,
    };
    let mut adv_data = [0u8; 31];
    let adv_len = encode_adv_data(&mut adv_data);
    let mut scan_data = [0u8; 31];
    let scan_len = encode_scan_data(ADVERTISED_NAME, &mut scan_data);

    let event_loop = async {
        let Ok(server) = server else {
            ble_trace!(format_args!("GATT server 构造失败"));
            loop {
                embassy_time::Timer::after(embassy_time::Duration::from_secs(3600)).await;
            }
        };
        // 广播失败会每 1 秒重试一次，只记前几条，避免刷屏。
        let mut adv_failures: u32 = 0;
        loop {
            let advertiser = match peripheral
                .advertise(
                    &AdvertisementParameters::default(),
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv_data[..adv_len],
                        scan_data: &scan_data[..scan_len],
                    },
                )
                .await
            {
                Ok(advertiser) => {
                    if adv_failures == 0 {
                        ble_trace!(format_args!("广播已启动 adv={} scan={}", adv_len, scan_len));
                    }
                    advertiser
                }
                Err(error) => {
                    adv_failures = adv_failures.saturating_add(1);
                    if adv_failures <= 3 {
                        ble_trace!(format_args!("广播失败({}): {:?}", adv_failures, error));
                    }
                    embassy_time::Timer::after(embassy_time::Duration::from_secs(1)).await;
                    continue;
                }
            };

            let connection = match advertiser.accept().await {
                Ok(connection) => connection,
                Err(error) => {
                    ble_trace!(format_args!("accept 失败: {:?}", error));
                    continue;
                }
            };
            ble_trace!(format_args!("已连接"));

            // TrouBLE 0.7 默认不交换 bond；必须在 Android 发起 SMP 配对前开启。
            // 失败不再直接断链（那会让对端只看到"连上又被踢"），记录后继续。
            if let Err(error) = connection.set_bondable(true) {
                ble_trace!(format_args!("set_bondable 失败: {:?}", error));
            }
            let gatt = match connection.with_attribute_server(&server) {
                Ok(gatt) => gatt,
                Err(error) => {
                    ble_trace!(format_args!("挂载 GATT server 失败: {:?}", error));
                    continue;
                }
            };
            ble_trace!(format_args!("GATT 就绪，等待读写"));

            // 主动发起 SMP Security Request。
            //
            // `permissions(encrypted)` 只让属性访问在链路未加密时返回
            // `INSUFFICIENT_AUTHENTICATION`，**不会**自动触发配对；只靠对端主动发起时，
            // 会出现"连上了但所有特征都读不了"的现场（尤其手机侧已有旧 bond、
            // 或系统栈不再自动重新配对）。这里推它一把：已 bond 时直接开始加密，
            // 未 bond 时开始配对。
            if let Err(error) = gatt.raw().request_security() {
                ble_trace!(format_args!("request_security 失败: {:?}", error));
            }

            // 新连接：清空可能残留的事务。
            sessions.reset_all();

            loop {
                if ota
                    .transfer
                    .as_ref()
                    .is_some_and(|transfer| Instant::now() >= transfer.deadline)
                {
                    ota.abort("ota_timeout");
                }
                let event = if let Some(transfer) = &ota.transfer {
                    // STATUS 轮询不计入上传活动，避免中断后的连接一直占住 OTA 槽。
                    match embassy_time::with_deadline(transfer.deadline, gatt.next()).await {
                        Ok(event) => event,
                        Err(_) => {
                            ota.abort("ota_timeout");
                            continue;
                        }
                    }
                } else {
                    gatt.next().await
                };
                match event {
                    GattConnectionEvent::Disconnected { reason } => {
                        ble_trace!(format_args!("对端断开: {:?}", reason));
                        break;
                    }
                    GattConnectionEvent::Gatt { event } => {
                        service_event(handlers, &server, &mut sessions, &mut ota, event).await;
                    }
                    GattConnectionEvent::PairingFailed(error) => {
                        ble_trace!(format_args!("配对失败: {:?}", error));
                    }
                    GattConnectionEvent::Encrypted { .. } => {
                        ble_trace!(format_args!("链路已加密"));
                    }
                    GattConnectionEvent::PairingComplete { bond, .. } => {
                        ble_trace!(format_args!("配对完成 bond={}", bond.is_some()));
                        if let Some(_) = bond {
                            let mut snapshot = HeaplessVec::<u8, BOND_SNAPSHOT_MAX>::new();
                            let _ = snapshot.push(BOND_VERSION);
                            stack.with_bond_information(|peers| {
                                for record in peers.iter().filter_map(encode_bond) {
                                    let _ = snapshot.extend_from_slice(&record);
                                }
                            });
                            if snapshot.as_slice() != saved_bonds && bonds.save(&snapshot) {
                                saved_bonds = snapshot.as_slice().to_vec();
                            }
                        }
                    }
                    _ => {}
                }
            }

            // 断连清除未完成事务，包括已经开始写入但未切槽的镜像。
            handlers.stop_fan();
            ota.abort("ota_disconnected");
            sessions.reset_all();
        }
    };

    // host runner 必须与事件循环一起被轮询。
    let (_, runner_result) = embassy_futures::join::join(event_loop, runner.run()).await;
    // runner 一旦结束，原有的广播/连接状态机就再也拿不到 HCI 完成事件：
    // 表现为"蓝牙凭空消失"且没有任何其它迹象。记录原因后软复位自愈
    // （安全默认会重新把负载断电，重启代价很小）。
    ble_trace!(format_args!("BLE host runner 退出: {:?}", runner_result));
    // 复位前请求结束运行记录（下面的 100 ms 让出足够时间给主循环落盘）。
    handlers.request_records_finish();
    embassy_time::Timer::after(embassy_time::Duration::from_millis(100)).await;
    esp_hal::system::software_reset()
}
