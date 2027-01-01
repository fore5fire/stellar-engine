//! Performance instrumentation: rolling frame-time statistics and
//! physics-phase timing (PLAN-v0.2 §2.3, §3).
//!
//! This module is pure measurement. It never changes simulation
//! behaviour: the [`PerfStatsPlugin`] only observes [`Time`] deltas,
//! and the game feeds the physics hooks ([`PhysicsTimer`],
//! [`EnginePerfStats::record_physics`], [`EnginePerfStats::record_pair_evals`])
//! from its existing physics loop. All state lives in f64/`Duration`
//! arithmetic — never in f32 render-local coordinates — so the numbers
//! are identical with LOD on or off and at any frame origin.
//!
//! # What is measured
//!
//! * **Frame times** — the last [`PERF_WINDOW`] (120) `Time::delta()`
//!   samples, reported as mean, p50, p95 and max. p95 is the
//!   nearest-rank percentile of the retained window (§3 budgets are
//!   p95, not averages).
//! * **Physics phase** — wall time accumulated around the substep
//!   loop via [`PhysicsTimer::begin`] / [`PhysicsTimer::end_into`],
//!   with per-step mean and step count. At warp 1 the §3 budget is
//!   ≤ 2.0 ms p95 for 254 bodies; high-warp spikes are visible as a
//!   large step count rather than silently absorbed.
//! * **Force-loop proxy** — pair evaluations counted through
//!   [`EnginePerfStats::record_pair_evals`], reported as a total and as
//!   evals/second over the last frame. Together with the body count
//!   and warp this is the `docs/research/gpu-forces.md` trigger log
//!   (§3 item 5): force-loop share, pair-evals/s and N.
//! * **Context** — current body count ([`EnginePerfStats::set_body_count`])
//!   and time warp ([`EnginePerfStats::set_warp`]), refreshed by the game
//!   whenever they change.
//!
//! # `--bench` probe pattern
//!
//! This plugin does **not** parse CLI arguments. It provides
//! [`BenchProbe`], a flag resource defaulting to disabled, and
//! [`EnginePerfStats::print_summary`] / [`EnginePerfStats::csv_row`] for output.
//! The game wires the flag — e.g. in the demo:
//!
//! ```rust,ignore
//! use stellar_engine::perf::{BenchProbe, EnginePerfStats, PerfStatsPlugin};
//!
//! let bench = std::env::args().any(|a| a == "--bench");
//! app.add_plugins(PerfStatsPlugin);
//! if bench {
//!     app.insert_resource(BenchProbe::new(true));
//! }
//! // After the run (e.g. on a bench timer or app exit):
//! //   world.resource::<EnginePerfStats>().print_summary();
//! ```
//!
//! With `BenchProbe.enabled`, the game prints [`EnginePerfStats::print_summary`]
//! (human-readable, includes the §3 budget reference) or writes
//! [`EnginePerfStats::csv_row`] under [`EnginePerfStats::CSV_HEADER`] per sample.
//! The plugin itself stays silent, so headless tests and normal play
//! are unaffected.
//!
//! # Example physics hook
//!
//! ```rust,ignore
//! // In the game's physics system, around the substep loop only:
//! let mut timer = PhysicsTimer::default();
//! timer.begin();
//! // ... substep loop (unchanged) ...
//! timer.end_into(&mut perf_stats);
//! perf_stats.record_pair_evals(pair_evals_this_frame);
//! perf_stats.set_body_count(world.body_count());
//! perf_stats.set_warp(warp);
//! ```

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bevy::prelude::*;

/// Number of frame-time samples retained in the rolling window.
/// §2.3: "mean, p95 over last 120 frames".
pub const PERF_WINDOW: usize = 120;

/// p95 frame-time budget at Medium (§3): total frame ≤ 16.6 ms.
pub const BUDGET_FRAME_P95_MS: f64 = 16.6;
/// p95 physics budget (§3): ≤ 2.0 ms at warp 1, 254 bodies.
pub const BUDGET_PHYSICS_P95_MS: f64 = 2.0;

/// Flag resource for `--bench` mode. Inserted (disabled) by
/// [`PerfStatsPlugin`]; the game re-inserts it enabled when the
/// `--bench` CLI flag is present — see the module docs. The plugin
/// never reads it; it is a contract for game-level reporting only.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BenchProbe {
    pub enabled: bool,
}

impl BenchProbe {
    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }
}

/// Rolling frame-time and physics-phase statistics.
///
/// Frame samples are retained in a bounded [`VecDeque`]: once the
/// window holds [`PERF_WINDOW`] entries, each new sample evicts the
/// oldest, so statistics always describe the most recent 120 frames.
/// Physics time and pair-eval counts are cumulative counters (use
/// [`EnginePerfStats::reset`] / [`EnginePerfStats::reset_physics`] to restart a
/// measurement run); per-frame pair-eval rates are derived at the
/// moment [`EnginePerfStats::record_frame`] is called.
/// Backwards-compatible alias for [`EnginePerfStats`].
///
/// The engine type is named `EnginePerfStats` (not `PerfStats`) to
/// avoid confusion with the demo's demo-local `perf_harness::PerfStats`
/// (Wave 1 baseline harness, a separate type in `stellar-demo`). The
/// two types are unrelated and live in different crates; the demo
/// should migrate to this engine type when it adopts
/// [`PerfStatsPlugin`], and this alias exists only so existing engine
/// callers do not break. New code should use `EnginePerfStats`.
pub type PerfStats = EnginePerfStats;

#[derive(Resource, Clone, Debug)]
pub struct EnginePerfStats {
    /// Retained frame deltas, oldest first. Bounded by [`PERF_WINDOW`].
    frame_times: VecDeque<Duration>,
    /// Total frames recorded since [`EnginePerfStats::reset`] (not evicted).
    pub frames_recorded: u64,
    /// Most recent frame delta, if any.
    pub last_frame_time: Option<Duration>,
    /// Cumulative wall time spent inside the physics loop.
    pub physics_time_total: Duration,
    /// Number of physics steps (substep-loop invocations) timed.
    pub physics_step_count: u64,
    /// Duration of the most recent timed physics step, if any.
    pub last_physics_duration: Option<Duration>,
    /// Cumulative force-loop pair evaluations.
    pub pair_evals_total: u64,
    /// Pair evaluations recorded since the last [`EnginePerfStats::record_frame`].
    pair_evals_since_reset: u64,
    /// Pair evaluations recorded in the most recent frame.
    pub pair_evals_last_frame: u64,
    /// Pair-eval rate over the most recent frame (evals/second).
    pub pair_evals_per_sec: f64,
    /// Cumulative physics substeps, for warp-spike accounting.
    pub substep_count: u64,
    /// Number of bodies in the simulation, as last reported by the game.
    pub body_count: usize,
    /// Current time warp, as last reported by the game.
    pub warp: f64,
}

impl Default for EnginePerfStats {
    /// Default warp is 1.0 (real-time); all counters start empty.
    fn default() -> Self {
        Self {
            frame_times: VecDeque::new(),
            frames_recorded: 0,
            last_frame_time: None,
            physics_time_total: Duration::ZERO,
            physics_step_count: 0,
            last_physics_duration: None,
            pair_evals_total: 0,
            pair_evals_since_reset: 0,
            pair_evals_last_frame: 0,
            pair_evals_per_sec: 0.0,
            substep_count: 0,
            body_count: 0,
            warp: 1.0,
        }
    }
}

impl EnginePerfStats {
    /// Records one frame delta. Evicts the oldest sample once the
    /// window exceeds [`PERF_WINDOW`], and derives the pair-eval rate
    /// for the frame from the counter accumulated since the previous
    /// call. Non-positive deltas still enter the window (they are a
    /// real sample) but do not update the pair-eval rate.
    pub fn record_frame(&mut self, delta: Duration) {
        self.last_frame_time = Some(delta);
        self.frame_times.push_back(delta);
        while self.frame_times.len() > PERF_WINDOW {
            self.frame_times.pop_front();
        }
        self.frames_recorded = self.frames_recorded.saturating_add(1);
        // Drain the per-frame pair-eval counter into the rate for
        // this frame before the next frame starts accumulating.
        let evals = std::mem::take(&mut self.pair_evals_since_reset);
        self.pair_evals_last_frame = evals;
        if delta > Duration::ZERO {
            self.pair_evals_per_sec = evals as f64 / delta.as_secs_f64();
        }
    }

    /// Records one physics step of `duration` wall time.
    pub fn record_physics(&mut self, duration: Duration) {
        self.physics_time_total += duration;
        self.physics_step_count = self.physics_step_count.saturating_add(1);
        self.last_physics_duration = Some(duration);
    }

    /// Adds `count` force-loop pair evaluations to the cumulative
    /// total and to the current frame's pending count (consumed by
    /// the next [`EnginePerfStats::record_frame`]).
    pub fn record_pair_evals(&mut self, count: u64) {
        self.pair_evals_total = self.pair_evals_total.saturating_add(count);
        self.pair_evals_since_reset = self.pair_evals_since_reset.saturating_add(count);
    }

    /// Records `count` physics substeps (warp-spike accounting).
    pub fn record_substeps(&mut self, count: u64) {
        self.substep_count = self.substep_count.saturating_add(count);
    }

    /// Updates the reported body count (refresh whenever the
    /// simulation's body set changes).
    pub fn set_body_count(&mut self, count: usize) {
        self.body_count = count;
    }

    /// Updates the reported time warp (refresh when the warp changes).
    pub fn set_warp(&mut self, warp: f64) {
        self.warp = warp;
    }

    /// Number of frame samples currently in the rolling window.
    pub fn len(&self) -> usize {
        self.frame_times.len()
    }

    /// Whether the rolling window is empty.
    pub fn is_empty(&self) -> bool {
        self.frame_times.is_empty()
    }

    /// Mean frame time over the retained window, or `None` if empty.
    pub fn mean(&self) -> Option<Duration> {
        if self.frame_times.is_empty() {
            return None;
        }
        let total: f64 = self.frame_times.iter().map(|d| d.as_secs_f64()).sum();
        let mean = total / self.frame_times.len() as f64;
        if mean.is_finite() && mean >= 0.0 {
            Some(Duration::from_secs_f64(mean))
        } else {
            None
        }
    }

    /// Nearest-rank percentile `p` (0 < p <= 100) over the retained
    /// window: the value at rank `ceil(p/100 * n)` in ascending
    /// order. Returns `None` for an empty window or invalid `p`.
    pub fn percentile(&self, p: f64) -> Option<Duration> {
        if self.frame_times.is_empty() || !p.is_finite() || p <= 0.0 {
            return None;
        }
        let mut sorted: Vec<Duration> = self.frame_times.iter().copied().collect();
        sorted.sort_unstable();
        let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
        let idx = rank.saturating_sub(1).min(sorted.len() - 1);
        Some(sorted[idx])
    }

    /// Median frame time (p50) over the retained window.
    pub fn p50(&self) -> Option<Duration> {
        self.percentile(50.0)
    }

    /// 95th-percentile frame time over the retained window.
    pub fn p95(&self) -> Option<Duration> {
        self.percentile(95.0)
    }

    /// Minimum frame time in the retained window, or `None` if empty.
    pub fn min(&self) -> Option<Duration> {
        self.frame_times.iter().min().copied()
    }

    /// Maximum frame time in the retained window, or `None` if empty.
    pub fn max(&self) -> Option<Duration> {
        self.frame_times.iter().max().copied()
    }

    /// Mean wall time per timed physics step, or `None` if no step
    /// has been recorded.
    pub fn mean_physics_step(&self) -> Option<Duration> {
        if self.physics_step_count == 0 {
            return None;
        }
        Some(self.physics_time_total / self.physics_step_count as u32)
    }

    /// Physics time as a fraction of the most recent frame time, or
    /// `None` when either sample is missing. A value above the §3
    /// force-loop trigger share (25%) at warp 1 is a GPU-force
    /// candidate signal, not a failure.
    pub fn physics_frame_fraction(&self) -> Option<f64> {
        let last_frame = self.last_frame_time?;
        let last_physics = self.last_physics_duration?;
        if last_frame == Duration::ZERO {
            return None;
        }
        Some(last_physics.as_secs_f64() / last_frame.as_secs_f64())
    }

    /// Clears the rolling window and all cumulative counters.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Clears only the physics accumulators (frame window retained).
    pub fn reset_physics(&mut self) {
        self.physics_time_total = Duration::ZERO;
        self.physics_step_count = 0;
        self.last_physics_duration = None;
        self.pair_evals_total = 0;
        self.pair_evals_since_reset = 0;
        self.pair_evals_last_frame = 0;
        self.pair_evals_per_sec = 0.0;
        self.substep_count = 0;
    }

    /// Human-readable summary for `--bench` reporting, including the
    /// §3 budget reference. Empty windows report `n/a` rather than
    /// panicking or fabricating zeros.
    pub fn summary_string(&self) -> String {
        let fmt = |d: Option<Duration>| -> String {
            d.map(|v| format!("{:.3} ms", v.as_secs_f64() * 1.0e3))
                .unwrap_or_else(|| "n/a".to_string())
        };
        format!(
            "EnginePerfStats: {}/{} frames in window ({} recorded), warp {}, bodies {}\n  \
             frame: mean {}  p50 {}  p95 {}  max {}  (p95 budget <= {:.1} ms)\n  \
             physics: total {} over {} steps, mean/step {}  (step budget <= {:.1} ms at warp 1)\n  \
             force loop: {} pair-evals total, {} last frame, {:.0}/s\n  \
             substeps: {}",
            self.len(),
            PERF_WINDOW,
            self.frames_recorded,
            self.warp,
            self.body_count,
            fmt(self.mean()),
            fmt(self.p50()),
            fmt(self.p95()),
            fmt(self.max()),
            BUDGET_FRAME_P95_MS,
            fmt(Some(self.physics_time_total)),
            self.physics_step_count,
            fmt(self.mean_physics_step()),
            BUDGET_PHYSICS_P95_MS,
            self.pair_evals_total,
            self.pair_evals_last_frame,
            self.pair_evals_per_sec,
            self.substep_count,
        )
    }

    /// Prints [`EnginePerfStats::summary_string`] to stdout. Intended for
    /// `--bench` runs only; the plugin never calls this itself.
    pub fn print_summary(&self) {
        println!("{}", self.summary_string());
    }

    /// CSV header for [`EnginePerfStats::csv_row`].
    pub const CSV_HEADER: &'static str = "frames_recorded,window,mean_ms,p50_ms,p95_ms,max_ms,physics_mean_ms,physics_steps,pair_evals_total,pair_evals_per_sec,substeps,body_count,warp";

    /// One CSV row of the current statistics (empty fields where a
    /// statistic is not yet available).
    pub fn csv_row(&self) -> String {
        let ms = |d: Option<Duration>| -> String {
            d.map(|v| format!("{:.6}", v.as_secs_f64() * 1.0e3))
                .unwrap_or_default()
        };
        format!(
            "{},{},{},{},{},{},{},{},{},{:.0},{},{},{}",
            self.frames_recorded,
            self.len(),
            ms(self.mean()),
            ms(self.p50()),
            ms(self.p95()),
            ms(self.max()),
            ms(self.mean_physics_step()),
            self.physics_step_count,
            self.pair_evals_total,
            self.pair_evals_per_sec,
            self.substep_count,
            self.body_count,
            self.warp,
        )
    }
}

/// Wall-clock timer for the physics loop.
///
/// The game calls [`PhysicsTimer::begin`] immediately before the
/// substep loop and [`PhysicsTimer::end_into`] immediately after,
/// passing the [`EnginePerfStats`] resource. The timer also keeps its own
/// running total, so it can be used standalone in headless tests or
/// by systems that flush to `EnginePerfStats` on a different cadence.
/// Calling `begin` while already running restarts the interval;
/// calling `end` without a preceding `begin` returns
/// [`Duration::ZERO`] and records nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicsTimer {
    start: Option<Instant>,
    total: Duration,
    count: u64,
    last: Option<Duration>,
}

impl PhysicsTimer {
    /// Starts a timing interval. Restarts if already running.
    pub fn begin(&mut self) {
        self.start = Some(Instant::now());
    }

    /// Ends the current interval, accumulates it into this timer's
    /// total, and returns the elapsed duration. Returns
    /// [`Duration::ZERO`] (recording nothing) if not running.
    pub fn end(&mut self) -> Duration {
        let Some(start) = self.start.take() else {
            return Duration::ZERO;
        };
        let elapsed = start.elapsed();
        self.total += elapsed;
        self.count = self.count.saturating_add(1);
        self.last = Some(elapsed);
        elapsed
    }

    /// Ends the current interval and records it into `stats` via
    /// [`EnginePerfStats::record_physics`], returning the elapsed duration.
    /// If no interval is running, returns [`Duration::ZERO`] and
    /// records nothing into either the timer or `stats`.
    pub fn end_into(&mut self, stats: &mut EnginePerfStats) -> Duration {
        if !self.is_running() {
            return Duration::ZERO;
        }
        let elapsed = self.end();
        stats.record_physics(elapsed);
        elapsed
    }

    /// Whether an interval is currently running.
    pub fn is_running(&self) -> bool {
        self.start.is_some()
    }

    /// Cumulative time across all ended intervals.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// Number of ended intervals.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Duration of the most recently ended interval, if any.
    pub fn last(&self) -> Option<Duration> {
        self.last
    }

    /// Mean duration per ended interval, or `None` if none ended.
    pub fn mean(&self) -> Option<Duration> {
        if self.count == 0 {
            None
        } else {
            Some(self.total / self.count as u32)
        }
    }

    /// Clears the accumulated total/count/last. A running interval
    /// is left untouched.
    pub fn reset(&mut self) {
        self.total = Duration::ZERO;
        self.count = 0;
        self.last = None;
    }
}

/// Update system: records the current [`Time`] delta into
/// [`EnginePerfStats`]. No-ops when no `Time` resource is present (e.g. a
/// bare `App` without `TimePlugin`).
pub fn record_frame_time(time: Option<Res<Time>>, mut stats: ResMut<EnginePerfStats>) {
    if let Some(time) = time {
        stats.record_frame(time.delta());
    }
}

/// Plugin: inserts [`EnginePerfStats`] and [`BenchProbe`] (disabled) and
/// records frame deltas every `Update`. The game feeds physics
/// timings, pair-eval counts, body count and warp from its own
/// systems; this plugin only observes frame time. It never prints
/// and never changes simulation behaviour.
pub struct PerfStatsPlugin;

impl Plugin for PerfStatsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EnginePerfStats>()
            .init_resource::<BenchProbe>()
            .add_systems(Update, record_frame_time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn p95_nearest_rank_correct() {
        let mut stats = EnginePerfStats::default();
        // 1..=100 ms: p95 is the 95th smallest (rank ceil(0.95*100)=95),
        // p50 the 50th, max 100, mean 50.5 ms.
        for i in 1..=100u64 {
            stats.record_frame(ms(i));
        }
        assert_eq!(stats.len(), 100);
        assert_eq!(stats.p95(), Some(ms(95)));
        assert_eq!(stats.percentile(95.0), Some(ms(95)));
        assert_eq!(stats.p50(), Some(ms(50)));
        assert_eq!(stats.max(), Some(ms(100)));
        let mean = stats.mean().expect("mean of non-empty window");
        assert!((mean.as_secs_f64() * 1.0e3 - 50.5).abs() < 1e-9);
        // Percentile edges: p100 is the max, invalid p is None.
        assert_eq!(stats.percentile(100.0), Some(ms(100)));
        assert_eq!(stats.percentile(0.0), None);
        assert_eq!(stats.percentile(f64::NAN), None);
    }

    #[test]
    fn p95_small_window_nearest_rank() {
        let mut stats = EnginePerfStats::default();
        for i in 1..=20u64 {
            stats.record_frame(ms(i));
        }
        // rank ceil(0.95 * 20) = 19 -> 19 ms, not an interpolation.
        assert_eq!(stats.p95(), Some(ms(19)));
        assert_eq!(stats.p50(), Some(ms(10)));
    }

    #[test]
    fn empty_window_statistics_are_none() {
        let stats = EnginePerfStats::default();
        assert!(stats.is_empty());
        assert_eq!(stats.len(), 0);
        assert_eq!(stats.mean(), None);
        assert_eq!(stats.p50(), None);
        assert_eq!(stats.p95(), None);
        assert_eq!(stats.max(), None);
        assert_eq!(stats.mean_physics_step(), None);
        assert_eq!(stats.physics_frame_fraction(), None);
    }

    #[test]
    fn rolling_window_evicts_oldest() {
        let mut stats = EnginePerfStats::default();
        // 10 stale 999 ms frames, then 120 frames of 10 ms.
        for _ in 0..10 {
            stats.record_frame(ms(999));
        }
        for _ in 0..120 {
            stats.record_frame(ms(10));
        }
        assert_eq!(stats.len(), PERF_WINDOW);
        assert_eq!(stats.frames_recorded, 130);
        // Every stale sample must be evicted.
        assert_eq!(stats.max(), Some(ms(10)));
        assert_eq!(stats.p95(), Some(ms(10)));
        assert_eq!(stats.mean(), Some(ms(10)));
        // Distinct sequence 1..=121: the 1 ms sample is evicted.
        let mut seq = EnginePerfStats::default();
        for i in 1..=121u64 {
            seq.record_frame(ms(i));
        }
        assert_eq!(seq.len(), PERF_WINDOW);
        assert_eq!(seq.min(), Some(ms(2)));
        assert_eq!(seq.max(), Some(ms(121)));
    }

    #[test]
    fn physics_time_accumulates() {
        let mut stats = EnginePerfStats::default();
        stats.record_physics(ms(2));
        stats.record_physics(ms(3));
        stats.record_physics(ms(5));
        assert_eq!(stats.physics_time_total, ms(10));
        assert_eq!(stats.physics_step_count, 3);
        assert_eq!(stats.last_physics_duration, Some(ms(5)));
        assert_eq!(stats.mean_physics_step(), Some(ms(10) / 3));
        // Zero-duration steps still count (zero-substep frames).
        stats.record_physics(Duration::ZERO);
        assert_eq!(stats.physics_step_count, 4);
        assert_eq!(stats.physics_time_total, ms(10));
        // reset_physics clears only the physics accumulators.
        stats.record_frame(ms(16));
        stats.reset_physics();
        assert_eq!(stats.physics_time_total, Duration::ZERO);
        assert_eq!(stats.physics_step_count, 0);
        assert_eq!(stats.last_physics_duration, None);
        assert_eq!(stats.len(), 1);
        // Full reset clears everything.
        stats.reset();
        assert!(stats.is_empty());
        assert_eq!(stats.frames_recorded, 0);
    }

    #[test]
    fn physics_timer_accumulates_and_end_into() {
        let mut timer = PhysicsTimer::default();
        // end without begin: zero, records nothing.
        assert_eq!(timer.end(), Duration::ZERO);
        assert_eq!(timer.count(), 0);
        assert!(!timer.is_running());

        timer.begin();
        assert!(timer.is_running());
        let first = timer.end();
        assert!(!timer.is_running());
        timer.begin();
        let second = timer.end();
        assert_eq!(timer.count(), 2);
        assert_eq!(timer.total(), first + second);
        assert_eq!(timer.last(), Some(second));
        assert_eq!(timer.mean(), Some((first + second) / 2));

        // end_into forwards the interval to EnginePerfStats.
        let mut stats = EnginePerfStats::default();
        timer.begin();
        let forwarded = timer.end_into(&mut stats);
        assert_eq!(stats.physics_step_count, 1);
        assert_eq!(stats.last_physics_duration, Some(forwarded));
        assert_eq!(stats.physics_time_total, forwarded);
        assert_eq!(timer.count(), 3);
    }

    #[test]
    fn pair_eval_rate_derived_per_frame() {
        let mut stats = EnginePerfStats::default();
        stats.record_pair_evals(1000);
        stats.record_pair_evals(500);
        stats.record_frame(Duration::from_millis(100));
        assert_eq!(stats.pair_evals_total, 1500);
        assert_eq!(stats.pair_evals_last_frame, 1500);
        assert!((stats.pair_evals_per_sec - 15_000.0).abs() < 1e-6);
        // Next frame with no evals drains to zero.
        stats.record_frame(Duration::from_millis(100));
        assert_eq!(stats.pair_evals_last_frame, 0);
        assert_eq!(stats.pair_evals_per_sec, 0.0);
        assert_eq!(stats.pair_evals_total, 1500);
    }

    #[test]
    fn body_count_and_warp_context() {
        let mut stats = EnginePerfStats::default();
        assert_eq!(stats.body_count, 0);
        assert_eq!(stats.warp, 1.0);
        stats.set_body_count(254);
        stats.set_warp(10.0);
        assert_eq!(stats.body_count, 254);
        assert_eq!(stats.warp, 10.0);
        stats.set_warp(1.0);
        assert_eq!(stats.warp, 1.0);
    }

    #[test]
    fn plugin_records_frames_headless() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(PerfStatsPlugin);
        // Plugin inserts the probe disabled by default.
        assert!(!app.world().resource::<BenchProbe>().enabled);
        app.update();
        app.update();
        let stats = app.world().resource::<EnginePerfStats>();
        assert_eq!(stats.frames_recorded, 2);
        assert_eq!(stats.len(), 2);
        assert!(stats.last_frame_time.is_some());
    }

    #[test]
    fn perfstats_alias_is_engine_type() {
        // `PerfStats` is only an alias for the engine resource; the
        // demo-local `perf_harness::PerfStats` is a different type in
        // a different crate and must not be conflated with this one.
        let alias: PerfStats = EnginePerfStats::default();
        let _: &EnginePerfStats = &alias;
        assert!(alias.is_empty());
    }

    #[test]
    fn summary_and_csv_are_well_formed() {
        let mut stats = EnginePerfStats::default();
        assert!(stats.summary_string().contains("n/a"));
        stats.record_frame(ms(16));
        stats.record_physics(ms(2));
        stats.record_pair_evals(10);
        stats.set_body_count(254);
        stats.set_warp(1.0);
        let summary = stats.summary_string();
        assert!(summary.contains("16.000 ms"));
        assert!(summary.contains("254"));
        let header_fields = EnginePerfStats::CSV_HEADER.split(',').count();
        assert_eq!(stats.csv_row().split(',').count(), header_fields);
        assert!(stats.csv_row().ends_with(",254,1"));
    }
}
