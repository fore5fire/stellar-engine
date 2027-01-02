# Combat runtime: deterministic damage, weapons, shields, and replication

**Status:** Research specification / implementation contract proposal. No engine code.
**Authority:** `docs/adr/0010-ship-modules.md` (ADR-0010), with the numbers and
weapon models in `docs/research/combat-balance.md`. Contact, snapshot, and
network behavior also follows ADR-0006, ADR-0007, ADR-0009, and ADR-0016.
**Scope:** v0.3 ships, phasers, torpedoes, four shield facings, modular damage,
and one wreck body. This document specifies runtime behavior; it does not
re-open the ADR's rejected models.

## 0. Runtime invariants

1. `PhysicsWorld` owns an additive `#[serde(default)] combat: CombatState`.
   Modules, shields, weapon timers, and projectile metadata are authoritative
   f64 state, not Bevy components, render transforms, or demo globals.
2. All combat math is barycentric f64. A ship remains one `Kind::Ship` hull
   `Body`; modules are records, not child bodies or contact pairs.
3. There is no RNG, wall-clock timer, render-frame timer, or hit roll in combat.
   `P_hit` is only a fire-control forecast; it never decides a hit.
4. Contact response and damage response are separate. A torpedo contact applies
   the ordinary ADR-0006 impulse even when its shield absorbs all damage.
5. Events are transient outputs of a substep, not snapshot state. Snapshots are
   taken only after the complete substep, including damage, cascades, wreck
   replacement, and projectile removal.
6. Same-binary/same-target/same-input bitwise replay is required. Cross-machine
   or cross-compiler bitwise equality is not claimed.

## 1. State and module layout

### 1.1 Authoritative records

The runtime uses the ADR-0010 shapes, plus the explicitly permitted weapon
runtime map:

```rust
CombatState {
    ships: BTreeMap<BodyId, ShipRecord>,
    projectiles: BTreeMap<BodyId, Projectile>,
    weapons: BTreeMap<(BodyId, ModuleId), WeaponState>,
    next_shot_id: u64,
}
```

`ShipRecord` contains the hull-local `frame`, `core_mass`, `core_volume`,
`com_local`, `modules: BTreeMap<ModuleId, ModuleRecord>`, `shields`, and
`destroyed`. A `ModuleRecord` contains its stable `ModuleId`, kind, local
`offset`, hit-sphere `radius`, `dry_mass`, `volume`, `hp_max`, `hp`, `power`,
`online`, and deterministic `order`. `WeaponState` contains aim and cooldown
state; torpedo launchers additionally contain independent tube states. All
runtime maps use `BTreeMap`; no hash iteration may influence physics.

A module with `hp == 0` is destroyed: clamp HP to zero, set `online = false`,
and retain the record for stable IDs and HUD display. “Surviving” means
`hp > 0`; an offline but undamaged module still contributes mass and volume.
There is exactly one `Hull` module. Its structural HP represents the core, so
`core_mass`/`core_volume` must not also be counted as that module's
`dry_mass`/`volume` in the mass ledger.

### 1.2 Ship-content layout

- Hull-local coordinates are f64 metres: `+Z` is the nose, `+X` starboard,
  and `+Y` dorsal. `offset` is the module centre; `radius` is its targetable
  hit sphere, with `0` for internal/non-targetable modules.
- `order` is authored evaluation order, with `ModuleId` as the final tie-break.
  Render-node order and `HashMap` order are not content ordering.
- `ShipRecord.frame` is the hull orientation supplied by the flight controller.
  v0.3 attitude is kinematic input; combat does not integrate torque. If the
  later shared attitude side table is used, it must be the single frame source,
  not a second independently advancing quaternion.
- `Body.position` remains the hull origin, not the moving centre of mass.
  `com_local` is diagnostic/future-attitude data and never moves the body.

Reference inventory from `combat-balance.md` §7:

| Module | Runtime role | Corvette / frigate count |
|---|---|---:|
| Hull core | Structural HP and core mass/volume | 1 / 1 |
| Reactor | Power output | 1 / 1 |
| Engine | Thrust capacity | 2 / 3 |
| ShieldEmitter | Per-facing regeneration | 4 / 4 |
| Phaser bank (`Weapon { hardpoint }`) | Hitscan weapon and cooldown | 2 / 4 |
| Torpedo launcher (`Weapon { hardpoint }`) | Tubes, ammo, reload | 1 / 2 |
| Cargo | Inert mass/volume | 1 / 1 |

Exact mass, volume, HP, and weapon defaults remain content data in
`combat-balance.md` §§6–9, not physics constants.

### 1.3 Proposed source layout

```text
crates/stellar-physics/src/combat/
  mod.rs       substep orchestration and public exports
  state.rs     CombatState, ShipRecord, ModuleRecord, Projectile, WeaponState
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

Unit tests may live beside the pure functions; integration/replay tests use the
paths above. The physics crate remains Bevy-free and network-free.

## 2. DamageEvent flow through the contact solver

### 2.1 Event types and ordering key

Both weapon paths produce the ADR-0010 `DamageEvent` input:

```text
DamageEvent {
    target: BodyId,
    source: Phaser { shooter } | Warhead { body },
    source_key: (source BodyId, hardpoint/tube, shot_id),
    point: Vec3d,
    direction: Vec3d,       // unit pre-impact weapon travel direction
    raw_damage: f64,        // after phaser falloff, before shields
    facing: Facing,
    module: Option<ModuleId>,
    toi_s: f64,
}
```

`source_key` is required in addition to the ADR's source enum: `(target,
source id)` alone does not totally order two hardpoints or repeated shots.
For each substep, save `t0 = world.sim_time_s`; an event's absolute ordering
time is `t0 + toi_s` (contact `toi_s` is relative to the substep start).
Reject non-finite event values before sorting.

The resolver returns a `DamageResult` for each applied event, containing the
input event plus `shield_absorbed`, `overflow`, module/hull damage, destroyed
module IDs, and ship-destroyed status. HUD and presentation consume this
result, not the raw `ContactEvent`.

### 2.2 Fixed substep schedule

1. **Boundary/timers:** capture `t0`; advance weapon/shield timers once using
   `dt` and `sim_time_s`. Recharge uses the last hit recorded before this
   boundary. Do not use render time.
2. **Guidance:** evaluate existing torpedo guidance in `BTreeMap<BodyId, _>`
   order and write `Body.external_accel`. Newly launched projectiles are added
   in deterministic fire order before the solver captures its body list.
3. **Fire requests:** process phaser and launcher requests in
   `(shooter BodyId, ModuleId, tube)` order against substep-start state.
   Produce `WeaponHit`/`DamageEvent` entries and allocate shot IDs only for
   successful shots.
4. **Contact solver:** call `advance_with_contacts` with projectile bodies
   included. It performs TOI interpolation, impulses, and contact hysteresis;
   it does not apply shields or module HP.
5. **Contact adaptation:** convert eligible armed-torpedo `ContactEvent`s into
   damage events and mark their detonation pending. Do not remove bodies or
   edit modules inside the contact iteration.
6. **Damage commit:** sort all queued events by `(absolute_toi_s, target,
   source_key, canonical contact pair/shot sequence)` and apply them in that
   order. Contact impulses have already happened; shield absorption cannot
   undo them.
7. **Cascades/destruction:** mark module losses and run the one-pass power
   cascade after all losses in the substep. Replace a dead hull with its wreck.
8. **Cleanup/results:** remove detonated/expired torpedoes, prune projectile
   records, return contact events and `DamageResult`s. Only now is the state a
   valid snapshot boundary.

This is the runtime interpretation of ADR-0010 §§2.1 and 5: phaser damage has
no renderer/travel-time delay, but all damage is committed once at the
post-contact boundary rather than mutating state inside the contact loop.
`toi_s` orders the queued events; it does not make a phaser a finite-speed
projectile.

### 2.3 Torpedo contact rules

- `Kind::Projectile` is additive, and a pair containing a projectile never
  merges. It uses the ordinary inelastic impulse path, including position
  correction and momentum exchange.
- Before `armed_at_s`, the shooter pair is excluded for arming safety and other
  contacts are ordinary impulses: no warhead `DamageEvent` and no detonation.
  At arming, derive/remove those exclusions deterministically and handle any
  active contact record so hysteresis cannot suppress the first armed hit.
- For an armed torpedo vs a ship with a `ShipRecord`, emit one warhead
  `DamageEvent` using the fixed warhead yield (900/1200 by default), contact
  point, and pre-impact direction. The contact impulse remains regardless of
  shield absorption.
- An armed torpedo vs a planet/asteroid or another non-ship body is consumed
  with no splash damage. Torpedo-vs-torpedo consumes the participating armed
  torpedoes without ship damage. The first armed contact for a torpedo wins;
  later contacts for that same torpedo in the same solver pass are suppressed.
- Detonation/removal is deferred until step 8. This avoids invalidating the
  contact solver's body list and backup state during iteration.
- No proximity fuse, splash damage, shield reflection, or pre-contact shield
  interception is part of v0.3.

**Required contact seam:** the current `ContactEvent` contains a normal,
relative-speed magnitude, and signed normal speed, but not the relative
velocity vector or the torpedo's pre-impulse velocity. Those scalar fields are
not sufficient to reconstruct direction on an oblique hit. Add a combat-only
pre-impulse observation (or extend the transient event with the pre-impulse
velocities) and use the torpedo velocity for `DamageEvent.direction`. Do not
reconstruct it from post-impulse `Body.velocity`, and do not use
`sign(relative_speed)` as a direction.

### 2.4 Phaser query and damage creation

A phaser shot creates no `Body`. At the fire boundary:

1. Compute the hardpoint origin as
   `hull.position + ship.frame * module.offset`, and the unit direction from
   the f64 frame/aim.
2. Enumerate ship hull spheres and projectile spheres in `world.bodies` index
   order. Use the same swept-sphere/closest-approach quadratic and substep
   chord as contact detection.
3. Choose the smallest ray parameter `s`; exact ties choose the lowest
   `BodyId`. Within the selected ship, choose the nearest targetable module
   sphere, with `ModuleId` as the tie-break; use `Hull` if none is hit.
4. Compute range falloff before shields. For the balance defaults:

   ```text
   f(r) = 1.0                                      r <= 2.0e5 m
   f(r) = 1 - 0.65 * (r - 2.0e5) / (1.0e7 - 2.0e5)
                                                   2.0e5 < r < 1.0e7 m
   f(r) = 0.0                                      r >= 1.0e7 m
   raw_damage = base_damage * f(range)
   ```

   There is no per-shot variance. The visible beam tip/impact delay
   `range / c` is renderer-only and never feeds back into damage timing.

The ADR mentions projectile spheres in phaser queries but does not define
whether a phaser can destroy a torpedo. v0.3 must explicitly choose either to
exclude projectile targets or to add a projectile-destruction result; it must
not silently drop those hits.

## 3. Shield and module state updates

### 3.1 Facing and absorption

For a unit weapon travel direction `direction`, compute
`d_local = ship.frame.inverse() * direction`. Select the largest absolute
local component, with exact ties ordered `Fore > Aft > Port > Starboard`.
Use the same pure function for phasers and torpedoes; a `WeaponHit.facing`
field is diagnostic and must agree with the resolver's result.

For an online shield bank, each event is routed as follows:

```text
absorbed = min(facing.charge, raw_damage)
facing.charge -= absorbed
remaining = raw_damage - absorbed
```

There is no fractional leakage, armour layer, or shield-generator bleed. A
fully absorbed hit leaves module/hull HP unchanged but still updates the
facing hit timestamp and still permits the torpedo contact impulse. A hit with
zero charge passes all remaining damage to the module/hull path.

Set `last_hit_s` to the event's absolute time for every resolved hit on that
facing with `raw_damage > 0`, including full absorption and zero-charge
overflow. This makes the recharge delay mean “since the last incoming hit” and
prevents regeneration between members of a salvo. If only charge-draining
hits should reset it, that is a separate ADR change and needs an explicit test.

`ShieldBank.online == false` is the master content/power gate: no new absorption
or regeneration, with existing charge retained. An individual offline emitter
does not disable absorption; it only removes that facing's regeneration.

### 3.2 Module and hull routing

After shield absorption:

1. If `module` is `None`, or the selected module is already destroyed, apply
   all remaining damage to `Hull`.
2. Otherwise subtract remaining damage from that module, clamped at zero.
   Record the actual module damage for HUD.
3. If the module reaches zero, mark it destroyed/offline and call
   `apply_hull_edit`. Any damage remaining after that module's last HP goes to
   `Hull`; there is no splash or cascade to other modules in v0.3.
4. If `Hull` reaches zero, mark the ship destroyed. Later events for that dead
   ship are discarded; a wreck is not a damageable ship target.

### 3.3 Mass ledger and cache invalidation

Every module loss goes through `apply_hull_edit`, never direct mass/radius
writes. After mutating module state it recomputes, in stable module order:

```text
body.mass   = core_mass + sum(dry_mass of surviving modules)
body.radius = cbrt(core_volume + sum(volume of surviving modules))
com_local   = deterministic mass-weighted surviving layout
clear(world.accel_cache)
```

Position and velocity are unchanged by module loss. The cache must be cold
after the edit because `AccelCache::is_valid_for` does not check mass.

On hull death, remove the hull with `PhysicsWorld::remove` and add one wreck
with a fresh monotonic `BodyId`. Copy position and velocity bitwise; use the
surviving mass/radius ledger at the moment of death. Drop the `ShipRecord`,
leave seekers to coast on the next substep, and spawn no physical debris.
Wreck contacts and merging otherwise follow the ordinary body rules.

### 3.4 Recharge and power cascade

Recharge is evaluated once per logical substep at the boundary:

```text
if t0 - last_hit_s >= recharge_delay_s:
    charge = min(max_charge, charge + regen_rate * dt)
```

A facing with no surviving, online emitter has `regen_rate = 0` and retains its
charge. With an emitter, use the authored per-facing design rate; duplicate
emitters must not cause accidental unbounded stacking. Regeneration starts
from zero and is capped at `max_charge`. There is no recharge in the same
substep after a queued hit; the next boundary observes the new `last_hit_s`.

After all module losses, recompute power once: reactors first, then consumers
by `(order, ModuleId)`. A consumer is online iff remaining power covers its
draw. Preserve ADR-0010's two-phase rule: a reactor destroyed this substep
affects its consumers on the following substep, and there is no recursive
cascade within the pass. Offline engines reduce the demo/engine thrust
fraction by surviving engine capacity; offline weapons cannot fire; offline
shield emitters stop regeneration. No drag or velocity clamp is introduced.

## 4. Weapon cooldowns and fire control

Use absolute simulation deadlines in `WeaponState` (for example
`ready_at_s`) or an exactly equivalent remaining-cooldown field advanced once
per substep. The deadline form makes boundary semantics explicit:

- A phaser can fire at `t0` only if its module survives, is online/powered, its
  mount arc and aim tolerance pass, and `t0 >= ready_at_s`.
- A successful shot sets `ready_at_s = t0 + cooldown_s`, allocates one
  `next_shot_id`, and consumes no more than one shot per hardpoint per substep.
- A failed request consumes no ammo, allocates no shot ID, and does not reset
  the cooldown. Cooldown state advances only in simulation time.
- Torpedo tubes have independent `ready_at_s` and ammo state. A successful
  launch consumes one tube's ammo and starts that tube's reload; it does not
  reset the other tubes. Enforce the per-ship in-flight cap before launch.
- `armed_at_s` and maximum lifetime are absolute simulation times derived from
  launch time. Guidance, burn cutoff, and expiry are evaluated once per
  substep, never per rendered frame.

Input producers may remain frame-scoped, but the combat adapter must turn fire
edges into a per-substep queue with stable edge IDs. A held button is gated by
cooldown; a press must not be duplicated by warp or by multiple render frames.
Physics receives plain f64 intent, not Bevy input types.

## 5. Hit-resolution determinism

- Phaser hits are geometric swept-ray facts; torpedo hits are contact-solver
  facts. Relative velocity changes geometry/tracking, not a random hit roll.
- Sort damage with a total key, using finite f64 `total_cmp` for time and stable
  IDs for every tie. Do not rely on unstable sort order, map iteration, pointer
  addresses, or render entity order.
- Contact pair orientation remains canonical `(min BodyId, max BodyId)`;
  contact ties use that pair. Damage ties additionally use `source_key` and a
  deterministic shot/contact sequence.
- Bodies retain their insertion-ordered `Vec` for the frozen solver. State
  maps/sets that influence ordering are `BTreeMap`/`BTreeSet`; no parallel
  floating-point reduction is allowed in combat.
- Timers compare against `sim_time_s`/step count. Warp changes how many fixed
  substeps run per render frame, not the per-substep algorithm.
- Replay equality includes module HP/online state, shield charge and
  `last_hit_s`, weapon deadlines/aim/ammo, projectile guidance and arm times,
  `next_shot_id`, body/wreck IDs, contact state, and all f64 body fields.

The guarantee is same binary, CPU target, feature set, and fixed input sequence.
It is not a promise of cross-platform lockstep.

## 6. HUD and presentation feedback

- HUD state comes from authoritative `CombatState` and `DamageResult`s: hull
  HP, each module's HP/online/destroyed state, four facing charges, recharge
  delay/rate, weapon cooldown/ammo, and ship destruction.
- If `shield_absorbed > 0`, show a shield flash; if `overflow > 0`, also show
  the resulting module/hull damage. A fully absorbed torpedo must not produce
  a hull-spark visual even though its contact impulse occurred.
- Draw the shield flash on the content shield envelope along the
  hull→impact→outward ray. Shield geometry is presentation only; it is not a
  second collider.
- Phaser beam travel and impact-flash delay use `range / c` only in the
  renderer. Authoritative HP/shield/HUD updates still come from the damage
  commit, never from a visual timer.
- Show velocity magnitude and direction, not just heading. Fire control may
  show the analytic torpedo `P_hit` forecast and warn when inherited velocity
  makes capture implausible; the forecast never rolls the actual hit.
- On a network client, cosmetic beam/flash events may be lossy. HUD numbers
  and destruction state come from replicated authoritative snapshots/events.

## 7. Snapshot and network implications

### 7.1 Save/replay snapshot

Serialize `CombatState` in the engine-owned ADR-0007 payload with
`#[serde(default)]` so older snapshots load with empty combat state. Include:

- every `ShipRecord`: frame, module HP/online/order, shield charge/max/rate/
  delay/`last_hit_s`, and weapon state;
- every `Projectile` record and its corresponding `Body`, including shooter,
  warhead, guidance, burn, `armed_at_s`, and lifetime;
- `next_shot_id`, world `next_id`, `step_count`, `sim_time_s`, body order,
  contact/attachment state, and the shared attitude state where present.

Do not serialize `DamageEvent`, `ContactEvent`, `WeaponHit`, render effects, or
`AccelCache`. Capture only between substeps after step 8, with
`external_accel == 0`; never capture mid-TOI or with a pending detonation.
Use the ADR-0007 `float_roundtrip` JSON path, reject non-finite physics values,
and preserve content spec/version identity. Loading starts with a cold
acceleration cache; replay tests prove warm/cold equivalence.

### 7.2 Authoritative networking

When ADR-0009 networking is used, the dedicated server is the only authority
for combat. Clients send validated thrust/aim/fire intents; they never send
`DamageEvent`s or edit module/shield state. Fire edges use monotonic counters,
with server ownership, sequence/high-water-mark, duplicate, and stale-input
checks. The server alone consumes ammo, allocates shot IDs, enforces cooldowns,
and resolves hits. `applied_seq` is stamped when input is integrated.

- Reliable ordered messages carry static ship/module/weapon specs and
  gameplay-consequential removal/destruction events. Datagram state frames
  carry quantized, render-only body and HUD-relevant combat state; loss is
  corrected by later snapshots, but body removal cannot rely on absence alone.
- The wire snapshot and the f64 save snapshot remain separate types sharing a
  replication registry. Wire data never feeds back into `PhysicsWorld`; resync
  uses a server-owned full f64 save transfer.
- Include dynamic module/shield/weapon state in the snapshot-budget spike. Static
  layout is sent once; dynamic HP, charge, cooldown, and projectile state is
  replicated. Do not fragment datagrams; use the ADR-0009 fallback order if the
  combat payload exceeds budget.
- `content_digest` must cover combat rules and ship/weapon content as well as
  integrator/contact config. Positional wire changes require a protocol
  version/ALPN bump.
- v0.3 remains interpolation-only, with no ship prediction or lockstep. The
  server-side replay guarantee does not imply bitwise agreement between
  clients.

## 8. Acceptance tests to add with implementation

All physics tests are headless and use fixed substeps; no Bevy or wall clock.

| Test | Required assertion |
|---|---|
| `torpedo_hits_hull_through_contact_solver` | Armed contact produces the ordinary impulse and one correctly timed warhead event; torpedo is removed afterward. |
| `projectile_never_merges` | Projectile/ship, projectile/planet, and projectile/projectile pairs never merge; non-ship mass is unchanged. |
| `unarmed_torpedo_contact_is_impulse_only` | Before `armed_at_s`, no damage event or detonation occurs; arming cannot be suppressed by stale hysteresis. |
| `shielded_torpedo_preserves_contact_impulse` | Full shield absorption leaves module/hull HP unchanged but preserves the exact contact impulse. |
| `shield_absorbs_before_hull_damage` | Charge 1000 against raw 1200 gives 1000 absorbed and 200 overflow; full absorption gives zero module damage. |
| `shield_facing_from_direction_is_deterministic` | All four quadrants, rotated frames, and exact ties use `Fore > Aft > Port > Starboard`. |
| `shield_regen_only_after_delay_and_online_emitter` | No early regen, closed-form regen after delay, cap at max, regen from zero, and zero rate with destroyed/offline emitters. |
| `module_loss_updates_mass_radius_and_clears_cache` | Mass/radius/COM match the surviving ledger, position/velocity are unchanged, and the acceleration cache is cold. |
| `module_overflow_and_dead_module_routing` | Module overflow reaches Hull once; later hits on a dead module route to Hull without double-subtracting mass. |
| `power_cascade_order_is_deterministic` | Reactors precede consumers, `(order, ModuleId)` breaks ties, one pass only, and reactor loss affects consumers next substep. |
| `hull_destroyed_becomes_single_wreck_preserving_ids` | One fresh wreck ID, bitwise position/velocity, surviving mass/radius, no ship target, and seekers coast. |
| `wreck_contacts_and_merge_unchanged` | Wreck uses ordinary gravity/contact/merge behavior and no combat shields/modules. |
| `phaser_ray_hits_nearest_body_deterministically` | Swept chord and nearest-`s`/lowest-ID ties work at two relative velocities; module attribution and falloff/knee/cutoff are exact. |
| `oblique_torpedo_uses_pre_impulse_velocity` | Direction/facing are correct for an oblique contact and are not reconstructed from post-impulse velocity. |
| `damage_event_order_is_total_and_repeatable` | Same-time events use target/source/pair/shot keys; repeated runs and separate processes produce identical results. |
| `cooldowns_and_tube_reload_are_substep_based` | Ready/failed/successful gates, no failed-shot ammo use, independent tubes, and no wall-clock or render-frame dependence. |
| `combat_snapshot_replay_bitwise` | Save/load before and after module loss, with cooldowns, shield timestamps, and a projectile in flight; 1000-step future is bitwise identical. |
| `warp_invariance_of_combat_replay` | The same fixed input script at warp 1 and warp 100 produces the same substep-state sequence. |
| `old_snapshot_without_combat_loads` | Missing combat fields deserialize to empty/default state and remain replayable. |
| `hud_uses_damage_result_not_raw_contact` | Fully absorbed contact gives shield feedback only; overflow gives the correct module/hull feedback; beam delay changes no state. |
| `network_fire_counter_fires_once` | Loss, duplication, reordering, stale sequence, and unowned fire input cannot duplicate shots or let a client apply damage. |
| `wire_snapshot_has_combat_hud_state_but_not_save_state` | Dynamic combat HUD state is replicated and budget-tested, while quantized wire data cannot be loaded as authoritative state. |

Run `cargo test -p stellar-physics` and `cargo test -p stellar-engine` with the
implementation, plus the demo combat/shield-hit/wreck scenarios and network
loss/duplicate integration tests. These are proposed acceptance tests, not
results claimed by this document.

## 9. Deferred and decisions to pin before coding

Deferred unchanged: armour, fractional shield absorption, shield-generator
bleed, proximity fuse/splash, physical shield interception/reflection, module
debris bodies, attitude torque, station damage, and cross-platform lockstep.

Before implementation, explicitly sign off on the three details that ADR-0010
leaves incomplete: the post-contact phaser damage-commit interpretation above,
the pre-impulse velocity observation needed for oblique torpedo direction, and
whether phasers can target projectile bodies. Also confirm the master
`ShieldBank.online` policy and duplicate-emitter rate policy in content tests.
