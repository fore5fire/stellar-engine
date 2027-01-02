# Spectator mode for co-op

- **Status:** Research and proposed specification; no implementation.
- **Scope:** Read-only clients attached to an existing dedicated authoritative
  co-op session. Spectators receive public world snapshots and control only
  their local camera.
- **Baseline:** `coop.md` and ADR-0009/ADR-0016 remain the authority and wire
  baseline. This document does not define a replacement wire format or amend
  those ADRs.

## 0. Recommendation

Add spectators as a distinct **recipient class**, not as player slots. The
server remains the only authority for physics and gameplay. A spectator never
steps the authoritative world, owns a ship, sends gameplay input, or uploads
state. It renders interpolated server snapshots and moves a local free camera
or follows a replicated body.

The camera is local presentation state. Throttled, best-effort **view hints**
may tell the server where the camera is so per-recipient interest management
can reduce egress; those hints never authorize gameplay or private data.
Chat, hailing, private panels, and player-slot conversion are outside the
initial spectator scope.

## 1. Role and authority

| State or action | Spectator client | Server |
|---|---|---|
| Session role | Receives assigned spectator role | Assigns and validates the role |
| Owned body / input sequence | None | No player slot is allocated |
| Physics and gameplay | Read-only presentation | Solely authoritative |
| Camera | Local free camera or follow target | Receives optional interest-only hints |
| Snapshots | Render/interpolate only | Generated per recipient |
| Gameplay commands | Not sent; any received command is rejected | Validated independently of camera state |
| Saves and replay | Never read snapshots as save state or input logs | Server owns exact state and replay records |

On join, the server sends the session id, spectator role, session policy, and
static identities needed by interested bodies on the reliable control stream,
followed by current dynamic keyframes. A reconnect receives a fresh keyframe;
it must not resume a player slot or reuse an old camera sequence as authority.
Converting a spectator into a player requires a separate explicit flow and is
not part of this specification.

Spectators must not be able to send player input, fire, hail, trade, quest,
dialogue, or session-policy commands. Server pause/warp remains shared and
server-owned. A rejected spectator command must not change simulation or save
state.

## 2. Read-only snapshot contract

Spectators use the same authority model as players, with a spectator-specific
interest set:

1. Static body identity is sent once on the reliable stream; dynamic state uses
   the adopted ADR-0016 snapshot representation.
2. Spawn, removal, dock/undock, merge, wreck, and other lifecycle events needed
   by the spectator are reliable. Snapshot absence alone never means removal.
3. The client drops stale/out-of-order snapshots, interpolates presentation
   transforms, and snaps or requests a fresh keyframe when skew is severe.
4. Wire snapshots never feed `PhysicsWorld` integration, prediction, saves,
   replay, or authoritative UI. A spectator cannot repair the world by
   exchanging hashes or averaging states.
5. Interest entry requires the static record and a complete current keyframe.
   Interest exit explicitly hides/removes the presentation object.
6. If exact resynchronization is needed, the server supplies a bounded,
   reassembled exact server state. The spectator never uploads a world, and a
   quantized snapshot is not a resumable save.

Only public replicated body data is available. Quest instances, reputation,
wallets, dialogue runtime, private market panels, direct hail metadata, and
other per-player state must never be included merely because a spectator
focused the associated body.

## 3. Camera control and view hints

The initial camera modes are:

- **Free camera:** local movement and orientation without world interaction.
- **Follow body:** local tracking of a currently replicated, publicly visible
  body. If that body is removed or leaves interest, return to free camera and
  explicitly remove or hide the followed presentation object.

Camera movement is applied locally without waiting for a server acknowledgment.
For interest management, the client may send a conceptual
`SpectatorView { session_id, sequence, camera_frame, focus_body? }` update.
This is a proposed contract, not an adopted wire layout. The server uses only
the latest valid hint to compute the spectator's area of interest.

View hints must be throttled, rate-limited, sequenced, and latest-wins. They
are suitable for lossy datagrams: an old or lost hint is corrected by a later
one and must not enter a reliable gameplay event stream. The server validates
session and body references, expires stale hints, and retains a bounded last
known area of interest. Missing or spoofed hints must never trigger an
unbounded full-world replication fallback or expose owner-only fields.

Camera hints are not simulation input, are not persisted in gameplay saves,
and cannot dock, select, damage, or otherwise manipulate a body. Player and
spectator interest calculations remain separate; there is no global
"near any ship" union.

## 4. Bandwidth and flow control

For recipients `i`, including players and spectators, approximate outbound
payload is:

```
sum_i(r_i * q_i * B_i) bytes/s
```

where `r_i` is snapshot rate, `q_i` bytes per replicated record, and `B_i` the
recipient's interest set. Each additional spectator adds replication and
encoding work approximately linearly for a fixed interest policy. Spectators
do not reduce the server's physics cost, which remains approximately `O(B^2)`
for all-pairs gravity, and per-spectator focus frames prevent blindly sharing
one encoded snapshot.

Using `coop.md`'s approximately 5.3 KB unculled 254-body snapshot, one full
snapshot stream at 15 Hz is about 0.64 Mbit/s. Four players plus four such
spectators would therefore be about 5.1 Mbit/s of payload before QUIC/IP
overhead, control events, retransmissions, or queue effects. This is a budget
example, not a capacity guarantee.

Spectator replication must use the same gates as player replication:

- Compute interest per recipient, with hysteresis and near/far update rates.
- Keep every datagram within the negotiated safe size; never fragment a QUIC
  datagram. Drop lower-priority bodies or use a bounded reliable-overflow path.
- Coalesce obsolete snapshot and view state with latest-wins semantics, while
  preserving reliable lifecycle/control events.
- Bound queues and memory. A persistently slow control consumer must be
  backpressured or disconnected without blocking simulation.
- Measure worst-case content, per-recipient encoding cost, p95 egress, server
  tick latency, and queue high-water marks before increasing session limits.

## 5. Required tests

| Area | Required coverage |
|---|---|
| Read-only authority | Spectator input, fire, hail, trade, quest, dialogue, chat, and session-policy messages are rejected without changing server state or saves. |
| Snapshot isolation | Stale, duplicate, reordered, and quantized snapshots affect presentation only; they never become physics input, prediction baselines, saves, or replay records. |
| Camera behavior | Free and follow cameras render correctly; followed-body removal falls back safely; camera movement alone causes no gameplay transition. |
| View-hint security | Spoofed, stale, excessive-rate, invalid-body, and large-area hints cannot expose private state, bypass validation, or cause unbounded replication. |
| Interest transitions | Entry sends static data plus a complete keyframe; exit explicitly removes the object; loss does not create ghosts from snapshot absence. |
| Privacy and lifecycle | Spectators receive only public data and public lifecycle events, including on late join and reconnect; direct hail and per-player panels remain absent. |
| Bandwidth budget | Repeat `coop.md`'s worst-case content budget with players and multiple spectators. Prove datagram size compliance and record egress, encoding cost, and queue growth. |
| Flow control and clocks | Lossy view updates coalesce safely; reliable control backpressure remains bounded; spectators cannot pause or warp the shared world. |
| Transport smoke | Exercise native QUIC and browser WebTransport join, snapshot, camera, disconnect, and reconnect paths. |

## 6. Acceptance gates

Spectator mode is ready only when authorization tests prove read-only access,
camera tests prove no simulation effect, and loss/slow-consumer tests cover
interest transitions. A worst-case bandwidth test must show bounded datagrams
and queues without claiming that the 1150 B datagram ceiling is a sustainable
bandwidth guarantee. Any adopted wire layout change requires the normal
protocol-version/ALPN update.

## Sources

- **[C]** `docs/research/coop.md`, especially authority/ownership, per-recipient
  interest management, bandwidth formulas, desynchronization, and flow control.
- **[P1]** `docs/adr/0009-networking.md`: authoritative server, presentation
  prediction limits, interest fallbacks, and ordering.
- **[P2]** `docs/adr/0016-net-protocol.md`: snapshot representation,
  quantization, interpolation, and snapshot-budget consequences.
- **[E6]** IETF, [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221.html):
  QUIC unreliable datagrams, reliable streams, and datagram size handling.
