# Mining runtime specification

**Status:** Research specification / design contract. No engine code.
**Parent brief:** `docs/research/mining.md`; determinism and scanning
constraints are inherited from `docs/research/determinism.md`,
`docs/research/scanning.md`, and ADR-0007.

This document specifies the runtime, not balance. The extraction rates,
hold capacities, power draws, heat capacities, and scan ranges remain
content-tuning placeholders until playtesting.

## 0. Runtime decisions and corrections to the parent brief

1. **One transaction per fixed substep.** Mining is evaluated once at the
   end of each completed physics substep, after `advance_with_contacts`
   (or `PhysicsWorld::step`) returns and before the next substep's thrust
   is resolved. The just-finished integration used the masses at its
   start; the transfer applies to the next integration interval. There is
   no mining mutation inside a Yoshida stage, contact TOI trial, or
   contact rollback. A frame may execute many substep ticks, but never
   one frame-sized extraction tick.
2. **Physics owns body mass; game state owns composition.**
   `PhysicsWorld` owns `Body.mass`, `Body.radius`, velocities, and cache
   invalidation. A game-side `MiningState` owns resource masses, cargo,
   prospecting knowledge, tool energy/heat, and audit sinks. Composition
   is never added to `Body`.
3. **The parent brief's COM assertion needs correction.** For a
   point-to-point capture with both positions held fixed, total momentum
   and COM *velocity* are conserved, but COM *position* is not generally
   unchanged. For a drill transfer of `D` from asteroid `a` to ship `s`,
   with total body mass `M`,

   ```text
   X_com' - X_com = D * (x_s - x_a) / M
   ```

   A co-located merge is the special case where the shift is zero. Replace
   the parent brief's `COM unchanged` acceptance assertion with momentum,
   COM-velocity, and the explicit expected COM-shift assertion. A laser
   sink needs a position convention before a COM-position audit is
   meaningful; its required audit is mass and momentum.
4. **Audit every external mass exactly once.** Cargo mass is already
   included in the ship's `Body.mass`; dry mass and `mined_total_kg` are
   bookkeeping counters, not additional mass. If docked unloading uses a
   separate station inventory rather than increasing the station
   `Body.mass`, that inventory must contribute mass *and momentum* to the
   audit. Do not use a bodies-plus-ejecta-only formula while a separate
   station inventory exists, and never count both station-body mass and
   station inventory.
5. **Remote prospecting never reveals exact composition.** This is the
   mining-specific interpretation of `scanning.md`: its remote Detailed
   stage must not promote mining estimates to truth. Only the contact
   assay does that.

## 1. Authoritative state and invariants

### 1.1 Game-side state

```rust
struct MiningState {
    asteroids: BTreeMap<BodyId, AsteroidMiningState>,
    ship: ShipMiningState,
    ejecta: EjectaSink,
    // Present only while the docking/economy unloading path uses a
    // separate inventory instead of station Body.mass.
    external_inventory: BTreeMap<BodyId, InventoryLedger>,
    content_version: u32,
    content_digest: u64,
}

struct AsteroidMiningState {
    body_id: BodyId,
    mineralogy: String,                 // content id: C | S | M
    mineable: bool,
    initial_mass_kg: f64,
    initial_remaining: BTreeMap<ResourceId, f64>,
    remaining: BTreeMap<ResourceId, f64>,
    scan: ScanRecord,
    depleted: bool,                     // sticky
    mined_total_kg: f64,                // total excavated, monotone
}

struct ShipMiningState {
    dry_mass_kg: f64,
    cargo: CargoHold,
    power: PowerState,
    tool_heat: BTreeMap<ToolId, HeatState>,
    operation: OperationState,          // target/tool and saved progress
}

struct CargoHold {
    contents: BTreeMap<ResourceId, f64>, // kg; volume is derived
    capacity_mass_kg: f64,
    capacity_volume_m3: f64,
}

struct EjectaSink {
    mass_kg: f64,
    momentum: Vec3d,                    // kg m/s, absolute frame
}

struct InventoryLedger {
    mass_kg: f64,
    momentum: Vec3d,
    contents: BTreeMap<ResourceId, f64>,
}
```

`ResourceId` and `ToolId` are content ids, not physics enums. Use
`BTreeMap` for every map whose iteration can affect state or serialisation.
The ship's cargo volume is always

```text
cargo_volume = sum_i contents[i] / rho_cargo[i]
```

It is not stored independently and does not change the ship's collision
radius. The ship's `Body.radius` remains its hull radius.

### 1.2 Invariants

After every committed tick, and on load:

- all masses, densities, energies, and momenta are finite; all resource
  masses are non-negative;
- for each active mineable body,
  `sum(remaining) == Body.mass` within `1e-12` relative;
- `Body.mass(ship) == dry_mass_kg + sum(cargo.contents)` within the same
  rounding policy;
- `sum(Body.mass) + ejecta.mass_kg + sum(external_inventory.mass_kg)`
  equals the saved baseline (omitting an inventory term when station body
  mass is the inventory authority);
- the corresponding momentum audit includes `ejecta.momentum` and any
  separate inventory momentum;
- `initial_mass_kg` and `initial_remaining` never change;
- `depleted` is sticky, and a depleted body remains in `PhysicsWorld`.

On a merge/removal, reconcile the mining entry before continuing: inherit
resource masses only into a mineable survivor, or archive the absorbed
composition in the audit ledger. Never leave an orphan entry whose
`remaining` sum disagrees with its body.

## 2. Fixed-substep extraction pipeline

`MiningRuntime::tick(world, state, intent, h)` runs once per substep at
the boundary described above. Passive classification is always available;
v1 permits at most one active operation per ship (`ActiveScan`, `Assay`,
`Drill`, or `Laser`). This makes scanner/tool power sharing and attention
explicit rather than dependent on system execution order.

### 2.1 Read-only planning

1. Resolve the per-substep intent. Validate ship, target, tool, mineable
   flag, depletion, finite state, and operation selection.
2. Evaluate common and tool-specific gates in barycentric f64 using the
   current bodies and radii. Never use a render `Transform` or f32
   `FrameOrigin` for a gate.
3. Determine the maximum active on-time from the tool's power and heat
   state (§6). A failed gate, empty power, heat lock, full hold, or absent
   requested resource produces a typed pause event and no mass mutation.
4. Compute the requested **total excavated** mass from `rate_kg_s *
   t_tool`. Draw resource masses from the current `remaining` table using
   the tool rule (§6), clamping each resource to what remains. Do not
   redistribute a scarce resource's shortage within the same tick; the
   next tick recomputes the draw.
5. Apply hold capacity to **captured** mass, not excavated mass. If `x0`
   is the proposed excavated resource vector and `f_capture` is the
   tool's capture fraction, then

   ```text
   c0_i = f_capture * x0_i
   s = min(1,
           free_mass / sum(c0),
           free_volume / sum(c0_i / rho_cargo_i))
   x_i = s * x0_i
   c_i = s * c0_i
   v_i = x_i - c_i
   ```

   Thus a full hold stops the whole tick; vented laser mass does not
   consume cargo capacity, and no mass is silently discarded. Use the
   same final resource vector for physics, cargo, composition, and audit
   updates.
6. Apply the radius-floor allowance (§3). Scale the complete resource
   vector if necessary; never transfer mass and then independently clamp
   the radius.
7. Produce a `MiningPlan` containing final `x`, `c`, `v`, totals
   `D = sum(x)`, `C = sum(c)`, `V = sum(v)`, excavation density, actual
   on-time `t_actual = D / rate_kg_s`, energy, heat, and pause/depletion
   events. All fallible validation is complete before mutation.

### 2.2 Commit

- **Drill:** call the physics capture transfer with `D`; `V = 0`.
- **Laser:** transfer total excavated `D` from asteroid to ship and vent
  `V` through the ejecta path, with no integrator call between the two
  physics operations. Prefer one `transfer_mining` wrapper in the physics
  mass-transfer module so this is a single atomic transaction. If the
  existing `extract_mass` + `eject_mass` primitives are used, preflight
  both and roll back the world on any unexpected failure; never commit a
  half-transfer.
- Subtract `x` from `remaining`, add `c` to cargo, add `v` and
  `v * v_eject` to the ejecta sink, and increment `mined_total_kg` by
  `D`. Update power/heat from the actual on-time, not the requested
  on-time.
- Re-evaluate depletion and emit events in a fixed order. Debug asserts
  check all §1.2 invariants. A rejected plan emits `MiningPaused` and
  leaves body/composition/cargo masses unchanged; deterministic cooling
  and recharge may still occur.

### 2.3 Gates

The common relative-speed limit is

```text
v_limit = max(v_capture, 1.5 * sqrt(2 * G * target.mass / target.radius))
```

with the default `v_capture = 5 m/s`. Both bodies must exist, the target
must be a physical mineable body with a mining entry, and the ship must
have a valid operation and capacity. Station-keeping is thrust; mining
never teleports either body.

| Tool | Geometry gate |
|---|---|
| Drill | Surface gap `|x_s-x_a| - r_a - r_s <= 5 m` (contact/tether); drill axis within 20 degrees of the inward radial direction. |
| Laser | Surface gap in `[50, 500] m`; unobstructed sphere line of sight against other bodies; beam axis within 5 degrees of the inward radial direction (anti-parallel to the target's outward normal). |

Use centre distance for the prospecting range gates below and surface gap
for tool gates. Exclude the ship and target from laser occlusion tests.
A gate failure at a boundary pauses the following interval; there is no
mid-substep partial transfer.

## 3. Physics mass, momentum, and radius bookkeeping

Let `x_i` be the final total excavated mass of resource `i`, `D` its sum,
`c_i` the captured portion, and `v_i` the vented portion. The excavation
density is the harmonic density of the **actual excavated mix**:

```text
rho_x = D / sum_i(x_i / rho_source_i)
```

The parent brief aliases excavation density to cargo density. That alias
may be retained for v1 content, but if source and cargo densities diverge,
add a validated `rho_source` field rather than overloading `rho_cargo`.
Density is never cached on `Body`; `Body::density()` is derived as
`mass / ((4/3) * pi * radius^3)`.

For source asteroid `a` and ship `s`:

```text
V_a  = (4/3) * pi * r_a^3
V_a' = V_a - D / rho_x
r_a' = cbrt(3 * V_a' / (4*pi))
m_a' = m_a - D
m_s' = m_s + C
x_a' = x_a;  x_s' = x_s;  v_a' = v_a
v_s' = (m_s * v_s + D * v_a - V * v_eject) / (m_s + C)
```

For drill, `V=0`, `C=D`, giving the momentum-conserving inelastic capture
formula from the parent brief. For laser, the default v1 vent velocity is
`v_eject = v_a` (no additional relative ablation velocity), so the ship
recoil is equivalent to capturing only `C` at the asteroid velocity. A
future non-zero relative vent velocity must be an explicit deterministic
f64 input and must be included in sink momentum; never draw it randomly.
The ship radius is unchanged, and no position or orbit is re-derived.

`extract_mass(source, ship, dm, rho_extracted)` must reject missing/equal
ids, non-positive or non-finite mass/density, `dm >= source mass`, and any
non-finite result without mutation. `eject_mass(ship, dm, v_eject)` must
reject a missing ship, non-positive/non-finite mass, non-finite velocity,
`dm >= ship mass`, and any non-finite result without mutation. The mining
wrapper additionally checks the radius-floor and cargo invariants. Every successful mass/radius mutation clears
`AccelCache` explicitly: the current cache validity check looks at
positions and softening, not masses, so a mass-only edit would otherwise
reuse stale gravity. The next contact broad phase must use the new radius.

### 3.1 Radius floor and depletion

Let `V_floor = (4/3) * pi * r_min^3` (`r_min` defaults to 100 m as a
placeholder). If the proposed volume removal exceeds `V_a - V_floor`,
scale the whole tick to that allowance. If the allowance is zero, emit
`RadiusFloor` and do nothing. Never set `r = r_min` while removing more
mass than the volume rule permits.

A body becomes depleted when any of these holds:

- remaining total is below 2% of initial mass;
- radius is at or below `r_min`;
- every valuable resource (all except `silicate`) is below 1% of its
  positive initial mass. Resources with zero initial mass are ignored.

Depletion is sticky and emits one event. The body stays in the world and
continues to gravitate and collide; subsequent mining ticks are no-ops.

## 4. Cargo hold and ship dynamics

Both hold limits bind. Mass capacity limits `sum(c_i)` and volume capacity
limits `sum(c_i / rho_cargo_i)`. Partial fills are normal; the same scale
factor is applied to every resource and to the corresponding physics
transfer, preventing cargo and body mass from being rounded differently.
A full hold emits `HoldFull` and does not create a vent-only extraction.

Cargo is a ledger on top of ship mass, not new bodies. On docked unloading,
remove cargo and transfer its mass through the docking/station transaction;
on free-flight jettison, use the ejecta/recoil path. Selling or jettisoning
must never merely subtract `Body.mass` or delete cargo.

Mining makes ship mass grow, so force-based thrust is a prerequisite for
the final runtime: resolve `external_accel = force_vector / current_mass`
**after** the boundary mining transfer and before the next integration.
Until that thrust model lands, mining must not be presented as physically
correct loaded-ship dynamics. Electrical energy and heat are gameplay
ledgers, not relativistic mass and do not alter `Body.mass`.

## 5. Prospecting stages

Use a mining-specific, monotonic stage machine. The default ordering is
`Passive -> Active -> ContactAssay`; a direct anchored assay requires an
explicit content rule rather than silently skipping stages.

| Stage | Range / attachment | Valid dwell | Reveals |
|---|---|---|---|
| Passive classification | Centre distance `<= 1.0e6 m` | Continuous; zero dwell | Mineralogy probabilities `P(C), P(S), P(M)` and density estimate with +/-25% uncertainty. No exact class. |
| Active scan | Centre distance `<= 2.0e4 m`; relative-speed/station-keeping gate | 10–30 s, accumulated only while valid | Per-resource grade/mass estimate `mean +/- sigma`; sigma decreases with quality but remains nonzero. |
| Contact assay | Docked or anchored | 60 s of valid dwell | Exact `remaining` and confirmation of depletion. This is the only stage with zero uncertainty. |

Temporary range, speed, attachment, occlusion, or power failure pauses
progress; it does not reset saved progress. Changing target starts a new
record. Completion uses `world.step_count`, never wall-clock time. Active
scan and assay draw their authored scanner power from the same ship power
ledger and never mutate `remaining`, `Body`, or `PhysicsWorld`.

Scan results are observation records, not a second copy of truth. Quantize
quality to an integer `q` in `[0,100]` and use

```text
sigma(q) = max(sigma_min, sigma_initial * (1 - q/100))
sigma_min > 0 for every remote stage
```

At completion, centre each estimate on the current true resource mass and
apply a bounded offset determined by an integer hash of
`(content_version, system_seed, BodyId, "estimate", ResourceId, q)`.
Store the estimate, sigma, quality, and observation step in `ScanRecord`.
The record must be saved because later mining changes the target truth;
re-deriving an old record from current truth on load would rewrite player
knowledge. Repeating a scan at the same quality without intervening mining
returns the same estimate. Assay alone sets the exact flag and sigma to
zero. The HUD always shows uncertainty for remote estimates and never
uses scan state to alter prices.

## 6. Drill, laser, and energy use

| Property | Drill | Laser |
|---|---|---|
| Placeholder total excavation rate | 500 kg/s | 80 kg/s |
| Draw | `weight_i = remaining_i`; proportional to current remaining fractions | `weight_target = remaining_target * enrichment`, other weights unchanged; normalize. Default enrichment 4.0. |
| Capture | 100% | 60%; the other 40% goes to the ejecta sink |
| Range | Contact/tether | 50–500 m standoff with line of sight |
| Power | Moderate, sustained `power_w` | High, pulsed `power_w` |
| Heat | Low or zero; no mandatory soak unless authored | High thermal load, heat capacity, dissipation, and overheat/resume hysteresis |
| Best use | Bulk water/metal and high-volume capture | Selective high-grade target with lower hold fill |

A laser tick with no remaining target resource pauses with `NoTarget`;
it does not silently become a drill tick. Enrichment changes the draw,
not the amount of mass that can be captured.

### 6.1 Power and heat ledger

Each ship has an abstract battery (`charge_j`, `capacity_j`,
`recharge_w`); each tool has `power_w`, `heat_w`, `heat_capacity_j`,
`dissipation_w`, and a resume fraction. These are mining-local gameplay
states, not a propulsion fuel model. Numeric values are content placeholders;
validate positive rates/densities and finite non-negative capacities.

At each substep, credit recharge once, capped at battery capacity. For an
active tool, compute a deterministic on-time limit:

```text
available_j       = min(capacity_j, charge_j + recharge_w * h)
t_energy          = available_j / power_w
heat_after_cool   = max(0, heat_j - dissipation_w * h)
t_heat            = heat_w > 0
                    ? (heat_capacity_j - heat_after_cool) / heat_w
                    : h
t_tool            = min(h, t_energy, t_heat)
```

An overheated tool has `t_tool = 0` until cooling brings heat to or below
`resume_fraction * heat_capacity_j`; it then resumes with hysteresis. The
plan's resource and hold clamps may shorten the operation. Final updates
use actual on-time:

```text
t_actual       = D_actual / rate_kg_s
energy_used_j  = power_w * t_actual
charge_j       = available_j - energy_used_j
heat_j         = min(heat_capacity_j,
                     heat_after_cool + heat_w * t_actual)
```

If heat reaches capacity, mark the tool overheated for the next substep.
With no active operation, charge is the credited value and heat is just
`heat_after_cool`. Power-empty and overheat pauses never drive charge
negative or create extraction mass. Scanner power uses the same battery
rule. Drill and laser therefore differ in both sustained energy draw and
thermal duty cycle, not merely in kilograms per second.

## 7. Determinism, snapshots, and replay

- The runtime is a pure function of `(PhysicsWorld, MiningState, validated
  content, fixed h, resolved per-substep intent)`. No wall clock, frame
  delta, render state, global RNG, hash-map iteration, or parallel
  reduction may affect it.
- Bodies retain insertion-ordered `Vec` order. Mining maps and resource
  iteration use `BTreeMap`; v1 has one ship. If multiple ships are added,
  process them by `BodyId` and tools by `ToolId` with explicit tie-breaking.
- Composition generation and scan offsets use stable integer hash channels
  keyed by content version, system seed, `BodyId`, and channel name. Do not
  use sequential RNG-stream order or `thread_rng`. Avoid transcendentals in
  the hot loop where possible; the radius `cbrt` and any generation
  `ln`/`exp` inherit the same-target/libm limitation documented in
  `determinism.md`.
- Save only at a completed substep boundary after the mining commit and
  contact resolution, with no unconsumed `external_accel` or in-flight
  contact operation. Register a versioned `"mining"` `SnapshotSection`.
  Save composition and initial masses, scan records/progress, cargo and dry
  mass, battery/heat/operation state, ejecta mass/momentum, external
  inventory where applicable, depletion/counters, and content version/digest.
  `Body.mass` and `Body.radius` remain in the engine world, not duplicated
  in the mining section. The existing cold `AccelCache` recompute is valid
  only because every transfer clears it.
- Validate all invariants and content identity on load; reject a mismatched
  content spec rather than silently reinterpreting saved composition or
  scan records. Use the existing `float_roundtrip` JSON path for every f64.
- Replay logs the resolved mining intent for every substep (target, tool,
  selected resource, scan/assay command, and resolved thrust/force), not
  wall-clock key events. Warp changes only how many fixed ticks are run.
- Bitwise equality is promised for the same binary, target triple, feature
  set, fixed input sequence, and content digest. Cross-platform claims are
  tolerance/invariant claims over a stated horizon, not bitwise replay.

## 8. Module layout

Keep composition and cargo out of `stellar-physics`; keep Bevy/HUD code out
of the runtime core.

```text
crates/stellar-physics/src/mass_transfer.rs
    Pure f64 transfer primitives and atomic mining-transfer wrapper;
    mass/radius/momentum validation and cache invalidation.
crates/stellar-physics/src/world.rs
    Public PhysicsWorld entry points delegating to mass_transfer.
crates/stellar-physics/src/body.rs
    Derived density helper; no composition fields.

crates/stellar-demo/src/mining/mod.rs
    MiningRuntime, MiningState, MiningIntent, MiningEvent exports.
crates/stellar-demo/src/mining/state.rs
    Composition, cargo, power/heat, scan records, sinks, SnapshotSection.
crates/stellar-demo/src/mining/content.rs
    TOML loading and validation for resources/tools/scan/hold/belts.
crates/stellar-demo/src/mining/prospect.rs
    Passive/active/assay stage machine and deterministic estimates.
crates/stellar-demo/src/mining/tools.rs
    Draw rules, geometry gates, capacity scaling, power and heat.
crates/stellar-demo/src/mining/runtime.rs
    Fixed-substep scheduler and atomic plan/commit transaction.
crates/stellar-demo/src/main.rs
    Calls runtime once per fixed substep; input/HUD adapter only.
crates/stellar-demo/src/save.rs
    Registers the mining section with the ADR-0007 envelope.
content/mining/{resources,tools,scan,hold,belts}.toml
    Data-only tuning and resource identities.
```

The pure mining modules and their tests must run headless. If another game
later needs the same runtime, move the pure runtime to a reusable engine
crate rather than making `stellar-physics` composition-aware.

## 9. Acceptance tests

### Physics (`stellar-physics`, headless)

1. `extract_mass_updates_mass_radius_and_density`: hand-computed metal-rich
   and ice-rich mixes; verify source mass/radius, derived density, unchanged
   positions/source velocity, and unchanged ship hull radius.
2. `capture_transfer_conserves_momentum_and_expected_com_shift`: 1000 drill
   ticks; momentum drift `< 1e-12` relative, COM velocity constant, COM
   position equal to the explicit shift formula, and capture-only kinetic
   energy non-increasing. This replaces the parent brief's incorrect COM
   assertion.
3. `laser_vent_and_ejecta_audit`: mixed drill, laser, and free-flight
   ejection; body + sink (+ separate inventory) mass and momentum match the
   baseline while source/cargo ledgers remain consistent.
4. `accel_cache_invalidated_after_mass_change`: warm a cache, perform a
   mass-only transfer, and require the next accelerations to be bitwise
   equal to a cold reference world.
5. `invalid_transfer_is_atomic`: missing/equal ids, non-finite values,
   excessive mass, and radius-floor overflow return an error with no world
   or ledger mutation.
6. `depleted_body_stays_in_world`: depletion is sticky, the body remains,
   and subsequent ticks emit the documented no-op event.

### Runtime and prospecting (headless mining tests)

7. `cargo_caps_bind_mass_and_volume`: each cap stops at its exact boundary;
   partial fills do not overshoot; laser vent mass does not consume hold
   capacity.
8. `drill_draw_proportional_laser_draw_enriched`: identical asteroids
   produce proportional drill shares and the specified enriched laser
   shares; laser capture is 60%, vent is 40%, and missing target pauses.
9. `extraction_tick_is_atomic_and_substep_bounded`: failed gates cause no
   mass mutation; one tick per `h`; many frame steps never become one
   frame-sized transfer; identical step sequences are warp-invariant.
10. `energy_and_heat_are_deterministic`: power-limited partial ticks,
    recharge, actual-on-time energy accounting, laser overheat/cool/resume,
    and drill sustained operation all match hand calculations with no
    negative charge.
11. `prospecting_stages_and_no_truth_leak`: range/dwell/attachment gates,
    pause/resume progress, nonzero remote sigma, identical same-quality
    estimates, exact assay only after contact, and bitwise-unchanged physics
    after scans.
12. `mining_save_roundtrip_bitwise`: save mid-extraction with partial cargo,
    a depleted body, nonempty sink, scan progress, battery, and heat; load
    and run 1000 identical substeps with bitwise-equal world and mining
    state. Content mismatch is rejected without partial load.
13. `fixed_input_replay_and_event_order`: two processes or fresh runs with
    the same per-substep intent log produce identical authoritative state
    and event order; frame delivery and render origin do not matter.
14. `belt_composition_invariants`: generated asteroids have density-derived
    mass, composition sums equal body mass, and deterministic class/grade
    distributions; inserting a body does not reshuffle existing composition.
15. `merge_remove_reconcile_mining_state`: no orphan composition entries;
    survivor inheritance or archival follows §1.2.

No tests are run by this documentation-only change.
