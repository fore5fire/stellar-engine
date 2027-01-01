//! Multi-star directional lighting and camera post-processing.
//!
//! # Lighting model
//!
//! Every [`Kind::Star`] body in [`PhysicsState`] gets one
//! [`DirectionalLight`] ([`sync_star_lights`], Update). A directional
//! light in Bevy shines along the negative Z axis of its `Transform`, so
//! each frame the light's rotation is set with
//! [`Transform::looking_to`] pointing from the star's local position
//! toward the primary camera's local position. The light entity itself
//! stays at the local origin — only its orientation carries the
//! star -> camera direction, exactly as for a real distant source.
//!
//! Illuminance and colour are data-driven from the star body, not
//! hard-coded positions: [`illuminance_for_star`] scales a configurable
//! base by the star's radius squared (a bigger star presents more flux
//! at the same distance), clamped to a sane range, and
//! [`star_light_color`] picks a deterministic hot/cool tint from the
//! body's id. Distance falloff is *not* applied: a directional light has
//! no distance attenuation, and faking 1/d^2 over system scales would
//! crush distant-star light to zero in f32. Games that need falloff
//! should use point lights for close encounters instead.
//!
//! Shadows are disabled for all star lights: with several stars,
//! shadow-casting directional lights multiply cost for little benefit in
//! an open-space scene (documented approximation, not an oversight).
//!
//! A very low [`GlobalAmbientLight`] is inserted so night sides are
//! visible but stars remain the dominant light source.
//!
//! # Camera post settings
//!
//! [`ensure_camera_post_settings`] (Update) applies the engine's
//! default look to every `Camera3d` that lacks the components:
//! `Bloom::NATURAL`, `Tonemapping::AcesFitted` (ACES-style; chosen over
//! the LUT-based `TonyMcMapface` default so it works without the
//! `tonemapping_luts` feature), and an `Exposure` derived from
//! [`StarLightSettings::camera`] via
//! `Exposure::from_physical_camera` (the pattern from Bevy 0.20's
//! `lighting.rs` example). HDR emissive star discs are produced by
//! [`super::body_render`]'s star materials, which bloom picks up.
//! Cameras that already carry any of these components are left alone, so
//! a game can override the look per camera.

use bevy::camera::{Exposure, PhysicalCameraParameters};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::prelude::*;
use bevy::post_process::bloom::Bloom;

use crate::physics::{BodyId, Kind};
use crate::render::body_render::PhysicsState;
use crate::render::frame_origin::FrameOrigin;

/// Tunables for star lighting and camera exposure. Inserted by
/// [`LightingPlugin`] if absent; games may replace it before first
/// update.
#[derive(Resource, Clone, Copy)]
pub struct StarLightSettings {
    /// Illuminance (lux) for a star of radius [`Self::reference_radius`].
    pub base_illuminance: f32,
    /// Radius (m) a star is compared against for the radius-squared
    /// scaling in [`illuminance_for_star`]. Pocket-system stars are
    /// ~7e6 m, so that is a sensible default.
    pub reference_radius: f64,
    /// Physical camera parameters used for the default `Exposure`.
    pub camera: PhysicalCameraParameters,
    /// Global ambient brightness in cd/m^2. Deliberately very low.
    pub ambient_brightness: f32,
}

impl Default for StarLightSettings {
    fn default() -> Self {
        Self {
            base_illuminance: 100_000.0,
            reference_radius: 7.0e6,
            camera: PhysicalCameraParameters {
                aperture_f_stops: 1.0,
                shutter_speed_s: 1.0 / 125.0,
                sensitivity_iso: 100.0,
                sensor_height: 0.01866,
            },
            ambient_brightness: 1.0,
        }
    }
}

/// Illuminance for a star of the given radius under `settings`.
/// Scales with `(radius / reference_radius)^2`, clamped to
/// `[0.25, 4.0] x base` so a dwarf star never vanishes and a giant
/// never blows out every surface.
pub fn illuminance_for_star(settings: &StarLightSettings, radius_m: f64) -> f32 {
    let ratio = if settings.reference_radius > 0.0 {
        radius_m / settings.reference_radius
    } else {
        1.0
    };
    let factor = ratio.powi(2).clamp(0.25, 4.0) as f32;
    settings.base_illuminance * factor
}

/// Deterministic hot/cool colour for a star, from its stable id.
pub fn star_light_color(id: BodyId) -> Color {
    if id.0 % 2 == 0 {
        Color::srgb(0.85, 0.9, 1.0) // blue-white
    } else {
        Color::srgb(1.0, 0.85, 0.6) // warm amber
    }
}

/// Component marking a `DirectionalLight` entity as driven by a star body.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarLight {
    pub body_id: BodyId,
}

/// Sets the very low global ambient light from settings. Runs on Update
/// but only writes when the value differs, keeping it idempotent.
pub fn apply_ambient_light(
    settings: Res<StarLightSettings>,
    mut ambient: Option<ResMut<GlobalAmbientLight>>,
) {
    let Some(ambient) = ambient.as_deref_mut() else {
        // Inserted lazily: first frame after plugin build.
        return;
    };
    if (ambient.brightness - settings.ambient_brightness).abs() > f32::EPSILON {
        ambient.brightness = settings.ambient_brightness;
    }
    ambient.color = Color::srgb(0.6, 0.65, 0.75);
}

/// Reconciles `DirectionalLight` entities with star bodies and aims them.
///
/// Spawns one [`StarLight`] per `Kind::Star` body, despawns lights for
/// stars that left the world, and re-aims each light from its star's
/// local position toward the primary camera (or the frame origin when
/// no camera exists). A star exactly at the camera keeps its previous
/// orientation.
pub fn sync_star_lights(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    settings: Res<StarLightSettings>,
    origin: Res<FrameOrigin>,
    camera: Query<&Transform, (With<Camera3d>, Without<StarLight>)>,
    mut lights: Query<(Entity, &StarLight, &mut Transform, &mut DirectionalLight)>,
) {
    let Some(state) = state else { return };
    let stars: Vec<_> = state
        .world
        .bodies
        .iter()
        .filter(|b| b.kind == Kind::Star)
        .collect();
    let existing: std::collections::HashSet<BodyId> =
        lights.iter().map(|(_, l, _, _)| l.body_id).collect();
    for star in &stars {
        if existing.contains(&star.id) {
            continue;
        }
        commands.spawn((
            StarLight { body_id: star.id },
            DirectionalLight {
                color: star_light_color(star.id),
                illuminance: illuminance_for_star(&settings, star.radius),
                shadow_maps_enabled: false,
                contact_shadows_enabled: false,
                ..default()
            },
            Transform::default(),
        ));
    }
    let camera_pos = camera.iter().next().map(|t| t.translation).unwrap_or(Vec3::ZERO);
    for (entity, light, mut transform, mut directional) in &mut lights {
        let Some(star) = state.body(light.body_id) else {
            commands.entity(entity).despawn();
            continue;
        };
        directional.color = star_light_color(star.id);
        directional.illuminance = illuminance_for_star(&settings, star.radius);
        let from = origin.to_local(star.position);
        let dir = camera_pos - from;
        if dir.length_squared() > f32::EPSILON {
            // looking_to aims the -Z forward axis along `dir`, which is
            // the direction a DirectionalLight shines in.
            transform.look_to(dir, Vec3::Y);
        }
    }
    // Stale lights (star removed) are despawned by the state.body()
    // check above; newly spawned lights are aimed next frame.
}

/// Applies the engine default post look to cameras that lack it:
/// `Bloom::NATURAL`, ACES tonemapping, and physical-camera `Exposure`.
/// Existing components are never overwritten.
pub fn ensure_camera_post_settings(
    mut commands: Commands,
    settings: Res<StarLightSettings>,
    cameras: Query<
        (Entity, Option<&Bloom>, Option<&Tonemapping>, Option<&Exposure>),
        With<Camera3d>,
    >,
) {
    for (entity, bloom, tonemapping, exposure) in &cameras {
        if bloom.is_none() {
            commands.entity(entity).insert(Bloom::NATURAL);
        }
        if tonemapping.is_none() {
            commands.entity(entity).insert(Tonemapping::AcesFitted);
        }
        if exposure.is_none() {
            commands
                .entity(entity)
                .insert(Exposure::from_physical_camera(settings.camera));
        }
    }
}

/// Plugin: star-driven directional lights, low ambient, and default
/// camera post settings.
///
/// Requires [`PhysicsState`] to be present for lights to spawn (systems
/// no-op without it) and a [`FrameOrigin`] resource (inserted here if
/// absent). The ambient resource is initialised by this plugin; if the
/// game inserts its own `GlobalAmbientLight` before first update, the
/// plugin's default is replaced rather than duplicated.
pub struct LightingPlugin;

impl Plugin for LightingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StarLightSettings>()
            .init_resource::<FrameOrigin>()
            .init_resource::<GlobalAmbientLight>()
            .add_systems(
                Update,
                (apply_ambient_light, sync_star_lights, ensure_camera_post_settings),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::Vec3d as DVec3;
    use crate::physics::{Body, Kind, PhysicsWorld};

    #[test]
    fn illuminance_scales_with_radius_squared_and_clamps() {
        let settings = StarLightSettings::default();
        let at_ref = illuminance_for_star(&settings, settings.reference_radius);
        assert!((at_ref - settings.base_illuminance).abs() < 1e-3);
        let double = illuminance_for_star(&settings, settings.reference_radius * 2.0);
        assert!((double - settings.base_illuminance * 4.0).abs() < 1e-3);
        // Clamped both ends.
        assert_eq!(
            illuminance_for_star(&settings, settings.reference_radius * 10.0),
            settings.base_illuminance * 4.0
        );
        assert_eq!(
            illuminance_for_star(&settings, 1.0),
            settings.base_illuminance * 0.25
        );
    }

    #[test]
    fn star_colors_are_deterministic() {
        assert_eq!(star_light_color(BodyId(2)), star_light_color(BodyId(2)));
        assert_ne!(star_light_color(BodyId(2)), star_light_color(BodyId(3)));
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
        app.world_mut().spawn((
            Camera3d::default(),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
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
        // Star at +1e8 shining toward camera at origin: forward == -X.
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
        assert!(world.get::<Tonemapping>(camera).unwrap() == &Tonemapping::AcesFitted);
        let ambient = world.resource::<GlobalAmbientLight>();
        assert_eq!(ambient.brightness, StarLightSettings::default().ambient_brightness);
    }
}
