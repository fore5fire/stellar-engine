//! Pure resolved-state ship/station ↔ suit boarding transitions.
//!
//! This module is deliberately independent of Bevy, rendering, and the world
//! integrator. It reuses the EVA carrier/airlock math while adding capture
//! gates, independent dwell records, and residual poses for a free suit that
//! is about to become pinned. The caller owns body/port identities and the
//! physics attachment insertion; this module supplies the pure transition
//! state and projection math.
//!
//! All positions and velocities are barycentric f64. Carrier attitude and
//! angular velocity come from [`CarrierState`], so port motion includes the
//! shared `ω × r` term. An airlock descriptor can be obtained from a physics
//! [`DockPort`] with [`airlock_from_port`]; the port's separate angular-velocity
//! field is intentionally not used as a second source of carrier attitude.
//!
//! Capture is a gate → dwell → residual-pose operation. Acceptance does not
//! modify the free suit's position or velocity and does not snap it to the
//! port origin. The returned [`BoardedSuit`] stores the complete residual in
//! the port-local frame for the existing attachment projection. Undocking
//! restores free-flight velocity; tether and surface support must be
//! re-evaluated by the caller after release.

use std::collections::BTreeMap;

use stellar_engine::physics::{BodyId, DockPort, PortId, Quatd, Vec3d};

pub use crate::eva::{Airlock, CarrierState, SuitState};

/// Default maximum suit-to-port distance, in metres.
pub const DEFAULT_MAX_DISTANCE_M: f64 = 0.3;
/// Default maximum lateral suit-to-port offset, in metres.
pub const DEFAULT_MAX_LATERAL_M: f64 = 0.1;
/// Default maximum suit velocity relative to the moving port, in m/s.
pub const DEFAULT_MAX_RELATIVE_SPEED_MPS: f64 = 0.2;
/// Default maximum alignment error, in radians (five degrees).
pub const DEFAULT_MAX_ANGLE_RAD: f64 = 0.087_266_462_599_716_47;
/// Default continuous capture dwell, in seconds.
pub const DEFAULT_DWELL_S: f64 = 0.5;

/// Human capture gates for a suit entering a ship or station airlock.
///
/// These are EVA-specific values; the generic ADR-0006 ship-docking defaults
/// remain unchanged. All limits are configurable for content-specific approach
/// geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptureCriteria {
    pub max_distance_m: f64,
    pub max_lateral_m: f64,
    pub max_relative_speed_mps: f64,
    /// Maximum angle between the port's outward +Z axis and the approach
    /// docking-interface +Z axis. Both axes use the same outward-interface
    /// convention; face-in look adapters must supply the appropriate frame.
    pub max_angle_rad: f64,
    pub dwell_s: f64,
}

impl Default for CaptureCriteria {
    fn default() -> Self {
        Self {
            max_distance_m: DEFAULT_MAX_DISTANCE_M,
            max_lateral_m: DEFAULT_MAX_LATERAL_M,
            max_relative_speed_mps: DEFAULT_MAX_RELATIVE_SPEED_MPS,
            max_angle_rad: DEFAULT_MAX_ANGLE_RAD,
            dwell_s: DEFAULT_DWELL_S,
        }
    }
}

/// Why a capture evaluation did not accept the suit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureReject {
    /// A resolved state contains a non-finite or otherwise unusable value.
    InvalidState,
    /// A gate limit is non-finite, negative, or outside its valid domain.
    InvalidCriteria,
    /// The fixed-step duration is non-finite or negative.
    InvalidDt,
    /// The suit is farther than `max_distance_m` from the port.
    TooFar,
    /// The suit's port-axis-perpendicular offset exceeds the lateral limit.
    LateralTooLarge,
    /// The suit is moving too quickly relative to the moving port.
    TooFast,
    /// The suit and port docking-interface axes are misaligned.
    Misaligned,
}

/// Result of one fixed-step capture evaluation.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureOutcome {
    /// All gates passed and dwell completed. The free suit was not mutated;
    /// `boarded` contains its unchanged capture pose and port-local residual.
    Accepted {
        boarded: BoardedSuit,
        residual_offset: Vec3d,
    },
    /// All instantaneous gates passed, but more simulated dwell is required.
    Pending { dwell_s: f64 },
    /// A gate or input validation failed; this candidate's dwell was reset.
    Rejected(CaptureReject),
}

/// Identity of one independent boarding candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaptureKey {
    pub suit: BodyId,
    pub carrier: BodyId,
    pub port: PortId,
}

impl CaptureKey {
    pub const fn new(suit: BodyId, carrier: BodyId, port: PortId) -> Self {
        Self {
            suit,
            carrier,
            port,
        }
    }
}

/// Persistent dwell records keyed by `(suit, carrier, port)`.
///
/// A `BTreeMap` keeps evaluation and snapshot ordering deterministic. Failure
/// of one candidate cannot erase another candidate's dwell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureTracker {
    dwell: BTreeMap<CaptureKey, f64>,
}

impl CaptureTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dwell_s(&self, key: CaptureKey) -> f64 {
        self.dwell.get(&key).copied().unwrap_or(0.0)
    }

    pub fn reset(&mut self, key: CaptureKey) {
        self.dwell.remove(&key);
    }

    /// Evaluate one candidate using the supplied fixed simulation step.
    pub fn evaluate(
        &mut self,
        key: CaptureKey,
        suit: &SuitState,
        approach: BoardingApproach,
        carrier: &CarrierState,
        airlock: Airlock,
        criteria: &CaptureCriteria,
        dt: f64,
    ) -> CaptureOutcome {
        evaluate_capture(self, key, suit, approach, carrier, airlock, criteria, dt)
    }
}

/// Docking-interface orientation and its fixed relation to suit look.
///
/// Let `L` be the suit look orientation, `A` the docking-interface
/// orientation, and `F = look_to_interface`. The adapter convention is
/// `A = L * F⁻¹`, so reconstructing look from interface is `L = A * F`.
/// With the identity adapter, interface and look are the same orientation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardingApproach {
    interface: Quatd,
    look_to_interface: Quatd,
}

impl BoardingApproach {
    /// Use the suit look orientation directly as the docking interface.
    pub fn from_look(look: Quatd) -> Self {
        Self {
            interface: look,
            look_to_interface: Quatd::IDENTITY,
        }
    }

    /// Adapt a look orientation through a fixed look-to-interface rotation.
    ///
    /// This supports a face-in EVA approach without changing the shared
    /// docking gate's same-outward-axis alignment rule.
    pub fn from_look_with_adapter(look: Quatd, look_to_interface: Quatd) -> Self {
        Self {
            interface: look * look_to_interface.conjugate(),
            look_to_interface,
        }
    }

    pub fn interface(&self) -> Quatd {
        self.interface
    }

    pub fn look_to_interface(&self) -> Quatd {
        self.look_to_interface
    }
}

/// The captured state needed to pin a suit to a ship or station airlock.
///
/// `position`, `velocity`, and `orientation` are the unmodified capture pose;
/// `orientation` is the suit look orientation. `residual_offset` and
/// `residual_interface` are port-local. The fixed look adapter is retained so
/// projection reconstructs look without a roll/yaw snap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardedSuit {
    pub position: Vec3d,
    pub velocity: Vec3d,
    pub orientation: Quatd,
    pub airlock: Airlock,
    pub residual_offset: Vec3d,
    /// Port-local docking-interface orientation `W⁻¹ * A`.
    pub residual_interface: Quatd,
    /// Fixed look-local to interface-local rotation.
    pub look_to_interface: Quatd,
}

impl BoardedSuit {
    /// Resolve the current barycentric docking-interface orientation.
    pub fn interface_orientation(&self, carrier: &CarrierState) -> Quatd {
        carrier.attitude.orientation * self.airlock.frame * self.residual_interface
    }

    /// Project the stored port-local residual onto the carrier's current pose.
    ///
    /// This is the pure pose calculation used by the attachment layer. It does
    /// not mutate a world or perform capture/undock bookkeeping. Position and
    /// velocity become the carrier point state; look is reconstructed through
    /// the fixed interface adapter.
    pub fn project(&self, carrier: &CarrierState) -> SuitState {
        let total_offset = self.airlock.offset + self.airlock.frame * self.residual_offset;
        let point = carrier.point_state(total_offset);
        SuitState {
            position: point.position,
            velocity: point.velocity,
            thrust: Vec3d::ZERO,
            orientation: self.interface_orientation(carrier) * self.look_to_interface,
        }
    }
}

/// Copy the port geometry from a physics dock port into the resolved EVA
/// airlock descriptor.
///
/// Carrier orientation and spin deliberately come from [`CarrierState`], not
/// from `DockPort::angular_velocity`, when evaluating capture or projection.
pub fn airlock_from_port(port: &DockPort) -> Airlock {
    Airlock {
        offset: port.offset,
        frame: port.frame,
    }
}

/// Spawn a free suit from either a ship or a station exit.
///
/// `exit_offset` and `separation_velocity` are carrier-local. The suit inherits
/// the exit point's velocity, including `ω × r`, and receives the rotated
/// separation velocity. This is a spawn, not a capture, and requires no dwell.
/// The caller should keep the separation small (about 1 m/s or less).
pub fn exit_to_suit(
    carrier: &CarrierState,
    exit_offset: Vec3d,
    separation_velocity: Vec3d,
) -> SuitState {
    crate::eva::exit_ship(carrier, exit_offset, separation_velocity)
}

/// Release a boarded suit into free flight.
///
/// The pinned pose is recomputed from the current carrier pose before release,
/// so the residual remains port-local while the carrier moves or rotates. The
/// released velocity is the carrier point velocity plus the rotated local
/// separation velocity. With zero separation and an unchanged carrier, a suit
/// captured at the carrier point velocity has no position or velocity snap.
/// Tether and surface constraints are intentionally left to the world caller.
pub fn undock_to_suit(
    boarded: &BoardedSuit,
    carrier: &CarrierState,
    separation_velocity: Vec3d,
) -> SuitState {
    let mut suit = boarded.project(carrier);
    suit.velocity += carrier.attitude.orientation * separation_velocity;
    suit
}

/// Evaluate distance, lateral, relative-speed, alignment, and dwell gates for
/// a free suit at one resolved airlock.
///
/// Every rejected gate resets only `key`'s dwell. A positive finite `dt`
/// accumulates simulated time only while all instantaneous gates pass. A zero
/// step leaves dwell unchanged; a negative or non-finite step is rejected.
/// Acceptance stores the residual using the unmodified suit pose and resets
/// that candidate's dwell. The returned [`BoardedSuit`] can be passed to the
/// existing attachment projection and later to [`undock_to_suit`].
pub fn evaluate_capture(
    tracker: &mut CaptureTracker,
    key: CaptureKey,
    suit: &SuitState,
    approach: BoardingApproach,
    carrier: &CarrierState,
    airlock: Airlock,
    criteria: &CaptureCriteria,
    dt: f64,
) -> CaptureOutcome {
    if !valid_criteria(criteria) {
        return reject(tracker, key, CaptureReject::InvalidCriteria);
    }
    if dt.is_nan() || dt.is_infinite() || dt < 0.0 {
        return reject(tracker, key, CaptureReject::InvalidDt);
    }
    if !valid_resolved_state(suit, approach, carrier, airlock) {
        return reject(tracker, key, CaptureReject::InvalidState);
    }

    let port = airlock.resolve(carrier);
    if !port.position.is_finite() || !port.velocity.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }

    // The suit body centre is the v0.3 capture reference. In particular, no
    // eye, render point, or f32 frame-local coordinate enters these gates.
    let offset = suit.position - port.position;
    let distance = offset.length();
    if !offset.is_finite() || !distance.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }
    if distance > criteria.max_distance_m {
        return reject(tracker, key, CaptureReject::TooFar);
    }

    let port_axis = port.orientation * Vec3d::Z;
    let approach_axis = approach.interface() * Vec3d::Z;
    if !port_axis.is_finite() || !approach_axis.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }
    let axial = offset.dot(port_axis);
    let lateral = offset - port_axis * axial;
    let lateral_distance = lateral.length();
    if !axial.is_finite() || !lateral_distance.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }
    if lateral_distance > criteria.max_lateral_m {
        return reject(tracker, key, CaptureReject::LateralTooLarge);
    }

    let relative_speed = (suit.velocity - port.velocity).length();
    if !relative_speed.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }
    if relative_speed > criteria.max_relative_speed_mps {
        return reject(tracker, key, CaptureReject::TooFast);
    }

    let alignment = port_axis.dot(approach_axis);
    if !alignment.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidState);
    }
    if alignment < criteria.max_angle_rad.cos() {
        return reject(tracker, key, CaptureReject::Misaligned);
    }

    let dwell_s = tracker.dwell_s(key);
    if dt == 0.0 {
        return CaptureOutcome::Pending { dwell_s };
    }

    let next_dwell = dwell_s + dt;
    if !next_dwell.is_finite() {
        return reject(tracker, key, CaptureReject::InvalidDt);
    }
    if next_dwell < criteria.dwell_s {
        tracker.dwell.insert(key, next_dwell);
        return CaptureOutcome::Pending {
            dwell_s: next_dwell,
        };
    }

    tracker.reset(key);
    let residual_offset = port.orientation.conjugate() * offset;
    let residual_interface = port.orientation.conjugate() * approach.interface();
    let boarded = BoardedSuit {
        position: suit.position,
        velocity: suit.velocity,
        orientation: suit.orientation,
        airlock,
        residual_offset,
        residual_interface,
        look_to_interface: approach.look_to_interface(),
    };
    CaptureOutcome::Accepted {
        residual_offset,
        boarded,
    }
}

fn reject(tracker: &mut CaptureTracker, key: CaptureKey, reason: CaptureReject) -> CaptureOutcome {
    tracker.reset(key);
    CaptureOutcome::Rejected(reason)
}

fn valid_criteria(criteria: &CaptureCriteria) -> bool {
    let nonnegative_finite = |value: f64| value.is_finite() && value >= 0.0;
    nonnegative_finite(criteria.max_distance_m)
        && nonnegative_finite(criteria.max_lateral_m)
        && nonnegative_finite(criteria.max_relative_speed_mps)
        && nonnegative_finite(criteria.dwell_s)
        && criteria.max_angle_rad.is_finite()
        && (0.0..=std::f64::consts::PI).contains(&criteria.max_angle_rad)
}

fn valid_resolved_state(
    suit: &SuitState,
    approach: BoardingApproach,
    carrier: &CarrierState,
    airlock: Airlock,
) -> bool {
    suit.position.is_finite()
        && suit.velocity.is_finite()
        && valid_quaternion(suit.orientation)
        && valid_quaternion(approach.interface())
        && valid_quaternion(approach.look_to_interface())
        && carrier.position.is_finite()
        && carrier.velocity.is_finite()
        && carrier.attitude.angular_velocity.is_finite()
        && valid_quaternion(carrier.attitude.orientation)
        && airlock.offset.is_finite()
        && valid_quaternion(airlock.frame)
}

fn valid_quaternion(value: Quatd) -> bool {
    if !value.x.is_finite() || !value.y.is_finite() || !value.z.is_finite() || !value.w.is_finite()
    {
        return false;
    }
    let length_squared = value.length_squared();
    length_squared.is_finite() && (length_squared - 1.0).abs() <= 1.0e-6
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;
    use stellar_engine::physics::BodyAttitude;

    fn assert_vec_close(actual: Vec3d, expected: Vec3d, tolerance: f64) {
        assert!(
            actual.distance(expected) <= tolerance,
            "expected {expected:?}, got {actual:?} (distance {})",
            actual.distance(expected)
        );
    }

    fn assert_quat_close(actual: Quatd, expected: Quatd) {
        // q and -q represent the same rotation.
        assert!(
            (actual.dot(expected).abs() - 1.0).abs() <= 1.0e-12,
            "expected {expected:?}, got {actual:?}"
        );
    }

    fn assert_pending(outcome: &CaptureOutcome, expected_dwell: f64) {
        match outcome {
            CaptureOutcome::Pending { dwell_s } => {
                assert!((dwell_s - expected_dwell).abs() <= 1.0e-12);
            }
            other => panic!("expected pending capture, got {other:?}"),
        }
    }

    fn key(port: u64) -> CaptureKey {
        CaptureKey::new(BodyId(1), BodyId(2), PortId(port))
    }

    fn static_carrier() -> CarrierState {
        CarrierState {
            position: Vec3d::new(1.0e6, -2.0, 3.0),
            velocity: Vec3d::new(10.0, 20.0, 30.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::ZERO,
            },
        }
    }

    fn test_airlock() -> Airlock {
        Airlock {
            offset: Vec3d::new(0.0, 0.0, 2.0),
            frame: Quatd::from_rotation_x(0.2),
        }
    }

    fn suit_at_port(
        carrier: &CarrierState,
        airlock: Airlock,
        residual: Vec3d,
        relative_velocity: Vec3d,
    ) -> SuitState {
        let port = airlock.resolve(carrier);
        SuitState {
            position: port.position + port.orientation * residual,
            velocity: port.velocity + relative_velocity,
            thrust: Vec3d::ZERO,
            orientation: port.orientation,
        }
    }

    fn evaluate_look_capture(
        tracker: &mut CaptureTracker,
        key: CaptureKey,
        suit: &SuitState,
        carrier: &CarrierState,
        airlock: Airlock,
        criteria: &CaptureCriteria,
        dt: f64,
    ) -> CaptureOutcome {
        tracker.evaluate(
            key,
            suit,
            BoardingApproach::from_look(suit.orientation),
            carrier,
            airlock,
            criteria,
            dt,
        )
    }

    #[test]
    fn exit_to_suit_inherits_ship_or_station_motion() {
        let carrier = CarrierState {
            position: Vec3d::new(1.0e6, -2.0, 3.0),
            velocity: Vec3d::new(10.0, 20.0, 30.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 2.0),
            },
        };

        let suit = exit_to_suit(
            &carrier,
            Vec3d::new(0.0, 2.0, 0.0),
            Vec3d::new(0.5, 0.0, 0.0),
        );

        // R_z(90°) maps the local +Y exit offset to barycentric -X.
        assert_vec_close(suit.position, Vec3d::new(999_998.0, -2.0, 3.0), 1.0e-9);
        // ω × r = (0, -4, 0), and local +X separation maps to +Y.
        assert_vec_close(suit.velocity, Vec3d::new(10.0, 16.5, 30.0), 1.0e-12);
        assert_eq!(suit.thrust, Vec3d::ZERO);
        assert_quat_close(suit.orientation, carrier.attitude.orientation);
    }

    #[test]
    fn boarding_capture_requires_dwell_and_preserves_pose() {
        let carrier = static_carrier();
        let airlock = test_airlock();
        let residual = Vec3d::new(0.08, -0.04, 0.06);
        let suit = suit_at_port(&carrier, airlock, residual, Vec3d::new(0.05, -0.03, 0.02));
        let before = suit;
        let criteria = CaptureCriteria::default();
        let mut tracker = CaptureTracker::new();
        let candidate = key(1);

        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                candidate,
                &suit,
                &carrier,
                airlock,
                &criteria,
                0.2,
            ),
            0.2,
        );
        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                candidate,
                &suit,
                &carrier,
                airlock,
                &criteria,
                0.2,
            ),
            0.4,
        );
        assert_eq!(suit, before, "capture evaluation must not mutate the suit");

        let outcome = evaluate_look_capture(
            &mut tracker,
            candidate,
            &suit,
            &carrier,
            airlock,
            &criteria,
            0.2,
        );
        let (boarded, residual_offset) = match outcome {
            CaptureOutcome::Accepted {
                boarded,
                residual_offset,
            } => (boarded, residual_offset),
            other => panic!("expected capture acceptance, got {other:?}"),
        };

        assert_eq!(boarded.position, before.position);
        assert_eq!(boarded.velocity, before.velocity);
        assert_quat_close(boarded.orientation, before.orientation);
        assert_vec_close(residual_offset, residual, 1.0e-9);
        assert_eq!(residual_offset, boarded.residual_offset);
        assert!(residual_offset.length() <= criteria.max_distance_m + 1.0e-12);
        assert_eq!(tracker.dwell_s(candidate), 0.0);

        // At the capture pose, attachment projection reproduces the residual
        // position and orientation rather than teleporting to the port origin.
        let projected = boarded.project(&carrier);
        assert_vec_close(projected.position, before.position, 1.0e-9);
        assert_quat_close(projected.orientation, before.orientation);
        assert_eq!(projected.thrust, Vec3d::ZERO);
    }

    #[test]
    fn boarding_capture_gates_reject_and_reset_dwell() {
        let carrier = static_carrier();
        let airlock = test_airlock();
        let port = airlock.resolve(&carrier);
        let base = suit_at_port(&carrier, airlock, Vec3d::ZERO, Vec3d::ZERO);
        let criteria = CaptureCriteria::default();

        let too_far = SuitState {
            position: base.position + port.orientation * Vec3d::X * 0.4,
            ..base
        };
        let too_lateral = SuitState {
            position: base.position + port.orientation * Vec3d::Y * 0.2,
            ..base
        };
        let too_fast = SuitState {
            velocity: base.velocity + Vec3d::X * 0.3,
            ..base
        };
        let misaligned = SuitState {
            orientation: port.orientation * Quatd::from_rotation_y(FRAC_PI_2),
            ..base
        };

        for (suit, expected) in [
            (too_far, CaptureReject::TooFar),
            (too_lateral, CaptureReject::LateralTooLarge),
            (too_fast, CaptureReject::TooFast),
            (misaligned, CaptureReject::Misaligned),
        ] {
            let mut tracker = CaptureTracker::new();
            let outcome = evaluate_look_capture(
                &mut tracker,
                key(10),
                &suit,
                &carrier,
                airlock,
                &criteria,
                0.1,
            );
            assert_eq!(outcome, CaptureOutcome::Rejected(expected));
            assert_eq!(tracker.dwell_s(key(10)), 0.0);
        }

        let first = key(11);
        let second = key(12);
        let mut tracker = CaptureTracker::new();
        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                first,
                &base,
                &carrier,
                airlock,
                &criteria,
                0.3,
            ),
            0.3,
        );
        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                second,
                &base,
                &carrier,
                airlock,
                &criteria,
                0.2,
            ),
            0.2,
        );
        assert_eq!(
            evaluate_look_capture(
                &mut tracker,
                first,
                &too_fast,
                &carrier,
                airlock,
                &criteria,
                0.1,
            ),
            CaptureOutcome::Rejected(CaptureReject::TooFast)
        );
        assert_eq!(tracker.dwell_s(first), 0.0);
        assert_eq!(tracker.dwell_s(second), 0.2);
        // A failed attempt did not leave dwell available for the next try.
        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                first,
                &base,
                &carrier,
                airlock,
                &criteria,
                0.3,
            ),
            0.3,
        );
        // Pausing/zero dt consumes no additional simulated dwell.
        assert_pending(
            &evaluate_look_capture(
                &mut tracker,
                second,
                &base,
                &carrier,
                airlock,
                &criteria,
                0.0,
            ),
            0.2,
        );
    }

    #[test]
    fn boarding_residual_orientation_preserves_look_adapter() {
        let carrier = static_carrier();
        let airlock = test_airlock();
        let port = airlock.resolve(&carrier);
        let residual = Vec3d::new(0.08, -0.04, 0.06);
        let interface = port.orientation * Quatd::from_rotation_y(0.03);
        let look_to_interface = Quatd::from_rotation_z(0.4);
        let look = interface * look_to_interface;
        let suit = SuitState {
            position: port.position + port.orientation * residual,
            velocity: port.velocity,
            thrust: Vec3d::ZERO,
            orientation: look,
        };
        let approach = BoardingApproach::from_look_with_adapter(look, look_to_interface);
        let mut tracker = CaptureTracker::new();
        let outcome = tracker.evaluate(
            key(20),
            &suit,
            approach,
            &carrier,
            airlock,
            &CaptureCriteria::default(),
            0.5,
        );
        let boarded = match outcome {
            CaptureOutcome::Accepted { boarded, .. } => boarded,
            other => panic!("expected capture acceptance, got {other:?}"),
        };

        assert_quat_close(boarded.residual_interface, Quatd::from_rotation_y(0.03));
        let projected = boarded.project(&carrier);
        assert_vec_close(projected.position, suit.position, 1.0e-9);
        assert_quat_close(projected.orientation, look);
    }

    #[test]
    fn undocking_restores_free_velocity_without_a_snap() {
        let carrier = CarrierState {
            position: Vec3d::new(100.0, 200.0, 300.0),
            velocity: Vec3d::new(2.0, -3.0, 4.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 0.5),
            },
        };
        let airlock = test_airlock();
        let residual = Vec3d::new(0.08, -0.04, 0.06);
        let total_offset = airlock.offset + airlock.frame * residual;
        let port = airlock.resolve(&carrier);
        // Match the moving point at the residual pose, so capture and release
        // both preserve velocity as well as position when separation is zero.
        let suit = SuitState {
            position: port.position + port.orientation * residual,
            velocity: carrier.point_state(total_offset).velocity,
            thrust: Vec3d::ZERO,
            orientation: port.orientation,
        };
        let before = suit;
        let criteria = CaptureCriteria::default();
        let mut tracker = CaptureTracker::new();
        let outcome = evaluate_look_capture(
            &mut tracker,
            key(30),
            &suit,
            &carrier,
            airlock,
            &criteria,
            0.5,
        );
        let boarded = match outcome {
            CaptureOutcome::Accepted { boarded, .. } => boarded,
            other => panic!("expected capture acceptance, got {other:?}"),
        };

        let separation = Vec3d::new(0.25, 0.0, 0.0);
        let released = undock_to_suit(&boarded, &carrier, separation);
        assert_vec_close(released.position, before.position, 1.0e-12);
        let expected_velocity =
            carrier.point_state(total_offset).velocity + carrier.attitude.orientation * separation;
        assert_vec_close(released.velocity, expected_velocity, 1.0e-12);
        assert_eq!(released.thrust, Vec3d::ZERO);
        assert_quat_close(released.orientation, before.orientation);

        // The same residual is projected through a moved carrier, not cached
        // as a barycentric offset from the original capture.
        let moved = CarrierState {
            position: carrier.position + Vec3d::new(100.0, -50.0, 25.0),
            velocity: carrier.velocity + Vec3d::new(1.0, 2.0, -1.0),
            attitude: carrier.attitude,
        };
        let projected = boarded.project(&moved);
        let released_moved = undock_to_suit(&boarded, &moved, separation);
        assert_vec_close(released_moved.position, projected.position, 1.0e-12);
        assert_vec_close(
            released_moved.velocity,
            projected.velocity + moved.attitude.orientation * separation,
            1.0e-12,
        );
    }

    #[test]
    fn physics_port_adapter_uses_shared_carrier_attitude() {
        let port = DockPort::new(PortId(7), BodyId(3), Vec3d::new(1.0, 2.0, 3.0))
            .with_frame(Quatd::from_rotation_x(0.2));
        let airlock = airlock_from_port(&port);
        assert_eq!(airlock.offset, port.offset);
        assert_quat_close(airlock.frame, port.frame);

        let carrier = static_carrier();
        let resolved = airlock.resolve(&carrier);
        let point = carrier.point_state(port.offset);
        assert_vec_close(resolved.position, point.position, 1.0e-12);
        assert_vec_close(resolved.velocity, point.velocity, 1.0e-12);
        assert_quat_close(
            resolved.orientation,
            carrier.attitude.orientation * port.frame,
        );
    }
}
