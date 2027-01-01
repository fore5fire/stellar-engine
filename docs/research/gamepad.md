# Gamepad Support: Bevy 0.20.1 API and the `ShipIntent` Seam

**Status:** Research brief / design recommendation. No engine or demo code changed.
**Scope:** Native gamepad (Xbox-layout) flight input for `stellar-demo`, and the
input refactor it requires. Menus/pause UI are out of scope (future work);
flight controls + HUD only.
**Baseline read:** `crates/stellar-demo/src/main.rs` (`handle_input`,
`step_physics`, `apply_thrust`, `ShipControl`), `docs/PLAN-v0.2.md` §1
deferrals and the `ShipIntent` mentions in §2.2, §2.4 and Wave 2 (W2.3),
`docs/adr/0006-contacts-and-attachments.md` and `docs/adr/0007-snapshot-schema.md`.
**Bevy sources cited:** `~/.cargo/registry/src/*/bevy-0.20.1/` (crate,
`examples/input/gamepad_*.rs`) and `bevy_input-0.20.1/src/gamepad.rs`,
`bevy_gilrs-0.20.1/src/{lib.rs,gilrs_system.rs,converter.rs}`,
`bevy_internal-0.20.1/src/{default_plugins.rs,lib.rs}`.

> **Doc-number correction.** The brief for this research pointed at
> "PLAN-v0.2 §2.3 ShipIntent seam". In the file as shipped, §2.3 is the
> performance gate / GPU-instanced LOD. The `ShipIntent` seam is specified
> only in prose: §1 (gamepad deferral row: "v0.2 does the cheap enabling
> step only: refactor demo input into a `ShipIntent` resource"), §2.2
> ("Ship control uses `ShipIntent` … so keyboard now, autopilot/gamepad
> later"), §2.4 (snapshot demo section), and Wave 2 W2.3
> (`crates/stellar-demo/src/intent.rs`). ADR-0006 §2.3/§2.5 and ADR-0007 §3
> already assume an intent resource that physics reads and that
> `external_accel` is re-derived from it each frame. This document fills in
> the missing shape; it does not invent a second seam.

---

## 0. Recommendation (TL;DR)

1. **One feature flag:** add `"gamepad"` to the workspace `bevy` features
   (`Cargo.toml`). `bevy_gilrs`/gilrs are already compiled and
   `GilrsPlugin` already runs — the gamepad *types, messages and
   processing systems* are what is gated off. No `bevy_gilrs` dependency,
   no new plugin, no engine-crate change.
2. **One seam:** a frame-scoped `ShipIntent` resource in
   `crates/stellar-demo/src/intent.rs` (Wave 2 W2.3's planned file).
   Producers (`keyboard_intent`, `mouse_intent`, `gamepad_intent`,
   future `autopilot_intent`) write *only* intent. One consumer
   (`apply_ship_intent`) integrates attitude and handles edge actions
   once per `Update`. `step_physics`/`apply_thrust` read *only* intent
   (plus `ShipControl::orientation` for the thrust frame) — never
   `ButtonInput`, never `Gamepad`.
3. **Standard Xbox mapping, analog preserved:** left stick = strafe +
   vertical, right stick = look rates, `RightTrigger2`/`LeftTrigger2` =
   forward/reverse thrust, DPad Up/Down = warp step, `Start` = pause.
   Deadzones come from Bevy's per-entity `GamepadSettings`, not from
   hand-rolled thresholds in the producer.
4. **The trap:** today `apply_thrust` re-reads raw keys *per physics
   substep* and `normalize()`s the direction, and `handle_input`
   integrates mouse look directly into `ShipControl::orientation`.
   Copying that pattern for gamepads (polling `Gamepad` per substep,
   integrating stick look per substep, normalizing trigger values)
   makes input rate depend on warp/substep count and destroys analog
   magnitude. Intent must be sampled once per rendered frame and
   consumed once; physics sees a piecewise-constant intent for the
   whole frame, exactly as it already sees piecewise-constant keys.

---

## 1. Current input state (what the refactor replaces)

`crates/stellar-demo/src/main.rs` today has two input paths, both
reaching past the input layer:

| System | Reads | Writes | Problem for gamepad/autopilot |
|---|---|---|---|
| `handle_input` (Update, once/frame) | `ButtonInput<KeyCode>`, `ButtonInput<MouseButton>`, `AccumulatedMouseMotion` | `ShipControl::{orientation, mouse_captured, show_hud, show_orbit}`, `SimConfig::{warp, paused}` | Mouse look is integrated directly into `ShipControl::orientation` with `0.003` px sensitivity; warp/pause/HUD/orbit are keyboard-only edges. |
| `step_physics` → `apply_thrust` (Update, **per substep**, up to `MAX_SUBSTEPS_PER_FRAME = 8000`) | `ButtonInput<KeyCode>` again, `ShipControl::orientation` | `PhysicsState.world.bodies[ship].external_accel` | Re-reads keys per substep (wasteful, and `just_pressed` semantics are frame-scoped, not substep-scoped); `dir.normalize()` discards analog magnitude, so a trigger could never express partial thrust; early-return on zero direction leaves `external_accel` untouched rather than explicitly zero (the integrator zeroes it after each step, so this is currently benign — make it explicit in the refactor). |

`ShipControl` also mixes three concerns that must stay separate: spawn
checkpoint (`spawn_position`/`spawn_velocity`), presentation toggles
(`show_hud`, `show_orbit`, `message`), and flight state (`orientation`).
The refactor does **not** move `orientation` out of `ShipControl` — it
remains the demo's kinematic attitude state, written by exactly one
consumer. It only inserts the intent layer *in front of* it.

Existing guards the new producers must inherit:

- `--bench` owns warp and pause (`handle_input` skips warp/pause keys
  when `bench.active`). A gamepad warp/pause producer that ignores this
  invalidates measured phases.
- `step_physics` returns immediately when `paused`, so the pause toggle
  must be consumable while paused (i.e. the intent consumer runs in
  `Update` regardless of `paused`; only the thrust consumer is gated).
- Escape/click mouse capture is a mouse-only concept. A gamepad must
  never capture or release the cursor.

---

## 2. Bevy 0.20.1 gamepad API (verified)

### 2.1 Feature gating — the one real change

Workspace `Cargo.toml` uses `default-features = false` with features
`["3d", "ui", "default_font", "png", "keyboard", "mouse", "x11",
"wayland", "webgl2"]`.

- `bevy`'s `3d` feature includes `default_platform`, which includes
  `bevy_gilrs` (`bevy-0.20.1/Cargo.toml`: `default_platform = [...,
  "bevy_gilrs", …]`). `Cargo.lock` already contains `bevy_gilrs
  0.20.1` + `gilrs 0.11.2`, and `bevy_internal`'s `DefaultPlugins`
  adds `bevy_gilrs::GilrsPlugin` under `#[cfg(feature =
  "bevy_gilrs")]` (`bevy_internal-0.20.1/src/default_plugins.rs`).
  **The gilrs backend is therefore already running; do not add it
  again.**
- `bevy_input::gamepad` is a separate feature:
  `bevy` → `bevy_internal/gamepad` → `bevy_input/gamepad` (+
  `bevy_input_focus?/gamepad`). Without `"gamepad"` in the workspace
  feature list: the `bevy::input::gamepad` module is not compiled,
  `Gamepad`/`GamepadButton`/`GamepadAxis` are absent from the prelude,
  and `InputPlugin` registers none of the gamepad messages or the
  `gamepad_connection_system` / `gamepad_event_processing_system`
  systems (`bevy_input-0.20.1/src/lib.rs`, all behind
  `#[cfg(feature = "gamepad")]`). Gilrs raw events would have nowhere
  to go.
- **Action:** add `"gamepad"` to the workspace feature list. That is
  the whole platform plumbing. Do not add a `bevy_gilrs` dependency
  to any crate, and do not add `GilrsPlugin` manually (duplicate
  plugin).

### 2.2 Polling model: one `Gamepad` component per pad, no global resource

There is **no** global `Input<GamepadButton>` / `Axis<GamepadAxis>`
resource in 0.20.1. Each connected pad is an entity spawned by the
gilrs layer with a `Gamepad` component (`#[require(GamepadSettings)]`,
so every pad also carries its own settings component). The canonical
pattern is the shipped example `examples/input/gamepad_input.rs`:

```rust
fn gamepad_system(gamepads: Query<(Entity, &Gamepad)>) {
    for (entity, gamepad) in &gamepads {
        gamepad.just_pressed(GamepadButton::South);
        gamepad.get(GamepadButton::RightTrigger2).unwrap();
        gamepad.get(GamepadAxis::LeftStickX).unwrap();
    }
}
```

Useful `Gamepad` methods (from `bevy_input-0.20.1/src/gamepad.rs`):

| Method | Returns | Notes |
|---|---|---|
| `get(input)` / `get_unclamped(input)` | `Option<f32>` | Analog value for a `GamepadAxis` **or** a `GamepadButton` (triggers are analog buttons). `get` is clamped and **already deadzone-rescaled** by `GamepadSettings`; `get_unclamped` is the raw value. |
| `left_stick()` / `right_stick()` | `Vec2` | X/Y pairs via `get`, `unwrap_or(0.0)`. |
| `dpad()` | `Vec2` | Analog DPad buttons, up − down / right − left. |
| `pressed` / `just_pressed` / `just_released` (+ `any_`/`all_` variants) | `bool` | Digital state, thresholded by `ButtonSettings` (default press 0.75, release 0.65). Frame-scoped `just_*`. |
| `vendor_id()` / `product_id()` | `Option<u16>` | Identity only; never needed by flight code. |

**Do not copy the examples' `.unwrap()`** on `get()` — a pad reporting
an axis it does not have returns `None`. Use `.unwrap_or(0.0)`.

### 2.3 Enums: standard (Xbox) layout is first-class

`GamepadButton` (standard 19, `GamepadButton::all()`):
`South` (A/Cross), `East` (B/Circle), `North` (Y/Triangle), `West`
(X/Square), `C`, `Z`, `LeftTrigger`, `LeftTrigger2`, `RightTrigger`,
`RightTrigger2`, `Select` (View/Share), `Start` (Menu), `Mode`,
`LeftThumb`, `RightThumb`, `DPadUp/Down/Left/Right`, `Other(u32)`.
`GamepadAxis`: `LeftStickX/Y`, `LeftZ`, `RightStickX/Y`, `RightZ`,
`Other(u32)`.

Triggers are *both*: `LeftTrigger`/`RightTrigger` are the digital
(thresholded) buttons, `LeftTrigger2`/`RightTrigger2` the analog
travel (0.0–1.0). gilrs converts platform buttons/axes 1:1 into these
(`bevy_gilrs-0.20.1/src/converter.rs`), and filters DPad axes into
DPad buttons (`axis_dpad_to_button` in `gilrs_system.rs`), so DPad
works via `GamepadButton::DPad*` on standard pads. South/North/East/
West are the *position* names (bottom/right/top/left), so the mapping
survives PlayStation vs. Xbox face-button legends — map by position,
not by letter.

### 2.4 Events (0.20 renames `Event` → `Message`)

For connection handling and future focus/navigation, read messages in
`Update` (`MessageReader`/`MessageWriter`, `add_message`), per
`examples/input/gamepad_input_events.rs`:

- `GamepadConnectionEvent { gamepad: Entity, connection:
  GamepadConnection::Connected { name, vendor_id, product_id } |
  Disconnected }` — use for "Gamepad connected: <name>" HUD/message,
  active-pad selection, and per-pad `GamepadSettings` tuning.
- `GamepadAxisChangedEvent { entity, axis, value }` and
  `GamepadButtonChangedEvent { entity, button, state, value }` —
  continuous analog changes (value already rescaled).
- `GamepadButtonStateChangedEvent { entity, button, state:
  ButtonState }` — threshold crossings only.
- `GamepadEvent` — the ordered union of the above, when in-frame
  ordering matters (rare; polling the `Gamepad` component is
  preferable for flight).
- `RawGamepad*ChangedEvent` / `RawGamepadEvent` — pre-`GamepadSettings`
  raw values; **only** for calibration sampling (§5).
- `GamepadRumbleRequest` + `GamepadRumbleIntensity` (example:
  `examples/input/gamepad_rumble.rs`; applied in `PostUpdate` via
  `GilrsPlugin`'s `RumbleSystems`). Optional presentation feedback
  (impact, dock) — never gate physics on it.

Scheduling: `GilrsPlugin` runs `gilrs_event_system` in `PreUpdate`
before `InputSystems`; `bevy_input`'s gamepad processing runs in
`PreUpdate` in `InputSystems`. Producers therefore run in `Update`
and always see a fully updated `Gamepad` for the frame.

### 2.5 `GamepadSettings`: per-entity deadzones, applied before polling

`GamepadSettings` is a **component** (`#[require]` on `Gamepad`),
not a resource — there is no global default to set. Defaults, from
`bevy_input-0.20.1/src/gamepad.rs`:

| Settings | Default | Effect |
|---|---|---|
| `AxisSettings` | deadzone ±0.05, livezone ±1.0, change threshold 0.01 | Values inside the deadzone read 0.0; values between deadzone and livezone are **linearly rescaled** to 0.0–1.0 (see `AxisSettings::filter` / `get_axis_position_from_value`), so full deflection is 1.0 and partial deflection is proportional — no extra stick curve needed in the producer. |
| `ButtonSettings` | press 0.75, release 0.65 | Digital `pressed`/`just_pressed` for analog triggers/buttons. |
| `ButtonAxisSettings` | low 0.05, high 0.95, threshold 0.01 | Analog button values ≤ low read 0.0, ≥ high read 1.0 (trigger "rest" and "fully pulled" snap). |

To tune, mutate `Query<&mut GamepadSettings>` for the pad entity on
`GamepadConnectionEvent` (or every frame; the component is the
source of truth). Changing a setting affects subsequent `get()` /
`pressed()` results — the producer must not apply its own second
deadzone on top of `get()` (double-deadzone trap, §7).

---

## 3. The `ShipIntent` seam

### 3.1 Shape

New file `crates/stellar-demo/src/intent.rs` (Wave 2 W2.3's planned
file). Demo-only; `stellar-physics` and `stellar-engine` do not learn
about it (ADR-0007 §3 keeps the snapshot demo section demo-owned).

```rust
/// Frame-scoped desired ship input. Written ONLY by input producers
/// in `Update`, consumed ONCE by `apply_ship_intent` (attitude +
/// edge actions) and by `apply_thrust` (thrust, per substep, from the
/// frozen frame value). Contains no device, entity, or Bevy input
/// types: autopilot writes the same fields.
#[derive(Resource, Default, Clone, Copy)]
pub struct ShipIntent {
    /// Ship-local desired thrust direction/magnitude, components in
    /// [-1.0, 1.0]: x = strafe (right +), y = vertical (up +),
    /// z = forward (+, ship forward is +Z). Analog magnitude is
    /// preserved; length clamped to <= 1.0 by the merge step.
    pub thrust: Vec3,
    /// Desired ship-local attitude rates, rad/s, real time (not
    /// warped): x = pitch, y = yaw, z = roll. Integrated once per
    /// rendered frame by `apply_ship_intent`.
    pub attitude_rate: Vec3,
    /// Torch boost (keyboard Shift / either bumper). Multiplies
    /// thrust by BOOST, as today.
    pub boost: bool,
    /// Edge actions, consumed and cleared by `apply_ship_intent`.
    /// Only one producer may set each per frame (see merge rules).
    pub warp: Option<WarpIntent>,       // Set(f64) | Step(i8)  (+1 up, -1 down)
    pub pause_toggle: bool,
    pub hud_toggle: bool,
    pub orbit_toggle: bool,
    /// Which producer last wrote (for HUD/debug only; never physics).
    pub source: Option<IntentSource>,   // Keyboard | Mouse | Gamepad | Autopilot
}
pub enum WarpIntent { Set(f64), Step(i8) }  // keyboard: 1-4 keys; pad: DPad
```

Two deliberate differences from the current code:

- **Analog, not binary.** Keyboard sets components to ±1.0; the pad
  sets them to stick/trigger magnitudes. `apply_thrust` uses the
  vector as-is and must **not** `normalize()` it (see §7).
- **Rates, not deltas, for attitude.** Mouse converts
  `AccumulatedMouseMotion` delta to a rate (`delta / dt * 0.003`),
  sticks convert deflection to a rate. The consumer integrates
  `Quat` once per frame from the rate — the same place `handle_input`
  integrates mouse today, so warp and substep count cannot multiply
  look speed.

### 3.2 Producers and consumers (schedule)

```text
Update:
  reset_intent                     // ShipIntent::default(); first every frame
  ( keyboard_intent, mouse_intent, gamepad_intent, autopilot_intent )
                                  // chain, run in that order; see merge rules
  apply_ship_intent                // integrate orientation from
                                   // attitude_rate * Time::delta_secs;
                                   // resolve warp/pause/hud/orbit edges;
                                   // clear edge fields (keep thrust/boost
                                   // for step_physics this frame)
  step_physics                     // per substep: apply_thrust(state, &intent,
                                   // &control) — frozen intent, no input reads
  ... (unchanged render/HUD systems)
```

- `reset_intent` first: intent is **frame-scoped**. A disconnected pad,
  a released key, or a dropped mouse capture must produce zero thrust
  next frame, never stale thrust. `ShipIntent` is never persisted
  across frames except through `SimConfig`/`ShipControl` state the
  consumer already applied (ADR-0007: saved intent is re-derived;
  `external_accel` is forced to zero on load).
- Merge rules (keep the merge a pure, unit-tested function, e.g.
  `fn merge(current: &mut ShipIntent, next: ShipIntent)`): continuous
  fields (`thrust`, `attitude_rate`) are **added then clamped**
  (per-component to [-1, 1], thrust length to 1.0); `boost` is OR;
  edge actions are first-writer-wins (keyboard before pad, since
  keyboard is listed first). Autopilot is the exception: when
  `autopilot_intent` writes, it sets `source = Autopilot` and human
  producers *already ran* — so the resolver instead runs autopilot
  **first** and human producers skip writing while an
  `AutopilotActive` flag is set, except `pause_toggle`. This keeps
  "autopilot overrides the stick" a one-line decision, not a merge
  subtlety.
- `apply_ship_intent` integrates attitude as
  `orientation = (yaw * orientation * pitch * roll).normalize()`
  built from `attitude_rate * dt` (same composition shape as the
  current mouse code), and applies warp (`Set` absolute, `Step` walks
  the `[1, 10, 100, 1000]` ladder, clamped), pause, HUD, and orbit
  toggles — respecting the existing `bench.active` warp/pause guard.
  It is the **sole writer** of `ShipControl::orientation` for input
  purposes (spawn/respawn paths unchanged).
- `apply_thrust(state, intent, control)`: ship-local `intent.thrust`
  rotated by `control.orientation`, scaled by `THRUST * (boost ?
  BOOST : 1.0)`. **Always assign** `external_accel` (zero when
  `thrust` is zero); never early-return without assigning. It reads
  no `ButtonInput`/`Gamepad`/`Time`.

---

## 4. Xbox-layout mapping

Sign conventions are stated once, in the producer, and must be
verified on real hardware (gilrs stick-Y polarity is the one
uncertain sign; everything else is fixed by the enums). The mapping
is data, not code, once remapping lands (§5): every row is a
`(IntentAxis/IntentButton, GamepadAxis/GamepadButton)` pair.

| Intent | Gamepad (Xbox) | Keyboard equivalent | Behaviour |
|---|---|---|---|
| Strafe (thrust.x) | `LeftStickX` | A / D | Analog, −1..1. |
| Vertical (thrust.y) | `LeftStickY` | F / R | Analog; up = +y. |
| Forward thrust (thrust.z) | `RightTrigger2` (analog) | W | 0..1 → +z. |
| Reverse thrust (thrust.z) | `LeftTrigger2` (analog) | S | 0..1 → −z. Combined: `thrust.z = RT2 − LT2`, clamped to [−1, 1]. |
| Yaw rate | `RightStickX` | — (mouse) | Full deflection = `MAX_LOOK_RATE` rad/s (tunable constant, start 1.8). |
| Pitch rate | `RightStickY` | — (mouse) | Full deflection = `MAX_LOOK_RATE` rad/s. |
| Roll rate | `LeftThumb` / `RightThumb` (clicks) | — | Fixed `ROLL_RATE` while held (clicks are buttons, not axes). |
| Boost | `LeftTrigger` / `RightTrigger` (digital, `pressed()`) | Shift | Either while held. Use the digital thresholded form, not the analog value. |
| Warp step | `DPadUp` (+1) / `DPadDown` (−1) | 1 / 2 / 3 / 4 (absolute) | Walks `[1, 10, 100, 1000]`, clamped at ends. |
| Pause | `Start` (`just_pressed`) | P | Toggle. |
| HUD toggle | `North` (Y) | H | Toggle. |
| Orbit lines toggle | `West` (X) | O | Toggle. |
| Confirm / Cancel | `South` (A) / `East` (B) | — | **Reserved** for future menus; no flight effect in v0.3 scope. |
| `Select`, `Mode`, `DPadLeft/Right`, `C`, `Z`, `Other` | — | — | Unbound. DPad Left/Right are the natural future camera-view slots. |

Notes:

- **Left stick is thrust, right stick is look** — the reverse of
  many flight sticks, but it is the only 6-DoF layout a standard pad
  affords without a hat switch, and it matches "left = move, right =
  aim" (the left stick covers the three thrust axes, the right stick
  the two primary attitude axes; roll on stick clicks).
- **Triggers, not bumpers, for thrust:** triggers are analog, so
  partial thrust (approach flying) is possible, which the current
  `normalize()`d keyboard path cannot express. Bumpers-as-boost keeps
  the boost feel identical to Shift.
- **No keyboard-mouse requirement:** every flight action above has a
  pad equivalent, including warp and pause. The pad never captures
  the mouse; `handle_input`'s capture logic stays mouse-only, and
  `mouse_intent` simply writes zero when not captured.
- **Active pad:** the first `Gamepad` entity seen on
  `GamepadConnectionEvent::Connected`; on disconnect, fall back to
  the next connected pad or none. The producer queries
  `Query<(Entity, &Gamepad)>` and uses the tracked active entity
  (stored in a tiny `ActiveGamepad(Entity)` resource, demo-side).
  Never iterate "all pads and sum" — two pads fighting is worse than
  ignoring the second.

---

## 5. Deadzones, calibration, and remapping hooks

### 5.1 Deadzones (do this first, in `GamepadSettings`)

Applied per pad entity on connection via `Query<&mut GamepadSettings>`,
before any producer reads the pad. Starting values (verify on
hardware; sticks drift more than buttons):

| Input | Setting | Value |
|---|---|---|
| `LeftStickX/Y`, `RightStickX/Y` | `AxisSettings` deadzone ±, livezone ±1.0 | ±0.15 (flight sticks; Bevy default ±0.05 is too tight and buzzes) |
| `LeftTrigger2`, `RightTrigger2` | `ButtonAxisSettings` low / high | 0.08 / 0.95 (rest snap, full pull) |
| `LeftTrigger`, `RightTrigger`, all buttons | `ButtonSettings` | Keep Bevy defaults (0.75 / 0.65) unless boost chatter appears |

Because `AxisSettings::filter` rescales deadzone→livezone linearly,
`get()`/`left_stick()`/`right_stick()` already return 0 inside the
deadzone and 1.0 at full deflection. The producer adds **no** deadzone
of its own. If a radial (direction-preserving) deadzone is wanted
later, that is a producer-side curve on `get_unclamped()` — switch
only the stick axes to that path, and document the asymmetry (see
calibration below).

### 5.2 Remapping hook

Introduce a demo-side, serializable binding resource, read only by
`gamepad_intent`:

```rust
#[derive(Resource, Clone, Serialize, Deserialize)]
pub struct GamepadBindings {
    /// Semantic -> physical, e.g. IntentAxis::Strafe -> LeftStickX.
    pub axes: HashMap<IntentAxis, GamepadAxis>,       // or a fixed struct of fields
    pub buttons: HashMap<IntentButton, GamepadButton>,
    pub look_sensitivity: f32,   // rad/s at full deflection
    pub roll_rate: f32,
}
```

Default = the §4 table. Physics, `ShipIntent`, and `ShipControl`
never see `GamepadAxis`/`GamepadButton`; remapping is invisible
downstream. Persist `GamepadBindings` (and calibration, §5.3) in the
ADR-0007 demo snapshot section, alongside `ShipControl`/`ShipIntent`
— not in the physics snapshot.

### 5.3 Calibration hook

Bevy's `AxisSettings` deadzone is **symmetric about zero**, so it
cannot correct a stick whose rest position is offset (common on
cheap pads). Calibration therefore has two layers:

1. **Rest-position capture (later UI, sample via raw events):**
   read `RawGamepadAxisChangedEvent` / `get_unclamped()` for a few
   seconds, record the median rest value per axis, and store a
   per-axis `(rest_offset, scale)` in a `GamepadCalibration`
   resource (keyed by vendor/product id, since rest offset is
   per-device).
2. **Producer path:** when calibration exists for the active pad,
   `gamepad_intent` reads `get_unclamped()`, applies
   `(value − rest_offset) * scale`, then its own deadzone/livezone
   curve. When no calibration exists, it uses `get()` and Bevy's
   `GamepadSettings` as in §5.1. Calibration **replaces** Bevy's
   rescaling for that axis; it must not be stacked on top of it.

Until a calibration UI exists, the hook is just: `GamepadCalibration`
defaults to empty, and the producer branches on its presence. Do not
build the wizard in the v0.3 flight slice — the branch point is the
deliverable.

---

## 6. Focus, navigation, and HUD without keyboard-mouse

Menus are later; this section covers only what flight needs today
and what the future UI must reuse.

**Today (v0.3 flight slice):**

- **No focus system needed.** Flight has no focusable widgets: the
  HUD is a single non-interactive `Text` (as now). All pad actions
  are polled from the `Gamepad` component in `gamepad_intent`.
- **HUD feedback, not interaction:** on `GamepadConnectionEvent`,
  log and surface a transient HUD message ("Gamepad: <name>") via
  the existing `ShipControl::message`/`message_time` mechanism, and
  add one HUD line showing the active device
  (`Keyboard` / `Mouse` / `Gamepad: <name>`) from
  `ShipIntent::source` / the active-pad resource. Warp/pause/HUD/
  orbit toggles are already HUD-visible.
- **No mouse capture side effects:** connecting a pad must not grab
  the cursor, and pressing `Start` must not release it.

**Later (menus), reuse — don't reinvent:**

- Enabling `"gamepad"` also enables `bevy_input_focus`'s gamepad
  dispatch (`bevy_internal/gamepad` → `bevy_input_focus?/gamepad`):
  `InputDispatchPlugin` dispatches `GamepadButtonChangedEvent` to the
  focused entity, and `DirectionalNavigationMap` /
  `DirectionalNavigation` provide DPad/stick navigation. Future menus
  should use `InputFocus` + directional navigation, with `South` =
  confirm, `East` = cancel (the reserved rows in §4), and must keep
  the flight producer's DPad-warp binding disabled while a menu has
  focus (gate `gamepad_intent`'s edge actions on "no focused UI").
- A virtual cursor is explicitly **not** planned; do not add one
  speculatively.

---

## 7. What must NOT happen (the trap list)

1. **Gamepad state leaking into physics state.** No `Gamepad` entity,
   `GamepadSettings`, gilrs id, vendor/product id, or raw axis value
   may enter `stellar-physics`, `PhysicsState`, `Body`, or
   `external_accel`'s computation beyond the intent numbers. The
   intent layer is the only place Bevy input types are touched.
   `ShipIntent` contains no device/entity types — autopilot and
   gamepad are indistinguishable downstream.
2. **Polling `Gamepad` per substep.** `just_pressed` is frame-scoped
   and `get()` values are updated once per `PreUpdate`. Reading them
   inside `step_physics` (up to 8000 substeps/frame) re-fires edges
   and makes look/thrust warp-dependent. Sample once in `Update`,
   freeze for the frame.
3. **Integrating stick look per substep, or with sim dt.** Attitude
   integrates once per rendered frame with `Time::delta_secs()`
   (real time), exactly as mouse look does today. Warp multiplies
   *sim* time, never look speed.
4. **Normalizing thrust.** `apply_thrust`'s current `dir.normalize()`
   makes W, W+D, and half-trigger indistinguishable. Intent preserves
   magnitude; the consumer clamps length to 1.0 and scales by
   `THRUST * boost` only.
5. **A second deadzone.** `GamepadSettings` already zeroes and
   rescales sticks (`get()`) and snaps triggers. Hand-rolled
   thresholds on top shrink the live range and surprise calibration
   (§5.3). Tune `GamepadSettings` per pad; calibrate only via the
   `get_unclamped` branch.
6. **Stale intent.** No caching of last stick/trigger values in
   `ShipControl`, `ShipIntent`, or a producer-local static.
   `reset_intent` runs first every frame; a disconnected pad yields
   the empty `Query` and therefore zero intent, automatically.
7. **Edge actions as sticky state.** `pause_toggle`/`warp`/`hud_toggle`
   are consumed and cleared by `apply_ship_intent` in the same frame
   they are set. A leftover `true` would toggle pause every frame.
8. **Synthesizing keyboard/mouse input** from gamepad events
   (`ButtonInput<KeyCode>` injection, virtual mouse motion). It
   re-enters the old coupled path and breaks the bench guard and
   capture logic. Producers write intent, nothing else.
9. **Copying the examples' `.unwrap()`** on `Gamepad::get()` — pads
   report only the axes/buttons they have. `.unwrap_or(0.0)` /
   `.unwrap_or(false)` everywhere.
10. **Breaking `--bench`.** Warp/pause producers (keyboard *and*
    pad) stay behind the `bench.active` guard; `--bench` owns warp.
11. **Multiple pads summed, or last-query-order wins.** One tracked
    active pad (§4). Query iteration order is not a device-selection
    policy.
12. **Panicking with no pad / in headless CI.** The producer is a
    no-op with an empty `Query`; all mapping logic must be pure
    functions over `f32`s so it is unit-testable without hardware
    (`Gamepad` fields are `pub(crate)`, so tests cannot construct a
    fake `Gamepad` — test the extracted mapping, not the component).
    Screenshot verification in CI therefore exercises the keyboard
    path only; pad feel is verified manually on hardware.

---

## 8. Implementation sketch (for the implementing task, not this doc)

1. `Cargo.toml` (workspace): add `"gamepad"` to the `bevy` features.
   Nothing else.
2. `crates/stellar-demo/src/intent.rs` (new): `ShipIntent`,
   `WarpIntent`, `IntentSource`, `GamepadBindings` (+ default),
   `GamepadCalibration` (empty default), pure mapping functions
   (`keyboard_to_intent`, `gamepad_axes_to_intent`, `merge`, warp
   ladder), producers, `reset_intent`, `apply_ship_intent`,
   `apply_thrust` (moved from `main.rs`, signature
   `(state, &ShipIntent, &ShipControl)`).
3. `crates/stellar-demo/src/main.rs`: insert `ShipIntent::default()`
   and bindings; chain `reset_intent → (keyboard, mouse, gamepad)
   → apply_ship_intent → step_physics`; delete `handle_input`'s
   orientation/warp/pause/HUD/orbit code (split into producers);
   `step_physics` drops its `keys` parameter; HUD shows active
   device; connection-event system for HUD message + per-pad
   `GamepadSettings` tuning.
4. Tests (headless, no hardware): mapping sign/magnitude tables,
   deadzone/livezone rescale expectations, warp ladder clamping,
   merge clamping, `apply_thrust` zero/analog/boost cases,
   intent-reset produces zero after a disconnected frame.
5. Manual (hardware) verification checklist: connect/disconnect
   mid-flight, stick rest drift, trigger partial thrust, DPad warp
   at 1000x (no runaway), pause while paused, boost, roll clicks,
   second pad ignored, `--bench` unaffected, wasm build still
   compiles.

## Sources

- `bevy-0.20.1/examples/input/gamepad_input.rs` — polling `Gamepad`,
  `get()` on axes/triggers, `just_pressed`.
- `bevy-0.20.1/examples/input/gamepad_input_events.rs` — connection /
  axis / button / state-changed messages, ordered `GamepadEvent`.
- `bevy-0.20.1/examples/input/gamepad_rumble.rs` — `GamepadRumbleRequest`.
- `bevy_input-0.20.1/src/gamepad.rs` — `Gamepad`, `GamepadButton`,
  `GamepadAxis`, `GamepadSettings`/`AxisSettings`/`ButtonSettings`/
  `ButtonAxisSettings` (defaults and rescaling), event structs.
- `bevy_gilrs-0.20.1/src/{lib.rs,gilrs_system.rs,converter.rs}` —
  `GilrsPlugin` scheduling, raw-event conversion, DPad filter.
- `bevy_internal-0.20.1/src/default_plugins.rs` — `GilrsPlugin` in
  `DefaultPlugins` under `bevy_gilrs`.
- `docs/PLAN-v0.2.md` §1, §2.2, §2.4, §4 Wave 2; `docs/adr/0006-*`,
  `docs/adr/0007-*` (intent assumptions, snapshot boundary rules).
