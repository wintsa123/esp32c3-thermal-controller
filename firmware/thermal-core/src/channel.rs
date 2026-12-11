//! LEDC 通道挂载计划：开机时按各输出的 `mode` 决定，运行期不变（改 `mode` 必须重启）。
//!
//! 板级事实（`Rev I 固件交接.md` 第 31–44 行，固定不可配置）：
//!
//! - `GPIO5 = PUMP_EN`、`GPIO6 = FAN_EN`，**高开低关**；`FAN_EN` 同时控制 J3.2 与 J6.2，
//!   两只风扇**共用**一路受控 12 V。
//! - `GPIO4 / GPIO18 / GPIO19` 是 J3.4 / J6.4 / J2.4 的**反相开漏 PWM 控制脚**。
//! - 第 2 脚才是供电，因此 2 线/3 线负载的调速**只能**由 EN 斩波实现。
//!
//! 因此：
//!
//! | mode | 调速目标 | 挂载 | 写入语义 |
//! | --- | --- | --- | --- |
//! | `four_wire` / `independent_pwm` | 第 4 脚控制脚 | GPIO4 / GPIO18 / GPIO19 | 接口释放比例（反相开漏） |
//! | `two_wire` / `three_wire` | EN 脚 | 风扇 → GPIO6，泵 → GPIO5 | 导通占空比（非反相，0 = 断电） |
//!
//! `FAN_EN` 只有一根，所以按固定顺序（[`OutputId::ALL`]）取**第一个** 2/3 线风扇输出驱动
//! GPIO6；另一个 2/3 线风扇输出不占用 GPIO6，其通道保留在原控制脚并恒释放
//! （[`ChannelRoute::ReleasedControlPin`]）——两只风扇本来就共用同一路 12 V，
//! 只能有一个斩波档位。该约束由 `DeviceConfig::validate` 强制为"两只风扇必须同组"。

use crate::config::{DeviceConfig, OutputId};

/// 逻辑输出数量（顺序与 [`OutputId::ALL`] 一致：fan_a、fan_b、pump）。
pub const OUTPUT_COUNT: usize = 3;

/// 单路 LEDC 通道的挂载目标与写入语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRoute {
    /// 挂在第 4 脚控制脚：入参是**接口释放比例**（反相开漏，LEDC 高电平 = 100 − 释放）。
    ControlPin,
    /// 挂在共用的 `FAN_EN`（GPIO6）：入参是**导通占空比**（非反相，0 = 恒低 = 断电）。
    FanEn,
    /// 挂在 `PUMP_EN`（GPIO5）：入参是**导通占空比**（非反相，0 = 恒低 = 断电）。
    PumpEn,
    /// 2/3 线风扇中不占用 `FAN_EN` 的那一路：通道保留在原控制脚并恒释放，
    /// 其转速由占用 `FAN_EN` 的通道决定（两只风扇共用一个供电档位）。
    ReleasedControlPin,
}

impl ChannelRoute {
    /// 该路是否由 EN 斩波调速（`two_wire` / `three_wire`）。
    pub const fn chopped(self) -> bool {
        !matches!(self, Self::ControlPin)
    }

    /// 写入值是否为"接口释放比例"（反相开漏控制脚）。
    pub const fn release_semantics(self) -> bool {
        matches!(self, Self::ControlPin | Self::ReleasedControlPin)
    }

    /// 启动日志用的短名。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ControlPin => "control_pin",
            Self::FanEn => "fan_en",
            Self::PumpEn => "pump_en",
            Self::ReleasedControlPin => "released",
        }
    }
}

/// 三路通道的挂载计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelPlan {
    routes: [ChannelRoute; OUTPUT_COUNT],
}

impl ChannelPlan {
    /// 全部挂第 4 脚控制脚（纯 4 线/独立 PWM 配置）。
    pub const fn all_control_pins() -> Self {
        Self {
            routes: [ChannelRoute::ControlPin; OUTPUT_COUNT],
        }
    }

    /// 按配置的 `mode` 求挂载计划。
    ///
    /// 按 [`OutputId::ALL`] 固定顺序遍历：**第一个** 2/3 线风扇输出占用 `FAN_EN`，
    /// 之后的 2/3 线风扇输出只保留通道并恒释放。`pump` 为 2/3 线时占用 `PUMP_EN`
    /// （泵与风扇不共用 EN，互不影响）。
    pub fn for_config(config: &DeviceConfig) -> Self {
        let mut plan = Self::all_control_pins();
        let mut fan_en_taken = false;
        for (index, id) in OutputId::ALL.iter().enumerate() {
            if !config
                .output(*id)
                .is_some_and(|output| output.mode.chopped())
            {
                continue;
            }
            match id {
                OutputId::Pump => plan.routes[index] = ChannelRoute::PumpEn,
                OutputId::FanA | OutputId::FanB => {
                    if fan_en_taken {
                        plan.routes[index] = ChannelRoute::ReleasedControlPin;
                    } else {
                        plan.routes[index] = ChannelRoute::FanEn;
                        fan_en_taken = true;
                    }
                }
            }
        }
        plan
    }

    /// 某路的挂载目标；索引越界返回 `None`（不 panic）。
    pub fn route(&self, index: usize) -> Option<ChannelRoute> {
        self.routes.get(index).copied()
    }

    /// 三路的挂载目标（顺序 fan_a、fan_b、pump）。
    pub fn routes(&self) -> [ChannelRoute; OUTPUT_COUNT] {
        self.routes
    }

    /// 某路是否由 EN 斩波调速。
    pub fn chopped(&self, index: usize) -> bool {
        self.route(index).is_some_and(ChannelRoute::chopped)
    }

    /// `FAN_EN`（GPIO6）是否交给 LEDC 斩波。
    pub fn fan_en_chopped(&self) -> bool {
        self.routes[0] == ChannelRoute::FanEn || self.routes[1] == ChannelRoute::FanEn
    }

    /// `PUMP_EN`（GPIO5）是否交给 LEDC 斩波。
    pub fn pump_en_chopped(&self) -> bool {
        self.routes[2] == ChannelRoute::PumpEn
    }
}

/// 共用 `FAN_EN` 的斩波占空比：取两只风扇要求值的**最大值**（安全侧，不让任何一只欠供电）。
///
/// - 2/3 线风扇（`chopped[i]`）：曲线占空比就是斩波占空比，0 = 断电；
/// - 4 线/独立 PWM 风扇：调速走自己的第 4 脚控制脚，但受控 12 V 同样来自 `FAN_EN`，
///   因此只要它需要上电，`FAN_EN` 就必须是 100%（否则会欠供电、无法起转）。
///
/// `fan_powered` 是两只风扇"是否上电"的 OR（与 `app::tick` 的 `fan_power` 一致）。
/// 返回 0..=100；非有限输入按 0（断电，故障安全）处理。
pub fn fan_en_duty_percent(chopped: [bool; 2], duty_percent: [f32; 2], fan_powered: bool) -> f32 {
    let mut highest = 0.0f32;
    for (chopped, duty) in chopped.iter().zip(duty_percent.iter()) {
        let requirement = if *chopped {
            // 2/3 线：曲线给的就是 EN 斩波占空比。
            if duty.is_finite() {
                *duty
            } else {
                0.0
            }
        } else if fan_powered {
            // 4 线/独立 PWM：供电必须满档，斩波会把它的 12 V 一起切掉。
            100.0
        } else {
            0.0
        };
        if requirement > highest {
            highest = requirement;
        }
    }
    if highest > 100.0 {
        100.0
    } else if highest < 0.0 {
        0.0
    } else {
        highest
    }
}
