//! NTC 测温：GPIO3 = ADC1_CH3。
//!
//! 板上 R3 = 4.7 kΩ 上拉到 3.3 V，R30 = 10 kΩ 下拉，外接两线探头与 R30 并联。
//! 换算公式在 `thermal_core::ntc`，本模块只负责采样与单位换算。
//!
//! # 关于 `Vs`（采样基准）为什么不在运行时测量
//!
//! 交接文档要求"ADC 输入使用校准后的电压 `V`，测算基准 `Vs` 为**实测**的 3.3 V 电源轨"。
//! 本板**没有可用的电源轨采样通路**，因此这里的"实测"只能理解为**台面标定时用万用表实测、
//! 再写进配置 `ntcSupplyMv`**，而不是运行时由固件测量：
//!
//! - ESP32-C3 只有一个可用 ADC（ADC1），且只暴露 GPIO0..GPIO4 五个模拟脚；
//! - GPIO0/GPIO1 已作测速（fan_a / pump），GPIO2 驱动蜂鸣器，GPIO4 已作 fan_a PWM；
//! - 唯一剩下的 GPIO3 就是 NTC 输入本身（J4.2 同网）；
//! - ESP32-C3 也没有可用的内部 VDD/电源轨 ADC 通道（ADC2 因数字控制器 errata 未导出）。
//!
//! 所以 `Vs` 只有一个来源：配置项 `ntcSupplyMv`（协议范围 2500..=3600，默认 3300）。
//!
//! 标定步骤：
//! 1. 板子上电、空载，用万用表在 3.3 V 轨（或 J4.3 焊盘）实测；
//! 2. 把读数（mV）写进配置 `ntcSupplyMv`，例如 3.283 V → `3283`；
//! 3. 用已知温度（如 25 °C 室温 + 参考温度计）复核上报温度，必要时再微调。
//!
//! # 同一个 `Vs` 同时决定换算与故障门限
//!
//! `thermal_core::ntc::read_temperature(volts, supply_volts)` 用**同一个** `Vs` 做两件事：
//! 短路/断线判定（`V <= 0.05 V`、`V >= 0.67 × Vs`）与 `Rp/Rntc` 换算。因此 `ntcSupplyMv`
//! 填错会**同时**平移温度读数和断线门限（0.67 × 3.3 V = 2.211 V，而断线标称读数 ≈ 2.245 V，
//! 余量只有几十 mV）——标定时务必以实测值为准，不要直接沿用默认 3300。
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
    /// 初始化 ADC1_CH3。
    ///
    /// `supply_mv` 来自配置 `ntcSupplyMv`（协议范围 2500..=3600，默认 3300）。本板没有电源轨
    /// 采样通路，因此该值必须由**台面标定实测**后写入，详见模块顶部注释；它同时决定
    /// 短路/断线门限与温度换算。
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

    /// 采样基准 `Vs`（伏特），来自配置 `ntcSupplyMv`（台面实测值，非运行时测量）。
    ///
    /// 调用方把它同时交给 `thermal_core::ntc::read_temperature` 做**短路/断线判定**与换算。
    pub fn supply_volts(&self) -> f32 {
        self.supply_mv as f32 / 1000.0
    }

    /// 更新采样基准（配置里的 `ntcSupplyMv` 改变时调用）。
    ///
    /// 这个值**不需要重启**就能生效：它只参与换算与门限计算，不涉及任何硬件寄存器。
    /// 协议允许 `2500..=3600`，这里再钳一次，避免非法值把门限算歪。
    pub fn set_supply_mv(&mut self, supply_mv: u32) {
        self.supply_mv = supply_mv.clamp(2500, 3600);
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
