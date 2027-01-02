# Input Accessibility: Remapping, Deadzones, and Assist Options

**Status:** Research brief / design recommendation. This document changes no code.
**Scope:** Keyboard, mouse, and gamepad accessibility for `stellar-demo`: semantic
remapping, analog shaping, and optional approach assist. Menus need keyboard and
gamepad operation, but visual/UI themes and full autopilot planning are separate
work.
**Baseline read:** `docs/research/remapping.md` (especially §§1–8),
`docs/research/gamepad.md` §§3–7, `docs/research/autopilot.md` §§1.3 and 7,
`docs/research/determinism.md` §7, and the current input/guidance modules.

> **Current-state note.** `crates/stellar-demo/src/bindings_input.rs` already
> provides binding tables, capture, conflict handling, and string-based serde;
> `intent_gamepad.rs` provides pure deadzone helpers; and `guidance.rs` provides
> pure-f64 approach guidance. They are starting points, not proof of end-to-end
> accessibility: producers, settings UI, persistence, and assist arbitration
> still need to honor the contracts below.

---

## 0. Recommendation (TL;DR)

1. **Accessibility is a preference layer above `ShipIntent`.** Bind semantic
   actions to physical inputs; never make physics, replay, or the state hash
   depend on a key, axis, button, binding profile, or device identifier.
2. **Make every flight action remappable, including look/roll and assist
   engagement.** Keep fixed-order, optional binding slots and capture-based UI;
   unbound is legal and must produce no input.
3. **Apply exactly one analog shaping pipeline.** For the current
   `Gamepad::get` path, the producer owns stick/trigger deadzone and livezone
   rescaling. Do not stack a second deadzone from `GamepadSettings` or from
   already-filtered event values.
4. **Expose sensitivity, inversion, and rates as ordinary settings.** Defaults
   preserve current behavior; invalid or non-finite values fail safe.
5. **Offer assist without taking away control.** Advisory mode only displays
   guidance. Hold-to-assist gives guidance temporary authority while a
   remappable engage action is held; release returns control immediately. Never
   blend human and guidance commands.
6. **Preserve determinism.** Human devices are sampled once per rendered frame;
   closed-loop assist is evaluated from authoritative f64 state at a physics
   substep boundary. The replay log continues to contain resolved f64 acceleration,
   not raw input or bindings.

---

## 1. Accessibility contract

### 1.1 One semantic action model

Use the action names from `remapping.md` §2 as the starting point, extended to
cover the controls that exist or are needed for accessibility:

- six thrust directions, boost, warp, pause, HUD, orbit, mouse capture, and
  undock;
- look X/Y and roll left/right (the current `bindings_input.rs` action set does
  not yet contain these);
- `AssistEngage` for hold-to-assist.

Preserve existing absolute-warp actions when they are supported; consolidating
the table must not silently remove current controls. Menu `Confirm`/`Cancel` and
navigation are UI actions, not hidden flight bindings.

Each device family has a fixed-order table (`KeyboardBindings`,
`GamepadBindings`, and `MouseBindings`), with optional slots for unbound actions.
Do not use `HashMap` iteration for action order, conflict resolution, UI rows, or
serialization. A profile is a complete table, not a diff over an implicit
default, so reset and profile load are atomic operations.

### 1.2 Remap capture and conflicts

The capture rules in `remapping.md` §§3–4 are normative here:

- Capture runs before the producers and suppresses their flight output for that
  frame. It writes a binding, never a synthetic key, mouse motion, or gamepad
  state.
- Only fresh input counts: a held key or already-deflected axis must not
  immediately bind. Digital pairs require release between the two captures.
- Escape cancels capture; it is never bindable. F5/F9 and other system-owned
  inputs remain reserved. Cancel and timeout leave the previous table untouched.
- Reject reserved, wrong-kind, and duplicate inputs at capture time. Do not
  silently steal a binding from another action.
- On load, resolve malformed conflicts deterministically in action declaration
  order (first claim wins), with the documented default fallback.
- Commit a staged table at a frame boundary, before `reset_intent`; producers
  must never observe a half-updated table. The `--bench` warp/pause guard remains
  producer-side and cannot be remapped around.

The settings screen must be operable with keyboard and gamepad alone: visible
focus, text labels and values, keyboard/gamepad confirm and cancel, and status
messages that do not rely on color alone. Entering or leaving capture must not
toggle mouse capture or move the cursor.

### 1.3 Shaping preferences

In addition to physical bindings, persist these device-owned settings with their
profiles:

| Setting | Default / constraint | Purpose |
|---|---|---|
| stick deadzone | `0.15`; finite `[0, 1)` | suppress stick rest drift |
| trigger deadzone | `0.10`; finite `[0, 1)` | suppress trigger rest travel |
| look rate | `1.8 rad/s` at full deflection; non-negative finite | gamepad look speed |
| roll rate | `1.5 rad/s`; non-negative finite | gamepad roll speed |
| mouse sensitivity | `0.003 rad/px`; non-negative finite | mouse look speed |
| axis/mouse inversion | off by default | comfortable left/right/up/down direction |
| response curve | linear; optional later | fine control without changing endpoints |

A response curve, if exposed, replaces the linear rescale rather than
accumulating with it. It must be monotonic, finite, map zero to zero, and map full
deflection to full scale. It must not normalize `ShipIntent::thrust`; analog
magnitude remains meaningful.

---

## 2. Deadzones and calibration

### 2.1 One authoritative path

For the current producer, the pipeline is:

```text
raw analog sample (missing input -> 0)
  -> optional device calibration (raw path only)
  -> one deadzone/livezone stage
  -> optional response curve
  -> inversion / sensitivity / rate
  -> clamp to the action's analog domain
  -> ShipIntent
```

Digital buttons use `pressed` / `just_pressed` and their button thresholds;
they do not receive an analog stick deadzone. Sampling and edge handling remain
once per rendered frame for human input.

**Bevy API note:** Bevy 0.20.1 `Gamepad::get` returns the stored analog value
clamped to its axis range; it does not apply the producer's configured deadzone.
The current `intent_gamepad.rs` therefore correctly calls
`apply_stick_deadzone` and `apply_trigger_deadzone` itself. Do not also tune the
same axes in `GamepadSettings::AxisSettings`, and do not feed filtered event
values through those helpers again. If a future implementation switches to
already-filtered event samples, it must choose that path exclusively rather than
stacking stages. This resolves the conflicting shorthand in
`gamepad.md` §5.1/§7.5 in favor of the verified API and current code.

The pure helpers define the expected behavior:

```text
stick(v, d):
  clamp v to [-1, 1]
  if |v| <= d: 0
  else: sign(v) * (|v| - d) / (1 - d)

trigger(v, d):
  clamp v to [0, 1]
  if v <= d: 0
  else: (v - d) / (1 - d)
```

Thus full deflection remains 1, values at or inside the deadzone are zero, and
just beyond the boundary changes continuously. Non-finite samples produce zero;
invalid persisted deadzones fall back to the profile default rather than causing
NaN or a panic.

### 2.2 Calibration and radial mode are replacements, not extra stages

Calibration is an optional follow-up, not a reason to add another deadzone. Sample
raw rest position, store a per-device `(rest_offset, scale)`, and apply
`(raw - rest_offset) * scale` before the one deadzone/livezone stage. Calibration
must never use values already rescaled by Bevy and then apply the same correction
again.

The initial implementation may use the existing per-axis behavior. If radial
stick deadzone is added for diagonal precision, it replaces the per-axis stick
stage: compute magnitude and direction first, then scale magnitude once. Trigger
shaping remains independent. Tests must cover the diagonal case either way.

---

## 3. Assist options

Assist here means optional approach assistance for the player's ship, not a
second input device and not automatic docking capture. The existing pure-f64
`guidance.rs` math remains the guidance source; this section specifies how it is
exposed and arbitrated.

| Mode | Continuous control | Human authority | Required feedback |
|---|---|---|---|
| Manual | Human producers only | Full | Mode shown as Manual |
| Advisory | Human producers only; guidance is a HUD recommendation | Full | Target, suggested burn/direction, and guidance limits |
| Hold-to-assist | Guidance while `AssistEngage` is held and guidance is valid; otherwise human | Release returns control immediately | Engaged state, target/validity, and active guidance limits |

`AssistEngage` is a normal remappable action and starts unbound. Selecting
Hold-to-assist without binding it must not engage anything silently; the UI shows
that the action is unbound. Pause and UI cancel remain available to the human.
No mode captures the mouse from a gamepad or synthesizes keyboard input.

While hold-to-assist is engaged, guidance is the sole continuous writer; human
and guidance thrust/attitude vectors are never added, averaged, or clamped
together. Releasing the engage action ends guidance authority in the same
substep/frame boundary used by the arbiter. Invalid targets, non-finite guidance,
or an aborted approach fail safe to no guidance command and return to human
control with an explanatory HUD message.

Full auto is deliberately deferred. If added later, it follows
`autopilot.md` §7: explicit engagement, human continuous input cancels and
latches disengagement, re-arm is deliberate, and guidance remains transparent to
the HUD. It must not be enabled by a remap or by merely holding a flight button.

### 3.1 Deterministic arbitration

Human producers remain frame-sampled and frozen. Assist guidance is closed-loop
and must be evaluated **once per physics substep**, before that substep advances,
using authoritative barycentric f64 state and deterministic step state. It must
not read wall-clock time, raw device state, or a stale rendered-frame target.

The arbiter selects exactly one continuous source; it never merges human and
assist output. The existing replay contract remains the resolved f64
`ship_external_accel` record per substep (`determinism.md` §7). Guidance and
binding changes may alter future resolved acceleration, but neither binding
identity nor raw input is added to replay records, the replay header, the engine
payload, or the state hash.

---

## 4. Persistence and compatibility

Use the versioned `"bindings"` snapshot section described by `remapping.md` §5
for the binding tables and their shaping/accessibility preferences. A preference
file such as `bindings.json` uses the same payload and atomic writer, so remaps
survive restart without requiring a quicksave.

- Startup order: defaults -> valid preference file -> snapshot bindings section
  on quickload. An old save without the section is valid and leaves current
  preferences unchanged.
- Validate and stage the complete table before swapping. A structurally invalid
  section is rejected as a section; unknown individual binding names or invalid
  numeric entries use the documented safe fallback and are reported once.
- Persist the selected assist *mode* as a preference, but not the transient
  `AssistEngage` button state. Any future full-auto FSM state needs its own
  versioned run-state treatment and deterministic restore tests.
- Never put preferences in `stellar-physics`, `ShipIntent`, the engine payload,
  the replay header, or the physics state hash.

---

## 5. Tests and acceptance criteria

These are required tests for the implementation, not tests run by this research
task. Keep the analog and arbitration tests headless and pure wherever possible;
use hardware only for final feel verification.

### 5.1 Binding and capture tests

- For every action and direction, a remapped table plus its corresponding
  physical input produces the same semantic `ShipIntent` as the default table
  under the default input. Include look, roll, and assist actions.
- Fresh-key capture commits; held input does not; capture suppresses flight for
  that frame; cancel/timeout preserve the old table.
- Duplicate, reserved, wrong-kind, pair-collision, and opposite-axis conflicts
  are rejected or resolved in deterministic declaration order.
- Unbound actions and missing pad axes/buttons contribute zero and never panic.
- A commit is visible to all producers only at the next frame boundary; bench
  warp/pause suppression still wins after remapping.

### 5.2 Deadzone, calibration, and sensitivity tests

- Stick and trigger boundaries: zero, inside, exactly at, just past, midpoint,
  full scale, negative values, and out-of-range values.
- Zero deadzone, invalid deadzone (`>= 1`, NaN, infinity), and non-finite samples
  have defined safe behavior.
- Forward/reverse triggers preserve partial magnitude and cancel when equal.
- A `GamepadSettings` axis setting plus the producer helper cannot produce a
  double deadzone on the chosen sampling path.
- If calibration is implemented, offset rest input becomes zero and calibration
  followed by one deadzone matches the expected values.
- If response curve/radial mode is implemented, tests cover monotonicity,
  endpoints, diagonal direction, and absence of a second deadzone.
- Inversion and sensitivity/rate settings preserve sign and full-scale behavior;
  attitude remains real-time and independent of warp/substep count.

### 5.3 Assist and replay tests

- Advisory mode never writes thrust or attitude intent.
- Hold-to-assist engages only with a valid target and a bound, held
  `AssistEngage`; release returns control without blending or a sticky command.
- Unbound assist, missing target, invalid guidance, and aborted approach are
  safe no-ops with human control restored.
- Human override/full-auto behavior, if implemented later, cancels and latches
  exactly as specified and requires explicit re-arm.
- Save, change bindings/deadzones/assist preferences, load, and replay at least
  1000 fixed substeps: final acceleration and state checkpoints are bitwise
  identical to the uninterrupted run. Changing preferences alone never changes
  an existing replay log.

### 5.4 Persistence and UI tests

- Serde roundtrip preserves all binding slots, shaping values, inversion, and
  assist mode; unknown names and non-finite/out-of-range numbers use safe
  fallbacks.
- Missing old-save sections and failed section validation leave live preferences
  unchanged; successful loads swap atomically.
- Keyboard and gamepad can navigate the settings screen, see focus, confirm,
  cancel, reset a row/profile, and read non-color-only status. Capture does not
  move the cursor or toggle mouse capture.

Suggested test invocations after implementation:

```text
cargo test -p stellar-demo bindings_input
cargo test -p stellar-demo intent_gamepad
cargo test -p stellar-demo guidance
cargo test -p stellar-demo save
cargo test -p stellar-demo
```

Manual hardware verification should cover stick drift, trigger partial thrust,
remap/capture on each family, inversion and sensitivity, assist engage/release,
 disconnect/reconnect, a second pad being ignored, and `--bench` behavior.

---

## Sources

- `docs/research/remapping.md` — binding model, capture, conflicts, persistence,
  frame-boundary commits, and replay seam.
- `docs/research/gamepad.md` — `ShipIntent` producers, Xbox defaults, gamepad API,
  and input traps (with the deadzone API clarification in §2.1 above).
- `docs/research/autopilot.md` §§1.3, 7 — substep autonomy, human authority, and
  assist versus full auto.
- `docs/research/determinism.md` §7 and `docs/adr/0007-snapshot-schema.md` —
  resolved-acceleration replay and versioned snapshot boundaries.
- `crates/stellar-demo/src/{bindings_input,intent,intent_gamepad,guidance,save}.rs`
  — current implementation starting points and pure helpers.
- Bevy 0.20.1 `bevy_input/src/gamepad.rs` — `Gamepad::get` / `get_unclamped`,
  digital thresholds, and settings API.
