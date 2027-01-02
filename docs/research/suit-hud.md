# EVA suit HUD: life support, tether, and suit status

**Status:** Specification only; no engine changes.  
**Sources:** `docs/research/eva-suit.md` is authoritative; `docs/research/eva-impl.md` assigns demo HUD state to `crates/stellar-demo/src/eva.rs`.

## 1. Contract and scope

The suit HUD is a presentation-only view of the single suited actor in the v0.3 EVA scope. It must not write suit pose, velocity, intent, resources, tether state, attachment state, or flags. It introduces no health, death/respawn, CO2 inventory, toxicity, or physiological model.

Build a pure `SuitHudView` from the authoritative `SuitState`, `LifeSupportState`, `SuitConfig`/`LifeSupportConfig`, tether, ground/attachment state, and suit flags. Format that view for the demo HUD; do not keep a second mutable simulation resource state. Tether range and radial speed are computed in barycentric f64. `ActiveFrame`, render interpolation, wall-clock time, and render-frame count never supply authoritative HUD values.

Show the suit panel only while the player controls an existing suit. With no suited player actor, retain the existing ship HUD unchanged and show no stale suit panel. The panel uses ASCII text and fixed rows so simultaneous warnings remain visible and are not conveyed by colour alone.

## 2. Readout model and layout

The view contains:

```text
SuitHudView {
    mode: FreeFlight | Grounded | Pinned,
    oxygen: ResourceReadout,
    power: ResourceReadout,
    jet: ResourceReadout,
    thrust: ThrustReadout,
    scrubber: ScrubberReadout,
    service: ServiceReadout,
    tether: TetherReadout,
}

ResourceReadout {
    value, capacity, fraction, band: Nominal | Low | Critical,
}

TetherReadout {
    status: None | Dormant | Slack | Taut | Blocked,
    anchor_label, distance_m, max_length_m, radial_speed_mps,
}
```

Use a bottom-left panel, separate from the existing top-left ship/performance HUD:

```text
SUIT: FREE FLIGHT   THRUST: READY   SCRUBBER: ON
O2: 0.850/1.000 kg (85.0%)   POWER: 850.0/1000.0 J (85.0%)
JET: 12.00/20.00 m/s (60.0%)   SERVICE: OFF
TETHER: TAUT   Ship/Hardpoint   12.00/20.00 m   radial: +0.30 m/s
```

Formatting is display-only: oxygen uses three decimals in kg, power one decimal in J, jet delta-v and tether lengths two decimals, percentages one decimal, and signed radial speed two decimals in m/s. Positive radial speed is outward. A zero-length tether has no radial direction and displays `radial: n/a`; it must not produce NaN or infinity. Non-positive configured capacities likewise display `n/a` rather than a non-finite percentage.

Mode is `Pinned` when attached, otherwise `Grounded` when the authoritative ground state is grounded, otherwise `FreeFlight`. Servicing does not replace the pinned mode; it is reported separately.

## 3. Life-support and suit-status rules

Each resource row shows its authoritative absolute value, configured capacity, percentage, and band:

- `Nominal`: fraction greater than 0.20.
- `Low`: value is positive and fraction is at most 0.20.
- `Critical`: value is zero. Oxygen zero must also agree with the physics critical-life-support flag.

These bands are HUD policy only. They do not change consumption, thrust, scrubbing, contact, tether, walking, or gravity behaviour.

Derive control readouts from the same depletion rules as the solver:

| Condition | `THRUST` readout | `SCRUBBER` readout |
|---|---|---|
| Energy and jet delta-v both positive | `READY` | On only when oxygen is also positive |
| Jet delta-v zero, energy positive | `NO JET` | On only when oxygen and energy are positive |
| Energy zero, jet delta-v positive | `NO POWER` | `OFF: NO POWER` |
| Both energy and jet delta-v zero | `NO POWER + JET` | `OFF: NO POWER` if oxygen is positive, otherwise `OFF: NO O2/POWER` |
| Oxygen zero, energy and jet positive | `READY` | `OFF: NO O2` |

In particular, v0.3 does **not** disable translation thrust merely because oxygen is zero. The HUD must not imply otherwise. Resource values remain clamped at zero by physics; the HUD never creates negative debt.

Service readout is `OFF` while free, `READY` when pinned at a compatible airlock but explicit service is inactive, `ACTIVE` while explicit servicing is active, and `UNAVAILABLE` when pinned without a compatible service airlock. Capture or pinning alone never displays a refill or directly changes resource values; pinned idle consumption still follows the simulation rules. During active service, the rows show the actual simulated values approaching capacity, net of idle consumption and clamped by the physics service rule.

Warnings are state-based, not timed messages: low/critical resource bands, thrust/scrubber unavailability, and tether blocking remain visible for as long as their underlying state persists. Pausing freezes resource values; warp changes them only through simulated time.

## 4. Tether readout

For an attached tether, compute in barycentric f64:

```text
d = x_suit - x_anchor
D = |d|
L = max_length_m
u = (v_suit - v_anchor) dot (d/D)   when D > 0
```

A body-point anchor uses the shared body attitude and `v_anchor = v_body + omega_body × (R_body * offset)`; a body-centre anchor uses `v_anchor = v_body`. The HUD does not reimplement anchor motion in a render frame.

Status priority is:

1. `None` when no tether exists.
2. `Dormant` while the suit is pinned; tether solving is suspended.
3. `Blocked` when authoritative `TetherBlocked` is set during free-suit constraint resolution.
4. `Taut` when `D >= L - tolerance`, where `tolerance = 1e-6 * max(1, L)` metres is presentation-only rounding protection.
5. `Slack` otherwise.

Show the anchor label and actual `D/L`, never a clamped substitute for `D`. A blocked tether may legitimately have `D > L` because surface non-penetration wins; the HUD reports `BLOCKED` rather than claiming the length invariant holds. Slack, taut, and blocked are constraint states, not tension measurements. Rope geometry remains a presentation view and has no effect on these values.

## 5. Required tests

Add headless pure view-model/formatter tests for the demo HUD, using authoritative states produced by the physics fixtures:

- `suit_hud_resource_rows_match_state`: exact absolute values, capacities, percentages, units, rounding, and nominal/low/critical boundaries at 20% and zero.
- `suit_hud_depletion_readouts_match_solver_gates`: zero jet, zero energy, and zero oxygen produce the table above; oxygen zero with energy and jet still shows thrust ready while the scrubber is off.
- `suit_hud_simultaneous_warnings_stay_visible`: multiple low/critical resources and a blocked tether do not overwrite one another; values never become negative or non-finite.
- `suit_hud_tether_states_and_radial_sign`: cover none, slack, taut at the length boundary, blocked with `D > L`, dormant while pinned, zero range, and positive/negative radial speed.
- `suit_hud_moving_body_point_anchor`: tether range/radial speed use shared attitude and `omega × r`, including a spinning station anchor.
- `suit_hud_capture_is_not_service`: capture alone adds no refill and any resource change matches pinned idle consumption; it shows ready/unavailable rather than active/refilled, while explicit service shows `ACTIVE` and subsequent authoritative refills.
- `suit_hud_render_time_pause_and_frame_switch_are_presentation_only`: identical physics states produce identical views across render frames, active-frame changes, and pause; no wall-clock warning expiry occurs.
- `suit_hud_snapshot_roundtrip_and_pruning`: loading mid-flight, mid-tether, boarded, and mid-service snapshots reproduces the derived view without new serialized HUD state; removing a suit/tether removes or clears its panel deterministically.
- `suit_hud_ascii_layout_no_clipping`: all fixed rows and simultaneous warnings fit the target demo resolutions without tofu, mid-token wrapping, or overlap with the existing HUD.

Retain and satisfy the physics tests in `eva-suit.md`, especially `life_support_consumes_simulation_time`, `life_support_depletion_flags`, `tether_one_sided_and_taut`, `tether_blocked_by_terrain`, `airlock_service_restores_resources`, `save_with_suit_tether_life_support_roundtrip`, and `frame_switch_does_not_change_suit_result`. HUD tests must observe those contracts, not replace them.

Demo/integration coverage exits a ship, thrusts until resource-limited, moves a tether through slack/taut/blocked states, captures and services at an airlock, undocks, pauses/warps, and saves/reloads mid-EVA. Verify the panel appears only for the suited player and the non-EVA ship HUD remains unchanged.
