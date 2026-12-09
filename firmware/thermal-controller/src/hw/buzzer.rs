//! 蜂鸣器（GPIO7，BEEP_EN，高电平开启 BZ1 板载 12 V 有源蜂鸣器）。
//!
//! 构造即关闭：上电安全默认的一部分，在任何 PWM 初始化之前完成。
//! 报警节拍由 `alarm_pattern` 按 tick 序号产生：有故障时 250 ms 响、750 ms 停。

use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

/// 蜂鸣器。
pub struct Buzzer<'d> {
    pin: Output<'d>,
}

impl<'d> Buzzer<'d> {
    /// 创建并立即关闭蜂鸣器。
    pub fn new(pin: impl OutputPin + 'd) -> Self {
        Self {
            pin: Output::new(pin, Level::Low, OutputConfig::default()),
        }
    }

    /// 开启。
    pub fn on(&mut self) {
        self.pin.set_high();
    }

    /// 关闭。
    pub fn off(&mut self) {
        self.pin.set_low();
    }

    /// 报警节拍：`active` 为真时每 4 个 tick 响 1 个（250 ms 响 / 750 ms 停）。
    ///
    /// `tick_index` 单调递增即可；只做整数取模，不依赖绝对时间。
    pub fn alarm_pattern(&mut self, tick_index: u32, active: bool) {
        if active && tick_index % 4 == 0 {
            self.on();
        } else {
            self.off();
        }
    }
}
