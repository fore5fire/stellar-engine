# Profiling methodology (native Vulkan: AMD 740M/780M + RTX 4070)

Status: research / measurement specification, **no engine code**. Audience:
implementer of the Wave 2 `PerfStats` + `--bench` harness and of any later
perf regression work.
Inputs: `docs/adr/0008-perf-budget-and-lod.md` (§1–§2: budgets, `--bench`
contract, 2 s warm-up / 10 s window, p95 gates), `docs/perf-v0.2.md`
(Wave 1 baseline), `docs/research/gpu-forces.md` §5 (GPU-force trigger
metrics), `crates/stellar-engine/src/perf.rs` (landed `PerfStats` API seam),
workspace `Cargo.toml` (Bevy **0.20.1**, `[profile.release]`:
`opt-level = 3`, thin LTO, `codegen-units = 1`, `strip = "symbols"`).

> **Hardware correction.** The brief says "AMD 740M". The machine that
> produced `docs/perf-v0.2.md` is a **Ryzen 7 7840U / Radeon 780M**
> (RADV PHOENIX, Mesa 26.3.1, Vulkan 1.4.363, niri/Wayland, 1280×720).
> Treat 780M numbers as 780M numbers; re-baseline on a real 740M before
> quoting ADR-0008's 740M budgets as pass/fail. The RTX 4070 is a
> *discrete-GPU cross-check* (High preset, Nsight), not a budget target:
> ADR-0008 budgets High only as "target ≤ 16.6 ms on RTX 4070-class".

## 0. The one fact everything else follows from

The Wave 1 baseline measured mean frame time **16.669 ms at both warp 1×
and warp 10×**, p95 17.5–17.8 ms, max < 18.7 ms — on a debug build at
1280×720. That is the **60 Hz vsync floor, not work**: the demo never set
`present_mode`, so Bevy's default (vsync on) applied, and every frame
waited for the compositor. The harness's `render_est` (frame − physics,
≈16.5 ms) was therefore ~100% idle wait, and the total-frame row proved
nothing about whether GPU work fits in 16.6 ms [local: `docs/perf-v0.2.md`].

Consequence: **no frame-time number is interpretable until vsync idle is
separated from real work.** Every protocol rule below exists to make that
separation possible and auditable.

## 1. Frame-time breakdown: what each number is, and how it is measured

Report five phases plus two accounting residuals. Never report a bare
"frame time" without saying which boundary it spans.

| Phase | Boundary | How measured | Trap |
|---|---|---|---|
| **Physics** | Wall time around the fixed-substep loop only | `Instant` around `step_physics` substep `while` loop (as in Wave 1); split force-loop (Yoshida-4 stages, 3 force evals/substep) from contact response | **Per-frame p95 is meaningless at warp 1** — a 1 s substep fires ~once per second, so ~59/60 frames record 0. Report **per-substep** mean/p95, substeps/frame, and `substep_cap_hit`. Warp > 1 changes the distribution, not just the mean. |
| **Render CPU** | Main-thread `Update` + render-thread extract/prepare/encode | `Instant` around schedule sets for main thread; for extract/prepare/encode use Bevy `RenderDiagnosticsPlugin` CPU times and/or Tracy spans (main-thread `Instant` cannot see the render thread) | A single `Instant` on the main thread silently excludes render-thread work and the present wait. |
| **GPU** | GPU execution time, per pass and total | `RenderDiagnosticsPlugin` GPU times (timestamp queries) — Vulkan/DX12 only (§2). Fallback: total − CPU delta, flagged as approximation | GPU time excludes CPU submission gaps when the GPU is idle; `GPU + CPU ≠ frame`. GPU clocks vary frame to frame — judge medians/MTPC, never a single frame. |
| **Post** | Bloom + ACES tonemap + HDR target | Diagnostic spans on the bloom/tonemap passes (via `RenderDiagnosticsPlugin`); fallback toggle-off delta (bloom off, shadows off), flagged | Toggle-off delta also removes the bloom *read* bandwidth and changes driver scheduling; it is a bound, not a measurement. |
| **UI** | HUD/UI CPU + UI pass GPU | `Instant` around `update_hud`; UI pass span in render diagnostics | Cheap on this engine; still measured because it is inside the budget (≤ 0.5–0.6 ms p95). |
| **Idle / vsync wait** (residual) | Present-to-present wall − work | Computed, never timed directly (§3) | This is the 16.6 ms floor. If it is not reported, a vsync-limited run looks like a budget pass. |
| **Frame (present-to-present)** | `Time<Real>` delta between frame boundaries | `FrameTimeDiagnosticsPlugin` (`frame_time`/`fps`/`frame_count`) or `PerfStats` window; p50/p95/max/1%-low, **never mean as a gate** | `Time<Real>` delta includes the vsync wait by construction. It is the contract number only when vsync is off. |

ADR-0008 §2 budgets (p95, warp 1, 254 bodies, vsync off, release):
physics ≤ 2.0 ms; render CPU ≤ 1.5 ms (Medium) / 1.0 ms (Low); render GPU
≤ 11.0 / 4.5 ms; post ≤ 2.0 / 1.5 ms; UI ≤ 0.6 / 0.5 ms; **total ≤ 16.6 ms
(Medium) / ≤ 8.3 ms (Low)**. Phase budgets are per-phase gates, not just
the total: a total pass bought by a phase regression is a fail (§5).

## 2. Bevy 0.20 diagnostics — what exists, what does not

Verified against the Bevy 0.20.1 source, not memory:

- **`FrameTimeDiagnosticsPlugin`** (`bevy_diagnostic`): registers
  `fps`, `frame_time`, `frame_count`; samples `Time<Real>` delta in
  `Update` with an EMA over a configurable history (default
  `DEFAULT_MAX_HISTORY_LENGTH = 120`). Useful as a live HUD/log source
  (`LogDiagnosticsPlugin`), **not** as the bench source of truth: it is
  EMA-smoothed and present-to-present, so it inherits the vsync floor and
  hides hitches. The bench must keep raw per-frame samples (as
  `PerfStats` does) and compute nearest-rank p50/p95 itself. [1][2]
- **`SystemTimeDiagnosticsPlugin` does not exist in 0.20.1.**
  `bevy_diagnostic` ships only `FrameTimeDiagnosticsPlugin`,
  `EntityCountDiagnosticsPlugin`, `SystemInformationDiagnosticsPlugin`
  (feature `sysinfo_plugin`: coarse `cpu_usage`/`mem_usage`, polled off
  the frame path), and `LogDiagnosticsPlugin`. [3] Per-system timing in
  0.20 comes from **tracing spans** (`info_span!` in `bevy::prelude::*` /
  `bevy::log::*`; Bevy instruments its own systems) plus the `trace`
  feature — not from a diagnostics plugin. Do not plan a
  `SystemTimeDiagnostics` integration; it would be a vendored re-creation.
  [4]
- **`RenderDiagnosticsPlugin`** (`bevy_render::diagnostic`): per-pass
  **CPU and GPU** elapsed time plus pipeline statistics (primitives,
  shader invocations). Access via `DiagnosticsStore`, `LogDiagnosticsPlugin`,
  or Tracy. Custom passes opt in via
  `RenderContext::diagnostic_recorder()` → `time_span` / `pass_span`
  (no-op when the plugin is absent, so no `#[cfg]` needed at call sites).
  **Critical wiring fact:** `RenderPlugin` only adds
  `RenderDiagnosticsPlugin` under `#[cfg(feature = "tracing-tracy")]` —
  i.e. it arrives with `bevy/trace_tracy`, not with `DefaultPlugins`. A
  bench build without `trace_tracy` gets **no** GPU timestamps at all.
  [5][6]
- **GPU timestamps are Vulkan/DX12 only.** On Metal/WebGPU/WebGL2 the
  plugin records CPU time only. This engine's native Vulkan (RADV /
  NVIDIA) path is covered; the WebGL2 target never will be — Web numbers
  are a smoke test, never compared to the native table (ADR-0008 §1.3).
  The recorder uses a 256-entry timestamp query set per frame
  (`MAX_TIMESTAMP_QUERIES`), resolves through a staging buffer, and
  syncs into `DiagnosticsStore` in `PreUpdate`. [5][6]

### GPU timestamp query rules (wgpu / Vulkan)

1. **Request, don't assume.** Enable `Features::TIMESTAMP_QUERY`
   (and `TIMESTAMP_QUERY_INSIDE_ENCODERS` / `…_INSIDE_PASSES` if pass
   boundaries are needed) via `WgpuSettings.features`, then **assert and
   log `RenderDevice::features()` at startup**. If the feature is absent,
   the bench header must say `gpu_timing=unavailable` and fall back to
   total-minus-CPU with the approximation flagged. [7][8]
2. **Results are ≥ 1 frame late.** Readback goes through
   `resolveQuerySet` → mappable staging buffer → `mapAsync`; a frame's
   results are only ready frames later. Use a ring of ≥ 3 independent
   query sets / staging buffers, poll (never block) the map, attribute
   results by **frame index**, and mark a frame untimed if its map has
   not landed — never interpret a missing result as zero duration. [9][10]
3. **GPU timestamps are device-domain only.** wgpu exposes no CPU↔GPU
   calibrated-timestamp correlation. Differences *within* a frame are
   valid; absolute GPU values must never be correlated with CPU
   `Instant`s. (RADV implements Vulkan timestamp queries; its history
   includes availability-bit fixes — treat a `0xFFFFFFFF`/unavailable
   query as missing, not as a huge duration.) [11][12]
4. **Clock variance.** Dynamic GPU clocks make single-frame GPU times
   noisy. Report median/MTPC over the window; lock clocks where the
   platform allows (RTX: `nvidia-smi -lgc`; integrated 740M/780M: usually
   not lockable — record clocks/temps instead, §4). [4]

## 3. Separating vsync idle from real work

Protocol: run every budget measurement with **vsync off** and *prove* it.

1. **Set it explicitly.** `Window` → `present_mode: PresentMode::AutoNoVsync`
   (ADR-0008 §1.2). `AutoNoVsync` is a *request*; the resolved swapchain
   mode is platform/driver dependent. Log the requested mode in the CSV
   header and treat the run as non-comparable if vsync cannot be
   disabled on the platform.
2. **Verify empirically, don't trust the enum.** A vsync-off run whose
   p50 frame time sits at the refresh period (16.6 ms at 60 Hz, 8.3 ms
   at 120 Hz) with a tight p95−p50 spread is vsync-limited regardless of
   what was requested — the compositor or a FIFO fallback is capping
   presentation. Re-run with a different mode (`Immediate`/`Mailbox`,
   which panic/fall back if unsupported) or a headless capture before
   believing any phase attribution. Wave 1 is the cautionary example:
   mean 16.669 ms at *both* warps, `render_est` ≈ 16.5 ms of pure idle.
3. **Account for idle explicitly.** Idle = present-to-present wall −
   max(main-thread busy chain, GPU busy chain) over the window. With
   vsync on, idle ≈ the floor and the frame time says nothing about
   work; with vsync off and a healthy run, idle should be small and the
   p95 of the *work* phases should predict the p95 of the total. If the
   total p95 exceeds the sum of phase p95s by a lot, something unmeasured
   (upload, `prepare_windows` stall, swapchain acquire) is eating the
   frame — go to Tracy, not to the CSV.
4. **Never gate on a vsync-on run.** A vsync-on run is diagnostic only
   ("does it hitch past the refresh period?": no frame > 33 ms at warp 1
   is a real signal). Budget pass/fail requires vsync off, recorded.

## 4. Measurement protocol (normative for every number in `docs/perf-v0.2.md`)

From ADR-0008 §1.2–1.3, made operational:

- **Build:** `--release` only (`opt-level = 3`, thin LTO,
  `codegen-units = 1`). Record commit hash, profile, `CARGO_TARGET_DIR`,
  and whether the build used the global `sccache` wrapper. Debug builds
  (`opt-level = 1`, `incremental = false`) are for iteration only —
  Wave 1's debug physics passing 2.0 ms/substep proves nothing about
  render/post/GPU phases. For Tracy/flamegraph builds use a *separate*
  profiling build with debug symbols (workspace `release` sets
  `strip = "symbols"`, which kills flamegraphs and Tracy system names);
  never gate on it — it is not bit-identical to the shipping release.
  Note `bevy/trace_tracy` also enables Bevy's `debug` feature
  (`trace_tracy = ["trace", "bevy_internal/trace_tracy", "debug"]`), so
  Tracy builds differ from plain `--release` by more than symbols.
- **Environment header (every run):** adapter name, backend (Vulkan),
  driver (Mesa/RADV version or NVIDIA driver), GPU + CPU model,
  resolution forced to **1920×1080**, compositor (niri) and refresh
  rate, scene, preset, warp, requested *and* empirically verified
  present mode, GPU-force trigger metrics (§5). Record CPU/GPU clocks
  and temperatures before and after the window.
- **Run shape:** **2 s warm-up** (asset load, shader/pipeline compile,
  origin settle — frames discarded, stats reset), then **10 s
  measurement window** (600 frames at 60 FPS; `WINDOW_FRAMES = 600`),
  no scene or warp changes mid-run. Scenes A (spawn/parking orbit), B
  (close-up planet), C (binary + station); warps **1 (budget)** plus
  10/100/1000 (informational, reported separately, never mixed into the
  warp-1 table). Warp 1000 may run up to 8000 substeps/frame — record
  `substep_cap_hit`; the 60 FPS budget does not apply there.
- **Repetition:** every configuration **at least twice**; if p95 differs
  by > 5%, run a third time and report the **worse** p95. Report p50,
  p95, max, 1%-low per phase and total. Averages are never the gate.
- **Thermal discipline (integrated 740M/780M especially):** the 7840U
  shares a power/thermal envelope between CPU and iGPU, so back-to-back
  runs drift. Run pairs consecutively from a settled state, record
  temps, and if the second run's p95 degrades > 5% *and* temperatures
  rose, report both and flag the run as thermally confounded rather
  than silently picking the better one. Bevy's own profiling guidance
  warns against benchmarking on thermally throttling laptops for the
  same reason. [4] On the RTX 4070, lock clocks (`nvidia-smi -lgc`) for
  the cross-check run and record the lock.
- **sccache trap:** the global `rustc-wrapper` (see `~/.cargo/config.toml`)
  makes *build* timings meaningless unless `RUSTC_WRAPPER=""` and
  `cargo clean` are used — but it does not affect runtime numbers once
  built. Do not confuse a warm build cache with a warm runtime: shader
  and pipeline compilation happen at first frame, which is exactly what
  the 2 s warm-up discards. Record pipeline-cache state (cold vs warm)
  in the header; a cold-cache first run is a warm-up run, not data.
- **Physics isolation:** headless physics check (`--bench-physics` /
  `#[ignore]` bench) reports per-substep ms and pair-evals/s for the
  real 254-body system. CI does not gate absolute ms on shared runners
  (ADR-0008 §1.2); the 740M/780M release checklist gates on hardware.
- **WebGL2:** 1280×720, Medium-capped smoke test only (scenes A/B/C
  render, no shader errors, target p95 ≤ 33 ms else default to Low).
  No GPU timestamps exist there; no native comparison.

## 5. Regression gates

### CI (shared runners, no GPU): gate on invariants, not milliseconds

| Gate | Why it is hardware-independent |
|---|---|
| `PerfStats` percentile unit tests (nearest-rank/linear rule, zero-substep/paused frames, single-sample window, `reset()`) | Pure arithmetic. |
| Physics determinism + `lod_does_not_change_physics` / `perf_does_not_change_simulation` (bitwise-identical with instrumentation on/off) | Catches instrumentation feeding back into simulation. |
| Headless physics bench: pair-evals/s and substeps/frame for the 254-body system vs. the count-derived expectation (`substeps × 3 × N(N−1)/2`) | Count-based; absolute ms deliberately **not** gated on shared runners. |
| GPU-force trigger metrics computed every frame and present in bench output (force-loop share, pair-evals/s, N; triggers: share > 25% of budget, > 2×10⁸ evals/s, or N ≥ 5000 sustained 10 s) | Data for the v0.3 decision; a missing metric is a fail. |

### Hardware checklist (780M now, 740M when available, RTX 4070 cross-check)

- Medium p95 ≤ 16.6 ms, Low p95 ≤ 8.3 ms at 1920×1080, warp 1,
  vsync off, release; **all** ADR-0008 §2 phase budgets, not just the
  total; no regular > 33 ms hitch at warp 1.
- **> 10% regression in any phase vs. the recorded baseline blocks
  sign-off** unless documented in `docs/perf-v0.2.md` (ADR-0008 §1.3).
  Baseline-first: re-run identical scenes A/B/C per optimisation wave
  and record per-phase deltas.
- Tracy capture (`--features bevy/trace_tracy`) compared before/after
  for CPU attribution; vendor tools (Nsight Graphics on RTX 4070,
  Radeon GPU Profiler on AMD) only when a GPU phase exceeds budget —
  RenderDoc is a capture/debug tool, not a profiler. [4]

## 6. Tracy integration options for Bevy 0.20

Bevy has no separate `bevy_tracy` crate; Tracy is a **Bevy feature
flag**, and the `trace` feature is the prerequisite. [4][6]

1. **Live GUI (interactive investigation).** `cargo run --release
   --features bevy/trace_tracy` (add `bevy/trace_tracy_memory` for
   allocation tracking, at higher overhead; add `bevy/debug` for
   Bevy's own system names). Start `tracy-profiler` first and let it
   wait on `connect`. Use Statistics/MTPC and span distributions, not
   individual frames — GPU clocks make single-frame GPU times vary.
   The `RenderQueue` row shows coarse GPU spans; Bevy does not
   auto-generate GPU spans for custom passes — use
   `RenderDiagnosticsPlugin` spans for those. [4]
2. **Headless capture (reproducible, lower overhead — preferred for
   gates).** `tracy-capture -o capture.tracy` waits, then run the app
   with `trace_tracy`; open/compare `.tracy` files offline. Running the
   live GUI competes for the same GPU/CPU and distorts the measurement,
   which matters on an integrated 740M/780M. [4]
3. **Version discipline.** Tracy server/client versions must match the
   `tracy-client` Bevy pins (check with `cargo tree --features
   bevy/trace_tracy | grep tracy`, cross-reference the rust_tracy_client
   version-support table). A mismatched server silently drops data.
   Bevy 0.20.1 bumped `tracy-client` to 0.18.3 for exactly this reason.
   [4][13]
4. **Alternatives when Tracy is not enough.** `trace_chrome` →
   `ui.perfetto.dev` for a one-shot CPU trace; `cargo-flamegraph`
   (needs a debug-symbols release build, `RUSTFLAGS='-C
   force-frame-pointers=y'`) for function-level hotspots; `perf` on
   Linux for kernel/driver attribution. All of these are
   attribution tools, not budget gates. [4]
5. **Overhead honesty.** Tracy is low-overhead but not zero, and
   `trace_tracy` pulls in the `debug` feature. Use Tracy to *find* the
   hotspot, then confirm the fix with a plain `--release --bench` run
   (no Tracy) against the ADR-0008 gates.

## 7. Traps checklist (pre-flight, every run)

- [ ] `--release`, not debug; commit + profile in the CSV header.
- [ ] Vsync **off** and empirically verified (p50 not pinned to the
      refresh period); header records the resolved mode.
- [ ] 2 s warm-up discarded; pipeline-cache state recorded.
- [ ] 1920×1080 forced (or refusal recorded); compositor + refresh rate
      recorded.
- [ ] Physics reported **per substep**, not per frame; `substep_cap_hit`
      recorded; warps reported separately.
- [ ] GPU timings present (`RenderDevice::features()` logged) or the
      approximation flagged — never a silent total-minus-CPU.
- [ ] Timestamp results attributed by frame index; missing = untimed,
      never zero.
- [ ] Run twice (worse p95 if > 5% apart); temps/clocks recorded;
      thermal drift flagged, not cherry-picked.
- [ ] `sccache` irrelevant to runtime numbers; build-time claims need
      `RUSTC_WRAPPER=""` + `cargo clean`.
- [ ] 780M numbers labelled 780M, not quoted as 740M budget evidence.

## References

1. Bevy 0.20.1, `crates/bevy_diagnostic/src/frame_time_diagnostics_plugin.rs`
   — `FrameTimeDiagnosticsPlugin`: `fps`/`frame_time`/`frame_count`
   from `Time<Real>` delta, EMA history. https://docs.rs/bevy_diagnostic/0.20.1/bevy_diagnostic/struct.FrameTimeDiagnosticsPlugin.html
2. Bevy 0.20.1, `crates/bevy_diagnostic/src/diagnostic.rs` —
   `DEFAULT_MAX_HISTORY_LENGTH = 120`, EMA smoothing, history API.
   https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_diagnostic/src/diagnostic.rs
3. Bevy 0.20.1, `crates/bevy_diagnostic/src/lib.rs` — crate module
   list: no `SystemTimeDiagnosticsPlugin` (FrameTime, EntityCount,
   SystemInformation, Log only).
   https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_diagnostic/src/lib.rs
4. Bevy `docs/profiling.md` (v0.20.1) — tracing spans, Tracy quickstart
   and headless `tracy-capture`, `RenderQueue`, GPU-clock variance,
   vendor tools, compile-time traps (sccache, thermal throttling).
   https://github.com/bevyengine/bevy/blob/v0.20.1/docs/profiling.md
5. Bevy 0.20.1, `crates/bevy_render/src/diagnostic/mod.rs` —
   `RenderDiagnosticsPlugin`, `RecordDiagnostics` (`time_span` /
   `pass_span`), "Timestamp queries and pipeline statistics are
   currently supported only on Vulkan and DX12".
   https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/diagnostic/mod.rs
6. Bevy 0.20.1, `crates/bevy_render/src/lib.rs` — `RenderDiagnosticsPlugin`
   added only under `#[cfg(feature = "tracing-tracy")]`; `Cargo.toml`
   feature definitions: `trace_tracy = ["trace", "bevy_internal/trace_tracy", "debug"]`.
   https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/lib.rs
7. wgpu `Features::TIMESTAMP_QUERY` / `TIMESTAMP_QUERY_INSIDE_ENCODERS`
   (Vulkan/DX12/Metal/OpenGL timer query), `WgpuSettings.features`.
   https://docs.rs/bevy_render/0.20.1/bevy_render/settings/struct.WgpuSettings.html
8. Bevy 0.20.1, `crates/bevy_render/src/diagnostic/internal.rs` —
   `MAX_TIMESTAMP_QUERIES = 256`, query-set/resolve/staging-buffer
   design, `sync_diagnostics` into `DiagnosticsStore`.
   https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_render/src/diagnostic/internal.rs
9. WebGPU timestamp-query readback: resolve → staging buffer →
   `mapAsync`; results arrive frames after submission; ring-buffer
   design. https://webgpufundamentals.org/webgpu/lessons/webgpu-timing.html
10. wgpu timestamp-query example (pass/encoder writes, delayed
    readback). https://wgpu.rs/doc/wgpu_examples/timestamp_queries/index.html
11. Vulkan spec, "Timestamp Queries" — device-domain monotonic
    timestamps, query availability semantics.
    https://docs.vulkan.org/spec/latest/chapters/queries.html
12. Mesa RADV timestamp-query availability fix (2019) — unavailable
    queries must not be read as durations.
    https://lists.freedesktop.org/archives/mesa-dev/2019-May/219456.html
13. Bevy PR #22110, "Bump tracy-client version" (0.18.3, merged for
    0.20.x) — server/client version matching requirement.
    https://github.com/bevyengine/bevy/pull/22110
14. Bevy 0.20.1, `crates/bevy_window` — `PresentMode`:
    `AutoVsync` / `AutoNoVsync` / `Fifo` / `Immediate` / `Mailbox`.
    https://docs.rs/bevy_window/latest/bevy_window/enum.PresentMode.html
