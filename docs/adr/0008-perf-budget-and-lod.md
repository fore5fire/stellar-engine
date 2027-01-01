# ADR-0008: v0.2 performance budget, measurement, and presentation-only LOD

- **Status:** Proposed (freezes the v0.2 contract for Waves 1–4 workers; no
  code changes in this ADR)
- **Date:** 2027-01-04
- **Supersedes/extends:** ADR-0005 (lighting presets) only for the perf
  budget row and shadow-caster filtering within a resolved preset; the
  lighting preset table, exposure, bloom, and `resolve_preset` remain
  authoritative. ADR-0002 (units/frames) and ADR-0006 (contacts/filters)
  remain authoritative for physics and `FrameOrigin` semantics.
- **Inputs read:** `docs/PLAN-v0.2.md` (§0, §2.3, §3, §5),
  `docs/lighting-spec.md`, `docs/research/gpu-forces.md`,
  `docs/demo-system.md` (decorative rocks), `docs/adr/0005-lighting.md`,
  `docs/adr/0006-contacts-and-attachments.md`, and the planning-baseline
  `crates/stellar-engine/src/render/{body_render.rs, lighting.rs,
  starfield.rs}` plus `crates/stellar-demo/src/main.rs`.

## Context

v0.1 ships a flyable pocket binary system (254 bodies, one shared icosphere
per visual, one procedural starfield sphere, one GLB ship, one shadow-casting
light on Medium) but has **no frame-time instrumentation and no measured
baseline**. The v0.2 plan adds contact physics, docking, a procedural station,
and a station-driven content pass, and the user requirement "60 FPS" plus
"utilise the GPU" must be answered honestly on the local **AMD Radeon 740M**
at 1920×1080, without breaking the WebGL2 target or the screenshot contracts
in `docs/lighting-spec.md` §7.

Two facts shape this ADR:

1. **Measure before optimising.** Wave 1 records a baseline and Wave 2 lands
   a reusable `PerfStats` plugin plus a `--bench` CSV harness before any LOD
   or instancing code changes a frame. The GPU-force brief
   (`docs/research/gpu-forces.md` §5) explicitly defers a GPU force kernel to
   v0.3+ and asks v0.2 to *record* its trigger metrics every frame.
2. **LOD is presentation, physics is authority.** `BodyRenderPlugin` already
   reads `PhysicsState` one-way; `FrameOrigin` already separates f64
   barycentric state from f32 local transforms. LOD tiers, instanced
   decorative rocks, and shadow-caster filtering must extend that one-way seam
   and never write back into `PhysicsWorld`, change a collider/gravity radius,
   or alter event behaviour.

## Decision summary (the load-bearing choices)

1. **`PerfStats` is an engine resource + plugin** (`stellar-engine/src/perf.rs`)
   that measures per-frame phase times in a fixed rolling window and also
   records the GPU-force trigger metrics (force-loop share, pair-evals/s, N)
   **every frame**. It observes schedule sets; it never changes simulation
   behaviour.
2. **The 740M 1080p budget is a p95 frame-time contract per preset**, measured
   on release builds with vsync off, 2 s warm-up and a 10 s window:
   Medium ≤ 16.6 ms, Low ≤ 8.3 ms, High not budgeted on the 740M. "60 FPS"
   means p95 ≤ 16.6 ms at Medium, not a mean, not a single best frame.
3. **LOD is presentation-only and tiered by angular size on screen**, computed
   from f64 barycentric distance before any f32 cast, with hysteresis.
   Collision and gravity radii stay authoritative in `stellar-physics`.
   Decorative instanced rocks are non-physical, non-colliding, non-gravitating
   and never enter `PhysicsWorld`, collision queries, or snapshots. The
   existing procedural starfield stays the GPU showcase and is not downgraded.

---

## 1. Measurement

### 1.1 `PerfStats` (engine `perf.rs`)

`PerfStats` is a `Resource` owned by a `PerfPlugin` (Wave 2.2, landed as the
API seam; demo/harness wiring in `stellar-engine/src/perf.rs` +
`crates/stellar-demo/src/perf_harness.rs`). It must be usable headlessly
(`MinimalPlugins`) and must be zero-cost when disabled.

**Per-frame sample.** Every rendered frame records one `FrameSample`:

| Field | Unit | How measured |
|---|---|---|
| `frame_index` | count | monotonic per run |
| `total_frame_ms` | ms | wall time between frame boundaries (present-to-present) |
| `physics_substeps_ms` | ms | wall time around the fixed-substep loop (all substeps in the frame) |
| `physics_substep_count` | count | substeps executed this frame (0 when paused or accumulator < h) |
| `force_loop_ms` | ms | wall time inside force evaluations only (proxy: `AccelCache` cold recomputes + Yoshida stages; subtract contact response time when contact lands) |
| `pair_evals` | count | symmetric pair evaluations this frame: `N(N-1)/2` per uncached force eval × evals executed (3 for a cold-full Yoshida-4 step) |
| `n_bodies` | count | `PhysicsWorld.bodies.len()` at frame end |
| `render_cpu_ms` | ms | extract + transform/origin sync + LOD update + caster/Light sync + UI prepare |
| `render_gpu_ms` | ms | GPU opaque/instanced/shadow passes from Bevy render diagnostics / timestamp queries if available; otherwise a documented total-minus-CPU delta with the method recorded |
| `post_ms` | ms | bloom + ACES tonemap + HDR target; GPU timing, or toggle-off delta if timestamps unavailable (approximation flagged in output) |
| `ui_ms` | ms | HUD/UI CPU + pass delta |
| `warp` | × | `SimConfig::warp` at frame start |
| `substep_cap_hit` | bool | true when `MAX_SUBSTEPS_PER_FRAME` clamped the frame |
| `adapter` | text | adapter name/backend once per run (not per frame; header/metadata) |

**Derived run metrics** (computed over the rolling window, reported as p50,
p95, max, and 1%-low frame time):

- `force_loop_share = force_loop_ms / frame_budget_ms` where
  `frame_budget_ms` is the resolved preset's p95 budget (16.6 ms Medium, 8.3
  ms Low) or the configured cap; stored per frame so the 10 s sustained
  share is an aggregate of frame shares, not a ratio of sums.
- `pair_evals_per_s = pair_evals / frame_wall_s` per frame, aggregated as a
  sustained rate over the window (median and p95).
- `n_bodies` per frame.
- These three are the **`docs/research/gpu-forces.md` §5 trigger metrics**:
  a v0.3 GPU-force decision fires only if, sustained for 10 s at a requested
  warp, force-loop share > 25% of frame budget, or pair-evals/s > 2×10⁸, or
  N ≥ 5000. v0.2 builds no GPU force path; it only records them.

**Window and statistics.** Rolling ring buffer of `WINDOW_FRAMES = 600`
samples (~10 s at 60 FPS) plus monotonic run totals. Percentiles use a
deterministic nearest-rank/linear interpolation rule documented in `perf.rs`
and unit-tested with synthetic timings (including zero-substep/paused frames
and single-sample windows). `reset()` clears the buffer and totals. `PerfStats`
must not allocate in the hot path beyond the fixed buffer.

**Schedule placement.** Systems time themselves via `Instant` around the
existing schedule sets (`step_physics`/physics adapter, render extract/sync,
`reconcile_body_visuals`/`sync_body_transforms`/LOD update, `update_hud`);
GPU phases use Bevy render diagnostics/timestamp queries where available.
`PerfStats` is read-only with respect to `PhysicsWorld`, `SimConfig`,
`ShipControl`, and `FrameOrigin` semantics; toggling it on/off must produce
bitwise-identical physics (`perf_does_not_change_simulation`).
An optional HUD line and a `--bench` CSV writer consume the resource; the
plugin never logs per frame by default.

### 1.2 `--bench` harness contract

`stellar-demo` accepts:

```
--bench <csv-path> [--bench-seconds 10] [--bench-warmup 2]
                   [--scene A|B|C] [--preset low|medium|high]
                   [--warp 1|10|100|1000] [--resolution 1920x1080]
```

Contract:

- Selects the named deterministic scene (A = spawn/parking-orbit, B =
  close-up planet, C = binary + station; scenes match the screenshot
  commands in `docs/lighting-spec.md` §7.1 / `PLAN-v0.2.md` §2.3), sets the
  requested preset via `LightingQuality`, forces a 1920×1080 window (or
  reports the actual size if the compositor refuses), and advances simulation
  at the requested warp.
- **Disables vsync** for the run (`PresentMode::AutoNoVsync`/equivalent) and
  logs the actual present mode; if vsync cannot be disabled on a platform,
  the CSV header records `vsync=on` and the run is marked non-comparable for
  frame-time gates.
- Warms up for 2 s (shader/pipeline compile, asset load, origin settle), then
  records for 10 s (or `--bench-seconds`) **without** changing scene or warp
  mid-run. Exits 0 only after the CSV and a summary block are flushed.
- CSV: one row per frame with the §1.1 columns, plus a comment/header block
  with git commit, build profile (`debug`/`release`), adapter, backend,
  resolution, scene, preset, warp, vsync state. A summary block (or sibling
  `<csv>.summary.json`/printed table) carries per-phase p50/p95/max/1%-low,
  frame count, `substep_cap_hit` count, and the three GPU-force trigger
  metrics.
- `--bench` implies the demo still renders normally; it does not skip
  lighting/post, since those are inside the budget.
- Headless physics budget check is separate: an engine/demo `#[ignore]`
  benchmark (or `--bench-physics`) reports physics-step ms and pair-evals/s
  for the real 254-body system; CI does not gate on absolute ms on shared
  runners, the release checklist gates on the 740M.
- Warp reporting: warp 1 is the budget contract. Warp 10/100/1000 runs are
  recorded separately with substep counts and `substep_cap_hit`; the harness
  must not mix warp 1000 spikes into the warp-1 table.

### 1.3 Measurement protocol

Every reported number in `docs/perf-v0.2.md` follows this protocol:

- **Hardware/OS:** local AMD Radeon 740M (Vulkan), native Linux, 1920×1080
  window (not borderless-scaled), ambient compositor state recorded.
- **Build:** `--release` (`opt-level = 3`, thin LTO), never a debug binary,
  never `cargo run` defaults. Commit hash and profile recorded in the bench
  header.
- **Run:** vsync off, 2 s warm-up, 10 s measurement window, standard scenes
  A/B/C, warps 1 (budget) plus 10/100/1000 (informational). Each configuration
  run at least twice; report the worse p95 if they differ by >5%, and note
  variance.
- **Statistics:** p50, p95, max, 1%-low per phase and total; averages are
  never the gate. A regular >33 ms hitch at warp 1 fails sign-off even if p95
  is within budget.
- **Timing method:** GPU timings from Bevy diagnostics/timestamps if
  available; otherwise total-minus-CPU delta is documented as an
  approximation and cross-checked with a toggle-off delta for post (bloom
  off, shadows off) so the attribution is not guessed.
- **Baseline-first:** Wave 1 records the before-table and screenshot commands
  before any optimisation. Each optimisation wave re-runs identical scenes
  and records per-phase deltas; a >10% regression in any phase blocks
  sign-off unless documented in `docs/perf-v0.2.md`.
- **WebGL2/wasm:** 1280×720 Medium-capped smoke test only (renders scenes
  A/B/C without shader errors; target p95 ≤ 33 ms, else default WebGL2 to
  Low). Web numbers are never compared to the native 740M table.

---

## 2. Budget (AMD Radeon 740M, 1920×1080, native Vulkan)

Per-preset p95 budgets, consistent with `docs/lighting-spec.md` §7.2 and
`PLAN-v0.2.md` §3. Phase budgets apply at **warp 1** (254 bodies, 1 s
substep); warp > 1 is informational.

| Phase (p95) | Low (no shadows) | Medium (default) | High (native opt-in) |
|---|---:|---:|---:|
| Physics: substeps + force/contact | ≤ 2.0 ms | ≤ 2.0 ms | not budgeted on 740M |
| Render CPU: extract + origin sync + LOD + UI prep | ≤ 1.0 ms | ≤ 1.5 ms | not budgeted |
| Render GPU: opaque + instanced + shadow passes | ≤ 4.5 ms | ≤ 11.0 ms | not budgeted |
| Post: bloom + ACES tonemap + HDR target | ≤ 1.5 ms | ≤ 2.0 ms | not budgeted |
| UI/HUD + misc | ≤ 0.5 ms | ≤ 0.6 ms | not budgeted |
| **Total frame (p95)** | **≤ 8.3 ms (120 FPS)** | **≤ 16.6 ms (60 FPS)** | target ≤ 16.6 ms on RTX 4070-class; must not be default on 740M |
| GPU memory (guidance) | lower | ≤ ~150 MB; shadow maps ≤ 8 MB | ≤ ~80 MB shadow maps |

Rules attached to the table:

- **What "60 FPS" means here:** p95 frame time ≤ 16.6 ms on the 740M at
  1920×1080 native, Medium preset, vsync off, warp 1, plus no regular >33 ms
  hitches. It is recorded in `requirements.md` honestly as "60 FPS on local
  740M at Medium"; it is not a claim about other hardware or other warps.
- **Medium is the native default; Low is the ≥120 FPS fallback.** If Medium
  exceeds 16.6 ms p95 on the 740M after optimisations, either optimise within
  the resolved preset (caster filtering, sphere tier detail, bloom mip size)
  or flip the 740M default to Low and record the deviation; acceptance still
  requires at least one preset ≥60 FPS at 1080p and the default ≤33 ms.
- **High is not budgeted on the 740M** and is never the default there; WebGL2
  always caps to Medium (or Low if measured too slow).
- **Warp policy:** at warp 1000 the demo may execute up to 8000 substeps/frame;
  the 60 FPS budget does not apply. The contract there is only "never
  silently spiral": `PerfStats` records substeps/frame and `substep_cap_hit`,
  and the HUD/bench warns, matching the existing accumulator-drop rule in
  `step_physics`. Changing the substep cap/warp clamp is a v0.3 decision.
- **Shadow-caster cost is tracked:** bench metadata logs the resolved preset's
  shadow map size, cascade counts, and caster count so a regression can be
  attributed to preset resolution rather than scene content.

---

## 3. LOD rules

### 3.1 Presentation-only, one-way data flow

- LOD consumes `PhysicsState` / `Body` positions, radii, kinds, and camera
  state (barycentric f64 + `FrameOrigin`) and writes only visual components /
  render resources: `Mesh3d` handle, optional `Visibility`,
  `NotShadowCaster`, instance buffers, `FrameOrigin`-relative `Transform`s.
- **Collision and gravity radii remain authoritative in `stellar-physics`.**
  `Body.radius` is the single source of truth for both; LOD tiers select mesh
  detail only and never change `Body.radius`, `visual_scale` for round bodies
  (still the body radius; ship remains the documented `radius * 0.25`), a
  collider radius, gravity radius, mass, or body count.
- `BodyRenderPlugin` keeps one visual entity per physics body; LOD never
  despawns a body's entity to save draw calls (only `reconcile_body_visuals`
  despawns when the body has left `PhysicsWorld`). A far/off-screen body is
  hidden or given the lowest tier, never removed from `PhysicsWorld`.

### 3.2 Tier selection rule (one rule, three tiers)

**Rule (one sentence):** each body is assigned a visual tier per frame from
its **projected angular diameter on screen** — `θ = 2·asin(min(1, R / d))`
where `R` is the body's visual radius (m) and `d` is the f64 barycentric
distance between the camera and body (computed in f64 before any f32 cast),
converted to screen pixels via the camera's vertical FOV and viewport height —
with a hysteresis band around each threshold so a body at the boundary does
not alternate tiers frame-to-frame.

- Tiers (nominal, exact pixel thresholds live as named constants in
  `stellar-engine/src/render/lod.rs` and are tuned against the Medium/Low
  screenshot parity check):

  | Tier | Angular size / distance cue | Sphere mesh | Notes |
  |---|---|---|---|
  | `T0` close | angular diameter > ~400 px (or `d < ~2·R_visual·scale`) | `ico(4)` (2560 faces) | full detail, shadow caster per preset rules |
  | `T1` mid | angular diameter ~40–400 px | `ico(3)` (1280 faces) | caster per preset rules |
  | `T2` far | angular diameter < ~40 px | `ico(2)` (320 faces) | caster eligibility still governed by preset; may be forced `NotShadowCaster` when sub-pixel-ish per §3.4 |

- Hysteresis: a body switches tier only after crossing a threshold by a
  fixed margin (e.g. 10–15% in angular size) or holding the candidate tier
  for a short dwell; the exact margin is a constant in `lod.rs` and covered by
  pure headless tests (thresholds, hysteresis, tier chosen from distance with
  a shifted `FrameOrigin`). No screen-space popping in screenshot parity.
- Non-spherical/special visuals: the ship marker uses `T0` always (it is the
  focus and single entity); the procedural station (Wave 3) is authored with
  at most two shared mesh tiers if needed and follows the same rule; the
  starfield is exempt (§3.5).
- Fallback when there is no camera (headless tests, screenshot setup frame):
  select by distance ratio only or default to `T0`; the choice is pure and
  tested, and never touches physics.
- All tiers are **shared cached unit meshes** in `BodyVisualAssets` (built
  once, like today's single `sphere_mesh`); a tier change swaps the mesh
  handle only — no per-body asset creation, no rebalance of materials.

### 3.3 Instanced decorative rocks

- The ~2000 visual-only rocks described in `docs/demo-system.md` are
  rendered with **Bevy GPU instancing** (or one shared `Mesh` + `Material`
  with per-instance transform batching in a single mesh/instance buffer) as
  decorative geometry, not as physics bodies:
  - **Non-physical:** no entries in `PhysicsWorld`, no `BodyId`s, no
    `Body`s, no entries in collision queries/grids, never saved, never
    counted in `PerfStats.n_bodies`, never eligible for contacts, docking,
    gravity, or events.
  - **Non-gravitating:** they exert and receive no gravity; their placement
    is a deterministic function of a fixed seed and a parent anchor (e.g.
    an asteroid belt band or a planet's local cluster) evaluated in f64
    barycentric space, then converted through `FrameOrigin::to_local` at
    instance-buffer write time.
  - **Origin rebasing:** the instance buffer is rewritten whenever
    `FrameOrigin` recentres, in the same frame ordering as
    `sync_body_transforms` (before render), so rocks never jump/pop after a
    recentre. Delta-time-independent, deterministic seed.
  - **Out of navigable space:** placements are chosen so decorative rocks do
    not sit in the spawn corridor or known docking approach paths; the
    documented answer to "the rock looked close but didn't hit" is that
    decorative rocks are non-physical by contract and kept out of navigable
    space.
  - **Shadows:** decorative rocks are `NotShadowCaster` on every preset in
    v0.2 (bounds shadow-pass draw cost). Real `Kind::Asteroid`/`Kind::Comet`
    bodies keep the preset rule in §3.4.
  - Distance culling of instance ranges is allowed inside the instancing
    system (presentation only); instance count is reported in bench metadata
    as a diagnostic, not a physics statistic.

### 3.4 Preset-aware shadow caster filtering

- Caster eligibility is decided **only** through the frozen
  `LightingQuality` / `LightingPlatformCaps` → `resolve_preset` path
  (`lighting.rs`), never a second quality system:
  - Low: zero shadow-casting lights; all body visuals effectively
    `NotShadowCaster` (or simply no caster lights).
  - Medium: exactly one shadow-casting light (the dominant star, recomputed
    per frame); casters in scene are planets/moons/dwarf planets/ship;
    stars, starfield, asteroids/comets (LOD-filtered) and decorative rocks
    are `NotShadowCaster`.
  - High (native only): both stars cast; planets/moons/dwarfs/ship cast;
    asteroids/comets may cast (existing spec §3.3); decorative rocks never;
    map 2048, 4+1 cascades.
  - WebGL2: High maps to Medium, 1 cascade, 1024 map, Medium caster set.
- LOD may only **remove** casters relative to the resolved preset (e.g. a
  `T2` sub-pixel body tagged `NotShadowCaster` to cut shadow-pass vertex
  work on Medium) and must never **add** a shadow-casting light, enable
  shadows on a non-dominant star, change shadow map size/cascades, or bypass
  `resolve_preset`. Existing preset tests (`preset_table_and_webgl2_cap`,
  `headless_shadow_caster_tags`, Medium=1 dominant caster / WebGL2=1 cascade)
  stay green, extended with LOD-filtered cases.

### 3.5 Starfield handling

- The existing procedural equirectangular starfield (`starfield.rs`: one
  UV sphere with a generated RGBA8 texture, camera-following, unlit,
  `NotShadowCaster`/`NotShadowReceiver`) **remains the v0.2 GPU showcase** and
  is not downgraded, converted to per-star geometry, or replaced by LOD
  tiers. It is exempt from the body LOD rule: it is always one sphere.
- It stays in local (camera-centred) space, needs no frame-origin conversion,
  and its brightness stays below the bloom threshold per lighting-spec §2.8.
- If a future measurement shows the starfield sphere itself dominates a GPU
  phase, the only permitted v0.2 lever is a preset-gated texture detail knob
  documented as a lighting-spec change, not LOD; no change in v0.2 by
  default.

### 3.6 What LOD must never do

1. **Feed back into physics.** No LOD system writes `Body` fields, `BodyId`,
   `PhysicsWorld`, `StepConfig`, `CollisionFilter`, or attachment state; no
   derived collider/gravity radius from mesh tier. Physics is bitwise
   identical with LOD on/off (`lod_does_not_change_physics`, 100-step test).
2. **Drop collidable bodies.** Never remove/despawn/skip a physics body,
   collider, or collision-grid entry; never change a body's filter class;
   never exclude a real `Kind::Asteroid` from collisions because a decorative
   rock near it was culled; never convert a physics body to a decorative
   instance.
3. **Change event behaviour.** No throttling, coalescing, reordering or
   suppression of contact/collision events, capture gates, or dwell timers;
   no change to snapshot contents, determinism, seed order, HUD values, or
   screenshot-visible state that isn't pure visual detail.
4. **Change the lighting contract.** No new point lights, no shadow-casting
   light count/size/cascade changes outside `resolve_preset`, no bloom/
   exposure/tonemap changes, no starfield downgrade.
5. **Leak presentation into saves.** Tier choice, instance buffers, culled
   flags and LOD timers are recomputed presentation state; never serialised
   in the snapshot envelope (ADR-0007 / PLAN §2.4).

---

## 4. Alternatives considered and consequences

| Alternative | What it is | Why rejected / deferred | Consequence |
|---|---|---|---|
| **Distance culling only** | Draw all bodies, hide those beyond a fixed radius; no mesh tiers | Cheap, but gives no CPU/GPU win for bodies inside the frustum (all 254 bodies are often in frame in the pocket system), still costs one draw call per body and ~2000 for decorative rocks, and produces a visible pop-in boundary with no hysteresis tier to smooth it | Retained only as a final off-screen/far cull *inside* the LOD rule (hide/tier `T2`), not as the LOD mechanism. The budget is protected by tiers + instancing. |
| **Mesh LOD via decimation** | Generate decimated copies of each body's own mesh from its authored high-detail asset | The body meshes here are shared procedural unit icospheres, not unique authored meshes; decimating gives nothing over shared `ico(4)`/`ico(3)`/`ico(2)` tiers, adds an asset/bake pipeline, per-body unique meshes defeat batching, and risks screenshot parity drift | Rejected. Shared detail-tier meshes are cached once in `BodyVisualAssets`; unique GLB/station decimation can be revisited when real assets exist, behind the same tier seam. |
| **Impostors / billboards** | Bake octahedral or sprite impostors per body into an atlas and render distant bodies as camera-facing quads | Big win at thousands of distant rocks and stars, but needs a render-target bake pass, transparency/sorting, cannot cast shadows, adds a custom shader that complicates WebGL2 limits, and is prone to screenshot-parity differences under ACES/bloom | Deferred to v0.3+. v0.2's far tier is the lowest shared sphere plus instancing for rocks. Revisit if a measured trigger fires (still over GPU budget in scene C after tiers/instancing, or decorative rock count grows > ~10k). |
| **GPU force kernel** (`docs/research/gpu-forces.md`) | df64/native-f64 force evaluation on GPU | At N≈254 CPU f64 is microseconds; WGSL has no baseline f64 and WebGL2 has no compute; sync latency costs 60–300 µs/step | Deferred to v0.3+; v0.2 instruments the three trigger metrics every frame and ships no GPU force path. |
| **Per-star geometry / instanced points for the starfield** | Replace the procedural texture sphere with instanced star points | v0.1's starfield already passes screenshot contracts, is one draw call, and is the documented GPU showcase; converting risks the "stars as dots not streaks" regression and WebGL2 point-size limits | Rejected for v0.2; starfield stays as-is (§3.5). |

## 5. Consequences

- **Positive:** every performance claim in `requirements.md` is backed by a
  reproducible `--bench` CSV and a before/after table in `docs/perf-v0.2.md`;
  the v0.3 GPU-force decision has data waiting; LOD/instancing land behind a
  one-way presentation seam with physics/isolation tests; Medium and Low keep
  their lighting screenshot contracts.
- **Costs/risks:** the bench harness and `PerfStats` must be built and
  validated before any optimisation, which delays visible LOD work to
  Wave 3; GPU phase attribution without timestamp queries is approximate and
  must be documented per run; instancing must rewrite buffers on origin
  recentre every frame the origin moves (cheap for ~2000 instances, but a new
  failure mode tested headlessly and via screenshots); additive `lod.rs`
  touches `body_render.rs`/`starfield.rs`-adjacent code and must not break
  existing headless shadow/preset tests.
- **Open items (v0.2 workers must resolve, not re-litigate):** exact tier
  pixel thresholds and hysteresis margin tuned against screenshot parity;
  whether `T2` bodies are force-`NotShadowCaster` on Medium based on measured
  shadow-pass cost; exact CSV column layout in `perf.rs` (documented in
  `docs/perf-v0.2.md`); on-platform verification that vsync truly disables
  under the local compositor.
