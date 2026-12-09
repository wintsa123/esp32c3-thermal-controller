//! 负载电源 EN 控制。
//!
//! 引脚（Rev I 交接文档，固定不可配置）：
//! - GPIO5  PUMP_EN：高开低关，控制 J2.2（水泵 12 V）。
//! - GPIO6  FAN_EN ：高开低关，**同时**控制 J3.2、J6.2（两只风扇共用受控 12 V）。
//!
//! 构造即拉低：这是上电安全默认，必须在任何 PWM 初始化之前完成。

use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

/// 负载电源开关。
pub struct Power<'d> {
    pump_en: Output<'d>,
    fan_en: Output<'d>,
}

impl<'d> Power<'d> {
    /// 创建并**立即**把两路 EN 拉低（高开低关 → 低 = 关）。
    pub fn new(pump_en: impl OutputPin + 'd, fan_en: impl OutputPin + 'd) -> Self {
        Self {
            // Level::Low 在 `Output::new` 里先设电平再切输出方向，避免上电瞬间的毛刺。
            pump_en: Output::new(pump_en, Level::Low, OutputConfig::default()),
            fan_en: Output::new(fan_en, Level::Low, OutputConfig::default()),
        }
    }

    /// 关闭全部负载电源（安全状态）。
    pub fn all_off(&mut self) {
        self.set_pump(false);
        self.set_fans(false);
    }

    /// 水泵电源。`false` 为关闭。
    pub fn set_pump(&mut self, on: bool) {
        if on {
            self.pump_en.set_high();
        } else {
            self.pump_en.set_low();
        }
    }

    /// 两只风扇的共用电源。`false` 为关闭。
    pub fn set_fans(&mut self, on: bool) {
        if on {
            self.fan_en.set_high();
        } else {
            self.fan_en.set_low();
        }
    }

    /// 当前水泵 EN 电平（启动日志用，证明安全默认已生效）。
    pub fn pump_on(&self) -> bool {
        self.pump_en.is_set_high()
    }

    /// 当前风扇 EN 电平。
    pub fn fans_on(&self) -> bool {
        self.fan_en.is_set_high()
    }
}
