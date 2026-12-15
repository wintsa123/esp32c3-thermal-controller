//! Rev M。泵和两路风扇各自使用一对 EN 与 PWM 引脚。
//! 斩波直接控制电源。四线控制脚采用反相开漏，通道高电平时间与释放时间互补。

//! # 频率与分辨率
//!
//! 频率来自配置。4 线是控制脚 PWM 载波频率（散热风扇按 Intel 规范 25 kHz）；
//! 2/3 线是 **EN 斩波频率**（风扇建议 100–1000 Hz，默认 250 Hz）。
//! LEDC 的 `频率 = 源时钟 / (分频 × 2^分辨率)`，且 esp-hal 要求分频落在 `256..=0x3FFFF`。
//! ESP32-C3 的 LEDC 是 version 2，分辨率最高 14 bit（ESP-IDF `soc_caps.h`:
//! `SOC_LEDC_TIMER_BIT_WIDTH 14`）。本模块不去猜源时钟频率，而是**从最高分辨率向下试配**，
//! 由 `Timer::configure` 自行校验并返回 `Err(Error::Divisor)`：第一个成功的组合就是该频率下
//! 可表示的最高分辨率。
//!
//! # 运行期频率修改
//!
//! `Channel` 在运行期持有定时器的共享引用（`&dyn TimerIFace`），而改频率需要
//! `Timer::configure(&mut self)`，两者互斥。因此 **PWM 频率只在启动时按配置设定**，
//! 运行期只更新占空比；改了频率（或 `mode`）的配置需要重启后生效（`app` 会置
//! `restart_required` 并由 `main` 触发软件复位，见 `app::Shared::apply_config`）。
//!
//! # 输出驱动方式与 EN 的安全默认
//!
//! 板上 J2.4/J3.4/J6.4 由分立开漏级驱动（"反相开漏"），MCU 侧 GPIO 是这一级的输入，
//! 必须能主动拉高才能导通，因此控制脚通道使用 `DriveMode::PushPull`。
//!
//! 交出斩波的 EN 由 `Power` 先配成"输出使能 + 低电平"（上电安全默认），再用
//! [`Output::into_peripheral_output`] 冻结成 LEDC 的输出信号：冻结后 LEDC 只把波形接进
//! 这个脚，不会改焊盘配置（`DriveMode::PushPull` 与 `OutputConfig::default()` 一致）。
//! 由于 esp-hal 的 `Output` / `OutputSignal` 析构**不复位焊盘**，即使 LEDC 初始化中途失败，
//! 三路 EN 也保持低电平（断电），不会浮空。
//!
//! 若实测发现外部级需要 MCU 侧高阻释放，只需把 `DRIVE_MODE` 改成 `DriveMode::OpenDrain`。

use esp_hal::{
    gpio::{
        interconnect::{OutputSignal, PeripheralOutput},
        DriveMode, Output,
    },
    ledc::{
        channel::{self, Channel, ChannelIFace, Number as ChannelNumber},
        timer::{self, LSClockSource, Number as TimerNumber, Timer, TimerIFace},
        Ledc, LowSpeed, LSGlobalClkSource,
    },
    time::Rate,
};
use thermal_core::channel::{ChannelPlan, ChannelRoute};

/// 三路输出的固定顺序：0 = fan_a（GPIO4）、1 = fan_b（GPIO18）、2 = pump（GPIO19）。
pub const OUTPUT_COUNT: usize = thermal_core::channel::OUTPUT_COUNT;

/// 控制脚通道的 GPIO 驱动方式，见模块注释。
const DRIVE_MODE: DriveMode = DriveMode::PushPull;

/// PWM 输出初值，供电关闭，控制脚释放。
const INITIAL_HIGH_PERCENT: u8 = 0;

/// 可试配的最高分辨率位数。ESP32-C3 支持到 14 bit；更高的位数 `Duty::try_from` 会失败并被跳过。
const MAX_DUTY_BITS: u32 = 14;

/// PWM 错误。所有错误都不 panic，调用方决定安全动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PwmError {
    /// 频率为 0、超过硬件可表示范围，或没有可用定时器。
    Frequency,
    /// 通道索引越界。
    BadIndex,
    /// LEDC 通道配置被拒绝。
    Channel,
}

/// 需要交给 LEDC 斩波的三路 EN。
///
/// 字段为 `None` = 该路 EN 仍由 `Power` 直接驱动（4 线/独立 PWM，或这路根本不需要斩波）。
pub struct EnPins {
    pub fan_a: Option<Output<'static>>,
    pub fan_b: Option<Output<'static>>,
    /// `PUMP_EN`（GPIO5）。
    pub pump: Option<Output<'static>>,
}

/// 三路 PWM。
///
/// 定时器存放在模块级 `StaticCell` 中（`Channel` 需要 `&'static dyn TimerIFace`），
/// 因此本类型只在 `'static` 外设生命周期下可用（固件里 `Peripherals` 就是 `'static`）。
pub struct Pwm {
    channels: [Channel<'static, LowSpeed>; OUTPUT_COUNT],
    /// 开机时确定的通道挂载计划（运行期不变）。
    plan: ChannelPlan,
    /// 每路的实际硬件频率，供配置比对与诊断使用（`app::Shared::apply_config`）。
    #[allow(dead_code)]
    active_hz: [u32; OUTPUT_COUNT],
}

impl Pwm {
    /// 按配置频率与挂载计划初始化三路 PWM，初始化后各口释放 / 各 EN 断电。
    ///
    /// 参数顺序固定为 fan_a(GPIO4)、fan_b(GPIO18)、pump(GPIO19)；`plan` 决定哪一路改挂
    /// EN（此时用 `en` 里对应的信号，而不是控制脚）。
    pub fn new<A, B, C>(
        ledc_instance: esp_hal::peripherals::LEDC<'static>,
        fan_a_pin: A,
        fan_b_pin: B,
        pump_pin: C,
        plan: ChannelPlan,
        en: EnPins,
        frequencies_hz: [u32; OUTPUT_COUNT],
    ) -> Result<Self, PwmError>
    where
        A: PeripheralOutput<'static>,
        B: PeripheralOutput<'static>,
        C: PeripheralOutput<'static>,
    {
        let mut ledc = Ledc::new(ledc_instance);
        // 显式选 APB 时钟，避免依赖复位默认值。
        ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);

        // 定时器先配置好、再放进 StaticCell 取得稳定地址；之后只作为共享引用交给通道。
        // 频率试配在任何通道（也就是任何引脚）被占用之前完成，失败时立即返回。
        let mut timer0 = ledc.timer::<LowSpeed>(TimerNumber::Timer0);
        configure_timer(&mut timer0, frequencies_hz[0])?;
        let mut timer1 = ledc.timer::<LowSpeed>(TimerNumber::Timer1);
        configure_timer(&mut timer1, frequencies_hz[1])?;
        let mut timer2 = ledc.timer::<LowSpeed>(TimerNumber::Timer2);
        configure_timer(&mut timer2, frequencies_hz[2])?;

        let timers: &'static [Timer<'static, LowSpeed>; OUTPUT_COUNT] =
            TIMERS.init([timer0, timer1, timer2]);

        // EN 焊盘在 `Power::new` 里已经是"输出使能 + 低电平"；这里只把它冻结成 LEDC 输出信号。
        // （见模块注释：失败路径上焊盘仍保持低电平。）
        let mut fan_a_en = en.fan_a.map(Output::into_peripheral_output);
        let mut fan_b_en = en.fan_b.map(Output::into_peripheral_output);
        let mut pump_en = en.pump.map(Output::into_peripheral_output);

        let mut channel0 = bind(&ledc, ChannelNumber::Channel0, plan.route(0), fan_a_pin, &mut fan_a_en)?;
        configure_channel(&mut channel0, &timers[0])?;

        let mut channel1 = bind(&ledc, ChannelNumber::Channel1, plan.route(1), fan_b_pin, &mut fan_b_en)?;
        configure_channel(&mut channel1, &timers[1])?;

        let mut channel2 = bind(&ledc, ChannelNumber::Channel2, plan.route(2), pump_pin, &mut pump_en)?;
        configure_channel(&mut channel2, &timers[2])?;

        // Ledc 自身不含 Drop 逻辑，通道持的是寄存器块与定时器的静态引用，可以在此释放。
        drop(ledc);

        Ok(Self {
            channels: [channel0, channel1, channel2],
            plan,
            active_hz: frequencies_hz,
        })
    }

    /// 开机时确定的通道挂载计划（运行期不变）。
    pub fn plan(&self) -> ChannelPlan {
        self.plan
    }

    /// 按通道计划写入某路的控制量。
    ///
    /// - [`ChannelRoute::ControlPin`]：参数是**接口释放比例**（反相开漏，0..=100）；
    /// - [`ChannelRoute::FanEn`] / [`ChannelRoute::PumpEn`]：参数是 **EN 导通占空比**
    ///   （非反相，0..=100；0 = 恒低 = 断电，100 = 恒高 = 全速无斩波）；
    ///
    /// 入参会被截断到 0..=100 并四舍五入；非有限值按各自的故障安全方向处理
    /// （控制脚 → 释放；EN → 断电）。索引越界返回 [`PwmError::BadIndex`]，不 panic。
    pub fn set_percent(&mut self, index: usize, percent: f32) -> Result<(), PwmError> {
        let route = self.plan.route(index).ok_or(PwmError::BadIndex)?;
        let channel = self.channels.get(index).ok_or(PwmError::BadIndex)?;
        let high = match route {
            // 反相开漏控制脚：入参是接口释放比例。
            ChannelRoute::ControlPin => ledc_high_percent(percent),
            // EN 斩波：入参就是导通占空比。
            ChannelRoute::FanEn | ChannelRoute::PumpEn => clamp_percent(percent),
        };
        channel.set_duty(high).map_err(|_| PwmError::Channel)
    }

    /// 某路实际生效的硬件频率。用于 `app::Shared::apply_config` 判断是否需要重启。
    #[allow(dead_code)]
    pub fn frequency_hz(&self, index: usize) -> Option<u32> {
        self.active_hz.get(index).copied()
    }
}

/// 模块级定时器存放区。`Pwm::new` 只调用一次 `init`（固件里 PWM 只初始化一次）。
static TIMERS: static_cell::StaticCell<[Timer<'static, LowSpeed>; OUTPUT_COUNT]> =
    static_cell::StaticCell::new();

/// 把一路通道绑到它的引脚上。
///
/// 只有 [`ChannelRoute::FanEn`] / [`ChannelRoute::PumpEn`] 才消耗移交来的 EN 信号；
/// 缺少斩波引脚时停止初始化，禁止将供电占空比送往信号脚。
fn bind<P: PeripheralOutput<'static>>(
    ledc: &Ledc<'static>,
    number: ChannelNumber,
    route: Option<ChannelRoute>,
    control_pin: P,
    en: &mut Option<OutputSignal<'static>>,
) -> Result<Channel<'static, LowSpeed>, PwmError> {
    if matches!(
        route,
        Some(ChannelRoute::FanEn) | Some(ChannelRoute::PumpEn)
    ) {
        if let Some(signal) = en.take() {
            return Ok(ledc.channel::<LowSpeed>(number, signal));
        }
        return Err(PwmError::Channel);
    }
    Ok(ledc.channel::<LowSpeed>(number, control_pin))
}

/// 用初值配置一路通道。
fn configure_channel(
    channel: &mut Channel<'static, LowSpeed>,
    timer: &'static Timer<'static, LowSpeed>,
) -> Result<(), PwmError> {
    channel
        .configure(channel::config::Config {
            timer,
            duty_pct: INITIAL_HIGH_PERCENT,
            drive_mode: DRIVE_MODE,
        })
        .map_err(|_| PwmError::Channel)
}

/// 把接口释放比例换算成 LEDC 的 GPIO 高电平比例（u8，0..=100）。
///
/// 非有限值按 0（高电平 0% = 一直释放）处理，与既有 4 线行为一致。
fn ledc_high_percent(release_percent: f32) -> u8 {
    if !release_percent.is_finite() {
        return 0;
    }
    let clamped = if release_percent < 0.0 {
        0.0
    } else if release_percent > 100.0 {
        100.0
    } else {
        release_percent
    };
    let high = 100.0 - clamped;
    // 四舍五入到整数百分比；钳位保证 0..=100。
    let rounded = high + 0.5;
    if rounded <= 0.0 {
        0
    } else if rounded >= 100.0 {
        100
    } else {
        rounded as u8
    }
}

/// 把 EN 斩波的导通占空比换算成 LEDC 的 GPIO 高电平比例（非反相，u8 0..=100）。
///
/// 非有限值按 0（断电）处理：这是 EN 的故障安全方向。
fn clamp_percent(duty_percent: f32) -> u8 {
    if !duty_percent.is_finite() {
        return 0;
    }
    let clamped = if duty_percent < 0.0 {
        0.0
    } else if duty_percent > 100.0 {
        100.0
    } else {
        duty_percent
    };
    let rounded = clamped + 0.5;
    if rounded >= 100.0 {
        100
    } else {
        rounded as u8
    }
}

/// 用从高到低的分辨率试探，直到硬件接受该频率。
///
/// `Timer::configure` 内部会算 `divisor = (源时钟 << 8) / (频率 × 2^分辨率)` 并要求落在
/// `256..=0x3FFFF`：分辨率过高会被拒绝，因此第一个成功的就是该频率下可表示的最高分辨率。
fn configure_timer(timer: &mut Timer<'static, LowSpeed>, frequency_hz: u32) -> Result<(), PwmError> {
    if frequency_hz == 0 {
        return Err(PwmError::Frequency);
    }

    let mut bits = MAX_DUTY_BITS;
    loop {
        if let Ok(duty) = timer::config::Duty::try_from(bits) {
            let config = timer::config::Config {
                duty,
                clock_source: LSClockSource::APBClk,
                frequency: Rate::from_hz(frequency_hz),
            };
            if timer.configure(config).is_ok() {
                return Ok(());
            }
        }
        if bits <= 1 {
            return Err(PwmError::Frequency);
        }
        bits -= 1;
    }
}
