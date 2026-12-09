//! Wi-Fi STA 连接与 IPv4 上报。
//!
//! 本模块**不实现**凭据持久化：凭据由设备持久化层（`crate::store`）通过
//! [`CredentialSource`] 注入，连接结果通过同一个 trait 回报。
//!
//! 约束（`protocol/README.md`）：
//! - 凭据不得回显到状态 JSON、日志或配置读取中；本模块只把 SSID/密码交给
//!   esp-radio 的 `StationConfig`，不保存、不打印。
//! - 手机轮询状态 JSON 取得 `wifi.ipv4`，因此这里把 DHCP 结果上报给持久化层/共享状态。

use alloc::string::String;
use core::fmt::Write as _;

use embassy_net::{Runner, Stack, StackResources};
use embassy_time::{Duration, Timer};
use esp_hal::peripherals::WIFI;
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, Interface, WifiController, WifiError, sta::StationConfig,
};

/// DHCP/网络栈的 socket 数量（HTTP OTA 服务 + 预留）。
pub const NET_SOCKETS: usize = 6;

/// 单次连接尝试的上限；超时后交给上层重试，避免卡死无线任务。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// 轮询间隔。
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// 设备持久化层提供的 STA 凭据。
#[derive(Clone)]
pub struct WifiCredentials {
    /// SSID，1..=32 个 UTF-8 字节（由 `thermal_core::protocol` 校验）。
    pub ssid: String,
    /// 口令，允许为空串。
    pub password: String,
}

impl core::fmt::Debug for WifiCredentials {
    /// 绝不回显凭据内容。
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("WifiCredentials { ssid: <redacted>, password: <redacted> }")
    }
}

/// 对外可见的 Wi-Fi 运行态（`status.wifi`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WifiState {
    /// 是否已关联到 AP。
    pub connected: bool,
    /// DHCP 拿到的 IPv4 地址。
    pub ipv4: Option<[u8; 4]>,
}

impl WifiState {
    /// `"192.168.1.25"`；未连接或未拿到地址时为 `None`。
    pub fn ipv4_string(&self) -> Option<String> {
        let octets = self.ipv4?;
        let mut out = String::with_capacity(15);
        let _ = write!(
            out,
            "{}.{}.{}.{}",
            octets[0], octets[1], octets[2], octets[3]
        );
        Some(out)
    }
}

/// 凭据注入点：由设备持久化层实现。
pub trait CredentialSource {
    /// 取回「需要应用一次」的凭据；`None` 表示无变化。
    ///
    /// 凭据由 BLE 的 Wi-Fi 特征写入后交由持久化层保存，本模块只消费。
    fn pending(&mut self) -> Option<WifiCredentials>;

    /// 连接状态或 IPv4 变化时回报。
    fn report(&mut self, state: WifiState);
}

/// 一个 STA 会话：持有 esp-radio 控制器与 embassy-net 协议栈。
pub struct Sta<'d> {
    controller: WifiController<'d>,
    stack: Stack<'d>,
    state: WifiState,
}

impl<'d> Sta<'d> {
    /// 创建控制器并建立 DHCP 网络栈，同时返回**必须被常驻轮询**的网络栈 [`Runner`]。
    ///
    /// 调用前必须已经 `esp_rtos::start(...)`（esp-radio 硬性要求），并已安装全局分配器。
    /// 若 `Runner` 没有被轮询，协议栈不会推进，[`Sta::run`] 永远拿不到 IPv4。
    pub fn runner(
        wifi: WIFI<'d>,
        resources: &'d mut StackResources<NET_SOCKETS>,
        random_seed: u64,
    ) -> Result<(Self, Runner<'d, Interface>), WifiError> {
        let controller = WifiController::new(wifi, Default::default())?;
        let interface = Interface::station();
        let (stack, runner) = embassy_net::new(
            interface,
            embassy_net::Config::dhcpv4(Default::default()),
            resources,
            random_seed,
        );
        Ok((
            Self {
                controller,
                stack,
                state: WifiState::default(),
            },
            runner,
        ))
    }

    /// STA 协议栈句柄（`Stack` 是 `Copy`）。
    ///
    /// HTTP OTA 服务必须使用它——只绑定 STA 接口即满足「仅接受 Wi-Fi STA 地址」。
    /// 请在进入 [`Sta::run`]（它独占 `&mut self`）**之前**取出并复制。
    pub fn stack(&self) -> Stack<'d> {
        self.stack
    }

    /// 当前状态（`WifiBridge` 通过 [`CredentialSource::report`] 上报，不直接读这里）。
    #[allow(dead_code)]
    pub fn state(&self) -> WifiState {
        self.state
    }

    /// 是否已关联。
    #[allow(dead_code)]
    pub fn is_connected(&self) -> bool {
        self.controller.is_connected()
    }

    /// 应用凭据并触发连接配置。凭据不落盘、不回显。
    pub fn apply(&mut self, credentials: &WifiCredentials) -> Result<(), WifiError> {
        let ssid = credentials
            .ssid
            .as_str()
            .try_into()
            .map_err(|_| WifiError::InvalidArguments)?;
        let password = credentials
            .password
            .as_str()
            .try_into()
            .map_err(|_| WifiError::InvalidArguments)?;
        let station = Config::Station(
            StationConfig::default()
                .with_ssid(ssid)
                .with_authentication(AuthenticationMethodConfig::Wpa2Personal(password)),
        );
        self.controller.set_config(&station)
    }

    /// 无线任务主循环：取凭据 → 连接 → 等 DHCP → 上报 IPv4 → 断线重连。
    ///
    /// 永不返回；与 BLE/HTTP 任务并发运行。凭据通过 [`CredentialSource`] 注入，
    /// 因此本模块不持有任何存储。
    pub async fn run(&mut self, source: &mut dyn CredentialSource) -> ! {
        loop {
            if let Some(credentials) = source.pending() {
                if self.apply(&credentials).is_ok() {
                    // 连接可能长时间失败，加超时后由下一轮重试。
                    let _ = embassy_futures::select::select(
                        self.controller.connect_async(),
                        Timer::after(CONNECT_TIMEOUT),
                    )
                    .await;
                }
            }

            let observed = if self.controller.is_connected() && self.stack.is_config_up() {
                WifiState {
                    connected: true,
                    ipv4: self
                        .stack
                        .config_v4()
                        .map(|config| config.address.address().octets()),
                }
            } else {
                WifiState::default()
            };

            if observed != self.state {
                self.state = observed;
                source.report(observed);
            }

            Timer::after(POLL_INTERVAL).await;
        }
    }
}
