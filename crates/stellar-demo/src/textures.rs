//! Procedural planet texture generation (pure CPU, seed-deterministic).
//!
//! Implements the bake pipeline of `docs/research/textures.md` §2:
//!
//! ```text
//! seed streams ──► 1. height field (warped fBm, 3-D direction)
//!                ──► 2. albedo (height + moisture → palette stops)
//!                ──► 3. normal map (central differences of height)
//! ```
//!
//! Albedo and normal map derive from the *same* height grid (single
//! authority, §2.4), so the surface the light sees is the surface the
//! palette classified. Sampling is by unit-sphere direction, never by
//! `(u, v)`, which makes the equirectangular texture seam-free at
//! `u = 0/1` by construction (§2.1) and gives the poles a natural pinch
//! instead of a duplicated row.
//!
//! No Bevy, no I/O, no GPU: the same bytes come out on native and wasm,
//! so this module is headless-testable. It is intentionally
//! self-contained (std only) and is not yet registered in `main.rs`;
//! wiring is described in the module's report / §9 of the research doc.
//!
//! # Determinism
//!
//! All noise comes from integer lattice hashes (SplitMix64-style final
//! mix of the lattice coordinate and a sub-seed) plus quintic-smootherstep
//! interpolation. There is no `ln`/`exp`/`sin`/`pow` in the noise path
//! (only `cos`/`sin` to build the sampling direction, which is a
//! coordinate transform, not noise). Sub-seeds are fixed counter offsets
//! from the caller-supplied seed, never a shared sequential RNG, so call
//! order cannot change a result (§4). Bumping [`TEXTURE_SPEC_VERSION`]
//! invalidates every cached bake by design.
//!
//! # Output format
//!
//! Both generators return RGBA8, row-major, `width * height * 4` bytes,
//! row 0 = north pole (`v = 0`). Albedo alpha is 255. Normal maps encode
//! tangent-space `RGB` in `[0, 255]` with flat = `(128, 128, 255)` and
//! alpha 255; they are linear data (`is_srgb = false` on upload).

use std::f32::consts::TAU;

/// Bake spec version. Recorded with every bake; bumping it invalidates
/// the whole texture cache (`docs/research/textures.md` §4).
pub const TEXTURE_SPEC_VERSION: u32 = 1;

/// fBm shape shared by height and moisture fields (§2.1).
const PERSISTENCE: f32 = 0.5;
/// fBm shape shared by height and moisture fields (§2.1).
const LACUNARITY: f32 = 2.0;
/// Hard cap on fBm octaves; the resolution-derived count is usually less.
const MAX_OCTAVES: usize = 6;
/// Maximum lattice-units of sampling distance between adjacent texels
/// for the highest octave. Keeps the top octave sampled (rather than
/// aliased into per-texel grain) and keeps neighbouring texels across
/// the `u` seam close in value.
const MAX_TEXEL_SPACING: f32 = 0.75;

/// Sub-seed offsets from the caller seed (fixed counter streams, §4).
/// Height fBm uses the seed itself; the warp passes and moisture use
/// distinct offsets so they never share a stream.
const WARP_Q_SEED_OFFSET: u64 = 11; // +1, +2, +3 for x/y/z components
const WARP_R_SEED_OFFSET: u64 = 21; // +1, +2, +3 for x/y/z components
const MOISTURE_WARP_OFFSET: u64 = 41; // base seed offset for the moisture field (its warp passes add the WARP_* offsets)

/// One palette stop: the colour taken over at `threshold` height and
/// above (until the next stop). `dry`/`wet` are the colours at moisture
/// 0 and 1; `moisture_blend` scales how far moisture may pull the band
/// from dry toward wet, so a band can be moisture-insensitive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaletteStop {
    pub threshold: f32,
    pub dry: [u8; 3],
    pub wet: [u8; 3],
    pub moisture_blend: f32,
}

/// Height/moisture colour profile for one class of body.
///
/// `stops` must be sorted by strictly ascending `threshold` with the
/// first threshold at `0.0`; [`Palette::sample`] assumes that order.
/// Presets are provided by [`Palette::rocky`], [`Palette::ocean`],
/// [`Palette::desert`] and [`Palette::ice`].
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    pub name: &'static str,
    pub stops: Vec<PaletteStop>,
    /// Base lattice frequency of the height/moisture fBm.
    pub base_frequency: f32,
    /// Domain-warp strength (0 = plain fBm, 1 = heavy warp).
    pub warp_strength: f32,
    /// Domain-warp strength applied to the moisture field.
    pub moisture_warp: f32,
    /// Normal-map gradient scale, calibrated at 256 px width; scale with
    /// [`normal_strength_for`] for other widths so relief is physical,
    /// not per-texel (§2.3).
    pub normal_strength: f32,
}

impl Palette {
    /// Dark basalt lowlands through grey highlands to a pale cap.
    /// High warp: asteroid/dwarf-style terrain.
    pub fn rocky() -> Self {
        Self {
            name: "rocky",
            stops: vec![
                stop(0.00, [46, 42, 40], [38, 36, 38], 0.20),
                stop(0.32, [92, 78, 64], [76, 62, 50], 0.35),
                stop(0.55, [128, 118, 106], [112, 102, 92], 0.30),
                stop(0.75, [168, 158, 148], [158, 148, 138], 0.15),
                stop(0.90, [205, 200, 192], [198, 193, 186], 0.10),
            ],
            base_frequency: 2.0,
            warp_strength: 0.90,
            moisture_warp: 0.45,
            normal_strength: 2.4,
        }
    }

    /// Sea below the low stops, then sand, vegetated lowland, rock, snow.
    /// The water bands are stops like any other; moisture deepens them.
    pub fn ocean() -> Self {
        Self {
            name: "ocean",
            stops: vec![
                stop(0.00, [18, 42, 92], [10, 28, 74], 0.80),
                stop(0.28, [24, 74, 128], [16, 58, 110], 0.70),
                stop(0.38, [74, 126, 150], [60, 110, 130], 0.50),
                stop(0.44, [196, 178, 128], [182, 162, 112], 0.30),
                stop(0.54, [84, 138, 74], [52, 110, 56], 0.85),
                stop(0.72, [138, 126, 112], [128, 116, 102], 0.25),
                stop(0.88, [232, 238, 244], [228, 236, 242], 0.10),
            ],
            base_frequency: 2.0,
            warp_strength: 0.75,
            moisture_warp: 0.60,
            normal_strength: 2.0,
        }
    }

    /// Crust, sand and pale dune caps. High warp for drifting shapes.
    pub fn desert() -> Self {
        Self {
            name: "desert",
            stops: vec![
                stop(0.00, [122, 92, 62], [112, 82, 54], 0.15),
                stop(0.30, [176, 138, 88], [166, 126, 80], 0.25),
                stop(0.55, [214, 176, 116], [206, 166, 106], 0.20),
                stop(0.75, [188, 152, 104], [180, 144, 98], 0.10),
                stop(0.90, [232, 214, 168], [226, 208, 162], 0.05),
            ],
            base_frequency: 2.0,
            warp_strength: 1.00,
            moisture_warp: 0.30,
            normal_strength: 1.8,
        }
    }

    /// Deep blue ice through pale ice to bright snow. Low warp and
    /// gentle relief: ice giants / icy moons.
    pub fn ice() -> Self {
        Self {
            name: "ice",
            stops: vec![
                stop(0.00, [58, 96, 140], [48, 82, 124], 0.50),
                stop(0.35, [128, 168, 205], [118, 156, 196], 0.40),
                stop(0.60, [186, 214, 235], [178, 208, 230], 0.25),
                stop(0.80, [228, 240, 248], [224, 238, 246], 0.10),
                stop(0.92, [248, 252, 255], [246, 250, 253], 0.05),
            ],
            base_frequency: 2.0,
            warp_strength: 0.35,
            moisture_warp: 0.35,
            normal_strength: 1.2,
        }
    }

    /// Index of the band containing `height` (last stop with
    /// `threshold <= height`, clamped to the first stop).
    pub fn stop_index(&self, height: f32) -> usize {
        let mut idx = 0;
        for (i, s) in self.stops.iter().enumerate() {
            if height >= s.threshold {
                idx = i;
            } else {
                break;
            }
        }
        idx
    }

    /// Albedo colour for a `(height, moisture)` sample. Between stops the
    /// colour interpolates toward the next stop, so band edges are
    /// gradual; moisture interpolates dry→wet within the current band
    /// only, scaled by that stop's `moisture_blend`. Empty palette
    /// degrades to neutral grey rather than panicking.
    pub fn sample(&self, height: f32, moisture: f32) -> [u8; 3] {
        if self.stops.is_empty() {
            return [128, 128, 128];
        };
        let idx = self.stop_index(height);
        let cur = self.stops[idx];
        // Height blend toward the next stop.
        let t = if let Some(next) = self.stops.get(idx + 1) {
            let span = next.threshold - cur.threshold;
            if span > 0.0 {
                ((height - cur.threshold) / span).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        let dry = mix3(
            cur.dry,
            self.stops.get(idx + 1).map_or(cur.dry, |n| n.dry),
            t,
        );
        let wet = mix3(
            cur.wet,
            self.stops.get(idx + 1).map_or(cur.wet, |n| n.wet),
            t,
        );
        let m = (moisture.clamp(0.0, 1.0) * cur.moisture_blend).clamp(0.0, 1.0);
        mix3(dry, wet, m)
    }
}

fn stop(threshold: f32, dry: [u8; 3], wet: [u8; 3], moisture_blend: f32) -> PaletteStop {
    PaletteStop {
        threshold,
        dry,
        wet,
        moisture_blend,
    }
}

fn mix3(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    })
}

/// Derive a per-body texture seed from a system seed and body id
/// (integer-only counter derivation, §4):
/// `splitmix64(system_seed ^ mix(body_id) ^ TEXTURE_SPEC_VERSION)`.
pub fn derive_seed(system_seed: u64, body_id: u64) -> u64 {
    splitmix64(system_seed ^ mix64(body_id) ^ TEXTURE_SPEC_VERSION as u64)
}

/// Normal strength scaled so relief is the same physical size at any
/// bake resolution: `palette.normal_strength` is calibrated at 256 px.
pub fn normal_strength_for(palette: &Palette, width: u32) -> f32 {
    if width == 0 {
        return palette.normal_strength;
    }
    palette.normal_strength * (256.0 / width as f32)
}

/// Generate the height grid (`f32`, row-major, roughly `[0, 1]`) for a
/// body. This is the authority grid: [`generate_albedo`] and the
/// caller's [`generate_normal_map`] call should use the same grid.
pub fn generate_heights(seed: u64, width: u32, height: u32, palette: &Palette) -> Vec<f32> {
    generate_fields(seed, width, height, palette).0
}

/// Generate an equirectangular RGBA8 albedo for a body from height +
/// moisture through `palette`'s stops.
///
/// The height field is a two-pass domain-warped fBm sampled on the unit
/// sphere (§2.1); the moisture field is an independent, separately
/// seeded fBm with its own warp. Zero width or height yields an empty
/// vector.
pub fn generate_albedo(seed: u64, width: u32, height: u32, palette: &Palette) -> Vec<u8> {
    let (heights, moisture) = generate_fields(seed, width, height, palette);
    let mut out = Vec::with_capacity(heights.len().saturating_mul(4));
    for (&h, &m) in heights.iter().zip(moisture.iter()) {
        let [r, g, b] = palette.sample(h, m);
        out.extend_from_slice(&[r, g, b, 255]);
    }
    out
}

/// Generate a tangent-space RGBA8 normal map from a height grid by
/// central differences (§2.3):
///
/// ```text
/// dx = h(u+1, v) - h(u-1, v)   dy = h(u, v+1) - h(u, v-1)
/// n  = normalize(-strength*dx, -strength*dy, 1)
/// ```
///
/// `u` wraps (the seam), `v` clamps at the poles. Encoded as
/// `(n * 0.5 + 0.5) * 255` per channel; flat ground encodes as
/// `(128, 128, 255, 255)`. `strength` is the per-texel gradient scale;
/// use [`normal_strength_for`] to keep relief resolution-independent.
/// A grid whose length does not match `width * height` yields an empty
/// vector.
pub fn generate_normal_map(heights: &[f32], width: u32, height: u32, strength: f32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || heights.len() != w * h {
        return Vec::new();
    }
    let at = |x: usize, y: usize| heights[y * w + x];
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = (x + w - 1) % w;
            let xp = (x + 1) % w;
            let dx = at(xp, y) - at(xm, y);
            let dy = at(x, yp) - at(x, ym);
            let (nx, ny, nz) = (-strength * dx, -strength * dy, 1.0);
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            out.extend_from_slice(&[
                encode_normal(nx / len),
                encode_normal(ny / len),
                encode_normal(nz / len),
                255,
            ]);
        }
    }
    out
}

fn encode_normal(c: f32) -> u8 {
    ((c * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Height and moisture fields at one texel each (single authority grid).
fn generate_fields(seed: u64, width: u32, height: u32, palette: &Palette) -> (Vec<f32>, Vec<f32>) {
    if width == 0 || height == 0 {
        return (Vec::new(), Vec::new());
    }
    let (w, h) = (width as usize, height as usize);
    let octaves = octave_count(width, palette.base_frequency);
    let mut heights = Vec::with_capacity(w * h);
    let mut moisture = Vec::with_capacity(w * h);
    for y in 0..h {
        let v = (y as f32 + 0.5) / h as f32;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let dir = direction(u, v);
            heights.push(warped_fbm(
                dir,
                palette.base_frequency,
                seed,
                octaves,
                palette.warp_strength,
            ));
            moisture.push(warped_fbm(
                dir,
                palette.base_frequency,
                seed.wrapping_add(MOISTURE_WARP_OFFSET),
                octaves,
                palette.moisture_warp,
            ));
        }
    }
    (heights, moisture)
}

/// Unit-sphere direction for equirectangular `(u, v)`: `u` is azimuth
/// (0..1 → 0..2π), `v` is 0 at the north pole, 1 at the south pole.
/// `direction(u, v) == direction(u + 1, v)` up to float rounding in the
/// trig calls, which is what makes the texture seam-free.
fn direction(u: f32, v: f32) -> [f32; 3] {
    let theta = TAU * u;
    let phi = std::f32::consts::PI * v;
    let (sin_phi, cos_phi) = phi.sin_cos();
    [sin_phi * theta.cos(), cos_phi, sin_phi * theta.sin()]
}

/// Two-pass domain-warped fBm (Inigo Quilez, §2.1):
/// `q = fbm(p)`, `r = fbm(p + Q·q)`, `h = fbm(p + R·r)` with `Q = R`
/// scaled by `warp_strength`. `warp_strength == 0` reproduces plain
/// fBm exactly. The displacement is in lattice units of `p = dir * freq`.
fn warped_fbm(dir: [f32; 3], freq: f32, seed: u64, octaves: usize, warp_strength: f32) -> f32 {
    let p = scale3(dir, freq);
    if warp_strength == 0.0 {
        return fbm(p, seed, octaves);
    }
    let k = warp_strength * 2.0;
    let q = fbm3(p, seed.wrapping_add(WARP_Q_SEED_OFFSET), octaves);
    let r = fbm3(
        add3(p, scale3(q, k)),
        seed.wrapping_add(WARP_R_SEED_OFFSET),
        octaves,
    );
    fbm(add3(p, scale3(r, k)), seed, octaves)
}

/// Three independent scalar fBm channels (for warp displacement).
fn fbm3(p: [f32; 3], seed: u64, octaves: usize) -> [f32; 3] {
    std::array::from_fn(|i| fbm(p, seed.wrapping_add(i as u64 + 1), octaves))
}

/// Scalar fBm over 3-D value noise: lacunarity 2.0, persistence 0.5,
/// normalised by the sum of amplitudes, so the result is roughly in
/// `[0, 1]`.
fn fbm(p: [f32; 3], seed: u64, octaves: usize) -> f32 {
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    for _ in 0..octaves.max(1) {
        sum += amp * value_noise(scale3(p, freq), seed);
        norm += amp;
        amp *= PERSISTENCE;
        freq *= LACUNARITY;
    }
    (sum / norm).clamp(0.0, 1.0)
}

/// 3-D value noise: integer-lattice hash values, quintic smootherstep
/// (Perlin's improved fade) interpolation.
fn value_noise(p: [f32; 3], seed: u64) -> f32 {
    let x0 = p[0].floor() as i32;
    let y0 = p[1].floor() as i32;
    let z0 = p[2].floor() as i32;
    let tx = fade(p[0] - x0 as f32);
    let ty = fade(p[1] - y0 as f32);
    let tz = fade(p[2] - z0 as f32);

    let c000 = lattice(x0, y0, z0, seed);
    let c100 = lattice(x0 + 1, y0, z0, seed);
    let c010 = lattice(x0, y0 + 1, z0, seed);
    let c110 = lattice(x0 + 1, y0 + 1, z0, seed);
    let c001 = lattice(x0, y0, z0 + 1, seed);
    let c101 = lattice(x0 + 1, y0, z0 + 1, seed);
    let c011 = lattice(x0, y0 + 1, z0 + 1, seed);
    let c111 = lattice(x0 + 1, y0 + 1, z0 + 1, seed);

    let x00 = lerp(c000, c100, tx);
    let x10 = lerp(c010, c110, tx);
    let x01 = lerp(c001, c101, tx);
    let x11 = lerp(c011, c111, tx);
    lerp(lerp(x00, x10, ty), lerp(x01, x11, ty), tz)
}

/// Quintic smootherstep: `t^3 (t (t 6 - 15) + 10)`.
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Lattice hash: SplitMix64-style integer mix of the coordinate and
/// seed, returning the top 24 bits scaled to `[0, 1)`. Integer-only, so
/// the noise path is bit-reproducible.
fn lattice(x: i32, y: i32, z: i32, seed: u64) -> f32 {
    let mut h = seed
        .wrapping_add((x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add((y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add((z as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
    h = mix64(h);
    ((h >> 40) & 0x00FF_FFFF) as f32 / 16_777_216.0
}

/// SplitMix64 finaliser (also used for seed derivation).
fn mix64(mut h: u64) -> u64 {
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

/// SplitMix64 generator step.
fn splitmix64(state: u64) -> u64 {
    mix64(state.wrapping_add(0x9E37_79B9_7F4A_7C15))
}

/// Octave count for a bake width: start at `base_frequency` and double
/// while the next octave still samples at ≤ `MAX_TEXEL_SPACING`
/// lattice-units per texel (texel spacing along the equator is
/// `2π·freq / width`). Capped at [`MAX_OCTAVES`].
fn octave_count(width: u32, base_frequency: f32) -> usize {
    let mut count = 1;
    let mut freq = base_frequency.max(0.25);
    while count < MAX_OCTAVES && freq * LACUNARITY * TAU <= MAX_TEXEL_SPACING * width as f32 {
        count += 1;
        freq *= LACUNARITY;
    }
    count
}

fn scale3(v: [f32; 3], k: f32) -> [f32; 3] {
    [v[0] * k, v[1] * k, v[2] * k]
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<Palette> {
        vec![
            Palette::rocky(),
            Palette::ocean(),
            Palette::desert(),
            Palette::ice(),
        ]
    }

    #[test]
    fn albedo_deterministic_same_seed_identical_bytes() {
        let palette = Palette::ocean();
        let a = generate_albedo(42, 128, 64, &palette);
        let b = generate_albedo(42, 128, 64, &palette);
        assert_eq!(a.len(), 128 * 64 * 4);
        assert_eq!(a, b);
    }

    #[test]
    fn albedo_differs_across_seeds_and_palettes() {
        let ocean = Palette::ocean();
        let rocky = Palette::rocky();
        let base = generate_albedo(42, 128, 64, &ocean);
        assert_ne!(base, generate_albedo(43, 128, 64, &ocean));
        assert_ne!(base, generate_albedo(42, 128, 64, &rocky));
        assert_ne!(
            generate_heights(42, 64, 32, &ocean),
            generate_heights(43, 64, 32, &ocean)
        );
    }

    #[test]
    fn derive_seed_is_deterministic_and_distinct() {
        assert_eq!(derive_seed(7, 1), derive_seed(7, 1));
        assert_ne!(derive_seed(7, 1), derive_seed(7, 2));
        assert_ne!(derive_seed(7, 1), derive_seed(8, 1));
    }

    #[test]
    fn seam_direction_is_identical_across_wrap() {
        // The construction guarantee: u and u+1 are the same physical
        // direction, so the height function agrees to float rounding.
        for &v in &[0.02, 0.25, 0.5, 0.75, 0.98] {
            let a = warped_fbm(direction(0.13, v), 2.0, 99, 5, 0.8);
            let b = warped_fbm(direction(1.13, v), 2.0, 99, 5, 0.8);
            assert!((a - b).abs() < 1e-5, "v={v}: {a} vs {b}");
        }
    }

    #[test]
    fn seam_first_and_last_columns_are_neighbours() {
        // Columns 0 and W-1 are one texel apart across the seam, so
        // they must agree closely (bounded by the top-octave sampling
        // rule), not jump between unrelated noise values.
        let palette = Palette::rocky();
        let (w, h) = (128u32, 64u32);
        let heights = generate_heights(1234, w, h, &palette);
        let mut sum_abs = 0.0;
        let mut max_abs = 0.0f32;
        for y in 0..h as usize {
            let diff = (heights[y * w as usize] - heights[y * w as usize + w as usize - 1]).abs();
            sum_abs += diff;
            max_abs = max_abs.max(diff);
        }
        let mean_abs = sum_abs / h as f32;
        assert!(mean_abs < 0.05, "mean seam diff {mean_abs}");
        assert!(max_abs < 0.20, "max seam diff {max_abs}");
        // Poles stay finite (no duplicated-row special case, no NaN).
        assert!(
            heights
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        );
    }

    #[test]
    fn warp_changes_field_and_zero_warp_is_plain_fbm() {
        let palette = Palette::rocky();
        let warped = generate_heights(555, 64, 32, &palette);
        let mut plain_palette = palette.clone();
        plain_palette.warp_strength = 0.0;
        let plain = generate_heights(555, 64, 32, &plain_palette);
        assert_ne!(warped, plain, "warp must change the field");
        // Zero warp reproduces plain fBm texel-for-texel.
        let octaves = octave_count(64, palette.base_frequency);
        for (y, &got) in plain.iter().enumerate() {
            let (x, row) = (y % 64, y / 64);
            let expected = fbm(
                scale3(
                    direction((x as f32 + 0.5) / 64.0, (row as f32 + 0.5) / 32.0),
                    palette.base_frequency,
                ),
                555,
                octaves,
            );
            assert!(
                (got - expected).abs() < 1e-6,
                "texel {x},{row}: {got} vs {expected}"
            );
        }
    }

    #[test]
    fn palette_stops_are_monotonic_and_first_is_zero() {
        for palette in presets() {
            assert!(!palette.stops.is_empty(), "{} has no stops", palette.name);
            assert_eq!(palette.stops[0].threshold, 0.0, "{}", palette.name);
            for pair in palette.stops.windows(2) {
                assert!(
                    pair[1].threshold > pair[0].threshold,
                    "{}: thresholds not strictly ascending",
                    palette.name
                );
                for s in pair {
                    assert!((0.0..=1.0).contains(&s.moisture_blend), "{}", palette.name);
                }
            }
        }
    }

    #[test]
    fn palette_sample_follows_stop_order() {
        for palette in presets() {
            // Stop index is non-decreasing in height.
            let mut prev = 0;
            for i in 0..=200 {
                let idx = palette.stop_index(i as f32 / 200.0);
                assert!(idx >= prev, "{}: index went backwards at {i}", palette.name);
                prev = idx;
            }
            // At a stop's threshold the sample is that stop's dry colour
            // at moisture 0, and the last stop holds above its threshold.
            for s in &palette.stops {
                assert_eq!(palette.sample(s.threshold, 0.0), s.dry, "{}", palette.name);
            }
            let last = palette.stops.last().unwrap();
            assert_eq!(palette.sample(1.0, 0.0), last.dry, "{}", palette.name);
            // Moisture only pulls within a band, never across stops:
            // at a threshold, full moisture stays between dry and wet
            // of that same stop.
            for s in &palette.stops {
                let c = palette.sample(s.threshold, 1.0);
                for ch in 0..3 {
                    let (lo, hi) = (s.dry[ch].min(s.wet[ch]), s.dry[ch].max(s.wet[ch]));
                    assert!((lo..=hi).contains(&c[ch]), "{} ch{ch}", palette.name);
                }
            }
        }
    }

    #[test]
    fn normal_map_flat_height_is_up() {
        let heights = vec![0.5f32; 16 * 8];
        let map = generate_normal_map(&heights, 16, 8, 2.0);
        assert_eq!(map.len(), 16 * 8 * 4);
        for texel in map.chunks_exact(4) {
            assert_eq!(texel, &[128, 128, 255, 255]);
        }
    }

    #[test]
    fn normal_map_unit_length_and_ramp_sign() {
        // Ramp rising in +u: normals tilt toward -x (encoded < 128).
        let (w, h) = (32usize, 16usize);
        let mut heights = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                heights[y * w + x] = x as f32 / w as f32;
            }
        }
        let map = generate_normal_map(&heights, w as u32, h as u32, 2.0);
        for texel in map.chunks_exact(4) {
            let decoded: [f32; 3] = std::array::from_fn(|i| texel[i] as f32 / 255.0 * 2.0 - 1.0);
            let len = decoded.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((0.98..=1.01).contains(&len), "length {len} texel {texel:?}");
        }
        // Interior texels: dx > 0 → n.x < 0; dy = 0 → n.y = 128.
        let mid = &map[(8 * w + 16) * 4..];
        assert!(mid[0] < 128, "expected -x tilt, got {mid:?}");
        assert_eq!(mid[1], 128);
        assert!(mid[2] > 128);
    }

    #[test]
    fn normal_map_rejects_mismatched_grid() {
        assert!(generate_normal_map(&[0.5; 10], 16, 8, 2.0).is_empty());
        assert!(generate_normal_map(&[], 0, 8, 2.0).is_empty());
        assert!(generate_albedo(1, 0, 8, &Palette::rocky()).is_empty());
    }

    #[test]
    fn albedo_and_normal_share_height_grid_authority() {
        // The normal map built from generate_heights must be the same
        // one a caller gets by re-deriving heights for generate_albedo.
        let palette = Palette::ocean();
        let heights = generate_heights(77, 64, 32, &palette);
        let strength = normal_strength_for(&palette, 64);
        let a = generate_normal_map(&heights, 64, 32, strength);
        let b = generate_normal_map(&generate_heights(77, 64, 32, &palette), 64, 32, strength);
        assert_eq!(a, b);
        assert!(!generate_albedo(77, 64, 32, &palette).is_empty());
    }
}
