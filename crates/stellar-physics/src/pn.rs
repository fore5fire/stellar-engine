//! First post-Newtonian (1PN) gravity as a perturbation kick.
//!
//! This module implements the harmonic-gauge Einstein-Infeld-Hoffmann
//! (EIH) pair formula of Blanchet (2001, Eq. 3; Poisson & Will 2014),
//! for non-spinning point masses in the weak-field, slow-motion
//! regime `GM / (r c^2) << 1`, `v << c`. See
//! `docs/research/relativistic.md` §1.
//!
//! For body `i`, summed over `j != i`, with `d = x_i - x_j`,
//! `r = |d|`, `n = d / r`, `v_ij = v_i - v_j`:
//!
//! ```text
//! a_i = a_N,i + (1 / c^2) * A_1PN,i
//!
//! A_1PN,i = sum_{j != i} {
//!     [ 5 G^2 m_i m_j / r^3 + 4 G^2 m_j^2 / r^3
//!       + (G m_j / r^2) * ( 3/2 (n . v_j)^2 - v_i^2
//!                           + 4 v_i . v_j - 2 v_j^2 ) ] * n
//!     + (G m_j / r^2) * (4 n . v_i - 3 n . v_j) * v_ij
//! }
//! ```
//!
//! [`compute_pn_accelerations`] returns **only the 1PN correction**
//! `(1 / c^2) * A_1PN,i`, never the Newtonian term: it is a
//! perturbation to be applied on top of the Newtonian kick, not a
//! replacement for Newtonian gravity. The Newtonian core in
//! [`crate::force`] is untouched.
//!
//! Properties that shape the integrator use:
//!
//! * **Velocity-dependent.** The correction depends on both bodies'
//!   velocities individually, not only on their relative velocity.
//!   It therefore cannot be folded into `force::compute_accelerations`
//!   (positions only) and must never be cached in `AccelCache`
//!   (keyed on positions only). This function is uncached and is
//!   evaluated at the current stage state `(x, v)`.
//! * **Not pair-symmetric.** `m_i * a_i^1PN + m_j * a_j^1PN != 0`
//!   pair by pair in harmonic coordinates, unlike the Newtonian
//!   `+a / -a` symmetry. Both bodies' formulas are evaluated
//!   independently in the pair loop. Ordinary momentum is then
//!   conserved only to `O(eps_PN)`.
//! * **Validity gate.** A pair contributes only when
//!   `G (m_i + m_j) / (r c^2) < 1e-3` (and `r > 0`); outside the
//!   weak-field regime the 1PN expansion is undefined and the pair
//!   contributes Newtonian (softened) gravity only. Softening is
//!   deliberately *not* applied to the `1/r^3` PN term: softening
//!   it would be a different, unvalidated model. Callers needing
//!   the `r > 4 * eps` half of the brief's gate should keep
//!   softening 0 (as the precession validation does) or skip PN
//!   for close pairs themselves; this function has no `eps` input.
//!
//! The observable this must reproduce is the two-body perihelion
//! precession `Delta-omega = 6 pi G M / (a (1 - e^2) c^2)` per
//! orbit, tested in `integrator.rs`.

use super::{C, G, Vec3d};
use crate::Body;

/// Maximum `G (m_i + m_j) / (r c^2)` for a pair to receive a 1PN
/// contribution. Above this the weak-field expansion is not
/// trusted (see module docs).
pub const PN_MAX_EPSILON: f64 = 1.0e-3;

/// Compute the 1PN correction accelerations for all bodies.
///
/// `bodies` supplies positions and masses; `velocities` supplies
/// the stage velocities to evaluate the velocity-dependent terms
/// at (it is passed explicitly, rather than read from
/// `bodies[i].velocity`, so the integrator can evaluate the kick
/// at the velocity *after* the Newtonian kick at the same stage).
/// If `velocities.len() != bodies.len()`, each body's own
/// `velocity` is used as a fallback.
///
/// Returns a `Vec` aligned with `bodies` containing only the
/// `(1 / c^2) * A_1PN` correction. Uncached: `O(N^2)` on every
/// call, by design.
pub fn compute_pn_accelerations(bodies: &[Body], velocities: &[Vec3d]) -> Vec<Vec3d> {
    let n = bodies.len();
    let mut acc = vec![Vec3d::ZERO; n];
    let c2 = C * C;
    for i in 0..n {
        let bi = &bodies[i];
        let vi = if velocities.len() == n {
            velocities[i]
        } else {
            bi.velocity
        };
        for j in 0..n {
            if i == j {
                continue;
            }
            let bj = &bodies[j];
            let vj = if velocities.len() == n {
                velocities[j]
            } else {
                bj.velocity
            };
            let d = bi.position - bj.position;
            let r2 = d.length_squared();
            if r2 <= 0.0 || !r2.is_finite() {
                continue;
            }
            let r = r2.sqrt();
            // Weak-field gate (module docs): skip the pair, leaving
            // it Newtonian-only, once the PN parameter is not small.
            if G * (bi.mass + bj.mass) / (r * c2) >= PN_MAX_EPSILON {
                continue;
            }
            let n_hat = d / r;
            let v_ij = vi - vj;
            let n_dot_vi = n_hat.dot(vi);
            let n_dot_vj = n_hat.dot(vj);
            let vi2 = vi.length_squared();
            let vj2 = vj.length_squared();
            let inv_r2 = 1.0 / r2;
            let inv_r3 = inv_r2 / r;
            let gm_j_over_r2 = G * bj.mass * inv_r2;
            let coeff_n = 5.0 * G * G * bi.mass * bj.mass * inv_r3
                + 4.0 * G * G * bj.mass * bj.mass * inv_r3
                + gm_j_over_r2 * (1.5 * n_dot_vj * n_dot_vj - vi2 + 4.0 * vi.dot(vj) - 2.0 * vj2);
            let coeff_v = gm_j_over_r2 * (4.0 * n_dot_vi - 3.0 * n_dot_vj);
            acc[i] += (n_hat * coeff_n + v_ij * coeff_v) / c2;
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyId, Kind};

    fn body(id: u64, mass: f64, pos: Vec3d, vel: Vec3d) -> Body {
        let mut b = Body::new(BodyId(id), "b", Kind::Other, mass, 0.0);
        b.position = pos;
        b.velocity = vel;
        b
    }

    #[test]
    fn empty_and_single_body_are_zero() {
        assert!(compute_pn_accelerations(&[], &[]).is_empty());
        let bodies = vec![body(1, 2.0e30, Vec3d::X, Vec3d::Y)];
        let vels: Vec<Vec3d> = bodies.iter().map(|b| b.velocity).collect();
        assert_eq!(compute_pn_accelerations(&bodies, &vels), vec![Vec3d::ZERO]);
    }

    #[test]
    fn static_pair_matches_closed_form() {
        // At rest, only the G^2 terms survive:
        // a_i = (1/c^2) * (G m_j / r^2) * (G (5 m_i + 4 m_j) / r) * n,
        // n pointing from j to i.
        let (mi, mj, r) = (1.0, 2.0e30, 1.0e9);
        let bodies = vec![
            body(1, mi, Vec3d::new(r, 0.0, 0.0), Vec3d::ZERO),
            body(2, mj, Vec3d::ZERO, Vec3d::ZERO),
        ];
        let vels = vec![Vec3d::ZERO; 2];
        let acc = compute_pn_accelerations(&bodies, &vels);
        let expected_i = G * mj / (r * r) * (G * (5.0 * mi + 4.0 * mj) / r) / (C * C);
        let expected_j = -G * mi / (r * r) * (G * (5.0 * mj + 4.0 * mi) / r) / (C * C);
        assert!(
            (acc[0].x - expected_i).abs() / expected_i.abs() < 1e-14,
            "{acc:?}"
        );
        assert!(
            (acc[1].x - expected_j).abs() / expected_j.abs() < 1e-14,
            "{acc:?}"
        );
        // Correction is repulsive along n for both (reduces |a_N|),
        // and is *not* pair-symmetric in momentum: |m_i a_i| != |m_j a_j|
        // because of the 5 m_i vs 4 m_j asymmetry.
        assert!(acc[0].x > 0.0 && acc[1].x < 0.0);
        assert!((mi * acc[0].x).abs() != (mj * acc[1].x).abs());
    }

    #[test]
    fn test_mass_limit_matches_relative_formula() {
        // m_i << m_j, v_j = 0: the light body's PN acceleration must
        // reduce to the Kidder/Damour relative form with eta -> 0:
        // (G M / (c^2 r^2)) * [ (4 G M / r - v^2) n + 4 (n . v) v ].
        let (mi, mj) = (1.0, 2.0e30);
        let r = 1.0e9;
        let v = Vec3d::new(3.0e5, 4.0e4, 0.0);
        let bodies = vec![
            body(1, mi, Vec3d::new(r, 0.0, 0.0), Vec3d::ZERO), // placeholder, overwritten below
            body(2, mj, Vec3d::ZERO, Vec3d::ZERO),
        ];
        // Use velocities slice, not Body.velocity, for the light body.
        let vels = vec![v, Vec3d::ZERO];
        let acc = compute_pn_accelerations(&bodies, &vels);
        let n_hat = Vec3d::X;
        let expected = (G * mj / (C * C * r * r))
            * ((4.0 * G * mj / r - v.length_squared()) * n_hat + 4.0 * n_hat.dot(v) * v);
        assert!(
            acc[0].distance(expected) / expected.length() < 1e-9,
            "light-body PN {acc:?} vs relative-form {expected:?}"
        );
    }

    #[test]
    fn velocities_slice_drives_result_not_body_velocity() {
        // Same positions, Body.velocity zero, but a non-zero passed
        // velocity must change the answer (the kick is evaluated at
        // the stage velocity, which the caller supplies).
        let bodies = vec![
            body(1, 1.0, Vec3d::new(1.0e9, 0.0, 0.0), Vec3d::ZERO),
            body(2, 2.0e30, Vec3d::ZERO, Vec3d::ZERO),
        ];
        let rest = compute_pn_accelerations(&bodies, &[Vec3d::ZERO; 2]);
        let moving = compute_pn_accelerations(&bodies, &[Vec3d::new(0.0, 1.0e6, 0.0), Vec3d::ZERO]);
        assert_ne!(rest[0], moving[0]);
        assert!(moving[0].distance(rest[0]) > 0.0);
    }

    #[test]
    fn strong_field_pair_is_gated_out() {
        // G (m_i + m_j) / (r c^2) >> 1e-3: no PN contribution.
        let bodies = vec![
            body(1, 2.0e30, Vec3d::new(1.0e3, 0.0, 0.0), Vec3d::ZERO),
            body(2, 2.0e30, Vec3d::ZERO, Vec3d::ZERO),
        ];
        assert_eq!(
            compute_pn_accelerations(&bodies, &[Vec3d::ZERO; 2]),
            vec![Vec3d::ZERO; 2]
        );
    }
}
