# WebTransport transport for browser clients

Status: research specification; no implementation. This note specifies the
browser half of ADR-0009 D1/D2 and complements `quic-transport.md`. The native
Rust server uses `wtransport`; a browser uses the W3C `WebTransport` JavaScript
API through a small JS/WASM bridge. It does **not** use `wtransport` on wasm.

## 1. Scope and protocol ownership

WebTransport is a second socket adapter, not a second Stellar protocol. Both it
and native Quinn must use the existing types and codec in
`crates/stellar-net/src/protocol.rs`:

- `StreamMessage`: `Hello`, `Welcome`, `SnapshotKeyframe`, and
  `Event(ReliableEvent)`.
- `Datagram`: `InputFrame` and `SnapshotDelta`.
- `PROTOCOL_VERSION`, `MAX_FRAME_LEN`, `encode_stream`/`decode_stream_frame`,
  and `encode_datagram`/`decode_datagram`.

ADR-0009 D1/D2 remains binding: one reliable ordered bidirectional application
stream and lossy datagrams share one WebTransport session, which feeds the same
session `Manager` as native QUIC. Stellar adds no retransmission,
transport-acknowledgement, fragmentation, or cross-channel ordering layer.
`server_step`, `seq`/`applied_seq`, and snapshot baselines remain reconciliation
data. Do not introduce the proposed but not-yet-implemented ADR-0016 names such
as `StateFrame` or `Reject`.

The server listens on a separate UDP port from native QUIC. One dedicated
WebTransport session maps to one client connection; browser connection pooling
is disabled so sessions cannot be multiplexed unexpectedly.

## 2. Dependencies and build boundaries

Use the `wtransport` 0.7 API; the researched release is **0.7.2**. A strict pin
avoids accidentally mixing examples from another release:

```toml
[features]
web-transport = ["dep:wtransport"]

[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
wtransport = { version = "=0.7.2", default-features = false, features = ["self-signed", "ring", "quinn"], optional = true }
```

Place this feature in the crate owning the server endpoint (normally
`stellar-server`), and record the resolved version in `Cargo.lock` when
implemented. Use the existing Tokio 1 runtime. The `quinn` feature is needed for
`QuicTransportConfig` and custom transport tuning; `self-signed` and `ring`
provide development identities and the same crypto family as native QUIC.
`wtransport` 0.7.2 itself uses Quinn 0.11; do not mix Quinn 0.10/0.12 examples
or APIs. Its self-signed identity support may pull a different `rcgen` release,
so use `Identity::self_signed` rather than assuming the native endpoint's
`rcgen` 0.13 construction is interchangeable.

Build boundaries:

- Native server: `web-transport` enables `wtransport`, Tokio, and the accept
  loop. It may coexist with the native `quic` feature.
- Native `wtransport` client: useful for loopback tests and certificate-hash
  verification, but it is not the browser implementation.
- Browser/wasm: use JavaScript `WebTransport` plus `wasm-bindgen` (or equivalent)
  byte/event callbacks. Keep Quinn, `wtransport`, Tokio, and UDP sockets out of
  the wasm dependency graph. The existing Rust codec remains the only encoder
  and decoder.

## 3. Server TLS and endpoint setup

### Identity and transport configuration

For development, mint a fresh identity with SANs covering every hostname/IP
used to dial it. Extract the browser pinning material **before** moving the
identity into the server configuration:

```rust
use std::time::Duration;
use wtransport::config::QuicTransportConfig;
use wtransport::{Endpoint, Identity, ServerConfig};

let identity = Identity::self_signed(["localhost", "127.0.0.1", "::1"])?;
let cert = &identity.certificate_chain().as_slice()[0];
let cert_hash = cert.hash();       // SHA-256 of the DER certificate
let cert_der = cert.der().to_vec();

let mut transport = QuicTransportConfig::default();
transport.datagram_receive_buffer_size(Some(256 * 1024));
transport.datagram_send_buffer_size(256 * 1024);
// Keep HTTP/3 stream limits at safe defaults; see section 6.

let config = ServerConfig::builder()
    .with_bind_address(bind_addr)
    .with_custom_transport(identity, transport)
    .max_idle_timeout(Some(Duration::from_secs(30)))?
    .keep_alive_interval(Some(Duration::from_secs(5)))
    .build();
let endpoint = Endpoint::server(config)?;
let local_addr = endpoint.local_addr()?;
```

`with_identity` is the simpler equivalent when no custom QUIC tuning is needed.
Its default TLS configuration uses TLS 1.3, no client authentication, and
`WEBTRANSPORT_ALPN` (`b"h3"`). If custom TLS is required, preserve that ALPN
explicitly. Production should load a CA/PKI identity with
`Identity::load_pemfiles` instead of using a throwaway certificate.

Keep the `Endpoint` alive for all accepted sessions. The idle timeout and
keep-alive values match the native adapter's initial values; they are tuning
starting points, not wire constants.

### Accepting a session

Run an accept loop and give each incoming session its own task:

1. Await `incoming_session` to obtain the HTTP/3 extended-CONNECT request.
2. Validate the fixed resource path (for example `/stellar`) and, for browser
   requests, validate `Origin` against an explicit allowlist before accepting.
   The path is routing, not a substitute for protocol-version validation.
3. Call `request.accept().await` to establish the WebTransport session and
   obtain `wtransport::Connection`.
4. Hand that connection to the same session-admission path used by native QUIC.

A rejected path/origin or malformed HTTP/3 session request must not create a
Stellar session.

### Browser connection and certificate verification

The browser URL must use `https`, include the explicit port, and use the
accepted path. The page itself must be in a secure context (normally HTTPS or a
loopback origin). A representative development constructor is:

```js
const transport = new WebTransport("https://localhost:4433/stellar", {
  allowPooling: false,
  requireUnreliable: true,
  serverCertificateHashes: [{
    algorithm: "sha-256",
    value: certHashBytes, // 32-byte SHA-256 of cert_der
  }],
});
await transport.ready;
```

Browsers cannot skip certificate verification. For a self-signed development
certificate, provision `certHashBytes` through a trusted channel. Fetching the
hash from the same unauthenticated endpoint being pinned provides no security.
A fresh certificate per server boot therefore requires a fresh pin. W3C pinning
also requires a dedicated connection and imposes certificate constraints such
as ECDSA P-256 and validity no longer than two weeks; `Identity::self_signed`
implements those constraints. Production browsers should instead use normal
PKI validation and omit `serverCertificateHashes`.

Set `requireUnreliable: true` so the browser cannot silently fall back to an
HTTP/2/capsule transport. That fallback would lose the required stream
independence and unreliable-datagram semantics.

## 4. Hello/Welcome and session gating

The application handshake is identical to `quic-transport.md` section 4:

1. After `transport.ready`, the browser creates exactly one bidirectional
   WebTransport stream with `createBidirectionalStream()`. On the Rust server,
   `connection.accept_bi().await` returns the corresponding `SendStream` and
   `RecvStream`.
2. The client immediately writes one complete `encode_stream(Hello)` frame.
   The server incrementally decodes the first complete message and requires
   `Hello`, matching `PROTOCOL_VERSION`, and the expected `content_digest`.
   Duplicate Hello, a different first message, malformed framing, or a
   version/digest mismatch is a protocol refusal.
3. On refusal, send `StreamMessage::Event(ReliableEvent::Fatal { reason })`
   when possible, finish the reliable send side, and close the WebTransport
   connection. Do not send `Welcome` or route session datagrams. The browser
   may observe the Fatal event or a rejected `transport.closed`; neither case
   is a successful session.
4. On acceptance, send `Welcome` on that same stream, await `write_all`, and
   explicitly `flush()` the `wtransport::SendStream` so the handshake is not
   stuck in buffering. Do **not** finish the stream: later reliable messages
   remain ordered after Welcome. The browser validates Welcome before marking
   the session ready.
5. Apply the same initial 10-second handshake timeout and 30-second idle
   timeout. The client sends no `InputFrame` before Welcome. The server drops
   and counts pre-ready datagrams (or uses a small bounded queue); datagram
   arrival never substitutes for Hello validation or slot assignment.

The safe browser API exposes session closure through `transport.closed` and
stream/datagram promise rejections, not native Quinn's application error-code
API. Fatal is therefore the reliable application-level refusal signal; a close
must never be interpreted as acceptance.

## 5. Stream/datagram mapping and framing

| Stellar message | WebTransport mapping | Delivery contract |
|---|---|---|
| `StreamMessage::Hello`, `Welcome` | The single bidirectional Stellar control stream | Reliable and ordered; handshake only |
| `StreamMessage::SnapshotKeyframe` | Same control stream | Reliable ordered absolute-state fallback |
| `StreamMessage::Event` | Same control stream | Reliable ordered gameplay/control events |
| `Datagram::InputFrame` | One client-to-server WebTransport datagram | Lossy/unordered; latest-wins input and monotonic counters remain session semantics |
| `Datagram::SnapshotDelta` | One server-to-client WebTransport datagram | Lossy/unordered; stale baselines and gaps are handled by replication |

### Reliable stream

`encode_stream` produces exactly the native bytes:
`u32 LE body_len || u16 LE protocol_version || postcard(StreamMessage)`. The
length includes the version and body, not its four-byte prefix; the maximum
encoded frame is `MAX_FRAME_LEN + 4` bytes. WebTransport's stream header and
HTTP/3 framing are below this application byte stream and are not part of the
Stellar frame.

A single reliable writer owns the send side and awaits each complete
`write_all` sequentially. On receive, append every arbitrary `RecvStream::read`
chunk to the same bounded buffer used by native QUIC and repeatedly call
`decode_stream_frame`. `Incomplete` means read more; `Frame(message, consumed)`
emits one message and drains exactly `consumed` bytes. This handles split and
coalesced frames without adding a second fragmentation layer. Reject oversized
length prefixes before allocation and treat malformed stream data as fatal to
the control session.

In JavaScript, use the bidirectional stream's `writable` writer for complete
encoded `Uint8Array` frames and its `readable` reader for arbitrary chunks. Do
not close the writer after each message. Await writes in order so promise
backpressure is preserved.

### Datagrams

`encode_datagram` produces `tag || u16 LE protocol_version ||
postcard(Datagram)` with no length prefix. Send that entire buffer as one
operation:

- Rust server: `connection.send_datagram(&bytes)`.
- Browser: one `Uint8Array` passed to one datagram-writer `write()` call.

On the Rust server, receive with `connection.receive_datagram().await` and call
`decode_datagram` once for `datagram.payload()`. In the browser, use the default
`transport.datagrams.readable` stream (not `datagramsReadableType: "bytes"`),
where each read chunk is one `Uint8Array` datagram, and decode it once. The BYOB
byte-stream mode does not fully preserve datagram boundaries and is unsuitable
for this codec.

Enforce the same **1150-byte application budget** (to be named
`MAX_DATAGRAM_LEN` by the native adapter) before send, including tag and
version. Also check the current dynamic limit:
`connection.max_datagram_size()` on Rust and `transport.datagrams.maxDatagramSize`
in the browser. `None`/unsupported and an encoded size above the current maximum
are drop/count cases. Handle Rust `SendDatagramError::TooLarge`,
`UnsupportedByPeer`, and `NotConnected` correspondingly; `NotConnected` closes
the transport. Never fragment an oversized datagram or move it to the reliable
stream. Malformed, unknown-tag, oversized, or wrong-version received datagrams
are dropped and counted without destroying the reliable control stream.

There is no ordering guarantee between the reliable stream and either datagram
class. Browser datagram writable backpressure (`writer.ready`,
`outgoingMaxBufferedDatagrams`, and optionally `outgoingMaxAge`) must be bounded
and latest-wins where appropriate; it does not make datagrams reliable.

## 6. Differences from native QUIC

| Area | Native Quinn adapter | Browser WebTransport adapter |
|---|---|---|
| Client API | Raw QUIC over a native UDP socket | W3C `WebTransport` in JS, bridged to wasm |
| Server API | `quinn::Endpoint` | `wtransport::Endpoint<Server>` plus HTTP/3 session request |
| Connection setup | QUIC/TLS, then Stellar Hello | HTTP/3 extended CONNECT, then Stellar Hello |
| TLS ALPN | `ALPN` (`stellar/1`) | `wtransport::tls::WEBTRANSPORT_ALPN` (`h3`) |
| Certificates | Native PKI or explicit verifier/pinning | Browser PKI or `serverCertificateHashes`; no verification bypass |
| Browser security | Not applicable | Secure context and `Origin` allowlist required |
| Stream shape | One raw QUIC bidirectional stream | One Stellar WebTransport stream, in addition to HTTP/3 CONNECT/internal streams |
| Datagram limits | Quinn `max_datagram_size()` and errors | Browser `maxDatagramSize`, writer queues, and promise errors |
| Close/refusal | Quinn connection close/error | Fatal on control stream, then WebTransport/session close |

Two details must not be copied blindly from the native configuration:

1. **ALPN is `h3`, not `stellar/1`.** HTTP/3 uses the `h3` ALPN token. Stellar's
   version is still checked in every stream/datagram header and in `Hello`;
   `content_digest` still gates simulation semantics. The existing `ALPN`
   constant remains the native QUIC identifier. Optional WebTransport
   `protocols`/WT header negotiation may be added later, but is not a replacement
   for these checks.
2. **Do not copy native `max_concurrent_bidi_streams(1)` or
   `max_concurrent_uni_streams(0)`.** The WebTransport CONNECT request consumes a
   client-initiated bidirectional stream, and HTTP/3 requires its own
   unidirectional control/QPACK streams. Those limits could prevent the session
   or control stream from opening. Leave wtransport/Quinn stream capacity at
   safe defaults or tune it with explicit headroom. Enforce Stellar's "one
   application bidirectional stream, no application unidirectional streams"
   shape in the adapter instead.

WebTransport over HTTP/3 adds HTTP session setup and browser security checks,
but after session acceptance its application streams and datagrams preserve the
same delivery classes as native QUIC. Connection migration, congestion control,
TLS, stream retransmission/order, and datagram message boundaries still come
from QUIC; Stellar does not duplicate them.

## 7. Async integration and backpressure

The existing synchronous `Transport` trait remains unchanged. Both adapters use
an outbound command channel carrying already encoded bytes and an inbound event
drain carrying `Reliable(StreamMessage)`, `Datagram(Datagram)`, or `Closed`.

- The native server task owns the endpoint, connection, streams, and all
  wtransport I/O. Clone `Connection` only for the datagram reader/writer; keep
  one ordered reliable writer.
- The browser JS bridge owns promises and WebTransport objects. It passes byte
  chunks/events to wasm through `wasm-bindgen`; it never blocks the game thread.
  The wasm side performs the existing encode/decode calls.
- `send_reliable` returns `NoPeer` before connection, `Closed` after local/remote
  close, and `Send` on encoding or outbound-channel failure. `Ok` means queued,
  not delivered. Apply bounded reliable backpressure and close a slow session
  rather than silently dropping reliable messages.
- `send_datagram` rejects encoding over 1150 bytes with `Send`; dynamic size,
  unsupported-peer, and queue-pressure drops remain best effort. Coalesce or
  drop old latest-wins input/state under bounded pressure.
- `close` is idempotent. Finish the reliable send side where possible, then
  close the WebTransport session/endpoint and release tasks and the UDP socket
  after a bounded graceful-shutdown wait. Subsequent sends return `Closed`.

## 8. Tests

### Codec and bridge unit tests (no real sockets)

- Round-trip every current `StreamMessage` and `Datagram` variant through the
  exact bytes passed to and returned from the JS bridge.
- Feed reliable bytes at every split point and with multiple coalesced frames;
  verify partial reads, exact draining, near-maximum frames, and rejection of
  `MAX_FRAME_LEN + 1` before allocation.
- Verify each default browser datagram read chunk is decoded exactly once;
  malformed tags/versions, trailing bytes, and datagrams over 1150 bytes are
  dropped/counted without closing the reliable stream.
- Mock JS stream/datagram writers and readers to test sequential reliable
  writes, writer backpressure, datagram drop/coalescing, `NoPeer`, closed-send
  errors, event draining, and idempotent close.
- Assert the server TLS ALPN is `h3`, not `stellar/1`, and that the HTTP/3
  stream-capacity configuration leaves room for CONNECT and HTTP/3 internal
  streams while the adapter accepts only one Stellar data stream.

### Loopback wtransport integration tests

- Bind an ephemeral port, connect a native `wtransport` test client using
  `with_server_certificate_hashes([cert_hash])` and
  `https://localhost:<port>/stellar`; verify Hello -> validation -> Welcome.
- Reject digest mismatch, wrong first message, duplicate Hello, frame/Hello
  version mismatch, handshake timeout, wrong path, and disallowed Origin; verify
  Fatal/close as applicable and no session routing. A client offering only
  `stellar/1` ALPN must fail before Hello.
- Verify reliable messages arrive in order across partial/coalesced writes,
  including a near-maximum keyframe, while datagrams round-trip independently.
- Verify pre-Welcome input is not routed; oversized datagrams,
  `max_datagram_size() == None`, and `TooLarge` are dropped or counted without
  fragmentation or reliable fallback; malformed datagrams do not close control.
- Exercise slow-reader and datagram-queue pressure: the simulation remains
  non-blocking, reliable messages are not silently discarded, and old latest-wins
  datagrams may be dropped.
- Test remote close, local close, endpoint teardown, and certificate-hash
  mismatch; verify idempotence and no leaked tasks or open UDP sockets.
- Build checks cover default protocol-only/wasm without Quinn/wtransport/Tokio,
  native `quic`, native `web-transport`, and both native features together.

### Real-browser interoperability tests

- In a CI browser with WebTransport/HTTP/3 support, load the test page in a
  secure context, pin the ephemeral certificate hash, and complete Hello/Welcome.
  Verify wrong hashes, wrong Origin, and unsupported/insecure contexts fail
  without creating a session.
- Join the **same session** from a native QUIC client and a browser client;
  verify identical Hello/Welcome admission, reliable keyframes/events, input
  handling, and snapshot deltas. Exercise loss, reordering, stale baselines,
  duplicate input, and sequence gaps at session level rather than expecting
  transport retransmission.
- Throttle or delay browser stream/datagram writers and verify non-blocking
  simulation, bounded queues, reliable ordering, and latest-wins datagram
  dropping. Verify `requireUnreliable` prevents an HTTP/2 fallback.
- Close and reconnect the browser repeatedly; verify no duplicate control
  stream, stale session routing, leaked readers/writers, or post-close sends.

## Sources

- `docs/adr/0009-networking.md` D1/D2/D4/D5/D6.
- `docs/research/quic-transport.md` sections 4-8 (shared handshake, framing,
  limits, façade, and test model).
- `crates/stellar-net/src/protocol.rs` and `transport.rs` (current wire API).
- `~/src/tanks/crates/tanks_server/src/webtransport.rs` and its `Cargo.toml`
  (existing `wtransport` 0.7 server/certificate-pinning pattern).
- `wtransport` 0.7.2 documentation and crate manifest: `Endpoint`,
  `ServerConfigBuilder`, `ClientConfigBuilder`, `Identity`, `Connection`,
  `SendStream`/`RecvStream`, and `SendDatagramError`
  (`https://docs.rs/wtransport/0.7.2/wtransport/`).
- RFC 9114 sections 3.1.2, 4.1, and 6 (`h3` ALPN and HTTP/3 stream mapping)
  (`https://www.rfc-editor.org/rfc/rfc9114.html`).
- WebTransport over HTTP/3 draft sections 2.1.2 and 3.2 (capsule fallback and
  extended CONNECT/Origin) (`https://ietf-wg-webtrans.github.io/draft-ietf-webtrans-http3/`).
- MDN `WebTransport()` and `WebTransportDatagramDuplexStream` documentation
  (`serverCertificateHashes`, `requireUnreliable`, datagram boundaries, and
  backpressure properties)
  (`https://developer.mozilla.org/en-US/docs/Web/API/WebTransport/WebTransport`,
  `https://developer.mozilla.org/en-US/docs/Web/API/WebTransportDatagramDuplexStream`).
