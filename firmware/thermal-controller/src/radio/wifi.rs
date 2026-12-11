//! AP-only：只在用户开启时初始化 Wi-Fi，不创建 STA 接口，不连接路由器。

use core::cell::Cell;

use alloc::{format, string::String};

use critical_section::Mutex;
use embassy_futures::select::{select, Either};
use embassy_net::{
    udp::{PacketMetadata, UdpSocket},
    Ipv4Address, Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4,
};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::peripherals::WIFI;
use esp_radio::wifi::{
    ap::AccessPointConfig, AuthenticationMethodConfig, Bandwidth, Config, ControllerConfig,
    Interface, WifiController, WifiError,
};
use thermal_core::dhcp::{dhcp_reply, AP_IPV4};

use super::diag;

pub const NET_SOCKETS: usize = 6;
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const START_TIMEOUT: Duration = Duration::from_secs(3);
// 以 0.25 dBm 为单位。ESP32-C3 的射频上限是 20 dBm，对应 80；
// 驱动默认只给 5 dBm（`esp_wifi_set_max_tx_power(20)`），信号明显偏弱，这里直接拉满。
const AP_TX_POWER: i8 = 80;
/// 热点空闲超时：这段时间内既没有 HTTP 请求也没有 DHCP 交互就自动关闭热点。
///
/// 固件传输与刷写期间**绝不**触发（见 [`HotspotSource::can_reconfigure`] 返回 false 的两个阶段）。
const HOTSPOT_IDLE_TIMEOUT: Duration = Duration::from_secs(600);

pub const AP_IPV4_TEXT: &str = "192.168.4.1";

#[derive(Clone)]
pub struct HotspotCredentials {
    pub ssid: String,
    pub password: String,
}

/// 热点开关的持久化值与当前 AP 运行态分开。代号用于识别两个轮询之间发生的关闭再打开。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ProvisioningRequest {
    enabled: bool,
    generation: u32,
}

#[derive(Default)]
pub struct ProvisioningStatus {
    pub enabled: bool,
    generation: u32,
    active: Option<(ProvisioningRequest, HotspotCredentials)>,
    pub error: Option<&'static str>,
}

impl ProvisioningStatus {
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.generation = self.generation.wrapping_add(1);
            self.error = None;
        }
    }

    pub fn request(&self) -> ProvisioningRequest {
        ProvisioningRequest {
            enabled: self.enabled,
            generation: self.generation,
        }
    }

    pub fn ap_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn active_credentials(&self) -> Option<&HotspotCredentials> {
        let (started, credentials) = self.active.as_ref()?;
        (self.enabled && self.request() == *started).then_some(credentials)
    }

    pub fn report(
        &mut self,
        request: ProvisioningRequest,
        active: Option<&HotspotCredentials>,
        error: Option<&'static str>,
    ) {
        // 运行态跟随驱动，而不是随开关请求提前改变；请求版本只控制口令可见性。
        if error.is_none() {
            self.active = active.cloned().map(|credentials| (request, credentials));
        }
        if self.request() == request {
            self.error = error;
        }
    }

    /// 空闲超时自动关闭热点：等价于 App 下发 `wifi.setEnabled(false)`，并记录原因。
    ///
    /// 关掉之后 `apActive` 为 `false`、凭据不再回显；用户可在 App 里重新打开。
    pub fn disable_after_idle(&mut self) {
        if self.enabled {
            self.enabled = false;
            self.generation = self.generation.wrapping_add(1);
            self.error = Some("wifi_idle_timeout");
        }
    }
}

/// 热点"有人用"的时间戳：HTTP 请求与 DHCP 交互都会刷新它。
///
/// 用静态量而不是放到 `Shared` 里：写入方是 HTTP/DHCP 任务，读取方是 Wi-Fi 任务，
/// 只在临界区里存/取一个 `Instant`，没有借用与顺序问题。
static LAST_ACTIVITY: Mutex<Cell<Option<Instant>>> = Mutex::new(Cell::new(None));

/// 刷新"有人在用热点"的时间（HTTP 请求、DHCP 交互、热点刚起来时调用）。
pub fn note_activity() {
    critical_section::with(|cs| LAST_ACTIVITY.borrow(cs).set(Some(Instant::now())));
}

/// 距离上次活动过了多久；从未记录过时按"刚活动过"处理。
fn idle_for() -> Duration {
    critical_section::with(|cs| match LAST_ACTIVITY.borrow(cs).get() {
        Some(last) => Instant::now().saturating_duration_since(last),
        None => Duration::from_secs(0),
    })
}

/// BLE 读取实际运行状态；只有在 AP 已起来时才公布本次会话的凭据。
pub trait HotspotSource {
    fn provisioning_request(&self) -> ProvisioningRequest;
    fn report_provisioning(
        &mut self,
        request: ProvisioningRequest,
        active: Option<&HotspotCredentials>,
        error: Option<&'static str>,
    );
    fn can_reconfigure(&self) -> bool;
    /// 空闲超时：由 Wi-Fi 任务请求关闭热点（等价于 App 下发 `wifi.setEnabled(false)`）。
    fn disable_hotspot(&mut self);
}

pub fn stack<'d>(
    resources: &'d mut StackResources<NET_SOCKETS>,
    seed: u64,
) -> (Stack<'d>, Runner<'d, Interface>, [u8; 6]) {
    let interface = Interface::access_point();
    let mac = interface.mac_address();
    let (stack, runner) = embassy_net::new(
        interface,
        embassy_net::Config::ipv4_static(StaticConfigV4 {
            address: Ipv4Cidr::new(Ipv4Address::from_octets(AP_IPV4), 24),
            gateway: None,
            dns_servers: Default::default(),
        }),
        resources,
        seed,
    );
    (stack, runner, mac)
}

pub async fn run(
    mut wifi: WIFI<'_>,
    ap: Stack<'_>,
    mac: [u8; 6],
    source: &mut dyn HotspotSource,
) -> ! {
    loop {
        let request = source.provisioning_request();
        if !request.enabled || !source.can_reconfigure() {
            Timer::after(POLL_INTERVAL).await;
            continue;
        }

        let settings = provision_credentials(mac);
        let mut controller = match start(wifi.reborrow(), &settings) {
            Ok(controller) => controller,
            Err(error) => {
                diag::push(format_args!("wifi: AP start failed: {:?}", error));
                source.report_provisioning(request, None, Some("wifi_start_failed"));
                wait_retry(source, request).await;
                continue;
            }
        };
        // 可选的射频参数失败不应把已经起来的 AP 强制关掉。
        if let Err(error) = controller.set_max_tx_power(AP_TX_POWER) {
            diag::push(format_args!("wifi: TX power not applied: {:?}", error));
        }
        let bandwidth = controller
            .bandwidths()
            .and_then(|current| controller.set_bandwidths(current.with_2_4(Bandwidth::_20MHz)));
        if let Err(error) = bandwidth {
            diag::push(format_args!("wifi: HT20 not applied: {:?}", error));
        }

        let started = Instant::now();
        // 热点刚起来时算一次活动：这样"开了但一直没人连"也会在超时后自动关闭。
        note_activity();
        let mut reported_up = false;
        let failed = loop {
            if source.provisioning_request() != request && source.can_reconfigure() {
                break false;
            }
            let is_up = ap.is_link_up() && ap.is_config_up();
            if is_up && !reported_up {
                source.report_provisioning(request, Some(&settings), None);
                diag::push(format_args!("wifi: AP active"));
                reported_up = true;
            } else if !is_up
                && (reported_up || started.elapsed() >= START_TIMEOUT)
                && source.can_reconfigure()
            {
                break true;
            }
            // 空闲超时：这段时间没有 HTTP 请求也没有 DHCP 交互 → 自动关闭热点。
            //
            // `can_reconfigure()` 为假表示固件传输/校验/切槽正在进行，此时**绝不**关闭：
            // 那会直接打断上传。传输结束后计时从当前活动时间继续。
            if reported_up && source.can_reconfigure() && idle_for() >= HOTSPOT_IDLE_TIMEOUT {
                diag::push(format_args!("wifi: 热点空闲超时，自动关闭"));
                source.disable_hotspot();
                break false;
            }
            Timer::after(POLL_INTERVAL).await;
        };
        // Driver 的 Drop 会 stop + deinit；BLE 持有自己的 radio guard，不受影响。
        drop(controller);
        source.report_provisioning(request, None, None);
        diag::push(format_args!("wifi: AP stopped"));
        if failed {
            source.report_provisioning(request, None, Some("wifi_ap_link_down"));
            wait_retry(source, request).await;
        }
    }
}

async fn wait_retry(source: &dyn HotspotSource, request: ProvisioningRequest) {
    let deadline = Instant::now() + RETRY_INTERVAL;
    while source.provisioning_request() == request && Instant::now() < deadline {
        Timer::after(POLL_INTERVAL).await;
    }
}

fn start<'d>(
    wifi: WIFI<'d>,
    credentials: &HotspotCredentials,
) -> Result<WifiController<'d>, WifiError> {
    let ap = AccessPointConfig::default()
        .with_ssid(
            credentials
                .ssid
                .as_str()
                .try_into()
                .map_err(|_| WifiError::InvalidArguments)?,
        )
        .with_authentication(AuthenticationMethodConfig::Wpa2Personal(
            credentials
                .password
                .as_str()
                .try_into()
                .map_err(|_| WifiError::InvalidArguments)?,
        ))
        .with_max_connections(1);
    WifiController::new(
        wifi,
        ControllerConfig::default().with_initial_config(Config::AccessPoint(ap)),
    )
}

fn provision_credentials(mac: [u8; 6]) -> HotspotCredentials {
    let rng = esp_hal::rng::Rng::new();
    // BLE 持有 RF 熵源。拒绝不能整除的尾部区间，避免取模偏差。
    let code = loop {
        let sample = rng.random();
        if sample < 4_200_000_000 {
            break sample % 100_000_000;
        }
    };
    // 本轮 SSID 使用独立随机后缀，不让手机拿上一次的 Wi-Fi 密码重连。
    let session = rng.random() & 0xff_ffff;
    HotspotCredentials {
        ssid: format!(
            "ThermalCtl-{:02X}{:02X}{:02X}-{session:06X}",
            mac[3], mac[4], mac[5]
        ),
        password: format!("{code:08}"),
    }
}

/// AP 仅允许一台手机。固定分配 `.2`；只服务热点网段，不发布默认路由或 DNS。
pub async fn serve_dhcp(ap: Stack<'_>) -> ! {
    const DHCP_SERVER_PORT: u16 = 67;
    const DHCP_CLIENT_PORT: u16 = 68;
    let mut rx_meta = [PacketMetadata::EMPTY; 1];
    let mut tx_meta = [PacketMetadata::EMPTY; 1];
    let mut rx_buf = [0; 576];
    let mut tx_buf = [0; 300];
    let mut packet = [0; 576];
    let mut reply = [0; 300];
    loop {
        ap.wait_link_up().await;
        let mut socket = UdpSocket::new(ap, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
        if let Err(error) = socket.bind(DHCP_SERVER_PORT) {
            diag::push(format_args!("wifi: DHCP bind failed: {:?}", error));
            Timer::after(RETRY_INTERVAL).await;
            continue;
        }
        while let Either::First(received) =
            select(socket.recv_from(&mut packet), ap.wait_link_down()).await
        {
            let Ok((len, peer)) = received else { continue };
            if peer.endpoint.port != DHCP_CLIENT_PORT {
                continue;
            }
            if let Some(destination) = dhcp_reply(&packet[..len], &mut reply) {
                // DHCP 交互算"有人在用热点"，刷新空闲计时。
                note_activity();
                let result = embassy_time::with_timeout(
                    POLL_INTERVAL,
                    socket.send_to(
                        &reply,
                        (Ipv4Address::from_octets(destination), DHCP_CLIENT_PORT),
                    ),
                )
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    diag::push(format_args!("wifi: DHCP send failed: {:?}", result));
                }
            }
        }
    }
}
