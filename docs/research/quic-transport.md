# QUIC transport for `stellar-net`

Status: research specification; no implementation. This note specifies the native
QUIC half of ADR-0009 and the adapter needed by the existing synchronous
`Transport` trait. WebTransport remains a separate socket adapter over the same
protocol types.

## 1. Scope and source of truth

The implementation must use the types and codec already in
`crates/stellar-net/src/protocol.rs`:

- `StreamMessage`: `Hello`, `Welcome`, `SnapshotKeyframe`, and
  `Event(ReliableEvent)`.
- `Datagram`: `InputFrame` and `SnapshotDelta`.
- `ALPN` (`"stellar/1"`), `PROTOCOL_VERSION`, `MAX_FRAME_LEN`,
  `encode_stream`/`decode_stream_frame`, and
  `encode_datagram`/`decode_datagram`.

ADR-0009 D1/D2 is binding: one reliable ordered bidirectional stream and
unreliable datagrams share one QUIC connection. Stellar does not add another
retransmission, transport-acknowledgement, fragmentation, or ordering layer.
QUIC provides TLS, congestion control, stream retransmission/order, and datagram
message boundaries; Stellar's sequence/baseline fields remain reconciliation
data, not a second reliability layer.

ADR-0016 contains proposed message names/shapes that are not yet the current
`protocol.rs` API (for example `StateFrame` and `Reject`). Do not introduce those
names in this adapter; reconcile that ADR separately. In particular, the current
reliable fatal event is `ReliableEvent::Fatal`, and the current delta snapshot is
`Datagram::SnapshotDelta`.

## 2. Dependencies and build gating

Use the Quinn 0.11 API. The researched current 0.11.x release is **quinn
0.11.12**; declare `quinn = "0.11"` and record the resolved version in
`Cargo.lock`, or use `=0.11.12` for a strict pin. Do not mix Quinn 0.10/0.12
examples or APIs.

The native-only dependency set is:

```toml
[features]
quic = ["dep:quinn", "dep:rustls", "dep:rcgen", "dep:tokio", "dep:bytes"]

[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
quinn = { version = "0.11", default-features = false, features = ["runtime-tokio", "rustls-ring"], optional = true }
rustls = { version = "0.23", default-features = false, features = ["ring", "std"], optional = true }
rcgen = { version = "0.13", optional = true }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "sync", "time", "net"], optional = true }
bytes = { version = "1", optional = true }
```

Keep `quic` off by default so the protocol crate and wasm builds retain their
current no-QUIC/no-tokio behavior. The `quic` module and all Quinn types must be
`cfg(not(target_arch = "wasm32"))`; browser builds use WebTransport instead.
Install the rustls `ring` crypto provider once per process. The supporting
versions match the existing tanks networking stack (`rustls` 0.23, `rcgen`
0.13, Tokio 1).

## 3. Endpoint and TLS setup

### Server

1. Mint a fresh self-signed certificate with `rcgen` at server boot (development
   only, per ADR-0009). Build a `rustls::ServerConfig` with no client
   authentication and `with_single_cert`.
2. Set `tls.alpn_protocols = vec![ALPN.as_bytes().to_vec()]`. ALPN mismatch must
   fail the QUIC/TLS handshake before any `Hello` is processed.
3. Convert with `quinn::crypto::rustls::QuicServerConfig::try_from(tls)`, then
   construct `quinn::ServerConfig::with_crypto(...)` and attach the
   `TransportConfig` below.
4. Bind one UDP socket with `Endpoint::server(config, addr)`. Run an accept loop;
   each accepted `Incoming` is awaited to a `Connection` and handled by its own
   task. Keep the `Endpoint` alive for the lifetime of all connections.

### Client

1. Build a `rustls::ClientConfig` with the same ALPN. Development/LAN clients may
   use the same explicit certificate-verifier pattern as tanks, but production
   must pin the server certificate or use normal PKI verification; skipping
   verification is not a shipping authentication mechanism.
2. Construct `quinn::ClientConfig::new(QuicClientConfig::try_from(tls)?)`, attach
   the transport configuration, bind with `Endpoint::client` on an ephemeral
   wildcard port, and call `set_default_client_config`.
3. `endpoint.connect(remote_addr, server_name)?.await` establishes the QUIC
   connection. The server name must match the certificate SAN when verification
   is enabled. Retain the endpoint until teardown.

A QUIC connection is not yet a Stellar session; the application handshake below
is still required.

## 4. Hello/Welcome handshake

Use exactly one bidirectional QUIC stream for the control protocol in both
directions. The client opens it; the server accepts it; both sides use the same
`SendStream` and `RecvStream` for their respective directions.

1. **Client Hello.** After `connection.open_bi().await`, encode
   `StreamMessage::Hello(Hello { protocol_version: PROTOCOL_VERSION,
   content_digest, build_info })` with `encode_stream` and `write_all` it. Write
   the Hello before waiting for the server to accept the stream: Quinn requires
   stream data to be written for the peer's `accept_bi` to complete.
2. **Server validation.** The server `accept_bi().await`s that stream and feeds
   reads through `decode_stream_frame`, retaining partial frames. The first
   complete message must be `Hello`; any other message, a duplicate Hello, a
   malformed frame, or a version mismatch is a protocol error. Check
   `hello.protocol_version` as well as the ALPN, and compare
   `hello.content_digest` with the expected session/configuration digest.
3. **Refusal.** On digest/version/handshake validation failure, send
   `StreamMessage::Event(ReliableEvent::Fatal { reason })` when possible, finish
   the stream, and close the connection with a nonzero application error code
   and a bounded reason. Do not send `Welcome` or route session datagrams. A
   client may observe either the Fatal event or the connection close; rejection
   must not be reported as a successful session.
4. **Acceptance.** On success, the server sends
   `StreamMessage::Welcome(Welcome { session_id, slot_id, focus_id, server_step })`
   on the same stream and flushes it. The client reads and validates the first
   expected Welcome before marking the session ready. Subsequent reliable
   messages on that stream remain ordered after Welcome.
5. **Datagram gate.** The client sends no `InputFrame` before Welcome. Because
   datagrams and streams have no cross-channel ordering guarantee, the server
   must not infer readiness from datagram arrival: enable session routing only
   after validating Hello and establishing/sending Welcome. Drop and count
   pre-ready datagrams (or use a small bounded pre-handshake queue); never associate
   them with a session before slot assignment.

Apply a handshake timeout (initially 10 seconds) and the idle timeout below so a
peer that opens a stream but never completes Hello cannot remain forever.

## 5. Stream/datagram mapping and framing

| Stellar message | QUIC mapping | Delivery contract |
|---|---|---|
| `StreamMessage::Hello`, `Welcome` | The single bidirectional control stream | Reliable and ordered; handshake only |
| `StreamMessage::SnapshotKeyframe` | Same control stream | Reliable ordered absolute state/keyframe fallback |
| `StreamMessage::Event` | Same control stream | Reliable ordered gameplay/control events |
| `Datagram::InputFrame` | One client-to-server QUIC datagram | Lossy/unordered; latest-wins input and monotonic edge counters remain session semantics |
| `Datagram::SnapshotDelta` | One server-to-client QUIC datagram | Lossy/unordered; stale baselines and gaps are handled by replication |

For reliable sends, `encode_stream` produces
`u32 LE body_len || u16 LE protocol_version || postcard(StreamMessage)`. Write
complete encoded frames sequentially with `SendStream::write_all`; QUIC may
fragment the byte stream internally, but Stellar does not add fragmentation.
The length covers the version and body, not the four-byte prefix. Thus the
maximum encoded frame is `MAX_FRAME_LEN + 4` bytes (1,048,580 bytes with the
current 1 MiB limit).

For reliable receives, append each `RecvStream::read` chunk to a buffer and run
`decode_stream_frame` repeatedly. `Incomplete` means read more; `Frame(message,
consumed)` emits the message and drains exactly `consumed` bytes so coalesced
frames are handled. Cap buffered input at the maximum possible partial frame
and reject an oversized length prefix before allocating based on it. Stream
decode errors are fatal to the control stream/connection.

For datagrams, `encode_datagram` produces
`tag || u16 LE protocol_version || postcard(Datagram)` with no length prefix.
Send that entire buffer as one `Connection::send_datagram(Bytes)` call. Receive
with `read_datagram().await` and call `decode_datagram` once per returned
buffer; never concatenate datagrams or wait for a length prefix. Malformed,
unknown-tag, oversized, or wrong-version datagrams are dropped and counted,
not allowed to destroy the reliable control stream.

There is no ordering guarantee between the reliable stream and either datagram
class. Session code must use `server_step`, `seq`/`applied_seq`, and snapshot
baselines rather than arrival order across channels.

## 6. Flow control and size limits

Start with `TransportConfig::default()` and set explicit limits on both client
and server. The following are initial memory/backpressure values, not wire
protocol constants; tune them with loopback and WAN soak tests.

```rust
let mut tc = quinn::TransportConfig::default();
let frame = MAX_FRAME_LEN as u32 + 4; // length prefix + maximum body

tc.max_concurrent_bidi_streams(1u32.into());
tc.max_concurrent_uni_streams(0u32.into());
tc.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()));
tc.keep_alive_interval(Some(Duration::from_secs(5)));

// Two maximum frames per stream; four frames across the connection.
tc.stream_receive_window((2 * frame).into());
tc.receive_window((4 * frame).into());
tc.send_window(4 * (MAX_FRAME_LEN as u64 + 4));

// Bound queued unreliable traffic; old datagrams may be dropped by Quinn.
tc.datagram_receive_buffer_size(Some(256 * 1024));
tc.datagram_send_buffer_size(256 * 1024);
```

The one-stream/zero-unidirectional limits enforce the protocol shape and prevent
unused streams from consuming memory. The stream window must be at least one
maximum frame plus its prefix; the larger connection/send windows bound
buffering while still permitting a keyframe and subsequent control traffic.
QUIC flow control then applies backpressure to `write_all`; it does not make
lossy datagrams reliable. Keep-alive must remain shorter than the idle timeout.

Add an application datagram budget of **1150 bytes**, including the Stellar tag,
version, and postcard body (`MAX_DATAGRAM_LEN`). This is the pre-MTUD budget from
ADR-0009/ADR-0016, not a guarantee that every path accepts 1150 bytes. Before
every send, check `connection.max_datagram_size()`:

- `None` means datagrams are unsupported or disabled; drop/count the message.
- If the encoded length exceeds the current maximum, drop/count it and handle
  `SendDatagramError::TooLarge` the same way.
- `UnsupportedByPeer` and `Disabled` are also drop/count cases;
  `ConnectionLost` closes the transport.
- Quinn may discard older queued datagrams when its send buffer is full. This
  is compatible with latest-wins input/state, but receivers must tolerate loss
  and reordering and sequence-gap handling must remain in the session layer.

Never fragment a datagram to make it fit. An oversized `SnapshotDelta` requires
session-level interest culling or an explicit reliable `SnapshotKeyframe`
fallback; an oversized `InputFrame` is dropped rather than silently moved to the
reliable stream. The 1150-byte application limit does not replace the dynamic
`max_datagram_size()` check.

## 7. Integration with the existing `Transport` trait

`Transport` is synchronous and has no receive methods, while Quinn is async.
Do not call `runtime.block_on` from `send_reliable` or `send_datagram`: that can
block the Bevy/game thread and can panic when called from an async context.

Use a `QuicTransport` façade owning an outbound Tokio MPSC command sender, an
inbound event receiver, and closed state. A dedicated native Tokio runtime/task
owns the `Endpoint`, `Connection`, `SendStream`, and `RecvStream` and performs
all Quinn I/O. Commands carry already encoded `Bytes` plus `Close`; inbound
`TransportEvent` values carry `Reliable(StreamMessage)`,
`Datagram(Datagram)`, or `Closed(reason)`. Expose inbound events through an
inherent `try_recv`/`take_events` method (or equivalent drain API), leaving the
existing trait unchanged.

Trait behavior:

- `send_reliable`: return `NoPeer` if no connection is established, `Closed` if
  locally/remote closed, and `Send` on encoding or outbound-channel failure.
  Otherwise encode once and enqueue the complete frame. `Ok` means queued for
  the network task, not a peer delivery acknowledgement.
- `send_datagram`: perform the same state checks, encode once, and synchronously
  reject an encoding over 1150 bytes with `Send`; otherwise enqueue one
  datagram command. Dynamic Quinn `TooLarge`/unsupported results are handled by
  the network task as described above because datagram delivery is best effort.
- `close`: idempotently mark the façade closed and enqueue `Close`; the network
  task finishes the reliable stream where possible, closes the connection, and
  releases the endpoint after a bounded graceful-shutdown wait. Further sends
  return `Closed`.
- `is_closed`: report local close immediately and remote/quic/protocol close
  when observed by the network task.

The reliable writer must await `write_all` sequentially so stream order is
preserved. The ADR's non-blocking manager-to-connection channels must not spawn
a blocking write for every message; monitor queued reliable bytes and close a
slow connection rather than silently dropping reliable messages. Datagram
queues should be bounded/coalesced by the session where latest-wins semantics
apply.

## 8. Tests

### Unit tests (no sockets)

- Round-trip every current `StreamMessage` and `Datagram` variant through the
  exact adapter encoding; verify stream length/version framing and datagram
  tag/version framing without a datagram length prefix.
- Feed reliable bytes at every split point and with multiple coalesced frames;
  verify partial reads and exact draining.
- Accept a frame at `MAX_FRAME_LEN` and reject `MAX_FRAME_LEN + 1` immediately
  from the prefix; verify bounded buffering and malformed/trailing data errors.
- Reject datagrams over 1150 bytes and malformed tags/versions without closing
  the reliable transport.
- Verify `NoPeer`, closed-send errors, idempotent close, and event draining.
- Assert the selected ALPN, one-bidi/zero-uni stream limits, flow-control
  windows, and datagram buffer settings.

### Loopback Quinn integration tests

- Client Hello -> server validation -> Welcome succeeds; matching
  `content_digest` is required.
- Digest mismatch, wrong first stream message, duplicate Hello, ALPN mismatch,
  and handshake timeout produce refusal/connection failure and no session.
- Reliable messages arrive in order across partial/coalesced writes, including
  a near-maximum keyframe; datagrams round-trip independently.
- Loss, reordering, stale delta baselines, duplicate input, and sequence gaps
  are handled by the session tests rather than by transport retransmission.
- Oversized datagrams and `max_datagram_size() == None`/`TooLarge` are dropped
  or counted without fragmentation or a reliable-stream fallback.
- Slow-reader/backpressure and datagram-buffer-pressure tests show the
  simulation path remains non-blocking and reliable messages are not silently
  discarded.
- Remote close, local close, and endpoint teardown are idempotent and leave no
  running tasks or open UDP sockets.
- Build checks cover default protocol-only/wasm (no Quinn/Tokio) and native
  `quic` feature configurations.

## Sources

- `docs/adr/0009-networking.md` D1/D2/D4/D5/D6.
- `docs/adr/0016-net-protocol.md` D1 (proposal; reconcile with current code).
- `crates/stellar-net/src/protocol.rs` and `transport.rs`.
- `docs/research/net-quantization.md` §5 (snapshot/datagram budget).
- Quinn 0.11 documentation: `TransportConfig`, `Connection::send_datagram`,
  `Connection::max_datagram_size`, `Connection::open_bi`/`accept_bi`, and
  `Endpoint` (`https://docs.rs/quinn/0.11.12/quinn/`).
