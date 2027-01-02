# Network and simulation metrics

- **Status:** Research specification; no implementation is implied by this document.
- **Purpose:** define observable bandwidth, snapshot cadence, skew/desync, and
  tick/latency measurements for the server-authoritative network design.
- **Current code seam:** `stellar-net` has protocol codecs, quantization,
  interpolation helpers, and a perfect in-memory `LoopbackTransport`; real QUIC /
  WebTransport endpoints and a networked client are not present. `stellar-server`
  is a transport-free `Server::tick` skeleton. The demo already has frame/physics
  `PerfStats`, a `--bench` harness, and `update_hud` in
  `crates/stellar-demo/src/main.rs`.

## 0. Measurement contract

Let `h` be the fixed substep duration in seconds, `S` the negotiated snapshot
stride in server steps, `server_step` the authoritative step counter, and
`render_step` the client's fractional presentation step. `server_step` is the
canonical simulation clock. Wall-clock time is used only for diagnostics and
rates; it never chooses `dt`, changes replay, or becomes a network timestamp.

Measurements are scoped to a connection and a connection epoch. A reconnect starts
a new epoch; a session aggregate may retain earlier epochs. `_total` fields are
monotonic `u64` counters (saturating on overflow), while HUD/log rates are deltas
over a stated wall-clock window. Missing transport information is `n/a`, not zero.

Use two windows:

- HUD: a rolling **1 s** window for rates and current lag.
- Logs/CSV/bench: a **10 s** window, with bounded raw latency samples (at most
  1200) and nearest-rank p50/p95/max. The existing benchmark's 2 s warm-up and
  10 s measured phases remain the outer benchmark protocol.

Percentiles are computed from raw samples, not from averaged per-frame values.
Zero-length windows and unavailable samples produce `n/a`; they must not produce
NaN, infinity, or a fabricated successful measurement.

## 1. Bandwidth

### 1.1 Count two different byte boundaries

| Counter family | Meaning |
| --- | --- |
| `net_{tx,rx}_app_bytes_total` | Bytes passed to the transport after Stellar encoding, including Stellar stream framing and datagram tag/version, but excluding QUIC, UDP, IP, and link overhead. |
| `net_{tx,rx}_wire_bytes_total` | Bytes reported by the transport at the QUIC/UDP/IP wire boundary. Optional: if the transport cannot report them, emit `n/a`; never label application bytes as wire bytes. |

Also keep per-class counters so a snapshot regression is not hidden by control
traffic: `input`, `snapshot_delta`, `snapshot_keyframe`, `control_event`, and
`other`. Track TX and RX independently, per connection and per session. Track
`net_{tx,rx}_datagrams_total`, `net_{tx,rx}_oversize_total`, and the maximum and
p95 encoded datagram size. Oversize datagrams are dropped/counted, never
fragmented.

For bytes `B0` at `t0` and `B1` at `t1`, with `t1 > t0`:

```text
kbps = 8 * (B1 - B0) / (1000 * (t1 - t0))       // decimal kbit/s
snapshot_kbps = same formula using snapshot_delta + snapshot_keyframe bytes
```

Report application and, when available, wire rates separately. The research
budget of **<64 kbit/s for snapshot traffic at 10 Hz** is a design target from
`net-quantization.md`, not a measured guarantee of the current skeleton. Include
input/control traffic in the total connection rate even when the snapshot
subtotal meets that target. QUIC/UDP/IP overhead must be measured by a transport
that exposes it or estimated and explicitly labelled as an estimate.

## 2. Snapshot rate, gaps, and loss

Keep these events distinct:

| Event/counter | Meaning |
| --- | --- |
| `snapshot_sent_total` | Snapshots emitted by the server, including keyframes; record delta and keyframe classes separately. |
| `snapshot_received_total` | Datagrams/keyframes received and decoded, before interpolation ordering checks. |
| `snapshot_applied_total` | Unique snapshots accepted by the client interpolation buffer. |
| `snapshot_dropped_total` | Received snapshots rejected as duplicate, stale, out-of-order, invalid, or baseline-mismatched. |
| `snapshot_gap_events_total`, `snapshot_max_gap_steps` | Observed gaps between accepted `server_step` values; gaps can be loss, multi-rate updates, warp dropping, or a resync. |

For a wall-clock window:

```text
snapshot_sent_hz     = delta(snapshot_sent_total) / elapsed_s
snapshot_received_hz = delta(snapshot_received_total) / elapsed_s
snapshot_applied_hz  = delta(snapshot_applied_total) / elapsed_s
server_steps_per_s   = delta(server_step) / elapsed_s
```

Also report simulation-time cadence, which is meaningful across warp:

```text
snapshot_nominal_sim_hz = 1 / (S * h)                 // requires S, h > 0
snapshot_actual_sim_hz  = emitted_snapshots / (delta(server_step) * h)
                          // n/a when the denominator is zero; use one snapshot class
snapshot_gap_sim_ms     = (accepted_step_b - accepted_step_a) * h * 1000
```

The nominal rate is not a substitute for the measured wall rate. Pause holds
`server_step`; warp changes steps per wall second, not the meaning of `server_step`.

For loss, require an explicit per-connection snapshot sequence number or a
well-defined emission schedule. Then:

```text
snapshot_loss_pct = 100 * missing_sequence_events / expected_sequence_events
```

Duplicates and reordered arrivals are not losses and must not be counted as such.
The current `SnapshotDelta.base_step` / `InputFrame.last_applied_step` fields can
report `snapshot_base_mismatch_total` and maximum ack gap, but a step gap alone is
not proof of packet loss. Until an explicit sequence/schedule exists, report loss
as `n/a` rather than `100 * (1 - applied / sent)`.

## 3. Desync and recovery counters

“Desync” has two disjoint meanings. Client/server skew is expected because the
client renders quantized snapshots and does not run authoritative physics. Server
state-hash/replay mismatch is a same-binary, same-target determinism diagnostic;
it is not a cross-machine lockstep protocol.

| Counter | Definition |
| --- | --- |
| `client_snapshot_duplicate_total` | A snapshot whose `server_step` was already applied. |
| `client_snapshot_stale_total` | An older snapshot arriving after a newer one. |
| `client_snapshot_out_of_order_total` | A snapshot rejected for ordering other than the duplicate case above. |
| `client_snapshot_invalid_total` | A non-finite or otherwise invalid snapshot. |
| `client_snapshot_base_mismatch_total` | A delta whose `base_step` does not match the client's last applied baseline. |
| `client_clock_slew_total`, `client_clock_snap_total` | Interpolation clock corrections; ordinary slew remains within the existing ±5% limit. |
| `client_resync_request_total`, `client_resync_completed_total` | Reliable resync requests and successful full-f64 transfers; requests are rate-limited per severe-lag episode. |
| `client_resync_stale_total`, `client_resync_failed_total` | Stale transfers and validation/decode failures. |
| `server_input_duplicate_total`, `server_input_stale_total` | Duplicate/older `InputFrame.seq` values rejected by the high-water mark. |
| `server_input_rejected_total` | Malformed, unowned, non-finite, out-of-range, or otherwise invalid input. |
| `server_input_unapplied` | Per connection, latest received input sequence minus the latest integrated `applied_seq`, saturating at zero; `n/a` before input exists. |
| `server_state_hash_mismatch_total`, `server_replay_mismatch_total` | Server replay/checkpoint diagnostics only. Increment once per detected mismatch, not once per compared field. |
| `sim_non_finite_total` | Non-finite authoritative state rejected before hashing or stepping. |

For the existing interpolation model, report:

```text
client_lag_steps  = newest_applied_server_step - render_step
client_lag_sim_ms = client_lag_steps * h * 1000
render_delay_sim_ms = delay_steps * h * 1000
                      // delay_steps comes from the interpolation configuration;
                      // normally 1.5 * S before jitter is applied
```

Keep the signed lag for diagnostics and use its magnitude for thresholding. This
is **simulation-time skew**, not one-way network latency. A snapshot older than
the retained buffer, sustained lag beyond the existing three-interval/250 ms
threshold, or a failed resync is a recovery event. Do not compare client state
hashes to declare client/server desync: quantization and latency make that
comparison invalid.

## 4. Tick and latency metrics

| Metric | Boundary and unit |
| --- | --- |
| `server_tick_period_sim_ms` | `h * 1000`; the fixed simulation period, not measured wall time. |
| `server_steps_per_s` | Authoritative steps per wall second; report with warp and pause state. |
| `server_tick_exec_ms` | Wall duration around one complete server tick/physics step; report p50/p95/max per substep. |
| `server_tick_interval_ms` | Wall time between tick completions; useful for scheduler jitter and backlog, distinct from `h`. |
| `input_rx_to_apply_ms` | Server monotonic receive time of an `InputFrame` to the first server step that integrates it. `applied_seq` changes at that second boundary, not at datagram arrival. |
| `input_target_lag_steps` | Signed `target_step - server_step` when an input is received; advisory target error, not a latency measurement. |
| `input_to_applied_snapshot_ms` | Client send time to client receipt of a snapshot whose `applied_seq` covers that input. This includes network, server queueing, and snapshot cadence; it is an ack/snapshot latency, not a pure RTT. |
| `snapshot_arrival_to_apply_ms` | Client local monotonic receive time to acceptance into the interpolation buffer; excludes server and network time. |
| `rtt_ms` | Optional transport ping/pong or equivalent calibrated measurement. Never infer it from `applied_seq` alone. |
| `client_lag_sim_ms` | Canonical render skew from §3; report separately from wall latency. |

Instrument at observation boundaries outside the authoritative tick. In
particular, do not add wall-clock reads or metric decisions to `Server::tick`,
`PhysicsWorld::step`, or replay input application. Use an injected clock in
headless tests. At warp, report both step-based lag (using `h`) and wall-based
processing latency; never mix them into one number.

## 5. HUD, logs, and CSV

### 5.1 HUD

`update_hud` already owns the demo's text and can consume an optional metrics
resource without changing simulation state. A compact connected line could be:

```text
NET rx 48.0 kbps  tx 2.0 kbps | snap rx 9.8/s applied 9.7/s loss n/a
SIM tick 60.0/s exec 0.42 ms p95 0.51 | in->apply 18 ms p95 24 ms
SKEW 100 ms sim | dup 0 stale 1 invalid 0 | snap 0 resync req/done 0/0
```

Use `--`/`n/a` for offline or unavailable values. Show detailed per-class
bandwidth, p95/max latency, gap, and recovery counters in a debug overlay or log,
not in the ordinary gameplay HUD. The existing HUD toggle should hide the whole
metrics overlay; disabling metrics must leave the simulation byte-for-byte
unchanged.

### 5.2 Logs

Emit one structured record per connection per log window, not one record per
packet. Include session/connection/epoch IDs, transport, `server_step`, warp,
`h`, `S`, protocol version, window duration, byte counters/rates, snapshot rates,
loss or `n/a`, lag, latency percentiles, and all drop/recovery counters. Example
field set (the logger supplies the actual values):

```text
network_metrics session=... connection=... epoch=... transport=quic
  window_s=10.0 server_step=... warp=... h=... snapshot_stride=...
  rx_app_bytes=... tx_app_bytes=... rx_app_kbps=... tx_app_kbps=...
  rx_wire_kbps=n/a tx_wire_kbps=n/a snapshot_sent=... snapshot_applied=...
  snapshot_sent_hz=... snapshot_applied_hz=... snapshot_loss_pct=n/a
  client_lag_steps=... client_lag_sim_ms=...
  input_rx_apply_p50_ms=... input_rx_apply_p95_ms=... input_rx_apply_max_ms=...
  server_tick_exec_p95_ms=... rtt_ms=n/a
  duplicate=... stale=... out_of_order=... invalid=... base_mismatch=...
  clock_slew=... clock_snap=... resync_request=... resync_complete=...
  input_rejected=... state_hash_mismatch=... replay_mismatch=...
```

Event logs for snap, resync, hash mismatch, and non-finite state should be
rate-limited (at most once per second per connection for repeated skew; once per
severe-lag episode for resync requests). Include `server_step`, baseline/step
gap, and reason, but never log full world state or credentials.

### 5.3 CSV/bench

Extend the existing bench CSV with stable, unit-suffixed fields rather than
reusing ambiguous names. At minimum include:

```text
net_rx_app_kbps,net_tx_app_kbps,net_rx_wire_kbps,net_tx_wire_kbps,
snapshot_sent_hz,snapshot_received_hz,snapshot_applied_hz,snapshot_loss_pct,
client_lag_sim_ms,input_rx_apply_p50_ms,input_rx_apply_p95_ms,
input_to_applied_snapshot_p95_ms,server_tick_exec_p95_ms,
snapshot_duplicate_total,snapshot_stale_total,snapshot_out_of_order_total,
snapshot_invalid_total,snapshot_base_mismatch_total,clock_snap_total,
resync_request_total,resync_completed_total,server_input_rejected_total,
server_state_hash_mismatch_total
```

Keep existing frame/physics columns and document that `render_est` remains a
residual, not a GPU measurement. Record commit, target, profile, scene, warp,
transport, network conditions, and vsync state in the run header.

## 6. Required tests

| Test | Layer and assertion |
| --- | --- |
| `bandwidth_rates_use_wall_clock` | With an injected clock, known bytes over a known interval produce the exact kbps formula; zero elapsed time and missing wire counters yield `n/a`, never NaN. |
| `bandwidth_classes_partition_totals` | Per-class byte counters sum to the application total; TX/RX and datagram/reliable classes do not cross-contaminate. Oversize counts do not add sent bytes. |
| `snapshot_cadence_is_step_based` | Fixed `h` and `S` produce the expected nominal sim rate; warp changes measured steps/s without changing step-based interpolation; pause holds the clock. |
| `snapshot_counter_partition` | For received snapshots, accepted + duplicate + stale + out-of-order + invalid + baseline-mismatch equals the defined received total; counters saturate without wrapping. |
| `scripted_loss_reorder_duplicate` | A scripted transport (the current perfect loopback is insufficient) drops, duplicates, and reorders snapshots. Assert exact counters, baseline-mismatch handling, bounded interpolation, and no panic. |
| `loss_is_not_inferred_from_step_gaps` | A warp/multi-rate gap and a duplicate produce no fabricated loss percentage; explicit sequence loss is counted once. |
| `latency_fake_clock` | Known receive/apply/send/receipt timestamps produce exact input, snapshot, and ack latency samples and correct nearest-rank p95; no wall clock enters simulation. |
| `desync_recovery_is_rate_limited` | Sustained severe lag causes bounded slew then one snap/request per episode; stale/failed resyncs increment their counters and do not mix old and new snapshot buffers. |
| `server_hash_mismatch_is_diagnostic` | Identical fixed-input replay is bitwise equal; an injected authoritative mismatch increments once. Client quantized snapshots never participate in this hash. |
| `hud_offline_and_format` | Offline values are `n/a`, connected values have stable units, no NaN/Inf appears, and hiding the HUD hides the overlay. |
| `log_csv_schema_and_rate_limit` | Required fields and CSV column counts are stable, window deltas differ from cumulative totals, and repeated events obey the rate limit. |
| `metrics_do_not_change_simulation` | Run the same fixed input log with metrics disabled/enabled and assert bitwise-identical authoritative state and input log. |
| `transport_integration_soak` | When QUIC/WebTransport land, exercise loss, reordering, oversized datagrams, slow readers, reconnect, and full-f64 resync; verify non-blocking simulation and no fragmented datagrams. |

Run the owning suites locally:

```sh
cargo test -p stellar-net
cargo test -p stellar-server
cargo test -p stellar-engine
cargo test -p stellar-demo
cargo test --workspace
```

The current CI strategy does not run the `stellar-net` or `stellar-server` test
suites, so new tests in those crates must also be added to CI or run explicitly.
For performance/soak runs, follow `docs/benchmarking.md`: release build, graphical
session or Xvfb, 2 s warm-up, and 10 s measured phases at warp 1 and warp 10;
higher warps are informational and reported separately. Frame time is not a
substitute for network latency, and software-rendered CI is not a hardware GPU
budget result.

## 7. Sources

- `docs/benchmarking.md`
- `docs/adr/0009-networking.md` and `docs/adr/0016-net-protocol.md`
- `docs/research/networking.md`, `server-authority.md`,
  `client-interpolation.md`, `net-quantization.md`, and `determinism.md`
- `crates/stellar-net/src/{protocol,transport,interpolate}.rs`
- `crates/stellar-server/src/lib.rs`
- `crates/stellar-engine/src/perf.rs` and
  `crates/stellar-demo/src/{main,perf_harness}.rs`
- `docs/testing-strategy.md`
