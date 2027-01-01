# ADR-0004: Continuous collision detection and response

- **Status:** Proposed (requires a worker to implement broad/narrow phase,
  response/event API, and pass the speed-invariance/precision tests; none of
  the collision code exists in the workspace yet)
- **Date:** 2027-01-01

## Context

The first release needs collisions that work at any speed (no speed limit;
ground rules explicitly require swept sphere-vs-sphere tests at 0.99c-class
relative speeds), while collisions are expected to be rare in the pocket
solar system and a simple, fast broad-phase prune is acceptable. Bodies have
spherical collision radii for v0.1 (stars, planets, moons, dwarfs, asteroids,
ship); future requirements add ship modules/destruction, docking, EVA/landing,
planetary destruction/Roche limits, and possibly non-spherical colliders.
Physics positions/velocities are barycentric `f64` SI; render `Transform`s are
`f32` local-frame values (ADR-0002), so collision must never use render-space
positions.

There is currently no collision module in `crates/stellar-engine`. The
existing `PLAN.md` proposes a spatial-hash broad phase and swept sphere tests
but does not define response, numerical method, or how high-speed swept
bounding volumes interact with hashing.

## Decision

1. **Authoritative space:** All collision detection and response run in the
   physics/physics-adapter layer on barycentric `f64` positions and velocities
   (or a consistent f64 frame). Never use Bevy `Transform` / local f32 positions
   for collision queries; results must be invariant to the render origin and to
   the screen/render frame.
2. **Swept narrow phase for spheres:** For each candidate pair and interval
   `[0, Δt]`, relative motion is
   `r(t) = (p_B - p_A) + (v_B - v_A) t`, contact radius `R = r_A + r_B`.
   Solve `|r(t)|² = R²` for the earliest `t` in the interval using a numerically
   stable f64 formulation (clamped closest-approach point/then distance, or the
   stable quadratic root), and reject/accept based on impact parameter and
   discriminant with an explicit tolerance. Handle the already-overlapping case
   (`|r(0)| <= R`) explicitly at `t = 0` with a penetration/contact policy, and
   ignore zero relative velocity correctly. This is Galilean-relative-motion
   invariant, so it does not depend on absolute speed and does not lose
   resolution at 0.99c.
3. **Curved trajectories / interval choice:** The quadratic assumes constant
   relative velocity over `[0, Δt]`. Integrate gravity in substeps (ADR-0003)
   and perform collision checks per substep interval (at minimum between
   substep endpoints), deriving the chord and relative velocity from the
   substep states. Bound the interval so gravitational path sagitta
   `~0.5 a_rel Δt²` is much smaller than the smallest relevant collider radius
   near a body, or use conservative advancement/refinement near close
   approaches. Document that a linear swept test over a long interval is an
   approximation under gravity; test it against a known curved near-miss/impact.
4. **Broad phase:** For the expected physical population (~250 bodies above
   threshold plus ship; exact source/collidable sets per demo spec), use a
   **brute-force O(N²) pair loop with a swept-bounding-sphere (and optional
   swept AABB) rejection**: `segment length + R_A + R_B` vs center distance
   test/interval overlap. At N≈250 this is ~31k pairs, far cheaper and more
   robust than a spatial hash. Do **not** use a fixed spatial hash keyed on
   positions for swept bodies: fast objects move through many cells, and
   hashing all cells along a 0.99c segment can touch hundreds to >10^4 cells per
   body per step, while small cell sizes bloat memory/CPU. If the physical
   count later grows into the thousands, add a swept-AABB BVH/spatial structure
   with measured benchmarks; keep the brute-force path as reference/fallback for
   correctness tests.
5. **Pair filtering:** Exclude self-pairs and use a collision filter/mask
   (e.g., ship vs. bodies yes; body vs. body configurable; visual-only debris
   excluded by policy). Decide explicitly which of the "few thousand instanced
   visual rocks" are physical/collidable. Default recommendation for v0.1:
   instanced visual rocks are decorative and kept out of the ship's navigable
   space unless promoted to physical; document this rather than silently having
   visual rocks that cannot be hit or physical rocks that are invisible.
   Track `BodyId` pairs for event reporting.
6. **Response and events:** Detection returns a `CollisionEvent` (body IDs,
   time-of-impact fraction/duration, contact point/normal, relative velocity at
   impact, penetration if initially overlapping), sorted by earliest TOI when
   multiple contacts occur in one interval. Define a simple, physically
   momentum-conserving v0.1 response:
   - **Ship vs. body (planet/asteroid/etc.):** move ship to the contact point at
     TOI, remove the inward normal component of relative velocity (inelastic
     contact, restitution `e = 0` by default; optional small restitution), emit
     event for demo damage/respawn/flash; do not tunnel through the body. The
     ship remains controllable after contact; sliding along the tangent is
     allowed. Post-impact state must be handled before integrating remaining
     time in the step.
   - **Body vs. body (if enabled):** merge masses and linear momentum
     (`m = m1 + m2`, `v = (m1 v1 + m2 v2)/m`), derive/retain a consistent
     radius (e.g., volume-additive sphere radius or configurable), preserve
     barycentre, and remove the absorbed body via `PhysicsWorld::remove`; emit
     an event. Detailed fragmentation/destruction and Roche-limit physics are
     deferred to later requirements, but the API should not forbid them. For the
     demo's stability target, body-body merging can be disabled by config while
     overlaps are prevented by initial conditions; document the choice.
   - **Multiple contacts in one interval:** resolve earliest TOI first, update
     velocities, then continue the remaining interval for other contacts (or
     project out remaining penetration); avoid double-resolving the same pair.
   - No momentum injection: total linear momentum must be conserved for merges
     and elastic/inelastic pair responses in an isolated system (external ship
     thrust excluded).
7. **Shape extensibility:** Keep a `Collider`/shape abstraction in the physics
   API with `Sphere { radius }` as the only implemented v0.1 primitive.
   `Body.radius` may back the sphere initially, but do not hardcode
   sphere-only fields into the collision interface; future ships/modules,
   cargo bays, landing surfaces, and debris need capsule/convex/mesh forms.
   Broad-phase/narrow-phase function signatures should take colliders and
   transforms, not raw meshes/components.
8. **Relativity scope:** The solver uses Newtonian relative-motion geometry
   (exact for constant relative velocity in a Galilean frame) and is
   speed-invariant numerically. Full relativistic kinematics (velocity addition,
   Lorentz contraction/time dilation, relativistic momentum) is deferred;
   document that at 0.99c the collision *geometry* is Newtonian but must still
   detect contact without tunneling or catastrophic cancellation. If
   relativistic dynamics is later added, revisit TOI/contact frame definitions.

## Alternatives considered

1. **Discrete overlap tests at render/physics endpoints:** Simple, but ships at
   high speed tunnel through planets between steps; fails the explicit
   speed-invariant/0.99c requirement. Rejected.
2. **Spatial hash broad phase on current positions (PLAN's suggestion):**
   Fast and simple for slow rock fields, but misses fast movers, requires
   inflated swept cells or multi-cell insertion, and degrades badly at
   relativistic speeds or with huge dynamic range of body radii (star vs rock).
   At N≈250 the O(N²) swept rejection is faster and easier to prove correct.
   Could be reconsidered only for slow, dense visual debris fields with a
   separate policy, not as the physical-body broad phase.
3. **BVH/k-d tree broad phase now:** Good for thousands of bodies, but extra
   implementation/testing for no current benefit; dynamic trees under large
   swept motion are nontrivial. Defer until N warrants it; keep interface
   compatible.
4. **Continuous convex/mesh collision (GJK/EPA swept) now:** Needed later for
   ship modules/cargo bays/terrain, but out of scope for spherical body v0.1.
   Use sphere swept tests now, design `Collider` for extension.
5. **Relativistic collision geometry now:** Out of scope for first release; test
   numerical speed invariance at 0.99c and document Newtonian approximation.
6. **Substep-only discrete collision with very small steps:** Would need
   impractically small steps at 0.99c across a 1e9 m system and still not
   guarantee no tunneling; swept tests are required.

## Consequences

**Positive**

- Robust, speed-invariant collision without tunneling at any finite speed,
  computed in the same f64 barycentric space as physics, so results do not
  depend on render origin/f32 quantization.
- Simple O(N²) swept broad phase is cheap at expected N, easy to test, and has
  no high-speed hashing blowup.
- Explicit TOI events and response policies let the demo react (damage/respawn),
  conserve momentum for merges, and leave clear extension points for future
  destruction/docking/landing colliders.
- Clear separation from visual-only instanced rocks avoids gameplay/physics
  inconsistencies.

**Negative / costs**

- O(N²) grows quadratically; if the physical body count reaches thousands, a
  BVH/spatial structure and benchmarks are needed.
- Per-substep collision checks and TOI response add complexity to the physics
  step loop and require careful ordering (ADR-0003 exposes substep intervals;
  response may need to re-advance remaining time or apply impulse at endpoint).
- Gravity-curved trajectories mean linear swept tests per substep are an
  approximation; close approaches require curvature bounds/refinement and tests.
- Newtonian collision semantics at 0.99c are an approximation to full
  relativity; documented deferral.
- Body-body merge reduces body count and changes IDs/indices; `PhysicsWorld`
  needs removal/merge API and stable IDs, plus demo event handling.
- Ship collision response is simple (no damage model/fragmentation in v0.1);
  later requirements (modules, destructible ships, planetary destruction) will
  extend/replace it. The `Collider` abstraction must not be premature but should
  not block this.

**Verification required to accept**

- Head-on and grazing swept sphere-sphere tests at relative speeds spanning
  `1e-6 c` to `0.99 c`: same geometric outcome (hit/miss/TOI ratio) for
  equivalent configurations; no tunneling even when displacement per step is
  `>> R`; grazing at `R(1 ± 1e-9)` stable and finite in f64.
- Galilean boost/reference-frame test: adding a common velocity to both bodies
  does not change hit/miss/contact time (within numerical tolerance), and
  render-origin changes do not affect physics collision results.
- Curved trajectory under gravity: near-miss vs impact test against a fine-step
  reference; sagitta bound/refinement verified.
- Multiple encounters in one interval and initial-overlap policy tests.
- Response tests: merge conserves total mass and linear momentum; ship impact
  removes inward normal velocity, emits event with correct IDs/contact info,
  and does not produce NaNs or position drift; no double-resolution.
- Broad-phase reference test: optimized path (if any) matches O(N²) results on
  random/adversarial configurations, including high-speed and giant-radius pairs.
- Performance benchmark at expected N showing collision check is not the frame
  bottleneck.
