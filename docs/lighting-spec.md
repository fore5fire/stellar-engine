# Stellar Engine — Lighting Specification v0.1

- **Status:** Proposed / implementable
- **Date:** 2027-01-01
- **Companion ADR:** `docs/adr/0005-lighting.md`
- **Scope:** v0.1 raster lighting (`bevy_light`, `bevy_pbr`,
  `bevy_post_process`, `bevy_core_pipeline` on Bevy 0.20.1). Must run on the
  local AMD Radeon 740M (Vulkan) and in WebGL2 (wasm).
- **Related:** `docs/advisor-review-1.md` §4.5, `docs/verification-1.md`,
  `docs/demo-system.md`, `docs/adr/0002-units-and-frames.md` §7.

All paths below are under
`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/` unless noted.

---

## 0. Verified Bevy 0.20.1 API map

Workers must use these exact names/paths; do not rely on pre-0.20 APIs.

| Need | API (path) | Evidence |
|---|---|---|
| Sun-like directional light | `DirectionalLight { color, illuminance, shadow_maps_enabled, shadow_depth_bias, shadow_normal_bias, .. }` | `bevy_light-0.20.1/src/directional_light.rs`; `bevy-0.20.1/examples/3d/lighting.rs` |
| Shadow map resolution | `DirectionalLightShadowMap { size }` (default 2048, must be power of two) | `bevy_light-0.20.1/src/directional_light.rs` impl `Default` + `validate_shadow_map_size` |
| Cascades | `CascadeShadowConfigBuilder { num_cascades, minimum_distance, maximum_distance, first_cascade_far_bound, overlap_proportion }.build()`; component `CascadeShadowConfig` is `#[require]`d by `DirectionalLight` | `bevy_light-0.20.1/src/cascade.rs`; `bevy-0.20.1/examples/3d/lighting.rs` |
| WebGL2 cascade limit | Cascade builder comment: "Currently only support one cascade in WebGL 2." | `bevy_light-0.20.1/src/cascade.rs` (`CascadeShadowConfigBuilder::default`) |
| Point light (deferred rig) | `PointLight { intensity, range, radius, shadow_maps_enabled, shadow_map_near_z, .. }`; `intensity` is **lumens**, shader/prepare divides by `4π` for candela/sr | `bevy_light-0.20.1/src/point_light.rs`; `bevy_pbr-0.20.1/src/render/light.rs` (~line 574) |
| Point shadow map | `PointLightShadowMap { size }` (default 1024, 6 cube faces) | `bevy_light-0.20.1/src/point_light.rs` |
| Ambient | `GlobalAmbientLight { color, brightness, .. }`, `brightness` in **cd/m²** (default 80.0) | `bevy_light-0.20.1/src/ambient_light.rs` |
| Exposure | `bevy::camera::{Exposure, PhysicalCameraParameters}`; `Exposure::SUNLIGHT` (`ev100 = 15.0`), `Exposure { ev100 }`, `exposure() = 2^-ev100 / 1.2` | `bevy_camera-0.20.1/src/camera.rs` |
| HDR camera marker | `bevy::camera::Hdr` | `bevy_camera-0.20.1/src/components.rs`; `bevy-0.20.1/examples/3d/post_processing.rs` |
| Tonemapping | `bevy::core_pipeline::tonemapping::Tonemapping::AcesFitted` (LUT-free) | `bevy_core_pipeline-0.20.1/src/tonemapping/mod.rs`; `bevy-0.20.1/examples/3d/bloom_3d.rs` |
| Bloom | `bevy::post_process::bloom::{Bloom, BloomPrefilter, BloomCompositeMode}`; `#[require(Hdr)]`; `Bloom::NATURAL` fields | `bevy_post_process-0.20.1/src/bloom/settings.rs`; `bevy-0.20.1/examples/3d/bloom_3d.rs` |
| Auto exposure (deferred) | `bevy::post_process::auto_exposure::{AutoExposure, AutoExposurePlugin}`; module docs: compute-only, not on WebGL | `bevy-0.20.1/examples/3d/auto_exposure.rs` |
| Shadow flags | `bevy::light::NotShadowCaster`, `bevy::light::NotShadowReceiver` | `bevy_light-0.20.1/src/lib.rs`; `bevy-0.20.1/examples/3d/atmospheric_fog.rs` |
| Shadow filtering | `ShadowFilteringMethod::{Hardware2x2, Gaussian, Temporal}` (default `Gaussian`) | `bevy_light-0.20.1/src/lib.rs` |
| Light aim | `Transform::look_to(&mut self, direction, up)` (also `looking_to` builder) | `bevy_transform-0.20.1/src/components/transform.rs` (lines 201, 475) |
| Unlit/emissive interaction | Unlit branch outputs `base_color` only; `apply_pbr_lighting` (which adds emissive) is skipped. Lit path adds `emissive * exposure`. | `bevy_pbr-0.20.1/src/render/pbr.wesl`; `pbr_functions.wesl` |
| PBR light units | Directional: `color * illuminance`; diffuse `Fd_Burley` has `1/π`; point: `color * (intensity / 4π) / d²` | `bevy_pbr-0.20.1/src/render/pbr_lighting.wesl`, `light.rs` |

`bevy_internal-0.20.1/src/lib.rs` re-exports `bevy_light` as `bevy::light`.

---

## 1. Light rig (v0.1 default)

### 1.1 Rig choice

**Two `DirectionalLight` entities, one per `Kind::Star` body.** No
`PointLight`s are spawned by any v0.1 preset. (PointLight reference values
are in §2.4 for the deferred opt-in rig.)

Each star has an authored `StarLightProfile` (§2). For each render frame:

```
// all positions in f64 barycentric metres
sample_pos_f64 = focus_body.position            // if a focus body exists
               else origin.origin + camera_local_translation_as_f64

for each star s:
    r = max((s.position - sample_pos_f64).length(), s.radius)
    E_raw = s.profile.luminous_intensity_cd / (r * r)      // lux
    E = clamp(E_raw, 1.0, 2.0e6)                          // f32 safe range
    dir_f64 = normalize(sample_pos_f64 - s.position)       // star -> scene
    dir = Vec3::new(dir_f64.x as f32, dir_f64.y as f32, dir_f64.z as f32)
    light.color        = s.profile.color
    light.illuminance  = E as f32
    light_transform.look_to(dir, Vec3::Y)                  // -Z shines star->sample
```

- The direction and distance must be computed in **f64 before casting**
  (ADR-0002 §7). Do not subtract f32 local transforms at system scale.
- The light entity's `Transform.translation` is irrelevant for
  `DirectionalLight`; only rotation carries direction. Keep it at local zero.
- Degenerate case: if `r` is zero or `dir` is non-finite, keep the previous
  orientation and clamp `E` to `E_max`.
- `sample_pos_f64`: when the game/focus is the ship (default), use the ship
  body's barycentric f64 position. If no focus body exists (headless test),
  reconstruct the camera's barycentric position as
  `origin.origin + (camera_local.x, camera_local.y, camera_local.z) as f64`.
- **Documented approximation:** all bodies in the frame receive the same
  direction and the illuminance computed at the camera/focus distance.
  Per-body variation across a frame is deferred to the point/custom-shader
  rig.

### 1.2 Dominance and shadow caster selection

Per frame after computing `E` for all stars:

- `dominant_star = argmax(E_i)` among stars whose profile allows shadow
  casting; tie-break by larger radius, then lower `BodyId`.
- Presets (§5) decide which lights get `shadow_maps_enabled = true`:
  - Low: none.
  - Medium: `dominant_star` only.
  - High: all shadow-candidate stars.
- Recompute every frame so flying near Vesper can make it the dominant
  light source; do not hard-code Astraea by name/id.

### 1.3 Star light colour normalisation

`DirectionalLight.color` is a colour multiplier on `illuminance`; the values
in §2 are given as `Color::srgb(...)`. Linear equivalents (for shader
reference): Astraea `(0.64, 0.79, 1.00)`, Vesper `(1.00, 0.48, 0.17)`.
Illuminance in the table is the scalar photopic-target value; colour tint is
applied multiplicatively by Bevy. If a star's tinted output is measured too
blue/orange on screenshot, adjust the sRGB tint within ±0.05 per channel, not
the illuminance calibration.

---

## 2. Star luminosity, colour, and exposure model

### 2.1 Chosen model

Per-star **presentation luminous intensity** `I_v` in candela (isotropic):

```
E(r) = I_v / r²  [lux]
luminous flux Φ_v = 4π I_v  [lumens]
```

This is authored per star in system/demo data, not derived from a blackbody
law. Rationale: with the fixed radii and hot/cool temperatures below, a
strict blackbody `L ∝ R²T⁴` gives Astraea/Vesper ≈ **59:1** (bolometric
≈ 90:1), which makes Vesper invisible and its colour unreadable on a planet.
The demo intentionally compresses the ratio to **5:1** in luminous intensity
so both stars read as distinct, unequal sources (documented approximation;
PLAN ground rule 6). The engine fallback for an unprofiled star is
`I_v = 7.5e21 * (radius / 6.0e6 m)²` cd with a neutral 5800 K tint and
generic HDR emissive.

### 2.2 Reference values

Reference distance `r_ref = 3.0e8 m` (innermost planet Veyra's orbit).

| Quantity | Astraea (hot, dominant) | Vesper (cool, companion) |
|---|---|---|
| Radius (m) | 6.0e6 | 3.2e6 |
| Assumed `T_eff` (K, for colour) | 8500 | 4200 |
| `I_v` (cd) | **7.5e21** | **1.5e21** |
| Flux `4π I_v` (lm) | 9.425e22 | 1.885e22 |
| `Color::srgb` tint | `(0.82, 0.90, 1.00)` blue-white | `(1.00, 0.72, 0.45)` warm orange |
| Linear tint | `(0.64, 0.79, 1.00)` | `(1.00, 0.48, 0.17)` |
| Directional illuminance at 3e8 m | **83,333 lux** | **16,667 lux** |
| Directional illuminance at 9e8 m | 9,259 lux | 1,852 lux |
| Ratio (A : V) | 5 : 1 | 1 : 5 |
| `PointLight.intensity` equivalent (lm, deferred rig) | 9.425e22 | 1.885e22 |
| Equivalent candela for a point light model | 7.5e21 cd | 1.5e21 cd |
| Star emissive `LinearRgba::rgb` (pre-exposure) | **1.7e5, 2.0e5, 2.4e5** | **1.4e5, 0.7e5, 0.3e5** |
| Exposed emissive at EV100=15 (`×2.543e-5`) | 4.32, 5.09, 6.10 | 3.56, 1.78, 0.76 |
| Angular diameter from 3e8 m | 2.29° (~41 px at 1080p/60° vFOV) | 1.22° (~22 px) |

Combined illuminance at Veyra: **100,000 lux** (Astraea 83.3% + Vesper
16.7%). At Sirocco (`9e8 m`): 11,111 lux (~3.2 stops dimmer), which remains
visible under fixed EV15 (ACES) without auto exposure.

### 2.3 Exposure / AutoExposure policy

- **Default: fixed** `Exposure { ev100: 15.0 }` (identical to
  `Exposure::SUNLIGHT`, `bevy_camera-0.20.1/src/camera.rs`).
  - Conversion: `exposure = 2^-15 / 1.2 = 2.5431e-5`.
  - **Never** use `Exposure::from_physical_camera(PhysicalCameraParameters::default())`
    for the main camera: default f/1, 1/125 s, ISO 100 gives EV100 ≈ 6.97
    (`log2(125)`), which is ~8 stops (256×) too bright for 100k lux. That is
    the primary regression to guard against (see §7.3).
  - If a physical-camera representation is required for UI, use
    `aperture_f_stops = 16.0`, `shutter_speed_s = 1/125.0`,
    `sensitivity_iso = 100.0`, `sensor_height = 0.01866` → EV100 ≈ 14.97.
- **AutoExposure:** not used in v0.1. Bevy `AutoExposure` requires compute
  shaders and is unavailable on WebGL (`examples/3d/auto_exposure.rs`
  header); it also pumps when star discs cross the frame and breaks
  deterministic screenshot comparison.
- **Optional High-only manual focus exposure (non-blocking, not required
  for v0.1 acceptance):** if implemented, compute
  `ev100 = clamp(15.0 + log2(E_focus_total / 100_000.0), 12.0, 18.0)` where
  `E_focus_total = Σ E_i(focus)` in lux, smooth with time constant 0.35 s,
  and never enable it on Low/Medium or for golden screenshots. Do not use
  Bevy's `AutoExposure` component.

### 2.4 PointLight reference values (deferred opt-in rig)

Not enabled in any v0.1 preset (see ADR-0005 alternatives for cube-shadow
texel resolution and cost). If a future close-range/local rig is enabled:

- `PointLight.intensity` is **lumens** in Bevy 0.20.1; the prepare code
  divides by `4π` (`bevy_pbr-0.20.1/src/render/light.rs`). To obtain
  illuminance `E = I_cd / r²`, set `intensity = 4π * I_cd`:
  - Astraea: `intensity = 9.425e22` lm, `I_cd = 7.5e21` cd.
  - Vesper: `intensity = 1.885e22` lm, `I_cd = 1.5e21` cd.
- `range = 2.0e9 m` (covers the ~9e8 m system), `radius = 0.0`.
- Dominant star only: `shadow_maps_enabled = true`,
  `PointLightShadowMap { size: 1024 }`, `shadow_map_near_z = 1.0e4` (stars
  themselves are `NotShadowCaster`); secondary: shadows off.
- WebGL2 must stay on the directional rig.

### 2.5 Ambient light

- Resource `GlobalAmbientLight`:
  - `color = Color::srgb(0.55, 0.65, 0.85)` (cool blue-grey).
  - `brightness = 250.0` cd/m² (`ambient_light.rs` units).
- At EV15 this gives a night-side fill of roughly `0.6 albedo × 250 ×
  2.543e-5 ≈ 0.0038` linear (sRGB ~0.06), visible but far below the 100k-lux
  day side. `brightness = 1.0` (current default) is invisible at EV15 and
  must be replaced.
- Do not use a camera-local `AmbientLight` override unless a game wants a
  different look; if so, the same numbers apply.

### 2.6 HDR, tonemapping, bloom

On every `Camera3d` lacking these components, insert:

- `Hdr` (explicit, `bevy::camera::Hdr`).
- `Tonemapping::AcesFitted` (`bevy::core_pipeline::tonemapping::Tonemapping`;
  no LUT feature required).
- `Bloom`:
  ```rust
  Bloom {
      intensity: 0.25,
      low_frequency_boost: 0.7,
      low_frequency_boost_curvature: 0.95,
      high_pass_frequency: 1.0,
      prefilter: BloomPrefilter {
          threshold: 1.5,
          threshold_softness: 0.5,
      },
      composite_mode: BloomCompositeMode::Additive,
      max_mip_dimension: 512, // 256 on Low
      scale: Vec2::ONE,
  }
  ```
  Rationale: PBR applies exposure before post-processing; star discs sit at
  ~1.8–6.1 exposed units (above threshold 1.5), lit planets peak below ~0.6,
  and the ship marker below ~0.8. Additive mode is required with a non-zero
  prefilter threshold per `BloomPrefilter` docs in
  `bevy_post_process-0.20.1/src/bloom/settings.rs`.
- Low preset may reduce `max_mip_dimension` to 256 and `intensity` to 0.15;
  keep `prefilter.threshold = 1.5` on all presets so bloom never spills onto
  planets.
- MSAA: `Msaa::Off` on Low/Medium, `Msaa::Sample4` on High.

### 2.7 Star disc materials

Stars use the shared unit icosphere scaled to the body radius and:

```rust
StandardMaterial {
    base_color: Color::BLACK,
    emissive: LinearRgba::rgb(1.7e5, 2.0e5, 2.4e5), // Astraea; Vesper profile per §2.2
    unlit: false,          // MUST be false: unlit skips emissive in Bevy 0.20.1
    metallic: 0.0,
    perceptual_roughness: 1.0,
    fog_enabled: false,
    ..default()
}
```

- `unlit: false` is mandatory. In `bevy_pbr-0.20.1/src/render/pbr.wesl`, the
  unlit branch sets `out.color = base_color` and skips `apply_pbr_lighting`,
  so an unlit star with `base_color = BLACK` renders **black** regardless of
  `emissive`. This is the current bug in `body_render.rs`.
- The lit path adds `emissive * exposure`; the values above produce exposed
  radiance 4.3–6.1 for Astraea and 0.8–3.6 for Vesper, well above the bloom
  threshold. ACES desaturates the hot core toward white while preserving
  blue/orange halo and edge tint.
- Stars are spheres (shared icosphere / `Sphere::new(1.0).mesh().ico(4)`), not
  billboards/quads; bloom halo is soft and does not make the disc a
  screen-filling quad. Angular sizes at 3e8 m are ~41 px and ~22 px at 1080p.
- Tag every star visual `bevy::light::NotShadowCaster` (and do not attach
  `NotShadowReceiver` to planets). If point-light rig is ever enabled, a
  star's own mesh must never shadow its light.

### 2.8 Non-star materials

- Planets/moons/dwarfs/asteroids/comets: lit `StandardMaterial`, `metallic:
  0.0`, `perceptual_roughness` 0.7–1.0, `emissive` ≤ 1.0 (ideally 0). With
  the planet palette from `body_render.rs` and EV15, peak exposed radiance
  is ~0.3–0.5 linear; ACES maps this to mid-tones, never clipped cream.
- Ship: keep the orange identity (`base_color: Color::srgb(1.0, 0.45, 0.05)`),
  but scale emissive for EV15: e.g. `LinearRgba::rgb(3.0e4, 9.0e3, 1.2e3)`
  → exposed `(0.76, 0.23, 0.03)`, visible orange but **below** bloom
  threshold 1.5. The current `(4.0, 1.2, 0.15)` emissive is ~10^-4 exposed
  at EV15 and invisible.
- Starfield: may remain `unlit: true` with its sRGB texture (unlit bypasses
  exposure, which is acceptable for a fixed-brightness background); tag
  `NotShadowCaster` and `NotShadowReceiver`. Do not let starfield brightness
  exceed the bloom threshold; keep texture pixel values ≤ 0.9 linear.

### 2.9 "Two unequal stars read as unequal" on screen

The inequality must be visible through **four** cues:

1. **Colour:** Astraea blue-white (`B > R` linear 1.00 vs 0.64); Vesper
   warm orange (`R > B` linear 1.00 vs 0.17). Both visible discs.
2. **Flux on surfaces:** 83,333 lux vs 16,667 lux (5:1); the primary's
   terminator dominates, the secondary provides a distinct warm fill on the
   night side/terminator. On Medium only the primary casts shadows.
3. **Disc size and brightness:** radii 6.0e6 vs 3.2e6 (1.875:1 diameter);
   hot emissive peak 2.4e5 vs cool 1.4e5 (pre-exposure), i.e. hot disc is
   brighter and ~1.9× wider; both bloom, so the hot star is the unmistakable
   primary.
4. **Shadow priority:** dominant-star shadow is visible; secondary never
   shadows on Medium; High adds the secondary's (weaker, warm) shadow.

---

## 3. Shadows (implementation details)

### 3.1 Resources and components

- `DirectionalLightShadowMap` resource: `size = 1024` (Medium), `2048`
  (High); on Low no shadow-casting lights so the resource value is
  irrelevant. Must be a power of two (Bevy warns and corrects if not).
- Every `DirectionalLight` gets a `CascadeShadowConfig` component (required
  by `DirectionalLight`); set it from `CascadeShadowConfigBuilder` even when
  `shadow_maps_enabled = false` (default component is fine then).
- Shadow filtering: leave default `ShadowFilteringMethod::Gaussian`
  (`bevy_light` default) on all presets; `Temporal` requires TAA (not v0.1).

### 3.2 Cascade configurations

```rust
// Medium, native
CascadeShadowConfigBuilder {
    num_cascades: 2,
    minimum_distance: 1.0,
    first_cascade_far_bound: 1.0e4,
    maximum_distance: 2.0e6,
    overlap_proportion: 0.2,
}.build()
// -> bounds ≈ [1.0e4, 2.0e6] m

// Medium, wasm32/WebGL2: Bevy 0.20.1 supports only 1 cascade on WebGL2
CascadeShadowConfigBuilder {
    num_cascades: 1,
    minimum_distance: 1.0,
    first_cascade_far_bound: 2.0e6, // ignored for 1 cascade; set == max for clarity
    maximum_distance: 2.0e6,
    overlap_proportion: 0.2,
}.build()
// -> bounds = [2.0e6] m

// High, native only
// Astraea (primary):
CascadeShadowConfigBuilder {
    num_cascades: 4,
    minimum_distance: 1.0,
    first_cascade_far_bound: 1.0e3,
    maximum_distance: 1.0e7,
    overlap_proportion: 0.2,
}.build()
// -> bounds = [1.0e3, 2.154e4, 4.642e5, 1.0e7] m
//    (exponential: first * (max/first)^(i/(n-1)))
// Vesper (secondary): 1 cascade, maximum_distance = 2.0e6
CascadeShadowConfigBuilder {
    num_cascades: 1,
    minimum_distance: 1.0,
    first_cascade_far_bound: 2.0e6,
    maximum_distance: 2.0e6,
    overlap_proportion: 0.2,
}.build()
```

Platform cap: set `num_cascades = 1` whenever `cfg!(target_arch = "wasm32")`
(or a `webgl2` platform capability is true). Do not depend on
`cfg!(feature = "webgl")` inside `stellar-engine` unless the crate defines a
matching forwarded feature — that cfg checks the engine crate's features,
not Bevy's dependency features. Expose a testable
`LightingPlatformCaps { webgl2: bool }` resource, defaulted to
`cfg!(target_arch = "wasm32")`, so headless tests can exercise the WebGL2 cap
deterministically.

### 3.3 Casters and receivers

- `NotShadowCaster` on: star visuals, starfield, asteroids and comets on
  Low/Medium (only planets, moons, dwarf planets and ship cast on
  Low/Medium); on High asteroids/comets may cast.
- Receiver: all lit body surfaces (planets, moons, dwarfs, asteroids,
  comets, ship). Star visuals can be `NotShadowReceiver` (self-shadowing an
  emissive sphere is visually irrelevant).
- Bias: start with `DirectionalLight` defaults (`shadow_depth_bias = 0.02`,
  `shadow_normal_bias = 1.8`). Tune only if the shadow acceptance scene
  shows acne or peter-panning; record any change in the spec/ADR.

---

## 4. Quality presets (normative table)

Expose `LightingQuality { Low, Medium, High }` (resource) and apply it via
`StarLightSettings`/`LightingPlugin`. `Medium` is the default on native
740M and on WebGL2 (capped as below).

| Setting | Low | Medium (default) | High (native only) |
|---|---|---|---|
| Star lights | 2 `DirectionalLight` | 2 `DirectionalLight` | 2 `DirectionalLight` |
| Point lights | 0 | 0 | 0 (deferred; opt-in later only) |
| Shadow-casting lights | **0** | **1** (dominant star) | **2** (both stars) |
| `DirectionalLightShadowMap.size` | n/a | **1024** | **2048** |
| Cascades dominant | n/a | 2 native / **1 wasm32** | 4 |
| Cascades secondary | n/a | n/a (no shadow) | 1 |
| Cascade max distance | n/a | 2.0e6 m | 1.0e7 m (primary), 2.0e6 m (secondary) |
| Shadow casters in scene | none | planets/moons/dwarfs/ship | all bodies except stars/starfield |
| Bloom `max_mip_dimension` | 256 | 512 | 512 |
| Bloom `intensity` | 0.15 | 0.25 | 0.25–0.30 |
| MSAA | `Msaa::Off` | `Msaa::Off` | `Msaa::Sample4` |
| Exposure | EV100 15.0 | EV100 15.0 | EV100 15.0 (optional manual focus EV, §2.3) |
| 740M 1080p budget (p95) | ≤ 8.3 ms | ≤ 16.6 ms (60 fps) | not budgeted (opt-in) |

WebGL2 caps:

- Forced `Medium` (or `Low` if measured too slow); `High` maps to `Medium`.
- Always 1 cascade on wasm32, 1 shadow caster, 1024 map, no point lights,
  `Msaa::Off`.
- `Bloom`, `Hdr`, `AcesFitted`, `Exposure`, and ambient work in WebGL2.
- `AutoExposure`, ray tracing/Solari, volumetric fog, GI probes, and
  compute-dependent effects are not available/disabled.

Degradation order when reducing quality (must be reflected in code):
**point lights → secondary-star shadows → cascade count → shadow map size →
all shadows (Low)**.

---

## 5. Deferred techniques and capability detection

| Technique | Bevy 0.20.1 APIs (examples/crates) | Why deferred | Capability gate |
|---|---|---|---|
| Ray tracing / Solari | `examples/3d/solari.rs`, `solari_reflections.rs` | Requires hardware RT + backend support; Radeon 740M iGPU and WebGL2 cannot run it | Off-by-default cargo feature + runtime adapter RT feature probe; never required for v0.1; raster rig authoritative |
| GI probes / environment lighting | `bevy_light-0.20.1/src/probe.rs` (`LightProbe`, `IrradianceVolume`, `EnvironmentMapLight`); `examples/3d/irradiance_volumes.rs`, `reflection_probes.rs` | Baked/probe asset pipeline and fill cost; not needed for 2-star key light | Runtime/adapter + asset availability; off in v0.1 |
| Volumetric atmosphere / fog | `bevy_light-0.20.1/src/atmosphere.rs`, `volumetric.rs`; `examples/3d/atmosphere.rs`, `fog_volumes.rs` | Compute/froxel heavy; WebGL2 limits; 740M budget | Compile/runtime backend check (no WebGL2); off in v0.1 |
| Planet atmosphere scattering | `Atmosphere` + Bruneton LUT pipeline referenced in `pbr_lighting.wesl` imports | Custom planet shader/LUT pipeline and texture budget | Future feature; requires LUT assets and shader work |
| Auto exposure | `AutoExposure`/`AutoExposurePlugin` (`examples/3d/auto_exposure.rs`) | Compute-only; unavailable on WebGL2; pumping from star discs | Capability check if ever added; v0.1 uses fixed EV15 |
| PointLight star rig / cube shadows | `PointLight`, `PointLightShadowMap` | Cube texel resolution far too coarse at `3e8 m` (~4.6e5 m/texel at 1024) and 6 faces cost on 740M; WebGL2 fragile | Native-only opt-in; not in v0.1 presets |
| Star limb darkening / corona | custom shader | Standard emissive sphere + bloom suffices for v0.1 discs | Later shader pass |
| TAA / temporal shadow filtering | `ShadowFilteringMethod::Temporal` requires TAA | Not needed; MSAA off on Low/Medium | Later |

For WebGL2, note that WGSL baseline has no compute shaders and no f64;
therefore no deferred feature may be a compile/runtime dependency of the v0.1
default path.

---

## 6. What the v0.1 default delivers (summary)

- Two `DirectionalLight`s with 1/r² illuminance from authored per-star `I_v`
  (Astraea 83.3k lux, Vesper 16.7k lux at 3e8 m; 5:1).
- One shadow-casting dominant directional light on Medium (2 cascades ×
  1024 native, 1 × 1024 WebGL2), zero on Low, two on High (2048, native).
- Fixed EV100 = 15 exposure, ACES fitted tonemap, HDR, thresholded additive
  bloom (1.5) so only stars bloom, cool-blue ambient 250 cd/m².
- Stars are lit spheres with HDR emissive (`unlit: false`), blue-white
  Astraea and orange Vesper; planets are lit PBR spheres with terminators.
- No point lights, ray tracing, GI probes, volumetric atmosphere, or auto
  exposure in default v0.1.

---

## 7. Acceptance criteria

### 7.1 Screenshot checklist (vision; 16:9, 1280×720 or 1920×1080)

Capture at least three deterministic scenes (a `--screenshot`/scene-select
hook or golden test app is fine):

- **Scene A — spawn/parking orbit:** ship near Veyra; Veyra visible with
  shaded disc; at least one star visible or in a second framing.
- **Scene B — binary framing:** camera ~6e8 m from the stellar barycentre
  with both stars in frame and a planet/moon in foreground.
- **Scene C — shadow test:** planet (`R = 2.4e5 m`) with an occluder moon
  (`R = 6e4 m`) placed between the dominant star direction and the planet
  (e.g., planet at origin, star direction +X, moon at `(4e5, 0, 0)`), camera
  off-axis at ~`1e6 m` so both lit and shadowed surface are visible.

Pass criteria:

1. **Terminator on a planet:** the planet disc is visibly shaded from lit
   limb to dark limb; no flat uniform slab. Measured: luminance standard
   deviation across the planet disc ≥ 8/255 in sRGB, and at least 15% of
   disc pixels range from near-background to bright lit (>0.5 sRGB).
2. **Two distinct star colours:** both discs visible with round silhouettes
   (not quads, not lines, not full-frame). Hot centre has linear/sRGB
   `B > R`; cool centre has `R > B` (warm orange), with qualitatively
   blue-white vs amber visual appearance.
3. **Stars read unequal:** hot disc is visibly larger (~1.9× diameter) and
   brighter than the cool disc; no star fills >25% of frame height at the
   standard framing; star discs remain round with smooth bloom halos.
4. **Shadow from the dominant star:** in Scene C, the moon casts a clearly
   visible shadow on the planet (shadowed region ≥ 40% darker in sRGB
   luminance than the same albedo lit region). On Low, shadows are absent
   (expected); Medium/High pass.
5. **Bloom only on stars:** bright halo around both star discs; no visible
   halo on planet limbs, ship, or shadowed/highlighted planet regions. No
   pixel adjacent to a lit planet limb or ship edge exceeds the local
   background by more than the bloom-threshold margin (a few levels) — i.e.,
   bloom does not smear the beige/clipped surfaces.
6. **No clipped beige surfaces:** no region ≥ 20% of the frame with channel
   std < 2/255 (flat unshaded slab); no large lit surface with >5% of pixels
   at sRGB ≥ 240 in all channels; the bright 95th-percentile lit planet
   pixels stay below ~0.90 sRGB (not clipped cream/beige). Planet tints
   remain distinguishable and non-beige (e.g., Veyra brown, Ondine blue).
7. **Background:** space is dark (near-black/blue, not lifted brown); stars
   are points/round dots, not radial streaks (starfield regression check).
8. **Ship:** orange marker identifiable, does not occlude >15% of the frame,
   not glowing with bloom, not invisible.
9. **No HDR/NaN artifacts:** no black screen, no pure-white frame, no NaN
   speckles, no shadow-acne stripes in Scene C.
10. **HUD** (if visible): legible, correct reference frame, no missing-glyph
    tofu (cosmetic check carried from verification #1).

Store screenshots under `docs/` with a date/commit note; a vision reviewer
must sign off before M2/M3 lighting is marked done.

### 7.2 Performance budget (AMD Radeon 740M, Vulkan, 1080p, 254 bodies)

Measurement protocol: release build (document the profile), vsync off, native
1920×1080 window, 10 s run at spawn plus Scene C, report p50/p95/max frame
time (GPU+CPU total) and render CPU time. Physics at warp 1 should be
separately timed.

| Preset | Budget on 740M @ 1080p (p95) | Notes |
|---|---|---|
| Low (no shadows) | **≤ 8.3 ms** (≥120 fps headroom) | hard cap; should be comfortably under 16.6 ms |
| Medium (default) | **≤ 16.6 ms** (60 fps) | total frame; render ≤ 13 ms, physics ≤ 2 ms, UI/other ≤ 1.6 ms |
| High (native opt-in) | **not budgeted on 740M**; target ≤ 16.6 ms on RTX 4070-class | must not be default on 740M; WebGL2 never runs High |

- If Medium exceeds 16.6 ms p95 on the 740M, either optimize the render
  path (shadow caster filtering, sphere LOD/detail, bloom mip size) or make
  Low the 740M default and record the deviation; acceptance still requires
  one preset at ≥60 fps 1080p and default ≤33 ms.
- WebGL2 (wasm, browser on 740M) at 1280×720 Medium-capped: smoke test must
  render Scene A/B/C without shader errors; target p95 ≤ 33 ms (30 fps); if
  not met, default WebGL2 to Low.
- Memory: Medium shadow maps ≤ ~8 MB (2 × 1024² depth) plus render targets;
  High ≤ ~80 MB (5 × 2048² depth). Log GPU frame diagnostics during the
  benchmark run.

### 7.3 Headless tests (no GPU, `MinimalPlugins` + pure functions)

All lighting logic that does not require a renderer must be testable on CI
without GPU. Add/maintain these tests (names indicative):

1. **`illuminance_inverse_square_and_clamps`**: pure `illuminance_at(profile,
   r)` asserts Astraea at 3e8 m = 83,333 ±1 lux; Vesper = 16,667 ±1 lux;
   ratio 5.0 ±0.01; doubling distance quarters lux; clamps at 1 and 2e6 lux;
   zero/small distance clamps; non-finite distance returns clamp/no NaN.
2. **`profiles_are_data_driven`**: `StarLightProfiles` lookup for Astraea and
   Vesper returns the §2.2 tints/intensities; unprofiled star uses radius²
   fallback; two different `BodyId` orderings produce the same profiles
   (no id-parity coupling).
3. **`dominant_star_selects_shadow_caster`**: headless app with two stars
   and camera; at symmetric distances Astraea is dominant (83.3k > 16.7k);
   moving focus to 1e7 m from Vesper and 3e8 m from Astraea makes Vesper
   dominant; assert exactly one `shadow_maps_enabled == true` on Medium, 0
   on Low, 2 on High; verify `ShadowMap` resource size 1024/2048.
4. **`light_direction_f64_precision`**: place stars at barycentric
   ~1e9 m, origin offset, camera local ~100 m; compare system's light
   forward vector against an f64 reference direction normalized before f32
   cast, tolerance ≤1e-6 rad; also assert star at +X aims light toward -X
   (extend existing `headless_star_lights_aim_at_camera`).
5. **`exposure_calibration_catches_overexposure`**: assert camera uses
   `Exposure { ev100: 15.0 }` (or SUNLIGHT); compute expected linear radiance
   for a 0.6-albedo lambertian surface at 100,000 lux: `(0.6/π * 100_000) *
   Exposure::SUNLIGHT.exposure() ≈ 0.486`; assert it is in `[0.25, 0.7]`
   (with the old EV≈6.97 it would be ~124, failing the test).
6. **`star_material_is_lit_hdr_emissive`**: `material_for_kind(Kind::Star,
   0/1)` has `unlit == false`, `base_color` black, emissive max > 1e5 for
   both profiles, hot blue channel > red, cool red > blue, and
   `emissive * exposure` above bloom threshold 1.5.
7. **`bloom_only_on_stars`**: pure threshold math: planet peak exposure
   radiance < 0.9 < bloom threshold 1.5; star exposed emissive > 1.5 for
   both; ship emissive * exposure < 1.5. Assert camera has `Bloom`,
   `Tonemapping::AcesFitted`, `Exposure`, `Hdr`.
8. **`preset_table_and_webgl2_cap`**: pure `resolve_preset(quality,
   platform_caps)` asserts Low 0 casters, Medium 1 caster/1024/2 cascades,
   High 2/2048/4+1 cascades; with `platform_caps.webgl2 = true`, High maps
   to Medium and `num_cascades == 1`; point lights always 0 in v0.1.
9. **`shadow_caster_tags`**: headless spawn of a star and planet visual via
   `BodyRenderPlugin` (no GPU) asserts star has `NotShadowCaster` (and
   `NotShadowReceiver` as configured), planet does not; asteroid/comet
   behaviour per preset on Medium/Low.
10. **`ambient_is_ev15_visible`**: `GlobalAmbientLight.brightness == 250.0`,
    color cool blue; expected ambient linear contribution at EV15 in
    `[0.002, 0.008]` for 0.6 albedo (not 0 and not clipping).
11. **`plate_emissive_not_bloom`**: ship material emissive max * exposure
    < 1.5 and > 0.2 (visible orange, no bloom).

No test in this list may require `RenderPlugin`, a window, or a GPU.

---

## 8. Current implementation deviations and rendering-fix worker next steps

Files inspected: `crates/stellar-engine/src/render/lighting.rs`,
`crates/stellar-engine/src/render/body_render.rs` (plus demo
`crates/stellar-demo/src/main.rs`, `system.rs`).

Ordered fixes for the rendering-fix worker:

**P0 — fixes the verification-1 failures**

1. **Exposure/illuminance mismatch (suspect for flat beige).**
   `StarLightSettings::default()` sets `base_illuminance = 100_000.0` and
   `camera = PhysicalCameraParameters { f/1.0, 1/125, ISO 100, ... }`, whose
   EV100 is `log2(125) ≈ 6.97`. Bevy applies exposure to lit PBR output, so
   this is ~8 stops (256×) overexposed: any lit surface clips to uniform
   cream/beige (matches verification-1 RGB ≈ (231,219,194), std ~0.5/255).
   Change the default camera post insertion to
   `Exposure { ev100: 15.0 }` (`Exposure::SUNLIGHT`), and add the
   calibration test in §7.3.5. Keep the physical-camera helper only if
   callers pass f/16 1/125 ISO100 (EV≈15).
2. **Stars render black / no discs.** `body_render.rs::material_for_kind`
   sets `Kind::Star` to `unlit: true`, `base_color: Color::BLACK`,
   `emissive: (8,9,14)/(14,7,2)`. In Bevy 0.20.1 the unlit PBR branch
   outputs only `base_color` and skips `apply_pbr_lighting`, which is where
   `emissive` is added (`pbr.wesl` lines ~83–88; `pbr_functions.wesl`
   ~821–850). Remove `unlit: true` (set `unlit: false`) and use HDR
   emissive per §2.2 (`Astraea (1.7e5,2.0e5,2.4e5)`, `Vesper
   (1.4e5,0.7e5,0.3e5)`); keep `base_color: BLACK`, `fog_enabled: false`.
   Even the old emissive 14 would be only ~0.0004 exposed at EV15, so the
   HDR scale change is mandatory after fix 1.
3. **No 1/r² falloff and non-data-driven colour.**
   `lighting.rs::illuminance_for_star` scales only by
   `(radius/reference_radius)²` clamped `[0.25, 4] × base_illuminance` and
   ignores star distance; `star_light_color` uses `BodyId.0 % 2`. Replace
   with `StarLightProfile { luminous_intensity_cd, color, emissive }`
   profiles keyed by `BodyId` (demo inserts Astraea/Vesper per §2.2) and
   `E = I_v / max(r, radius)²` computed at the f64 focus sample position
   (§1.1). Keep a radius² fallback only for unprofiled stars.
4. **Bloom threshold 0.** `ensure_camera_post_settings` inserts
   `Bloom::NATURAL` (`prefilter.threshold = 0.0`, energy-conserving), which
   scatters all bright pixels, including lit planets/background, and is not
   the §2.6 look. Use the additive thresholded `Bloom` config in §2.6
   (`threshold = 1.5`, `threshold_softness = 0.5`, `Additive`), and insert
   `Hdr` explicitly (Bloom `#[require(Hdr)]` makes it implicit, but explicit
   is clearer and testable).

**P1 — lighting design core**

5. **Shadows disabled everywhere.** `sync_star_lights` spawns every light
   with `shadow_maps_enabled: false` and no `CascadeShadowConfig`. Implement
   §3: insert `DirectionalLightShadowMap` (1024 Medium), pick dominant star
   by computed E, enable shadows on it per preset, attach
   `CascadeShadowConfigBuilder` with pocket-scale bounds (`first 1e4,
   max 2e6` Medium native; force 1 cascade on wasm32; High per §3.2). Add
   `NotShadowCaster` to star and starfield visuals (needs small change in
   `body_render.rs`/`starfield.rs`), and make asteroids/comets
   `NotShadowCaster` on Low/Medium.
6. **No quality preset ladder.** Add `LightingQuality { Low, Medium, High }`
   + `LightingPlatformCaps { webgl2 }` and apply the §4 table (shadow map
   size resource, cascade counts, shadow caster count, bloom mip, MSAA).
   WebGL2/High must cap to Medium/1 cascade. Default Medium on 740M/native
   and WebGL2; Low must be measurable ≤8.3 ms.
7. **f64 light direction.** `sync_star_lights` currently does
   `camera_pos - origin.to_local(star.position)` in f32 local space. Per
   ADR-0002 §7 and §1.1, compute the star→sample vector in f64 barycentric
   space (star.position vs focus body or origin+camera local as f64),
   normalize in f64, cast to `Vec3`, then `transform.look_to(dir, Vec3::Y)`.
   Guard degenerate direction by keeping previous orientation.
8. **Ambient too dark at EV15.** `StarLightSettings::default` sets
   `ambient_brightness = 1.0` cd/m², which is invisible after EV15. Set
   `250.0` and `Color::srgb(0.55,0.65,0.85)` per §2.5. (Current
   `apply_ambient_light` writes color/brightness each frame; keep
   idempotent.) Note `LightingPlugin` uses `init_resource::<GlobalAmbientLight>()`;
   prefer inserting/overwriting the spec values once on plugin build,
   respecting a game override if present.

**P2 — polish / acceptance**

9. **Ship marker emissive too dim at EV15.** `body_render.rs` ship
   `emissive: (4.0, 1.2, 0.15)` becomes ~1e-4 exposed and invisible.
   Change to ~`(3.0e4, 9.0e3, 1.2e3)` (exposed orange ~0.76 max, below bloom
   threshold 1.5). Keep base orange. Verify ship silhouette is not occluding
   the frame.
10. **Add headless tests** §7.3 (1–11) to `lighting.rs`/`body_render.rs`
    using `MinimalPlugins` and pure helpers; keep the existing headless
    `LightingPlugin` + `BodyRenderPlugin` test style.
11. **Manual verification:** run the 3 acceptance scenes at 16:9, measure
    frame times on the 740M at 1080p for Low/Medium, and record results in
    `docs/verification-2.md` (or update this spec with measured values).

**Known interactions / cautions**

- The flat beige quad in `verification-1.md` is not only an exposure issue:
  geometry/camera framing (ship scale vs chase camera, or a planet face
  filling the frame) is a separate bug in the demo/render path; fix both.
  The exposure fix is the single most likely reason the visible surface was
  *completely unshaded* (clipped) rather than merely too close.
- `body_render.rs` uses `visual_scale(Ship, radius) = radius * 0.6` and an
  orange emissive marker now, but verification-1's 71%-frame beige quad
  likely predates that change; re-shoot landscape 16:9 after fixes rather
  than relying on `docs/screenshot-1.png`.
- `starfield.rs` is `unlit: true`: exposure does not affect it (unlit skips
  exposure), which is acceptable for a fixed-brightness background; keep its
  pixels below bloom threshold and tag it `NotShadowCaster` /
  `NotShadowReceiver`. Do not convert it to lit unless you want it dimmed by
  exposure.
- Do not apply exposure twice: PBR already multiplies lit+emissive output by
  `view.exposure`; only set `Exposure` once on the camera.
- Do not add `AutoExposure` to fix outer-planet dimness; that requires
  compute (WebGL2 unsupported) and destabilizes screenshots. Fixed EV15 is
  the v0.1 contract.

---

## 9. Open verification items (not blocking code start)

- Tune `Vesper` luminous ratio/emissive and ambient brightness after the
  first accepted screenshots; record final numbers here and in ADR-0005.
- Confirm `Bloom` threshold 1.5 yields halo on stars and zero halo on the
  brightest planet tint (Vesper warm fill + Astraea blue-white) under ACES.
- Confirm Medium cascade bounds (`1e4–2e6 m`) produce usable moon-on-planet
  shadows in Scene C on the 740M; if too coarse, lower `maximum_distance` or
  raise map size, staying within the 16.6 ms budget.
- Measure whether Medium actually holds ≤16.6 ms at 1080p on the 740M with
  254 spheres; if not, reduce sphere detail/ship shadow flag/asteroid
  casters before flipping default to Low.
