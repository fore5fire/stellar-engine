# Life support implementation plan

**Status:** Implementation plan only; no engine changes in this document.

## 1. Current seam and scope

`docs/research/life-support.md` is the behavioural contract. The current tree
already has a pure, demo-owned model in
`crates/stellar-demo/src/life_support.rs` (state, config, flags, free/pinned
steps, and unit tests), but it is not called by the demo fixed-step physics
loop. The physics crate does not yet have the ADR-0011 `Kind::Agent`/suit
solver. The demo's pose-only `eva::SuitState` must not become the authoritative
simulation state.

Implement the canonical model in `stellar-physics`, then adapt demo input and
HUD to it. Keep v0.3 limited to a suited `Kind::Agent`: no CO2 inventory,
toxicity, physiology, death/respawn, interior atmosphere, or NPC suits.
Life support must not alter gravity, suit mass, contacts, tethers, walking, or
the barycentric f64 solver.

## 2. Module layout

| Path | Responsibility |
|---|---|
| `crates/stellar-physics/src/life_support.rs` | Canonical `LifeSupportConfig`, `LifeSupportState`, flags/control gates, service state, sanitisation, resource-budget planning, and pure consumption/refill functions. |
| `crates/stellar-physics/src/suit.rs` | Physics-owned `SuitConfig`/`SuitState`, analog intent, deterministic exertion, micro-steps, resource-limited thrust, and calls into life support. Embed `LifeSupportConfig` in `SuitConfig`. |
| `crates/stellar-physics/src/world.rs` | Defaulted `BTreeMap<BodyId, SuitState>` and tether side tables; macro/micro orchestration; exactly one pinned update per fixed step; deterministic remove/merge pruning. |
| `crates/stellar-physics/src/body.rs` | Add `Kind::Agent`; leave the `Body` fields and serde shape unchanged. |
| `crates/stellar-physics/src/attachment.rs` | Resolve the pinned suit's carrier/port and explicit airlock compatibility. Capture remains separate from servicing and never refills or writes pose. |
| `crates/stellar-physics/src/lib.rs` | Export the physics life-support and suit APIs. |
| `crates/stellar-demo/src/life_support.rs` | Replace the duplicate implementation with a thin compatibility re-export/adapter; demo code must not maintain a second accounting model. |
| `crates/stellar-demo/src/eva.rs`, `main.rs` | Freeze suit/service intent for each fixed step, invoke suit advancement from `step_physics`, and expose read-only HUD warnings. |
| `crates/stellar-physics/tests/life_support.rs`, `eva.rs` | Headless accounting, depletion, servicing, cleanup, and replay coverage. |
| `crates/stellar-engine/tests/eva_frames.rs` | Real `ActiveFrame` presentation-invariance acceptance coverage. |

Use an explicit airlock marker in physics port/content metadata, resolved via
`Attachment { carrier, port }`. Do not infer compatibility from a render
transform or assume a `Kind::Station` (current stations use `Kind::Other`).

## 3. State and persistence

Keep the inventory shape exactly:

```text
LifeSupportState {
    oxygen_kg: f64,
    energy_j: f64,
    jet_delta_v_mps: f64,
}
```

`jet_delta_v_mps` is a propellant budget, never a mass change. The physics
`SuitState` also stores:

- `life_support: LifeSupportState`, with `#[serde(default)]`;
- `life_support_flags: LifeSupportFlags`, with `#[serde(default)]`;
- service control containing explicit `requested` and `active` booleans, with
  `#[serde(default)]`.

Flags and control gates are deterministic state refreshed after every resource
mutation and included in snapshots, rather than being recreated from a held
key or render frame. On each fixed step, derive `active` from `requested`, the
current pinned attachment, and airlock compatibility; persist both intent and
active state. Validate restored control state before using it.

All capacities and rates are finite and non-negative after sanitisation. Clamp
inventories to `[0, capacity]`; never accumulate negative debt. `PhysicsWorld`
side tables use `BTreeMap` for deterministic iteration. Old snapshots with no
suit entries, and suit entries predating life support, must load through the
serde defaults. Snapshots are taken only at fixed-step boundaries.

## 4. Consumption model

### Fixed-time driver

Pause returns before accumulator advancement and before any suit/life-support
update. Warp creates more fixed macro steps; it never scales a render-frame
consumption update. Split each macro `dt` into deterministic micro-steps of at
most `1/60 s`, shortening only the final step. Rendering, interpolation, camera
motion, and `ActiveFrame` changes never call the resource update.

### Free-suit micro-step

For requested throttle magnitude `q_req`, clamp both `q_req` and exertion to
`0..=1`. Exertion comes only from deterministic translation/walking intent.
The suit solver and life-support ledger must share one budget result containing
the applied throttle `q` and actual delta-v:

1. Determine start-of-step gates. Include idle draw always; include scrubber
   draw only while oxygen and electrical energy are available and scrubbing is
   enabled. Include thruster draw only for a nonzero applied impulse with both
   energy and jet delta-v available.
2. Reserve the included idle/scrubber electrical load, then uniformly scale the
   requested thrust vector by the limiting factor from remaining jet delta-v
   and remaining electrical energy. Guard zero-rate/zero-dt denominators. A
   partial final step is clamped to available resources; it never creates
   energy, oxygen, propellant, or debt.
3. Apply that scaled impulse once in the suit solver. Set `q` to the resulting
   throttle magnitude and `delta_v_used` to the actual applied impulse, not the
   requested impulse.
4. Accounting uses:

```text
oxygen_rate = base_o2_rate + exertion_o2_rate * exertion
power_rate  = idle_power_w + scrubber_power_w_if_available
              + thrust_power_w * q_if_thrust_applied
oxygen_kg       -= oxygen_rate * dt
energy_j        -= power_rate * dt
jet_delta_v_mps -= delta_v_used
```

Clamp all three after the update and refresh flags. Depletion gates therefore
take effect on the next micro-step; the current step cannot go below zero.
Do not independently recompute or “correct” the solver's impulse inside the
accounting function.

### Pinned suit and servicing

A pinned suit calls one pinned update per fixed simulation step, with no
free-flight micro-step duplication, exertion, or thruster draw. Its idle load
is base oxygen plus idle power and any scrubber power available from the
pre-step gates.

Service is active only when all three conditions hold on that fixed step:
pinned at a compatible airlock, explicit service requested, and the update is
running. With service active, apply the configured refill rates net of that
idle consumption, then clamp to capacity:

```text
oxygen = clamp(oxygen - base_o2_rate*dt + oxygen_service_rate*dt)
energy = clamp(energy - applicable_idle_power*dt + energy_service_rate*dt)
jet    = clamp(jet + jet_delta_v_service_rate*dt)
```

Without service, the refill terms are zero. Capture alone therefore only
consumes idle resources. Incompatible or non-pinned states cannot service.
Servicing, capture, pinning, and undocking never write suit position or
velocity.

## 5. Depletion behaviour

| Exhausted inventory | Required control result |
|---|---|
| `oxygen_kg == 0` | Set `critical_life_support`; disable scrubber. |
| `energy_j == 0` | Disable scrubber and translation thrust. |
| `jet_delta_v_mps == 0` | Disable translation thrust and omit thruster draw. |

Translation requires both energy and jet delta-v; scrubbing requires both
oxygen and energy. Recompute gates after consumption and servicing so a
refilled inventory can restore the corresponding control gate. Depletion must
not implement death/respawn or silently change gravity, mass, contacts,
tethers, or walking. HUD code only presents the observable flags/inventories.

## 6. Cleanup and determinism

`PhysicsWorld::remove` and `merge` must prune the removed/absorbed `BodyId` from
suits (including nested inventory, flags, and service state), tethers, contacts,
attitudes, and attachments. Carrier removal must also clear stale service
active state using the existing attachment-release rules. No render or HUD
path may mutate any of these fields.

## 7. Required tests

Add headless `stellar-physics` coverage with these names and assertions:

- `life_support_consumes_simulation_time`: constant intent matches configured
  rates over fixed simulated time; pause consumes nothing; render-frame count
  has no effect; warp follows simulated time; no resource becomes negative.
- `life_support_consumption_uses_actual_thrust`: exertion changes oxygen use;
  idle/scrubber/thruster draws are selective; energy- and jet-limited thrust
  subtracts only actual delta-v and never overdrafts energy.
- `life_support_depletion_flags`: independent oxygen, energy, and jet cases
  set exactly the specified flags/gates and leave gravity, mass, contact,
  tether, and walking trajectories unchanged.
- `life_support_pinned_idle_once`: one fixed step performs one idle update,
  with no free-flight micro-step duplication.
- `airlock_service_restores_resources`: explicit compatible service restores
  to capacity without a pose/velocity snap; capture alone, incompatible ports,
  and non-pinned states do not refill.
- `save_with_suit_tether_life_support_roundtrip`: mid-flight, mid-tether,
  mid-walk, boarded, and mid-service JSON snapshots replay 100 macro steps
  bitwise, including inventories, flags, and service control; a pre-EVA
  snapshot still loads.
- `frame_switch_does_not_change_suit_result`: arbitrary presentation frame
  changes leave physics and resource trajectories bitwise identical. Exercise
  real `ActiveFrame` switches in the engine acceptance test as well.
- `remove_prunes_eva_state`: removal/merge cleans suit, tether, contact,
  attitude, attachment, and life-support state deterministically.

Rate tests may use a tight f64 tolerance; snapshot/replay tests use
`f64::to_bits()` equality. Add demo/integration coverage for ship exit, analog
flight, tether safety, airlock capture/service/undock, landing/walking/jump,
depletion warnings, and save/replay continuity across free flight and
servicing.

## 8. Implementation order

1. Promote the existing pure model to physics and add its unit/accounting
   tests without changing the demo gameplay path.
2. Add `Kind::Agent`, physics suit state, world side tables, and micro-step
   orchestration; connect the shared thrust budget and actual-delta-v ledger.
3. Add pinned idle/service handling, serialized control state, compatibility
   resolution, and remove/merge pruning.
4. Replace the demo duplicate with an adapter, wire fixed-step input/HUD, and
   run the headless replay/frame tests plus the demo EVA scenario.

Exit gate: all existing tests remain green and every required life-support
test passes, including bitwise replay and presentation-frame invariance.
