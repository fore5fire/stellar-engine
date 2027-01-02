//! Pure-f64 EVA suit state, tether constraints, and ship/station transitions.
//!
//! This module is deliberately independent of Bevy and of the world
//! integrator. It does not integrate gravity, perform contacts, evaluate
//! capture dwell, or update rendering. The caller owns body identities and
//! the physics-world side tables; this module operates on one resolved suit
//! and one resolved carrier at a time.
//!
//! All authoritative positions and velocities are barycentric f64. Carrier
//! attitude maps carrier-local vectors into the barycentric frame. In
//! particular, exit offsets, tether hardpoint offsets, and separation
//! velocities are carrier-local at the API boundary.

use stellar_engine::physics::{BodyAttitude, Quatd, Vec3d};

/// The resolved translational state of a suit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SuitState {
    /// Barycentric position, metres.
    pub position: Vec3d,
    /// Barycentric velocity, metres per second.
    pub velocity: Vec3d,
    /// Analog suit-local thrust command. Its length is at most one; this is
    /// a control command, not a velocity or a speed limit.
    pub thrust: Vec3d,
    /// Suit-local to barycentric orientation.
    pub orientation: Quatd,
}

impl SuitState {
    /// Create a suit with no thrust command and identity orientation.
    pub fn new(position: Vec3d, velocity: Vec3d) -> Self {
        Self {
            position,
            velocity,
            thrust: Vec3d::ZERO,
            orientation: Quatd::IDENTITY,
        }
    }

    /// Set an analog thrust command, clamping its magnitude to one without
    /// changing its direction. Non-finite input clears the command rather
    /// than allowing NaNs into the suit state.
    pub fn set_thrust(&mut self, thrust: Vec3d) {
        if !thrust.is_finite() {
            self.thrust = Vec3d::ZERO;
            return;
        }
        let length_squared = thrust.length_squared();
        self.thrust = if length_squared > 1.0 {
            thrust / length_squared.sqrt()
        } else {
            thrust
        };
    }

    /// Resolve the analog command to barycentric acceleration.
    ///
    /// `full_thrust_accel` is the acceleration at unit command, in m/s².
    /// There is deliberately no free-flight speed clamp here.
    pub fn thrust_acceleration(&self, full_thrust_accel: f64) -> Vec3d {
        self.orientation * self.thrust * full_thrust_accel
    }
}

/// The resolved pose and motion of a ship or station used by EVA helpers.
///
/// The same type represents either carrier: tether and transition math does
/// not depend on the carrier's gameplay kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarrierState {
    /// Barycentric carrier-centre position, metres.
    pub position: Vec3d,
    /// Barycentric carrier-centre velocity, metres per second.
    pub velocity: Vec3d,
    /// Carrier attitude and inertial angular velocity.
    pub attitude: BodyAttitude,
}

impl CarrierState {
    /// Create a non-rotating carrier with identity orientation.
    pub fn new(position: Vec3d, velocity: Vec3d) -> Self {
        Self {
            position,
            velocity,
            attitude: BodyAttitude::identity(),
        }
    }

    /// Resolve a carrier-local point to its barycentric position and velocity.
    ///
    /// For a world offset `r = R * offset`, the point velocity is
    /// `v_carrier + ω × r`. The carrier itself is never pulled by a tether.
    pub fn point_state(&self, offset: Vec3d) -> AnchorState {
        let r = self.attitude.orientation * offset;
        AnchorState {
            position: self.position + r,
            velocity: self.velocity + self.attitude.angular_velocity.cross(r),
        }
    }

    /// Convert a barycentric point to carrier-local coordinates.
    pub fn to_local_point(&self, world_position: Vec3d) -> Vec3d {
        self.attitude.orientation.conjugate() * (world_position - self.position)
    }
}

/// Barycentric state of a resolved tether anchor point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorState {
    pub position: Vec3d,
    pub velocity: Vec3d,
}

/// A point on a ship/station to which a suit tether can be attached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TetherAnchor {
    /// The carrier centre.
    BodyCenter,
    /// A fixed point in the carrier's body-fixed frame.
    BodyPoint { offset: Vec3d },
}

impl TetherAnchor {
    /// Resolve this anchor against the current carrier state.
    pub fn resolve(self, carrier: &CarrierState) -> AnchorState {
        match self {
            Self::BodyCenter => carrier.point_state(Vec3d::ZERO),
            Self::BodyPoint { offset } => carrier.point_state(offset),
        }
    }
}

/// Tether configuration errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TetherError {
    /// The maximum length must be finite and strictly positive.
    InvalidLength,
    /// Restitution must be finite and in the inclusive range 0..=1.
    InvalidRestitution,
}

/// A one-sided distance constraint between a suit and a moving carrier point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tether {
    pub anchor: TetherAnchor,
    pub max_length_m: f64,
    /// Coefficient of restitution applied only to outward radial relative
    /// velocity when the tether becomes taut. Zero is inelastic.
    pub restitution: f64,
}

impl Tether {
    /// Create an inelastic tether with a positive finite maximum length.
    pub fn new(anchor: TetherAnchor, max_length_m: f64) -> Result<Self, TetherError> {
        Self::with_restitution(anchor, max_length_m, 0.0)
    }

    /// Create a tether with an explicit radial restitution coefficient.
    pub fn with_restitution(
        anchor: TetherAnchor,
        max_length_m: f64,
        restitution: f64,
    ) -> Result<Self, TetherError> {
        if !max_length_m.is_finite() || max_length_m <= 0.0 {
            return Err(TetherError::InvalidLength);
        }
        if !restitution.is_finite() || !(0.0..=1.0).contains(&restitution) {
            return Err(TetherError::InvalidRestitution);
        }
        Ok(Self {
            anchor,
            max_length_m,
            restitution,
        })
    }

    /// Apply the tether constraint in place.
    ///
    /// Slack tethers (including `D == L`) do nothing. An over-length suit
    /// (`D > L`) is projected onto the allowed sphere and outward radial
    /// relative velocity is removed. Tangential velocity and inward radial
    /// velocity are preserved. With restitution `e`, an outward radial speed `u`
    /// becomes `-e * u`; with the default `e = 0` it becomes zero.
    ///
    /// The anchor carrier is not moved. Terrain/contact resolution, when
    /// added by the world, must run after this projection so terrain wins.
    /// Inputs are expected to be finite; use [`Tether::new`] or
    /// [`Tether::with_restitution`] to validate the configuration.
    pub fn constrain(&self, suit: &mut SuitState, carrier: &CarrierState) -> TetherStatus {
        let anchor = self.anchor.resolve(carrier);
        let offset = suit.position - anchor.position;
        let distance = offset.length();

        if distance <= self.max_length_m {
            return TetherStatus::Slack;
        }

        // The constructor requires a positive length, so a non-slack tether
        // always has a non-zero offset and therefore a defined radial normal.
        let normal = offset / distance;
        if distance > self.max_length_m {
            suit.position = anchor.position + normal * self.max_length_m;
        }

        let relative_velocity = suit.velocity - anchor.velocity;
        let outward_speed = relative_velocity.dot(normal);
        if outward_speed > 0.0 {
            suit.velocity -= normal * (outward_speed * (1.0 + self.restitution));
        }
        TetherStatus::Taut
    }
}

/// Whether a tether constrained the suit during the last solve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TetherStatus {
    /// The suit was inside or exactly on the allowed sphere; no correction was made.
    Slack,
    /// The suit was beyond the allowed sphere and was constrained.
    Taut,
}

/// Carrier-local airlock frame used by the pure transition helpers.
///
/// This is a math descriptor, not a replacement for the physics `DockPort`.
/// An adapter should populate it from the port and resolve it using the
/// carrier's shared attitude and angular velocity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Airlock {
    /// Port origin in carrier-local coordinates, metres.
    pub offset: Vec3d,
    /// Port-local to carrier-local rotation.
    pub frame: Quatd,
}

impl Airlock {
    /// Resolve the airlock's current barycentric pose and point velocity.
    pub fn resolve(self, carrier: &CarrierState) -> AirlockState {
        let point = carrier.point_state(self.offset);
        AirlockState {
            position: point.position,
            velocity: point.velocity,
            orientation: carrier.attitude.orientation * self.frame,
        }
    }
}

/// Barycentric state of a resolved airlock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirlockState {
    pub position: Vec3d,
    pub velocity: Vec3d,
    pub orientation: Quatd,
}

/// The captured state needed to pin a suit to a ship or station airlock.
///
/// `position`, `velocity`, and `orientation` are the unmodified capture pose.
/// The residual fields are port-local and are the input to the later
/// attachment projection; boarding does not teleport the suit to an airlock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardedSuit {
    pub position: Vec3d,
    pub velocity: Vec3d,
    pub orientation: Quatd,
    pub airlock: Airlock,
    pub residual_offset: Vec3d,
    pub residual_orientation: Quatd,
}

impl BoardedSuit {
    /// Project the stored port-local residual onto the carrier's current pose.
    ///
    /// This is the pure pose calculation used by the attachment layer. It
    /// does not mutate a world or perform capture/undock bookkeeping.
    pub fn project(&self, carrier: &CarrierState) -> SuitState {
        let total_offset = self.airlock.offset + self.airlock.frame * self.residual_offset;
        let point = carrier.point_state(total_offset);
        SuitState {
            position: point.position,
            velocity: point.velocity,
            thrust: Vec3d::ZERO,
            orientation: carrier.attitude.orientation
                * self.airlock.frame
                * self.residual_orientation,
        }
    }
}

/// Spawn a free-flying suit at a ship/station exit.
///
/// `exit_offset` and `separation_velocity` are carrier-local. The suit
/// inherits the exit point's velocity, including `ω × r`, and then receives
/// the rotated separation velocity. No capture or dwell is involved.
pub fn exit_ship(ship: &CarrierState, exit_offset: Vec3d, separation_velocity: Vec3d) -> SuitState {
    let exit = ship.point_state(exit_offset);
    SuitState {
        position: exit.position,
        velocity: exit.velocity + ship.attitude.orientation * separation_velocity,
        thrust: Vec3d::ZERO,
        orientation: ship.attitude.orientation,
    }
}

/// Capture a suit for boarding without changing its barycentric pose.
///
/// The residual is stored in the supplied airlock's local frame. The caller
/// remains responsible for airlock distance/speed/alignment gates, dwell,
/// bounding the residual, and storing it in the attachment machinery.
pub fn board_ship(suit: &SuitState, ship: &CarrierState, airlock: Airlock) -> BoardedSuit {
    let port = airlock.resolve(ship);
    BoardedSuit {
        position: suit.position,
        velocity: suit.velocity,
        orientation: suit.orientation,
        airlock,
        residual_offset: port.orientation.conjugate() * (suit.position - port.position),
        residual_orientation: port.orientation.conjugate() * suit.orientation,
    }
}

/// Release a boarded suit back into free flight.
///
/// The pinned position is recomputed from the current carrier pose, then the
/// carrier point velocity and rotated separation velocity are assigned. With
/// zero separation and an unchanged carrier, position and orientation reproduce
/// the capture pose without a snap; velocity follows the carrier-point rule.
/// The separation velocity is carrier-local.
pub fn undock_ship(
    boarded: &BoardedSuit,
    ship: &CarrierState,
    separation_velocity: Vec3d,
) -> SuitState {
    let mut suit = boarded.project(ship);
    suit.velocity += ship.attitude.orientation * separation_velocity;
    suit
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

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

    #[test]
    fn thrust_is_local_analog_and_unclamped() {
        let mut suit = SuitState::new(Vec3d::ZERO, Vec3d::ZERO);
        suit.orientation = Quatd::from_rotation_z(FRAC_PI_2);
        suit.set_thrust(Vec3d::new(2.0, 0.0, 0.0));

        assert_vec_close(suit.thrust, Vec3d::X, 1.0e-12);
        assert_vec_close(suit.thrust_acceleration(2.0), Vec3d::Y * 2.0, 1.0e-12);

        // The command clamp is not a free-flight velocity clamp.
        suit.velocity = Vec3d::new(1.0e6, 0.0, 0.0);
        assert_eq!(suit.velocity, Vec3d::new(1.0e6, 0.0, 0.0));
    }

    #[test]
    fn slack_tether_is_force_free() {
        let carrier = CarrierState::new(Vec3d::ZERO, Vec3d::new(2.0, 0.0, 0.0));
        let tether = Tether::new(TetherAnchor::BodyCenter, 10.0).unwrap();
        let mut suit = SuitState::new(Vec3d::new(5.0, 0.0, 0.0), Vec3d::new(10.0, 1.0, 0.0));
        let before = suit;

        assert_eq!(tether.constrain(&mut suit, &carrier), TetherStatus::Slack);
        assert_eq!(suit, before);
    }

    #[test]
    fn taut_tether_projects_and_removes_only_outward_radial_velocity() {
        let carrier = CarrierState::new(Vec3d::ZERO, Vec3d::ZERO);
        let tether = Tether::new(TetherAnchor::BodyCenter, 10.0).unwrap();
        let mut suit = SuitState::new(Vec3d::new(12.0, 0.0, 0.0), Vec3d::new(3.0, 4.0, 0.0));

        assert_eq!(tether.constrain(&mut suit, &carrier), TetherStatus::Taut);
        assert_vec_close(suit.position, Vec3d::new(10.0, 0.0, 0.0), 1.0e-12);
        assert_vec_close(suit.velocity, Vec3d::new(0.0, 4.0, 0.0), 1.0e-12);
    }

    #[test]
    fn tether_at_limit_is_slack() {
        let carrier = CarrierState::new(Vec3d::ZERO, Vec3d::ZERO);
        let tether = Tether::new(TetherAnchor::BodyCenter, 10.0).unwrap();
        let mut suit = SuitState::new(Vec3d::new(10.0, 0.0, 0.0), Vec3d::new(2.0, 1.0, 0.0));
        let before = suit;

        assert_eq!(tether.constrain(&mut suit, &carrier), TetherStatus::Slack);
        assert_eq!(suit, before);
    }

    #[test]
    fn tether_uses_moving_rotating_anchor_and_restitution() {
        let carrier = CarrierState {
            position: Vec3d::new(100.0, 0.0, 0.0),
            velocity: Vec3d::new(2.0, 0.0, 0.0),
            attitude: BodyAttitude {
                orientation: Quatd::IDENTITY,
                angular_velocity: Vec3d::new(0.0, 0.0, 1.0),
            },
        };
        let offset = Vec3d::new(0.0, 3.0, 0.0);
        let anchor = carrier.point_state(offset);
        assert_vec_close(anchor.position, Vec3d::new(100.0, 3.0, 0.0), 1.0e-12);
        assert_vec_close(anchor.velocity, Vec3d::new(-1.0, 0.0, 0.0), 1.0e-12);

        let tether =
            Tether::with_restitution(TetherAnchor::BodyPoint { offset }, 10.0, 0.5).unwrap();
        let mut suit = SuitState::new(
            anchor.position + Vec3d::new(12.0, 0.0, 0.0),
            anchor.velocity + Vec3d::new(4.0, 2.0, 0.0),
        );

        assert_eq!(tether.constrain(&mut suit, &carrier), TetherStatus::Taut);
        assert_vec_close(
            suit.position,
            anchor.position + Vec3d::new(10.0, 0.0, 0.0),
            1.0e-12,
        );
        // Relative radial speed 4 becomes inward speed 2 at e = 0.5;
        // tangential relative velocity remains 2.
        assert_vec_close(
            suit.velocity,
            anchor.velocity + Vec3d::new(-2.0, 2.0, 0.0),
            1.0e-12,
        );
    }

    #[test]
    fn tether_configuration_is_validated() {
        assert_eq!(
            Tether::new(TetherAnchor::BodyCenter, 0.0),
            Err(TetherError::InvalidLength)
        );
        assert_eq!(
            Tether::with_restitution(TetherAnchor::BodyCenter, 10.0, 1.1),
            Err(TetherError::InvalidRestitution)
        );
    }

    #[test]
    fn exit_inherits_ship_motion_and_applies_local_separation() {
        let ship = CarrierState {
            position: Vec3d::new(1.0e6, -2.0, 3.0),
            velocity: Vec3d::new(10.0, 20.0, 30.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 2.0),
            },
        };

        let suit = exit_ship(&ship, Vec3d::new(0.0, 2.0, 0.0), Vec3d::new(0.5, 0.0, 0.0));

        // R_z(90°) maps the local +Y exit offset to barycentric -X.
        assert_vec_close(suit.position, Vec3d::new(999_998.0, -2.0, 3.0), 1.0e-9);
        // ω × r = (0, -4, 0), and local +X separation maps to +Y.
        assert_vec_close(suit.velocity, Vec3d::new(10.0, 16.5, 30.0), 1.0e-12);
        assert_eq!(suit.thrust, Vec3d::ZERO);
        assert_quat_close(suit.orientation, ship.attitude.orientation);
    }

    #[test]
    fn boarding_preserves_capture_pose_and_stores_residual() {
        let ship = CarrierState {
            position: Vec3d::new(10.0, 20.0, 30.0),
            velocity: Vec3d::new(1.0, 2.0, 3.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 0.5),
            },
        };
        let airlock = Airlock {
            offset: Vec3d::new(0.0, 0.0, 2.0),
            frame: Quatd::from_rotation_x(0.2),
        };
        let port = airlock.resolve(&ship);
        let residual_offset = Vec3d::new(0.2, -0.1, 0.3);
        let suit = SuitState {
            position: port.position + port.orientation * residual_offset,
            velocity: Vec3d::new(4.0, 5.0, 6.0),
            thrust: Vec3d::new(1.0, 0.0, 0.0),
            orientation: Quatd::from_rotation_x(0.3),
        };
        let before = suit;

        let boarded = board_ship(&suit, &ship, airlock);

        assert_eq!(suit, before, "boarding must not mutate the free suit");
        assert_eq!(boarded.position, before.position);
        assert_eq!(boarded.velocity, before.velocity);
        assert_quat_close(boarded.orientation, before.orientation);
        assert_vec_close(boarded.residual_offset, residual_offset, 1.0e-12);
        assert_quat_close(
            port.orientation * boarded.residual_orientation,
            before.orientation,
        );

        // Projecting the residual at the same carrier pose is a no-op.
        let projected = boarded.project(&ship);
        assert_vec_close(projected.position, before.position, 1.0e-12);
        assert_quat_close(projected.orientation, before.orientation);
    }

    #[test]
    fn undock_restores_free_velocity_without_position_snap() {
        let ship = CarrierState {
            position: Vec3d::new(10.0, 20.0, 30.0),
            velocity: Vec3d::new(1.0, 2.0, 3.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 0.5),
            },
        };
        let airlock = Airlock {
            offset: Vec3d::new(0.0, 0.0, 2.0),
            frame: Quatd::from_rotation_x(0.2),
        };
        let port = airlock.resolve(&ship);
        let residual_offset = Vec3d::new(0.2, -0.1, 0.3);
        let suit = SuitState {
            position: port.position + port.orientation * residual_offset,
            velocity: Vec3d::new(4.0, 5.0, 6.0),
            thrust: Vec3d::new(1.0, 0.0, 0.0),
            orientation: Quatd::from_rotation_x(0.3),
        };
        let boarded = board_ship(&suit, &ship, airlock);
        let separation = Vec3d::new(0.25, 0.0, 0.0);

        let released = undock_ship(&boarded, &ship, separation);

        assert_vec_close(released.position, suit.position, 1.0e-12);
        let total_offset = airlock.offset + airlock.frame * residual_offset;
        let r = ship.attitude.orientation * total_offset;
        let expected_velocity = ship.velocity
            + ship.attitude.angular_velocity.cross(r)
            + ship.attitude.orientation * separation;
        assert_vec_close(released.velocity, expected_velocity, 1.0e-12);
        assert_eq!(released.thrust, Vec3d::ZERO);
        assert_quat_close(released.orientation, suit.orientation);
    }
}
