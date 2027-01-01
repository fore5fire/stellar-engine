# Collider Shapes: Capsule, OBB, Convex Hull and Triangle Mesh for v0.3+

**Status:** Research brief / design specification. No engine code.
**Predecessor:** `docs/research/collision.md` (§1 sphere TOI, §3 broad phase,
§7 API sketch) and its implementation in
`crates/stellar-physics/src/collision.rs`.
**Scope:** Ship vs. bodies (stations, ships, hulls, meshes) at arbitrary
relative speed in the f64 physics frame, over one physics substep.
**Decision needed from implementer:** adopt the `Collider` enum and the
dispatch layer in §2/§3. The existing sphere path is *not* rewritten.

## 0. Recommendation (TL;DR)

1. **Keep `time_of_impact(d0, delta, radius_sum)` exactly as-is.** It is the
   seam. Add a dispatching `time_of_impact_colliders(a, b)` *above* it that
   routes sphere–sphere pairs to the existing quadratic and every other
   pair to a shape-specific solver. No change to its algorithm, signature,
   tests, or performance.
2. **One closed `enum Collider`, not a trait.** `Sphere` / `Capsule` /
   `Obb` are cheap value variants; `Convex` / `Mesh` hold
   `Arc<...>` handles to pre-built geometry. The enum is exhaustive, so a
   new pair cannot silently fall through; dispatch is a single `match`,
   inlinable, no `dyn` / vtable / heap allocation in the hot path.
   A `support(dir)` function is an *internal* detail of the GJK oracle,
   not the public abstraction.
3. **One generic engine for everything without a closed form:**
   *conservative advancement (CA)* — step `s` forward by
   `(distance − r) / speed_bound`, where `distance` comes from an exact
   distance oracle (segment–segment, clamp, GJK, segment–triangle).
   CA is speed-invariant and never tunnels *provided* the speed bound is
   a true Lipschitz bound on the distance function. It covers
   capsule–capsule, sphere–OBB, capsule–OBB, convex–anything, and
   rotating shapes. The only exact non-quadratic solver is
   **swept SAT for OBB–OBB** (§4.3), which is cheap enough to be worth
   doing exactly.
4. **Meshes are targets, not peers, in v0.3.** A triangle mesh is
   non-convex, so no single support function / GJK query applies. Ship
   (sphere/capsule) vs. mesh uses a static BVH + segment traversal.
   Convex–mesh and mesh–mesh are deferred, with a conservative
   bounding-hull fallback so nothing tunnels while they are deferred.
5. **Broad phase barely changes.** Insert by swept AABB (bounding sphere
   as the degenerate case), keep the DDA, keep the bounding-sphere
   closest-approach prefilter as a universal reject. Only the *query
   input* changes: a `ColliderState` instead of `(pos, vel, radius)`.

## 1. Invariants inherited from `collision.md`

These are load-bearing and every solver below must preserve them:

- **Chord model.** Within a substep, motion is a straight segment.
  State is a relative `d0` (at `s = 0`) and relative displacement
  `delta` over the substep; TOI is a parameter `s ∈ [0, 1]`. The
  answer is independent of `h` and of speed: `|delta| → ∞` does not
  change correctness, only the number of CA steps (and, for GJK, the
  risk of iteration-cap fallback).
- **Relative, local-frame inputs.** Callers compute `d0` / `delta`
  relative to the ship. Solvers never see barycentric absolutes
  (§1.4 of the brief, ulp argument). All geometry is f64.
- **Earliest hit wins; overlap at `s = 0` reports `s = 0`.** Never
  return the exit root. Never clamp a root `> 1` into the substep.
- **Conservative bias only.** A solver may report *early* contact
  (bounding sphere, bounding hull, iteration-cap fallback); it must
  never miss a real contact.
- **Non-finite inputs return `None`**, never NaN-poison the loop.
- **Rotation is new.** `Body` today has no orientation or angular
  velocity. Analytic solvers in §4 assume orientation *frozen at
  `s = 0`* (the chord-orientation approximation). Any non-zero
  `delta_rotation` routes the pair to the CA generic path with an
  angular speed term in the bound (§3.3), or the caller subdivides
  the substep until the angular change is below a threshold. This is
  stated per-solver below rather than hidden in a footnote.

## 2. Recommended abstraction

```rust
// --- geometry (local frame, f64, SI) ---------------------------------
pub enum Collider {
    /// The v0.1/v0.2 path. `radius` is the only parameter.
    Sphere   { radius: f64 },
    /// Spine along local +Y, from -half_length to +half_length,
    /// radius `radius` about the spine. Degenerate half_length == 0
    /// must be equivalent to Sphere (test this).
    Capsule  { half_length: f64, radius: f64 },
    /// Centre at `Motion::origin`, axes = columns of `Motion::rotation`,
    /// half-extents along those axes. All > 0.
    Obb      { half_extents: Vec3d },
    /// Convex hull of `vertices` (local frame, pre-built, immutable).
    /// `Arc` because a hull is 10s–100s of vertices and is shared.
    Convex   { hull: Arc<ConvexHull> },
    /// Non-convex triangle mesh with a pre-built static BVH.
    Mesh     { mesh: Arc<TriangleMesh> },
}

// --- motion over one substep ------------------------------------------
pub struct Motion {
    pub origin: Vec3d,          // at s = 0, local frame
    pub rotation: Mat3d,        // orthonormal, at s = 0
    pub delta: Vec3d,           // origin(s=1) - origin(s=0)
    pub delta_rotation: RotVec, // zero in v0.3.0; non-zero => CA path
}

pub struct ColliderState {
    pub motion: Motion,
    pub collider: Collider,
}

// --- result -----------------------------------------------------------
// `Hit` (s, normal, rel_disp_at_hit) is UNCHANGED and stays sphere-only.
// New pairs return this; sphere-sphere is adapted from `Hit`.
pub struct ColliderHit {
    pub s: f64,
    pub normal: Vec3d,       // unit, from B toward A at contact
    pub point: Vec3d,        // contact point in the caller's local frame
    pub point_a: Vec3d,      // witness point on A
    pub point_b: Vec3d,      // witness point on B
}

pub fn time_of_impact(d0: Vec3d, delta: Vec3d, radius_sum: f64)
    -> Option<Hit>;                                  // EXISTING, untouched

pub fn time_of_impact_colliders(a: &ColliderState, b: &ColliderState)
    -> Option<ColliderHit>;                          // NEW dispatch seam
```

Design notes:

- **Why not a trait?** A `Collider` trait with `toi(&self, other, …)`
  forces `dyn` dispatch (objects differ in size: a `Sphere` is one
  `f64`, a `Mesh` is a BVH), prevents exhaustiveness checking on the
  pair table, and still needs a bounds/AABB method for the broad phase
  anyway. The enum gives all three for free. The one place a trait
  *is* right is inside the GJK oracle (`fn support(&self, dir) ->
  Vec3d`), where the concrete type is closed over a few shapes.
- **Migration shim.** `Body` has no collider field yet. Add
  `Collider::from_body(&Body) -> Collider` returning
  `Sphere { radius: body.radius }` as the default, and carry real
  colliders in a side table keyed by `BodyId` until `Body` grows an
  orientation field. Existing callers and tests keep compiling
  unchanged; `earliest_impact` gains a lookup, not a rewrite.
- **Validation at construction.** `radius >= 0`, `half_extents > 0`,
  hull non-empty and strictly convex (QuickHull output), mesh indexed
  and watertight-or-flagged. A zero-radius / degenerate collider is
  visual-only and never inserted (preserves §3.5 of the brief).
- **Every variant must answer three queries** (used by the broad
  phase and the CA oracles): `bounding_sphere(motion) -> (Vec3d, f64)`,
  `aabb(motion, s) -> Aabb`, and `support(motion, s, dir) -> Vec3d`
  (convex shapes only; `Sphere`/`Capsule`/`Obb` have closed-form
  supports too, which is what makes them GJK-compatible).

### 2.1 Pair dispatch table

Symmetric: `toi(a, b)` swaps `d0 → −d0`, `delta → −delta`, negates
the normal, exactly as in the existing sphere symmetry test.

| Pair | Solver | § |
|---|---|---|
| Sphere–Sphere | existing quadratic | §4.1 |
| Sphere–Capsule | CA + segment–point distance (or endpoint spheres + spine segment) | §4.2 |
| Capsule–Capsule | CA + segment–segment distance | §4.2 |
| Sphere–OBB | CA + clamp distance | §4.3 |
| Capsule–OBB | CA + segment–AABB distance (in OBB frame) | §4.3 |
| OBB–OBB | **exact swept SAT, 15 axes** | §4.3 |
| Convex–any convex / Sphere / Capsule / OBB | CA + GJK distance | §4.4 |
| Sphere / Capsule–Mesh | BVH segment traversal + per-triangle CA | §4.5 |
| OBB / Convex–Mesh, Mesh–Mesh | **deferred** → bounding-hull conservative hit | §4.5 |

## 3. The generic engine: conservative advancement

CA (Snyder 1992; Mirtich 1998; Tang et al. 2009) needs only a
*separation oracle*: a function `dist(s) -> (distance, witness_a,
witness_b)` exact at the queried `s` for the two shapes in their
positions at `s`, with `distance` already net of radii (i.e.
`dist = gap between surfaces`, `<= 0` means contact/overlap).

```
s = 0;  if dist(0) <= 0: return Hit { s: 0, ... }
loop:
    (d, wa, wb) = dist(s)
    if d <= tol:                      // contact bracket [s_prev, s]
        return bisect(dist, s_prev, s)  // first root in bracket
    ds = d / speed_bound              // Lipschitz: |dist(s+ds)-dist(s)| <= speed_bound*ds
    if s + ds > 1: return None        // provably no contact in remainder
    s_prev, s = s, min(1, s + ds)
    if steps > CAP (64): return bounding-sphere conservative hit  // §3.3
```

- **Speed bound (translation only).** Every point of `A` moves by
  `delta_a * s`, every point of `B` by `delta_b * s`, so the surface
  gap is Lipschitz with constant `speed_bound = |delta_a - delta_b|`.
  This is why CA is speed-invariant: a 0.9c approach takes the same
  number of steps as a 1 m/s approach *at the same geometry*.
- **Speed bound with rotation.** Add the worst-case surface speed
  from angular motion: `speed_bound += |omega_a| * r_bound_a +
  |omega_b| * r_bound_b`, with `r_bound` the bounding-sphere radius
  of each shape. Conservative (over-estimates surface speed), which
  only costs extra steps.
- **Bisection refinement.** The CA step guarantees `dist > 0`
  throughout `[s_prev, s_prev + ds)` (by the Lipschitz bound), so the
  first root lies in the bracket `[s_prev, s]` and bisection on
  `dist` converges to it from the left. 40 iterations is overkill;
  stop when `dist <= tol` or bracket width `< 1e-9` in `s`.
  Normal = `normalize(witness_a - witness_b)` at the root.
- **Iteration cap is a safety net, not an optimisation.** Hitting
  the cap means the oracle is pathological (grazing hull face, near-
  parallel segments). Fall back to the *bounding-sphere* TOI of the
  two shapes (already exact, §4.1): it reports contact no later
  than the true hit, so the "never tunnel" invariant survives, at
  the price of an early event. Count cap hits in debug builds; a
  non-zero rate in tests means the oracle or bound is wrong.

Every non-analytic solver in §4 is just a different `dist(s)` plugged
into this loop. Implement CA once, test it against the sphere oracle
(where the answer is known exactly), then trust the template.

## 4. Per-shape formulations

### 4.1 Sphere (unchanged)

`time_of_impact` solves `|d0 + s·Δ| = R` with the cancellation-safe
`q`-form (Ericson, *Real-Time Collision Detection*, ch. 5). The
dispatch fast path computes `d0` / `delta` from the two `Motion`s and
calls it verbatim. Cost: **~20–50 ns** per candidate, one `sqrt`
only on the hit path. This is the performance floor every other
shape is measured against, and the reason sphere–sphere must never
be routed through CA/GJK.

### 4.2 Capsule

A capsule is a segment (spine) swept by a sphere of radius `r`.
Collision of two capsules ⇔ distance between the two *spines*
falls to `r_A + r_B`. The spine of each shape is a segment moving
on straight lines (translation-only assumption), so the problem is
*swept segment–segment distance*.

- **Why not a quadratic?** Segment–segment closest points (Ericson
  §5.1.9) are piecewise defined: interior–interior, endpoint–
  interior, endpoint–endpoint regimes, with parameters that are
  rational functions of `s`. `dist(s)²` is piecewise quadratic but
  the regime changes at `s` values that themselves need solving.
  An analytic feature enumeration is possible and published, but it
  is fragile at regime boundaries; CA gets exactness from the
  oracle instead.
- **Oracle:** Ericson §5.1.9 clamped closest-points-of-two-segments,
  `dist = |c_A(s) - c_B(s)| - (r_A + r_B)`, witnesses `c_A`, `c_B`.
  Sphere–capsule is the degenerate case (one segment is a point).
- **One-line formulation:** *capsule TOI is the smallest `s` where
  the distance between the two moving spines equals `r_A + r_B`,
  found by conservative advancement over the segment–segment
  distance oracle.*
- **Cost:** one oracle call is ~30–60 flops with branches (vs. ~15
  for the sphere quadratic). Typical 3–10 CA steps + bisection
  ⇒ **~0.2–1 µs**, i.e. 10–30× sphere. Acceptable: capsules are
  ships, and the broad phase should leave ≲ a few capsule candidates
  per substep. Do *not* use capsules for the ~2250 debris bodies —
  keep those spheres.

### 4.3 Oriented box (OBB)

An OBB is centre + orthonormal axes `R` + half-extents `h`.
Orientation frozen at `s = 0`; `delta` is translation only.

**OBB–OBB: exact swept SAT.** In 3D, two boxes overlap iff no
separating axis exists among the **15 axes**: 3 face normals of A,
3 of B, and the 9 cross products of edge directions (Ericson §4.4;
Sathe §5.1). For fixed orientations, the half-width of a box on
axis `u` is constant, `w(u) = Σ_i h_i |R_i · u|`, while the centre
separation projects linearly:

```
| c_rel(s) · u | <= w_A(u) + w_B(u),   c_rel(s) = c0 + s·Δ
```

That is a *linear* inequality in `s`, giving an interval
`[lo_u, hi_u]` (empty if the boxes are parallel-separated on `u`,
`(-∞, ∞)` if they always overlap on `u`). Intersecting all 15
intervals gives exactly the set of `s` where the boxes overlap —
SAT is necessary *and* sufficient at each `s`, so the intersection
is not merely a bound. **TOI = `max_u lo_u`**, provided it is
`≤ min_u hi_u` and `∈ [0, 1]`; `≤ 0` means already overlapping
(report `s = 0`). Normal: the axis attaining `max lo_u` (the last
separating axis), oriented from B toward A by the sign of
`c_rel(s*) · u`. Degenerate cross products (`|u × v| ≈ 0`) are
skipped — parallel edges add no new axis. Cost: **~100 flops,
0.1–0.3 µs**, 5–10× sphere, but exact and branch-light. This is
the one non-quadratic pair worth solving in closed form.

**Sphere–OBB and capsule–OBB: CA + distance oracle.** SAT with
only the 3 box axes is *not* sufficient for a sphere (a sphere can
be separated from a box corner diagonally), so do not "extend"
swept SAT naively. Transform the moving centre / spine into the
box's local frame (`d_local(s) = Rᵀ(d0 + s·Δ)`), then:

- Sphere: `dist = |p_local − clamp(p_local, −h, h)| − r`.
- Capsule: segment–AABB distance in the local frame.

Feed either into CA (§3). Cost **~0.3–1 µs**. (Analytic 27-region
face/edge/corner enumeration for sphere–OBB exists but buys
nothing over CA at these candidate counts.)

**Rotating OBBs** invalidate the constant-half-width argument:
half-widths become `Σ h_i |R_i(s) · u|` with `u` rotating too.
Route to CA with a GJK distance oracle instead of swept SAT, or
subdivide. Never use swept SAT on a rotating pair.

### 4.4 Convex hull

A hull is stored as local-frame vertices plus precomputed
bounding sphere/AABB. Its only primitive is the **support
function** `support(dir) = argmax_{v ∈ hull} v · dir`.

- **Discrete distance / overlap:** GJK on the Minkowski difference
  `A − B` (Gilbert–Johnson–Keerthi 1988; van den Bergen 1999 for a
  robust implementation; Ericson ch. 8). GJK iteratively grows a
  simplex of support points toward the origin; termination with a
  simplex containing the origin means overlap, otherwise the closest
  simplex point gives the witness pair and distance. Support calls
  compose: `support_{A−B}(d) = support_A(d) − support_B(−d)`, and
  `Sphere` / `Capsule` / `OBB` have closed-form supports, so
  convex–sphere, convex–capsule and convex–OBB all use the same
  oracle.
- **TOI:** CA over the GJK distance oracle (§3). There is *no*
  closed-form swept convex–convex solver; any "exact" method is an
  iterative root-find on `dist(s)` (Snyder 1992; Wang et al. 2021
  show approximate CCD produces false negatives — the exact
  distance oracle plus a true Lipschitz bound is what makes CA
  safe where sampling/Newton alone is not).
- **Normal / witnesses** come from the GJK closest pair at the
  refined `s*`. EPA (penetration depth) is *not* needed for entry
  TOI; add it only if impact response needs depth, and only for
  pairs already in contact at `s = 0`.
- **Hull vs. visual mesh:** the hull is the convex hull of *all*
  mesh vertices, so it contains the mesh and contact is never
  missed, but a ship may be reported against a concave bay (dock
  interior) early. Acceptable for v0.3 stations; use the triangle
  mesh (§4.5) where concavity is gameplay-visible.
- **Cost — the warning.** One GJK distance query is 5–20 support
  calls (each a scan over hull vertices, or a precomputed
  support structure). One TOI is 5–50 CA iterations, each a full
  GJK query. Typical **1–5 µs, worst case capped at 64 CA × 64 GJK
  iterations then bounding-sphere fallback** — 50–250× sphere, and
  *unbounded* without the cap (grazing hull edges stall CA). Convex
  hulls are therefore for the handful of ships/stations, after the
  broad phase, never for debris and never all-pairs. If profiling
  shows convex candidates dominating, the fix is a better oracle
  (cached simplex, Johnson 1987 / van den Bergen), not more
  iterations.

### 4.5 Triangle mesh (stations)

A mesh is non-convex: no single support function, no GJK. The
v0.3 model is **mesh as static target, ship as sphere or capsule**,
mesh motion translation-only (freeze rotation as in §4.3).

- **Structure:** a static BVH over the triangles, built once
  (SAH-style split; Embree is the reference implementation for
  BVH4 traversal and Möller–Trumbore intersectors — see §6).
  Store in the mesh's local frame; `TriangleMesh` holds the BVH,
  not just the triangle soup.
- **Query:** transform the ship's segment into mesh-local space
  with the inverse rigid transform at `s = 0`. Traverse the BVH:
  segment vs. node AABB by slab test, leaf triangles by
  Möller–Trumbore (Möller & Trumbore 1997). Earliest `s` over all
  hit triangles wins; normal is the face normal oriented B → A.
  Segment starting inside the mesh reports `s = 0`.
- **Sphere / capsule inflation:** a raw triangle test hits the
  centreline, not the rounded surface. Collect candidate triangles
  via the BVH segment query, then refine each with CA over a
  point–triangle (Ericson §5.1.5) or segment–triangle distance
  oracle for the sphere/capsule radius. This keeps the BVH as a
  *candidate generator* and CA as the *exact* solver — same
  pattern as everywhere else.
- **Deferred pairs:** OBB–mesh and convex–mesh would need to sweep
  a convex volume through the BVH (GJK per leaf, far costlier than
  a segment query); mesh–mesh is worse. Until they exist, fall
  back to the mesh's bounding convex hull (§4.4) — conservative,
  never tunnels, coarser. Do not silently return `None` for these
  pairs; the fallback is part of the specification.
- **Cost:** build `O(n log n)` once, amortised. Query typically
  `O(log n + k)` nodes/triangles ⇒ **~0.5–5 µs** for a station
  mesh, worst case tens of µs on a degenerate BVH. Still ~100×
  sphere, which is why meshes are station-scale, not debris-scale.

## 5. Broad-phase generalisation

The current design (`collision.md` §3) is already shape-agnostic
except for one field: it hashes by *radius*. Generalise that one
field, keep everything else.

| Current mechanism | Generalised form |
|---|---|
| Insert body into cells overlapped by `p ± r` | Insert into cells overlapped by the body's **swept AABB** (`aabb(s=0) ∪ aabb(s=1)`; if rotating, use the swept bounding sphere instead — endpoint AABBs underestimate mid-substep rotation) |
| `radius > cell/4` → `large_bodies` | **Bounding-sphere radius** `> cell/4`, *or* swept AABB spanning `> 64` cells, → `large_bodies` (unconditional test). A long thin ship has a big bounding sphere but a thin AABB; the cell-count test, not the radius test, is what actually protects the hash. |
| DDA over ship centre segment | Unchanged. Inflate the visited-cell neighbourhood by `ship_bounding_radius + max_small_bounding_radius` (the existing `neighbour` computation, with bounding radii). Conservative: the ship's swept volume is inside its swept bounding sphere, so no candidate is lost; looser than before for elongated ships, but correct. |
| Swept-AABB reject (`± r`) | Swept-AABB reject from each shape's `aabb(0) ∪ aabb(1)` (or bounding-sphere AABB if rotating). Still necessary, not sufficient. |
| Closest-approach prefilter (`radius_sum`) | **Bounding-sphere closest approach** between the two motions. Universal: if the bounding spheres never approach within `r_bound_A + r_bound_B`, no shape inside them can touch. Reuse the existing function verbatim; it stays the cheapest reject and the first filter for every pair type. |
| `query(pos, vel, radius, dt)` | `query(&ColliderState)` — displacement already folded into `Motion::delta`. Dedup by generation stamp, unchanged. |
| `earliest_impact(world, …)` | Same min-scan; narrow phase calls `time_of_impact_colliders` instead of `time_of_impact`. The §4.3 event-queue generalisation is unaffected. |

Cell size stays 1024 km for the planetary population. Ship/station
colliders (metres to kilometres) occupy 1 cell each and are
unaffected. If stations become numerous enough that `large_bodies`
dominates, the next step is a static BVH over large bodies
(Embree-style, §4.5), not a smaller cell — do not re-tune
`CELL_SIZE_M` for the ship population.

**Prefilter discipline.** Do not replace the bounding-sphere
prefilter with shape-specific ones (SAT-at-closest-approach, GJK at
`s*`) until profiling shows TOI calls, not broad-phase, dominate.
The bounding-sphere test is ~15 flops and rejects almost
everything; shape-specific prefiltering is an optimisation, not a
correctness requirement.

## 6. Sources

- Ericson, C., *Real-Time Collision Detection*, Morgan Kaufmann,
  2004. — Sphere–sphere quadratic (ch. 5); closest points of
  segments / point–triangle / point–AABB (§5.1); OBB SAT (§4.4);
  GJK overview (ch. 8); broad/narrow-phase funnel.
- Gilbert, E., Johnson, D., & Keerthi, S. S., "A Fast Procedure for
  Computing the Distance Between Complex Objects in
  Three-Dimensional Space", *IEEE Trans. Robotics and Automation*,
  1988. — Original GJK.
- van den Bergen, G., "A Fast and Robust GJK Implementation for
  Collision Detection of Convex Objects", *J. Graphics Tools*, 1999.
  — Robust GJK simplex handling used in practice.
- Mirtich, B., "Fast and Robust Collision Detection for Convex
  Polyhedra", *ACM Trans. Graphics* (SIGGRAPH 1997), and
  "V-Clip", 1998. — Support-function distance, conservative
  advancement lineage.
- Snyder, B., "Interval methods for root-finding with applications
  to collision detection", *Proc. SIGGRAPH 1992*. — Conservative
  advancement / interval root finding; the Lipschitz-step argument
  in §3.
- Wang, B. et al., "A Large-Scale Benchmark and an Inclusion-Based
  Algorithm for Continuous Collision Detection", *ACM Trans.
  Graphics* 40(5), 2021. arXiv:2009.13349. — Why approximate CCD
  produces false negatives; why exact oracles + bounds matter.
- Möller, T. & Trumbore, B., "Fast, Minimum Storage Ray/Triangle
  Intersection", *J. Graphics Tools*, 1997. — Mesh leaf test.
- Johnson, G. S. et al., "Embree: A Kernel Framework for Efficient
  CPU Ray Tracing", *Proc. SIGGRAPH 2014*.
  <https://github.com/embree/embree> — Reference for BVH4 node
  layout, SAH build, and slab + Möller–Trumbore traversal. Design
  reference only: no Embree dependency in v0.3 (C++/f32 vs. the
  Bevy-free f64 kernel); re-evaluate if meshes exceed ~10⁵
  triangles.
- Amanatides, A. & Woo, A., "A Fast Voxel Traversal Algorithm for
  Ray Tracing", *Graphics Gems*, 1992. — DDA, already used in
  `collision.md` §3.1; unchanged here.
- `docs/research/collision.md` §1, §3, §7 — sphere TOI, spatial
  hash + DDA, and the API sketch this document extends.

## 7. Implementation order and tests

Order matters: each step lands with its own oracle tests, and the
sphere test suite must pass byte-identical throughout.

1. **CA template + capsule.** CA over segment–segment distance;
   validate CA itself against the sphere oracle (a sphere is a
   degenerate capsule) before trusting it for capsules.
2. **OBB.** Swept SAT (OBB–OBB), then CA+clamp (sphere–OBB) and
   CA+segment–AABB (capsule–OBB). Random OBB pairs vs. dense
   sampling oracle.
3. **Convex.** Hull build (QuickHull), GJK distance vs. brute-force
   vertex sampling, then CA+GJK TOI; cap-hit debug counter must be
   zero on the test corpus.
4. **Mesh.** Static BVH + segment query; sphere/capsule refinement;
   bounding-hull fallback for OBB/convex–mesh.
5. **Broad phase.** Swept-AABB insertion, bounding-radius query
   inflation, `ColliderState` query signature. Oracle: O(N)
   bounding-sphere sweep must return a superset of the grid's
   candidates on random scenes.

Per-shape test expectations (hand-computed, f64):

- Capsule head-on along the spine axis and across the spine: `s*`
  from spine distance; `half_length = 0` reproduces the sphere
  tests exactly.
- OBB face/edge/corner entry: swept SAT `s*` matches analytic
  plane crossing; parallel-axis and separating cases return `None`;
  10⁵ random OBB pairs vs. dense-sampling oracle (never a hit
  before the first penetrating sample, never a miss when a sample
  penetrates).
- Convex: GJK distance against brute force on random hulls;
  CA TOI speed-invariance (same geometry at 10⁻⁹c and 0.999c →
  same `s*`).
- Mesh: segment through a known triangle, sphere grazing a face
  (`r` vs. `r ± 1 mm`), segment starting inside → `s = 0`.
- Broad phase: elongated ship (bounding radius ≫ thickness) still
  finds a target beside its spine; station in `large_bodies` is
  tested unconditionally.

## 8. Open questions (do not block v0.3.0)

- **Rotation model.** Is ship angular velocity part of the physics
  state in v0.3, or only a presentation concern? If the former,
  decide the angular-change subdivision threshold; the CA fallback
  (§3.3) covers correctness either way.
- **Convex–mesh cost.** If stations become collision targets for
  OBB ships regularly, budget for a convex-through-BVH sweep
  instead of the hull fallback.
- **EPA / penetration depth.** Entry TOI needs no depth solver.
  Decide when impact response (bounce, push-out) needs it, and
  whether depth is a physics or policy concern.
- **Relativistic shapes.** The brief's §5 Lorentz contraction
  becomes an ellipsoid, which has no closed-form TOI against any
  shape here; the conservative uncontracted-shape bridge applies
  unchanged. Revisit only with relativistic dynamics.
