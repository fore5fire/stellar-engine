# Research brief: Cutscenes — camera choreography, simulation control, dialogue, and determinism

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the cutscene plugin (engine) and the first
cutscene content pack (demo/game). Subordinate to the frozen contracts in
ADR-0002 (f64 barycentric physics, presentation-only `FrameOrigin`),
ADR-0006 (contacts/attachments), ADR-0007 (versioned snapshots), and
PLAN-v0.2 §5. Where this brief and those documents disagree, they win
and the disagreement is flagged.

Inputs read: `docs/research/quests.md` (dialogue trees, message bus,
effect/condition enums, save policy), `docs/PLAN-v0.2.md` (pause/warp
accumulator, `ShipIntent` seam, `FrameOrigin` contract),
`docs/research/determinism.md` (same-binary, fixed-input-sequence
determinism only), `crates/stellar-engine/src/render/frame_origin.rs`,
`crates/stellar-demo/src/{main,intent}.rs`.

Current state (verified, not assumed): **none of this exists.** No
cutscene, cinematic, camera-rig, or timeline code in any crate. The
only camera is `update_camera` in `crates/stellar-demo/src/main.rs`: a
chase shot computed from `PhysicsWorld` + `ShipControl` via
`FrameOrigin::to_local`, and the only simulation gate is
`SimConfig.paused` in `step_physics`. This brief therefore specifies
the seams, not a refactoring of existing code.

---

## 0. Recommendation in one paragraph

A cutscene is **presentation plus scripted inputs, never state edits**.
Its timeline is pure JSON data sampled by a pure function
`camera_at(t)` in f64 barycentric space and converted exactly once
through `FrameOrigin::to_local`, exactly as `update_camera` does today.
The simulation during a cutscene is one of three modes — **frozen**
(default: zero substeps, like pause but a distinct gate), **live**
(sim runs at warp 1 with player input zeroed and ship motion driven
only through the existing `ShipIntent` → `apply_thrust` substep path),
or **slow-mo** (same as live, but the accumulator feed is scaled —
never the substep `dt`). Dialogue is not a cutscene feature: cutscenes
*reference* the dialogue trees from `quests.md` §2 and wait on
`DialogueEnded`; all state changes go through the quest manager's
closed effect enums. Every cutscene is skippable; skipping applies the
end-of-cutscene effects exactly once and blends the camera back to the
chase shot. Nothing in a cutscene writes `PhysicsWorld`, a `Body`, or
a `Transform`-derived position — that single rule is what keeps
cutscenes from fighting the live simulation and from breaking the
determinism contract.

---

## 1. The determinism rule (load-bearing)

> **A cutscene may (1) sample presentation (camera, HUD, audio cues),
> (2) inject `ShipIntent` sequences into the existing per-substep
> path, (3) request state changes through the quest/dialogue manager
> at shot boundaries, and (4) gate or rate the physics accumulator.
> It may never write `PhysicsWorld`, any `Body` field, `FrameOrigin`
> as state, or render-local `f32` into physics.**

Consequences, each of which is a design decision, not a hope:

1. **Frozen cutscenes are trivially deterministic.** Zero substeps run;
   the world state at end equals the state at start. This is the
   default mode (§3) and covers intros, docked briefings, and all
   dialogue-driven scenes.
2. **Live and slow-mo cutscenes are deterministic only if the
   scripted-intent sequence is a pure function of substep index, not
   of wall clock.** `determinism.md` §0–1 establishes that the kernel
   is bitwise-deterministic given the same initial state and the same
   per-substep `external_accel` sequence, and that the live demo is
   *not* — because substep count comes from `Time::delta_secs()`.
   Therefore a scripted ship flight is quantised to substeps:
   `intent(substep_index)` computed from the timeline at substep
   boundaries, never sampled from the frame clock. The camera may
   stay wall-clock: it is presentation, and presentation never feeds
   back into physics (ADR-0002, PLAN-v0.2 §5.4). A live cutscene
   replayed from the same snapshot + same substep-indexed intent log
   reproduces bitwise; a wall-clock-sampled one does not, and is
   forbidden for ship motion.
3. **Cutscenes are not saved.** Like active dialogue sessions
   (`quests.md` §8), a cutscene is transient presentation state. A
   save requested mid-cutscene is **deferred** to cutscene end (or
   refused with a HUD note if the cutscene is `uninterruptible` — see
   §5); it is never taken mid-substep or mid-shot. On load, no
   cutscene resumes; the player re-triggers it. Cutscene completion
   persists only through the normal `"quests"` section (flags,
   quest state) written by its effects.
4. **Start conditions are evaluated at a substep boundary**, after the
   quest manager has drained messages — the same ordering rule as
   `quests.md` §4.2. Triggering mid-substep would let a cutscene
   observe a half-applied contact or thrust impulse.
5. **Skip is a presentation-clock event, never a rewind.** In a live
   cutscene, skip does not restore the pre-cutscene state; the sim
   simply continues from wherever it is, with end effects applied
   once (§5). Any design that needs "undo the cutscene" is a design
   that was writing physics state, which §1 forbids.

The trap this rule exists to prevent is the classic one: keyframing a
ship's *position* while gravity and the contact solver also own that
position. The keyframed ship wins one frame, the integrator wins the
next, the contact solver fires on the overlap, and the result is
jitter, tunnelling, or a respawn — the exact failure PLAN-v0.2 §2.1
removed. Scripted *inputs* (thrust/attitude through `ShipIntent`) let
the ship fly through real gravity and real contacts, so the
choreography degrades gracefully instead of fighting: a scripted burn
that runs into a planet slides along it, it does not teleport through
it.

---

## 2. Timeline model

### 2.1 Two clocks, never conflated

| Clock | Domain | Advances by | Drives |
|---|---|---|---|
| Cutscene clock `t` | Presentation, `f64` seconds | Frame `delta_secs()` × cutscene rate (default 1.0) | Camera sampling, shot boundaries, dialogue cueing, effects |
| Sim clock | Physics, fixed `SUBSTEP = 1.0 s` substeps | `SimConfig.accumulator` drain in `step_physics` | `PhysicsWorld`, contacts, attachments |

The cutscene clock is **never** read by physics and the sim clock is
**never** read by the camera. Slow-mo (§3.3) is implemented by
scaling the accumulator *feed* (how many substeps per wall second),
not by touching `SUBSTEP` — the integrator's fixed-dt contract
(ADR-0003) is untouched.

### 2.2 Tracks

A cutscene is a set of tracks sampled independently at time `t`:

- **`camera`** — the only mandatory track. Shots (§2.3).
- **`dialogue`** — references a dialogue tree id + entry node from
  `quests.md` §2.1. The cutscene opens the session and **blocks
  advancement** until `DialogueEnded` (see §4). A dialogue track may
  also be fire-and-forget (`wait: false`) for ambient lines.
- **`intent`** — scripted `ShipIntent` segments for a named ship
  (default: player ship). Quantised to substep index (§1.2). Only
  meaningful in `live` / `slow-mo` modes; in `frozen` mode an
  `intent` track is a load-time validation error.
- **`effects`** — closed-enum effects from `quests.md` §2.4, fired
  once at a track time (shot boundary or explicit `at`). Same
  validation, same one-writer rule (quest manager only).
- **`fx`** — presentation-only cues: HUD banner, banner text key,
  sound cue key, letterbox on/off. Opaque keys resolved by the
  presentation layer; no physics, no quest state.

New track *kinds* arrive as new variants with tests, following the
data-driven rule of `quests.md` §1. Content never names Rust types,
`Entity`s, or `BodyId`s — anchors and speakers are stable string tags
(`ship:player`, `station:veyra_dock`, `npc.mara`), resolved at play
time against the spawned world, exactly as quest objectives resolve
tags (§3.4 of quests.md).

### 2.3 Camera shots and keyframes

A shot is a sequence of keyframes plus an interpolation rule. Two
shot families, both computed in **f64 barycentric space** and
converted once via `FrameOrigin::to_local`:

1. **`track` shots** (the workhorse). Each keyframe is
   `{ t, anchor, offset_m: [f64; 3], look_offset_m: [f64; 3],
   fov_deg? }`. Camera barycentric position =
   `anchor.position + offset_m`; look target =
   `anchor.position + look_offset_m`. The anchor's position is read
   from `PhysicsWorld` every frame, so the shot follows the anchor
   through orbit, contact slides, and docking without any authoring
   against absolute coordinates. Offsets are in barycentric axes
   unless the keyframe sets `frame: "anchor"`, in which case the
   offset is rotated by the anchor's presentation attitude
   (`ShipControl::orientation` for the player ship; identity for
   stations in v0.2, since stations have `ω = 0` — PLAN-v0.2 §2.2).
   Use `frame: "anchor"` for "90 m behind the bow"; use barycentric
   axes for orbits and pans.
2. **`absolute` shots** (fly-throughs, establishing shots of empty
   space). Keyframes are raw barycentric `position` / `look_at`
   pairs. Only for staged content whose anchors cannot be trusted
   (e.g. a scripted intro before the system is populated). Authoring
   at 1e8–1e9 m absolute coordinates is a precision smell: the shot
   is only well-formed because `FrameOrigin` recentres on the
   camera's look target during the shot (see §2.4), keeping local
   coordinates small. Prefer `track` shots whenever a body exists.

Interpolation between keyframes is cubic Hermite (Catmull-Rom
tangents) on position and look target, with per-segment easing
(`linear`, `ease-in-out`, `smoothstep`). Position/look are
interpolated in f64; orientation is derived from `look_at` in the
local frame each frame, mirroring `update_camera`. A keyframe may
carry an explicit `orientation` (f64 quaternion) instead of
`look_offset` for shots that must hold a fixed gaze (e.g. a
station's dock port) — only one of the two may be present.
`fov_deg` keyframes interpolate linearly and are clamped to a
validated range (e.g. 30–120°) at load.

Shots are joined by **cuts** (default) or **blends** (`blend_s` ≤
0.5 s, clamped). Blends interpolate between the outgoing shot's
`camera_at(t_end)` and the incoming shot's `camera_at(t_start)` in
f64, then convert once — never blend `Transform`s. Blends across a
>90° gaze change look like a whip-pan; the validator warns, the
author decides. Interactive cinematics (Naughty Dog's Uncharted 4
approach) show why cuts/blends must be authored from recorded live
motion, not guessed: record the chase camera, then keyframe around
it (§7).

**Duration is derived** from the last keyframe / last track event,
never authored separately — a duration field that can disagree with
the tracks is a bug farm.

### 2.4 Frame origin during a cutscene

`recenter_on_ship` (demo) is replaced, while a cutscene is active,
by `recenter_on_camera_focus`: `FrameOrigin::maybe_recenter_around`
is called on the current look target (or camera position for
`absolute` shots). This is presentation-only and safe: every local
transform is recomputed from `PhysicsWorld` in the same frame by
`sync_body_transforms`, so an origin jump mid-shot cannot strand a
stale `Transform`. The camera itself is written **once per frame**
from the f64 sample; no system may accumulate camera motion in
`f32`. On cutscene end, the origin policy reverts to the ship and
the chase camera blends back (§5). The origin is never written into
a snapshot and never read by physics (ADR-0007).

---

## 3. Simulation control during cutscenes

### 3.1 Frozen (default)

`CutsceneState.active` gates `step_physics` exactly as
`SimConfig.paused` does today — but it is a **separate** gate, not
`paused`: the player cannot unpause a cutscene with `P`, warp
intents are suppressed (not applied-and-discarded, so a queued warp
does not fire on exit), and the accumulator is left untouched (no
feed, no drain, no backlog drop). Dialogue and camera run on the
cutscene clock. This mode is correct for every scene whose staging
must not drift: briefings, hails, station intros, death/defeat
sequences. It is also the only mode available before live-mode
scripted-intent support lands (§7, phase 1).

### 3.2 Live

The sim runs at **warp 1 only** (warp intents suppressed; the
cutscene pins `warp` for its duration and restores the pre-cutscene
warp on exit). Player input is zeroed: `ShipIntent` producers are
gated by `CutsceneState`, and the `intent` track (if any) writes the
intent that `apply_thrust` consumes per substep — the same seam
keyboard, gamepad, and autopilot use. Unscripted bodies (the rest of
the N-body system) keep integrating under real gravity; a live
cutscene that shows a distant planet is showing *the* planet, not a
prop. Live mode is for chase/approach sequences where the player
ship's motion must be physically plausible and where the sim must
not freeze mid-manoeuvre. Interactive cinematics — player input
shaping a scripted sequence without breaking it — are a later
extension of this mode (an `intent` segment with `player_override`
on attitude only); they are not in scope here.

### 3.3 Slow-mo

Slow-mo is `live` with `sim_rate < 1.0` (e.g. 0.25): the accumulator
feed is multiplied by `sim_rate`, so substeps run at quarter rate
with unchanged `dt`. Camera and dialogue continue at full rate on
their own clock, so the cutscene can dwell on an impact while physics
catches up. Rules:

- `sim_rate` is a per-cutscene constant or a short keyframed track
  (e.g. ramp 1.0 → 0.15 over 0.5 s, hold, ramp back). It is never
  below 0.05 (below that the substep cadence starves contact
  response cadence visually) and never above 1.0 (fast-forward is
  warp, not slow-mo).
- Slow-mo **arrives late and leaves early**: ease `sim_rate` down
  *before* the beat (impact, dock capture) and restore it *after*
  the interesting motion has played out. Slowing at the instant of
  impact dwells on the first blend frame, not the payoff — the
  standard slow-mo staging rule (Game Developer, Fox 2017).
- In slow-mo, scripted `intent` segments are still quantised to
  substep index (§1.2); the wall-clock duration of the segment
  stretches, the physics sequence does not change.

### 3.4 What is never done

- No cutscene pauses *rendering* only, or steps physics "a little
  bit" for the camera. Either the accumulator drains normally or it
  does not drain at all.
- No cutscene sets `Body.position` / `Body.velocity`, zeroes
  `external_accel` directly, or teleports a ship to a shot. Docking
  during a cutscene uses the real ADR-0006 attachment path (capture
  gates, dwell timer) or does not happen.
- No cutscene changes `SUBSTEP`, `StepConfig`, or the warp ladder.
- No cutscene writes `ShipControl::orientation` except through the
  intent path; camera attitude and ship attitude are independent.

---

## 4. Dialogue integration

Cutscenes do not implement dialogue. They *sequence* it:

- A `dialogue` track opens a `DialogueSession` via the quest
  manager (`quests.md` §2.3) with the track's tree id and entry
  node, bound to the hailable target resolved from the anchor tag.
  The cutscene advances past the track only on `DialogueEnded`.
  Player advance/choice uses the same `DialogueIntent` abstraction,
  so keyboard, mouse, and gamepad behave identically.
- Camera shots are keyed to dialogue: a shot may declare
  `on_node: "dlg.<tree>.<node>"` and the camera system switches to
  that shot when the session enters the node (speaker close-up,
  reaction shot). A shot without `on_node` plays on the cutscene
  clock. This is the standard speaker/over-the-shoulder pairing,
  expressed in data, with no coupling between the dialogue core
  and the camera rig.
- All quest/reputation/flag consequences of a cutscene are
  `effects` (§2.2) — fired at shot boundaries through the manager,
  never applied by the cutscene system directly. A cutscene that
  grants a quest and a dialogue that grants a quest are the same
  mechanism, so skip (§5) can apply the identical end effects.
- Voice, visemes, and animation follow `quests.md` §10 unchanged:
  opaque keys on `line` nodes, a `DialogueLine` message per line,
  progression never gated on audio-finished or animation state.
  Cutscene timing that needs to sync to a line uses the dialogue
  clock (`auto_advance_ms`), not audio metadata.
- Interruption: if the dialogue session ends `interrupted`
  (player cancels, target destroyed), the cutscene aborts to its
  `on_abort` effects (usually none) and restores control — it does
  not force the remaining shots. A cutscene whose dialogue is
  `required: true` (intro sequences) instead suppresses dialogue
  cancel for its duration; that is the only place cancel is
  suppressed, and it is authored, not global.

---

## 5. Skip behaviour

**Every cutscene is skippable.** A cutscene that cannot be skipped
is a bug report, not a design choice: players who have seen a scene
before, or who are reading faster than the voice line, will skip
regardless, and the only question is whether skipping lands in a
coherent state (§1.5).

- **Input:** a single skip intent (Esc / Enter / gamepad start,
  resolved through the same intent abstraction as dialogue). A
  `skip_delay_s` (default 1.0 s on first play, 0 on repeats) guards
  against accidental skips from the trigger keypress; repeats are
  detected via a `seen` flag written by `on_complete` effects.
- **Semantics:** skip jumps the playhead to the end. The cutscene
  then (a) fires `on_complete` effects **exactly once** — the same
  effects a natural finish fires, through the same manager path,
  deduplicated by the session's `completed` flag; (b) does **not**
  fire intermediate `effects` tracks or objective events, so a
  skipped cutscene cannot double-count a `talk`/`flag` objective;
  (c) in `live`/`slow-mo` mode, leaves the sim exactly where it is
  — no rewind, no state restoration (§1.5); (d) restores the
  pre-cutscene warp and blends the camera from the current f64
  camera pose to the chase pose over 0.5 s (blend in f64, convert
  once). Control returns on the first frame after the blend starts,
  not after it ends — the player is never locked out of the ship
  while the camera eases back.
- **Skip during dialogue:** a skip during a waiting `dialogue`
  track ends the session as `interrupted` (its `on_exit` effects
  run per `quests.md` §2.3, unless suppressed), then applies the
  cutscene's `on_complete` effects. If the dialogue itself was the
  only way to grant the quest, the cutscene's `on_complete` must
  grant it — authors are required to make cutscene end effects
  self-contained, and the validator warns when a `dialogue` track
  is `wait: true` and no `on_complete` effect compensates for a
  skipped session.
- **No skip during the first 1.5 s of a `required` intro** only if
  the cutscene is authored `unskippable_until: 1.5`. Beyond that,
  nothing is unskippable. (If a future title wants a truly
  unskippable opening, that is a separate, explicit decision — not
  the default.)

---

## 6. Data-driven authoring

### 6.1 Format

JSON, `schema_version: 1`, one file per cutscene under
`content/cutscenes/*.json` (demo/game side, like quests). Pure core
types + sampler + validator in `stellar-engine::cutscene` (no Bevy
dependency for sampling/validation, mirroring the quest core);
Bevy plugin in the engine; bindings (tag → spawned body, trigger
conditions) in the demo.

```jsonc
{
  "schema_version": 1,
  "id": "veyra_dock.intro",
  "sim_mode": "frozen",            // frozen | live | slow-mo
  "sim_rate": 0.25,                // slow-mo only; 0.05..=1.0
  "skip": { "delay_s": 1.0 },
  "on_complete": [ { "set_flag": "veyra.intro_seen", "value": true } ],
  "on_abort": [],
  "tracks": {
    "camera": [
      { "kind": "shot", "from": 0.0, "to": 4.0, "blend_s": 0.4,
        "keyframes": [
          { "t": 0.0, "anchor": "station:veyra_dock",
            "offset_m": [600.0, 120.0, 600.0], "look_offset_m": [0.0, 0.0, 0.0],
            "fov_deg": 50.0 },
          { "t": 4.0, "anchor": "station:veyra_dock",
            "offset_m": [120.0, 40.0, 120.0], "look_offset_m": [0.0, 0.0, 0.0] } ] },
      { "kind": "shot", "from": 4.0, "to": 8.0, "on_node": "veyra_dock.intro.greeting",
        "keyframes": [ /* speaker close-up, anchor npc.mara / station */ ] }
    ],
    "dialogue": [
      { "at": 0.5, "tree": "veyra_dock.intro", "entry": "greeting", "wait": true }
    ],
    "effects": [
      { "at": 8.0, "do": [ { "quest": "first_survey", "do": "offer" } ] }
    ],
    "fx": [
      { "at": 0.0, "letterbox": true },
      { "at": 8.0, "letterbox": false }
    ]
  }
}
```

`intent` tracks appear only in `live`/`slow-mo` definitions:

```jsonc
"intent": [
  { "ship": "ship:player", "from_substep": 0, "to_substep": 40,
    "thrust": [0.0, 0.0, 1.0], "attitude_rate": [0.0, 0.1, 0.0] }
]
```

(Thrust/attitude in the same units `ShipIntent` uses; the segment
writes the intent for every substep in its range.)

### 6.2 Validator

`--validate-content` (same headless entry as `quests.md` §7) checks:
duplicate ids; dangling anchors, dialogue trees/nodes, effect
targets; keyframe times strictly increasing within a shot and shot
ranges non-overlapping except at boundaries; `fov_deg` in range;
`sim_rate` in range and present only for `slow-mo`; `intent` tracks
forbidden in `frozen` mode; `on_node` naming a real node in a
`dialogue` track of the same cutscene; every effect variant valid
against the quest enum; duration ≥ 1 s. Loading invalid content is
a typed error naming file and field — never a silent skip.

### 6.3 Worked example

`veyra_dock.intro` (above): frozen, 8 s. Camera opens wide on the
station, pushes in as Mara's dialogue tree opens at 0.5 s; the
second shot is a close-up bound to the `greeting` node, so the
camera reacts to the conversation rather than the clock. At 8 s
the `first_survey` offer effect fires (or the dialogue's own
`on_enter` fires it — authors pick one, the validator warns if
both would fire the same offer). Skip at any point applies only
`on_complete` (the seen flag) plus the dialogue's own exit
effects; the quest offer is *not* granted by a skip, because the
player still has to accept it by hailing — the cutscene stages
the offer, the dialogue grants it. That separation (cutscene
stages, dialogue grants) is the pattern for all quest intros.

### 6.4 Editor

Later, not now — same rule as `quests.md` §7: the JSON schema is
the contract an editor must emit, and it must survive two content
packs first. Scrubbing/seeking (`camera_at(t)` is pure and
callable with any `t`) is designed in from day one, because an
editor is a seeker.

---

## 7. Phasing

1. **Frozen camera + dialogue.** Pure sampler, validator, plugin
   gating `step_physics`, `track` shots only, dialogue-track
   waiting, skip with end-effects-once. One worked example
   (`veyra_dock.intro`) against the v0.2 station. Proves the clock
   separation and the skip semantics before any sim interaction.
2. **Live scripted intent.** `intent` tracks quantised to substep
   index; warp pinning; determinism test (§8). First live scene: a
   scripted approach to the station that ends in a real ADR-0006
   capture, not a teleport.
3. **Slow-mo.** `sim_rate` ramp track + one impact/dock beat.
4. **Interactive cinematics** (player-shaped scripted sequences)
   and any editor, only after 1–3 have shipped content.

## 8. Acceptance tests (headless, `stellar-engine` + demo)

- Sampler: `camera_at(t)` is pure and seekable; Hermite interpolation
  passes through keyframes exactly; `look_at` shots produce unit
  orientation; fov clamps; shot boundaries cut and blend as authored.
- Frozen: a frozen cutscene runs **zero** substeps over its full
  duration and restores warp/accumulator exactly on exit.
- Skip: skipping at any `t` fires `on_complete` effects exactly
  once, fires no intermediate effects, and restores control; skipping
  during a waiting dialogue ends the session `interrupted`.
- Live determinism: from a snapshot, run a scripted-intent cutscene
  twice (same substep-indexed intent log) → bitwise-identical
  `PhysicsWorld`; a wall-clock-sampled variant is rejected by the
  validator/API shape, not by convention.
- Slow-mo: `sim_rate` 0.25 runs one substep per four wall seconds
  with `dt` unchanged; scripted-intent sequence identical to the
  `sim_rate` 1.0 run.
- Save: save requested mid-cutscene is deferred; load never resumes
  a cutscene; origin is presentation-only across a cutscene boundary.
- Validation: each §6.2 check rejects a crafted bad pack with a
  file/field-naming error; the §6.3 example passes.

## 9. Sources

Project sources are cited inline above. External references
consulted:

- Cooper, *Interactive Cinematics in Uncharted 4* (Game Anim,
  2018) — record live gameplay motion, then author camera in/out
  points around it; interactive cinematics as a spectrum, not a
  mode. Supports §2.3 authoring guidance and §7 phase 4.
  <https://www.gameanim.com/2018/03/09/interactive-cinematics-in-uncharted-4/>
- *Keyframed Film Camera: Hermite Position and Aim Tracks*
  (gamecrew.ai, 2026) — `cameraAt(t)` as a pure function returning
  position + aim + lens, sampled in f64 before conversion, scrubbed
  and queried ahead of time. Supports §2.1–2.3.
  <https://gamecrew.ai/techniques/three/keyframed-film-camera-tracks>
- CRYENGINE docs, *How to add interactivity to cinematics* — pause
  the sequence by driving play speed to 0 and restoring on player
  action; track events at interaction points. Supports §3.1/§4
  gating patterns.
  <https://www.cryengine.com/docs/static/engines/cryengine-3/categories/1114113/pages/1048683>
- Fox, *Slow-mo Tips and Tricks* (Game Developer, 2017) — slow-mo
  arrives late and leaves early; slowing at the instant of impact
  dwells on the first blend frame, not the payoff. Supports §3.3.
  <https://www.gamedeveloper.com/design/slow-mo-tips-and-tricks>
- Browning, *Should I Skip This? Cutscenes, Agency and Innovation*
  (2016) — cutscenes suspend agency by design; skip behaviour is
  part of the system's contract with the player, not a courtesy.
  Supports §5.
  <https://spectrum.library.concordia.ca/980988/1/Browning_MA_S2016.pdf>
- *AnimationPlayer Cutscene Choreography* (Godot 4 tutorial series)
  — multi-track timelines (camera, dialogue, calls) with explicit
  pause/seek semantics. Supports §2.2 track model.
  <https://jorge-d-robles.github.io/gemini-fantasy/30-animation-player-cutscenes.html>
