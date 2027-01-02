# Client-side snapshot interpolation

- **Status:** Research / specification. No implementation.
- **Inputs read:** `docs/research/net-quantization.md`,
  `docs/adr/0016-net-protocol.md`, `docs/adr/0009-networking.md`, and
  `docs/adr/0002-units-and-frames.md`.
- **Scope:** server-authoritative, interpolation-only v0.3 clients. All
  interpolated and extrapolated values are presentation-only. They must never
  be written to `PhysicsWorld`, a save, or an authoritative prediction.

## 1. Timing model

`server_step` is the canonical clock. Wall-clock arrival time is used only to
measure local frame pacing and arrival jitter, never as a snapshot timestamp.
Let `h` be the fixed substep duration and `S = snapshot_stride` the negotiated
snapshot interval in substeps.

- Snapshot interval in simulation time: `T = S * h` seconds.
- Render clock position: a fractional **step** value `r`, not a wall-clock
  timestamp. Use an integer anchor plus an `f64` offset (or step deltas) so
  converting a large `u64` step to `f64` does not lose its fractional part.
- Nominal render delay: `D = 1.5 * S` steps. Thus the delay is 100 ms at the
  ADR-0016 default of 15 Hz and 150 ms at the quantization note's 10 Hz rate.
  Equivalently, it is one snapshot interval plus a 0.5-interval jitter margin.
- Adaptive delay is clamped to `[S, 3S]` steps. Arrival jitter may increase the
  margin within that clamp; it may not make the clock run ahead of the normal
  newest-snapshot boundary.
- The normal target is `r_target = newest_applied_step - D`. The newest applied
  snapshot, not the newest received datagram, is authoritative for this target.

The clock advances in server-step units using the observed server-step rate.
Between snapshots, local elapsed time may advance that rate estimate, but a
warp change must change the step rate, not the delay expressed in steps. If the
server is paused, `server_step` stops and the render clock holds; elapsed wall
time alone must not cause extrapolation or a resync.

## 2. Snapshot buffer and interpolation

Keep the last `K = 8` valid `StateFrame`s keyed by `server_step` (ADR-0016 D3).
On ingest:

1. Drop duplicates, stale frames, and out-of-order frames
   (`server_step <= newest_step`); never panic on malformed ordering.
2. Retain gaps: a missing snapshot is not replaced with a fabricated frame.
3. Use the actual `s1 - s0` step gap for interpolation, including gaps caused
   by loss, multi-rate updates, or warp-related snapshot dropping.

For a render step between two applied snapshots `(s0, p0)` and `(s1, p1)`:

```text
alpha = clamp((r - s0) / (s1 - s0), 0, 1)       // f64
p     = p0 + alpha * (p1 - p0)                  // f64, common frame
```

Interpolation is linear in position. Velocity is not used for ordinary
interpolation; attitude, if replicated, uses the separate slerp policy in
ADR-0016. A gap with two endpoints is interpolated across the whole gap, not
extrapolated.

### Focus-relative precision

All endpoint positions, focus anchors, velocities, and interpolation arithmetic
must be `f64`. Choose **one presentation origin `O` for both endpoints** and
convert both endpoints into that origin before lerping:

```text
p0_local = (focus_anchor_0 + relative_position_0) - O
p1_local = (focus_anchor_1 + relative_position_1) - O
p_local  = p0_local + alpha * (p1_local - p0_local)
```

Only the final small, origin-relative vector is cast to the renderer's `f32`
representation (ADR-0002). Never lerp `Transform`s that were computed against
different origins, and never subtract system-scale `f32` positions.

If both snapshots have the same focus and the renderer uses that focus as its
origin, their relative vectors may be interpolated directly. A focus change
requires the common-anchor conversion above (or a deliberate presentation
snap); it must not be treated as two unrelated relative-coordinate lerps.
The implementation must therefore have an f64 focus-anchor source from the
exact join/save state or an explicitly replicated anchor. If that anchor is
unavailable, hold or snap rather than interpolate across incompatible frames.

## 3. Loss and bounded extrapolation

Extrapolation is a narrow recovery mechanism for a missing right bracket, not a
replacement for interpolation:

- If `r` lies between the two newest applied snapshots, interpolate normally.
- If `r` is beyond the newest applied snapshot because a snapshot was lost, use
  the newest available position `p1` and its dequantized velocity `v1` in the
  same f64 frame:

  ```text
  dt_steps = r - s1
  dt_s     = dt_steps * h
  p_extra  = p1 + v1 * dt_s
  ```

- Permit at most **two snapshot intervals** of extrapolation
  (`dt_steps <= 2 * S`). Beyond that, hold the position at the extrapolation
  cap; do not integrate indefinitely. With fewer than two usable samples, an
  invalid/non-finite sample, a focus change, or a body removal, hold or snap
  instead of extrapolating.
- On the next valid snapshot, return to bracketing interpolation. If the new
  snapshot is too far from the held presentation, use the clock snap policy.
- This is the sole exception to ADR-0016 D3's general “never advance beyond
  the newest snapshot” rule. Outside loss recovery, clamp the render clock to
  the newest applied step; never run freely ahead.

For focus-relative velocities, use velocity in the same relative frame as the
position, including the focus velocity when converting to a barycentric/common
frame. Do not mix a barycentric velocity with a focus-relative position.
Extrapolation is visual prediction only: no gravity, contacts, attachments,
docking, or attitude evolution is integrated.

## 4. Warp handling

Warp changes how many server substeps elapse per wall-clock frame; it does not
change the meaning of `server_step` or the render delay in steps. Consequently:

- Compute `alpha` and extrapolation `dt` from actual step deltas, not nominal
  wall-clock snapshot timestamps.
- Let the observed server-step rate drive local render-clock advancement. At
  warp ×100, the same sequence of server steps produces the same rendered
  positions and alphas in simulation-time coordinates; only its wall-clock
  duration changes.
- If the server drops intermediate snapshots under load, use the larger actual
  bracket gap. Bounded loss extrapolation and slew/snap handle the resulting
  lag. High-warp interpolation error must be measured in a soak test; it is not
  a reason to reintroduce a wall-clock render clock.
- Pause and warp transitions must not manufacture a large step delta or trigger
  a resync solely because wall time passed.

## 5. Skew, snap, and resync

Define lag in snapshot intervals as `(newest_applied_step - r) / S`.

- **Normal:** lag is within `[1, 3]` intervals; advance normally.
- **Moderate skew:** outside that band, slew the render-clock rate by at most
  ±5% toward the target (faster when behind, slower when too close to newest).
- **Severe skew:** snap when lag exceeds three intervals sustained, or the
  equivalent of 250 ms of simulation time (`0.25 / h` steps). Snap to the
  newest renderable presentation point, clear bounded extrapolation, and
  re-establish the delay around the newest applied snapshot. A presentation
  discontinuity is preferable to indefinite slewing.
- **Sustained severe lag after snap:** send one rate-limited
  `ResyncRequest { from_server_step }` on the reliable control stream. Do not
  send a request for every stale datagram or every render frame.

A resync uses the server's fresh `SaveTransfer` containing the complete,
unquantized f64 state at a substep boundary. Validate its version, content
digest, step, finiteness, and substep-boundary preconditions; ignore a transfer
older than the newest applied step. Clear the old interpolation ring and
extrapolation state, rebuild the presentation snapshot buffer from the exact
transfer, and reset the clock anchors before accepting new `StateFrame`s. Do
not mix old quantized frames with the new exact baseline.

This is client skew recovery, not a lockstep or divergence protocol. The client
does not upload a world or step authoritative physics; any authoritative world
swap remains server-owned. Server state hashes remain diagnostic/replay
facilities, not a client resync mechanism.

## 6. Pure-function contract

The following functions should be headless and side-effect-free; transport,
rendering, and physics adapters call them with explicit values:

```rust
// Conceptual Rust signatures; DVec3 is f64, not Bevy's f32 Transform.
fn delay_steps(snapshot_stride: u64, jitter_intervals: f64) -> f64;
fn ingest_snapshot(buffer: SnapshotBuffer, frame: StateFrame)
    -> (SnapshotBuffer, IngestResult);
fn bracket(buffer: &SnapshotBuffer, render_step: RenderStep)
    -> Option<(SnapshotRef, SnapshotRef)>;
fn lerp_f64(p0: DVec3, p1: DVec3, alpha: f64) -> DVec3;
fn rebase_f64(focus_anchor: DVec3, relative: DVec3, origin: DVec3) -> DVec3;
fn extrapolate_f64(
    p1: DVec3,
    v1: DVec3,
    dt_steps: f64,
    h: f64,
    snapshot_stride: u64,
) -> Extrapolation;
fn advance_clock(
    clock: RenderClock,
    newest_step: u64,
    elapsed_s: f64,
    observed_steps_per_s: f64,
    cfg: InterpolationConfig,
) -> ClockUpdate;
fn resync_action(lag_steps: f64, cfg: InterpolationConfig) -> ResyncAction;
```

`ingest_snapshot` returns an explicit drop/accept result. `bracket` uses actual
step gaps. `lerp_f64` clamps alpha to `[0, 1]`; `rebase_f64` performs only f64
subtraction/addition. `extrapolate_f64` returns the position plus a `held`
flag when its two-interval cap is reached. `advance_clock` returns whether to
slew, snap, hold, or use the bounded loss exception. `resync_action` returns
`None`, `Slew`, `Snap`, or `RequestResync`; it performs no I/O.

## 7. Required tests

| Area | Test and assertion |
|---|---|
| Interpolation | Endpoints and midpoint are exact; alpha clamps; irregular step gaps use the actual denominator. |
| Precision | At barycentric coordinates around `1e9` and `5e9` m, rebase both endpoints to one f64 origin before lerp; final local error meets the ADR-0002 threshold. |
| Focus changes | Same-focus relative lerp and cross-focus common-anchor conversion agree; missing anchors hold/snap rather than produce NaNs or a false lerp. |
| Ordering | Duplicate, stale, and out-of-order frames are dropped without panic; the ring retains at most eight frames. |
| Loss | A missing middle frame interpolates across the full gap; a missing right bracket extrapolates for at most two intervals and then holds. |
| Recovery | A new valid snapshot resumes interpolation; insufficient, non-finite, removed, or focus-changing samples never extrapolate. |
| Clock | Nominal delay is 1.5 intervals at both 10 Hz and 15 Hz; adaptive delay stays within `[1, 3]` intervals; normal clock never runs ahead. |
| Slew/snap | Moderate skew changes rate by no more than 5%; severe sustained lag snaps and requests resync once, with rate limiting. |
| Warp | Warp 1 and warp 100 produce identical render positions/alphas for the same server-step trajectory; pause holds the clock. |
| Resync | Exact f64 `SaveTransfer` clears old ring/extrapolation state and establishes new anchors; stale transfers are ignored. |
| Authority trap | No interpolation, extrapolation, decode, or resync-buffer path writes quantized state into `PhysicsWorld` or a save. |

## 8. Reconciliation notes

ADR-0016 proposes 15 Hz snapshots while `net-quantization.md` uses 10 Hz for
its budget example. The step-based delay formula supports both without freezing
an unnegotiated rate. ADR-0016's no-past-newest statement is retained for normal
operation; the two-interval loss exception above is the explicit reconciliation
needed by `net-quantization.md` §4 and must be reflected in the ADR before
implementation if that wording is treated as binding.
