//! Double-precision frame origin for the presentation layer.
//!
//! # Why f32 `Transform`s cannot hold barycentric positions
//!
//! Physics state lives in a barycentric, double-precision frame at SI scale:
//! pocket-system bodies sit ~1e8–1e9 m from the barycentre. Bevy's
//! [`Transform`] is `f32` per component, and an `f32` has only 24 bits of
//! mantissa. Near 1e9 m the spacing between adjacent representable `f32`
//! values (the ulp) is
//!
//! ```text
//! 2^(29 - 23) = 64 m
//! ```
//!
//! so a body written straight from its barycentric position into a
//! `Transform` can only be placed to the nearest 64 m. Worse, when the
//! camera moves a few metres, the stored `f32` position does not change at
//! all — the body "swims" in discrete 64 m jumps, or appears frozen while
//! nearby geometry scrolls. The error is not a rounding nit: it is larger
//! than the ship, larger than small moons, and it grows with distance from
//! the origin.
//!
//! # How re-centring avoids swimming
//!
//! All rendered transforms are expressed *relative* to a [`FrameOrigin`]:
//! a barycentric position `p` (f64) becomes the local offset
//! `p - origin`, rounded once to `f32`. If the origin is kept within
//! ~1e6 m of the camera/focus, every local coordinate is at most ~1e6 m,
//! where the `f32` ulp is 0.125 m — and typically far less, because most
//! rendered bodies are much closer to the focus than the re-centring
//! threshold. The rounding error is then bounded by `ulp(|local|) / 2`
//! and scales with the *local* distance, not with the barycentric
//! distance. The barycentric state itself is never touched: re-centring
//! is a pure presentation offset (a Galilean translation of the render
//! frame), so physics is unaffected.
//!
//! [`FrameOrigin::maybe_recenter_around`] implements the policy: move the
//! origin onto the focus point only once the focus has drifted more than
//! [`DEFAULT_RECENTER_DISTANCE_M`] from the current origin. Snapping the
//! origin exactly onto the focus keeps the focus body at local `(0, 0, 0)`
//! and minimises the largest local coordinate. Callers (camera/focus
//! systems in the game layer) decide what the focus is — typically the
//! ship, or the body the camera is tracking. When the origin moves, every
//! local transform derived from it must be recomputed in the same frame;
//! [`sync_body_transforms`](super::body_render::sync_body_transforms)
//! does this every frame from `PhysicsState`, so no stale transform can
//! survive a re-centre.
//!
//! Precision note: the often-quoted "1 mm at 1e9 m" figure is only
//! achievable when the *local* offset is itself small (ulp of 100 m is
//! ~8e-6 m). At the re-centring threshold of 1e6 m the worst-case local
//! rounding is ~0.06 m — still six orders of magnitude better than
//! storing the raw barycentric coordinate. See the unit tests.

use bevy::prelude::*;

// NOTE: Bevy 0.20.1 is built on glam 0.33, while the physics kernel uses
// glam 0.34 (workspace `glam`). The two `DVec3` types are distinct and do
// not interconvert. The frame origin therefore speaks the physics type
// (`crate::physics::Vec3d`, glam 0.34) at its boundary and converts
// component-by-component into Bevy's `Vec3` (glam 0.33). Never pass a
// Bevy `Vec3` into physics or vice versa without this conversion.
use crate::physics::Vec3d as DVec3;

/// Default distance (m) from the frame origin at which
/// [`FrameOrigin::maybe_recenter_around`] snaps the origin onto the focus.
pub const DEFAULT_RECENTER_DISTANCE_M: f64 = 1.0e6;

/// Barycentric origin of the f32 local render frame.
///
/// A `Resource` in a Bevy app. Defaults to the barycentre (`DVec3::ZERO`).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameOrigin {
    /// Barycentric position (f64, metres) that maps to local `(0, 0, 0)`.
    pub origin: DVec3,
}

impl FrameOrigin {
    /// Creates a frame origin at the given barycentric position.
    pub fn new(origin: DVec3) -> Self {
        Self { origin }
    }

    /// Converts a barycentric position to a local-frame `f32` offset.
    ///
    /// This is the *only* f64 -> f32 conversion in the render path. The
    /// subtraction happens in f64, so the rounding error is at most half
    /// the ulp of the resulting local coordinate.
    pub fn to_local(&self, pos: DVec3) -> Vec3 {
        let d = pos - self.origin;
        Vec3::new(d.x as f32, d.y as f32, d.z as f32)
    }

    /// Converts a local-frame offset back to a barycentric position.
    ///
    /// Inverse of [`to_local`](Self::to_local) up to the single f32
    /// rounding performed there.
    pub fn from_local(&self, local: Vec3) -> DVec3 {
        self.origin + DVec3::new(local.x as f64, local.y as f64, local.z as f64)
    }

    /// Snaps the origin exactly onto `pos`, returning the previous origin.
    ///
    /// The focus point becomes local `(0, 0, 0)`. Callers must recompute
    /// local transforms after recentring; the per-frame sync systems do.
    pub fn recenter_around(&mut self, pos: DVec3) -> DVec3 {
        std::mem::replace(&mut self.origin, pos)
    }

    /// Recentres onto `pos` only if `pos` is farther than
    /// [`DEFAULT_RECENTER_DISTANCE_M`] from the current origin.
    ///
    /// Returns `true` if the origin moved. Frequent recentring is
    /// harmless (transforms are recomputed per frame), but thresholding
    /// avoids origin jitter when the focus hovers near the origin.
    pub fn maybe_recenter_around(&mut self, pos: DVec3) -> bool {
        if (pos - self.origin).length_squared() > DEFAULT_RECENTER_DISTANCE_M.powi(2) {
            self.recenter_around(pos);
            true
        } else {
            false
        }
    }

    /// Worst-case absolute rounding error (m) when a local coordinate of
    /// magnitude `local_magnitude` is stored as `f32`: half the ulp.
    ///
    /// Useful for tests and diagnostics; the true error of any specific
    /// [`to_local`](Self::to_local) call is at most this value.
    pub fn local_rounding_bound(local_magnitude: f64) -> f64 {
        // ulp(x) = 2^(floor(log2(x)) - 23) for f32; 0 for x == 0.
        if local_magnitude <= 0.0 || !local_magnitude.is_finite() {
            return 0.0;
        }
        let exponent = local_magnitude.log2().floor() as i32;
        2f64.powi(exponent - 24) // half ulp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_at_barycentric_scale() {
        let mut origin = FrameOrigin::default();
        // Barycentric point ~1e9 m out; origin snapped nearby so the
        // local offset is small.
        let pos = DVec3::new(1.0e9, -4.2e8, 7.7e8);
        origin.recenter_around(pos - DVec3::new(123.0, -45.0, 67.0));
        let local = origin.to_local(pos);
        let back = origin.from_local(local);
        assert!((back - pos).length() < 1.0e-3, "back={back:?} pos={pos:?}");
    }

    #[test]
    fn error_bound_1e9_offset_origin_within_1e6() {
        // Point at ~1e9 m barycentric offset; origin within 1e6 m of it
        // (here: 100 m away, a focus body). Round-trip error must be
        // below 1 mm.
        let pos = DVec3::new(812_345_678.0, 612_345_678.0, -312_345_678.0);
        let origin = FrameOrigin::new(pos - DVec3::new(100.0, -50.0, 25.0));
        assert!((origin.origin - pos).length() < 1.0e6);
        let err = (origin.from_local(origin.to_local(pos)) - pos).length();
        assert!(err < 1.0e-3, "round-trip error {err} m");
        // Contrast: storing the raw barycentric coordinate in f32 loses
        // ~tens of metres at this distance.
        let raw = DVec3::new(
            pos.x as f32 as f64,
            pos.y as f32 as f64,
            pos.z as f32 as f64,
        );
        let raw_err = (raw - pos).length();
        assert!(
            raw_err > 1.0,
            "expected raw f32 storage to be lossy, got {raw_err}"
        );
    }

    #[test]
    fn error_scales_with_local_not_barycentric() {
        // Same local offset, barycentric position moved by 1e9 m:
        // identical f32 result, because only the difference is stored.
        let local_target = DVec3::new(1.0e5, -2.0e5, 5.0e4);
        let near = FrameOrigin::new(DVec3::ZERO).to_local(local_target);
        let far = FrameOrigin::new(DVec3::new(1.0e9, 0.0, 0.0))
            .to_local(DVec3::new(1.0e9, 0.0, 0.0) + local_target);
        assert_eq!(near, far);
        // Worst case at the re-centring threshold: bounded by half-ulp
        // of 1e6 m (~0.0625 m), not by the barycentric ulp (64 m).
        let bound = FrameOrigin::local_rounding_bound(1.0e6);
        assert!(bound < 0.13 && bound > 0.0, "bound {bound}");
    }

    #[test]
    fn recenter_snaps_focus_to_local_zero() {
        let mut origin = FrameOrigin::default();
        let focus = DVec3::new(5.0e8, 1.0, -2.0);
        let previous = origin.recenter_around(focus);
        assert_eq!(previous, DVec3::ZERO);
        assert_eq!(origin.to_local(focus), Vec3::ZERO);
        assert_eq!(origin.from_local(Vec3::ZERO), focus);
    }

    #[test]
    fn maybe_recenter_only_beyond_threshold() {
        let mut origin = FrameOrigin::new(DVec3::new(1.0e9, 0.0, 0.0));
        assert!(!origin.maybe_recenter_around(DVec3::new(1.0e9 + 5.0e5, 0.0, 0.0)));
        assert_eq!(origin.origin, DVec3::new(1.0e9, 0.0, 0.0));
        assert!(origin.maybe_recenter_around(DVec3::new(1.0e9 + 2.0e6, 0.0, 0.0)));
        assert_eq!(origin.origin, DVec3::new(1.0e9 + 2.0e6, 0.0, 0.0));
    }
}
