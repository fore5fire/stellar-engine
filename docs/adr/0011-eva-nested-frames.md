# ADR-0011: EVA, nested frames, and suit physics

- **Status:** Proposed (design contract for v0.3; no code changes in this ADR)
- **Date:** 2027-01-06
- **Depends on:** ADR-0002 (units, f64 barycentric state, presentation-only
  `FrameOrigin`), ADR-0003 (Yoshida-4 / `external_accel` semantics),
  ADR-0004 (sphere TOI), ADR-0006 (contacts, filters, attachments, pinned
  children, snapshot state), ADR-0007 (versioned snapshots, determinism
  scope), ADR-0008 (perf budget, presentation-only LOD), ADR-0009 (server
  authority, deferred replication).
- **Inputs read:** `requirements.md` (EVA, seamless transitions, first-person
  walking, artificial gravity), `docs/PLAN-v0.2.md` (§2.2, §5.4, §5.6),
  `docs/adr/0002-units-and-frames.md`, `docs/adr/0006-contacts-and-attachments.md`,
  `docs/adr/0007-snapshot-schema.md`, `docs/adr/0009-networking.md`,
  `crates/stellar-engine/src/render/frame_origin.rs`,
  `crates/stellar-physics/src/body.rs`, `docs/architecture.md`,
  `docs/research/collider-shapes.md`, `docs/research/docking-nav.md`,
  `docs/research/atmosphere.md`.
- **Note:** `docs/research/eva.md` did not exist at the time of writing
  (a glimmer research agent was writing it concurrently). This ADR is
  self-contained; it should be cross-checked against that brief when it lands,
  and any disagreement is resolved in favour of the contracts frozen here
  unless a later ADR supersedes them.

## Context

v0.2 ships a ship-as-body in a barycentric f64 world, a presentation-only
`FrameOrigin` (translation of one render frame, recentred on the ship past
`1e6 m`), contacts + attachments (ADR-0006), and a sphere-only collision
seam. `requirements.md` asks for seamless EVA, first-person walking on
ships/stations/worlds, seamless space↔planet↔station transitions, and
different artificial-gravity types.

Three things are missing and must not be bolted on:

1. **Nested frames.** A single barycentric origin cannot simultaneously keep
   a planet at `~1e6 m`, a walking suit at metre precision, and a rotating
   station surface stable. We need a frame *hierarchy* while `FrameOrigin`'s
   v0.1/v0.2 callers must keep compiling and behaving identically.
2. **A suit that is not the ship.** The ship is a 3000 m/s², 1 s-substep
   n-body body; a 100 kg person walking at 2 m/s needs metre-scale integration,
   traction on a spherical surface, a tether, and gravity from every nearby
   body. Putting the suit through the ship's integrator at human scale would
   both explode the frame budget (60× the substep cost for 254 bodies) and
   make contact/collision hopelessly coarse.
3. **Terrain collision.** Today a body is a sphere (`Body.radius`). A
   landing/walking surface is sphere-approximate first, real triangle mesh
   later; the seam between the two must exist from day one.

This ADR freezes the frame stack, the suit body/controller, the terrain
collision seam, and the v0.3 sequencing. It deliberately leaves interior
rooms, vehicles, and mesh terrain to later milestones.

## Decision summary (the three load-bearing choices)

1. **Frames are a derived rigid hierarchy over the one barycentric f64
   universe; `FrameOrigin` stays the compatibility projection of the active
   frame's translation.** `FrameId` is `System | Body(BodyId) | Surface(BodyId,
   anchor)`; every frame resolves each frame to a rigid `FramePose { origin:
   DVec3, rotation: DQuat }` in barycentric f64. The active render frame is
   switched atomically in one frame update, with hysteresis, never lerped,
   and never feeds back into physics. Physics and gameplay invariants
   (contact, gravity, capture, walking) are computed in barycentric f64, never
   in a local frame.
2. **The suit is a local actor, not an n-body body: authoritative barycentric
   f64 state, `Kind::Agent`, excluded from the n-body Yoshida step and
   advanced by a dedicated `suit` module at a human fixed micro-substep
   (≤ 1/60 s), with gravity sampled from the celestial bodies, test-particle
   (no back-reaction), plus thrust, one-sided tether constraint, and a
   grounded spherical-surface walk controller. Planetary gravity comes from
   the existing n-body field; rotating gravity comes from real contact with a
   spinning surface (`ω × r`); magnetic/plated gravity is an explicit,
   suit-only body-frame force, never a term in the gravity kernel.**
3. **Terrain is a `SurfaceProbe` seam over the existing `Collider` enum:
   analytic sphere (`Body.radius`) in v0.3, triangle-mesh BVH later.** Suit
   contact/walk queries never call `time_of_impact` directly; they ask the
   surface probe for closest-surface normal/point/surface velocity, whose
   sphere implementation delegates to the frozen quadratic. Mesh terrain
   changes the probe, not the suit controller.

## 1. Frame stack

### 1.1 Frame vocabulary

Frames are coordinate systems, not physics state. They are derived from
`PhysicsWorld` + content data; they are never authoritative and never
serialised (only the *selection policy* and the surface anchor if authored
are, see §1.5).

```rust
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug,
         Serialize, Deserialize)]
pub enum FrameId {
    /// PhysicsWorld barycentric frame (the only physics frame).
    System,
    /// Body-centred *body-fixed* frame: origin = body position, axes = body
    /// attitude (identity while attitude is absent; §1.2).
    Body(BodyId),
    /// Local tangent/ENU frame at an authored point on a body's surface.
    Surface { body: BodyId, anchor: SurfaceAnchor },
}

/// Surface anchor stored in body-fixed unit-sphere coordinates (f64), not
/// in lat/lon degrees, so there are no pole singularities or trig in the
/// hot path. `normal` must be unit length; `tangent` is an orthonormalised
/// reference (e.g. from a fixed seed or a body-fixed "north" projection).
#[derive(Copy, Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SurfaceAnchor {
    pub normal: DVec3,   // body-fixed unit radial direction (point on sphere)
    pub heading: DVec3,  // body-fixed unit tangent defining local +X/forward
}

/// Rigid transform of a frame relative to the barycentric system frame.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct FramePose {
    pub origin: DVec3,    // barycentric position of the frame origin, f64 m
    pub rotation: DQuat,  // frame-local -> barycentric orientation
}
```

The hierarchy is strictly three deep:
`System` → `Body(body)` → `Surface(body, anchor)` (a `Surface` pose is
composed from the `Body` pose and the anchor point: origin =
`body.position + R_body * normal * surface_radius(body, anchor)`, axes =
`(heading, up × heading, up)` rotated by `R_body`). No arbitrary frame
parent graph in v0.3: it is a closed enum, exhaustively matched, no
`Arc`/hash lookups, and cannot form cycles. A future local-station-room
frame extends the enum additively without changing existing resolution.

Resolution is pure f64 and deterministic:

```rust
pub fn frame_pose(world: &PhysicsWorld, frame: FrameId) -> Option<FramePose>;
pub fn to_frame(pose: &FramePose, barycentric_pos: DVec3) -> DVec3;  // f64 local
pub fn from_frame(pose: &FramePose, local_pos: DVec3) -> DVec3;      // f64 barycentric
```

`Body` currently has no attitude; v0.3 adds it as an additive side table on
`PhysicsWorld`, not as `Body` fields (preserving ADR-0006's `Body` serde /
struct-literal contract):

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BodyAttitude {
    pub orientation: DQuat,       // body-fixed -> barycentric; default identity
    pub angular_velocity: Vec3d,  // rad/s, barycentric; default zero
}

// On PhysicsWorld, #[serde(default)]:
pub attitudes: BTreeMap<BodyId, BodyAttitude>,
```

This is the same shape ADR-0006 §2.1 already anticipated for ports
(`R_c` + `ω × r`): port math, surface velocity, and surface frames all read
one attitude lookup. Content in v0.3 may keep planets non-rotating
(`ω = 0`) while the math and tests support spin; rotating habitats set
`ω ≠ 0`.

Surface radius: for the sphere-era surface, `R_surface = body.radius`
(the same number collision already uses). A future `TerrainProfile` may add
relief; `frame_pose(Surface)` and the surface probe share one `surface_radius`
lookup so the walking frame and the collider can never disagree.

### 1.2 `FrameOrigin` compatibility (do not break v0.1/v0.2 callers)

`FrameOrigin` is frozen by PLAN §5.4 and ADR-0002: resource semantics and
methods `new`, `to_local`, `from_local`, `recenter_around`,
`maybe_recenter_around`, `DEFAULT_RECENTER_DISTANCE_M` stay exactly as
implemented, translation-only, `System` frame.

The generalisation is additive:

```rust
/// Active render frame: derived each frame from the focus policy and mirror
/// of the FrameOrigin resource. Rigid (translation + rotation).
#[derive(Resource, Clone, Copy, Debug)]
pub struct ActiveFrame {
    pub id: FrameId,
    pub pose: FramePose,       // barycentric pose, f64
    pub local_scale: f64,      // always 1.0 in v0.3 (reserved, unused)
}

impl ActiveFrame {
    pub fn to_local(&self, pos: DVec3) -> Vec3;          // f64 diff, rotate, one f32 cast
    pub fn to_local_rotation(&self, q: DQuat) -> Quat;   // f32 local orientation
    pub fn from_local(&self, local: Vec3) -> DVec3;      // inverse
    pub fn origin(&self) -> DVec3;                       // barycentric origin
}
```

Compatibility rules:

- `FrameOrigin` remains present and is **kept in sync** with the active
  frame's `origin` whenever the active frame is `System` (or any frame whose
  rotation is identity). Legacy systems (`sync_body_transforms`,
  lighting, starfield, HUD) that only know `FrameOrigin` keep working; when
  an active frame has non-identity rotation (a body-fixed/surface frame they
  do not understand), they must not be the ones rendering the world — the
  frame-aware path owns all world visuals. Concretely, `sync_body_transforms`
  and `sync_star_lights` are migrated to `ActiveFrame` in the same wave and
  `FrameOrigin` is exposed as a derived view (`FrameOrigin::from_pose`) so
  there is exactly one source of truth. `FrameOrigin` methods remain
  translation-only; no rotation is added to it.
- `FrameOrigin::to_local`/`from_local` keep their exact current behaviour and
  tests; they are documented as the `System`/translation-only special case of
  `ActiveFrame::to_local`.
- Physics APIs never take a `FrameId` or `FramePose`. Gameplay queries that
  want local coordinates (e.g. camera-relative eye position, surface slope,
  HUD) resolve `frame_pose` in f64 and convert at the boundary. `physics` crate
  gains **no** dependency on the engine's frame types; `FrameId`/`FramePose`/
  `frame_pose` live in `stellar-engine` and compute poses from public
  `PhysicsWorld` accessors + the attitude side table exposed through physics
  accessors. (If a suit-facing solver needs a local query it takes plain
  `DVec3` normal/tangent vectors, not `FrameId`.)

### 1.3 Which frame is active (focus policy)

The active render frame is chosen each frame from the focus pose (camera or
suit/ship anchor, in barycentric f64) before any transform/camera sync:

- **System** — default in space; origin policy remains
  `maybe_recenter_around(focus)` with the existing `1e6 m` threshold.
- **Body(b)** — when the focus is within `100 × R_b` (or within `10 ×` the
  largest orbital separation if smaller) of body `b` and no surface frame
  applies. Origin is `b.position` each frame for free (rigid, f64); no
  threshold logic needed. This frame is also the natural one for docked /
  close station approaches if desired, but docking math stays barycentric.
- **Surface(b, anchor)** — when `b` has a surface and the focus altitude is
  below the entry altitude `H_enter` (default `5 km` for pocket planets, or
  `0.05 × R_b` if larger; content-configurable), the active frame is a
  surface frame anchored at the sub-focus point on `b`'s sphere: project the
  focus position radially onto the surface, convert to body-fixed unit
  normal, build a `SurfaceAnchor` with a tangent fixed by projecting the
  current camera forward (or a body-fixed heading reference at the poles /
  when degenerate; tests cover the pole case). The frame origin is the
  surface point under the focus, so local coordinates are metres (eye height
  ~1.7 m), giving f32 sub-millimetre precision and a stable first-person
  camera.

**Transition policy (hysteresis, atomic, no blending):**

- **Enter/leave with hysteresis.** Frame rank is chosen by scale with bands:
  `System↔Body` uses an enter/exit threshold ratio of 1.25 (leave `Body` at
  `125 × R_b`, enter at `100 × R_b`); `Body↔Surface` enters at altitude
  `≤ H_enter` and leaves at `≥ H_exit = 1.2 × H_enter` (default leave ~6 km).
  Altitude is computed in barycentric f64 (`|p − b.position| − R_surface`),
  never from f32 local coords. This prevents flip-flop on the boundary.
- **Surface anchor tracking.** While in `Surface`, the anchor is the
  sub-focus surface point. It is recomputed when the focus has moved more
  than `ANCHOR_REBASE_M` (default 50 m) *tangentially* from the anchor point,
  using the same hysteresis (rebase threshold, don't re-snap every frame).
  Re-anchoring is a pure f64 change of the frame origin applied to camera and
  all visuals in the same frame update. A small f64 anchor offset is kept in
  the active-frame state so the current rendered geometry stays continuous;
  in practice rebasing at 50 m produces a smaller f32 rounding change than
  one pixel at metre scale.
- **Atomic switch.** A frame change is executed as one step in the render
  update order: (1) compute focus barycentric position/orientation in f64
  from physics/interpolation state, (2) select/derive the new `FramePose`,
  (3) switch `ActiveFrame` and `FrameOrigin`, (4) recompute every visible
  transform and camera local pose from f64 state in the new frame, (5)
  render. No system may observe the old origin with the new camera or vice
  versa.
- **No cross-frame interpolation or blending.** Fixed-step render
  interpolation interpolates **in barycentric f64 between the two physics
  endpoints** (using one frame for both endpoints), then converts the
  interpolated pose into the current `ActiveFrame`. Never lerp f32 local
  transforms computed against different frames, and never cross-fade two
  frames: a frame switch is an exact rigid change of coordinates, not a
  visual effect. The camera's barycentric position does not change during a
  switch; if it appears to jump, the frame step order is wrong.
- **Origin-on-focus snapping is allowed and preferred for first person**:
  snapping the surface origin exactly onto the current sub-focus point keeps
  the player at local `(0, 0, ~eye height)`; swimming only appears when some
  systems retain local coordinates from the previous origin. The per-frame
  transform sync is the *only* way local coordinates are produced.

### 1.4 Physics never lives in a non-inertial frame

All authoritative state and invariants are barycentric f64. `FrameId` exists
for presentation, camera, input mapping, and read-only queries (surface
normal, slope, local HUD). In particular:

- Gravity, integration, contacts, attachments, tethers and capture gates are
  computed in barycentric f64 (ADR-0006 rules carry over unchanged).
- Walking on a rotating surface is **not** integrated in body-fixed/rotating
  coordinates with Coriolis/centrifugal/Euler terms; the suit is integrated
  in barycentric f64 and the surface constraint supplies the real contact
  force and matches the surface point velocity `v_surface = v_cm + ω × r`
  (§2.5). Rotating-frame formulas, if used at all, are HUD/guidance only
  (same rule as `docs/research/docking-nav.md` §0.5/§2.3).
- Contact/attachment/walk results must be bitwise identical under any change
  of `ActiveFrame` (tested: `frame_switch_does_not_change_physics`,
  `surface_query_invariant_under_frame_origin`). If a result changes when the
  camera frame changes, the frame leaked into physics.

### 1.5 Serialisation and determinism

`FrameId`, `FramePose`, `SurfaceAnchor` and `ActiveFrame` are derived
presentation state and are **not** in the snapshot (ADR-0007 §2 already
excludes `FrameOrigin`/camera). Snapshots store authoritative physics state
(including the suit and attitude side tables, §2.6) plus any *authored*
content anchors/terrain profiles via the demo content spec/seed. On load the
active frame and surface anchor are recomputed from the restored focus pose
and content spec; the test `load_recomputes_render_frame` saves in a surface
frame and loads in a fresh app, asserting the recomputed frame gives the same
physics-to-local positions within the f32 bound.

Determinism: frame selection uses only f64 comparisons on barycentric
positions (no f32), fixed thresholds, deterministic tie-breaks (`FrameId`
ordering: prefer `Surface`, then `Body`, then `System` if two bodies are
equally near — or the content-assigned primary body; tests pin the rule). No
HashMaps in frame resolution; attitude lookups are `BTreeMap`.

### 1.6 Acceptance tests for the frame stack

Headless (`stellar-engine`, `MinimalPlugins`, no GPU):

- `frame_origin_methods_unchanged`: all existing `frame_origin` tests stay
  green; `FrameOrigin` new/to_local/from_local/recenter/maybe_recenter
  signatures and values unchanged.
- `frame_pose_system_body_surface_chain`: construct a body at `1e9 m` with
  attitude, resolve `System`/`Body`/`Surface`; assert composition matches an
  independent f64 reference with error `< 1e-9 m` for the frame poses and
  that a point 1 m above the surface is at local `(0, 0, 1)` up to anchor.
- `surface_frame_is_metre_precise`: at body at `1e9 m`, surface frame local
  transforms for a 1.7 m eye and a 2 m prop round-trip through f32 with error
  `≤ 1e-5 m` (contrast `Body` frame ~0.0625 m at `1e6 m`).
- `frame_transition_is_continuous`: simulate descending from `Body` frame to
  `Surface` frame at the hysteresis band; assert the barycentric camera has
  no jump and the rendered local position changes only by the f32 rounding
  bound (`frame_switch_no_jump`); leaving and re-entering does not flip-flop
  on a camera hovering at `H_enter`.
- `frame_switch_does_not_change_physics`: run 100 steps with active frame
  switching every step across `System`/`Body`/`Surface`; world state is
  bitwise identical to a run with a fixed frame.
- `pole_anchor_is_finite`: anchors at both poles and with `heading`
  degenerate produce a finite orthonormal tangent basis (no NaN).
- `render_screen_matches_reference`: after the frame refactor, the v0.2
  verification scenes A/B/C produce the same positions within f32 rounding
  (screenshot parity); `FrameOrigin` callers keep working.

## 2. Suit physics

### 2.1 Why not just another n-body body at the ship's substep

The world substep is `1.0 s` (demo `SUBSTEP`) because the pocket-system orbits
need it; walking, thrust blips, contact and tether at metre scale cannot be
resolved at `1 s`. Lowering the global substep to `1/60 s` multiplies the
O(N²) n-body force cost by 60 and blows the ADR-0008 Medium budget.
Conversely, integrating the suit with the same Yoshida-4 step as planets
makes contact/hysteresis operate on metre motion over a second (hundreds of
metres of walking), which is unusable.

**Decision:** the suit is a *local actor*: authoritative barycentric f64
state, shelled as a `Body` of a new `Kind::Agent` so ids, filters,
snapshots, queries and future networking share one identity, but excluded
from the n-body integrator and advanced by a dedicated `suit` module in
deterministic micro-substeps over each macro substep.

### 2.2 Data model (all additive, `stellar-physics::suit`)

```rust
// New Kind variant (additive; old snapshots still deserialize):
//   Kind::Agent

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SuitConfig {
    /// Human-scale fixed micro-substep, s. Default 1/60.
    pub micro_dt_s: f64,
    /// Jetpack acceleration (m/s²) at full thrust. Pocket-scale default
    /// 10.0 m/s² (configurable; analog throttle, no speed cap).
    pub thrust_accel: f64,
    /// Walking tangential acceleration, m/s². Default 8.0.
    pub walk_accel: f64,
    /// Max grounded walking speed, m/s. Default 4.0 (grounded servo only;
    /// it never clamps free-flight velocity — the no-speed-limit rule holds).
    pub walk_speed_max: f64,
    /// Maximum slope (cosine of max angle from local up) the suit can walk
    /// up. Default cos(50°) = 0.6427876096865394.
    pub max_walk_slope_cos: f64,
    /// Grounding probe distance beyond the sphere surface, m. Default 0.25.
    pub ground_snap_m: f64,
    /// Standing eye height above the surface, m. Default 1.7.
    pub eye_height_m: f64,
    /// Jump / push-off speed, m/s. Default 3.0.
    pub jump_speed: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SuitState {
    pub config: SuitConfig,
    /// Jetpack/hand intent already resolved to barycentric acceleration and
    /// torque-free attitude input? No: intent is stored as body-local thrust
    /// + look direction (f64) so snapshots replay deterministically.
    pub local_thrust: Vec3d,       // suit-local, magnitude 0..=1 normalized
    pub look_orientation: Quatd,   // suit-local -> barycentric (f64)
    pub grounded: Option<GroundState>,
    pub flags: SuitFlags,          // jetpack enabled, mag-boots, etc.
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroundState {
    pub body: BodyId,              // supporting body (sphere/terrain)
    pub normal: Vec3d,             // barycentric unit up at contact
    /// Surface point velocity at the last contact (barycentric), for
    /// moving/rotating surfaces (v_cm + omega x r). Diagnostic/replay only.
    pub surface_velocity: Vec3d,
    pub since_s: f64,
}

// On PhysicsWorld, #[serde(default)]:
pub suits: BTreeMap<BodyId, SuitState>,
pub attitudes: BTreeMap<BodyId, BodyAttitude>,   // §1.2 (shared)
pub tethers: BTreeMap<BodyId, Tether>,           // keyed by child/endpoint
```

A suit body (`Kind::Agent`) is allocated a normal monotonically increasing
`BodyId`, has a real mass (default 100 kg) and a collider sphere of radius
~0.4 m (capsule later through the `Collider` enum). It is present in
`world.bodies` so it snapshots/queries/filters uniformly, and it is skipped
by the n-body free-body step exactly like attached children (ADR-0006 §2.4).
Its back-reaction on celestial bodies is neglected (test-particle
approximation, same documented approximation as docked ships). Contact
filters treat `Kind::Agent` as its own class: `agent_vs_body = true`,
`agent_vs_ship = true` (v0.3 sphere contact), `agent_vs_agent = false`
(single suit in v0.3; future NPCs flip it).

### 2.3 Integration: macro/micro split

Per macro substep `dt` (the existing `SUBSTEP`, 1 s) the world advances the
celestial bodies with the frozen `world.step` / `advance_with_contacts`
(path unchanged, suit skipped). Then `suit::advance_suits(world, dt, ...)`
advances each suit in `n = round(dt / micro_dt)` deterministic micro-steps
(ceil, with the last micro-step shortened; `dt` itself fixed so `n` is fixed
for a given config, e.g. 60 for 1 s at 1/60 s). Each micro-step:

1. **Gravity field.** Evaluate the suit's gravitational acceleration from
   *all* world bodies (same formula and softening as `force.rs`; reuse the
   reference implementation, not a second gravity kernel). Celestial positions
   are held fixed at the macro endpoint for the micro-stepping window (the
   error over 1 s of orbital motion is tiny relative to suit scales; the
   alternative, re-evaluating N-body forces per micro-step, defeats the
   multi-rate split). Optionally interpolate celestial state linearly from
   the macro start/end for the micro window — choose **held macro-endpoint
   state** for bitwise simplicity and determinism; document that this is a
   1 s frozen field and that nearby-body tidal variation over 1 s is below
   suit tolerance (test `suit_freefall_matches_reference` against a fine
   single-step reference for a 100 kg test particle in the 254-body field
   within the stated bound).
   The *gravity of nearby bodies* is therefore automatic: the suit feels
   the planet, moons, stars, and any asteroid in the world; only bodies with
   `mass` below the demo's `MIN_GRAVITATING_MASS` are excluded by the world
   itself.
2. **Jetpack thrust.** `a_thrust = R_suit · local_thrust * thrust_accel`
   (suit-local vector rotated by the f64 suit attitude); analog intent, no
   speed cap, no drag. Applied as an impulse `a·micro_dt` in the micro-step
   (same semantics as `external_accel` in the Yoshida kick, but local to the
   suit solver).
3. **Tether constraint** (§2.4) if attached and taut.
4. **Surface/contact solve** (§2.5, §3): sphere-approx TOI against terrain
   and other bodies; grounded controller.
5. **Advance** suit position/velocity with the combined acceleration using
   the same integrator order (symplectic kick-drift-kick over the micro-step
   or Yoshida-4; micro-step is small enough that either meets tolerance —
   choose leapfrog-2 for the actor and test energy/Kepler agreement on a
   floating suit; the macro n-body integrator is untouched).

All f64, deterministic, no HashMap, fixed micro-step count. Suit thrust
intent (`local_thrust`, `look_orientation`) is f64 and lives in
`SuitState` (snapshot state), not in a render `Transform`; the demo drives it
via a `SuitIntent` resource analogous to `ShipIntent`.

Time warp: macro substeps scale with warp (existing accumulator); micro-step
count per macro substep is fixed, so a warp-1000 frame still runs 60 micro
steps per macro step and the budget warning applies. On-foot mode may cap
warp in the demo UI (policy, not physics) to keep the frame budget honest.

### 2.4 Tether

Tether is a one-sided distance constraint between a suit (child) and an
anchor, implemented in physics, not as a spring in the demo:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tether {
    pub child: BodyId,
    pub anchor: TetherAnchor,
    pub max_length_m: f64,
    /// Optional restitution on taut impact with the limit; default 0.
    /// (Rope is inelastic at full extension; elastic tethers are config.)
    pub restitution: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TetherAnchor {
    /// Fixed point in a body's body-fixed frame; world point = x_c + R_c * offset,
    /// point velocity = v_c + omega_c x r (same moving-frame rule as ports).
    BodyPoint { body: BodyId, offset: Vec3d },
    /// Another body's centre (e.g. tether to a dock port's carrier or ship).
    Body(BodyId),
}
```

- Satisfied at each micro-step in barycentric f64: compute anchor world
  point/velocity from the carrier's current pose (including `ω × r`, exactly
  like `port_state`), `d = x_suit - x_anchor`, if `|d| > max_length`: project
  the suit back to the sphere of radius `max_length` around the anchor and
  remove the outward radial relative velocity (mass-weighted if the anchor
  moves with a finite-mass body? The anchor carrier is not pulled — suit is a
  test particle, so project the suit only; document this), with optional
  restitution along the radial normal. Slack tethers apply no force; there is
  no compression (one-sided inequality).
- Tether plus terrain contact: tether projection happens before the surface
  solve; if a taut tether would pull the suit through terrain, the surface
  constraint wins in that micro-step (resolve surface penetration after
  tether projection; iterate once; record a `TetherBlocked` diag flag). This
  keeps the invariant "the player never ends inside terrain".
- Tether to a spinning carrier (rotating habitat): anchor velocity includes
  `ω × r`, so the suit is dragged by the rotating anchor correctly without
  any fictitious force; the radial velocity removal is in barycentric f64.
- `world.remove`/merge cleanup releases tethers referencing removed bodies
  (same rules as ADR-0006 §2.6). Tethers live in `PhysicsWorld` (snapshot,
  deterministic) and are replayed bitwise (`save_with_tether_roundtrip`).
- Visual rope rendering is presentation-only and reads the two barycentric
  endpoints through the active frame.

### 2.5 First-person walking on spherical surfaces

Grounded locomotion is a constraint/controller inside the suit micro-solver,
not a rotating-frame integration:

- **Local frame.** `up = normal = normalize(p − body.position)` for a
  spherical body (later the surface probe's normal, §3). `forward` is the
  look direction projected onto the tangent plane
  (`f = normalize(look − (look·up) up)`); if degenerate (looking straight
  up/down), fall back to the previous forward projected, then to a
  deterministic tangent from the body-fixed axes. Camera/render orientation
  is built in f64 from `(forward, up)` and only then converted to f32 local.
- **Grounding.** The suit is grounded on body `b` when the sphere probe
  reports distance to surface `≤ ground_snap_m` (or a contact with `b` is
  active) and the suit's relative velocity to the *surface point* is
  compatible with contact (not separating faster than `jump_speed`). While
  grounded, store `GroundState { body, normal, surface_velocity }`.
- **Support / no sliding into the planet.** Grounded motion is held on the
  surface by a spherical position constraint applied after the free
  micro-step in barycentric f64: project the suit to radius
  `R_b + suit_radius` along the current radial direction when it would
  penetrate, and remove the inward radial relative velocity against the
  surface point (the contact solver also does this; the grounded controller
  reuses the same surface probe so the two agree). Gravity of the body is
  what keeps the suit pressed onto the sphere; there is no fake "down force".
- **Traction / walking.** Unlike the v0.2 inelastic contact solver (which
  preserves full tangential velocity and has no friction), grounded walking
  needs traction. The controller drives the *tangential velocity relative to
  the surface point* toward the desired walk velocity
  `v_want = (forward * input_fwd + right * input_right) * walk_speed_max`
  (analog, clamped only on the grounded servo, never on free flight) using
  `a = (v_want − v_rel_tangent) * k` clamped to `walk_accel`, projected onto
  the tangent plane and applied in barycentric f64. On steep slopes
  (`normal · up < max_walk_slope_cos`) traction is disabled and the tangent
  gravity component makes the suit slide (natural EVA/terrain behaviour);
  slope is measured against the surface normal from the probe.
- **Surface velocity / rotating bodies.** `v_rel = v_suit − v_surface`,
  where `v_surface = v_body + ω_body × (p − x_body)` (zero ω in v0.3 demo
  planets, supported/tested for spinning stations and future rotating
  planets). Walking means matching the floor's point velocity when grounded,
  so a suit standing on a spinning station is carried with it by real
  contact/traction, not by parenting to a transform.
- **Jump / push-off.** On jump, clear `grounded`, add `up * jump_speed` to
  barycentric velocity; free flight resumes (§2.3 without the grounded
  servo). Re-ground on the next micro-step when the probe finds support.
- **First-person camera.** Eye barycentric position =
  `p_surface_point + normal * eye_height` (f64); camera local pose derived
  from the active `Surface` frame. Head bob/camera smoothing is presentation
  only and never writes back to physics.
- **Step handling / terrain.** Sphere-first: the suit is a point-ish sphere
  on a perfect sphere; there are no stairs or rocks yet. Mesh terrain later
  supplies per-point normals through the same probe (slope limits work
  unchanged).

### 2.6 Artificial gravity types

The requirements ask for different kinds of artificial gravity. Model them
as distinct *sources* with one downstream interface (a `down`/support model
for the grounded controller), while keeping barycentric Newtonian physics
authoritative:

| Type | Source | Mechanics | v0.3 status |
|---|---|---|---|
| **Planetary** | Existing n-body gravity from all bodies | Free acceleration in `suit` gravity field + spherical support contact; `up` = radial normal from the ground body | **v0.3** (default) |
| **Rotating / centrifugal** | A body with `BodyAttitude.angular_velocity ≠ 0` (spinning habitat/station) and an interior/surface collider | Real contact: floor point moves at `v_cm + ω × r`; suit friction/traction matches that velocity; the contact normal force *is* the centripetal acceleration. No fictitious force in integrator. `up` points from the surface toward the spin axis (inner surface) or radial (outer surface), supplied by the collider/surface model | **math in v0.3, content + inner-surface collider in v0.4** (sphere outer-surface spin works in v0.3; inner ring/habitat geometry needs mesh/ring colliders, deferred) |
| **Magnetic / gravity plating / mag-boots** | Explicit `SurfaceGravityField` authored on a body or surface frame (`{ body, offset/direction, strength_accel, falloff }`) | A suit-only local acceleration applied in the suit micro-solver when the suit is within the field's region (and always for mag-boots when grounded/within snap distance). Not added to `force.rs`, not felt by n-body bodies or debris unless separately opted in. Direction can be the surface normal ("down" to a plating) regardless of the body's real gravity | **v0.3** (simple uniform field + mag-boots flag; configurable per body/surface) |

Interface:

```rust
/// What the grounded controller needs: a support direction and an available
/// normal force. The field decides which body/surface is "down" and whether
/// the suit can stand (e.g. mag-boots on a plating override the radial normal).
pub enum GravityKind {
    Planetary { ground: BodyId },
    Rotating { ground: BodyId },   // derived from attitude omega != 0
    Magnetic { ground: BodyId, field: SurfaceGravityField },
}

pub fn effective_gravity(
    world: &PhysicsWorld,
    suit: BodyId,
    config: &SuitConfig,
) -> Vec3d; // barycentric acceleration used by the suit micro-step
```

Rules:

- Planetary and rotating gravity are *not* implemented by adding an extra
  acceleration in the suit solver: free-fall acceleration is always the
  existing n-body field (`force.rs`); rotating "gravity" emerges from contact
  with the spinning floor. The suit solver only adds thrust, tether, and the
  explicit magnetic/plating field.
- A magnetic/plating field is a suit-local force; it must be deterministic
  and snapshot-serialised as part of content/suit state. It is exposed in
  `SuitState`/content config via `BTreeMap` keys, never a global mutable
  field.
- All three types feed the same `up = probe normal` + `down acceleration`
  walking controller; switching gravity type (e.g. stepping from a station
  plating into weightlessness on EVA) is just grounded→free-flight state
  changes, no physics special-casing.

### 2.7 Suit acceptance tests (headless, `stellar-physics`)

- `suit_skipped_by_nbody_step`: adding a `Kind::Agent` suit with
  `SuitState` leaves celestial trajectories bitwise unchanged vs the same
  world without the suit; the suit itself advances only via `advance_suits`.
- `suit_falls_on_planet`: from 10 m above a sphere, suit lands on the
  surface, `grounded = Some(planet)`, does not penetrate, does not bounce
  (restitution 0), and its contact point matches `toi_colliders` sphere.
- `suit_feels_all_bodies`: with a moon nearby, free-fall acceleration equals
  `compute_accelerations` on a test particle at the same point within
  tolerance; `MIN_GRAVITATING_MASS` exclusion matches the world.
- `thrust_is_analog_and_unclamped`: thrust impulse changes velocity by
  `R_suit * local_thrust * thrust_accel * dt`; no speed cap at any speed.
- `walk_on_sphere_follows_curvature`: 100 s of walking at 4 m/s around a
  planet keeps altitude within `suit_radius + ground_snap_m` of the sphere
  and accumulates measured great-circle distance; no drift/tunnelling at
  the poles; slope > limit slides instead of walking.
- `walk_matches_spinning_surface_velocity`: spinning body (`ω ≠ 0`), suit
  grounded moves with the floor point velocity `v_cm + ω × r` and walking
  relative to the floor matches the same tangent speed reference; free
  flight after jumping off preserves the release point velocity.
- `tether_one_sided_and_taut`: slack tether applies zero force; moving beyond
  `max_length` projects back to the sphere and removes outward radial
  velocity; tether to a spinning anchor drags the suit with the anchor point
  velocity; tether never pulls the suit into terrain; release is continuous.
- `magnetic_gravity_is_suit_local`: plating field accelerates only the suit
  (or opted-in actor), celestial bodies unaffected; magnetic "down" can
  differ from the body radial normal and walking still works.
- `frame_switch_does_not_change_suit_result`: suit trajectory/walk results
  bitwise identical under arbitrary frame switching (shared with §1.6).
- `save_with_suit_and_tether_roundtrip`: snapshot mid-walk, mid-tether and
  mid-flight; reload → 100 macro steps bitwise identical (ADR-0007 replay
  determinism).

## 3. Terrain collision: sphere now, mesh later — the seam

**Decision:** introduce one read-only `SurfaceProbe` API used by the suit
solver and the frame/surface code; its v0.3 backend is the analytic sphere
(`Body.radius` + frozen `time_of_impact` quadratic); its later backend is a
triangle-mesh collider from `docs/research/collider-shapes.md` (§4.5,
static BVH, sphere/capsule-vs-mesh). The suit controller never talks to
`time_of_impact` directly.

```rust
/// Result of a closest-surface query at a barycentric point, f64.
#[derive(Clone, Debug)]
pub struct SurfaceHit {
    pub body: BodyId,
    pub point: Vec3d,            // barycentric surface point (f64)
    pub normal: Vec3d,           // unit, outward from body (f64)
    pub signed_distance_m: f64,  // positive outside, negative penetrating
    pub surface_velocity: Vec3d, // barycentric point velocity (v_cm + omega x r)
}

/// Per-body surface description, content-owned, side table keyed by BodyId
/// (not a Body field — preserves Body serde/struct contract).
pub enum SurfaceCollider {
    /// v0.3 default: analytic sphere of `Body.radius`.
    Sphere,
    /// Later: triangle mesh with static BVH (collider-shapes §4.5),
    /// referenced by content id; sphere/capsule suit queries it via BVH +
    /// per-triangle CA. `None` until implemented.
    Mesh { mesh: Arc<TriangleMesh> },
    // future: Heightfield { .. } expressed via a mesh/collider adapter
}

pub trait SurfaceProbe {
    fn closest_surface(&self, world: &PhysicsWorld, body: BodyId,
                       point: Vec3d, for_actor: &Collider)
        -> Option<SurfaceHit>;
    /// Swept sphere-vs-surface TOI for the suit micro-step (delegates to the
    /// frozen `time_of_impact` for Sphere; to `time_of_impact_colliders` for
    /// Mesh later). `None` if no contact in the micro-step.
    fn sweep_actor(&self, world: &PhysicsWorld, body: BodyId,
                   actor: &ColliderState, dt: f64) -> Option<ColliderHit>;
}
```

Implementation notes and traps:

- **Sphere backend (v0.3):** `closest_surface` is analytic
  (`point − centre`, radius `body.radius`), `surface_velocity = v_body +
  ω × r` from `BodyAttitude`; `sweep_actor` calls the frozen
  `time_of_impact(d0, delta, r_body + r_actor)` — the same function v0.2
  contact uses, so speed invariance and 0.99c tests carry over unchanged. The
  suit micro-step is small, so the straight-chord sagitta is negligible
  (`0.5·a_rel·micro_dt² ≪ mm` at `1/60 s`); still use the swept chord
  (current → next micro endpoint), not an endpoint penetration test, to keep
  the no-tunnelling invariant at arbitrary relative speeds (e.g. high-speed
  EVA impact).
- **Mesh backend (later):** only `SurfaceCollider::Mesh` changes;
  `closest_surface` uses the BVH nearest triangle/point-triangle distance
  (point for sphere actor, capsule later), `sweep_actor` uses
  `Collider::Capsule`/`Mesh` from `collider-shapes.md` (BVH segment traversal
  + per-triangle conservative advancement). Non-convex interiors (station
  bays) require mesh; do not fake them with concave sphere packing beyond
  coarse stand-ins. The `Collider` enum already exists as a seam
  (`Sphere` in v0.2, `Capsule`/`Mesh` in v0.3+); `SurfaceProbe` is the
  *terrain-specific* layer above it so walking gets normals/surface velocity
  without caring about the shape implementation.
- **No dual source of truth:** `surface_radius(body)` (used by
  `frame_pose(Surface)` and the sphere probe) and the sphere collider radius
  must be the same number (`Body.radius`); a mesh terrain's authored radius
  override replaces both through the same content lookup. Visual mesh scale
  / LOD never feeds collision (ADR-0008 rule).
- **`SurfaceCollider` lives in physics or content?** The *probe trait and
  its sphere implementation* live in `stellar-physics` (pure, no Bevy, f64)
  so the suit solver stays in the physics kernel and is headless-testable.
  The mesh asset/BVH handle and content profiles live in engine/demo; the
  physics crate accepts an abstract `Arc<TriangleMesh>`/collider handle from
  the caller (same pattern as `Collider::Mesh` in `collider-shapes.md`).
  `stellar-physics` must stay Bevy-free and must not do file I/O.
- **Suit-vs-ship/other bodies:** those keep using `toi_colliders` spheres
  through the existing contact seam; only terrain goes through `SurfaceProbe`.
  When suit-vs-mesh (cargo bay, station hull) lands later, the same probe
  handles it.

## 4. Sequencing: what v0.3 needs first, what is deferred

### 4.1 v0.3 order (each wave leaves the demo flyable and tests green)

1. **Wave A — attitude + nested frames (engine + physics types).**
   `PhysicsWorld.attitudes` side table (`BodyAttitude`, `#[serde(default)]`);
   `FrameId`, `SurfaceAnchor`, `FramePose`, `frame_pose`, `ActiveFrame`,
   `FrameOrigin` compatibility view; migrate `sync_body_transforms`,
   `sync_star_lights`, camera, starfield, HUD to the active frame; frame
   selection policy + hysteresis; all §1.6 tests and v0.2 screenshot parity.
   No gameplay change yet (demo still flies the ship; active frame is
   `System`/`Body` only).
2. **Wave B — suit actor + gravity + tether.**
   `Kind::Agent`, `SuitConfig`/`SuitState` on `PhysicsWorld`, `suit` module
   (micro-substep integrator, n-body gravity sampling, thrust, tether,
   collision filter rules, snapshot state); skip suits in `world.step`;
   `advance_suits`; tether data/constraint; headless tests §2.7 (minus
   walking, or with a math stand-in).
3. **Wave C — surface walking + first-person camera + sphere terrain.**
   `SurfaceProbe` sphere backend, grounded controller, eye/camera in a
   `Surface` frame, `SuitIntent` input (walk/look/jump/throw/switch
   magnetic/plating flag), demo EVA scenario + screenshot scenes (stand on
   planet, walk horizon, jump, tether to ship), save/replay mid-walk.
4. **Wave D — artificial gravity variants + polish.**
   Rotating surface support (`ω × r` walking test on a spinning body),
   `SurfaceGravityField` magnetic/plating + mag-boots, HUD/reference-frame
   labels, perf check that 60 micro-steps per macro substep stay within the
   ADR-0008 budget (suit mode may cap warp in the demo).

### 4.2 Explicitly deferred beyond v0.3 (triggers to revisit)

| Candidate | Deferred to | Why / trigger |
|---|---|---|
| **Interior rooms** (station/ship concavity, door frames, multi-room frames, interior lighting/atmosphere) | v0.4+ | Needs `SurfaceCollider::Mesh` (BVH) or authored interior collider, interior frame extension (`FrameId::LocalRoom`/attachment-relative), interior lighting/atmosphere (ADR-0005/deferred table), and occupancy/portal logic. Trigger: mesh collision lands and a station interior is content. |
| **Vehicles** (landing a shuttle in a cargo bay, driving rovers, ship-as-actor at human substep) | v0.4+ | Needs mesh-terrain collision for hull/wheels, multiple fast actors with collision against each other and terrain, vehicle attachment/seating states, and a different perf budget. Trigger: suit actor, tether, and mesh probe are stable; keep `Kind::Ship` on the macro integrand until then (existing ship flight unchanged). |
| **Mesh / heightfield terrain** (real relief, rocks, stairs) | v0.4 | Sphere probe seam is in place; `collider-shapes.md` implementation order (CA/capsule/OBB/convex/mesh) is its own v0.3+ project. Sphere-first must not be faked with per-vertex hacks. |
| **Multiple suits / NPCs / hand-to-hand combat** | v0.4+ | Requires `agent_vs_agent` contact, animation/ragdoll (not physics body per limb), networking authority (ADR-0009). Keep single suit in v0.3. |
| **Full rotating habitats / ring stations** | v0.4 | Needs inner-surface colliders (mesh/ring) and interior frames; v0.3 ships the `ω × r` math and spinning-sphere outer-surface test only. |
| **Atmospheric flight / re-entry, sound, sky/interior rendering** | v0.4+ | `atmosphere.md` §8 defers surface/interior views; EVA in v0.3 is vacuum/airless sphere walking (no drag — the no-speed-limit rule stays absolute; a later atmosphere model would be explicitly configured, not a global clamp). |
| **Relativistic suit/actor dynamics** | deferred | Still Newtonian f64; no speed limit. |

## 5. Alternatives considered and rejected

1. **Nested `FrameOrigin` (a `FrameOrigin` chain/stack with mutable parent
   pointers).** Rejected: makes frames stateful/authoritative, hard to
   serialise, easy to leak into physics, and breaks the frozen `FrameOrigin`
   API. Derived rigid `FramePose` resolution from `PhysicsWorld` is simpler,
   testable, and deterministic; `FrameOrigin` stays the one-translation
   special case.
2. **Arbitrary parent-graph frames immediately.** Rejected for v0.3: closed
   `System → Body → Surface` enum is exhaustive, cycle-free, allocation-free,
   and sufficient for EVA/walking; interior rooms extend the enum additively
   later.
3. **Integrate the suit in a body/surface-local frame and render directly
   from it (with Coriolis/centrifugal terms).** Rejected: violates ADR-0002's
   single barycentric f64 state, makes contacts/capture/snapshots frame-
   dependent, and is exactly the moving-frame trap documented in
   `docking-nav.md`. Local frames are derived, read-only views.
4. **Suit as a normal n-body body at the ship's 1 s substep.** Rejected:
   metres of error per step, contact hysteresis unusable, walking impossible;
   lowering the global substep 60× blows the perf budget. Multi-rate local
   actor is the only design that preserves n-body accuracy and human-scale
   walking.
5. **Tether as a spring in the demo / a render constraint.** Rejected: not
   authoritative, not snapshotted, can tunnel/oscillate; one-sided
   inequality projection in barycentric f64 is the same pattern as ADR-0006
   attachments (pinned child) and is deterministic.
6. **Walking implemented by parenting the camera to the planet transform.**
   Rejected: produces the classic swimming/jitter at system scale, hides
   surface velocity/spin, and breaks on-focus frame switches. Walk via real
   barycentric dynamics + grounded controller, render through the frame
   stack.
7. **Add artificial gravity (including rotating) as an extra term in
   `compute_accelerations`.** Rejected: breaks the frozen gravity kernel and
   the invariant that free-fall acceleration is the n-body field; rotating
   gravity is a contact phenomenon; magnetic/plating is a suit-only local
   field. Keep them out of `force.rs`.
8. **Mesh-first terrain collision.** Rejected for v0.3: collider-shapes.md
   shows the mesh path is a multi-wave project (CA/GJK/BVH); sphere-first
   proves the frame/suit/walking loop and the `SurfaceProbe` seam, and mesh
   replaces only the probe backend.
9. **Store frame/pose/suit-attitude in render `Transform`s or f32.** Rejected
   by ADR-0002/ADR-0006/ADR-0007; everything authoritative or frame-resolved
   stays f64.

## 6. Consequences

**Positive**

- Seamless transitions become a single well-defined frame-selection/resolution
  path; v0.1/v0.2 `FrameOrigin` callers and tests keep compiling unchanged.
- The suit gets correct physics (real n-body gravity, massless-ish test
  particle, tether, surface velocity/spin) without taxing the n-body step
  budget or compromising walking precision.
- Terrain collision has a clean seam: sphere now, mesh later, one probe API
  and no dual radius source of truth.
- Interior rooms, vehicles, mesh terrain, NPCs all attach to explicit seams
  (`FrameId` extension, `SurfaceProbe` backend, `agent_vs_agent`) rather than
  requiring another rewrite.

**Negative / costs**

- The render path gains a rigid `ActiveFrame` (rotation + translation) and a
  frame-selection policy with hysteresis; all world visuals must go through
  one frame-aware sync, and the frame step order must be exact or the camera
  jumps.
- The suit is a second, multi-rate integration path in `stellar-physics`
  with its own snapshot state (`suits`, `tethers`, `attitudes`); it must stay
  deterministic and tested for frame-origin invariance.
- Multi-rate gravity holds celestial positions fixed for the micro-stepping
  window (1 s); this is a documented approximation for the actor only, and
  the n-body macro step is untouched.
- Suit-vs-mesh and rotating-habitat interior walking wait on collider-shapes
  and content; v0.3 ships the math and sphere behaviour but not the full
  station-interior experience.

## 7. Compatibility notes

- **`FrameOrigin` frozen contract (ADR-0002 / PLAN §5.4):** unchanged API
  and behaviour; `ActiveFrame` is additive and `FrameOrigin` is kept in sync
  as its translation-only projection. No v0.2 caller is required to change in
  the same commit; migration of engine systems happens in Wave A with
  screenshot parity.
- **`Body` struct/serde contract (ADR-0006):** no new fields; `Kind::Agent`
  is an additive enum variant, `attitudes`/`suits`/`tethers` are
  `#[serde(default)]` side tables on `PhysicsWorld`. Old snapshots deserialize
  with identity attitudes, no suits/tethers.
- **`StepConfig` / integrator (ADR-0003 / PLAN §5.3):** unchanged. Suit
  integration lives in a new module and does not alter Yoshida-4,
  softening, or `external_accel` semantics for celestial/ship bodies.
- **Physics crate boundary (ADR-0001):** `suit`, `tethers`, `SurfaceProbe`
  sphere backend, and frame-agnostic vector math stay in `stellar-physics`
  (Bevy-free); `FrameId`/`FramePose`/`ActiveFrame`, content surface/mesh
  profiles, and first-person camera/input live in engine/demo.
- **Snapshot schema (ADR-0007):** engine payload's `PhysicsWorld` now carries
  `attitudes`, `suits`, `tethers`; add `schema` version bump if any field is
  non-optional (use `#[serde(default)]` so older snapshots load). Suit
  intent is state (snapshot), not just input; on load the input layer may
  overwrite from held keys per ADR-0007 §3.
- **No speed cap:** walk_speed_max only bounds the grounded servo; free flight
  and EVA thrust remain uncapped Newtonian acceleration (PLAN invariant 2).
- **`docs/research/eva.md`:** absent when written; re-read when it lands and
  reconcile any additional research constraints (e.g. suit ergonomics,
  ladder/climbing, hand interactions) as additive notes or a follow-up ADR,
  not by changing the frozen frame/suit/terrain contracts here.
