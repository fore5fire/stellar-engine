# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

> Provenance note: the Wave 1 entries below are committed (`git log v0.1.0..HEAD`).
> The Wave 2 entries describe uncommitted working-tree changes, verified against
> the files on disk; they are not yet in git history.

## [Unreleased]

### Wave 1 (committed)

#### Added

- Contact core in `stellar-physics` (`contact.rs`): TOI advance loop, inelastic
  response, merge, and collision filters, wired into `PhysicsWorld`.
- Snapshot schema in `stellar-engine` (`snapshot.rs`): versioned JSON envelope,
  atomic writes, and `float_roundtrip` f64 round-tripping.
- Perf harness: `stellar-engine::perf` (`PerfStats`, p95, physics timing) and a
  demo `--bench` harness (`perf_harness.rs`), with a v0.2 baseline in
  `docs/perf-v0.2.md`.
- Extremes test suite (`stellar-physics/tests/extremes.rs`): speed-invariance
  matrix, frame invariance, and curved-gravity bounds.
- Procedural station builder in the demo (`station.rs`) and ShipIntent-ready
  demo structure.
- v0.2 pre-flight: ADRs 0006 (contacts and attachments), 0007 (snapshot
  schema), and 0008 (perf budget and LOD); CI matrix for Windows/macOS plus a
  demo clippy report job.
- `docs/architecture.md` (crate diagram, invariants, module map), the v0.2 plan,
  dedicated-server networking requirements, and a v0.2 cohesion audit.
- Research briefs: networking (tanks-inspired QUIC), LOD, docking navigation,
  determinism, gamepad, collider shapes, atmosphere, star photometry, and
  relativistic extension.
- Six more vendored common-resolve models, headless load-tested.

#### Changed

- Real common-resolve ship GLB in the demo, with an aft fill light (tuned to
  6e7 lm / 34k lux so the hull stays legible).
- Release workflow: Linux dependencies, correct WASM artifact name, pinned
  `wasm-bindgen-cli` 0.2.132, and manual re-runs via `workflow_dispatch`.

#### Fixed

- Web shell (`index.html`) imports `stellar-demo.js` (hyphen) to match
  wasm-bindgen output.

### Wave 2 (uncommitted working tree)

#### Added

- Docking physics in `stellar-physics` (`attachment.rs`): dock ports
  (`DockPort`/`PortId`), capture criteria and dwell tracking, pinned
  children re-projected from their carriers, and undock with separation
  velocity. `PhysicsWorld` exposes port registration and attachment queries.
- Engine adapters in `stellar-engine`: presentation-only docking mirror
  (`dock.rs`: `DockState`, `sync_docked_visuals`), pure two-body Keplerian
  orbit geometry (`orbit.rs`: `orbit_points`, `orbital_elements`), and an
  angular-size LOD core (`render/lod.rs`) wired into `body_render` with shared
  ico(4)/ico(3)/ico(2) meshes and a hysteretic tier tracker.
- Demo `ShipIntent` seam (`intent.rs`): keyboard/mouse producers write one
  frame-scoped intent, applied once per frame for attitude and per substep
  for thrust. A gamepad producer (`intent_gamepad.rs`) is present but not yet
  wired (the `bevy` `gamepad` feature is not enabled).
- Demo quicksave/quickload (`save.rs`): F5/F9 via the engine snapshot envelope
  to `saves/quicksave.json`, with typed errors on corrupt or wrong-version
  saves.
- Approach-assist guidance (`guidance.rs`: PD + braking-curve velocity
  guidance) and a procedural station mesh builder (`station_visual.rs`).
  Both are declared in `main.rs` but have no demo call site yet.
- Tests: Hill-stability suite (`tests/hill.rs`, 3 tests) and docked-attachment
  soak tests (`tests/attachment_soak.rs`, 5 tests); a docked-pair snapshot
  round-trip test via new `Snapshot::save_to_file` / `load_from_file` helpers.
- Research briefs: autopilot PD+gravity guidance (with a `force_bench`
  example), mining extraction, EVA nested frames, scanning, procedural
  pocket-system generation, dialogue/quest state machines, economy, ship
  modules, and cutscenes. ADRs 0009 (networking, proposed), 0010 (ship
  modules), and 0011 (EVA nested frames). User manual v0.1.0.
- `scripts/verify.sh` screenshot harness; `scripts/screenshot.sh` delegates to it.

#### Changed

- Contact advance and `PhysicsWorld::step` now integrate free bodies only and
  re-project pinned children from their carriers (`integrate_free_bodies` /
  `project_attachments`), replacing the placeholder attachment state.
- Demo `step_physics` advances through `advance_with_contacts` per substep
  instead of `world.step` plus predictive respawn; ship contacts now stop and
  report via HUD, with respawn only as an inside-a-body fallback.
- Engine perf type renamed `PerfStats` → `EnginePerfStats` (the old name is
  kept as an alias) to avoid confusion with the demo's separate harness type.

#### Fixed

- Removing a body now releases its docked children in place before removal,
  instead of the W1 placeholder no-op.

## [0.1.0] - 2027-01-01

First flyable pocket system.

### Added

- Yoshida-4 n-body integrator: production 4-kick/3-drift composition with an
  acceleration cache (3 force evaluations per step), f64 SI state, and
  Plummer-softened pairwise forces.
- Swept CCD collision detection (`collision.rs`): exact time-of-impact for
  swept spheres with a spatial-hash broad phase, so high-speed bodies cannot
  tunnel through planets.
- Flyable pocket binary system: Astraea/Vesper binary stars, six planets with
  moons, dwarf planets, asteroid belts, and comets, plus a 6-DoF Newtonian
  ship with torch drive, time warp, chase camera, HUD, and `--screenshot`.
- Multi-star lighting (`render/lighting.rs`): two `DirectionalLight`s with
  1/r² illuminance from authored star profiles, Medium quality preset, ACES
  tonemapping, and physical exposure; starfield with magnitude variation.
- `FrameOrigin` f64→f32 local-frame rendering and the `BodyRenderPlugin` /
  `StarfieldPlugin` / `LightingPlugin` render stack.
- Three-crate split: `stellar-physics` (Bevy-free by construction),
  `stellar-engine`, and `stellar-demo`.
- CI and release workflow (Windows, Linux, macOS arm64, and Web/WASM
  artifacts), web shell, README, and release docs.
- Vendored common-resolve ship and small-craft GLBs, load-tested headlessly.

### Fixed

- Exposure under `DefaultPlugins`: camera now carries explicit EV15 exposure
  and `AcesFitted` tonemapping so the lighting spec actually applies.
- Collision response wired into the demo (impact respawn and HUD message).
- Opening composition and starfield pole artifact; ship marker size and
  brightness tuned for legibility.
