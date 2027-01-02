# Remap Presets

**Status:** Research brief / design recommendation. No engine or demo code changed.
**Scope:** Built-in keyboard, gamepad, and left-handed binding layouts, their
selection semantics, persistence, and acceptance tests.
**Baseline:** `docs/research/remapping.md` §§2–8,
`docs/research/input-accessibility.md` §§1 and 4–5, and
`docs/research/gamepad.md` §4.

## 0. Recommendation

Provide four built-in flight presets plus the existing mouse profile:

| Stable preset ID | Family | Purpose |
|---|---|---|
| `keyboard-default` | Keyboard | Preserve the current WASD/R/F flight controls and Digit1–4 absolute warp controls. |
| `keyboard-left-handed` | Keyboard | Put the six flight directions on the arrow keys and right-hand-side modifier/vertical keys. |
| `gamepad-xbox-default` | Gamepad | Preserve the standard Xbox layout: left stick translation, right stick look, analog triggers for thrust. |
| `gamepad-xbox-left-handed` | Gamepad | Exchange stick functions and trigger directions for a left-handed layout. |
| `mouse-default` | Mouse | Preserve sensitivity 0.003 rad/px and Escape/left-click cursor capture. |

A preset is a **complete family table**, including unbound slots and shaping
values, not a diff over another preset. Presets are selected independently per
family. Selecting one atomically replaces that family's table at a frame
boundary; it does not change the other families or the active gamepad entity.

“Left-handed” is an explicit user choice, not a device-detection heuristic.
The preset changes semantic bindings only; it never changes the physical pad,
synthesises input, or captures/releases the mouse cursor.

### Profile selection and custom edits

- `active_profiles` persists the selected built-in ID, or `"custom"` after an
  edit. The complete serialised table is authoritative: the ID is a UI label,
  not a substitute for the table.
- Built-in preset definitions are immutable. Selecting a preset loads a copy;
  editing any slot marks only that family `custom`.
- Reset row restores the canonical family default for that action. Reset all
  restores `keyboard-default`, `gamepad-xbox-default`, or `mouse-default`.
  Selecting a left-handed preset is a separate explicit action.
- A preset switch, remap, reset, and custom edit are commits. Each commit is
  written to the preference file and is included in the next quicksave.

## 1. Keyboard presets

Key names below use Bevy's stable names (`Digit1`, `ArrowUp`, and so on).
“Unbound” is a real, serialised slot, not a missing field.

| Semantic action | `keyboard-default` | `keyboard-left-handed` |
|---|---|---|
| Thrust forward / reverse | `KeyW` / `KeyS` | `ArrowUp` / `ArrowDown` |
| Strafe right / left | `KeyD` / `KeyA` | `ArrowRight` / `ArrowLeft` |
| Vertical up / down | `KeyR` / `KeyF` | `KeyI` / `KeyK` |
| Boost, two OR-ed slots | `ShiftLeft` + `ShiftRight` | `ShiftRight` + `ControlRight` |
| WarpSet 1 / 10 / 100 / 1000 | `Digit1` / `Digit2` / `Digit3` / `Digit4` | same |
| WarpStep up / down | unbound | unbound |
| Pause / HUD / Orbit | `KeyP` / `KeyH` / `KeyO` | same |
| Undock | `Backspace` | `Backspace` |
| Look X/Y and roll | unbound (mouse/pad provide these) | unbound |
| Mouse capture key / button | `Escape` / `Left` in the mouse family | same |

The left-handed keyboard layout deliberately keeps the absolute-warp digits,
Pause/HUD/Orbit, Undock, and mouse-capture keys stable. `KeyI`/`KeyK` provide
right-hand vertical control without taking PageUp/PageDown, which may remain
available for warp-step actions during the action-model migration. Escape,
F5, and F9 remain system-owned and are never free remap targets.

## 2. Gamepad presets

Both presets use the standard Xbox/`GamepadAxis`/`GamepadButton` vocabulary,
so the same preset works with positionally equivalent pads. Axis entries below
state **semantic** directions. The stored `inverted` flags must produce those
directions; in particular, Xbox stick-Y up is raw `-1`, and this sign convention
must not be hard-coded into the preset ID.

| Semantic action | `gamepad-xbox-default` | `gamepad-xbox-left-handed` |
|---|---|---|
| Strafe right / left | `LeftStickX` (right +, left −) | `RightStickX` (right +, left −) |
| Vertical up / down | `LeftStickY` (up +) | `RightStickY` (up +) |
| Thrust forward / reverse | `RightTrigger2` / `LeftTrigger2` | `LeftTrigger2` / `RightTrigger2` |
| Look X / Y | `RightStickX` / `RightStickY` | `LeftStickX` / `LeftStickY` |
| Roll left / right | `LeftThumb` / `RightThumb` | `RightThumb` / `LeftThumb` |
| Boost, two OR-ed slots | `LeftTrigger` + `RightTrigger` | `RightTrigger` + `LeftTrigger` |
| WarpStep up / down | `DPadUp` / `DPadDown` | same |
| WarpSet 1–4 | unbound | unbound |
| Pause / HUD / Orbit | `Start` / `North` / `West` | same |
| Confirm / Cancel (menu-only) | `South` / `East` | same; not mirrored |
| Mouse capture / Undock | unbound | unbound |

The left-handed gamepad preset mirrors the sticks, analog trigger directions,
and roll clicks. It leaves Start, the D-pad, HUD, Orbit, and menu face buttons
in their standard positions. In particular, Orbit stays on `West`: `East` is
already the menu Cancel action and must not silently become a flight binding.

Both gamepad presets carry the same shaping defaults:

| Setting | Default |
|---|---:|
| stick deadzone | 0.15 |
| trigger deadzone | 0.10 |
| look rate | 1.8 rad/s at full deflection |
| roll rate | 1.5 rad/s |

Deadzones, rates, axis polarity, and sensitivity are profile data, not
physics constants. A two-direction axis is one physical axis with opposite
semantic direction slots; only that opposite pair may share an axis. Any other
axis reuse is a conflict. Missing axes/buttons read as zero and never panic.

## 3. Persistence

### 3.1 One payload, two locations

Use the versioned `"bindings"` snapshot section from `remapping.md` §5 and the
same payload in `bindings.json` next to `saves/`:

```json
{
  "active_profiles": {
    "keyboard": "keyboard-left-handed",
    "gamepad": "gamepad-xbox-left-handed",
    "mouse": "mouse-default"
  },
  "keyboard": { "...": "complete keyboard table" },
  "gamepad": { "...": "complete gamepad table and shaping" },
  "mouse": { "...": "sensitivity and capture slots" }
}
```

The snapshot envelope contains this as `"bindings": { "version": 1, "data":
{ ... } }`. It is separate from `"demo"` and from the engine payload. The
complete tables, including `null`/unbound slots, axis `inverted` flags, and
numeric shaping values, are serialised with demo-owned string names; Bevy enum
serde derives are not required. The built-in preset definitions themselves do
not need to be duplicated in every save.

Startup order is:

1. canonical defaults;
2. a valid `bindings.json`, if present;
3. the snapshot `"bindings"` section on quickload.

Every commit uses the existing atomic writer (temporary file, `sync_all`,
rename). Quicksave writes the current full tables. Quickload validates and
swaps the complete section before changing live resources. An old save without
the section is valid and leaves current preferences unchanged. If the
preference file and quicksave disagree, the quicksave wins for that load; the
next commit rewrites the preference file.

### 3.2 Validation and failure behaviour

- Validate the whole table before swapping. Preset loads and snapshot/preference
  loads are atomic; producers never observe a half-updated family.
- Decode entries in fixed action declaration order. For a malformed duplicate,
  the first claim wins; a later conflicting slot falls back to its canonical
  family default if that default is free, otherwise it becomes unbound. Report
  the repair once.
- An unknown individual binding name or invalid numeric value uses the
  canonical default for that entry and is logged. An unknown `active_profiles`
  ID does not discard an otherwise valid custom table: ignore the label and
  mark that family `custom`.
- A structurally invalid or newer-than-supported bindings section is a typed
  section error. Keep the current preferences, do not partially restore, and
  still allow the world snapshot to load as required by ADR-0007.
- Do not persist `ActiveGamepad`, held inputs, `RemapCapture`, `ShipIntent`, or
  transient UI state. Per-device calibration, if later added, remains separate
  from these portable presets.

### 3.3 Determinism boundary

Preset IDs and binding tables are demo preferences only. They must not enter
`ShipIntent`, `stellar-physics`, the engine payload, the replay header/log, or
the physics state hash. Replay continues to record resolved `f64`
`ship_external_accel` per substep. A preset change can affect future input, but
must not change an existing replay.

## 4. Required tests

These are implementation acceptance tests, not tests run by this research task.
Keep them headless and pure wherever possible.

### 4.1 Registry and layout tests

- `preset_registry_is_complete_and_valid`: every ID resolves; every action and
  slot is present; every built-in table passes conflict/reserved-input
  validation; declaration order is stable.
- `keyboard_presets_match_expected_bindings`: assert every row in §1, including
  both boost slots, all four absolute warp keys, unbound step/look/roll slots,
  and the left-handed arrow/I/K layout.
- `gamepad_presets_match_expected_bindings`: assert every row in §2, including
  axis polarity metadata, trigger direction exchange, roll exchange, shaping
  defaults, and unbound capture/undock/absolute-warp slots.
- `preset_producers_preserve_ship_intent`: for each preset, feed its physical
  inputs through the pure producers and compare with the default table fed the
  corresponding default inputs. Cover continuous thrust/look/roll, boost,
  warp, pause/HUD/orbit, and unbound actions.
- `left_handed_gamepad_exchanges_sticks_and_triggers`: with equivalent raw
  samples, the left-handed preset produces the same semantic intent as the
  default preset after exchanging left/right sticks and trigger directions;
  verify partial trigger magnitude and stick-Y sign explicitly.
- `preset_switch_is_atomic_and_per_family`: switching keyboard leaves gamepad
  and mouse unchanged; a commit is visible to all producers only at the next
  frame boundary; capture/timeout/cancel leaves the old table untouched.

### 4.2 Persistence tests

- `preset_serde_roundtrip_preserves_complete_tables`: roundtrip every built-in
  preset and a custom remap, including unbound slots, inversion flags, shaping
  values, and active profile labels.
- `preset_decode_failures_are_safe_and_deterministic`: unknown names, invalid
  numbers, duplicate claims, wrong-kind bindings, and reserved inputs produce
  the documented fallback/first-claim result; malformed input never partially
  swaps live tables.
- `preference_file_survives_restart_and_quicksave`: write each preset and a
  custom edit, reload without a snapshot, then verify quicksave/quickload
  restores the same complete table and quickload takes precedence over a
  stale preference file.
- `missing_or_invalid_bindings_section_preserves_live_preferences`: old saves
  without the section are accepted; invalid/newer sections leave the current
  tables unchanged and report a section error.
- `preset_write_is_atomic`: a failed write leaves the previous valid file
  intact and does not expose a partial JSON document.

### 4.3 UI and replay tests

- Keyboard and gamepad can select each preset, see the active/custom label,
  reset a row/family, and receive non-color-only conflict/status feedback.
  Preset selection and capture do not toggle mouse capture.
- `preset_change_does_not_change_replay`: save, switch presets/edit bindings,
  load, and replay at least 1000 fixed substeps. Final state and acceleration
  checkpoints must be bitwise identical to the uninterrupted run; binding IDs
  and tables must be absent from the replay header and state hash.
- Manual hardware verification should cover both pad presets, stick drift,
  trigger partial thrust, roll clicks, D-pad warp, disconnect/reconnect, and
  confirmation that handedness is never auto-detected.

## 5. Compatibility gate and sources

`crates/stellar-demo/src/bindings_input.rs` is not yet registered in `main.rs`,
and its current `Action` set uses `WarpUp`/`WarpDown` with PageUp/PageDown
defaults rather than the complete `WarpSet1..4` plus `WarpStepUp/Down` model in
`remapping.md`. Reconcile that action model before wiring the registry; do not
silently drop the existing Digit1–4 absolute-warp controls or the look/roll
actions required by `input-accessibility.md`.

Sources: `docs/research/remapping.md`, `docs/research/input-accessibility.md`,
`docs/research/gamepad.md`, `docs/adr/0007-snapshot-schema.md`, and
`crates/stellar-demo/src/{bindings_input,intent,intent_gamepad,save}.rs`.
