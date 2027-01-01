# ADR-0010: Ship modules, weapons, shields, and destruction

- **Status:** Proposed (decision-grade for v0.3; no code changes in this ADR)
- **Date:** 2027-01-06
- **Depends on:** ADR-0002 (f64 barycentric units/frames), ADR-0003
  (Yoshida-4, `external_accel` semantics, `AccelCache`), ADR-0004 (sphere
  colliders), ADR-0006 (contacts, filters, attachments, `remove`/`merge`),
  ADR-0007 (versioned snapshot envelope and determinism scope), ADR-0008
  (perf budget), ADR-0009 (authoritative-server model for v0.3).
- **Inputs read:** `requirements.md` ("ship combat (shields, phasers,
  torpedoes, destructible ships (I will provide ships are modules that can be
  destroyed))", "ship and structure destruction"), `docs/PLAN-v0.2.md` (§1
  deferrals, §2.1, §2.4, §5), `docs/adr/0006-contacts-and-attachments.md`,
  `docs/adr/0007-snapshot-schema.md`, `crates/stellar-physics/src/{body.rs,
  world.rs, integrator.rs}`.
- **Note:** `docs/research/ship-modules.md` did not exist when this ADR was
  written (a glimmer research agent is writing it concurrently). If it lands
  with contradicting numbers or content requirements, this ADR's *decisions*
  still hold; only the parameter tables (§7) should be reconciled with it.

## Context

`requirements.md` asks for ship combat with shields, phasers, torpedoes and
destructible ships whose modules are authored by the game designer, plus
"ship and structure destruction". v0.2 (`PLAN-v0.2.md` §1) deferred all of
this and shipped the contact layer (ADR-0006) that combat must build on:
all-pairs TOI contact resolution in barycentric f64, inelastic stop/slide
impulse, body-body merge/remove, persistent `ContactState`/`AttachmentState`
on `PhysicsWorld`, and a versioned snapshot envelope (ADR-0007) with
same-binary deterministic replay.

Three facts from the current code shape every choice below:

1. `Body` is a single point mass + sphere (`id, name, kind, mass, radius,
   position, velocity, external_accel`) with a frozen serde/struct contract
   (PLAN §5.3) and **no attitude**. Any per-module data must live beside it,
   not inside it.
2. ADR-0006 pins attached children: they are excluded from force
   accumulation, integration, contacts and gravity, and are projected from the
   carrier each substep. Attached children are also invisible to the contact
   solver by design.
3. `AccelCache::is_valid_for` compares only positions and softening — **not
   mass**. Any code that edits `Body.mass` without clearing the cache leaves
   accelerations computed from the old mass distribution, and replay diverges
   silently.

## Decision summary (the three load-bearing choices)

1. **Module model: one hull `Body` + module records, not child bodies.** A
   ship is a single gravitating/colliding `Body` whose mass and radius are
   computed from the hull core plus surviving modules. Modules are
   authoritative f64 records in a new `CombatState` keyed by `ModuleId` with
   hull-local offsets, volume/mass, HP and type. Module hits are geometric
   queries against those records, not contact pairs.
2. **Weapons: phasers are hitscan rays, torpedoes are real thrusting bodies.**
   Phasers produce no bodies and no contact solver work: a deterministic swept
   ray query in physics at fire time, with beam travel time applied only in
   the renderer. Torpedoes are ordinary `Body`s driven by per-substep guidance
   thrust through the ordinary contact solver, and both weapon paths funnel
   into the same `DamageEvent` resolver.
3. **Destruction edits the world through one mass-change helper.** Losing a
   module subtracts its mass/volume from the hull `Body`, updates the radius,
   keeps position and velocity unchanged, and **clears `AccelCache`**. A
   destroyed hull becomes one inert wreck `Body` via `remove`/`add`; debris
   fragmentation is deferred.

## 1. Module model

### 1.1 Chosen model: hull `Body` + `ModuleRecord`s

A ship in `PhysicsWorld` remains exactly one `Body` (`Kind::Ship`) — the
hull. Its `mass` is the sum of the hull core and all surviving modules that
contribute mass; its `radius` is the volume-derived collision sphere (§3.3).
Everything modular is plain data in a new physics module
`stellar-physics::combat`:

```rust
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug,
         Serialize, Deserialize)]
pub struct ModuleId(pub u16);

#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ModuleKind {
    Hull,        // the core; destroying it destroys the ship
    Reactor,     // generates power
    Engine,      // contributes max thrust
    ShieldEmitter { facing: Facing },
    Weapon { hardpoint: u16 },
    Cargo,       // inert mass/volume; may hold fuel/ammo
    Other,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Facing { Fore, Aft, Port, Starboard }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModuleRecord {
    pub id: ModuleId,
    pub kind: ModuleKind,
    /// Hull-local offset of the module centre, f64 metres. Hull frame is
    /// the ship frame; +Z is the nose, +X starboard, +Y dorsal.
    pub offset: Vec3d,
    /// Collision sphere radius used for module-hit queries (0 for internal
    /// modules that are not individually targetable).
    pub radius: f64,
    pub dry_mass: f64,       // kg, includes fixed contents
    pub volume: f64,         // m^3, for hull radius bookkeeping
    pub hp_max: f64,
    pub hp: f64,
    /// Power draw (>0 consumes, <0 generates), arbitrary units.
    pub power: f64,
    pub online: bool,
    /// Deterministic content ordering key (ascending = evaluation order).
    pub order: u16,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShipRecord {
    /// Hull-local centre of mass of surviving modules + core, f64 metres.
    /// Diagnostic/future-attitude data; never used to move `Body.position`.
    pub com_local: Vec3d,
    /// Remaining mass of the core itself (modules carry their own mass).
    pub core_mass: f64,
    pub core_volume: f64,
    /// Ship attitude in the barycentric frame (f64, supplied by the flight
    /// controller exactly like `ApproachState::frame` in ADR-0006).
    pub frame: Quatd,
    pub modules: BTreeMap<ModuleId, ModuleRecord>,
    pub shields: ShieldBank,
    pub destroyed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CombatState {
    /// Ship/hull state keyed by the hull body's `BodyId`.
    pub ships: BTreeMap<BodyId, ShipRecord>,
    /// Live projectile bodies keyed by their `BodyId`.
    pub projectiles: BTreeMap<BodyId, Projectile>,
    /// Monotonic id/counter for deterministic shot and debris bookkeeping.
    pub next_shot_id: u64,
}
```

`CombatState` is an additive `#[serde(default)]` field on `PhysicsWorld`
next to `contact_state` and `attachments`. It is authoritative physics state
(mass, radius, colliders depend on it) and therefore serialized in the
snapshot, not kept in demo globals or render components.

`ShipRecord::frame` is the hull orientation. Like ADR-0006's
`ApproachState::frame`, it is f64 and supplied by control/flight code; v0.3
does not add `Body.attitude` (PLAN §5.3 keeps `Body` frozen). Torque/attitude
integration is deferred (§8); v0.3 treats the frame as kinematic input for
facing and module offsets.

### 1.2 Why not modules as child bodies under an Attachment

ADR-0006's `Attachment` constraint pins a child to a carrier and excludes the
child from force accumulation, integration, **and all contacts**. Using it for
modules would be a poor fit for four concrete reasons:

1. **Modules would be unhittable by the contact solver.** Pinned children are
   filtered out of every contact pair (ADR-0006 §1.2 rule 3). Weapon hits on
   modules would still need a separate geometric query — the same query the
   chosen model uses — so child bodies buy nothing for hit detection.
2. **A port + attachment record per module is bookkeeping bloat.** Every
   module would need a `DockPort`-shaped record, residual pose, and dwell-free
   attachment entry in the snapshot, plus `AttachmentState`'s capture/undock
   machinery that ships never use for modules. A 20-module ship would add 20
   attachment records that must stay bitwise consistent through every edit.
3. **Mass is double-counted or lost.** If the hull `Body`'s mass includes the
   modules *and* module child bodies carry their own mass, the world's
   gravity, momentum and `centre_of_mass` count every module twice; if the
   hull excludes module mass, the carrier no longer gravitates with its true
   mass, and `centre_of_mass()` splits a ship's mass across bodies projected
   each substep. Either way `merge`'s survivor policy and contact inverse
   masses see a distorted ship mass. The single-hull model has exactly one
   mass ledger.
4. **Modules are rigidly attached, not captured.** Attachments exist to model
   capture/release at ports with residual pose and dwell. Modules never
   separate except by destruction; rigidity is a geometry property, not a
   constraint.

**Rejected consequence kept on the record:** modules cannot be individually
torpedoed *as contact pairs* any differently from a hull hit; module
selection is resolved from the hull hit point/normal against `ModuleRecord`
spheres (phasers) or hull-surface impact geometry (torpedoes). At N ≈ 1 hull
sphere per ship this is far cheaper than adding body pairs to the O(N²)
contact scan, and it keeps the v0.2 contact contract untouched.

### 1.3 Mass distribution, centre of mass, and the hull origin

- `Body.mass` is the ship's total surviving mass:
  `core_mass + Σ dry_mass(surviving modules)`. It is updated *only* by the
  mass-change helper (§3.1), never by direct assignment.
- `Body.position` is the **hull frame origin** (where the hull visual is
  drawn and where the collision sphere is centred), not the instantaneous
  centre of mass. The point-mass gravitational/contact model therefore acts
  at the hull origin. `com_local` is tracked for diagnostics and future
  attitude/torque; in v0.3 it does **not** move `Body.position`, because
  moving position on module loss would teleport the ship and inject a fake
  velocity. This is a documented point-mass approximation, consistent with
  ADR-0006's test-particle treatment of ships.
- `Body.radius` is the volume-equivalent collision sphere:
  `r = cbrt(core_volume + Σ volume(surviving modules))` (same cube-root form
  as ADR-0006 §1.5's merge radius, so determinism behaviour matches). Lost
  modules shrink the sphere deterministically; it never grows.
- `Body` gains no fields; `Kind::Ship` is unchanged.

## 2. Weapons

### 2.1 Phasers: hitscan ray, travel-time in the renderer only

A phaser shot is resolved at a **substep boundary** by a pure f64 swept ray
query in the `combat` module; it creates no `Body` and never enters the
contact loop:

- Query input: origin `o` (hardpoint world position =
  `hull.position + ship.frame * module.offset`), unit direction `d` from
  `ship.frame` and aim (caller-supplied f64), and `max_range`.
- Targets are enumerated deterministically in `world.bodies` index order:
  each `Kind::Ship` hull sphere (`Body.radius`, optionally widened to
  `shield_radius` if shield interception is enabled, §4.4) and each
  `Projectile` sphere. Narrow phase brackets the remaining substep chord
  using the same closest-approach quadratic as ADR-0006
  (`time_of_impact` root selection, no new math), then tests the ray against
  the swept sphere. Tie-break: smallest `s`, then lowest `BodyId`.
- A hit produces a `WeaponHit { shooter, target, point, normal, range,
  damage, facing, toi_s }` and is fed to the `DamageEvent` resolver. Damage
  applies at `t_fire` (substep boundary) for determinism and simplicity.
- The beam is drawn as a segment at the ship's current transform; the
  renderer delays the visible tip/impact flash by `travel_s = range / c`
  (presentation only, never feeds back into physics). This matches the
  requirement's "hitscan with travel-time visualisation".
- Fire rate is gated by a per-hardpoint `cooldown_s` stored in the module
  record (or a `WeaponState` map keyed by `(BodyId, ModuleId)`) and advanced
  by the substep `dt`. Cooldowns and aim are part of `CombatState` so replay
  is bitwise.

**Why not phaser bolts as projectile bodies:** a massless photon has no
defined inverse mass for ADR-0006's impulse response, and a near-c body at
`c` crosses \(3\times10^8\,\text{m}\) per 1 s substep, forcing either
tunnelling-safe sub-substep scanning for every shot or a special "no impulse"
contact path inside the frozen contact solver. A ray query is cheaper,
deterministic, snapshot-free, and uses the already-frozen closest-approach
narrow phase. Photon-body beams are deferred (§8).

### 2.2 Torpedoes: thrusting bodies with warheads

A torpedo is an ordinary `Body`:

- `Kind::Projectile` (additive `Kind` variant; exhaustive matches updated in
  the owning task). Contact rule extension to ADR-0006 §1.5: **a pair
  containing a `Projectile` never merges** — it uses the §1.4 impulse path
  instead. This is the only contact-solver change keystones need, and it keeps
  torpedoes from merging into planets/asteroids.
- Because ADR-0006 §1.2 eligibility excludes only `Ship` from merging, the
  rule becomes "merge only when neither body is `Ship` or `Projectile`".
  Torpedo vs ship therefore uses `ship_vs_body` filtering (`Kind::Projectile`
  is treated as a body class for filter lookup, or filters gain a
  `projectile` class — decision: extend `CollisionFilter` with
  `projectile_vs_body` / `projectile_vs_ship` booleans defaulting `true` and
  keep ship/body logic explicit in §2.3 of the implementation).
- A `Projectile` record holds: `shooter: Option<BodyId>`, warhead yield
  `damage`, a guidance mode (`Coast`, `Burn { accel, until_s }`,
  `Seek { target: BodyId, accel }`) and `armed_at_s`/`max_lifetime_s`.
- Guidance is evaluated once per logical substep in `BTreeMap<BodyId, _>`
  order before the integrator runs and writes `Body.external_accel`. This
  respects the frozen integrator contract (thrust is an impulse `a·dt`, zeroed
  after each step). No per-frame control.
- On any `ContactEvent` involving a torpedo body, the combat resolver:
  1. applies `DamageEvent` to the other body if it has a `ShipRecord` (or
     other damageable structure in future), using pre-impulse
     `relative_speed`/`normal` from the frozen `ContactEvent`;
  2. destroys the torpedo via `PhysicsWorld::remove(id)` and removes its
     `Projectile` record.
  Torpedo-vs-torpedo and torpedo-vs-planet contacts destroy the torpedo with
  no damage to the body (v0.3 scope; splash damage deferred).
- Torpedoes are collidable with everything allowed by the filter; for player
  safety, the shooter's own projectile filter can exclude the shooter pair via
  `CollisionFilter::excluded_pairs` for the arming delay.

Both weapon paths deliver the same `DamageEvent` shape:

```rust
#[derive(Clone, Debug, PartialEq)]
pub struct DamageEvent {
    pub target: BodyId,
    pub source: DamageSource,      // Phaser { shooter } | Warhead { body }
    pub point: Vec3d,              // barycentric f64 impact point
    pub direction: Vec3d,          // unit travel direction of the weapon
    pub raw_damage: f64,           // after weapon falloff, before shields
    pub facing: Facing,            // shield facing hit
    pub module: Option<ModuleId>,  // resolved module (phaser), or None
    pub toi_s: f64,
}
```

Phaser hits supply `point`/`module` directly from the ray/module sphere
query. Torpedo hits supply `point = ContactEvent.point` and `direction =
-normal * sign(relative velocity)`; module selection for torpedoes is
deterministic: the module whose hull-local offset is nearest to the impact
point within the hull sphere, or the `Hull` module if none is within its
radius (documented approximation — a torpedo cannot target an interior
module through the hull).

## 3. Destruction

### 3.1 The one mass-change helper (the mass-bookkeeping trap)

All module/hull destruction routes go through one `pub(crate)` helper in
`combat`:

```
apply_hull_edit(world, ship_id, |ship_record, body| { ... })
```

which, after mutating module state:

1. recomputes `body.mass = core_mass + Σ surviving dry_mass`;
2. recomputes `body.radius = cbrt(core_volume + Σ surviving volume)`;
3. recomputes `com_local`;
4. **clears `world.accel_cache`** (via ADR-0006 §1.7's `clear_accel_cache`).

Step 4 is the load-bearing trap. `AccelCache::is_valid_for` checks only
positions and softening, not masses; editing `Body.mass` with a warm cache
reuses accelerations computed from the pre-destruction mass distribution.
Replay from a snapshot taken before the kill (which has an empty cache on
load) would then diverge from the live run. Any future call site that edits
mass/radius outside this helper must also clear the cache; tests assert it.

The same helper enforces the invariant that module records are the **only**
ledger of module mass: a module's mass is subtracted once from the hull and
must never also exist as an extra gravitating `Body` unless debris spawning
explicitly accounts for it (§3.4).

Position and velocity are **not** changed by module loss: the hull keeps
flying at its pre-loss velocity, and the ejected mass is treated as leaving
with the hull's velocity. This is a documented non-conservation of linear
momentum (the ejecta carries away `m_lost * v`); if debris bodies are spawned
for a module, the rule is: spawn the debris with the hull's velocity plus a
deterministic local separation velocity, and apply the equal-and-opposite
recoil `v_hull -= (m_debris / (m_hull + m_debris)) * (v_debris - v_hull)` so
the hull+debris pair conserves momentum exactly. v0.3 ships **no** module
debris bodies by default (visual debris only, non-physical per ADR-0008), so
the hull velocity simply stays unchanged.

### 3.2 Damage routing and cascading failures

Order of resolution for each `DamageEvent` in a substep: events are sorted by
`toi_s`, then `(target BodyId, source id)`; within a ship, modules are
evaluated in ascending `ModuleId` order. No randomness in v0.3.

1. **Shield absorption** (§4): if the struck `Facing` has charge, subtract
   `raw_damage` from the facing charge up to its current value; overflow
   (`raw_damage - applied`) continues to step 2.
2. **Module/hull HP**: apply remaining damage to the resolved module
   (`ModuleRecord.hp -= dmg`), overflow to the `Hull` module when the module
   is destroyed and damage remains.
3. **Module loss**: when `hp <= 0` the module is marked destroyed and removed
   from the surviving set; `apply_hull_edit` updates mass/radius and clears
   the cache. Destroying a `Hull` module sets `destroyed = true`.
4. **Power cascades**: after all module losses in the substep, recompute the
   ship's power budget as `Σ power(outputs) + Σ power(loads)` over surviving
   modules. Modules are brought online/offline deterministically by `order`
   (ascending): reactors first, then consumers sorted by `order` — a consumer
   is `online` iff remaining power ≥ its draw. Consequences are pure functions
   of `online`: offline `Engine` reduces available `ShipIntent` thrust
   (scaled by `Σ engine capacity / design capacity`, applied in the demo/engine
   adapter, not by editing `external_accel` in physics), offline
   `ShieldEmitter` stops regeneration for its facing (§4.2), offline
   `Weapon` cannot fire. Cascades do not recurse beyond this one pass in
   v0.3 (a reactor destroyed this substep takes effect next substep so
   ordering stays a simple two-phase loop).
5. **Ship destruction**: if the `Hull` module is destroyed (or the hull goes
   below its HP floor), the ship is destroyed (§3.3).

### 3.3 Wreck behaviour

On ship destruction:

- Remove the hull `Body` from `PhysicsWorld` with `remove(id)` (cache clear,
  contact-state prune, attachment release, ADR-0006 §2.6) and drop the
  `ShipRecord`.
- Add one wreck `Body` with a fresh `BodyId` from `add`: `kind = Kind::Other`,
  name `"wreck of <name>"`, `position`/`velocity` copied bitwise from the
  dead hull, `mass = core_mass + Σ surviving module dry_mass` (i.e. the mass
  at the moment of death, not the design mass), and `radius` from the same
  volume formula. No separation velocity is invented (v0.3).
- The wreck is an ordinary body: gravity, contacts, stop/slide response and
  body-body merge all apply unchanged (ADR-0006). It carries no shields, no
  modules, no weapons and is not a valid `DamageEvent` target in v0.3
  (`CombatState.ships` has no entry). Its `BodyId` is stable and monotonic;
  `next_id` bookkeeping is ADR-0006 §1.7.
- Because the dead id is removed, active contact records for it are pruned by
  `remove`; any projectile whose `Seek` target was the dead id degrades to
  `Coast` (deterministic, evaluated in `BTreeMap` order at the next substep)
  rather than being deleted.
- Determinism: the entire sequence is order-preserving operations on
  `BTreeMap`s and `Vec` insertion order, with no RNG. Replaying from a
  snapshot before the kill reproduces the same wreck id and state.

### 3.4 What is deferred

- Multi-body debris fragmentation with momentum-conserving ejecta bodies
  (the rule exists in §3.1, the content and budget don't): deferred to v0.4.
- Module-level torque / attitude response to off-axis mass loss (`com_local`
  is tracked but unused by dynamics): deferred with attitude integration.
- Structure/station damage: the same `CombatState` shape can key `ShipRecord`
  by any `BodyId`, but v0.3 only authors ships; station combat is v0.4.

## 4. Shields

### 4.1 State

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShieldFacing {
    pub charge: f64,
    pub max_charge: f64,
    /// Effectively `regen_rate` scaled by online emitters; derived each
    /// substep, stored for HUD/diagnostics.
    pub regen_rate: f64,
    pub recharge_delay_s: f64,
    /// sim_time_s of the last hit that drained this facing, or -inf.
    pub last_hit_s: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShieldBank {
    pub facings: [ShieldFacing; 4], // Fore, Aft, Port, Starboard
    pub online: bool,
}
```

### 4.2 Charge and regeneration model

- Regeneration advances **once per logical substep** in `combat`, in `dt` of
  the physics substep, *not* per render frame: `if sim_time_s - last_hit_s >=
  recharge_delay_s { charge = min(max_charge, charge + regen_rate * dt) }`.
  This is a closed-form add (no transcendentals), deterministic under any
  time-warp and bitwise-replayable from a snapshot.
- `regen_rate` comes from surviving `ShieldEmitter` modules: one emitter per
  facing (surviving and `online`) grants that facing's design regen; more than
  one emitter on a facing caps at `max_charge`. Emitters offline/unpowered =>
  `regen_rate = 0`; existing charge is retained (no fast decay). An emitter
  destroyed means that facing regenerates only if another emitter exists on
  it; otherwise it holds its current charge and drains to zero under fire.
- No shield-hp-threshold flicker, no bleed-through regeneration delay
  per facing beyond `recharge_delay_s` (defaults in §7).
- Starting charge for content ships defaults to `max_charge`.

### 4.3 Facing selection

Facings are the four cardinal quadrants of the ship's local frame: `Fore`
(+Z), `Aft` (−Z), `Port` (−X), `Starboard` (+X). For a hit with unit travel
direction `direction` (weapon's motion direction, i.e. pointing into the
ship), transform into hull-local space `d_local = ship.frame.inverse() *
direction`; the struck facing is the axis with the largest `|d_local|`
component (if the ship is hit, the incoming direction is opposite the outward
normal of that face, so `Fore` is struck when the weapon travels toward −Z).
Ties break deterministically `Fore > Aft > Port > Starboard` (never rely on
float index order). Facing is computed from the hit direction, so it works
identically for phaser rays and torpedo contact events.

### 4.4 Interaction with contact events (v0.3 decision)

- **Shields are not colliders and do not alter contact response in v0.3.**
  The hull's collision sphere is `Body.radius`; a shielded torpedo hit still
  produces an ordinary ADR-0006 `ContactEvent` at the hull surface with the
  standard inelastic impulse, and the damage resolver reads that event's
  point, normal and pre-impulse `relative_speed` to compute `raw_damage` and
  facing. Shield absorption then happens on the `DamageEvent` (post-contact,
  same substep, before any snapshot boundary).
- **Rationale:** adding a second collider shell would need either a new
  `Collider` variant with special inverse-mass handling (a shield that
  exerts no impulse but stops bodies violates the frozen §1.4 impulse math) or
  a pre-contact interception pass that duplicates TOI logic outside
  `contact.rs`. Keeping shields on the damage side keeps the contact solver
  frozen, bitwise-replayable, and identical for shielded and unshielded ships,
  and makes the damage path shared with phasers.
- **Consequence documented:** the physical impact point is the hull surface,
  not the shield envelope, and momentum transfer from a torpedo reaches the
  hull even when shields absorb the damage. The renderer draws the shield
  flash on the shield envelope along the hull→impact→outward ray at the
  content shield radius (presentation; `ShieldBank` carries no geometry).
- **Pre-contact shield interception at shield radius** (stopping a torpedo at
  the bubble before hull contact, with optional reflected impulse) is a v0.4
  addition behind the existing `Collider` seam; it does not change the state
  model in §4.1.
- `ContactEvent`s still fire for shielded hull contacts (contact episodes are
  physics state, not damage); the demo must not spawn hull-spark visuals when
  shields absorb the hit — the HUD/damage feedback uses the resulting
  `DamageEvent`, not the raw `ContactEvent`.

## 5. State, ordering, and determinism

- All combat state lives in `CombatState` on `PhysicsWorld`,
  `#[serde(default)]`, BTree maps only. Older snapshots deserialize with no
  ships/projectiles/combat state.
- `CombatState` fields needed for replay: `next_shot_id`, every
  `ShipRecord` (frame, module hp/online, shield charge/`last_hit_s`, cooldowns),
  every `Projectile` (including `armed_at_s`, guidance, shooter) and the
  world's `Body`s (projectile/wreck bodies). Events (`ContactEvent`,
  `WeaponHit`, `DamageEvent`) are returned from the substep call, not stored;
  snapshots are only taken at substep boundaries (ADR-0007).
- Update order inside one logical substep is fixed:
  1. advance weapon/shield timers and recharge (using `sim_time_s` and `dt`);
  2. evaluate `ShipIntent`/torpedo guidance into `Body.external_accel`
     (skipped for pinned stack children as in ADR-0006);
  3. process phaser fire requests against the substep-start state, producing
     `WeaponHit`s in deterministic (shooter id, hardpoint) order;
  4. advance the world with `advance_with_contacts` (torpedo bodies included);
  5. apply `DamageEvent`s to shields/modules in deterministic order (§3.2);
  6. run the power cascade pass; destroy hulls whose `Hull` module died
     (remove + wreck add);
  7. remove torpedo bodies that hit something or expired.
- No RNG in v0.3; if dispenser spread or debris randomness is added later it
  must be a counter-keyed deterministic PRNG stored in `CombatState`.
- Every mass/radius edit clears `AccelCache` (§3.1); wrecks/removals go
  through `PhysicsWorld::remove` which clears it; projectiles added/removed
  change the body count and therefore miss the cache's length check (safe),
  but removing the last body of the list must still clear (existing `remove`
  does).

## 6. Sequencing for v0.3

`requirements.md` combat/destruction items are ticked only when their tests
and screenshots land (same policy as v0.2). Waves are additive on v0.2 APIs.

**v0.3 Wave 1 — state and weapon bodies (must land first):**

1. `combat` module in `stellar-physics`: `CombatState`, `ShipRecord`,
   `ModuleRecord`, `Projectile`, `ShieldBank`; `PhysicsWorld.combat`
   `#[serde(default)]`; `apply_hull_edit` mass/radius helper that clears
   `AccelCache`; `Kind::Projectile` + "projectiles never merge" contact rule.
2. Snapshot extension: `CombatState` round-trips in the ADR-0007 envelope;
   replay from a snapshot before/after module loss is bitwise identical
   (proves the cache-clear trap); older snapshots still load.
3. Torpedo bodies: guidance via `external_accel`, contact -> `DamageEvent`,
   removal; phaser hitscan ray + module hit resolution.
4. Headless tests: `torpedo_hits_hull_through_contact_solver`,
   `projectile_never_merges`, `module_loss_updates_mass_radius_and_clears_cache`,
   `combat_snapshot_replay_bitwise`, `phaser_ray_hits_nearest_body_deterministically`,
   `warp_invariance_of_combat_replay` (same inputs at warp 1 vs warp 100
   produce the same substep-state sequence).

**v0.3 Wave 2 — shields and destruction:**

5. Shield facing selection, recharge, power cascade, module death cascade,
   hull death -> wreck body replacement.
6. Tests: `shield_absorbs_before_hull_damage`,
   `shield_facing_from_direction_is_deterministic`,
   `shield_regen_only_after_delay_and_online_emitter`,
   `power_cascade_order_is_deterministic`,
   `hull_destroyed_becomes_single_wreck_preserving_ids`,
   `wreck_contacts_and_merge_unchanged`.
7. Demo/engine adapter: hardpoint fire input through `ShipIntent`, HUD
   shield/health readout, combat screenshot scenarios (`combat`, `shield-hit`,
   `wreck`), perf pass against ADR-0008 budgets (projectile count capped in
   content).

**Deferred to v0.4+ (explicitly not required for v0.3):**

- Module debris bodies with momentum-conserving ejecta; multi-piece wreck
  fragmentation.
- Shield envelope as a physics collider / pre-contact interception at shield
  radius; shield-reflection impulse.
- Photon-body beams; continuous/6-facing shields; per-module directional
  armor.
- Attitude dynamics/torque from off-axis hits and `com_local`-driven rotation;
  `Body.attitude`.
- Station/structure combat using the same `ShipRecord` shape.
- Hit prediction/lag compensation and server-side damage authority wiring
  (ADR-0009); v0.3 runs combat on the same deterministic kernel as docking.

## 7. Parameter defaults (reconcile with `docs/research/ship-modules.md`)

All values are content/config fields, not hard-coded; defaults chosen to match
v0.2 docking thresholds and the pocket-system scale:

| Parameter | Default | Note |
|---|---|---|
| Shield facings | 4 (Fore/Aft/Port/Starboard) | discrete dominant-axis |
| Shield `max_charge` | 1000 (content units) | per facing, per design |
| Shield `recharge_delay_s` | 3.0 s | after last hit on that facing |
| Shield regen per emitter | 50/s | scaled by online emitters |
| Phaser `max_range` | 1e7 m | pocket system engagement range |
| Phaser damage/cooldown | content | e.g. 25/shot, 0.2 s cooldown |
| Torpedo `dry_mass` / launch velocity | content | body must have finite mass > 0 |
| Torpedo `max_lifetime_s` | 60 s | self-remove then |
| Module `hp` | content | `Hull` is the only mandatory module |
| Module mass/density | content | volume = mass / density; radius input |

The research brief is expected to supply subsystem catalogue numbers; if it
disagrees, update this table and the tests' tolerance constants rather than
the decisions in §1–§6.

## 8. Alternatives rejected

1. **Modules as child bodies under an `Attachment`** — rejected in §1.2:
   pinned children are contact-invisible, need per-module ports/records,
   and split or double-count mass.
2. **Giving `Body` a module/health/shield field** — rejected: `Body` serde and
   struct-literal compatibility are frozen (PLAN §5.3); per-ship state lives in
   `CombatState` keyed by `BodyId`, mirroring `ContactState`/`AttachmentState`.
3. **Per-module collider bodies added to the all-pairs contact scan** —
   rejected: O(N²) grows with modules, and pinned/attached modules would still
   be filtered; module selection from the hull hit is cheaper and allows
   ellipsoid/box module shapes later in a dedicated query.
4. **Phaser bolts as near-c projectile bodies** — rejected in §2.1: no
   defined inverse mass for impulse response, and per-shot sub-substep
   scanning or a special no-impulse contact path.
5. **Shields as an extra collider shell stopping torpedoes at the bubble in
   v0.3** — rejected in §4.4: requires duplicating TOI outside `contact.rs`
   or a special impulse-less body that violates the frozen §1.4 math; revisit
   in v0.4 behind the `Collider` seam.
6. **Randomised module hit / cascades** — rejected: v0.3 is deterministic
   same-binary replay; any randomness must be a stored counter-keyed PRNG.
7. **Updating `Body.position` to the new centre of mass after module loss**
   — rejected: teleports the ship, injects fake velocity, and breaks continuity
   tests; the hull origin stays fixed and `com_local` is tracked separately.
8. **Direct `body.mass = ...` edits in gameplay code** — rejected: stale
   `AccelCache` accelerations diverge from snapshot replay; the
   `apply_hull_edit` helper is the single mutation point.

## 9. Consequences

- **Positive:** combat reuses the frozen contact solver, snapshot envelope and
  filter/remove/merge contracts; no changes to `Body`, `StepConfig` or the
  contact impulse math (except the "projectiles never merge" predicate);
  modules are cheap content data with exact mass/radius bookkeeping; phasers
  and shields add no bodies; replay determinism is preserved and testable.
- **Costs/risks:** module hit geometry is approximate (hull-sphere impact
  point → nearest module; phaser ray → module spheres) and interior modules
  are not individually targetable by torpedoes; shields do not stop torpedoes
  physically before the hull surface; mass loss without debris bodies does not
  conserve linear momentum (documented, ejecta rule reserved for debris);
  `AccelCache` must be cleared on every mass/radius edit and the replay test
  is the guard; `Kind::Projectile` and its contact/filter predicate are a
  small additive touch to `lib.rs`/`contact.rs` types owned by W1.1.
- **First thing to implement:** `CombatState` + `apply_hull_edit` + the
  snapshot replay test before any weapon/damage content, so the mass ledger
  and cache-invalidation trap are proven fixed before gameplay depends on it.
