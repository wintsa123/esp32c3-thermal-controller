//! 首启确认/回滚策略与最小自检项。

use thermal_core::boot::{decide, BootAction, OtaImageState, SelfCheck};

const ALL_STATES: [OtaImageState; 6] = [
    OtaImageState::New,
    OtaImageState::PendingVerify,
    OtaImageState::Valid,
    OtaImageState::Invalid,
    OtaImageState::Undefined,
    OtaImageState::Aborted,
];

#[test]
fn decide_covers_all_six_states_times_two() {
    let mut seen = Vec::new();
    for state in ALL_STATES {
        for self_check_ok in [true, false] {
            seen.push((state, self_check_ok, decide(state, self_check_ok)));
        }
    }
    assert_eq!(seen.len(), 12);
    assert_eq!(
        seen,
        vec![
            (OtaImageState::New, true, BootAction::Confirm),
            (OtaImageState::New, false, BootAction::Rollback),
            (OtaImageState::PendingVerify, true, BootAction::Confirm),
            (OtaImageState::PendingVerify, false, BootAction::Rollback),
            (OtaImageState::Valid, true, BootAction::None),
            (OtaImageState::Valid, false, BootAction::None),
            (OtaImageState::Invalid, true, BootAction::None),
            (OtaImageState::Invalid, false, BootAction::None),
            (OtaImageState::Undefined, true, BootAction::None),
            (OtaImageState::Undefined, false, BootAction::None),
            (OtaImageState::Aborted, true, BootAction::None),
            (OtaImageState::Aborted, false, BootAction::None),
        ]
    );
}

#[test]
fn pending_states_are_the_only_ones_acted_on() {
    for state in ALL_STATES {
        for self_check_ok in [true, false] {
            let action = decide(state, self_check_ok);
            match state {
                OtaImageState::New | OtaImageState::PendingVerify => {
                    assert_ne!(action, BootAction::None, "{state:?} 必须产生动作");
                    assert_eq!(
                        action,
                        if self_check_ok {
                            BootAction::Confirm
                        } else {
                            BootAction::Rollback
                        }
                    );
                }
                _ => assert_eq!(action, BootAction::None, "{state:?} 不应产生动作"),
            }
        }
    }
}

#[test]
fn confirmed_or_already_rolled_back_images_are_left_alone() {
    // 已确认镜像不得再确认
    assert_eq!(decide(OtaImageState::Valid, true), BootAction::None);
    assert_eq!(decide(OtaImageState::Valid, false), BootAction::None);
    // 已回滚/无效/无记录不得再触发回滚（否则会重启循环）
    for state in [
        OtaImageState::Invalid,
        OtaImageState::Undefined,
        OtaImageState::Aborted,
    ] {
        assert_eq!(decide(state, false), BootAction::None);
        assert_eq!(decide(state, true), BootAction::None);
    }
}

#[test]
fn self_check_all_true_passes() {
    let check = SelfCheck {
        clock_ok: true,
        power_rails_default_off: true,
        pwm_ready: true,
        adc_ready: true,
        config_loaded: true,
    };
    assert!(check.is_ok());
    assert!(check.failed_steps().is_empty());
    assert_eq!(check.failed_steps().len(), 0);
}

#[test]
fn self_check_default_fails_every_step() {
    let check = SelfCheck::default();
    assert!(!check.is_ok());
    assert_eq!(
        check.failed_steps().as_slice(),
        &[
            "clock_ok",
            "power_rails_default_off",
            "pwm_ready",
            "adc_ready",
            "config_loaded"
        ]
    );
}

#[test]
fn self_check_reports_each_failed_step() {
    let all_true = SelfCheck {
        clock_ok: true,
        power_rails_default_off: true,
        pwm_ready: true,
        adc_ready: true,
        config_loaded: true,
    };
    let cases: [(&str, SelfCheck); 5] = [
        (
            "clock_ok",
            SelfCheck {
                clock_ok: false,
                ..all_true
            },
        ),
        (
            "power_rails_default_off",
            SelfCheck {
                power_rails_default_off: false,
                ..all_true
            },
        ),
        (
            "pwm_ready",
            SelfCheck {
                pwm_ready: false,
                ..all_true
            },
        ),
        (
            "adc_ready",
            SelfCheck {
                adc_ready: false,
                ..all_true
            },
        ),
        (
            "config_loaded",
            SelfCheck {
                config_loaded: false,
                ..all_true
            },
        ),
    ];
    for (name, check) in cases {
        assert!(!check.is_ok(), "{name} 为假时不应通过");
        assert_eq!(check.failed_steps().as_slice(), &[name]);
    }
}

#[test]
fn failed_steps_order_is_stable_regardless_of_which_fields_failed() {
    // 只失败 adc_ready 与 clock_ok：输出必须是字段声明顺序，而不是设置顺序
    let check = SelfCheck {
        clock_ok: false,
        power_rails_default_off: true,
        pwm_ready: true,
        adc_ready: false,
        config_loaded: true,
    };
    assert!(!check.is_ok());
    assert_eq!(check.failed_steps().as_slice(), &["clock_ok", "adc_ready"]);

    let check = SelfCheck {
        clock_ok: false,
        power_rails_default_off: false,
        pwm_ready: false,
        adc_ready: true,
        config_loaded: false,
    };
    assert_eq!(
        check.failed_steps().as_slice(),
        &["clock_ok", "power_rails_default_off", "pwm_ready", "config_loaded"]
    );

    let check = SelfCheck {
        clock_ok: true,
        power_rails_default_off: false,
        pwm_ready: true,
        adc_ready: true,
        config_loaded: false,
    };
    assert_eq!(
        check.failed_steps().as_slice(),
        &["power_rails_default_off", "config_loaded"]
    );
}

#[test]
fn self_check_drives_decide() {
    let good = SelfCheck {
        clock_ok: true,
        power_rails_default_off: true,
        pwm_ready: true,
        adc_ready: true,
        config_loaded: true,
    };
    let bad = SelfCheck {
        adc_ready: false,
        ..good
    };
    for state in [OtaImageState::New, OtaImageState::PendingVerify] {
        assert_eq!(decide(state, good.is_ok()), BootAction::Confirm);
        assert_eq!(decide(state, bad.is_ok()), BootAction::Rollback);
        // 失败项可读，便于控制器打日志
        assert_eq!(bad.failed_steps().as_slice(), &["adc_ready"]);
    }
}

#[test]
fn re_exported_from_crate_root() {
    // 便于控制器 `use thermal_core::{BootAction, OtaImageState, SelfCheck};`
    let action: thermal_core::BootAction =
        thermal_core::boot::decide(thermal_core::OtaImageState::New, true);
    assert_eq!(action, thermal_core::BootAction::Confirm);
    let check: thermal_core::SelfCheck = thermal_core::SelfCheck::default();
    assert!(!check.is_ok());
    assert_eq!(
        thermal_core::OtaImageState::PendingVerify,
        OtaImageState::PendingVerify
    );
    assert_eq!(
        thermal_core::boot::decide(thermal_core::OtaImageState::Valid, false),
        BootAction::None
    );
}
