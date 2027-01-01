# ADR-0015: Terrain as tangent-plane heightfield patches with baked-grid collision

- **Status:** Proposed (decision-grade; no code changes in this ADR)
- **Date:** 2027-01-06
- **Depends on:** ADR-0001 (crate split), ADR-0002 (units, f64 barycentric state, presentation-only frames), ADR-0007 (versioned snapshots), ADR-0008 (perf budget, presentation-only LOD), ADR-0011 (EVA nested frames, `SurfaceProbe` seam, `FrameId::Surface`, suit micro-solver)
- **Inputs read:** `docs/research/terrain.md`, `docs/adr/0011-eva-nested-frames.md`, `docs/research/scanning.md`, `docs/research/lod.md`, `docs/research/collider-shapes.md`, `docs/research/determinism.md`, `docs/adr/0008-perf-budget-and-lod.md`. `docs/research/biomes.md` did **not** exist on disk when this ADR was written; biome mapping below is taken from `terrain.md` §6 and `scanning.md` and must be reconciled if that brief lands.

## Context

ADR-0011 ships a sphere-only `SurfaceProbe` on `FrameId::Surface` and a grounded suit controller whose slope/traction behaviour already works on any per-point normal. `requirements.md` asks for walkable terrain on rocky bodies. Two easy designs are both wrong:

1. **A global spherical mesh per planet** (or a subdivided icosphere with displacement). It couples detail to the body's sphere tessellation, makes "one height function" impossible at patch edges, and pulls in a streaming/quadtree project before a single walkable hill exists.
2. **Rendering the terrain mesh and colliding against it.** Then collision depends on the camera's LOD choice, on skirt triangles, and on tessellation: the classic terrain bug where the mesh you see and the ground you stand on are two different surfaces.

Terrain must also respect the frozen contracts: physics never reads a frame (`FrameId`/`FramePose`/chunk transforms are presentation only), `Body.radius` plus one `surface_radius` lookup is the single radius source of truth, and LOD never feeds collision.

## Decision

### D1 — One tangent-plane heightfield patch per landing body, not a spherical mesh

Terrain is a square patch in the tangent plane at an authored `SurfaceAnchor` (the same anchor type ADR-0011 §1.1 already defines for `FrameId::Surface`): default **4096 m across**, `h(x, y) ≥ 0` metres above the body's datum sphere `R_body`, mapped gnomonic-style onto the body (`dir = normalize(anchor_normal + (x·east + y·north) / R_body)`). Gnomonic distortion over 4096 m on the smallest pocket body (`R ≈ 2.4e5 m`) is < 0.01 %, and the mapping is invertible, so `h` remains a true 2D height function while the patch follows curvature.

- **`h ≥ 0` always.** Relief sits above the sphere datum: valleys are `h ≈ 0`, never below. The existing exterior icosphere stays the planet and is visible underneath; the patch boundary tapers to `h = 0` over its last 256 m (cosine blend) so there is no cliff or seam. Craters are relative depressions in `h`.
- **Amplitude is pocket-scaled** (`0.0005–0.0015 × R_body`, ~120–360 m for rocky bodies), not Earth metres; base fBm wavelength is fixed (256 m, octaves down to ~8 m) and profile data per body.
- **One patch per landing body** (authored landing zone). Outside the patch extent, or on bodies with no `TerrainProfile`, `SurfaceProbe` delegates to the sphere (`h = 0`). Gas/ice giants get no terrain. Tile streaming, multiple patches, and global spherical terrain are out of scope (deferred with triggers in §Sequencing).
- **Baked height grid is the only terrain authority.** Generation is two bake-only passes into a regular **2 m spacing grid** (`2048×2048` samples, `f32`, ~16.8 MB): integer-hash value-noise fBm, then a fixed-order sequential droplet hydraulic-erosion bake. Mesh building, the collision probe, and biome queries read only that grid (bilinear sampling). Pre-erosion fBm is never a collision fallback. The patch header records `max_slope` and a checksum; nothing but `(seed-derived patch seed, terrain_spec_version, anchor)` is serialised.
- **Generation is load-time, off the flight path:** the patch loads and bakes once when the focus descends below `H_enter` (ADR-0011 §1.3), unloads above `H_exit = 1.2 × H_enter`, and is cached for the session. No runtime erosion, no per-frame noise, no parallel bake (fixed operation order for determinism).

**Rejected:** global spherical terrain mesh (tessellation-bound, no patch-local height function, streaming project too early); triangle-mesh BVH as terrain collider (throws away O(1) height lookup, pays BVH per micro-step, couples collision to tessellation); procedural fBm sampled live at collision time (desyncs visual and collision as soon as erosion exists).

### D2 — Collision is the baked grid via analytic lookup, never the rendered mesh

Terrain adds a third `SurfaceCollider` backend to the ADR-0011 §3 seam: `Heightfield { grid: Arc<HeightGrid> }`. The suit controller is unchanged; only the probe backend changes.

- **`closest_surface`:** convert barycentric point → body-fixed → patch `(x, y)` in f64; bilinear-interpolate the four grid nodes for `h(x, y)`; signed distance `|p − centre| − (R_body + h)`; normal from **central differences** of the grid (not the bilinear derivative, which steps at every 2 m cell boundary and would jitter the walking suit); `surface_velocity = v_body + ω × r` as on the sphere. Central differences are a deterministic function of the grid alone.
- **Swept test (`sweep_actor`):** conservative chord sampling at `ds ≤ 1 m` (≤ half a cell) with the analytic height lookup, then f64 bisection on the first penetrating bracket, with subdivision whenever clearance is below `max_slope · ds / 2`. Suit radius enters by the usual normal expansion. Walking never relies on the sweep (≤ 6.7 cm per 1/60 s micro-step); grounding projection runs every micro-step.
- **One radius source of truth:** `surface_radius(body, direction) = R_body + h(direction)` replaces the sphere-era constant in both the probe and `frame_pose(Surface)`, so the surface frame origin and the collider cannot disagree.
- **No dual height source:** mesh vertices, biome tint, scans, and the probe all read the baked grid. "Visual shows a ridge the probe does not" is a bug by definition.

### D3 — Chunked LOD rendering: 128 m chunks, 2/4/8/16/32 m steps, skirts

The patch is partitioned into **128 m chunks** (32×32 for the default patch). Each chunk is a quad grid sampled from the height grid at one of five LOD steps: **2, 4, 8, 16, 32 m**, selected by **f64 distance from camera to chunk centre in patch-plane metres** (terrain needs "how far is this ground from a 1.7 m eye"; the body-LOD angular rule of ADR-0008 §3.2 must not be merged with it).

| LOD | Step | Tris/chunk | Default distance band |
|---|---|---|---|
| L0 | 2 m | 8 192 | < 128 m |
| L1 | 4 m | 2 048 | < 256 m |
| L2 | 8 m | 512 | < 512 m |
| L3 | 16 m | 128 | < 1024 m |
| L4 | 32 m | 32 | beyond |

- **Hysteresis, never per-frame flip-flop:** upgrade only inside `0.85 × band`, downgrade only outside `1.15 × band`; inside a band keep the current LOD. LOD state is presentation state, recomputed in f64 each frame, never serialised.
- **Altitude cap and render radius:** above 500 m altitude cap detail at L2; above `H_enter` the `Surface` frame exits and the patch hides behind the icosphere. Render radius `min(2048 m, max(1024 m, 2·altitude + 512 m))` — ground level shows ~200 chunks (~100 in frustum), not the whole patch.
- **Skirts for LOD cracks:** every L1–L4 chunk emits a vertical skirt along all four boundary edges, depth `max(8 m, 2 × step)`, double-sided, same vertex colour as its edge, never LOD-swapped independently. The patch boundary also skirts down to `h = 0`. L0 needs no skirts (no finer neighbour). Geomorphing, shader blending, and tessellation are rejected: they need a custom shader path and still need skirts at the edge, for a problem hysteresis + skirts already solve at eye level.
- **Mesh building/caching:** CPU-built from the height grid only (positions, central-difference normals, metre UVs, biome vertex tint); cached by `(chunk_id, lod)` in a bounded LRU (64); at most 8 chunks rebuilt per frame, nearest-first; a queued chunk keeps its old LOD until rebuilt (never missing, never half-built). Terrain chunks use `StandardMaterial` with vertex colours and `NotShadowCaster` in v0.3; no custom shader, so WebGL2 uses the same path with Low caps (L0 capped at 4 m, smaller render radius). Cost controls degrade detail, never drop chunks.

**The LOD trap (named so it is not re-learned):** a rendered chunk mesh is a *camera-dependent, coarsely sampled, skirt-augmented* approximation of the baked grid. Any code that collides against chunk vertices, feeds chunk `Transform`s to the probe, or derives physics from LOD tier makes the ground move when the camera moves and makes skirts solid. The grid is the authority; LOD is presentation. The acceptance gates are: `lod_hysteresis_no_oscillation` and `terrain_does_not_change_physics` (100 macro steps bitwise identical with terrain loaded vs unloaded and with LOD forced to any tier), plus the ADR-0011 `frame_switch_does_not_change_physics` suite run on a heightfield.

### D4 — Biome material mapping: pure function of scan data + grid fields

`biome_at(body, x, y)` is a total, first-match-wins function of `ScanProfile(body)` (composition class, atmosphere, temperature, albedo, host flux) gating what *can* exist, and terrain fields selecting the biome: slope (`|∇h|`), relative elevation `h / amplitude`, and an independent moisture fBm field with its own sub-seed. No atmosphere in the scan profile ⇒ no vegetation at any moisture. Default rocky table: steep slope → rock/scree; high+steep → exposed rock; low+wet+atmosphere → wetland/shore; wet+temperature band → vegetation; cold+moist → ice/snow; else regolith/sand. Thresholds live in per-body `TerrainProfile` data, not code.

- **Same function everywhere:** the chunk mesh builder writes the result as per-vertex albedo tint (with slope darkening), and the handheld scan at `(x, y)` reports the same `biome_at` as measured ground truth. Upgrading visuals to textures/normal maps later must keep the same classification so visual and scan never disagree.
- **Deterministic seeding:** patch seed is derived by integer mix from `(system_seed, body_id, terrain_spec_version)`; moisture and erosion use separate counter-derived sub-seeds, never a shared order-dependent RNG. Noise is integer-only (no transcendentals in generation); no `HashMap` in generation, lookup, or mesh building.

### D5 — Surface frame integration: reuse `FrameId::Surface`, no new frame kind

Terrain adds no frame kind. The patch anchor *is* the `SurfaceAnchor` of `FrameId::Surface { body, anchor }` (ADR-0011 §1.1).

- `frame_pose(Surface)` composes the body pose with `R_body + h(x, y)` at the anchor (via the shared `surface_radius` lookup), so the frame origin sits on the terrain surface, not the datum sphere.
- Chunks are stored in patch `(east, north, up)` metres, which equal the surface frame axes; when the active frame is `Surface`, only the frame *origin* moves on anchor rebase (ADR-0011 §1.3). Each frame, chunk translation is recomputed in f64 as `chunk_origin_in_patch − frame_origin_in_patch`; no mesh rebuild on rebase, no swimming. In `Body`/`System`, chunks are hidden and the icosphere represents the body.
- Walking stays barycentric f64 (ADR-0011 §2.3, §2.5): camera up is the smoothed probe normal; projection targets `R_body + h(x, y)`; slope limit `n · up < cos(max_walk_slope_cos)` slides on terrain exactly as specified. The probe converts through `BodyAttitude` when the body spins, never assuming identity.
- The ship keeps its 1 s macro sphere approximation; only the suit (`Kind::Agent`) queries the heightfield. Vehicles are out of scope.

### D6 — Sequencing: v0.3 ships one patch on Veyra; ocean/ice deferred

This ADR refines ADR-0011 §4.2's "terrain is v0.4" entry to a narrower vertical slice: **one authored 4096 m patch on Veyra in v0.3**, after sphere walking and the `SurfaceProbe` seam are green. Each step leaves the demo flyable:

1. **Headless generation:** `TerrainProfile` content + value-noise/fBm + droplet-erosion bake into the grid, checksum/`max_slope` in the header, pure-function determinism tests (no Bevy, no GPU).
2. **Physics backend:** `SurfaceCollider::Heightfield` on `SurfaceProbe` (analytic lookup, central-difference normal, conservative swept test) + suit walking/slope/sweep headless tests.
3. **Chunked rendering:** LOD + hysteresis + skirts + `Surface`-frame chunk transforms, one patch on Veyra; screenshot scenes (stand, walk horizon, slope slide, patch-edge taper into sphere, exit to `Body`).
4. **Biomes + scan agreement:** `biome_at` vertex tint + handheld scan agreement test.
5. **Budget gate:** surface-walk bench scene against ADR-0008; if Medium p95 exceeds 16.6 ms, apply cost controls in order (tighten L0/L1 bands, cap L0 step on Low/WebGL2, shrink ground render radius).

**Explicitly deferred (no special cases allowed into v0.3 probe/generation code):** ocean/water surfaces, sea level, and shoreline flooding (shore is only a `biome_at` material, dry, in v0.3); ice-sheet dynamics/glaciers and subsurface oceans; multiple patches per body, tiled streaming, global spherical terrain; thermal erosion, vegetation/prop meshes, shadows/AO on terrain; ship/vehicle terrain collision; dynamic terrain (mining craters); non-Veyra bodies with authored profiles (generated profiles land in v0.4). Each needs an explicit follow-up ADR or amendment with a trigger.

## Consequences

**Positive**

- One height function and one baked grid: visual, collision, and scans agree by construction; determinism is a property of grid generation, not of mesh tessellation.
- The suit controller and frame stack from ADR-0011 are reused unchanged; terrain is a probe backend plus content, not a physics rewrite.
- Rendering cost is tunable by detail (LOD steps, bands, radius) without ever dropping chunks or touching collision.

**Negative / costs**

- One patch per body bounds explorable terrain to 4096 m around the anchor; walking off the patch transitions to smooth sphere (intentional taper, not a bug).
- The bake is a load-time cost (~seconds target, behind a loading state) and the grid costs ~17 MB CPU memory per loaded patch.
- LOD/skirt cache, hysteresis, and the "physics reads grid only" invariant need tests to stay true as renderer changes accumulate.
- Biome visuals are vertex tint only until a later texture pass; `biomes.md` was absent, so the classification table may need reconciliation.

## Alternatives considered and rejected

| Option | Why rejected |
|---|---|
| Global spherical terrain mesh / displaced icosphere | Couples relief to body tessellation, needs streaming/tiling before any walkable patch exists, no clean patch-local height function. |
| Triangle-mesh BVH terrain collision | Collision would depend on tessellation and LOD; loses O(1)-per-micro-step lookup; the heightfield is a function, not geometry. |
| Live procedural fBm or erosion at query time | Non-deterministic cost per micro-step and no way to match post-erosion visuals; bake once, read forever. |
| Geomorphing / tessellation shaders for LOD | Custom shader path, WebGL2 risk, still needs skirts at patch edges; hysteresis + skirts already solve eye-level popping. |
| New `FrameId` variant for terrain | Redundant: the patch anchor already is `SurfaceAnchor`; ADR-0011's frame stack is sufficient. |
| Ocean/sea-level surface in the first slice | Requires a second collider (water plane) and shoreline logic before one dry patch works; deferred. |

## Compatibility notes

- **ADR-0011:** `SurfaceProbe` trait and sphere backend unchanged; `SurfaceCollider` gains the `Heightfield` variant. `FrameId::Surface`, `SurfaceAnchor`, `frame_pose` semantics unchanged except `surface_radius` gains the `h` term (exact on terrain bodies, `h = 0` elsewhere). ADR-0011 §4.2's v0.4 terrain deferral is narrowed by D6.
- **ADR-0002 / ADR-0008:** no physics or `FrameOrigin` changes; chunk transforms and LOD stay presentation-only and never enter `PhysicsWorld`. `lod_does_not_change_physics` extends to terrain.
- **ADR-0007:** snapshots store only `(body_id, terrain_spec_version, patch_anchor)`; grids, chunk meshes, and LOD state are derived and regenerate on load, with checksum mismatch reported as a content-version error.
- **Crate boundary:** height grid, probe backend, and lookup stay in `stellar-physics` (Bevy-free, f64 query); bake orchestration, chunk LOD/skirts, biome tint, and content profiles live in `stellar-engine`/`stellar-demo`.
