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
//! External accelerations (ship thrust) are treated as an additional force
//! and included in each kick.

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

/// Advance all bodies by `dt` (seconds). Barycentric state is preserved by
/// construction (pairwise symmetric forces); callers may recentre after
/// spawning bodies. `external_accel` on each body is consumed and zeroed.
pub fn step_yoshida4(bodies: &mut [Body], dt: f64, config: &StepConfig) {
    match config.integrator {
        Integrator::Leapfrog2 => leapfrog(bodies, dt, config.softening),
        Integrator::Yoshida4 => {
            leapfrog(bodies, W1 * dt, config.softening);
            leapfrog(bodies, W0 * dt, config.softening);
            leapfrog(bodies, W1 * dt, config.softening);
        }
    }
}

/// Single kick-drift-kick leapfrog step.
fn leapfrog(bodies: &mut [Body], dt: f64, eps: f64) {
    // Kick: v += 0.5 dt (a_gravity + a_external)
    let acc = force::compute_accelerations(bodies, eps);
    for (body, a) in bodies.iter_mut().zip(acc.iter()) {
        body.velocity += (a + body.external_accel) * (0.5 * dt);
    }
    // Drift: x += dt v
    for body in bodies.iter_mut() {
        body.position += body.velocity * dt;
    }
    // Kick: v += 0.5 dt (a_gravity(new x) + a_external)
    let acc = force::compute_accelerations(bodies, eps);
    for (body, a) in bodies.iter_mut().zip(acc.iter()) {
        body.velocity += (a + body.external_accel) * (0.5 * dt);
    }
    // External forces are instantaneous; consume them.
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

    fn total_energy(bodies: &[Body]) -> f64 {
        bodies.iter().map(Body::kinetic_energy).sum::<f64>()
            + force::potential_energy(bodies, 0.0)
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
        let e0 = total_energy(&bodies);
        let r0 = (bodies[1].position - bodies[0].position).length();
        for _ in 0..2000 {
            step_yoshida4(&mut bodies, dt, &cfg);
        }
        let r1 = (bodies[1].position - bodies[0].position).length();
        assert!((r1 - r0).abs() / r0 < 1e-6, "radius drift: {r0} -> {r1}");
        let e1 = total_energy(&bodies);
        assert!((e1 - e0).abs() / e0.abs() < 1e-8, "energy drift: {e0} -> {e1}");
        // After one period the planet should be back near its start.
        let d = (bodies[1].position - Vec3d::new(r, 0.0, 0.0)).length();
        assert!(d / r < 1e-4, "not back at start after one period: {d} vs {r}");
    }

    #[test]
    fn yoshida_weights() {
        let w1 = 1.0 / (2.0 - 2.0f64.powf(1.0 / 3.0));
        let w0 = -2.0f64.powf(1.0 / 3.0) * w1;
        assert!((W1 - w1).abs() < 1e-15, "{W1} vs {w1}");
        assert!((W0 - w0).abs() < 1e-15, "{W0} vs {w0}");
        assert!((2.0 * W1 + W0 - 1.0).abs() < 1e-15, "weights must sum to 1");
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
}
