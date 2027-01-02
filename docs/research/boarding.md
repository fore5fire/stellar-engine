# Ship/station boarding and EVA transitions

**Status:** Specification only; no engine changes.  
**Scope:** v0.3 external airlock capture for a `Kind::Agent` suit, on either a
ship or a station. Interior rooms, hatch geometry, and direct ship-to-station
transfers remain deferred.  
**Sources:** `docs/research/eva-suit.md`, ADR-0011, ADR-0006 §2,
ADR-0007, and `crates/stellar-physics/src/attachment.rs`.

## 1. Contract

Boarding is the existing physics attachment path, not a demo mode or a
render-transform operation. A ship airlock and a station airlock are both
`DockPort`s in `AttachmentState::ports`; both use the shared carrier attitude
side table and the same capture, residual-pose, pinning, and undock rules.
The generic ADR-0006 ship-docking defaults remain unchanged; EVA supplies its
own capture profile and approach adapter.

The suit keeps its normal monotonic `BodyId` throughout. Capture does not
remove, respawn, or reparent it in a presentation hierarchy. All gates and
residuals are computed from authoritative barycentric f64 state. `ActiveFrame`,
`FrameOrigin`, camera transforms, and f32 local coordinates never influence
capture or pinning.

A v0.3 airlock is an external capture port, not an interior room. Content must
place the port and its valid residual envelope outside the carrier collider.
For a spherical carrier, the port must have enough radial clearance for the
suit radius plus the full capture-distance envelope; otherwise the ordinary
sphere contact will eject the suit before capture or after undock.

## 2. Port state and residual pose

Let `R_c` be the carrier's body-fixed-to-barycentric orientation, `p` the
port-local-to-carrier rotation, and `W = R_c p` the world port orientation.
For port offset `offset` and shared angular velocity `omega`:

```text
r_port = R_c * offset
x_port = x_carrier + r_port
v_port = v_carrier + omega × r_port
axis   = W * +Z
```

Use the suit body centre as the v0.3 capture reference (`point_offset = ZERO`).
If a future adapter uses another reference point, gates use that reference but
the residual still pins the suit body origin, never the eye or render point.

At capture, with suit position `x_s` and docking-interface orientation `A`:

```text
rho = x_s - x_port
q   = W⁻¹ * rho                 // Attachment.port_local_offset
Q   = W⁻¹ * A                   // Attachment.port_local_frame
```

The gates bound `|q|` and its lateral component. Store the complete `Q`, not
just an axis: alignment limits the interface axis, while roll can remain
arbitrary. Storing the full residual prevents a roll/yaw snap.

While pinned, the existing attachment projection is the sole writer of the
carried pose:

```text
r_total = R_c * (offset + p * q)
x_s'    = x_carrier + r_total
v_s'    = v_carrier + omega × r_total
A'      = W * Q
```

If the interface/look adapter uses a fixed interface-to-look rotation, apply
that same fixed rotation when reconstructing look orientation. Do not infer
physics orientation from a render `Transform`.

The approach frame's `+Z` is the docking-interface normal and must point along
the port outward axis for alignment. For a face-in EVA approach, explicitly
adapt look forward to this convention (normally the opposite direction); do
not silently change the shared docking gate to accept antiparallel axes.

## 3. Capture and dwell

The EVA starting profile is:

| Gate | Starting value | Meaning |
|---|---:|---|
| Distance | `0.3 m` | `|rho| <= max_distance_m` |
| Lateral | `0.1 m` | Initial EVA tuning; `|rho - axis*(rho·axis)| <= max_lateral_m` |
| Relative speed | `0.2 m/s` | `|(v_s - v_port)| <= max_relative_speed_mps` |
| Alignment | `5°` | Initial EVA tuning; `axis · (A*+Z) >= cos(max_angle_rad)` |
| Dwell | `0.5 s` | All gates pass continuously in simulated time |

Distance, speed, and dwell are the starting targets named by `eva-suit.md`.
Lateral and alignment values are proposed EVA tuning values, not changes to
ADR-0006 ship defaults; both remain configurable and tested at boundaries.

Evaluate `evaluate_capture` at fixed suit micro-step boundaries with the actual
micro-step `dt`, not once per render frame and not with a macro-step that can
skip the capture volume. Each `(suit, carrier, port)` candidate has independent
dwell state. Any failed gate resets that candidate's dwell; a pending evaluation
creates no attachment. Pause consumes no dwell, and warp advances it only through
the same fixed simulation steps.

On acceptance:

1. Compute `q` and `Q` from the current, unmodified suit and port state.
2. Insert the `Attachment` and remove the candidate dwell record.
3. Leave suit position and velocity untouched at the transition. Do not assign
   `x_s = x_port`, zero relative velocity, or refill life support.
4. Clear the derived acceleration cache/free-set state as required by the
   attachment path. Subsequent carried motion comes only from projection.

A nonzero relative velocity allowed by the speed gate is not integrated while
pinned. The next attachment projection derives the carrier-point velocity;
this is a bounded constraint correction, not a teleport. Tests must distinguish
that correction from an unintended position snap.

## 4. Pinning and servicing

Once attached, the suit is excluded from free-body integration, gravity
accumulation, and contacts. After carrier integration and after TOI
interpolation, project attachments in ascending child `BodyId` order. The suit
runs no free-flight micro-steps, thrust, walking, or tether solve while pinned;
its tether remains stored but dormant. The carrier absorbs the suit's tiny
momentum under the existing test-particle attachment approximation.

No capture, pinning-transition, or service code performs a separate position or
velocity assignment. Projection is the only carried-state writer. At the same
carrier state, the residual transform algebraically reproduces the captured
pose up to f64 round-off; later motion follows the carrier and spin exactly.

Pinned life support advances once per fixed simulation step with idle
consumption. An explicit service interaction refills oxygen, energy, and jet Δv
at configured rates, net of idle consumption and clamped to capacity. Capture
alone does not refill, and service never writes suit position or velocity.

## 5. Undocking and other transitions

Undock is an explicit transition from pinned to free EVA:

```text
r_total = current pinned carrier-relative offset
v_point = v_carrier + omega × r_total
v_release = v_point + separation_velocity
```

Keep the current pinned position; remove the attachment and its dwell record,
clear the free-set cache, and restore free suit integration. Use a small outward
port-normal separation delta at most about `1 m/s`. With zero separation, release
velocity is exactly the current pinned point velocity; with separation, only the
intentional delta changes velocity. Re-evaluate tether and surface/support
constraints afterward without an additional snap. The carrier/suit pair becomes
contact-eligible on the next fixed step, so port clearance is required to avoid
an initial overlap.

The transition graph is:

```text
ship exit -> free EVA       (spawn; no capture or dwell)
free EVA  -> capturing      (persistent dwell record)
capturing -> pinned         (accepted residual attachment)
pinned    -> free EVA       (explicit undock)
```

A ship-to-station transfer is `pinned(ship) -> free -> pinned(station)`, never a
direct attachment swap or teleport. Ship exit inherits ship velocity plus the
small separation velocity and is a spawn, not a capture. Carrier removal or
merge releases a pinned suit in place with zero separation and prunes all
references; it does not leave a dangling attachment or dwell record.

## 6. Persistence and determinism

Port definitions, residual `q`/`Q`, attachment identity/time, and dwell records
are authoritative snapshot state. Suit state, shared attitudes, tethers, and
life support use the EVA snapshot contract and backward-compatible defaults.
Do not serialise derived active-frame poses or render transforms. Snapshots are
taken at fixed-step boundaries, never inside a micro-step/contact resolution.
Load reconstructs the pinned pose from carrier state plus residual and restores
the same dwell/service state without replaying capture.

## 7. Required tests

Headless `stellar-physics` coverage:

- `boarding_capture_no_teleport`: for both ship and station carriers, acceptance
  preserves position and velocity exactly, requires dwell, stores bounded `q` and
  full `Q`, and projection reproduces the captured pose within f64 round-off.
  Check the bounded velocity constraint correction separately from position
  continuity.
- `boarding_capture_gate_matrix_and_dwell`: distance, lateral, speed, and
  alignment boundaries accept/reject correctly; every failure resets dwell;
  candidates are independent; pause and render-frame count do not consume dwell;
  warp uses fixed simulated time.
- `boarding_pinning_shared_attitude`: moving and spinning ship/station carriers
  carry the fixed residual for 10k steps without drift, carrier back-reaction, or
  pinned contact events; port and suit velocities include `omega × r`.
- `boarding_undock_no_snap`: zero separation preserves position and exact pinned
  velocity; outward separation adds only its delta; free integration, tether,
  and support resume without another position correction.
- `boarding_residual_orientation`: nonidentity carrier, port, interface, and look
  frames reconstruct the captured orientation without roll/yaw snap.
- `airlock_service_restores_resources`: capture alone does not refill; explicit
  service restores to capacity without pose/velocity writes; pinned idle
  consumption occurs once per fixed step.
- `ship_exit_inherits_velocity` and `station_anchor_uses_shared_spin`: exit is a
  spawn with the documented velocity inheritance, and station capture/release
  uses the shared attitude and spin rather than demo-only port math.
- `airlock_clearance_and_contact`: valid capture and undock poses remain outside
  the carrier collider, with no tunnelling or initial overlap.
- `save_with_suit_tether_life_support_roundtrip`: mid-dwell, pinned, mid-service,
  and just-undocked snapshots replay 100 macro steps bitwise; pre-EVA snapshots
  still load.
- `frame_switch_does_not_change_suit_result`: arbitrary active-frame changes
  leave capture, residual, pinning, undock, and resource trajectories bitwise
  unchanged.
- `remove_prunes_eva_state`: carrier removal/merge cleans suit, tether, contact,
  attitude, attachment, dwell, and life-support state deterministically and
  releases the suit safely.

Demo/integration coverage verifies ship exit, capture and service on both ship
and station airlocks, undock, ship-to-station transfer through free EVA, spinning
station behaviour, frame rebasing, and save/reload continuity.
