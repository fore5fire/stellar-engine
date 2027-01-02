//! Frame-stack skeleton: pure `f64` frame resolution, no Bevy systems.
//!
//! This module is the first, translation-only slice of the nested-frame
//! stack described by ADR-0011. It is deliberately presentation-only:
//! every function is a pure query over [`PhysicsWorld`], nothing here
//! feeds back into physics, and no frame state is stored. (Status note:
//! the module is not yet registered in `render/mod.rs`, so this file is
//! currently compiled only by `rustfmt` checks; wiring is a separate,
//! explicitly approved step — see the crate report accompanying this
//! file.)
//!
//! # Shape, and where it deliberately differs from ADR-0011
//!
//! ADR-0011 §1.1 specifies a richer vocabulary than this skeleton
//! implements, and the differences are recorded here so the later
//! Wave-A work does not mistake a skeleton simplification for a design
//! decision:
//!
//! * ADR-0011 `Surface { body, anchor: SurfaceAnchor }` where
//!   `SurfaceAnchor { normal, heading }` is a body-fixed unit-sphere
//!   direction plus tangent reference, resolved as
//!   `body.position + R_body * normal * surface_radius(body, anchor)`
//!   with an ENU basis `(heading, up × heading, up)`.
//!   This skeleton takes `Surface { body, anchor: Vec3d }` instead:
//!   `anchor` is the *already-resolved* `f64` offset from the body
//!   centre to the surface point (caller composes
//!   `normal * body.radius`). There is no tangent basis yet.
//! * ADR-0011 `frame_pose(world, frame) -> Option<FramePose>` returns
//!   `None` for an unknown body. This skeleton's [`resolve_frame`] is
//!   infallible: an unknown body falls back to the [`FrameId::System`]
//!   pose (barycentric origin, identity rotation). Callers that must
//!   distinguish "missing" from "System" should check
//!   `world.get(id)` first; Wave A should restore the `Option` shape.
//! * ADR-0011 reads body attitude from a `PhysicsWorld.attitudes`
//!   side table (`BodyAttitude`). That side table does not exist yet,
//!   so every resolved pose here has identity rotation. The
//!   *conversion* functions ([`to_local_frame`] / [`from_local_frame`])
//!   already honour a general [`FramePose::rotation`], so attitude
//!   support is additive in [`resolve_frame`] only.
//! * Names follow this task's skeleton (`resolve_frame`,
//!   `to_local_frame`, `from_local_frame`) rather than the ADR's
//!   (`frame_pose`, `to_frame`, `from_frame`).
//!
//! # Precision contract (ADR-0002 / `frame_origin` semantics)
//!
//! [`to_local_frame`] subtracts the `f64` frame origin and rotates in
//! `f64`, casting each component to `f32` exactly once, at the very
//! end. This mirrors [`FrameOrigin::to_local`]: the rounding error is
//! bounded by half the `f32` ulp of the *local* coordinate, not of
//! the barycentric coordinate. Casting `world_pos` to `f32` first
//! would quantise it to ~64 m at `1e9 m` before any subtraction
//! could help — the tests pin this down. [`from_local_frame`] is the
//! exact inverse up to that single `f32` rounding of the local
//! coordinate.
//!
//! [`FrameOrigin`]: super::frame_origin::FrameOrigin

use bevy::prelude::*;

use serde::{Deserialize, Serialize};

use crate::physics::{BodyId, PhysicsWorld, Quatd, Vec3d};

/// A render/presentation coordinate frame, derived from
/// [`PhysicsWorld`] state. Never authoritative, never serialised into
/// a snapshot (ADR-0011 §1.5); only the *selection policy* lives
/// outside this module, and it is not part of this skeleton.
///
/// The hierarchy is strictly `System` → `Body` → `Surface`, a closed
/// enum with no parent graph, so resolution is exhaustive and cannot
/// form cycles (ADR-0011 §1.1).
#[derive(Copy, Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum FrameId {
    /// The physics barycentric frame. The only physics frame; its
    /// origin is the barycentre, `Vec3d::ZERO` (ADR-0002,
    /// ADR-0011 §1.1).
    System,
    /// Body-centred frame: origin is the body's barycentric position.
    /// In v1 the axes are the barycentric axes (identity rotation);
    /// ADR-0011's body-fixed attitude axes arrive with the
    /// `PhysicsWorld.attitudes` side table.
    Body(BodyId),
    /// Surface frame at an authored point on a body. `anchor` is the
    /// `f64` offset from the body's centre to the surface point
    /// (already scaled by the surface radius, e.g.
    /// `normal * body.radius`), *not* a unit-sphere direction — see
    /// the module docs for the ADR-0011 `SurfaceAnchor` deviation.
    /// Rotation is identity in v1: local axes remain the barycentric
    /// axes rather than a tangent/ENU basis.
    Surface { body: BodyId, anchor: Vec3d },
}

/// Rigid transform of a frame relative to the barycentric system
/// frame, in `f64` (ADR-0011 §1.1).
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct FramePose {
    /// Barycentric position (`f64`, metres) of the frame origin;
    /// this maps to local `(0, 0, 0)`.
    pub origin: Vec3d,
    /// Frame-local → barycentric orientation. Identity for every
    /// pose [`resolve_frame`] produces in v1.
    pub rotation: Quatd,
}

impl FramePose {
    /// Creates a pose from a barycentric origin and a
    /// frame-local → barycentric rotation.
    pub fn new(origin: Vec3d, rotation: Quatd) -> Self {
        Self {
            origin,
            rotation: rotation.normalize(),
        }
    }

    /// The [`FrameId::System`] pose: barycentric origin, identity
    /// rotation.
    pub fn system() -> Self {
        Self {
            origin: Vec3d::ZERO,
            rotation: Quatd::IDENTITY,
        }
    }
}

/// Resolves `id` against `world` to a rigid `f64` pose in the
/// barycentric frame. Pure and deterministic: the same `(id, world)`
/// always yields the same pose, and `world` is only read.
///
/// * [`FrameId::System`] → barycentric origin (`Vec3d::ZERO`),
///   identity rotation, regardless of where any body sits.
/// * [`FrameId::Body(id)`] → the body's current barycentric position,
///   identity rotation (v1: no attitude side table yet).
/// * [`FrameId::Surface { body, anchor }`] → `body.position + anchor`,
///   identity rotation (v1: `anchor` is already the surface-radius
///   scaled offset, and no ENU basis is built).
///
/// Unknown bodies fall back to the [`FrameId::System`] pose rather
/// than failing — see the module docs. Because `Body` poses are
/// re-resolved from the world on every call, a moving body moves its
/// frame with it; callers must not cache a pose across physics steps
/// and expect it to track.
pub fn resolve_frame(id: FrameId, world: &PhysicsWorld) -> FramePose {
    match id {
        FrameId::System => FramePose::system(),
        FrameId::Body(body) => match world.get(body) {
            Some(b) => FramePose::new(b.position, Quatd::IDENTITY),
            None => FramePose::system(),
        },
        FrameId::Surface { body, anchor } => match world.get(body) {
            Some(b) => FramePose::new(b.position + anchor, Quatd::IDENTITY),
            None => FramePose::system(),
        },
    }
}

/// Converts a barycentric position to a local-frame `f32` offset.
///
/// The subtraction and (when `pose.rotation` is non-identity) the
/// inverse rotation are done in `f64`; the only `f64` → `f32`
/// conversion is the final component-wise cast. This is the
/// [`FrameOrigin`] translation semantics generalised to a rotated
/// pose, and preserves the ADR-0002 bound: the error is at most half
/// the `f32` ulp of the *local* coordinate.
///
/// [`FrameOrigin`]: super::frame_origin::FrameOrigin
pub fn to_local_frame(pose: &FramePose, world_pos: Vec3d) -> Vec3 {
    let d = to_local_d(pose, world_pos);
    Vec3::new(d.x as f32, d.y as f32, d.z as f32)
}

/// Converts a local-frame `f32` offset back to a barycentric `f64`
/// position. Exact inverse of [`to_local_frame`] up to the single
/// `f32` rounding that already happened when the local coordinate
/// was produced.
pub fn from_local_frame(pose: &FramePose, local: Vec3) -> Vec3d {
    let d = Vec3d::new(local.x as f64, local.y as f64, local.z as f64);
    pose.origin + pose.rotation * d
}

/// `f64` local coordinates: `rotation^-1 * (world_pos - origin)`.
/// Kept separate so [`to_local_frame`] has exactly one place where
/// precision is discarded — the cast after this returns.
fn to_local_d(pose: &FramePose, world_pos: Vec3d) -> Vec3d {
    pose.rotation.inverse() * (world_pos - pose.origin)
}

#[cfg(test)]
mod tests {
    use super::super::frame_origin::FrameOrigin;
    use super::*;
    use crate::physics::{Body, Kind};

    fn world_with_body(id: BodyId, position: Vec3d, radius: f64) -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        let mut body = Body::new(id, "test", Kind::Planet, 1.0e24, radius);
        body.position = position;
        world.add(body);
        world
    }

    #[test]
    fn system_roundtrip() {
        let world = world_with_body(BodyId(1), Vec3d::new(1.0e9, 2.0e8, -3.0e8), 1.0e3);
        let pose = resolve_frame(FrameId::System, &world);
        // The System frame is the barycentric origin itself, not the
        // centre of mass and not any body.
        assert_eq!(pose.origin, Vec3d::ZERO);
        assert_eq!(pose.rotation, Quatd::IDENTITY);

        // Small local-scale positions are exact in f32.
        let pos = Vec3d::new(123.5, -45.25, 67.75);
        let local = to_local_frame(&pose, pos);
        assert_eq!(local, Vec3::new(123.5, -45.25, 67.75));
        assert_eq!(from_local_frame(&pose, local), pos);

        // At barycentric scale the round trip is still bounded by
        // half the f32 ulp of the coordinate itself (the System
        // origin is zero, so there is no nearby anchor to help).
        let far = Vec3d::new(1.0e9, -4.2e8, 7.7e8);
        let err = (from_local_frame(&pose, to_local_frame(&pose, far)) - far).length();
        assert!(
            err <= 3.0 * FrameOrigin::local_rounding_bound(far.length()),
            "system round-trip error {err} m at {far:?}"
        );
    }

    #[test]
    fn body_pose_follows_body_position() {
        let start = Vec3d::new(1.0e9, -4.2e8, 7.7e8);
        let mut world = world_with_body(BodyId(1), start, 1.0e3);

        let pose = resolve_frame(FrameId::Body(BodyId(1)), &world);
        assert_eq!(pose.origin, start);
        assert_eq!(pose.rotation, Quatd::IDENTITY);
        assert_eq!(to_local_frame(&pose, start), Vec3::ZERO);
        assert_eq!(
            to_local_frame(&pose, start + Vec3d::new(10.0, -20.0, 30.0)),
            Vec3::new(10.0, -20.0, 30.0)
        );

        // Moving the body and re-resolving moves the frame; the pose
        // is derived, never cached.
        let moved = Vec3d::new(5.0e8, 1.0e8, -2.0e8);
        world.get_mut(BodyId(1)).expect("body").position = moved;
        let pose = resolve_frame(FrameId::Body(BodyId(1)), &world);
        assert_eq!(pose.origin, moved);
        assert_eq!(to_local_frame(&pose, moved), Vec3::ZERO);
    }

    #[test]
    fn surface_offset_composes() {
        // Anchor is the radius-scaled surface-point offset, v1 style:
        // a point on the "north" of a radius-1000 m body.
        let body_pos = Vec3d::new(1.0e9, 2.0e8, -3.0e8);
        let anchor = Vec3d::new(0.0, 1.0e3, 0.0);
        let world = world_with_body(BodyId(7), body_pos, 1.0e3);

        let pose = resolve_frame(
            FrameId::Surface {
                body: BodyId(7),
                anchor,
            },
            &world,
        );
        assert_eq!(pose.origin, body_pos + anchor);
        assert_eq!(pose.rotation, Quatd::IDENTITY);
        // The surface point itself is local zero; a point 1.7 m
        // above it is at local (0, 1.7, 0) — the metre-scale local
        // coordinates the Surface frame exists to provide.
        assert_eq!(to_local_frame(&pose, body_pos + anchor), Vec3::ZERO);
        assert_eq!(
            to_local_frame(&pose, body_pos + anchor + Vec3d::new(0.0, 1.7, 0.0)),
            Vec3::new(0.0, 1.7, 0.0)
        );

        // The anchor is a fixed offset from the centre, so moving
        // the body carries the surface frame by the same delta.
        let moved = body_pos + Vec3d::new(5.0, -6.0, 7.0);
        let mut world = world;
        world.get_mut(BodyId(7)).expect("body").position = moved;
        let pose = resolve_frame(
            FrameId::Surface {
                body: BodyId(7),
                anchor,
            },
            &world,
        );
        assert_eq!(pose.origin, moved + anchor);
    }

    #[test]
    fn missing_body_falls_back_to_system() {
        let world = PhysicsWorld::new();
        assert_eq!(
            resolve_frame(FrameId::Body(BodyId(99)), &world),
            FramePose::system()
        );
        assert_eq!(
            resolve_frame(
                FrameId::Surface {
                    body: BodyId(99),
                    anchor: Vec3d::new(0.0, 1.0, 0.0),
                },
                &world
            ),
            FramePose::system()
        );
    }

    #[test]
    fn no_f32_rounding_before_final_cast() {
        // Body at ~1e9 m barycentric scale. If `world_pos` were cast
        // to f32 before the origin subtraction, the result would be
        // quantised to the 64 m ulp at that magnitude; the f64
        // difference must be formed first and cast only at the end.
        let origin = Vec3d::new(812_345_678.0, 612_345_678.0, -312_345_678.0);
        let world = world_with_body(BodyId(1), origin, 1.0e3);
        let pose = resolve_frame(FrameId::Body(BodyId(1)), &world);

        // Fractional local offset: exactly representable as f32, so
        // a correct implementation returns it exactly.
        let local_target = Vec3d::new(1.5, -2.25, 3.75);
        let world_pos = origin + local_target;
        let local = to_local_frame(&pose, world_pos);
        assert_eq!(local, Vec3::new(1.5, -2.25, 3.75));
        assert_eq!(
            from_local_frame(&pose, local),
            world_pos,
            "round trip must be exact for f32-exact local offsets"
        );

        // A 100 m-class offset round-trips within the FrameOrigin
        // half-ulp bound of the *local* magnitude, not the
        // barycentric one.
        let offset = Vec3d::new(100.0, -50.0, 25.0);
        let world_pos = origin + offset;
        let err = (from_local_frame(&pose, to_local_frame(&pose, world_pos)) - world_pos).length();
        assert!(
            err <= 3.0 * FrameOrigin::local_rounding_bound(100.0),
            "round-trip error {err} m exceeds local half-ulp bound"
        );
        assert!(err < 1.0e-3, "round-trip error {err} m");

        // Contrast: storing the raw barycentric coordinate in f32
        // loses tens of metres at this distance.
        let raw_err = (Vec3d::new(
            world_pos.x as f32 as f64,
            world_pos.y as f32 as f64,
            world_pos.z as f32 as f64,
        ) - world_pos)
            .length();
        assert!(
            raw_err > 1.0,
            "expected raw f32 storage to be lossy, got {raw_err} m"
        );
    }

    #[test]
    fn rotated_pose_converts_in_f64_and_round_trips() {
        // resolve_frame only emits identity rotations in v1, but the
        // conversion math must be correct for a general pose so the
        // attitude wave is additive. +90° about Y sends local +X to
        // barycentric -Z.
        let pose = FramePose::new(
            Vec3d::new(1.0e9, 0.0, 0.0),
            Quatd::from_axis_angle(Vec3d::Y, std::f64::consts::FRAC_PI_2),
        );
        let back = from_local_frame(&pose, Vec3::new(1.0, 0.0, 0.0));
        assert!(
            (back - Vec3d::new(1.0e9, 0.0, -1.0)).length() < 1.0e-6,
            "rotated from_local_frame gave {back:?}"
        );
        // f64 rotation leaves a ~1e-16 residual; the f32 round-trip
        // must still land within 1e-6 m of the original local offset.
        assert!(
            (to_local_frame(&pose, back) - Vec3::new(1.0, 0.0, 0.0)).length() < 1.0e-6,
            "round-trip drifted: {:?}",
            to_local_frame(&pose, back)
        );
    }
}
