# ADR-0009: Networking transport, authority model, and v0.3 server shape

- **Status:** Proposed (decision-grade; no implementation in this ADR)
- **Date:** 2027-01-05
- **Depends on:** ADR-0002 (f64 barycentric state, presentation-only
  `FrameOrigin`), ADR-0003 (Yoshida-4, `external_accel` impulse semantics),
  ADR-0006 (contacts/attachments state), ADR-0007 (versioned snapshot
  envelope, determinism scope), ADR-0008 (perf budget)
- **Inputs read:** `docs/research/networking.md`, `docs/PLAN-v0.2.md`,
  `requirements.md` (networking item), `docs/research/determinism.md`,
  `crates/stellar-physics/src/{integrator.rs, world.rs}`,
  `docs/adr/0007-snapshot-schema.md`, workspace `Cargo.toml`

## Context

`requirements.md` asks for "Networking with a dedicated server (not
peer-to-peer host) using `~/src/tanks` networking as inspiration for a
consistent stack: one transport layer supporting both best-effort and
guaranteed packets over the same connection, with a deterministic-simulation-
friendly lockstep or authoritative-server model decided in an ADR before
implementation." The research brief (`docs/research/networking.md`) and the
determinism audit (`docs/research/determinism.md`) both land on
server-authoritative replication, but leave three points to this ADR: the
warp-vs-input-cadence rule, the snapshot quantization/interest policy, and
whether ship prediction is in v0.3. This ADR fixes those and the crate
boundaries.

Two facts from the existing code shape every decision:

1. `stellar-physics` is Bevy-free (std + glam + serde + thiserror only;
   `PLAN-v0.2.md` §5.1) and `PhysicsWorld::step` / `step_with_contacts` are
   pure functions of `(bodies in Vec order, dt, StepConfig, input
   external_accel, contact/attachment state)`. A headless server can run the
   exact same kernel as the client demo without Bevy, a window, or a GPU.
2. Determinism is **same-binary, same-target, fixed-input-sequence** bitwise
   equality only (`docs/research/determinism.md` §0, §8). Force evaluation is
   index-ordered single-threaded IEEE basic ops, but `f64` is a *precision*
   contract, not a cross-CPU/compiler bitwise contract, and N-body chaos
   amplifies a 1-ulp difference until orbits diverge macroscopically.

## Decision

### D1 — Transport: QUIC (`quinn`) native + WebTransport (`wtransport`) browser

**Confirmed, mirroring `tanks`.** One UDP port for native QUIC (TLS 1.3 via
rustls/ring, dev self-signed cert minted per server boot; browsers use
WebTransport over HTTP/3 on a second port, one WebTransport session == one
client connection) feeding the same session manager and wire protocol.

Engine-specific reasoning:

- **wasm target is real and already supported.** The workspace enables Bevy's
  `webgl2` feature and the release pipeline builds wasm; a browser cannot use
  raw UDP sockets or `quinn`, so a native-only transport would exclude the
  demo's web build from multiplayer or force a second protocol. WebTransport
  gives the same two delivery classes (reliable ordered streams + unreliable,
  unordered datagrams, message-boundary-preserving) in the browser over one
  HTTP/3 endpoint. QUIC and WebTransport share the wire protocol, codec, and
  handshake gating, so only the socket glue differs.
- **One transport, two delivery classes, no custom reliability.** We
  deliberately do not write a retransmit/ordering/ACK/fragmentation layer.
  QUIC streams give reliable ordered bytes; QUIC datagrams give lossy,
  superseded per-tick messages. Congestion control, TLS, and version-gating at
  the ALPN (`stellar/<PROTOCOL_VERSION>`, mismatched build cannot complete the
  handshake) come for free. `content_digest` exchanged in `Hello` additionally
  refuses mismatched physics rules/content (see D3).
- **The "120 rpm API cap" is irrelevant.** The only 120 rate limit in the repo
  is the agent/litellm orchestration concurrency cap in `PLAN.md:104`; it is
  not a game API and imposes no rate limit on this engine. The only abuse
  guards needed are transport-level ones: `MAX_FRAME_LEN` (1 MiB) on streams,
  session ceiling, per-connection input high-water marks.
- **Dedicated server, not P2P.** Requirement explicit; a P2P host would put
  the only authoritative simulation on a player machine with home NAT and
  variable latency, and N-body state is too large to redistribute casually.
  Out of scope entirely (D6).

Codec and framing follow the brief: `postcard` positional encoding for all
messages; stream frames are `u32` LE length prefix + body with a pull-decoder
tolerant of partial reads; datagram frames are a single tag byte with no length
prefix (QUIC preserves boundaries). Any positional wire change bumps
`PROTOCOL_VERSION` and the ALPN together.

### D2 — Packet classes and Stellar message mapping

Correctness rule (from the brief, made binding here): **anything whose loss
would corrupt state rides the reliable stream; anything a later tick
supersedes rides datagrams.** Cross-channel ordering is not guaranteed and
must not be relied on.

| Class | Transport | Stellar messages |
|---|---|---|
| Reliable ordered stream (`ClientControl` / `ServerControl`) | Bidirectional QUIC stream | `Hello { protocol_version, content_digest, build_info }`, `Reject`/`Fatal`/`Notice`; lobby/session create/join/browse, slot/ownership assignment; `StartSession` carrying the **static system spec** (seed + content spec version, per-body `BodyId`/`Kind`/mass/radius/initial state, `StepConfig`, contact/attachment config) — sent once, never in the snapshot firehose; reliable gameplay events whose loss corrupts state: dock/undock attach and release, `ContactEvent` with gameplay consequence (merge/remove, `BodyId` removal), session end; **save transfer** (server-owned full f64 snapshot for late join/resync/resume); save browse/resume. |
| Unreliable datagram | QUIC datagrams | `InputFrame { seq, per-ship thrust external_accel + manoeuvre levels, monotonic edge counters }` at the client input rate; `StateFrame { server_step, applied_seq, quantized snapshot body, cosmetics }` at 10–20 Hz. |

Encoding details:

- **Input:** per-ship thrust is a *level* (piecewise-constant `external_accel`
  for the step(s) it covers — Yoshida applies it in every kick and zeroes it
  after the full step, `integrator.rs`); latest-wins, so a lost datagram costs
  at most one tick. Discrete edges (dock request, undock, fire, any future
  one-shot command) are **monotonic counters** (`dock_count`, `undock_count`,
  …), so a dropped frame never swallows a press and a duplicate never
  double-fires. The server keeps a per-connection ownership check, a `last_seq`
  high-water mark, replaces `latest` only for `seq >= last_seq`, and stamps
  `applied_seq` only when a tick actually integrates the input (not on
  arrival). `applied_seq` doubles as reconciliation state, not an ACK.
- **State:** one shared state body serialized once per snapshot; only the
  per-client `server_step`/`applied_seq` prefix varies. Quantize only at the
  codec boundary; in-memory physics state stays unquantized `f64`.
- **Warp vs input cadence (decided):** everything on the wire is keyed to the
  **sim step count**, never wall-clock rate. A client at warp ×100 does not
  send 100× inputs; it sends one `InputFrame` per wall-clock input tick
  stamped with the server-step index it expects to take effect at, and the
  server applies that thrust level constantly across every substep it covers
  until superseded (or until the server's per-connection step budget is
  exhausted). The server's authoritative warp policy is its own: a client
  cannot force the server to run faster by claiming high warp. `server_step`
  is the canonical clock; `sim_time_s` is derived diagnostic only.
- **Wire snapshot ≠ save snapshot.** Wire snapshot is quantized, datagram-
  sized, render-only and must never feed back into simulation state or saves.
  Save snapshot is the ADR-0007 unquantized `f64` complete state, server-owned
  (written periodically by the authority, never by clients), captured only at
  substep boundaries. They share one replication registry (so a missed field
  is a compile error) but are distinct types.

### D3 — Server model: dedicated authoritative simulation; lockstep rejected

**Decided: authoritative server, exactly the `tanks` model.** The dedicated
server is the sole integrator of `PhysicsWorld` for a session. Clients send
input, replicate the server's state, and only interpolate (and, in phase 2,
predict their own ship). A `NetMode` gate makes it structurally impossible for
a network client to step the authoritative sim.

**Determinism story (one sentence):** determinism is a *same-binary, same-
target, fixed-input-sequence* bitwise contract used for server-side
save/replay/repro and never for cross-machine client agreement; since `f64`
state is a precision contract not a portable bitwise contract and N-body chaos
amplifies 1-ulp differences into macroscopic orbit divergence, **lockstep is
rejected** — requiring every client to compute bitwise-identical chaotic
orbits at a shared time-warp and slowest-player input delay is both
unachievable and incompatible with Stellar's per-client warp.

What follows concretely:

- **`content_digest` is mandatory.** It hashes `StepConfig` (integrator,
  softening), Yoshida weights/rules version, the system spec/seed and content
  spec version, and contact/attachment config, and is refused on mismatch in
  `Hello` with `Fatal`. Without it two builds could silently integrate
  different physics while claiming one protocol version. `PROTOCOL_VERSION`
  and ALPN gate format; `content_digest` gates simulation semantics.
- **Desync handling has two disjoint meanings** (`determinism.md` §9):
  1. *Client vs server (expected, by design):* clients do not simulate, so
     "desync" means staleness/skew, not divergence. Detect by comparing
     `server_step`/`applied_seq` against the client's render clock (bounded
     behind the newest snapshot, out-of-order/stale drops, exceeding a step
     lag threshold). Resolution: drop old snapshots, let the interpolation
     clock slew (±5 %) or snap when the lag exceeds the snap threshold; on
     sustained severe lag, resync from a server full-state transfer.
  2. *Server self-consistency:* the state-hash helper from
     `determinism.md` §7 (canonical hash over authoritative `Body` order and
     `to_bits()`, `next_id`, `step_count`, `sim_time_s`, attachment/RNG state
     where applicable) is kept in `stellar-physics` for replay tests,
     save verification, and diagnostic desync detection only. It is never a
     wire protocol for lockstep and never a resync mechanism by itself:
     resync is always a server-authoritative full f64 save transfer to a
     client that may have drifted presentation state, or for a server-replay
     mismatch, a load from the last verified server snapshot and replay of the
     input log.
- **Client misbehaviour** (commands for unowned slots, out-of-range seq,
  malformed datagrams, oversized frames) is rejected/ignored server-side;
  the server never trusts client state claims.

### D4 — Dedicated server shape, physics reuse, prediction, interest management

- **Headless binary (`stellar-server`), no Bevy/render dependency.**
  `stellar-physics` stays Bevy-free (`PLAN` §5.1), so the server links it
  directly: one `PhysicsWorld` + `StepConfig` per session on its own thread,
  advancing exactly one fixed substep `h` per logical server tick (virtual
  time stepped by tick count, not wall clock, mirroring `tanks`'s
  `sim_runner.rs`; warp only changes how many server steps a wall-clock frame
  grants, with an explicit cap and no silent backlog spiral). A
  session `Manager` owns lobby/codes/ceiling and routes messages; QUIC and
  WebTransport are thin socket glue feeding the same manager; outbound
  per-client channels are unbounded `mpsc` so a slow socket never blocks the
  sim. Server-owned saves use the ADR-0007 envelope at substep boundaries,
  including contacts and attachments state (ADR-0006).
- **Physics crate reuse is the point:** the same contact/attachment/step code
  the client demo runs locally is what the server runs for the session, so
  single-player and server behavior cannot drift. Only difference is the tick
  driver (dedicated budget vs client wall-clock accumulator).
- **Prediction/interpolation policy:** v0.3 ships **interpolation only**
  (render clock fixed, jitter-adaptive delay behind newest snapshot, slew
  ±5 %, interpolate between two snapshots in sim-time; loss absorbed by the
  delay). Orbital motion is slow, so interpolation lag is barely visible at
  warp 1. **Ship prediction is phase-2, not v0.3:** predicting a ship under
  the full 254-body gravity requires either simulating the whole system on
  the client per un-integrated input (the client becomes a simulator and
  replays full n-body steps) or freezing gravity for a few steps. The
  `applied_seq` + replay + eased visual-offset machinery transfers from
  `tanks`, but the cost/benefit does not automatically; revisit only if soak
  tests show thrust/interpolation error is felt.
- **Interest management for ~254 bodies:** **none by default in the first
  cut**, gated by a measurement spike. Static data (mass, radius, kind, `BodyId`)
  goes once over the reliable stream; snapshots are focus-relative
  (barycentre or the ship's focus, the same frame the renderer already needs)
  and quantized to camera-relevant precision (nearer = finer, farther =
  coarser), with a test that a pessimistic full quantized snapshot fits one
  datagram (~1150 B pre-MTUD). If it does not fit, apply fallbacks in strict
  priority order: (a) distance cull from any ship (interest set of visible /
  near bodies), (b) multi-rate updates (near every snapshot, distant every Nth
  snapshot with extrapolation/interpolation), (c) snapshot over the reliable
  stream with a larger interpolation delay. Datagrams are never fragmented.
  The exact focus-frame/quantization policy is fixed by that spike; this ADR
  only fixes the fallback order and the "no datagram fragmentation" rule.
  This measurement is the first thing to run (see Sequencing).

### D5 — Crate boundaries (v0.3)

```
stellar_net      wire protocol, postcard codec + framing, quant (relative
                 fixed-point), endpoint (quinn), replication registry,
                 content_digest, state hash. Transport leaf; depends on
                 stellar-physics behind a `sim` feature only.
stellar_server   dedicated headless host: session Manager, per-session
                 PhysicsWorld thread, save ownership, QUIC + WebTransport
                 glue (no Bevy, no render, no window).
stellar_client   QUIC/WebTransport link on a background tokio thread bridged
                 to Bevy via channels (NetLink tx/rx) — tanks_client shape;
                 nothing in the game loop blocks on the network.
stellar-engine / client glue: net/input (seq'd thrust + counters),
                 net/replication (snapshot buffer + interpolation), NetMode
                 gate preventing a network client from stepping the sim.
```

`stellar-physics` stays network-free and Bevy-free; it gains only the state
hash helper (headless, no transport dependency).

### D6 — Sequencing: what v0.3 needs first, and what is explicitly out

**v0.3 (in order):**

1. **Snapshot-budget + quantization spike** (headless, no networking): focus
   frame, fixed-point quantization, pessimistic 254-body full snapshot size
   test; decide whether interest management fallback (a) is required.
2. **`stellar_net` protocol crate:** `Hello`/`content_digest`, `InputFrame`,
   `StateFrame` (shared-body encoding), static system spec, reliable event
   messages; postcard codec + framing + stream decoder with tests; no
   transport yet, pure round-trip and budget tests.
3. **`stellar_server` headless binary:** `quinn` endpoint, session manager,
   one `PhysicsWorld` per session on a fixed-step thread, input validation
   (`last_seq`, ownership, latest-wins levels, counters, `applied_seq`
   stamping), snapshot emission, server-owned saves via ADR-0007.
4. **Client link + state sync:** background-thread QUIC link, `NetMode` gate,
   snapshot buffer + interpolation clock, lobby/session join UI, reliable
   event handling (dock/undock, removals); WebTransport endpoint alongside
   with the same manager once native QUIC is solid; wasm build serves the
   browser endpoint.
5. **Hardening/tests:** desync/skew detection tests, input-loss/duplicate
   tests, reconnect/resync from server full state, soak at warp 1 and a
   documented warp policy.

**Explicitly out of v0.3:** voice/audio transport; peer-to-peer or
player-hosted sessions (dedicated only); matchmaking/accounts/PKI beyond
dev-grade self-signed certs and `content_digest` gating; token auth
(upgrade path only); snapshot prediction/reconciliation for ships (phase 2,
D4); interest management beyond fallback (a)/(b) unless the spike demands it;
shared/unified cross-platform deterministic lockstep; mobile/console
networking; any protocol extension for mods beyond the existing
`content_digest` refusal.

## Alternatives considered

1. **Lockstep / deterministic input replication:** rejected — cross-machine
   f64 bitwise equality is not guaranteed (`determinism.md` §4, §8), N-body
   chaos amplifies 1-ulp divergence, and Stellar's per-client time-warp is
   incompatible with a shared lockstep clock and slowest-player input delay.
   Would require bitwise-identical libm/CPU/builds on every client and still
   desync in close encounters.
2. **Raw UDP with a custom reliability layer:** rejected — reimplements QUIC
   badly (retransmit, ordering, congestion, TLS, connection migration), and
   cannot serve the browser at all without a second stack. `tanks` proves the
   QUIC + WebTransport shape is sufficient.
3. **TCP + UDP dual sockets:** rejected — two ports, two failure domains, no
   built-in encryption/version gating, custom framing/length guards still
   needed; QUIC gives streams and datagrams on one connection.
4. **WebSocket/Socket.IO bridge for browsers:** rejected — no unreliable
   datagram class (per-tick input would queue head-of-line), and it is a
   third protocol to maintain alongside native QUIC; WebTransport preserves
   the same two classes.
5. **Client-side simulation with server error correction (everyone simulates
   the full N-body system):** rejected as an authority model — clients would
   diverge from chaos regardless of correction, and it breaks the "client
   cannot step the authoritative sim" invariant; phase-2 ship prediction with
   frozen gravity is the bounded version allowed later.
6. **Server-per-player P2P host:** rejected by requirement (dedicated server),
   and home-host authority/latency/NAT is strictly worse.

## Consequences

**Positive**

- One transport stack, one wire protocol, one codec for native and browser;
  wasm target is not a second-class citizen; no custom reliability code.
- Server reuses the Bevy-free physics kernel verbatim, so single-player and
  networked behavior cannot drift; content digest makes physics-build drift a
  handshake failure instead of a mystery desync.
- Determinism scope is explicit and matches existing ADR-0007 tests: phase-2
  prediction and replay use the same infrastructure; no false promise of
  cross-platform bitwise equality.
- Snapshot budget spike gates interest management on measurement, not guess.

**Negative / costs**

- New dependency family (`quinn`/rustls/ring, later `wtransport`) and a new
  async runtime surface on the server/client link; must stay off the Bevy main
  thread and out of `stellar-physics`.
- `content_digest` and protocol/ALPN versioning become hard release contracts:
  any physics rule or system-content change requires bumping digest/version
  intentionally, and old/new builds cannot interoperate.
- Dev self-signed certs and no auth are explicitly dev-grade; shipping
  multiplayer needs a PKI or token handshake before exposure beyond LAN.
- Interpolation-only v0.3 means ship control feels slightly delayed under
  thrust until phase-2 prediction; accepted trade-off against simulating
  N-body on clients.
- WebTransport endpoint adds a second bind port and browser cert-pinning
  glue, maintained alongside native QUIC.

**Verification required before acceptance (implementation phase)**

- Headless `stellar_net` tests: codec round-trip, partial-stream decoder,
  datagram tag dispatch, `MAX_FRAME_LEN` rejection, snapshot-budget fit for a
  pessimistic 254-body quantized snapshot (the gating spike).
- Headless `stellar_server`/integration tests: input loss/duplicate/reorder
  handling (`last_seq`, `applied_seq`, counters fire once), unowned-slot
  rejection, a 254-body session stepping at fixed `h` without wall-clock
  drift, save/reload mid-session via ADR-0007 envelope bitwise, `content_digest`
  mismatch refused at handshake, protocol version mismatch refused at ALPN.
- Demo/client: native QUIC and wasm WebTransport both join, receive
  snapshots, interpolate smoothly, and cannot step the authoritative sim;
  desync/skew detection logs when lag exceeds threshold and resyncs from
  server full state; desync/skew detection test does not panic on stale/out-of-
  order snapshots.
- Architecture check: `stellar-physics` remains Bevy-free and network-free
  (no `quinn`/tokio in its dependency tree); `stellar-server` has no Bevy
  dependency.
