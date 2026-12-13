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
    channel::{fan_en_duty_percent, ChannelPlan, ChannelRoute},
    config::{DeviceConfig, OutputId, OutputMode},
    control::{self, Faults, OutputCommand},
    fan_test::{self, TemporaryFan},
    history::History,
    ntc::NtcFault,
    records::{SampleInput, RECORD_PERIOD_MS},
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
/// 定时重启的对外状态（由 App 主循环维护，供 BLE/HTTP 状态快照展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RebootState {
    pub enabled: bool,
    /// 0 = 每天，1 = 每周。
    pub mode: u8,
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    /// 距下一次重启的秒数；未启用或未校准时为 `None`。
    pub next_in_seconds: Option<u32>,
}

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
    pub history: History,
    /// 定时重启设置与下一次触发倒计时。
    pub reboot: RebootState,
    /// 本 tick 判定的"风扇是否在工作"（`OutputCommand.power`，任一风扇供电即 true）。
    /// 运行记录只在工作期间采样：上升沿开一条新记录、下降沿结束记录。
    pub fan_working: bool,
    /// 运行记录采样累加（毫秒，按 250 ms tick 的实际间隔累加；每 3 000 ms 一个采样点）。
    pub record_elapsed_ms: u32,
    /// 待交给运行记录模块的采样（在 tick 内同步取值，主循环负责落盘）。
    pub record_pending: Option<SampleInput>,
    /// OTA 等异步路径请求尽快把运行记录落盘（记录继续，仅落盘一页）。
    pub record_flush_requested: bool,
    /// 复位类路径请求立即结束运行记录（风扇停止 / 重启前）。
    pub record_finish_requested: bool,
    /// 已请求结束记录、即将复位：在真正复位前禁止再开新记录。
    pub record_hold: bool,
    pub temporary_fan: TemporaryFan,
    temporary_applied: bool,
    automatic_last_tick: bool,
    automatic_tach_window: bool,
    latest_window_automatic: bool,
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
    /// ESP 热点的期望状态与实际运行态。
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
            history: History::default(),
            reboot: RebootState::default(),
            fan_working: false,
            record_elapsed_ms: 0,
            record_pending: None,
            record_flush_requested: false,
            record_finish_requested: false,
            record_hold: false,
            temporary_fan: TemporaryFan::default(),
            temporary_applied: false,
            automatic_last_tick: false,
            automatic_tach_window: false,
            latest_window_automatic: false,
            ota_state: OtaState::Idle,
            ota_progress_percent: 0,
            ota_error: None,
            upload_token: None,
            #[cfg(feature = "radio")]
            ota_reboot_at: None,
            #[cfg(feature = "radio")]
            wifi_provisioning: crate::radio::wifi::ProvisioningStatus::default(),
            hardware_fault: false,
            restart_required: false,
            restart_pending_ticks: 0,
            tick_index: 0,
        }
    }

    /// 接收、校验、切槽到重启期间只允许一个 OTA 会话。
    pub fn ota_busy(&self) -> bool {
        matches!(
            self.ota_state,
            OtaState::Receiving | OtaState::Verifying | OtaState::Applying
        )
    }

    pub fn temporary_busy(&self) -> bool {
        self.temporary_applied || self.temporary_fan.target().is_some()
    }

    pub fn temporary_update_due(&self, now_ms: u64) -> bool {
        self.temporary_applied != self.temporary_fan.target().is_some()
            || self.temporary_fan.due(now_ms)
    }

    pub fn temporary_allowed(&self) -> bool {
        !self.hardware_fault
            && !self.faults.any()
            && !self.ota_busy()
            && !self.restart_required
            && self.temperature_c.is_some_and(f32::is_finite)
    }

    /// 根据最近温度重算自动 EN，用于临时控制的共享供电校验。
    pub fn automatic_fan_power(&self) -> bool {
        self.config.groups.iter().any(|group| {
            group.outputs.iter().any(|id| *id != OutputId::Pump)
                && control::group_command(&self.config, group, self.temperature_c, self.faults)
                    .power
        })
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
        report.ota_state = self.ota_state;
        report.ota_progress_percent = self.ota_progress_percent;
        report.ota_error = self.ota_error.clone();
        report.ota_upload_token = self.upload_token.clone();
        report
    }

    /// 应用一份新配置。
    ///
    /// 占空比/曲线/MinStart 下一 tick 即生效；但 **PWM 频率与通道挂载只在启动时按配置设定**：
    /// 频率改动需要 `Timer::configure(&mut self)`，与通道持有的共享引用互斥；`mode` 改动会改变
    /// 通道挂在第 4 脚控制脚还是 EN 脚，运行期无法改（见 `hw::pwm`、`thermal_core::channel`）。
    /// 因此这里比较"配置频率 vs 当前硬件频率"和"配置挂载计划 vs 当前挂载计划"，
    /// 任一不一致就置 `restart_required`，由 `main` 延时软件复位让新设置生效。
    pub fn apply_config(&mut self, config: DeviceConfig, pwm: Option<&Pwm>) {
        // PWM 不可用（初始化失败）时不要置 `restart_required`：那会导致"改一次配置就重启一次"，
        // 而重启后 PWM 依旧失败、自检依旧失败，形成无意义的重启循环。
        // 此时负载本来就由 `hardware_fault` 强制断电，重启不会让频率或挂载生效。
        if let Some(pwm) = pwm {
            for (index, id) in OUTPUT_ORDER.iter().enumerate() {
                let wanted = frequency_of(&config, *id);
                if pwm.frequency_hz(index) != Some(wanted) {
                    self.restart_required = true;
                }
            }
            if pwm.plan() != ChannelPlan::for_config(&config) {
                self.restart_required = true;
            }
        }
        self.replace_config(config);
    }

    /// 曲线事务不会变更 PWM 频率。任一温控参数变更后，旧统计和测速结果失效。
    pub fn replace_config(&mut self, config: DeviceConfig) {
        if self.config.groups != config.groups
            || self.config.outputs != config.outputs
            || self.config.over_temp_c != config.over_temp_c
            || self.config.ntc_supply_mv != config.ntc_supply_mv
        {
            self.history.reset();
            self.automatic_tach_window = false;
            self.latest_window_automatic = false;
            for output in &mut self.outputs {
                output.rpm = None;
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
///
/// tick 内只做同步取值；风扇工作期间每累计 3 000 ms 产生一个采样点放进
/// [`Shared::record_pending`]，由主循环负责落盘（flash 借用不进入这里）。
pub fn tick(shared: &mut Shared, io: &mut Io<'_>, tick_ms: u32, now_ms: u64) {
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

    // ---- 3. 按原曲线求三路自动命令，再尝试仅覆盖目标风扇 ----
    let mut commands = [OutputCommand {
        duty_percent: 0.0,
        pwm_active: false,
        power: false,
    }; 3];
    for group in &shared.config.groups {
        let command = control::group_command(&shared.config, group, temperature_c, faults);
        for &id in &group.outputs {
            commands[index_of(id)] = command;
        }
    }
    let automatic_fan_power = commands[0].power || commands[1].power;
    let mut fan_power = automatic_fan_power;
    let mut pump_power = commands[2].power;
    let hardware_ok = io.pwm.is_some() && !shared.hardware_fault;
    let automatic = hardware_ok && shared.temporary_allowed();
    let was_overridden = shared.temporary_applied;
    let temporary = shared.temporary_fan.target().and_then(|(mode, id)| {
        let allowed =
            automatic && fan_test::can_override(&shared.config, mode, id, automatic_fan_power);
        let tach_window = tach_counts.and_then(|counts| {
            let ppr = shared.config.output(id)?.ppr;
            let rpm = measured_rpm(counts[index_of(id)], window_ms, ppr)?;
            Some((window_ms, rpm))
        });
        shared.temporary_fan.tick(now_ms, allowed, tach_window)
    });
    if let Some(id) = temporary {
        commands[index_of(id)].duty_percent = 100.0;
        // 临时控制也是"风扇在工作"（记录以此判据开/关记录段）。
        commands[index_of(id)].power = true;
        fan_power = true;
    }
    shared.temporary_applied = temporary.is_some();

    // ---- 4. 写 PWM 与电源 EN ----
    //
    // 通道挂载在开机时按 `mode` 决定（`thermal_core::channel`，运行期不变）：
    // - 4 线/独立 PWM：通道挂在第 4 脚控制脚，写**接口释放比例**（反相开漏）；
    // - 2 线/3 线：通道挂在 EN 脚做**斩波**，写**导通占空比**（非反相，0 = 断电、100 = 恒高）。
    // 曲线给出的占空比在 2/3 线模式下就是斩波占空比（`minStartPercent` 同样生效）。
    //
    // 共用 FAN_EN（GPIO6）：斩波占空比取两只风扇要求值的**最大值**（安全侧，不让任何一只
    // 欠供电；4 线风扇只要上电就需要满档供电，因此混装时 EN 不会被斩波）；
    // "是否上电"仍取两者的 OR（`automatic_fan_power` / `fan_power`）。
    // 斩波中的 EN 由 LEDC 通道持有，`Power::set_fans` / `set_pump` 对它们是空操作。
    if !hardware_ok {
        fan_power = false;
        pump_power = false;
    }
    let plan = io.pwm.as_ref().map(Pwm::plan);
    let fan_en_duty = match plan {
        Some(plan) => fan_en_duty_percent(
            [plan.chopped(0), plan.chopped(1)],
            [commands[0].duty_percent, commands[1].duty_percent],
            fan_power,
        ),
        None => 0.0,
    };
    for (index, command) in commands.iter().enumerate() {
        let percent = match plan.and_then(|plan| plan.route(index)) {
            // 4 线/独立 PWM：接口释放比例。
            Some(ChannelRoute::ControlPin) => command.duty_percent,
            // 2/3 线但不占用 EN 的那只风扇：通道恒释放，调速由共用 EN 承担。
            Some(ChannelRoute::ReleasedControlPin) => pwm::RELEASED_PERCENT,
            // 共用 FAN_EN：导通占空比（最大值）。
            Some(ChannelRoute::FanEn) => fan_en_duty,
            // PUMP_EN：导通占空比；未请求上电即 0（断电）。
            Some(ChannelRoute::PumpEn) => {
                if pump_power {
                    command.duty_percent
                } else {
                    0.0
                }
            }
            // PWM 不可用：不写任何通道（负载由硬件故障路径保持断电）。
            None => 0.0,
        };
        // 只要 PWM 存在就写（与既有行为一致：`hardware_fault` 只在 PWM 初始化失败时置位，
        // 此时 `io.pwm` 已经是 `None`，根本走不到这里）。
        if let Some(pwm) = io.pwm.as_mut() {
            let _ = pwm.set_percent(index, percent);
        }
        // 上报的是该路的**命令值**：4 线 = 接口释放比例，2/3 线 = 斩波占空比（0 = 断电）。
        shared.outputs[index].duty_percent = if hardware_ok {
            command.duty_percent
        } else {
            0.0
        };
    }
    io.power.set_fans(fan_power);
    io.power.set_pump(pump_power);

    // ---- 5. 正常转速仍按组选择；历史只接受全程处于常规温控的窗口 ----
    let normal = automatic && temporary.is_none();
    shared.automatic_tach_window &= shared.automatic_last_tick;
    if let Some(counts) = tach_counts {
        shared.latest_window_automatic = shared.automatic_tach_window;
        shared.automatic_tach_window = true;
        for (index, id) in OUTPUT_ORDER.iter().copied().enumerate() {
            shared.outputs[index].rpm = rpm_for(&shared.config, id, counts[index], window_ms);
        }
    }
    shared.latest_window_automatic &= normal;
    shared.automatic_last_tick = normal;
    let history_outputs = shared.outputs.clone().map(|mut output| {
        if !shared.latest_window_automatic {
            output.rpm = None;
        }
        output
    });
    shared.history.tick(
        tick_ms,
        temperature_c.filter(|_| normal && !was_overridden),
        &history_outputs,
    );

    // ---- 6. 故障报警 ----
    let alarm = faults.any() || shared.hardware_fault;
    io.buzzer.alarm_pattern(shared.tick_index, alarm);

    // ---- 7. 运行记录采样：只在风扇工作期间，每 3 000 ms 一个点 ----
    //
    // "风扇在工作"直接用控制层给出的 `OutputCommand.power`（`power = duty > 0`，见
    // `thermal_core::control::group_command`），不在这里重新判温度；硬件故障时负载实际
    // 断电，因此一律视为不工作。记录按"工作段"组织：上升沿开始一条新记录、下降沿结束。
    let fan_working = hardware_ok && (commands[0].power || commands[1].power);
    let rising = fan_working && !shared.fan_working;
    shared.fan_working = fan_working;

    // **只在 tick 内同步取值**：把三路读数拷贝成 `SampleInput`，落盘（需要 flash）由主循环完成。
    let sample = SampleInput {
        // 温度无效（NTC/ADC 故障）由记录模块写 -128 哨兵。
        temperature_c,
        rpm_a: shared.outputs[0].rpm,
        rpm_b: shared.outputs[1].rpm,
    };
    if !fan_working {
        shared.record_elapsed_ms = 0;
    } else if rising {
        // 风扇开始工作：记录起点即第 0 个点（第 i 个点的时间 = i × 3 s）。
        shared.record_elapsed_ms = 0;
        shared.record_pending = Some(sample);
    } else {
        shared.record_elapsed_ms = shared.record_elapsed_ms.saturating_add(tick_ms);
        if shared.record_elapsed_ms >= RECORD_PERIOD_MS {
            shared.record_elapsed_ms %= RECORD_PERIOD_MS;
            shared.record_pending = Some(sample);
        }
    }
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
    measured_rpm(count, window_ms, output.ppr)
}

fn measured_rpm(count: u32, window_ms: u32, ppr: u8) -> Option<u32> {
    control::rpm_from_count(count, window_ms, ppr).filter(|rpm| *rpm != 0)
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
