# Loss recovery for reliable streams and datagrams

Status: research specification; no implementation. This note specifies recovery
for the current Stellar wire protocol, with the full-state resync protocol gap
called out explicitly. It complements `flow-control.md`, `quic-transport.md`,
`net-quantization.md`, `client-interpolation.md`, and `server-saves.md`.

## 1. Recovery boundaries

| Channel | Transport recovery | Stellar recovery |
|---|---|---|
| Reliable stream: `Hello`, `Welcome`, `SnapshotKeyframe`, `Event` | QUIC/WebTransport stream retransmission, ordering, and flow control | Write complete frames sequentially; never add an application retry/ACK layer. A connection loss requires a new connection and state recovery. |
| Datagrams: `SnapshotDelta`, `InputFrame` | Best-effort, unordered, message-boundary-preserving delivery; no retransmission | Discard stale/duplicate data, reconcile by step and baseline, and recover a broken snapshot chain with a fresh reliable keyframe. |

There is no ordering guarantee between the reliable stream and datagrams. Use
`server_step`, `base_step`, `focus_id`, and input `seq`; never infer ordering from
arrival across channels. QUIC retransmission is internal to the transport and is
not a Stellar duplicate-delivery guarantee.

## 2. Reliable-stream retransmission

1. The transport retransmits lost stream bytes. Stellar must not time out and
   enqueue the same keyframe, event, or control frame again.
2. The single reliable writer sends each complete encoded frame with
   `write_all` (or the equivalent ordered WebTransport write), preserving frame
   order and applying backpressure without blocking the simulation/Bevy thread.
3. The receiver incrementally decodes partial and coalesced frames with bounded
   buffering. Malformed, oversized, or wrong-version stream data is fatal to the
   control session as specified by `quic-transport.md`.
4. The reliable application queue remains bounded by the flow-control high-water
   mark. Never silently drop a keyframe, event, or control message to make room:
   stop enqueueing and close after the bounded graceful wait. Reconnect and
   resynchronize rather than resuming an old stream.
5. A lost reliable frame does not imply a lost Stellar message after a new
   connection; the new session must establish its own handshake and baseline.

## 3. Datagram loss and retransmission

### Snapshot deltas

- Never retransmit an old `SnapshotDelta` verbatim. Generate a fresh delta only
  against the client's acknowledged baseline, or send a reliable keyframe when
  that baseline can no longer be maintained.
- A receiver drops duplicates and stale/out-of-order snapshots
  (`server_step <= newest_applied_step`). For a delta, require
  `base_step == last_applied_step`, a compatible focus/session, and a successful
  decode against the retained baseline. Apply atomically and update
  `last_applied_step` only after successful application, not on receipt.
- A baseline mismatch is a delta-chain break: drop and count the delta, do not
  decode it against another baseline, and mark the chain for keyframe recovery.
  Ordinary reordering alone must not cause a request on every packet.
- Use actual step gaps for interpolation. Bounded visual extrapolation is allowed
  for at most two snapshot intervals and then holds; it never integrates physics
  or supplies a permanent snapshot baseline.
- On pending-queue overflow, discard the oldest pending deltas, mark the chain
  for resynchronization, and request a keyframe. Do not build an unbounded stale
  backlog or block the simulation path.

### Input frames

- Do not retransmit a lost `InputFrame` verbatim or move it to the reliable
  stream. The next fresh input may use a newer `seq`; latest-wins replacement
  retains only the newest pending input.
- Monotonic edge counters preserve discrete commands across loss, while duplicate
  or reordered inputs cannot fire an edge twice or roll back input state.
  `applied_seq` changes only when a server step actually integrates an input.
- Oversized input is dropped and counted. It is not silently converted to a
  reliable message. An oversized delta likewise is never fragmented; use
  session-level encoding/interest reduction or an explicit reliable keyframe.

## 4. Keyframe recovery and requests

A keyframe restores the **quantized replication baseline**; it is not a full
authoritative-state resync. Send `SnapshotKeyframe` on the reliable stream on
join, every 50 snapshots (5 s at 10 Hz), on focus/interest changes, and when
recovery requires a new baseline.

For current protocol v1 there is no `KeyframeRequest` stream variant. The
client-to-server request/ack signal is the existing
`InputFrame.last_applied_step` piggyback:

- After Welcome, the server tracks the highest valid acknowledged snapshot step
  it emitted for that connection. Reject/count future or unknown steps; never
  use `applied_seq` as a snapshot ACK or trust a client claim to advance the
  authoritative simulation.
- If the acknowledged baseline is more than 10 snapshot intervals old, or the
  server's pending-delta queue has broken the chain, enqueue one current
  keyframe. Coalesce duplicate requests while a keyframe is pending; do not send
  one per stale datagram or input frame. If no input/ack arrives, the periodic
  keyframe remains the v1 recovery bound.
- If an explicit client-initiated keyframe request is required, add a versioned
  reliable control message and bump `PROTOCOL_VERSION` and the ALPN together.
  Do not overload `applied_seq`, `last_applied_step`, or `ReliableEvent` as a
  hidden request encoding.

On receipt, validate the keyframe's session, focus, and step. A newer keyframe
atomically replaces the presentation baseline and invalidates incompatible
buffered deltas/extrapolation. Ignore duplicate or older keyframes. Drop later
arriving datagrams at or before the keyframe step, and deltas whose baseline or
focus no longer matches. Wire snapshots remain render-only: never write them
into `PhysicsWorld` or a save.

## 5. Full-state resync

Full resync is a separate, stricter recovery path for reconnects and sustained
severe presentation lag. The current `protocol.rs` v1 API contains neither
`ResyncRequest` nor `SaveTransfer`; those names in ADR-0016 are a proposed
protocol follow-up, not messages that the v1 adapter may silently use.

The target resync contract is:

1. After reconnect, or after the interpolation snap and sustained severe lag
   (initially three snapshot intervals or 250 ms of simulation time), send one
   rate-limited `ResyncRequest { from_server_step }` on the reliable stream per
   recovery episode. Never request on every stale datagram or render frame.
2. The server captures fresh authoritative state at the next completed substep
   boundary and sends a complete ADR-0007 full-f64 `SaveTransfer` on the reliable
   stream. The transfer step must match the captured world step; payload length,
   version, content identity, finiteness, and boundary preconditions are
   validated before acceptance.
3. While a transfer is incomplete, buffer within a bound or drop datagrams. On
   validated receipt, install the complete payload as one presentation reset,
   clear the old snapshot/interpolation/extrapolation state, and resume from the
   transferred step. Ignore stale or duplicate transfers; drop snapshots at or
   before the transferred step and apply later reliable events in order.
4. If the complete payload exceeds `MAX_FRAME_LEN`, use an explicitly versioned
   chunking rule with total-length and per-chunk limits, or fail cleanly. Never
   truncate a transfer, partially install it, or fragment it into datagrams.

Until that protocol extension exists, v1 can perform keyframe-based render
recovery but cannot claim full-state resync. Reconnect still requires a fresh
handshake and fresh state through the negotiated protocol. State hashes remain
diagnostics/replay tools, not a resync payload or a lockstep mechanism.

## 6. Required tests

### Pure/session unit tests

1. **Reliable ordering:** with transport fault injection, a near-maximum
   keyframe and subsequent events arrive exactly once and in order; partial and
   coalesced reads decode correctly, and no application-level retry is emitted.
2. **Delta loss matrix:** drop, duplicate, reorder, and make stale each delta.
   A matching baseline applies once; mismatches are dropped/counted; an old
   delta is never retransmitted; extrapolation stops after two intervals.
3. **Input recovery:** loss, duplication, and reordering preserve latest-wins
   levels, fire each monotonic edge once, and stamp `applied_seq` only on
   integration. `last_applied_step` advances only after successful snapshot
   application.
4. **Keyframe triggers:** verify join, 50-snapshot periodic emission, focus
   changes, the exact `>10`-snapshot ack-gap boundary, and queue overflow.
   Duplicate requests coalesce; stale keyframes cannot roll back newer state.
5. **Resync state machine:** verify rate limiting, fresh capture at a completed
   step boundary, atomic buffer reset, stale/duplicate transfer rejection, and
   datagram handling during transfer. Test malformed, oversized, and truncated
   payloads without partial installation.
6. **Protocol boundary:** assert current v1 has no explicit keyframe/resync
   request variant; any follow-up message round-trip must include the required
   protocol-version/ALPN change and no hidden fallback encoding.

### Loopback and fault-injection integration tests

1. Force QUIC stream loss and reordering while sending ordinary and
   near-maximum keyframes; verify reliable delivery remains ordered and intact.
2. Inject datagram loss/reordering/stale baselines and exceed the eight-snapshot
   pending queue and Quinn buffers; verify non-blocking operation, bounded memory,
   and keyframe recovery when the chain breaks.
3. Force datagram `None`, `TooLarge`, unsupported/disabled, and connection-loss
   cases; verify drop/count/close behavior, no fragmentation, and no automatic
   reliable fallback for deltas or inputs.
4. Fill the reliable queue beyond its high-water mark; verify bounded memory, no
   silent reliable-message loss, bounded graceful close, and reconnect recovery.
5. Run native QUIC and WebTransport WAN soaks at 10 Hz with 5 s keyframes,
   induced loss/reordering, and slow readers. Record bandwidth (below 64 kbps in
   steady state), snapshot age, drop counts, keyframe/resync request counts, and
   memory high-water marks.

## Sources

- `docs/research/flow-control.md` (queue and transport limits).
- `docs/research/quic-transport.md` §§5–8 (current mapping and tests).
- `docs/research/net-quantization.md` §§3–4 (ack baseline and keyframe cadence).
- `docs/research/client-interpolation.md` §§3–7 (loss and resync triggers).
- `docs/research/server-saves.md` §4 (full-state transfer ordering).
- `crates/stellar-net/src/protocol.rs` (current v1 wire API).
