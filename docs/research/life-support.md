# Suit life support: consumption, depletion, and servicing

**Status:** Specification only; no engine changes.  
**Sources:** `docs/research/eva-suit.md` (authoritative EVA resource contract),
`docs/adr/0011-eva-nested-frames.md`, `docs/research/eva-impl.md`, and
`docs/research/eva.md`.

## 1. Scope and contract

The v0.3 model is a minimal, deterministic consumable system for a suited
`Kind::Agent` actor. It is not a physiological simulation: there is no CO2
inventory, toxicity model, health simulation, death, or respawn. CO2 scrubbing
is represented only by its electrical power draw. Interior atmospheric
simulation, NPC suits, and full life-support physiology remain deferred.

Life support changes resources and explicit control flags only. It must not
silently alter gravity, suit mass, contacts, tether constraints, walking, or
the barycentric f64 physics solver. HUD warnings and any future health/death
policy are gameplay layers, not physics-kernel behaviour.

## 2. State and configuration

Each `SuitState` has a defaulted, snapshot-serialised resource state:

```text
LifeSupportState {
    oxygen_kg: f64,
    energy_j: f64,
    jet_delta_v_mps: f64,
}
```

`jet_delta_v_mps` is a propellant budget, not a change to suit mass. A
`LifeSupportConfig` supplies the three capacities, base and exertion oxygen
consumption rates, idle/scrubber/thruster electrical power draws, and the
oxygen, electrical-energy, and jet-delta-v service rates. Rates and capacities
use the units implied by their names and are non-negative. Resource values are
clamped to their configured capacities as well as to zero.

The critical-life-support flag and service intent/active state are control
state, not additional inventories. They must be deterministic simulation
state so that replay does not depend on a render frame or a locally held key.

## 3. Consumption

### Free-suit micro-steps

For each free-suit micro-step of duration `dt` (at most `1/60 s`), let `q` be
the applied throttle after resource limiting and let `exertion` be the
deterministic, clamped value derived from translation/walking intent. Render
interpolation, camera motion, and wall-clock input do not contribute.

```text
oxygen_rate = base_o2_rate + exertion_o2_rate * exertion
power_rate  = idle_power_w + scrubber_power_w + thrust_power_w * q
```

The scrubber draw is included only when its required oxygen and electrical
resources are available. The thruster draw is included only when its required
electrical and jet-delta-v resources are available and thrust is actually
being applied. A disabled subsystem contributes no draw.

For each micro-step, subtract `oxygen_rate * dt` and `power_rate * dt`, and
subtract the **actual** thrust delta-v used by that micro-step. If resources
limit thrust, use the resource-limited impulse, not the requested impulse.
Clamp every resource at zero; never accumulate negative debt or create energy,
oxygen, or propellant by applying a negative consumption rate.

### Simulated-time and pinned-suit rules

- All consumption uses fixed simulated time, never render-frame count or
  wall-clock time.
- Pausing freezes every resource and every depletion transition.
- Time warp drains resources according to the simulated time actually
  advanced; it does not multiply consumption by render frames or real seconds.
- A pinned suit advances life support once per fixed simulation step with the
  configured idle consumption and any active service refill. It does not run
  the free-flight micro-step loop or duplicate consumption through suit
  integration.
- Capture, pinning, and undocking change the update path, not the rule that
  resources are consumed only for simulated time.

## 4. Depletion behaviour

Depletion is explicit and deterministic:

| Exhausted resource | Required effect |
|---|---|
| `oxygen_kg == 0` | Set the critical-life-support flag and disable the scrubber. |
| `energy_j == 0` | Disable the scrubber and disable translation thrust. |
| `jet_delta_v_mps == 0` | Disable translation thrust and omit the thruster draw. |

No oxygen or electrical energy may be fabricated to keep a disabled subsystem
running. Conversely, depletion must not add an unrequested force or change the
suit's trajectory through gravity, contact, tether, or walking code. In v0.3,
zero oxygen does **not** implement death/respawn or silently change those
physics systems. The flags and control gates remain observable so the demo/HUD
can present warnings without owning physics behaviour.

## 5. Airlock servicing

Capture alone is not an instant refill. Servicing requires all of the following:

1. the suit is pinned at a compatible ship or station airlock;
2. an explicit service interaction is active; and
3. the service update occurs on a fixed simulation step.

While servicing, restore oxygen, electrical energy, and jet delta-v at their
configured rates, net of the applicable idle consumption, and clamp each
result to its capacity. Service intent and active state are snapshot/replay
state; a player releasing input or changing render frames must not create a
hidden service transition.

Servicing does not write suit position or velocity. Capture and pinning likewise
preserve the existing capture/attachment pose and motion contract. Capture
without explicit servicing leaves the inventories unchanged apart from normal
idle consumption. Undocking resumes the normal free-suit update path without a
position or velocity snap.

## 6. Persistence and determinism

Resource inventories, depletion flags/control gates, and service intent/active
state must round-trip through snapshots. `LifeSupportState` is defaulted so old
pre-EVA snapshots remain valid; snapshots without suit entries continue to load.
Mid-flight, mid-tether, mid-walk, boarded, and mid-service saves must replay
bitwise. Body removal or merge pruning must also remove the corresponding suit
and life-support state deterministically.

Active-frame changes, render interpolation, HUD updates, and presentation-only
frame conversion must not write resources or service state. Physics and resource
trajectories are therefore invariant under presentation frame switches.

## 7. Required tests

Add the following headless `stellar-physics` coverage with the implementation:

- `life_support_consumes_simulation_time`: constant-intent consumption matches
  the configured rates for the fixed simulated duration; pause consumes
  nothing; render-frame count does not affect results; warp uses simulated
  time; and no resource becomes negative.
- `life_support_consumption_uses_actual_thrust`: exertion changes oxygen use as
  configured, power includes the applicable idle/scrubber/thruster draws, and
  resource-limited thrust subtracts only the actual delta-v used.
- `life_support_depletion_flags`: oxygen, energy, and jet-delta-v depletion set
  the specified critical/control flags and disable exactly the specified
  subsystems without hidden gravity, mass, contact, tether, or walking changes.
- `life_support_pinned_idle_once`: a pinned suit consumes idle resources once
  per fixed step, with no free-flight micro-step duplication.
- `airlock_service_restores_resources`: explicit service at a compatible
  airlock restores resources to capacity without a pose/velocity snap; capture
  alone does not refill, and incompatible or non-pinned states do not service.
- `save_with_suit_tether_life_support_roundtrip`: mid-flight, mid-tether,
  mid-walk, boarded, and mid-service snapshots replay 100 macro steps bitwise;
  pre-EVA snapshots still load.
- `frame_switch_does_not_change_suit_result`: arbitrary active-frame changes
  leave both physics and resource trajectories bitwise identical.
- `remove_prunes_eva_state`: body removal/merge cleans suit, tether, contact,
  attitude, attachment, and life-support state deterministically.

Demo/integration coverage verifies ship exit, analog flight, tether safety,
airlock capture/service/undock, landing/walking/jump, depletion warnings, and
save/replay continuity across free flight and servicing.
