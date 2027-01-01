//! Extremes suite (PLAN-v0.2 §2.1, Wave 3 W3.2): the physics kernel at
//! the edges, using only the public `stellar_physics` API.
//!
//! 1. Speed invariance of the narrow-phase TOI.
//! 2. Frame invariance (translation + rotation) of TOI.
//! 3. Curved-gravity approach bound: chord TOI vs the integrated arc.
//! 4. Integrator at extremes: e = 0.9 orbit, softened close encounter.

use std::f64::consts::PI;

use stellar_physics::{
    AccelCache, Body, BodyId, C, G, Integrator, Kind, PhysicsWorld, StepConfig, Vec3d, collision,
    potential_energy, step_yoshida4_cached,
};

fn make_body(id: u64, kind: Kind, mass: f64, radius: f64, pos: Vec3d, vel: Vec3d) -> Body {
    let mut b = Body::new(BodyId(id), format!("body-{id}"), kind, mass, radius);
    b.position = pos;
    b.velocity = vel;
    b
}

/// Relative difference; falls back to absolute when the reference is 0.
fn rel_diff(a: f64, b: f64) -> f64 {
    if b == 0.0 {
        (a - b).abs()
    } else {
        ((a - b) / b).abs()
    }
}

fn total_energy(bodies: &[Body], eps: f64) -> f64 {
    bodies.iter().map(Body::kinetic_energy).sum::<f64>() + potential_energy(bodies, eps)
}

fn total_momentum(bodies: &[Body]) -> Vec3d {
    bodies.iter().map(|b| b.velocity * b.mass).sum()
}

// ---------------------------------------------------------------------------
// 3x3 rotation helpers (fixed orthogonal matrix from Euler angles).
// ---------------------------------------------------------------------------

type Mat3 = [[f64; 3]; 3];

fn mat_mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

fn rot_x(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}
fn rot_y(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}
fn rot_z(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// Rz(1.1) * Ry(-0.4) * Rx(0.7): proper rotation, det +1.
fn test_rotation() -> Mat3 {
    mat_mul(&rot_z(1.1), &mat_mul(&rot_y(-0.4), &rot_x(0.7)))
}

fn apply(m: &Mat3, v: Vec3d) -> Vec3d {
    Vec3d::new(
        m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z,
        m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z,
        m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z,
    )
}

fn assert_finite_state(bodies: &[Body], context: &str) {
    for b in bodies {
        assert!(
            b.position.is_finite() && b.velocity.is_finite(),
            "{context}: body {} non-finite pos={:?} vel={:?}",
            b.id.0,
            b.position,
            b.velocity
        );
    }
}

// ---------------------------------------------------------------------------
// 1. Speed-invariance matrix
// ---------------------------------------------------------------------------

const SPEEDS: [f64; 5] = [1e-6, 1e-3, 0.1, 0.9, 0.999];

#[test]
fn toi_speed_invariance_matrix() {
    // Same *geometry* (same d0, same total displacement L) at five
    // relative speeds. Only the substep duration h = L / speed changes,
    // so delta = dir * (speed * h) is L up to rounding in h. The
    // narrow phase must report the same hit/miss and the same s* to
    // 1e-12 relative at every speed: s* is a function of the chord, not
    // of how fast the chord is traversed.
    const R_SUM: f64 = 20.0;
    // (name, d0, displacement direction, displacement length)
    let geometries: [(&str, Vec3d, Vec3d, f64); 4] = [
        (
            "head_on",
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::NEG_X,
            2000.0,
        ),
        (
            "offset_half_R",
            Vec3d::new(1000.0, 10.0, 0.0),
            Vec3d::NEG_X,
            2000.0,
        ),
        (
            "offset_3d",
            Vec3d::new(1000.0, 12.0, -9.0),
            Vec3d::NEG_X,
            2000.0,
        ),
        (
            "miss_1p5_R",
            Vec3d::new(1000.0, 30.0, 0.0),
            Vec3d::NEG_X,
            2000.0,
        ),
    ];

    for (name, d0, dir, len) in geometries {
        // Evaluate all speeds first, then compare against the 1e-6c
        // reference (index 0).
        let mut hits = Vec::with_capacity(SPEEDS.len());
        for &beta in &SPEEDS {
            let speed = beta * C;
            let h = len / speed;
            // Recompute delta from speed * h (not dir * len) so the
            // h-rounding at each speed is exercised.
            let delta = dir * (speed * h);
            hits.push(collision::time_of_impact(d0, delta, R_SUM));
        }
        let reference = hits[0];
        for (&beta, hit) in SPEEDS.iter().zip(&hits) {
            assert_eq!(
                hit.is_some(),
                reference.is_some(),
                "{name} at {beta}c: hit/miss disagrees with 1e-6c reference"
            );
            if let (Some(ref_hit), Some(hit)) = (&reference, hit) {
                assert!(
                    rel_diff(hit.s, ref_hit.s) <= 1e-12,
                    "{name} at {beta}c: s* = {} vs reference {} (rel diff {})",
                    hit.s,
                    ref_hit.s,
                    rel_diff(hit.s, ref_hit.s)
                );
                if hit.s > 0.0 {
                    assert!(
                        rel_diff(hit.rel_disp_at_hit.length(), R_SUM) <= 1e-9,
                        "{name} at {beta}c: |rel_disp| = {} != {R_SUM}",
                        hit.rel_disp_at_hit.length()
                    );
                }
                assert!(
                    hit.normal.is_finite() && (hit.normal.length() - 1.0).abs() <= 1e-12,
                    "{name} at {beta}c: non-unit normal {:?}",
                    hit.normal
                );
            }
        }
    }
}

#[test]
fn toi_speed_invariance_through_earliest_impact() {
    // World-level version: ship (r=10) and planet (r=10) head-on,
    // separation 1000 m, same displacement 2000 m at each speed.
    // toi_s must scale as 1/speed while s* = toi_s / h stays fixed.
    let mut reference_s: Option<f64> = None;
    for &beta in &SPEEDS {
        let speed = beta * C;
        let h = 2000.0 / speed;
        let mut world = PhysicsWorld::new();
        let ship = world.add(make_body(
            0,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(speed, 0.0, 0.0),
        ));
        world.add(make_body(
            0,
            Kind::Planet,
            1.0,
            10.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let event = collision::earliest_impact(&world, ship, h)
            .unwrap_or_else(|| panic!("{beta}c: expected impact"));
        let s = event.toi_s / h;
        assert!((0.0..=1.0).contains(&s), "{beta}c: s = {s}");
        assert!(
            rel_diff(s, 0.49) <= 1e-12,
            "{beta}c: s = {s}, expected 0.49"
        );
        if let Some(ref_s) = reference_s {
            assert!(
                rel_diff(s, ref_s) <= 1e-12,
                "{beta}c: s = {s} vs reference {ref_s}"
            );
        } else {
            reference_s = Some(s);
        }
        assert!(
            rel_diff(event.relative_speed, speed) <= 1e-12,
            "{beta}c: relative_speed = {}",
            event.relative_speed
        );
    }
}

#[test]
fn toi_grazing_at_099c_impact_parameter_plus_minus_1e9_r() {
    // Impact parameter b = R * (1 +/- 1e-9) at 0.99c. Geometry chosen
    // with D comparable to R (D = 30, R = 20): the discriminant's
    // rounding-level grazing clamp (disc >= -1e-12 * b^2 in
    // time_of_impact) must NOT swallow a 1e-9-relative miss, because
    // |disc| / b_coeff^2 ~ 2 (R/D)^2 * 1e-9 ~ 9e-10 >> 1e-12 here.
    // (With D >> R the same clamp legitimately absorbs rounding-level
    // misses; the offset is then below what the quadratic can resolve.)
    const R: f64 = 20.0;
    const D: f64 = 30.0;
    const LEN: f64 = 1000.0;
    let speed = 0.99 * C;
    let h = LEN / speed;
    let delta = Vec3d::new(-(speed * h), 0.0, 0.0);

    // b = R (1 - 1e-9): the chord dips below R by ~R*sqrt(2e-9) ~ 9e-4 m.
    let inside = collision::time_of_impact(Vec3d::new(D, R * (1.0 - 1e-9), 0.0), delta, R)
        .expect("b = R(1-1e-9) must hit");
    // Entry root sits just before closest approach at s = D/LEN.
    assert!(
        inside.s < D / LEN && inside.s > 0.0299,
        "inside grazing s = {}, closest approach s = {}",
        inside.s,
        D / LEN
    );

    // b = R (1 + 1e-9): closest approach is R + 2e-8 m, a true miss.
    let d0_out = Vec3d::new(D, R * (1.0 + 1e-9), 0.0);
    assert_eq!(
        collision::time_of_impact(d0_out, delta, R),
        None,
        "b = R(1+1e-9) must miss"
    );
    // Sanity: the closest approach really is above R.
    let s_star = (-(d0_out.dot(delta)) / delta.length_squared()).clamp(0.0, 1.0);
    let closest = (d0_out + delta * s_star).length();
    assert!(
        closest > R && rel_diff(closest, R * (1.0 + 1e-9)) <= 1e-12,
        "closest approach = {closest}, expected R(1+1e-9)"
    );
}

// ---------------------------------------------------------------------------
// 2. Frame invariance
// ---------------------------------------------------------------------------

#[test]
fn toi_frame_invariance_rotation_and_translation() {
    let rot = test_rotation();
    // Rotation is orthogonal (and proper): R^T R = I, det = +1.
    for i in 0..3 {
        for j in 0..3 {
            let dot = (0..3).map(|k| rot[k][i] * rot[k][j]).sum::<f64>();
            assert!(
                (dot - if i == j { 1.0 } else { 0.0 }).abs() < 1e-14,
                "rotation not orthogonal: (R^T R)[{i}][{j}] = {dot}"
            );
        }
    }
    let det = rot[0][0] * (rot[1][1] * rot[2][2] - rot[1][2] * rot[2][1])
        - rot[0][1] * (rot[1][0] * rot[2][2] - rot[1][2] * rot[2][0])
        + rot[0][2] * (rot[1][0] * rot[2][1] - rot[1][1] * rot[2][0]);
    assert!((det - 1.0).abs() < 1e-14, "det = {det}");

    // Large-scale geometry so that absolute subtraction at |T| ~ 1e12 m
    // costs only ~eps*|T|/D ~ 2e-13 relative in d0.
    let d0 = Vec3d::new(1.0e9, 1.0e7, 0.0);
    let delta = Vec3d::new(-2.0e9, 0.0, 0.0);
    const R_SUM: f64 = 2.0e7;
    let reference = collision::time_of_impact(d0, delta, R_SUM).expect("reference hit");

    // Rotation only, applied to the relative vectors.
    let rotated =
        collision::time_of_impact(apply(&rot, d0), apply(&rot, delta), R_SUM).expect("rotated hit");
    assert!(
        rel_diff(rotated.s, reference.s) <= 1e-12,
        "rotated s = {} vs reference {}",
        rotated.s,
        reference.s
    );
    assert!(
        apply(&rot, reference.normal).distance(rotated.normal) <= 1e-12,
        "rotated normal {:?} vs expected {:?}",
        rotated.normal,
        apply(&rot, reference.normal)
    );

    // Translation + rotation through absolute positions: A at d0, B at
    // the origin, both mapped p -> R p + T, then d0' is recovered by
    // subtracting the two translated absolutes in f64. The residual
    // rounding is bounded by ~eps*|T| ~ 2e-4 m on a 1e9 m geometry.
    let t = Vec3d::new(1.0e12, -3.0e11, 7.0e10);
    let p_a = apply(&rot, d0) + t;
    let p_b = apply(&rot, Vec3d::ZERO) + t;
    let d0_translated = p_a - p_b;
    let translated = collision::time_of_impact(d0_translated, apply(&rot, delta), R_SUM)
        .expect("translated+rotated hit");
    assert!(
        rel_diff(translated.s, reference.s) <= 1e-12,
        "translated s = {} vs reference {} (rel diff {})",
        translated.s,
        reference.s,
        rel_diff(translated.s, reference.s)
    );
}

#[test]
fn earliest_impact_frame_invariance() {
    let rot = test_rotation();
    let t = Vec3d::new(1.0e12, -3.0e11, 7.0e10);
    // Ship at origin moving -x at 2e9 m/s (dt = 1 => displacement 2e9 m,
    // far beyond the 1e6 m broad-phase cells); planet ahead at
    // d0 = ship - planet = (1e9, 1e7, 0), i.e. planet at (-1e9, -1e7, 0).
    let build = |transform: bool| {
        let mut world = PhysicsWorld::new();
        let ship_pos = Vec3d::ZERO;
        let ship_vel = Vec3d::new(-2.0e9, 0.0, 0.0);
        let planet_pos = Vec3d::new(-1.0e9, -1.0e7, 0.0);
        let (ship_pos, ship_vel, planet_pos) = if transform {
            (
                apply(&rot, ship_pos) + t,
                apply(&rot, ship_vel),
                apply(&rot, planet_pos) + t,
            )
        } else {
            (ship_pos, ship_vel, planet_pos)
        };
        let ship = world.add(make_body(0, Kind::Ship, 1.0, 10.0, ship_pos, ship_vel));
        world.add(make_body(
            0,
            Kind::Planet,
            1.0,
            20_000_000.0 - 10.0,
            planet_pos,
            Vec3d::ZERO,
        ));
        (world, ship)
    };
    let (world0, ship0) = build(false);
    let (world1, ship1) = build(true);
    let e0 = collision::earliest_impact(&world0, ship0, 1.0).expect("baseline impact");
    let e1 = collision::earliest_impact(&world1, ship1, 1.0).expect("transformed impact");
    assert_eq!(e0.body.0, e1.body.0, "different target body");
    // World-level d0 is formed by subtracting absolute positions, so the
    // 1e12 m offset injects ~eps*|T| ~ 2e-4 m of rounding into a 1e9 m
    // geometry; 1e-9 relative is the defensible bound at this level
    // (the narrow phase on relative inputs above holds 1e-12).
    assert!(
        rel_diff(e1.toi_s, e0.toi_s) <= 1e-9,
        "toi_s {} vs baseline {}",
        e1.toi_s,
        e0.toi_s
    );
    assert!(
        apply(&rot, e0.normal).distance(e1.normal) <= 1e-9,
        "normal {:?} vs rotated baseline {:?}",
        e1.normal,
        apply(&rot, e0.normal)
    );
}

// ---------------------------------------------------------------------------
// 3. Curved-gravity approach bound
// ---------------------------------------------------------------------------

#[test]
fn curved_gravity_chord_toi_within_sagitta_bound() {
    // A ship aimed head-on at a planet over one substep. The swept test
    // uses the constant-velocity chord; the truth is the arc bent by
    // gravity. Bound (documented, PLAN §2.1 trap list):
    //
    //   The arc deviates from the chord by at most the sagitta
    //   0.5 * a_max * dt^2 (relative acceleration bounded by a_max,
    //   attained at closest approach). Dividing by the (increasing)
    //   closing speed, the crossing-time error satisfies
    //       |t_chord - t_true| <= 0.5 * a_max * dt^2 / v0
    //   (factor 2 safety applied in the assertion below).
    //
    // Parameters are chosen so that this derived bound implies the
    // acceptance bound max(1e-6*dt, R*1e-6/speed): a deliberately
    // low-gravity planet (M = 1e22 kg, density ~2 kg/m^3 -- a kernel
    // test, not a realistic planet) and a fast pass (1e6 m/s, dt = 1.2 s)
    // keep the sagitta ~0.5 m against R ~ 1e6 m. The gravity effect is
    // still ~10x above the dense-sampling interpolation error, so the
    // test is not vacuous: t_true must be strictly earlier than t_chord.
    const M_PLANET: f64 = 1.0e22;
    const R_PLANET: f64 = 1.0e6;
    const R_SHIP: f64 = 10.0;
    const R_SUM: f64 = R_PLANET + R_SHIP;
    const D0: f64 = 2.0e6;
    const V0: f64 = 1.0e6;
    const DT: f64 = 1.2;
    const EPS: f64 = 0.0;

    let planet_pos = Vec3d::ZERO;
    let ship_pos = Vec3d::new(D0, 0.0, 0.0);
    let ship_vel = Vec3d::new(-V0, 0.0, 0.0);

    // --- Chord TOI (what earliest_impact / time_of_impact predict). ---
    let d0 = ship_pos - planet_pos;
    let delta = ship_vel * DT;
    let chord = collision::time_of_impact(d0, delta, R_SUM).expect("chord hit");
    let t_chord = chord.s * DT;

    // Cross-check through the world-level entry point.
    let mut probe = PhysicsWorld::new();
    let ship_id = probe.add(make_body(0, Kind::Ship, 1.0, R_SHIP, ship_pos, ship_vel));
    probe.add(make_body(
        0,
        Kind::Planet,
        M_PLANET,
        R_PLANET,
        planet_pos,
        Vec3d::ZERO,
    ));
    let event = collision::earliest_impact(&probe, ship_id, DT).expect("world impact");
    assert!(
        rel_diff(event.toi_s, t_chord) <= 1e-12,
        "earliest_impact toi_s = {} vs chord {}",
        event.toi_s,
        t_chord
    );

    // --- Dense sampling of the integrated arc. ---
    // 20_000 Yoshida-4 steps over the substep (h = 6e-5 s, 60 m of
    // travel per step); the first below-R sample brackets the true
    // crossing, and linear interpolation of the separation between the
    // bracketing samples estimates t_true to ~a*h^2/v ~ 1e-14 s --
    // far below the ~2e-7 s effect being measured.
    const N_DENSE: usize = 20_000;
    let h_dense = DT / N_DENSE as f64;
    let cfg = StepConfig {
        integrator: Integrator::Yoshida4,
        softening: EPS,
        pn: false,
    };
    let mut world = PhysicsWorld::new();
    let ship = world.add(make_body(0, Kind::Ship, 1.0, R_SHIP, ship_pos, ship_vel));
    let planet = world.add(make_body(
        0,
        Kind::Planet,
        M_PLANET,
        R_PLANET,
        planet_pos,
        Vec3d::ZERO,
    ));
    let sep = |w: &PhysicsWorld| {
        (w.get(ship).unwrap().position - w.get(planet).unwrap().position).length()
    };
    let mut prev_t = 0.0;
    let mut prev_sep = sep(&world);
    assert!(prev_sep > R_SUM);
    let mut t_true: Option<f64> = None;
    for _ in 0..N_DENSE {
        world.step(h_dense, &cfg);
        let now_sep = sep(&world);
        if now_sep <= R_SUM {
            let frac = (prev_sep - R_SUM) / (prev_sep - now_sep);
            t_true = Some(prev_t + frac * h_dense);
            break;
        }
        prev_t += h_dense;
        prev_sep = now_sep;
    }
    let t_true = t_true.expect("integrated arc never reached the surface");
    assert_finite_state(&world.bodies, "curved-gravity arc");

    let error = (t_chord - t_true).abs();
    // Gravity accelerates the ship inward, so the true hit is no later
    // than the chord prediction, and the deviation is real (not noise).
    assert!(
        t_true < t_chord,
        "t_true {t_true} should be earlier than t_chord {t_chord} (gravity bends inward)"
    );
    assert!(
        error > 1e-10,
        "gravity effect too small to measure: {error:e}"
    );

    // Sagitta bound. a_max at the smallest separation reached before
    // the first below-R sample (R_SUM minus one dense step's travel,
    // with a 200 m margin); closing speed >= V0 throughout (inward
    // acceleration only increases it).
    let a_max = G * M_PLANET / (R_SUM - 200.0).powi(2);
    let sagitta = 0.5 * a_max * DT * DT;
    let derived_bound = 2.0 * sagitta / V0; // safety factor 2
    let acceptance_bound = (1e-6 * DT).max(R_SUM * 1e-6 / V0);
    assert!(
        sagitta / V0 < acceptance_bound,
        "parameter choice broken: sagitta/v0 = {} not below acceptance {acceptance_bound}",
        sagitta / V0
    );
    assert!(
        error <= derived_bound,
        "TOI error {error:e} exceeds derived sagitta bound {derived_bound:e} \
         (sagitta {sagitta} m, a_max {a_max})"
    );
    assert!(
        error < acceptance_bound,
        "TOI error {error:e} exceeds acceptance bound {acceptance_bound:e} \
         (t_chord {t_chord}, t_true {t_true})"
    );
}

// ---------------------------------------------------------------------------
// 4. Integrator at extremes
// ---------------------------------------------------------------------------

/// Barycentric two-body state at periapsis: eccentricity `e`,
/// semi-major axis `a`, central mass `2e30` kg, test mass 1 kg.
fn eccentric_orbit(e: f64, a: f64) -> (Vec<Body>, f64) {
    let m_central = 2.0e30;
    let m_test = 1.0;
    let m_total = m_central + m_test;
    let r_peri = a * (1.0 - e);
    let v_rel = (G * m_total * (2.0 / r_peri - 1.0 / a)).sqrt();
    let period = 2.0 * PI * (a.powi(3) / (G * m_total)).sqrt();
    let mut star = Body::new(BodyId(1), "star", Kind::Star, m_central, 1.0e7);
    star.position = Vec3d::new(-(m_test / m_total) * r_peri, 0.0, 0.0);
    star.velocity = Vec3d::new(0.0, -(m_test / m_total) * v_rel, 0.0);
    let mut planet = Body::new(BodyId(2), "planet", Kind::Planet, m_test, 1.0e6);
    planet.position = Vec3d::new((m_central / m_total) * r_peri, 0.0, 0.0);
    planet.velocity = Vec3d::new(0.0, (m_central / m_total) * v_rel, 0.0);
    (vec![star, planet], period)
}

#[test]
fn eccentric_orbit_e09_energy_bounded_50_periods() {
    // e = 0.9, a = 1e9 m: periapsis 1e8 m at ~1.6e6 m/s, where the
    // periapsis timescale (~63 s) is only ~3.6 substeps at
    // dt = period/1000 -- deliberately coarse. A symplectic integrator
    // must still keep energy bounded (shadow-Hamiltonian behaviour, no
    // secular drift), even if the instantaneous error is larger than
    // for circular orbits.
    let (mut bodies, period) = eccentric_orbit(0.9, 1.0e9);
    let cfg = StepConfig {
        integrator: Integrator::Yoshida4,
        softening: 0.0,
        pn: false,
    };
    let dt = period / 1000.0;
    let e0 = total_energy(&bodies, 0.0);
    assert!(e0.is_finite() && e0 < 0.0, "bound orbit energy {e0}");

    // Sample every 100 steps (10/period) to capture the full phase
    // oscillation of the measured energy, not just the periapsis phase:
    // the energy error of a symplectic integrator oscillates with
    // orbital phase, so periapsis-only sampling aliases the growing
    // phase error into an apparent secular drift.
    let mut cache = AccelCache::new();
    let mut max_by_third = [0.0f64; 3];
    for period_index in 0..50 {
        for _ in 0..10 {
            for _ in 0..100 {
                step_yoshida4_cached(&mut bodies, dt, &cfg, &mut cache);
            }
            let dev = (total_energy(&bodies, 0.0) - e0).abs() / e0.abs();
            let third = if period_index < 17 {
                0
            } else if period_index < 34 {
                1
            } else {
                2
            };
            max_by_third[third] = max_by_third[third].max(dev);
        }
    }
    assert_finite_state(&bodies, "e=0.9 orbit");
    let coarse_max = max_by_third.iter().copied().fold(0.0f64, f64::max);
    // Observed max 2.152e-3 at dt = period/1000 (periapsis under-
    // resolved by design); bound with >2x margin. The decisive check
    // is saturation: all three thirds attain the same max (to ~1e-12
    // relative), i.e. the oscillation is bounded, not drifting.
    assert!(
        coarse_max < 5e-3,
        "e=0.9 energy not bounded over 50 periods: max rel dev {coarse_max:.3e} (thirds {max_by_third:?})"
    );
    assert!(
        max_by_third[2] <= 2.0 * max_by_third[0],
        "secular energy drift: first third max {:.3e}, last third max {:.3e}",
        max_by_third[0],
        max_by_third[2]
    );

    // Convergence confirms the residual is resolution error, not an
    // instability: halving dt cuts the oscillation by ~14x (4th order
    // predicts 16x); require at least 8x.
    let (mut fine, _) = eccentric_orbit(0.9, 1.0e9);
    let mut fine_cache = AccelCache::new();
    let mut fine_max = 0.0f64;
    for _ in 0..50 * 20 {
        for _ in 0..100 {
            step_yoshida4_cached(&mut fine, dt / 2.0, &cfg, &mut fine_cache);
        }
        fine_max = fine_max.max((total_energy(&fine, 0.0) - e0).abs() / e0.abs());
    }
    assert!(
        fine_max < coarse_max / 8.0,
        "dt halving did not reduce energy oscillation: coarse {coarse_max:.3e}, fine {fine_max:.3e}"
    );
    // Separation stays in the expected apsidal range (no collapse or
    // escape): r in [r_peri, r_apo] * (1 +/- 1%).
    let r = (bodies[1].position - bodies[0].position).length();
    assert!(
        (0.99e8..=1.01 * 1.9e9).contains(&r),
        "separation {r} outside apsidal range after 50 periods"
    );
}

#[test]
fn close_encounter_periapsis_2x_softening_no_nan_momentum_conserved() {
    // Two bodies start at separation = 2 * eps exactly, radial velocity
    // zero, relative speed 5e3 m/s (gravity then pulls them closer still;
    // observed min separation ~0.38 * eps). Softening caps the
    // force at ~G*m/(2^(3/2) eps^2) so the encounter must stay finite;
    // the pairwise-symmetric kicks must conserve total momentum to
    // roundoff over many periapsis passages (the system is bound, so
    // 5000 steps at dt = 2 s cover ~10,000 s of repeated encounters).
    const EPS: f64 = 1.0e5;
    const SEPARATION: f64 = 2.0 * EPS;
    const V_REL: f64 = 5.0e3;
    let m_heavy = 1.0e24;
    let m_light = 1.0e22;
    let m_total = m_heavy + m_light;
    let mut heavy = Body::new(BodyId(1), "heavy", Kind::Planet, m_heavy, 1.0e4);
    heavy.position = Vec3d::new(-(m_light / m_total) * SEPARATION, 0.0, 0.0);
    heavy.velocity = Vec3d::new(0.0, -(m_light / m_total) * V_REL, 0.0);
    let mut light = Body::new(BodyId(2), "light", Kind::Asteroid, m_light, 1.0e3);
    light.position = Vec3d::new((m_heavy / m_total) * SEPARATION, 0.0, 0.0);
    light.velocity = Vec3d::new(0.0, (m_heavy / m_total) * V_REL, 0.0);
    let mut bodies = vec![heavy, light];

    let cfg = StepConfig {
        integrator: Integrator::Yoshida4,
        softening: EPS,
        pn: false,
    };
    // Total momentum is exactly zero by COM construction; measure the
    // leak against the gross momentum scale sum(|p_i|) instead.
    let p_scale = bodies
        .iter()
        .map(|b| (b.velocity * b.mass).length())
        .sum::<f64>();
    assert!(p_scale > 0.0);

    let mut cache = AccelCache::new();
    let mut min_separation = SEPARATION;
    let mut max_momentum_rel = 0.0f64;
    for _ in 0..5000 {
        step_yoshida4_cached(&mut bodies, 2.0, &cfg, &mut cache);
        assert_finite_state(&bodies, "close encounter");
        min_separation = min_separation.min((bodies[1].position - bodies[0].position).length());
        max_momentum_rel = max_momentum_rel.max(total_momentum(&bodies).length() / p_scale);
    }
    assert!(
        min_separation.is_finite() && min_separation > 0.0,
        "min separation {min_separation}"
    );
    assert!(
        max_momentum_rel < 1e-12,
        "momentum leak over close encounter: max |p|/p_scale {max_momentum_rel:.3e}"
    );
}
