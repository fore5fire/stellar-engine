# Cohesion Audit — v0.2 Pre-Flight

- **Scope:** cohesion risks for the v0.2 features (contacts, docking, snapshot,
  LOD/instancing, perf) against the current tree, plus a factual audit of
  `docs/PLAN-v0.2.md`'s file-ownership table.
- **Method:** read-only inspection of `docs/PLAN-v0.2.md`,
  `docs/advisor-review-1.md`, `docs/adr/0001–0008`, and the current
  `stellar-physics`, `stellar-engine`, and `stellar-demo` sources. No code
  edits.
- **Working-tree note:** the tree already contains **uncommitted Wave-1-style
  work** that the plan treats as future: `crates/stellar-demo/src/perf_harness.rs`
  (untracked), modified `crates/stellar-demo/src/main.rs` (`--bench` /
  `PerfStats` instrumentation), `docs/adr/0006–0008` (untracked), and
  `docs/research/networking.md` (untracked). The plan's "pre-flight" phase is
  therefore already partly executed on disk.

Severity meanings: **Critical** = will block a Wave 1/2 task or force rework
of landed work; **High** = v0.2 feature will read as bolted on or regress
screenshots; **Medium** = should be fixed before the dependent wave;
**Low** = cheap cleanup.

---

## 1. Cohesion punch-list

### C1. `stellar-demo/src/main.rs` is a five-concern monolith — **High**
*Blocks W1.3 (already editing it), W2.3, W3.3; serialises four waves behind one file.*

`main.rs` (1148 lines) owns in one module:

- construction of the physics world, star profiles, resource insertion, and
  the Bevy app schedule;
- the fixed-step physics loop and time accumulator (`step_physics`), plus
  `apply_thrust` and the v0.1 `respawn_on_impact` collision policy;
- camera placement (`update_camera`) and frame-origin recentring
  (`recenter_on_ship`);
- ship GLB loading, helper-node hiding, fill light, and the magic
  `SHIP_MODEL_CHILD_SCALE = 0.0245`;
- HUD formatting (`update_hud`), orbit prediction markers, screenshot
  capture, and the whole `--bench` driver;
- a `SimConfig` and `ShipControl` grab-bag resource.

v0.2 adds a contact policy, `ShipIntent`, F5/F9 save wiring, a docking/relative-nav
HUD, procedural station content, three screenshot scenarios, and a bench hook — all
scheduled to edit this same `main.rs`. Each wave's owner is a different task, so the
file becomes a merge bottleneck and a place where physics stepping, presentation, and
content stay entangled.

**Refactor that makes v0.2 native**
Split before or during W2.3 into explicit modules/systems with schedule sets:

- `sim.rs` / `SimConfig` + `step_physics` (or move stepping into an engine
  `SimulationPlugin`; see C4) — no HUD/camera references;
- `ship_model.rs` (asset attach, helper filter, scale derived from model AABB);
- `camera.rs` (`update_camera` + `recenter_on_ship` with ordering);
- `hud.rs` (HUD text assembly from read-only resources; contact/dock messages
  become typed HUD state, not string mutation in `ShipControl`);
- `screenshot.rs` / `main.rs` reduced to arg parsing, plugin registration, and
  schedule wiring (< 150 lines).

**Verdict:** does not block Wave 1 tests, but W1.3 should stop adding bench code
to `main.rs` (move the existing driver into `perf_harness.rs` as a system
plugin, or defer the migration to W2.2 with a clear hand-off). Blocks a clean
W2.3 and makes W3.3 mostly a `main.rs` edit.

---

### C2. `ShipControl` mixes attitude, spawn/respawn state, and HUD flags; ship
attitude is presentation-only — **High**
*Blocks W2.1/W2.3 dock+snapshot design; W2.3's `intent.rs` alone does not fix it.*

`ShipControl` currently holds:

- `orientation: Quat` (f32, demo-side, kinematic; used both for visual
  rotation and to rotate thrust into barycentric f64);
- `spawn_position`, `spawn_velocity` (respawn policy state — physics-adjacent);
- `mouse_captured` (input/cursor state);
- `show_hud`, `show_orbit`, `message`, `message_time` (presentation/transient).

v0.2 docking needs the ship's attitude and port-frame offset inside
physics/attachment state (ADR-0006 keeps ports and attachments in f64 on
`PhysicsWorld`, and §2.2 requires capture alignment and `undock` velocity in
the carrier frame). If orientation stays in `ShipControl`, then:

- capture gating and the docked constraint have to reach back into a demo
  `Quat` (f32) for alignment, contradicting §0 ("gameplay never special-cases
  the ship");
- `save_mid_dock_roundtrip` would serialise ship attitude in a demo section
  while the attachment presupposes it; `ShipControl` also drags transient
  `message_time`/`mouse_captured` into the snapshot;
- `ShipIntent` (W2.3) will overlap with `ShipControl.orientation`/`apply_thrust`
  unless the split happens first.

**Refactor that makes v0.2 native**
- `ShipIntent` resource: only per-frame translation/rotation command inputs
  (keyboard now; gamepad/autopilot later), written by `handle_input`, read by
  the thrust system.
- `ShipState`/physics-side attitude: either add authoritative ship attitude
  (and, per ADR-0006, `angular_velocity` support) to physics/attachment state,
  or define the attachment's ship-port orientation as a carried f64 attitude
  and keep `ShipControl.orientation` as a derived presentation cache only.
- `RespawnConfig`/`ContactPolicy` resource for `spawn_position`/`spawn_velocity`
  and the "respawn behind a flag" policy — not a HUD struct field.
- `HudState` resource for `show_hud`, `show_orbit`, typed `HudMessage`, and
  timers. Cursor capture belongs to input state.

**Verdict:** does not block Wave 1, but should land **before** W2.1/W2.3; the
W2.3 `intent.rs` task is otherwise only a partial refactor.

---

### C3. `BodyVisual` scale convention hardcodes a ship special case and a magic
child scale — **High**
*Blocks W3.3 station/docking visuals; affects W3.1 LOD and W2.2 `DockPlugin`.*

`visual_scale(kind, radius)` returns `radius * 0.25` for `Kind::Ship` and full
radius otherwise, and this engine rule is duplicated in `body_render.rs`
(docs, spawn transform, sync transform) and in `main.rs` comments and tests
(`5.0 * 0.0245 * 244.8 ≈ 30 m`). The ship's collision radius is 20 m but its
rendered hull is ~5 m scaled unit marker (and the GLB child is scaled again by
`SHIP_MODEL_CHILD_SCALE`). The author of the station/dock work has to reason
about three scales to place a port marker on the hull correctly.

Related leaks in the same module:
- `Kind` alone selects mesh (`sphere_mesh` unless `Kind::Ship`) and palette;
  a procedural station body (a normal gravitating `Body`, per the plan) will
  render as another grey icosphere unless presentation metadata can override
  mesh/material/scale.
- `Kind` is a physics enum; adding `Kind::Station` for rendering would leak
  presentation into the physics contract and touch serde compatibility.

**Refactor that makes v0.2 native**
- Replace the hardcoded `visual_scale` special case with a presentation
  policy: `BodyVisual` carries the computed render scale, or a
  `BodyVisualSpec`/`VisualOverrides` resource maps `BodyId` (or content
  kind) to mesh, material, and render scale. Default scale = collision radius;
  ships/stations override explicitly.
- Derive the ship model child scale from the GLB's measured AABB and the
  overridden render scale (single `const`/function, no `5.0` literal coupled
  to `radius * 0.25`), so docking port offsets can be authored in physics
  metres and converted once.
- Make `DockPlugin`'s port marker a per-body visual attached through the same
  override seam, not a new `Kind` or a second scaling rule.

**Verdict:** not a Wave 1 blocker, but decide the presentation override seam
in W2.2 (when `DockPlugin` first needs a port visual) so W3.3 does not invent
a parallel path. LOD (W3.1) also builds on `BodyVisualAssets`; refactor before
W3.1 to avoid reworking LOD mesh tiers immediately.

---

### C4. `PhysicsState` is a bare wrapper around `PhysicsWorld`; the demo owns
stepping, contact policy, and accumulator — **High**
*Blocks clean W2.3/W3.3 integration; interacts with W1.3 instrumentation.*

`PhysicsState { pub world: PhysicsWorld }` exists so Bevy can hold a Resource
(orphan-rule wrapper). But every gameplay concern writes `state.world` via
`ResMut` in demo systems, and `step_physics` in demo owns:

- fixed `SUBSTEP`, `MAX_SUBSTEPS_PER_FRAME`, `accumulator`, warp/pause;
- per-substep `apply_thrust` then `world.step` then `respawn_on_impact`;
- `PerfStats` timing.

W1.1/W2.1 add contact/attachment state to `PhysicsWorld` and
`advance_with_contacts`. If `PhysicsState` remains a passive bag, `step_physics`
must be rewritten in W2.3 to call the new contact step, then again in W3.3 to
wire docking, and `DockPlugin` (W2.2) has to order itself around a demo-owned
stepping loop it cannot see. This is exactly the "demo special-cases the
ship" smell §0 warns about.

**Refactor that makes v0.2 native**
- Promote `PhysicsState` (or a new engine `SimulationState`/`SimulationPlugin`)
  to own stepping: accumulator, warp/pause policy resource, fixed-step loop,
  and a pre-step intent/force application hook. The physics step itself calls
  the single contact-capable advance (W1.1) with a filter/config resource.
- Engine schedule sets: `SimIntent` → `SimStep` → `OriginRecenter` →
  `SyncTransforms` → `DockVisuals`/`Camera`/`Hud` (see C5).
- Demo supplies `ShipIntent`/policy through the hook; `ContactPolicy` (respawn
  vs inelastic) is a demo resource, not code inside the loop.
- `PhysicsState` (or the sim resource) is the single snapshot owner for
  physics payload; engine snapshot sections wrap it rather than reaching into
  demo globals.

**Verdict:** Wave 1 can land physics API/tests headlessly, but W1.3's demo
bench hook is already timing the old loop and W2.2/W2.3 will rewrite it;
freeze the stepping ownership in an ADR/refactor **before W2.2** or expect
double work. Not a Wave 1 launch blocker.

---

### C5. System ordering is implicit; origin recentring is not ordered before
transform sync — **High**
*Blocks W3.1 instanced-origin rewrite and W2.2/W3.3 dock visuals; not Wave 1.*

`main.rs` inserts update systems as an unordered tuple with only a few `.after`
edges. `recenter_on_ship` has no ordering relation to `sync_body_transforms`
(though `update_camera` and `sync_ship_orientation` are `.after(sync)`), and
`reconcile_body_visuals` / `sync_body_transforms` are engine `Update` systems
with no schedule-set contract for game systems. The plan's own LOD trap says
instance buffers must be rewritten "in the same frame order as
`sync_body_transforms`"; dock port markers and capture checks must use the
same f64-to-local conversion timing. Without named sets, each new plugin adds
more ad-hoc `.after(...)` ordering and visual one-frame pops.

**Refactor that makes v0.2 native**
Define engine schedule sets (`PhysicsSim`, `OriginRecenter`,
`TransformSync`, `PresentationPostSync` or similar) in `stellar-engine` and
order `BodyRenderPlugin`, `LightingPlugin`, `DockPlugin`, LOD, camera, HUD,
and screenshot capture against them. Add an origin-jump invariance test that
runs the full presentation schedule. Ensure `recenter_on_ship` runs in
`OriginRecenter` before `sync_body_transforms`.

**Verdict:** not Wave 1; must land with W2.2/W3.1. Cheap and prevents a class
of "why did the station/ship/rocks jump for one frame" bugs.

---

### C6. `Kind::Ship` is used as an engine-level focus concept — **Medium**
*Affects W2.2/W3.3; not Wave 1.*

`lighting::sync_star_lights` scans `PhysicsState` for `Kind::Ship` to pick the
light sample point (with a camera fallback), and `body_render`/`main.rs` scan
for `Kind::Ship` in several places. Docking and station screenshots introduce
other focus targets (station, docked ship, free camera). An engine system
hardcoding "ship is the focus" prevents docking/station shots from lighting
correctly without game hacks.

**Refactor:** add a `FocusBody(BodyId)` (or `CameraFocus`) resource in the
engine, defaulting to the ship for v0.1 compatibility but settable by the demo
for station/docked views; make `sync_star_lights` and relevant render systems
read it instead of scanning for `Kind::Ship`. Keep `Kind` as physics
classification only.

**Verdict:** not Wave 1; land before W3.3 station scenes (and ideally with
W2.2 `DockPlugin`).

---

### C7. `StepConfig` defaults and softening policy are implicit — **Medium**
*Affects W1.2 snapshot roundtrip tests and W2.1 `ContactConfig`; not a launch blocker.*

`StepConfig::default()` sets `softening: 1.0` m, while the demo always
overrides it with `recommended_softening(&world) = 0.5 * min radius` (currently
10 m because the ship is the smallest body). The plan freezes `StepConfig`
fields/defaults (§5.3) and adds serde derives only. Risk: W1.2 snapshot tests
constructed with `StepConfig::default()` will pass while silently encoding a
softening 10× smaller than the demo's, and W1.1/W2.1 contact configs may
inherit the same "default is arbitrary" pattern. ADR-0006's `ContactConfig`
and attachment state also need serialisation/default policy consistent with
snapshot schema.

**Refactor:** keep the frozen `StepConfig` fields, but make the *effective*
config construction explicit: a `SimSetup`/constructor helper that derives
softening from the world (or a `PhysicsWorld::recommended_step_config()`),
and make snapshot tests use the demo-equivalent config rather than
`StepConfig::default()`. Add a test that reloaded softening equals the source
effective value. Define `ContactConfig::default()` explicitly (restitution 0,
filter policy) and document that new behaviour lives in new config types.

**Verdict:** does not block Wave 1 launch; fold into W1.2 test design and
W2.1 ADR-0006 implementation.

---

### C8. `LightingPlugin::ensure_camera_post_settings` has dual behaviour and a
heuristic override — **High**
*Will bite W3.3 screenshot scenarios (and any second camera in W2.2+); not Wave 1.*

`ensure_camera_post_settings` (lighting.rs) simultaneously:

1. **fills missing look components** (inserts `Bloom`, `Tonemapping`,
   `Exposure`, `Hdr`, `Msaa` with preset values) on every `Camera3d`; and
2. **rewrites Bevy-auto-inserted defaults using numeric heuristics**
   (`is_bevy_default_exposure` treats any `ev100` in `9.0..=10.5` as Bevy's
   default; `TonyMcMapface` and `Msaa::Sample4` are also treated as
   "Bevy default" and replaced).

`main.rs::setup` already spawns the camera with the full explicit bundle
(`Exposure 15`, `Tonemapping::AcesFitted`, `Hdr`, `Msaa::Off`, custom clear
color) with a long comment explaining which writer wins. That is two sources
of truth for the camera look, and the heuristic cannot distinguish "Bevy
default" from "a scenario camera deliberately requested EV100 9.7 or MSAA
Sample4". v0.2 adds scenario cameras/screenshot passes (`--scenario impact`,
`station`, `docked`, LOD parity pairs) and perf counters around post; a second
camera or a custom look will be silently mutated.

**Refactor that makes v0.2 native**
Pick one ownership model and encode it as components, not value sniffing:

- Add a `LightingCamera`/`PresetPost` marker component (required bundle or
  explicit `apply_lighting_post_settings` system) that the plugin configures
  once; leave unmarked cameras untouched. Demo spawns one camera with the
  marker and no duplicate bundle.
- OR make the plugin only fill *missing* components and move Bevy-default
  correction into a startup/model-owned step where the demo explicitly opts
  in. Remove `is_bevy_default_exposure`/tonemapping/MSAA heuristics (or keep
  them only behind an explicit legacy-compat flag).
- Preserve `resolve_preset`, exposure 15, ACES, bloom threshold 1.5, and the
  preset table contract (§5.5) — this is an ownership/ordering fix, not a
  lighting change.

**Verdict:** not Wave 1; refactor before W3.3 scenario cameras and before any
secondary camera in W2.2 perf/dock work. Existing headless tests in
lighting.rs will need to be updated to the new contract (not deleted).

---

### C9. `system.rs` content generation, RNG stream, and private Kepler
helpers make station insertion a hidden save-determinism change — **Medium**
*Affects W3.3/W4.3 and save determinism tests; not Wave 1/2.*

`build_pocket_system()` draws moons, asteroids, dwarfs, comets from a single
`Rng(42)` in source order. W3.3 ("station spawned as a normal gravitating
`Body`, orbit around Veyra via existing `system.rs` Kepler helpers") will touch
`system.rs`; `keplerian_to_state` and `semi_major_axis_for_period` are
private, and inserting a station draw in the middle of the RNG sequence
silently changes every later body's initial state and IDs, breaking snapshot
content-ID stability and the "deterministic rebuild" tests. The plan does
mention stable generation order for save reload, but does not reserve a
separate content seam.

**Refactor:** expose a small `content`/`system` API for station Kepler state
without touching the existing RNG stream (generate the station from an explicit
spec and a separate RNG domain, or append it after all existing draws and
document the ID ordering); make the Kepler helpers `pub(crate)`/documented
seams for W3.3; add a test that old body IDs/positions are unchanged after the
station is added. Also decide whether station/port definitions live in a
data spec (W4.3) rather than constants in `system.rs` from day one.

**Verdict:** not Wave 1/2; fix in W3.3 before any mid-dock save tests depend
on generated IDs.

---

### C10. Perf instrumentation already duplicated between demo and planned
engine plugin — **Medium**
*Affects W2.2; tree already has W1.3 work.*

`crates/stellar-demo/src/perf_harness.rs` is a demo-local `PerfStats` resource
with rolling windows, bench phases, and CSV-style table printing, while
PLAN W2.2 moves `PerfStats` into `crates/stellar-engine/src/perf.rs` and says
"replace ad-hoc timers". Because the demo copy already exists (untracked) and
main.rs already imports `perf_harness::{BenchConfig, PerfStats}`, W2.2 must
either delete/rewrite this module or risk two stats APIs with the same name
and diverging semantics. It also currently measures only the demo loop, which
C4 is about to move.

**Refactor:** treat W1.3 as a throwaway measurement scaffold with a single
migration map in `docs/perf-v0.2.md` (currently absent; see §2). Before W2.2,
make the demo `PerfStats` API match the intended engine resource shape
(`begin_frame`, `record_physics`, `record_frame`, rolling p95, force/pair
counters) so W2.2 is a move, not a redesign; move `bench_tick`/arg parsing
out of `main.rs` into the harness plugin. Do not leave two independent
percentile implementations in the tree after W2.2.

**Verdict:** W1.3 is already on disk; W2.2 should be blocked on this cleanup
or absorb it explicitly. Not a Wave 1 launch blocker, but the plan's Wave 1
deliverable `docs/perf-v0.2.md` is missing from the tree.

---

### C11. Collision/attachment state and `Remove` semantics are planned, but
`PhysicsWorld` is currently value-semantic and index-based — **Low/Medium**
*Affects W1.1/W2.1 implementation, not a launch blocker.*

`PhysicsWorld` is a `Vec<Body>` with O(N) `get`/`index_of`, no `remove/merge`,
and `next_id` private. W1.1 adds `remove/merge` and contact state; W2.1 adds
attachment state. The plan/ADR-0006 already calls this out, but the current
`reconcile_body_visuals` despawn logic keys on `BodyId` presence while
`DockPlugin` will need stable `BodyId`s across merge/remove and snapshots.
Keep `remove/merge` purely in `world.rs` and make visual reconciliation/
attachment filters derive from `BodyId` state, never indices; add the
"removed body despawns visual next frame" test alongside W1.1. This is mostly
covered by ADR-0006, flagged here so W1.1 does not return indices into
`PhysicsWorld::bodies` across steps.

**Verdict:** handled if W1.1 follows ADR-0006; no pre-Wave-1 refactor needed.

---

## 2. PLAN-v0.2 file-ownership audit vs actual tree

### 2.1 Existence of files named in the ownership tables

All **existing** files named by the plan exist:

- `stellar-physics/src/{body, collision, force, integrator, lib, world}.rs` — exist.
- `stellar-engine/src/{lib.rs, render/{mod, body_render, frame_origin, lighting, starfield}.rs}` — exist.
- `stellar-demo/src/{main.rs, system.rs, perf_harness.rs}` — `main.rs` and
  `system.rs` exist; **`perf_harness.rs` already exists (untracked)**, although
  W1.3 labels it `(new)`. `asset_tests.rs` also exists (not in the plan).
- Docs named as inputs: `PLAN.md`, `MASTER_PROMPT.md`, `requirements.md`,
  `docs/advisor-review-1.md`, `docs/lighting-spec.md`,
  `docs/verification-8.md`, `docs/demo-system.md`, `docs/assets.md`,
  `docs/research/gpu-forces.md` — exist. All ADRs 0001–0005 exist.
- **`docs/perf-v0.2.md` does not exist**, although it is in W1.3's owner-file
  column/deliverable and is already referenced by `perf_harness.rs` comments.
- All `(new)` code files (`contact.rs`, `snapshot.rs`, `perf.rs`, `dock.rs`,
  `attachment.rs`, `save.rs`, `intent.rs`, `lod.rs`, `station.rs`,
  `guidance.rs`) are absent as expected.

### 2.2 Missing owner files / ownership gaps

1. **W1.2 cannot compile as scoped without a manifest edit.** The snapshot
   task owns `crates/stellar-engine/src/{snapshot.rs(new), lib.rs}` and
   `crates/stellar-physics/src/integrator.rs`, but `stellar-engine/Cargo.toml`
   has **no `serde_json` dependency** (only `serde`), and the workspace
   dependency is plain `serde_json = "1"` without ADR-0007's claimed
   `float_roundtrip` feature. Implementing the JSON envelope and roundtrip
   tests requires editing `crates/stellar-engine/Cargo.toml` and/or root
   `Cargo.toml`; neither file is assigned to any task. This is a **Wave 1
   blocker for W1.2 as written** (or the orchestrator must assign the
   manifest change to W1.2/pre-flight).
2. **W1.3 deliverable incomplete vs tree.** `docs/perf-v0.2.md` is absent and
   `main.rs` already contains the bench instrumentation; the plan lists W1.3
   as a future task. Either W1.3 is in progress and the plan file-ownership
   table should mark `perf_harness.rs` as existing/untracked, or the baseline
   record was not written.
3. **Pre-flight ADRs already landed on disk.** `docs/adr/0006-contacts-and-attachments.md`,
   `0007-snapshot-schema.md`, `0008-perf-budget-and-lod.md` exist (untracked,
   dated 2027-01-03/04), while PLAN §4 describes ADR-0006/0007/0008 as
   contracts to freeze in pre-flight and lists only ADRs 0001–0005 as inputs.
   The plan is stale relative to the tree. One substantive error in
   ADR-0007: it claims workspace `serde_json` is enabled with
   `float_roundtrip`; the actual root manifest is `serde_json = "1"`.
4. **W1.1/W1.2 share the `stellar-physics` crate.** They do not overlap
   files (`W1.1`: `contact.rs/collision.rs/world.rs/lib.rs`; `W1.2`:
   `integrator.rs`), but both compile/test `stellar-physics` concurrently and
   W1.2 also needs a Bevy build slot for `stellar-engine`. The plan's "physics
   headless tests can run alongside; build slot 1" is workable only if the two
   agents do not share a `CARGO_TARGET_DIR` lock (use the plan's
   `/tmp/stellar-target-<task>` escape hatch or serialize).

### 2.3 Overlap check per wave

- **Wave 1:** no listed file overlap between W1.1, W1.2, W1.3. Shared files
  are only crate-level (`stellar-physics` used by W1.1+W1.2, no file overlap).
  `main.rs` is owned only by W1.3.
- **Wave 2:** no listed file overlap (physics `lib.rs` W2.1; engine
  `lib.rs`/`render/mod.rs` W2.2; demo `main.rs` W2.3). W2.3's deliverables
  depend on W1.2/W2.1 APIs, as noted in the plan.
- **Wave 3:** no listed file overlap (W3.1 engine render/perf; W3.2 physics
  collision/contact/attachment/lib; W3.3 demo main/system/station).
- **Wave 4:** no listed file overlap (W4.1 demo main/guidance; W4.2 engine
  perf/snapshot/lod/body_render; W4.3 demo system/docs).
- **Cross-wave churn** is sequential and legal per the plan, but note the
  single-owner hand-offs: `main.rs` is edited in W1.3 → W2.3 → W3.3 → W4.1
  (C1 bottleneck); `stellar-physics/src/lib.rs` in W1.1 → W2.1 → W3.2;
  `render/mod.rs` in W2.2 → W3.1; `render/lod.rs` created W3.1 → edited W4.2;
  `system.rs` W3.3 → W4.3. No shared-root-file (`Cargo.toml`) owner exists at
  all — see §2.2 item 1.

### 2.4 Other PLAN-v0.2 factual checks

- `Body`, `PhysicsWorld`, `AccelCache` already derive serde — **true**
  (`integrator.rs` `AccelCache` derives `Serialize, Deserialize`; `World`
  `next_id` is carried by its derived impl; `accel_cache` is `#[serde(skip)]`).
- `StepConfig` lacks serde derives — **true** (`#[derive(Clone, Debug)]` only).
- `PhysicsWorld` lacks `remove/merge` — **true**.
- `FrameOrigin` default recenter distance is `1e6 m` — **true**
  (`DEFAULT_RECENTER_DISTANCE_M = 1.0e6`), matching the plan's trap note.
- `docs/research/gpu-forces.md` says defer GPU force path — exists; consistent
  with plan's deferral.
- The plan's own doc-drift note is accurate as a warning (PLAN.md older
  double-single wording vs ADR-0002/f64 subtraction; `docs/assets.md` vs
  verification-8 licensing claim); not re-audited here beyond noting it is
  still unresolved prose in the inputs.
- Wording nit: §2.2 says `DockPlugin` consumes `PhysicsWorld`/`PhysicsState`;
  only `PhysicsState` is a Bevy resource (`PhysicsWorld` is the inner field),
  so W2.2 should read `Res<PhysicsState>` (or promote the wrapper per C4).
- Wording nit: "Wave 1 — 3 tasks, 3 crates" is true by crate count, but W1.2
  itself spans two crates (engine + physics) and needs the manifest edit above.

---

## 3. Recommended order before Wave 1 dispatch

1. **Fix the manifest/ownership gap** (assign `crates/stellar-engine/Cargo.toml`
   + root `serde_json float_roundtrip` to W1.2 or pre-flight). **Wave 1
   blocker.**
2. **Reconcile the plan with the working tree**: mark W1.3 `perf_harness.rs`
   as already present/uncommitted, add `docs/perf-v0.2.md` to W1.3 owner
   files/deliverables, and either commit or explicitly list ADRs 0006–0008 as
   pre-flight outputs. Correct ADR-0007's `float_roundtrip` claim.
3. **Freeze pre-Wave-2 refactor decisions** (can be W1.2/W1.3-adjacent or a
   single W2.0 task): C2 `ShipIntent`/attitude/HUD split, C4 stepping
   ownership in `PhysicsState`/`SimulationPlugin`, C5 schedule sets + origin
   ordering, C3 presentation override seam, C8 camera-post ownership. None
   block W1's headless physics/snapshot tests, but they must be settled before
   W2.2/W2.3 or contact/dock/save wiring will be rewritten in W3.
4. Keep `main.rs` off-limits to any additional feature work in W1 beyond the
   already-landed bench scaffold; move bench driver into `perf_harness.rs` so
   W2.3 starts from a thinner file.

**Bottom line:** Wave 1 is safe to launch **only after** the W1.2 manifest
ownership is added and the plan's tree-state is updated; the headless physics
work (W1.1) and baseline measurement (W1.3) can proceed, but W1.2 as written
will fail or force an unowned file edit. Cohesion work in C1–C8 is a Wave 2
gate, not a Wave 1 gate.
