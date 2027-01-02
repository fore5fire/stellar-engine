# NPC runtime integration

**Status:** Research specification / implementation contract; no code changed.
**Parent brief:** `docs/research/npc-behaviours.md`.
**Inputs read:** `crates/stellar-demo/src/npc.rs`, `intent.rs`, `main.rs`,
`save.rs`, `crates/stellar-physics/src/{body,world,contact,attachment,attitude}.rs`,
`docs/research/{autopilot,gamepad,determinism}.md`, and ADR-0006/0007/0008.

## 0. Current state and scope

`crates/stellar-demo/src/npc.rs` is a pure, event-driven behaviour core. It
provides `NpcController`, `NpcState`, `NpcConfig`, mission definitions and
runtime records, priority selector transitions, integer dwells, and per-NPC
xorshift64* state. `NpcController::step` returns an inspectable `NpcDecision`;
it deliberately does not read a `PhysicsWorld`, produce a `ShipIntent`, or
integrate a ship. `main.rs` declares `mod npc`, but the demo does not yet own
an NPC runtime, spawn NPCs, or connect decisions to physics.

The current flight path is single-player and frame-scoped: one `ShipIntent`
resource, one `ShipControl::orientation`, and `apply_thrust` selecting the
first `Kind::Ship`. Those assumptions must be generalised before NPC runtime
integration. This document specifies that integration; it does not claim the
required wiring exists.

## 1. Runtime invariants

1. An NPC is an ordinary `Kind::Ship` `Body` in `PhysicsWorld`. It uses the
   same Yoshida-4 integration, contact response, collision rules, and
   ADR-0006 capture/attachment/undock path as the player. There is no NPC
   teleport, velocity overwrite, gravity exemption, or physics cull.
2. The player and each NPC have explicit stable `BodyId` roles. `Kind::Ship`
   alone must not be used to find “the” player after a second ship exists.
   The single-ship collision-filter assumption and first-ship lookup are
   integration blockers, not NPC behaviour tuning.
3. Authoritative NPC state is keyed by `BodyId` in a `BTreeMap`. Body insertion
   order, event order, and all other iteration that affects simulation are
   fixed. ECS entity order, render order, names, and hash order are not
   simulation inputs.
4. Every ship receives exactly one selected flight intent per physics
   substep. Producers are never blended. Physics receives only the selected
   ship's `external_accel`; AI never writes another physics field directly.
5. Interest management changes decision frequency, perception freshness, and
   planning cost only. Every body remains in gravity, contacts, attachments,
   and snapshots at every tier.
6. NPC decisions use the integer physics `step_count`, authoritative f64
   state, fixed event sequences, and per-NPC seeded integer RNG state. Render
   time, wall time, frame count, camera, HUD, and device state are excluded.

## 2. Proposed module layout

Keep the existing pure core in `npc.rs`; add siblings rather than moving its
public types as part of the runtime change.

```text
crates/stellar-demo/src/
  npc.rs                 existing selector, mission FSMs, NpcState/NpcDecision
  npc_runtime.rs         BTreeMap<BodyId, NpcRecord>, spawn/command/event queues,
                         fixed-substep orchestration
  npc_interest.rs        interest tiers, hysteresis, decision phases, plan budget
  npc_intent.rs          guidance adapter, per-ship arbiter, attitude/thrust conversion
  npc_snapshot.rs        versioned snapshot codec, validation, migration
  intent.rs              generalised per-ship intent store and thrust consumer
  main.rs                startup spawn and fixed-substep schedule wiring
crates/stellar-demo/tests/
  npc_runtime.rs         headless spawning, arbitration, mission, replay tests
crates/stellar-demo/tests/
  npc_interest.rs        tier and deterministic scheduling tests
```

`npc_runtime.rs` owns the runtime wrapper:

```rust
struct NpcRecord {
    controller: NpcController,
    interest: InterestState,
    plan: Option<NpcPlan>,
    pending_events: Vec<SimEvent>,
}

struct NpcRuntime {
    records: BTreeMap<BodyId, NpcRecord>,
    focus: BodyId,                 // player BodyId, not camera or FrameOrigin
    commands: VecDeque<NpcCommand>,
    next_command_seq: u64,
    config: InterestConfig,
}
```

The pure behaviour core remains Bevy-free. `npc_intent.rs` is the only
adapter that translates a `NpcDecision` plus a live mission target into a
flight command. Generic guidance primitives remain in the existing guidance
/ physics layers; the demo owns NPC content, cargo, mission configuration,
and snapshot presentation data. No engine module may depend on demo types.

## 3. Spawning and lifecycle

### 3.1 Spawn specification

An `NpcSpawnSpec` is content, not an ECS bundle:

```text
content_id, name, faction, mass_kg, radius_m,
initial position/velocity or orbital elements around an anchor,
NpcConfig (including optional MissionDefinition),
interest overrides, and spawn sequence
```

Initial positions and velocities are finite barycentric f64 values. Mass and
radius are finite and positive. Mission anchors, routes, leads, ports, and
other `BodyId` references are validated after the initial body set is built;
a dangling reference is a content error, not a later random retry.

### 3.2 Deterministic spawn boundary

1. Queue spawn commands at a substep boundary. Process them in command
   sequence order; initial content spawns use their authored sequence.
2. Allocate each ship with `PhysicsWorld::add` in that fixed order, normally
   with `BodyId(0)` so `next_id` allocates monotonically. Persist the returned
   IDs. Never allocate IDs from ECS entities or render reconciliation.
3. Add the `Body` with `Kind::Ship`, then create `NpcController::with_config`
   using the returned ID and a deterministic content/master seed. For the
   current core, its `derive_rng_seed(master_seed, ship_id)` is the seed
   contract; the master seed and content-spec version must be saved. Changing
   that derivation later is a content/snapshot migration, not a runtime choice.
4. Initialise attitude once through the single ship-attitude store. Create the
   runtime record, interest state, and initial mission runtime together. Do
   not spawn a second controller during render/visual reconciliation.
5. Apply the first intent only at the next fixed substep boundary. A spawn is
   not a teleport during an integrator step and is not allowed to invalidate a
   contact trial.

The same procedure handles runtime spawns: the spawn command and its sequence
are replay input. On removal or destruction, remove the corresponding
controller, interest state, plan, pending events, and intent entry in
`BodyId` order; `next_id` is never reused. Target disappearance generates the
appropriate safety/target-lost event rather than leaving a stale target.

### 3.3 Load is not respawn

A snapshot restores world bodies and NPC records by `BodyId`; it does not run
the content spawner again. Validate a one-to-one mapping between saved NPC
records and the intended NPC ship bodies, valid mission references, sorted
unique IDs, nonzero RNG state, and valid content version. A missing NPC
section in an old save loads as an empty NPC runtime. A corrupt section is an
error and leaves both world and NPC state untouched.

## 4. Fixed-substep pipeline

Let `s = world.step_count` be the index of the upcoming substep. The frame
accumulator may decide how many times this pipeline runs, but may not become
an NPC input.

```text
for each upcoming substep s:
  1. At the pre-step boundary, apply queued spawn/mission/undock commands in
     sequence order.
  2. Consume events queued from the preceding completed substep in their
     recorded order, even for low-interest NPCs.
  3. Update interest membership in BodyId order. Run selector/perception/
     planning only for due decision ticks or event wake-ups.
  4. Resolve each ship's guidance and exactly one arbitration winner in
     BodyId order. Non-decision NPCs use their cached decision/plan or zero
     coast intent; no stale nonzero burn is repeated accidentally.
  5. Convert the selected intent using that ship's orientation, always assign
     external_accel (including zero), and advance controlled attitude exactly
     once for dt by its single owner.
  6. Call advance_with_contacts once for the whole world. Do not run a separate
     NPC integrator or contact pass.
  7. Collect physics/attachment events in deterministic order and queue them
     for step s+1. Update performance counters and reach a valid snapshot
     boundary.
```

The orientation used for a substep's thrust and the attitude update must have
one explicitly documented order. Do not also advance a controlled ship through
`PhysicsWorld::advance_attitudes`; the current constant-spin attitude model is
not a second controller. Human producers remain frame-sampled. NPC guidance
is evaluated against the live world at each substep for which guidance is
active, never against a frame-frozen target state.

## 5. Interest management

### 5.1 Authority and focus

Interest is focused on the saved player `BodyId`. It is never based on the
camera, `FrameOrigin`, f32 presentation transforms, or which NPC is visible.
Tier membership and overrides are authoritative AI state and are snapshot
serialised.

| Tier | Membership | Decision work | Between decisions |
|---|---|---|---|
| 0 Full | Within `R0` of focus, or escorting/engaging focus, or docked at focus's station | Every substep; fresh perception and intercept prediction | Closed-loop guidance as required |
| 1 Active | Within `R1` of focus or its current mission target | Every 5 substeps; cached perception; PD only | Execute cached plan/guidance; no new Lambert solve except scheduled budget |
| 2 Cruise | Mission in progress, otherwise outside Tier 1 | Every 30 substeps, plan expiry/burn window, or sim event | Precomputed burn window only; otherwise zero intent and gravity coast |
| 3 Parked | Mission complete and awaiting dispatch | Event-only | Zero intent; pinned or naturally stable orbit |

`R0`, `R1`, and exact intervals are configuration placeholders until measured
against playability and the physics budget. Relevance overrides can promote a
ship immediately. Demotion requires distance above `1.25 * R` for `N`
consecutive substeps; promotion uses `< R`. Thus a ship held at `1.1 * R`
does not flap tiers. Tier transitions are recorded with integer step counts.

### 5.2 Staggering and budgets

Each record has an integer `decision_phase`, derived from its stable `BodyId`
without a hash of wall time. A due tick satisfies:

```text
(step_count + decision_phase) % decision_interval == 0
```

Lambert work is taken from a deterministic pending queue in `BodyId` order,
with at most `K = 2` solves per substep by default. Excess work remains queued;
it is never dropped. A deferred ship coasts on its last valid plan. Events
from contact, capture, undock, merge/destruction, separation, and target loss
wake even Tier-3 records, but wake-up does not make their bodies special in
physics.

Start with naive perception scans in fixed body order. A spatial grid is an
AI-only optimisation only after measurement shows it is needed; if added, its
construction and candidate order must also be deterministic. It must never
feed physics or rendering authority.

## 6. ShipIntent arbitration

### 6.1 Per-ship store and authority

Replace the single flight-intent owner with a deterministic table:

```rust
type ShipIntents = BTreeMap<BodyId, ShipIntent>;
```

The player may keep a named alias for HUD/debug, but physics does not infer a
ship from map order. Generalise the thrust consumer to accept `ship_id`, the
selected intent, and that ship's orientation. Always assign `external_accel`,
including an explicit zero for `None`, docked, parked, or no-intent states.

The arbiter is a pure function of ship state, human authority flags, NPC
decision, autopilot state, config, and `step_count`. It returns one winner and
its source. Priority is:

1. **Safety/Abort** for any ship. It remains latched through its required hold
   and clear dwell; lower producers cannot take over in the same transition.
2. **Human override**, player only. Nonzero human flight input cancels full
   autopilot immediately and latches disengagement until explicit re-arm.
   Human input has no authority over an NPC.
3. **Autopilot/assist**, player only, where that mode is active.
4. **NPC behaviour** for an NPC: `Safety > Flee > Combat > Mission > Hold`.
   The safety latch is already the top selector branch; the behaviour core's
   `NpcDecision` supplies the selected branch and target reference.
5. **None**: zero thrust and zero attitude command.

Only producers within the same selected human device source may use the
existing `ShipIntent::merge` rules. Human, autopilot, assist, and NPC intent
vectors are never added, averaged, or clamped together. Warp, pause, HUD, and
orbit edges are global player commands, not flight authority, and NPCs never
emit them. `IntentSource` is diagnostic only; an NPC source may be added for
debugging.

### 6.2 Guidance adapter and attitude

`NpcDecision` is not itself a `ShipIntent`. `npc_intent.rs` resolves the
branch's actual desired state: patrol phase intercept, trade dock/transfer
target, escort LVLH slot, flee escape point, combat intercept/standoff, or
abort/hold state. The target `BodyId` alone is insufficient for those leaves.
All leaves reuse the shared PD + gravity-compensation, braking cap, intercept
prediction, and docking FSM rather than introducing NPC-specific physics.

Guidance produces a world-frame acceleration and desired attitude. Convert
 acceleration to ship-local coordinates with the ship's inverse orientation,
divide by `THRUST` (and boost when authorised), clamp length to one, and apply
the misalignment scaling. Attitude rates are integrated once per substep by
the same per-ship consumer; no NPC uses the player's `Quat` or frame clock.

**Representation prerequisite:** the existing `ShipIntent` uses f32 `Vec3`
fields and frame-scoped, real-time attitude rates. That is not sufficient for
bitwise autonomous f64 guidance. Generalise the logical `ShipIntent` seam to
an f64/substep representation, or use a lossless f64 substep DTO at the arbiter
and convert only at the existing consumer boundary. The selected representation
must be the same one used by replay; an f32 human-frame value must never become
an authoritative NPC intent.

## 7. Mission assignment and continuation

### 7.1 Assignment sources

A mission is assigned only by:

- the spawn spec's `NpcConfig.mission`;
- an explicit, sequenced `AssignMission` command at a substep boundary; or
- a deterministic mission dispatcher using a fixed ordered assignment list.

There is one active mission per NPC. Assignment validates the mission kind and
all referenced IDs before replacing state. Reassignment is an explicit command
and starts a fresh runtime; preemption, tier changes, and load do not constitute
reassignment. Player-initiated orders remain out of scope until hailing and a
command-log slot exist.

`Patrol`, `Trade`, and `Escort` use their existing `MissionDefinition` and
`MissionRuntime` shapes. Patrol stores anchor, phase count, phase index, and
integer scan dwell, not fixed Cartesian waypoints. Trade stores its ordered
route, integer cargo, route index, and integer dwell. Escort stores its lead and
lead-lost timer; formation guidance resolves a live LVLH offset.

### 7.2 Preemption and completion

- `Safety`, `Flee`, and `Combat` preempt mission execution according to the
  existing priority table. Lower-priority mission events are not consumed while
  a higher-priority branch is active, except the latched `MissionComplete`.
- Mission route, phase index, cargo, and other progress survive preemption.
  On resume, execution restarts at the mission's safe initial leaf (`Orbit`,
  `SelectDestination`, or `FormUp`), never at a stale `Capture`, `Transfer`, or
  `Engage` state.
- Flee/combat de-escalation requires the configured integer dwell and a fresh
  assess/detect cycle. Safety clear similarly has its observable hold step.
- Mission completion latches and falls back to `Hold`; it does not silently
  invent another mission. A dispatcher may issue a new assignment only as a
  deterministic command.
- Trade destination selection uses the NPC's own RNG over the fixed eligible
  route list, with fixed-order tie breaking. Dock/load/unload/undock transitions
  use physics events and integer dwells; cargo changes exactly once per dwell.
  Undock separation velocity comes from ADR-0006 physics.
- Flee and combat are tactical branches, not persistent mission assignments.
  Weapons, damage, fuel, and economy-driven routing are not implied by this
  runtime.

## 8. Determinism and snapshots

The required contract is:

```text
intent = f(world, ship_id, npc_state, config, step_count, pending_sim_events)
```

Evaluation uses authoritative f64 state, `BTreeMap`/`BodyId` order, a total
event order, and the per-NPC xorshift64* word stored in snapshot state. RNG
draws occur only at defined decision points in fixed order. No `Time`, wall
clock, `HashMap` iteration, f32/`FrameOrigin`, camera, HUD, device state, or
unseeded RNG may affect the result. Timers, dwells, tier hysteresis, and replan
intervals count integer substeps, never `sim_time_s` or rendered frames.

A replay is `(initial snapshot, content/spec identity, fixed substep count,
command sequence)`. Spawn/assign/undock and other external mutations are logged
commands or deterministic simulation events; NPC intents are re-derived rather
than treated as independent inputs. A lower-level physics regression log may
record resolved `external_accel` for diagnosis, but that does not replace the
NPC command/replay contract.

Use a separate versioned `sections.npc` snapshot (or an equivalent additive
demo section) containing, in stable order:

- content spec version, system/master seed, player focus ID, and next command
  sequence;
- each NPC's controller state: selector/execution, safety/threat/target latches,
  mission runtime, route/cargo, timers, and RNG state;
- interest tier, entry step, demotion counter, decision phase, last decision,
  cached plan/burn window, and any pending events not yet consumed;
- enough plan state to resume a deferred Lambert/burn operation exactly.

`ShipIntent`, transient render state, `PerfStats`, and `external_accel` are not
persisted. `external_accel` is zeroed on load. Saves occur only at a complete
substep boundary after commands, attitude, physics, and event-queue updates are
consistent. The guarantee is same binary/target/feature set and fixed input
sequence, as in `determinism.md`; cross-platform bitwise equality is not
claimed.

## 9. Tests and acceptance gates

### Pure core and runtime unit tests

Retain the existing `npc.rs` selector, dwell, cargo, and replay tests, and add:

| Area | Required tests |
|---|---|
| Spawning | fixed spawn order and IDs; invalid mass/radius/reference rejection; spawn only at boundary; no duplicate controller on visual sync; removal cleans all state; load does not respawn |
| Interest | focus/override membership; promotion and `1.25R` demotion hysteresis; tier-flap test; staggered decision phases; Tier-3 event wake-up; deferred Lambert queue is never dropped |
| Arbitration | two NPCs have independent intents; safety preempts every branch; player override cancels and latches; no cross-producer blending; zero intent clears `external_accel`; NPC cannot emit warp/pause/HUD edges |
| Attitude/guidance | per-ship orientation is used; attitude advances once per substep; misalignment caps thrust; different frame partitions with the same substep inputs match |
| Missions | patrol phase cycle; trade dock/load/unload/undock/transfer; escort lead loss/reacquisition; preemption preserves mission progress and resumes safely; completion falls back to Hold; explicit reassignment resets exactly once |
| Determinism | same seed/ID reproduces route and decision streams; different IDs have independent streams; fixed event order is reproduced; malformed/zero RNG snapshot state is rejected |

### Headless integration and replay tests

- `replay_determinism`: 1000 fixed substeps from a snapshot containing 24 NPCs
  in mixed tiers, run twice, compare authoritative state and NPC state bitwise.
- Save mid-`Transfer` and mid-`Engage`, reload, and run another 1000 substeps;
  require bitwise equality with the uninterrupted run.
- Run the same script in two separate processes and compare checkpoint hashes.
- Run identical substep command sequences under different rendered-frame
  partitions and warp values; require identical per-substep decisions and
  final authoritative state.
- Verify interest tiers do not change body count, gravity, contacts, or
  attachments when given the same resolved intents.
- Exercise spawn, mission assignment, undock, target loss, and save/load through
  every save path, including failed-load atomicity.

### Performance gates

Extend `PerfStats` with AI time, tier counts, decision ticks, and Lambert solves.
The design point is at most 24 added ships (`N <= 278`); 32 is a measured
stretch, and counts above 50 require physics work rather than AI tuning. At warp
1, require AI p95 <= 0.5 ms per substep at the design point and at most 2 Lambert
solves per substep. Physics remains the all-body all-pairs cost. Render LOD and
instancing are separate work and must not be used to cull simulation bodies.

After implementation, run at least:

```text
cargo test -p stellar-demo npc
cargo test -p stellar-demo npc_interest
cargo test -p stellar-engine snapshot
```

No tests are run by this documentation-only task.

## 10. Non-goals and open tuning

This runtime does not add weapons, hull/damage, fuel, cargo mass effects,
economy-driven routing, faction wars, or player-issued NPC orders. Network
interest replication and presentation LOD are separate contracts. Exact tier
radii, decision intervals, engagement envelopes, and guidance gains remain
content tuning; changing them must not change the ordering or determinism
rules above.
