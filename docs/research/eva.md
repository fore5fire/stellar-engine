# Seamless EVA: Ship → Free-Fly Suit → Station / World Surface

**Status:** Research brief / specification. No engine code.
**Scope:** Extravehicular activity in the f64-barycentric + local-frame
presentation model of ADR-0002: a suited figure who leaves a ship, free-flies
with thrust and a tether, docks/boards a station, and walks on a planetary
surface — without any of the seams being visible as a teleport, a re-centring
pop, or a gravity-mode switch.
**Inputs read:** `docs/adr/0002-units-and-frames.md`,
`crates/stellar-engine/src/render/frame_origin.rs`,
`docs/PLAN-v0.2.md`, `docs/adr/0006-contacts-and-attachments.md`,
`docs/research/docking-nav.md`, `docs/research/collision.md`,
`docs/demo-system.md`,
`crates/stellar-physics/src/{body,world,force,integrator,contact}.rs`,
`crates/stellar-engine/src/render/body_render.rs`,
`crates/stellar-demo/src/{main,station}.rs`.
**Decision needed from implementer:** adopt the frame-stack design (§2),
the suit-as-ordinary-body model (§3), the walking constraint (§5), and the
v0.3 prerequisite order (§8). Nothing in this brief changes the frozen
v0.2 contracts (PLAN-v0.2 §5): `FrameOrigin` methods, `StepConfig`,
`Body` serde shape, and sphere-only contacts stay as they are; every EVA
addition is additive.

---

## 0. TL;DR

1. **The suit is an ordinary `Body`, not a mode.** It enters the world as a
   free body with the ship's barycentric velocity plus a small separation
   velocity, is integrated by the same Yoshida-4 n-body step, and is
   removed/pinned only through the existing attachment machinery. "EVA" is
   a *control + presentation* state layered over physics, exactly as
   docking is in ADR-0006. Any design that simulates the suit in a
   ship-local or surface-local frame and converts back is the docking-nav
   §7 trap with a shorter time constant.
2. **Gravity needs no special casing.** Barycentric n-body integration
   already gives the suit the dominant planet's gravity, the star's
   common-mode pull, and the tidal/gravity-gradient difference between
   suit and anchor. What EVA adds is *substep resolution* (the demo's
   1 s ship substep is 1500 m of ship motion and cannot resolve a 1.8 m
   human) and *surface constraints* (grounding, tether), not a new force
   model. Never subtract the planet's gravity at the anchor — that
   double-counts or erases the differential that is the whole problem.
3. **`FrameOrigin` generalises to a `FrameId` stack, not to per-entity
   frames.** One active presentation origin per frame (ADR-0002 §4) is
   retained; what changes is *what the origin may be anchored to*: the
   barycentre, a body centre, a point on a (possibly rotating) body, or
   the suit itself. Nested frames are a *chain of f64 anchor transforms*
   used to compute that one origin and to define local geometry
   (station interior, surface patch). Rendering still does exactly one
   f64 subtraction and one f32 cast per entity.
4. **Walking is a constraint, not a force.** On a sphere-approximated
   surface the normal is `(x_suit − x_body)/|…|`, the position is projected
   to `|x − x_body| = R + r_suit`, the normal velocity component is killed,
   and walk input moves the suit in the tangent plane. The camera up is
   the smoothed normal. Rotating-station floors differ in exactly one
   respect: the floor moves at `ω × r`, so the constraint is enforced on
   the *relative* velocity against the moving floor point, and "down" is
   centrifugal (radial from the spin axis), not radial from the centre.
5. **The transition trap is capture without a residual.** Ship→suit,
   suit→station, and suit→ground must all go through distance/speed/
   alignment gates with dwell and a *stored residual pose* — the
   `capture_no_teleport` contract of ADR-0006 §2.3 — never through
   "set position to anchor + offset". A second trap is recentring the
   origin onto the suit while the camera is still expressed in the old
   frame: rebase the camera in the same frame, before transform sync, or
   the world visibly jumps by one ulp of the old origin.

---

## 1. Where EVA sits in the existing architecture

What already exists and must be reused:

- **Physics:** `Body` (f64 barycentric `position`/`velocity`, `mass`,
  `radius`, piecewise-constant `external_accel` consumed once per
  substep), Yoshida-4 with `AccelCache`, Plummer softening
  (`StepConfig.softening`, default 1.0 m), `compute_accelerations`
  (pairwise-symmetric O(N²)), `advance_with_contacts` (trial-integrate →
  earliest TOI on the integrated chord → chord-interpolate to TOI →
  resolve → re-query remainder; inelastic `e = 0` impulse, tangent
  preserved), `Collider::Sphere` behind the `toi_colliders` seam
  (ADR-0006 §1.1), and `AttachmentState` with `DockPort { offset, frame,
  angular_velocity }`, port state `x_port = x_c + R·offset`,
  `v_port = v_c + ω × r`, capture gates + dwell, pinning, and undock
  restoring `v_carrier + ω × r + separation`.
- **Presentation:** `FrameOrigin { origin: DVec3 }` with `to_local`
  (the *only* f64→f32 conversion), `maybe_recenter_around` with a
  1e6 m threshold, and `sync_body_transforms` rewriting every visual
  from `PhysicsState` every frame. The demo already recentres on the
  ship every frame.
- **Scale context (pocket system):** planet radii 2.4e5–8.0e5 m, masses
  8.0e23–5.0e25 kg, so surface gravity is only **~0.9–5.2 m/s²**
  (`g = GM/R²`) — low-gravity walking, not Earth walking. A station at
  r = 1e6 m from a 1e24 kg planet sits in 66.7 m/s² of *common-mode*
  gravity (docking-nav §1). Ship `THRUST = 3000 m/s²` at a 1.0 s
  substep is a ship value; it must never leak into suit control.

What does not exist yet (and blocks parts of EVA):

- `Body` has **no attitude and no angular velocity**. Ports carry
  `angular_velocity` and assume carrier rotation `R = identity`
  (ADR-0006 §2.1, §7). A rotating station and a rotating planet are
  both unrepresentable until this lands.
- The demo's `station.rs` still has its **own** `DockPort` with
  `port_world_velocity(station, _port)` ignoring spin — the physics
  `attachment.rs` (PLAN-v0.2 W2.1) has not replaced it. EVA must build
  on the physics one, not the demo one.
- No first-person camera, no sub-1-second substep path, no surface
  normal / grounding concept, no tether, no suit body.

---

## 2. Frame hierarchy: generalising `FrameOrigin` to a `FrameId` stack

### 2.1 Design: one active origin, a chain of anchors

Keep ADR-0002's invariant — **one presentation origin per render frame,
applied to every entity, physics never reads it** — and generalise only
*what the origin is anchored to*:

```rust
// Sketch only (not code to ship as-is).
enum FrameKind {
    Barycentric,                        // origin = system CoM / ZERO
    Body { body: BodyId },              // origin = body centre (f64)
    Surface { body: BodyId },           // origin = point on body surface
    Station { body: BodyId, anchor: AnchorId }, // point on a station body
    Local { body: BodyId, offset: DVec3, frame: DQuat }, // arbitrary
    // (suit/ship-local is just Local{body: suit_id, offset: ZERO})
}

struct FrameNode {
    kind: FrameKind,
    // Resolved every render frame from PhysicsState, in f64:
    position: DVec3,        // barycentric origin point
    orientation: DQuat,     // frame axes -> barycentric axes (identity if
                            // the anchor is non-rotating)
    angular_velocity: DVec3,// barycentric frame, for camera/forecast maths
    parent: Option<FrameId>,// chain link, for diagnostics / nested geometry
}

struct FrameStack {          // Resource; replaces / wraps FrameOrigin
    frames: BTreeMap<FrameId, FrameNode>,
    active: FrameId,
}
```

Resolution rules:

- `Barycentric` → position `DVec3::ZERO`, identity orientation.
- `Body{b}` → `position = body.position`, orientation = body attitude
  (identity until `Body.attitude` lands — see §8.1), `ω` = body
  angular velocity.
- `Surface{b}` / `Station{b, anchor}` / `Local` → compose the parent
  body's state with the anchor's local offset and frame, in f64:
  `p = x_b + R_b · (R_anchor · offset)`,
  `v = v_b + ω_b × r + R_b·(ω_anchor × R_anchor·offset)` — the same
  composition as `port_state` (ADR-0006 §2.1), generalised one level.
  The orientation is the composed `R_b · R_anchor`.
- **Nested geometry lives in the frame, not in the origin.** A surface
  patch (terrain heightfield, §6.2) is authored in `Surface{b}` local
  metres; a station interior (corridors, airlocks, §6.3) in
  `Station{b, anchor}` local metres. Nested frames let content be
  authored at human scale while the *active origin* stays the single
  f64 anchor that rendering subtracts.

`FrameOrigin` survives as a thin compatibility view: `FrameOrigin::
origin` becomes "the barycentric position of the active frame node",
`to_local` becomes "subtract active origin, rotate by inverse active
orientation, cast f32 once". Existing call sites
(`sync_body_transforms`, demo re-centring) keep working if the view is
kept in sync; the ADR-0002 §5 contract ("no API should assume globally
unique flat coordinates forever") is exactly what this discharges.

### 2.2 Transform computation (the only f64→f32 boundary)

For every rendered entity, in one system, in order:

```
local = R_active⁻¹ · (p_f64 − origin_f64)     // f64 throughout
Transform.translation = local as f32           // one cast, as today
Transform.rotation   = R_active⁻¹ · R_entity  // f64 quats, cast at end
```

Rotation is the new part: today `sync_body_transforms` preserves
rotation (bodies are unoriented spheres). The moment a surface patch,
station corridor, or suit visual is expressed in a rotating frame,
failing to rotate by `R_active⁻¹` makes it appear to spin with the
frame. The cast order matters: rotating in f32 after the cast would
reintroduce ulp-scale error at large local offsets.

### 2.3 Frame transitions without swimming

Swimming in this engine has exactly three sources; the stack must kill
all three:

1. **Translational re-centring.** Today's policy (snap origin onto the
   focus when it drifts > 1e6 m, recompute every transform the same
   frame) is correct and is retained. EVA tightens it: the threshold
   should be *mode-dependent* — 1e6 m is fine for ship flight, but a
   walking suit needs the origin within metres of the camera, because
   the f32 ulp at 1e6 m is 0.0625 m and at 1e5 m is 0.0078 m
   (`FrameOrigin::local_rounding_bound`). Rule: while the camera is
   first-person, re-centre onto the camera anchor whenever the drift
   exceeds ~1e3 m (ulp ~1e-4 m); the cost is nil because sync is
   per-frame anyway. Snapping *onto* the anchor (local zero) rather
   than merely "near" it minimises the largest local coordinate.
2. **Rotational re-centring.** New failure mode: if the active frame
   rotates (station spin), entities held at fixed local coordinates
   appear to rotate unless the camera's local pose is counter-rotated
   by the frame's rotation since the last sync. Fix: store the
   camera's pose in *frame-local* coordinates and advance it by the
   frame's incremental rotation each frame (`q_cam_local ← Δq⁻¹ ·
   q_cam_local`), so the rendered camera pose is continuous by
   construction. Never re-derive the camera pose from a stored
   barycentric pose after a rebase — that re-derivation is where the
   one-frame jump lives.
3. **Mode-switch re-anchoring.** Ship → EVA pushes a new active frame
   (suit-local); EVA → station pushes `Station{...}`; landing pushes
   `Surface{planet}`. The switch must happen at a physics substep
   boundary, and the *first* frame in the new mode must use the new
   origin for the camera and every transform — a half-switched frame
   (new camera origin, old body origins) is the classic visible pop.
   Keep the transition in the same ordered system chain as today
   (`reconcile` → `sync` → `camera`), with frame resolution as step 0.

Interpolation (ADR-0002 §4) is unchanged in principle: interpolate in
f64 against *one* origin for both endpoints. In first-person, render
interpolation is between the last two suit substeps (see §3.4), never
between two different active frames.

---

## 3. Suit physics

### 3.1 The suit as a body

- `Kind::Suit` (additive enum variant; `body_render` gains a palette
  entry and a small marker mesh — note: `Kind` is matched exhaustively
  in `material_for_kind`/`palette_len`, so this is a deliberate,
  localised change, not a serde break: `Body` fields are unchanged).
- Mass ~200 kg, collision radius ~0.5 m (sphere, §6.1). Its gravity on
  other bodies is `~1e-22` relative — keep it in the n-body loop for
  exactness (N ≈ 255, cost is one extra row in `compute_accelerations`),
  or use the test-particle shortcut of §3.3. Do not special-case it
  out of the loop silently; whichever is chosen, document it as the
  same test-particle approximation ADR-0006 §2.4 already uses for
  docked children.
- **Entry:** spawn at `x_ship + R_ship · exit_offset`,
  `v = v_ship + v_sep` where `v_sep` is a small (≤ 1 m/s) barycentric
  offset chosen by the player (or zero for a clean "climb out" — the
  suit then free-falls with the ship's orbital state and drifts only
  via the tidal difference, which is physically correct and is what
  makes EVA feel orbital rather than glued). No snap, no dwell needed
  for *exit* (it is a spawn, not a capture). **Boarding** (suit →
  ship/station airlock) *is* a capture: reuse `evaluate_capture` with
  the airlock as a `DockPort` on the carrier, gates tightened for a
  human (distance ≤ 0.3 m, relative speed ≤ 0.2 m/s, dwell 0.5 s),
  residual pose stored, and on acceptance the suit becomes a pinned
  child (ADR-0006 §2.4 projection) until the hatch opens again.
- **Attitude state:** `Body` has no attitude. Add a physics-owned
  `EvaState` (additive `#[serde(default)]` field on `PhysicsWorld`,
  mirroring `AttachmentState`): `{ suit: BodyId, attitude: DQuat,
  angular_velocity: DVec3, mode: FreeFly | Grounded | Tethered…,
  thrust_remaining: f64, tether: Option<Tether> }`. Attitude is
  f64 and physics-owned because boarding gates and thrust direction
  depend on it; deriving it from a render `Transform` is the same
  trap as docking-nav §7.7. Torques: rate-damped, torque impulses
  from control input (SAFER-style 6-DOF, §3.2); full rigid-body
  inertia is overkill — a scalar rotational damping constant is
  honest for a suited human.

### 3.2 Thrust

- Model: `external_accel` in the suit's local axes
  (forward/right/up from `EvaState.attitude`), magnitude set by
  `SuitIntent` (analog, per-axis, like the v0.2 `ShipIntent` seam —
  binary keys at suit scale are unusable: one 1 s pulse of even
  1 m/s² is 0.5 m, a suit length). House rules hold: **no drag, no
  terminal velocity, no speed clamp**.
- Magnitude: real suited translation is Δv-starved — SAFER carries
  ~3 m/s of total Δv for attitude + translation [1][2]. Design
  numbers: thrust accel **0.5–2 m/s²**, Δv budget **10–30 m/s**,
  refilled on boarding. This makes free-fly feel like the docking-nav
  terminal phase (§5.4 braking curve there applies verbatim: cap
  commanded accel by range to the anchor, `a_cap = min(a_max,
  0.1 · range)`), not like ship flight. Ship `THRUST` must not be
  reused.
- Integration: `external_accel` is piecewise constant over the
  substep and consumed exactly once by the integrator (ADR-0006 §1.3
  snapshot/restore discipline). The suit thrust is written to the
  suit body's `external_accel` before each suit substep, never added
  as a post-step velocity hack.

### 3.3 Gravity of nearby bodies

Nothing new is needed — and that is the point. The suit is integrated
in barycentric f64 with the same `compute_accelerations`, so:

- The dominant body's `μ/r²` (planet surface ~1–5 m/s² in the pocket
  system; 66.7 m/s² at a 1e6 m station orbit) acts on the suit
  automatically.
- The star's common-mode pull acts on suit and anchor alike; the
  *differential* across a 10 m tether is `~2·(G·M/r³)·10 m`, which
  the integration resolves exactly because positions are barycentric.
  (Subtracting "planet gravity at the anchor" from the suit's
  acceleration — tempting for a local-frame shortcut — would erase
  this differential and is explicitly forbidden; docking-nav §7.6.)
- Near a station, the station's own gravity is negligible (thousands
  of tonnes vs. 1e24 kg), so free-fly near a station is effectively
  free-fall in the common field: the suit keeps the ship's orbital
  state and does not "fall onto" the station. That is correct
  physics and the player must be taught it via the relative-nav HUD
  (range/closure in the anchor frame, as docking-nav §6).

If the full n-body step is ever too coarse for suit purposes, the
test-particle shortcut is: `a_suit = Σ_j G·m_j·(x_j − x_suit) /
(|…|² + ε²)^(3/2)`, evaluated from the current body states, with no
back-reaction on `j`. Document the momentum leak (negligible at
200 kg vs. 1e24 kg) exactly as ADR-0006 documents the pinned-child
approximation. Prefer the full step first (§3.4 makes it affordable).

### 3.4 Substepping: the suit cannot live on a 1 s substep

The demo's `SUBSTEP = 1.0 s` moves a full-thrust ship 1500 m. A suit
substep must satisfy two bounds:

- *Control bound:* displacement per substep ≪ suit radius (0.5 m) at
  typical speeds (≤ 5 m/s) → `h ≤ ~0.05 s`.
- *Contact bound:* chord sagitta `~0.5·a_rel·h² ≪ r_suit`. At
  `a_rel = 5 m/s²` (pocket surface), `h = 1/120 s` gives
  `~1.7e-4 m` — fine; `h = 1/20 s` gives `0.006 m` — acceptable but
  the contact TOI loop is already cheap at this N.

**Decision: when EVA is active, run the world at a fixed suit substep
of 1/120 s and lock warp to 1.** Cost check: at N ≈ 255 the force
evaluation is ~31k pairs × 3 evals; 120 substeps/frame is still
microseconds-to-low-milliseconds of CPU (PLAN-v0.2 §3 budgets
physics at ≤ 2.0 ms p95 at warp 1; EVA mode is a different, explicit
budget line — measure it, don't assume). The alternative — a
separate suit-only integrator sampling body states — splits the
authoritative state and risks suit/body divergence; do not do it
until profiling forces it. Render interpolation between the last two
suit substeps gives smooth 60 Hz presentation from a 120 Hz sim.

### 3.5 Tether

A tether is a one-sided distance constraint between the suit and a
moving anchor point (ship hardpoint or station port), not a force:

```
if |x_suit − x_anchor| > L and (v_suit − v_anchor)·r̂ > 0:
    project position to |x − x_anchor| = L          (inextensible)
    remove outward radial component of relative velocity
    (optionally apply a damping impulse on the radial component)
```

- Anchor world state comes from `port_state` (§3.1): `x_anchor`,
  `v_anchor = v_c + ω × r` — the tether inherits anchor motion for
  free. An elastic variant (spring-damper, stiffness `k`, damping
  `c`, engaged only when taut) is the right feel when the suit
  bounces; start inextensible, add elasticity only if the rigid
  projection feels harsh. Either way, **slack means zero force**:
  the trap is a tether that pulls when slack (a spring with no slack
  state) or snaps when re-tensioning — re-tensioning must remove only
  the outward radial velocity, never reposition the suit inward.
- Tether is state in `EvaState` (`{ anchor: BodyId, port: PortId,
  length_m, state: Slack | Taut }`), serialised with the world
  (snapshot mid-EVA must restore bitwise, ADR-0007).
- Tether vs. surface: a tether to a ship while walking on a planet
  composes fine (constraint ∩ ground projection, applied in that
  order each substep, ground last). A tether shorter than the
  anchor-to-surface distance is a content error, caught by a
  spawn-time validation test.
- Breaking: a max-tension / max-length break is gameplay, not
  physics — expose `tether_tension` (radial impulse magnitude) from
  the constraint solver for the demo layer to decide on.

---

## 4. Free-fly control feel (brief)

Free-fly is the docking-nav terminal phase with a human: braking
curve by range to the anchor, lateral killed before axial, and the
same "velocity match, not position match" rule — flying at the
airlock's *current* position at 5 m/s guarantees a pass-through.
`SuitIntent` should expose the same analog axes as `ShipIntent`
(three translation axes + three rotation axes) so keyboard, gamepad
(v0.3, PLAN-v0.2 deferral), and autopilot write one seam. HUD: range,
closure, lateral/axial offset to the target port, relative speed —
all from barycentric f64 `ρ, v_rel`, projected onto the port frame
for display only (docking-nav §2.2–2.3).

---

## 5. First-person walking on curved surfaces

### 5.1 Sphere-approximated surfaces (v0.3 baseline)

For a body with sphere collision radius `R` (the only collider type
that exists), the surface query is closed-form:

```
r_vec  = x_suit − x_body          // f64, barycentric
n      = r_vec / |r_vec|          // surface normal = radial direction
grounded ⇔ |r_vec| − R ≤ r_suit + tol   (and normal velocity ≤ 0)
```

- **Walking constraint** (per suit substep, after integration):
  project position to `|r_vec| = R + r_suit` (exactly, not
  approximately — the suit's feet stay on the sphere);
  decompose velocity into normal and tangent; set normal component
  to the ground point's velocity (zero for a non-rotating body,
  `ω × r_vec` for a rotating one — §5.3); walk input adds a tangent
  velocity `v_walk · (input · tangent_basis)`; friction is implicit
  (tangent velocity is *set*, not accelerated, while grounded —
  standard kinematic character-controller practice; a dynamic
  friction model is a later refinement).
- **Up vector:** camera up = smoothed normal. Smooth with a
  quaternion slerp toward the target orientation (roll preserved by
  parallel-transporting the previous heading onto the new tangent
  plane: project the old forward vector onto the new tangent plane
  and renormalise). A hard up-snap each frame is visible as a
  horizon flicker; a hard heading reset at the poles is worse.
  Sphere normals are never singular except at the centre, so the
  only degenerate case is heading at the pole — the projection
  handles it if the heading vector is kept non-degenerate by
  falling back to the previous heading's great-circle continuation.
- **Gravity while walking:** the integrator still applies real
  gravity; the ground projection removes its normal effect each
  substep. This is the correct decomposition — the walker's weight
  is borne by the ground, not cancelled in the force model — and it
  keeps "jump" free: a jump is just releasing the constraint with
  `v += up · v_jump`, after which the suit free-falls and re-grounds
  on contact (TOI, §6.1). Pocket surface gravity of 1–5 m/s² makes
  jumps floaty; that is a feature, not a bug.
- **Step height / slopes:** a sphere has no slopes; step height is
  unnecessary at this stage. Do not add slope limits until terrain
  (§6.2) exists.

### 5.2 Artificial gravity types

| Type | "Down" direction | Implementation | Notes |
|---|---|---|---|
| **Planetary** | Radial, toward body centre | Real gravity + sphere ground projection (§5.1) | `g = μ/r²` (softening-corrected near `ε`; contact happens at `R ≫ ε`, so the correction is negligible). The only type that needs no extra state. |
| **Rotating station** | Centrifugal: away from the spin **axis** (not the centre) | Rotating-frame constraint (§5.3) | Needs `Body.attitude` + `ω` (§8.1). `a_c = ω²·ρ_axis` [3][4]; at the hub `a_c → 0` and walking is impossible — content must keep floors at fixed radius. Coriolis `−2ω×v` deflects the walker; handled by the rotating-frame constraint, not by adding fictitious forces to the barycentric integrator. |
| **Magnetic (grip)** | Toward the surface, short-range only | Sticky constraint: if within `d_max` (~0.1 m) of a flagged surface and below a force cap, apply a normal attraction / treat as grounded | **Not gravity.** Real magnetic boots hold only near the surface, load only the boots (skeleton stays weightless), and need ferromagnetic structure — most station mass is non-ferrous [5][6]. Ship it only as "magnetic grip" on station floors (lets the player traverse zero-g decks), never as a substitute for rotating gravity. The walking code is identical to planetary with a different normal source; the HUD/physiology text must say so. |
| **Linear thrust** | Along thrust vector | Not planned | A constantly thrusting frame accelerates everything equally; it is a ship-mode concern, not a suit mode. Named here only to exclude it. |

### 5.3 Rotating-floor walking (the hard case)

In the barycentric frame the floor point under the walker moves at
`v_floor = v_c + ω × r_floor`. The walking constraint therefore
enforces **relative** velocity: while grounded, the suit's velocity
is projected so that its component along the surface tangent equals
the floor point's tangent velocity plus the walker's tangent input,
and its normal component equals `v_floor · n`. In practice:

1. Compute `n` from the floor geometry (for a cylindrical ring floor,
   `n` = radial-from-axis direction, *not* radial-from-centre — the
   sphere normal of §5.1 is wrong here, see §6.3).
2. `v_suit ← v_floor + tangent_input` (with the normal component of
   `v_floor` retained, so the walker rides the floor's orbital motion).
3. Camera up = smoothed `n`; heading parallel-transported as in §5.1.

The Coriolis effect is then automatic: the walker's *barycentric*
velocity changes as the floor rotates under them, because step 2
re-projects against a moving floor point every substep. The trap is
doing this in a rotating frame with forces instead — integrating
`ω²r` and `−2ω×v` by hand in the suit's local frame and forgetting
the Euler term `−α×r` when the station spins up. Barycentric
integration plus a constraint never has fictitious forces to forget.

---

## 6. Collision with terrain (sphere-approx surfaces first)

### 6.1 What exists: sphere-sphere TOI

`time_of_impact` (collision.md §1) and `advance_with_contacts`
(ADR-0006 §1.3) already do suit-vs-body: the suit (radius 0.5 m)
against a body (radius `R`) gives the exact TOI on the integrated
chord, the normal is radial, and the inelastic impulse stops the
normal velocity and preserves the tangent — which *is* a landing,
for free. Suit-vs-ship and suit-vs-station use the same path. Three
adaptations are needed:

- The suit's radius (0.5 m) vs. the 1 s ship substep: at 1 s the
  chord sagitta near a body dwarfs 0.5 m. §3.4's 1/120 s suit
  substep is a *prerequisite* for this, not an optimisation.
- Grounding hysteresis: reuse `ContactState` active-pair records
  (ADR-0006 §1.6) so a standing suit doesn't re-emit a contact event
  every substep; walking (§5.1) engages when the active contact is
  a *surface* body and the suit is slow. Separation (jump / thrust
  away) clears the record and restores free-fly.
- Mass asymmetry: the impulse in ADR-0006 §1.4 is mass-weighted
  (`1/m_planet` retained). For a 200 kg suit vs. a 1e24 kg planet
  this is indistinguishable from infinite-mass, but keep the general
  form — it also covers suit-vs-station correctly.

### 6.2 Terrain (later, behind a seam)

Sphere-approx surfaces mean smooth, featureless ground: no craters,
no slopes, no walkable features. The seam for real terrain is a
body-local surface query, kept **out** of `PhysicsWorld` (terrain is
content, like station geometry):

```rust
trait Surface {  // f64, in body-local frame
    fn height(&self, local_xy: DVec2) -> f64;      // metres above R
    fn normal(&self, local_xy: DVec2) -> DVec3;    // from gradient
    fn ground_clearance(&self, x_bary: DVec3) -> f64; // height − radius
}
```

Walking then projects onto `R + height(local_xy)` instead of `R`, and
the normal comes from the gradient rather than the radial direction.
TOI becomes segment-vs-heightfield (sampled, conservative — never
miss a hit: take the minimum height along the chord). This is
explicitly v0.4 work; v0.3 ships spheres only, and the `Surface`
trait must not be designed into the physics kernel (ADR-0006's
`Collider` enum is the right extension point if terrain ever needs
physics ownership).

### 6.3 Station interiors: the sphere model breaks

A station's `Body.radius` is its *exterior* collider. A walker
*inside* a station is inside that sphere — the sphere contact would
eject them. Station interiors therefore need their own colliders
(capsules for corridors, convex hulls for rooms), defined in the
`Station{...}` frame (§2.1), **separate from the `Body`**. The
`Collider` enum already anticipates this (`Capsule`, `Convex`, `Mesh`
variants, ADR-0006 §1.1). The walking constraint against them uses
the collider's normal (not radial), and the ground is whatever
collider the suit stands on — a floor capsule, a wall in zero-g
(magnetic grip, §5.2), or the ring floor (§5.3). Ship→station EVA
entry must pass through an airlock port (capture, §3.1) so the suit
never materialises inside solid geometry.

---

## 7. The transition trap (consolidated)

The single most likely EVA bug, stated once: **any transition that
writes a position from a frame instead of constraining a body in the
barycentric frame.** Concretely, all of these are wrong:

- "On boarding, set `suit.position = airlock_position + offset`."
  Teleports by up to the capture tolerance and breaks momentum;
  use capture + residual pose (ADR-0006 §2.3) instead.
- "While docked/walking, integrate the suit in the surface frame and
  convert back each frame." Drops Coriolis/centrifugal/Euler terms
  and the anchor's orbital velocity; the suit drifts by hundreds of
  metres in a minute (docking-nav §7.3–7.4 numbers apply).
- "Re-centre `FrameOrigin` on the suit and re-derive the camera pose
  from its barycentric position." One-frame camera jump; rebase the
  camera's *local* pose (§2.3).
- "Subtract the planet's gravity at the anchor so the suit hovers."
  Erases the tidal differential; the tether/anchor geometry then
  appears to "pull" the suit (§3.3).
- "Ground the suit by clamping its height above the surface each
  frame (render-local)." Clamps in f32 local space at 1e9 m scale
  quantise by metres; ground in f64 barycentric space via the
  constraint (§5.1), render after.

Every transition is therefore: **gate → capture/pin (residual pose) →
integrate barycentric → constrain (ground/tether) → present from one
active frame.** If a transition needs a position write, it is a bug.

---

## 8. What v0.3 needs first (ordered)

1. **`Body` attitude + angular velocity** (additive, `#[serde(default)]`,
   `attitude: DQuat`, `angular_velocity: DVec3`). Unblocks: rotating
   stations, rotating planets, `port_state` using real `R`, §5.3
   walking, and the `FrameNode.orientation` resolution in §2.1.
   *Without this, EVA ships only on non-rotating bodies.* Also
   resolves the demo's spin-ignoring `station.rs` port math by
   migrating it to physics `attachment.rs` (PLAN-v0.2 W2.1).
2. **`FrameStack` generalisation of `FrameOrigin`** (engine, additive;
   `FrameOrigin` kept as the active-frame view). Include the
   origin-jump continuity test (ADR-0002 verification, extended:
   camera + bodies continuous to < 1e-3 m across a rebase and a
   mode switch) and the frame-local camera counter-rotation (§2.3).
3. **Suit body + `EvaState` + suit substep path.** `Kind::Suit`,
   `SuitIntent`, `external_accel` thrust, 1/120 s substep with warp
   locked to 1 while EVA is active, entry/boarding via capture.
   This is the smallest end-to-end EVA: free-fly around a ship.
4. **Sphere-surface grounding and walking** (§5.1, §6.1), with
   contact-hysteresis integration. First surface walk: on Veyra
   (low-g, forgiving).
5. **Tether constraint** (§3.5) — cheap once the suit substep exists,
   and it is the safety net that makes free-fly playable.
6. **Station interior colliders** (`Collider::Capsule`/`Convex` +
   `Station{...}` frame geometry, §6.3) and rotating-floor walking
   (§5.3) — depends on (1) and (6) in that order.
7. Deferred: terrain heightfields (§6.2), magnetic grip as a
   gameplay flag (§5.2), atmosphere-interior rendering (atmosphere.md
   §8 — needs the same nested frames, so it rides on (2) but is not
   part of EVA physics).

Acceptance tests for (1)–(5), headless in `stellar-physics`:
`suit_inherits_ship_velocity` (entry state = ship velocity + offset,
bitwise); `suit_substep_contact_no_tunnel` (suit at 5 m/s, 1/120 s
substep, hits a 0.5 m-radius surface without penetration, TOI
matches the sphere quadratic); `walking_stays_on_sphere`
(`|x − x_body| = R + r_suit` to < 1e-6 m and normal velocity ≈ 0
over 10k substeps of walking, including a full great-circle loop);
`tether_never_exceeds_length` (random thrust, length invariant,
slack produces no force); `boarding_capture_no_teleport` (position
and velocity unchanged at capture; residual ≤ gate bounds);
`frame_rebase_continuity` (engine test: rebase + mode switch leaves
camera and all `Transform`s continuous to < 1e-3 m).

---

## References

1. Brody, A. R., Jacoby, R., & Ellis, S. R. (2012), "Extravehicular
   Activity Self-Rescue Using a Hand-Held Thruster",
   *Journal of Spacecraft and Rockets* — EVA translation thrust is
   Δv-starved; hand-held thruster self-rescue as the reference case.
   https://arc.aiaa.org/doi/abs/10.2514/3.25540
2. NASA SAFER (Simplified Aid for EVA Rescue) — cold-gas 6-DOF
   attitude/translation aid on the EMU, ~10 ft/s total Δv capability.
   https://ntrs.nasa.gov/api/citations/20070018240/downloads/20070018240.pdf
3. Clément, G., et al. (2015), "Artificial gravity as a
   countermeasure for mitigating physiological deconditioning during
   long-duration space missions", *Frontiers in Systems Neuroscience*
   9:92 — centrifugal force `∝ ω²r`, apparent gravity in rotating
   habitats. https://doi.org/10.3389/fnsys.2015.00092
4. NASA, "Artificial Gravity" (Houston, We Have a Podcast) —
   rotating-vehicle artificial gravity, `ω²r`.
   https://www.nasa.gov/podcasts/houston-we-have-a-podcast/artificial-gravity/
5. "Are magnetic boots in space practical?", Space Stack Exchange —
   non-ferrous station mass, short-range attraction, no body-weight
   load path. https://space.stackexchange.com/questions/12725/are-magnetic-boots-in-space-practical
6. "Magnetism for Artificial Gravity is a Terrible Idea",
   Worldbuilding Stack Exchange — magnetising station-scale structure
   is energetically impractical; magnetic fields do not load the
   skeleton. https://worldbuilding.stackexchange.com/questions/237399/could-magnetism-work-in-place-of-gravity-for-large-bases-in-space
7. PlayMedusa, "Walking on the surface of a planetoid with
   Quaternions" — up vector = surface normal, quaternion alignment
   for spherical walking (Mario Galaxy pattern).
   https://blog.playmedusa.com/walking-on-the-surface-of-a-planetoid-with-quaternions/
8. Yarsa, "Super Mario Galaxy Gravity in Unity" — gravity opposite
   the surface normal; normal from the collision geometry.
   https://blog.yarsalabs.com/creating-character-control-gravity-unity-demo/
9. Floptle, "Large-world space" — camera-relative f64 subtraction
   with the cast last; hierarchical nested frames
   (galaxy → system → body → local), only the local frame at full
   precision. https://fopull.com/floptle/docs/subsystems-large-world-space
10. FMFrames / Firmament, "Why frames" — bodies keep exact f64
    position/velocity *in their frame*; frame placement is a separate
    exact question. https://privateasylum.com/firmament/latest/reference/fmframes/
11. Internal contracts: `docs/adr/0002-units-and-frames.md` (§2 f64
    origin + f32 local transforms; §4 origin change/interpolation;
    §6 nested-frame layering); `docs/adr/0006-contacts-and-attachments.md`
    (§1.3 TOI advance, §1.6 hysteresis, §2.1–2.4 ports/capture/pinning,
    §2.5 undock, §3 determinism); `docs/research/docking-nav.md`
    (§2 relative state, §3 Hill/CW fictitious forces, §5.4 braking
    curve, §7 moving-frame traps); `docs/research/collision.md`
    (§1 sphere TOI quadratic, §4 substep loop); `docs/PLAN-v0.2.md`
    (§2.1–2.2 contact/docking seams, §5 frozen contracts);
    `docs/research/atmosphere.md` §8 (what waits for nested frames);
    `docs/demo-system.md` (pocket-system scale, surface gravity).
