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

`two_wire` / `three_wire` 没有第 4 脚控制脚（第 2 脚才是供电），调速只能由 EN 斩波实现：
这些输出的 LEDC 通道改挂 EN 脚（风扇 → GPIO6，泵 → GPIO5），第 4 脚不再驱动。两只风扇
共用 GPIO6，因此按固定顺序只有**第一个** 2/3 线风扇输出占用它（见 §2.9 `thermal_core::channel`）。
`four_wire` / `independent_pwm` 不受影响，仍挂 GPIO4/GPIO18/GPIO19。

其他固定引脚：NTC = GPIO3（ADC1_CH3），蜂鸣器 = GPIO7（高有效），UART0 = GPIO20 RX / GPIO21 TX，BOOT = GPIO9。

**反相开漏占空比语义**：接口第 4 脚“释放时间比例”即协议中的 `dutyPercent`。MCU 侧 LEDC 的 GPIO 高电平比例 = `100 - dutyPercent`。

## 2. `thermal-core` 模块与签名

```rust
pub const SCHEMA_VERSION: u32 = 1;
pub const CONFIG_MAX_BYTES: usize = 4096;
pub const WIFI_MAX_BYTES: usize = 256; // 旧凭据格式上限，不代表 1.1.4 的 WIFI 特征可写
pub const CONTROL_MAX_BYTES: usize = 256;
pub const STATUS_MAX_BYTES: usize = 1024;
pub const OTA_IMAGE_MAX_BYTES: u32 = 1_966_080; // 1.875 MiB
pub const FIRMWARE_VERSION: &str = env!("CARGO_PKG_VERSION"); // 1.1.4 对应的包版本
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
pub fn validate(nodes: &[Node]) -> Result<(), ConfigError>; // 2..=16、温度严格递增且在 0..=90、占空比 0..=100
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
pub enum OutputMode { TwoWire, ThreeWire, FourWire, IndependentPwm }
impl OutputMode {
    /// 2/3 线：没有第 4 脚控制脚，速度只能由 EN 斩波调节（也是"无独立 PWM 通道"的判据）。
    pub const fn chopped(self) -> bool;
}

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
    FanEnGroup,         // 任一只风扇为 2/3 线（EN 斩波）时，两只风扇不在同一个组
    MinStart,           // > 100
    Ppr,                // 0 或 > 16
    Curve,              // 节点数量/单调性/范围
    DeviceName,         // 名称长度 1..=24 个 UTF-8 字符
    OverTemp,           // 超温门限超出 0..=90
    NtcSupply,          // 供电毫伏超出 2500..=3600
    ControlOp,          // CONTROL 对象未知 op/字段/版本不符
    WifiCredentials,    // 旧路由器凭据格式错误；1.1.4 不在 GATT 中处理此对象
}
impl ConfigError { pub fn code(self) -> &'static str; }
```

校验规则补充：
- `outputs` 必须恰好为 `fan_a`、`fan_b`、`pump` 各一次，顺序不限。
- 每个物理输出必须且只能属于一个组；组的 `outputs` 非空且不重复。
- 组内所有输出 `frequency_hz` 必须一致。
- 任一只风扇的输出模式为 `two_wire`/`three_wire`（EN 斩波）时，`fan_a` 与 `fan_b` 必须属于同一个组，否则返回 `ConfigError::FanEnGroup`（两只风扇共用 `FAN_EN`，只能有一个斩波档位）。`pump` 有独立 `PUMP_EN`，不受此限。
- 名称按 Unicode 字符数（`chars().count()`）计 1..=24，且 UTF-8 编码后不超过 96 字节（`deviceName` 与 CONTROL 的 `rename.name` 同一规则）。

### 2.4 `thermal_core::protocol`

热点开关 `wifi.setEnabled` 由固件无线控制通道处理；消息格式、持久化 ACK 与回读语义见对外协议。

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

/// 旧路由器凭据对象：{"ssid":"...","password":"..."}，1.1.4 的无线模块不接收或加载。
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
    pub duty_percent: f32,   // 经最小启动占空比修正后的占空比：4 线 = 接口释放比例，2/3 线 = EN 斩波占空比
    pub pwm_active: bool,    // false 表示组内输出都没有独立的第 4 脚 PWM 通道（全部走 EN 斩波）
    pub power: bool,         // 上电请求（2/3 线即斩波占空比 > 0）
}

/// 求某组在给定温度下的输出命令：故障或超温时风扇组 100%（4 线 = 释放 100%，2/3 线 = 斩波 100%）。
pub fn group_command(config: &DeviceConfig, group: &GroupConfig, temperature_c: Option<f32>, faults: Faults) -> OutputCommand;

/// 温度不可用且非故障时（例如启动初期）安全默认：风扇 100%、水泵按缺液保护关闭。
pub fn output_command(config: &DeviceConfig, group: &GroupConfig, temperature_c: Option<f32>, faults: Faults) -> OutputCommand;

/// RPM = 60 * count / (window_secs * ppr)；count=0 返回 0；ppr=0 返回 None。
pub fn rpm_from_count(count: u32, window_ms: u32, ppr: u8) -> Option<u32>;

/// 应用最小启动占空比：0 保持 0，非 0 且小于门限时抬升到门限。对所有 mode 生效（2/3 线同样需要）。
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

### 2.9 `thermal_core::channel`

LEDC 通道挂载计划：开机时按各输出的 `mode` 决定，运行期不变（改 `mode` 必须重启）。
`thermal-controller` 的 `hw::pwm` 按本计划建通道，`hw::power` 按本计划决定哪路 EN 交给 LEDC。

```rust
pub const OUTPUT_COUNT: usize = 3;   // 顺序同 OutputId::ALL：fan_a、fan_b、pump

/// 单路 LEDC 通道的挂载目标与写入语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRoute {
    ControlPin,          // 第 4 脚控制脚：写"接口释放比例"（反相开漏）
    FanEn,               // 共用 FAN_EN（GPIO6）：写"导通占空比"（非反相）
    PumpEn,              // PUMP_EN（GPIO5）：写"导通占空比"（非反相）
    ReleasedControlPin,  // 2/3 线里不占用 EN 的那只风扇：通道保留在原控制脚并恒释放
}
impl ChannelRoute {
    pub const fn chopped(self) -> bool;             // !ControlPin
    pub const fn release_semantics(self) -> bool;   // ControlPin | ReleasedControlPin
    pub const fn as_str(self) -> &'static str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelPlan { /* routes: [ChannelRoute; 3] */ }
impl ChannelPlan {
    /// 全部挂第 4 脚控制脚。
    pub const fn all_control_pins() -> Self;
    /// 按 `mode` 求计划：第一个 2/3 线风扇占用 FAN_EN，泵占用 PUMP_EN，其余保持控制脚。
    pub fn for_config(config: &DeviceConfig) -> Self;
    pub fn route(&self, index: usize) -> Option<ChannelRoute>;
    pub fn routes(&self) -> [ChannelRoute; 3];
    pub fn chopped(&self, index: usize) -> bool;
    pub fn fan_en_chopped(&self) -> bool;   // GPIO6 是否交给 LEDC
    pub fn pump_en_chopped(&self) -> bool;  // GPIO5 是否交给 LEDC
}

/// 共用 FAN_EN 的斩波占空比：2/3 线风扇取自己的曲线占空比，4 线风扇只要上电就要求 100%，
/// 取最大值（安全侧，不让任何一只欠供电），返回 0..=100；非有限输入按 0（断电）处理。
pub fn fan_en_duty_percent(chopped: [bool; 2], duty_percent: [f32; 2], fan_powered: bool) -> f32;
```

- `ChannelPlan: PartialEq`：`Shared::apply_config` 用它比较"配置要求的挂载 vs 当前硬件的挂载"，
  不一致（`mode` 改动）就置 `restart_required`。
- 违反"任一只风扇为 2/3 线时两只风扇必须同组"的配置在 `DeviceConfig::validate` 阶段返回
  `ConfigError::FanEnGroup`，不会走到这里。
- 输入侧约定：`fan_en_duty_percent` 的 `chopped`/`duty_percent` 只覆盖两只**风扇**（下标 0/1），
  `fan_powered` 是它们"是否上电"的 OR（与 `app::tick` 的 `fan_power` 一致）。

## 3. `thermal-controller` 模块边界

```text
src/main.rs            入口：时钟/堆/RTOS 启动、任务创建、本地温控主循环
src/hw/pwm.rs          LEDC 三路 PWM：按 `ChannelPlan` 挂第 4 脚控制脚（释放比例）或 EN 脚（斩波占空比）
src/hw/ntc.rs          ADC1_CH3 采样（多次平均），Vs 取配置 ntcSupplyMv（默认 3300 mV）
src/hw/tach.rs         三路测速：GPIO 边沿中断计数（ESP32-C3 无 PCNT 外设），窗口 1000 ms，每脉冲只计一个边沿
src/hw/power.rs        GPIO5/GPIO6 电源 EN，默认低；斩波中的那路 EN 交给 LEDC，本结构不再驱动
src/hw/buzzer.rs       GPIO7 蜂鸣器
src/hw/uart.rs         UART0 行命令；DOWNLOAD -> 尝试拉低 GPIO9 并复位，ACK 不证明 ROM 握手
src/app.rs             共享状态与温控 tick：读取配置 -> 采样 -> control -> 输出
src/records.rs         运行记录（时间序列）：500 B 页缓冲 + 10 槽 × 8 KiB 环形 + 追加式检查点落盘
src/store.rs           storage 分区双槽 + CRC：配置、BLE bond、热点开关；旧凭据槽 0x4000..0x8000 回收给运行记录（首次使用前整槽擦除）
src/ota.rs             镜像写入 inactive 槽、校验、切槽、首启确认与回滚
src/radio/mod.rs       esp-radio 初始化（feature = "radio"）
src/radio/ble.rs       GATT 服务、分帧读写、bonding/加密
src/radio/wifi.rs      仅 AP：热点启停、会话凭据、DHCP 与实际运行状态
src/radio/http.rs      仅在设备热点提供 HTTP 排障与 OTA 上传
```

- `feature = "radio"` 控制无线模块编译；关闭时必须仍能构建并通过温控/串口相关测试。详细 BLE 日志默认不编译，调试时额外启用 `ble-trace`。
- `wifi.setEnabled` 的成功 ACK 以开关设定已保存为准；无有效记录默认关闭。无线任务单独报告 `wifi.apActive` 与启动失败 `wifi.error`，关闭后释放 `WifiController`，不运行 STA。
- 旧 `WIFI` 特征保留原 GATT 布局但拒绝写入。开关双槽不改变已有数据布局，旧路由器凭据槽不读取、不删除。
- 主机可测的应用逻辑一律放进 `thermal-core`，控制器只做 IO 与粘合。
- 所有硬件初始化顺序：先 GPIO5/GPIO6 拉低、蜂鸣器关闭，再配置 PWM。PWM 初始化时按 `ChannelPlan` 把需要斩波的 EN 从 `Power` 移交给 LEDC（`Power::take_fan_en` / `take_pump_en`）：移交前焊盘已经是"输出使能 + 低电平"，移交只把它冻结成 LEDC 的输出信号，因此即使 LEDC 初始化失败，两路 EN 也保持低电平。初始化完成后 4 线控制脚释放、斩波 EN 为 0%（断电）。
- `Shared::apply_config` 在 PWM 可用时比较"配置频率 vs 硬件频率"**以及**"配置挂载计划 vs 硬件挂载计划"（`ChannelPlan`），任一不一致就置 `restart_required`；PWM 不可用时一律不置（避免无意义的重启循环）。
