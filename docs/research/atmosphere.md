# Planetary Atmosphere (v0.3+): Precomputed Rayleigh/Mie Shell

**Status:** Research / design recommendation. No engine code yet.
**Scope:** Exterior view of a planet with an atmosphere (halo, limb
brightening, coloured twilight) on top of the v0.1 two-`DirectionalLight`
rig, on the AMD Radeon 740M (Vulkan, 1080p, Medium ≤ 16.6 ms p95) and in
WebGL2 (wasm, 720p, ≤ 33 ms p95). Surface/interior views are deferred
(§8).
**Inputs:** `docs/lighting-spec.md` (§1.1 light rig, §2.2 star profiles,
§4 presets, §5 deferred table, §7.2 budgets), `crates/stellar-engine/src/render/body_render.rs`
(one shared unit icosphere per body, `Transform.scale` = radius in metres,
`FrameOrigin::to_local` for placement), `docs/demo-system.md` and
`crates/stellar-demo/src/system.rs` (6 planets, R = 2.4e5–8.0e5 m),
`docs/adr/0002-units-and-frames.md` §6–7 (f64 barycentric → f32 local).

## 0. Recommendation (TL;DR)

1. **Default (Medium + WebGL2): a precomputed-LUT atmosphere shell.**
   One slightly-larger-than-the-planet transparent sphere per atmosphere
   body, fragment-shaded with a Bruneton-style Rayleigh + Mie model
   evaluated from baked lookup textures (transmittance + scattering).
   No per-frame ray marching, no compute shaders. The LUTs are baked
   **offline on the CPU** (headless-testable Rust, or a build script),
   once per *planet atmosphere profile* — never per star, never per frame.
2. **Cheap fallback (Low, distant planets, missing LUTs): a rim-glow halo
   sprite** — one camera-facing additive quad, radial falloff, depth-tested
   so the planet disc occludes its centre. ~1 draw call, negligible cost.
3. **High (native only, opt-in): live ray-marched shell** (12–24 view
   steps, analytic exponential-density segment integrals, both stars).
   Expected to be the only variant that risks the 740M budget; gate it
   behind angular size and a frame-time fallback.
4. **Do not use Bevy 0.20.1's `Atmosphere` for this.** It is a
   camera-*inside*-the-atmosphere sky/aerial-LUT system, gated on compute
   shaders + `Rgba16Float` storage textures (`bevy_pbr` `AtmospherePlugin::finish`
   warns and skips loading without them), so it is unavailable on WebGL2
   by construction, and its Earth/Mars presets assume radii of 6.36e6 /
   3.39e6 m — 8–26× our pocket planets. Revisit it only for the deferred
   surface frame (§8).

## 1. Why a shell, not a material tweak or a sprite-only solution

`body_render.rs` renders every planet as the shared unit icosphere with a
flat `StandardMaterial`. Scattering cannot be added to that material:
the atmosphere is *larger* than the planet, so it needs its own geometry
and its own transparent, additive pass (Zucconi 2017, §2 of this doc).
A pure sprite is lighting-blind — it glows on the night side too (the
exact failure reported in the three.js forum discussion of cheap
atmospheres) unless it is modulated per-star. A shader shell gets the
terminator, limb brightening and forward-scattering glow right for free,
because every fragment knows its view ray and both sun directions.

## 2. The model (Bruneton-style, single scattering + irradiance approx.)

Exponential densities, two scatterers, Beer–Lambert extinction:

```
density_X(r) = exp(-(r - R_p) / H_X)          X ∈ {Rayleigh, Mie}
beta_ext(r)  = beta_R * density_R(r) + beta_M * density_M(r)   (per channel)
transmittance = exp(-∫ beta_ext ds)
```

- **Rayleigh** phase: `P_R(cosθ) = 3/(16π) · (1 + cos²θ)`.
- **Mie** phase: Henyey–Greenstein, `P_M(cosθ; g) =
  3/(8π) · (1-g²)/(1+g²-2g·cosθ)^(3/2)`, `g ∈ (-1, 1)`; positive `g` is
  forward-scattering (PBRT 4ed, §11.3.1; Bruneton's `functions.glsl`
  uses the identical forms).
- In-scattering along the view ray is the integral of
  `sun_radiance · T_sun(q) · beta_sca(q) · P(cosθ_q) · T_view(q)`.
  The LUT precompute evaluates this integral by fixed-step ray marching
  (16–32 steps, or analytic segment integrals for the exponential
  density — preferred); the runtime shader only interpolates.

**v0.3 accuracy cut:** single scattering plus a precomputed ground-irradiance
approximation. Full Bruneton multiple scattering (iterative orders stored
in a scattering texture) is a v0.4 refinement: it mainly brightens
twilight and the night limb, it is not needed for a recognisable halo,
and its LUT is the largest of the set. Document the cut in the shader
header so nobody mistakes v0.3 twilight darkness for a bug.

### 2.1 LUT set (baked once per atmosphere profile)

| Texture | Contents | Default size | Encoding |
|---|---|---|---|
| Transmittance | `T(r, μ)` view-ray extinction to the top of the atmosphere | 256×128 | RGBA16F |
| Scattering | In-scattering for unit sun radiance, parametrised by `(r, μ, μ_s, ν)` (`ν` = cos angle view↔sun) | 128×32×32 (upgrade 256×64×64 on native if profiling allows) | RGBA16F, Mie stored separately or reconstructed — see note |
| Irradiance | Downwelling irradiance at the surface, `(r, μ_s)` | 64×16 | RGBA16F |

UV mappings follow Bruneton: `(r, μ)` mapped with horizon-biased
sampling (distance to the top boundary at a horizontal ray), and
`(r, μ, μ_s, ν)` with the same horizon bias on both angles. ~1–3 MB per
unique atmosphere; 6 planets ≲ 20 MB total — comparable to the Medium
shadow maps (≤ 8 MB, lighting-spec §7.2) and worth it. The scattering
LUT stores Rayleigh and Mie components separately (or one Mie component
with the Bruneton reconstruction approximation) because the two phase
functions are applied at runtime with different `ν` per star — see §4.

Precompute is **CPU-side and offline**: no GPU at startup, no compute
shader anywhere, and the generator is unit-testable headlessly (phase
functions, density integrals, UV round-trips). Ship the baked textures
as assets; a CI check regenerates one planet's LUT and diffs a checksum
so parameter edits cannot silently ship stale textures.

## 3. Shader structure (custom Bevy material, WGSL)

A `MeshMaterial3d` material of a new `AtmosphereMaterial` type (verify
the exact 0.20.1 `Material` trait surface against the registry crate
before writing it, as the lighting spec did for `DirectionalLight`).
It is **not** a `StandardMaterial` extension: it needs no PBR lighting,
no depth write, and additive blending.

**Geometry.** Reuse the shared unit icosphere from `BodyVisualAssets`,
scaled to `R_top` metres via `Transform.scale` — the same unit-mesh
convention as planets. Spawned/despawned and re-centred together with
the planet visual in `reconcile_body_visuals` / `sync_body_transforms`
(future work; this doc specifies behaviour, not code). Tags:
`NotShadowCaster` + `NotShadowReceiver`, `fog_enabled = false`,
depth-test on, depth-write off, rendered in the transparent pass after
the opaque planet.

**Vertex.** Pass through world position and object-space normal (needed
only for the shell ray-sphere test, which can equally use the planet
centre from the model matrix). No extrusion trick is needed: the mesh
is already at `R_top`.

**Fragment.** Pseudocode:

```wgsl
ray = normalize(world_pos - camera_pos)         // view ray
t_shell = intersect_sphere(centre, R_top, ray)  // entry
t_planet = intersect_sphere(centre, R_p, ray)   // entry, or -1
t_end = t_planet > 0 ? t_planet : t_shell_exit
r, mu = radius / cos of view ray at entry point
accum = vec3(0)
for each star i in 0..2:                        // fixed loop, §4
    mu_s, nu = cosines vs star i direction
    accum += sample_scattering(r, mu, mu_s_i, nu_i) * sun_radiance_i
    // Rayleigh and Mie samples combined via phase functions at runtime
out = accum * transmittance(entry -> t_end)      // Beer-Lambert, shared
out *= view.exposure                             // once, like render_sky.wesl
return vec4(out, 1.0)                           // additive, HDR target
```

Key points: the planet-sphere intersection is what occludes the far
side of the shell (fragments behind the planet never see shell colour);
the night side darkens naturally because `T_sun` → 0 for `μ_s < 0` below
the horizon; no `fwidth`/derivatives, no dynamic indexing, no loops with
data-dependent bounds — all WebGL2-safe (§6). Hide the shell when the
camera is inside `R_top` (that is the deferred interior mode, §8).

## 4. Per-planet parameters

Authoring rule (the pocket-scale trap): optical depth is
`τ_X ≈ β_X · H_X` for an exponential profile. Our planets are ~100×
smaller than Earth, so **author `τ` and the fractions `H/R`, then derive
`β = τ / H`**. Copying Earth's `β` (5.802, 13.558, 33.100)e-6 m⁻¹
(Bevy's `ScatteringMedium::earth`) with a pocket scale height would make
every atmosphere 100× too transparent; copying Earth's scale heights
(8 km Rayleigh, 1.2 km Mie) would make them 100× too thick. Rayleigh
spectral shape from Earth, normalised at 550 nm: channels scale as
`(0.175, 0.409, 1.0)` of the blue value (λ⁻⁴). Mie `β` is grey in v0.3.

All values below are **presentation-exaggerated** (τ inflated ~3–5× vs
an Earth-scaled atmosphere) so the halo is legible at 6–10 planetary
radii, in the same spirit as the documented 5:1 star-flux compression in
lighting-spec §2.1. They are starting points for screenshot tuning, not
physical claims.

| Body | R (m) | `H_atm/R` (top) | `H_R/R` | `H_M/R` | τ_R (550 nm) | τ_M | `g` Mie | Character |
|---|---|---|---|---|---|---|---|---|
| Veyra | 2.4e5 | 0.08 | 0.0064 | 0.0010 | 0.35 | 0.08 | 0.7 | thin blue rim |
| Ondine | 3.0e5 | 0.10 | 0.0080 | 0.0012 | 0.45 | 0.12 | 0.7 | blue ocean world |
| Corvina | 8.0e5 | 0.15 | 0.0120 | 0.0030 | 0.15 | 0.35 | 0.8 | hazy gas giant |
| Thalia | 6.5e5 | 0.12 | 0.0100 | 0.0025 | 0.25 | 0.30 | 0.8 | pale ice giant |
| Kestrel | 3.5e5 | 0.06 | 0.0040 | 0.0020 | 0.15 | 0.25 | 0.6 | dusty desert |
| Sirocco | 4.5e5 | 0.10 | 0.0080 | 0.0010 | 0.20 | 0.05 | 0.7 | faint cold haze |

Moons, dwarfs, asteroids and comets get **no atmosphere by default**
(opt-in per body only). Parameters live in a data-driven
`AtmosphereProfile` keyed by `BodyId`/name (mirroring
`StarLightProfiles`), never in the `palette_index` hash — a halo must
not depend on a body id's hash slot.

### 4.1 Sun intensity (from lighting-spec §2.2 — do not re-derive)

The shader's `sun_radiance_i` is **not** the `DirectionalLight`
illuminance: that is sampled at the camera/focus position
(lighting-spec §1.1), whereas the atmosphere is lit at the *planet*.
Per frame, for each star, compute in **f64 barycentric** (same rule as
§1.1/ADR-0002 §7): `r_i = |planet_pos − star_pos|`,
`E_i = clamp(I_v,i / r_i², 1, 2.0e6)` lux, `dir_i = normalize(planet_pos
− star_pos)`, then cast to f32 for the uniform array. Reference values:
Astraea `I_v = 7.5e21 cd` → 83,333 lux at 3.0e8 m; Vesper
`I_v = 1.5e21 cd` → 16,667 lux; linear tints Astraea `(0.64, 0.79,
1.00)`, Vesper `(1.00, 0.48, 0.17)`. Normalise by a fixed reference so
the LUT stays unit-sun:

```
sun_radiance_i = (E_i / 100_000 lux) * tint_linear_i
```

(100,000 lux = combined illuminance at Veyra, lighting-spec §2.2.)
The LUT is baked for unit solar irradiance, so this is a pure runtime
scalar — which is exactly what makes the two-star case tractable.

## 5. The two-star complication

Bruneton's scattering LUT is parametrised by **one** sun direction
(`μ_s`, `ν`). Scattering is linear in illumination, so the correct
two-star evaluation is *two LUT lookups summed*:

```
inscatter = Σ_i  LUT_scattering(r, μ, μ_s,i, ν_i) · sun_radiance_i
```

- **Cost:** scattering fetches double (8–16 instead of 4–8 per
  fragment); transmittance is view-ray-only and is fetched once. The
  loop is a fixed `0..2` — no branching, no extra passes.
- **Do not pick the "dominant star"** (unlike shadow-caster selection,
  lighting-spec §1.2). Vesper is 5× dimmer in flux, but the Mie forward
  lobe peaks at `((1+g)/(1−g))^(3/2)` ≈ **27×** its back-scatter value
  for `g = 0.8`. Near Vesper's forward-scattering direction its halo can
  overwhelm Astraea's despite the 5:1 ratio. Dropping the secondary
  would visibly erase the warm forward glow and the night-side fill.
- **Two terminators / double twilight.** Each star contributes its own
  `μ_s`; the shell shows a warm secondary limb glow distinct from the
  blue-white primary, mirroring the two-colour cue lighting-spec §2.9
  requires on surfaces. This is a feature to screenshot-test, not an
  artefact.
- **Finite sun discs ignored.** Stars subtend 2.29° / 1.22° at 3.0e8 m
  (lighting-spec §2.2); a point-sun LUT is acceptable for v0.3, with
  disc convolution deferred (§8). Note the same point-sun assumption is
  already made by the `DirectionalLight` rig.
- **What is *not* needed:** per-star LUTs, per-frame LUT regeneration,
  or a second shell pass. One LUT set per planet profile, one shell
  draw, two summed lookups.

## 6. Cheap fallback: rim-glow halo sprite

One camera-facing quad centred on the planet, scale `≈ 2.2 · R_p`,
additive, depth-tested (planet disc occludes the centre, leaving a
ring), depth-write off. A 256×256 radial-falloff texture (analytic
`(1 − r²)^k` or Fresnel-like `pow(1 − r², 3)` ring) is tinted by the
star-weighted colour:

```
weight_i = (E_i / 100_000) * smoothstep(-0.2, 0.6, dot(cam_to_planet, dir_i))
colour   = Σ_i weight_i * tint_linear_i
alpha    = clamp(Σ_i weight_i, 0, 1.2) * rim_texture
```

Use it on **Low**, on **WebGL2 by default** (until the LUT shell passes
the §7 smoke test), and for any planet whose disc is < ~32 px across
(the shell's detail is invisible anyway). It is wrong on the night side
by construction — the `dot(cam_to_planet, dir_i)` term only *dims* it;
document it as a silhouette effect, never as the scattering model.

## 7. Performance on the AMD Radeon 740M, and WebGL2

**Hardware:** Radeon 740M = Phoenix iGPU, RDNA 3, 4 compute units /
256 shaders, ~2.5 GHz, shared system (DDR5) memory, no dedicated VRAM
(Notebookcheck 740M review; TechPowerUp GPU database). The binding
constraint is the existing Medium budget: **≤ 16.6 ms p95 at 1080p with
254 bodies** (lighting-spec §7.2), not raw shader throughput.

| Variant | Per-fragment work | Est. cost, planet = 40% of 1080p frame | Verdict |
|---|---|---|---|
| LUT shell | 2 stars × 4–6 texture fetches + ~50 ALU ops; no loop | **< 0.3–0.8 ms** (scales with shell screen area) | Default Medium + WebGL2 |
| Halo sprite | 1 texture fetch, ~10 ALU ops, 2 tris | **< 0.05 ms** | Low / distant |
| Live ray-march | 12–24 view steps × 2 stars ≈ 300–600 density evals | **~5–20 ms, unmeasured** | High native only, angular-size gated |

All estimates are order-of-magnitude and **unmeasured** — they are
hypotheses for the §9 benchmark, following the protocol in
lighting-spec §7.2 (release build, vsync off, 10 s at spawn + Scene C,
p50/p95/max). If the LUT shell breaks Medium, the degradation order is:
sprite for all planets → smaller scattering LUT → Low default, exactly
as §4's preset degradation order applies shadows today. LUT memory
(~1–3 MB/planet) is not a 740M concern next to shadow maps.

**WebGL2 (wgpu downlevel):** the shell shader itself is compatible —
fragment-only WGSL, f32, sampled textures, constant-bound loops, no
derivatives, no compute, no storage textures, no f64. The LUTs are
ordinary baked assets; nothing is generated at runtime, so the
`AtmospherePlugin` compute gate is irrelevant here. The one real risk
is **half-float filtering**: `RGBA16F` linear filtering needs
`OES_texture_half_float_linear`, which is widely available but not
core WebGL2. Gate on adapter/feature detection: linear `RGBA16F` if
present, else ship an `RGBA8` encoded LUT variant (per-channel range
stored in the profile) or fall back to the sprite. Do not silently
sample nearest — the halo would band visibly. Also verify the custom
`Material` pipeline compiles under WebGL2 in a smoke test; Bevy's
`Atmosphere` precedent shows compute-gated features fail *silently*
(warning + no-op), so the test must assert the shell is actually drawn.

## 8. What must wait for nested surface frames

Everything that needs the camera *inside* the atmosphere or a
planet-local frame (ADR-0002 §5–6: nested `FrameId`s are explicitly not
v0.1/v0.2). Specifically deferred:

- **Interior sky / aerial perspective:** sky dome, `transmittance`
  applied to surfaces behind the atmosphere, aerial LUT for distant
  bodies, Bevy's compute-gated `Atmosphere` as a possible implementation.
- **Ground-irradiance feedback:** the precomputed irradiance LUT driving
  diffuse lighting on the planet surface (v0.3 keeps the flat
  `GlobalAmbientLight` 250 cd/m², lighting-spec §2.5, as the stand-in).
- **Clouds, terrain heightfield density, planet rotation** (non-spherical
  / rotating density field breaks the `(r, μ)` LUT parametrisation).
- **Sun-disc convolution, moon shadows on the atmosphere, planet-shadow
  occlusion of the far limb, ozone / custom density profiles.**
- **Full multiple scattering** (iterative scattering-LUT orders) —
  v0.4, independent of frames, but not needed for the exterior halo.

The exterior shell is deliberately frame-agnostic: it only needs the
planet centre in f32 local space and two f64-derived sun directions, so
it survives the future frame refactor unchanged.

## 9. Acceptance criteria (future implementation)

1. **Screenshot:** Veyra at 6 R (spawn framing): blue-white rim on the
   Astraea limb, distinct warm rim toward Vesper, dark night limb, no
   halo on moons/asteroids; Corvina shows a visibly thicker, hazier rim.
2. **Two-star check:** with both stars in frame, the secondary forward
   glow is visible near Vesper's direction even though its disc is
   dimmer; single-star evaluation must fail this test (guard against
   "dominant only" shortcuts).
3. **Performance:** lighting-spec §7.2 protocol with the shell enabled
   on Veyra + Corvina in frame — Medium p95 ≤ 16.6 ms at 1080p;
   WebGL2 720p smoke renders Scenes A/B/C with no shader errors and
   shell pixels present (not a silent no-op).
4. **Headless tests (no GPU):** `β = τ/H` derivation; Rayleigh/Mie phase
   functions (normalisation, `g → 0` limit); `sun_radiance` normalisation
   (Astraea 0.833, Vesper 0.167 at 3.0e8 m, ratio 5:1, tint order);
   LUT UV round-trip; sprite weight dark on the exact night side.
5. **No bloom spill:** halo peak stays below the 1.5 bloom threshold
   except possibly the forward-Mie spike; lighting-spec §7.1 #5 still
   passes.

## Sources

1. Bruneton, E. & Neyret, F. (2008). *Precomputed Atmospheric
   Scattering.* Computer Graphics Forum 27(4), 1079–1086.
   https://doi.org/10.1111/j.1467-8659.2008.01245.x (abstract: method
   "precomputable for all view points, view directions and sun
   directions", constant-time runtime evaluation, Rayleigh + Mie
   multiple scattering).
2. Bruneton, E. — *Precomputed Atmospheric Scattering: a New
   Implementation* (functions.glsl: Rayleigh/Mie phase functions,
   transmittance/scattering LUT UV mappings, solar-irradiance scaling).
   https://ebruneton.github.io/precomputed_atmospheric_scattering/ ;
   https://github.com/ebruneton/precomputed_atmospheric_scattering
3. Zucconi, A. (2017). *A Shader for the Atmospheric Sphere* (separate
   larger additive sphere, normal extrusion, `Blend One One`,
   metre-scale precision / rescaling note).
   https://www.alanzucconi.com/2017/10/10/shader-atmospheric-sphere/
4. PBRT 4ed, §11.3.1 Henyey–Greenstein phase function (single `g`
   asymmetry parameter, forward/back-scattering sign convention).
   https://www.pbr-book.org/4ed/Volume_Scattering/Phase_Functions
5. Bevy 0.20.1, local registry: `bevy_light/src/atmosphere.rs`
   (`ScatteringMedium::earth`: Rayleigh β (5.802, 13.558, 33.100)e-6 m⁻¹,
   8 km scale height; Mie 1.2 km, `g = 0.8`; Earth radii 6.36e6/6.46e6 m);
   `bevy_pbr/src/atmosphere/mod.rs` (`AtmospherePlugin::finish` compute /
   `Rgba16Float` storage gate, `AtmosphereMode::{LookupTexture,
   Raymarched}`, default LUT sizes); `examples/3d/atmosphere.rs`
   (deferred renderer, `AtmosphereSettings`).
6. `docs/lighting-spec.md` §1.1 (f64 light rig), §2.2 (star profiles:
   7.5e21 / 1.5e21 cd, 83,333 / 16,667 lux at 3.0e8 m, tints),
   §2.6 (HDR/ACES/bloom 1.5), §4 (presets), §5 (atmosphere deferred),
   §7.2 (740M budgets).
7. `crates/stellar-engine/src/render/body_render.rs` (shared unit
   icosphere, `visual_scale`, `FrameOrigin` sync, shadow tags).
8. `docs/demo-system.md` + `crates/stellar-demo/src/system.rs`
   (planet radii 2.4e5–8.0e5 m, pocket R/100 scaling).
9. AMD Radeon 740M: Notebookcheck (RDNA 3 Phoenix, 4 CU / 256 shaders,
   ~2.5 GHz, shared memory) https://www.notebookcheck.net/AMD-Radeon-740M-GPU-Benchmarks-and-Specs.716455.0.html ;
   TechPowerUp GPU database https://www.techpowerup.com/gpu-specs/radeon-740m.c4162
10. Khronos WebGL 2.0 Specification (GLSL ES 3.00, OpenGL ES 3.0 base)
    https://registry.khronos.org/webgl/specs/latest/2.0/ ;
    WebGL2 What's New (float textures present, filtering/rendering
    still extension-gated) https://webgl2fundamentals.org/webgl/lessons/webgl2-whats-new.html
