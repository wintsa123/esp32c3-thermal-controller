//! LEDC 通道挂载计划：2/3 线走 EN 斩波、4 线走第 4 脚控制脚、共用 FAN_EN 只能一个档位。

use thermal_core::channel::{fan_en_duty_percent, ChannelPlan, ChannelRoute};
use thermal_core::config::{DeviceConfig, OutputId, OutputMode};

fn with_modes(fan_a: OutputMode, fan_b: OutputMode, pump: OutputMode) -> DeviceConfig {
    let mut config = DeviceConfig::defaults();
    for output in &mut config.outputs {
        output.mode = match output.id {
            OutputId::FanA => fan_a,
            OutputId::FanB => fan_b,
            OutputId::Pump => pump,
        };
    }
    config
}

#[test]
fn four_wire_config_keeps_control_pins_and_no_chopped_en() {
    let plan = ChannelPlan::for_config(&DeviceConfig::defaults());
    assert_eq!(plan.routes(), [ChannelRoute::ControlPin; 3]);
    assert!(!plan.fan_en_chopped());
    assert!(!plan.pump_en_chopped());
    assert!(!plan.chopped(0) && !plan.chopped(1) && !plan.chopped(2));
    assert!(ChannelRoute::ControlPin.release_semantics());
    assert!(!ChannelRoute::ControlPin.chopped());
}

#[test]
fn independent_pwm_also_keeps_control_pins() {
    let config = with_modes(
        OutputMode::IndependentPwm,
        OutputMode::FourWire,
        OutputMode::IndependentPwm,
    );
    assert!(config.validate().is_ok());
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(plan.routes(), [ChannelRoute::ControlPin; 3]);
    assert!(!plan.fan_en_chopped() && !plan.pump_en_chopped());
}

#[test]
fn first_chopped_fan_drives_fan_en() {
    // fan_a 两线、fan_b 四线：fan_a 占 GPIO6，fan_b 仍走 GPIO18。
    let config = with_modes(OutputMode::TwoWire, OutputMode::FourWire, OutputMode::FourWire);
    assert!(config.validate().is_ok());
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(
        plan.routes(),
        [
            ChannelRoute::FanEn,
            ChannelRoute::ControlPin,
            ChannelRoute::ControlPin
        ]
    );
    assert!(plan.fan_en_chopped());
    assert!(!plan.pump_en_chopped());
    assert!(plan.chopped(0) && !plan.chopped(1) && !plan.chopped(2));
    assert!(!ChannelRoute::FanEn.release_semantics());
}

#[test]
fn later_chopped_fan_does_not_take_fan_en_again() {
    // fan_a 四线、fan_b 三线：按固定顺序，fan_b 是第一个 2/3 线风扇 → 占 GPIO6。
    let config = with_modes(OutputMode::FourWire, OutputMode::ThreeWire, OutputMode::FourWire);
    assert!(config.validate().is_ok());
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(
        plan.routes(),
        [
            ChannelRoute::ControlPin,
            ChannelRoute::FanEn,
            ChannelRoute::ControlPin
        ]
    );
    assert!(plan.fan_en_chopped());

    // 两只都是 3 线：只有 fan_a 占用 GPIO6，fan_b 保留在原控制脚并恒释放。
    let config = with_modes(OutputMode::ThreeWire, OutputMode::ThreeWire, OutputMode::FourWire);
    assert!(config.validate().is_ok());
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
    assert!(plan.chopped(1), "不占用 EN 也仍是 2/3 线斩波调速");
    assert!(ChannelRoute::ReleasedControlPin.release_semantics());
}

#[test]
fn pump_chopping_uses_its_own_en() {
    // 泵两线、风扇四线：泵占 GPIO5，风扇仍走第 4 脚。
    let config = with_modes(
        OutputMode::FourWire,
        OutputMode::FourWire,
        OutputMode::TwoWire,
    );
    assert!(config.validate().is_ok());
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(
        plan.routes(),
        [
            ChannelRoute::ControlPin,
            ChannelRoute::ControlPin,
            ChannelRoute::PumpEn
        ]
    );
    assert!(plan.pump_en_chopped());
    assert!(!plan.fan_en_chopped());
}

#[test]
fn plan_changes_when_mode_changes() {
    let four_wire = ChannelPlan::for_config(&DeviceConfig::defaults());
    let two_wire = ChannelPlan::for_config(&with_modes(
        OutputMode::TwoWire,
        OutputMode::TwoWire,
        OutputMode::FourWire,
    ));
    assert_ne!(four_wire, two_wire, "mode 改变必须能被 apply_config 检出");
}

#[test]
fn route_lookup_is_bounds_checked() {
    let plan = ChannelPlan::all_control_pins();
    assert_eq!(plan.route(2), Some(ChannelRoute::ControlPin));
    assert_eq!(plan.route(3), None);
    assert!(!plan.chopped(3));
}

#[test]
fn shared_fan_en_takes_the_highest_requirement() {
    // 两只 2/3 线：取最大值，0 = 断电。
    assert_eq!(
        fan_en_duty_percent([true, true], [25.0, 60.0], true),
        60.0
    );
    assert_eq!(fan_en_duty_percent([true, true], [0.0, 0.0], false), 0.0);
    // 一只 4 线且已上电：供电必须满档（斩波会把它的 12 V 一起切掉）。
    assert_eq!(
        fan_en_duty_percent([true, false], [30.0, 90.0], true),
        100.0
    );
    // 4 线那路没上电时不抬高。
    assert_eq!(fan_en_duty_percent([true, false], [30.0, 90.0], false), 30.0);
    // 非有限值按断电处理；结果钳位到 0..=100。
    assert_eq!(fan_en_duty_percent([true, true], [f32::NAN, 40.0], true), 40.0);
    assert_eq!(fan_en_duty_percent([true, true], [f32::NAN, f32::NAN], true), 0.0);
    assert_eq!(fan_en_duty_percent([true, true], [-5.0, 150.0], true), 100.0);
    assert_eq!(fan_en_duty_percent([true, true], [-5.0, -1.0], true), 0.0);
}
