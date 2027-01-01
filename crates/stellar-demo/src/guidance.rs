//! Pure-f64 approach-assist guidance for docking.
//!
//! No Bevy, no rendering, no physics integration: every function here
//! is a pure map from barycentric f64 ship/target state to an
//! acceleration command or a HUD quantity, recomputed from live state
//! on every call (docs/research/docking-nav.md §2, §5.4, §6). The
//! caller integrates the returned acceleration through the usual
//! `external_accel` path; this module never advances state itself.
//!
//! Units: metres, metres per second, seconds, degrees where the name
//! says `_deg`. All positions/velocities are barycentric f64
//! ([`Vec3d`], `glam::DVec3`) — never `FrameOrigin`-local or f32.
//!
//! ## Model
//!
//! [`intercept_velocity`] is PD-style guidance with velocity
//! feedforward. The desired ship velocity is the target's velocity
//! plus a closing velocity along the current line of sight, capped by
//! the braking curve of docking-nav.md §5.4 (`v_allow = k * range`,
//! `k = 0.15 s^-1`, so 10 m -> 1.5 m/s, exactly the capture speed
//! gate, and 1 m -> 0.15 m/s). The commanded acceleration is
//! `VELOCITY_GAIN * (desired - ship velocity)`, clamped to `thrust`.
//!
//! No intercept lead is used: with the target-velocity feedforward,
//! the relative position decays roughly exponentially at rate `k`
//! even for a crossing target (the desired-velocity direction rotates
//! with the line of sight), so a lead term only adds phase error at
//! the demo's 1 s substep. Lead/Hohmann/CW phasing are far-phase tools
//! (docking-nav.md §5.1/§5.3) and stay out of this terminal module.

use stellar_engine::physics::Vec3d;

/// Far-field cap on the commanded closing speed, m/s. The braking
/// curve (`BRAKE_RATE * range`) takes over below
/// `MAX_APPROACH_SPEED / BRAKE_RATE` (~667 m).
pub const MAX_APPROACH_SPEED: f64 = 100.0;

/// Braking-curve rate, s^-1: commanded closing speed is at most
/// `BRAKE_RATE * range`, so the ship can always stop at the target.
/// 0.15 is the middle of the 0.1-0.2 band in docking-nav.md §5.4.
pub const BRAKE_RATE: f64 = 0.15;

/// Proportional gain from velocity error to commanded acceleration,
/// s^-1. First-order lag: a velocity error of `e` m/s commands
/// `VELOCITY_GAIN * e` m/s^2 (before the thrust clamp).
pub const VELOCITY_GAIN: f64 = 1.0;

/// CaptureCandidate range gate, m (ADR-0006 §2.3 default).
pub const CAPTURE_RANGE_M: f64 = 1.0;
/// CaptureCandidate lateral gate, m (ADR-0006 §2.3 default).
pub const CAPTURE_LATERAL_M: f64 = 0.5;
/// CaptureCandidate alignment gate, degrees (ADR-0006 §2.3 default).
pub const CAPTURE_ALIGNMENT_DEG: f64 = 5.0;

/// Aligning band: within this range and roughly on-axis, the
/// remaining work is nulling lateral offset and alignment rather
/// than closing distance (docking-nav.md §5.2).
pub const ALIGNING_RANGE_M: f64 = 100.0;
pub const ALIGNING_LATERAL_M: f64 = 10.0;
pub const ALIGNING_ALIGNMENT_DEG: f64 = 15.0;

/// Approach phase, classified from live HUD quantities by
/// [`approach_state`]. Coarse by design: this is a display/planning
/// state, not a capture gate (docking-nav.md §4 is the gate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApproachState {
    /// Too far, or not closing: no progress toward the target.
    Far,
    /// Closing on the target from outside the aligning band.
    Closing,
    /// Close and roughly on-axis: finish lateral/alignment nulling.
    Aligning,
    /// Inside the capture geometry (range/lateral/alignment gates);
    /// dwell and the remaining capture gates are the caller's job.
    CaptureCandidate,
}

/// PD guidance: required acceleration (m/s^2) to drive the ship to a
/// (possibly moving) target, clamped to magnitude `thrust`.
///
/// The desired velocity is `target_vel + r_hat * min(MAX_APPROACH_SPEED,
/// BRAKE_RATE * range)` where `r_hat` points from ship to target; at
/// zero range the desired velocity is just `target_vel` (kill the
/// relative velocity and hold). Non-finite inputs, or a non-positive /
/// non-finite `thrust`, yield `Vec3d::ZERO` rather than a bogus burn.
pub fn intercept_velocity(
    ship_pos: Vec3d,
    ship_vel: Vec3d,
    target_pos: Vec3d,
    target_vel: Vec3d,
    thrust: f64,
) -> Vec3d {
    if !thrust.is_finite()
        || thrust <= 0.0
        || !ship_pos.is_finite()
        || !ship_vel.is_finite()
        || !target_pos.is_finite()
        || !target_vel.is_finite()
    {
        return Vec3d::ZERO;
    }
    let rho = target_pos - ship_pos;
    let range = rho.length();
    let desired_vel = if range > 0.0 {
        let closing_speed = (BRAKE_RATE * range).min(MAX_APPROACH_SPEED);
        target_vel + rho / range * closing_speed
    } else {
        target_vel
    };
    let accel = (desired_vel - ship_vel) * VELOCITY_GAIN;
    let magnitude = accel.length();
    if magnitude > thrust && magnitude > 0.0 {
        accel * (thrust / magnitude)
    } else {
        accel
    }
}

/// Linear time-to-contact estimate, seconds: `range / closure_rate`
/// while the ship is closing on the target, `None` when receding or
/// stationary relative to it. `Some(0.0)` at zero range.
///
/// Straight-line extrapolation only (docking-nav.md §6): a valid
/// indicator inside ~100 m, misleading beyond ~1 km where the
/// rotating frame curves the apparent path. Never use it as a
/// capture decision.
pub fn time_to_contact(
    ship_pos: Vec3d,
    ship_vel: Vec3d,
    target_pos: Vec3d,
    target_vel: Vec3d,
) -> Option<f64> {
    let rho = ship_pos - target_pos;
    let range = rho.length();
    if !range.is_finite() || !ship_vel.is_finite() || !target_vel.is_finite() {
        return None;
    }
    if range == 0.0 {
        return Some(0.0);
    }
    let closure = -rho.normalize().dot(ship_vel - target_vel);
    if closure <= 0.0 {
        None
    } else {
        Some(range / closure)
    }
}

/// Magnitude of the ship's offset from the target perpendicular to
/// `axis` (the port outward normal), in metres: `|rho - (rho . axis) axis|`
/// with `rho = ship_pos - target_pos`. A ship on the axis (radial
/// approach) has zero lateral offset. A zero or non-finite `axis`
/// has no defined perpendicular, so the full range is returned
/// (conservative: never report "on-axis" without an axis).
pub fn lateral_offset(ship_pos: Vec3d, target_pos: Vec3d, axis: Vec3d) -> f64 {
    let rho = ship_pos - target_pos;
    if !axis.is_finite() || axis.length_squared() == 0.0 {
        return rho.length();
    }
    let axis = axis.normalize();
    (rho - axis * rho.dot(axis)).length()
}

/// Classify the approach phase from precomputed HUD quantities:
/// `range` (m), `closure_rate` (m/s, positive = closing), `lateral`
/// (m, perpendicular to the port axis), and `alignment_deg` (degrees
/// between the ship's approach axis and the port axis).
///
/// Precedence: CaptureCandidate (inside the capture geometry) >
/// Aligning (close and roughly on-axis) > Closing (any range, closing)
/// > Far. Any non-finite input classifies as Far.
pub fn approach_state(
    range: f64,
    closure_rate: f64,
    lateral: f64,
    alignment_deg: f64,
) -> ApproachState {
    if !range.is_finite()
        || !closure_rate.is_finite()
        || !lateral.is_finite()
        || !alignment_deg.is_finite()
    {
        return ApproachState::Far;
    }
    if range <= CAPTURE_RANGE_M
        && lateral <= CAPTURE_LATERAL_M
        && alignment_deg <= CAPTURE_ALIGNMENT_DEG
    {
        ApproachState::CaptureCandidate
    } else if range <= ALIGNING_RANGE_M
        && lateral <= ALIGNING_LATERAL_M
        && alignment_deg <= ALIGNING_ALIGNMENT_DEG
    {
        ApproachState::Aligning
    } else if closure_rate > 0.0 {
        ApproachState::Closing
    } else {
        ApproachState::Far
    }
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

    /// Semi-implicit Euler simulation of [`intercept_velocity`]
    /// against a constant-velocity target. Returns final range and
    /// relative speed.
    fn simulate(
        ship_pos: Vec3d,
        ship_vel: Vec3d,
        target_pos: Vec3d,
        target_vel: Vec3d,
        thrust: f64,
        dt: f64,
        steps: usize,
    ) -> (f64, f64) {
        let (mut ship_pos, mut ship_vel) = (ship_pos, ship_vel);
        let mut target_pos = target_pos;
        for _ in 0..steps {
            let accel = intercept_velocity(ship_pos, ship_vel, target_pos, target_vel, thrust);
            ship_vel += accel * dt;
            ship_pos += ship_vel * dt;
            target_pos += target_vel * dt;
        }
        (
            ship_pos.distance(target_pos),
            (ship_vel - target_vel).length(),
        )
    }

    #[test]
    fn stationary_target_converges() {
        let (range, rel_speed) = simulate(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
            3000.0,
            0.1,
            2000,
        );
        assert!(range < 1.0, "range {range} after 200 s");
        assert!(rel_speed < 0.1, "relative speed {rel_speed}");
    }

    #[test]
    fn moving_target_intercept() {
        // Crossing target: 500 m out, 200 m to the side, drifting
        // at 10 m/s. Velocity feedforward + LOS closing must still
        // collapse the range instead of trailing by v/k.
        let (range, rel_speed) = simulate(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Vec3d::new(500.0, 200.0, 0.0),
            Vec3d::new(10.0, 0.0, 0.0),
            3000.0,
            0.1,
            2000,
        );
        assert!(range < 1.0, "range {range} after 200 s");
        assert!(rel_speed < 0.1, "relative speed {rel_speed}");
    }

    #[test]
    fn capture_speed_clamp() {
        // 10 m out, ship at rest, huge thrust: the braking curve
        // caps desired closing speed at BRAKE_RATE * 10 = 1.5 m/s,
        // so with VELOCITY_GAIN = 1 the command is 1.5 m/s^2 toward
        // the target — not the 3000 m/s^2 available.
        let accel = intercept_velocity(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Vec3d::new(10.0, 0.0, 0.0),
            Vec3d::ZERO,
            3000.0,
        );
        assert_close(accel.length(), 1.5, 1e-12, "10 m clamp");
        assert!(
            accel.x > 0.0 && accel.y == 0.0 && accel.z == 0.0,
            "{accel:?}"
        );
        // 1 m out: 0.15 m/s^2, well inside the capture speed gate.
        let accel = intercept_velocity(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Vec3d::new(1.0, 0.0, 0.0),
            Vec3d::ZERO,
            3000.0,
        );
        assert_close(accel.length(), 0.15, 1e-12, "1 m clamp");
    }

    #[test]
    fn thrust_clamp() {
        // Far from the target the desired velocity error far exceeds
        // the available thrust; the command magnitude is exactly the
        // thrust limit, direction preserved.
        let accel = intercept_velocity(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
            10.0,
        );
        assert_close(accel.length(), 10.0, 1e-12, "thrust clamp");
        assert!(
            accel.x > 0.0 && accel.y == 0.0 && accel.z == 0.0,
            "{accel:?}"
        );
        // Non-positive thrust commands nothing.
        assert_eq!(
            intercept_velocity(
                Vec3d::ZERO,
                Vec3d::ZERO,
                Vec3d::new(1000.0, 0.0, 0.0),
                Vec3d::ZERO,
                0.0,
            ),
            Vec3d::ZERO
        );
    }

    #[test]
    fn radial_approach_gives_zero_lateral() {
        // Ship exactly on the +X axis from the target, axis +X.
        assert_close(
            lateral_offset(Vec3d::new(100.0, 0.0, 0.0), Vec3d::ZERO, Vec3d::X),
            0.0,
            1e-12,
            "radial lateral",
        );
        // 3-4-5 offset: perpendicular component is 4 m.
        assert_close(
            lateral_offset(Vec3d::new(3.0, 4.0, 0.0), Vec3d::ZERO, Vec3d::X),
            4.0,
            1e-12,
            "3-4-5 lateral",
        );
        // Non-unit axis is normalised.
        assert_close(
            lateral_offset(
                Vec3d::new(3.0, 4.0, 0.0),
                Vec3d::ZERO,
                Vec3d::new(2.0, 0.0, 0.0),
            ),
            4.0,
            1e-12,
            "scaled axis lateral",
        );
    }

    #[test]
    fn time_to_contact_closing_and_receding() {
        // 100 m out, closing at 10 m/s -> 10 s.
        assert_close(
            time_to_contact(
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::new(-10.0, 0.0, 0.0),
                Vec3d::ZERO,
                Vec3d::ZERO,
            )
            .unwrap(),
            10.0,
            1e-12,
            "closing ttc",
        );
        // Receding -> None; zero range -> Some(0.0).
        assert!(
            time_to_contact(
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::new(10.0, 0.0, 0.0),
                Vec3d::ZERO,
                Vec3d::ZERO,
            )
            .is_none()
        );
        assert_eq!(
            time_to_contact(Vec3d::ZERO, Vec3d::ZERO, Vec3d::ZERO, Vec3d::ZERO),
            Some(0.0)
        );
    }

    #[test]
    fn approach_state_classification() {
        assert_eq!(
            approach_state(0.5, 1.0, 0.2, 2.0),
            ApproachState::CaptureCandidate
        );
        assert_eq!(
            approach_state(50.0, 5.0, 5.0, 10.0),
            ApproachState::Aligning
        );
        assert_eq!(
            approach_state(50.0, 5.0, 20.0, 10.0),
            ApproachState::Closing
        );
        assert_eq!(
            approach_state(5000.0, 20.0, 100.0, 30.0),
            ApproachState::Closing
        );
        assert_eq!(
            approach_state(5000.0, -20.0, 100.0, 30.0),
            ApproachState::Far
        );
        // Inside capture range but misaligned: not a candidate.
        assert_eq!(approach_state(0.5, 1.0, 0.2, 10.0), ApproachState::Aligning);
        assert_eq!(approach_state(f64::NAN, 1.0, 0.0, 0.0), ApproachState::Far);
    }
}
