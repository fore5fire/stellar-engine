# Interstellar travel and “warp”: research specification

Status: **research / decision-grade specification; no engine code.** This brief
separates the simulation control already called `warp` from spatial travel
between star systems. It does not propose an FTL drive for the Newtonian pocket
simulator.

## 1. Decision summary

1. **The existing pocket-system `warp` is time warp.** It changes how many
   fixed physics steps are executed per wall-clock frame; it does not move a
   ship, open a jump gate, or make travel physically faster in simulated time.
   The current ladder is `1, 10, 100, 1000` (`crates/stellar-demo/src/intent.rs`),
   with a fixed 1 s substep and an accumulator (`crates/stellar-demo/src/main.rs`).
2. **“Pocket warp now” should therefore mean pocket time warp / fast-forward.**
   It is useful for watching orbital evolution or skipping simulated time, but
   every body and every simulated clock advances on the same schedule.
3. **True interstellar travel is a different feature.** It means continuous
   travel between stellar systems over light-year-scale distances, either at
   sublight speed or through an explicitly fictional/physics-based FTL model.
   It requires a multi-system coordinate and time model, not another multiplier
   on the pocket integrator.
4. **Do not overload `warp` as an FTL command.** Reserve terms such as
   `time_warp`, `fast_forward`, `interstellar_transit`, and—only after a separate
   design—`warp_drive` / `ftl_jump`.

## 2. What the meanings of “warp” are

| Term | Meaning | Valid in the current Newtonian pocket world? |
|---|---|---|
| **Time warp** | `W = simulated coordinate time / wall-clock time`; implemented by executing more fixed steps. | Yes; this is the existing `warp` control. |
| **Pocket fast-forward** | A user-visible way to advance the same pocket simulation quickly, normally by time warp. | Yes, provided it preserves the fixed-step dynamics and has no spatial discontinuity. |
| **FTL warp / warp drive** | A hypothetical spacetime or game-mechanics mechanism that changes spatial travel time. | No. The Newtonian n-body model cannot supply it. |
| **Interstellar transit** | Relocation from one star system to another, possibly over years or millennia of simulated time. | Not with the current single-system world; it needs the hierarchy in §4. |

The distinction is arithmetic as well as conceptual. For a ship with constant
speed `v` and distance `D`, the simulated transit time is approximately `D/v`.
Time warp changes the wall-clock time needed to observe that transit to
approximately `D/(v W)`, **not** `D/v`. Thus 1000× time warp can make a long
simulation watchable, but it cannot make a ship cross a light-year in 1000×
less simulated time. Acceleration, gravity, and navigation make the real
trajectory more complicated; they do not change this distinction.

### Newtonian n-body boundary

The current core uses f64 SI, barycentric body state, pairwise Newtonian gravity,
softening, and fixed-step Yoshida integration (`docs/research/integrator.md`).
An optional 1PN perturbation exists, but it is not full general relativity and
is not a warp model (`docs/research/relativistic.md`). The current “no speed
limit” flight rule is a modelling choice, not evidence that speeds at or above
`c` are physically valid. A Newtonian body can be assigned an arbitrary speed,
but that does **not** implement special-relativistic kinematics, gravitational
time dilation, or an FTL metric.

A true interstellar simulation also cannot simply put every star in the current
all-pairs world. Direct gravity evaluation grows as `O(N²)`, and one global fixed
step sized for the shortest local orbit is impractical for a galaxy-scale cruise.
The appropriate model is hierarchical: detailed local N-body dynamics when a
system is active, and a coarser parent-frame trajectory or catalog model while
in interstellar space.

## 3. Time dilation is not time warp

These are independent concepts and must not share a variable or a formula.

### Special-relativistic time dilation

In a specified inertial frame, a clock moving at constant speed `v` accumulates
proper time

```text
 gamma = 1 / sqrt(1 - v²/c²)
 dτ    = dt / gamma = dt * sqrt(1 - v²/c²)
```

where `dt` is coordinate time in that frame and `dτ` is the moving clock's proper
time. For an accelerating clock, integrate along its worldline rather than
using one constant `gamma`. The speed and frame must be stated; “relative to
what?” is part of the calculation. OpenStax gives the proper-time and time-
dilation relationship in [University Physics Volume 3, §5.3]
(https://openstax.org/books/university-physics-volume-3/pages/5-3-time-dilation).

Gravitational time dilation is a separate general-relativistic effect. In a
static weak field, a useful approximation is `dτ ≈ (1 + Φ/c²) dt` (with the
usual sign convention for potential `Φ`), but a complete implementation needs
the appropriate metric and frame, not just a speed-based `gamma`.

### Simulation time warp

The existing control instead schedules simulation work:

```text
accumulator += wall_dt * W
while accumulator >= fixed_h:
    advance the whole world by fixed_h
    accumulator -= fixed_h
```

It does not select different physical rates for the ship and the stars. One wall
second at `W = 1000` requests 1000 simulated seconds for **all** bodies and all
simulated clocks, subject to the existing backlog cap. It is not a statement
that the crew ages 1000 times faster than an external observer, and it is not
relativistic time dilation. The cap/backlog policy must be documented rather
than treating the nominal multiplier as exact under overload.

**Implementation rule for the later relativistic layer:** keep coordinate time,
proper time, and the time-warp factor as separate quantities. Time warp scales
the simulation clock; proper-time accumulation is derived from each body's
worldline and frame. The current 1PN kicks do not provide world-clock time
dilation.

## 4. Frame and hierarchy requirements for interstellar travel

### Current boundary

`PhysicsWorld` is one barycentric f64 world. `FrameOrigin` is a presentation
offset that keeps f32 render transforms local to a focus; it never feeds back
into physics (`crates/stellar-engine/src/render/frame_origin.rs`, ADR-0002).
The frame-stack skeleton is likewise a derived presentation hierarchy over that
single physics frame (`crates/stellar-engine/src/render/frames.rs`, ADR-0011).
A render-only floating origin is therefore not enough for interstellar physics:
absolute galactic coordinates in the authoritative state would still lose local
precision.

### Required conceptual hierarchy

```text
Galactic frame (common navigation/reference frame)
  └── Stellar-system frame (system barycentre, local inertial axes)
        └── Body / station / surface frames
              └── Ship, camera, and other local actors
```

A sector or spatial index may be added for cataloguing, but it should not be
confused with a physical coordinate frame. Each stellar-system frame needs:

- a stable system identifier and parent frame;
- origin position and velocity relative to its parent at a declared epoch;
- an axes convention and units (SI internally; light-years/AU only at catalog
  or display boundaries);
- a time standard/epoch and an explicit coordinate-time relationship to the
  parent;
- local body state in the existing f64 `PhysicsWorld` while that system is
  active.

The current closed `System | Body | Surface` presentation enum must be
extended conceptually. More importantly, the new system/galactic frames are
**authoritative simulation coordinate metadata**, not merely `FrameOrigin`
resources. Keep the existing render-origin optimisation as a final projection
step.

For non-rotating, approximately inertial frames in the Newtonian stage, the
handoff transform is Galilean:

```text
p_parent = origin_in_parent + R * p_local
v_parent = velocity_of_origin_in_parent + R * v_local
```

If a frame is rotating or non-inertial, the corresponding additional terms and
a fuller dynamics model are required. At relativistic speeds, use Lorentz
transforms for events and velocities instead of these Galilean equations; do
not silently mix the two.

### Active-system loading and handoff

A practical interstellar world needs one active detailed system at a time (or
an explicitly bounded set), with inactive systems represented by catalog or
lower-fidelity states. During departure or arrival, the ship's continuous
parent-frame state must be preserved:

```text
p_parent(after handoff) = p_parent(before handoff)
v_parent(after handoff) = v_parent(before handoff)
```

Then convert that state into the destination system's local frame at the same
declared epoch. Do not reset the ship to zero velocity, restart its clock, or
teleport it merely because the active `PhysicsWorld` changed. The boundary can
be an authored sphere of influence, Hill radius, gate, or other content rule,
but the parent-frame worldline must remain continuous. Inactive-system motion
must be propagated from the same epoch so arrival states are deterministic.

This hierarchy also addresses precision. One light-year is approximately
`9.46e15 m`; absolute f64 coordinates at that scale have metre-class ulp, while
f32 is far worse. Keeping local system coordinates near the active system and
subtracting f64 origins before the single f32 render cast preserves ship-scale
precision. The floating-origin/hierarchical-frame motivation is described by
Axelsson, Costa & Silva, [*Dynamic Scene Graph*](https://doi.org/10.1111/cgf.13202)
(2017). NASA's [light-year explainer](https://science.nasa.gov/exoplanets/what-is-a-light-year/)
gives the distance scale.

## 5. Staged roadmap

### Stage 0 — Pocket time warp (now)

- Keep the existing single-system `PhysicsWorld` and presentation-only
  `FrameOrigin`.
- Name the control `time_warp` in documentation and user-facing terminology;
  optionally expose “fast-forward” as a gameplay label for the same operation.
- Preserve fixed `h`; warp changes step count, not the physics timestep.
- Specify and test equal simulated-time results at different warp factors,
  pause/resume, snapshot restoration, and the existing per-frame backlog cap.
- Explicitly state that no spatial jump or FTL travel occurs in this stage.

**Exit gate:** deterministic warp invariance and a clear distinction between
simulated time, wall time, and ship velocity.

### Stage 1 — Interstellar coordinate foundation (later)

- Define the galactic catalog, system frames, epochs, axes, units, and parent-
  relative position/velocity records.
- Add active-system loading/unloading and the continuous parent-frame handoff
  described in §4.
- Keep detailed local N-body integration separate from coarse interstellar
  propagation; do not put an entire galaxy into the current all-pairs loop.
- Version snapshots and network state for frame identity, epoch, parent state,
  and local state. Test round trips at pocket and light-year scales.

**Exit gate:** departure/arrival tests show no parent-frame position, velocity,
or coordinate-time discontinuity, and local precision survives frame changes.

### Stage 2 — Sublight interstellar transit (separate feature)

- Choose the cruise model: parent-frame restricted trajectories, patched
  systems, or another explicit approximation; use detailed local N-body only
  near an active system.
- Specify propulsion, navigation, arrival/departure hazards, and whether
  relativistic kinematics and proper-time clocks are in scope.
- If relativistic speeds matter, add the appropriate kinematic model and
  frame-aware time dilation rather than extending Newtonian acceleration.
- Validate long-duration cruise, system transitions, save/replay, and the
  Newtonian/relativistic regime boundary.

**Exit gate:** a ship can travel between two distinct systems with continuous
parent-frame motion and deterministic arrival state.

### Stage 3 — FTL warp (optional, separately gated)

First choose whether FTL is **fiction** or a claimed **physical model**.

- A fictional jump/gate may be an authored content mechanic, but must be labelled
  as such and still use the Stage 1 frame/handoff and time-accounting rules.
- A physical Alcubierre-style warp drive is a general-relativistic metric
  problem, not a Newtonian speed setting. Alcubierre's 1994 solution requires
  exotic matter to generate the distortion
  ([Classical and Quantum Gravity 11, L73–L77, DOI
  10.1088/0264-9381/11/5/001](https://doi.org/10.1088/0264-9381/11/5/001)).
  It needs its own metric, energy-condition, causality, stability, and validation
  research. It is not a Stage 0–2 implementation detail.

**Exit gate:** an approved physical or fictional specification exists; no FTL
claim is made merely because the Newtonian integrator permits a large `v`.

## 6. Validation checklist for the later work

1. **Terminology:** no API or UI calls time warp “FTL” or “interstellar jump.”
2. **Time-warp invariance:** the same fixed-step trajectory at different warp
   factors for the same simulated duration; overload/backlog behaviour is explicit.
3. **Clock separation:** coordinate time, ship proper time, and warp factor are
   independently observable; changing warp does not introduce a relativistic
   clock offset.
4. **Frame round trips:** local ↔ system ↔ galactic transforms preserve local
   precision and include origin velocity and epoch.
5. **Handoff continuity:** parent-frame position, velocity, and coordinate time
   are continuous across active-system changes.
6. **Determinism:** snapshots and replays restore frame identity, catalog epoch,
   local state, proper time where applicable, and accumulator/warp state.
7. **Physics scope:** diagnostics identify when Newtonian gravity/kinematics is
   outside its validity regime; no FTL behaviour is inferred from them.

## Sources and internal references

- OpenStax, *University Physics Volume 3*, §5.3, “Time Dilation” (proper time,
  `gamma`, and frame-dependent time intervals):
  https://openstax.org/books/university-physics-volume-3/pages/5-3-time-dilation
- Miguel Alcubierre (1994), “The warp drive: hyper-fast travel within general
  relativity,” *Classical and Quantum Gravity* 11, L73–L77:
  https://doi.org/10.1088/0264-9381/11/5/001
- Emil Axelsson, Jonathas Costa, and Cláudio Silva (2017), “Dynamic Scene Graph:
  Enabling Scaling, Positioning, and Navigation in the Universe”:
  https://doi.org/10.1111/cgf.13202
- NASA Science, “What is a light-year?”:
  https://science.nasa.gov/exoplanets/what-is-a-light-year/
- `docs/research/integrator.md` — fixed-step time warp, barycentric state, and
  warp-invariance testing.
- `docs/research/relativistic.md` — the boundary between Newtonian/1PN gravity
  and relativistic kinematics; no world-clock time dilation.
- `docs/adr/0002-units-and-frames.md` and `docs/adr/0011-eva-nested-frames.md` —
  current f64 physics, presentation-origin, and nested-frame boundaries.
