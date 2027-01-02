# NPC Pathfinding in a Gravity Field

**Status:** Research brief / specification. No engine or demo code.
**Scope:** How NPCs choose and fly routes through an n-body gravity field,
including intercept guidance, obstacle avoidance, and the `ShipIntent` seam.
**Inputs read:** `docs/research/autopilot.md` (especially §§1–6), and
`docs/research/npc-behaviours.md` (especially §§1–6); the `ShipIntent` and
braking details are cross-checked against `docs/research/gamepad.md` §3 and
`docs/research/docking-nav.md` §5.

> **Plan status.** PLAN-v0.2 defers full autopilot travel and NPC AI. This
> document specifies the design only; it does not authorise implementing full
> auto before the existing manual-docking and physics invariants are verified.

---

## 0. Recommendation

Do **not** use A* or Dijkstra over a spatial grid to produce an NPC flight
path. In a gravity field, the meaningful state is `(position, velocity,
time)`, not just position. A route is a sequence of dynamically valid
transfer arcs, and each arc must be checked against the actual n-body
simulation.

The recommended design is:

1. A behaviour (patrol, trade, escort, flee, or combat) supplies a goal and
   constraints, not a thrust vector.
2. A planner generates a small, deterministic set of **intercept points** and
   candidate transfers to predicted `(position, velocity, time)` states.
3. Each candidate is forward-simulated with the real integrator and safety
   constraints before it can be executed.
4. The shared guidance core flies the first part of the selected transfer with
   **PD + gravity compensation**, a braking cap, and attitude control. It
   refreshes the intercept from live state; it does not fly an open-loop path.
5. Obstacle avoidance is a safety constraint and candidate-selection problem,
   not an attractive/repulsive steering force added to PD.
6. Guidance emits one `ShipIntent` per ship per physics substep through the
   per-ship arbiter. Physics still receives only `external_accel`.

A graph may optionally rank high-level destinations or orbit-shell topology.
It must never emit a Cartesian waypoint sequence or an unverified trajectory.

---

## 1. Why spatial graph pathfinding is wrong here

### 1.1 The state is six-dimensional plus time

Arriving at a position with the wrong velocity is not equivalent to arriving
there with the right one. In a gravity field, the same point can correspond
to very different orbits, impact trajectories, or rendezvous conditions.
Consequently:

- a node containing only `x` discards the velocity that determines the next
  arc and its cost;
- a node containing only `(x, v)` still needs an arrival time when the target
  moves;
- an edge is not a static distance. Its cost depends on orbital energy,
  eccentricity, phase, time of flight, and the current n-body state.

A spatial graph therefore collapses the dimensions that actually determine
whether a transfer is possible and affordable. Euclidean distance is not an
admissible proxy for Δv or time in this state space.

### 1.2 Straight-line edges are not physical trajectories

A grid edge is a chord. In a gravity well, the ship follows a curved
trajectory and may fall toward a body even when the chord looks clear. The
relevant “edge” is a Kepler/CW arc or, more generally, a numerically
propagated n-body arc. A straight-line collision check can also miss a
collision between substeps, especially at high closing speed.

### 1.3 Targets and costs move

For a moving target, the destination is not a fixed point. If the chosen time
of flight is `T`, the required destination is the target's predicted state at
`t0 + T`. Changing `T` changes the intercept point, the required departure
velocity, and usually the cost. A precomputed graph cannot represent that
dependency without becoming a full state-space search.

N-body perturbations from other bodies also invalidate a snapshot graph.
Closed-loop prediction from live state is therefore not merely a refinement
of graph planning; it replaces the spatial graph as the trajectory source.

### 1.4 The permitted graph role

A graph is acceptable only as a **topological skeleton** over bodies or orbit
shells: “which body/orbit shell should this route visit next?” It ranks
destinations; it must not produce a trajectory, a Cartesian waypoint, or a
cost that guidance treats as authoritative. If no such high-level route is
needed, omit the graph entirely.

---

## 2. State, frames, and intercept points

All authoritative guidance uses barycentric **f64** state from the live
`PhysicsWorld`. Do not use presentation `FrameOrigin`, f32 positions, cached
port positions, or wall-clock time. A docking port's state is re-derived from
its carrier and current attachment geometry, as specified by docking-nav.

Define an intercept target as:

```text
InterceptPoint {
    position: DVec3,       // barycentric f64
    velocity: DVec3,       // barycentric f64, not zero by default
    arrival_step: u64,     // or an integer TOF in fixed substeps
    target_id: BodyId      // for validation and diagnostics
}
```

The time used for scheduling, dwell, and replan intervals is the integer
`step_count`; floating-point simulation time is derived state, not a timer.

Prediction rules:

- Use a Kepler predictor only when its dominant-body assumptions are valid,
  and CW only for the near-field relative regime in which it is valid.
- Re-predict from the current snapshot for each candidate time of flight.
  Never propagate a planet-only Kepler orbit open-loop for many periods in
  the full n-body system.
- Forward-validate candidates with the actual Yoshida-4 n-body stepper. The
  predictor proposes; the integrator decides whether the proposal is safe.
- A waypoint without its velocity and arrival time is not a pathfinding
  result.

---

## 3. Recommended planning pipeline

```text
Behaviour goal and constraints
        |
        v
Predict target state for candidate TOFs
        |
        v
Generate intercept points and transfer candidates
        |
        v
Forward-simulate and apply safety/terminal checks
        |
        v
Select deterministically; execute only the first segment
        |
        v
PD + gravity compensation + braking cap + attitude control
        |
        v
Refresh intercept / replan; repeat until the behaviour goal is reached
```

### 3.1 Candidate generation

The planner should use a bounded candidate set, not an unbounded grid search:

- **Near field / direct thrust:** choose a TOF from range, the braking curve,
  and the behaviour's time requirement. Predict the target at that TOF and
  use direct PD guidance with a velocity-matched arrival condition.
- **Far field:** use period matching for phase drift. Use Hohmann or Lambert
  only when a radius/orbit change makes that transfer worthwhile, especially
  once a Δv budget exists. With no fuel model, direct thrust remains the
  default when it meets the time and acceleration constraints.
- **Moving targets:** solve or approximate the intercept using the target's
  predicted velocity. Aiming at the target's current position is pure
  pursuit and is only a degraded fallback.
- **Patrol:** use phase points on the assigned orbit, propagated as moving
  intercept states rather than fixed Cartesian points.
- **Escort:** use a moving formation point in the lead's LVLH frame, with a
  matching velocity.
- **Flee/combat:** use an escape or lead-intercept state, followed by the
  behaviour's standoff or break-off condition.

Candidate order and tie-breaking are fixed (for example, configured TOF
order, then `BodyId`/fixed destination-list order). If candidates are scored,
quantise scores deterministically and use the same fixed tie-break rule;
never depend on hash iteration, wall-clock time, or an unseeded random draw.

### 3.2 Validation before execution

Clone the relevant world state and propagate each candidate with the fixed
substep and the actual guidance law. Reject a candidate unless it satisfies:

- minimum clearance from every body and other ship over the complete swept
  trajectory, including the terminal approach constraints;
- no gravity-well capture or unsafe periapsis;
- a braking-feasible arrival, with terminal position and relative-velocity
  gates appropriate to the behaviour;
- the configured acceleration, Δv (if modelled), and time limits;
- completion within the prediction horizon without an unhandled obstacle.

For docking, the terminal port approach is an explicit exception to the
body-collision exclusion only through the validated docking approach axis and
ADR-0006 gates; it is not permission to pass through the target body.

### 3.3 Execution and replanning

Execute only the first burn/guidance segment. Re-read live state and refresh
the intercept every substep while actively guiding. A Lambert/Hohmann
re-solve is more expensive and may run on a scheduled decision tick, with the
interest-tier queue described in npc-behaviours.md §5. Deferring that solve
must not turn a stale prediction into a trusted trajectory or drop the
pending solve silently.

Far NPCs may coast on gravity between scheduled burns, with zero intent when
appropriate. Interest management changes decision fidelity only: it never
freezes, teleports, or changes the physics of a body.

---

## 4. Intercept guidance: PD + gravity compensation

The planner supplies a moving reference state `(x_ref, v_ref)`. The shared
inertial guidance law is:

```text
e_x = x_ref - x_ship
e_v = v_ref - v_ship
a_des = Kp * e_x + Kd * e_v       // desired NET acceleration
a_thrust = a_des - a_grav(x_ship) // remove the gravity the integrator adds
```

`v_ref` is the target/intercept velocity, not an implicit zero. Gravity
compensation uses the same acceleration evaluation as the physics step,
excluding `external_accel`, and is recomputed every substep. In this inertial
form, subtract the full local gravity. Do not also subtract gravity inside a
CW formulation; that would double-compensate tidal terms.

Use the existing braking curve as the single acceleration/velocity funnel:

```text
v_allow(range) = min(v_max, k * range)
a_cap(range)   = min(a_max, configured_braking_cap(range))
a_thrust       = clamp(|a_thrust|, at most a_cap)
```

Preserve analog throttle magnitude; do not normalise the thrust vector. Start
with modest gains (`zeta ≈ 1.0–1.4`, and `omega_n * dt` comfortably below the
discrete stability limit, normally `≲ 0.3`). Use hysteresis and integer
dwell counts on FSM transitions, and no integral term unless anti-windup and
saturation tests are added.

Convert the world-frame acceleration to ship-local intent using the ship's
own orientation:

```text
thrust_local = inverse_orientation * a_thrust / (THRUST * boost_scale)
```

Clamp its length to the configured maximum and account for attitude
misalignment so a full burn is not commanded in a direction the ship cannot
yet deliver. Attitude rate is a separate PD loop. Pure pursuit and
proportional navigation are not replacements for this law: pursuit is a
fallback, and PN may only be a lateral add-on while the PD law establishes
velocity match.

---

## 5. Obstacle avoidance

Obstacle avoidance has two layers, both subordinate to safety:

1. **Trajectory validation.** Check the entire predicted arc, not just its
   endpoints or the current position. Use swept/continuous checks for the
   current substep and sampled continuous propagation for the horizon. Expand
   body radii and ship separation radii by a configured prediction/clearance
   margin. Include moving obstacles using their predicted states.
2. **Safe candidate selection or recovery.** If the nominal arc is unsafe,
   generate a validated detour intercept state or select brake/hold/abort.
   A detour point still needs a velocity and time and must pass the same
   forward simulation. Do not simply add a repulsive vector to PD: that can
   fight gravity, saturate thrust, and create an unstable limit cycle.

If no safe candidate exists, enter the high-priority `Safety/Abort` state,
brake to a safe relative state where possible, and hold rather than thrusting
toward the obstacle or blindly pursuing a stale target. Contact, capture,
undock, destruction, and well-capture events wake the NPC at the next substep.
Non-emergency transitions use hysteresis to prevent avoidance chatter.

---

## 6. Integration with `ShipIntent`

The current single, frame-scoped `ShipIntent` resource is sufficient for the
player input seam but is not sufficient for multiple autonomous ships. The
required seam generalisation from autopilot.md is:

```text
BTreeMap<BodyId, ShipIntent>
```

Each NPC has its own intent and orientation state. The planner produces a
`GuidanceTarget`/safety decision; the shared guidance core produces the
`ShipIntent`. It does not write physics bodies directly.

For every physics substep, before `world.step(dt)`:

```text
for each ship in deterministic BodyId order:
    choose producer: Safety/Abort > Human override (player only)
                     > Behaviour/Autopilot > None
    produce exactly one ShipIntent from live f64 world state
apply/integrate the selected attitude and thrust intents
world.step(dt)
```

The intent fields remain the existing seam fields:

- `thrust`: ship-local, analog, length clamped, no device/entity types;
- `attitude_rate`: ship-local rates, integrated by the same attitude path;
- `boost`: NPC configuration, normally false;
- edge actions (`warp`, `pause`, `hud`, `orbit`): none for pathfinding;
- `source`: the autopilot/NPC producer marker, for diagnostics only.

There is exactly one winning producer per ship per substep. Human and NPC
thrust are never added, averaged, or clamped together. Human override applies
only to the player; NPC safety preemption is immediate. `apply_thrust` must
always assign `external_accel`, including assigning zero for zero thrust.
Physics remains intent-agnostic and sees only the resulting acceleration.

Because autonomy is substep-sampled, it must not inherit the player's
frame-frozen intent behaviour at high warp. Human producers remain
frame-sampled; NPC guidance is evaluated inside the substep loop.

For replay, persist the NPC FSM, timers, seeded RNG state, pending events, and
any cached plan/burn window needed to continue coasting. Do not persist
`ShipIntent` as authoritative input: replay stores the initial snapshot and
command sequence and re-derives intents. Use integer `step_count`, fixed-order
`BTreeMap` iteration, and no wall clock, unseeded RNG, or `HashMap` iteration.

---

## 7. Behaviour integration

| Behaviour | Pathfinding/guidance input | Completion or recovery condition |
|---|---|---|
| Patrol | Next phase intercept on the assigned orbit | Phase/period gates with dwell; replan as phase advances |
| Trade run | Destination port intercept, then the full docking FSM | Valid dock, load/unload dwell, physics undock, then next leg |
| Escort | Lead-relative formation intercept and velocity | Formation offset/velocity gates; lead-lost fallback or hold |
| Flee | Threat-relative escape intercept with orbital-energy check | Increasing separation and safe relative velocity, then hold |
| Combat | Lead intercept followed by a velocity-matched standoff | Envelope/standoff gates or break-off; no docking capture reuse |

Behaviour FSMs choose goals and preemption; they do not implement a second
pathfinding or thrust law.

---

## 8. Proposed tests

All tests are headless and use fixed snapshots/step counts unless a test
explicitly concerns a bench budget.

1. **State-space regression:** two candidates with identical positions but
   different velocities produce different transfer requirements; a
   position-only route cannot be accepted as equivalent.
2. **Moving intercept:** a moving target is propagated to the candidate TOF;
   the resulting guidance matches velocity at arrival and does not chase the
   target's stale current position.
3. **Gravity compensation:** with zero reference error, PD plus gravity
   compensation produces zero net acceleration and does not saturate or drift
   in a fixed gravity-field test.
4. **No double compensation:** the inertial law and the CW prediction path
   have separate, documented compensation behaviour; a combined test catches
   subtracting full gravity twice.
5. **Braking and analog intent:** terminal range/speed stay inside the
   configured gates, fractional thrust is preserved, and no normalisation or
   full-thrust one-substep pulse occurs.
6. **Transfer validation:** Hohmann/Lambert round-trip tests reach the
   predicted intercept under their stated two-body assumptions; an n-body
   forward-simulation test rejects a candidate that the simple model misses.
7. **Static obstacle:** a nominal straight/chord route through a planet or
   asteroid is rejected or replaced by a validated detour with the required
   clearance.
8. **Moving obstacle / swept collision:** a high-speed crossing that would
   collide between sampled positions is caught; a safe detour or abort is
   selected without tunnelling.
9. **Unsafe fallback:** when every candidate violates clearance, braking, or
   well-capture constraints, the NPC enters `Safety/Abort`/`Hold` and never
   commands thrust into the obstacle.
10. **Intent arbitration:** two NPCs receive independent intents in `BodyId`
    order; exactly one producer wins; player override is not blended with NPC
    authority; zero intent clears `external_accel`.
11. **Substep freshness:** changing world state between substeps changes the
    next NPC intent immediately, including at high warp; no frame-frozen NPC
    target is used.
12. **Behaviour scenarios:** patrol holds its orbit phase, trade completes a
    dock-to-dock sequence, escort holds its moving offset, flee increases
    separation, and combat intercepts/standoffs and breaks off safely.
13. **Safety preemption and hysteresis:** every execution state has a defined
    safety transition; sinusoidal threats do not flap selector/avoidance
    states.
14. **Determinism:** two runs of 1,000 fixed substeps from the same snapshot
    and command sequence match bitwise; save/reload during transfer and
    engagement also matches. Cached plans and pending solves survive reload
    exactly.
15. **Performance budget:** at the 24-ship design point, measure AI separately
    from physics; enforce AI ≤ 0.5 ms p95 per substep at warp 1 and at most
    two Lambert solves per substep, with deferred solves queued in
    deterministic order.

---

## 9. Implementation order

1. Build and test the shared intercept prediction, PD/gravity-compensation,
   braking, attitude, and forward-validation core.
2. Add the bounded intercept candidate planner and safety/avoidance states.
3. Generalise the per-ship intent store/arbiter and substep schedule.
4. Express patrol/trade/escort/flee/combat as configurations of that core.
5. Add interest-tier scheduling, deterministic replay coverage, and the AI
   performance measurements.

The key invariant is: **a plan is a validated proposal; live closed-loop
guidance and the per-ship intent arbiter are authoritative.**
