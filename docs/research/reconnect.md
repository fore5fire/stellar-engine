# Research: authenticated reconnect and slot grace

- **Status:** Proposed implementation specification; no code in this document.
- **Authority:** Implements the reconnect/resume and grace policy in
  `docs/research/session-manager.md` sections 4–6, using the full-state transfer
  contract in `docs/research/server-saves.md` section 4 and ADR-0016 D1/D3/D4.
- **Scope:** v0.3 dedicated-server sessions over native QUIC and browser
  WebTransport. The server remains the sole authority; clients never upload or
  step authoritative simulation state.

## 1. Identity and credentials

A connection identity is `(session_id, connection_epoch)`. A slot identity is
`(session_id, slot_id)` and survives transport loss. Every new transport receives
a new epoch; an event carrying an old epoch must not mutate the new owner.

A session code and `requested_slot` are discovery/routing data, not
authentication. They must never be sufficient to take over a slot.

The server issues an opaque **resume capability** in a versioned handshake
extension of `Welcome`:

- Generate at least 256 bits from a cryptographically secure random source;
  encode the token for the reliable control stream without embedding it in a
  URL, log, or gameplay message.
- Bind the token to exactly `(session_id, slot_id)`. Do not derive it from the
  session code, slot number, connection epoch, or a deterministic PRNG.
- Retain only a cryptographic hash of the token on the server, together with
  its binding, state, and current disconnect deadline. The raw token exists only
  on the client and in transient server encoding.
- The capability is single-use. A successful resume consumes it and every
  successful `Welcome`, including a resumed `Welcome`, carries a fresh token for
  a possible later disconnect. Failed validation does not consume the token.

## 2. Disconnect grace and expiry

The initial disconnected-slot reconnect grace is **15 seconds**, configurable by
deployment policy. Time is server wall-clock time for admission policy only; it
never changes the fixed simulation step.

1. When an attached transport closes or idle-expires, the manager accepts one
   close transition using the full old connection identity. It stops routing
   that epoch, marks the slot `Disconnected`, clears pending input, and clears
   owned external acceleration at the next simulation boundary. It does not
   reset the world or synthesize edge commands.
2. At disconnect time `t0`, set `disconnect_deadline = t0 + grace`. The slot is
   held and unavailable to fresh joins. The token becomes resumable only during
   this disconnected interval; while another live epoch owns the slot, resume
   is refused.
3. A resume request strictly before the deadline is validated and claimed
   atomically on the session command queue. The winning request invalidates the
   old epoch and moves the slot through `Reserved` to the new connection epoch.
   Once claimed, the grace timer no longer expires the reservation; the normal
   handshake and capture bounds still apply.
4. If no resume has claimed the slot, then at or after the deadline the token is
   invalid, the slot becomes `Free`, and its capability record is invalidated. A
   later fresh join may allocate the free slot, but an expired token cannot
   reclaim it.
5. `LeaveSession`, server end, and session retirement invalidate capabilities
   immediately. Leave releases the slot; end/retirement follows the session
   lifecycle rather than making old slots reusable.

A resume presented with no token, an invalid or already consumed token, the
wrong session or slot, an expired token, or while another live epoch owns the
slot is refused without changing the current owner. Concurrent valid resumes
have exactly one winner.

## 3. Reconnect sequence and epoch reset

1. The client opens a new transport, completes `Hello` with the same protocol
   and content digest, and sends `JoinSession` with the session code, requested
   slot, and resume capability on the reliable ordered control stream.
2. The manager validates code, digest, capacity, slot state, token hash/binding,
   and expiry before committing the claim. It increments to a fresh
   `connection_epoch`; datagrams and control events from the old epoch are
   discarded.
3. The new epoch starts with fresh per-connection input sequence and monotonic
   edge-counter baselines. The client resets those values before its first new
   `InputFrame`. No old pending input, sequence number, or edge counter is
   replayed.
4. After the expected `Welcome`, the server sends `SystemSpec` once and then a
   fresh complete `SaveTransfer`. The client validates `Welcome` before treating
   itself as admitted and does not render a partial world.

## 4. Full-state resync

Reconnect always uses a fresh authoritative capture, not a client save, a state
hash, or a quantized `StateFrame`.

- The session runner captures only at a completed server-step boundary, with no
  in-flight acceleration or other invalid boundary. The payload is the complete
  ADR-0007 JSON envelope with unquantized f64 state, body/ID ordering, contacts,
  attachments, applicable attitudes/RNG/gameplay sections, and simulation
  configuration.
- `SaveTransfer.server_step` is the capture step `C`, and `payload_len` must equal
  the exact payload byte length. Transfer uses the reliable stream with bounded
  backpressure; a slow client must not block the runner.
- The capture establishes the reliable event cursor. Events and datagram
  snapshots at or before `C` are already represented and are dropped; later
  reliable events are applied in order and later snapshots use the new epoch.
- While the transfer is incomplete, the client buffers or drops snapshots. It
  validates framing, length, envelope/content identity, required sections, IDs,
  and finite values, then installs the payload as one atomic presentation reset.
  This clears old snapshot/interpolation state and prevents late or duplicate
  older transfers from overwriting newer state.
- Payloads exceeding the current reliable-frame limit are not truncated or
  sent as datagram fragments. Until a versioned bounded chunking rule exists,
  fail cleanly with `Fatal`.

## 5. Required tests

Use a fake clock and fake transport for deterministic manager tests, then repeat
the admission/recovery scenarios over loopback QUIC and wasm WebTransport.

### Capability and grace

- Tokens are unique, cryptographically random, bound to the correct session and
  slot, delivered only on the reliable handshake stream, and retained by the
  server as hashes rather than raw values.
- A valid token reconnects within grace to the same slot under a new epoch; a
  successful resume consumes the old token and supplies a replacement token.
- Missing, malformed, invalid, consumed, wrong-session, wrong-slot, and
  live-owner token presentations are refused without allocation or routing
  changes. Concurrent resumes have exactly one winner.
- With the fake clock, a request immediately before 15 s succeeds; a request at
  exactly 15 s and later fails. During grace a fresh join cannot take the held
  slot; after expiry it can take the free slot.
- A claim just before expiry remains reserved if capture completes after the
  deadline. Repeated close/timeout events are idempotent, and stale old-epoch
  input, close, or timeout events cannot release or steal the new owner.
- `LeaveSession`, server end, and retirement invalidate tokens and leave no slot,
  connection, task, or socket leak.

### Epoch and full-state recovery

- Old pending input, input sequence numbers, and edge counters cannot fire after
  reconnect; the new epoch starts cleanly without resetting the world.
- `Welcome`, `SystemSpec`, and complete full-f64 `SaveTransfer` ordering is
  preserved. The capture occurs at exactly one completed-step boundary.
- Events/snapshots around capture step `C` are filtered correctly; stale
  snapshots and old-epoch datagrams are dropped, and the client performs one
  presentation reset without client simulation.
- Partial/coalesced stream reads, duplicate requests, malformed envelopes,
  payload-length mismatches, non-finite values, stale transfers, and oversized
  payloads produce no partial installation, panic, duplication, or rollback.
- A slow reliable consumer is bounded without blocking simulation; latest-wins
  datagram loss does not affect reliable control or save messages.
- Native QUIC and WebTransport both resume within grace and require a fresh join
  after expiry, with no duplicate control stream, stale route, duplicate edge
  command, or leaked task/socket.

## 6. Wire gate

The current `stellar/1` protocol does not yet contain the required join/resume
messages and `Welcome` capability field. These target shapes require a positional
wire-version and native ALPN/application-version bump; WebTransport retains HTTP/3
`h3` but must enforce the new Stellar application version. Until then, reconnect
is only a fresh join after the old slot has been released.

## Sources

- `docs/research/session-manager.md`
- `docs/research/server-saves.md`
- `docs/research/server-authority.md`
- `docs/adr/0016-net-protocol.md`
- `crates/stellar-net/src/protocol.rs` (current wire gate)
