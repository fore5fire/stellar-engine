# Research brief: LOD, instancing, and preset-aware shadow filtering (v0.2)

Status: decision-grade research brief, **no engine code**. Audience:
implementer of `crates/stellar-engine/src/render/lod.rs` (Wave 3.1,
PLAN-v0.2 §2.3). This brief is subordinate to the frozen contracts in
ADR-0008 (§3 LOD rules) and ADR-0005 / `docs/lighting-spec.md` (preset
table); where this brief and those documents disagree, the ADR/spec wins
and the disagreement is flagged, not silently resolved.

Inputs read: `docs/PLAN-v0.2.md` §2.3 and §3, `docs/lighting-spec.md`,
`crates/stellar-engine/src/render/{body_render.rs, starfield.rs}`,
`crates/stellar-engine/src/render/{frame_origin.rs, lighting.rs}`,
`docs/adr/0008-perf-budget-and-lod.md`, `docs/demo-system.md`.

## 0. Recommendation in one paragraph

Tier bodies by **screen-space angular diameter in pixels** (computed from
f64 barycentric camera distance before any f32 cast), with ±10% hysteresis
bands, into three shared-mesh tiers — `T0` `ico(4)` above 400 px, `T1`
`ico(3)` 40–400 px, `T2` `ico(2)` below 40 px — swapping only the `Mesh3d`
handle on the existing `BodyVisual` entity. Do **not** build a custom
instancing system in v0.2: Bevy 0.20.1 has no core `InstancedMesh` type,
and its automatic batching already collapses entities sharing one
`Handle<Mesh>` + `Handle<StandardMaterial>` into a single instanced draw
call. Render the ~2,000 decorative rocks as ordinary entities with one
shared low-detail mesh and a handful of shared materials, with transforms
recomputed from f64 anchors through `FrameOrigin` every frame. LOD writes
only presentation components (`Mesh3d`, `Visibility`, `NotShadowCaster`)
and never touches `PhysicsWorld`, `Body.radius`, `Transform.scale`, or
`resolve_preset` — it may only *remove* shadow casters relative to the
resolved preset. The biggest trap is treating any of these presentation
quantities (tier, mesh scale, local `Transform`, instance position) as
physics truth.

## 1. Bevy 0.20.1 instancing options

### 1.1 What exists in 0.20.1 (verified against the vendored sources)

- **There is no `InstancedMesh` type in Bevy 0.20.1 core.** A grep of
  `bevy_pbr-0.20.1`, `bevy_render-0.20.1` and `bevy_mesh-0.20.1` finds no
  such type. `InstancedMesh` is a Three.js concept; Bevy's equivalent is
  automatic batching plus, for advanced cases, a custom render pipeline.
  Any design naming an `InstancedMesh` component will not compile.
- **Automatic batching is the built-in path.** Bevy's renderer groups
  opaque entities into bins keyed by pipeline, draw function, material
  bind-group index and mesh; entities sharing one mesh handle and one
  material handle render as one instanced draw call. The official
  `automatic_instancing` example states it directly: "multiple instances
  of a cube are automatically instanced in one draw call … use the same
  `Handle<Material>` and `Handle<Mesh>` for all of your instances", and
  that automatic instancing "works with any Material, including the
  `StandardMaterial`" [1][2]. Eligibility is flagged per entity in
  `bevy_pbr` (`RenderMeshInstanceFlags::AUTOMATIC_BATCHING`, cleared by
  the `NoAutomaticBatching` component) [3].
- **Mesh-per-entity is therefore not "one draw call per entity".** With
  the current `body_render.rs` design (one shared unit icosphere, a small
  per-kind material palette), the 254 body visuals already batch into at
  most ~33 draw groups (palette handles: star 2, planet/moon/dwarf 6
  each, asteroid/comet/other 4 each, ship 1). LOD's win for bodies is
  *vertex* reduction and caster removal, not draw-call count.
- **Custom shader instancing** (the official `custom-shader-instancing`
  example) uses Bevy's low-level render API for one draw call with a
  custom vertex format [4]. It is the escape hatch, not the default: it
  bypasses `StandardMaterial` lighting/shadow integration, adds a custom
  material, and is explicitly "intended for advanced users". Third-party
  explicit-instance plugins exist (e.g. `bevy_explicit_instances`, one
  entity + one mesh + `StandardMaterial` with a direct instanced draw
  [5]), but adding a dependency for what automatic batching already does
  needs a measured trigger.
- **Entity count is not the constraint.** Bevy's own `many_cubes` stress
  test spawns tens of thousands of mesh entities and measures per-entity
  overhead in release mode [6]; 2,000 debris entities plus 254 bodies is
  well inside the ECS's comfort zone. The real per-frame cost is CPU:
  rewriting transforms and extract. That cost is trivial next to the
  physics step and is measured, not assumed (§6).

### 1.2 Decision

| Approach | Verdict |
|---|---|
| Mesh-per-entity + shared `Handle<Mesh>`/`Handle<Material>` (automatic batching) | **Chosen** for bodies and decorative debris. Zero new render code, works with `StandardMaterial` lighting and shadow passes, WebGL2-safe, degrades gracefully (worst case: batches split, still correct). |
| Custom instanced draw (low-level render API / explicit instance buffer, single entity) | Deferred. Revisit only if `--bench` shows debris entity/extract CPU > 0.3 ms p95, or debris count grows beyond ~10k (ADR-0008 §4 trigger). The f64-anchor data model in §3 is written so this migration only changes the flush target. |
| `InstancedMesh` component | Does not exist in 0.20.1. Do not design against it. |
| Impostors / billboards | Rejected for v0.2 (ADR-0008 §4): bake pass, transparency/sorting, no shadow casting, WebGL2 shader risk. |
| Per-body unique meshes / decimated authored assets | Rejected: meshes are shared procedural unit spheres; decimation adds a bake pipeline and defeats batching. |

One caution to verify in Wave 3: batching bins are also split by flags
that include shadow-caster status (`RenderMeshInstanceSharedFlat` carries
a `SHADOW_CASTER` flag derived from `NotShadowCaster` [3]). Assume
conservatively that **one (mesh, material, caster-flag) group = one
instanced draw**; the §5 budget uses that grouping. If LOD toggles
`NotShadowCaster` per body, expect some bins to split — still bounded by
the palette×tier×flag worst case in §5.

## 2. LOD tiers by angular size

### 2.1 The rule

Select the tier from the body's **projected angular diameter**, converted
to screen pixels, exactly as frozen in ADR-0008 §3.2:

```
θ = 2 · asin(min(1, R_visual / d))        # radians, f64 throughout
px = θ · viewport_height / (vertical_fov)  # θ and FOV in radians
```

`d` is the f64 barycentric distance from the camera to the body, computed
as `(origin.origin + camera_local_as_f64) − body.position` — the same
f64 reconstruction `sync_star_lights` already uses for light direction.
`R_visual` is the visual radius: `Body.radius` for round bodies,
`radius * 0.25` for the ship (matching `visual_scale`). Never compute
`d` from f32 `Transform`s: at system scale the f32 ulp near 1e9 m is
64 m, which would make tier selection jitter exactly where it matters
(ADR-0002 / `frame_origin.rs`).

### 2.2 Tier thresholds for this system

Nominal thresholds (ADR-0008 §3.2): **T0 > 400 px, T1 40–400 px,
T2 < 40 px**. At the demo's 1920×1080 / 60° vertical FOV these map to
distance ratios independent of body size:

| Threshold | θ | d / R_visual |
|---|---|---|
| T0/T1 boundary (400 px) | 22.2° | **5.19** |
| T1/T2 boundary (40 px) | 2.22° | **51.6** |
| Caster-suppression boundary (8 px, §4) | 0.44° | **258** |

Concrete distances at the boundaries (1920×1080, 60° vFOV):

| R (m) | T0/T1 boundary d | T1/T2 boundary d | 8 px boundary d |
|---|---|---|---|
| 1.5e4 (smallest dwarf) | 7.8e4 m | 7.7e5 m | 3.9e6 m |
| 6.0e4 (large dwarf) | 3.1e5 m | 3.1e6 m | 1.5e7 m |
| 2.4e5 (Veyra) | 1.25e6 m | 1.24e7 m | 6.2e7 m |
| 8.0e5 (largest planet) | 4.2e6 m | 4.1e7 m | 2.1e8 m |
| 3.2e6 (Vesper) | 1.66e7 m | 1.65e8 m | 8.3e8 m |
| 6.0e6 (Astraea) | 3.1e7 m | 3.1e8 m | 1.5e9 m (beyond system) |
| 10 (ship visual radius) | 52 m | 516 m | 2.6e3 m |

Reading the table against the task's ranges (radii 1.5e4–8e5 m, camera
40 m–9e8 m):

- **40 m camera distance** is inside every body except the ship's visual
  radius (10 m); `min(1, R/d)` clamps `θ` to 180° → T0. Correct: a camera
  skimming a surface must always get full detail.
- **Planets in parking orbit** (2.5 radii from centre, i.e. d ≈ 1.5R
  from the surface) are T0; the whole pocket system viewed from 9e8 m
  puts even the largest planet at ~1.8 px (T2, `ico(2)`) and dwarf
  planets below 0.1 px. That is the intended behaviour — a 320-face
  sphere below 40 px is indistinguishable from a point at 1080p, and
  below ~4 px even `ico(1)` (80 faces) suffices; keep `ico(2)` as the
  floor in v0.2 rather than adding a fourth tier (see §2.4).
- **Stars** stay T0/T1 across the whole system (Astraea is >400 px
  inside 3.1e7 m, still >40 px at the 9e8 m framing). Good: star discs
  are the bloom/acceptance-critical geometry (lighting-spec §7.1) and
  must never degrade to a faceted blob.
- The ship is exempt: always T0 (ADR-0008 §3.2). It is the focus; its
  octahedron is 8 faces and costs nothing.

**Mesh per tier** (shared, cached once in `BodyVisualAssets`, built by
the same `Sphere::new(1.0).mesh().ico(n)` path as today's
`sphere_mesh`): T0 `ico(4)`, T1 `ico(3)`, T2 `ico(2)`.

> **Doc-drift flag (verified against `bevy_mesh-0.20.1`):** an
> icosphere has `20 · 4^n` faces — `ico(2)` = 320, `ico(3)` = 1280,
> `ico(4)` = **5120** faces. ADR-0008 §3.2 and the `body_render.rs`
> comment both say `ico(4)` = 2560 faces; that is wrong by 2×. The
> tiers themselves are unchanged, but the perf model in §5 uses 5120.
> Fix the comment/ADR in the same wave that lands `lod.rs`.

### 2.3 Hysteresis

A single hard threshold flickers: a body hovering at 400 px flips
T0↔T1 every frame as the camera moves, and each flip is a visible pop
(triangle-count change on a lit sphere reads as a silhouette step).
LOD popping is a temporal artifact — the same representation changing
between consecutive frames — and is the central problem of dynamic
LOD [7]; the standard mitigations are (a) a margin band around each
threshold, (b) late switching, and (c) blending/geomorphing, of which
only (a) is cheap enough for v0.2 [8][9].

Chosen rule (pure function, unit-testable without a GPU):

```
# Asymmetric upgrade/downgrade thresholds, ±10% around the nominal.
T0/T1: upgrade to T0 when px > 440; downgrade from T0 when px < 360.
T1/T2: upgrade to T1 when px > 44;  downgrade from T1 when px < 36.
Inside a band, keep the current tier.
```

±10% is the ADR-0008 §3.2 example range; it costs nothing (the "wasted"
detail lasts one band crossing) and removes all oscillation unless the
camera *dwells* inside the band, in which case it simply stays on
whatever tier it entered with — which is the point. Do not add a dwell
timer in v0.2: the margin alone gives hysteresis, and a timer adds
state that must be reset on recenter/preset change for no measured gain.
Apply the same pattern to the caster-suppression boundary (§4: suppress
below 8 px, restore above 10 px) and to any debris culling (§3.4).

### 2.4 What LOD does not do

- No fourth tier, no impostors, no geomorph/blend (needs custom shaders
  or dual draws; deferred per ADR-0008 §4).
- No visibility culling by angular size alone: a T2 body is drawn (at
  `ico(2)`), not hidden. Frustum culling remains Bevy's job. The only
  LOD-driven `Visibility` change permitted in v0.2 is debris culling
  (§3.4), which is non-physical geometry.
- No-camera fallback (headless tests, first screenshot frame): select by
  distance ratio only — `d < 5.19·R` → T0, `d < 51.6·R` → T1, else T2 —
  the exact 60°/1080 equivalents of the pixel thresholds. Pure, tested,
  and never fed by `Transform`s.

## 3. Instanced decorative debris belts

### 3.1 Contract

The ~2,000 visual-only rocks of `docs/demo-system.md` (belt between
Ondine and Corvina, 4.2–4.6e8 m) are **presentation only**: no
`Body`, no `BodyId`, no `PhysicsWorld` entry, no gravity, no collision,
no snapshot state, no `PerfStats.n_bodies` contribution (ADR-0008 §3.3,
PLAN §2.1 trap list). The player-visible contract for a rock that
"looked close but didn't hit" is: decorative rocks are non-physical by
design and are kept out of navigable space (§3.3 below).

### 3.2 Distribution from a seed

Generate once at startup from a fixed seed (the system already uses seed
42 for belts; use a distinct derived seed, e.g. `42 ^ 0xDEC0_5` — any
fixed constant, recorded in the demo spec). Use a SplitMix64 generator
(the same dependency-free PRNG already used by `starfield.rs`), not
`rand`, so generation is identical across platforms and testable.

Each rock is an immutable **f64 barycentric anchor**: `(position,
rotation_quat, radius)`. Placement distribution:

- **Radial**: sample `r ∈ [4.2e8, 4.6e8]` m with density falloff
  `p(r) ∝ (r_min / r)^1.5` via rejection sampling (uniform proposal,
  accept with probability `(r_min/r)^1.5`). Rationale: a belt is not a
  uniform annulus — inner edge denser, outer edge thinning into the
  Kuiper-like dwarf belt; the 1.5 exponent is a visible-but-gentle
  falloff over the 9% radial width (density ratio ~1.14 inner:outer —
  deliberately subtle, since the belt's width is small; if a stronger
  falloff is wanted, widen the band first, not the exponent). Angular
  position uniform in `[0, 2π)`.
- **Vertical**: Gaussian inclination, σ = 1.5° (matching the "random
  inclinations" of the gravitating belt), so the belt is a torus, not a
  flat ring. Vertical thickness σ_z ≈ r·sin(1.5°) ≈ 1.1e7 m at mid-belt.
- **Scale**: log-uniform radius in [20, 300] m. At belt distances these
  are 0.3–4 px from a planet parking orbit — sub-pixel texture, which
  is the point (density, not individual rocks). Log-uniform avoids the
  visual clumping a linear distribution gives at the small end.
- **Rotation**: uniform random orientation from the same stream.

Anchors are stored as f64 and never converted to f32 until the
per-frame transform write (§3.4). Generation is delta-time-independent
and replays identically from the seed.

### 3.3 Keep-out rules (navigable space)

Rocks are static in the inertial frame (no orbital motion — they are
debris texture, not a simulated belt; the gravitating ~200 asteroids
already provide moving rocks). Static placement makes keep-out a
one-time generation constraint, checked against the *spawn* geometry:

1. Reject any anchor within **5 planetary radii** of a planet's or
   moon's spawn position (covers parking orbits, which sit at 2.5 radii).
2. Reject any anchor within **3e6 m** of the barycentre-to-innermost-
   planet radial corridor used by the standard spawn framing.
3. Rejection-resample, don't shift: shifting biases the density; with
   2,000 samples and a thin belt, resampling is cheap and unbiased.

This is a spawn-time guarantee only; planets orbit and will eventually
pass through static rocks. That is acceptable and documented: the rocks
exert no gravity and collide with nothing, so a flyby through a rock is
a visual event, not a physics one — the same category as the starfield
sphere. If future work gives rocks orbital motion, keep-out becomes a
pericentre check against planet orbits instead.

### 3.4 Rendering and origin rebasing

- One shared `ico(1)` mesh (80 faces; these are 0.3–4 px objects) × 4
  shared dark-rock `StandardMaterial`s (reuse the asteroid palette) →
  ≤ 4 instanced draw calls for all 2,000 rocks (§1.2).
- Every frame, after `FrameOrigin` recenter (same schedule ordering as
  `sync_body_transforms`, before render), recompute each rock's
  `Transform.translation = origin.to_local(anchor.position)` and set
  `scale`/`rotation` from the anchor. Do **not** cache the f32 transform
  and incrementally update it — recomputing from the f64 anchor is what
  prevents the 64 m jumps described in `frame_origin.rs`. 2,000
  `to_local` calls is microseconds.
- `NotShadowCaster` on every rock, on every preset (ADR-0008 §3.3).
  Decorative rocks never enter the shadow pass.
- Optional screen-space cull (v0.2 may ship without it): hide rocks with
  `px < 1.5` using the same f64 angular-size computation, with
  hysteresis (hide < 1.5 px, show > 2.0 px). It saves vertex work when
  viewing the belt from 9e8 m (where rocks are 0.01 px) at the cost of
  2,000 `Visibility` writes. Default: **off** until bench shows the
  vertex cost matters — the rocks are already one batched draw.

## 4. Preset-aware shadow caster filtering

Caster eligibility flows through exactly one path: `LightingQuality` +
`LightingPlatformCaps` → `resolve_preset` (`lighting.rs`), which already
produces the frozen table (Low 0 casters / Medium 1 dominant light /
High 2 lights; Medium native 2 cascades, WebGL2 1 cascade, 1024 map;
High 2048). LOD adds a **subtractive** layer only (ADR-0008 §3.4,
lighting-spec §3.3):

| Preset | Baseline casters (at spawn, `reconcile_body_visuals`) | LOD may additionally remove |
|---|---|---|
| Low | None (no casting lights; `NotShadowCaster` on asteroids/comets) | Nothing — no-op. |
| Medium | Planets, moons, dwarfs, ship. Stars, starfield, asteroids, comets, debris never cast. | T2 bodies with angular diameter < 8 px (restore > 10 px): their shadows are sub-cascade-resolution noise, and removing them cuts shadow-pass vertex work where it hurts most (distant swarm of moons/dwarfs). |
| High | All bodies except stars/starfield/debris (asteroids/comets cast). | Same T2 < 8 px rule. Never removes a planet/moon/dwarf/ship that is in T0/T1. |
| WebGL2 | High maps to Medium (1 cascade, 1024). | Same Medium rule. |

Rules:

1. **Removal only.** LOD must never add a caster, enable a non-dominant
   star's shadows, change shadow-map size or cascade counts, or bypass
   `resolve_preset`. A quality change re-runs the baseline tag logic;
   LOD suppression is recomputed from the new preset, not carried over.
2. **Track provenance.** `reconcile_body_visuals` sets spawn-time tags
   (star / asteroid-on-Low-Medium). The LOD system must insert/remove
   `NotShadowCaster` only when it owns the suppression (a small
   `LodSuppressedCaster` marker or equivalent), so restoring a tier
   never un-tags an asteroid that the preset forbids from casting.
3. **Hysteresis** on the 8/10 px band (§2.3), and suppression is
   re-evaluated from f64 distance, never from `Transform` scale.
4. Existing tests must stay green: `preset_table_and_webgl2_cap`,
   `headless_shadow_caster_tags`, `headless_medium_has_one_shadow_caster`
   (lighting-spec §7.3). Add LOD-filtered variants (§6), not replacements.

## 5. Draw-call and vertex budget

Target hardware: AMD Radeon 740M, 1920×1080, Vulkan, release, vsync off
(ADR-0008 §2: Medium render GPU ≤ 11.0 ms p95, total ≤ 16.6 ms).

Worst-case draw groups (one (mesh, material, caster-flag) group = one
instanced draw, §1.2): bodies ≤ 33 palette materials × 3 tiers × 2
caster flags = **198** in the pathological case where every palette
slot is present at every tier with both caster states. In practice a
scene holds 1–2 tiers per kind (bodies at similar distances share a
tier), giving **~30–45 body draws**; plus debris ≤ 4, starfield 1, ship
marker already counted in bodies. **Budget: ≤ 60 opaque draw calls
typical, ≤ 110 hard cap** (allows tier splits during a flyby); shadow
pass on Medium re-draws only baseline casters (planets/moons/dwarfs/
ship, typically ≤ 35, minus T2-suppressed ones). If a future profile
shows draw calls above the cap, the lever is palette/tier consolidation,
not a new instancing system.

Vertex budget (worst realistic scene, Medium): ~254 bodies — most at
T2 (320 faces) when viewing the system, the focused planet at T0
(5120 faces) — plus 2,000 debris × 80 faces = 160k faces. Total
opaque ≈ **< 300k triangles**, dominated by debris; the 740M is not
vertex-bound at this count, and the shadow pass (no debris, mostly
T2-suppressed) is cheaper than the opaque pass. The budget that
actually binds is the 16.6 ms frame total, which is why §6 measures
phases rather than asserting draw calls.

## 6. Interaction with `BodyVisual` / `FrameOrigin` (no physics feedback)

```
PhysicsState (PhysicsWorld, f64) ──read only──▶ LOD selection
FrameOrigin (f64) ──read only───────────────▶ camera f64 position
Camera Transform (f32 local) ──read only────▶ camera f64 position
LOD selection ──writes only──▶ BodyVisual entities:
                                 Mesh3d handle, Visibility,
                                 NotShadowCaster (+ provenance marker),
                                 LodTier component (presentation state)
sync_body_transforms ──owns──▶ Transform (translation from f64, scale
                                 from visual_scale) — LOD never writes it
```

- LOD runs in `Update`, ordered after `reconcile_body_visuals` (so new
  entities get a tier immediately) and may run before or after
  `sync_body_transforms` — mesh swaps and transform writes commute.
  Debris transform refresh runs after any recenter, in the same set
  as `sync_body_transforms`.
- LOD **never** writes: `Body` fields, `BodyId`, `PhysicsWorld`,
  `StepConfig`, collision filters, `Transform.scale`, `visual_scale`
  inputs, snapshot sections. Tier, suppression flags, and timers are
  recomputed presentation state and are never serialised (ADR-0007).
- `reconcile_body_visuals` remains the only spawner/despawner. LOD
  hides or downgrades a far body; it never despawns a `BodyVisual`
  (ADR-0008 §3.1). A body that leaves the world is despawned by
  reconcile, and its `LodTier` goes with it.
- The ship is always T0 and always a baseline caster per preset; LOD
  skips it entirely (and skips stars' tier handling only to the extent
  the §2.2 table keeps them T0/T1 — no special case needed beyond
  "ship always T0").
- Starfield is exempt (ADR-0008 §3.5): one camera-following UV sphere,
  no `FrameOrigin` conversion, no tier, `NotShadowCaster` /
  `NotShadowReceiver` as today.

## 7. Test plan

Headless first (`MinimalPlugins`, no GPU, no window — lighting-spec
§7.3 style), then measurement on the 740M.

### 7.1 Pure selection tests (new `render/lod.rs`)

1. `angular_px_matches_geometry`: R = 2.4e5 m at d = 1.25e6 m (60°,
   1080 px) → ~400 px ±1; at d = 1.24e7 m → ~40 px ±1; d ≤ R clamps
   to 180°.
2. `tier_boundaries`: 440/360 and 44/36 px bands select the expected
   tier from a neutral entry point.
3. `hysteresis_no_oscillation`: oscillate px across 400 ± 5% for 100
   steps → tier never changes; cross 360 → downgrade once; cross 440 →
   upgrade once. Same for the 40 px band and the 8/10 px caster band.
4. `tier_from_distance_with_shifted_origin`: body at barycentric 1e9 m,
   origin recentred onto the camera, tier computed from f64 distance
   matches the unshifted computation (proves no f32 `Transform` input).
5. `no_camera_fallback_ratios`: d/R = 5.0 → T0, 50 → T1, 60 → T2.
6. `ship_and_star_tiers`: ship always T0 at any distance; Astraea
   (R = 6e6) is T0 at 3e7 m and T1 at 9e8 m.

### 7.2 Headless app tests

7. `lod_does_not_change_physics` (PLAN §2.3): 100-step integration
   bitwise identical with LOD systems enabled vs disabled; body count,
   radii, masses unchanged. Also assert no `BodyVisual` is despawned by
   LOD at 9e8 m camera distance.
8. `lod_swaps_mesh_only`: after a tier change, `Mesh3d` handle differs,
   `Transform.scale` and translation are exactly what
   `sync_body_transforms` wrote.
9. `visual_debris_stays_non_physical` (PLAN §2.3): debris entities
   exist as visuals but no corresponding `Body`/`BodyId`; count absent
   from `PhysicsWorld` and collision queries; generation from seed 42
   twice is byte-identical (anchors, rotations, radii); keep-out rule
   holds for the generated set.
10. `preset_aware_casters` (PLAN §2.3): on Medium, a T2 planet at
    < 8 px gains `NotShadowCaster` and loses it above 10 px; an
    asteroid keeps its spawn-time tag at every tier; Low is a no-op;
    WebGL2 caps still give 1 cascade / 1024 map. Existing preset tests
    unchanged and green.
11. `debris_recenter_no_jump`: recenter `FrameOrigin` by 1e7 m, run
    one update, assert every debris `Transform.translation` equals
    `origin.to_local(anchor)` (recomputed, not stale f32).

### 7.3 Measurement / visual acceptance

12. `--bench` scenes A/B/C, Medium and Low, before/after per ADR-0008
    §1.3 protocol (release, vsync off, 2 s warm-up, 10 s window,
    p50/p95/max). Gate: Medium total p95 ≤ 16.6 ms, render CPU ≤ 1.5 ms.
13. Screenshot parity (lighting-spec §7.1 scenes A/B/C) at Medium and
    Low: LOD switches must not produce visible popping; planets/stars/
    ship/HUD unchanged vs verification-8. Include a flyby clip crossing
    both thresholds (e.g. Veyra approach from 1.3e7 m to 1.2e6 m) as
    the popping check.
14. WebGL2 smoke: wasm build compiles; scenes A/B/C render at 1280×720
    Medium-capped without shader errors (no new shaders are introduced,
    so this is a regression check, not a feature check).

## 8. Sources

1. Bevy `automatic_instancing` example — automatic batching, one draw
   call for shared mesh+material handles, works with `StandardMaterial`:
   https://bevy.org/examples/shaders/automatic-instancing/
2. `automatic_instancing.rs` source (Bevy 0.20.1):
   https://docs.rs/crate/bevy/0.20.1/source/examples/shader/automatic_instancing.rs
3. `bevy_pbr-0.20.1/src/render/mesh.rs` (vendored registry source):
   `RenderMeshInstanceFlags::AUTOMATIC_BATCHING`, `should_batch()`,
   `NoAutomaticBatching` eligibility, `SHADOW_CASTER` flag.
4. Bevy `custom-shader-instancing` example — low-level render API
   instancing, advanced-users only:
   https://bevy.org/examples/shaders/custom-shader-instancing/
5. `bevy_explicit_instances` (third-party, Bevy 0.20): single-entity
   explicit instanced draw with `StandardMaterial`:
   https://github.com/nicholasbl/bevy_explicit_instances
6. Bevy `many_cubes` stress test — per-entity overhead, release mode:
   https://bevy.org/examples/stress-tests/many-cubes/
7. Schwarz & Stamminger, "On predicting visual popping in dynamic
   scenes", ACM TOG 2009: https://doi.org/10.1145/1620993.1621012
8. Giegl & Wimmer, "Unpopping: Solving the Image-Space Blend Problem
   for Smooth Discrete LOD Transitions", Eurographics 2007:
   https://doi.org/10.1111/j.1467-8659.2007.00943.x
9. Hoppe, "Parallel View-Dependent Level-of-Detail Control":
   https://hhoppe.com/pvdlod.pdf
10. `bevy_mesh-0.20.1/src/primitives/dim3/sphere.rs` (vendored registry
    source): `Sphere::ico` — icosphere face count `20 · 4^n`
    (basis for the §2.2 doc-drift flag).
