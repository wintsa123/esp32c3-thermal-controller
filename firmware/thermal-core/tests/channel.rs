//! LEDC 通道挂载计划：2/3 线走 EN 斩波、4 线走第 4 脚控制脚、每只风扇独立斩波。

use thermal_core::channel::{ChannelPlan, ChannelRoute};
use thermal_core::config::{DeviceConfig, OutputId, OutputMode};

fn with_modes(fan_a: OutputMode, fan_b: OutputMode, pump: OutputMode) -> DeviceConfig {
    let mut config = DeviceConfig::defaults();
    for output in &mut config.outputs {
        if fan_a.chopped() || fan_b.chopped() {
            output.frequency_hz = 250;
        }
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
fn fan_a_uses_its_own_switch() {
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
fn fan_b_uses_its_own_switch() {
    // fan_a 四线、fan_b 三线：按固定顺序，fan_b 单独使用 GPIO7。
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

    // 两只都是 3 线：fan_a 用 GPIO6，fan_b 用 GPIO7。
    let config = with_modes(OutputMode::ThreeWire, OutputMode::ThreeWire, OutputMode::FourWire);
    assert!(config.validate().is_ok());
    let plan = ChannelPlan::for_config(&config);
    assert_eq!(
        plan.routes(),
        [
            ChannelRoute::FanEn,
            ChannelRoute::FanEn,
            ChannelRoute::ControlPin
        ]
    );
    assert!(plan.fan_en_chopped());
    assert!(plan.chopped(1), "B 口使用自己的 EN");
    assert!(!ChannelRoute::FanEn.release_semantics());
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
fn split_power_channels_follow_different_curves_and_stop_separately() {
    use thermal_core::{Node, Faults, control::group_command};
    let mut cfg = with_modes(OutputMode::TwoWire, OutputMode::TwoWire, OutputMode::FourWire);
    let mut b = cfg.groups[0].clone();
    cfg.groups[0].outputs = vec![OutputId::FanA];
    cfg.groups[0].tach_output = None;
    b.id = "fan_b_only".into();
    b.outputs = vec![OutputId::FanB];
    b.tach_output = None;
    cfg.groups.push(b);
    cfg.outputs[0].frequency_hz = 250;
    cfg.outputs[1].frequency_hz = 400;
    assert_eq!(ChannelPlan::for_config(&cfg).routes(),[ChannelRoute::FanEn,ChannelRoute::FanEn,ChannelRoute::ControlPin]);
    for levels in [[30.,80.],[100.,0.],[0.,60.],[0.,0.]] {
        for (i,duty) in levels.into_iter().enumerate() {
            cfg.groups[i*2].curve = vec![Node::new(25.,0.),Node::new(40.,duty),Node::new(75.,100.)];
        }
        cfg.validate().unwrap();
        let cmd=[OutputId::FanA,OutputId::FanB].map(|id| group_command(&cfg,cfg.group_of(id).unwrap(),Some(40.),Faults::default()));
        assert_eq!(cmd.map(|v|v.duty_percent),levels);
        assert_eq!(cmd.map(|v|v.power),levels.map(|v|v>0.));
        println!("Rev M 2-wire: {levels:?} enabled={:?}",cmd.map(|v|v.power));
    }
}
