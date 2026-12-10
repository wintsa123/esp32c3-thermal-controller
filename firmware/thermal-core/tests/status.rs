//! 状态对象 JSON 字段、顺序与 1024 字节上限。

mod common;

use common::STATUS_EXAMPLE;
use serde_json::{json, Value};
use thermal_core::config::OutputId;
use thermal_core::control::Faults;
use thermal_core::status::{OtaState, OutputStatus, StatusReport};
use thermal_core::STATUS_MAX_BYTES;

fn value_of(report: &StatusReport) -> Value {
    let json = report.to_json().expect("状态应可序列化");
    serde_json::from_str(&json).expect("输出必须是合法 JSON")
}

#[test]
fn new_report_defaults() {
    let report = StatusReport::new();
    let value = value_of(&report);
    assert_eq!(value["schemaVersion"], json!(1));
    assert_eq!(value["firmwareVersion"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(value["deviceName"], json!(""));
    assert_eq!(value["temperatureC"], Value::Null);
    assert_eq!(value["faults"], json!([]));
    assert_eq!(value["outputs"]["fan_a"]["dutyPercent"], json!(0));
    assert_eq!(value["outputs"]["fan_a"]["rpm"], Value::Null);
    assert_eq!(value["outputs"]["fan_b"]["rpm"], Value::Null);
    assert_eq!(value["outputs"]["pump"]["rpm"], Value::Null);
    assert_eq!(value["wifi"]["connected"], json!(false));
    assert_eq!(value["wifi"]["ipv4"], Value::Null);
    assert_eq!(value["ota"]["state"], json!("idle"));
    assert_eq!(value["ota"]["progressPercent"], json!(0));
    assert_eq!(value["ota"]["error"], Value::Null);
    assert_eq!(value["ota"]["uploadToken"], Value::Null);
}

#[test]
fn base_report_matches_protocol_example() {
    let mut report = StatusReport::new();
    report.device_name = String::from("温控器");
    report.temperature_c = Some(42.5);
    report.output_mut(OutputId::FanA).duty_percent = 55.0;
    report.output_mut(OutputId::FanA).rpm = Some(1_200);
    report.output_mut(OutputId::FanB).duty_percent = 55.0;
    report.output_mut(OutputId::Pump).duty_percent = 35.0;
    report.wifi_connected = true;
    report.ipv4 = Some(String::from("192.168.1.25"));

    let produced = value_of(&report);
    let mut expected: Value = serde_json::from_str(STATUS_EXAMPLE).expect("示例是合法 JSON");
    expected["firmwareVersion"] = json!(env!("CARGO_PKG_VERSION"));
    assert_eq!(produced, expected);
}

#[test]
fn faults_render_as_string_array() {
    let mut report = StatusReport::new();
    report.faults = Faults {
        ntc_short: true,
        ntc_open: true,
        adc_error: true,
        over_temperature: true,
    };
    let value = value_of(&report);
    assert_eq!(
        value["faults"],
        json!(["ntc_short", "ntc_open", "adc_error", "over_temperature"])
    );

    let mut report = StatusReport::new();
    report.faults = Faults {
        over_temperature: true,
        ..Faults::default()
    };
    assert_eq!(value_of(&report)["faults"], json!(["over_temperature"]));
}

#[test]
fn ota_fields_and_states() {
    let mut report = StatusReport::new();
    report.ota_state = OtaState::Receiving;
    report.ota_progress_percent = 42;
    let value = value_of(&report);
    assert_eq!(value["ota"]["state"], json!("receiving"));
    assert_eq!(value["ota"]["progressPercent"], json!(42));

    report.ota_state = OtaState::Failed;
    report.ota_error = Some(String::from("bad image"));
    report.ota_upload_token = Some(String::from("abababababababababababababababab"));
    let value = value_of(&report);
    assert_eq!(value["ota"]["state"], json!("failed"));
    assert_eq!(value["ota"]["error"], json!("bad image"));
    assert_eq!(
        value["ota"]["uploadToken"],
        json!("abababababababababababababababab")
    );
}

#[test]
fn ota_state_snake_case_round_trip() {
    let cases = [
        (OtaState::Idle, "\"idle\""),
        (OtaState::Authorized, "\"authorized\""),
        (OtaState::Receiving, "\"receiving\""),
        (OtaState::Verifying, "\"verifying\""),
        (OtaState::Applying, "\"applying\""),
        (OtaState::Failed, "\"failed\""),
    ];
    for (state, text) in cases {
        assert_eq!(serde_json::to_string(&state).expect("可序列化"), text);
        assert_eq!(
            serde_json::from_str::<OtaState>(text).expect("可反序列化"),
            state
        );
    }
}

#[test]
fn output_status_uses_camel_case_and_compact_numbers() {
    let status = OutputStatus {
        duty_percent: 55.0,
        rpm: Some(1_200),
    };
    assert_eq!(
        serde_json::to_value(&status).expect("可序列化"),
        json!({"dutyPercent": 55, "rpm": 1200})
    );

    let fractional = OutputStatus {
        duty_percent: 12.5,
        rpm: None,
    };
    assert_eq!(
        serde_json::to_value(&fractional).expect("可序列化"),
        json!({"dutyPercent": 12.5, "rpm": null})
    );

    // 往返
    let parsed: OutputStatus =
        serde_json::from_value(json!({"dutyPercent": 30, "rpm": null})).expect("可反序列化");
    assert_eq!(parsed.duty_percent, 30.0);
    assert_eq!(parsed.rpm, None);
}

#[test]
fn integral_numbers_are_written_without_decimal_point() {
    let mut report = StatusReport::new();
    report.temperature_c = Some(40.0);
    report.output_mut(OutputId::Pump).duty_percent = 100.0;
    let text = report.to_json().expect("可序列化");
    assert!(text.contains("\"temperatureC\":40"), "{text}");
    assert!(text.contains("\"dutyPercent\":100"), "{text}");
    assert!(!text.contains("\"temperatureC\":40.0"), "{text}");

    report.temperature_c = Some(42.5);
    let text = report.to_json().expect("可序列化");
    assert!(text.contains("\"temperatureC\":42.5"), "{text}");
}

#[test]
fn nan_temperature_becomes_null() {
    let mut report = StatusReport::new();
    report.temperature_c = Some(f32::NAN);
    let value = value_of(&report);
    assert_eq!(value["temperatureC"], Value::Null);
}

#[test]
fn output_mut_targets_expected_slot() {
    let mut report = StatusReport::new();
    report.output_mut(OutputId::FanA).duty_percent = 10.0;
    report.output_mut(OutputId::FanB).duty_percent = 20.0;
    report.output_mut(OutputId::Pump).duty_percent = 30.0;
    report.output_mut(OutputId::FanB).rpm = Some(900);
    let value = value_of(&report);
    assert_eq!(value["outputs"]["fan_a"]["dutyPercent"], json!(10));
    assert_eq!(value["outputs"]["fan_b"]["dutyPercent"], json!(20));
    assert_eq!(value["outputs"]["fan_b"]["rpm"], json!(900));
    assert_eq!(value["outputs"]["pump"]["dutyPercent"], json!(30));
}

#[test]
fn status_respects_1024_byte_limit() {
    let plain = StatusReport::new();
    let text = plain.to_json().expect("默认状态可序列化");
    assert!(text.len() <= STATUS_MAX_BYTES);
    assert_eq!(STATUS_MAX_BYTES, 1024);

    let mut report = StatusReport::new();
    report.device_name = "温".repeat(24);
    assert!(report.to_json().expect("正常状态可序列化").len() <= STATUS_MAX_BYTES);

    // 24 个汉字的名字不会超限；异常长的诊断文本会超限
    report.ota_error = Some("x".repeat(STATUS_MAX_BYTES));
    assert_eq!(
        report.to_json(),
        Err(thermal_core::config::ConfigError::Json)
    );
}

#[test]
fn default_equals_new() {
    assert_eq!(StatusReport::default(), StatusReport::new());
    assert_eq!(OutputStatus::default(), OutputStatus { duty_percent: 0.0, rpm: None });
}
