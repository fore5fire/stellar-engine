# Surface vehicle UI: driving instruments and warnings

**Status:** Research specification; no engine or demo code is changed by this
document.
**Inputs:** `docs/research/vehicles.md` is authoritative for vehicle physics and
EVA transitions; `docs/research/vehicle-implementation.md` defines the planned
module boundaries; `docs/research/suit-hud.md` supplies the presentation-only
HUD pattern.

## 1. Scope and invariants

The vehicle HUD is a presentation-only view of the surface vehicle currently
controlled by the local player. It does not write vehicle pose, velocity,
attitude, input intent, wheel state, contacts, occupant attachment, or EVA
state. It introduces no fuel, damage, health, engine, gearbox, or physiological
model. Those systems must not be inferred from driving state.

Build a pure `VehicleHudView` from the authoritative `VehicleState`, its ordered
wheel/contact states, vehicle configuration, and the local control/occupant
state. Use barycentric `f64` for simulation-derived values. Convert to display
precision only while formatting. Render interpolation, camera suspension,
`ActiveFrame`, wall-clock time, and render-frame count never supply authoritative
values or expire warnings.

Show the panel only while the player controls an existing vehicle. With no
controlled vehicle, remove or clear it; do not leave a stale panel after leaving
a vehicle, switching to a ship/suit, removing a vehicle, or changing focus.
The existing top-left ship/performance HUD and the bottom-left suit HUD remain
unchanged. If both are present, use a separate bottom-right vehicle panel.

## 2. View model

```text
VehicleHudView {
    vehicle_id: BodyId,
    label: String,
    mode: Driving | Parked | Entering | Exiting,
    speed_mps: f64,
    drive_intent: Forward | Reverse | None,
    throttle: f64,
    brake: f64,
    steering: f64,
    wheels: Vec<WheelHud>,
    warnings: WarningSet,
}

WheelHud {
    part_id: stable ordered part id,
    grounded: bool,
    compression_m: f64,
    max_travel_m: f64,
    spin_rad_s: f64,
    steering_deg: f64,
    traction: Nominal | NoContact | SlopeGated | Unknown,
}

WarningSet {
    no_ground_contact: bool,
    traction_gated: ordered part ids,
    at_travel_limit: ordered part ids,
    contact_saturated: bool,
    exit_blocked: bool,
}
```

`mode` is derived from authoritative control and attachment state, not from
camera or render mode. `Entering` and `Exiting` are shown only when the
corresponding transition state exists; otherwise use `Driving` or `Parked`.
Do not create a second transition state machine for the HUD.

`speed_mps` is the magnitude of the authoritative barycentric vehicle velocity
and is labelled `SPEED`, not `GROUND SPEED`. A ground-relative speed instrument
requires a separately defined reference surface point and surface velocity; do
not silently substitute the nearest wheel or the rendered chassis transform.

`throttle`, `brake`, and `steering` are requested input-intent values, not
applied tire forces. Preserve their signs: positive throttle is forward and
positive brake is braking. The current `vehicles.md` does not define a steering
sign convention; until it does, display the raw signed value without labelling
a turn direction rather than inventing one. Clamp only the displayed intent to
its documented input range; never use the display value to drive the
simulation.

## 3. Instruments and layout

Use fixed ASCII rows in stable wheel-part order, for example:

```text
VEHICLE: Rover   MODE: DRIVING
SPEED: 12.34 m/s   INTENT: FORWARD
THROTTLE: 0.50   BRAKE: 0.00   STEER: +0.20
WHEELS: FL CONTACT 0.030/0.200 m (15.0%) spin +4.20 rad/s steer +12.0 deg
        RR CONTACT 0.025/0.200 m (12.5%) spin +4.10 rad/s steer +12.0 deg
WARNINGS: NONE
```

Show actual suspension compression and configured maximum travel, with a
percentage only when `max_travel_m > 0` and both values are finite. An
uncontacted wheel shows `AIR` rather than a fabricated compression or traction
value. Spin and steering are authoritative wheel state; visual wheel travel and
camera smoothing never replace them.

Speed uses two decimals, throttle/brake/steering use two decimals with an
explicit sign for steering, compression and travel use three decimals, spin uses
two decimals, and steering uses one decimal. Percentages use one decimal. A
non-finite or otherwise invalid value formats as `n/a`; it must never produce
`NaN`, infinity, or a non-finite percentage.

The panel is non-interactive. It does not capture the mouse, change input focus,
or add gamepad navigation. In a future per-player HUD implementation, root and
ownership must be keyed by player slot and `BodyId`, never by “the first
vehicle.”

## 4. Wheel and traction readouts

Each wheel row is derived independently from its stable part id and contact
state. Do not average chassis contact or suspension values to hide one bad
wheel.

- `CONTACT`: the wheel is grounded according to the solver's ground-snap and
  relative-normal-velocity rule.
- `AIR`: the wheel is not grounded; no suspension or tire force is claimed.
- `SLOPE GATED`: the solver's per-wheel drive-slope gate rejected tangential
  drive/brake/lateral friction while normal contact remains. This is the same
  gate as `vehicles.md`, not a UI-estimated slope from a mesh or biome tint.
- `UNKNOWN`: required authoritative telemetry is unavailable. Do not guess from
  wheel spin, camera motion, or input intent.

Suspension at the configured travel limit is reported as `AT TRAVEL LIMIT`, not
as proof of a collision or failure. Wheel spin alone is not a traction or speed
measurement because slip can be nonzero.

## 5. Warnings

Warnings are state-based and remain visible for as long as their underlying
state persists. They are not one-shot wall-clock messages and do not replace
one another.

| Warning | Exact trigger and presentation |
|---|---|
| `NO GROUND CONTACT` | No wheel is grounded while the vehicle is in driving mode. Show the warning independently of other warnings. |
| `TRACTION GATED: <part ids>` | At least one grounded wheel has the authoritative slope-gate result. List ids in stable part order; do not average wheel normals. |
| `AT TRAVEL LIMIT: <part ids>` | At least one contacted wheel has compression at its configured maximum travel. This is informational and does not alter physics. |
| `CONTACT SATURATED` | The vehicle stepper reported contact-cap saturation. Show only from that authoritative report; never infer it from penetration or rendered motion. |
| `EXIT BLOCKED` | An explicit vehicle-to-EVA exit attempt was rejected by the authoritative port/speed/clearance gates. Clear it when the exit state or underlying blocker clears; do not move the suit or vehicle from the HUD. |

If the current vehicle contract does not expose a required flag or rejection
reason, the corresponding warning is `UNKNOWN`/not shown until that authoritative
telemetry exists. The UI must not manufacture impact severity, entry/exit
rejection, or saturation from presentation state. In particular, no fuel-low,
health, engine-overheat, or damage warning is part of this slice.

A paused simulation freezes the values and warning set. Warp changes values only
through simulated time. Save/load reconstructs the view from authoritative state;
no warning timer, camera state, or HUD layout is serialized as vehicle physics.

## 6. Required tests

Add headless pure view-model and formatter tests using authoritative vehicle
fixtures. Dense rendering or screenshot checks supplement, but never replace,
these tests.

- `vehicle_hud_instruments_match_state`: exact speed, signed intent values,
  units, rounding, stable wheel order, and non-finite/`n/a` handling.
- `vehicle_hud_wheel_rows_match_contact_and_suspension`: grounded/air rows,
  actual compression and travel, spin, steering, and zero/invalid travel
  configuration; no contact must not claim suspension or tire force.
- `vehicle_hud_traction_warning_is_per_wheel`: a steep wheel is listed while
  another wheel remains nominal; biome changes and an averaged chassis normal
  do not change the result.
- `vehicle_hud_simultaneous_warnings_stay_visible`: on a grounded fixture,
  traction-gated, travel-limit, saturation, and exit-blocked warnings coexist
  without overwriting or hiding instrument rows; a separate no-ground fixture
  verifies that warning independently.
- `vehicle_hud_warning_persistence_and_pause`: warning state persists without a
  timer and is identical across render frames and while paused; simulated state
  changes are the only cause of change.
- `vehicle_hud_frame_switch_and_render_interpolation_are_presentation_only`:
  identical authoritative states produce identical views across active-frame
  changes and render interpolation, and the HUD writes no physics state.
- `vehicle_hud_snapshot_roundtrip_and_pruning`: mid-drive, seated, capture, and
  release snapshots reproduce the derived view; removing/merging a vehicle or
  leaving control clears its panel deterministically without adding HUD state to
  the physics snapshot.
- `vehicle_hud_only_for_controlling_player`: ship, suit, uncontrolled vehicle,
  and another player's vehicle do not produce a stale or incorrectly owned
  panel.
- `vehicle_hud_ascii_layout_no_clipping`: fixed rows and all simultaneous
  warnings fit the target demo resolutions without tofu, mid-token wrapping, or
  overlap with the ship/suit HUD; include the supported split-screen viewport
  case if split-screen is enabled.

Retain all driving, collision, EVA-transition, frame-invariance, save/replay,
and pruning tests from `vehicles.md`. HUD tests observe those contracts rather
than replacing them. Demo/integration coverage should drive over flat and steep
terrain, become airborne, attempt an unsafe exit, pause/warp, save/reload, and
enter/exit the vehicle while verifying panel ownership and unchanged ship/suit
HUD behaviour.
