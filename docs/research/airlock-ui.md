# Airlock UI: cycle status, pressure readouts, and hatch controls

**Status:** Specification only; no engine changes.  
**Authority:** `docs/research/airlocks.md` and
`docs/research/airlock-implementation.md`; presentation conventions come from
`docs/research/suit-hud.md`.

## 1. Contract and scope

The airlock panel is a presentation-only view of the authoritative chamber
associated with a compatible ship or station `DockPort`. The physics chamber,
`DockPort` capture/attachment path, and life-support state remain authoritative.
The demo may derive an ephemeral `AirlockHudView` and translate explicit button
or key presses into physics commands, but must not simulate pressure, change
hatch state, refill a suit, or cache a second authoritative cycle in the UI.

Use the pinned suit's exact `(carrier, PortId)` while pinned; otherwise use the
currently focused compatible chambered port. Clear the panel when there is no
suited player or valid target. An unchambered port retains its existing direct
capture/service presentation and gets no chamber pressure or hatch controls.
The v0.3 direct EVA exit remains independent of this panel and does not require
an outbound pressure cycle.

The view is rebuilt from a coherent fixed-step snapshot after simulation. It is
not serialized. Render interpolation, `ActiveFrame`, wall-clock time, and render
frame count never supply cycle, pressure, hatch, or service values. Use fixed
ASCII rows and explicit text tokens; colour must not be the only status signal.

## 2. View model and cycle status

A conceptual view contains:

```text
AirlockHudView {
    key: (BodyId, PortId),
    phase: AirlockPhase,
    pressure: PressureView,
    settle: SettleView,
    inner_hatch: HatchView,
    outer_hatch: HatchView,
    service: ServiceView,
    controls: ControlAvailability,
    fault: Option<FaultView>,
}
```

`PressureView` contains the chamber, cabin, exterior, active target, tolerance,
and optional signed boundary error. `SettleView` contains the authoritative
`equalization_elapsed_s`, configured dwell, and its display state. Each
`HatchView` contains the actual open/closed state and a separate permission or
lock reason. `ServiceView` follows the existing suit-HUD service contract and is
orthogonal to the pressure phase.

Display the exact `AirlockPhase`; never infer readiness from pressure alone or
from a button's previous state.

| Phase | Status text | Pressure operation shown | Hatch permission shown |
|---|---|---|---|
| `ExteriorReady` | `EXTERIOR READY` | Exterior boundary | Outer may open only with exterior pressure within tolerance; inner locked closed |
| `Pressurizing` | `PRESSURIZING` | Pressurization target | Both hatches closed and locked |
| `EqualizingCabin` | `CABIN EQUALIZING` | Cabin boundary; inner valve active | Both hatches closed and locked |
| `CabinReady` | `CABIN READY` | Cabin boundary | Inner may open; outer locked closed |
| `Depressurizing` | `DEPRESSURIZING` | Depressurization target | Both hatches closed and locked |
| `EqualizingExterior` | `EXTERIOR EQUALIZING` | Exterior boundary; outer valve active | Both hatches closed and locked |
| `Fault` | `FAULT: <reason>` | No transfer | Both closed; cycle, hatch-opening, and service controls disabled |

A phase transition does not automatically open a hatch. `CabinReady` does not
mean servicing is active, and `ExteriorReady` does not mean the outer hatch is
open. Any invalid state or interlock violation is shown as `FAULT`, not silently
corrected by the formatter.

## 3. Pressure and equalization readouts

Show the following fixed rows, using the authoritative f64 values and Pa units:

```text
AIRLOCK: Ship/Port-01   PHASE: CABIN EQUALIZING
CHAMBER: 100900.0 Pa   CABIN: 101325.0 Pa   EXTERIOR: 0.0 Pa
TARGET: CABIN   ERROR: -425.0 Pa   TOLERANCE: 100.0 Pa
SETTLE: RESET   GAS: 12.345 kg
INNER: CLOSED   LOCKED: CABIN EQUALIZING
OUTER: CLOSED   LOCKED: CABIN EQUALIZING
CYCLE: EQUALIZATION ACTIVE   SERVICE: UNAVAILABLE
```

The error is `chamber_pa - boundary_pa` for the active equalization boundary.
Show the intermediate target during pressurization or depressurization and the
final boundary during equalization. Pressure percentages are not readiness
indicators.

`SETTLE` is derived only from chamber state:

- `NOT MATCHED` or `RESET` when the pressure is outside tolerance or the required
  valve/hatch conditions are not maintained;
- `ACCUMULATING x/y s` while the boundary is matched and dwell is accumulating;
- `COMPLETE` in the corresponding ready phase; and
- `n/a` outside an equalization/ready phase.

The elapsed and required values use simulated seconds, formatted to two
decimals. A pressure match with insufficient dwell remains `CABIN EQUALIZING` or
`EXTERIOR EQUALIZING`; it never enables a hatch early. Invalid or non-finite
values format as `n/a` alongside `FAULT`; the UI must not print NaN/infinity or
clamp them into apparently valid readings.

## 4. Hatch and cycle controls

Hatch commands are explicit requests: `OpenInner`, `CloseInner`, `OpenOuter`,
and `CloseOuter`. Closing a hatch is available when that hatch is open in a valid
state. Opening is available only when all of the following hold:

- inner: `CabinReady`, inner closed, outer closed, and valid chamber state;
- outer: `ExteriorReady`, exterior pressure within tolerance, outer closed, and
  inner closed.

The UI disables a command that would violate the interlock and shows the reason,
for example `LOCKED: CLOSE OUTER FIRST` or `LOCKED: PRESSURE NOT MATCHED`. The
physics command remains the final authority and rejects invalid requests. Never
optimistically flip an open/closed icon or phase after a click; the next
authoritative fixed-step state supplies the visible result.

Cycle actions use the same explicit-intent pattern. `Pressurize` is offered only
for a valid sealed inbound cycle (normally a pinned occupant in `ExteriorReady`
with both hatches closed). `Depressurize` is offered only for a valid sealed
outbound cycle; it is not a replacement for direct EVA exit. Cabin and exterior
equalization follow the physics phase transitions and need no UI-generated gas
transfer. Capture and undock remain in the existing docking controls; this panel
only reports their chamber prerequisites.

Service remains an explicit toggle, eligible only while the suit is the pinned
occupant, the phase is `CabinReady`, cabin pressure is within tolerance, and both
hatches are closed. Opening either hatch cancels service through the physics
command. A requested but ineffective service shows the existing unavailable/off
state plus a separate reason such as `BLOCKED: HATCH OPEN`; it never displays a
refill or changes chamber pressure.

### Phase control summary

| Phase | Available UI actions |
|---|---|
| `ExteriorReady` | Close outer if open; open outer if matched and inner closed; pressurize only when sealed-cycle preconditions hold |
| `Pressurizing`, `EqualizingCabin`, `Depressurizing`, `EqualizingExterior` | Show active operation and lock both hatches; no new cycle or hatch-opening action |
| `CabinReady` | Close/open inner as permitted; service only while sealed and matched; depressurize only for a valid sealed outbound cycle |
| `Fault` | No cycle, hatch-opening, or service action; only an explicitly implemented valid reset/re-registration path may recover |

## 5. Layout and persistence

Place the airlock panel as a separate fixed-row text panel stacked with the
bottom-left suit HUD, without covering the existing top-left ship/performance
HUD. Keep status, pressure, hatch, service, and lock-reason rows visible together;
do not overwrite one warning with another. Verify 1280x720 and 1920x1080 layouts
without wrapping mid-token or clipping.

Saving and loading reconstructs the view from `AirlockState`, its configuration,
and the existing attachment/life-support state. No `AirlockHudView`, button
state, warning timer, or formatted text belongs in a snapshot. Pause freezes the
readings; warp changes them only by running fixed simulation steps.

## 6. Required tests

Add headless pure view-model, formatter, and command-availability tests using
authoritative physics fixtures. These tests complement, and do not replace, the
physics tests in `airlocks.md` §6 and the suit-HUD tests in `suit-hud.md` §5.

- `airlock_ui_phase_labels_match_state`: all seven phases produce the specified
  labels; pressure alone never changes the displayed phase; servicing remains a
  separate orthogonal status.
- `airlock_ui_pressure_rows_match_state`: chamber/cabin/exterior, targets,
  tolerance, signed error, gas mass, units, and rounding match the fixture;
  invalid values produce `n/a` and a fault rather than non-finite text.
- `airlock_ui_equalization_dwell_gates_readiness`: matched pressure with incomplete
  dwell remains equalizing and keeps hatches locked; mismatch resets the settle
  display; ready appears only after the authoritative dwell transition.
- `airlock_ui_hatch_permissions_and_interlock`: cover every phase, outer pressure
  mismatch, inner/outer open attempts, simultaneous-open rejection, and disabled
  reasons; actual hatch state and permission are never conflated.
- `airlock_ui_commands_are_explicit_and_non_optimistic`: button/key input emits
  intents without mutating the view or physics; close-outer then pressurize and
  close-inner then depressurize sequences preserve the required order, and
  invalid commands are rejected.
- `airlock_ui_service_and_hatch_cancellation`: capture alone is not service;
  ready sealed service shows the correct state, while opening a hatch or losing
  pressure cancels it without catch-up or a pressure change.
- `airlock_ui_fault_fails_closed`: invalid configuration/state shows `FAULT`, both
  hatches closed, service unavailable, and unsafe controls disabled.
- `airlock_ui_render_time_pause_warp_frame_invariant`: identical physics states
  produce identical views across render frames, active-frame changes, and pause;
  warp has no direct UI effect and no wall-clock warning expires.
- `airlock_ui_snapshot_roundtrip_and_target_pruning`: save/reload during every
  active phase reconstructs the same view without serialized HUD state; removing
  the suit, port, or chamber clears stale panels deterministically.
- `airlock_ui_ascii_layout_no_clipping`: simultaneous phase, pressure, hatch,
  service, and fault warnings fit both target resolutions without overlap with
  either existing HUD.

Demo/integration coverage runs capture -> close outer -> pressurization -> cabin
equalization -> explicit service -> depressurization -> exterior equalization ->
open outer -> undock. Assert the phase, pressure/settle rows, hatch permissions,
and service state at each step, save/reload during active phases, and verify that
no transition or HUD update teleports the suit.
