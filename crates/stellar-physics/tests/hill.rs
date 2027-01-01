//! Hill-stability suite: public `stellar_physics` API only.
//!
//! Hill radius of a planet of mass `m_p` at distance `a` from a star of
//! mass `M`:
//!
//! ```text
//!     r_H = a * (m_p / (3 M))^(1/3)
//! ```
//!
//! Inside `r_H` the planet's gravity dominates the star's tidal field;
//! prograde moons are empirically stable up to ~0.5 `r_H` (retrograde to
//! ~1.0 `r_H`). Outside `r_H` the star dominates and a planet-centred
//! circular orbit is not sustainable. These tests check that the
//! Yoshida-4 integrator reproduces that dichotomy instead of numerically
//! holding (or spuriously losing) a moon regardless of where it starts.
//!
//! All initial conditions are deterministic and built from vis-viva:
//! relative circular-orbit speeds `v^2 = G (m_a + m_b) (2/r - 1/a)`
//! with `r = a` for circular orbits, embedded in a barycentric frame by
//! subtracting the exact centre-of-mass position and velocity. No
//! hand-picked velocities.
//!
//! 1. Two Earth-mass planets on circular orbits at 3.0e8 m and 4.5e8 m
//!    around a 1.5e29 kg star (the task's "1.0 / 1.5 AU-like" pair on a
//!    real mass/distance scale), 100 outer orbits: no collision, energy
//!    drift < 1e-6, semi-major axes stable within 1%.
//! 2. Moon at 0.3 `r_H` (prograde) around an Earth-mass planet at
//!    1.0e10 m: stays bound for 200 moon orbits.
//! 3. Same system, moon at 1.2 `r_H`: must escape or collide within
//!    200 moon orbits. Observed outcome: escape within ~0.2 orbits
//!    (see the test body).

use std::f64::consts::PI;

use stellar_physics::{
    AccelCache, Body, BodyId, G, Integrator, Kind, StepConfig, Vec3d, potential_energy,
    step_yoshida4_cached,
};

const STAR_MASS: f64 = 1.5e29;
/// Kernel-test radius only: the mandated 3.0e8 m orbit must clear the
/// star's surface, so the star is given a compact 1.0e8 m radius.
const STAR_RADIUS: f64 = 1.0e8;
const EARTH_MASS: f64 = 6.0e24;
const EARTH_RADIUS: f64 = 6.4e6;
const MOON_MASS: f64 = 7.35e22;
const MOON_RADIUS: f64 = 1.74e6;

fn make_body(id: u64, name: &str, kind: Kind, mass: f64, radius: f64) -> Body {
    Body::new(BodyId(id), name, kind, mass, radius)
}

/// Circular-orbit relative speed for pair mass `m_a + m_b` at separation
/// `r`, from vis-viva with `a = r`.
fn circular_speed(m_a: f64, m_b: f64, r: f64) -> f64 {
    (G * (m_a + m_b) * (2.0 / r - 1.0 / r)).sqrt()
}

fn orbital_period(a: f64, m_a: f64, m_b: f64) -> f64 {
    2.0 * PI * (a.powi(3) / (G * (m_a + m_b))).sqrt()
}

/// Hill radius of `m_planet` at distance `a` from a star of `m_star`.
fn hill_radius(a: f64, m_planet: f64, m_star: f64) -> f64 {
    a * (m_planet / (3.0 * m_star)).cbrt()
}

fn total_energy(bodies: &[Body], eps: f64) -> f64 {
    bodies.iter().map(Body::kinetic_energy).sum::<f64>() + potential_energy(bodies, eps)
}

/// Specific orbital energy of body `j` relative to body `i` (J/kg).
/// Negative iff bound to `i` (ignoring third bodies).
fn rel_specific_energy(bodies: &[Body], i: usize, j: usize) -> f64 {
    let r = (bodies[j].position - bodies[i].position).length();
    let v = bodies[j].velocity - bodies[i].velocity;
    0.5 * v.length_squared() - G * (bodies[i].mass + bodies[j].mass) / r
}

/// Semi-major axis of the `i`-`j` relative orbit from its state, via
/// `1/a = 2/r - v^2 / mu`. Returns `f64::INFINITY` if unbound.
fn rel_semi_major_axis(bodies: &[Body], i: usize, j: usize) -> f64 {
    let r = (bodies[j].position - bodies[i].position).length();
    let v = bodies[j].velocity - bodies[i].velocity;
    let mu = G * (bodies[i].mass + bodies[j].mass);
    let inv_a = 2.0 / r - v.length_squared() / mu;
    if inv_a <= 0.0 {
        f64::INFINITY
    } else {
        1.0 / inv_a
    }
}

/// Shift all bodies so total momentum and COM position are exactly zero
/// (to roundoff). Relative positions/velocities are untouched.
fn recentre_to_com(bodies: &mut [Body]) {
    let m_tot: f64 = bodies.iter().map(|b| b.mass).sum();
    let r_com: Vec3d = bodies.iter().map(|b| b.position * b.mass).sum::<Vec3d>() / m_tot;
    let v_com: Vec3d = bodies.iter().map(|b| b.velocity * b.mass).sum::<Vec3d>() / m_tot;
    for b in bodies.iter_mut() {
        b.position -= r_com;
        b.velocity -= v_com;
    }
}

fn yoshida4_cfg() -> StepConfig {
    StepConfig {
        integrator: Integrator::Yoshida4,
        softening: 0.0,
        pn: false,
    }
}

fn assert_finite(bodies: &[Body], ctx: &str) {
    for b in bodies {
        assert!(
            b.position.is_finite() && b.velocity.is_finite(),
            "{ctx}: body {} non-finite pos={:?} vel={:?}",
            b.id.0,
            b.position,
            b.velocity
        );
    }
}

/// Smallest pairwise separation seen, and whether any pair has come
/// within the sum of its radii (a collision).
fn min_separation_and_collision(bodies: &[Body], min_seen: f64) -> (f64, bool) {
    let mut min_seen = min_seen;
    let mut collision = false;
    for i in 0..bodies.len() {
        for j in (i + 1)..bodies.len() {
            let d = (bodies[j].position - bodies[i].position).length();
            min_seen = min_seen.min(d);
            if d <= bodies[i].radius + bodies[j].radius {
                collision = true;
            }
        }
    }
    (min_seen, collision)
}

// ---------------------------------------------------------------------------
// 1. Two planets, 100 outer orbits
// ---------------------------------------------------------------------------

#[test]
fn two_planets_100_orbits_no_collision_energy_and_axes_stable() {
    const A1: f64 = 3.0e8;
    const A2: f64 = 4.5e8;
    const ORBITS: usize = 100;
    const STEPS_PER_ORBIT: usize = 500;

    // Star fixed at origin; planets on opposite sides of the star (phase
    // pi apart, the least encounter-prone phasing) with vis-viva
    // circular speeds for each planet-star pair. recentre_to_com then
    // puts the system in a barycentric frame without changing either
    // relative orbit.
    let v1 = circular_speed(STAR_MASS, EARTH_MASS, A1);
    let v2 = circular_speed(STAR_MASS, EARTH_MASS, A2);
    let star = make_body(1, "star", Kind::Star, STAR_MASS, STAR_RADIUS);
    let mut p1 = make_body(2, "planet-1", Kind::Planet, EARTH_MASS, EARTH_RADIUS);
    p1.position = Vec3d::new(A1, 0.0, 0.0);
    p1.velocity = Vec3d::new(0.0, v1, 0.0);
    let mut p2 = make_body(3, "planet-2", Kind::Planet, EARTH_MASS, EARTH_RADIUS);
    p2.position = Vec3d::new(-A2, 0.0, 0.0);
    p2.velocity = Vec3d::new(0.0, -v2, 0.0);
    let mut bodies = vec![star, p1, p2];
    recentre_to_com(&mut bodies);

    // Sanity: recentring preserved both relative separations.
    assert!((rel_semi_major_axis(&bodies, 0, 1) - A1).abs() / A1 < 1e-12);
    assert!((rel_semi_major_axis(&bodies, 0, 2) - A2).abs() / A2 < 1e-12);

    // Separation check: mutual Hill radius for the pair.
    let r_h_mutual = ((EARTH_MASS + EARTH_MASS) / (3.0 * STAR_MASS)).cbrt() * (A1 + A2) / 2.0;
    assert!(
        A2 - A1 > 3.0 * r_h_mutual,
        "test setup is not Hill-separated: d_a={} vs 3*R_H_mutual={}",
        A2 - A1,
        3.0 * r_h_mutual
    );

    let period2 = orbital_period(A2, STAR_MASS, EARTH_MASS);
    let dt = period2 / STEPS_PER_ORBIT as f64;
    let cfg = yoshida4_cfg();
    let e0 = total_energy(&bodies, 0.0);
    let a1_0 = rel_semi_major_axis(&bodies, 0, 1);
    let a2_0 = rel_semi_major_axis(&bodies, 0, 2);

    let mut cache = AccelCache::new();
    let mut min_sep = f64::INFINITY;
    let mut max_energy_rel_dev = 0.0f64;
    let mut max_a1_rel_dev = 0.0f64;
    let mut max_a2_rel_dev = 0.0f64;
    for _orbit in 0..ORBITS {
        for _ in 0..STEPS_PER_ORBIT {
            step_yoshida4_cached(&mut bodies, dt, &cfg, &mut cache);
            let (seen, collision) = min_separation_and_collision(&bodies, min_sep);
            min_sep = seen;
            assert!(!collision, "collision detected at orbit {_orbit}");
        }
        assert_finite(&bodies, "two-planet run");
        max_energy_rel_dev =
            max_energy_rel_dev.max((total_energy(&bodies, 0.0) - e0).abs() / e0.abs());
        max_a1_rel_dev =
            max_a1_rel_dev.max((rel_semi_major_axis(&bodies, 0, 1) - a1_0).abs() / a1_0);
        max_a2_rel_dev =
            max_a2_rel_dev.max((rel_semi_major_axis(&bodies, 0, 2) - a2_0).abs() / a2_0);
    }

    eprintln!(
        "two planets: max energy rel dev {max_energy_rel_dev:.3e}, \
         max a1 dev {max_a1_rel_dev:.3e}, max a2 dev {max_a2_rel_dev:.3e}, \
         min separation {min_sep:.3e} m (radii sum {:.3e} m)",
        2.0 * EARTH_RADIUS
    );
    assert!(
        max_energy_rel_dev < 1e-6,
        "energy drift over {ORBITS} outer orbits: max rel dev {max_energy_rel_dev:.3e}"
    );
    assert!(
        max_a1_rel_dev < 0.01,
        "inner semi-major axis unstable: max rel dev {max_a1_rel_dev:.3e}"
    );
    assert!(
        max_a2_rel_dev < 0.01,
        "outer semi-major axis unstable: max rel dev {max_a2_rel_dev:.3e}"
    );
    assert!(
        min_sep > 2.0 * EARTH_RADIUS,
        "planets approached to {min_sep} m (radii sum {})",
        2.0 * EARTH_RADIUS
    );
}

// ---------------------------------------------------------------------------
// Planet + moon, shared setup
// ---------------------------------------------------------------------------

/// Star + Earth-mass planet at `a_planet` + Moon-mass moon at
/// `moon_fraction * r_H` from the planet, prograde (same sense of
/// motion as the planet about the star). Relative planet-star and
/// moon-planet speeds are vis-viva circular; the star frame is then
/// shifted to the barycentric frame.
fn planet_moon_system(a_planet: f64, moon_fraction: f64) -> (Vec<Body>, f64, f64) {
    let r_h = hill_radius(a_planet, EARTH_MASS, STAR_MASS);
    let d = moon_fraction * r_h;
    let v_p = circular_speed(STAR_MASS, EARTH_MASS, a_planet);
    let v_m = circular_speed(EARTH_MASS, MOON_MASS, d);
    let star = make_body(1, "star", Kind::Star, STAR_MASS, STAR_RADIUS);
    let mut planet = make_body(2, "planet", Kind::Planet, EARTH_MASS, EARTH_RADIUS);
    planet.position = Vec3d::new(a_planet, 0.0, 0.0);
    planet.velocity = Vec3d::new(0.0, v_p, 0.0);
    let mut moon = make_body(3, "moon", Kind::Moon, MOON_MASS, MOON_RADIUS);
    // Prograde: moon ahead of the planet along +x, moving +y relative
    // to the planet, same sense as the planet's orbit.
    moon.position = Vec3d::new(a_planet + d, 0.0, 0.0);
    moon.velocity = Vec3d::new(0.0, v_p + v_m, 0.0);
    let mut bodies = vec![star, planet, moon];
    recentre_to_com(&mut bodies);
    let moon_period = orbital_period(d, EARTH_MASS, MOON_MASS);
    (bodies, r_h, moon_period)
}

#[test]
fn moon_inside_hill_sphere_stays_bound_200_orbits() {
    const A_PLANET: f64 = 1.0e10;
    const MOON_FRACTION: f64 = 0.3;
    const MOON_ORBITS: usize = 200;
    const STEPS_PER_ORBIT: usize = 200;

    let (mut bodies, r_h, moon_period) = planet_moon_system(A_PLANET, MOON_FRACTION);
    let d0 = (bodies[2].position - bodies[1].position).length();
    assert!(
        (d0 - MOON_FRACTION * r_h).abs() / r_h < 1e-12,
        "d0 = {d0}, r_H = {r_h}"
    );
    assert!(
        d0 > EARTH_RADIUS + MOON_RADIUS,
        "moon starts inside the planet: d0 = {d0}"
    );
    let a_moon_0 = rel_semi_major_axis(&bodies, 1, 2);
    assert!(
        (a_moon_0 - d0).abs() / d0 < 1e-12,
        "initial moon orbit not circular"
    );

    let dt = moon_period / STEPS_PER_ORBIT as f64;
    let cfg = yoshida4_cfg();
    let mut cache = AccelCache::new();
    let mut min_sep = f64::INFINITY;
    let mut max_a_rel_dev = 0.0f64;
    for orbit in 0..MOON_ORBITS {
        for _ in 0..STEPS_PER_ORBIT {
            step_yoshida4_cached(&mut bodies, dt, &cfg, &mut cache);
            let (seen, collision) = min_separation_and_collision(&bodies, min_sep);
            min_sep = seen;
            assert!(!collision, "collision at moon orbit {orbit}");
        }
        assert_finite(&bodies, "inside-Hill moon run");
        // Bound check each moon orbit: negative planet-relative
        // specific energy, separation still inside the Hill sphere.
        let eps = rel_specific_energy(&bodies, 1, 2);
        assert!(
            eps < 0.0,
            "moon unbound from planet at orbit {orbit}: specific energy {eps}"
        );
        let sep = (bodies[2].position - bodies[1].position).length();
        assert!(
            sep < r_h,
            "moon left the Hill sphere at orbit {orbit}: sep {sep} >= r_H {r_h}"
        );
        max_a_rel_dev =
            max_a_rel_dev.max((rel_semi_major_axis(&bodies, 1, 2) - a_moon_0).abs() / a_moon_0);
    }

    let final_sep = (bodies[2].position - bodies[1].position).length();
    eprintln!(
        "inside-Hill moon: final sep {final_sep:.3e} m (r_H {r_h:.3e}, initial {:.3e}), \
         max a_moon rel dev {max_a_rel_dev:.3e}, min pair separation {min_sep:.3e} m",
        MOON_FRACTION * r_h
    );
    assert!(
        max_a_rel_dev < 0.20,
        "moon semi-major axis wandered: max rel dev {max_a_rel_dev:.3e}"
    );
}

#[test]
fn moon_outside_hill_sphere_escapes_or_collides() {
    // Observed outcome (Yoshida-4, dt = moon period/200): ESCAPE, not
    // collision. The planet-relative specific energy crosses zero
    // within ~0.15 moon orbits and stays positive; separation grows
    // monotonically from 1.2 r_H through 3.0 r_H by 0.25 orbits to
    // ~42 r_H by 1 orbit, after which the moon is effectively on a
    // star-centred orbit. The assertion is outcome-agnostic -- escape
    // (separation beyond 2.5 r_H, an unambiguous loss of the planet)
    // or a physical collision both prove the Hill criterion has
    // teeth, while a moon that stayed within 2.5 r_H for 200 orbits
    // would show it does not. The 2.5 r_H threshold (not just
    // energy >= 0, which the moon starts satisfying almost
    // immediately because it starts outside r_H) avoids any claim
    // based on a transient energy fluctuation.
    const A_PLANET: f64 = 1.0e10;
    const MOON_FRACTION: f64 = 1.2;
    const MOON_ORBITS: usize = 200;
    const STEPS_PER_ORBIT: usize = 200;

    let (mut bodies, r_h, moon_period) = planet_moon_system(A_PLANET, MOON_FRACTION);
    let d0 = (bodies[2].position - bodies[1].position).length();
    assert!(
        (d0 - MOON_FRACTION * r_h).abs() / r_h < 1e-12,
        "d0 = {d0}, r_H = {r_h}"
    );

    let dt = moon_period / STEPS_PER_ORBIT as f64;
    let cfg = yoshida4_cfg();
    let mut cache = AccelCache::new();
    let mut outcome: Option<(&str, usize)> = None; // (kind, elapsed steps)
    let mut elapsed = 0usize;
    'run: for orbit in 0..MOON_ORBITS {
        for _ in 0..STEPS_PER_ORBIT {
            step_yoshida4_cached(&mut bodies, dt, &cfg, &mut cache);
            elapsed += 1;
            assert_finite(&bodies, "outside-Hill moon run");
            // Collision with any body (planet or star).
            for i in 0..bodies.len() {
                for j in (i + 1)..bodies.len() {
                    if (bodies[j].position - bodies[i].position).length()
                        <= bodies[i].radius + bodies[j].radius
                    {
                        outcome = Some(("collision", elapsed));
                        break 'run;
                    }
                }
            }
            let sep = (bodies[2].position - bodies[1].position).length();
            if sep > 2.5 * r_h {
                outcome = Some(("escape", elapsed));
                break 'run;
            }
            let _ = orbit;
        }
    }

    let (kind, steps) = outcome.unwrap_or_else(|| {
        panic!(
            "moon at 1.2 r_H neither escaped nor collided in {MOON_ORBITS} moon orbits \
             (final planet-moon sep {:.3e} m vs r_H {r_h:.3e})",
            (bodies[2].position - bodies[1].position).length()
        )
    });
    eprintln!(
        "outside-Hill moon: {kind} after {steps} steps ({:.1} moon orbits, dt {dt:.3e} s)",
        steps as f64 / STEPS_PER_ORBIT as f64
    );
}
