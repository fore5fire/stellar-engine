# TLS, certificates, and application handshake for QUIC/WebTransport

Status: research specification; no implementation. This note complements
`quic-transport.md` and ADR-0009. The current wire types in
`crates/stellar-net/src/protocol.rs` are the source of truth for `stellar/1`.

## 1. Security boundaries

QUIC uses TLS 1.3 for confidentiality, integrity, and server authentication.
Three different checks must not be conflated:

1. **Certificate authentication** proves which server the client connected to.
2. **Protocol negotiation/versioning** selects the wire format. Native QUIC uses
   ALPN; the application also checks `PROTOCOL_VERSION` in every stream frame.
3. **`content_digest` compatibility** refuses different simulation/content
   semantics. It is a drift guard, not a secret, signature, or authentication
   mechanism.

A successful TLS handshake is not a successful Stellar session. The client is
ready only after the validated Hello/Welcome exchange; a QUIC connection alone
must not enable session routing.

## 2. Certificate policy

### Development

- The native server may mint a fresh self-signed certificate with `rcgen` at
  boot, as specified by ADR-0009, with no client authentication. This is
  development/LAN-only.
- A native development client may use an explicit verifier only when that
  opt-in is deliberate and restricted to development. Prefer pinning the exact
  leaf certificate (or a documented public-key fingerprint) obtained through a
  trusted channel. A verifier that accepts every certificate is not
  authentication and must never be used in a shipping configuration.
- Browsers cannot disable certificate verification. For WebTransport, either
  use a normally trusted CA certificate or supply
  `serverCertificateHashes` with an explicit, trusted provisioning channel.
  The WebTransport hash is SHA-256 over the **leaf certificate DER**, not over
  the whole chain or the SPKI. The certificate must satisfy the browser's
  custom-certificate requirements, including X.509v3, a validity period no
  longer than two weeks, and an allowed key algorithm (ECDSA P-256 is the
  interoperable default). A fresh per-boot certificate therefore requires
  reliable pin distribution and rotation; it is not automatically usable by a
  browser.
- Self-signed certificates and certificate hashes must not be fetched from the
  same unauthenticated endpoint whose identity they are meant to establish.

### Production

- Prefer a CA-issued certificate and normal PKI verification on both transports.
  The native `server_name` must match a certificate SAN, and the WebTransport
  HTTPS URL must match the certificate identity. Validate the chain, hostname,
  and validity period; do not silently fall back to an accepting verifier.
- An explicit certificate pin is an alternative only when the pin is
  provisioned out of band and has a tested rotation/revocation process. It must
  be an explicit security decision, not a replacement for PKI by accident.
- Production private keys must be protected and must not be logged or included
  in build metadata. Development keys may be ephemeral, but browser pinning
  still has the validity and provisioning constraints above.
- The server does not authenticate clients with TLS client certificates. TLS
  server authentication does not authorize a user or slot. Exposed multiplayer
  still needs a separate token/session authorization design (ADR-0009 lists
  this as an upgrade path).

## 3. ALPN and WebTransport negotiation

### Native QUIC

Both client and server rustls configurations must offer exactly the current
ALPN identifier:

```rust
tls.alpn_protocols = vec![ALPN.as_bytes().to_vec()]; // b"stellar/1"
```

Use TLS 1.3 and fail the QUIC/TLS handshake on an ALPN mismatch before reading
or processing `Hello`. Do not add fallback ALPN values that would let an
incompatible peer continue. ALPN gates the wire format; it does not replace the
`Hello.protocol_version` check or the content-digest check.

### WebTransport

Browser JavaScript cannot configure Quinn/rustls ALPN directly. WebTransport
over HTTP/3 uses the HTTP/3 ALPN (`h3`); `stellar/1` must not be configured as
the sole TLS ALPN on the browser-facing HTTP/3 listener or the browser handshake
will fail.

The WebTransport API's `protocols` option is HTTP application-protocol
negotiation (`WT-Available-Protocols` and the server's `WT-Protocol` response),
not native TLS ALPN. Where supported, the browser should offer
`protocols: ["stellar/1"]` and require the selected protocol to be
`stellar/1` before sending Hello. The server should select that value or reject
the WebTransport session. If the browser/library does not support this option,
the application handshake remains mandatory: require the first Hello/frame
version and use a dedicated HTTPS path/port as an additional guard. Native and
browser adapters must still produce the same Stellar stream protocol.

## 4. Hello, Welcome, and content digest

### Current `stellar/1` behavior

1. The client computes the expected session/configuration digest using the
   canonical semantic rules in `content-versioning.md`: stable ordering and
   numeric encoding, including StepConfig/integrator/softening, Yoshida
   weights/rules, system spec/seed, content spec version and definitions, and
   contact/attachment configuration. Never iterate a `HashMap`/`HashSet`
   directly. `build_info` is diagnostic only and is not part of compatibility.
2. The client sends the first complete reliable-stream message as
   `StreamMessage::Hello` with `protocol_version: PROTOCOL_VERSION` and a
   32-byte `content_digest`. If SHA-256 is used, the wire value is the 32 raw
   digest bytes, not an ASCII `sha256:<hex>` string.
3. The server accepts only a valid first Hello, checks its protocol version,
   and compares the digest exactly with the expected digest for that session.
   A malformed frame, wrong first message, duplicate Hello, version mismatch,
   or digest mismatch is a refusal. Send `ReliableEvent::Fatal` when possible,
   finish the stream, and close with a nonzero application error and a bounded
   reason. Do not send Welcome or route session datagrams.
4. On success, the server sends `Welcome` on the same ordered stream. The client
   handles `Fatal` as refusal and accepts only the expected first `Welcome`;
   it must not mark the session ready on a QUIC connection or on an arbitrary
   stream message. Apply the 10-second initial handshake timeout.
5. The client sends no input datagrams before Welcome. The server enables session
   routing only after validated Hello and establishment/sending of Welcome; it
   must not infer readiness from datagram arrival.

### Welcome digest limitation

The current `Welcome` type contains only `session_id`, `slot_id`, `focus_id`,
and `server_step`; it has **no `content_digest` field**. Thus `stellar/1`
provides server-side digest validation before Welcome, but no independent
client-side comparison of a digest in Welcome. Welcome is evidence that the
server accepted the Hello on that ordered connection, not proof that a
malicious server used the expected semantics.

ADR-0016 proposes a `Welcome.content_digest`, but that is not the current
`protocol.rs` API and must not be silently added under `stellar/1`. If the
proposal is reconciled, specify a new protocol version and corresponding native
ALPN change, and require the client to compare Welcome's digest with its local
expected digest before marking ready. Until then, do not claim bidirectional
digest validation.

## 5. Security requirements

- Use TLS 1.3; reject older TLS versions. Do not use 0-RTT for Hello, session
  setup, or input until replay risk has been explicitly addressed; the initial
  handshake must be validated in 1-RTT.
- Keep certificate verification, ALPN/version checks, and digest checks as
  separate mandatory gates. No gate may silently disable another.
- Never ship the accept-all development verifier or treat a matching ALPN or
  digest as proof of server identity.
- Bound handshake time, frame sizes, and refusal reasons; do not log private
  keys, tokens, or sensitive session data. Browser sessions should additionally
  enforce the expected Origin and any required user authorization.
- Certificate rotation and pin rotation must be tested together; a fresh
  self-signed certificate without a trusted pin update is a denial-of-service
  and trust-management issue, not a security feature.

## 6. Tests

### Configuration and unit tests

- Assert native client/server ALPN is exactly `b"stellar/1"`; verify an ALPN
  mismatch fails before Hello and that no fallback ALPN is accepted.
- Verify development self-signed certificates succeed only with the explicit
  development verifier or trusted pin, while production/no-verification and
  wrong-pin configurations fail. Test CA chain, SAN/hostname, and expiry
  rejection with wrong certificates.
- Test WebTransport certificate-hash provisioning with the leaf DER hash,
  including wrong-hash rejection and the browser validity/key requirements.
  Do not test SPKI hashing as though it were the WebTransport algorithm.
- Use golden canonicalization vectors for `content_digest`: map iteration order
  must not matter, semantic ordering must be preserved, and every included
  physics/content change must change the digest. Changing only `build_info`
  must not change it.
- Exercise the handshake state machine: matching Hello leads to Welcome and
  readiness; digest/version mismatch, wrong first message, duplicate Hello,
  malformed frame, and timeout produce refusal/close with no Welcome, session
  routing, or pre-Welcome input.
- Assert the current `stellar/1` Welcome shape has no digest field. If a future
  version adds one, test client rejection of a mismatched Welcome digest before
  readiness.

### Loopback/native and browser integration tests

- Native development: explicit pin succeeds; wrong pin and an unpinning
  production client fail. CA mode succeeds with the correct SAN and fails with
  a wrong SAN or untrusted chain.
- Native `stellar/1`: matching Hello/digest reaches Welcome; every mismatch and
  ALPN failure leaves no established session or routed datagrams.
- WebTransport: test both CA and explicitly provisioned leaf-hash connections,
  wrong-hash/untrusted-certificate failure, HTTP/3 `h3` negotiation, and the
  optional WebTransport `stellar/1` protocol selection where supported.
- Run the same Hello/Welcome/digest refusal cases over native QUIC and
  WebTransport to verify adapter parity, including timeout and close behavior.
- Verify certificate/pin rotation, no 0-RTT session setup, and that a failed or
  unauthorized handshake cannot enable input or snapshot routing.

## Sources

- `docs/research/quic-transport.md` §§3–4 and §8.
- `docs/adr/0009-networking.md` D1/D3/D6.
- `docs/adr/0016-net-protocol.md` D1 (proposal only for the current wire API).
- `crates/stellar-net/src/protocol.rs` (`ALPN`, `Hello`, `Welcome`).
- `docs/research/content-versioning.md` §1.4.
- RFC 9001 §§4.2 and 8.1 (TLS 1.3 and authenticated ALPN negotiation):
  <https://www.rfc-editor.org/rfc/rfc9001.html>
- RFC 9114 (HTTP/3 and `h3`):
  <https://www.rfc-editor.org/rfc/rfc9114.html>
- W3C WebTransport §§6.3 and 15.9 (application protocols and certificate
  hashes): <https://www.w3.org/TR/webtransport/>
