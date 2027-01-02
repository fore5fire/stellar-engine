# Research specification: wire protocol evolution and compatibility

- **Status:** Research specification / proposed contract; no code changes.
- **Audience:** Implementers of `stellar-net`, `stellar-server`, native QUIC,
  and WebTransport adapters.
- **Baseline:** ADR-0009 D3/D6, ADR-0016 D1/D2/D4,
  `docs/research/content-versioning.md`, `docs/research/tls-handshake.md`,
  `docs/research/connection-lifecycle.md`, and the current
  `crates/stellar-net/src/protocol.rs` and
  `crates/stellar-server/src/session.rs`.

## 1. Compatibility axes are independent

A release or content edit can change more than one axis. None of these values
may be used as a substitute for another:

| Axis | Current representation | Meaning | Required action on change |
|---|---|---|---|
| Wire format | `PROTOCOL_VERSION: u16 = 1` | Exact byte layout, tags, framing, codec, and wire semantics | Bump for a positional/layout/semantic wire change; update the ALPN and every mirror together. |
| Transport application version | native ALPN `stellar/1`; WebTransport must enforce the Stellar application version separately | Selects the compatible wire profile before application decoding | Change with `PROTOCOL_VERSION`; never negotiate an implicit downgrade. |
| Hello version | `Hello.protocol_version: u16` | Application-level confirmation of the wire profile | Must equal the outer frame version and the receiver's `PROTOCOL_VERSION`. |
| Simulation/content identity | `Hello.content_digest: [u8; 32]` | Identity of the resolved semantics that peers must share | Must match exactly; a mismatch refuses admission. |
| Content revision | `content_spec_version`, `system_seed` | Authoring revision and deterministic initial conditions | Update deliberately; a version number alone does not detect same-version edits. |
| Diagnostics | `build_info`, logs, source paths | Human-readable build/source information | Never use for compatibility decisions. |
| Source identity | `source_hash` per script/data file | Exact source bytes for save/replay identity | Changes for a comment edit; it is not automatically the semantic network digest. |
| Live reload | generation counter | Identifies a live installation only | Never persists or negotiates wire compatibility. |

The current protocol has no minor-version negotiation. `PROTOCOL_VERSION`
means exact equality, not “the newest version and everything older.” If a
future protocol supports multiple installed profiles, the supported set and
any ordered migration must be explicit; an unsupported older or newer version
is rejected rather than decoded with guessed semantics.

## 2. `PROTOCOL_VERSION` checks

### 2.1 Current wire envelope

The current codec uses these envelopes:

```text
reliable stream: u32 LE body_len || u16 LE PROTOCOL_VERSION || postcard(StreamMessage)
datagram:        u8 tag || u16 LE PROTOCOL_VERSION || postcard(Datagram)
Hello body:      Hello { protocol_version, content_digest, build_info }
```

The reliable length covers the version and body. The current datagram has no
length prefix and is never fragmented. These layouts are compatibility
contracts, not implementation details that may change silently.

### 2.2 Required check order

Every endpoint must perform the following checks before using a message:

1. **Transport/application version:** require the negotiated native ALPN
   `stellar/<PROTOCOL_VERSION>`. WebTransport may use HTTP/3 `h3` as its
   transport ALPN, but must separately require the Stellar application
   version/path policy. An ALPN mismatch is a transport refusal before
   `Hello`; it cannot be repaired by an application message.
2. **Envelope bounds and version:** enforce `MAX_FRAME_LEN`, then read the
   two-byte little-endian version before postcard decoding. Reject a mismatch
   as `DecodeError::VersionMismatch { found, expected }`. Do not decode an
   unknown layout with the current structs and reject it afterwards.
3. **Message integrity:** require a complete frame, valid tag/direction, and
   no trailing bytes. Truncated or partial input follows the pull-decoder's
   `Incomplete` path until complete; malformed complete input is an error.
4. **Hello cross-check:** for a reliable `Hello`, require both the outer frame
   version and `hello.protocol_version` to equal the local
   `PROTOCOL_VERSION`. A mismatch in either field is a refusal.
5. **Session admission:** only after version and digest validation may the
   server allocate a slot, send `Welcome`, or enable session routing. The
   server's `SessionManager::handle_hello` must retain its existing no-
   mutation-on-failure behavior.

The native and browser adapters, codec, and server mirrors must use the same
version constant. In particular, `ALPN` must remain exactly
`stellar/<PROTOCOL_VERSION>`; a constant-only bump without the corresponding
ALPN/application-version change is a release bug. Unknown datagram tags are
dropped and counted under the existing policy, while unknown reliable-stream
tags are protocol errors. Neither behavior may bypass the version gate.

## 3. Evolution and compatibility rules

| Change | Protocol/action | Digest/action |
|---|---|---|
| Diagnostic text, `build_info`, log wording, or non-semantic source comment | No bump | No digest change; source identity may still change separately. |
| Presentation-only mesh/material/colour/lighting/HUD change excluded from the semantic content view | No bump | No digest change. |
| Add/remove/reorder a field, change a type, enum discriminant, tag, framing rule, required message, or field meaning | Bump `PROTOCOL_VERSION` and ALPN/application version together; retain versioned fixtures | Re-evaluate semantic coverage separately. |
| Change quantization layout, scale/exponent table, or quantization constants | Bump `PROTOCOL_VERSION` and ALPN/application version | A render-only codec change need not change the semantic digest; an authoritative behavior change must. |
| Change physics rules, tuning, static content, IDs/ports, contact/attachment behavior, or authoritative script/data behavior | Bump protocol/ALPN if the wire contract also changes; never use a protocol bump as a substitute for identity validation | Compute a new digest and require exact peer matching. |
| Add an optional field or new message | Do **not** silently extend current positional `stellar/1`; use a new version or an explicitly designed, tested extension | Include any newly authoritative semantics in the digest. |
| Change digest algorithm or canonicalization profile | Coordinate a content migration; bump the wire version if the wire representation or negotiation changes | Old and new profiles are not implicitly equivalent; mismatch is a clean refusal unless an explicit migration exists. |
| Change `content_spec_version` without changing included definitions | No protocol bump by itself | A digest may remain unchanged only if the canonical semantic view is unchanged; document the revision semantics. |

Adding a field is not automatically additive in postcard: old readers may
reject unknown/trailing data, and field order is significant. A compatibility
shim must be registered per version and tested against frozen old/new
fixtures. Never silently rewrite a peer's version, digest, or content to make
it appear compatible.

## 4. Content digest contract

### 4.1 Computation and encoding

The digest is computed **after complete validation**, from one immutable,
canonical semantic view of the resolved session content. The proposed
algorithm is SHA-256 with an explicit domain/profile separator, for example
`stellar-content-digest/v1`, and the result is exactly 32 bytes. The profile
separator and canonicalization rules are part of the digest contract and must
have golden vectors.

Canonicalization MUST:

- include the digest profile/algorithm version and all semantic schema
  versions needed to interpret the input;
- sort maps and content records by stable IDs/paths, with duplicate detection;
  never iterate a `HashMap` or `HashSet` into the digest;
- preserve arrays whose order is semantic;
- use length-prefixed UTF-8 strings/bytes and fixed-width integer encoding;
- encode floats by their specified `f64::to_bits()` representation (with a
  fixed endianness), and reject non-finite authoritative values rather than
  hashing platform-dependent formatting;
- exclude runtime state, live generation counters, wall-clock values, and
  explicitly presentation-only fields.

The digest input includes, at minimum:

- `StepConfig`, integrator and softening rules, Yoshida weights/rules version;
- `system_seed`, `content_spec_version`, and the static system specification;
- authoritative body IDs/kinds/mass/radius/initial state, port layouts, and
  declared checkpoint data;
- contact and attachment configuration;
- gameplay-affecting combat, module, terrain, quest, faction, economy, mod,
  data, and resolved script semantics when they can affect the shared
  simulation.

It excludes runtime positions/velocities, RNG/live state, HUD state, and
presentation-only assets. Exact source bytes are represented by `source_hash`
where replay identity requires them; comments alone need not change the
semantic digest. If authoritative script behavior changes, its semantic
representation or a separate resolved-script identity must be included so
that the network digest changes.

### 4.2 Comparison and wire representation

The default session rule is exact equality of seed, content spec version, and
content digest. There is no “close enough” comparison and no automatic choice
of a newer digest. A same-version edit to an included definition must produce
a mismatch.

On the wire, `Hello.content_digest` is the **32 raw digest bytes**, not an
ASCII `sha256:<hex>` string. Hex with a `sha256:` prefix may be used in saves,
logs, or diagnostics, but must be encoded/decoded explicitly at that boundary.
`build_info` is diagnostic only and cannot bypass either check.

The current `Welcome` has no `content_digest` field. Current `stellar/1`
therefore provides server-side validation of the client's Hello, not
independent client-side verification of the server. Adding a Welcome digest
or bidirectional comparison requires a protocol-version/ALPN change; it must
not be silently added to `stellar/1`.

The current handshake types can compare supplied digests, but a shared
canonical digest producer and golden vectors are still required. An endpoint
must never send a placeholder/zero digest to make a session appear compatible.

## 5. Graceful rejection

Rejection is a normal protocol outcome, not a panic or a partial session.
Use a stable machine-readable reason (for example `unsupported_protocol`,
`content_digest_mismatch`, or `malformed_frame`) plus bounded diagnostic text
with found/expected values where useful.

| Condition | Required behavior |
|---|---|
| ALPN/application-version mismatch | Refuse/close during transport establishment; no Hello, Welcome, slot, or routing. |
| Outer frame or Hello version mismatch | Return the typed version error; on a reliable control stream send `Fatal`/`ReliableEvent::Fatal` when possible, finish the stream, and close. No Welcome or session mutation. |
| Digest mismatch | Refuse at Hello with a digest-mismatch `Fatal` when possible; do not allocate a slot, send Welcome, route datagrams, or mutate authoritative state. |
| Malformed, truncated, oversized, or trailing reliable data | Refuse/close from the handshake or established control stream; never continue with a partial message. |
| Malformed/wrong-version datagram after establishment | Drop and count it; keep the reliable control session alive. Before Welcome, do not associate it with a session. |
| Unknown datagram/stream tag | Drop/count the datagram; treat an unknown reliable tag as a protocol error and close. |
| Local content cannot be validated or digest cannot be computed | Fail session/startup configuration cleanly; do not connect with an invented identity. |
| Fatal received by a client | Enter `Closing`/`Closed`, report the refusal, and send no input or other session traffic. |

On server refusal, cleanup must be idempotent and release any pending
reservation exactly once. An already established authoritative world is not
reset because one peer was incompatible; clear that connection's pending
input at the next simulation boundary and leave other peers and sessions
running. Use the existing bounded close-drain/timeout policy rather than
waiting indefinitely for a refusal message. A corrected peer must retry on a
fresh connection/epoch; there is no automatic downgrade, digest fallback, or
partial Welcome.

## 6. Required tests

These are acceptance tests for the implementation; they are not claims that
the proposed contract is already implemented.

| Test | Setup and required assertion |
|---|---|
| `v1_wire_golden` | Decode committed v1 stream/datagram bytes and Hello; assert exact version bytes, ALPN `stellar/1`, and round-trip stability. |
| `outer_version_mismatch_before_decode` | Mutate the stream and datagram version independently; assert `VersionMismatch { found, expected }`, no postcard interpretation, and no panic. |
| `hello_version_cross_check` | Test outer-only and inner-only mismatches; assert both are refused and no Welcome/slot/routing occurs. |
| `version_mirrors_and_alpn` | Assert codec, server mirror, native ALPN, and WebTransport application-version checks all use the same value; a one-sided bump fails CI. |
| `digest_golden_and_ordering` | Use fixed canonical inputs and expected SHA-256 bytes; permute map insertion order and assert the same digest, while semantic array order changes it. |
| `digest_semantic_edit_detection` | Change each included config/rules/system/contact/gameplay input, including a same-version edit; assert a different digest. |
| `digest_exclusions_and_source_identity` | Change diagnostics and presentation-only fields; assert no digest change. Change source bytes and assert `source_hash` changes separately. |
| `digest_raw_wire_encoding` | Assert Hello carries exactly 32 raw bytes and rejects/does not confuse an ASCII hex representation. |
| `digest_mismatch_is_atomic_refusal` | Start with a good session, send a wrong digest, and assert Fatal/close, no Welcome, slot, route, or world mutation; another valid peer remains unaffected. |
| `version_mismatch_is_atomic_refusal` | Repeat for old and newer versions; assert no partial admission and an actionable found/expected diagnostic. |
| `first_bad_peer_does_not_stop_server` | Reject an incompatible first peer, then accept a corrected peer on a fresh epoch; assert simulation continues and cleanup is idempotent. |
| `datagram_errors_nonfatal_reliable_errors_fatal` | After establishment, inject wrong-version/malformed datagrams and reliable frames; assert drop/count versus close with the required state transitions. |
| `malformed_input_no_panic` | Fuzz/property-test truncated, oversized, trailing, unknown-tag, and arbitrary byte inputs; assert bounded errors and no panic. |
| `protocol_version_fixture_evolution` | Keep an immutable v1 fixture; verify it still decodes only as v1 and that an unsupported v2 is rejected until a v2 profile/fixture exists. |
| `welcome_digest_limitation` | Assert current Welcome lacks a digest and is not described as bidirectional verification; if a future version adds it, test client comparison before readiness. |
| `native_webtransport_parity` | Run version/digest refusal and successful join cases over loopback QUIC and WebTransport with identical application outcomes. |

Tests should use the headless codec/manager wherever possible, fake clocks for
timeouts, and loopback transports only for adapter parity. No test may rely on
wall-clock sleeps or on a live game window.

## 7. Implementation order

1. Freeze shared version/ALPN constants and golden v1 wire fixtures.
2. Specify and implement the canonical semantic digest producer and vectors.
3. Enforce version/digest checks before all admission mutations in the server
   manager and both transport adapters.
4. Implement typed refusal, bounded close, and idempotent cleanup.
5. Add the compatibility, failure-atomicity, and native/browser parity tests
   above before evolving the protocol or content set.

## Sources

- `docs/adr/0009-networking.md` (D3, D6)
- `docs/adr/0016-net-protocol.md` (D1, D2, D4)
- `docs/research/content-versioning.md`
- `docs/research/tls-handshake.md`
- `docs/research/connection-lifecycle.md`
- `crates/stellar-net/src/protocol.rs`
- `crates/stellar-server/src/session.rs`
