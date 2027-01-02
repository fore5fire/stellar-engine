//! Client-side, presentation-only snapshot interpolation.
//!
//! This module is deliberately pure Rust: it performs no I/O, async work,
//! rendering, or physics. Snapshot positions and velocities are `f64` vectors
//! relative to a snapshot's focus anchor. Interpolation rebases both endpoints
//! to one common origin before lerping, which is important when a focus change
//! or large barycentric coordinates would lose precision in `f32`.
//!
//! The render clock is measured in server substeps, not wall-clock timestamps.
//! Its normal delay is 1.5 snapshot intervals (plus a bounded jitter margin),
//! and it advances using the observed server-step rate. Consequently warp
//! changes the rate without changing snapshot interpolation in simulation
//! space. A zero observed rate represents a paused server and holds the clock.
//!
//! Extrapolation is only a bounded loss-recovery mechanism. It is never an
//! authoritative physics update and must not be written to `PhysicsWorld` or a
//! save. Callers should hold the previous presentation value when an
//! interpolation/extrapolation function returns `None` or `valid == false`.

use std::cmp::Ordering;

/// An `f64` three-vector. Arrays keep this module independent of a renderer's
/// math types; adapters can convert only the final origin-relative result.
pub type DVec3 = [f64; 3];

/// Maximum number of applied snapshots retained for bracketing and loss
/// recovery, as specified by the client interpolation research.
pub const SNAPSHOT_BUFFER_CAPACITY: usize = 8;

fn finite_vec(v: DVec3) -> bool {
    v.iter().all(|component| component.is_finite())
}

fn add_vec(a: DVec3, b: DVec3) -> DVec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale_vec(v: DVec3, scale: f64) -> DVec3 {
    [v[0] * scale, v[1] * scale, v[2] * scale]
}

/// A server-step position with an integer anchor and a fractional offset.
///
/// Keeping the integer part separate avoids converting a large `u64`
/// `server_step` directly to `f64` and losing the fractional render position.
/// The offset is normalized to `[0, 1)`.
#[derive(Clone, Copy, Debug)]
pub struct RenderStep {
    anchor: u64,
    offset: f64,
}

impl RenderStep {
    /// The exact integer server step.
    pub const fn new(anchor: u64) -> Self {
        Self {
            anchor,
            offset: 0.0,
        }
    }

    /// Construct a step from an integer anchor and an arbitrary finite offset.
    /// Offsets outside `u64` step range are rejected rather than wrapped.
    pub fn from_parts(anchor: u64, offset: f64) -> Option<Self> {
        if !offset.is_finite() {
            return None;
        }

        // This limit is also comfortably inside `i128`, so the subsequent
        // integer conversion cannot silently saturate for a valid input.
        let limit = u64::MAX as f64;
        let whole = offset.floor();
        if whole < -limit || whole > limit {
            return None;
        }
        let combined = (anchor as i128).checked_add(whole as i128)?;
        if combined < 0 || combined > u64::MAX as i128 {
            return None;
        }

        let fraction = offset - whole;
        if !fraction.is_finite() || !(0.0..1.0).contains(&fraction) {
            return None;
        }
        Some(Self {
            anchor: combined as u64,
            offset: if fraction == 0.0 { 0.0 } else { fraction },
        })
    }

    pub const fn anchor(self) -> u64 {
        self.anchor
    }

    pub const fn offset(self) -> f64 {
        self.offset
    }

    /// Advance by a signed number of server steps, preserving precision near
    /// large step numbers. `None` means the result was non-finite or out of
    /// range; callers can hold the old clock instead of fabricating a step.
    pub fn advance_by(self, delta_steps: f64) -> Option<Self> {
        if !delta_steps.is_finite() {
            return None;
        }
        Self::from_parts(self.anchor, self.offset + delta_steps)
    }
}

impl PartialEq for RenderStep {
    fn eq(&self, other: &Self) -> bool {
        self.anchor == other.anchor && self.offset == other.offset
    }
}

impl Eq for RenderStep {}

impl PartialOrd for RenderStep {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RenderStep {
    fn cmp(&self, other: &Self) -> Ordering {
        self.anchor
            .cmp(&other.anchor)
            .then_with(|| self.offset.total_cmp(&other.offset))
    }
}

/// Signed difference `later - earlier` in server steps.
///
/// The integer anchors are subtracted before conversion to `f64`; only the
/// step *delta*, rather than a potentially huge absolute step, is rounded.
pub fn step_delta(later: RenderStep, earlier: RenderStep) -> f64 {
    let anchor_delta = (later.anchor as i128 - earlier.anchor as i128) as f64;
    anchor_delta + (later.offset - earlier.offset)
}

/// One body's presentation state in a snapshot.
///
/// `relative_position` and `relative_velocity` are both in the same focus-
/// relative frame. `present == false` represents a replicated removal; removed
/// bodies are never interpolated or extrapolated.
#[derive(Clone, Debug, PartialEq)]
pub struct BodySnapshot {
    pub body_id: u64,
    pub relative_position: DVec3,
    pub relative_velocity: DVec3,
    pub present: bool,
}

impl BodySnapshot {
    pub fn new(body_id: u64, relative_position: DVec3, relative_velocity: DVec3) -> Self {
        Self {
            body_id,
            relative_position,
            relative_velocity,
            present: true,
        }
    }

    pub fn removed(body_id: u64) -> Self {
        Self {
            body_id,
            relative_position: [0.0; 3],
            relative_velocity: [0.0; 3],
            present: false,
        }
    }

    fn usable(&self) -> bool {
        self.present && finite_vec(self.relative_position) && finite_vec(self.relative_velocity)
    }
}

/// An applied snapshot's presentation data.
///
/// A frame can contain several body timelines; interpolation and extrapolation
/// select one by `body_id`, while `server_step` remains the common authoritative
/// ordering key. `focus_anchor` is barycentric `f64`, whereas body positions are
/// relative to that anchor.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub server_step: u64,
    /// `None` means the exact focus anchor is unavailable. Such a snapshot can
    /// be stored, but it cannot be used for a cross-origin interpolation.
    pub focus_anchor: Option<DVec3>,
    pub bodies: Vec<BodySnapshot>,
}

impl Snapshot {
    pub fn new(server_step: u64, focus_anchor: Option<DVec3>, bodies: Vec<BodySnapshot>) -> Self {
        Self {
            server_step,
            focus_anchor,
            bodies,
        }
    }

    fn finite(&self) -> bool {
        if self.focus_anchor.is_some_and(|anchor| !finite_vec(anchor)) {
            return false;
        }
        if self
            .bodies
            .iter()
            .any(|body| !finite_vec(body.relative_position) || !finite_vec(body.relative_velocity))
        {
            return false;
        }
        // Duplicate ids would make bracket/extrapolation lookup ambiguous.
        for (index, body) in self.bodies.iter().enumerate() {
            if self.bodies[..index]
                .iter()
                .any(|other| other.body_id == body.body_id)
            {
                return false;
            }
        }
        true
    }
}

/// Ordered, bounded snapshot storage. Frames are sorted by increasing
/// `server_step`; gaps are retained rather than filled with fabricated data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotBuffer {
    frames: Vec<Snapshot>,
}

impl SnapshotBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn frames(&self) -> &[Snapshot] {
        &self.frames
    }

    pub fn newest(&self) -> Option<&Snapshot> {
        self.frames.last()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngestResult {
    Accepted,
    Duplicate,
    Stale,
    Invalid,
}

/// Ingest an applied snapshot, dropping duplicate/stale/out-of-order frames.
/// Only accepted frames become the newest applied snapshot used by the clock.
pub fn ingest_snapshot(buffer: &mut SnapshotBuffer, frame: Snapshot) -> IngestResult {
    if buffer
        .frames
        .iter()
        .any(|existing| existing.server_step == frame.server_step)
    {
        return IngestResult::Duplicate;
    }
    if buffer
        .frames
        .last()
        .is_some_and(|newest| frame.server_step < newest.server_step)
    {
        return IngestResult::Stale;
    }
    if !frame.finite() {
        return IngestResult::Invalid;
    }

    if buffer.frames.len() == SNAPSHOT_BUFFER_CAPACITY {
        buffer.frames.remove(0);
    }
    buffer.frames.push(frame);
    IngestResult::Accepted
}

/// Return the two applied snapshots bracketing `render_step`, if one exists.
/// The actual step gap is deliberately not assumed to be the nominal stride.
pub fn bracket<'a>(
    buffer: &'a SnapshotBuffer,
    render_step: RenderStep,
) -> Option<(&'a Snapshot, &'a Snapshot)> {
    for pair in buffer.frames.windows(2) {
        let left = RenderStep::new(pair[0].server_step);
        let right = RenderStep::new(pair[1].server_step);
        if render_step >= left && render_step <= right {
            return Some((&pair[0], &pair[1]));
        }
    }
    None
}

/// Linear interpolation in `f64`, with alpha clamped to `[0, 1]`.
pub fn lerp_f64(p0: DVec3, p1: DVec3, alpha: f64) -> DVec3 {
    // NaN has no meaningful interpolation position; choosing the left endpoint
    // is a deterministic hold-like fallback for direct callers.
    let alpha = if alpha.is_nan() {
        0.0
    } else {
        alpha.clamp(0.0, 1.0)
    };
    add_vec(
        p0,
        scale_vec([p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]], alpha),
    )
}

/// Rebase a focus-relative position to a common presentation origin using
/// only `f64` arithmetic: `(focus_anchor + relative) - origin`.
pub fn rebase_f64(focus_anchor: DVec3, relative: DVec3, origin: DVec3) -> DVec3 {
    let absolute = add_vec(focus_anchor, relative);
    [
        absolute[0] - origin[0],
        absolute[1] - origin[1],
        absolute[2] - origin[2],
    ]
}

/// Compute alpha using the actual endpoint step gap. The result is clamped so
/// direct callers cannot accidentally extrapolate through this function.
pub fn interpolation_alpha(
    render_step: RenderStep,
    left_step: u64,
    right_step: u64,
) -> Option<f64> {
    let left = RenderStep::new(left_step);
    let right = RenderStep::new(right_step);
    let gap = step_delta(right, left);
    if !gap.is_finite() || gap <= 0.0 {
        return None;
    }
    let alpha = step_delta(render_step, left) / gap;
    if !alpha.is_finite() {
        return None;
    }
    Some(alpha.clamp(0.0, 1.0))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Interpolation {
    /// Position relative to the caller-supplied common `origin`.
    pub position: DVec3,
    pub alpha: f64,
}

fn body_by_id(snapshot: &Snapshot, body_id: u64) -> Option<&BodySnapshot> {
    snapshot.bodies.iter().find(|body| body.body_id == body_id)
}

/// Interpolate one body between two bracketing snapshots.
///
/// Both endpoints are converted to `origin` before the lerp. This handles a
/// focus change without mixing unrelated relative coordinates. If either
/// anchor, body sample, or other required value is unavailable/non-finite, or
/// the body was removed, `None` is returned so the caller can hold or snap.
pub fn interpolate_body(
    left: &Snapshot,
    right: &Snapshot,
    body_id: u64,
    render_step: RenderStep,
    origin: DVec3,
) -> Option<Interpolation> {
    if left.server_step >= right.server_step || !finite_vec(origin) {
        return None;
    }
    let left_step = RenderStep::new(left.server_step);
    let right_step = RenderStep::new(right.server_step);
    if render_step < left_step || render_step > right_step {
        return None;
    }
    let alpha = interpolation_alpha(render_step, left.server_step, right.server_step)?;
    let left_body = body_by_id(left, body_id)?;
    let right_body = body_by_id(right, body_id)?;
    if !left_body.usable() || !right_body.usable() {
        return None;
    }
    let left_anchor = left.focus_anchor?;
    let right_anchor = right.focus_anchor?;
    if !finite_vec(left_anchor) || !finite_vec(right_anchor) {
        return None;
    }

    let p0 = rebase_f64(left_anchor, left_body.relative_position, origin);
    let p1 = rebase_f64(right_anchor, right_body.relative_position, origin);
    let position = lerp_f64(p0, p1, alpha);
    finite_vec(position).then_some(Interpolation { position, alpha })
}

/// Result of bounded constant-velocity loss extrapolation.
#[derive(Clone, Debug, PartialEq)]
pub struct Extrapolation {
    /// Position in the same focus-relative frame as `p1`.
    pub position: DVec3,
    /// True when the requested interval reached or exceeded the two-snapshot
    /// cap (or the sample was invalid and the caller must hold the previous
    /// presentation).
    pub held: bool,
    /// False for invalid input or a non-finite integrated result.
    pub valid: bool,
    pub requested_dt_steps: f64,
    pub applied_dt_steps: f64,
}

/// Extrapolate with `p1 + v1 * dt_s`, capped at two snapshot intervals.
///
/// Invalid input produces `valid == false` and a held position at `p1`; the
/// snapshot-level wrapper below rejects such samples before they reach the
/// renderer. At and beyond the cap, `applied_dt_steps` never exceeds `2*S`, and
/// `held` is true.
pub fn extrapolate_f64(
    p1: DVec3,
    v1: DVec3,
    dt_steps: f64,
    h: f64,
    snapshot_stride: u64,
) -> Extrapolation {
    let invalid = || Extrapolation {
        position: p1,
        held: true,
        valid: false,
        requested_dt_steps: dt_steps,
        applied_dt_steps: 0.0,
    };
    if !finite_vec(p1)
        || !finite_vec(v1)
        || !dt_steps.is_finite()
        || dt_steps < 0.0
        || !h.is_finite()
        || h <= 0.0
        || snapshot_stride == 0
    {
        return invalid();
    }

    let cap = 2.0 * snapshot_stride as f64;
    let applied_dt_steps = dt_steps.min(cap);
    let position = add_vec(p1, scale_vec(v1, applied_dt_steps * h));
    if !finite_vec(position) {
        return invalid();
    }
    Extrapolation {
        position,
        held: dt_steps >= cap,
        valid: true,
        requested_dt_steps: dt_steps,
        applied_dt_steps,
    }
}

/// Extrapolate one body only when two usable samples have the same known
/// focus. A focus change, removal, missing anchor, or invalid sample returns
/// `None`, requesting a hold/snap rather than an unsafe prediction.
pub fn extrapolate_body(
    previous: &Snapshot,
    newest: &Snapshot,
    body_id: u64,
    render_step: RenderStep,
    h: f64,
    snapshot_stride: u64,
) -> Option<Extrapolation> {
    if previous.server_step >= newest.server_step || snapshot_stride == 0 {
        return None;
    }
    let newest_step = RenderStep::new(newest.server_step);
    let dt_steps = step_delta(render_step, newest_step);
    if !dt_steps.is_finite() || dt_steps <= 0.0 {
        return None;
    }

    let previous_anchor = previous.focus_anchor?;
    let newest_anchor = newest.focus_anchor?;
    if !finite_vec(previous_anchor)
        || !finite_vec(newest_anchor)
        || previous_anchor != newest_anchor
    {
        return None;
    }
    let previous_body = body_by_id(previous, body_id)?;
    let newest_body = body_by_id(newest, body_id)?;
    if !previous_body.usable() || !newest_body.usable() {
        return None;
    }

    let result = extrapolate_f64(
        newest_body.relative_position,
        newest_body.relative_velocity,
        dt_steps,
        h,
        snapshot_stride,
    );
    result.valid.then_some(result)
}

/// Nominal and adaptive render delay in server steps.
///
/// The nominal delay is `1.5*S`; jitter is expressed in snapshot intervals and
/// the final delay is clamped to `[S, 3S]`. A zero stride has no meaningful
/// delay and returns zero (clock configuration validation rejects it).
pub fn delay_steps(snapshot_stride: u64, jitter_intervals: f64) -> f64 {
    if snapshot_stride == 0 {
        return 0.0;
    }
    let jitter = if jitter_intervals.is_finite() {
        jitter_intervals
    } else {
        0.0
    };
    (1.5 + jitter).clamp(1.0, 3.0) * snapshot_stride as f64
}

/// Pure clock configuration. `loss_recovery` must be enabled only while the
/// right bracket is missing; normal clocks are clamped to the newest applied
/// snapshot. `severe_sustain_s` controls how long severe lag must persist
/// before a presentation snap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterpolationConfig {
    pub snapshot_stride: u64,
    /// Duration of one canonical server substep, `h`, in seconds.
    pub substep_seconds: f64,
    pub jitter_intervals: f64,
    pub severe_sustain_s: f64,
    pub loss_recovery: bool,
}

impl InterpolationConfig {
    pub fn new(snapshot_stride: u64, substep_seconds: f64) -> Self {
        Self {
            snapshot_stride,
            substep_seconds,
            jitter_intervals: 0.0,
            severe_sustain_s: 0.25,
            loss_recovery: false,
        }
    }

    fn valid(&self) -> bool {
        self.snapshot_stride > 0
            && self.substep_seconds.is_finite()
            && self.substep_seconds > 0.0
            && self.severe_sustain_s.is_finite()
            && self.severe_sustain_s >= 0.0
    }
}

impl Default for InterpolationConfig {
    fn default() -> Self {
        Self::new(1, 1.0 / 60.0)
    }
}

/// Local render clock state. The severe-lag timer is wall-time sustained only
/// while the server is observed to be stepping; pause returns before updating
/// it, so a paused server cannot manufacture a resync.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderClock {
    step: RenderStep,
    severe_lag_elapsed_s: f64,
}

impl RenderClock {
    pub fn new(step: RenderStep) -> Self {
        Self {
            step,
            severe_lag_elapsed_s: 0.0,
        }
    }

    /// Establish the normal delay immediately behind `newest_step`.
    pub fn at_delay(newest_step: u64, cfg: &InterpolationConfig) -> Self {
        let target = RenderStep::from_parts(
            newest_step,
            -delay_steps(cfg.snapshot_stride, cfg.jitter_intervals),
        )
        .unwrap_or_else(|| RenderStep::new(0));
        Self::new(target)
    }

    pub const fn step(&self) -> RenderStep {
        self.step
    }

    pub const fn severe_lag_elapsed_s(&self) -> f64 {
        self.severe_lag_elapsed_s
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockAction {
    Advance,
    Slew,
    Snap,
    Hold,
    /// The clock reached its normal newest-snapshot or loss-recovery cap.
    BoundedHold,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClockUpdate {
    pub clock: RenderClock,
    pub action: ClockAction,
    /// Multiplier applied to the observed server-step rate for this update.
    pub rate_scale: f64,
    /// `(newest_applied_step - render_step)` after the update.
    pub lag_steps: f64,
}

fn severe_lag_threshold(cfg: &InterpolationConfig) -> f64 {
    let three_intervals = 3.0 * cfg.snapshot_stride as f64;
    let quarter_second = 0.25 / cfg.substep_seconds;
    three_intervals.max(if quarter_second.is_finite() {
        quarter_second
    } else {
        f64::MAX
    })
}

fn update_with_lag(
    clock: RenderClock,
    action: ClockAction,
    rate_scale: f64,
    newest_step: u64,
) -> ClockUpdate {
    let lag_steps = step_delta(RenderStep::new(newest_step), clock.step);
    ClockUpdate {
        clock,
        action,
        rate_scale,
        lag_steps,
    }
}

/// Advance the render clock using observed server-step rate.
///
/// Normal operation never advances beyond `newest_step`. With
/// `cfg.loss_recovery`, the only exception is a hard cap of `newest_step +
/// 2*snapshot_stride`; position extrapolation has the same cap. Moderate skew
/// slews by at most 5%. Severe sustained lag snaps back to the delayed target.
/// Warp is represented by a changed `observed_steps_per_s`, not by changing the
/// delay or using snapshot wall-clock timestamps.
pub fn advance_clock(
    mut clock: RenderClock,
    newest_step: u64,
    elapsed_s: f64,
    observed_steps_per_s: f64,
    cfg: InterpolationConfig,
) -> ClockUpdate {
    if !cfg.valid()
        || !elapsed_s.is_finite()
        || elapsed_s < 0.0
        || !observed_steps_per_s.is_finite()
        || observed_steps_per_s < 0.0
    {
        return update_with_lag(clock, ClockAction::Hold, 1.0, newest_step);
    }

    // A paused server (or a zero-duration frame) holds both position and the
    // severe-lag timer. In particular, wall time alone cannot cause a resync.
    if elapsed_s == 0.0 || observed_steps_per_s == 0.0 {
        return update_with_lag(clock, ClockAction::Hold, 1.0, newest_step);
    }

    let newest = RenderStep::new(newest_step);
    let max_step = if cfg.loss_recovery {
        RenderStep::from_parts(newest_step, 2.0 * cfg.snapshot_stride as f64).unwrap_or(newest)
    } else {
        newest
    };

    // Recover safely if a caller disables loss recovery while the clock is
    // already ahead, or if it was initialized beyond a newly configured cap.
    if clock.step > max_step {
        clock.step = max_step;
        clock.severe_lag_elapsed_s = 0.0;
        return update_with_lag(clock, ClockAction::Snap, 1.0, newest_step);
    }

    let lag = step_delta(newest, clock.step);
    let severe_threshold = severe_lag_threshold(&cfg);
    let mut severe_elapsed = clock.severe_lag_elapsed_s;
    if lag > severe_threshold {
        severe_elapsed += elapsed_s;
        if severe_elapsed >= cfg.severe_sustain_s {
            let target = RenderStep::from_parts(
                newest_step,
                -delay_steps(cfg.snapshot_stride, cfg.jitter_intervals),
            )
            .unwrap_or_else(|| RenderStep::new(0));
            clock.step = target;
            clock.severe_lag_elapsed_s = 0.0;
            return update_with_lag(clock, ClockAction::Snap, 1.0, newest_step);
        }
    } else {
        severe_elapsed = 0.0;
    }

    // Outside the normal [S, 3S] lag band, use the bounded skew correction.
    // The sign is toward the delayed target: faster when behind, slower when
    // too close to the newest applied snapshot.
    let mut rate_scale = 1.0;
    if lag > 3.0 * cfg.snapshot_stride as f64 {
        rate_scale = 1.05;
    } else if lag < cfg.snapshot_stride as f64 {
        rate_scale = 0.95;
    }

    let delta_steps = elapsed_s * observed_steps_per_s * rate_scale;
    let Some(mut candidate) = clock.step.advance_by(delta_steps) else {
        clock.severe_lag_elapsed_s = severe_elapsed;
        return update_with_lag(clock, ClockAction::Hold, rate_scale, newest_step);
    };
    if candidate > max_step {
        candidate = max_step;
        clock.step = candidate;
        clock.severe_lag_elapsed_s = 0.0;
        return update_with_lag(clock, ClockAction::BoundedHold, rate_scale, newest_step);
    }

    clock.step = candidate;
    clock.severe_lag_elapsed_s = severe_elapsed;
    let action = if rate_scale == 1.0 {
        ClockAction::Advance
    } else {
        ClockAction::Slew
    };
    update_with_lag(clock, action, rate_scale, newest_step)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(step_position: f64) -> BodySnapshot {
        BodySnapshot::new(7, [step_position, 0.0, 0.0], [2.0, 0.0, 0.0])
    }

    fn snapshot(step: u64, position: f64) -> Snapshot {
        Snapshot::new(step, Some([0.0; 3]), vec![body(position)])
    }

    fn buffer_with(steps: &[u64]) -> SnapshotBuffer {
        let mut buffer = SnapshotBuffer::new();
        for (index, step) in steps.iter().enumerate() {
            assert_eq!(
                ingest_snapshot(&mut buffer, snapshot(*step, index as f64 * 10.0)),
                IngestResult::Accepted
            );
        }
        buffer
    }

    #[test]
    fn interpolation_midpoint_endpoints_and_actual_gap() {
        let mut buffer = SnapshotBuffer::new();
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(10, 0.0)),
            IngestResult::Accepted
        );
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(30, 20.0)),
            IngestResult::Accepted
        );
        let (left, right) = bracket(&buffer, RenderStep::from_parts(10, 10.0).unwrap()).unwrap();
        let midpoint = interpolate_body(
            left,
            right,
            7,
            RenderStep::from_parts(10, 10.0).unwrap(),
            [0.0; 3],
        )
        .unwrap();
        assert_eq!(midpoint.alpha, 0.5);
        assert_eq!(midpoint.position, [10.0, 0.0, 0.0]);

        let quarter = interpolate_body(
            left,
            right,
            7,
            RenderStep::from_parts(10, 5.0).unwrap(),
            [0.0; 3],
        )
        .unwrap();
        assert_eq!(quarter.alpha, 0.25);
        assert_eq!(quarter.position, [5.0, 0.0, 0.0]);
        assert_eq!(lerp_f64([0.0; 3], [2.0; 3], -1.0), [0.0; 3]);
        assert_eq!(lerp_f64([0.0; 3], [2.0; 3], 2.0), [2.0; 3]);
    }

    #[test]
    fn focus_change_uses_one_f64_origin() {
        let left = Snapshot::new(
            100,
            Some([1.0e9, 0.0, 0.0]),
            vec![BodySnapshot::new(7, [0.25, 0.0, 0.0], [0.0; 3])],
        );
        let right = Snapshot::new(
            110,
            Some([5.0e9, 0.0, 0.0]),
            vec![BodySnapshot::new(7, [-0.5, 0.0, 0.0], [0.0; 3])],
        );
        let origin = [3.0e9, 0.0, 0.0];
        let p0 = rebase_f64(left.focus_anchor.unwrap(), [0.25, 0.0, 0.0], origin);
        let p1 = rebase_f64(right.focus_anchor.unwrap(), [-0.5, 0.0, 0.0], origin);
        let interpolated = interpolate_body(
            &left,
            &right,
            7,
            RenderStep::from_parts(100, 5.0).unwrap(),
            origin,
        )
        .unwrap();
        assert_eq!(interpolated.position, lerp_f64(p0, p1, 0.5));
        assert!(finite_vec(interpolated.position));

        let missing_anchor = Snapshot::new(110, None, right.bodies.clone());
        assert!(
            interpolate_body(
                &left,
                &missing_anchor,
                7,
                RenderStep::from_parts(100, 5.0).unwrap(),
                origin,
            )
            .is_none()
        );
    }

    #[test]
    fn loss_extrapolation_is_bounded() {
        let previous = snapshot(0, 0.0);
        let newest = snapshot(10, 10.0);
        let at_cap = extrapolate_body(
            &previous,
            &newest,
            7,
            RenderStep::from_parts(10, 10.0).unwrap(),
            0.1,
            5,
        )
        .unwrap();
        assert_eq!(at_cap.applied_dt_steps, 10.0);
        assert_eq!(at_cap.position, [12.0, 0.0, 0.0]);
        assert!(at_cap.held);

        let beyond_cap = extrapolate_body(
            &previous,
            &newest,
            7,
            RenderStep::from_parts(10, 20.0).unwrap(),
            0.1,
            5,
        )
        .unwrap();
        assert_eq!(beyond_cap.applied_dt_steps, 10.0);
        assert_eq!(beyond_cap.position, [12.0, 0.0, 0.0]);
        assert!(beyond_cap.held);

        let changed_focus = Snapshot::new(10, Some([1.0; 3]), newest.bodies.clone());
        assert!(
            extrapolate_body(
                &previous,
                &changed_focus,
                7,
                RenderStep::from_parts(10, 1.0).unwrap(),
                0.1,
                5,
            )
            .is_none()
        );
    }

    #[test]
    fn clock_slew_is_bounded_and_pause_holds() {
        let cfg = InterpolationConfig {
            severe_sustain_s: 100.0,
            ..InterpolationConfig::new(2, 1.0 / 60.0)
        };
        let initial = RenderClock::new(RenderStep::new(90));
        let update = advance_clock(initial.clone(), 100, 0.1, 10.0, cfg);
        assert_eq!(update.action, ClockAction::Slew);
        assert!((update.rate_scale - 1.05).abs() < 1.0e-12);
        assert!((step_delta(update.clock.step, initial.step) - 1.05).abs() < 1.0e-12);

        let paused = advance_clock(update.clock.clone(), 100, 100.0, 0.0, cfg);
        assert_eq!(paused.action, ClockAction::Hold);
        assert_eq!(paused.clock.step, update.clock.step);

        // Warp changes only how quickly the same server-step delta arrives.
        let warp_initial = RenderClock::new(RenderStep::new(90));
        let normal = advance_clock(warp_initial.clone(), 100, 0.1, 10.0, cfg);
        let warp = advance_clock(warp_initial, 100, 0.001, 1_000.0, cfg);
        assert_eq!(normal.clock.step, warp.clock.step);
    }

    #[test]
    fn normal_clock_clamps_and_severe_lag_snaps() {
        let cfg = InterpolationConfig::new(2, 1.0 / 60.0);
        let near_newest = RenderClock::new(RenderStep::from_parts(100, 0.99).unwrap());
        let clamped = advance_clock(near_newest, 100, 1.0, 10.0, cfg);
        assert_eq!(clamped.clock.step, RenderStep::new(100));
        assert_eq!(clamped.action, ClockAction::Snap);

        let severe_cfg = InterpolationConfig {
            severe_sustain_s: 0.0,
            ..cfg
        };
        let snapped = advance_clock(
            RenderClock::new(RenderStep::new(50)),
            100,
            0.1,
            10.0,
            severe_cfg,
        );
        assert_eq!(snapped.action, ClockAction::Snap);
        assert_eq!(snapped.clock.step, RenderStep::new(97));
    }

    #[test]
    fn ingest_drops_stale_frames_and_retains_eight() {
        let mut buffer = buffer_with(&[0, 10, 20]);
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(10, 999.0)),
            IngestResult::Duplicate
        );
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(5, 999.0)),
            IngestResult::Stale
        );
        for step in (30..100).step_by(10) {
            assert_eq!(
                ingest_snapshot(&mut buffer, snapshot(step, step as f64)),
                IngestResult::Accepted
            );
        }
        assert_eq!(buffer.len(), SNAPSHOT_BUFFER_CAPACITY);
        assert_eq!(buffer.frames().first().unwrap().server_step, 20);
        assert_eq!(buffer.newest().unwrap().server_step, 90);
    }
}
