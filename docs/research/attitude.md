# Rigid-Body Attitude (v0.3): Orientation, Spin, and the Torque Generalisation

**Status:** Research / design recommendation. No engine code yet.
**Scope:** Attitude state for planets, moons, stations, and ships in the
f64 `stellar-physics` kernel — orientation quaternion, angular velocity,
the exact exponential-map update for the precession-free v1 model, the
inertia tensor reserved for later torque/Euler dynamics, tidal locking,
and integration with the Yoshida step. This doc is the attitude half of
`docs/research/day-night.md` (§2–§3, §7 there); it does not re-argue
day/night or seasons, and it does not write engine code.
**Inputs:** `docs/research/day-night.md`, `crates/stellar-physics/src/body.rs`
(`Body` = mass, radius, position, velocity, `external_accel` only —
**no attitude**), `crates/stellar-physics/src/integrator.rs`
(Yoshida-4 / Leapfrog-2, kick–drift, `AccelCache` keyed on positions
only), `crates/stellar-physics/src/{lib.rs,world.rs,attachment.rs,contact.rs}`,
`docs/adr/0011-eva-nested-frames.md` §1.1 (attitude as a
`PhysicsWorld` side table), `docs/adr/0010-ship-modules.md` §6.4 and
`docs/research/ship-modules.md` §6.4 (ship attitude in `ShipState`,
not on `Body`), `docs/adr/0006-contacts-and-attachments.md` §2.1
(port velocity `v_cm + ω × r`), `docs/adr/0007-snapshot-schema.md`
(additive `#[serde(default)]` fields; snapshots only at step
boundaries), `docs/adr/0002-units-and-frames.md` §6–7 (f64 kernel →
f32 presentation).

## 0. Recommendation (TL;DR)

1. **State lives in a side table, not on `Body`.** The fields are
   `orientation: Quatd` and `angular_velocity: Vec3d`, but they belong
   to a new `BodyAttitude` in `PhysicsWorld.attitudes:
   BTreeMap<BodyId, BodyAttitude>` (`#[serde(default)]`), exactly as
   ADR-0011 §1.1 / day-night §7 decided. `Body` stays frozen
   (ADR-0006/0010). Absent entry ⇒ identity orientation, ω = 0.
   Planets, moons, and stations use `BodyAttitude`; ships use the
   single f64 authority of ship-modules §6.4 (`ShipState` /
   `ShipRecord.frame`) — never both for the same hull.
2. **v1 (this doc's model) is kinematic and precession-free.** ω is
   inertial (barycentric), constant, and parallel to the body-fixed
   local +Y (north) principal axis. One exponential-map update per
   logical step, `q ← Δq(ω·dt) ⊗ q`, after the translational step.
   Exact for any `dt`, warp- and step-count-invariant.
3. **Attitude advances independently of the Yoshida step — safely,
   and provably so in v1.** Translational forces read positions
   only; attitude reads nothing else. The coupled system is
   block-triangular (§6). The moment torque, non-spherical gravity,
   or shape-dependent contact couples the blocks, this stops being
   true — that is the v0.4 torque trap (§9).
4. **Inertia is not in v1.** No `I`, no torque, no Euler wobble.
   The inertia tensor (§4) is specified now only so v0.4 adds a
   *side table*, not a redesign: body-fixed principal moments
   `diag(I₁, I₂, I₃)` cannot be derived from `mass` + `radius`.
5. **Tidal locking is authored, not emergent, in v1.** Set
   `|ω| = Ω_orb` (parent-relative) and align the prime meridian at
   `t = 0` on a *circular* orbit (§5). No despin, no libration,
   no pseudosynchronous correction until torque lands.

## 1. State and conventions

### 1.1 The addition

```rust
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BodyAttitude {
    /// Body-fixed -> barycentric rotation. Default identity.
    pub orientation: Quatd,        // glam::DQuat, lib.rs alias
    /// Spin vector, rad/s, in the barycentric (inertial) frame.
    /// Default zero. v1: constant, parallel to local +Y (§1.2).
    pub angular_velocity: Vec3d,   // glam::DVec3, lib.rs alias
}

// On PhysicsWorld, #[serde(default)] — same pattern as
// contact_state / attachments (world.rs):
pub attitudes: BTreeMap<BodyId, BodyAttitude>,
```

Accessors: `set_attitude(id, BodyAttitude)` (insert/replace),
`attitude_of(id) -> BodyAttitude` (absent ⇒ `Default`, identity/zero).
`BTreeMap` (not `HashMap`) so iteration order is `BodyId`-sorted and
deterministic — required for bitwise replay, as in the other
`PhysicsWorld` side tables. Export `BodyAttitude` from `lib.rs`
next to `Body`. A constructor such as
`BodyAttitude::from_spin(pole_phase_q, period_s, prograde: bool)`
should derive `angular_velocity = orientation * (0, ±2π/T, 0)` and
normalise `q`; hand-authoring raw ω is a bug source (§1.2).

> **Why not `Body { orientation, angular_velocity }`?** Considered
> and rejected three times: ADR-0006 §2.1 (ports), ADR-0010 §6.4 /
> ship-modules §6.4 (`Body` struct-literal and serde contract;
> attitude drags unused state onto stars/asteroids), ADR-0011 §1.1
> (explicitly: side table "preserving ADR-0006's `Body` serde /
> struct-literal contract"). A field form would also break every
> `Body::new` test literal for no dynamic gain. The side table is
> purely additive and old snapshots load unchanged (§8).

### 1.2 Conventions that must be pinned before code

- **`q` is active, body-fixed → barycentric.** `q * v_body * q*`
  (equivalently `q.rotate_vector(v_body)`) gives the barycentric
  vector. Premultiplying composes an *inertial* increment on the
  left; postmultiplying composes a *body-fixed* increment on the
  right (§2.3). Getting the side wrong is a silent sign error that
  passes symmetric-sphere screenshots — pin it with a marker test
  (§10).
- **Local +Y is north; local +Z is the prime meridian.** Inherited
  from day-night §2.2 / `system.rs` (XZ reference plane, +Y north).
  The spin pole is `pole = q * (0, 1, 0)`.
- **ω is inertial in v1.** The body-fixed view is
  `ω_body = q⁻¹ * ω` (i.e. `q.inverse().rotate_vector(ω)`), and
  `ω = q * ω_body`. In v1 authoring enforces
  `ω_body = (0, ±2π/T, 0)` — prograde or retrograde about the
  principal axis only. A constructor must reject any ω not
  parallel to local +Y in the body frame: that is spin about a
  non-principal axis, i.e. Euler wobble, which v1 excludes (§3).
  With ω inertial-constant and spin about +Y, `ω_body` is also
  constant — this is what makes the v1 update exact.
- **Sign / double cover.** Positive ω about +Y is right-hand rule
  (counterclockwise seen from +Y). `q` and `−q` are the same
  rotation: never lerp/slerp between independently stored quaternions
  without a hemisphere fix, and never canonicalise sign mid-run
  (breaks continuity of the stored path). Renormalisation must
  preserve the sign of the scalar part path.
- **Units.** SI throughout: rad/s, f64, CPU-side, no wall clock, no
  render `dt`. f32 cast happens only at the render boundary
  (`Transform.rotation`), per ADR-0002.

## 2. The update rule: exponential map

### 2.1 Formula

For constant ω over a step `dt`, the exact update is

```text
θ  = |ω| · dt
Δq = (cos(θ/2),  sin(θ/2) · ω̂)     // scalar-first (w, x, y, z)
q_new = normalize(Δq ⊗ q)           // premultiply: inertial increment
```

In Rust, prefer `Quatd::from_axis_angle(ω̂, θ)` for Δq (as
`attachment.rs` already does) — it handles normalisation and the
small-θ case without a manual `sin(θ/2)/θ` division. If Δq is built
by hand, the vector part must use `ω · dt · sinc(θ/2)/2`-style
series (`sin(θ/2)/θ = 1/2 − θ²/48 + …`) for `θ < 1e-4` to avoid
catastrophic cancellation; `ω = 0` / `dt = 0` must return `q`
unchanged, never NaN. Renormalise every step: one f64 divide keeps
`|q| = 1` to machine precision over millions of steps.

### 2.2 Why this, and why it is exact

The exponential map `Exp: ω·dt ↦ rotation` is a homomorphism on
the one-parameter subgroup generated by a *fixed* ω:
`Exp(ω·dt₁) · Exp(ω·dt₂) = Exp(ω·(dt₁+dt₂))`. Hence:

- **Step-count invariance:** `n` steps of `dt` equal one step of
  `n·dt` exactly (up to rounding). Warp, substep counts, and
  pause/resume cannot inject phase error.
- **No CFL / accuracy-vs-`dt` constraint:** unlike
  `q ← q + ½ ω_q q dt` Euler stepping (norm drift, phase error,
  needs renormalisation to stay usable), the exponential update is
  the analytic flow of `q̇ = ½ Ω(ω) q` for constant ω. Large `dt`
  is fine — a quarter-period step is exact, not approximate.
- **Negative `dt` is free:** `Exp(−θ) = Exp(θ)⁻¹`, which matters
  only for the Yoshida discussion in §6.2.

### 2.3 Premultiply vs postmultiply (the trap in one line)

| Increment frame | Update | When |
|---|---|---|
| Inertial (ω stored in barycentric frame) | `q ← Δq ⊗ q` | **v1** |
| Body-fixed (ω_body stored) | `q ← q ⊗ Δq_body` | v0.4 Euler dynamics, §9 |

Swapping the side while keeping the same ω silently rotates about
the wrong axis once `q` ≠ identity. Every future change of ω's
frame must flip the side in the same commit, with the marker test.

## 3. Why precession-free, principal-axis-only is sound in v1

Torque-free rigid-body motion satisfies `L̇ = 0` inertially, with
`L = I·ω` in the body frame; in general ω precesses about the
fixed **L** in the body frame (Euler free precession / wobble)
[3][4]. The exceptions are exactly the v1 authoring set:

- **Spin about any principal axis is a torque-free equilibrium**:
  `ω × (I·ω) = 0` when ω is along an eigenvector of `I`. For an
  *axisymmetric* body (`I₁ = I₂`) the symmetry axis is the stable,
  physically meaningful choice — a sphere, oblate planet, or
  symmetric station. v1 restricts to local +Y, taken to be that
  principal (symmetry) axis.
- **The intermediate axis is unstable** (tennis-racket /
  Dzhanibekov effect): a torque-free triaxial body spun about its
  intermediate-inertia axis flips periodically. Authoring a
  station/ship about its middle axis and calling it "stable spin"
  would be fiction even with perfect torque-free dynamics.
- **No precession by construction:** with ω inertial-constant, the
  pole `q·ŷ` is a fixed point in barycentric space. Real planets
  precess under lunisolar/J2 torques on 10⁴–10⁵ yr scales — invisible
  at demo timescales, and its absence must be documented, not
  patched with an ad-hoc pole drift (day-night §3.3).

Excluded in v1, deliberately: Euler wobble, nutation, precession,
tidal despin, atmospheric/magnetic braking. All need torque (§9).

## 4. Inertia tensor (reserved for v0.4)

### 4.1 Definition and storage shape

The inertia tensor in body-fixed coordinates is

```text
I_ij = ∫ (r² δ_ij − x_i x_j) dm        (about the centre of mass)
```

It is symmetric positive-definite, diagonal in the principal-axis
frame: `I = diag(I₁, I₂, I₃)`. v0.4 storage (side table, not
`Body`): `PhysicsWorld.inertias: BTreeMap<BodyId, BodyInertia>`
with `principal_moments: [f64; 3]` in the body-fixed principal
frame, `#[serde(default)]`. Inertial-frame conversions:

```text
L_body = I · ω_body                 L_inertial = q * L_body
I_inertial = q · I_body · qᵀ        E_spin = ½ ω_bodyᵀ I ω_body
```

Validate on authoring: all `Iᵢ > 0` and the triangle inequalities
`I₁ + I₂ > I₃` etc. (each principal moment is ≤ the sum of the
other two, from the integral definition). Absent entry in v0.4
means **kinematic-only** (no torque dynamics), *not* "guess a
sphere" — `Body.mass` + `Body.radius` are point-mass/sphere
proxies, especially for ships, and inventing `I` from them would
make torque results silently shape-dependent.

### 4.2 Reference values (for content, not code)

- Homogeneous sphere: `I = (2/5) M R² · 1₃`.
- Homogeneous ellipsoid, semiaxes `(a, b, c)`:
  `diag( M/5·(b²+c²), M/5·(a²+c²), M/5·(a²+b²) )`.
- Axisymmetric (oblate planet / symmetric station): two transverse
  moments equal; spin about the symmetry axis is the v1 case.
- Ships/stations: authored principal moments from the mass
  distribution (core + modules, cf. ADR-0010 `com_local`); no
  closed form exists from hull radius.

## 5. Tidal locking

### 5.1 What "locked" means

Synchronous rotation: the spin angular velocity relative to the
line of centres vanishes, `ω − Ω_line = 0`, where
`Ω_line = (r × ṙ)/|r|²` is the inertial angular velocity of the
direction from the body to its parent [6][7]. For a *circular
prograde* orbit `Ω_line = Ω_orb` is constant, so locking reduces
to: `ω = Ω_orb` (vector, parent-relative — for a moon, the
parent's orbital angular velocity about the moon's orbit, not the
barycentric star rate) **and** initial phase aligned: the prime
meridian (+Z) pointing toward the parent at `t = 0`. Constant-ω
integration then preserves the alignment for all `t`, because
both the body and the line of centres rotate at the same inertial
rate. The Moon–Earth case is the canonical example [7].

### 5.2 v1: authored, circular-only, no attractor

- v1 has no tidal torque, so locking is an **initial condition**,
  not an attractor: author it wrong and nothing pulls it back;
  author it right and it stays (circular orbit). Content must not
  claim "tidally locked" as emergent physics — it is a seed.
- **Eccentric orbits break the constant-ω trick.** `Ω_line`
  varies with true anomaly; a constant-ω body librates about the
  parent (forced libration, amplitude ~ `e`) instead of staying
  exactly face-on [5]. True eccentric lock (pseudosynchronous
  spin, slightly faster than mean motion, with ω oscillating)
  needs tidal torque dynamics — v0.4, §9. v1 moons on eccentric
  orbits should be documented as "synchronous, circular
  approximation".
- **Planet–star locking** (e.g. a close-in planet) uses the same
  rule with the star as parent and the planet's barycentric
  orbital rate. In a circumbinary system there are two stars and
  no single lock axis — lock, if authored, is to the dominant
  parent only, and the second star still rises/sets (day-night §5.4).
- Stations and ships are not tidally locked; their spin is
  control/stability-driven (§7). Do not apply the `|ω| = Ω_orb`
  rule to them.

## 6. Integration with the Yoshida step: independence, proved

### 6.1 The decoupling argument

The translational subsystem integrated by `integrator.rs` is

```text
ẋ_i = v_i,     v̇_i = a_i(x₁…x_N; eps) + a_ext,i
```

where `a_i` is pairwise Newtonian gravity (`force.rs`). **Neither
right-hand side mentions `q` or `ω`.** The attitude subsystem is

```text
q̇_i = ½ Ω(ω_i) q_i,     ω̇_i = 0
```

**Neither right-hand side mentions `x` or `v`.** The Jacobian of
the coupled system is block-triangular (in fact block-diagonal):
the translational solution is independent of initial attitude,
and the attitude solution `q(t) = Exp(ω·t)·q₀` is independent of
the translational trajectory. Therefore:

1. Translational Yoshida-4 / Leapfrog-2 accuracy, symplecticity,
   energy/angular-momentum boundedness, and the `AccelCache`
   reuse argument (cache validity = positions + softening only)
   are **unchanged** by adding attitude — attitude is not a force
   input, so it cannot invalidate the cache or perturb a kick.
2. Attitude can be advanced **once per logical step, after** the
   translational step, over the full `dt`, with no substepping:
   the exact flow of the second block does not need the first
   block's internal stages. Order (before/after) is immaterial
   in v1; after is chosen so a step that returns early / is
   rejected never advances attitude speculatively.
3. Warp and pause are free: attitude advances only inside
   `PhysicsWorld::step`, scaled by the same `dt`; the exponential
   map makes rate changes phase-exact (§2.2).

### 6.2 Why not inside the Yoshida substeps

Yoshida's middle drift has weight `w0 = −1.702… < 0`
(`integrator.rs`): substepping attitude would rotate the body
backwards then forwards. For constant ω this still nets to the
exact `Exp(ω·dt)` (group property, §2.2) — so it is *correct*,
just pointless work that hides the trap for the day torque
depends on position/orientation, when substep placement becomes
load-bearing (§9). One update per step is the honest expression
of "attitude is kinematic in v1".

### 6.3 Contacts

`step_with_contacts` → `advance_with_contacts` runs trial
integrations and rolls translational state back on contact
resolution. Advance attitude **once, after `advance_with_contacts`
returns, over the full `dt`** — never per trial. v1 attitude has
no contact coupling (collision is spherical, radius-only), so
this is exact. If contact torque lands in v0.4, attitude must
join the trial-state save/restore set or contact impulses will
corrupt `q`/`ω` on rollback.

### 6.4 What breaks the independence (the conditions, stated)

Independence holds **iff** all of: forces are position-only
(spherical bodies, no J2/oblateness); collisions are
shape-independent spheres; nothing reads `ω × r` as a force
input (suit surface velocity in ADR-0011 is a *consumer* of
attitude for a test-particle micro-stepper, not feedback into
the celestial step); and no external agent writes ω from
translational state (ship control writes ω from *intent*, which
is input, not dynamics — §7). Any torque source violates the
first condition and re-couples the blocks. §9 is the price list.

## 7. Ships and stations

- **Planets / moons:** passive `BodyAttitude`, constant principal-axis
  spin (§1–§3). This is the day/night driver.
- **Stations / habitats:** passive `BodyAttitude` as well —
  a rotating habitat is exactly the v1 model (constant ω about
  the symmetry axis; `ω × r` feeds surface velocity / artificial
  gravity, ADR-0011 §2.6, `artificial-gravity.md`). Spin-up /
  spin-down (ω changes) is v0.4 torque/control work.
- **Ships:** kinematic, intent-driven. Per ship-modules §6.4
  (preferred) attitude lives in `ShipState`/`ShipRecord.frame`
  (`Quatd`) with `angular_velocity` derived from
  `ShipIntent.attitude_rate`, integrated by the *same*
  exponential map, holding the rate constant over the step.
  Do not also put the hull in `PhysicsWorld.attitudes`: two
  authorities for one `q` will drift, and phaser arcs / module
  offsets will read whichever was written last. Migration of
  ships into `attitudes` (with torque) is a v0.4 decision, not a
  v0.3 side effect. The demo's current f32 `ShipControl::orientation`
  becomes a presentation adapter over the f64 authority.

## 8. Snapshot implications

- `attitudes` is `#[serde(default)]` on `PhysicsWorld`, inside the
  engine payload (ADR-0007 §2 pattern, like `contact_state` /
  `attachments`). Old snapshots deserialize with an empty table
  ⇒ all bodies identity/zero. **No envelope version bump** for a
  purely additive defaulted field (ADR-0011 §7 rule: bump only
  for non-optional fields). `v0.4`'s `inertias` follows the same
  rule.
- Stored state is exactly the dynamical state: `orientation`
  (normalised) + `angular_velocity`. Nothing derived is stored —
  pole, obliquity, day length, lock phase are recomputed from
  state (day-night §1). `serde_json` with `float_roundtrip`
  (ADR-0007) makes f64 quaternions round-trip bitwise.
- Save boundary invariant is unchanged and load-bearing:
  snapshots only between substeps, after the translational step
  and after the attitude update, so `(x, v, q, ω)` is a coherent
  step-boundary state. Never snapshot mid-Yoshida-substep — `q`
  there is not yet advanced and `external_accel` is half-applied.
- On load: renormalise each `q` defensively (one divide; guards
  hand-edited files) and reject non-finite ω / non-unit-after-
  normalise entries rather than silently stepping NaNs. The
  `AccelCache` stays `#[serde(skip)]` and cold; attitude does
  not participate (§6.1).
- Lifecycle: `add()` creates no entry; `remove(id)` prunes the
  entry (alongside contact/attachment pruning); `merge` drops
  the absorbed body's entry and leaves the survivor's untouched
  — no mass-weighted ω averaging and no angular-momentum
  conservation across a merge (documented as physically dubious
  already for translational state; attitude inherits the policy).
- Determinism: f64, CPU, `BTreeMap` order, pure function of
  `(ω, dt)` — replay of a snapshot + step sequence reproduces
  `q` bitwise, same guarantee as the cached/uncached integrator
  test.

## 9. The v0.4 torque generalisation (and the torque trap)

### 9.1 State shape change

v0.4 replaces the v1 state with body-fixed dynamics:

```text
BodyAttitude:  orientation: Quatd,  angular_velocity_body: Vec3d   // ω_body now
BodyInertia:   principal_moments: [f64; 3]                          // side table
τ_body:        external torque in body frame, per substep (input / computed)
```

Euler's equations in the principal-axis body frame:

```text
I·ω̇_body + ω_body × (I·ω_body) = τ_body
```

[1][2][4] — **body frame only.** Feeding inertial ω into this
equation is the classic error; it is correct only when
`ω_body = ω` (identity orientation), which is exactly when
nobody notices the bug. `q` advances by the exponential map from
`ω_body` — **postmultiplied** (§2.3), with `ω_body` integrated
alongside: this is a Lie-group (SE(3)) integration problem, not
a scalar ODE, and a single post-step exponential with the
*initial* ω_body is wrong at O(dt²)–O(dt³) once τ ≠ 0 because
ω changes within the step.

### 9.2 Integration requirements for v0.4

- **Substep-coupled:** torque evaluation needs the same
  kick/drift stage structure as the forces it couples to
  (torque depends on position *and* orientation). The v1
  "once after the step" placement (§6.2) must be revisited;
  expect a composed rotation integrator (e.g. Yoshida-style
  composition of torque-free/Euler substeps, or RK4 on the
  quaternion + ω_body system with renormalisation, or a
  Munthe-Kaas / RKMK Lie-group method) validated on energy and
  |L| conservation for τ = 0.
- **Torque sources, in order:** (1) gravitational quadrupole /
  J2 torque from stars (drives precession; also needs
  non-spherical self-gravity in `force.rs` to be consistent);
  (2) tidal torque from a parent (drives despin → locking, §5);
  (3) thermal atmospheric torque; (4) ship/station control
  torques and contact/docking impulses. Each source re-couples
  attitude to translation (§6.4) — re-prove cache/rollback
  invariants per source.
- **v1 is the τ = 0, axisymmetric limit** of this system:
  principal-axis spin has `ω × Iω = 0` and constant ω_body, so
  the v1 update, constructor invariants, snapshot shape, and
  side-table home all survive. Only the "ω constant, inertial,
  once-per-step" specialisation is retired. If v0.4 code needs
  to throw v1 away wholesale, it has been specified wrong.

### 9.3 The torque trap, stated plainly

> Once any torque exists, do not keep the v1 update and just
> "update ω between steps". The traps, in the order they will
> bite: (a) premultiplying a body-frame increment; (b) using
> inertial ω in Euler's equations; (c) one exponential per
> logical step with a stale ω (misses intra-step ω change,
> breaks |L|/energy conservation); (d) caching torque in
> `AccelCache` (it depends on orientation, which the cache
> validity check does not cover); (e) contact rollbacks that
> restore `x, v` but not `q, ω_body`; (f) deriving `I` from
> `mass` + `radius` for ships. Any one of these produces a
> sim that looks plausible and conserves nothing.

## 10. Acceptance criteria (future implementation)

Headless, no GPU, in `stellar-physics`:

1. **Exactness:** quarter-period step rotates a body-fixed
   marker by exactly 90°; `n` steps of `dt` equal one step of
   `n·dt` (bitwise to rounding); `|q| = 1` after 10⁵ steps.
2. **Pole invariance:** `q·(0,1,0)` constant under v1
   integration (no precession, by construction); `ω_body`
   constant.
3. **Authoring invariant:** constructor rejects ω not parallel
   to local +Y; accepts prograde and retrograde; `ω = 0`
   leaves `q` untouched.
4. **Yoshida independence:** attitude after `step` equals
   attitude after `step_with_contacts` (no contacts) for the
   same `(ω, dt)`; translational trajectories are bitwise
   identical with and without attitudes present; `AccelCache`
   warm/cold match unchanged.
5. **Lifecycle / snapshot:** `remove` prunes, `merge` drops
   the absorbed entry only, absent entry reads identity/zero,
   a pre-attitude snapshot fixture deserialises and steps.
6. **Lock authoring:** circular orbit, `ω = Ω_orb`, prime
   meridian toward parent at `t = 0` ⇒ alignment error stays
   at rounding level over many orbits.
7. **Ship single authority:** hull attitude advances only via
   the ship path; no `attitudes` entry is created for it.

## 11. Deferred

Precession, nutation, Euler wobble, tidal despin/locking
dynamics, J2 self-gravity, control/contact torque, spin-up /
spin-down of stations, oblateness mesh. All need §9's inertia +
torque machinery. Oblateness and finite-disc penumbra are
deferred with day-night §9; rotating-surface interior colliders
are deferred with ADR-0011 Wave D.

## Sources

1. Tatum, J. (2017). *Classical Mechanics: Rigid Body Rotation,
   4.5 Euler's Equations of Motion* (LibreTexts) —
   `I ω̇ + ω × (I ω) = τ` in the principal-axis body frame.
   https://phys.libretexts.org/Bookshelves/Classical_Mechanics/Classical_Mechanics_(Tatum)/04%3A_Rigid_Body_Rotation/4.05%3A_Euler's_Equations_of_Motion
2. Josephsson, J. *Euler's Equations for Rotations in the
   Body-Fixed Frame* (Stanford CCRMA) — `τ_b = J̇_b + ω_b × J_b`,
   diagonal inertia in principal axes.
   https://ccrma.stanford.edu/~jos/pasp/Euler_s_Equations_Rotations_Body_Fixed.html
3. Jiménez-Lara & Llibre (2023). *The Free Euler Rigid Body
   Revisited* (torque-free: **L** fixed inertially, ω precesses
   in the body frame; principal-axis equilibria).
   https://www.mdpi.com/2673-8716/3/3/32
   See also Gupta, S. *Dynamics of rigid body motion* (TIFR):
   `I_ij = ∫(r²δ_ij − x_i x_j) dm`, principal moments as
   eigenvalues. https://theory.tifr.res.in/~sgupta/courses/cm2012/lec13.pdf
4. Boal, D. *Lecture 26 — Torque-free rotation* (principal-axis
   Euler form). https://www.sfu.ca/~boal/211lecs/211lec26.pdf
5. Makarov, V. V., Frouard, J., et al. (2015). *Forced libration
   of tidally synchronized planets and moons*, MNRAS 456, 665
   (eccentricity drives libration of synchronous bodies).
   https://academic.oup.com/mnras/article/456/1/665/1073667
6. Barnes, R. (2017). *Tidal locking of habitable exoplanets*,
   Celestial Mechanics and Dynamical Astronomy (tidal torque
   synchronises spin to orbital frequency; circular-orbit lock).
   https://link.springer.com/article/10.1007/s10569-017-9783-7
7. NASA Science. *Tidal Locking* (Moon: spin period = orbital
   period, same face to Earth).
   https://science.nasa.gov/moon/tidal-locking/
8. Ned, S. *Scalar-first quaternions and attitude integration*
   (Robotic Systems) — `Exp_Q(φ) = (cos‖φ‖/2, φ sin‖φ‖/2/‖φ‖)`;
   world-vs-body angular velocity multiply on opposite sides.
   https://simeon-ned.github.io/robotic_systems/notes/04-quaternions/
   See also *Practical Parameterization of Rotations Using the
   Exponential Map* (CMU). http://www.cs.cmu.edu/~spiff/moedit99/expmap.pdf
9. `docs/research/day-night.md` §2–§3, §7 (attitude state,
   precession-free v1, side-table decision); `docs/research/ship-modules.md`
   §6.4 (ship f64 attitude prerequisite); `docs/research/artificial-gravity.md`
   §2–§4 (`ω × r` surface velocity, no pseudo-forces in the stepper).
10. `crates/stellar-physics/src/{body.rs, integrator.rs, lib.rs,
    world.rs, attachment.rs, contact.rs}` (no attitude on `Body`;
    Yoshida-4/Leapfrog-2, `AccelCache` positions-only validity;
    `Quatd`/`Vec3d` aliases; `#[serde(default)]` side tables;
    `advance_with_contacts` trial/rollback).
11. `docs/adr/0011-eva-nested-frames.md` §1.1, §7 (attitudes side
    table, `Body` frozen); `docs/adr/0010-ship-modules.md` §6.4
    (no `Body.attitude`); `docs/adr/0006-contacts-and-attachments.md`
    §2.1; `docs/adr/0007-snapshot-schema.md` §1–§2 (additive
    defaulted fields, step-boundary snapshots, `float_roundtrip`);
    `docs/adr/0002-units-and-frames.md` §6–7.
