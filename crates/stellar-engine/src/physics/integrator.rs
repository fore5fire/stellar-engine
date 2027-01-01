//! Fourth-order Yoshida composition of leapfrog (Yoshida 1990).
//!
//! Leapfrog (kick-drift-kick) is 2nd order and symplectic. Composing three
//! leapfrog steps with weights `w1, w0, w1` (where `w0 = -2^(1/3) * w1` and
//! `w1 = 1 / (2 - 2^(1/3))`) cancels the leading error term, giving a
//! 4th-order symplectic integrator that conserves energy without secular
//! drift. Coefficients verified against Yoshida (1990) and standard
//! references; the research brief in `docs/research/integrator.md` confirms
//! them and will be the source of truth if this ever disagrees.
//!
//! Production form (§2.2 of the brief): merging the adjacent half-kicks of
//! the three constituent leapfrogs gives 4 kicks and 3 drifts, with only
//! **3 new force evaluations per step** when the acceleration at the final
//! position is cached from the previous step's final kick. The negative
//! middle drift (`w0 < 0`) is intentional — it steps backwards in time for
//! that sub-drift and is a feature of every such composition, not a bug.
//!
//! External accelerations (ship thrust) are treated as an additional force
//! and included in *every* kick, scaled by that kick's fraction, and are
//! consumed (zeroed) only after the whole step, so their total impulse over
//! a step is exactly `a_external * dt` (see brief §6). Only the *gravity*
//! acceleration is cached: `external_accel` is caller-supplied per step and
//! may change between steps, so it must never be part of the cache.

use super::{Body, Vec3d, force};
use serde::{Deserialize, Serialize};

/// Integrator flavour. `Leapfrog2` is the fallback; `Yoshida4` is default.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Integrator {
    #[default]
    Yoshida4,
    Leapfrog2,
}

/// Step configuration.
#[derive(Clone, Debug)]
pub struct StepConfig {
    pub integrator: Integrator,
    /// Plummer softening length, m. Should be <= smallest body radius.
    pub softening: f64,
}

impl Default for StepConfig {
    fn default() -> Self {
        Self {
            integrator: Integrator::default(),
            softening: 1.0,
        }
    }
}

/// Yoshida 4th-order weights: w1 = 1 / (2 - 2^(1/3)), w0 = -2^(1/3) * w1.
/// Precomputed literals (powf is not const); verified by `yoshida_weights` test.
const W1: f64 = 1.3512071919596578;
const W0: f64 = -1.7024143839193153;

/// Kick fractions in the expanded 4-kick / 3-drift form (brief §2.2):
/// first/last kick is `w1 / 2`, the two middle kicks are `(w1 + w0) / 2`.
/// Precomputed literals; verified against `W1`/`W0` in `yoshida_weights`.
const KICK1: f64 = 0.6756035959798289;
const KICK2: f64 = -0.1756035959798289;

/// Cache of gravity accelerations at a known position set, for reuse as the
/// first kick of the next step.
///
/// The cache stores only the gravity part of the acceleration (never
/// `external_accel`), plus the exact positions and softening the
/// accelerations were computed at. It is valid only while every body's
/// position is bitwise unchanged and the softening is unchanged; any
/// external mutation of positions (spawn, teleport, test setup) or a
/// softening change invalidates it and forces a fresh force evaluation.
/// The `O(N)` position check is negligible next to the `O(N^2)` force loop
/// it protects.
///
/// Callers taking many consecutive steps (e.g. [`super::PhysicsWorld`])
/// should keep one cache and step through [`step_yoshida4_cached`]; the
/// stateless [`step_yoshida4`] creates a fresh cache per call and therefore
/// pays one extra (cold-cache) force evaluation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccelCache {
    accel: Vec<Vec3d>,
    positions: Vec<Vec3d>,
    softening: f64,
}

impl AccelCache {
    /// An empty cache; the first step will evaluate forces once to fill it.
    pub fn new() -> Self {
        Self::default()
    }

    /// Discard any cached accelerations, forcing a fresh evaluation.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn is_valid_for(&self, bodies: &[Body], eps: f64) -> bool {
        self.softening == eps
            && self.accel.len() == bodies.len()
            && self.positions.len() == bodies.len()
            && self
                .positions
                .iter()
                .zip(bodies.iter())
                .all(|(pos, body)| *pos == body.position)
    }

    fn store(&mut self, bodies: &[Body], accel: Vec<Vec3d>, eps: f64) {
        self.positions = bodies.iter().map(|b| b.position).collect();
        self.accel = accel;
        self.softening = eps;
    }

    /// Populate the cache from the current positions if it is not valid.
    fn ensure(&mut self, bodies: &[Body], eps: f64) {
        if !self.is_valid_for(bodies, eps) {
            let accel = force::compute_accelerations(bodies, eps);
            self.store(bodies, accel, eps);
        }
    }

    /// Take the cached accelerations, leaving the cache empty until the
    /// current step stores the final-kick accelerations.
    fn take_accel(&mut self) -> Vec<Vec3d> {
        std::mem::take(&mut self.accel)
    }
}

/// Advance all bodies by `dt` (seconds). Barycentric state is preserved by
/// construction (pairwise symmetric forces); callers may recentre after
/// spawning bodies. `external_accel` on each body is applied in every kick
/// and consumed (zeroed) after the step.
///
/// Stateless convenience wrapper: creates a fresh [`AccelCache`] per call,
/// so the first kick costs a cold-cache force evaluation (4 evaluations for
/// `Yoshida4`, 2 for `Leapfrog2`). Repeated stepping should use
/// [`step_yoshida4_cached`] with a persistent cache (3 evaluations per
/// `Yoshida4` step, 1 per `Leapfrog2` step in steady state).
pub fn step_yoshida4(bodies: &mut [Body], dt: f64, config: &StepConfig) {
    let mut cache = AccelCache::new();
    step_yoshida4_cached(bodies, dt, config, &mut cache);
}

/// Advance all bodies by `dt` (seconds) reusing `cache` for the first kick.
///
/// Dispatches on `config.integrator`. In steady state (cache valid on entry,
/// as after a previous call with unchanged softening and no external
/// position mutation) `Yoshida4` performs exactly 3 new force evaluations
/// and `Leapfrog2` exactly 1. A cold or invalidated cache costs one extra
/// evaluation up front. The final kick's accelerations are stored in `cache`
/// for the next step. `external_accel` is applied in every kick and zeroed
/// after the step.
pub fn step_yoshida4_cached(
    bodies: &mut [Body],
    dt: f64,
    config: &StepConfig,
    cache: &mut AccelCache,
) {
    match config.integrator {
        Integrator::Leapfrog2 => leapfrog_cached(bodies, dt, config.softening, cache),
        Integrator::Yoshida4 => yoshida4_cached(bodies, dt, config.softening, cache),
    }
}

/// Production 4-kick / 3-drift Yoshida step (brief §2.2):
///
/// ```text
/// kick (w1/2) -> drift (w1) -> kick ((w1+w0)/2) -> drift (w0)
/// -> kick ((w1+w0)/2) -> drift (w1) -> kick (w1/2)
/// ```
fn yoshida4_cached(bodies: &mut [Body], dt: f64, eps: f64, cache: &mut AccelCache) {
    // First kick reuses the previous step's final-kick acceleration.
    cache.ensure(bodies, eps);
    let first = cache.take_accel();
    kick(bodies, &first, KICK1, dt);

    drift(bodies, W1, dt);
    let acc = force::compute_accelerations(bodies, eps);
    kick(bodies, &acc, KICK2, dt);

    drift(bodies, W0, dt); // negative: intentional, see module docs
    let acc = force::compute_accelerations(bodies, eps);
    kick(bodies, &acc, KICK2, dt);

    drift(bodies, W1, dt);
    let acc = force::compute_accelerations(bodies, eps);
    kick(bodies, &acc, KICK1, dt);

    // The final acceleration is at the new positions: cache it for the
    // next step's first kick.
    cache.store(bodies, acc, eps);
    consume_external(bodies);
}

/// Single kick-drift-kick leapfrog step, with the same first-kick caching
/// as the Yoshida path: 1 new force evaluation per step in steady state.
fn leapfrog_cached(bodies: &mut [Body], dt: f64, eps: f64, cache: &mut AccelCache) {
    cache.ensure(bodies, eps);
    let first = cache.take_accel();
    kick(bodies, &first, 0.5, dt);

    drift(bodies, 1.0, dt);
    let acc = force::compute_accelerations(bodies, eps);
    kick(bodies, &acc, 0.5, dt);

    cache.store(bodies, acc, eps);
    consume_external(bodies);
}

/// Kick: `v += (a_gravity + a_external) * fraction * dt`.
fn kick(bodies: &mut [Body], accel: &[Vec3d], fraction: f64, dt: f64) {
    let scale = fraction * dt;
    for (body, a) in bodies.iter_mut().zip(accel.iter()) {
        body.velocity += (*a + body.external_accel) * scale;
    }
}

/// Drift: `x += v * fraction * dt`.
fn drift(bodies: &mut [Body], fraction: f64, dt: f64) {
    let scale = fraction * dt;
    for body in bodies.iter_mut() {
        body.position += body.velocity * scale;
    }
}

/// External forces are instantaneous; consume them after a full step.
fn consume_external(bodies: &mut [Body]) {
    for body in bodies.iter_mut() {
        body.external_accel = Vec3d::ZERO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{BodyId, Kind};
    use std::f64::consts::PI;

    fn two_body() -> Vec<Body> {
        // Central mass + test particle in a circular orbit, r = 1e9 m.
        let m = 2.0e30;
        let r = 1.0e9;
        let v = (crate::physics::G * m / r).sqrt();
        vec![
            Body::new(BodyId(1), "star", Kind::Star, m, 1.0e7),
            Body::new(BodyId(2), "planet", Kind::Planet, 1.0, 1.0e6),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut b)| {
            if i == 0 {
                // Keep barycentre at origin: star recoils slightly.
                b.position = Vec3d::new(-r * 1.0 / 2.0e30, 0.0, 0.0);
                b.velocity = Vec3d::new(0.0, -v * 1.0 / 2.0e30, 0.0);
            } else {
                b.position = Vec3d::new(r * (1.0 - 1.0 / 2.0e30), 0.0, 0.0);
                b.velocity = Vec3d::new(0.0, v, 0.0);
            }
            b
        })
        .collect()
    }

    /// Barycentric two-body orbit at periapsis with eccentricity `e` and
    /// semi-major axis `a` (m), central mass `2e30` kg, test mass 1 kg.
    /// Returns (bodies, orbital period).
    fn eccentric_orbit(e: f64, a: f64) -> (Vec<Body>, f64) {
        let m_central = 2.0e30;
        let m_test = 1.0;
        let m_total = m_central + m_test;
        let r_peri = a * (1.0 - e);
        // Vis-viva at periapsis: v^2 = G*M_total*(2/r_peri - 1/a).
        let v_rel = (crate::physics::G * m_total * (2.0 / r_peri - 1.0 / a)).sqrt();
        let period = 2.0 * PI * (a.powi(3) / (crate::physics::G * m_total)).sqrt();
        let mut star = Body::new(BodyId(1), "star", Kind::Star, m_central, 1.0e7);
        star.position = Vec3d::new(-(m_test / m_total) * r_peri, 0.0, 0.0);
        star.velocity = Vec3d::new(0.0, -(m_test / m_total) * v_rel, 0.0);
        let mut planet = Body::new(BodyId(2), "planet", Kind::Planet, m_test, 1.0e6);
        planet.position = Vec3d::new((m_central / m_total) * r_peri, 0.0, 0.0);
        planet.velocity = Vec3d::new(0.0, (m_central / m_total) * v_rel, 0.0);
        (vec![star, planet], period)
    }

    fn total_energy(bodies: &[Body], eps: f64) -> f64 {
        bodies.iter().map(Body::kinetic_energy).sum::<f64>() + force::potential_energy(bodies, eps)
    }

    fn total_angular_momentum(bodies: &[Body]) -> Vec3d {
        bodies
            .iter()
            .map(|b| b.position.cross(b.velocity) * b.mass)
            .sum()
    }

    #[test]
    fn circular_orbit_keeps_radius_and_period() {
        let mut bodies = two_body();
        let m: f64 = bodies[0].mass;
        let r: f64 = 1.0e9;
        let period = 2.0 * PI * (r.powi(3) / (crate::physics::G * m)).sqrt();
        let cfg = StepConfig {
            softening: 0.0,
            ..Default::default()
        };
        let dt = period / 2000.0;
        let e0 = total_energy(&bodies, 0.0);
        let r0 = (bodies[1].position - bodies[0].position).length();
        for _ in 0..2000 {
            step_yoshida4(&mut bodies, dt, &cfg);
        }
        let r1 = (bodies[1].position - bodies[0].position).length();
        assert!((r1 - r0).abs() / r0 < 1e-6, "radius drift: {r0} -> {r1}");
        let e1 = total_energy(&bodies, 0.0);
        assert!(
            (e1 - e0).abs() / e0.abs() < 1e-8,
            "energy drift: {e0} -> {e1}"
        );
        // After one period the planet should be back near its start.
        let d = (bodies[1].position - Vec3d::new(r, 0.0, 0.0)).length();
        assert!(
            d / r < 1e-4,
            "not back at start after one period: {d} vs {r}"
        );
    }

    #[test]
    fn yoshida_weights() {
        let w1 = 1.0 / (2.0 - 2.0f64.powf(1.0 / 3.0));
        let w0 = -2.0f64.powf(1.0 / 3.0) * w1;
        assert!((W1 - w1).abs() < 1e-15, "{W1} vs {w1}");
        assert!((W0 - w0).abs() < 1e-15, "{W0} vs {w0}");
        assert!((2.0 * W1 + W0 - 1.0).abs() < 1e-15, "weights must sum to 1");
        // Expanded 4-kick / 3-drift fractions (brief §2.2).
        assert!((KICK1 - W1 / 2.0).abs() < 1e-15, "{KICK1} vs W1/2");
        assert!(
            (KICK2 - (W1 + W0) / 2.0).abs() < 1e-15,
            "{KICK2} vs (W1+W0)/2"
        );
        assert!(
            (2.0 * KICK1 + 2.0 * KICK2 - 1.0).abs() < 1e-15,
            "kick fractions must sum to 1"
        );
        assert!(
            (W1 + W0 + W1 - 1.0).abs() < 1e-15,
            "drift fractions must sum to 1"
        );
    }

    #[test]
    fn momentum_is_conserved() {
        let mut bodies = two_body();
        let cfg = StepConfig {
            softening: 0.0,
            ..Default::default()
        };
        let p0: Vec3d = bodies.iter().map(|b| b.velocity * b.mass).sum();
        for _ in 0..500 {
            step_yoshida4(&mut bodies, 1.0e4, &cfg);
        }
        let p1: Vec3d = bodies.iter().map(|b| b.velocity * b.mass).sum();
        assert!(p1.distance(p0) < 1e-3, "momentum drift: {p0} -> {p1}");
    }

    #[test]
    fn eccentric_orbit_energy_and_angular_momentum_bounded() {
        // e = 0.5, 200 periods at 500 steps/period (100k steps, cached
        // path). Energy must stay bounded (symplectic shadow Hamiltonian),
        // not drift secularly; angular momentum is conserved to rounding
        // by the central, pair-symmetric kicks. Bound is on the *max*
        // deviation over the whole run, sampled once per period.
        let (mut bodies, period) = eccentric_orbit(0.5, 1.0e9);
        let cfg = StepConfig {
            softening: 0.0,
            ..Default::default()
        };
        let dt = period / 500.0;
        let e0 = total_energy(&bodies, 0.0);
        let l0 = total_angular_momentum(&bodies);
        let mut max_e_rel = 0.0f64;
        let mut max_l_rel = 0.0f64;
        let mut cache = AccelCache::new();
        for _ in 0..200 {
            for _ in 0..500 {
                step_yoshida4_cached(&mut bodies, dt, &cfg, &mut cache);
            }
            max_e_rel = max_e_rel.max((total_energy(&bodies, 0.0) - e0).abs() / e0.abs());
            max_l_rel = max_l_rel.max(total_angular_momentum(&bodies).distance(l0) / l0.length());
        }
        assert!(
            max_e_rel < 1e-6,
            "eccentric energy not bounded over 200 periods: max rel dev {max_e_rel:.3e}"
        );
        assert!(
            max_l_rel < 1e-10,
            "eccentric angular momentum drift: max rel dev {max_l_rel:.3e}"
        );
    }

    #[test]
    fn figure8_returns_after_one_period() {
        // Chenciner-Montgomery figure-8 (brief §9.4), in units where the
        // dynamics is scale-free: choose m = 1/G so G*m = 1, positions and
        // velocities as tabulated, period 6.325913037... A return within
        // 1e-3 (in these units, i.e. relative to the O(1) separation scale)
        // catches sign/order errors in the pair loop that two-body tests
        // miss. eps = 0 and dt = period/2000 as specified in the brief.
        let m = 1.0 / crate::physics::G;
        let v1 = Vec3d::new(0.4662036850, 0.4323657300, 0.0);
        let make = |id: u64, pos: Vec3d, vel: Vec3d| {
            let mut b = Body::new(BodyId(id), "body", Kind::Other, m, 0.0);
            b.position = pos;
            b.velocity = vel;
            b
        };
        // Bodies 1 and 2 share the same velocity; body 3 moves at
        // -2*v1, so total momentum is zero.
        let mut bodies = vec![
            make(1, Vec3d::new(0.97000436, -0.24308753, 0.0), v1),
            make(2, Vec3d::new(-0.97000436, 0.24308753, 0.0), v1),
            make(3, Vec3d::ZERO, -2.0 * v1),
        ];
        let initial: Vec<Vec3d> = bodies.iter().map(|b| b.position).collect();
        let period = 6.325913037063091;
        let dt = period / 2000.0;
        let cfg = StepConfig {
            softening: 0.0,
            ..Default::default()
        };
        for _ in 0..2000 {
            step_yoshida4(&mut bodies, dt, &cfg);
        }
        for (body, start) in bodies.iter().zip(initial.iter()) {
            let d = (body.position - *start).length();
            assert!(
                d < 1e-3,
                "figure-8 body {} did not return: distance {d:.3e} from start",
                body.id.0
            );
        }
    }

    #[test]
    fn thrust_applied_in_every_kick_and_consumed() {
        // Single body: no gravity. The total velocity change over a step
        // must be exactly a_ext * dt for both integrators, which only
        // holds if the external acceleration is applied in every kick
        // (kick fractions sum to 1) and not consumed between kicks.
        for integrator in [Integrator::Yoshida4, Integrator::Leapfrog2] {
            let mut bodies = vec![Body::new(BodyId(1), "ship", Kind::Ship, 10.0, 1.0)];
            bodies[0].velocity = Vec3d::new(1.0, 2.0, 3.0);
            bodies[0].external_accel = Vec3d::new(2.0, -1.0, 0.5);
            let cfg = StepConfig {
                integrator,
                softening: 0.0,
            };
            step_yoshida4(&mut bodies, 10.0, &cfg);
            let body = &bodies[0];
            let expected = Vec3d::new(21.0, -8.0, 8.0);
            assert!(
                body.velocity.distance(expected) < 1e-12,
                "{integrator:?}: velocity {} vs expected {expected}",
                body.velocity
            );
            assert_eq!(
                body.external_accel,
                Vec3d::ZERO,
                "{integrator:?}: external_accel not consumed"
            );
        }
    }

    #[test]
    fn cached_step_matches_uncached_bitwise() {
        // A persistent cache must be a pure optimisation: reusing the
        // final-kick acceleration gives exactly the same arithmetic as
        // recomputing it. Covers both integrator flavours.
        for integrator in [Integrator::Yoshida4, Integrator::Leapfrog2] {
            let period = 2.0 * PI * ((1.0e9f64).powi(3) / (crate::physics::G * 2.0e30)).sqrt();
            let dt = period / 200.0;
            let cfg = StepConfig {
                integrator,
                softening: 0.0,
            };
            let mut cached_bodies = two_body();
            let mut uncached_bodies = two_body();
            let mut cache = AccelCache::new();
            for _ in 0..200 {
                step_yoshida4_cached(&mut cached_bodies, dt, &cfg, &mut cache);
                step_yoshida4(&mut uncached_bodies, dt, &cfg);
            }
            for (c, u) in cached_bodies.iter().zip(uncached_bodies.iter()) {
                assert_eq!(c.position, u.position, "{integrator:?} position mismatch");
                assert_eq!(c.velocity, u.velocity, "{integrator:?} velocity mismatch");
            }
        }
    }

    #[test]
    fn cache_invalidated_by_external_position_change() {
        // Mutating a position between steps must not reuse stale cached
        // accelerations: the next cached step must match a fresh step from
        // the same mutated state.
        let period = 2.0 * PI * ((1.0e9f64).powi(3) / (crate::physics::G * 2.0e30)).sqrt();
        let dt = period / 200.0;
        let cfg = StepConfig {
            softening: 0.0,
            ..Default::default()
        };
        let mut cached_bodies = two_body();
        let mut cache = AccelCache::new();
        for _ in 0..10 {
            step_yoshida4_cached(&mut cached_bodies, dt, &cfg, &mut cache);
        }
        cached_bodies[1].position += Vec3d::new(1.0e6, 0.0, 0.0);
        let mut reference = cached_bodies.clone();
        step_yoshida4_cached(&mut cached_bodies, dt, &cfg, &mut cache);
        step_yoshida4(&mut reference, dt, &cfg);
        for (c, r) in cached_bodies.iter().zip(reference.iter()) {
            assert_eq!(c.position, r.position, "stale cache used after mutation");
            assert_eq!(c.velocity, r.velocity, "stale cache used after mutation");
        }
    }
}
