# EVA airlock cycles: pressurization, equalization, and servicing

**Status:** Specification only; no engine changes.  
**Authority:** `docs/research/eva-suit.md` for the v0.3 suit, capture, and
servicing contracts; `docs/adr/0011-eva-nested-frames.md` and
`docs/research/eva-impl.md` for the surrounding EVA design.

## 1. Contract and scope

An airlock is a chamber associated with a compatible ship or station
`DockPort`. The port remains the physics authority for capture; the chamber is
additive state, not a second docking or attachment solver. An unchambered port
retains the existing v0.3 capture and explicit-service behaviour. A chambered
port opts into the pressure cycle below.

The cycle does not change the suit's barycentric f64 state, the existing human
capture gates, attachment projection, or undock separation rule. Capture,
pinning, pressurization, equalization, and servicing never write suit position
or velocity. While pinned, the existing attachment projection is the only
pose carrier and the free-suit micro-solver remains suspended.

The v0.3 EVA exit remains the specified spawn: it inherits carrier velocity,
uses the small separation velocity, and does not require capture or dwell.
The outbound chamber sequence in §4 is available for a future interior or
explicitly chambered egress path; it must not replace or delay that spawn
contract. Interior rooms, hatch collision geometry, atmospheric drag, NPC
suits, and physiological modelling remain deferred.

## 2. State and configuration

A chambered airlock has snapshot-serialised simulation state conceptually
shaped as:

```text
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

`occupant` must agree with the pinned attachment; it does not duplicate an
authoritative pose. `service_active` is the explicit service intent/active
state and is replay state, not a render-only flag. Pressure-phase progress is
also replay state. A deterministic side table may use `BTreeMap` iteration;
no chamber state may depend on wall-clock time, render frames, or an
`ActiveFrame`.

The pressure phases are:

- `ExteriorReady`: chamber pressure matches the exterior boundary and the
  outer hatch may be opened.
- `Pressurizing`: cabin supply is filling the sealed chamber.
- `EqualizingCabin`: the inner valve is equalizing chamber and cabin pressure.
- `CabinReady`: cabin pressure and the required settle dwell have been met.
- `Depressurizing`: the sealed chamber is venting toward the exterior target.
- `EqualizingExterior`: the outer valve is equalizing chamber and exterior
  pressure.
- `Fault`: invalid state or configuration; both hatches remain closed and
  servicing is disabled.

Servicing is an orthogonal active state while the chamber is `CabinReady`,
not a pressure phase. It does not automatically open a hatch or undock the
suit.

The authored configuration supplies:

| Field | Meaning |
|---|---|
| `volume_m3` | Effective gas volume, in m³; content-authored, not a render-mesh measurement. |
| `temperature_k`, `gas_constant_j_kg_k` | Fixed isothermal gas model parameters. |
| `cabin_pressure_pa`, `exterior_pressure_pa` | Boundary pressures; the cabin is a fixed-pressure boundary in this minimal model. |
| `pressurization_target_pa` | Safe fill target before final cabin equalization. |
| `depressurization_target_pa` | Safe vent target before final exterior equalization. |
| `pressurization_rate_kg_s`, `equalization_rate_kg_s`, `vent_rate_kg_s` | Non-negative mass-transfer limits. |
| `pressure_tolerance_pa`, `equalization_dwell_s` | Pressure match and settle requirements. |

Starting boundary defaults are 101325 Pa for a cabin and 0 Pa for vacuum
exterior. The two intermediate targets are content-authored so pressurization
and final equalization are distinct operations. Service rates and capacities
come from the existing `LifeSupportConfig`; there is no second consumable
model.

Validate all values as finite, with positive volume and temperature, non-negative
rates, non-negative pressures, and targets ordered between the exterior and
cabin pressures. Invalid chambered content fails closed rather than opening a
hatch or refilling a suit.

## 3. Pressure transfer and equalization

Use the ideal-gas relation at fixed effective volume and temperature:

```text
m(p) = p * V / (R_gas * T)
p = m * R_gas * T / V
```

For a transfer toward `p_target` over one fixed simulation step `dt`, compute
the target mass and apply at most the configured mass flow:

```text
m_target = m(p_target)
delta_max = rate_kg_s * dt
delta_m = clamp(m_target - m, -delta_max, +delta_max)
m' = m + delta_m
p' = m' * R_gas * T / V
```

Pressurization permits only added gas; depressurization permits only removed
gas. Equalization may transfer in either direction, but never overshoots its
target. The cabin and exterior are boundary reservoirs, so chamber gas mass
need not be conserved globally: its change is exactly the transferred mass.
A zero rate makes progress impossible; it never falls back to wall time.

The chamber is advanced once per fixed simulation step, alongside pinned life
support, not once per suit micro-step. Pausing freezes it. Warp uses simulated
step time only. Pressure and gas state do not create drag or any other suit
force.

A pressure match accumulates `equalization_elapsed_s` only while
`abs(p - p_boundary) <= pressure_tolerance_pa` and the required valve/hatch
state is maintained. Any mismatch or incorrect hatch state resets the dwell.
The next phase or hatch permission is granted only after the configured dwell;
pressure alone never teleports a hatch or suit.

### Hatch interlock

At all times:

```text
not (inner_hatch_open and outer_hatch_open)
```

Both hatches are closed during pressurization, depressurization, and
equalization. The inner hatch may be opened only in `CabinReady`; the outer
hatch may be opened only in `ExteriorReady`. A command that would violate the
interlock is rejected. A pressure fault closes both hatches and cancels
servicing.

## 4. EVA cycles

### 4.1 Inbound: EVA to ship or station

1. **Exterior equalization and capture.** The chamber is at exterior pressure,
   the outer hatch is open, and the existing `DockPort` distance, relative
   speed, dwell, lateral, and alignment gates are evaluated at fixed steps. A
   failed gate resets capture dwell. Acceptance stores the bounded residual
   pose and pins the suit without changing its position or velocity; the
   tether becomes dormant as before.
2. **Seal the exterior.** Close the outer hatch. The chamber remains at
   exterior pressure and no servicing occurs yet.
3. **Pressurize.** With the occupant pinned and both hatches closed, an
   explicit pressurization request fills the chamber toward
   `pressurization_target_pa` at the configured mass rate. Reaching the target
   enters `EqualizingCabin`.
4. **Equalize with the cabin.** Open only the inner valve and transfer gas
   toward `cabin_pressure_pa`. Keep both hatches closed until the pressure
   tolerance and settle dwell are satisfied. Then enter `CabinReady`.
5. **Service.** With the suit still pinned, the chamber in `CabinReady`, and
   both hatches closed, an explicit service interaction may refill the suit as
   specified in §5. Capture alone never refills. The inner hatch may be opened
   for a future interior traversal, but opening either hatch cancels service;
   interior geometry is not required for servicing through the closed chamber.

### 4.2 Outbound chamber reset

For a future interior or explicitly chambered egress path:

1. Close the inner hatch and cancel service; keep the occupant pinned.
2. With both hatches closed, vent toward `depressurization_target_pa` in
   `Depressurizing`.
3. Enter `EqualizingExterior`, open only the outer valve, and transfer toward
   `exterior_pressure_pa` with the same tolerance and dwell rule.
4. Only in `ExteriorReady` may the outer hatch open. Any subsequent undock uses
   the existing separation-velocity rule and resumes free suit integration
   without a snap.

This outbound sequence is not an additional requirement for the existing v0.3
ship-exit spawn. It also does not introduce atmospheric drag when the exterior
boundary is vacuum or a planetary atmosphere.

## 5. Servicing and life support

Servicing requires all of the following at the fixed simulation step:

- the suit is the pinned occupant of a compatible airlock;
- the chamber is `CabinReady`, with pressure still within cabin tolerance;
- both hatches are closed;
- service intent is explicitly active.

Loss of any condition cancels service for that occupancy; there is no
catch-up refill for paused or unsafe time. Normal pinned idle consumption
continues according to the existing life-support rules. Service completion
does not automatically undock the suit.

For a pinned suit, exertion and thrust are zero. Advance life support once per
fixed step, consuming idle oxygen and electrical power before applying any
service refill. Include the scrubber draw only when oxygen and electrical
energy are available, matching the existing depletion gates. Clamp every
resource at zero and at capacity; never create negative debt. In equations,
with `o`, `e`, and `j` denoting oxygen, energy, and jet Δv:

```text
o_after_idle = max(o - base_o2_rate * dt, 0)
idle_energy_draw = idle_power_w * dt
                 + (scrubber_available ? scrubber_power_w * dt : 0)
e_after_idle = max(e - idle_energy_draw, 0)
```

When service is effective:

```text
o' = min(o_after_idle + service_o2_kg_s * dt, oxygen_capacity_kg)
e' = min(e_after_idle + service_energy_j_s * dt, energy_capacity_j)
j' = min(j + service_jet_delta_v_mps_per_s * dt, jet_delta_v_capacity_mps)
```

Without effective service, `o' = o_after_idle`, `e' = e_after_idle`, and `j' =
j`. Service rates are per simulated second; jet Δv rate is `(m/s)/s`.

The pressure gas inventory and suit consumables are separate utilities.
Pressurization does not refill suit resources, and servicing does not change
chamber pressure or gas mass. No CO2 inventory, toxicity, death, or respawn
model is introduced.

## 6. Required tests

Headless `stellar-physics` tests should include:

| Test | Required assertion |
|---|---|
| `airlock_pressurization_matches_mass_reference` | Independent fixed-step mass/pressure reference matches; no target overshoot; both hatches stay closed; pause and render-frame count do not change the result. |
| `airlock_equalization_gates_inner_hatch` | Inner hatch remains closed until cabin tolerance and dwell are met; mismatch resets dwell; inner and outer hatches are never simultaneously open. |
| `airlock_capture_requires_exterior_ready` | Closed outer hatch or pressure mismatch rejects chambered capture and resets capture dwell. A valid capture retains the existing gates, bounded residual, unchanged position/velocity, and correct pinning. |
| `airlock_depressurization_interlock` | Outer hatch cannot open before exterior tolerance and dwell; venting does not overshoot; subsequent undock has no position/velocity snap. |
| `airlock_service_requires_explicit_intent` | Capture alone and service before `CabinReady` do not refill. Explicit ready-state service refills, and stopping service or losing pressure cancels it without catch-up. |
| `airlock_service_net_idle_and_no_pose_snap` | Oxygen, energy, and jet Δv match an independent consumption/refill reference, including zero-resource floors and capacity clamps. A moving/rotating carrier changes pose only through attachment projection. |
| `airlock_cycle_snapshot_replay` | Snapshots during pressurization, equalization, and servicing replay 100 macro steps bitwise. Pre-chamber snapshots retain direct-port behaviour and load without an instant refill. |
| `airlock_fixed_step_pause_warp_frame_invariant` | Pause freezes pressure and service; warp uses simulated time; arbitrary active-frame switches leave chamber and suit results bitwise identical. |
| `airlock_invalid_config_fails_closed` | Non-finite or negative values and invalid target ordering are rejected; hatches stay closed and service remains disabled. |

Demo/integration coverage should run capture → pressurization → cabin
equalization → explicit service → depressurization → undock, including
save/reload during each active phase and a check that no transition teleports
the suit.
