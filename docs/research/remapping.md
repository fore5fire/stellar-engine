# Input Remapping: binding tables, capture UI, persistence, and the determinism seam

**Status:** Research brief / design recommendation. No engine or demo code changed.
**Scope:** Keyboard / mouse / gamepad remapping for `stellar-demo`, built on the
`ShipIntent` seam from `docs/research/gamepad.md` §3 and implemented in
`crates/stellar-demo/src/intent.rs` and `crates/stellar-demo/src/intent_gamepad.rs`.
**Baseline read:** `docs/research/gamepad.md` (§3 intent seam, §4 Xbox table, §5
remapping hook), `docs/research/determinism.md` §7 (replay input log),
`docs/adr/0007-snapshot-schema.md` (§1 envelope, §3 demo sections),
`crates/stellar-demo/src/intent.rs` (hard-coded keyboard bindings in
`keyboard_intent`), `crates/stellar-demo/src/intent_gamepad.rs`
(`GamepadMapping` / `GamepadIntentConfig` — already data, not code),
`crates/stellar-demo/src/save.rs` (demo `"demo"` snapshot section, F5/F9).

> **State of the code today.** The gamepad side is halfway there:
> `GamepadMapping` is a fixed struct of `GamepadAxis`/`GamepadButton` fields
> with `Default` = the Xbox table, and `extract_sample` /
> `intent_from_sample` are pure functions of `(sample, config)`. The keyboard
> side is not: `keyboard_intent` hard-codes `KeyCode::KeyW` etc., and
> `mouse_capture` / `mouse_intent` hard-code `Escape`, `MouseButton::Left`
> and `MOUSE_SENSITIVITY`. Remapping therefore means *extracting* the
> keyboard/mouse tables into the same shape as `GamepadMapping`, not
> inventing a second mechanism. Nothing below requires `ShipIntent`,
> `apply_intent`, `apply_thrust`, or `stellar-physics` to change.

---

## 0. Recommendation (TL;DR)

1. **One binding set per device family, read only by producers.**
   `KeyboardBindings`, `GamepadBindings` (the existing
   `GamepadIntentConfig`, extended), and `MouseBindings` resources. Every
   producer looks the physical input up from its table; no producer
   hard-codes a `KeyCode`, `MouseButton`, `GamepadAxis`, or
   `GamepadButton`. `ShipIntent` stays device-free, exactly as it is.
2. **Actions, not keys.** Bindings map a semantic `Action` (e.g.
   `ThrustForward`, `WarpStepUp`) to a device binding. Analog axes bind
   differently per family: a keyboard axis is a positive/negative *pair* of
   keys; a pad axis is one `GamepadAxis` plus an invert flag.
3. **Capture, don't type.** A remap UI enters a *capture state* for one
   action and takes the next fresh input as the binding. Capture runs
   *before* the producers and suppresses them for the frame, so pressing a
   key to bind it cannot also fly the ship.
4. **Conflicts are rejected at capture time and resolved deterministically
   on load.** A duplicate physical binding never silently steals an action;
   loading a table resolves clashes in fixed action-declaration order,
   first claim wins.
5. **Persist in the snapshot, but keep bindings out of the physics.**
   A new `"bindings"` demo snapshot section (ADR-0007 §3), versioned,
   stored as demo-owned string names — never as Bevy enum derives. Same
   atomic write path as quicksave; validated before any swap.
6. **The determinism rule (the trap):** the replay log records the
   *resolved `f64` `ship_external_accel` per substep*, never keys, axes,
   or binding tables (`docs/research/determinism.md` §7). Remapping lives
   entirely *above* `ShipIntent`, so a remap can only change future
   resolved accel, which the log already captures. Bindings must never
   enter the replay header, the state hash, or the engine payload, and a
   binding change applies only at a frame boundary — never between
   producers, never inside `step_physics`.

---

## 1. The `ShipIntent` seam: producers read bindings, not raw keys

The seam already exists and is correct. What remapping adds is one layer
*inside* each producer:

```text
device state (ButtonInput<KeyCode>, Query<&Gamepad>, AccumulatedMouseMotion)
        │  read through the family's binding table
        ▼
producer (keyboard_intent / mouse_intent / gamepad_intent)
        │  writes only ShipIntent (device-free)
        ▼
apply_intent (attitude + edge actions, once per frame)
        ▼
step_physics -> apply_thrust (frozen intent, per substep, no input reads)
```

Rules that follow from the existing code and must not regress:

- **Sampling is once per rendered frame, never per substep.**
  `intent.rs` header: intent is sampled once, `apply_thrust` reads the
  frozen value. A binding lookup is part of that one sample; do not poll
  `ButtonInput`/`Gamepad` from a "binding refresh" system inside
  `step_physics`.
- **Merge semantics are unchanged.** `ShipIntent::merge` adds continuous
  fields, clamps thrust length to 1.0, ORs `boost`, first-writer-wins on
  edges. Binding changes must not change merge order: producers keep the
  chain `reset_intent -> (keyboard, mouse, gamepad) -> apply_intent`.
- **The `--bench` guard is producer-side, not binding-side.** Warp/pause
  edges are suppressed while `bench.active` in `keyboard_intent` /
  `intent_from_sample` regardless of which key/button is bound. A remap
  must never be able to bind around the bench guard.
- **Pure translation functions stay pure.** `thrust_from_keys`,
  `attitude_rate_from_mouse`, `intent_from_sample` take booleans/values,
  not `Res<ButtonInput<_>>`. Remapping only changes *how booleans/values
  are derived* from device state — the pure functions, and their unit
  tests, are untouched. This is what keeps remapping testable headless
  (gamepad.md §7.12: `Gamepad` fields are `pub(crate)`).
- **No input synthesis.** Never write a fake `ButtonInput<KeyCode>` or
  `AccumulatedMouseMotion` from a pad or from capture. Capture writes
  bindings, not input (gamepad.md §7.8).

The keyboard refactor this implies: `keyboard_intent` becomes
`keyboard_intent(keys, bindings: Res<KeyboardBindings>, …)` and derives
`forward = keys.pressed(bindings.thrust_forward)` etc. The pure
`thrust_from_keys(forward, reverse, …)` call is unchanged.

---

## 2. Binding model

### 2.1 Actions

One closed enum, in a fixed declaration order (the order is load-bearing:
it is the deterministic conflict-resolution order in §4.3 and the UI row
order). Actions are named after intent, not after devices:

| Group | Actions |
|---|---|
| Thrust (continuous) | `ThrustForward`, `ThrustReverse`, `StrafeRight`, `StrafeLeft`, `VerticalUp`, `VerticalDown` |
| Look (continuous) | `LookX`, `LookY` (pad axes; mouse look is motion, §2.3), `RollLeft`, `RollRight` (pad buttons) |
| Boost | `Boost` |
| Warp | `WarpSet1`, `WarpSet2`, `WarpSet3`, `WarpSet4` (absolute, `WarpIntent::Set`), `WarpStepUp`, `WarpStepDown` (`WarpIntent::Step`) |
| Toggles (edges) | `PauseToggle`, `HudToggle`, `OrbitToggle` |
| Mouse (special) | `MouseCaptureToggle` (Escape / click), `Look` (mouse motion + sensitivity) |
| Reserved | `Confirm`, `Cancel` (pad South/East by default; no flight effect, menus later — gamepad.md §4) |

Keyboard binds `WarpSet1..4` and leaves the step actions unbound; the pad
binds the step actions and leaves `WarpSet*` unbound. Unbound is a legal
state for every action except the mouse-look motion itself — an action
with no binding in a family simply contributes nothing from that family.

### 2.2 Binding kinds

```rust
/// One physical input, device-agnostic. The device is implicit in the
/// variant; a binding table for one family only ever holds its own
/// variants (validated on load).
pub enum Binding {
    Key(KeyCode),                       // keyboard family
    MouseButton(MouseButton),           // mouse family
    PadButton(GamepadButton),           // gamepad family
    PadAxis { axis: GamepadAxis, inverted: bool },  // gamepad analog
}
```

Axis handling differs by family, deliberately:

- **Keyboard axes are pairs.** `StrafeRight`/`StrafeLeft` (etc.) are two
  digital bindings; the producer computes `right - left` as
  `thrust_from_keys` already does. Capturing "strafe" captures two keys
  in sequence (§3.2). There is no keyboard analog axis.
- **Pad axes are one axis + invert.** Capturing an axis takes the first
  axis deflected past the capture threshold; the sign of that first
  deflection sets `inverted` so that "push up to go up" captures the
  right polarity without the user thinking about gilrs stick-Y sign
  (the sign table in `intent_from_sample` stays the single place where
  polarity is decided; `inverted` only flips the raw value before it).
- **Triggers are buttons in the model, analog in the sample.** As today,
  `ThrustForward`/`ThrustReverse` bind `RightTrigger2`/`LeftTrigger2`
  (`GamepadButton`, analog `get()`), while `Boost` binds the digital
  `LeftTrigger`/`RightTrigger` (`pressed()`). The binding kind does not
  decide analog vs. digital — the *action* does, via `extract_sample`.
  A remap may move `ThrustForward` to a stick axis, but never to a
  digital-only button without changing the producer; capture therefore
  restricts analog actions to analog-capable inputs (axes and analog
  triggers) and digital actions to buttons/keys. See §3.3.

### 2.3 Mouse is special, on purpose

Mouse look is *motion*, not a binding target: there is no key to capture
for "look". `MouseBindings` holds only `sensitivity` (f32, replacing the
`MOUSE_SENSITIVITY` constant), `capture_toggle: KeyCode` (Escape by
default) and `capture_button: MouseButton` (Left by default). The capture
UI edits these as ordinary rows except `Look`, which edits a numeric
field. Mouse must never capture/release the cursor from a pad binding
(gamepad.md §1, §4): `MouseBindings` is read only by `mouse_capture` /
`mouse_intent`.

### 2.4 Tables are fixed structs, not maps

Keep the `GamepadMapping` precedent: one named field per action, in
declaration order. Do **not** switch to `HashMap<Action, Binding>` —
ADR-0007 §4 bans `HashMap` iteration feeding order-dependent behaviour,
and conflict resolution (§4) and serialization (§5) both need a stable
order. `KeyboardBindings` and `MouseBindings` follow the same shape.
`GamepadIntentConfig` (mapping + deadzones + `look_rate`/`roll_rate`)
becomes `GamepadBindings` unchanged in spirit; deadzones and rates are
producer *shaping*, so they live in the same persisted table (§5).

---

## 3. Capture-based remap UI

### 3.1 States and schedule

The UI is a demo-side overlay (one `Text`/widget list of action rows,
keyboard- and mouse-operable first; pad navigation via `InputFocus` is
the gamepad.md §6 "later" work and must not gate this). It is a
presentation layer over the binding resources — it never writes
`ShipIntent` and never synthesises input.

```text
PreUpdate:  remap_capture        // if capturing, consume the first fresh input
Update:     reset_intent -> (keyboard_intent, mouse_intent, gamepad_intent)
                           -> apply_intent -> step_physics
```

Capture is a `RemapCapture` resource: `Idle` or
`Capturing { action, family, phase }`. Two properties are load-bearing:

1. **Capture consumes before producers.** `remap_capture` runs first and
   sets a "consumed this frame" flag; while in `Capturing`, the three
   producers write nothing (the frame's intent stays `reset_intent`'s
   zero). This is what prevents the key pressed to *bind* thrust from
   also *thrusting*, and the stick pushed to bind an axis from also
   looking around.
2. **Only fresh inputs count.** A key held when capture starts must not
   immediately bind: keyboard requires `just_pressed` after capture
   entry; axes require crossing the capture threshold (0.6) from below
   (a `Capturing` entry snapshot records the current value). Requiring
   a release-then-press between the two phases of a pair capture (§3.2)
   prevents one held key binding both slots.

Escape cancels capture and is *never* bindable (reserved, §4.1). A
10-second timeout returns to `Idle` without changing the table. Cancel
and timeout leave the previous binding untouched — capture only commits
on a successful, conflict-free result (§4.2).

### 3.2 Flow per binding kind

- **Digital action (key / pad button / mouse button):** prompt
  "Press a key or button for *Pause*…" → first fresh input of the
  selected family commits (or is rejected as a conflict, §4.2).
- **Keyboard axis (pair):** two prompts — "Press the *positive* key
  (e.g. D)…" then, after release, "…and the *negative* key (e.g. A)…".
  Both must differ from each other and from every other binding.
- **Pad axis:** prompt "Deflect the stick for *Strafe*…" → first axis
  past threshold captures, with `inverted` set from the deflection sign.
  The UI shows the captured axis name and a flip toggle for correction.
- **Reset row:** per-action "Reset" restores the default-profile binding
  for that action; a global "Reset all" restores the whole family
  profile (§6). Reset is itself a commit (frame-boundary, §3.4).

### 3.3 Capture eligibility

Capture rejects, with a HUD row flash rather than a silent drop:

- Reserved inputs (§4.1).
- The wrong kind for the action: an axis for a digital action, a
  digital button for an analog axis action (except analog triggers,
  which are `GamepadButton` but legal for thrust actions).
- A physical input already bound to another action (§4.2).

### 3.4 Commit is atomic and frame-boundary

A successful capture edits a *staged* copy of the family table; on
commit, the resource is swapped whole (`*bindings = staged`) at the top
of `Update`, before `reset_intent` — never mid-chain between producers,
never inside `step_physics`. Producers then read one consistent table
for the whole frame. The same rule applies to profile loads (§6) and
snapshot restores (§5). A binding change is therefore always "next
frame's producers see it; this frame is unaffected", which is what makes
the determinism argument in §7 hold trivially.

---

## 4. Conflict detection

### 4.1 Reserved inputs (never bindable)

| Input | Owner | Why |
|---|---|---|
| `Escape` | `mouse_capture` (cursor toggle) | Capture-cancel; binding it elsewhere breaks mouse release |
| `F5` / `F9` | `save.rs` quicksave / quickload | System-level; a thrust binding on F5 would save on every press |
| Mouse motion | `mouse_intent` | Not a capturable binding (§2.3) |

`Confirm`/`Cancel` (pad South/East) are *reserved for menus* (gamepad.md
§4), not reserved inputs: they are bindable in the table but have no
flight effect until menus exist. Pad `Mode` stays unbound.

### 4.2 At capture time: reject, don't steal

If the captured input is already bound to another action, the capture is
**rejected**: the existing binding is kept, the new row shows
"Already bound to *X*", and the user must first unbind or rebind `X`.
Silent stealing is forbidden — it makes a remap session destroy bindings
the user did not intend to touch, and it hides mistakes. The same applies
to a pair capture whose positive and negative slots collide.

### 4.3 On load: first claim wins, in declaration order

A persisted table (profile file or snapshot section) may contain
conflicts from a hand-edited file or a future format change. Loading
validates the *whole* table in `Action` declaration order and resolves
deterministically:

1. Walk actions in declaration order; the first claim on a physical
   input wins.
2. A later action whose input is already claimed falls back to its
   **default-profile** binding for that action (not "unbound" — a
   missing action is worse than a known-good default), and the fallback
   is logged.
3. A pair whose positive == negative, or whose input is wrong-kind for
   the action, falls back the same way.
4. A whole-table validation result (how many fallbacks occurred) is
   surfaced once as a HUD message, not per action.

Because the walk is over a fixed struct order, the same file always
loads to the same table on every machine — no `HashMap` iteration, no
"last one in the file wins" (ADR-0007 §4 ordering rules).

### 4.4 Not conflicts (legal, by design)

- The same *axis* bound with opposite `inverted` on two actions is a
  conflict (§4.2/§4.3) — one axis cannot drive two intent fields; the
  merge would silently double-count it.
- Keyboard `WarpSet*` and pad `WarpStep*` both being bound is *not* a
  conflict: different families, and `ShipIntent::merge` is
  first-writer-wins on `warp` (keyboard runs first). Same-family
  duplicates of `warp` are the only warp conflict.
- `Boost` bound to both `ShiftLeft` and `ShiftRight` is one action with
  two slots (OR in the producer, as today) — model it as a two-slot
  binding, not two actions. Same for pad `Boost` (`LeftTrigger` /
  `RightTrigger`) and `RollLeft`/`RollRight` are separate actions.

---

## 5. Persistence in saves

### 5.1 Where: a new `"bindings"` snapshot section

ADR-0007 §3 gives demo state its own versioned sections, addressed by
name, ignored if unknown, migrated independently. Bindings fit exactly:

```json
"sections": {
  "demo":     { "version": 1, "data": { "orientation": …, … } },
  "bindings": { "version": 1, "data": {
      "active_profiles": { "keyboard": "keyboard-default",
                           "gamepad": "xbox-default",
                           "mouse": "mouse-default" },
      "keyboard": { "thrust_forward": "KeyW", "boost": ["ShiftLeft", "ShiftRight"], … },
      "gamepad":  { "strafe_axis": "LeftStickX", "forward_trigger": "RightTrigger2", … },
      "mouse":    { "sensitivity": 0.003, "capture_toggle": "Escape", "capture_button": "Left" }
  } }
}
```

- **Not in the `"demo"` section and not in the engine payload.** The
  `"demo"` section is `ShipControl` only (save.rs); bindings are
  user preference, not run state, and must never reach `stellar-physics`
  or the state hash (§7). A separate section also means a build that
  does not know bindings still loads the world, and vice versa.
- **Written with every quicksave** (F5) from the current binding
  resources, via the existing atomic path (`Snapshot::save` /
  `write_atomic`, temp file + `sync_all` + rename — save.rs).
- **Restored on quickload (F9)** only after the whole file validates,
  validate-then-swap like `ShipControl` (save.rs §"swapped only after
  the whole file … has validated"). A missing `"bindings"` section in an
  old save is not an error: keep the current in-memory tables.
- **Section versioning** follows ADR-0007: bump on shape change; a
  section newer than the build supports is a typed error for that
  section only (world still loads, bindings kept). Binding decode is
  *tolerant per entry*: an unrecognised device name falls back to that
  action's default and is logged, rather than failing the load — bindings
  are presentation, not authoritative state, so the ADR-0007
  "never partially restore" rule applies to the *table as a whole*
  (all-or-nothing commit), not to individual entries.

### 5.2 Encoding: demo-owned string names, not Bevy serde derives

`intent_gamepad.rs` already documents why: `GamepadAxis`/`GamepadButton`
are only serde-gated behind bevy's `serialize` feature, which the
workspace does not enable, and `KeyCode`/`MouseButton` have the same
gating. Enabling `bevy/serialize` just for this would pull in reflect
machinery the demo does not otherwise use. Instead:

- Encode each binding as a **stable string name** (`"KeyW"`,
  `"DPadUp"`, `"LeftStickX"`, `"Left"`) — the `Debug` form of the enum
  variant, written by a demo-owned `binding_to_name` and parsed by a
  demo-owned exhaustive `name_to_binding` match table.
- Unknown name → per-entry fallback (§5.1). New Bevy variants a future
  build adds are simply unparseable until the match table grows, which
  fails *safe* (default) rather than *loud* (refused load).
- Numbers (deadzones, `look_rate`, `roll_rate`, mouse sensitivity) are
  plain `f32` in JSON via `serde_json`'s `float_roundtrip` codec, as
  elsewhere. Non-finite values are rejected on decode and fall back to
  defaults (ADR-0007 §5 rejects non-finite `f64` in physics state; the
  same hygiene applies here).

### 5.3 Also persist between saves (preference file)

Quicksaves are run state; remaps should survive a restart without one.
On every committed change (§3.4), write the same `"bindings"` payload to
`bindings.json` (next to `saves/`) through the same atomic writer.
Startup order: defaults → `bindings.json` (if present and valid) →
snapshot `"bindings"` section on quickload. The preference file is a
cache of the same data, never a second format; if it and a quicksave
disagree, the quicksave wins for that load (it is the older, explicit
snapshot) and the preference file is rewritten on the next commit.

### 5.4 What is *not* persisted

`ShipIntent` itself (frame-scoped, re-derived next frame — ADR-0007 §3),
`ActiveGamepad` (re-discovered from `GamepadConnectionEvent`),
`RemapCapture` state, and any per-frame sample. A load re-reads input
fresh; held keys at load time apply from the next frame, exactly as
today.

---

## 6. Default profiles

Profiles are complete, loadable tables — not diffs over defaults, so a
profile load is one atomic validation + swap (§3.4, §4.3). Switching
profiles is per family: keyboard, gamepad, and mouse profiles are
independent, and "reset" is per family or per action.

### 6.1 Keyboard default (today's `keyboard_intent`, made data)

| Action | Binding |
|---|---|
| Thrust forward / reverse | `W` / `S` |
| Strafe right / left | `D` / `A` |
| Vertical up / down | `R` / `F` |
| Boost | `ShiftLeft` or `ShiftRight` (two-slot) |
| Warp set 1 / 10 / 100 / 1000 | `1` / `2` / `3` / `4` |
| Pause / HUD / Orbit toggles | `P` / `H` / `O` |
| Mouse capture toggle / button | `Escape` / `Left` (reserved) |
| Quicksave / quickload | `F5` / `F9` (reserved, not in the table) |

### 6.2 Xbox default (`GamepadMapping::default`, gamepad.md §4)

| Action | Binding | Notes |
|---|---|---|
| Strafe | `LeftStickX` | analog |
| Vertical | `LeftStickY` | analog, up = +y |
| Thrust forward / reverse | `RightTrigger2` / `LeftTrigger2` | analog, `RT2 − LT2` |
| Look X / Y | `RightStickX` / `RightStickY` | `look_rate` 1.8 rad/s |
| Roll left / right | `LeftThumb` / `RightThumb` | fixed `roll_rate` 1.5 rad/s |
| Boost | `LeftTrigger` / `RightTrigger` (digital `pressed()`) | two-slot |
| Warp step up / down | `DPadUp` / `DPadDown` | `WarpIntent::Step(±1)` |
| Pause / HUD / Orbit | `Start` / `North` / `West` | edges, `just_pressed` |
| Confirm / Cancel (reserved) | `South` / `East` | no flight effect |
| Unbound | `Select`, `Mode`, `DPadLeft`, `DPadRight`, `C`, `Z` | future camera-view slots |

Deadzones ship with the profile, not as global constants:
stick 0.15, trigger 0.10 (the `intent_gamepad.rs` defaults), applied in
the producer's pure `apply_stick_deadzone` / `apply_trigger_deadzone`
— the producer applies exactly one deadzone, and `GamepadSettings`
tuning, if ever enabled, must not stack a second one on top
(gamepad.md §7.5).

### 6.3 Mouse default

`sensitivity` 0.003 rad/px, capture toggle `Escape`, capture button
`Left`. Mouse look has no key bindings by design (§2.3).

---

## 7. The trap: remapping must not break the deterministic input log

`docs/research/determinism.md` §7 defines the replay log: one record per
substep containing the **resolved `f64` `ship_external_accel`**, and the
runner applies that accel directly, ignoring any intent/debug fields.
Recording resolved accel rather than key states is deliberate — it
captures the effect of the `f32` attitude quaternion and boost
multiplication exactly, "without replaying Bevy input".

Remapping is safe *because* of that design, and only because of it.
The rules that keep it safe:

1. **Bindings are consulted only above `ShipIntent`.** Producers read
   binding tables; `apply_intent`, `apply_thrust`, `step_physics`, and
   `stellar-physics` never see a binding, a `KeyCode`, or a
   `GamepadAxis`. The log therefore never needs to know what was bound —
   a replay reproduces the future from the accel records alone,
   regardless of the bindings in force when they were recorded.
2. **Never log device state or binding identity.** Do not add
   `keys`/`axes`/`binding_profile` fields to replay records, and do not
   record the active binding table in the replay header. The moment a
   runner re-derives accel from keys + bindings, a remap (or a different
   pad) desyncs replay. The optional debug "intent" field in
   determinism.md §7 stays debug-only; the runner ignores it.
3. **Bindings are not authoritative state.** They are excluded from the
   engine payload, from the `"demo"` section, and from the §7 state hash
   (which covers `Body` fields, `next_id`, `step_count`, `sim_time_s`,
   `StepConfig`, attachments only). A snapshot roundtrip test that
   changes bindings between save and load must still replay bitwise —
   that is the acceptance test for this section.
4. **Binding changes take effect at frame boundaries only.** A commit
   (§3.4) swaps the whole table before `reset_intent`; producers never
   observe a half-updated table, and the frame that captures a key
   produces no intent at all (§3.1). A mid-frame swap between
   `keyboard_intent` and `gamepad_intent` would let one frame be
   produced under two tables — harmless to replay (accel is still
   logged), but a correctness bug in its own right.
5. **Producer-side shaping is part of the logged effect.** Deadzones,
   `look_rate`, `roll_rate`, mouse sensitivity, and the `inverted` flag
   all change the resolved accel / attitude. That is fine: they are
   applied once, in the producer, before `ShipIntent` exists, and the
   *result* is what gets logged. What would break replay is shaping
   applied *after* the log point (per-substep deadzones, per-substep
   stick integration) — gamepad.md §7.2–7.3 forbids that already.
6. **Capture never synthesises input.** A remap that injects a fake
   `ButtonInput` press would produce intent the user never gave and,
   worse, bypass the bench guard and capture logic. Capture writes
   binding resources only.

Consequence, stated plainly: **remapping can change what a run does
from the next frame onward, and it cannot change what a recorded run
replays to.** If a future change makes replay depend on bindings (e.g.
replaying from a key log), that change — not the remap UI — is the
determinism bug.

---

## 8. Implementation sketch (for the implementing task, not this doc)

1. `intent.rs`: add `KeyboardBindings` + `MouseBindings` (fixed structs,
   `Default` = §6.1/§6.3); `keyboard_intent` / `mouse_capture` /
   `mouse_intent` read them. Pure helpers unchanged.
2. `intent_gamepad.rs`: rename `GamepadIntentConfig` → `GamepadBindings`
   (keep fields); add `binding_to_name` / `name_to_binding` DTO layer.
   No serde derives on Bevy enums.
3. New `bindings.rs` (demo): `Action` enum, conflict validation
   (§4.3, pure function over a table), `RemapCapture` resource +
   capture system (runs before producers, suppresses them while
   capturing), staged-commit swap at frame boundary.
4. `save.rs`: register the `"bindings"` section (v1); encode/decode via
   the DTO layer; write on quicksave, restore (validated, all-or-nothing)
   on quickload; preference-file write on commit.
5. Tests (headless, no hardware): `keyboard_intent` under a remapped
   table produces identical `ShipIntent` to the default table under the
   corresponding keys; conflict validator (duplicate, pair collision,
   wrong kind, reserved, deterministic first-wins on load); DTO
   roundtrip incl. unknown-name fallback; capture eligibility; **and the
   determinism acceptance test**: save → change a binding → load → replay
   1000 substeps from the log, bitwise equal to the uninterrupted run.

## Sources

- `docs/research/gamepad.md` — §3 `ShipIntent` seam, §4 Xbox mapping,
  §5.2 remapping hook, §7 trap list (poll-per-substep, deadzone
  stacking, input synthesis).
- `docs/research/determinism.md` §7 — replay log records resolved
  `f64` `ship_external_accel` per substep, never key states.
- `docs/adr/0007-snapshot-schema.md` — §1 versioned envelope,
  §3 demo sections, §4 ordering/determinism rules.
- `crates/stellar-demo/src/intent.rs` — current producers, `ShipIntent::merge`,
  hard-coded keyboard bindings to be extracted.
- `crates/stellar-demo/src/intent_gamepad.rs` — `GamepadMapping` /
  `GamepadIntentConfig`, pure `extract_sample` / `intent_from_sample`,
  serde-gating note on `GamepadAxis`/`GamepadButton`.
- `crates/stellar-demo/src/save.rs` — `"demo"` section, F5/F9 reserved
  keys, atomic write, validate-then-swap load.
- Gaffer on Games, *Deterministic Lockstep* — send inputs, not state;
  the Stellar analogue is recording resolved intent-effect, not device
  state: https://gafferongames.com/post/deterministic_lockstep/
