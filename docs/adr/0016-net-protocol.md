# ADR-0016: Wire protocol, snapshot cadence/interpolation, and quantization

- **Status:** Proposed (decision-grade; no implementation in this ADR)
- **Date:** 2027-01-07
- **Depends on:** ADR-0002 (f64 barycentric state, presentation-only
  `FrameOrigin`), ADR-0003 (Yoshida-4, `external_accel` impulse semantics),
  ADR-0006 (contacts/attachments state), ADR-0007 (versioned snapshot
  envelope, determinism scope), ADR-0009 (QUIC/WebTransport transport,
  authoritative server, message class mapping), ADR-0011 (attitude side table)
- **Inputs read:** `docs/adr/0009-networking.md`,
  `crates/stellar-physics/src/world.rs`,
  `crates/stellar-engine/src/snapshot.rs`, ADR-0007 header/schema notes
- **Research note:** `docs/research/net-quantization.md` did **not** exist on
  disk when this ADR was written (a research agent is writing it
  concurrently). The quantization numbers below are a decision-grade starting
  point; reconcile against `net-quantization.md` when it lands — if its
  measured error/budget figures contradict D4, D4 wins on the scheme and the
  research note wins on the constants (scale exponents, error floors).

## Context

ADR-0009 fixed the *stack*: QUIC (`quinn`) native plus WebTransport browser,
one UDP port, `postcard` positional codec, datagrams for per-tick
`InputFrame`/`StateFrame`, streams for control/static data/events/saves,
server-authoritative simulation, interpolation-only v0.3, and a snapshot
budget spike that gates interest management. It deliberately left the
*protocol details* to this ADR: exact message shapes and versioning rules,
the quantization scheme for positions/velocities, the snapshot cadence and
client interpolation clock, the boundary of client prediction, and how
desync and save/load behave on the wire.

Three facts from the code constrain the answer:

1. `PhysicsWorld` (`crates/stellar-physics/src/world.rs`) is a `Vec<Body>`
   plus `next_id`, `step_count`, `sim_time_s`, `contact_state`,
   `attachments` (`BTreeMap` keyed by `(BodyId, PortId)`), and `attitudes`
   (`BTreeMap<BodyId, BodyAttitude>`). `step_with_contacts` advances
   `step_count` and `sim_time_s` by the full `dt`. `external_accel` is
   caller-supplied and consumed within a substep boundary.
2. `Snapshot` (`crates/stellar-engine/src/snapshot.rs`) is a JSON envelope
   with `format`, `version`, `engine { world, step_config, accumulator_s,
   warp, paused }`, and named `sections`. Its capture validates finiteness
   and *substep boundary* (rejects non-zero `external_accel`); load zeroes
   `external_accel`; `AccelCache` is `#[serde(skip)]`; only authoritative
   `f64` state is stored. Wire snapshots are a different, quantized,
   render-only type (ADR-0009 D2).
3. A wire snapshot must be lossy and small to fit ~1150 B pre-MTUD, while a
   save/resync snapshot must be bit-exact `f64` JSON (ADR-0007). Two types,
   one shared replication registry so a missed field is a compile error.

## Decision

### D1 — Wire protocol: versioned, tagged, two framing classes

**Protocol version.** `PROTOCOL_VERSION: u16 = 1`. Version is gated twice:
the QUIC/WebTransport ALPN is `stellar/1` (handshake fails on mismatch), and
`Hello` carries `protocol_version` (mismatch → `Reject`, then close). Any
positional change to a message layout bumps `PROTOCOL_VERSION` and the ALPN
together. `content_digest: [u8; 32]` is exchanged in `Hello` and gates
*simulation semantics* (StepConfig, integrator weights, softening,
system/content spec) per ADR-0009 D3; mismatch → `Fatal`, close.

**Framing and codec.** All messages are `postcard` positional structs
(no JSON on the wire; JSON is only for on-disk ADR-0007 saves).

- **Reliable streams:** each frame is `u32` LE length prefix (max
  `MAX_FRAME_LEN = 1 MiB`, reject/close on violation) + `postcard` body.
  Decoder is a pull-decoder tolerant of partial reads and coalesced frames.
  Streams are opened per purpose:
  - `ClientControl` / `ServerControl` (bidirectional, ordered): handshake,
    lobby/session, static spec, gameplay events, save/resync transfer.
  - Snapshot overflow stream `ServerStateStream`: only used if fallback (c)
    of ADR-0009 D4 is triggered (same `StateFrame` encoding, length-framed,
    no datagram fragmentation ever).
- **Datagrams:** a single `u8` message tag + `postcard` body, no length
  prefix (QUIC preserves boundaries). Datagram is **self-contained and
  <= 1150 B**; any state datagram that would exceed the budget is split by
  the sender by dropping low-interest bodies (never by fragmenting).

**Tag discipline.** `0x01 InputFrame`, `0x02 StateFrame` (datagrams);
`0x10 Hello`, `0x11 JoinSession`, `0x12 LeaveSession`, `0x13 ResyncRequest`,
`0x14 SaveRequest` (client stream); `0x20 Welcome`, `0x21 Reject`,
`0x22 Fatal`, `0x23 Notice`, `0x24 SystemSpec`, `0x25 Event`,
`0x26 SaveTransfer`, `0x27 SessionEnd` (server stream). Unknown datagram
tags are dropped; unknown stream tags are a protocol error (`Fatal`).
Tags are never reused within a `PROTOCOL_VERSION`. Extensible enums
(`Event`, `Notice`) use a leading `u8` variant tag with an explicit `Unknown`
fallback rule documented in the replication registry.

**Message shapes (decision shape; field order is the wire order).**

```
// Reliable client -> server
Hello { protocol_version: u16, build_info: String,
        content_digest: [u8; 32] }
JoinSession { code: String, requested_slot: Option<u8> }
ResyncRequest { from_server_step: u64 }
SaveRequest { slot: String }              // server-owned save op only

// Reliable server -> client
Welcome { session_id: u64, slot: u8, server_step: u64,
          step_dt: f64, snapshot_hz: u16, content_digest: [u8; 32] }
Reject { code: u8, detail: String }
Fatal { code: u8, detail: String }
SystemSpec { seed: u64, content_spec_version: u32,
             step_config: StepConfig, contact_config: ContactConfig,
             bodies: Vec<StaticBody> }   // BodyId, Kind, mass, radius,
                                          // name, initial pose, ports,
                                          // attitudes(optional)
Event { event_id: u64, server_step: u64, kind: EventKind }
SessionEnd { reason: u8 }
SaveTransfer { slot: String, server_step: u64, payload_len: u32,
               payload: Vec<u8> }        // ADR-0007 JSON bytes (f64 exact)

// Reliable server events (loss corrupts state)
EventKind = Dock { child: BodyId, port: PortId }
          | Undock { child: BodyId }
          | Merged { survivor: BodyId, absorbed: BodyId }
          | BodyRemoved { id: BodyId }
          | ContactOutcome { a: BodyId, b: BodyId, ... }
          | SessionPolicy { warp: f64, paused: bool }

// Datagram client -> server, per input tick
InputFrame { input_seq: u32, expect_step: u64,
             ships: Vec<ShipInput> }
ShipInput { body: BodyId,
            thrust: Vec3q,               // external_accel level, quantized
            dock_count: u32, undock_count: u32,
            fire_count: u32 }            // monotonic edge counters

// Datagram server -> client, per snapshot tick
StateFrame { server_step: u64, applied_seq: u32,
             focus_body: BodyId,
             bodies: Vec<QuantBody>,
             cosmetics: Vec<Cosmetic> }  // presentation-only (thrust FX etc.)

QuantBody { id: BodyId, flags: u8, pos: [i32; 3], vel: [i16; 3],
            attitude: Option<[i16; 4]> } // flags: scale exp + presence bits
```

`InputFrame` is latest-wins per connection: the server keeps `last_seq`,
replaces `latest` only for `input_seq >= last_seq`, applies `thrust` as the
piecewise-constant `external_accel` across every substep covered until
superseded, and stamps `applied_seq` only when a tick actually integrates
that input. Edge counters fire once on increment, so packet loss never
swallows a discrete command and duplicates never double-fire. All timing is
in **server-step units**, never wall-clock; warp changes how many substeps
the server grants per frame, not the wire rate (ADR-0009 D2).

**State codec invariant.** `StateFrame` is quantized and render-only. There
is no codec path that feeds a `QuantBody` back into `PhysicsWorld`; the
replication registry maps `Body` fields to `QuantBody` fields at encode time
(and compile-errors on a missing field), and resync goes exclusively through
`SaveTransfer` (D5).

### D2 — Quantization: focus-relative fixed-point with distance-tiered scale

**In-memory state stays unquantized `f64`.** Quantization happens only at
the `StateFrame` codec boundary. Positions are encoded relative to the
snapshot's **focus frame** (the renderer's `FrameOrigin` focus body, ADR-0002;
default: the session's first ship, or barycentre if none), matching ADR-0009
D4 ("focus-relative, nearer finer").

**Scheme (relative fixed-point):**

- Every snapshot carries `focus_body: BodyId`. The client already holds the
  focus body's unquantized *static* identity and its previous frame origin;
  each `QuantBody.pos` is `round((p_body - p_focus) / s_body)` per axis.
  The focus body itself is encoded as `pos = 0` with a flag.
- **Per-body scale** `s_body = max(S_ABS, d_body * S_REL_ULP)` where
  `d_body = |p_body - p_focus|`, `S_REL_ULP = 2^-18` (≈ 3.8e-6 relative
  ULP, sub-pixel at typical FOV) and `S_ABS = 0.01 m` floor. Scale is
  rounded to a power of two `2^e` and transmitted as a 4-bit exponent in
  `flags` (range `e ∈ [-7, +8]` m covers 0.78 cm to 256 m ULP; clamp at
  range ends; out-of-range bodies fall back to coarser exponent and
  distance tiering below). `pos` is `i32` per axis: at the max exponent the
  representable radius is 2^31 · 2^8 ≈ 5.5e11 m, so any realistic system
  span fits with clamped precision; beyond that the body is culled to the
  far tier (multi-rate) rather than overflowing.
- **Velocity** is relative to the focus body's velocity and quantized as
  `i16` per axis at a per-body scale tied to the position tier:
  `s_v = max(S_ABS / h_ref, d_body * S_REL_ULP / h_ref)` with
  `h_ref = 1.0 s` (so velocity ULP ≈ position ULP per second), clamped to
  the `i16` range; velocity is carried for HUD, far-body extrapolation, and
  optional Hermite interpolation, not for integration.
- **Attitude** (ADR-0011 side table) is present only for bodies with a
  non-identity attitude; encoded as the shortest signed `i16` quaternion
  (4 components, max abs component normalized positive) plus flags; identity
  is omitted. Client slerps between snapshots, or advances
  presentation-only with the last quantized angular velocity if desired.
- **Per-body wire cost:** `id` varint (1–2 B) + `flags` (1 B) + pos 12 B +
  vel 6 B = **20–21 B**, plus 8 B for an attitude. A naive 254-body full
  snapshot is therefore ≈ 5.3 KB — far over one datagram. This is the
  expected result and confirms ADR-0009 D4's fallback ladder: the budget
  spike will size the near set (≈ 40–50 bodies in 1150 B at full precision)
  and apply **fallback (a) distance cull** (near set every snapshot, far set
  on the reliable `ServerStateStream` at lower multi-rate, fallback (b)) and
  only if still needed fallback (c). Datagrams are never fragmented.
- **Error bound to test:** for a near body at distance `d`, max position
  error `<= 0.5 * s_body`, hence `<= max(5 mm, 1.9e-6 * d)`; the round-trip
  test asserts error ≤ half the ULP and that a 254-body pessimistic snapshot
  size is measured (gate for the interest-management fallback).

**Versioning of the codec:** a change to scaling, exponent table, or field
layout bumps `PROTOCOL_VERSION`; a change to quantization constants alone
also bumps it (clients must decode identically; no silent constant drift).

### D3 — Snapshot cadence, interpolation clock, and prediction scope

**Server cadence.** The server advances exactly one fixed substep `h` per
logical tick (ADR-0009 D4). It emits a `StateFrame` every `snapshot_stride`
substeps — **15 Hz at 1× real time** (default stride chosen so the snapshot
interval is ≈ 66.7 ms at `h = 1/60 s`, i.e. every 4 steps; stride is
negotiated in `Welcome.snapshot_hz` and is a step count, not wall-clock).
Warp multiplies substeps per wall-clock second but **not** the wire snapshot
rate; the server caps steps per frame and may drop intermediate snapshots
under load (never blocks the sim; outbound mpsc is unbounded, latest-wins
per client). `server_step` (`u64`) is the canonical clock; `sim_time_s` is
diagnostic only.

**Client interpolation (v0.3, no ship prediction).**

1. Client keeps a ring buffer of the last `K = 8` `StateFrame`s keyed by
   `server_step`. Stale/out-of-order frames (`server_step <= newest` or
   older than the rendered step) are dropped, never panic (ADR-0009 test).
2. The client maintains a **render clock in server-step units**:
   `render_step = newest_step - delay`, where
   `delay = snapshot_interval + jitter_margin` (default 1.5 snapshot
   intervals ≈ 100 ms, jitter-adaptive clamped to [1, 3] intervals),
   incremented by `render_hz / server_hz_ratio` each frame. Never advance
   the render clock beyond `newest_step` (no extrapolation past the newest
   snapshot).
3. Between bracketing snapshots `(s0, s1)` at `render_step`, interpolate
   `alpha = (render_step - s0) / (s1 - s0)` **linearly in position**,
   with delta computed in the dequantized relative focus frame and then
   re-anchored to the client's presentation `FrameOrigin` (ADR-0002) — the
   interpolation is presentation-only, never written back to physics.
   Velocity/attitude: slerp attitude; velocity used only if Hermite
   interpolation is enabled for far multi-rate bodies.
4. **Clock discipline:** if `newest_step - render_step` drifts outside
   `[1, 3]` intervals, slew the render clock by ±5 %; if the lag exceeds
   the **snap threshold** (e.g. `> 250 ms` or 3 intervals sustained), snap
   to the newest snapshot (presentation discontinuity allowed) and, if
   still lagging, send `ResyncRequest` (D5).
5. **Input prediction scope (v0.3): none for simulation.** The client does
   not integrate gravity, contacts, attachments, docking, or attitude
   evolution. Purely local/presentation predictions allowed: UI/input echo,
   edge-counter echo (button feedback on counter increment), camera,
   thrust FX. **Phase 2** may predict only the local ship's thrust phase
   using `applied_seq` reconciliation and an eased visual offset; predicting
   the full N-body system is out of scope per ADR-0009 D4.

**Save/load over the network.** Save/load is **snapshot transfer only**:
`SaveRequest { slot }` on the reliable stream → server captures an ADR-0007
`Snapshot` at a **substep boundary** (capture already rejects non-zero
`external_accel` and non-finite values), and replies with `SaveTransfer`
carrying the exact JSON bytes (or, for resync, the server's current state
serialized the same way). Client-side "load" of an authoritative session is
`LoadRequest` → server swaps its world from the verified save and resumes
stepping; clients **never upload a world** and wire `StateFrame`s are never
accepted into a save or into physics. A client joining/loading receives
`SystemSpec` + `SaveTransfer` and starts interpolation from the restored
state (cold `AccelCache` recomputes on the server's next step). File-path
save/load remains the local single-player path, unchanged.

### D4 — Determinism stance and desync handling on the wire

- **Authoritative server only.** The dedicated server is the sole
  integrator of `PhysicsWorld` per session (ADR-0009 D3). A network client
  must not step the authoritative world: the `NetMode` gate prevents
  stepping; there is no wire message that accepts client-computed physics
  state. Determinism remains same-binary/same-target/fixed-input-sequence
  bitwise equality for server replay, save verification, and diagnostics —
  never a cross-machine client-agreement contract. **Lockstep is rejected**
  (unchanged).
- **Client must not simulate:** gravity/forces, contact detection or
  response, attachment/dock state transitions, merges/removals,
  simulation RNG/gameplay rolls, body attitude evolution, `step_count` /
  `sim_time_s` authority. Client only: dequantize, interpolate, render,
  predict local UI/echo, and in phase 2 ship-thrust reconciliation.
- **Desync = client skew, not divergence.** The client compares
  `server_step`/`applied_seq` against its render clock. Stale or
  out-of-order snapshots are dropped; moderate skew is resolved by the
  interpolation clock slew/snap (D3); severe sustained skew triggers
  `ResyncRequest` → server sends a fresh `SaveTransfer` full f64 state and
  the client rebuilds its snapshot buffer. Server self-consistency (state
  hash over authoritative body order + `to_bits()`, `next_id`, `step_count`,
  `sim_time_s`, contact/attachment/RNG state) stays in `stellar-physics`
  for replay/save verification and diagnostics only — never a lockstep
  protocol and never a resync mechanism by itself.
- **Malformed/untrusted client input** (out-of-range `input_seq` or
  `expect_step`, unowned `BodyId`, malformed datagram tag, oversized
  stream frame) is dropped/ignored server-side; the server never trusts
  client state claims. `content_digest` mismatch is refused at `Hello`
  with `Fatal`; protocol/ALPN mismatch is refused at handshake.

### D5 — Sequencing: `stellar-net` first, then server, then client

Order is binding (mirrors ADR-0009 D6, made concrete):

1. **`stellar_net` (protocol/codec crate, no transport, no Bevy):**
   `PROTOCOL_VERSION`, ALPN string, tag constants, all message structs
   above, `postcard` encode/decode, `u32` LE stream framing + partial-read
   pull-decoder, datagram tag dispatch, `FrameOrigin`-relative validation,
   `QuantBody` encode/decode, scale-exponent table, replication registry
   (`Body` static/dynamic field mapping, compile-time completeness),
   `content_digest`, state-hash helper feature-gated behind `sim`,
   round-trip/error/budget unit tests (loss/duplicate/reorder at the codec
   level, `MAX_FRAME_LEN` rejection). No quinn, no tokio, no networking
   sockets.
2. **`stellar_server` (headless binary):** `quinn` endpoint glue feeding one
   session `Manager`; per-session `PhysicsWorld` fixed-step thread; input
   validation (`last_seq`, ownership, latest-wins levels, monotonic edge
   counters, `applied_seq` stamping); `StateFrame` emission at the negotiated
   stride; `SaveRequest`/`SaveTransfer` via ADR-0007; `SystemSpec` once;
   reliable `Event` stream; server-owned saves at substep boundaries.
3. **Client link (`stellar_client` + engine glue):** background tokio QUIC
   link bridged via channels (game loop never blocks), `NetMode` gate,
   snapshot ring buffer + interpolation clock (D3), dequantize/`FrameOrigin`
   re-anchor, reliable event handling (dock/undock/merge/removal),
   `ResyncRequest` flow, lobby/session UI; WebTransport endpoint alongside
   with the same manager after native QUIC is solid; wasm build serves the
   browser endpoint.

Only after (1) round-trips and budget tests pass is (2) allowed to consume
`stellar_net`; only after (2) passes loss/duplicate/soak tests is (3)
wired. The snapshot-budget + quantization spike of ADR-0009 D6 item 1 is
the gate that may tune D2 constants (and the interest fallback), not the
protocol shape.

## Alternatives considered

1. **Per-tick absolute positions as `f32` (barycentric or focus-relative):**
   rejected — `f32` loses precision at stellar distances (1e9 m gives ~0.1 m
   floor, worse after focus re-anchoring) and is not step-indexed like the
   focus-relative fixed-point scheme; fixed-point with a per-body exponent
   gives a bounded error guarantee tuned to distance and a predictable
   datagram budget.
2. **Delta/compressed snapshots (XOR/zstd against previous snapshot):**
   rejected for v0.3 — loss on the unreliable channel turns every delta into
   a gap requiring reliable retransmit; with 254 bodies the state is small
   and the fallback ladder (cull/multi-rate) is simpler and survives loss.
   May be added as a reliable multi-rate stream optimization later.
3. **Client-side full N-body prediction for ship control:** rejected as
   authority model (chaos/1-ulp divergence, ADR-0009); bounded to phase-2
   thrust prediction with server `applied_seq` reconciliation.
4. **Snapshot every server tick (60 Hz):** rejected — doubles datagram load
   and bandwidth for no visual benefit over 15 Hz with interpolation; the
   stride is configurable per session if soak shows otherwise.
5. **JSON over the wire:** rejected — heavyweight and loses positional
   versioning/compactness; JSON stays only in ADR-0007 save envelopes
   (`SaveTransfer` payload), preserving bitwise `f64` round-trip.

## Consequences

**Positive**

- Deterministic, testable wire format: all message shapes and codec rules
  live in `stellar_net` with no transport dependency, so protocol tests run
  headless and CI-fast.
- Quantization error is bounded and explicit (`<= max(5 mm, d·1.9e-6)`
  near bodies) and snapshots never feed physics or saves.
- Server-step clock makes cadence, warp, interpolation delay, and input
  application all step-indexed — no wall-clock drift in protocol semantics.
- Desync handling has one concrete path: skew → slew/snap → `ResyncRequest`
  → `SaveTransfer` (exact f64), matching ADR-0007's bitwise save contract.

**Negative / costs**

- Quantization constants are a compatibility surface: tuning them requires
  a `PROTOCOL_VERSION` bump; the research note's final numbers must be
  frozen before v0.3 wire freeze.
- A full 254-body quantized snapshot does not fit one datagram (≈ 5.3 KB),
  so v0.3 must implement at least fallback (a) distance cull + the reliable
  multi-rate path (b), expanding scope beyond "no interest management".
- Reliable `SaveTransfer` of full JSON can be large (hundreds of KB for a
  star system); chunking over stream frames is required and late-join/resync
  latency is dominated by transfer + decode.
- Interpolation-only leaves a visible ~1.5-interval delay on local thrust
  until phase-2 ship prediction; accepted trade-off.

**Verification required before acceptance (implementation phase)**

- `stellar_net` unit tests: every message shape round-trips; stream decoder
  handles partial/coalesced frames; `MAX_FRAME_LEN` enforced; unknown
  datagram tag dropped; unknown stream tag `Fatal`; `QuantBody` error bound
  and 254-body budget measurement; scale exponent edge clamping;
  `content_digest` mismatch refused.
- Server tests: `InputFrame` loss/duplicate/reorder → edge counters fire
  once, `applied_seq` stamped only on integration, unowned `BodyId`
  rejected; `StateFrame` emitted at the step-stride; `SaveRequest` mid-session
  produces an ADR-0007 snapshot that reloads bitwise and resumes stepping;
  server never blocks on a slow client.
- Client tests: interpolation is smooth across snapshot loss; stale/
  out-of-order snapshots dropped without panic; slew/snap thresholds behave;
  `NetMode` gate makes client stepping of the authoritative sim impossible;
  `ResyncRequest` rebuilds presentation state from `SaveTransfer`.
- Architecture checks: `stellar_net` has no `quinn`/`tokio`/render
  dependency; `stellar-physics` stays network-free and Bevy-free;
  `stellar-server` has no Bevy dependency; wasm build uses the same
  protocol types.
