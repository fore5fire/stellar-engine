# ADR-0005: v0.1 Multi-star lighting rig, exposure model, and quality presets

- **Status:** Proposed (implementation and acceptance tests pending; see
  `docs/lighting-spec.md` for the implementable specification and the
  worker-facing deviation list)
- **Date:** 2027-01-01
- **Supersedes / refines:** advisor review #1 §4.5 (R6); PLAN M2 lighting
  bullet; `docs/verification-1.md` findings 1, 2, 4 and top-5 fix 4.

## Context

The demo system has two unequal stars in a tight binary:

| Star | Mass (kg) | Radius (m) | Intended colour |
|---|---:|---:|---|
| Astraea | 1.2e29 | 6.0e6 | hot blue-white |
| Vesper | 3.0e28 | 3.2e6 | cool orange/amber |

Bodies are rendered in an f64-origin-subtracted local frame
(`FrameOrigin::to_local`) in Bevy 0.20.1. The pocket system spans roughly
`3e8–9e8 m` from the stellar barycentre; orbital distances are ~50× the
binary separation of ~3e7 m, so both stars are almost the same distance from
any planet and their relative apparent brightness is dominated by their
luminosity ratio, not by 1/r² differences between the two stars at one body.
Across the *system*, however, flux does fall by ~9× from the inner planet
(`3e8 m`) to the outer planet (`9e8 m`).

Bevy 0.20.1 physical lighting facts verified in the vendored crate/example
sources (see §"API citations" below):

- `DirectionalLight.illuminance` is in lux; the shader premultiplies
  `color * illuminance` (`bevy_pbr-0.20.1/src/render/light.rs`,
  `pbr_lighting.wesl`). Directional shadows are cascaded shadow maps; the
  default `DirectionalLightShadowMap.size` is 2048 and the default cascade
  builder uses 4 cascades on native but **only 1 cascade on WebGL2**
  (`bevy_light-0.20.1/src/cascade.rs`).
- `PointLight.intensity` is documented and consumed as **luminous power in
  lumens** (`point_light.rs`; `render/light.rs` divides by `4π` to get
  candela per steradian). Point-light shadows use a 6-face cube map
  (`PointLightShadowMap`, default 1024).
- `GlobalAmbientLight.brightness` is in **cd/m²** (`ambient_light.rs`).
- An `Exposure` component has `ev100`; `Exposure::SUNLIGHT` is EV100 = 15.0
  and `exposure() = 2^-ev100 / 1.2`. `Exposure::from_physical_camera` with
  the `PhysicalCameraParameters::default()` (f/1, 1/125 s, ISO 100) produces
  **EV100 ≈ 6.97**, which is calibrated for an indoor-scale scene, not for
  100,000 lux sunlight. Bevy's own `examples/3d/lighting.rs` pairs that
  camera with 1000 lux (`OVERCAST_DAY`) and 100k-lumen point lights, not
  100k-lux directional sunlight.
- The PBR shader applies exposure to lit and emissive output
  (`view.exposure * (transmitted + direct + indirect) + emissive_light`,
  with `emissive_light *= view.exposure`; `pbr_functions.wesl`), but **an
  `unlit: true` material bypasses `apply_pbr_lighting` and outputs only
  `base_color`** (`pbr.wesl`), so `emissive` is ignored on unlit materials.
  This directly affects the current star material.
- `Bloom` requires `Hdr` and runs on HDR values; `Bloom::NATURAL` has
  `prefilter.threshold = 0` (everything contributes), while non-zero
  prefilter thresholds are documented as needing
  `BloomCompositeMode::Additive` (`bevy_post_process-0.20.1/src/bloom/settings.rs`).
- `AutoExposure` requires compute shaders and is explicitly unavailable on
  WebGL (`examples/3d/auto_exposure.rs` module docs).
- `NotShadowCaster` / `NotShadowReceiver` exist in `bevy_light` and are
  re-exported as `bevy::light::*`.

Constraints:

- Must run on the local **AMD Radeon 740M** integrated GPU (Vulkan) and in
  **WebGL2** (wasm) with the workspace feature set in PLAN §4.6. Integrated
  GPU + WebGL2 rules out compute-dependent effects as defaults and makes
  multi-light shadow maps the first cost to cut.
- `docs/verification-1.md` shows no shaded surface, no visible stars, no
  bloom, and a flat clipped beige quad covering ~71% of the frame. The
  lighting/exposure pipeline must have explicit acceptance criteria that
  catch clipping and invisible emissive stars.
- `docs/adr/0002-units-and-frames.md` §7 requires light directions to be
  computed in f64 before casting to f32; no raw system-scale Transform
  arithmetic for light direction.

## Decision

### 1. v0.1 default light rig: one `DirectionalLight` per star

Use **two `DirectionalLight`s**, one per `Kind::Star` body, for all v0.1
presets on both native Vulkan and WebGL2.

- **Direction:** computed in f64 as `normalize(sample_position - star_position)`,
  where `sample_position` is the active camera/focus position converted back
  to barycentric f64 (or the focus body's f64 position when available), then
  cast to `Vec3` and applied with `Transform::look_to(dir, Vec3::Y)` so the
  light's `-Z` forward axis (the shine direction) points star → scene. Never
  derive this from an f32 local `Transform` at system scale (ADR-0002 §7).
- **Illuminance:** each star has an authored presentation luminous intensity
  `I_v` in candela, and the directional light's illuminance at the sample
  point is `E = I_v / max(r, r_min)^2`, clamped to `[E_min, E_max]`
  (`1 lux` … `2.0e6 lux`). This gives the required 1/r² falloff from a chosen
  luminosity model while keeping the cheap directional shadow path.
- **Why directional, not point:** a `PointLight` per star has true falloff
  within a frame, but its shadow is a 6-face cube map covering 4π steradians
  from the star. At a planet distance of `3e8 m`, a 1024² cube face spans
  90°, i.e. ~`4.6e5 m/texel` — a 2.4e5 m planet is ~0.5 texel and cast
  shadows are unusable. A directional cascade focused on the camera region
  gives ~`1e3 m/texel` at `1e6 m` with the same map budget. Two cube-shadow
  passes × 6 faces also cost more than one or two directional cascades on
  the 740M. Point lights are therefore **specified but not enabled in any
  v0.1 preset**; their exact reference values are in `docs/lighting-spec.md`
  for a future opt-in near-star/local rig.
- **Approximation documented:** directional lights are uniform across the
  frame and use the camera/focus distance for every body's flux. A distant
  outer planet visible in the same frame as an inner planet is lit as if it
  were at the camera distance. This is acceptable for v0.1 because the
  focused body dominates the screen and distant bodies are small; it is
  recorded here per PLAN ground rule 6.

### 2. Authored per-star profiles (not `BodyId % 2`)

The engine exposes a `StarLightProfile` (luminous intensity in cd, `Color`,
HDR star emissive radiance, optional shadow priority) and a resource keyed
by `BodyId`, populated by the demo from `docs/demo-system.md` / system data.
Unprofiled stars get a radius-scaled neutral fallback. Colour and luminosity
are data, not derived from `BodyId` parity. Reference values (exact table in
the spec):

| Star | `I_v` (cd) | `DirectionalLight.illuminance` at 3e8 m | Colour (`Color::srgb`) | Star emissive (linear HDR) |
|---|---:|---:|---|---|
| Astraea | 7.5e21 | 83,333 lux | (0.82, 0.90, 1.00) | (1.7e5, 2.0e5, 2.4e5) |
| Vesper | 1.5e21 | 16,667 lux | (1.00, 0.72, 0.45) | (1.4e5, 0.7e5, 0.3e5) |

Total at the inner planet (`3e8 m`) is 100,000 lux, calibrated to
`Exposure::SUNLIGHT` (EV100 15). Luminous intensity ratio is 5:1; Vesper
contributes ~17% of surface flux, clearly subordinate but visibly warm fill
on the night side/terminator. A strict blackbody T⁴ model would make Vesper
~59× weaker at these radii/temperatures (and ~90× weaker bolometrically);
that is unreadable and is rejected as an art-directed approximation.

### 3. Exposure / tonemapping / bloom

- **Exposure:** fixed `Exposure { ev100: 15.0 }` (`Exposure::SUNLIGHT`) for
  all v0.1 presets. Do **not** use `Exposure::from_physical_camera` with
  `PhysicalCameraParameters::default()` (EV100 ≈ 6.97), which is ~8 stops
  too bright for 100k lux and clips lit surfaces to flat cream.
- **AutoExposure:** not used in v0.1. Bevy `AutoExposure` is compute-only and
  unavailable on WebGL2; it is also vulnerable to pumping when star discs
  enter frame. An optional manual focus-adaptive EV policy
  (`clamp(15.0 + log2(E_focus/100_000), 12.0, 18.0)`, smoothed) is specified
  for High but is not required for the default acceptance path.
- **Tonemapping:** `Tonemapping::AcesFitted` (no LUT feature dependency,
  desaturates highlights to white; matches the existing choice).
- **HDR:** insert `Hdr` explicitly (`Bloom` also `#[require(Hdr)]`).
- **Bloom:** explicit config with `prefilter.threshold = 1.5`,
  `threshold_softness = 0.5`, `BloomCompositeMode::Additive`,
  `intensity = 0.25`, `low_frequency_boost = 0.7`,
  `low_frequency_boost_curvature = 0.95`, `high_pass_frequency = 1.0`,
  `max_mip_dimension = 512`. Because exposure is applied in the PBR shader
  before bloom, this thresholds exposed radiance: star discs sit at ~4–6
  exposed units (bloom), while lit planet surfaces sit below ~0.9 and ship
  marker below ~0.8 (no bloom).
- **Ambient:** `GlobalAmbientLight` with cool blue `Color::srgb(0.55, 0.65,
  0.85)` and `brightness = 250.0` cd/m². This is a dim night-side fill at
  EV100 15, not a second light source.
- **Star material:** stars must be **lit PBR spheres with `unlit: false`**
  and `emissive` in HDR linear radiance (~1e5 scale as in the table),
  `base_color: BLACK`, `fog_enabled: false`. An `unlit: true` star with
  black base colour renders black because the unlit branch ignores
  `emissive` (`pbr.wesl`). Star discs are ordinary sphere meshes scaled to
  the star radius; bloom adds a soft halo without turning them into
  screen-filling quads.

### 4. Shadows

- **Medium (default):** exactly **one shadow-casting light** — the star with
  the larger computed illuminance at the sample point (Astraea at spawn, but
  selected dynamically so a flyby of Vesper switches caster). The other star
  never casts shadows.
  - `DirectionalLightShadowMap { size: 1024 }`.
  - Native cascade config: 2 cascades, `minimum_distance = 1.0 m`,
    `first_cascade_far_bound = 1.0e4 m`, `maximum_distance = 2.0e6 m`,
    `overlap_proportion = 0.2` (bounds ~`[1e4, 2e6] m`).
  - Wasm/WebGL2: forced to **1 cascade** at `1024`, `maximum_distance =
    2.0e6 m`, because Bevy 0.20.1 only supports one cascade on WebGL2
    (`cascade.rs` builder comment). Same single caster.
- **Low:** **zero** shadow-casting lights (shadows disabled; bloom/HDR/ACES
  retained).
- **High (native only; not WebGL2):** two shadow-casting directional lights:
  - `DirectionalLightShadowMap { size: 2048 }` (shared resource).
  - Astraea: 4 cascades, `minimum_distance = 1.0 m`,
    `first_cascade_far_bound = 1.0e3 m`, `maximum_distance = 1.0e7 m`,
    `overlap_proportion = 0.2` (bounds ~`[1e3, 1e7] m`).
  - Vesper: 1 cascade, `maximum_distance = 2.0e6 m`.
  - WebGL2 caps High → Medium (WebGL2 never runs High).
- **Caster filtering:** star visuals and the starfield are
  `NotShadowCaster` (and the starfield `NotShadowReceiver`). Planets, moons,
  dwarf planets and ship cast and receive shadows. Asteroids/comets cast
  shadows only on High; on Low/Medium they are `NotShadowCaster` to keep the
  shadow pass small at N=254. Shadow biases start at Bevy defaults
  (`shadow_depth_bias = 0.02`, `shadow_normal_bias = 1.8` for directional);
  tune only if the acceptance shadow scene shows acne or peter-panning.

### 5. Quality-preset ladder (degrades shadows first; point lights never in v0.1)

| | Low | Medium (default) | High (native only) |
|---|---|---|---|
| Star rig | 2 `DirectionalLight` | 2 `DirectionalLight` | 2 `DirectionalLight` |
| Point lights | 0 | 0 | 0 (deferred; opt-in later) |
| Shadow casters | 0 | 1 (dominant star) | 2 (both stars) |
| `DirectionalLightShadowMap.size` | n/a | 1024 | 2048 |
| Cascades | n/a | 2 native / **1 WebGL2** | Astraea 4, Vesper 1 |
| Shadow max distance | n/a | 2.0e6 m | 1.0e7 m / 2.0e6 m |
| Bloom `max_mip_dimension` | 256 | 512 | 512 |
| MSAA | Off | Off | `Sample4` |
| Exposure | EV100 15 | EV100 15 | EV100 15 (optional focus-adaptive) |
| Target | 740M 1080p ≤8.3 ms | 740M 1080p ≤16.6 ms | not budgeted on 740M; ≤16.6 ms on RTX 4070-class |

Degradation order when stepping down: **(1) point lights** (none in v0.1;
when a future mode adds them, they are dropped before any shadow), **(2)
secondary-star shadows**, **(3) cascade count**, **(4) shadow map size**,
**(5) shadows entirely** (Low).

### 6. Deferred (with capability detection notes)

- **Ray tracing / `bevy_solari`:** deferred. Requires hardware RT and a
  compatible backend; the Radeon 740M integrated part and WebGL2 cannot run
  it. Keep behind a runtime capability check/adapter-info gate and an
  off-by-default feature flag; raster rig is authoritative for v0.1.
- **GI probes (`LightProbe`/`IrradianceVolume`/`EnvironmentMapLight`), SSR:**
  deferred; requires baked/probe assets and adds fill cost; WebGL2 limits
  apply.
- **Volumetric atmosphere/fog (`Atmosphere`, `FogVolume`, `VolumetricFog`):**
  deferred; volumetric froxels are compute-heavy and not a default on 740M
  or WebGL2.
- **Planet atmosphere scattering:** deferred; custom planet shader/Bruneton
  LUT pipeline later.
- **`AutoExposure`:** deferred (compute-only, WebGL2-incompatible).
- **PointLight star rig / cube shadows:** deferred; values specified for a
  future opt-in close-range mode only.
- **Star limb darkening / corona shader:** deferred; v0.1 uses a constant
  emissive sphere + bloom.

### 7. Acceptance (summary; full checklist/thresholds in `docs/lighting-spec.md`)

- Screenshot checks: planet terminator visible (non-flat shading), two
  distinct star colours (blue-white vs orange), unequal star sizes/brightness,
  shadow from the dominant star in a deterministic alignment scene, bloom
  halo on stars only (not planets/ship), no clipped/uniform beige surfaces,
  stars are discs not quads, ship marker visible and not framing-filling.
- Perf: 740M Vulkan 1080p p95 frame time ≤16.6 ms on Medium (default), ≤8.3
  ms on Low, with 254 bodies; High is opt-in and unbudgeted on 740M. WebGL2
  capped at Medium (1 cascade) and must render the smoke scene without
  shader/shadow failures.
- Headless tests (no GPU) cover the 1/r² model, profile values and dominance
  selection, f64 light direction, exposure/illuminance sanity (catches the
  ~8-stop mismatch), star material lit+HDR invariants, shadow-caster preset
  table and WebGL2 cascade cap, ambient, and `NotShadowCaster` tagging.

## Alternatives considered

1. **`PointLight` per star with cube shadows (default):** rejected for v0.1.
   True inverse-square within a frame is attractive, but cube shadow texel
   resolution is ~400× worse than a focused directional cascade at planet
   distances for the same map size, and two 6-face shadow passes are too
   expensive on the 740M and fragile on WebGL2. Kept as a deferred opt-in
   close-range mode with reference values in the spec.
2. **Single directional light from the binary barycentre:** cheaper, but
   cannot show the two stars' different colours or relative flux, and cannot
   satisfy "two unequal stars read as unequal". Rejected.
3. **Custom PBR shader computing per-star 1/r² per fragment (including
   body-specific light positions):** physically best, but requires custom
   material/pipeline integration, loses Bevy's built-in light clustering and
   shadow pipeline, and is too much scope for v0.1. Rejected; note as a
   future upgrade alongside point lights.
4. **Directional light per star with constant illuminance (radius² only,
   no distance falloff):** simple (current code), but wrong across a 3×
   distance range in the pocket system and hides the binary geometry.
   Rejected.
5. **Bevy `AutoExposure`:** rejected for v0.1 (compute-only → no WebGL2,
   exposure pumping from star discs, non-deterministic screenshots).
6. **Unlit HDR `base_color` stars:** unlit ignores exposure and HDR values
   need >1 linear colors; using the lit+`emissive` path is the Bevy bloom
   example's pattern and keeps stars exposure-consistent. Rejected.
7. **Solari/ray-traced lighting as default:** rejected; hardware/WebGL2
   constraints and scope. Raster fallback is the v0.1 contract.

## Consequences

**Positive**

- One cheap, well-supported directional CSM path works on native 740M and
  WebGL2, with a clean preset ladder that can hit 60 fps at 1080p on Medium
  and drop shadows before anything else.
- Photometric units and exposure are pinned down (lux / cd / cd/m², EV100
  15); the ~8-stop overexposure bug is explicitly called out as a testable
  regression check.
- Stars become real HDR emissive discs via the lit material path, and bloom
  is thresholded to stars only.
- Per-star data (colour, luminosity, emissive) is engine-agnostic and
  data-driven, not tied to demo `BodyId` ordering.
- Deferred techniques have capability notes so workers do not accidentally
  depend on compute/RT or WebGL2-unsupported features.

**Negative / costs**

- Directional rig is spatially approximate: all bodies in a frame share the
  camera/focus distance's illuminance and the camera-aimed direction;
  distances within a single frame are not per-body correct. Acceptable for
  v0.1, documented in spec; a future point/custom-shader rig replaces it.
- Two stars' illuminance is evaluated at camera/focus each frame, so flying
  toward a star brightens the whole frame; fixed EV15 will clip close to a
  star (expected for a stellar flyby; High's optional focus-adaptive EV
  mitigates only partially).
- High's two casters with a shared 2048 map is memory-heavy (~5 cascades ×
  2048²); it must stay opt-in and off on WebGL2/740M default.
- Star brightness is art-directed (Vesper 5:1 in luminous intensity, not
  blackbody-consistent ~59:1); documented approximation, may need tuning
  once screenshots are reviewed.
- Shadow cascade distances are in metres at pocket scale (`1e4–2e6 m`),
  unlike Bevy's default human-scale 150 m; workers must override defaults or
  shadows will be invisible at system scale.

**Impact on current implementation (summary; detailed worker list in
`docs/lighting-spec.md` §8)**

1. `lighting.rs` uses `Exposure::from_physical_camera(default)` (EV100
   ≈ 6.97) with 100,000 lux → ~8 stops overexposed; change to EV100 15.0.
2. `body_render.rs` marks stars `unlit: true` with `base_color: BLACK` and
   `emissive: 8–14`; unlit ignores emissive, so stars render black. Use
   `unlit: false` and HDR emissive ~1e5 scale (consistent with EV15).
3. `illuminance_for_star` ignores 1/r² and uses radius² only; replace with
   per-star `I_v / r²` at the focus with clamps.
4. `lighting.rs` disables all shadows (`shadow_maps_enabled: false`) and
   hard-codes colour by `BodyId % 2`; implement profiles, shadow preset, and
   `NotShadowCaster` tagging.
5. Bloom is `Bloom::NATURAL` (threshold 0 → bleeds onto bright surfaces);
   switch to thresholded additive bloom and make ship emissive scale with
   EV15 (`~3e4` pre-exposure, below bloom threshold).
6. Ambient brightness 1.0 cd/m² is invisible at EV15; set ~250 cd/m² cool
   blue.

**Verification required before acceptance:**

- Headless unit/integration tests listed in `docs/lighting-spec.md` §7.3
  pass without a GPU.
- Screenshot acceptance scenes (§7.1) captured at 16:9 1280×720 or
  1920×1080 and reviewed by vision; all checks in §7.1 pass.
- Perf table (§7.2) measured on the local Radeon 740M at 1080p for Medium
  and Low; WebGL2 smoke run passes at Medium cap.

## API citations (Bevy 0.20.1, vendored registry sources)

Paths are under `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`:

- `bevy-0.20.1/examples/3d/lighting.rs` — `Exposure`,
  `PhysicalCameraParameters`, `GlobalAmbientLight { brightness }`,
  `DirectionalLight { illuminance, shadow_maps_enabled }`,
  `CascadeShadowConfigBuilder`.
- `bevy-0.20.1/examples/3d/bloom_3d.rs` — camera `Tonemapping`,
  `Bloom::NATURAL`, HDR emissive `LinearRgba::rgb(...)` values, and the
  note that a desaturating tonemapper is recommended.
- `bevy-0.20.1/examples/3d/auto_exposure.rs` — `AutoExposure` /
  `AutoExposurePlugin` import path and the "requires compute shader …
  not available on WebGL" note.
- `bevy-0.20.1/examples/3d/skybox.rs` — `Skybox` component on camera
  (deferred starfield alternative).
- `bevy_light-0.20.1/src/directional_light.rs` — `DirectionalLight` fields
  (`illuminance`, `shadow_maps_enabled`, bias defaults),
  `DirectionalLightShadowMap { size }`.
- `bevy_light-0.20.1/src/cascade.rs` — `CascadeShadowConfigBuilder`
  (`num_cascades`, `minimum_distance`, `maximum_distance`,
  `first_cascade_far_bound`, `overlap_proportion`), exponential cascade
  bounds, and the WebGL2 single-cascade builder default.
- `bevy_light-0.20.1/src/point_light.rs` — `PointLight` (`intensity` in
  lumens, `range`, `radius`, `shadow_maps_enabled`, `shadow_map_near_z`),
  `PointLightShadowMap { size }`.
- `bevy_light-0.20.1/src/ambient_light.rs` — `AmbientLight` and
  `GlobalAmbientLight` (`brightness` in cd/m², default 80.0).
- `bevy_light-0.20.1/src/lib.rs` — `NotShadowCaster`/`NotShadowReceiver`,
  `ShadowFilteringMethod`, re-exports (`bevy_internal-0.20.1/src/lib.rs`
  maps `bevy::light` to `bevy_light`).
- `bevy_camera-0.20.1/src/camera.rs` — `Exposure { ev100 }`,
  `EV100_SUNLIGHT = 15.0`, `Exposure::from_physical_camera`,
  `PhysicalCameraParameters` default (EV100 ≈ 6.97).
- `bevy_camera-0.20.1/src/components.rs` — `Hdr`.
- `bevy_post_process-0.20.1/src/bloom/settings.rs` — `Bloom` fields,
  `Bloom::NATURAL`, `BloomPrefilter`, `BloomCompositeMode`, `#[require(Hdr)]`,
  and the non-zero-prefilter/Additive recommendation.
- `bevy_core_pipeline-0.20.1/src/tonemapping/mod.rs` — `Tonemapping`
  variants including `AcesFitted` (LUT-free path).
- `bevy_pbr-0.20.1/src/render/light.rs` — directional illuminance upload
  (line ~868), point intensity `lumens / 4π` (line ~574), colour premultiply
  with intensity (lines ~1378, ~1417).
- `bevy_pbr-0.20.1/src/render/pbr.wesl` — unlit branch outputs
  `base_color` only (skips `apply_pbr_lighting`, hence skips emissive).
- `bevy_pbr-0.20.1/src/render/pbr_lighting.wesl` — Lambert diffuse /π,
  directional and point lighting formulas.
- `bevy_pbr-0.20.1/src/render/pbr_functions.wesl` — `emissive_light *=
  view.exposure` and final `view.exposure * (...)`.
