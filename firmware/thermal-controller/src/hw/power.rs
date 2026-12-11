//! 负载电源 EN 控制。
//!
//! 引脚（Rev I 交接文档，固定不可配置）：
//! - GPIO5  PUMP_EN：高开低关，控制 J2.2（水泵 12 V）。
//! - GPIO6  FAN_EN ：高开低关，**同时**控制 J3.2、J6.2（两只风扇共用受控 12 V）。
//!
//! # 与 EN 斩波的分工
//!
//! 2 线/3 线负载只能靠 EN 斩波调速（第 2 脚才是供电），此时该路 EN 由 LEDC 通道持有
//! （见 `hw::pwm` 与 `thermal_core::channel`），本结构**不再**直接驱动它：
//!
//! - 对应字段为 `None`，[`Power::set_pump`] / [`Power::set_fans`] 对该路是**空操作**；
//!   通断与速度完全由 PWM 占空比决定（0% = 恒低 = 断电）。
//! - 移交通过 [`Power::take_pump_en`] / [`Power::take_fan_en`] 完成，只发生一次。
//!
//! # 上电安全默认
//!
//! 构造即把两路 EN 拉低（高开低关 → 低 = 关），且必须在任何 PWM 初始化之前完成。
//! 移交发生在 PWM 初始化阶段：`Output` 已把焊盘配成"输出使能 + 低电平"，
//! 移交只把它冻结成 LEDC 的输出信号（见 `hw::pwm`），因此即使 LEDC 初始化失败，
//! 该脚也保持低电平，不会浮空。

use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

/// 负载电源开关。
///
/// 字段为 `None` 表示该路 EN 已交给 LEDC 斩波，本结构不再驱动它。
pub struct Power<'d> {
    pump_en: Option<Output<'d>>,
    fan_en: Option<Output<'d>>,
}

impl<'d> Power<'d> {
    /// 创建并**立即**把两路 EN 拉低（高开低关 → 低 = 关）。
    pub fn new(pump_en: impl OutputPin + 'd, fan_en: impl OutputPin + 'd) -> Self {
        Self {
            // Level::Low 在 `Output::new` 里先设电平再切输出方向，避免上电瞬间的毛刺。
            pump_en: Some(Output::new(pump_en, Level::Low, OutputConfig::default())),
            fan_en: Some(Output::new(fan_en, Level::Low, OutputConfig::default())),
        }
    }

    /// 把 PUMP_EN 交给 LEDC 斩波。返回 `None` 表示该路已被移交（或不存在）。
    ///
    /// 移交前该脚已由构造保证为低电平输出；移交后由 PWM 占空比决定电平。
    pub fn take_pump_en(&mut self) -> Option<Output<'d>> {
        self.pump_en.take()
    }

    /// 把共用的 FAN_EN 交给 LEDC 斩波。返回 `None` 表示该路已被移交（或不存在）。
    pub fn take_fan_en(&mut self) -> Option<Output<'d>> {
        self.fan_en.take()
    }

    /// 关闭全部负载电源（安全状态）。
    ///
    /// 已交给 LEDC 斩波的一路是空操作，由 `app::tick` 把它的占空比写 0。
    pub fn all_off(&mut self) {
        self.set_pump(false);
        self.set_fans(false);
    }

    /// 水泵电源。`false` 为关闭；该路已斩波时为空操作。
    pub fn set_pump(&mut self, on: bool) {
        set_level(self.pump_en.as_mut(), on);
    }

    /// 两只风扇的共用电源。`false` 为关闭；该路已斩波时为空操作。
    pub fn set_fans(&mut self, on: bool) {
        set_level(self.fan_en.as_mut(), on);
    }

    /// 本结构是否仍直接驱动水泵 EN（`false` = 已交给 LEDC 斩波）。
    pub fn pump_direct(&self) -> bool {
        self.pump_en.is_some()
    }

    /// 本结构是否仍直接驱动风扇 EN（`false` = 已交给 LEDC 斩波）。
    pub fn fans_direct(&self) -> bool {
        self.fan_en.is_some()
    }

    /// 当前由本结构直接驱动的水泵 EN 电平。
    ///
    /// 该路已交给 LEDC 时返回 `false`（此时 GPIO 不直接控制它，电平由斩波占空比决定）。
    pub fn pump_on(&self) -> bool {
        self.pump_en.as_ref().is_some_and(|pin| pin.is_set_high())
    }

    /// 当前由本结构直接驱动的风扇 EN 电平（含义同 [`Power::pump_on`]）。
    pub fn fans_on(&self) -> bool {
        self.fan_en.as_ref().is_some_and(|pin| pin.is_set_high())
    }
}

/// 写一路由本结构直接持有的 EN；`None`（已移交 LEDC）时为空操作。
fn set_level(pin: Option<&mut Output<'_>>, on: bool) {
    if let Some(pin) = pin {
        if on {
            pin.set_high();
        } else {
            pin.set_low();
        }
    }
}
