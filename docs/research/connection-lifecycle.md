# Connection lifecycle

Status: research specification; no implementation. This note defines the
per-connection state machine for Stellar networking. The current `stellar-net`
code contains protocol codecs, quantization, and a perfect in-memory loopback;
QUIC and WebTransport adapters are not yet implemented. The current wire API in
`crates/stellar-net/src/protocol.rs` is authoritative. Names proposed only in
ADR-0016 (for example `JoinSession`, `Reject`, `StateFrame`, and `SaveTransfer`)
must not be treated as already available wire messages.

## 1. Scope and connection epochs

A connection epoch is one transport attempt and at most one Stellar session.
Native QUIC and browser WebTransport use the same application lifecycle; only
transport establishment, close notification, and error representation differ.
A reconnect starts a new epoch and a fresh Hello/Welcome handshake. It does not
silently resume the old transport, slot, or session ownership. The target
session-manager policy permits a slot resume only with an opaque, single-use
credential within a 15 s grace period; current `stellar/1` has no such field or
join/resume message, so until a versioned extension exists reconnect is a fresh
join after the old slot is released.

The state machine is per endpoint (client or server), so readiness can briefly
differ between the two sides during the Welcome exchange.

## 2. States

| State | Meaning | Session routing / client input |
|---|---|---|
| `Disconnected` | Initial state; no transport or connection epoch resources. | Disabled |
| `Connecting` | Native QUIC connect/TLS is in progress, or browser WebTransport/HTTP/3 setup is in progress. | Disabled |
| `TransportEstablished` | QUIC/TLS or WebTransport is ready, but Stellar has not validated Hello/Welcome. A QUIC connection alone is not a Stellar session. | Disabled |
| `Handshaking` | The single application bidirectional control stream exists and Hello/Welcome validation is in progress. Client has sent Hello and awaits Welcome; server awaits and validates Hello. | Disabled |
| `Established` | Server has validated Hello and sent/flushed Welcome; client has received and validated the expected Welcome. Session/slot state is available as applicable. | Transport/session routing enabled, subject to validation and backpressure; initial rendering may await the required full-state transfer |
| `Closing` | A terminal cause was observed or requested. New session traffic is stopped; the reliable stream may be finished where possible and the transport is closed with a bounded wait. | Disabled |
| `Closed` | Terminal state for this epoch. The first terminal cause and cleanup diagnostics are retained. | Disabled; sends return `Closed` |

The state names map to `docs/research/session-manager.md` as follows:
`TransportEstablished` is its `TransportOpen`; `Handshaking` contains its
`HelloValidated` and (target admission only) `JoinReserved`; `Established` is
its `Attached`. `HelloValidated` means protocol/content checks passed but no
slot is allocated. `JoinReserved` is an atomic reservation in progress, not a
routing state. The target `JoinSession` step is not present in current v1 and
requires the versioned protocol change described there.

`Closed` does not transition back to `Disconnected` on the same object. A
reconnect constructs a new epoch/state machine and increments the connection
epoch identifier. This prevents late events from an old socket or task from
closing or mutating a replacement connection.

## 3. Transitions

| Event | From | Action | To |
|---|---|---|---|
| `connect()` | `Disconnected` | Start the native or browser transport attempt and its connect deadline. | `Connecting` |
| `transport_ready` | `Connecting` | Native QUIC/TLS completed, or WebTransport `ready`/HTTP/3 session acceptance completed. | `TransportEstablished` |
| `control_stream_ready` | `TransportEstablished` | Client opens the one application bidirectional stream and writes Hello; server accepts the stream and waits for the first complete message. | `Handshaking` |
| `welcome_validated` | `Handshaking` (client) | Validate that the first expected server message is `Welcome`; record session/slot/focus/step. | `Established` |
| `welcome_sent` | `Handshaking` (server) | After valid Hello/version/digest, target join validation/atomic slot reservation, and session assignment, write and flush `Welcome`. | `Established` |
| transport error or connect timeout | `Connecting` | Abort the attempt; no Hello or session exists. | `Closing` -> `Closed` |
| transport error | `TransportEstablished`, `Handshaking`, `Established` | Stop I/O and release resources. | `Closing` -> `Closed` |
| local close | Any active state | Make close idempotent, stop new session messages, and begin bounded shutdown. | `Closing` -> `Closed` |
| handshake refusal/protocol error | `Handshaking` | Send `ReliableEvent::Fatal` when possible, finish the stream where possible, and close with a nonzero application error where the adapter supports it. | `Closing` -> `Closed` |
| handshake timeout | `Handshaking` | Abort before Welcome acceptance/routing. | `Closing` -> `Closed` |
| idle timeout | Any transport-active state | Close the transport; keep-alive may prevent this while the transport is healthy. | `Closing` -> `Closed` |
| `ReliableEvent::Fatal` | `Handshaking`, `Established` | Treat as terminal; do not continue as an established session. | `Closing` -> `Closed` |
| `ReliableEvent::SessionEnd` | `Established` | Begin graceful session termination. | `Closing` -> `Closed` |
| reliable-stream protocol error | `Handshaking`, `Established` | Malformed/oversized/wrong-version reliable frames are fatal to the control session. | `Closing` -> `Closed` |
| graceful peer close or shutdown deadline | `Closing` | Complete the close exactly once and release endpoint/task/stream resources. | `Closed` |

The first terminal cause is retained. A later remote close or close-timeout
diagnostic must not overwrite the original reason. `Notice` is nonterminal and
leaves `Established` unchanged.

### Handshake role rules

**Client**

1. Enter `TransportEstablished` only after QUIC/TLS or WebTransport readiness.
2. Open exactly one application bidirectional stream and write a complete
   `StreamMessage::Hello` before waiting for the server to accept it.
3. Enter `Handshaking`; await the expected first server message. `Welcome`
   establishes the session. `Fatal` is refusal. Any other message, malformed
   frame, duplicate Welcome, or wrong frame version is a protocol error.
4. Send no `InputFrame` before validating Welcome.

**Server**

1. Enter `TransportEstablished` after accepting the native connection or
   WebTransport session, then enter `Handshaking` for its control stream.
2. Require the first complete reliable message to be `Hello`; validate its
   protocol version and exact expected `content_digest`.
3. Wrong first message, duplicate Hello, malformed frame, version mismatch, or
   digest mismatch is a refusal: send Fatal when possible, do not send Welcome,
   and close without session routing.
4. On success, assign the session/slot, send and flush Welcome, then enter
   `Established` and enable routing. The client may still be in `Handshaking`;
   it must drop/count datagrams received before it validates Welcome.

For current v1, Hello/Welcome is the available admission exchange. The
session-manager target sequence additionally requires `JoinSession`, atomic
`JoinReserved` allocation, and initial `SystemSpec`/`SaveTransfer`; those are
proposed messages, not behavior to implement under `stellar/1`.

The current `Welcome` has no `content_digest` field. Thus the client can rely on
the ordered connection to know that the server accepted its Hello, but cannot
independently compare a Welcome digest. Adding bidirectional digest validation
requires a protocol-version/ALPN change, not a silent extension of `stellar/1`.

## 4. Errors and timeout paths

Initial timing values are local tuning, not wire constants. Use an injected
monotonic clock in tests.

| Timer / condition | Initial value and scope | Expiry or error behavior |
|---|---|---|
| `connect_timeout` | Proposed 10 s; from `Connecting` until transport readiness. | Enter `Closing` with `ConnectFailed`; no application handshake or session. |
| `handshake_timeout` | Existing research value: 10 s; starts at `TransportEstablished` and ends at client Welcome validation or server Welcome send. | Enter `Closing` with `HandshakeTimeout`; never become `Established`. This also covers a peer that opens a stream but never completes Hello. |
| `idle_timeout` | Existing research value: 30 s; transport-level idle timeout in all transport-active states. | Enter `Closing` with `IdleTimeout`. Native and WebTransport keep-alive starts at 5 s and is shorter than the idle timeout. |
| `close_timeout` | Session-manager initial policy: 2 s; bounded graceful wait in `Closing`. | Force transport/task cleanup and enter `Closed`; never leave a half-open epoch. |

A snapshot gap, delta-baseline mismatch, or severe interpolation skew is not by
itself an idle timeout. Keep the connection `Established`; use the existing
loss/skew handling and, when the proposed resync protocol is implemented, a
separate session recovery state and deadline. Do not confuse transport keep-alive
with application snapshots: a paused server or a healthy connection with no
snapshots must not be closed merely because wall time passed.

### Error classification

| Condition | Lifecycle result |
|---|---|
| DNS/endpoint/connect failure, TLS/certificate/pin failure, native ALPN mismatch | `Connecting` -> `Closing` -> `Closed`; no Hello/session. |
| WebTransport HTTP/3 failure, rejected path/Origin, insecure/unsupported context, or missing required unreliable transport | `Connecting` -> `Closing` -> `Closed`; no session. |
| Stream open/write/read failure after transport readiness | `TransportEstablished`/`Handshaking`/`Established` -> `Closing` -> `Closed`. |
| Wrong first message, duplicate Hello, malformed reliable frame, wrong reliable version, or Hello/digest mismatch | Refuse/close from `Handshaking`; send Fatal when possible; no Welcome or routing. |
| Unexpected/duplicate Welcome or other invalid first server message | Client enters `Closing` with a protocol error; never `Established`. |
| Malformed, unknown-tag, oversized, wrong-version, or wrong-direction datagram | Drop and count; if already `Established`, remain established and do not destroy the reliable control stream. Before readiness, apply the handshake gate instead. |
| Datagram size exceeds 1150-byte application budget or current dynamic limit; `None`, `TooLarge`, unsupported, or disabled datagrams | Drop/count; never fragment or silently move the message to the reliable stream. Pre-ready datagrams remain subject to the handshake gate. |
| `ConnectionLost`, `NotConnected`, or equivalent transport close | Enter `Closing` and then `Closed`; not a recoverable datagram drop. |
| Reliable `Fatal` | Terminal refusal/failure; close. |
| Reliable `SessionEnd` | Graceful terminal close with a session-end reason. |
| Persistent reliable-send backpressure | Stop enqueueing, keep simulation non-blocking, and close after the bounded wait rather than silently dropping reliable messages. |
| Lost/reordered/stale snapshots or input datagrams | Remain `Established`; apply sequence/baseline/interest/recovery rules at session layer. |

### Disconnect and slot release

Connection closure and slot release are distinct. On close, idle expiry, or
fatal protocol failure, the server ignores unknown/stale epochs and performs
exactly one manager transition. Pending `TransportEstablished`, `Handshaking`,
or reservation state is removed immediately. For an attached epoch, routing
stops, pending input is cleared, owned external acceleration is cleared at the
next simulation boundary, and the slot becomes `Disconnected` for the initial
15 s reconnect grace period; the authoritative world is not reset. A graceful
leave/session retirement releases or retires the slot according to the
session-manager policy. Repeated close events are idempotent.

A resume within grace requires the target opaque, single-use capability bound
to `(session_id, slot_id)` and atomically rebinds the slot to the new epoch.
Without that versioned credential, the slot must become `Free` before a fresh
join; a session code or requested slot is not proof of ownership.

Public session sends are allowed only in `Established`. Before that, they return
`NoPeer` (or the adapter's equivalent not-ready error); Hello/Welcome are
internal handshake messages and are exempt. After local or remote close, sends
return `Closed`. `Ok` from a reliable send means queued for the network task,
not peer delivery acknowledgement.

## 5. Transport parity and ordering invariants

- Native QUIC uses ALPN `stellar/1`; WebTransport uses HTTP/3 ALPN `h3` and may
  negotiate the Stellar application protocol separately. Neither difference
  changes Hello/Welcome lifecycle rules.
- Both adapters use one reliable ordered application stream and lossy,
  unordered datagrams. There is no cross-channel ordering guarantee.
- Server routing never infers readiness from datagram arrival. Pre-ready
  datagrams are dropped/counted or held in a small bounded pre-handshake queue,
  never associated with a session before slot assignment.
- Local close, remote close, refusal, timeout, and endpoint teardown are
  idempotent. Cleanup must leave no running tasks, open streams, or UDP sockets
  belonging to the old epoch.
- A fresh epoch must ignore late events from the previous epoch. Reconnect does
  not inherit interpolation buffers, input cursors, or slot ownership implicitly;
  any explicit resume rebinds a slot only through the credentialed manager path.

## 6. Required tests

These are acceptance tests for the state machine and its adapters. Pure
state-machine tests use scripted events and a fake clock; integration tests use
loopback QUIC/WebTransport rather than real sleeps.

| Test | Setup and action | Required assertion |
|---|---|---|
| `happy_path_client_server` | Complete transport, Hello, and Welcome on both adapters. | Exact `Disconnected` -> `Connecting` -> `TransportEstablished` -> `Handshaking` -> `Established` path; input/routing disabled before the relevant Welcome point. |
| `connect_failure_and_timeout` | Inject connect error, then advance fake clock to the connect deadline. | Both paths reach `Closed` with a connect failure; no Hello, Welcome, session, or input routing. |
| `handshake_timeout_boundary` | Keep Hello/Welcome incomplete; test just before and at 10 s. | Just before deadline remains `Handshaking`; at deadline enters `Closing` then `Closed`, with no session. |
| `idle_timeout_and_keepalive` | Exercise 5 s keep-alive, 30 s idle expiry, pause, and snapshot loss independently. | Healthy keep-alive prevents idle close; actual idle expiry closes; pause/snapshot loss alone does not masquerade as idle timeout. |
| `handshake_refusals` | Cover ALPN mismatch, wrong certificate/pin, wrong path/Origin, wrong first message, duplicate Hello, malformed frame, frame/Hello version mismatch, and digest mismatch. | Fatal/close where possible; no Welcome, session routing, or pre-Welcome input on either adapter. |
| `invalid_welcome` | Send an unexpected first server message, duplicate Welcome, or wrong reliable version. | Client never enters `Established`; enters `Closing`/`Closed` with a protocol/refusal reason. |
| `close_from_every_state` | Request close in every active state and repeat close. | One terminal transition, idempotent cleanup, subsequent sends `Closed`, and no leaked resources. |
| `close_timeout` | Keep a peer unresponsive during `Closing` and advance past the shutdown deadline. | Forced `Closed`, retained original cause, and complete task/socket cleanup. |
| `handshake_reservation_cleanup` | Fail or time out during `HelloValidated`/`JoinReserved`. | Pending state and reservations are removed exactly once; no slot or route leaks. |
| `slot_grace_and_resume` | Close an attached epoch, then try valid, expired, invalid, and concurrent resumes. | Slot is held for 15 s; only a valid single-use credential wins and rebinds one new epoch; current v1 has no credential path. |
| `initial_state_ordering` | Exercise the target Welcome -> SystemSpec -> SaveTransfer sequence and stale snapshots. | No routing/render of partial initial state; stale datagrams are dropped. Current v1 must not claim unsupported messages. |
| `established_fatal_and_session_end` | Deliver `Fatal`, `SessionEnd`, and nonterminal `Notice` in separate cases. | Fatal/SessionEnd close; Notice leaves `Established` unchanged. |
| `datagram_errors_are_nonfatal` | Inject malformed tags, wrong versions, oversize messages, wrong direction, unsupported/disabled datagrams, loss, duplication, and reordering. | Drop/count without closing control; no fragmentation or automatic reliable fallback; valid reliable traffic still works. |
| `reliable_errors_are_fatal` | Inject malformed, oversized, and wrong-version reliable frames after establishment. | Enter `Closing`/`Closed`; no continued session routing. |
| `transport_close_errors` | Inject remote close, `ConnectionLost`, and `NotConnected`. | Terminal close exactly once; not treated as ordinary datagram loss. |
| `backpressure_is_bounded` | Exceed reliable queue limits and datagram queue limits while checking simulation progress. | Reliable messages are not silently dropped; connection closes after bounded wait if necessary; simulation remains non-blocking. |
| `resync_is_not_transport_loss` | Exercise severe skew, stale baselines, and the proposed full-state recovery flow. | Connection remains `Established` unless a separate terminal policy fires; recovery uses a new epoch or explicit resync state and never mixes old/new buffers. |
| `reconnect_new_epoch` | Close/reconnect repeatedly on native QUIC and WebTransport. | Fresh Hello/Welcome and epoch; late old-socket events cannot close or mutate the new connection; no stale routing/ownership. |
| `adapter_parity` | Run the same handshake, refusal, timeout, close, and datagram-error cases over QUIC and WebTransport. | Same application states and gating despite different TLS ALPN and close APIs. |

## Sources

- `docs/research/session-manager.md` §§1–7 (connection/slot states, admission,
  10/30/5/15/2-second policies, epoch and resume tests).
- `docs/research/quic-transport.md` §§3–8 (handshake, idle/keep-alive, send and
  close behavior, transport tests).
- `docs/research/web-transport.md` §§3–8 (browser readiness, Origin/path,
  Hello/Welcome, close behavior, parity tests).
- `docs/research/tls-handshake.md` §§3–6 (authentication/version/digest gates
  and current Welcome limitation).
- `docs/research/flow-control.md` §§2–5 (idle/keep-alive values, backpressure,
  datagram errors, and fault-injection tests).
- `docs/research/loss-recovery.md` and `docs/research/backpressure.md`
  (current-v1 recovery limits, keyframe recovery, and queue behavior).
- `docs/research/client-interpolation.md` §5 and
  `docs/research/server-saves.md` §4 (skew/resync is separate from transport
  loss).
- `docs/research/metrics.md` §§0,3,6 (connection epochs and recovery metrics).
- `crates/stellar-net/src/protocol.rs` and `transport.rs` (current wire types,
  `TransportError`, and loopback behavior).
- `docs/adr/0009-networking.md` and `docs/adr/0016-net-protocol.md` (proposed
  transport/protocol context; reconcile proposed names with current code).
