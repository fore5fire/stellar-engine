# Research: multiplayer save/load, client envelopes, migration, and compatibility

- **Status:** Proposed implementation specification; documentation only.
- **Authority:** ADR-0007 defines the snapshot envelope and migration policy;
  ADR-0009 and ADR-0016 define server authority and wire behavior. This note
  resolves how those contracts apply to multiplayer saves and client-held
  envelopes. `docs/research/server-saves.md` defines capture, persistence, and
  transfer mechanics.
- **Scope:** v0.3 dedicated-server sessions over native QUIC and browser
  WebTransport. Local single-player file save/load is unchanged. Client-hosted
  authority, client-uploaded worlds, and cross-machine bitwise determinism are
  out of scope.

## 1. Separate authoritative saves from client envelopes

| Data | Owner and purpose | Permitted use |
|---|---|---|
| Authoritative server save | Dedicated server; persistent ADR-0007 `stellar-snapshot` JSON for save, operator load, replay verification, and full-state transfer | The server may validate, migrate, load, and continue its `PhysicsWorld` from it |
| Client `SaveTransfer.payload` envelope | Exact JSON bytes captured by the server and sent over the reliable ordered stream | Client decoding, presentation rebuild, inspection, and optional local export; never authoritative simulation |
| Wire `StateFrame` | Per-client quantized, focus-relative, datagram-sized render state | Presentation and interpolation only; never a save payload, resync source, or physics input |

The dedicated server is the only authority for the session world and save
store. A client may request a server save with `SaveRequest { slot }`, but it
cannot upload a world, replace an authoritative save, select arbitrary state
for loading, or step the server simulation. Slot validation includes save-root
containment and authorization; a client request contains no physics payload.

A server save and a client transfer envelope use the same ADR-0007 codec and
section registry through the headless `stellar-save` crate. They are not
separate network and disk formats. The transfer payload is the exact captured
JSON byte sequence, carried by Postcard `SaveTransfer` framing rather than by
JSON-encoded `StateFrame` data.

## 2. Authoritative save and load flows

### Server save

1. Capture all required engine and registered gameplay sections at one
   completed-step boundary, before the next `PhysicsWorld::step`.
2. Reject or defer capture with non-zero `external_accel`, in-flight
   contact/attachment resolution, non-finite numeric state, or any other
   invalid boundary.
3. Encode the complete, unquantized f64 ADR-0007 envelope, including body
   order and IDs, `next_id`, clocks, contacts, attachments, attitudes/RNG and
   gameplay sections, `StepConfig`, and continuation configuration.
4. Persist through a sibling temporary file, flush/sync, re-read and validate,
   then atomically install it where supported. Preserve the previous good
   generation; never use a destructive remove-then-rename fallback.
5. Keep save metadata and the canonical state hash in server-owned sidecar or
   index data. The hash is diagnostic, not an envelope field or resync
   payload.

A requested save does not mutate live state or truncate an existing save on
failure. An ephemeral join/resync transfer uses the reserved empty resync key
and implies no filesystem write.

### Server load

Loading reads only a verified server-owned save. Parsing, the migration chain,
finite and required-section validation, content identity, regenerated body
IDs, and port definitions all complete in staging before a simulation-boundary
swap. Any error leaves the live world bitwise unchanged.

On commit, the server restores the saved step, simulation configuration,
authoritative sections, and input-log checkpoint. Pending inputs and event
cursors from the prior session are cleared or explicitly reconciled so stale
inputs and duplicate edge commands cannot enter the restored world. Connection
ownership is restored from the saved session section or re-established before
input resumes. Clients receive a fresh full-state `SaveTransfer`, reset their
presentation state, and resume from the transferred step.

For v0.3, authoritative load is server-operator controlled. ADR-0016 D3 names
`LoadRequest`, but D1 does not define it. Do not invent or accept an arbitrary
client load payload; adding `LoadRequest` requires an explicit tagged protocol
decision with authorization and a protocol-version bump.

## 3. Join, resync, and client-envelope rules

After handshake and content validation, join sends `SystemSpec` followed by a
complete current-state `SaveTransfer` on the reliable ordered stream. Resync
uses the same payload and resets the client interpolation/snapshot buffers as
one presentation installation. Events at or before the captured step are
already represented; later events apply in order, and datagrams at or before
that step are stale.

The receiver validates `payload_len`, the complete payload length, and
`server_step == engine.world.step_count` where that engine-state check applies.
A late or duplicate transfer for an older step must not overwrite newer
presentation state. Partial and coalesced stream reads are decoded without
assuming transport reads are message boundaries.

If the complete ADR-0007 payload exceeds `MAX_FRAME_LEN`, use an explicitly
versioned chunking rule with total-length and per-chunk limits. Until that rule
exists, reject the transfer with a clean `Fatal`; never truncate it or fragment
a datagram.

A client decodes a valid envelope with the shared parser, migration chain,
section registry, finite validation, and content checks. The decoded state may
rebuild presentation only. It is never installed into a live authoritative
`PhysicsWorld`, stepped, or returned to the server as simulation state.

Export preserves the received bytes unchanged unless migration was explicitly
requested. Client local saves remain separate from server slots. Browser
storage remains unavailable unless an explicit browser adapter is supplied.

## 4. Migration and compatibility

1. Envelope versions increase monotonically. For `version < CURRENT`, run the
   ordered pure migration chain (`vN -> vN+1`) on the decoded JSON `Value`
   before typed deserialization. Additive defaults are permitted only where
   they preserve the intended state; transformations require migration steps.
2. Envelope migration does not rewrite named section payloads. Each registered
   section handles its own version through its loader. Unknown optional
   sections are ignored with diagnostics; a required section requested by the
   game must exist and be supported.
3. `version > CURRENT`, or a section version newer than the registered codec
   supports, returns a typed unsupported-version error. There is no partial
   decode, silent downgrade, or mutation of live state.
4. Schema compatibility is distinct from simulation compatibility.
   `content_digest` mismatch is refused at `Hello`; protocol/ALPN mismatch is
   refused during connection establishment. A successful schema migration does
   not make incompatible physics content interoperable.
5. Deterministic save/reload guarantees remain same-binary, same-target,
   fixed-input-sequence bitwise replay. State hashes verify diagnostics; they
   do not establish cross-machine lockstep or substitute for full-state transfer.

| Envelope or input | Required behavior |
|---|---|
| Current compatible envelope | Decode and validate completely; server load may stage and swap, client may rebuild presentation/export |
| Older supported envelope | Apply the registered migration chain in staging, then apply the corresponding rule above |
| Unknown optional section | Ignore it and continue after validation of all required state |
| Newer envelope or required-section version | Typed unsupported-version error; no state mutation |
| Missing required section, malformed JSON, non-finite value, content mismatch, or ID mismatch | Typed error; no state mutation |
| Raw world JSON or quantized `StateFrame` supplied as a save/resync payload | Reject; it is not an ADR-0007 envelope |

## 5. Required tests

### Codec, migration, and persistence

- Parse a real server capture with the client ADR-0007 codec. Round-trip the
  f64 corpus (`-0.0`, subnormals, large/small finite values, and low-bit values)
  bitwise; reject raw world JSON and quantized `StateFrame` data as saves.
- Verify contacts, attachments, dwell state, attitudes, RNG, gameplay sections,
  `next_id`, clocks, and simulation configuration survive capture and reload.
  Reject or defer mid-step and non-finite captures.
- Run 1000-step fixed-input save/reload replay bitwise on the same binary and
  target, including mid-dock, immediately after contact, and with attachments;
  keep `ids_stable_across_save` true.
- Exercise every migration step with committed versioned fixtures, including
  independent section migrations. Test unknown optional sections, missing
  required sections, newer envelope/section versions, and explicit migrated
  export versus byte-preserving export.
- Interrupt writes and confirm the previous good generation remains readable.
  Corrupt JSON, wrong format/version, non-finite values, and content/ID
  mismatches fail without mutating the live server world or client presentation.

### Load, transfer, and authority

- Confirm restored sessions resume at the saved step without stale pending
  input or duplicate edge commands; failed loads leave state bitwise unchanged.
- Verify late join receives `SystemSpec` plus a complete full-f64
  `SaveTransfer` before ordinary snapshots. Test severe-lag and reconnect resync
  over native QUIC and wasm WebTransport.
- Test partial/coalesced reliable-stream reads, duplicate requests, stale
  transfers, events on both sides of the capture step, payload-length mismatch,
  oversized frames, and every implemented chunk boundary. Never accept
  truncation or roll back newer presentation state.
- Confirm slow clients and disk I/O do not block the simulation thread, and
  capture occurs at exactly one completed-step boundary.
- Verify a client cannot upload a world, load an arbitrary server save,
  overwrite a server slot, or step authoritative simulation through the
  `NetMode` gate. Reject invalid slots and oversized/malformed requests.
- Confirm `content_digest` mismatch is refused at `Hello`, protocol mismatch at
  ALPN, `stellar-save` remains Bevy-free, `stellar-server` has no Bevy
  dependency, and `stellar-physics` remains network-free.
