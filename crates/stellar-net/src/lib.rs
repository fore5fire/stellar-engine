//! Wire protocol crate for the Stellar engine (ADR-0009 D5, D6 item 2).
//!
//! Pure message types + quantization, **no transport yet**: QUIC
//! (`quinn`) and WebTransport endpoints land in later waves and feed
//! the same [`protocol`] types. This crate is a leaf — no Bevy, no
//! physics, no async runtime.
//!
//! * [`protocol`] — versioned stream/datagram message enums and
//!   framing (postcard bodies, `u32` LE length prefix on streams,
//!   tag byte on datagrams). Reliable stream: `Hello`, `Welcome`,
//!   `SnapshotKeyframe`, `Event`. Datagrams: `InputFrame`,
//!   `SnapshotDelta`.
//! * [`quantize`] — focus-relative, tiered fixed-point snapshot
//!   quantization per `docs/research/net-quantization.md` §3
//!   (near absolute 0.5 m, mid residual, far 6-bit residuals,
//!   escape entries for overflow). Decoded snapshot state is
//!   render-only and must never be written back into simulation
//!   state (research §6).
//!
//! Encoding choice: `postcard` (verified available offline,
//! version 1.1.3) for byte-oriented message bodies, per ADR-0009
//! D1; hand-rolled version/length framing and bit-packed quantized
//! payloads, since postcard has no bit packing. Snapshot bodies are
//! only ever encoded at the wire boundary — authoritative state
//! stays unquantized `f64`.

pub mod interest;
pub mod interpolate;
pub mod protocol;
pub mod quantize;
pub mod rate_limit;
pub mod transport;

pub use protocol::{
    ALPN, Datagram, DecodeError, DecodeOutcome, EncodeError, Hello, InputFrame, MAX_FRAME_LEN,
    PROTOCOL_VERSION, ReliableEvent, ShipThrust, SnapshotDelta, SnapshotKeyframe, StreamMessage,
    Welcome, decode_datagram, decode_stream_frame, encode_datagram, encode_stream,
};
pub use quantize::{
    BodyState, DecodedBody, QuantError, Tier, decode_delta, decode_keyframe, encode_delta,
    encode_keyframe, position_error_bound, tier_for_distance, velocity_error_bound,
};
