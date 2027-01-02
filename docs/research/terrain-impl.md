# Terrain implementation plan

**Status:** implementation design only; no terrain code is changed by this document.
**Inputs:** `docs/adr/0015-terrain-heightfield.md` (normative),
`crates/stellar-demo/src/terrain.rs`, ADR-0011, ADR-0008, and the current
frame/contact/biome modules.

## 1. Scope and invariants

Ship one authored 4096 m patch on Veyra first. The default grid is
2049 nodes per side at 2 m spacing (2048 cells), stored as `f32` heights.
Heights are nonnegative above the datum sphere and taper to exactly zero
at the patch boundary.

The following rules are acceptance criteria, not implementation suggestions:

- The baked `HeightGrid` is the only height authority. Chunk vertices,
  normals, biome queries, scans, `surface_radius`, and `SurfaceProbe` all
  sample that grid. Pre-erosion fBm is never a runtime fallback.
- Physics remains barycentric `f64`. `FrameId`, `FramePose`, chunk
  transforms, camera transforms, LOD tiers, mesh caches, and skirts are
  presentation only and never enter `PhysicsWorld`.
- Collision never uses rendered triangles, chunk LOD, or skirts. The ship
  retains its 1 s macro sphere approximation; only `Kind::Agent` uses the
  heightfield backend.
- Outside the authored patch, or on a body without a terrain profile,
  delegate to the sphere (`h = 0`). Do not add a second terrain patch,
  tiled streaming, global spherical terrain, water collision, or vehicle
  collision in this slice.
- Generation is sequential and deterministic. Meshes, LOD, and biome
  evaluation do not consume RNG state or iterate a `HashMap`.

## 2. Current-tree reconciliation and prerequisites

The current files are starting points, not a working terrain vertical
slice:

- `crates/stellar-demo/src/terrain.rs` contains pure generation, grid
  lookup, normals, and generation tests, but no chunk renderer or probe
  backend. Its grid has no persisted checksum/header metadata, and its
  normal is nearest-node based rather than the query-point central
  difference described by the terrain brief. Its generation helpers also
  use the default size/step constants; make dimensions profile-driven when
  the grid is generalized.
- The current `Collider` is sphere-only and the current frame module is a
  skeleton. Land the ADR-0011 sphere `SurfaceProbe`, suit micro-solver,
  attitude support, and full `SurfaceAnchor`/`FrameId::Surface` behavior
  first (or verify that another wave has landed them). Terrain must not
  invent a parallel walking controller.
- `crates/stellar-demo/src/biomes.rs` is a useful pure classifier, but its
  provisional `Ocean` result conflicts with ADR-0015's dry v0.3 scope.
  Use a dry shore/wetland material for the first slice; pooled water and
  shoreline flooding remain deferred. Move provisional thresholds into
  per-body content as the ADR requires.
- Use the actual `terrain.rs` grid (2049 nodes/side, 2048 cells) and
  ADR-0015's skirt formula, `max(8 m, 2 * lod_step)`, where the research
  brief's numeric summaries differ.
- Resolve the frame/anchor contract before writing transform code. Keep
  the authored patch anchor fixed for the first slice if chunk transforms
  are to be translation-only. If Surface-anchor rebasing can rotate the
  frame, use a full f64 rigid patch-to-frame transform instead; a
  translation-only update with a rotating frame will swim.

## 3. Module layout and dependency direction

```text
crates/stellar-physics/src/
  heightfield.rs       # HeightGrid, patch basis, bilinear/central-difference queries
  surface_probe.rs     # SurfaceProbe, SurfaceCollider, sphere + heightfield backends

crates/stellar-engine/src/
  terrain/mod.rs       # TerrainProfile, patch spec, patch registry/loading policy
  terrain/generation.rs  # deterministic fBm + erosion bake; moisture sub-seed
  terrain/biome.rs     # pure biome classification and tint functions
  render/terrain.rs    # Bevy chunks, mesh cache, LOD, skirts, frame sync

crates/stellar-demo/src/
  terrain.rs           # Veyra content, anchor/profile, demo lifecycle wiring
  biomes.rs            # scan-facing adapter/re-export of the shared classifier
```

`stellar-physics` remains Bevy-free and must not depend on engine frame
types. Pass a plain physics patch basis (body-fixed normal/east/north)
into the grid/probe; engine converts its `SurfaceAnchor` at the boundary.
`stellar-engine` depends on physics, and `stellar-demo` depends on engine;
the demo must not become a dependency of reusable rendering code.

The data flow is:

```text
content spec + seed -> deterministic bake -> Arc<HeightGrid>
                           |
                           +-> shared surface_radius -> Surface frame pose
                           +-> SurfaceProbe::Heightfield -> suit (f64)
                           +-> chunk mesh + biome tint -> Bevy (presentation)

camera f64 -> LOD selector -> bounded mesh cache -> chunk Transform sync
```

The patch registry is content-owned and keyed by `BodyId` (for example a
`BTreeMap`), passed read-only to the probe and frame resolver. It is not a
new serialized `Body` field. Snapshots store only the terrain spec version,
seed/content identity, body id, and patch anchor; grids, meshes, LOD, and
frame state are regenerated.

## 4. Shared heightfield and surface-radius contract

Extend the existing grid with immutable metadata: patch basis, grid
dimensions, `max_slope`, checksum, and terrain spec version. Validate the
checksum after regeneration and report a mismatch as a content-version
error.

Use one mapping for rendering, queries, and frame placement:

```text
dir(x,y) = normalize(anchor_normal + (x*east + y*north) / R_body)
point    = body.position + (R_body + h(x,y)) * dir(x,y)
```

Invert this mapping in `f64` for probe queries. Explicitly test patch
containment before sampling; the grid's clamped lookup must not turn an
outside point into an interior query. `surface_radius(body, direction)`
returns `R_body + h` for an inside direction and `R_body` otherwise. Both
`frame_pose(Surface)` and the probe call this function.

For mesh vertices, apply the same curved/gnomonic mapping and then convert
to the fixed patch-local presentation coordinates. Do not independently
render a flat `(x,y,h)` sheet while collision uses the curved mapping.
Normals use central differences of grid heights at the query point (with
clamped edge samples), not the discontinuous bilinear-cell derivative.
Rotate body-fixed normals and patch axes through `BodyAttitude`; never
assume identity for a spinning body.

## 5. Chunk meshes, LOD, and skirts

### 5.1 Mesh builder

Partition the patch into 32 x 32 chunks of 128 m. A chunk/LOD mesh is built
entirely from the grid:

| LOD | Grid step | Quads/chunk | Triangles/chunk |
|-----|-----------|-------------|-----------------|
| L0  | 2 m       | 64 x 64     | 8192            |
| L1  | 4 m       | 32 x 32     | 2048            |
| L2  | 8 m       | 16 x 16     | 512             |
| L3  | 16 m      | 8 x 8       | 128             |
| L4  | 32 m      | 4 x 4       | 32              |

Sample positions, central-difference normals, metre UVs, and biome colors
at the same `(x,y)`. Build positions in patch-local coordinates using the
shared curved mapping, casting to `f32` only after the local `f64`
calculation. Use `StandardMaterial` with vertex colors and
`NotShadowCaster`; no custom shader or terrain shadow pass is needed for
this slice.

Cache completed meshes by `(chunk_id, lod)` in a bounded 64-entry LRU using
ordered keys/a vector-backed structure. Rebuild at most eight chunks per
frame, nearest-first. A queued LOD change keeps the old complete mesh until
its replacement is ready. Initial visible meshes are built behind the patch
loading state, not exposed as missing or partially built entities.

### 5.2 LOD selection

Select LOD from `f64` camera-to-chunk-centre distance in patch coordinates,
not from body angular size and not from a render `Transform`.

| LOD | Nominal distance band |
|-----|-----------------------|
| L0  | < 128 m               |
| L1  | < 256 m               |
| L2  | < 512 m               |
| L3  | < 1024 m              |
| L4  | beyond                |

Upgrade only inside `0.85 * band`; downgrade only outside `1.15 * band`;
keep the current LOD inside the hysteresis band. Above 500 m altitude cap
detail at L2. Use render radius
`min(2048, max(1024, 2*altitude + 512))` metres. Above `H_enter`, hide the
patch and let the exterior icosphere represent the body. Low/WebGL2 caps
L0 at a 4 m step and uses the smaller render radius. Preserve crack
protection by basing skirt policy on the actual sampling tier, not the L0
label. Cost controls reduce detail or radius; they never create holes
inside the active render region.

### 5.3 Skirts and transforms

Every L1-L4 chunk emits vertical skirts on all four boundary edges, with
depth `max(8 m, 2 * step)` (8, 16, 32, and 64 m respectively). Duplicate
the edge vertices, move only their patch-up coordinate downward, use
double-sided rendering and the edge vertex color, and include the skirts in
the same atomic `(chunk_id, lod)` mesh/cache entry. L0 has no skirts. The
patch boundary also has a datum skirt where applicable; the cosine taper
must make the visible patch meet the sphere without a cliff.

Load and bake the patch once when focus descends below `H_enter`, behind a
loading state; cache the immutable grid and never bake per chunk or in
parallel. Above `H_exit = 1.2 * H_enter`, despawn chunks and release the
render cache without touching physics state.

Chunk entities are visible only in the terrain `Surface` frame. Recompute
their transforms from `f64` patch/frame poses after every origin or anchor
change; never rebuild a mesh for a presentation rebase. When the frame is
`Body`/`System`, despawn or hide chunks without touching physics state.

## 6. Biome vertex tints

Implement one pure `biome_at`/tint pipeline used by both mesh building and
handheld scans. Its inputs are the body `ScanProfile`, normalized elevation
`h / amplitude`, grid slope, and an independent moisture fBm field derived
from a counter-derived sub-seed. Scan data gates what can exist; terrain
fields select among rock/scree, exposed rock, dry wetland/shore, vegetation,
ice/snow, and regolith/sand. No atmosphere means no vegetation at any
moisture.

Keep the first-match order and thresholds in per-body `TerrainProfile`
content, not scattered constants. The mesh builder writes the resulting
albedo tint as vertex color and applies the specified deterministic slope
darkening. The handheld scan calls the same classifier at the same
coordinates; it must not implement a second visual-only rule. Biomes never
affect traction, grounding, generation, or physics.

## 7. SurfaceProbe collision and walking

Add the ADR-0011 probe API rather than changing the n-body contact solver:

```text
SurfaceProbe::closest_surface(...) -> SurfaceHit
SurfaceProbe::sweep_actor(...)     -> contact/TOI result
SurfaceCollider::Sphere
SurfaceCollider::Heightfield { grid: Arc<HeightGrid> }
```

The sphere backend preserves the existing analytic sphere behavior.
`Heightfield::closest_surface` converts barycentric point to body-fixed and
then patch coordinates in `f64`, bilinearly samples `h`, returns the surface
point/normal/signed distance, and computes surface velocity as
`v_body + omega x r`. The shared `surface_radius` result must agree with
this query.

For `sweep_actor`, sample the relative motion chord conservatively at
`ds <= 1 m`, evaluate analytic grid clearance with the actor-radius
expansion, and subdivide when clearance is below
`max_slope * ds / 2`. Bisect the first penetrating bracket in `f64` (ten
iterations is the starting contract). Grounding projection runs every suit
micro-step; the sweep is the anti-tunnelling safety net, not the walking
mechanism.

The existing grounded controller consumes the probe normal unchanged:
project onto the terrain surface, drive tangent velocity relative to the
surface point, disable traction and slide when the slope exceeds the limit,
and use the smoothed normal only for camera presentation. Do not add
Coriolis/centrifugal terms or integrate in a rotating frame.

## 8. Test plan

### 8.1 Pure and headless physics tests

Retain and extend the existing generation tests, then add:

- `heightfield_lookup_matches_grid`: exact nodes, bilinear cell centres,
  clamped edges, and explicit outside-patch sphere delegation.
- `heightfield_normal_is_gradient`: unit/flat/ramp normals, query-point
  central differences, finite edge clamps, and attitude rotation.
- `surface_radius_matches_probe`: frame origin and probe hit use the same
  `R_body + h` at anchor and arbitrary directions.
- `swept_test_no_tunnel`: high-speed drop onto steep terrain, an
  inter-sample dip requiring subdivision, actor radius, and a spinning body.
- `walk_on_heightfield_follows_surface`: long walk stays within grounding
  tolerance, steep slopes slide, and spin supplies the correct floor
  velocity.
- `frame_switch_does_not_change_physics` on a heightfield, including the
  ADR-0011 frame suite.
- `terrain_does_not_change_physics`: hold the collision backend fixed while
  loading/unloading **render** chunks and forcing every LOD; 100 macro steps
  are bitwise identical. A sphere-versus-heightfield collision comparison
  is not expected to be identical, because collision intentionally differs.
- Save/load regeneration: matching checksum, and a deliberate mismatch is a
  content-version error; no grid/LOD/mesh snapshot state is required.

### 8.2 Mesh, LOD, biome, and frame tests

- Assert vertex/triangle counts for every LOD and that shared-edge samples
  come from the same grid values.
- `lod_hysteresis_no_oscillation`: oscillate across each nominal boundary
  for 100 frames without a switch; cross the hysteresis edge and assert one
  switch. Cover altitude cap and render-radius limits.
- Assert skirts are present on every L1-L4 chunk, absent on L0, vertical,
  correctly coloured, and swapped atomically with their parent mesh. Check
  cache capacity and nearest-first rebuild limits.
- `biome_matches_scan`: compare mesh-vertex classification/tint with the
  shared classifier at identical `(x,y)` samples; cover no-atmosphere,
  moisture determinism, and dry-shore behavior.
- Test large barycentric positions and anchor/origin rebases for f64
  round-trip error, no mesh rebuild, and no camera swimming. Test the
  gnomonic mesh/probe surface-point agreement and patch-edge taper.

### 8.3 Visual and measured gates

Capture stand, walk-horizon, slope-slide, LOD-boundary, patch-edge-taper,
and `Surface` to `Body` exit scenes. Check for cracks, missing chunks,
skirts becoming solid, and sphere/patch discontinuity. Run the WebGL2
surface smoke test and verify that terrain is actually drawn.

Add the surface-walk bench scene and follow ADR-0008's release protocol
(vsync off, warm-up, 10 s window). Gate Medium 1080p on total p95 <= 16.6 ms,
render CPU <= 1.5 ms, and the existing GPU budget; record first-descent
bake time against the roughly 1 s target. If Medium fails, apply cost
controls in order: tighten L0/L1 bands (128/256 to 96/192 m), cap L0 at 4 m
on Low/WebGL2, then shrink the ground render radius. Do not claim the
research estimates as measurements.

## 9. Implementation sequence

1. **Prerequisites and contracts.** Land/verify sphere suit walking,
   `SurfaceProbe`, attitude, and full Surface frames. Decide fixed-patch
   anchor behavior and reconcile the dry-biome scope. Exit with the existing
   sphere tests green.
2. **Headless generation.** Move/generalize the pure bake from
   `stellar-demo/src/terrain.rs` into the engine/physics split, add grid
   metadata and Veyra content, and make all generation tests pass without
   Bevy or a GPU.
3. **Physics backend.** Implement grid sampling, shared `surface_radius`,
   `SurfaceCollider::Heightfield`, closest/swept queries, and suit walking.
   Exit with the headless physics tests above green and no renderer.
4. **Chunk rendering.** Implement and test the pure mesh/LOD/skirt builder
   first, then add the Bevy plugin, bounded cache, loading/unloading, and
   f64 frame sync. Capture the rendering scenes before adding biome detail.
5. **Biomes and scans.** Wire the shared classifier, moisture field, vertex
   tints, and handheld scan agreement tests. Keep a regolith fallback until
   this step is complete.
6. **Save/load and budget gate.** Verify checksum-based regeneration and
   run visual, WebGL2, and ADR-0008 surface benchmarks. Apply the ordered
   cost controls only after measuring.

Each step leaves the demo flyable. Dynamic terrain, multiple patches,
tiled streaming, oceans, thermal erosion, props, terrain shadows/AO, and
ship/vehicle heightfield collision remain explicitly deferred.
