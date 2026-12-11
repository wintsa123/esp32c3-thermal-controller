//! 设备配置对象：与 `protocol/README.md` 的 JSON 完全一致，未知字段/版本整体拒绝。
//!
//! 全部结构体启用 `deny_unknown_fields`，字段名按协议用 camelCase 序列化；
//! 解析失败一律映射为 [`ConfigError::Json`]，不做部分应用。

use crate::SCHEMA_VERSION;
use crate::curve::{self, Node};
use crate::ntc::{OPERATING_TEMP_MAX_C, OPERATING_TEMP_MIN_C, SUPPLY_MV_MAX, SUPPLY_MV_MIN};
use crate::num;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::RangeInclusive;
use serde::{Deserialize, Serialize};

/// 设备名长度上限（UTF-8 字符数）。
const DEVICE_NAME_MAX_CHARS: usize = 24;
/// 频率上限（Hz）。
const MAX_FREQUENCY_HZ: u32 = 40_000;
/// 每转脉冲数上限。
const MAX_PPR: u8 = 16;
/// 旧固件写入 Flash 的曲线和超温门限范围，不适用于新配置写入。
const LEGACY_TEMP_RANGE: RangeInclusive<f32> = -40.0..=150.0;

/// 逻辑输出 ID（物理映射固定，不可配置）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputId {
    FanA,
    FanB,
    Pump,
}

impl OutputId {
    /// 固定顺序：fan_a、fan_b、pump。
    pub const ALL: [OutputId; 3] = [OutputId::FanA, OutputId::FanB, OutputId::Pump];

    /// 协议中的字符串形式。
    pub fn as_str(self) -> &'static str {
        match self {
            OutputId::FanA => "fan_a",
            OutputId::FanB => "fan_b",
            OutputId::Pump => "pump",
        }
    }
}

/// 负载接线模式。
///
/// 第 2 脚才是供电（`Rev I 固件交接.md` 第 20、43 行），因此：
/// - `four_wire` / `independent_pwm` 走 J*.4 的**反相开漏控制脚**调速；
/// - `two_wire` / `three_wire` 没有控制脚可用，调速由固件在 EN（供电开关）线上
///   **斩波**实现（见 `crate::channel`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// 两线负载：无控制脚，速度由共用 EN 斩波调节。
    TwoWire,
    /// 三线风扇：FG 测速 + 共用 EN 斩波调速（不调制自己的供电档位）。
    ThreeWire,
    /// 四线负载：反相开漏 PWM + 电源。
    FourWire,
    /// 独立 PWM 信号输出。
    IndependentPwm,
}

impl OutputMode {
    /// 是否为 2 线/3 线：没有第 4 脚控制脚，速度只能由 EN 斩波调节。
    ///
    /// 也是"没有独立 PWM 调速通道"的判据（`fan_test` 的单口满速能力、`control` 的
    /// `pwm_active`）。
    pub const fn chopped(self) -> bool {
        matches!(self, Self::TwoWire | Self::ThreeWire)
    }
}

/// 单路输出配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OutputConfig {
    pub id: OutputId,
    pub mode: OutputMode,
    pub frequency_hz: u32,
    pub min_start_percent: u8,
    pub ppr: u8,
}

/// 输出组配置：组内共用曲线、频率与占空比。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GroupConfig {
    pub id: String,
    pub outputs: Vec<OutputId>,
    /// 组内任一输出，或省略/`null` 表示不测速。
    #[serde(default)]
    pub tach_output: Option<OutputId>,
    pub curve: Vec<Node>,
}

/// 设备配置对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeviceConfig {
    pub schema_version: u32,
    pub device_name: String,
    /// 达到或超过该温度即报警；可配置范围为 Rev I 的 NTC 工作区间。
    #[serde(serialize_with = "num::serialize_f32")]
    pub over_temp_c: f32,
    pub ntc_supply_mv: u32,
    pub outputs: Vec<OutputConfig>,
    pub groups: Vec<GroupConfig>,
}

impl DeviceConfig {
    /// 与 `protocol/README.md` 示例一致的默认配置。
    pub fn defaults() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            device_name: String::from("温控器"),
            over_temp_c: crate::ntc::DEFAULT_OVER_TEMP_C,
            ntc_supply_mv: 3300,
            outputs: alloc::vec![
                OutputConfig {
                    id: OutputId::FanA,
                    mode: OutputMode::FourWire,
                    frequency_hz: 25_000,
                    min_start_percent: 25,
                    ppr: 2,
                },
                OutputConfig {
                    id: OutputId::FanB,
                    mode: OutputMode::FourWire,
                    frequency_hz: 25_000,
                    min_start_percent: 25,
                    ppr: 2,
                },
                OutputConfig {
                    id: OutputId::Pump,
                    mode: OutputMode::FourWire,
                    frequency_hz: 25_000,
                    min_start_percent: 30,
                    ppr: 2,
                },
            ],
            groups: alloc::vec![
                GroupConfig {
                    id: String::from("fan_group"),
                    outputs: alloc::vec![OutputId::FanA, OutputId::FanB],
                    tach_output: Some(OutputId::FanA),
                    curve: alloc::vec![
                        Node::new(25.0, 0.0),
                        Node::new(35.0, 25.0),
                        Node::new(60.0, 100.0),
                    ],
                },
                GroupConfig {
                    id: String::from("pump_group"),
                    outputs: alloc::vec![OutputId::Pump],
                    tach_output: Some(OutputId::Pump),
                    curve: alloc::vec![
                        Node::new(25.0, 0.0),
                        Node::new(35.0, 30.0),
                        Node::new(60.0, 100.0),
                    ],
                },
            ],
        }
    }

    /// 解析并校验配置 JSON。任何语法/字段/版本/取值问题都整体拒绝。
    pub fn from_json(json: &str) -> Result<Self, ConfigError> {
        let config: DeviceConfig = serde_json::from_str(json).map_err(|_| ConfigError::Json)?;
        config.validate()?;
        Ok(config)
    }

    /// 只用于加载通过记录校验的 Flash 配置。迁移只改返回值，不改变持久化内容。
    ///
    /// 当前配置原样返回。若仅有旧温度范围差异，保留其他设置并迁移温度字段。
    /// 新配置写入必须继续使用 [`Self::from_json`]。
    pub fn from_stored_json(json: &str) -> Result<Self, ConfigError> {
        let mut config: Self = serde_json::from_str(json).map_err(|_| ConfigError::Json)?;
        match config.validate() {
            Ok(()) => return Ok(config),
            Err(ConfigError::OverTemp | ConfigError::Curve) => {}
            Err(error) => return Err(error),
        }

        config.validate_with_temperature_range(&LEGACY_TEMP_RANGE)?;
        config.over_temp_c = config
            .over_temp_c
            .clamp(OPERATING_TEMP_MIN_C, OPERATING_TEMP_MAX_C);
        for group in &mut config.groups {
            curve::clip_to_operating_range(&mut group.curve);
        }
        config.validate()?;
        Ok(config)
    }

    /// 校验后序列化；非法配置不产出 JSON。
    pub fn to_json(&self) -> Result<String, ConfigError> {
        self.validate()?;
        serde_json::to_string(self).map_err(|_| ConfigError::Json)
    }

    /// 完整校验协议配置和 Rev I 的 NTC 工作区间。
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validate_with_temperature_range(&(OPERATING_TEMP_MIN_C..=OPERATING_TEMP_MAX_C))
    }

    fn validate_with_temperature_range(
        &self,
        temperature_range: &RangeInclusive<f32>,
    ) -> Result<(), ConfigError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ConfigError::SchemaVersion);
        }

        let name_chars = self.device_name.chars().count();
        if name_chars == 0 || name_chars > DEVICE_NAME_MAX_CHARS {
            return Err(ConfigError::DeviceName);
        }

        if !temperature_range.contains(&self.over_temp_c) {
            return Err(ConfigError::OverTemp);
        }

        if self.ntc_supply_mv < SUPPLY_MV_MIN || self.ntc_supply_mv > SUPPLY_MV_MAX {
            return Err(ConfigError::NtcSupply);
        }

        // 输出：必须恰好 fan_a、fan_b、pump 各一次（顺序不限）。
        if self.outputs.len() != OutputId::ALL.len() {
            return Err(ConfigError::Outputs);
        }
        for required in OutputId::ALL {
            let count = self
                .outputs
                .iter()
                .filter(|item| item.id == required)
                .count();
            if count != 1 {
                return Err(ConfigError::Outputs);
            }
        }
        for output in &self.outputs {
            if output.frequency_hz == 0 || output.frequency_hz > MAX_FREQUENCY_HZ {
                return Err(ConfigError::Frequency);
            }
            if output.min_start_percent > 100 {
                return Err(ConfigError::MinStart);
            }
            if output.id == OutputId::Pump && output.mode == OutputMode::ThreeWire {
                return Err(ConfigError::Outputs);
            }
            if output.ppr == 0 || output.ppr > MAX_PPR {
                return Err(ConfigError::Ppr);
            }
        }

        // 组：非空、ID 唯一、输出非空且不重复、测速在组内、曲线合法、组内频率一致。
        if self.groups.is_empty() {
            return Err(ConfigError::Groups);
        }
        for (index, group) in self.groups.iter().enumerate() {
            if group.id.is_empty() {
                return Err(ConfigError::Groups);
            }
            if self
                .groups
                .iter()
                .take(index)
                .any(|earlier| earlier.id == group.id)
            {
                return Err(ConfigError::Groups);
            }
            if group.outputs.is_empty() {
                return Err(ConfigError::Groups);
            }
            for (position, id) in group.outputs.iter().enumerate() {
                if group
                    .outputs
                    .iter()
                    .take(position)
                    .any(|earlier| earlier == id)
                {
                    return Err(ConfigError::Groups);
                }
                if self.output(*id).is_none() {
                    return Err(ConfigError::Groups);
                }
            }
            if let Some(tach) = group.tach_output {
                if !group.outputs.contains(&tach) {
                    return Err(ConfigError::TachOutput);
                }
            }
            curve::validate_in_range(&group.curve, temperature_range)?;

            let mut frequency: Option<u32> = None;
            for id in &group.outputs {
                let Some(output) = self.output(*id) else {
                    return Err(ConfigError::Groups);
                };
                match frequency {
                    None => frequency = Some(output.frequency_hz),
                    Some(expected) if expected != output.frequency_hz => {
                        return Err(ConfigError::Frequency);
                    }
                    Some(_) => {}
                }
            }
        }

        // 每个物理输出必须且只能属于一个组。
        for id in OutputId::ALL {
            let count = self
                .groups
                .iter()
                .filter(|group| group.outputs.contains(&id))
                .count();
            if count != 1 {
                return Err(ConfigError::Groups);
            }
        }

        // 共用 FAN_EN 的斩波约束（`crate::channel`）：两只风扇共用 GPIO6 与同一路受控
        // 12 V，只能有**一个**斩波占空比。任一只风扇走 EN 斩波（two_wire/three_wire）时，
        // 两只风扇必须同组（同曲线、同频率），否则硬件无法同时满足两个要求 → fail-closed。
        // 泵有自己的 EN（GPIO5），不受此限。
        if [OutputId::FanA, OutputId::FanB]
            .iter()
            .any(|id| self.output(*id).is_some_and(|output| output.mode.chopped()))
        {
            match (
                self.group_of(OutputId::FanA),
                self.group_of(OutputId::FanB),
            ) {
                (Some(fan_a), Some(fan_b)) if fan_a.id == fan_b.id => {}
                // 上面的组校验已保证每个输出恰好属于一个组，这里只是 fail-closed 兜底。
                _ => return Err(ConfigError::FanEnGroup),
            }
        }

        Ok(())
    }

    /// 按 ID 查询输出配置。
    pub fn output(&self, id: OutputId) -> Option<&OutputConfig> {
        self.outputs.iter().find(|item| item.id == id)
    }

    /// 查询某输出所属的组。
    pub fn group_of(&self, id: OutputId) -> Option<&GroupConfig> {
        self.groups.iter().find(|group| group.outputs.contains(&id))
    }

    /// 按组 ID 查询组。
    pub fn group(&self, group_id: &str) -> Option<&GroupConfig> {
        self.groups.iter().find(|group| group.id == group_id)
    }
}

/// 曲线写入使用当前设备配置，其他参数不由客户端回传或覆盖。
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CurvePatch {
    schema_version: u32,
    op: CurveOp,
    groups: Vec<CurveReplacement>,
}

#[derive(Deserialize)]
enum CurveOp {
    #[serde(rename = "curves.replace")]
    Replace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CurveReplacement {
    id: String,
    outputs: Vec<OutputId>,
    curve: Vec<[f64; 2]>,
}

/// 验证整个事务并建立候选配置；失败不改变原配置。
pub fn replace_curves(current: &DeviceConfig, json: &str) -> Result<DeviceConfig, ConfigError> {
    if json.len() > crate::CONFIG_MAX_BYTES {
        return Err(ConfigError::Json);
    }
    let CurvePatch {
        schema_version,
        op: CurveOp::Replace,
        groups,
    } = serde_json::from_str(json).map_err(|_| ConfigError::Json)?;
    if schema_version != SCHEMA_VERSION {
        return Err(ConfigError::SchemaVersion);
    }
    if groups.is_empty() || groups.len() > current.groups.len() {
        return Err(ConfigError::Groups);
    }

    let mut next = current.clone();
    for (index, patch) in groups.iter().enumerate() {
        if groups[..index].iter().any(|earlier| earlier.id == patch.id) {
            return Err(ConfigError::Groups);
        }
        let group = next
            .groups
            .iter_mut()
            .find(|group| group.id == patch.id)
            .ok_or(ConfigError::Groups)?;
        if group.outputs.len() != patch.outputs.len()
            || group.outputs.iter().any(|id| !patch.outputs.contains(id))
        {
            return Err(ConfigError::Groups);
        }
        let curve = patch
            .curve
            .iter()
            .map(|&[temp, duty]| {
                if !(f64::from(OPERATING_TEMP_MIN_C)..=f64::from(OPERATING_TEMP_MAX_C))
                    .contains(&temp)
                    || !(0.0..=100.0).contains(&duty)
                {
                    return Err(ConfigError::Curve);
                }
                Ok(Node::new(temp as f32, duty as f32))
            })
            .collect::<Result<Vec<_>, _>>()?;
        group.curve = curve;
    }
    next.validate()?;
    Ok(next)
}

/// 配置错误（协议要求的拒绝类别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// 语法/字段/类型/未知字段。
    Json,
    /// `schemaVersion != 1`。
    SchemaVersion,
    /// 输出 ID 集合、重复或数量错误。
    Outputs,
    /// 组集合、归属或重复错误。
    Groups,
    /// `tachOutput` 不在组内。
    TachOutput,
    /// 频率 0 或 > 40000，或组内频率不一致。
    Frequency,
    /// 任一风扇为 `two_wire`/`three_wire`（EN 斩波）时，两只风扇不在同一个组。
    FanEnGroup,
    /// 最小启动占空比 > 100。
    MinStart,
    /// PPR 0 或 > 16。
    Ppr,
    /// 曲线节点数量/单调性/范围。
    Curve,
    /// 名称长度不在 1..=24 个 UTF-8 字符。
    DeviceName,
    /// 超温门限不在 Rev I 的 NTC 工作区间（含非有限值）。
    OverTemp,
    /// 供电毫伏超出 2500..=3600。
    NtcSupply,
    /// CONTROL 对象未知 op/字段/版本不符/超长。
    ControlOp,
    /// Wi-Fi 凭据对象字段/长度/编码非法。
    WifiCredentials,
}

impl ConfigError {
    /// 稳定的机器可读错误码。
    pub fn code(self) -> &'static str {
        match self {
            ConfigError::Json => "json",
            ConfigError::SchemaVersion => "schema_version",
            ConfigError::Outputs => "outputs",
            ConfigError::Groups => "groups",
            ConfigError::TachOutput => "tach_output",
            ConfigError::Frequency => "frequency",
            ConfigError::FanEnGroup => "fan_en_group",
            ConfigError::MinStart => "min_start",
            ConfigError::Ppr => "ppr",
            ConfigError::Curve => "curve",
            ConfigError::DeviceName => "device_name",
            ConfigError::OverTemp => "over_temp",
            ConfigError::NtcSupply => "ntc_supply",
            ConfigError::ControlOp => "control_op",
            ConfigError::WifiCredentials => "wifi_credentials",
        }
    }
}
