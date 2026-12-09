//! BLE GATT peripheral：加密/bonding 的配置、Wi-Fi 配网、状态与控制特征。
//!
//! 对外行为严格对齐 `protocol/README.md`：
//! - 服务 `a34f0000-7b8c-4d1a-9e22-6f83e0d10000`，四个特征全部要求加密（bonding 由此建立）。
//! - 不使用 GATT 通知 / CCCD；读取一律「先写单字节 `0x03` 建快照，再反复读」。
//! - 分帧全部走 `thermal_core::protocol`：`0x01 + u16 LE 长度` / `0x02 + 1..=19 字节`，
//!   读响应 `0x04`(有后续) / `0x05`(末帧) + 1..=19 字节。
//!
//! 本模块不做任何持久化：JSON 的校验/应用/保存由 [`BleHandlers`] 的实现（app 层）负责，
//! 且必须在写响应成功之前完成——「末片成功响应表示 JSON 已校验并应用/持久化」。

use alloc::string::String;
use alloc::vec::Vec;

use bt_hci::controller::ExternalController;
use heapless::{String as HeaplessString, Vec as HeaplessVec};
use esp_radio::ble::controller::BleConnector;
use thermal_core::protocol::{
    self, CMD_SNAPSHOT, FrameError, READ_LAST, READ_MORE, WriteAssembler, WriteProgress,
};
use thermal_core::{CONFIG_MAX_BYTES, CONTROL_MAX_BYTES, STATUS_MAX_BYTES, WIFI_MAX_BYTES};
use trouble_host::prelude::*;

use super::wifi::WifiCredentials;

// UUID 常量：`#[gatt_service]` / `#[characteristic]` 宏只接受字符串字面量，
// 因此这些常量不参与宏展开，仅作为固件侧的可读清单（与 `protocol/README.md` 一致）。
/// 自定义 GATT 服务 UUID。
#[allow(dead_code)]
pub const SERVICE_UUID: &str = "a34f0000-7b8c-4d1a-9e22-6f83e0d10000";
/// 配置特征（读写，≤4096）。
#[allow(dead_code)]
pub const CONFIG_UUID: &str = "a34f0001-7b8c-4d1a-9e22-6f83e0d10000";
/// Wi-Fi 特征（写，≤256，仅 `{"ssid","password"}`）。
#[allow(dead_code)]
pub const WIFI_UUID: &str = "a34f0002-7b8c-4d1a-9e22-6f83e0d10000";
/// 状态特征（读写，≤1024，仅接受单字节 `0x03` 快照）。
#[allow(dead_code)]
pub const STATUS_UUID: &str = "a34f0003-7b8c-4d1a-9e22-6f83e0d10000";
/// 控制特征（写，≤256，rename / ota.authorize）。
#[allow(dead_code)]
pub const CONTROL_UUID: &str = "a34f0004-7b8c-4d1a-9e22-6f83e0d10000";

/// HCI 命令槽位（trouble-host 要求先包 `ExternalController`）。
pub const BLE_HCI_SLOTS: usize = 8;
/// 单连接、单通道、单广播集、4 个 bond。
pub type Radio = ExternalController<BleConnector<'static>, BLE_HCI_SLOTS>;
/// trouble-host 资源。
pub type Resources = HostResources<Radio, DefaultPacketPool, 1, 1, 1, 4>;

/// 广播中的设备名（`GapConfig` 上限 22 字节；更名由 CONTROL 特征在连接后完成）。
const ADVERTISED_NAME: &str = "ThermalCtl";

/// 特征角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// CONFIG：读写。
    Config,
    /// WIFI：只写。
    Wifi,
    /// STATUS：读写（写仅接受单字节 `0x03`）。
    Status,
    /// CONTROL：只写。
    Control,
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
        self.snapshot.clear();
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
    pub fn begin_snapshot(&mut self, json: &[u8]) {
        self.snapshot.clear();
        self.snapshot.extend_from_slice(json);
        self.offset = 0;
    }

    /// 取下一帧：`0x04`/`0x05` + 1..=19 字节；快照读完返回 `None`。
    pub fn next_frame(&mut self) -> Option<HeaplessVec<u8, 20>> {
        let (last, payload) = protocol::read_frame(&self.snapshot, self.offset)?;
        self.offset += payload.len();
        let mut frame: HeaplessVec<u8, 20> = HeaplessVec::new();
        frame.push(if last { READ_LAST } else { READ_MORE }).ok()?;
        frame.extend_from_slice(&payload).ok()?;
        Some(frame)
    }
}

/// 四个特征的会话状态。
#[derive(Debug)]
pub struct Sessions {
    /// CONFIG。
    pub config: Channel,
    /// WIFI。
    pub wifi: Channel,
    /// STATUS。
    pub status: Channel,
    /// CONTROL。
    pub control: Channel,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::new()
    }
}

impl Sessions {
    /// 按协议上限建立四个会话。
    pub fn new() -> Self {
        Self {
            config: Channel::new(CONFIG_MAX_BYTES),
            wifi: Channel::new(WIFI_MAX_BYTES),
            status: Channel::new(STATUS_MAX_BYTES),
            control: Channel::new(CONTROL_MAX_BYTES),
        }
    }

    /// 取某个角色的会话。
    pub fn channel(&mut self, role: Role) -> &mut Channel {
        match role {
            Role::Config => &mut self.config,
            Role::Wifi => &mut self.wifi,
            Role::Status => &mut self.status,
            Role::Control => &mut self.control,
        }
    }

    /// 断连或安全状态丢失时清空全部未完成事务（协议要求）。
    pub fn reset_all(&mut self) {
        self.config.reset();
        self.wifi.reset();
        self.status.reset();
        self.control.reset();
    }
}

/// BLE 侧动作：由 app 层实现（校验、应用、持久化、随机数与令牌签发）。
pub trait BleHandlers {
    /// 读取配置 JSON（CONFIG 特征的读快照）。
    fn config_json(&mut self) -> Result<String, ()>;
    /// 校验并应用/持久化配置 JSON；`Err` 会让写请求被拒绝。
    fn apply_config(&mut self, json: &str) -> Result<(), ()>;
    /// 保存 Wi-Fi 凭据（已由 `thermal_core::protocol` 校验）。
    ///
    /// `credentials` 是解析结果，`raw_json` 是协议原文（供持久化层原样保存，避免重新编码）。
    /// 不得把凭据回显到状态、日志或配置读取中。
    fn apply_wifi_credentials(
        &mut self,
        credentials: &WifiCredentials,
        raw_json: &str,
    ) -> Result<(), ()>;
    /// 读取状态 JSON（STATUS 特征的读快照）。
    fn status_json(&mut self) -> Result<String, ()>;
    /// 设备重命名。
    fn rename(&mut self, name: &str) -> Result<(), ()>;
    /// 签发一次性 OTA 上传令牌。
    fn authorize_ota(&mut self) -> Result<(), ()>;
}

/// GATT 服务定义。
///
/// 全部特征 `permissions(encrypted)`：读取与写入都要求已加密链路（配对后建立 bonding）。
/// 不使用 notify/indicate，因此不会生成 CCCD（符合「不使用 GATT 通知」）。
#[gatt_service(uuid = "a34f0000-7b8c-4d1a-9e22-6f83e0d10000")]
pub struct ThermalService {
    /// CONFIG：读写，≤4096。
    #[characteristic(
        uuid = "a34f0001-7b8c-4d1a-9e22-6f83e0d10000",
        read,
        write,
        permissions(encrypted),
        value = HeaplessString::<CONFIG_MAX_BYTES>::new()
    )]
    config: HeaplessString<CONFIG_MAX_BYTES>,
    /// WIFI：写，≤256。
    #[characteristic(
        uuid = "a34f0002-7b8c-4d1a-9e22-6f83e0d10000",
        write,
        permissions(encrypted),
        value = HeaplessString::<WIFI_MAX_BYTES>::new()
    )]
    wifi: HeaplessString<WIFI_MAX_BYTES>,
    /// STATUS：读写，≤1024。
    #[characteristic(
        uuid = "a34f0003-7b8c-4d1a-9e22-6f83e0d10000",
        read,
        write,
        permissions(encrypted),
        value = HeaplessString::<STATUS_MAX_BYTES>::new()
    )]
    status: HeaplessString<STATUS_MAX_BYTES>,
    /// CONTROL：写，≤256。
    #[characteristic(
        uuid = "a34f0004-7b8c-4d1a-9e22-6f83e0d10000",
        write,
        permissions(encrypted),
        value = HeaplessString::<CONTROL_MAX_BYTES>::new()
    )]
    control: HeaplessString<CONTROL_MAX_BYTES>,
}

/// GATT 服务端（含 GAP 服务）。
#[gatt_server]
pub struct ThermalServer {
    /// 温控器自定义服务。
    thermal: ThermalService,
}

/// 广播数据：完整本地名（BLE AD 结构 `len | 0x09 | name`）。
fn encode_local_name(name: &str, out: &mut [u8; 31]) -> usize {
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
    } else if handle == server.thermal.wifi.handle {
        Some(Role::Wifi)
    } else if handle == server.thermal.status.handle {
        Some(Role::Status)
    } else if handle == server.thermal.control.handle {
        Some(Role::Control)
    } else {
        None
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
        Chunk::Incomplete => Ok(()),
        Chunk::Json(json) => match role {
            Role::Config => handlers.apply_config(&json),
            Role::Wifi => {
                let parsed = protocol::parse_wifi_credentials(&json).map_err(|_| ())?;
                handlers.apply_wifi_credentials(
                    &WifiCredentials {
                        ssid: parsed.ssid,
                        password: parsed.password,
                    },
                    &json,
                )
            }
            Role::Control => match protocol::parse_control(&json).map_err(|_| ())? {
                protocol::ControlOp::Rename(name) => handlers.rename(&name),
                protocol::ControlOp::OtaAuthorize => handlers.authorize_ota(),
            },
            // STATUS 只接受单字节 0x03，收到 JSON 一律拒绝。
            Role::Status => Err(()),
        },
        Chunk::Snapshot => {
            let json = match role {
                Role::Config => handlers.config_json()?,
                Role::Status => handlers.status_json()?,
                // 只写特征不存在快照读取。
                Role::Wifi | Role::Control => return Err(()),
            };
            sessions.channel(role).begin_snapshot(json.as_bytes());
            Ok(())
        }
    }
}

/// 处理单个 GATT 事件。
async fn service_event(
    handlers: &mut dyn BleHandlers,
    server: &ThermalServer<'_>,
    sessions: &mut Sessions,
    event: GattEvent<'_, '_, DefaultPacketPool>,
) {
    match event {
        GattEvent::Read(read) => {
            let frame = role_of(server, read.handle()).and_then(|role| sessions.channel(role).next_frame());
            match frame {
                Some(bytes) => {
                    // 读响应：0x04/0x05 + 1..=19 字节，自动处理 ReadBlob。
                    if let Ok(reply) = read.accept_unprocessed(&bytes[..]) {
                        reply.send().await;
                    }
                }
                None => {
                    // 未先写 0x03 建快照，或快照已读完。
                    if let Ok(reply) = read.reject(AttErrorCode::INVALID_HANDLE) {
                        reply.send().await;
                    }
                }
            }
        }
        GattEvent::Write(write) => {
            let handle = write.handle();
            let Some(role) = role_of(server, handle) else {
                if let Ok(reply) = write.reject(AttErrorCode::INVALID_HANDLE) {
                    reply.send().await;
                }
                return;
            };

            // 先取出本片数据与分帧结果，再决定 accept/reject。
            let mut oversize = false;
            let mut parsed: Option<Result<Chunk, FrameError>> = None;
            write.with_data(|_offset, data| {
                oversize = data.len() > protocol::ATT_WRITE_MAX;
                parsed = Some(sessions.channel(role).on_write(data));
            });

            if oversize {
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
                if let Ok(reply) = write.accept() {
                    reply.send().await;
                }
            } else {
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

/// BLE 常驻任务：广播 → 连接 → 处理 GATT 事件 → 断连重来。
///
/// `radio` 必须是 `ExternalController<BleConnector, _>`：esp-radio 的 `BleConnector`
/// 需要包一层才满足 trouble-host 的 `Controller` bound。
pub async fn run(handlers: &mut dyn BleHandlers, radio: Radio, resources: &mut Resources) -> ! {
    let stack = trouble_host::new(radio, resources)
        // 设备无显示屏/键盘：Just Works 配对，仍然得到加密链路 + bonding。
        .set_io_capabilities(IoCapabilities::NoInputNoOutput)
        // 拒绝 legacy pairing：只允许 LE Secure Connections（需要 trouble-host 的
        // `legacy-pairing` feature 才会编译出该 API）。
        .set_secure_connections_only(true)
        .build();

    let server = ThermalServer::new_with_config(GapConfig::default(ADVERTISED_NAME));

    let mut peripheral = stack.peripheral();
    let mut runner = stack.runner();
    let mut sessions = Sessions::new();
    let mut adv_data = [0u8; 31];
    let adv_len = encode_local_name(ADVERTISED_NAME, &mut adv_data);

    let event_loop = async {
        let Ok(server) = server else {
            loop {
                embassy_time::Timer::after(embassy_time::Duration::from_secs(3600)).await;
            }
        };
        loop {
            let advertiser = match peripheral
                .advertise(
                    &AdvertisementParameters::default(),
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv_data[..adv_len],
                        scan_data: &[],
                    },
                )
                .await
            {
                Ok(advertiser) => advertiser,
                Err(_) => {
                    embassy_time::Timer::after(embassy_time::Duration::from_secs(1)).await;
                    continue;
                }
            };

            let connection = match advertiser.accept().await {
                Ok(connection) => connection,
                Err(_) => continue,
            };

            let gatt = match connection.with_attribute_server(&server) {
                Ok(gatt) => gatt,
                Err(_) => continue,
            };

            // 新连接：清空可能残留的事务。
            sessions.reset_all();

            loop {
                match gatt.next().await {
                    GattConnectionEvent::Disconnected { .. } => break,
                    GattConnectionEvent::Gatt { event } => {
                        service_event(handlers, &server, &mut sessions, event).await;
                    }
                    _ => {}
                }
            }

            // 断连清除未完成事务（协议要求）。
            sessions.reset_all();
        }
    };

    // host runner 必须与事件循环一起被轮询。
    let _ = embassy_futures::join::join(runner.run(), event_loop).await;

    loop {
        embassy_time::Timer::after(embassy_time::Duration::from_secs(3600)).await;
    }
}
