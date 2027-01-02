# Research spec: cutscene runtime

Status: decision-grade runtime specification, pre-implementation. This document
specifies the runtime seams; it does not implement them. It is subordinate to
`docs/research/cutscenes.md`, ADR-0002, ADR-0006, ADR-0007, and
`docs/research/quests.md`.

## 0. Current state and scope

The checked-in `crates/stellar-engine/src/cutscene.rs` is a pure data model and
sampler. It provides `Timeline`, camera shots, duration-based `DialogueCue`
windows, `camera_at`, and `CameraPose::to_local`. Camera sampling reads a
`PhysicsWorld` but never mutates it. The module is registered in `lib.rs`.

There is not yet a cutscene session/runtime, Bevy schedule integration,
simulation-mode gate, scripted-intent track, quest-dialogue session binding, or
skip state machine. The demo still owns `update_camera`, `step_physics`, and
`ShipIntent` in `crates/stellar-demo/src`. This document therefore specifies the
runtime to add around the existing pure sampler, rather than describing code
that already exists.

Two dialogue concepts must remain distinct:

* the current `DialogueCue` is a timed presentation cue with a speaker and an
  opaque text id;
* a quest dialogue is a `DialogueSession` owned by the quest/dialogue manager,
  with nodes, choices, effects, and `DialogueEnded` messages.

A cutscene may sequence either or both, but must not implement quest state or
dialogue-tree advancement itself.

## 1. Runtime invariants

1. A cutscene is presentation plus scripted inputs. It never writes
   `PhysicsWorld`, a `Body`, a render `Transform`, or `FrameOrigin` as simulation
   state.
2. Camera, cue, and effect timing use a presentation clock `t` in `f64`
   seconds. Physics uses the existing fixed `SUBSTEP`; neither clock is read by
   the other's sampler.
3. All gameplay effects go through the quest/dialogue manager's closed effect
   enums. Only that manager mutates quest, flag, variable, and reputation state.
4. Scripted ship motion uses the intent path. It never keyframes a body
   position or velocity and never bypasses contacts, attachments, or the
   integrator.
5. Cutscene sessions are transient. They are not snapshot state; completion is
   persisted only through normal quest/dialogue effects.
6. Event order is stable: track order, then track index, then event sequence.
   No `HashMap` iteration may influence event or physics order.

## 2. Timeline sampling and event dispatch

### 2.1 Pure sampling

The existing entry point remains the pure core API:

```text
camera_at(timeline, t, world) -> Option<CameraPose>
Timeline::duration() -> f64
Timeline::cues_at(t) -> active duration-based cues
```

`camera_at` is seekable: for the same timeline, `t`, and world it returns the
same pose, with no cache and no side effects. Duration is derived from the
latest camera-shot end and dialogue-cue end, never from an independent duration
field.

The runtime owns a separate session value containing the timeline id, playhead,
previous playhead, status, dialogue session id, and completion flag. Advancing
the session is a state-transition operation; sampling the camera is not.

### 2.2 Crossing events between frames

Do not implement dialogue dispatch by calling only `cues_at(current_t)`. A
short cue can begin and end between two rendered frames and would be missed.
Instead, each session keeps an event cursor and dispatches every event in the
crossed interval in stable order:

* events at `t = 0` are dispatched when the session starts;
* subsequent events are dispatched when their time is crossed by the advance;
* a cue's active window remains half-open, `[start, end)`;
* an advance spanning several events emits all of them exactly once, in order;
* re-advancing at the same playhead emits nothing;
* skipping suppresses events that were not yet dispatched.

A presentation-only seek may recompute a camera pose without running gameplay
effects. It must rebase event cursors rather than unexpectedly granting quest
effects.

### 2.3 Waiting dialogue

A `wait: true` dialogue track opens its session and holds the cutscene playhead
at that track until the matching `DialogueEnded` arrives. Time-driven tracks do
not advance while held. Dialogue-node-driven camera shots may still change in
response to `DialogueLine`/node messages. A `wait: false` ambient cue does not
block the playhead. At most one waiting dialogue session is active per
cutscene; overlapping waiting sessions are a content-validation error.

Natural completion requires both the playhead to reach the derived duration and
any required dialogue session to have ended. The current `DialogueCue` type does
not yet contain tree/entry/wait fields; those are required data extensions for
quest-dialogue tracks, not behavior to hide inside the sampler.

## 3. Camera evaluation against live physics

### 3.1 Sampling semantics

The current sampler resolves each bracketing keyframe against the world at the
moment of sampling, then interpolates the resulting absolute barycentric `f64`
position and look target. Consequently:

* an anchor's current `Body.position` is read every sample, never cached;
* moving an anchor between samples moves the camera with it;
* keyframes using different anchors both follow their respective live bodies;
* interpolation is linear or smoothstep over the resolved poses, with FOV
  interpolated linearly and clamped to `[30, 120]`;
* shot windows are half-open except for the final shot's inclusive end;
* non-finite time, a gap/outside range, or a missing bracketing anchor returns
  `None`.

The pure sampler uses `BodyId` anchors. Content-facing bindings resolve stable
tags such as `ship:player` or `station:veyra_dock` to those ids at load/play
time; the sampler does not perform ECS lookups. Structural gaps and dangling
anchors are validation errors, while a runtime disappearance of an anchor must
produce a typed runtime error and a safe camera fallback, never a physics
write.

### 3.2 Presentation conversion

A sampled `CameraPose` remains in barycentric `f64` space until the presentation
adapter runs. The adapter converts position and look target through
`FrameOrigin::to_local` (or the equivalent `CameraPose::to_local` using that
same origin), subtracting in `f64` and casting once to `f32`. It then derives
camera orientation with `look_at` in the local frame and writes the camera once
per frame.

While a cutscene is active, the origin focus policy may recentre on the camera
look target. The normal body-transform sync must run after any origin change and
before camera/body local transforms are consumed. On exit, the ship focus policy
is restored. Neither origin nor camera pose is saved or read by physics.

The current data model has cuts only. If blends are added, evaluate both shots
against the same live world and blend their barycentric `f64` poses before the
single local conversion; never blend `Transform`s or render-local `f32` values.

## 4. Dialogue and effect dispatch

For a quest-dialogue track, the runtime requests `open(tree, entry, target)`
from the quest/dialogue manager and records the returned session id. It consumes
`DialogueLine` for presentation and waits for the matching
`DialogueEnded { session_id, ... }` before releasing a waiting track.
`DialogueIntent` remains the input abstraction for advance and choices.

* A normal ending resumes the cutscene at the same boundary.
* An interrupted ending aborts the cutscene to its `on_abort` path and restores
  control; it does not force later shots.
* A `required: true` dialogue may suppress cancel for its authored duration, but
  this is not a global input policy.
* Voice, viseme, and animation progress is not gated on audio completion.
* Cutscene effects are requested at their authored boundaries through the same
  manager path as dialogue effects. The cutscene runtime never applies them
  directly.

Start, skip, and end transitions occur at a substep boundary, after producer
messages have been drained by the quest manager. A request made during a frame
takes effect at the next boundary, not in the middle of a contact/integrator
step.

## 5. Simulation control

The cutscene has a distinct active gate. It is not `SimConfig.paused`, and `P`
cannot clear the cutscene gate. Warp requests are suppressed rather than queued
for later execution.

| Mode | Physics behavior | Player/scripted input | Exit behavior |
|---|---|---|---|
| `frozen` (default) | No accumulator feed or drain; zero substeps; accumulator remains untouched | Player flight input suppressed | Restore prior warp; world and accumulator are unchanged |
| `live` | Normal accumulator drain at warp 1 | Player input zeroed; scripted intent selected per substep | Restore prior warp; keep the advanced world and accumulator |
| `slow-mo` | Accumulator feed multiplied by `sim_rate`; `SUBSTEP` and `StepConfig` unchanged | Same as live | Same as live; never rewind |

Slow-mo rates are in `[0.05, 1.0]`. Camera and dialogue continue on the
presentation clock while physics cadence changes. The scripted sequence is a
function of substep index, so changing the rate changes wall-clock duration but
not the intent assigned to each physics substep.

Live and slow-mo require a real substep-intent seam. The current demo samples
`ShipIntent` once per frame and integrates attitude in `apply_intent`; calling
that path once per frame would make scripted attitude frame-rate-dependent.
During a cutscene, player producers and frame-based attitude integration must be
gated, and the scripted intent for each substep must be selected and applied at
that substep boundary. Thrust-only tracks can use the existing `apply_thrust`
path after this gating; attitude tracks require the corresponding substep
attitude integration or an explicitly logged replay input. This is an
implementation prerequisite, not a claim that the current demo already supports
it.

No cutscene may change `SUBSTEP`, alter the warp ladder, directly edit
`external_accel`, teleport a ship, or substitute a scripted docking capture for
the ADR-0006 attachment path. Existing contact and backlog policies remain in
force.

A save requested during a cutscene is deferred until a safe boundary after the
cutscene ends. Loading never resumes a cutscene or dialogue session.

## 6. Skip and completion

Every cutscene is skippable after its authored `skip_delay_s` (default 1 second;
zero on repeats). A required intro may have a short authored initial guard, but
there is no permanently unskippable cutscene.

Skip and natural completion use one idempotent finalization function:

1. mark the session completed before emitting completion effects, so repeated
   skip input or a same-frame natural end cannot duplicate them;
2. suppress all not-yet-dispatched intermediate cutscene events;
3. apply `on_complete` exactly once through the quest/dialogue manager;
4. for skip during a waiting dialogue, end that session as `interrupted` and run
   its permitted `on_exit` effects before cutscene completion;
5. restore prior warp and normal player control immediately;
6. restore the ship origin policy and blend the current barycentric camera pose
   back to the chase pose over 0.5 seconds, converting to local space once.

Skip is not a rewind. In live or slow-mo mode, physics continues from its current
state; in frozen mode the world remains unchanged. Player control returns when
the return blend starts, not when it finishes. A dialogue interruption that is
not a player skip follows `on_abort`, rather than accidentally granting
`on_complete`.

## 7. Determinism contract

The determinism claim is deliberately narrow, following
`docs/research/determinism.md`:

* For the same binary/target, initial body ordering and state, `StepConfig`,
  contact/attachment configuration, and fixed per-substep input sequence, live
  and slow-mo cutscene physics replay bitwise-identically.
* Scripted intent is a pure function of cutscene substep index (with the
  absolute physics step count logged for replay), never of `Time::delta_secs`,
  rendered-frame count, camera time, or wall clock.
* Frozen cutscenes run zero substeps and leave the world unchanged.
* Camera sampling is deterministic for a fixed `(timeline, t, world)`, but the
  live camera need not be frame-rate invariant because the world and presentation
  clock advance differently. Camera output must never feed back into physics.
* If a dialogue choice or cutscene effect can cause later physics changes, that
  effect/message and the player's dialogue input must be included in the replay
  input log. The physics guarantee does not imply bitwise determinism for quest
  state or dialogue UI.
* Same-binary/same-target equality is not a claim of cross-compiler or
  cross-architecture bitwise equality.

Active cutscene state, camera pose, and `FrameOrigin` are excluded from snapshots.
A mid-cutscene save is deferred; after load the player may explicitly retrigger
the cutscene.

## 8. Module layout

| Location | Responsibility |
|---|---|
| `crates/stellar-engine/src/cutscene.rs` | Existing Bevy-free timeline data, camera sampling, cue windows, and pure unit tests |
| `crates/stellar-engine/src/cutscene/runtime.rs` (proposed) | Pure session state machine, playhead/event cursors, wait/resume, skip/abort/completion, and mode/intent data |
| `crates/stellar-engine/src/cutscene/validate.rs` (proposed) | Schema/reference/time/range validation with file-and-field errors |
| `crates/stellar-engine/src/cutscene_plugin.rs` (proposed) | Bevy adapter for generic timeline/session resources and typed messages; no demo-specific physics writes |
| `crates/stellar-demo/src/cutscene.rs` (proposed) | Content loading, tag-to-`BodyId` bindings, clock/input systems, dialogue bindings, camera focus and chase blend |
| `crates/stellar-demo/src/intent.rs` | Scripted-intent adapter and the substep-boundary seam; player producers remain gated during live cutscenes |
| `crates/stellar-demo/src/main.rs` | Schedule ordering and the separate cutscene gate in `step_physics` |
| `content/cutscenes/*.json` | Versioned content definitions; no Rust types, entities, or render coordinates |

The engine core must not name demo `ShipIntent`, `SimConfig`, or ECS entities.
It emits engine-owned intent/event data; the demo adapts that data to the
existing input and physics seams.

## 9. Tests

### Pure engine tests

* Sampler: keyframes are hit exactly; linear/smoothstep values are correct; FOV
  clamps; shot boundaries, gaps, missing anchors, non-finite time, and final-end
  inclusion behave as specified; repeated sampling at fixed inputs is equal.
* Live anchors: moving a body between samples changes the pose by the expected
  live offset; sampling does not mutate the world; large barycentric coordinates
  survive the f64-subtract/then-f32-convert path.
* Event cursor: a frame spanning several cues emits each once in stable order;
  half-open cue ends, same-time re-advance, and seek do not duplicate effects.
* Waiting dialogue: a wait holds the playhead; only the matching session id
  resumes it; interruption takes the abort path; ambient cues do not block.
* Completion: natural finish, skip, repeated skip, and finish-after-skip produce
  exactly one `on_complete`; skip emits no intermediate events; abort emits only
  `on_abort`.
* Validation: malformed times, overlapping shots, bad rates, dangling anchors or
  dialogue references, invalid effects, and frozen-mode intent tracks return
  typed file/field errors.

### Demo/integration tests

* Frozen mode runs zero substeps and preserves world, accumulator, and warp;
  exiting restores the prior control policy.
* Live mode pins warp 1, suppresses player/warp input, and uses only the
  scripted substep intent; slow-mo scales accumulator feed without changing
  `SUBSTEP`.
* From the same snapshot, two fixed-substep runs with the same intent log produce
  bitwise-identical `PhysicsWorld`; a wall-clock-sampled intent API is rejected
  by the API shape. Include a two-process replay check on the same target.
* Live versus slow-mo runs assign the same intent to each substep index despite
  different wall-clock durations.
* Skip during dialogue ends the session as interrupted, runs permitted exit
  effects once, applies completion once, does not rewind physics, and restores
  control; the camera return blend does not lock input.
* Origin changes and cutscene camera output do not alter physics or snapshot
  payloads; mid-cutscene saves defer and loads do not resume sessions.

Run the pure engine tests headlessly and the demo schedule/integration tests
separately; do not substitute a wall-clock demo run for the fixed-substep
replay tests.
