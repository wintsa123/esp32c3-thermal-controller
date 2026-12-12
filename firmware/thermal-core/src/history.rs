//! 每个温区与输出只保存计数和在线均值，不分配堆空间也不持久化。

use crate::{SCHEMA_VERSION, config::OutputId, status::OutputStatus};
use alloc::string::String;
use serde::Serialize;

pub const HISTORY_MAX_BYTES: usize = 3072;
pub const SAMPLE_MS: u32 = 5_000;
const BIN_WIDTH_C: u8 = 5;
const BIN_COUNT: usize = 18;

#[derive(Debug, Clone, Copy, Default)]
struct Bin {
    samples: u32,
    average_duty_percent: f32,
    rpm_samples: u32,
    average_rpm: f32,
}

impl Bin {
    fn record(&mut self, output: &OutputStatus) {
        // 达到上限时冻结相应均值，避免计数回绕或用错误的分母继续更新。
        fn add(count: &mut u32, average: &mut f32, value: f32) {
            if let Some(next) = count.checked_add(1) {
                *count = next;
                *average += (value - *average) / next as f32;
            }
        }
        add(
            &mut self.samples,
            &mut self.average_duty_percent,
            output.duty_percent,
        );
        if let Some(rpm) = output.rpm.filter(|rpm| *rpm != 0) {
            add(&mut self.rpm_samples, &mut self.average_rpm, rpm as f32);
        }
    }
}

#[derive(Default)]
pub struct History {
    bins: [[Bin; BIN_COUNT]; 3],
    generation: u32,
    elapsed_ms: u32,
}

const _: () = assert!(core::mem::size_of::<History>() <= 1024);

impl History {
    pub fn reset(&mut self) {
        self.bins = Default::default();
        self.elapsed_ms = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    /// 跳过不合格读数；即使主循环迟到，也不把同一读数伪造为多个样本。
    pub fn tick(&mut self, elapsed_ms: u32, temperature: Option<f32>, outputs: &[OutputStatus; 3]) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(elapsed_ms);
        if self.elapsed_ms < SAMPLE_MS {
            return;
        }
        self.elapsed_ms %= SAMPLE_MS;
        let Some(temperature) = temperature.filter(|t| (0.0..=90.0).contains(t)) else {
            return;
        };
        let bin = ((temperature / f32::from(BIN_WIDTH_C)) as usize).min(BIN_COUNT - 1);
        for (bins, output) in self.bins.iter_mut().zip(outputs) {
            bins[bin].record(output);
        }
    }

    /// 只在请求时按路生成稀疏快照，常规状态轮询不携带历史。
    pub fn snapshot(&self, output: OutputId) -> Option<String> {
        let index = match output {
            OutputId::FanA => 0,
            OutputId::FanB => 1,
            OutputId::Pump => 2,
        };
        let mut bins = heapless::Vec::<BinWire, BIN_COUNT>::new();
        for (index, bin) in self.bins[index]
            .iter()
            .enumerate()
            .filter(|(_, bin)| bin.samples != 0)
        {
            let lower_c = index as u8 * BIN_WIDTH_C;
            bins.push(BinWire {
                lower_c,
                upper_c: lower_c + BIN_WIDTH_C,
                samples: bin.samples,
                average_duty_percent: bin.average_duty_percent,
                rpm_samples: bin.rpm_samples,
                average_rpm: (bin.rpm_samples > 0).then(|| (bin.average_rpm + 0.5) as u32),
            })
            .ok()?;
        }
        let json = serde_json::to_string(&HistoryWire {
            schema_version: SCHEMA_VERSION,
            generation: self.generation,
            output,
            bins: &bins,
        })
        .ok()?;
        (json.len() <= HISTORY_MAX_BYTES).then_some(json)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryWire<'a> {
    schema_version: u32,
    generation: u32,
    output: OutputId,
    bins: &'a [BinWire],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BinWire {
    lower_c: u8,
    upper_c: u8,
    samples: u32,
    average_duty_percent: f32,
    rpm_samples: u32,
    average_rpm: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_counts_never_wrap_and_worst_case_snapshot_fits() {
        let mut history = History {
            generation: u32::MAX,
            ..Default::default()
        };
        for bin in &mut history.bins[0] {
            *bin = Bin {
                samples: u32::MAX,
                average_duty_percent: 99.12345,
                rpm_samples: u32::MAX,
                average_rpm: u32::MAX as f32,
            };
            bin.record(&OutputStatus {
                duty_percent: 0.0,
                rpm: Some(10),
            });
            assert_eq!(bin.samples, u32::MAX);
            assert_eq!(bin.rpm_samples, u32::MAX);
            assert_eq!(bin.average_duty_percent, 99.12345);
        }
        let json = history.snapshot(OutputId::FanA);
        assert!(json.is_some(), "统计快照必须可序列化");
        let value = json
            .as_deref()
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok());
        let bins = value
            .as_ref()
            .and_then(|value| value["bins"].as_array())
            .map(|bins| bins.len());
        assert_eq!(bins, Some(BIN_COUNT));
    }
}
