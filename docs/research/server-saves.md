# Research: server-owned saves, full-state transfer, and client-envelope compatibility

- **Status:** Proposed implementation specification; no code in this document.
- **Authority:** Implements the save/load part of ADR-0009 D2–D5 and ADR-0016 D1/D3; ADR-0007 remains the snapshot/schema contract. `docs/research/server-authority.md` defines the authoritative tick and recovery model.
- **Scope:** v0.3 dedicated-server sessions over native QUIC and browser WebTransport. Client prediction, peer-to-peer authority, and client-uploaded simulation state are excluded.

## 1. Binding invariants

1. The dedicated server owns the session `PhysicsWorld`, all authoritative registered snapshot sections, and the server save store. A client can request a save, but cannot supply a world, upload a save, or choose the authoritative state to be loaded.
2. A save is an ADR-0007 `stellar-snapshot` JSON envelope, not raw `PhysicsWorld::snapshot_json()` output and not a wire `StateFrame`. It contains complete, unquantized f64 state, including body order and IDs, `next_id`, `step_count`, `sim_time_s`, contacts, attachments, applicable attitudes/RNG/gameplay sections, `StepConfig`, and the simulation configuration needed for continuation.
3. Capture occurs only after a completed server step, before the next `PhysicsWorld::step`. Non-zero `external_accel`, an in-flight contact/attachment resolution, non-finite numeric state, or any other invalid boundary is rejected or deferred; it is never half-saved.
4. The wire snapshot remains quantized, focus-relative, datagram-sized, and render-only. Full-state join/resync uses the reliable ordered stream and the complete ADR-0007 payload. Distance culling, quantization, and datagram fallback never apply to this payload.
5. The same envelope codec and section registry are shared by server and client through the headless `stellar-save` crate (re-exported by `stellar-engine`). There is no server-specific save format.
6. Loading is validate-then-swap. Parsing, migration, finite validation, required-section decoding, content identity, and ID checks all complete in staging before the live server state is replaced. A failure leaves the current authoritative state bitwise unchanged.
7. Determinism remains same-binary, same-target, fixed-input-sequence bitwise replay. The state hash is a verification diagnostic, not a resync payload or a cross-machine lockstep mechanism.

## 2. Server capture and persistent save

The session runner captures on its simulation thread at a completed-step boundary. It serializes and validates the complete envelope in memory before handing the bytes to a storage worker; socket I/O and disk latency do not block physics stepping.

For a requested or periodic save:

1. Capture the authoritative world and every required registered section at one boundary. The captured `server_step` is the world's canonical step count; the outer transfer step, when present, must equal it.
2. Validate the boundary and recursively validate all numeric state, including section values, attitudes, contacts, attachments, dwell timers, accumulator, and warp/pause fields.
3. Encode with the ADR-0007 JSON codec using `serde_json/float_roundtrip`. Preserve ordered body/contact/attachment data and explicit RNG state; never serialize render transforms, cameras, interpolation alpha, `AccelCache`, GPU resources, or socket buffers.
4. Write a sibling temporary file, flush and sync it, re-read and fully decode/validate it, then atomically install it where the platform supports safe replacement. Preserve the previous good generation. Never use a destructive remove-then-rename fallback that can lose the only good save.
5. Record save metadata and a canonical state hash in server-owned sidecar/index data, not by changing the ADR-0007 envelope. A hash mismatch triggers server diagnostics and reload/replay verification, not client resynchronization by hash.

A client `SaveRequest { slot }` only asks the server to write its current authoritative state to a validated, authorized server-owned slot. Slot names cannot escape the save root, and a failed request does not truncate or replace the previous generation.

## 3. Server load and continuation

Server load reads only a verified server-owned save. The loader performs the ADR-0007 migration chain, decodes all required sections into staging, checks `content_digest`/content identity and regenerated body IDs and port definitions, and only then commits the complete replacement on a simulation boundary.

On commit, the server restores the saved step count, simulation configuration, authoritative sections, and input-log checkpoint. Pending inputs and event cursors from the pre-load session are cleared or explicitly reconciled; stale inputs must not be integrated into the restored world. Connection ownership is either restored from the saved session section or re-established by the server before input resumes. Clients receive a fresh full-state transfer and reset their presentation state.

For v0.3, authoritative load is server-operator controlled unless a separate authorized `LoadRequest` is explicitly added to the protocol. ADR-0016 D3 names `LoadRequest`, but its D1 message list does not define that message; this gap must be resolved by a tagged, authorized protocol decision rather than treating an arbitrary client payload as a load request. File-path single-player save/load remains unchanged.

## 4. Full-state transfer on join and resync

Use the existing reliable `SaveTransfer { slot, server_step, payload_len, payload }` message. `payload` is the exact ADR-0007 JSON byte sequence produced by the server codec; the outer `SaveTransfer` message itself uses Postcard and length-prefixed reliable-stream framing. No JSON `StateFrame`, raw-world blob, or second resync schema is introduced.

For an ephemeral current-state join/resync transfer, `slot` is the reserved empty resync key and no filesystem write is implied. For a requested persistent save, `slot` identifies the server-owned save. The receiver validates `payload_len`, the complete payload length, and `server_step == engine.world.step_count` before accepting it.

### Join ordering

After `Hello`/`JoinSession` and content/protocol validation, the server sends `SystemSpec` followed by a complete current-state `SaveTransfer` on the reliable stream. The capture also establishes a reliable event cursor. The client may start with an empty presentation state, but must not render a partial world. Events at or before the captured step are discarded as already represented; later reliable events are applied in order. Datagram snapshots at or before the captured step are stale and dropped.

### Resync ordering

A severe-lag or reconnect path sends `ResyncRequest { from_server_step }`; the server captures the current authoritative state at the next completed-step boundary and sends a fresh full `SaveTransfer`. The client buffers or drops datagrams while the transfer is incomplete, validates and installs the complete payload as one presentation reset, clears the old interpolation/snapshot buffer, and resumes from the transferred step. A late or duplicate transfer for an older step must not overwrite newer presentation state.

The reliable stream preserves order, but transport fragmentation and coalescing are independent of message boundaries. If an ADR-0007 payload cannot fit the protocol's `MAX_FRAME_LEN`, the implementation must use an explicitly versioned chunking rule with total-length and per-chunk limits; it must never truncate the payload or fragment a datagram. Until that rule exists, an oversized transfer is a clean `Fatal`, not a partial resync.

## 5. Client save-envelope compatibility

The client uses the same ADR-0007 parser, migration, section registry, finite validation, and content checks to decode `SaveTransfer.payload`. A valid payload can therefore be inspected or exported unchanged through the existing client save codec/slot writer. Export writes the received bytes unchanged unless an explicit migration is requested; it does not route them through quantized wire state.

A network client never installs the payload into a live authoritative `PhysicsWorld` and never steps it. It uses the decoded state only to rebuild presentation and interpolation. Unknown optional sections follow ADR-0007's ignore rule; a missing required section, newer unsupported envelope/section version, malformed JSON, non-finite value, content mismatch, or ID mismatch is a typed error and leaves the existing presentation state untouched. Client local saves remain separate files and never overwrite a server session save. Browser storage remains unavailable unless an explicit browser adapter is provided.

## 6. Required tests

### Envelope and server save/load

- **Shared codec compatibility:** a real server capture is parsed by the client ADR-0007 codec; the f64 corpus (`-0.0`, subnormals, large/small finite values, low-bit values) round-trips bitwise. Raw world JSON and quantized `StateFrame` data are rejected as save payloads.
- **Complete boundary state:** nonempty contacts, attachments, dwell state, attitudes, RNG, gameplay sections, `next_id`, and simulation configuration survive capture and reload; mid-step and non-finite captures are rejected or deferred.
- **Deterministic continuation:** save/reload and 1000-step fixed-input replay are bitwise on the same binary/target, including mid-dock and immediately after contact; `ids_stable_across_save` remains true.
- **Atomic persistence:** interrupted writes preserve the previous good generation; corrupt JSON, wrong format/version, missing/newer required sections, non-finite values, and content/ID mismatches fail cleanly without mutating the live world.
- **Load continuation:** restored state resumes at the saved step with no stale pending input or duplicate edge command; failed loads leave state bitwise unchanged.

### Join, resync, and transport

- A late join receives `SystemSpec` plus a complete full-f64 `SaveTransfer` before ordinary snapshots; no quantized snapshot is reused as authoritative state.
- Partial and coalesced reliable-stream reads, duplicate requests, stale transfers, and events on both sides of the capture step produce no panic, duplication, or rollback.
- Severe lag and reconnect reset the interpolation/snapshot buffer and complete a full-state resync on native QUIC and wasm WebTransport; stale datagrams are dropped.
- Payload-length mismatches, malformed envelopes, oversized frames, and any implemented chunk boundary are tested; truncation is never accepted.
- Slow clients do not block the simulation thread, and save/transfer capture occurs at exactly one completed-step boundary.

### Authority and architecture

- A client cannot upload a world, load an arbitrary server save, overwrite a server slot, or step the authoritative world through the `NetMode` gate; invalid slots and oversized/malformed requests are rejected.
- `content_digest` mismatch is refused at `Hello`; protocol mismatch is refused at ALPN.
- `stellar-save` is Bevy-free, `stellar-server` has no Bevy dependency, and `stellar-physics` remains network-free.
