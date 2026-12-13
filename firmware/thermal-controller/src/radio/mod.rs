//! 无线模块入口（feature = "radio"）。
//!
//! BLE 与两个 Wi-Fi HTTP 入口共享 OTA 状态，只有一个入口可写 inactive 槽。
//! 无线端的配置和 STA 凭据进入邮箱，由本地温控循环应用并持久化；热点口令只保留在内存。

use core::cell::RefCell;

use alloc::string::String;
use esp_bootloader_esp_idf::{
    ota_updater::OtaUpdater,
    partitions::{
        AppPartitionSubType, FlashStorage, PARTITION_TABLE_MAX_LEN, read_partition_table,
    },
};
use thermal_core::config::{DeviceConfig, OutputId, replace_curves};
use thermal_core::control::OperationInterlock;
use thermal_core::fan_test::{self, FanMode};
use thermal_core::ota::{TokenError, UploadToken};
use thermal_core::protocol::RebootSchedule;
use thermal_core::status::OtaState;

use crate::app::Shared;

pub mod ble;
/// BLE 事件诊断日志（静态队列，由主循环写串口）。
pub mod diag;
pub mod http;
pub mod wifi;

use crate::store::{RebootSettings, Storage};
use wifi::HotspotCredentials;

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
    /// 立即重启请求（通过 CONTROL `system.reboot`）。
    pub reboot_now: bool,
    /// 待应用的定时重启设置（已持久化，主循环据此校准倒计时）。
    pub reboot_schedule: Option<RebootSchedule>,
}

impl Mailbox {
    fn config_in_flight(&self) -> bool {
        self.config.is_some() || self.persist_config
    }

    /// 空邮箱。
    pub fn new() -> Self {
        Self::default()
    }
}

fn interlock(shared: &Shared, mailbox: &Mailbox) -> OperationInterlock {
    OperationInterlock {
        ota: shared.ota_busy(),
        temporary_fan: shared.temporary_busy(),
        config_pending: mailbox.config_in_flight(),
    }
}

/// 组装**完整**状态 JSON：供 BLE 的 STATUS 特征使用（链路已加密 + bonding）。
///
/// 含热点 `ssid`/`password` 与 `ota.uploadToken`，**绝不能用于明文 HTTP**——
/// 明文通道请用 [`status_json_redacted`]。
///
/// 只在长度不超过 [`thermal_core::STATUS_MAX_BYTES`] 时返回（BLE 特征的容量上限）。
pub fn status_json(shared: &Shared) -> Option<String> {
    let mut report = base_status_value(shared)?;
    let root = report.as_object_mut()?;

    root.insert(
        "temporaryFan".into(),
        serde_json::to_value(&shared.temporary_fan).ok()?,
    );
    let wifi_status = &shared.wifi_provisioning;
    let ap = wifi_status.active_credentials();
    // 用 `as_object_mut` 而不是 `Value` 下标赋值：下标赋值在目标不是对象时会 panic
    // （`serde_json` 的 `index_or_insert` 只对 Null 生效），而本工程是 `panic-halt`。
    {
        let wifi = root.get_mut("wifi")?.as_object_mut()?;
        wifi.insert("enabled".into(), wifi_status.enabled.into());
        wifi.insert("apActive".into(), wifi_status.ap_active().into());
        wifi.insert("ssid".into(), ap.map(|ap| ap.ssid.as_str()).into());
        wifi.insert("password".into(), ap.map(|ap| ap.password.as_str()).into());
        wifi.insert("apIpv4".into(), ap.map(|_| wifi::AP_IPV4_TEXT).into());
        wifi.insert("error".into(), wifi_status.error.into());
    }
    {
        let ota = root.get_mut("ota")?.as_object_mut()?;
        ota.insert(
            "transports".into(),
            serde_json::json!({"wifi": true, "ble": true}),
        );
    }
    insert_reboot_state(root, shared);

    let json = serde_json::to_string(&report).ok()?;
    (json.len() <= thermal_core::STATUS_MAX_BYTES).then_some(json)
}

/// 组装**脱敏**状态 JSON：供明文 HTTP 的 `GET /status` 使用。
///
/// 明文通道上**永不下发**任何凭据或令牌：热点 `ssid`/`password`/`apIpv4` 与
/// `ota.uploadToken` 一律置 `null`，令牌只保留"是否已授权"这一位信息
/// （`ota.authorized`）。否则同网段的任何人都能：
/// 1. 读到热点口令；2. 在 `ota.authorize` 之后轮询拿到一次性上传令牌并抢先刷入任意固件。
pub fn status_json_redacted(shared: &Shared) -> Option<String> {
    let mut report = base_status_value(shared)?;
    let root = report.as_object_mut()?;

    let wifi_status = &shared.wifi_provisioning;
    {
        let wifi = root.get_mut("wifi")?.as_object_mut()?;
        wifi.insert("enabled".into(), wifi_status.enabled.into());
        wifi.insert("apActive".into(), wifi_status.ap_active().into());
        wifi.insert("error".into(), wifi_status.error.into());
        wifi.insert("ssid".into(), serde_json::Value::Null);
        wifi.insert("password".into(), serde_json::Value::Null);
        wifi.insert("apIpv4".into(), serde_json::Value::Null);
    }
    {
        let ota = root.get_mut("ota")?.as_object_mut()?;
        ota.insert("uploadToken".into(), serde_json::Value::Null);
        ota.insert("authorized".into(), shared.upload_token.is_some().into());
        ota.insert(
            "transports".into(),
            serde_json::json!({"wifi": true, "ble": true}),
        );
    }
    insert_reboot_state(root, shared);

    let json = serde_json::to_string(&report).ok()?;
    // 脱敏后不会比完整版更长，但保持同一上限检查，BLE 与 HTTP 的契约一致。
    (json.len() <= thermal_core::STATUS_MAX_BYTES).then_some(json)
}

/// 把定时重启状态插入状态对象（完整版与脱敏版共用；不是凭据）。
fn insert_reboot_state(
    root: &mut serde_json::Map<String, serde_json::Value>,
    shared: &Shared,
) {
    let reboot = &shared.reboot;
    let mode = if reboot.enabled {
        serde_json::Value::from(if reboot.mode == 1 { "weekly" } else { "daily" })
    } else {
        serde_json::Value::Null
    };
    root.insert(
        "reboot".into(),
        serde_json::json!({
            "enabled": reboot.enabled,
            "mode": mode,
            "weekday": reboot.weekday,
            "hour": reboot.hour,
            "minute": reboot.minute,
            "nextInSeconds": reboot.next_in_seconds,
        }),
    );
}

/// 状态对象 → `serde_json::Value`（公共前缀）。
fn base_status_value(shared: &Shared) -> Option<serde_json::Value> {
    let base = shared.status_report().to_json().ok()?;
    serde_json::from_str(&base).ok()
}

/// BLE 侧动作 → 共享状态 / [`Mailbox`]。
pub struct BleBridge<'a, 'd> {
    shared: &'a RefCell<Shared>,
    mailbox: &'a RefCell<Mailbox>,
    token: &'a RefCell<UploadToken>,
    storage: Option<&'a Storage>,
    flash: &'a RefCell<FlashStorage<'d>>,
}

impl<'a, 'd> BleBridge<'a, 'd> {
    /// 借用共享状态、邮箱与设备唯一令牌。
    pub fn new(
        shared: &'a RefCell<Shared>,
        mailbox: &'a RefCell<Mailbox>,
        token: &'a RefCell<UploadToken>,
        storage: Option<&'a Storage>,
        flash: &'a RefCell<FlashStorage<'d>>,
    ) -> Self {
        Self {
            shared,
            mailbox,
            token,
            storage,
            flash,
        }
    }
}

impl BleBridge<'_, '_> {
    fn config_write_allowed(&self) -> bool {
        let shared = self.shared.borrow();
        interlock(&shared, &self.mailbox.borrow()).idle()
    }
}

impl ble::BleHandlers for BleBridge<'_, '_> {
    fn config_json(&mut self) -> Result<String, ()> {
        self.shared.borrow().config.to_json().map_err(|_| ())
    }

    fn apply_config(&mut self, json: &str) -> Result<(), ()> {
        if !self.config_write_allowed() {
            return Err(());
        }
        if let Ok(config) = DeviceConfig::from_json(json) {
            self.mailbox.borrow_mut().config = Some(config);
            return Ok(());
        }
        // 以设备当前配置构造候选；只有持久化成功才替换，回读不会把失败误报为成功。
        let mut shared = self.shared.borrow_mut();
        let candidate = replace_curves(&shared.config, json).map_err(|_| ())?;
        if candidate != shared.config {
            self.storage
                .ok_or(())?
                .save_config(&mut self.flash.borrow_mut(), &candidate)
                .map_err(|_| ())?;
            shared.replace_config(candidate);
        }
        Ok(())
    }

    fn status_json(&mut self) -> Result<String, ()> {
        let mut shared = self.shared.borrow_mut();
        if shared.upload_token.is_some()
            && !shared.ota_busy()
            && !self
                .token
                .borrow()
                .is_active(embassy_time::Instant::now().as_secs())
        {
            shared.upload_token = None;
            // 取消或未提交的 OTA 不应让界面在令牌过期后永久禁用临时控制。
            if shared.ota_state == OtaState::Authorized {
                shared.ota_state = OtaState::Idle;
            }
        }
        status_json(&shared).ok_or(())
    }

    fn history_json(&mut self, output: OutputId) -> Result<String, ()> {
        self.shared.borrow().history.snapshot(output).ok_or(())
    }

    fn start_fan(&mut self, mode: FanMode, output: OutputId) -> Result<(), ()> {
        if !self.config_write_allowed()
            || self
                .token
                .borrow()
                .is_active(embassy_time::Instant::now().as_secs())
        {
            return Err(());
        }
        let mut shared = self.shared.borrow_mut();
        if !shared.temporary_allowed()
            || !fan_test::can_override(&shared.config, mode, output, shared.automatic_fan_power())
        {
            return Err(());
        }
        shared
            .temporary_fan
            .start(mode, output)
            .then_some(())
            .ok_or(())
    }

    fn stop_fan(&mut self) {
        self.shared.borrow_mut().temporary_fan.stop();
    }

    fn rename(&mut self, name: &str) -> Result<(), ()> {
        if !self.config_write_allowed() {
            return Err(());
        }
        // `thermal_core::protocol::parse_control` 已校验 1..=24 个字符，
        // 这里就地生效（不依赖 PWM），持久化交给主循环。
        self.shared.borrow_mut().config.device_name = String::from(name);
        self.mailbox.borrow_mut().persist_config = true;
        Ok(())
    }

    fn set_wifi_enabled(&mut self, enabled: bool) -> Result<(), ()> {
        {
            let shared = self.shared.borrow();
            if shared.wifi_provisioning.enabled == enabled {
                return Ok(()); // 状态相同：不磨损 Flash，也不重新生成凭据。
            }
            if shared.ota_busy() || shared.temporary_busy() {
                return Err(());
            }
        }
        // 先持久化再 ACK；写失败保留原请求状态，App 可重试。
        self.storage
            .ok_or(())?
            .save_hotspot_enabled(&mut self.flash.borrow_mut(), enabled)
            .map_err(|_| ())?;
        self.shared
            .borrow_mut()
            .wifi_provisioning
            .set_enabled(enabled);
        Ok(())
    }

    fn request_records_finish(&mut self) {
        // BLE host runner 退出会软复位（自愈）：复位前结束当前运行记录。
        self.shared.borrow_mut().record_finish_requested = true;
    }

    fn reboot(&mut self) -> Result<(), ()> {
        let shared = self.shared.borrow();
        if shared.ota_busy() || shared.temporary_busy() {
            return Err(());
        }
        drop(shared);
        self.mailbox.borrow_mut().reboot_now = true;
        Ok(())
    }

    fn set_reboot_schedule(&mut self, schedule: RebootSchedule) -> Result<(), ()> {
        if self.shared.borrow().ota_busy() {
            return Err(());
        }
        let storage = self.storage.ok_or(())?;
        let mut flash = self.flash.borrow_mut();
        let mut settings = storage.load_settings(&mut flash);
        settings.reboot = RebootSettings {
            enabled: schedule.enabled,
            mode: if matches!(schedule.mode, thermal_core::protocol::RebootMode::Weekly) {
                1
            } else {
                0
            },
            weekday: schedule.weekday,
            hour: schedule.hour,
            minute: schedule.minute,
            delay_secs: schedule.delay_seconds,
        };
        // 先持久化再 ACK；写失败保留原设置，App 可重试。
        storage
            .save_settings(&mut flash, &settings)
            .map_err(|_| ())?;
        drop(flash);
        self.mailbox.borrow_mut().reboot_schedule = Some(schedule);
        Ok(())
    }

    fn authorize_ota(&mut self) -> Result<(), ()> {
        if !self.config_write_allowed() {
            // 避免覆盖在途会话状态或它已经校验过的 HTTP 令牌。
            return Err(());
        }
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

/// ESP 的持久化开关请求 → Wi-Fi 任务；驱动运行状态反向同步到 BLE。
pub struct WifiBridge<'a> {
    shared: &'a RefCell<Shared>,
}

impl<'a> WifiBridge<'a> {
    pub fn new(shared: &'a RefCell<Shared>) -> Self {
        Self { shared }
    }
}

impl wifi::HotspotSource for WifiBridge<'_> {
    fn provisioning_request(&self) -> wifi::ProvisioningRequest {
        self.shared.borrow().wifi_provisioning.request()
    }

    fn report_provisioning(
        &mut self,
        request: wifi::ProvisioningRequest,
        active: Option<&HotspotCredentials>,
        error: Option<&'static str>,
    ) {
        self.shared
            .borrow_mut()
            .wifi_provisioning
            .report(request, active, error);
    }

    fn can_reconfigure(&self) -> bool {
        !self.shared.borrow().ota_busy()
    }

    fn disable_hotspot(&mut self) {
        // 空闲超时自动关闭：等价于 App 下发 `wifi.setEnabled(false)`。
        self.shared
            .borrow_mut()
            .wifi_provisioning
            .disable_after_idle();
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
    fn hotspot_proof(&self, nonce: &str, now_secs: u64) -> Option<[u8; 32]> {
        self.token.borrow().hotspot_proof(nonce, now_secs)
    }

    fn check(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        // 只读校验：失败的上传不消耗令牌。
        http::check_token(&self.token.borrow(), presented, now_secs)
    }

    fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        self.token.borrow_mut().consume(presented, now_secs)
    }
}

/// 运行记录（时间序列）的 HTTP 只读视图：列表来自 RAM 元数据，数据从 flash 槽位分块读取。
///
/// 所有方法都是**同步**的：读 flash 时只把字节拷进调用方缓冲，绝不跨 `await` 持有
/// `RefCell` 借用（HTTP 层读完再写 socket）。
pub struct RecordBridge<'a, 'd> {
    shared: &'a RefCell<Shared>,
    records: &'a RefCell<crate::records::RecordStore>,
    storage: Option<&'a Storage>,
    flash: &'a RefCell<FlashStorage<'d>>,
}

impl<'a, 'd> RecordBridge<'a, 'd> {
    /// 借用共享状态、运行记录状态与 flash。
    pub fn new(
        shared: &'a RefCell<Shared>,
        records: &'a RefCell<crate::records::RecordStore>,
        storage: Option<&'a Storage>,
        flash: &'a RefCell<FlashStorage<'d>>,
    ) -> Self {
        Self {
            shared,
            records,
            storage,
            flash,
        }
    }
}

impl http::RecordSource for RecordBridge<'_, '_> {
    fn ota_busy(&self) -> bool {
        self.shared.borrow().ota_busy()
    }

    fn records_json(&mut self) -> Option<String> {
        // 列表来自 RAM 里的记录元数据（≤10 条），不读 flash。
        self.records.borrow().records_json()
    }

    fn record_header(&mut self, id: u32) -> Option<thermal_core::records::RecordInfo> {
        self.records.borrow().header_of(id)
    }

    fn read_samples(&mut self, id: u32, start_sample: u32, buf: &mut [u8]) -> Option<usize> {
        let storage = self.storage?;
        let records = self.records.borrow();
        let mut flash = self.flash.borrow_mut();
        records.read_samples(storage, &mut flash, id, start_sample, buf)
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
    mailbox: &'a RefCell<Mailbox>,
}

impl<'a, 'd> OtaBridge<'a, 'd> {
    /// 借用共享状态与 flash。
    pub fn new(
        shared: &'a RefCell<Shared>,
        flash: &'a RefCell<FlashStorage<'d>>,
        mailbox: &'a RefCell<Mailbox>,
    ) -> Self {
        Self {
            shared,
            flash,
            session: None,
            mailbox,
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

/// 在没有 factory 分区的双槽布局中，先确认 `otadata` 指向实际启动的镜像。
fn check_ota_target(flash: &mut FlashStorage<'_>) -> Result<(), http::OtaError> {
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let running = read_partition_table(flash, &mut buffer)
        .and_then(|table| table.booted_partition())
        .map_err(|_| http::OtaError::Write)?
        .ok_or(http::OtaError::Write)?;
    let running =
        AppPartitionSubType::try_from(running.raw_subtype()).map_err(|_| http::OtaError::Write)?;
    if !matches!(
        running,
        AppPartitionSubType::Ota0 | AppPartitionSubType::Ota1
    ) {
        return Err(http::OtaError::Write);
    }
    let mut updater = OtaUpdater::new(flash, &mut buffer).map_err(|_| http::OtaError::Write)?;
    let selected = updater
        .selected_partition()
        .map_err(|_| http::OtaError::Write)?;
    if selected == AppPartitionSubType::Factory && running == AppPartitionSubType::Ota0 {
        // 空 otadata 时 bootloader 回退到 ota_0。先登记同一个启动槽，不能直接写该槽。
        updater
            .ota_data()
            .and_then(|mut data| data.set_current_app_partition(running))
            .map_err(|_| http::OtaError::Write)?;
    } else if selected != running {
        return Err(http::OtaError::Write);
    }
    let (_, target) = updater
        .next_partition()
        .map_err(|_| http::OtaError::Write)?;
    if !matches!(
        (running, target),
        (AppPartitionSubType::Ota0, AppPartitionSubType::Ota1)
            | (AppPartitionSubType::Ota1, AppPartitionSubType::Ota0)
    ) {
        return Err(http::OtaError::Write);
    }
    Ok(())
}

impl http::OtaUpdate for OtaBridge<'_, '_> {
    fn begin(&mut self, image_len: u32) -> Result<(), http::OtaError> {
        // 三个入口在同一 executor 上协作运行；检查与占用之间没有 await。
        {
            let shared = self.shared.borrow();
            if shared.restart_required || !interlock(&shared, &self.mailbox.borrow()).idle() {
                return Err(http::OtaError::Busy);
            }
        }
        {
            // OTA 会写入另一个 OTA 槽并在成功切槽后延迟复位：先请主循环把运行记录
            // 落盘一页（主循环每 2 ms 走一步，下一次 `step` 就会处理；最多丢未落盘的一页）。
            let mut shared = self.shared.borrow_mut();
            shared.record_flush_requested = true;
        }
        let mut flash = self.flash.borrow_mut();
        check_ota_target(&mut flash)?;
        let session = crate::ota::Session::begin(&mut flash).map_err(map_ota_error)?;
        if image_len > session.capacity() {
            // HTTP 层已按协议上限拦截；这里再对槽容量做一次确认。
            return Err(http::OtaError::Write);
        }
        self.session = Some(session);
        self.set_state(OtaState::Receiving, 0, None);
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
        session
            .commit(&mut flash)
            .map(|_| ())
            .map_err(map_ota_error)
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

    fn schedule_reboot(&mut self) {
        let mut shared = self.shared.borrow_mut();
        if shared.ota_state == OtaState::Applying {
            shared.ota_reboot_at =
                Some(embassy_time::Instant::now() + embassy_time::Duration::from_secs(2));
        }
    }

    fn status_json(&mut self) -> Option<String> {
        // HTTP 是明文通道：只回脱敏版本（无凭据、无令牌）。
        status_json_redacted(&self.shared.borrow())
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
    /// 立即重启请求。
    pub reboot_now: bool,
    /// 待校准的定时重启设置。
    pub reboot_schedule: Option<RebootSchedule>,
}

/// 取出邮箱里的持久化/应用待办（凭据解析结果留给 Wi-Fi 任务）。
pub fn take_pending(mailbox: &RefCell<Mailbox>) -> Pending {
    let mut mailbox = mailbox.borrow_mut();
    Pending {
        config: mailbox.config.take(),
        persist_config: core::mem::take(&mut mailbox.persist_config),
        reboot_now: core::mem::take(&mut mailbox.reboot_now),
        reboot_schedule: mailbox.reboot_schedule.take(),
    }
}
