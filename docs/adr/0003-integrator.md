# ADR-0003: N-body integrator, stepping, and force evaluation

- **Status:** Proposed (requires a worker to fix the existing thrust handling,
  add convergence/long-horizon tests, and prove the chosen composition; do not
  treat the current `step_yoshida4` implementation or its tests as accepted)
- **Date:** 2027-01-01

## Context

The first release must provide high-precision n-body gravity for all bodies
above a mass threshold (≈1M tons / 1e9 kg, to be specified per ADR/demo spec)
in a pocket binary-star system, with enough stability and performance for a
flyable ship demo lasting at least a couple of simulated hours. The engine
should remain extensible/realistic and should use GPU resources when useful,
without compromising correctness.

Requirements/constraints:

- SI units, `f64` authoritative state; no speed limit/drag/terminal velocity.
- Ship thrust is a Newtonian external acceleration that the player controls.
- Time-warp/substeps decouple simulation from render frame rate.
- Collision detection is continuous and speed-invariant (ADR-0004); integrator
  stepping must expose substep endpoints that collision checks can use.
- Existing implementation in `crates/stellar-engine/src/physics/integrator.rs`
  uses a 4th-order Yoshida composition of leapfrog (`leapfrog(W1*dt)`,
  `leapfrog(W0*dt)`, `leapfrog(W1*dt)`) with KDK leapfrog. It has a defect:
  `external_accel` is zeroed after the first `leapfrog` call, so thrust is
  applied for only `W1*dt` (total impulse `= W1 * dt * a ≈ 1.351 * dt * a`,
  ~35% too large) and not through the composition. It also performs 6 force
  evaluations per step (2 per leapfrog × 3) where the symmetric formulation
  needs only 3. Current tests check one circular orbit at one timestep and use a
  loose absolute momentum tolerance.

## Decision

1. **Integrator family:** Keep a symplectic 4th-order composition of leapfrog
   (Yoshida 1990 weights `w1 = 1/(2 - 2^(1/3))`, `w0 = -2^(1/3)*w1`) as the
   default for v0.1, with 2nd-order leapfrog available as a fallback/reference.
   Use the **drift-kick-drift (DKD) / force-reusing form** with **3 force
   evaluations per step**:

   ```
   D(w1*dt/2)
   K(w1*dt)
   D((w1+w0)*dt/2)
   K(w0*dt)
   D((w0+w1)*dt/2)
   K(w1*dt)
   D(w1*dt/2)
   ```

   where `D` updates positions from velocities (`x += v*dt`) and `K` updates
   velocities from accelerations (`v += a*dt`). With commensurate weights the
   adjacent half-drifts combine and the three kick force evaluations produce a
   4th-order symplectic step. (Equivalently, implement the KDK leapfrog
   composition with force reuse; do not accept 6 redundant force evaluations
   without a measured justification.) A worker must verify the ordering/weights
   by convergence test, not by comment.

2. **External acceleration (ship thrust and other non-gravitational forces):**
   Treat `external_accel` as piecewise constant over the step and include it in
   every kick with that kick's sub-duration (i.e., in the DKD form above, the
   kick's coefficient factor applies to `a_grav + a_ext`), zeroing it only after
   the full step. This makes the total impulse exactly `a_ext * dt` for constant
   thrust (the composition weights sum to 1) and preserves symmetry/symplecticity
   for a constant external acceleration. If thrust changes discontinuously at
   frame boundaries, hold it constant over that physics step and document the
   first-order hold; do not silently apply it on only one substep. If exact
   high-order thrust integration is later needed for rapidly varying controls,
   split thrust into its own symmetric operator (e.g., Strang/Yoshida splitting)
   and test it; v0.1 constant-per-step thrust is sufficient.

3. **State:** Authoritative positions/velocities/masses are barycentric `f64` SI
   (`Body.position`, `Body.velocity`). Pairwise symmetric force accumulation
   preserves centre of mass; spawn/setup code recentres to barycentre.
   Force evaluation is direct O(N²) for the expected ~250 gravitating bodies
   (31k pairs/eval), with Plummer softening `eps` supplied explicitly by
   `StepConfig` (see below). Do not parallelize or move to GPU until the
   correctness tests pass and profiling shows a need.

4. **Softening:** Use Plummer softening only as numerical regularisation for
   gravity; `eps` must be explicit (no arbitrary hidden default of 1 m used by
   accident) and constrained to `eps <= 0.1 * smallest gravitating radius` (or
   choose `0` for clean two-body tests/well-separated orbits). Softening is
   applied identically in force and potential-energy functions so conservation
   tests compare the same Hamiltonian. It is not a substitute for collision
   response; collisions are detected/resolved separately (ADR-0004). Add a
   sensitivity test proving orbits at separations `>> eps` are unaffected within
   documented tolerance, and document that softening changes physics at sub-eps
   separations.

5. **Step size and time warp:** Decouple physics from render rate with a fixed
   base/substep policy:
   - choose `dt_sub` bounded by the shortest dynamical timescale (e.g.,
     `dt_sub <= P_min / 100` for the fastest relevant orbit, plus a
     close-approach/maximum-acceleration sanity bound) and by collision
     requirements;
   - for a frame with simulation time `ΔT_sim = Δt_render * warp`, run
     `ceil(ΔT_sim / dt_sub)` substeps (or an accurate capped number) and carry
     the step remainder; cap the maximum substeps per frame to avoid spiral of
     death, reducing effective warp or pausing and surfacing a warning if the
     cap is hit;
   - expose substep endpoints/final state to collision detection (ADR-0004);
   - test that energy/momentum/convergence hold under the chosen substep rule
     and that warp produces the intended sim-time progression without
     accumulating unbounded error. A fixed-step integrator is acceptable for
     v0.1; adaptive timestepping is deferred unless close-encounter tests show
     it is necessary. If adaptive stepping is added, note that naive variable
     steps break symplecticity; use a time-transformed/symplectic-adaptive
     scheme or tightly bounded step changes.

6. **GPU force kernel:** Keep CPU `f64` authoritative for v0.1. WGSL/WebGL2
   lacks baseline `f64` (and WebGL2 has no compute shaders), and at N≈250 CPU
   cost is small. Put any GPU force backend behind an explicit feature/runtime
   capability flag and require parity tests against CPU within documented
   tolerances plus a benchmark showing benefit; use the GPU first for rendering,
   instancing, and post-processing. This still satisfies "utilize GPU resources
   when available" without sacrificing the precision requirement.

7. **Determinism note:** Use exact module-level constants for Yoshida weights
   (rather than runtime `powf`) and avoid order-dependent reductions in
   authoritative physics if reproducible replays/save determinism matter later;
   document that f64 is the precision contract, not bitwise cross-platform
   determinism unless separately tested.

## Alternatives considered

1. **2nd-order leapfrog only:** Cheapest per step and symplectic, but 4th-order
   requested for high precision and better long-horizon energy behavior. Keep
   as fallback/reference, not default.
2. **Generic 4th-order Runge–Kutta (RK4):** Not symplectic; secular energy drift
   in long orbital integrations; more force evals per step (4) and no advantage
   for conservative gravity at this order. Rejected for default gravity.
3. **Other 4th/6th-order symplectic compositions (PEFRL, Forest–Ruth, McLachlan
   optimized):** Viable and possibly better coefficients/error constants; could
   be benchmarked later. Yoshida 4 is simple, well-documented, and sufficient
   for v0.1; switching requires the same convergence tests. Keep as future
   optimization.
4. **Immediate GPU f32 force kernel for all bodies:** Fast at large N, but loses
   f64 precision, requires double-single/compensated schemes, breaks
   cross-platform/web parity, and is unnecessary at N≈250. Rejected for v0.1;
   deferred behind capability flag + tests.
5. **Adaptive individual timesteps per body (e.g., Hermite/Barnes–Hut
   variants):** Needed for much larger N or extreme close encounters; complexity
   is not justified at ~250 bodies and would complicate symplectic guarantees.
   Deferred; monitor via tests.
6. **Variable-step symplectic time transformation:** More accurate near close
   encounters but more complex and changes the user-facing fixed-step/time-warp
   semantics. Deferred unless acceptance tests fail.

## Consequences

**Positive**

- Correct thrust impulse and true 4th-order symplectic gravity for the demo,
  with exact momentum conservation from pairwise forces.
- 3 force evals/step halves cost vs current code; CPU f64 avoids GPU precision
  pitfalls and keeps physics portable/testable.
- Explicit softening and substep policies make approximations documented and
  testable; substep endpoints give collision a clean contract.
- Tests provide objective acceptance before workers build on the kernel.

**Negative / costs**

- Fixing `external_accel` semantics changes the current ship test/demo behavior
  and requires touching integrator tests; existing test expectations must be
  revisited (they were too weak).
- Fixed-step scheme can be inefficient when the system contains widely varying
  timescales (fast moons vs outer planets) or during close encounters; capped
  substeps may reduce time warp. Accept for v0.1 and monitor.
- Softening chosen close to smallest radii may degrade close-approach fidelity
  unless collision response handles contact before/at that scale; requires
  coordinated test with ADR-0004.
- Symplectic integrators assume conservative forces; time-dependent thrust and
  future drag/collision impulses break strict energy conservation. Document
  that energy tests use gravity-only or well-defined constant thrust cases.
- GPU backend later needs parity/accuracy work (double-single or f64-capable
  hardware) if it ever becomes authoritative.

**Verification required to accept**

- Externally applied constant acceleration test: over one step and many steps,
  `Δv = a*dt` within tight relative tolerance (`<1e-6`), independent of
  substep count/weights; position drift matches analytic kinematic result to
  high order (or documented order).
- Convergence-order test: two-body circular and eccentric orbits (and a small
  binary+planet system) integrated for a fixed simulated horizon at `dt`,
  `dt/2`, `dt/4`; measured energy error ratios demonstrate ~4th order (and much
  smaller than leapfrog at same dt).
- Long-horizon conservation: energy drift and angular momentum over the required
  demo horizon for a representative N-body system; momentum relative error
  bounded; no secular drift beyond documented tolerance.
- Softening sensitivity: orbits at `r >> eps` unchanged within tolerance;
  force/potential consistency test.
- Substep/time-warp test: simulated time advances exactly (within float
  tolerance), maximum substep bound is enforced, substep cap behavior is
  deterministic and surfaced; collision sees substep intervals.
- Existing broken test (`momentum_is_conserved` with half-orbit dt and absolute
  `1e-3` tolerance) replaced with physically resolved relative-tolerance tests.
- Performance measurement at N≈250 on the local machine with documented
  force-evals/step and wall-clock per simulated hour.
