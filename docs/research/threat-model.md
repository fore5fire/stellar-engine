# Stellar networking and scripting threat model

**Status:** current-code audit plus target security design.  
**Scope:** `stellar-net`, `stellar-server`, `stellar-scripting`, the demo's
script/network glue, and save/content loading.  
**Assumption:** network peers, browsers, scripts, mods, and save/data files are
untrusted. Research documents describe requirements; they are not evidence that
a control is implemented.

## 1. Security posture and trust boundaries

| Boundary | What exists now | Required invariant |
|---|---|---|
| Socket/bytes -> `stellar-net` | Versioned postcard codec, stream framing, quantization, and an in-memory loopback. QUIC and WebTransport are not implemented. | Decode untrusted input with direction, session-state, size, and allocation checks; never let transport tasks mutate physics. |
| `stellar-server` | Transport-free authoritative world, basic `SessionManager`, and `TickLoop` input validation. No network listener, lobby, or production save service. | The server alone owns the world, clock, slots, saves, and gameplay consequences. |
| Server snapshot -> client | Quantized keyframes/deltas are explicitly render-only. There is no network client or `NetMode` gate yet. | Decoded wire state must never enter `PhysicsWorld` or a save; clients cannot step the authoritative simulation. |
| Asset files -> Rhai -> demo | Rhai engine, asset loader, compiled registry, record-only bindings, and compile-then-swap reload exist. The demo currently runs scripts from `Update`. | Scripts have no host capabilities; gameplay effects are typed commands applied at fixed-step boundaries with rollback. |
| Saves/mods/data -> host | Versioned snapshot and script-state designs/scaffolds exist; the complete mod loader and persistence wiring do not. | Validate into staging, preserve atomicity, confine paths, and verify content identity before installation. |

Controls already present in code include stream length/version checks, datagram
tag/version/trailing-byte checks, basic Hello version/digest comparison and
server-assigned slot allocation, ship ownership/finite-thrust/sequence/target
checks in `TickLoop`, Rhai strict variables and resource limits, no module
resolver or I/O bindings, and all-or-nothing *parse* reloads. The following are
still target work: real TLS transports, user authentication and resume
credentials, connection epochs/timeouts, active admission/message rate limits,
network-client authority gates, fixed-step authoritative scripting, runtime
validation/transactional effects, mod loading, and complete save/content
validation.

## 2. Assets to protect

- **Server availability and integrity:** the server process/host, authoritative
  `PhysicsWorld`, session and slot state, input logs/replays, and dedicated
  server availability.
- **Server secrets:** TLS private keys, future account/session credentials,
  resume capabilities, and administrative authorization state.
- **Server data:** authoritative saves, content definitions, script state,
  deterministic RNG state, and private player/session data.
- **Client assets:** local saves and files, renderer state, browser origin and
  session storage, and any future client credentials.
- **Content assets:** Rhai source, manifests/data, source hashes, compiled
  script generations, and the integrity of the resolved `ContentSet`.

Credentials and private keys must never appear in logs, URLs, build metadata,
or unauthenticated certificate-provisioning channels.

## 3. Attackers and capabilities

| Attacker | Capability and boundary crossed |
|---|---|
| Anonymous network peer | Opens connections, sends malformed traffic, floods handshakes/datagrams, or guesses session/slot identifiers. Has no session privileges before admission. |
| Malicious or compromised player | Passes admission but attempts cross-slot input, replay, excessive work, or operator commands. May control only its assigned slot. |
| Malicious server or network attacker | Impersonates a server, alters traffic where authentication is absent, or sends forged snapshots/events to clients. |
| Malicious browser origin | Attempts to use WebTransport from an untrusted web page or to downgrade certificate/transport checks. |
| Content author / mod supplier | Supplies scripts, manifests, data, and paths. Authorship does not grant filesystem, network, process, or operator privileges. |
| Save/data supplier | Supplies malformed, legacy, or hostile save/data content for validation and loading. |

## 4. Threat scenarios, mitigations, and tests

### N1 — Server impersonation or traffic alteration

- **Attack:** a malicious server or network attacker presents a false identity
  and sends forged state, events, or refusal messages.
- **Mitigations:** TLS 1.3 with PKI chain/SAN/validity verification, or an
  explicitly provisioned pin with rotation/revocation procedures; native ALPN
  `stellar/1`; WebTransport HTTP/3 `h3` plus application-version checks; 1-RTT
  setup without 0-RTT. Hello/Welcome validates application admission, while
  `content_digest` is only a compatibility guard. Development accept-all
  verifiers must be restricted and must never ship.
- **Tests:** wrong chain, SAN/hostname, expiry, pin/leaf hash, ALPN/application
  version, and digest mismatch must fail before Welcome or routing. Test
  certificate/pin rotation and revocation. Explicitly verify that the current
  `Welcome` has no digest and that a matching digest is not treated as server
  authentication.

### N2 — Unauthenticated admission, slot takeover, or reconnect replay

- **Attack:** an anonymous peer joins with a guessed session code/slot, replays
  old input, or takes over a disconnected slot.
- **Mitigations:** server-assigned slots and a default-deny principal bound to
  `(session_id, connection_epoch, role, slot?)`. Only the attached epoch may
  route traffic. Before public exposure, add a versioned opaque credential or
  account-session flow; resume capabilities must be cryptographically random,
  single-use, expiring, revocable, bound to session/slot, and stored as hashes.
  Session codes, slot IDs, ALPN, and `content_digest` are not credentials. If
  accounts/bans are added, enforce them server-side and fail closed on storage
  errors.
- **Tests:** duplicate/wrong Hello, wrong session/epoch, cross-slot commands,
  pre-Welcome input, expired/replayed/wrong-slot credentials, concurrent resume
  attempts, and old-epoch close events. Each refusal must leave ownership and
  world state unchanged; concurrent valid resumes have exactly one winner.

### N3 — Malformed or oversized wire input causes memory/CPU exhaustion

- **Attack:** a peer sends huge length/count fields, truncated bitstreams,
  malformed postcard values, or oversized datagrams.
- **Current finding:** `decode_keyframe` and `decode_delta` call
  `Vec::with_capacity(count)` before establishing that the payload can contain
  `count` entries. A small malicious snapshot can therefore request a very
  large allocation. `decode_datagram` also does not itself enforce the proposed
  1150-byte application ceiling.
- **Mitigations:** validate body count, payload length, and payload consistency
  before allocation; impose maximum bodies, strings, vectors, `build_info`,
  partial-frame buffers, and decoded allocations. Retain `MAX_FRAME_LEN`, add
  and enforce `MAX_DATAGRAM_LEN` (1150 bytes including tag/version), and check
  the transport's current maximum before sending. Reject wrong direction,
  tags, versions, trailing bytes, and non-finite snapshot inputs. Never
  fragment datagrams.
- **Tests:** huge `count` with a tiny payload, truncated bits, invalid tiers,
  NaN/infinite focus or timing values, every partial-read split, coalesced
  frames, and random/structured fuzz inputs. Assert bounded memory, no panic,
  and the specified drop-versus-fatal behavior on both client and server.

### N4 — Malicious or replayed player input changes authority incorrectly

- **Attack:** a client controls another ship, injects huge/non-finite thrust,
  repeats edges, or supplies a future simulation clock/baseline.
- **Mitigations:** check attached epoch, role, direction, and ownership again for
  every input; bound input counts and reject duplicate body entries; require
  finite in-range thrust; use strictly newer sequence numbers, a permitted
  target-step window, and known snapshot history; require monotonic edge
  counters with checked arithmetic. The server supplies fixed `dt` and caps
  warp/step work. `applied_seq` changes only when integration occurs.
- **Tests:** unowned/non-ship bodies, duplicate entries, NaN/infinity/huge
  thrust, stale/duplicate/future sequences, invalid target steps and snapshot
  acknowledgements, decreasing/overflowing counters, and cross-connection
  input. Rejected frames must not mutate the world; each valid edge fires once;
  fixed-input replay remains bitwise deterministic.

### N5 — Client-supplied state bypasses server authority

- **Attack:** a client uploads a world/save, feeds snapshots back into physics,
  or invokes authoritative stepping itself.
- **Mitigations:** make the server the sole integrator and save owner; enforce a
  structural client `NetMode` gate; enforce message direction at adapters;
  keep quantized snapshots render-only; use complete server-captured f64 state
  for resync; reject client world uploads and client-selected save paths.
- **Tests:** verify a network client cannot step or install a server save, wrong-
  direction messages are rejected, stale/broken baselines cannot write state,
  and malformed/partial transfers are never partially installed.

### N6 — Connection floods, slow consumers, and unbounded queues

- **Attack:** many incomplete handshakes, idle sockets, malformed messages, or
  a slow reader exhaust tasks, memory, bandwidth, or the simulation thread.
- **Mitigations:** global/per-session/per-address connection and message
  count/byte budgets; bounded tasks, streams, strings, and queues; handshake,
  idle, keep-alive, and close deadlines; latest-wins/coalesced input and delta
  queues; capped server step budgets. Reliable outbound queues must be bounded
  and close a slow consumer rather than silently dropping reliable gameplay or
  save data. Rate-limit and redact logs/metrics. The values in
  `security.md`, `rate-limiting.md`, and `flow-control.md` are proposed policy,
  not current protection.
- **Tests:** flood incomplete handshakes, authentication attempts, reliable
  frames, and datagrams; pause readers and fill reliable/datagram queues. Assert
  configured memory/queue high-water marks, preserved valid sessions, no
  simulation blockage, and complete task/socket cleanup on every failure path.

### N7 — Browser origin, certificate, or transport downgrade

- **Attack:** an untrusted page connects to the server, uses a wrong certificate
  hash, or falls back to a transport without the required datagram semantics.
- **Mitigations:** enforce an Origin allowlist and fixed endpoint path, secure
  browser context, normal PKI or a trusted leaf-DER certificate hash, HTTP/3
  `h3` ALPN plus Stellar application-version checks, disabled connection
  pooling, and `requireUnreliable`. Apply the same admission and authorization
  policy as native QUIC.
- **Tests:** wrong Origin/path/hash, insecure/unsupported context, HTTP/2
  fallback, and native/browser adapter parity. Failed setup must create no
  session or route.

### N8 — Player, spectator, content-author, or operator privilege confusion

- **Attack:** a role attempts operator session/save/content actions, spectator
  input, cross-player private data, or direct content installation.
- **Mitigations:** use an explicit principal and default-deny permission matrix:
  players control only owned slots; spectators receive only public projected
  state and bounded view hints; operators alone configure/retire sessions and
  perform authoritative save/load; content authors may propose candidates but
  cannot install or reload them directly. Build outbound state per recipient.
- **Tests:** exercise the full role matrix, including spectator gameplay/input
  requests, private snapshot sections, player administration/save requests,
  and content-author direct reload attempts. All forbidden operations must be
  denied without simulation or save mutation.

### S1 — Script host escape or unauthorized capability access

- **Attack:** a script imports modules, reads files, accesses network/process/
  wall-clock/ambient-randomness APIs, or reaches Bevy/physics internals.
- **Mitigations:** retain the current structural Rhai sandbox: no module
  resolver, no filesystem/network/process functions, strict variables, and no
  ambient clock/RNG packages. Expose only typed, stable-ID bindings and typed
  effects. Never expose `World`/`Entity`, `PhysicsWorld`, `StepConfig`, `G`,
  integrator settings, or render-local transforms. Only an operator-selected,
  validated `ContentSet` may execute.
- **Tests:** attempt `import`, `read_file`, network/process/time/random calls,
  and forbidden bindings; all must fail without host mutation. Verify binding
  failures return errors rather than panicking and mutex poisoning fails closed.

### S2 — Runaway scripts and content resource exhaustion

- **Attack:** infinite loops/recursion, huge source files or collections, deep
  values, many scripts/hooks, or repeated queue/log growth stall the process.
- **Current finding:** the engine sets operation/call/collection limits, but
  `ScriptLoader` reads files to end without a Stellar-level size budget, and
  compilation/queue handling has no complete content budget or rollback policy.
- **Mitigations:** enforce source/file/count/nesting/total-content budgets in
  development and release; apply per-hook operation limits and bounded queues/
  logs; dispatch sequentially at fixed steps; roll back all commands from a
  failed hook; retain the last-good registry on validation failure.
- **Tests:** infinite loops, deep recursion, oversized source/arrays/maps,
  deeply nested values, many scripts and hooks, and repeated runtime failures.
  Assert bounded CPU/memory and no partial command effects.

### S3 — Unsafe binding values or partial effects corrupt game state

- **Attack:** a script supplies non-finite/huge values or triggers a runtime
  error after earlier commands have already been recorded.
- **Current finding:** several setters check finiteness and lower bounds but no
  upper bounds; `spawn_marker` currently accepts non-finite coordinates; shared
  queues do not provide per-hook transactional rollback.
- **Mitigations:** validate every value at both binding and host-application
  boundaries, including finite numbers, ranges, units, IDs, and ownership. Use
  typed FIFO commands at fixed-step boundaries, per-hook rollback, bounded
  queues, and fail-closed handling of poisoned state.
- **Tests:** NaN/infinity/huge thrust, damping, boost, marker coordinates and
  radii; invalid IDs; runtime errors after one or more commands; poisoned
  mutexes. The world and queued effects must remain unchanged on rejection.

### S4 — Reload or content mismatch breaks determinism and state integrity

- **Attack:** a broken/malicious reload installs partially, changes behavior at
  the wrong time, or makes save/replay run different scripts.
- **Current finding:** reload validates parsing/all changed scripts atomically,
  but not complete entry-point/runtime behavior. The demo runs scripts from
  `Update` and applies staged thrust during frame physics, contrary to the
  fixed-step requirement in ADR-0013.
- **Mitigations:** validate the complete candidate, including API/header,
  entry points, and safe runtime smoke checks; record source/API/state-schema/
  content identity; swap one generation at a fixed-step boundary; preserve host
  state and do not replay `on_load`; refuse save/replay content mismatches.
- **Tests:** good, parse-bad, and runtime-bad reloads; state preservation and no
  duplicate spawns; frame cadence 1 versus 7 substeps; separate-process replay;
  save/load continuation; and changed script/content rejection before stepping.

### S5 — Malicious mods, data, or saves escape loading boundaries

- **Attack:** path traversal/symlink escape, malformed manifests/data, wrong
  schema/version, non-finite values, dangling references, or unauthorized save
  loading causes host or state compromise.
- **Mitigations:** require an explicit resolved `ContentSet` and manifest;
  confine normalized paths to the content root and reject absolute, `..`, and
  symlink escapes; validate dependencies, schemas, duplicate IDs, references,
  sizes/counts, and API profiles. Load saves into staging, validate content
  identity, finite values, references, and migrations, then atomically swap.
  Confine authoritative saves to the server save root and require operator
  authorization for load/install.
- **Tests:** traversal and symlink cases, malformed/oversized content, wrong
  versions/types, duplicate/cyclic dependencies, non-finite values, dangling
  IDs, and failed loads. A failure must leave the previous world, content set,
  and save unchanged; players must not be able to install content or load an
  arbitrary server save.

## 5. Release gates and test coverage

1. **Before exposing untrusted networking:** complete N1--N6, especially
   allocation-safe decoders, authenticated admission/epochs, bounded queues and
   rate limits, and server-side authorization. Do not describe Hello/Welcome as
   user authentication.
2. **Before authoritative multiplayer scripting:** complete S1--S4, especially
   fixed-step dispatch, transactional effects, complete reload validation, and
   script/content identity checks.
3. **Before mod/save distribution:** complete S5 and role/privacy tests from N8.
4. **Test layers:** retain codec/unit/replay tests, add seeded fuzzing, loopback
   QUIC and WebTransport fault injection, real-browser checks, resource soaks,
   and separate-process/frame-cadence replay tests. Run at least:
   `cargo test -p stellar-net`, `cargo test -p stellar-server`,
   `cargo test -p stellar-scripting`, `cargo test -p stellar-engine`, and
   `cargo test --workspace`. Add explicit CI coverage for networking and
   scripting; `docs/testing-strategy.md` notes that the current CI matrix does
   not run all of those crate tests.

## Sources

- `docs/research/security.md`, `access-control.md`, `rate-limiting.md`,
  `reconnect.md`, `tls-handshake.md`, `quic-transport.md`, `web-transport.md`,
  `server-authority.md`, `session-manager.md`, `flow-control.md`,
  `backpressure.md`, and `loss-recovery.md`.
- `docs/adr/0009-networking.md` and `docs/adr/0013-scripting-hot-reload.md`.
- `docs/research/scripting.md`, `script-bindings.md`, `script-determinism.md`,
  `script-errors.md`, `mod-loader.md`, and `content-versioning.md`.
- `crates/stellar-net/src/{protocol,quantize,transport}.rs`,
  `crates/stellar-server/src/{lib,session,tick}.rs`, and
  `crates/stellar-scripting/src/{asset,bindings,lib,registry,state}.rs`;
  `crates/stellar-demo/src/main.rs`.
