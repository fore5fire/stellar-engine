//! Leader-follower formation guidance: fixed LVLH slots over the
//! shared PD + gravity-compensation leaf.
//!
//! Implements the *simple* model of `docs/research/formations.md`
//! §1–§2.1 (constant LVLH offsets, inertial PD, one intent per
//! follower per substep). The advanced CW/ROE no-drift slots,
//! transitions, pairwise separation, and the escort FSM are
//! deliberately not here: they change only how `(x_des, v_des)`
//! are predicted, not the leaf below. A fixed radial or
//! cross-track offset is *not* a natural orbit (formations.md
//! §2.2) — this leaf holds it only by continuous thrust, exactly
//! as the simple model admits.
//!
//! No Bevy, no `intent.rs` types, no physics integration: every
//! function is a pure map from f64 leader/follower state to a
//! [`FormationCommand`], recomputed from live state on every call.
//! The caller integrates the result through the usual
//! `external_accel` path. This module never advances state.
//!
//! ## Frame convention (read before calling)
//!
//! `leader_pos` and `follower_pos` are positions *relative to the
//! dominant body* (the `r` vector of formations.md §1.1), not
//! barycentric absolutes; velocities are inertial. Using the same
//! dominant body for both positions makes the dominant body's own
//! motion cancel in the position error, while the LVLH geometry
//! is computed from `leader_pos` exactly as §1.1 specifies.
//! Wiring must therefore pass `leader.position - dominant.position`
//! and `follower.position - dominant.position`.
//!
//! ## Output convention
//!
//! [`FormationCommand::thrust`] is a *world-frame acceleration*
//! (m/s²), magnitude clamped to the `thrust` argument — not the
//! ship-local, unit-clamped thrust of `ShipIntent`. Converting it
//! is the caller's job: rotate by the follower's inverse
//! orientation, divide by `THRUST * (boost ? BOOST : 1)`, and
//! clamp to unit length. `attitude_rate` is always zero: no
//! follower orientation is an input, so no attitude PD is
//! possible here. The formation is `face_free` (formations.md
//! §4.3); the attitude loop steers forward to the thrust vector.
//!
//! ## Gravity
//!
//! [`formation_intent`] compensates no gravity (it is the
//! zero-gravity / deep-space leaf). In a gravity well the caller
//! must use [`formation_intent_with_gravity`] with the follower's
//! own `a_grav` (from the same `compute_accelerations` evaluation
//! the integrator uses, excluding `external_accel`) — never the
//! leader's, which is biased by the tidal gradient at the slot
//! offset (formations.md §5.2). Degenerate or non-finite input
//! (radial leader fall, zero orbit normal, bad thrust) yields a
//! zero command rather than a normalised zero vector (§3.4's
//! frozen-basis fallback needs stored state this leaf has none
//! of, so it stays out of this pure function).

use stellar_engine::physics::{BodyId, Vec3d};

/// Natural frequency of the slot PD loop, s^-1. With a 1 s
/// substep `omega * dt = 0.1`, well under the `omega * dt ≲ 0.3`
/// stability bound of autopilot.md §2.2.
pub const FORMATION_NATURAL_FREQUENCY: f64 = 0.1;
/// Damping ratio of the slot PD loop (slightly overdamped).
pub const FORMATION_DAMPING_RATIO: f64 = 1.2;
/// Position gain, s^-2: `Kp = omega^2`.
pub const FORMATION_KP: f64 = FORMATION_NATURAL_FREQUENCY * FORMATION_NATURAL_FREQUENCY;
/// Velocity gain, s^-1: `Kd = 2 * zeta * omega`.
pub const FORMATION_KD: f64 = 2.0 * FORMATION_DAMPING_RATIO * FORMATION_NATURAL_FREQUENCY;

/// One formation slot: a constant offset in the leader's orbital
/// LVLH frame, metres. Components are `(R-bar, V-bar, N-bar)`:
/// `x` radial outward, `y` along-track, `z` orbit normal
/// (formations.md §1). Only `y`-only (line-astern) offsets are
/// free; `x`/`z` offsets need continuous thrust (§2.2).
#[derive(Clone, Debug, PartialEq)]
pub struct FormationSlot {
    pub offset_lvLH: Vec3d,
}

/// A flat leader-follower formation: one leader, an ordered slot
/// list. Slots are assigned in list order (first-fit in
/// `BodyId` order at assignment time, formations.md §2.4); the
/// order stored here is the order used for lookup, so it is part
/// of the deterministic result. No nesting in v1.
#[derive(Clone, Debug, PartialEq)]
pub struct Formation {
    pub leader: BodyId,
    pub slots: Vec<(BodyId, FormationSlot)>,
}

impl Formation {
    /// Slot assigned to `follower`, if any. First match in list
    /// order; deterministic, no scoring or re-sorting.
    pub fn slot_for(&self, follower: BodyId) -> Option<&FormationSlot> {
        self.slots
            .iter()
            .find(|(id, _)| *id == follower)
            .map(|(_, slot)| slot)
    }
}

/// Orthonormal LVLH basis built from leader state (formations.md
/// §1.1): `radial` (R-bar), `tangential` (V-bar), `normal`
/// (N-bar), right-handed (`tangential = normal × radial`), plus
/// the instantaneous mean motion `n = |h| / r^2`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LvlhBasis {
    pub radial: Vec3d,
    pub tangential: Vec3d,
    pub normal: Vec3d,
    pub mean_motion: f64,
}

/// Desired inertial state of a slot point: `position` is
/// `leader_pos + R * slot`, `velocity` is `leader_vel + Omega *
/// offset` with `Omega = n * normal`, and `offset` is the
/// inertial slot offset `R * slot` (formations.md §2.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotTarget {
    pub position: Vec3d,
    pub velocity: Vec3d,
    pub offset: Vec3d,
}

/// Plain, self-contained output of the formation leaf. See the
/// module docs for the thrust convention: world-frame
/// acceleration in m/s², not a `ShipIntent` value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FormationCommand {
    pub thrust: Vec3d,
    pub attitude_rate: Vec3d,
}

/// Build the leader's LVLH basis from live state: `leader_pos`
/// relative to the dominant body, `leader_vel` inertial, and
/// `leader_orbit_normal` the supplied orbit normal (expected to
/// be `h / |h|`). Returns `None` on degenerate input: zero
/// radius, `|h| ≈ 0` (radial fall / no orbit), a normal parallel
/// to `r` or anti-parallel to `h`, or any non-finite input.
pub fn lvlh_basis(
    leader_pos: Vec3d,
    leader_vel: Vec3d,
    leader_orbit_normal: Vec3d,
) -> Option<LvlhBasis> {
    if !leader_pos.is_finite() || !leader_vel.is_finite() || !leader_orbit_normal.is_finite() {
        return None;
    }
    let r = leader_pos.length();
    if !r.is_finite() || r <= 0.0 {
        return None;
    }
    let h = leader_pos.cross(leader_vel);
    let h_len = h.length();
    if !h_len.is_finite() || h_len <= 0.0 || leader_orbit_normal.length_squared() <= 0.0 {
        return None;
    }
    // The supplied normal must agree with the orbit: a normal
    // anti-parallel to h would flip Omega's sign.
    if leader_orbit_normal.dot(h) <= 0.0 {
        return None;
    }
    let radial = leader_pos / r;
    // Orthonormalise the normal against the radial axis so the
    // basis is exactly orthonormal even if the supplied normal
    // carries a small radial component.
    let normal_perp = leader_orbit_normal - radial * leader_orbit_normal.dot(radial);
    if normal_perp.length_squared() <= 0.0 {
        return None;
    }
    let normal = normal_perp.normalize();
    let tangential = normal.cross(radial);
    Some(LvlhBasis {
        radial,
        tangential,
        normal,
        mean_motion: h_len / (r * r),
    })
}

/// Desired state of `slot` given a basis built from the leader's
/// current state. Pure geometry: no gains, no clamping.
pub fn slot_target(
    basis: &LvlhBasis,
    leader_pos: Vec3d,
    leader_vel: Vec3d,
    slot: &FormationSlot,
) -> SlotTarget {
    let offset = basis.radial * slot.offset_lvLH.x
        + basis.tangential * slot.offset_lvLH.y
        + basis.normal * slot.offset_lvLH.z;
    let omega = basis.normal * basis.mean_motion;
    SlotTarget {
        position: leader_pos + offset,
        velocity: leader_vel + omega.cross(offset),
        offset,
    }
}

/// PD + thrust cap toward a slot target, in the inertial frame
/// (autopilot.md §2.2, formations.md §2.1):
///
/// ```text
/// e     = x_des - x_follower
/// e_dot = v_des - v_follower
/// a_des = Kp * e + Kd * e_dot        (desired NET acceleration)
/// a_thrust = a_des - follower_gravity, clamped to magnitude `thrust`
/// ```
///
/// Gravity compensation is the *full* local gravity at the
/// follower (inertial form, never double-counted). `thrust` is
/// the acceleration cap in m/s². Zero / non-finite inputs yield
/// a zero command.
fn pd_command(
    target: &SlotTarget,
    follower_pos: Vec3d,
    follower_vel: Vec3d,
    follower_gravity: Vec3d,
    thrust: f64,
) -> FormationCommand {
    if !thrust.is_finite()
        || thrust <= 0.0
        || !follower_pos.is_finite()
        || !follower_vel.is_finite()
        || !follower_gravity.is_finite()
        || !target.position.is_finite()
        || !target.velocity.is_finite()
    {
        return FormationCommand::default();
    }
    let error = target.position - follower_pos;
    let velocity_error = target.velocity - follower_vel;
    let desired = error * FORMATION_KP + velocity_error * FORMATION_KD;
    let accel = desired - follower_gravity;
    let magnitude = accel.length();
    let thrust = if magnitude > thrust && magnitude > 0.0 {
        accel * (thrust / magnitude)
    } else {
        accel
    };
    FormationCommand {
        thrust,
        attitude_rate: Vec3d::ZERO,
    }
}

/// Formation command for one follower holding `slot`, with no
/// gravity compensation (zero-gravity leaf). `thrust` is the
/// acceleration cap in m/s². Degenerate leader state or bad
/// input yields a zero command.
///
/// For a follower in a gravity well, prefer
/// [`formation_intent_with_gravity`].
pub fn formation_intent(
    leader_pos: Vec3d,
    leader_vel: Vec3d,
    leader_orbit_normal: Vec3d,
    follower_pos: Vec3d,
    follower_vel: Vec3d,
    slot: &FormationSlot,
    thrust: f64,
) -> FormationCommand {
    formation_intent_with_gravity(
        leader_pos,
        leader_vel,
        leader_orbit_normal,
        follower_pos,
        follower_vel,
        slot,
        thrust,
        Vec3d::ZERO,
    )
}

/// Formation command for one follower holding `slot`, with full
/// gravity compensation: `follower_gravity` is the acceleration
/// the integrator will apply to the follower (excluding
/// `external_accel`), subtracted from the PD output so thrust
/// delivers the commanded net acceleration. See
/// [`formation_intent`] for the remaining arguments and the
/// zero-command degenerate policy.
pub fn formation_intent_with_gravity(
    leader_pos: Vec3d,
    leader_vel: Vec3d,
    leader_orbit_normal: Vec3d,
    follower_pos: Vec3d,
    follower_vel: Vec3d,
    slot: &FormationSlot,
    thrust: f64,
    follower_gravity: Vec3d,
) -> FormationCommand {
    if !slot.offset_lvLH.is_finite() {
        return FormationCommand::default();
    }
    let Some(basis) = lvlh_basis(leader_pos, leader_vel, leader_orbit_normal) else {
        return FormationCommand::default();
    };
    let target = slot_target(&basis, leader_pos, leader_vel, slot);
    pd_command(
        &target,
        follower_pos,
        follower_vel,
        follower_gravity,
        thrust,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tol: f64, what: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{what}: expected {expected}, got {actual}"
        );
    }

    fn assert_vec_close(actual: Vec3d, expected: Vec3d, tol: f64, what: &str) {
        assert!(
            (actual - expected).length() <= tol,
            "{what}: expected {expected:?}, got {actual:?}"
        );
    }

    // Canonical orbit: leader 1e6 m from the dominant body,
    // moving tangentially at 1000 m/s. Then R = +X, T = +Y,
    // N = +Z, and n = |h| / r^2 = 1e9 / 1e12 = 0.001 rad/s.
    fn leader_pos() -> Vec3d {
        Vec3d::new(1_000_000.0, 0.0, 0.0)
    }
    fn leader_vel() -> Vec3d {
        Vec3d::new(0.0, 1_000.0, 0.0)
    }
    fn leader_normal() -> Vec3d {
        Vec3d::Z
    }
    fn basis() -> LvlhBasis {
        lvlh_basis(leader_pos(), leader_vel(), leader_normal()).expect("canonical basis")
    }
    fn slot(x: f64, y: f64, z: f64) -> FormationSlot {
        FormationSlot {
            offset_lvLH: Vec3d::new(x, y, z),
        }
    }

    #[test]
    fn lvlh_basis_canonical_axes_and_mean_motion() {
        let b = basis();
        assert_vec_close(b.radial, Vec3d::X, 1e-12, "radial");
        assert_vec_close(b.tangential, Vec3d::Y, 1e-12, "tangential");
        assert_vec_close(b.normal, Vec3d::Z, 1e-12, "normal");
        assert_close(b.mean_motion, 0.001, 1e-15, "mean motion");
        // Orthonormal and right-handed: T x N = R.
        assert_close(b.radial.dot(b.tangential), 0.0, 1e-12, "R.T");
        assert_close(b.radial.dot(b.normal), 0.0, 1e-12, "R.N");
        assert_close(b.tangential.dot(b.normal), 0.0, 1e-12, "T.N");
        assert_vec_close(b.tangential.cross(b.normal), b.radial, 1e-12, "T x N = R");
    }

    #[test]
    fn slot_target_maps_lvLH_offset_to_inertial() {
        let target = slot_target(
            &basis(),
            leader_pos(),
            leader_vel(),
            &slot(100.0, -200.0, 50.0),
        );
        assert_vec_close(
            target.offset,
            Vec3d::new(100.0, -200.0, 50.0),
            1e-12,
            "offset",
        );
        assert_vec_close(
            target.position,
            Vec3d::new(1_000_100.0, -200.0, 50.0),
            1e-9,
            "position",
        );
    }

    #[test]
    fn slot_target_velocity_includes_omega_cross_rho() {
        // Omega = n * N = 0.001 * Z, so Omega x rho for
        // rho = (100, -200, 50) is 0.001 * (200, 100, 0).
        let target = slot_target(
            &basis(),
            leader_pos(),
            leader_vel(),
            &slot(100.0, -200.0, 50.0),
        );
        let rotation = target.velocity - leader_vel();
        assert_vec_close(rotation, Vec3d::new(0.2, 0.1, 0.0), 1e-12, "Omega x rho");
        assert_vec_close(
            rotation,
            Vec3d::Z.cross(target.offset) * basis().mean_motion,
            1e-12,
            "Omega x rho (formula)",
        );
        // Along-track-only slot: rotation is purely radial.
        let along = slot_target(&basis(), leader_pos(), leader_vel(), &slot(0.0, 500.0, 0.0));
        assert_vec_close(
            along.velocity - leader_vel(),
            Vec3d::new(-0.5, 0.0, 0.0),
            1e-12,
            "y-only rotation",
        );
    }

    #[test]
    fn follower_at_slot_with_slot_velocity_commands_zero_thrust() {
        let s = slot(100.0, -200.0, 50.0);
        let target = slot_target(&basis(), leader_pos(), leader_vel(), &s);
        let cmd = formation_intent(
            leader_pos(),
            leader_vel(),
            leader_normal(),
            target.position,
            target.velocity,
            &s,
            3_000.0,
        );
        assert_eq!(cmd.thrust, Vec3d::ZERO);
        assert_eq!(cmd.attitude_rate, Vec3d::ZERO);
    }

    #[test]
    fn gravity_compensates_at_slot() {
        // At the slot with matched velocity, net acceleration is
        // zero, so thrust must cancel the follower's gravity
        // exactly: a_thrust = 0 - a_grav.
        let s = slot(0.0, -500.0, 0.0);
        let target = slot_target(&basis(), leader_pos(), leader_vel(), &s);
        let gravity = Vec3d::new(0.0, -66.7, 0.0);
        let cmd = formation_intent_with_gravity(
            leader_pos(),
            leader_vel(),
            leader_normal(),
            target.position,
            target.velocity,
            &s,
            3_000.0,
            gravity,
        );
        assert_vec_close(cmd.thrust, -gravity, 1e-12, "gravity comp");
    }

    #[test]
    fn offset_error_produces_thrust_toward_slot() {
        // Follower 100 m radially inward of the slot, velocity
        // matched: only the position term fires, Kp * 100 m.
        let s = slot(100.0, -200.0, 50.0);
        let target = slot_target(&basis(), leader_pos(), leader_vel(), &s);
        let cmd = formation_intent(
            leader_pos(),
            leader_vel(),
            leader_normal(),
            target.position - Vec3d::X * 100.0,
            target.velocity,
            &s,
            3_000.0,
        );
        assert_vec_close(
            cmd.thrust,
            Vec3d::X * (FORMATION_KP * 100.0),
            1e-12,
            "position error thrust",
        );
        assert!(cmd.thrust.x > 0.0, "thrust toward slot, got {cmd:?}");
    }

    #[test]
    fn velocity_error_produces_thrust_along_error() {
        // At the slot position, 10 m/s slow along-track: only
        // the velocity term fires, Kd * 10 m/s along +T.
        let s = slot(100.0, -200.0, 50.0);
        let target = slot_target(&basis(), leader_pos(), leader_vel(), &s);
        let cmd = formation_intent(
            leader_pos(),
            leader_vel(),
            leader_normal(),
            target.position,
            target.velocity - Vec3d::Y * 10.0,
            &s,
            3_000.0,
        );
        assert_vec_close(
            cmd.thrust,
            Vec3d::Y * (FORMATION_KD * 10.0),
            1e-12,
            "velocity error thrust",
        );
    }

    #[test]
    fn thrust_is_clamped_to_cap() {
        let s = slot(0.0, 0.0, 0.0);
        let cmd = formation_intent(
            leader_pos(),
            leader_vel(),
            leader_normal(),
            leader_pos() - Vec3d::X * 1_000_000.0,
            leader_vel(),
            &s,
            10.0,
        );
        assert_close(cmd.thrust.length(), 10.0, 1e-12, "thrust cap");
        assert!(cmd.thrust.x > 0.0, "direction preserved: {cmd:?}");
        // Non-positive cap commands nothing.
        assert_eq!(
            formation_intent(
                leader_pos(),
                leader_vel(),
                leader_normal(),
                Vec3d::ZERO,
                Vec3d::ZERO,
                &s,
                0.0,
            ),
            FormationCommand::default()
        );
    }

    #[test]
    fn degenerate_leader_state_commands_zero() {
        let s = slot(100.0, 0.0, 0.0);
        // Radial fall: velocity parallel to r, |h| = 0.
        assert_eq!(
            formation_intent(
                leader_pos(),
                Vec3d::X * 1_000.0,
                leader_normal(),
                leader_pos(),
                Vec3d::ZERO,
                &s,
                3_000.0,
            ),
            FormationCommand::default()
        );
        // Zero normal and anti-parallel normal are degenerate too.
        assert!(lvlh_basis(leader_pos(), leader_vel(), Vec3d::ZERO).is_none());
        assert!(lvlh_basis(leader_pos(), leader_vel(), Vec3d::NEG_Z).is_none());
        assert!(lvlh_basis(leader_pos(), leader_vel(), Vec3d::X).is_none());
        // Non-finite input commands nothing.
        assert_eq!(
            formation_intent(
                leader_pos(),
                leader_vel(),
                leader_normal(),
                Vec3d::new(f64::NAN, 0.0, 0.0),
                Vec3d::ZERO,
                &s,
                3_000.0,
            ),
            FormationCommand::default()
        );
    }

    #[test]
    fn formation_intent_is_deterministic() {
        let s = slot(-300.0, 1_200.0, 250.0);
        let args = || {
            (
                leader_pos(),
                leader_vel(),
                leader_normal(),
                leader_pos() + Vec3d::new(40.0, -900.0, 100.0),
                Vec3d::new(5.0, 999.0, -2.0),
            )
        };
        let (lp, lv, ln, fp, fv) = args();
        let first = formation_intent(lp, lv, ln, fp, fv, &s, 3_000.0);
        let (lp, lv, ln, fp, fv) = args();
        let second = formation_intent(lp, lv, ln, fp, fv, &s, 3_000.0);
        assert_eq!(first, second);
        assert_ne!(first.thrust, Vec3d::ZERO, "test must exercise a real error");
    }

    #[test]
    fn formation_slot_for_looks_up_in_list_order() {
        let formation = Formation {
            leader: BodyId(1),
            slots: vec![
                (BodyId(2), slot(0.0, -100.0, 0.0)),
                (BodyId(3), slot(100.0, -200.0, 0.0)),
                (BodyId(2), slot(0.0, 0.0, 50.0)),
            ],
        };
        assert_eq!(
            formation.slot_for(BodyId(3)),
            Some(&slot(100.0, -200.0, 0.0))
        );
        // Duplicate id: first match wins, in list order.
        assert_eq!(formation.slot_for(BodyId(2)), Some(&slot(0.0, -100.0, 0.0)));
        assert_eq!(formation.slot_for(BodyId(99)), None);
    }
}
