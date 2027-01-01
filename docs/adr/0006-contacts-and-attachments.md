# ADR-0006: Contacts, collision filters, and dock attachments

- **Status:** Proposed (freezes the v0.2 contract for Wave 1–2 workers; no code
  changes in this ADR)
- **Date:** 2027-01-03
- **Supersedes/extends:** ADR-0004 (collision) for contact response, merging,
  filters, and attachments. ADR-0003 (integrator) and ADR-0002 (units/frames)
  remain authoritative.
- **Inputs read:** `docs/PLAN-v0.2.md` (§0, §2.1, §2.2, §5),
  `docs/research/collision.md`, `docs/research/integrator.md`,
  `docs/adr/0003-integrator.md`, `docs/adr/0004-collision.md`, and
  `crates/stellar-physics/src/{collision.rs, world.rs, integrator.rs, body.rs,
  force.rs, lib.rs}` at the v0.2 planning baseline.

## Context

v0.1 has speed-invariant swept ship-vs-body *detection* (`collision.rs`) but
no response: the demo respawns on impact. v0.2 needs one physics-owned
interaction layer (§0):

- TOI-accurate contact response for ship vs body (stop/slide) and body vs body
  (inelastic merge), with deterministic events and queued filter classes
  (docked pairs excluded, decorative bodies absent).
- Docking as an `Attachment` constraint between ordinary bodies, with f64
  moving-frame port math, graded capture, dwell, and release velocity.
- Stable `BodyId`s, snapshot-serialisable contact/attachment state, and no
  regression of the existing public physics API (§5.6) or the 2-hour soak.

This ADR fixes the types, ordering rules, and algorithms so `contact.rs`
(Wave 1.1) and `attachment.rs` (Wave 2.1) can be written without re-litigating
design. It is deliberately sphere-only in v0.2 behind an extensible `Collider`
seam.

## Decision summary (the three load-bearing choices)

1. **Whole-system advance-to-TOI per substep, not endpoint response.**
   Each logical substep `h` is solved iteratively: trial-integrate the free
   bodies over the remaining interval, find the earliest contact on the
   *integrated* chord, rewind to substep start, advance every body to `s*` by
   chord interpolation between the pre/post states, resolve, and repeat on the
   remaining time. Cap at 4 resolutions per substep.
2. **Contacts and attachments are persistent physics state on `PhysicsWorld`.**
   `ContactState` (active pair hysteresis/records) and `AttachmentState`
   (ports, attachments, dwell timers) are additive `serde(default)` fields on
   `PhysicsWorld`. Everything needed for replay/save lives in f64 physics state,
   never in render `Transform`s or demo globals.
3. **Attached children are pinned, not integrated.** A docked body is excluded
   from force accumulation, integration, and contacts; after each free-body
   integration its position/velocity are projected exactly from the carrier's
   barycentric state and port frame. Docked pairs are excluded by filter/state,
   never by deleting either body.

## 1. Contact model (`stellar-physics::contact`)

### 1.1 Module boundary and public API

`contact.rs` is pure Rust + `glam` + `serde` (no Bevy, no I/O, no f32).
Existing `collision.rs` items (`time_of_impact`, `Hit`, `CollisionEvent`,
`earliest_impact`, `CollisionGrid`) keep their current signatures and
semantics (§5.6). New APIs are additive:

```rust
/// v0.2 is sphere-only; new variants are additive later.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Collider {
    Sphere { radius: f64 },
    // future (v0.3+): Capsule { .. }, Convex { .. }, Mesh { .. }
}

/// Accessor seam: `body.radius` remains authoritative in v0.2, and `Body`
/// gains no new fields (serde/struct compatibility). A non-finite or
/// non-positive radius means "no collider" (decorative/visual body).
pub fn collider_of(body: &Body) -> Option<Collider>;

/// Narrow-phase seam over colliders; v0.2 dispatches Sphere-Sphere to the
/// frozen `time_of_impact(d0, delta, ra + rb)`.
pub fn toi_colliders(a: &Collider, b: &Collider, d0: Vec3d, delta: Vec3d)
    -> Option<Hit>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContactConfig {
    /// Normal restitution; 0.0 = fully inelastic (stop/slide). Default 0.0.
    pub restitution: f64,
    /// Body-body (non-ship) response: true = merge with momentum conservation,
    /// false = inelastic impulse (stop/slide). Default true.
    pub body_body_merge: bool,
    /// Maximum contact resolutions within one logical substep. Default 4.
    pub max_contacts_per_substep: u32,
    /// Relative separation tolerance for active-contact hysteresis.
    /// Effective tolerance = contact_tolerance * max(R, 1.0), R = r_a + r_b.
    /// Default 1e-9.
    pub contact_tolerance: f64,
    /// Relative normal speed threshold (m/s) below which an active pair is
    /// treated as resting/sliding rather than newly approaching. Default 1e-9.
    pub approach_tolerance: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CollisionFilter {
    pub ship_vs_body: bool,   // default true
    pub ship_vs_ship: bool,   // default false (single ship in v0.2)
    pub body_vs_body: bool,   // default true
    /// Canonical (min_id, max_id) pairs forcibly excluded. BTreeSet so
    /// iteration/inspection is deterministic.
    pub excluded_pairs: BTreeSet<(BodyId, BodyId)>,
}
impl Default for CollisionFilter { /* ship_vs_body=true,
    ship_vs_ship=false, body_vs_body=true, excluded_pairs=empty */ }

#[derive(Clone, Debug, PartialEq)]
pub enum ContactOutcome {
    /// Inelastic (or configured restitution) normal impulse applied.
    /// `normal_impulse` is the scalar magnitude j >= 0 along normal b->a.
    Impulse { normal_impulse: f64 },
    /// Body-body merge performed; `absorbed` was removed from the world.
    Merge { survivor: BodyId, absorbed: BodyId },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContactEvent {
    /// Canonical pair: a.0 < b.0.
    pub a: BodyId,
    pub b: BodyId,
    /// Elapsed seconds from the start of the logical substep to the TOI.
    pub toi_s: f64,
    /// Barycentric contact point at TOI, f64: p_b + normal * r_b (when
    /// separated exactly); midpoint of centres if R == 0.
    pub point: Vec3d,
    /// Unit normal from b to a at contact (same convention as `Hit::normal`).
    pub normal: Vec3d,
    /// |v_a - v_b| at TOI, m/s.
    pub relative_speed: f64,
    /// (v_a - v_b) . normal at TOI, m/s; negative = approaching.
    pub normal_speed: f64,
    pub outcome: ContactOutcome,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactStepResult {
    /// Chronological resolution order (ascending toi_s, canonical pair
    /// tie-break). Only new contact episodes emit events (see §1.6).
    pub events: Vec<ContactEvent>,
    /// True if max_contacts_per_substep was exhausted and the remainder of
    /// the substep was discarded (deterministic halt, not an error).
    pub saturated: bool,
}

pub fn advance_with_contacts(
    world: &mut PhysicsWorld,
    dt: f64,
    step: &StepConfig,
    contact: &ContactConfig,
    filter: &CollisionFilter,
) -> ContactStepResult;
```

`advance_with_contacts` is the engine-demo's single substep entry point
(PLAN §2.1's four-argument call split out `StepConfig` to keep the frozen
`StepConfig` contract; `step` is passed through unchanged). It advances
`world.sim_time_s += dt` and `world.step_count += 1` exactly once per logical
substep, including saturated substeps. Partial/trial integrations never touch
either counter.

`CollisionFilter` is **plain data passed per call, not a `Body` field**. The
demo stores its configured filter in its simulation config/snapshot section.
Dynamic exclusions (attached children and docked pairs) are derived from
`world.attachments` rather than duplicated into the filter; `excluded_pairs`
exists for one-off content exclusions. Decorative instanced rocks are not in
`PhysicsWorld` at all (`docs/demo-system.md`), and additionally any body with
`radius <= 0` / non-finite is never a collider. A future layered system adds
a `BTreeMap<BodyId, LayerMask>` field to `CollisionFilter` (separate map, not
a `Body` field) so `Body` serde compatibility is never broken.

### 1.2 Pair eligibility and scan order

Contact detection is an **all-pairs deterministic scan over `world.bodies` in
index order** using the swept-AABB + relative closest-approach prefilter from
`docs/research/collision.md` §3.3 and the frozen `time_of_impact` narrow phase
over the integrated sub-interval chord. `CollisionGrid` remains untouched for
ship-only queries and future broad phases (§5.6); it is not used inside the
contact loop because it is ship-centric and cannot find body-body pairs.

Pair `(i, j)` with `i < j` in the `bodies` slice is eligible iff all hold:

1. Both have a collider (`collider_of` returns `Some`).
2. `filter.excluded_pairs` does not contain canonical `(min id, max id)`.
3. `world.attachments.is_child(id_i)` and
   `world.attachments.is_child(id_j)` are both false (pinned children never
   participate in contacts).
4. Neither id is the other's carrier in an active attachment (redundant with
   3 for the child, kept explicit for clarity).
5. Kind rules from `CollisionFilter`: if either is `Kind::Ship`, use
   `ship_vs_body` when the other is non-ship, or `ship_vs_ship` when both are
   ships; otherwise use `body_vs_body`.

Canonical contact pair orientation is by `BodyId` ascending: `a` has the
smaller id, `b` the larger id, `d0 = p_a - p_b`, `normal` points b -> a.
This makes normals and event ordering independent of insertion/removal
history.

### 1.3 Substep algorithm (trial integrate, TOI advance, re-query remainder)

Per logical substep `dt > 0`:

```
start:
  snapshot external_accel for all bodies (piecewise constant over the substep)
  remaining = dt
  elapsed = 0.0
  events = []
  prune world.contact_state: drop records whose ids no longer exist / are
      pinned or filtered, or whose current separation |d| > R + sep_tol
  for iteration in 0..=max_contacts_per_substep:
      if remaining <= 0: break
      backup = clone of world.bodies and contact_state
      // 1. Trial integrate free bodies over `remaining` with Yoshida/leapfrog
      //    (pinned children projected from carriers afterwards; §2.4).
      //    Restore external_accel before the trial; `step_yoshida4_cached`
      //    consumes (zeroes) it, so keep the snapshot for later partials.
      trial_integrate(world, remaining, step)
      // 2. Earliest contact over the integrated chord:
      //    p0 = backup body positions, p1 = trial positions,
      //    delta_ab = (p1_a - p0_a) - (p1_b - p0_b)   (actual chord displacement)
      //    d0 = p0_a - p0_b; hit = toi_colliders(..., d0, delta_ab)
      //    Skip pairs already active in contact_state (persistent contact).
      //    Choose smallest hit.s; exact ties break by (min_id, max_id) asc.
      hit = earliest_contact_on_chord(backup.bodies, world.bodies, filter)
      if hit is None:
          // Trial state is the committed state for this substep.
          world.contact_state = backup.contact_state (active records kept)
          remaining = 0; break
      // 3. Rewind trial and advance ALL free bodies to t* = hit.s * remaining
      //    by chord interpolation between backup (state0) and trial (state1):
      //      p = p0 + s*(p1 - p0)
      //      v = v0 + s*(v1 - v0)
      //    (Pinned children recomputed from carrier at t*, §2.4.)
      restore bodies = backup.bodies; restore external_accel snapshot;
      world.accel_cache.clear();
      interpolate_free_bodies_to(world, backup_bodies, trial_bodies, hit.s)
      project_attachments(world)
      elapsed += hit.s * remaining
      remaining -= hit.s * remaining
      // 4. Resolve the hit pair at the interpolated state (§1.4/§1.5).
      event = resolve_contact(world, hit, contact, elapsed, &mut events)
      // 5. Add/refresh active ContactRecord; loop on remaining time.
  if loop ended by cap:
      saturated = true; remaining = 0
  zero external_accel on all free bodies (matches world.step semantics)
  world.step_count += 1; world.sim_time_s += dt
  return ContactStepResult { events, saturated }
```

Key points:

- **Chord approximation is explicit.** `time_of_impact` is exact for the
  straight chord between the substep's integrated endpoints. Curvature error
  is `O(h² a)`; the chord sagitta `~0.5·|a_rel|·remaining²` must remain
  ≪ the smallest collider radius near a body. The contact test suite includes
  a gravity-curved near-miss/impact comparison against a fine-step reference
  (ADR-0004/PLAN trap); do not silently widen tolerances to hide sagitta.
  Advance to TOI uses chord interpolation (O(N), no extra force evaluation for
  the interpolation itself); the *trial* integration supplies the endpoint
  velocities/positions so gravity is reflected in the chord, unlike a
  constant-velocity `p + v·dt` chord.
- **Rewind is exact.** `backup.bodies` is a clone of the pre-trial state, so
  restoring is bitwise; `world.accel_cache.clear()` is mandatory on rollback
  (the trial's cached endpoint forces no longer correspond to the restored
  state). Clearing is behaviour-neutral because cached and cold steps are
  bitwise identical (existing `cached_step_matches_uncached_bitwise` test).
- **`external_accel` preservation:** the integrator zeroes `external_accel`
  at the end of every `step_yoshida4_cached` call. The contact loop therefore
  restores the substep-start snapshot before every trial/partial integration
  and zeroes it once after the logical substep finishes. Total impulse across
  split pieces is exactly `a_ext · dt` (the frozen integrator contract).
- **No-contact fast path:** when no eligible pair has a hit, the loop does one
  trial integration, commits it, and produces the exact same bits as
  `world.step(dt, step)` (external accel consumed once, same cache endpoint).
  The nominal pocket system therefore keeps `stability_2h` bitwise green.
- **`max_contacts_per_substep` (default 4):** on exhaustion, the final
  response is already applied; discard the remaining time, set `saturated =
  true`, and still advance `step_count`/`sim_time_s` by the logical substep.
  Never loop unboundedly inside one substep.
- `dt <= 0` (or non-finite) returns an empty result and does not mutate the
  world (no step counter increment). `world.step(dt, config)` stays
  source-compatible and, with no attachments/contacts involved, unchanged;
  when attachments exist it must use the same pinned-free-body integration
  and projection as `trial_integrate` (§2.4).

### 1.4 Inelastic impulse response (ship vs body, ship vs ship, or body-body when merge disabled)

At the resolved contact state `a`/`b`, with `d = p_a - p_b`, `R = r_a + r_b`,
`normal = |d| > 0 ? d/|d| : arbitrary axis (Vec3d::X)`:

1. **Position correction:** if `|d| < R`, remove penetration mass-weighted:
   `corr = (R - |d|)`, `inv_a = 1/m_a`, `inv_b = 1/m_b`,
   `w = corr / (inv_a + inv_b)`;
   `p_a += normal * (w * inv_a)`, `p_b -= normal * (w * inv_b)`.
   (Equivalent to moving the lighter body almost entirely; if both masses are
   non-finite/zero, guard: move `a` by `corr` and leave `b`.)
2. **Impulse:** `v_rel = v_a - v_b`, `vn = v_rel . normal`. Only if
   `vn < 0` (approaching):
   `j = -(1 + contact.restitution) * vn / (inv_a + inv_b)`;
   `v_a += normal * (j * inv_a)`, `v_b -= normal * (j * inv_b)`.
   This removes the inward normal relative velocity (restitution 0 -> `vn_new
   = 0`), preserves the tangent component unchanged (slide), and conserves
   pair momentum `m_a Δv_a + m_b Δv_b = 0` to rounding. At `e = 0` no bounce;
   `e > 0` is config-only and off by default.
3. **Contact point:** `point = p_b + normal * r_b` (with `p` already projected
   to exact separation; use midpoint if `R == 0`).
4. **Event** (only on a new contact episode, §1.6):
   `ContactEvent { a, b, toi_s = elapsed, point, normal,
   relative_speed = |v_rel| (pre-impulse), normal_speed = vn (pre-impulse),
   outcome: Impulse { normal_impulse: j } }`. `toi_s` is measured from the
   start of the logical substep.
5. **No second self-term:** response operates on the existing `Body` states
   only; it never adds gravity or modifies `external_accel`.

For ship-vs-planet, `1/m_planet` is tiny but kept: the pair impulse is
momentum-conserving rather than treating the planet as infinite-mass. The
ship's normal velocity stops and its tangential velocity slides; no bounce.

### 1.5 Body-body merge (non-ship pairs, `body_body_merge = true`)

When neither body is `Kind::Ship` and `body_body_merge` is true:

- **Survivor ID policy:** the survivor is the body with the **greater mass**;
  if masses are exactly equal, the **lower `BodyId`** survives. The absorbed
  id is removed from `PhysicsWorld` and never reused (`next_id` is monotonic).
  Rationale: a small asteroid hitting a planet must not rename the planet
  (HUD/content/snapshot references stay stable).
- Merge at the TOI state (after chord interpolation, before any penetration
  correction):
  - `m = m_s + m_a`
  - `x = (m_s·x_s + m_a·x_a) / m` (pair barycentre preserved)
  - `v = (m_s·v_s + m_a·v_a) / m` (linear momentum conserved)
  - `radius = (r_s³ + r_a³)^(1/3)` (volume-additive sphere; ADR-0004)
  - `external_accel = (m_s·a_s + m_a·a_a) / m` (zero for ordinary celestial
    bodies; kept general)
  - Survivor keeps its `id`, `name`, `kind`; absorbed is removed via
    `PhysicsWorld::remove(absorbed)`. Remove clears `accel_cache`, prunes
    `contact_state` records involving `absorbed`, and releases any
    attachments referencing it (§2.6).
- **Inelastic:** kinetic energy is lost; do not claim energy conservation for
  merges. Momentum and pair barycentre are the invariants tested.
- Event: `ContactOutcome::Merge { survivor, absorbed }`, with `point`,
  `normal`, pre-merge `relative_speed`, `normal_speed`, `toi_s`.
- Merge is not available for ship pairs; ships always use §1.4.
- `PhysicsWorld::merge(a, b)` (or the contact-local helper calling it) is
  `O(N)` id lookup, atomically updates survivor, removes absorbed, clears
  cache, and does not change `next_id`.

### 1.6 Contact hysteresis and `ContactState`

```rust
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContactState {
    /// Canonical (min_id, max_id) -> record. BTreeMap for deterministic
    /// iteration and serialization.
    pub active: BTreeMap<(BodyId, BodyId), ContactRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContactRecord {
    pub last_normal: Vec3d,
    pub last_normal_speed: f64,
    pub last_sim_time_s: f64,
}
```

Rules:

- A pair enters `active` when a contact is first resolved (impulse or merge;
  for merge the absorbed id is immediately pruned). The **event is emitted
  once for the start of a contact episode**.
- Active pairs are excluded from further contact queries for the remainder of
  the current logical substep and are evaluated as persistent contact at the
  start of subsequent substeps while `|d| <= R + sep_tol`:
  - if the pair is approaching (`vn < -approach_tolerance`), apply the
    inelastic impulse/projection silently (no new event) so gravity-loaded
    resting/sliding contacts do not spam events;
  - if separating/tangent, do nothing.
- When separation exceeds `R + sep_tol` at a substep boundary (or the pair is
  filtered/removed), delete the record. A later approach creates a fresh
  episode and emits a new event. This is the `contact_hysteresis` contract.
- `ContactState` is serialized with `PhysicsWorld` (`#[serde(default)]`) so a
  snapshot taken at a substep boundary immediately after a contact replays
  bitwise identically (PLAN §2.4 `replay_determinism` mid-contact).
- Quicksave/snapshot must occur at substep boundaries only (never inside the
  contact loop), matching PLAN §2.4.

### 1.7 `PhysicsWorld` additions required by `contact.rs`

- `pub const NONE`-safe `remove(&mut self, id: BodyId) -> Option<Body>`:
  removes body, clears `accel_cache`, prunes `contact_state`, releases
  attachments referencing `id` (§2.6).
- `merge(&mut self, ...)` helper implementing §1.5 (or `pub(crate)` used by
  `contact.rs`); both `contact.rs` and future modules call it.
- `add(&mut self, mut body: Body) -> BodyId` must keep the id allocator
  monotonic: if `body.id.0 == 0`, allocate `next_id + 1`; otherwise also set
  `next_id = next_id.max(body.id.0)` so later auto-allocated ids never collide
  with an explicitly supplied id. `next_id` is already serialized; on load
  ensure `next_id = max(next_id, max body id)`.
- Internal `pub(crate)` access to the world's `AccelCache`
  (`step_cached_portion` / `clear_accel_cache`) so `contact.rs` and
  `attachment.rs` (sibling modules) can trial-step and invalidate without
  exposing Bevy or widening the public API.
- Frozen public methods (`add`, `get`, `get_mut`, `index_of`,
  `centre_of_mass`, `step`) remain source-compatible.

## 2. Attachment model (`stellar-physics::attachment`)

### 2.1 Ports as data

Ports are authored content tied to a carrier `BodyId`, stored in physics f64
state (not in render transforms, not in `Body`):

```rust
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug,
         Serialize, Deserialize)]
pub struct PortId(pub u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DockPort {
    pub id: PortId,
    pub carrier: BodyId,
    /// Port origin in carrier-local f64 metres (carrier frame = body frame;
    /// in v0.2 bodies have identity attitude, so world offset = R * offset
    /// with R = identity).
    pub offset: Vec3d,
    /// Port-local -> carrier-local rotation (f64 unit quaternion). Identity
    /// means port axes align with carrier axes; port outward axis is +Z.
    pub frame: Quatd,
    /// Carrier spin vector, rad/s, in the barycentric frame. Default zero.
    /// v0.2 stations set zero; the math and tests support non-zero so future
    /// spinning stations and `omega x r` release velocity work unchanged.
    pub angular_velocity: Vec3d,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortState {
    pub position: Vec3d,          // barycentric f64
    pub velocity: Vec3d,          // barycentric f64, includes omega x r
    pub axis: Vec3d,              // unit outward normal (port frame * +Z)
    pub frame: Quatd,             // world orientation of port frame
    pub carrier_velocity: Vec3d,
}

pub fn port_state(world: &PhysicsWorld, port: &DockPort) -> Option<PortState>;
```

v0.2 `Body` has no attitude/angular-velocity field (adding one would break
`Body`'s serde/struct-literal contract and is outside W1.1/W2.1 ownership).
`port_state` therefore uses carrier orientation `R = identity` (documented
v0.2 simplification) and computes:

```
r = port.offset
x_port = x_carrier + r
v_port = v_carrier + port.angular_velocity x r
axis   = port.frame * Vec3d::Z        // rotated into barycentric frame
```

The `R`/`ω` terms are written in general form so that when a future
`Body.attitude` lands, only the carrier rotation lookup changes. A carrier
may have multiple ports (`(carrier, PortId)` unique); `AttachmentState` stores
ports in a `BTreeMap<(BodyId, PortId), DockPort>` for deterministic
serialization.

### 2.2 Attachment and dwell state

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub child: BodyId,              // pinned body (ship in v0.2)
    pub carrier: BodyId,
    pub port: PortId,
    /// Residual captured pose in port-local frame, f64. Captured without
    /// snapping; bounded by capture criteria. Constraint holds the child at
    /// exactly this pose, so capture never teleports.
    pub port_local_offset: Vec3d,
    pub port_local_frame: Quatd,
    /// Capture time, for diagnostics/snapshot determinism.
    pub attached_at_s: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DwellRecord { pub dwell_s: f64 }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AttachmentState {
    pub ports: BTreeMap<(BodyId, PortId), DockPort>,
    pub attachments: BTreeMap<BodyId, Attachment>, // keyed by child id
    pub dwell: BTreeMap<(BodyId, BodyId, PortId), DwellRecord>, // (approach, carrier, port)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureCriteria {
    pub max_distance_m: f64,       // default 1.0
    pub max_lateral_m: f64,        // default 0.5
    pub max_relative_speed_mps: f64, // default 1.5
    pub max_angle_rad: f64,        // default 5 degrees = 0.08726646259971647
    pub dwell_s: f64,              // default 1.0
}
```

`AttachmentState` lives on `PhysicsWorld` as `#[serde(default)] attachments`
(and the existing `PhysicsWorld::step` / contact paths consult it), so ports,
attachments, and dwell timers are automatically part of the engine snapshot
(PLAN §2.4). `ContactState` and `AttachmentState` fields are additive; older
snapshots deserialize with empty defaults.

Methods required (all pure f64, deterministic):

```rust
impl PhysicsWorld {
    pub fn is_attached_child(&self, id: BodyId) -> bool;
    pub fn attachment_of(&self, child: BodyId) -> Option<&Attachment>;
}

pub enum CaptureReject {
    AlreadyAttached, UnknownBody, UnknownPort,
    TooFar, LateralTooLarge, TooFast, Misaligned, Dwelling,
}

pub enum CaptureOutcome {
    Accepted { attachment: Attachment, residual_offset: Vec3d },
    Pending { dwell_s: f64 },
    Rejected(CaptureReject),
}

pub struct ApproachState {
    pub body: BodyId,
    pub frame: Quatd,           // f64 attitude of approaching body (caller-supplied)
    pub point_offset: Vec3d,    // body-frame docking reference offset (usually ZERO)
}

pub fn evaluate_capture(
    world: &mut PhysicsWorld,
    approach: &ApproachState,
    carrier: BodyId,
    port: PortId,
    approach_velocity: Vec3d,   // barycentric velocity of approach reference point
    criteria: &CaptureCriteria,
    dt: f64,
) -> CaptureOutcome;
```

v0.2 ships have no physics attitude; the demo passes its already-f64 ship
attitude in `ApproachState::frame` (derived from `ShipIntent`/control state,
never from render f32 `Transform`). `approach_velocity` is the barycentric
velocity of the ship's docking reference point; the module compares it with
`PortState::velocity` (already includes `ω × r`).

### 2.3 Capture gates and dwell

All gates are evaluated against the port state in barycentric f64:

1. **Existence/state:** approach body exists, is not attached, is not the
   carrier, port exists, and the pair is not permanently excluded.
2. **Reference point:** `x_ref = x_body + approach.frame * approach.point_offset`.
3. **Distance:** `|x_ref - x_port| <= max_distance_m`.
4. **Lateral offset:** decompose `r = x_ref - x_port` into axial
   `axial = r·axis` and lateral `r - axial·axis`; require
   `|lateral| <= max_lateral_m`. (The axial gate keeps the ship near the port
   plane; `max_distance_m` bounds total error.)
5. **Relative speed:** `|approach_velocity - v_port| <= max_relative_speed`.
6. **Alignment:** `dot(port.frame * Z, approach.frame * Z) >= cos(max_angle_rad)`
   (both axes must point the same way; use `port.axis` and the approach
   frame's `+Z`; a dot product, not an `acos`, to avoid transcendentals).
7. **Dwell:** if gates 1–6 pass, `dwell_s += dt`; if any gate fails, reset
   the `DwellRecord` for `(approach.body, carrier, port)` to zero. Attach only
   when `dwell_s >= criteria.dwell_s`. Multiple candidate ports each have
   independent dwell records; deterministic iteration over `BTreeMap`.

On acceptance:

- Compute the residual pose at the current (unmodified) ship/port state:
  - `port_world_frame = port.frame` (carrier R = identity),
  - `residual_offset = port.frame.inverse() * (x_ref - x_port)` (restricted to
    the reference: use body origin `x_body - x_port`, not `x_ref`, so the
    stored pose pins the body origin; `port_local_offset` is in port frame),
  - `residual_frame = port.frame.inverse() * approach.frame`.
- Insert `Attachment { child, carrier, port, port_local_offset:
  residual_offset, port_local_frame: residual_frame, attached_at_s:
  world.sim_time_s }`.
- **Do not modify the child's position or velocity at capture time.** Gates
  guarantee `|residual_offset| <= max_distance_m` and lateral bound, so the
  pinned pose is within capture tolerance of port-local zero. This is the
  `capture_no_teleport` contract.
- Remove the dwell entry; increment nothing else; `ContactState` need not be
  touched because attached pairs/children are filtered dynamically.

Thresholds match the PLAN examples (`0.5 m` lateral, `1.5 m/s`, `5°`, `1 s`
dwell) and are all config fields so tests can vary them.

### 2.4 Docked kinematic constraint

While attached, the child is **pinned** — never independently integrated:

- **Excluded from force accumulation and integration:** only free bodies
  participate in `compute_accelerations` / `step_yoshida4_cached`. The world
  builds/steps a temporary free-body slice in `world.bodies` order (skipping
  attached children) and writes positions/velocities back; `AccelCache` is
  cleared when the free set changes (attach/undock/remove/merge). Carrier-
  child gravity and contact pairs never exist; the carrier absorbs the
  child's tiny momentum (documented test-particle approximation, PLAN §2.2).
- **Projection each substep:** after free integration (and after every TOI
  interpolation while resolving contacts), for each attachment in ascending
  child `BodyId` order:
  - `r_total = port.offset + port.frame * attachment.port_local_offset`
  - `x_child = x_carrier + r_total`
  - `v_child = v_carrier + port.angular_velocity × r_total`
  - `child.external_accel = Vec3d::ZERO` (thrust disabled while docked)
  This overrides any prior child state; error cannot accumulate over 10k
  substeps (`docked_ship_fixed_in_port_frame`). The child's orientation for
  rendering is derived from `port.frame * attachment.port_local_frame`; the
  physics `Body` stores no attitude in v0.2.
- **Frame-origin invariance:** all port/attachment math is barycentric f64;
  `FrameOrigin` rebasing never touches `AttachmentState` and cannot trigger
  capture/undock or move the pinned child.
- **Collision filter interaction:** `is_attached_child(a) || is_attached_child(b)`
  makes any pair involving a child ineligible; the carrier remains collidable
  with third bodies (as part of the composite, the child is shielded). No
  contact event or merge can delete a child while attached; if the carrier is
  removed/merged, §2.6 releases the child.

### 2.5 Undock

```rust
pub struct UndockEvent {
    pub child: BodyId,
    pub carrier: BodyId,
    pub port: PortId,
    pub release_velocity: Vec3d, // barycentric inertial
}

pub fn undock(
    world: &mut PhysicsWorld,
    child: BodyId,
    separation_velocity: Vec3d, // barycentric inertial delta, often 0 or port-normal * speed
) -> Result<UndockEvent, AttachmentError>;
```

- Compute final pinned state exactly as §2.4 (`x_child`, `v_point = v_carrier +
  ω × r_total`), remove the `Attachment`, clear any dwell record for that pair,
  clear `accel_cache` (free set changed).
- Set `child.velocity = v_point + separation_velocity`; `child.position =
  x_child` (no jump), `child.external_accel = Vec3d::ZERO`. `release_velocity
  = v_point + separation_velocity`. With `separation_velocity == ZERO` the
  inertial velocity is exactly the carrier point velocity, satisfying
  `undock_restores_port_frame_velocity`; the demo may pass a small outward
  port-normal velocity to clear the surface immediately.
- The previously docked pair becomes contact-eligible on the next substep;
  because the child is at the port (which content should place outside the
  carrier's collider, or the first post-undock contact resolves an initial
  overlap inelastically), subsequent free flight matches an unconstrained
  reference within solver tolerance.
- While attached, `ShipIntent`/thrust is ignored by physics (external_accel
  zeroed); the demo surfaces "Docked" in HUD state.

### 2.6 Carrier removal/merge and cleanup

`PhysicsWorld::remove(id)` and merge always:

- remove `attachment_state.ports` entries whose carrier is `id`;
- for each attachment whose **child** is `id`: drop the attachment;
- for each attachment whose **carrier** is `id`: release the child in place at
  its current pinned state with `v = v_point` (no separation delta), remove
  the attachment, and clear dwell entries involving `id`;
- remove `ContactState.active` records and dwell entries involving `id`;
- clear `accel_cache`.

This keeps references valid and ensures snapshot replay never resurrects an
attachment to a dead id. (In v0.2 content, stations are not intended to merge;
the cleanup is a safety invariant, not a gameplay path.)

## 3. Precision, determinism, and ordering

- **f64 only, barycentric physics space.** `Vec3d = glam::DVec3`; quaternion
  `Quatd = glam::DQuat` (add `pub type Quatd` in `lib.rs`). No f32 anywhere in
  `contact.rs`/`attachment.rs`; `FrameOrigin`/render `Transform`s never enter
  these modules. Contact results are identical under any render-origin shift.
- **Deterministic pair/event ordering:**
  - Pair scan iterates `world.bodies` in index order; canonical pair ids are
    `(min, max)`; pair eligibility and broad/narrow checks are pure functions.
  - Earliest hit selection uses strict `s < best.s`; exact equality (including
    `s == 0` multiple overlaps) breaks by canonical `(min_id, max_id)`
    ascending. Same rule for same-TOI events.
  - All maps/sets that influence physics use `BTreeMap`/`BTreeSet`; never
    iterate a `HashMap`. `CollisionGrid`'s internal `HashMap` is lookup-only
    and its `query` sorts candidates by snapshot index; contact does not use
    it.
  - No parallel reduction, no unordered float accumulation inside the contact
    or attachment loops. Merges/removals recompute pair scans from the updated
    `world.bodies` in index order.
  - `ContactStepResult::events` is chronological by *resolution* (which for
    the earliest-first loop is non-decreasing `toi_s` except when a rollback
    re-queries the remainder; still deterministic).
- **IDs:** `BodyId` is monotonic and stable; merge survivor = greater mass
  then lower id; absorbed id removed and never reused; `add` bumps `next_id`
  past explicit ids; `next_id` serialized in `PhysicsWorld`; no index-based
  identity in any event/attachment.
- **Event-time semantics:** `toi_s` is relative to the start of the logical
  substep; cumulative time of an event is `world.sim_time_s_before + toi_s`.
  (Document `sim_time_s` update happens after the event loop.)
- **Serialization/determinism:** `ContactState` and `AttachmentState` are
  serialized with `PhysicsWorld` via `#[serde(default)]`; `AccelCache` stays
  `#[serde(skip)]` and recomputes bitwise-identically (existing cache test).
  Port definitions, residual offsets, dwell timers, and active contact
  records are authoritative state; no demo-only duplicates. Snapshots are
  taken between logical substeps.
- **Tolerances:** `time_of_impact`'s `GRAZING_TOL = 1e-12` and the existing
  q-form root are frozen; contact reuses them. `contact_tolerance` governs
  only hysteresis separation, not TOI acceptance.

## 4. Acceptance tests this contract must support

Headless, `cargo test -p stellar-physics` (no Bevy):

- **Narrow/broad unchanged:** existing `collision.rs` tests keep passing;
  add `toi_colliders` sphere parity.
- **PLAN §2.1 tests:** `impact_advances_to_toi_not_early` (ship vs ~1e6 m
  planet stops at contact time/point within tolerance, not one substep early),
  `speed_invariant_contact` (1e-6c/1e4 m/s/0.99c same geometry, no tunneling),
  `inelastic_ship_contact_slides` (normal velocity removed, tangent preserved,
  no end-of-step penetration, one event with normal/relative speed),
  `grazing_and_initial_overlap` (`R ± 1e-9 R`; initial overlap finite and no
  NaN/explosion), `multiple_contacts_in_one_step` (earliest first, remainder
  re-queried, deterministic order), `body_body_merge_conserves_momentum`
  (mass sum, momentum `<1e-12` relative, pair barycentre preserved, absorbed
  removed, survivor id policy), `contact_invariant_under_render_origin`,
  `contact_hysteresis` (one event per episode while sliding; separation
  restores collision), `stability_2h` stays green.
- **Attachment/PLAN §2.2 tests:** `port_state_in_moving_frame` (orbit +
  independent f64 reference; nonzero `ω` proves `ω × r`),
  `capture_thresholds` (reject at 2 m/s and 2× offset; deterministic dwell
  reset), `docked_ship_fixed_in_port_frame` (10k substeps, origin changes,
  orbital motion; residual pose fixed; no ship-station contact events),
  `undock_restores_port_frame_velocity` (velocity = carrier + point velocity;
  free flight matches reference), `capture_no_teleport` (capture instant
  leaves position/velocity unchanged; continuity bound),
  `save_mid_dock_roundtrip` (snapshot, reload, 100 steps bitwise identical),
  plus contact-state replay immediately after a contact event, and
  deterministic merge/removal with attachments cleanup.
- **Config contract:** `StepConfig` fields/defaults unchanged
  (`integrator`, `softening`); contact/attachment behavior lives in new config
  types; existing `stellar-physics` public API signatures unchanged; crate
  remains Bevy-free (`cargo tree -p stellar-physics`).

## 5. Alternatives considered and rejected

1. **Endpoint-only collision or one response per substep:** fails
   `impact_advances_to_toi_not_early`, tunnels/misplaces high-speed contacts,
   and cannot handle multiple contacts in one substep. Rejected.
2. **Constant-velocity chord (`p + v·dt`) for the contact narrow phase:**
   cheaper, but ignores gravitational acceleration over the substep; near a
   planet the sagitta error is exactly what PLAN warns about. Trial
   integrating and using the integrated endpoint chord costs 3 force evals per
   resolution (max 4) and matches the frozen `time_of_impact` so it is the
   chosen approximation.
3. **Re-integrating the exact partial step to TOI instead of chord
   interpolation:** strictly more accurate for gravity over the pre-contact
   interval, but the quadratic TOI is exact only for straight chords; the
   curvature error is bounded by the same `O(h² a)` criterion and tests cover
   it. Chord interpolation keeps `time_of_impact`/`Hit` semantics as the
   single source of truth; re-integration remains an internal upgrade seam
   behind the same loop.
4. **Elastic/bounce default for ship contact:** rejected; PLAN requires
   stop/slide and no free bounce, and resting contacts are more stable with
   `e = 0` (config still allows `e > 0`).
5. **Infinite-mass planet for ship response:** would not conserve pair
   momentum and adds a second special case; the two-body inverse-mass impulse
   is exact, preserves the planet's tiny recoil, and still behaves as
   stop/slide for realistic mass ratios. Rejected.
6. **Merge survivor = lowest id always:** rejected in favour of heavier body
   (tie lower id) so planet/station identity survives small impacts and
   content references stay stable. Rejected alternative also prevents
   HUD/visual flicker.
7. **Collision filter as a `Body` field or a `HashMap` layer map:** breaks
   `Body` serde/struct compatibility and risks nondeterministic iteration;
   chose per-call plain `CollisionFilter` plus `BTreeMap`/`BTreeSet` and
   dynamic attachment checks.
8. **Docked pairs excluded by removing bodies:** rejected by PLAN §2.2;
   deleting breaks IDs, saves, HUD, and attachment math. Pinning plus filter
   exclusion achieves the same result.
9. **Snapping the ship to port-local zero on capture:** rejected by
   `capture_no_teleport`; storing the residual pose keeps continuity and the
   constraint still holds a constant port-local pose. Seating, if ever
   wanted, is a bounded explicit config/visual step, not hidden teleport.
10. **Stateless re-fire suppression (one-substep stamp only in a local
    variable):** rejected; sliding contacts need persistence across substeps
    and snapshots. `ContactState` on `PhysicsWorld` is the minimal persistent
    solution and serializes with the world.
11. **Port data stored on `Body`:** rejected for the same serde/ownership
    reasons as filters; `AttachmentState` keys ports by carrier `BodyId`, and
    `port_state` reads the carrier's barycentric state.
12. **Full non-spherical collider/GJK/EPA or hyperbolic rotation in v0.2:**
    out of scope; `Collider` enum + `toi_colliders` seam is the extension
    point, and sphere geometry remains Newtonian/speed-invariant per ADR-0004.

## 6. Consequences

**Docking:** A procedural station is an ordinary gravitating `Body` with one
or more `DockPort` entries authored in content; capture is a pure f64 gate
(distance/lateral/speed/alignment + dwell), attachment is a pinned constraint
with recorded residual pose, and undock restores exact carrier point velocity
(`v_carrier + ω × r`) plus optional separation velocity. No demo-only
teleport or Transform-space logic exists. Spinning stations are already
supported by the `ω × r` math (tests prove it; content sets `ω = 0` in v0.2).

**Landing:** Ship-vs-surface contact is the same inelastic stop/slide solver
with no penetration at substep end; a landed/anchored state can later reuse
the attachment constraint with a surface port/frame (f64 only). Full body
attitude/terrain/nested frames remain v0.3+ and are additive behind the same
seams.

**Destruction/fragmentation:** v0.2 implements inelastic merge only; kinetic
energy loss is documented and accepted. `ContactEvent` carries point, normal,
pre-impact relative speeds, and outcome, so a future policy can intercept
merge/impulse events and spawn fragments via `world.remove`/`add`; the
`Collider` enum and all-pairs contact scan extend to new shapes and child
bodies without changing the snapshot or filter contracts.

**Costs/risks:** all-pairs contact scanning is O(N²) but N≈254 (≈32k pairs)
and the swept prefilter is cheap next to gravity; the trial-integration loop
adds up to 3 force evaluations per contact resolution (max 4 per substep),
only in substeps that actually hit something. Persistent contact/attachment
state must be included in snapshots and kept deterministic (BTree only).
Pinning a docked child means its gravity contribution is omitted and the
carrier absorbs its momentum (test-particle approximation, explicit and
tested). Attached children are shielded from third-body contacts in v0.2;
that is a documented simplification.

## 7. Compatibility notes and contradictions resolved

- **PLAN §2.1 seam vs current `collision.rs`:** PLAN names
  `advance_with_contacts(world, dt, config, filter)` as a system-wide contact
  API and requires body-body merges, but the implemented `earliest_impact`
  /`CollisionGrid::query` are ship-centric (single `ship_id`, no body-body
  pair discovery), and the frozen `CollisionEvent` has no contact `point` or
  outcome. Resolution: keep the frozen APIs source-compatible and add
  `contact.rs` with its own all-pairs scan and `ContactEvent`; `contact.rs`
  calls the frozen `time_of_impact` narrow phase but does not route through
  `earliest_impact`. The ADR signature splits out `StepConfig` so the frozen
  `StepConfig` contract is untouched.
- **`external_accel` trap:** PLAN says "do not zero `external_accel` inside
  the contact loop", but the current integrator zeroes `external_accel` at the
  end of every `step_yoshida4_cached` call. Resolution in §1.3: snapshot
  `external_accel` before the loop, restore it before every trial/partial
  integration, and zero once after the logical substep. No integrator semantic
  change is needed.
- **Body attitude/port math:** PLAN §2.2 writes `x_port = x_cm + R·offset`
  with an `angular_velocity` field, but `Body` currently carries no attitude
  or angular velocity. Resolution: ports carry `frame` and `angular_velocity`
  in `AttachmentState`; carriers use `R = identity` in v0.2 and the helpers
  keep the general `R`/`ω × r` form for future attitude support. The
  approaching ship's attitude is supplied in f64 via `ApproachState::frame`,
  never from render `Transform` f32.
- **ID allocator bug:** `PhysicsWorld::add` currently leaves `next_id`
  behind when a body is added with an explicit non-zero `BodyId`, so a later
  auto-allocation can collide; the v0.2 contract requires `next_id =
  max(next_id, body.id.0)` on every add and a load-time max resync.
- **`CollisionGrid` vs ADR-0004:** ADR-0004 recommended an O(N²) swept broad
  phase while `collision.rs` implemented the research brief's spatial hash.
  Frozen `CollisionGrid`/`earliest_impact` remain as-is; `contact.rs` uses
  the deterministic O(N²) scan (needed for body-body pairs anyway) and keeps
  `CollisionGrid` only for compatible ship-only callers/tests.
