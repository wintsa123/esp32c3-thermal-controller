//! LEDC 三路 PWM：GPIO4 fan_a、GPIO18 fan_b、GPIO19 pump。
//!
//! # 占空比语义（反相开漏）
//!
//! 接口第 4 脚的 `dutyPercent` 定义为**释放时间比例**；而 MCU 侧的 LEDC 输出的是
//! **GPIO 高电平比例**。两者相反，所以：
//!
//! ```text
//! ledc_high_percent = 100 - dutyPercent
//! ```
//!
//! - `dutyPercent = 100` → LEDC 0% → GPIO 恒低 → 接口第 4 脚恒释放。
//! - `dutyPercent = 0`   → LEDC 100% → GPIO 恒高 → 接口第 4 脚恒拉低。
//!
//! 初始化完成后必须"各口释放"，即 LEDC 0%（`dutyPercent = 100`）。
//!
//! # 频率与分辨率
//!
//! 频率来自配置（风扇默认 25 kHz，水泵按配置）。LEDC 的 `频率 = 源时钟 / (分频 × 2^分辨率)`，
//! 且 esp-hal 要求分频落在 `256..=0x3FFFF`。ESP32-C3 的 LEDC 是 version 2，分辨率最高 14 bit
//! （ESP-IDF `soc_caps.h`: `SOC_LEDC_TIMER_BIT_WIDTH 14`）。本模块不去猜源时钟频率，而是
//! **从最高分辨率向下试配**，由 `Timer::configure` 自行校验并返回 `Err(Error::Divisor)`：
//! 第一个成功的组合就是该频率下可表示的最高分辨率。
//!
//! # 运行期频率修改
//!
//! `Channel` 在运行期持有定时器的共享引用（`&dyn TimerIFace`），而改频率需要
//! `Timer::configure(&mut self)`，两者互斥。因此 **PWM 频率只在启动时按配置设定**，
//! 运行期只更新占空比与 EN；改了频率的配置需要重启后生效（`app` 会置
//! `restart_required` 并由 `main` 触发软件复位，见 `app::Shared::apply_config`）。
//!
//! # 输出驱动方式
//!
//! 板上 J2.4/J3.4/J6.4 由分立开漏级驱动（"反相开漏"），MCU 侧 GPIO 是这一级的输入，
//! 必须能主动拉高才能导通，因此 LEDC 通道使用 `DriveMode::PushPull`。
//! 若实测发现外部级需要 MCU 侧高阻释放，只需把 `DRIVE_MODE` 改成 `DriveMode::OpenDrain`。

use esp_hal::{
    gpio::{DriveMode, interconnect::PeripheralOutput},
    ledc::{
        channel::{self, Channel, ChannelIFace, Number as ChannelNumber},
        timer::{self, LSClockSource, Number as TimerNumber, Timer, TimerIFace},
        Ledc, LowSpeed, LSGlobalClkSource,
    },
    time::Rate,
};

/// 三路输出的固定顺序：0 = fan_a（GPIO4）、1 = fan_b（GPIO18）、2 = pump（GPIO19）。
pub const OUTPUT_COUNT: usize = 3;

/// LEDC 通道的 GPIO 驱动方式，见模块注释。
const DRIVE_MODE: DriveMode = DriveMode::PushPull;

/// 初始化完成后各口释放：LEDC 高电平比例 0% ⇔ 接口释放比例 100%。
pub const RELEASED_PERCENT: f32 = 100.0;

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

/// 三路 PWM。
///
/// 定时器存放在模块级 `StaticCell` 中（`Channel` 需要 `&'static dyn TimerIFace`），
/// 因此本类型只在 `'static` 外设生命周期下可用（固件里 `Peripherals` 就是 `'static`）。
pub struct Pwm {
    channels: [Channel<'static, LowSpeed>; OUTPUT_COUNT],
    /// 每路的实际硬件频率，供配置比对与诊断使用（`app::Shared::apply_config`）。
    #[allow(dead_code)]
    active_hz: [u32; OUTPUT_COUNT],
}

impl Pwm {
    /// 按配置频率初始化三路 PWM，初始化后各口释放。
    ///
    /// 参数顺序固定为 fan_a(GPIO4)、fan_b(GPIO18)、pump(GPIO19)。
    pub fn new<A, B, C>(
        ledc_instance: esp_hal::peripherals::LEDC<'static>,
        fan_a_pin: A,
        fan_b_pin: B,
        pump_pin: C,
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
        let mut timer0 = ledc.timer::<LowSpeed>(TimerNumber::Timer0);
        configure_timer(&mut timer0, frequencies_hz[0])?;
        let mut timer1 = ledc.timer::<LowSpeed>(TimerNumber::Timer1);
        configure_timer(&mut timer1, frequencies_hz[1])?;
        let mut timer2 = ledc.timer::<LowSpeed>(TimerNumber::Timer2);
        configure_timer(&mut timer2, frequencies_hz[2])?;

        let timers: &'static [Timer<'static, LowSpeed>; OUTPUT_COUNT] =
            TIMERS.init([timer0, timer1, timer2]);

        let mut channel0 = ledc.channel::<LowSpeed>(ChannelNumber::Channel0, fan_a_pin);
        channel0
            .configure(channel::config::Config {
                timer: &timers[0],
                // 初始化即释放。
                duty_pct: ledc_high_percent(RELEASED_PERCENT),
                drive_mode: DRIVE_MODE,
            })
            .map_err(|_| PwmError::Channel)?;

        let mut channel1 = ledc.channel::<LowSpeed>(ChannelNumber::Channel1, fan_b_pin);
        channel1
            .configure(channel::config::Config {
                timer: &timers[1],
                duty_pct: ledc_high_percent(RELEASED_PERCENT),
                drive_mode: DRIVE_MODE,
            })
            .map_err(|_| PwmError::Channel)?;

        let mut channel2 = ledc.channel::<LowSpeed>(ChannelNumber::Channel2, pump_pin);
        channel2
            .configure(channel::config::Config {
                timer: &timers[2],
                duty_pct: ledc_high_percent(RELEASED_PERCENT),
                drive_mode: DRIVE_MODE,
            })
            .map_err(|_| PwmError::Channel)?;

        // Ledc 自身不含 Drop 逻辑，通道持的是寄存器块与定时器的静态引用，可以在此释放。
        drop(ledc);

        Ok(Self {
            channels: [channel0, channel1, channel2],
            active_hz: frequencies_hz,
        })
    }

    /// 写入某路的**接口释放比例**（协议 `dutyPercent`，0..=100）。
    ///
    /// 入参会被截断到 0..=100 并四舍五入；非有限值按 0 处理（故障安全：0 = 一直拉低）。
    pub fn set_release_percent(&mut self, index: usize, release_percent: f32) -> Result<(), PwmError> {
        let channel = self.channels.get(index).ok_or(PwmError::BadIndex)?;
        channel
            .set_duty(ledc_high_percent(release_percent))
            .map_err(|_| PwmError::Channel)
    }

    /// 让某路保持释放（`dutyPercent = 100`）。用于 `two_wire`（只做电源启停）。
    #[allow(dead_code)]
    pub fn release(&mut self, index: usize) -> Result<(), PwmError> {
        self.set_release_percent(index, RELEASED_PERCENT)
    }

    /// 释放全部三路（进入安全状态时使用）。
    #[allow(dead_code)]
    pub fn release_all(&mut self) {
        for index in 0..OUTPUT_COUNT {
            let _ = self.set_release_percent(index, RELEASED_PERCENT);
        }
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

/// 把接口释放比例换算成 LEDC 的 GPIO 高电平比例（u8，0..=100）。
///
/// 非有限值按 0（一直拉低）处理，是故障安全方向。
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
