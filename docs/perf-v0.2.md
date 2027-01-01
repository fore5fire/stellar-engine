# Stellar Engine — v0.2 performance baseline (Wave 1, W1.3)

- **Date:** 2027-01-01
- **Status:** Baseline only. No optimisation was done in this wave; this
  document records the "before" numbers so later waves have something
  to regress against (PLAN-v0.2 §2.3, §3).
- **Code:** `crates/stellar-demo/src/perf_harness.rs` (new) +
  `--bench` / HUD FPS wiring in `crates/stellar-demo/src/main.rs`.
  The engine-side reusable `PerfStats` plugin is Wave 2 work.

## Hardware (as measured — not as briefed)

The task brief said "AMD 740M". This machine is actually:

| Item | Value |
|---|---|
| CPU | AMD Ryzen 7 7840U w/ Radeon 780M Graphics (8 cores) |
| GPU | AMD Radeon 780M Graphics (RADV PHOENIX), integrated |
| Driver | Mesa 26.3.1, Vulkan 1.4.363 |
| OS / kernel | Bazzite 45, kernel 7.3.4-ogc10.1.fc45.x86_64 |
| Memory | 60.6 GiB |
| Display | `DISPLAY=:0` (niri), demo window 1280×720 |

Adapter / system info above is from the `--bench` run's own Bevy log
lines. Re-measure on a real 740M before quoting Medium-budget results
for it; numbers here are 780M numbers.

## Build profile

**Dev (debug) build, not release.** This is a baseline of the profile
the wave was verified in, and it is slower than the budgeted profile:

```
CARGO_TARGET_DIR=/tmp/stellar-target cargo build -p stellar-demo
```

Workspace `[profile.dev]`: `opt-level = 1`, `debug = 1`,
`incremental = false`. The PLAN-v0.2 §3 budgets are for
`release` (`opt-level = 3`, thin LTO), 1920×1080, vsync off. See
"Deviations" below — do not treat this table as a budget pass/fail
for render/post/GPU phases.

## Measurement protocol

```
stellar-demo --bench
```

- 2 s warm-up at warp 1× (asset load, first visual reconcile) —
  frames discarded, stats reset.
- 10 s measured at warp 1×, then 10 s measured at warp 10×.
  `--bench-seconds <n>` shortens the measured phases (used for a
  2 s smoke run while developing the harness; the table below is
  the default 10 s run).
- Spawn scene only (scene A in PLAN-v0.2 §3 terms). No keyboard/mouse
  input; warp keys and pause are disabled while `--bench` is active
  so a stray keypress cannot invalidate a phase.
- Physics timing: `Instant` around the substep `while` loop in
  `step_physics` (thrust + Yoshida-4 `world.step` + swept impact
  check), per frame.
- Frame timing: wall interval between successive end-of-`Update`
  stamps, so it includes render extract/render and any
  vsync/compositor wait.
- `render_est` = frame − physics (per frame, clamped at 0). It is a
  **residual, not a render measurement** — see interpretation.
- Force-loop numbers are derived, not timed: Yoshida-4 = 3 force
  evals/substep, each an all-pairs pass over the N bodies present
  (N = 254 for this system: 2 stars, 6 planets, 25 dwarfs, 8 comets,
  1 ship, 12 moons, 200 asteroids). Pair-eval rate =
  `substeps × 3 × N(N−1)/2`, divided by elapsed wall time.
- HUD FPS (H toggles the HUD, as before) is the rolling 60-frame
  average of the same frame intervals.

## Baseline results (debug build, 1280×720, vsync on — see below)

Verbatim `--bench` output, exit code 0:

```
stellar-demo --bench  (debug/dev profile unless built with --release; frame = Update CPU time, render = frame - physics residual)
warp       frames mean_ms   p95_ms   max_ms phys_mean  phys_p95 phys/substep render_est   substeps substeps/s pair_evals/s
1x            599  16.669   17.496   18.289    0.016     0.000      0.952     16.653         10        1.0     9.654e4
10x           599  16.669   17.814   18.627    0.138     0.820      0.826     16.531        100       10.0     9.654e5
force-loop estimate: 3 force evals/substep (Yoshida-4); pair evals use N at loop time.
```

Notes on reading this table:

- `phys_mean` / `phys_p95` are **per rendered frame**. At warp 1× a
  substep (1 s of sim time) runs only ~once per second, so ~59 of
  60 frames do no physics at all — hence p95 = 0.000 and a tiny mean.
  The meaningful physics figure is `phys/substep` (~0.83–0.95 ms).
  At warp 10×, ~1 frame in 6 carries a substep, so p95 (0.820 ms)
  approximates a substep-carrying frame.
- Substep counts are exactly as expected: 10 substeps in 10 s at
  warp 1×, 100 at warp 10× (SUBSTEP = 1 s, accumulator-driven).

## Budget comparison (PLAN-v0.2 §3)

ADR-0008 (perf budget & LOD) **does not exist yet** — `docs/adr/`
contains only 0001–0006 as of this baseline. The budgets below are
therefore the PLAN-v0.2 §3 numbers, pending ADR-0008.

| Phase | PLAN-v0.2 §3 Medium (p95) | This baseline | Verdict |
|---|---|---|---|
| Physics: substeps + force/contact | ≤ 2.0 ms at warp 1 (254 bodies) | 0.95 ms **per substep** (mean), debug build | **Passes** even in debug, on a per-substep reading. Per-frame p95 is not meaningful here (see above). |
| Render CPU (extract/sync/LOD/UI) | ≤ 1.5 ms | Not measured separately | Unmeasured — `render_est` below is dominated by vsync idle. |
| Render GPU | ≤ 11.0 ms | Not measured (no GPU timestamps) | Unmeasured. |
| Post (bloom + ACES) | ≤ 2.0 ms | Not measured | Unmeasured. |
| UI/HUD + misc | ≤ 0.6 ms | Not measured | Unmeasured. |
| Total frame | ≤ 16.6 ms (60 FPS) | mean 16.669 ms, p95 17.5–17.8 ms, max < 18.7 ms | **Vsync-limited, not budget-proving** (see below). |
| GPU memory | ≤ ~150 MB | Not measured | Unmeasured. |

## Interpretation / surprises

1. **The frame time is the vsync floor, not work.** Mean frame time
   is 16.669 ms at both warps — i.e. the compositor is presenting at
   60 Hz and the demo is waiting on vsync. The demo never sets
   `present_mode`, so Bevy's default (vsync on) applies, despite
   §3's "vsync off" protocol. Consequently `render_est` ≈ 16.5 ms is
   mostly idle wait, and the total-frame row says nothing about
   whether GPU work fits in 16.6 ms. A vsync-off run (Wave 2, with
   GPU timestamp queries or a vsync toggle) is required before any
   render/post budget claim. The good news buried in the max column:
   no frame exceeded 18.7 ms in 20 s, so nothing here is hitching
   hard enough to break vsync.
2. **Physics is cheap relative to the frame.** ~0.9 ms per substep
   in a debug build is 5.4% of a 16.6 ms frame *while a substep is
   running*, and 0.1% / 0.8% of frame time on average at warp 1× /
   10×. The force-loop share is far below the 25%-of-budget GPU
   trigger in PLAN-v0.2 §1, and pair-eval rates (9.7e4/s at warp 1×,
   9.7e5/s at warp 10×) are ~200× below the 2×10⁸/s trigger. The
   deferred GPU force kernel stays deferred on this evidence.
3. **Warp 10× costs almost nothing extra in frame terms** — it
   spreads 10 substeps/s over 60 fps, so physics p95 per frame
   (~0.82 ms) is still the single-substep cost, not an accumulation.
   Warp 100/1000 substep spikes are *not* covered by this baseline
   and remain unmeasured.
4. **Debug-build physics already passes the 2.0 ms figure** on a
   per-substep reading. Release numbers will be lower; re-measure
   with `--release` in Wave 2 before celebrating.

## Deviations from the §3 protocol (to fix in Wave 2)

- Debug build, not release.
- 1280×720 (demo default), not 1920×1080.
- Spawn scene (A) only; close-up planet (B) and binary+station (C)
  not run (C does not exist yet).
- Vsync on (present_mode unset), not off.
- No GPU timestamps: render/post/GPU-memory rows are unmeasured.
- Scenes run with the ship model and orbit prediction enabled, as
  in normal play — this is a play-like baseline, not a stripped one.

## Re-running

```sh
CARGO_TARGET_DIR=/tmp/stellar-target cargo check -p stellar-demo
CARGO_TARGET_DIR=/tmp/stellar-target cargo test -p stellar-demo
CARGO_TARGET_DIR=/tmp/stellar-target cargo build -p stellar-demo
/tmp/stellar-target/debug/stellar-demo --bench          # 2 s warm-up + 10 s @1x + 10 s @10x
# Release comparison (Wave 2):
CARGO_TARGET_DIR=/tmp/stellar-target cargo build --release -p stellar-demo
/tmp/stellar-target/release/stellar-demo --bench
```
