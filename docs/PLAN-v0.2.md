# Stellar Engine — v0.2 Milestone Plan

- **Status:** Proposed (planning deliverable; no code changes in this document)
- **Date:** 2027-01-02
- **Baseline:** v0.1.0 shipped — flyable pocket binary system, Yoshida-4
  N-body, swept CCD, multi-star lighting, real GLB ship.
- **Inputs read:** `PLAN.md`, `MASTER_PROMPT.md`, `requirements.md`,
  `docs/advisor-review-1.md`, `docs/lighting-spec.md`, `docs/verification-8.md`,
  plus ADRs 0001–0005, `docs/demo-system.md`, `docs/assets.md`,
  `docs/research/gpu-forces.md`, and the current crate layouts.
- **Optimisation order:** (1) what unblocks the most downstream work,
  (2) what the player feels first, (3) cohesion (native seams, not bolts-on),
  (4) physics accuracy at extremes, (5) GPU use where it is actually a win,
  (6) the demo remains flyable, headless-testable and screenshot-verifiable
  after every wave.

> **Doc drift noticed while planning** (fix in a separate docs pass, not in
> this file's scope): `PLAN.md` still says "double-single frame origin" while
> ADR-0002 and `FrameOrigin::to_local` implement plain f64 subtraction; PLAN
> ground rule 1 and ADR-0001 prose still describe two crates while the
> three-crate split is implemented and ADR-0001 is Accepted; `docs/assets.md`
> says the `common_resolve.glb` ship is a non-redistributable local fixture,
> yet PLAN's v0.1.0 status and verification-8 say it ships in the release;
> `docs/demo-system.md`'s scaling table lists mass `/100 (density ×10)` while
> radius `/100` density-preserved implies mass `/1e6` (only the planets use
> density preservation; stars are deliberately compact). Correct these before
> citing them as contracts.

---

## 0. The one architectural decision v0.2 must get right first

**Make interaction a first-class, physics-owned layer: contacts, attachments
and snapshot state all flow through one f64 authoritative model in
`stellar-physics` plus thin engine adapters — gameplay never special-cases the
ship or writes `Transform`s.**

Concretely:

- `stellar-physics` gains **additive** modules `contact` (TOI advance +
  inelastic response + merge/remove) and `attachment` (dock ports, capture
  criteria, docked kinematic constraint, release velocity), both operating in
  barycentric f64 on `PhysicsWorld`.
- Docking is **an `Attachment` constraint between two ordinary bodies**, not a
  demo mode. Collision response is **the same contact solver** for ship-vs-body
  and body-vs-body. Docked pairs are simply a collision-filter class.
- Save/load serialises the **engine's simulation state** (`PhysicsWorld`,
  `StepConfig`, attachments, step/accumulator config, and typed demo sections)
  through a versioned snapshot envelope — not a pile of ad-hoc demo globals.
- Render-side LOD/instancing reads physics state through the existing
  `BodyVisual`/`FrameOrigin` path and never feeds back into physics. LOD is
  presentation-only; collision/gravity radii remain authoritative in
  `stellar-physics`.

If v0.2 gets this layering wrong — e.g. docking implemented as a demo-only
teleport-to-port script, or collision response resolving in `Transform`/local
f32 space, or save files duplicating physics state outside the engine — then
stations, landing, EVA, destruction, autopilot and online determinism all
require a rewrite. Everything below is sequenced so this layer lands before
gameplay depends on it.

---

## 1. Feature ranking (top 4 for v0.2)

| Rank | Feature | Why this rank | Unblocks |
|---|---|---|---|
| 1 | **Contact physics and response beyond respawn** (TOI-accurate advance, inelastic ship contact/slide, body-body merge, contact events) | Fixes the explicitly documented v0.1 limitation; highest downstream leverage; physics accuracy at extremes is a user priority; player notices immediately that crashes stop/slide instead of teleporting. | Docking (capture as a contact), landing/EVA, stations, destruction, autopilot |
| 2 | **Docking at a moving orbital station** (procedural station body + dock port + attachment capture/undock + relative-nav HUD) | First requirement checkbox that is genuinely user-facing after v0.1; forces moving-frame/non-inertial correctness; cohesion test for "station is just a body, docking is just a constraint". | Stations as content, landing, EVA, station assets when licensed, cargo/economy |
| 3 | **Performance gate + GPU-instanced LOD** (perf instrumentation, measured 740M budget, LOD tiers, instanced visual debris/starfield, preset-aware shadow filtering) | User cares about 60 FPS and GPU use; adding stations/assets will grow draw calls; measurement must exist *before* any optimisation and before LOD. Satisfies "utilise GPU" through rendering/instancing, which is where the GPU actually wins at N≈254. | Larger content sets, stations, visual debris, future GPU workloads |
| 4 | **Deterministic save/load** (versioned engine snapshot + typed demo sections, F5/F9 quicksave) | Requirement checkbox and cheap because `Body`/`PhysicsWorld`/`AccelCache` already derive serde; makes every later feature testable via replay/soak and makes the demo resumable. Ranked below docking because it does not unblock it, but its schema lands in Wave 1 so docking state is designed-in from day one. | Long-horizon tests, content tuning, repro of physics bugs, later autosave/launcher |

### Explicit deferrals (v0.2 will not do)

| Candidate | Decision | Reason / trigger to revisit |
|---|---|---|
| **GPU force kernel prototype** | **Deferred to v0.3+** | `docs/research/gpu-forces.md` recommendation: "Ship CPU f64 only through v0.2 … Do not add a GPU force path until a measured trigger fires." At N≈254 CPU f64 force evaluation is microseconds; WGSL has no f64 (df64 double-single needed), WebGL2 has no compute. v0.2 instead measures the trigger metrics (force-loop time share, pair-eval rate, N) in `PerfStats` and records them. Trigger: sustained force loop > 25% frame budget at a requested warp, > 2×10⁸ pair-evals/s, or N ≥ 5000. |
| **Gamepad / Xbox native support** | Deferred to v0.3 | Needs Bevy `gamepad` + gilrs platform plumbing and a full focus/navigation design; can't be tested on CI and a partial mapping would feel tacked on. v0.2 does the cheap enabling step only: refactor demo input into a `ShipIntent` resource so keyboard, gamepad and autopilot later write the same intent. |
| **Autopilot travel / full rendezvous planner** | Deferred; v0.2 ships at most an *approach-assist* (Wave 4, stretch) | Manual docking must exist and be verified first. Full intercept/travel planning depends on the `ShipIntent` seam and a stable docking target API. |
| **Day/night/seasonal cycle on worlds** | Deferred to v0.3+ | Needs planet axial rotation (~astronomical body attitude in physics), nested surface frames, atmosphere/terrain. v0.2 keeps `FrameOrigin` additive so a `FrameId`/surface frame can be layered later. |
| **Station/people asset integration** | Deferred; stations are procedural in v0.2 | `docs/assets.md`: asset licence unknown, do not redistribute. Ship GLB bundled in v0.1 must be resolved separately; no new unlicensed assets until written terms exist. Procedural station geometry exercises the same `BodyVisual`/GLB-replacement seam. |
| **Destruction, Roche-limit, fragmentation** | Deferred to v0.3 | v0.2 contact layer implements merge-with-momentum only; the `Collider`/filter API is kept extensible. |
| **Relativistic kinematics** | Still deferred | No speed cap/drag remains a hard rule; collision test suite continues at 0.99c. |
| **Lighting technique changes** (point lights, raytracing/Solari, auto-exposure, new bloom) | Out of scope | v0.2 consumes the frozen lighting preset ladder; only optimisation/caster filtering within `resolve_preset`. |

---

## 2. Feature specifications

Each feature names the **existing seam it extends** (so it feels built-in),
**acceptance criteria** (headless tests + screenshot checks), and
**physics/precision traps**.

### 2.1 Contact physics and response

**Seam**

- `stellar-physics::collision` already has `time_of_impact`, `CollisionEvent`,
  `Hit`, `earliest_impact`, `CollisionGrid`. Extend it with a new
  `contact` module exposing `advance_with_contacts(world, dt, config, filter)`
  (substep advance to earliest TOI, resolve, re-query remainder of that
  substep) and `ContactConfig` (restitution default 0, filter masks, merge
  policy).
- `PhysicsWorld` gains `remove(id)` / `merge(a, b)` (mentioned as missing in
  advisor review §4.10) with stable `BodyId` bookkeeping; `BodyId` sequence
  survives save/load.
- Engine/demo adapter: the demo's `step_physics` stops calling
  `world.step` + `respawn_on_impact` and calls the one engine/physics contact
  step. Render bears no collision logic.
- Optional ship-vs-body response policy lives in demo (`respawn` remains
  available behind a config flag for fast reset), but resolution event +
  state mutation are physics-owned.

**Acceptance**

- Headless (`cargo test -p stellar-physics`, no Bevy):
  - `impact_advances_to_toi_not_early`: ship hits a ~1e6 m planet; final state
    is at contact time/point (within solver tolerance), not one substep early.
  - `speed_invariant_contact`: equivalent geometry at relative speeds 1 m/s,
    1e4 m/s and 0.99c gives same hit/miss and TOI scaled by velocity; no
    tunnelling through two-unit radii at 0.99c.
  - `inelastic_ship_contact_slides`: head-on normal velocity removed, tangent
    component preserved, no penetration at end of step, contact event emitted
    once with normal/relative speed.
  - `grazing_and_initial_overlap`: impact parameter `R ± 1e-9 R`; initial
    overlap resolves without NaN and without exploding.
  - `multiple_contacts_in_one_step`: earliest TOI resolved first, remaining
    time integrated, later contact handled; deterministic order.
  - `body_body_merge_conserves_momentum`: mass sums, momentum conserved to
    `<1e-12` relative, barycentre preserved, absorbed id removed, survivor
    `BodyId` stable.
  - `contact_invariant_under_render_origin`: unrelated to `FrameOrigin`;
    results identical with shifted origin.
  - `contact_hysteresis`: resolved contact does not re-fire every substep
    while sliding; separation restores normal collision.
  - Existing 2-hour `stability_2h` soak stays green (no contact in nominal
    pocket solution).
- Screenshot (demo `--scenario impact` key/CLI): chase camera ~1 frame after a
  scripted low-speed impact shows the ship resting/sliding on the surface near
  the impact point with HUD contact message — visibly not the old respawn-to-
  parking-orbit behaviour. Vision-verified and recorded in
  `docs/verification-v0.2-*.md`.

**Physics/precision traps**

- Resolve only in barycentric f64 on `PhysicsWorld`; never use render-local
  `Transform`s (origin rebasing must not change outcomes).
- v0.1's `earliest_impact` predicts a chord one substep ahead. v0.2 must
  *advance to TOI* (integrate or interpolate all bodies to `t*`), then resolve,
  then finish the substep — do not keep the early-response approximation.
- Use the stable/closest-approach quadratic root; `b²−4ac` loses precision for
  grazing hits and huge relative speeds.
- Gravity curves trajectories: bound the chord sagitta `~0.5·a_rel·Δt²` to
  ≪ smallest collider radius near bodies; document the approximation where
  linear chord is used inside a substep.
- `external_accel` (thrust) is piecewise constant over the step; keep impulse
  exactly `a·dt` through the Yoshida composition. Do not change `StepConfig`
  or zero `external_accel` inside the contact loop.
- Momentum-merge is inelastic: document KE loss; do not claim energy
  conservation for merge. Ship is a test-particle gravity source only as
  already configured — contact response must not add a second self-term.
- Collision filters: decorative instanced rocks are non-physical and excluded;
  stars are surfaces; attached/docked pairs excluded.
- Keep determinism: no unordered iteration, fixed pair ordering, no
  parallel reduction in the contact loop.

### 2.2 Docking at a moving orbital station

**Seam**

- Physics `attachment` module: `DockPort` data (carrier `BodyId`, local offset
  and local frame in f64, `angular_velocity` field default zero in v0.2 but
  math supported) and `Attachment` (ship↔port, capture state). Port world
  position/velocity helpers compute `x_port = x_cm + R·offset` and
  `v_port = v_cm + ω × r` in f64.
- Engine `DockPlugin` (new `dock.rs`) mirrors existing plugin composition
  (`BodyRenderPlugin`, `LightingPlugin`): components `DockPortVisual`/`Docked`
  and systems for port marker, capture validation, HUD-facing state resource.
  It consumes `PhysicsWorld`/`PhysicsState` and the contact layer; it does not
  invent a second simulation.
- Demo station content: a procedural station spawned as a normal gravitating
  `Body` (orbit around Veyra via existing `system.rs` Kepler helpers), port
  authored in the content spec. Ship control uses `ShipIntent` (new input
  intent resource) so keyboard now, autopilot/gamepad later.
- Relative-nav HUD extends `update_hud`: range, closing speed, lateral offset,
  port alignment/ready state.

**Acceptance**

- Headless:
  - `port_state_in_moving_frame`: station in orbit; port world position and
    velocity match an independent f64 reference; with non-zero `ω`, velocity
    includes `ω × r` (test proves the field even though v0.2 stations are
    non-spinning).
  - `capture_thresholds`: dock accepted only within alignment/offset/speed
    gates (e.g. ≤ 0.5 m lateral, ≤ 1.5 m/s relative, ≤ 5° alignment, 1 s
    dwell) — reject at 2 m/s and at 2× offset; deterministic.
  - `docked_ship_fixed_in_port_frame`: over 10k substeps (including frame
    origin changes and station orbital motion) ship stays at port local zero
    within tolerance; no ship-station collision event fires while attached.
  - `undock_restores_port_frame_velocity`: inertial velocity = carrier
    velocity + point velocity; subsequent free flight matches an unconstrained
    reference within tolerance.
  - `save_mid_dock_roundtrip`: snapshot while docked, reload, continue 100
    steps → bitwise identical state (same attachment, same port).
  - `capture_no_teleport`: ship position changes continuously during capture;
    no discontinuity larger than its own per-substep motion.
- Screenshots: `--scenario station` (station visible with port marker and lit
  geometry in the existing Medium preset), `--scenario docked` (ship attached
  at port, HUD shows Docked + relative nav), `--scenario undock` (separating).
  Vision verification checks station reads as a structure, ship not
  intersecting station, HUD legible, no lighting preset regression.

**Physics/precision traps**

- Docking a ship to a body in orbit is inherently a *moving-frame* operation:
  the port frame is non-inertial because the carrier accelerates. The
  attachment constraint must be expressed relative to the carrier body's
  barycentric state per substep — never relative to a `Transform` or to
  `FrameOrigin` local coordinates.
- `FrameOrigin` may rebase at any time (demo recentres on ship every frame at
  `1e6 m`). Port/ship geometry is computed in f64 barycentric space and only
  then converted for rendering; an origin jump must not move the docked ship
  or trigger capture/undock.
- Docked ship as a full n-body body would double-count constraints and
  self-gravity (carrier-ship pair) and destabilise close approach. v0.2
  decision: while attached, the ship body is pinned (excluded from integration
  and from the carrier pair's gravity/contact); document that the carrier
  absorbs the ship's tiny momentum (test-particle approximation). Undock
  restores the exact carrier point velocity so momentum bookkeeping is
  explicit.
- Capture must not teleport: blend/hold only after gates are met; record the
  attachment offset exactly, do not snap position (or if a tiny snap is needed
  to seat the port, bound it and test continuity).
- Disable collision between the attached pair via filter mask, not by deleting
  either body (deleting breaks save/ids and HUD).
- Station spin: if added later, `ω × r` matters both for capture and for
  undock; v0.2 ships the math and test but sets `ω = 0` for stations.
- Save determinism: attachment state, port definitions, and dwell timer are
  physics/snapshot state, not demo-only fields.

### 2.3 Performance gate and GPU-instanced LOD

**Seam**

- Engine `perf.rs`: `PerfStats` resource + plugin measuring phase times
  (physics substeps wall time & count, force-eval count proxy, render
  extract/sync CPU, UI/HUD, total frame), p50/p95/max over rolling window,
  CSV/`--bench` logging. Hooks into existing schedule sets; does not change
  simulation behaviour.
- Render `lod.rs` under `stellar-engine/src/render/`: extends
  `BodyRenderPlugin`/`BodyVisual` reconciliation with 2–3 distance tiers
  (local distance computed in f64 before f32 cast), sphere mesh detail tiers,
  and visibility/caster rules. Extends `LightingQuality`/`resolve_preset`
  rules for caster filtering rather than adding a second quality system.
- Instanced visual debris: use Bevy GPU instancing (or a single
  `Mesh`+`Material` with per-instance `Transform` batching) for the ~2000
  visual-only rocks documented in `docs/demo-system.md`; they stay
  non-physical, non-colliding, origin-relative computed in f64. Existing
  procedural starfield shader remains as the GPU showcase and is not
  downgraded.

**Acceptance**

- Headless:
  - Pure LOD selection tests (thresholds, hysteresis, tier chosen from
    distance given f64 origin) with `MinimalPlugins`.
  - `lod_does_not_change_physics`: body count, radii, masses and one 100-step
    integration bitwise identical with LOD on/off (LOD only tags
    visuals/entities).
  - `visual_debris_stays_non_physical`: instanced rocks absent from
    `PhysicsWorld` and from collision queries; documented in demo spec.
  - `preset_aware_casters`: LOD-filtered casters still obey Medium=1 dominant
    caster / WebGL2=1 cascade from existing preset tests.
  - Perf accumulation unit tests (fake timings produce expected p95, reset,
    zero-substep frames).
  - Perf regression guard: a headless benchmark (`--bench` or `#[ignore]`
    bench) records physics-step ms for 254 bodies; budget is checked in
    `--bench` output, not a flaky CI assertion.
- Measurement/visual acceptance:
  - Baseline measured **before** any optimisation (Wave 1) and after each
    optimisation wave on the local AMD Radeon 740M at 1920×1080 Vulkan,
    release profile, vsync off, 10 s runs, scenes A (spawn), B (close-up
    planet), C (binary+station). Report p50/p95/max and per-phase breakdown in
    `docs/perf-v0.2.md`.
  - Screenshot parity at Medium and Low: LOD switches must not produce visible
    popping in the standard screenshot scenes; planets/stars/ship/HUD remain
    correct; vision verification checks no regressions vs verification-8.

**Trap list**

- **LOD vs collision radii**: visual mesh detail/scale is presentation; never
  derive collider radius, gravity radius or `Body.radius` from LOD. The
  engineering answer to "the rock looked close but didn't hit" is: decorative
  instanced rocks are explicitly non-physical and kept out of navigable space.
- **f32 local precision**: tier selection uses f64 distance to origin before
  casting; don't compare squared distances computed from f32 `Transform`s at
  system scale.
- **Shadow casters and presets**: LOD may *remove* casters on Low/Medium
  according to the frozen table; it must not add shadow-casting lights or
  bypass `resolve_preset`, or lighting-spec screenshot contracts break.
- **Instancing and origin rebasing**: instance buffers must be rewritten when
  `FrameOrigin` recentres (same frame order as `sync_body_transforms`) or
  rocks visibly jump/pop. Delta-time-independent, deterministic seed.
- **Measuring the right thing**: vsync off, release profile, report p95 not
  just average; separate warp-1 physics from warp-1000 substep spikes; do not
  optimise before the baseline table exists.
- **WebGL2**: no compute, 1 cascade, keep LOD/instancing within WebGL2 limits;
  verify wasm build still compiles/serves.

### 2.4 Deterministic save/load

**Seam**

- Engine `snapshot.rs`: versioned envelope `{ schema: 1, engine: ..., sections:
  {...} }`; a `SnapshotSection` trait/registry keyed by name so games plug in
  state without engine knowing demo types. Engine-owned payload:
  `PhysicsWorld`, `StepConfig`, `AccelCache` (or cleared on load), attachments,
  step accumulator/time-warp state, current origin focus policy (recompute
  presentation from state).
- `stellar-physics`: add `Serialize, Deserialize` derive to `StepConfig`
  (additive; no field changes) and ensure `BodyId` counter/`next_id` is
  serialized with `PhysicsWorld`; attachment state is serde with
  `#[serde(default)]` so older snapshots remain readable.
- Demo registers its section: `ShipControl`/`ShipIntent`, `SimConfig`, HUD
  toggles, station/port content IDs (system generated from fixed seed/spec so
  only state, not geometry, needs saving, but save seed/spec version too).
  F5/F9 quicksave to a local path; on wasm, disable or use a clearly labelled
  storage stub in v0.2.
- Engine does not depend on demo types; sections are registered by the game.

**Acceptance**

- Headless:
  - `snapshot_roundtrip_bitwise`: save → load at state `S`; every `Body`
    position/velocity/mass/radius/external_accel and world ID counter are
    bitwise equal (JSON f64 round-trip via serde_json verified; if any field
    doesn't round-trip bitwise, switch codec or prove exact).
  - `replay_determinism`: from snapshot, run 1000 fixed substeps; separately
    reload snapshot and run 1000 substeps → bitwise identical positions and
    velocities. Repeat mid-dock and immediately after a contact event.
  - `ids_stable_across_save`: added/merged bodies, `next_id` continues without
    collision after load; `get(id)` works for all saved bodies.
  - `version_mismatch_is_error_not_panic`: unsupported schema/unknown required
    section returns a clear error; unknown optional sections ignored.
  - `mid_warp_and_paused_roundtrip`: accumulator, warp and pause state restore
    exactly; physics continues deterministically.
  - `origin_is_presentation_only`: save with origin at A, load with origin at
    B, physics state and 100-step future identical.
- Screenshot checks: quicksave, fly for a few seconds, quickload → frame
  matches a reference capture (ship attitude/position, docked station state,
  HUD mode); verified in `docs/verification-v0.2-*.md`. Include a "saved
  while docked, loaded docked" scene.

**Physics/precision traps**

- **"Deterministic" means bitwise for the same binary/arch**, not cross-
  platform: `serde_json` shortest-f64 round-trip should be exact; test it
  rather than assume. Yoshida weights are precomputed literals (no `powf` in
  the hot loop) — keep it that way; no platform-dependent transcendentals or
  HashMap iteration order in stepping/contact ordering.
- Serialize *authoritative* f64 state; never serialize `Transform`/render-local
  coordinates and reconstruct physics from them.
- `external_accel` is input, not state: on load, clear/restore per input
  policy; don't resume with a stale thrust impulse from the save instant.
- Snapshot must include attachments/dock state, port definitions/IDs, dwell
  timers, `StepConfig` (integrator + softening), `SimConfig` accumulator/warp,
  and the content spec version/seed. If a station is generated at load, its
  `BodyId`s must match saved IDs (stable generation order).
- Save while an impact/contact event is pending or mid-TOI resolution must be
  avoided or defined at a substep boundary; quicksave only between substeps.
- Interpolation state (render) is presentation; recompute on load, don't save
  f32 transforms.
- File I/O stays in demo (engine owns codec/types, not paths/permissions).

---

## 3. Performance budget and measurement plan (AMD Radeon 740M)

Applies to native Vulkan, 1920×1080, release build (`opt-level = 3`, thin LTO),
vsync off, 10 s runs (plus 2 s warm-up), scenes A/B/C, logging p50, p95, max
and 1%-low. Medium is the native default preset; Low is the ≥120 fps
fallback; High is not budgeted on the 740M.

| Phase | Medium budget (p95) | Low budget (p95) | Measurement |
|---|---|---|---|
| Physics: substeps + force/contact | ≤ 2.0 ms at warp 1 (254 bodies; 1 s substep) | ≤ 2.0 ms | Wall time around the substep loop; also log substep count and force-eval count (3/step). Report warp 10/100/1000 separately with cap/warning. |
| Render CPU: extract + transform/origin sync + LOD update + UI | ≤ 1.5 ms | ≤ 1.0 ms | System timing in schedule sets; validate before/after LOD. |
| Render GPU: opaque/instanced/shadow passes | ≤ 11.0 ms | ≤ 4.5 ms | Bevy render diagnostics / GPU timestamp queries if available; otherwise total-minus-CPU delta documented. Track shadow map size and caster count from resolved preset. |
| Post: bloom + ACES tonemap + HDR target | ≤ 2.0 ms | ≤ 1.5 ms | Same GPU timing or toggle-off delta (documented approximation). |
| UI/HUD + misc happy path | ≤ 0.6 ms | ≤ 0.5 ms | CPU + GPU UI pass delta. |
| **Total frame** | **≤ 16.6 ms (60 FPS)** | **≤ 8.3 ms (120 FPS)** | Vsync-off frame time; acceptance also requires no regular >33 ms hitches at warp 1. |
| GPU memory | ≤ ~150 MB, shadow maps ≤ 8 MB Medium | lower | Log adapter/memory diagnostics during benchmark. |

Warp spikes: at warp 1000 the demo may run up to 8000 substeps/frame; the
budget does not promise 60 FPS there. It must, however, never silently spiral:
`PerfStats` records substeps/frame and the HUD/bench log warns when the
substep cap is hit; a deterministic substep budget policy is documented (clamp
warp or drop backlog is surfaced, matching existing accumulator drop).

**Measurement plan**

1. **Baseline first (Wave 1):** timing instrumentation in the demo before any
   optimisation; record baseline table, screenshot scene commands and hardware
   quirk notes (VSync, compositor, resolution scaling) in
   `docs/perf-v0.2.md`.
2. **Engine PerfStats (Wave 2):** replace ad-hoc timers with the reusable
   `PerfStats` plugin and `--bench` CSV mode; keep headless unit tests for the
   stats math.
3. **After each optimisation (Waves 3–4):** re-run identical scenes, record
   delta per phase, and attach one "after" screenshot per preset to the
   verification doc. Regressions above 10% in any phase block sign-off unless
   documented.
4. **Headless physics budget check:** benchmark/`#[ignore]` test reports
   substep ms for the real 254-body system; CI does not gate on absolute ms
   (shared runners), release checklist does on the 740M.
5. **GPU trigger log:** `PerfStats` records the `docs/research/gpu-forces.md`
   trigger metrics (force-loop share, pair-evals/s, N) in the benchmark output
   for the v0.3 decision, even though no GPU force path is built in v0.2.

---

## 4. Concurrency reality and wave plan

Constraints: shared API key caps at 4 parallel requests; run **≤ 3 concurrent
agents**; each wave ≤ 3 independent tasks with **non-overlapping files**; only
**one Bevy-heavy build at a time** (physics headless tests can run alongside;
coordinate the build slot via orchestrator; `CARGO_TARGET_DIR=/tmp/stellar-
target-<task>` if lock contention, or serialize builds). Every wave ends with
a green `cargo test -p stellar-physics`, `cargo check/test` for touched
crates, a flyable demo run, and screenshots captured when visual changes land.

### Pre-flight (orchestrator, no worker slot)

Freeze contracts in docs before dispatching Wave 1: ADR-0006 (contacts,
attachments, collision filters), ADR-0007 (snapshot schema/determinism),
ADR-0008 (perf budget & LOD rules); update `PLAN.md` drift noted above;
confirm `requirements.md` tick policy (tick only after tests + screenshot).
No code edits concurrent with this.

### Wave 1 — Foundations and baseline (3 tasks, 3 crates)

| Task | Owner files (non-overlapping) | Deliverable | Build slot |
|---|---|---|---|
| **W1.1** Contact core | `crates/stellar-physics/src/{contact.rs(new), collision.rs, world.rs, lib.rs}` | TOI advance loop, inelastic response, merge/remove, filters, headless tests §2.1 | fast headless |
| **W1.2** Snapshot schema | `crates/stellar-engine/src/{snapshot.rs(new), lib.rs}`; `crates/stellar-physics/src/integrator.rs` (add serde derive only) | Versioned envelope, `SnapshotSection` trait, roundtrip/replay tests §2.4 | headless engine test (Bevy compile — build slot 1) |
| **W1.3** Perf baseline | `crates/stellar-demo/src/{main.rs, perf_harness.rs(new)}`; `docs/perf-v0.2.md` | Baseline instrumentation + 740M before-table + screenshot scene flags scaffold | Bevy build slot 2 (serialize after 1.2 if needed) |

Exit gate: physics tests green; snapshot roundtrip green; baseline numbers and
before-screenshots recorded; demo still flyable.

### Wave 2 — Physics and demo integration (3 tasks, 3 crates)

| Task | Owner files | Deliverable |
|---|---|---|
| **W2.1** Dock math + physics hardening | `crates/stellar-physics/src/{attachment.rs(new), contact.rs, world.rs, lib.rs}` | Port frame/velocity, capture/dwell, attachment constraint, undock, filter masks, edge-case tests §2.2 |
| **W2.2** Engine adapters | `crates/stellar-engine/src/{perf.rs(new), dock.rs(new), snapshot.rs, lib.rs, render/mod.rs}` | `PerfStats` plugin + `--bench` plumbing API; `DockPlugin` components/systems; snapshot codec polish/load |
| **W2.3** Demo integration | `crates/stellar-demo/src/{main.rs, save.rs(new), intent.rs(new)}` | Wire contact response into `step_physics` (respawn optional flag); F5/F9 save/load demo section; `ShipIntent` input refactor; HUD contact message; record verification |

Build note: W2.2 and W2.3 are both Bevy-heavy; W2.3 edits against APIs
already landed in Wave 1 (snapshot) and W2.1 (physics), not W2.2, so its build
slot can run after W2.2's first `cargo check`. Exit gate: demo stops/slides on
impact, quicksave/load works, tests green.

### Wave 3 — Dock content, LOD, validation (3 tasks, 3 crates)

| Task | Owner files | Deliverable |
|---|---|---|
| **W3.1** Engine LOD/instancing | `crates/stellar-engine/src/{render/lod.rs(new), render/body_render.rs, render/starfield.rs, render/mod.rs, perf.rs}` | LOD tiers, instanced decorative rocks, preset-aware caster filtering, perf tests; no physics changes |
| **W3.2** Physics extreme/soak suite | `crates/stellar-physics/src/{collision.rs, contact.rs, attachment.rs, lib.rs}` (tests/fixes only) | 0.99c/1e-6c contact matrix, curved-gravity approach bound, moving-frame dock soak, merge/determinism fuzz, softened-close-encounter consistency |
| **W3.3** Station + docking in demo | `crates/stellar-demo/src/{main.rs, station.rs(new), system.rs (station orbit helper only)}` | Procedural station body, wiring `DockPlugin`, relative-nav HUD, capture/undock, screenshot scenarios `station`/`docked`/`undock`, save mid-dock check |

Exit gate: fly to station, dock/undock by hand, screenshots vision-verified;
LOD before/after perf table; no physics regressions.

### Wave 4 — Assist, perf pass, release hardening (2–3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W4.1** Demo approach assist + final scenes | `crates/stellar-demo/src/{main.rs, guidance.rs(new)}` | Stretch: manual `ShipIntent`-driven rendezvous/dock approach assist (pure f64 guidance with unit tests); final soak + screenshots; perf re-measure |
| **W4.2** Engine perf/save polish | `crates/stellar-engine/src/{perf.rs, snapshot.rs, render/lod.rs, render/body_render.rs}` | Tune LOD/shadows against measured breakdown, save migration/error UX, docs/ADRs update; no API breaks |
| **W4.3** (optional, only if W4.1/W4.2 finish early) | `crates/stellar-demo/src/system.rs`, `docs/demo-system.md` | Move station/orbit constants into data file/spec if not already; update demo content spec |

Exit gate: v0.2 budget met or documented deviation; `docs/verification-v0.2-*.md`
screenshots verified; release checklist (all 4 targets build, tests pass,
`Cargo.lock` committed) then tag v0.2.0 per `docs/releases.md`.

Concurrency rules for every wave:

- No task edits another task's listed files; shared root files
  (`Cargo.toml`, `engine/src/lib.rs`, `main.rs`) have exactly one owner per
  wave. If a new module needs a declaration, the task that owns that crate's
  `lib.rs`/`mod.rs` adds it in the same wave, or the module is self-contained
  inside the owning task's files.
- Physics tasks are headless and may run in parallel; Bevy builds serialize.
- Each task finishes with its own tests + a short status note; orchestrator
  merges/reviews before next wave and is the only one running screenshot
  verification with the vision advisor.

---

## 5. What must NOT change in v0.2 (stable contracts)

Freeze these; v0.2 work is additive behind them. Breaking any of these is a
v0.3 architectural change with a new ADR.

1. **`stellar-physics` crate boundary.** No Bevy, wgpu, filesystem, ECS or
   asset dependencies; std + glam + serde + thiserror only; CI dependency
   check `cargo tree -p stellar-physics` stays Bevy-free. No demo types or
   content leak into engine/physics.
2. **Authoritative state and SI f64 contract.** Barycentric f64 positions/
   velocities/masses in metres/kg/seconds; `Vec3d` alias; `G`, `C` constants;
   no speed limit, drag or terminal velocity. Contacts/attachments resolve in
   f64 physics space, never f32 `Transform` space.
3. **`StepConfig` and integrator semantics.** Fields (`integrator`,
   `softening`) and defaults unchanged; Yoshida-4 weights/order, 3-force-eval
   stepping, impulse `a·dt` and softening meaning unchanged. New behaviour
   goes in new config types (`ContactConfig`, attachment data), not new
   required fields. `Body`/`PhysicsWorld` serde field compatibility preserved
   (add `serde(default)` only if truly additive; no renames/removals).
4. **`FrameOrigin`.** Resource semantics and methods (`new`, `to_local`,
   `from_local`, `recenter_around`, `maybe_recenter_around`,
   `DEFAULT_RECENTER_DISTANCE_M`) unchanged; origin is presentation-only,
   never fed back to physics; no nested `FrameId` refactor in v0.2 (future
   additive layering only).
5. **Lighting preset system.** `LightingPlugin`, `LightingQuality`,
   `LightingPlatformCaps`, `ResolvedLighting`, `resolve_preset`,
   `StarLightProfile(s)`, `sync_star_lights` f64 direction path, EV100 15
   exposure, ACES fitted, bloom threshold 1.5, and the Low/Medium/High table
   (Medium 1 dominant caster / 1024 / 2 cascades native, 1 on wasm; no point
   lights, no RT, no AutoExposure). Perf/LOD may filter casters within the
   resolved preset; it may not invent a parallel lighting/settings path.
6. **Shared physics API surface.** Existing signatures/semantics of
   `time_of_impact`, `earliest_impact`, `CollisionEvent`, `Hit`,
   `CollisionGrid`, `step_yoshida4*`, `compute_accelerations`,
   `potential_energy`, `Body::new`, `PhysicsWorld::{add,get,get_mut,index_of,
   centre_of_mass,step}` remain source-compatible; new contact/attachment APIs
   are additive. Existing re-exports in `stellar_engine` keep working.
7. **Demo/engine split and release pipeline.** Engine never depends on demo;
   demo content stays in demo; four-platform CI/release artifacts and
   `Cargo.lock` policy unchanged; demo remains flyable at every merged wave.

---

## 6. Verification artifacts per wave

- Headless test logs: `cargo test -p stellar-physics`, engine snapshot/perf/
  dock tests, demo tests.
- Screenshots via demo `--scenario <name> --screenshot <path>`:
  - Wave 1: baseline performance scenes (A/B) and pre-change capture.
  - Wave 2: impact response frame (`impact`), post-load frame.
  - Wave 3: `station`, `docked`, `undock`; LOD Medium/Low parity pair.
  - Wave 4: final scenes + before/after perf table in `docs/perf-v0.2.md`.
- Each screenshot checked by the vision advisor and written to
  `docs/verification-v0.2-*.md` before ticking any `requirements.md` box
  (target boxes: collision response is an internal improvement; docking with
  vessels/stations partial; save game system; LOD support; 60 FPS claim is
  recorded honestly as "60 FPS on local 740M at Medium" until RTX-class
  hardware is measured).
