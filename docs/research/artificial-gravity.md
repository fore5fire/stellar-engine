# Artificial Gravity: Rotating Rings, Magnetic Grip, Gel Tanks, and Planetary Surfaces

**Status:** Research brief / specification. No engine code.
**Scope:** How "down" is represented and walked on for every gravity type the
game needs — a rotating ring (centrifugal), magnetic boots / gravity
plating, gel tanks, and planetary surface gravity — inside the f64
barycentric + local-frame presentation model of ADR-0002 / ADR-0011.
**Inputs read:** `docs/research/eva.md` (§5.2–5.3, §8), `requirements.md`
("Support for different types of artificial gravity", first-person walking,
seamless EVA), `docs/adr/0002-units-and-frames.md`,
`docs/adr/0011-eva-nested-frames.md` (§1.4, §2.3–2.6, Waves A–D),
`docs/research/docking-nav.md` (§2.3, §3, §7), `docs/demo-system.md`.
**Decision needed from implementer:** adopt the frame equation (§2), the
`GravityKind` / support separation (§3), the ring geometry rules (§4), the
magnetic-field-as-suit-only-acceleration rule (§5), the gel-as-medium rule
(§6), and the v0.3+ sequencing (§9). This brief changes no frozen v0.2
contract. Where it disagrees with `eva.md`, **ADR-0011 wins** — see §10.

---

## 0. TL;DR

1. **There is no artificial-gravity force in the integrator.** Authoritative
   physics is barycentric f64 only (ADR-0011 §1.4). Planetary gravity is the
   existing n-body field. Rotating "gravity" is *real contact* with a
   spinning floor: the floor moves at `v_cm + ω × r`, the suit's traction
   matches that point velocity, and the floor's normal force supplies the
   centripetal acceleration. Centrifugal, Coriolis and Euler terms exist
   only in the *rotating-frame equation used for HUD/guidance and for
   explaining what the player feels* (§2). Adding them as `external_accel`
   is the Coriolis trap (§8).
2. **"Down" is a support query, not a force.** All four types feed one
   grounded controller through a probe that returns
   `{ point, up (normal), surface_velocity, support_kind }`. Planetary and
   ring floors differ in exactly one respect: the normal. A sphere's normal
   is radial from the centre; a ring's normal is radial **from the spin
   axis** (§4.1). Walking drives the suit's velocity *relative to the
   surface point*, never its barycentric velocity directly.
3. **Magnetic boots are not gravity.** They are a short-range, suit-only
   acceleration toward a flagged ferromagnetic surface (§5). They load the
   feet, not the skeleton, die within centimetres, and must never be fed
   into `force.rs` or presented as a gravity field.
4. **Gel tanks are not gravity either.** A gel/water medium gives buoyancy,
   hydrostatic pressure and drag — it cancels or damps motion, it does not
   create a persistent directional field. A co-moving gel tank produces
   *no* down at all. Model a medium as drag + buoyancy in the suit
   micro-stepper, never as a `GravityKind` (§6). Defer to v0.4+.
5. **The head-tilt problem is vestibular, not physical.** Tilting the head
   out of the plane of rotation cross-couples the semicircular canals and
   produces an illusory tumble / motion sickness whose intensity scales
   with spin rate × head-tilt rate (§4.4). It must never write back into
   physics; at most it is a presentation-only comfort effect, default off.
6. **Sequencing (ADR-0011 Waves A–D, gravity-flavoured):** planetary +
   attitude plumbing first (v0.3 A/B), sphere walking (C), then rotating
   *outer-sphere* walking and magnetic plating/boots (D). Inner-surface
   ring habitats, rotating planets, and gel media are v0.4+ (§9).

---

## 1. What already exists (and must be reused)

- **Physics:** `Body` (f64 barycentric `position`/`velocity`, mass,
  radius), Yoshida-4 n-body `compute_accelerations` with Plummer
  softening, `external_accel` consumed once per substep, sphere TOI
  contacts (ADR-0006). `Body` has no attitude; ADR-0011 adds
  `PhysicsWorld.attitudes: BTreeMap<BodyId, BodyAttitude>` (`orientation:
  DQuat`, `angular_velocity: DVec3`, `#[serde(default)]`) — the single
  attitude lookup for ports, surface velocity and frames.
- **Suit (ADR-0011 §2):** `Kind::Agent` body, excluded from the n-body
  step, advanced by a dedicated suit module at a fixed micro-substep
  (default 1/60 s) inside each 1 s macro substep, gravity sampled from all
  celestial bodies, test-particle (no back-reaction), analog thrust,
  one-sided tether. `SuitState`/`GroundState` hold `normal` and
  `surface_velocity` (barycentric, diagnostic) — the grounded controller
  already takes the shape this brief needs.
- **Frames (ADR-0011 §1):** closed enum `FrameId = System | Body(BodyId) |
  Surface { body, anchor }`, resolved to a rigid `FramePose { origin,
  rotation }` in barycentric f64. `FrameOrigin` is the translation-only
  compatibility projection. Frames are derived, presentation-only, never
  serialised, and physics results must be bitwise identical under any
  frame switch.
- **Scale:** pocket planets have radii 2.4e5–8.0e5 m and masses
  8.0e23–5.0e25 kg, so surface gravity `g = GM/R²` is only **~0.9–5.2 m/s²**
  (`docs/demo-system.md`). A station at 1e6 m from a 1e24 kg planet sits
  in 66.7 m/s² of *common-mode* gravity that cancels between suit and
  station — free-fly near a station is free-fall, not hovering.

---

## 2. The frame model: one inertial integrator, rotating views only

### 2.1 The only equation physics may use

```
m · a_barycentric = F_nbody_gravity + F_thrust + F_contact + F_tether
                    + F_magnetic_field (suit-only, §5) + F_medium (suit-only, §6)
```

`a_barycentric` is the second derivative of barycentric f64 position.
There is no centrifugal, Coriolis, Euler or translational term on the
right-hand side — in an inertial frame those forces do not exist. They
are bookkeeping terms that appear *only* when the same motion is
described in a rotating frame (§2.2). Rotating gravity is not a term in
this equation; it is `F_contact`: a real floor pushing a real suit.

### 2.2 The rotating-frame equation (HUD / guidance / explanation only)

Let `R(t)` be a frame rotating with angular velocity `ω(t)` about an
origin `O` whose barycentric acceleration is `a_O`. For a point with
rotating-frame position `r`, velocity `v_rot` and acceleration `a_rot`
(derivatives taken component-wise in the rotating basis):

```
m · a_rot = F_real  − 2m · ω × v_rot          (Coriolis)
                    − m · ω × (ω × r)         (centrifugal)
                    − m · α × r               (Euler, α = dω/dt)
                    − m · a_O                 (translational)
```

[1][2] The centrifugal term simplifies to `+m ω² ρ e_ρ`, where `ρ` is
distance from the spin **axis** and `e_ρ` points away from the axis —
perpendicular to `ω`, independent of position along the axis. The
Coriolis term is perpendicular to both `ω` and `v_rot`, does no work, and
vanishes for a point at rest in the rotating frame. `v_rot` is *not* the
inertial velocity projected onto the axes; the two differ by
`ω × r` (see §2.3). Every term on the right is fictitious: it vanishes
in the barycentric frame, and omitting or double-counting any of them in
a rotating-frame *prediction* is the docking-nav §7 trap.

### 2.3 Converting between frames without integrating in them

A `FramePose` gives origin `O` (barycentric, f64) and rotation `R`
(frame-local → barycentric). For presentation and HUD only:

```
p_local  = R⁻¹ · (p_bary − O)
v_rot    = R⁻¹ · (v_bary − v_O − ω × (p_bary − O))
```

`v_O` is the origin point's barycentric velocity (for a `Body` frame,
`v_cm + ω × r_anchor`). These are *evaluations*, not integration: the
suit is advanced barycentrically, then projected for display. Guidance
that must integrate in a rotating frame (e.g. a ring-orbit predictor)
uses the full §2.2 equation — Hill/CW (§3 of docking-nav) is the
special case for orbital frames — never `a_rot = F/m` alone.

### 2.4 What "apparent gravity" means, precisely

In a rotating frame a free particle accelerates relative to the frame by

```
g_eff = g_real − ω × (ω × r) − α × r − a_O
      = g_real + ω² ρ e_ρ − α × r − a_O
```

`g_eff` is what a plumb line / a dropped ball *appears* to do to a
rotating observer. On a freely orbiting ring, `g_real ≈ a_O` (the ring
and its occupants fall together; only the tidal differential survives),
so `g_eff ≈ ω² ρ e_ρ` — outward from the axis. On a rotating planet,
`g_eff` tilts away from the radial direction toward the equator by the
centrifugal term. **Grounding does not use `g_eff` alone:** the grounded
controller needs a *support normal* from the probe (§3), which for a
sphere is radial and for a ring is axis-radial. Where the two diverge
(rotating planet, §7.3) the probe normal wins for standing; `g_eff` is
the acceleration the free suit actually feels when it jumps.

---

## 3. Unified representation: gravity as a support query

ADR-0011 §2.6 names three `GravityKind`s. This brief keeps that enum but
sharpens the contract into two separate outputs, because conflating them
is what causes the §8 bugs:

```
struct GravityQuery {                 // derived per micro-step, f64
    free_accel: DVec3,                // what a free suit accelerates by:
                                      //   n-body gravity (+ magnetic field
                                      //   if in range, §5; + medium, §6)
    support: Option<Support>,         // what the suit can stand on, if any
}
struct Support {
    ground: BodyId,
    up: DVec3,                        // probe normal, barycentric
    surface_velocity: DVec3,          // v_cm + ω × r at the contact point
    kind: GravityKind,                // Planetary | Rotating | Magnetic
    support_accel: f64,               // magnitude holding the suit down
                                      //   (ω²ρ for a ring, probe g for a
                                      //    planet, field strength for mag)
}
```

Rules:

- **Free acceleration is always the n-body field** (plus the two explicit
  suit-only terms). Rotating gravity adds *nothing* here — no `ω²ρ`
  term, ever. The suit in free flight over a ring flies straight
  (barycentrically); it only "falls outward" when *viewed* from the ring.
- **Support is a contact/regime query**, evaluated from the
  `SurfaceProbe` (ADR-0011 §2.5): sphere backend in v0.3, mesh later.
  The grounded controller engages only if the probe reports contact
  *and* `support_accel ≥ min_support` (content-configurable; magnetic
  fields set their own). Below threshold — hub of a ring, pole of a
  spinning sphere — the suit is in free flight, correctly.
- **Walking is relative.** While grounded, the controller drives
  `v_suit − surface_velocity` (tangent part) toward the walk input,
  projected onto the tangent plane defined by `up`. This one rule covers
  a still planet (`surface_velocity = v_cm`), a spinning floor
  (`+ ω × r`), and a magnetic wall (probe normal from the wall). It
  never writes `v_suit` from a frame transform.
- **Transitions are state changes, not mode switches.** Leaving a ring
  floor is `support = None` with the suit's current barycentric velocity
  (which includes the floor's `ω × r` — the suit keeps the tangential
  speed it had standing). Jumping is `support = None` plus
  `v += up · v_jump`. Boarding a ship is capture (ADR-0006), as in
  eva.md §3.1. No position is ever written from a frame.

---

## 4. Rotating ring: centrifugal gravity

### 4.1 Geometry: down is away from the axis, not away from the centre

A ring habitat is a torus / cylindrical drum rotating about its symmetry
axis. Occupants stand on the **inner** surface, heads toward the axis.
The support normal is

```
up = −e_ρ  (toward the axis),   support_accel = ω² ρ,   ρ = distance from axis
```

i.e. the floor is at fixed `ρ = R_ring` and the walking plane is
spanned by `e_θ` (around the ring) and `e_z` (along the axis). The
sphere formula `up = (x − x_body)/|…|` is **wrong here**: it points
radially from the *centre of mass*, which on a ring with an offset axis
is neither the floor normal nor the direction of `ω²ρ`. The probe for a
ring returns the axis-radial normal and `surface_velocity = v_cm +
ω × (p − axis_point)`. For an **outer** surface (the outside of a
spinning sphere — the only rotating geometry v0.3 ships), the normal
*is* radial from the centre, but `support_accel = ω² ρ_axis` still uses
the axis distance, so the poles (`ρ = 0`) are weightless patches even at
1 g on the equator. Content must keep walkable floors at fixed `ρ`.

Design numbers (`ω = √(g/R)`, `T = 2π√(R/g)`):

| Ring radius `R` (m) | ω for 1 g (rad/s) | Rate | Period | ω for 0.3 g |
|---|---|---|---|---|
| 10 | 0.99 | 9.5 rpm | 6.3 s | 5.2 rpm |
| 25 | 0.63 | 6.0 rpm | 10.0 s | 3.3 rpm |
| 56 | 0.42 | 4.0 rpm | 15.0 s | 2.2 rpm |
| 100 | 0.31 | 3.0 rpm | 20.1 s | 1.6 rpm |
| 200 | 0.22 | 2.1 rpm | 28.4 s | 1.2 rpm |
| 400 | 0.16 | 1.5 rpm | 40.2 s | 0.83 rpm |

The 56 m / 4 rpm / 1 g row is the worked example in Clément et al. [3].
For 0.5 g, divide every rate by √2. Small rings buy radius with rpm, and
rpm is exactly what drives Coriolis and head-tilt problems (§4.3–4.4);
the trade is structural, not stylistic.

### 4.2 Gradient: head-to-foot gravity difference

Because `a = ω²ρ`, `da/a = dρ/ρ`. A 1.7 m tall person standing on a
10 m ring feels **17 % less** at the head than at the feet; on a 100 m
ring, 1.7 %; on a 56 m ring, 3 %. The gradient also tilts the local
`g_eff` direction across the body and changes hydrostatic pressure head
to foot [3]. Gameplay consequence: small rings make jumping, throwing
and stairs feel noticeably non-uniform *in the rotating view*; the
barycentric simulation handles this automatically because the floor
constraint and free flight are both computed in f64 from the same
`ω`. No gradient term is added anywhere. Content rule: rings below
~25 m should not be presented as comfortable 1 g habitats (see §4.4);
use them, if at all, for short-radius centrifuge-style content.

### 4.3 Coriolis on suit movement (the feel the player must learn)

In the ring frame, a suit moving with `v_rot` feels
`a_Cor = −2 ω × v_rot` [1][2]. At 1 g on a 100 m ring
(`ω = 0.313 rad/s`):

| `v_rot` | Coriolis accel | As fraction of 1 g |
|---|---|---|
| 1.5 m/s (walk) | 0.94 m/s² | 0.10 g |
| 5 m/s (run / shove) | 3.1 m/s² | 0.32 g |
| 10 m/s (thrown object) | 6.3 m/s² | 0.64 g |

On a 10 m ring (`ω = 0.99`) the same walk gives 3.0 m/s² and a throw
19.8 m/s² — more than the artificial gravity itself. Sign and direction
(`ω = +z`, `e_ρ = +x`, `e_θ = +y`):

- **Moving radially outward** (jumping "up" on an inner ring, or a
  thrown ball toward the axis is the reverse): deflected **backward**,
  against the rotation (`−e_θ`).
- **Moving radially inward** (toward the floor, "down"): deflected
  **forward**, with the rotation.
- **Moving with the rotation** (`+e_θ`): pushed **outward** (away from
  the axis — "up" on an inner ring).
- **Moving against the rotation**: pulled **inward** (toward the floor).

So a walker on a ring who steps "up" (inward) drifts forward under their
feet; a ball thrown across the ring curves sideways; a suit that
free-flies across the ring interior traces a curve in ring coordinates
while flying straight barycentrically. This is the lived experience
Dipert reports from rotating-analog juggling: planning in the inertial
frame "caused headaches"; thinking in the rotating frame's curved
trajectories worked [4]. The simulation gets all of this for free from
the barycentric constraint (§4.5); the *player* gets it only if the
camera/HUD stay in the ring frame while physics stays inertial.

### 4.4 Head-tilt / cross-coupled problem

Tilting or turning the head out of the plane of rotation changes the
angular velocity vector seen by the semicircular canals: a head rotation
about an axis **not parallel to `ω`** stimulates canals in planes other
than the one being rotated in, producing an illusory roll/yaw ("tumbling")
sensation and, typically, motion sickness [3][5]. Illusion intensity
scales with spin rate × head-tilt magnitude × head-tilt velocity [5].
In the 50-day incremental acclimation study, subjects performed roll
head tilts every ~30 s while spinning; tolerable spin rose from 1.4 rpm
to 26.2 rpm over 50 daily sessions (1.17 rpm/session), with no more
than slight motion sickness — i.e. tolerance is *trained and individual*,
not a universal constant [5]. Clément et al. note older comfort limits
(≈2 rpm) are probably overly conservative after habituation, but the
limits were derived under specific conditions [3].

Design rules:

- **Camera look is not a vestibular input.** The first-person camera's
  look direction is presentation state. Do not couple it to `SuitState`,
  thrust direction beyond the normal look-forward mapping, or any
  physics penalty. A player turning the mouse fast on a 4 rpm ring must
  not physically deflect the suit.
- **No nausea/penalty simulation by default.** If a comfort/realism
  option is added later, it is presentation-only: a graded sway /
  vignette driven by `ω · |Ω_head,⊥|` (head angular velocity
  perpendicular to `ω`), never writing physics. Default off.
- **Content guidance:** keep continuously occupied rings at ≲ 2 rpm
  (large radius) for comfort-first content; short-radius / high-rpm
  centrifuges are exercise or training content, where acclimation is
  part of the fiction. Spin-up and spin-down are slow (minutes), so the
  Euler term (§4.5) stays negligible in normal play.

### 4.5 Suit movement on a ring: what the micro-stepper does

Per suit micro-step (ADR-0011 §2.3), unchanged except for the probe:

1. Sample n-body gravity (the ring's own mass is negligible; the planet
   pulls suit and ring together — common-mode, §1).
2. Apply thrust / magnetic field / medium terms (barycentric f64).
3. Tether constraint if taut (anchor velocity includes `ω × r`).
4. Probe the floor. If grounded: project the suit to the floor surface
   (`ρ = R_ring` for a ring, `|p − x_body| = R + r_suit` for a sphere),
   remove the inward *relative* normal velocity against
   `surface_velocity`, and drive the tangent part of
   `v_suit − surface_velocity` toward the walk input. The Coriolis
   deflection of a *walking* suit is therefore not a force to add — it
   emerges because the floor point moves and the constraint re-projects
   every micro-step (eva.md §5.3, same conclusion).
5. If free: integrate barycentrically. Re-ground on probe contact.
   Jump = `v += up · v_jump` with `up` toward the axis.

Spin-up / spin-down (`α ≠ 0`) needs **no** Euler term in physics: the
suit is not in the rotating frame, and the floor's point velocity
`v_cm + ω(t) × r` already reflects the changing `ω`. The Euler term
`−α × r` appears only if guidance *predicts* trajectories in the ring
frame during a spin change — then it must be included or predictions
err by `α·r` (e.g. `α = 0.01 rad/s²` at `r = 100 m` is 1 m/s², 0.1 g).
v0.3 content spins at constant `ω`; treat `α` as a HUD-only concern.

---

## 5. Magnetic boots and gravity plating: short-range, feet-only

### 5.1 What real magnetism can and cannot do

Magnetic attraction requires ferromagnetic material in the floor and
falls steeply with distance (a permanent magnet's field falls as
`1/r³`, its force gradient as `1/r⁴`). Most station structure is
aluminium, titanium and composites — non-ferrous — so a real magnetic
boot system needs deliberate ferromagnetic plating, and even then it
holds only at contact range, loads only the boots (the skeleton and
torso remain weightless and can rotate independently), and provides no
body-wide weight transfer [6][7]. "Magnetic gravity" for a whole
station is energetically and materially impractical [7]. This brief
therefore models magnetism as a **grip device**, never as a field that
replaces gravity, and says so in HUD/physiology text.

### 5.2 Representation: suit-only acceleration, then the normal controller

Per ADR-0011 §2.6, a `SurfaceGravityField` is authored on a body or
surface frame:

```
SurfaceGravityField {
    body, direction_source, strength_accel, falloff, d_max
}
```

In the suit micro-stepper only (never `force.rs`, never other bodies,
never debris):

```
if probe clearance ≤ d_max and surface is flagged ferromagnetic:
    free_accel += −strength_accel · falloff(clearance / d_max) · up
    support = Magnetic { up = probe normal, surface_velocity,
                         support_accel = strength_accel · falloff(...) }
```

`falloff` is content data (default: full strength to 0.05 m, linear to
zero at `d_max = 0.15 m`); a steeper falloff approximates a real magnet
better but makes engagement feel binary — tune by feel, keep it
deterministic. Grounding then uses the *same* tangent-servo controller
as planetary walking, with `up` from the probe (floor, wall or ceiling
alike). Two sub-cases:

- **Mag-boots (default):** the field is gated on the suit's boots flag
  and on near-contact range. The torso is not loaded: free flight away
  from the surface is ordinary n-body free fall, and a suit that steps
  off a plated edge falls. One boot on, one off = no support (v0.3
  keeps a single suit flag; per-limb boot state is v0.4+).
- **Gravity plating (explicit fiction, opt-in per surface):** a
  body-wide suit-only acceleration toward the plating within a larger
  `d_max`, e.g. a station deck that "holds" the player. Same code path,
  different `d_max`/strength and a content flag that says this is
  plating, not boots. Still suit-only: a ship, asteroid or NPC body in
  the same region feels nothing.

### 5.3 Movement feel

Walking on a magnetic floor is *pulling* the feet forward, not stepping
under weight: the grounded servo gives the same tangent speeds, but a
jump is a push-off with no weight to recover, and a stumble is a drift,
not a fall. In zero-g station decks this is the difference between
traversing a corridor and swimming through it — which is its real
purpose [6]. Magnetic support must **not** be used to fake rotating
gravity: a magnetic ring floor with no spin is zero-g with grip, and
the HUD must label it as such (the Coriolis-free, gradient-free feel
is the tell).

---

## 6. Gel tanks: a medium, not a gravity type

"Gel tank" covers three different things, and none of them is a
`GravityKind`:

1. **Immersion training analog.** Neutral-buoyancy pools (and dry
   immersion) simulate weightlessness by cancelling weight with
   buoyancy, not by creating gravity [8][9]. They are *zero-g
   simulators* on Earth. In space a suit immersed in gel is still in
   free fall; the gel just adds buoyancy against whatever real gravity
   exists and drag against motion.
2. **Gel / liquid suit.** A viscous medium in the suit distributes
   pressure and damps impacts. It does not press the body "down" in any
   direction unless the container accelerates or rotates — at which
   point the acceleration is the container's, i.e. §4 or linear thrust,
   not the gel's.
3. **Pressurised fluid habitat.** Hydrostatic pressure `∇p = ρ · g_eff`
   follows whatever effective gravity the habitat already has. A gel
   tank on a ring is a ring with drag; a gel tank in free fall is a
   tank of floating gel.

### 6.1 Representation (v0.4+, content-only)

A medium is suit-micro-stepper state, not a gravity source:

```
Medium { density, drag_k, buoyancy_fraction }   // per container/body
a_medium = −(drag_k / m) · |v_rel_medium| · v_rel_medium   // drag
         − buoyancy_fraction · g_real            // buoyancy opposes
                                                 // real gravity only
```

`v_rel_medium` is the suit's velocity relative to the medium's container
(a `Body` with attitude, so `v_container + ω × r` applies as usual).
There is **no support**: no `up`, no grounding servo, no `min_support`
gate. Locomotion in a gel tank is swim/climb — thrust against the
medium, handholds on the container — with the camera `up` taken from
the container/planet probe, not from the gel. Entering/leaving a tank
is a container contact / capture transition (ADR-0006 pattern), not a
gravity switch.

### 6.2 Why this is deferred

Gel tanks need a container interior (mesh/capsule colliders,
ADR-0011 §4.2), a medium volume query, and locomotion feel work that
spheres and rings do not. They add no new gravity physics — only drag
and buoyancy — so they are sequenced after rotating habitats (§9) and
must not block v0.3. Any fiction that calls a gel tank "artificial
gravity" should be labelled in-content as immersion/damping, per §5.1's
labelling rule.

---

## 7. Planetary gravity: real gravity + surface normal

### 7.1 The baseline (v0.3 default)

Free acceleration is the n-body field, `a = −μ · r_vec / (|r_vec|² +
ε²)^(3/2)` with the world's softening `ε` (negligible at the surface,
`R ≫ ε`). Support comes from the sphere probe:

```
r_vec = p_suit − x_body;   up = r_vec / |r_vec|;   support_accel = |a| at the surface
grounded ⇔ |r_vec| − R ≤ r_suit + tol  and  relative normal velocity ≤ 0
```

The grounded controller (§3) projects to `|r_vec| = R + r_suit`,
kills the inward relative normal velocity, and drives the tangent
velocity. Camera `up` is the smoothed probe normal (quaternion slerp /
parallel transport of heading, eva.md §5.1). Pocket surface gravity of
0.9–5.2 m/s² makes jumps floaty — that is correct, not a bug.

### 7.2 Nearby bodies are automatic

Because the suit samples the full field, a moon, asteroid or star nearby
pulls the suit differentially — no special casing, and **never** subtract
the planet's gravity at the anchor (that erases the tidal differential
the suit actually feels; docking-nav §7.6). Near a station, the
station's mass is negligible against the planet's, so the suit shares
the station's orbital free-fall and does not "fall onto" the station.

### 7.3 Rotating planets (v0.4+ note)

If a planet later gets `ω ≠ 0`, two things diverge: the probe normal
(still radial for a sphere) and `g_eff = g_real + ω²ρ e_ρ` (§2.4),
which tilts toward the equator. Grounding keeps the probe normal;
free flight uses the n-body field (the centrifugal tilt is *not* added
as a force — it is what the floor's contact and the rotating frame
describe). v0.3 keeps planets at `ω = 0`; the math above is the
contract for when they spin.

---

## 8. The Coriolis trap (consolidated)

The single most likely gravity bug, in several costumes. All of these
are wrong:

- **Adding `−2ω×v + ω²ρ` to `external_accel`.** In free flight this
  invents a force that does not exist inertially (a suit thrown across
  a ring interior would curve away from the axis in barycentric space
  instead of flying straight). While grounded it *double-counts*: the
  floor's normal force already supplies the centripetal acceleration.
  Pseudo-forces belong in §2.2 predictions, never in the stepper.
- **Using `v` instead of `v_rot` (or `v_rel`).** Coriolis depends on
  velocity *relative to the rotating frame*. Using barycentric `v`
  injects the floor's own `ω × r` into the deflection — at 100 m and
  1 g that is a spurious ~9.8 m/s². The grounded controller's
  `v_suit − surface_velocity` is the correct relative quantity.
- **Ring normal from the centre.** `up = (p − x_body)/|…|` on a ring
  tilts the floor, misplaces the walking plane, and at a hub-adjacent
  axis offset can point *sideways*. Ring normal is axis-radial (§4.1).
- **Forgetting Euler on spin-up / spin-down** in rotating-frame
  *predictions* (HUD trajectory forecasts during a spin change). In
  physics it is unnecessary — but only because the floor velocity
  already carries `ω(t)`. A rotating-frame integrator that drops `α`
  while physics uses `ω(t)` will disagree with physics by `α·r`.
- **Forgetting the translational term `−a_O`.** A ring in orbit
  accelerates at ~66.7 m/s²; a rotating-frame model that omits `−a_O`
  predicts the crew being crushed against the floor. The common-mode
  cancellation (`g_real ≈ a_O`) is the whole reason the ring works.
- **Head-tilt penalties in physics.** Coupling camera look rate to
  suit deflection, nausea states, or thrust is a vestibular effect
  leaking into the integrator (§4.4). Presentation only, default off.
- **Magnetic "gravity" in `force.rs`.** A field that accelerates suits
  but not debris/asteroids is not a gravity field; putting it in the
  n-body kernel would corrupt every other body's orbit. Suit-only, §5.
- **Gel as a `GravityKind`.** Inventing a "down" for a co-moving gel
  tank produces weight in free fall. Medium = drag + buoyancy only (§6).

Acceptance invariant (ADR-0011 §1.4): **every gravity result — ground
engagement, walk velocity, free-flight acceleration — must be bitwise
identical under any `FrameId` switch and under any presentation-frame
rotation.** If switching the camera frame changes where the suit goes,
a rotating frame leaked into physics.

---

## 9. v0.3+ sequencing

Following ADR-0011 Waves A–D, gravity-specific exit gates:

| Wave | Gravity work | Exit gate |
|---|---|---|
| **A — attitude + frames** | `attitudes` side table; `FramePose` with rotation; surface velocity `v_cm + ω × r` in one lookup. Content stays `ω = 0`. | `frame_pose_system_body_surface_chain`, `frame_switch_does_not_change_physics` (ADR-0011 §1.6). |
| **B — suit actor** | Micro-stepper sampling the n-body field; `GravityQuery.free_accel` = field only. No support yet (free-fly). | `suit_feels_all_bodies`, `suit_skipped_by_nbody_step` (ADR-0011 §2.7). |
| **C — walking** | Sphere probe; `Support` with planetary normal; grounded tangent servo; jump. | `walk_on_sphere_follows_curvature`, `suit_falls_on_planet`. |
| **D — variants** | Rotating *outer-sphere* walking (`ω × r` surface velocity, axis-distance `support_accel`); `SurfaceGravityField` magnetic/plating + boots flag; HUD reference-frame labels. | `walk_matches_spinning_surface_velocity` (ADR-0011 §2.7) + ring Coriolis tests (§9.1). |
| **v0.4 — habitats** | Inner-surface ring collider + interior frame; rotating planets (`g_eff` tilt); gel medium (drag + buoyancy) behind container colliders; per-limb boots. | Ring interior walking test: `ρ = R_ring` invariant, axis-radial `up`, Coriolis sign test. |

Rationale: planetary gravity is free (it already exists); rotating
gravity needs only the attitude lookup plus the *relative-velocity*
discipline that Wave C's controller already embodies; magnetic fields
are the smallest new term and prove the suit-only-field seam before any
interior content exists. Rings as *habitats* (inner surfaces, rooms,
spokes) wait on mesh/capsule colliders, exactly as ADR-0011 §4.2
defers interiors. Gel waits on containers. No gravity type in this
document requires touching `StepConfig`, Yoshida-4, or `force.rs`.

### 9.1 Gravity-specific acceptance tests (headless, `stellar-physics`)

- `ring_normal_from_axis_not_centre`: ring floor with axis offset from
  the body centre; probe `up` is axis-radial, not centre-radial, and
  `support_accel = ω²ρ` uses axis distance.
- `free_flight_over_ring_is_inertial`: suit thrown across a ring
  interior under gravity only follows the barycentric trajectory; no
  outward `ω²ρ` acceleration appears in the stepper (fails if
  centrifugal is added as a force).
- `coriolis_sign_in_ring_frame`: the same throw, projected into ring
  coordinates, curves backward when thrown radially outward and
  forward when thrown inward (§4.3 table).
- `walk_matches_ring_surface_velocity`: grounded suit on a spinning
  surface moves at `v_cm + ω × r` plus the walk input relative to the
  floor, over 10k micro-steps.
- `hub_is_zero_g`: at `ρ → 0` (ring hub / sphere pole) support
  disengages below `min_support`; suit free-flies.
- `magnetic_no_effect_beyond_dmax`: suit at `d_max + 1 cm` feels no
  field acceleration; a second (non-suit) body in the same region is
  bitwise unaffected.
- `magnetic_wall_uses_probe_normal`: on a vertical flagged wall, `up`
  is the wall normal and the tangent servo walks vertically.
- `gel_drag_only`: suit in a co-moving medium at rest accelerates by
  drag/buoyancy only — no support, no invented `down` in free fall.
- `spinup_needs_no_euler_in_physics`: ramp `ω` over time; grounded
  suit stays on the floor via `ω(t) × r` alone, no `α` term anywhere
  in the stepper.

---

## 10. Reconciliation with eva.md

`docs/research/eva.md` §5.2–5.3 reaches the same conclusions on
planetary, rotating and magnetic types (axis-radial down, Coriolis via
the moving-floor constraint, magnetic grip as "not gravity"). Two
differences, resolved in favour of ADR-0011 (which froze its contracts
after eva.md was drafted):

1. **Suit integration:** eva.md §3.4 proposes a global 1/120 s substep
   while EVA is active. ADR-0011 §2.1–2.3 rejects this (60× n-body
   cost) in favour of a dedicated suit micro-stepper (default 1/60 s)
   inside the 1 s macro step. All gravity math here is written against
   the micro-stepper.
2. **Magnetic model:** eva.md §5.2 sketches a sticky contact
   constraint; ADR-0011 §2.6 specifies a `SurfaceGravityField`
   acceleration in the suit micro-stepper. This brief follows ADR-0011
   (§5) — the acceleration form handles approach from a short distance
   and falloff cleanly, while the grounded servo still does the
   holding. The sticky-constraint behaviour (engage at contact, hold
   while grounded) is preserved as the `support` half of the query.

Gel tanks appear in neither prior document; §6 is new and is a
deferral, not a v0.3 feature.

---

## References

1. Idema, T., "7.02: Rotating Reference Frames", *University Physics:
   Mechanics and Relativity*, LibreTexts — acceleration transformation,
   Coriolis `−2m ω × v`, centrifugal `−m ω × (ω × r)`, Euler
   `−m ω̇ × r`, translational terms; centrifugal `= m ω²ρ ê_ρ`.
   https://phys.libretexts.org/Bookshelves/University_Physics/Mechanics_and_Relativity_(Idema)/07%3A_General_Rotational_Motion/7.02%3A_Rotating_Reference_Frames
2. MIT OpenCourseWare 8.01SC, Chapter 31: Non-Inertial Linear and
   Rotating Reference Frames — same pseudo-force decomposition.
   https://ocw.mit.edu/courses/8-01sc-classical-mechanics-fall-2016/mit8_01scs22_chapter31.pdf
3. Clément, G., et al. (2015), "Artificial gravity as a countermeasure
   for mitigating physiological deconditioning during long-duration
   space missions", *Frontiers in Systems Neuroscience* 9:92 —
   centrifugal force `∝ ω²r` (56 m / 4 rpm / 1 g example), gravity
   gradient, cross-coupled head-movement stimulation of all three
   semicircular canals, Coriolis `∝` velocity × mass × rotation rate
   (radius-independent), comfort-limit history.
   https://doi.org/10.3389/fnsys.2015.00092
4. Dipert, R. (2023), "Simplified equations for object trajectories in
   rotating space habitats and space juggling",
   *Frontiers in Physiology* — rotating-habitat trajectories, Coriolis /
   centrifugal adaptation, inertial-frame planning difficulty in
   rotating-analog practice.
   https://pmc.ncbi.nlm.nih.gov/articles/PMC10570307/
5. "Improved feasibility of astronaut short-radius artificial gravity
   through a 50-day incremental, personalized, vestibular acclimation
   protocol" — Coriolis cross-coupled (CC) illusion from head tilts out
   of the rotation plane; intensity `∝` spin rate × tilt magnitude ×
   tilt velocity; tolerable spin 1.4 → 26.2 rpm over 50 daily sessions.
   https://pmc.ncbi.nlm.nih.gov/articles/PMC7450067/
6. "Are magnetic boots in space practical?", Space Stack Exchange —
   non-ferrous station mass, short-range attraction, no body-weight
   load path. https://space.stackexchange.com/questions/12725/are-magnetic-boots-in-space-practical
7. "Magnetism for Artificial Gravity is a Terrible Idea",
   Worldbuilding Stack Exchange — magnetising station-scale structure
   is energetically impractical; magnetic fields do not load the
   skeleton. https://worldbuilding.stackexchange.com/questions/237399/could-magnetism-work-in-place-of-gravity-for-large-bases-in-space
8. "Ground-Based Analogs for Human Spaceflight", *Frontiers in
   Physiology* 11:716 (2020) — dry/wet immersion, head-down tilt and
   bed rest as imperfect microgravity analogs; dry immersion's
   hydrostatic compression / head-ward fluid shift.
   https://doi.org/10.3389/fphys.2020.00716
9. National Air and Space Museum, "Inventing Underwater Training for
   Walking in Space" — neutral-buoyancy training cancels weight with
   buoyancy to simulate zero gravity (it creates no gravity).
   https://airandspace.si.edu/stories/editorial/inventing-underwater-training-walking-space
10. NASA, "Artificial Gravity" (Houston, We Have a Podcast) —
    rotating-vehicle artificial gravity, `ω²r`.
    https://www.nasa.gov/podcasts/houston-we-have-a-podcast/artificial-gravity/
11. Hall, T. W., "Artificial Gravity in Theory and Practice",
    ICES-2016-194 — comfort-chart history (2 rpm comfortable in early
    estimates), design scaling `R ∝ A/Ω²`.
    https://spacearchitect.org/pubs/ICES-2016-194.pdf
12. Internal contracts: `docs/adr/0002-units-and-frames.md` (§2 f64
    origin + f32 local transforms; §4 origin change/interpolation);
    `docs/adr/0011-eva-nested-frames.md` (§1.4 physics never in a
    non-inertial frame; §2.3 suit micro-stepping; §2.5 walking on
    spherical surfaces; §2.6 artificial gravity types; Waves A–D);
    `docs/adr/0006-contacts-and-attachments.md` (§2.1 port velocity
    `v_cm + ω × r`, §2.4 pinned children); `docs/research/eva.md`
    (§5.1 sphere walking, §5.3 rotating-floor walking, §7 transition
    traps); `docs/research/docking-nav.md` (§2.3 rotating-frame
    derivatives, §3 Hill/CW fictitious terms, §7 moving-frame traps);
    `docs/demo-system.md` (pocket-system surface gravities 0.9–5.2 m/s²).
