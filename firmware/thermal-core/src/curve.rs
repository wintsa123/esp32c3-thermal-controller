//! 温度/占空比曲线：节点校验与线性插值。
//!
//! JSON 形状由 `protocol/README.md` 固定为「两元素数组」：`[[25,0],[35,25],[60,100]]`，
//! 因此 `Node` 的 `Serialize`/`Deserialize` 为手写实现（而不是派生），
//! 结构体字段与签名仍与 `INTERFACES.md` 第 2.2 节一致。

use crate::config::ConfigError;
use crate::num;
use core::fmt;
use serde::de::{Error as DeError, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// 曲线最少节点数。
pub const MIN_NODES: usize = 2;
/// 曲线最多节点数。
pub const MAX_NODES: usize = 16;
/// 允许的最低温度（°C）。
pub const TEMP_MIN_C: f32 = -40.0;
/// 允许的最高温度（°C）。
pub const TEMP_MAX_C: f32 = 150.0;

/// 曲线节点：温度（°C）+ 接口释放占空比（%）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub temperature_c: f32,
    pub duty_percent: f32,
}

impl Node {
    /// 便于构造节点。
    pub const fn new(temperature_c: f32, duty_percent: f32) -> Self {
        Self {
            temperature_c,
            duty_percent,
        }
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(2))?;
        seq.serialize_element(&NumF32(self.temperature_c))?;
        seq.serialize_element(&NumF32(self.duty_percent))?;
        seq.end()
    }
}

/// 借用包装：把 f32 按整数/浮点紧凑形式写入。
struct NumF32(f32);

impl Serialize for NumF32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        num::serialize_f32(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;

        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = Node;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("[temperatureC, dutyPercent]")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let temperature_c: f32 = seq
                    .next_element()?
                    .ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let duty_percent: f32 = seq
                    .next_element()?
                    .ok_or_else(|| A::Error::invalid_length(1, &self))?;
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(A::Error::invalid_length(3, &self));
                }
                Ok(Node {
                    temperature_c,
                    duty_percent,
                })
            }
        }

        deserializer.deserialize_seq(NodeVisitor)
    }
}

/// 线性插值：低于首节点取首节点占空比，高于末节点取末节点占空比，中间线性插值。
///
/// 空曲线返回 `0.0`；未校验曲线（节点乱序等）也不会 panic。
/// 返回值被钳位到 0..=100（校验通过的曲线本来就在该范围内）。
pub fn interpolate(nodes: &[Node], temperature_c: f32) -> f32 {
    let Some(first) = nodes.first() else {
        return 0.0;
    };
    if nodes.len() == 1 || !temperature_c.is_finite() {
        return clamp_duty(first.duty_percent);
    }
    if temperature_c <= first.temperature_c {
        return clamp_duty(first.duty_percent);
    }
    let Some(last) = nodes.last() else {
        return clamp_duty(first.duty_percent);
    };
    if temperature_c >= last.temperature_c {
        return clamp_duty(last.duty_percent);
    }
    for pair in nodes.windows(2) {
        let lower = pair[0];
        let upper = pair[1];
        if temperature_c >= lower.temperature_c && temperature_c <= upper.temperature_c {
            let span = upper.temperature_c - lower.temperature_c;
            if !(span > 0.0) {
                return clamp_duty(upper.duty_percent);
            }
            let ratio = (temperature_c - lower.temperature_c) / span;
            let duty = lower.duty_percent + ratio * (upper.duty_percent - lower.duty_percent);
            return clamp_duty(duty);
        }
    }
    clamp_duty(last.duty_percent)
}

/// 校验曲线：2..=16 个节点、温度严格递增且在 -40..=150、占空比 0..=100。
pub fn validate(nodes: &[Node]) -> Result<(), ConfigError> {
    if nodes.len() < MIN_NODES || nodes.len() > MAX_NODES {
        return Err(ConfigError::Curve);
    }
    let mut previous: Option<f32> = None;
    for node in nodes {
        if !node.temperature_c.is_finite() || !node.duty_percent.is_finite() {
            return Err(ConfigError::Curve);
        }
        if node.temperature_c < TEMP_MIN_C || node.temperature_c > TEMP_MAX_C {
            return Err(ConfigError::Curve);
        }
        if node.duty_percent < 0.0 || node.duty_percent > 100.0 {
            return Err(ConfigError::Curve);
        }
        if let Some(previous_temperature) = previous {
            if node.temperature_c <= previous_temperature {
                return Err(ConfigError::Curve);
            }
        }
        previous = Some(node.temperature_c);
    }
    Ok(())
}

fn clamp_duty(duty: f32) -> f32 {
    if !duty.is_finite() {
        return 0.0;
    }
    if duty < 0.0 {
        0.0
    } else if duty > 100.0 {
        100.0
    } else {
        duty
    }
}
