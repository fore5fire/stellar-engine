# Surface vehicle implementation plan

**Status:** Implementation plan only; no engine code is changed by this document.
**Inputs:** `docs/research/vehicles.md` (vehicle contract),
`docs/research/surface-collision.md` (surface/sweep contract),
`docs/research/terrain-impl.md`, `docs/research/collider-shapes.md`,
`docs/research/eva-impl.md`, and ADRs 0006, 0007, 0011, and 0015.

## 1. Scope and prerequisites

Implement a separate local `Kind::Vehicle` actor and micro-stepper. Do not put
vehicles through the celestial Yoshida step, change `StepConfig`, or alter the
existing `Kind::Ship` macro-step sphere path. Vehicle heightfield collision and
content enablement remain disabled until the vehicle ADR is amended.

First land or verify the prerequisites in `surface-collision.md`: analytic
heightfield lookup, conservative clearance bounds, `sweep_actor`, and their
oracle tests. Also verify the suit/attachment foundations needed for EVA.
The current research documents are not evidence that those prerequisites already
exist; each wave below has an explicit exit gate.

All authoritative vehicle pose, velocity, angular velocity, wheel state,
contacts, and sweep parameters are barycentric `f64`. Body-fixed and patch
coordinates are query-local only. The baked `HeightGrid` is the only terrain
collision authority; meshes, LOD, skirts, camera transforms, biome tint, and
pre-erosion noise never participate in physics. Outside the authored patch, or
on a body without a terrain profile, use the analytic sphere (`h = 0`).

## 2. Module layout and dependency direction

| Path | Planned responsibility |
|---|---|
| `crates/stellar-physics/src/body.rs` | Add `Kind::Vehicle`; leave `Body` fields and serde shape unchanged. |
| `crates/stellar-physics/src/world.rs` | Add defaulted vehicle side table, exclude vehicles from n-body stepping, orchestrate macro/micro stepping, and prune vehicle state on remove/merge. |
| `crates/stellar-physics/src/vehicle/mod.rs` | Public vehicle actor API and fixed part/contact dispatch. |
| `crates/stellar-physics/src/vehicle/state.rs` | Serializable config, rigid state, wheel state, contacts, input intent, and occupant attachment. |
| `crates/stellar-physics/src/vehicle/driving.rs` | Suspension, wheel spin, steering, slip, tire-force, traction, and step-over rules. |
| `crates/stellar-physics/src/vehicle/step.rs` | Deterministic `<= 1/60 s` micro-step order and contact-cap handling. |
| `crates/stellar-physics/src/heightfield.rs` | Shared grid mapping, bilinear lookup, central-difference normals, and conservative bounds. |
| `crates/stellar-physics/src/surface_probe.rs` | `SurfaceProbe`, `SurfaceHit`, `sweep_actor`, and new `sweep_shape` backend operations. |
| `crates/stellar-physics/src/shape_sweep.rs` | Shape-aware sphere/capsule/OBB/convex sweeps, broad-phase bounds, and hit refinement. |
| `crates/stellar-physics/src/contact.rs` | Vehicle/body/ship and vehicle/vehicle/agent pair dispatch using the same part shapes. |
| `crates/stellar-physics/src/attachment.rs` | Reuse port capture, residual pose, pinning, dwell, undock, and cleanup for seating/EVA. |
| `crates/stellar-physics/src/force.rs` | Reuse the existing gravity kernel for the vehicle test-particle approximation. |
| `crates/stellar-demo/src/vehicle.rs` | Content profiles, vehicle spawning, input-intent adapter, and demo scenario wiring. |
| `crates/stellar-engine/src/render/vehicle.rs` | Presentation-only wheel/suspension/camera transforms derived from physics state. |
| `crates/stellar-physics/tests/vehicle_*.rs` | Headless driving, collision, EVA, persistence, and cleanup tests. |
| `crates/stellar-engine/tests/vehicle_frames.rs` | Headless frame-invariance and presentation-isolation tests. |

`stellar-physics` remains Bevy-free and has no dependency on engine frame types.
Content profiles and render assets stay above the physics crate. Physics-side
maps use `BTreeMap` and ordered part/actor IDs so floating-point accumulation and
serialization are deterministic.

## 3. Actor state and identity

Add a defaulted `vehicles: BTreeMap<BodyId, VehicleState>` side table rather than
new `Body` serde fields. `VehicleState` contains at minimum:

```text
position, velocity, orientation, angular_velocity   // barycentric f64
mass, inertia, centre_of_mass                       // f64
config, input_intent, wheel_states, contact_states  // f64 / ordered ids
occupant_attachment                                 // optional BodyId/port
```

The collision shape is a fixed, ordered set of vehicle-local parts: a hull OBB
or convex hull and wheel spheres/capsules, each with a stable part id and local
pose. A single hull sphere is not sufficient. Wheel spin, steering, suspension
compression, and suspension velocity are authoritative state, not render
animation state.

Use one explicit centre-of-mass convention throughout: linear state, contact
velocity, and torque lever arms must refer to the same point. In particular,
do not combine an origin velocity with a different COM torque reference; cover
this with an off-centre, spinning-vehicle test.

The vehicle is a test particle with respect to celestial gravity: sample the
existing force kernel at the macro endpoint, with no celestial back-reaction.
Its own mass and inertia are used for rigid contact response. Document this
approximation and explicitly include occupant mass/inertia while seated, or
state the same test-particle limitation rather than silently dropping mass.

## 4. Driving model

### 4.1 Contact and suspension

Every micro-step, query the shared surface probe for each wheel's actual
sphere/capsule part. The query supplies the terrain point, unsmoothed physics
normal, shape-aware clearance, and

```text
v_surface = v_body + omega_body × r_surface.
```

For contact point `p`, use the chassis point velocity
`v_contact = v_vehicle + omega_vehicle × (p - position)` (with the COM convention
above). All suspension and traction calculations use velocity relative to
`v_surface`, including on a translating or spinning body.

With compression `z` clamped to `[0, max_travel]` and normal
`u_n = dot(v_contact - v_surface, n)`, start with

```text
N = clamp(k_suspension * z - c_suspension * u_n, 0, N_max).
```

Apply `N*n` to the chassis at the wheel mount/contact and the equal and opposite
internal reaction in the wheel/suspension model. With no contact, `N = 0` and
there are no suspension or tire forces. Suspension force never replaces swept
non-penetration response or teleports the chassis.

A wheel is grounded only when its actual part is within the configured ground
snap distance and its relative normal velocity is compatible with contact.
Re-evaluate grounding every micro-step. Camera smoothing and visual wheel travel
are presentation only.

### 4.2 Wheel drive and tire forces

For each contacted wheel, project the steered wheel forward axis onto the contact
tangent plane to obtain `t`; use `l = normalize(n × t)` and a deterministic
fallback for degenerate projections. With wheel radius `r` and signed spin rate
`spin_rate` (positive for positive forward rolling), compute

```text
s_long = dot(v_contact - v_surface, t) - r * spin_rate
s_lat  = dot(v_contact - v_surface, l).
```

Start with

```text
F_long = -clip(C_long  * s_long, -mu * N, mu * N)
F_lat  = -clip(C_lat   * s_lat,  -mu * N, mu * N).
```

Scale the pair together when necessary so
`sqrt(F_long² + F_lat²) <= mu*N`. Apply the force at the contact point and torque
`(p - centre_of_mass) × F`. Apply `-r*F_long` as the wheel-spin reaction torque
and integrate motor/brake torques using wheel inertia. Thus throttle accelerates
through slip, braking opposes relative motion, and a freely rolling wheel has
approximately zero longitudinal slip. Motor curves, slip stiffnesses, and
friction coefficients are content configuration, not render state.

Gate traction independently for each wheel. If
`dot(n, radial_up) < max_drive_slope_cos`, set that wheel's tangential drive,
brake, and lateral friction forces to zero while retaining normal contact
response, allowing relative tangential gravity to slide it. Never average a
chassis normal to hide a steep wheel, and never let biome materials alter `mu`.

### 4.3 Micro-step order and step-over

Use a fixed micro-step count with each step no larger than `1/60 s`; shorten
only the final step. Each micro-step performs, in order:

1. Refresh terrain contacts and evaluate gravity, suspension, motor, brake, and
   tire forces from the current state.
2. Integrate chassis rigid state and wheel spin with the actor micro-integrator.
3. Sweep every collision part over the integrated chord. Advance to the earliest
   TOI, resolve using relative part/terrain velocity, and re-query the remainder
   with the deterministic contact cap.
4. Project low-speed grounded wheel support out of penetration and remove only
   inward relative normal velocity, preserving tangential velocity. Update
   contact/suspension state.
5. Commit the micro-step. No frame transform or rendered wheel pose feeds back
   into physics.

Step-over is a grounded, driven-wheel rule, not a chassis teleport. Require the
candidate support to be within the wheel's height and drive-slope limits and the
complete vehicle swept query to have no earlier hull or other-part blocker. The
chassis and every other part must remain outside terrain after the move.
Downward motion uses ordinary ground snap; airborne wheels never step up.

## 5. Collision implementation

Add `sweep_shape` alongside `sweep_actor` without weakening the existing sphere
path. Its hit result must include at least:

```text
part_id, toi_s, contact_point, contact_normal,
surface_velocity, part_velocity, exact_or_conservative_refinement
```

- Sphere/capsule wheels use their actual radii and spines. Hull OBB/convex parts
  use a conservative swept-volume/grid-cell query with validated padding. If an
  exact shape-distance oracle is unavailable, return a conservative potential
  hit for refinement; never return `None` merely because the solver is missing.
- Evaluate both velocities at TOI:
  `v_part = v_vehicle + omega_vehicle × r_part` and
  `v_surface = v_body + omega_body × (p - body_position)`.
- A bounding sphere/AABB may broad-phase reject only if it is a superset of all
  part hits. Final contact tests every part and selects the earliest TOI, with a
  deterministic part-id tie-break. Across actor pairs, use canonical actor ids
  and then part ids for ties.
- Add vehicle/vehicle and vehicle/agent pair dispatch using the same part
  shapes. Pinned-carrier filtering excludes only the specified carrier pair;
  terrain and unrelated actors remain relevant.
- On impact, apply the configured inelastic/restitution policy and re-query the
  remainder. On contact-cap exhaustion, halt the remaining motion and report
  saturation; never continue through terrain.

The initial driving slice supports terrain and existing body/ship colliders.
Vehicle/vehicle and vehicle/agent contacts are required before general vehicle
enablement with EVA, although they may follow the first single-vehicle headless
driving tests.

## 6. EVA and persistence integration

Seating is an attachment/control state, not a second physics body or render
mode. Reuse fixed-step capture with human-scale distance, relative-speed, dwell,
lateral, and alignment gates; failed gates reset dwell. On acceptance, leave the
suit pose/velocity untouched, store its bounded residual port-local pose, pin it
through the existing attachment projection, and suspend independent suit
micro-stepping, thrust, and ground control. Do not reset vehicle velocity or use
pinning to place occupant/vehicle inside terrain.

For the first slice, support only open-cabin/exterior ports. Exit requires a
compatible port, low relative port speed, and a clear separation sweep with no
terrain or other-collider overlap. Release the same pinned suit at its current
port pose with

```text
v_port = v_vehicle + omega_vehicle × r_port
```

plus configured separation velocity (at most about `1 m/s`). Restore suit
gravity, thrust, tether, and support queries only after the clear release, and
clear vehicle driving intent. Enclosed cabin interiors and high-speed bailout
are deferred. Frame/focus changes are atomic presentation updates in barycentric
`f64` and never change capture, release, contact, or driving state.

Serialize vehicle state with `#[serde(default)]` at substep boundaries. Store
only terrain content identity/version and patch identity; regenerate and check
the grid checksum on load. Do not serialize meshes, LOD, camera state, frame
poses, or render transforms. Vehicle removal/merge must deterministically prune
occupant, attachment, contact, and wheel state.

## 7. Required tests and delivery waves

All physics tests are headless and `f64`; dense sampling is a test oracle, not
the runtime collision algorithm.

### Driving and suspension

- `vehicle_drive_flat_heightfield`: straight acceleration, steering, braking,
  and a 100 s drive remain finite and within grounding tolerance.
- `vehicle_suspension_stays_bounded`: compression stays within travel limits;
  no contact produces no suspension or tire force.
- `vehicle_tire_uses_surface_relative_velocity`: on a translating/spinning body,
  slip, suspension load, and released velocity use the surface point velocity.
- `vehicle_slope_disables_traction`: each steep wheel loses tangential traction
  independently while normal contact remains; biome changes do not alter it.
- `vehicle_braking_and_friction_ellipse`: braking opposes relative motion and
  combined longitudinal/lateral force never exceeds `mu*N`.
- `vehicle_step_up_slope_limits`: wheel step-over obeys height/slope limits; a
  blocked chassis cannot be lifted through terrain.

### Collision and actor contact

- `vehicle_wheel_contacts_grid_not_hull_only`: wheel relief hits while the hull
  is clear, and the hit identifies the wheel part.
- `vehicle_sweep_shape_no_tunnel`: hull OBB/convex and wheel sphere/capsule
  chords match a conservative dense-cell oracle, including high speed and an
  inter-sample ridge.
- `vehicle_earliest_part_wins`: earliest TOI and deterministic tie-breaking.
- `vehicle_relative_velocity_on_spin`: wheel and terrain velocities agree at TOI.
- `vehicle_bounding_sphere_is_conservative`: randomized broad-phase results are
  a superset of all part hits.
- `vehicle_actor_contact_no_tunnel`: high-speed vehicle/agent and vehicle/vehicle
  chords do not tunnel; pinned-carrier filtering does not filter terrain or
  unrelated actors.
- Retain all `surface-collision.md` sweep, patch-boundary, rotating-body, and
  frame/LOD invariance tests with the vehicle backend enabled.

### EVA, persistence, and cleanup

- `eva_entry_capture_no_teleport`: acceptance preserves suit pose/velocity,
  requires dwell/gates, and pins without a position write.
- `eva_exit_inherits_vehicle_velocity_and_is_clear`: release inherits port
  velocity plus separation, re-enables suit control, and leaves no overlap.
- `eva_exit_rejects_unsafe_port`: steep/occupied/blocked exits are rejected
  without moving the suit or vehicle.
- `vehicle_frame_switch_does_not_change_physics`: arbitrary active-frame changes
  leave driving and EVA transition state bitwise identical.
- `vehicle_save_replay`: mid-drive, seated, capture, and release snapshots
  regenerate the same grid identity/checksum and replay deterministically; no
  mesh, LOD, camera, or render-transform state is serialized.
- `vehicle_remove_prunes_state`: vehicle removal/merge cleans occupant,
  attachment, contact, and wheel state deterministically.

### Delivery sequence

1. **Shared surface/shape foundation:** complete analytic lookup, conservative
   clearance, `sweep_actor`, and `sweep_shape` oracle tests. Exit only with the
   existing ship and suit suites green.
2. **Vehicle actor and driving:** add identity/state, fixed parts, micro-stepper,
   suspension, wheel drive, and the headless single-vehicle driving tests.
3. **Actor contact and EVA:** add vehicle/vehicle and vehicle/agent dispatch,
   then the capture/release contract and its tests.
4. **Persistence and operational gates:** add snapshot/replay, frame invariance,
   removal cleanup, and performance measurements against ADR-0008.
5. **Enablement:** obtain the vehicle ADR amendment before enabling content.
   Until then, the current ship path and Agent-only heightfield slice remain
   unchanged.
