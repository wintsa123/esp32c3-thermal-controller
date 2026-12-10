//! 管理 STA 连接和按需启停的 ESP 配网热点；热点凭据不持久化。

use alloc::{format, string::String};
use core::fmt::Write as _;

use embassy_futures::select::{select, Either};
use embassy_net::{
    udp::{PacketMetadata, UdpSocket},
    Ipv4Address, Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4,
};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::peripherals::WIFI;
use esp_radio::wifi::{
    ap::AccessPointConfig, sta::StationConfig, AuthenticationMethodConfig, Config, Interface,
    WifiController, WifiError,
};

pub const NET_SOCKETS: usize = 6;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

pub const AP_IPV4_TEXT: &str = "192.168.4.1";
const AP_IPV4: Ipv4Address = Ipv4Address::new(192, 168, 4, 1);
const CLIENT_IPV4: Ipv4Address = Ipv4Address::new(192, 168, 4, 2);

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

/// 热点开关是运行态。代号用于识别两个轮询之间发生的关闭再打开。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ProvisioningRequest {
    enabled: bool,
    generation: u32,
}

#[derive(Default)]
pub struct ProvisioningStatus {
    pub enabled: bool,
    generation: u32,
    active: Option<(ProvisioningRequest, WifiCredentials)>,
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

    pub fn active_credentials(&self) -> Option<&WifiCredentials> {
        let (started, credentials) = self.active.as_ref()?;
        (self.enabled && self.request() == *started).then_some(credentials)
    }

    pub fn report(
        &mut self,
        request: ProvisioningRequest,
        active: Option<&WifiCredentials>,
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
}

/// 把 STA 凭据与热点开关注入无线任务；只有热点口令允许经加密状态特征回显。
pub trait CredentialSource {
    fn pending(&mut self) -> Option<WifiCredentials>;
    fn has_pending(&self) -> bool;
    fn report(&mut self, state: WifiState);
    fn provisioning_request(&self) -> ProvisioningRequest;
    fn report_provisioning(
        &mut self,
        request: ProvisioningRequest,
        active: Option<&WifiCredentials>,
        error: Option<&'static str>,
    );
    fn can_reconfigure(&self) -> bool;
}

pub struct Wifi<'d> {
    controller: WifiController<'d>,
    sta: Stack<'d>,
    ap: Stack<'d>,
    ap_mac: [u8; 6],
}

impl<'d> Wifi<'d> {
    /// 单控制器驱动 STA DHCP 客户端及独立 AP 静态网段；两个 Runner 都必须被轮询。
    pub fn new(
        wifi: WIFI<'d>,
        sta_resources: &'d mut StackResources<NET_SOCKETS>,
        ap_resources: &'d mut StackResources<NET_SOCKETS>,
        random_seed: u64,
    ) -> Result<(Self, Runner<'d, Interface>, Runner<'d, Interface>), WifiError> {
        let controller = WifiController::new(wifi, Default::default())?;
        let (sta, sta_runner) = embassy_net::new(
            Interface::station(),
            embassy_net::Config::dhcpv4(Default::default()),
            sta_resources,
            random_seed,
        );
        let ap_interface = Interface::access_point();
        let ap_mac = ap_interface.mac_address();
        let (ap, ap_runner) = embassy_net::new(
            ap_interface,
            embassy_net::Config::ipv4_static(StaticConfigV4 {
                address: Ipv4Cidr::new(AP_IPV4, 24),
                gateway: None,
                dns_servers: Default::default(),
            }),
            ap_resources,
            random_seed.rotate_left(32),
        );
        Ok((
            Self {
                controller,
                sta,
                ap,
                ap_mac,
            },
            sta_runner,
            ap_runner,
        ))
    }

    pub fn stacks(&self) -> (Stack<'d>, Stack<'d>) {
        (self.sta, self.ap)
    }

    pub async fn run(&mut self, source: &mut dyn CredentialSource) -> ! {
        let mut sta_config = None;
        let mut applied = ProvisioningRequest::default();
        let mut desired = applied;
        let mut settings = None;
        let mut ap_reported = false;
        let mut observed_sta = WifiState::default();
        let mut retry_config_at = Instant::now();
        let mut connect_at = Instant::now();
        let mut reconnect_sta = false;
        let mut reconfigure = false;
        loop {
            let requested = source.provisioning_request();
            if requested != desired {
                desired = requested;
                settings = desired.enabled.then(|| provision_credentials(self.ap_mac));
                retry_config_at = Instant::now();
                reconfigure = true;
            }

            if source.can_reconfigure() {
                if let Some(credentials) = source.pending() {
                    match station_config(&credentials) {
                        Ok(config) => {
                            sta_config = Some(config);
                            reconnect_sta = true;
                            retry_config_at = Instant::now();
                            reconfigure = true;
                        }
                        // 凭据本身非法（SSID 或口令超出 esp-radio 的长度上限）。
                        // **不能**把 `sta_config` 置回 `None`：下面的 `station()` 会退化成
                        // `StationConfig::default()`（空 SSID + 开放网络），把已经连上的
                        // 路由器配置覆盖掉，而 `wifi.error` 还是空的——用户只会看到"Wi-Fi 掉了"。
                        Err(_) => {
                            // `error` 非空时 `ProvisioningStatus::report` 不会改写 `active`，
                            // 因此传 `None` 不会清掉正在回显的热点凭据。
                            source.report_provisioning(
                                desired,
                                None,
                                Some("wifi_credentials_invalid"),
                            );
                            // 保留上一次可用配置；不置 reconfigure，避免用空配置重配。
                        }
                    }
                }
                if reconfigure && Instant::now() >= retry_config_at {
                    let station = || Config::Station(sta_config.clone().unwrap_or_default());
                    // 同一模式的 set_config 不会停旧热点；换密码时先退出 AP 模式，踢出旧客户端。
                    let result = if applied.enabled && desired.enabled && applied != desired {
                        self.controller.set_config(&station())
                    } else if reconnect_sta {
                        let _ = embassy_time::with_timeout(
                            POLL_INTERVAL,
                            self.controller.disconnect_async(),
                        )
                        .await;
                        Ok(())
                    } else {
                        Ok(())
                    };
                    if !source.can_reconfigure() {
                        continue;
                    }
                    let result = result.and_then(|()| {
                        let config = match &settings {
                            Some(credentials) => {
                                let ap = access_point_config(credentials)?;
                                match sta_config.clone() {
                                    Some(sta) => Config::AccessPointStation(sta, ap),
                                    None => Config::AccessPoint(ap),
                                }
                            }
                            None => station(),
                        };
                        self.controller.set_config(&config)
                    });
                    if result.is_ok() {
                        applied = desired;
                        ap_reported = false;
                        reconnect_sta = false;
                        reconfigure = false;
                        connect_at = Instant::now();
                        source.report_provisioning(applied, None, None);
                    } else {
                        retry_config_at = Instant::now() + RETRY_INTERVAL;
                        source.report_provisioning(desired, None, Some("wifi_config_failed"));
                    }
                }
            }

            report_link_states(
                self.sta,
                self.ap,
                source,
                applied,
                settings.as_ref(),
                &mut observed_sta,
                &mut ap_reported,
            );
            if !reconfigure
                && sta_config.is_some()
                && !self.controller.is_connected()
                && Instant::now() >= connect_at
            {
                let start = Instant::now();
                let _ = select(self.controller.connect_async(), async {
                    loop {
                        Timer::after(POLL_INTERVAL).await;
                        if source.provisioning_request() != applied
                            || (source.can_reconfigure() && source.has_pending())
                            || start.elapsed() >= CONNECT_TIMEOUT
                        {
                            break;
                        }
                        report_link_states(
                            self.sta,
                            self.ap,
                            source,
                            applied,
                            settings.as_ref(),
                            &mut observed_sta,
                            &mut ap_reported,
                        );
                    }
                })
                .await;
                connect_at = Instant::now() + RETRY_INTERVAL;
            }
            Timer::after(POLL_INTERVAL).await;
        }
    }
}

fn report_link_states(
    sta: Stack<'_>,
    ap: Stack<'_>,
    source: &mut dyn CredentialSource,
    request: ProvisioningRequest,
    settings: Option<&WifiCredentials>,
    previous_sta: &mut WifiState,
    previous_ap: &mut bool,
) {
    let ipv4 = if sta.is_link_up() {
        sta.config_v4()
            .map(|config| config.address.address().octets())
    } else {
        None
    };
    let observed = WifiState {
        connected: ipv4.is_some(),
        ipv4,
    };
    if *previous_sta != observed {
        *previous_sta = observed;
        source.report(observed);
    }
    let ap_up = request.enabled && ap.is_link_up() && ap.is_config_up();
    if *previous_ap != ap_up {
        *previous_ap = ap_up;
        source.report_provisioning(request, settings.filter(|_| ap_up), None);
    }
}

fn station_config(credentials: &WifiCredentials) -> Result<StationConfig, WifiError> {
    Ok(StationConfig::default()
        .with_ssid(
            credentials
                .ssid
                .as_str()
                .try_into()
                .map_err(|_| WifiError::InvalidArguments)?,
        )
        .with_authentication(if credentials.password.is_empty() {
            AuthenticationMethodConfig::Open
        } else {
            AuthenticationMethodConfig::Wpa2Personal(
                credentials
                    .password
                    .as_str()
                    .try_into()
                    .map_err(|_| WifiError::InvalidArguments)?,
            )
        }))
}

fn access_point_config(credentials: &WifiCredentials) -> Result<AccessPointConfig, WifiError> {
    Ok(AccessPointConfig::default()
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
        .with_max_connections(1))
}

fn provision_credentials(mac: [u8; 6]) -> WifiCredentials {
    let rng = esp_hal::rng::Rng::new();
    // BLE 已开启，硬件 RNG 有 RF 熵源。拒绝不能整除的尾部区间，避免取模偏差。
    let code = loop {
        let sample = rng.random();
        if sample < 4_200_000_000 {
            break sample % 100_000_000;
        }
    };
    WifiCredentials {
        ssid: format!("ThermalCtl-{:02X}{:02X}{:02X}", mac[3], mac[4], mac[5]),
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
        if socket.bind(DHCP_SERVER_PORT).is_err() {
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
                let _ = embassy_time::with_timeout(
                    POLL_INTERVAL,
                    socket.send_to(&reply, (destination, DHCP_CLIENT_PORT)),
                )
                .await;
            }
        }
    }
}

/// DHCP DISCOVER → OFFER，REQUEST → ACK/NAK；忽略指向其他服务器的 REQUEST。
fn dhcp_reply(request: &[u8], reply: &mut [u8; 300]) -> Option<Ipv4Address> {
    const OPTIONS: usize = 240;
    const MAGIC: [u8; 4] = [99, 130, 83, 99];
    // Ethernet BOOTREQUEST；不支持外部 DHCP relay。
    if request.get(..4)? != [1, 1, 6, 0]
        || request.get(24..28)? != [0; 4]
        || request.get(236..240)? != MAGIC
    {
        return None;
    }
    let mut message = None;
    let mut requested_ip = None;
    let mut server = None;
    let mut options = &request[OPTIONS..];
    let mut end = false;
    while let Some((&kind, rest)) = options.split_first() {
        options = rest;
        match kind {
            0 => continue,
            255 => {
                end = true;
                break;
            }
            _ => {}
        }
        let (&len, rest) = options.split_first()?;
        let (value, remaining) = rest.split_at_checked(usize::from(len))?;
        options = remaining;
        match (kind, value) {
            (53, [value]) if message.is_none() => message = Some(*value),
            (50, [a, b, c, d]) if requested_ip.is_none() => {
                requested_ip = Some(Ipv4Address::new(*a, *b, *c, *d))
            }
            (54, [a, b, c, d]) if server.is_none() => {
                server = Some(Ipv4Address::new(*a, *b, *c, *d))
            }
            (50 | 53 | 54, _) => return None,
            _ => {}
        }
    }
    if !end || server.is_some_and(|address| address != AP_IPV4) {
        return None;
    }
    let ciaddr = Ipv4Address::new(request[12], request[13], request[14], request[15]);
    let response_type = match message? {
        1 => 2,
        3 if requested_ip.unwrap_or(ciaddr) == CLIENT_IPV4 => 5,
        3 => 6,
        _ => return None,
    };
    reply.fill(0);
    reply[..4].copy_from_slice(&[2, 1, 6, 0]);
    reply[4..8].copy_from_slice(&request[4..8]); // xid
    reply[10..12].copy_from_slice(&request[10..12]); // flags
    reply[28..44].copy_from_slice(&request[28..44]); // chaddr
    reply[236..OPTIONS].copy_from_slice(&MAGIC);
    let ip = AP_IPV4.octets();
    reply[OPTIONS..OPTIONS + 9].copy_from_slice(&[
        53,
        1,
        response_type,
        54,
        4,
        ip[0],
        ip[1],
        ip[2],
        ip[3],
    ]);
    if response_type == 6 {
        reply[OPTIONS + 9] = 255;
    } else {
        reply[16..20].copy_from_slice(&CLIENT_IPV4.octets()); // yiaddr
                                                              // Lease 为 3,600 秒；子网掩码 /24。不提供路由或 DNS。
        reply[OPTIONS + 9..OPTIONS + 22]
            .copy_from_slice(&[51, 4, 0, 0, 14, 16, 1, 4, 255, 255, 255, 0, 255]);
    }
    // 地址尚未生效时以广播发回（不能依赖 ARP）；续租时可以单播。
    Some(
        if response_type == 5 && ciaddr == CLIENT_IPV4 && request[10] & 0x80 == 0 {
            ciaddr
        } else {
            Ipv4Address::BROADCAST
        },
    )
}
