# Terrain chunk streaming

**Status:** research specification only; no engine code is changed by this document.
**Inputs:** `docs/research/terrain-impl.md`, `docs/adr/0015-terrain-heightfield.md`, and
`docs/research/determinism.md`.

## 1. Scope and invariants

This document specifies **render-chunk streaming for the single authored 4096 m
patch** on Veyra: the default 32 x 32 array of 128 m chunks. It does not implement
the ADR-deferred tiled streaming, multiple patches, or global spherical terrain.
A future multi-patch streaming design requires an explicit ADR amendment.

The following rules are acceptance criteria:

- The immutable baked `HeightGrid` is the only height authority. Chunk meshes,
  LODs, skirts, biome tints, scans, and probes all sample that grid; pre-erosion
  fBm is never a runtime fallback.
- Streaming changes only presentation entities and render caches. Chunk
  transforms, LOD state, visibility, and cache state never enter `PhysicsWorld`.
  Loading or unloading a chunk must not change physics state.
- The grid is baked once per patch load, not once per chunk and not per frame.
  The render stream may release its grid reference, but must not drop the grid
  while a physics backend still holds an `Arc<HeightGrid>`.
- A chunk is never exposed as a partial mesh. A queued LOD replacement keeps the
  old complete mesh until its replacement is complete. Initial loads, and loads
  after a teleport, remain behind the terrain loading state until the required
  chunks are ready.
- Outside the authored patch, or on a body without a terrain profile, terrain
  delegates to the sphere. Streaming does not create a second height source.

## 2. Stream state and ownership

Use ordered chunk identifiers, for example `ChunkId { x: u8, y: u8 }`, with
`x,y` in `0..32`. A stream has these states:

```text
Unloaded -> Queued -> Loading -> Ready -> Retiring -> Unloaded
  ^                                      |
  +-------------- reload ----------------+
```

`Queued` and `Loading` chunks have no visible partial geometry. `Ready` chunks
own a complete mesh (including any skirts). `Retiring` chunks are hidden or
despawned and their mesh becomes eligible for cache reuse only after all
references are released.

The stream owns the desired/active sets, rebuild queue, and bounded mesh cache.
Active entities may own strong mesh handles: the 64-entry LRU is a reuse cache,
not the sole owner of visible meshes and not a limit of 64 visible chunks. Count
each unique mesh allocation once when accounting memory, even if an active entity
and the LRU both reference it.

Use ordered vectors or `BTreeMap` for stream state. Never iterate a `HashMap` or
`HashSet` to choose work, evict entries, or generate content.

## 3. Distance-based load and unload policy

All distances are computed in `f64` patch coordinates. Use two related metrics:

- `d_center`: camera-to-chunk-centre distance for LOD selection, as specified in
  `terrain-impl.md`.
- `d_footprint`: distance from the camera's `(x,y)` to the chunk's 128 m square
  footprint, in the patch plane; it is zero when the camera is inside the square.
  This metric is used for streaming so a chunk is not unloaded while its footprint
  still intersects the render region.

The render radius remains:

```text
R = min(2048 m, max(1024 m, 2 * altitude + 512 m))
```

The default streaming margins are 256 m of prefetch and 512 m before retirement:

| Chunk state | Distance rule | Action |
|---|---|---|
| Required | `d_footprint <= R` | Must have a complete mesh before terrain is shown as ready |
| Inactive | `d_footprint <= R + 256 m` | Queue a load/build |
| Active | `d_footprint <= R + 512 m` | Retain, including the hysteresis region |
| Active | `d_footprint > R + 512 m` | Retire/despawn and make its mesh cache-eligible |

The margins are presentation policy, not physics distances. They may be tuned per
quality preset after measurement, but the required-region rule may not be weakened.
Frustum culling may hide a chunk without unloading it; it must never be the reason
for distance-based unload. Recompute the desired set after camera, altitude, origin,
or anchor changes, and order work nearest-first with `(x,y)` as a deterministic tie
breaker.

At or above `H_enter`, hide the patch and stop new mesh work. Above
`H_exit = 1.2 * H_enter`, despawn all chunk entities, cancel queued work, and release
the render cache. Descending below `H_enter` loads/bakes the patch once behind the
loading state. Leaving the `Surface` frame likewise hides or despawns chunks without
touching physics. Re-entry must regenerate or reuse the same deterministic content.

LOD selection retains the existing 128/256/512/1024 m bands and 0.85/1.15 hysteresis.
At most eight chunk mesh rebuilds are started per frame, nearest-first. A distance
change never bypasses the rebuild limit or exposes a half-built mesh.

## 4. Memory budgets

These are **design ceilings to be measured**, not claims about current performance.
Account for vertex positions, normals, UVs, colours, indices, duplicated skirt
vertices, alignment, and GPU upload buffers. The per-mesh calculation is:

```text
mesh_bytes = vertex_stride * vertex_count + index_size * index_count
```

| Resource | Budget and policy |
|---|---|
| Baked height grid | Default 2049 x 2049 `f32` nodes: 16,793,604 bytes (~16.8 MB / 16.0 MiB), plus small immutable metadata. Retain while used by physics or the render stream. |
| Resident mesh allocations | At most 48 MiB on CPU and 48 MiB on GPU, including active chunks, queued replacements, skirts, and cached variants. The 64-entry LRU is an additional entry-count limit, not extra unbounded memory. |
| Generation scratch | At most one additional grid-sized `f32` scratch buffer (~16.8 MB) plus fixed-size droplet state; reuse buffers and bake sequentially. Target peak bake CPU memory <= 40 MiB. |
| Stream metadata and work | At most 1 MiB for chunk IDs/state and a bounded queue; at most eight active rebuild jobs. No per-frame unbounded mesh or job allocations. |
| Overall terrain footprint | Target <= 96 MiB CPU peak including generation scratch and <= 64 MiB GPU including alignment. Record actual high-water marks in benchmarks. |

Before allocating, account for the new unique mesh allocation. If a budget would be
exceeded, evict only unreferenced LRU entries, then apply the approved cost controls
in `terrain-impl.md`: tighten L0/L1 bands, cap L0 at a 4 m step on Low/WebGL2, and
finally shrink the render radius. Never evict an active mesh, drop a required chunk,
or change collision to make room. If the required set cannot be made ready within the
budget, keep the loading state rather than exceeding the ceiling.

## 5. Deterministic generation

- Derive the patch seed from `(system_seed, body_id, terrain_spec_version)` using the
  documented integer mix. Moisture and erosion use separate counter-derived
  sub-seeds; never share an order-dependent RNG stream.
- Bake the profile-driven grid in a fixed order: integer-hash value-noise fBm first,
  then fixed-order sequential droplet erosion in place. No parallel bake, runtime
  erosion, or per-frame noise evaluation.
- Mesh building is a pure function of the immutable grid, `(chunk_id, lod)`, and the
  terrain profile/version. It uses no RNG and emits vertices and indices in a fixed
  order. Shared-edge samples come from the same grid values.
- Record patch basis, dimensions, `max_slope`, checksum, and terrain spec version in
  the grid header. Validate the checksum after regeneration; a mismatch is a
  content-version error, never a reason to fall back to fBm.
- Snapshots store only terrain spec/content identity, seed, body id, and patch
  anchor. Grids, meshes, LODs, visibility, and cache state are regenerated.
- The determinism contract is bitwise equality on the same binary and CPU target
  with identical inputs. Cross-platform equality is tolerance-only; do not claim
  universal bitwise reproducibility.

Unloading and reloading a patch, or rebuilding a chunk after cache eviction, must
produce the same grid checksum and the same mesh bytes for the same key and profile.
Cache order and frame scheduling must not affect either result.

## 6. Tests

### Headless streaming tests

1. `stream_distance_load_unload`: move a fake camera through the required, prefetch,
   hysteresis, and retirement thresholds. Assert loads inside `R + 256 m`, retention
   through `R + 512 m`, unload only beyond it, and deterministic reload on return.
2. `stream_no_holes_in_required_region`: sample camera positions, altitudes, and
   render radii. After draining the queue, every chunk footprint intersecting `R`
   has a complete mesh; no partial mesh is visible. Include chunk corners and
   camera positions inside a footprint.
3. `stream_hysteresis_no_oscillation`: oscillate around both streaming thresholds
   for 100 frames. Assert no repeated load/unload transitions; crossing a threshold
   causes exactly one transition.
4. `stream_rebuild_budget_and_atomic_swap`: queue more than eight rebuilds and assert
   at most eight complete replacements per frame, nearest-first with deterministic
   ties. Assert the old LOD remains visible until each replacement is complete.
5. `stream_cache_and_memory_budgets`: churn more than 64 cache entries and exercise
   active/queued meshes. Assert the entry and byte ceilings, no eviction of referenced
   active meshes, bounded metadata, and accurate unique-allocation accounting.
6. `stream_unload_preserves_physics`: hold the collision backend fixed while loading,
   unloading, and forcing every LOD. For 100 macro steps, assert bitwise-identical
   `PhysicsWorld` state and unchanged grid checksum.
7. `stream_reload_is_deterministic`: bake twice, unload/reload, and rebuild after
   eviction with different camera/cache schedules. Assert identical grid checksums
   and mesh bytes for the same inputs; a different seed must differ.
8. `stream_generation_has_no_order_dependence`: run generation and mesh building in
   different process/cache orders. Assert identical outputs and no `HashMap`/
   `HashSet` iteration or parallel erosion in the generation path.
9. `stream_checksum_mismatch_is_content_error`: deliberately corrupt a regenerated
   grid or header checksum. Assert a content-version error and no pre-erosion
   fallback.
10. `stream_frame_exit_and_reentry`: cross `H_enter`/`H_exit` and switch between
    `Surface` and `Body` frames. Assert hiding/despawn/cache cleanup, unchanged
    physics, and deterministic re-entry.

### Visual and measured gates

Capture camera crossings of streaming and LOD boundaries, patch edges, and
`Surface`/`Body` transitions. Check for missing chunks, cracks, skirt artifacts, and
loading-state flicker. Run the WebGL2 surface smoke test and the ADR-0008 release
benchmark protocol. Record CPU/GPU high-water marks, mesh rebuild time, and first
descent bake time; the budgets above are gates to validate, not measured results.
