# Collision Detection: Speed-Invariant (CCD) Design for the Stellar Engine

**Status:** Research brief / design recommendation. No engine code yet.
**Scope:** Ship vs. bodies (and, as a by-product, body vs. body) at arbitrary
relative speed, in the f64 physics frame. Rendering/presentation (f32 local
frame) is out of scope except where it constrains inputs.
**Decision needed from implementer:** adopt §7's API sketch and the broad-phase
layout in §3. Nothing here depends on Bevy.

## 0. Recommendation (TL;DR)

1. **Narrow phase:** one function, `time_of_impact`, solving the relative-motion
   quadratic in the *substep parameter* `s ∈ [0,1]` with the cancellation-safe
   `q`-form. Exact for constant-velocity (straight-segment) motion; therefore
   speed-invariant — no terminal velocity, no tunneling, at any `v < ∞`.
2. **Broad phase:** ship-centric uniform spatial hash rebuilt each physics
   substep (cheap at N≈2250), queried by voxel-traversing the ship's swept
   segment (Amanatides–Woo DDA), then swept-AABB reject, then a relative
   closest-approach prefilter. Bodies larger than ~¼ cell go on a short
   `large_bodies` list tested unconditionally. No all-pairs broad phase in v1.
3. **Substepping:** per physics substep, find the *earliest* TOI over all
   candidates, advance the whole system to that TOI, fire an impact event with
   a policy hook (destroy / bounce / stop / ignore), then re-query the remainder
   of the substep. A single linear min-scan suffices for one ship; the event-queue
   generalisation for multiple ships is sketched in §4.3.
4. **Relativity (future):** the quadratic itself is frame-agnostic — it is exact
   for straight-line motion in *any* inertial frame. What changes near `c` is
   (a) spheres become Lorentz-contracted ellipsoids, (b) "the same instant"
   becomes frame-dependent, and (c) relative velocity needs Einstein addition.
   The seam is: compute the relative state in one chosen frame, then call the
   same solver. Conservative uncontracted-sphere testing already never tunnels;
   refinement is future work (§5).

---

## 1. Narrow phase: exact TOI for two moving spheres

### 1.1 Setup

Over one physics substep of length `h`, body `A` (ship) and body `B` move on
straight segments (the chord of the Yoshida-integrated arc; see §4.1). Define
the **relative state** in the barycentric f64 frame, computed once by the caller:

```
d0 = p_A(0) - p_B(0)          // f64 vector, at substep start
Δ  = (v_A - v_B) * h          // relative displacement over the substep
R  = r_A + r_B                // sum of collision radii
d(s) = d0 + s·Δ,   s ∈ [0, 1] // relative position at parameter s
```

Collision ⇔ `|d(s)| = R` for some `s ∈ [0,1]` (touching counts as contact).
Squaring:

```
a·s² + b·s + c = 0
a = Δ·Δ
b = 2·(d0·Δ)
c = d0·d0 - R²
```

This is the standard "time of impact via quadratic in relative position"
derivation (Ericson, *Real-Time Collision Detection*, ch. 5; the same
construction underlies all sphere-sphere CCD). Parameterising by `s` instead
of time `t` keeps coefficients scene-scale (`a` is a squared length, not
`v² ~ 10¹⁷`), keeps the validity test trivial (`0 ≤ s ≤ 1`), and makes the
answer independent of `h`. If `t` is needed, `t = s·h`.

### 1.2 Algorithm

```
fn time_of_impact(d0, Δ, R) -> Option<Hit>   // Hit { s, normal, rel_disp_at_hit }
    if !(finite) { debug_assert / return None }          // §1.4
    if a == 0 {                                          // no relative motion
        return if c <= 0 { Some(Hit{ s: 0 }) } else { None }
    }
    if c <= 0 { return Some(Hit{ s: 0 }) }               // already overlapping at s=0
    if b >= 0 { return None }                            // receding: |d| increasing
                                                         // from a non-overlap, so no root in (0,1]
    disc = b*b - 4*a*c
    if disc < 0 {
        if disc >= -tol * b*b { disc = 0 }               // grazing, lost to rounding
        else { return None }
    }
    // Cancellation-safe roots (Numerical Recipes q-form).
    q = -0.5 * (b - sqrt(disc))      // b < 0 here, so |q| is the large root's numerator
    s = c / q                        // smaller root = entry time
    if s < 0.0 || s > 1.0 { return None }
    normal = (d0 + s*Δ) / |d0 + s*Δ| // unit, pointing from B to A at contact
    Some(Hit { s, normal })
```

Order matters: the `c ≤ 0` and `b ≥ 0` early-outs are exact (see §1.3) and
avoid the `sqrt` on the overwhelmingly common miss. The `b ≥ 0` test is also
the cheap "closest approach is at `s = 0`" reject used as a broad-phase
prefilter (§3.3).

### 1.3 Degenerate / edge cases (verified)

| Case | Condition | Result |
|---|---|---|
| Already overlapping / containing | `c ≤ 0` (`\|d0\| ≤ R`, incl. centre containment) | Hit at `s = 0`, regardless of approach direction. **Do not** return the exit root. Previous response left penetration, or spawn inside a body — engine policy decides (§4.2). |
| No relative motion | `a == 0` | Hit at `s = 0` iff `c ≤ 0`, else none. |
| Separating after passing | `disc ≥ 0`, both roots `< 0` | None. (With `c > 0` the roots have the same sign, so this is exactly `b ≥ 0`.) |
| Receding from non-overlap | `b ≥ 0`, `c > 0` | None — closest approach is `s = 0`. Exact early-out. |
| Grazing (tangent) | `disc == 0` | Hit at `s_vertex = −b/(2a)`, if in `[0,1]`. One root, zero penetration depth; normal is well-defined. |
| Miss after closest approach | `disc < 0` | None. Closest approach `\|d\|_min = sqrt(c − b²/(4a)) > R`. |
| Hit after substep | smaller root `> 1` | None *for this substep*. Next substep sees it. Correct — do not clamp. |
| Hit exactly at substep end | `s == 1` | Hit. The next substep starts in contact (`c ≤ 0`) and re-reports at `s = 0` unless the response separated the bodies — policy must handle (e.g. record `last_impact_body` and suppress re-fire for one substep, or push apart on response). See §4.2. |
| Zero radius (point) | `R = 0` | Works unchanged (`c = \|d0\|²`); `d0 == 0` ⇒ hit at 0. |
| Infinite / NaN inputs | non-finite `d0` or `Δ` | Debug-assert; in release return `None` rather than poison the event loop. |

**Worked examples (checked numerically, f64):**

- Head-on at 0.9c: `d0 = (1000, 0, 0) m`, `Δ = (−0.9c·h, 0, 0)`, `R = 20 m`
  (ship 10 m + body 10 m). Contact after 980 m at 0.9c:
  `t* = 980 / 0.9c = 3.6321423699354e-06 s` — matches the quadratic to f64
  rounding. Note `h` cancels: `s* = 980/1000` for any `h`.
- Grazing: `d0 = (1000, 20, 0)`, same `Δ`, `R = 20` ⇒ discriminant exactly
  `0`, `s*` at closest approach. Perturb `d0.y` by +1 mm ⇒ clean miss.
- Separating: `Δ` flipped sign ⇒ `b > 0` early-out; discriminant is *positive*
  but both roots negative — a solver that only checks `disc ≥ 0` tunnels
  *backwards* in time. The `b ≥ 0` / `s ∈ [0,1]` checks are load-bearing.

### 1.4 Precision notes (f64 physics frame)

- **Compute `d0` and `Δ` in the local (double-single) frame around the ship,
  not by subtracting barycentric absolutes in the hot loop.** At
  `\|p\| ~ 10¹² m`, f64 ulp is `1.2×10⁻⁴ m` — harmless for 20 m radii, but the
  *relative* error in `d0` grows as `ulp(\|p\|)/\|d0\|` when bodies are close
  together far from the origin. The local frame keeps `d0` at scene-local
  magnitude, where ulp is ~10⁻¹⁰ m. The solver itself takes only relative
  quantities, so this is a caller-side discipline, enforced by API design.
- **Use the `q`-form above, not `(-b − sqrt(disc)) / 2a`.** Near grazing or
  near-miss, `sqrt(disc) ≈ \|b\|` and the textbook form catastrophically
  cancels; `c/q` recovers the small root to full relative precision.
- **Grazing clamp tolerance:** treat `disc ∈ [−tol·b², 0)` as grazing
  (`disc := 0`), with `tol ≈ 1e-12`. This only converts rounding-level misses
  into a touch at closest approach — a conservative (no-tunnel) bias, never a
  missed real hit. Anything below `−tol·b²` is a genuine miss.
- **No sqrt on the miss path** when possible: `b ≥ 0` rejects first; the
  broad-phase closest-approach prefilter (§3.3) rejects most remaining pairs
  with one division-free comparison.
- `|d0 + s·Δ|` for the normal can underflow only if `R == 0` and `d0 == 0`
  (exact centre hit) — return an arbitrary axis normal there; contact point
  is the shared centre regardless.
- f32 is never used in this path. Presentation code receives only the final
  contact point/normal, converted through the local-frame origin as usual.

### 1.5 What this is not

- Not an iterative / conservative-advancement solver. Those (Snyder 1992
  interval root-finding; Wang et al. 2021) are needed for non-spherical,
  curved, or mesh geometry. For spheres with linear motion the quadratic is
  *exact*, so iteration buys nothing and risks false negatives — the failure
  mode Wang et al. document for approximate CCD.
- Not a penetration-depth solver. At the reported TOI penetration is zero by
  construction. Deep-overlap recovery (ship spawned inside a planet) is a
  policy problem, not a TOI problem.

---

## 2. Assumptions and invariants

- **Motion within a substep is a straight segment.** Gravity is integrated
  with Yoshida leapfrog (§4.1); collision tests the chord between integrated
  endpoints. The quadratic is exact for the chord, approximate for the true
  arc by `O(h²·a)` — bounded by the integrator's own accuracy criterion.
- **All bodies are spheres for collision purposes**, with a single
  `collision_radius` (visual mesh extent is irrelevant). The ship included.
- **One ship in v1.** The broad phase is ship-centric and the substep loop
  (§4) is a min-scan. Multi-ship needs the event-queue generalisation
  sketched in §4.3; the narrow phase does not change.
- **Physics in f64, barycentric state, local-frame relative quantities**
  for collision (§1.4). Presentation converts through the frame origin and
  never feeds f32 back into physics.
- **"Never tunnel" is the hard requirement; "exactly when" is the target.**
  Conservative biases (grazing clamp, uncontracted radii in §5) are allowed
  only when they can produce an early contact, never a missed one.

---

## 3. Broad phase: sparse scene, ship-centric

Scene: ~250 gravitating bodies + ~2000 visual debris (N ≈ 2250 collision
candidates), most bodies far apart; collisions rare. Only the ship needs an
"hit anything this substep" answer. Body–body swept testing is **deferred**
(see §3.5); bodies move at km/s, so per-substep displacement is metres–km
and discrete + margin checks suffice for v1.

### 3.1 Recommended structure: uniform hash + segment traversal

```
SpatialHash { cell_size: f64,           // see §3.2
              cells: HashMap<CellKey, SmallVec<u32>>,  // body ids by cell
              large_bodies: Vec<u32> }                  // r > cell_size/4
```

- **Insert** each body once per substep, into every cell overlapped by its
  bounding sphere (`floor((p ± r)/cell)` ranges; typically 1 cell when
  `cell ≥ 2r`, up to 8 at corners). Rebuild from scratch each substep:
  2250 inserts is ~µs-scale against the O(N²) gravity step (~2.5M pairs)
  and avoids all incremental bookkeeping / stale-cell bugs.
- **Query (ship only):** traverse the cells intersected by the ship's swept
  segment (start → end, Amanatides–Woo voxel DDA), inflating the segment by
  `r_ship + max_small_radius`. For each body id found (plus every
  `large_bodies` entry), run §3.3–§3.4. De-duplicate with a per-query
  generation stamp array — a body in two visited cells must be TOI-tested
  once.
- **Zero allocation per query:** scratch buffers (visited stamps, candidate
  list) allocated once, reused across substeps.

### 3.2 Cell-size rule

```
cell_size = 1024 km  (tune as a named constant; see below)
large_body_threshold = cell_size / 4 = 256 km
```

Rules that produced this number:

1. `cell_size` should be **≥ 2× the largest "small" body radius** so a normal
   body occupies 1 cell (2–8 at corners) and insertion stays O(1). Pocket
   planets run ~30–600 km radius; the top few exceed 256 km and belong in
   `large_bodies` (stars ~7000 km radius would occupy ~15³ cells if hashed —
   never hash them).
2. `cell_size` should be **≫ ship displacement per substep is NOT required** —
   traversal, not cell count, pays for long segments. At 0.9c and `h = 1/60 s`
   the ship moves ~5.0×10⁶ m (5,000 km), i.e. ~5 cells at 1024 km. A 1/600 s
   substep is ~0.5 cell. Traversal cost stays tens of cells, not thousands,
   *because* the DDA walks the segment rather than hashing the whole swept
   AABB (which would be the same length but would need the same walk anyway).
3. If the small-body population grows past ~10⁴, re-derive: `cell_size ≈
   8 × r_99(small bodies)` keeps ~1–4 bodies per occupied cell. Below that,
   traversal dominates; above it, per-cell candidate counts dominate.

### 3.3 Swept-AABB pruning (necessary, not sufficient)

Per candidate pair, build both swept AABBs — `min/max(start, end) ± r` — and
require overlap on **all three axes**. This is conservative: the segment's
AABB contains the swept sphere, so a true hit always passes; many pairs that
pass are not hits. It is the classic cheap reject in the broad→narrow funnel
and costs ~12 comparisons. Note the ship's swept AABB at relativistic speed
is a *thin slab* (2·r_ship laterally, ~5,000 km longitudinally): overlap
still requires the other body to lie within `r_ship + r_B` of the flight
path laterally, so the test stays discriminating even at 0.9c.

Then a **relative closest-approach prefilter** before the quadratic:

```
s* = clamp( -(d0·Δ) / (Δ·Δ), 0, 1 )
if |d0 + s*·Δ| > R  →  miss   (exact: this is the true minimum distance)
```

If this passes, call the §1.2 quadratic for the entry time. (The prefilter
and the quadratic are the same maths at different cost: prefilter = "does it
ever get close", quadratic = "when does it touch". The prefilter saves the
`sqrt` on near-misses.)

### 3.4 Expected candidate counts

Estimates for the pocket system as specified (sparse, ~10⁶–10⁷ km extent):

| Stage | Typical | Belt / dense crossing | Worst plausible |
|---|---|---|---|
| Bodies in traversed cells + `large_bodies` | 2–6 | 20–60 | ~200 (ship threading a belt) |
| Surviving swept-AABB | 0–2 | 3–10 | ~40 |
| Surviving closest-approach (→ TOI) | 0–1 | 1–5 | ~10 |

Even the worst row is ~10 quadratic solves — negligible. The dominant cost
is the hash rebuild, which is dwarfed by gravity. **If these estimates prove
wrong in profiling, the fallback is not a fancier structure but the
O(N) prefilter** (§3.5) — at N=2250 it costs less than the grid rebuild.

### 3.5 Fallbacks and deferred work

- **O(N) closest-approach prefilter over all 2250 bodies** is a legitimate
  v1 alternative: ~15 flops/body ≈ 34k flops ≈ a few µs per substep, no hash,
  no cell tuning, trivially correct. Recommend implementing the grid as
  primary (it future-proofs to 10⁵ debris and is still simpler than SAP
  bookkeeping) but keeping the O(N) path as a `#[cfg(test)]` oracle and
  debug toggle. Sweep-and-prune (sort interval endpoints, exploit temporal
  coherence with insertion sort) is the right structure for *all-pairs*
  body–body work, not for a single ship query — it is deferred with that
  work.
- **Body–body CCD:** out of scope for v1. Bodies move slowly relative to
  substeps; discrete overlap test + a small safety margin (or the same
  `time_of_impact` call when swept AABBs overlap, once all-pairs broad phase
  exists) covers it. Planets colliding at km/s will not tunnel through a
  60–600 Hz substep (displacement ≪ radii).
- Visual debris with `collision_radius == 0` is never inserted — visual
  only. Debris with a radius is inserted exactly like any other body; no
  special-casing needed.

---

## 4. Substepping interaction

### 4.1 Where the straight line comes from

The integrator (Yoshida 4th-order composition of leapfrog, f64) advances
state from `t` to `t+h`. Collision uses the **chord** between the two
integrated endpoints. The chord deviates from the true curved arc by
`O(h²·a)`; this is the same order as the integrator's per-step error, so
requiring `h` small enough for energy accuracy already bounds the chord
error to well under a body radius. Do not subdivide the chord for collision
unless the integrator criterion is loosened — the two are coupled.

### 4.2 The substep loop (single ship, v1)

```
for each physics substep h:
    integrate all bodies: state0 -> state1           // Yoshida
    build broad phase from state0 positions          // §3.1
    loop (max 4 impacts per substep):
        candidates = query(ship segment state0 -> state1)
        earliest = min over candidates of time_of_impact   // §1.2
        if no hit: break
        advance ALL bodies to t* = state0 + s*·(state1-state0)   // chord, or
                                                              // partial re-integrate
        fire ImpactEvent { body, s, point, normal, rel_vel }
        policy(ImpactEvent) -> Continue | StopShip | DestroyShip | ...
        if ship removed / stopped: discard remainder of substep; break
        re-query remainder: segment t* -> state1, ship state updated by policy
    commit final states
```

- **Advance-to-TOI by chord interpolation** is the v1 choice (O(N), no extra
  integrator calls). Re-integrating with `dt = t*` is strictly more accurate
  for the *other* bodies' gravity during the partial step; switch if
  testing shows chord error matters (it should not at integrator-valid `h`).
- **Impact policy is engine policy, not physics.** The kernel returns the
  event; the game/demo decides: destroy ship, bounce with restitution,
  stop-and-respawn, dock, "ghost" (ignore, debug only). The brief mandates
  only: the event carries `point`, `normal`, `rel_vel` at TOI, and the
  *earliest* hit wins — later hits in the same substep are only considered
  after the response, against the updated state.
- **Re-fire suppression:** a hit at exactly `s = 1` followed by the next
  substep's `c ≤ 0` report is the same physical contact. Suppress with a
  one-substep "just impacted body id" stamp, or have every response move the
  ship out of contact (bounce / push-out). Pick one; document in code.
- **Max-impacts cap (4):** prevents pathological loops (ship wedged between
  two bodies). On cap exhaustion, stop the ship and flag a debug event —
  never loop forever inside a substep.

### 4.3 Multi-ship generalisation (future, design note only)

With several moving ships, "min over candidates" becomes an **event queue**:
push every candidate `(t*, ship, body)` found in a broad-phase sweep, pop
the earliest, apply the response, then *invalidate* all queued events that
involve the changed ship (generation stamp per ship) and re-query that ship
for the remainder. This is the standard CCD event-driven pattern. The v1
linear scan is the degenerate `queue of length ≤ 1 ship` case and needs no
restructure — only the candidate collection changes from "scan" to "push".

---

## 5. Relativistic extension notes (future work — do not over-engineer now)

The Newtonian solver is exact for straight-line motion in any single
inertial frame. Relativistic correctness fails at the *inputs*, not the
quadratic. Extension points, in order of when they bite:

1. **Lorentz-contracted shapes.** A sphere of rest radius `r` is an oblate
   spheroid in any frame where it moves: semi-axis `r/γ` along the motion,
   `r` transverse (`γ = 1/√(1−β²)`; e.g. `γ ≈ 2.29` at 0.9c). Both ship and
   body are ellipsoids in the barycentric frame. Ellipsoid–sphere CCD has no
   closed-form quadratic; it needs conservative advancement / interval root
   finding (Snyder 1992; Wang et al. 2021). **Conservative bridge:** keep
   testing uncontracted spheres (radius `r`, never `r/γ`). This can never
   tunnel — it only reports contact up to a factor `γ` early along the
   motion axis. Acceptable for v1's "never tunnel" requirement; refine with
   an ellipsoid solver only if early contact becomes a gameplay problem.
2. **Simultaneity.** `d0` assumes both positions at the same barycentric
   time. In the ship frame, a body `Δx` away is seen at a time offset
   `~γ·v·Δx/c²` (relativity of simultaneity). For `Δx ~ 10³ m` at 0.9c that
   is ~3 µs — position error ~800 m at 0.9c, i.e. larger than a ship radius.
   A proper treatment computes the TOI as a spacetime event: transform both
   states into one frame (e.g. the target's rest frame, where the target is
   a true sphere and the ship is the ellipsoid), then solve there. The
   quadratic's *signature* survives; its inputs become Lorentz-transformed.
   Flagged, not implemented.
3. **Relative velocity.** `v_A − v_B` is Galilean addition. Einstein
   addition differs by `O(v_A·v_B/c²)`: for km/s planets this is ~10⁻⁷
   relative — irrelevant now; for two relativistic ships it is not. The
   extension point is a single `relative_velocity()` helper used only by the
   collision query, so swapping in a boost costs one function.
4. **Curved trajectories.** At `v → c`, gravity is not Newtonian and the
   chord-per-substep approximation degrades; `h` must be chosen by deflection
   per substep, not wall-clock dt. Out of scope until relativistic dynamics
   land; the chord/TOI structure does not change.

**Rule for v1:** ship speed is unbounded in the *kinematic* sense (no speed
limit, no tunneling at any `v`), gravity remains Newtonian. That is a
documented approximation, not a hidden one — see `docs/` policy in PLAN.md.

---

## 6. Test plan

Physics tests first (PLAN.md ground rule 5). All in the pure-Rust physics
kernel, no Bevy dependency.

**Unit tests (narrow phase, hand-computed expectations):**

- Head-on at 0.9c: `d0=(1000,0,0)`, `R=20` ⇒ `s*·h = 980/0.9c`
  (`3.6321423699354e-06 s` for any `h`); contact point on the line of centres.
- Head-on at 0.999c and at 10⁻⁹c: same geometry ⇒ same `s*`. Speed-invariance
  is the point of the test.
- Grazing: impact parameter exactly `R` ⇒ `disc == 0`, hit at closest
  approach; impact parameter `R + 1 mm` ⇒ miss; `R − 1 mm` ⇒ hit.
- Separating (both roots negative) ⇒ `None`; receding from non-overlap ⇒
  `None` via early-out.
- Containment: `\|d0\| < R` with `v` pointing out ⇒ hit at `s = 0` (not the
  exit root); `d0 == 0` ⇒ hit at 0.
- Zero relative velocity: overlapping ⇒ 0; separated ⇒ `None`.
- Substep boundary: root at `s = 1 + 1e-9` ⇒ `None`; at `s = 1` ⇒ hit.
- Normal direction: contact normal = unit `d(s*)`, pointing from target to
  ship, verified for off-axis approaches.
- Frame invariance: shift both positions by `(10¹², −3×10¹¹, 7×10¹⁰) m` and
  rotate the geometry by a random orthogonal matrix ⇒ identical `s*` (to
  ~1e-12 relative) and rotated normal. Catches absolute-position subtraction
  bugs (§1.4).

**Randomised brute-force comparison:**

- Generate `10⁵` random pairs (`\|d0\|` up to 10⁶ m, `\|Δ\|` up to 10⁹ m,
  `R` up to 10⁵ m, random directions). Dense-sample the segment at
  `2×10⁴` points: assert (a) if any sample penetrates, `time_of_impact`
  returns a hit with `s* ≤ s_first_sample + sampling_step`; (b) if it
  returns a hit, no sample before `s* − step` penetrates; (c) never a hit
  with `s*` outside `[0,1]`, never NaN. This is the anti-tunneling oracle:
  it catches sign errors, root-selection errors, and tolerance bugs that
  hand cases miss.
- Property: `time_of_impact` is symmetric under swapping A/B with
  `d0 → −d0`, `Δ → −Δ`, `R` unchanged ⇒ same `s*`, negated normal.

**Broad-phase tests:**

- Ship segment crossing a belt: every body whose swept sphere intersects the
  ship's swept sphere is in the candidate set (checked against the O(N)
  oracle, not against hand lists).
- Large-body list: a star (r > threshold) is tested on every substep even
  when its cell is never traversed.
- Dedup: body inserted in 8 corner cells ⇒ TOI tested exactly once.
- Segment spanning >100 cells at 0.9c ⇒ traversal returns the same set as
  the O(N) oracle.

**Integration test:**

- Ship aimed at a stationary planet at 0.9c, substep `h = 1/60 s`
  (displacement 5×10⁶ m ≫ planet diameter): impact fires at the correct
  substep, `s*` matches the analytic value, ship never ends a substep inside
  the planet. This is the regression test for the original requirement.

---

## 7. Performance budget and API sketch

### 7.1 Budget (per physics frame at 60 Hz, N ≈ 2250)

| Component | Budget | Expected |
|---|---|---|
| Broad-phase rebuild (2250 inserts) | < 100 µs | ~10–30 µs |
| Ship query (traversal + swept-AABB + prefilter) | < 20 µs | < 5 µs |
| Narrow phase | < 1 µs per candidate | ~20–50 ns per solve |
| Total collision | < 0.5 ms | < 0.1 ms |

Collision should be a rounding error next to the O(N²) gravity force
(~2.5M pair evaluations). If profiling disagrees, the broad phase is wrong
— not the quadratic. Zero allocations per substep; f64 throughout the
kernel; no Bevy types in `physics::collision`.

### 7.2 API sketch (pure Rust, Bevy-free)

```rust
pub struct SphereState { pub pos: DVec3, pub vel: DVec3, pub radius: f64 }
    // DVec3 = f64 vector; positions in the local frame (§1.4)

pub struct Hit { pub s: f64, pub normal: DVec3, pub point: DVec3 } // point in A frame
pub fn time_of_impact(d0: DVec3, delta: DVec3, r_sum: f64) -> Option<Hit>;

pub struct BroadPhase { /* §3.1 */ }
impl BroadPhase {
    pub fn rebuild(&mut self, bodies: &[SphereState]);
    pub fn query_segment(&mut self, from: DVec3, to: DVec3, r_ship: f64,
                         out: &mut Vec<u32>);   // candidate ids, deduped
}

pub enum ImpactPolicy { DestroyShip, Bounce { restitution: f64 }, Stop, Ignore }
pub struct ImpactEvent { pub body: u32, pub hit: Hit, pub rel_vel: DVec3 }
pub fn step_ship_collision(...) -> Vec<ImpactEvent>;  // §4.2 loop
```

`time_of_impact` takes relative quantities only — this is the seam where a
future Lorentz boost (§5) is inserted without touching the solver.

---

## References

- Christer Ericson, *Real-Time Collision Detection*, Morgan Kaufmann, 2004
  — broad/narrow-phase funnel, swept-volume tests, sphere–sphere CCD via the
  relative-motion quadratic. (Print book; cited from the standard edition.)
- Baraff, D., Ph.D. thesis, Columbia University, 1992 — origin of
  "sort and sweep" (sweep and prune), as referenced by the sweep-and-prune
  article below.
- Cohen, J. D. et al., "I-COLLIDE: an interactive collision detection
  system", *Proc. SIGGRAPH 1995* — sweep and prune as used in practice,
  as referenced by the sweep-and-prune article below.
- Snyder, B., "Interval methods for root-finding with applications to
  collision detection", *Proc. SIGGRAPH 1992* — conservative interval root
  finding; cited via Wang et al. (below), which builds on it.
- Wang, B. et al., "A Large-Scale Benchmark and an Inclusion-Based Algorithm
  for Continuous Collision Detection", *ACM Trans. Graph.* 40(5), 2021.
  arXiv:2009.13349 — why approximate CCD produces false negatives (tunneling)
  and why exact sphere–sphere solves are preferable where available.
  https://arxiv.org/abs/2009.13349
- Wikipedia, "Collision detection" (broad/narrow phase, CCD, temporal
  coherence) — https://en.wikipedia.org/wiki/Collision_detection
- Wikipedia, "Sweep and prune" — https://en.wikipedia.org/wiki/Sweep_and_prune
- Wikipedia, "Bounding volume hierarchy" — https://en.wikipedia.org/wiki/Bounding_volume_hierarchy
- Wikipedia, "Lorentz transformation" / "Length contraction" —
  https://en.wikipedia.org/wiki/Lorentz_transformation ,
  https://en.wikipedia.org/wiki/Length_contraction
- Embree (Intel), BVH/ray-tracing library — reference implementation for
  BVH traversal practice (not used for sphere CCD):
  https://github.com/embree/embree
- Amanatides, A. & Woo, A., "A Fast Voxel Traversal Algorithm for Ray Tracing",
  *Graphics Gems*, 1992 — DDA segment/cell traversal used in §3.1. (Print
  collection; widely mirrored — search the title.)
