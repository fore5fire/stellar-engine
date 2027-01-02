# Client-side prediction and reconciliation scope

- **Status:** Research / specification. No implementation.
- **Inputs read:** `docs/research/client-interpolation.md`,
  `docs/research/net-quantization.md`, `docs/research/replay-oracle.md`,
  `docs/adr/0009-networking.md`, `docs/adr/0016-net-protocol.md`, and
  `docs/adr/0002-units-and-frames.md`.
- **Scope:** server-authoritative networked v0.3 clients. This note defines
  prediction separately from the snapshot interpolation and skew recovery
  specified in `client-interpolation.md`.

## 1. Decision

**v0.3 is interpolation-only for replicated motion, including the local
ship.** There is no input-driven ship simulation, rollback, or prediction
reconciliation in v0.3. The client renders delayed, bracketed snapshots and
may use only the bounded, presentation-only loss extrapolation defined in
`client-interpolation.md`.

The alternatives are deliberately different:

| Option | v0.3 disposition | Reason |
|---|---|---|
| Snapshot interpolation plus bounded loss extrapolation | **Selected** | Keeps the server as the sole simulator and bounds visual error. |
| Limited local-ship visual prediction | **Deferred to phase 2** | May improve control feel, but needs a measured need and a safe baseline/reconciliation design. |
| Full N-body client prediction or authoritative replay | **Rejected** | Reintroduces client simulation, divergence, and save/authority violations. |

“Interpolation-only” does not prohibit immediate UI feedback, button-edge
echo, camera behavior, or thrust effects. It prohibits predicting the
local ship's replicated physics trajectory from unacknowledged input.

## 2. Authority and precision boundaries

The following remain invariants:

- The dedicated server alone integrates `PhysicsWorld`; a network client
  never advances it, writes a save from it, or uploads a client world.
- `StateFrame`/`QuantBody` data is render-only. It must not become
  `PhysicsWorld`, save, replay, or prediction initial conditions.
- Interpolation and bounded extrapolation are presentation values. They do
  not change `step_count`, `sim_time_s`, contacts, attachments, docking,
  attitudes, RNG, or gameplay events.
- All prediction arithmetic, if introduced later, must use f64 and an
  explicit common origin. An f32 render transform is never a physics input.
- Same-binary/same-target replay determinism is not a cross-machine
  client-agreement contract. Client/server differences are normally
  replication skew, not evidence that either side should simulate the other.

## 3. v0.3 behavior

1. Keep the snapshot ring and render clock described in
   `client-interpolation.md`; use actual server-step deltas at both 10 Hz
   and 15 Hz snapshot rates.
2. Interpolate between valid snapshots. For a missing right bracket, permit
   only the specified constant-velocity visual extrapolation for at most
   two snapshot intervals, then hold. This is loss recovery, not input
   prediction and not a license to integrate gravity or contacts.
3. Apply local input immediately only to non-authoritative feedback: UI,
   button edges, camera, and effects. The local ship's replicated position
   still follows the snapshot presentation path until a future phase-2
   decision.
4. Drop duplicate, stale, and out-of-order snapshots without panic. Handle
   slew/snap and rate-limited `ResyncRequest` exactly as the interpolation
   specification requires.
5. Do not create a predicted authoritative ship, a second simulation
   world, or a client-side save. Remote bodies never receive local
   prediction.

## 4. Reconciliation: what exists and what does not

v0.3 needs **snapshot/skew reconciliation**, not predicted-state
reconciliation:

- A valid newer snapshot updates the presentation buffer; stale and
  out-of-order snapshots are ignored.
- Moderate skew is corrected by the render-clock slew, and severe sustained
  skew by snap/resync. This is not divergence correction.
- A valid exact f64 `SaveTransfer` may rebuild the presentation buffer after
  validation. Stale transfers are ignored, and old quantized frames are not
  mixed with the new baseline.
- `applied_seq` records which input the server integrated. It is **not** an
  ACK of the complete client state and is not sufficient, by itself, to
  reconstruct or verify a predicted trajectory. An `applied_seq` regression
  or required missing input is a protocol error/diagnostic, never permission
  to invent input.

Consequently, v0.3 has no rollback/replay reconciler to test or maintain.
Adding one would be a phase-2 protocol and architecture change, not a small
client rendering tweak.

## 5. Future limited prediction contract

A future phase-2 predictor, if justified, is limited to the **owned local
ship's visual thrust phase**. It may use a bounded horizon with gravity
frozen or otherwise explicitly approximated; it may not integrate the full
254-body system, contacts, attachments, docking, removals, attitudes, or
gameplay RNG. Remote bodies remain interpolation-only.

Two kinds of future behavior must not be conflated:

- **Visual-only offset:** an eased presentation correction may be considered,
  but it is not authoritative reconciliation and must never write to physics
  or a save. It must not use quantized wire state as simulation initial
  conditions.
- **Replay-based reconciliation:** this requires an exact f64 server
  checkpoint at a substep boundary and the server-resolved input/acceleration
  for every subsequent step (or an equivalent reliable input log), plus the
  same binary/target/content semantics. `applied_seq` alone cannot recover
  inputs that were lost or superseded under latest-wins delivery. Until that
  information exists, the current wire format does not support claiming
  exact replay reconciliation.

On a future reconciliation mismatch, disable prediction or ease a bounded
visual correction; never snap the authoritative world to a client result.
Body removal/merge, docking events, focus changes, pause/warp transitions,
and resync must invalidate or reset predictor state. Missing required input,
a non-finite state, or an incompatible content digest fails closed to the
interpolation-only presentation path.

## 6. When prediction becomes necessary

Prediction is **not** made necessary merely by high warp, packet loss, a
large world, or a client/server state mismatch. First tune the permitted
interpolation delay, jitter adaptation, slew/snap, and two-interval loss
cap.

Consider limited local-ship prediction only when an interpolation-only
soak demonstrates a sustained user-visible control failure that those
mechanisms cannot fix: for example, excessive input-to-visible-motion
latency during held thrust, or repeated visible error at the extrapolation
cap that impairs control. A proposed planning gate is p95 local response
latency above 250 ms at warp 1, or repeated visible cap failures; these are
UX test thresholds to validate, not protocol constants.

If that gate is met, phase 2 may evaluate the limited contract above. Full
N-body prediction never becomes an acceptable shortcut under the current
authority model; requiring it would require a new authority/protocol design.

## 7. Required tests

### v0.3 scope tests

| Area | Test and assertion |
|---|---|
| Interpolation-only | With sustained local thrust, the local ship's render trajectory follows snapshot interpolation/bounded loss extrapolation, not an input-integrated trajectory. |
| Authority trap | Exercise decode, interpolation, extrapolation, input echo, and resync paths; assert no write/step of `PhysicsWorld`, no save mutation, and no client world upload. |
| Presentation echo | UI/button edges and thrust FX respond immediately, while the replicated ship transform remains on the snapshot presentation path. |
| Sequence handling | Duplicate/stale/out-of-order snapshots and `applied_seq` regressions are flagged/dropped without rollback or invented input. |
| Extrapolation bound | Loss recovery never exceeds two snapshot intervals; beyond the cap it holds and does not integrate gravity or contacts. |
| Warp/pause | The same server-step trajectory produces the same presentation positions/alphas at warp 1 and warp 100; pause holds without wall-clock prediction. |
| Resync | A validated exact `SaveTransfer` rebuilds presentation state and clears old buffer/extrapolation state; stale transfers and quantized state cannot repair physics. |
| Soak/gate measurement | At 10 Hz and 15 Hz, representative RTT/jitter/loss and warp 1/100, record local response latency, interpolation error, and extrapolation-cap hits; use the results to decide whether the phase-2 gate is met. |

### Phase-2 gated tests (not v0.3 acceptance requirements)

| Area | Test and assertion |
|---|---|
| Exact replay | From an exact f64 checkpoint and complete server-resolved inputs, same-environment replay matches the server bitwise; missing inputs fail closed. |
| Loss/reordering | Duplicate, reordered, lost, and superseded inputs never double-fire edges or fabricate a trajectory; prediction disables safely when required history is absent. |
| Reconciliation | Correction is bounded/eased and presentation-only; the server world and save remain unchanged, and quantized snapshots are never predictor initial conditions. |
| Invalidation | Removal/merge, docking, focus change, pause/warp, and resync reset or disable prediction without a persistent visual offset. |
| Scope | Remote bodies remain interpolation-only; a full-world client step is rejected by an architecture/type-level test. |
