//! Softening sensitivity suite (public API only).
//!
//! Covers `docs/research/integrator.md` §3 (Plummer softening) and §9.6:
//!   1. Far orbit: eps = 0 vs eps = 0.1 * R_min barely changes energy drift.
//!   2. Close encounter at periapsis = 2 * eps: finite state, momentum to
//!      1e-12, bounded (documented) energy deviation.
//!   3. Singular eps = 0, r = 0: actual behaviour of `compute_accelerations`
//!      (see the test -- it does NOT panic, but there is no guard either).
//!   4. Analytic softened-force shape (peak at r = eps), §9.6.
//!
//! Energies always use the *softened* potential (`potential_energy`), per
//! §3: using `-G*m/r` for the eps > 0 run would report spurious drift.

use std::f64::consts::PI;

use stellar_physics::{
    Body, BodyId, G, Integrator, Kind, StepConfig, Vec3d, compute_accelerations, potential_energy,
    step_yoshida4_cached,
};

fn total_energy(bodies: &[Body], eps: f64) -> f64 {
    bodies.iter().map(Body::kinetic_energy).sum::<f64>() + potential_energy(bodies, eps)
}

fn total_momentum(bodies: &[Body]) -> Vec3d {
    bodies.iter().map(|b| b.velocity * b.mass).sum()
}

/// Barycentric circular two-body orbit: separation `a`, relative velocity
/// tangential, central mass `m1` (radius `r1`) and test mass `m2` (radius
/// `r2`). Returns bodies and the (unsoftened) orbital period.
fn circular_two_body(a: f64, m1: f64, m2: f64, r1: f64, r2: f64) -> (Vec<Body>, f64) {
    let m_tot = m1 + m2;
    let v_rel = (G * m_tot / a).sqrt();
    let period = 2.0 * PI * (a.powi(3) / (G * m_tot)).sqrt();
    let mut heavy = Body::new(BodyId(1), "heavy", Kind::Star, m1, r1);
    heavy.position = Vec3d::new(-(m2 / m_tot) * a, 0.0, 0.0);
    heavy.velocity = Vec3d::new(0.0, -(m2 / m_tot) * v_rel, 0.0);
    let mut light = Body::new(BodyId(2), "light", Kind::Planet, m2, r2);
    light.position = Vec3d::new((m1 / m_tot) * a, 0.0, 0.0);
    light.velocity = Vec3d::new(0.0, (m1 / m_tot) * v_rel, 0.0);
    (vec![heavy, light], period)
}

fn cfg(eps: f64) -> StepConfig {
    // `..Default::default()` keeps this valid if StepConfig gains fields
    // (e.g. `pn`, default false); Newtonian-only stepping is intended here.
    StepConfig {
        integrator: Integrator::Yoshida4,
        softening: eps,
        ..Default::default()
    }
}

#[test]
fn far_orbit_softening_barely_changes_energy_drift() {
    // Separation a = 1e9 m. R_min = min(1e7, 1e6) = 1e6 m, so
    // eps_soft = 0.1 * R_min = 1e5 m = a / 1e4: separations >> eps.
    let (bodies0, period) = circular_two_body(1.0e9, 2.0e30, 1.0, 1.0e7, 1.0e6);
    let r_min = bodies0
        .iter()
        .map(|b| b.radius)
        .fold(f64::INFINITY, f64::min);
    let eps_soft = 0.1 * r_min;
    assert_eq!(eps_soft, 1.0e5);

    const ORBITS: usize = 20;
    const STEPS_PER_ORBIT: usize = 2000;
    let dt = period / STEPS_PER_ORBIT as f64;

    let mut drifts = Vec::new();
    for eps in [0.0, eps_soft] {
        let mut bodies = bodies0.clone();
        let e0 = total_energy(&bodies, eps);
        let mut max_dev = 0.0f64;
        let mut cache = stellar_physics::AccelCache::new();
        for _orbit in 0..ORBITS {
            for _ in 0..STEPS_PER_ORBIT {
                step_yoshida4_cached(&mut bodies, dt, &cfg(eps), &mut cache);
            }
            let dev = (total_energy(&bodies, eps) - e0).abs() / e0.abs();
            max_dev = max_dev.max(dev);
        }
        let final_dev = (total_energy(&bodies, eps) - e0).abs() / e0.abs();
        eprintln!("eps={eps:e} max_dev={max_dev:e} final_dev={final_dev:e}");
        drifts.push((max_dev, final_dev));
    }
    assert!(
        (drifts[0].0 - drifts[1].0).abs() < 1e-9,
        "max energy drift changed by more than 1e-9: eps=0 {:e}, eps={eps_soft:e} {:e}",
        drifts[0].0,
        drifts[1].0
    );
    assert!(
        (drifts[0].1 - drifts[1].1).abs() < 1e-9,
        "final energy drift changed by more than 1e-9: eps=0 {:e}, eps={eps_soft:e} {:e}",
        drifts[0].1,
        drifts[1].1
    );
}

#[test]
fn close_encounter_periapsis_two_eps() {
    // eps = 1e6 m, periapsis r_p = 2e6 m = 2*eps. Hyperbolic encounter
    // (v_inf = 0.5*sqrt(G*M/r_p)), started at separation 10*eps on the
    // incoming leg, integrated until separation >= 30*eps.
    // Initial conditions are built from the *softened* energy and angular
    // momentum, so r_p is an exact radial turning point of the softened
    // dynamics (see module notes in the test body).
    let eps = 1.0e6;
    let r_p = 2.0 * eps;
    let r0 = 10.0 * eps;
    let m1 = 1.0e30;
    let m2 = 1.0e29;
    let m_tot = m1 + m2;

    let v_inf = 0.5 * (G * m_tot / r_p).sqrt();
    // At periapsis (v_r = 0, v = v_p tangential):
    //   v_p^2 / 2 - G*M / sqrt(r_p^2 + eps^2) = v_inf^2 / 2
    let v_p = (v_inf * v_inf + 2.0 * G * m_tot / (r_p * r_p + eps * eps).sqrt()).sqrt();
    let h = r_p * v_p; // specific angular momentum
    let v_t = h / r0;
    let v_r = -(v_inf * v_inf + 2.0 * G * m_tot / (r0 * r0 + eps * eps).sqrt() - v_t * v_t).sqrt();
    let v_rel = Vec3d::new(v_r, v_t, 0.0);

    let mut heavy = Body::new(BodyId(1), "heavy", Kind::Star, m1, 1.0e7);
    heavy.position = Vec3d::new(-(m2 / m_tot) * r0, 0.0, 0.0);
    heavy.velocity = -(m2 / m_tot) * v_rel;
    let mut light = Body::new(BodyId(2), "light", Kind::Planet, m2, 1.0e6);
    light.position = Vec3d::new((m1 / m_tot) * r0, 0.0, 0.0);
    light.velocity = (m1 / m_tot) * v_rel;
    let mut bodies = vec![heavy, light];

    let p0 = total_momentum(&bodies);
    let p_scale = bodies
        .iter()
        .map(|b| b.mass * b.velocity.length())
        .sum::<f64>();
    let e0 = total_energy(&bodies, eps);
    assert!(
        e0.is_finite() && e0 > 0.0,
        "hyperbolic E0 must be > 0, got {e0}"
    );

    // Dynamical time at periapsis ~ sqrt(r_p^3 / G*M) ~ 0.35 s; dt = 1 ms
    // is ~350 steps per dynamical time.
    let dt = 1.0e-3;
    let mut cache = stellar_physics::AccelCache::new();
    let mut min_sep = f64::INFINITY;
    let mut max_e_dev = 0.0f64;
    let mut steps = 0usize;
    loop {
        step_yoshida4_cached(&mut bodies, dt, &cfg(eps), &mut cache);
        steps += 1;
        for b in &bodies {
            assert!(
                b.position.is_finite() && b.velocity.is_finite(),
                "non-finite state after {steps} steps: {b:?}"
            );
        }
        let sep = (bodies[1].position - bodies[0].position).length();
        min_sep = min_sep.min(sep);
        max_e_dev = max_e_dev.max((total_energy(&bodies, eps) - e0).abs() / e0.abs());
        if sep >= 30.0 * eps {
            break;
        }
        assert!(steps < 200_000, "encounter did not exit in 200k steps");
    }
    let p_dev = (total_momentum(&bodies) - p0).length();
    eprintln!(
        "encounter: steps={steps} min_sep={min_sep:e} (r_p={r_p:e}) max_e_dev={max_e_dev:e} \
         p_dev={p_dev:e} p_scale={p_scale:e} p_dev/p_scale={}:e",
        p_dev / p_scale
    );
    // Observed (debug, dt = 1 ms): min_sep within 3e-12 relative of r_p,
    // max_e_dev ~ 3.8e-11, |dP|/P_scale ~ 9.5e-15. Bounds below leave
    // >100x headroom over the observed values while still catching a
    // singular / non-symplectic regression (eps = 0 at this periapsis,
    // or a non-pair-symmetric force, would give O(1) errors).
    assert!(
        (min_sep - r_p).abs() / r_p < 1e-3,
        "periapsis not 2*eps: min_sep {min_sep:e} vs r_p {r_p:e}"
    );
    assert!(
        p_dev <= 1e-12 * p_scale,
        "momentum not conserved to 1e-12: |dP|={p_dev:e} P_scale={p_scale:e}"
    );
    assert!(
        max_e_dev < 1e-8,
        "energy drift not bounded: max rel dev {max_e_dev:e}"
    );
}

#[test]
fn coincident_bodies_eps_zero_is_nan_not_panic() {
    // BUG (documented, not fixed here): with eps = 0 and r = 0 exactly,
    // force.rs computes dist2 = 0, inv = 1 / (0 * sqrt(0)) = inf, then
    // d * (G*m*inf) = 0 * inf = NaN. There is no zero-distance guard, so
    // both accelerations come back NaN (the call itself does not panic).
    let mut a = Body::new(BodyId(1), "a", Kind::Other, 1.0e24, 1.0e3);
    let mut b = Body::new(BodyId(2), "b", Kind::Other, 2.0e24, 1.0e3);
    a.position = Vec3d::new(1.0e6, -2.0e6, 3.0e6);
    b.position = a.position; // r = 0 exactly
    a.velocity = Vec3d::new(10.0, 0.0, 0.0);
    b.velocity = Vec3d::new(-10.0, 0.0, 0.0);
    let bodies = [a, b];
    let acc = compute_accelerations(&bodies, 0.0); // must not panic
    assert!(acc[0].is_nan(), "expected NaN (0*inf), got {:?}", acc[0]);
    assert!(acc[1].is_nan(), "expected NaN (0*inf), got {:?}", acc[1]);
    // The softened-potential diagnostic is likewise singular at eps=r=0.
    assert_eq!(potential_energy(&bodies, 0.0), f64::NEG_INFINITY);
}

#[test]
fn coincident_bodies_softened_force_is_finite_and_zero() {
    // eps > 0 at r = 0: inv is finite (1/eps^3) but d = 0, so the
    // softened force is exactly zero -- finite, unlike the eps = 0 case.
    let mut a = Body::new(BodyId(1), "a", Kind::Other, 1.0e24, 1.0e3);
    let mut b = Body::new(BodyId(2), "b", Kind::Other, 2.0e24, 1.0e3);
    a.position = Vec3d::new(1.0e6, 0.0, 0.0);
    b.position = a.position;
    let bodies = [a, b];
    let acc = compute_accelerations(&bodies, 1.0e6);
    assert_eq!(acc[0], Vec3d::ZERO);
    assert_eq!(acc[1], Vec3d::ZERO);
    // Softened potential at coincidence is finite: -G*m1*m2/eps.
    let u = potential_energy(&bodies, 1.0e6);
    assert!((u + G * 1.0e24 * 2.0e24 / 1.0e6).abs() / (G * 1.0e24 * 2.0e24 / 1.0e6) < 1e-14);
}

#[test]
fn softened_force_matches_analytic_and_peaks_at_eps() {
    // |a(r)| = G*m*r / (r^2 + eps^2)^(3/2). Test particle vs fixed heavy
    // body, both directions, including r = 0.1*eps and r >> eps.
    let eps = 1.0e6;
    let m_heavy = 1.0e30;
    for &r in &[0.1 * eps, eps, 10.0 * eps, 1.0e4 * eps] {
        let heavy = Body::new(BodyId(1), "heavy", Kind::Star, m_heavy, 1.0);
        let mut test = Body::new(BodyId(2), "test", Kind::Planet, 1.0, 1.0);
        test.position = Vec3d::new(r, 0.0, 0.0);
        let acc = compute_accelerations(&[heavy, test], eps);
        let expected = G * m_heavy * r / (r * r + eps * eps).powf(1.5);
        assert!(
            (acc[1].x + expected).abs() / expected < 1e-14,
            "r={r:e}: {} vs -{expected}",
            acc[1].x
        );
        assert_eq!(acc[1].y, 0.0);
        // Heavy body: acceleration toward test, scaled by test mass.
        let expected_heavy = G * 1.0 * r / (r * r + eps * eps).powf(1.5);
        assert!(
            (acc[0].x - expected_heavy).abs() / expected_heavy < 1e-14,
            "r={r:e} heavy"
        );
    }
    // Peak location: d/dr [r/(r^2+eps^2)^(3/2)] = 0 gives eps^2 - 2r^2 = 0,
    // i.e. the true maximum is at r = eps/sqrt(2), NOT at r = eps as
    // stated in the brief (§3, §9.6). The value at r = eps,
    // G*m/(2^(3/2)*eps^2), is correct, but it is ~9% below the true peak
    // (~0.385*G*m/eps^2 at eps/sqrt(2) vs 0.354*G*m/eps^2 at eps).
    // force.rs implements the formula correctly; this is a brief
    // inaccuracy, not a code bug. Assert the true peak.
    let magnitude_at = |r: f64| {
        let heavy = Body::new(BodyId(1), "heavy", Kind::Star, m_heavy, 1.0);
        let mut test = Body::new(BodyId(2), "test", Kind::Planet, 1.0, 1.0);
        test.position = Vec3d::new(r, 0.0, 0.0);
        compute_accelerations(&[heavy, test], eps)[1].length()
    };
    let r_peak = eps / 2.0f64.sqrt();
    let expected_peak = G * m_heavy * r_peak / (r_peak * r_peak + eps * eps).powf(1.5);
    assert!((magnitude_at(r_peak) - expected_peak).abs() / expected_peak < 1e-14);
    assert!(magnitude_at(r_peak) > magnitude_at(eps));
    assert!(magnitude_at(r_peak) > magnitude_at(0.5 * eps));
    assert!(magnitude_at(r_peak) > magnitude_at(2.0 * eps));
    // The brief's quoted value at r = eps itself is still correct.
    let at_eps = G * m_heavy / (2.0f64.sqrt().powi(3) * eps * eps);
    assert!((magnitude_at(eps) - at_eps).abs() / at_eps < 1e-14);
    // eps = 0 at finite r recovers the Newtonian value.
    let heavy = Body::new(BodyId(1), "heavy", Kind::Star, m_heavy, 1.0);
    let mut test = Body::new(BodyId(2), "test", Kind::Planet, 1.0, 1.0);
    test.position = Vec3d::new(1.0e9, 0.0, 0.0);
    let acc = compute_accelerations(&[heavy, test], 0.0);
    assert!((acc[1].x + G * m_heavy / 1.0e18).abs() / (G * m_heavy / 1.0e18) < 1e-14);
}
