# Benchmarking

## Run `--bench`

Build the demo in release mode for meaningful performance numbers:

```sh
cargo build --release -p stellar-demo
./target/release/stellar-demo --bench
```

A run has a 2-second warm-up at warp 1x, followed by 10-second measured phases at warp 1x and warp 10x. Warm-up frames are discarded, one summary row is printed per measured phase, and the demo exits with status 0. Without `--bench`, normal play is unchanged.

For a shorter smoke run, override only the measured phase duration (the warm-up remains 2 seconds):

```sh
./target/release/stellar-demo --bench --bench-seconds 2
```

Use a graphical session (or a virtual display such as Xvfb); benchmarking still renders the demo.

## Read the frame-time breakdown

The table is produced by `crates/stellar-demo/src/perf_harness.rs`.

| Column | Meaning |
| --- | --- |
| `warp`, `frames` | Simulation warp and number of frames in the rolling measurement window. |
| `mean_ms`, `p95_ms`, `max_ms` | Wall time between successive end-of-`Update` frame records. This includes rendering and any vsync/compositor wait. `p95` is the nearest-rank 95th percentile; the window retains at most 1200 frames. |
| `phys_mean`, `phys_p95` | Time spent in the physics substep loop per rendered frame. At warp 1 many frames perform no substep, so these values can be near zero. |
| `phys/substep` | Total physics-loop time divided by total substeps. This is the useful physics comparison when warp changes the number of substeps per frame. |
| `render_est` | Mean of `frame_ms - physics_ms`, clamped to zero. It is a residual, not a render measurement: it includes other update work and vsync idle time, and does not separately measure GPU work. |
| `substeps`, `substeps/s` | Physics substep count and rate for the phase. |
| `pair_evals/s` | Derived all-pairs force work: 3 Yoshida-4 evaluations per substep times `N(N-1)/2`, using the body count at the loop. It is not timed separately. |

Frame time is not a CPU/GPU split and there are no GPU timestamp queries in this harness. A roughly 16.67 ms frame may indicate vsync limiting rather than actual render cost; use `max_ms` to look for hitches and do not treat `render_est` as a GPU budget result.

## Compare presets

The current demo does **not** implement a `--preset` command-line option. Its lighting defaults to `LightingQuality::Medium`; the `--bench <csv-path> --preset ...` syntax in ADR-0008 is a planned contract, not a working command.

When preset selection is added or changed in a build, compare Low, Medium, and High using the same release profile, hardware, resolution, scene, vsync/compositor state, and `--bench-seconds`. Save each result separately and compare matching warp rows: focus on `mean_ms`, `p95_ms`, `max_ms`, and `phys/substep`. Keep in mind that `render_est` cannot establish a preset's GPU cost.

## Use the CI bench workflow

`.github/workflows/bench.yml` runs on pushes to `main`, pull requests targeting `main`, and manual `workflow_dispatch` runs. On Ubuntu it installs Linux display dependencies, builds with:

```sh
cargo build --release -p stellar-demo
```

It then runs the benchmark under Xvfb with software rendering:

```sh
LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a -s "-screen 0 1280x720x24" \
  ./target/release/stellar-demo --bench 2>&1 | tee bench-results.txt
```

The workflow uses `pipefail` and uploads `bench-results.txt` as the `stellar-demo-bench` artifact, retained for 30 days, even when the job fails (missing files produce a warning). Open the run in GitHub Actions and download that artifact to inspect the table. CI uses software rendering and does not enforce performance thresholds, so use it for repeatable logs/regressions, not hardware-specific GPU budget claims.
