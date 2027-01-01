//! Planetary atmosphere LUT shell: presentation-only, CPU-baked tables.
//!
//! Implements the downscaled, single-scattering core of
//! `docs/research/atmosphere.md` §2/§4 — a Bruneton-style Rayleigh + Mie
//! atmosphere evaluated from lookup tables baked on the CPU, never per
//! frame and never on the GPU. No shader, mesh, or texture upload lives
//! here yet: [`AtmospherePlugin`] is a registration skeleton and the
//! shell material / spawn-and-sync wiring is the orchestrator's follow-up
//! work (see the module report / `render/mod.rs`).
//!
//! # Approximation (read before trusting the numbers)
//!
//! This is a deliberately simplified bake, not Bruneton's full method:
//!
//! * **Single scattering only.** No multiple-scattering iterations and
//!   no ground-irradiance LUT (research §2, deferred to v0.4). Twilight
//!   and the night limb will be darker than a multiple-scattering model.
//! * **Downscaled LUTs.** Transmittance is 32×16 and scattering is
//!   32×32 per component, versus the research defaults of 256×128 and
//!   128×32×32. Pocket planets are small and the bake must stay
//!   headless-testable; the constants are the single place to upscale.
//! * **Transmittance** `T(r, μ)`: `μ` is the cosine of the view ray
//!   against the local radial direction at the start point. The ray is
//!   integrated to the atmosphere top (or the planet surface, if the
//!   ray points down into it) with a fixed 32-step midpoint rule over
//!   the exponential densities. UV mapping is *linear* in radius
//!   fraction and `μ` — Bruneton's horizon-biased remapping is not
//!   applied.
//! * **Scattering** is tabulated only against altitude fraction and
//!   `ν` (cosine of the view↔sun angle). The `μ` and `μ_s` dependence
//!   is collapsed to one representative geometry (`μ = μ_s = 0.5`):
//!   sun/view transmittance factors use the vertical optical depth
//!   divided by that representative cosine. Night-side darkening is
//!   therefore *not* baked; the runtime shader must gate each star's
//!   contribution by its own `T_sun` / radiance (research §4.1/§5).
//! * **Unit sun.** The scattering tables are baked for a reference
//!   illuminance of [`AtmosphereProfile::sun_intensity_lux`]
//!   (100 000 lux by default). Runtime code scales by
//!   [`sun_radiance_factor`] and sums one lookup per star — the LUT
//!   itself is never per-star.
//!
//! # Authoring rule (research §4)
//!
//! Author optical depth `τ` and scale-height fractions `H/R`, then
//! derive `β = τ / H`. Copying Earth's `β` or scale heights would make
//! pocket-planet atmospheres ~100× too transparent or too thick.
//! Rayleigh channels use the Earth spectral shape `(0.175, 0.409, 1.0)`
//! (λ⁻⁴, normalised at blue); Mie extinction is grey in v0.3.

use bevy::prelude::*;

use crate::physics::BodyId;

/// Transmittance LUT resolution: x = radius fraction, y = `μ`.
pub const TRANSMITTANCE_WIDTH: usize = 32;
pub const TRANSMITTANCE_HEIGHT: usize = 16;
/// Scattering LUT resolution per component: x = `ν`, y = radius fraction.
pub const SCATTERING_WIDTH: usize = 32;
pub const SCATTERING_HEIGHT: usize = 32;
/// Midpoint-rule steps per transmittance ray.
pub const TRANSMITTANCE_STEPS: usize = 32;
/// Reference illuminance the LUTs are baked for (lux, research §4.1):
/// the combined illuminance at Veyra.
pub const REFERENCE_SUN_INTENSITY_LUX: f64 = 100_000.0;
/// Rayleigh channel shape `(R, G, B)` relative to blue (λ⁻⁴, Earth).
pub const RAYLEIGH_SPECTRAL_SHAPE: [f64; 3] = [0.175, 0.409, 1.0];
/// Representative view/sun cosine folded into the scattering bake.
const REPRESENTATIVE_COSINE: f64 = 0.5;

/// Authored atmosphere for one body (research §4). All lengths in
/// metres. `rayleigh_tau_blue` is the 550 nm / blue-channel vertical
/// optical depth; red and green follow [`RAYLEIGH_SPECTRAL_SHAPE`].
/// `mie_tau` is grey. Coefficients are derived, never authored:
/// `β = τ / H`.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereProfile {
    /// Display/debug name (not a lookup key; key by [`BodyId`]).
    pub name: &'static str,
    /// Planet radius `R_p` in metres.
    pub planet_radius_m: f64,
    /// Atmosphere top altitude above the surface, in metres.
    /// Shell top radius is `planet_radius_m + atmosphere_height_m`.
    pub atmosphere_height_m: f64,
    /// Rayleigh scale height `H_R` in metres.
    pub rayleigh_scale_height_m: f64,
    /// Mie scale height `H_M` in metres.
    pub mie_scale_height_m: f64,
    /// Vertical Rayleigh optical depth, blue channel.
    pub rayleigh_tau_blue: f64,
    /// Vertical Mie optical depth (grey).
    pub mie_tau: f64,
    /// Mie asymmetry parameter `g` in `(-1, 1)`; positive is
    /// forward-scattering.
    pub mie_g: f64,
    /// Reference illuminance the LUTs are baked for (unit-sun scale).
    pub sun_intensity_lux: f64,
}

impl AtmosphereProfile {
    /// Veyra: thin blue rim (research §4 table).
    pub fn veyra() -> Self {
        Self::from_ratios("Veyra", 2.4e5, 0.08, 0.0064, 0.0010, 0.35, 0.08, 0.7)
    }

    /// Ondine: blue ocean world.
    pub fn ondine() -> Self {
        Self::from_ratios("Ondine", 3.0e5, 0.10, 0.0080, 0.0012, 0.45, 0.12, 0.7)
    }

    /// Corvina: hazy gas giant.
    pub fn corvina() -> Self {
        Self::from_ratios("Corvina", 8.0e5, 0.15, 0.0120, 0.0030, 0.15, 0.35, 0.8)
    }

    /// Thalia: pale ice giant.
    pub fn thalia() -> Self {
        Self::from_ratios("Thalia", 6.5e5, 0.12, 0.0100, 0.0025, 0.25, 0.30, 0.8)
    }

    /// Kestrel: dusty desert.
    pub fn kestrel() -> Self {
        Self::from_ratios("Kestrel", 3.5e5, 0.06, 0.0040, 0.0020, 0.15, 0.25, 0.6)
    }

    /// Sirocco: faint cold haze.
    pub fn sirocco() -> Self {
        Self::from_ratios("Sirocco", 4.5e5, 0.10, 0.0080, 0.0010, 0.20, 0.05, 0.7)
    }

    /// Build from `H/R` fractions (research §4 authoring rule), so
    /// pocket planets scale by ratio rather than by Earth absolutes.
    // One parameter per authored atmospheric constant; grouping them
    // into a struct would obscure the authoring table.
    #[allow(clippy::too_many_arguments)]
    pub fn from_ratios(
        name: &'static str,
        planet_radius_m: f64,
        atmosphere_top_over_r: f64,
        rayleigh_h_over_r: f64,
        mie_h_over_r: f64,
        rayleigh_tau_blue: f64,
        mie_tau: f64,
        mie_g: f64,
    ) -> Self {
        Self {
            name,
            planet_radius_m,
            atmosphere_height_m: atmosphere_top_over_r * planet_radius_m,
            rayleigh_scale_height_m: rayleigh_h_over_r * planet_radius_m,
            mie_scale_height_m: mie_h_over_r * planet_radius_m,
            rayleigh_tau_blue,
            mie_tau,
            mie_g,
            sun_intensity_lux: REFERENCE_SUN_INTENSITY_LUX,
        }
    }

    /// Shell top radius `R_top` in metres.
    pub fn top_radius_m(&self) -> f64 {
        self.planet_radius_m + self.atmosphere_height_m
    }

    /// Per-channel Rayleigh vertical optical depth `(R, G, B)`.
    pub fn rayleigh_tau(&self) -> [f64; 3] {
        RAYLEIGH_SPECTRAL_SHAPE.map(|shape| self.rayleigh_tau_blue * shape)
    }

    /// Per-channel Rayleigh extinction coefficient `β_R = τ_R / H_R`
    /// in m⁻¹.
    pub fn rayleigh_beta(&self) -> [f64; 3] {
        self.rayleigh_tau()
            .map(|tau| tau / self.rayleigh_scale_height_m)
    }

    /// Mie extinction coefficient `β_M = τ_M / H_M` in m⁻¹.
    pub fn mie_beta(&self) -> f64 {
        self.mie_tau / self.mie_scale_height_m
    }

    /// True when every field is finite and in its physical range.
    /// [`bake_atmosphere_lut`] never panics on an invalid profile; it
    /// bakes the sanitised copy returned by [`Self::sanitized`].
    pub fn is_valid(&self) -> bool {
        self.planet_radius_m.is_finite()
            && self.planet_radius_m > 0.0
            && self.atmosphere_height_m.is_finite()
            && self.atmosphere_height_m > 0.0
            && self.rayleigh_scale_height_m.is_finite()
            && self.rayleigh_scale_height_m > 0.0
            && self.mie_scale_height_m.is_finite()
            && self.mie_scale_height_m > 0.0
            && self.rayleigh_tau_blue.is_finite()
            && self.rayleigh_tau_blue >= 0.0
            && self.mie_tau.is_finite()
            && self.mie_tau >= 0.0
            && self.mie_g.is_finite()
            && (-1.0..1.0).contains(&self.mie_g)
            && self.sun_intensity_lux.is_finite()
            && self.sun_intensity_lux > 0.0
    }

    /// Clamped copy suitable for baking: non-finite/negative values
    /// fall back to safe defaults, `g` to `(-0.99, 0.99)`.
    pub fn sanitized(&self) -> Self {
        let finite_positive = |value: f64, fallback: f64| {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                fallback
            }
        };
        let finite_non_negative = |value: f64| {
            if value.is_finite() && value >= 0.0 {
                value
            } else {
                0.0
            }
        };
        Self {
            name: self.name,
            planet_radius_m: finite_positive(self.planet_radius_m, 1.0),
            atmosphere_height_m: finite_positive(self.atmosphere_height_m, 1.0),
            rayleigh_scale_height_m: finite_positive(self.rayleigh_scale_height_m, 1.0),
            mie_scale_height_m: finite_positive(self.mie_scale_height_m, 1.0),
            rayleigh_tau_blue: finite_non_negative(self.rayleigh_tau_blue),
            mie_tau: finite_non_negative(self.mie_tau),
            mie_g: if self.mie_g.is_finite() {
                self.mie_g.clamp(-0.99, 0.99)
            } else {
                0.0
            },
            sun_intensity_lux: finite_positive(self.sun_intensity_lux, REFERENCE_SUN_INTENSITY_LUX),
        }
    }
}

/// Runtime scale for a star's contribution: illuminance (lux) at the
/// *planet* divided by the profile's reference (unit-sun) illuminance
/// (research §4.1). Non-positive / non-finite input gives `0.0`.
pub fn sun_radiance_factor(illuminance_lux: f64, profile: &AtmosphereProfile) -> f64 {
    if !illuminance_lux.is_finite() || illuminance_lux <= 0.0 {
        return 0.0;
    }
    let reference = if profile.sun_intensity_lux.is_finite() && profile.sun_intensity_lux > 0.0 {
        profile.sun_intensity_lux
    } else {
        REFERENCE_SUN_INTENSITY_LUX
    };
    illuminance_lux / reference
}

/// Exponential density `exp(-(r - R_p) / H)` at radius `r`. Altitude
/// below the surface clamps to the surface density (1.0); a
/// non-positive scale height yields 0.0.
pub fn density_at(radius_m: f64, planet_radius_m: f64, scale_height_m: f64) -> f64 {
    if !scale_height_m.is_finite() || scale_height_m <= 0.0 {
        return 0.0;
    }
    let altitude = (radius_m - planet_radius_m).max(0.0);
    (-altitude / scale_height_m).exp()
}

/// Beer–Lambert transmittance `exp(-τ)`; negative optical depth
/// clamps to 1.0, non-finite input to 0.0.
pub fn optical_depth_to_transmittance(tau: f64) -> f64 {
    if !tau.is_finite() {
        return 0.0;
    }
    (-tau.max(0.0)).exp()
}

/// Rayleigh phase function `3/(16π) · (1 + cos²θ)` (research §2).
pub fn rayleigh_phase(cos_theta: f64) -> f64 {
    let cos_theta = cos_theta.clamp(-1.0, 1.0);
    3.0 / (16.0 * std::f64::consts::PI) * (1.0 + cos_theta * cos_theta)
}

/// Henyey–Greenstein Mie phase function
/// `3/(8π) · (1-g²)/(1+g²-2g·cosθ)^(3/2)` (research §2). `g` clamps
/// to `(-0.99, 0.99)` so the forward lobe stays finite.
pub fn mie_phase(cos_theta: f64, g: f64) -> f64 {
    let cos_theta = cos_theta.clamp(-1.0, 1.0);
    let g = g.clamp(-0.99, 0.99);
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    // Henyey–Greenstein, normalised so the integral over the sphere is 1:
    // at g -> 0 it is isotropic with value 1/(4π).
    1.0 / (4.0 * std::f64::consts::PI) * (1.0 - g * g) / denom.powf(1.5)
}

/// Baked CPU lookup tables for one [`AtmosphereProfile`].
///
/// Layout (row-major, `index = y * width + x`):
/// * `transmittance`: x = radius fraction `0..=1` (surface → top),
///   y = `μ` in `[-1, 1]` (down → up).
/// * `scattering_rayleigh` / `scattering_mie`: x = `ν` in `[-1, 1]`
///   (back → forward), y = radius fraction `0..=1` (surface → top).
///   Stored separately because the two phase functions are applied
///   per star at runtime (research §2.1).
#[derive(Clone, Debug, PartialEq)]
pub struct AtmosphereLut {
    /// Sanitised profile the tables were baked from.
    pub profile: AtmosphereProfile,
    pub transmittance: Vec<[f32; 3]>,
    pub scattering_rayleigh: Vec<[f32; 3]>,
    pub scattering_mie: Vec<[f32; 3]>,
}

impl AtmosphereLut {
    pub fn transmittance_width() -> usize {
        TRANSMITTANCE_WIDTH
    }
    pub fn transmittance_height() -> usize {
        TRANSMITTANCE_HEIGHT
    }
    pub fn scattering_width() -> usize {
        SCATTERING_WIDTH
    }
    pub fn scattering_height() -> usize {
        SCATTERING_HEIGHT
    }

    fn transmittance_texel(&self, x: usize, y: usize) -> [f32; 3] {
        self.transmittance
            .get(y * TRANSMITTANCE_WIDTH + x)
            .copied()
            .unwrap_or([1.0; 3])
    }

    /// Bilinear transmittance at radius fraction `0..=1` (surface →
    /// top) and `μ` in `[-1, 1]`. Out-of-range inputs clamp.
    pub fn transmittance_at(&self, radius_fraction: f32, mu: f32) -> [f32; 3] {
        let (x, fx) = texel_coord(radius_fraction as f64, TRANSMITTANCE_WIDTH);
        // mu in [-1, 1] -> u in [0, 1] via (mu + 1) / 2.
        let (y, fy) = texel_coord(
            ((mu.clamp(-1.0, 1.0) + 1.0) / 2.0) as f64,
            TRANSMITTANCE_HEIGHT,
        );
        bilinear(
            self.transmittance_texel(x, y),
            self.transmittance_texel((x + 1).min(TRANSMITTANCE_WIDTH - 1), y),
            self.transmittance_texel(x, (y + 1).min(TRANSMITTANCE_HEIGHT - 1)),
            self.transmittance_texel(
                (x + 1).min(TRANSMITTANCE_WIDTH - 1),
                (y + 1).min(TRANSMITTANCE_HEIGHT - 1),
            ),
            fx,
            fy,
        )
    }

    /// Bilinear `(Rayleigh, Mie)` in-scattering at radius fraction
    /// `0..=1` and `ν` in `[-1, 1]` (view↔sun cosine). Baked for a
    /// unit sun; scale by [`sun_radiance_factor`] per star.
    pub fn scattering_at(&self, radius_fraction: f32, nu: f32) -> ([f32; 3], [f32; 3]) {
        let (x, fx) = texel_coord(((nu.clamp(-1.0, 1.0) + 1.0) / 2.0) as f64, SCATTERING_WIDTH);
        let (y, fy) = texel_coord(radius_fraction as f64, SCATTERING_HEIGHT);
        let sample = |table: &Vec<[f32; 3]>| {
            let texel = |x: usize, y: usize| {
                table
                    .get(y * SCATTERING_WIDTH + x)
                    .copied()
                    .unwrap_or([0.0; 3])
            };
            bilinear(
                texel(x, y),
                texel((x + 1).min(SCATTERING_WIDTH - 1), y),
                texel(x, (y + 1).min(SCATTERING_HEIGHT - 1)),
                texel(
                    (x + 1).min(SCATTERING_WIDTH - 1),
                    (y + 1).min(SCATTERING_HEIGHT - 1),
                ),
                fx,
                fy,
            )
        };
        (
            sample(&self.scattering_rayleigh),
            sample(&self.scattering_mie),
        )
    }

    /// Combined (Rayleigh + Mie) in-scattering, convenience wrapper.
    pub fn scattering_total_at(&self, radius_fraction: f32, nu: f32) -> [f32; 3] {
        let (rayleigh, mie) = self.scattering_at(radius_fraction, nu);
        [
            rayleigh[0] + mie[0],
            rayleigh[1] + mie[1],
            rayleigh[2] + mie[2],
        ]
    }
}

/// Maps a normalised coordinate `u` (clamped to `[0, 1]`) to a texel
/// index and fractional offset for bilinear sampling over `width`
/// texels whose centres sit at `u = i / (width - 1)`.
fn texel_coord(u: f64, width: usize) -> (usize, f64) {
    let clamped = u.clamp(0.0, 1.0);
    let scaled = clamped * (width - 1) as f64;
    let index = scaled.floor() as usize;
    let fraction = scaled - index as f64;
    (index.min(width - 1), fraction)
}

fn bilinear(
    c00: [f32; 3],
    c10: [f32; 3],
    c01: [f32; 3],
    c11: [f32; 3],
    fx: f64,
    fy: f64,
) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for channel in 0..3 {
        let top = c00[channel] as f64 * (1.0 - fx) + c10[channel] as f64 * fx;
        let bottom = c01[channel] as f64 * (1.0 - fx) + c11[channel] as f64 * fx;
        out[channel] = (top * (1.0 - fy) + bottom * fy) as f32;
    }
    out
}

/// Bakes the transmittance and scattering tables for `profile` on the
/// CPU. Pure and headless-testable: no Bevy assets, no GPU, no
/// randomness. See the module docs for the approximation.
pub fn bake_atmosphere_lut(profile: &AtmosphereProfile) -> AtmosphereLut {
    let profile = profile.sanitized();
    let mut transmittance = vec![[1.0f32; 3]; TRANSMITTANCE_WIDTH * TRANSMITTANCE_HEIGHT];
    for y in 0..TRANSMITTANCE_HEIGHT {
        let mu = -1.0 + 2.0 * y as f64 / (TRANSMITTANCE_HEIGHT - 1) as f64;
        for x in 0..TRANSMITTANCE_WIDTH {
            let fraction = x as f64 / (TRANSMITTANCE_WIDTH - 1) as f64;
            let radius = profile.planet_radius_m + fraction * profile.atmosphere_height_m;
            transmittance[y * TRANSMITTANCE_WIDTH + x] =
                bake_transmittance_texel(&profile, radius, mu).map(|v| v as f32);
        }
    }

    let mut scattering_rayleigh = vec![[0.0f32; 3]; SCATTERING_WIDTH * SCATTERING_HEIGHT];
    let mut scattering_mie = vec![[0.0f32; 3]; SCATTERING_WIDTH * SCATTERING_HEIGHT];
    for y in 0..SCATTERING_HEIGHT {
        let fraction = y as f64 / (SCATTERING_HEIGHT - 1) as f64;
        let radius = profile.planet_radius_m + fraction * profile.atmosphere_height_m;
        for x in 0..SCATTERING_WIDTH {
            let nu = -1.0 + 2.0 * x as f64 / (SCATTERING_WIDTH - 1) as f64;
            let (rayleigh, mie) = bake_scattering_texel(&profile, radius, nu);
            scattering_rayleigh[y * SCATTERING_WIDTH + x] = rayleigh.map(|v| v as f32);
            scattering_mie[y * SCATTERING_WIDTH + x] = mie.map(|v| v as f32);
        }
    }

    AtmosphereLut {
        profile,
        transmittance,
        scattering_rayleigh,
        scattering_mie,
    }
}

/// Transmittance from the point at `radius` along a ray whose cosine
/// against the local radial direction is `mu`, to the top of the
/// atmosphere (or the planet surface when the ray points into it).
fn bake_transmittance_texel(profile: &AtmosphereProfile, radius: f64, mu: f64) -> [f64; 3] {
    let top = profile.top_radius_m();
    let t_max = ray_exit_distance(radius, mu, top, profile.planet_radius_m);
    if !t_max.is_finite() || t_max <= 0.0 {
        return [1.0; 3];
    }
    let rayleigh_beta = profile.rayleigh_beta();
    let mie_beta = profile.mie_beta();
    let mut tau = [0.0f64; 3];
    let step = t_max / TRANSMITTANCE_STEPS as f64;
    for i in 0..TRANSMITTANCE_STEPS {
        // Midpoint rule: sample density at the segment midpoint.
        let s = (i as f64 + 0.5) * step;
        let r_mid = (radius * radius + s * s + 2.0 * radius * mu * s).sqrt();
        let density_r = density_at(
            r_mid,
            profile.planet_radius_m,
            profile.rayleigh_scale_height_m,
        );
        let density_m = density_at(r_mid, profile.planet_radius_m, profile.mie_scale_height_m);
        for channel in 0..3 {
            tau[channel] += (rayleigh_beta[channel] * density_r + mie_beta * density_m) * step;
        }
    }
    tau.map(optical_depth_to_transmittance)
}

/// Distance along the ray from `radius` (direction cosine `mu` vs the
/// radial direction) to the first boundary: the exit from the sphere
/// of radius `top`, shortened by entry into the planet sphere when
/// the ray points down into it.
fn ray_exit_distance(start_radius: f64, mu: f64, top: f64, planet_radius: f64) -> f64 {
    // Ray: p(s) = (sqrt(1-mu^2), 0, mu) * s from (0, 0, start_radius).
    // |p|^2 = r0^2 + s^2 + 2*r0*mu*s = R^2  ->  s^2 + 2*r0*mu*s + (r0^2 - R^2) = 0.
    let roots = |sphere_radius: f64| -> (f64, f64) {
        let c = start_radius * start_radius - sphere_radius * sphere_radius;
        let discriminant = mu * mu - c;
        if discriminant < 0.0 {
            return (f64::INFINITY, f64::INFINITY);
        }
        let root = discriminant.sqrt();
        (-mu - root, -mu + root)
    };
    let (_, exit_top) = roots(top);
    let (planet_entry, _) = roots(planet_radius);
    if planet_entry > 0.0 && planet_entry < exit_top {
        planet_entry
    } else {
        exit_top
    }
}

/// In-scattering at `radius` for view↔sun cosine `nu`, for a unit sun.
/// Representative `μ = μ_s = 0.5` geometry (module docs): sun/view
/// transmittance uses the vertical optical depth from `radius`
/// divided by [`REPRESENTATIVE_COSINE`].
fn bake_scattering_texel(
    profile: &AtmosphereProfile,
    radius: f64,
    nu: f64,
) -> ([f64; 3], [f64; 3]) {
    let density_r = density_at(
        radius,
        profile.planet_radius_m,
        profile.rayleigh_scale_height_m,
    );
    let density_m = density_at(radius, profile.planet_radius_m, profile.mie_scale_height_m);
    // Vertical optical depth from this radius to the top:
    // integral of beta * exp(-(r'-Rp)/H) dr' = beta * H * density(r)
    // = tau * density(r).
    let rayleigh_tau = profile.rayleigh_tau();
    let extinction_vertical: [f64; 3] = [
        rayleigh_tau[0] * density_r + profile.mie_tau * density_m,
        rayleigh_tau[1] * density_r + profile.mie_tau * density_m,
        rayleigh_tau[2] * density_r + profile.mie_tau * density_m,
    ];
    let angled = |tau_vertical: f64| tau_vertical / REPRESENTATIVE_COSINE;
    let mut rayleigh = [0.0f64; 3];
    let mut mie = [0.0f64; 3];
    // Representative path length through the atmosphere layer.
    let path = profile.atmosphere_height_m;
    let phase_r = rayleigh_phase(nu);
    let phase_m = mie_phase(nu, profile.mie_g);
    for channel in 0..3 {
        let t = optical_depth_to_transmittance(angled(extinction_vertical[channel]));
        rayleigh[channel] = profile.rayleigh_beta()[channel] * density_r * phase_r * t * t * path;
        mie[channel] = profile.mie_beta() * density_m * phase_m * t * t * path;
    }
    (rayleigh, mie)
}

/// Component marking a shell entity as the atmosphere halo for one
/// physics body. The entity itself (unit icosphere scaled to
/// [`AtmosphereShell::top_radius_m`], `NotShadowCaster`/
/// `NotShadowReceiver`, transparent additive material) is spawned by
/// future wiring in `body_render` — this component only carries the
/// identity and geometry the shader/material layer needs.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereShell {
    pub body_id: BodyId,
    /// Planet surface radius in metres.
    pub planet_radius_m: f32,
    /// Atmosphere top radius (`planet_radius + atmosphere_height`).
    pub top_radius_m: f32,
    /// Authored profile used to bake the LUTs.
    pub profile: AtmosphereProfile,
}

impl AtmosphereShell {
    pub fn new(body_id: BodyId, profile: AtmosphereProfile) -> Self {
        Self {
            body_id,
            planet_radius_m: profile.planet_radius_m as f32,
            top_radius_m: profile.top_radius_m() as f32,
            profile,
        }
    }
}

/// Atmosphere profiles keyed by [`BodyId`], populated by the game
/// layer from system data — never derived from an id hash (research
/// §4). Lookup is by id only.
#[derive(Resource, Clone, Debug, Default)]
pub struct AtmosphereProfiles {
    by_id: std::collections::HashMap<BodyId, AtmosphereProfile>,
}

impl AtmosphereProfiles {
    pub fn insert(&mut self, id: BodyId, profile: AtmosphereProfile) {
        self.by_id.insert(id, profile);
    }

    pub fn get(&self, id: BodyId) -> Option<&AtmosphereProfile> {
        self.by_id.get(&id)
    }

    pub fn remove(&mut self, id: BodyId) -> Option<AtmosphereProfile> {
        self.by_id.remove(&id)
    }
}

/// Skeleton plugin: registers the [`AtmosphereProfiles`] resource
/// only. Deliberately no systems yet — spawning shell entities,
/// building the custom additive material, uploading baked LUTs as
/// textures, and per-star `sun_radiance` uniforms are follow-up work
/// (research §3/§5) owned by the orchestrator's wiring pass. Adding
/// this plugin today must not change any rendered output.
pub struct AtmospherePlugin;

impl Plugin for AtmospherePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AtmosphereProfiles>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lut() -> AtmosphereLut {
        bake_atmosphere_lut(&AtmosphereProfile::veyra())
    }

    #[test]
    fn lut_dimensions_match_constants() {
        let atmosphere = lut();
        assert_eq!(TRANSMITTANCE_WIDTH, 32);
        assert_eq!(TRANSMITTANCE_HEIGHT, 16);
        assert_eq!(SCATTERING_WIDTH, 32);
        assert_eq!(SCATTERING_HEIGHT, 32);
        assert_eq!(
            atmosphere.transmittance.len(),
            TRANSMITTANCE_WIDTH * TRANSMITTANCE_HEIGHT
        );
        assert_eq!(
            atmosphere.scattering_rayleigh.len(),
            SCATTERING_WIDTH * SCATTERING_HEIGHT
        );
        assert_eq!(
            atmosphere.scattering_mie.len(),
            SCATTERING_WIDTH * SCATTERING_HEIGHT
        );
        assert_eq!(AtmosphereLut::transmittance_width(), 32);
        assert_eq!(AtmosphereLut::transmittance_height(), 16);
        assert_eq!(AtmosphereLut::scattering_width(), 32);
        assert_eq!(AtmosphereLut::scattering_height(), 32);
    }

    #[test]
    fn beta_is_tau_over_h() {
        let profile =
            AtmosphereProfile::from_ratios("test", 1.0e5, 0.1, 0.01, 0.002, 0.4, 0.2, 0.7);
        assert_eq!(profile.rayleigh_scale_height_m, 1.0e3);
        assert_eq!(profile.mie_scale_height_m, 200.0);
        // Blue channel: tau / H = 0.4 / 1000.
        assert!((profile.rayleigh_beta()[2] - 0.4e-3).abs() < 1e-12);
        assert!((profile.rayleigh_beta()[0] - 0.4e-3 * 0.175).abs() < 1e-15);
        assert!((profile.mie_beta() - 0.2 / 200.0).abs() < 1e-12);
        // Spectral shape ratios (research §4).
        assert!((profile.rayleigh_tau()[0] / profile.rayleigh_tau()[2] - 0.175).abs() < 1e-12);
        assert!((profile.rayleigh_tau()[1] / profile.rayleigh_tau()[2] - 0.409).abs() < 1e-12);
    }

    #[test]
    fn presets_match_research_table_ratios() {
        // (name, R, H_atm/R, H_R/R, H_M/R, tau_R, tau_M, g)
        for (profile, r, top, hr, hm, tau_r, tau_m, g) in [
            (
                AtmosphereProfile::veyra(),
                2.4e5,
                0.08,
                0.0064,
                0.0010,
                0.35,
                0.08,
                0.7,
            ),
            (
                AtmosphereProfile::ondine(),
                3.0e5,
                0.10,
                0.0080,
                0.0012,
                0.45,
                0.12,
                0.7,
            ),
            (
                AtmosphereProfile::corvina(),
                8.0e5,
                0.15,
                0.0120,
                0.0030,
                0.15,
                0.35,
                0.8,
            ),
            (
                AtmosphereProfile::thalia(),
                6.5e5,
                0.12,
                0.0100,
                0.0025,
                0.25,
                0.30,
                0.8,
            ),
            (
                AtmosphereProfile::kestrel(),
                3.5e5,
                0.06,
                0.0040,
                0.0020,
                0.15,
                0.25,
                0.6,
            ),
            (
                AtmosphereProfile::sirocco(),
                4.5e5,
                0.10,
                0.0080,
                0.0010,
                0.20,
                0.05,
                0.7,
            ),
        ] {
            assert_eq!(profile.planet_radius_m, r);
            assert!(
                (profile.atmosphere_height_m / r - top).abs() < 1e-12,
                "{} top",
                profile.name
            );
            assert!(
                (profile.rayleigh_scale_height_m / r - hr).abs() < 1e-12,
                "{} H_R",
                profile.name
            );
            assert!(
                (profile.mie_scale_height_m / r - hm).abs() < 1e-12,
                "{} H_M",
                profile.name
            );
            assert_eq!(profile.rayleigh_tau_blue, tau_r);
            assert_eq!(profile.mie_tau, tau_m);
            assert_eq!(profile.mie_g, g);
            assert!(profile.is_valid(), "{} must be valid", profile.name);
            assert_eq!(profile.top_radius_m(), r + profile.atmosphere_height_m);
        }
    }

    #[test]
    fn transmittance_decreases_with_optical_depth() {
        // Pure helper: strictly decreasing in tau, exp(-tau) exactly.
        let mut previous = f64::INFINITY;
        for tau in [0.0, 0.1, 0.5, 1.0, 2.0, 5.0, 20.0] {
            let t = optical_depth_to_transmittance(tau);
            assert!((t - (-tau).exp()).abs() < 1e-12, "tau {tau}: {t}");
            assert!(t < previous, "tau {tau}: {t} not below {previous}");
            previous = t;
        }
        assert_eq!(optical_depth_to_transmittance(0.0), 1.0);
        assert_eq!(optical_depth_to_transmittance(-1.0), 1.0);
        assert_eq!(optical_depth_to_transmittance(f64::NAN), 0.0);
    }

    #[test]
    fn baked_transmittance_upward_and_thin_at_top() {
        let atmosphere = lut();
        // Same altitude, upward ray (mu=1, short path) is clearer
        // than a horizontal ray (mu=0, longest path).
        let mid_up = atmosphere.transmittance_at(0.5, 1.0);
        let mid_horizontal = atmosphere.transmittance_at(0.5, 0.0);
        for channel in 0..3 {
            assert!(
                mid_up[channel] > mid_horizontal[channel],
                "channel {channel}: up {} vs horizontal {}",
                mid_up[channel],
                mid_horizontal[channel]
            );
            assert!(
                (0.0..=1.0).contains(&mid_up[channel]),
                "transmittance out of range: {}",
                mid_up[channel]
            );
        }
        // Upward from the surface (dense, long column) is more
        // extinguished than upward from near the top.
        let surface_up = atmosphere.transmittance_at(0.0, 1.0);
        let top_up = atmosphere.transmittance_at(1.0, 1.0);
        for channel in 0..3 {
            assert!(
                top_up[channel] > surface_up[channel],
                "channel {channel}: top {} vs surface {}",
                top_up[channel],
                surface_up[channel]
            );
        }
        // Blue (largest tau) is extinguished most at the surface.
        assert!(surface_up[2] < surface_up[1] && surface_up[1] < surface_up[0]);
    }

    #[test]
    fn mie_phase_peaks_forward_and_rayleigh_is_symmetric() {
        // Forward (nu=+1) >> backscatter (nu=-1) >> perpendicular.
        assert!(mie_phase(1.0, 0.7) > mie_phase(0.0, 0.7));
        assert!(mie_phase(0.0, 0.7) > mie_phase(-1.0, 0.7));
        assert!(
            mie_phase(1.0, 0.8) / mie_phase(-1.0, 0.8) > 20.0,
            "g=0.8 forward/back ratio {} (research §5: ~27x)",
            mie_phase(1.0, 0.8) / mie_phase(-1.0, 0.8)
        );
        // g -> 0 is isotropic: 1/(4*pi).
        assert!((mie_phase(0.5, 0.0) - 1.0 / (4.0 * std::f64::consts::PI)).abs() < 1e-12);
        // Rayleigh: symmetric, maximal at both poles.
        assert!((rayleigh_phase(1.0) - rayleigh_phase(-1.0)).abs() < 1e-12);
        assert!(rayleigh_phase(1.0) > rayleigh_phase(0.0));
        assert!((rayleigh_phase(1.0) - 3.0 / (8.0 * std::f64::consts::PI)).abs() < 1e-12);
    }

    #[test]
    fn baked_scattering_peaks_at_forward_angles_for_mie() {
        let atmosphere = lut();
        // At the surface row (fraction 0), the Mie texel at nu=+1
        // (x = last) must dominate nu=-1 (x = first) and nu=0.
        let (_, mie_forward) = atmosphere.scattering_at(0.0, 1.0);
        let (_, mie_mid) = atmosphere.scattering_at(0.0, 0.0);
        let (_, mie_back) = atmosphere.scattering_at(0.0, -1.0);
        for channel in 0..3 {
            assert!(
                mie_forward[channel] > mie_mid[channel],
                "channel {channel}: forward {} vs mid {}",
                mie_forward[channel],
                mie_mid[channel]
            );
            assert!(
                mie_forward[channel] > mie_back[channel],
                "channel {channel}: forward {} vs back {}",
                mie_forward[channel],
                mie_back[channel]
            );
        }
        // Mie forward lobe exceeds its backscatter by a large factor
        // at the surface.
        assert!(mie_forward[2] > 10.0 * mie_back[2].max(f32::EPSILON));
        // Rayleigh is symmetric in nu.
        let (rayleigh_forward, _) = atmosphere.scattering_at(0.0, 1.0);
        let (rayleigh_back, _) = atmosphere.scattering_at(0.0, -1.0);
        for channel in 0..3 {
            assert!(
                (rayleigh_forward[channel] - rayleigh_back[channel]).abs()
                    < 1e-6 * rayleigh_forward[channel].max(1e-6),
                "channel {channel}: Rayleigh should be nu-symmetric"
            );
        }
        // Higher altitude (thinner air) scatters less than the surface.
        let (_, mie_top) = atmosphere.scattering_at(1.0, 1.0);
        assert!(mie_top[2] < mie_forward[2]);
    }

    #[test]
    fn density_decays_with_altitude() {
        assert_eq!(density_at(1.0e5, 1.0e5, 1.0e3), 1.0);
        assert!(
            (density_at(1.0e5 + 1.0e3, 1.0e5, 1.0e3) - std::f64::consts::E.recip()).abs() < 1e-12
        );
        assert!(
            density_at(5.0e4, 1.0e5, 1.0e3) == 1.0,
            "below surface clamps"
        );
        assert_eq!(density_at(1.0e5, 1.0e5, 0.0), 0.0);
    }

    #[test]
    fn sun_radiance_factor_normalises_to_reference() {
        let profile = AtmosphereProfile::veyra();
        assert_eq!(sun_radiance_factor(100_000.0, &profile), 1.0);
        // Research §4.1 reference values at 3.0e8 m.
        assert!((sun_radiance_factor(83_333.0, &profile) - 0.83333).abs() < 1e-4);
        assert!((sun_radiance_factor(16_667.0, &profile) - 0.16667).abs() < 1e-4);
        assert_eq!(sun_radiance_factor(0.0, &profile), 0.0);
        assert_eq!(sun_radiance_factor(f64::NAN, &profile), 0.0);
    }

    #[test]
    fn shell_component_derives_top_radius() {
        let profile = AtmosphereProfile::veyra();
        let shell = AtmosphereShell::new(BodyId(7), profile);
        assert_eq!(shell.body_id, BodyId(7));
        assert_eq!(shell.planet_radius_m, profile.planet_radius_m as f32);
        assert_eq!(shell.top_radius_m, profile.top_radius_m() as f32);
        assert_eq!(shell.profile, profile);
    }

    #[test]
    fn invalid_profiles_sanitise_instead_of_panicking() {
        let mut bad = AtmosphereProfile::veyra();
        bad.mie_g = 1.5;
        bad.rayleigh_tau_blue = -1.0;
        bad.sun_intensity_lux = 0.0;
        assert!(!bad.is_valid());
        let atmosphere = bake_atmosphere_lut(&bad);
        assert!(atmosphere.profile.is_valid());
        assert_eq!(atmosphere.transmittance.len(), 32 * 16);
        assert!(
            atmosphere
                .transmittance
                .iter()
                .all(|t| t.iter().all(|v| v.is_finite()))
        );
    }

    #[test]
    fn plugin_registers_profiles_resource_only() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(AtmospherePlugin);
        app.update();
        assert!(app.world().contains_resource::<AtmosphereProfiles>());
        // No shell entities / systems: the skeleton must be inert.
        let count = app
            .world_mut()
            .query::<&AtmosphereShell>()
            .iter(app.world())
            .count();
        assert_eq!(count, 0);
    }
}
