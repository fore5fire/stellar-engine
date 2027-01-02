# Terrain Materials: Biome Palettes, Detail Textures, and LOD (v0.4.1+)

**Status:** Research / design recommendation. No engine code.
**Scope:** Materials for walkable terrain patches. Exterior planet and
asteroid textures remain the territory of `textures.md`; this document does
not add oceans, water simulation, terrain collision, or a second biome
classifier.
**Inputs read:** `docs/research/textures.md`, `terrain.md`, `biomes.md`,
`terrain-impl.md`, `terrain-streaming.md`, `lod.md`,
`docs/adr/0015-terrain-heightfield.md`, and `docs/adr/0008-perf-budget-and-lod.md`.

## 0. Recommendation (TL;DR)

1. **Keep one biome authority.** `biome_at(body, x, y)` remains the pure,
   first-match-wins function used by mesh building and handheld scans. A
   material palette is only a lookup from its result; it must never make a
   second classification or feed traction, grounding, erosion, or physics.
2. **Use data-driven biome palettes.** Each biome names an sRGB tint range,
   a detail family, roughness, normal strength, and slope-darkening factor.
   Composition chooses rock/regolith variants; a palette hash slot never
   chooses a biome or a named body's material.
3. **First detail pass: one shared procedural detail set.** Use a neutral,
   tileable albedo map and a matching linear normal map, multiplied/modulated
   by the per-vertex biome tint. This fits the existing `StandardMaterial`
   path and avoids a custom splatting shader. The detail maps are shared by
   all chunks, not duplicated per chunk or per biome.
4. **Procedural is the shipped default.** Bake detail deterministically on
   the CPU from `(system_seed, body_id, TERRAIN_MATERIAL_SPEC_VERSION,
   detail_family)`. No runtime file I/O and no unlicensed art. Licensed
   assets require the manifest/license gate described in `textures.md`.
5. **LOD changes geometry and residency, not the material recipe.** The
   existing 2/4/8/16/32 m mesh LODs keep their distance bands and 0.85/1.15
   hysteresis. The same detail textures and mip chain serve every mesh LOD;
   never re-bake textures when a chunk changes LOD. Far, unloaded chunks may
   fall back to vertex tint when their shared detail resources are evicted.

## 1. Material model and invariants

A biome sample and its render style are separate values:

```text
biome_at(body, x, y) -> BiomeSample {
    biome: BiomeId,
    material: MaterialId,
    tint: srgb,
}

MaterialStyle {
    biome: BiomeId,
    base_srgb: [u8; 3],
    detail_family: DetailFamilyId,
    roughness: f32,
    normal_strength: f32,
    slope_darkening: f32,
}
```

The following rules are acceptance criteria:

- `biome_at` reads only the scan profile, the immutable baked height grid,
  slope, and the independent moisture field. Material textures are derived
  presentation data and are never inputs to that function.
- Mesh vertices, handheld scans, and any future prop-placement query use the
  same `(biome, material)` result at the same patch coordinate.
- Material style and detail textures are regenerated from content/version
  identity. Snapshots do not serialize textures, materials, mesh LODs, or
  cache state.
- Water/shore is a dry surface class in the current terrain slice. It does
  not create a liquid surface, swimming, a water collider, or a traction
  change. Gas and ice giants without a `TerrainProfile` have no patch
  material.
- The current compatible render path remains `StandardMaterial` with vertex
  colours and `NotShadowCaster`. A custom biome-splatting material is a
  separate, benchmark-gated follow-up, not a silent prerequisite for this
  detail pass.

## 2. Biome palettes

### 2.1 Default palette rows

Colours below are authored **sRGB** defaults, not linear-light values and
not measured final-pixel values. Convert to linear for rendering. Per-body
profiles may select a composition variant or adjust a tint within its row;
they may not bypass the biome gates.

| Biome / material | Default sRGB tint | Detail family | Roughness | Normal strength | Slope darkening |
|---|---|---|---:|---:|---:|
| Temperate vegetation / grass | `#5F7F3A`; wet `#354F32`, dry `#7A8B45` | `grass_fine` | 0.88 | 0.25 | 0.15 |
| Arid vegetation / scrub | `#8B8150`; dry `#A89A62` | `scrub` | 0.92 | 0.20 | 0.15 |
| Wetland / wet ground | `#40583B`; muddy `#5B6242` | `mud_grass` | 0.82 | 0.30 | 0.15 |
| Shore / beach regolith | `#B7A77A` | `sand` | 0.90 | 0.20 | 0.25 |
| Water/shore surface class (dry) | `#66858C` blue-grey | `wet_sediment` | 0.55 | 0.15 | 0.15 |
| Ice / snow | `#D9E2E5`; dry CO2/NH3 ice `#C4D0D2` | `ice_crack` | 0.65 | 0.18 | 0.10 |
| Exposed rock / scree | rocky `#77736B`, metallic `#625F5C`, icy `#A7B1B4` | `rock_fracture` | 0.95 | 0.55 | 0.35 |
| Regolith / sand | `#9A8667`; pale `#B09A78` | `grain` | 0.96 | 0.30 | 0.35 |

These are starting content values, not claims about the current demo. They
must be validated as content before use. In particular, the dry water/shore
row is not a promise of reflective liquid water.

### 2.2 Palette application

- Evaluate `biome_at` at each chunk vertex when the `(chunk_id, lod)` mesh is
  built. Store the resulting biome/material id and tint as vertex colour;
  do not re-run classification per frame.
- Apply slope darkening to the tint, not to the height grid or probe normal:

```
rock/regolith: factor = 1 - 0.35 * min(slope, 1.0)
vegetation/ice: factor = 1 - 0.15 * min(slope, 1.0)
tinted = base_tint * factor
```

  The exact factor is content data, with these values as defaults. Clamp the
  final colour to the valid sRGB/linear range rather than allowing negative
  or overbright vertex colours.
- A steep slope still wins over vegetation, water, and ice according to the
  existing biome priority. A texture or tint upgrade must not change that
  priority or the scan result.
- Composition selects among rock/regolith variants; it does not select a
  random palette index. Named bodies use authored profile rows, and generated
  bodies use deterministic profile generation.

## 3. Detail textures

### 3.1 First-pass texture contract

The first detail pass uses **one shared, neutral detail set for the whole
patch**, not one material per biome:

| Map | Format and colour space | Purpose |
|---|---|---|
| Detail albedo | RGBA8, sRGB; native 256x256, Low/WebGL2 128x128 | Neutral near-white granular modulation; vertex colour supplies biome hue |
| Detail normal | RGBA8, linear (`is_srgb = false`); same resolution as albedo | Fine relief complementary to the baked grid normals |

The albedo should be near-white with restrained value variation (approximately
0.75–1.0), so it modulates rather than replaces the biome palette. The normal
map is derived from the same detail height field by central differences and
uses flat = `(128, 128, 255)`. The grid remains authoritative for large-scale
relief; the detail normal is only a shading overlay.

The detail family rows in §2 describe the intended future material vocabulary
and content validation. They do **not** require seven simultaneously bound
materials in the first pass. Per-biome detail families become active only in
a later custom material/texture-array design, after a measured need.

### 3.2 Deterministic procedural generation

Generate the detail set once per patch/detail version, behind the terrain
loading state:

```
seed = splitmix64(system_seed ^ mix(body_id)
                  ^ TERRAIN_MATERIAL_SPEC_VERSION ^ detail_family_stream)
height = tileable_value_noise_fbm(seed, 4–6 octaves)
albedo = neutral_palette(height, independent_detail_stream)
normal = central_difference_normal(height, strength)
```

- Use integer lattice hashes and polynomial interpolation; no transcendental
  functions in the generation path. Use a periodic lattice so opposite edges
  tile exactly.
- Albedo and normal derive from the same height field. Moisture and biome
  classification do not consume this detail stream.
- Cache the generated maps by `(detail_family, resolution, spec_version)`.
  The first-pass shared set has one family/resolution entry; future family
  entries must remain bounded.
- Native targets may use BC7 KTX2; WebGL2 uses PNG with generated mipmaps.
  Albedo remains sRGB and normal remains linear on both paths.
- If a licensed detail asset is ever added, require source URL, license id or
  terms, retrieval date, and checksum in the asset manifest. Otherwise refuse
  it, log the refusal, and use the procedural set; never redistribute the
  unlicensed fixtures.

### 3.3 UVs, tangents, and material sharing

- Emit UV0 from **patch metres**, not vertex indices or camera position:
  `u = x / 4 m`, `v = y / 4 m`. Thus one detail tile covers 4 m and the same
  patch point has the same UV at every mesh LOD. Use repeat wrapping on both
  axes; the periodic generator makes the repeat seam continuous.
- Generate tangents once for each completed chunk/LOD mesh, including duplicated
  skirt vertices, and cache them with that mesh. `StandardMaterial` normal
  mapping requires UVs and tangents; do not generate them every frame.
- Use one shared detail material handle for the patch where possible, with
  vertex colours carrying biome variation. Do not allocate a texture or
  material per chunk. A queued LOD replacement keeps the old complete mesh and
  material until its replacement is ready.
- Skirts use the same detail UVs as their edge vertices and the same material;
  they are presentation geometry only and never become collision surfaces.

### 3.4 Deferred per-biome splatting

A future requirement for different visible patterns in grass, rock, and ice
may use a custom material with per-vertex biome weights and a texture array or
carefully padded atlas. That design needs explicit native/WebGL2 shader tests,
atlas mip/bleeding tests, and a draw-call/budget gate. Do not approximate it by
interpolating UVs between atlas tiles or by splitting every chunk into many
per-biome draws without measurement.

## 4. LOD and texture residency

### 4.1 Keep mesh LOD and material LOD separate

The terrain mesh LOD remains:

| Mesh LOD | Grid step | Tris/chunk | Nominal camera-to-centre band |
|---|---:|---:|---|
| L0 | 2 m | 8192 | < 128 m |
| L1 | 4 m | 2048 | < 256 m |
| L2 | 8 m | 512 | < 512 m |
| L3 | 16 m | 128 | < 1024 m |
| L4 | 32 m | 32 | beyond |

Retain the existing upgrade/downgrade hysteresis (`0.85 × band` /
`1.15 × band`), the above-500 m L2 cap, and the Low/WebGL2 finest-step cap.
LOD selection uses f64 camera distance in patch coordinates. It remains
presentation state and never changes the height grid or probe.

### 4.2 Detail sampling policy

| Situation | Detail behaviour |
|---|---|
| L0/L1 near ground | Shared albedo + normal resident; full mip chain; up to 4x anisotropy native |
| L2/L3 | Same maps and mip chain; no re-bake or texture-size change |
| L4 / high altitude | Same maps while resident; normal detail is filtered by mips, not replaced by a new recipe |
| Outside active/prefetch region | Detail resources may be evicted under the shared-memory cap; vertex tint is the fallback |
| Low / WebGL2 | Bake the 128x128 set initially; 1x anisotropy; no runtime format or resolution switching |

The important rule is: **mipmaps provide detail LOD; mesh LOD does not trigger
a new texture bake.** A chunk may fall back to vertex tint only when its detail
resource is genuinely evicted, not merely because its mesh LOD increased.
Fallback and re-upload are deterministic and occur outside the required render
region where possible. Never evict a resource still needed by a required chunk
just to make room for another chunk.

With mips, one 256² RGBA8 map is approximately 0.33 MiB and a 128² map about
0.083 MiB; the shared albedo + normal pair is therefore about 0.67 MiB native
or 0.17 MiB Low/WebGL2 before alignment. BC7 reduces this further. These are
budget calculations to verify, not measured memory claims. The shared set must
be counted once, not once per chunk.

## 5. Tests

### 5.1 Headless / pure tests

1. `palette_lookup_is_total`: every biome has exactly one valid material row;
   colours, roughness, normal strength, and darkening factors are in range;
   every referenced detail family exists; duplicate ids fail content load.
2. `palette_does_not_reclassify`: material lookup and texture generation leave
   `biome_at` output unchanged; mesh vertex material ids and handheld scan
   results agree at identical patch coordinates.
3. `biome_gates_still_apply`: no atmosphere means no vegetation; failed
   pressure/volatile gates never produce water or vegetation; slope still
   outranks moist temperate ground.
4. `slope_darkening_is_bounded`: zero slope leaves tint unchanged; high slope
   applies the row's factor without negative or overbright output; rock and
   vegetation use their respective factors.
5. `detail_texture_is_deterministic_and_tileable`: identical
   `(seed, family, resolution, version)` gives bit-identical bytes on the same
   binary/target; opposite edges match; a different seed differs; generation
   uses no transcendental noise path.
6. `detail_normal_matches_height`: flat height produces `(128,128,255)`;
   a ramp has the analytic sign; decoded normals are unit length within
   tolerance and the normal texture is linear.
7. `detail_uv_is_patch_stable`: the same `(x,y)` produces the same UV at every
   mesh LOD, after chunk cache eviction, and after origin/anchor rebase; UVs
   are independent of camera and vertex order.
8. `detail_tangents_and_skirts_are_valid`: every textured mesh has finite
   tangents and UVs, including duplicated skirt vertices; flat/ramp tangent
   tests cover orientation and wrap seams.
9. `detail_memory_budget`: pixel/byte arithmetic for native and Low/WebGL2
   sets includes mip chains and alignment; the shared set is counted once and
   remains below the approved terrain texture budget.
10. `material_lod_does_not_rebake`: forcing L0 through L4 leaves detail map
    checksums unchanged and changes only the expected mesh/LOD state.
11. `material_fallback_is_deterministic`: evicting and rebuilding detail
    resources restores the same bytes and tint fallback; required chunks are
    never left without a complete material or mesh.
12. `materials_do_not_change_physics_or_scans`: with materials loaded,
    unloaded, and forced through every LOD, 100 macro physics steps are
    bitwise identical and sampled scan biome/material results are unchanged.
13. `unlicensed_detail_asset_refused`: an asset without a manifest license
    record falls back to procedural detail, logs, and does not panic.

### 5.2 Visual and measured gates

14. Capture Veyra at eye level and at LOD boundaries: biome distribution is
    visible, detail does not swim with camera/LOD changes, skirts retain the
    edge material, and no cracks or normal-map popping appear.
15. Capture Kestrel-class dry terrain and Sirocco-class cold terrain: no green
    vegetation appears on dry bodies, ice appears only where the shared
    classifier permits it, and dry water/shore is not rendered as a liquid
    simulation.
16. Exercise detail eviction/fallback and re-entry; verify deterministic
    restoration and no missing required chunks.
17. Run the surface-walk Scene D on the Radeon 740M at Medium 1080p using the
    ADR-0008 protocol: total p95 ≤ 16.6 ms and render CPU ≤ 1.5 ms. Record
    detail bake time and texture/mesh high-water marks rather than treating
    estimates as measurements.
18. Run the WebGL2 720p smoke test with Low caps and verify that terrain and
    its detail material are actually drawn, with no shader errors or silent
    no-op fallback.

## 6. Sequencing

1. Add and validate palette rows and their pure tests while retaining the
   current vertex-tint renderer.
2. Add the deterministic shared detail generator, patch-stable UVs, tangents,
   and shared material wiring behind the existing loading state; retain vertex
   tint as fallback.
3. Run the determinism, scan-agreement, physics-invariance, memory, WebGL2,
   and Scene D gates.
4. Consider per-biome splatting only if the measured visual need justifies a
   custom material. It must not alter `biome_at`, collision, or snapshot
   semantics.

## Sources

1. `docs/research/terrain.md` §2.4, §3, §6–§9: baked-grid authority, chunk
   LOD, biome mapping, determinism, and acceptance discipline.
2. `docs/research/biomes.md` §3–§4 and §10: scan-gated classification,
   material lookup, tint rules, and scan agreement.
3. `docs/research/terrain-impl.md` §5–§8 and
   `docs/research/terrain-streaming.md` §1–§6: current mesh/LOD, material
   sharing, streaming, memory, and test contracts.
4. `docs/research/textures.md` §0, §4–§9: procedural-default policy,
   colour-space/tangent requirements, licensing gate, and texture budgets.
5. `docs/adr/0015-terrain-heightfield.md` D2–D4 and
   `docs/adr/0008-perf-budget-and-lod.md`: presentation-only LOD and
   physics/material separation.
