# Research: message and connection rate limiting

- **Status:** Proposed implementation specification; no implementation is claimed.
- **Scope:** Server-side admission and inbound-message limits for dedicated-server sessions over native QUIC and browser WebTransport. The same application policy applies to both transports.
- **Authority:** Complements `docs/research/session-manager.md`, `coop.md`, `coop-ui.md`, `flow-control.md`, `backpressure.md`, and `connection-lifecycle.md`. It does not change the wire protocol or authoritative simulation.

## 1. Policy invariants

1. Every limit is enforced by the server. A client-side check only improves feedback and never replaces server enforcement.
2. Limits are deployment-configurable policy values, not physics constants or wire constants. Initial values below are starting points for loopback and WAN soak testing.
3. Refill uses a monotonic **wall-clock** clock. `server_step`, `sim_time`, simulation pause, and warp do not refill or freeze buckets. Chat and connection-admission limits therefore continue to work while physics is paused or warped.
4. A bucket has a rate, a burst capacity, and a cost per message. Tokens are refilled continuously, capped at burst capacity, and never allowed to become negative. A message is accepted only if the bucket has enough tokens for its full cost; there is no partial charge or token debt.
5. Buckets are independent unless a table entry explicitly says they are shared. One connection cannot consume another connection's per-connection allowance. The session chat bucket is deliberately shared by all connections in that session.
6. Accounting occurs at the transport/application boundary before authoritative validation or world mutation. A rejected message has no gameplay or save effect. Duplicate requests may be deduplicated for effects, but their network cost is still accounted for so retries cannot bypass a limit.
7. Rate limiting is not a substitute for framing, size, ownership, sequence, or authentication checks. Existing malformed-frame, wrong-direction, stale-input, and backpressure rules remain binding.

## 2. Buckets and initial budgets

The following values are proposed initial policy. Byte costs include the complete encoded Stellar message: the four-byte reliable length prefix where present, and the Stellar tag and two-byte version for datagrams.

| Bucket | Scope and key | Initial count budget | Initial byte budget | Messages charged |
|---|---|---:|---:|---|
| `connection_attempt_address` | One per source address for a not-yet-admitted transport; use trusted proxy metadata only when the deployment supplies it | 2 attempts/s, burst 5 | Not applicable | Each new transport admission attempt, before Hello/session routing |
| `connection_attempt_global` | One shared across the server process | 20 attempts/s, burst 40 | Not applicable | The same new transport admission attempt |
| `handshake_address` | One per source address for unauthenticated reliable frames | 4 frames/s, burst 8 | 64 KiB/s, burst 128 KiB | Each pre-Welcome reliable frame after its bounded length is known |
| `handshake_connection` | One per transport epoch for pre-Welcome reliable frames | 4 frames/s, burst 8 | 64 KiB/s, burst 128 KiB | Each pre-Welcome reliable frame, including duplicates and invalid Hello/Join requests |
| `message_global` | One shared across the server process for all inbound reliable frames and datagrams | 256 messages/s, burst 512 | 8 MiB/s, burst 16 MiB | Every inbound message after framing and size are known |
| `message_session` | One per known session or bounded join context for all inbound messages | 64 messages/s, burst 128 | 2 MiB/s, burst 4 MiB | Every inbound message associated with that session/join context |
| `reliable_connection` | One per established connection | 16 messages/s, burst 32 | 64 KiB/s, burst 128 KiB | Post-admission client reliable commands, including chat, hail, dialogue, and session commands; Hello/JoinSession use the handshake buckets instead |
| `datagram_connection` | One per established connection | 64 datagrams/s, burst 128 | 256 KiB/s, burst 512 KiB | Client input and other inbound datagrams, including malformed or stale datagrams after their size is known |
| `chat_connection` | One per established connection | 4 messages/s, burst 8 | One `ChatSend` is at most 512 UTF-8 bytes | Each client `ChatSend` request, before deduplication or delivery |
| `chat_session` | One shared per session | 20 messages/s, burst 20 | Same 512-byte per-message ceiling | Each syntactically valid `ChatSend` request received from any connection in the session |

All applicable buckets must grant before a message is processed. Pre-Welcome reliable frames consume the address, connection, global, and applicable session/join-context buckets. Post-admission reliable commands consume the reliable-connection, global, and session buckets; datagrams consume the datagram-connection, global, and session buckets. Chat additionally consumes both chat buckets. This layered design provides global, per-session, per-connection, and per-address coverage without allowing one scope to bypass another.

The connection-attempt buckets are admission guards, not limits on established traffic. A source may be behind NAT; deployments with many clients behind one address must tune or partition these buckets rather than weakening the server-wide ceiling. Session codes and requested slots are not identities or authorization credentials. A session code may select only a bounded resource partition for `message_session`; arbitrary codes must not cause unbounded bucket or join-context allocation.

Any future privileged client command must additionally consume a dedicated per-connection bucket (**1 command/s, burst 2**) and per-session bucket (**4 commands/s, burst 8**), in addition to the general buckets. Charge rejected unauthorized attempts as well, but never execute them. The current wire API has no such privileged client command; this is a required extension guard, not permission to add one to `stellar/1`.

The reliable and datagram byte budgets limit inbound work and allocation; they do not replace the per-message maxima. In particular, the reliable body maximum remains **1,048,576 bytes** (maximum encoded frame **1,048,580 bytes** including its prefix), and the application datagram maximum remains **1,150 bytes**, further constrained by the current transport datagram size. Oversize input is rejected before a bucket can make it acceptable.

The chat values are the starting policy already described by `coop.md` and `coop-ui.md`: **512 UTF-8 bytes**, **4 messages/s with burst 8 per connection**, and **20 messages/s session-wide**. The session bucket's burst is set to 20 for deterministic initial behavior. Chat uses the reliable ordered control stream; it is not moved to a datagram when a limit is reached.

### Server-originated traffic

Do not apply the inbound client buckets to server snapshots, keyframes, Welcome, static state, save transfer, or other server-generated messages. Server egress continues to use the existing snapshot cadence and bandwidth policy (near/mid at 10 Hz, far at 5 Hz, and the 64 kbps target), plus the bounded queues and transport flow control in `flow-control.md` and `backpressure.md`. Reliable messages must not be silently dropped to make room for new traffic.

## 3. Enforcement and failure behavior

### Connection admission

A new transport consumes both connection-attempt buckets before it can receive session routing, and its pre-Welcome reliable frames consume the applicable handshake and global/session message buckets. If an admission bucket is exhausted, refuse or close the new transport when possible, send `Fatal` when the protocol permits it, and allocate no slot, reservation, route, or simulation state. Existing established connections are not closed merely because a server-wide attempt or message bucket is busy.

After admission, the established-connection lifecycle budgets remain:

| Policy | Initial value |
|---|---:|
| Maximum sessions | 8 |
| Maximum slots per session | 4 |
| Slots owned by one connection | 1 |
| Handshake deadline | 10 s |
| Transport idle timeout | 30 s |
| Keep-alive interval | 5 s |
| Disconnected-slot reconnect grace | 15 s |
| Graceful close drain | 2 s |

These are liveness and resource bounds, not permission to send unlimited messages during the handshake. The first reliable message must still be a valid Hello, and no input or snapshot routing is enabled before the required admission sequence completes.

### Established messages

Check every applicable per-connection, per-session, global, and class-specific bucket before executing a command:

- Excess **datagrams** are dropped and counted. A single excess datagram does not destroy the reliable control stream or close an otherwise healthy connection. Repeated abuse follows the persistent-abuse policy below.
- Excess **reliable commands** are rejected explicitly; an accepted reliable message is never silently discarded to satisfy a queue limit. Ordinary violations receive a bounded `Notice` and no command effect. The initial persistent-abuse guard closes the connection after **8 rejected reliable messages within 10 s**; this counter uses the same wall clock and is reset by a clean 10 s interval without a rejection. Exhausting a shared global/session bucket rejects only the excess candidate; it does not close unrelated healthy connections.
- A rate-limit rejection is not a malformed-frame error. Malformed reliable frames still follow the existing fatal protocol-error policy; malformed datagrams retain the existing drop/count policy.
- Excess **chat** requests are not delivered. The offender receives a `Notice`; the session-wide bucket rejection does not close other connections or the session. Persistent chat abuse may use the same reliable-message persistent-abuse guard.
- A rejected request does not update `server_step`, input state, chat history, quests, dialogue, saves, or authoritative physics. Duplicate `request_id` values remain idempotent for effects even though their network cost was accounted for.

If a message passes all rate and validation checks but the reliable outbound queue is full, use the existing backpressure path: stop enqueueing, keep simulation non-blocking, and close after the bounded graceful wait rather than silently dropping reliable gameplay, control, keyframe, or save data.

## 4. Required tests

These are acceptance tests for a future implementation, not tests claimed to exist now. Unit tests use a fake monotonic clock; integration tests use loopback native QUIC and WebTransport with fault injection rather than real-time sleeps.

### Bucket unit tests

1. **`token_bucket_boundaries`**: For each bucket, verify the initial burst, exact refill at the rate boundary, acceptance just after sufficient refill, rejection just before refill, and no negative balance. Verify that a full bucket does not accumulate tokens beyond burst.
2. **`layered_bucket_coverage`**: Verify pre-Welcome and post-admission messages consume every applicable address/connection/session/global bucket, and that chat consumes both chat buckets in addition to the general buckets. Verify arbitrary session codes cannot allocate unbounded session state and that no scope can bypass another.
3. **`bucket_isolation_and_shared_chat`**: Flood one connection and verify another connection retains its own reliable/datagram/chat allowance. Across four connections, verify the shared session chat bucket still enforces 20 messages/s with burst 20 and that one session cannot consume another session's allowance.
4. **`privileged_command_guard`**: Using an explicitly authorized test command, verify the per-connection and per-session privileged budgets, including rejected unauthorized attempts. Verify no unauthorized or excess command mutates state and no current `stellar/1` privileged message is introduced.
5. **`chat_connection_budget`**: At time zero, accept eight chat requests and reject the ninth. After 250 ms, verify exactly one token is available at 4 messages/s; verify sustained accepted traffic does not exceed the refill rate. Check 512-byte UTF-8 input at the boundary and reject 513 bytes or invalid UTF-8 without delivery.
6. **`wall_clock_not_simulation_clock`**: Advance the fake simulation clock, pause, and warp while leaving wall time unchanged. Verify buckets do not refill. Advance wall time and verify refill continues during pause/warp.
7. **`accounting_before_validation`**: Submit duplicate, stale, malformed, and wrong-direction candidates and verify the specified network accounting, no world mutation, and no duplicate command effect. Verify a rejected retry cannot consume a second session-chat effect.
8. **`reliable_and_datagram_byte_budgets`**: Cross both count and byte limits independently, including messages of varying encoded sizes. Verify the full cost is charged, no partial acceptance occurs, and per-message maxima are still enforced.

### Connection and integration tests

1. **`connection_attempt_limits`**: Exceed the per-source bucket with multiple sources and the server bucket with distributed sources. Verify refused attempts produce no Welcome, slot allocation, route, or leaked task/socket; verify valid established connections remain usable.
2. **`handshake_and_liveness_boundaries`**: Verify the 10 s handshake deadline, 30 s idle timeout with 5 s keep-alive, 15 s reconnect grace, and 2 s close drain at exact fake-clock boundaries. Verify pause and snapshot loss do not masquerade as idle expiry.
3. **`message_limit_failures`**: Flood reliable and datagram inputs. Verify excess datagrams are dropped/counted without breaking valid reliable traffic; excess reliable commands produce `Notice` and no effect; the persistent reliable-abuse threshold closes only the offending connection. Verify accepted reliable messages remain ordered and intact.
4. **`chat_limits_and_privacy`**: Exercise per-connection and session ceilings, paused chat, duplicate request IDs, sender authentication, and direct/session recipient checks. Verify no rejected or spoofed chat reaches recipients or history.
5. **`backpressure_is_not_rate_limit_dropping`**: Fill the reliable application queue beyond 4,194,320 encoded bytes while the rate buckets still have tokens. Verify bounded memory, non-blocking simulation, and bounded close without silent reliable-message loss. Separately exceed the eight-delta/9,200-byte snapshot queue and verify latest-wins eviction and resynchronization.
6. **`transport_parity_and_soak`**: Repeat admission, flood, pause/warp, reconnect, malformed-frame, and slow-consumer cases over native QUIC and WebTransport. During a four-client soak at the initial chat ceiling, assert bounded queues/history, preserved reliable messages, accurate drop/Notice counters, and no control-plane blockage of server simulation.

## 5. Sources

- `docs/research/security.md` §§5–6 (global/session/connection/address abuse limits and robustness tests)
- `docs/research/coop.md` §§4 and 6 (chat/hail policy and required abuse tests)
- `docs/research/coop-ui.md` §§6 and 8 (chat budgets, history, and acceptance tests)
- `docs/research/session-manager.md` §§1, 3–7 (connection ceilings, handshake, timeouts, reconnects, and tests)
- `docs/research/flow-control.md` §§1–5 (size, bandwidth, queue, and transport budgets)
- `docs/research/backpressure.md` §§1–5 (message/byte queues and reliable slow-reader behavior)
- `docs/research/connection-lifecycle.md` §§4–6 (close, datagram errors, and lifecycle tests)
