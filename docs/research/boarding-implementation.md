# Boarding implementation plan

**Status:** Implementation plan only; no code changes.  
**Scope:** v0.3 external airlock capture for a `Kind::Agent` suit on a ship or station. Interior rooms, hatch geometry, and direct ship-to-station attachment transfers remain deferred.  
**Basis:** `docs/research/boarding.md`, `docs/research/eva-suit.md`, `docs/research/eva-impl.md`, ADR-0006, ADR-0007, ADR-0011, and the current physics/demo modules.

## 1. Reconcile the existing implementations first

The current tree has two important gaps that must not be hidden by a demo-only boarding implementation:

- `stellar-physics/src/attachment.rs` already owns ports, capture gates, dwell, residual attachments, projection, and undock, but still uses the v0.2 identity-carrier/`DockPort.angular_velocity` model. It must consume the shared `PhysicsWorld::attitudes` side table before EVA uses it.
- `stellar-demo/src/boarding.rs` and parts of `eva.rs` contain pure, parallel capture/residual helpers. They are useful references, but must become thin adapters over physics rather than a second authoritative implementation. The physics crate does not yet have the planned `Kind::Agent`/suit side tables, so those EVA foundations are prerequisites.

Keep the generic ADR-0006 `CaptureCriteria::default()` unchanged. EVA gets an explicit profile with distance `0.3 m`, lateral `0.1 m`, relative speed `0.2 m/s`, alignment `5°`, and dwell `0.5 s`. The suit remains a normal monotonic `BodyId`; its barycentric `Body` position/velocity remain authoritative. A physics `SuitState` stores intent, look/control, grounding, tether, and life-support state, not a duplicate authoritative pose.

## 2. Module layout

| Path | Planned responsibility |
|---|---|
| `crates/stellar-physics/src/body.rs` | Add `Kind::Agent`; keep `Body` fields and serde shape stable. |
| `crates/stellar-physics/src/world.rs` | Add defaulted, deterministic suit/tether/attitude side tables; exclude agents from n-body integration; orchestrate macro and suit stepping; prune all EVA references on remove/merge. |
| `crates/stellar-physics/src/suit.rs` | Suit configuration/state, look and intent, fixed `advance_suits` micro-steps, pinned/free branching, and capture/undock orchestration. |
| `crates/stellar-physics/src/boarding.rs` | Thin EVA adapter: profile constants, look-to-docking-interface conversion, and calls into `attachment.rs`; no duplicate gate or residual mathematics. |
| `crates/stellar-physics/src/attachment.rs` | Shared ship/station port state, attitude-aware capture, residual `q`/`Q`, dwell, projection, pinning, undock, and carrier cleanup. |
| `crates/stellar-physics/src/life_support.rs` | Move the resource model into physics; fixed-step free/pinned consumption and explicit compatible-airlock service. |
| `crates/stellar-physics/src/tether.rs`, `surface.rs` | Prerequisite moving-anchor tether and sphere-support constraints; remain dormant while pinned and resume after release. |
| `crates/stellar-physics/src/lib.rs` | Export the new EVA/boarding APIs without changing existing generic docking defaults or `StepConfig`. |
| `crates/stellar-demo/src/eva.rs`, `boarding.rs` | Input/content adapters, exit spawning, airlock targeting, HUD, and scenario wiring. Retire duplicate authoritative capture/projection code and delegate to physics. |
| `crates/stellar-engine/src/render/*` | Presentation-only interpolation and `ActiveFrame` conversion. Do not use `DockState`, camera, or render transforms as physics state. |
| `crates/stellar-engine/src/snapshot.rs`, `replay.rs` | Validate and replay the complete authoritative EVA/attachment payload; exclude all presentation state. |

## 3. Shared port math and residual poses

For carrier orientation `R_c`, port-local-to-carrier rotation `p`, and shared angular velocity `omega`, compute in f64:

```text
r_port = R_c * offset
x_port = x_carrier + r_port
v_port = v_carrier + omega × r_port
W      = R_c * p
axis   = W * +Z
```

`port_state` and attachment projection must use this same attitude lookup and `omega × r`; the station must not use separate demo port math. `DockPort.angular_velocity` may remain only as a deprecated serde-compatible legacy field, but it must not be an authoritative second spin source. Migrate any old non-zero values deliberately, with old non-rotating snapshots retaining their identity/zero-attitude behaviour.

At capture, using the suit body centre (`point_offset = ZERO`) and docking-interface orientation `A`:

```text
rho = x_suit - x_port
q   = W⁻¹ * rho       // Attachment.port_local_offset
Q   = W⁻¹ * A         // Attachment.port_local_frame
```

The gates bound `|q|` and its lateral component. Store the complete `Q`, including roll/yaw, rather than only an alignment axis. If look and interface differ by a fixed adapter `F`, define `L = A * F`, use that same relation to construct `A` for the gate, and persist the adapter with the suit/boarding metadata so `L' = A' * F` on projection. Never infer `A` or `L` from a render transform.

While pinned, projection is the sole carried-pose writer:

```text
r_total = R_c * (offset + p * q)
x_suit' = x_carrier + r_total
v_suit' = v_carrier + omega × r_total
A'      = W * Q
```

Thus a non-identity carrier, port, and interface all compose in the correct order. At the capture carrier state, projection reproduces the captured position and interface orientation up to f64 round-off. If the speed gate allowed nonzero relative velocity, the next projection may make the bounded velocity constraint correction; that correction is separate from position continuity and must not be mistaken for a teleport.

## 4. Capture and dwell

1. Drive capture from the suit solver's fixed micro-step loop, with each micro-step at most `1/60 s` and only the final step shortened. Pass the actual micro-step `dt` to the shared `evaluate_capture`; never use render-frame time or a macro-step that can skip the capture volume.
2. Construct `ApproachState { body: suit_id, frame: A, point_offset: ZERO }` and supply the suit body-centre velocity. The interface `+Z` points along the port outward axis. A face-in EVA look adapter explicitly converts look to this convention; do not weaken the shared same-direction alignment gate to accept antiparallel axes.
3. Evaluate distance, lateral, relative-speed, and alignment gates in the existing order. For fixed-step continuity, use a non-accumulating gate probe at the start of an interval and one accumulating `evaluate_capture(..., actual_dt)` at its end. A failure at either probe resets the candidate and suppresses that interval's accumulation; never accumulate the same `dt` twice.
4. Keep independent dwell records in `AttachmentState::dwell`, keyed by `(suit, carrier, port)`, in a deterministic `BTreeMap`. Pending evaluation creates no attachment. Any failed gate resets only that key. Iterate candidates in key order and make the first accepted attachment for a suit deterministic; later candidates for that already-attached suit cannot overwrite it.
5. Pause (`dt = 0`) consumes no dwell. Warp executes the same fixed simulation/micro-step sequence, so dwell and resources advance with simulated time rather than rendered frames.
6. On acceptance, compute `q` and `Q` from the current, unmodified suit and port state; insert the `Attachment`; remove that candidate's dwell record; and clear the derived acceleration/free-set cache. Do not assign suit position or velocity, move it to the port origin, zero relative velocity, or refill life support. The next attachment projection performs the carried constraint update.

Once pinned, exclude the suit from free-flight micro-steps, thrust, walking, tether solving, gravity accumulation, and contacts. Project attachments in ascending child `BodyId` order after carrier integration and after TOI interpolation. Keep the tether stored but dormant. The carrier absorbs the suit's small momentum under the existing test-particle approximation. Pinned life support advances exactly once per fixed simulation step with idle consumption; free-flight micro-stepping is not run.

## 5. Undock, service, cleanup, and persistence

- **Undock:** compute the current pinned carrier point and its velocity from the shared attitude. Keep the current pinned position, remove the attachment and dwell record, clear the free-set cache, and restore free suit integration. Use a small outward world-space port-normal separation delta (at most about `1 m/s`). Zero separation gives exactly the pinned point velocity; separation changes only velocity by that delta. Re-evaluate tether and surface/support constraints afterward without another position snap.
- **Service:** capture alone never refills. An explicit request is active only while pinned at a compatible ship/station airlock. Apply configured oxygen, energy, and jet-Δv rates net of idle consumption, clamp to capacity, and never write suit pose or velocity. Store service intent/active state for deterministic replay.
- **Exit and transfer:** ship exit is a spawn with carrier point velocity plus separation, not a capture and with no dwell. A ship-to-station transfer is `pinned(ship) -> free EVA -> pinned(station)`; never swap attachments or teleport directly.
- **Removal/merge:** release a pinned suit in place with zero separation when its carrier disappears, then prune ports, attachments, dwell, tethers, contacts, attitudes, suit/life-support entries, and any references to removed IDs deterministically. Never leave a dangling attachment or dwell record.
- **Snapshots:** persist port definitions, residuals `q`/`Q`, attachment identity/time, dwell records, suit/tether/attitude state, life support, and service state with `#[serde(default)]` compatibility. Take snapshots only at fixed-step boundaries. On load, reconstruct pinned state from carrier plus residual and restore dwell/service without replaying capture. Do not serialise active-frame poses, camera transforms, or f32 local coordinates.
- **Serde prerequisite:** current `AttachmentState` uses tuple-keyed `BTreeMap`s, which the existing JSON snapshot tests identify as a gap. Use deterministic sorted-sequence/custom key encoding for ports and dwell records (while retaining ordered maps internally), and test non-empty attachments through the real JSON round trip. Extend snapshot/replay finite-value validation to the new suit and service fields and preserve pre-EVA snapshot loading.

## 6. Implementation sequence

1. **Foundation:** add agent/suit state and fixed micro-stepping, shared attitude access, and deterministic snapshot encoding; prove existing ship trajectories remain unchanged.
2. **Shared attachment migration:** make port state/projection/undock/read cleanup attitude-aware and remove dependence on port-owned spin. Run existing docking tests plus new rotating-carrier cases.
3. **Boarding adapter:** add the EVA profile and look adapter, then invoke shared capture from the suit micro-step loop. Implement residual orientation and pinned/free branching without demo-side pose writes.
4. **Transitions and resources:** add undock separation, service, exit spawning, and complete remove/merge pruning.
5. **Integration:** wire demo content and presentation-only frame conversion; verify ship/station capture, service, undock, free-EVA transfer, spinning stations, frame rebasing, and save/reload continuity.

## 7. Required tests

### Headless `stellar-physics`

Place the main integration coverage in `crates/stellar-physics/tests/boarding.rs` (with smaller unit tests beside the relevant modules):

| Test | Required assertions |
|---|---|
| `boarding_capture_no_teleport` | For both ship and station carriers: acceptance requires dwell and preserves position/velocity exactly; stores bounded `q` and full `Q`; projection reproduces the captured pose within f64 round-off. Test the bounded velocity constraint correction separately from position continuity. |
| `boarding_capture_gate_matrix_and_dwell` | Distance, lateral, speed, and alignment boundaries accept/reject correctly; every failure resets dwell; candidates are independent; pause and render-frame count consume no dwell; warp uses fixed simulated time. |
| `boarding_pinning_shared_attitude` | Moving and spinning ship/station carriers carry the fixed residual for 10k steps without drift, carrier back-reaction, or pinned contact events; port and suit velocities include `omega × r`. |
| `boarding_undock_no_snap` | Zero separation preserves position and exact pinned velocity; outward separation adds only its delta; free integration, tether, and support resume without another position correction. |
| `boarding_residual_orientation` | Nonidentity carrier, port, interface, and look frames reconstruct the captured orientation without roll/yaw snap, including the fixed look adapter. |
| `airlock_service_restores_resources` | Capture alone does not refill; explicit service restores to capacity without pose/velocity writes; pinned idle consumption occurs once per fixed step. |
| `ship_exit_inherits_velocity` | Exit is a spawn with documented carrier-point velocity inheritance and no capture/dwell. |
| `station_anchor_uses_shared_spin` | Station capture/release uses shared attitude and spin, not demo-only port math. |
| `airlock_clearance_and_contact` | Valid capture and undock poses remain outside the carrier collider, with no tunnelling or initial overlap. |
| `save_with_suit_tether_life_support_roundtrip` | Mid-dwell, pinned, mid-service, and just-undocked snapshots replay 100 macro steps bitwise; pre-EVA snapshots still load. Include non-empty port/dwell JSON state. |
| `frame_switch_does_not_change_suit_result` | Arbitrary active-frame changes leave capture, residual, pinning, undock, and resource trajectories bitwise unchanged. |
| `remove_prunes_eva_state` | Carrier removal/merge cleans suit, tether, contact, attitude, attachment, dwell, and life-support state deterministically and releases the suit safely. |

### Engine and demo/integration

- Extend engine snapshot/replay tests for non-empty attachment/dwell state and complete EVA payload validation.
- Add headless `MinimalPlugins` frame-switch coverage proving render rebasing cannot alter physics.
- Exercise ship exit, capture and service on both ship and station airlocks, undock, ship-to-station transfer through free EVA, spinning-station behaviour, frame rebasing, and save/reload continuity in the demo scenario.

## 8. Acceptance boundary

Do not change generic ship-docking defaults, the macro Yoshida integrator, or `StepConfig`. Do not add interior traversal, hatch collision, direct carrier-to-carrier transfers, or render-state authority. Boarding is complete only when the shared physics attachment path passes the continuity, dwell, residual, spinning-carrier, cleanup, and deterministic snapshot tests above.
