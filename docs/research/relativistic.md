# Research brief: relativistic extension path (1PN gravity, ship kinematics, collisions)

Status: **research / decision-grade specification, no engine code.** Do not
implement from this brief alone without the validation tests in §5 — the
1PN kick in particular is not a drop-in extension of the current
integrator. Companion briefs: `integrator.md` (Yoshida-4, §8 1PN flag),
`collision.md`. Supersedes `integrator.md` §8 and `docs/adr/0004-collision.md`
§7 (relativity scope) where they differ.
Audience: implementer of the relativistic layers in
`crates/stellar-physics` (`integrator.rs`, `force.rs`, `collision.rs`,
`body.rs`).
Units throughout: SI (m, kg, s), state in `f64`.
`G = 6.67430e-11` m³ kg⁻¹ s⁻² (CODATA 2018),
`C = 299792458` m/s (already `lib.rs::C`, "used for relativistic checks,
never as a clamp" — that last part stays true; see §2.4).

> **Scope guard.** This brief specifies three separable layers that are
> routinely conflated: (1) **1PN gravity** — a weak-field, slow-motion
> correction to the *force law* for gravitating bodies; (2) **special-
> relativistic kinematics** — exact SR for a single ship's momentum and
> velocity composition, *without* changing gravity; (3) **relativistic
> collision geometry** — what "contact" means for extended bodies moving
> at β ~ 1. Layer (2) can ship without (1); layer (1) can ship without
> (2). No layer here is full general relativity for the n-body system
> (geodesic motion in a dynamical metric). Anything that needs that is
> explicitly research-grade (§4.2).

## 0. Current state (what the code actually does)

Grounding for everything below — verified against the sources, not the
briefs:

| Fact | Where |
|---|---|
| Yoshida-4 = 4 kicks / 3 drifts, fractions `w1/2, (w1+w0)/2, (w1+w0)/2, w1/2`; 3 new force evals/step via `AccelCache`. Cache is keyed **only on positions + softening** (bitwise position check). | `integrator.rs::yoshida4_cached`, `AccelCache::is_valid_for` |
| `kick()` does `v += (a_gravity + external_accel) * fraction * dt` — a *coordinate-acceleration* kick, same for every body, every stage. `drift()` does `x += v * fraction * dt`. | `integrator.rs::kick`, `drift` |
| `external_accel` is caller-supplied per step, applied in every kick (fractions sum to 1), zeroed only after the whole step via `consume_external`. It is the ship-thrust seam. Only gravity is cached. | `integrator.rs::consume_external` |
| Gravity is pairwise-symmetric Newtonian with Plummer softening: one pair evaluation applies `+a` to `i`, `-a` to `j`. Energy diagnostic uses the softened potential. | `force.rs::compute_accelerations` |
| `Body` has only `position`, `velocity` (coordinate), `mass`, `radius`, `external_accel`. No momentum, no γ, no clock. `kinetic_energy()` is `½ m v²`. | `body.rs` |
| Collision narrow phase `time_of_impact(d0, delta, radius_sum)` solves `\|d0 + s·delta\| = radius_sum`, `s ∈ [0,1]`, with the cancellation-safe `q`-form. It is a function of *relative displacement only* — no absolute position, no speed. Tests already cover 0.9c head-on and speed-invariance to 0.999c. | `collision.rs::time_of_impact` |
| `earliest_impact` predicts chords at constant substep-start velocity, reports `relative_speed = \|v_ship - v_body\|` (Galilean subtraction). `CollisionGrid` chords are `position + velocity·dt`; insertion uses uncontracted `radius`. | `collision.rs::earliest_impact`, `CollisionGrid::build` |

Consequence: the *integrator* is a separable-Hamiltonian machine
(`H = T(p) + V(q)`), the *ship seam* is an acceleration, and the
*collision* code is a frame-agnostic straight-line test in one implicit
inertial frame (the barycentric frame, `PhysicsWorld`). Each layer below
breaks exactly one of those three assumptions, differently.

## 1. 1PN gravity as a separate perturbation kick

### 1.1 Why velocity-dependent forces break the separable split

Yoshida's composition is exact for a Hamiltonian that splits,
`H(q,p) = T(p) + V(q)`: the drift `x += v·τ` is the exact flow of `T`
(free particle) and the kick `v += a(x)·τ` is the exact flow of `V`
(frozen positions). Composing three leapfrogs with weights
`w1, w0, w1` cancels the leading splitting error, giving a symplectic,
time-reversible map that conserves a *shadow Hamiltonian* — hence
bounded, non-secular energy error (Hairer, Lubich & Wanner 2006;
Yoshida 1990).

A 1PN acceleration `a_1PN(x, v)` depends on velocities, so it fits
neither flow:

1. **It is not the flow of `V(q)`.** A kick `v → v + τ·a(x, v)` with
   `a` evaluated at the incoming velocity has Jacobian
   `∂v_new/∂v_old = I + τ·∂a/∂v`, whose determinant is not 1 in
   general. The map is not volume-preserving, hence not symplectic,
   and there is no shadow Hamiltonian to conserve. This is not a
   matter of step size; shrinking `h` reduces the error but never
   restores symplecticity.
2. **It is not time-reversible as written.** The inverse of
   `v_new = v + τ·a(x, v)` requires solving the implicit equation
   `v = v_new − τ·a(x, v)`; stepping with `−τ` and evaluating `a` at
   `v_new` gives a *different* map. The integrator's reversibility
   test (`integrator.md` §9.7) will fail at O(ε_PN), by construction.
3. **The underlying dynamics is still variational at 1PN** — the
   1PN Lagrangian depends on `v_i, v_j` (and `v^4` terms; Blanchet
   2001, Eq. 12), so a *generalised* symplectic treatment exists in
   principle (§1.4, option (ii)) — but it is not the `T + V` split
   the current code implements, and the 1PN Lagrangian must be
   Legendre-transformed to a Hamiltonian in momenta `p_i ≠ m_i v_i`
   before any kick/drift form exists. Folding `a_1PN` into
   `compute_accelerations` (which is called with positions only and
   cached by position) would be wrong twice over: the function
   signature hides the velocity dependence, and `AccelCache` would
   serve stale accelerations after a velocity-only change.

The small parameter that makes a perturbation treatment legitimate is

```
ε_PN  ~  GM / (r c²)  ~  v² / c²          (weak field, slow motion)
```

For the pocket-system test orbit in `integrator.rs` (M = 2×10³⁰ kg,
r = 10⁹ m), `GM/(r c²) ≈ 1.5×10⁻⁶`. 1PN is a 10⁻⁶-level correction
there; it is *not* a regime where the Newtonian core needs replacing,
it is a regime where a controlled O(ε_PN) perturbation is exactly the
right tool — provided its own error is tracked separately from the
Newtonian shadow-Hamiltonian error (§1.3, §5).

### 1.2 The formula (harmonic gauge, non-spinning point masses)

Use the Einstein–Infeld–Hoffmann (EIH) equations in harmonic
coordinates (Blanchet 2001, Eq. 3; Poisson & Will 2014). For body `i`
summed over `j ≠ i`, with `d = x_i − x_j`, `r = |d|`, `n = d/r`,
`v_ij = v_i − v_j`:

```
a_i  =  a_N,i  +  (1/c²) · A_1PN,i,        a_N,i = Σ_j −G m_j n / r²

A_1PN,i = Σ_{j≠i} {  [ 5 G² m_i m_j / r³  +  4 G² m_j² / r³
                        + (G m_j / r²) · ( ³⁄₂ (n·v_j)² − v_i²
                                          + 4 v_i·v_j − 2 v_j² ) ] · n
                      + (G m_j / r²) · ( 4 n·v_i − 3 n·v_j ) · v_ij }
```

Properties the implementer must respect:

- **Pairwise at 1PN.** The N-body acceleration is a sum of pair terms
  of the above form (three-body terms first appear at 2PN). Cost is
  still O(N²). But the pair term uses *both* velocities individually,
  not only the relative velocity — do **not** apply the two-body
  relative-motion formula below as if it were each body's acceleration.
- **Not pair-symmetric.** `m_i·a_i^1PN + m_j·a_j^1PN ≠ 0` pair by
  pair in this coordinate form (the Newtonian `+a/−a` symmetry in
  `force.rs` must not be reused). Evaluate both bodies' formulas
  independently in the pair loop. Total *ordinary* momentum
  `Σ m_i v_i` is then conserved only to O(ε_PN); the exactly
  conserved quantity is the PN-corrected momentum (Poisson & Will
  2014). The momentum-conservation test (`integrator.rs`) must be
  relaxed, not "fixed", when 1PN is on (§5).
- **Gauge is harmonic.** Positions/velocities are harmonic-coordinate
  quantities. Mixing this formula with e.g. Schwarzschild-coordinate
  intuition (or with a softened `r`) silently changes the physics.
  In particular the `5 G² m_i m_j / r³` "self-force" term vanishes
  only in the test-mass limit.
- **Validity domain only:** non-spinning, point-like, `GM/(r c²) ≪ 1`,
  `v ≪ c`. No radiation reaction (2.5PN), no spin-orbit (1.5PN), no
  tides, no 2PN.

For validation, the two-body *relative* acceleration (centre-of-mass
frame, `x = x_1 − x_2`, `M = m_1 + m_2`, `η = m_1 m_2 / M²`, `ṙ = n·v`)
is the equivalent, independently published form (Kidder 1995 /
Damour et al. 2001, Eq. 2.2b; Blanchet 2001):

```
a_rel = −GM/r² · n
        + (GM/(c² r²)) · { n · [ (4 + 2η) GM/r − (1 + 3η) v² + ³⁄₂ η ṙ² ]
                           + (4 − 2η) ṙ v }  +  O(c⁻⁴)
```

and the observable it must reproduce is periastron precession per
orbit:

```
Δϖ  =  6π GM / [ a (1 − e²) c² ]        (radians per orbit)
```

(e.g. Mercury: ≈ 43″/century; Will 2014.) This is the acceptance
test, not energy conservation of the Newtonian diagnostic — see §5.

**Softening interaction.** The 1PN pair term diverges as `1/r³` and
faster than the softened Newtonian term it corrects. Do not soften it
with the same `eps` formula (that would be a different, unvalidated
model). Gate instead: evaluate the 1PN pair term only when
`r > 4·eps` (configurable) and `GM/(r c²) < 10⁻³`; otherwise that pair
contributes Newtonian (softened) only. Log a warning if the gate
triggers during normal operation — it means the system has entered a
regime where 1PN-with-softening is undefined anyway.

### 1.3 The kick shape (recommended v0.3 workaround)

**Shape: a separate `compute_pn_accelerations(bodies, eps) -> Vec<Vec3d>`
(O(N²), pair loop as above, uncached), applied as an additional
explicit kick at each of the 4 Yoshida kick sites, immediately after
the Newtonian kick at that site, scaled by the same `fraction * dt`
as that kick, evaluated at the stage state `(x_stage, v_after_newtonian_kick)`.**

Why this shape:

- Kick fractions sum to 1 (`2·KICK1 + 2·KICK2 = 1`), so the total PN
  impulse over a step is `h · ⟨a_1PN⟩` to leading order, exactly as
  `external_accel` already relies on. No new stage bookkeeping.
- The Newtonian core is untouched: with the PN flag off, the step is
  *bitwise identical* to today (the PN loop is skipped, the cache is
  untouched). With it on, the Newtonian shadow-Hamiltonian property
  is decoupled from the perturbation — energy diagnostics can still
  be interpreted when PN is off.
- It is **not cached** in `AccelCache`, which is keyed on positions
  alone; PN depends on velocities, which change in every kick. (If a
  PN cache is ever wanted, its key must include velocities — at that
  point the cache saves nothing, since velocities change every kick.)

Honest error accounting (do not oversell this):

- Newtonian part: 4th order, symplectic.
- PN part: the stage velocity differs from the subkick-mean velocity
  by O(τ·a_total), so each PN subkick misestimates its impulse by
  O(τ² · (∂a_1PN/∂v)·a_total); summed over a step this is a
  **global O(ε_PN · h²)** error in the correction — second order in
  `h`, first order in the PN parameter. Halving `h` must quarter the
  *precession error*, and that is a test (§5), not an assumption.
- The combined map is **non-symplectic and non-reversible at
  O(ε_PN)** (§1.1). Energy/momentum diagnostics with PN on must use
  the 1PN conserved quantities derived from Blanchet's 1PN
  Lagrangian (Eq. 12) — the Newtonian `kinetic_energy() +
  potential_energy()` diagnostic will show an O(ε_PN) offset and
  O(ε_PN·h²) wander that is *not* integrator drift. Gate the
  `integrator.md` §4.4 energy alert on the PN flag for this reason.

### 1.4 Alternatives considered

| Option | Verdict |
|---|---|
| (a) Separate explicit stage kick (§1.3) | **Adopt for v0.3.** Small, localised, Newtonian core preserved. Accept O(ε_PN·h²), non-symplectic, non-reversible at O(ε_PN). |
| (b) Boris-style rotation step for the velocity-dependent part (`integrator.md` §8 tentative) | **Reject as primary.** Boris is exact for forces that are antisymmetric in `v` (magnetic-like, energy-preserving rotations). The 1PN acceleration has radial potential-like terms (`GM/r` bracket) that are not rotations; a Boris step would need an ad-hoc radial/transverse split with no conservation guarantee. Keep only as a research note. |
| (c) Implicit-midpoint PN kick: solve `v* = v + (τ/2)·a_1PN(x, v*)` by fixed-point iteration (2–3 iterations, PN is a small correction so it converges fast) | Research-grade. Time-symmetric, restores reversibility, and is symplectic for velocity-dependent forces derived from a generalised Lagrangian. But it makes every kick implicit, interacts with the cache, and needs its own order/conservation proofs. Revisit only if (a)'s O(ε_PN·h²) is measured to dominate. |
| (d) Full generalised-symplectic / RKMDP integrator for the 1PN Hamiltonian (Legendre transform of Blanchet's L_1PN, momenta `p_i ≠ m_i v_i`) | Research-grade. The "correct" answer, and a different integrator, not a patch. Not v0.3. |
| Fold 1PN into `compute_accelerations` | **Never.** Breaks the positions-only contract and the position-keyed cache (§1.1). |

## 2. Relativistic kinematics for the ship

### 2.1 What changes, what does not

SR changes *how force produces velocity change* and *how velocities
compose*. It does not change the fact that, in one inertial frame, a
free body moves on a straight line at constant `v` (so `drift()` and
the collision chord are unchanged in form, §3.1), and it does not by
itself fix gravity. The v0.3 model is therefore explicitly a
**hybrid: SR kinematics + Newtonian/1PN gravity-as-coordinate-
acceleration**. At `β = v/c ≳ 0.1` this hybrid is internally
inconsistent at O(β²) in the *gravity response* (§2.3); it is
still strictly better than Newtonian thrust response, which is
inconsistent at O(β²) in *everything*, and it is honest about the
boundary: gravity becomes GR only in §4.2.

### 2.2 Formulas

```
γ(v)      = 1 / sqrt(1 − β²),        β = v/c
p         = γ m v                              (relativistic momentum)
E         = γ m c²,        KE = (γ − 1) m c²
u         = γ v                                (proper velocity)
```

Velocity addition (boost velocity `V`; `∥`/`⊥` relative to `V`):

```
u_∥ = (u'_∥ + V) / (1 + V·u'_∥/c²)
u_⊥ = u'_⊥ / [ γ_V · (1 + V·u'_∥/c²) ]
```

Collinear special case: `u = (u' + V) / (1 + V u'/c²)` — never
`u' + V`. This is the only correct way to combine the ship's velocity
with a relative velocity (docking, release, camera/ship-frame
transforms, §3.3).

Force → coordinate acceleration (`F = dp/dt`, coordinate 3-force):

```
a  =  F/(γ m)  −  (v·F) v / (γ m c²)
```

which decomposes as `a_∥ = F_∥/(γ³ m)`, `a_⊥ = F_⊥/(γ m)` — the
`γ³` longitudinal inertia is the part Newtonian `v += a·dt` misses
most. Equivalently, if the caller supplies *proper* acceleration
`α` (the acceleration the ship's crew/engine sees, invariant), then
`a_∥ = α_∥/γ³`, `a_⊥ = α_⊥/γ`, and hyperbolic motion
`a_∥(t) = α/γ³` is the check case.

### 2.3 The seam: a pluggable kinematic model behind `external_accel`

Today `kick()` treats every acceleration identically. The seam to
generalise is not `Body` (keep `velocity` as the *coordinate*
velocity — it is what `drift`, gravity, and collision all consume,
and it makes persistence / snapshot schema unchanged) but the
**kick application**:

```
KinematicModel  (trait or enum; default = Newtonian, bitwise current path)
  ├─ apply_gravity_kick(body, a_gravity, fraction, dt)
  │     Newtonian:     v += a·τ                       (τ = fraction·dt)
  │     Relativistic:  F = m·a ;  a_coord from §2.2 ; v += a_coord·τ
  │                     (gravity as a 3-force through the same F→a map)
  └─ apply_external(body, input, fraction, dt)
        Newtonian:     v += external_accel·τ           (current behaviour)
        Relativistic:  p += F·τ  (exact constant-force momentum kick),
                       then v = p / (γ m),  γ = sqrt(1 + (p/(m c))²)
```

The relativistic external kick is the important one, and it should
be a **momentum kick, not an acceleration kick**: with `F` held
constant over the subkick (the same piecewise-constant assumption
`external_accel` already makes), `p += F·τ` is *exact*, and the
reconstruction `v = p/(γ m)` satisfies `|v| < c` asymptotically with
no clamp, no special-casing at β → 1. It reduces to Newtonian
`v += (F/m)·τ` to O(β²). The caller-facing input for the
relativistic model should be **proper acceleration (or thrust
force)**, not coordinate acceleration: an engine spec that silently
loses a factor `γ³` at 0.9c is a trap, and the current
`external_accel` field must therefore *not* be reinterpreted — add a
separate input (e.g. `external_force` / `proper_accel`, zeroed by the
same `consume_external` pass). Gravity keeps flowing through the
cached-acceleration path; only its application goes through the
model, which preserves the 3-eval/step cache economics.

Boundaries to state in code/docs:

- **Per-body, opt-in, default Newtonian.** Only `Kind::Ship` (or an
  explicit flag) uses the relativistic model in v0.3. All
  gravitating bodies stay Newtonian/1PN. Do not blend/interpolate
  between models — a speed-dependent switch creates a discontinuity
  in the map; the model is chosen per body, not per β.
- **Drift unchanged** (`x += v·τ`): in the barycentric inertial frame
  the coordinate worldline at constant `v` is straight. Ship proper
  time `dτ_ship = dt/γ` is a diagnostic/clock only; `sim_time_s`
  remains barycentric coordinate time.
- **Energy diagnostic** for a relativistic ship must use
  `(γ−1) m c²`, not `Body::kinetic_energy()` (`½ m v²` under-reads
  by O(β²) — at 0.9c by a factor ~4). Do not "fix" `kinetic_energy`
  globally; add a model-aware variant and keep the Newtonian one
  for the gravity diagnostics.
- **1PN kick (§1) stays a coordinate-acceleration kick**, applied
  after the kinematic-model kick at each stage. It is a weak-field
  correction to `a`, not a force; feeding it through the `F→a` map
  would double-count the velocity dependence.

### 2.4 What is explicitly not done

No speed limit (per requirements — `C` remains a diagnostic constant,
never a clamp; the momentum kick enforces `|v| < c` by construction
instead). No time dilation of the world, no relativistic gravity,
no relativistic velocity in the gravity pair loop (pair velocities
feed the 1PN formula only when §1 is on). Flag `|v| > 0.1c` in
diagnostics as today (`integrator.md` §6), now with the precise
meaning: "Newtonian thrust response would be wrong by ≳1%; the
kinematic model must be relativistic for this body".

## 3. Collision at relativistic speeds

### 3.1 What the swept-sphere quadratic gets right

`time_of_impact(d0, delta, radius_sum)` is **frame-agnostic in the
sense that matters**: it knows nothing about absolute positions or
speeds, only the relative displacement over the substep. In any
single inertial frame, both bodies move on straight lines at
constant velocity, so the relative separation really is
`d(s) = d0 + s·delta` for `s ∈ [0,1]` — at 0.9c, 0.999c, or 10⁻⁹c.
That is why the existing tests pass (`head_on_09c_analytic_toi`,
`speed_invariance` to 0.999c): the quadratic is exact for the
*coordinate* problem it is given, with no terminal velocity and no
tunnelling. The broad phase inherits this: `CollisionGrid` chords
`position + velocity·dt` are straight lines in the barycentric
frame. Keep both. The caveats below are about what `radius_sum` and
`relative_speed` *mean*, not about the root-finding.

### 3.2 What breaks: Lorentz-contracted shapes and simultaneity

`Body.radius` is (by §3.2 convention below) a **rest-frame radius**.
In the barycentric frame a moving sphere is an oblate ellipsoid:
semi-axis `R/γ` along its velocity, `R` transverse. The current test
uses the rest-frame radius in every direction, i.e. it tests against
a sphere that is a *superset* of the true ellipsoid. Consequences:

- **False-early / phantom hits.** Head-on, the overestimate along
  the track is `R·(1 − 1/γ)` — at 0.9c, `γ = 2.29`, that is 56% of
  `R`. A ship that would thread past a contracted body is reported
  as hitting it, up to one ship-radius early; normals and `s` are
  wrong in the same direction. Docking/landing precision is the
  first casualty, not detection.
- **No missed contacts.** Contraction only ever shrinks the shape,
  so the uncontracted sphere is a conservative superset: if the
  sphere test misses, the ellipsoid test misses. This is the
  fallback's whole justification (§3.4).
- **Simultaneity is a convention, not a fact.** "First contact"
  for extended bodies is frame-dependent: the surfaces evaluated at
  fixed barycentric time `t` are not simultaneous in either body's
  rest frame, and the ordering of contact events on two large
  bodies can differ between frames (relativity of simultaneity,
  scale `~ R·v/c²`). `earliest_impact` already makes the right
  implicit choice — it snapshots all bodies at the same *barycentric*
  time and predicts in that frame. Make it explicit: **all TOI
  semantics are barycentric-frame semantics**, `toi_s` is barycentric
  coordinate time (ship proper time at contact is `toi_s/γ_ship`),
  and no code may re-interpret a hit in a ship/body rest frame
  without a Lorentz transform of the event.
- **Relative speed is wrong.** `CollisionEvent::relative_speed`
  is `|v_ship − v_body|`, a Galilean difference: for
  `v_ship = +0.9c`, `v_body = −0.9c` it reports `1.8c`. The physical
  (velocity-addition) relative speed is `0.994c` (§2.2). This does
  not affect TOI (which uses the barycentric `delta`), but it
  corrupts any response, damage, or sound-speed logic built on it.
  Add a relativistic relative-speed field computed via §2.2; do not
  silently change the existing field's meaning.

### 3.3 What else breaks (response, not detection)

Detection surviving β → 1 does not mean *response* does. Newtonian
merge/impulse using `m·v` violates momentum and energy conservation
at relativistic speeds. The relativistic merge is
`p_total = γ_1 m_1 v_1 + γ_2 m_2 v_2` conserved, with merged rest
mass `M = sqrt((E_1+E_2)²/c² − |p_total|²)/c` (strictly less than
`m_1 + m_2` — kinetic energy is dissipated, not stored). Bounce /
restitution responses need the same `p = γ m v` treatment. This is
research-grade for v0.3 (§4.2); the detection fallback below must
therefore be paired with a response policy that is itself
conservative (e.g. stop-and-destroy, as the demo already does), not
with a Newtonian bounce at 0.9c.

### 3.4 Conservative fallback (adopted for v0.3)

Keep the uncontracted-sphere test exactly as-is, and document it
as a **conservative superset**:

- It never misses a barycentric-frame contact (shape is a superset,
  §3.2) and never tunnels (quadratic in displacement, §3.1).
- It may report contact early by at most `R·(1 − 1/γ)` along the
  line of motion. At β < 0.1, `γ − 1 < 0.5%`, so the error is below
  the noise of the spherical-body model itself — the fallback is
  *exact for all practical purposes* in the sub-relativistic regime
  and only degrades (early, never late) as β → 1.
- When `β_rel > 0.1`, mark the event as a conservative contact in
  diagnostics. Do not try to "correct" `s` by a factor of `γ` — the
  correction is direction-dependent (longitudinal only) and a scalar
  rescale would both miss and double-count.

Research-grade upgrade, when it is actually needed (docking at
relativistic approach): work in one body's rest frame. Boost the
pair (velocity addition, §2.2), where that body is a sphere and the
ship is an ellipsoid whose axes are fixed relative to the (fixed)
relative-motion direction. Contact then becomes a *quadratic form*
`d(s)ᵀ M d(s) = 1` in the relative displacement — still a quadratic
in `s`, solvable with the same `q`-form, but with `M` built from the
contracted semi-axes instead of `radius_sum⁻²·I`. Transform the
resulting event back to barycentric coordinates (time dilation +
simultaneity shift). This is a real design, not a patch on
`time_of_impact`, and it needs its own validation (ellipsoid-sphere
oracle vs. dense sampling in the rest frame). Defer it.

## 4. Order of implementation

### 4.1 Safe in v0.3 (each independently shippable, Newtonian path untouched)

1. **Diagnostics only (zero behaviour change).** `γ`, `β`, `ε_PN`
   (`GM/(r c²)` max over pairs, `v²/c²` max), `|v| > 0.1c` flags.
   Cheap, and they are the triggers for everything below.
2. **1PN kick, flag-gated, default off** (§1.3). `StepConfig` flag;
   off = bitwise identical to today. Validation is §5, not "it
   precesses". Gate by `r > 4·eps` and `GM/(r c²) < 10⁻³`.
3. **Relativistic ship kinematics, thrust only** (§2.3). Momentum
   kick with proper-acceleration/force input, `γ`-aware energy
   diagnostic for the ship. Gravity kick unchanged in v0.3 step 1;
   the unified `F→a` gravity mapping is a follow-on once the
   momentum kick is proven, because it touches every body.
4. **Collision: keep the conservative fallback** (§3.4), add the
   `β_rel > 0.1` conservative-contact flag and a separate
   velocity-addition relative speed. No change to `time_of_impact`.

### 4.2 Research-grade (do not start until a v0.3 trigger fires)

- Symplectic treatment of velocity-dependent forces: implicit-
  midpoint PN kick (§1.4c) or a generalised-Lagrangian Hamiltonian
  integrator (§1.4d); 1PN conserved energy/momentum diagnostics
  from Blanchet's `L_1PN`.
- 1.5PN spin-orbit, 2.5PN radiation reaction, 2PN three-body terms,
  tides / Roche-limit physics.
- Ellipsoid-ellipsoid (rest-frame) TOI and relativistic contact
  response with rest-mass loss (§3.3–3.4).
- Full SR/GR gravity: geodesic motion, dynamical metric, relativistic
  n-body for all bodies (not just the ship), world-clock time
  dilation. This invalidates the `T(p) + V(q)` architecture
  wholesale and needs its own brief.
- GPU evaluation of the PN pair term (same O(N²) shape, but its
  velocity dependence breaks the position-keyed cache contract —
  see `gpu-forces.md` before starting).

## 5. Validation (tests before enabling by default)

1. **1PN off = identity.** With the flag off, existing
   `integrator.rs` tests pass bitwise (`cached_step_matches_uncached_bitwise`
   still green). Any refactor that breaks this is a bug, full stop.
2. **Periastron precession.** Two-body eccentric orbit, PN on vs.
   off: precession per orbit matches `6π GM / [a(1−e²)c²]` to the
   PN truncation error, and halving `h` quarters the precession
   error (the O(ε_PN·h²) claim in §1.3). Mercury-scale parameters
   (43″/century) as the reference case. Newtonian run must show
   zero precession at the same tolerance.
3. **PN energy.** With PN on, Newtonian energy diagnostic drifts at
   O(ε_PN) (expected, §1.3); the 1PN conserved energy from
   Blanchet's Lagrangian must be bounded, non-secular. Do not ship
   the flag default-on on the strength of (2) alone.
4. **Relativistic thrust.** Constant proper acceleration from rest:
   `v(t) = c·tanh(α t / c)`-in-proper-time / `a_∥ = α/γ³` check;
   momentum kick conserves `p` exactly for constant `F`; Newtonian
   limit reproduces `Δv = a·t` to O(β²); `|v| < c` for thrust
   applied for 10⁶ steps (no clamp, no overflow of `p`).
5. **Velocity addition.** Round-trip boost + inverse boost
   reconstructs `u'`; collinear case matches `(u'+V)/(1+V u'/c²)`;
   `0.9c` vs `−0.9c` gives `0.994c`, not `1.8c`.
6. **Collision.** Existing 0.9c / 0.999c tests stay green. New:
   conservative fallback reports a hit no later than the
   contracted-ellipsoid oracle (dense sampling in the rest frame)
   for a head-on case at 0.9c, and never later. `β_rel > 0.1` flag
   fires exactly when expected.

## Sources

- Blanchet, L. (2001). "On the two-body problem in general
  relativity." *C. R. Acad. Sci. Paris* 2 IV:1–?? (arXiv:gr-qc/0108086).
  Harmonic-coordinate 1PN acceleration (Eq. 3), 1PN Lagrangian
  (Eq. 12), relative-motion form.
  https://arxiv.org/abs/gr-qc/0108086
- Kidder, M. E. (1995). "Using black-hole perturbation theory to
  compute the gravitational-wave phase evolution from inspiralling
  compact binaries." *Phys. Rev. D* 52:821–847.
  https://doi.org/10.1103/PhysRevD.52.821
  (Relative 1PN acceleration, Eq. 2.2b, as reproduced in Damour,
  Iyer, Will & Wiseman 2001, arXiv:gr-qc/9506022.)
- Poisson, E. & Will, C. M. (2014). "Phase I: The restricted
  post-Newtonian theory." *Living Reviews in Relativity* 17:7.
  N-body EIH equations, PN momentum/energy, pairwise structure at 1PN.
  https://www.emis.de/journals/LRG/Articles/lrr-2014-2/
- Will, C. M. (2014). *Theory and Experiment in Gravitational
  Physics*. Cambridge University Press. Periastron precession
  `Δϖ = 6π GM/[a(1−e²)c²]`, Mercury 43″/century.
- Yoshida, H. (1990). "Construction of higher order symplectic
  integrators." *Phys. Lett. A* 150:262–268.
  https://doi.org/10.1016/0375-9601(90)90092-3
- Hairer, E., Lubich, C. & Wanner, G. (2006). *Geometric Numerical
  Integration*. Springer. Shadow Hamiltonian; why the `T+V` split
  is load-bearing.
- Leimkuhler, B. & Reich, S. (2005). *Simulating Hamiltonian
  Dynamics*. Cambridge University Press. Velocity-dependent forces,
  generalised Lagrangian / momentum definitions.
- OpenStax, *University Physics Volume 3*, Ch. 5 (Lorentz
  transformation, velocity transformation, length contraction,
  time dilation) and Ch. 27.3 (relativistic momentum `p = γ m v`).
  https://openstax.org/books/university-physics-volume-3
- Landau, L. D. & Lifshitz, E. M. *Mechanics* §12–13; *Field
  Theory* §41–43 (proper acceleration, `F = dp/dt`, `a_∥ ∝ γ⁻³`).
- Taylor, E. F. & Wheeler, J. A. (2000). *Spacetime Physics*.
  Freeman. Velocity addition, hyperbolic motion, Lorentz
  contraction / simultaneity for extended bodies.
