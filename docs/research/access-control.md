# Research: session and content access control

- **Status:** Proposed implementation specification; no code in this document.
- **Authority:** Builds on `session-manager.md`, `server-authority.md`,
  `spectator.md`, `server-saves.md`, `mod-loader.md`, `content-versioning.md`,
  and `tls-handshake.md`.
- **Scope:** Dedicated-server sessions over native QUIC and browser
  WebTransport, plus locally supplied game content. Player-hosted authority,
  client-uploaded worlds, and peer-to-peer sessions are excluded.

## 1. Security model

Access control is a server-side decision, not a client UI or input hint. Use
an explicit principal and a default-deny rule for every session, simulation,
save, replication, and content operation.

The binding connection identity is:

```text
(session_id, connection_epoch, recipient_role, slot_id?)
```

A transport connection, a valid `Hello`, and an admitted session are distinct
states. `Welcome` binds the admitted identity; later commands must be checked
against the current epoch and role. A session code, slot number, ALPN, TLS
server certificate, or `content_digest` is not by itself user authentication.

The current v0.3 development/LAN model does not authenticate clients with
accounts or TLS client certificates. It provides admission, slot ownership,
and resume capabilities only. Before exposing a deployment beyond a trusted
LAN, the operator must add an explicit credential/authorization policy; this
is an upgrade path, not a claim that the current wire protocol has accounts.

## 2. Roles

| Role | Trust and meaning |
|---|---|
| **Server operator** | Local, trusted controller of the dedicated server. Configures sessions, selects content, and performs authoritative save/load operations. It is not a network client role. |
| **Player** | An admitted client bound to a server-assigned player slot. May control only its owned slot through the current connection epoch. |
| **Spectator** | An admitted read-only recipient. Receives public replicated state and may send only bounded camera/view hints; it owns no player slot. |
| **Content author / mod supplier** | A local content provider who supplies manifests, data, and scripts. Authorship does not grant network, filesystem, process, or server-operator privileges. |
| **Anonymous transport peer** | A peer that has opened a transport but has not completed admission. It has no session or content permissions. |

There is no player-host role in this scope. A client cannot acquire operator
authority by hosting, joining, or supplying content.

## 3. Permission matrix

“Conditional” means the stated server check must succeed; possession of a
message or a session code is insufficient.

| Capability | Operator | Player | Spectator | Content author | Anonymous peer |
|---|---|---|---|---|---|
| Create, configure, pause, warp, or retire a session | Allowed | Denied | Denied | Denied | Denied |
| Fresh join | Operator-controlled | Conditional: valid admission, matching content, capacity, and a free slot | Conditional: valid admission as spectator, with no player slot | Denied | Denied until admitted |
| Resume a player slot | Server recovery only | Conditional: unexpired, single-use capability bound to that session and slot | Denied; spectator reconnect is separate | Denied | Denied |
| Send gameplay input or edges | Server-controlled | Owned slot and current epoch only | Denied | Denied | Denied |
| Send camera/view hints | Server-controlled | Not a substitute for input | Own current spectator epoch only | Denied | Denied |
| Receive public session state | Allowed | Allowed, with normal interest rules | Allowed public projection only | No network access by virtue of authorship | Denied before admission |
| Receive player-private state | Allowed | Own authorized state only | Denied | Denied | Denied |
| Request a persistent save | Allowed | Conditional: server-owned, authorized save slot and session policy | Denied | Denied | Denied |
| Read or load an authoritative server save | Allowed | No arbitrary read/load | Denied | Denied | Denied |
| Select, install, or hot-reload server content | Allowed | Denied | Denied | Supply a candidate only; no direct installation | Denied |
| Execute content | Only as part of the operator-selected, validated `ContentSet` | Consume replicated results; no direct world mutation | Consume public replicated results only | Supply validated code/data, not host access | Denied |

A player's local export of a received transfer envelope is a separate local
operation. It cannot overwrite a server save or be uploaded as authoritative
state.

## 4. Enforcement points

### 4.1 Transport and admission

1. **TLS/transport adapter:** authenticate the server, enforce ALPN/version
   and WebTransport Origin/path policy, and reject setup over 0-RTT. TLS server
   authentication does not authorize a user or slot.
2. **Session manager:** require `Hello` before `JoinSession`; validate protocol,
   content digest, session code, capacity, requested role, and slot state before
   allocation. A mismatch produces refusal and no `Welcome` or session routing.
3. **Atomic admission:** allocate a free player slot or a spectator recipient
   atomically. `Welcome` establishes the current epoch and role. No input or
   snapshot routing is enabled before then.
4. **Resume:** use an opaque cryptographic capability bound to
   `(session_id, slot_id)`, with expiry, single-use validation, and only its
   hash retained. Concurrent resumes have one winner. A session code or
   requested slot cannot take over an occupied slot. Adding resume fields or
   role messages requires the normal versioned protocol change.

### 4.2 Command dispatch and simulation

- The session manager/runner authorizes every command against the authenticated
  epoch, role, and owned slot. Unknown, stale, duplicate, or cross-session
  identities are ignored or rejected without partial mutation.
- Input validation additionally checks sequence/step windows, ranges,
  non-finite values, and message sizes. Client state, world blobs, and save
  uploads are never accepted as simulation input.
- Spectator input, fire, hail, trade, quest, dialogue, chat, pause/warp, and
  save/load commands are rejected before they reach gameplay or storage.
  View hints affect interest only and cannot grant private data or world
  mutation.
- The client `NetMode` gate is defense in depth: a network client cannot step
  the authoritative world or install a server save. It does not replace server
  checks.

### 4.3 Replication and privacy

- Build outbound state per recipient. Spectators receive only public replicated
  bodies and public lifecycle events; quest instances, wallets, reputation,
  dialogue runtime, private panels, and direct-hail metadata remain excluded.
- Interest management and view hints may select public data but may not expand
  authorization or trigger an unbounded full-world fallback.
- Join/resync `SaveTransfer` is sent only to an admitted recipient and is used
  for presentation/reset, never as a client-authoritative world upload.

### 4.4 Server saves

- The dedicated server alone owns the authoritative save store. Save paths
  must be confined to the server save root; client-supplied paths and world
  payloads are rejected.
- A player save request is limited to an authorized server-owned slot under
  session policy. Authoritative load is operator-controlled in v0.3; a future
  `LoadRequest` requires an explicit authorized, versioned protocol decision.
- Load into staging and validate schema, content identity, finite values, and
  references before an atomic simulation-boundary swap. Failure leaves the
  live world and previous good save unchanged.

### 4.5 Content loading and execution

- The operator selects the resolved `ContentSet`; a mod supplier can propose
  content but cannot directly install or reload it on a server.
- Discovery requires an explicit manifest. Confine normalized paths to the
  content root and reject absolute paths, `..` escapes, and symlink escapes.
  Validate dependencies, schemas, API profiles, data references, script
  headers, size/count budgets, and duplicate/conflicting IDs before swap.
- Scripts receive no filesystem, network, process, wall-clock, or ambient-RNG
  functions. Expose only typed, stable-ID bindings and host-owned typed
  effects; the host applies effects at fixed-step boundaries with resource
  limits and rollback on failure.
- `content_digest` and `source_hash` are compatibility/identity guards, not
  signatures or authorization credentials. Remote clients cannot select a
  different server content set by claiming a digest.
- A candidate is installed atomically only after complete validation; any
  failure preserves the last-good set. Release/web builds use the same validator
  without a filesystem watcher.

## 5. Required tests

Use fake clocks/transports for manager tests, then repeat admission and role
checks over loopback QUIC and WebTransport.

### Session and role authorization

- **Admission:** wrong first message, duplicate `Hello`, wrong version/digest/
  code, malformed frames, full capacity, and pre-`Welcome` traffic produce no
  routing or world mutation.
- **Player ownership:** inputs for another slot, another session, an old epoch,
  or an invalid range/sequence are rejected without changing authoritative
  state. A player cannot request operator session policy.
- **Spectator read-only enforcement:** input, fire, hail, trade, quest,
  dialogue, chat, session-policy, save/load, and world-upload messages are
  rejected without changing simulation or saves. View hints cannot expose
  private state or cause unbounded replication.
- **Resume:** valid capability rebinds only its bound slot; wrong session,
  wrong slot, expired, duplicate, replayed, and concurrent capabilities cannot
  steal or release another owner's slot.
- **Operator boundary:** network players, spectators, and content authors
  cannot configure, retire, pause/warp, load, or install content as the
  operator.

### Privacy, saves, and transport

- Spectator late join/reconnect receives public data only; player-private
  sections and direct metadata are absent from snapshots, reliable events,
  and transfers.
- A client cannot upload a world, load an arbitrary server save, overwrite a
  server slot, or traverse the save root. Invalid slots and malformed or
  oversized requests are rejected atomically.
- Failed save/load validation leaves the previous world and save readable;
  operator load resumes without stale input or duplicate edges.
- Native QUIC and browser WebTransport enforce identical role and admission
  decisions; failed authentication never enables input or snapshot routing.
- The `NetMode` gate prevents a network client from stepping authoritative
  simulation, and architecture checks preserve the server/physics boundaries.

### Content authorization and sandboxing

- Content authors cannot directly install, reload, or invoke operator-only
  server operations; an operator-selected candidate is the only live set.
- Reject absolute/parent-escaping paths, symlink escapes, malformed manifests,
  duplicate IDs/content, dependency cycles, missing providers, invalid data,
  unsupported APIs, and oversized content without partial installation.
- Verify filesystem, network, process, wall-clock, ambient-RNG, and module
  imports are unavailable to scripts. Operation/resource limits are enforced,
  binding failures do not panic the host, and failed hooks roll back commands.
- A bad candidate keeps the complete previous `ContentSet`; a good candidate
  swaps once at a fixed-step boundary. A content-digest mismatch is refused at
  admission and never treated as permission to load different content.
- Replay/save identity checks reject changed resolved scripts/data or source
  hashes rather than silently running different behavior.

## 6. Current gaps and rollout

The current `stellar/1` wire API does not yet contain the complete join/resume
role contract, and client token authentication remains an upgrade path. The
spectator and resolved mod-loader designs are also proposed. Implement the
shared server-side authorization checks first, then version any wire additions;
keep production exposure gated on an explicit deployment credential policy.

## Sources

- `docs/research/session-manager.md`
- `docs/research/server-authority.md`
- `docs/research/spectator.md`
- `docs/research/server-saves.md`
- `docs/research/multiplayer-save.md`
- `docs/research/mod-loader.md`
- `docs/research/content-versioning.md`
- `docs/research/tls-handshake.md`
- `docs/adr/0009-networking.md`
