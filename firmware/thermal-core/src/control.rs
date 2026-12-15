//! 温控策略：故障标志、组输出命令、最小启动占空比与转速换算。
//!
//! 语义（`Rev I 固件交接.md` / `protocol/README.md`）：
//! - 探头短路/断线/ADC 失败/超温时报警并**请求风扇全速**；水泵保留自身缺液、干转、堵转保护。
//! - 温度不可用且无故障时（例如启动初期）安全默认：风扇 100%、水泵关闭。
//! - 曲线给出的 `duty_percent` 是**占空比**：4 线模式下即第 4 脚控制脚的接口释放比例
//!   （反相开漏，MCU 侧 GPIO 高电平比例 = 100 − duty）；2 线/3 线模式下即 **EN 斩波占空比**
//!   （非反相，0 = 断电、100 = 恒高）。
//! - `min_start_percent` 对**所有**模式生效：2 线/3 线低占空比同样可能无法起转。
//! - 通道挂载（哪一路挂到哪个脚）由 `crate::channel` 在开机时决定，本模块只管数值。

use crate::config::{DeviceConfig, GroupConfig, OutputId};
use crate::curve;
use heapless;

/// 配置提交、临时控制和 OTA 的共同互斥条件。
#[derive(Default)]
pub struct OperationInterlock {
    pub ota: bool,
    pub temporary_fan: bool,
    pub config_pending: bool,
}

impl OperationInterlock {
    pub fn idle(&self) -> bool {
        !self.ota && !self.temporary_fan && !self.config_pending
    }
}

/// 本地故障标志。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faults {
    /// 探头短路。
    pub ntc_short: bool,
    /// 探头断线。
    pub ntc_open: bool,
    /// ADC 读取失败。
    pub adc_error: bool,
    /// 温度达到/超过超温门限。
    pub over_temperature: bool,
}

impl Faults {
    /// 故障字符串（协议顺序：ntc_short、ntc_open、adc_error、over_temperature）。
    pub fn codes(self) -> heapless::Vec<&'static str, 4> {
        let mut codes = heapless::Vec::new();
        if self.ntc_short {
            let _ = codes.push("ntc_short");
        }
        if self.ntc_open {
            let _ = codes.push("ntc_open");
        }
        if self.adc_error {
            let _ = codes.push("adc_error");
        }
        if self.over_temperature {
            let _ = codes.push("over_temperature");
        }
        codes
    }

    /// 是否存在任一故障。
    pub fn any(self) -> bool {
        self.ntc_short || self.ntc_open || self.adc_error || self.over_temperature
    }

    /// 是否请求风扇全速（任一故障）。
    pub fn forces_fan_full_speed(self) -> bool {
        self.any()
    }
}

/// 单组输出命令。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputCommand {
    /// 经最小启动占空比修正后的占空比（%）：4 线 = 接口释放比例，2/3 线 = EN 斩波占空比。
    pub duty_percent: f32,
    /// `false` 表示组内输出都没有独立的第 4 脚 PWM 通道（全部走各自 EN 斩波）。
    pub pwm_active: bool,
    /// 电源/供电是否请求上电（2/3 线即斩波占空比 > 0）。
    pub power: bool,
}

const FULL_DUTY: f32 = 100.0;
const STOPPED_DUTY: f32 = 0.0;

/// 求某组在给定温度下的输出命令。
///
/// - 故障（短路/断线/ADC 失败/超温）时，含风扇的组输出 100%；
/// - 温度不可用且无故障时走安全默认（风扇 100%、纯水泵组关闭）；
/// - 纯水泵组按曲线输出，保留其自身的干转/缺液保护。
pub fn group_command(
    config: &DeviceConfig,
    group: &GroupConfig,
    temperature_c: Option<f32>,
    faults: Faults,
) -> OutputCommand {
    let temperature = temperature_c.filter(|value| value.is_finite());
    let has_fan = group
        .outputs
        .iter()
        .any(|id| matches!(id, OutputId::FanA | OutputId::FanB));

    let release = if has_fan && (faults.forces_fan_full_speed() || temperature.is_none()) {
        // 故障或温度不可用：风扇安全默认全速（超温同样走这里）。
        FULL_DUTY
    } else {
        match temperature {
            Some(celsius) => curve::interpolate(&group.curve, celsius),
            // 温度不可用的纯水泵组：按缺液保护关闭。
            None => STOPPED_DUTY,
        }
    };

    let duty = apply_min_start(release, group_min_start(config, group));
    OutputCommand {
        duty_percent: duty,
        pwm_active: !group_is_chopped(config, group),
        power: duty > 0.0,
    }
}

/// 顶层策略：温度不可用且非故障时（例如启动初期）安全默认——风扇 100%、水泵关闭。
///
/// 与 [`group_command`] 共用同一套规则，便于控制器只调用其中一个。
pub fn output_command(
    config: &DeviceConfig,
    group: &GroupConfig,
    temperature_c: Option<f32>,
    faults: Faults,
) -> OutputCommand {
    group_command(config, group, temperature_c, faults)
}

/// RPM = 60 × count / (窗口秒数 × ppr)；`count = 0` 返回 0；`ppr = 0` 或窗口为 0 返回 `None`。
///
/// 结果超出 `u32` 时饱和到 `u32::MAX`（不 panic）。
pub fn rpm_from_count(count: u32, window_ms: u32, ppr: u8) -> Option<u32> {
    if ppr == 0 || window_ms == 0 {
        return None;
    }
    if count == 0 {
        return Some(0);
    }
    let numerator = 60u64 * count as u64 * 1000u64;
    let denominator = window_ms as u64 * ppr as u64;
    let rpm = numerator / denominator;
    Some(if rpm > u32::MAX as u64 {
        u32::MAX
    } else {
        rpm as u32
    })
}

/// 日常读数和自检共用此筛选。超出 App 满速记录范围的风扇窗口作无效处理。
pub fn measured_rpm(id: OutputId, count: u32, window_ms: u32, ppr: u8) -> Option<u32> {
    rpm_from_count(count, window_ms, ppr)
        .filter(|&rpm| rpm > 0 && (id == OutputId::Pump || rpm <= 99_999))
}

/// 应用最小启动占空比：0 保持 0，非 0 且小于门限时抬升到门限。
///
/// 结果钳位到 0..=100；非有限输入按 0 处理。
pub fn apply_min_start(duty_percent: f32, min_start_percent: u8) -> f32 {
    if !duty_percent.is_finite() || duty_percent <= 0.0 {
        return 0.0;
    }
    let duty = if duty_percent > 100.0 {
        100.0
    } else {
        duty_percent
    };
    let threshold = if min_start_percent > 100 {
        100.0
    } else {
        min_start_percent as f32
    };
    if duty < threshold { threshold } else { duty }
}

/// 组内输出是否全部为 2 线/3 线（没有独立控制脚，只能靠各自 EN 斩波调速）。
fn group_is_chopped(config: &DeviceConfig, group: &GroupConfig) -> bool {
    !group.outputs.is_empty()
        && group.outputs.iter().all(|id| {
            config
                .output(*id)
                .map(|output| output.mode.chopped())
                .unwrap_or(false)
        })
}

/// 组内最小启动占空比门限：取组内最大值，保证组内每路都能启动。
fn group_min_start(config: &DeviceConfig, group: &GroupConfig) -> u8 {
    group
        .outputs
        .iter()
        .filter_map(|id| config.output(*id))
        .map(|output| output.min_start_percent)
        .max()
        .unwrap_or(0)
}
