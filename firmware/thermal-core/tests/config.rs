//! 配置对象：协议示例一致性、往返、全部拒绝路径。

mod common;

use common::CONFIG_EXAMPLE;
use serde_json::{json, Value};
use thermal_core::config::{ConfigError, DeviceConfig, OutputId, OutputMode};
use thermal_core::curve::{self, Node};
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
fn accepts_independently_powered_fans() {
    let mut value = base();
    value["outputs"][0]["mode"] = json!("two_wire");
    value["outputs"][0]["frequencyHz"] = json!(250);
    value["groups"][0]["outputs"] = json!(["fan_a"]);
    value["groups"][1]["outputs"] = json!(["pump", "fan_b"]);
    assert!(parse(&value).is_ok());

    // 同样分组但两只风扇都是 4 线：各自的第 4 脚独立，允许。
    let mut value = base();
    value["groups"][0]["outputs"] = json!(["fan_a"]);
    value["groups"][1]["outputs"] = json!(["pump", "fan_b"]);
    assert!(parse(&value).is_ok());

    // 泵走 EN 斩波不受此限：泵有自己的 PUMP_EN（GPIO5）。
    let mut value = base();
    value["outputs"][2]["mode"] = json!("two_wire");
    value["groups"][0]["outputs"] = json!(["fan_a"]);
    value["groups"][1]["outputs"] = json!(["pump", "fan_b"]);
    assert!(parse(&value).is_ok());

    // 同组的两只 2/3 线风扇合法；一只是 2/3 线、另一只 4 线也合法。
    let mut value = base();
    value["outputs"][0]["mode"] = json!("three_wire");
    value["outputs"][1]["mode"] = json!("three_wire");
    value["outputs"][0]["frequencyHz"] = json!(250);
    value["outputs"][1]["frequencyHz"] = json!(250);
    assert!(parse(&value).is_ok());
    let mut value = base();
    value["outputs"][1]["mode"] = json!("three_wire");
    value["outputs"][0]["frequencyHz"] = json!(250);
    value["outputs"][1]["frequencyHz"] = json!(250);
    assert!(parse(&value).is_ok());
}

#[test]
fn rejects_control_pin_frequencies_on_fan_supply() {
    for i in 0..2 {
        for mode in ["two_wire", "three_wire"] {
            let mut value = base();
            value["outputs"][i]["mode"] = json!(mode);
            for hz in [250, 1000, 1001, 25000] {
                for k in 0..2 { value["outputs"][k]["frequencyHz"] = json!(hz); }
                if hz <= 1000 {
                    assert!(parse(&value).is_ok());
                } else {
                    assert_eq!(parse(&value), Err(ConfigError::Frequency));
                }
            }
        }
    }
}

#[test]
fn accepts_curve_at_ntc_operating_bounds() {
    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![0, 0], vec![90, 100]]);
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
    value["groups"][0]["curve"] = Value::from(vec![vec![-1, 0], vec![25, 25]]);
    assert_eq!(parse(&value), Err(ConfigError::Curve));

    let mut value = base();
    value["groups"][0]["curve"] = Value::from(vec![vec![25, 0], vec![91, 25]]);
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
    for over_temp in [-0.1, 90.1, 150.0] {
        let mut value = base();
        value["overTempC"] = Value::from(over_temp);
        assert_eq!(parse(&value), Err(ConfigError::OverTemp));
    }
    for over_temp in [0, 90] {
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
fn rejects_invalid_over_temp_when_serializing() {
    let mut config = DeviceConfig::defaults();
    for threshold in [90.1, f32::NAN, f32::INFINITY] {
        config.over_temp_c = threshold;
        assert_eq!(config.to_json(), Err(ConfigError::OverTemp));
    }
}

#[test]
fn stored_legacy_config_preserves_other_settings() {
    let mut value = base();
    value["deviceName"] = json!("旧设备");
    value["ntcSupplyMv"] = json!(3200);
    value["outputs"][2]["frequencyHz"] = json!(20_000);
    value["outputs"][2]["minStartPercent"] = json!(45);
    value["groups"][0]["id"] = json!("custom_fans");
    value["groups"][0]["tachOutput"] = json!("fan_b");
    value["overTempC"] = json!(150);
    value["groups"][0]["curve"] = json!([[-40, 0], [20, 60], [70, 25], [150, 65]]);
    value["groups"][1]["curve"] = json!([[-10, 100], [0, 20], [90, 70], [95, 99]]);

    assert_eq!(parse(&value), Err(ConfigError::OverTemp));
    let migrated = DeviceConfig::from_stored_json(&value.to_string()).unwrap();
    value["overTempC"] = json!(90);
    assert_eq!(parse(&value), Err(ConfigError::Curve));
    value["groups"][0]["curve"] = json!([[0, 40], [20, 60], [70, 25], [90, 35]]);
    value["groups"][1]["curve"] = json!([[0, 20], [90, 70]]);
    assert_eq!(migrated, parse(&value).unwrap());

    let saved = migrated.to_json().unwrap();
    assert_eq!(DeviceConfig::from_json(&saved).unwrap(), migrated);
    assert_eq!(DeviceConfig::from_stored_json(&saved).unwrap(), migrated);

    value["overTempC"] = json!(-40);
    assert_eq!(parse(&value), Err(ConfigError::OverTemp));
    let migrated_cold = DeviceConfig::from_stored_json(&value.to_string()).unwrap();
    value["overTempC"] = json!(0);
    assert_eq!(migrated_cold, parse(&value).unwrap());
}

#[test]
fn stored_legacy_curve_clips_without_losing_its_shape() {
    let check = |old: &[Node], expected: &[Node]| {
        let mut value = base();
        value["groups"][0]["curve"] = json!(old);
        let config = DeviceConfig::from_stored_json(&value.to_string()).unwrap();
        let clipped = &config.groups[0].curve;
        assert_eq!(clipped, expected);
        config.validate().unwrap();
        for step in 0..=360 {
            let temperature = step as f32 / 4.0;
            let before = curve::interpolate(old, temperature);
            let after = curve::interpolate(clipped, temperature);
            assert!(
                (before - after).abs() < 0.0001,
                "{temperature} °C: {before} != {after}"
            );
        }
    };
    let node = Node::new;
    let constant = |duty| [node(0.0, duty), node(90.0, duty)];
    check(&[node(-40.0, 85.0), node(-10.0, 15.0)], &constant(15.0));
    check(&[node(100.0, 35.0), node(150.0, 95.0)], &constant(35.0));
    check(&[node(-10.0, 50.0), node(0.0, 85.0)], &constant(85.0));
    check(&[node(90.0, 35.0), node(120.0, 95.0)], &constant(35.0));
    check(
        &[node(-10.0, 0.0), node(100.0, 55.0)],
        &[node(0.0, 5.0), node(90.0, 50.0)],
    );
    check(
        &[node(40.0, 50.0), node(100.0, 80.0)],
        &[node(40.0, 50.0), node(90.0, 75.0)],
    );
    check(
        &[node(-10.0, 20.0), node(10.0, 60.0)],
        &[node(0.0, 40.0), node(10.0, 60.0)],
    );

    let inside: Vec<_> = (1..=14).map(|i| node(i as f32 * 5.0, 50.0)).collect();
    let mut old = vec![node(-10.0, 50.0)];
    old.extend(&inside);
    old.push(node(100.0, 50.0));
    let mut expected = vec![node(0.0, 50.0)];
    expected.extend(inside);
    expected.push(node(90.0, 50.0));
    assert_eq!(expected.len(), curve::MAX_NODES);
    check(&old, &expected);
}

#[test]
fn stored_migration_rejects_invalid_legacy_values_before_normalizing() {
    let from_stored = |value: &Value| DeviceConfig::from_stored_json(&value.to_string());
    for threshold in [-40.1, 150.1] {
        let mut value = base();
        value["overTempC"] = json!(threshold);
        assert_eq!(from_stored(&value), Err(ConfigError::OverTemp));
    }
    for legacy_curve in [
        json!([[-41, 0], [30, 50]]),
        json!([[30, 50], [151, 100]]),
        json!([[-10, 0], [-20, 0], [30, 50]]),
        json!([[-10, 0], [-10, 0], [30, 50]]),
        json!([[-10, 101], [30, 50]]),
        json!([[-10, 50]]),
        json!((0..17).map(|i| [-40 + i, 50]).collect::<Vec<_>>()),
    ] {
        let mut value = base();
        value["groups"][0]["curve"] = legacy_curve;
        assert_eq!(from_stored(&value), Err(ConfigError::Curve));
    }

    let mut value = base();
    value["overTempC"] = json!(100);
    value["outputs"][0]["ppr"] = json!(0);
    assert_eq!(from_stored(&value), Err(ConfigError::Ppr));
    value["schemaVersion"] = json!(2);
    assert_eq!(from_stored(&value), Err(ConfigError::SchemaVersion));
    value["unknown"] = json!(true);
    assert_eq!(from_stored(&value), Err(ConfigError::Json));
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
        (ConfigError::FanEnGroup, "fan_en_group"),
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
