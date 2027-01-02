# Backpressure for snapshot and input traffic

Status: research specification; no implementation. This note defines the
application-level queue and loss behavior for `SnapshotDelta`, `InputFrame`,
and their reliable `SnapshotKeyframe` fallback. It complements
`docs/research/flow-control.md` and `docs/research/quic-transport.md`; the QUIC
windows and congestion settings there remain binding. Native Quinn and
WebTransport use the same session-level semantics, although their socket APIs
differ.

## 1. Queue ownership and invariants

Each connection has independent queues in each direction. The simulation or
Bevy thread never awaits socket I/O or a full queue. A dedicated network task
owns Quinn/WebTransport I/O; producers use non-blocking enqueue/replace
operations and observe a full/closing result. Lossy traffic may be dropped or
coalesced only according to this note. Reliable traffic may not be silently
dropped to make room.

“Pending” means encoded and owned by the application queue, but not yet handed
to the transport. Bytes already owned by Quinn/WebTransport are accounted for
separately by its bounded buffers. Datagram byte counts include the Stellar
tag and two-byte version; reliable byte counts include the four-byte frame
length prefix.

| Traffic | Pending application limit per connection | Overflow behavior |
|---|---:|---|
| `SnapshotDelta`, server to client | At most **8 messages** and **9,200 encoded bytes** (8 × 1,150 B) | Evict oldest pending deltas until the new delta fits; count the drops and enter delta resynchronization |
| `SnapshotDelta`, client receive handoff | At most **8 messages** and **9,200 encoded bytes** | Drop stale/incompatible messages first; on queue overflow evict oldest and enter resynchronization |
| `InputFrame`, client to server | **One** pending frame, at most **1,150 encoded bytes** | A newer valid sequence replaces the pending frame when counter-safe; stale, duplicate, or invalid frames are dropped |
| `InputFrame`, server receive handoff | **One** pending frame per client | Keep only the newest valid sequence; older/duplicate frames cannot roll back state or repeat edges |
| Reliable keyframes, events, and control | **4,194,320 encoded bytes** in each direction | Stop enqueueing and begin a bounded graceful close; never silently drop a reliable message |

The eight-delta/9,200-byte limit is approximately 0.8 s of pending 10 Hz
snapshot traffic. It is a backlog bound, not a requirement to render or transmit
all eight messages. Quinn's 256 KiB datagram send and receive buffers are final
transport memory bounds, not substitutes for these application queues.

## 2. Snapshot traffic

### Server producer and client receiver

Before enqueueing a delta, encode it once and check its complete length against
`min(MAX_DATAGRAM_LEN, current_max_datagram_size())`. An oversized or
unsupported delta is dropped and counted. The session may reduce interest,
change tier/rate, or explicitly choose reliable keyframe recovery; it must not
fragment the datagram or silently move the delta to the reliable stream.

When the pending snapshot queue is full, the server evicts the **oldest**
pending deltas, possibly more than one when byte accounting requires it, until
the complete new delta fits. This is drop-oldest coalescing, not payload
merging. Every eviction increments the snapshot queue-drop counter and marks
that client's delta chain for resynchronization. The server then requests or
schedules a `SnapshotKeyframe` through the session recovery path. With the
current wire API there is no separate keyframe-request message; server-side
recovery therefore queues the keyframe on the reliable stream rather than
inventing a new wire message.

After a chain break, the server must not emit deltas against an unknown or
stale baseline. It resumes delta production from a keyframe baseline after the
client acknowledges that baseline through `InputFrame.last_applied_step`, or
through another explicitly specified session reset. Reliable keyframe ordering
does not imply ordering against datagrams; `server_step`, `base_step`, and the
acknowledged baseline remain authoritative for reconciliation.

The client network task continuously drains and decodes datagrams. It drops
and counts malformed, wrong-version, oversized, duplicate, and stale deltas.
A delta whose `base_step` does not match the client's applied baseline is not
queued for application: drop it, mark the chain broken, and enter keyframe
recovery. Compatible deltas enter the bounded receive handoff; if that handoff
overflows, evict the oldest pending delta and enter the same resync path.
Receivers apply only valid snapshots and discard stale/out-of-order state.

A valid `SnapshotKeyframe` resets the replication baseline. Pending deltas that
predate it or do not match its baseline must not overwrite it. Until a valid
keyframe arrives, the client retains its last valid render state and follows
the configured interpolation/lag policy; quantized wire state is never written
to authoritative physics or save state.

## 3. Input traffic

### Client producer

The client retains only the newest pending `InputFrame`. A valid frame with a
strictly greater `seq` replaces an older pending frame, and the replaced frame
is counted as coalesced rather than delivered. Equal or older sequences are
dropped as duplicates/stale. Every produced frame carries cumulative monotonic
`EdgeCounters`.

Replacement is counter-safe only when every counter in the new frame is at
least the corresponding counter in the replaced frame. Otherwise retain the
old pending frame and drop/count the new one; never discard an unrepresented
edge command. This preserves the property that a lost or coalesced input frame
does not swallow a press and a duplicate does not fire twice.

### Server consumer

The server validates ownership, sequence/step window, sizes, finite values,
and counter monotonicity before changing pending input state. It maintains a
high-water `last_seq` and one pending slot. Older or equal sequences are
duplicates/stale and are dropped. A newer valid sequence replaces an
unintegrated pending frame and is counted as superseded; the replaced frame is
never stamped as applied.

At a fixed-step boundary, the server applies the latest valid due input and
consumes each monotonic edge-counter advance exactly once. `applied_seq` changes
only when that input is actually integrated, not when a datagram arrives. A
lost input leaves the last valid thrust level in effect; it does not create a
reliable retransmission or an unbounded schedule of target steps. `target_step`
remains advisory, and inputs outside the permitted step window are rejected.

## 4. Reliable fallback and transport pressure

Keyframes and gameplay/control messages use the dedicated reliable outbound
queue and a single sequential writer. The queue limit is four maximum encoded
frames (4,194,320 B). If that high-water mark is exceeded, the peer is treated
as slow: stop enqueueing, report backpressure/closing, and close after a bounded
graceful wait. Do not silently discard a keyframe, event, or control message,
and do not move it to a datagram. Reliable inbound data is drained continuously
with a bounded partial-frame buffer; QUIC flow control may block the network
writer, but never the simulation or Bevy thread.

Before every datagram send, recheck the current dynamic transport limit. If it
is `None`, or Quinn/WebTransport reports `TooLarge`, `UnsupportedByPeer`, or
`Disabled`, drop and count the datagram. `ConnectionLost`/`NotConnected` closes
the transport and releases its queues. Never fragment a datagram. Quinn may
discard older datagrams when its 256 KiB buffers fill; snapshot gaps trigger
baseline/resync handling, while input remains latest-wins. An oversized
`InputFrame` is dropped and is never automatically moved to the reliable
stream. Any keyframe recovery is an explicit session decision.

Per connection and direction, record enqueue, send, queue-drop, coalescing,
stale/duplicate, malformed/oversize, unsupported, and resync/keyframe counts,
plus pending-message/byte high-water marks and oldest pending age. These are
diagnostics, not transport acknowledgements.

## 5. Required tests

### Queue and codec unit tests

1. **`snapshot_queue_bounds_and_eviction`**: fill the delta queue to eight
   messages and then to 9,200 bytes with encoded messages of varying sizes.
   Add another delta and assert the oldest entries are evicted, no queue exceeds
   either limit, the newest delta is retained, drop counters increase, and
   resync/keyframe recovery is requested. Verify no payload merging occurs.
2. **`input_queue_latest_wins_and_counter_safety`**: verify a newer sequence
   replaces a pending frame, older/equal sequences are dropped, and a frame
   with regressed counters cannot evict an unrepresented edge. Verify the one
   frame/1,150-byte bound and non-blocking full-queue behavior.
3. **`snapshot_receive_baseline`**: feed duplicate, reordered, stale, and
   wrong-`base_step` deltas; verify they are dropped/counted without closing
   the reliable stream. Deliver a keyframe and verify old pending deltas cannot
   overwrite its baseline and later deltas require a matching baseline.
4. **`reliable_queue_high_water`**: fill the reliable queue beyond
   4,194,320 encoded bytes and verify bounded memory, no silent reliable loss,
   and the specified bounded-close transition.

### Loopback and fault-injection integration tests

5. **Slow snapshot consumer**: pause the client/network consumer, produce more
   than eight deltas and enough bytes to cross 9,200 B, and verify oldest-delta
   eviction, bounded memory, non-blocking server/Bevy progress, and successful
   keyframe resynchronization when the consumer resumes.
6. **Slow input consumer**: flood inputs while the server is paused; verify only
   the newest valid pending input is retained, stale/duplicate/reordered frames
   cannot roll back thrust, each edge fires exactly once, and `applied_seq`
   changes only on integration.
7. **Datagram buffer pressure**: fill both 256 KiB Quinn datagram buffers while
   inducing loss, duplication, and reordering. Verify old datagrams may be
   dropped, memory remains bounded, the simulation does not block, snapshot
   resync occurs when needed, and input remains latest-wins.
8. **Admission failures**: force `None`, `TooLarge`, unsupported/disabled
   datagrams, and connection loss. Verify drop/count/close behavior, no
   fragmentation, and no automatic reliable fallback for an oversized delta or
   input; any keyframe recovery must be explicit.
9. **Reliable slow reader**: write more than two maximum frames and exceed the
   reliable application queue. Verify QUIC flow control blocks only the network
   task, reliable bytes remain ordered and intact when reading resumes, and the
   high-water path closes without silent reliable-message loss.
10. **WAN soak**: run native QUIC and WebTransport at 10 Hz with keyframes every
    5 s, induced loss/reordering, and a slow reader. Record bandwidth, snapshot
    age, all drop/coalescing counts, and queue/memory high-water marks against
    the 64 kbps budget and the bounds above.

## Sources

- `docs/research/flow-control.md` §§3–5 (datagram admission, queue limits,
  reliable backpressure, and transport fault tests).
- `docs/research/quic-transport.md` §§5–8 (wire mapping, non-blocking adapter,
  and integration test model).
- `docs/research/web-transport.md` §§5–8 (shared semantics and browser writer
  backpressure).
- `docs/research/server-authority.md` §§2–3 (fixed-step input and sequence
  semantics).
- `crates/stellar-net/src/protocol.rs` (`InputFrame`, `SnapshotDelta`,
  `SnapshotKeyframe`, `EdgeCounters`, and encoded framing).
