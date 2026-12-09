//! 无线模块入口（feature = "radio"）。
//!
//! 本文件由 lead 维护；`ble.rs`、`wifi.rs`、`http.rs` 的协议实现由无线实现者维护。
//! 关闭 `radio` feature 时本模块不参与编译，主构建只包含本地温控与串口功能。
//!
//! 接线方式（见 `task-7` 与 `firmware/.probe-radio/README.md`）：
//!
//! ```text
//! 1. main.rs 在 esp_hal::init 之后调用 esp_rtos::start(timg0.timer0, FROM_CPU_INTR0)；
//! 2. wifi::Sta::runner(WIFI, &mut NET_RESOURCES, seed) -> (Sta, embassy_net::Runner)；
//! 3. sta.stack() 取出 Stack（Copy），在进入 sta.run() 之前使用；
//! 4. 任务：net_runner.run() / ble::run(handlers, radio, resources) /
//!    http::OtaServer::new(token, update).serve(stack, http::HTTP_PORT) / sta.run(&mut creds)。
//! ```
//!
//! 凭据、配置持久化、令牌核销与 OTA 槽写入分别由 `src/store.rs`、`src/ota.rs`、`src/app.rs`
//! 通过 `wifi::CredentialSource`、`ble::BleHandlers`、`http::{TokenGate, OtaUpdate}` 实现。
//!
//! # 适配层（本文件）
//!
//! 四个 trait 的薄适配结构体都在这里，**不修改** `app.rs` / `store.rs` / `ota.rs`：
//!
//! - [`BleBridge`]：`ble::BleHandlers`，把校验后的动作投进 [`Mailbox`]（见下）；
//! - [`WifiBridge`]：`wifi::CredentialSource`，取凭据 / 上报 IPv4；
//! - [`TokenBridge`]：`http::TokenGate`，`check` 走只读 `UploadToken::verify`；
//! - [`OtaBridge`]：`http::OtaUpdate`，包装 `crate::ota::Session`。
//!
//! 分成四个小结构体而不是一个 `RadioBridge`，是为了满足借用检查：HTTP 分支需要
//! `&mut dyn OtaUpdate`，BLE 分支需要 `&mut dyn BleHandlers`，两者不能同时从同一个值
//! 借用。四个结构体各自持有 `&RefCell<..>`（不可变共享），内部按需 `borrow`/`borrow_mut`，
//! 因此可以同时存在于同一个 `join`。共享单元都是**单线程协作式**访问，
//! 且所有借用都在 `await` 之前释放（`RadioBridge` 的替代方案见汇报）。
//!
//! # [`Mailbox`]：把「应用/持久化」交还给温控主循环
//!
//! `Shared::apply_config` 需要 `Option<&Pwm>`，而 PWM 被温控主循环独占借用；
//! 因此 BLE 侧只做**同步校验**（`thermal_core` 的解析/校验），把结果投进 [`Mailbox`]，
//! 由主循环在下一次迭代（≤ `IDLE_MS`，即 2 ms）取出并完成应用 + 持久化。
//! 这也符合 `firmware/INTERFACES.md`「无线不得阻塞本地温控」。

use core::cell::RefCell;

use alloc::string::String;
use esp_bootloader_esp_idf::partitions::FlashStorage;
use thermal_core::config::DeviceConfig;
use thermal_core::ota::{TokenError, UploadToken};
use thermal_core::status::OtaState;

use crate::app::Shared;

pub mod ble;
pub mod http;
pub mod wifi;

use wifi::WifiCredentials;

/// 无线网络协议栈所需的套接字数量（HTTP OTA 上传使用）。
pub const NET_SOCKETS: usize = wifi::NET_SOCKETS;

/// 无线构建额外的堆（esp-radio 的 Wi-Fi/BLE blob 会大量 malloc）。
///
/// 取自 bootloader 回收区，见 `esp-alloc` 的 `#[ram(reclaimed)]`。
pub const RADIO_HEAP_SIZE: usize = 64 * 1024;

/// 无线待办：由 BLE 特征写入，由温控主循环消费。
///
/// 所有字段都是「已通过 `thermal_core` 校验、待应用/持久化」的数据，
/// 因此主循环取出后不需要再次校验（除配置频率需要与已初始化的 PWM 比较）。
#[derive(Default)]
pub struct Mailbox {
    /// 待应用的新配置（`DeviceConfig::from_json` 已校验）。
    pub config: Option<DeviceConfig>,
    /// `Shared::config` 已被就地修改（例如 rename），需要重新持久化。
    pub persist_config: bool,
    /// 待持久化的 Wi-Fi 凭据原文（协议 JSON，已校验）。
    pub wifi_json: Option<String>,
    /// 待交给 Wi-Fi 任务的凭据（已解析）。
    pub wifi_credentials: Option<WifiCredentials>,
}

impl Mailbox {
    /// 空邮箱。
    pub fn new() -> Self {
        Self::default()
    }
}

/// BLE 侧动作 → 共享状态 / [`Mailbox`]。
pub struct BleBridge<'a> {
    shared: &'a RefCell<Shared>,
    mailbox: &'a RefCell<Mailbox>,
    token: &'a RefCell<UploadToken>,
}

impl<'a> BleBridge<'a> {
    /// 借用共享状态、邮箱与设备唯一令牌。
    pub fn new(
        shared: &'a RefCell<Shared>,
        mailbox: &'a RefCell<Mailbox>,
        token: &'a RefCell<UploadToken>,
    ) -> Self {
        Self {
            shared,
            mailbox,
            token,
        }
    }
}

impl ble::BleHandlers for BleBridge<'_> {
    fn config_json(&mut self) -> Result<String, ()> {
        self.shared.borrow().config.to_json().map_err(|_| ())
    }

    fn apply_config(&mut self, json: &str) -> Result<(), ()> {
        // 同步校验（未知字段/版本/越界一律整体拒绝），应用与持久化交给主循环。
        let config = DeviceConfig::from_json(json).map_err(|_| ())?;
        self.mailbox.borrow_mut().config = Some(config);
        Ok(())
    }

    fn apply_wifi_credentials(
        &mut self,
        credentials: &WifiCredentials,
        raw_json: &str,
    ) -> Result<(), ()> {
        // 凭据不得回显：这里只转交，不打印、不写进状态对象。
        let mut mailbox = self.mailbox.borrow_mut();
        mailbox.wifi_json = Some(String::from(raw_json));
        mailbox.wifi_credentials = Some(credentials.clone());
        Ok(())
    }

    fn status_json(&mut self) -> Result<String, ()> {
        self.shared
            .borrow()
            .status_report()
            .to_json()
            .map_err(|_| ())
    }

    fn rename(&mut self, name: &str) -> Result<(), ()> {
        // `thermal_core::protocol::parse_control` 已校验 1..=24 个字符，
        // 这里就地生效（不依赖 PWM），持久化交给主循环。
        self.shared.borrow_mut().config.device_name = String::from(name);
        self.mailbox.borrow_mut().persist_config = true;
        Ok(())
    }

    fn authorize_ota(&mut self) -> Result<(), ()> {
        // 16 字节随机数来自硬件 TRNG。
        let rng = esp_hal::rng::Rng::new();
        let mut random = [0u8; 16];
        for chunk in random.chunks_mut(4) {
            chunk.copy_from_slice(&rng.random().to_le_bytes());
        }

        let now = embassy_time::Instant::now().as_secs();
        let mut token = self.token.borrow_mut();
        token.authorize(random, now);
        let hex = token.hex();
        drop(token);

        let mut shared = self.shared.borrow_mut();
        shared.upload_token = Some(String::from(hex.as_str()));
        shared.ota_state = OtaState::Authorized;
        shared.ota_error = None;
        shared.ota_progress_percent = 0;
        Ok(())
    }
}

/// 持久化层 → Wi-Fi 任务（凭据注入 + IPv4 上报）。
pub struct WifiBridge<'a> {
    shared: &'a RefCell<Shared>,
    mailbox: &'a RefCell<Mailbox>,
}

impl<'a> WifiBridge<'a> {
    /// 借用共享状态与邮箱。
    pub fn new(shared: &'a RefCell<Shared>, mailbox: &'a RefCell<Mailbox>) -> Self {
        Self { shared, mailbox }
    }
}

impl wifi::CredentialSource for WifiBridge<'_> {
    fn pending(&mut self) -> Option<WifiCredentials> {
        self.mailbox.borrow_mut().wifi_credentials.take()
    }

    fn report(&mut self, state: wifi::WifiState) {
        let mut shared = self.shared.borrow_mut();
        shared.wifi_connected = state.connected;
        shared.ipv4 = state.ipv4_string();
    }
}

/// 令牌校验 / 核销。
pub struct TokenBridge<'a> {
    token: &'a RefCell<UploadToken>,
}

impl<'a> TokenBridge<'a> {
    /// 借用设备唯一令牌。
    pub fn new(token: &'a RefCell<UploadToken>) -> Self {
        Self { token }
    }
}

impl http::TokenGate for TokenBridge<'_> {
    fn check(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        // 只读校验：失败的上传不消耗令牌。
        http::check_token(&self.token.borrow(), presented, now_secs)
    }

    fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        self.token.borrow_mut().consume(presented, now_secs)
    }
}

/// inactive OTA 槽写入 / 校验 / 切槽。
///
/// 两个生命周期参数：`'a` 是「借用共享单元的时长」，`'d` 是 flash 外设的生命周期；
/// 分开写是为了让 `&self`（短）能借用 `App<'d>`（长）里的 `RefCell<FlashStorage<'d>>`。
pub struct OtaBridge<'a, 'd> {
    shared: &'a RefCell<Shared>,
    flash: &'a RefCell<FlashStorage<'d>>,
    session: Option<crate::ota::Session>,
}

impl<'a, 'd> OtaBridge<'a, 'd> {
    /// 借用共享状态与 flash。
    pub fn new(shared: &'a RefCell<Shared>, flash: &'a RefCell<FlashStorage<'d>>) -> Self {
        Self {
            shared,
            flash,
            session: None,
        }
    }
}

/// `crate::ota::OtaError` → HTTP 语义：只有「镜像不合法」是 4xx，其余都是 5xx。
fn map_ota_error(error: crate::ota::OtaError) -> http::OtaError {
    match error {
        crate::ota::OtaError::Invalid(_) => http::OtaError::NotImage,
        _ => http::OtaError::Write,
    }
}

impl http::OtaUpdate for OtaBridge<'_, '_> {
    fn begin(&mut self, image_len: u32) -> Result<(), http::OtaError> {
        let mut flash = self.flash.borrow_mut();
        let session = crate::ota::Session::begin(&mut flash).map_err(map_ota_error)?;
        if image_len > session.capacity() {
            // HTTP 层已按协议上限拦截；这里再对槽容量做一次确认。
            return Err(http::OtaError::Write);
        }
        self.session = Some(session);
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<(), http::OtaError> {
        let mut flash = self.flash.borrow_mut();
        let session = self.session.as_mut().ok_or(http::OtaError::Write)?;
        session.push(&mut flash, data).map_err(map_ota_error)
    }

    fn finish(&mut self) -> Result<(), http::OtaError> {
        let session = self.session.take().ok_or(http::OtaError::Write)?;
        let mut flash = self.flash.borrow_mut();
        session.commit(&mut flash).map(|_| ()).map_err(map_ota_error)
    }

    fn abort(&mut self) {
        // `Session::abort` 消费自身且不切槽：直接丢弃即可，otadata 仍指向旧镜像。
        if let Some(session) = self.session.take() {
            let _ = session.abort();
        }
    }

    fn set_state(&mut self, state: OtaState, progress_percent: u8, error: Option<&str>) {
        let mut shared = self.shared.borrow_mut();
        shared.ota_state = state;
        shared.ota_progress_percent = progress_percent;
        shared.ota_error = error.map(String::from);
        if state == OtaState::Applying {
            // 令牌已核销（或即将核销），不再对外展示。
            shared.upload_token = None;
        }
    }
}

/// 从邮箱取出待办（主循环每个迭代调用一次）。
///
/// 返回值都是「已校验、待应用/持久化」的数据。
#[derive(Default)]
pub struct Pending {
    /// 待应用并持久化的配置。
    pub config: Option<DeviceConfig>,
    /// `Shared::config` 需要重新持久化。
    pub persist_config: bool,
    /// 待持久化的 Wi-Fi 凭据原文。
    pub wifi_json: Option<String>,
}

/// 取出邮箱里的持久化/应用待办（凭据解析结果留给 Wi-Fi 任务）。
pub fn take_pending(mailbox: &RefCell<Mailbox>) -> Pending {
    let mut mailbox = mailbox.borrow_mut();
    Pending {
        config: mailbox.config.take(),
        persist_config: core::mem::take(&mut mailbox.persist_config),
        wifi_json: mailbox.wifi_json.take(),
    }
}
