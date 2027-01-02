# Online co-op architecture (v0.4+)

- **Status:** Research and proposed specification; no implementation.
- **Scope:** Small dedicated-server co-op sessions, including shared physics,
  per-player gameplay state, interest management, text chat, and hailing.
- **Baseline:** ADR-0009 and ADR-0016 are **Proposed**, not evidence that the
  network stack is implemented. PLAN-v0.3/v0.4 are also plans. This document
  resolves their co-op consequences; it does not amend their wire formats.

## 0. Recommendation

Use **one dedicated authoritative server per session**, with one shared
`PhysicsWorld` and server-owned gameplay state. Start with **two to four human
players per session** (`C = 4` is a test/product ceiling, not a measured server
capacity limit). Clients send validated intents and render server snapshots;
they never step the authoritative world. Use interpolation first and add only
bounded local-ship prediction later if measurements justify it.

Do **not** use deterministic lockstep for v0.4. Stellar's bitwise contract is
same-binary/same-target/fixed-input-sequence, not cross-machine equality, and
N-body chaos amplifies tiny arithmetic differences. Lockstep also makes every
player wait for the slowest input and conflicts with a shared session clock
([P1 D3], [P3 §§0,8–9], [E1–E3]).

Two constraints are prerequisites, not optional v0.5 polish:

1. **Per-recipient interest management must exist before combat-scale co-op.**
   ADR-0016 estimates a naive 254-body snapshot at about 5.3 KB, already over
   the 1150 B datagram budget. Its own consequences therefore require cull,
   multi-rate, or reliable-overflow handling. PLAN-v0.4's blanket deferral of
   interest management to v0.5+ must be read as deferring *advanced* interest
   management, not the minimum needed to make a snapshot fit ([P2 D2, Consequences],
   [P4 §1]).
2. **Quests, reputation, dialogue effects, combat, and economy must have one
   server-side owner.** A client may render UI and send intents, but must not
   send or apply authoritative quest flags, reputation deltas, wallet changes,
   damage, or market stock ([P4 §§0,2.4–2.5], [P6 §§3.2,4]).

## 1. Authority and session ownership

### 1.1 Authoritative server versus lockstep

| Property | Dedicated authoritative server (recommended) | Deterministic lockstep (rejected for v0.4) |
|---|---|---|
| State owner | Server integrates physics and gameplay once | Every client integrates the same world |
| Required determinism | Same server build/target and recorded input/event sequence | Bitwise equality across every client build and target |
| Latency | Each client is limited by its own connection | Session advances at the slowest player's input |
| Time warp | One session policy owned by the server | Normally one shared simulation clock; incompatible with independent warp |
| Join/reconnect | Server sends full state and resumes | Hard; requires a deterministic checkpoint and input history |
| Client trust | Server validates ownership, range, commands, and outcomes | Clients must agree on commands and state hashes |
| Failure recovery | Skew correction or full server-state transfer | Hash bisection plus authoritative reset; substantially more machinery |

Gaffer's client/server overview gives the same core rationale: the server owns
the world, clients approximate it, and prediction must remain subordinate to
server authority ([E1]). Its lockstep discussion identifies cross-platform
floating-point determinism and slowest-player waiting as the practical limits;
it suggests lockstep only for roughly 2–4 players even when determinism is
solved ([E2]). That player-count remark is not a capacity proof for Stellar.

### 1.2 Ownership table for co-op

| State | Authority and replication |
|---|---|
| Bodies, attachments, combat world state, session RNG | Shared server `PhysicsWorld`; replicated only as permitted by interest policy |
| `slot -> owned BodyId` and input sequence | Server session manager; clients can send intents only for slots they own |
| Market stock, shared NPCs, session clock/warp/pause | Server-owned shared gameplay state |
| Quest instances, reputation/NPC affinity, wallet, per-player dialogue runtime | Server-owned **per player**; replicate only to that player |
| Cargo hold | Server-owned ship state; a trade atomically updates wallet, hold, and market |
| Wire snapshots, `FrameOrigin`, interpolation, UI hints | Client presentation only; never authoritative input to physics or saves |
| Text chat | Server control-plane log; not physics state and not required in the gameplay save |

For the first co-op slice, quest instances and rewards are **per player**.
A shared world event may advance every eligible player once, using the server
event id/source sequence for deduplication; it must not grant duplicate rewards.
Crew-shared quests can be added later as an explicit policy, not by sharing a
mutable client object ([P7 §11], [P8 §10]).

## 2. Client-count and bandwidth scaling

Let `C` be clients, `B` replicated bodies/records, `r` snapshots per second,
and `q` average bytes per body per recipient. Full-replication outbound payload
is approximately:

```
C * r * q * B bytes/s
```

With per-recipient interest sets `B_i`, replace `C*B` by `sum(B_i)`. This is
linear in clients for a fixed world. It becomes quadratic in the cross-player
term when every added player is also replicated to every other player. It is
not correct to claim that every authoritative server is inherently quadratic;
the actual formula and interest sets matter ([E5]).

Using ADR-0016's approximately 5.3 KB full 254-body snapshot:

| Case | Per-client payload | Four-client aggregate payload |
|---|---:|---:|
| Full snapshot at 15 Hz | about 0.64 Mbit/s | about 2.54 Mbit/s |
| Full snapshot at 10 Hz | about 0.42 Mbit/s | about 1.70 Mbit/s |
| One 1150 B datagram at 15 Hz | about 0.138 Mbit/s | about 0.552 Mbit/s |

These are payload estimates before QUIC/IP overhead, reliable events, chat,
saves, and retransmissions. The 1150 B figure is a datagram size ceiling, not a
sustainable-bandwidth guarantee.

Consequences:

- **Physics cost is separate from replication.** The all-pairs gravity step is
  roughly `O(B^2)` per session and is not reduced by culling client updates.
  Adding ships, suits, and torpedoes increases `B`; multiple sessions on one
  process also multiply this cost.
- **Interest encoding costs `O(C*B)` at snapshot cadence.** Per-client focus
  frames prevent blindly reusing one shared encoded body for every recipient;
  benchmark this rather than assuming the tanks shared-body trick still applies
  ([P2 D2], [P9 §2]).
- **Four players is an initial ceiling, not a scaling claim.** Raise it only
  after measuring server tick p95, egress, encoding cost, and queue growth.
  Larger populations belong in separate session instances/shards, not an
  unbounded single world.
- **Test worst-case content, not just 254 bodies.** The v0.4 review calls out
  4 ships x 24 modules, 32 torpedoes, and 8 markets as outside the original
  budget spike ([P6 §4]). Include those records in the co-op budget test.

## 3. Interest management policy

Interest management filters **what a recipient is sent**; it never removes
bodies from the authoritative simulation and never replaces server validation.
Photon's object/behaviour interest and send-priority models are useful precedents
for per-client filtering and different update rates ([E4]).

### 3.1 Recipient classes

- **Always interested:** the recipient's own ship; other crew ships as small
  always-replicated summaries/bodies; the current focus body; the active hail
  target; and a docked station while its UI is open.
- **Spatially interested:** bodies in the recipient's active-frame/camera area
  of interest, nearby projectiles, and mission-relevant objects. Near objects
  update every snapshot; far objects use lower-rate updates or the reliable
  overflow path.
- **Owner-only:** that player's quest, reputation, wallet, dialogue, and private
  market panels. Never broadcast the complete per-player `GameState`.
- **Reliable lifecycle events:** spawn, removal, dock/undock, merge, wreck, and
  other state-corrupting events go to clients that currently need them. Do not
  infer removal merely because a body disappeared from a lossy snapshot.

Do not use a global “near any ship” union for every recipient. A distant
teammate would then pull the whole system into every client's snapshot. Compute
interest per recipient, with hysteresis to avoid enter/exit churn.

### 3.2 Wire and transition rules

1. Send static identity once on the reliable stream; send dynamic state using
   ADR-0016's focus-relative quantization.
2. On interest entry, send the static record plus a complete current keyframe
   before relying on later updates. On interest exit, explicitly hide/remove the
   presentation object; do not leave a frozen body looking alive.
3. Keep datagrams self-contained and at most the negotiated safe size. **Never
   fragment a QUIC datagram**; RFC 9221 explicitly requires applications to
   handle size limits ([E6] §§1,5.4). Drop lower-priority bodies or use the
   reliable `ServerStateStream` fallback instead.
4. Bound state queues with latest-wins coalescing. Reliable chat/events cannot
   be coalesced or dropped; a persistently slow control consumer must be
   disconnected or backpressured without blocking the simulation.
5. Treat interest filtering as information hiding where appropriate, but never
   as anti-cheat. The server still validates every command.

The base protocol is ADR-0016, not the different delta/keyframe proposal in
`net-quantization.md` §§3–5. If delta encoding, acknowledged baselines, or
reliable periodic keyframes are later adopted, freeze that in an ADR and bump
the protocol version; do not mix both schemes accidentally ([P2], [P9]).

## 4. Chat and hailing

### 4.1 Text chat

Use the **reliable ordered control stream**, not input/state datagrams. Chat is
low-rate, must not be silently lost, and tolerates ordered-delivery latency.
QUIC provides reliable streams alongside unreliable datagrams on one connection
([E6] §1).

A minimal message contract is:

- Client to server: `ChatSend { request_id, channel, target, text }`.
- Server to recipients: `ChatMessage { message_id, sender_slot, channel, target, text }`.
- The server assigns `message_id` and `sender_slot`; a client-supplied sender or
  impersonated slot is ignored/rejected. `request_id` deduplicates retries.
- Session chat goes to crew members. Direct/hail chat goes only to the validated
  participants. Other clients receive neither the text nor targeting metadata.

Starting abuse limits, tunable outside the deterministic simulation:

- maximum 512 UTF-8 bytes per message;
- token bucket of 4 messages/s with burst 8 per connection;
- session-wide cap of 20 messages/s;
- ordinary violations receive `Notice`; persistent abuse can close the connection.

These are initial control-plane policy values, not physics constants. Chat rate
limiting uses server wall-clock control time and continues while physics is
paused. `server_step` may be diagnostic, but chat ordering comes from the reliable
stream and `message_id`, not from simulation progress. Do not put free-form chat
into the dialogue parser or save an unbounded chat history.

Voice/audio transport remains out of scope. A later voice design needs a separate
real-time media plan; it should not be approximated by posting audio frames on
the ordered gameplay stream.

### 4.2 NPC/station and ship hailing

Hailing is an authoritative gameplay command, separate from free-text chat:

1. Client sends `HailRequest { request_id, hailable_id, target_body }` on the
   reliable stream.
2. At a server substep boundary, validate slot ownership, current f64
   barycentric range, docking state, cooldown, one-session rule, faction band,
   and quest state. Render transforms and stale `HailAvailable` hints are not
   authority ([P7 §6], [P8 §6]).
3. Server emits reliable `HailRefused` or `Hailed`/dialogue events. Refusals are
   authored content outcomes, not ad-hoc client UI branches.
4. For dialogue choices, send `DialogueChoice { request_id, session_id, choice_id }`.
   The server owns the per-player dialogue runtime and applies quest,
   reputation, NPC-affinity, and reward effects. The client owns only transient
   presentation state.
5. Undocking, target destruction, leaving range where required, load, or session
   end closes the session as `interrupted`; already-applied effects are not
   rolled back ([P7 §§2.3,6,8]).

Player-to-player hail text is delivered only while the server-validated hail is
active. Hailing cooldowns use server simulation steps; chat spam limits use
control-plane wall time. Multiple players may have independent dialogues with
the same NPC unless content explicitly says otherwise.

Reliable streams preserve order only within a stream. Cross-channel order between
`StateFrame` datagrams and hail/event streams is not guaranteed, so clients must
treat UI hints as advisory and accept the server's validated refusal/event.

## 5. Determinism and desync policy

### 5.1 Three different meanings of “desync”

1. **Server replay/save self-consistency:** required. Replay must use the same
   binary, target/feature set, initial ordered state, `StepConfig`, fixed `dt`,
   resolved per-substep inputs, event order, and RNG state. The state hash is a
   diagnostic for this layer. Before v0.4 gameplay ships, extend canonical
   hashing beyond physics to every authoritative gameplay section in stable
   order, including content digest, ids, counters, and RNG state ([P3 §§7–9]).
2. **Client versus server skew:** expected. Quantization, interpolation delay,
   and latency are not physics divergence. Drop stale/out-of-order snapshots,
   slew the render clock, snap past the threshold, and request a full resync on
   sustained severe lag ([P2 D4]).
3. **Client-versus-client physics divergence:** not a supported operating mode.
   Never exchange lockstep hashes or try to repair clients by averaging their
   states. If server self-hash verification fails, end the unverified session
   with diagnostics and restore/replay from the last verified server snapshot;
   do not continue silently.

A hash cannot resynchronize a client by itself. Resync is a fresh, server-owned,
unquantized f64 `SaveTransfer` containing physics and gameplay sections. Chunk
and bound that transfer for reassembly; clients never upload a world. Wire
`StateFrame` data must never feed physics, saves, replay, or prediction.

### 5.2 Clock, warp, and prediction

- `server_step` is the canonical simulation clock; `sim_time_s` is diagnostic.
- Offline single-player warp remains local. A networked session has one
  server-owned warp/pause policy, delivered as a reliable `SessionPolicy` event;
  one client cannot accelerate or pause the shared world by claiming warp.
- Input levels remain latest-wins with sequence validation. Discrete actions need
  explicit exactly-once semantics: either reliable request ids or monotonic
  counters processed by the full received delta, bounded and rate-limited.
  “Fire once if the counter changed” is insufficient when two presses occur
  between received datagrams.
- `applied_seq` acknowledges input integration, not snapshot receipt. Do not
  reuse it as a delta-snapshot acknowledgement without a separate field and
  protocol decision.
- v0.4 remains interpolation-only for authoritative simulation. Later prediction
  may cover only the local ship against a server f64 baseline, reconcile with
  `applied_seq`, and ease a visual correction. Full client N-body prediction is
  prohibited; quantized wire state is never a prediction baseline ([P1 D4],
  [P2 D3–D4], [E1]).

## 6. Recommended v0.4+ sequence

1. **Freeze contracts and ownership first.** Reconcile the interest-management
   deferral with ADR-0016's measured 5.3 KB problem; choose the base quantization
   scheme; write the shared/per-player ownership table; extend `content_digest`
   to gameplay-affecting module, terrain, quest, faction, and economy content.
   Protocol layout changes bump `PROTOCOL_VERSION`/ALPN; semantic content changes
   bump the digest intentionally.
2. **Protocol and worst-case budget gate.** Add session slots, per-player state,
   reliable request ids/events, chat/hail message types, and lifecycle events to
   the protocol tests. Measure pessimistic 254-body plus 4 x 24 modules, 32
   torpedoes, and 8 markets. Prove every datagram fits without fragmentation or
   exercise the reliable overflow path.
3. **Authoritative multi-slot server.** Implement slot ownership, fixed-step
   input application, server-validated fire/hail/trade/quest commands, atomic
   gameplay transitions, and server-owned saves containing every authoritative
   section. Run headless loss/duplicate/reorder and spoofed-ownership tests.
4. **Client link plus minimum interest management.** Add lobby/join/late-join,
   interpolation, per-recipient interest sets, lifecycle transitions, and full
   resync. Pass a two-client native QUIC smoke test and browser WebTransport
   smoke test before expanding content.
5. **Combat/economy co-op vertical slice.** Replicate only the required combat
   and market subsets; validate fire and damage on the server; deduplicate shared
   world events per player; make trades atomic. Document that no prediction means
   server-RTT-late hit registration until a later prediction phase ([P6 §3.2]).
6. **Text chat and hailing.** Add rate limiting, sender authentication by
   connection, direct-message permissions, server-validated range/docking/
   cooldown/faction checks, and per-player dialogue effects. Test spam, spoofing,
   duplicate requests, pause/warp, undock, target destruction, and load.
7. **Four-client soak and hardening.** Inject loss/reordering, slow consumers,
   reconnects, late joins, and mid-combat save/resume. Record snapshot bytes,
   egress, server tick p95, interest-encoding cost, and queue high-water marks.
   Keep `C = 4` until those results support a higher ceiling.
8. **Only then consider v0.5+ optimizations.** Bounded local-ship prediction,
   ADR-approved delta compression, voice, larger session shards, and horizontal
   scaling are separate measured projects. Lockstep is not the default fallback.

## 7. Trap register

- **Quantized feedback loop:** decoded wire state becomes a new physics initial
  condition, injecting error that chaos amplifies. Keep wire and save types distinct.
- **False cross-platform determinism:** `f64` precision is not bitwise portability;
  libm, FMA/target flags, parallel reductions, and unordered iteration can all
  change results ([P3 §§2–6]).
- **Wall-clock simulation:** frame-rate-dependent step accumulation and input
  sampling are not a replayable network input log. Use fixed server steps and a
  recorded resolved-input/event sequence.
- **Snapshot overflow:** a full 254-body snapshot does not fit one datagram;
  datagrams cannot be fragmented. Per-client focus also multiplies encoding work.
- **Interest as authority:** culling updates does not cull simulation or permit
  clients to command unseen/unowned bodies.
- **Unbounded queues:** “never block the sim” with an unbounded channel can become
  unbounded memory under a slow client. Bound state queues and handle reliable
  backpressure explicitly ([P1 D4]).
- **Counter ambiguity:** a changed monotonic counter does not by itself define
  how many lost presses to replay; duplicates must produce delta zero.
- **Reliable-stream head-of-line blocking:** full-state firehoses and chat share
  congestion/control resources. Use reliable streams for correctness, not as an
  unlimited snapshot firehose.
- **Interest transition bugs:** missing keyframes, stale frozen objects, or
  snapshot-absence despawning cause ghosts and disappearing teammates.
- **Gameplay ownership blowout:** separate quest, script, physics, and economy
  writers cause duplicate rewards and double-spend; use one server manager and a
  field-ownership table ([P4 §0], [P6 §4]).
- **Content drift:** physics-only digest coverage is insufficient once modules,
  terrain, quests, factions, and economy affect a shared session.
- **Save/resync ambiguity:** a quantized render snapshot is not a resumable save;
  late join/resync needs the complete exact server state and gameplay sections.
- **Capacity overclaim:** interest management reduces recipient traffic, not the
  `O(B^2)` physics cost or the cost of running many sessions on one server.

## Sources

### Project sources

- **[P1]** `docs/adr/0009-networking.md`, especially D2–D6: transport/message
  classes, authoritative-server decision, prediction, interest fallbacks, and
  sequencing.
- **[P2]** `docs/adr/0016-net-protocol.md`, D1–D5 and Consequences: wire shapes,
  quantization, 15 Hz/interpolation, desync, and snapshot-budget consequences.
- **[P3]** `docs/research/determinism.md`, §§0,2–9: determinism scope, ordering,
  build/RNG traps, replay, and desync meanings.
- **[P4]** `docs/PLAN-v0.4.md`, §§0–3: headless gameplay authority, hailing,
  economy, deferrals, and sequencing.
- **[P5]** `docs/PLAN-v0.3.md`, §§1–2 and Waves 3–6: initial two-client scope,
  networking acceptance tests, and interest/prediction deferrals.
- **[P6]** `docs/PLAN-v0.4-review.md`, §§3.2 and 4: combat replication, content
  digest, server fire authority, worst-case content, and ownership risks.
- **[P7]** `docs/research/quests.md`, §§2,6,8,11: dialogue/hailing, transient
  sessions, saves, and per-player co-op state.
- **[P8]** `docs/research/factions.md`, §§6 and 10: hail validation flow and
  server-authoritative per-player reputation.
- **[P9]** `docs/research/net-quantization.md`, §§0–8: alternative delta/keyframe
  proposal, per-client-focus cost, divergence warning, and budget-spike gates.
  Its proposal is not treated as adopted over ADR-0016.

### External sources

- **[E1]** Glenn Fiedler, [What Every Programmer Needs to Know About Game
  Networking](https://gafferongames.com/post/what_every_programmer_needs_to_know_about_game_networking/):
  client/server authority, interpolation, and bounded client prediction.
- **[E2]** Glenn Fiedler, [Snapshot Interpolation](https://gafferongames.com/post/snapshot_interpolation/):
  floating-point/lockstep limits, slowest-player waiting, and snapshot delay.
- **[E3]** Glenn Fiedler, [Deterministic Lockstep](https://gafferongames.com/post/deterministic_lockstep/):
  exact determinism requirements and reliable-ordered input hitches.
- **[E4]** Photon, [Interest Management and Area of Interest](https://doc.photonengine.com/fusion/v2/manual/advanced/interest-management):
  per-client object/behaviour filtering and send priority.
- **[E5]** Netick, [Interest Management](https://netick.net/docs/2/articles/interest-management):
  vendor overview of area-of-interest filtering and replication growth.
- **[E6]** IETF, [RFC 9221: An Unreliable Datagram Extension to QUIC](https://quicwg.org/datagram/rfc9221.html),
  especially §§1 and 5.4: reliable streams plus unreliable datagrams and the
  prohibition on datagram fragmentation.
