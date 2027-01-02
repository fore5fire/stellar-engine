# QUIC flow control and congestion for snapshot traffic

Status: research specification; no implementation. This note defines the initial
Quinn 0.11 settings for the snapshot paths in `docs/research/quic-transport.md`.
The values are memory and backlog limits, not additional wire-protocol constants.
Apply the same limits to native QUIC clients and servers; WebTransport must retain
the same application-level snapshot and queue semantics.

## 1. Traffic classes and budgets

| Snapshot traffic | Transport | Rate / size contract |
|---|---|---|
| `SnapshotDelta` | One QUIC datagram | Near/mid updates at 10 Hz and far updates at 5 Hz; lossy, unordered, latest-wins reconciliation |
| `SnapshotKeyframe` | The single reliable bidirectional stream | On join, every 50 snapshots (5 s at 10 Hz), and on resynchronization; reliable and ordered |

`MAX_FRAME_LEN` is **1,048,576 bytes** of reliable frame body. Including the
four-byte length prefix, the largest encoded reliable frame is
**FRAME_LEN = 1,048,580 bytes**.

Define the application datagram ceiling as **MAX_DATAGRAM_LEN = 1,150 bytes**.
This includes the one-byte Stellar tag, two-byte protocol version, and postcard
body; it has no Stellar length prefix and excludes QUIC/UDP/IP overhead. It is a
pre-MTU-discovery ceiling, not a promise that every path accepts 1,150 bytes.

The quantization research estimates **567 B payload / approximately 617 B on the
wire** per snapshot. At 10 Hz that is approximately **49.4 kbps**, plus
approximately **6.1 kbps** for a 3,825 B keyframe every 5 s, or **55.5 kbps**
total. This is below the 64 kbps target. Conversely, sending a maximum-sized
1,150 B application datagram at 10 Hz would be **92 kbps before transport
overhead** (approximately 96 kbps with 50 B overhead). Therefore the 1,150 B
per-datagram ceiling does not enforce the bandwidth target: the session encoder
must also enforce the 64 kbps rate budget and reduce interest/rate if necessary.

## 2. Quinn transport configuration

Start with `TransportConfig::default()` and set these values explicitly on both
ends. They are initial tuning values to be validated by the tests below.

```rust
use std::{sync::Arc, time::Duration};

let frame = MAX_FRAME_LEN as u32 + 4; // 1_048_580
let mut tc = quinn::TransportConfig::default();

tc.max_concurrent_bidi_streams(1u32.into());
tc.max_concurrent_uni_streams(0u32.into());
tc.stream_receive_window((2 * frame).into()); // 2_097_160 B
tc.receive_window((4 * frame).into());        // 4_194_320 B
tc.send_window(4 * (MAX_FRAME_LEN as u64 + 4)); // 4_194_320 B

tc.datagram_receive_buffer_size(Some(256 * 1024)); // 262_144 B
tc.datagram_send_buffer_size(256 * 1024);          // 262_144 B

tc.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()));
tc.keep_alive_interval(Some(Duration::from_secs(5)));

// Conservative initial path size; MTU discovery remains enabled.
tc.initial_mtu(1200);
tc.min_mtu(1200);
tc.persistent_congestion_threshold(3);

// Quinn's default is CUBIC; pin the RFC-style initial window explicitly.
let mut cubic = quinn::congestion::CubicConfig::default();
cubic.initial_window(12_000); // 10 * the 1,200 B initial MAX_UDP_PAYLOAD_SIZE
tc.congestion_controller_factory(Arc::new(cubic));
```

The resulting limits are:

- **One bidirectional stream, zero unidirectional streams**, preventing unused
  streams from consuming memory.
- **2,097,160 B per-stream receive window**: two maximum encoded frames.
- **4,194,320 B connection receive window**: four maximum encoded frames across
  the connection.
- **4,194,320 B send window**: Quinn's upper bound on unacknowledged stream data.
  This is a memory ceiling, not a target transmission rate; CUBIC normally limits
  in-flight data much earlier.
- **262,144 B datagram receive and send buffers** in each direction. At the full
  1,150 B application ceiling this is only about 227 maximum-sized queued
  datagrams; Quinn may discard older datagrams when either buffer is full.
- **30 s idle timeout with 5 s keep-alive**, so keep-alive is shorter than idle.

The stream window is large enough for a maximum keyframe and subsequent control
traffic, while the connection/send windows bound buffering. At 64 kbps and even a
1 s RTT, the bandwidth-delay product is only 8,000 B; normal delta traffic is
therefore governed primarily by the session rate, CUBIC, and datagram loss rather
than by the multi-megabyte stream windows.

For congestion, retain **CUBIC**, with an initial congestion window of **12,000
B** and a minimum of **2,400 B** at the 1,200 B initial MTU. Persistent congestion
is declared after **3 PTOs**. Do not add Stellar retransmission, fragmentation, or
pacing logic. MTU discovery may increase the path size, but every send must still
use the current `connection.max_datagram_size()` rather than assuming 1,150 B.

## 3. Datagram admission and loss handling

Before every datagram send, compute the complete encoded length and require:

```text
encoded_len <= min(MAX_DATAGRAM_LEN, connection.max_datagram_size())
```

If `max_datagram_size()` is `None`, or Quinn reports `TooLarge`,
`UnsupportedByPeer`, or `Disabled`, drop and count the datagram. `ConnectionLost`
closes the transport. Never fragment a datagram to make it fit.

An oversized `SnapshotDelta` must be reduced through interest culling, tier/rate
reduction, or another session-level encoding change. If a complete keyframe is
needed for recovery, send it as `SnapshotKeyframe` on the reliable stream. An
oversized `InputFrame` is dropped; it must not be silently moved to the reliable
stream. Receivers must tolerate lost, duplicated, reordered, and stale datagrams
and use `server_step`/snapshot baselines for reconciliation.

## 4. Backpressure and queue ownership

QUIC flow control supplies backpressure to `SendStream::write_all`; it does not
make datagrams reliable and must not block the simulation or Bevy thread.

- **Reliable outbound queue:** the dedicated network task writes complete frames
  sequentially. Bound queued encoded reliable bytes to **4,194,320 B** (four
  maximum frames). If that high-water mark is exceeded, treat the peer as slow,
  stop enqueueing, and close the connection after a bounded graceful wait. Never
  silently drop a keyframe, event, or control message to make room.
- **Pending snapshot queue:** retain at most **8 pending `SnapshotDelta`
  messages per connection**, at most **9,200 B** at the 1,150 B ceiling and about
  **0.8 s** at 10 Hz. On overflow, discard the oldest pending deltas, mark the
  delta chain for resynchronization, and request a keyframe rather than building
  an unbounded stale backlog. Client input uses the same latest-wins principle,
  with only the newest pending input retained.
- **Quinn buffers:** the 256 KiB send/receive datagram buffers are final memory
  safety bounds, not desirable queueing delays. Old datagrams may be dropped;
  sequence gaps and stale baselines remain session-layer concerns.
- **Reliable inbound flow:** continuously drain the stream and datagram receivers.
  A slow reader causes QUIC credit to stop, but the application must not accumulate
  an unbounded receive buffer. Protocol/frame errors remain fatal to the reliable
  control stream as specified in `quic-transport.md`.

## 5. Required tests

### Configuration and codec unit tests

1. Assert the exact stream limits, windows, datagram buffers, idle/keep-alive
   values, CUBIC initial window, MTU floor, and persistent-congestion threshold.
2. Verify a reliable frame with a 1,048,576 B body is accepted and 1,048,577 B is
   rejected from its length prefix; verify the encoded maximum is 1,048,580 B.
3. Verify encoded datagrams of exactly **1,150 B** are accepted and **1,151 B** are
   rejected. Include tag and version bytes in the measurement and test several
   dynamic `max_datagram_size()` values below 1,150 B.
4. Verify the bandwidth calculation: approximately 617 B at 10 Hz plus a 3,825 B
   keyframe every 5 s stays below 64 kbps, while a sustained stream of 1,150 B
   datagrams at 10 Hz is rejected by the separate rate-budget check.

### Loopback and fault-injection integration tests

1. Send a near-maximum keyframe and ordinary keyframes while deltas are lost,
   duplicated, reordered, or stale; reliable frames remain ordered and intact.
2. With a slow reader, write more than two maximum frames and verify that QUIC
   flow control blocks rather than growing memory without bound. Read again and
   verify that all reliable bytes arrive in order.
3. Fill the reliable application queue beyond 4,194,320 B and verify bounded
   memory use, no silent reliable-message loss, and connection closure.
4. Exceed the eight-snapshot application queue and both 256 KiB Quinn datagram
   buffers; verify old datagrams may be dropped, the simulation path remains
   non-blocking, and a keyframe/resynchronization is requested when needed.
5. Force `None`, `TooLarge`, unsupported/disabled datagrams, and connection loss;
   verify the specified drop/count/close behavior and that no fragmentation or
   automatic reliable fallback occurs for an oversized delta/input message; any
   keyframe recovery must be an explicit session decision.
6. Force loss and persistent congestion; verify CUBIC reduces the congestion
   window without going below the 2,400 B minimum at the initial MTU and that
   MTU discovery never permits a send above the current datagram size.
7. Run a WAN soak at 10 Hz with 5 s keyframes, induced loss/reordering, and a slow
   reader; record bandwidth, snapshot age, drop counts, and memory high-water
   marks against the 64 kbps and bounded-queue requirements.

## Sources

- `docs/research/quic-transport.md` §§5–8 (Quinn mapping, windows, datagram budget,
  backpressure, and integration tests).
- `docs/research/net-quantization.md` §§3 and 5 (keyframe/delta rates and bandwidth).
- `docs/adr/0009-networking.md` D1/D2/D4 (transport classes and no fragmentation).
- `crates/stellar-net/src/protocol.rs` (`MAX_FRAME_LEN` and current wire types).
- Quinn 0.11 documentation: `TransportConfig`, `congestion::CubicConfig`,
  `Connection::max_datagram_size`, and datagram buffer controls.
