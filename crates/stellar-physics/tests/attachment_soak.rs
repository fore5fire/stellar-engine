//! Soak tests for docked attachments (W2.1): public API only.
//!
//! Scenario: a ship docked to a station in low circular orbit around a
//! planet. The planet/station pair is built in exact barycentric
//! circular-orbit form (vis-viva relative speed, centre-of-mass
//! offset), and the ship is placed at a fixed residual along the
//! port's axis with velocity exactly equal to the port velocity, so
//! capture's speed gate passes at zero relative speed. Port spin is
//! zero throughout, so the pinned child must reproduce the carrier's
//! velocity exactly and sit at `carrier.position + r_total` after
//! every substep.
//!
//! 1. 1000 substeps docked in orbit: offset error < 1e-9 m,
//!    velocity == carrier velocity, zero contact events for the
//!    (overlapping) docked pair via `advance_with_contacts`.
//! 2. Undock at substep 500: release velocity is carrier velocity
//!    plus the separation delta, no position jump, free integration
//!    resumes, and re-capture requires the full capture criteria
//!    (dwell, all gates) — never an instant re-dock.
//! 3. 10 station orbits docked: child follows every substep, no
//!    contact events, whole-system energy stays bounded.
//! 4. Close-approach capture boundary: relative speed just under
//!    (1.499 m/s) vs just over (1.501 m/s) the 1.5 m/s gate.

use std::f64::consts::PI;

use stellar_physics::{
    ApproachState, Body, BodyId, CaptureCriteria, CaptureOutcome, CaptureReject, CollisionFilter,
    ContactConfig, DockPort, G, Integrator, Kind, PhysicsWorld, PortId, Quatd, StepConfig, Vec3d,
    advance_with_contacts, evaluate_capture, port_state, potential_energy, undock,
};

// Planet / station / ship constants (SI).
const PLANET_MASS: f64 = 1.0e22;
const PLANET_RADIUS: f64 = 9.0e5;
const STATION_MASS: f64 = 1.0e3;
const STATION_RADIUS: f64 = 15.0; // + ship radius 10 => 25 m > 20.3 m docked separation
const SHIP_MASS: f64 = 10.0;
const SHIP_RADIUS: f64 = 10.0;
const ORBIT_RADIUS: f64 = 1.1e6; // 200 km above the planet surface
/// Port offset from the station centre, along +Z (orbit plane is XY).
const PORT_OFFSET: Vec3d = Vec3d::new(0.0, 0.0, 20.0);
/// Residual captured at dock time: ship sits 0.3 m outboard of the port.
const RESIDUAL: Vec3d = Vec3d::new(0.0, 0.0, 0.3);
/// Pinned carrier->child offset: `PORT_OFFSET + RESIDUAL`.
const R_TOTAL: Vec3d = Vec3d::new(0.0, 0.0, 20.3);

const PLANET: BodyId = BodyId(1);
const STATION: BodyId = BodyId(2);
const SHIP: BodyId = BodyId(3);
const PORT: PortId = PortId(1);

fn make_body(id: u64, name: &str, kind: Kind, mass: f64, radius: f64) -> Body {
    Body::new(BodyId(id), name, kind, mass, radius)
}

fn step_cfg() -> StepConfig {
    StepConfig {
        integrator: Integrator::Yoshida4,
        softening: 0.0,
        pn: false,
    }
}

fn total_energy(world: &PhysicsWorld) -> f64 {
    world.bodies.iter().map(Body::kinetic_energy).sum::<f64>()
        + potential_energy(&world.bodies, 0.0)
}

/// Planet + station in exact barycentric circular orbit, ship placed
/// at the port + `RESIDUAL` moving with the station (port velocity,
/// omega = 0). Returns `(world, port, period)`.
fn docked_orbit_world() -> (PhysicsWorld, DockPort, f64) {
    let v_rel = (G * (PLANET_MASS + STATION_MASS) / ORBIT_RADIUS).sqrt();
    let m_tot = PLANET_MASS + STATION_MASS;
    let period = 2.0 * PI * (ORBIT_RADIUS.powi(3) / (G * m_tot)).sqrt();

    let mut planet = make_body(1, "planet", Kind::Planet, PLANET_MASS, PLANET_RADIUS);
    planet.position = Vec3d::new(-(STATION_MASS / m_tot) * ORBIT_RADIUS, 0.0, 0.0);
    planet.velocity = Vec3d::new(0.0, -(STATION_MASS / m_tot) * v_rel, 0.0);

    let mut station = make_body(2, "station", Kind::Other, STATION_MASS, STATION_RADIUS);
    station.position = Vec3d::new((PLANET_MASS / m_tot) * ORBIT_RADIUS, 0.0, 0.0);
    station.velocity = Vec3d::new(0.0, (PLANET_MASS / m_tot) * v_rel, 0.0);

    let mut ship = make_body(3, "ship", Kind::Ship, SHIP_MASS, SHIP_RADIUS);
    ship.position = station.position + PORT_OFFSET + RESIDUAL;
    ship.velocity = station.velocity;

    let mut world = PhysicsWorld::new();
    world.add(planet);
    world.add(station);
    world.add(ship);
    let port = DockPort::new(PORT, STATION, PORT_OFFSET);
    world.attachments.insert_port(port.clone());
    (world, port, period)
}

/// Capture `SHIP` on `port` by accumulating the default 1.0 s dwell
/// in four 0.25 s evaluations (no stepping between them, so the
/// approach state is static and all gates stay green). Panics unless
/// the first three are `Pending` and the fourth is `Accepted`.
fn capture_with_dwell(world: &mut PhysicsWorld, port: &DockPort) {
    let criteria = CaptureCriteria::default();
    for i in 0..4 {
        let vel = world.get(SHIP).unwrap().velocity;
        let outcome = evaluate_capture(
            world,
            &ApproachState {
                body: SHIP,
                frame: Quatd::IDENTITY,
                point_offset: Vec3d::ZERO,
            },
            STATION,
            port.id,
            vel,
            &criteria,
            0.25,
        );
        if i < 3 {
            assert!(
                matches!(outcome, CaptureOutcome::Pending { .. }),
                "dwell call {i}: expected Pending, got {outcome:?}"
            );
            assert!(
                !world.attachments.is_child(SHIP),
                "docked before dwell elapsed"
            );
        } else {
            assert!(
                matches!(outcome, CaptureOutcome::Accepted { .. }),
                "dwell call {i}: expected Accepted, got {outcome:?}"
            );
        }
    }
    assert!(world.attachments.is_child(SHIP));
    // Capture itself must not have teleported the ship.
    let carrier = world.get(STATION).unwrap().clone();
    let child = world.get(SHIP).unwrap().clone();
    assert_eq!(child.position, carrier.position + R_TOTAL);
    assert_eq!(child.velocity, carrier.velocity);
}

/// Assert the pinned invariant for one substep: the child is exactly
/// `carrier.position + R_TOTAL` (bitwise, as projected) and its
/// velocity is exactly the carrier velocity (omega = 0).
fn assert_pinned(world: &PhysicsWorld, step: usize) {
    let carrier = world.get(STATION).unwrap();
    let child = world.get(SHIP).unwrap();
    assert_eq!(
        child.position,
        carrier.position + R_TOTAL,
        "step {step}: child not projected onto carrier"
    );
    let rel_err = (child.position - carrier.position - R_TOTAL).length();
    assert!(
        rel_err < 1e-9,
        "step {step}: relative position error {rel_err:.3e} m >= 1e-9 m"
    );
    assert_eq!(
        child.velocity, carrier.velocity,
        "step {step}: child velocity {:?} != carrier velocity {:?} (omega = 0)",
        child.velocity, carrier.velocity
    );
    assert_eq!(child.external_accel, Vec3d::ZERO, "step {step}");
    assert!(
        child.position.is_finite() && child.velocity.is_finite(),
        "step {step}"
    );
}

fn advance_no_events(world: &mut PhysicsWorld, dt: f64, step: usize) {
    let result = advance_with_contacts(
        world,
        dt,
        &step_cfg(),
        &ContactConfig::default(),
        &CollisionFilter::default(),
    );
    assert!(!result.saturated, "step {step}: contact solver saturated");
    assert!(
        result.events.is_empty(),
        "step {step}: unexpected contact events: {:?}",
        result.events
    );
    assert_pinned(world, step);
}

// ---------------------------------------------------------------------------
// 1. Docked in low orbit: 1000 substeps, offset / velocity / no contacts
// ---------------------------------------------------------------------------

#[test]
fn docked_child_holds_port_offset_1000_substeps_in_orbit() {
    let (mut world, port, period) = docked_orbit_world();
    capture_with_dwell(&mut world, &port);

    let dt = period / 2000.0; // 1000 substeps = half an orbit
    let mut max_rel_err = 0.0f64;
    for step in 0..1000 {
        advance_no_events(&mut world, dt, step);
        let carrier = world.get(STATION).unwrap();
        let child = world.get(SHIP).unwrap();
        max_rel_err = max_rel_err.max((child.position - carrier.position - R_TOTAL).length());
    }
    // The station really did orbit (half a revolution), not drift.
    let station_pos = world.get(STATION).unwrap().position;
    assert!(
        (station_pos - Vec3d::new(ORBIT_RADIUS, 0.0, 0.0)).length() > 0.9 * ORBIT_RADIUS,
        "station did not complete half an orbit: pos {station_pos:?}"
    );
    assert_eq!(world.step_count, 1000);
    assert!((world.sim_time_s - 1000.0 * dt).abs() < 1e-6);
    eprintln!("1000-substep dock: max relative position error {max_rel_err:.3e} m");
}

// ---------------------------------------------------------------------------
// 2. Undock at t = 500 substeps
// ---------------------------------------------------------------------------

#[test]
fn undock_at_substep_500_restores_free_flight_and_recapture_needs_criteria() {
    let (mut world, port, period) = docked_orbit_world();
    capture_with_dwell(&mut world, &port);
    let dt = period / 2000.0;
    for step in 0..500 {
        advance_no_events(&mut world, dt, step);
    }

    // Undock with a 1.0 m/s separation delta along +Z (under the
    // 1.5 m/s capture speed gate, so only dwell / gates can block
    // an immediate re-capture).
    let carrier_before = world.get(STATION).unwrap().clone();
    let pinned_pos = world.get(SHIP).unwrap().position;
    let separation = Vec3d::new(0.0, 0.0, 1.0);
    let event = undock(&mut world, SHIP, separation).expect("ship is docked");
    assert_eq!(event.child, SHIP);
    assert_eq!(event.carrier, STATION);
    assert_eq!(event.port, PORT);
    assert_eq!(
        event.release_velocity,
        carrier_before.velocity + separation,
        "release velocity must be carrier velocity + separation (omega = 0)"
    );
    let child = world.get(SHIP).unwrap();
    assert_eq!(child.position, pinned_pos, "undock must not jump the child");
    assert_eq!(child.position, carrier_before.position + R_TOTAL);
    assert_eq!(child.velocity, event.release_velocity);
    assert!(!world.attachments.is_child(SHIP));

    // No instant re-capture: a zero-length evaluation is Pending,
    // and partial dwell stays Pending even though every gate passes.
    let criteria = CaptureCriteria::default();
    let try_capture = |world: &mut PhysicsWorld, dt: f64| {
        let vel = world.get(SHIP).unwrap().velocity;
        evaluate_capture(
            world,
            &ApproachState {
                body: SHIP,
                frame: Quatd::IDENTITY,
                point_offset: Vec3d::ZERO,
            },
            STATION,
            port.id,
            vel,
            &criteria,
            dt,
        )
    };
    assert_eq!(
        try_capture(&mut world, 0.0),
        CaptureOutcome::Pending { dwell_s: 0.0 },
        "zero-dt evaluation must not dock"
    );
    assert_eq!(
        try_capture(&mut world, 0.25),
        CaptureOutcome::Pending { dwell_s: 0.25 }
    );
    assert_eq!(
        try_capture(&mut world, 0.25),
        CaptureOutcome::Pending { dwell_s: 0.5 }
    );
    assert!(!world.attachments.is_child(SHIP), "docked on partial dwell");

    // Free integration resumes: the child drifts away from the port
    // offset instead of being re-projected onto it.
    for _ in 0..10 {
        world.step(dt, &step_cfg());
    }
    let carrier = world.get(STATION).unwrap();
    let child = world.get(SHIP).unwrap();
    let drift = (child.position - carrier.position - R_TOTAL).length();
    assert!(
        drift > 10.0,
        "child still pinned after undock: offset drift only {drift:.3e} m"
    );
    // Still moving away from the carrier (relative velocity ~separation).
    let rel_speed = (child.velocity - carrier.velocity).length();
    assert!(
        (0.9..=1.1).contains(&rel_speed),
        "relative speed after free flight {rel_speed} m/s, expected ~1.0"
    );

    // Re-capture goes through the criteria again: a gate violation
    // resets dwell, then a fresh full dwell is required.
    let ps = port_state(&world, &port).unwrap();
    world.get_mut(SHIP).unwrap().position = ps.position + Vec3d::new(0.0, 0.0, 5.0);
    world.get_mut(SHIP).unwrap().velocity = ps.velocity;
    assert_eq!(
        try_capture(&mut world, 0.25),
        CaptureOutcome::Rejected(CaptureReject::TooFar)
    );
    assert_eq!(
        world.attachments.dwell.dwell_s((SHIP, STATION, PORT)),
        0.0,
        "gate violation must reset dwell"
    );
    let ps = port_state(&world, &port).unwrap();
    world.get_mut(SHIP).unwrap().position = ps.position + Vec3d::new(0.0, 0.0, 0.3);
    world.get_mut(SHIP).unwrap().velocity = ps.velocity;
    for i in 0..4 {
        let outcome = try_capture(&mut world, 0.25);
        if i < 3 {
            assert!(
                matches!(outcome, CaptureOutcome::Pending { .. }),
                "re-capture {i}: {outcome:?}"
            );
            assert!(!world.attachments.is_child(SHIP));
        } else {
            assert!(
                matches!(outcome, CaptureOutcome::Accepted { .. }),
                "re-capture {i}: {outcome:?}"
            );
        }
    }
    assert!(world.attachments.is_child(SHIP));
}

// ---------------------------------------------------------------------------
// 3. Ten station orbits docked, energy bounded
// ---------------------------------------------------------------------------

#[test]
fn docked_child_follows_station_for_10_orbits_energy_bounded() {
    let (mut world, port, period) = docked_orbit_world();
    capture_with_dwell(&mut world, &port);

    const STEPS_PER_ORBIT: usize = 200;
    const ORBITS: usize = 10;
    let dt = period / STEPS_PER_ORBIT as f64;
    let e0 = total_energy(&world);
    let mut max_energy_rel_dev = 0.0f64;
    let mut step = 0usize;
    for _orbit in 0..ORBITS {
        for _ in 0..STEPS_PER_ORBIT {
            advance_no_events(&mut world, dt, step);
            step += 1;
        }
        // Per-orbit energy sample (docked child included in the sum).
        let dev = (total_energy(&world) - e0).abs() / e0.abs();
        max_energy_rel_dev = max_energy_rel_dev.max(dev);
        // Station still bound in a near-circular orbit of radius ~a.
        let sep =
            (world.get(STATION).unwrap().position - world.get(PLANET).unwrap().position).length();
        assert!(
            (sep - ORBIT_RADIUS).abs() / ORBIT_RADIUS < 1e-3,
            "orbit radius drifted to {sep} m after orbit {_orbit}"
        );
    }
    eprintln!(
        "10 orbits docked: max whole-system energy rel dev {max_energy_rel_dev:.3e} \
         over {step} substeps"
    );
    assert!(
        max_energy_rel_dev < 1e-6,
        "whole-system energy not bounded over 10 orbits: max rel dev {max_energy_rel_dev:.3e}"
    );
    assert_eq!(world.step_count, step as u64);
}

// ---------------------------------------------------------------------------
// 4. Capture boundary during a close approach
// ---------------------------------------------------------------------------

/// Station at rest at the origin, ship approaching the port head-on
/// along -Z from 0.99 m outboard of the port plane, at constant
/// relative speed `speed`. Step in 0.1 s increments, evaluating
/// capture with the current state each substep. Returns
/// `(accepted, outcomes_seen_in_gate)`.
fn approach_boundary(speed: f64) -> (bool, Vec<CaptureOutcome>) {
    const APP_SHIP: BodyId = BodyId(1);
    let mut world = PhysicsWorld::new();
    let mut station = make_body(2, "station", Kind::Other, 1.0, 5.0);
    station.position = Vec3d::ZERO;
    station.velocity = Vec3d::ZERO;
    let mut ship = make_body(1, "ship", Kind::Ship, 1.0, 2.0);
    ship.position = Vec3d::new(0.0, 0.0, PORT_OFFSET.z + 0.99);
    ship.velocity = Vec3d::new(0.0, 0.0, -speed);
    world.add(station);
    world.add(ship);
    let port = DockPort::new(PORT, STATION, PORT_OFFSET);
    world.attachments.insert_port(port.clone());

    let criteria = CaptureCriteria::default();
    let mut outcomes = Vec::new();
    let mut accepted = false;
    // 20 substeps: the ship crosses the port plane and exits the
    // 1.0 m distance gate (at t ~ 1.3 s for speed ~1.5).
    for _ in 0..20 {
        let vel = world.get(APP_SHIP).unwrap().velocity;
        let outcome = evaluate_capture(
            &mut world,
            &ApproachState {
                body: APP_SHIP,
                frame: Quatd::IDENTITY,
                point_offset: Vec3d::ZERO,
            },
            STATION,
            port.id,
            vel,
            &criteria,
            0.1,
        );
        if matches!(outcome, CaptureOutcome::Accepted { .. }) {
            accepted = true;
            outcomes.push(outcome);
            break;
        }
        // Record only evaluations while still inside the distance
        // gate; after the flyby, TooFar is expected and uninformative.
        let dist = (world.get(APP_SHIP).unwrap().position
            - port_state(&world, &port).unwrap().position)
            .length();
        if dist <= criteria.max_distance_m {
            outcomes.push(outcome);
        }
        world.step(0.1, &step_cfg());
    }
    (accepted, outcomes)
}

#[test]
fn capture_boundary_just_under_speed_limit_accepts_after_dwell() {
    let (accepted, outcomes) = approach_boundary(1.499);
    assert!(
        accepted,
        "1.499 m/s approach never captured; in-gate outcomes: {outcomes:?}"
    );
    // Every in-gate evaluation before acceptance must have been
    // Pending (all gates green, dwell still accumulating) — never a
    // TooFast rejection.
    assert!(
        outcomes[..outcomes.len() - 1]
            .iter()
            .all(|o| matches!(o, CaptureOutcome::Pending { .. })),
        "unexpected rejection under the speed limit: {outcomes:?}"
    );
    assert!(
        matches!(outcomes.last(), Some(CaptureOutcome::Accepted { .. })),
        "last outcome not Accepted: {outcomes:?}"
    );
}

#[test]
fn capture_boundary_just_over_speed_limit_never_captures() {
    let (accepted, outcomes) = approach_boundary(1.501);
    assert!(!accepted, "1.501 m/s approach captured despite speed gate");
    assert!(
        !outcomes.is_empty(),
        "approach never entered the distance gate"
    );
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, CaptureOutcome::Rejected(CaptureReject::TooFast))),
        "expected every in-gate evaluation to be Rejected(TooFast): {outcomes:?}"
    );
}
