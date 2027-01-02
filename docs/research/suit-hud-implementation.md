# EVA suit HUD implementation plan

**Status:** Implementation plan only; no code changes.  
**Sources:** `docs/research/suit-hud.md` is the HUD contract; `docs/research/eva-suit.md` and `docs/research/eva-impl.md` define the authoritative EVA state and its planned module boundaries.

## 1. Scope and invariants

Implement the HUD as a presentation-only adapter over the single player-controlled suit. It must not write suit pose, velocity, intent, resources, ground state, attachment state, tether state, or flags. It must not add health, death/respawn, CO2 inventory, toxicity, or another mutable resource model.

`SuitHudView` is an ephemeral derived value, not a Bevy resource and not snapshot state. All authoritative quantities come from barycentric f64 physics state. Render interpolation, `ActiveFrame`, wall-clock time, and render-frame count are excluded from view construction. The existing top-left ship/performance HUD remains independent; the suit panel is a separate bottom-left ASCII text view and is empty when there is no suited player actor.

The authoritative EVA implementation in `eva-impl.md` is a prerequisite for the physics types below. This plan does not move simulation rules into the HUD or change solver behaviour.

## 2. Module layout

| Path | Planned responsibility |
|---|---|
| `crates/stellar-physics/src/suit.rs` | Authoritative `SuitState`, `SuitConfig`, `LifeSupportState`/`LifeSupportConfig`, ground state, depletion/critical-life-support flags, and read-only control gates. The HUD consumes these; it does not duplicate them. |
| `crates/stellar-physics/src/tether.rs` | Authoritative tether, anchor descriptor, `TetherBlocked`, and the shared barycentric anchor resolver used by both constraint solving and HUD adaptation. |
| `crates/stellar-physics/src/world.rs` | Suit/tether side tables, attachment and ground-state access, snapshot serialization, and deterministic pruning. No HUD fields are added. |
| `crates/stellar-demo/src/eva.rs` | Demo EVA control adapter: identify the player-controlled suit, resolve its carrier/anchor label and service inputs, and produce an immutable HUD input snapshot. It does not cache HUD values or maintain a second simulation state. |
| `crates/stellar-demo/src/suit_hud.rs` | New pure view model, derivation helpers, and ASCII formatter. This module has no Bevy, rendering, wall-clock, or mutable-world dependency. |
| `crates/stellar-demo/src/main.rs` | Register the module, spawn the separate bottom-left text entity, and update it after the fixed simulation step. Keep the existing ship-HUD path unchanged. |
| `crates/stellar-physics/tests/eva.rs` | Retain the authoritative physics fixtures and physics tests referenced by `eva-suit.md`. |
| Demo `#[cfg(test)]` tests | Pure view/formatter tests beside `suit_hud.rs`, plus headless wiring, snapshot, pruning, and layout tests using the real physics fixtures. |

The HUD-facing API can remain small and explicit:

```text
build_suit_hud_view(input: SuitHudInput<'_>) -> Option<SuitHudView>
format_suit_hud(view: &SuitHudView) -> String
```

`SuitHudInput` contains borrowed or owned immutable snapshots of the suit, life-support state/config, flags, ground/attachment/service state, and optional tether/anchor data. `None` from the builder means that no suited player is active and therefore no panel should be drawn.

## 3. Data flow

1. **Advance authoritative simulation first.** The demo's fixed-step EVA/life-support/attachment updates run before HUD formatting. `update_hud` only reads the resulting world; it never advances physics or consumes resources.
2. **Resolve the controlled suit.** The demo adapter selects the existing suit only while that actor is player-controlled. If the suit is removed, boarding ends control, or no suit exists, it returns `None`; the suit text is cleared rather than retaining the previous panel. The ship HUD is still produced normally.
3. **Read one coherent authoritative snapshot.** Resolve `SuitState`, `LifeSupportState`, `SuitConfig`/`LifeSupportConfig`, flags, grounded state, attachment/service state, and the optional tether. Resolve a body-centre or body-point anchor through the shared physics helper using the shared body attitude and angular velocity. In particular, a body-point anchor uses `v_anchor = v_body + omega_body × (R_body * offset)`; the HUD does not implement a separate render-frame anchor calculation.
4. **Build the pure view.** `build_suit_hud_view` derives:
   - `mode`: `Pinned` when attached, otherwise `Grounded` when authoritative ground state is grounded, otherwise `FreeFlight`.
   - Oxygen, power, and jet `ResourceReadout`s from authoritative absolute values and configured capacities. Compute fractions only for finite positive capacities; non-positive capacities format as `n/a`. Apply `Critical` at zero, `Low` for positive values with fraction at most `0.20`, and `Nominal` above `0.20`. Zero oxygen must agree with the authoritative critical-life-support flag.
   - Thrust and scrubber readouts from the same depletion flags/gates as the solver, including the v0.3 rule that zero oxygen does **not** disable translation thrust.
   - Service readout independently of mode: free `OFF`; pinned compatible idle `READY`; explicit active service `ACTIVE`; pinned without compatible service airlock `UNAVAILABLE`.
   - Tether readout from the optional tether, pinned state, authoritative blocked flag, and the resolved barycentric anchor. Use status priority `None`, `Dormant`, `Blocked`, `Taut`, then `Slack`. Compute `D = |x_suit - x_anchor|` and radial speed in f64, with tolerance `1e-6 * max(1, L)`. Report actual `D/L`, never a clamped distance. At zero range, radial speed is absent and formats as `n/a`; positive radial speed is outward.
5. **Format and display.** `format_suit_hud` emits the specified fixed rows and precision: oxygen three decimals in kg, power one decimal in J, jet delta-v and tether lengths two decimals, percentages one decimal, and signed radial speed two decimals in m/s. Resource bands and unavailable controls remain explicit ASCII tokens on their rows, so simultaneous warnings cannot overwrite one another and colour is never the only signal. Warnings are state-based and have no wall-clock expiry.

The suit panel and ship panel are updated independently. `Time` may continue to expire the existing transient ship message, but it is not an input to `SuitHudInput`, `build_suit_hud_view`, or `format_suit_hud`.

## 4. Layout and persistence boundaries

Use a second text entity anchored at the bottom-left, separate from the existing top-left ship HUD. Disable wrapping for the fixed suit rows and keep all warning tokens on their designated rows. The layout tests cover the demo's 1280x720 window and the documented 1920x1080 target, including simultaneous low/critical resources and a blocked tether.

Do not serialize `SuitHudView`, formatted text, warning timers, or cached tether readouts. Snapshots contain only the authoritative suit, tether, life-support, attachment/service, and related physics state; loading reconstructs the view from those values. Removing a suit or tether prunes the authoritative state and deterministically removes or clears the corresponding panel/readout.

## 5. Required tests

Add the following headless pure view-model/formatter tests, using authoritative states produced by the physics fixtures:

- `suit_hud_resource_rows_match_state`: exact absolute values, capacities, percentages, units, rounding, and nominal/low/critical boundaries at 20% and zero; include non-positive-capacity `n/a` formatting.
- `suit_hud_depletion_readouts_match_solver_gates`: cover zero jet, zero energy, and zero oxygen for every table entry, especially zero oxygen with energy and jet still showing `THRUST: READY` while the scrubber is off.
- `suit_hud_simultaneous_warnings_stay_visible`: multiple low/critical resources plus a blocked tether remain visible together; values never become negative or non-finite.
- `suit_hud_tether_states_and_radial_sign`: cover none, slack, taut at the length boundary, blocked with `D > L`, dormant while pinned, zero range, and positive/negative radial speed.
- `suit_hud_moving_body_point_anchor`: verify range and radial speed use shared attitude and `omega × r`, including a spinning station anchor.
- `suit_hud_capture_is_not_service`: capture alone adds no refill and any resource change matches pinned idle consumption; show ready/unavailable rather than active/refilled, while explicit service shows `ACTIVE` and subsequent authoritative refills.
- `suit_hud_render_time_pause_and_frame_switch_are_presentation_only`: identical physics states produce identical views across render frames, active-frame changes, and pause; no warning expires by wall-clock time.
- `suit_hud_snapshot_roundtrip_and_pruning`: loading mid-flight, mid-tether, boarded, and mid-service snapshots reproduces the derived view without new serialized HUD state; removing a suit/tether removes or clears its panel deterministically.
- `suit_hud_ascii_layout_no_clipping`: all fixed rows and simultaneous warnings fit both target resolutions without tofu, mid-token wrapping, or overlap with the existing HUD.

Retain and satisfy the physics contracts in `eva-suit.md`, especially `life_support_consumes_simulation_time`, `life_support_depletion_flags`, `tether_one_sided_and_taut`, `tether_blocked_by_terrain`, `airlock_service_restores_resources`, `save_with_suit_tether_life_support_roundtrip`, and `frame_switch_does_not_change_suit_result`. HUD tests observe those contracts; they do not replace them.

Demo/integration coverage must exit a ship, thrust until resource-limited, move a tether through slack/taut/blocked states, capture and service at an airlock, undock, pause/warp, and save/reload mid-EVA. Verify that the panel appears only for the suited player and that the non-EVA ship HUD is unchanged.

## 6. Implementation sequence and exit gates

1. Confirm the authoritative EVA state and shared tether-anchor read API from the EVA implementation plan; keep solver changes out of the HUD patch.
2. Add `suit_hud.rs` with the pure input/view types, derivation helpers, formatter, and pure unit tests.
3. Add the demo adapter and separate bottom-left text wiring, including deterministic clearing when control or tether state disappears.
4. Add fixture-backed snapshot, pruning, moving-anchor, and headless layout/integration coverage.
5. Run the demo tests and the retained `stellar-physics` EVA suite.

**Exit gate:** all listed HUD tests and physics tests pass; ship-only HUD behaviour is unchanged; no HUD state is serialized; and HUD updates cause no authoritative simulation or resource changes.
