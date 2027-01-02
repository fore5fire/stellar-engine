//! Pure first-person walking on a tangent-plane [`Heightfield`].
//!
//! The walker state uses the same patch-local coordinates as `terrain.rs`:
//! `(x, y, z)` is metres east, north, and above the datum. `position` is the
//! feet/contact point, not the eye; a first-person camera can offset it along
//! the sampled normal by its eye height. All state and queries are f64 (the
//! grid nodes themselves remain the existing f32 authority).
//!
//! While grounded, walk input is projected onto the local tangent plane and
//! the position is projected back onto the heightfield after integration.
//! Ground contact removes the normal velocity, including the normal component
//! of gravity. While airborne, gravity is applied as `-gravity * normal`, so
//! the down direction follows the terrain normal rather than a global axis.
//! Upward height changes no greater than `max_step_height_m` are stepped onto;
//! larger changes block the grounded horizontal move instead of teleporting
//! the walker up a wall.
//!
//! This module is intentionally not registered in `main.rs` yet. It depends
//! only on the pure terrain queries and `stellar_engine::physics::Vec3d`, not
//! on Bevy or the renderer.

use crate::terrain::{Heightfield, height_at, surface_normal};
use stellar_engine::physics::Vec3d;

/// Default gravitational acceleration magnitude, in m/s².
pub const DEFAULT_GRAVITY_M_S2: f64 = 9.81;
/// Default maximum upward step, in metres.
pub const DEFAULT_MAX_STEP_HEIGHT_M: f64 = 0.45;
/// Default distance used to keep a grounded walker attached to the surface.
pub const DEFAULT_GROUND_SNAP_M: f64 = 0.05;

/// Parameters for [`SurfaceWalker::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkConfig {
    /// Gravitational acceleration magnitude along the local surface normal.
    pub gravity_m_s2: f64,
    /// Largest upward height change accepted as a step while grounded.
    pub max_step_height_m: f64,
    /// Largest downward height change snapped to while remaining grounded.
    /// Larger drops release the walker into airborne integration.
    pub ground_snap_m: f64,
}

impl Default for WalkConfig {
    fn default() -> Self {
        Self {
            gravity_m_s2: DEFAULT_GRAVITY_M_S2,
            max_step_height_m: DEFAULT_MAX_STEP_HEIGHT_M,
            ground_snap_m: DEFAULT_GROUND_SNAP_M,
        }
    }
}

/// First-person walker state in heightfield patch coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceWalker {
    /// Feet/contact position `(x, y, z)`, in patch-local metres.
    pub position: Vec3d,
    /// Velocity in the same patch-local coordinate basis, in m/s.
    pub velocity: Vec3d,
    /// Whether ground contact currently constrains the walker to the surface.
    pub grounded: bool,
}

impl SurfaceWalker {
    /// Place a stationary walker on the surface at patch coordinates `(x, y)`.
    pub fn new(field: &Heightfield, x: f64, y: f64) -> Self {
        let (z, _) = sample_surface(field, x, y);
        Self {
            position: Vec3d::new(x, y, z),
            velocity: Vec3d::ZERO,
            grounded: true,
        }
    }

    /// Construct a walker from an explicit state.
    ///
    /// This is useful for spawning above the terrain or restoring a saved
    /// state. A grounded state is projected onto the surface by the next
    /// [`step`](Self::step).
    pub fn from_position(position: Vec3d, grounded: bool) -> Self {
        Self {
            position,
            velocity: Vec3d::ZERO,
            grounded,
        }
    }

    /// Integrate one walking or airborne update.
    ///
    /// `desired_velocity` is the requested walking velocity. Its component
    /// along the current surface normal is removed while grounded; callers
    /// normally provide a tangent-plane forward/right input scaled by walk
    /// speed. The vertical component needed to follow the terrain is then
    /// obtained from the heightfield query. Non-positive or non-finite `dt`,
    /// and non-finite input vectors, leave the state unchanged.
    pub fn step(
        &mut self,
        field: &Heightfield,
        desired_velocity: Vec3d,
        dt: f64,
        config: WalkConfig,
    ) {
        if !dt.is_finite()
            || dt <= 0.0
            || !desired_velocity.is_finite()
            || !self.position.is_finite()
            || !self.velocity.is_finite()
        {
            return;
        }

        // Treat accidentally invalid configuration values conservatively
        // rather than allowing NaNs to contaminate the walker state.
        let config = WalkConfig {
            gravity_m_s2: finite_nonnegative(config.gravity_m_s2, DEFAULT_GRAVITY_M_S2),
            max_step_height_m: finite_nonnegative(
                config.max_step_height_m,
                DEFAULT_MAX_STEP_HEIGHT_M,
            ),
            ground_snap_m: finite_nonnegative(config.ground_snap_m, DEFAULT_GROUND_SNAP_M),
        };

        let old_position = self.position;
        let (old_height, old_normal) = sample_surface(field, old_position.x, old_position.y);

        // Gravity is always evaluated along the current surface normal. In
        // the grounded branch the contact constraint removes its normal
        // component before position integration; in the airborne branch it
        // remains in the velocity and therefore produces free fall.
        self.velocity += gravity_along_normal(old_normal, config.gravity_m_s2) * dt;

        if self.grounded {
            self.step_grounded(
                field,
                desired_velocity,
                dt,
                config,
                old_position,
                old_height,
                old_normal,
            );
        } else {
            self.step_airborne(field, dt, config, old_position, old_height);
        }
    }

    fn step_grounded(
        &mut self,
        field: &Heightfield,
        desired_velocity: Vec3d,
        dt: f64,
        config: WalkConfig,
        old_position: Vec3d,
        old_height: f64,
        old_normal: Vec3d,
    ) {
        // Walk input is kinematic tangent velocity. Discarding the normal
        // component here is the ground-contact response to gravity.
        self.velocity = project_tangent(desired_velocity, old_normal);
        let mut next = old_position + self.velocity * dt;
        let (next_height, next_normal) = sample_surface(field, next.x, next.y);
        let rise = next_height - old_height;

        if rise > config.max_step_height_m {
            // Do not let a large upward discontinuity teleport the feet up a
            // wall. Keep the last valid surface point and stop this update.
            self.position = old_position;
            self.velocity = Vec3d::ZERO;
            self.grounded = true;
            return;
        }

        let drop = old_height - next_height;
        if drop > config.ground_snap_m && next.z >= next_height - config.ground_snap_m {
            // A ledge larger than the grounding tolerance becomes a fall.
            // Keep the tangent trajectory; gravity starts on the next update.
            self.position = next;
            self.grounded = false;
            return;
        }

        // Grounding is a position constraint as well as a velocity constraint:
        // the feet finish exactly on the bilinear heightfield, not merely
        // within a frame of penetration.
        next.z = next_height;
        let actual_velocity = (next - old_position) / dt;
        self.position = next;
        self.velocity = project_tangent(actual_velocity, next_normal);
        self.grounded = true;
    }

    fn step_airborne(
        &mut self,
        field: &Heightfield,
        dt: f64,
        config: WalkConfig,
        old_position: Vec3d,
        old_height: f64,
    ) {
        let mut next = old_position + self.velocity * dt;
        let (next_height, next_normal) = sample_surface(field, next.x, next.y);
        let rise = next_height - old_height;
        let was_near_ground = old_position.z <= old_height + config.ground_snap_m;

        // An airborne walker leaving the ground must not climb a too-high
        // step by landing on its far side. If it was already at ground level
        // and the chord ends inside that step, cancel the horizontal move.
        if rise > config.max_step_height_m
            && was_near_ground
            && next.z <= next_height + config.ground_snap_m
        {
            next.x = old_position.x;
            next.y = old_position.y;
            next.z = next.z.max(old_height);
            self.position = next;
            self.velocity = Vec3d::new(0.0, 0.0, self.velocity.z);
            self.grounded =
                next.z <= old_height + config.ground_snap_m && self.velocity.dot(Vec3d::Z) <= 0.0;
            if self.grounded {
                self.position.z = old_height;
                self.velocity = project_tangent(self.velocity, Vec3d::Z);
            }
            return;
        }

        let clearance = next.z - next_height;
        if clearance <= config.ground_snap_m && self.velocity.dot(next_normal) <= 0.0 {
            // Land on the analytic grid surface and remove only the inward
            // normal velocity; tangential momentum is preserved.
            next.z = next_height;
            self.position = next;
            self.velocity = project_tangent(self.velocity, next_normal);
            self.grounded = true;
        } else {
            self.position = next;
            self.grounded = false;
        }
    }
}

/// Acceleration for gravity directed along `normal`.
///
/// The result is `-normal * gravity_m_s2` for a unit normal. A zero or
/// non-finite normal produces zero acceleration rather than a NaN state.
pub fn gravity_along_normal(normal: Vec3d, gravity_m_s2: f64) -> Vec3d {
    let length = normal.length();
    if !length.is_finite() || length <= 0.0 || !gravity_m_s2.is_finite() {
        return Vec3d::ZERO;
    }
    -normal / length * gravity_m_s2.max(0.0)
}

fn finite_nonnegative(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    }
}

fn project_tangent(velocity: Vec3d, normal: Vec3d) -> Vec3d {
    let length = normal.length();
    if !length.is_finite() || length <= 0.0 {
        return velocity;
    }
    let normal = normal / length;
    velocity - normal * velocity.dot(normal)
}

/// Sample the patch, delegating outside its extent to the datum plane.
///
/// In particular, do not pass an outside coordinate to the grid's clamped
/// lookup: that would incorrectly turn an exterior query into an interior
/// sample. The local datum representation is `h = 0`, `normal = +Z`.
fn sample_surface(field: &Heightfield, x: f64, y: f64) -> (f64, Vec3d) {
    if field.contains(x, y) {
        (height_at(field, x, y) as f64, surface_normal(field, x, y))
    } else {
        (0.0, Vec3d::Z)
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

    fn assert_close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual={actual}, expected={expected}, tolerance={tolerance}"
        );
    }

    #[test]
    fn walk_on_flat_terrain_stays_on_surface() {
        let field = make_field(8.0, 1.0, |_, _| 2.0);
        let mut walker = SurfaceWalker::new(&field, 0.0, 0.0);
        let config = WalkConfig::default();

        for _ in 0..3 {
            walker.step(&field, Vec3d::new(2.0, 0.0, 0.0), 0.25, config);
            assert!(walker.grounded);
            assert_close(walker.position.z, 2.0, 1.0e-12);
            assert_close(walker.velocity.z, 0.0, 1.0e-12);
        }

        assert_close(walker.position.x, 1.5, 1.0e-12);
        assert_close(walker.position.y, 0.0, 1.0e-12);
        assert_close(walker.velocity.x, 2.0, 1.0e-12);
    }

    #[test]
    fn walk_on_sloped_terrain_follows_surface_and_normal() {
        // h(x, y) = x / 2, so the analytic tangent is (1, 0, 1/2).
        let field = make_field(16.0, 1.0, |x, _| (0.5 * x) as f32);
        let mut walker = SurfaceWalker::new(&field, 0.0, 0.0);
        let config = WalkConfig::default();
        let tangent_velocity = Vec3d::new(1.0, 0.0, 0.5);

        for _ in 0..4 {
            walker.step(&field, tangent_velocity, 0.25, config);
            let expected_height = height_at(&field, walker.position.x, walker.position.y) as f64;
            assert!(walker.grounded);
            assert_close(walker.position.z, expected_height, 1.0e-12);
            let normal = surface_normal(&field, walker.position.x, walker.position.y);
            assert_close(walker.velocity.dot(normal), 0.0, 1.0e-12);
        }

        assert_close(walker.position.x, 1.0, 1.0e-12);
        assert_close(walker.position.z, 0.5, 1.0e-12);

        let normal = surface_normal(&field, walker.position.x, walker.position.y);
        let acceleration = gravity_along_normal(normal, config.gravity_m_s2);
        assert_close(acceleration.dot(normal), -config.gravity_m_s2, 1.0e-12);
        assert!(acceleration.z < 0.0);
    }

    #[test]
    fn step_up_blocks_large_rise_and_allows_small_rise() {
        // A one-metre rise at x=0, with a flat approach at x=-1.
        let field = make_field(2.0, 1.0, |x, _| if x >= 0.0 { 1.0 } else { 0.0 });
        let mut walker = SurfaceWalker::new(&field, -1.0, 0.0);
        let old_position = walker.position;

        walker.step(
            &field,
            Vec3d::X,
            1.0,
            WalkConfig {
                max_step_height_m: 0.25,
                ..WalkConfig::default()
            },
        );
        assert_eq!(walker.position, old_position);
        assert!(walker.grounded);

        walker.step(
            &field,
            Vec3d::X,
            1.0,
            WalkConfig {
                max_step_height_m: 1.0,
                ..WalkConfig::default()
            },
        );
        assert!(walker.position.x > old_position.x);
        assert_close(
            walker.position.z,
            height_at(&field, walker.position.x, walker.position.y) as f64,
            1.0e-12,
        );
        assert!(walker.grounded);
    }

    #[test]
    fn airborne_gravity_uses_surface_normal() {
        let field = make_field(8.0, 1.0, |_, _| 0.0);
        let mut walker = SurfaceWalker::from_position(Vec3d::new(0.0, 0.0, 10.0), false);
        let config = WalkConfig {
            gravity_m_s2: 10.0,
            ground_snap_m: 0.0,
            ..WalkConfig::default()
        };

        walker.step(&field, Vec3d::ZERO, 0.1, config);
        assert!(!walker.grounded);
        assert_close(walker.velocity.z, -1.0, 1.0e-12);
        assert_close(walker.position.z, 9.9, 1.0e-12);
    }
}
