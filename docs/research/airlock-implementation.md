# Airlock implementation plan

**Status:** Implementation plan only; no engine changes.  
**Authority:** `docs/research/airlocks.md`, with `docs/research/eva-suit.md`,
`docs/research/boarding.md`, ADR-0006, ADR-0007, and ADR-0011.

## 1. Design and current-tree constraints

An airlock is an opt-in chamber associated with an existing physics
`DockPort`. The port remains the capture, residual-pose, pinning, and undock
authority. The chamber adds pressure, hatch, occupancy, and service state; it
does not add a second docking solver or a second suit pose carrier.

The current tree contains useful pure demo helpers in
`crates/stellar-demo/src/{eva,boarding,life_support}.rs`, but they are not a
complete physics-world EVA implementation. Consolidate the EVA suit and
life-support side tables in `stellar-physics` as the prerequisite EVA work;
the airlock implementation must use those tables rather than create another
resource inventory or capture tracker. In particular, use the existing
`DockPort`/`AttachmentState` path and the existing `LifeSupportConfig` and
`LifeSupportState` contract, with no second consumable model.

The following invariants are preserved throughout:

- Unchambered ports retain their current capture and explicit-service
  behaviour. Chamber registration is the only opt-in.
- Capture, pinning, pressure changes, servicing, and hatch commands never
  write suit position or velocity. Only the existing attachment projection
  carries a pinned suit.
- The v0.3 EVA exit remains the specified spawn. It does not require capture,
  dwell, or an outbound pressure cycle.
- All chamber and resource updates use fixed simulated time and f64. No
  wall-clock time, render frames, or `ActiveFrame` state participates in the
  simulation.
- Interior rooms, hatch collision geometry, atmospheric drag, NPC suits, and
  physiological modelling remain deferred.

## 2. Module layout

| Path | Responsibility |
|---|---|
| `crates/stellar-physics/src/airlock.rs` | Public airlock types, validation, fixed-step state machine, gas transfer, hatch/service commands, capture/undock adapters, and cleanup. |
| `crates/stellar-physics/src/life_support.rs` | Physics-owned life-support types and pinned idle/service stepping, moved or shared from the existing demo implementation; no duplicate resource model. |
| `crates/stellar-physics/src/world.rs` | Add a serde-defaulted `BTreeMap<(BodyId, PortId), Airlock>` side table and fixed-step orchestration; prune chamber references on remove/merge. Use the EVA suit side table for occupant resources. |
| `crates/stellar-physics/src/attachment.rs` | Expose the small reset/query hooks needed by chambered capture wrappers; leave generic ship docking gates and projection unchanged. |
| `crates/stellar-physics/src/lib.rs` | Re-export the airlock API without changing existing physics APIs. |
| `crates/stellar-demo/src/airlock.rs` | Content registration, explicit interaction intents, HUD state, and the adapter from demo input to physics commands. Do not own simulation pressure or resources here. |
| `crates/stellar-demo/src/{eva,boarding,life_support}.rs` | Thin adapters/re-exports over the physics implementations; remove duplicate authority as the EVA prerequisite lands. |
| `crates/stellar-physics/tests/airlock.rs` | Headless mass-flow, interlock, capture, service, snapshot, and determinism acceptance tests. |
| `crates/stellar-engine/tests/` and demo integration tests | Presentation-frame invariance, save/reload, and full demo cycle coverage. |

### Data model

Use a stable key `(carrier, PortId)` and a record containing authored
`AirlockConfig` plus snapshot `AirlockState`:

```text
AirlockConfig {
    volume_m3, temperature_k, gas_constant_j_kg_k,
    cabin_pressure_pa, exterior_pressure_pa,
    pressurization_target_pa, depressurization_target_pa,
    pressurization_rate_kg_s, equalization_rate_kg_s, vent_rate_kg_s,
    pressure_tolerance_pa, equalization_dwell_s,
}

AirlockState {
    phase: AirlockPhase,
    pressure_pa: f64,
    gas_kg: f64,
    inner_hatch_open: bool,
    outer_hatch_open: bool,
    occupant: Option<BodyId>,
    service_active: bool,
    equalization_elapsed_s: f64,
}
```

`AirlockPhase` is exactly `ExteriorReady`, `Pressurizing`,
`EqualizingCabin`, `CabinReady`, `Depressurizing`, `EqualizingExterior`, or
`Fault`. Valve state is derived from the phase (inner valve in
`EqualizingCabin`, outer valve in `EqualizingExterior`), not maintained as an
independent mutable flag. `service_active` is the serialized explicit request;
effective service is derived again at each fixed step.

The world side table is `#[serde(default)]`, so old snapshots have no chambers
and retain direct-port behaviour. The record contains its authored config
for self-contained headless replay; the demo content-spec version check remains
responsible for rejecting content drift. Revalidate config and state on load.
Do not synthesize a ready chamber or refill on load.

Validation requires finite values, positive volume/temperature/gas constant,
non-negative rates/pressures/tolerance/dwell, and ordered intermediate targets
between the exterior and cabin boundaries. Invalid new content is rejected at
registration. An existing chamber whose config or state becomes invalid enters
`Fault`: both hatches close, service is cancelled, and capture/cycle/undock
commands are rejected. Fault never performs a gas transfer or pose correction.

## 3. Mass-flow model

Keep gas mass as the authoritative inventory and update pressure through one
helper, so the two serialized fields cannot be edited independently:

```text
m(p) = p * V / (R_gas * T)
p(m) = m * R_gas * T / V
```

For one fixed step `dt`, compute `m_target = m(p_target)` and
`delta_max = rate_kg_s * dt`. Apply exactly one bounded transfer:

```text
requested = m_target - m_current
delta = clamp(requested, -delta_max, +delta_max)
m_next = m_current + delta
p_next = p(m_next)
```

The phase restricts the sign:

- `Pressurizing`: addition only, toward `pressurization_target_pa`, using
  `pressurization_rate_kg_s`.
- `Depressurizing`: removal only, toward `depressurization_target_pa`, using
  `vent_rate_kg_s`.
- `EqualizingCabin` and `EqualizingExterior`: either direction, toward the
  corresponding fixed-pressure boundary, using `equalization_rate_kg_s`.

When the requested change is within the rate limit, assign the target mass
exactly rather than adding a rounded residual. This prevents overshoot and
makes zero-rate and already-at-target cases deterministic. A zero rate makes
no progress and never falls back to another clock. Cabin and exterior are
boundary reservoirs; chamber gas mass changes by exactly the transferred
mass, with no claim of global gas conservation. Pressure and gas do not create
drag or any other suit force.

Use a fixed operation order and `BTreeMap` iteration for all chambers. For
exact zero tolerance, compare target mass as well as pressure so conversion
round-off cannot make an exact boundary unreachable.

## 4. Phase, hatch, and occupancy interlocks

| Phase | Gas operation | Hatch/valve rule | Exit condition |
|---|---|---|---|
| `ExteriorReady` | None | Outer hatch may open; inner hatch stays closed. | Explicit capture/reset commands only. |
| `Pressurizing` | Add toward pressurization target | Both hatches closed. | Target reached -> `EqualizingCabin`. |
| `EqualizingCabin` | Bidirectional toward cabin | Both hatches closed; inner valve active. | Cabin tolerance plus settle dwell -> `CabinReady`. |
| `CabinReady` | None | Inner hatch may open; outer hatch stays closed. | Explicit service/outbound commands. |
| `Depressurizing` | Remove toward depressurization target | Both hatches closed. | Target reached -> `EqualizingExterior`. |
| `EqualizingExterior` | Bidirectional toward exterior | Both hatches closed; outer valve active. | Exterior tolerance plus settle dwell -> `ExteriorReady`. |
| `Fault` | None | Both hatches closed. | Explicit valid reset/re-registration only. |

At all times `!(inner_hatch_open && outer_hatch_open)`. Opening the inner
hatch requires `CabinReady`; opening the outer hatch requires `ExteriorReady`
and exterior pressure within tolerance. Opening either hatch cancels service.
Cycle requests require both hatches closed; the inbound sequence explicitly
closes the outer hatch after capture, and the outbound sequence explicitly
closes the inner hatch before venting. Hatch commands never open a hatch
automatically as a side effect of a pressure transition.

A pressure match accumulates `equalization_elapsed_s` only in the appropriate
equalization phase, with the correct derived valve state, both hatches closed,
and pressure within the configured boundary tolerance. Any mismatch or
incorrect hatch/valve state resets the counter. Use this deterministic order
per fixed step:

1. Reconcile config, occupancy, and interlocks; sample service eligibility and
   whether an equalization boundary is already matched.
2. Accumulate dwell for an already-matched equalization step, or reset it.
3. Apply at most one bounded mass transfer.
4. At step end, perform intermediate-target and ready-phase transitions.
   A newly matched boundary starts dwell on the following step; zero dwell may
   complete at step end.

An occupant is accepted only when its existing attachment identifies the same
`(carrier, port)`. A missing/mismatched attachment, invalid occupancy, or
invalid phase/hatch combination faults the chamber. On valid capture, store
`occupant = Some(suit)` and clear service. On valid chambered undock, delegate
to the existing undock rule and clear occupant/service. Removal, merge, port
replacement, or attachment release prunes or faults the affected chamber
deterministically; no stale occupant or service intent survives.

### Fixed-step service rule

For a chambered port, effective service requires all of the following at the
start of the fixed step:

- the occupant is the suit pinned at this exact port;
- phase is `CabinReady` and pressure remains within cabin tolerance;
- both hatches are closed;
- explicit `service_active` intent is true;
- config and occupancy are valid.

Capture alone and requests before `CabinReady` do not refill. Stopping intent,
opening a hatch, leaving the ready phase, losing pressure, or losing the
attachment clears service. Effective service is sampled before phase
transitions, so entering `CabinReady` does not also refill in that same step.

For an occupant pinned at any compatible port, advance pinned life support
once per fixed simulation step, not once per suit micro-step. Consume idle
oxygen and electrical power first, including scrubber draw only when its
resource gates permit it. If effective service is true, then apply the
existing oxygen, energy, and jet-delta-v service rates and clamp to capacity.
Otherwise apply only idle consumption. Paused or unsafe time is never
replayed as catch-up refill. Service changes no chamber gas or suit pose.
Unchambered ports continue through their existing explicit-service path.

### Capture and undock adapters

For a chambered capture, first require `ExteriorReady`, outer hatch open, and
exterior pressure within tolerance. On failure, reset the same
`(suit, carrier, port)` capture dwell record and reject. Otherwise delegate to
the existing `evaluate_capture` with the EVA human criteria; preserve its
gates, bounded residual, unchanged capture position/velocity, and pinning.
Only after acceptance set the chamber occupant.

For chambered undock, require `ExteriorReady`, outer hatch open, and exterior
pressure within tolerance before delegating to the existing `undock`. The
resulting separation velocity and free integration remain the existing rule;
there is no additional position or velocity snap. Direct EVA exit and
unchambered capture/undock do not pass through these pressure gates.

## 5. Fixed-step and snapshot integration

Run capture at the existing EVA fixed capture steps (suit micro-step boundaries
where applicable). After the macro contact/attachment step, run chamber and
pinned life-support advancement exactly once for that macro fixed step. Never
run pressure transfer from the free-suit micro-solver.

The demo's existing pause check prevents all fixed-step calls. Warp changes
only how many fixed steps run; it never multiplies `dt` or a rate by the warp
factor. Render interpolation and active-frame switches are read-only with
respect to chamber and resource state.

Snapshots are taken at fixed-step boundaries. Serialize phase, pressure/gas,
both hatches, occupant, explicit service intent, and equalization dwell through
the world side table, together with the existing attachment and life-support
state. Iterate chambers in key order and compare f64 values by bits in replay
tests. Old snapshots without the side table load as unchambered direct ports;
they do not acquire service intent or an instant refill on load.

## 6. Tests

Add headless `stellar-physics` coverage with independent reference calculations
(not calls to the production transfer helper):

| Test | Required assertion |
|---|---|
| `airlock_pressurization_matches_mass_reference` | Fixed-step mass/pressure matches the independent ideal-gas reference; no target overshoot; both hatches stay closed; pause and render-frame count do not change the result. |
| `airlock_equalization_gates_inner_hatch` | Inner hatch remains closed until cabin tolerance and dwell are met; mismatch resets dwell; inner and outer hatches are never simultaneously open. |
| `airlock_capture_requires_exterior_ready` | Closed outer hatch or pressure mismatch rejects chambered capture and resets capture dwell. Valid capture retains existing gates, bounded residual, unchanged position/velocity, and correct pinning. |
| `airlock_depressurization_interlock` | Outer hatch cannot open before exterior tolerance and dwell; venting does not overshoot; subsequent undock has no position/velocity snap. |
| `airlock_service_requires_explicit_intent` | Capture alone and service before `CabinReady` do not refill. Explicit ready-state service refills; stopping service or losing pressure cancels it without catch-up. |
| `airlock_service_net_idle_and_no_pose_snap` | Oxygen, energy, and jet delta-v match an independent consumption/refill reference, including zero-resource floors and capacity clamps. Moving/rotating carrier pose changes only through attachment projection. |
| `airlock_cycle_snapshot_replay` | Snapshots during pressurization, equalization, and servicing replay 100 macro steps bitwise. Pre-chamber snapshots retain direct-port behaviour and load without instant refill. |
| `airlock_fixed_step_pause_warp_frame_invariant` | Pause freezes pressure and service; warp uses simulated time; arbitrary active-frame switches leave chamber and suit results bitwise identical. |
| `airlock_invalid_config_fails_closed` | Non-finite/negative values and invalid target ordering are rejected; hatches stay closed and service remains disabled. |

Also cover zero rates, exact-target transitions, wrong-phase hatch commands,
simultaneous-open rejection, occupant/attachment mismatch, removal/merge
cleanup, and unchambered-port regressions.

Demo/integration coverage runs capture -> close outer hatch -> pressurization
-> cabin equalization -> explicit service -> depressurization -> exterior
equalization -> open outer hatch -> undock. Save/reload during every active
phase and verify that no transition teleports the suit. Separately verify the
unchanged direct EVA exit spawn and unchambered direct-port capture/service.

## 7. Delivery sequence

1. Land the physics EVA suit/life-support side-table prerequisite and the
   defaulted airlock world table; add config/state validation and cleanup.
2. Implement pure gas transfer and the phase/hatch state machine with unit
   tests before connecting demo input.
3. Add chambered capture/undock wrappers, fixed-step orchestration, service
   gating, and snapshot/replay tests.
4. Add demo content/input/HUD adapters and run the complete integration cycle,
   save/reload matrix, pause/warp checks, and presentation-frame invariance.

**Exit gate:** all existing docking/EVA tests remain green, the required
airlock tests pass headlessly, old snapshots retain direct-port behaviour, and
the full demo cycle has no pose snap or render-dependent simulation result.
