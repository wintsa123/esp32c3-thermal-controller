//! 共享状态与本地温控 tick。
//!
//! 温控主循环（`main`）每 250 ms 调用一次 [`tick`]：采样 → 求命令 → 写 PWM/EN → 更新状态。
//! **完全不依赖网络或 BLE**：无线断开、OTA 进行中都不影响这里。
//!
//! 所有可测逻辑都在 `thermal-core`（曲线插值、最小启动占空比、故障判定、RPM 换算），
//! 本模块只负责编排与 IO。

use alloc::string::String;

use thermal_core::{
    FIRMWARE_VERSION,
    config::{DeviceConfig, OutputId, OutputMode},
    control::{self, Faults},
    ntc::NtcFault,
    status::{OtaState, OutputStatus, StatusReport},
};

use crate::hw::{buzzer::Buzzer, ntc::Ntc, power::Power, pwm, pwm::Pwm, tach::Tach};

/// 三路输出的固定顺序与状态上报顺序一致：fan_a、fan_b、pump。
pub const OUTPUT_ORDER: [OutputId; 3] = [OutputId::FanA, OutputId::FanB, OutputId::Pump];

/// 逻辑输出 → 数组下标。
pub const fn index_of(id: OutputId) -> usize {
    match id {
        OutputId::FanA => 0,
        OutputId::FanB => 1,
        OutputId::Pump => 2,
    }
}

/// 共享状态。由 `main` 独占持有并逐 tick 传给 [`tick`]。
///
/// 无线模块需要的字段（配置、故障、OTA 状态、凭据令牌）都在这里；
/// 跨线程共享时由 lead/fw-radio 决定封装方式（当前实现是单线程超级循环）。
///
/// `ota_*` / `wifi_*` / `ipv4` 等字段只在 `feature = "radio"` 打开时被读写，
/// 默认（无无线）构建下保留字段以便同一份状态结构复用。
#[allow(dead_code)]
pub struct Shared {
    /// 当前生效配置。
    pub config: DeviceConfig,
    /// 最近一次判定的故障。
    pub faults: Faults,
    /// 最近一次温度（`None` = 不可用）。
    pub temperature_c: Option<f32>,
    /// 最近一次 NTC 采样电压（伏；`None` = ADC 读取失败）。上板诊断用。
    pub last_volts: Option<f32>,
    /// 三路输出状态（顺序同 [`OUTPUT_ORDER`]）。
    pub outputs: [OutputStatus; 3],
    /// OTA 状态。
    pub ota_state: OtaState,
    /// OTA 进度百分比。
    pub ota_progress_percent: u8,
    /// OTA 错误文本（不回显凭据）。
    pub ota_error: Option<String>,
    /// OTA 上传令牌（十六进制）。属于设备状态的一部分，不是凭据。
    pub upload_token: Option<String>,
    /// 升级应答已排队发送，延迟复位以便手机收到结果。
    #[cfg(feature = "radio")]
    pub ota_reboot_at: Option<embassy_time::Instant>,
    /// Wi-Fi 是否已连接。
    pub wifi_connected: bool,
    /// IPv4 地址。
    pub ipv4: Option<String>,
    /// ESP 热点配网状态；用户提供的 STA 凭据不进入状态对象。
    #[cfg(feature = "radio")]
    pub wifi_provisioning: crate::radio::wifi::ProvisioningStatus,
    /// 硬件初始化失败（PWM 等）：保持全部负载断电。
    pub hardware_fault: bool,
    /// 配置里的 PWM 频率与当前硬件频率不一致，需重启生效。
    pub restart_required: bool,
    /// `restart_required` 置位后经过的 tick 数（用于延时复位）。
    pub restart_pending_ticks: u32,
    /// tick 序号（蜂鸣节拍用）。
    pub tick_index: u32,
}

/// `device_name` / `status_report` / `apply_config` 是给无线（`feature = "radio"`）用的接口，
/// 默认构建下不会被调用。
#[allow(dead_code)]
impl Shared {
    /// 用配置初始化状态。
    pub fn new(config: DeviceConfig) -> Self {
        Self {
            config,
            faults: Faults::default(),
            temperature_c: None,
            last_volts: None,
            outputs: [
                OutputStatus {
                    duty_percent: 0.0,
                    rpm: None,
                },
                OutputStatus {
                    duty_percent: 0.0,
                    rpm: None,
                },
                OutputStatus {
                    duty_percent: 0.0,
                    rpm: None,
                },
            ],
            ota_state: OtaState::Idle,
            ota_progress_percent: 0,
            ota_error: None,
            upload_token: None,
            #[cfg(feature = "radio")]
            ota_reboot_at: None,
            wifi_connected: false,
            ipv4: None,
            #[cfg(feature = "radio")]
            wifi_provisioning: {
                // 默认**开启热点配网**：设备一上电就有 192.168.4.1 可达，
                // 于是 `GET /log`、`GET /status` 与 Wi-Fi OTA 在串口/BLE 都不好用
                // 时仍然可用（热点是 WPA2 密码保护的本地链路）。
                // 用户在 App 里关掉 `wifi.setEnabled` 后即不再开启。
                let mut provisioning = crate::radio::wifi::ProvisioningStatus::default();
                provisioning.set_enabled(true);
                provisioning
            },
            hardware_fault: false,
            restart_required: false,
            restart_pending_ticks: 0,
            tick_index: 0,
        }
    }

    /// 接收、校验、切槽到重启期间只允许一个 OTA 会话。
    #[cfg(feature = "radio")]
    pub fn ota_busy(&self) -> bool {
        matches!(
            self.ota_state,
            OtaState::Receiving | OtaState::Verifying | OtaState::Applying
        )
    }

    /// 设备名（来自配置）。
    pub fn device_name(&self) -> &str {
        &self.config.device_name
    }

    /// 组装状态对象（供 BLE 状态特征读取）。
    pub fn status_report(&self) -> StatusReport {
        let mut report = StatusReport::new();
        report.firmware_version = String::from(FIRMWARE_VERSION);
        report.device_name = self.config.device_name.clone();
        report.temperature_c = self.temperature_c;
        report.faults = self.faults;
        for (index, output) in self.outputs.iter().enumerate() {
            report.outputs[index] = output.clone();
        }
        report.wifi_connected = self.wifi_connected;
        report.ipv4 = self.ipv4.clone();
        report.ota_state = self.ota_state;
        report.ota_progress_percent = self.ota_progress_percent;
        report.ota_error = self.ota_error.clone();
        report.ota_upload_token = self.upload_token.clone();
        report
    }

    /// 应用一份新配置。
    ///
    /// 占空比/曲线/MinStart 下一 tick 即生效；但 **PWM 频率只在启动时按配置设定**
    /// （运行期改频率需要 `Timer::configure(&mut self)`，与通道持有的共享引用互斥，见 `hw::pwm`）。
    /// 因此这里比较"配置频率 vs 当前硬件频率"，不一致就置 `restart_required`，
    /// 由 `main` 延时软件复位让新频率生效。
    pub fn apply_config(&mut self, config: DeviceConfig, pwm: Option<&Pwm>) {
        // PWM 不可用（初始化失败）时不要置 `restart_required`：那会导致"改一次配置就重启一次"，
        // 而重启后 PWM 依旧失败、自检依旧失败，形成无意义的重启循环。
        // 此时负载本来就由 `hardware_fault` 强制断电，重启不会让频率生效。
        if pwm.is_some() {
            for (index, id) in OUTPUT_ORDER.iter().enumerate() {
                let wanted = frequency_of(&config, *id);
                let active = pwm.and_then(|pwm| pwm.frequency_hz(index));
                if active != Some(wanted) {
                    self.restart_required = true;
                }
            }
        }
        self.config = config;
    }

    /// 复位需求是否应该在本次 tick 之后执行（延时 2 s，避开正在进行的 OTA）。
    pub fn should_restart(&self) -> bool {
        if !self.restart_required {
            return false;
        }
        if self.ota_state == OtaState::Receiving
            || self.ota_state == OtaState::Verifying
            || self.ota_state == OtaState::Applying
        {
            return false;
        }
        // 8 × 250 ms = 2 s
        self.restart_pending_ticks >= 8
    }
}

/// 一次 tick 需要的硬件句柄。
pub struct Io<'a> {
    /// 负载电源 EN。
    pub power: &'a mut Power<'static>,
    /// 三路 PWM；`None` = PWM 初始化失败，此时任何负载都不得上电。
    pub pwm: &'a mut Option<Pwm>,
    /// 蜂鸣器。
    pub buzzer: &'a mut Buzzer<'static>,
    /// NTC。
    pub ntc: &'a mut Ntc<'static>,
    /// 测速。
    pub tach: &'a mut Tach,
}

/// 本地温控 tick（周期 250 ms）。
pub fn tick(shared: &mut Shared, io: &mut Io<'_>, tick_ms: u32) {
    shared.tick_index = shared.tick_index.wrapping_add(1);
    if shared.restart_required {
        shared.restart_pending_ticks = shared.restart_pending_ticks.saturating_add(1);
    }

    // 配置里的 `ntcSupplyMv` 即时生效：它只参与换算与门限计算，不涉及硬件寄存器，
    // 所以不必像 PWM 频率那样靠复位。否则用户在台面重新标定后，值会被静默丢弃。
    io.ntc.set_supply_mv(shared.config.ntc_supply_mv);

    // ---- 1. NTC 采样与故障判定 ----
    let supply_volts = io.ntc.supply_volts();
    let volts = io.ntc.sample_volts();
    let (temperature_c, ntc_fault) = thermal_core::ntc::read_temperature(volts, supply_volts);
    shared.temperature_c = temperature_c;
    shared.last_volts = volts;

    let mut faults = Faults::default();
    match ntc_fault {
        Some(NtcFault::Short) => faults.ntc_short = true,
        Some(NtcFault::Open) => faults.ntc_open = true,
        Some(NtcFault::AdcError) => faults.adc_error = true,
        None => {}
    }
    if let Some(temperature) = temperature_c {
        if temperature >= shared.config.over_temp_c {
            faults.over_temperature = true;
        }
    }
    shared.faults = faults;

    // ---- 2. 测速窗口 ----
    let tach_counts = io.tach.tick(tick_ms);
    let window_ms = io.tach.last_window_ms();

    // ---- 3. 逐组求命令并写 PWM / EN ----
    let mut fan_power = false;
    let mut pump_power = false;

    for group_index in 0..shared.config.groups.len() {
        // 命令计算只读配置，但写回状态需要 &mut，所以先取出命令再释放配置借用。
        let command = {
            let config = &shared.config;
            let group = &config.groups[group_index];
            match temperature_c {
                // 温度可用：按曲线求命令（超温/故障时由 thermal-core 强制风扇全速）。
                Some(temperature) => {
                    control::group_command(config, group, Some(temperature), faults)
                }
                // 温度不可用：安全默认（风扇 100%、水泵按缺液保护关闭）。
                None => control::output_command(config, group, None, faults),
            }
        };

        for id in shared.config.groups[group_index].outputs.iter().copied() {
            let index = index_of(id);

            match id {
                OutputId::FanA | OutputId::FanB => fan_power |= command.power,
                OutputId::Pump => pump_power |= command.power,
            }

            if let Some(pwm) = io.pwm.as_mut() {
                // `two_wire` 只做电源启停：PWM 脚保持释放，占空比交给 EN。
                let release = if command.pwm_active {
                    command.duty_percent
                } else {
                    pwm::RELEASED_PERCENT
                };
                // PWM 写入失败不回滚：下一 tick 会重写；状态里仍上报命令值。
                let _ = pwm.set_release_percent(index, release);
            }

            shared.outputs[index].duty_percent = command.duty_percent;
        }
    }

    // ---- 4. 电源 EN（PWM 初始化失败时强制断电）----
    if io.pwm.is_none() || shared.hardware_fault {
        fan_power = false;
        pump_power = false;
    }
    io.power.set_fans(fan_power);
    io.power.set_pump(pump_power);

    // ---- 5. 转速上报 ----
    if let Some(counts) = tach_counts {
        for (index, id) in OUTPUT_ORDER.iter().copied().enumerate() {
            shared.outputs[index].rpm = rpm_for(&shared.config, id, counts[index], window_ms);
        }
    }

    // ---- 6. 故障报警 ----
    let alarm = faults.any() || shared.hardware_fault;
    io.buzzer.alarm_pattern(shared.tick_index, alarm);
}

/// 某输出对应槽的 RPM。只有"组里指定的测速输出"且不是 `two_wire` 时才上报。
fn rpm_for(config: &DeviceConfig, id: OutputId, count: u32, window_ms: u32) -> Option<u32> {
    let group = config.group_of(id)?;
    if group.tach_output != Some(id) {
        return None;
    }
    let output = config.output(id)?;
    if output.mode == OutputMode::TwoWire {
        // 两线负载没有 FG，RPM 不可用。
        return None;
    }
    control::rpm_from_count(count, window_ms, output.ppr)
}

/// 配置里某输出的频率；缺项时用协议默认（风扇 25 kHz，水泵同风扇默认）。
pub fn frequency_of(config: &DeviceConfig, id: OutputId) -> u32 {
    match config.output(id) {
        Some(output) => output.frequency_hz,
        None => DEFAULT_FREQUENCY_HZ,
    }
}

/// 缺省 PWM 频率（协议里风扇接口默认 25 kHz）。
pub const DEFAULT_FREQUENCY_HZ: u32 = 25_000;
