# Keep-alive and idle timeout handling

Status: research specification; no implementation. This note defines the
transport-liveness policy for native QUIC and WebTransport connections. It
complements `docs/research/connection-lifecycle.md`; the current `stellar-net`
code still has only the in-memory loopback transport. The values below are
local tuning defaults, not `stellar/1` wire constants.

## 1. Policy

| Setting | Initial value | Scope |
|---|---:|---|
| Configured QUIC idle timeout | 30 s | Advertised by each native QUIC endpoint and by the WebTransport server/native test client. |
| QUIC keep-alive interval | 5 s | Transport-generated keep-alive while a connection is active. |
| Connect timeout | 10 s | Independent application deadline from `Connecting` to transport readiness. |
| Handshake timeout | 10 s | Independent deadline from transport readiness to Welcome validation/send. |
| Close timeout | 2 s | Bounded shutdown wait in `Closing`. |

Keep-alive is QUIC/HTTP/3 transport activity, normally PING frames and their
acknowledgments. It is **not** a Stellar message, snapshot, input frame,
application heartbeat, or reason to bypass Hello/Welcome. No new wire message,
ALPN, or protocol version is introduced.

A healthy but quiet connection must remain open without gameplay input or
snapshots. Conversely, keep-alive proves only transport packet exchange; it
does not prove that the session, stream, or simulation is healthy.

## 2. Effective idle timeout

Do not implement a second Stellar timer that closes a connection exactly 30 s
after the last application message. QUIC owns the idle timer and its
negotiated behavior:

1. Each endpoint restarts its idle timer when it successfully processes a
   packet from its peer; RFC 9000 also defines the related restart behavior
   for sending an ack-eliciting packet.
2. The effective advertised value is the minimum of the nonzero
   `max_idle_timeout` values advertised by the two endpoints. If only one
   endpoint advertises a nonzero value, that value is used. If both omit the
   parameter or advertise zero, idle timeout is disabled.
3. An endpoint increases the effective idle period to at least three times
   its current probe timeout (PTO), as required by RFC 9000 section 10.1.
   Thus 30 s is the configured advertised value, not a guaranteed exact
   wall-clock close time.
4. A peer can advertise a shorter timeout. A fixed local 5 s keep-alive cannot
   guarantee liveness against every possible peer policy; in that case the
   transport may close idle, and the adapter must handle that close cleanly.
   Deployments requiring a particular liveness guarantee must choose
   compatible values on both ends.

For Stellar's default configuration, keep-alive is strictly less than half of
the configured idle timeout (5 s < 15 s). Validate this local tuning invariant
before constructing an endpoint. A nonzero keep-alive with idle timeout
disabled is invalid; disabling keep-alive is permitted only as an explicit
opt-out or fault-injection configuration, not as the default.

## 3. Native QUIC adapter

- Set `TransportConfig::max_idle_timeout` to 30 s and
  `TransportConfig::keep_alive_interval` to 5 s on **both** client and server
  configurations. Quinn owns PING scheduling and idle-timeout detection; the
  adapter must not add a competing application timer or synthesize Stellar
  keep-alive traffic.
- Keep-alive remains available in `TransportEstablished`, `Handshaking`, and
  `Established`, including periods with no application messages. Ordinary
  QUIC packets, not just Stellar snapshots/input, participate in idle
  detection.
- An observed QUIC idle-timeout error is a terminal transport event. Record
  `IdleTimeout` (or the adapter's equivalent reason), stop session routing,
  enter `Closing`, and then `Closed` with complete epoch cleanup. Before
  Welcome there is no session to route; after establishment the server follows
  the normal disconnect/slot-grace policy.
- The first terminal cause wins. A local close, connect/handshake timeout,
  protocol error, or transport error that happens first must not be overwritten
  by a later idle-close report. Repeated close/idle events are idempotent.
- Keep-alive must not resurrect a `Closing`/`Closed` epoch or extend the 2 s
  close timeout. Once closing, bounded cleanup is governed by `close_timeout`.
- A reconnect creates a new epoch and new transport timers. Late keep-alive,
  idle, or close events from the old epoch must be ignored.

## 4. WebTransport adapter

WebTransport uses QUIC over HTTP/3, so the same negotiated idle-timeout rules
apply. The adapter boundaries differ:

- **Native `wtransport` server:** configure `ServerConfig::max_idle_timeout`
  to 30 s and `ServerConfig::keep_alive_interval` to 5 s, including when a
  custom `QuicTransportConfig` is used. Verify that the underlying QUIC
  transport receives these settings rather than assuming the HTTP/3 layer
  inherits unrelated defaults.
- **Native `wtransport` test client:** configure the equivalent client-side
  idle and keep-alive values too. A server setting alone does not describe an
  arbitrary peer's advertised timeout.
- **Browser WebTransport:** the W3C API does not expose QUIC's
  `max_idle_timeout`, keep-alive interval, or raw PING frames. The browser's
  QUIC/HTTP/3 stack owns that behavior. The server still keeps its side alive
  with the native 5 s setting; JavaScript/wasm must not send a Stellar heartbeat
  or attempt to manipulate QUIC transport parameters.
- Observe `transport.closed` and stream/datagram promise failures as terminal
  events. A fulfilled `closed` promise is still a close, not session success.
  Map an identifiable idle failure to `IdleTimeout`; if the browser exposes
  only a generic close, preserve that terminal transport reason rather than
  inventing a precise timeout diagnosis. The session lifecycle and cleanup are
  the same either way.
- A browser may close earlier because of its own effective timeout or a
  middlebox. Handle it as a terminal close and reconnect as a fresh epoch; do
  not keep retrying inside the old epoch or treat application silence as the
  cause.

WebTransport readiness, `requireUnreliable: true`, HTTP/3 ALPN `h3`, Origin,
and path validation remain unchanged. Keep-alive is not a fallback to HTTP/2
or capsule transport.

## 5. State and error interaction

| Lifecycle state | Timer/error rule |
|---|---|
| `Connecting` | The 10 s connect deadline remains authoritative. QUIC may report idle expiry earlier; the first terminal event is retained and no Hello/session is created. |
| `TransportEstablished`, `Handshaking` | Keep-alive can prevent transport idle expiry, but cannot postpone the 10 s Hello/Welcome handshake deadline. |
| `Established` | A healthy quiet connection stays established while transport keep-alive works. An actual transport idle close enters `Closing` with `IdleTimeout`. |
| `Closing` | Retain the first cause and finish within the 2 s close timeout; keep-alive does not extend shutdown. |
| `Closed` | No keep-alive or idle timer may affect a replacement epoch; later events are ignored. |

A paused server, absent input, lost snapshots, a delta-baseline mismatch,
severe interpolation skew, or a resync is not by itself an idle timeout. Those
conditions retain their session-level loss/recovery behavior. An application
heartbeat may be designed separately later, but it must not be conflated with
QUIC keep-alive or added silently to `stellar/1`.

## 6. Required tests

Use an injected monotonic clock and scripted transport events for state-machine
tests. Loopback QUIC/WebTransport tests should use shortened durations with
margin and a controllable fault injector, not real sleeps. Where the negotiated
effective timeout includes a PTO floor, tests must use that effective value,
not assume an exact 30 s deadline.

| Test | Setup and action | Required assertion |
|---|---|---|
| `default_keepalive_configuration` | Inspect native QUIC client/server and WebTransport server/native-client configuration. | Idle timeout is 30 s and keep-alive is 5 s; keep-alive is below half the configured idle value; native ALPN and WebTransport `h3` remain unchanged. |
| `invalid_local_tuning` | Try keep-alive greater than or equal to half the configured idle timeout, zero/negative values, and keep-alive with idle disabled. | Configuration is rejected or the unsupported keep-alive is explicitly disabled without panic; the default is never silently weakened. |
| `effective_idle_timeout_negotiation` | Script peer advertisements of 30/30 s, 30/10 s, zero/30 s, and zero/zero, plus a PTO floor. | The minimum nonzero value and PTO floor are applied; both-zero disables idle timeout; no Stellar timer closes earlier than the effective transport deadline. |
| `quiet_connection_stays_alive` | Establish each native adapter, then produce no Stellar input, snapshots, or reliable messages beyond several idle intervals with keep-alive enabled. | The connection remains `Established`; transport keep-alive, not fabricated application traffic, prevents idle closure. Explicit close still cleans up. |
| `idle_expiry_without_keepalive` | Disable keep-alive and suppress transport traffic; advance to just before and then past the negotiated idle deadline. | Before expiry the state is unchanged; at expiry the transport reports idle close, the epoch enters `Closing` then `Closed`, and routing/session cleanup occurs exactly once. |
| `keepalive_does_not_mask_handshake_timeout` | Keep the transport healthy with keep-alive but leave Hello/Welcome incomplete; advance past 10 s. | `HandshakeTimeout` closes the epoch and no Welcome/session/routing is accepted, despite transport liveness. |
| `first_terminal_cause_wins` | Race idle expiry with local close, connect/handshake timeout, and a transport error; repeat late idle events. | Only the first cause is retained; duplicate events do not change state or allocate/release resources twice. |
| `closing_ignores_keepalive` | Enter `Closing` with an unresponsive peer and continuing keep-alive; advance past 2 s. | Forced `Closed` occurs at the close deadline, the original cause remains, and no task/socket/stream remains. |
| `application_silence_is_not_idle` | Pause the server, drop snapshots, and inject stale baselines/skew while transport keep-alive remains healthy. | The connection remains `Established`; session recovery rules run without a transport idle error. With keep-alive disabled, only actual transport inactivity triggers idle expiry. |
| `peer_shorter_idle_timeout` | Configure a peer with a shorter advertised idle timeout than the local 30 s default. | The shorter effective value is respected; an idle close is handled as a terminal event rather than being hidden by the local setting. |
| `webtransport_close_events` | Mock browser `transport.closed` fulfillment/rejection and stream/datagram failures, including identifiable and generic idle failures. | Each case closes exactly once with the appropriate known or generic terminal reason; no browser-side raw QUIC/keep-alive API is required. |
| `reconnect_resets_timers` | Close/reconnect native QUIC and WebTransport epochs while old keep-alive/idle events are delivered late. | Fresh Hello/Welcome and timers are used; old events cannot close or mutate the new epoch and no resources leak. |
| `adapter_parity` | Run configuration, quiet-connection, idle-expiry, handshake-timeout, close, and reconnect cases over QUIC and WebTransport. | Application states, gating, first-cause behavior, and cleanup match despite different close APIs. |

A real-browser soak should additionally exercise a quiet established connection
with the production 30/5 s server policy and repeated close/reconnect. It must
accept an earlier browser-stack terminal close as a valid result to test, while
asserting that the adapter performs no fabricated application heartbeat and
cleans up the epoch correctly.

## Sources

- RFC 9000, sections 10.1, 10.1.1, 10.1.2, 18.2, and 19.2:
  <https://www.rfc-editor.org/rfc/rfc9000>
- RFC 9114 (HTTP/3 over QUIC): <https://www.rfc-editor.org/rfc/rfc9114>
- MDN WebTransport API, including `WebTransport.closed`:
  <https://developer.mozilla.org/en-US/docs/Web/API/WebTransport_API>
- `docs/research/connection-lifecycle.md` sections 3–5.
- `docs/research/quic-transport.md` sections 6–8.
- `docs/research/web-transport.md` sections 3–8.
- `docs/research/flow-control.md` sections 2 and 5.
- `docs/research/session-manager.md` sections 4–5.
