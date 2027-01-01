//! Wave 1 (W1.3) performance baseline instrumentation for the demo.
//!
//! This is deliberately demo-local and ad-hoc: PLAN-v0.2 §2.3 / §4 Wave 2
//! moves it into `stellar-engine` as a reusable `PerfStats` plugin with
//! CSV output. Until then, this module measures what the demo actually
//! does so a baseline exists *before* any optimisation.
//!
//! What is measured, and what is only an estimate:
//! - **Frame time**: wall interval between successive `record_frame`
//!   calls (end of one `Update` to end of the next), so it includes
//!   the renderer's extract/render passes and any vsync/compositor
//!   wait between frames. It is a wall-clock frame time, but the
//!   CPU/GPU split inside it is only approximated by the physics
//!   residual below — there are no GPU timestamp queries here.
//! - **Physics time**: wall time of the substep `while` loop in
//!   `step_physics` (thrust application, `world.step`, and the swept
//!   impact check), measured with [`Instant`] around the loop only.
//! - **Render ms estimate**: `frame_ms - physics_ms` (clamped at 0).
//!   A residual, not a measurement: it lumps the remaining `Update`
//!   systems (origin sync, camera, HUD, orbit prediction) together and
//!   excludes GPU work entirely. See `docs/perf-v0.2.md`.
//! - **Force-loop estimate**: Yoshida-4 performs 3 force evaluations
//!   per substep and each evaluation is an all-pairs pass over the
//!   bodies present when the loop ran. Pair-eval counts are therefore
//!   derived (`substeps * 3 * N*(N-1)/2`), never timed separately; the
//!   physics time above includes them plus integration and the
//!   collision check. This is the trigger metric for the deferred GPU
//!   force kernel (PLAN-v0.2 §1 / §3: >25% of frame budget, or
//!   > 2e8 pair-evals/s).
//!
//! `--bench` runs the app for a fixed wall time at warp 1x and warp 10x
//! (after a short warm-up), prints one summary row per phase, and exits
//! 0. Normal play is unchanged when `--bench` is absent.

use std::collections::VecDeque;
use std::time::Instant;

use bevy::prelude::*;

/// Rolling window retained for percentile / FPS statistics. 1200 frames
/// covers a 10 s bench run at up to 120 fps and 20 s at 60 fps.
pub const ROLLING_WINDOW: usize = 1200;
/// Number of most-recent frames averaged into the rolling FPS figure.
pub const FPS_WINDOW: usize = 60;
/// Force evaluations per physics substep (Yoshida-4 composition).
pub const FORCE_EVALS_PER_SUBSTEP: u64 = 3;
/// Warm-up phase before the first measured `--bench` phase. Warmed-up
/// state (assets, first reconcile, allocator) should not pollute the
/// baseline; matches the "10 s runs, plus 2 s warm-up" plan in
/// PLAN-v0.2 §3.
pub const BENCH_WARMUP_SECS: f64 = 2.0;
/// Default measured duration per bench phase.
pub const BENCH_DEFAULT_SECS: f64 = 10.0;

/// Pure percentile helper (nearest-rank), shared by the stats methods
/// and unit-tested directly. Returns 0.0 for an empty slice.
pub fn percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (pct / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn mean_of(values: &VecDeque<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn percentile_of(values: &VecDeque<f64>, pct: f64) -> f64 {
    let mut sorted: Vec<f64> = values.iter().copied().collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    percentile(&sorted, pct)
}

/// Immutable snapshot of a [`PerfStats`] window, printed by `--bench`.
/// Fields not printed by the current table are retained for the Wave 2
/// engine `PerfStats` CSV output (PLAN-v0.2 §2.3), not vestigial.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct PerfSummary {
    pub frames: u64,
    pub mean_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub max_frame_ms: f64,
    pub mean_physics_ms: f64,
    pub p95_physics_ms: f64,
    pub max_physics_ms: f64,
    /// Mean of per-frame `frame_ms - physics_ms` (clamped at 0).
    /// Residual estimate only — see module docs.
    pub mean_render_est_ms: f64,
    pub p95_render_est_ms: f64,
    /// Total physics-loop time divided by total substeps. This is the
    /// meaningful physics cost at warp 1, where most frames run zero
    /// substeps and the per-frame physics mean/p95 are near zero.
    pub mean_physics_ms_per_substep: f64,
    pub total_substeps: u64,
    pub substeps_per_sec: f64,
    pub force_evals_per_sec: f64,
    pub pair_evals_per_sec: f64,
    pub body_count_hint: usize,
}

/// Rolling frame/physics timing statistics.
///
/// Per-frame pending values are set by `begin_frame` / `record_physics`
/// (called from `step_physics`) and folded into the rolling windows by
/// `record_frame`, which runs once per `Update`.
#[derive(Resource, Default)]
pub struct PerfStats {
    frame_times_ms: VecDeque<f64>,
    physics_times_ms: VecDeque<f64>,
    render_est_ms: VecDeque<f64>,
    /// End instant of the previous `record_frame`; the interval to
    /// the next one is the frame time. `begin_frame` only resets the
    /// pending values `step_physics` fills in.
    last_frame_end: Option<Instant>,
    pending_physics_ms: f64,
    pending_substeps: u64,
    pending_body_count: usize,
    total_physics_ms: f64,
    total_substeps: u64,
    total_force_evals: u64,
    total_pair_evals: u64,
}

impl PerfStats {
    /// First `Update` system of a frame: clear the pending physics
    /// values `step_physics` will fill in for this frame.
    pub fn begin_frame(&mut self) {
        self.pending_physics_ms = 0.0;
        self.pending_substeps = 0;
        self.pending_body_count = 0;
    }

    /// Record the substep loop's wall time for the current frame.
    /// Called once by `step_physics`; force/pair-eval totals are
    /// derived here from `substeps` and `body_count`.
    pub fn record_physics(&mut self, elapsed_ms: f64, substeps: u64, body_count: usize) {
        self.pending_physics_ms = elapsed_ms.max(0.0);
        self.pending_substeps = substeps;
        self.pending_body_count = body_count;
        self.total_physics_ms += self.pending_physics_ms;
        self.total_substeps += substeps;
        self.total_force_evals += substeps * FORCE_EVALS_PER_SUBSTEP;
        let pairs = body_count.saturating_sub(1) as u64 * body_count as u64 / 2;
        self.total_pair_evals += substeps * FORCE_EVALS_PER_SUBSTEP * pairs;
    }

    /// Last `Update` system of a frame: fold the wall interval since
    /// the previous `record_frame` (and the pending physics values)
    /// into the rolling windows. The first call only stamps the
    /// baseline, since there is no previous frame to interval from.
    pub fn record_frame(&mut self) {
        let now = Instant::now();
        if let Some(prev_end) = self.last_frame_end {
            self.record_frame_with_duration(now.duration_since(prev_end).as_secs_f64() * 1000.0);
        } else {
            self.pending_physics_ms = 0.0;
            self.pending_substeps = 0;
        }
        self.last_frame_end = Some(now);
    }

    /// Testable form of [`PerfStats::record_frame`]: fold an explicit
    /// frame duration together with the pending physics values.
    pub fn record_frame_with_duration(&mut self, frame_ms: f64) {
        let frame_ms = frame_ms.max(0.0);
        let physics_ms = self.pending_physics_ms;
        Self::push_window(&mut self.frame_times_ms, frame_ms);
        Self::push_window(&mut self.physics_times_ms, physics_ms);
        Self::push_window(&mut self.render_est_ms, (frame_ms - physics_ms).max(0.0));
        self.pending_physics_ms = 0.0;
        self.pending_substeps = 0;
    }

    fn push_window(window: &mut VecDeque<f64>, value: f64) {
        window.push_back(value);
        while window.len() > ROLLING_WINDOW {
            window.pop_front();
        }
    }

    pub fn reset(&mut self) {
        self.frame_times_ms.clear();
        self.physics_times_ms.clear();
        self.render_est_ms.clear();
        self.last_frame_end = None;
        self.pending_physics_ms = 0.0;
        self.pending_substeps = 0;
        self.pending_body_count = 0;
        self.total_physics_ms = 0.0;
        self.total_substeps = 0;
        self.total_force_evals = 0;
        self.total_pair_evals = 0;
    }

    /// Rolling FPS over the most recent [`FPS_WINDOW`] frames.
    pub fn fps(&self) -> f64 {
        let n = self.frame_times_ms.len().min(FPS_WINDOW);
        if n == 0 {
            return 0.0;
        }
        let secs: f64 = self.frame_times_ms.iter().rev().take(n).sum::<f64>() / 1000.0;
        if secs <= 0.0 { 0.0 } else { n as f64 / secs }
    }

    pub fn mean_frame_ms(&self) -> f64 {
        mean_of(&self.frame_times_ms)
    }
    pub fn p95_frame_ms(&self) -> f64 {
        percentile_of(&self.frame_times_ms, 95.0)
    }
    pub fn max_frame_ms(&self) -> f64 {
        self.frame_times_ms.iter().copied().fold(0.0, f64::max)
    }
    pub fn mean_physics_ms(&self) -> f64 {
        mean_of(&self.physics_times_ms)
    }
    pub fn p95_physics_ms(&self) -> f64 {
        percentile_of(&self.physics_times_ms, 95.0)
    }
    pub fn max_physics_ms(&self) -> f64 {
        self.physics_times_ms.iter().copied().fold(0.0, f64::max)
    }
    pub fn mean_physics_ms_per_substep(&self) -> f64 {
        if self.total_substeps == 0 {
            0.0
        } else {
            self.total_physics_ms / self.total_substeps as f64
        }
    }
    pub fn mean_render_est_ms(&self) -> f64 {
        mean_of(&self.render_est_ms)
    }
    pub fn p95_render_est_ms(&self) -> f64 {
        percentile_of(&self.render_est_ms, 95.0)
    }
    pub fn frames(&self) -> u64 {
        self.frame_times_ms.len() as u64
    }
    #[allow(dead_code)]
    pub fn total_substeps(&self) -> u64 {
        self.total_substeps
    }

    fn window_secs(&self) -> f64 {
        self.frame_times_ms.iter().sum::<f64>() / 1000.0
    }

    pub fn substeps_per_sec(&self) -> f64 {
        let secs = self.window_secs();
        if secs <= 0.0 {
            0.0
        } else {
            self.total_substeps as f64 / secs
        }
    }
    pub fn force_evals_per_sec(&self) -> f64 {
        let secs = self.window_secs();
        if secs <= 0.0 {
            0.0
        } else {
            self.total_force_evals as f64 / secs
        }
    }
    pub fn pair_evals_per_sec(&self) -> f64 {
        let secs = self.window_secs();
        if secs <= 0.0 {
            0.0
        } else {
            self.total_pair_evals as f64 / secs
        }
    }

    pub fn summary(&self) -> PerfSummary {
        PerfSummary {
            frames: self.frames(),
            mean_frame_ms: self.mean_frame_ms(),
            p95_frame_ms: self.p95_frame_ms(),
            max_frame_ms: self.max_frame_ms(),
            mean_physics_ms: self.mean_physics_ms(),
            p95_physics_ms: self.p95_physics_ms(),
            max_physics_ms: self.max_physics_ms(),
            mean_render_est_ms: self.mean_render_est_ms(),
            p95_render_est_ms: self.p95_render_est_ms(),
            mean_physics_ms_per_substep: self.mean_physics_ms_per_substep(),
            total_substeps: self.total_substeps,
            substeps_per_sec: self.substeps_per_sec(),
            force_evals_per_sec: self.force_evals_per_sec(),
            pair_evals_per_sec: self.pair_evals_per_sec(),
            body_count_hint: self.pending_body_count,
        }
    }
}

/// One completed `--bench` phase (warm-up phases are not recorded).
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct BenchPhaseResult {
    pub warp: f64,
    pub duration_secs: f64,
    pub summary: PerfSummary,
}

/// `--bench` run state: warm-up, then one measured phase per warp.
/// Phases are advanced by the `bench_tick` system in `main.rs`, which
/// owns `SimConfig` (this module stays free of demo resources).
#[derive(Resource)]
pub struct BenchConfig {
    pub active: bool,
    /// 0 = warm-up, 1..=warps.len() = measured phases.
    pub phase_index: usize,
    pub phase_start: Instant,
    pub duration_secs: f64,
    pub warps: Vec<f64>,
    pub results: Vec<BenchPhaseResult>,
}

impl BenchConfig {
    pub fn new(active: bool, duration_secs: f64) -> Self {
        Self {
            active,
            phase_index: 0,
            phase_start: Instant::now(),
            duration_secs: if duration_secs > 0.0 {
                duration_secs
            } else {
                BENCH_DEFAULT_SECS
            },
            warps: vec![1.0, 10.0],
            results: Vec::new(),
        }
    }

    pub fn is_warmup(&self) -> bool {
        self.phase_index == 0
    }

    pub fn current_warp(&self) -> Option<f64> {
        if self.is_warmup() {
            Some(1.0)
        } else {
            self.warps.get(self.phase_index - 1).copied()
        }
    }

    pub fn phase_duration_secs(&self) -> f64 {
        if self.is_warmup() {
            BENCH_WARMUP_SECS
        } else {
            self.duration_secs
        }
    }

    pub fn phase_elapsed_secs(&self) -> f64 {
        self.phase_start.elapsed().as_secs_f64()
    }

    pub fn phase_done(&self) -> bool {
        self.phase_elapsed_secs() >= self.phase_duration_secs()
    }

    pub fn advance(&mut self) {
        self.phase_index += 1;
        self.phase_start = Instant::now();
    }

    /// Print the per-phase result and, once every measured phase has
    /// run, the full `--bench` summary table. Called from `bench_tick`.
    pub fn print_table(&self) {
        println!(
            "stellar-demo --bench  (debug/dev profile unless built with --release; \
             frame = wall interval between Updates incl. render/vsync, render = frame - physics residual)"
        );
        println!(
            "{:<10} {:>6} {:>7} {:>8} {:>8} {:>8} {:>9} {:>10} {:>10} {:>10} {:>10} {:>11}",
            "warp",
            "frames",
            "mean_ms",
            "p95_ms",
            "max_ms",
            "phys_mean",
            "phys_p95",
            "phys/substep",
            "render_est",
            "substeps",
            "substeps/s",
            "pair_evals/s",
        );
        for result in &self.results {
            let s = &result.summary;
            println!(
                "{:<10} {:>6} {:>7.3} {:>8.3} {:>8.3} {:>8.3} {:>9.3} {:>10.3} {:>10.3} {:>10} {:>10.1} {:>11.3e}",
                format!("{}x", result.warp),
                s.frames,
                s.mean_frame_ms,
                s.p95_frame_ms,
                s.max_frame_ms,
                s.mean_physics_ms,
                s.p95_physics_ms,
                s.mean_physics_ms_per_substep,
                s.mean_render_est_ms,
                s.total_substeps,
                s.substeps_per_sec,
                s.pair_evals_per_sec,
            );
        }
        println!(
            "force-loop estimate: 3 force evals/substep (Yoshida-4); pair evals use N at loop time."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_nearest_rank_and_empty() {
        assert_eq!(percentile(&[], 95.0), 0.0);
        let values: Vec<f64> = (1..=100).map(|v| v as f64).collect();
        assert_eq!(percentile(&values, 50.0), 50.0);
        assert_eq!(percentile(&values, 95.0), 95.0);
        assert_eq!(percentile(&values, 100.0), 100.0);
        assert_eq!(percentile(&[42.0], 95.0), 42.0);
    }

    #[test]
    fn rolling_fps_uses_last_60_frames() {
        let mut stats = PerfStats::default();
        for _ in 0..60 {
            stats.begin_frame();
            stats.record_frame_with_duration(20.0); // 50 fps
        }
        assert!((stats.fps() - 50.0).abs() < 1e-9);
        // 60 fast frames push the slow ones out of the window.
        for _ in 0..60 {
            stats.begin_frame();
            stats.record_frame_with_duration(10.0); // 100 fps
        }
        assert!((stats.fps() - 100.0).abs() < 1e-9);
        assert_eq!(stats.frames(), 120);
    }

    #[test]
    fn physics_recording_derives_force_and_pair_evals() {
        let mut stats = PerfStats::default();
        stats.begin_frame();
        stats.record_physics(2.0, 10, 254);
        stats.record_frame_with_duration(5.0);
        assert_eq!(stats.total_substeps(), 10);
        // 10 substeps * 3 evals * (254*253/2 pairs)
        let expected_pairs = 10 * FORCE_EVALS_PER_SUBSTEP * (254 * 253 / 2);
        assert_eq!(stats.total_pair_evals, expected_pairs as u64);
        assert!((stats.mean_physics_ms() - 2.0).abs() < 1e-12);
        // Render estimate is the frame-minus-physics residual.
        assert!((stats.mean_render_est_ms() - 3.0).abs() < 1e-12);
        assert!((stats.substeps_per_sec() - 2000.0).abs() < 1e-6);
        assert!((stats.pair_evals_per_sec() - expected_pairs as f64 / 0.005).abs() < 1.0);
    }

    #[test]
    fn reset_clears_windows_and_counters() {
        let mut stats = PerfStats::default();
        stats.begin_frame();
        stats.record_physics(1.0, 4, 10);
        stats.record_frame_with_duration(3.0);
        stats.reset();
        assert_eq!(stats.frames(), 0);
        assert_eq!(stats.total_substeps(), 0);
        assert_eq!(stats.fps(), 0.0);
        assert_eq!(stats.summary().mean_frame_ms, 0.0);
        assert_eq!(stats.summary().pair_evals_per_sec, 0.0);
    }

    #[test]
    fn bench_config_phase_order_and_durations() {
        let config = BenchConfig::new(true, 10.0);
        assert!(config.is_warmup());
        assert_eq!(config.current_warp(), Some(1.0));
        assert_eq!(config.phase_duration_secs(), BENCH_WARMUP_SECS);
        // Duration guard: non-positive falls back to the default.
        assert_eq!(
            BenchConfig::new(true, 0.0).duration_secs,
            BENCH_DEFAULT_SECS
        );
    }
}
