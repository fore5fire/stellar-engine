# Co-op UI: server browser, connection, roster, chat, and hailing

- **Status:** Research and proposed UI specification; no implementation.
- **Scope:** Small dedicated-server co-op sessions (initially two to four human
  players), including server discovery, joining, roster presentation, text
  chat, ship/station hailing, and connection status.
- **Inputs read:** `docs/research/coop.md`, ADR-0009, ADR-0016,
  `docs/research/quests.md`, and `docs/research/quests-runtime.md`.
- **Contract caution:** ADR-0009/0016 are proposed and name lobby/session
  browse but do not freeze browse, roster, chat, hail, or status wire schemas.
  The logical contracts below require tagged protocol additions and a protocol
  version bump; this document does not amend ADR-0016's wire formats.

## 1. Design rules

1. The dedicated server owns sessions, slots, rosters, chat acceptance, hail
   validation, dialogue state, and all gameplay effects. UI code only sends
   requests and renders server events; it never steps the authoritative world.
2. Browse/connect/roster/chat/hail traffic uses the reliable ordered control
   stream. State datagrams may provide advisory availability or health hints,
   but must not be treated as roster or gameplay authority. Cross-channel
   ordering is not guaranteed.
3. Network work stays on the background client link. Bevy/UI systems consume
   bounded, versioned view-model snapshots and never block on a socket or a
   slow reliable-stream consumer.
4. Server-assigned session ids, slots, message ids, and dialogue session ids
   are identity. Client-supplied sender slots, sender names, or gameplay
   outcomes are ignored or rejected.
5. Chat history, drafts, selection, and open dialogue presentation are bounded
   transient UI state, not authoritative save data. Voice/audio transport is
   out of scope.

## 2. Shared UI state and flow

Keep connection phase separate from snapshot health so a healthy transport is
not confused with a synchronized session:

| Connection phase | Required UI behavior |
|---|---|
| `Offline` | Server browser and manual-connect action are available. |
| `Connecting` | Show transport handshake progress; allow cancel. |
| `Joining` | Show session admission; handle `Welcome` or `Reject`/`Fatal`. |
| `Synchronizing` | Wait for `SystemSpec` and a complete server-owned `SaveTransfer`; do not render a partial world. |
| `Online` | Show roster, chat/hailing controls, and live state. |
| `Reconnecting` | Show bounded retry/resync progress; never silently rejoin as a new player. |
| `Disconnected` | Show the server-supplied or typed local error and reconnect/manual-connect actions. |

Health is independently `Healthy`, `Degraded`, `Stale`, or `Closed`, based on
transport RTT, snapshot age/server-step lag, and reliable-queue pressure.
`applied_seq` acknowledges input integration, not snapshot receipt, and must
not be displayed as a snapshot ACK.

The UI has five pure view models: server browser, connect dialog, player list,
chat/hailing, and connection status. Each accepts typed network events and
emits typed intents; no view model writes physics, quest, reputation, wallet,
market, or dialogue runtime state directly.

## 3. Server browser

The multiplayer/menu screen provides **Refresh**, **Manual address**, and a
selectable server/session list. Only dedicated authoritative servers are
offered; player-hosted/P2P sessions are not a fallback.

Each public row contains, when supplied by the server:

- server and session display names;
- endpoint/transport needed for manual connection;
- current and maximum player count (the initial product ceiling is four);
- lobby/in-progress/closed phase;
- protocol/content compatibility information, if available.

Requirements:

- Refresh is explicit; connecting never happens merely because a row appears.
- Private/direct sessions and their chat/targeting metadata are not enumerated.
  Full sessions may be shown disabled with a reason, but never as joinable.
- A refresh generation discards late responses from older requests. Selection
  is cleared or marked unavailable if the server/session disappears.
- Manual address supports native QUIC and browser WebTransport configuration;
  browser UI never attempts raw UDP.
- Compatibility is not inferred from a version label alone. Protocol ALPN and
  `content_digest` are checked during `Hello`; mismatches produce an actionable
  localized rejection rather than a generic connection failure.
- Discovery metadata is server-provided and sanitized. The initial scope does
  not add accounts, matchmaking, public PKI, or persistent server aliases.

## 4. Connect dialog

The dialog collects an endpoint, transport where needed, and an optional
session code. It may offer a preferred slot, but `JoinSession.requested_slot`
is only a request: the server validates and assigns the actual slot. A display
name, if added to the protocol later, is server-sanitized presentation data,
not proof of identity.

The flow is:

1. Validate endpoint/code syntax and UTF-8 limits locally, while keeping all
   admission decisions on the server.
2. Send `Hello`, then `JoinSession` on the reliable control stream.
3. Handle `Welcome { session_id, slot, ... }`, `Reject`, and `Fatal` explicitly.
   Do not retry a duplicate request with a new identity.
4. Receive `SystemSpec` followed by the complete current-state `SaveTransfer`
   before entering `Online`; late join and resync use the same full-state path.
5. Enable gameplay input only after synchronization. Stale events from a prior
   attempt are discarded by an attempt/generation id.

Cancel closes the attempt without leaving a hidden connection. Retry is
bounded and backoff is shown; repeated `Reject`/`Fatal` responses are not
silently retried. Errors distinguish unreachable endpoint, TLS/ALPN mismatch,
protocol mismatch, content mismatch, full/invalid session, and server refusal.
Raw wire payloads and credentials are not exposed in the UI.

## 5. Player list

The roster is a reliable, server-authoritative view of the current session:

- one row per occupied slot, with stable slot id, optional server-provided
  display name, local-player marker, and connection state;
- join, leave, slot assignment, and reconnect updates arrive as ordered roster
  events; duplicate or stale events are idempotent;
- stable slot ordering avoids rows jumping while players join or leave;
- the initial ceiling is four occupied human slots, not a claim of server
  capacity;
- no quest, reputation, wallet, market, private chat, or other per-player data
  appears in the shared roster.

Presence is not inferred from disappearance in a lossy `StateFrame`, and the
roster does not control interest management. A disconnected or reconnecting
player remains represented according to the server's roster state rather than
being replaced by a client-side guess.

## 6. Chat and hailing

### 6.1 Text chat

Provide **Session** chat and validated **Direct/Hail** chat. The logical
request/response contract is the one in `coop.md`:

- client sends `ChatSend { request_id, channel, target, text }` on the reliable
  stream;
- server sends `ChatMessage { message_id, sender_slot, channel, target, text }`
  only to authorized recipients;
- the server assigns `message_id` and `sender_slot`; `request_id` deduplicates
  retries.

The composer accepts at most 512 UTF-8 bytes, with a pending state for the
request id. Initial server policy is a per-connection token bucket of 4
messages/s with burst 8 and a session-wide cap of 20 messages/s. Client-side
checks improve feedback but never replace server enforcement. Ordinary abuse
produces a visible `Notice`; persistent abuse can close the connection.
Chat rate limiting uses control-plane wall time and continues while physics is
paused; chat ordering comes from the reliable stream and `message_id`, not
from simulation progress.

History is bounded (initially 200 recent entries per channel), clearly marked
as transient, and never saved in the gameplay snapshot. Session chat goes to
crew members. Direct/hail chat and its targeting metadata go only to validated
participants. Free-form chat never enters the dialogue parser.

### 6.2 Ship, station, and player hailing

Hailing is a separate authoritative gameplay command, not a chat channel:

1. The hail list shows only server-provided, advisory `HailAvailable` targets
   with stable `hailable_id` and current `target_body` identifiers.
2. Selection sends `HailRequest { request_id, hailable_id, target_body }` on
   the reliable stream and shows a pending state.
3. At a server substep boundary the server validates slot ownership, f64
   barycentric range, docking state, cooldown, one-session rule, faction band,
   and quest state. Render transforms and stale availability hints are not
   authority.
4. The server emits `HailRefused` or `Hailed`/dialogue events. Refusals are
   authored content outcomes; the UI does not invent hostile or range branches.
5. Dialogue choices send `DialogueChoice { request_id, session_id, choice_id }`.
   The server owns the per-player dialogue runtime and applies quest,
   reputation, NPC-affinity, and reward effects exactly once.

Only one dialogue session is active per player, but different players may have
independent dialogues with the same NPC. Player-to-player hail text is delivered
only while the server-validated hail is active. Undocking, target destruction,
required range loss, load, or session end closes the session as `interrupted`;
already-applied effects are not rolled back. Hail cooldowns use server
simulation steps, unlike chat spam limits. No UI choice directly changes quest
or economy state.

## 7. Connection status

A persistent status area shows the current server/session, assigned slot,
connection phase, and health. Optional diagnostics show transport RTT,
latest/received `server_step`, snapshot age, reliable-queue pressure, and the
server's warp/pause policy. These values are diagnostic and never become
client-authoritative simulation state.

Status transitions are driven by typed events: transport open/close, `Hello`
result, `Welcome`, full-state synchronization, reliable session events, state
snapshot arrival, and reconnect/resync completion. Severe snapshot lag first
uses the existing interpolation recovery policy, then requests a full f64
`SaveTransfer`; the UI must not continue presenting a partial or stale world as
current. A transport failure enters `Reconnecting` or `Disconnected`, preserves
no false online indication, and starts a server-directed resync rather than a
new authoritative world.

Status text/icon labels must be understandable without color. All dialogs and
lists support keyboard and gamepad focus, Escape cancels transient attempts,
and Enter submits chat without triggering unrelated gameplay actions.

## 8. Required tests

These are acceptance tests for the implementation, not tests claimed to exist
now.

| Area | Required cases and assertions |
|---|---|
| Browser unit tests | `server_browser_refresh_and_stale_results`: refresh generations discard old responses; rows expose only public metadata; full/private sessions are not joinable; selection disappears with the server. |
| Connect unit tests | `connect_dialog_validation_cancel_and_reject`: invalid input is explained; cancel invalidates the attempt; `Reject`/`Fatal`, ALPN, protocol, and content mismatches produce distinct localized errors and no retry loop. |
| Join integration tests | `join_order_and_late_join_resync`: `SystemSpec` and complete `SaveTransfer` precede online rendering; partial/coalesced stream reads and stale events cause no duplication or partial world; late join and reconnect use full server state. |
| Transport smoke tests | Native QUIC and browser WebTransport both browse/connect/join the same session, render roster/status, and cannot step authoritative physics. |
| Roster tests | `roster_join_leave_and_duplicate_events`: join/leave/slot assignment are stable, duplicate/out-of-order events are idempotent, four slots render correctly, and no presence is inferred from snapshot absence. |
| Chat tests | `chat_reliability_dedup_and_limits`: reliable delivery under injected loss, duplicate `request_id` is exactly once, server sender assignment cannot be spoofed, 512-byte UTF-8 boundary is enforced, and per-connection/session limits emit `Notice`. |
| Chat privacy tests | `chat_direct_privacy`: direct/hail text and targeting metadata reach only validated participants; session chat reaches crew only; paused chat still flows; history is not saved. |
| Hail validation tests | `hail_server_validation_and_refusal`: spoofed slots/targets, out-of-range f64 positions, wrong docking state, cooldown, concurrent session, faction, and quest failures are refused by the server; stale hints do not open dialogue. |
| Dialogue tests | `hail_dialogue_interruption_and_per_player_state`: duplicate choices are idempotent, effects are server-owned and per-player, independent NPC dialogues work, and undock/destruction/range loss/load/session end interrupt without rollback. |
| Status/recovery tests | `connection_status_and_recovery`: stale/out-of-order snapshots do not panic or mark fresh state; skew/resync and transport failure show accurate phase/health; slow consumers remain bounded and do not block simulation. |
| UI/accessibility tests | Keyboard/gamepad navigation, Escape cancel, Enter submit, focus restoration, localized errors, and non-color status labels pass native and browser smoke tests. |
| Four-client soak | Join/leave/reconnect plus chat/hail traffic at the initial ceiling; assert bounded queues/history, preserved reliable messages, and no control-plane blockage of the server simulation. |

## 9. Non-goals and sources

No P2P hosting, voice transport, accounts/matchmaking/PKI, unbounded chat
history, client-authored quest/economy effects, or client-side authoritative
prediction is introduced here. The initial four-player ceiling remains subject
to the bandwidth, tick, encoding, and queue measurements in `coop.md`.

Project sources: `docs/research/coop.md` §§1, 3–6; ADR-0009 D1–D6;
ADR-0016 D1–D5; `docs/research/quests.md` §§6, 8; and
`docs/research/quests-runtime.md` §§2–5.
