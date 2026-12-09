//! NTC 测温：GPIO3 = ADC1_CH3。
//!
//! 板上 R3 = 4.7 kΩ 上拉到 3.3 V，R30 = 10 kΩ 下拉，外接两线探头与 R30 并联。
//! 换算公式在 `thermal_core::ntc`，本模块只负责采样与单位换算。
//!
//! # 校准
//!
//! 使用 `AdcCalLine`（一阶线性校准 + 基础偏置校准）：esp-hal 的该校准方案
//! **直接返回毫伏**（`one_point.rs`: "This scheme implements gain correction based on
//! reference points, and returns readings in mV"），所以这里 `/1000.0` 得到伏特。
//!
//! 衰减取 `Attenuation::_11dB`（ESP32-C3 上约 0–2500 mV 量程），必须覆盖交接文档给出的
//! 断线读数 ≈ 2.245 V。
//!
//! # 不 panic
//!
//! `read_oneshot` 返回 `nb::Result<u16, ()>`。这里不用 `nb::block!`（无上限自旋），
//! 而是有界重试；重试耗尽返回 `None`，由上层记 `adc_error` 故障。

use esp_hal::{
    analog::adc::{Adc, AdcCalLine, AdcConfig, AdcPin, Attenuation},
    peripherals::{ADC1, GPIO3},
};

/// 每次测温的采样次数（求平均，抑制 ADC 噪声）。
pub const DEFAULT_SAMPLES: u8 = 16;

/// 单次转换的有界重试次数。ADC oneshot 正常在数十微秒内完成。
const MAX_POLLS_PER_SAMPLE: u32 = 20_000;

/// NTC 采样器。
pub struct Ntc<'d> {
    adc: Adc<'d, ADC1<'d>, esp_hal::Blocking>,
    pin: AdcPin<GPIO3<'d>, ADC1<'d>, AdcCalLine<ADC1<'d>>>,
    supply_mv: u32,
    samples: u8,
}

impl<'d> Ntc<'d> {
    /// 初始化 ADC1_CH3。`supply_mv` 来自配置 `ntcSupplyMv`（2500..=3600）。
    pub fn new(adc1: ADC1<'d>, pin: GPIO3<'d>, supply_mv: u32) -> Self {
        let mut config = AdcConfig::new();
        // 1.2.x：`enable_pin_with_cal` 直接返回 AdcPin（没有 Result，也就没有失败路径）。
        let pin = config.enable_pin_with_cal::<_, AdcCalLine<ADC1<'d>>>(pin, Attenuation::_11dB);
        let adc = Adc::new(adc1, config);
        Self {
            adc,
            pin,
            supply_mv,
            samples: DEFAULT_SAMPLES,
        }
    }

    /// 采样基准 `Vs`（伏特），来自配置。
    pub fn supply_volts(&self) -> f32 {
        self.supply_mv as f32 / 1000.0
    }

    /// 多次采样求平均，返回 ADC 输入电压（伏特）。
    ///
    /// `None` 表示 ADC 读取失败（上层记 `adc_error` 故障）。绝不 panic。
    pub fn sample_volts(&mut self) -> Option<f32> {
        let mut sum_mv: u32 = 0;
        let samples = self.samples.max(1) as u32;
        for _ in 0..samples {
            sum_mv += self.read_once_mv()? as u32;
        }
        Some((sum_mv as f32 / samples as f32) / 1000.0)
    }

    /// 单次有界采样，返回毫伏。
    fn read_once_mv(&mut self) -> Option<u16> {
        for _ in 0..MAX_POLLS_PER_SAMPLE {
            match self.adc.read_oneshot(&mut self.pin) {
                Ok(mv) => return Some(mv),
                // 转换尚未完成：继续轮询。
                Err(nb::Error::WouldBlock) => continue,
                // ADC 报错：放弃本次采样。
                Err(nb::Error::Other(())) => return None,
            }
        }
        None
    }
}
