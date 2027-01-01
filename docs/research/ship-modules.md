# Ship Combat: Modular, Destructible Ships — Research & Specification

**Status:** Research brief / design recommendation. No engine code yet.
**Scope:** The `requirements.md` item *"Ship combat (shields, phasers, torpedoes,
destructible ships (I will provide ships are modules that can be destroyed))"*.
**Decision needed from implementer:** adopt §2's module model and §6's
architecture seam, and freeze them in a new ADR (proposed ADR-0010) before
implementation. PLAN-v0.2 explicitly defers destruction to v0.3; this doc is
the v0.3 input for that work.
**Inputs read:** `requirements.md`, `docs/PLAN-v0.2.md`, `docs/adr/0006-contacts-and-attachments.md`,
`docs/architecture.md`, `crates/stellar-demo/src/main.rs` (ship handling),
`crates/stellar-physics/src/{body,world,collision,contact,force,integrator}.rs`,
`crates/stellar-demo/src/{system,station,intent}.rs`,
`crates/stellar-engine/src/{lib,snapshot,render/body_render}.rs`,
`docs/assets.md`, and the vendored GLB node inventories (inspected directly).

## 0. Recommendation (TL;DR)

1. **One `Body` per ship. Modules are not bodies.** The hull `Body`
   (`Kind::Ship`) remains the sole gravitational and contact body. Modules
   (engine, shield generator, phaser banks, torpedo launchers, …) are
   f64 *sidecar state* keyed by hull `BodyId`, stored in `stellar-physics`
   as `ShipState` on `PhysicsWorld` (the same additive `#[serde(default)]`
   pattern ADR-0006 used for `ContactState`/`AttachmentState`). Making
   modules child bodies is rejected in §6.1 — they would double-count mass,
   be contact-excluded as pinned children, and have no attitude to hang a
   local frame on.
2. **Damage is local-frame, f64, and event-driven.** A hit is a barycentric
   point + normal + damage packet. It is attributed to the module whose hit
   sphere the shot/contact first touched, in hull-local coordinates
   (`module_world = hull_pos + R(attitude) · local_offset`). Shields absorb
   first by facing sector, then armour, then module structural HP (§3–§4).
3. **Phasers are travel-time beam events, not bodies and not hitscan.**
   A shot is a record (muzzle, direction, speed, damage) advanced through
   the existing swept-TOI quadratic against module hit spheres. Beam speed
   is a tuning parameter: at `c` it degenerates to hitscan automatically
   (flight time ≪ the 1 s substep); at pocket-combat speeds it is visibly
   dodgeable and lead-able (§5.1).
4. **Torpedoes are real `Body`s.** Thrust and steering go through
   `external_accel` exactly like ship thrust, guidance is proportional
   navigation, and detonation is a contact event. A warhead sidecar keyed
   by `BodyId` carries fuse/arm/guidance state (§5.2, §6.3).
5. **The missing prerequisite is f64 attitude.** `Body` has no orientation
   and the demo's `ShipControl::orientation` is an f32 `Quat` integrated
   per frame. Combat needs an authoritative f64 `Quatd` + angular velocity
   per hull (§6.4). Everything else in this doc hangs off that.

---

## 1. Current state (what exists, what is missing)

| Capability | Status today |
|---|---|
| Ship | One `Body`, `Kind::Ship`, mass 1.5e9 kg, radius 20 m (`system.rs`). Attitude is demo-side f32 `ShipControl::orientation`; thrust is `external_accel` (`THRUST = 3000 m/s²`). No health, no modules, no weapons. |
| Collision | Swept sphere TOI (`time_of_impact`, `collision.rs`), advance-to-TOI contacts with inelastic impulse / body-body merge (`contact.rs`, ADR-0006, Wave 1 landed). Ship impact currently respawns (`respawn_on_impact`) — still in the committed `main.rs`; the contact step it should call exists. |
| Attachments | ADR-0006 §2 design; `PhysicsWorld::attachments` is still an empty placeholder in `world.rs`. Docking pinning is the only precedent for "child follows carrier" — and, as §6.1 argues, the wrong tool for modules. |
| Rendering | `BodyRenderPlugin` spawns one visual per `Body`; the flagship GLB is attached as a child of the ship visual (`attach_ship_model`, child scale 0.0245, ~30 m). Helper nodes (`Collision_*`, `Trigger_*`, `*_Light_Unsafe`) are hidden at spawn. No per-module visuals, no shield/beam rendering. |
| Content | `common_resolve.glb` (310 nodes) already contains `Turret_01`–`Turret_10`, `MainEngines`, `PortsAndShieldNodes`, `WeaponMounts`, `FTLCore`, and 64 `Collision_*` helpers; `good_errand.glb` has engines but no turrets. Manifest also lists `effects/{beam,shield,torpedo}.glb` and `damage/common_resolve_{damaged,wreck}.glb` (not yet vendored). Licence status is **UNKNOWN** (`docs/assets.md`) — no redistribution until confirmed. |
| Persistence | Versioned `Snapshot` envelope + `SnapshotSection` trait (`snapshot.rs`, ADR-0007). Combat state should ride either a `PhysicsWorld` field or a `"combat"` section (§8). |
| Input | `ShipIntent` seam exists (untracked `intent.rs`): producers write, one consumer applies. Weapon fire fits the same pattern (§7). |

**Gaps that block combat:** f64 attitude (§6.4); a `Kind::Torpedo` /
filter rules for weapon bodies (§6.3); a contact outcome for torpedoes
that is neither merge nor impulse (§6.3); module hit spheres and
damage state (this doc); AI fire control (this doc, §7).

---

## 2. Module model

### 2.1 Module kinds (v0.3 first slice)

| Kind | Function | Destroyed ⇒ |
|---|---|---|
| `Hull` (exactly one, the core) | Structural HP; mass carrier; ship dies at 0 (§3.4). | Ship destroyed. |
| `Engine` | Thrust fraction (e.g. 1.0 of ship thrust per main engine; multiple engines sum, capped). | Thrust scaled down / zero. No drag is ever introduced — the ship coasts (invariants). |
| `ShieldGenerator` | Shield capacity + recharge rate (§4). Multiple generators sum. | Shield pool stops regenerating; existing shield drains on hits. |
| `PhaserBank` | One turret: mount offset/frame, yaw/pitch arc, traverse rate, range, beam speed, damage, cooldown, heat. | Bank offline; other banks unaffected. |
| `TorpedoLauncher` | Tubes (parallel reloads), ammo, fire arc/range, guidance class. | Launcher offline. |
| `Reactor` *(optional, recommended)* | Power budget (§4.3). | Power 0: shields drop, weapons offline, thrust 0. |
| `Sensors` *(optional)* | AI detection range / target quality (§7). | AI blind beyond short range; player scan degraded. |
| `Bridge` *(optional)* | AI command. | AI ship stops manoeuvring/firing (disabled, not destroyed). |

The four kinds named in `requirements.md` are the mandatory set. The
optional three exist because "engine destroyed ⇒ coasts" and "shield
generator destroyed ⇒ shield falls" need somewhere for power and
command to live; they are cheap to add once the state machine exists.
Handheld phasers / EVA weapons are a separate requirement item and are
out of scope here.

### 2.2 Layout: hull-local f64, authored per ship class

A ship class is **data**, not code: hull mass/radius, module list, and
for each module a local `offset: Vec3d` (metres, hull frame; hull
forward = +Z, matching the GLB and thrust convention) and a local
`frame: Quatd`, plus a hit-sphere `radius: f64`. HP, armour, and weapon
stats live in the same spec. The engine builds a loader from this spec;
the user supplies the models and the layout (§9).

Module world state is always *derived*, never stored:

```
x_module = hull.position + R(attitude) * module.offset
v_module = hull.velocity + omega x (R(attitude) * module.offset)
```

exactly the `port_state` pattern from ADR-0006 §2.1, with the carrier
rotation `R` now real instead of identity. Rendering converts the
derived f64 position through `FrameOrigin::to_local` only — never the
reverse.

### 2.3 State shape (sketch, physics-owned)

```rust
// stellar-physics::ship (proposed, pure f64 + serde, no Bevy)
pub struct ShipState {
    pub hull: BodyId,
    pub attitude: Quatd,          // f64 authority; demo f32 Quat becomes a view
    pub angular_velocity: Vec3d,  // rad/s, hull frame
    pub modules: BTreeMap<ModuleId, ModuleState>, // BTree: deterministic order
    pub shields: ShieldState,     // per-sector pools, §4
    pub pending: Vec<PendingEvent>, // delayed cascades/explosions, sim-time stamped
    pub ai_rng: u64,              // xorshift state, only if AI needs jitter
}

pub struct ModuleState {
    pub def: ModuleDef,           // kind, local offset/frame, hit radius, max hp
    pub hp: f64,                  // structural HP after armour
    pub armour: f64,              // remaining armour layer (§3.2)
    pub online: bool,
    // weapon runtime (only meaningful for PhaserBank/TorpedoLauncher):
    pub cooldown_s: f64, pub heat: f64, pub ammo: u32, pub turret_yaw_pitch: (f64, f64),
}
```

`ShipState` lives in `PhysicsWorld.ships: BTreeMap<BodyId, ShipState>`
with `#[serde(default)]`, mirroring `contact_state`/`attachments`.
Rationale over an engine-side resource: damage must be deterministic
under the authoritative-server model (ADR-0009), replayable from
snapshots (ADR-0007), and visible to the contact loop. An engine-side
`CombatState` resource is the acceptable fallback if the physics
crate's owner prefers zero schema change — but then torpedo detonation
(§6.3) and contact-damage attribution still need a physics hook, so
the schema change is deferred, not avoided.

Destroyed modules are **not** removed from the map (their `online`
flag and zero HP are the state; HUD/AI need to know *what* died).
Only the hull body is removed on ship destruction (§3.4).

### 2.4 How a module gets hit

Every weapon/contact hit resolves to a *hit packet*:

```rust
pub struct HitPacket { pub point: Vec3d, pub normal: Vec3d, // barycentric, f64
    pub damage: f64, pub damage_type: DamageType, pub source: BodyId, pub sim_time_s: f64 }
```

Attribution: transform the hit point into hull frame,
`p_local = R⁻¹ · (point − hull.position)`; the hit module is the one
whose hit sphere contains `p_local` with the smallest penetration /
greatest depth (ties → lowest `ModuleId`). If no module sphere
contains it, the hit lands on the hull. This is deliberately
sphere-based: the `Collider` enum seam in `contact.rs` is sphere-only
in v0.2, and module spheres are the same approximation at ship scale.
When `Collider::Convex`/`Mesh` lands (ADR-0006 §1.1), module hit
tests upgrade in one place.

Content shortcut: the flagship's 64 `Collision_*` nodes already carry
approximate proxy geometry. A loader may derive initial hit-sphere
centres/radii from those nodes' world AABBs at load time, then let the
layout spec override them. They are *hit-test* geometry only — never
rendered (already hidden) and never `PhysicsWorld` colliders.

---

## 3. Damage model

### 3.1 Pipeline

```
HitPacket → shield sector (§4) → armour layer → structural HP → cascade checks
```

Shield absorbs first. What remains hits the module's armour layer;
armour absorbs a type-dependent fraction and depletes; structural HP
takes the rest. Module destroyed (`hp <= 0`) ⇒ `online = false`
immediately, then cascades (§3.3). All numbers are f64 in `ShipState`;
no damage is ever computed from render state.

### 3.2 Damage types

| Type | Shield absorption | Armour | Notes |
|---|---|---|---|
| `Energy` (phasers) | High (e.g. 0.85) | Low resistance | Primary anti-ship damage; bypasses nothing. |
| `Kinetic` (ramming, debris) | Low (e.g. 0.3) — shields are hard, not invulnerable | High resistance | From `ContactEvent.relative_speed` / normal impulse. |
| `Explosive` (torpedoes) | Medium (e.g. 0.5) + shield-piercing fraction | Medium | AoE splash (§5.2); piercing fraction skips shields. |

Defaults are tuning starting points for the user to approve, not
physics claims. Type resistance is per-`ModuleDef` (e.g. engines are
armour-thin, shield generators are not).

### 3.3 Propagation / cascades

Direct damage is only half the model; the rest is *neighbour and
system* propagation, all deterministic and queued by sim time:

1. **Splash:** explosive hits damage every module whose hit sphere
   intersects the blast radius, scaled by falloff
   (`1 − dist/radius`, clamped ≥ 0). Phaser hits never splash.
2. **Adjacency overload:** when a module is destroyed, adjacent
   modules (distance between hit-sphere centres < sum of radii × 1.5)
   take a fixed overload fraction of their max HP. This is what makes
   a torpedo into an engine also threaten the shield generator.
3. **Delayed chain reactions:** destroying a `Reactor` or `Engine`
   queues a `PendingEvent { at_sim_time_s, … }` (1–3 s delay) that
   re-damages neighbours — a second, deterministic wave. Queued
   events are part of `ShipState`, so snapshots mid-chain replay
   identically. No timers in wall-clock time, ever.
4. **System effects** are derived, not stored: thrust fraction =
   Σ surviving engine fractions; shield recharge = Σ surviving
   generator rates; weapon availability = module online + power +
   cooldown. Derived values recompute on read, so they can never
   disagree with module HP.

This follows the pattern in modular-combat games where a module at
0 HP simply stops working and the ship degrades part by part, with a
core module whose loss disables the ship [1][2]. The difference from
those games is that propagation here is explicit (splash, adjacency,
delayed chains) rather than emergent from a room grid — ships are
not grids, they are named modules with authored offsets.

### 3.4 Hull destruction and debris

Hull HP 0 ⇒ destruction sequence:

1. Emit `ShipDestroyed { hull, sim_time_s }` (HUD, AI retargeting, scoring).
2. `world.remove(hull)` (existing API; prunes contacts/attachments).
3. Spawn debris `Body`s (`Kind::Asteroid` initially — a dedicated
   `Kind::Debris` is a one-line enum addition if wanted) whose
   **masses sum to the hull mass** and whose velocities are the hull
   velocity plus deterministic, seeded offsets; radius from mass
   fraction. Momentum is conserved to the same standard as
   `world.merge` (ADR-0006 §1.5) — destruction is the inverse of a
   merge, not a free-body spawn.
4. Deleting the `ShipState` entry. Visuals despawn via the existing
   `reconcile_body_visuals` path.

*Disabled* (bridge or reactor destroyed, hull intact) is a distinct
state from *destroyed*: the ship coasts, shields fall, and the player
may recover or the demo may respawn (demo policy, as today — the
engine reports the state, it does not decide).

### 3.5 Ramming / contact damage

`ContactEvent` already carries `point`, `normal`, `relative_speed`,
and pre-impact `normal_speed`. Combat translates ship-involved
contact events into `HitPacket`s with kinetic damage
`∝ reduced_mass · normal_speed²`, attributed by §2.4. The physics
impulse itself (stop/slide, ADR-0006 §1.4) is unchanged — damage is a
consequence layered on the event, never a second response. This is
the seam ADR-0006 §6 already reserved ("a future policy can intercept
… events and spawn fragments"). A ship–ship contact with
`ship_vs_ship = true` (default is `false`, single-ship v0.2) damages
both hulls by their respective hit packets.

---

## 4. Shield model

### 4.1 Sectored pool

One ship-wide pool is simpler but makes facing irrelevant and lets a
rear-mounted engine soak damage meant for a forward shield generator.
The spec therefore uses **facing sectors**: 6 sectors (fore, aft,
port, starboard, dorsal, ventral) derived from the hit direction in
hull frame — sector = axis with the largest `|dot(hit_dir_local,
axis)|`. Each sector has capacity and current charge. A single
`shield.glb` bubble visual suffices initially; per-sector opacity is
a later visual polish.

### 4.2 Recharge and generator dependence

- Each sector recharges at `regen_rate` (Σ surviving `ShieldGenerator`
  modules, capped) after a `regen_delay` (e.g. 3 s) since its last hit.
- A sector at 0 charge is *down*; it regenerates from 0 at the same
  rate (no "must be at max before regen" trap).
- Destroying all shield generators ⇒ recharge rate 0; remaining
  charge still absorbs hits until depleted. Destroying one of several
  reduces the rate proportionally.
- Shield hits also tick a small amount of damage onto the shield
  generator module itself (e.g. 2% of absorbed energy) — shields are
  not a free infinite sink, and a focused phaser can eventually kill
  the generator through its own shield.
- Kinetic hits bypass most of the shield (§3.2) and explosive hits
  have a piercing fraction that goes straight to the module — torpedoes
  remain the answer to shielded ships.

### 4.3 Power budget

A simple scalar, computed on read: `power_available = reactor_output`
(1.0 if no reactor module exists, for small craft). Draw order:
shields (fixed base draw), then weapons, then thrust. If
`power_available < 1.0` (reactor damaged), thrust and weapon damage
scale by it and recharge slows proportionally. The v0.3 slice may
ship with power as a *derived gate* (reactor dead ⇒ everything off)
and defer fractional allocation; the field and the gate are the seam.

---

## 5. Weapon systems

### 5.1 Phasers: travel-time beams

**Not hitscan, not bodies.** A firing bank creates a `BeamShot` in
combat state:

```rust
pub struct BeamShot { pub id: ShotId, pub source: BodyId, pub bank: ModuleId,
    pub origin: Vec3d,          // muzzle world position, f64, at fire time
    pub dir: Vec3d,             // unit, f64
    pub speed: f64,             // m/s, config
    pub damage: f64, pub damage_type: DamageType,
    pub range: f64,             // max travel distance
    pub fired_at_s: f64, pub travel_s: f64, } // distance covered so far
```

Each physics substep, advance every live shot along its chord and
run the **existing** `time_of_impact` quadratic against each candidate
ship's *module hit spheres* (and hull sphere as fallback), using the
hull's chord `p0 → p1` from the substep's trial integration — the same
gravity-shaped chord the contact loop already uses (§6.2). Earliest
TOI wins across all candidate ships; the shot is consumed at the hit
point and a `HitPacket` is generated. If the shot's remaining range
expires first, it dies (rendered as a fading beam end). This is
exactly the multi-target generalisation of `collision.rs` §4.3
(event queue, earliest first, re-query after resolution), applied to
beams instead of bodies.

**Why not hitscan:** with a 1 s substep, hitscan and finite-speed
beams are indistinguishable *only if* beam speed ≥ ~10⁶ m/s. On-screen
phaser beams in Star Trek have visibly travelled for decades (the
"slow laser" presentation, whether by design or accident) [3][4], and
a dodgeable, lead-able beam is what makes phasers distinct from
torpedoes. So `speed` is a first-class tuning knob with a proposed
default of **5,000 m/s** (100 m ≈ 20 ms of flight at close range —
visible, dodgeable at long range, still faster than any ship in the
pocket system). Setting `speed = C` recovers hitscan semantics for
free: flight time ≪ substep, resolved on the next boundary, order
preserved by fire sequence. The model does not need to change either
way.

**Fire control per bank:** mount arc (yaw/pitch limits about the
bank's local frame), traverse rate (rad/s), range, cooldown, heat
(continuous fire builds heat; overheat ⇒ forced cooldown). The
muzzle direction is the bank's *current* aim, not the hull forward.
Lead prediction (§7) computes the intercept aim point; the bank
turns toward it at traverse rate and fires when the aim error is
within tolerance. A bank that cannot track (target outside arc)
does not fire — AI and player both get this behaviour.

**Effects:** beam rendering is presentation only: a cylinder/line
from muzzle to impact point (or range end), converted through
`FrameOrigin`, with the `beam.glb` effect if the user provides it.
Beam damage is applied at TOI substep, not at fire time — a target
that manoeuvres out of the beam's line after firing but before
arrival takes no damage. This is the entire point of travel time.

### 5.2 Torpedoes: n-body bodies with thrust and warhead

A torpedo is a real `Body` spawned by `world.add` at the launcher's
world position with the ship's velocity plus a small separation
velocity along the launcher axis. Its warhead state lives in a
sidecar keyed by `BodyId`:

```rust
pub struct TorpedoState { pub owner: BodyId, pub launcher: ModuleId,
    pub target: Option<BodyId>,        // AI-selected or player-locked
    pub guidance: GuidanceMode,        // Dumbfire | ProportionalNav | Homing
    pub burn_s: f64, pub max_speed: f64, pub thrust: f64, // m/s^2, via external_accel
    pub turn_rate: f64,                // rad/s
    pub arm_delay_s: f64, pub ttl_s: f64, pub warhead: WarheadDef,
    pub fired_at_s: f64 }
```

- **Propulsion:** each substep the torpedo's `external_accel` is set
  along its current velocity direction (burn programme) plus a
  steering component perpendicular to velocity, capped by `turn_rate`.
  The Yoshida integrator consumes it exactly like ship thrust; gravity
  (including planetary gravity — torpedoes *feel* the n-body field,
  which is what makes them interesting near planets) comes free.
  `max_speed` is a burn cutoff (stop accelerating), never a clamp —
  the no-speed-limit invariant is about the integrator, and a torpedo
  that coasts above its burn speed is correct physics.
- **Guidance:** default **proportional navigation** (commanded turn
  ∝ line-of-sight rate), falling back to pure pursuit at terminal
  range or when the target is lost. This matches the standard
  game-simulation practice of comparing naive pursuit against
  leading/proportional guidance and finding leading essential against
  manoeuvring targets [5]. Dumbfire is a distinct mode (no steering,
  for player skill shots). Seekers: `Passive` (locked at launch, uses
  last known position if the target goes dark) and `Active` (re-acquires
  within terminal range, can retarget) — modelled after the
  passive/active sonar distinction in naval torpedo sims [6], with
  "darkness" replaced by the sensor model (§7). Countermeasures
  (chaff/flare) are a hook, not v0.3 scope.
- **Fuse:** contact fuse via the contact loop (torpedo vs hull/planet
  contact ⇒ detonate, §6.3), proximity fuse (detonate within
  `fuse_radius` of a hull, evaluated on the same chord TOI as phasers),
  arm delay (no detonation before `arm_delay_s`, so a torpedo can't
  kill its own launcher), TTL self-destruct.
- **Warhead:** on detonation, an explosive `HitPacket` at the contact/
  proximity point with AoE splash (§3.3), plus a kinetic impulse on
  the target hull (`Δv = impulse / hull_mass`, applied once, as an
  external impulse between substeps — documented, not hidden inside
  `external_accel`). Warhead damage is computed against the *module*
  at the hit point, not hull HP directly.
- **Mass:** ~10³ kg — negligible as a gravity source against ≥10⁹ kg
  bodies, but the force loop includes it like everything else (no
  special case). Radius ~1 m. Torpedo–torpedo collisions are disabled
  (filter, §6.3); torpedoes never merge with anything (§6.3).

---

## 6. Mapping onto the existing architecture

### 6.1 Modules as child bodies — rejected

The tempting design ("modules are child bodies attached to the hull")
fails on every existing seam:

1. **Mass double-counting.** `compute_accelerations` sums every body.
   If the hull keeps its mass *and* modules carry mass, gravity is
   wrong by the module total. If the hull's mass is split among
   modules, the hull has no gravitational identity and every
   existing system (orbit prediction, `centre_of_mass`, snapshot
   invariants) breaks.
2. **Pinned children are contact-excluded.** ADR-0006 §2.4/§2.6:
   attached children are excluded from force accumulation,
   integration, *and contacts* — "the child is shielded". Modules
   pinned to a hull would be unhittable, which is the opposite of
   the requirement.
3. **No attitude.** `Body` carries no orientation or angular velocity,
   so child bodies could not be held in a hull frame at all; each
   would tumble independently under gravity. The docking attachment
   works precisely because it *projects* the child from the carrier
   each substep — i.e. it is already a sidecar with extra steps.
4. **Cost and churn.** 10–20 extra bodies per ship in the O(N²)
   gravity loop, plus a `BodyId` removal/merge event per destroyed
   module (snapshot and HUD references churn).

`Attachment` is for docking a whole vessel to a station. Modules are
internal structure. The sidecar model (§2.3) gives the same
"follows the hull" behaviour without any of the four problems.

### 6.2 What the contact/collision layer already gives combat

- **TOI quadratic** (`time_of_impact`, q-form, speed-invariant):
  reused for phaser beams vs module spheres and torpedo proximity
  fuses. No new narrow phase.
- **`advance_with_contacts` + `ContactEvent`:** ship ramming damage,
  torpedo contact detonation, and hull-vs-hull combat all consume
  the same event stream. `max_contacts_per_substep` already bounds
  the loop.
- **`Collider`/`toi_colliders` seam:** module hit spheres are
  `Collider::Sphere` values; a future convex/mesh collider upgrades
  module hit tests without touching weapon code.
- **Chord discipline:** weapon TOI uses the trial-integration chord
  exactly as the contact loop does, so gravity-curved beam/torpedo
  paths are consistent with the physics that produced them, and the
  sagitta bound in ADR-0006 §1.3 applies unchanged.

### 6.3 Filters and torpedo contact policy — required physics changes

`CollisionFilter` is kind-based (`ship_vs_body`, `ship_vs_ship`,
`body_vs_body`) and `resolve_hit` merges any non-ship pair when
`body_body_merge` is on. Torpedoes break both assumptions, so:

1. Add `Kind::Torpedo` (additive enum variant; audit exhaustive
   `match`es in `body_render.rs`/`system.rs` — all currently go
   through helper functions, so this is a small, contained change).
2. Extend `CollisionFilter` with `torpedo_vs_ship`, `torpedo_vs_body`,
   `torpedo_vs_torpedo` (default: true, true, false), following the
   ADR-0006 §1.1 precedent that filters are per-call data, never a
   `Body` field.
3. In `resolve_hit`, a pair involving `Kind::Torpedo` must emit a new
   `ContactOutcome::WeaponHit` (carrying the same point/normal/speed
   data) and **neither merge nor impulse** — the combat layer
   detonates the torpedo (removing its body) and applies the warhead.
   Without this, a torpedo hitting a planet would merge into it
   (absorbing its mass into the planet and vanishing silently) — the
   single most likely v0.3 bug, so it is called out here.

### 6.4 The attitude prerequisite

Combat geometry needs `attitude: Quatd` + `angular_velocity: Vec3d`
per hull, in f64, authoritative. Two homes are possible:

- **(Preferred) `ShipState`** (§2.3): attitude lives with the module
  state it serves; `Body` is untouched, no serde breakage, and the
  demo's f32 `ShipControl::orientation` becomes a presentation/intent
  adapter that writes f64 intent into `ShipState`. Angular velocity
  is derived from the intent's `attitude_rate` (`ShipIntent` already
  carries `Vec3` rates) — kinematic attitude, exactly as today, just
  in f64 and in physics state.
- **Alternative:** add `attitude`/`angular_velocity` to `Body` as
  `#[serde(default)]` fields. This breaks the `Body` struct-literal
  contract (ADR-0006 §2.1 already declined it for ports) and drags
  attitude into every body, including stars. Not recommended.

Until this lands, phaser arcs, module world positions, and shield
sectors are all undefined. It is a small change (one state type, one
intent write) but it gates everything else in §5–§7.

### 6.5 What stays where (crate boundaries)

| Concern | Crate |
|---|---|
| `ShipState`, module defs, shield/damage/power derivation, `BeamShot`, `TorpedoState`, guidance math, hit attribution | `stellar-physics` (new `ship.rs` / `combat.rs`, pure f64 + serde) |
| Bevy plugin: module/shield/beam/torpedo visuals, HUD, AI fire-control *intent* production | `stellar-engine` (new `combat.rs`, reading `PhysicsState` only) |
| Ship class specs (JSON/TOML), GLB node → module mapping, player weapon keys, AI personalities, balance tuning | `stellar-demo` (content, like `system.rs`/`station.rs`) |

The engine never depends on the demo; the physics kernel stays
Bevy-free. All of it is consistent with PLAN-v0.2 §5's frozen
contracts — no change to `StepConfig`, the integrator, `FrameOrigin`,
or the lighting presets.

---

## 7. AI targeting hooks

AI does not write physics state. It writes the same `ShipIntent`-style
intent the player produces, plus weapon intents, and the combat layer
executes them. Hooks (all pure functions over `PhysicsWorld` + `ShipState`,
deterministic, `BTreeMap` order only):

```rust
pub fn select_target(world, shooter, sensors) -> Option<BodyId>
    // range (sensor HP), line-of-sight arc, threat priority (nearest / most damaging)
pub fn compute_lead(shooter_muzzle, beam_speed, target_pos, target_vel) -> Option<Vec3d>
    // intercept: solve |t_pos + v t - (muzzle + d * speed * t)| = 0 for the aim dir
pub fn select_weapon(ship, target, lead) -> Option<FireOrder>
    // phaser if in arc/range and heat/cooldown OK; torpedo if target shielded / exposed module
pub fn exposed_module(ship, target) -> Option<ModuleId>
    // weakest sector / most valuable exposed module (shield gen, engines)
pub fn should_fire(ship, order) -> bool   // arc, range, cooldown, heat, power, shield state
```

Player input feeds the same `FireOrder` path (click/key → bank or
launcher + aim from mouse), so AI and player weapons share one
fire-control implementation. Torpedo AI: pick target, pick guidance
mode by range, launch with a lead aim, then let §5.2 guidance fly.
Phaser AI: compute lead, slew turret at traverse rate, fire on
alignment. Evasion is ordinary thrust intent (weave at low thrust,
break orbit) — no special AI physics. A destroyed `Bridge` disables
all of this; a destroyed `Sensors` module halves detection range
and forces passive-only torpedo guidance.

Determinism: decisions are taken at the physics substep boundary
(not per rendered frame), use no wall-clock time, and any jitter
draws from `ShipState.ai_rng`. Warp only increases substeps per
frame; AI behaviour per sim second is warp-invariant.

---

## 8. Persistence, determinism, performance

- **Snapshot:** `PhysicsWorld.ships` (modules, shields, attitude,
  `BeamShot`s in flight, torpedo warhead states, pending cascades,
  AI RNG) serialises with the world through the existing
  `float_roundtrip` JSON path (ADR-0007). Capture remains
  substep-boundary-only. Beam shots and torpedoes in flight must be
  restored exactly — a torpedo mid-burn is just a `Body` plus its
  `TorpedoState` entry, both already serialisable shapes.
- **Determinism:** no `HashMap` iteration in any combat path
  (`BTreeMap` keyed by `BodyId`/`ModuleId`/`ShotId`), no frame-rate
  dependence, no `rand` (seeded xorshift in state, as `system.rs`
  already does), fixed event ordering by (sim time, id).
- **Performance:** beam TOI is O(shots × ships × modules) — tens of
  operations per shot at pocket-combat scale. Torpedoes add O(N)
  gravity pairs each (negligible while torpedo count is < ~50).
  The all-pairs contact scan is already O(N²) over ~254 bodies;
  combat does not change that asymptotic. Weapons are only simulated
  at warp 1 in practice (fire commands are per-frame intent), but
  in-flight beams/torpedoes continue deterministically at any warp.
- **Networking (ADR-0009):** fire orders are inputs (like thrust),
  damage is server-authoritative state. This design needs no
  prediction for beams/torpedoes in the interpolation-only v0.3
  model; the server steps combat state and clients interpolate
  visuals.

---

## 9. What the user provides vs what the engine builds

### User provides

| Item | Why |
|---|---|
| Ship models (GLB): hull + modules as named nodes | The engine cannot invent art. The flagship already has `Turret_*`, `MainEngines`, `PortsAndShieldNodes`; small craft need at least hull + engine nodes. |
| Module layout intent per ship class: which node is which module, hit-sphere overrides | Geometry alone cannot say "this is a shield generator". The engine supplies the schema; the user fills it in. |
| Weapon/effect assets: `beam.glb`, `torpedo.glb`, `shield.glb`, damaged/wreck variants | Already in the `common-resolve` manifest; currently only `shield.glb` is vendored. |
| Balance approval: beam speed, damage numbers, HP, shield capacities, torpedo stats | Tuning is a design decision; the engine proposes defaults (§3–§5), the user signs off. |
| Licence resolution for the asset set | `docs/assets.md`: licence UNKNOWN. Until confirmed in writing, models stay local-testing fixtures and the procedural fallback ships. |

### Engine builds

| Item | Notes |
|---|---|
| Module state machine, damage/shield/power propagation, cascades | §2–§4 |
| Phaser beam propagation (TOI vs module spheres), turret arcs/traverse/heat | §5.1 |
| Torpedo bodies, guidance (PN/pursuit), fuses, warheads, debris spawning | §5.2, §6.3 |
| f64 attitude, `Kind::Torpedo` + filter rules, `WeaponHit` contact outcome | §6.3–§6.4 |
| AI targeting / lead / fire control, HUD (module status, shield sectors, weapon state) | §7 |
| Snapshot round-trip for combat state, headless tests (§10) | §8 |
| A ship-class spec format + GLB node → module loader | Turns user art into `ShipState` without hand-editing Rust per ship |

---

## 10. Phasing and acceptance tests

**Phase 1 (v0.3 slice):** f64 attitude + `ShipState` + damage/shields
for the player flagship + one AI frigate (Good Errand); phasers and
torpedoes; no power fractions (reactor gate only); procedural
debris. **Phase 2:** power allocation, sensors/bridge, torpedo
countermeasures hooks, more ship classes. **Phase 3:** netcode
integration (ADR-0009), EVA/melee phaser (separate requirement).

Headless tests (physics crate, no Bevy) — mirroring ADR-0006 §4
style, all to be written with the implementation:

- `phaser_hit_attributes_to_module`: beam along a known line hits the
  engine sphere, not the hull; HP drops only there.
- `shield_absorbs_then_hull_takes_remainder`: shielded hit absorbs
  the configured fraction; shield down ⇒ full damage.
- `shield_generator_destroyed_stops_recharge`: recharge rate 0 after
  destruction; remaining charge still absorbs.
- `engine_destroyed_zeroes_thrust`: derived thrust fraction 0.
- `torpedo_pn_intercepts_manoeuvring_target`: PN torpedo hits a
  turning target that pure pursuit misses (deterministic scenario).
- `torpedo_detonates_not_merges_on_planet`: `WeaponHit` outcome, no
  merge, planet mass unchanged.
- `beam_lead_hit_at_range`: fired with lead aim at a moving target,
  hits; fired without lead, misses.
- `hull_destruction_conserves_mass`: debris masses sum to hull mass.
- `combat_snapshot_roundtrip_bitwise` + replay determinism with
  beams/torpedoes in flight and a pending cascade.
- `ai_selects_exposed_module`: with shields up, AI chooses torpedo;
  with shields down, phaser.

---

## 11. Open decisions

1. **Beam speed default** (5,000 m/s proposed) — visibility vs
   dodgeability; user sign-off.
2. **Shield sectors**: 6 proposed; 4 (fore/aft/port/starboard) is
   cheaper and may read better in the HUD.
3. **`ShipState` in `PhysicsWorld` vs engine resource** (§2.3) —
   recommended physics-owned; needs ADR-0010 either way.
4. **Torpedo maximum in flight** per ship / globally — perf guard
   for the all-pairs contact scan; proposed cap 32 per ship.
5. **Player respawn on ship destruction** — demo policy (as today),
   not engine; engine only reports `ShipDestroyed`.

## References

- Ericson, C., *Real-Time Collision Detection*, Morgan Kaufmann, 2004
  — swept sphere-vs-sphere TOI via the relative-motion quadratic
  (already the basis of `docs/research/collision.md` and
  `crates/stellar-physics/src/collision.rs`).
- Wang, B. et al., "A Large-Scale Benchmark and an Inclusion-Based
  Algorithm for Continuous Collision Detection", *ACM Trans. Graph.*
  40(5), 2021. https://arxiv.org/abs/2009.13349 — why exact sphere
  solves are preferred over approximate CCD for ship-scale geometry.
- Cosmoteer: Starship Architect & Commander (Walt Destler).
  https://waltdestler.com/games/cosmoteer/ — grid-layout modular
  ships with individual cannons, lasers, shields, thrusters.
- Zarkonnen, "Combat" (Airships). http://zarkonnen.com/airships/combat
  — damage pipeline: armour absorbs first, then the underlying module;
  a module at 0 HP stops working.
- Pentadact, "Pathfinding In Heat Signature's Randomised, Modularly
  Destructible Spaceships" (2014). https://www.pentadact.com/2014-02-22-thinking-about-pathfinding-in-heat-signatures-randomly-generated-modularly-destructible-spaceships/
  — modules placed on a grid, individually destroyable, a core module
  whose destruction disables the ship (the analogue of §3.4).
- Kolon, C., "Testing Torpedos Part 2" (2021).
  https://carlkolon.com/2021/11/08/testingtorpedos2/ — naive pursuit
  vs leading/proportional guidance against manoeuvring targets; the
  basis for §5.2's proportional-navigation default.
- TRIASSIC GAMES, "Sea Power Dev Diary #6 – Torpedoes and counter
  measures" (2022). https://www.triassicgames.com/2022/01/29/dev-diary-6-torpedoes-and-counter-measures/
  — passive vs active seekers, arming, countermeasures; the basis
  for §5.2's seeker modes.
- "How fast does a phaser beam travel?", *Science Fiction & Fantasy
  Stack Exchange*. https://scifi.stackexchange.com/questions/54081/how-fast-does-a-phaser-beam-travel
  and TV Tropes, "Slow Laser". https://tvtroper.com/pmwiki/pmwiki.php/Main/SlowLaser
  — on-screen phaser beams are visibly slow; §5.1 makes beam speed a
  tuning parameter rather than asserting lightspeed.
- Project-internal: `docs/adr/0006-contacts-and-attachments.md`
  (contact/attachment contracts, §2.4 pinning, §6 destruction seam),
  `docs/adr/0007-snapshot-schema.md`, `docs/adr/0009-networking.md`,
  `docs/research/collision.md` §4.3 (multi-ship event-queue
  generalisation), `docs/assets.md` (licence UNKNOWN).
