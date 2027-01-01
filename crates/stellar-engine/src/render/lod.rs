//! Presentation-only level-of-detail (LOD) core.
//!
//! This module is the pure, Bevy-free heart of Wave 3.1. It decides, from
//! screen-space angular diameter, which shared icosphere detail tier a
//! body visual should use, and it generates deterministic decorative
//! debris. It is wired into `body_render` by the orchestrator; this file
//! itself registers no systems, spawns no entities, and touches no
//! resources.
//!
//! # Presentation only — never physics
//!
//! LOD consumes f64 geometry (a body's visual radius and its f64
//! barycentric distance from the camera, reconstructed through
//! [`FrameOrigin`](super::frame_origin::FrameOrigin) by the caller) and
//! produces presentation state only: a [`LodTier`], a caster-suppression
//! flag, or a decorative-rock anchor. It must never write `Body` fields,
//! `BodyId`, `PhysicsWorld`, `StepConfig`, collision filters, a body's
//! `Transform.scale`, or any snapshot section, and it never despawns a
//! body visual. Tier choice is recomputed presentation state and is
//! never serialised (ADR-0008 §3.1, §3.6; docs/research/lod.md §6).
//!
//! # Angular size, in f64
//!
//! ```text
//! θ = 2 · asin(min(1, R_visual / d))          # radians, f64 throughout
//! px = θ · viewport_height / v_fov            # θ and v_fov in radians
//! ```
//!
//! `d` is the f64 distance between camera and body. The caller computes
//! it in f64 (e.g. `(origin.origin + camera_local_as_f64) - body.position`);
//! [`angular_diameter_px`] takes that already-local f64 distance and
//! does all of its arithmetic in f64, casting to `f32` only for the
//! final pixel value. Never feed it a distance derived from an f32
//! `Transform`: at 1e9 m the f32 ulp is 64 m and tier selection would
//! jitter (ADR-0002, `frame_origin.rs`).
//!
//! # Decorative rocks
//!
//! [`DecorativeRock`]s are **visual texture only**: no `Body`, no
//! `BodyId`, no `PhysicsWorld` entry, no gravity, no collision, no
//! snapshot state, and no `PerfStats.n_bodies` contribution. They are
//! kept out of navigable space by construction in the generator's
//! contract (see [`rock_positions`]) and are `NotShadowCaster` on every
//! preset (the wiring system's job, not this module's). Anchors are f64
//! barycentric; the wiring system must recompute each rock's
//! `Transform` from the anchor through `FrameOrigin::to_local` every
//! frame, never incrementally update a cached f32 transform. The
//! documented answer to "the rock looked close but didn't hit" is that
//! decorative rocks are non-physical by design (ADR-0008 §3.3).

use std::collections::HashMap;

use glam::DQuat;

use crate::physics::{BodyId, Vec3d as DVec3};

/// Nominal angular-diameter threshold (px) above which a body is T0.
///
/// Frozen by ADR-0008 §3.2 / docs/research/lod.md §2.2: T0 `> 400 px`.
pub const T0_THRESHOLD_PX: f32 = 400.0;

/// Nominal angular-diameter threshold (px) below which a body is T2.
///
/// T1 spans `40..=400 px`; T2 is `< 40 px`.
pub const T1_THRESHOLD_PX: f32 = 40.0;

/// Hysteresis margin applied to both nominal thresholds (±10%).
pub const HYSTERESIS_FRACTION: f32 = 0.10;

/// Upgrade to T0 only above this size (`400 * 1.1`). Inside
/// `360..=440` the current tier is kept.
pub const T0_UPGRADE_PX: f32 = T0_THRESHOLD_PX * (1.0 + HYSTERESIS_FRACTION);

/// Downgrade from T0 only below this size (`400 * 0.9`).
pub const T0_DOWNGRADE_PX: f32 = T0_THRESHOLD_PX * (1.0 - HYSTERESIS_FRACTION);

/// Upgrade to T1 only above this size (`40 * 1.1`). Inside `36..=44`
/// the current tier is kept.
pub const T1_UPGRADE_PX: f32 = T1_THRESHOLD_PX * (1.0 + HYSTERESIS_FRACTION);

/// Downgrade from T1 only below this size (`40 * 0.9`).
pub const T1_DOWNGRADE_PX: f32 = T1_THRESHOLD_PX * (1.0 - HYSTERESIS_FRACTION);

/// Below this angular diameter (px) a T2 body may be suppressed as a
/// shadow caster relative to the resolved preset (LOD may only *remove*
/// casters; ADR-0008 §3.4). Suppression restores only above
/// [`CASTER_RESTORE_PX`].
pub const CASTER_SUPPRESS_PX: f32 = 8.0;

/// Above this angular diameter (px) a LOD-suppressed caster is restored.
pub const CASTER_RESTORE_PX: f32 = 10.0;

/// No-camera fallback: `d / R_visual` below this is T0. The 60°-vFOV /
/// 1080 px equivalent of the 400 px threshold (research §2.4).
pub const T0_DISTANCE_RATIO: f64 = 5.19;

/// No-camera fallback: `d / R_visual` below this is T1, otherwise T2.
/// The 60°-vFOV / 1080 px equivalent of the 40 px threshold.
pub const T1_DISTANCE_RATIO: f64 = 51.6;

/// Fixed seed for the decorative debris belt: the system's belt seed 42
/// xor a distinct derivation tag (research §3.2). Any fixed constant is
/// acceptable; this one is recorded here so generation replays exactly.
pub const DECORATIVE_ROCK_SEED: u64 = 42 ^ 0x000D_EC05;

/// Default number of decorative rocks generated for the belt.
pub const DEFAULT_DECORATIVE_ROCK_COUNT: usize = 2_000;

/// Default (demo) debris belt inner radius, in metres.
pub const DEFAULT_BELT_INNER_M: f64 = 4.2e8;

/// Default (demo) debris belt outer radius, in metres.
pub const DEFAULT_BELT_OUTER_M: f64 = 4.6e8;

/// Decorative rock radius range, in metres (log-uniform).
pub const ROCK_RADIUS_MIN_M: f64 = 20.0;
pub const ROCK_RADIUS_MAX_M: f64 = 300.0;

/// Radial density falloff exponent for the belt: `p(r) ∝ (r_min / r)^1.5`.
pub const BELT_RADIAL_DENSITY_EXPONENT: f64 = 1.5;

/// Belt inclination spread, in degrees (Gaussian, σ).
pub const BELT_INCLINATION_SIGMA_DEG: f64 = 1.5;

/// Screen-space detail tier for a body visual.
///
/// Ordered by decreasing detail: `T0` is the full-detail tier. The ship
/// is always T0 (the wiring system forces it; this enum imposes no
/// kind-specific rule).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LodTier {
    /// Close: angular diameter `> 400 px` nominally. `ico(4)` mesh.
    #[default]
    T0,
    /// Mid: angular diameter `40..=400 px` nominally. `ico(3)` mesh.
    T1,
    /// Far: angular diameter `< 40 px` nominally. `ico(2)` mesh.
    T2,
}

impl LodTier {
    /// Nominal tier for an angular diameter in pixels, with no
    /// hysteresis: `> 400 px` → T0, `40..=400 px` → T1, `< 40 px` → T2.
    ///
    /// Non-finite input degrades safely: `+inf` → T0, anything else
    /// non-finite (including NaN) → T2. Negative sizes → T2.
    pub fn tier_for(angular_diameter_px: f32) -> Self {
        if angular_diameter_px.is_infinite() {
            return if angular_diameter_px > 0.0 {
                Self::T0
            } else {
                Self::T2
            };
        }
        if !angular_diameter_px.is_finite() {
            return Self::T2;
        }
        if angular_diameter_px > T0_THRESHOLD_PX {
            Self::T0
        } else if angular_diameter_px >= T1_THRESHOLD_PX {
            Self::T1
        } else {
            Self::T2
        }
    }

    /// Hysteretic transition from `current` at `angular_diameter_px`.
    ///
    /// Upgrade to T0 only above 440 px, downgrade from T0 only below
    /// 360 px; upgrade to T1 only above 44 px, downgrade from T1 only
    /// below 36 px. Inside a band the current tier is kept, so a body
    /// dwelling at a nominal boundary does not oscillate. A jump across
    /// both bands (e.g. T0 → 20 px) moves directly to the far tier in
    /// one call. Non-finite input keeps `current`.
    pub fn next(current: Self, angular_diameter_px: f32) -> Self {
        if !angular_diameter_px.is_finite() {
            return current;
        }
        let mut tier = current;
        // Step repeatedly: a large jump must cross both bands at once,
        // while each individual step still respects its own band.
        loop {
            let stepped = match tier {
                Self::T0 if angular_diameter_px < T0_DOWNGRADE_PX => Self::T1,
                Self::T1 if angular_diameter_px > T0_UPGRADE_PX => Self::T0,
                Self::T1 if angular_diameter_px < T1_DOWNGRADE_PX => Self::T2,
                Self::T2 if angular_diameter_px > T1_UPGRADE_PX => Self::T1,
                _ => tier,
            };
            if stepped == tier {
                return tier;
            }
            tier = stepped;
        }
    }

    /// Icosphere subdivision level for this tier: T0 → `ico(4)`,
    /// T1 → `ico(3)`, T2 → `ico(2)` (shared unit meshes, built once by
    /// the wiring system; a tier change swaps the mesh handle only).
    pub fn ico_level(self) -> u32 {
        match self {
            Self::T0 => 4,
            Self::T1 => 3,
            Self::T2 => 2,
        }
    }
}

/// Nominal tier for an angular diameter in pixels (`> 400` → T0,
/// `40..=400` → T1, `< 40` → T2). Stateless: use [`LodState`] for the
/// ±10% hysteresis behaviour.
pub fn tier_for(angular_diameter_px: f32) -> LodTier {
    LodTier::tier_for(angular_diameter_px)
}

/// Projected angular diameter of a body, in pixels.
///
/// `θ = 2 · asin(min(1, radius_m / distance_m))` in f64, then
/// `px = θ · viewport_height_px / v_fov` with `v_fov` in radians.
///
/// `distance_m` must be the **f64** distance from the camera to the
/// body, already computed in barycentric/local f64 geometry (the input
/// is already-local distance; this function never sees a `Transform`).
/// `radius_m` is the *visual* radius: the body radius for round bodies,
/// `radius * 0.25` for the ship, matching `visual_scale`.
///
/// Edge cases: `distance_m <= 0` (camera at/inside the surface) clamps
/// to a 180° disc; `radius_m <= 0` or a non-finite radius/distance, or
/// a non-positive/non-finite `v_fov` or viewport height, yields 0 px.
pub fn angular_diameter_px(
    radius_m: f64,
    distance_m: f64,
    viewport_height_px: f32,
    v_fov: f32,
) -> f32 {
    if !radius_m.is_finite()
        || radius_m <= 0.0
        || !distance_m.is_finite()
        || !v_fov.is_finite()
        || v_fov <= 0.0
        || !viewport_height_px.is_finite()
        || viewport_height_px <= 0.0
    {
        return 0.0;
    }
    let ratio = if distance_m <= 0.0 {
        1.0
    } else {
        (radius_m / distance_m).clamp(0.0, 1.0)
    };
    let theta = 2.0 * ratio.asin(); // radians, f64
    (theta * f64::from(viewport_height_px) / f64::from(v_fov)) as f32
}

/// No-camera fallback tier from a distance ratio `d / R_visual` alone:
/// `< 5.19` → T0, `< 51.6` → T1, otherwise T2. These are the exact
/// 60°-vFOV / 1080 px equivalents of the pixel thresholds; use only
/// when no camera/viewport is available (headless tests, first frame).
/// Never feed it an f32-`Transform`-derived distance.
pub fn tier_from_distance_ratio(distance_over_radius: f64) -> LodTier {
    if !distance_over_radius.is_finite() || distance_over_radius < 0.0 {
        return LodTier::T2;
    }
    if distance_over_radius < T0_DISTANCE_RATIO {
        LodTier::T0
    } else if distance_over_radius < T1_DISTANCE_RATIO {
        LodTier::T1
    } else {
        LodTier::T2
    }
}

/// No-camera fallback tier from f64 `radius_m` and `distance_m` (see
/// [`tier_from_distance_ratio`]). A degenerate radius or a camera at
/// the surface (`distance_m <= 0`) yields T0.
pub fn tier_from_distance(radius_m: f64, distance_m: f64) -> LodTier {
    if !radius_m.is_finite() || radius_m <= 0.0 || !distance_m.is_finite() {
        return LodTier::T2;
    }
    if distance_m <= 0.0 {
        return LodTier::T0;
    }
    tier_from_distance_ratio(distance_m / radius_m)
}

/// Hysteretic shadow-caster suppression decision for a T2 body.
///
/// Suppress below 8 px; restore only above 10 px; inside `8..=10` keep
/// `currently_suppressed`. The caller must only apply this as a
/// *subtractive* layer on top of the resolved preset (`resolve_preset`)
/// and only for casters it owns the suppression of — it may never add a
/// caster. Non-finite input keeps `currently_suppressed`.
pub fn caster_suppressed(angular_diameter_px: f32, currently_suppressed: bool) -> bool {
    if !angular_diameter_px.is_finite() {
        return currently_suppressed;
    }
    if angular_diameter_px < CASTER_SUPPRESS_PX {
        true
    } else if angular_diameter_px > CASTER_RESTORE_PX {
        false
    } else {
        currently_suppressed
    }
}

/// Per-body LOD state: the current tier plus the hysteresis memory of
/// having entered it.
///
/// The first [`update`](Self::update) call uses the nominal
/// [`tier_for`] thresholds (spawn must not be trapped inside a
/// hysteresis band by an arbitrary initial tier); every later call uses
/// the ±10% bands via [`LodTier::next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodState {
    pub id: BodyId,
    pub tier: LodTier,
    initialized: bool,
}

impl LodState {
    /// New state for `id`, uninitialised. The first `update` picks the
    /// nominal tier for the observed size.
    pub fn new(id: BodyId) -> Self {
        Self {
            id,
            tier: LodTier::T1,
            initialized: false,
        }
    }

    /// State already settled on `tier` (e.g. restored by the caller);
    /// subsequent updates apply hysteresis around it.
    pub fn with_tier(id: BodyId, tier: LodTier) -> Self {
        Self {
            id,
            tier,
            initialized: true,
        }
    }

    /// Current tier.
    pub fn current_tier(&self) -> LodTier {
        self.tier
    }

    /// Observe a new angular diameter (px) and return `true` iff the
    /// tier changed, so the caller knows to swap the mesh handle. The
    /// first call always returns `true`: the uninitialised default
    /// tier is not a real observation, so the caller must apply the
    /// nominal tier even when it happens to equal the default.
    pub fn update(&mut self, angular_diameter_px: f32) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.tier = LodTier::tier_for(angular_diameter_px);
            return true;
        }
        let next_tier = LodTier::next(self.tier, angular_diameter_px);
        if next_tier != self.tier {
            self.tier = next_tier;
            true
        } else {
            false
        }
    }

    /// Observe an f64 `radius_m` / `distance_m` pair (see
    /// [`angular_diameter_px`]) and return `true` iff the tier changed.
    pub fn update_from_distance(
        &mut self,
        radius_m: f64,
        distance_m: f64,
        viewport_height_px: f32,
        v_fov: f32,
    ) -> bool {
        self.update(angular_diameter_px(
            radius_m,
            distance_m,
            viewport_height_px,
            v_fov,
        ))
    }

    /// Force `tier` unconditionally (the ship is always T0). Returns
    /// `true` iff the tier changed. Hysteresis resumes on the next
    /// [`update`](Self::update).
    pub fn force_tier(&mut self, tier: LodTier) -> bool {
        self.initialized = true;
        if tier != self.tier {
            self.tier = tier;
            true
        } else {
            false
        }
    }
}

/// Collection of [`LodState`]s keyed by [`BodyId`], for the wiring
/// system to iterate over visuals. Pure bookkeeping: no Bevy types, no
/// physics access, no allocation beyond the map itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LodTracker {
    states: HashMap<BodyId, LodState>,
}

impl LodTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe `angular_diameter_px` for `id`, creating its state on
    /// first sight. Returns `true` iff the caller must apply a new
    /// tier (a newly created state always counts as changed).
    pub fn update(&mut self, id: BodyId, angular_diameter_px: f32) -> bool {
        let is_new = !self.states.contains_key(&id);
        let state = self.states.entry(id).or_insert_with(|| LodState::new(id));
        let changed = state.update(angular_diameter_px);
        is_new || changed
    }

    /// Observe an f64 distance pair for `id` (see
    /// [`LodState::update_from_distance`]); see [`Self::update`].
    pub fn update_from_distance(
        &mut self,
        id: BodyId,
        radius_m: f64,
        distance_m: f64,
        viewport_height_px: f32,
        v_fov: f32,
    ) -> bool {
        let is_new = !self.states.contains_key(&id);
        let state = self.states.entry(id).or_insert_with(|| LodState::new(id));
        let changed = state.update_from_distance(radius_m, distance_m, viewport_height_px, v_fov);
        is_new || changed
    }

    /// Force `id` to `tier` (creating state if needed; the ship case).
    /// Returns `true` iff the tier changed.
    pub fn force_tier(&mut self, id: BodyId, tier: LodTier) -> bool {
        let is_new = !self.states.contains_key(&id);
        let state = self.states.entry(id).or_insert_with(|| LodState::new(id));
        is_new || state.force_tier(tier)
    }

    /// Current tier for `id`, if tracked.
    pub fn tier(&self, id: BodyId) -> Option<LodTier> {
        self.states.get(&id).map(|state| state.tier)
    }

    /// Full state for `id`, if tracked.
    pub fn state(&self, id: BodyId) -> Option<&LodState> {
        self.states.get(&id)
    }

    /// Drop `id`'s state (its visual was despawned by reconcile).
    pub fn remove(&mut self, id: BodyId) -> Option<LodState> {
        self.states.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn clear(&mut self) {
        self.states.clear();
    }
}

/// Radial band (metres, f64, barycentric) a decorative-rock belt
/// occupies: `inner_m < outer_m`, both positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeltRange {
    pub inner_m: f64,
    pub outer_m: f64,
}

impl BeltRange {
    /// Band from `inner_m` to `outer_m`. The caller must keep the
    /// invariant `0 < inner_m < outer_m`; [`rock_positions`] returns
    /// empty for an invalid band instead of generating garbage.
    pub const fn new(inner_m: f64, outer_m: f64) -> Self {
        Self { inner_m, outer_m }
    }

    /// The demo debris belt between Ondine and Corvina, 4.2–4.6e8 m.
    pub const fn demo_belt() -> Self {
        Self {
            inner_m: DEFAULT_BELT_INNER_M,
            outer_m: DEFAULT_BELT_OUTER_M,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.inner_m.is_finite()
            && self.outer_m.is_finite()
            && self.inner_m > 0.0
            && self.outer_m > self.inner_m
    }
}

/// One decorative debris rock — **presentation only**.
///
/// WARNING: a `DecorativeRock` is not a physics body. It has no
/// `Body`, no `BodyId`, no `PhysicsWorld` entry, no gravity, no
/// collision, and it is never serialised. It must be rendered as a
/// visual (shared low-detail mesh, `NotShadowCaster` on every preset)
/// whose `Transform` is recomputed every frame from this f64
/// barycentric `position` anchor through `FrameOrigin::to_local`.
/// Counting it as a body, giving it a collider, or letting it affect
/// physics is a contract violation (ADR-0008 §3.3, §3.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecorativeRock {
    /// f64 barycentric anchor position, in metres.
    pub position: DVec3,
    /// f64 (unit) orientation quaternion. Convert component-wise to
    /// Bevy's f32 `Quat` at transform-write time, as with positions.
    pub rotation: DQuat,
    /// Visual radius in metres, log-uniform in `[20, 300]`.
    pub radius_m: f64,
}

/// Deterministic decorative-rock generator.
///
/// Pure function of `(seed, count, belt_range)`: the same inputs always
/// produce the identical `Vec` (same anchors, rotations, radii), on any
/// platform, with no `rand` dependency (SplitMix64, as in
/// `starfield.rs`).
///
/// Distribution (docs/research/lod.md §3.2): radius sampled in
/// `[inner_m, outer_m]` with density falloff `p(r) ∝ (r_min / r)^1.5`
/// by rejection sampling; azimuth uniform in `[0, 2π)`; vertical
/// offset Gaussian with σ = 1.5° of inclination (`y ≈ r · gauss · σ`);
/// radius log-uniform in [20, 300] m; uniform random orientation.
///
/// Keep-out is a generation-time contract, not a runtime check: the
/// demo belt band (4.2–4.6e8 m) is chosen outside spawn corridors and
/// parking orbits, and rocks are static, non-physical texture. Returns
/// empty for `count == 0` or an invalid `belt_range`.
pub fn rock_positions(seed: u64, count: usize, belt_range: BeltRange) -> Vec<DecorativeRock> {
    if count == 0 || !belt_range.is_valid() {
        return Vec::new();
    }
    let mut rng = SplitMix64(seed);
    let sigma_rad = BELT_INCLINATION_SIGMA_DEG.to_radians();
    let log_min = ROCK_RADIUS_MIN_M.ln();
    let log_span = ROCK_RADIUS_MAX_M.ln() - log_min;
    let mut rocks = Vec::with_capacity(count);
    for _ in 0..count {
        // Radial: uniform proposal, accept with (inner/r)^exponent.
        let r = loop {
            let r = belt_range.inner_m + rng.next_f64() * (belt_range.outer_m - belt_range.inner_m);
            let accept_prob = (belt_range.inner_m / r).powf(BELT_RADIAL_DENSITY_EXPONENT);
            if rng.next_f64() <= accept_prob {
                break r;
            }
        };
        let azimuth = rng.next_f64() * std::f64::consts::TAU;
        let y = r * rng.next_gaussian() * sigma_rad;
        let position = DVec3::new(r * azimuth.cos(), y, r * azimuth.sin());
        let radius_m = (log_min + rng.next_f64() * log_span).exp();
        rocks.push(DecorativeRock {
            position,
            rotation: rng.next_uniform_quaternion(),
            radius_m,
        });
    }
    rocks
}

/// Dependency-free SplitMix64 PRNG (same algorithm as `starfield.rs`),
/// so decorative-rock generation is identical across platforms.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0, 1)` from the top 53 bits.
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Standard-normal sample via Box-Muller (discards the second
    /// variate; deterministic because the stream is consumed in a
    /// fixed order).
    fn next_gaussian(&mut self) -> f64 {
        loop {
            let u1 = self.next_f64();
            if u1 > 0.0 {
                let u2 = self.next_f64();
                return (-2.0 * u1.ln()).sqrt() * (TAU_F64 * u2).cos();
            }
        }
    }

    /// Uniform random orientation (Shoemake's method on S^3).
    fn next_uniform_quaternion(&mut self) -> DQuat {
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        let u3 = self.next_f64();
        let (s1, s2) = ((1.0 - u1).sqrt(), u1.sqrt());
        DQuat::from_xyzw(
            s1 * (TAU_F64 * u2).sin(),
            s1 * (TAU_F64 * u2).cos(),
            s2 * (TAU_F64 * u3).sin(),
            s2 * (TAU_F64 * u3).cos(),
        )
    }
}

const TAU_F64: f64 = std::f64::consts::TAU;

#[cfg(test)]
mod tests {
    use super::*;

    const FOV_60: f32 = std::f32::consts::FRAC_PI_3;
    const HEIGHT: f32 = 1080.0;

    #[test]
    fn angular_px_matches_geometry() {
        // Veyra (R = 2.4e5 m) at the nominal 400 px boundary distance
        // and at the 40 px boundary distance (research §2.2 table).
        let px400 = angular_diameter_px(2.4e5, 1.25e6, HEIGHT, FOV_60);
        assert!((px400 - 400.0).abs() < 2.0, "px400 = {px400}");
        let px40 = angular_diameter_px(2.4e5, 1.24e7, HEIGHT, FOV_60);
        assert!((px40 - 40.0).abs() < 1.0, "px40 = {px40}");
        // Exact d/R = 5.19 gives ~400 px by construction.
        let exact = angular_diameter_px(2.4e5, 5.19 * 2.4e5, HEIGHT, FOV_60);
        assert!((exact - 400.0).abs() < 1.0, "exact = {exact}");
    }

    #[test]
    fn angular_px_clamps_inside_radius_and_handles_degenerate() {
        // Camera at/inside the surface: 180° disc -> pi * 1080 / (pi/3).
        assert!((angular_diameter_px(1.0e5, 5.0e4, HEIGHT, FOV_60) - 3240.0).abs() < 1.0);
        assert!((angular_diameter_px(1.0e5, 0.0, HEIGHT, FOV_60) - 3240.0).abs() < 1.0);
        assert_eq!(angular_diameter_px(0.0, 1.0e6, HEIGHT, FOV_60), 0.0);
        assert_eq!(angular_diameter_px(1.0e5, 1.0e6, 0.0, FOV_60), 0.0);
        assert_eq!(angular_diameter_px(1.0e5, 1.0e6, HEIGHT, 0.0), 0.0);
        assert_eq!(angular_diameter_px(f64::NAN, 1.0e6, HEIGHT, FOV_60), 0.0);
    }

    #[test]
    fn tier_boundaries_nominal() {
        assert_eq!(tier_for(400.1), LodTier::T0);
        assert_eq!(tier_for(401.0), LodTier::T0);
        assert_eq!(tier_for(400.0), LodTier::T1);
        assert_eq!(tier_for(200.0), LodTier::T1);
        assert_eq!(tier_for(40.0), LodTier::T1);
        assert_eq!(tier_for(39.9), LodTier::T2);
        assert_eq!(tier_for(0.0), LodTier::T2);
        assert_eq!(LodTier::tier_for(500.0), LodTier::T0);
    }

    #[test]
    fn hysteresis_t0_band_no_flip() {
        // Oscillate across the nominal 400 px line by ±5% (380..=420):
        // the tier must never change once settled.
        let mut state = LodState::new(BodyId(1));
        assert!(state.update(500.0), "first update settles to T0");
        assert_eq!(state.tier, LodTier::T0);
        for i in 0..100 {
            let px = if i % 2 == 0 { 420.0 } else { 380.0 };
            assert!(!state.update(px), "flipped at {px}");
        }
        assert_eq!(state.tier, LodTier::T0);
        // Cross the downgrade band edge (360) -> downgrade once.
        assert!(state.update(359.0));
        assert_eq!(state.tier, LodTier::T1);
        // Inside the band from T1, stay T1 up to and including 440.
        assert!(!state.update(420.0));
        assert!(!state.update(440.0));
        // Cross the upgrade edge (440) -> upgrade once.
        assert!(state.update(441.0));
        assert_eq!(state.tier, LodTier::T0);
    }

    #[test]
    fn hysteresis_t1_band_no_flip() {
        let mut state = LodState::new(BodyId(2));
        assert!(state.update(200.0));
        assert_eq!(state.tier, LodTier::T1);
        for i in 0..100 {
            let px = if i % 2 == 0 { 44.0 } else { 38.0 };
            assert!(!state.update(px), "flipped at {px}");
        }
        assert!(state.update(35.0));
        assert_eq!(state.tier, LodTier::T2);
        assert!(!state.update(44.0));
        assert!(state.update(45.0));
        assert_eq!(state.tier, LodTier::T1);
    }

    #[test]
    fn hysteresis_direct_jumps_cross_both_bands() {
        let mut state = LodState::with_tier(BodyId(3), LodTier::T0);
        assert!(state.update(20.0));
        assert_eq!(state.tier, LodTier::T2);
        assert!(state.update(500.0));
        assert_eq!(state.tier, LodTier::T0);
    }

    #[test]
    fn lod_state_first_update_uses_nominal_thresholds() {
        // 420 px is inside the T0 hysteresis band from T1, but a fresh
        // state must settle nominally (T0), not be trapped in T1.
        let mut state = LodState::new(BodyId(4));
        assert!(state.update(420.0));
        assert_eq!(state.tier, LodTier::T0);
        assert!(!state.update(420.0));
        assert!(state.update(359.0));
        assert_eq!(state.tier, LodTier::T1);
    }

    #[test]
    fn ico_levels_match_tiers() {
        assert_eq!(LodTier::T0.ico_level(), 4);
        assert_eq!(LodTier::T1.ico_level(), 3);
        assert_eq!(LodTier::T2.ico_level(), 2);
    }

    #[test]
    fn tier_from_distance_ratio_fallback() {
        assert_eq!(tier_from_distance_ratio(5.0), LodTier::T0);
        assert_eq!(tier_from_distance_ratio(50.0), LodTier::T1);
        assert_eq!(tier_from_distance_ratio(60.0), LodTier::T2);
        assert_eq!(tier_from_distance_ratio(5.19), LodTier::T1);
        assert_eq!(tier_from_distance_ratio(51.6), LodTier::T2);
        // 1.24e6 m is 401.8 px (T0); 1.25e6 m is 398.5 px, just past
        // the nominal 400 px line (T1) — the ratio test, not rounding.
        assert_eq!(tier_from_distance(2.4e5, 1.24e6), LodTier::T0);
        assert_eq!(tier_from_distance(2.4e5, 1.25e6), LodTier::T1);
        // 1.23e7 m is ~40.3 px (T1); 1.24e7 m is 39.9 px, past the
        // 40 px line (T2).
        assert_eq!(tier_from_distance(2.4e5, 1.23e7), LodTier::T1);
        assert_eq!(tier_from_distance(2.4e5, 1.24e7), LodTier::T2);
        assert_eq!(tier_from_distance(2.4e5, 9.0e8), LodTier::T2);
    }

    #[test]
    fn tier_from_f64_distance_shifted_origin() {
        // Body at barycentric 1e9 m; camera reconstructed in f64 as
        // origin + local offset (as sync_star_lights does), never via
        // an f32 Transform. The tier must match the unshifted distance.
        let origin = DVec3::new(1.0e9, 0.0, 0.0);
        let body = DVec3::new(1.0e9 + 1.24e6, 0.0, 0.0);
        let camera_local = DVec3::new(0.0, 0.0, 0.0); // camera at origin
        let camera_barycentric = origin + camera_local;
        let d_shifted = (camera_barycentric - body).length();
        let d_unshifted = 1.24e6_f64;
        assert!((d_shifted - d_unshifted).abs() < 1.0e-6);
        let px = angular_diameter_px(2.4e5, d_shifted, HEIGHT, FOV_60);
        assert_eq!(tier_from_distance(2.4e5, d_shifted), LodTier::T0);
        assert_eq!(tier_for(px), LodTier::T0);
    }

    #[test]
    fn star_and_ship_tiers() {
        // Ship is forced to T0 at any distance (wiring responsibility;
        // here only the forcing primitive is exercised).
        let mut ship = LodState::new(BodyId(10));
        assert!(ship.force_tier(LodTier::T0));
        assert!(!ship.force_tier(LodTier::T0));
        assert_eq!(ship.tier, LodTier::T0);
        // Astraea (R = 6e6 m): T0 at 3e7 m (415 px), T1 at 1e8 m
        // (~69 px), T2 at 9e8 m (~13.8 px) per the frozen formula.
        assert_eq!(
            tier_for(angular_diameter_px(6.0e6, 3.0e7, HEIGHT, FOV_60)),
            LodTier::T0
        );
        assert_eq!(
            tier_for(angular_diameter_px(6.0e6, 1.0e8, HEIGHT, FOV_60)),
            LodTier::T1
        );
        assert_eq!(
            tier_for(angular_diameter_px(6.0e6, 9.0e8, HEIGHT, FOV_60)),
            LodTier::T2
        );
    }

    #[test]
    fn caster_suppression_hysteresis() {
        assert!(caster_suppressed(7.9, false));
        assert!(
            caster_suppressed(9.0, true),
            "inside 8..=10 keep suppressed"
        );
        assert!(!caster_suppressed(9.0, false), "inside 8..=10 keep clear");
        assert!(caster_suppressed(8.0, true));
        assert!(!caster_suppressed(10.0, false));
        assert!(!caster_suppressed(10.1, true));
        assert!(caster_suppressed(f32::NAN, true));
    }

    #[test]
    fn lod_tracker_creates_updates_and_removes() {
        let mut tracker = LodTracker::new();
        assert!(tracker.is_empty());
        assert!(tracker.update(BodyId(7), 500.0), "new entry counts changed");
        assert_eq!(tracker.tier(BodyId(7)), Some(LodTier::T0));
        assert!(!tracker.update(BodyId(7), 500.0));
        assert!(tracker.update(BodyId(7), 10.0));
        assert_eq!(tracker.tier(BodyId(7)), Some(LodTier::T2));
        assert_eq!(tracker.len(), 1);
        assert!(tracker.remove(BodyId(7)).is_some());
        assert_eq!(tracker.tier(BodyId(7)), None);
        assert!(tracker.is_empty());
    }

    #[test]
    fn rock_positions_deterministic() {
        let a = rock_positions(DECORATIVE_ROCK_SEED, 200, BeltRange::demo_belt());
        let b = rock_positions(DECORATIVE_ROCK_SEED, 200, BeltRange::demo_belt());
        let c = rock_positions(DECORATIVE_ROCK_SEED + 1, 200, BeltRange::demo_belt());
        assert_eq!(a, b, "same seed must replay byte-identically");
        assert_ne!(a, c, "different seed must differ");
        assert_eq!(a.len(), 200);
    }

    #[test]
    fn rock_positions_in_belt_with_valid_anchors() {
        let rocks = rock_positions(42, 500, BeltRange::demo_belt());
        assert_eq!(rocks.len(), 500);
        for rock in &rocks {
            // Radial (XZ-plane) distance stays in the belt band.
            let radial =
                (rock.position.x * rock.position.x + rock.position.z * rock.position.z).sqrt();
            assert!(
                (BeltRange::demo_belt().inner_m..=BeltRange::demo_belt().outer_m).contains(&radial),
                "radial {radial} outside belt"
            );
            assert!(
                (ROCK_RADIUS_MIN_M..=ROCK_RADIUS_MAX_M).contains(&rock.radius_m),
                "radius {} out of range",
                rock.radius_m
            );
            assert!(
                (rock.rotation.length() - 1.0).abs() < 1e-12,
                "rotation must be unit: {}",
                rock.rotation.length()
            );
        }
    }

    #[test]
    fn rock_positions_zero_count_and_invalid_range() {
        assert!(rock_positions(1, 0, BeltRange::demo_belt()).is_empty());
        assert!(rock_positions(1, 10, BeltRange::new(4.6e8, 4.2e8)).is_empty());
        assert!(rock_positions(1, 10, BeltRange::new(0.0, 4.2e8)).is_empty());
        assert!(BeltRange::demo_belt().is_valid());
        assert!(!BeltRange::new(4.2e8, 4.2e8).is_valid());
    }
}
