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
//! block), with magnitude variation in brightness *and* footprint, a
//! Milky Way density enhancement along a seed-derived great circle, and
//! colours from a stellar temperature (spectral-class) ladder rather
//! than random tints — so no asset files are needed and the field is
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

/// Brightest apparent magnitude drawn (lower = brighter).
pub const MAG_MIN: f32 = 0.0;
/// Faintest apparent magnitude drawn.
pub const MAG_MAX: f32 = 6.0;
/// Slope of the star-count power law, `dN/dm ∝ 10^(SLOPE * m)`: the
/// classic ~0.4-0.6 counts slope, so faint stars vastly outnumber
/// bright ones. Sampling inverts the cumulative of this law rather
/// than drawing brightness uniformly.
const MAG_COUNT_SLOPE: f32 = 0.4;
/// Magnitudes at or below this get the 2x2 px falloff footprint;
/// fainter stars are 1-px cores only.
const BRIGHT_MAGNITUDE_CUTOFF: f32 = 2.0;
/// Fraction of stars placed on/near the Milky Way great circle
/// (the rest are uniform over the sphere).
pub const MILKY_WAY_FRACTION: f32 = 0.45;
/// Half-width of the Milky Way band, in radians.
const MILKY_WAY_WIDTH: f32 = 0.18;
/// Brightening (in magnitudes) applied to band stars: the band is
/// intrinsically brighter than the background field.
const BAND_BRIGHTENING: f32 = 0.5;
/// Fraction of band stars lying behind a dust lane.
const DUST_FRACTION: f32 = 0.25;
/// Dimming (in magnitudes) applied to dust-lane stars (plus reddening).
const DUST_DIMMING: f32 = 1.2;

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

/// Stellar spectral class with a representative effective temperature
/// and RGB tint, ordered hot (O) to cool (M). Brighter (lower-
/// magnitude) stars draw hotter classes, fainter stars cooler ones —
/// the main-sequence trend — so temperature falls monotonically as
/// magnitude rises.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectralClass {
    pub label: &'static str,
    pub temperature_k: f32,
    pub rgb: (f32, f32, f32),
}

/// Spectral class for an apparent magnitude. Thresholds run from the
/// hottest O stars at the bright end to the cool M dwarfs (which
/// dominate any faint-star sample) at the faint end.
pub fn spectral_class_for_magnitude(magnitude: f32) -> SpectralClass {
    match magnitude {
        m if m < 0.8 => SpectralClass {
            label: "O",
            temperature_k: 40_000.0,
            rgb: (0.55, 0.68, 1.00),
        },
        m if m < 1.5 => SpectralClass {
            label: "B",
            temperature_k: 12_000.0,
            rgb: (0.70, 0.82, 1.00),
        },
        m if m < 2.3 => SpectralClass {
            label: "A",
            temperature_k: 9_500.0,
            rgb: (0.84, 0.90, 1.00),
        },
        m if m < 3.2 => SpectralClass {
            label: "F",
            temperature_k: 7_200.0,
            rgb: (0.96, 0.97, 1.00),
        },
        m if m < 4.2 => SpectralClass {
            label: "G",
            temperature_k: 5_800.0,
            rgb: (1.00, 0.93, 0.83),
        },
        m if m < 5.2 => SpectralClass {
            label: "K",
            temperature_k: 4_400.0,
            rgb: (1.00, 0.81, 0.62),
        },
        _ => SpectralClass {
            label: "M",
            temperature_k: 3_200.0,
            rgb: (1.00, 0.68, 0.47),
        },
    }
}

/// Inverse-CDF sample of the magnitude power law `dN/dm ∝ 10^(SLOPE*m)`
/// on `[MAG_MIN, MAG_MAX]`: `u` uniform in `[0, 1)` maps to a magnitude
/// with far more faint than bright draws.
pub fn magnitude_from_uniform(u: f32) -> f32 {
    let u = u.clamp(0.0, 0.999_999);
    let lo = 10f32.powf(MAG_COUNT_SLOPE * MAG_MIN);
    let hi = 10f32.powf(MAG_COUNT_SLOPE * MAG_MAX);
    (lo + u * (hi - lo)).log10() / MAG_COUNT_SLOPE
}

/// Peak pixel intensity (45-255) for a magnitude, from relative flux
/// `10^(-0.4 * m)`: the brightest stars saturate, the faint majority
/// cluster just above the floor with small but visible gradations.
pub fn intensity_for_magnitude(magnitude: f32) -> f32 {
    45.0 + 210.0 * 10f32.powf(-0.4 * (magnitude - MAG_MIN))
}

/// Unit normal of the Milky Way great circle for a seed. Derived from
/// a separate PRNG stream keyed off the seed alone, so the band's
/// orientation is deterministic and independent of star count/size.
pub fn milky_way_normal(seed: u64) -> Vec3 {
    let mut rng = SplitMix64(seed.wrapping_add(0x6A09_4797_B97C_97F4));
    loop {
        let v = Vec3::new(
            rng.next_f32() * 2.0 - 1.0,
            rng.next_f32() * 2.0 - 1.0,
            rng.next_f32() * 2.0 - 1.0,
        );
        if v.length_squared() > 1e-6 {
            return v.normalize();
        }
    }
}

/// Orthonormal basis `(u, v)` spanning the great circle whose normal
/// is `normal`.
fn great_circle_basis(normal: Vec3) -> (Vec3, Vec3) {
    let helper = if normal.y.abs() < 0.9 {
        Vec3::Y
    } else {
        Vec3::X
    };
    let u = helper.cross(normal).normalize();
    let v = normal.cross(u).normalize();
    (u, v)
}

/// Triangular variate in `[-1, 1]` (sum of two uniforms shifted):
/// peaked at 0, so band offsets concentrate near the great circle.
fn triangular_offset(rng: &mut SplitMix64) -> f32 {
    rng.next_f32() + rng.next_f32() - 1.0
}

/// Direction (unit vector) for an equirect pixel centre. Inverse of
/// [`pixel_from_direction`]; used by the band-density test.
#[cfg(test)]
fn direction_from_pixel(x: usize, y: usize, width: u32, height: u32) -> Vec3 {
    let phi = (x as f32 + 0.5) / width as f32 * std::f32::consts::TAU;
    let lat = (0.5 - (y as f32 + 0.5) / height as f32) * std::f32::consts::PI;
    Vec3::new(lat.cos() * phi.cos(), lat.sin(), lat.cos() * phi.sin())
}

/// Pixel containing a direction, under the same equirect mapping as
/// [`direction_from_pixel`].
fn pixel_from_direction(dir: Vec3, width: u32, height: u32) -> (usize, usize) {
    let lat = dir.y.clamp(-1.0, 1.0).asin();
    let mut phi = dir.z.atan2(dir.x);
    if phi < 0.0 {
        phi += std::f32::consts::TAU;
    }
    (
        (phi / std::f32::consts::TAU * width as f32) as usize % width as usize,
        ((0.5 - lat / std::f32::consts::PI) * height as f32) as usize % height as usize,
    )
}

/// Pixel for a Milky Way band star: a point on the great circle,
/// displaced perpendicular to it by a triangular offset of width
/// [`MILKY_WAY_WIDTH`] (and a smaller tangential offset).
fn band_pixel(rng: &mut SplitMix64, width: u32, height: u32, normal: Vec3) -> (usize, usize) {
    let (u, v) = great_circle_basis(normal);
    let t = rng.next_f32() * std::f32::consts::TAU;
    let base = u * t.cos() + v * t.sin();
    let tangent = normal.cross(base).normalize();
    let dir = (base
        + normal * (triangular_offset(rng) * MILKY_WAY_WIDTH)
        + tangent * (triangular_offset(rng) * MILKY_WAY_WIDTH * 0.7))
        .normalize();
    pixel_from_direction(dir, width, height)
}

/// Dust-lane reddening: red untouched, green and especially blue
/// extinguished, so dust-affected stars read warmer/redder.
fn apply_dust_reddening(rgb: (f32, f32, f32)) -> (f32, f32, f32) {
    (rgb.0, rgb.1 * 0.85, rgb.2 * 0.60)
}

/// Generates the equirectangular starfield texture data (RGBA8).
///
/// Pure and deterministic in `(width, height, star_count, seed)`: the
/// same inputs always produce the same bytes, which the tests rely on.
/// The background is black; each star is a 1-px core (a few bright,
/// most faint) and the brightest stars additionally fill a 2x2 px block
/// with soft falloff from the core. Magnitudes follow the star-count
/// power law [`magnitude_from_uniform`] (faint stars dominate), and
/// colours come from the temperature ladder
/// [`spectral_class_for_magnitude`], not random tints. A fraction
/// [`MILKY_WAY_FRACTION`] of stars lie in the Milky Way band along
/// [`milky_way_normal`] for the seed: brighter on average, with a
/// dust-lane subset dimmed and reddened. Footprint (1 px vs 2x2 px)
/// plus peak intensity is the magnitude variation in size that a
/// uniform single pixel cannot express, without the oversized
/// 3x3/5x5 px blobs that filled the frame at 2048x1024.
pub fn generate_starfield_data(width: u32, height: u32, star_count: usize, seed: u64) -> Vec<u8> {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    if width == 0 || height == 0 {
        return data;
    }
    let mut rng = SplitMix64(seed);
    let normal = milky_way_normal(seed);
    for _ in 0..star_count {
        let in_band = rng.next_f32() < MILKY_WAY_FRACTION;
        let (x, y) = if in_band {
            band_pixel(&mut rng, width, height, normal)
        } else {
            (
                (rng.next_f32() * width as f32) as usize % width as usize,
                (rng.next_f32() * height as f32) as usize % height as usize,
            )
        };
        let mut magnitude = magnitude_from_uniform(rng.next_f32());
        let mut dusty = false;
        if in_band {
            magnitude -= BAND_BRIGHTENING;
            if rng.next_f32() < DUST_FRACTION {
                magnitude += DUST_DIMMING;
                dusty = true;
            }
            magnitude = magnitude.clamp(MAG_MIN, MAG_MAX);
        }
        let class = spectral_class_for_magnitude(magnitude);
        let (r, g, b) = if dusty {
            apply_dust_reddening(class.rgb)
        } else {
            class.rgb
        };
        let intensity = intensity_for_magnitude(magnitude);
        // 1-px core for every star; the brightest additionally fill the
        // neighbouring 2x2 px block with soft falloff (core brightest,
        // diagonal faintest). Magnitude therefore drives both peak
        // intensity and apparent size, with a 2x2 px footprint at most.
        let bright = magnitude <= BRIGHT_MAGNITUDE_CUTOFF;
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
    fn magnitude_distribution_favours_dim_stars() {
        // Power law dN/dm ∝ 10^(0.4 m): faint draws must dominate.
        let n = 10_000;
        let mut faint = 0;
        let mut bright = 0;
        for i in 0..n {
            let m = magnitude_from_uniform((i as f32 + 0.5) / n as f32);
            assert!(
                (MAG_MIN..=MAG_MAX).contains(&m),
                "magnitude {m} out of range"
            );
            if m > 4.0 {
                faint += 1;
            }
            if m < 2.0 {
                bright += 1;
            }
        }
        assert!(faint > n / 2, "faint stars should dominate: {faint}/{n}");
        assert!(
            faint > 5 * bright,
            "faint {faint} should dwarf bright {bright}"
        );
    }

    #[test]
    fn spectral_class_temperature_monotonic_with_magnitude() {
        let mut prev_temp = f32::INFINITY;
        let mut prev_blue_ratio = f32::INFINITY;
        let mut first = None;
        let mut last = None;
        for i in 0..=60 {
            let class = spectral_class_for_magnitude(i as f32 * 0.1);
            assert!(
                class.temperature_k <= prev_temp,
                "temperature rose at mag {}: {}K after {prev_temp}K",
                i as f32 * 0.1,
                class.temperature_k
            );
            // Bluer (higher b/r) for hotter classes.
            let blue_ratio = class.rgb.2 / class.rgb.0;
            assert!(
                blue_ratio <= prev_blue_ratio + 1e-6,
                "blue ratio rose at mag {}: {blue_ratio} after {prev_blue_ratio}",
                i as f32 * 0.1
            );
            prev_temp = class.temperature_k;
            prev_blue_ratio = blue_ratio;
            first.get_or_insert(class);
            last = Some(class);
        }
        assert_eq!(first.unwrap().label, "O");
        assert_eq!(last.unwrap().label, "M");
    }

    #[test]
    fn dust_reddening_cools_colour() {
        let (r, g, b) = apply_dust_reddening((0.84, 0.90, 1.00));
        assert_eq!(r, 0.84);
        assert!(g < 0.90 && b < 1.00, "dust must extinguish blue/green");
        assert!(b / r < 1.00 / 0.84, "dust must lower the blue/red ratio");
    }

    #[test]
    fn milky_way_band_density_exceeds_perpendicular() {
        let (width, height) = (512u32, 256u32);
        let seed = 0xC0FF_EE00u64;
        let data = generate_starfield_data(width, height, 4_000, seed);
        let normal = milky_way_normal(seed);
        assert!((normal.length() - 1.0).abs() < 1e-6);
        // Band: within 0.35 rad of the great circle. Perpendicular:
        // within 0.35 rad of either band pole (±normal).
        let band_sin = 0.35f32.sin();
        let pole_cos = 0.35f32.cos();
        let (mut band_lit, mut band_total) = (0usize, 0usize);
        let (mut pole_lit, mut pole_total) = (0usize, 0usize);
        for y in 0..height {
            for x in 0..width {
                let dir = direction_from_pixel(x as usize, y as usize, width, height);
                let d = dir.dot(normal).abs();
                let lit = {
                    let i = (y as usize * width as usize + x as usize) * 4;
                    data[i] > 0 || data[i + 1] > 0 || data[i + 2] > 0
                };
                if d < band_sin {
                    band_total += 1;
                    band_lit += lit as usize;
                } else if d > pole_cos {
                    pole_total += 1;
                    pole_lit += lit as usize;
                }
            }
        }
        assert!(
            band_total > 1_000 && pole_total > 100,
            "regions too small: band={band_total} pole={pole_total}"
        );
        let band_density = band_lit as f32 / band_total as f32;
        let pole_density = pole_lit as f32 / pole_total as f32;
        assert!(
            band_density > 1.5 * pole_density,
            "band density {band_density} not > 1.5x perpendicular {pole_density} (lit {band_lit}/{band_total} vs {pole_lit}/{pole_total})"
        );
    }

    #[test]
    fn milky_way_normal_is_seed_deterministic() {
        assert_eq!(milky_way_normal(42), milky_way_normal(42));
        assert_ne!(milky_way_normal(42), milky_way_normal(43));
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
