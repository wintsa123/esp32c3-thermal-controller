# 固件内部接口（冻结契约 v1）

本文件是 `thermal-core` 与 `thermal-controller` 之间的接口契约，也是各模块实现者的唯一约定来源。
协议对外行为以 `protocol/README.md` 为准；引脚与电气定义以 `Rev I 固件交接.md` 为准。
修改本文件的任何签名前，必须先通知 lead。

## 0. 硬性约束

- 全部固件代码为 Rust，目标 `riscv32imc-unknown-none-elf`（ESP32-C3），工具链 stable 1.100+。
- 不使用 ESP-IDF C 工程构建固件；只使用 esp-hal 生态 crate 与 ESP-IDF 兼容的分区表/OTA 元数据格式。
- `thermal-core` 必须 `no_std`（`extern crate alloc`），且能在主机 `cargo test` 下运行；不得依赖任何硬件 crate。
- 不 panic 处理外部输入：所有解析/校验返回 `Result`。禁止在解析路径使用 `unwrap()`/`expect()`。
- 无线、温控、OTA 均不得阻塞本地温控；温控在断网时继续运行。

## 1. 物理映射（固定，不可配置）

**Vs（NTC 分压基准）说明**：交接文档要求 `Vs` 为"实测的 3.3 V 电源轨"。本板没有电源轨
采样通路——ESP32-C3 的 ADC1 只有 GPIO0..GPIO4（GPIO0/GPIO1/GPIO10 已作测速输入，GPIO4 作
风扇 PWM，GPIO3 是唯一的 NTC 输入，GPIO2 未分配且 PCB 未把电源轨引到任何 ADC 引脚），
C3 也没有内部 VDD 通道（`soc_caps.h` 无 `ADC_CHANNEL_VDD`；ADC2 仅 GPIO5，且与 Wi-Fi 共用）。
因此 `Vs` 取**配置项 `ntcSupplyMv`**（默认 3300 mV，协议 v1 中为可配置字段）：上板时用万用表
实测 3.3 V 轨后写入该配置即可，无需改固件。ADC 本身的线性度由 esp-hal 的 eFuse 校准
（`AdcCalLine`）保证。

| 逻辑输出 | PWM | 电源 EN | 测速 | 备注 |
| --- | --- | --- | --- | --- |
| `fan_a` | GPIO4 | GPIO6（与 fan_b 共用） | GPIO0 | PWM 反相开漏，25 kHz 默认 |
| `fan_b` | GPIO18 | GPIO6 | GPIO10 | 同上 |
| `pump` | GPIO19 | GPIO5 | GPIO1 | 频率按水泵规格 |

其他固定引脚：NTC = GPIO3（ADC1_CH3），蜂鸣器 = GPIO7（高有效），UART0 = GPIO20 RX / GPIO21 TX，BOOT = GPIO9。

**反相开漏占空比语义**：接口第 4 脚“释放时间比例”即协议中的 `dutyPercent`。MCU 侧 LEDC 的 GPIO 高电平比例 = `100 - dutyPercent`。

## 2. `thermal-core` 模块与签名

```rust
pub const SCHEMA_VERSION: u32 = 1;
pub const CONFIG_MAX_BYTES: usize = 4096;
pub const WIFI_MAX_BYTES: usize = 256;
pub const CONTROL_MAX_BYTES: usize = 256;
pub const STATUS_MAX_BYTES: usize = 1024;
pub const OTA_IMAGE_MAX_BYTES: u32 = 1_966_080; // 1.875 MiB
pub const FIRMWARE_VERSION: &str = "1.1.3";
```

### 2.1 `thermal_core::ntc`

```rust
pub const DEFAULT_OVER_TEMP_C: f32 = 90.0;
pub const SHORT_VOLTS_MAX: f32 = 0.05;      // V <= 0.05 判短路
pub const OPEN_VOLTS_RATIO: f32 = 0.67;     // V >= 0.67*Vs 判断线
pub const SUPPLY_MV_MIN: u32 = 2500;
pub const SUPPLY_MV_MAX: u32 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NtcFault { AdcError, Short, Open }

/// 交接文档换算：Rp = 4700*V/(Vs-V); Rntc = 10000*Rp/(10000-Rp); B=3950, R25=10k。
pub fn celsius_from_volts(volts: f32, supply_volts: f32) -> Result<f32, NtcFault>;
/// 反算，供主机测试与自检使用。
pub fn volts_from_celsius(celsius: f32, supply_volts: f32) -> f32;
/// 先判 ADC 失败/短路/断线，再换算；温度范围外仍返回数值，由 over_temp 判定。
pub fn read_temperature(
    volts: Option<f32>,
    supply_volts: f32,
) -> (Option<f32>, Option<NtcFault>);
```

### 2.2 `thermal_core::curve`

```rust
pub const MIN_NODES: usize = 2;
pub const MAX_NODES: usize = 16;
pub const TEMP_MIN_C: f32 = 0.0;
pub const TEMP_MAX_C: f32 = 90.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Node { pub temperature_c: f32, pub duty_percent: f32 }

/// 低于首节点取首节点占空比，高于末节点取末节点占空比，中间线性插值。
pub fn interpolate(nodes: &[Node], temperature_c: f32) -> f32;
pub fn validate(nodes: &[Node]) -> Result<(), ConfigError>; // 2..=16、温度严格递增且在 -40..=150、占空比 0..=100
```

### 2.3 `thermal_core::config`

`serde` 结构体与 `protocol/README.md` 的 JSON 完全一致；全部启用 `deny_unknown_fields`，未知字段/版本必须整体拒绝。

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputId { FanA, FanB, Pump }          // fan_a / fan_b / pump
impl OutputId {
    pub const ALL: [OutputId; 3];
    pub fn as_str(self) -> &'static str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode { TwoWire, FourWire, IndependentPwm }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputConfig {
    pub id: OutputId,
    pub mode: OutputMode,
    pub frequency_hz: u32,
    pub min_start_percent: u8,
    pub ppr: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupConfig {
    pub id: String,
    pub outputs: Vec<OutputId>,
    pub tach_output: Option<OutputId>,
    pub curve: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub schema_version: u32,
    pub device_name: String,
    pub over_temp_c: f32,
    pub ntc_supply_mv: u32,
    pub outputs: Vec<OutputConfig>,
    pub groups: Vec<GroupConfig>,
}

impl DeviceConfig {
    pub fn defaults() -> Self;                                   // 与 protocol/README.md 示例一致
    pub fn from_json(json: &str) -> Result<Self, ConfigError>;    // 解析 + validate
    pub fn to_json(&self) -> Result<String, ConfigError>;
    pub fn validate(&self) -> Result<(), ConfigError>;
    pub fn output(&self, id: OutputId) -> Option<&OutputConfig>;
    pub fn group_of(&self, id: OutputId) -> Option<&GroupConfig>;
    pub fn group(&self, group_id: &str) -> Option<&GroupConfig>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Json,               // 语法/字段/类型/未知字段
    SchemaVersion,      // schemaVersion != 1
    Outputs,            // 输出 ID 集合、重复或数量错误
    Groups,             // 组集合、归属或重复错误
    TachOutput,         // tachOutput 不在组内
    Frequency,          // 频率 0 或 > 40000，或组内频率不一致
    MinStart,           // > 100
    Ppr,                // 0 或 > 16
    Curve,              // 节点数量/单调性/范围
    DeviceName,         // 名称长度 1..=24 个 UTF-8 字符
    OverTemp,           // 超温门限超出 -40..=150
    NtcSupply,          // 供电毫伏超出 2500..=3600
    ControlOp,          // CONTROL 对象未知 op/字段/版本不符
    WifiCredentials,    // Wi-Fi 凭据对象字段/长度/编码非法
}
impl ConfigError { pub fn code(self) -> &'static str; }
```

校验规则补充：
- `outputs` 必须恰好为 `fan_a`、`fan_b`、`pump` 各一次，顺序不限。
- 每个物理输出必须且只能属于一个组；组的 `outputs` 非空且不重复。
- 组内所有输出 `frequency_hz` 必须一致。
- 名称按 Unicode 字符数（`chars().count()`）计 1..=24，且 UTF-8 编码后不超过 96 字节（`deviceName` 与 CONTROL 的 `rename.name` 同一规则）。

### 2.4 `thermal_core::protocol`

```rust
pub const WRITE_START: u8 = 0x01;
pub const WRITE_DATA: u8 = 0x02;
pub const CMD_SNAPSHOT: u8 = 0x03;
pub const READ_MORE: u8 = 0x04;
pub const READ_LAST: u8 = 0x05;
pub const ATT_WRITE_MAX: usize = 20;
pub const CHUNK_MAX: usize = 19;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError { BadType, Empty, TooLong, LengthMismatch, OutOfOrder, NotStarted, BadLength }

pub enum WriteProgress { Incomplete, Complete }

/// 逐片组装 `0x01+len` / `0x02+data` 写事务。
pub struct WriteAssembler { /* max_len, expected, buf */ }
impl WriteAssembler {
    pub fn new(max_len: usize) -> Self;
    pub fn reset(&mut self);
    pub fn push(&mut self, chunk: &[u8]) -> Result<WriteProgress, FrameError>;
    pub fn message(&self) -> Option<&str>;   // Complete 后的 UTF-8 JSON；非法 UTF-8 视为 FrameError::BadType 并 reset
}

/// 校验单字节快照命令。
pub fn check_snapshot(chunk: &[u8]) -> Result<(), FrameError>;

/// 读分帧：返回本帧，`last` 为 true 表示 0x05。
pub fn read_frame(json: &[u8], offset: usize) -> Option<(bool, heapless::Vec<u8, CHUNK_MAX>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UartCommand { Empty, Download, Invalid }
/// 仅接受 ASCII 行（CR/LF/CRLF 结尾），大小写敏感，前后空白不忽略。
pub fn parse_uart_line(line: &str) -> UartCommand;

/// CONTROL 特征对象：{"schemaVersion":1,"op":"rename","name":"..."} / {"schemaVersion":1,"op":"ota.authorize"}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlOp { Rename(String), OtaAuthorize }
/// 未知 op、缺失/多余字段、版本不符、名称非法、超长一律整体拒绝。
pub fn parse_control(json: &str) -> Result<ControlOp, ConfigError>;

/// Wi-Fi 凭据对象：{"ssid":"...","password":"..."}，无 schemaVersion。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiCredentials { pub ssid: String, pub password: String }
/// SSID 1..=32 个 UTF-8 字节；整个 JSON <= WIFI_MAX_BYTES；未知字段拒绝。
pub fn parse_wifi_credentials(json: &str) -> Result<WifiCredentials, ConfigError>;

pub const UART_OK_DOWNLOAD: &str = "OK DOWNLOAD GPIO9=LOW RESET\r\n";
pub const UART_ERR_COMMAND: &str = "ERR COMMAND\r\n";
pub const UART_ERR_EXECUTION: &str = "ERR EXECUTION\r\n";
```

分帧细则（与 `protocol/README.md` 一致）：
- 写：单次 20 字节上限；`0x01` 单独一片，声明 uint16 LE 总长度；随后 `0x02` 片；总长度必须精确相等。
- 读：先单字节 `0x03` 建快照，再读：`0x04`/`0x05` + 1..=19 字节；`offset` 越界返回 `None`。
- 新写事务开始、断连或安全状态丢失时 `reset()`。

### 2.5 `thermal_core::ota`

```rust
pub const TOKEN_TTL_SECS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError { TooShort, TooLong, BadMagic, BadSegmentCount, SegmentOverrun, BadChecksum, BadEntry, BadHash }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo { pub segment_count: u8, pub entry_addr: u32, pub length: u32 }

/// ESP-IDF app 镜像：24 字节镜像头 + 每段 8 字节段头 + 段数据；
/// 校验和 = 0xEF ^ 所有**段数据**字节（头与段头只进 SHA-256）；
/// 校验字节位于 (unpadded + 1 + 15) & !15 - 1；SHA-256 覆盖 [0, aligned)，
/// 摘要紧随其后（32 字节）。依据 ESP-IDF `esp_image_format.c` 的
/// `process_segment_data` 与 `process_checksum`。
pub fn validate_image(bytes: &[u8]) -> Result<ImageInfo, ImageError>;

/// 流式校验器：控制器内存不足以整包缓冲（1.875 MiB 上限、无 PSRAM）。
/// 与 `validate_image` 对同一份字节给出完全一致的结论（含错误种类），
/// 任意分片大小均成立。
pub struct ImageValidator { /* ... */ }
impl ImageValidator {
    pub fn new(max_len: u32) -> Self;
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), ImageError>;
    /// 权威结论：返回规范长度（含尾部 SHA-256）。
    pub fn finish(self) -> Result<ImageInfo, ImageError>;
    pub fn received(&self) -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError { NotAuthorized, Expired, AlreadyUsed, Mismatch }

#[derive(Debug, Clone)]
pub struct UploadToken { /* value: [u8;16], issued_at: u64, used: bool */ }
impl UploadToken {
    pub fn authorize(&mut self, random: [u8; 16], now_secs: u64);
    pub fn hex(&self) -> heapless::String<32>;
    pub fn is_active(&self, now_secs: u64) -> bool;
    /// 只读校验：已授权、未过期、未使用且与签发值一致；**不**置 `used`。
    pub fn verify(&self, presented: &str, now_secs: u64) -> Result<(), TokenError>;
    pub fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError>;
}
```

### 2.6 `thermal_core::control`

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faults {
    pub ntc_short: bool,
    pub ntc_open: bool,
    pub adc_error: bool,
    pub over_temperature: bool,
}
impl Faults {
    pub fn codes(self) -> heapless::Vec<&'static str, 4>; // ntc_short/ntc_open/adc_error/over_temperature
    pub fn any(self) -> bool;
    pub fn forces_fan_full_speed(self) -> bool;  // 任一故障为 true
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputCommand {
    pub duty_percent: f32,   // 经最小启动占空比修正后的接口释放比例
    pub pwm_active: bool,    // false 表示只做电源启停
    pub power: bool,         // 电源 EN 状态
}

/// 求某组在给定温度下的输出命令：故障或超温时风扇组 100%；two_wire 只做启停。
pub fn group_command(config: &DeviceConfig, group: &GroupConfig, temperature_c: Option<f32>, faults: Faults) -> OutputCommand;

/// 温度不可用且非故障时（例如启动初期）安全默认：风扇 100%、水泵按缺液保护关闭。
pub fn output_command(config: &DeviceConfig, group: &GroupConfig, temperature_c: Option<f32>, faults: Faults) -> OutputCommand;

/// RPM = 60 * count / (window_secs * ppr)；count=0 返回 0；ppr=0 返回 None。
pub fn rpm_from_count(count: u32, window_ms: u32, ppr: u8) -> Option<u32>;

/// 应用最小启动占空比：0 保持 0，非 0 且小于门限时抬升到门限。
pub fn apply_min_start(duty_percent: f32, min_start_percent: u8) -> f32;
```

### 2.7 `thermal_core::status`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaState { Idle, Authorized, Receiving, Verifying, Applying, Failed }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputStatus { pub duty_percent: f32, pub rpm: Option<u32> }

#[derive(Debug, Clone, PartialEq)]
pub struct StatusReport {
    pub firmware_version: String,
    pub device_name: String,
    pub temperature_c: Option<f32>,
    pub faults: Faults,             // 序列化为字符串数组
    pub outputs: [OutputStatus; 3], // 顺序固定 fan_a、fan_b、pump
    pub wifi_connected: bool,
    pub ipv4: Option<String>,
    pub ota_state: OtaState,
    pub ota_progress_percent: u8,
    pub ota_error: Option<String>,
    pub ota_upload_token: Option<String>,
}
impl StatusReport {
    pub fn new() -> Self;
    pub fn output_mut(&mut self, id: OutputId) -> &mut OutputStatus;
    pub fn to_json(&self) -> Result<String, ConfigError>; // 超过 STATUS_MAX_BYTES 返回 Err
}
```

### 2.8 `thermal_core::store`

```rust
/// 持久化记录：magic "TCFG" + version u8 + payload_len u16 LE + payload + crc32(payload) LE。
pub fn encode_record(payload: &[u8]) -> Vec<u8>;
pub fn decode_record(buf: &[u8]) -> Option<&[u8]>;  // CRC 或长度不符返回 None
pub const RECORD_MAGIC: [u8; 4] = *b"TCFG";
pub const STORE_VERSION: u8 = 1;
```

## 3. `thermal-controller` 模块边界

```text
src/main.rs            入口：时钟/堆/RTOS 启动、任务创建、本地温控主循环
src/hw/pwm.rs          LEDC 三路 PWM，duty_percent -> (100 - duty) 的 GPIO 高电平比例
src/hw/ntc.rs          ADC1_CH3 采样（多次平均），Vs 取配置 ntcSupplyMv（默认 3300 mV）
src/hw/tach.rs         三路测速：GPIO 边沿中断计数（ESP32-C3 无 PCNT 外设），窗口 1000 ms，每脉冲只计一个边沿
src/hw/power.rs        GPIO5/GPIO6 电源 EN，默认低
src/hw/buzzer.rs       GPIO7 蜂鸣器
src/hw/uart.rs         UART0 行命令；DOWNLOAD -> GPIO9 拉低 + 软件复位
src/app.rs             共享状态与温控 tick：读取配置 -> 采样 -> control -> 输出
src/store.rs           storage 分区持久化（双槽 + CRC：配置 + Wi-Fi 凭据 + BLE bond）
src/ota.rs             镜像写入 inactive 槽、校验、切槽、首启确认与回滚
src/radio/mod.rs       esp-radio 初始化（feature = "radio"）
src/radio/ble.rs       GATT 服务、分帧读写、bonding/加密
src/radio/wifi.rs      STA 连接、IP 上报
src/radio/http.rs      POST /api/v1/ota 上传服务
```

- `feature = "radio"` 控制无线模块编译；关闭时必须仍能构建并通过温控/串口相关测试。
- 主机可测的应用逻辑一律放进 `thermal-core`，控制器只做 IO 与粘合。
- 所有硬件初始化顺序：先 GPIO5/GPIO6 拉低、蜂鸣器关闭，再配置 PWM（初始化后各 PWM 口释放）。
