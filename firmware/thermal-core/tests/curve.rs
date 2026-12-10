//! 曲线插值与校验边界。

use thermal_core::config::ConfigError;
use thermal_core::curve::{self, Node};

fn fan_curve() -> Vec<Node> {
    vec![
        Node::new(25.0, 0.0),
        Node::new(35.0, 25.0),
        Node::new(60.0, 100.0),
    ]
}

#[test]
fn interpolation_at_nodes_and_between() {
    let curve_nodes = fan_curve();
    assert_eq!(curve::interpolate(&curve_nodes, 25.0), 0.0);
    assert_eq!(curve::interpolate(&curve_nodes, 35.0), 25.0);
    assert_eq!(curve::interpolate(&curve_nodes, 60.0), 100.0);
    assert_eq!(curve::interpolate(&curve_nodes, 30.0), 12.5);
    assert_eq!(curve::interpolate(&curve_nodes, 47.5), 62.5);
    assert_eq!(curve::interpolate(&curve_nodes, 59.999), 99.997);
}

#[test]
fn interpolation_clamps_outside_the_curve() {
    let curve_nodes = fan_curve();
    assert_eq!(curve::interpolate(&curve_nodes, -40.0), 0.0);
    assert_eq!(curve::interpolate(&curve_nodes, 25.0 - 0.001), 0.0);
    assert_eq!(curve::interpolate(&curve_nodes, 60.001), 100.0);
    assert_eq!(curve::interpolate(&curve_nodes, 150.0), 100.0);
}

#[test]
fn interpolation_never_panics_on_dirty_input() {
    assert_eq!(curve::interpolate(&[], 30.0), 0.0);
    assert_eq!(curve::interpolate(&[Node::new(25.0, 40.0)], 30.0), 40.0);
    assert_eq!(curve::interpolate(&fan_curve(), f32::NAN), 0.0);

    let descending = [Node::new(60.0, 100.0), Node::new(25.0, 0.0)];
    let value = curve::interpolate(&descending, 40.0);
    assert!((0.0..=100.0).contains(&value));

    let duplicated = [Node::new(25.0, 10.0), Node::new(25.0, 90.0)];
    let value = curve::interpolate(&duplicated, 25.0);
    assert!((0.0..=100.0).contains(&value));

    let dirty = [Node::new(0.0, -20.0), Node::new(10.0, 150.0)];
    assert_eq!(curve::interpolate(&dirty, -1.0), 0.0);
    assert_eq!(curve::interpolate(&dirty, 5.0), 65.0);
    assert_eq!(curve::interpolate(&dirty, 11.0), 100.0);
}

#[test]
fn validate_accepts_boundaries() {
    assert!(curve::validate(&fan_curve()).is_ok());
    assert!(curve::validate(&[Node::new(0.0, 0.0), Node::new(90.0, 100.0)]).is_ok());

    let sixteen: Vec<Node> = (0..16)
        .map(|index| Node::new(index as f32 * 6.0, index as f32))
        .collect();
    assert!(curve::validate(&sixteen).is_ok());

    let seventeen: Vec<Node> = (0..17)
        .map(|index| Node::new(index as f32 * 5.0, 0.0))
        .collect();
    assert_eq!(curve::validate(&seventeen), Err(ConfigError::Curve));
}

#[test]
fn validate_rejects_node_count_and_monotonicity() {
    assert_eq!(curve::validate(&[]), Err(ConfigError::Curve));
    assert_eq!(
        curve::validate(&[Node::new(25.0, 0.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(25.0, 0.0), Node::new(25.0, 10.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(35.0, 0.0), Node::new(25.0, 10.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(f32::NAN, 0.0), Node::new(30.0, 10.0)]),
        Err(ConfigError::Curve)
    );
}

#[test]
fn validate_rejects_out_of_range_values() {
    assert_eq!(
        curve::validate(&[Node::new(-0.1, 0.0), Node::new(25.0, 10.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(25.0, 0.0), Node::new(90.1, 10.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(25.0, -0.1), Node::new(30.0, 10.0)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(25.0, 0.0), Node::new(30.0, 100.1)]),
        Err(ConfigError::Curve)
    );
    assert_eq!(
        curve::validate(&[Node::new(25.0, f32::NAN), Node::new(30.0, 10.0)]),
        Err(ConfigError::Curve)
    );
}

#[test]
fn constants_match_contract() {
    assert_eq!(thermal_core::curve::MIN_NODES, 2);
    assert_eq!(thermal_core::curve::MAX_NODES, 16);
    assert_eq!(thermal_core::curve::TEMP_MIN_C, 0.0);
    assert_eq!(thermal_core::curve::TEMP_MAX_C, 90.0);
}
