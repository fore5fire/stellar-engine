//! Direct O(N^2) gravitational force evaluation with Plummer softening.
//!
//! Softening `eps` prevents the singularity when two bodies pass within one
//! another's radius. Default: a fraction of the smallest body radius in the
//! system (set by the caller via `StepConfig`). Pairwise symmetric loop so
//! total momentum is conserved to roundoff; accelerations are accumulated
//! with plain f64 addition — at N ~ 250 the error is negligible, and the
//! research brief (`docs/research/integrator.md`) will confirm whether
//! compensated summation is needed when N grows.

use super::{G, Vec3d};
use crate::physics::Body;

/// Compute gravitational accelerations for all bodies. Returns a `Vec`
/// aligned with `bodies`. External accelerations (thrust) are *not* included
/// here; the integrator adds them.
pub fn compute_accelerations(bodies: &[Body], eps: f64) -> Vec<Vec3d> {
    let n = bodies.len();
    let mut acc = vec![Vec3d::ZERO; n];
    let eps2 = eps * eps;
    for i in 0..n {
        let bi = &bodies[i];
        for j in (i + 1)..n {
            let bj = &bodies[j];
            let d = bj.position - bi.position;
            let dist2 = d.length_squared() + eps2;
            // a_i += G m_j d / (r^2+eps^2)^(3/2); a_j -= G m_i d / ...
            let inv = 1.0 / (dist2 * dist2.sqrt());
            let si = G * bj.mass * inv;
            let sj = G * bi.mass * inv;
            acc[i] += d * si;
            acc[j] -= d * sj;
        }
    }
    acc
}

/// Total potential energy with Plummer softening, J.
pub fn potential_energy(bodies: &[Body], eps: f64) -> f64 {
    let mut u = 0.0;
    let eps2 = eps * eps;
    for i in 0..bodies.len() {
        for j in (i + 1)..bodies.len() {
            let d = (bodies[j].position - bodies[i].position).length_squared() + eps2;
            u -= G * bodies[i].mass * bodies[j].mass / d.sqrt();
        }
    }
    u
}
