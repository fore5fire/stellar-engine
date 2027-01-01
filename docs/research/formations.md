# Ship Formations: Escorts and Fleets in a Newtonian System

**Status:** Research brief / specification. No engine or demo code.
**Scope:** Formations for escorts and fleets — slot-relative offsets
in the leader's frame, separation/avoidance, formation transitions,
and interaction with the `ShipIntent` seam and gravity. Formations
are a *configuration of the escort behaviour already specified in
`docs/research/npc-behaviours.md` §3.3*, not a new physics or
guidance mechanism. Manual flight, the ADR-0006 capture gates, PD
+ gravity compensation, and the CW/Kepler predictors are taken as
specified in `docs/research/autopilot.md` and
`docs/research/docking-nav.md`; this document does not re-litigate
them.
**Inputs read:** `docs/research/npc-behaviours.md` (escort FSM §3.3,
interest tiers §5, determinism §6, perf §7), `docs/research/autopilot.md`
(`ShipIntent` seam §1, PD + gravity compensation §2.2, intercept
planning §5), `docs/research/docking-nav.md` (relative state §2,
Hill/Clohessy–Wiltshire §3), `docs/research/determinism.md`,
`docs/adr/0008-perf-budget-and-lod.md` (2.0 ms physics budget at
warp 1, N = 254), `docs/adr/0007-snapshot-schema.md`.

> **Plan status, stated once.** Formations are deferred with
> autopilot travel and NPC AI (PLAN-v0.2 §2.4/§5). Nothing here
> authorises building them before manual docking is verified.
> This brief specifies the shape so a formation lands as *slots
> over the existing PD leaf*, not as a kinematic overlay.

---

## 0. TL;DR

1. **A formation is a slot, not a position.** Each follower stores
   an offset `s = (x, y, z)` in the leader's orbital LVLH frame
   (R-bar / V-bar / N-bar) — never a barycentric target, never a
   leader-body-frame offset as the default. The desired state is
   re-derived from the leader's *live* state every substep.
2. **The trap is that a fixed LVLH offset is not an orbit.** Only
   along-track (`y`-only) offsets are free; a constant radial or
   cross-track offset drifts and/or needs continuous thrust
   (CW §3, §2.2 below). A "V-formation" drawn in LVLH and held
   naively will smear along-track within one orbit. The advanced
   model therefore uses no-drift CW relative orbits /
   relative orbital elements (`Δa = 0`); the simple model accepts
   the thrust cost and says so.
3. **Formations emit exactly one `ShipIntent` per follower per
   substep**, through the same PD + gravity-compensation leaf and
   arbiter as every other behaviour. No teleporting, no velocity
   overwrite, no gravity exemption, no slot tracking in the
   integrator. Separation is a bounded term *inside* that one
   intent, not a second producer.
4. **Simple first, advanced second.** Simple: fixed LVLH slots,
   inertial PD, Tier-0/1 only. Advanced: CW/ROE natural slots,
   phasing and transition arcs, pairwise separation. Both share
   the slot/FSM/determinism contract; advanced changes only how
   `(x_des, v_des)` are predicted.
5. **Physics is still the wall.** Formation AI is ~1–5 µs per
   ship per substep (simple) — an order below the PD leaf's
   gravity cost when recomputed, and far below the quadratic
   force loop each added ship body already costs. Determinism
   is inherited, not re-proved: slot assignment, transition
   progress, and leader succession are functions of
   `(world, BodyId, formation_state, step_count, sim events)`
   only.

---

## 1. The frame: what "the leader's frame" means

Three frames are in common use and must not be conflated
(docking-nav.md §2.3):

| Frame | Origin / axes | Rotates with | Use here |
|---|---|---|---|
| **Orbital LVLH (Hill)** | Leader; `x` = radial outward (R-bar), `y` = along-track (V-bar), `z` = orbit normal (N-bar) | The leader's orbit, at rate `n` (circular) or `h/r²` (instantaneous, eccentric) | **Slot geometry, default.** |
| **Leader body frame** | Leader's nose / right / up | Leader attitude (arbitrary, can tumble) | Only for an explicit *facing* mode (§4.3). Never the default geometry. |
| **Inertial-translating frame** | Leader; axes frozen at formation assignment | Nothing | Fallback only: no dominant body / degenerate LVLH (§3.4). |

The body-frame trap is real: an escort offset in nose-frame
components swings through the sky every time the leader banks
to burn, and the follower PD chases an attitude artefact, not
a tactical position. LVLH is defined by the *orbit*, which
moves predictably; the leader's attitude is a separate loop
(autopilot.md §2.2).

### 1.1 Basis construction (every substep, f64, barycentric)

Given the leader's live state `(x_L, v_L)` and the dominant
body's position `x_A` and gravitational parameter `μ`:

```
r    = x_L − x_A;          r = |r|
h    = r × v_L
e_R  = r / r                                // R-bar
e_N  = h / |h|                              // N-bar
e_T  = e_N × e_R                            // V-bar (along-track)
R    = [e_R | e_T | e_N]                    // columns = axes, orthonormal
n    = sqrt(μ / r³)   (circular)  or  |h| / r²  (instantaneous)
```

Guard the degenerate cases: `|h| ≈ 0` (radial fall / deep-space
cruise) or no dominant body in range → §3.4 fallback, do not
normalise a zero vector and hope. All of this is recomputed
from `PhysicsWorld` state each substep; a cached basis turns
into a stale frame at `n ≈ 8.17e-3 rad/s` (28° per minute in
the reference case, docking-nav.md §3).

---

## 2. Slot math

### 2.1 Simple model: fixed LVLH offset

A slot is a constant vector `s = (s_x, s_y, s_z)` in LVLH
components, stored as content/config data, in a fixed-order
slot list. The desired inertial state is:

```
ρ_des  = R · s                                   // slot position rel. to leader
x_des  = x_L + ρ_des
v_des  = v_L + Ω × ρ_des,    Ω = n · e_N         // see below
```

The `Ω × ρ_des` term is not optional. A point fixed in a
rotating frame has inertial velocity `v_L + Ω × ρ`; omitting
it commands the follower to match the leader's *inertial*
velocity at a point offset from the leader, which is a
different (and drifting) target, and the PD then "corrects"
for a fictitious error every substep. This is the rotating-
frame derivative trap of docking-nav.md §2.3, in formation
form. (Equivalently: `v_des` is the inertial velocity of the
slot point; guidance never differentiates LVLH components.)

The follower then runs the standard leaf (autopilot.md §2.2):

```
e     = x_des − x_ship
ė     = v_des − v_ship
a_des = Kp·e + Kd·ė
a_thrust = clamp(a_des − a_grav(x_ship), braking curve / a_cap)
→ rotate by inverse orientation, clamp to 1.0 → ShipIntent.thrust
```

`a_grav` comes from the same acceleration evaluation the
integrator uses (or the `AccelCache`), excluding
`external_accel` — never a planet-only approximation, and
never subtracted twice. In this inertial form the compensator
is the *full* local gravity; CW terms are prediction only
(autopilot.md §2.2, docking-nav.md §3). Pick one frame per
computation and write down which; this section is inertial.

### 2.2 Why a fixed offset is not an orbit (the CW trap)

In LVLH, near-circular relative motion obeys Hill/CW
(docking-nav.md §3):

```
ẍ − 2n·ẏ − 3n²x = a_x        ÿ + 2n·ẋ = a_y        z̈ + n²z = a_z
```

Holding a *constant* offset with zero rotating-frame velocity
requires `a_x = 3n²·s_x`, `a_y = 0`, `a_z = n²·s_z` — i.e.
continuous thrust for any radial or cross-track slot. Worse,
an unpowered offset with `s_x ≠ 0` drifts along-track at a
secular rate (the `−6n·s_x` term: gravity gradient plus
centrifugal do not cancel radially, while they do along-track,
which is exactly why `y`-only offsets are phase shifts of the
same orbit and are free). Quantitatively, an unpowered offset released from rest in
the rotating frame (`ẋ₀ = ẏ₀ = 0`, i.e. the §2.1 slot-point
velocity) drifts in `y` at `−6n·s_x`: at `n = 8.17e-3 rad/s`
a 1 km radial slot drifts ~49 m in `y` per second — the
formation visibly shears within an orbit, and a PD loop
"fixing" it by radial burns excites the along-track drift
it is trying to stop (docking-nav.md §3).

The no-drift condition for a CW relative orbit (periodic in
LVLH, no secular `y` term) is, for initial relative state
`(x₀, ẋ₀, ẏ₀)`:

```
2n·x₀ + ẋ₀ + ẏ₀ = 0
```

Any initial state satisfying it traces a closed relative
orbit; any state violating it drifts linearly in `y` forever
(unpowered). This is the dividing line between the two models
in §5: the simple model ignores it and pays thrust; the
advanced model *constructs slots from states satisfying it*.

### 2.3 Advanced model: natural slots (ROE / CW initial state)

A slot is specified not as a constant `s` but as a relative
orbital element difference against the leader's orbit —
`Δa, Δe, Δi, ΔΩ, ΔM₀` [3] — or equivalently as a CW initial
relative state satisfying §2.2's no-drift condition. The
formation then has the defining property of the advanced
model: **with `Δa = 0` (same semi-major axis → same period)
and the no-drift condition met, the geometry repeats every
orbit with (ideally) zero thrust**, and PD only corrects
perturbations (other bodies, leader manoeuvres, separation
biases). `Δe`/`Δi` shape radial/cross-track oscillation;
`ΔM₀` is the along-track phase. A constant-`s` slot is the
special case the advanced model *rejects* precisely because
it is not closed.

Prediction: propagate the slot's CW initial state with the
CW state-transition matrix over `n·Δt` from the leader's
current state, or (eccentric leader) convert leader Kepler
elements + Δ-elements to the follower's inertial state. CW
propagation is analytic and cheap (§7); full Kepler
conversion is not per-substep work — see §5.2. Validity
limits are docking-nav.md §3's: `|ρ|/r ≲ 0.01–0.05`, small
eccentricity for CW, dominant-body only. Outside them the
advanced model degrades to the simple model's PD-to-slot,
never to a kinematic fudge.

### 2.4 Slot assignment

- One leader per follower, one flat formation per leader
  (no nesting in v1 — §6.3). Fleets are several independent
  formations, not a tree of slots.
- Slots are assigned **once, in `BodyId` order, first-fit**
  over the fixed-order slot list, at the formation-assignment
  sim event. No closest-slot greedy re-sorting, no float
  scoring: reassignment is churn and a determinism hazard.
- A slot's minimum separation from every other slot is
  validated at definition time against the ships' radii plus
  the safety margin (§3.1); an invalid formation definition
  is rejected at load, not discovered in flight.
- Patterns are just slot lists: *line astern* (`y`-only,
  natural), *V / wedge* (staggered `y` with `±x` — thrust-
  hungry in simple mode, a CW relative orbit in advanced
  mode), *screen* (`±x`, `±z` flanks), *diamond*. The pattern
  name carries no behaviour; the numbers do.

---

## 3. Separation and avoidance

Separation is what keeps a formation from being a collision
with extra steps. Two layers, in order of precedence:

### 3.1 Slot spacing (static, free)

The dominant mechanism is boring: slots spaced by ≥
`d_min(a,b) = radius_a + radius_b + margin` (integer metres,
config), checked at definition time (§2.4). If the geometry
is right, pairwise avoidance almost never fires. Dynamic
avoidance exists for the residual: leader manoeuvres,
transitions crossing paths, a follower entering a slot that
another still occupies.

### 3.2 Pairwise separation bias (dynamic, bounded)

For each follower, on its decision tick, neighbours are the
other formation members (and, Tier-0 only, any ship within
perception range) in `BodyId` order. Inside `d_sep`
(`> d_min`), add a bounded repulsion to the *desired
acceleration*, not to a second intent:

```
if d < d_sep:  a_sep += k_sep · (d_sep − d) / d_sep · (x_ship − x_other)/d
               (velocity damping: also oppose closing rate along the LOS)
a_des = clamp(a_PD + a_sep, a_cap)   // same braking curve, same cap
```

Rules that keep this from becoming a behaviour tree in
disguise:

- **One intent, one cap.** Separation is a term inside the
  formation leaf (§1 of autopilot.md). It never writes
  `ShipIntent` itself, never overrides the arbiter, and is
  clamped by the same braking curve / `THRUST` cap. A hard
  contact risk is a `Safety/Abort` preemption
  (npc-behaviours.md §2), not a bigger `k_sep`.
- **Short range only.** Outside `d_sep` the term is exactly
  zero, so it cannot fight the formation PD at range, create
  potential-field local minima at standoff, or make the
  formation breathe. This deliberately rejects full
  artificial-potential-field control [5][6] as the primary
  mechanism: APF's global shaping is what causes the minima
  and the oscillation; here PD owns shape, APF-style
  repulsion owns only the last `d_sep`.
- **Closing-rate damping, not just position.** A purely
  positional push on two converging ships oscillates; damping
  the relative velocity along the line of sight is the
  Reynolds separation rule made predictive [4], and it is
  cheap (one dot product).
- **No teleport, no velocity overwrite.** If a pair is inside
  `d_min` despite all of this, physics (ADR-0006 contacts)
  arbitrates; the formation never separates ships by fiat.
  The safety radius is enforced by the acceleration cap,
  exactly as in escort §3.3 of npc-behaviours.md.

### 3.3 What separation is not

Not boids. Reynolds' cohesion/alignment/separation [4] is a
*distributed* flock with no leader, no slots, and emergent
shape — the wrong contract for an escort that must hold a
specified offset to a specified ship, and the reason a
boids-style fleet would fail a "hold formation" test by
design. Separation here is borrowed from boids as a
last-resort pairwise term; alignment and cohesion are
replaced by the slot PD. Virtual-structure control (rigid
body + internal forces) [6] is likewise rejected as primary:
it needs a consistent internal-force model across ships and
breaks the moment one ship saturates its thrust; leader–
follower with a bounded pairwise term degrades one ship at
a time.

### 3.4 Degenerate leader state

If LVLH is degenerate (`|h| ≈ 0`, no dominant body, leader
radial-falling), do not invent an orbit. Freeze an
inertial-translating basis `R₀` (stored in formation state
at assignment) and use `x_des = x_L + R₀·s`, `v_des = v_L`.
The formation translates with the leader and does not turn —
stable, honest, and it never pretends a radial trajectory has
an along-track axis. Re-enter LVLH mode only when the
degeneracy clears for `N` substeps (hysteresis, as elsewhere).

---

## 4. Formation transitions

A transition is a change of slot (re-formation), a change of
leader, or a join/leave. All three go through a state, never
through directly swapping `s` in `Formation`.

### 4.1 The FSM (per follower, inside the escort mission)

Extends npc-behaviours.md §3.3 (`FormUp → Formation →
LeadLost → Hold`) with one transition state:

| State | Guidance | Exit guard |
|---|---|---|
| `FormUp` | PD + gravity comp to slot intercept point; lateral-first (cross-track/radial before axial, docking-nav.md §3); braking cap against separation safety radius | Offset error ≤ gate **and** `\|v_rel\|` ≤ gate for `N` substeps → `Formation` |
| `Formation` | PD to the moving slot point (`v_des` per §2.1 / §2.3), velocity-matched to leader | Slot change requested → `Reform`; leader lost → `LeadLost`; preempted → selector |
| `Reform` | PD to the *new* slot target, transition arc per §4.2; gates as `FormUp` | New-slot gates held for `N` substeps → `Formation` |
| `LeadLost` | Pursuit of the leader's *predicted intercept point* (never pure pursuit of stale position); then `Hold` | Re-acquired → `FormUp`; lost `M` substeps → `Hold` |
| `Hold` | Station-keep at current relative state | Replan / re-acquire → `FormUp` |

Preemption guards (Safety > Flee > Combat > Mission,
npc-behaviours.md §2) apply from every state, and
de-escalation re-enters at `FormUp`, never directly into
`Formation` — a ship that was fleeing is not in formation
until it has proven it is, by the same gates.

### 4.2 How the slot actually moves during `Reform`

**Do not interpolate `s` naively and call it a path.** A
linear blend of LVLH offsets, fed to PD with the §2.1
velocity formula, is kinematically consistent (the `Ω × ρ`
term keeps `v_des` honest) but dynamically naive: a radial
blend excites along-track drift, a cross-track blend
oscillates at period `2π/n`, and the PD spends the whole
transition fighting its own target. Two sanctioned ways:

1. **Simple model: switch + phase.** The desired slot
   changes discretely; `Reform` PDs to it with the braking
   cap, and entry is phased — velocity-match the leader
   (period match) before chasing lateral offset, exactly
   the patrol `Orbit → Advance` discipline (npc-behaviours.md
   §3.1). Accept that the transient is thrustful; the gates
   are what make it safe.
2. **Advanced model: CW transition arc.** Generate a CW
   relative trajectory from the follower's *current*
   relative state to a no-drift initial state for the new
   slot over a transition time `T` (integer substeps,
   stored in state), propagate it analytically each substep,
   PD to the arc point. The arc is the path; PD is the
   corrector. If the arc's required acceleration exceeds the
   cap, lengthen `T` and replan from current state — never
   push harder past the cap.

Transition progress is derived from `step_count` (start step
+ `T`), never a stored float `u` advanced per frame — a
reload mid-`Reform` must reproduce the same arc.

### 4.3 Join, leave, leader succession

- **Join:** a ship assigned a free slot enters `FormUp`
  from wherever it is. It does not inherit the formation's
  phase; it acquires it.
- **Leave / dissolve:** the ship's formation state is
  cleared at the sim event and it falls back to its mission
  (`Hold` by default). Remaining members keep their slots —
  slots are not compacted, so a departure never re-shuffles
  the survivors' geometry.
- **Leader succession:** only on a sim event (leader
  destroyed / leaves / mission ends). The successor is the
  lowest-`BodyId` remaining member, computed identically by
  every follower from the same event. All followers enter
  `FormUp` against the new leader (new basis, new `Ω`), not
  `Formation`: a slot relative to ship A is not a slot
  relative to ship B. If no successor exists, dissolve.
- **Attitude in formation:** config per formation —
  `face_free` (default: attitude loop serves the thrust
  vector only), `face_leader`, or `face_Vbar` (bow along
  the leader's along-track axis). Facing is an attitude
  target on the existing per-ship attitude loop
  (autopilot.md §2.2); thrust is cosine-scaled by
  misalignment as always. Never force facing that fights
  the burn vector the PD just commanded.

---

## 5. Interaction with the `ShipIntent` seam and gravity

### 5.1 Seam contract (restated, formation-specific)

- **One producer, one intent, per substep.** The formation
  leaf runs inside the substep loop, before `world.step(dt)`,
  in `BodyId` order, reading live f64 `PhysicsWorld` state
  (autopilot.md §1.3). A frame-frozen slot target at warp
  1000 is thousands of substeps stale; the slot point moves
  at the leader's orbital speed (~8 km/s).
- **Followers read the leader's *state*, not its intent.**
  All intents are computed before any integration, so a
  follower's `(x_des, v_des)` is built from the leader's
  pre-step position/velocity. Using the leader's freshly
  computed intent to predict its next position is a second,
  inconsistent integrator — forbidden unless a deterministic
  propagation rule is specified (the advanced CW arc is
  the only sanctioned prediction, §4.2).
- **Arbiter unchanged.** `Safety/Abort > Human (player
  only) > Behaviour > None` (npc-behaviours.md §1). A
  player-led formation's escorts are NPCs: their top is
  `Safety/Abort`, then the escort mission. The player never
  "blends" thrust with an escort, and an escort never
  writes the player's intent.
- **Physics sees only `external_accel`.** Formation code
  lives above `stellar-physics`; it sets intent, physics
  integrates. Gravity compensation, braking cap, and
  attitude handling are the shared leaf's job (§2.1).

### 5.2 Gravity: why formation is harder than flight

Two gravity facts dominate, and both are already in the
shared law — formations must not bypass them:

1. **Differential gravity (tide).** The follower sits
   kilometres from the leader, in a slightly different
   gravity field. In inertial PD this is handled exactly:
   `a_thrust = a_des − a_grav(x_ship)` uses *the follower's*
   acceleration, not the leader's. In CW prediction it is
   the `−3n²x`, `+n²z` gradient terms (docking-nav.md §3).
   Compensating with the leader's `a_grav` is a systematic
   bias of order `n²·|ρ|` — small, but it is precisely the
   error that makes a radial slot drift.
2. **The frame rotates through the well.** LVLH basis,
   `n`, and `Ω` all change as the leader orbits (eccentrically,
   `n` varies). Recomputing them each substep from live state
   is the only correct option; a formation that cached its
   basis at assignment would be steering to a ghost frame
   within a minute.

When the leader is **docked or parked**, `v_L` is the port's
velocity and the same math applies unchanged — followers
station-keep against a quasi-static slot, still fighting
the gradient term. When the leader is in **deep space**
(no dominant body), §3.4's frozen basis applies and gravity
compensation still uses the true `a_grav` (which may be
near zero); there is no special case in the leaf.

### 5.3 Interest tiers for formations

npc-behaviours.md §5 tiers govern *decision* fidelity, not
physics — formations inherit them:

- **Tier 0** (near focus, or escorting/engaging it): slot
  target recomputed every substep, pairwise separation on.
  Escorts of the player ship are always Tier 0.
- **Tier 1:** slot target every 5 substeps, PD to the last
  predicted slot point propagated by CW between decisions
  (advanced) or re-derived on the tick (simple). Separation
  on decision ticks only.
- **Tier 2:** burn-window plans only; between burns, zero
  intent and coast on gravity. A Tier-2 "formation" is a
  plan, not a held geometry — the brief is honest that
  holding an offset at Tier 2 is not promised.
- **Tier 3:** parked; formation dissolved or frozen until
  dispatch.

Tier changes use the same hysteresis and `BodyId`-phased
decision schedule as §5.3 of npc-behaviours.md; a formation
must never flap between holding and coasting at a tier
boundary.

---

## 6. Simple vs advanced: the decision

| Dimension | **Simple (v1)** | **Advanced (v2)** |
|---|---|---|
| Slot definition | Constant LVLH offset `s` | ROE deltas / no-drift CW initial state (§2.3) |
| Target prediction | `x_L + R·s`, `v_L + Ω×(R·s)` each substep | CW state-transition propagation of the slot's initial state; Kepler+ROE for eccentric leaders |
| Unpowered behaviour | Drifts (radial) / oscillates (cross-track); PD holds it with thrust | Periodic relative orbit; PD corrects perturbations only |
| Transitions | Discrete slot switch + phased PD entry | CW transition arc from current state to new no-drift state (§4.2) |
| Separation | Slot spacing + bounded pairwise bias | Same, plus velocity-damped term evaluated on decision ticks |
| Valid regime | `\|ρ\|/r ≲ 0.05`, any eccentricity (PD doesn't care) | `\|ρ\|/r ≲ 0.01–0.05`, near-circular for CW; degrade to simple outside |
| Cost / ship / substep | ~1–5 µs (§7) | + CW propagation ~1–2 µs; Kepler conversion staggered, off the substep path |
| Failure mode | Thrust-hungry, but predictable and testable | Wrong no-drift condition or stale CW → secular drift that *looks* stable for one orbit |

**Decision: ship simple; design the state for advanced.**
The slot FSM, snapshot fields, `ShipIntent` path, and
separation bias are identical in both models — only the
`(x_des, v_des)` predictor differs. Advanced slots are an
*upgrade of one function*, not a second formation system.
The one thing simple mode must never do is pretend its
slots are natural: config for a radial/cross-track slot in
simple mode is a thrust budget decision, and content should
prefer `y`-only slots (line astern) where the tactic allows.

---

## 7. Perf cost per ship

Estimates, from the baselines in npc-behaviours.md §7 —
to be replaced by `--bench` measurements, not measurements
themselves. The force loop remains the wall: each formation
member is a `Body`, so N grows and pairs grow quadratically
(254 → 278 bodies at 24 ships is +19.8% physics). Formation
AI cannot fix that and must not be tuned as if it could.

Per follower per substep (simple):

| Item | Cost | Notes |
|---|---|---|
| LVLH basis (§1.1) | ~0.1–0.3 µs | 2 cross products, 3 normalisations |
| Slot target + `Ω×ρ` | ~0.05 µs | One 3×3 · vector |
| PD + cap | ~0.1 µs | Vector ops only |
| Gravity comp | **O(1) with `AccelCache`, else O(N)** | Cached: ~0.1 µs. Recomputed over 254 bodies: ~1–3 µs — the dominant AI cost, and it is *shared* with every other PD behaviour |
| Intent rotation + attitude PD | ~0.1–0.3 µs | Per-ship orientation loop |
| **Total (cached gravity)** | **~1–5 µs** | Consistent with npc-behaviours.md §7.2's PD leaf |

Advanced additions: CW state-transition propagation is
~30–50 flops (~0.3–1 µs) per substep; pairwise separation
is O(k) per ship (O(k²) per formation) — 28 pairs at k = 8
is negligible, 496 at k = 32 is ~5 µs *per substep across
the formation* if done naively every substep, so separation
runs on decision ticks for Tier ≥ 1 and only Tier 0 does
it every substep. Kepler/ROE conversion (10–30 µs) is
staggered by `BodyId` phase and budgeted like Lambert in
npc-behaviours.md §5.3 — never per ship per substep.

**Budget rules** (extend npc-behaviours.md §7.3):

- Formation AI ≤ 0.5 ms per substep (p95) at the 24-ship
  design point; warn above 0.25 ms. That is ~20 µs/ship
  average — an order above the simple estimate, leaving
  headroom for Tier-0 separation and CW propagation.
- No Lambert/Hohmann solve in the formation path. Far-phase
  acquisition of a slot is the *escort* `FormUp` PD, not an
  orbit transfer; if a follower is in a different orbit
  shell, that is a mission-level transfer first, formation
  second.
- No spatial index until `N_NPC > ~64` or measured
  separation/perception exceeds budget (npc-behaviours.md
  §5.3). Formation neighbours are formation members by
  construction; the index question only arises for
  Tier-0 foreign-ship separation.
- Warp scaling is inherited: at warp 1000, ~17 substeps
  per frame, AI per frame scales with substeps (ADR-0008
  does not budget 60 FPS at warp 1000). Formation cost is
  per substep, not per frame — budget it there.

---

## 8. Determinism

The contract of npc-behaviours.md §6 applies verbatim:

> `intent = f(world, ship_id, formation_state, config,
> step_count, pending_sim_events)`, f64, `BodyId` order,
> seeded RNG state in snapshot state only.

Formation-specific consequences:

- **Snapshot state per follower:** `leader_id`, `slot_id`
  (index into the fixed-order slot list, not a float copy),
  FSM state, integer timers, decision phase, tier,
  transition `start_step_count` + `T` + from/to slot ids,
  frozen basis `R₀` when in §3.4 fallback, per-NPC RNG
  state (only if slot jitter is ever enabled — v1: none).
  `ShipIntent` is never persisted; `external_accel` is
  forced to zero on load, as for the player (ADR-0007).
- **Assignment is an event, not a query.** Join / leave /
  slot change / succession arrive via the command log /
  sim events (npc-behaviours.md §6.2), so replay re-derives
  them. A formation that "decided" a successor from a
  float score or a `HashMap` iteration would diverge.
- **Fixed iteration, fixed tie-breaks.** Followers are
  processed in `BodyId` order; neighbour scans in `BodyId`
  order; first-fit slot assignment in list order. No
  `HashMap`, no wall clock, no f32/`FrameOrigin`, no camera.
- **Transition progress from `step_count`.** `u` is derived
  from integer step counts (§4.2), so a save mid-`Reform`
  reloads onto the same arc.
- **No RNG in the hot path.** v1 slot assignment is
  deterministic first-fit; if a future "jittered" formation
  needs randomness, it draws from the follower's own
  per-NPC xorshift64* state at decision ticks only
  (npc-behaviours.md §6.2) — never a global RNG, which
  would couple every escort's stream to every other ship's
  draws.
- **Tests that prove it:** (a) 24-ship mixed-formation
  scene, 1000 substeps, twice, bitwise identical;
  (b) save mid-`Reform`, reload, bitwise identical;
  (c) radial-slot drift test — simple mode with PD disabled
  reproduces the §2.2 secular drift sign/magnitude;
  (d) no-drift slot coasts (advanced) with thrust duty
  cycle near zero over one orbit;
  (e) leader succession: all followers enter `FormUp`
  against the lowest-`BodyId` successor, no `Formation`
  shortcut;
  (f) separation test: two followers converging inside
  `d_sep` never violate `d_min` by teleport or velocity
  write — only by capped acceleration.

---

## 9. Non-goals and open decisions

- **Weapons, hull, fuel, mass effects:** none exist. A
  formation that "holds fire" or "burns fuel economically"
  is speculating; advanced slots reduce *thrust duty cycle*,
  which is measurable now and only becomes fuel later.
- **Nested formations / fleet trees:** deferred (§2.4).
  Composing offsets in different rotating frames is a real
  problem, not a bookkeeping one.
- **Player-controlled formation geometry:** issuing slot
  changes to NPCs is factions.md hailing territory and out
  of scope until the arbiter has a slot for it
  (npc-behaviours.md §9).
- **Collision-avoidance guarantees:** separation is a bias
  under a thrust cap, not a certificate. ADR-0006 contacts
  arbitrate the residual; formations promise spacing, not
  non-collision.
- **Open:** slot gate values (offset / `\|v_rel\|` thresholds,
  dwell counts), `d_sep` margins per ship class, `T` for
  CW transition arcs, and whether formation state lives in
  `stellar-physics` (pure, headless) or demo-side (content
  IDs) — following autopilot.md §1.2's split.

---

## References

Internal (authoritative for this project):

- `docs/research/npc-behaviours.md` — escort FSM (§3.3),
  interest tiers (§5), determinism (§6), perf (§7).
- `docs/research/autopilot.md` — `ShipIntent` seam (§1),
  PD + gravity compensation (§2.2), intercept planning (§5).
- `docs/research/docking-nav.md` — relative state (§2),
  Hill/CW (§3), capture gates (§4).
- `docs/research/determinism.md` — bitwise replay, integer
  `step_count` clock, seeded xorshift RNG.
- `docs/adr/0008-perf-budget-and-lod.md` — 2.0 ms physics
  budget at warp 1, N = 254.
- `docs/adr/0006-contacts-and-attachments.md` — contacts,
  separation velocity. `docs/adr/0007-snapshot-schema.md` —
  snapshot sections, `ShipIntent` re-derived on load.

External:

1. Clohessy, W. & Wiltshire, R. S. (1961), "Relative Motion of
   an Orbiting Spacecraft and a Space Station", *AIAA
   Journal* 1(2) — the CW equations and their secular
   along-track drift (§2.2, §5).
2. Hill, G. W. (1878), "Researches in the Lunar Theory",
   *American Journal of Mathematics* 1(1) — the rotating-frame
   relative-motion equations (§1, §2).
3. Lovell, T. A. & Spencer, D. A. (2015), "Relative Orbital
   Elements Formulation Based upon the Clohessy–Wiltshire
   Equations", *Journal of the Astronautical Sciences* 62 —
   `Δa = 0` / element-difference natural formations (§2.3).
   <https://link.springer.com/article/10.1007/s40295-014-0029-6>
4. Reynolds, C. W. (1987), "Flocks, herds and schools: A
   distributed behavioral model", *ACM SIGGRAPH Computer
   Graphics* 21(4) — separation/alignment/cohesion steering,
   and why it is not a formation model (§3.2–3.3).
   <https://dlnext.acm.org/doi/10.1145/37402.37406>
5. Leonard, N. E. & Fiorelli, E. (2001), "Virtual leaders,
   artificial potentials and coordinated control of groups",
   *IEEE CDC 2001* — artificial-potential interaction forces
   and their local-minimum behaviour (§3.2).
   <https://doi.org/10.1109/cdc.2001.980728>
6. Yan, X. et al. (2021), "Formation Control and Obstacle
   Avoidance Algorithm of a Multi-USV System Based on
   Virtual Structure and Artificial Potential Field",
   *Journal of Marine Science and Engineering* 9(2):161 —
   virtual-structure shape keeping vs potential-field
   avoidance, as a contrast to leader–follower (§3.3).
   <https://www.mdpi.com/2077-1312/9/2/161>
