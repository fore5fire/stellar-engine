# Autopilot and NPC Ship AI: Docking, Rendezvous, Travel on the `ShipIntent` Seam

**Status:** Research brief / specification. No engine or demo code.
**Scope:** Autopilot for dock / rendezvous / travel and NPC ship behaviour
(patrol, trade runs, flee, escort), built entirely on top of the
`ShipIntent` seam specified in `docs/research/gamepad.md` §3 and the
docking navigation math in `docs/research/docking-nav.md`. Manual
docking and the ADR-0006 capture gates are taken as already specified;
this document does not re-litigate them.
**Inputs read:** `docs/research/gamepad.md` (ShipIntent seam, producer /
consumer schedule, trap list), `docs/research/docking-nav.md`
(relative state, Hill/Clohessy–Wiltshire, staged guidance, Hohmann,
braking curve, HUD), `docs/PLAN-v0.2.md` §1 (autopilot deferred;
approach-assist is the only v0.2 stretch, Wave 4 W4.1), §2.2 (docking),
§2.4 (snapshot/replay determinism), `docs/adr/0006-contacts-and-attachments.md`
§2 (capture gates, dwell, pinning, undock), `docs/research/determinism.md`
(bitwise replay, integer step clock, seeded RNG), and
`crates/stellar-demo/src/main.rs` constants `THRUST = 3000 m/s²`,
`SUBSTEP = 1.0 s`.

> **Plan status, stated once.** PLAN-v0.2 defers "autopilot travel / full
> rendezvous planner" and ships at most an approach-assist in Wave 4.
> This brief specifies the full design so the assist, the player
> autopilot, and NPC AI land as one mechanism rather than three. Nothing
> here authorises building full auto before manual docking is verified.

---

## 0. TL;DR

1. **One seam, per ship.** Every ship — player or NPC — produces exactly
   one `ShipIntent` per physics substep and physics reads exactly that.
   `ShipIntent` (gamepad.md §3.1: `thrust: Vec3`, `attitude_rate: Vec3`,
   `boost`, edge fields, `source`) contains no device, entity, or Bevy
   type. Autopilot and keyboard are indistinguishable downstream; an NPC
   is a ship whose producer is a state machine instead of a device.
2. **One primary guidance law, two far-field tools.** Near the target:
   **PD + gravity compensation** in the barycentric f64 frame
   (`a_thrust = a_des − a_grav(ship)`), targeting a *predicted intercept
   point* and the target's velocity, with a braking-curve acceleration
   cap. Far from the target: **period matching** (prograde/retrograde
   phasing burns, docking-nav §5.1) and, only when Δv is scarce,
   **Hohmann / Lambert** transfer burns (docking-nav §5.3). **Pure
   pursuit** (aim at the target's *current* position) is demoted to a
   last-resort steering fallback: it tail-chases and overshoots in
   gravity.
3. **One state machine.** `Approach → Align → Capture → Dock` (with
   `Far`, `Hold`, `Abort`, `Docked` around it), hysteresis on every
   guard, timers counted in integer substeps, every transition a pure
   function of `(state, world, config, step_count)`. Capture itself is
   not the autopilot's decision — it is ADR-0006's gates; the autopilot
   only flies into them with margin.
4. **Determinism rule (the load-bearing one).** Autopilot is a pure
   function of authoritative state: `intent = f(world, ship_id,
   autopilot_state, config, step_count)`. No wall clock, no `Time`,
   no unseeded RNG, no `HashMap` iteration, no f32/`FrameOrigin`,
   no device state. Given the same initial snapshot and the same
   sequence of commands, replay reproduces the intent stream bitwise —
   so replay needs to store *commands*, not intents.
5. **No graph pathfinding.** In a gravity field a node is not a place,
   it is a `(position, velocity, time)` triple, and edge cost depends
   on orbital energy, not adjacency. Planning is a sequence of
   **intercept points** joined by Kepler/CW arcs (Hohmann or Lambert
   per leg), validated by forward simulation, replanned every substep.
   A graph may rank *which body/orbit shell next*; it must never emit
   a trajectory.
6. **Human override always wins, instantly, and is never blended.**
   Assist suggests; full auto flies; any human thrust input cancels
   full auto in the same substep and requires explicit re-arm. Blending
   two producers' thrust vectors is forbidden (gamepad.md §3.2 merge
   rules already make the autopilot an exception to merging).

---

## 1. The seam, generalised to N ships

### 1.1 What gamepad.md already fixed

- `ShipIntent` is frame-scoped, written only by producers, consumed
  once by `apply_ship_intent` (attitude + edge actions) and by
  `apply_thrust` per substep from the frozen frame value. Producers
  never read `ButtonInput`/`Gamepad` in physics; `apply_thrust` never
  reads devices, and must **not** `normalize()` the thrust vector
  (analog magnitude is the whole point).
- `reset_intent` runs first every frame: no stale thrust after a
  disconnect, a released key, or a dropped capture.
- Autopilot is the exception to the add-and-clamp merge: it runs
  first and human producers skip writing while `AutopilotActive` is
  set (except pause). "Autopilot overrides the stick" is one decision,
  not a merge subtlety.

### 1.2 What the current shape cannot express: NPCs

The shipped design has one `ShipIntent` *resource* — one ship, the
player. NPCs need one intent per ship per substep, selected by a
per-ship arbiter. Decision needed from the implementer (this brief
recommends, does not freeze):

- **Per-ship intent store, deterministic order.** Replace the single
  resource with a `BTreeMap<BodyId, ShipIntent>` (or an equivalent
  per-entity component keyed by `BodyId`) owned by the demo/engine
  adapter. `BTreeMap`, never `HashMap`: iteration order is part of
  the result (determinism.md §2). The player keeps a named alias for
  HUD/debug; physics does not care which ship is the player.
- **Generalise `apply_thrust`.** Signature becomes
  `apply_thrust(state, ship_id, intent, orientation_of_ship_id)` —
  same math (`rotate(intent.thrust) · THRUST · (boost ? BOOST : 1)`),
  always assigning `external_accel`, zero when thrust is zero. It
  still reads no device and no `Time`. Physics (`stellar-physics`)
  stays Bevy-free and intent-agnostic: it only ever sees
  `external_accel` on a `Body`. Autopilot core code that operates
  purely on `PhysicsWorld` f64 state can therefore live in
  `stellar-physics` (headless-testable, like the CW/Hohmann helpers
  docking-nav implies) with the demo owning behaviour *configuration*
  and UI. Behaviour FSMs that reference stations/cargo by content ID
  stay demo-side.
- **Attitude is per-ship state too.** `ShipControl::orientation` today
  is the player's kinematic attitude. An NPC needs its own orientation
  state, advanced once per substep by the same attitude-rate
  integration, and its thrust rotated by *its* orientation. A ship
  whose attitude lags its guidance by a frame will burn in the wrong
  frame; the substep loop (§1.3) is what makes this tractable.

### 1.3 Frame-sampled devices, substep-sampled autonomy

Gamepad.md's traps 2–3 (poll `Gamepad` per substep, integrate look
per substep) exist because device state updates once per `PreUpdate`
and `just_pressed` is frame-scoped. Autopilot polls *world state*,
which is only true at a substep boundary — the opposite constraint.
Therefore:

- **Human producers** stay frame-sampled and frozen, exactly as
  specified. At warp 1–10 that is fine; at warp 1000 a human intent
  is already a coarse hold.
- **Autopilot producers** are evaluated **once per physics substep,
  inside the substep loop, before `world.step(dt)`**, reading the
  live `PhysicsWorld` and writing that substep's intent immediately.
  A frozen frame intent at warp 1000 would be up to 8000 substeps
  stale — at 10 m/s relative velocity a 1 s-old port target is already
  10 m wrong, 10× the capture gate (docking-nav §5.2). Substep
  evaluation is not an optimisation; it is what makes closed-loop
  guidance correct at all.
- **Arbiter, per ship, per substep:** exactly one source wins:
  `Safety/Abort > Human override > Autopilot > Assist > None`.
  The arbiter is a pure function of `(ship state, input flags)` and
  is the only place "who flies" is decided. See §7 for the
  human-in-the-loop tiers.

This preserves gamepad.md's core invariant — one consumer, intent
frozen for the duration of one integration step — by shrinking the
"frame" for autonomy to one substep.

---

## 2. Guidance laws

All guidance is computed in **barycentric f64** from live `PhysicsWorld`
state (docking-nav §2): `ρ = x_ref − x_port`, `v_rel = v_ref − v_port`,
with `x_port, v_port` re-derived every substep from the carrier
(`x_c + R_c·offset`, `v_c + ω × r`). Never cache a port position,
never compute in `FrameOrigin`/f32 space. Guidance models (CW,
Kepler, Hohmann) are *predictors*; the Yoshida-4 n-body stepper is
the only integrator.

### 2.1 Pursuit (pure) — fallback only

Steer the velocity vector along the line of sight to the target's
**current** position:

```
LOS = (x_target − x_ship) / |x_target − x_ship|
v_des = V_close · LOS        // V_close from braking curve, §2.2
```

Known defects, all worse in gravity than in air [9]: it degenerates
into a tail-chase (longer flight, more Δv), demands more manoeuvre
than proportional laws, and — decisively here — aims at where the
target *is*, while the target moves at ~8.17 km/s. Pursuit of a
station is pursuit of a moving point; the ship perpetually re-aims
at a stale position and never matches velocity. **Use only as:**
(a) a degraded fallback when no velocity/intercept estimate exists,
(b) an NPC "chase" behaviour at low fidelity, and (c) steering
toward an *intercept point* (§5), never toward the body itself.
Pursuit of a predicted point with PD (§2.2) is lead pursuit, not
pursuit, and is the correct thing.

### 2.2 PD + gravity compensation — the near/far workhorse

The default law for `Approach`, `Align`, `Capture`, formation
keeping, patrol, trade transfers, and flee. Define a desired
inertial acceleration from position and velocity errors against a
**moving target state** (intercept point with its velocity, or the
live port state):

```
e   = x_des(t) − x_ship
ė   = v_des(t) − v_ship          // = v_rel error, sign as written
a_des = Kp · e + Kd · ė          // desired NET acceleration
a_thrust = a_des − a_grav(x_ship)   // gravity compensation
a_thrust = clamp(|a_thrust|, ≤ a_cap)   // braking curve, §2.4
```

- **Gravity compensation is the point.** The integrator adds
  gravity and `external_accel` independently. If guidance is asked
  for a net `a_des` and thrust is set to `a_des` alone, the ship
  also feels gravity — near a planet it accelerates ~66.7 m/s²
  toward the planet regardless of what PD asked for, and the loop
  fights gravity with position error until it either falls in or
  saturates (the "gravity well capture" failure, §6.2). Subtracting
  `a_grav` — the acceleration the integrator is about to apply to
  this body, read from the same acceleration evaluation
  (`compute_accelerations` excluding `external_accel`), never a
  cached or hand-approximated vector — makes thrust deliver the
  commanded net acceleration. Recompute every substep; gravity at
  the ship changes as the ship moves, and a stale vector is a
  systematic bias.
- **Do not double-compensate.** In the inertial form above, gravity
  compensation is the *full* local gravity. In a Hill/CW
  formulation (docking-nav §3), the gravity gradient and centrifugal
  terms are already inside the CW dynamics, so the compensator is
  only the *differential* (tidal) term — subtracting full gravity
  there double-counts. This brief standardises on the inertial PD
  for implementation (one code path, one compensation source) and
  reserves CW for *prediction* and far-phase phasing (§2.3, §5).
  Pick one frame per computation and write down which.
- **Gains.** `Kp = ω_n²`, `Kd = 2ζω_n`. Start `ζ ≈ 1.0–1.4`
  (slightly overdamped: no overshoot into the capture gate),
  `ω_n` modest — `0.05–0.2 s⁻¹` in terminal approach (settling
  time ~5–20 s, well above the 1 s substep), larger only in the
  far phase where errors are kilometres and the braking cap, not
  the gains, limits response. Discrete stability with a 1 s
  explicit substep demands `ω_n · dt ≲ 0.3` in practice; treat
  `ω_n·dt > 1` as a bug, not a tuning choice. No integral term:
  integral windup under thrust saturation is a classic dock-overshoot
  cause, and gravity compensation already removes the steady-state
  bias an integrator would be chasing. If a future law needs
  integral action, it needs anti-windup and a saturation test.
- **CW coupling the gains cannot ignore.** In the near field the
  axes are coupled (docking-nav §3): a radial burn changes period
  and drifts along-track; an along-track burn of `Δv` excites a
  radial oscillation of amplitude `~Δv/n` (10 m/s → ~1.2 km).
  Inertial PD does not see this coupling, but the *state machine*
  must: kill lateral velocity before axial velocity, do cross-track
  early (it oscillates at period `n`, i.e. ~769 s in the reference
  case), and never interpret a radial error as fixable by a purely
  radial burn without expecting along-track drift. PD is a local
  corrector; phasing is a separate phase (§3).
- **From world accel to `ShipIntent`.** `a_thrust` is world-frame;
  rotate by the ship's inverse orientation into ship-local,
  divide by `THRUST · (boost ? BOOST : 1)`, clamp length to 1.0.
  Attitude is a separate, slower loop: desired forward = direction
  of `a_thrust` (or, in `Align`/`Capture`, the approach axis), and
  `attitude_rate` is a PD on the quaternion error between current
  and desired orientation, clamped to a max rate. Never set thrust
  in a frame the attitude loop has not reached without scaling
  thrust by the cosine of the misalignment — a full-thrust burn
  30° off the desired vector is a lateral error generator.
- **Proportional navigation, as a lateral add-on only.** PN sets
  lateral acceleration `a_n = N · V_c · Λ̇` with `N = 3–5` to null
  line-of-sight rotation [10]. It is the right shape for intercept
  geometry and for NPC chase, but `Λ̇` needs a finite difference of
  LOS over the substep (store previous LOS in `AutopilotState`,
  never read a frame delta), and docking needs *velocity match*,
  not just zero LOS rate. Use PN only as the lateral component of
  `Approach` when closing fast, blended into the PD velocity
  command — never as the capture law.

### 2.3 Hohmann intercept and Lambert — far field, Δv only

For two coplanar circular orbits about a central mass `μ` (docking-nav
§5.3, [7]):

```
a_t = (r_1 + r_2)/2
Δv₁ = √(μ/r₁) · ( √(2r₂/(r₁+r₂)) − 1 )
Δv₂ = √(μ/r₂) · ( 1 − √(2r₁/(r₁+r₂)) )
TOF = π√(a_t³/μ)        // plus up to one target period of phasing wait
```

Reference case (μ = 6.67430e13): 1.00e6 → 1.30e6 m costs
1001 m/s over 474 s + phasing. **Hohmann is a Δv budget and a
first-burn direction, never open-loop steering**: its assumptions
(coplanar, circular, planet-only gravity, impulsive burns at exact
tangent points) are all false in the n-body demo, and the binary
stars pull ~0.18 m/s² at the station (docking-nav §1). After the
first burn, close the loop with period matching and PD (§2.2).

**Generalisation — Lambert's problem** [8]: given current position
`r₁`, a target *intercept point* `r₂`, and a chosen time of flight
`T`, solve the two-body boundary-value problem for the `Δv` that
reaches `r₂` at `T`. This subsumes Hohmann (circular, coplanar,
`T = π√(a_t³/μ)`) and handles eccentric/non-coplanar legs. Use it
to generate a candidate transfer, then execute it as two PD
execution windows (burn to the Lambert velocity, coast, burn to
target velocity) with replanning. Lambert's theorem (TOF depends
only on `r₁`, `r₂`, chord length, and `a`) is what makes TOF a
free parameter to trade against Δv.

**Decision rule (no fuel in v0.2).** If range ≲ a few ×
`a_brake·T²` and time matters, direct PD thrust with the braking
curve beats Hohmann on time at comparable Δv (docking-nav §5.3
table). Hohmann/Lambert wins only when the ship is on a *different
orbit* (radius/eccentricity/period mismatch, not just phase) and
Δv is the scarce resource — i.e. after a fuel model lands. The
autopilot must implement the rule, not always do Hohmann.

### 2.4 Braking curve and acceleration cap

Every law's output passes through one cap, computed from current
range (docking-nav §5.4):

```
v_allow(range) = min(v_max, k · range),   k ≈ 0.1–0.2 s⁻¹
a_cap(range)   = min(THRUST, 0.1 · range_m)   // m/s²
```

`k = 0.15`: 15 m/s at 100 m, 1.5 m/s at 10 m (exactly the capture
speed gate), 0.15 m/s at 1 m. The `a_cap` form guarantees a 1 s
substep pulse moves ≤ 0.05 m at 1 m range — inside the gate —
whereas one full-thrust substep is `Δv = 3000 m/s` and up to
1500 m of displacement (docking-nav §1). **Analog fractional
thrust is mandatory**: `external_accel` is piecewise-constant over
the substep, so fractional throttle is free; binary keys at 1 s
substeps cannot pass the capture gates. The cap applies per axis
in the *target frame* (axial and lateral separately), and lateral
error must be shrinking before axial approach is allowed below
~10 m.

---

## 3. Docking / rendezvous state machine

States are the unit of behaviour. Each state names: entry guard,
guidance law, exit guard. **Hysteresis is mandatory**: exit
thresholds are stricter than entry thresholds (e.g. enter `Align`
at `|v_rel| ≤ 10 m/s`, leave it only at `≤ 1.0 m/s` *and* alignment
`≤ 2°`), otherwise the machine chatters between states every
substep and the thrust chatters with it. Timers are integer
substep counts in `AutopilotState`; `Abort` is reachable from
every state except `Docked`.

```
            ┌──────────────────────────────────────────────────┐
            │                                                  ▼
   Idle ──► Far ──► Approach ──► Align ──► Capture ──► Docked
            ▲         ▲  │         ▲  │         ▲
            │         │  ▼         │  ▼         │
            └─────────┴── Hold ◄───┴── Hold ◄───┘   (Abort from any)
```

| State | Entry guard | Guidance | Exit guard |
|---|---|---|---|
| **Idle** | No command / disengaged | Zero intent; attitude hold | Command issued → `Far` (or `Approach` if already in gate) |
| **Far** | Command to a port/body; range ≳ 50 km or period mismatch > threshold | Period matching (§2.3, §5.1): prograde/retrograde phasing burns; Hohmann/Lambert first burn if Δv-scarce rule fires; else direct PD at braking cap | Drift rate ≈ 0 and range ≤ 20 km → `Approach`. Timeout (e.g. 4 periods without convergence) → `Hold` |
| **Approach** | Drift rate ≈ 0, range ≤ 20 km | PD + gravity comp toward a *predicted intercept point* (§5), lateral-first, braking-curve cap. PN lateral add-on optional when closing fast | Range ≤ 200 m **and** `|v_rel| ≤ 5 m/s` → `Align`. Predicted miss > threshold or range increasing for `N` substeps → `Abort` |
| **Align** | In gate, slow | PD to station-keep at 50–100 m standoff on the port axis; kill lateral velocity first, then axial; attitude PD to approach axis (internal margin: ≤ 2°, vs 5° gate) | Lateral ≤ 0.5 m **and** `|v_rel| ≤ 1.0 m/s` **and** alignment ≤ 2° for `N` consecutive substeps → `Capture`. Lateral growing → `Approach` (re-approach, not abort) |
| **Capture** | Aligned, slow, at standoff | Final PD: axial-only approach along port axis, `v_allow` cap, station-keep inside 10 m; zero intent is a valid output (hover) | ADR-0006 capture gates pass for dwell 1.0 s → `Docked` (physics attaches; autopilot relinquishes). Any gate failure for `N` substeps → `Align`. Overshoot past port (`ρ·axis < 0`) → `Abort` |
| **Docked** | Physics `Attachment` exists | Zero intent; thrust ignored by physics while pinned (ADR-0006 §2.4) | Undock command → `Idle` with separation velocity from physics; autopilot does not command separation itself |
| **Hold** | Timeout, target lost, or operator request | Station-keep at current relative state (PD, gravity-compensated, `v_des = v_port`); do not chase | Operator / re-plan → `Far` or `Approach` by range |
| **Abort** | Predicted miss, contact, target lost, well-capture detection (§6.2), human override | PD away from target along +axis, brake to `|v_rel| ≤ 5 m/s`, then `Hold` | `|v_rel|` small and operator re-arms → `Idle` (never auto-resume into `Capture`) |

Design notes:

- **Approach → Align → Capture is a velocity rendezvous, not a
  position rendezvous.** Every guard is on `v_rel`, lateral error,
  and alignment — never on position alone (docking-nav §0.1).
  Matching the port's position at any other velocity is a collision
  at 8.17 km/s.
- **The autopilot never decides capture.** It flies to stricter
  internal margins (1.0 m/s vs 1.5 gate, 2° vs 5°, 0.5 m lateral)
  and the frozen ADR-0006 gate + dwell does the rest. If the
  implementer wants the extra `ρ·axis > 0` and `v_rel·axis ≤ 0`
  dwell guards from docking-nav §4.1, that is an ADR amendment,
  not an autopilot change.
- **Axis convention trap (docking-nav §4.1).** The ship's `+Z` is
  forward (thrust direction); the alignment gate uses the docking
  *interface* normal. The autopilot must command attitude against
  the interface normal as defined in `ApproachState` — pick the
  convention in `attachment.rs`, document it, and test it. An
  autopilot that aligns `+Z` parallel to the outward port axis
  flies backwards into the port and is *rejected* by the gate.
- **Re-entry is cheap, resume is not.** Falling back
  `Capture → Align → Approach` is normal. Re-entering `Capture`
  after `Abort` requires explicit re-arm (§7); an abort that
  auto-resumes is an oscillation generator.

---

## 4. NPC ship AI on the same physics

NPCs are ordinary `Body`s. They use the same Yoshida-4 integrator,
the same `apply_thrust` math, the same contact solver and the same
ADR-0006 capture gates. **No kinematic cheating**: no teleporting
to waypoints, no velocity overwrites, no special gravity exemption.
An NPC that "docks" does so by passing the same gates a player
passes, and an NPC that crashes slides/impacts like any body. This
is the v0.2 §0 architectural decision applied to AI — if an NPC
needs physics the player doesn't have, the physics is missing,
not the NPC.

Each NPC owns: an `AutopilotState` (FSM + timers + seeded RNG state),
a behaviour config (gains, caps, perception range, replan interval
in substeps), and a per-substep intent arbiter (§1.3). Behaviours
are compositions of the §2 laws and the §3 machine, not new laws.

| Behaviour | Structure | Guidance |
|---|---|---|
| **Patrol** | Waypoint *orbit segment* loop: a set of phase points on a chosen orbit (radius, period) around a body, not fixed Cartesian points (a fixed point in a gravity field is not on any orbit) | PD + gravity comp to the next intercept point on the orbit; hold target speed; at each phase point, advance when within gate. Replan if period mismatch grows |
| **Trade run** | Sequence: dock at A (§3) → undock (separation velocity from physics) → transfer → dock at B | Far/Hohmann per §2.3 decision rule; `Far → Approach → Align → Capture` at each end. Cargo/route is FSM payload only; no physics effect. Seeded RNG picks destination from a fixed-order list |
| **Flee** | Threat-relative: desired velocity away from threat, with escape check (is the ship falling into a well? §6.2) | PD + gravity comp toward an intercept point on the far side of the threat; raise orbit (prograde) if threat is below/inner, else brake. Replan if closure rate worsens for `N` substeps |
| **Escort** | Formation offset in the lead's LVLH frame (docking-nav §2.3: R-bar/V-bar/normal), velocity-matched | CW-aware PD to the formation intercept point, lateral-first; separation safety radius enforced by the cap, not by teleport. If lead lost (out of perception range), fall back to pursuit of the lead's predicted intercept point, then `Hold` |

Fidelity/difficulty knobs, all expressed as intent-space limits so
they cannot break determinism or physics: max acceleration fraction
of `THRUST`, PD gains, perception range (target state beyond range
is "lost"), replan interval, and seeded gain jitter. Two NPCs with
identical config and identical initial state must produce identical
intent streams; behaviour differences come from config and state,
never from iteration order or wall clock.

NPCs also dock, undock, and are captured by the same `Attachment`
machinery. An NPC in `Docked` is pinned like the player; a trade
NPC's route state lives in its `AutopilotState` snapshot section so
a save/load mid-route replays identically (ADR-0007).

---

## 5. Pathfinding in a gravity field: intercept points, not graphs

### 5.1 Why graph pathfinding (A\* / Dijkstra on a spatial grid) is wrong here

1. **A node is not a place.** In a gravity field, arriving at a
   position with the wrong velocity is not progress — it is a
   different orbit. A path through positions `[p₀, p₁, …, pₙ]`
   carries no information about the velocities that make each leg
   cheap or even possible. The true state is 6D `(x, v)` (plus
   time); a spatial graph collapses it to 3D and discards the
   dimension that costs Δv.
2. **Edge cost is not static.** The Δv to go from `pᵢ` to `pᵢ₊₁`
   depends on the ship's orbital energy, eccentricity, phase, and
   *when* it arrives — a moving target's intercept point moves
   with the chosen time of flight. A\* needs a fixed, admissible
   heuristic; in a gravity field the Euclidean distance is a lower
   bound on distance but says nothing about Δv or time, so the
   search either explodes or returns a path whose cost model is
   fiction.
3. **Straight lines are unaffordable.** Grid paths are piecewise
   straight; in a gravity well a straight line to a point 10 km
   away is a trajectory that falls toward the planet. The natural
   "edges" are Kepler arcs, not chords, and a chord's sagitta
   (`~½·a_rel·Δt²`) already breaks the collision approximation
   inside one substep (PLAN-v0.2 §2.1 traps).
4. **The graph goes stale.** N-body perturbations (binary stars,
   other planets) shift every orbit continuously. A precomputed
   graph is a snapshot; the first replan that matters is the one
   after the first perturbation. Closed-loop replanning from live
   state (§2) is not an optimisation on top of a graph — it is a
   replacement for it.

### 5.2 Intercept points instead

Plan in the *time* domain:

1. **Choose a time of flight `T`.** From range, braking curve, and
   a Δv budget (Hohmann `TOF = π√(a_t³/μ)` as the far-field
   anchor, direct-thrust time as the near-field anchor).
2. **Predict the target's intercept point** `x_target(t₀ + T)` by
   propagating the target (Kepler predictor for a dominant body,
   CW for near-field relative motion, docking-nav §3). Prediction
   is a pure function of the current snapshot and `T`; never
   propagate a planet-only Kepler orbit *open-loop* over many
   periods — re-predict every substep from live state.
3. **Solve for the transfer.** Hohmann if the leg is a circular
   radius change (Δv budget, §2.3); Lambert if it is general
   (eccentric, non-coplanar, specified `T`) [8]. The solution is
   a `(position, velocity, time)` triple — a waypoint in the only
   sense that is meaningful here.
4. **Validate by forward simulation.** Clone the world state,
   propagate the candidate with the actual PD law at fixed `dt`
   for `T`, and check: minimum distance to bodies vs radii +
   margin, capture-gate feasibility at the end, Δv total vs budget.
   A candidate that fails validation is rejected *before* any
   thrust is commanded. This is the graph's "is the edge traversable"
   check, done honestly.
5. **Execute closed-loop.** The first burn is a PD execution
   window toward the Lambert velocity; the coast is monitored;
   the intercept point is re-predicted and the Lambert solution
   re-solved every substep (or every `N` substeps, config). The
   plan is a *proposal*; the feedback loop is the authority.

A graph is permitted in exactly one degraded role: a **topological
skeleton** over bodies/orbit shells ("go from the inner planet's
orbit to the outer station's orbit") to choose *which* transfer to
plan. It ranks destinations; it never emits a trajectory, a
waypoint, or a cost that guidance trusts.

---

## 6. Determinism, and failure modes

### 6.1 The determinism rule (restated as a contract)

> Autopilot is a pure function of authoritative state:
> `intent = f(world, ship_id, autopilot_state, config, step_count)`,
> evaluated in f64, in a fixed `BTreeMap<BodyId, _>` order, with
> all randomness drawn from a seeded integer RNG state stored in
> `autopilot_state`. No `Time`, wall clock, `HashMap` iteration,
> f32/`FrameOrigin`, device state, or unseeded RNG may influence
> the output.

Consequences, all required:

- **Replay stores commands, not intents.** A replay log is
  `(initial snapshot, step_count, command sequence)`; the FSM
  re-derives every intent bitwise. If the autopilot needs a
  non-re-derivable input, it is not an autopilot input — it is a
  bug (determinism.md §7).
- **Integer clock.** Timers, replan intervals, and dwell counts
  use `step_count` (integer), never `sim_time_s` (a derived float
  that accumulates rounding) and never frame counts.
- **Snapshot includes `AutopilotState`** (FSM state, timers,
  previous LOS for PN, RNG state, RNG-driven route choices) in
  the demo snapshot section (ADR-0007), with `serde(default)` so
  older saves load. `ShipIntent` itself is *not* persisted
  (gamepad.md §3.2: re-derived; `external_accel` forced to zero
  on load).
- **Tests that prove it:** `replay_determinism` (1000 fixed
  substeps from a snapshot, twice, bitwise); a two-process run of
  the same script; `autopilot_capture` (full `Approach → Dock`
  from a fixed initial state passes ADR-0006 gates headlessly);
  gain-sweep tests that fail if any tested gain set oscillates
  (bounded overshoot assertion).

### 6.2 Failure modes

| Failure | Cause | Signature | Mitigation in this design |
|---|---|---|---|
| **Oscillation / limit cycle** | PD gains too high for 1 s explicit substep (`ω_n·dt ≳ 1`); saturation + deadband chatter; no hysteresis between states | Thrust flips sign every substep; range oscillates around a setpoint; state flaps `Align ↔ Approach` | `ω_n·dt ≲ 0.3`; hysteresis on all guards; `N`-consecutive-substep dwell before transitions; no integral term; acceleration cap (§2.4) |
| **Gravity-well capture** | Gravity compensation omitted, stale, or dominant-body-only in a two-body field; Hohmann ellipse periapsis below planet radius; prograde burn toward a well; PD target inside a well | Altitude monotonically decreasing despite thrust; `a_thrust` saturates at cap while error grows | Full `a_grav` subtraction recomputed per substep (§2.2); periapsis check in forward-simulation validation (§5.2); `Abort` guard: altitude/energy decreasing for `N` substeps → brake + `Hold`, never "push harder" |
| **Overshoot / gate miss** | Full thrust for one substep (`Δv = 3000 m/s`); braking curve violated; attitude lag burns laterally | Ship passes through the capture gate at speed; lateral error grows in final metres | Braking curve + `a_cap(range)` (§2.4) as the single funnel for all laws; attitude-alignment thrust scaling (§2.2); lateral-before-axial ordering (§3) |
| **CW coupling surprise** | Radial burn → along-track drift; along-track burn → radial oscillation `~Δv/n`; treating LVLH components as inertial velocities | Ship "corrects" radially and drifts away along-track; apparent velocity in HUD disagrees with true `v_rel` | Inertial PD only (§2.2); CW used for prediction only; `Align` kills lateral velocity before axial (docking-nav §3, §5.2) |
| **Stale-target chase** | Aim at stored port position; frame-frozen intent at high warp | Prediction error grows with relative speed (10 m at 10 m/s, 1 s old); perpetual re-aiming | Substep evaluation (§1.3); intercept-point prediction re-solved every substep (§5.2) |
| **Windup / saturation lock** | Integral term (if added) or PD demanding > cap for many substeps | Thrust pinned at max long after error reverses | No integral term by default; if integral is ever added, anti-windup + saturation test |
| **Axis-convention rejection** | Aligning ship `+Z` (forward) to the outward port axis | Autopilot "succeeds" and the gate rejects every attempt; ship faces away from its docking face | Interface-normal convention fixed in `attachment.rs` and tested (docking-nav §4.1) |
| **Dwell never accumulates** | Ship coasts through the 1 m gate at 1.5 m/s (1.5 m per substep) | Capture status flickers PASS/FAIL, dwell resets | `Capture` station-keeps at `\|v_rel\| ≲ 0.5 m/s` *before* the final metre; dwell is sim time, accumulated in physics, not frames (docking-nav §4.1, §7.9) |

---

## 7. Human-in-the-loop: assist vs full auto

Four tiers, one arbiter (§1.3). The tiers differ in *who writes
intent*, never in guidance math — assist and full auto run the
same `compute_intent`; assist just discards the thrust.

| Tier | Name | What it does | Human authority |
|---|---|---|---|
| 0 | Manual | HUD only (docking-nav §6). Autopilot computes nothing visible | Full |
| 1 | Advisory | Shows the guidance recommendation: suggested burn direction, target velocity vector, drift rate, predicted Δv/TOF, FSM state if engaged | Full; nothing is commanded |
| 2 | Assist | Autopilot writes intent **only while the human holds an engage control** (e.g. hold-to-assist); releasing the control returns control immediately, same substep | Instant; no re-arm needed |
| 3 | Full auto | Autopilot runs first; human producers skip (except pause). Any human thrust/attitude input cancels to tier 0 and latches disengaged until explicit re-arm | Instant cancel; re-arm is explicit |

Rules that must not be negotiated away:

- **No blending.** Human and autopilot thrust are never added,
  averaged, or clamped together. The arbiter picks one source.
  Blending is how two controllers fight into saturation and how
  a human's correction becomes a smaller version of the
  autopilot's mistake (gamepad.md §3.2 already forbids it for
  devices; autonomy is no different).
- **Cancel is a substep, re-arm is a deliberate act.** Any
  non-zero human thrust/attitude input while in tier 3 zeroes the
  autopilot's authority for that substep and latches
  `AutopilotActive = false`. Re-engaging requires the explicit
  engage action and a guard check (target valid, not in `Abort`).
  A cancel that auto-resumes is a surprise, and surprises at
  1.5 m/s from a port are collisions.
- **Warp discipline.** Full-auto `Capture` requires warp 1
  (substep evaluation makes higher warps *correct*, but a human
  who cannot see or interrupt the final metre has no business at
  warp 1000 — the HUD dwell progress is sampled from physics
  state, not frames, so it stays truthful, but the human's
  reaction time does not scale with warp). `Far`/`Approach` may
  allow higher warp with the same cancel rule.
- **Transparency.** The HUD always shows: tier, FSM state, target
  (port/body), current intercept point and TOF, braking-curve
  `v_allow` vs actual closure, and per-gate capture status with
  the failing gate named (docking-nav §6). An autopilot the
  human cannot read is a black box flying a ship into a station.
- **Assist must be honest about its limits.** Advisory mode
  displays the braking curve and the period-mismatch drift rate,
  not just range — range alone hides a period mismatch until the
  station is unrecoverable (docking-nav §5.1). A recommendation
  that is wrong (stale prediction, well-capture risk) must be
  labelled, not presented as authority.

---

## 8. Implementation sketch (for the implementing task, not this doc)

1. **Guidance core (headless, f64):** `compute_intent(state, world,
   ship_id, cfg, step_count) -> (ShipIntent, AutopilotState)` —
   PD + gravity comp, braking cap, attitude PD, intercept-point
   prediction (Kepler/CW), Hohmann/Lambert solvers as Δv/TOF
   budget only, forward-simulation validator. Pure, no Bevy.
   Owner: `stellar-physics` (new module) or demo `guidance.rs`
   (Wave 4 W4.1) — decision needed; the purity rule is the same
   either way. Unit tests: gain sweep, gravity-comp equilibrium
   (ship holds position in a gravity field with zero net error),
   Lambert round-trip (propagated solution reaches `r₂` at `T`),
   capture from a fixed initial state.
2. **State machine:** `AutopilotState` FSM (§3) with hysteresis
   tables as data, integer timers, `Abort` from every state.
   Tests: transition table exhaustively, `N`-substep dwell,
   no-chatter assertion under sinusoidal target motion.
3. **Per-ship intent store + arbiter** (§1.2, §1.3): `BTreeMap`
   intents, substep evaluation inside the step loop, generalise
   `apply_thrust`. Tests: two ships, independent intents;
   human-override-wins; cancel latches.
4. **NPC behaviours** (§4): patrol/trade/flee/escort as FSM
   configs over the same core; seeded RNG in state. Tests:
   patrol holds orbit period, trade run completes dock-to-dock
   headlessly, flee increases separation, escort holds offset.
5. **Snapshot:** `AutopilotState` in the demo snapshot section
   (ADR-0007), `serde(default)`. Tests: save mid-`Approach`,
   reload, 1000 substeps bitwise identical.
6. **HUD/tiers** (§7): advisory readouts, assist engage,
   full-auto cancel/re-arm, warp gate on `Capture`. Screenshot
   scenes: `autopilot-approach`, `autopilot-docked`.

---

## References

Internal (authoritative for this project):

- `docs/research/gamepad.md` — `ShipIntent` shape (§3.1), producer /
  consumer schedule and merge rules (§3.2), trap list (§7).
- `docs/research/docking-nav.md` — relative state (§2), Hill/CW
  (§3), capture gates (§4, ADR-0006-frozen), staged guidance
  (§5), braking curve (§5.4), HUD (§6), moving-frame pitfalls (§7).
- `docs/PLAN-v0.2.md` §1 (autopilot deferral), §2.2 (docking),
  §2.4 (deterministic save/load), Wave 4 W4.1 (approach-assist).
- `docs/adr/0006-contacts-and-attachments.md` §2 — ports, capture
  criteria (1.0 m / 0.5 m / 1.5 m/s / 5° / 1.0 s dwell), pinning,
  undock velocity.
- `docs/adr/0007-snapshot-schema.md` — snapshot sections,
  `ShipIntent` re-derived on load, replay.
- `docs/research/determinism.md` — bitwise replay, integer
  `step_count` clock, seeded RNG, fixed-order iteration.
- `crates/stellar-demo/src/main.rs` — `THRUST = 3000`, `SUBSTEP = 1.0`,
  `apply_thrust`.

External:

1. Clohessy, W. & Wiltshire, R. S. (1961), "Relative Motion of
   Earth Satellites", *Journal of the Astronautical Sciences* 8(2)
   (1960, *Journal of the Aerospace Sciences* 27(9):653–658);
   Hill, G. W. (1878), "Researches in the Lunar Theory",
   *American Journal of Mathematics* 1(1). See also
   "Clohessy–Wiltshire equations", Wikipedia:
   <https://en.wikipedia.org/wiki/Clohessy%E2%80%93Wiltshire_equations>
   — CW state-transition matrices and the two-impulse rendezvous
   solution used for §2.2/§5 prediction.
2. Starek, J. A. et al. (2017), "Fast, Safe, Propellant-Efficient
   Spacecraft Motion Planning Under Clohessy–Wiltshire–Hill
   Dynamics", *Journal of Guidance, Control, and Dynamics* 40(2)
   — CW-based planning with safety constraints (§5 validation).
3. Sullivan, Grimberg & D'Amico (2017), "Comprehensive Survey and
   Assessment of Spacecraft Relative Motion Dynamics Models",
   *Journal of Guidance, Control, and Dynamics* — relative-motion
   model generalisation beyond CW.
4. Hohmann, W. (1925), *Die Erreichbarkeit der Himmelskörper*;
   modern exposition and Δv formulas:
   <https://orbital-mechanics.space/orbital-maneuvers/hohmann-transfer/>
   — §2.3 transfer equations.
5. "Lambert's problem", Wikipedia:
   <https://en.wikipedia.org/wiki/Lambert%27s_problem> — two-point
   boundary-value formulation, Lambert's theorem (TOF depends only
   on `r₁`, `r₂`, chord, `a`).
6. NASA, "Reference Equations of Motion for Automatic Rendezvous
   and Capture" (LVLH/CW translational dynamics):
   <https://ntrs.nasa.gov/api/citations/19930020463/downloads/19930020463.pdf>
7. "Pursuit guidance", Wikipedia:
   <https://en.wikipedia.org/wiki/Pursuit_guidance> — pure pursuit
   tail-chase and manoeuvre penalties (§2.1); Lin, C. F. (1991),
   *Modern Navigation, Guidance, and Control Processing*.
8. "Proportional navigation", Wikipedia:
   <https://en.wikipedia.org/wiki/Proportional_navigation> —
   `a_n = N·V_c·Λ̇`, `N = 3–5`, augmented PN with target-acceleration
   compensation (§2.2 lateral add-on); Yanushevsky, R. (2018),
   *Modern Missile Guidance*, 2nd ed.
