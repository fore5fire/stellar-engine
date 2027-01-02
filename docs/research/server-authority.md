# Research: authoritative server model

- **Status:** Proposed implementation specification; no code in this document.
- **Authority:** Implements ADR-0009 D2–D5. ADR-0007 remains the save/schema
  contract and ADR-0003 the integrator contract.
- **Scope:** v0.3 dedicated-server sessions, native QUIC and browser
  WebTransport. Lockstep, peer-to-peer authority, and v0.3 ship prediction are
  excluded.

## 1. Authority and invariants

The dedicated server is the sole authority for a session's `PhysicsWorld`.
A client supplies inputs and receives render state; it never supplies body
positions, velocities, simulation clocks, or save state. The server validates
slot ownership, sequence numbers, ranges, and message sizes before applying
anything.

The following invariants are binding:

1. One headless `PhysicsWorld` is stepped by one session runner, at exactly one
   fixed `h` per logical server step, including contact/attachment resolution.
2. `server_step` is the canonical clock. `sim_time_s` is derived diagnostics,
   never a network timestamp or replay clock.
3. Network clients cannot step the authoritative simulation. The `NetMode`
   gate enforces this independently of UI or input code.
4. Quantized `StateFrame` data is render-only and is never fed back into a
   `PhysicsWorld` or a save. Server-owned ADR-0007 saves retain complete,
   unquantized f64 state at substep boundaries.
5. Determinism is a same-binary, same-target, fixed-input-sequence property for
   server replay/save verification, not a cross-machine client guarantee.

## 2. Tick loop and time warp

The session runner owns the simulation thread. Transport tasks only enqueue
messages; they do not step physics or wait on socket I/O.

```text
for each wall-clock scheduling opportunity:
    drain and validate inbound messages into per-connection input state
    grant at most the authorized number of fixed steps
    for each granted step:
        apply due inputs and exactly-once edge commands at a step boundary
        set owned bodies' external_accel / manoeuvre state
        PhysicsWorld::step(h)              // exactly one fixed substep
        server_step += 1
        stamp applied_seq only if this step integrated that input
        emit a snapshot if due by server_step
        save only at this completed-step boundary, when due
```

Wall-clock time grants work but never chooses `dt`. Session warp is controlled
by the server and changes only the number of fixed steps granted per scheduling
opportunity. A per-step/per-frame cap prevents backlog spirals; excess work is
deferred or discarded according to the documented warp policy, never silently
integrated without bound. A client cannot accelerate the session by claiming a
warp value.

Inputs are sent once per wall-clock input tick, not once per warp-multiplied
simulation step. Their target server step is advisory: the server applies the
latest valid thrust level across the steps covered by that input until a newer
input supersedes it or the connection's authorized step budget ends. Thus a
lost input costs at most a tick of control response rather than corrupting the
session.

## 3. Input application

`InputFrame` carries a sequence number, target server step, per-owned-ship
thrust and manoeuvre **levels**, and monotonic counters for discrete edges
such as dock, undock, and fire.

For each connection, the server maintains `last_seq`, the pending input, and
the last handled counter values:

- Reject commands for unowned slots, malformed/non-finite/out-of-range values,
  and frames outside the permitted sequence/step window.
- A newer sequence may replace pending levels. Older or duplicate frames must
  not roll back state or cause another edge command.
- Thrust is a piecewise-constant level: set `external_accel` before the fixed
  step so Yoshida applies it in every kick. The integrator clears it after the
  full step; the next server step selects the input again.
- Consume each monotonic edge counter advance once, at a deterministic step
  boundary. Reliable follow-up events use the reliable stream; cross-channel
  arrival order is not assumed.
- `applied_seq` means “this input was integrated by at least one server step,”
  not “this datagram arrived.” It is per recipient and is not a transport ACK.

## 4. Snapshot production

Snapshots are produced after a completed server step, normally at 10–20 Hz
keyed to `server_step`, rather than from wall-clock timer jitter. Each
`StateFrame` contains `server_step`, that connection's `applied_seq`, a
quantized focus-relative world snapshot, and cosmetic data.

Static body identity, kind, mass, radius, initial state, `StepConfig`, and
contact/attachment configuration are sent once on the reliable stream through
`StartSession`. The shared snapshot body is serialized once per emission; only
the per-client prefix varies. The replication registry is shared with the save
schema so omitted replicated state is a compile-time integration error.

Wire and save snapshots are distinct:

| Wire `StateFrame` | Server save / full resync |
|---|---|
| Quantized, focus-relative, datagram-sized | Complete, unquantized f64 authoritative state |
| Render/interpolation only | Save, reconnect, and severe-lag resync |
| Datagram; never fragmented | Reliable ordered stream / server-owned storage |

The initial implementation sends the full snapshot when it fits. A pessimistic
254-body budget test gates interest management. If it does not fit, apply the
ADR-0009 fallbacks in order: distance cull, multi-rate updates, then a reliable
stream snapshot with a larger interpolation delay.

## 5. Client rendering, prediction, and authority

**v0.3 is interpolation only.** The client keeps a snapshot buffer and a render
clock at a jitter-adaptive delay behind the newest snapshot. It interpolates
between snapshots in simulation time and drops stale/out-of-order frames. It
does not reconcile by stepping the full N-body world.

Phase-2 ship prediction is optional and must remain subordinate to the server:
only the local player's ship is predicted, using a bounded approximation such
as snapshot-frozen gravity rather than silently making every client a
full-world simulator. Inputs newer than `applied_seq` are retained for replay;
server corrections remove replayed inputs and are absorbed into an eased visual
offset. Prediction never changes authoritative state, and a client may not
overwrite server snapshots or saves.

## 6. Desync and recovery

“Desync” has two separate meanings.

### Client skew (expected)

Clients do not simulate, so quantization and latency cause skew, not divergent
authoritative worlds. Detect snapshots older than the retained buffer,
unbounded `server_step` lag, and excessive `applied_seq` lag. Drop stale frames;
slew the interpolation clock by at most ±5% for ordinary correction. Snap when
lag exceeds the configured threshold. On sustained severe lag or after
reconnect, reset the snapshot/interpolator state and resynchronize from the
server's complete f64 save transfer over the reliable stream.

### Server self-consistency (diagnostic/replay)

The canonical state hash covers authoritative body order and `to_bits()`
values, `next_id`, `step_count`, `sim_time_s`, and applicable attachment/RNG
state. Exclude render state and derived acceleration caches. Finite-value
validation precedes hashing. Hash mismatch triggers diagnostics and, for a
server replay mismatch, reload of the last verified server save followed by
deterministic input-log replay on the same binary/target. A hash is never a
resync payload or a cross-machine lockstep protocol.

## 7. Proposed module layout

```text
stellar-physics
  world.rs, integrator.rs, collision.rs, attachments       authoritative kernel
  state_hash.rs                                            server diagnostics/replay only

stellar_net
  protocol.rs        InputFrame, StateFrame, control/save messages
  codec.rs           postcard codec, stream framing, datagram tags
  quant.rs           codec-boundary quantization
  replication.rs     replication registry and snapshot gather
  endpoint.rs        native QUIC socket glue

stellar_server
  main.rs            headless host; no Bevy/render/window
  session.rs         session Manager and connection routing
  sim_runner.rs      fixed-step tick loop and warp budget
  input.rs           ownership, sequence, level, and edge validation
  snapshot.rs        StateFrame production and server-owned save capture
  conn.rs            QUIC adapter
  webtransport.rs    browser adapter feeding the same Manager

stellar_client
  link.rs            background QUIC/WebTransport task and NetLink channels

stellar-engine / client glue
  net/input.rs       sequenced input and monotonic edge counters
  net/replication.rs snapshot buffer, interpolation, skew detection
  net/mod.rs         NetMode gate preventing network-client simulation
```

`stellar-physics` remains network-free and Bevy-free. `stellar_server` has no
Bevy dependency. Transport adapters contain no authoritative simulation logic.

## 8. Required tests

### Server and protocol

- Fixed-step test: a 254-body session advances exactly one `h` per logical
  step; `server_step` and `sim_time_s` follow step count without wall-clock
  drift, and warp never exceeds its cap.
- Input loss holds the latest valid level; duplicate/reordered frames cannot
  roll it back; each monotonic edge fires exactly once.
- Ownership, malformed/non-finite values, invalid ranges, and out-of-range
  sequence/step frames are rejected without mutating the world.
- `applied_seq` changes only when integration occurs, not on datagram arrival.
- Snapshot cadence follows `server_step`; static data is reliable-only; wire
  data cannot be used as simulation/save state.
- The pessimistic quantized 254-body snapshot fits one datagram, or the tested
  fallback path activates; datagrams are never fragmented.
- `content_digest` mismatch is refused at `Hello`; protocol mismatch is refused
  at ALPN.
- ADR-0007 save/reload and 1000-step fixed-input replay remain bitwise on the
  same binary/target, including contacts and attachments.

### Client and recovery

- Stale, duplicate, and out-of-order snapshots are dropped without panic;
  interpolation slew remains within ±5% until the snap threshold.
- Severe lag and reconnect reset presentation state and complete a full-f64
  server resync; no quantized snapshot is reused as authoritative state.
- Native QUIC and wasm WebTransport join the same session model, and a network
  client cannot invoke authoritative stepping through the `NetMode` gate.
- Architecture checks confirm no Bevy dependency in `stellar-server` and no
  Bevy/network dependency in `stellar-physics`.

If phase-2 prediction is added, separately test replay after `applied_seq`,
correction easing, bounded frozen-gravity error, and continued server
authority; these are not v0.3 acceptance criteria.
