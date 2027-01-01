//! Standalone force / integrator benchmark (std `time` only, no criterion).
//!
//! Builds deterministic synthetic systems on spherical shells for
//! N = 100, 254, 1000, 5000 and measures:
//!   * `compute_accelerations` wall time per call, and
//!   * `PhysicsWorld::step` wall time per step (100 timed steps,
//!     after one warm-up step so the Yoshida-4 accel cache is primed
//!     and the steady-state cost is 3 new force evaluations / step).
//!
//! Run:
//!   CARGO_TARGET_DIR=/tmp/stellar-target cargo run --example force_bench -p stellar-physics --release
//!
//! GPU-force triggers marked from docs/research/gpu-forces.md §5
//! (any one, measured): pair-evaluation rate > 2e8/s, force time
//! > 25% of the frame budget, or N >= 5000. The frame-budget check
//! below uses a 60 Hz budget (16.67 ms) at warp 1 (one step/frame);
//! at warp W the force cost per frame is W times the per-step cost.

use std::hint::black_box;
use std::time::Instant;

use stellar_physics::{Body, BodyId, Kind, PhysicsWorld, StepConfig, Vec3d, compute_accelerations};

const NS: [usize; 4] = [100, 254, 1000, 5000];
const PAIR_RATE_TRIGGER: f64 = 2.0e8; // pair-evals/s, gpu-forces.md §5
const FRAME_BUDGET_US: f64 = 16_666.7; // 60 Hz frame budget
const FORCE_FRAME_FRACTION_TRIGGER: f64 = 0.25; // >25% of frame, gpu-forces.md §5
const N_TRIGGER: usize = 5000; // N >= 5000, gpu-forces.md §5
const EPS: f64 = 1.0e6; // Plummer softening (m); also == body radius
const DT: f64 = 1.0e3; // step size (s)
const STEP_COUNT: usize = 100;

/// Deterministic splitmix64 PRNG (no external dependency).
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministic bodies on four spherical shells (Fibonacci-sphere
/// distribution within each shell), with tangential velocities at
/// approximately circular speed for the mean-mass system. No RNG
/// state is shared between runs: mass jitter comes from a fixed-seed
/// splitmix64 keyed only by body index.
fn make_bodies(n: usize) -> Vec<Body> {
    const SHELLS: [f64; 4] = [1.0e9, 2.0e9, 4.0e9, 8.0e9];
    const GOLDEN_ANGLE: f64 = 2.399_963_229_728_653_32;
    let avg_mass = 5.5e22; // midpoint of the [1e22, 1e23] jitter range
    let total_mass_est = n as f64 * avg_mass;
    let mut rng_state: u64 = 0x5354_454C_4C41_5231; // "STELLAR1"

    // Distribute bodies as evenly as possible over the shells.
    let base = n / SHELLS.len();
    let rem = n % SHELLS.len();
    let mut bodies = Vec::with_capacity(n);
    let mut index = 0usize;
    for (shell_idx, &radius) in SHELLS.iter().enumerate() {
        let count = base + usize::from(shell_idx < rem);
        if count == 0 {
            continue;
        }
        for k in 0..count {
            let y = 1.0 - (k as f64 + 0.5) / count as f64 * 2.0;
            let rad = (1.0 - y * y).max(0.0).sqrt();
            let theta = k as f64 * GOLDEN_ANGLE;
            let position = Vec3d::new(
                radius * rad * theta.cos(),
                radius * y,
                radius * rad * theta.sin(),
            );
            // Tangential direction: position x a fixed non-parallel axis.
            let mut tangent = position.cross(Vec3d::new(0.37, 1.0, 0.21));
            if tangent.length() < 0.1 * radius {
                tangent = position.cross(Vec3d::new(1.0, 0.2, 0.3));
            }
            let tangent = tangent.normalize();
            let v_circ = (stellar_physics::G * total_mass_est / radius).sqrt();
            let velocity = tangent * v_circ;
            let u = splitmix64(&mut rng_state) as f64 / u64::MAX as f64;
            let mass = 1.0e22 * (1.0 + 9.0 * u);
            index += 1;
            let mut body = Body::new(
                BodyId(index as u64),
                format!("body-{index}"),
                Kind::Asteroid,
                mass,
                1.0e6,
            );
            body.position = position;
            body.velocity = velocity;
            bodies.push(body);
        }
    }
    debug_assert_eq!(bodies.len(), n);
    bodies
}

/// Wall time (us) of one `compute_accelerations` call. Warm-up calls
/// first, then calibrate the repetition count from a single timed
/// call so the measured batch takes ~0.5 s (at least 5 reps).
fn time_force_eval(bodies: &[Body]) -> (f64, usize) {
    for _ in 0..3 {
        black_box(compute_accelerations(bodies, EPS));
    }
    let single_start = Instant::now();
    let probe = compute_accelerations(bodies, EPS);
    let single_secs = single_start.elapsed().as_secs_f64().max(1e-9);
    black_box(&probe);
    let reps = (0.5 / single_secs).ceil() as usize;
    let reps = reps.clamp(5, 2_000_000);

    let start = Instant::now();
    let mut sink = 0.0f64;
    for _ in 0..reps {
        let acc = compute_accelerations(bodies, EPS);
        sink += acc.iter().map(|a| a.x + a.y + a.z).sum::<f64>();
    }
    let elapsed = start.elapsed();
    black_box(sink);
    (elapsed.as_secs_f64() * 1.0e6 / reps as f64, reps)
}

/// Wall time (us) of one `PhysicsWorld::step`. One warm-up step primes
/// the accel cache; the next `STEP_COUNT` steps are timed.
fn time_step(n: usize) -> f64 {
    let mut world = PhysicsWorld::new();
    for body in make_bodies(n) {
        world.add(body);
    }
    let config = StepConfig {
        softening: EPS,
        ..Default::default() // Yoshida4
    };
    world.step(DT, &config); // warm-up: cold cache, not timed
    let start = Instant::now();
    for _ in 0..STEP_COUNT {
        world.step(DT, &config);
    }
    let elapsed = start.elapsed();
    black_box(&world);
    debug_assert_eq!(world.step_count, (STEP_COUNT + 1) as u64);
    elapsed.as_secs_f64() * 1.0e6 / STEP_COUNT as f64
}

fn main() {
    println!("stellar-physics force/integrator benchmark");
    println!("  shells: 4 spherical shells (1e9..8e9 m), deterministic Fibonacci distribution");
    println!(
        "  softening eps = {EPS:.0} m, dt = {DT:.0} s, integrator = Yoshida4, {STEP_COUNT} timed steps (1 warm-up)"
    );
    println!(
        "  GPU triggers (docs/research/gpu-forces.md §5): pair-rate > {PAIR_RATE_TRIGGER:.0e}/s, force > {:.0}% of {FRAME_BUDGET_US:.1} us frame (warp 1), N >= {N_TRIGGER}",
        FORCE_FRAME_FRACTION_TRIGGER * 100.0
    );
    println!();
    println!(
        "{:>6}  {:>10}  {:>16}  {:>12}  {:>18}  {}",
        "N", "pairs", "us/force-eval", "us/step", "pair-evals/s", "triggers"
    );
    println!("{}", "-".repeat(92));

    struct Row {
        n: usize,
        pair_rate: f64,
        force_pct_frame: f64,
        triggers: Vec<&'static str>,
    }
    let mut rows: Vec<Row> = Vec::new();

    for &n in &NS {
        let pairs = n * (n - 1) / 2;
        let bodies = make_bodies(n);
        let (us_force, reps) = time_force_eval(&bodies);
        let us_step = time_step(n);
        // Symmetric i<j pairs per call; rate from the standalone force timing.
        let pair_rate = pairs as f64 * 1.0e6 / us_force;
        // Steady-state Yoshida4: 3 new force evaluations per step.
        let force_us_per_step = 3.0 * us_force;
        let force_pct_step = 100.0 * force_us_per_step / us_step;
        let force_pct_frame = 100.0 * force_us_per_step / FRAME_BUDGET_US;

        let mut triggers: Vec<&'static str> = Vec::new();
        if n >= N_TRIGGER {
            triggers.push("N>=5000");
        }
        if pair_rate > PAIR_RATE_TRIGGER {
            triggers.push("pair-rate>2e8/s");
        }
        if force_pct_frame / 100.0 > FORCE_FRAME_FRACTION_TRIGGER {
            triggers.push("force>25% of frame (warp 1)");
        }
        let flag = if triggers.is_empty() {
            "-".to_string()
        } else {
            triggers.join(", ")
        };
        println!(
            "{:>6}  {:>10}  {:>16.2}  {:>12.2}  {:>18.4e}  {}",
            n, pairs, us_force, us_step, pair_rate, flag
        );
        eprintln!(
            "  [n={n}] force reps={reps} ({} us/step of force = {:.1}% of step, {:.1}% of 60 Hz frame)",
            force_us_per_step, force_pct_step, force_pct_frame
        );
        rows.push(Row {
            n,
            pair_rate,
            force_pct_frame,
            triggers,
        });
    }

    println!();
    let any = rows.iter().any(|r| !r.triggers.is_empty());
    if !any {
        println!("Verdict: no N crosses any GPU-force trigger.");
    } else {
        println!("Verdict: GPU-force trigger(s) crossed:");
        for r in &rows {
            if !r.triggers.is_empty() {
                println!(
                    "  N={} -> {} (pair-rate {:.3e}/s, force {:.1}% of 60 Hz frame at warp 1)",
                    r.n,
                    r.triggers.join(", "),
                    r.pair_rate,
                    r.force_pct_frame
                );
            }
        }
        println!(
            "  Note: pair-evals/s is a throughput (pairs / force-eval time), so it is roughly N-independent here; the frame-share and N triggers are the ones that scale with system size."
        );
    }
}
