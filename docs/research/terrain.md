# Planetary Terrain (v0.4): Heightfield Patches, Chunked LOD, Analytic Collision

**Status:** Research brief / specification. No engine code.
**Scope:** Walkable relief on rocky bodies for surface exploration — a
deterministic heightfield *patch* per landing zone, rendered as chunked
quads with skirts, collided against by analytic height lookup (no mesh
raycast), biome/material mapped from scan data, all inside the
surface-local frame stack of ADR-0011. Space first, surfaces later:
terrain does not exist before v0.3 EVA walking on spheres works.
**Inputs read:** `docs/adr/0011-eva-nested-frames.md` (§1 frame stack,
§2.5 walking, §3 `SurfaceProbe` seam, §4 sequencing), `docs/research/eva.md`
(§2 frame stack, §5 walking, §6.2 terrain seam), `docs/research/atmosphere.md`
(§7 740M budgets, §8 interior deferrals), `docs/research/scanning.md`
(§4 `ScanProfile`, §6 determinism), `docs/research/lod.md` (§2 angular
LOD, §5 budgets), `docs/research/collider-shapes.md` (§4.5 mesh BVH —
the alternative rejected here), `docs/research/determinism.md`,
`docs/adr/0002-units-and-frames.md`, `docs/adr/0008-perf-budget-and-lod.md`,
`docs/demo-system.md` (planet radii 2.4e5–8.0e5 m).

## 0. Recommendation (TL;DR)

1. **One landing patch per body in v0.4, not a global planet mesh.**
   A square patch in the tangent plane at a `SurfaceAnchor` (default
   4096 m across, max 8192 m), height `h(x, y) ≥ 0` above the body's
   sphere datum `R_body`. The exterior icosphere stays the planet;
   the patch overlays it only inside the `Surface` frame. Gas/ice
   giants (Corvina, Thalia) get no terrain — atmosphere entry, not
   a surface.
2. **Generation is two bake-only passes, never a runtime cost.**
   Integer-hash value-noise fBm defines the pre-erosion shape; a
   fixed-order droplet (particle) hydraulic-erosion bake carves it
   into a stored `f32` height grid. Collision and mesh building both
   read that grid. fBm alone is never authoritative after the bake.
3. **Rendering: 128 m chunks, five distance LODs (2/4/8/16/32 m
   steps), hysteresis, and vertical skirts.** No geomorphing, no
   tessellation shaders, no custom material — `StandardMaterial`
   with per-vertex biome tint. Terrain does not cast shadows in v0.4.
4. **Collision is a new `SurfaceProbe::Heightfield` backend, not a
   mesh raycast.** Analytic bilinear height lookup + central-difference
   gradient normal + conservative chord sampling with bisection for
   the swept test. The suit controller from ADR-0011 §2.5 is
   unchanged — only the probe backend differs from the sphere.
5. **Biomes are a pure function of scan data + terrain fields.**
   `ScanProfile` (composition, atmosphere, temperature) gates what
   can grow; elevation/slope/moisture pick the material. The same
   function tints mesh vertices and answers handheld scans, so the
   visual and the scan cannot disagree.
6. **Determinism: seed-derived, integer-only noise, sequential
   erosion, nothing serialised but the seed.** Rebuilding a patch
   from `(system_seed, body_id, terrain_spec_version)` is
   bit-identical on the same binary/target (determinism.md §0
   contract), and saves store only the seed + profile id.

## 1. Where terrain sits (and what it must not touch)

```
stellar-physics   SurfaceProbe (sphere v0.3) + Heightfield backend (v0.4)
                  height grid lookup, normal, swept test — f64, Bevy-free
                  suit micro-solver unchanged (ADR-0011 §2.5)
stellar-engine    TerrainProfile content, patch generation/erosion bake,
                  chunk LOD, Surface-frame chunk transforms
stellar-demo      one authored landing zone per rocky body (Veyra first)
```

Rules inherited, not re-decided:

- **Physics never reads a frame.** The probe converts barycentric →
  body-fixed → patch coordinates in f64 (ADR-0011 §1.4). Chunk
  `Transform`s, `ActiveFrame`, and LOD tier are presentation only
  (ADR-0008 §3.1, §3.6). `lod_does_not_change_physics` discipline
  extends to terrain: rebuilding a chunk mesh must leave
  `PhysicsWorld` bitwise identical.
- **One radius source of truth.** `surface_radius(body, direction)
  = R_body + h(direction)` replaces the sphere-era constant in both
  `frame_pose(Surface)` and the probe (ADR-0011 §1.1, §3). The
  visual mesh scale never feeds collision.
- **The ship stays on spheres.** Ship contact is the 1 s macro
  substep; a heightfield sweep for a 3000 m/s² body is out of
  scope. Landing the ship on a terrain body is sphere-approximate
  in v0.4 (as today); only the suit (`Kind::Agent`, 1/60 s
  micro-steps) queries the heightfield. Vehicle hulls are v0.5+.
- **No dual height source.** Pre-erosion fBm, post-erosion grid,
  and mesh vertices all derive from one baked grid (§2.4). If the
  visual shows a ridge the probe does not, that is a bug, and the
  acceptance tests (§9) are written to catch it.

## 2. Heightfield generation

### 2.1 The patch model

A terrain patch is authored in a tangent plane at a `SurfaceAnchor`
(ADR-0011 §1.1: body-fixed unit `normal` + orthonormal `heading`).
Local coordinates `(x, y)` are metres east/north of the anchor
along the frame axes `(heading, up × heading)`, `z = h(x, y)` is
metres above the sphere datum. The barycentric surface point for a
patch coordinate is

```
dir(x, y) = normalize(anchor_normal + (x·east + y·north) / R_body)   // gnomonic
point     = body.position + R_body * dir * (1 + h(x, y) / R_body)
```

For a 4096 m patch on the smallest planet (R = 2.4e5 m) the
half-angle is ~0.0085 rad; gnomonic distortion across the patch is
< 0.01% and the radial-gravity approximation of EVA §5.1 is
unaffected. This keeps the patch a true 2D height function (the
precondition for analytic lookup in §5) while living on a curved
body. Outside the patch extent the probe delegates to the sphere
(`h = 0`).

Two consequences of the model, both deliberate:

- **`h ≥ 0` always.** Relief is built *above* the datum sphere.
  Valleys are `h ≈ 0`, never below. The exterior icosphere can
  therefore stay visible underneath the patch without poking
  through, and the patch boundary tapers to `h = 0` (last 256 m,
  cosine blend) so the sheet meets the sphere with no cliff and no
  visual seam. Craters/valleys are relative depressions in `h`,
  which is all a heightfield needs.
- **Amplitude is pocket-scaled.** Relief amplitude is
  `0.0005–0.0015 × R_body` (120–360 m for the rocky bodies),
  comparable in *fractional* terms to real relief (mountains
  ~5e-3 of Earth radius, valleys counted from a datum), not
  absolute Earth metres. Feature scales are also relative: base
  fBm wavelength 256 m, octaves down to ~8 m.

### 2.2 Value noise and fBm (pre-erosion shape)

Base noise is **value noise on an integer lattice**, not Perlin
gradient noise: each lattice vertex gets a hash value in `[0, 1)`,
interpolated with the quintic smootherstep `6t⁵ − 15t⁴ + 10t³`
(Perlin's improved fade, polynomial only — no `sin`/`cos`/`exp`
anywhere in the noise path, so generation is libm-free, see §7).

```
hash(ix, iy, stream) -> u64        // splitmix64-style integer mix
noise(x, y) = bilinear( hash values at lattice corners, smootherstep )
fbm(x, y)   = Σ_i  a_i · noise(f_i · x, f_i · y) / Σ_i a_i
              a_i = persistence^i ,  f_i = lacunarity^i
```

Defaults per `TerrainProfile`: octaves 5, lacunarity 2.0,
persistence 0.5, base frequency 1/256 m. Octave phases come from
the stream hash, so different octaves do not share lattice
correlation. A `ridge_mix ∈ [0, 1]` profile parameter blends the
octave value `n` toward the ridged form `1 − |2n − 1|` (sharp
crests, flatter floors) — rocky bodies (Kestrel, Sirocco) use
0.4–0.7, Veyra 0.1. Ridging is applied per octave *before*
summation, never as a post-hoc height transform, so erosion sees
the shape it will carve.

The fBm output is mapped to `[0, amplitude]` with a fixed
contrast curve (linear in v0.4; a power curve is a profile knob,
not a per-body special case). `fbm` is a pure function of
`(seed, x, y, profile)` — no state, no tables built at runtime
beyond the hash.

### 2.3 Hydraulic erosion: droplet bake, not a fluid solver

Full Navier–Stokes / cellular flow-accumulation erosion is
rejected for v0.4: it is a research-grade solver, hard to make
deterministic under parallelisation, and unnecessary for
walkable relief. The bake is the standard **droplet (particle)
approximation** [4][5]: each droplet spawns at a seeded grid
cell, flows downhill along the height gradient (with inertia),
carries water and sediment, erodes where its sediment load is
below capacity and deposits where above, and dies after a fixed
lifetime or when flat. Parameters are profile data:
droplet count (default 64 000 for a 4096 m patch), lifetime
30–60 steps, inertia 0.05–0.3, erosion radius 3 cells,
`capacity_factor`, `min_slope`.

Properties the design relies on:

- **Bake-only.** Erosion runs once, at patch generation (first
  descent, or at content-build time), into the stored grid.
  Runtime code never erodes. The suit, mesh builder, and scan
  queries all read the baked grid, so erosion cannot desync
  visual from collision.
- **Sequential and fixed-order.** Droplets are processed in RNG
  stream order, one at a time. No parallel erosion (floating-point
  order would change the result), no `HashMap` anywhere. A
  parallel erosion pass is explicitly out of scope even if it
  looks faster.
- **It creates the features fBm cannot:** channels, gullies,
  talus fans, and deposition flats — the slope distribution a
  walking controller actually exercises. Thermal (talus-angle)
  relaxation is a v0.4.1 optional second bake pass over the same
  grid; v0.4 ships hydraulic only.
- **Cost is a load-time budget, not a frame budget.** 64 000
  droplets × ~40 steps ≈ 2.6 M cell updates plus 5-octave fBm
  over a 2048×2048 grid (§2.4) — order 10⁷ noise evaluations.
  Measure it (§9); accept a synchronous generation of up to
  ~1 s on first descent behind a loading state, cache the grid
  for the session, and never regenerate per frame or per chunk.

### 2.4 The baked grid is the authority

The patch is stored as a regular grid at **2 m spacing**:
`2048×2048` samples (4097×4097 vertices, ~16.8 MB `f32`) for the
default patch. At generation:

1. Evaluate fBm at every grid node (integer lattice coordinates
   in patch metres, so shared edges between would-be tiles are
   identical by construction).
2. Run the droplet bake in place on that grid.
3. Record `max_slope` (max `|∇h|` over all cells) and the grid
   checksum in the patch header — used by the swept test (§5.2)
   and by the determinism test (§9).

Mesh building and collision sample *only this grid* (bilinear
interpolation, §5.1). The fBm function is retained for the
pre-bake shape, for the moisture field (§6), and for tests —
never as a collision fallback. If a chunk mesh is rebuilt, it is
rebuilt from the grid, so a visual rebuild can never change what
the suit collides with.

## 3. Chunked LOD rendering

### 3.1 Chunks and distance LOD

The patch is partitioned into **128 m chunks** (32×32 chunks for
the default patch). Each chunk renders as a regular quad grid
sampled from the height grid. LOD is chosen by **distance from
the camera to the chunk centre** (f64, in patch-plane metres),
not by angular size — the body-LOD rule of ADR-0008 §3.2 answers
"how big is the planet on screen", while terrain needs "how far
is this ground from the eye at 1.7 m". The two rules must not be
merged.

| LOD | Grid step | Tris/chunk | Vertex spacing | Use |
|---|---|---|---|---|
| L0 | 2 m | 8 192 | base grid | camera on/near ground |
| L1 | 4 m | 2 048 | 2 base cells | |
| L2 | 8 m | 512 | 4 base cells | |
| L3 | 16 m | 128 | 8 base cells | |
| L4 | 32 m | 32 | 16 base cells | far / high altitude |

Distance bands (metres from camera, defaults): L0 < 128,
L1 < 256, L2 < 512, L3 < 1024, else L4. **Hysteresis:** upgrade
only when inside `0.85 × band`, downgrade only when outside
`1.15 × band` (lod.md §2.3 pattern, widened to ±15% because
terrain popping is visible as silhouette steps at eye level).
Inside a band, keep the current LOD. LOD state is presentation
state: recomputed every frame from f64 distance, never
serialised.

**Altitude cap.** The pocket horizon at eye height is
`√(2·R·h_eye) ≈ 900 m` on Veyra, so ground-level detail beyond
~1 km is below the horizon anyway. When the camera altitude
exceeds 500 m, cap detail at L2 regardless of horizontal
distance (the patch is being seen as topography, not walked on);
above 5 km the `Surface` frame exits (ADR-0011 §1.3) and the
patch is hidden entirely. Render radius is therefore
`min(2048 m, max(1024 m, 2 × altitude + 512 m))` — at ground
level ~1024 m (about 200 chunks in the square, ~100 in the
frustum), not the whole 4096 m patch.

### 3.2 Skirts: closing the cracks between LODs

Adjacent chunks at different LODs disagree at their shared edge:
the fine chunk samples the grid every 2 m, the coarse chunk
every 16 m, so the coarse edge is a chord cutting across the
fine edge's terrain. From a camera above the ground, the gap
between the two surfaces is visible as a crack [1][2].

v0.4 closes it with **vertical skirts** (Ulrich's chunked-LOD
solution [1]): every chunk at L1–L4 emits, along each of its
four boundary edges, a strip of triangles hanging straight down
in the patch `up` direction from the edge vertices by
`skirt_depth = max(8 m, 2 × step)` (32 m at L4, 8 m at L1).
The skirt is double-sided, shaded with the same vertex colour
as its edge, and is never LOD-swapped independently of its
chunk. From above, the skirt occludes the crack; from a
ground-level camera the skirt is edge-on and invisible. The
patch boundary itself gets a skirt down to the datum plane
(`h = 0`), hiding the sheet edge where it meets the sphere.

Geomorphing / continuous LOD (interpolating vertex heights
between LODs in the vertex shader) and hardware tessellation
are **rejected for v0.4**: they need a custom shader path and
still need skirts at patch edges, for a popping problem that
hysteresis + skirts already solve at eye level. Revisit only
with a measured popping complaint (screenshot clip, §9).

### 3.3 Mesh building and caching

- A chunk mesh is built on the CPU from the height grid only:
  positions (patch metres, `z = h` sampled at the LOD step),
  normals by central differences of the grid at the vertex
  (§5.1), UVs as patch metres (texture repeat), and per-vertex
  biome tint (§6). No noise evaluation, no erosion, no RNG.
- Built meshes are cached by `(chunk_id, lod)` in a bounded
  LRU (64 entries). Re-entering a region reuses meshes instead
  of rebuilding them. LOD changes rebuild at most **8 chunks
  per frame**, nearest-first; a queued chunk keeps its previous
  LOD until rebuilt (never a missing chunk, never a half-built
  one).
- Chunks are Bevy entities with `StandardMaterial`, vertex
  colours on, `NotShadowCaster` in v0.4 (terrain self-shadowing
  is deferred; slope darkening is baked into the vertex tint
  instead). Frustum culling uses a bounding sphere in patch
  coordinates (radius ≈ chunk diagonal / √2 + amplitude).
- **Frame integration:** patch axes are the anchor's axes
  (§2.1), so chunk vertices are stored in patch `(east, north,
  up)` metres. When the active frame is `Surface`, its axes
  equal the patch axes and only its *origin* moves (anchor
  rebasing, ADR-0011 §1.3): a chunk's `Transform` is
  `translation = chunk_origin_in_patch − frame_origin_in_patch`,
  recomputed every frame from f64 — no mesh rebuild on rebase,
  no swimming, exactly the ADR-0011 §1.3 rule. When the frame
  is `Body`/`System` (altitude above `H_enter`), chunks are
  hidden and the icosphere carries the planet.

## 4. Surface-local frame integration

Terrain adds no new frame kind. It is content inside the
existing `FrameId::Surface { body, anchor }` (ADR-0011 §1.1):

- The patch anchor *is* the `SurfaceAnchor` (§2.1). `frame_pose`
  composes `body.position + R_body · normal · (R_body + h(0,0))`
  — note the `h(0,0)` term: the frame origin sits on the
  terrain surface at the anchor, not on the datum sphere, and
  the probe and the frame share the one `surface_radius`
  lookup (ADR-0011 §3, "no dual source of truth").
- **Walking is barycentric.** The suit integrates in barycentric
  f64 (ADR-0011 §2.3); the probe returns normal, signed
  distance, and surface velocity in barycentric f64. The camera
  up is the smoothed terrain normal (EVA §5.1 parallel-transport
  rule), and walking projects onto `R_body + h(x, y)` rather
  than `R_body`. No Coriolis/fictitious terms, no local-frame
  integration — the frame is a view.
- **Frame switches do not change physics.** `frame_switch_does_
  not_change_physics` (ADR-0011 §1.6) extends to terrain: the
  same suit walk, run with the active frame forced `System`,
  `Body`, and `Surface` in turn, must be bitwise identical.
  The probe's barycentric → patch conversion uses `BodyAttitude`
  (§1.2 side table) only when the body rotates; v0.4 demo
  planets may keep `ω = 0`, but the conversion must not assume
  identity.
- **Entry/exit gates.** The patch loads (grid generation, §2.3)
  when the focus descends below `H_enter` (ADR-0011 §1.3,
  default 5 km / `0.05·R`) on a body with a `TerrainProfile`;
  it unloads (entities despawned, grid dropped) above
  `H_exit = 1.2 × H_enter`. Generation is therefore never on
  the ship-flight path — space stays fast, surfaces pay once.
  Suit grounding is only possible inside the patch extent;
  outside it the probe is the sphere, so a suit walking off
  the patch edge walks onto smooth sphere (the taper, §2.1,
  makes this a slope change, not a step).

## 5. Collision with the heightfield (analytic, no mesh raycast)

Terrain collision goes through the ADR-0011 §3 `SurfaceProbe`
seam as a third backend. The suit controller never sees
triangles, BVHs, or mesh indices.

```rust
enum SurfaceCollider {
    Sphere,                                  // v0.3
    Heightfield { grid: Arc<HeightGrid> },   // v0.4 — this doc
    Mesh { mesh: Arc<TriangleMesh> },        // later — collider-shapes §4.5
}
```

### 5.1 Height and normal lookup

`closest_surface(point)`:

1. Convert `point` to body-fixed direction `d`, then to patch
   coordinates `(x, y)` by inverting the gnomonic map of §2.1
   (f64 throughout). Outside the patch → sphere backend.
2. Bilinear interpolation of the four surrounding grid nodes
   gives `h(x, y)` (f32 nodes promoted to f64 — conversion is
   exact). `signed_distance = |point − centre| − (R_body + h)`.
3. Normal from central differences of the grid at `(x, y)`
   (half-cell spacing, clamped at the patch edge):
   `n = normalize(−∂h/∂x · east − ∂h/∂y · north + up)`,
   rotated into barycentric by body attitude. Central
   differences are chosen over the analytic derivative of the
   bilinear patch because the bilinear derivative is
   discontinuous at every cell boundary — a walking suit would
   feel a normal step every 2 m. The gradient is a deterministic
   function of the grid only.
4. `surface_velocity = v_body + ω × r` at the surface point
   (ADR-0011 §3 sphere backend formula, unchanged).

Grounding (ADR-0011 §2.5) uses these directly: grounded while
signed distance ≤ `ground_snap_m` and relative velocity to the
surface point is non-separating; the controller projects the
suit onto the surface and drives tangential velocity toward the
walk input. Slope limits now have teeth: `n · up < max_walk_
slope_cos` (default cos 50°) disables traction and the suit
slides — exactly the behaviour ADR-0011 §2.5 specifies for
terrain normals.

### 5.2 Swept test: conservative sampling + bisection

Free-fall landing and fast EVA impacts need a swept test, but
**not a triangle raycast**. The chord from the last micro-step
endpoint to the next is sampled at horizontal intervals of
`ds ≤ 1 m` (≤ half a cell), evaluating the analytic height
lookup at each sample. The first penetrating sample brackets
the crossing; bisection (10 iterations, f64) refines it to
~1e-3 m. The bracket is conservative because `max_slope` is
known from the bake (§2.4): if the minimum clearance along the
segment is below `max_slope · ds / 2`, the segment is
subdivided once more before accepting a miss — a chord cannot
dip below the surface between samples by more than that bound.
Suit radius enters as the usual expansion: the test solves for
the point surface reaching `r_suit` below the suit centre
along the local normal, as the sphere backend solves
`r_body + r_actor` (ADR-0011 §3). Impact response is the
existing inelastic contact path — normal velocity killed,
tangent preserved, grounding engaged on low-speed contact.

This is deliberately *not* the `Collider::Mesh` BVH path
(collider-shapes.md §4.5): a heightfield is a function, and
treating it as triangles would throw away the O(1) lookup,
pay BVH traversal per micro-step, and make visual/collision
agreement depend on tessellation rather than on the grid.
Arbitrary (non-heightfield) shapes — station interiors,
vehicles — still need the mesh backend later; terrain does not.

**No-tunnelling invariant:** at 1/60 s micro-steps and walk
speeds ≤ 4 m/s the suit moves ≤ 6.7 cm per micro-step, far
below the 2 m cell; grounding projection (§5.1) runs every
micro-step regardless of the swept test. The swept test is the
safety net for thrust impacts, not the walking mechanism.

## 6. Biome and material mapping from scan data

Biome is a **pure function**, evaluated identically by the mesh
builder (per-vertex tint), the handheld scan, and any future
prop placement:

```
biome_at(body, x, y) -> (Biome, tint)
  inputs: ScanProfile(body)      — composition_class, atmosphere, surface_temp_k, albedo
          h(x,y), slope(x,y)     — from the baked grid
          moisture(x,y)          — independent fBm field (own sub-seed, §7)
          host_flux(body)        — from the scan host table (scanning.md §4.3)
```

Design rules:

- **Scan data gates, terrain fields select.** Whittaker-style
  climate space [7] — temperature × precipitation — is the
  shape of the table, but pocket planets are not Earth: relief
  of 120–360 m changes temperature by only ~1–2 K at any lapse
  rate, so temperature is taken from the *body's* scan profile
  (modulated by host flux and albedo), and precipitation is
  replaced by the moisture field. Elevation and slope drive
  rock/sediment exposure; moisture + temperature drive
  vegetation/ice. No atmosphere in the scan profile ⇒ no
  vegetation biome at any moisture value.
- **Classification order is fixed and total** (first match
  wins), so every `(x, y)` has exactly one biome:

  | # | Condition | Biome |
  |---|---|---|
  | 1 | slope > 0.55 (~30°) | Rock / scree (composition tint) |
  | 2 | slope > 0.35 and `h` above 0.7 × amplitude | Exposed rock |
  | 3 | `h` < 0.12 × amplitude and moisture > 0.6 and atmosphere present | Wetland / shore |
  | 4 | moisture > 0.65 and temperature in vegetation band | Vegetation (temperate / arid by temp) |
  | 5 | temperature < freezing band and moisture > 0.4 | Ice / snow |
  | 6 | else | Regolith / sand (composition tint) |

  Thresholds live in per-body `TerrainProfile` data, not code;
  the table above is the default for rocky bodies. Gas/ice
  giants have no profile and never reach this function.
- **Material is vertex tint in v0.4.** The mesh builder bakes
  the biome into a per-vertex albedo tint (slope darkening
  included), rendered with `StandardMaterial` vertex colours.
  A texture atlas / per-biome textures and normal maps are
  v0.4.1; they must use the same `biome_at` classification, so
  upgrading visuals cannot change which biome a scan reports.
- **Scan agreement is the acceptance property.** Orbital
  Survey/Detailed (scanning.md §2) reports the body's
  composition class and atmosphere presence; the handheld
  Detailed scan at `(x, y)` reports `biome_at` ground truth
  (measured, not estimated — scanning.md §3.3 distinction).
  Ground *features* (deposits, anomalies) use the spatial-hash
  rule of scanning.md §6.3 keyed by `(body_id, 32 m cell)` —
  terrain placement never uses spawn order or RNG state, so a
  feature revealed by scan is always present, and its biome
  matches the tint under it.

## 7. Seeding and determinism

Terrain generation follows determinism.md and scanning.md §6.1:

- **Sub-seed derivation (integer only):**
  `terrain_seed = splitmix64(system_seed ^ mix(body_id)
  ^ TERRAIN_SPEC_VERSION)`. Moisture and erosion draw from
  *separate* sub-seeds derived from `terrain_seed` by counter
  (`terrain_seed + 1`, `+ 2` — fixed, documented), never from
  a shared sequential RNG whose state depends on call order.
  Named bodies (Veyra, Ondine, …) get authored `TerrainProfile`
  rows in content data; unnamed moons get generated profiles
  from the same substream. Authoring beats generation.
- **Noise is integer-only.** Lattice hashes are integer mixes;
  interpolation is polynomial; no `ln`/`exp`/`sin`/`pow` in
  the generation path (contrast system-generation.md's
  `range_log` caveat — terrain does not inherit it).
- **Erosion is sequential** (§2.3), fixed droplet order,
  arithmetic in the grid's `f32` with a fixed operation order.
  Same binary + target ⇒ bit-identical grid (the determinism.md
  §0 same-binary contract). Cross-platform equality is
  tolerance-only, as with the physics kernel — but terrain is
  *regenerated*, not integrated, so a tolerance difference is
  a visual difference, never a desync.
- **Saves store almost nothing.** A snapshot records
  `(body_id, terrain_spec_version, patch_anchor)` only —
  frames, chunk meshes, LOD tiers, and the grid itself are
  derived presentation/content state (ADR-0011 §1.5, §3.6).
  On load, the patch regenerates from the seed and the
  checksum (§2.4) must match the value recorded at generation
  time; a mismatch is a content-version error, reported loudly.
- **No `HashMap`/`HashSet`** in generation, lookup, or mesh
  building. Chunk cache keys are ordered tuples in a `Vec`-
  backed LRU; body lookup is by `BodyId` in `BTreeMap` /
  `Vec` order, as elsewhere.

## 8. Mesh budget on the AMD Radeon 740M

Hardware and budget frame (ADR-0008 §2, atmosphere.md §7):
Radeon 740M (RDNA 3, 4 compute units / 256 shaders, shared
DDR5), 1080p native Vulkan, Medium p95 ≤ 16.6 ms total, render
GPU ≤ 11.0 ms, GPU memory ≤ ~150 MB, 254 bodies. All numbers
below are **estimates to be measured**, not claims (§9).

| Item | Estimate | Basis |
|---|---|---|
| Visible terrain triangles (ground level) | ~150–220 k | §3.1: 3×3 L0 (73 k) + 16 L1 (33 k) + ~200 L2 (102 k) + skirts (~5 k) |
| Visible terrain draw calls | ~100–150 | one per visible chunk; LOD.md body budget (≤110) does not apply — terrain replaces the sphere, it does not add to it |
| Terrain GPU time | < 2–3 ms | simple `StandardMaterial`, vertex colours, no shadow casting, ~200 k tris + full-screen fragment fill; 740M is not vertex-bound at this count (lod.md §5) |
| Height grid memory | 16.8 MB | 4097² × f32, CPU-side; mesh cache ≤ 64 × ~1.4 KB avg ≈ 10 MB |
| LOD rebuild CPU | ≤ 8 chunks/frame, ~0.2 ms each | §3.3 queue; worst case 1.6 ms, inside render-CPU budget (≤ 1.5 ms Medium is tight — measure; see §9 gate) |
| Patch generation | ≤ 1 s, once | §2.3; behind loading state, off the flight path |

Cost controls, in order, if Medium breaks 16.6 ms in a surface
scene: (1) raise the L0 band from 128 m to 96 m and L1 from
256 m to 192 m (halves the L0 triangle count); (2) cap L0 at
4 m step on Low and WebGL2 (L1 becomes the finest); (3) drop
the render radius to 768 m at ground level. Terrain must
degrade by *detail*, never by dropping chunks (a hole is a
collision/visual bug; a coarser chunk is not). WebGL2 (720p,
≤ 33 ms) uses the same chunk system with the Low caps — no
custom shader, no compute, no storage textures, so the
WebGL2 risk is only `StandardMaterial` vertex-colour support,
which is core.

Shadow policy restated: terrain chunks are `NotShadowCaster`
in v0.4, so the shadow pass cost is unchanged from v0.3.
Receiving the dominant star's light is on. Self-shadowing /
baked AO is v0.4.1 (a slope-and-moisture darkening term in the
vertex tint is the v0.4 stand-in).

## 9. Sequencing (v0.4+) and acceptance

**Space first, surfaces later** is the governing rule
(ADR-0011 §4, atmosphere.md §8): v0.2/v0.3 ship space, EVA
free-fly, sphere walking, and the frame stack. Terrain is
v0.4, in this order — each step leaves the demo flyable:

1. **Headless generation.** `TerrainProfile` content + value
   noise/fBm + grid bake (no Bevy, no GPU). Pure-function
   tests first.
2. **Physics backend.** `SurfaceProbe::Heightfield` (lookup,
   normal, swept test) + suit walking on a heightfield in
   `stellar-physics` headless tests. No rendering yet.
3. **Chunked rendering.** LOD + skirts + Surface-frame
   transforms, one patch on Veyra. Screenshot scenes: stand,
   walk a horizon, slope slide, patch-edge taper.
4. **Biomes from scan data.** `biome_at` + vertex tint +
   handheld-scan agreement test (§6).
5. **Budget gate.** New `--bench` Scene D (surface walk,
   1080p Medium) against the ADR-0008 protocol; if p95 > 16.6 ms
   apply §8 cost controls in order.

**Deferred beyond v0.4:** tile streaming / multiple patches per
body; global spherical terrain; thermal erosion, water
simulation, vegetation and prop meshes; terrain shadow casting
and baked AO; ship/vehicle terrain collision; dynamic terrain
(mining craters). Each has a trigger in ADR-0011 §4.2; none is
allowed to leak into the v0.4 probe or generation code as a
special case.

### Acceptance tests

Headless (pure functions, no GPU):

1. `fbm_is_deterministic_and_bounded`: same seed twice ⇒
   bit-identical grid; output in `[0, amplitude]`; different
   sub-seeds differ; no transcendentals in the path (code
   review + `grep` gate).
2. `erosion_is_deterministic_and_carves`: two bakes from the
   same seed are bit-identical; eroded grid has lower mean
   slope variance in channels than pre-bake and `max_slope`
   recorded matches recomputation.
3. `heightfield_lookup_matches_grid`: bilinear lookup at
   cell centres/edges/centres returns exact node values;
   outside-patch queries delegate to the sphere.
4. `heightfield_normal_is_gradient`: normal ⊥ central-difference
   gradient to < 1e-6; normal is unit; pole/edge clamps finite.
5. `swept_test_no_tunnel`: suit dropped at 10 m/s onto a
   steep slope lands on the analytic surface, never below;
   chord sampling with `max_slope` subdivision catches a
   dip between samples.
6. `walk_on_heightfield_follows_surface`: 100 s walk keeps
   signed distance within `ground_snap_m`; slope > 50° slides
   instead of climbing; walk result bitwise identical under
   forced `System`/`Body`/`Surface` frames.
7. `biome_matches_scan`: `biome_at` at sampled points agrees
   with the scan-derived expectation (no atmosphere ⇒ never
   vegetation); mesh vertex tint for a chunk equals
   `biome_at` at the same coordinates.
8. `lod_hysteresis_no_oscillation`: camera oscillating across
   a band boundary ±5% for 100 frames ⇒ no LOD change; crossing
   the hysteresis edge switches once. Skirt present on every
   L1–L4 chunk, absent on L0.
9. `terrain_does_not_change_physics`: 100 macro steps bitwise
   identical with terrain loaded vs unloaded (probe is
   read-only; generation does not touch `PhysicsWorld`).

Visual / measured (740M, ADR-0008 §1.3 protocol):

10. Screenshots: Veyra patch at eye level (relief + biome tint,
    no visible chunk cracks at LOD boundaries), slope slide,
    patch-edge taper into the sphere, exit to `Body` frame
    (patch hidden, sphere continuous).
11. `--bench` Scene D, Medium 1080p: p95 ≤ 16.6 ms, render CPU
    ≤ 1.5 ms; WebGL2 720p smoke renders the surface scene with
    no shader errors (terrain actually drawn, not a silent
    no-op — the atmosphere.md §7 failure mode).
12. First-descent generation time measured and recorded
    (≤ 1 s target); save/load regenerates the patch with a
    matching checksum.

## References

1. Ulrich, T. (2002). *Rendering Massive Terrains using Chunked
   Level of Detail Control.* Proceedings of the 29th annual
   conference on Computer graphics and interactive techniques
   (SIGGRAPH '02). Chunked quads, per-chunk LOD, vertical
   skirts for LOD-boundary cracks.
   https://doi.org/10.1145/566570.566575
2. Ulrich, T. *Chunked LOD* (project page: geomorphs, crack
   handling, preprocessing). https://tulrich.com/geekstuff/chunklod.html
3. Patel, A. *Making maps with noise functions* (Red Blob Games):
   value noise, fBm octave summation, amplitude normalisation
   by Σa_i. https://www.redblobgames.com/maps/terrain-from-noise/
4. Lague, S. *Hydraulic Erosion* (droplet/particle erosion on a
   heightmap: inertia, sediment capacity, erosion radius;
   reference implementation). https://github.com/SebLague/Hydraulic-Erosion
5. Benes, B. et al. (2002). *Visual Simulation of Hydraulic
   Erosion.* Purdue CGV Lab.
   https://www.cs.purdue.edu/cgvlab/www/resources/papers/Benes-2002-Visual_simulation_of_hydraulic_erosion.pdf
6. Jákó, B. & Tóth, B. (2011). *Fast Hydraulic and Thermal
   Erosion on GPU.* Eurographics 2011 (short papers).
   https://doi.org/10.2312/eg2011/short/057-060
7. Whittaker, R. H. (1975). *Communities and Ecosystems.*
   Biome classification by mean annual temperature ×
   precipitation (Whittaker biome diagram).
   https://academic.marietta.edu/departments/biology/biomes/biome_main.htm
8. Perlin, K. (1985). *An Image Synthesizer.* SIGGRAPH '85
   (improved fade / smootherstep interpolation).
   https://doi.org/10.1145/35724.35730
9. Project contracts: `docs/adr/0011-eva-nested-frames.md`
   (§1 frame stack, §2.5 walking, §3 `SurfaceProbe`,
   §4.2 mesh/heightfield deferral to v0.4);
   `docs/research/eva.md` (§2, §5, §6.2);
   `docs/research/atmosphere.md` (§7 740M budgets, §8
   deferrals); `docs/research/scanning.md` (§4 `ScanProfile`,
   §6 determinism, §6.3 feature hash);
   `docs/research/lod.md` (§2 hysteresis, §5 budgets);
   `docs/research/collider-shapes.md` (§4.5 mesh BVH — rejected
   for heightfields); `docs/research/determinism.md` (§0
   same-binary contract, §6 integer-only generation);
   `docs/adr/0002-units-and-frames.md`, `docs/adr/0008-perf-budget-and-lod.md`,
   `docs/demo-system.md`.
