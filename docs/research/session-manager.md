# Research: server session manager

- **Status:** Proposed implementation specification; no code in this document.
- **Authority:** Implements the session/routing portion of ADR-0009 D1–D5 and
  ADR-0016 D1, following `docs/research/server-authority.md`. The transport
  details remain in `quic-transport.md`, `web-transport.md`, and
  `tls-handshake.md`; save/resync details remain in `server-saves.md`.
- **Scope:** v0.3 dedicated-server sessions over native QUIC and browser
  WebTransport. Lockstep, peer-to-peer authority, client prediction, and
  client-supplied simulation state are excluded.

## 1. Ownership and invariants

The session `Manager` owns session codes, the session ceiling, connection
records, and slot allocation. Transport adapters only deliver events and send
already encoded messages to it. They never mutate a `PhysicsWorld` or advance
the simulation.

The following invariants are binding:

1. Each session has exactly one simulation runner and one authoritative world.
   The manager routes inputs and lifecycle commands to that runner; it does not
   step physics itself.
2. A connection identity is `(session_id, connection_epoch)`. The epoch changes
   on every new transport, including reconnect. An event from an old epoch must
   not modify a newer connection or slot owner.
3. A slot is a server-owned player/seat binding, not an ADR-0007 save slot. Its
   `slot_id` is stable for the lifetime of the session and its focus/body
   ownership is assigned by the server.
4. A transport connection, a validated `Hello`, and an admitted session are
   different states. No input or snapshot routing is enabled before the
   server has validated the join and sent `Welcome`.
5. Slot ownership is checked again for every input. A client cannot select an
   arbitrary body, another slot, or another connection's input stream.
6. All manager mutations are serialized on the session command queue. A socket
   close, timeout, or duplicate event is idempotent and cannot partially allocate
   or release a slot.

### Initial policy defaults

These are proposed, deployment-configurable policy values, not wire constants:

| Policy | Initial value |
|---|---:|
| Maximum sessions | 8 |
| Maximum slots per session | 4 |
| Slots owned by one connection in v0.3 | 1 |
| Initial handshake timeout | 10 s |
| Transport idle timeout | 30 s |
| Transport keep-alive interval | 5 s |
| Disconnected-slot reconnect grace | 15 s |
| Graceful close drain | 2 s |

The v0.3 one-slot policy keeps connection ownership unambiguous. The data model
uses a set of owned slots so a later split-screen policy can add slots without
changing epoch-based routing.

## 2. Session, connection, and slot lifecycle

### Session states

- **Lobby:** configuration and code exist, but no client is attached. The
  session may be configured or retired by the server operator.
- **Running:** the session runner owns the world and steps at the fixed `h`.
  Joins and reconnects are admitted according to the slot table.
- **Ending:** no new joins are accepted. Existing clients receive `SessionEnd`
  when possible, connections are drained for at most the close timeout, and the
  runner is stopped only at a completed-step boundary.
- **Retired:** session and slot records are removed. A later session gets a new
  `session_id`; an old session code must not revive old connection epochs.

An empty session may remain in Lobby/Running according to operator policy, but
its presence must not consume an unbounded number of sessions: the configured
session ceiling and an empty-session reap policy are required before exposing
multiple sessions publicly.

### Connection states

```text
TransportOpen -> HelloValidated -> JoinReserved -> Attached
       |              |               |              |
       +--------------+---------------+--------------+-> Closing -> Closed
```

`TransportOpen` has no session routing. `HelloValidated` has passed protocol
and content checks but has not yet been allocated a slot. `JoinReserved` is an
atomic allocation in progress. `Attached` is the only state that can route
input and snapshots. `Closing` and `Closed` accept no new session traffic.

### Slot states

| State | Meaning |
|---|---|
| `Free` | Available for a fresh join. |
| `Reserved` | A join/reconnect is being validated or its initial state is being captured; not available to another client. |
| `Attached` | Bound to exactly one current `(session_id, connection_epoch)`. |
| `Disconnected` | Previously attached, but its transport is closed or idle-expired; held only for the reconnect grace period. |

A slot's server record contains at least its stable `slot_id`, assigned focus
`BodyId`, current owner epoch (if any), disconnect deadline, and resume-grant
state. Pending input and per-epoch sequence state belong to the connection,
not to the socket adapter.

## 3. Handshake and admission

Use one reliable, ordered, bidirectional application control stream per
connection. Native QUIC uses ALPN `stellar/1`; WebTransport uses HTTP/3 ALPN
`h3`, with the Stellar application version, path, and Origin checks described
by the transport specifications. TLS/HTTP session establishment alone is not
session admission, and 0-RTT must not be used for Hello or join setup.

The target admission sequence is:

1. **Hello first.** The client sends `Hello` as the first complete reliable
   message. The server incrementally decodes bounded frames and requires the
   current `PROTOCOL_VERSION` and the expected 32-byte `content_digest` for the
   session named by the join context. Wrong first message, duplicate Hello,
   malformed/oversized framing, version mismatch, or digest mismatch is a
   refusal. Send `Fatal` when possible, finish/close the connection, and send no
   `Welcome` or route no session datagrams.
2. **Join.** The client sends `JoinSession` with the session code and optional
   `requested_slot`. A resumable join additionally presents the opaque resume
   capability described in section 6. The manager validates the code, digest,
   capacity, slot state, and capability before committing allocation.
3. **Allocate atomically.** A fresh join chooses the requested free slot, or
   the lowest free slot when no request was made. An occupied, unknown,
   out-of-range, or grace-held slot is rejected without changing another slot.
   A full session rejects with `SessionFull`; the session ceiling rejects new
   session creation. A failed initial capture releases the reservation.
4. **Welcome.** The server sends and flushes `Welcome` on the same ordered
   stream, binding the client to the allocated slot and current connection
   epoch. The client must validate the expected `Welcome` before considering
   itself admitted.
5. **Initial state.** After `Welcome`, the server sends the static system spec
   once on that connection's reliable stream (`SystemSpec`, also called
   `StartSession` in ADR-0009 terminology), followed by a complete current-state
   `SaveTransfer` captured at a completed server step. The capture establishes
   the reliable event cursor. Ordinary snapshots at or before the captured step
   are stale and are dropped; later events are applied in reliable order.

The client sends no `InputFrame` before `Welcome`, and waits for the initial
full-state transfer before rendering. The server enables routing only for the
attached epoch after `Welcome` has been established. Cross-channel arrival
order is never used as a substitute for these checks.

## 4. Timeouts and close handling

- **Handshake:** 10 seconds from transport establishment until `Welcome` is
  flushed. A peer that opens a stream but never completes Hello/Join is closed
  and all pending reservations are removed. The client applies the same bound
  while waiting for `Welcome`.
- **Transport idle:** 30 seconds, with a 5-second keep-alive interval so the
  keep-alive is shorter than the idle timeout. This is a transport liveness
  policy, not a requirement to send gameplay input every tick. Loss of input
  alone follows the authoritative input-hold rule; an observed transport close
  or idle expiry follows the disconnect path below.
- **Reconnect grace:** 15 seconds after an attached connection is lost. The
  slot remains `Disconnected` and is not available to a fresh join during that
  interval. At expiry the grant is invalidated and the slot becomes `Free`.
- **Close drain:** at most 2 seconds for reliable `SessionEnd`/refusal delivery
  before transport teardown. Close and endpoint cleanup are idempotent and must
  not leave tasks or sockets running.

A slow reliable consumer must not block the simulation thread. Apply bounded
reliable-byte backpressure and close an excessively slow connection rather than
silently dropping reliable gameplay, static, or save messages. Datagram queues
may be bounded and coalesced/dropped using latest-wins semantics.

## 5. Disconnect and graceful release

When a transport reports close, idle expiry, or fatal protocol failure, the
adapter emits a close event containing the full connection identity. The
manager ignores unknown or stale epochs and performs exactly one transition:

- `TransportOpen`, `HelloValidated`, or `JoinReserved`: remove pending state
  immediately; no slot is leaked.
- `Attached`: stop routing that epoch, mark its slot `Disconnected`, clear its
  pending input, and enqueue a runner command to clear owned external
  acceleration at the next simulation boundary. Do not synthesize edge commands
  and do not reset the authoritative world.
- `Closing`/`Closed`: no further transition; repeated close events are ignored.

A graceful `LeaveSession` invalidates any resume capability and releases the
slot immediately. Server shutdown or session retirement follows `Ending`: no
new admission is allowed, existing slots are not reusable by a new session, and
all old epochs are invalidated.

## 6. Reconnect and resume

A new transport may always be opened, but reconnecting to an existing slot
requires proof of the previous admission. Session code and `requested_slot` are
not authentication and must never be sufficient to take over a slot.

The target resume policy is:

1. On initial admission, the server issues an opaque, cryptographically random
   resume capability bound to `(session_id, slot_id)`. It is single-use, expires
   with the reconnect grace deadline, and only its hash is retained by the
   server. The capability is delivered over the reliable stream in a
   versioned handshake extension.
2. Within the grace period, the client completes Hello with the same protocol
   and content digest, then presents that capability in the join request. The
   manager atomically validates it, closes/invalidates the old epoch, and binds
   the slot to a new connection epoch. Only one resume can win; all others are
   rejected.
3. The new epoch starts with fresh per-connection input sequence and edge-counter
   baselines. The client must reset those values before its first new
   `InputFrame`; datagrams from the old transport/epoch are discarded. No old
   pending input or edge counter is replayed.
4. The server sends the static spec and a fresh full-f64 `SaveTransfer` at a
   completed-step boundary. The client clears its snapshot/interpolation state
   and installs that transfer as one presentation reset. Quantized snapshots
   from the old connection are never used as authoritative state.
5. If the capability is absent, invalid, expired, bound to another slot, or the
   slot is still owned by another live epoch, resume is refused. A fresh join
   is allowed only after the slot has become `Free`.

**Current wire gate:** the existing `stellar/1` `protocol.rs` does not contain
`JoinSession`, `ResyncRequest`, `SaveTransfer`, or a resume capability, and its
`Welcome` has no resume field. ADR-0016's message shapes are proposed target
shapes, not the current API. Do not overload `build_info` or treat a session
code as a resume token. Adding these messages/fields requires a positional
wire-version change and a corresponding native ALPN/application-version bump;
WebTransport retains HTTP/3 `h3` but must enforce the new Stellar version. Until
that versioned credential exists, reconnect is only a fresh join after the old
slot has been released.

## 7. Required tests

Use a fake clock and fake transport for deterministic manager tests, then run
the same admission and reconnect scenarios over loopback QUIC and WebTransport.

### Manager unit tests

- **Allocation:** lowest-free selection, explicit free-slot selection, unknown/
  out-of-range/occupied slot rejection, full-session and session-ceiling
  rejection, and no partial allocation after any failure.
- **Handshake state machine:** valid Hello/Join/Welcome/initial-state ordering;
  wrong first message, duplicate Hello, malformed/oversized frame, wrong
  version/digest/code, and pre-Welcome datagrams all refuse or drop without
  world mutation or routing.
- **Timeout boundaries:** handshake expiry at 10 s cleans pending state; idle
  and keep-alive configuration is 30 s/5 s; reconnect grace expires at 15 s;
  repeated timeout/close events are idempotent.
- **Disconnect:** attached-to-disconnected transition stops old-epoch routing,
  clears pending input without stepping on a transport thread, and does not
  release the slot during grace.
- **Resume:** valid single-use grant rebinds the same slot to a new epoch;
  concurrent resumes have exactly one winner; duplicate, expired, wrong-slot,
  wrong-session, and old-epoch events cannot release or steal the new owner.
- **Epoch reset:** old input/edge counters cannot fire after reconnect; the new
  epoch starts cleanly and the full-f64 transfer establishes the event cursor.
- **Graceful release:** `LeaveSession`, server end, and session retirement
  invalidate resume capabilities, release/retire records as specified, and leave
  no live connection or slot leak.
- **Backpressure:** a slow reliable client does not block the runner and is
  closed at the configured bound; latest-wins datagrams may be dropped without
  affecting reliable control messages.

### Transport and recovery integration tests

- Native QUIC and wasm WebTransport join the same session with identical
  admission, slot ownership, static-data ordering, and full-state resync.
- Close and reconnect within grace resumes only with a valid credential;
  reconnect after expiry requires a fresh free-slot join. No duplicate control
  stream, stale route, duplicate edge command, or leaked task/socket remains.
- Handshake mismatch, wrong ALPN/application version, wrong digest, wrong
  Origin/path where applicable, and timeout produce no Welcome and no routing.
- During reconnect, stale snapshots and reliable events are dropped or ordered
  around the capture step; the client resets presentation state and resumes
  from the complete unquantized server transfer.
- Architecture checks confirm the manager and adapters do not introduce a
  Bevy dependency into `stellar-server`, and transport tasks cannot invoke
  authoritative stepping.

## Sources

- `docs/research/server-authority.md`
- `docs/adr/0009-networking.md` D1–D5
- `docs/adr/0016-net-protocol.md` D1/D3
- `docs/research/quic-transport.md`, `web-transport.md`, `tls-handshake.md`
- `docs/research/server-saves.md`
- `crates/stellar-net/src/protocol.rs` (current `stellar/1` wire gate)
