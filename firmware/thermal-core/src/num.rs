//! JSON 数值序列化辅助。
//!
//! `protocol/README.md` 的示例把整数值写成 `90` / `55`，而 Rust 的 `f32` 默认会被
//! serde 输出成 `90.0` / `55.0`。两者都是合法 JSON，但为了让固件产出的 JSON 与协议
//! 示例逐字节一致，这里把整数值的 `f32` 序列化为 JSON 整数；非整数值仍按浮点输出。
//! 非有限值（NaN/Inf）在 JSON 中不存在，统一输出 `null`。

use serde::Serializer;

/// 整数值输出为 JSON 整数，其余输出为 JSON 浮点。
pub(crate) fn serialize_f32<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
    serialize_value(*value, serializer)
}

/// `Option<f32>` 版本：`None` 输出 `null`。
pub(crate) fn serialize_opt_f32<S: Serializer>(
    value: &Option<f32>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(inner) => serialize_value(*inner, serializer),
        None => serializer.serialize_none(),
    }
}

fn serialize_value<S: Serializer>(value: f32, serializer: S) -> Result<S::Ok, S::Error> {
    if !value.is_finite() {
        return serializer.serialize_none();
    }
    // `f32::fract`/`trunc`/`abs` 只在 std 提供，no_std 下用 libm 与手写比较。
    let magnitude = if value < 0.0 { -value } else { value };
    if libm::truncf(value) == value && magnitude <= 9_007_199_254_740_992.0 {
        return serializer.serialize_i64(value as i64);
    }
    serializer.serialize_f64(value as f64)
}
