//! NTC 测温换算与探头故障判定。
//!
//! 硬件（`Rev I 固件交接.md`）：探头 10 kΩ @ 25 °C、B25/85 = 3950 K；板上 R3 = 4.7 kΩ
//! 上拉到 3.3 V，R30 = 10 kΩ 下拉，外接探头与 R30 并联，ADC = GPIO3（ADC1_CH3）。
//!
//! 换算顺序（交接文档给出）：
//!
//! ```text
//! Rp   = 4700 × V / (Vs − V)
//! Rntc = 10000 × Rp / (10000 − Rp)
//! T°C  = 1 / (1 / 298.15 + ln(Rntc / 10000) / 3950) − 273.15
//! ```
//!
//! Vs = 3.300 V 时的标称 ADC 读数（交接文档表）：短路 0 V、90 °C 0.507 V、
//! 60 °C 0.982 V、25 °C 1.701 V、0 °C 2.050 V、断线 2.245 V。
//!
//! Rev I 的配置使用 0～90 °C 的预期工作区间；它不是 ADC 换算的硬边界。
//! 例如 −40 °C 的理论读数已高于断线门限（`0.67 × Vs`），不能把理论换算区间当作可用量程。

use libm::{expf, logf};

/// Rev I 预期测温工作区间下限（°C），用于曲线和超温门限配置。
pub const OPERATING_TEMP_MIN_C: f32 = 0.0;
/// Rev I 预期测温工作区间上限（°C），也是允许配置的最高超温门限。
pub const OPERATING_TEMP_MAX_C: f32 = 90.0;
/// 默认超温门限（°C）。
pub const DEFAULT_OVER_TEMP_C: f32 = OPERATING_TEMP_MAX_C;
/// `V <= 0.05 V` 判短路。
pub const SHORT_VOLTS_MAX: f32 = 0.05;
/// `V >= 0.67 × Vs` 判断线。
pub const OPEN_VOLTS_RATIO: f32 = 0.67;
/// 允许的供电毫伏下限。
pub const SUPPLY_MV_MIN: u32 = 2500;
/// 允许的供电毫伏上限。
pub const SUPPLY_MV_MAX: u32 = 3600;

/// 板上分压上拉电阻（Ω）。
const PULLUP_OHMS: f32 = 4700.0;
/// 探头 25 °C 标称阻值（Ω）。
const R25_OHMS: f32 = 10_000.0;
/// B25/85 值（K）。
const B_VALUE: f32 = 3950.0;
/// 25 °C 的开氏温度（K）。
const T25_KELVIN: f32 = 298.15;
/// 绝对零度偏移。
const KELVIN_OFFSET: f32 = 273.15;

/// 测温故障。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NtcFault {
    /// ADC 读取失败或输入无效（`None`、NaN、供电电压非法）。
    AdcError,
    /// 探头短路（`V <= 0.05 V`）。
    Short,
    /// 探头断线（`V >= 0.67 × Vs`）。
    Open,
}

/// 由 ADC 电压换算摄氏温度。
///
/// 先判 ADC 失败、短路、断线，再做换算；有效电压换算出的温度不按配置范围钳位，
/// 以便按 `config.over_temp_c` 判定超温并上报实际换算值。
pub fn celsius_from_volts(volts: f32, supply_volts: f32) -> Result<f32, NtcFault> {
    if !volts.is_finite() || !supply_volts.is_finite() || supply_volts <= 0.0 {
        return Err(NtcFault::AdcError);
    }
    if volts <= SHORT_VOLTS_MAX {
        return Err(NtcFault::Short);
    }
    if volts >= OPEN_VOLTS_RATIO * supply_volts {
        return Err(NtcFault::Open);
    }
    let rp = PULLUP_OHMS * volts / (supply_volts - volts);
    let denominator = R25_OHMS - rp;
    if !rp.is_finite() || rp <= 0.0 || denominator <= 0.0 {
        // 只可能出现在浮点边界（V 极接近 Vs），按断线处理。
        return Err(NtcFault::Open);
    }
    let rntc = R25_OHMS * rp / denominator;
    if !rntc.is_finite() || rntc <= 0.0 {
        return Err(NtcFault::Open);
    }
    let kelvin = 1.0 / (1.0 / T25_KELVIN + logf(rntc / R25_OHMS) / B_VALUE);
    let celsius = kelvin - KELVIN_OFFSET;
    if celsius.is_finite() {
        Ok(celsius)
    } else {
        Err(NtcFault::AdcError)
    }
}

/// 由摄氏温度反算 ADC 电压（供主机测试与自检使用）。
///
/// 输入非有限或供电非法时返回 `NaN`（不 panic），调用方按 ADC 失败处理。
pub fn volts_from_celsius(celsius: f32, supply_volts: f32) -> f32 {
    if !celsius.is_finite() || !supply_volts.is_finite() || supply_volts <= 0.0 {
        return f32::NAN;
    }
    let kelvin = celsius + KELVIN_OFFSET;
    if kelvin <= 0.0 {
        return f32::NAN;
    }
    let rntc = R25_OHMS * expf(B_VALUE * (1.0 / kelvin - 1.0 / T25_KELVIN));
    if !rntc.is_finite() || rntc <= 0.0 {
        return f32::NAN;
    }
    // 探头与 R30 并联：Rp = 10000 × Rntc / (10000 + Rntc)
    let rp = R25_OHMS * rntc / (R25_OHMS + rntc);
    supply_volts * rp / (PULLUP_OHMS + rp)
}

/// 采样入口：先判 ADC 失败/短路/断线，再换算。
///
/// 返回 `(温度, 故障)`：正常时为 `(Some(t), None)`，故障时为 `(None, Some(fault))`。
/// `volts` 为 `None` 表示 ADC 读取失败。
pub fn read_temperature(volts: Option<f32>, supply_volts: f32) -> (Option<f32>, Option<NtcFault>) {
    match volts {
        None => (None, Some(NtcFault::AdcError)),
        Some(value) => match celsius_from_volts(value, supply_volts) {
            Ok(celsius) => (Some(celsius), None),
            Err(fault) => (None, Some(fault)),
        },
    }
}
