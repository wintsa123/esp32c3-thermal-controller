//! Rev M 的 LEDC 通道与输出索引一一对应。两线、三线风扇分别驱动 GPIO6、GPIO7。
//! 四线模式把 LEDC 接到 GPIO4、GPIO18，各自的电源脚作普通开关。

use crate::config::{DeviceConfig, OutputId};

/// 逻辑输出数量（顺序与 [`OutputId::ALL`] 一致：fan_a、fan_b、pump）。
pub const OUTPUT_COUNT: usize = 3;

/// 单路 LEDC 通道的挂载目标与写入语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRoute {
    /// 挂在第 4 脚控制脚：入参是**接口释放比例**（反相开漏，LEDC 高电平 = 100 − 释放）。
    ControlPin,
    /// 对应通道的高边电源，A 用 GPIO6，B 用 GPIO7。
    FanEn,
    /// 挂在 `PUMP_EN`（GPIO5）：入参是**导通占空比**（非反相，0 = 恒低 = 断电）。
    PumpEn,
}

impl ChannelRoute {
    /// 该路是否由 EN 斩波调速（`two_wire` / `three_wire`）。
    pub const fn chopped(self) -> bool {
        !matches!(self, Self::ControlPin)
    }

    /// 写入值是否为"接口释放比例"（反相开漏控制脚）。
    pub const fn release_semantics(self) -> bool {
        matches!(self, Self::ControlPin)
    }

    /// 启动日志用的短名。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ControlPin => "control_pin",
            Self::FanEn => "fan_en",
            Self::PumpEn => "pump_en",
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

    pub fn for_config(config: &DeviceConfig) -> Self {
        let routes = OutputId::ALL.map(|id| {
            if !config.output(id).is_some_and(|o| o.mode.chopped()) {
                ChannelRoute::ControlPin
            } else if id == OutputId::Pump {
                ChannelRoute::PumpEn
            } else {
                ChannelRoute::FanEn
            }
        });
        Self { routes }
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

    /// 是否至少有一只风扇使用高边斩波。
    pub fn fan_en_chopped(&self) -> bool {
        self.routes[0] == ChannelRoute::FanEn || self.routes[1] == ChannelRoute::FanEn
    }

    /// `PUMP_EN`（GPIO5）是否交给 LEDC 斩波。
    pub fn pump_en_chopped(&self) -> bool {
        self.routes[2] == ChannelRoute::PumpEn
    }
}
