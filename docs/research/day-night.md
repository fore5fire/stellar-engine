# Day/Night and Seasonal Cycles (v0.3+): Emergent from the n-body Sim

**Status:** Research / design recommendation. No engine code yet.
**Scope:** Day/night and seasons as a *consequence* of state the sim
already integrates — barycentric positions of two stars, planetary
orbits, and a new axial-rotation (attitude) state — not as a clock,
a day counter, or a season enum. Exterior view on the current
two-`DirectionalLight` rig, plus the surface/terrain lighting it
must grow into, on the AMD Radeon 740M (Vulkan, 1080p, Medium
≤ 16.6 ms p95) and in WebGL2 (wasm, 720p, ≤ 33 ms p95).
**Inputs:** `docs/research/atmosphere.md` (§4–§5 two-star LUT
evaluation, §8 deferred surface work), `crates/stellar-engine/src/render/lighting.rs`
(`sync_star_lights`, `star_light_direction`, `illuminance_at`,
`GlobalAmbientLight` 250 cd/m²), `docs/lighting-spec.md` §1.1
(focus-sampled rig, documented all-bodies-same-direction
approximation), `crates/stellar-physics/src/{body,integrator,world}.rs`
(no attitude state; Yoshida-4 / Leapfrog-2, `Body` = mass, radius,
position, velocity, `external_accel` only), `docs/adr/0011-eva-nested-frames.md`
§1.1 (attitude as a `PhysicsWorld` side table — the decision this
doc builds on), `docs/adr/0002-units-and-frames.md` §6–7 (f64
barycentric → f32 local; lighting directions in f64),
`crates/stellar-demo/src/system.rs` (Keplerian seeding: node line
+ x, orbital plane rotated about x by inclination, so the
reference plane is XZ and **+Y is "north"**), `docs/adr/0006-contacts-and-attachments.md`
§2.1 and `docs/adr/0010-ship-modules.md` §6.4 (why attitude must
*not* become `Body` fields).

## 0. Recommendation (TL;DR)

1. **No day/night system, no season system.** Both are derived
   queries over state that already exists or is added in §7:
   star positions from the n-body integrator, and one attitude
   entry per spinning body. "Local noon", "solstice", and
   "perihilium" are diagnostics computed on demand, never state.
2. **Add attitude to `stellar-physics` as a sparse side table on
   `PhysicsWorld`, not as fields on `Body`.** `BodyAttitude {
   orientation: DQuat, angular_velocity: Vec3d }` in
   `BTreeMap<BodyId, BodyAttitude>` with `#[serde(default)]`
   (ADR-0011 §1.1). Bodies with no entry are non-rotating
   (identity, ω = 0). This answers the "angular velocity on
   `Body`?" question: **no** — see §7.2 for why the field form
   was already considered and rejected.
3. **v0.3 attitude model: precession-free rigid rotation about a
   fixed principal axis.** Constant inertial `ω`, spin about the
   body-fixed local +Y (north) axis, exact exponential-map
   quaternion update once per `PhysicsWorld::step`. No torque,
   no Euler wobble, no precession, no tidal despin (§3).
   Torque/inertia/Euler dynamics are a clean later addition
   (§3.4), not a v0.3 prerequisite.
4. **Exterior terminators need no lighting change.** Each star
   already gets a `DirectionalLight` aimed star → focus sample
   in f64 (`lighting.rs` `sync_star_lights`). The terminator of
   each star is therefore already placed by the real, live
   star→planet geometry, to within a documented focus-parallax
   error (§4.1). Rotation becomes visible only once the surface
   is asymmetric (texture/terrain); on today's shared flat
   icosphere it is unobservable by construction (§4.4).
5. **Two stars = two terminators, always summed, never merged.**
   Illumination is `Σ_i` over stars; a point is lit by one,
   both, or neither. There is no single terminator, no single
   sunrise, and no "dominant star" shortcut for diffuse light
   (§4.2, mirroring `atmosphere.md` §5).
6. **Seasons emerge from pole × orbit geometry, modulated by
   eccentricity.** Obliquity is the angle between the spin pole
   and the orbit normal; as the planet orbits, the star
   direction sweeps through the tilted equatorial plane and
   declination varies. Eccentricity changes *how bright* and
   *how long* each season is, not *which* hemisphere is summer
   (§5). In a circumbinary system there are two declinations
   (one per star) and the total-insolation season is their
   flux-weighted sum.

## 1. The principle: derive, don't schedule

A day is "the time between successive alignments of a fixed
surface feature with a star direction". A season is "the
interval over which one hemisphere is tilted toward the
dominant star(s)". Neither needs a counter: given

- `planet.position`, `star_i.position` (integrated, f64), and
- the planet's attitude `q(t)` (§2),

everything else — sub-solar point, terminator position,
declination, day length, local solar time — is a pure function
of that state at query time. This matters because the n-body
sim is *not* periodic in any simple way: the binary pair
wobbles, planet orbits precess and exchange energy, and star
directions as seen from a planet contain the binary period,
the planet's orbital period, and the spin period
superposed. Any phase accumulator (`day_phase += dt / day_length`)
drifts from the geometry the moment a warp, pause, save/load,
or a perturbed orbit intervenes. State-derived queries cannot
drift: they are definitionally the geometry.

Consequences for the architecture:

- **Warp and pause are free.** Attitude advances only inside
  `PhysicsWorld::step` (§3.2); render systems never integrate
  rotation. Pausing the sim freezes day/night exactly; warp
  scales `dt` and the exponential update stays exact (§3.1).
- **Save/load is free.** `orientation` + `angular_velocity`
  serialise with the world (side table, §7). No derived
  day-phase to reconcile.
- **Determinism is free.** All attitude math is f64, CPU-side,
  no wall clock, no render `dt` (consistent with the integrator
  and with ADR-0011's "pure f64 and deterministic" frame
  resolution).

## 2. Attitude state and conventions

### 2.1 What is stored

Per ADR-0011 §1.1, one entry per body that spins:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BodyAttitude {
    /// Body-fixed -> barycentric rotation. Default identity.
    pub orientation: DQuat,
    /// Spin vector, rad/s, in the barycentric (inertial) frame.
    /// Default zero. v0.3: constant; parallel to the local +Y axis
    /// expressed in barycentric space (see §2.2).
    pub angular_velocity: Vec3d,
}
```

`DQuat`/`Vec3d` are the existing `stellar-physics` aliases over
`glam::DQuat`/`DVec3` (`lib.rs`); no new dependency. The table
lives on `PhysicsWorld` as `attitudes: BTreeMap<BodyId,
BodyAttitude>` with `#[serde(default)]`, sparse: absence of an
entry *means* identity/zero, so old snapshots and non-spinning
bodies cost nothing. This is the same additive pattern already
used for `contact_state` and `attachments` in `world.rs`.

### 2.2 Conventions that must be fixed before any code

- **Local +Y is north.** The spin axis in body-fixed coordinates
  is local +Y; the spin pole in barycentric space is
  `pole = orientation * (0, 1, 0)`. A surface feature at local
  latitude φ has local normal `(cos φ sin λ, sin φ, cos φ cos λ)`
  for longitude λ measured from the local prime meridian
  (local +Z, say). The icosphere is symmetric, so "north" is
  presently a convention, not a visible feature — it becomes
  real the day a texture or terrain heightfield lands (§6).
- **ω is inertial, and in v0.3 it is constant.** Storing ω in
  the barycentric frame (ADR-0011's choice) makes the update
  a premultiplied inertial increment (§3.1) and makes the pole
  fixed in space: no precession by construction. The
  body-fixed view `ω_body = q⁻¹ ω` is then also constant, and
  authoring enforces `ω_body = (0, ±2π/T, 0)` — prograde
  (+Y) or retrograde (−Y) spin about the principal axis only.
  Authoring supplies initial `orientation` (which encodes both
  pole and prime-meridian phase) and period `T`; the helper
  derives `ω = q * (0, ±2π/T, 0)`. Supplying an ω not parallel
  to the local +Y axis is rejected at authoring time — that
  would be spin about a non-principal axis, i.e. Euler wobble,
  which v0.3 deliberately excludes (§3.4).
- **Obliquity is derived, never stored.** `ε = acos(pole · ĥ)`
  where `ĥ` is the unit orbital angular-momentum direction of
  the planet about the system barycentre (or, for a moon,
  about its parent). Because the n-body orbit normal moves
  slightly over time, ε is a slowly varying observable, not a
  constant authored scalar. Storing a fixed "tilt" would
  silently freeze it against a precessing orbit. The demo's
  `incl_deg` is the angle of the orbit plane to the XZ
  reference plane; the effective season amplitude depends on
  the angle between the pole and the *orbit normal*, which is
  a function of both the pole's direction and the orbit's
  inclination (§5.3) — another reason to derive, not store.

## 3. Attitude integration: v0.3 (precession-free) and later

### 3.1 Update rule

For constant inertial ω over a step `dt`, the exact update is
the exponential map:

```text
Δq = (cos(|ω| dt / 2),  sin(|ω| dt / 2) · ω̂)     // unit quaternion
q_new = normalize(Δq ⊗ q)                        // premultiply: inertial increment
```

This is exact for *any* `dt` (no small-angle approximation),
unlike `q += ½ ω_q q dt` Euler stepping, which drifts in norm
and in phase and needs renormalisation to stay usable. It
composes exactly: `n` steps of `dt` equal one step of `n·dt`,
so warp levels and substep counts cannot change the result —
a property worth a headless test (§8). Renormalise every
step anyway (one f64 divide; keeps `|q| = 1` to machine
precision over millions of steps).

### 3.2 Where it runs

One update per logical `PhysicsWorld::step(dt)`, *after* the
translational Yoshida/Leapfrog step, using the same `dt`.
Not inside the kick/drift substeps: in v0.3 attitude does not
feed back into forces, and Yoshida's negative middle drift
(`w0 < 0`) would rotate the body backwards then forwards —
net-correct for constant ω, but pointless work and a trap
the moment torque depends on position or orientation. For
`step_with_contacts`, advance attitude once after
`advance_with_contacts` returns, over the full `dt`: contacts
roll back translational trial states, but v0.3 attitude has no
contact coupling, so a single exact exponential over the
total step is correct regardless of the contact substepping.
When torque arrives (§3.4), this placement must be revisited
— torque evaluation needs the same substep structure as the
forces it couples to.

### 3.3 What v0.3 explicitly does *not* model

- **Precession / nutation.** The pole is fixed in barycentric
  space. Real planets precess under lunisolar and J2 torques
  on 10⁴–10⁵ yr timescales; at demo timescales (planet
  periods of hours, §5.4) this is invisible and its absence
  must be documented, not "fixed" by an ad-hoc drift term.
- **Euler wobble.** Spin is about a principal axis only
  (§2.2). A torque-free triaxial body has ω precessing about
  the (fixed) angular-momentum vector [3]; v0.3 excludes it
  by authoring constraint.
- **Tidal despin / locking.** ω never changes. A synchronous
  moon is achieved only by authoring `T = orbital period`
  (and, for a moon, phase-locking the prime meridian — see
  §5.4), not by physics. Flag any "tidally locked" claim in
  content as authored, not emergent.
- **Atmospheric/ocean thermal torques, magnetic braking.**
  Later (§3.4).

### 3.4 Torque later (shape, not code)

When torque lands, the state changes shape: inertia becomes a
body-fixed principal-axis tensor `I = diag(I₁, I₂, I₃)`, and
the natural state is body-fixed `ω_body` advanced by the Euler
equations `I ω̇ + ω × (I ω) = τ` [3], with `q` advanced by the
same exponential map from `ω_body`. Torque sources, in order
of likely value: (1) gravitational quadrupole torque from
stars (oblateness/J2, drives precession), (2) tidal torque
from a parent body (drives despin/locking), (3) thermal
atmospheric torque (drives seasonal precession modulation).
That upgrade needs an inertia side table alongside
`BodyAttitude` and a substep-coupled integration path; v0.3's
constant-ω update is the `τ = 0`, axisymmetric limit of it,
so nothing in v0.3 needs to be thrown away — only generalised.

## 4. Terminators: what the lighting rig already gets right

### 4.1 Direction from star → focus, in f64

`sync_star_lights` spawns one `DirectionalLight` per
`Kind::Star`, then per frame computes, in f64 barycentric
coordinates, `star_light_direction(sample_f64, star.position)
= normalize(sample − star)` and applies it with
`Transform::look_to` (light shines along −Z, i.e. star →
scene), with `illuminance = clamp(I_v / max(r, R_star)², 1,
2·10⁶)` lux. The sample point is the ship/focus body, else
the camera reconstructed through `FrameOrigin` (ADR-0002 §7:
never subtract f32 local transforms at system scale).

For a surface point `x` on a planet, the terminator of star
`i` is the great circle `n(x) · s_i = 0` where
`s_i = normalize(star_i.position − planet.position)` and
`n(x)` is the world-space surface normal. The rig uses
`s_i` evaluated at the *focus* instead of the planet. The
angular error is bounded by the parallax

```text
Δθ ≲ |planet.position − sample_f64| / |star.position − sample_f64|   (radians)
```

At a 10⁶ m camera–planet separation and a 3·10⁸ m star
distance this is 3.3·10⁻³ rad ≈ 0.19° — sub-pixel at the
demo's framing, and exactly zero when the camera sits on
the planet (the surface case, §6). This is the documented
all-bodies-same-direction approximation of
`lighting-spec.md` §1.1; it is *correct enough by
construction*, and its error bound is stated here so nobody
"fixes" it by moving the sample point per body at O(N²)
cost. Per-planet light evaluation is only needed when a
planet is large on screen *and* far from the focus, and
then only for that planet's light — a future refinement, not
a v0.3 requirement.

Crucially, the terminator **moves with the real star
positions**: because `sync_star_lights` re-derives direction
every frame from integrated positions, a planet's lit
hemisphere tracks the binary's 2 h orbit, the planet's own
orbit, and nothing else. There is no separate "sun angle"
to keep in sync. The one thing rotation changes is *which
longitude* is under the terminator — which brings us to:

### 4.2 Two stars, two terminators, summed

Each star contributes its own terminator plane. A surface
point's diffuse irradiance is

```text
E(x) = Σ_i  E_i · tint_i · max(n(x) · s_i, 0)      (Lambert)
```

with `E_i` from `illuminance_at` evaluated at the planet
(§4.1) and `tint_i` the linear star colour. The sphere
therefore has three illumination regions: both stars (overlap
lens, brightest), one star only (the secondary's warm fill
on the primary's night side — the two-colour cue
`lighting-spec.md` §2.9 already requires), and neither
(true night). This is exactly the summation the atmosphere
shell uses with two LUT lookups (`atmosphere.md` §5); the
same "never pick the dominant star for diffuse" rule applies.
Shadow-caster selection is the *only* place dominance is
used, and only for shadow maps (Medium: dominant only; High:
both) — a shadow-map economy, not an illumination model.
Dropping the secondary's diffuse term would erase the warm
night-side fill that makes the binary readable.

Finite star discs are ignored: the rig is point-sun, so the
terminator is a hard edge. The penumbra width for a disc of
angular diameter ~2.3° (Astraea) / 1.2° (Vesper) at
3·10⁸ m is the same order as the §4.1 parallax error; disc
convolution is deferred with the atmosphere (§8), same
assumption as the LUT shell.

### 4.3 Day/night is geometry, not a flag

"Night" for diagnostics is `max_i (n · s_i) ≤ 0` (no star
above the local horizon) — a predicate on state, computed
when needed. There is no `is_night` state to get out of
sync, and no "day length" constant: day length for latitude
φ and single-star declination δ is the standard sunrise
relation `cos H = −tan φ tan δ` (§5.2), and with two stars
there is no single sunrise at all — each star rises and sets
independently, and "day" for a surface frame is defined by
whether *any* star is above the horizon (or by a stated
total-irradiance threshold). Surface code (§6) must pick
and document its definition; the physics layer stays
agnostic.

### 4.4 The rotation-invisibility caveat (exterior view)

On the current render path, `sync_body_transforms` preserves
rotation (its doc comment says "orientation animation is a
game concern") and every round body shares a flat-tinted
unit icosphere. A `StandardMaterial` sphere shaded by world
space `DirectionalLight`s looks *identical* for any `q`:
the terminator is a function of world-space normals and star
directions only. **Attitude is therefore unobservable in the
exterior view until the surface is asymmetric.** The v0.3
render change is one line of intent — set
`Transform.rotation` from `orientation` (f64 → f32 cast,
uniform scale makes TRS composition unambiguous) — but the
*verification* requires a visible asymmetry (a texture,
a landmark, or a deliberately off-centre decal). Do not
accept "rotation works" from a screenshot of a featureless
sphere; accept it from a longitude test (§8).

## 5. Seasons: obliquity, eccentricity, inclination

### 5.1 Obliquity is the season engine

Seasons are caused primarily by axial tilt, not by distance
from the star [1][2]. Formally, the star's declination
relative to the planet's equatorial plane is

```text
sin δ_i = s_i · polê        (s_i = star direction from planet)
```

As the planet orbits, `s_i` sweeps a cone around the orbit
normal; with the pole tilted by ε from that normal, δ_i
oscillates between ±ε (for a circular orbit, and for each
star separately). At solstices δ_i is extremal and one
hemisphere is maximally tilted toward that star; at
equinoxes δ_i = 0 and both hemispheres share the sun equally.
Northern summer is *not* "closer to the star": with
eccentricity, perihelion can fall in northern winter (Earth:
perihelion in January) [1] — the demo must reproduce this
property for free, because it falls out of the geometry.

### 5.2 Eccentricity: brightness and duration, not phase

For a Keplerian orbit, `r(ν) = a(1−e²)/(1+e cos ν)`, so flux
`∝ 1/r²` varies by `((1+e)/(1−e))²` between periapsis and
apoapsis. For the demo planets (e ≤ 0.05) that is at most
1.22× — a modest brightening at perihelion, not a season.
What eccentricity *does* change decisively is season
*duration*: Kepler's second law keeps the areal rate
constant, so the planet spends more time near apoapsis.
Mars (e ≈ 0.09) has northern spring lasting 194 sols vs.
142 for northern autumn, and its southern summer is warmer
because it occurs near perihelion [1]. In the demo the
strong eccentricity is the *binary's* (e = 0.15), so the
flux modulation a planet sees is the sum of two
1/r² terms from two stars on an eccentric mutual orbit —
a brightness ripple at the 2 h binary period, superposed
on the annual obliquity cycle. All of this is emergent:
`illuminance_at` is already evaluated from live positions,
so perihelion brightening needs no code beyond evaluating
it at the planet rather than the focus (§4.1).

### 5.3 Inclination: it tilts the effective obliquity

"Season amplitude" is set by the angle between the pole and
the *orbit normal*, not by the demo's `incl_deg` alone.
`incl_deg` rotates the orbital plane about the node line
(+x) relative to the XZ reference plane; if the pole is
authored relative to the reference normal (+Y), inclining
the orbit *reduces or increases* the effective ε depending
on the pole's azimuth. Two planets with the same pole
direction but inclinations differing by 3° have measurably
different declination ranges. In the n-body sim the orbit
normal also precesses slowly, so ε — and hence season
amplitude — drifts secularly. This is a feature to expose
in diagnostics (report ε(t) from state, §1), not a
parameter to freeze. Inclination between *different*
orbits (planet vs. moon) has no seasonal meaning at all;
only the pole-vs-own-orbit-normal angle does.

### 5.4 Circumbinary complication: two declinations

A circumbinary planet sees two stars moving around the sky
on the binary period *as well as* orbiting the barycentre.
Each star has its own declination δ_A(t), δ_V(t) from
§5.1 (the binary orbit is inclined to the planet's orbit,
so the two δ curves are not in phase), and the quantity
that drives temperature is the flux-weighted sum
`Σ_i E_i(t) · max(n · s_i, 0)`. There is no single
"solstice of the system": define diagnostics per star, and
define "season" for a surface only via the total insolation
curve. The binary period (2 h) is much shorter than planet
periods (~2.9 h for Veyra at a = 3·10⁸ m, M = 1.5·10²⁹ kg
— pocket-system time compression is already accepted for
the binary), so the two-star ripple is a fast modulation
on a slow seasonal envelope. Tidal-locking authoring
(§3.3) needs care here: a moon's synchronous condition is
relative to its parent, not to either star.

## 6. Surface / terrain lighting (future, when frames land)

Everything in this section is deferred with nested frames
(ADR-0011, `atmosphere.md` §8). It is specified here so the
attitude state chosen in §7 is *sufficient* for it.

- **Frame.** A `Surface(body, anchor)` pose composes body
  pose + anchor (ADR-0011 §1.1): origin
  `body.position + R(q) · normal · R_surface`, axes rotated
  by `q`. Surface velocity includes `ω × r` (already the
  form ADR-0006 ports use). The surface shader's normal is
  `n_world = q · n_local`, computed in f64, cast once —
  the same ADR-0002 §7 rule as light directions.
- **Diffuse.** Per surface point, per star, in f64:
  `μ_i = n_world · s_i` with `s_i` from the *surface point*
  (not the planet centre; the difference is negligible
  against star distances but the surface point is the
  honest sample and costs nothing). Diffuse is the §4.2 sum,
  evaluated with the atmosphere's ground-irradiance LUT
  (`atmosphere.md` §2.1) replacing bare Lambert when the
  shell lands. The `GlobalAmbientLight` 250 cd/m² fill
  must be *removed* in surface frames: it is an exterior
  presentation stand-in, and leaving it on would make
  night sides glow blue regardless of geometry.
- **Shadows.** Two shadow sets (one per star) or a single
  depth pass per star; the Medium "dominant only" economy
  does not transfer to a surface frame, where the secondary
  star's shadows are as visible as its light. High-preset
  both-cast is the model to generalise.
- **Twilight.** The atmosphere shell's two-star LUT
  summation (`atmosphere.md` §5) gives the surface sky its
  double twilight for free; the ground irradiance LUT
  handles the rest. The shell stays spherical in v0.3 —
  a rotating density field (winds, clouds) would break the
  `(r, μ)` LUT parametrisation and is deferred there too.
- **Night side.** Starlight only, plus sky/atmosphere
  scattering from the lit limb. No ambient cheat. A
  night-side surface that is uniformly dark-but-visible is
  a bug, not a style choice.

## 7. What must be added to `stellar-physics`

### 7.1 The addition (small, additive, side-table)

1. `BodyAttitude { orientation: DQuat, angular_velocity: Vec3d }`
   in a new `attitude.rs` (or in `body.rs` alongside `Body`),
   with a `from_spin_axis`-style constructor enforcing
   §2.2 (ω parallel to local +Y, normalised q) and a
   `advance(&mut self, dt)` implementing §3.1.
2. `PhysicsWorld.attitudes: BTreeMap<BodyId, BodyAttitude>`,
   `#[serde(default)]`, plus `set_attitude` / `attitude_of`
   accessors (absent entry ⇒ identity/zero).
3. Advance once per `PhysicsWorld::step` after the
   translational step; once after `advance_with_contacts`
   in the `step_with_contacts` path (§3.2). No change to
   `AccelCache` (attitude is not a force input in v0.3).
4. Lifecycle: `remove(id)` prunes the entry (alongside the
   existing contact/attachment pruning); `merge` removes
   the absorbed body's entry and leaves the survivor's
   unchanged (no inheritance — merging two spinning bodies
   is already physically dubious; document it). `add`
   creates no entry.
5. Export `BodyAttitude` from `lib.rs` next to `Body`.

Engine side (not physics, listed for completeness): cast
`orientation` to `Quat` in `sync_body_transforms`; seed
planet attitudes from demo content (pole direction, period,
phase per body). No `lighting.rs` change is required (§4.1).

### 7.2 Why not fields on `Body`?

This was considered and rejected, twice, in the project
itself: ADR-0011 §1.1 chose the side table "preserving
ADR-0006's `Body` serde / struct-literal contract", and
ADR-0010 §6.4 rejected `Body.attitude`/`angular_velocity`
in favour of a ship-side `ShipState` because attitude is
not a universal body property. `docs/research/eva.md` §8
still lists "`Body` attitude + angular velocity" as the
first v0.3 need — that line predates / conflicts with
ADR-0011 and should be read as superseded by it; this doc
follows ADR-0011. The substantive reasons:

- **Ships and stations already have their own attitude
  paths** (`ShipIntent.attitude_rate`, `DockPort.frame` /
  `angular_velocity`, ADR-0006/0010). A universal `Body`
  field would duplicate, then fight, those.
- **Stars and asteroids don't spin visibly** (stars are
  emissive discs; asteroids are rock). A field forces every
  body to carry unused state and every snapshot to pay for
  it; the sparse table pays only for spinning bodies.
- **Serde / struct-literal churn.** `Body::new` and dozens
  of test literals would gain fields; the side table is
  purely additive, like `contact_state`/`attachments`.

### 7.3 Authoring starting points

Do not copy real-system periods: demo orbital periods are
hours (§5.4), so spin periods must be minutes-to-hours for
the terminator to visibly sweep a longitude during a
session. Author per planet: pole direction (azimuth +
obliquity vs. the reference normal, in barycentric space),
spin period, initial phase. Values are presentation choices
to be tuned against screenshots, exactly as star fluxes
are presentation-compressed in `lighting-spec.md` §2.1 —
document them as such in the demo table, next to the
existing `e`/`incl_deg` columns.

## 8. Acceptance criteria (future implementation)

Headless tests (no GPU), in `stellar-physics` and
`body_render`:

1. **Exactness:** quarter-period step rotates a marker by
   90° to machine precision; `n` steps of `dt` equal one
   step of `n·dt`; `|q| = 1` after 10⁵ steps.
2. **Pole invariance:** `q · (0,1,0)` is constant under
   v0.3 integration (no precession, by construction).
3. **Authoring invariant:** constructor rejects ω not
   parallel to local +Y; accepts prograde and retrograde.
4. **Lifecycle:** `remove` prunes; `merge` drops the
   absorbed entry, keeps the survivor's; absent entry reads
   as identity/zero; old snapshots (no `attitudes` field)
   deserialize.
5. **Terminator:** for a fixed star direction, `n · s`
   changes sign exactly on the great circle through the
   centre ⊥ `s`; with two stars, both-lit / one-lit /
   neither counts match analytic overlap areas.
6. **Seasons:** circular orbit + obliquity ε ⇒ declination
   range exactly ±ε, extrema at solstice phases; eccentric
   orbit ⇒ flux ratio `((1+e)/(1−e))²` at peri/apoapsis and
   season durations unequal in the Kepler-II direction.
7. **Render:** `sync_body_transforms` sets `Transform.rotation`
   from `orientation` (f32 cast of f64); a textured marker
   at a known longitude crosses the terminator at the
   predicted sim time. A featureless-sphere screenshot is
   **not** acceptance evidence (§4.4).
8. **Pause/warp:** attitude advances only with sim steps;
   pausing freezes longitude exactly; warp changes rate
   without phase error vs. a single-step reference.

Screenshot: Veyra's marked longitude sweeps from day to
night as it orbits; with both stars in frame, the warm
secondary terminator is distinct from the primary's
(`atmosphere.md` §9.2 analogue). Performance: attitude is
O(number of spinning bodies) f64 quaternion work per step —
negligible against the O(N²) force loop; no render cost
beyond one rotation write per visual.

## 9. Deferred

- Precession, nutation, Euler wobble, tidal despin/locking,
  thermal torques (§3.4) — need inertia + torque.
- Oblateness: non-spherical mesh + J2 self-gravity (physics)
  and latitude-dependent radius (surface frame).
- Finite-disc penumbra, moon/star occultation of the
  terminator (needs per-point occlusion, not just shadows).
- Clouds, weather, climate feedback on seasons.
- Per-planet light sampling (§4.1) and per-star surface
  shadow sets (§6) — gated on surface frames.
- Orbital-plane precession *display*: ε(t) is already a
  derived diagnostic (§5.3); no code needed until a UI
  wants it.

## Sources

1. NASA Science — *Helio and You: Seasons on Earth, Mars,
   and Beyond* (seasons from axial tilt ~23.4°, not distance;
   Mars eccentricity makes seasons unequal — northern spring
   194 sols vs. autumn 142, southern summer warmer near
   perihelion).
   https://science.nasa.gov/helio-and-you-seasons-on-earth-mars-and-beyond/
2. NASA Science — *Milankovitch (Orbital) Cycles* and
   *Milutin Milankovitch* (eccentricity, obliquity, and
   precession as the three orbital drivers of insolation).
   https://science.nasa.gov/science-research/earth-science/milankovitch-orbital-cycles-and-their-role-in-earths-climate/
   https://science.nasa.gov/earth/earth-observatory/milutin-milankovitch/
3. Jiménez-Lara & Llibre (2023). *The Free Euler Rigid Body
   Revisited* (torque-free rigid body: angular momentum
   constant inertially, ω precesses in the body frame —
   the wobble v0.3 excludes by principal-axis spin).
   https://www.mdpi.com/2673-8716/3/3/32
   Euler equations form: Boal, *Lecture 26 — Torque-free
   rotation* (principal-axis form, `I ω̇ + ω × (I ω) = τ`).
   https://www.sfu.ca/~boal/211lecs/211lec26.pdf
4. Murray, C. D. & Dermott, S. F. (1999). *Solar System
   Dynamics* (orbital elements, inclination/obliquity
   geometry, Kepler's second law and season duration).
5. `docs/lighting-spec.md` §1.1 (focus-sampled rig, f64
   direction, documented all-bodies-same-direction
   approximation), §2.2 (star profiles), §2.5 (ambient
   250 cd/m²), §2.9 (two-colour terminator cue), §4
   (presets).
6. `crates/stellar-engine/src/render/lighting.rs`
   (`sync_star_lights`, `star_light_direction`,
   `illuminance_at`); `crates/stellar-engine/src/render/body_render.rs`
   (`sync_body_transforms` preserves rotation; shared unit
   icosphere, flat materials).
7. `crates/stellar-physics/src/body.rs` (no attitude state),
   `integrator.rs` (Yoshida-4/Leapfrog-2, negative middle
   drift), `world.rs` (additive `#[serde(default)]` side
   tables: `contact_state`, `attachments`), `lib.rs`
   (`DQuat`/`Vec3d` aliases).
8. `docs/adr/0011-eva-nested-frames.md` §1.1 (attitude side
   table on `PhysicsWorld`, barycentric ω, Surface pose
   composition); `docs/adr/0002-units-and-frames.md` §6–7
   (f64 → f32 boundary, lighting in f64); `docs/adr/0006-contacts-and-attachments.md`
   §2.1 (port `R` + `ω × r` shape); `docs/adr/0010-ship-modules.md`
   §6.4 (rejection of `Body.attitude`).
9. `docs/research/atmosphere.md` §4–§5 (per-planet star
   directions in f64, two LUT lookups, never dominant-only),
   §8 (surface-frame deferrals, ground irradiance).
10. `crates/stellar-demo/src/system.rs` (Keplerian seeding,
    node line +x, plane rotated about x; planet `e ≤ 0.05`,
    binary `e = 0.15`, period 2 h) and `docs/demo-system.md`.
