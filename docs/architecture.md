# Stellar Engine — Architecture Overview

Read this first. It is the single-page map of how the code is organised,
what must never change shape, and where a new feature goes. Deeper
rationale lives in `docs/adr/` (only ADR-0001 is Accepted; ADR-0002–0008
are Proposed contracts, some already implemented, some v0.2 plans) and
`docs/research/`. `PLAN.md` is the living roadmap; this file is the
structure.

## Crate diagram

```mermaid
flowchart LR
    subgraph demo["crates/stellar-demo (binary)"]
        D["main.rs: App, input, flight,<br/>warp, camera, HUD, screenshots<br/>system.rs: pocket-system builder<br/>perf_harness.rs: --bench / PerfStats"]
    end
    subgraph engine["crates/stellar-engine (library)"]
        R["render/: BodyRenderPlugin,<br/>FrameOrigin, LightingPlugin,<br/>StarfieldPlugin"]
        RE["lib.rs: re-exports stellar-physics<br/>as stellar_engine::physics"]
    end
    subgraph physics["crates/stellar-physics (library, Bevy-free)"]
        P["Body / PhysicsWorld / Yoshida-4<br/>integrator / O(N²) gravity<br/>swept collision"]
    end
    D -->|"stellar-engine only<br/>(via stellar_engine::physics)"| RE
    D -->|"plugins + PhysicsState"| R
    RE --> P
    R -->|"adapts f64 state only"| P
```

Three crates (ADR-0001, Accepted — `PLAN.md`'s two-crate wording is
stale). The demo depends on the engine only; the engine depends on the
physics kernel; the kernel depends on nothing but `glam`, `serde`, and
`thiserror`. Cargo enforces every arrow above.

### Data flow (per frame)

1. **Input → attitude.** `handle_input` (demo) reads mouse/keys into the
   `ShipControl` resource (kinematic `Quat` attitude, warp, pause).
2. **Attitude → thrust.** For each fixed 1.0 s substep, `apply_thrust`
   rotates the pressed axes by `ShipControl::orientation` and writes
   `Body::external_accel` (WASD/RF + Shift boost, `THRUST = 3000 m/s²`).
3. **Thrust → integration.** `PhysicsState::world.step(1.0, &StepConfig)`
   runs Yoshida-4 (3 force evals/step, cached) over all bodies;
   `external_accel` is added in every kick and zeroed after the full
   step. Warp/pause only change how many substeps accumulate per frame.
4. **Collision check.** After each substep, `respawn_on_impact` calls
   `earliest_impact(world, ship, SUBSTEP)` — a swept prediction from the
   post-step state (see invariant 3).
5. **f64 → f32 presentation.** `recenter_on_ship` calls
   `FrameOrigin::maybe_recenter_around(ship.position)`; then
   `sync_body_transforms` writes each visual's `Transform` via
   `FrameOrigin::to_local`. Camera and predicted-orbit markers use the
   same conversion. Render systems never write back into `PhysicsWorld`.

## The 5 hard invariants

1. **SI, f64 physics.** All state is metres/kg/seconds in `f64`
   (`Vec3d = glam::DVec3`). *Enforced by:* `stellar-physics` having no
   Bevy dependency (Cargo), all math in `body.rs`/`force.rs`/
   `integrator.rs`/`world.rs`/`collision.rs`, and the single f64→f32
   boundary `FrameOrigin::to_local`. ADR-0002 (Proposed).
2. **No speed limit.** No clamp, drag, or terminal velocity anywhere;
   `C` is used only to display speed as a fraction of c in the HUD.
   Ship motion is pure Newtonian acceleration. *Enforced by:* the
   integrator adding `external_accel` + gravity with no cap, and
   collision tests at 0.9c (`head_on_09c_*`, `speed_invariance`).
   ADR-0002.
3. **Swept collision.** Detection uses the relative-motion quadratic
   (`time_of_impact`) in barycentric f64, never endpoint tests or
   `Transform`s. *Enforced by:* `collision.rs` (`CollisionGrid`
   broad phase + `earliest_impact`), called once per substep in the
   demo. **Current scope:** ship-vs-body *detection* only; on impact the
   demo respawns the ship up to one substep early. Body-vs-body response
   and advance-to-TOI are ADR-0004/ADR-0006 (Proposed, not implemented).
4. **Frame-origin presentation.** Raw barycentric positions never enter
   a `Transform` (at ~1e9 m an f32 has 64 m spacing). *Enforced by:*
   `FrameOrigin` — an f64 barycentric origin, subtract in f64, one f32
   cast in `to_local`; re-centred onto the ship past 1e6 m
   (`DEFAULT_RECENTER_DISTANCE_M`). Note: this is a single f64 origin,
   not the double-single pair earlier drafts described. ADR-0002.
5. **Engine never depends on the game.** *Enforced by:* one-way Cargo
   path dependencies (`stellar-demo` → `stellar-engine` →
   `stellar-physics`), the engine re-exporting physics as
   `stellar_engine::physics`, and no demo types anywhere under
   `crates/stellar-engine`. ADR-0001 (Accepted).

## Module map

| Path | One line |
|---|---|
| `crates/stellar-physics/src/lib.rs` | Kernel root: `G`, `C`, `Vec3d` alias, re-exports. |
| `crates/stellar-physics/src/body.rs` | `Body`, `BodyId`, `Kind` (Star/Planet/Moon/DwarfPlanet/Asteroid/Comet/Ship/Other), `external_accel`. |
| `crates/stellar-physics/src/force.rs` | O(N²) gravity with Plummer softening (`compute_accelerations`, `potential_energy`). |
| `crates/stellar-physics/src/integrator.rs` | Yoshida-4 / leapfrog-2, `StepConfig`, `AccelCache`; consumes `external_accel`. |
| `crates/stellar-physics/src/world.rs` | `PhysicsWorld`: body list, `step(dt, config)`, centre of mass. |
| `crates/stellar-physics/src/collision.rs` | Swept sphere-vs-sphere TOI, `CollisionGrid` broad phase, `earliest_impact`. |
| `crates/stellar-engine/src/lib.rs` | Re-exports `stellar-physics` as `physics`; declares `render`. |
| `crates/stellar-engine/src/render/mod.rs` | Plugin/resource re-exports; documents the intended game wiring. |
| `crates/stellar-engine/src/render/body_render.rs` | `PhysicsState` wrapper, `BodyRenderPlugin`, `BodyVisual`, `sync_body_transforms`, per-kind materials. |
| `crates/stellar-engine/src/render/frame_origin.rs` | `FrameOrigin` resource: f64 origin, `to_local`/`from_local`, re-centring policy. |
| `crates/stellar-engine/src/render/lighting.rs` | `LightingPlugin`: one directional light per star, HDR emissive stars, bloom/ACES, quality presets. |
| `crates/stellar-engine/src/render/starfield.rs` | `StarfieldPlugin`: deterministic procedural star texture on a camera-following sphere. |
| `crates/stellar-demo/src/main.rs` | App setup, `ShipControl`, input, fixed-step driver, camera, HUD, orbit prediction, `--screenshot`, `--bench`. |
| `crates/stellar-demo/src/system.rs` | Pocket binary-star system builder (seed 42, 2 stars, 6 planets, moons, 25 dwarfs, belts/comets). |
| `crates/stellar-demo/src/perf_harness.rs` | `PerfStats` rolling frame/physics timings and the `--bench` phase driver. |
| `crates/stellar-demo/src/asset_tests.rs` | Headless tests that the vendored ship GLB loads. |

## Build discipline

- `CARGO_TARGET_DIR=/tmp/stellar-target` in **every** build command
  (home partition is nearly full; `/tmp` is tmpfs). `scripts/build.sh`
  sets this for you.
- Build one crate at a time: `cargo build -p <crate>`, never bare
  `cargo build`. Prefer `cargo check` before `cargo build`.
- Dev profile is fixed in the workspace `Cargo.toml`: `debug = 1`,
  `incremental = false`, Bevy built without debug info. Do not override.
- `sccache` is the global `rustc-wrapper` (`~/.cargo/config.toml`);
  do not override it. **Never run a second Bevy-heavy build concurrently**
  with another agent's — coordinate first; cache hits make later builds
  fast, parallel full compiles do not.

## Testing strategy

- **Headless physics tests first.** Every integrator/collision change
  ships with unit tests in `stellar-physics` (energy/angular-momentum
  bounds, Kepler period, figure-8 return, cached-vs-uncached bitwise
  equality, 0.9c TOI, speed invariance) and render-logic tests in
  `stellar-engine` — no GPU or window needed. CI runs
  `cargo fmt --all --check`, `clippy -D warnings` (physics + engine),
  `cargo test -p stellar-physics`, `cargo test -p stellar-engine`, and
  `cargo check -p stellar-demo` (+ wasm32 and Windows/macOS check
  matrices). Demo clippy is currently warning-only.
- **Screenshot verification by vision advisor.** Run
  `CARGO_TARGET_DIR=/tmp/stellar-target cargo run -p stellar-demo -- --screenshot docs/screenshot-N.png`
  (captures after ~3 s, then exits). A vision-capable advisor reviews
  the PNG and records a `docs/verification-N.md` verdict before the
  milestone counts as done. (`scripts/screenshot.sh` is still a stub —
  use the flag above.)
- Performance claims go through `--bench` (`perf_harness.rs`), not
  anecdotes.

## Release flow

1. Verify locally: `cargo test -p stellar-engine` and a clean
   `cargo build -p stellar-demo`; tick `requirements.md`, update
   `PLAN.md`. See `docs/releases.md` for the full procedure.
2. **Get the user's explicit authorization before merging/pushing to
   `main`.** For v0.1.0 the main push was blocked and the release lived
   on `release/v0.1.0` pending merge — do not push to `main` on your own.
3. Tag `vX.Y.Z` (never force-push a release tag; fixes go in a new patch
   release) and push the tag. `.github/workflows/release.yml` builds
   Linux x86_64, Windows x86_64, macOS arm64, and a WASM web bundle,
   then the `publish` job creates the GitHub release with generated
   notes.

## Where do I add X?

| X | Go to |
|---|---|
| New body type | Add a `Kind` variant in `stellar-physics/src/body.rs`; add its visual in `render/body_render.rs` (`palette_len`/`material_for_kind`); spawn it in `stellar-demo/src/system.rs` (or game code). Mass/radius are just `Body` fields — no physics change. |
| New render effect | New module under `stellar-engine/src/render/` (or extend `lighting.rs`/`body_render.rs`/`starfield.rs`), expose a `Plugin`, register it in the demo's `add_plugins` in `main.rs`. Read `PhysicsState` only; convert positions with `FrameOrigin::to_local`. |
| New input device | Demo only: extend `handle_input` + the `ShipControl` resource in `stellar-demo/src/main.rs`. The engine has no input layer. Feed thrust via `external_accel`, never by editing a `Transform` or physics state directly. |
| New physics force | `stellar-physics/src/force.rs` (gravity lives in `compute_accelerations`); add a `StepConfig` field if it needs a parameter. Per-body external forces already flow through `Body::external_accel` and are consumed by `integrator.rs`. Tests first, in `stellar-physics`. |
| New demo feature | `crates/stellar-demo` only (`main.rs`/`system.rs`/`perf_harness.rs`), using `stellar_engine::physics` and the engine's render plugins. Never add a demo dependency to the engine. |
