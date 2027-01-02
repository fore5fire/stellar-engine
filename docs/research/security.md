# Networking security requirements

Status: research specification; no implementation. This note defines the
security controls required for Stellar's dedicated-server networking. It
complements `tls-handshake.md`, `quic-transport.md`, `server-authority.md`, and
`session-manager.md`. The current `stellar/1` wire types in
`crates/stellar-net/src/protocol.rs` remain the source of truth for the wire
API; proposed protocol extensions are not silently part of `stellar/1`.

## 1. Scope and trust model

Native QUIC and browser WebTransport connections feed the same dedicated,
server-authoritative session manager. Every client, including a native client
and a browser, is untrusted until the required authentication and admission
checks succeed. Transport tasks must never mutate the authoritative world or
advance the simulation.

Three properties are distinct and all are required where applicable:

1. **Transport authentication** establishes the server's identity and protects
   traffic in transit.
2. **Application admission** validates the Stellar protocol, content
   compatibility, session state, and connection epoch.
3. **Authorization** decides whether a particular connection may perform a
   particular action on a particular slot or body.

A QUIC connection, a matching ALPN, a matching `content_digest`, a session
code, or a `slot_id` is not by itself user authentication or authorization.
The server remains the sole authority for physics, clocks, slots, saves, and
gameplay commands.

## 2. Authentication

### 2.1 Transport and server identity

- Use TLS 1.3 only. Reject older TLS versions and do not use 0-RTT for Hello,
  session setup, or input; complete the initial handshake in 1-RTT.
- Production clients must verify the certificate chain, hostname/SAN, and
  validity period using normal PKI. An explicitly provisioned certificate pin
  is an alternative only with a tested rotation and revocation process.
- Development self-signed certificates and explicit development verifiers are
  restricted to development/LAN use. An accept-all verifier must never be used
  in a shipping configuration. A WebTransport leaf-certificate hash must be
  provisioned through a trusted channel, not fetched from the endpoint whose
  identity it is meant to establish.
- Native QUIC offers exactly the current `stellar/1` ALPN and fails on a
  mismatch. WebTransport uses HTTP/3 `h3` and must enforce the expected
  Stellar application protocol/version and endpoint path as described in
  `tls-handshake.md`. ALPN/version negotiation does not replace application
  admission checks.
- Browser WebTransport sessions must additionally enforce the expected Origin
  and any required user authorization. Origin checking is a browser security
  boundary, not a substitute for session authorization.

### 2.2 Application admission

- The first complete reliable message must be a valid `Hello`. The server
  checks `protocol_version` and compares the 32-byte `content_digest` with the
  expected session/configuration digest. Wrong first message, duplicate
  Hello, malformed framing, version mismatch, or digest mismatch is a refusal;
  send `Fatal` when possible and close without `Welcome` or session routing.
- The client sends no input before `Welcome`. Both peers validate the expected
  ordered `Welcome` before marking the session ready. The initial handshake
  has a 10-second timeout. Datagram arrival must never infer readiness.
- `content_digest` is a compatibility/drift guard, not a secret, signature, or
  proof of server identity. `build_info` is diagnostic only and must be bounded
  and ignored for authentication.
- The current `stellar/1` `Welcome` has no digest field, and the server does not
  authenticate clients with TLS client certificates. Consequently, current
  `stellar/1` does **not** provide bidirectional content-digest verification or
  user/account authentication. A future Welcome digest requires a new protocol
  version and ALPN/application-version change.

### 2.3 Production user/session credentials

Before public multiplayer exposure, add an explicit, versioned user/session
authentication design (for example, an opaque cryptographically random token
or a secure account-session flow). Requirements for any such credential are:

- bind it to the intended session and, where applicable, slot and connection
  epoch; enforce expiry, revocation, and single-use semantics for resume
  capabilities;
- transport it only over the authenticated TLS channel, never in logs, URLs,
  build metadata, or unauthenticated certificate-provisioning channels;
- retain only a suitable hash of a resume token and use constant-time or
  otherwise non-leaking verification where practical;
- invalidate old epochs and prevent replay, concurrent resume, or cross-session
  use.

The current wire API has no `JoinSession`, resume credential, or token field.
Do not overload `build_info`, a session code, or a slot ID as a credential;
adding these requires the corresponding versioned protocol change. Until then,
treat exposed deployments as trusted/development-only rather than claiming
production user authentication.

## 3. Authorization

- Maintain an internal connection identity of `(session_id, connection_epoch)`;
  change the epoch for every new transport, including reconnect. Only the
  attached epoch may route input, snapshots, or lifecycle commands.
- A slot and its focus/body binding are allocated by the server. A requested
  slot, body ID, session code, or client-supplied owner claim never grants
  ownership. Recheck ownership for every input and command, not only at join.
- Enforce message direction and session state at the adapter/session boundary:
  clients may send `Hello` and `InputFrame`; servers may send `Welcome`,
  keyframes, events, and `SnapshotDelta`. Reject messages from the wrong
  direction even if their codec decoding succeeds.
- A client may control only its owned ships. It may not select another slot,
  another connection's input stream, arbitrary body state, simulation warp,
  authoritative time, saves, or world mutations. The server controls step
  advancement and all gameplay consequences.
- Privileged session creation, retirement, save operations, and administration
  require explicit server-side authorization; they must not be exposed as
  unauthenticated client commands.
- Reconnect/resume authorization must use the future credential described
  above. A new epoch starts with fresh input sequence and edge-counter
  baselines; old-epoch messages cannot modify a newer owner or release its
  slot.

## 4. Input validation

Validation occurs at decoding, before session routing, and again before any
authoritative mutation. Rejection must not panic, partially allocate a slot, or
mutate the world.

### 4.1 Framing and codec

- Reliable stream body length must not exceed `MAX_FRAME_LEN` (currently 1 MiB;
  the encoded frame adds its four-byte prefix). Inspect the length prefix before
  allocating based on it, cap partial-frame buffering, and handle partial and
  coalesced frames exactly.
- Apply the 1150-byte application datagram budget, including tag, version, and
  body, and check the current transport's maximum datagram size before sending.
  Never fragment a datagram or move an oversized input to the reliable stream.
- Require exact tags and protocol versions. Reject trailing bytes and malformed
  postcard data. Unknown/malformed datagrams are dropped and counted without
  destroying the reliable control stream; malformed reliable frames follow the
  fatal protocol-error policy.
- Bound strings, vectors, body counts, payload lengths, and decoded allocations
  independently of the outer frame limit. Validate quantized snapshot count and
  payload consistency before decoding.

### 4.2 Semantic validation

For every client `InputFrame`, the server must enforce:

- an attached, authorized connection and valid message direction;
- a strictly newer, non-wrapping sequence number, or an explicitly tested
  equivalent deduplication policy. Older or duplicate frames must not roll back
  pending levels or fire an edge again;
- `target_step` within the server-authorized step window and
  `last_applied_step` within known, server-accepted snapshot history. The client
  must not choose an arbitrary server clock or delta baseline;
- a bounded number of inputs, no ambiguous duplicate body entries, and a body
  that exists, is a ship, and is owned by this connection;
- finite thrust components and magnitude no greater than the server's configured
  maximum. Reject NaN, infinities, and out-of-range values;
- monotonic edge counters with checked arithmetic. Each counter advance is
  consumed exactly once at a deterministic step boundary, and overflow is
  rejected rather than wrapped.

`applied_seq` changes only when a server step actually integrates the input,
never merely because a datagram arrived. Wire snapshots and deltas are
render-only: decode failures or stale baselines are handled safely, and decoded
snapshot state is never fed back into physics or saves. Apply the same
malformed/stale-message robustness checks to client-side handling of server
messages.

## 5. Abuse resistance and operational security

- Set global, per-session, per-connection, and per-address handshake/message
  limits before public exposure. Use the documented configurable session and
  slot ceilings, atomic slot reservation, and cleanup on every failure path.
  Per-address limits supplement, rather than replace, authentication.
- Apply the 10-second initial handshake timeout, 30-second idle timeout,
  5-second keep-alive, and bounded close drain. Expire incomplete handshakes
  and remove pending reservations; repeated close/timeout events are idempotent.
- Rate-limit unauthenticated handshakes, reliable frames, datagrams, and
  privileged commands. Use bounded queues and token/budget policies; drop or
  coalesce latest-wins input under pressure. Do not create unbounded tasks,
  streams, strings, or outbound reliable-message queues.
- Bound reliable-byte backpressure and close excessively slow consumers rather
  than silently dropping reliable gameplay/static/save data. Datagram queues
  may be bounded and latest-wins, but must not block the simulation thread.
- Cap server step/warp budgets so a client cannot force unbounded simulation
  work or create a backlog spiral. Keep authentication and decoding work
  bounded per packet and avoid expensive responses to invalid requests.
- Bind routing to the validated connection epoch, not merely to an IP address
  or client-supplied identifier. This prevents stale/migrated traffic from
  reaching a newer session owner.
- Protect private keys and credentials. Never log private keys, tokens, or
  sensitive session payloads; bound and redact logs and metrics so an attacker
  cannot create a log-flooding or secret-disclosure channel.
- Test certificate and pin rotation/revocation together. A fresh development
  certificate without a trusted pin update is a trust-management denial of
  service, not a security control.

## 6. Required tests

### 6.1 Codec, validation, and fuzzing

- Test stream frames at `MAX_FRAME_LEN` and `MAX_FRAME_LEN + 1`, immediate
  oversized-prefix rejection, every partial-read split, coalesced frames,
  trailing bytes, malformed versions/tags, and datagrams over 1150 bytes.
- Fuzz stream/datagram decoders with random bytes and structured mutations.
  Assert bounded memory, no panic, and the specified drop/fatal behavior.
- Test NaN/infinite/large thrust, invalid body IDs, unowned and duplicate
  bodies, excessive input counts, stale/duplicate/future sequences, invalid
  target steps and snapshot baselines, decreasing/overflowing edge counters,
  and malformed quantized payloads. Assert rejection without world mutation.
- Test the authorization matrix: wrong direction, wrong session, wrong epoch,
  cross-connection input, cross-slot/body commands, pre-Welcome traffic, and
  attempts to supply authoritative state, warp, saves, or administration
  commands.

### 6.2 Authentication and admission integration

- On native QUIC and WebTransport, test valid TLS 1.3 connections plus wrong
  chain, SAN/hostname, expiry, pin, leaf hash, ALPN/application version, Origin,
  and path. Production/no-verification and accept-all configurations must fail.
- Verify no 0-RTT session setup. Exercise wrong first message, duplicate Hello,
  malformed/oversized frame, version/digest mismatch, and timeout; each must
  produce no Welcome, slot attachment, input route, or snapshot route.
- Run identical admission and refusal cases over native QUIC and WebTransport
  to verify adapter parity. Test certificate/pin rotation and revocation.
- If user/session credentials or resume capabilities are implemented, test
  valid use, replay, expiry, revocation, wrong session/slot binding, concurrent
  single-use resume, old-epoch rejection, and secret redaction. Also assert the
  current `stellar/1` Welcome shape has no digest field; a future digest field
  must be versioned and checked before client readiness.

### 6.3 Abuse-resistance and robustness

- Flood the server with incomplete handshakes, idle connections, malformed
  frames, datagrams, and authentication attempts. Assert configured connection,
  session, rate, queue, and memory limits hold; valid sessions remain serviceable
  according to policy; and all failed resources are cleaned up.
- Test slow reliable readers, datagram pressure, simultaneous joins/closes,
  reconnects, and simulation warp caps. The simulation must not block on socket
  I/O, and no client may exceed its authorized step budget.
- Feed clients stale, duplicate, out-of-order, and malformed snapshots. Assert
  no panic, no authoritative-state write, and successful presentation reset or
  full-state resynchronization. Verify the `NetMode` gate prevents a network
  client from stepping the authoritative simulation.

## 7. Release gate

Development/LAN self-signed operation is acceptable only with the explicit
restrictions in `tls-handshake.md`. Public or otherwise untrusted multiplayer
requires the production authentication, authorization, input-validation, and
abuse-resistance controls above, with the corresponding tests passing. In
particular, do not represent the current `stellar/1` Hello/Welcome exchange as
user authentication.

## Sources

- `docs/research/tls-handshake.md`
- `docs/research/quic-transport.md`
- `docs/research/server-authority.md`
- `docs/research/session-manager.md`
- `docs/adr/0009-networking.md` D1–D6
- `docs/adr/0016-net-protocol.md` (proposed extensions only)
- `crates/stellar-net/src/protocol.rs`
