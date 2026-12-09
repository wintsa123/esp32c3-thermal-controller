//! 配置对象：协议示例一致性、往返、全部拒绝路径。

mod common;

use common::CONFIG_EXAMPLE;
use serde_json::Value;
use thermal_core::config::{ConfigError, DeviceConfig, OutputId, OutputMode};
use thermal_core::{CONFIG_MAX_BYTES, SCHEMA_VERSION};

fn base() -> Value {
    serde_json::to_value(DeviceConfig::defaults()).expect("默认配置可序列化")
}

fn parse(value: &Value) -> Result<DeviceConfig, ConfigError> {
    DeviceConfig::from_json(&value.to_string())
}

#[test]
fn defaults_match_protocol_example() {
    let from_example = DeviceConfig::from_json(CONFIG_EXAMPLE).expect("协议示例必须可解析");
    assert_eq!(from_example, DeviceConfig::defaults());

    let example_value: Value = serde_json::from_str(CONFIG_EXAMPLE).expect("示例是合法 JSON");
    assert_eq!(
        serde_json::to_value(DeviceConfig::defaults()).expect("可序列化"),
        example_value
    );
}

#[test]
fn json_round_trip_is_stable() {
    let config = DeviceConfig::defaults();
    assert!(config.validate().is_ok());
    let json = config.to_json().expect("默认配置可序列化");
    let reparsed = DeviceConfig::from_json(&json).expect("自身输出必须可解析");
    assert_eq!(reparsed, config);
    assert_eq!(reparsed.to_json().expect("可序列化"), json);
}

#[test]
fn json_uses_protocol_field_names_and_shapes() {
    let json = DeviceConfig::defaults().to_json().expect("可序列化");
    assert!(json.contains("\"schemaVersion\":1"), "{json}");
    assert!(json.contains("\"deviceName\":\"温控器\""), "{json}");
    assert!(json.contains("\"overTempC\":90"), "{json}");
    assert!(json.contains("\"ntcSupplyMv\":3300"), "{json}");
    assert!(json.contains("\"frequencyHz\":25000"), "{json}");
    assert!(json.contains("\"minStartPercent\":25"), "{json}");
    assert!(json.contains("\"tachOutput\":\"fan_a\""), "{json}");
    assert!(json.contains("\"curve\":[[25,0],[35,25],[60,100]]"), "{json}");
    assert!(!json.contains("over_temp_c"), "{json}");
    assert!(!json.contains("schema_version"), "{json}");
}

#[test]
fn config_example_fits_characteristic_limit() {
    assert!(CONFIG_EXAMPLE.len() <= CONFIG_MAX_BYTES);
}

#[test]
fn lookup_helpers() {
    let config = DeviceConfig::defaults();
    assert_eq!(
        config.output(OutputId::FanA).expect("fan_a 存在").mode,
        OutputMode::FourWire
    );
    assert_eq!(config.output(OutputId::Pump).expect("pump 存在").ppr, 2);
    assert_eq!(
        config.group_of(OutputId::FanB).expect("fan_b 有组").id,
        "fan_group"
    );
    assert_eq!(
        config.group_of(OutputId::Pump).expect("pump 有组").id,
        "pump_group"
    );
    assert_eq!(
        config.group("fan_group").expect("组存在").outputs,
        vec![OutputId::FanA, OutputId::FanB]
    );
    assert!(config.group("missing").is_none());
}

#[test]
fn rejects_json_shape_problems() {
    let mut value = base();
    value["extra"] = Value::from(1);
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value.as_object_mut().expect("对象").remove("deviceName");
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["outputs"][0]["id"] = Value::from("fan_c");
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["outputs"][0]["mode"] = Value::from("five_wire");
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["outputs"][0]["mode"] = Value::from(3);
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["outputs"][0]["ppr"] = Value::from("2");
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["schemaVersion"] = Value::from("1");
    assert_eq!(parse(&value), Err(ConfigError::Json));

    assert_eq!(
        DeviceConfig::from_json("not json"),
        Err(ConfigError::Json)
    );
    assert_eq!(DeviceConfig::from_json(""), Err(ConfigError::Json));
    assert_eq!(
        DeviceConfig::from_json(&format!("{CONFIG_EXAMPLE} trailing")),
        Err(ConfigError::Json)
    );
}

#[test]
fn rejects_wrong_schema_version() {
    let mut value = base();
    value["schemaVersion"] = Value::from(2);
    assert_eq!(parse(&value), Err(ConfigError::SchemaVersion));
    let mut value = base();
    value["schemaVersion"] = Value::from(0);
    assert_eq!(parse(&value), Err(ConfigError::SchemaVersion));
}

#[test]
fn rejects_output_set_problems() {
    // 少一路
    let mut value = base();
    value["outputs"].as_array_mut().expect("数组").pop();
    assert_eq!(parse(&value), Err(ConfigError::Outputs));

    // 重复并缺一路
    let mut value = base();
    value["outputs"][2]["id"] = Value::from("fan_a");
    assert_eq!(parse(&value), Err(ConfigError::Outputs));
}

#[test]
fn rejects_per_output_range_problems() {
    let mut value = base();
    value["outputs"][0]["frequencyHz"] = Value::from(0);
    assert_eq!(parse(&value), Err(ConfigError::Frequency));

    let mut value = base();
    value["outputs"][0]["frequencyHz"] = Value::from(40_001);
    assert_eq!(parse(&value), Err(ConfigError::Frequency));

    let mut value = base();
    value["outputs"][0]["frequencyHz"] = Value::from(40_000);
    value["outputs"][1]["frequencyHz"] = Value::from(40_000);
    assert!(parse(&value).is_ok());

    let mut value = base();
    value["outputs"][0]["minStartPercent"] = Value::from(101);
    assert_eq!(parse(&value), Err(ConfigError::MinStart));

    let mut value = base();
    value["outputs"][0]["minStartPercent"] = Value::from(100);
    assert!(parse(&value).is_ok());

    let mut value = base();
    value["outputs"][0]["ppr"] = Value::from(0);
    assert_eq!(parse(&value), Err(ConfigError::Ppr));

    let mut value = base();
    value["outputs"][2]["ppr"] = Value::from(17);
    assert_eq!(parse(&value), Err(ConfigError::Ppr));
}

#[test]
fn rejects_group_problems() {
    // 输出未归属任何组
    let mut value = base();
    value["groups"][0]["outputs"] = Value::from(vec!["fan_a"]);
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 输出同时属于两个组
    let mut value = base();
    value["groups"][1]["outputs"] = Value::from(vec!["pump", "fan_a"]);
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 组内重复
    let mut value = base();
    value["groups"][0]["outputs"] = Value::from(vec!["fan_a", "fan_a", "fan_b", "pump"]);
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 组为空
    let mut value = base();
    value["groups"] = Value::from(Vec::<Value>::new());
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 组 ID 重复
    let mut value = base();
    value["groups"][1]["id"] = Value::from("fan_group");
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 组 ID 为空
    let mut value = base();
    value["groups"][0]["id"] = Value::from("");
    assert_eq!(parse(&value), Err(ConfigError::Groups));

    // 组内输出为空
    let mut value = base();
    value["groups"][0]["outputs"] = Value::from(Vec::<Value>::new());
    assert_eq!(parse(&value), Err(ConfigError::Groups));
}

#[test]
fn rejects_tach_output_outside_group() {
    let mut value = base();
    value["groups"][0]["tachOutput"] = Value::from("pump");
    assert_eq!(parse(&value), Err(ConfigError::TachOutput));

    // 省略 tachOutput 视为不测速
    let mut value = base();
    value["groups"][0]
        .as_object_mut()
        .expect("对象")
        .remove("tachOutput");
    assert!(parse(&value).is_ok());

    // null 也合法
    let mut value = base();
    value["groups"][0]["tachOutput"] = Value::Null;
    assert!(parse(&value).is_ok());
}

#[test]
fn rejects_inconsistent_group_frequency() {
    let mut value = base();
    value["outputs"][1]["frequencyHz"] = Value::from(24_000);
    assert_eq!(parse(&value), Err(ConfigError::Frequency));

    // 跨组频率不同是允许的
    let mut value = base();
    value["outputs"][2]["frequencyHz"] = Value::from(20_000);
    assert!(parse(&value).is_ok());
}

#[test]
fn rejects_bad_curves() {
    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![35, 0], vec![25, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0], vec![25, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![-41, 0], vec![25, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0], vec![151, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0], vec![35, 101]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    // 节点不是二元数组
    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0, 1], vec![35, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Json));

    let mut value = base();
    value["groups"][0]["curve"] =
        Value::from(vec![serde_json::json!({"temperatureC": 25, "dutyPercent": 0})]);
    assert_eq!(parse(&value), Err(ConfigError::Json));

    // 17 个节点
    let mut value = base();
    let nodes: Vec<Value> = (0..17).map(|index| Value::from(vec![index, 0])).collect();
    value["groups"][0]["curve"] = Value::from(nodes);
    assert_eq!(parse(&value), Err(ConfigError::Curve));
}

#[test]
fn rejects_device_name_lengths() {
    let mut value = base();
    value["deviceName"] = Value::from("");
    assert_eq!(parse(&value), Err(ConfigError::DeviceName));

    let mut value = base();
    value["deviceName"] = Value::from("a".repeat(25));
    assert_eq!(parse(&value), Err(ConfigError::DeviceName));

    // 24 个非 ASCII 字符（UTF-8 字节数 72）合法：按字符数计。
    let mut value = base();
    value["deviceName"] = Value::from("温".repeat(24));
    assert!(parse(&value).is_ok());

    let mut value = base();
    value["deviceName"] = Value::from("温".repeat(25));
    assert_eq!(parse(&value), Err(ConfigError::DeviceName));

    let mut value = base();
    value["deviceName"] = Value::from("a".repeat(24));
    assert!(parse(&value).is_ok());
}

#[test]
fn rejects_over_temp_and_supply_ranges() {
    for over_temp in [-41, 151] {
        let mut value = base();
        value["overTempC"] = Value::from(over_temp);
        assert_eq!(parse(&value), Err(ConfigError::OverTemp));
    }
    for over_temp in [-40, 150] {
        let mut value = base();
        value["overTempC"] = Value::from(over_temp);
        assert!(parse(&value).is_ok());
    }

    for supply in [2499, 3601] {
        let mut value = base();
        value["ntcSupplyMv"] = Value::from(supply);
        assert_eq!(parse(&value), Err(ConfigError::NtcSupply));
    }
    for supply in [2500, 3600] {
        let mut value = base();
        value["ntcSupplyMv"] = Value::from(supply);
        assert!(parse(&value).is_ok());
    }
}

#[test]
fn to_json_refuses_invalid_config() {
    let mut config = DeviceConfig::defaults();
    config.schema_version = 7;
    assert_eq!(config.to_json(), Err(ConfigError::SchemaVersion));

    let mut config = DeviceConfig::defaults();
    config.device_name = String::new();
    assert_eq!(config.to_json(), Err(ConfigError::DeviceName));
}

#[test]
fn schema_version_constant() {
    assert_eq!(SCHEMA_VERSION, 1);
    assert_eq!(DeviceConfig::defaults().schema_version, 1);
}

#[test]
fn error_codes_are_stable() {
    let cases = [
        (ConfigError::Json, "json"),
        (ConfigError::SchemaVersion, "schema_version"),
        (ConfigError::Outputs, "outputs"),
        (ConfigError::Groups, "groups"),
        (ConfigError::TachOutput, "tach_output"),
        (ConfigError::Frequency, "frequency"),
        (ConfigError::MinStart, "min_start"),
        (ConfigError::Ppr, "ppr"),
        (ConfigError::Curve, "curve"),
        (ConfigError::DeviceName, "device_name"),
        (ConfigError::OverTemp, "over_temp"),
        (ConfigError::NtcSupply, "ntc_supply"),
        (ConfigError::ControlOp, "control_op"),
        (ConfigError::WifiCredentials, "wifi_credentials"),
    ];
    for (error, code) in cases {
        assert_eq!(error.code(), code);
        assert!(!error.code().is_empty());
    }
}
