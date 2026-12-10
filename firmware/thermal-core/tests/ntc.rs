//! NTC 换算与故障边界（交接文档标称表）。

use thermal_core::ntc::{
    celsius_from_volts, read_temperature, volts_from_celsius, NtcFault, DEFAULT_OVER_TEMP_C,
    OPEN_VOLTS_RATIO, OPERATING_TEMP_MAX_C, OPERATING_TEMP_MIN_C, SHORT_VOLTS_MAX, SUPPLY_MV_MAX,
    SUPPLY_MV_MIN,
};

const VS: f32 = 3.300;

#[test]
fn constants_match_handover_document() {
    assert_eq!(OPERATING_TEMP_MIN_C, 0.0);
    assert_eq!(OPERATING_TEMP_MAX_C, 90.0);
    assert_eq!(DEFAULT_OVER_TEMP_C, OPERATING_TEMP_MAX_C);
    assert_eq!(SHORT_VOLTS_MAX, 0.05);
    assert_eq!(OPEN_VOLTS_RATIO, 0.67);
    assert_eq!(SUPPLY_MV_MIN, 2500);
    assert_eq!(SUPPLY_MV_MAX, 3600);
}

#[test]
fn nominal_table_vs_3_300_v() {
    // 交接文档表：90 °C 0.507 V、60 °C 0.982 V、25 °C 1.701 V、0 °C 2.050 V。
    let table = [
        (90.0f32, 0.507f32),
        (60.0, 0.982),
        (25.0, 1.701),
        (0.0, 2.050),
    ];
    for (celsius, volts) in table {
        let computed = volts_from_celsius(celsius, VS);
        assert!(
            (computed - volts).abs() < 0.002,
            "{celsius} °C 反算得 {computed} V，期望 {volts} V"
        );
        let back = celsius_from_volts(volts, VS).expect("标称电压应可换算");
        assert!(
            (back - celsius).abs() < 1.0,
            "{volts} V 换算得 {back} °C，期望 {celsius} °C"
        );
    }
}

#[test]
fn short_threshold_boundary() {
    assert_eq!(celsius_from_volts(0.0, VS), Err(NtcFault::Short));
    assert_eq!(celsius_from_volts(SHORT_VOLTS_MAX, VS), Err(NtcFault::Short));
    assert!(celsius_from_volts(0.05 + 0.001, VS).is_ok());
    assert_eq!(read_temperature(Some(0.0), VS).1, Some(NtcFault::Short));
}

#[test]
fn open_threshold_and_disconnected_probe() {
    let threshold = OPEN_VOLTS_RATIO * VS; // 2.211 V
    assert_eq!(celsius_from_volts(threshold, VS), Err(NtcFault::Open));
    assert_eq!(celsius_from_volts(2.245, VS), Err(NtcFault::Open));
    assert_eq!(celsius_from_volts(VS, VS), Err(NtcFault::Open));
    assert!(celsius_from_volts(threshold - 0.01, VS).is_ok());
    assert_eq!(read_temperature(Some(2.245), VS).1, Some(NtcFault::Open));
}

#[test]
fn adc_failure_and_invalid_supply() {
    assert_eq!(celsius_from_volts(f32::NAN, VS), Err(NtcFault::AdcError));
    assert_eq!(celsius_from_volts(f32::INFINITY, VS), Err(NtcFault::AdcError));
    assert_eq!(celsius_from_volts(1.701, f32::NAN), Err(NtcFault::AdcError));
    assert_eq!(celsius_from_volts(1.701, 0.0), Err(NtcFault::AdcError));
    assert_eq!(celsius_from_volts(1.701, -3.3), Err(NtcFault::AdcError));
    assert!(volts_from_celsius(f32::NAN, VS).is_nan());
    assert!(volts_from_celsius(25.0, 0.0).is_nan());
    assert!(volts_from_celsius(-273.15, VS).is_nan());
}

#[test]
fn read_temperature_priority() {
    assert_eq!(read_temperature(None, VS), (None, Some(NtcFault::AdcError)));
    assert_eq!(
        read_temperature(Some(f32::NAN), VS),
        (None, Some(NtcFault::AdcError))
    );
    assert_eq!(read_temperature(Some(0.0), VS), (None, Some(NtcFault::Short)));
    assert_eq!(read_temperature(Some(2.245), VS), (None, Some(NtcFault::Open)));

    let (temperature, fault) = read_temperature(Some(1.701), VS);
    assert!(fault.is_none());
    assert!((temperature.expect("正常读数应有温度") - 25.0).abs() < 1.0);
}

#[test]
fn out_of_range_temperature_is_returned_not_clamped() {
    // 超温：仍返回数值，由调用方按 over_temp_c 判定。
    let hot = volts_from_celsius(100.0, VS);
    let (temperature, fault) = read_temperature(Some(hot), VS);
    assert!(fault.is_none());
    assert!((temperature.expect("100 °C 应返回数值") - 100.0).abs() < 0.5);
    assert!(temperature.expect("") > DEFAULT_OVER_TEMP_C);

    // 低温端仍在断线门限以内的可测范围。
    let cold = volts_from_celsius(-20.0, VS);
    let (temperature, fault) = read_temperature(Some(cold), VS);
    assert!(fault.is_none());
    assert!((temperature.expect("−20 °C 应返回数值") + 20.0).abs() < 0.5);
}

#[test]
fn round_trip_across_measurable_range() {
    let mut celsius = -20.0f32;
    while celsius <= 150.0 {
        let volts = volts_from_celsius(celsius, VS);
        let (measured, fault) = read_temperature(Some(volts), VS);
        assert!(fault.is_none(), "{celsius} °C -> {volts} V 被判为故障");
        let measured = measured.expect("应有温度");
        assert!(
            (measured - celsius).abs() < 0.2,
            "{celsius} °C -> {volts} V -> {measured} °C"
        );
        celsius += 5.0;
    }
}

#[test]
fn other_supply_voltages_scale_correctly() {
    for supply_mv in [SUPPLY_MV_MIN, 3000, 3300, SUPPLY_MV_MAX] {
        let supply = supply_mv as f32 / 1000.0;
        for celsius in [
            -20.0,
            OPERATING_TEMP_MIN_C,
            25.0,
            60.0,
            OPERATING_TEMP_MAX_C,
        ] {
            let volts = volts_from_celsius(celsius, supply);
            let (measured, fault) = read_temperature(Some(volts), supply);
            assert!(fault.is_none(), "Vs={supply} {celsius} °C 被判为故障");
            let measured = measured.expect("应有温度");
            assert!(
                (measured - celsius).abs() < 0.2,
                "Vs={supply} {celsius} °C -> {volts} V -> {measured} °C"
            );
        }
    }
}
