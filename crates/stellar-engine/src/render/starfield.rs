//! Distant star field: a large inverted sphere with a procedural
//! equirectangular star texture.
//!
//! # Approach
//!
//! The field is one UV-mapped sphere rendered from the inside
//! (`cull_mode: Front`, so only interior faces are drawn) with an
//! `unlit`, fog-disabled [`StandardMaterial`]. The texture is generated
//! procedurally at startup — black sky with a few thousand deterministic
//! stars drawn as a 1-px core (the brightest get a 2x2 px soft-falloff
//! block), with magnitude variation in brightness *and* footprint plus a
//! blue/white/warm tint — so no asset files are needed and the field is
//! reproducible from a seed (see [`generate_starfield_texture`]). On a
//! large sphere a single texel is a few screen pixels, so 3x3/5x5 px
//! discs read as fuzzy blobs; 1-px cores with a 2x2 maximum footprint
//! render as small crisp dots whose glow is left to bloom.
//!
//! The sphere is **not** parented to the world. [`follow_camera`] copies
//! the primary camera's translation onto the starfield entity every frame
//! (rotation is left at identity), so the stars appear fixed at infinity
//! regardless of how far the camera travels in barycentric space. This
//! also means the starfield never needs frame-origin conversion: it lives
//! in local space, centred on the camera.
//!
//! # Limitations
//!
//! * The sphere has a fixed local radius ([`STARFIELD_RADIUS`]). It must
//!   be smaller than the camera's far plane; if a game sets a shorter
//!   far plane the field will be clipped. Conversely, very large far
//!   planes are fine.
//! * Because the texture is fixed to the sphere and the sphere does not
//!   rotate with the camera, stars are directionally correct but have no
//!   parallax — which is the intent for objects at effectively infinite
//!   distance. Real nearby comets/asteroids are separate entities.
//! * Fog is disabled via the material's `fog_enabled: false` flag (the
//!   0.20 per-material switch), not by removing the camera's
//!   `DistanceFog`; fog still applies to bodies. Note that in Bevy 0.20
//!   fog is camera-based (`DistanceFog` on the camera), so a material
//!   that opted out is the only way to keep the sky crisp.
//! * Stars are a 2D texture on a sphere, not 3D points: no per-star
//!   twinkle. The sphere is rotated 90 degrees about X at spawn so the
//!   equirectangular UV poles (which Bevy's UV sphere puts on ±Z) lie
//!   on ±Y instead of ±Z: the camera never stares at a pole, so discs
//!   do not pinch into radial needles. Poles are still pinched by the
//!   mapping itself, but they sit at the zenith/nadir, out of the
//!   ecliptic view. Magnitude-dependent size is baked into the texture
//!   (1-px core, 2x2 px maximum); a shader/instanced-point field is a
//!   possible upgrade if needed.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, Face, TextureDimension, TextureFormat};

/// Local-space radius of the starfield sphere, in metres. Keep this
/// below every camera's far plane used by the game (the demo's is
/// 1e11 m, so 1e8 m leaves three orders of magnitude of headroom).
/// A small sphere (900 m) stretched a 1024x512 texture over a tiny
/// solid angle of screen space and made stars read as radial streaks;
/// at 1e8 m the texture is spread over the whole sky at angular
/// resolution the disc stars were drawn for.
pub const STARFIELD_RADIUS: f32 = 1.0e8;

/// Default texture size in pixels (equirectangular).
pub const DEFAULT_TEXTURE_WIDTH: u32 = 2048;
pub const DEFAULT_TEXTURE_HEIGHT: u32 = 1024;

/// Number of stars drawn into the default texture.
pub const DEFAULT_STAR_COUNT: usize = 8_000;

/// Marker for the starfield entity.
#[derive(Component, Debug)]
pub struct Starfield;

/// Configuration for the generated starfield texture.
#[derive(Resource, Clone, Copy, Debug)]
pub struct StarfieldSettings {
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub star_count: usize,
}

impl Default for StarfieldSettings {
    fn default() -> Self {
        Self {
            seed: 0x0005_17A1_15E5,
            width: DEFAULT_TEXTURE_WIDTH,
            height: DEFAULT_TEXTURE_HEIGHT,
            star_count: DEFAULT_STAR_COUNT,
        }
    }
}

/// Small deterministic PRNG (splitmix64) so the star field is stable
/// across runs and platforms without pulling in a rand dependency.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0, 1)`.
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}

/// Generates the equirectangular starfield texture data (RGBA8).
///
/// Pure and deterministic in `(width, height, star_count, seed)`: the
/// same inputs always produce the same bytes, which the tests rely on.
/// The background is black; each star is a 1-px core (a few bright,
/// most faint) and the brightest stars additionally fill a 2x2 px block
/// with soft falloff from the core, with a tint drawn from blue-white /
/// white / warm. Footprint (1 px vs 2x2 px) plus peak intensity is the
/// magnitude variation in size that a uniform single pixel cannot
/// express, without the oversized 3x3/5x5 px blobs that filled the
/// frame at 2048x1024.
pub fn generate_starfield_data(width: u32, height: u32, star_count: usize, seed: u64) -> Vec<u8> {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    if width == 0 || height == 0 {
        return data;
    }
    let mut rng = SplitMix64(seed);
    for _ in 0..star_count {
        let x = (rng.next_f32() * width as f32) as usize % width as usize;
        let y = (rng.next_f32() * height as f32) as usize % height as usize;
        // Sharp brightness distribution: most stars faint, a few bright.
        let brightness = rng.next_f32().powf(3.0);
        let intensity = 60.0 + 195.0 * brightness;
        let (r, g, b) = match rng.next_f32() {
            v if v < 0.3 => (0.75, 0.85, 1.0), // blue-white
            v if v < 0.7 => (1.0, 1.0, 1.0),   // white
            _ => (1.0, 0.9, 0.7),              // warm
        };
        // 1-px core for every star; the brightest additionally fill the
        // neighbouring 2x2 px block with soft falloff (core brightest,
        // diagonal faintest). Brightness (from the magnitude
        // distribution) therefore drives both peak intensity and
        // apparent size, with a 2x2 px footprint at most.
        let bright = brightness > 0.75;
        let offsets: &[(i32, i32, f32)] = if bright {
            &[(0, 0, 1.0), (1, 0, 0.45), (0, 1, 0.45), (1, 1, 0.25)]
        } else {
            &[(0, 0, 1.0)]
        };
        for &(dx, dy, falloff) in offsets {
            let px = ((x as i32 + dx).rem_euclid(width as i32)) as usize;
            let py = ((y as i32 + dy).rem_euclid(height as i32)) as usize;
            let i = (py * width as usize + px) * 4;
            data[i] = blend(data[i], (r * intensity * falloff).round() as u8);
            data[i + 1] = blend(data[i + 1], (g * intensity * falloff).round() as u8);
            data[i + 2] = blend(data[i + 2], (b * intensity * falloff).round() as u8);
            data[i + 3] = 255;
        }
    }
    // Alpha is unused (opaque material) but keep it defined.
    for px in data.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    data
}

fn blend(existing: u8, incoming: u8) -> u8 {
    existing.max(incoming)
}

/// Builds the starfield [`Image`] asset from [`generate_starfield_data`].
pub fn generate_starfield_texture(width: u32, height: u32, star_count: usize, seed: u64) -> Image {
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        generate_starfield_data(width, height, star_count, seed),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    )
}

fn spawn_starfield(
    mut commands: Commands,
    settings: Res<StarfieldSettings>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // UV sphere (not icosphere) so the equirectangular texture maps
    // without distortion seams beyond the pole pinch documented above.
    // 128x64 segments keep the mesh faceting invisible at 1e8 m radius.
    let mesh = meshes.add(Sphere::new(1.0).mesh().uv(128, 64));
    let material = StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(images.add(generate_starfield_texture(
            settings.width,
            settings.height,
            settings.star_count,
            settings.seed,
        ))),
        unlit: true,
        fog_enabled: false,
        // Viewed from inside: cull the outward-facing front faces so
        // the interior is what renders.
        cull_mode: Some(Face::Front),
        ..default()
    };
    commands.spawn((
        Starfield,
        Mesh3d(mesh),
        MeshMaterial3d(materials.add(material)),
        // Rotate 90 degrees about X so the UV sphere's poles (on ±Z in
        // Bevy's `Sphere::mesh().uv`) lie on ±Y instead. The ecliptic
        // view along ±Z then never looks down a pole, where the
        // equirectangular mapping would pinch discs into radial needles.
        Transform {
            rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(STARFIELD_RADIUS),
            ..default()
        },
        bevy::light::NotShadowCaster,
        bevy::light::NotShadowReceiver,
    ));
}

/// Copies the primary camera's translation onto the starfield.
///
/// Rotation is deliberately *not* copied (it stays at the ±Y-pole
/// X-rotation set at spawn): the texture stays fixed in local space,
/// so stars do not move with the camera's view direction and appear
/// infinitely distant. If no camera exists, the field stays put.
pub fn follow_camera(
    camera: Query<&Transform, (With<Camera3d>, Without<Starfield>)>,
    mut field: Query<&mut Transform, With<Starfield>>,
) {
    let Ok(camera) = camera.single() else { return };
    for mut transform in &mut field {
        transform.translation = camera.translation;
    }
}

/// Plugin: spawns one camera-following starfield sphere.
///
/// Requires `Assets<Image>`, `Assets<Mesh>` and `Assets<StandardMaterial>`
/// (from `DefaultPlugins`, or the `AssetPlugin` added here if missing).
pub struct StarfieldPlugin;

impl Plugin for StarfieldPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy::asset::AssetPlugin>() {
            app.add_plugins(bevy::asset::AssetPlugin::default());
        }
        // Guarded: `init_asset` *replaces* any existing `Assets<T>`
        // resource (fresh allocator/storage), which orphans indices the
        // AssetServer already reserved and panics on the next insert.
        // DefaultPlugins already inits these; this covers MinimalPlugins.
        if !app.world().contains_resource::<Assets<Image>>() {
            app.init_asset::<Image>();
        }
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        if !app.world().contains_resource::<Assets<StandardMaterial>>() {
            app.init_asset::<StandardMaterial>();
        }
        app.init_resource::<StarfieldSettings>()
            .add_systems(Startup, spawn_starfield)
            .add_systems(Update, follow_camera);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_is_deterministic() {
        let a = generate_starfield_data(256, 128, 200, 42);
        let b = generate_starfield_data(256, 128, 200, 42);
        let c = generate_starfield_data(256, 128, 200, 43);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 256 * 128 * 4);
    }

    #[test]
    fn texture_has_stars_on_black_background() {
        let data = generate_starfield_data(256, 128, 500, 7);
        let lit = data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 0 || p[1] > 0 || p[2] > 0)
            .count();
        assert!(lit > 100, "expected many lit pixels, got {lit}");
        // Most pixels remain black background.
        assert!(lit < 256 * 128 / 2);
    }

    #[test]
    fn stars_are_small_cores_at_most_2x2() {
        // Every star draws a 1-px core and the brightest a 2x2 px block,
        // so lit pixels are at least the star count (minus overlaps on
        // a small texture) and at most 4 per star.
        let data = generate_starfield_data(1024, 512, 200, 7);
        let lit = data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 0 || p[1] > 0 || p[2] > 0)
            .count();
        assert!(lit >= 150, "every star must draw a core: lit={lit}");
        assert!(
            lit <= 200 * 4,
            "footprint must be at most 2x2 px: lit={lit}"
        );
    }

    #[test]
    fn image_dimensions_match() {
        let image = generate_starfield_texture(64, 32, 10, 1);
        assert_eq!(image.width(), 64);
        assert_eq!(image.height(), 32);
    }

    #[test]
    fn follow_camera_moves_field() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(StarfieldPlugin);
        app.update(); // Startup: spawn field
        let field = app
            .world_mut()
            .query_filtered::<Entity, With<Starfield>>()
            .iter(app.world())
            .next()
            .expect("starfield spawned");
        // Spawn a camera away from the origin.
        let camera = app
            .world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(10.0, -5.0, 3.0)))
            .id();
        app.update();
        let pos = app.world().get::<Transform>(field).unwrap().translation;
        assert_eq!(pos, Vec3::new(10.0, -5.0, 3.0));
        // Rotation (90 degrees about X: UV poles on ±Y) and scale
        // untouched by follow_camera.
        let transform = app.world().get::<Transform>(field).unwrap();
        assert_eq!(
            transform.rotation,
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)
        );
        assert_eq!(transform.scale, Vec3::splat(STARFIELD_RADIUS));
        app.world_mut().despawn(camera);
    }
}
