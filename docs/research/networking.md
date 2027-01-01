# Research brief: Stellar networking (inspired by `tanks`)

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of `stellar_net` / `stellar_server` / `stellar_client`.
Evidence: every claim about tanks cites a path under `~/src/tanks`. Stellar
claims cite `~/src/stellar`. Where tanks has no feature, this says so
explicitly rather than inventing one.

---

## 1. What tanks actually does

### 1.1 Transport: QUIC (native) + WebTransport (browser), one connection

- **QUIC via `quinn` 0.11** (TLS 1.3 via rustls, `ring`), one UDP port
  (default `47654`): `Cargo.toml:57-69` (workspace deps),
  `crates/tanks_net/src/endpoint.rs` (`server_endpoint` / `client_endpoint`),
  `crates/tanks_net/Cargo.toml:31-38` (native-only endpoint module).
- **WebTransport (HTTP/3) via `wtransport`** on the next UDP port
  (`47655`, `TANKS_WT_PORT`): `crates/tanks_server/src/main.rs` (binds both
  endpoints alongside, feeds the *same* `Manager`),
  `crates/tanks_server/src/webtransport.rs` (module docs: one incoming
  WebTransport session == one client connection; reliable bidirectional
  stream + datagrams, same wire protocol).
- **No raw UDP socket code, no TCP, no custom reliability layer.** QUIC
  provides transport security, congestion control, ACKs, retransmission
  and ordering for streams; datagrams provide unreliable, unordered,
  message-boundary-preserving delivery. The app builds *two delivery
  classes on top of one QUIC connection* — it does not implement
  reliability itself. See `NETCODE.md:40-56` and
  `crates/tanks_net/src/protocol.rs:1-15`.
- Security posture is dev-grade by design: the server mints a fresh
  self-signed certificate per boot and native clients skip verification
  (`crates/tanks_net/src/endpoint.rs:1-11`, `SkipServerVerification`);
  browsers pin the cert hash instead
  (`crates/tanks_server/src/webtransport.rs:16-27`). A PKI / token
  handshake is noted as the upgrade path, not implemented.
- Version gating is at the handshake: `PROTOCOL_VERSION` (23) is baked
  into `ALPN = b"tanks/23"`, so a mismatched build cannot complete the
  TLS handshake (`crates/tanks_net/src/protocol.rs:107-114`,
  `NETCODE.md:10-14`). A `content_digest` (hash of tuning defaults +
  campaign boards + `SIM_RULES_VERSION`) is additionally exchanged in
  `Hello` and mismatches are refused with `Fatal`
  (`NETCODE.md:147-150`, `crates/tanks_client/src/lib.rs:166-175`).

### 1.2 Reliability classes: streams vs datagrams, no app-level retransmit

| Class | Carries | Guarantee |
|---|---|---|
| Reliable, ordered — one bidirectional QUIC stream (`ClientControl` / `ServerControl`) | lobby, `StartMission` (incl. board), shop/market, `Event(ReliableEvent)` (e.g. `TankDestroyed`), `GameOver`, `Fatal`/`Notice` | never dropped, in order |
| Unreliable datagrams (`InputFrame` / `StateFrame`) | per-tick input; per-snapshot full world + cosmetics | lossy, unordered; superseded by the next tick |

Sources: `NETCODE.md:40-56`, `crates/tanks_net/src/protocol.rs:1-15`.
Cross-channel order is **not** guaranteed and the design accepts that:
"anything whose loss would corrupt state must ride the reliable channel;
anything a later tick supersedes rides datagrams"
(`NETCODE.md:54-56`).

How correctness survives loss, without retransmission:

- **Sequence numbers are reconciliation, not ACKs.** `InputFrame.seq`
  increments once per predicted sim tick (120 Hz)
  (`crates/tanks_net/src/protocol.rs:1093-1100`). The server echoes
  `StateFrame.applied_seq` — stamped only when a tick *integrates* the
  input, not when the datagram arrives
  (`crates/tanks_server/src/sim_runner.rs:152-170, 498-526`;
  `crates/tanks_net/src/protocol.rs:1733-1743`). The client drops
  history `<= applied_seq` and replays the rest
  (`crates/tanks_ui/src/net/replication.rs:297-320`).
- **Stale/replay rejection is a high-water mark:** the server keeps
  `last_seq` and only replaces `latest` when `frame.seq >= last_seq`
  (`crates/tanks_server/src/sim_runner.rs:484-511`).
- **Latest-wins levels:** drive/aim are levels; a lost input costs one
  tick, and the server reuses the last command
  (`crates/tanks_server/src/sim_runner.rs:518-525`).
- **Edge presses survive as monotonic counters** (`fire_count`,
  `mine_count`, `blink_count`, `airstrike_count`): the server fires
  once per counter advance, so a dropped datagram never swallows a
  press and a duplicate never double-fires
  (`crates/tanks_net/src/protocol.rs:1060-1091`,
  `crates/tanks_server/src/sim_runner.rs:528-546`,
  `NETCODE.md:48-52`).
- **Existence is stated, never inferred** for tanks: removal is the
  reliable `TankDestroyed{net_id}` event; snapshot absence is only a
  backstop for short-lived families
  (`NETCODE.md:62-65`).

### 1.3 Message framing and codec

- **postcard** (compact serde, positional, non-self-describing) for
  everything (`Cargo.toml:63-64`,
  `crates/tanks_net/src/codec.rs:1-9`). Positional encoding is why any
  wire change must bump `PROTOCOL_VERSION` + `ALPN` together
  (`crates/tanks_net/src/protocol.rs:24-107` version history,
  `NETCODE.md:158-160`).
- **Stream framing:** `u32` LE length prefix + postcard body;
  `StreamDecoder` is a pull-parser tolerant of partial feeds
  (`crates/tanks_net/src/codec.rs:35-80`); `MAX_FRAME_LEN` = 1 MiB
  abuse guard (`crates/tanks_net/src/codec.rs:12`).
- **Datagram framing:** one leading tag byte (`DatagramKind::Input = 1`,
  `State = 2`); QUIC preserves message boundaries so no length prefix
  is needed (`crates/tanks_net/src/codec.rs:82-95`,
  `crates/tanks_net/src/protocol.rs:1749-1765`).
- **Hot fields are quantized at the codec boundary only** — a single
  source of truth in `quant.rs` (256 sub-units/tile positions, u8
  headings, …), with in-memory state staying plain floats
  (`crates/tanks_net/src/quant.rs:1-35`,
  `crates/tanks_net/src/protocol.rs:1111-1120`). The budget guard is a
  test: a pessimistic full snapshot must fit one datagram (~1150 B
  pre-MTUD, currently ~1090 B)
  (`NETCODE.md:143-147`, `crates/tanks_net/tests/snapshot_budget.rs`).
- **Shared-body trick:** the server serializes the per-client-invariant
  state body once per snapshot and only the 4-byte `applied_seq` prefix
  varies per recipient (`crates/tanks_net/src/codec.rs:100-131`).
- **Snapshot ≠ save.** A snapshot is quantized and datagram-sized; a
  `WorldSave` is unquantized, complete, and read back by the sim
  itself. Both are generated from one replication registry
  (`with_replicated_families!`) so a missed traversal site is a compile
  error (`NETCODE.md:96-127`).

### 1.4 Server model: dedicated, authoritative, one sim per session

- **Dedicated server**, multi-session: `crates/tanks_server/src/main.rs`
  binds QUIC + WebTransport; `session::Manager` owns a
  `HashMap<code, Session>` with a session ceiling and one-save-per-session
  exclusivity (`crates/tanks_server/src/session.rs:567-630, 651, 750-751`).
- **Authoritative:** the dedicated server runs the one true sim;
  clients send input, replicate the server's world, and predict only
  their own tanks (`NETCODE.md:7-10`). The client *cannot* step the sim:
  the sim tick is structurally gated on `NetMode::Local`
  (`NETCODE.md:70-76`, `crates/tanks_ui/src/net/mod.rs`).
- **One sim per session on its own thread:** `sim_runner.rs` owns a
  headless Bevy `App` with only `SimPlugin`, advances virtual time by
  exactly one tick per `app.update()`, and pushes `StateFrame`s to every
  connection (`crates/tanks_server/src/sim_runner.rs:1-14, 189-220`).
  A separate `director` task decides mission flow
  (`crates/tanks_server/src/director.rs`, `NETCODE.md:266-270`).
- **Transport-agnostic lobby:** `crates/tanks_server/src/lobby.rs` routes
  messages; `conn.rs` (QUIC) and `webtransport.rs` are thin socket glue
  around it. Outbound channels are unbounded `mpsc` so the sim never
  blocks on a slow socket (`crates/tanks_server/src/conn.rs:1-14, 35-45`).
- **Client link on a background thread:** a dedicated OS thread runs a
  1-worker tokio runtime; Bevy talks to it over crossbeam channels
  (`crates/tanks_client/src/lib.rs:1-12, 104-140`). Nothing in the game
  loop blocks on the network.
- **Saves are server-owned:** the director/runner writes periodic
  mid-mission `WorldSave`s (every 2 s) because clients simply vanish;
  clients only browse/resume (`NETCODE.md:169-195`,
  `crates/tanks_server/src/saves.rs`).

### 1.5 How the game uses it (input, state sync, interest management)

- **Input:** one `InputFrame` per predicted 120 Hz tick, one shared
  `seq` per connection carrying commands for every owned seat
  (split-screen); server rejects commands for slots the connection
  does not own (`crates/tanks_server/src/sim_runner.rs:484-511`,
  `NETCODE.md:86-94`).
- **State sync:** server ticks at 120 Hz, broadcasts a full snapshot
  every 4th tick (~30 Hz) plus the final frame
  (`crates/tanks_server/src/sim_runner.rs:21-30`, `NETCODE.md:21-26`).
  Client render clock runs a fixed, jitter-adaptive delay behind the
  newest snapshot and *slews* (±5 %) rather than snapping, interpolating
  between two snapshots (`NETCODE.md:26-33`,
  `crates/tanks_ui/src/net/replication.rs:36-45`).
- **Prediction:** `send_and_predict` runs the *same* movement kernel
  and fixed dt the server uses, then reconciles against `applied_seq`,
  replaying un-integrated inputs; corrections are absorbed into a
  decaying `visual_offset` (eased ~100–150 ms, snap only > 2 tiles)
  (`NETCODE.md:78-84`, `crates/tanks_ui/src/net/input.rs:123-223`,
  `crates/tanks_ui/src/net/replication.rs:175-190, 351-364`).
- **Interest management: none.** There is no AoI/visibility filtering
  anywhere in the repo (grep for interest/AoI finds nothing in net
  code); every client receives the *full* snapshot, and the datagram
  size budget (~1150 B) is the only scaling lever. This is acceptable
  for tanks (small board, ≤12 entities per family) and is **the part
  Stellar cannot copy blindly** — see §3.

---

## 2. The determinism question (tanks vs Stellar)

tanks never needs cross-machine determinism: the server is the only
simulator, prediction reuses the server's own kernel on the same
machine build, and `content_digest` + `SIM_RULES_VERSION` refuse
mismatched builds (`NETCODE.md:147-150`). Lockstep/input-replication
is not used anywhere.

Stellar is different in degree, not in kind:

- The sim is **f64 SI n-body** integrated with a fixed-step 4th-order
  Yoshida composition (`docs/research/integrator.md:22-30`,
  `docs/adr/0003-integrator.md:1, 42-56`).
- **f64 is the precision contract, not bitwise cross-platform
  determinism** (`docs/adr/0003-integrator.md:122-124`). Fixed-order
  summation is required for *reproducible* results
  (`docs/research/integrator.md:197, 275`,
  `docs/research/gpu-forces.md:68-71, 319-324`), but that is a
  same-build/same-order guarantee, not a cross-CPU/cross-compiler
  one. GPU force evaluation is explicitly non-authoritative for v0.1
  (`docs/adr/0003-integrator.md:114-120`).
- N-body is chaotic: a 1-ulp difference in a close encounter amplifies
  until orbits diverge macroscopically. Lockstep would therefore need
  bitwise-identical arithmetic on every client, plus input delay and
  lag-compensation for the slowest player, plus a shared time-warp —
  and Stellar's time-warp is per-client (number of fixed steps per
  wall-clock frame, `docs/adr/0003-integrator.md:92-106`).
  **Lockstep is rejected.**

**Recommendation: authoritative server, exactly like tanks.** The
server is the only place that steps `PhysicsWorld`; clients replicate
snapshots and (optionally) predict their own ship. Determinism is
required only *within* one server process / one save-replay on one
build — the regime Stellar already designs for
(`docs/PLAN-v0.2.md:335-342`: `snapshot_roundtrip_bitwise`,
`replay_determinism` over 1000 fixed substeps). `content_digest`
becomes essential: it must cover `StepConfig` (dt, eps), Yoshida
coefficients, system seed/spec, and a `SIM_RULES_VERSION` bump on any
physics-behaviour change, or two builds will silently integrate
different physics.

---

## 3. Stellar-specific constraints

1. **Fixed-step Yoshida sim.** The server must advance exactly one
   fixed `h` per logical tick, decoupled from wall-clock jitter
   (tanks does this by stepping virtual time one tick per
   `app.update()`, `crates/tanks_server/src/sim_runner.rs:189-220`).
   Ship thrust is piecewise-constant `external_accel`, applied in
   every kick and zeroed only after the full step
   (`crates/stellar-physics/src/integrator.rs:132-154, 212-230`,
   `docs/adr/0003-integrator.md:58-68`). So a client input is simply
   "this ship's `external_accel` (and any manoeuvre flags) for step
   `seq`" — directly analogous to `WireCommand`.
2. **Time-warp is a presentation rate, not a physics mode.** Warp
   changes only how many fixed steps run per wall-clock frame
   (`docs/research/integrator.md:132`). Netcode must therefore key
   everything on **sim step count**, never on wall-clock rate: input
   `seq` = step index, snapshots carry `server_step`, and clients
   interpolate in sim-time. A client at warp ×100 does not send
   100× the inputs; it sends one input per *wall-clock* tick and the
   server applies that thrust constant across the steps it covers —
   or, cleaner, clients at high warp send inputs per sim step and the
   server throttles by accepting the latest. Decide this in the first
   ADR; do not let warp leak into the wire format.
3. **Snapshot save/load already exists and is f64-exact.**
   `PhysicsWorld` derives serde; `accel_cache` is `#[serde(skip)]` and
   recomputed on first step after restore
   (`crates/stellar-physics/src/world.rs:11-27, 67-71`).
   `docs/PLAN-v0.2.md:311-342` specifies a versioned snapshot envelope
   `{schema, engine, sections}`, substep-boundary-only capture, and
   bitwise round-trip tests. Netcode must preserve this split:
   **wire snapshot (quantized, datagram-sized, render-only) ≠ save
   snapshot (unquantized f64, complete, sim-resumable)**, exactly the
   tanks rule (`NETCODE.md:118-127`). Saves are server-owned and
   written periodically by the authority (tanks:
   `NETCODE.md:169-195`), never by clients; capture only at substep
   boundaries (`docs/adr/0006-contacts-and-attachments.md:385-388`).
   Contact/attachment state must be part of the saved state
   (`docs/adr/0006-contacts-and-attachments.md:385-388, 828`) — it is
   not derivable from positions.
4. **Datagram budget is the hard scaling problem.** ~250 bodies
   (`docs/research/integrator.md:12-15`) × (position + velocity in
   SI f64) cannot fit ~1150 B. tanks fits by quantizing a small board
   to 256 sub-units/tile (`crates/tanks_net/src/quant.rs:1-35`). Stellar
   needs a relative frame: send positions **relative to a focus/origin**
   (barycentre or the ship's current focus, which the render already
   needs — `PhysicsWorld::centre_of_mass`,
   `crates/stellar-physics/src/world.rs:48-65`), quantized at a
   resolution tied to camera need (e.g. 1 m near the ship, coarser
   far away), plus **static data sent once over the reliable stream**
   (masses, radii, kind — never in the firehose). If a full quantized
   snapshot still exceeds one datagram, the fallbacks in priority
   order are: (a) interest cull by distance from any ship, (b)
   multi-rate updates (near bodies every snapshot, distant bodies
   every Nth), (c) snapshot over the reliable stream with client-side
   interpolation over a larger delay. Do not fragment datagrams.
   This is the first spike to run; it decides whether (a) is needed.
5. **120 rpm API cap: irrelevant here.** The only "120 rpm" in the
   repo is the pi/litellm agent-concurrency limit recorded in
   `PLAN.md:104` — an orchestration constraint, not a game API. No
   rate-limiting requirement applies to the netcode design beyond
   tanks-style abuse guards (`MAX_FRAME_LEN`, session ceiling,
   `crates/tanks_net/src/codec.rs:12`,
   `crates/tanks_server/src/session.rs:567`).
6. **Prediction is possible but riskier than in tanks.** tanks
   predicts one tank with the same kernel and gravity-free movement.
   Stellar's ship feels gravity from the whole system, so a client
   predicting from the last snapshot must either integrate the full
   250-body system locally (doable — the kernel is pure Rust and
   cheap at N≈250 — but then the client *is* simulating, and every
   un-integrated input replays through a full n-body step) or
   predict with snapshot-frozen gravity for only a few steps. The
   `applied_seq` + replay + eased-correction machinery from tanks
   (`NETCODE.md:78-84`) transfers; the cost/benefit does not
   automatically. **Ship prediction is a phase-2 optimisation, not
   v1:** v1 = interpolation delay only (orbital motion is slow; the
   cost shows only at high warp / high thrust). Revisit if prediction
   with frozen gravity stays within correction thresholds in soak
   tests.

---

## 4. Recommended architecture

Same stack family as tanks, same crate boundaries. The physics
kernel stays network-free, as `tanks_sim` does
(`crates/tanks_sim/src/lib.rs:1-16`).

```
stellar_net       wire protocol (protocol.rs), postcard codec + framing,
                  quant (relative-frame fixed point), endpoint (quinn),
                  replication registry (snapshot gather/interpolate),
                  content_digest, save envelope types. Transport leaf:
                  depends on stellar-physics only behind a `sim` feature.
stellar_server    dedicated host: session::Manager (lobby, codes),
                  one PhysicsWorld thread per session (sim_runner),
                  director (session flow, server-owned saves),
                  conn.rs (QUIC) + webtransport.rs (browser, same Manager).
stellar_client    QUIC link on a background tokio thread, bridged to
                  Bevy via channels (NetLink tx/rx) — tanks_client shape.
stellar-engine /  client glue: net/input (send seq'd thrust), net/
  demo            replication (snapshot buffer + interpolation,
                  ship prediction if/when enabled), NetMode gate so a
                  network client cannot step the authoritative sim.
```

Delivery classes, mirroring tanks:

- **Reliable stream:** `Hello` (version + content_digest), session
  create/join/browse, `StartSession` (system spec: bodies' static
  data, seed, `StepConfig`, spawn state), reliable events (dock/undock,
  collision with game consequences, session end, `Fatal`/`Notice`),
  save browse/resume.
- **Unreliable datagrams:** `InputFrame { seq, per-ship external_accel
  + manoeuvre edges as monotonic counters }` at the client tick rate;
  `StateFrame { server_step, applied_seq, snapshot, cosmetics }` at a
  lower rate (start 10–20 Hz; orbital motion tolerates it, and the
  interpolation clock absorbs loss like tanks' 30 Hz vs 120 Hz split).
  One shared state body serialized once, per-client `applied_seq`
  prefix (`crates/tanks_net/src/codec.rs:100-131`).

Server input handling mirrors `sim_runner.rs:484-546`: per-connection
ownership check, `last_seq` high-water mark, latest-wins levels,
edge counters, `applied_seq` stamped at integration.

---

## 5. ADR-ready decision summary

- **D1 — Transport:** QUIC (`quinn`) for native, WebTransport
  (`wtransport`) for browser, single connection per client, two
  delivery classes (reliable stream + unreliable datagrams). Reuse
  tanks' `endpoint.rs`/`codec.rs` shape; no custom UDP reliability.
- **D2 — Authority:** dedicated, server-authoritative. Server is the
  sole integrator of `PhysicsWorld`; clients replicate + interpolate.
  Lockstep rejected: f64 cross-platform bitwise determinism is not
  guaranteed (`docs/adr/0003-integrator.md:122-124`) and n-body
  chaos amplifies 1-ulp divergence.
- **D3 — Input:** seq'd unreliable `InputFrame`s, latest-wins levels,
  monotonic edge counters, server-stamped `applied_seq` at
  integration; client replays un-integrated inputs on reconciliation.
- **D4 — Snapshots:** quantized, focus-relative, static data once on
  the reliable stream, shared-body encoding; wire snapshot and
  f64 save snapshot are separate types sharing one registry. Datagram
  fit for N≈250 is the gating spike (interest cull / multi-rate /
  reliable-stream fallback, in that order).
- **D5 — Saves:** server-owned, versioned envelope, substep-boundary
  capture only, periodic authority writes; clients browse/resume.
- **D6 — Compatibility:** `PROTOCOL_VERSION` + `ALPN` bump together;
  `content_digest` covers physics rules + system spec; self-signed
  dev certs until a PKI/token handshake is added.
- **Open questions for the first ADRs:** (i) warp vs input cadence
  (§3.2); (ii) snapshot quantization scale / focus-frame policy and
  whether interest culling is required (§3.4); (iii) ship prediction
  with frozen gravity vs interpolation-only (§3.6).
