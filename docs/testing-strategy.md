# Testing Strategy

This document describes the testing and verification workflows that are
present in the repository, including their current coverage gaps. Commands
are run from the repository root. For local builds, follow the project build
discipline and set `CARGO_TARGET_DIR=/tmp/stellar-target` (or use the scripts,
which default to it).

## 1. Test layers and entry points

| Layer | Location | What it covers | Local command |
|---|---|---|---|
| Physics unit tests | `crates/stellar-physics/src/**` | Integrators, forces, collision/CCD, contacts, attachments, attitude, PN, Roche, world and cache behaviour | `cargo test -p stellar-physics` |
| Physics public-API integration tests | `crates/stellar-physics/tests/**` | Longer scenarios and edge cases using only the public `stellar_physics` API | Included in `cargo test -p stellar-physics` |
| Engine headless tests | `crates/stellar-engine/src/**` | Snapshot/save codec, docking, rendering logic, lighting, LOD, frames and other pure/headless Bevy tests | `cargo test -p stellar-engine` |
| Scripting tests | `crates/stellar-scripting/src/**`, `tests/hot_reload.rs` | Rhai bindings, deterministic state, reload/error handling and the asset-watcher path | `cargo test -p stellar-scripting` |
| Server and network tests | `crates/stellar-server/src/**`, `crates/stellar-net/src/**` | Fixed-step server/input-log replay and protocol/quantization round trips | `cargo test -p stellar-server`; `cargo test -p stellar-net` |
| Demo tests | `crates/stellar-demo/src/**`, including `asset_tests.rs` | Demo logic, save slots, system generation and headless glTF loading | `cargo test -p stellar-demo` |
| Whole workspace | All workspace crates | The broader local gate; this is broader than the current CI test jobs | `cargo test --workspace` |

“Headless” means no window or GPU is required to execute these tests. It does
not mean that Bevy-dependent crates are free of compile-time system-library
requirements. The demo's glTF tests use `MinimalPlugins`, `AssetPlugin` and
`GltfPlugin`; engine render-logic tests generally use `MinimalPlugins` and
pure helpers rather than `DefaultPlugins`.

## 2. Headless physics and integration coverage

`stellar-physics` is the Bevy-free, f64 physics kernel. Its colocated unit
tests cover both integrators, cached versus uncached stepping, swept-sphere
collision detection, contact resolution, docking/attachments, attitude, 1PN
kicks, Roche/Hill calculations and world invariants. The integration-test
files exercise the public API rather than only private implementation details:

- `tests/extremes.rs`: speed-invariant time of impact, frame invariance,
  grazing collisions, curved-gravity approaches and extreme orbits.
- `tests/hill.rs`: long-running multi-body/orbit stability and Hill-sphere
  behaviour.
- `tests/softening.rs`: softening sensitivity, close encounters and analytic
  softened-force behaviour.
- `tests/attachment_soak.rs`: docked-child invariants over 1,000 substeps and
  ten orbits, undock/recapture, energy bounds and capture-speed boundaries.
- `tests/replay.rs`: a 1,000-step recorded resolved-thrust log replayed
  bitwise from a fresh world, plus a check that changing the `dt` sequence
  changes the trajectory.

The engine also has headless tests for plugin/resource behaviour and rendering
math. `stellar-scripting/tests/hot_reload.rs` additionally exercises a real
Bevy app with `MinimalPlugins` and `AssetPlugin`, including file-watcher reload
and recovery after a broken edit. Demo `asset_tests.rs` verifies that vendored
glTF assets load through the real asset reader without rendering.

There is no general browser or full-gameplay integration-test harness in CI.
The demo has many unit tests and headless asset tests, but the current CI job
only runs `cargo check -p stellar-demo`; it does not run the demo test binary.
The current demo CLI supports `--screenshot PATH` and the benchmark flags, not
the `--scenario` interface mentioned in some older planning documents.

## 3. Snapshots, replay and determinism

### Engine snapshots and demo saves

`crates/stellar-engine/src/snapshot.rs` implements a versioned JSON envelope
(`format = "stellar-snapshot"`, currently version 1) containing the physics
world, `StepConfig`, accumulator/warp/pause state and named game sections.
The workspace enables `serde_json` with `float_roundtrip`. Capture rejects
non-finite physics/sim values and unconsumed `external_accel`; saves use a
temporary file, flush/sync and rename. The `AccelCache` is deliberately not
serialized and is recomputed after loading.

The snapshot tests in that module cover, among other cases:

- bitwise JSON round trips, including an f64 edge-value corpus (`-0.0`,
  subnormals and extreme values);
- stable body IDs and `next_id` allocation;
- accumulator, warp and paused-state restoration;
- presentation-only `FrameOrigin` behaviour;
- malformed/corrupt files, wrong formats, unsupported versions and section
  version handling;
- atomic-write failure behaviour and non-boundary/non-finite capture
  rejection.

`replay_determinism` saves a world, loads it into a fresh world, and steps
both for 1,000 fixed substeps, comparing authoritative state bitwise. The
physics test `cached_step_matches_uncached_bitwise` separately proves that a
warm cache and a cold recomputation produce the same result for both
integrators. Demo `save.rs` tests cover save/load of world, simulation and
ship-control sections, corrupt/missing saves, slot rotation and failed-save
behaviour. F5/F9 use the demo `SaveManager` around this codec.

### Server replay

`stellar-server` is a transport-free, fixed-step server skeleton. Its
`SubstepRecord` input log records the actual `dt` and applied (filtered and
clamped) ship inputs. `Server::replay` rebuilds a fresh server from the same
seed and configuration and re-ticks that log. `replay_determinism_100_ticks`
checks bitwise world state, identical input logs, JSON snapshot output and
energy after scripted thrust; another test checks replay after input
filtering. Its `snapshot_json` is a raw physics-state serialization, not the
versioned engine envelope and not a quantized wire snapshot.

### Network snapshots are different

`stellar-net` tests cover stream/datagram round trips, version and malformed
input errors, quantized keyframe/delta error bounds and the pessimistic
254-body budget. Quantized network keyframes/deltas are render/replication
data; they are not authoritative save files and must not be fed back as a
replacement for the f64 simulation state.

### Determinism scope and limits

The implemented bitwise contract is for the same binary and CPU target, a
fixed `dt`, the same ordered initial state/configuration and the same applied
input sequence. It is not a cross-architecture, cross-compiler or cross-GPU
render guarantee. In particular:

- The engine's `replay_determinism` test is a save/load continuation test,
  not a recorded-input replay runner for the live demo. The physics
  `tests/replay.rs` covers kernel-level recorded thrust, but the demo's
  wall-clock accumulator and per-frame input sampling must not be treated as
  frame-rate-independent replay.
- Server replay is an actual input-log replay, but its tests are in-process;
  there is no separate-process replay or frame-rate-invariance test in the
  current suite.
- The snapshot test module explicitly notes a remaining non-empty
  `AttachmentState` JSON serialization gap. The current docked-pair test
  checks pose/state continuation, while the attachment/contact round-trip
  test uses empty state; do not infer full non-empty attachment replay
  coverage from those tests alone.
- Research documents describing future replay logs, state hashes or
  frame-rate tests are design material, not evidence that those runners
  exist.

## 4. Screenshot and vision verification

The demo captures one frame after approximately three seconds with
`stellar-demo --screenshot PATH`, waits for the asynchronous capture, and then
exits. `scripts/verify.sh [N]` is the repeatable harness:

1. Build `stellar-demo` with `CARGO_TARGET_DIR` defaulting to
   `/tmp/stellar-target`.
2. Run the binary under `timeout 180` with `--screenshot`.
3. Write `docs/screenshot-N.png` (with no argument, choose the next numeric
   capture number).
4. Require the file to exist, have PNG magic bytes and be larger than 50 KiB.

`scripts/screenshot.sh` is now a thin wrapper around `verify.sh`; it is not a
stub. The script's checks prove only that a plausible PNG was produced. They
do **not** prove that the scene is correct.

For a visual feature or milestone, the workflow is:

1. Run the relevant headless tests first.
2. Run `scripts/verify.sh N` (or omit `N` for the next number) and retain the
   reported capture path.
3. Send the actual PNG to a vision-enabled advisor, normally the deepseek
   verification advisor described in `MASTER_PROMPT.md`. The advisor must
   inspect the image, not just its filename or size.
4. Record the commit/scope, expected visual checklist, observations, verdict
   and anything the image cannot establish in `docs/verification-N.md` (or a
   descriptive verification record). Existing `docs/verification-*.md` files
   show the expected evidence style.
5. Keep the PNG and its verification record together. `docs/ignore-policy.md`
   deliberately tracks `docs/screenshot-*.png` as verification evidence.

A text-only model cannot perform this step. `STOPPING_POINT.md` records past
advisor availability failures and an unverified wave-2 capture, so an
unavailable advisor means “visually unverified,” not an automatic pass. There
is no automated golden-pixel or vision-verification job in CI.

## 5. CI matrix and what it actually enforces

`.github/workflows/ci.yml` runs on pushes to `main` and pull requests to
`main`:

| Job | Current checks |
|---|---|
| `test` (Ubuntu) | `cargo fmt --all --check`; clippy with `-D warnings` for physics and engine all targets; `cargo test -p stellar-physics`; `cargo test -p stellar-engine`; `cargo check -p stellar-demo` |
| `web-check` (Ubuntu) | `cargo check -p stellar-demo --target wasm32-unknown-unknown` |
| `check-matrix` | `fail-fast: false`; Windows `x86_64-pc-windows-msvc` and macOS `aarch64-apple-darwin` compile checks for demo, physics and engine |
| `demo-clippy` | Demo clippy without `-D warnings`, with `continue-on-error: true` |

The Windows/macOS jobs are compile checks, not test runs. The CI configuration
does not run tests for `stellar-scripting`, `stellar-server`, `stellar-net` or
`stellar-demo`, and it does not run screenshots or vision review. Use
`cargo test --workspace` locally for the broader gate, and add an explicit CI
step if a new feature's tests need to block merges.

## 6. Release gates

`docs/releases.md` defines the documented release procedure: verify locally
with engine tests and a clean demo build, complete the requirements/status
checklist only after features are built and tested, tag a `vX.Y.Z` release,
and smoke-test the web artifact before announcing. Its policy says a release
requires physics tests to pass and the demo to build for Linux, Windows,
macOS and WebAssembly.

The actual `.github/workflows/release.yml` is triggered by a `v*` tag (or
manual dispatch). It builds and packages:

- Linux x86_64, Windows x86_64 and macOS arm64 native demo artifacts;
- a WASM web bundle using `wasm-bindgen` 0.2.132.

The `publish` job waits for `build-native` and `build-web`, then creates the
GitHub release. The release workflow does **not** contain test, clippy,
format, screenshot or vision jobs. Thus a tag build is an artifact-build gate,
not a substitute for the local tests and visual acceptance above.

For local web verification, `scripts/test-web.sh` builds a debug WASM demo,
runs `wasm-bindgen`, serves the result with Python and checks that the HTML
and WASM URLs return HTTP 200 with the expected content types and non-empty
responses. It requires the WASM Rust target, `wasm-bindgen`, `python3` and
`curl`; it does not execute a browser or verify rendering. The release
documentation separately asks for a smoke test of the extracted release web
artifact before announcement.

## 7. Adding tests for a new feature

1. **Define the acceptance criterion and layer.** Put physics invariants and
   edge cases in `stellar-physics`; put engine plugin/render logic in
   `stellar-engine`; keep game-specific behaviour in `stellar-demo` or
   `stellar-scripting` as appropriate.
2. **Use deterministic headless fixtures.** Use fixed `dt`, ordered body
   collections, explicit seeds and no wall-clock-dependent assertions. Test
   both normal behaviour and the regression/edge case that motivated the
   feature. Public-API integration tests belong in the owning crate's
   `tests/` directory.
3. **Cover state persistence when the feature has authoritative state.** Add
   the appropriate serde default or schema migration, a real JSON round-trip
   test, and a fixed-input continuation/replay test. Include non-empty contact,
   attachment or game-section state rather than testing only empty defaults.
   Keep render-only camera, frame-origin, LOD and GPU state out of the
   authoritative comparison.
4. **Add the integration path that the feature actually uses.** For engine
   plugins use headless Bevy apps; for scripts use the registry/plugin and
   asset-watcher tests; for server/network changes test the applied input log
   and wire codec separately from authoritative snapshots.
5. **Verify visible changes visually.** Capture with `scripts/verify.sh`, have
   a vision-capable advisor inspect the PNG, and write the verification
   record. A successful build or PNG size check is not visual acceptance.
6. **Run the complete relevant gate.** Run the owning crate tests and
   `cargo test --workspace`; run the CI commands as well. If the new tests are
   in a crate not covered by CI, run them locally or add an explicit CI gate.
   Before release, also satisfy the documented native/WASM build and web smoke
   checks and obtain visual verification for visual changes.

## Quick reference

```sh
export CARGO_TARGET_DIR=/tmp/stellar-target

# Current CI-equivalent local checks
cargo fmt --all --check
cargo clippy -p stellar-physics --all-targets -- -D warnings
cargo test -p stellar-physics
cargo clippy -p stellar-engine --all-targets -- -D warnings
cargo test -p stellar-engine
cargo check -p stellar-demo

# Broader local coverage (not all of this is run by CI)
cargo test --workspace

# Optional local integration/smoke checks
scripts/test-web.sh
scripts/verify.sh N       # visual changes; requires a display/GPU and advisor review
```
