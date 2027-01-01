//! Temperature-driven star profiles: pure data and pure functions.
//!
//! Colour and luminosity are derived from one physical parameter —
//! effective temperature `T` — plus the star's radius, following
//! `docs/research/star-photometry.md` and `docs/lighting-spec.md` §2.
//! No Bevy / engine types are used, so this module can be unit-tested
//! headless (and, until it is registered in `main.rs`, standalone via
//! `rustc --edition 2024 --test star_profiles.rs`).
//!
//! # Colour: Tanner Helland approximation
//!
//! [`helland_srgb`] implements Tanner Helland's piecewise fit to
//! blackbody colour (research §2.1), valid 1000–40000 K, with the
//! white point at ≈6500–6600 K (not 5800 K). It is a photo-editor
//! approximation, not a Planck/CIE integration; the research doc
//! recommends a Planck → CIE XYZ evaluation for the final switch and
//! keeps Helland as the cross-check oracle. Helland saturates (blue
//! pinned at 255 above 6600 K, red pinned at 255 below it), so hot-end
//! discrimination comes only from the red/green falloff.
//!
//! [`StarProfile::color_linear_normalized`] converts the Helland sRGB
//! triple to linear sRGB and normalises the maximum channel to 1.0, as
//! required for a `DirectionalLight.color` multiplier (research §4.1):
//! an unnormalised colour would silently rescale the lux calibration.
//!
//! # Luminosity: Stefan–Boltzmann, anchored relatively
//!
//! [`StarProfile::from_temperature`] scales the bolometric
//! `L ∝ R²T⁴` law *relatively*, anchored to Astraea's authored
//! presentation intensity (7.5e21 cd at 8500 K, 6.0e6 m — lighting-spec
//! §2.2). Absolute Stefan–Boltzmann photometry (`K(T) · L / 4π`) is
//! ~170× too bright at demo scale (research §3: Astraea would be
//! ≈1.3e24 cd), so it must never reach the light rig directly; the
//! absolute wattage is still available as
//! [`bolometric_luminosity_w`] for scale reference.
//!
//! The uncompressed scaling preserves the physical 59:1 Astraea:Vesper
//! bolometric ratio, which makes Vesper ~12× dimmer than authored.
//! [`StarProfile::from_temperature_compressed`] implements the
//! research §4.2 presentation compression (`ratio^p`, `p = 0.35`, with
//! the indicative `K(T)` luminous-efficacy table) for the Phase-2
//! single-parameter authoring option; the presets below deliberately
//! use the uncompressed constructor so the `T⁴R²` scaling is exact.
//!
//! # Disc emissive peak
//!
//! [`StarProfile::disc_peak`] / [`StarProfile::disc_emissive_linear`]
//! follow research §4.3: the disc chromaticity is the Helland colour,
//! but the HDR peak is a gentle `clamp(2.0e5 · (T/5800)^0.5,
//! 1.4e5, 2.8e5)`, *not* `T⁴` — a `T⁴` peak would push the hot star
//! into ACES white-out and drop the cool star below the bloom
//! threshold at fixed EV15.
//!
//! # Vesper temperature — correction to the task brief
//!
//! The brief suggested "Vesper ~3200 K". Neither `docs/demo-system.md`
//! nor `crates/stellar-demo/src/system.rs` states any star temperature
//! (both confirm only the radii: Astraea 6.0e6 m, Vesper 3.2e6 m).
//! Every other source agrees on **4200 K** (lighting-spec §2.2,
//! star-photometry §0/§6, ADR-0005, research/scanning.md), so
//! [`StarProfile::vesper`] uses 4200 K. Note the research doc's §6
//! finding that the *authored* Vesper colour actually matches Helland
//! at ≈3400–3600 K — i.e. the current orange identity is exaggerated
//! ~800 K colder than the stated temperature. Accepting honest 4200 K
//! makes Vesper palely peach; lowering it to ≈3600 K would preserve
//! the orange identity (research §6 option (b)). That is a content
//! decision for the wiring phase, not silently made here.

use std::fmt::Write as _;

/// Stefan–Boltzmann constant, W m⁻² K⁻⁴ (research §3).
pub const STEFAN_BOLTZMANN_CONSTANT: f64 = 5.670374419e-8;

/// Anchor for the relative Stefan–Boltzmann scaling: Astraea as
/// authored in lighting-spec §2.2. Other stars scale as
/// `(R/R_a)² · (T/T_a)⁴` from this intensity.
pub const ASTRAEA_ANCHOR_TEMPERATURE_K: f64 = 8500.0;
pub const ASTRAEA_ANCHOR_RADIUS_M: f64 = 6.0e6;
pub const ASTRAEA_ANCHOR_LUMINOUS_INTENSITY_CD: f64 = 7.5e21;

/// Fallback temperature for unprofiled stars (lighting-spec §2.1).
pub const FALLBACK_TEMPERATURE_K: f64 = 5800.0;

/// Presentation compression exponent for
/// [`StarProfile::from_temperature_compressed`] (research §4.2).
/// `p = 0.35` maps the physical ~59–115:1 ratio to roughly the authored
/// 5:1 without hand-authoring intensities.
pub const LUMINOSITY_COMPRESSION_EXPONENT: f64 = 0.35;

/// Indicative luminous efficacy of radiation `K(T)`, lm/W, sampled from
/// the research §5 ladder. Linearly interpolated; flat outside the
/// tabulated 3000–12000 K range. Values are ±~5 lm/W (research §3 —
/// regenerate from the full CIE `V(λ)` table before shipping).
const LUMINOUS_EFFICACY_TABLE: &[(f64, f64)] = &[
    (3000.0, 21.0),
    (3500.0, 38.0),
    (4000.0, 55.0),
    (4500.0, 72.0),
    (5000.0, 85.0),
    (5500.0, 96.0),
    (5800.0, 101.0),
    (6000.0, 104.0),
    (6500.0, 110.0),
    (7000.0, 114.0),
    (7500.0, 117.0),
    (8000.0, 120.0),
    (8500.0, 121.0),
    (9000.0, 123.0),
    (10_000.0, 124.0),
    (11_000.0, 124.0),
    (12_000.0, 124.0),
];

/// A star described by effective temperature and radius only. Colour
/// and disc emissive are derived on demand from `temperature_k`;
/// `luminosity_cd` is the (presentation-anchored) luminous intensity
/// derived at construction.
#[derive(Clone, Debug, PartialEq)]
pub struct StarProfile {
    pub name: String,
    pub temperature_k: f64,
    pub radius_m: f64,
    pub luminosity_cd: f64,
}

impl StarProfile {
    /// Build a profile from temperature and radius, deriving colour via
    /// Helland (on demand, see [`StarProfile::color_srgb`]) and
    /// luminosity via relative Stefan–Boltzmann scaling anchored to
    /// Astraea (`luminosity_cd = 7.5e21 · (R/6.0e6)² · (T/8500)⁴`).
    ///
    /// # Panics
    ///
    /// Panics if `temperature_k` or `radius_m` is non-finite or
    /// non-positive — a star with no physical temperature/radius is a
    /// programming error, not data to clamp silently.
    pub fn from_temperature(name: impl Into<String>, temperature_k: f64, radius_m: f64) -> Self {
        assert!(
            temperature_k.is_finite() && temperature_k > 0.0,
            "temperature_k must be finite and positive, got {temperature_k}"
        );
        assert!(
            radius_m.is_finite() && radius_m > 0.0,
            "radius_m must be finite and positive, got {radius_m}"
        );
        let luminosity_cd = ASTRAEA_ANCHOR_LUMINOUS_INTENSITY_CD
            * (radius_m / ASTRAEA_ANCHOR_RADIUS_M).powi(2)
            * (temperature_k / ASTRAEA_ANCHOR_TEMPERATURE_K).powf(4.0);
        Self {
            name: name.into(),
            temperature_k,
            radius_m,
            luminosity_cd,
        }
    }

    /// Like [`StarProfile::from_temperature`], but with the research
    /// §4.2 presentation compression applied to the physical ratio:
    /// `I_v = I_a · [(R/R_a)² (T/T_a)⁴ · K(T)/K(T_a)]^p` with
    /// `p = [`LUMINOSITY_COMPRESSION_EXPONENT`]` and the indicative
    /// `K(T)` table. Astraea reproduces its anchor exactly; Vesper
    /// lands near the authored 1.5e21 cd instead of the strict-physics
    /// 1.27e20 cd. This is the Phase-2 option — do not use it where
    /// exact `T⁴R²` scaling is required.
    ///
    /// # Panics
    ///
    /// Same as [`StarProfile::from_temperature`].
    pub fn from_temperature_compressed(
        name: impl Into<String>,
        temperature_k: f64,
        radius_m: f64,
    ) -> Self {
        let mut profile = Self::from_temperature(name, temperature_k, radius_m);
        let physical_ratio = (radius_m / ASTRAEA_ANCHOR_RADIUS_M).powi(2)
            * (temperature_k / ASTRAEA_ANCHOR_TEMPERATURE_K).powf(4.0)
            * (luminous_efficacy_lm_per_w(temperature_k)
                / luminous_efficacy_lm_per_w(ASTRAEA_ANCHOR_TEMPERATURE_K));
        profile.luminosity_cd = ASTRAEA_ANCHOR_LUMINOUS_INTENSITY_CD
            * physical_ratio.powf(LUMINOSITY_COMPRESSION_EXPONENT);
        profile
    }

    /// Astraea, the hot dominant star: 8500 K, 6.0e6 m
    /// (lighting-spec §2.2; radius confirmed in `system.rs` `STARS`).
    /// Its luminosity is exactly the 7.5e21 cd anchor.
    pub fn astraea() -> Self {
        Self::from_temperature(
            "Astraea",
            ASTRAEA_ANCHOR_TEMPERATURE_K,
            ASTRAEA_ANCHOR_RADIUS_M,
        )
    }

    /// Vesper, the cool companion: **4200 K**, 3.2e6 m. The radius is
    /// confirmed in `system.rs` `STARS` / `docs/demo-system.md`; the
    /// temperature is the documented value from lighting-spec §2.2 —
    /// see the module docs for why this is not the brief's ~3200 K.
    /// Uncompressed luminosity is the physical 59:1 ratio
    /// (≈1.27e20 cd), not the authored 1.5e21 cd; use
    /// [`StarProfile::from_temperature_compressed`] for the Phase-2
    /// presentation value.
    pub fn vesper() -> Self {
        Self::from_temperature("Vesper", 4200.0, 3.2e6)
    }

    /// Temperature-derived replacement for the unprofiled-star
    /// fallback: 5800 K at the given radius (lighting-spec §2.1,
    /// research §7 acceptance `fallback_matches_temperature_derivation`).
    /// Note this does *not* reproduce the current
    /// `StarLightProfile::fallback` intensity (`7.5e21·(R/6.0e6)²`,
    /// temperature-independent) — it is the derived profile the
    /// research doc asks the fallback to become.
    pub fn fallback(radius_m: f64) -> Self {
        Self::from_temperature("fallback", FALLBACK_TEMPERATURE_K, radius_m)
    }

    /// Helland sRGB triple for this star's temperature.
    pub fn color_srgb(&self) -> [u8; 3] {
        helland_srgb(self.temperature_k)
    }

    /// Linear sRGB colour, normalised so the maximum channel is 1.0 —
    /// the form a `DirectionalLight.color` multiplier must take
    /// (research §4.1). Use for both light colour and, scaled by
    /// [`StarProfile::disc_peak`], disc emissive chromaticity.
    pub fn color_linear_normalized(&self) -> (f32, f32, f32) {
        let [r, g, b] = self.color_srgb();
        let (r, g, b) = (
            srgb_byte_to_linear(r),
            srgb_byte_to_linear(g),
            srgb_byte_to_linear(b),
        );
        let max = r.max(g).max(b);
        if max > 0.0 {
            (r / max, g / max, b / max)
        } else {
            (r, g, b)
        }
    }

    /// HDR disc emissive peak (maximum channel, pre-exposure):
    /// `clamp(2.0e5 · (T/5800)^0.5, 1.4e5, 2.8e5)` (research §4.3).
    /// Deliberately *not* derived from `T⁴` or `luminosity_cd`.
    pub fn disc_peak(&self) -> f64 {
        (2.0e5 * (self.temperature_k / FALLBACK_TEMPERATURE_K).sqrt()).clamp(1.4e5, 2.8e5)
    }

    /// HDR linear disc emissive: normalised Helland chromaticity
    /// scaled by [`StarProfile::disc_peak`].
    pub fn disc_emissive_linear(&self) -> (f32, f32, f32) {
        let (r, g, b) = self.color_linear_normalized();
        let peak = self.disc_peak() as f32;
        (r * peak, g * peak, b * peak)
    }
}

/// Tanner Helland's blackbody-to-sRGB approximation (research §2.1).
/// Input is clamped to the fit's valid 1000–40000 K range; each channel
/// is clamped to `[0, 255]` and rounded.
pub fn helland_srgb(temperature_k: f64) -> [u8; 3] {
    let t = temperature_k.clamp(1000.0, 40_000.0) / 100.0;
    let r = if t <= 66.0 {
        255.0
    } else {
        329.698727446 * (t - 60.0).powf(-0.1332047592)
    };
    let g = if t <= 66.0 {
        99.4708025861 * t.ln() - 161.1195681661
    } else {
        288.1221695283 * (t - 60.0).powf(-0.0755148492)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.5177312231 * (t - 10.0).ln() - 305.0447927307
    };
    [
        clamp_round_byte(r),
        clamp_round_byte(g),
        clamp_round_byte(b),
    ]
}

/// Bolometric luminosity of a spherical blackbody, `4πR²σT⁴`, in watts
/// (research §3). Absolute scale only — do not convert directly to
/// candela for the light rig (see module docs).
pub fn bolometric_luminosity_w(radius_m: f64, temperature_k: f64) -> f64 {
    4.0 * std::f64::consts::PI
        * radius_m
        * radius_m
        * STEFAN_BOLTZMANN_CONSTANT
        * temperature_k.powi(4)
}

/// Indicative luminous efficacy of radiation `K(T)` in lm/W, linearly
/// interpolated over the research §5 table; flat outside 3000–12000 K.
pub fn luminous_efficacy_lm_per_w(temperature_k: f64) -> f64 {
    let first = LUMINOUS_EFFICACY_TABLE[0];
    let last = LUMINOUS_EFFICACY_TABLE[LUMINOUS_EFFICACY_TABLE.len() - 1];
    if temperature_k <= first.0 {
        return first.1;
    }
    if temperature_k >= last.0 {
        return last.1;
    }
    for window in LUMINOUS_EFFICACY_TABLE.windows(2) {
        let (t0, k0) = window[0];
        let (t1, k1) = window[1];
        if temperature_k <= t1 {
            let frac = (temperature_k - t0) / (t1 - t0);
            return k0 + frac * (k1 - k0);
        }
    }
    last.1
}

/// The research §5 temperature ladder (3000–12000 K, including the
/// 4200 K Vesper and 5800 K fallback rows), as profiles at the anchor
/// radius 6.0e6 m so luminosity is directly comparable along the
/// ladder. Names are the temperature in kelvin, e.g. `"8500 K"`.
pub fn temperature_ladder() -> Vec<StarProfile> {
    TEMPERATURE_LADDER_K
        .iter()
        .map(|&temperature_k| {
            let mut name = String::new();
            // f64 Display prints "8500" for integral values.
            let _ = write!(name, "{temperature_k} K");
            StarProfile::from_temperature(name, temperature_k, ASTRAEA_ANCHOR_RADIUS_M)
        })
        .collect()
}

/// Temperatures of the research §5 ladder, in kelvin.
pub const TEMPERATURE_LADDER_K: [f64; 18] = [
    3000.0, 3500.0, 4000.0, 4200.0, 4500.0, 5000.0, 5500.0, 5800.0, 6000.0, 6500.0, 7000.0, 7500.0,
    8000.0, 8500.0, 9000.0, 10_000.0, 11_000.0, 12_000.0,
];

fn clamp_round_byte(value: f64) -> u8 {
    value.clamp(0.0, 255.0).round() as u8
}

/// sRGB electro-optical transfer function, one channel (byte → linear).
fn srgb_byte_to_linear(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_err(actual: f64, expected: f64) -> f64 {
        (actual - expected).abs() / expected.abs()
    }

    fn assert_helland(temperature_k: f64, expected: [u8; 3]) {
        let actual = helland_srgb(temperature_k);
        for (channel, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (*a as i32 - *e as i32).abs() <= 2,
                "Helland at {temperature_k} K channel {channel}: got {a}, expected {e} ±2"
            );
        }
    }

    // --- Helland values against the research §5 table -------------------

    #[test]
    fn helland_matches_research_table_3000k() {
        assert_helland(3000.0, [255, 177, 110]);
    }

    #[test]
    fn helland_matches_research_table_5800k() {
        assert_helland(5800.0, [255, 243, 231]);
    }

    #[test]
    fn helland_matches_research_table_6500k() {
        assert_helland(6500.0, [255, 254, 250]);
    }

    #[test]
    fn helland_matches_research_table_8500k() {
        assert_helland(8500.0, [215, 226, 255]);
    }

    #[test]
    fn helland_matches_research_table_12000k() {
        assert_helland(12000.0, [191, 211, 255]);
    }

    // --- Colour monotonicity with temperature ----------------------------

    #[test]
    fn color_monotonic_with_temperature() {
        let ladder = temperature_ladder();
        assert_eq!(ladder.len(), TEMPERATURE_LADDER_K.len());
        for window in ladder.windows(2) {
            let (cool, hot) = (&window[0], &window[1]);
            assert!(hot.temperature_k > cool.temperature_k);
            let [cr, cg, cb] = cool.color_srgb();
            let [hr, hg, hb] = hot.color_srgb();
            assert!(hr <= cr, "red must not increase with T: {cr} -> {hr}");
            assert!(hb >= cb, "blue must not decrease with T: {cb} -> {hb}");
            // The red/blue ratio is the hue axis: strictly falling
            // from red-led (cool) to blue-led (hot).
            assert!(
                f64::from(hr) / f64::from(hb) < f64::from(cr) / f64::from(cb),
                "R/B ratio must strictly decrease: {cool:?} -> {hot:?}"
            );
            let _ = (cg, hg); // green rises then falls; not monotonic.
        }
    }

    #[test]
    fn color_endpoints_and_white_point() {
        // Cool star is red-led, hot star blue-led, ~6500 K is near-neutral.
        let cool = StarProfile::from_temperature("cool", 3000.0, 1.0);
        let hot = StarProfile::from_temperature("hot", 12_000.0, 1.0);
        let white = StarProfile::from_temperature("white", 6500.0, 1.0);
        assert!(cool.color_srgb()[0] > cool.color_srgb()[2]);
        assert!(hot.color_srgb()[2] > hot.color_srgb()[0]);
        let (r, g, b) = white.color_linear_normalized();
        assert!((r - 1.0).abs() < f32::EPSILON);
        assert!((g - 1.0).abs() < 0.05, "6500 K green near white: {g}");
        assert!((b - 1.0).abs() < 0.05, "6500 K blue near white: {b}");
        // Linear normalisation always pins the max channel to 1.
        for profile in temperature_ladder() {
            let (r, g, b) = profile.color_linear_normalized();
            assert!((r.max(g).max(b) - 1.0).abs() < f32::EPSILON);
        }
    }

    // --- Luminosity: Stefan–Boltzmann scaling ---------------------------

    #[test]
    fn luminosity_scales_with_t4() {
        let base = StarProfile::from_temperature("base", 5800.0, 1.0e6);
        let doubled = StarProfile::from_temperature("doubled", 11_600.0, 1.0e6);
        assert!(
            rel_err(doubled.luminosity_cd, base.luminosity_cd * 16.0) < 1e-12,
            "doubling T must multiply luminosity by 2^4 = 16"
        );
        // Anchor check: Astraea reproduces its authored intensity exactly.
        assert_eq!(
            StarProfile::astraea().luminosity_cd,
            ASTRAEA_ANCHOR_LUMINOUS_INTENSITY_CD
        );
    }

    #[test]
    fn luminosity_scales_with_r2() {
        let base = StarProfile::from_temperature("base", 5800.0, 1.0e6);
        let doubled = StarProfile::from_temperature("doubled", 5800.0, 2.0e6);
        assert!(
            rel_err(doubled.luminosity_cd, base.luminosity_cd * 4.0) < 1e-12,
            "doubling R must multiply luminosity by 2^2 = 4"
        );
    }

    #[test]
    fn bolometric_luminosity_matches_research_scale() {
        // Research §6: Astraea L ≈ 1.34e23 W, Vesper ≈ 2.27e21 W,
        // bolometric ratio 59:1.
        let astraea = bolometric_luminosity_w(6.0e6, 8500.0);
        let vesper = bolometric_luminosity_w(3.2e6, 4200.0);
        assert!(rel_err(astraea, 1.34e23) < 0.01, "astraea L = {astraea}");
        assert!(rel_err(vesper, 2.27e21) < 0.01, "vesper L = {vesper}");
        assert!(rel_err(astraea / vesper, 59.0) < 0.01);
        // from_temperature luminosity follows the same ratio.
        assert!(
            rel_err(
                StarProfile::astraea().luminosity_cd / StarProfile::vesper().luminosity_cd,
                astraea / vesper
            ) < 1e-12
        );
    }

    #[test]
    fn compressed_luminosity_reproduces_anchors() {
        let astraea = StarProfile::from_temperature_compressed(
            "Astraea",
            ASTRAEA_ANCHOR_TEMPERATURE_K,
            ASTRAEA_ANCHOR_RADIUS_M,
        );
        assert_eq!(astraea.luminosity_cd, ASTRAEA_ANCHOR_LUMINOUS_INTENSITY_CD);
        // Research §4.2: p = 0.35 with K(T) gives Vesper ≈ 1.4e21 cd,
        // within 10% of the authored 1.5e21 cd (vs 59:1 uncompressed).
        let vesper = StarProfile::from_temperature_compressed("Vesper", 4200.0, 3.2e6);
        assert!(
            rel_err(vesper.luminosity_cd, 1.5e21) < 0.10,
            "compressed vesper = {}",
            vesper.luminosity_cd
        );
        assert!(vesper.luminosity_cd > StarProfile::vesper().luminosity_cd);
    }

    // --- Presets and ladder ----------------------------------------------

    #[test]
    fn presets_match_verified_system_values() {
        let astraea = StarProfile::astraea();
        assert_eq!(astraea.name, "Astraea");
        assert_eq!(astraea.temperature_k, 8500.0);
        assert_eq!(astraea.radius_m, 6.0e6);
        assert_eq!(astraea.luminosity_cd, 7.5e21);

        // Radius verified in system.rs STARS / demo-system.md; 4200 K
        // is the documented temperature (lighting-spec §2.2), not ~3200 K.
        let vesper = StarProfile::vesper();
        assert_eq!(vesper.name, "Vesper");
        assert_eq!(vesper.temperature_k, 4200.0);
        assert_eq!(vesper.radius_m, 3.2e6);
        // Honest physics ratio: 7.5e21 / 59 ≈ 1.27e20 cd.
        assert!(rel_err(vesper.luminosity_cd, 1.27e20) < 0.01);
    }

    #[test]
    fn ladder_is_sorted_and_contains_presets() {
        let ladder = temperature_ladder();
        assert_eq!(
            ladder.iter().map(|p| p.temperature_k).collect::<Vec<_>>(),
            TEMPERATURE_LADDER_K.to_vec()
        );
        for window in ladder.windows(2) {
            assert!(window[1].luminosity_cd > window[0].luminosity_cd);
        }
        assert!(ladder.iter().any(|p| p.temperature_k == 4200.0));
        assert!(ladder.iter().any(|p| p.temperature_k == 8500.0));
    }

    #[test]
    fn fallback_is_5800k_derived() {
        let fallback = StarProfile::fallback(6.0e6);
        assert_eq!(fallback.temperature_k, FALLBACK_TEMPERATURE_K);
        assert_eq!(fallback.radius_m, 6.0e6);
        assert_eq!(
            fallback.luminosity_cd,
            StarProfile::from_temperature("x", 5800.0, 6.0e6).luminosity_cd
        );
    }

    // --- Disc emissive ----------------------------------------------------

    #[test]
    fn disc_peak_stays_above_bloom_for_all_ladder_temperatures() {
        // Exposure at EV100 = 15 is 2.5431e-5 (lighting-spec §2.3);
        // every ladder disc must stay above the 1.5 bloom threshold.
        for profile in temperature_ladder() {
            let exposed = profile.disc_peak() * 2.5431e-5;
            assert!(
                exposed > 1.5,
                "{} K exposed peak {exposed}",
                profile.temperature_k
            );
            let (r, g, b) = profile.disc_emissive_linear();
            assert!(r.max(g).max(b) > 1.4e5);
        }
        // Research §4.3 spot checks.
        assert!(rel_err(f64::from(StarProfile::astraea().disc_peak()), 2.42e5) < 0.01);
        assert_eq!(StarProfile::fallback(1.0).disc_peak(), 2.0e5);
    }

    // --- Validation --------------------------------------------------------

    #[test]
    #[should_panic]
    fn from_temperature_rejects_non_positive_temperature() {
        let _ = StarProfile::from_temperature("bad", 0.0, 1.0);
    }

    #[test]
    #[should_panic]
    fn from_temperature_rejects_non_finite_radius() {
        let _ = StarProfile::from_temperature("bad", 5800.0, f64::INFINITY);
    }
}
