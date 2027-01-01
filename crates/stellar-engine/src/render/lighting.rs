//! Multi-star directional lighting and camera post-processing
//! (docs/lighting-spec.md v0.1, ADR-0005).
//!
//! # Lighting model
//!
//! Every [`Kind::Star`] body in [`PhysicsState`] gets one
//! [`DirectionalLight`] ([`sync_star_lights`], Update). Each star has an
//! authored [`StarLightProfile`] (luminous intensity in candela, colour,
//! HDR emissive) stored in the [`StarLightProfiles`] resource, populated
//! by the game layer from system data — never derived from `BodyId`
//! parity. Unprofiled stars use a radius-squared fallback profile.
//!
//! Per frame, for each star at barycentric f64 distance `r` from the
//! sample point (the ship/focus body, or `origin + camera local`
//! reconstructed in f64 when there is no focus body):
//!
//! ```text
//! E = clamp(I_v / max(r, star_radius)^2, 1.0, 2.0e6)   // lux
//! ```
//!
//! Direction is computed in f64 as `normalize(sample - star.position)`
//! before casting to f32, then applied with
//! [`Transform::look_to`] (the light shines along its -Z axis, i.e.
//! star -> scene). Degenerate/non-finite directions keep the previous
//! orientation. All bodies share the focus distance/direction: a
//! documented v0.1 approximation (see the spec §1.1).
//!
//! # Shadows and presets
//!
//! [`LightingQuality`] (default Medium) and [`LightingPlatformCaps`]
//! resolve through [`resolve_preset`] to the spec §4 table: Medium
//! gives exactly one shadow-casting light (the dominant star by
//! computed illuminance, re-evaluated every frame), a 1024 shadow map,
//! and 2 cascades natively (1 on WebGL2/wasm32); Low casts no shadows;
//! High (native only) casts from both stars at 2048 with 4+1 cascades.
//!
//! # Camera post settings
//!
//! [`ensure_camera_post_settings`] applies the spec §2.3/§2.6 look to
//! every `Camera3d`: explicit [`Hdr`], `Tonemapping::AcesFitted`,
//! fixed `Exposure { ev100: 15.0 }` (`Exposure::SUNLIGHT` — *never*
//! `from_physical_camera` with the f/1 default, which is EV100 ≈ 6.97
//! and ~256x too bright for 100k lux), a thresholded additive [`Bloom`]
//! (threshold 1.5, so only HDR star discs bloom), and preset `Msaa`.
//! Under `DefaultPlugins` Bevy auto-inserts its own defaults on
//! `Camera3d` via `#[require]` / `register_required_components`
//! (`Exposure::BLENDER` EV100 9.7, `Tonemapping::TonyMcMapface`,
//! `Msaa::Sample4`), so values equal to those Bevy defaults are
//! corrected to the spec values; genuinely customised values
//! (ev100 outside 9.0..=10.5, non-`TonyMcMapface` tonemapping,
//! non-`Sample4` MSAA) are left alone.
//!
//! Ambient is a cool-blue [`GlobalAmbientLight`] at 250 cd/m²
//! (spec §2.5), visible as a night-side fill at EV15.

use std::collections::HashMap;

use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::{CascadeShadowConfig, CascadeShadowConfigBuilder, DirectionalLightShadowMap};
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::prelude::*;
use bevy::render::view::Msaa;

use crate::physics::{BodyId, Kind, Vec3d as DVec3};
use crate::render::body_render::PhysicsState;
use crate::render::frame_origin::FrameOrigin;

/// Illuminance clamp bounds (lux), spec §1.1: f32-safe range.
pub const E_MIN_LUX: f64 = 1.0;
pub const E_MAX_LUX: f64 = 2.0e6;

/// Authored presentation profile for one star (spec §2).
///
/// `luminous_intensity_cd` is the isotropic luminous intensity `I_v` in
/// candela: directional illuminance at distance `r` is `I_v / r^2` lux.
/// `emissive` is the HDR linear radiance used for the star's lit
/// [`StandardMaterial`] (spec §2.7); it is only meaningful on a lit
/// material — the unlit PBR branch ignores emissive entirely.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct StarLightProfile {
    pub luminous_intensity_cd: f64,
    pub color: Color,
    pub emissive: LinearRgba,
}

impl StarLightProfile {
    /// Astraea, the hot dominant star (spec §2.2).
    pub const fn astraea() -> Self {
        Self {
            luminous_intensity_cd: 7.5e21,
            color: Color::srgb(0.82, 0.90, 1.00),
            emissive: LinearRgba::rgb(1.7e5, 2.0e5, 2.4e5),
        }
    }

    /// Vesper, the cool companion (spec §2.2).
    pub const fn vesper() -> Self {
        Self {
            luminous_intensity_cd: 1.5e21,
            color: Color::srgb(1.00, 0.72, 0.45),
            emissive: LinearRgba::rgb(1.4e5, 0.7e5, 0.3e5),
        }
    }

    /// Fallback for a star with no authored profile (spec §2.1):
    /// `I_v = 7.5e21 * (radius / 6.0e6 m)^2` cd, neutral 5800 K tint,
    /// generic HDR emissive scaled by the same radius factor.
    pub fn fallback(radius_m: f64) -> Self {
        let factor = if radius_m.is_finite() && radius_m > 0.0 {
            (radius_m / 6.0e6).powi(2)
        } else {
            1.0
        };
        Self {
            luminous_intensity_cd: 7.5e21 * factor,
            color: Color::srgb(1.00, 0.96, 0.88),
            emissive: LinearRgba::rgb(1.5e5, 1.7e5, 1.9e5) * factor as f32,
        }
    }
}

/// Per-star profiles keyed by [`BodyId`], populated by the game layer.
/// Lookup is by id only — two insertion orders give identical profiles.
#[derive(Resource, Clone, Debug, Default)]
pub struct StarLightProfiles {
    by_id: HashMap<BodyId, StarLightProfile>,
}

impl StarLightProfiles {
    pub fn insert(&mut self, id: BodyId, profile: StarLightProfile) {
        self.by_id.insert(id, profile);
    }

    pub fn get(&self, id: BodyId) -> Option<&StarLightProfile> {
        self.by_id.get(&id)
    }

    /// Authored profile for `id`, or the radius-squared fallback when
    /// the star is unprofiled.
    pub fn profile_for(&self, id: BodyId, radius_m: f64) -> StarLightProfile {
        self.by_id
            .get(&id)
            .copied()
            .unwrap_or_else(|| StarLightProfile::fallback(radius_m))
    }
}

/// Illuminance (lux) of `profile` at barycentric `distance_m` from a
/// star of `star_radius_m`: `I_v / max(r, radius)^2`, clamped to
/// [`E_MIN_LUX`]/[`E_MAX_LUX`]. Non-finite distances clamp to
/// [`E_MAX_LUX`] (never NaN); zero/tiny distances use the star radius.
pub fn illuminance_at(profile: &StarLightProfile, distance_m: f64, star_radius_m: f64) -> f32 {
    if !distance_m.is_finite() {
        return E_MAX_LUX as f32;
    }
    let r = distance_m.max(star_radius_m).max(1.0);
    let e = profile.luminous_intensity_cd / (r * r);
    e.clamp(E_MIN_LUX, E_MAX_LUX) as f32
}

/// Star -> sample direction as an f32 [`Vec3`], normalised in f64
/// before the cast (ADR-0002 §7). `None` when the vector is zero or
/// non-finite (caller keeps the previous orientation).
pub fn star_light_direction(sample_f64: DVec3, star_position_f64: DVec3) -> Option<Vec3> {
    let d = sample_f64 - star_position_f64;
    if !d.is_finite() {
        return None;
    }
    let len = d.length();
    if len <= 0.0 || !len.is_finite() {
        return None;
    }
    let dir = Vec3::new(
        d.x as f32 / len as f32,
        d.y as f32 / len as f32,
        d.z as f32 / len as f32,
    );
    if dir.is_finite() && dir.length_squared() > f32::EPSILON {
        Some(dir.normalize())
    } else {
        None
    }
}

/// Dominant star: highest illuminance; ties break by larger radius,
/// then lower [`BodyId`]. Input rows are `(id, radius_m, illuminance)`.
pub fn select_dominant_star(candidates: &[(BodyId, f64, f32)]) -> Option<BodyId> {
    candidates
        .iter()
        .copied()
        .max_by(|a, b| {
            a.2.partial_cmp(&b.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| b.0.cmp(&a.0)) // lower id wins on a full tie
        })
        .map(|(id, _, _)| id)
}

/// Render-quality preset (spec §4). Medium is the v0.1 default.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightingQuality {
    Low,
    #[default]
    Medium,
    High,
}

/// Platform capability caps for preset resolution (spec §3.2/§4).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightingPlatformCaps {
    pub webgl2: bool,
}

impl LightingPlatformCaps {
    pub fn native() -> Self {
        Self {
            webgl2: cfg!(target_arch = "wasm32"),
        }
    }
}

/// Effective lighting configuration after applying the quality preset
/// and platform caps (spec §4). Pure: [`resolve_preset`] is testable
/// headlessly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedLighting {
    /// Effective quality (High maps to Medium on WebGL2).
    pub quality: LightingQuality,
    pub shadow_map_size: usize,
    /// Number of shadow-casting lights (0, 1, or 2).
    pub shadow_caster_count: usize,
    pub dominant_cascades: usize,
    pub secondary_cascades: usize,
    pub dominant_max_distance: f32,
    pub secondary_max_distance: f32,
    pub bloom_max_mip_dimension: u32,
    pub bloom_intensity: f32,
    pub msaa: Msaa,
}

pub fn resolve_preset(quality: LightingQuality, caps: LightingPlatformCaps) -> ResolvedLighting {
    let effective = if caps.webgl2 && matches!(quality, LightingQuality::High) {
        LightingQuality::Medium
    } else {
        quality
    };
    match effective {
        LightingQuality::Low => ResolvedLighting {
            quality: effective,
            shadow_map_size: 1024, // irrelevant: no casters
            shadow_caster_count: 0,
            dominant_cascades: 1,
            secondary_cascades: 0,
            dominant_max_distance: 2.0e6,
            secondary_max_distance: 2.0e6,
            bloom_max_mip_dimension: 256,
            bloom_intensity: 0.15,
            msaa: Msaa::Off,
        },
        LightingQuality::Medium => ResolvedLighting {
            quality: effective,
            shadow_map_size: 1024,
            shadow_caster_count: 1,
            dominant_cascades: if caps.webgl2 { 1 } else { 2 },
            secondary_cascades: 0,
            dominant_max_distance: 2.0e6,
            secondary_max_distance: 2.0e6,
            bloom_max_mip_dimension: 512,
            bloom_intensity: 0.25,
            msaa: Msaa::Off,
        },
        LightingQuality::High => ResolvedLighting {
            quality: effective,
            shadow_map_size: 2048,
            shadow_caster_count: 2,
            dominant_cascades: 4,
            secondary_cascades: 1,
            dominant_max_distance: 1.0e7,
            secondary_max_distance: 2.0e6,
            bloom_max_mip_dimension: 512,
            bloom_intensity: 0.25,
            msaa: Msaa::Sample4,
        },
    }
}

/// Cascade config for one star light under `resolved`: dominant lights
/// use the dominant cascade count/max distance, others the secondary.
/// Non-casting lights still get a valid config (required component);
/// it is unused while `shadow_maps_enabled` is false.
pub fn cascade_config_for(resolved: ResolvedLighting, dominant: bool) -> CascadeShadowConfig {
    let (num_cascades, first_far, max_distance) = if dominant {
        (
            resolved.dominant_cascades,
            1.0e4,
            resolved.dominant_max_distance,
        )
    } else {
        (
            resolved.secondary_cascades.max(1),
            2.0e6,
            resolved.secondary_max_distance,
        )
    };
    // A single cascade ignores first_cascade_far_bound; set it equal to
    // the max for clarity, as in spec §3.2.
    let first_far = if num_cascades == 1 {
        max_distance
    } else {
        first_far
    };
    CascadeShadowConfigBuilder {
        num_cascades,
        minimum_distance: 1.0,
        first_cascade_far_bound: first_far,
        maximum_distance: max_distance,
        overlap_proportion: 0.2,
    }
    .build()
}

/// Thresholded additive bloom for the resolved preset (spec §2.6):
/// threshold 1.5 on every preset so only HDR star discs bloom.
pub fn bloom_for(resolved: ResolvedLighting) -> Bloom {
    Bloom {
        intensity: resolved.bloom_intensity,
        low_frequency_boost: 0.7,
        low_frequency_boost_curvature: 0.95,
        high_pass_frequency: 1.0,
        prefilter: BloomPrefilter {
            threshold: 1.5,
            threshold_softness: 0.5,
        },
        composite_mode: BloomCompositeMode::Additive,
        max_mip_dimension: resolved.bloom_max_mip_dimension,
        scale: Vec2::ONE,
    }
}

/// Fixed v0.1 exposure: EV100 15.0 (`Exposure::SUNLIGHT`).
pub fn default_exposure() -> Exposure {
    Exposure::SUNLIGHT
}

/// Inclusive EV100 window recognised as Bevy's auto-inserted default
/// exposure (`Exposure::BLENDER`, ev100 9.7, via
/// `register_required_components::<Camera3d, Exposure>()` in
/// `bevy_render::camera::CameraPlugin`). Values inside the window are
/// treated as "never customised" and corrected to the spec exposure;
/// values outside it are treated as a deliberate user choice.
/// The window is deliberately wider than the single default value so
/// near-default tweaks that are still clearly Bevy-default-derived
/// are also corrected, per the fix for verification #3.
pub const BEVY_DEFAULT_EXPOSURE_EV100_RANGE: std::ops::RangeInclusive<f32> = 9.0..=10.5;

pub fn is_bevy_default_exposure(ev100: f32) -> bool {
    BEVY_DEFAULT_EXPOSURE_EV100_RANGE.contains(&ev100)
}

/// Bevy's auto-inserted default tonemapping for `Camera3d`
/// (`register_required_components::<Camera3d, Tonemapping>()` in
/// `bevy_core_pipeline::core_3d`, whose `Default` is
/// `Tonemapping::TonyMcMapface`).
pub fn is_bevy_default_tonemapping(tonemapping: &Tonemapping) -> bool {
    matches!(tonemapping, Tonemapping::TonyMcMapface)
}

/// Tunables kept for game-level ambient override. Defaults are the
/// spec §2.5 values; lighting itself is profile-driven (see above).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct StarLightSettings {
    pub exposure_ev100: f32,
    /// Global ambient brightness in cd/m^2.
    pub ambient_brightness: f32,
    pub ambient_color: Color,
}

impl Default for StarLightSettings {
    fn default() -> Self {
        Self {
            exposure_ev100: 15.0,
            ambient_brightness: 250.0,
            ambient_color: Color::srgb(0.55, 0.65, 0.85),
        }
    }
}

/// Component marking a `DirectionalLight` entity as driven by a star body.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarLight {
    pub body_id: BodyId,
}

/// Sets the global ambient light from settings (spec §2.5). Runs on
/// Update but only writes when the value differs, keeping it
/// idempotent. The plugin inserts the spec ambient if absent.
pub fn apply_ambient_light(
    settings: Res<StarLightSettings>,
    mut ambient: Option<ResMut<GlobalAmbientLight>>,
) {
    let Some(ambient) = ambient.as_deref_mut() else {
        return;
    };
    if (ambient.brightness - settings.ambient_brightness).abs() > f32::EPSILON {
        ambient.brightness = settings.ambient_brightness;
    }
    ambient.color = settings.ambient_color;
}

/// Reconciles `DirectionalLight` entities with star bodies, and each
/// frame recomputes illuminance, f64 direction, dominance, shadow
/// enablement and cascade config from the current star positions.
#[allow(clippy::too_many_arguments)]
pub fn sync_star_lights(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    profiles: Option<Res<StarLightProfiles>>,
    settings: Res<StarLightSettings>,
    quality: Option<Res<LightingQuality>>,
    caps: Option<Res<LightingPlatformCaps>>,
    origin: Res<FrameOrigin>,
    camera: Query<&Transform, (With<Camera3d>, Without<StarLight>)>,
    mut shadow_map: Option<ResMut<DirectionalLightShadowMap>>,
    mut lights: Query<(
        Entity,
        &StarLight,
        &mut Transform,
        &mut DirectionalLight,
        &mut CascadeShadowConfig,
    )>,
) {
    let Some(state) = state else { return };
    let _ = settings;
    let profiles = profiles.as_deref();
    let resolved = resolve_preset(
        quality.map_or(LightingQuality::Medium, |q| *q),
        caps.map_or_else(LightingPlatformCaps::native, |c| *c),
    );
    if let Some(shadow_map) = shadow_map
        .as_deref_mut()
        .filter(|s| s.size != resolved.shadow_map_size)
    {
        shadow_map.size = resolved.shadow_map_size;
    }
    let stars: Vec<_> = state
        .world
        .bodies
        .iter()
        .filter(|b| b.kind == Kind::Star)
        .collect();
    let existing: std::collections::HashSet<BodyId> =
        lights.iter().map(|(_, l, _, _, _)| l.body_id).collect();
    for star in &stars {
        if existing.contains(&star.id) {
            continue;
        }
        let profile = profiles.map_or_else(
            || StarLightProfile::fallback(star.radius),
            |p| p.profile_for(star.id, star.radius),
        );
        commands.spawn((
            StarLight { body_id: star.id },
            DirectionalLight {
                color: profile.color,
                illuminance: 0.0,
                shadow_maps_enabled: false,
                contact_shadows_enabled: false,
                ..default()
            },
            Transform::default(),
            cascade_config_for(resolved, true),
        ));
    }

    // Sample point in barycentric f64: the ship/focus body when present,
    // else the camera's local translation reconstructed through the
    // frame origin. Never subtract f32 local transforms at system scale.
    let sample_f64 = state
        .world
        .bodies
        .iter()
        .find(|b| b.kind == Kind::Ship)
        .map(|ship| ship.position)
        .or_else(|| {
            camera
                .iter()
                .next()
                .map(|t| origin.from_local(t.translation))
        })
        .unwrap_or(origin.origin);

    // Illuminance per star, then dominance for shadow-caster selection.
    let mut computed: Vec<(BodyId, f64, f32, StarLightProfile)> = Vec::with_capacity(stars.len());
    for star in &stars {
        let profile = profiles.map_or_else(
            || StarLightProfile::fallback(star.radius),
            |p| p.profile_for(star.id, star.radius),
        );
        let distance = (sample_f64 - star.position).length();
        let e = illuminance_at(&profile, distance, star.radius);
        computed.push((star.id, star.radius, e, profile));
    }
    let dominant = select_dominant_star(
        &computed
            .iter()
            .map(|(id, radius, e, _)| (*id, *radius, *e))
            .collect::<Vec<_>>(),
    );

    for (entity, light, mut transform, mut directional, mut cascade) in &mut lights {
        let Some(star) = state.body(light.body_id) else {
            commands.entity(entity).despawn();
            continue;
        };
        let Some((_, _, e, profile)) = computed.iter().find(|(id, _, _, _)| *id == light.body_id)
        else {
            continue;
        };
        directional.color = profile.color;
        directional.illuminance = *e;
        let is_dominant = dominant == Some(light.body_id);
        // Low: no casters. Medium: dominant only. High: both stars
        // (shadow_caster_count == 2 covers every star in the rig).
        directional.shadow_maps_enabled = match resolved.shadow_caster_count {
            0 => false,
            1 => is_dominant,
            _ => true,
        };
        *cascade = cascade_config_for(resolved, is_dominant);
        if let Some(dir) = star_light_direction(sample_f64, star.position) {
            // look_to aims the -Z forward axis along `dir` (star ->
            // sample), which is the direction a DirectionalLight shines
            // in. Use X as up when the direction is near-vertical so
            // look_to stays well-conditioned.
            let up = if dir.dot(Vec3::Y).abs() > 0.9999 {
                Vec3::X
            } else {
                Vec3::Y
            };
            transform.look_to(dir, up);
        }
        // Zero/non-finite direction: keep the previous orientation.
    }
}

/// Applies the engine default post look to cameras: explicit `Hdr`,
/// thresholded additive `Bloom`, ACES tonemapping, fixed EV100 15
/// `Exposure`, and preset `Msaa`. Missing components are inserted.
/// Components present with Bevy's auto-inserted defaults (EV100 in
/// 9.0..=10.5, `Tonemapping::TonyMcMapface`, `Msaa::Sample4`) are
/// replaced with the spec/preset values — under `DefaultPlugins` those
/// defaults arrive via `#[require]`/`register_required_components`
/// before this system ever runs, so a fill-only-if-missing check would
/// never take effect. Customised values outside those defaults are
/// left alone.
/// The camera query lists every post-processing component the spec
/// manages; a type alias would obscure which components are touched.
#[allow(clippy::type_complexity)]
pub fn ensure_camera_post_settings(
    mut commands: Commands,
    settings: Res<StarLightSettings>,
    quality: Option<Res<LightingQuality>>,
    caps: Option<Res<LightingPlatformCaps>>,
    cameras: Query<
        (
            Entity,
            Option<&Bloom>,
            Option<&Tonemapping>,
            Option<&Exposure>,
            Option<&Hdr>,
            Option<&Msaa>,
        ),
        With<Camera3d>,
    >,
) {
    let resolved = resolve_preset(
        quality.map_or(LightingQuality::Medium, |q| *q),
        caps.map_or_else(LightingPlatformCaps::native, |c| *c),
    );
    for (entity, bloom, tonemapping, exposure, hdr, msaa) in &cameras {
        if bloom.is_none() {
            commands.entity(entity).insert(bloom_for(resolved));
        }
        match tonemapping {
            None => {
                commands.entity(entity).insert(Tonemapping::AcesFitted);
            }
            Some(t) if is_bevy_default_tonemapping(t) => {
                commands.entity(entity).insert(Tonemapping::AcesFitted);
            }
            Some(_) => {} // custom tonemapping: leave alone
        }
        match exposure {
            None => {
                commands.entity(entity).insert(Exposure {
                    ev100: settings.exposure_ev100,
                });
            }
            Some(e) if is_bevy_default_exposure(e.ev100) && e.ev100 != settings.exposure_ev100 => {
                commands.entity(entity).insert(Exposure {
                    ev100: settings.exposure_ev100,
                });
            }
            Some(_) => {} // custom exposure: leave alone
        }
        if hdr.is_none() {
            commands.entity(entity).insert(Hdr);
        }
        match msaa {
            None => {
                commands.entity(entity).insert(resolved.msaa);
            }
            // Bevy's auto-inserted default; correct it to the preset
            // (Off on Low/Medium). No-op on High, where resolved == Sample4.
            Some(Msaa::Sample4) if resolved.msaa != Msaa::Sample4 => {
                commands.entity(entity).insert(resolved.msaa);
            }
            Some(_) => {} // custom MSAA: leave alone
        }
    }
}

/// Plugin: star-driven directional lights, cool-blue ambient, and
/// default camera post settings.
///
/// Requires [`PhysicsState`] to be present for lights to spawn
/// (systems no-op without it) and a [`FrameOrigin`] resource
/// (inserted here if absent). The ambient resource is inserted with
/// spec values only if the game has not already provided one.
pub struct LightingPlugin;

impl Plugin for LightingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StarLightSettings>()
            .init_resource::<StarLightProfiles>()
            .init_resource::<LightingQuality>()
            .init_resource::<LightingPlatformCaps>()
            .init_resource::<DirectionalLightShadowMap>()
            .init_resource::<FrameOrigin>();
        if !app.world().contains_resource::<GlobalAmbientLight>() {
            app.insert_resource(GlobalAmbientLight {
                color: Color::srgb(0.55, 0.65, 0.85),
                brightness: 250.0,
                ..default()
            });
        }
        app.add_systems(
            Update,
            (
                apply_ambient_light,
                sync_star_lights,
                ensure_camera_post_settings,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{Body, Kind, PhysicsWorld};

    #[test]
    fn illuminance_inverse_square_and_clamps() {
        let astraea = StarLightProfile::astraea();
        let vesper = StarLightProfile::vesper();
        // Reference values at 3e8 m (spec §2.2).
        assert!(
            (illuminance_at(&astraea, 3.0e8, 6.0e6) - 83_333.0).abs() < 1.0,
            "Astraea at 3e8: {}",
            illuminance_at(&astraea, 3.0e8, 6.0e6)
        );
        assert!(
            (illuminance_at(&vesper, 3.0e8, 3.2e6) - 16_667.0).abs() < 1.0,
            "Vesper at 3e8: {}",
            illuminance_at(&vesper, 3.0e8, 3.2e6)
        );
        assert!(
            ((illuminance_at(&astraea, 3.0e8, 6.0e6) / illuminance_at(&vesper, 3.0e8, 3.2e6))
                - 5.0)
                .abs()
                < 0.01
        );
        // Doubling distance quarters the lux.
        let near = illuminance_at(&astraea, 3.0e8, 6.0e6);
        let far = illuminance_at(&astraea, 6.0e8, 6.0e6);
        assert!((near / far - 4.0).abs() < 0.01, "near={near} far={far}");
        // Clamps: huge distance -> E_MIN, inside the star / zero / NaN -> E_MAX, never NaN.
        assert_eq!(illuminance_at(&astraea, 1.0e12, 6.0e6), E_MIN_LUX as f32);
        assert_eq!(illuminance_at(&astraea, 0.0, 6.0e6), E_MAX_LUX as f32);
        assert_eq!(illuminance_at(&astraea, f64::NAN, 6.0e6), E_MAX_LUX as f32);
        assert!(illuminance_at(&astraea, f64::INFINITY, 6.0e6).is_finite());
    }

    #[test]
    fn profiles_are_data_driven() {
        let mut profiles = StarLightProfiles::default();
        profiles.insert(BodyId(1), StarLightProfile::astraea());
        profiles.insert(BodyId(2), StarLightProfile::vesper());
        let a = profiles.profile_for(BodyId(1), 6.0e6);
        let v = profiles.profile_for(BodyId(2), 3.2e6);
        assert_eq!(a.luminous_intensity_cd, 7.5e21);
        assert_eq!(v.luminous_intensity_cd, 1.5e21);
        assert_eq!(a.color, Color::srgb(0.82, 0.90, 1.00));
        assert_eq!(v.color, Color::srgb(1.00, 0.72, 0.45));
        // Insertion order does not matter.
        let mut reversed = StarLightProfiles::default();
        reversed.insert(BodyId(2), StarLightProfile::vesper());
        reversed.insert(BodyId(1), StarLightProfile::astraea());
        assert_eq!(reversed.profile_for(BodyId(1), 6.0e6), a);
        assert_eq!(reversed.profile_for(BodyId(2), 3.2e6), v);
        // Unprofiled star: radius-squared fallback, no id-parity coupling.
        let small = profiles.profile_for(BodyId(3), 3.0e6);
        let large = profiles.profile_for(BodyId(4), 6.0e6);
        assert!((small.luminous_intensity_cd - 7.5e21 * 0.25).abs() < 1.0);
        assert!((large.luminous_intensity_cd - 7.5e21).abs() < 1.0);
    }

    #[test]
    fn dominant_star_selects_shadow_caster() {
        // Symmetric distances: Astraea (5x intensity) dominates.
        let candidates = [(BodyId(1), 6.0e6, 83_333.0), (BodyId(2), 3.2e6, 16_667.0)];
        assert_eq!(select_dominant_star(&candidates), Some(BodyId(1)));
        // Near Vesper, far from Astraea: Vesper dominates.
        let near_vesper = [(BodyId(1), 6.0e6, 83.3), (BodyId(2), 3.2e6, 15_000.0)];
        assert_eq!(select_dominant_star(&near_vesper), Some(BodyId(2)));
        // Tie on illuminance: larger radius, then lower id.
        let tie = [(BodyId(2), 3.2e6, 100.0), (BodyId(1), 6.0e6, 100.0)];
        assert_eq!(select_dominant_star(&tie), Some(BodyId(1)));
        let tie_id = [(BodyId(2), 6.0e6, 100.0), (BodyId(1), 6.0e6, 100.0)];
        assert_eq!(select_dominant_star(&tie_id), Some(BodyId(1)));
        assert_eq!(select_dominant_star(&[]), None);
    }

    #[test]
    fn light_direction_f64_precision() {
        // Stars at ~1e9 m, sample 100 m from origin: f64 reference
        // direction, normalised before the f32 cast.
        let sample = DVec3::new(100.0, 0.0, 0.0);
        let star = DVec3::new(1.0e9, 0.0, 0.0);
        let dir = star_light_direction(sample, star).expect("direction");
        assert!(dir.dot(Vec3::NEG_X) > 0.999_999, "dir {dir:?}");
        let d = sample - star;
        let expected = Vec3::new(d.x as f32 / d.length() as f32, 0.0, 0.0);
        assert!(
            (dir - expected).length() < 1e-6,
            "dir {dir:?} expected {expected:?}"
        );
        // Zero / non-finite: None (caller keeps previous orientation).
        assert_eq!(star_light_direction(star, star), None);
        assert_eq!(
            star_light_direction(DVec3::new(f64::NAN, 0.0, 0.0), star),
            None
        );
    }

    #[test]
    fn exposure_calibration_catches_overexposure() {
        assert_eq!(default_exposure().ev100, 15.0);
        assert_eq!(default_exposure().ev100, Exposure::SUNLIGHT.ev100);
        // 0.6-albedo lambertian surface at 100,000 lux, exposed at EV15.
        let radiance = (0.6 / std::f32::consts::PI * 100_000.0) * Exposure::SUNLIGHT.exposure();
        assert!(
            (0.25..=0.7).contains(&radiance),
            "exposed radiance {radiance} must be mid-tone, not clipped"
        );
        // The old EV≈6.97 physical-camera default would give ~124.
        let old_ev = Exposure {
            ev100: 125.0f32.log2(),
        };
        let old_radiance = (0.6 / std::f32::consts::PI * 100_000.0) * old_ev.exposure();
        assert!(
            old_radiance > 100.0,
            "old exposure must fail the calibration"
        );
    }

    #[test]
    fn preset_table_and_webgl2_cap() {
        let native = LightingPlatformCaps { webgl2: false };
        let webgl = LightingPlatformCaps { webgl2: true };
        let low = resolve_preset(LightingQuality::Low, native);
        assert_eq!(low.shadow_caster_count, 0);
        assert_eq!(low.bloom_max_mip_dimension, 256);
        let medium = resolve_preset(LightingQuality::Medium, native);
        assert_eq!(medium.shadow_caster_count, 1);
        assert_eq!(medium.shadow_map_size, 1024);
        assert_eq!(medium.dominant_cascades, 2);
        assert_eq!(medium.dominant_max_distance, 2.0e6);
        let high = resolve_preset(LightingQuality::High, native);
        assert_eq!(high.shadow_caster_count, 2);
        assert_eq!(high.shadow_map_size, 2048);
        assert_eq!(high.dominant_cascades, 4);
        assert_eq!(high.secondary_cascades, 1);
        assert_eq!(high.msaa, Msaa::Sample4);
        // WebGL2: High maps to Medium, one cascade.
        let capped = resolve_preset(LightingQuality::High, webgl);
        assert_eq!(capped.quality, LightingQuality::Medium);
        assert_eq!(capped.shadow_caster_count, 1);
        assert_eq!(capped.shadow_map_size, 1024);
        assert_eq!(capped.dominant_cascades, 1);
        let medium_webgl = resolve_preset(LightingQuality::Medium, webgl);
        assert_eq!(medium_webgl.dominant_cascades, 1);
        // Cascade bounds match the spec §3.2 shapes.
        assert_eq!(cascade_config_for(medium, true).bounds, vec![1.0e4, 2.0e6]);
        assert_eq!(cascade_config_for(high, true).bounds.len(), 4);
        assert_eq!(cascade_config_for(high, false).bounds, vec![2.0e6]);
        // Bloom threshold is 1.5 on every preset.
        for quality in [
            LightingQuality::Low,
            LightingQuality::Medium,
            LightingQuality::High,
        ] {
            assert_eq!(
                bloom_for(resolve_preset(quality, native))
                    .prefilter
                    .threshold,
                1.5
            );
        }
    }

    #[test]
    fn ambient_is_ev15_visible() {
        let settings = StarLightSettings::default();
        assert_eq!(settings.ambient_brightness, 250.0);
        assert_eq!(settings.ambient_color, Color::srgb(0.55, 0.65, 0.85));
        // 0.6 albedo at EV15: visible night-side fill, far below clipping.
        let ambient = 0.6 * settings.ambient_brightness * Exposure::SUNLIGHT.exposure();
        assert!((0.002..=0.008).contains(&ambient), "ambient {ambient}");
    }

    fn star_body(id: u64, pos: DVec3) -> Body {
        let mut b = Body::new(BodyId(id), "star", Kind::Star, 1.0e29, 7.0e6);
        b.position = pos;
        b
    }

    #[test]
    fn headless_star_lights_aim_at_camera() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(LightingPlugin);
        let mut world = PhysicsWorld::new();
        world.add(star_body(1, DVec3::new(1.0e8, 0.0, 0.0)));
        world.add(star_body(2, DVec3::new(-1.0e8, 0.0, 0.0)));
        // A planet must not get a light.
        world.add(Body::new(BodyId(3), "planet", Kind::Planet, 1.0e24, 1.0e5));
        app.insert_resource(PhysicsState::new(world));
        app.world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(0.0, 0.0, 0.0)));
        app.update();
        app.update(); // spawn lands after first pass

        let mut lights = Vec::new();
        for (star, transform) in app
            .world_mut()
            .query::<(&StarLight, &Transform)>()
            .iter(app.world())
        {
            lights.push((star.body_id, transform.forward()));
        }
        assert_eq!(lights.len(), 2, "one directional light per star");
        let by_id = |id: u64| {
            lights
                .iter()
                .find(|(bid, _)| bid.0 == id)
                .map(|(_, f)| *f)
                .expect("light present")
        };
        let f1: Vec3 = by_id(1).into();
        let f2: Vec3 = by_id(2).into();
        assert!(f1.dot(Vec3::NEG_X) > 0.999, "star 1 forward {f1:?}");
        assert!(f2.dot(Vec3::X) > 0.999, "star 2 forward {f2:?}");
    }

    #[test]
    fn headless_medium_has_one_shadow_caster() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(LightingPlugin);
        let mut world = PhysicsWorld::new();
        world.add(star_body(1, DVec3::new(1.0e8, 0.0, 0.0)));
        world.add(star_body(2, DVec3::new(-1.0e8, 0.0, 0.0)));
        // Astraea-like profile for id 1, Vesper-like for id 2.
        let mut profiles = StarLightProfiles::default();
        profiles.insert(BodyId(1), StarLightProfile::astraea());
        profiles.insert(BodyId(2), StarLightProfile::vesper());
        app.insert_resource(profiles);
        app.insert_resource(PhysicsState::new(world));
        app.world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(0.0, 0.0, 0.0)));
        app.update();
        app.update();
        let mut casters = 0;
        for light in app
            .world_mut()
            .query::<&DirectionalLight>()
            .iter(app.world())
        {
            if light.shadow_maps_enabled {
                casters += 1;
            }
        }
        assert_eq!(casters, 1, "Medium: exactly the dominant star casts");
        assert_eq!(
            app.world().resource::<DirectionalLightShadowMap>().size,
            1024
        );
    }

    #[test]
    fn headless_camera_post_defaults_applied() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(LightingPlugin);
        let camera = app
            .world_mut()
            .spawn((Camera3d::default(), Transform::default()))
            .id();
        app.update();
        let world = app.world();
        assert!(world.get::<Bloom>(camera).is_some());
        assert!(world.get::<Tonemapping>(camera).is_some());
        assert!(world.get::<Exposure>(camera).is_some());
        assert!(world.get::<Hdr>(camera).is_some());
        assert_eq!(
            world.get::<Tonemapping>(camera).unwrap(),
            &Tonemapping::AcesFitted
        );
        assert_eq!(world.get::<Exposure>(camera).unwrap().ev100, 15.0);
        assert_eq!(world.get::<Bloom>(camera).unwrap().prefilter.threshold, 1.5);
        let ambient = world.resource::<GlobalAmbientLight>();
        assert_eq!(ambient.brightness, 250.0);
        assert_eq!(
            ambient.brightness,
            StarLightSettings::default().ambient_brightness
        );
    }

    #[test]
    fn bevy_default_detection_boundaries() {
        // Bevy default Exposure::BLENDER is ev100 9.7; the correction
        // window is inclusive 9.0..=10.5.
        assert!(is_bevy_default_exposure(9.0));
        assert!(is_bevy_default_exposure(9.7));
        assert!(is_bevy_default_exposure(10.5));
        assert!(!is_bevy_default_exposure(8.999));
        assert!(!is_bevy_default_exposure(10.501));
        assert!(!is_bevy_default_exposure(15.0));
        assert!(!is_bevy_default_exposure(f32::NAN));
        assert!(is_bevy_default_tonemapping(&Tonemapping::TonyMcMapface));
        assert!(!is_bevy_default_tonemapping(&Tonemapping::AcesFitted));
        assert!(!is_bevy_default_tonemapping(&Tonemapping::Reinhard));
    }

    #[test]
    fn headless_camera_post_settings_corrects_bevy_defaults() {
        // Reproduces DefaultPlugins: Camera3d already carries Bevy's
        // #[require]/register_required_components defaults
        // (Exposure::BLENDER 9.7, TonyMcMapface, Msaa::Sample4) before
        // ensure_camera_post_settings runs. MinimalPlugins does not
        // register those, so the defaults are pre-inserted explicitly
        // here — the previous fill-if-missing test passed falsely
        // because the components were absent, not because they were
        // corrected (verification #3, §6).
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(LightingPlugin);
        let default_camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Transform::default(),
                Exposure::BLENDER, // ev100 9.7
                Tonemapping::TonyMcMapface,
                Msaa::Sample4,
            ))
            .id();
        // Customised camera: must be left alone.
        let custom_camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Transform::default(),
                Exposure { ev100: 12.0 },
                Tonemapping::Reinhard,
                Msaa::Sample2,
            ))
            .id();
        // Just outside the default window: also custom.
        let edge_camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Transform::default(),
                Exposure { ev100: 10.6 },
                Tonemapping::AcesFitted,
            ))
            .id();
        app.update();
        {
            let world = app.world();
            // Bevy defaults corrected to spec (Medium: Msaa::Off).
            assert_eq!(world.get::<Exposure>(default_camera).unwrap().ev100, 15.0);
            assert_eq!(
                world.get::<Tonemapping>(default_camera).unwrap(),
                &Tonemapping::AcesFitted
            );
            assert_eq!(world.get::<Msaa>(default_camera).unwrap(), &Msaa::Off);
            assert!(world.get::<Hdr>(default_camera).is_some());
            assert_eq!(
                world
                    .get::<Bloom>(default_camera)
                    .unwrap()
                    .prefilter
                    .threshold,
                1.5
            );
            // Custom values untouched.
            assert_eq!(world.get::<Exposure>(custom_camera).unwrap().ev100, 12.0);
            assert_eq!(
                world.get::<Tonemapping>(custom_camera).unwrap(),
                &Tonemapping::Reinhard
            );
            assert_eq!(world.get::<Msaa>(custom_camera).unwrap(), &Msaa::Sample2);
            assert_eq!(world.get::<Exposure>(edge_camera).unwrap().ev100, 10.6);
        }
        // Idempotent: a second update must not drift or panic.
        app.update();
        assert_eq!(
            app.world().get::<Exposure>(default_camera).unwrap().ev100,
            15.0
        );
    }
}
