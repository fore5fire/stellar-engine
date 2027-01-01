//! Biome classification: pure functions over scan data + local fields.
//!
//! Implements the v0.4 two-tier model from `docs/research/biomes.md` §2–§3:
//! body-level gates (temperature, pressure, water availability) are
//! evaluated from a [`ScanProfile`] first, then local selectors
//! (height, slope, moisture) pick exactly one [`Biome`] in a fixed
//! first-match order. The mesh builder, an orbital prediction, and a
//! handheld scan are all meant to call the same [`biome_at`], so visual,
//! predicted, and measured biomes can never disagree about *rules* —
//! only about input precision.
//!
//! This is a presentation/scan layer only: biomes never feed physics
//! and never feed terrain generation (biomes.md §1).
//!
//! # Scope of this module
//!
//! Minimal v0.4 defaults, hard-coded as named constants pending the
//! data-driven `biomes.toml` / `habitability.toml` tables of
//! biomes.md §7 (no threshold is meant to become a permanent code
//! constant). The research table distinguishes wetland and grassland
//! sub-biomes that this nine-variant [`Biome`] enum does not carry;
//! they fold into [`Biome::Ocean`] (standing water / shore) and
//! [`Biome::Forest`] (wet temperate ground) respectively. There is no
//! toxicity flag yet: [`ScanProfile::has_atmosphere`] is the only
//! atmosphere gate, per the task scope. The module is not yet
//! registered in `main.rs`; it is testable standalone with
//! `rustc --edition 2024 --test biomes.rs` until it is.
//!
//! Inputs are `f32` (presentation layer, like `star_profiles.rs`);
//! `height` is normalised by the terrain amplitude (0 = datum,
//! 1 = peak) and `moisture` is a 0..1 field value. `slope` is the
//! same slope magnitude the research thresholds use (0.55 ≈ 30°).
//! No input is clamped: out-of-range values fall through to the
//! [`Biome::Barren`] default, so the function is total.

/// Water triple point (biomes.md §2.2): below this pressure water
/// is ice or vapour, never liquid, at any temperature.
const TRIPLE_POINT_PA: f32 = 611.657;
/// Water critical point (biomes.md §2.2): above this pressure there
/// is no liquid phase at any temperature.
const CRITICAL_POINT_PA: f32 = 22.06e6;
/// Fixed melting threshold (biomes.md §2.2): pressure-dependent
/// melting depression is negligible at pocket scales and is not
/// modelled.
const MELTING_POINT_K: f32 = 273.16;
/// Extreme-band floor (biomes.md §2.1): no liquid water, no
/// vegetation; rock / volcanic crust only.
const EXTREME_BAND_MIN_K: f32 = 450.0;
/// Upper edge of the vegetation temperature band (biomes.md §3.1
/// row 5): temperate 273–310 K plus warm scrub below 325 K.
const VEGETATION_MAX_K: f32 = 325.0;
/// Cold-band floor for tundra: the Frozen band (120–250 K) admits
/// no vegetation, so tundra starts at 250 K (biomes.md §2.1).
const TUNDRA_MIN_K: f32 = 250.0;
/// Dry-body volatile threshold (biomes.md §2.3): below 0.01 a body
/// has no water, wetland, or water-derived ice biomes.
const MIN_WATER_FRACTION: f32 = 0.01;

/// Minimal body scan truth for biome gating.
///
/// Defined here for now; the demo wires it from real scan data
/// (`docs/research/scanning.md` §4.1 `ScanProfile`) later. The full
/// research profile carries gas mix, toxicity, albedo, and
/// composition fractions — this struct carries only the four fields
/// the body gates consult. Units: temperature in kelvin, pressure
/// in pascals, `water_fraction` the volatile (water-bearing)
/// fraction of the composition, 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanProfile {
    pub surface_temp_k: f32,
    pub pressure_pa: f32,
    pub water_fraction: f32,
    pub has_atmosphere: bool,
}

impl ScanProfile {
    /// Whether liquid water can exist anywhere on this body:
    /// pressure inside the triple-to-critical window, temperature
    /// inside the liquid range, and water actually present.
    pub fn liquid_water_possible(&self) -> bool {
        self.pressure_pa >= TRIPLE_POINT_PA
            && self.pressure_pa <= CRITICAL_POINT_PA
            && self.surface_temp_k >= MELTING_POINT_K
            && self.surface_temp_k <= 647.096
            && self.water_fraction > MIN_WATER_FRACTION
    }

    /// Whether vegetation can exist anywhere on this body: an
    /// atmosphere (thin vacuum is not enough — pressure must at
    /// least reach the triple point), the 273.16–325 K band, and
    /// water present. Tundra additionally relaxes the temperature
    /// floor; see [`biome_at`].
    pub fn vegetation_possible(&self) -> bool {
        self.has_atmosphere
            && self.pressure_pa >= TRIPLE_POINT_PA
            && self.surface_temp_k >= MELTING_POINT_K
            && self.surface_temp_k <= VEGETATION_MAX_K
            && self.water_fraction > MIN_WATER_FRACTION
    }
}

/// The nine v0.4 biomes. Exactly one is returned by [`biome_at`]
/// for every input combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Biome {
    /// Pooled water / shore in low, wet depressions.
    Ocean,
    /// Hot, dry lowlands.
    Desert,
    /// Cold (250–273 K), moist ground with sparse vegetation.
    Tundra,
    /// Temperate moist ground.
    Forest,
    /// Temperate, very wet ground.
    Jungle,
    /// Steep or high terrain (scree / exposed rock).
    Rock,
    /// Frozen, moist ground.
    Ice,
    /// Extreme-band crust.
    Volcanic,
    /// Default: bare regolith where no other selector applies.
    Barren,
}

impl Biome {
    /// Whether this biome carries vegetation. Used by the gate
    /// tests to assert that a failed atmosphere / water gate
    /// eliminates vegetation everywhere.
    pub fn is_vegetation(self) -> bool {
        matches!(self, Biome::Forest | Biome::Jungle | Biome::Tundra)
    }
}

/// Classify one point: body gates first, then local selectors in
/// fixed first-match order.
///
/// Order (biomes.md §3.1, adapted to the nine-variant enum):
/// 1. slope > 0.55 — [`Biome::Rock`] (slope outranks everything).
/// 2. slope > 0.35 and height > 0.7 — [`Biome::Rock`].
/// 3. extreme band (temp > 450 K) — [`Biome::Volcanic`].
/// 4. liquid-water gate, height < 0.12, moisture > 0.6 —
///    [`Biome::Ocean`].
/// 5. atmosphere, 250–273.16 K, moisture > 0.4, water present —
///    [`Biome::Tundra`] (near-freezing moist ground outranks Ice).
/// 6. frozen (temp < 273.16 K), moisture > 0.4, water present —
///    [`Biome::Ice`] (in practice < 250 K, after Tundra).
/// 7. vegetation gate, moisture > 0.65 — [`Biome::Jungle`] when
///    moisture > 0.85, else [`Biome::Forest`].
/// 8. temp ≥ 310 K and moisture ≤ 0.4 — [`Biome::Desert`].
/// 9. otherwise — [`Biome::Barren`].
///
/// Pure and deterministic: same inputs, same biome, always. Local
/// fields never override a failed body gate.
pub fn biome_at(profile: &ScanProfile, height: f32, slope: f32, moisture: f32) -> Biome {
    // Local selectors, first match wins.
    if slope > 0.55 {
        return Biome::Rock;
    }
    if slope > 0.35 && height > 0.7 {
        return Biome::Rock;
    }
    if profile.surface_temp_k > EXTREME_BAND_MIN_K {
        return Biome::Volcanic;
    }
    if profile.liquid_water_possible() && height < 0.12 && moisture > 0.6 {
        return Biome::Ocean;
    }
    if profile.has_atmosphere
        && profile.surface_temp_k >= TUNDRA_MIN_K
        && profile.surface_temp_k < MELTING_POINT_K
        && moisture > 0.4
        && profile.water_fraction >= MIN_WATER_FRACTION
    {
        return Biome::Tundra;
    }
    if profile.surface_temp_k < MELTING_POINT_K
        && moisture > 0.4
        && profile.water_fraction >= MIN_WATER_FRACTION
    {
        return Biome::Ice;
    }
    if profile.vegetation_possible() && moisture > 0.65 {
        return if moisture > 0.85 {
            Biome::Jungle
        } else {
            Biome::Forest
        };
    }
    if profile.surface_temp_k >= 310.0 && moisture <= 0.4 {
        return Biome::Desert;
    }
    Biome::Barren
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Temperate, Earth-like pressure, water-rich, with atmosphere:
    /// the "Veyra/Ondine" illustrative body of biomes.md §3.2.
    fn temperate() -> ScanProfile {
        ScanProfile {
            surface_temp_k: 288.0,
            pressure_pa: 101_325.0,
            water_fraction: 0.2,
            has_atmosphere: true,
        }
    }

    #[test]
    fn no_atmosphere_means_no_vegetation_at_any_local_value() {
        let mut profile = temperate();
        profile.has_atmosphere = false;
        for &height in &[0.0, 0.06, 0.5, 0.9, 1.0] {
            for &slope in &[0.0, 0.2, 0.35] {
                for &moisture in &[0.0, 0.4, 0.66, 0.9, 1.0] {
                    let biome = biome_at(&profile, height, slope, moisture);
                    assert!(
                        !biome.is_vegetation(),
                        "height={height} slope={slope} moisture={moisture} -> {biome:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn sub_triple_point_pressure_means_no_liquid_water() {
        let mut profile = temperate();
        profile.pressure_pa = TRIPLE_POINT_PA - 1.0;
        // Even at optimal temperature, low height, and full moisture.
        for &moisture in &[0.61, 0.75, 1.0] {
            assert_eq!(biome_at(&profile, 0.0, 0.0, moisture), Biome::Barren);
        }
        // And the gate itself agrees at the boundary.
        assert!(!profile.liquid_water_possible());
        profile.pressure_pa = TRIPLE_POINT_PA;
        assert!(profile.liquid_water_possible());
    }

    #[test]
    fn slope_beats_moisture_and_temperature() {
        // Steep, moist, temperate ground would be Forest/Jungle on
        // slope grounds alone; slope is first, so it is Rock.
        assert_eq!(biome_at(&temperate(), 0.5, 0.56, 1.0), Biome::Rock);
        // High and moderately steep is exposed rock, not Forest.
        assert_eq!(biome_at(&temperate(), 0.71, 0.36, 1.0), Biome::Rock);
        // Just under both slope thresholds, the same moisture is Forest.
        assert_eq!(biome_at(&temperate(), 0.5, 0.35, 0.7), Biome::Forest);
        assert_eq!(biome_at(&temperate(), 0.5, 0.55, 0.7), Biome::Forest);
    }

    #[test]
    fn classification_is_deterministic() {
        let profile = temperate();
        let first = biome_at(&profile, 0.4, 0.2, 0.8);
        for _ in 0..100 {
            assert_eq!(biome_at(&profile, 0.4, 0.2, 0.8), first);
        }
        // Sweep: every cell classified twice agrees.
        let heights = [0.0, 0.1, 0.5, 0.71, 1.0];
        let slopes = [0.0, 0.36, 0.56, 1.0];
        let moistures = [0.0, 0.41, 0.66, 0.86, 1.0];
        for &h in &heights {
            for &s in &slopes {
                for &m in &moistures {
                    assert_eq!(biome_at(&profile, h, s, m), biome_at(&profile, h, s, m));
                }
            }
        }
    }

    #[test]
    fn temperate_local_selectors() {
        let profile = temperate();
        assert_eq!(biome_at(&profile, 0.0, 0.0, 0.61), Biome::Ocean);
        assert_eq!(biome_at(&profile, 0.5, 0.0, 0.7), Biome::Forest);
        assert_eq!(biome_at(&profile, 0.5, 0.0, 0.86), Biome::Jungle);
        // Low but dry: no standing water, no vegetation.
        assert_eq!(biome_at(&profile, 0.0, 0.0, 0.5), Biome::Barren);
    }

    #[test]
    fn dry_and_cold_bodies_are_gated() {
        // Kestrel-like: hot, dry, thin atmosphere — no moisture
        // value makes it green or wet.
        let kestrel = ScanProfile {
            surface_temp_k: 330.0,
            pressure_pa: 600.0,
            water_fraction: 0.005,
            has_atmosphere: true,
        };
        for &moisture in &[0.0, 0.5, 0.9, 1.0] {
            let biome = biome_at(&kestrel, 0.5, 0.0, moisture);
            assert_ne!(biome, Biome::Ocean);
            assert!(!biome.is_vegetation());
        }
        assert_eq!(biome_at(&kestrel, 0.5, 0.0, 0.2), Biome::Desert);

        // Sirocco-like: frozen, moist — Ice, not vegetation.
        let sirocco = ScanProfile {
            surface_temp_k: 200.0,
            pressure_pa: 50_000.0,
            water_fraction: 0.05,
            has_atmosphere: true,
        };
        assert_eq!(biome_at(&sirocco, 0.5, 0.0, 0.5), Biome::Ice);
        assert_eq!(biome_at(&sirocco, 0.5, 0.0, 0.3), Biome::Barren);

        // Extreme band: volcanic crust regardless of moisture.
        let extreme = ScanProfile {
            surface_temp_k: 500.0,
            pressure_pa: 101_325.0,
            water_fraction: 0.2,
            has_atmosphere: true,
        };
        assert_eq!(biome_at(&extreme, 0.5, 0.0, 1.0), Biome::Volcanic);
        assert_eq!(biome_at(&extreme, 0.5, 0.0, 0.0), Biome::Volcanic);
    }

    #[test]
    fn tundra_requires_atmosphere_and_cold_band() {
        let tundra = ScanProfile {
            surface_temp_k: 260.0,
            pressure_pa: 101_325.0,
            water_fraction: 0.05,
            has_atmosphere: true,
        };
        assert_eq!(biome_at(&tundra, 0.5, 0.0, 0.5), Biome::Tundra);
        let mut no_air = tundra;
        no_air.has_atmosphere = false;
        assert_ne!(biome_at(&no_air, 0.5, 0.0, 0.5), Biome::Tundra);
    }
}
