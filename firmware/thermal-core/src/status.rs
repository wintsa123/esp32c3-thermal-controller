//! 状态对象：与 `protocol/README.md` 的「状态对象」示例逐字段一致，上限 1024 字节。
//!
//! JSON 形状（注意 `outputs` 是对象、`faults` 是字符串数组、`wifi`/`ota` 是嵌套对象）：
//!
//! ```json
//! {
//!   "schemaVersion": 1,
//!   "firmwareVersion": "1.0.0",
//!   "deviceName": "温控器",
//!   "temperatureC": 42.5,
//!   "faults": [],
//!   "outputs": {"fan_a": {"dutyPercent":55,"rpm":1200}, "fan_b": {...}, "pump": {...}},
//!   "wifi": {"connected": true, "ipv4": "192.168.1.25"},
//!   "ota": {"state":"idle","progressPercent":0,"error":null,"uploadToken":null}
//! }
//! ```

use crate::config::{ConfigError, OutputId};
use crate::control::Faults;
use crate::num;
use crate::{FIRMWARE_VERSION, SCHEMA_VERSION, STATUS_MAX_BYTES};
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// OTA 状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaState {
    Idle,
    Authorized,
    Receiving,
    Verifying,
    Applying,
    Failed,
}

/// 单路输出状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    #[serde(serialize_with = "num::serialize_f32")]
    pub duty_percent: f32,
    pub rpm: Option<u32>,
}

impl Default for OutputStatus {
    fn default() -> Self {
        Self {
            duty_percent: 0.0,
            rpm: None,
        }
    }
}

/// 状态报告。
#[derive(Debug, Clone, PartialEq)]
pub struct StatusReport {
    pub firmware_version: String,
    pub device_name: String,
    pub temperature_c: Option<f32>,
    pub faults: Faults,
    /// 顺序固定：fan_a、fan_b、pump。
    pub outputs: [OutputStatus; 3],
    pub wifi_connected: bool,
    pub ipv4: Option<String>,
    pub ota_state: OtaState,
    pub ota_progress_percent: u8,
    pub ota_error: Option<String>,
    pub ota_upload_token: Option<String>,
}

impl Default for StatusReport {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusReport {
    /// 空白状态：固件版本固定为 [`FIRMWARE_VERSION`]，其余为安全默认值。
    pub fn new() -> Self {
        Self {
            firmware_version: String::from(FIRMWARE_VERSION),
            device_name: String::new(),
            temperature_c: None,
            faults: Faults::default(),
            outputs: [
                OutputStatus::default(),
                OutputStatus::default(),
                OutputStatus::default(),
            ],
            wifi_connected: false,
            ipv4: None,
            ota_state: OtaState::Idle,
            ota_progress_percent: 0,
            ota_error: None,
            ota_upload_token: None,
        }
    }

    /// 按输出 ID 取可变引用（数组下标 0/1/2 固定对应 fan_a/fan_b/pump）。
    pub fn output_mut(&mut self, id: OutputId) -> &mut OutputStatus {
        let index = match id {
            OutputId::FanA => 0usize,
            OutputId::FanB => 1usize,
            OutputId::Pump => 2usize,
        };
        // `index` 恒 <= 2，数组长度恒为 3，不会越界。
        &mut self.outputs[index]
    }

    /// 输出状态 JSON；超过 [`STATUS_MAX_BYTES`] 返回 `Err(ConfigError::Json)`。
    pub fn to_json(&self) -> Result<String, ConfigError> {
        let faults: Vec<&'static str> = self.faults.codes().iter().copied().collect();
        let wire = StatusWire {
            schema_version: SCHEMA_VERSION,
            firmware_version: self.firmware_version.as_str(),
            device_name: self.device_name.as_str(),
            temperature_c: self.temperature_c,
            faults,
            outputs: OutputsWire {
                fan_a: &self.outputs[0],
                fan_b: &self.outputs[1],
                pump: &self.outputs[2],
            },
            wifi: WifiWire {
                connected: self.wifi_connected,
                ipv4: self.ipv4.as_deref(),
            },
            ota: OtaWire {
                state: self.ota_state,
                progress_percent: self.ota_progress_percent,
                error: self.ota_error.as_deref(),
                upload_token: self.ota_upload_token.as_deref(),
            },
        };
        let json = serde_json::to_string(&wire).map_err(|_| ConfigError::Json)?;
        if json.len() > STATUS_MAX_BYTES {
            return Err(ConfigError::Json);
        }
        Ok(json)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusWire<'a> {
    schema_version: u32,
    firmware_version: &'a str,
    device_name: &'a str,
    #[serde(serialize_with = "num::serialize_opt_f32")]
    temperature_c: Option<f32>,
    faults: Vec<&'static str>,
    outputs: OutputsWire<'a>,
    wifi: WifiWire<'a>,
    ota: OtaWire<'a>,
}

#[derive(Serialize)]
struct OutputsWire<'a> {
    fan_a: &'a OutputStatus,
    fan_b: &'a OutputStatus,
    pump: &'a OutputStatus,
}

#[derive(Serialize)]
struct WifiWire<'a> {
    connected: bool,
    ipv4: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtaWire<'a> {
    state: OtaState,
    progress_percent: u8,
    error: Option<&'a str>,
    upload_token: Option<&'a str>,
}
