//! 温控策略：故障标志、组输出命令、最小启动占空比、转速换算。

use thermal_core::config::{DeviceConfig, OutputMode};
use thermal_core::control::{
    apply_min_start, group_command, output_command, rpm_from_count, Faults, OutputCommand,
};
use thermal_core::curve::Node;

fn no_faults() -> Faults {
    Faults::default()
}

fn fan_faults(faults: Faults) -> Faults {
    faults
}

fn command_for(group_id: &str, temperature: Option<f32>, faults: Faults) -> OutputCommand {
    let config = DeviceConfig::defaults();
    let group = config.group(group_id).expect("默认配置存在该组");
    group_command(&config, group, temperature, faults)
}

#[test]
fn faults_codes_and_flags() {
    let none = Faults::default();
    assert!(!none.any());
    assert!(!none.forces_fan_full_speed());
    assert!(none.codes().is_empty());

    let all = Faults {
        ntc_short: true,
        ntc_open: true,
        adc_error: true,
        over_temperature: true,
    };
    assert!(all.any());
    assert!(all.forces_fan_full_speed());
    let codes = all.codes();
    assert_eq!(codes.len(), 4);
    assert_eq!(codes[0], "ntc_short");
    assert_eq!(codes[1], "ntc_open");
    assert_eq!(codes[2], "adc_error");
    assert_eq!(codes[3], "over_temperature");

    let single = Faults {
        adc_error: true,
        ..Faults::default()
    };
    assert!(single.any());
    assert_eq!(single.codes().as_slice(), &["adc_error"]);
}

#[test]
fn fan_group_follows_curve_with_min_start() {
    // 曲线 [[25,0],[35,25],[60,100]]，minStart 25
    let stopped = command_for("fan_group", Some(25.0), no_faults());
    assert_eq!(stopped.duty_percent, 0.0);
    assert!(!stopped.power);
    assert!(stopped.pwm_active);

    let below_min = command_for("fan_group", Some(30.0), no_faults());
    assert_eq!(below_min.duty_percent, 25.0);
    assert!(below_min.power);

    let mid = command_for("fan_group", Some(47.5), no_faults());
    assert_eq!(mid.duty_percent, 62.5);

    let full = command_for("fan_group", Some(90.0), no_faults());
    assert_eq!(full.duty_percent, 100.0);
}

#[test]
fn pump_group_uses_its_own_curve_and_min_start() {
    // 曲线 [[25,0],[35,30],[60,100]]，minStart 30
    let stopped = command_for("pump_group", Some(25.0), no_faults());
    assert_eq!(stopped.duty_percent, 0.0);
    assert!(!stopped.power);

    let started = command_for("pump_group", Some(30.0), no_faults());
    assert_eq!(started.duty_percent, 30.0);
    assert!(started.power);
    assert!(started.pwm_active);

    let full = command_for("pump_group", Some(60.0), no_faults());
    assert_eq!(full.duty_percent, 100.0);
}

#[test]
fn faults_force_fan_full_speed() {
    let cases = [
        Faults {
            ntc_short: true,
            ..Faults::default()
        },
        Faults {
            ntc_open: true,
            ..Faults::default()
        },
        Faults {
            adc_error: true,
            ..Faults::default()
        },
        Faults {
            over_temperature: true,
            ..Faults::default()
        },
    ];
    for faults in cases {
        // 温度仍可用时也必须全速
        let command = command_for("fan_group", Some(20.0), fan_faults(faults));
        assert_eq!(command.duty_percent, 100.0, "{faults:?}");
        assert!(command.power);
        assert!(command.pwm_active);

        // 温度不可用时同样全速
        let command = command_for("fan_group", None, fan_faults(faults));
        assert_eq!(command.duty_percent, 100.0);
        assert!(command.power);
    }
}

#[test]
fn unavailable_temperature_uses_safe_defaults() {
    let fan = command_for("fan_group", None, no_faults());
    assert_eq!(fan.duty_percent, 100.0);
    assert!(fan.power);

    let pump = command_for("pump_group", None, no_faults());
    assert_eq!(pump.duty_percent, 0.0);
    assert!(!pump.power);

    // NaN 视同不可用
    let fan = command_for("fan_group", Some(f32::NAN), no_faults());
    assert_eq!(fan.duty_percent, 100.0);
    let pump = command_for("pump_group", Some(f32::NAN), no_faults());
    assert_eq!(pump.duty_percent, 0.0);
}

#[test]
fn pump_is_never_forced_to_full_speed_by_sensor_faults() {
    // 探头故障时按曲线（温度不可用 → 关闭），保留水泵自身保护
    let pump = command_for(
        "pump_group",
        None,
        Faults {
            ntc_open: true,
            ..Faults::default()
        },
    );
    assert_eq!(pump.duty_percent, 0.0);
    assert!(!pump.power);

    // 超温但温度可读：水泵按曲线走到 100%
    let pump = command_for(
        "pump_group",
        Some(95.0),
        Faults {
            over_temperature: true,
            ..Faults::default()
        },
    );
    assert_eq!(pump.duty_percent, 100.0);
    assert!(pump.power);
}

#[test]
fn two_wire_group_chops_each_en() {
    let mut config = DeviceConfig::defaults();
    for output in &mut config.outputs {
        output.mode = OutputMode::TwoWire;
        output.frequency_hz = 250;
    }
    assert!(config.validate().is_ok());

    let group = config.group("fan_group").expect("组存在");
    let stopped = group_command(&config, group, Some(25.0), no_faults());
    // 2 线没有独立的第 4 脚 PWM 通道：调速只能由各自 EN 斩波承担。
    assert!(!stopped.pwm_active);
    assert_eq!(stopped.duty_percent, 0.0);
    assert!(!stopped.power);

    // 曲线 40 °C → 40%，即各自 EN 的斩波占空比（0 = 断电，与 4 线同样是"断电"）。
    let running = group_command(&config, group, Some(40.0), no_faults());
    assert!(!running.pwm_active);
    assert_eq!(running.duty_percent, 40.0);
    assert!(running.power);

    // minStartPercent 在 2/3 线同样生效（低占空比可能无法起转）。
    let below_min = group_command(&config, group, Some(30.0), no_faults());
    assert_eq!(below_min.duty_percent, 25.0);
    assert!(below_min.power);

    let full = group_command(&config, group, Some(90.0), no_faults());
    assert_eq!(full.duty_percent, 100.0);

    // 组内混合模式：只要有非 two_wire 输出走第 4 脚控制脚，就仍标记为独立 PWM。
    let mut config = DeviceConfig::defaults();
    config
        .outputs
        .iter_mut()
        .find(|output| output.id == thermal_core::config::OutputId::FanB)
        .expect("fan_b 存在")
        .mode = OutputMode::TwoWire;
    let group = config.group("fan_group").expect("组存在");
    let command = group_command(&config, group, Some(40.0), no_faults());
    assert!(command.pwm_active);
}

#[test]
fn output_command_matches_group_command() {
    let config = DeviceConfig::defaults();
    let group = config.group("fan_group").expect("组存在");
    for temperature in [None, Some(20.0), Some(30.0), Some(90.0), Some(f32::NAN)] {
        assert_eq!(
            output_command(&config, group, temperature, no_faults()),
            group_command(&config, group, temperature, no_faults())
        );
    }
}

#[test]
fn apply_min_start_rules() {
    assert_eq!(apply_min_start(0.0, 25), 0.0);
    assert_eq!(apply_min_start(0.0, 0), 0.0);
    assert_eq!(apply_min_start(-5.0, 25), 0.0);
    assert_eq!(apply_min_start(f32::NAN, 25), 0.0);
    assert_eq!(apply_min_start(10.0, 25), 25.0);
    assert_eq!(apply_min_start(25.0, 25), 25.0);
    assert_eq!(apply_min_start(30.0, 25), 30.0);
    assert_eq!(apply_min_start(100.0, 30), 100.0);
    assert_eq!(apply_min_start(150.0, 30), 100.0);
    assert_eq!(apply_min_start(0.5, 0), 0.5);
    assert_eq!(apply_min_start(50.0, 255), 100.0);
}

#[test]
fn rpm_from_count_rules() {
    assert_eq!(rpm_from_count(1000, 1000, 2), Some(30_000));
    assert_eq!(rpm_from_count(100, 500, 4), Some(3_000));
    assert_eq!(rpm_from_count(1, 1000, 1), Some(60));
    assert_eq!(rpm_from_count(0, 1000, 2), Some(0));
    assert_eq!(rpm_from_count(0, 0, 0), None);
    assert_eq!(rpm_from_count(10, 1000, 0), None);
    assert_eq!(rpm_from_count(10, 0, 1), None);
    assert_eq!(rpm_from_count(1000, 2000, 2), Some(15_000));
    // 极端计数饱和而不 panic
    assert_eq!(rpm_from_count(u32::MAX, 1, 1), Some(u32::MAX));
}

#[test]
fn abnormal_fan_tach_cannot_become_a_live_or_peak_reading() {
    use thermal_core::{OutputId, control::measured_rpm};
    for id in [OutputId::FanA, OutputId::FanB] {
        assert_eq!(rpm_from_count(27_000, 1000, 2), Some(810_000));
        assert_eq!(measured_rpm(id, 27_000, 1000, 2), None);
        assert_eq!(measured_rpm(id, 0, 1000, 2), None);
        assert_eq!(measured_rpm(id, 100, 1000, 2), Some(3000));
        assert_eq!(measured_rpm(id, 3333, 1000, 2), Some(99_990));
        assert_eq!(measured_rpm(id, 3334, 1000, 2), None);
    }
}

#[test]
fn min_start_uses_curve_nodes() {
    let config = DeviceConfig::defaults();
    let group = config.group("fan_group").expect("组存在");
    // 直接构造一组带最小启动门限的曲线
    let mut custom = group.clone();
    custom.curve = vec![Node::new(0.0, 0.0), Node::new(10.0, 5.0)];
    let command = group_command(&config, &custom, Some(5.0), no_faults());
    assert_eq!(command.duty_percent, 25.0);
}
