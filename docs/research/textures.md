# Procedural Planet/Asteroid Textures (v0.3+): Seed-Deterministic Bake, No Shipped Art

**Status:** Research / design recommendation. No engine code.
**Scope:** Albedo + normal-map textures for round bodies (planets, moons,
dwarfs) and shared rock textures for asteroids/comets, replacing the flat
`StandardMaterial` palette tints in `body_render.rs` — on the AMD Radeon
740M (Vulkan, 1080p, Medium ≤ 16.6 ms p95) and in WebGL2 (wasm, 720p,
≤ 33 ms p95). Surface/terrain texturing is `terrain.md`'s territory and
is out of scope here; this doc covers the exterior icosphere only.
**Inputs read:** `docs/research/atmosphere.md` (§4 profile-vs-hash rule,
§7 740M/WebGL2 budget frame), `crates/stellar-engine/src/render/body_render.rs`
(shared unit icospheres ico(4)/ico(3)/ico(2), `palette_index` /
`material_for_kind` cache shape, handle-swap LOD pattern),
`crates/stellar-engine/src/render/lod.rs` (T0 > 400 px, T1 40–400 px,
T2 < 40 px, ±10% hysteresis), `docs/assets.md` §"License status:
UNKNOWN", `docs/lighting-spec.md` §7.2, `docs/research/terrain.md`
(§2.2 value-noise fBm, §2.4 single baked-grid authority, §7 seeding),
`docs/demo-system.md` / `crates/stellar-demo/src/system.rs` (6 planets,
12 moons, 25 dwarfs, 200 asteroids, 8 comets, 2 stars, 1 ship).

## 0. Recommendation (TL;DR)

1. **Default and only shipped source: procedural, baked on the CPU.**
   Every textured body gets an equirectangular albedo + normal map
   generated from `(system_seed, body_id, spec_version)` by a pure,
   headless-testable Rust generator — value-noise fBm with domain
   warping for the height field, height→palette mapping for albedo,
   Sobel/central-difference normals from the *same* height grid.
   No GPU compute, no runtime file I/O, no shipped art.
2. **Named planets are pre-baked offline and shipped as assets**
   (KTX2/BC7 native, PNG fallback for WebGL2, CI checksum like the
   atmosphere LUTs); moons, dwarfs and rock variants are baked
   **lazily at first spawn** in a capped per-frame queue and evicted
   under a resident-memory cap. Synchronous startup baking of all
   254 bodies is rejected: it would put ~200 unnecessary bakes on
   the load path for bodies that are < 40 px on screen.
3. **Resolution tiers follow kind and platform, not mesh LOD.**
   Bake once at the kind's size (1024×512 planets, 512×256 moons,
   256×128 dwarfs/rock variants; half that on WebGL2) and let the
   mip chain serve T1/T2. A body below 40 px may drop its resident
   texture entirely and fall back to the existing palette tint.
4. **Licensing-safe by construction.** The BachNewton asset site
   publishes no license (`docs/assets.md` §109: local-testing
   fixtures only, never bundled/redistributed). Procedural textures
   are therefore the shipped default everywhere. Real textures enter
   later only through the `TextureSource` seam (§8), gated on a
   written license record in the asset manifest.
5. **Stars and the ship stay untextured** — HDR emissive discs and
   the orange octahedron marker are correct as-is, and a texture
   would only fight the bloom/legibility contract.

## 1. Where textures sit (and what the current code already gives us)

Today every round body renders as one of three shared unit
icospheres with a flat `StandardMaterial` tint chosen by
`palette_index(kind, id)` — a SplitMix64 hash of the body id into
4–6 slots per kind (`body_render.rs`). Three facts from the code
make textures a material-cache change, not a mesh change:

- **`Sphere::mesh().ico()` already emits `ATTRIBUTE_UV_0`** —
  spherical UVs (`u` from azimuth, `v` from inclination, in
  `bevy_mesh-0.20.1`'s `sphere.rs`). An equirectangular 2:1 texture
  fits the existing mesh with no UV surgery. The seam sits at the
  azimuth wrap and the poles pinch, exactly as on any equirect map;
  §2.1 handles both by construction.
- **No tangent attribute is emitted.** `StandardMaterial` normal
  mapping needs vertex UVs and tangents (`Mesh::generate_tangents`
  in the Bevy 0.20.1 PBR docs). Generate tangents **once** on each
  of the three shared ico meshes at asset build and cache them —
  never per body.
- **The cache shape breaks, deliberately.** `(kind, palette_index)`
  cannot distinguish two moons in the same slot. Round textured
  bodies move to a `(kind, BodyId)` material cache; asteroids and
  comets keep the `(kind, variant)` shape with 4–8 generated rock
  variants instead of 4 tints. Spawning still uses the flat tint
  and swaps `MeshMaterial3d` when a bake finishes — the same
  handle-swap pattern `sync_body_transforms` already uses for LOD
  tier changes, so a late bake is invisible, never a pop to a hole.

Textures are presentation-only (ADR-0008 §3.1/§3.6, as with LOD):
never fed back into physics, never serialised. A save stores only
seed + spec version + profile id; textures regenerate (§4).

## 2. The generation pipeline

One pipeline, one intermediate: the **height grid**. Albedo, normal
map, and (later) roughness all derive from it, so the surface the
light sees is the surface the palette classified — the same
"single authority" rule `terrain.md` §2.4 applies to its height
grid. Pipeline order is fixed and sequential:

```
seed streams (§4) ──► 1. height field (warped fBm, 3-D direction)
                   ──► 2. albedo (height + moisture → palette stops)
                   ──► 3. normal map (central differences of height)
                   ──► 4. encode (RGBA8, mips, sRGB/linear split)
```

### 2.1 Height field: value-noise fBm + domain warping, sampled on the sphere

Base noise is **value noise** (integer-lattice hash values,
quintic smootherstep interpolation — Perlin's improved fade), fBm
summed over 5–6 octaves (lacunarity 2.0, persistence 0.5), exactly
as in `terrain.md` §2.2. Two upgrades over the terrain patch:

- **Sampled by 3-D direction, not by `(u, v)`.** The height is a
  function `h(dir)` of the unit sphere direction, evaluated with a
  3-D lattice hash at `dir × frequency`. Equirect texels are then
  just samples of `h`. This makes the texture **seam-free at
  `u = 0/1` by construction** (the same physical direction) and
  gives the poles natural pinch instead of a duplicated row, with
  no special-case stitching pass. Cost is higher than 2-D noise,
  but it is bake-only (§2.4).
- **Domain warping (Inigo Quilez).** The sampling coordinate is
  displaced by noise before the height field is evaluated — two
  passes: `q = fbm(p)`, `r = fbm(p + Q·q)`, `h = fbm(p + R·r)`.
  Warping bends otherwise axis-aligned fBm contours into
  continent-like, non-repeating shapes and breaks the tell-tale
  "fractal wallpaper" look at a fraction of the cost of adding
  octaves. `Q`, `R` and warp strength are profile parameters (§3);
  rocky bodies warp harder than ice giants.

Height is stored as an `f32` grid at the albedo resolution. It is
the authority for §2.2 and §2.3; the fBm function itself is not
retained as a fallback after baking.

### 2.2 Albedo: palette mapping from height + moisture

Albedo is a pure function of two fields, both from the height bake:

```
albedo(dir) = palette( h(dir), moisture(dir), slope(dir) )
```

- **Moisture** is an independent fBm field (own sub-seed, §4) with
  its own warp — it decides *where* wet/dry variants of a height
  band appear, not the band itself.
- **Palette stops** are ordered by height (low → high): shore /
  lowland, midland, highland, rock, snow/ice cap; wet bodies add a
  sea level below which albedo is water colour (flat, low
  roughness later; in v1 just a darker, desaturated stop). Slope
  (from the height gradient) darkens toward bare rock regardless
  of band, so ridges read as rock even in vegetated latitudes.
  Gas giants skip this entirely: a latitude-band profile
  (band index from `sin(latitude)` + warp) instead of height stops,
  §3.
- **Palette data, not code.** Each stop is `(height_threshold,
  srgb colour, moisture_blend)` in a `SurfaceProfile` (§3). Per-body
  jitter (stop thresholds ±, hue shift) comes from the body's seed
  stream, so two moons with the same profile are recognisably
  related but not identical. Named bodies get authored rows;
  unnamed bodies get a profile generated from the same substream
  (authoring beats generation, as in `terrain.md` §7).

### 2.3 Normal map from height

Tangent-space normal map derived from the height grid by central
differences (half-texel spacing, wrapped in `u`, clamped at the
poles), encoded RGB in `[0, 255]` with flat = `(128, 128, 255)`:

```
dx = h(u+1, v) − h(u−1, v)      dy = h(u, v+1) − h(u, v−1)
n  = normalize(−strength·dx, −strength·dy, 1)     // tangent space
```

`strength` is a profile parameter scaled by texture resolution
(so a 256² dwarf and a 1024² planet get the same *physical*
relief per texel). Central differences, not a one-sided Sobel, so
the normal is continuous across texel centres; the grid's
wrap/clamp policy is the seam policy. The normal map is stored
**linear** (`is_srgb = false` on load/creation — Bevy 0.20.1's
normal-map contract) and mipmapped like the albedo; normals
mip-average acceptably for v1 (no renormalisation pass needed —
the shader normalises). Gas giants use a much lower `strength`
on their band field; their "relief" is turbulence, not terrain.

### 2.4 Baking is load-time work, never frame work

- **No compute shaders, no GPU generation** — CPU `f32` arithmetic
  only, so it works identically on native Vulkan and WebGL2/wasm
  and is unit-testable headlessly (determinism, bounds, seam).
- **Named planets (6): pre-baked offline** by a build/CI generator
  and shipped as assets (native: KTX2/BC7; WebGL2: PNG). A CI
  check regenerates one planet and diffs a checksum, so profile
  edits cannot silently ship stale textures — the same discipline
  `atmosphere.md` §2.1 specifies for LUTs.
- **Everything else: lazy queue.** On first spawn, a body with no
  resident texture gets the flat palette tint and a bake request
  prioritised by angular size. At most **2 bakes per frame**
  (est. ≤ 8 ms CPU/frame worst case on the 740M-class host; measure
  in §9) and only for bodies ≥ 40 px; T2 bodies keep the tint
  until they grow. Finished bakes swap `MeshMaterial3d` in place.
- **Eviction:** resident texture memory is capped (§6). Evicting
  drops the body to the palette tint; re-approach re-bakes
  deterministically. Eviction is a memory policy, never a visual
  correctness issue.

## 3. Profiles by kind

| Kind | Texture | Size (native) | Character |
|---|---|---|---|
| Planet (named, 6) | per-body, pre-baked | 1024×512 | authored `SurfaceProfile`: rocky / ocean / gas / ice giant |
| Moon (12) | per-body, lazy | 512×256 | grey regolith + craters (ridged fBm), low warp |
| DwarfPlanet (25) | per-body, lazy | 256×128 | rocky/icy, higher warp, cheap |
| Asteroid (200) | **shared**, 8 variants | 256×128 | dark ridged rock, high warp, shared normal |
| Comet (8) | **shared**, 4 variants | 256×128 | icy blue-grey rock, smoother |
| Star / Ship | none | — | HDR emissive / marker (§0.5) |

Gas giants (Corvina, Thalia per `atmosphere.md` §4) use the banded
profile of §2.2: latitude bands with domain-warped band edges,
low normal strength, no height stops. Ocean worlds (Ondine, Veyra)
use a sea-level stop; desert worlds (Kestrel, Sirocco) a sand
palette with high warp. Named profiles live in content data keyed
by body name/`BodyId` — **never derived from the `palette_index`
hash slot**, per `atmosphere.md` §4's rule that a halo must not
depend on a hash slot. The hash is retained only for the fallback
tint and the shared-variant assignment.

## 4. Determinism and seeding

Follow `terrain.md` §7 / `determinism.md` §0:

- **Sub-seed derivation (integer only):**
  `texture_seed = splitmix64(system_seed ^ mix(body_id)
  ^ TEXTURE_SPEC_VERSION)`. Height, warp, moisture, and palette
  jitter draw from **separate counter streams** (`texture_seed +
  1, +2, …` — fixed, documented), never a shared sequential RNG,
  so call order cannot change a result.
- **Integer-only noise path:** lattice hashes are integer mixes;
  interpolation is polynomial; no `ln`/`exp`/`sin`/`pow` in the
  generator. Same binary + target ⇒ bit-identical texture bytes;
  cross-platform equality is tolerance-only, as with physics — but
  textures are regenerated, never integrated, so a tolerance
  difference is visual only, never a desync.
- **Saves store almost nothing:** `(body_id, texture_spec_version,
  profile_id)`. Bumping `TEXTURE_SPEC_VERSION` invalidates the
  whole cache by design. The bake records a checksum in its
  header for the §9 determinism test.
- **No `HashMap` iteration in generation.** Streams are ordered
  counters; caches are keyed by `BodyId` in `Vec`/`BTreeMap`
  order, as elsewhere.

## 5. Resolution tiers and their interaction with mesh LOD

Bake size is a **kind/platform** property (§3 table); mesh LOD
(`lod.rs`: T0 > 400 px, T1 40–400, T2 < 40, ±10% hysteresis) is a
separate axis that only decides *whether* a texture is resident:

| Mesh tier | Textured body behaviour |
|---|---|
| T0 (> 400 px) | per-body texture resident (bake if absent); full mip chain |
| T1 (40–400 px) | resident if baked; mip chain serves the smaller disc |
| T2 (< 40 px) | eligible for eviction → palette tint; re-bake on upgrade |

No re-baking on tier change (the mip chain already handles
resolution), no texture-size pop. WebGL2 caps every bake at
512×256 (planets) / 256×128 (rest) and generates mips at load.
Anisotropy: 4× native, 1× WebGL2 — equirect grazing angles are
the only place anisotropy matters here, and the 740M's shared
memory makes it a minor win anyway.

## 6. Texture budget on the AMD Radeon 740M

Hardware frame: Radeon 740M = Phoenix iGPU, RDNA 3, 4 CU /
256 shaders, shared DDR5, no dedicated VRAM (`atmosphere.md` §7).
Contract: Medium ≤ 16.6 ms p95 at 1080p, 254 bodies
(`lighting-spec.md` §7.2); GPU memory ≈ 150 MB total (ADR-0008 §2
frame, `terrain.md` §8). A mip chain costs 4/3× the top level;
RGBA8 = 4 B/px, BC7 = 8 bpp = 1 B/px (4:1 vs RGBA8).

| Item | Top level | With mips, uncompressed | Resident policy |
|---|---|---|---|
| 6 planets, 1024×512, albedo + normal | 1.05 MB/map | 5.6 MB/planet (33.5 MB) | shipped BC7 KTX2: **2.8 MB/planet → 16.8 MB** |
| 12 moons, 512×256, albedo + normal | 0.26 MB/map | 1.4 MB/moon | 16.8 MB (evictable) |
| 25 dwarfs, 256×128, albedo + normal | 0.066 MB/map | 0.35 MB/dwarf | 8.8 MB (evictable) |
| 8 asteroid + 4 comet shared variants, 256×128 | — | 0.35 MB/variant | 4.2 MB (never evicted) |
| **Total (native, all resident)** | | | **≈ 46.5 MB** |

Against the rest of the GPU budget: Medium shadow maps ≤ 8 MB
(`lighting-spec.md` §7.2), atmosphere LUTs ≈ 20 MB for 6 planets
(`atmosphere.md` §2.1) — textures bring the sum to ≈ 75 MB, well
inside 150 MB. **Hard cap: 64 MB resident texture memory**
(Medium); the eviction queue (§2.4) sheds T2 bodies first, then
farthest T1, and never the shared rock variants. WebGL2 (no BC7
core; KTX2 transcoding is extension-gated) uses the half-size
PNG set: ≈ 14 MB total, no cap pressure.

**Frame cost (hypothesis, unmeasured):** a textured body costs
one extra texture fetch per fragment (normal map) over the flat
tint it replaces; albedo sampling already happens. Estimate
< 0.5 ms when a T0 planet fills ~40% of the frame — the same
order as the atmosphere LUT shell's estimate. Bake CPU is
amortised off-frame by the queue (§2.4). Both numbers are
acceptance hypotheses for the §9 benchmark, not claims.

## 7. WebGL2 (wasm)

The generator is CPU-only and format-agnostic, so WebGL2 inherits
determinism for free. Differences are upload-only: PNG inputs at
half resolution (§5), albedo `sRGB` / normal linear as usual,
mipmaps generated at load, sampler linear + `RepeatWrapping` on
`u` (seam continuity) and `ClampToEdge` on `v` (poles), no
anisotropy. No compute, no storage textures, no f64 — nothing
WebGL2-gated. Smoke test must assert a textured body is actually
drawn (the silent-no-op failure mode `atmosphere.md` §7 warns
about), not merely that no shader errors occurred.

## 8. The seam for replacing procedural with real textures

Licensing state is the gate, not the code. `docs/assets.md`
§109: the BachNewton site gives no license — no `LICENSE`, no
license field in `models.json`, no terms. The eight vendored GLBs
are **local-testing fixtures only**: not redistributable, not
bundled into release artifacts. The `common-resolve` *worlds*
(Cinder, Farrow, …) are meshes with embedded PNGs, not a planet
texture library — there is no licensed texture source today.
Procedural is therefore the shipped default on every target,
forever, until §8.1 is satisfied.

### 8.1 What must be true before a real texture ships

1. Written license from the owner, recorded in an asset manifest
   entry: source URL, license id/terms, retrieval date, file
   checksum. No manifest entry ⇒ loader refuses, procedural
   fallback (loud log, no panic).
2. Asset delivered as, or converted offline to, **equirectangular
   2:1 with UV0-compatible seam/pole behaviour** (§2.1 contract).
   Cube/tangent-atlas assets are converted at import time, never
   at runtime.
3. Per-map roles preserved: albedo (sRGB), normal (linear,
   `flip_normal_map_y` as authored), roughness/metallic if the
   source provides them (v1 procedural sets roughness scalar
   only, so an asset's MR map is an optional upgrade, not a
   requirement).

### 8.2 The swap point

```
TextureSource = Procedural { seed, profile }     // default, always
              | LicensedAsset { path, manifest_id }
```

Resolved per body at content load, recorded in the profile.
**Everything downstream is identical**: same `UV0` on the shared
ico meshes, same tangents, same `StandardMaterial` fields
(`base_color_texture`, `normal_map_texture`), same `(kind,
BodyId)` cache, same bake/eviction machinery (a `LicensedAsset`
is simply "already baked"). The generator and the asset loader
are two producers of one `BodyTextures` value; nothing in
`reconcile_body_visuals` / `sync_body_transforms` knows which
produced it. Switching a body to a real texture is a manifest
edit, not a code change — and reverting is equally a manifest
edit. Acceptance (§9) includes the unlicensed-asset refusal
test, so the gate cannot be bypassed by dropping a file in.

## 9. Sequencing and acceptance

1. **Headless generator** (pure, no Bevy): seed streams, 3-D
   value-noise fBm + warp, palette mapping, normal-from-height.
   Determinism and seam tests first.
2. **Material wiring:** tangents on shared meshes, `(kind,
   BodyId)` cache, tint fallback + handle swap, lazy bake queue
   with the 2/frame cap and 64 MB eviction.
3. **Pre-baked named planets:** offline generator + KTX2/PNG
   assets, CI checksum.
4. **Budget gate:** ADR-0008 §1.3 protocol, Scenes A/B/C with a
   T0 textured planet in frame; WebGL2 720p smoke.

### Acceptance tests (headless unless noted)

1. `texture_deterministic`: same `(seed, id, version)` ⇒
   bit-identical albedo + normal bytes; different stream ⇒ differs.
2. `height_seam_continuous`: `h(u=0, v) == h(u=W, v)` for all
   rows (3-D sampling); pole rows finite.
3. `warp_changes_field`: warped height differs from unwarped at
   the same seed; warp strength 0 reproduces plain fBm.
4. `palette_monotonic`: albedo follows stops in height order
   (ice only above its threshold; sea only below sea level);
   moisture blends only within a band.
5. `normal_from_flat_is_up`: constant height ⇒ every texel
   `(128, 128, 255)`; a ramp gives the analytic sign; normal
   length in `[0.9, 1.0]` after decode.
6. `budget_table`: pixel-count arithmetic for §6 (planets/moons/
   dwarfs/shared) matches the stated cap; eviction sheds T2 first.
7. `unlicensed_asset_refused`: a `LicensedAsset` entry with no
   manifest license record falls back to procedural, logs, no panic.
8. **Visual/measured (740M):** screenshot — Veyra at 6 R shows
   continents/sea, terminator shading from the normal map, no
   visible seam at the azimuth wrap; Medium p95 ≤ 16.6 ms with a
   T0 textured planet + Corvina in frame; WebGL2 720p smoke draws
   textures with no shader errors.

## Sources

1. Inigo Quilez. *Domain warping.* The two-pass warp
   `q = f(p)`, `r = f(p + Q q)`, `h = f(p + R r)` used in §2.1.
   https://www.iquilezles.org/articles/domain_warping/
2. Perlin, K. (1985). *An Image Synthesizer.* SIGGRAPH '85 —
   improved fade (quintic smootherstep) for lattice interpolation.
   https://doi.org/10.1145/35724.35730
3. Patel, A. *Making maps with noise functions* (Red Blob Games):
   value noise, fBm octave summation and amplitude normalisation
   by Σa_i (§2.1). https://www.redblobgames.com/maps/terrain-from-noise/
4. MaterialX, `mx_heighttonormal_vector3` (Sobel-scale height→
   normal conversion, §2.3) and *How to Make a Normal Map From a
   Height Map* (tangent-space RGB encoding, §2.3).
   https://github.com/AcademySoftwareFoundation/MaterialX/blob/main/libraries/stdlib/genglsl/mx_heighttonormal_vector3.glsl ;
   https://threenative.com/blog/normal-map-from-height-map/
5. Bevy 0.20.1, local registry: `bevy_mesh` `sphere.rs`
   (`Sphere::ico` emits `ATTRIBUTE_UV_0` from azimuth/inclination,
   §1); `bevy_pbr` `pbr_material.rs` (`normal_map_texture`:
   linear colour space, `is_srgb = false`, vertex-UV/tangent
   requirement, §1/§2.3).
6. GPU texture compression / VRAM math: BC7 8 bpp = 4:1 vs
   RGBA8, mip chain 4/3×, KTX2 as the BC7/ASTC container (§6).
   https://docs.mint.gg/guides/gpu-texture-compression-vram-calculator-bc7-astc-etc2-ktx2-and-mipmaps-guide ;
   https://deepraster.com/articles/ktx2-and-basis-universal-explained/
7. `docs/assets.md` §109 (license UNKNOWN; local-testing fixtures
   only; do not redistribute/bundle) and §1 (BachNewton
   `common-resolve` manifest inventory: world GLBs, not textures).
8. Project contracts: `docs/research/atmosphere.md` (§4
   profile-vs-hash rule, §7 740M/WebGL2 frame); `docs/research/terrain.md`
   (§2.2 value noise, §2.4 single-authority grid, §7 seeding);
   `crates/stellar-engine/src/render/body_render.rs` (shared ico
   meshes, palette cache, handle-swap pattern);
   `crates/stellar-engine/src/render/lod.rs` (tier thresholds,
   hysteresis); `docs/lighting-spec.md` §7.2 (740M budgets,
   shadow-map memory); `docs/adr/0008-perf-budget-and-lod.md` (§2
   budget, §3 presentation-only LOD); `docs/research/determinism.md`.
9. AMD Radeon 740M: Notebookcheck (RDNA 3 Phoenix, 4 CU /
   256 shaders, shared memory) https://www.notebookcheck.net/AMD-Radeon-740M-GPU-Benchmarks-and-Specs.716455.0.html ;
   TechPowerUp GPU database https://www.techpowerup.com/gpu-specs/radeon-740m.c4162
