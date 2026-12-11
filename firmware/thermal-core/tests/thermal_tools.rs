use serde_json::{Value, json};
use thermal_core::{
    DeviceConfig, Faults, OutputId, OutputMode, OutputStatus,
    channel::{ChannelPlan, ChannelRoute},
    config::replace_curves,
    control::group_command,
    fan_test::{FanMode, TemporaryFan, can_override},
    history::{History, SAMPLE_MS},
    protocol::{ControlOp, parse_control},
};

fn history_for(history: &History, output: OutputId) -> Value {
    serde_json::from_str(&history.snapshot(output).unwrap()).unwrap()
}

#[test]
fn history_aggregates_at_cadence_only_and_exports_null_for_missing_tach() {
    let mut history = History::default();
    let mut outputs = [
        OutputStatus {
            duty_percent: 20.0,
            rpm: Some(1200),
        },
        OutputStatus {
            duty_percent: 30.0,
            rpm: None,
        },
        OutputStatus {
            duty_percent: 40.0,
            rpm: Some(0),
        },
    ];
    history.tick(SAMPLE_MS - 1, Some(34.0), &outputs);
    assert_eq!(history_for(&history, OutputId::FanA)["bins"], json!([]));
    history.tick(1, Some(34.0), &outputs);
    // 保护/OTA/临时控制期间，控制器不提供有效的常规温度。
    for temperature in [None, Some(f32::NAN), Some(120.0)] {
        history.tick(SAMPLE_MS, temperature, &outputs);
    }
    outputs[0] = OutputStatus {
        duty_percent: 80.0,
        rpm: Some(1800),
    };
    history.tick(SAMPLE_MS, Some(32.0), &outputs);
    outputs[0].rpm = None;
    history.tick(SAMPLE_MS * 2, Some(35.0), &outputs);
    let fan_a = history_for(&history, OutputId::FanA);
    assert_eq!(
        fan_a["bins"][0],
        json!({ "lowerC": 30, "upperC": 35, "samples": 2,
        "averageDutyPercent": 50.0, "rpmSamples": 2, "averageRpm": 1500 })
    );
    assert_eq!(fan_a["bins"][1]["samples"], 1);
    assert!(fan_a["bins"][1]["averageRpm"].is_null());
    for id in [OutputId::FanB, OutputId::Pump] {
        let snapshot = history_for(&history, id);
        assert_eq!(snapshot["output"], id.as_str());
        assert_eq!(snapshot["bins"][0]["rpmSamples"], 0);
        assert!(snapshot["bins"][0]["averageRpm"].is_null());
    }
    history.reset();
    let reset = history_for(&history, OutputId::FanA);
    assert_ne!(reset["generation"], fan_a["generation"]);
    assert_eq!(reset["bins"], json!([]));
}

#[test]
fn history_long_run_uses_constant_ram_and_no_sample_list() {
    assert!(core::mem::size_of::<History>() <= 1024);
    let mut history = History::default();
    let status = std::array::from_fn(|_| OutputStatus {
        duty_percent: 25.0,
        rpm: Some(800),
    });
    for _ in 0..1_000_000 {
        history.tick(SAMPLE_MS, Some(24.0), &status);
    }
    let snapshot = history_for(&history, OutputId::Pump);
    assert_eq!(snapshot["bins"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["bins"][0]["samples"], 1_000_000);
    assert_eq!(snapshot["bins"][0]["rpmSamples"], 1_000_000);
    assert_eq!(snapshot["bins"][0]["averageRpm"], 800);
}

fn fan_status(fan: &TemporaryFan) -> Value {
    serde_json::to_value(fan).unwrap()
}

#[test]
fn self_test_uses_only_complete_windows_after_spinup_and_latches_peak() {
    let mut fan = TemporaryFan::default();
    assert!(fan.start(FanMode::SelfTest, OutputId::FanB));
    assert!(!fan.start(FanMode::FullSpeed, OutputId::FanA));
    let start = 12_345;
    assert_eq!(
        fan.tick(start, true, Some((1000, 9999))),
        Some(OutputId::FanB)
    );
    fan.tick(start + 3500, true, Some((1000, 9999))); // 2500–3500 ms 跨越起转期，丢弃
    assert!(fan_status(&fan)["maxRpm"].is_null());
    fan.tick(start + 4500, true, Some((1000, 1500)));
    fan.tick(start + 5500, true, Some((1000, 1200)));
    assert!(!fan.due(start + 9999));
    assert!(fan.due(start + 10_000));
    assert_eq!(fan.tick(start + 10_000, true, Some((1000, 1700))), None);
    assert_eq!(
        fan_status(&fan),
        json!({ "state": "completed", "mode": "self_test", "output": "fan_b",
        "remainingSeconds": 0, "maxRpm": 1700 })
    );
}

#[test]
fn fan_timeout_stop_and_protection_end_the_override_without_a_false_reading() {
    let mut fan = TemporaryFan::default();
    fan.start(FanMode::SelfTest, OutputId::FanA);
    fan.tick(1000, true, None);
    assert_eq!(fan.tick(11_002, true, Some((1000, 2000))), None); // 超时才读完的窗口不合格
    assert!(fan_status(&fan)["maxRpm"].is_null());
    assert_eq!(fan_status(&fan)["state"], "completed");

    fan.start(FanMode::FullSpeed, OutputId::FanA);
    assert_eq!(fan.tick(2000, true, None), Some(OutputId::FanA));
    assert_eq!(fan.tick(31_999, true, None), Some(OutputId::FanA));
    assert_eq!(fan_status(&fan)["remainingSeconds"], 1);
    assert_eq!(fan.tick(32_000, true, None), None);
    fan.start(FanMode::SelfTest, OutputId::FanA);
    fan.tick(2000, true, None);
    // 进入硬件保护时，不能把故障全速当成暂控结果。
    assert_eq!(fan.tick(6000, false, Some((1000, 2000))), None);
    assert_eq!(fan_status(&fan)["state"], "stopped");
    assert!(fan_status(&fan)["maxRpm"].is_null());

    fan.start(FanMode::FullSpeed, OutputId::FanB);
    fan.tick(7000, true, None);
    fan.stop(); // GATT 断连与用户停止使用同一路径
    assert_eq!(fan.tick(7001, true, None), None);
    assert_eq!(fan_status(&fan)["state"], "stopped");
}

#[test]
fn three_wire_is_fan_fg_and_shared_en_chopping_not_individual_pwm() {
    let mut config = DeviceConfig::defaults();
    config.outputs[1].mode = OutputMode::ThreeWire;
    assert!(config.validate().is_ok());
    assert!(FanMode::SelfTest.supports(OutputId::FanB, OutputMode::ThreeWire));
    assert!(FanMode::SelfTest.supports(OutputId::FanB, OutputMode::FourWire));
    assert!(!FanMode::SelfTest.supports(OutputId::FanB, OutputMode::TwoWire));
    assert!(!FanMode::SelfTest.supports(OutputId::FanB, OutputMode::IndependentPwm));
    assert!(!FanMode::FullSpeed.supports(OutputId::FanB, OutputMode::ThreeWire));
    assert!(!FanMode::FullSpeed.supports(OutputId::Pump, OutputMode::FourWire));
    assert!(can_override(
        &config,
        FanMode::SelfTest,
        OutputId::FanB,
        false
    ));
    assert!(can_override(
        &config,
        FanMode::FullSpeed,
        OutputId::FanA,
        true
    ));
    assert!(!can_override(
        &config,
        FanMode::FullSpeed,
        OutputId::FanA,
        false
    ));
    config.outputs[0].mode = OutputMode::ThreeWire;
    let command = group_command(
        &config,
        config.group_of(OutputId::FanA).unwrap(),
        Some(50.0),
        Faults::default(),
    );
    assert!(command.power);
    // 3 线没有独立的第 4 脚 PWM 通道；曲线占空比就是共用 EN 的斩波占空比。
    assert!(!command.pwm_active);
    assert!(command.duty_percent > 0.0);

    // 通道挂载：两只风扇都是 3 线（同组），只有 fan_a 占用共用 FAN_EN（GPIO6），
    // fan_b 的通道保留在原控制脚并恒释放。
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(
        plan.routes(),
        [
            ChannelRoute::FanEn,
            ChannelRoute::ReleasedControlPin,
            ChannelRoute::ControlPin
        ]
    );
    assert!(plan.fan_en_chopped());

    // 泵没有 three_wire：只有第 2 脚供电，无法接 FG。
    config.outputs[2].mode = OutputMode::ThreeWire;
    assert!(config.validate().is_err());
}

#[test]
fn patch_changes_only_selected_curve_and_preserves_persisted_settings() {
    let mut original = DeviceConfig::defaults();
    original.device_name = "我的设备".into();
    original.ntc_supply_mv = 3270;
    original.over_temp_c = 80.5;
    original.outputs[0].frequency_hz = 22_000;
    original.outputs[1].frequency_hz = 22_000;
    original.outputs[0].ppr = 4;
    original.outputs[0].mode = OutputMode::IndependentPwm;
    assert_eq!(
        DeviceConfig::from_stored_json(&original.to_json().unwrap()).unwrap(),
        original
    );
    let patch = json!({"schemaVersion":1,"op":"curves.replace","groups":[{
        "id":original.groups[0].id, "outputs":["fan_b","fan_a"], "curve":[[25.01, 15],[40.9, 70]]
    }]})
    .to_string();
    let mut applied = replace_curves(&original, &patch).unwrap();
    assert_ne!(applied.groups[0].curve, original.groups[0].curve);
    applied.groups[0]
        .curve
        .clone_from(&original.groups[0].curve);
    assert_eq!(applied, original);
}

#[test]
fn patch_rejects_noncurve_fields_mismatched_members_and_bad_nodes_atomically() {
    let config = DeviceConfig::defaults();
    let valid_group =
        json!({"id":config.groups[0].id,"outputs":["fan_a","fan_b"],"curve":[[25,10],[35,70]]});
    for (key, value) in [
        ("id", json!("phantom")),
        ("outputs", json!(["fan_a", "pump"])),
        ("outputs", json!(["fan_a", "fan_a"])),
        ("curve", json!([[25, 0], [24, 70]])),
        ("curve", json!([[25, 0], [25.00000001, 70]])),
        ("curve", json!([[25, 0], [90.00000001, 70]])),
        ("curve", json!([[25, 0], [30, 100.00000001]])),
        ("curve", json!([[25, 0], [30, null]])),
        ("frequencyHz", json!(1234)),
        ("overTempC", json!(70)),
    ] {
        let mut invalid = valid_group.clone();
        invalid[key] = value;
        let json = json!({"schemaVersion":1,"op":"curves.replace","groups":[invalid]}).to_string();
        assert!(
            replace_curves(&config, &json).is_err(),
            "被接受的无效事务：{json}"
        );
    }
    for groups in [json!([]), json!([valid_group, valid_group])] {
        let json = json!({"schemaVersion":1,"op":"curves.replace","groups":groups}).to_string();
        assert!(replace_curves(&config, &json).is_err());
    }
}

#[test]
fn control_fan_commands_are_strict_and_cannot_target_pump() {
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"fan.selfTest","output":"fan_a"}"#),
        Ok(ControlOp::FanStart(FanMode::SelfTest, OutputId::FanA))
    );
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"fan.fullSpeed","output":"fan_b"}"#),
        Ok(ControlOp::FanStart(FanMode::FullSpeed, OutputId::FanB))
    );
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"fan.stop"}"#),
        Ok(ControlOp::FanStop)
    );
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"wifi.setEnabled","enabled":false}"#),
        Ok(ControlOp::WifiSetEnabled(false))
    );
    for invalid in [
        r#"{"schemaVersion":1,"op":"fan.fullSpeed","output":"pump"}"#,
        r#"{"schemaVersion":1,"op":"fan.fullSpeed","output":"fan_a","duration":60}"#,
        r#"{"schemaVersion":1,"op":"fan.fullSpeed","output":"fan_a","output":"fan_b"}"#,
        r#"{"schemaVersion":1,"op":"fan.stop","output":null}"#,
        r#"{"schemaVersion":1,"op":"fan.selfTest"}"#,
        r#"{"schemaVersion":1,"op":"wifi.setEnabled","enabled":true,"enabled":false}"#,
    ] {
        assert!(
            parse_control(invalid).is_err(),
            "被接受的无效命令：{invalid}"
        );
    }
}

#[test]
fn maintenance_interlock_rejects_every_concurrent_operation() {
    use thermal_core::control::OperationInterlock;
    assert!(OperationInterlock::default().idle());
    for i in 1..8 {
        assert!(
            !OperationInterlock {
                ota: i & 1 != 0,
                temporary_fan: i & 2 != 0,
                config_pending: i & 4 != 0,
            }
            .idle()
        );
    }
}
