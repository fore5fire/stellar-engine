# ADR-0014: Planetary atmosphere — precomputed Rayleigh/Mie LUT shells

- **Status:** Proposed (decision contract for v0.3; no code changes in this
  ADR)
- **Date:** 2027-01-07
- **Supersedes/extends:** extends ADR-0005 / `docs/lighting-spec.md` §5
  (deferred-techniques table, "planet atmosphere scattering" row) and
  ADR-0008 §2 (per-phase GPU budget) for the atmospheric shell only. The
  lighting preset table, exposure, bloom threshold, `resolve_preset`,
  `FrameOrigin`/`ActiveFrame` semantics (ADR-0002, ADR-0011), LOD rules and
  the perf measurement protocol (ADR-0008) remain authoritative.
- **Inputs read:** `docs/research/atmosphere.md` (whole document),
  `docs/lighting-spec.md` (§1.1, §1.2, §2.2, §2.6, §2.8, §2.9, §4, §5,
  §7.1–7.3), `docs/adr/0008-perf-budget-and-lod.md`, plus
  `docs/adr/0011-eva-nested-frames.md` (§1 frames, §4.2 surface deferred)
  for the frame/interior boundary.
- **Research basis:** `docs/research/atmosphere.md` is the primary brief;
  its model, LUT layout, per-planet parameter table and acceptance criteria
  are adopted by reference here. This ADR freezes the *choice* between the
  three candidate techniques, the two-star evaluation rule, the perf
  budget, and the v0.3 sequencing.

## Context

v0.1/v0.2 render each planet as the shared unit icosphere with a flat
`StandardMaterial` (`crates/stellar-engine/src/render/body_render.rs`); no
body has an atmosphere. `docs/lighting-spec.md` §5 defers "planet
atmosphere scattering" pending "custom planet shader/LUT pipeline and
texture budget", and `docs/research/atmosphere.md` §0–§9 now specifies that
pipeline.

The binding constraints on any atmosphere design are:

- **AMD Radeon 740M** (Vulkan, 1080p, Medium default): total frame p95
  ≤ 16.6 ms, render GPU phase ≤ 11.0 ms (ADR-0008 §2). Atmosphere is a new
  line item inside that existing budget, not a new budget.
- **WebGL2 (wasm, 720p, Medium-capped, p95 ≤ 33 ms)**: no compute shaders,
  no baseline f64, float-texture filtering extension-gated
  (`OES_texture_half_float_linear`). Any feature gated on compute fails
  silently on Bevy's precedent (lighting-spec §5, research §7).
- **Two unequal stars**, computed in f64 barycentric and normalised per
  body (lighting-spec §2.2; research §4.1): Astraea 83,333 lux at 3.0e8 m,
  Vesper 16,667 lux (5:1), linear tints `(0.64, 0.79, 1.00)` /
  `(1.00, 0.48, 0.17)`.
- **Pocket-scale planets** (R = 2.4e5–8.0e5 m, ~100× Earth), so Earth's
  `β` or Earth's scale heights cannot be copied (research §4).
- **Frames are deferred.** Nested `Body`/`Surface` frames and interior
  (sky-dome, aerial-perspective) views belong to ADR-0011 §4.2; the
  exterior shell must be frame-agnostic today.

Three candidate techniques exist: Bevy 0.20.1's built-in `Atmosphere`,
rim-glow sprites, and precomputed CPU-baked scattering LUTs. The decision
must also say how the two suns combine and what the fallback is on the
740M and in WebGL2.

## Decision summary (the load-bearing choices)

1. **Precomputed Rayleigh/Mie LUT shells (CPU-baked) are the default
   exterior atmosphere, on Medium native and — after a smoke test — on
   WebGL2.** One slightly larger transparent sphere per atmosphere body,
   fragment-shaded from baked transmittance + scattering + irradiance LUTs.
   No per-frame ray marching, no compute shader, no runtime LUT generation.
   One LUT set per *planet atmosphere profile* (never per star, never per
   frame).
2. **Bevy 0.20.1 `Atmosphere` is rejected for v0.3** (compute-gated on
   `Rgba16Float` storage textures, unavailable on WebGL2 by construction,
   Earth/Mars radii 8–26× too large, camera-inside-the-atmosphere model).
   Revisit only for the deferred interior/aerial-perspective frame.
3. **Rim-glow sprite is the cheap fallback, not the model**: Low preset,
   any planet with angular diameter < ~32 px, and the default WebGL2 path
   until the shell passes a smoke test that *asserts shell pixels are
   present* (guarding against a silent no-op).
4. **Two stars combine by summing two LUT lookups with per-star runtime
   radiance**: `inscatter = Σ_i LUT_scattering(r, μ, μ_s,i, ν_i) ·
   sun_radiance_i`, transmittance fetched once (view-ray only), fixed
   `0..2` loop, one shell draw, one LUT set per planet. Do **not** pick the
   dominant star — Mie forward scattering (~27× at g = 0.8) can make
   Vesper's warm limb glow dominate locally despite the 5:1 flux ratio.
5. **Reported against the ADR-0008 budget**: shell ≤ ~1.0 ms p95 GPU at
   1080p Medium with a planet filling ~40% of the frame (research's
   unmeasured estimate was 0.3–0.8 ms); total frame stays ≤ 16.6 ms p95.
   If it breaks Medium, the degradation order is sprite for all planets →
   smaller scattering LUT → Low default, mirroring the frozen order.
6. **v0.3 scope: LUT baker + one planet (Veyra).** Full Bruneton multiple
   scattering, interior sky, clouds, sun-disc convolution and per-profile
   tuning of all six bodies are v0.4+.

---

## D1 — Chosen technique: precomputed-LUT scattering shell (CPU-baked)

**Model.** Bruneton-style single scattering + precomputed ground-irradiance
approximation, exactly as specified in `docs/research/atmosphere.md` §2:

- Exponential densities `ρ_X(r) = exp(-(r - R_p)/H_X)` for
  `X ∈ {Rayleigh, Mie}`; per-channel `β_ext = β_R ρ_R + β_M ρ_M`;
  Beer–Lambert transmittance `exp(-∫β_ext ds)`.
- Rayleigh phase `P_R(cosθ) = 3/(16π)(1 + cos²θ)`; Mie
  Henyey–Greenstein `P_M(cosθ; g) = 3/(8π)(1-g²)/(1+g²-2g cosθ)^(3/2)`
  with `g ∈ (-1, 1)`; grey Mie `β` in v0.3.
- The in-scattering integral is evaluated **at bake time** (fixed-step ray
  march 16–32 steps, or analytic exponential-density segment integrals
  preferred). The runtime shader only interpolates.
- **v0.3 accuracy cut:** single scattering + irradiance approximation;
  full multiple scattering (iterative scattering-LUT orders) is a v0.4
  refinement (it mainly brightens twilight/night limb and its LUT is the
  largest). Document the cut in the shader header so twilight darkness is
  not mistaken for a bug.

**Authoring rule (pocket-scale trap).** Author optical depth `τ` and
fractions `H/R`, derive `β = τ/H`. Never copy Earth's `β` (Bevy
`ScatteringMedium::earth`: Rayleigh (5.802, 13.558, 33.100)e-6 m⁻¹) or
Earth's scale heights (8 km Rayleigh, 1.2 km Mie) for a 2.4e5–8.0e5 m
planet — either makes the atmosphere ~100× too transparent or ~100× too
thick. Rayleigh spectral shape from Earth normalised at 550 nm:
`(0.175, 0.409, 1.0)` of blue. Starting values are the research §4 table
(presentation-exaggerated τ, ~3–5× inflated vs an Earth-scaled pocket
atmosphere, in the same spirit as the 5:1 star-flux compression); they are
screenshot-tuned, not physical claims. Parameters live in a data-driven
`AtmosphereProfile` keyed by `BodyId`/name (mirroring `StarLightProfiles`),
never in a `palette_index` hash. Moons, dwarfs, asteroids and comets get
no atmosphere by default (opt-in per body).

**LUT set — one per planet atmosphere profile:**

| Texture | Contents | Default size | Encoding |
|---|---|---|---|
| Transmittance | `T(r, μ)` view-ray extinction to the top of atmosphere | 256×128 | RGBA16F |
| Scattering | In-scattering for unit sun radiance, `(r, μ, μ_s, ν)` (`ν` = cos view↔sun) | 128×32×32 (upgrade 256×64×64 native if profiling allows) | RGBA16F; Rayleigh and Mie stored separately (or Mie via Bruneton reconstruction) because the two phases are applied at runtime with a different `ν` **per star** — see D3 |
| Irradiance | Downwelling surface irradiance `(r, μ_s)` | 64×16 | RGBA16F |

UV mappings follow Bruneton with horizon-biased sampling on `(r, μ)` and
both angles. ~1–3 MB per unique atmosphere; the six demo planets ≲ 20 MB
total, comparable to the Medium shadow maps (≤ 8 MB) and comfortably
inside ADR-0008's ≤ ~150 MB GPU-memory guidance.

**Bake is CPU-side and offline.** No GPU at startup, no compute shader
anywhere; the generator is headless-testable Rust (`phase` functions, density
integrals, UV round-trips). Ship the baked textures as assets; a CI check
regenerates one planet's LUT and diffs a checksum so parameter edits cannot
silently ship stale textures. Baking is a *build/asset* step, so it can live
in `stellar-engine` as a pure module with no runtime render dependency and
needs no GPU feature.

**Rendering (shell geometry + pass).** A custom `AtmosphereMaterial`
(`MeshMaterial3d`) — not a `StandardMaterial` extension: it needs no PBR
lighting, no depth write, additive blending (`Blend One One`), HDR output.

- Geometry: reuse the shared unit icosphere from `BodyVisualAssets`, scaled
  to `R_top = R_p · (1 + H_atm/R)` metres via `Transform.scale` (same
  unit-mesh convention as planets; `visual_scale` for round bodies stays
  `Body.radius`, ADR-0008 §3.1 — the shell is a separate entity, not a
  change to the planet's visual scale). Tags: `NotShadowCaster` +
  `NotShadowReceiver`, `fog_enabled = false`, depth-test on, depth-write off,
  transparent pass after the opaque planet. Spawned/despawned/re-centred with
  the planet visual through the frame-aware sync (ADR-0011 `ActiveFrame` /
  `FrameOrigin`) in the same frame ordering as `sync_body_transforms`.
- Vertex: pass world position and the planet centre from the model matrix.
- Fragment: intersect view ray with `R_top` (entry) and `R_p`
  (occlusion); `t_end = t_planet > 0 ? t_planet : t_shell_exit`; compute
  `(r, μ)` at entry; sum the two star lookups (D3); multiply by
  transmittance(entry → `t_end`) and `view.exposure` once (like
  `render_sky.wesl`); output additive HDR. No `fwidth`/derivatives, no
  dynamic indexing, no data-dependent loop bounds — WebGL2-safe.
- **WebGL2 safety:** fragment-only WGSL, f32, sampled textures, constant
  bounds. The one real risk is half-float linear filtering
  (`OES_texture_half_float_linear`); gate on adapter/feature detection:
  linear RGBA16F if present, else an RGBA8-encoded LUT variant (per-channel
  range in the profile) or the sprite fallback. Never silently sample
  nearest — the halo would band visibly.
- **Camera inside `R_top`**: hide the shell; that is the deferred interior
  mode (D6, ADR-0011 §4.2), not an atmosphere bug.

## D2 — Rejected alternatives

**Bevy 0.20.1 `Atmosphere` (compute-gated) — rejected for v0.3.**
`bevy_pbr/src/atmosphere/mod.rs` `AtmospherePlugin::finish` gates loading
on compute shaders + `Rgba16Float` storage textures and warns-and-skips
otherwise, so it is unavailable on WebGL2 by construction (lighting-spec §5
already lists "compute-dependent effects are not available" in the WebGL2
caps). It is a camera-*inside*-the-atmosphere sky/aerial-LUT system, not an
exterior shell, and its presets assume Earth (6.36e6 m) / Mars (3.39e6 m)
radii — 8–26× our pocket planets. Adopting it would couple the exterior
halo to a compute path and a frozen-frame interior mode. **Revisit only for
the deferred interior sky / aerial-perspective view** (ADR-0011 §4.2), where
the camera is inside the atmosphere and its radii are a rewritten
`ScatteringMedium` anyway.

**Rim-glow sprites as the model — rejected.** A camera-facing radial
falloff quad is lighting-blind: it glows on the night side unless
modulated, and even modulated (`dot(cam_to_planet, dir)` only *dims* it) it
cannot show a terminator, limb brightening, or Mie forward scattering. A
per-star-modulated sprite is a *silhouette* effect, never the scattering
model (research §6). It is retained only as the cheap fallback (D4).

**Live ray-marched shell as the default — rejected.** 12–24 view steps × 2
stars ≈ 300–600 density evals per fragment; research §7 estimates 5–20 ms
unmeasured for a large planet on the 740M — it would risk the 16.6 ms
Medium budget and is not WebGL2-friendly at that step count. It can exist
as an opt-in High-native variant behind angular-size gating and a
frame-time fallback, but it is **not** a v0.3 deliverable.

**Per-star LUTs / per-frame LUT regeneration / a second shell pass —
rejected.** Unnecessary: scattering is linear in illumination (D3);
two lookups in one pass cover both stars.

## D3 — Two-star scattering: sum two lookups, one LUT set per planet

Bruneton's scattering LUT is parametrised by **one** sun direction
(`μ_s`, `ν`). Because scattering is linear in illumination, the correct
two-star evaluation is two lookups summed:

```
inscatter = Σ_i  LUT_scattering(r, μ, μ_s,i, ν_i) · sun_radiance_i
```

- **Loop:** fixed `0..2` over the two stars, no branching, no extra pass,
  no dynamic indexing, one shell draw. Transmittance is view-ray-only and
  fetched once; the scattering fetches double (8–16 instead of 4–8 per
  fragment). The scatter LUT stores Rayleigh and Mie components separately
  so each phase is evaluated at that star's `ν_i` (or uses the Bruneton
  reconstruction approximation with the per-star `ν_i` — same rule).
- **Never pick the "dominant star"** (unlike shadow-caster selection,
  lighting-spec §1.2). Vesper is 5× dimmer in flux, but Mie forward
  scattering peaks at `((1+g)/(1-g))^(3/2) ≈ 27×` its back-scatter for
  `g = 0.8`; near Vesper's forward-scattering direction its halo can
  overwhelm Astraea's despite 5:1. The shell shows two terminators / a
  double twilight (warm secondary limb glow distinct from the blue-white
  primary — the two-colour cue lighting-spec §2.9 requires), which is a
  feature to screenshot-test.
- **Sun radiance per frame, per body, f64.** Not the `DirectionalLight`
  illuminance (that is sampled at the camera/focus, lighting-spec §1.1):
  compute at the *planet*, in f64 barycentric (ADR-0002 §7 / `ActiveFrame`):
  `r_i = |planet_pos − star_pos|`,
  `E_i = clamp(I_v,i / r_i², 1, 2.0e6)` lux,
  `dir_i = normalize(planet_pos − star_pos)`, then cast to f32 for the
  uniform array. Normalise by the 100,000-lux reference so the LUT stays
  unit-sun:
  `sun_radiance_i = (E_i / 100_000) * tint_linear_i`
  (Astraea 0.833, Vesper 0.167 at 3.0e8 m, ratio 5:1). The LUT baked for
  unit solar irradiance makes this a pure runtime scalar — exactly what
  makes the two-star case tractable.
- **Finite sun discs ignored** in v0.3: stars subtend 2.29°/1.22° at
  3.0e8 m; a point-sun LUT is acceptable and matches the existing
  `DirectionalLight` point-sun assumption. Disc convolution is deferred
  (D6).
- **What is not needed:** per-star LUTs, per-frame LUT regeneration, a
  second shell pass, or a per-star shell. One LUT set per planet profile,
  one shell draw, two summed lookups.

## D4 — Fallback: rim-glow sprite

One camera-facing additive quad centred on the planet, scale `≈ 2.2·R_p`,
depth-tested (the planet disc occludes the centre, leaving a ring),
depth-write off. A 256×256 radial-falloff texture (`(1-r²)^k` or Fresnel-like
`pow(1-r², 3)` ring) tinted by the star-weighted colour:

```
weight_i = (E_i / 100_000) * smoothstep(-0.2, 0.6, dot(cam_to_planet, dir_i))
colour   = Σ_i weight_i * tint_linear_i
alpha    = clamp(Σ_i weight_i, 0, 1.2) * rim_texture
```

Use on **Low**, for any planet whose disc is < ~32 px across (shell detail
invisible), and as the **default WebGL2 path** until the shell passes the
smoke test. It is wrong on the night side by construction (the `dot` term
only dims it) — document it as a silhouette effect, never as the scattering
model. It stays fully headless-testable (weight dark on the exact night
side).

## D5 — Performance budget (740M and WebGL2)

Hardware and protocol are ADR-0008 §1.3/§2 (release build, vsync off, 2 s
warm-up, 10 s window, 740M Vulkan 1920×1080; WebGL2 wasm 1280×720 smoke
only). All shell numbers are **unmeasured hypotheses** until the §9
benchmark; the source estimates are research §7.

**740M native (Medium default, 1080p):** atmosphere is a sub-budget inside
ADR-0008's render GPU phase (≤ 11.0 ms p95):

| Variant | Per-fragment work | Est. cost, planet ≈ 40% of 1080p frame | Verdict |
|---|---|---|---|
| LUT shell | 2 stars × 4–6 fetches + ~50 ALU, no loop | **< 0.3–0.8 ms** (scales with shell screen area) | Default Medium |
| Halo sprite | 1 fetch, ~10 ALU, 2 tris | < 0.05 ms | Low / distant |
| Live ray-march | 12–24 steps × 2 stars ≈ 300–600 evals | ~5–20 ms unmeasured | High native opt-in only, angular-size gated |

- **Acceptance gate:** with the shell enabled on Veyra + Corvina in frame,
  Medium p95 ≤ 16.6 ms total at 1080p under the ADR-0008 protocol; the
  atmosphere contribution (measured as a toggle-off delta) ≤ ~1.0 ms p95.
- **Degradation order if Medium breaks:** sprite for all atmosphere planets
  → smaller scattering LUT (128×32×32 → 64×16×16, or drop the separate Mie
  component) → Low default on 740M with the deviation recorded in
  `docs/perf-v0.3.md`, mirroring lighting-spec §4 / ADR-0008 §2.
- **Memory:** one LUT set per planet profile (~1–3 MB each; six demo
  planets ≲ 20 MB). Not a 740M concern next to shadow maps; log it in the
  bench metadata alongside shadow-map size.

**WebGL2 (wgpu downlevel, 720p, Medium-capped):** the shell shader is
compatible (fragment-only, f32, sampled textures, constant-bound loops, no
derivatives/compute/storage/f64), and the LUTs are baked assets so the
`AtmospherePlugin` compute gate is irrelevant. Two gates:

1. **Half-float filtering:** `RGBA16F` linear filtering needs
   `OES_texture_half_float_linear`. Gate on adapter/feature detection:
   linear RGBA16F if present, else RGBA8 encoded LUT (per-channel range in
   the profile), else sprite. Never silently sample nearest.
2. **Smoke test asserts pixels:** the WebGL2 scenes A/B/C must render with
   no shader errors **and** shell pixels present (not a silent no-op) before
   the shell becomes the WebGL2 default. Until then, **WebGL2 defaults to
   the sprite**; if the smoke test fails or p95 exceeds 33 ms, WebGL2 stays
   sprite-only (target p95 ≤ 33 ms, else WebGL2 defaults to Low per
   lighting-spec §4).

## D6 — Sequencing and deferred work

**v0.3 (required):**

1. **CPU LUT baker** (headless Rust): Rayleigh/Mie phase functions, density
   and Beer–Lambert integrals, UV mappings, transmittance + scattering +
   irradiance textures, checksum CI. Unit-testable with no GPU (research §9
   headless list: `β = τ/H`, phase normalisation and `g → 0` limit,
   `sun_radiance` normalisation Astraea 0.833 / Vesper 0.167 / 5:1, LUT UV
   round-trip).
2. **One planet: Veyra** — `AtmosphereProfile` for Veyra, `AtmosphereMaterial`
   shell on the shared unit icosphere at `R_top`, frame-agnostic placement
   through `FrameOrigin`/`ActiveFrame`, two-star lookup, tags, transparent
   pass. No other planet gets an atmosphere in the first wave.
3. **Sprite fallback** path + WebGL2 feature detection and the pixel-presence
   smoke test.
4. **Acceptance** per research §9: Veyra screenshot (blue-white limb toward
   Astraea, distinct warm rim toward Vesper, dark night limb, no halo on
   moons/asteroids); two-star forward-glow check that a single-star
   evaluation fails; perf gate per D5; headless tests; bloom check (halo
   peak below threshold 1.5 except possibly the forward-Mie spike).

**Deferred (v0.4+):**

- **Full Bruneton multiple scattering** (iterative scattering-LUT orders) —
  independent of frames but the largest LUT; v0.3 ships single scattering +
  irradiance approximation and documents the cut.
- **Remaining five planets' profiles and LUTs** (Corvina, Ondine, Thalia,
  Kestrel, Sirocco) after Veyra tuning validates the pipeline; per-profile
  tuning of the research §4 table.
- **Interior sky / aerial perspective** (camera inside `R_top`), the only
  place Bevy's compute-gated `Atmosphere` may be revisited (ADR-0011 §4.2).
- **Ground-irradiance feedback** onto the planet surface diffuse lighting
  (v0.3 keeps the flat `GlobalAmbientLight` 250 cd/m², lighting-spec §2.5,
  as the stand-in).
- **Clouds, terrain heightfield density, planet rotation** (a rotating or
  non-spherical density field breaks the `(r, μ)` LUT parametrisation).
- **Sun-disc convolution, moon shadows on the atmosphere, planet-shadow
  occlusion of the far limb, ozone / custom density profiles.**
- **Live raymarched High-native variant** (angular-size gated, frame-time
  fallback; not a v0.3 deliverable).

## Consequences

**Positive:** a legible, physically-motivated exterior halo (terminator,
limb brightening, Mie forward glow, double twilight) on the 740M within the
existing Medium budget; WebGL2 compatibility by construction (no compute,
no runtime bake); one LUT set per profile and one shell draw cover both
stars by linearity; the Baker is headless-testable and checksummed; the
shell is frame-agnostic so it survives the ADR-0011 frame refactor; the
sprite fallback keeps Low/WebGL2/distant planets cheap.

**Negative / costs:** a new offline bake step and asset pipeline (plus a CI
checksum), ~1–3 MB per unique profile, a custom `AtmosphereMaterial` to
maintain (verify the exact Bevy 0.20.1 `Material` trait surface before
implementation, as lighting-spec did for `DirectionalLight`), and a
reliance on RGBA16F linear filtering or an RGBA8 encoded variant in WebGL2
with an explicit adapter gate. v0.3 twilight/night limb is deliberately
dimmer (single scattering) until multiple scattering lands. The research
estimates remain unmeasured until the §9 benchmark.

**Compatibility:** no change to exposure, bloom threshold, the lighting
preset table, `resolve_preset`, `visual_scale` for round bodies, LOD
tiers, or `ActiveFrame`/`FrameOrigin`; the atmosphere shell is an additional
entity beside the planet visual. `AtmosphereProfile` is data-driven and
keyed by `BodyId`, never a hash slot. Old snapshots are unaffected (atmosphere
is presentation and profile data, not snapshot state).
