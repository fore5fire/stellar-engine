# EVA suit physics: thrust, tether, life support, and carriers

**Status:** Specification only; no engine changes.  
**Sources:** `docs/adr/0011-eva-nested-frames.md`,
`docs/research/eva-impl.md`, `docs/research/eva.md`, and the contact,
attachment, and snapshot ADRs they reference.

## 1. Contract and scope

ADR-0011 and `eva-impl.md` take precedence over the earlier `eva.md` brief.
In particular, the suit is a `Kind::Agent` test particle, not a `Kind::Suit`
n-body body; it uses barycentric f64 state and a dedicated micro-step solver,
not a globally reduced world step. Body attitude lives in the shared side
table, and grounded walking uses the acceleration servo rather than instant
tangent-velocity assignment.

The v0.3 scope is a single suited actor, sphere contacts, ship/station
airlock capture, and a minimal consumable model. Interior rooms, mesh terrain,
atmospheric drag, NPC suits, death/respawn, and full physiological modelling
remain deferred.

## 2. Actor and integration

A suit has a normal monotonic `BodyId`, default mass about 100 kg, and a
0.4 m spherical collider. Its authoritative position and velocity remain
barycentric f64. It is excluded from the n-body Yoshida step and has no
back-reaction on other bodies.

After each macro step, `advance_suits` runs deterministic micro-steps of at
most `1/60 s`, shortening only the final step. Gravity is sampled through the
existing force kernel, including its softening and mass exclusions, with the
celestial field held at the macro endpoint for the micro window. The actor
uses the documented leapfrog-2 micro-integrator; the macro integrator and
`StepConfig` are unchanged.

Rendering interpolation and `ActiveFrame` conversion are presentation only.
They never write suit position, velocity, attitude, or resources.

## 3. Thrust and free flight

`SuitIntent` supplies analog suit-local translation and look orientation.
The stored `local_thrust` and f64 look orientation belong to `SuitState`, not
to a render transform. Clamp the requested translation vector to the unit
ball so diagonal input cannot exceed full thrust.

With `R_look` the suit-local-to-barycentric rotation:

```text
a_thrust = R_look * (local_thrust * SuitConfig.thrust_accel)
Δv_used  = |a_thrust| * micro_dt
```

If the remaining jet Δv or electrical energy cannot supply the full
micro-step impulse, uniformly scale the applied thrust vector. Zero jet Δv or
zero energy means zero thrust; `Δv_used` always refers to the applied,
resource-limited impulse.

The ADR starting default is `thrust_accel = 10 m/s²`, configurable per suit;
ship `THRUST` is never reused. Apply thrust in the suit solver, not by
adding a post-step velocity hack or by changing the shared
`external_accel` semantics. There is no drag, terminal velocity, or
free-flight speed cap. `walk_speed_max` limits only the grounded walking
servo.

Free-flight gravity includes every eligible world body. In particular, do
not subtract gravity at a ship or station anchor: that would erase the
tidal/common-mode behaviour the barycentric model is intended to preserve.

## 4. Tether constraint

A `Tether` joins a suit to either a body centre or a `BodyPoint` anchor and
has a positive `max_length_m` and optional radial `restitution` (default 0).
The anchor carrier is not pulled.

For a body-point anchor, compute in barycentric f64:

```text
r_anchor = R_body * offset
x_anchor = x_body + r_anchor
v_anchor = v_body + omega_body × r_anchor
```

A body-centre anchor uses `v_anchor = v_body`. Both read the same attitude
and angular-velocity state as ports and surfaces; the demo's separate
station-port math is not an authority.

Let `d = x_suit - x_anchor`, `D = |d|`, and `L = max_length_m`:

- `D <= L`: slack applies no force or position correction.
- `D > L`: project the suit to `x_anchor + L * d/D`.
- If the outward relative radial speed `u = (v_suit-v_anchor)·d/D` is
  positive, remove it and optionally apply restitution:
  `v_suit -= (1 + restitution) * u * d/D`.
- Inward relative velocity is left unchanged; the tether applies no
  compression force. Releasing a tether introduces no velocity snap.

Solve tether projection before surface/contact support, with terrain last.
If the two constraints conflict, surface non-penetration wins and the suit
records `TetherBlocked`; consequently the tether-length invariant is allowed
to be violated in that blocked case. Iterate the conflict resolution once.
Prune tethers referencing removed or merged bodies. Rope geometry is only a
render view of the two barycentric endpoints.

## 5. Life support and suit resources

For v0.3, add a defaulted, snapshot-serialised `LifeSupportState` to each
`SuitState` (old pre-EVA snapshots remain valid because they contain no suit
entries):

```text
LifeSupportState {
    oxygen_kg: f64,
    energy_j: f64,
    jet_delta_v_mps: f64,
}
```

`jet_delta_v_mps` is a propellant budget, not a change to suit mass. A
`LifeSupportConfig` supplies capacities, base/exertion consumption rates,
idle/scrubber/thruster power draws, and service rates. CO2 scrubbing is
represented by its power draw; a separate CO2 inventory and toxicity model
are deferred.

For each free-suit micro-step, let `q` be the applied throttle after resource
limiting, and derive exertion from translation/walking intent:

```text
oxygen_rate = base_o2_rate + exertion_o2_rate * exertion
power_rate  = idle_power_w + scrubber_power_w + thrust_power_w * q
```

Omit scrubber/thruster draws when their required resource is unavailable.
Subtract `oxygen_rate * dt` and `power_rate * dt`, and subtract the actual
thrust Δv used by that micro-step. Clamp every resource at zero; never create
negative debt. Resource updates use fixed simulated time, never render or
wall-clock time. Pausing freezes them; warp drains them according to simulated
time. For a pinned suit, advance life support once per fixed simulation step
with idle consumption and any service refill; free-flight micro-stepping is
not run while pinned.

Depletion behaviour is explicit:

- No jet Δv or no electrical energy disables translation thrust.
- No electrical energy disables the scrubber.
- No oxygen sets a critical-life-support flag and disables the scrubber.
  v0.3 does not silently change gravity, mass, contact, tether, or walking
  physics and does not implement death/respawn.

Thus resource depletion cannot create hidden forces or frame-dependent
behaviour. HUD warnings and any future health/death policy are gameplay
layers, not changes to the physics kernel.

### Airlock servicing

Capture alone is not an instant refill. While a suit is pinned at a compatible
ship or station airlock, an explicit service interaction restores oxygen,
energy, and jet Δv at configured rates, net of idle consumption and clamped to
capacity. Service intent/active state is simulation state for deterministic
replay. Capture, pinning, and servicing must not write suit position or
velocity.

## 6. Interaction with ships and stations

- **Exit:** spawn at the ship exit offset with ship velocity plus a small
  separation velocity (at most about 1 m/s). Exit is a spawn, not a capture,
  and does not require dwell.
- **Contacts:** agent-vs-body and agent-vs-ship/station contacts use the
  existing sphere TOI/contact path; agent-vs-agent is disabled in v0.3.
- **Boarding:** represent the airlock as a physics `DockPort` on the carrier.
  Use fixed-step `evaluate_capture` with the human gates (starting targets:
  distance 0.3 m, relative speed 0.2 m/s, dwell 0.5 s) plus lateral and
  alignment criteria. A failed gate resets dwell.
- **Capture:** acceptance leaves position and velocity untouched, stores a
  bounded residual port-local pose, and pins the suit through the existing
  attachment projection. Suspend suit micro-stepping and thrust/ground
  control while pinned; keep the tether dormant. Attachment projection, not
  a teleport, carries the suit.
- **Undock:** restore free suit integration using the existing separation
  velocity rule, then re-evaluate tether and support constraints without a
  snap.
- **Tethers:** ship hardpoints and station ports use the shared body attitude
  and `omega × r` anchor velocity. Station spin is real contact/anchor motion,
  not a rotating-frame force term.

## 7. Required tests

Headless `stellar-physics` tests:

- `suit_skipped_by_nbody_step`: adding an agent leaves celestial trajectories
  bitwise unchanged; the suit advances only through `advance_suits`.
- `suit_freefall_matches_reference` and `suit_feels_all_bodies`: gravity uses
  the existing kernel, softening, and exclusions, with no suit back-reaction.
- `thrust_is_analog_and_unclamped`: with ample resources, half throttle gives
  half impulse, look rotation is correct, diagonal input is unit-clamped, and
  speed is not capped. Add depletion cases proving zero Δv/energy disables
  thrust without changing gravity or contact behaviour.
- `suit_substep_contact_no_tunnel`: swept sphere contact matches the frozen
  quadratic, including high relative speed.
- `tether_one_sided_and_taut`: slack is force-free; taut projection and radial
  velocity obey the constraint; spinning anchors drag correctly; release is
  continuous.
- `tether_blocked_by_terrain`: terrain wins, no penetration remains, and
  `TetherBlocked` is recorded.
- `life_support_consumes_simulation_time`: fixed-step consumption matches the
  configured rates, pause consumes nothing, and render-frame count does not
  affect results; resources never become negative.
- `life_support_depletion_flags`: oxygen, energy, and Δv depletion set the
  specified flags/control gates without hidden physics changes.
- `boarding_capture_no_teleport`: acceptance preserves position/velocity,
  requires dwell, stores a bounded residual, pins correctly, and undocks
  without a snap.
- `airlock_service_restores_resources`: service refills to capacity without a
  pose/velocity snap; capture alone does not refill.
- `ship_exit_inherits_velocity` and `station_anchor_uses_shared_spin`.
- `remove_prunes_eva_state`: body removal/merge cleans suit, tether, contact,
  attitude, attachment, and life-support state deterministically.
- `save_with_suit_tether_life_support_roundtrip`: mid-flight, mid-tether,
  mid-walk, boarded, and mid-service snapshots replay 100 macro steps
  bitwise; pre-EVA snapshots still load.
- `frame_switch_does_not_change_suit_result`: arbitrary active-frame changes
  leave physics and resource trajectories bitwise identical.

Demo/integration coverage verifies ship exit, analog flight, tether safety,
airlock capture/service/undock, landing/walking/jump, and save/replay
continuity.
