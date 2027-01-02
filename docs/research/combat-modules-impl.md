# Ship modules/combat implementation plan

**Status:** Implementation plan only; no engine code is changed by this document.
**Authority:** `docs/adr/0010-ship-modules.md` and
`docs/research/combat-runtime.md`, with content numbers from
`docs/research/combat-balance.md`. Snapshot, contact, and network contracts
also follow ADR-0006, ADR-0007, ADR-0009, and ADR-0016.
**Scope:** v0.3 ship modules, phasers, torpedoes, four shield facings,
module/hull destruction, HUD feedback, deterministic saves, and the replication
seams needed by an authoritative server.

## 1. Architecture and invariants

Implement combat as a pure, Bevy-free `stellar-physics` subsystem. A ship remains
one `Kind::Ship` hull `Body`; modules are authoritative records, not child
bodies, attachment children, or contact pairs. The hull `Body` remains the only
mass, gravity, and collider ledger entry for the ship. Do not add attitude to
`Body`: use the single authoritative f64 hull frame, either `ShipRecord.frame`
or the shared attitude side table, and never maintain two independently
advancing orientations.

The implementation must preserve these invariants:

1. All combat math is barycentric f64. Module offsets are hull-local metres
   (`+Z` nose, `+X` starboard, `+Y` dorsal).
2. All maps that affect ordering or serialization are `BTreeMap`/`BTreeSet`.
   There is no RNG, wall-clock timer, render-frame timer, or hit roll in combat.
3. Contact response and damage response are separate. A torpedo contact applies
   the ordinary contact impulse even when its shield absorbs all damage.
4. Events are transient substep outputs, not snapshot state. A snapshot is valid
   only after the complete substep, including damage, cascades, wreck
   replacement, and projectile cleanup.
5. Same-binary/same-target/same-input bitwise replay is required. Cross-machine
   or cross-compiler bitwise equality is not claimed.

Suggested source layout:

```text
crates/stellar-physics/src/combat/
  mod.rs       substep orchestration and public exports
  state.rs     CombatState, ShipRecord, ModuleRecord, weapon/projectile state
  damage.rs    event conversion, ordering, routing, apply_hull_edit
  weapon.rs    phaser rays, fire gates, cooldowns, torpedo guidance
  shield.rs    facing selection, absorption, recharge, power cascade
crates/stellar-physics/src/contact.rs
               projectile filter/impulse seam and pre-impulse observation
crates/stellar-engine/src/combat.rs
               read-only HUD/view adapter; no authoritative mutation
crates/stellar-demo/
               ship-class content, combat intents, scenarios, HUD presentation
crates/stellar-physics/tests/combat*.rs
crates/stellar-engine/tests/combat_replay.rs
```

## 2. Authoritative schema

Add an additive `#[serde(default)] combat: CombatState` field to
`PhysicsWorld`, next to contact and attachment state. The runtime shape is:

```rust
// Shape, not a code change.
pub struct CombatState {
    pub ships: BTreeMap<BodyId, ShipRecord>,
    pub projectiles: BTreeMap<BodyId, Projectile>,
    pub weapons: BTreeMap<(BodyId, ModuleId), WeaponState>,
    pub next_shot_id: u64,
}

pub struct ShipRecord {
    pub frame: Quatd,                 // kinematic hull orientation
    pub core_mass: f64,               // hull core ledger entry
    pub core_volume: f64,
    pub com_local: Vec3d,             // diagnostic/future attitude only
    pub modules: BTreeMap<ModuleId, ModuleRecord>,
    pub shields: ShieldBank,
    pub destroyed: bool,
}

pub struct ModuleRecord {
    pub id: ModuleId,
    pub kind: ModuleKind,             // Hull, Reactor, Engine, ShieldEmitter,
                                      // Weapon { hardpoint }, Cargo, Other
    pub offset: Vec3d,                // hull-local centre, f64 metres
    pub radius: f64,                  // targetable hit sphere; 0 if internal
    pub dry_mass: f64,
    pub volume: f64,
    pub hp_max: f64,
    pub hp: f64,
    pub power: f64,                   // positive draw, negative generation
    pub online: bool,
    pub order: u16,                   // content evaluation order
}
```

`ModuleId` is a stable `u16` newtype. `Facing` is `Fore`, `Aft`, `Port`, or
`Starboard`. There is exactly one `Hull` module per ship. A destroyed module has
`hp == 0` and `online == false`, but its record is retained for stable IDs and
HUD display. “Surviving” means `hp > 0`; an offline but undamaged module still
contributes mass and volume.

The hull core has one ledger entry only. `core_mass`/`core_volume` represent the
core, so the `Hull` module's `dry_mass` and `volume` must be zero (or explicitly
excluded from the ledger). Content loaders must not count the Hull module's mass
a second time. Weapon damage, range, cooldown, arc, tube count, and similar
authored values are content specs referenced by stable module/hardpoint IDs;
the runtime `WeaponState` contains the mutable values needed for replay.

```rust
pub struct ShieldFacing {
    pub charge: f64,
    pub max_charge: f64,
    pub regen_rate: f64,             // derived diagnostic value
    pub recharge_delay_s: f64,
    pub last_hit_s: f64,
}

pub struct ShieldBank {
    pub facings: [ShieldFacing; 4],  // Fore, Aft, Port, Starboard
    pub online: bool,                // master absorption/regeneration gate
}

pub struct WeaponState {
    pub ready_at_s: f64,             // absolute simulation deadline
    pub aim: /* authoritative f64 aim/frame state */,
    pub tubes: BTreeMap<u16, TubeState>,
}

pub struct TubeState {
    pub ammo: u32,
    pub ready_at_s: f64,
}

pub struct Projectile {
    pub shooter: Option<BodyId>,
    pub damage: f64,                 // warhead raw damage
    pub guidance: Guidance,          // Coast/Burn/Seek, with authored parameters
    pub armed_at_s: f64,
    pub expires_at_s: f64,
    pub launch_velocity: Vec3d,      // for relative burn cutoff, not a speed clamp
    pub source_key: /* shooter/mount/tube/shot identity */,
}
```

Both weapon paths produce the same transient event:

```rust
pub struct DamageEvent {
    pub target: BodyId,
    pub source: DamageSource,        // Phaser { shooter } | Warhead { body }
    pub source_key: /* total source/shot key */,
    pub point: Vec3d,
    pub direction: Vec3d,            // unit pre-impact travel direction
    pub raw_damage: f64,             // falloff applied, before shields
    pub facing: Facing,
    pub module: Option<ModuleId>,
    pub toi_s: f64,                  // relative to substep start
}
```

The resolver returns a `DamageResult` for each event containing the input plus
`shield_absorbed`, `overflow`, actual module/hull damage, destroyed module IDs,
and ship-destroyed status. HUD and presentation consume `DamageResult`, not the
raw `ContactEvent`.

## 3. Mass ledger and destruction helper

All module-loss and hull-edit paths call one `apply_hull_edit` helper. After a
module reaches zero HP, it is marked offline but retained, and the helper
recomputes in stable module order:

```text
body.mass   = core_mass + sum(dry_mass of surviving non-Hull modules)
body.radius = cbrt(core_volume + sum(volume of surviving non-Hull modules))
com_local   = deterministic mass-weighted surviving layout
clear(world.accel_cache)
```

Equivalently, the sums may include all surviving records after the loader enforces
zero Hull mass/volume. Offline undamaged modules remain in both sums. The helper
never changes `Body.position` or `Body.velocity`; `com_local` never teleports the
hull origin. Clearing `AccelCache` is mandatory because cache validity does not
include mass. No gameplay code may assign `Body.mass` or `Body.radius` directly.

On hull death, remove the hull through `PhysicsWorld::remove` and add one wreck
`Body` with a fresh monotonic ID. Copy position and velocity bitwise, use the
surviving mass/radius ledger at the moment of death (including the core mass),
and drop the `ShipRecord`. The wreck is `Kind::Other`, has no modules, weapons,
or shields, and is not a damage target. Seekers targeting the dead hull coast on
the next substep. v0.3 spawns no physical debris; visual debris is presentation
only.

## 4. Weapons and contact integration

### 4.1 Phasers: deterministic hitscan, not bodies

A successful phaser shot creates no `Body` and does no contact-solver work.
At the fire boundary, compute the hardpoint origin as
`hull.position + ship.frame * module.offset`, derive a unit direction from the
authoritative frame/aim, and perform a swept ray/sphere query using the same
closest-approach quadratic and substep chord as contact detection.

- Enumerate ship hull spheres in body order; choose the smallest ray parameter
  `s`, then lowest `BodyId` on an exact tie.
- Within the selected ship, choose the nearest targetable module sphere, with
  `ModuleId` as the tie-break; use `Hull` if no module sphere is hit.
- Apply range falloff before shields. The content default is full damage through
  `2.0e5 m`, linear falloff to a `0.35` factor before `1.0e7 m`, and zero at or
  beyond `1.0e7 m`; keep these values in content, not physics constants.
- There is no per-shot variance. The visible beam tip/impact delay `range / c`
  is renderer-only and never changes authoritative damage timing.

For this v0.3 plan, phasers target ships only; projectile spheres are not
candidates. This explicitly resolves the runtime's projectile-target ambiguity
without silently dropping hits. If anti-torpedo fire is later enabled, it needs
a separate specified projectile-destruction result and tests.

Fire requests are converted from frame input into stable per-substep edges.
A shot requires a surviving, online weapon, valid arc/aim, and
`t0 >= ready_at_s`. A successful shot sets `ready_at_s = t0 + cooldown_s` and
allocates one `next_shot_id`; failed requests consume no ammo, allocate no shot
ID, and do not reset the cooldown. At most one shot per hardpoint is allowed per
substep.

### 4.2 Torpedoes: real thrusting bodies

A torpedo is an ordinary finite-mass `Body` with additive `Kind::Projectile` and
a `Projectile` record. Add projectile filter rules and make every pair containing
a projectile use the ordinary impulse path, never the merge path. Do not adopt
the superseded research proposal that removes the contact impulse.

Guidance runs once per logical substep in `BTreeMap<BodyId, _>` order and writes
`Body.external_accel` before integration. Launch inherits the shooter's velocity.
The burn cutoff is relative to the launch-frame velocity and stops burn; it is
never a velocity clamp. Guidance, arming, expiry, and burn cutoff all use
simulation time, not render time.

Before `armed_at_s`, the shooter pair is excluded for arming safety and contacts
are impulse-only: no warhead event and no detonation. At arming, update exclusions
deterministically and ensure contact hysteresis cannot suppress the first armed
hit. For an armed torpedo vs a ship, emit one warhead `DamageEvent`; against a
planet/asteroid or another non-ship body, consume it without splash damage.
Torpedo-vs-torpedo consumes participating armed torpedoes without ship damage.
The first armed contact for a torpedo wins; later contacts in that solver pass
are suppressed. Detonation and removal are deferred until cleanup after damage
commit, never during contact iteration.

The current scalar contact event is insufficient for oblique direction. Add a
combat-only pre-impulse observation or transient pre-impulse velocities to the
contact event, and use the torpedo's pre-impact velocity for
`DamageEvent.direction`. Never reconstruct direction from post-impulse body
velocity or from `sign(relative_speed)`.

## 5. Damage flow and ordering

Use this fixed schedule for every logical substep:

1. Capture `t0 = world.sim_time_s`; advance weapon/shield timers once using `dt`.
   Recharge observes the last hit before this boundary.
2. Evaluate existing torpedo guidance in deterministic map order and write
   `external_accel`. Add newly launched bodies in deterministic fire order before
   the solver captures its body list.
3. Process phaser and launcher requests in `(shooter BodyId, ModuleId, tube)`
   order against substep-start state. Queue hits/events and allocate shot IDs only
   for successful shots.
4. Call `advance_with_contacts` with projectile bodies included. The solver does
   not apply shields or module HP.
5. Convert eligible armed-torpedo `ContactEvent`s to damage events and mark their
   detonation pending. Do not remove bodies or edit modules inside the contact
   loop.
6. Validate event values, then sort by `(t0 + toi_s, target, source_key,
   canonical contact pair/shot sequence)` using finite `f64::total_cmp` and stable
   IDs. Apply every queued event now, after contact impulses. Phaser `toi_s` is an
   ordering key only; it does not introduce finite-speed phaser propagation.
7. Route shields, modules, and hull damage; run the one-pass power cascade after
   all module losses; replace dead hulls with wrecks.
8. Remove detonated/expired torpedoes, prune projectile records, and return
   contact events and `DamageResult`s. Only now is the state a snapshot boundary.

Damage routing is:

1. If the shield bank is online, compute
   `absorbed = min(facing.charge, raw_damage)`, subtract it from charge, and pass
   only the overflow onward. Update `last_hit_s` to the event's absolute time for
   every positive-damage hit on that facing, including full absorption and
   zero-charge overflow.
2. If `module` is `None` or already destroyed, route remaining damage to `Hull`.
   Otherwise subtract it from that module, clamped at zero. Overflow from the
   module's last HP goes to `Hull` once; there is no splash or cascade to other
   modules in v0.3.
3. A module reaching zero is retained but offline and triggers `apply_hull_edit`.
   Later hits on that dead module route to `Hull` without subtracting its mass
   twice.
4. After all losses, recompute power once: reactors first, then consumers by
   `(order, ModuleId)`. A consumer is online iff remaining power covers its draw.
   A reactor destroyed this substep affects consumers on the following substep;
   there is no recursive cascade. Offline engines reduce the demo/engine thrust
   fraction, offline weapons cannot fire, and offline shield emitters stop
   regeneration.
5. If `Hull` reaches zero, mark the ship destroyed and perform the wreck
   replacement in step 7. Discard later events for that dead ship.

## 6. Shield model

Shields have four independent facings, selected from the weapon's unit travel
direction transformed into hull-local space:

```text
d_local = ship.frame.inverse() * direction
facing  = axis with largest |d_local|
exact ties: Fore > Aft > Port > Starboard
```

Use the same pure facing function for phasers and torpedoes. Absorption is full
absorption followed by overflow; there is no fractional leakage, armour layer,
or shield-generator bleed in v0.3.

Recharge runs once per logical substep at the boundary:

```text
if t0 - last_hit_s >= recharge_delay_s:
    charge = min(max_charge, charge + regen_rate * dt)
```

A surviving, online emitter for a facing grants its authored design regeneration
rate; no emitter or an offline emitter gives rate zero and retains existing
charge. For v0.3, duplicate emitters do not multiply the design rate. Regeneration
can start from zero and is capped at `max_charge`. `ShieldBank.online == false`
disables absorption and regeneration but retains charge; losing an individual
emitter does not disable absorption, only regeneration.

Shields are not colliders and do not alter contact response in v0.3. A shielded
torpedo still produces its ordinary hull contact and momentum transfer. Draw the
shield flash on a content shield envelope using presentation geometry only; do
not add a second physics collider or pre-contact interception.

## 7. HUD and presentation

The engine's combat adapter is read-only and obtains authoritative values from
`CombatState` and `DamageResult`s. The HUD exposes hull HP, each module's HP /
online / destroyed state, four facing charges and recharge information, weapon
cooldown/ammo, and ship destruction.

- If `shield_absorbed > 0`, show a shield flash; if `overflow > 0`, also show
  the resulting module/hull damage. A fully absorbed torpedo must not emit a
  hull-spark visual even though its contact impulse occurred.
- Draw phaser beams and delayed impact flashes from render-side effects only.
  Authoritative HP/shield/HUD updates come from the damage commit, never from a
  visual timer.
- Show velocity magnitude and direction, not just heading. Fire control may show
  an analytic torpedo `P_hit` forecast and inherited-velocity warning, but the
  forecast never rolls or decides an actual hit.
- On a network client, cosmetic beams/flashes may be lossy. HUD numbers and
  destruction state come from replicated authoritative snapshots/events.

## 8. Snapshot and network implications

### 8.1 Save/replay snapshot

Serialize `CombatState` in the engine-owned ADR-0007 payload with
`#[serde(default)]`, so an older snapshot without combat loads with empty combat
state. Include every ship record (frame, module HP/online/order, shield charge /
max/rate/delay/`last_hit_s`), every weapon state, every projectile record and its
corresponding body, `next_shot_id`, world `next_id`, `step_count`, `sim_time_s`,
body order, contact/attachment state, and shared attitude state where present.
Preserve content spec/version identity.

Do not serialize `DamageEvent`, `ContactEvent`, `WeaponHit`, render effects, or
`AccelCache`. Capture only between substeps after cleanup, with
`external_accel == 0`; never capture mid-TOI or with a pending detonation. Use
the ADR-0007 `float_roundtrip` JSON path, reject non-finite physics values, and
start loading with a cold acceleration cache. Replay equality includes module
HP/online state, shield timestamps, weapon deadlines/aim/ammo, projectile
guidance/arm times, `next_shot_id`, and body/wreck IDs.

### 8.2 Authoritative networking

When ADR-0009 networking is used, the dedicated server is the only combat
authority. Clients send validated thrust/aim/fire intents; they never send
`DamageEvent`s or edit module/shield state. Fire edges use monotonic counters
with ownership, sequence/high-water-mark, duplicate, stale-input, and
`applied_seq` checks. The server alone consumes ammo, allocates shot IDs,
enforces cooldowns, and resolves hits.

Keep the wire snapshot separate from the exact f64 save snapshot. Reliable
ordered messages carry static ship/module/weapon specs and gameplay-consequential
removal/destruction events. Datagram state frames carry quantized, render-only
body and HUD-relevant combat state; loss is corrected by later snapshots, but
body removal cannot rely on absence alone. Wire data never feeds back into
`PhysicsWorld`; resync uses a server-owned full f64 save transfer.

Include dynamic module/shield/weapon state in the snapshot-budget spike. Static
layout is sent once; dynamic HP, charge, cooldown, ammo, and projectile state are
replicated. Do not fragment datagrams; use the ADR-0009 fallback order if the
combat payload exceeds budget. `content_digest` must cover combat rules and
ship/weapon content as well as integrator/contact config. Positional wire changes
require a protocol version/ALPN bump. v0.3 remains interpolation-only, with no
ship prediction or lockstep.

## 9. Wave plan

### Wave 0 — Freeze contracts and test seams

Confirm the four details left incomplete by the runtime research before coding:
post-contact phaser damage commit, pre-impulse velocity observation for oblique
torpedoes, the v0.3 ship-only phaser target policy above, and the shield master
switch/duplicate-emitter policy above. Add headless test fixtures and the
proposed module layout; do not implement gameplay until these are explicit.

### Wave 1 — State, mass ledger, and persistence

Implement the combat state records, `PhysicsWorld.combat`, `apply_hull_edit`,
and the additive snapshot field. Prove the mass/cache trap before adding weapons.

Tests:

- `old_snapshot_without_combat_loads`: missing combat fields default and remain
  replayable.
- `module_loss_updates_mass_radius_and_clears_cache`: surviving ledger, unchanged
  position/velocity, and cold cache.
- `combat_snapshot_roundtrip_bitwise`: real JSON text round-trip with combat state.
- `combat_snapshot_replay_bitwise`: save/load before and after module loss, with
  cooldowns, shield timestamps, and a projectile in flight; 1000 future steps are
  bitwise identical, including warm/cold cache equivalence.

### Wave 2 — Weapons, contact seam, and damage ordering

Implement phaser rays, torpedo bodies/guidance, projectile filters, pre-impulse
contact observation, event conversion, and the fixed damage schedule.

Tests:

- `phaser_ray_hits_nearest_body_deterministically`: swept chord, nearest-`s` /
  lowest-ID ties at two relative velocities, module attribution, and exact
  falloff knee/cutoff.
- `phaser_projectile_target_policy`: verifies the chosen v0.3 ship-only policy.
- `torpedo_hits_hull_through_contact_solver`: ordinary impulse, one correctly
  timed warhead event, and removal afterward.
- `projectile_never_merges`: projectile/ship, projectile/planet, and
  projectile/projectile pairs never merge; non-ship mass is unchanged.
- `unarmed_torpedo_contact_is_impulse_only`: no damage/detonation before arming,
  and arming is not suppressed by stale hysteresis.
- `oblique_torpedo_uses_pre_impulse_velocity`: correct direction/facing on an
  oblique hit, independent of post-impulse velocity.
- `damage_event_order_is_total_and_repeatable`: same-time events use target/source/
  pair/shot keys; repeated runs and separate processes agree.
- `cooldowns_and_tube_reload_are_substep_based`: ready/failed/successful gates,
  no failed-shot ammo use, independent tubes, and no wall-clock dependence.
- `warp_invariance_of_combat_replay`: the same fixed input script at warp 1 and
  warp 100 produces the same substep-state sequence.

### Wave 3 — Shields, module cascades, and wreck destruction

Implement facing selection, absorption/overflow, recharge, power cascade, module
loss routing, and hull-to-wreck replacement.

Tests:

- `shield_absorbs_before_hull_damage`: charge 1000 against raw 1200 gives 1000
  absorbed and 200 overflow; full absorption gives zero module damage.
- `shield_facing_from_direction_is_deterministic`: all quadrants, rotated frames,
  and exact ties use `Fore > Aft > Port > Starboard`.
- `shield_regen_only_after_delay_and_online_emitter`: no early regen, closed-form
  regen after delay, cap at max, regen from zero, and zero rate with destroyed/
  offline emitters; duplicate emitters do not stack.
- `shielded_torpedo_preserves_contact_impulse`: full absorption leaves module/
  hull HP unchanged but preserves the exact contact impulse.
- `module_overflow_and_dead_module_routing`: module overflow reaches Hull once;
  later hits on a dead module route to Hull without double-subtracting mass.
- `power_cascade_order_is_deterministic`: reactors precede consumers,
  `(order, ModuleId)` breaks ties, one pass only, and reactor loss affects
  consumers next substep.
- `hull_destroyed_becomes_single_wreck_preserving_ids`: one fresh wreck ID,
  bitwise position/velocity, surviving mass/radius, no ship target, and seekers
  coast.
- `wreck_contacts_and_merge_unchanged`: ordinary gravity/contact/merge behavior
  and no combat shields/modules.

### Wave 4 — HUD, demo content, and performance

Add the read-only engine adapter, ship-class content/loader, fire intent adapter,
and combat/shield-hit/wreck scenarios. Cap projectile counts in content and run
the ADR-0008 performance pass.

Tests and verification:

- `hud_uses_damage_result_not_raw_contact`: fully absorbed contact gives shield
  feedback only; overflow gives correct module/hull feedback; beam delay changes
  no state.
- Run the demo `combat`, `shield-hit`, and `wreck` scenarios and inspect HUD,
  shield flash, module status, velocity readout, and wreck appearance.
- Measure phaser query cost and projectile/contact cost against ADR-0008 budgets.

### Wave 5 — Authoritative network replication

Add the replication registry and wire types, server-side input validation, combat
HUD state replication, reliable destruction/removal events, and save/resync
integration after the local replay waves pass.

Tests:

- `network_fire_counter_fires_once`: loss, duplication, reordering, stale sequence,
  and unowned fire input cannot duplicate shots or let a client apply damage.
- `wire_snapshot_has_combat_hud_state_but_not_save_state`: dynamic combat HUD
  state is replicated and budget-tested, while quantized wire data cannot be
  loaded as authoritative state.
- Codec round-trips, datagram budget/fallback tests, content-digest mismatch
  refusal, protocol/ALPN mismatch refusal, and server save/reload/resync tests.

## 10. Acceptance and deferred work

Run `cargo test -p stellar-physics` and `cargo test -p stellar-engine` with the
implementation, plus the relevant network crate tests and demo scenarios. These
are proposed acceptance tests, not results claimed by this plan.

Explicitly deferred to v0.4 or later: armour and fractional shield absorption,
shield-generator bleed, proximity fuse/splash damage, physical shield
interception/reflection, module debris bodies, attitude torque, station/structure
combat, cross-platform lockstep, and ship prediction.
