# Star Photometry — Temperature-Driven Star Appearance

- **Status:** Research / proposal. No engine code changed by this document.
- **Date:** 2027-01-01
- **Inputs:** `docs/lighting-spec.md` §2 (star profiles, exposure), 
  `crates/stellar-engine/src/render/lighting.rs` (`StarLightProfile`,
  `StarLightProfiles`, `illuminance_at`), 
  `crates/stellar-engine/src/render/body_render.rs` (`material_for_kind`,
  `star_material`).
- **Question:** can star appearance be derived from one physical parameter,
  effective temperature `T`, instead of hand-authored colour / intensity /
  emissive triples — and if so, what must stay presentation-tuned?

## 0. Correction to the brief's premise

The brief described "Astraea 7.5e21 cd neutral 5800 K". That conflates two
different things in the code/spec:

| Item | Actual value (spec §2.2, `lighting.rs`) |
|---|---|
| Astraea | `I_v = 7.5e21 cd`, **8500 K**, blue-white `Color::srgb(0.82, 0.90, 1.00)`, emissive `(1.7e5, 2.0e5, 2.4e5)` |
| Vesper | `I_v = 1.5e21 cd`, **4200 K**, warm orange `Color::srgb(1.00, 0.72, 0.45)`, emissive `(1.4e5, 0.7e5, 0.3e5)` |
| Unprofiled fallback | `I_v = 7.5e21 * (R / 6.0e6 m)² cd`, **5800 K** neutral tint `(1.00, 0.96, 0.88)`, emissive `(1.5e5, 1.7e5, 1.9e5) * factor` |

5800 K is the *fallback only*, and it is not "neutral" in the sRGB/ACES
pipeline: the white point of the Tanner Helland fit (and of CIE D65,
6504 K) is at ≈6500–6600 K [1]. A 5800 K blackbody is measurably warm
(sRGB `(255, 243, 231)` in §5). Any temperature-driven replacement must
preserve this: "neutral" in the engine means ~6500 K, not 5800 K.

## 1. Theory: one temperature, two different colours

A star is approximated as a blackbody at effective temperature `T`:
its spectral radiance follows Planck's law [2][3]. The colour of the
light is therefore not free — it lies on the **Planckian locus**, the
one-dimensional curve in CIE chromaticity space traced by blackbodies
as `T` varies, from deep red through orange, yellowish white, to
bluish white [4]. Computing a point on it exactly means integrating
Planck's law against the CIE colour-matching functions [4]; in
practice, approximations are used (Kim et al. cubic splines for
`x(T)`, `y(T)` [4]; Krystek's rational approximation in CIE 1960
`u,v` [4]).

Two distinct quantities must be derived from `T` — and they must not
be confused:

1. **Chromaticity** (hue): the *ratios* of the channels. Same for the
   light colour and the disc emissive, because both are the same
   Planckian spectrum. This is presentation-safe: it is a normalised
   direction, not a brightness.
2. **Absolute brightness**: luminous intensity `I_v` (candela) for the
   `DirectionalLight`, and HDR emissive peak for the disc material.
   These have *different* physical scalings (§2, §3) and, crucially,
   different presentation constraints at fixed EV15 (§6). Deriving both
   from `T⁴` literally destroys the scene (§4, §6).

Real stars are not perfect blackbodies (absorption lines, metallicity,
convection, limb darkening). `T_eff` is a first-order model of the
continuum colour; for a stylised binary this is the right fidelity
level, and limb darkening is already deferred in `lighting-spec.md` §5.

## 2. From temperature to colour: Tanner Helland, and its limits

### 2.1 The approximation

Helland's algorithm [1] fits Mitchell Charity's blackbody data (CIE
1964 10° colour-matching functions) with piecewise power/log curves,
`t = T / 100`:

```text
R = 255                                  if t <= 66
R = 329.698727446 * (t - 60)^-0.1332047592   otherwise

G = 99.4708025861 * ln(t) - 161.1195681661    if t <= 66
G = 288.1221695283 * (t - 60)^-0.0755148492   otherwise

B = 255                                  if t >= 66
B = 0                                    if t <= 19
B = 138.5177312231 * ln(t - 10) - 305.0447927307   otherwise
```

(clamp each channel to `[0, 255]`). Fit quality is R² ≈ 0.987–0.998
per channel [1].

### 2.2 Limits that matter for this engine

- **Author's own caveat:** "not accurate enough for serious scientific
  use… don't try and use it for astronomy" [1]. It is a photo-editor
  approximation, fitted to the CIE 1964 10° observer, not the CIE 1931
  2° observer used for photometry.
- **Valid range 1000–40000 K** [1]; quality declines outside it. The
  3000–12000 K ladder in §5 is safely inside.
- **Hard saturation:** blue is pinned to 255 for all `T >= 6600 K` and
  red to 255 for all `T <= 6600 K` [1]. Above 6600 K, discrimination
  comes only from the red/green falloff — the 7000 K vs 12000 K
  difference in §5 is small (ΔR = 52, ΔG = 31, ΔB = 0). For a ladder
  that must stay readable, this is a real weakness.
- **White point at 6500–6600 K** [1], matching LCD/D65 practice.

**Recommendation on the colour function:** profiles are built once at
startup, not per frame, so there is no cost argument for Helland.
Prefer a Planck → CIE XYZ integration (or the Kim et al. spline to
`x,y`, then XYZ → linear sRGB) computed once per distinct temperature.
Keep Helland only as a cross-check / unit-test oracle (it should agree
to within a few code values over 3000–12000 K). If a zero-dependency
pure function is required, Helland is acceptable, with the saturation
caveat above recorded.

## 3. From temperature to luminosity: Stefan-Boltzmann, then photometry

Bolometric luminosity of a spherical blackbody [2][3]:

```text
F = σ T⁴                      surface flux, W/m²
L = 4π R² σ T⁴                bolometric luminosity, W
σ = 5.670374419e-8 W m⁻² K⁻⁴
```

Photometric (visible) intensity requires the luminous efficacy of
radiation [5][6]:

```text
K(T) = K_m * ∫ V(λ) B_λ(T) dλ / ∫ B_λ(T) dλ        [lm/W]
     K_m = 683.002 lm/W (defined at 555 nm) [6]
     V(λ) = CIE photopic spectral luminous efficiency [5]
I_v = K(T) * L / (4π)                                 [cd]
E(r) = I_v / r²                                        [lux]
```

`K(T)` rises steeply from cool stars (most energy in the infrared,
invisible) and flattens near 100 lm/W for solar-type stars, reaching
≈120 lm/W in the hot range (indicative values in §5; regenerate with
the full 1 nm CIE 1931 `V(λ)` table before shipping [5] — the coarse
values here are ±~5 lm/W).

Two consequences:

1. **Luminosity is not `T⁴` alone in candela.** The `K(T)` factor
   *amplifies* the hot/cool contrast: for Astraea/Vesper the
   bolometric ratio is 59:1, but the luminous ratio is ≈ 90–115:1
   depending on the `K(T)` table. The spec §2.1 statement "59:1
   (bolometric ≈ 90:1)" appears to transpose the two; either way the
   physical ratio is ~20× the authored 5:1.
2. **Absolute physical `I_v` is meaningless at demo scale.** The
   radii (6.0e6 / 3.2e6 m) and distances (3.0e8 m ≈ 0.002 AU) are a
   scaled-down system: physically, Astraea would be only
   3.5e-4 L☉ yet `I_v ≈ 1.3e24 cd`, i.e. ≈1.4e7 lux at Veyra —
   ~170× the authored illuminance and ~70× above what EV15 can render
   (§6). Stefan-Boltzmann must be used **relatively**, anchored to a
   presentation reference (§4.2), never absolutely.

## 4. Proposed derivation from a single temperature

### 4.1 Colour (light and disc) — derive directly

```text
linear_rgb(T)  = Planckian chromaticity at T, linear sRGB, max channel = 1
light.color    = linear_rgb(T)                     // Bevy multiplier
disc.emissive  = linear_rgb(T) * P(T)              // HDR, §4.3
```

Normalising the light colour to max channel 1 is mandatory:
`DirectionalLight.color` is a multiplier on the scalar `illuminance`
(`lighting.rs`), so an unnormalised colour would silently rescale the
lux calibration. The current profiles already do this.

### 4.2 Luminous intensity — derive relatively, with compression

Anchor on Astraea as authored (`T_a = 8500 K`, `R_a = 6.0e6 m`,
`I_a = 7.5e21 cd`) and scale other stars by the physical ratio raised
to a presentation exponent `p`:

```text
I_v(T, R) = I_a * [ (R/R_a)² * (T/T_a)⁴ * K(T)/K(T_a) ] ^ p
```

With `p = 1` this is strict physics (Vesper ≈ 0.065e21 cd, invisible).
With `p ≈ 0.35`, Vesper gives `115^0.35 ≈ 5.3`, i.e.
`I_v ≈ 1.4e21 cd` — essentially the authored `1.5e21 cd`, while
remaining a function of `T` and `R`. The exponent `p` is the
documented approximation replacing the spec §2.1 "compress 59:1 to
5:1" hand-wave with a single tunable. If even that coupling is
undesired, Phase 1 (§7) keeps `I_v` authored and only derives colour.

### 4.3 Disc emissive brightness — do NOT use `T⁴`

The disc's chromaticity follows §4.1, but its HDR peak should follow a
gentle presentation function that reproduces the current look:

```text
P(T) = clamp(2.0e5 * (T / 5800)^0.5, 1.4e5, 2.8e5)   // max channel
```

Check against current values: Astraea 8500 K → 2.42e5 (authored
2.4e5); fallback 5800 K → 2.0e5 (authored 1.9e5); Vesper 4200 K →
1.70e5 (authored 1.4e5, the one intentional change — see §6). A
`T⁴` peak would give Vesper 5.5e4 (below bloom after exposure) and
Astraea 9.2e5 (ACES-white, hue lost). See §6.

## 5. Temperature ladder (3000–12000 K)

Helland sRGB [1] (float evaluation, rounded), linearised and
normalised to max channel 1 (as the engine should store it),
Wien peak wavelength, and indicative `K(T)`. "Current" rows mark
where the authored profiles sit.

| T (K) | sRGB | Hex | Linear (norm.) | λ_peak | K(T) lm/W |
|---:|---|---|---|---:|---:|
| 3000 | (255, 177, 110) | `#ffb16e` | (1.00, 0.44, 0.16) | 0.97 µm | ~21 |
| 3500 | (255, 193, 141) | `#ffc18d` | (1.00, 0.54, 0.26) | 0.83 µm | ~38 |
| 4000 | (255, 206, 166) | `#ffcea6` | (1.00, 0.62, 0.39) | 0.72 µm | ~55 |
| **4200 (Vesper)** | (255, 211, 175) | `#ffd3af` | (1.00, 0.65, 0.43) | 0.69 µm | ~62 |
| 4500 | (255, 218, 187) | `#ffdabb` | (1.00, 0.71, 0.50) | 0.64 µm | ~72 |
| 5000 | (255, 228, 206) | `#ffe4ce` | (1.00, 0.79, 0.62) | 0.58 µm | ~85 |
| 5500 | (255, 237, 222) | `#ffedde` | (1.00, 0.87, 0.73) | 0.53 µm | ~96 |
| 5800 (fallback) | (255, 243, 231) | `#fff3e7` | (1.00, 0.90, 0.80) | 0.50 µm | ~101 |
| 6000 | (255, 246, 237) | `#fff6ed` | (1.00, 0.92, 0.84) | 0.48 µm | ~104 |
| 6500 | (255, 254, 250) | `#fffefa` | (1.00, 0.99, 0.96) | 0.45 µm | ~110 |
| 7000 | (243, 242, 255) | `#f3f2ff` | (0.90, 0.89, 1.00) | 0.41 µm | ~114 |
| 7500 | (230, 235, 255) | `#e6ebff` | (0.81, 0.84, 1.00) | 0.39 µm | ~117 |
| 8000 | (221, 230, 255) | `#dde6ff` | (0.73, 0.80, 1.00) | 0.36 µm | ~120 |
| **8500 (Astraea)** | (215, 226, 255) | `#d7e2ff` | (0.68, 0.76, 1.00) | 0.34 µm | ~121 |
| 9000 | (210, 223, 255) | `#d2dfff` | (0.65, 0.73, 1.00) | 0.32 µm | ~123 |
| 10000 | (202, 218, 255) | `#caddaf` | (0.59, 0.70, 1.00) | 0.29 µm | ~124 |
| 11000 | (196, 214, 255) | `#c4d6ff` | (0.54, 0.67, 1.00) | 0.26 µm | ~124 |
| 12000 | (191, 211, 255) | `#bfd3ff` | (0.52, 0.65, 1.00) | 0.24 µm | ~124 |

Note the Helland saturation: blue is pinned at 255 from 6600 K up, so
the hot end is distinguished only by falling red/green. A Planck/CIE
evaluation keeps blue rising relative to green/red and discriminates
better above 9000 K.

## 6. Mapping the current profiles onto temperature / radius

| Profile | R (m) | T (K) | Authored `I_v` | Authored light colour (linear, norm.) | Helland at T | Authored emissive (linear, norm.) | Verdict |
|---|---|---:|---|---|---|---|---|
| Astraea | 6.0e6 | 8500 | 7.5e21 | (0.64, 0.79, 1.00) | (0.68, 0.76, 1.00) | (0.71, 0.83, 1.00) | Consistent: light ≈ Helland 8800 K, disc ≈ Helland 8200 K — two different implied temperatures for one star |
| Vesper | 3.2e6 | 4200 | 1.5e21 | (1.00, 0.48, 0.17) | (1.00, 0.65, 0.43) | (1.00, 0.50, 0.21) | **Not a blackbody at 4200 K.** Both authored colours match Helland ≈3400–3600 K: the orange identity is exaggerated ~800 K colder than the stated temperature |
| Fallback | — | 5800 | 7.5e21·(R/6e6)² | (1.00, 0.91, 0.75) | (1.00, 0.90, 0.80) | (0.79, 0.89, 1.00) | Light ≈ Helland 5800 K (good). Disc emissive is *blue-led* (B > R) although a 5800 K blackbody is red-led — disc and light disagree in hue |

Implied physical quantities (for scale only, §3): Astraea
`L = 1.34e23 W` (3.5e-4 L☉), Vesper `L = 2.27e21 W` (5.9e-6 L☉),
bolometric ratio 59:1, luminous ratio ≈90–115:1 vs authored 5:1.

**Consequence of a strict switch:** deriving everything from the
stated temperatures (8500 / 4200 K) will make Vesper *palely peach*
instead of saturated orange, and will un-blue the fallback disc.
Options, in order of preference: (a) accept the honest 4200 K colour
and rely on the 5:1 flux ratio + size difference for distinctness;
(b) keep Vesper's orange identity by lowering its stated `T` to
≈3600 K (still a legitimate cool star, and then light, disc and
`I_v` all derive from one number); (c) add an explicit, documented
hue-exaggeration factor — rejected as first choice, it reintroduces
the hand-authored colour the temperature parameter exists to remove.

## 7. The exposure trap (fixed EV100 = 15, ACES)

Exposure at EV15 is `2^-15 / 1.2 = 2.543e-5` (`lighting.rs`,
spec §2.3). Three traps follow:

1. **Discs clip to white.** Authored emissives expose to 4.3–6.1
   (Astraea) and 0.8–3.6 (Vesper) — all ≫ 1. ACES desaturates
   anything in this range toward white; hue survives only in the
   bloom halo, the limb, and sub-threshold pixels. A physical
   `T⁴` disc peak (Vesper 1.4 exposed, Astraea 23 exposed) puts the
   cool star *below* the bloom threshold 1.5 and the hot star
   hopelessly clipped — both stars become white blobs, or one
   disappears. Hence §4.3's compressed `P(T)`: every ladder entry
   exposes to max-channel 3.7–7.3, above bloom, in a narrow band.
2. **Light colour is only visible via planets.** On a lit surface the
   tint is multiplied by albedo and falls to ~0.5 exposed (spec
   §2.3 calibration). A saturated Vesper tint `(1.00, 0.48, 0.17)`
   vs an honest `(1.00, 0.65, 0.43)` is the difference between a
   visibly warm terminator and a merely warm one. Colour distinctness
   at EV15 therefore lives mostly on *planets*, not on the discs.
3. **Do not "fix" brightness with exposure.** The spec's manual-focus
   EV (§2.3, 12–18) and `AutoExposure` are the only levers, and the
   latter is compute-only / WebGL2-unsupported. Temperature-driven
   `I_v` must be compressed (§4.2) *before* reaching the light, not
   compensated by moving EV15.

Acceptance checks to add with any switch (headless, no GPU): 
`blackbody_colour_is_planckian` (monotonic R/B ratio, blue pinned
check if Helland is used), `disc_peak_above_bloom_for_all_T` over
3000–12000 K, `intensity_anchor_reproduces_astraea` and
`intensity_ratio_compressed` (Vesper/Astraea within 10% of 1/5),
`fallback_matches_temperature_derivation` (fallback at 5800 K equals
the derived profile, no separate hand-authored tint).

## 8. Recommendation

**Switch to temperature-driven profiles for colour — yes. For
absolute luminosity — no, not raw Stefan-Boltzmann.**

1. **Phase 1 (do now, low risk):** add `temperature_k` to
   `StarLightProfile`; derive `color` and the *chromaticity* of
   `emissive` from `T` via a Planck/CIE evaluation (Helland as
   cross-check). Keep `luminous_intensity_cd` authored (7.5e21 /
   1.5e21) and keep disc peak `P(T)` (§4.3). Decide Vesper's `T`:
   4200 K (honest, paler) or ≈3600 K (keeps the orange identity).
   This fixes the three hue inconsistencies in §6 with one parameter
   per star and no change to lux calibration, bloom, or tests
   `profiles_are_data_driven` / `star_material_is_lit_hdr_emissive`
   beyond updating expected values.
2. **Phase 2 (optional, when single-parameter authoring is wanted):**
   derive `I_v` from `(T, R)` with the anchored, compressed formula
   of §4.2 (`p ≈ 0.35`, Astraea anchor). Never use absolute
   `K(T)·4πR²σT⁴/4π` at demo scale — it is ~170× too bright for
   Astraea at Veyra and ~115× too contrasty between the stars.
3. **Do not** derive disc peak from `T⁴` or from `I_v`; keep the
   compressed `P(T)` band so both discs stay above bloom threshold
   1.5 and below ACES white-out at EV15.

## References

1. Tanner Helland, "How to Convert Temperature (K) to RGB: Algorithm
   and Sample Code", 2012. https://tannerhelland.com/2012/09/18/convert-temperature-rgb-algorithm-code.html
2. M. Richmond, "Blackbody Radiation", LibreTexts Astronomy.
   https://phys.libretexts.org/Bookshelves/Astronomy__Cosmology/Supplemental_Modules_(Astronomy_and_Cosmology)/Cosmology/Astrophysics_(Richmond)/06%3A_Blackbody_Radiation
3. University of Nebraska–Lincoln, "Luminosity of a Star".
   https://astro.unl.edu/newRTs/Luminosity/Background/HR_Luminosity1.html
4. "Planckian locus", Wikipedia (Kim et al. spline; Krystek 1985;
   CIE XYZ Planck integration). https://en.wikipedia.org/wiki/Planckian_locus
5. CIE, "Spectral luminous efficiency for photopic vision V(λ)",
   CIE 018:2019 Table 1. https://www.cie.co.at/datatable/cie-spectral-luminous-efficiency-photopic-vision
6. BIPM, "Principles Governing Photometry" (G1, 2019 ed.) — `K_m`
   and `Φ_v = K_m ∫ Φ_e,λ V(λ) dλ`; NIST, "Realization of the
   candela" (V(λ) defined 360–830 nm, unity at 555 nm).
   https://www.bipm.org/documents/20126/52718503/G1-2019.pdf ;
   https://www.nist.gov/pml/sensor-science/optical-radiation/realization-candela
