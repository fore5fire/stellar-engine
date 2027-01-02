//! Pure-f64 surface-vehicle driving on a tangent-plane [`Heightfield`].
//!
//! This is the driving core, not a vehicle actor or a replacement for the
//! swept collision contract in `docs/research/vehicles.md`. Coordinates are
//! patch-local metres `(x, y, z)` (east, north, up), and all authoritative
//! state is f64. The baked heightfield is the only terrain authority; outside
//! the patch the analytic datum is `h = 0` with normal `+Z`.
//!
//! Each wheel has a fixed body-local mount and forward axis. Suspension
//! compression moves the wheel along the body's local up axis. Contact normal
//! force, slip-based longitudinal/lateral tire forces, motor torque, and brake
//! torque are evaluated per wheel. Traction is gated independently using the
//! contact normal, so a steep wheel cannot contribute drive or braking force.
//! Grounded support is projected out of residual penetration and inward normal
//! velocity is removed without discarding tangential motion.
//!
//! The module deliberately does not implement hull sweeps, actor/actor
//! contacts, terrain velocity, EVA transitions, rendering, or snapshot wiring.
//! Those remain follow-up work. It is intentionally not registered in
//! `main.rs` yet; see the task report for standalone verification.

use crate::terrain::{Heightfield, height_at, surface_normal};
use stellar_engine::physics::{Quatd, Vec3d};

/// Largest integration step used by the driving core, in seconds.
pub const MAX_MICRO_STEP_S: f64 = 1.0 / 60.0;
/// Default gravitational acceleration magnitude, in m/s².
pub const DEFAULT_GRAVITY_M_S2: f64 = 9.81;
/// Default ground-snap distance, in metres.
pub const DEFAULT_GROUND_SNAP_M: f64 = 0.08;
/// Default largest upward wheel step, in metres.
pub const DEFAULT_MAX_STEP_HEIGHT_M: f64 = 0.35;
/// Default maximum suspension travel, in metres.
pub const DEFAULT_MAX_SUSPENSION_TRAVEL_M: f64 = 0.25;
/// Default wheel radius, in metres.
pub const DEFAULT_WHEEL_RADIUS_M: f64 = 0.35;
/// Default maximum steering angle, in radians.
pub const DEFAULT_MAX_STEER_ANGLE_RAD: f64 = 0.5;
/// Default drive-slope limit: approximately 35 degrees from horizontal.
pub const DEFAULT_MAX_DRIVE_SLOPE_COS: f64 = 0.819_152_044_288_992;
/// Relative normal speed below which a separating contact is still grounded.
/// This small tolerance avoids contact flicker at a numeric zero crossing.
pub const CONTACT_VELOCITY_TOLERANCE_M_S: f64 = 0.25;

/// Content and vehicle parameters for the driving core.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleConfig {
    /// Chassis mass, kg.
    pub mass_kg: f64,
    /// Scalar chassis inertia, kg m². A scalar keeps this core small; a full
    /// inertia tensor can be introduced by the rigid-body actor later.
    pub inertia_kg_m2: f64,
    /// Gravitational acceleration magnitude along patch `-Z`, m/s².
    pub gravity_m_s2: f64,
    /// Suspension spring stiffness per wheel, N/m.
    pub suspension_stiffness_n_per_m: f64,
    /// Suspension damping per wheel, N s/m.
    pub suspension_damping_n_s_per_m: f64,
    /// Maximum normal force per wheel, N.
    pub max_suspension_force_n: f64,
    /// Maximum suspension compression per wheel, m.
    pub max_suspension_travel_m: f64,
    /// Wheel radius, m.
    pub wheel_radius_m: f64,
    /// Wheel spin inertia, kg m².
    pub wheel_inertia_kg_m2: f64,
    /// Motor torque at unit throttle, N m.
    pub max_motor_torque_nm: f64,
    /// Brake torque at unit brake input, N m.
    pub max_brake_torque_nm: f64,
    /// Longitudinal slip stiffness, N per (m/s).
    pub longitudinal_stiffness_n_per_m_s: f64,
    /// Lateral slip stiffness, N per (m/s).
    pub lateral_stiffness_n_per_m_s: f64,
    /// Coulomb friction coefficient used for the combined tire-force ellipse.
    pub friction_coefficient: f64,
    /// Minimum `dot(contact_normal, radial_up)` for tangential traction.
    pub max_drive_slope_cos: f64,
    /// Distance within which a wheel can be grounded, m.
    pub ground_snap_m: f64,
    /// Largest upward candidate support step accepted while grounded, m.
    pub max_step_height_m: f64,
    /// Maximum steering angle at unit steering input, radians.
    pub max_steer_angle_rad: f64,
}

impl Default for VehicleConfig {
    fn default() -> Self {
        Self {
            mass_kg: 1_200.0,
            inertia_kg_m2: 1_800.0,
            gravity_m_s2: DEFAULT_GRAVITY_M_S2,
            suspension_stiffness_n_per_m: 35_000.0,
            suspension_damping_n_s_per_m: 3_500.0,
            max_suspension_force_n: 12_000.0,
            max_suspension_travel_m: DEFAULT_MAX_SUSPENSION_TRAVEL_M,
            wheel_radius_m: DEFAULT_WHEEL_RADIUS_M,
            wheel_inertia_kg_m2: 2.0,
            max_motor_torque_nm: 120.0,
            max_brake_torque_nm: 180.0,
            longitudinal_stiffness_n_per_m_s: 1_800.0,
            lateral_stiffness_n_per_m_s: 2_200.0,
            friction_coefficient: 1.0,
            max_drive_slope_cos: DEFAULT_MAX_DRIVE_SLOPE_COS,
            ground_snap_m: DEFAULT_GROUND_SNAP_M,
            max_step_height_m: DEFAULT_MAX_STEP_HEIGHT_M,
            max_steer_angle_rad: DEFAULT_MAX_STEER_ANGLE_RAD,
        }
    }
}

impl VehicleConfig {
    fn sanitized(self) -> Self {
        let defaults = Self::default();
        Self {
            mass_kg: positive_or(self.mass_kg, defaults.mass_kg),
            inertia_kg_m2: positive_or(self.inertia_kg_m2, defaults.inertia_kg_m2),
            gravity_m_s2: nonnegative_or(self.gravity_m_s2, defaults.gravity_m_s2),
            suspension_stiffness_n_per_m: nonnegative_or(
                self.suspension_stiffness_n_per_m,
                defaults.suspension_stiffness_n_per_m,
            ),
            suspension_damping_n_s_per_m: nonnegative_or(
                self.suspension_damping_n_s_per_m,
                defaults.suspension_damping_n_s_per_m,
            ),
            max_suspension_force_n: nonnegative_or(
                self.max_suspension_force_n,
                defaults.max_suspension_force_n,
            ),
            max_suspension_travel_m: nonnegative_or(
                self.max_suspension_travel_m,
                defaults.max_suspension_travel_m,
            ),
            wheel_radius_m: positive_or(self.wheel_radius_m, defaults.wheel_radius_m),
            wheel_inertia_kg_m2: positive_or(
                self.wheel_inertia_kg_m2,
                defaults.wheel_inertia_kg_m2,
            ),
            max_motor_torque_nm: nonnegative_or(
                self.max_motor_torque_nm,
                defaults.max_motor_torque_nm,
            ),
            max_brake_torque_nm: nonnegative_or(
                self.max_brake_torque_nm,
                defaults.max_brake_torque_nm,
            ),
            longitudinal_stiffness_n_per_m_s: nonnegative_or(
                self.longitudinal_stiffness_n_per_m_s,
                defaults.longitudinal_stiffness_n_per_m_s,
            ),
            lateral_stiffness_n_per_m_s: nonnegative_or(
                self.lateral_stiffness_n_per_m_s,
                defaults.lateral_stiffness_n_per_m_s,
            ),
            friction_coefficient: nonnegative_or(
                self.friction_coefficient,
                defaults.friction_coefficient,
            ),
            max_drive_slope_cos: nonnegative_or(
                self.max_drive_slope_cos,
                defaults.max_drive_slope_cos,
            )
            .clamp(0.0, 1.0),
            ground_snap_m: nonnegative_or(self.ground_snap_m, defaults.ground_snap_m),
            max_step_height_m: nonnegative_or(self.max_step_height_m, defaults.max_step_height_m),
            max_steer_angle_rad: nonnegative_or(
                self.max_steer_angle_rad,
                defaults.max_steer_angle_rad,
            ),
        }
    }
}

/// Fixed vehicle-local geometry for one wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelSpec {
    /// Zero-compression wheel-center offset from the chassis centre, metres.
    pub mount: Vec3d,
    /// Body-local forward axis at zero steering, metres per metre.
    pub forward: Vec3d,
    /// Whether this wheel receives the steering input.
    pub steering: bool,
}

impl WheelSpec {
    /// Construct a fixed wheel geometry descriptor.
    pub const fn new(mount: Vec3d, forward: Vec3d, steering: bool) -> Self {
        Self {
            mount,
            forward,
            steering,
        }
    }

    fn sanitized(self) -> Self {
        Self {
            mount: if self.mount.is_finite() {
                self.mount
            } else {
                Vec3d::ZERO
            },
            forward: if self.forward.is_finite() && self.forward.length_squared() > 1.0e-12 {
                self.forward.normalize()
            } else {
                Vec3d::X
            },
            steering: self.steering,
        }
    }
}

/// Driver input for one driving update.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DriveInput {
    /// Signed throttle in `[-1, 1]`; positive spins wheels forward.
    pub throttle: f64,
    /// Brake amount in `[0, 1]`.
    pub brake: f64,
    /// Signed steering input in `[-1, 1]`.
    pub steering: f64,
}

impl DriveInput {
    fn sanitized(self) -> Self {
        Self {
            throttle: finite_or(self.throttle, 0.0).clamp(-1.0, 1.0),
            brake: finite_or(self.brake, 0.0).clamp(0.0, 1.0),
            steering: finite_or(self.steering, 0.0).clamp(-1.0, 1.0),
        }
    }
}

/// Authoritative dynamic state for one wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelState {
    /// Fixed geometry; wheel order is stable and is never sorted at runtime.
    pub spec: WheelSpec,
    /// Suspension compression clamped to the configured travel, m.
    pub compression_m: f64,
    /// Compression rate from the previous update, m/s.
    pub suspension_velocity_m_s: f64,
    /// Relative normal contact velocity, m/s.
    pub normal_relative_velocity_m_s: f64,
    /// Signed wheel spin rate; positive is positive forward rolling, rad/s.
    pub spin_rate_rad_s: f64,
    /// Whether the actual wheel part is currently grounded.
    pub grounded: bool,
    /// Whether this wheel's own contact normal passes the drive-slope gate.
    pub drive_slope_ok: bool,
    /// Normal suspension load applied during the last update, N.
    pub normal_force_n: f64,
    /// Longitudinal tire force applied during the last update, N.
    pub longitudinal_force_n: f64,
    /// Lateral tire force applied during the last update, N.
    pub lateral_force_n: f64,
    /// Longitudinal contact-patch slip speed, m/s.
    pub longitudinal_slip_m_s: f64,
    /// Lateral contact-patch slip speed, m/s.
    pub lateral_slip_m_s: f64,
    /// Last contact point in patch coordinates, m.
    pub contact_point: Vec3d,
}

impl WheelState {
    fn new(spec: WheelSpec) -> Self {
        Self {
            spec,
            compression_m: 0.0,
            suspension_velocity_m_s: 0.0,
            normal_relative_velocity_m_s: 0.0,
            spin_rate_rad_s: 0.0,
            grounded: false,
            drive_slope_ok: true,
            normal_force_n: 0.0,
            longitudinal_force_n: 0.0,
            lateral_force_n: 0.0,
            longitudinal_slip_m_s: 0.0,
            lateral_slip_m_s: 0.0,
            contact_point: Vec3d::ZERO,
        }
    }
}

/// Translational and rotational state of one surface vehicle.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceVehicle {
    /// Chassis centre of mass in patch coordinates, m.
    pub position: Vec3d,
    /// Chassis centre-of-mass velocity in patch coordinates, m/s.
    pub velocity: Vec3d,
    /// Body-fixed to patch-frame orientation.
    pub orientation: Quatd,
    /// Patch-frame angular velocity, rad/s.
    pub angular_velocity: Vec3d,
    /// Fixed-order wheel states.
    pub wheels: Vec<WheelState>,
    /// Driving and suspension configuration.
    pub config: VehicleConfig,
    /// Whether the last update rejected an upward step/slope move.
    pub last_step_blocked: bool,
}

/// Cached contact geometry used within one deterministic micro-step.
#[derive(Clone, Copy, Debug)]
struct WheelQuery {
    rest_center: Vec3d,
    suspension_axis: Vec3d,
    contact: Vec3d,
    normal: Vec3d,
    clearance_m: f64,
    compression_m: f64,
    grounded: bool,
    drive_slope_ok: bool,
    normal_relative_velocity_m_s: f64,
}

impl SurfaceVehicle {
    /// Place a vehicle at the average static suspension height of its wheels.
    ///
    /// `mount` is the zero-compression wheel-center offset. The initial
    /// orientation is identity; callers restoring an attitude can use
    /// [`from_state`](Self::from_state) and then step normally.
    pub fn new(field: &Heightfield, specs: Vec<WheelSpec>, config: VehicleConfig) -> Self {
        let config = config.sanitized();
        let specs: Vec<WheelSpec> = specs.into_iter().map(WheelSpec::sanitized).collect();
        let static_compression = if specs.is_empty() || config.suspension_stiffness_n_per_m <= 0.0 {
            0.0
        } else {
            (config.mass_kg * config.gravity_m_s2
                / (config.suspension_stiffness_n_per_m * specs.len() as f64))
                .clamp(0.0, config.max_suspension_travel_m)
        };

        let mut height = 0.0;
        for spec in &specs {
            let (h, normal) = sample_surface(field, spec.mount.x, spec.mount.y);
            // For a planar slope, a sphere centre at height h + r / n.z
            // has the correct normal clearance. The static compression term
            // then gives a useful initial ride height on both flat and sloped
            // test fields.
            height +=
                h + config.wheel_radius_m / normal.z.max(0.2) - spec.mount.z - static_compression;
        }
        if !specs.is_empty() {
            height /= specs.len() as f64;
        } else {
            height = config.wheel_radius_m;
        }

        let mut vehicle = Self::from_state(
            Vec3d::new(0.0, 0.0, height),
            Vec3d::ZERO,
            Quatd::IDENTITY,
            Vec3d::ZERO,
            specs,
            config,
        );
        vehicle.refresh_kinematics(field);
        vehicle
    }

    /// Construct from an explicit state, useful for restoring or testing.
    /// Wheel compression and spin start at zero unless the caller edits the
    /// returned wheel states.
    pub fn from_state(
        position: Vec3d,
        velocity: Vec3d,
        orientation: Quatd,
        angular_velocity: Vec3d,
        specs: Vec<WheelSpec>,
        config: VehicleConfig,
    ) -> Self {
        let orientation = if orientation.is_finite() && orientation.length_squared() > 1.0e-12 {
            orientation.normalize()
        } else {
            Quatd::IDENTITY
        };
        Self {
            position: if position.is_finite() {
                position
            } else {
                Vec3d::ZERO
            },
            velocity: if velocity.is_finite() {
                velocity
            } else {
                Vec3d::ZERO
            },
            orientation,
            angular_velocity: if angular_velocity.is_finite() {
                angular_velocity
            } else {
                Vec3d::ZERO
            },
            wheels: specs
                .into_iter()
                .map(|spec| WheelState::new(spec.sanitized()))
                .collect(),
            config: config.sanitized(),
            last_step_blocked: false,
        }
    }

    /// Advance by one micro-step, splitting larger positive durations.
    /// Non-positive or non-finite durations leave the vehicle unchanged.
    pub fn step(&mut self, field: &Heightfield, input: DriveInput, dt: f64) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if dt > MAX_MICRO_STEP_S {
            self.advance(field, input, dt);
            return;
        }
        self.step_micro(field, input.sanitized(), dt);
    }

    /// Advance by an arbitrary positive duration using ordered micro-steps of
    /// at most [`MAX_MICRO_STEP_S`], with a shortened final step when needed.
    pub fn advance(&mut self, field: &Heightfield, input: DriveInput, dt: f64) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let input = input.sanitized();
        let full_steps = (dt / MAX_MICRO_STEP_S) as usize;
        for _ in 0..full_steps {
            self.step_micro(field, input, MAX_MICRO_STEP_S);
        }
        let remainder = dt - full_steps as f64 * MAX_MICRO_STEP_S;
        if remainder > 0.0 {
            self.step_micro(field, input, remainder);
        }
    }

    fn step_micro(&mut self, field: &Heightfield, input: DriveInput, dt: f64) {
        if !self.state_is_finite() {
            return;
        }
        self.last_step_blocked = false;
        let old_position = self.position;
        let old_orientation = self.orientation;
        let queries = self.queries(field);
        let mut total_force = -Vec3d::Z * self.config.mass_kg * self.config.gravity_m_s2;
        let mut total_torque = Vec3d::ZERO;
        let mut wheel_torques = vec![0.0; self.wheels.len()];

        for (index, query) in queries.iter().copied().enumerate() {
            let wheel = &mut self.wheels[index];
            let old_compression = wheel.compression_m;
            let normal_force = if query.grounded {
                (self.config.suspension_stiffness_n_per_m * query.compression_m
                    - self.config.suspension_damping_n_s_per_m * query.normal_relative_velocity_m_s)
                    .clamp(0.0, self.config.max_suspension_force_n)
            } else {
                0.0
            };

            let mut forward = self.orientation * wheel.spec.forward;
            if wheel.spec.steering && input.steering != 0.0 {
                let angle = input.steering * self.config.max_steer_angle_rad;
                forward = Quatd::from_axis_angle(query.normal, angle) * forward;
            }
            let (tangent, lateral) = tangent_basis(forward, query.normal);
            let contact_velocity = point_velocity(
                self.position,
                self.velocity,
                self.angular_velocity,
                query.contact,
            );
            let slip_long =
                contact_velocity.dot(tangent) - self.config.wheel_radius_m * wheel.spin_rate_rad_s;
            let slip_lat = contact_velocity.dot(lateral);

            let mut force_long = 0.0;
            let mut force_lat = 0.0;
            if query.grounded && query.drive_slope_ok && normal_force > 0.0 {
                let force_limit = self.config.friction_coefficient * normal_force;
                force_long = (-self.config.longitudinal_stiffness_n_per_m_s * slip_long)
                    .clamp(-force_limit, force_limit);
                force_lat = (-self.config.lateral_stiffness_n_per_m_s * slip_lat)
                    .clamp(-force_limit, force_limit);
                // Scale the pair together: the ellipse limit applies to the
                // combined tire force, not independently to each component.
                let magnitude = (force_long * force_long + force_lat * force_lat).sqrt();
                if magnitude > force_limit && magnitude > 0.0 {
                    let scale = force_limit / magnitude;
                    force_long *= scale;
                    force_lat *= scale;
                }
            }

            let contact_force = if query.grounded {
                query.normal * normal_force + tangent * force_long + lateral * force_lat
            } else {
                Vec3d::ZERO
            };
            total_force += contact_force;
            total_torque += (query.contact - self.position).cross(contact_force);

            let motor_torque = input.throttle * self.config.max_motor_torque_nm;
            let brake_torque = if wheel.spin_rate_rad_s.abs() > 1.0e-9 {
                -wheel.spin_rate_rad_s.signum() * input.brake * self.config.max_brake_torque_nm
            } else {
                0.0
            };
            // The tire reaction torque is -r F_long. Motor and brake torques
            // remain active without contact, but tire force does not.
            wheel_torques[index] =
                motor_torque + brake_torque - self.config.wheel_radius_m * force_long;

            wheel.compression_m = query.compression_m;
            wheel.suspension_velocity_m_s = (query.compression_m - old_compression) / dt;
            wheel.normal_relative_velocity_m_s = query.normal_relative_velocity_m_s;
            wheel.grounded = query.grounded;
            wheel.drive_slope_ok = query.drive_slope_ok;
            wheel.normal_force_n = normal_force;
            wheel.longitudinal_force_n = force_long;
            wheel.lateral_force_n = force_lat;
            wheel.longitudinal_slip_m_s = if query.grounded { slip_long } else { 0.0 };
            wheel.lateral_slip_m_s = if query.grounded { slip_lat } else { 0.0 };
            wheel.contact_point = query.contact;
        }

        self.velocity += total_force / self.config.mass_kg * dt;
        self.angular_velocity += total_torque / self.config.inertia_kg_m2 * dt;
        let mut candidate = old_position + self.velocity * dt;

        if self.step_is_blocked(field, old_orientation, &queries, candidate) {
            // A wheel step-over is never allowed to lift the chassis through a
            // blocker. This core conservatively stops the chassis move; swept
            // collision response can refine this later without changing the
            // traction/suspension model.
            candidate = old_position;
            self.velocity = Vec3d::new(0.0, 0.0, self.velocity.z);
            self.last_step_blocked = true;
        }
        self.position = candidate;
        advance_orientation(&mut self.orientation, self.angular_velocity, dt);

        for (wheel, torque) in self.wheels.iter_mut().zip(wheel_torques) {
            let old_spin = wheel.spin_rate_rad_s;
            let mut next_spin = old_spin + torque / self.config.wheel_inertia_kg_m2 * dt;
            // Brake torque must not reverse a spinning wheel within a step.
            if input.brake > 0.0 && old_spin != 0.0 && old_spin * next_spin < 0.0 {
                next_spin = 0.0;
            }
            wheel.spin_rate_rad_s = next_spin;
        }

        self.project_support(field);
        self.refresh_kinematics(field);
    }

    fn state_is_finite(&self) -> bool {
        self.position.is_finite()
            && self.velocity.is_finite()
            && self.orientation.is_finite()
            && self.angular_velocity.is_finite()
            && self
                .wheels
                .iter()
                .all(|wheel| wheel.spin_rate_rad_s.is_finite())
    }

    fn queries(&self, field: &Heightfield) -> Vec<WheelQuery> {
        self.wheels
            .iter()
            .map(|wheel| {
                query_wheel(
                    field,
                    self.position,
                    self.orientation,
                    self.velocity,
                    self.angular_velocity,
                    wheel.spec,
                    &self.config,
                )
            })
            .collect()
    }

    fn step_is_blocked(
        &self,
        field: &Heightfield,
        old_orientation: Quatd,
        queries: &[WheelQuery],
        candidate: Vec3d,
    ) -> bool {
        for (query, wheel) in queries.iter().zip(&self.wheels) {
            if !query.grounded {
                continue;
            }
            let (old_height, _) = sample_surface(field, query.rest_center.x, query.rest_center.y);
            let candidate_rest = candidate + old_orientation * wheel.spec.mount;
            let (candidate_height, candidate_normal) =
                sample_surface(field, candidate_rest.x, candidate_rest.y);
            let rise = candidate_height - old_height;
            if rise > self.config.max_step_height_m
                || (rise > 1.0e-9
                    && candidate_normal.dot(Vec3d::Z) < self.config.max_drive_slope_cos)
            {
                return true;
            }
        }
        false
    }

    /// Project residual wheel penetration and remove only inward normal
    /// velocity. Suspension travel absorbs ordinary height changes; this is
    /// not a chassis teleport or a substitute for the future swept query.
    fn project_support(&mut self, field: &Heightfield) {
        for _ in 0..2 {
            let queries = self.queries(field);
            let mut correction = Vec3d::ZERO;
            let mut correction_count = 0usize;
            for query in queries {
                if !query.grounded {
                    continue;
                }
                let axis_dot = query.suspension_axis.dot(query.normal).max(0.05);
                let max_penetration = self.config.max_suspension_travel_m * axis_dot;
                if query.clearance_m < -max_penetration {
                    correction += query.normal * (-query.clearance_m - max_penetration);
                    correction_count += 1;
                } else if query.clearance_m > 0.0
                    && query.clearance_m <= self.config.ground_snap_m
                    && query.normal_relative_velocity_m_s <= 0.0
                {
                    // Ground snap is limited to the configured small distance.
                    correction -= query.normal * query.clearance_m;
                    correction_count += 1;
                }
            }
            if correction_count == 0
                || correction.length_squared() <= 1.0e-24
                || !correction.is_finite()
            {
                break;
            }
            self.position += correction / correction_count as f64;
        }

        // An impulse at the contact removes the inward point velocity while
        // preserving its tangent component. The scalar-inertia approximation
        // is explicit in VehicleConfig.
        let queries = self.queries(field);
        for query in queries {
            if !query.grounded || query.normal_relative_velocity_m_s >= 0.0 {
                continue;
            }
            let r = query.contact - self.position;
            let r_cross_n = r.cross(query.normal);
            let denominator =
                1.0 / self.config.mass_kg + r_cross_n.length_squared() / self.config.inertia_kg_m2;
            if denominator <= 0.0 || !denominator.is_finite() {
                continue;
            }
            let impulse = -query.normal_relative_velocity_m_s / denominator;
            self.velocity += query.normal * (impulse / self.config.mass_kg);
            self.angular_velocity += r.cross(query.normal * impulse) / self.config.inertia_kg_m2;
        }
    }

    fn refresh_kinematics(&mut self, field: &Heightfield) {
        let queries = self.queries(field);
        for (wheel, query) in self.wheels.iter_mut().zip(queries) {
            wheel.compression_m = query.compression_m;
            wheel.normal_relative_velocity_m_s = query.normal_relative_velocity_m_s;
            wheel.grounded = query.grounded;
            wheel.drive_slope_ok = query.drive_slope_ok;
            wheel.contact_point = query.contact;
        }
    }
}

fn query_wheel(
    field: &Heightfield,
    position: Vec3d,
    orientation: Quatd,
    velocity: Vec3d,
    angular_velocity: Vec3d,
    spec: WheelSpec,
    config: &VehicleConfig,
) -> WheelQuery {
    let rest_center = position + orientation * spec.mount;
    let suspension_axis = unit_or(orientation * Vec3d::Z, Vec3d::Z);
    let (height, normal) = sample_surface(field, rest_center.x, rest_center.y);
    let vertical_contact = Vec3d::new(rest_center.x, rest_center.y, height);
    let clearance = (rest_center - vertical_contact).dot(normal) - config.wheel_radius_m;
    let axis_dot_normal = suspension_axis.dot(normal);
    let raw_compression = if clearance < 0.0 && axis_dot_normal > 0.05 {
        (-clearance / axis_dot_normal).clamp(0.0, config.max_suspension_travel_m)
    } else {
        0.0
    };
    let center = rest_center + suspension_axis * raw_compression;
    let contact = center - normal * config.wheel_radius_m;
    let contact_velocity = point_velocity(position, velocity, angular_velocity, contact);
    // The heightfield patch is static in its own coordinates, so v_surface is
    // zero here. The full actor later supplies surface linear/angular velocity.
    let normal_relative_velocity = contact_velocity.dot(normal);
    let grounded = clearance <= config.ground_snap_m
        && normal_relative_velocity <= CONTACT_VELOCITY_TOLERANCE_M_S;
    let compression = if grounded { raw_compression } else { 0.0 };
    WheelQuery {
        rest_center,
        suspension_axis,
        contact,
        normal,
        clearance_m: clearance,
        compression_m: compression,
        grounded,
        drive_slope_ok: normal.dot(Vec3d::Z) >= config.max_drive_slope_cos,
        normal_relative_velocity_m_s: normal_relative_velocity,
    }
}

fn point_velocity(
    position: Vec3d,
    velocity: Vec3d,
    angular_velocity: Vec3d,
    point: Vec3d,
) -> Vec3d {
    velocity + angular_velocity.cross(point - position)
}

fn tangent_basis(forward: Vec3d, normal: Vec3d) -> (Vec3d, Vec3d) {
    let normal = unit_or(normal, Vec3d::Z);
    let mut tangent = forward - normal * forward.dot(normal);
    if tangent.length_squared() <= 1.0e-12 {
        // Deterministic fallback for a forward axis parallel to the normal.
        let reference = if normal.dot(Vec3d::X).abs() < 0.9 {
            Vec3d::X
        } else {
            Vec3d::Y
        };
        tangent = reference - normal * reference.dot(normal);
    }
    let tangent = unit_or(tangent, Vec3d::X);
    let lateral = unit_or(normal.cross(tangent), Vec3d::Y);
    (tangent, lateral)
}

fn advance_orientation(orientation: &mut Quatd, angular_velocity: Vec3d, dt: f64) {
    let speed = angular_velocity.length();
    if !speed.is_finite() || speed <= 1.0e-12 {
        return;
    }
    let delta = Quatd::from_axis_angle(angular_velocity / speed, speed * dt);
    *orientation = (delta * *orientation).normalize();
}

fn sample_surface(field: &Heightfield, x: f64, y: f64) -> (f64, Vec3d) {
    if field.contains(x, y) {
        (
            height_at(field, x, y) as f64,
            unit_or(surface_normal(field, x, y), Vec3d::Z),
        )
    } else {
        (0.0, Vec3d::Z)
    }
}

fn unit_or(value: Vec3d, fallback: Vec3d) -> Vec3d {
    let length = value.length();
    if length.is_finite() && length > 1.0e-12 {
        value / length
    } else {
        fallback
    }
}

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

fn nonnegative_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    }
}

fn positive_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_field(size_m: f64, step_m: f64, height: impl Fn(f64, f64) -> f32) -> Heightfield {
        let n = (size_m / step_m).round() as usize + 1;
        let half = size_m / 2.0;
        let mut heights = Vec::with_capacity(n * n);
        for iy in 0..n {
            let y = -half + iy as f64 * step_m;
            for ix in 0..n {
                let x = -half + ix as f64 * step_m;
                heights.push(height(x, y));
            }
        }
        Heightfield {
            size_m,
            step_m,
            heights,
        }
    }

    fn four_wheels() -> Vec<WheelSpec> {
        vec![
            WheelSpec::new(Vec3d::new(1.2, 0.8, 0.0), Vec3d::X, true),
            WheelSpec::new(Vec3d::new(1.2, -0.8, 0.0), Vec3d::X, true),
            WheelSpec::new(Vec3d::new(-1.2, 0.8, 0.0), Vec3d::X, false),
            WheelSpec::new(Vec3d::new(-1.2, -0.8, 0.0), Vec3d::X, false),
        ]
    }

    fn assert_close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual={actual}, expected={expected}, tolerance={tolerance}"
        );
    }

    #[test]
    fn vehicle_drive_flat_heightfield_accelerates_steers_and_brakes() {
        let field = make_field(200.0, 1.0, |_, _| 2.0);
        let mut vehicle = SurfaceVehicle::new(&field, four_wheels(), VehicleConfig::default());
        let initial_height = vehicle.position.z;

        for _ in 0..120 {
            vehicle.step(
                &field,
                DriveInput {
                    throttle: 1.0,
                    ..DriveInput::default()
                },
                MAX_MICRO_STEP_S,
            );
        }
        assert!(vehicle.velocity.x > 0.1, "vehicle should accelerate");
        assert!(vehicle.position.x > 0.0);
        assert!(vehicle.position.is_finite() && vehicle.velocity.is_finite());
        assert_close(vehicle.position.z, initial_height, 0.5);
        assert!(vehicle.wheels.iter().all(|wheel| wheel.grounded));
        assert!(vehicle.wheels.iter().all(|wheel| {
            (0.0..=vehicle.config.max_suspension_travel_m).contains(&wheel.compression_m)
        }));

        let straight_speed = vehicle.velocity.x;
        for _ in 0..90 {
            vehicle.step(
                &field,
                DriveInput {
                    brake: 1.0,
                    ..DriveInput::default()
                },
                MAX_MICRO_STEP_S,
            );
        }
        assert!(
            vehicle.velocity.x < straight_speed,
            "braking must reduce forward speed"
        );

        let mut steering_vehicle =
            SurfaceVehicle::new(&field, four_wheels(), VehicleConfig::default());
        for _ in 0..90 {
            steering_vehicle.step(
                &field,
                DriveInput {
                    throttle: 0.7,
                    steering: 1.0,
                    ..DriveInput::default()
                },
                MAX_MICRO_STEP_S,
            );
        }
        assert!(steering_vehicle.velocity.y.abs() > 1.0e-3);
        assert!(steering_vehicle.position.is_finite());
    }

    #[test]
    fn vehicle_drive_sloped_heightfield_follows_surface() {
        // h(x, y) = 0.12 x: a gentle, constant uphill slope in +X.
        let field = make_field(200.0, 1.0, |x, _| (0.12 * x) as f32);
        let mut vehicle = SurfaceVehicle::new(&field, four_wheels(), VehicleConfig::default());

        for _ in 0..180 {
            vehicle.step(
                &field,
                DriveInput {
                    throttle: 0.8,
                    ..DriveInput::default()
                },
                MAX_MICRO_STEP_S,
            );
            assert!(vehicle.position.is_finite() && vehicle.velocity.is_finite());
            assert!(vehicle.wheels.iter().all(|wheel| {
                (0.0..=vehicle.config.max_suspension_travel_m).contains(&wheel.compression_m)
            }));
        }

        let terrain_height = height_at(&field, vehicle.position.x, vehicle.position.y) as f64;
        assert!(
            (vehicle.position.z - terrain_height).abs() < 1.0,
            "chassis should remain near the sloped heightfield: z={}, h={terrain_height}",
            vehicle.position.z
        );
        assert!(vehicle.wheels.iter().any(|wheel| wheel.grounded));
    }

    #[test]
    fn vehicle_suspension_is_bounded_and_airborne_has_no_contact_force() {
        let field = make_field(20.0, 1.0, |_, _| 0.0);
        let mut vehicle = SurfaceVehicle::new(&field, four_wheels(), VehicleConfig::default());
        vehicle.position.z += 10.0;
        vehicle.step(&field, DriveInput::default(), MAX_MICRO_STEP_S);

        assert!(vehicle.wheels.iter().all(|wheel| !wheel.grounded));
        assert!(
            vehicle
                .wheels
                .iter()
                .all(|wheel| wheel.compression_m == 0.0)
        );
        assert!(
            vehicle
                .wheels
                .iter()
                .all(|wheel| wheel.normal_force_n == 0.0)
        );
        assert!(
            vehicle
                .wheels
                .iter()
                .all(|wheel| wheel.longitudinal_force_n == 0.0 && wheel.lateral_force_n == 0.0)
        );

        vehicle.position.z = 0.35;
        for _ in 0..120 {
            vehicle.step(&field, DriveInput::default(), MAX_MICRO_STEP_S);
            assert!(vehicle.wheels.iter().all(|wheel| {
                (0.0..=vehicle.config.max_suspension_travel_m).contains(&wheel.compression_m)
            }));
        }
    }

    #[test]
    fn vehicle_tire_uses_point_velocity_including_angular_motion() {
        let field = make_field(20.0, 1.0, |_, _| 0.0);
        let spec = WheelSpec::new(Vec3d::new(1.0, 0.0, 0.0), Vec3d::X, false);
        let mut vehicle = SurfaceVehicle::new(&field, vec![spec], VehicleConfig::default());
        vehicle.angular_velocity = Vec3d::Z * 2.0;
        vehicle.step(&field, DriveInput::default(), MAX_MICRO_STEP_S);

        // omega × r at the +X wheel is +Y. The lateral tire force must oppose
        // that surface-relative slip, rather than using only chassis velocity.
        assert!(vehicle.wheels[0].lateral_slip_m_s > 1.0);
        assert!(vehicle.wheels[0].lateral_force_n < 0.0);
    }

    #[test]
    fn vehicle_slope_disables_traction_but_keeps_normal_contact() {
        let field = make_field(40.0, 1.0, |x, _| (2.0 * x) as f32);
        let spec = WheelSpec::new(Vec3d::ZERO, Vec3d::X, false);
        let config = VehicleConfig {
            max_drive_slope_cos: 0.9,
            ..VehicleConfig::default()
        };
        let mut vehicle = SurfaceVehicle::new(&field, vec![spec], config);
        vehicle.step(&field, DriveInput::default(), MAX_MICRO_STEP_S);

        let wheel = &vehicle.wheels[0];
        assert!(wheel.grounded);
        assert!(!wheel.drive_slope_ok);
        assert!(wheel.normal_force_n > 0.0);
        assert_eq!(wheel.longitudinal_force_n, 0.0);
        assert_eq!(wheel.lateral_force_n, 0.0);
    }

    #[test]
    fn vehicle_braking_and_friction_ellipse_are_relative_and_bounded() {
        let field = make_field(20.0, 1.0, |_, _| 0.0);
        let mut vehicle = SurfaceVehicle::new(&field, four_wheels(), VehicleConfig::default());
        vehicle.velocity = Vec3d::new(5.0, 2.0, 0.0);
        vehicle.step(
            &field,
            DriveInput {
                brake: 1.0,
                ..DriveInput::default()
            },
            MAX_MICRO_STEP_S,
        );

        for wheel in &vehicle.wheels {
            let limit = vehicle.config.friction_coefficient * wheel.normal_force_n;
            let magnitude = (wheel.longitudinal_force_n * wheel.longitudinal_force_n
                + wheel.lateral_force_n * wheel.lateral_force_n)
                .sqrt();
            assert!(magnitude <= limit + 1.0e-8);
            assert!(wheel.longitudinal_force_n <= 0.0);
            assert!(wheel.lateral_force_n <= 0.0);
        }
    }

    #[test]
    fn vehicle_step_up_respects_height_limit() {
        let field = make_field(20.0, 1.0, |x, _| if x >= 0.0 { 1.0 } else { 0.0 });
        let spec = WheelSpec::new(Vec3d::ZERO, Vec3d::X, false);
        let config = VehicleConfig {
            max_step_height_m: 0.01,
            max_drive_slope_cos: 0.0,
            ..VehicleConfig::default()
        };
        let mut vehicle = SurfaceVehicle::from_state(
            Vec3d::new(-0.4, 0.0, 0.95),
            Vec3d::X * 2.0,
            Quatd::IDENTITY,
            Vec3d::ZERO,
            vec![spec],
            config,
        );
        vehicle.step(&field, DriveInput::default(), MAX_MICRO_STEP_S);
        assert!(vehicle.last_step_blocked);
        assert!(vehicle.position.x < 0.0);
    }
}
