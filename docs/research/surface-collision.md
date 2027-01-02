# Surface collision: analytic heightfield walking and vehicles

**Status:** Research specification; no engine code is changed by this document.
**Inputs:** `docs/adr/0015-terrain-heightfield.md` (normative terrain contract),
`docs/adr/0011-eva-nested-frames.md`, `docs/research/terrain-impl.md`,
`docs/research/collision.md`, and `docs/research/collider-shapes.md`.

## 1. Scope and invariants

The baked `HeightGrid` is the only terrain collision authority. Rendering
meshes, chunk LOD, skirts, camera transforms, and pre-erosion noise never
participate in physics. All authoritative positions, velocities, queries, and
sweep parameters are `f64` in the barycentric frame; body-fixed and patch
coordinates are used only inside a query.

The current terrain slice enables heightfield collision for `Kind::Agent`
walking only. A ship remains on the existing macro-step sphere approximation.
Vehicle collision is specified below as a follow-up contract, not as permission
to enable vehicles in the current slice; enabling it requires an ADR amendment
and a vehicle-specific actor/stepper.

Outside the authored patch, or on a body without a terrain profile, use the
analytic sphere (`h = 0`). The patch boundary taper must make this transition
continuous. Water, multiple patches, dynamic terrain, and rendered-triangle
collision are not part of this specification.

## 2. Analytic surface query

### 2.1 Patch mapping and containment

For body centre `C`, datum radius `R`, body-fixed anchor normal `a`, and
orthonormal tangent axes `east`, `north`:

```text
d(x,y) = normalize(a + (x*east + y*north) / R)
S(x,y) = C + (R + H(x,y)) * d(x,y)
```

`H(x,y)` is bilinear interpolation of the four surrounding grid nodes, with
`f32` node values promoted to `f64`. The inverse mapping is evaluated in `f64`:

```text
t = d / dot(d,a) - a
x = R * dot(t,east)
y = R * dot(t,north)
```

Explicitly test `x,y` against the patch extent before sampling. Clamping is
only for gradient samples at an edge; it must never turn an outside direction
into an interior terrain query. Both `surface_radius(body,direction)` and the
probe use the same `R + H` result.

The probe returns the surface point `S(x,y)` under the query direction. Its
`signed_distance_m` is the **radial signed clearance**

```text
|p - C| - (R + H(x,y))
```

not a claim that this is the exact Euclidean distance to a steep or curved
surface. Shape-aware swept queries must use the conservative clearance rules
in §4 rather than treating radial clearance as an exact distance.

### 2.2 Normals and moving surfaces

Compute the height gradient by central differences at the query `(x,y)`, using
half-cell spacing and clamped edge samples. Do not use the discontinuous
bilinear-cell derivative or a nearest-node normal. In the patch tangent basis,
the smoothing normal is

```text
n_patch = normalize(-dH/dx * east - dH/dy * north + up)
```

For the curved/gnomonic patch, apply the same mapping Jacobian used for the
surface point when converting this gradient to a geometric normal; at the
anchor this reduces to the expression above. The physics normal is the shared
query-point normal, rotated by `BodyAttitude`. Camera normal smoothing is
presentation-only and never changes slope or contact results.

At the returned surface point `r = S - C`, the surface velocity is

```text
v_surface = v_body + omega_body × r
```

in barycentric coordinates. No Coriolis, centrifugal, or other rotating-frame
force is added to the actor integrator.

### 2.3 Query results

`closest_surface` returns at least:

```text
SurfaceHit {
    body,
    point,                 // barycentric f64 surface point
    normal,                // unit outward barycentric f64 normal
    signed_distance_m,     // radial signed clearance
    surface_velocity,      // v_body + omega × r
}
```

`sweep_actor`/`sweep_shape` additionally return the earliest time of impact
`toi_s` in `[0, dt]`, the contact point and normal at that time, the surface
velocity, and, for a multi-part vehicle, the colliding component id. An initial
overlap reports `toi_s = 0`; touching counts as contact; a hit after the step
does not.

## 3. Walking, step-up, and slopes

### 3.1 Grounding is the walking mechanism

The suit uses deterministic micro-steps no larger than `1/60 s`. Every
micro-step performs a closest-surface query and, when needed, a swept query.
Grounding projection runs every micro-step; the sweep is an anti-tunnelling
safety net, not a substitute for grounding.

A suit is grounded when its support clearance is within `ground_snap_m` and its
velocity relative to `v_surface` is not separating faster than the jump
threshold. While grounded:

1. Project penetration out along the support normal (or the equivalent radial
   projection on the sphere backend).
2. Remove inward relative normal velocity, preserving tangential velocity.
3. Drive tangential velocity relative to `v_surface` toward the walk target with
   the existing acceleration clamp.
4. Keep the actor's authoritative position in barycentric `f64`; eye height and
   camera smoothing are presentation only.

The initial walking collider is the existing suit sphere (about 0.4 m radius).
A capsule can replace it later through the same probe API; it must not require
a second walking controller.

### 3.2 Step-up

Step-up is a grounded controller query over the analytic grid, not a new
collider and not permission to teleport through terrain. A suitable initial
profile is `max_step_height_m = 0.35` for a suit and a look-ahead of
`max(0.5 m, 1.5 * actor_radius)`; both are content-configurable research
defaults, not existing gameplay constants.

For a grounded actor with desired horizontal motion:

1. Query a candidate support point one look-ahead distance ahead in the motion
   direction. Let `rise = H_candidate - H_current` along the support path.
2. Accept an upward step only when `0 < rise <= max_step_height_m`, the
   candidate normal passes the actor's slope limit, and the candidate support
   is reachable without an earlier blocking contact. Downward motion uses the
   ordinary ground-snap rule rather than step-up.
3. Re-run the swept query for the proposed move. If it reports an earlier
   non-support contact, reject the step and use normal contact response.
4. On acceptance, place the actor at the candidate support plus its collider
   radius along that support normal, remove only inward relative normal
   velocity, and preserve the tangential relative velocity. Do not add a
   step impulse.
5. Never step while airborne, jumping, sliding above the slope limit, or when
   the candidate would put any part of the actor inside another collider.

Because a heightfield is continuous, this handles small rises and steep grid
features; it does not create stairs, rocks, props, or vertical cliffs. Those
require separate geometry.

### 3.3 Slope limits

Let `up = normalize(S - C)` be the local radial up at the support point and
`n` the unit physics normal. The slope test is

```text
traction allowed iff dot(n, up) >= max_walk_slope_cos
```

with the existing default `max_walk_slope_cos = cos(50°)`. Above the limit,
disable walking traction and let the relative tangential gravity component
slide the actor. Use the unsmoothed query normal for this decision; only the
camera uses a smoothed normal. Outside the patch the normal is radial and the
sphere backend applies the same limit.

## 4. Swept heightfield tests

### 4.1 Relative motion and certified clearance

The sweep uses the same integrated chord as the actor step, not an endpoint
penetration test. For a moving or rotating body, evaluate the body pose at each
sample using the same attitude rule as integration; do not silently treat a
spinning surface as stationary. For the current suit micro-window, the body
field may be held at the macro endpoint as specified by ADR-0011, but the
surface velocity still includes `omega × r`.

For a sphere/capsule actor, include the actor radius in the clearance query.
A raw radial clearance is not sufficient on a slope. In the local tangent-plane
case, if `v >= 0` is vertical clearance above an `L`-Lipschitz height graph,
then

```text
distance_to_graph >= v / sqrt(1 + L^2)
```

so a sphere of radius `r` is certified separated when
`v / sqrt(1 + L^2) > r`. Use this as a conservative lower-bound clearance,
including the actor radius. For the curved patch, include the mapping
Jacobian and a validated curvature padding in `L` and in the local clearance
calculation. If a certified bound is unavailable, subdivide or use a
conservative fallback; never declare a miss from an unbounded sample.

The grid header's `max_slope` must be a conservative Lipschitz bound over the
bilinear cells, including their cell gradients. A node-only maximum is not
enough unless it is validated and padded. The sweep uses the actual grid
geometry for refinement; the smoothed controller normal is not a clearance
bound.

### 4.2 Sampling, subdivision, and bisection

1. Transform the actor start/end chord into the body-fixed query frame in
   `f64`, while retaining the body pose at each sample.
2. Start with segments of length `ds <= min(1 m, grid_step/2)` (1 m for the
   default 2 m grid). Evaluate analytic clearance at ordered samples.
3. Let `L_c` be a certified Lipschitz bound for clearance along the chord. If
   the minimum sampled clearance is below `L_c * ds/2`, subdivide before
   accepting a miss. For the height-only case this includes the terrain
   `max_slope * ds/2` guard; actor radius, mapping, and rotation can require a
   larger bound.
4. Process brackets in motion order. The first penetrating or potentially
   penetrating bracket wins; do not let a later hit hide an earlier one.
5. Bisect the first bracket in `f64`. Ten iterations are the starting contract
   for a 1 m bracket; for longer chords continue until the spatial bracket is
   at most 1 mm (or a documented tighter tolerance), with a fixed iteration
   cap. Use the last clear endpoint for a no-penetration response when needed.
6. At the patch boundary, test both the heightfield and the exterior sphere and
   choose the earliest hit. Outside the patch, the sphere uses the frozen
   `time_of_impact` quadratic.
7. If no bracket is penetrating after certified subdivision, return no hit.
   Non-finite inputs are rejected deterministically rather than producing NaN
   contact state.

The conservative bound may cause early subdivision or a conservative contact,
but must never cause a missed collision. Final TOI refinement uses the analytic
cell/shape query, not a rendered mesh or a dense runtime sampling loop.

On impact, advance to TOI by chord interpolation, then apply the existing
inelastic response policy: remove inward relative normal velocity, preserve
tangential velocity, and engage grounding at low speed. Re-query the remainder
of the step after a response with the existing deterministic contact cap.

## 5. Vehicle surface collision (follow-up contract)

ADR-0015 explicitly defers ship/vehicle heightfield collision. The following
is the required design for a later vehicle ADR; it does not change the current
ship path.

### 5.1 Actor and broad phase

A vehicle is a local actor with authoritative barycentric `f64` rigid state and
a deterministic vehicle micro-stepper. Its collision is a fixed set of parts:
a hull OBB/convex hull and wheel spheres or capsules, each with a vehicle-local
pose. A bounding sphere/AABB may be used for broad phase, but final contact
must test all parts and return the earliest hit. A single hull sphere is not an
acceptable substitute because it misses wheel contact and creates false hull
contacts.

### 5.2 Shape-aware sweeps

Add a `sweep_shape` operation alongside the sphere `sweep_actor` operation:

- Sphere and capsule wheels use the analytic clearance/conservative-advancement
  path with their actual radii and spine.
- Hull OBB/convex parts use a conservative swept-volume/grid-cell query. Cell
  bounds are derived from grid corner heights and the shared curved mapping,
  with validated padding; rendered triangles are not used. If an exact shape
  distance oracle is unavailable, use a conservative bounding-volume fallback
  and report a potential hit for refinement rather than returning `None`.
- Each part's velocity is `v_vehicle + omega_vehicle × r_part`. The terrain's
  `v_surface` and the part velocity are both evaluated at TOI.
- Return the part id so suspension, wheel traction, and impact response can
  distinguish a wheel from the hull.

Vehicle step-up is a wheel/step-over rule, not a chassis teleport. A grounded
driven wheel may use the vehicle profile's step height only when its candidate
support is within the drive-slope limit and the complete vehicle swept query
has no earlier hull or other-part blocker. The chassis must remain outside the
terrain after the move.

Each wheel's traction is gated by its own contact normal and the vehicle's
`max_drive_slope_cos`; excessive-slope wheels slide. The chassis support normal
may be derived from the contact set for stability, but it must not hide a steep
individual wheel contact. Biome materials never alter traction.

## 6. Required tests

All physics tests are headless and `f64`; dense sampling is a test oracle, not
a runtime collision algorithm.

### 6.1 Analytic lookup and walking

- `heightfield_lookup_matches_grid`: exact nodes, bilinear cell centres and
  edges, finite edge gradient clamps, inverse mapping round trips, and explicit
  outside-patch sphere delegation.
- `surface_radius_matches_probe`: anchor and arbitrary directions return the
  same `R + H` from the frame resolver and `closest_surface`.
- `heightfield_normal_is_gradient`: flat and ramp normals, query-point central
  differences, no nearest-node/cell-derivative discontinuity, finite edges, and
  correct attitude rotation.
- `max_slope_bounds_all_cells`: recompute a conservative bound over every
  bilinear cell and verify the header bound is not smaller.
- `walk_on_heightfield_follows_surface`: a 100 s walk stays within the grounding
  tolerance without penetration; slopes above 50° slide; a spinning body
  supplies `v_body + omega × r`.
- `step_up_accepts_only_small_walkable_rise`: a rise below the configured limit
  is accepted, a larger rise is rejected, and the accepted move preserves
  tangential relative velocity.
- `step_up_rejects_airborne_steep_or_blocked`: jumping/airborne actors, steep
  candidate normals, and an earlier blocking contact cannot be stepped through.
- `patch_edge_taper_and_sphere_delegation`: walking across the boundary has no
  cliff or discontinuity and outside queries use `h = 0`.

### 6.2 Swept tests

- `swept_test_no_tunnel`: high-speed drops onto steep terrain, an inter-sample
  dip that requires subdivision, actor-radius expansion, initial overlap,
  touching, and a hit exactly at the step end.
- `swept_test_speed_invariant`: the same geometry and displacement produces the
  same TOI fraction across slow and very fast chords.
- `swept_test_matches_dense_oracle`: deterministic random grids/chords compare
  against dense sampling; no real penetration is missed and no hit is reported
  materially before the first penetrating sample.
- `swept_test_rotating_body`: body attitude and surface velocity are sampled
  consistently, with no stationary-terrain assumption.
- `swept_test_patch_boundary`: inside heightfield and outside sphere hits are
  ordered by the earliest TOI.
- `frame_switch_does_not_change_physics` and
  `terrain_does_not_change_physics`: frame changes and render chunk loading/LOD
  changes leave 100 macro steps bitwise identical with the collision backend
  held fixed.

### 6.3 Vehicle tests (required before vehicle enablement)

- `vehicle_wheel_contacts_grid_not_hull_only`: a wheel contacts relief while
  the hull remains clear, and the hit identifies the wheel part.
- `vehicle_sweep_shape_no_tunnel`: hull OBB/convex and wheel sphere/capsule
  chords match a conservative dense-cell oracle, including high speed and an
  inter-sample ridge.
- `vehicle_step_up_slope_limits`: wheel step-over obeys its configured height
  and drive-slope limits; a blocked chassis cannot be lifted through terrain.
- `vehicle_relative_velocity_on_spin`: wheel and terrain velocities agree at
  TOI and traction uses their relative velocity.
- `vehicle_bounding_sphere_is_conservative`: the broad-phase bounding volume
  is a superset of all part hits on randomized scenes.
- `vehicle_save_replay`: mid-drive snapshots regenerate the same grid identity
  and replay deterministically; no mesh/LOD state is serialized.
