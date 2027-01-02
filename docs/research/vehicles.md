# Surface vehicles: heightfield driving, collision follow-up, and EVA transitions

**Status:** Research specification; no engine code is changed by this document.
**Inputs:** `docs/research/surface-collision.md` (normative surface and sweep
contract), `docs/adr/0015-terrain-heightfield.md`, `docs/adr/0011-eva-nested-frames.md`,
`docs/research/eva-suit.md`, `docs/research/collider-shapes.md`, and
`docs/adr/0006-contacts-and-attachments.md` / `docs/adr/0007-snapshot-schema.md`.

## 1. Scope and invariants

This is a follow-up contract for a later vehicle ADR. It does **not** enable
vehicle heightfield collision in the current slice and does not change the
existing `Kind::Ship` macro-step sphere path. Enablement requires an ADR
amendment and a vehicle-specific actor/stepper.

The baked `HeightGrid` remains the only terrain collision authority. Rendering
meshes, chunk LOD, skirts, camera transforms, biome tint, and pre-erosion noise
never participate in physics. Authoritative vehicle pose, velocity, angular
velocity, wheel state, contacts, and queries are `f64` in the barycentric frame.
Body-fixed and patch coordinates are used only inside a query. Outside the
authored patch, or on a body without a terrain profile, the analytic sphere
(`h = 0`) is used.

Water, multiple patches, dynamic terrain, rendered-triangle collision, and
enclosed vehicle interiors are outside this specification.

## 2. Vehicle actor and state

A surface vehicle is a local actor with an additive `Kind::Vehicle` identity and
a deterministic vehicle micro-stepper. It is excluded from the celestial
Yoshida step. As with the suit actor in the first EVA slice, celestial gravity
is sampled through the existing force kernel with the field held at the macro
endpoint; there is no celestial back-reaction. The vehicle's own mass and
inertia are used for its rigid contact response. This test-particle
approximation must be documented rather than silently treating the vehicle as
an n-body body.

A defaulted `vehicles: BTreeMap<BodyId, VehicleState>` side table avoids changing
`Body` serde fields. `VehicleState` contains, at minimum:

```text
position, velocity, orientation, angular_velocity       // barycentric f64
mass, inertia, centre_of_mass                           // f64
config, input_intent, wheel_states, contact_states      // f64 / ordered ids
occupant_attachment                                     // optional BodyId/port
```

The collision shape is a fixed, ordered set of vehicle-local parts: a hull OBB
or convex hull and wheel spheres/capsules, each with a stable part id and local
pose. A single hull sphere is not sufficient. Wheel spin, steering, suspension
compression, and suspension velocity are authoritative wheel state, not render
animation state.

The vehicle micro-step is no larger than `1/60 s`, with a fixed micro-step count
and a shortened final step. Swept queries, rather than the micro-step size, are
the high-speed anti-tunnelling mechanism. Macro integrator and `StepConfig`
semantics remain unchanged.

## 3. Driving physics on the heightfield

### 3.1 Contact and suspension

Each wheel queries the shared surface probe for its actual sphere/capsule part.
The query supplies the terrain point, unsmoothed physics normal, radial or
shape-aware clearance as appropriate, and

```text
v_surface = v_body + omega_body × r_surface.
```

For a wheel contact point `p`, the chassis point velocity is
`v_chassis(p) = v_vehicle + omega_vehicle × (p - position)`. All traction and
suspension calculations use velocity relative to `v_surface`, including on a
spinning body.

Let `z` be suspension compression clamped to `[0, max_travel]`, `n` the contact
normal, and `u_n = dot(v_contact - v_surface, n)`. With contact present, the
starting suspension load is

```text
N = clamp(k_suspension * z - c_suspension * u_n, 0, N_max).
```

Apply `N*n` to the chassis at the wheel mount/contact and apply the equal and
opposite internal reaction in the wheel/suspension model. With no contact,
`N = 0`. Suspension force is not a substitute for collision response: the swept
query and non-penetration projection remain authoritative, and suspension
compression never teleports the chassis.

A wheel is grounded only when its actual part is within the configured ground
snap distance and its relative normal velocity is compatible with contact.
Grounding is re-evaluated every micro-step. Camera suspension smoothing and
visual wheel travel are presentation only.

### 3.2 Wheel drive and tire forces

For each contacted wheel, construct a tangent rolling direction `t` from the
steered wheel forward axis projected onto the contact tangent plane, and a
lateral direction `l = normalize(n × t)`. Use a deterministic fallback when the
projection degenerates. Let `r` be wheel radius and `spin_rate` the signed wheel
spin rate, with positive spin corresponding to positive forward rolling.

Define longitudinal and lateral slip speeds at the contact patch:

```text
s_long  = dot(v_contact - v_surface, t) - r * spin_rate
s_lat   = dot(v_contact - v_surface, l).
```

A starting linear slip model is

```text
F_long = -clip(C_long  * s_long, -mu * N, mu * N)
F_lat  = -clip(C_lat   * s_lat,  -mu * N, mu * N).
```

Scale the pair together if necessary so
`sqrt(F_long^2 + F_lat^2) <= mu*N`. Apply the force at the contact point; its
rigid-body torque is `(p - centre_of_mass) × F`. The reaction torque on wheel
spin is `-r*F_long`, with motor and brake torques integrated using the wheel
inertia. Thus throttle produces forward force through slip, braking opposes
motion, and a freely rolling wheel has approximately zero longitudinal slip.
The exact motor torque curve, slip stiffnesses, and friction coefficient are
content configuration, not render state.

Traction is gated per wheel, not by an averaged chassis normal. If

```text
dot(n, radial_up) < max_drive_slope_cos,
```

set that wheel's tangential drive/brake/lateral friction forces to zero and let
the relative tangential gravity component slide it. Normal contact response is
still applied. Biome materials and visual tint never alter `mu` or traction.

### 3.3 Micro-step order and step-over

Each micro-step uses this deterministic order:

1. Refresh terrain contacts and evaluate gravity, suspension, motor, brake, and
   tire forces from the current state.
2. Integrate chassis rigid state and wheel spin with the actor micro-integrator.
3. Sweep every collision part over the integrated chord. Advance to the earliest
   TOI, resolve the contact using relative part/terrain velocity, and re-query
   the remainder with the existing deterministic contact cap.
4. Project low-speed grounded wheel support out of penetration and remove only
   inward relative normal velocity, preserving tangential velocity. Update
   contact/suspension state.
5. Commit the micro-step. No frame transform or rendered wheel pose feeds back
   into physics.

Vehicle step-over is a wheel rule, not a chassis teleport. A grounded driven
wheel may use the vehicle profile's step height only when the candidate support
is within that wheel's drive-slope limit and the complete vehicle swept query
has no earlier hull or other-part blocker. The chassis and every other part must
remain outside terrain after the move. Downward motion uses ordinary ground
snap; airborne wheels never step up.

## 4. Collision follow-up required before enablement

The following are prerequisites, not optional optimizations:

1. Land the `surface-collision.md` analytic lookup, conservative clearance
   bounds, and `sweep_actor` tests first.
2. Add `sweep_shape` alongside `sweep_actor`. Sphere/capsule wheels use their
   actual radii and spines. Hull OBB/convex parts use a conservative swept
   volume/grid-cell query with validated padding. If an exact shape distance
   oracle is unavailable, return a conservative potential hit for refinement;
   never return `None` merely because the exact solver is missing.
3. Return `toi_s`, contact point/normal, terrain surface velocity, and colliding
   vehicle part id. Evaluate both part and terrain velocities at TOI. Select the
   earliest hit across all parts, with a deterministic part-id tie-break.
4. A bounding sphere/AABB may broad-phase reject, but must be a superset of all
   part hits. Final contact tests every part. Rendered triangles and LOD never
   enter the query.
5. Add vehicle/vehicle and vehicle/agent pair dispatch using the same part
   shapes and earliest-TOI ordering. Pinned carrier pairs are excluded only as
   specified by the attachment contract; terrain and other actors remain
   relevant. A vehicle-enabled EVA scenario cannot leave the exiting suit free
   to pass through the vehicle.
6. On impact, use the configured inelastic/restitution policy and re-query the
   remainder. On contact-cap exhaustion, halt the remaining motion and report
   saturation; never continue through terrain.

The initial driving slice supports terrain and existing body/ship colliders.
Vehicle/vehicle and vehicle/agent contacts are required before general vehicle
enablement with EVA, even though they can be implemented after the first
single-vehicle headless driving tests.

## 5. Transitions from EVA

The suit remains a persistent `Kind::Agent`; seating is an attachment/control
state, not a second physics body or a render mode.

### 5.1 EVA to vehicle

A compatible seat/occupant port uses the existing fixed-step capture machinery
with configurable human-scale gates (starting targets: distance `0.3 m`,
relative speed `0.2 m/s`, dwell `0.5 s`, plus lateral and alignment checks).
A failed gate resets dwell.

On acceptance:

- Leave the suit's barycentric position and velocity untouched at capture and
  store its bounded residual port-local pose.
- Pin it through the existing attachment projection; suspend independent suit
  micro-stepping, thrust, and ground control while pinned.
- Keep the carrier pair filtered, but do not use pinning to put the occupant or
  vehicle inside terrain. The vehicle swept shape must include the occupant
  clearance requirement.
- Transfer driving intent only after capture. The vehicle's velocity is not
  reset to zero or to the suit's old velocity.

Occupant mass/inertia is either included in the vehicle rigid-body configuration
while seated or explicitly covered by a documented test-particle approximation;
it must not disappear silently.

### 5.2 Vehicle to EVA

The first slice exposes open-cabin/exterior occupant ports. Enclosed cabin
interior paths and high-speed bailout are deferred. Exit requires a compatible
port, low relative port speed, a clear separation sweep, and no overlapping
terrain or other collider along that sweep.

Release the same pinned suit at its current barycentric port pose. Restore free
suit integration using the vehicle port velocity

```text
v_port = v_vehicle + omega_vehicle × r_port
```

plus the configured separation velocity (at most about `1 m/s`), using the
existing undock rule. Do not snap from a seat to a distant door and do not zero
the inherited velocity. Re-enable suit gravity, thrust, tether, and support
queries only after the clear release; clear vehicle driving intent.

A frame/focus change is an atomic presentation update in barycentric `f64`.
It never changes capture, release, contact, or driving state.

## 6. Required tests

All physics tests are headless and `f64`; dense sampling is a test oracle, not
the runtime collision algorithm.

### 6.1 Driving and suspension

- `vehicle_drive_flat_heightfield`: straight acceleration, steering, braking,
  and a 100 s drive remain finite and within grounding tolerance.
- `vehicle_suspension_stays_bounded`: compression remains within travel limits;
  no contact produces no suspension or tire force.
- `vehicle_tire_uses_surface_relative_velocity`: on a translating/spinning body,
  slip, suspension load, and released velocity use `v_surface = v_body + omega × r`.
- `vehicle_slope_disables_traction`: each steep wheel loses tangential traction
  independently while normal contact remains; biome changes do not alter it.
- `vehicle_braking_and_friction_ellipse`: braking opposes relative motion and the
  combined longitudinal/lateral force never exceeds `mu*N`.
- `vehicle_step_up_slope_limits`: wheel step-over obeys height and slope limits;
  a blocked chassis cannot be lifted through terrain.

### 6.2 Collision and actor contact

- `vehicle_wheel_contacts_grid_not_hull_only`: a wheel hits relief while the hull
  remains clear and the hit identifies the wheel part.
- `vehicle_sweep_shape_no_tunnel`: hull OBB/convex and wheel sphere/capsule
  chords match a conservative dense-cell oracle, including high speed and an
  inter-sample ridge.
- `vehicle_earliest_part_wins`: simultaneous/near-simultaneous part candidates
  return the earliest TOI with deterministic tie-breaking.
- `vehicle_relative_velocity_on_spin`: wheel and terrain velocities agree at TOI.
- `vehicle_bounding_sphere_is_conservative`: randomized broad-phase results are
  a superset of all part hits.
- `vehicle_actor_contact_no_tunnel`: high-speed vehicle/agent and
  vehicle/vehicle chords do not tunnel; pinned-carrier filtering does not filter
  terrain or unrelated actors.
- Retain all `surface-collision.md` sweep, patch-boundary, rotating-body, and
  frame/LOD invariance tests with the vehicle backend enabled.

### 6.3 EVA transitions and persistence

- `eva_entry_capture_no_teleport`: acceptance preserves suit pose/velocity at
  capture, requires dwell/gates, and pins without a position write.
- `eva_exit_inherits_vehicle_velocity_and_is_clear`: release inherits the port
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

## 7. Enablement sequence

1. Complete the shared shape-aware heightfield sweep and its oracle tests.
2. Add the vehicle actor, fixed parts, suspension, wheel drive, and headless
   driving tests.
3. Add actor/actor contact and the EVA capture/release contract.
4. Add snapshot/replay, frame-invariance, removal, and performance gates.
5. Obtain the vehicle ADR amendment before enabling content. Until then, the
   current ship path and Agent-only heightfield slice remain unchanged.
