//! Focus-relative, tiered, fixed-point snapshot quantization.
//!
//! Implements the scheme fixed by `docs/research/net-quantization.md`
//! §3 (feeding ADR-0009 D4/D6 item 1): positions and velocities are
//! encoded relative to a per-client *focus* position, in three
//! distance tiers with different resolutions and update behaviour.
//! Quantized state is render-only, forever: nothing in this crate
//! (or its callers) may write decoded state back into `PhysicsWorld`
//! (research §6 divergence trap). The server keeps unquantized `f64`
//! state and quantizes only at the wire boundary.
//!
//! ## Encoding layout
//!
//! A quantized section is a bit-packed sequence of bodies, **in
//! replication-registry order** (the order bodies were listed in the
//! static system spec sent once over the reliable stream). Body ids
//! are therefore implicit by index and are not repeated on the wire
//! (research §3/§5 budget assumes this). Each body starts with a
//! 1-bit escape flag:
//!
//! * **Escaped** (rare): absolute focus-relative position at
//!   32 bits/axis, step 1.0 m, and absolute velocity at 24 bits/axis,
//!   step 0.5 m/s. Used whenever the tiered encoding would overflow
//!   (huge residual, no baseline entry, velocity out of tier range),
//!   so encoding finite state never fails except for non-finite
//!   input or escape-range overflow. One escaped entry is the
//!   research §3.1 "escape code" cost.
//! * **Not escaped**: a 2-bit tier (`Near = 0`, `Mid = 1`, `Far = 2`)
//!   followed by the tier's fixed-width fields.
//!
//! ## Tiers (by distance from the focus, research §3.1)
//!
//! | Tier | Range | Keyframe | Delta |
//! |---|---|---|---
//! | Near | d < 2^21 m | Absolute, focus-relative | Absolute, focus-relative (self-healing) |
//! | Mid | 2^21 ≤ d < 2^27 m | Absolute, focus-relative | Residual vs constant-velocity prediction + velocity delta vs baseline |
//! | Far | d ≥ 2^27 m | Absolute, focus-relative | Residual vs prediction + velocity delta vs baseline (optional, multi-rate) |
//!
//! Near absolute encoding makes near-tier loss self-healing (no delta
//! chain). Mid/far deltas are against the **last acknowledged**
//! baseline snapshot (ack piggybacked in `InputFrame`, research
//! §3.2); the caller supplies that baseline. `dt_s` is the time
//! between baseline and current snapshot, used only for the
//! constant-velocity prediction `baseline_pos + baseline_vel * dt_s`.
//!
//! Far-tier velocity deltas may be omitted (`include_far_velocity =
//! false`, the 1 Hz multi-rate mode); the decoder then keeps the
//! baseline velocity for far bodies.
//!
//! ## Error bounds
//!
//! Every field is round-to-nearest fixed point, so decoded values
//! differ from encoded values by at most half a step (plus the
//! prediction term for delta positions, which is exact arithmetic
//! in `f64` on both sides). See [`position_error_bound`] and
//! [`velocity_error_bound`].

use serde::{Deserialize, Serialize};

/// Near tier: distance from the focus below `2^21` m.
pub const NEAR_RANGE_M: f64 = 2_097_152.0; // 2^21
/// Mid tier: distance from the focus below `2^27` m (far otherwise).
pub const MID_RANGE_M: f64 = 134_217_728.0; // 2^27

/// Near position step, m (keyframe and delta alike).
pub const NEAR_POS_STEP: f64 = 0.5;
/// Near velocity step, m/s (keyframe and delta alike).
pub const NEAR_VEL_STEP: f64 = 0.5;
/// Mid keyframe position step, m.
pub const MID_KEYFRAME_POS_STEP: f64 = 64.0;
/// Far keyframe position step, m. 21 bits signed covers ±(2^20−1)·step;
/// 1024 m reaches ~1.07e9 m, covering the whole pocket system (belt and
/// outer bodies) before the escape code is needed.
pub const FAR_KEYFRAME_POS_STEP: f64 = 1024.0;
/// Mid/far keyframe velocity step, m/s.
pub const KEYFRAME_VEL_STEP: f64 = 1.0;
/// Mid/far delta position residual step, m.
pub const DELTA_POS_STEP: f64 = 0.5;
/// Mid/far delta velocity step, m/s.
pub const DELTA_VEL_STEP: f64 = 1.0;
/// Escape absolute position step, m.
pub const ESCAPE_POS_STEP: f64 = 1.0;
/// Escape absolute velocity step, m/s.
pub const ESCAPE_VEL_STEP: f64 = 0.5;

/// Which encoding a body got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tier {
    Near,
    Mid,
    Far,
}

impl Tier {
    /// Wire code stored in the 2-bit tier field.
    fn code(self) -> u64 {
        match self {
            Tier::Near => 0,
            Tier::Mid => 1,
            Tier::Far => 2,
        }
    }

    fn from_code(code: u64) -> Result<Self, QuantError> {
        match code {
            0 => Ok(Tier::Near),
            1 => Ok(Tier::Mid),
            2 => Ok(Tier::Far),
            other => Err(QuantError::InvalidTier(other)),
        }
    }
}

/// Distance tier for a focus-relative distance, research §3.1.
pub fn tier_for_distance(distance_m: f64) -> Tier {
    if distance_m < NEAR_RANGE_M {
        Tier::Near
    } else if distance_m < MID_RANGE_M {
        Tier::Mid
    } else {
        Tier::Far
    }
}

/// One body's authoritative (unquantized) dynamic state, barycentric.
/// Static data (id, kind, mass, radius) never enters a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyState {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
}

impl BodyState {
    pub fn new(position: [f64; 3], velocity: [f64; 3]) -> Self {
        Self { position, velocity }
    }
}

/// A decoded body: absolute (barycentric) position/velocity, the tier
/// it was encoded at (`None` when escaped), and whether it escaped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecodedBody {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub tier: Option<Tier>,
    pub escaped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QuantError {
    #[error("non-finite input value")]
    NonFinite,
    #[error("value out of representable range (escape encoding also overflowed)")]
    OutOfRange,
    #[error("truncated quantized payload")]
    Truncated,
    #[error("invalid tier code {0}")]
    InvalidTier(u64),
}

/// Worst-case absolute position error for a decoded body of `tier`
/// (`None` = escaped), in `f64`, i.e. half the encoding step.
pub fn position_error_bound(tier: Option<Tier>, keyframe: bool) -> f64 {
    match tier {
        None => ESCAPE_POS_STEP / 2.0,
        Some(Tier::Near) => NEAR_POS_STEP / 2.0,
        Some(Tier::Mid) => {
            if keyframe {
                MID_KEYFRAME_POS_STEP / 2.0
            } else {
                DELTA_POS_STEP / 2.0
            }
        }
        Some(Tier::Far) => {
            if keyframe {
                FAR_KEYFRAME_POS_STEP / 2.0
            } else {
                DELTA_POS_STEP / 2.0
            }
        }
    }
}

/// Worst-case absolute velocity error for a decoded body of `tier`
/// (`None` = escaped), in `f64`, i.e. half the encoding step.
pub fn velocity_error_bound(tier: Option<Tier>, keyframe: bool) -> f64 {
    match tier {
        None => ESCAPE_VEL_STEP / 2.0,
        Some(Tier::Near) => NEAR_VEL_STEP / 2.0,
        Some(_) => {
            if keyframe {
                KEYFRAME_VEL_STEP / 2.0
            } else {
                DELTA_VEL_STEP / 2.0
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bit packing (LSB-first, little-endian bytes)
// ---------------------------------------------------------------------------

struct BitWriter {
    buf: Vec<u8>,
    bit_pos: usize, // total bits written
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            bit_pos: 0,
        }
    }

    fn write_bits(&mut self, value: u64, width: u32) {
        debug_assert!(width > 0 && width <= 32);
        let mut remaining = value;
        for _ in 0..width {
            let byte_index = self.bit_pos / 8;
            if byte_index == self.buf.len() {
                self.buf.push(0);
            }
            if remaining & 1 == 1 {
                self.buf[byte_index] |= 1 << (self.bit_pos % 8);
            }
            remaining >>= 1;
            self.bit_pos += 1;
        }
    }

    fn write_signed(&mut self, code: i64, width: u32) {
        debug_assert!(width > 0 && width <= 32);
        let mask = if width == 32 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        self.write_bits((code as u64) & mask, width);
    }

    fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, bit_pos: 0 }
    }

    fn read_bits(&mut self, width: u32) -> Result<u64, QuantError> {
        let mut value: u64 = 0;
        for i in 0..width {
            let byte_index = self.bit_pos / 8;
            if byte_index >= self.bytes.len() {
                return Err(QuantError::Truncated);
            }
            if self.bytes[byte_index] >> (self.bit_pos % 8) & 1 == 1 {
                value |= 1u64 << i;
            }
            self.bit_pos += 1;
        }
        Ok(value)
    }

    fn read_signed(&mut self, width: u32) -> Result<i64, QuantError> {
        let raw = self.read_bits(width)?;
        let sign_bit = 1u64 << (width - 1);
        if raw & sign_bit != 0 {
            Ok(raw as i64 - (1i64 << width))
        } else {
            Ok(raw as i64)
        }
    }
}

// ---------------------------------------------------------------------------
// Quantization helpers
// ---------------------------------------------------------------------------

fn check_finite_vec(v: [f64; 3]) -> Result<(), QuantError> {
    if v.iter().all(|c| c.is_finite()) {
        Ok(())
    } else {
        Err(QuantError::NonFinite)
    }
}

/// Quantize one component to a code in a `width`-bit signed field.
/// `None` if the rounded code does not fit (caller escapes instead).
fn quantize_component(value: f64, step: f64, width: u32) -> Option<i64> {
    if !value.is_finite() {
        return None;
    }
    let code = (value / step).round();
    if !code.is_finite() {
        return None;
    }
    let min = -(1i64 << (width - 1));
    let max = (1i64 << (width - 1)) - 1;
    if code < min as f64 || code > max as f64 {
        return None;
    }
    Some(code as i64)
}

fn quantize_vec(v: [f64; 3], step: f64, width: u32) -> Option<[i64; 3]> {
    Some([
        quantize_component(v[0], step, width)?,
        quantize_component(v[1], step, width)?,
        quantize_component(v[2], step, width)?,
    ])
}

fn decode_vec(codes: [i64; 3], step: f64) -> [f64; 3] {
    [
        codes[0] as f64 * step,
        codes[1] as f64 * step,
        codes[2] as f64 * step,
    ]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn length(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn write_escape(w: &mut BitWriter, rel: [f64; 3], velocity: [f64; 3]) -> Result<(), QuantError> {
    let pos = quantize_vec(rel, ESCAPE_POS_STEP, 32).ok_or(QuantError::OutOfRange)?;
    let vel = quantize_vec(velocity, ESCAPE_VEL_STEP, 24).ok_or(QuantError::OutOfRange)?;
    w.write_bits(1, 1); // escape flag
    for code in pos {
        w.write_signed(code, 32);
    }
    for code in vel {
        w.write_signed(code, 24);
    }
    Ok(())
}

fn read_escape(r: &mut BitReader<'_>) -> Result<([f64; 3], [f64; 3]), QuantError> {
    let pos = [r.read_signed(32)?, r.read_signed(32)?, r.read_signed(32)?];
    let vel = [r.read_signed(24)?, r.read_signed(24)?, r.read_signed(24)?];
    Ok((
        decode_vec(pos, ESCAPE_POS_STEP),
        decode_vec(vel, ESCAPE_VEL_STEP),
    ))
}

/// Keyframe field widths per tier: (pos width, pos step, vel width, vel step).
fn keyframe_spec(tier: Tier) -> (u32, f64, u32, f64) {
    match tier {
        Tier::Near => (24, NEAR_POS_STEP, 20, NEAR_VEL_STEP),
        Tier::Mid => (22, MID_KEYFRAME_POS_STEP, 19, KEYFRAME_VEL_STEP),
        Tier::Far => (21, FAR_KEYFRAME_POS_STEP, 19, KEYFRAME_VEL_STEP),
    }
}

/// Delta field widths per tier: (residual width, residual step,
/// velocity width, velocity step). Near uses the keyframe/absolute spec.
/// Mid: 12-bit residuals (±1024 m at 0.5 m steps) for planetary-range
/// residuals; Far: 6-bit residuals (±15.5 m) with optional 10-bit
/// velocity deltas — the bulk of the system, kept to ~21 bits/body so
/// 254 bodies fit one datagram (see `pessimistic_254_body_budget`).
fn delta_spec(tier: Tier) -> (u32, f64, u32, f64) {
    match tier {
        Tier::Mid => (12, DELTA_POS_STEP, 14, DELTA_VEL_STEP),
        Tier::Far => (6, DELTA_POS_STEP, 10, DELTA_VEL_STEP),
        Tier::Near => unreachable!("near tier uses keyframe_spec"),
    }
}

// ---------------------------------------------------------------------------
// Keyframe encode/decode
// ---------------------------------------------------------------------------

/// Encode `states` as a keyframe section relative to
/// `focus_position` (barycentric). Bodies are written in slice
/// order; the caller must use the same order when decoding.
pub fn encode_keyframe(
    states: &[BodyState],
    focus_position: [f64; 3],
) -> Result<Vec<u8>, QuantError> {
    check_finite_vec(focus_position)?;
    let mut w = BitWriter::new();
    for state in states {
        check_finite_vec(state.position)?;
        check_finite_vec(state.velocity)?;
        let rel = sub(state.position, focus_position);
        let tier = tier_for_distance(length(rel));
        let (pw, pstep, vw, vstep) = keyframe_spec(tier);
        match (
            quantize_vec(rel, pstep, pw),
            quantize_vec(state.velocity, vstep, vw),
        ) {
            (Some(pos), Some(vel)) => {
                w.write_bits(0, 1);
                w.write_bits(tier.code(), 2);
                for code in pos {
                    w.write_signed(code, pw);
                }
                for code in vel {
                    w.write_signed(code, vw);
                }
            }
            _ => write_escape(&mut w, rel, state.velocity)?,
        }
    }
    Ok(w.into_bytes())
}

/// Decode a keyframe section written by [`encode_keyframe`].
/// `count` is the number of bodies (from the message header).
pub fn decode_keyframe(
    bytes: &[u8],
    focus_position: [f64; 3],
    count: usize,
) -> Result<Vec<DecodedBody>, QuantError> {
    let mut r = BitReader::new(bytes);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if r.read_bits(1)? == 1 {
            let (rel, velocity) = read_escape(&mut r)?;
            out.push(DecodedBody {
                position: add(focus_position, rel),
                velocity,
                tier: None,
                escaped: true,
            });
        } else {
            let tier = Tier::from_code(r.read_bits(2)?)?;
            let (pw, pstep, vw, vstep) = keyframe_spec(tier);
            let pos = [r.read_signed(pw)?, r.read_signed(pw)?, r.read_signed(pw)?];
            let vel = [r.read_signed(vw)?, r.read_signed(vw)?, r.read_signed(vw)?];
            out.push(DecodedBody {
                position: add(focus_position, decode_vec(pos, pstep)),
                velocity: decode_vec(vel, vstep),
                tier: Some(tier),
                escaped: false,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Delta encode/decode
// ---------------------------------------------------------------------------

/// Encode `current` as a delta section against `baseline` (the
/// client-acked snapshot, same registry order), relative to the
/// current `focus_position`. `dt_s` is current-minus-baseline time
/// for the constant-velocity prediction. When
/// `include_far_velocity` is false, far-tier velocity deltas are
/// omitted (multi-rate mode; decoder keeps baseline velocity).
/// Bodies missing from `baseline` escape as absolute entries.
pub fn encode_delta(
    current: &[BodyState],
    baseline: &[BodyState],
    focus_position: [f64; 3],
    dt_s: f64,
    include_far_velocity: bool,
) -> Result<Vec<u8>, QuantError> {
    if !dt_s.is_finite() {
        return Err(QuantError::NonFinite);
    }
    check_finite_vec(focus_position)?;
    let mut w = BitWriter::new();
    for (i, state) in current.iter().enumerate() {
        check_finite_vec(state.position)?;
        check_finite_vec(state.velocity)?;
        let rel = sub(state.position, focus_position);
        let tier = tier_for_distance(length(rel));
        let Some(base) = baseline.get(i) else {
            write_escape(&mut w, rel, state.velocity)?;
            continue;
        };
        check_finite_vec(base.position)?;
        check_finite_vec(base.velocity)?;
        if tier == Tier::Near {
            // Absolute, self-healing — same spec as a keyframe.
            let (pw, pstep, vw, vstep) = keyframe_spec(Tier::Near);
            match (
                quantize_vec(rel, pstep, pw),
                quantize_vec(state.velocity, vstep, vw),
            ) {
                (Some(pos), Some(vel)) => {
                    w.write_bits(0, 1);
                    w.write_bits(tier.code(), 2);
                    for code in pos {
                        w.write_signed(code, pw);
                    }
                    for code in vel {
                        w.write_signed(code, vw);
                    }
                }
                _ => write_escape(&mut w, rel, state.velocity)?,
            }
            continue;
        }
        let predicted = [
            base.position[0] + base.velocity[0] * dt_s,
            base.position[1] + base.velocity[1] * dt_s,
            base.position[2] + base.velocity[2] * dt_s,
        ];
        let residual = sub(state.position, predicted);
        let vel_delta = sub(state.velocity, base.velocity);
        let (rw, rstep, vw, vstep) = delta_spec(tier);
        let write_vel = tier != Tier::Far || include_far_velocity;
        match (
            quantize_vec(residual, rstep, rw),
            if write_vel {
                quantize_vec(vel_delta, vstep, vw)
            } else {
                Some([0, 0, 0])
            },
        ) {
            (Some(res), Some(vel)) => {
                w.write_bits(0, 1);
                w.write_bits(tier.code(), 2);
                for code in res {
                    w.write_signed(code, rw);
                }
                if write_vel {
                    for code in vel {
                        w.write_signed(code, vw);
                    }
                }
            }
            _ => write_escape(&mut w, rel, state.velocity)?,
        }
    }
    Ok(w.into_bytes())
}

/// Decode a delta section written by [`encode_delta`]. `count` is
/// the number of bodies (from the message header).
pub fn decode_delta(
    bytes: &[u8],
    baseline: &[BodyState],
    focus_position: [f64; 3],
    dt_s: f64,
    include_far_velocity: bool,
    count: usize,
) -> Result<Vec<DecodedBody>, QuantError> {
    let mut r = BitReader::new(bytes);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        if r.read_bits(1)? == 1 {
            let (rel, velocity) = read_escape(&mut r)?;
            out.push(DecodedBody {
                position: add(focus_position, rel),
                velocity,
                tier: None,
                escaped: true,
            });
            continue;
        }
        let tier = Tier::from_code(r.read_bits(2)?)?;
        if tier == Tier::Near {
            let (pw, pstep, vw, vstep) = keyframe_spec(Tier::Near);
            let pos = [r.read_signed(pw)?, r.read_signed(pw)?, r.read_signed(pw)?];
            let vel = [r.read_signed(vw)?, r.read_signed(vw)?, r.read_signed(vw)?];
            out.push(DecodedBody {
                position: add(focus_position, decode_vec(pos, pstep)),
                velocity: decode_vec(vel, vstep),
                tier: Some(tier),
                escaped: false,
            });
            continue;
        }
        let base = baseline.get(i).ok_or(QuantError::Truncated)?;
        let (rw, rstep, vw, vstep) = delta_spec(tier);
        let res = [r.read_signed(rw)?, r.read_signed(rw)?, r.read_signed(rw)?];
        let write_vel = tier != Tier::Far || include_far_velocity;
        let predicted = [
            base.position[0] + base.velocity[0] * dt_s,
            base.position[1] + base.velocity[1] * dt_s,
            base.position[2] + base.velocity[2] * dt_s,
        ];
        let position = add(predicted, decode_vec(res, rstep));
        let velocity = if write_vel {
            let vel = [r.read_signed(vw)?, r.read_signed(vw)?, r.read_signed(vw)?];
            [
                base.velocity[0] + decode_vec(vel, vstep)[0],
                base.velocity[1] + decode_vec(vel, vstep)[1],
                base.velocity[2] + decode_vec(vel, vstep)[2],
            ]
        } else {
            base.velocity
        };
        out.push(DecodedBody {
            position,
            velocity,
            tier: Some(tier),
            escaped: false,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_err(a: [f64; 3], b: [f64; 3]) -> f64 {
        (a[0] - b[0])
            .abs()
            .max((a[1] - b[1]).abs())
            .max((a[2] - b[2]).abs())
    }

    /// One body per tier relative to a focus at the origin.
    fn tier_states() -> Vec<BodyState> {
        vec![
            // Near: 100 m from focus, slow ship-like velocity.
            BodyState::new([100.0, 200.0, -50.0], [10.0, -20.0, 30.0]),
            // Mid: ~1e7 m, planetary velocity.
            BodyState::new([6.0e6, 8.0e6, 1.0e6], [30_000.0, -40_000.0, 5_000.0]),
            // Far: ~3e8 m, orbital velocity.
            BodyState::new([3.0e8, 0.0, 1.0e7], [0.0, 100_000.0, 2_000.0]),
        ]
    }

    #[test]
    fn tier_thresholds() {
        assert_eq!(tier_for_distance(0.0), Tier::Near);
        assert_eq!(tier_for_distance(NEAR_RANGE_M - 1.0), Tier::Near);
        assert_eq!(tier_for_distance(NEAR_RANGE_M), Tier::Mid);
        assert_eq!(tier_for_distance(MID_RANGE_M - 1.0), Tier::Mid);
        assert_eq!(tier_for_distance(MID_RANGE_M), Tier::Far);
        assert_eq!(tier_for_distance(5.0e9), Tier::Far);
    }

    #[test]
    fn keyframe_roundtrip_within_error_bounds() {
        let focus = [1.0e6, -2.0e6, 3.0e5];
        let states: Vec<BodyState> = tier_states()
            .into_iter()
            .map(|s| BodyState::new(add(s.position, focus), s.velocity))
            .collect();
        let encoded = encode_keyframe(&states, focus).unwrap();
        let decoded = decode_keyframe(&encoded, focus, states.len()).unwrap();
        assert_eq!(decoded.len(), 3);
        for (orig, dec) in states.iter().zip(&decoded) {
            assert!(!dec.escaped, "unexpected escape");
            let pb = position_error_bound(dec.tier, true) + 1e-9;
            let vb = velocity_error_bound(dec.tier, true) + 1e-9;
            assert!(
                vec_err(dec.position, orig.position) <= pb,
                "pos err {:?} > bound {pb} for {:?}",
                dec.position,
                dec.tier
            );
            assert!(
                vec_err(dec.velocity, orig.velocity) <= vb,
                "vel err {:?} > bound {vb} for {:?}",
                dec.velocity,
                dec.tier
            );
        }
        // Near tier is the precise one: 0.25 m / 0.25 m/s.
        assert_eq!(decoded[0].tier, Some(Tier::Near));
        assert!(vec_err(decoded[0].position, states[0].position) <= 0.25 + 1e-9);
        assert!(vec_err(decoded[0].velocity, states[0].velocity) <= 0.25 + 1e-9);
        assert_eq!(decoded[1].tier, Some(Tier::Mid));
        assert_eq!(decoded[2].tier, Some(Tier::Far));
    }

    #[test]
    fn delta_roundtrip_within_error_bounds() {
        let focus = [0.0; 3];
        let baseline = tier_states();
        // Advance 0.1 s with a small acceleration so residuals are
        // nonzero but inside mid/far ranges (0.5 * a * dt^2 ~ 0.01 m).
        let dt = 0.1;
        let current: Vec<BodyState> = baseline
            .iter()
            .map(|s| {
                BodyState::new(
                    [
                        s.position[0] + s.velocity[0] * dt + 0.005,
                        s.position[1] + s.velocity[1] * dt - 0.01,
                        s.position[2] + s.velocity[2] * dt + 0.002,
                    ],
                    [
                        s.velocity[0] + 0.1,
                        s.velocity[1] - 0.2,
                        s.velocity[2] + 0.05,
                    ],
                )
            })
            .collect();
        let encoded = encode_delta(&current, &baseline, focus, dt, true).unwrap();
        let decoded = decode_delta(&encoded, &baseline, focus, dt, true, current.len()).unwrap();
        for (orig, dec) in current.iter().zip(&decoded) {
            assert!(!dec.escaped);
            let pb = position_error_bound(dec.tier, false) + 1e-9;
            let vb = velocity_error_bound(dec.tier, false) + 1e-9;
            assert!(vec_err(dec.position, orig.position) <= pb, "{:?}", dec);
            assert!(vec_err(dec.velocity, orig.velocity) <= vb, "{:?}", dec);
        }
        assert_eq!(decoded[1].tier, Some(Tier::Mid));
        assert_eq!(decoded[2].tier, Some(Tier::Far));
    }

    #[test]
    fn far_delta_without_velocity_keeps_baseline_velocity() {
        let focus = [0.0; 3];
        let baseline = tier_states();
        let dt = 0.1;
        let current: Vec<BodyState> = baseline
            .iter()
            .map(|s| {
                BodyState::new(
                    [
                        s.position[0] + s.velocity[0] * dt,
                        s.position[1] + s.velocity[1] * dt,
                        s.position[2] + s.velocity[2] * dt,
                    ],
                    [s.velocity[0] + 50.0, s.velocity[1], s.velocity[2]],
                )
            })
            .collect();
        let encoded = encode_delta(&current, &baseline, focus, dt, false).unwrap();
        let decoded = decode_delta(&encoded, &baseline, focus, dt, false, current.len()).unwrap();
        // Far body: velocity delta omitted => baseline velocity exactly.
        assert_eq!(decoded[2].velocity, baseline[2].velocity);
        // Mid body still carries its delta.
        assert!(vec_err(decoded[1].velocity, current[1].velocity) <= 0.5 + 1e-9);
    }

    #[test]
    fn large_residual_escapes_and_roundtrips() {
        let focus = [0.0; 3];
        let baseline = vec![BodyState::new([3.0e8, 0.0, 0.0], [0.0, 100_000.0, 0.0])];
        // A 1000 m residual in 0.1 s blows the far 6-bit range (±15.5 m).
        let current = vec![BodyState::new(
            [3.0e8 + 1000.0, 100_000.0 * 0.1, 0.0],
            [0.0, 100_000.0, 0.0],
        )];
        let encoded = encode_delta(&current, &baseline, focus, 0.1, true).unwrap();
        let decoded = decode_delta(&encoded, &baseline, focus, 0.1, true, 1).unwrap();
        assert!(decoded[0].escaped);
        assert_eq!(decoded[0].tier, None);
        assert!(vec_err(decoded[0].position, current[0].position) <= 0.5 + 1e-9);
        assert!(vec_err(decoded[0].velocity, current[0].velocity) <= 0.25 + 1e-9);
    }

    #[test]
    fn missing_baseline_escapes() {
        let encoded = encode_delta(&tier_states(), &[], [0.0; 3], 0.1, true).unwrap();
        let decoded = decode_delta(&encoded, &[], [0.0; 3], 0.1, true, 3).unwrap();
        assert!(decoded.iter().all(|d| d.escaped));
        for (orig, dec) in tier_states().iter().zip(&decoded) {
            assert!(vec_err(dec.position, orig.position) <= 0.5 + 1e-9);
        }
    }

    #[test]
    fn non_finite_and_truncated_rejected() {
        assert_eq!(
            encode_keyframe(&[BodyState::new([f64::NAN, 0.0, 0.0], [0.0; 3])], [0.0; 3]),
            Err(QuantError::NonFinite)
        );
        let encoded = encode_keyframe(&tier_states(), [0.0; 3]).unwrap();
        assert_eq!(
            decode_keyframe(&encoded[..4], [0.0; 3], 3),
            Err(QuantError::Truncated)
        );
        assert_eq!(
            decode_keyframe(&[], [0.0; 3], 1),
            Err(QuantError::Truncated)
        );
    }

    /// Research §5/§7 budget: a pessimistic 254-body delta (6 near,
    /// 15 mid, 233 far, far velocity omitted) must fit one datagram
    /// (< 1150 B pre-MTUD), and a keyframe must fit a stream frame.
    #[test]
    fn pessimistic_254_body_budget() {
        let focus = [0.0; 3];
        let mut baseline = Vec::with_capacity(254);
        for i in 0..254 {
            let (pos, vel) = if i < 6 {
                ([(i as f64) * 100.0, 50.0, 0.0], [10.0, 20.0, 30.0])
            } else if i < 21 {
                (
                    [(i as f64) * 1.0e6, 2.0e6, 1.0e5],
                    [20_000.0, -30_000.0, 1_000.0],
                )
            } else {
                (
                    [(i as f64) * 1.0e6 + 1.4e8, 3.0e7, 5.0e6],
                    [0.0, 100_000.0, 2_000.0],
                )
            };
            baseline.push(BodyState::new(pos, vel));
        }
        let dt = 0.1;
        let current: Vec<BodyState> = baseline
            .iter()
            .map(|s| {
                BodyState::new(
                    [
                        s.position[0] + s.velocity[0] * dt,
                        s.position[1] + s.velocity[1] * dt,
                        s.position[2] + s.velocity[2] * dt,
                    ],
                    s.velocity,
                )
            })
            .collect();

        let delta = encode_delta(&current, &baseline, focus, dt, false).unwrap();
        assert!(
            delta.len() <= 1150,
            "delta section {} B exceeds one-datagram budget",
            delta.len()
        );
        let keyframe = encode_keyframe(&current, focus).unwrap();
        assert!(
            keyframe.len() < 8192,
            "keyframe section {} B unexpectedly large",
            keyframe.len()
        );
        // And both decode back.
        assert_eq!(
            decode_delta(&delta, &baseline, focus, dt, false, 254)
                .unwrap()
                .len(),
            254
        );
        assert_eq!(decode_keyframe(&keyframe, focus, 254).unwrap().len(), 254);
    }
}
