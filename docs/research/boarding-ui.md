# Boarding UI: capture prompts and status

**Status:** Specification only; no engine changes.  
**Scope:** v0.3 external airlock capture for the player-controlled `Kind::Agent`
suit on a ship or station. Interior rooms, hatch interaction, and direct
ship-to-station attachment transfers remain deferred.  
**Sources:** `docs/research/boarding.md` is authoritative for capture physics;
`docs/research/eva-suit.md` and `docs/research/suit-hud.md` define suit and
service state; `docs/research/boarding-implementation.md` defines the thin demo
adapter.

## 1. Presentation contract

Create a pure `BoardingHudView` from authoritative fixed-step suit, port,
attachment, dwell, capture-evaluation, and service state. Format it for the demo
HUD. The view must not write suit pose, velocity, intent, resources, attachment,
dwell, tether, or service state. It must not select or replace a physics capture
candidate, advance dwell, or infer authoritative state from a camera, render
transform, `ActiveFrame`, interpolation, wall-clock time, or render-frame count.

Show the panel only for an existing player-controlled suit. With no suited
player actor, or after the suit/attachment is removed, show no stale boarding
panel. UI selection and formatting are not snapshot state and are reconstructed
after load.

The existing suit HUD remains in place, including its resource and service
readouts. Boarding status must agree with `SuitHudView.service`; it must not
introduce a second resource or service state machine.

## 2. Readout model

```text
BoardingHudView {
    mode: Hidden | Approach | Capturing | Pinned,
    target: AirlockReadout,       // absent only in Hidden
    gates: [GateReadout; 4],
    dwell: DwellReadout,
    service: ServiceReadout,      // OFF | READY | ACTIVE | UNAVAILABLE
    undock: UndockReadout,        // AVAILABLE | NOT_PINNED
}

AirlockReadout {
    carrier_label,                // ship or station identity
    port_label,
}

GateReadout {
    name: Distance | Lateral | RelativeSpeed | Alignment,
    state: Pass | Fail,
    value, limit, unit,
}

DwellReadout {
    elapsed_s, required_s, remaining_s,
}
```

Mode priority is:

1. `Pinned` when the suit has an authoritative attachment; target the attached
   carrier and port.
2. `Capturing` when the selected compatible port has active dwell with all four
   gates currently passing.
3. `Approach` when a compatible port is targeted but capture is not active.
4. `Hidden` when there is no relevant target or attachment.

If multiple candidates are eligible for presentation, choose deterministically
by stable carrier/port identity, with active capture ahead of a merely nearby
port. This choice is presentation-only and never changes independent physics
dwell records. Servicing does not replace `Pinned`; it is reported separately.

## 3. Capture gates and prompts

Use the EVA profile and values from the same fixed-step capture evaluation as
physics; do not duplicate gate mathematics in the HUD.

| Readout | Starting limit | Display meaning |
|---|---:|---|
| Distance | `0.30 m` | Suit-body-centre distance from the port |
| Lateral | `0.10 m` | Lateral residual magnitude |
| Relative speed | `0.20 m/s` | Suit speed relative to the moving port point |
| Alignment | `5°` | Docking-interface `+Z` versus port outward axis |
| Dwell | `0.50 s` | Continuous simulated time with every gate passing |

Alignment is the physics docking-interface alignment, not camera yaw. A face-in
look adapter must not make the HUD claim alignment from look forward alone.

| Mode/state | Primary prompt and status |
|---|---|
| `Approach` | `APPROACH AIRLOCK`; show every failed gate as `FAIL`. While a failed gate has reset dwell, show `DWELL: RESET`. |
| `Capturing` | `CAPTURING: HOLD STEADY` and `DWELL: elapsed/required s`. Acceptance is automatic after continuous dwell; no capture button or render-time action is implied. |
| `Pinned`, service ready | `CAPTURED: <carrier>/<port>`, `SERVICE: READY`, `UNDOCK: AVAILABLE`. |
| `Pinned`, service active | `CAPTURED: <carrier>/<port>`, `SERVICE: ACTIVE`, `UNDOCK: AVAILABLE`. |
| `Pinned`, incompatible airlock | `CAPTURED: <carrier>/<port>`, `SERVICE: UNAVAILABLE`, `UNDOCK: AVAILABLE`. |

Capture alone never displays `ACTIVE` or a refill. Service remains an explicit
interaction. Undock is also explicit and appears only while pinned. After
undock, return to free-EVA presentation; show no timed success message. A
ship-to-station transfer requires undocking into free EVA and then approaching
the station port; never show a direct transfer prompt.

## 4. Layout and formatting

Use a separate bottom-right ASCII panel with fixed rows so simultaneous gate
failures remain visible. The existing top-left ship HUD and bottom-left suit HUD
remain unchanged. Do not use colour alone: every state also has text such as
`PASS`, `FAIL`, `HOLD`, `READY`, or `ACTIVE`.

Example capturing panel:

```text
AIRLOCK: SHIP/PORT   CAPTURING: HOLD STEADY
DIST 0.28/0.30 m OK   LAT 0.08/0.10 m OK
SPEED 0.12/0.20 m/s OK   ALIGN 3.0/5.0 deg OK
DWELL 0.32/0.50 s
```

Example pinned panel:

```text
AIRLOCK: STATION/PORT   CAPTURED: PINNED
SERVICE: READY   UNDOCK: AVAILABLE
```

Format distances and relative speed to two decimals in their displayed units,
alignment to one decimal in degrees, and dwell to two decimals in seconds.
Non-finite or unavailable values display `n/a`, never NaN or infinity. Warnings
are state-based and remain while their underlying state persists; they do not
expire on wall-clock timers. Pause freezes dwell and resource readouts. Warp
changes them only through fixed simulated steps.

## 5. Required tests

Add headless pure view-model and formatter tests using authoritative physics
fixtures:

- `boarding_hud_capture_gate_matrix`: distance, lateral, speed, and alignment
  boundaries produce the correct values and `PASS`/`FAIL` labels; simultaneous
  failures remain visible and failed gates reset dwell.
- `boarding_hud_dwell_progress_reset_and_acceptance`: cover zero, partial, and
  just-before-complete dwell, then acceptance. Verify `Approach -> Capturing ->
  Pinned`, with no render-frame or wall-clock dwell consumption.
- `boarding_hud_capture_is_not_service`: capture preserves pose/velocity and
  does not refill; the panel shows `Pinned` plus `READY`, `UNAVAILABLE`, or
  `ACTIVE` according to authoritative service state.
- `boarding_hud_ship_and_station_targets`: both carrier types show the correct
  port identity and use moving-port values, including a spinning station.
- `boarding_hud_interface_alignment_not_camera`: nonidentity carrier, port,
  interface, and look frames, including the face-in adapter, agree with the
  physics alignment result and never infer it from a render transform.
- `boarding_hud_candidate_independence_and_target_determinism`: multiple ports
  keep independent dwell; presentation target selection is stable and cannot
  overwrite another candidate.
- `boarding_hud_undock_and_transfer_prompts`: undock is available only while
  pinned; release returns to free EVA without a snap and never offers direct
  ship-to-station attachment swapping.
- `boarding_hud_render_time_pause_and_frame_switch`: identical authoritative
  states produce identical views across render frames, pause, and active-frame
  changes; warnings never expire by wall-clock time.
- `boarding_hud_snapshot_roundtrip_and_pruning`: mid-dwell, pinned, mid-service,
  and just-undocked snapshots reproduce the derived view without serialized HUD
  state; suit/carrier/port removal clears stale targets and prompts.
- `boarding_hud_ascii_layout_no_clipping`: all fixed rows and simultaneous
  failures fit the target demo resolutions without tofu, mid-token wrapping,
  or overlap with either existing HUD.

Retain the physics tests in `boarding.md` and HUD tests in `suit-hud.md`. Demo
integration coverage must exercise ship and station capture, explicit service,
undock, transfer through free EVA, spinning-station behaviour, pause/warp,
frame rebasing, and save/reload continuity.
