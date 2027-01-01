# Docking Navigation: Manual Rendezvous and Capture at a Moving Station

**Status:** Research brief / specification. No engine code.
**Scope:** Navigation math for docking a ship to a station that is itself in
orbit around a pocket planet, in the Newtonian n-body system implemented by
`stellar-physics` (f64, barycentric, Yoshida-4, no drag, no speed cap).
**Inputs read:** `docs/PLAN-v0.2.md` §2.2, `docs/adr/0006-contacts-and-attachments.md`
(§2, the frozen attachment contract), `docs/demo-system.md`,
`crates/stellar-demo/src/main.rs` (`THRUST`, `SUBSTEP`, `apply_thrust`).
**Decision needed from implementer:** adopt the state definitions (§2), capture
gates (§4, as frozen by ADR-0006), and staged guidance (§5). Where this brief
proposes something stricter than ADR-0006, it says so explicitly — ADR-0006
remains the contract; this brief flags interactions the ADR does not resolve.

---

## 0. TL;DR

1. **Docking is a velocity rendezvous, not a position rendezvous.** The
   station moves at ~8.17 km/s in the reference case below. Matching the
   port's *position* while having any other velocity is a head-on collision
   at orbital speed. Every quantity that matters for capture is a *relative*
   quantity computed in the barycentric f64 frame: `ρ = x_ship − x_port`,
   `v_rel = v_ship − v_port`.
2. **The port is a moving point on a moving body.** Its state is derived
   every substep from the carrier's barycentric state:
   `x_port = x_c + R_c·offset`, `v_port = v_c + ω × r`. Never cache a port
   position, never compute it in `FrameOrigin` / f32 `Transform` space.
3. **Capture is frozen by ADR-0006 §2.3:** distance ≤ 1.0 m, lateral ≤ 0.5 m,
   relative speed ≤ 1.5 m/s, alignment ≤ 5°, dwell 1.0 s with all gates
   passing continuously. Capture stores the *residual* pose and does not
   snap or teleport the ship.
4. **Guidance is staged, and in this demo it is mostly direct thrust, not
   Hohmann.** With `THRUST = 3000 m/s²` (demo `main.rs`) a Hohmann transfer's
   ~1000 m/s of Δv costs 0.33 s of burn but 474 s of coast. Hohmann only
   wins when Δv, not time, is scarce — there is no fuel model in v0.2, so
   time wins. Hohmann / prograde–retrograde phasing burns are still the
   right tool for the *far* phase (matching orbital period so the station
   stops drifting away), and Hill/Clohessy–Wiltshire (CW) relative motion
   is the right model for the *near* phase.
5. **The moving-frame trap:** if the player (or a guidance aid) integrates
   or predicts motion in a station-local rotating frame and forgets the
   fictitious forces — Coriolis `2Ω×v`, centrifugal, Euler `α×r` — and the
   gravity gradient, predictions diverge by hundreds of metres in a
   minute. The authoritative integrator must never do this; it integrates
   barycentric f64 only, and rotating-frame math is display/guidance only.

---

## 1. Reference case: concrete numbers

All formulas are given first; numbers use the case requested for this
brief. **Interpretation, stated once:** "station orbit ~1e6 m" is taken as
orbital radius `r = 1.0e6 m` from the planet's centre. If instead 1e6 m is
*altitude* above a planet of radius `R_p ≈ 3e5 m`, then `r = 1.3e6 m` and
the second row of the table applies. Formulas scale as `v ∝ r^−1/2`,
`T ∝ r^3/2`, `g ∝ r^−2`; re-evaluate, don't hard-code.

Planet: `M_p = 1e24 kg`, `μ = G·M_p = 6.67430e13 m³/s²` (with
`G = 6.67430e-11 SI`, `stellar-physics::G`).

| Quantity | `r = 1.0e6 m` | `r = 1.3e6 m` (altitude case) |
|---|---|---|
| Circular speed `v_c = √(μ/r)` | **8170 m/s** | 7165 m/s |
| Orbital period `T = 2π√(r³/μ)` | **769 s (12.8 min)** | 1140 s (19.0 min) |
| Mean motion `n = v_c/r = √(μ/r³)` | **8.17e-3 rad/s** | 5.51e-3 rad/s |
| Gravity at station `g = μ/r²` | **66.7 m/s²** | 39.5 m/s² |
| Escape speed `√2·v_c` | 11554 m/s | 10133 m/s |
| Along-track arc of 1° phase | 17453 m | 22700 m |
| Star gravity at station* | ~0.18 m/s² (common-mode) | ~0.18 m/s² |

\* Binary stars (total 1.5e29 kg at ~2.36e8 m, `docs/demo-system.md`):
`G·M_star/d² ≈ 0.18 m/s²`. It is *mostly* common-mode — the planet feels
nearly the same pull — but the differential across the planet–station
separation is ~1e-3 m/s², the same order as the planet's tidal term across
1 km (§6.4). **Consequence: never propagate a planet-only Kepler orbit to
predict the station.** Read `x_port, v_port` from the integrated
`PhysicsWorld` every substep. Hohmann numbers in §5.3 are planet-only
estimates, useful for Δv budgeting, never for open-loop steering.

Other reference numbers used below:

- Gravity-gradient (tidal) scale: `2g/r = 2μ/r³ = 1.33e-4 s⁻²` per metre
  of radial offset at `r = 1e6 m`. Differential acceleration across
  100 m ≈ 0.013 m/s²; across 1 km ≈ 0.13 m/s²; across 10 km ≈ 1.3 m/s².
  Compare `g = 66.7 m/s²`: the *common-mode* gravity is 500× the
  differential across 1 km. This is why hovering near the station is cheap
  (§6.5) even though the station is in a 67 m/s² gravity field.
- Demo ship: `THRUST = 3000 m/s²` (×4 boost), fixed `SUBSTEP = 1.0 s`,
  binary (on/off) keys, no analog throttle (`apply_thrust`). One full-thrust
  substep is Δv = 3000 m/s and up to 1500 m of displacement. The capture
  speed gate is 1.5 m/s. **Full-thrust, 1 s-substep control cannot hit the
  capture gates.** §5.4 and §7 require analog (fractional) throttle and/or
  a reduced approach substep; without them manual docking is luck, not skill.
- A 10 km radial orbit change changes period by ~11.5 s (1.5%) and
  circular speed by ~41 m/s (§5.1). Phase gain: ~5.4° of orbit per period.

---

## 2. Authoritative relative state (f64, barycentric)

### 2.1 Port state

A `DockPort` (ADR-0006 §2.1) carries: carrier `BodyId`, local `offset`
(m, carrier frame), `frame` (unit quaternion, port-local → carrier-local,
outward axis = +Z), and `angular_velocity ω` (rad/s, in the barycentric
frame; zero for v0.2 stations, math supported). Carrier attitude `R_c` is
identity in v0.2 (`Body` has no attitude field); the general form is kept
so a future `Body.attitude` changes only the lookup.

```
r_world = R_c · offset                       // carrier-local -> barycentric
x_port  = x_carrier + r_world
v_port  = v_carrier + ω × r_world            // point velocity; includes spin
axis    = port.frame · Ẑ   (rotated by R_c)  // unit outward normal
```

All in f64 (`DVec3`/`DQuat`). The approaching ship's docking reference
point is likewise `x_ref = x_ship + approach.frame · point_offset` and
`v_ref` its barycentric velocity (ADR-0006 §2.2/§2.3). `approach.frame` is
supplied in f64 by the demo from `ShipIntent`/control state — never derived
from a render `Transform`.

### 2.2 Relative state

```
ρ    = x_ref − x_port        // f64, barycentric; m
v_rel = v_ref − v_port       // f64, barycentric; m/s — the inertial
                             // time derivative of ρ (dρ/dt = v_rel exactly)
```

`ρ` and `v_rel` are the *only* inputs to capture (§4) and to HUD
quantities (§6 is about display; the physics below is §3–§5). They are
invariant under `FrameOrigin` rebasing because both operands come from
`PhysicsWorld`. A relative speed computed from `FrameOrigin`-local f32
positions/velocities at system scale (~1e8 m) would carry metre-level
quantisation and must never be used for gates.

### 2.3 Rotating-frame (LVLH / Hill) components — display and guidance only

For guidance and HUD, project `ρ, v_rel` onto a frame attached to the
station. Two different frames are in common use; do not conflate them:

- **LVLH (orbit frame):** origin at the station, `x` = radial outward
  (R-bar), `y` = along-track in the direction of motion (V-bar), `z` =
  orbit normal. It rotates with angular velocity `Ω = n·ẑ` (for a circular
  station orbit). This frame is *not* the port frame.
- **Port frame:** origin at the port, axes given by `port.frame`. In v0.2
  a station may carry the port pointing in any direction (e.g. along-track,
  radial, or arbitrary); the port frame rotates with the carrier (and, if
  `ω ≠ 0`, spins with it).

If `ρ_LVLH` are the *components* of `ρ` in the rotating LVLH basis, then

```
d(ρ_LVLH)/dt  =  v_rel projected onto LVLH axes  −  Ω × ρ_LVLH
```

i.e. the component-wise derivative differs from the inertial relative
velocity by the frame-rotation term. The same correction applies to any
quantity differentiated in a rotating frame. **HUD rule:** display
`ρ` and `v_rel` as inertial vectors *projected onto the current axes* and
label the axes; do not display component derivatives as if they were
velocities. Guidance that integrates in LVLH must use the Hill/CW equations
(§3), which already contain the fictitious terms — do not integrate
`ρ_LVLH` with `v_LVLH` as if the frame were inertial.

---

## 3. Near-field relative dynamics: Hill / Clohessy–Wiltshire

For `|ρ| << r` and a near-circular station orbit, the relative motion in
the LVLH frame is, to first order in `|ρ|/r` (Hill 1878; Clohessy &
Wiltshire 1961) [1][2]:

```
ẍ − 2n·ẏ − 3n²x = a_x          (radial)
ÿ + 2n·ẋ       = a_y            (along-track)
z̈ + n²z        = a_z            (cross-track)
```

where `a` is the ship's thrust acceleration in LVLH components and
`n = √(μ/r³)` = 8.17e-3 rad/s for the reference case. The terms have
physical origins that must not be dropped or double-counted:

- `−2n·ẏ` / `+2n·ẋ`: Coriolis, `−2Ω×v_rel` in the rotating frame.
- `−3n²x` in the first equation: gravity gradient (`+2n²x`, radial gravity
  difference) **plus** centrifugal (`+n²x`) — already combined.
- `+n²z`: transverse gravity gradient (`−n²z` in the inertial relative
  acceleration, sign as written in the rotating-frame equation above).
  There is no centrifugal term in `z` because `Ω ∥ ẑ`.
- Along-track: gravity gradient (`−n²y`) and centrifugal (`+n²y`) cancel
  exactly to first order — hence no `n²y` term. This cancellation is why
  along-track offsets are "free" (a phase-shifted copy of the same orbit)
  while radial offsets drift.

Validity: `|ρ|/r ≲ 0.01–0.05` (≤ 10–50 km here), station eccentricity
small, other-body perturbations neglected. It is a *guidance/HUD model*,
not an integrator: the authoritative state is always advanced by the
n-body Yoshida stepper in barycentric f64, and CW predictions are
recomputed from the current `ρ, v_rel` each substep. A CW prediction made
from a state 60 s ago is stale: at `n = 8.17e-3`, the frame itself has
turned 28°.

Characteristic CW behaviour the player must be taught (and guidance must
respect — burns couple the axes):

- A radial burn changes the orbit's energy, so the ship drifts
  along-track (period change, §5.1). A burn that "pushes out" does not
  hold the ship out; it sets up an along-track drift.
- An along-track (prograde/retrograde) burn changes radial oscillation
  amplitude: the ship will oscillate in `x` at frequency `n` with
  amplitude `~Δv/n`. A 10 m/s along-track burn excites a ~1.2 km radial
  oscillation. Kicking the ship "forward" in LVLH is never a pure
  translation.
- Cross-track motion is a harmonic oscillator at frequency `n`: a `z`
  burn moves the ship in `z` and sets up `ẑ` oscillation, period 769 s.
  Cross-track corrections are slow and predictable — do them early.

See also NASA's rendezvous/docking relative-motion treatment [3] and the
Sullivan–Grimberg–D'Amico survey of relative-motion models [4] for the
generalisation to eccentric targets (not needed in v0.2).

---

## 4. Capture criteria (frozen by ADR-0006 §2.3)

Evaluate every physics substep, in barycentric f64, against the current
`PortState` (§2.1). All gates must pass; dwell accumulates only while all
pass and resets to zero on any failure.

| Gate | Criterion | Default |
|---|---|---|
| Existence / state | Ship and carrier exist; ship not attached; ship ≠ carrier; port exists | — |
| Distance | `\|ρ\| ≤ max_distance_m` | **1.0 m** |
| Lateral offset | `\|ρ − (ρ·axis)·axis\| ≤ max_lateral_m` | **0.5 m** |
| Relative speed | `\|v_rel\| ≤ max_relative_speed_mps` | **1.5 m/s** |
| Alignment | `axis · (approach.frame · Ẑ) ≥ cos(max_angle_rad)` | **5°** (0.087266… rad) |
| Dwell | All gates pass continuously for `dwell_s` | **1.0 s** |

On acceptance: record the *residual* pose
(`port_local_offset = port.frame⁻¹ · (x_ship − x_port)`,
`port_local_frame = port.frame⁻¹ · approach.frame`), insert the
`Attachment`, and **do not modify the child's position or velocity**.
Gates guarantee the residual is within 1.0 m / 0.5 m lateral of port-local
zero, so pinning the residual pose is continuous by construction
(`capture_no_teleport`). The ship is then pinned (§4.1 of ADR-0006):
re-projected from the carrier every substep, excluded from integration,
gravity and contacts, until undock restores
`v = v_carrier + ω × r_total + separation_velocity`.

### 4.1 Two traps in the frozen gates (flagged, not changed)

1. **Axis convention.** The alignment gate requires the ship's approach
   `+Z` to be *parallel* to the port's outward axis. But the demo ship's
   `+Z` is *forward* (thrust direction, `main.rs:682`). Nose-first
   docking puts forward pointing *into* the port, i.e. antiparallel to
   the outward normal — the gate as literally applied to ship orientation
   would reject every correct approach and accept only flying backwards.
   Resolution: define `ApproachState.frame`'s `+Z` as the docking
   interface normal (pointing *out of* the ship's docking face, i.e.
   `−forward` for a nose dock), or equivalently flip the gate to
   `dot ≤ −cos(max_angle)`. Pick one, document it in `attachment.rs`, and
   test it. Do not leave it implicit.
2. **Dwell vs. substep.** With the demo's 1.0 s substep, dwell = one
   evaluation. A ship at the 1.5 m/s speed limit travels 1.5 m per
   substep — more than the 1.0 m distance gate — so a ship that is
   *approaching* can never accumulate dwell; only a ship that has already
   killed relative velocity (≲ 0.5 m/s, so it stays inside the gate for
   the dwell second) and is station-keeping can capture. That is actually
   the desired behaviour (capture is a hover, not a fly-through), but
   implementers must not "fix" it by widening the gates. If the ship
   should be able to capture while drifting slowly, evaluate capture on
   interpolated sub-substates or reduce `h` inside ~50 m (see §5.4).
   Recommended additional (stricter) gates, compatible with the frozen
   set: require the ship to be on the outside of the port
   (`ρ·axis > 0`) and not separating along the axis
   (`v_rel·axis ≤ 0`) during dwell. State them as proposals, not contract.

---

## 5. Approach guidance

Staged: match the *orbit*, then match the *velocity*, then approach along
the port axis. Chasing the port's position from far away with thrust is
flying at a 8.17 km/s target and re-aiming continuously — it works with
this demo's thrust but wastes Δv and, at 1 s substeps, cannot be
braked finely (§5.4).

### 5.1 Far phase (> ~50 km): period matching with prograde/retrograde burns

Goal: zero the *secular* along-track drift, not the instantaneous range.
If the ship's orbit period differs from the station's, the along-track
separation grows without bound no matter how precisely you aim — you are
orbiting at a different rate.

- Station **ahead** along-track (positive `y` in LVLH): the ship must gain
  phase → **lower** its orbit → **retrograde** (braking) burn. Counter-
  intuitive but correct: slower along-track *speed*, shorter period,
  faster phase.
- Station **behind**: **prograde** burn to raise the orbit and fall back.

Numbers (reference case, small changes, circular orbits):

```
Δv_along-track ≈ −½·v_c·(Δr/r)          (to change radius by Δr)
ΔT/T ≈ (3/2)·(Δr/r)                     (period change)
```

| Orbit change | Δv (one burn) | Period change | Phase drift |
|---|---|---|---|
| `Δr = ±1 km` | ∓4.1 m/s | ∓1.15 s/orbit | ∓0.54°/orbit |
| `Δr = ±10 km` | ∓41 m/s | ∓11.5 s/orbit | ∓5.4°/orbit (≈94 km/orbit along-track) |
| `Δr = ±100 km` | ∓409 m/s | ∓115 s/orbit | ∓54°/orbit |

So a 100 km phase gap closed with a 10 km orbit offset takes ~7 orbits
(~90 min). A bigger offset closes phase faster at Δv cost that is *linear*
in `Δr` for the first burn and is recovered on the second burn. Guidance
should suggest an offset radius and let the player choose the
Δv-vs-time trade; HUD should show *drift rate* (m/s along-track, or
°/orbit), not just range, because range alone hides the period mismatch
until it is unrecoverable. Burn sizing by vis-viva (§5.3) with the
station's *current* `v_c` from `PhysicsWorld`, not a precomputed table.

### 5.2 Rendezvous gate (10–20 km): velocity match, then approach

Once periods match (drift rate ≈ 0, residual `|v_rel| ≲ 10 m/s`), burn to
`v_rel ≈ 0` *at the gate* and station-keep there (CW, §3) until aligned
with the port axis. From there, approach along the axis only:

- Keep lateral offset (`ρ` perpendicular to `axis`) decreasing; kill
  lateral velocity before axial velocity — a lateral error at capture
  cannot be fixed by axial thrust.
- Approach speed cap (braking curve, §5.4), axial only, from a standoff
  of ~100 m.
- Recompute the target point every substep from `x_port`; never aim at a
  stored position. At `|v_rel| = 10 m/s` a 1 s-old target is 10 m wrong —
  larger than the capture gate by 10×.

### 5.3 Hohmann-style intercept: when it is (and is not) worth it

For two coplanar circular orbits of radii `r_1, r_2` about a central mass
`μ`, the Hohmann transfer ellipse has `a_t = (r_1+r_2)/2` [5][6]:

```
Δv₁ = √(μ/r₁) · ( √(2r₂/(r₁+r₂)) − 1 )        (prograde if r₂ > r₁)
Δv₂ = √(μ/r₂) · ( 1 − √(2r₁/(r₁+r₂)) )
TOF = π·√(a_t³/μ)                              (half a transfer period)
```

Reference case (`μ = 6.67430e13`):

| Transfer | Δv₁ | Δv₂ | Total Δv | TOF |
|---|---|---|---|---|
| 1.00e6 → 1.30e6 m | 517 m/s | 484 m/s | **1001 m/s** | 474 s (7.9 min) |
| 1.00e6 → 1.05e6 m | 99 m/s | 98 m/s | **197 m/s** | 399 s (6.7 min) |
| 1.00e6 → 1.70e6 m | 998 m/s | 873 m/s | **1871 m/s** | 603 s (10.1 min) |
| 0.75e6 → 1.00e6 m | 606 m/s | 651 m/s | **1257 m/s** | 315 s (5.2 min) |

Plus phasing: the second burn must occur at the station's location, so
in general you also wait up to one station period (769 s) for the
geometry to recur. Hohmann's assumptions — coplanar, circular, planet-only
gravity, impulsive burns at exactly the tangent points — are all
approximations in an n-body system; use it as a Δv budget and a first
burn direction, then close the loop with §5.1/§5.2 using live state.

**Why direct thrust usually beats Hohmann in this demo.** There is no fuel
model, and `THRUST = 3000 m/s²` delivers the entire 1001 m/s Hohmann
Δv in 0.33 s. Direct (bang–bang) thrust covering distance `d` in time
`T` costs `Δv_total = 4d/T` (accelerate half the time, decelerate half):

| Direct thrust | Δv | vs. Hohmann |
|---|---|---|
| 10 km in 60 s | 667 m/s | cheaper than the 1.0→1.3e6 transfer, 8× faster |
| 100 km in 60 s | 6667 m/s | 7× the Hohmann Δv, but done in 60 s |
| 100 km in 600 s | 667 m/s | comparable Δv, ~4× faster than Hohmann+phasing |

Rule of thumb for the assist (v0.2 Wave 4 stretch): if the range is
≲ a few × `a_brake·T²` and time matters, go direct with a braking
curve; if the ship is on a *different* orbit (different radius/eccentricity,
not just different phase) and Δv matters, do a Hohmann-style radius
change first, then §5.1/§5.2. With no fuel in v0.2, the honest default
is direct thrust; Hohmann exists for the day a fuel model lands.

### 5.4 Terminal approach (< 1 km): braking curve and fine throttle

Cap commanded closure speed by a braking curve so the ship can always
stop at the port:

```
v_allow(range) = min( v_max , k · range ) ,   k ≈ 0.1–0.2 s⁻¹
```

`k = 0.15`: at 100 m, 15 m/s; at 10 m, 1.5 m/s (exactly the capture gate);
at 1 m, 0.15 m/s. Equivalent energy form: `v_allow = √(2·a_brake·range)`
with `a_brake` the *commanded* deceleration cap — pick whichever the
`ShipIntent` layer can actually deliver. Also cap lateral speed by the
same curve applied to lateral range, and require lateral < axial error
before the final 10 m.

Throttle: `external_accel` is a piecewise-constant f64 over the substep
(the frozen integrator contract), so *fractional throttle is free*:
`a_eff = throttle · THRUST`, `throttle ∈ [0,1]`. A throttle of
`3.3e-4` gives 1 m/s². But binary keys at 1 s substeps cannot: one press
is 3000 m/s of Δv. Therefore:

- `ShipIntent` must be analog (throttle per axis, or a docking-approach
  mode that scales commanded acceleration by range, e.g.
  `a_cap = min(THRUST, 0.1·range_m)` → 10 m/s² at 100 m, 1 m/s² at 10 m,
  0.1 m/s² at 1 m — a 1 s pulse then moves ≤ 0.05 m, inside the gate).
- Or reduce the physics substep inside ~100 m. Prefer analog throttle
  first (no integrator change); substep reduction is a performance and
  determinism decision for the integrator owner.
- Kill thrust *before* the port, not at it: with `a_cap` above, the
  braking curve guarantees a stop, and the 1 s dwell (§4.1) is spent
  station-keeping at `|v_rel| ≲ 0.5 m/s`, not coasting through the gate.

---

## 6. HUD relative navigation

All from `ρ, v_rel` (§2.2) and the port frame, recomputed from live state
every frame (display may interpolate render state; gates never may):

| Display | Definition | Notes |
|---|---|---|
| **Range** | `\|ρ\|` (m) | Absolute value only; pair with axial/lateral below. |
| **Closure rate** | `−(ρ̂ · v_rel)` (m/s, + = closing) | Instantaneous, inertial. |
| **Axial offset** | `ρ · axis` (m, + = in front of port) | The docking coordinate. |
| **Lateral offset** | `ρ − (ρ·axis)·axis`, shown as magnitude + 2 components in port frame (m) | Gate is ≤ 0.5 m. Show components, not just magnitude, so the player can null them. |
| **Lateral velocity** | `v_rel` projected perpendicular to `axis` (m/s) | Kill this before axial velocity. |
| **Relative speed** | `\|v_rel\|` (m/s) | Show beside absolute `\|v_port\|` (~8170 m/s) once, to teach that docking is a velocity match. |
| **Time to contact (TTC)** | `\|ρ\| / closure` if closing, else `∞` / "RECEDING" | Linear extrapolation only — see warning below. |
| **Closest approach** | `t_ca = −(ρ·v_rel)/\|v_rel\|²` (if > 0), `d_min = \|ρ − (ρ·v̂_rel)·v̂_rel\|` | Better than TTC: predicts *miss distance* under straight-line motion. |
| **Alignment** | `acos(axis · approach_axis)` (°) | Gate ≤ 5°. Use dot product for the gate; `acos` for display only. |
| **Capture status** | PASS/FAIL per gate + dwell progress (s) | Name the failing gate (e.g. "LATERAL 1.2 m > 0.5"), don't show a bare red light. |
| **Drift rate** (far phase) | Along-track component of `v_rel` in LVLH, or period mismatch in s/orbit | The §5.1 quantity; without it, range looks fine while the station drifts away. |

**TTC warning.** TTC assumes straight-line inertial motion. In the
rotating frame the ship's apparent path curves (Coriolis, §3): at
100 m range and 10 m/s closure, TTC = 10 s, and the unmodelled Coriolis
acceleration `2n·v = 0.163 m/s²` displaces the prediction by
`½·0.163·10² ≈ 8 m` — 16× the lateral gate. At 1 km / 10 m/s (TTC 100 s)
the linear prediction is meaningless (the frame turns 46°). TTC and
closest-approach are valid *indicators* inside ~100 m and misleading
beyond ~1 km; inside that, show the CW-predicted miss (propagate §3
equations from the current state) or label TTC "linear estimate".
Never use TTC for a capture decision — the gates in §4 are the decision.

---

## 7. Moving-frame pitfalls (the §0 trap, itemised)

1. **Position without velocity.** Flying to where the port *is* (or was)
   with a different velocity guarantees a pass-through at up to
   2·8170 m/s. Rendezvous = same `x` *and* same `v` (to 1.5 m/s at
   capture). This is the single most common docking failure.
2. **Port offset forgotten.** The port is not the carrier's centre of mass:
   `x_port = x_c + R_c·offset`, `v_port = v_c + ω × r`. Docking to the
   station's centre is docking to empty space up to the offset (and to
   the station's collider, if the offset is inside it — content must place
   ports outside the carrier sphere, ADR-0006 §2.5).
3. **Rotating-frame derivatives.** Component rates in LVLH/port axes
   differ from inertial velocity by `Ω × ρ`. Integrating components with
   the inertial `v_rel` (or vice versa) injects a spurious acceleration
   `Ω × v_rel` ~ 0.08 m/s² at 10 m/s — ~300 m of error in 60 s if the
   sign is wrong. Use Hill/CW (§3) for rotating-frame integration, or
   integrate barycentric and project for display.
4. **Fictitious forces dropped.** Omitting Coriolis: at `v_rel = 10 m/s`,
   `2n·v = 0.163 m/s²` → 294 m error in 60 s. Omitting the gravity
   gradient/centrifugal combination: radial predictions drift at
   `3n²x` = 0.2 m/s² per km of radial offset. Omitting Euler
   `α × r` matters when the frame's spin rate changes (eccentric station
   orbit: `n` varies around the orbit; spinning station spin-up).
   All of these are *already handled* by barycentric integration — the
   trap is re-deriving dynamics in the local frame and dropping terms.
5. **"Hovering" costs the wrong amount.** A player who thinks the station
   frame is inertial may expect to need ~67 m/s² of thrust to "stay" near
   the station. Gravity is common-mode: a ship on the same orbit needs
   *no* thrust to stay at a fixed along-track offset, and only
   `~3n²·x` (≈0.2 m/s² per km) to hold a fixed radial offset in the
   rotating frame. Conversely, a ship that stops thrusting at a radial
   offset will drift along-track (period mismatch, §5.1) — "stationary
   in LVLH" is not a thrust-free state except along-track.
6. **Common-mode vs. differential gravity in guidance.** Guidance may
   subtract the planet's gravity at the *port* from the ship's (or use
   CW) — but must not subtract it twice, and must not use planet-only
   gravity when the ship and station are at different radii (differential
   is the whole near-field problem, §1).
7. **FrameOrigin / f32 leakage.** `FrameOrigin` recentres on the ship
   every frame (`main.rs`); port/ship geometry computed after rebasing in
   f32 loses sub-metre precision at 1e8 m scale and can move a docked
   ship or trip a gate. Physics gates: barycentric f64 only (ADR-0006 §3).
   HUD may convert to local for display after computing gates.
8. **Spin (`ω`) ignored on capture/undock.** v0.2 stations have `ω = 0`,
   but the math is frozen in: capture speed is measured against
   `v_port` (which includes `ω × r`), and undock restores
   `v_carrier + ω × r + separation_velocity`. Dropping `ω × r` for a
   future spinning station releases the ship with a spurious tangential
   velocity of `ω·r` — e.g. 1 rpm spin on a 100 m offset arm = 10.5 m/s,
   7× the capture gate. Tests already cover non-zero `ω`
   (`port_state_in_moving_frame`).
9. **Dwell is sim time, not frame time.** Dwell accumulates `dt` per
   physics substep, not per rendered frame, and resets on any gate
   failure (§4.1). At warp 1000 the player sees many substeps per frame;
   HUD dwell progress must be sampled from physics state, not counted
   frames.
10. **Attitude ≠ velocity alignment.** The 5° gate is between *axes*
    (port normal vs. docking interface normal), not between `v_rel` and
    the axis. A ship can be perfectly aligned and moving sideways, or
    moving straight at the port while facing the wrong way. Show both
    (§6), gate both (§4).

---

## 8. Implementation checklist (for the attachment / guidance workers)

- [ ] `port_state` per §2.1, f64 barycentric, `ω × r` included; test with
      non-zero `ω` (ADR-0006 §4).
- [ ] Capture exactly §4 (defaults 1.0 m / 0.5 m / 1.5 m/s / 5° / 1.0 s);
      resolve the §4.1 axis-convention question before writing the gate;
      no snap/teleport on capture; residual pose stored.
- [ ] Guidance/HUD from live `ρ, v_rel` every substep; CW (§3) for near
      predictions, vis-viva/Hohmann (§5.1, §5.3) as far-phase Δv budget
      only; braking curve (§5.4) for terminal approach.
- [ ] `ShipIntent` analog throttle (or range-scaled approach mode);
      verify a 1 s substep at the cap moves ≤ 0.05 m at 1 m range.
      Binary full-thrust keys cannot pass the gates (§1, §5.4).
- [ ] HUD: range, closure, axial + lateral (vector), lateral velocity,
      TTC *labelled* linear estimate + closest-approach, alignment,
      per-gate capture status with dwell, drift rate in the far phase.
- [ ] No rotating-frame integration anywhere in physics; no `FrameOrigin`
      or f32 input to gates; docked ship pinned and excluded from
      gravity/contacts (ADR-0006 §2.4); undock restores point velocity.

## References

1. Clohessy, W. & Wiltshire, R. S. (1961), "Relative Motion of
   Earth Satellites", *Journal of the Astronautical Sciences* 8(2).
   Hill-equation / CW form: Virginia Tech AOE 4134 notes,
   <https://archive.aoe.vt.edu/cliff/aoe4134/c-w.pdf>.
2. "Clohessy–Wiltshire equations", Wikipedia (definition, LVLH frame,
   `n = √(μ/R³)`): <https://en.wikipedia.org/wiki/Clohessy%E2%80%93Wiltshire_equations>.
3. NASA, "Reference Equations of Motion for Automatic Rendezvous and
   Capture" (LVLH/CW translational dynamics, gravity-gradient terms):
   <https://ntrs.nasa.gov/api/citations/19930020463/downloads/19930020463.pdf>.
4. Sullivan, Grimberg & D'Amico (2017), "Comprehensive Survey and
   Assessment of Spacecraft Relative Motion Dynamics Models",
   *Journal of Guidance, Control, and Dynamics*:
   <https://slab.sites.stanford.edu/sites/s/g/files/sbiybj25201/files/media/file/jgcd2017_sullivangrimbergdamico.pdf>.
5. Hohmann, W. (1925), *Die Erreichbarkeit der Himmelskörper* — two-impulse
   transfer between circular orbits; modern exposition and Δv formulas:
   <https://orbital-mechanics.space/orbital-maneuvers/hohmann-transfer/>.
6. Hohmann transfer Δv formulas (Δv₁, Δv₂, `a_t = (r₁+r₂)/2`):
   <https://formula-calculator.app/formulas/engineering/aerospace-engineering/orbital-mechanics/hohmann-transfer-delta-v-795>.
7. Internal contracts: `docs/PLAN-v0.2.md` §2.2 (docking acceptance,
   moving-frame traps); `docs/adr/0006-contacts-and-attachments.md` §2
   (ports, capture gates, pinning, undock); `docs/demo-system.md`
   (planet/station scale, `THRUST` rationale);
   `crates/stellar-demo/src/main.rs` (`THRUST = 3000`, `SUBSTEP = 1.0`,
   `apply_thrust`).
