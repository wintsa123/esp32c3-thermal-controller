//! 独立于连接轮询的临时风扇状态机。硬件层只对返回的目标应用覆盖。

use crate::config::{DeviceConfig, OutputId, OutputMode};
use serde::Serialize;

pub const STARTUP_MS: u64 = 3_000;
pub const SELF_TEST_MS: u64 = 10_000;
pub const FULL_SPEED_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FanMode {
    SelfTest,
    FullSpeed,
}

impl FanMode {
    fn duration_ms(self) -> u64 {
        match self {
            Self::SelfTest => SELF_TEST_MS,
            Self::FullSpeed => FULL_SPEED_MS,
        }
    }

    pub fn supports(self, output: OutputId, mode: OutputMode) -> bool {
        output != OutputId::Pump
            && match self {
                Self::SelfTest => matches!(mode, OutputMode::ThreeWire | OutputMode::FourWire),
                // 单口满速要求该口有**独立**调速通道：2/3 线只能共用一个 EN 斩波档位。
                Self::FullSpeed => !mode.chopped(),
            }
    }
}

/// 若从断电临时打开共享 FAN_EN，不能让另一只无 PWM 的风扇也被迫满速。
/// 自检允许共享上电（界面必须提示）；只测目标口，另一口保留自动命令。
pub fn can_override(
    config: &DeviceConfig,
    mode: FanMode,
    output: OutputId,
    auto_fan_power: bool,
) -> bool {
    let Some(target) = config.output(output) else {
        return false;
    };
    if !mode.supports(output, target.mode) {
        return false;
    }
    let other = if output == OutputId::FanA {
        OutputId::FanB
    } else {
        OutputId::FanA
    };
    mode != FanMode::FullSpeed
        || auto_fan_power
        || config
            .output(other)
            .is_some_and(|other| !other.mode.chopped())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FanState {
    #[default]
    Idle,
    Running,
    Completed,
    Stopped,
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryFan {
    state: FanState,
    mode: Option<FanMode>,
    output: Option<OutputId>,
    remaining_seconds: u8,
    max_rpm: Option<u32>,
    #[serde(skip)]
    powered_at: Option<u64>,
}

impl TemporaryFan {
    pub fn start(&mut self, mode: FanMode, output: OutputId) -> bool {
        if self.target().is_some() {
            return false;
        }
        *self = Self {
            state: FanState::Running,
            mode: Some(mode),
            output: Some(output),
            remaining_seconds: (mode.duration_ms() / 1000) as u8,
            ..Self::default()
        };
        true
    }

    pub fn target(&self) -> Option<(FanMode, OutputId)> {
        (self.state == FanState::Running)
            .then_some(self.mode.zip(self.output))
            .flatten()
    }

    pub fn stop(&mut self) {
        if self.target().is_some() {
            self.state = FanState::Stopped;
            self.remaining_seconds = 0;
            self.max_rpm = None;
        }
    }

    pub fn due(&self, now_ms: u64) -> bool {
        self.target()
            .zip(self.powered_at)
            .is_some_and(|((mode, _), start)| now_ms.saturating_sub(start) >= mode.duration_ms())
    }

    /// 窗口在本 tick 读完，必须完整位于起转结束至限时结束之间。
    pub fn tick(
        &mut self,
        now_ms: u64,
        allowed: bool,
        tach_window: Option<(u32, u32)>,
    ) -> Option<OutputId> {
        let (mode, output) = self.target()?;
        if !allowed {
            self.stop();
            return None;
        }
        let powered_at = *self.powered_at.get_or_insert(now_ms);
        let elapsed = now_ms.saturating_sub(powered_at);
        let limit = mode.duration_ms();
        if mode == FanMode::SelfTest && elapsed <= limit {
            if let Some((window_ms, rpm)) = tach_window.filter(|(ms, rpm)| *ms != 0 && *rpm != 0) {
                if elapsed.saturating_sub(u64::from(window_ms)) >= STARTUP_MS {
                    self.max_rpm = Some(self.max_rpm.unwrap_or(0).max(rpm));
                }
            }
        }
        if elapsed >= limit {
            self.state = FanState::Completed;
            self.remaining_seconds = 0;
            return None;
        }
        self.remaining_seconds = (limit - elapsed).div_ceil(1000) as u8;
        Some(output)
    }
}
