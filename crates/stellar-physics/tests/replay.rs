//! Headless replay and fixed-step determinism tests (public API only).
//!
//! Bitwise replay is a same-binary/same-target contract for identical ordered
//! inputs and a fixed `dt`. The second test intentionally varies `dt` while
//! keeping the thrust sequence and step count fixed: `dt` is part of every
//! kick and drift, not just of `sim_time_s`, so the trajectories must differ.

use stellar_physics::{Body, BodyId, Kind, PhysicsWorld, StepConfig, Vec3d};

const SUBSTEPS: usize = 1_000;
const FIXED_DT: f64 = 0.1;

#[derive(Clone, Copy, Debug)]
struct InputRecord {
    step: usize,
    dt: f64,
    ship_external_accel: Vec3d,
}

fn fresh_world() -> (PhysicsWorld, BodyId) {
    let mut world = PhysicsWorld::new();

    let mut star = Body::new(BodyId(0), "star", Kind::Star, 2.0e12, 1.0e5);
    star.position = Vec3d::ZERO;

    let mut ship = Body::new(BodyId(0), "ship", Kind::Ship, 1.0, 10.0);
    ship.position = Vec3d::new(1.0e6, 0.0, 0.0);
    ship.velocity = Vec3d::new(0.0, 0.25, 0.0);

    world.add(star);
    let ship_id = world.add(ship);
    (world, ship_id)
}

fn test_config() -> StepConfig {
    StepConfig {
        softening: 0.0,
        ..Default::default()
    }
}

/// A deterministic script with thrust-free segments, held single-axis
/// thrust, diagonal thrust, and a longer boosted segment.
fn thrust_script(step: usize) -> Vec3d {
    match (step / 32) % 8 {
        0 => Vec3d::ZERO,
        1 => Vec3d::new(0.01, 0.0, 0.0),
        2 => Vec3d::new(0.0, -0.02, 0.0),
        3 => Vec3d::new(0.01, 0.02, -0.01),
        4 => Vec3d::new(0.03, -0.01, 0.02),
        5 => Vec3d::ZERO,
        6 => Vec3d::new(-0.015, 0.0, 0.005),
        7 => Vec3d::new(-0.01, -0.02, 0.015),
        _ => unreachable!(),
    }
}

/// Record the resolved input for every substep, rather than re-deriving it
/// from wall-clock time or frame input during replay.
fn run_script() -> (PhysicsWorld, Vec<InputRecord>, BodyId) {
    let (mut world, ship_id) = fresh_world();
    let config = test_config();
    let mut log = Vec::with_capacity(SUBSTEPS);

    for step in 0..SUBSTEPS {
        let input = InputRecord {
            step,
            dt: FIXED_DT,
            ship_external_accel: thrust_script(step),
        };
        world
            .get_mut(ship_id)
            .expect("ship must exist")
            .external_accel = input.ship_external_accel;
        log.push(input);
        world.step(input.dt, &config);
    }

    (world, log, ship_id)
}

fn f64_bitwise_eq(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

fn vec3d_bitwise_eq(a: Vec3d, b: Vec3d) -> bool {
    f64_bitwise_eq(a.x, b.x) && f64_bitwise_eq(a.y, b.y) && f64_bitwise_eq(a.z, b.z)
}

fn body_bitwise_eq(a: &Body, b: &Body) -> bool {
    a.id == b.id
        && a.name.as_str() == b.name.as_str()
        && a.kind == b.kind
        && f64_bitwise_eq(a.mass, b.mass)
        && f64_bitwise_eq(a.radius, b.radius)
        && vec3d_bitwise_eq(a.position, b.position)
        && vec3d_bitwise_eq(a.velocity, b.velocity)
        && vec3d_bitwise_eq(a.external_accel, b.external_accel)
}

fn world_bitwise_eq(a: &PhysicsWorld, b: &PhysicsWorld) -> bool {
    a.bodies.len() == b.bodies.len()
        && a.step_count == b.step_count
        && f64_bitwise_eq(a.sim_time_s, b.sim_time_s)
        && a
            .bodies
            .iter()
            .zip(b.bodies.iter())
            .all(|(a, b)| body_bitwise_eq(a, b))
}

fn assert_vec3d_bitwise_eq(expected: Vec3d, actual: Vec3d, context: &str) {
    assert_eq!(
        expected.x.to_bits(),
        actual.x.to_bits(),
        "{context}.x: {:?} vs {:?}",
        expected.x,
        actual.x
    );
    assert_eq!(
        expected.y.to_bits(),
        actual.y.to_bits(),
        "{context}.y: {:?} vs {:?}",
        expected.y,
        actual.y
    );
    assert_eq!(
        expected.z.to_bits(),
        actual.z.to_bits(),
        "{context}.z: {:?} vs {:?}",
        expected.z,
        actual.z
    );
}

fn assert_world_bitwise_eq(expected: &PhysicsWorld, actual: &PhysicsWorld) {
    assert_eq!(
        expected.bodies.len(),
        actual.bodies.len(),
        "body count differs"
    );
    assert_eq!(
        expected.step_count, actual.step_count,
        "step count differs"
    );
    assert_eq!(
        expected.sim_time_s.to_bits(),
        actual.sim_time_s.to_bits(),
        "sim_time_s differs: {:?} vs {:?}",
        expected.sim_time_s,
        actual.sim_time_s
    );

    for (index, (expected, actual)) in expected
        .bodies
        .iter()
        .zip(actual.bodies.iter())
        .enumerate()
    {
        assert_eq!(expected.id, actual.id, "body {index} id differs");
        assert_eq!(
            expected.name.as_str(),
            actual.name.as_str(),
            "body {index} name differs"
        );
        assert_eq!(expected.kind, actual.kind, "body {index} kind differs");
        assert_eq!(
            expected.mass.to_bits(),
            actual.mass.to_bits(),
            "body {index} mass differs"
        );
        assert_eq!(
            expected.radius.to_bits(),
            actual.radius.to_bits(),
            "body {index} radius differs"
        );
        assert_vec3d_bitwise_eq(
            expected.position,
            actual.position,
            &format!("body {index} position"),
        );
        assert_vec3d_bitwise_eq(
            expected.velocity,
            actual.velocity,
            &format!("body {index} velocity"),
        );
        assert_vec3d_bitwise_eq(
            expected.external_accel,
            actual.external_accel,
            &format!("body {index} external_accel"),
        );
    }
}

#[test]
fn recorded_thrust_log_replays_bitwise_from_fresh_world() {
    let (recorded, log, ship_id) = run_script();
    assert_eq!(log.len(), SUBSTEPS);
    assert!(
        log.iter()
            .all(|input| input.dt.to_bits() == FIXED_DT.to_bits()),
        "the replay script must use a fixed dt"
    );

    let (mut replayed, replay_ship_id) = fresh_world();
    assert_eq!(ship_id, replay_ship_id);
    let config = test_config();

    for (step, input) in log.iter().copied().enumerate() {
        assert_eq!(input.step, step, "input log is out of order");
        assert_eq!(replayed.step_count, step as u64);
        replayed
            .get_mut(replay_ship_id)
            .expect("ship must exist")
            .external_accel = input.ship_external_accel;
        replayed.step(input.dt, &config);
    }

    assert_world_bitwise_eq(&recorded, &replayed);
}

#[test]
fn different_dt_sequences_are_not_bitwise_identical() {
    let (fixed, log, ship_id) = run_script();
    let (mut variable, variable_ship_id) = fresh_world();
    assert_eq!(ship_id, variable_ship_id);
    let config = test_config();

    // Use exactly the same thrust log and number of substeps. Alternating
    // 0.05/0.15 s steps has the same nominal total duration as 0.1 s steps,
    // but changes the floating-point integration path.
    for input in log.iter().copied() {
        variable
            .get_mut(variable_ship_id)
            .expect("ship must exist")
            .external_accel = input.ship_external_accel;
        let dt = if input.step % 2 == 0 { 0.05 } else { 0.15 };
        variable.step(dt, &config);
    }

    assert_eq!(fixed.step_count, variable.step_count);
    assert!(
        !world_bitwise_eq(&fixed, &variable),
        "different dt sequences unexpectedly produced bitwise-identical worlds"
    );

    // Ensure the divergence is in the integrated trajectory, not merely in
    // the world's time counter.
    let fixed_ship = fixed.get(ship_id).expect("ship must exist");
    let variable_ship = variable.get(variable_ship_id).expect("ship must exist");
    assert!(
        !vec3d_bitwise_eq(fixed_ship.position, variable_ship.position),
        "different dt sequences produced identical ship positions"
    );
}
