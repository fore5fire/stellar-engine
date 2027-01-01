# Script determinism: hot-reloadable content scripts in a fixed-step sim

- **Status:** Research / specification (no code changes). Baseline: current
  `main`, including the uncommitted `crates/stellar-scripting` scaffold.
- **Inputs read:** `docs/research/determinism.md`,
  `docs/research/script-bindings.md`, `docs/research/scripting.md`,
  `docs/adr/0007-snapshot-schema.md`, `docs/adr/0006-contacts-and-attachments.md`,
  `crates/stellar-scripting/src/{lib,bindings,registry}.rs`,
  `crates/stellar-scripting/examples/*.rhai`,
  `crates/stellar-physics/src/{world,contact}.rs` (via the citing docs).
- **Question:** If a Rhai content script can spawn bodies, steer the ship,
  and drive quests, what must be true for *same initial state + same
  script set + same input log → bitwise same future*, across save/load
  and across hot reloads during play?

## 0. Verdict (read this first)

**Scripts are part of the simulation, so they obey the simulation's
rules.** The kernel contract in `determinism.md` — same binary, same
target, fixed `dt`, same per-substep input sequence → bitwise same
`f64` state — extends to scripts only if:

1. **Schedule rule.** An authoritative script handler runs *only* on a
   fixed-substep boundary, in the same fixed order every run:
   reset intent → authoritative script tick → drain DEFER queue →
   step → dispatch events. It never runs in Bevy `Update`, never
   mid-integration, never per rendered frame if it can affect state.
   `Update` may run *presentation-only* handlers (HUD text, read-only
   polling) that cannot queue, stage, or consume RNG. See §1.
2. **State rule.** Any script state that can influence a future
   substep — quest state, durable script variables, staged tuning,
   trigger edge-state, script RNG word — is **host-owned,
   serialised state in the ADR-0007 snapshot**, taken at a substep
   boundary. Compiled ASTs, HUD timers, logs, and derived lookups are
   **re-derived** on load. Re-running scripts from a checkpoint is
   *replay*, not save/load, and is only valid from step 0 (or a
   checkpoint taken before any script side effect). See §2.
3. **Randomness rule.** Scripts have no wall clock and no ambient
   randomness. The only clock is `step_count` / `sim_time()` read at a
   substep boundary; the only RNG is a host-owned, seeded,
   integer-state generator whose `u64` state is serialised and drawn
   in a fixed schedule order. No `HashMap` iteration, no `Time::elapsed`,
   no `thread_rng`, no Rhai `rhai-rand`/`timestamp`. See §3.
4. **Reload rule.** Hot reload is validate-then-swap at a frame
   boundary *between* substep drains, and by default **preserves**
   host script state and re-registers handlers atomically — it never
   re-runs `on_load`. State-schema changes do not hot-reload live;
   they need a scene load or a checkpoint rewind. See §4.
5. **Test rule.** A scripted-quest replay log (script-set hashes +
   per-substep resolved inputs + script-state checkpoints) must run
   bitwise twice, bitwise after a mid-run save/load, and bitwise in a
   separate process. See §5–§6.

**What is not true today.** `stellar-scripting` already embodies the
trap this document exists to forbid: `update_script_time` runs in
`Update` and sets `ScriptStateInner.time` from
`Time::elapsed_secs_f64()` (wall clock), and `get_time()` reads it.
`poll_script_events` also swaps scripts in `Update`, there is no
authoritative (fixed-step) invocation at all, `ScriptStateInner`
(`logs`, `thrust_scale`, `markers`, `time`) is not in any snapshot,
and the record-only bindings apply last-write-wins per frame.
`script-bindings.md` §2.3's "`script_tick` once per rendered frame"
and §3.7's IMMEDIATE quest transitions are likewise unsafe as
written if they can affect state. Nothing here is implemented yet;
ADR-0013 (still missing) must ratify §§1–4 before the binding surface
is treated as final.

Determinism is claimed **only** as in `determinism.md` §8: same
binary + target triple + feature set. Script source is an input, so
the script-set digest belongs in the snapshot and replay header
alongside the binary hash.

---

## 1. Why scripts run only in the fixed-step schedule

### 1.1 The frame is not a unit of simulation

The demo drains a wall-clock accumulator: `accumulator +=
delta_secs() * warp`, then runs 0..N substeps of fixed `SUBSTEP`
(1.0 s), discarding backlog past 8 000 substeps/frame
(`determinism.md` §1). A handler that runs "once per frame" therefore
runs a *frame-rate-dependent* number of times per simulated second:
zero extra times during a hitch that batches many substeps, once per
substep at low warp, repeatedly at high warp. Any decision gated on
frame count, frame delta, or wall time fires at a different substep
in a replay, on a different machine, or after a pause — the exact
failure `determinism.md` §7 already forbids for keys, now for scripts.

A fixed-step handler, by contrast, is a pure function of
`(committed state at step k, step_count k, script state, script RNG
state)`. Given the same inputs it makes the same decision at the
same `k`, on any frame rate, warp, or pause pattern.

### 1.2 The physics invariants scripts would break

These are `script-bindings.md` §2.2's reasons, restated as hard
constraints on *when* a handler may observe or touch state:

- `advance_with_contacts` snapshots `external_accel` at substep
  start, restores it across trial integrations, and zeroes it once
  at the end. A script writing `external_accel` mid-substep loses or
  double-counts impulse. Hence DEFER: queue now, drain at the next
  substep boundary, before the step.
- `PhysicsWorld::add`/`remove`/`merge` clear the acceleration cache
  and prune contact/attachment state. Scripts go through those
  methods via the drain, never through `bodies` directly.
- Mass edits invalidate cached accelerations (ADR-0010 §0.3);
  `set_mass` is DEFER and the drain clears the cache.
- Event handlers must observe only *committed* state. `on_contact` /
  `on_dock` fire after a substep commits, in canonical event order
  (chronological, `BodyId` tie-break); a handler's DEFER calls land
  at the *next* substep, never the one that produced the event.

### 1.3 The corrected schedule

```text
frame:
  PreUpdate/Update (presentation only):
      poll_script_events (collect edits; NO swap, NO handler run)
      on_tick_frame handlers: HUD + read-only polling only
                              (no DEFER, no STAGED, no RNG, no quest
                               transitions, no script vars)
      render systems (read committed state only)
  step_physics (per substep k, fixed dt, accumulator drained):
      1. authoritative script tick: on_step(k) handlers, in
         script-path (BTreeMap) order; may READ committed state,
         queue DEFER, STAGED, mutate quest/script state, draw RNG
      2. drain DEFER queue FIFO (through PhysicsWorld::add/remove/…)
      3. apply STAGED params; apply_ship_thrust(intent)
      4. advance_with_contacts(dt)
      5. dispatch events after commit; handlers as in step 1
  frame boundary (after all substeps drained, before next frame):
      install validated script-set swap, if any (§4)
```

This refines `script-bindings.md` §2.3: its `script_tick` before the
substep loop becomes **per-substep** `on_step`, and its `on_tick`
becomes the presentation-only `on_tick_frame`. A script that needs
"every second" says `if step_count() % 1 == 0` inside `on_step` (or
uses `sim_time()` from the committed state), not "on the next
rendered frame". Quest transitions move from IMMEDIATE to
**authoritative-schedule**: they may be *requested* from any
handler, but the host applies them only inside the fixed-step
schedule (immediately for HUD text, at the next substep boundary for
state that feeds spawns/thrust). `set_warp`/`set_paused` are edge
inputs like keys: recorded against the current substep in the
replay log (§5), applied as edges, never as continuous wall-time
signals.

### 1.4 Enforcement, not convention

- Bindings check their call context. A DEFER/STAGED/RNG/quest call
  from a presentation context returns `false` and sets
  `last_error()` (debug builds may assert). The current shared
  `Arc<Mutex<ScriptStateInner>>` makes context invisible; the real
  host must pass a context token (authoritative vs. presentation)
  into the engine scope.
- A CI grep gate, mirroring `determinism.md` §3: no script binding
  may read `Time`, `Instant`, `SystemTime`, or `thread_rng`; the
  only time source in `stellar-scripting` is the committed
  `sim_time_s`/`step_count` written by the fixed-step system.
- Script execution budget (`set_max_operations` etc., already set
  in `new_engine`) must be identical for compile and run and
  recorded in the replay header; on budget exhaustion the handler
  is aborted and its queued commands are rolled back to the
  queue length at handler entry, so an abort is deterministic
  rather than "whatever it managed to queue first". (Rhai
  functions may be *volatile* — e.g. time — and must be marked so
  the optimiser never hoists/caches them; see Sources.)

---

## 2. Script state and save/load: snapshot, don't re-derive

### 2.1 The partition

ADR-0007's principle generalises: **serialise everything that can
influence a future substep; re-derive everything that is a pure
function of serialised state.** For scripts:

| Serialise (new `"scripting"` SnapshotSection) | Re-derive on load |
|---|---|
| Quest state per id: `BTreeMap<quest_id, state>` (sorted) | Compiled ASTs — recompile from source, validate all-or-nothing |
| Durable script variables: `BTreeMap<script_path, BTreeMap<key, Value>>`, typed (int/float/string/bool/array), written only from authoritative handlers | HUD messages, message expiry timers (real seconds), `last_error()` |
| Staged tuning block (thrust/damping/phaser/shield/torpedo params) as applied; pending staged writes flushed at the save boundary | Logs (`ScriptStateInner.logs`) — presentation/debug only |
| Script RNG state word(s) (`u64`, §3), per stream, zero rejected | `AccelCache` analogue: cached distances/lookups — recompute from `bodies` |
| Trigger registration + edge state: handle → `{center, body, radius, inside: bool}`; registration rebuilt from source, `inside` restored | Pending DEFER queue: must be **empty** at a substep boundary; save is deferred to the next boundary if not |
| Script-set identity: path → `{source_hash, state_schema_version}`; content/spec version | `sim_time` — from `world.sim_time_s` / `step_count`, never a separate clock |

Two consequences are non-obvious and load-bearing:

- **Rhai locals are not state.** Script-local variables die with
  the AST (as `scripting.md` §5 already designs). Any counter a
  quest needs across substeps must live in host script variables
  or quest state via bindings — which is precisely what makes it
  serialisable and reload-survivable. A script that keeps its
  progress in a local and "works" only until reload is a bug by
  construction.
- **Save only at substep boundaries** (ADR-0007 §2 invariant,
  extended): after the drain, after events, `external_accel` zero,
  DEFER queue empty, no handler in flight. On load, build the
  complete replacement state and swap only on full success, as
  ADR-0007 §5 requires; a newer `state_schema_version` or a
  script-set hash mismatch against the files on disk is a typed
  error (`ContentSpecMismatch` analogue), not a silent run of new
  code against old state.

### 2.2 Why "re-run from a checkpoint" is not the load path

It is tempting to treat scripts as pure functions of history and
rebuild their state by re-executing from step 0. That works only
for *replay* (§5), where the whole run is re-executed from the
initial snapshot with the recorded input log. It fails as a
save/load strategy because:

- Script side effects are not idempotent: `on_load` re-offers
  quests, `spawn_body` double-spawns, `complete_quest` guards on
  state that does not yet exist during the re-run.
- Side effects depend on *intermediate* physics state (a contact
  that happened at step 412), so re-derivation requires the full
  physics history anyway — i.e. a full replay, not a load.
- A script edit between save and load would silently change the
  re-derived history; snapshot state is explicit about the version
  it was produced under.

So: **load restores serialised script state; replay re-executes
from step 0.** Hot reload (§4) is a third operation that preserves
serialised state and changes only behaviour. The three must not be
conflated — most script-determinism bugs come from treating one as
another.

### 2.3 What the current scaffold gets wrong here

`ScriptStateInner` derives `Serialize`/`Deserialize`, but nothing
serialises it, and its fields are the wrong shape for the table
above: `time` is wall-clock (§7), `markers` are drained
record-only requests with no DEFER semantics, and `thrust_scale`
is a single last-write-wins slot rather than a staged block. The
section must be redesigned around §2.1, not wrapped as-is.

---

## 3. Seeded RNG for scripts: no wall clock, no hash order

### 3.1 One host-owned stream, explicit state

Scripts get no RNG of their own. The host owns a script RNG —
reuse the integer-only `xorshift64*` pattern from
`crates/stellar-demo/src/system.rs` (`determinism.md` §6) — with
`u64` state serialised in the `"scripting"` section. Bindings:

```rhai
rng_next() -> int            // raw u64 word
rng_f64() -> float           // top 53 bits / 2^53 (exact, as system.rs)
rng_range(lo: float, hi: float) -> float   // integer mapping only
rng_int(lo: int, hi: int) -> int
```

Rules:

- **Seed derivation is deterministic and stable.** Master seed
  comes from the snapshot/replay header; a per-script stream is
  derived as `master_seed ^ stable_hash(script_path)` with a fixed
  integer hash (e.g. FNV-1a over the path bytes). Never `HashMap`'s
  `RandomState` (per-process random seed), never a port/host name.
- **Draw order is schedule order.** Draws happen only inside
  authoritative handlers, scripts in sorted-path order, handlers
  in registration order, substeps in `k` order. No draws in
  `Update`, no parallel script execution. Record the draw count
  per checkpoint in debug replay logs to localise divergence.
- **Zero state is illegal** for xorshift; load rejects a saved
  zero word instead of "fixing" it (ADR-0007 §3 precedent).
- **Integer-only mappings.** `ln`/`exp` in a `range_log` analogue
  is libm-dependent across glibc/musl/compiler-rt/wasm
  (`determinism.md` §6) and is banned from authoritative draws;
  use integer bit tricks or precomputed tables if a log-uniform
  draw is ever needed. `rng_f64` uses only shifts and one exact
  division by `2^53`.
- **Do not enable ambient randomness.** No `rhai-rand` package,
  no `BasicTimePackage`/`timestamp` in the script engine
  (`Engine::new()` raw, as today), no `Math::random`-style
  builtins. If a future Rhai feature adds one, the grep gate
  (§1.4) catches it.

### 3.2 The only clock is the step counter

`get_time()` as implemented reads wall-clock `elapsed_secs_f64`
set from `Update`. It must be replaced by:

- `step_count() -> int` — `PhysicsWorld::step_count`, the replay
  clock (`determinism.md` §1 prefers it over accumulated
  `sim_time_s`).
- `sim_time() -> float` — `PhysicsWorld::sim_time_s`, last
  *committed* value. Between substeps it is frozen; it advances
  only by fixed `dt` per substep, warp included in the number of
  substeps, not in `dt`.

Scripts gate on `step_count()` (exact) and use `sim_time()` only
for display/derived values that are re-checked against
`step_count`. Neither may be read from a presentation handler to
decide state (§1.3). The name `get_time` should be deleted, not
aliased: an alias invites the §7 trap back in.

### 3.3 No hash iteration anywhere in the path

- Host script state: `BTreeMap` keyed by script path / quest id /
  variable key (as in `ScriptRegistry`, which already uses
  `BTreeMap<String, Arc<AST>>` — keep it that way).
- Binding returns that feed decisions are ordered: `body_ids()`
  in insertion order, `active_quests()` and `ports_for()` sorted
  by id, event dispatch in canonical event order
  (`determinism.md` §3). If a `HashMap` lookup is ever needed,
  its output passes through a fixed-order sort before it can
  influence state; never iterate `values()`/`keys()`.
- Rhai maps themselves iterate in sorted-key order, which is
  safe — but scripts must not rely on insertion order of a host-
  built map; the host builds maps in sorted order regardless.
- Tests must include a two-process run (`determinism.md` §3, §7):
  in-process double-runs do not exercise per-process hash seeds
  or environment drift.

---

## 4. Reload during play: preserve state, swap behaviour

### 4.1 The barrier

`stellar-scripting` already does the right *compile* half:
`try_reload_all` builds a candidate registry and installs it only
if every changed script parses; a bad edit keeps the last good
set. The missing half is *when* the swap is visible. The swap
must land at the frame boundary in §1.3 — after the last substep
drain and event dispatch of the frame, before the next frame's
authoritative tick — never in `Update` mid-frame (as
`poll_script_events` does today), and never between a DEFER drain
and its step. A command already queued by the old handlers is a
host-typed queue entry, not script code, and drains normally
under the new handler set.

### 4.2 Preserve state by default

On a successful reload:

- **Preserved:** quest state, script variables, staged tuning,
  trigger edge-state (`inside` flags), script RNG words, pending
  DEFER queue. Reload changes behaviour, never progress.
- **Re-registered atomically:** all handlers (`on_step`,
  `on_contact`, `on_dock`, radius triggers) are rebuilt from the
  new ASTs as one set. A half-reloaded handler set must never
  dispatch.
- **Not re-run:** `on_load`. It fires once per scene load, not per
  edit. (Re-running it would re-offer quests and double-spawn
  scenario bodies — §2.2.) A script that needs to re-initialise
  does so by inspecting host state in `on_step`, e.g.
  `if script_var("initialised", false) == false { … }`.
- **Versioning:** the reload records the new source hash and
  `state_schema_version` per script. If the new script bumps its
  state-schema version, the reload is **rejected live** (last-good
  keeps running, HUD/log diagnostic) and takes effect on the next
  scene load — the only moment `on_load` runs and state may be
  (re)initialised cleanly.

### 4.3 Rewind-reload (advanced, not v1)

"Re-run from a checkpoint" is the only semantics that can apply a
state-schema change mid-play: keep a ring of substep-boundary
checkpoints (world + script section + input-log tail), and on an
explicit *reload-and-rewind* restore the nearest checkpoint at or
before the edit and re-execute forward with the recorded inputs
and the new script set. This is replay with a shorter horizon
(§5), with the same bitwise acceptance test. It costs memory
(one full snapshot per checkpoint) and is deferred until a
content workflow actually needs it; v1 reload is §4.2 only.

---

## 5. Test strategy: scripted input logs replay bitwise

### 5.1 Log format (extends `determinism.md` §7)

```text
header: {
  format: "stellar-replay", version: 1,
  binary: "<git sha + cargo --version + target triple>",
  scripts: [ { path, source_hash, state_schema_version } ],  // sorted
  rng: { master_seed, script_stream_version },
  step: { integrator: "Yoshida4", softening: <f64> }, dt: 1.0,
  initial: <snapshot envelope>          // includes "scripting" section
}
records: [   // one per substep, in order
  { step: k, ship_external_accel: [x, y, z],   // resolved, f64
    edges: [ { "warp": 10 } | { "pause": true } | … ] }  // step-indexed
]
checkpoints: [ { step: k, state_hash, script_state_hash, rng_word } ]
```

Scripts are *deterministic functions of state*, not external
inputs, so the log records only what scripts cannot derive:
resolved ship thrust, warp/pause/scene edges, and (for
autopilot scripts) nothing else — a scripted ship's thrust is a
*result* the runner verifies, not an input it feeds. Any
external event (e.g. a designer clicking a quest button in a
live session) is recorded as a step-indexed edge; wall-clock
timestamps are banned from the log.

### 5.2 Runner and assertions

Headless, no Bevy `Update`, no window: drive the exact §1.3
order — authoritative tick → drain → step → events — from the
initial snapshot.

1. **Twice in one process**, compare `to_bits()` of every `Body`
   field, ordered ids, `next_id`, `step_count`, `sim_time_s`, plus
   the script section (quest states, script variables, staged
   params, RNG word, trigger flags). No tolerance.
2. **Save at step 500, load into a fresh world, continue** —
   bitwise equal to the uninterrupted run (ADR-0007 §4 shape,
   now including scripts).
3. **Separate process** replays the same log and matches
   checkpoint hashes — catches hash seeds, environment, and
   build-flag drift.
4. **Frame-rate invariance:** replay the same log under a
   harness that simulates 30 / 60 / 144 fps frame batching
   (different substep counts per frame). Hashes must be identical;
   this is the regression test for §7.
5. **Reload tests:** behaviour-only edit mid-run preserves quest
   state, script variables, RNG word, and trigger arming, and
   does not double-spawn; a broken edit keeps the last good set
   (`registry` tests already cover the compile half — extend to
   the boundary/install half); a state-schema bump is rejected
   live.
6. **Context tests:** a presentation handler calling a DEFER /
   STAGED / RNG binding is rejected and leaves state unchanged;
   `get_time()` no longer exists; a grep gate fails the build if
   `elapsed_secs` / `SystemTime` / `thread_rng` appear in
   `stellar-scripting`.

### 5.3 State hash (extension of `determinism.md` §7)

`script_state_hash` covers, in fixed order: quest ids sorted
with their state discriminants; script variables sorted by
`(script_path, key)` with `to_bits()` for floats; staged params
by `to_bits()`; RNG word(s); trigger handles sorted with their
`inside` flags. It excludes logs, HUD timers, `last_error()`,
and presentation state by construction. Finiteness is validated
before hashing, as for physics state.

### 5.4 Coverage

Scripted scenarios must include: no-thrust; ship thrust held for
many substeps (the frame-hold case); quest offer → start →
complete via a radius trigger and a dock; script-spawned body
that later contacts; RNG-driven placement in the quest (§6);
reload at a substep boundary mid-quest; save/load mid-dock with
an active quest. Fuzz: seeded per-substep script decisions
drawn only from the script RNG, run twice, bitwise compare
(`determinism.md` §10 pattern, in the scripting test crate).

---

## 6. Worked example: a scripted quest that replays bitwise

The quest below (in the style of `script-bindings.md` §5) makes
every decision from `step_count()`, committed state, and the
seeded RNG. It uses the proposed `on_step` / `rng_*` bindings
from §§1.3/3.1; quest transitions are applied by the host inside
the fixed-step schedule.

```rhai
// delivery_veyra.rhai — behaviour only; durable state lives host-side.
on_load(|| {
    set_thrust_scale(1.25);                 // STAGED
    quest_offer("delivery");                // authoritative schedule
    set_objective("Deliver the crate to Veyra.");
});

on_enter_radius(find_body("Veyra"), 2.0e8, 0, |ev| {
    if quest_state("delivery") == "offered" {
        start_quest("delivery");            // once, edge-triggered
        set_objective("Dock at the Veyra station.");
    }
});

on_step(|| {
    // Deterministic by construction: step_count and the seeded
    // stream, never wall time, never frame count.
    if quest_state("delivery") == "active"
        && script_var("escort_spawned", false) == false
        && step_count() >= 100 {
        // One draw, at one fixed step, from the "delivery" stream.
        let offset = rng_range(8.0e7, 1.2e8);
        let escort = spawn_body("Escort", "ship", 2.0e5, 20.0,
            [offset, 0.0, 0.0], [0.0, 50.0, 0.0]);   // DEFER
        set_script_var("escort_spawned", true);
        set_script_var("escort_id", escort);
    }
    // Presentation-only concern would go in on_tick_frame, not here.
});

on_dock(|ev| {
    if quest_state("delivery") == "active" {
        complete_quest("delivery");         // state guard: no double-fire
        set_objective("");
    }
});
```

Replay acceptance for this quest:

- Header records `scripts: [{ path: "delivery_veyra.rhai",
  source_hash: …, state_schema_version: 1 }]`, master seed `42`,
  initial snapshot (quest `unavailable`, RNG word initialised).
- Run A: 1000 substeps, ship thrust from the log. The escort
  spawns at step 100 in both runs, at the same `offset` (one
  `rng_range` draw from the same word), materialises at the
  step-100 drain, and `script_state_hash` at checkpoints
  100/500/1000 matches Run B and the save-at-500-then-load run.
- A frame-rate harness (§5.2.4) that batches substeps
  differently produces identical hashes, because the spawn
  decision is `step_count() >= 100`, not "after 100 frames".
- Editing the escort mass mid-run (behaviour-only) reloads at a
  frame boundary, preserves `escort_spawned` (no second escort),
  and the new mass applies to *future* spawns only.

## 7. The trap: `get_time()` in the render loop

The current scaffold is the anti-example, kept here so nobody
"fixes" it by renaming:

```rust
// crates/stellar-scripting/src/lib.rs — Update system, every frame
fn update_script_time(state: Res<ScriptState>, time: Res<Time>) {
    state.set_time(time.elapsed_secs_f64());   // WALL CLOCK
}
// crates/stellar-scripting/src/bindings.rs
engine.register_fn("get_time", move || -> f64 { state.lock()…time });
```

```rhai
// Looks innocent. Breaks everything.
if get_time() > 10.0 {
    set_thrust(2.0);          // fires at a frame-rate-dependent step
    spawn_marker(1.0, 2.0, 3.0);
}
```

Why it diverges: `elapsed_secs_f64` is real time since startup —
it includes pauses, hitches, vsync waits, and the frame that
happens to cross the threshold. At 30 fps the threshold crosses
between substeps 9 and 10 of one frame; at 144 fps it crosses
mid-frame after a different number of substeps have drained; the
replay runner has no wall clock at all, so the condition fires
never (or at a step the log never predicted). `set_thrust` then
applies last-write-wins *per frame* into a shared `Mutex` that
`Update` and the script write concurrently — order itself is a
race. Save/load cannot capture "how long the window has been
open", and warp changes sim-time-per-wall-time, so even the
*meaning* of the threshold is undefined.

The fix is §3.2 + §1.3, not a better clock: delete `get_time`,
gate on `step_count()` inside `on_step`, and let `sim_time()`
report only the last committed value. If a designer truly needs
"ten simulated seconds", that is `step_count() >= 10` at fixed
`dt = 1.0` — exact, warp-independent in step terms, and replayable.

Secondary traps of the same family, banned by the same gate:
`message(text, duration)` expiry in real seconds is fine *only*
because it never feeds state; the moment a script polls "is the
message still up?" to decide a substep action, it has re-imported
wall clock through the back door.

---

## 8. Gap checklist (research only — nothing here is implemented)

| # | Gap | Fix |
|---|---|---|
| 1 | `get_time()` reads `Time::elapsed_secs_f64()` from `Update` (`lib.rs`, `bindings.rs`) | Replace with `step_count()` / committed `sim_time()`; delete `get_time` (§3.2, §7) |
| 2 | No authoritative invocation; `poll_script_events` swaps scripts in `Update` | Per-substep `on_step`; swap at frame boundary (§1.3, §4.1) |
| 3 | `on_tick` once per rendered frame can affect state (`script-bindings.md` §2.3) | Split into authoritative `on_step` + presentation-only `on_tick_frame` (§1.3) |
| 4 | Quest transitions IMMEDIATE (`script-bindings.md` §3.7) | Apply inside fixed-step schedule; HUD text stays immediate (§1.3) |
| 5 | `ScriptStateInner` not serialised; wrong shape (wall `time`, drained `markers`, last-write `thrust_scale`) | New `"scripting"` SnapshotSection per §2.1 |
| 6 | No script RNG; ambient randomness not yet excluded | Host-owned seeded stream, §3.1; grep gate for `thread_rng`/`rhai-rand`/`timestamp` |
| 7 | No script state-schema versioning; reload would re-run `on_load` if wired naively | Preserve state, re-register handlers, reject schema bumps live (§4) |
| 8 | No scripted-input replay log / script state hash | Extend `determinism.md` §7 per §5 |
| 9 | ADR-0013 does not exist | Ratify §§1–4 (schedule, state section, RNG, reload) as ADR-0013 |

## 9. Open questions for ADR-0013

1. **Quest transition application point:** authoritative tick
   only, or may an event handler apply a transition for the
   *next* substep? (This document: next substep, uniformly.)
2. **Script variable value types:** closed set (int/float/string/
   bool/array-of-those) vs. full Rhai `Dynamic` — closed set is
   serialisable and hashable; `Dynamic` is not, in general.
3. **Checkpoint ring for rewind-reload (§4.3):** cadence, depth,
   memory budget — deferred until a workflow demands it.
4. **Multi-ship:** `ship_id()` / `body 0` defaults assume one
   ship (`script-bindings.md` §7.5); script RNG streams and
   trigger state must then key by ship id, not a global.
5. **WASM:** no file watcher; scripts embedded and compiled the
   same way (`scripting.md` §5). The schedule/state rules are
   unchanged — only the reload trigger differs.

## Sources

- Project contracts: `docs/research/determinism.md` (§1 fixed
  step, §3 hash order, §5 `float_roundtrip`, §6 RNG, §7 replay);
  `docs/research/script-bindings.md` (§2 tiers/schedule, §3.7
  quests, §5 example); `docs/research/scripting.md` (§5
  durable-state-in-`ScriptState`, validate-then-swap reload);
  `docs/adr/0007-snapshot-schema.md` (§2 boundary invariant, §3
  sections/RNG word, §4 bitwise definition);
  `docs/adr/0006-contacts-and-attachments.md` (§3 ordering rules).
- Current code audited: `crates/stellar-scripting/src/lib.rs`
  (`update_script_time` wall clock in `Update`),
  `src/bindings.rs` (`get_time`, record-only state),
  `src/registry.rs` (`BTreeMap` + validate-then-swap — kept).
- Gaffer on Games, *Fix Your Timestep!* (fixed-step accumulator;
  frame rate must not decide simulation steps):
  https://gafferongames.com/post/fix_your_timestep/
- Gaffer on Games, *Deterministic Lockstep* (send inputs, not
  state; same inputs → same simulation):
  https://gafferongames.com/post/deterministic_lockstep/
- GGPO Developer Guide, *Game State and Inputs* (state vs. inputs
  as the replay unit): https://github.com/pond3r/ggpo/blob/master/doc/DeveloperGuide.md
- Rhai, *Volatility Considerations* (time-like functions are
  volatile — never hoisted/cached as pure):
  https://rhai.rs/book/engine/optimize/volatility.html
- Rhai, *Timestamps* / *rhai-rand* (ambient time/randomness exist
  only via opt-in packages — hence the exclusion rule, §3.1):
  https://rhai.rs/book/language/timestamps.html ,
  https://rhai.rs/book/lib/rhai-rand.html
- Rust RFC 3514, *Float semantics*; `serde_json` `float_roundtrip`
  feature; Collange et al., ParCo 2015 (parallel reduction
  reproducibility) — as cited in `determinism.md` §§2–5.
