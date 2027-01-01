//! Tangent-plane heightfield patch generation: pure, no Bevy.
//!
//! Implements the headless bake of ADR-0015 D1 / `docs/research/terrain.md`
//! §2: a 4096 m square patch on a tangent plane at a surface anchor,
//! `h(x, y) >= 0` metres above the datum sphere, stored as a regular
//! 2 m grid. Two bake-only passes:
//!
//! 1. Integer-hash value-noise fBm (5 octaves by default, polynomial
//!    smootherstep, no transcendentals in the noise path).
//! 2. Sequential, fixed-order droplet hydraulic-erosion bake
//!    (inertia, sediment capacity, erosion/deposition brush), run
//!    once at generation time, never at runtime.
//!
//! A cosine taper over the last 256 m of each edge brings `h` to
//! exactly 0 at the patch boundary, so the patch meets the datum
//! sphere with no cliff or seam.
//!
//! The baked grid is the only terrain authority: [`height_at`] is a
//! bilinear lookup into it and [`surface_normal`] is a
//! central-difference gradient of it. Mesh building, the collision
//! probe, and biome queries (future work) must read only the grid.
//!
//! Determinism: all randomness is integer-only (splitmix64-style
//! hashing and a splitmix64 droplet stream, on counter-derived
//! sub-seeds), droplets are processed strictly in stream order, and
//! no `HashMap` is used. Same `(seed, profile)` on the same
//! binary/target produces a bit-identical grid.
//!
//! This module is pure Rust over `Vec3d` (glam `DVec3` via
//! `stellar_engine::physics`, the alias used by `guidance.rs`).
//! NOTE: `mod terrain;` is not yet registered in `src/main.rs`, so
//! the module currently compiles only standalone (e.g. via a scratch
//! crate including this file); see the wiring note in the task report.
//!
//! Coordinate convention: patch-plane metres, origin at the anchor,
//! `x` east, `y` north, `z = h(x, y)` up. Grid node `ix` sits at
//! `x = -size_m / 2 + ix * step_m` (likewise `y` for `iy`), so the
//! patch spans `[-2048, 2048] m` in both axes for the default patch.
//! `heights[iy * n + ix]` with `n = size_m / step_m + 1 = 2049`.

use stellar_engine::physics::Vec3d;

/// Default patch extent, metres across (ADR-0015 D1).
pub const PATCH_SIZE_M: f64 = 4096.0;
/// Default grid spacing, metres (ADR-0015 D1).
pub const GRID_STEP_M: f64 = 2.0;
/// Default width of the cosine edge taper, metres (ADR-0015 D1).
pub const DEFAULT_EDGE_TAPER_M: f64 = 256.0;
/// fBm octaves in the default profile (terrain.md §2.2).
pub const DEFAULT_OCTAVES: usize = 5;
/// Droplets per erosion pass in the default profile (terrain.md §2.3).
pub const DEFAULT_DROPLET_COUNT: usize = 64_000;

/// Generation parameters for one patch.
///
/// The four fields named by the task — `seed`, base amplitude,
/// ridge factor, and erosion passes — are set by [`TerrainProfile::new`];
/// the rest are the documented defaults (terrain.md §2.2–§2.3) and
/// may be overridden per body.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainProfile {
    /// Patch seed. Callers should pass this same value as the
    /// `seed` argument to [`generate`]; the argument is authoritative
    /// at generation time, this field records the authored seed.
    pub seed: u64,
    /// Base relief amplitude in metres: fBm output maps to
    /// `[0, base_amplitude_m]`. Pocket-scaled in practice
    /// (`0.0005–0.0015 × R_body`, ADR-0015 D1).
    pub base_amplitude_m: f64,
    /// Ridge blend in `[0, 1]`: per octave, the noise value `n` is
    /// blended toward the ridged form `1 - |2n - 1|` (sharp crests,
    /// flatter floors). Applied per octave before summation.
    pub ridge_factor: f64,
    /// Number of sequential erosion passes. Each pass runs
    /// `droplet_count` droplets over the grid in RNG-stream order.
    /// `0` skips erosion entirely (pre-erosion fBm + taper).
    pub erosion_passes: usize,
    /// Number of fBm octaves (default 5).
    pub octaves: usize,
    /// Frequency multiplier per octave (default 2.0).
    pub lacunarity: f64,
    /// Amplitude multiplier per octave (default 0.5).
    pub persistence: f64,
    /// Wavelength of the first octave in metres (default 256 m).
    pub base_wavelength_m: f64,
    /// Droplets per erosion pass (default 64 000).
    pub droplet_count: usize,
    /// Maximum steps per droplet (default 40; docs range 30–60).
    pub droplet_lifetime: usize,
    /// Droplet inertia in `[0, 1]` (default 0.1; docs range 0.05–0.3).
    pub inertia: f64,
    /// Erosion/deposition brush radius in grid cells (default 3).
    pub erosion_radius_cells: usize,
    /// Sediment capacity scale (default 4.0).
    pub capacity_factor: f64,
    /// Minimum slope used in the capacity calculation (default 0.01).
    pub min_slope: f64,
    /// Cosine edge-taper width in metres (default 256 m).
    pub edge_taper_m: f64,
}

impl TerrainProfile {
    /// Authored-profile constructor from the four primary knobs;
    /// all other parameters take their documented defaults.
    pub fn new(seed: u64, base_amplitude_m: f64, ridge_factor: f64, erosion_passes: usize) -> Self {
        Self {
            seed,
            base_amplitude_m,
            ridge_factor,
            erosion_passes,
            ..Self::default()
        }
    }
}

impl Default for TerrainProfile {
    fn default() -> Self {
        Self {
            seed: 0x5EED_0001,
            base_amplitude_m: 180.0,
            ridge_factor: 0.2,
            erosion_passes: 1,
            octaves: DEFAULT_OCTAVES,
            lacunarity: 2.0,
            persistence: 0.5,
            base_wavelength_m: 256.0,
            droplet_count: DEFAULT_DROPLET_COUNT,
            droplet_lifetime: 40,
            inertia: 0.1,
            erosion_radius_cells: 3,
            capacity_factor: 4.0,
            min_slope: 0.01,
            edge_taper_m: DEFAULT_EDGE_TAPER_M,
        }
    }
}

/// A baked heightfield patch: row-major `heights[iy * n + ix]`,
/// `n = size_m / step_m + 1` nodes per side, all heights `>= 0`.
#[derive(Clone, Debug, PartialEq)]
pub struct Heightfield {
    /// Patch extent in metres across (4096 m default).
    pub size_m: f64,
    /// Grid spacing in metres (2 m default).
    pub step_m: f64,
    /// Node heights in metres above the datum sphere, `n * n` of them.
    pub heights: Vec<f32>,
}

impl Heightfield {
    /// Number of grid nodes per side (`size_m / step_m + 1`).
    pub fn dims(&self) -> usize {
        (self.size_m / self.step_m).round() as usize + 1
    }

    /// Flat index of node `(ix, iy)`.
    pub fn index(&self, ix: usize, iy: usize) -> usize {
        iy * self.dims() + ix
    }

    /// Whether `(x, y)` lies inside the patch extent (inclusive).
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let half = self.size_m / 2.0;
        (-half..=half).contains(&x) && (-half..=half).contains(&y)
    }

    /// Bilinear height lookup; see the free function [`height_at`].
    pub fn height_at(&self, x: f64, y: f64) -> f32 {
        crate::terrain::height_at(self, x, y)
    }

    /// Central-difference surface normal; see [`surface_normal`].
    pub fn surface_normal(&self, x: f64, y: f64) -> Vec3d {
        crate::terrain::surface_normal(self, x, y)
    }

    /// Maximum node height in metres.
    pub fn max_height(&self) -> f32 {
        self.heights.iter().copied().fold(0.0, f32::max)
    }

    /// Mean node height in metres.
    pub fn mean_height(&self) -> f32 {
        if self.heights.is_empty() {
            0.0
        } else {
            self.heights.iter().sum::<f32>() / self.heights.len() as f32
        }
    }

    /// Maximum `|gradient|` over all nodes (central differences,
    /// clamped at the edges), in metres per metre. This is the
    /// `max_slope` header value of terrain.md §2.4; computed on
    /// demand here because the task fixes the struct to three fields.
    pub fn max_slope(&self) -> f64 {
        let n = self.dims();
        if n < 2 {
            return 0.0;
        }
        let mut max = 0.0f64;
        for iy in 0..n {
            for ix in 0..n {
                let ix_l = ix.saturating_sub(1);
                let ix_r = (ix + 1).min(n - 1);
                let iy_d = iy.saturating_sub(1);
                let iy_u = (iy + 1).min(n - 1);
                let dhdx = (self.heights[self.index(ix_r, iy)] as f64
                    - self.heights[self.index(ix_l, iy)] as f64)
                    / ((ix_r - ix_l) as f64 * self.step_m);
                let dhdy = (self.heights[self.index(ix, iy_u)] as f64
                    - self.heights[self.index(ix, iy_d)] as f64)
                    / ((iy_u - iy_d) as f64 * self.step_m);
                max = max.max((dhdx * dhdx + dhdy * dhdy).sqrt());
            }
        }
        max
    }
}

/// Generate the default 4096 m / 2 m patch for `seed` under `profile`.
///
/// `seed` is authoritative (see [`TerrainProfile::seed`]). Pipeline:
/// fBm grid → `profile.erosion_passes` sequential droplet-erosion
/// passes → cosine edge taper. The result satisfies `h >= 0` and is
/// bit-identical for identical inputs on the same binary/target.
pub fn generate(seed: u64, profile: &TerrainProfile) -> Heightfield {
    bake(seed, profile, profile.erosion_passes > 0)
}

/// Bake without the erosion passes (pre-erosion fBm + taper), for
/// tests and diagnostics. Private: pre-erosion fBm is never a
/// collision fallback (ADR-0015 D1).
fn bake(seed: u64, profile: &TerrainProfile, erode: bool) -> Heightfield {
    let mut heights = fbm_grid(seed, profile);
    if erode {
        for _ in 0..profile.erosion_passes {
            erode_grid(seed, &mut heights, profile);
        }
    }
    apply_edge_taper(
        &mut heights,
        PATCH_SIZE_M,
        GRID_STEP_M,
        profile.edge_taper_m,
    );
    Heightfield {
        size_m: PATCH_SIZE_M,
        step_m: GRID_STEP_M,
        heights,
    }
}

// ---------------------------------------------------------------------
// Noise: integer-hash value noise + fBm (terrain.md §2.2).
// ---------------------------------------------------------------------

/// Splitmix64 finalizer: integer-only, avalanche mix.
fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Lattice hash in `[0, 1)` for integer lattice point `(ix, iy)` on
/// the given stream. Pure integer arithmetic; negative indices are
/// handled by the wrapping `i64 -> u64` cast.
fn lattice_hash(ix: i64, iy: i64, stream: u64) -> f32 {
    let mut z = stream;
    z ^= (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z ^= (iy as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    // Top 24 bits -> f32 in [0, 1).
    (splitmix64(z) >> 40) as f32 * (1.0 / 16_777_216.0)
}

/// Quintic smootherstep `6t^5 - 15t^4 + 10t^3` (polynomial only).
fn smootherstep(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Value noise at lattice-unit coordinates `(x, y)`: bilinear
/// interpolation of corner hashes with smootherstep weights.
fn value_noise(x: f64, y: f64, stream: u64) -> f64 {
    let ix = x.floor() as i64;
    let iy = y.floor() as i64;
    let fx = smootherstep(x - ix as f64);
    let fy = smootherstep(y - iy as f64);
    let h00 = lattice_hash(ix, iy, stream) as f64;
    let h10 = lattice_hash(ix + 1, iy, stream) as f64;
    let h01 = lattice_hash(ix, iy + 1, stream) as f64;
    let h11 = lattice_hash(ix + 1, iy + 1, stream) as f64;
    let lo = (1.0 - fx) * h00 + fx * h10;
    let hi = (1.0 - fx) * h01 + fx * h11;
    (1.0 - fy) * lo + fy * hi
}

/// fBm over metres: `octaves` value-noise layers, lacunarity
/// frequency growth, persistence amplitude decay, per-octave
/// ridging, normalised by the amplitude sum. Output in `[0, 1]`.
fn fbm(x_m: f64, y_m: f64, seed: u64, profile: &TerrainProfile) -> f64 {
    let ridge = profile.ridge_factor.clamp(0.0, 1.0);
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0 / profile.base_wavelength_m;
    let mut norm = 0.0;
    for octave in 0..profile.octaves {
        // Separate counter-derived stream per octave so octaves do
        // not share lattice correlation (terrain.md §2.2).
        let stream = seed.wrapping_add((octave as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut n = value_noise(x_m * freq, y_m * freq, stream);
        if ridge > 0.0 {
            let ridged = 1.0 - (2.0 * n - 1.0).abs();
            n = (1.0 - ridge) * n + ridge * ridged;
        }
        sum += amp * n;
        norm += amp;
        amp *= profile.persistence;
        freq *= profile.lacunarity;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

/// Evaluate fBm at every grid node, scaled to `[0, base_amplitude_m]`.
fn fbm_grid(seed: u64, profile: &TerrainProfile) -> Vec<f32> {
    let n = (PATCH_SIZE_M / GRID_STEP_M).round() as usize + 1;
    let half = PATCH_SIZE_M / 2.0;
    let mut heights = Vec::with_capacity(n * n);
    for iy in 0..n {
        let y = -half + iy as f64 * GRID_STEP_M;
        for ix in 0..n {
            let x = -half + ix as f64 * GRID_STEP_M;
            let v = fbm(x, y, seed, profile);
            heights.push((v * profile.base_amplitude_m).clamp(0.0, f32::MAX as f64) as f32);
        }
    }
    heights
}

/// Cosine-blend heights to exactly 0 within `taper_m` of each edge.
/// Applied last so erosion cannot raise the boundary off the datum.
fn apply_edge_taper(heights: &mut [f32], size_m: f64, step_m: f64, taper_m: f64) {
    if taper_m <= 0.0 {
        return;
    }
    let n = (size_m / step_m).round() as usize + 1;
    let half = size_m / 2.0;
    for iy in 0..n {
        let y = -half + iy as f64 * step_m;
        for ix in 0..n {
            let x = -half + ix as f64 * step_m;
            let edge_dist = half - x.abs().max(y.abs());
            if edge_dist < taper_m {
                // 0 at the edge, 1 at `taper_m` inside; cosine blend.
                let t = (edge_dist / taper_m).clamp(0.0, 1.0);
                let factor = 0.5 - 0.5 * (std::f64::consts::PI * t).cos();
                let idx = iy * n + ix;
                heights[idx] = (heights[idx] as f64 * factor).max(0.0) as f32;
            }
        }
    }
}

// ---------------------------------------------------------------------
// Droplet hydraulic erosion (terrain.md §2.3, Lague-style).
// ---------------------------------------------------------------------

/// Deterministic splitmix64 RNG stream for droplet spawning.
struct DropletRng(u64);

impl DropletRng {
    fn new(seed: u64) -> Self {
        // Separate sub-seed for erosion (terrain.md §7: `seed + 2`),
        // never a shared stream with the noise.
        Self(seed.wrapping_add(2))
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix64(self.0)
    }
    /// Uniform in `[0, bound)`; `bound` must be positive.
    fn next_below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound as u64) as usize
    }
}

/// Bilinear height in f64 at patch-plane `(x, y)` (clamped to extent).
fn bilinear_height(heights: &[f32], n: usize, step_m: f64, x: f64, y: f64) -> f64 {
    let half = (n as f64 - 1.0) * step_m / 2.0;
    let gx = ((x.clamp(-half, half) + half) / step_m).clamp(0.0, (n - 1) as f64);
    let gy = ((y.clamp(-half, half) + half) / step_m).clamp(0.0, (n - 1) as f64);
    let ix = gx.floor() as usize;
    let iy = gy.floor() as usize;
    let ix1 = (ix + 1).min(n - 1);
    let iy1 = (iy + 1).min(n - 1);
    let tx = gx - ix as f64;
    let ty = gy - iy as f64;
    let h00 = heights[iy * n + ix] as f64;
    let h10 = heights[iy * n + ix1] as f64;
    let h01 = heights[iy1 * n + ix] as f64;
    let h11 = heights[iy1 * n + ix1] as f64;
    let lo = (1.0 - tx) * h00 + tx * h10;
    let hi = (1.0 - tx) * h01 + tx * h11;
    (1.0 - ty) * lo + ty * hi
}

/// Analytic bilinear gradient `(dh/dx, dh/dy)` at patch-plane `(x, y)`.
fn bilinear_gradient(heights: &[f32], n: usize, step_m: f64, x: f64, y: f64) -> (f64, f64) {
    let half = (n as f64 - 1.0) * step_m / 2.0;
    let gx = ((x.clamp(-half, half) + half) / step_m).clamp(0.0, (n - 1) as f64);
    let gy = ((y.clamp(-half, half) + half) / step_m).clamp(0.0, (n - 1) as f64);
    let ix = gx.floor() as usize;
    let iy = gy.floor() as usize;
    let ix1 = (ix + 1).min(n - 1);
    let iy1 = (iy + 1).min(n - 1);
    let tx = gx - ix as f64;
    let ty = gy - iy as f64;
    let h00 = heights[iy * n + ix] as f64;
    let h10 = heights[iy * n + ix1] as f64;
    let h01 = heights[iy1 * n + ix] as f64;
    let h11 = heights[iy1 * n + ix1] as f64;
    let dhdx = ((h10 - h00) * (1.0 - ty) + (h11 - h01) * ty) / step_m;
    let dhdy = ((h01 - h00) * (1.0 - tx) + (h11 - h10) * tx) / step_m;
    (dhdx, dhdy)
}

/// Brush offsets `(dx, dy, weight)` for a disk of `radius` cells,
/// weights normalised to sum 1.
fn brush_offsets(radius: usize) -> Vec<(i64, i64, f32)> {
    let r = radius as i64;
    let mut offsets = Vec::new();
    let mut total = 0.0f32;
    for dy in -r..=r {
        for dx in -r..=r {
            let dist = ((dx * dx + dy * dy) as f64).sqrt();
            if dist < radius as f64 {
                let w = (radius as f64 - dist) as f32;
                total += w;
                offsets.push((dx, dy, w));
            }
        }
    }
    if total > 0.0 {
        for entry in &mut offsets {
            entry.2 /= total;
        }
    }
    offsets
}

/// One sequential droplet pass over the grid, in RNG-stream order.
/// The droplet stream is seeded from the `seed` argument (see
/// [`DropletRng::new`]), not from `profile.seed`.
fn erode_grid(seed: u64, heights: &mut [f32], profile: &TerrainProfile) {
    const ERODE_SPEED: f64 = 0.3;
    const DEPOSIT_SPEED: f64 = 0.3;
    const EVAPORATE_RATE: f64 = 0.01;
    const SPEED_GRAVITY: f64 = 4.0;

    let n = (heights.len() as f64).sqrt() as usize;
    if n < 3 || profile.droplet_count == 0 || profile.droplet_lifetime == 0 {
        return;
    }
    let radius = profile.erosion_radius_cells.max(1);
    let brush = brush_offsets(radius);
    let mut rng = DropletRng::new(seed);
    let margin = radius + 1;
    if n <= 2 * margin {
        return;
    }

    for _ in 0..profile.droplet_count {
        // Spawn at a random interior cell.
        let start_ix = margin + rng.next_below(n - 2 * margin);
        let start_iy = margin + rng.next_below(n - 2 * margin);
        let mut px = -PATCH_SIZE_M / 2.0 + start_ix as f64 * GRID_STEP_M;
        let mut py = -PATCH_SIZE_M / 2.0 + start_iy as f64 * GRID_STEP_M;
        let mut dir_x = 0.0f64;
        let mut dir_y = 0.0f64;
        let mut speed = 1.0f64;
        let mut water = 1.0f64;
        let mut sediment = 0.0f64;

        for _ in 0..profile.droplet_lifetime {
            let (grad_x, grad_y) = bilinear_gradient(heights, n, GRID_STEP_M, px, py);
            if grad_x == 0.0 && grad_y == 0.0 && dir_x == 0.0 && dir_y == 0.0 {
                break;
            }
            dir_x = dir_x * profile.inertia - grad_x * (1.0 - profile.inertia);
            dir_y = dir_y * profile.inertia - grad_y * (1.0 - profile.inertia);
            let dir_len = (dir_x * dir_x + dir_y * dir_y).sqrt();
            if dir_len == 0.0 {
                break;
            }
            dir_x /= dir_len;
            dir_y /= dir_len;

            let old_h = bilinear_height(heights, n, GRID_STEP_M, px, py);
            px += dir_x * GRID_STEP_M;
            py += dir_y * GRID_STEP_M;
            if !(-PATCH_SIZE_M / 2.0..=PATCH_SIZE_M / 2.0).contains(&px)
                || !(-PATCH_SIZE_M / 2.0..=PATCH_SIZE_M / 2.0).contains(&py)
            {
                // Sediment carried off the patch is lost: a mass sink
                // that keeps erosion from being purely redistributive.
                break;
            }
            let new_h = bilinear_height(heights, n, GRID_STEP_M, px, py);
            let dh = new_h - old_h;
            speed = (speed * speed - dh * SPEED_GRAVITY).max(0.0).sqrt();
            let capacity = (-dh).max(profile.min_slope) * speed * water * profile.capacity_factor;

            // Centre cell for the brush.
            let cx = ((px + PATCH_SIZE_M / 2.0) / GRID_STEP_M).round() as i64;
            let cy = ((py + PATCH_SIZE_M / 2.0) / GRID_STEP_M).round() as i64;
            let apply = |heights: &mut [f32], amount: f64, sign: f64| {
                for &(dx, dy, w) in &brush {
                    let bx = cx + dx;
                    let by = cy + dy;
                    if bx >= 0 && bx < n as i64 && by >= 0 && by < n as i64 {
                        let idx = by as usize * n + bx as usize;
                        heights[idx] =
                            (heights[idx] as f64 + sign * amount * w as f64).max(0.0) as f32;
                    }
                }
            };

            if sediment > capacity || dh > 0.0 {
                let amount = if sediment > capacity {
                    (sediment - capacity) * DEPOSIT_SPEED
                } else {
                    dh * DEPOSIT_SPEED
                };
                apply(heights, amount, 1.0);
                sediment -= amount;
            } else {
                let amount = ((capacity - sediment) * ERODE_SPEED).min(-dh);
                if amount > 0.0 {
                    apply(heights, amount, -1.0);
                    sediment += amount;
                }
            }
            water *= 1.0 - EVAPORATE_RATE;
        }
    }
}

// ---------------------------------------------------------------------
// Lookup (terrain.md §5.1): bilinear height, central-difference normal.
// ---------------------------------------------------------------------

/// Bilinear height at patch-plane `(x, y)`, in metres above datum.
///
/// Coordinates outside the patch are clamped to the extent; because
/// the edge taper makes the boundary exactly 0, queries just outside
/// the patch return 0, matching the sphere delegation of ADR-0015
/// D2. At grid nodes the stored `f32` is returned exactly (the
/// interpolation weights are 0/1 there).
pub fn height_at(field: &Heightfield, x: f64, y: f64) -> f32 {
    let n = field.dims();
    if n < 2 || field.heights.len() < n * n {
        return 0.0;
    }
    let half = field.size_m / 2.0;
    let gx = ((x.clamp(-half, half) + half) / field.step_m).clamp(0.0, (n - 1) as f64);
    let gy = ((y.clamp(-half, half) + half) / field.step_m).clamp(0.0, (n - 1) as f64);
    let ix = gx.floor() as usize;
    let iy = gy.floor() as usize;
    let ix1 = (ix + 1).min(n - 1);
    let iy1 = (iy + 1).min(n - 1);
    let tx = gx - ix as f64;
    let ty = gy - iy as f64;
    let h00 = field.heights[field.index(ix, iy)] as f64;
    let h10 = field.heights[field.index(ix1, iy)] as f64;
    let h01 = field.heights[field.index(ix, iy1)] as f64;
    let h11 = field.heights[field.index(ix1, iy1)] as f64;
    // Weighted-sum form: exact at t = 0 and t = 1.
    let lo = (1.0 - tx) * h00 + tx * h10;
    let hi = (1.0 - tx) * h01 + tx * h11;
    ((1.0 - ty) * lo + ty * hi) as f32
}

/// Unit surface normal at patch-plane `(x, y)` in patch-plane axes
/// `(east, north, up)`: `normalize(-dh/dx, -dh/dy, 1)` from central
/// differences of the grid at the nearest node, clamped at the
/// edges (terrain.md §5.1). Central differences are used instead of
/// the bilinear derivative, which steps at every 2 m cell boundary.
/// Flat ground returns `(0, 0, 1)`.
pub fn surface_normal(field: &Heightfield, x: f64, y: f64) -> Vec3d {
    let n = field.dims();
    if n < 2 || field.heights.len() < n * n {
        return Vec3d::Z;
    }
    let half = field.size_m / 2.0;
    let ix = ((x.clamp(-half, half) + half) / field.step_m)
        .round()
        .clamp(0.0, (n - 1) as f64) as usize;
    let iy = ((y.clamp(-half, half) + half) / field.step_m)
        .round()
        .clamp(0.0, (n - 1) as f64) as usize;
    let ix_l = ix.saturating_sub(1);
    let ix_r = (ix + 1).min(n - 1);
    let iy_d = iy.saturating_sub(1);
    let iy_u = (iy + 1).min(n - 1);
    let dhdx = (field.heights[field.index(ix_r, iy)] as f64
        - field.heights[field.index(ix_l, iy)] as f64)
        / ((ix_r - ix_l) as f64 * field.step_m);
    let dhdy = (field.heights[field.index(ix, iy_u)] as f64
        - field.heights[field.index(ix, iy_d)] as f64)
        / ((iy_u - iy_d) as f64 * field.step_m);
    Vec3d::new(-dhdx, -dhdy, 1.0).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test profile: full-size patch, default shape, but fewer
    /// droplets than the 64 000 production default so the suite
    /// stays fast. Still exercises fBm + the full droplet path.
    fn test_profile(seed: u64) -> TerrainProfile {
        TerrainProfile {
            droplet_count: 16_384,
            ..TerrainProfile::new(seed, 180.0, 0.2, 1)
        }
    }

    #[test]
    fn generate_is_deterministic_same_seed_identical_grid() {
        let profile = test_profile(12_345);
        let a = generate(12_345, &profile);
        let b = generate(12_345, &profile);
        assert_eq!(a.size_m, PATCH_SIZE_M);
        assert_eq!(a.step_m, GRID_STEP_M);
        assert_eq!(a.dims(), 2049);
        assert_eq!(a.heights.len(), 2049 * 2049);
        assert_eq!(a.heights, b.heights, "same seed must be bit-identical");
        // Sanity: a different seed must not accidentally collide.
        let c = generate(12_346, &profile);
        assert_ne!(a.heights, c.heights);
    }

    #[test]
    fn heights_are_nonnegative_and_finite() {
        let profile = test_profile(7_777);
        let field = generate(7_777, &profile);
        assert!(field.heights.iter().all(|h| h.is_finite() && *h >= 0.0));
        // Edge taper: the boundary is exactly at datum.
        let n = field.dims();
        assert_eq!(field.heights[0], 0.0);
        assert_eq!(field.heights[n - 1], 0.0);
        assert_eq!(field.heights[(n - 1) * n], 0.0);
        assert_eq!(field.heights[(n - 1) * n + (n - 1)], 0.0);
        // Relief actually exists away from the edges.
        assert!(field.max_height() > 10.0);
    }

    #[test]
    fn height_at_is_exact_at_grid_points() {
        let profile = test_profile(42);
        let field = generate(42, &profile);
        let n = field.dims();
        let half = field.size_m / 2.0;
        // Corners, centre, and a spread of interior nodes.
        for &(ix, iy) in &[
            (0usize, 0usize),
            (n - 1, 0),
            (0, n - 1),
            (n - 1, n - 1),
            (n / 2, n / 2),
            (1, 1),
            (n / 3, n / 4),
            (1234, 987),
            (2048, 1024),
        ] {
            let x = -half + ix as f64 * field.step_m;
            let y = -half + iy as f64 * field.step_m;
            assert_eq!(
                height_at(&field, x, y),
                field.heights[field.index(ix, iy)],
                "grid point ({ix}, {iy})"
            );
        }
        // A cell centre is the mean of its four corners.
        let (ix, iy) = (500usize, 700usize);
        let x = -half + (ix as f64 + 0.5) * field.step_m;
        let y = -half + (iy as f64 + 0.5) * field.step_m;
        let expected = (field.heights[field.index(ix, iy)] as f64
            + field.heights[field.index(ix + 1, iy)] as f64
            + field.heights[field.index(ix, iy + 1)] as f64
            + field.heights[field.index(ix + 1, iy + 1)] as f64)
            / 4.0;
        assert!((height_at(&field, x, y) as f64 - expected).abs() < 1e-4);
    }

    #[test]
    fn erosion_lowers_mean_height_vs_pre_erosion() {
        let profile = test_profile(99_001);
        let pre = bake(99_001, &profile, false);
        let post = generate(99_001, &profile);
        assert!(
            post.mean_height() < pre.mean_height(),
            "erosion must lower mean height: pre={} post={}",
            pre.mean_height(),
            post.mean_height()
        );
        assert!(post.heights.iter().all(|h| h.is_finite() && *h >= 0.0));
    }

    #[test]
    fn zero_erosion_passes_matches_pre_erosion() {
        let mut profile = test_profile(5_555);
        profile.erosion_passes = 0;
        assert_eq!(
            generate(5_555, &profile).heights,
            bake(5_555, &profile, false).heights
        );
    }

    #[test]
    fn surface_normal_is_unit_and_flat_is_up() {
        // Flat synthetic field.
        let n = 9;
        let flat = Heightfield {
            size_m: 16.0,
            step_m: 2.0,
            heights: vec![10.0; n * n],
        };
        assert_eq!(surface_normal(&flat, 0.0, 0.0), Vec3d::Z);
        assert_eq!(height_at(&flat, 3.0, -5.0), 10.0);

        // Ramp rising with x: normal tilts toward -x, stays unit.
        let mut heights = vec![0.0f32; n * n];
        for iy in 0..n {
            for ix in 0..n {
                heights[iy * n + ix] = ix as f32 * 2.0; // dh/dx = 1
            }
        }
        let ramp = Heightfield {
            size_m: 16.0,
            step_m: 2.0,
            heights,
        };
        let normal = surface_normal(&ramp, 0.0, 0.0);
        assert!((normal.length() - 1.0).abs() < 1e-9);
        assert!(normal.x < 0.0 && normal.y.abs() < 1e-9 && normal.z > 0.0);
        // Interior normal matches the analytic ramp normal.
        let expected = Vec3d::new(-1.0, 0.0, 1.0).normalize();
        assert!(surface_normal(&ramp, 0.0, 0.0).distance(expected) < 1e-9);
    }
}
