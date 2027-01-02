# Suit life-support UI: resource bars and warnings

**Status:** Specification only; no engine changes.  
**Sources:** `docs/research/life-support.md` is the authoritative resource and
depletion contract; `docs/research/suit-hud.md` defines the presentation-only
suit-HUD boundary; `docs/research/life-support-implementation.md` defines the
planned state flow.

## 1. Scope and authority

The life-support panel is a read-only view of the single player-controlled
suited `Kind::Agent` in the v0.3 scope. It presents oxygen, electrical energy,
and jet delta-v, together with the depletion and servicing warnings needed to
interpret them. It does not introduce a CO2 inventory, toxicity model, health,
death/respawn, or another mutable resource model.

The UI must not write suit pose, velocity, intent, resources, depletion flags,
control gates, attachment state, or service state. `LifeSupportState`,
`LifeSupportConfig`, `LifeSupportFlags`, and the service state remain the
authority. Render interpolation, `ActiveFrame`, wall-clock time, render-frame
count, and HUD update frequency are not inputs to authoritative values.

This document supplements the existing suit-HUD contract: the bars are an
ASCII presentation of the same readouts, not a second simulation or a
serialized HUD state.

## 2. Data flow and view model

Use a pure, ephemeral view builder and formatter:

```text
build_life_support_hud_view(input: LifeSupportHudInput<'_>) -> Option<LifeSupportHudView>
format_life_support_hud(view: &LifeSupportHudView) -> String
```

`LifeSupportHudInput` contains immutable access to the controlled suit's
`LifeSupportState`, `LifeSupportConfig`, depletion flags/control gates, and
airlock service state. A missing or non-player-controlled suit returns `None`
and clears the panel; it must not leave stale bars or warnings. The existing
ship/performance HUD remains independent.

The view contains three resource readouts and the control readouts:

```text
ResourceBarReadout {
    value, capacity, fraction: Option<f64>,
    band: Nominal | Low | Critical, // plus a presentation-only invalid state
}

LifeSupportHudView {
    oxygen: ResourceBarReadout,
    power: ResourceBarReadout,
    jet: ResourceBarReadout,
    thrust: ThrustReadout,
    scrubber: ScrubberReadout,
    service: ServiceReadout,
    critical_life_support: bool,
}
```

The builder runs after the fixed simulation update and reads one coherent
authoritative snapshot. The view and formatted text are never snapshot state.

## 3. Resource bars

Show one row each for oxygen, power, and jet delta-v. Each row contains the
resource label, a 20-cell ASCII bar, the absolute value and capacity, the
percentage, and a textual severity token. Do not rely on colour.

| Row | Source field | Capacity field | Unit | Numeric precision |
|---|---|---|---|---|
| `O2` | `oxygen_kg` | `oxygen_capacity_kg` | `kg` | 3 decimals |
| `POWER` | `energy_j` | `energy_capacity_j` | `J` | 1 decimal |
| `JET` | `jet_delta_v_mps` | `jet_delta_v_capacity_mps` | `m/s` | 2 decimals |

Percentages use one decimal. For a finite, positive capacity, calculate the
fraction from the unrounded authoritative values. The bar uses `#` for filled
cells and `.` for empty cells. With `fraction` clamped to `0..=1` for display,
the filled count is `floor(fraction * 20)`, clamped to `0..=20`; thus empty is
`[....................]` and full is `[####################]`. The numeric
value remains authoritative—the bar is not a substitute for it.

Severity is determined before formatting, using the unrounded fraction:

- `Nominal`: fraction greater than `0.20`; no warning suffix is required.
- `Low`: value is positive and fraction is at most `0.20`; append `[LOW]`.
- `Critical`: value is zero; append `[CRITICAL]`.
- A non-positive or otherwise unavailable capacity displays `n/a` for the
  percentage rather than NaN or infinity. Malformed negative or non-finite
  input displays `n/a` and `[INVALID]`; it must not be written back or treated
  as a new physics depletion event.

For example, at 85 percent oxygen the row is conceptually:

```text
O2     [#################...]   0.850/1.000 kg   85.0%
```

The exact spacing may be adjusted for the chosen monospace layout, but the
20-cell bar, units, values, percentage, and warning tokens must remain
unambiguous.

## 4. Warnings and control readouts

Warnings are state-based and remain visible for as long as their underlying
condition persists. They are not timed HUD messages and do not expire during
pause, warp, or a render-frame change. When several conditions are active,
all remain visible on their fixed resource/control rows; none replaces another.
Use stable O2, power, jet, thrust, scrubber, then service ordering if a separate
warning list is rendered.

The control tokens must match the solver gates:

| Condition | `THRUST` | `SCRUBBER` |
|---|---|---|
| Energy and jet delta-v positive | `READY` | `ON` only when oxygen is also positive |
| Jet delta-v zero, energy positive | `NO JET` | `ON` only when oxygen and energy are positive |
| Energy zero, jet delta-v positive | `NO POWER` | `OFF: NO POWER` |
| Both energy and jet delta-v zero | `NO POWER + JET` | `OFF: NO POWER` if oxygen is positive, otherwise `OFF: NO O2/POWER` |
| Oxygen zero, energy and jet positive | `READY` | `OFF: NO O2` |

Zero oxygen also sets the authoritative critical-life-support flag and must
produce a visible `CRITICAL LIFE SUPPORT` warning. In particular, zero oxygen
does **not** disable translation thrust by itself and does not imply death or
respawn. Low/critical resource warnings are HUD policy only; they do not alter
consumption, thrust, scrubbing, gravity, mass, contacts, tethers, or walking.

Service is independent of the resource bars:

- `OFF` while free;
- `READY` while pinned at a compatible airlock but explicit service is inactive;
- `ACTIVE` while explicit servicing is active;
- `UNAVAILABLE` while pinned without a compatible service airlock.

Capture or pinning alone never displays a refill or directly changes a bar.
During active service, bars show the actual simulated values approaching
capacity, net of idle consumption and clamped by physics. Pausing freezes those
values; warp changes them only through simulated time.

## 5. Layout and lifecycle

Place the panel at the bottom left, separate from the existing top-left
ship/performance HUD. Use fixed ASCII rows with wrapping disabled. All three
bars and simultaneous warnings must fit at 1280x720 and 1920x1080 without tofu,
mid-token wrapping, or overlap with the ship HUD. Hiding the HUD hides the
panel; removing or boarding the suited player clears it deterministically.

No warning timers, cached formatted strings, or cached bar values are added to
snapshots. Loading authoritative suit state reconstructs the view. Presentation
frame switches must not change the view when the authoritative state is
unchanged.

## 6. Required tests

Add headless pure view-model/formatter tests using authoritative physics
fixtures, plus demo wiring/layout coverage:

- `life_support_ui_resource_bars_match_state`: exact values, capacities, units,
  percentages, 20-cell fill counts, rounding, full/empty bars, and
  Nominal/Low/Critical boundaries immediately above, at, and below 20 percent
  and at zero. Verify bands use unrounded fractions and invalid capacities
  never produce non-finite percentages.
- `life_support_ui_warning_bands_match_depletion`: cover every oxygen/energy/
  jet depletion combination and assert the exact thrust and scrubber tokens.
  Include zero oxygen with positive energy and jet: thrust remains `READY`,
  scrubbing is `OFF: NO O2`, and critical life support is visible.
- `life_support_ui_simultaneous_warnings_remain_visible`: combine low and
  critical resources with unavailable controls and service; assert every
  warning remains in the formatted output, ordering is stable, and no colour
  or timed message is required.
- `life_support_ui_service_state_matches_simulation`: cover `OFF`, `READY`,
  `ACTIVE`, and `UNAVAILABLE`; capture alone does not refill, while explicit
  service displays the actual net refill and capacity clamping without a
  pose/velocity snap.
- `life_support_ui_presentation_is_deterministic`: identical authoritative
  states produce identical views across render frames, wall-clock time,
  HUD updates, and `ActiveFrame` changes. Pause does not expire warnings;
  warp changes bars only when simulated resources change.
- `life_support_ui_invalid_numbers_are_safe`: negative, non-finite, and
  zero-capacity inputs produce `n/a`/`[INVALID]` where applicable, never
  NaN, infinity, negative debt, or a mutation of the input state.
- `life_support_ui_snapshot_roundtrip_and_pruning`: snapshots contain no HUD
  view, warning timer, or cached bars; loading reconstructs the same view, and
  suit removal/boarding clears the panel without changing the ship HUD.
- `life_support_ui_ascii_layout_no_clipping`: at both target resolutions,
  all fixed rows and the maximum simultaneous warning set fit without tofu,
  wrapping, or overlap with the existing HUD.
- `life_support_ui_depletion_integration`: drive authoritative depletion and
  verify the displayed bars, flags, and control warnings agree, while gravity,
  mass, contact, tether, and walking trajectories remain unchanged.

Retain the physics contracts and tests in `life-support.md`, especially
`life_support_consumes_simulation_time`, `life_support_depletion_flags`,
`airlock_service_restores_resources`,
`save_with_suit_tether_life_support_roundtrip`, and
`frame_switch_does_not_change_suit_result`. HUD tests observe those contracts;
they do not replace them.

**Exit gate:** all listed UI tests and the retained physics tests pass, the
panel appears only for the suited player, simultaneous warnings remain legible,
and no HUD update changes authoritative simulation or resource state.
