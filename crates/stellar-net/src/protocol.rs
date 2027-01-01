//! Wire protocol: versioned message enums and framing.
//!
//! Implements ADR-0009 D1/D2 (packet classes) and ADR-0009 D6 item 2
//! (`stellar_net` protocol crate, no transport yet): pure message
//! types plus encode/decode, so the codec can be tested headlessly
//! before QUIC/WebTransport glue lands.
//!
//! ## Framing
//!
//! * **Reliable stream**: `u32` little-endian length prefix, then a
//!   versioned body: `u16` little-endian [`PROTOCOL_VERSION`]
//!   followed by a [`postcard`] encoding of a [`StreamMessage`].
//!   [`decode_stream_frame`] is a pull decoder: it reports
//!   [`DecodeOutcome::Incomplete`] for partial reads instead of
//!   erroring, and rejects frames over [`MAX_FRAME_LEN`] (1 MiB)
//!   as soon as the length prefix is seen.
//! * **Datagrams**: a single tag byte (stable discriminant, not a
//!   postcard varint), then `u16` little-endian
//!   [`PROTOCOL_VERSION`], then a postcard encoding of a
//!   [`Datagram`]. No length prefix: QUIC datagrams preserve
//!   message boundaries (RFC 9221). Datagrams are never fragmented.
//!
//! Any positional wire change must bump [`PROTOCOL_VERSION`] (and
//! the ALPN, `stellar/<PROTOCOL_VERSION>`, once transport lands).
//! Decoders reject mismatched versions with
//! [`DecodeError::VersionMismatch`].
//!
//! ## Packet classes (ADR-0009 D2)
//!
//! * Stream: [`StreamMessage::Hello`], [`StreamMessage::Welcome`],
//!   [`StreamMessage::SnapshotKeyframe`], [`StreamMessage::Event`].
//!   Anything whose loss would corrupt state rides here.
//! * Datagram: [`Datagram::InputFrame`], [`Datagram::SnapshotDelta`].
//!   Anything a later tick supersedes rides here.
//!
//! Snapshot bodies are bit-packed quantized sections (see
//! [`crate::quantize`]); the message header is postcard-encoded and
//! the payload bytes follow as an opaque `Vec<u8>`. Construct
//! snapshots via [`SnapshotKeyframe::from_states`] /
//! [`SnapshotDelta::from_states`] and read them back via
//! [`SnapshotKeyframe::to_states`] / [`SnapshotDelta::to_states`].
//! Decoded snapshot state is render-only and must never be written
//! back into simulation state (research §6).

use serde::{Deserialize, Serialize};

use crate::quantize::{self, BodyState, DecodedBody, QuantError, encode_delta, encode_keyframe};

/// Wire format version. Bump on any positional wire change.
pub const PROTOCOL_VERSION: u16 = 1;

/// ALPN identifier for the (future) QUIC endpoint. Version-gating at
/// the ALPN means a mismatched build cannot complete the handshake.
pub const ALPN: &str = "stellar/1";

/// Maximum reliable-stream frame body length (1 MiB, ADR-0009 D1).
pub const MAX_FRAME_LEN: usize = 1_048_576;

/// Datagram tag for [`Datagram::InputFrame`].
pub const TAG_INPUT_FRAME: u8 = 0x01;
/// Datagram tag for [`Datagram::SnapshotDelta`].
pub const TAG_SNAPSHOT_DELTA: u8 = 0x02;

// ---------------------------------------------------------------------------
// Reliable-stream messages
// ---------------------------------------------------------------------------

/// Messages over the reliable ordered stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StreamMessage {
    Hello(Hello),
    Welcome(Welcome),
    SnapshotKeyframe(SnapshotKeyframe),
    Event(ReliableEvent),
}

/// Client -> server handshake (ADR-0009 D2/D3). `content_digest`
/// gates simulation semantics (physics rules + content), while
/// [`PROTOCOL_VERSION`] gates the wire format; a mismatch in either
/// must refuse the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u16,
    /// 32-byte digest of StepConfig, integrator rules, system spec
    /// and content spec version (ADR-0009 D3).
    pub content_digest: [u8; 32],
    pub build_info: String,
}

/// Server -> client handshake acceptance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub session_id: u64,
    pub slot_id: u64,
    /// Body id of this client's focus body (quantization anchor).
    pub focus_id: u64,
    pub server_step: u64,
}

/// Absolute, tiered quantized snapshot over the reliable stream
/// (research §3.2). Sent on join, every 50 snapshots, and on
/// demand after a delta-chain break. `payload` is the bit-packed
/// [`crate::quantize::encode_keyframe`] section for `count` bodies
/// in registry order, relative to `focus_position`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotKeyframe {
    pub server_step: u64,
    pub focus_id: u64,
    /// Barycentric position of the focus body at `server_step`.
    pub focus_position: [f64; 3],
    /// Number of bodies in `payload` (registry order).
    pub count: u32,
    pub payload: Vec<u8>,
}

impl SnapshotKeyframe {
    /// Build a keyframe from authoritative states. Encoding happens
    /// only here, at the wire boundary; the caller's states are
    /// untouched.
    pub fn from_states(
        server_step: u64,
        focus_id: u64,
        focus_position: [f64; 3],
        states: &[BodyState],
    ) -> Result<Self, QuantError> {
        Ok(Self {
            server_step,
            focus_id,
            focus_position,
            count: u32::try_from(states.len()).map_err(|_| QuantError::OutOfRange)?,
            payload: encode_keyframe(states, focus_position)?,
        })
    }

    /// Decode the quantized payload into absolute states.
    /// Render-only: never feed the result into simulation.
    pub fn to_states(&self) -> Result<Vec<DecodedBody>, QuantError> {
        quantize::decode_keyframe(&self.payload, self.focus_position, self.count as usize)
    }
}

/// Reliable gameplay events: loss of any of these would corrupt
/// state (ADR-0009 D2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ReliableEvent {
    Dock {
        body_id: u64,
        port_id: u32,
    },
    Undock {
        body_id: u64,
    },
    BodyRemoved {
        body_id: u64,
    },
    /// Gameplay-significant contact (merge/remove consequence).
    Contact {
        body_id_a: u64,
        body_id_b: u64,
    },
    Notice {
        message: String,
    },
    Fatal {
        reason: String,
    },
    SessionEnd {
        reason: String,
    },
}

// ---------------------------------------------------------------------------
// Datagram messages
// ---------------------------------------------------------------------------

/// Messages over unreliable datagrams.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Datagram {
    InputFrame(InputFrame),
    SnapshotDelta(SnapshotDelta),
}

/// Client -> server input, latest-wins (ADR-0009 D2). `seq` is a
/// per-connection high-water mark; the server replaces `latest`
/// only for `seq >= last_seq` and stamps `applied_seq` only when a
/// tick actually integrates the input. `last_applied_step` is the
/// ack piggyback that anchors the server's delta baseline
/// (research §3.2). Discrete edges are monotonic counters so a
/// dropped frame never swallows a press and a duplicate never
/// double-fires.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InputFrame {
    pub seq: u64,
    /// Server step this input is expected to take effect at.
    pub target_step: u64,
    /// Last snapshot step the client has applied (delta ack).
    pub last_applied_step: u64,
    pub inputs: Vec<ShipThrust>,
    pub counters: EdgeCounters,
}

/// One ship's thrust level: a piecewise-constant external
/// acceleration (m/s^2, barycentric) for the substeps it covers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShipThrust {
    pub body_id: u64,
    pub thrust: [f64; 3],
}

/// Monotonic edge counters for one-shot commands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeCounters {
    pub dock: u64,
    pub undock: u64,
    pub fire: u64,
}

/// Delta snapshot over datagrams (research §3). `payload` is the
/// bit-packed [`crate::quantize::encode_delta`] section for `count`
/// bodies in registry order, against the baseline at `base_step`
/// (the last step the client acknowledged). Clients drop datagrams
/// whose `base_step` does not match their last applied step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotDelta {
    pub server_step: u64,
    /// `applied_seq` of the input actually integrated for this
    /// snapshot (reconciliation state, not an ACK).
    pub applied_seq: u64,
    pub focus_id: u64,
    /// Barycentric position of the focus body at `server_step`.
    /// Required to decode near-tier absolute entries, which are
    /// focus-relative.
    pub focus_position: [f64; 3],
    /// Baseline snapshot step the deltas are computed against.
    pub base_step: u64,
    /// Whether far-tier velocity deltas are present in `payload`.
    pub include_far_velocity: bool,
    /// Number of bodies in `payload` (registry order).
    pub count: u32,
    pub payload: Vec<u8>,
}

impl SnapshotDelta {
    /// Build a delta from authoritative `current` states against
    /// the acknowledged `baseline`, for the interval `dt_s`.
    #[allow(clippy::too_many_arguments)]
    pub fn from_states(
        server_step: u64,
        applied_seq: u64,
        focus_id: u64,
        base_step: u64,
        focus_position: [f64; 3],
        current: &[BodyState],
        baseline: &[BodyState],
        dt_s: f64,
        include_far_velocity: bool,
    ) -> Result<Self, QuantError> {
        Ok(Self {
            server_step,
            applied_seq,
            focus_id,
            focus_position,
            base_step,
            include_far_velocity,
            count: u32::try_from(current.len()).map_err(|_| QuantError::OutOfRange)?,
            payload: encode_delta(
                current,
                baseline,
                focus_position,
                dt_s,
                include_far_velocity,
            )?,
        })
    }

    /// Decode the quantized payload against `baseline`. `dt_s` is
    /// the baseline-to-`server_step` interval. Render-only.
    pub fn to_states(
        &self,
        baseline: &[BodyState],
        dt_s: f64,
    ) -> Result<Vec<DecodedBody>, QuantError> {
        quantize::decode_delta(
            &self.payload,
            baseline,
            self.focus_position,
            dt_s,
            self.include_far_velocity,
            self.count as usize,
        )
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    #[error("postcard encode failed: {0}")]
    Postcard(String),
    #[error("frame of {0} bytes exceeds MAX_FRAME_LEN ({MAX_FRAME_LEN})")]
    TooLarge(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("incomplete frame: need more bytes")]
    Incomplete,
    #[error("frame length {0} exceeds MAX_FRAME_LEN ({MAX_FRAME_LEN})")]
    TooLarge(usize),
    #[error("protocol version mismatch: got {found}, expected {expected}")]
    VersionMismatch { found: u16, expected: u16 },
    #[error("unknown datagram tag {0:#04x}")]
    InvalidTag(u8),
    #[error("postcard decode failed: {0}")]
    Postcard(String),
    #[error("trailing bytes after decoded message")]
    TrailingBytes,
    #[error("frame body too short for version header")]
    TruncatedBody,
    #[error("quantized payload error: {0}")]
    Quant(#[from] QuantError),
}

/// Result of a pull-decode attempt on a stream buffer.
#[derive(Clone, Debug, PartialEq)]
pub enum DecodeOutcome {
    /// Fewer bytes than a complete frame; buffer more and retry.
    Incomplete,
    /// One complete frame; `consumed` bytes were read from the buffer.
    Frame(StreamMessage, usize),
}

fn check_version(found: u16) -> Result<(), DecodeError> {
    if found == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(DecodeError::VersionMismatch {
            found,
            expected: PROTOCOL_VERSION,
        })
    }
}

// ---------------------------------------------------------------------------
// Stream framing
// ---------------------------------------------------------------------------

/// Encode a stream message as `u32 LE length || u16 LE version ||
/// postcard body`. The length covers version + body only.
pub fn encode_stream(message: &StreamMessage) -> Result<Vec<u8>, EncodeError> {
    let mut body = Vec::with_capacity(128);
    body.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    let encoded =
        postcard::to_allocvec(message).map_err(|e| EncodeError::Postcard(e.to_string()))?;
    body.extend_from_slice(&encoded);
    if body.len() > MAX_FRAME_LEN {
        return Err(EncodeError::TooLarge(body.len()));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Pull-decode one stream frame from the front of `buf`.
pub fn decode_stream_frame(buf: &[u8]) -> Result<DecodeOutcome, DecodeError> {
    if buf.len() < 4 {
        return Ok(DecodeOutcome::Incomplete);
    }
    let len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
    if len > MAX_FRAME_LEN {
        return Err(DecodeError::TooLarge(len));
    }
    if buf.len() < 4 + len {
        return Ok(DecodeOutcome::Incomplete);
    }
    let body = &buf[4..4 + len];
    if body.len() < 2 {
        return Err(DecodeError::TruncatedBody);
    }
    check_version(u16::from_le_bytes(body[..2].try_into().unwrap()))?;
    let (message, rest) = postcard::take_from_bytes::<StreamMessage>(&body[2..])
        .map_err(|e| DecodeError::Postcard(e.to_string()))?;
    if !rest.is_empty() {
        return Err(DecodeError::TrailingBytes);
    }
    match &message {
        StreamMessage::Hello(hello) => check_version(hello.protocol_version)?,
        _ => {}
    }
    Ok(DecodeOutcome::Frame(message, 4 + len))
}

// ---------------------------------------------------------------------------
// Datagram framing
// ---------------------------------------------------------------------------

/// Encode a datagram as `tag byte || u16 LE version || postcard body`.
pub fn encode_datagram(datagram: &Datagram) -> Result<Vec<u8>, EncodeError> {
    let tag = match datagram {
        Datagram::InputFrame(_) => TAG_INPUT_FRAME,
        Datagram::SnapshotDelta(_) => TAG_SNAPSHOT_DELTA,
    };
    let encoded =
        postcard::to_allocvec(datagram).map_err(|e| EncodeError::Postcard(e.to_string()))?;
    let mut out = Vec::with_capacity(3 + encoded.len());
    out.push(tag);
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.extend_from_slice(&encoded);
    Ok(out)
}

/// Decode one datagram (message-boundary preserving; no length prefix).
pub fn decode_datagram(bytes: &[u8]) -> Result<Datagram, DecodeError> {
    if bytes.len() < 3 {
        return Err(DecodeError::Incomplete);
    }
    let tag = bytes[0];
    if !matches!(tag, TAG_INPUT_FRAME | TAG_SNAPSHOT_DELTA) {
        return Err(DecodeError::InvalidTag(tag));
    }
    check_version(u16::from_le_bytes(bytes[1..3].try_into().unwrap()))?;
    let (datagram, rest) = postcard::take_from_bytes::<Datagram>(&bytes[3..])
        .map_err(|e| DecodeError::Postcard(e.to_string()))?;
    if !rest.is_empty() {
        return Err(DecodeError::TrailingBytes);
    }
    // Tag byte and postcard discriminant must agree.
    let expected = match &datagram {
        Datagram::InputFrame(_) => TAG_INPUT_FRAME,
        Datagram::SnapshotDelta(_) => TAG_SNAPSHOT_DELTA,
    };
    if tag != expected {
        return Err(DecodeError::InvalidTag(tag));
    }
    Ok(datagram)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hello() -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            content_digest: [0xAB; 32],
            build_info: "stellar-net test 0.1.0".to_string(),
        }
    }

    fn sample_input() -> InputFrame {
        InputFrame {
            seq: 42,
            target_step: 1000,
            last_applied_step: 990,
            inputs: vec![
                ShipThrust {
                    body_id: 7,
                    thrust: [100.0, -50.0, 0.0],
                },
                ShipThrust {
                    body_id: 8,
                    thrust: [0.0, 0.0, 3_000.0],
                },
            ],
            counters: EdgeCounters {
                dock: 2,
                undock: 1,
                fire: 9,
            },
        }
    }

    fn states() -> Vec<BodyState> {
        vec![
            BodyState::new([100.0, 200.0, -50.0], [10.0, -20.0, 30.0]),
            BodyState::new([6.0e6, 8.0e6, 1.0e6], [30_000.0, -40_000.0, 5_000.0]),
            BodyState::new([3.0e8, 0.0, 1.0e7], [0.0, 100_000.0, 2_000.0]),
        ]
    }

    fn decode_one(buf: &[u8]) -> StreamMessage {
        match decode_stream_frame(buf).unwrap() {
            DecodeOutcome::Frame(m, consumed) => {
                assert_eq!(consumed, buf.len());
                m
            }
            DecodeOutcome::Incomplete => panic!("expected complete frame"),
        }
    }

    #[test]
    fn stream_roundtrip_all_message_types() {
        let messages = vec![
            StreamMessage::Hello(sample_hello()),
            StreamMessage::Welcome(Welcome {
                session_id: 1,
                slot_id: 2,
                focus_id: 7,
                server_step: 1234,
            }),
            StreamMessage::SnapshotKeyframe(
                SnapshotKeyframe::from_states(500, 7, [0.0; 3], &states()).unwrap(),
            ),
            StreamMessage::Event(ReliableEvent::Dock {
                body_id: 7,
                port_id: 3,
            }),
            StreamMessage::Event(ReliableEvent::Undock { body_id: 7 }),
            StreamMessage::Event(ReliableEvent::BodyRemoved { body_id: 99 }),
            StreamMessage::Event(ReliableEvent::Contact {
                body_id_a: 1,
                body_id_b: 2,
            }),
            StreamMessage::Event(ReliableEvent::Notice {
                message: "welcome".to_string(),
            }),
            StreamMessage::Event(ReliableEvent::Fatal {
                reason: "content_digest mismatch".to_string(),
            }),
            StreamMessage::Event(ReliableEvent::SessionEnd {
                reason: "server shutdown".to_string(),
            }),
        ];
        for msg in messages {
            let encoded = encode_stream(&msg).unwrap();
            assert_eq!(decode_one(&encoded), msg);
        }
    }

    #[test]
    fn datagram_roundtrip_all_message_types() {
        let datagrams = vec![
            Datagram::InputFrame(sample_input()),
            Datagram::SnapshotDelta(
                SnapshotDelta::from_states(
                    1000,
                    42,
                    7,
                    990,
                    [0.0; 3],
                    &states(),
                    &states(),
                    0.1,
                    true,
                )
                .unwrap(),
            ),
        ];
        for dg in datagrams {
            let encoded = encode_datagram(&dg).unwrap();
            assert_eq!(decode_datagram(&encoded).unwrap(), dg);
        }
    }

    #[test]
    fn keyframe_and_delta_decode_back_through_protocol() {
        let keyframe = SnapshotKeyframe::from_states(500, 7, [0.0; 3], &states()).unwrap();
        let decoded = keyframe.to_states().unwrap();
        assert_eq!(decoded.len(), 3);
        let pos_err = decoded[0]
            .position
            .iter()
            .zip(states()[0].position)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(pos_err <= 0.25 + 1e-9);

        // Advance the baseline by dt (plus a small residual) so the
        // delta exercises the residual path instead of escaping.
        let baseline = states();
        let current: Vec<BodyState> = baseline
            .iter()
            .map(|s| {
                BodyState::new(
                    [
                        s.position[0] + s.velocity[0] * 0.1 + 0.01,
                        s.position[1] + s.velocity[1] * 0.1 - 0.02,
                        s.position[2] + s.velocity[2] * 0.1 + 0.005,
                    ],
                    [s.velocity[0] + 0.1, s.velocity[1] - 0.1, s.velocity[2]],
                )
            })
            .collect();
        let delta =
            SnapshotDelta::from_states(1000, 42, 7, 990, [0.0; 3], &current, &baseline, 0.1, true)
                .unwrap();
        let decoded = delta.to_states(&baseline, 0.1).unwrap();
        assert_eq!(decoded.len(), 3);
        assert!(decoded.iter().all(|d| !d.escaped));
        assert!((decoded[2].position[0] - current[2].position[0]).abs() <= 0.25 + 1e-9);
    }

    #[test]
    fn version_mismatch_rejected_stream_and_datagram() {
        let mut bytes = encode_stream(&StreamMessage::Hello(sample_hello())).unwrap();
        bytes[4] = 99; // corrupt version low byte
        bytes[5] = 0;
        assert!(matches!(
            decode_stream_frame(&bytes),
            Err(DecodeError::VersionMismatch {
                found: 99,
                expected: PROTOCOL_VERSION
            })
        ));

        let mut bytes = encode_datagram(&Datagram::InputFrame(sample_input())).unwrap();
        bytes[1] = 2;
        assert!(matches!(
            decode_datagram(&bytes),
            Err(DecodeError::VersionMismatch {
                found: 2,
                expected: PROTOCOL_VERSION
            })
        ));

        // Hello carrying a stale protocol_version is also refused.
        let mut hello = sample_hello();
        hello.protocol_version = 999;
        let bytes = encode_stream(&StreamMessage::Hello(hello)).unwrap();
        assert!(matches!(
            decode_stream_frame(&bytes),
            Err(DecodeError::VersionMismatch { found: 999, .. })
        ));
    }

    #[test]
    fn partial_stream_is_incomplete_not_error() {
        let full = encode_stream(&StreamMessage::Hello(sample_hello())).unwrap();
        for cut in 0..full.len() {
            match decode_stream_frame(&full[..cut]).unwrap() {
                DecodeOutcome::Incomplete => {}
                DecodeOutcome::Frame(_, _) => panic!("cut {cut} decoded prematurely"),
            }
        }
        // Oversized length prefix is rejected immediately.
        let mut bad = (MAX_FRAME_LEN as u32 + 1).to_le_bytes().to_vec();
        bad.extend_from_slice(&[0u8; 8]);
        assert_eq!(
            decode_stream_frame(&bad),
            Err(DecodeError::TooLarge(MAX_FRAME_LEN + 1))
        );
    }

    #[test]
    fn trailing_bytes_and_bad_tag_rejected() {
        let mut bytes = encode_stream(&StreamMessage::Hello(sample_hello())).unwrap();
        // Grow the length prefix by one and append a junk byte.
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        bytes[..4].copy_from_slice(&(len + 1).to_le_bytes());
        bytes.push(0xFF);
        assert_eq!(decode_stream_frame(&bytes), Err(DecodeError::TrailingBytes));

        let mut dg = encode_datagram(&Datagram::InputFrame(sample_input())).unwrap();
        dg[0] = 0x7F;
        assert_eq!(decode_datagram(&dg), Err(DecodeError::InvalidTag(0x7F)));
        assert_eq!(decode_datagram(&dg[..2]), Err(DecodeError::Incomplete));
    }

    #[test]
    fn oversized_stream_encode_rejected() {
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            content_digest: [0u8; 32],
            build_info: "x".repeat(MAX_FRAME_LEN + 16),
        };
        assert!(matches!(
            encode_stream(&StreamMessage::Hello(hello)),
            Err(EncodeError::TooLarge(_))
        ));
    }
}
