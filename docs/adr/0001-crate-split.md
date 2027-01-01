# ADR-0001: Crate split for engine, physics kernel, and demo

- **Status:** Accepted — physics kernel extracted to `crates/stellar-physics`
  (Bevy-free, enforced by Cargo); `stellar-engine` re-exports it as
  `stellar_engine::physics` and `stellar-demo` is unchanged. CI now runs
  `cargo test`/`cargo clippy` for `stellar-physics` without building Bevy.
  Remaining verification items (plugin smoke test, demo data-file loading)
  are still open.
- **Date:** 2027-01-01
- **Supersedes:** initial two-crate layout described in `PLAN.md` (engine +
  demo) — refine, do not discard.

## Context

`PLAN.md` and `MASTER_PROMPT.md` require:

1. Engine code is game-agnostic and used by multiple games; demo/game content
   must stay out of the engine and the engine must never depend on a game.
2. The physics kernel is pure Rust, Bevy-free, and testable without a window or
   GPU; it should be feasible to port to GPU/WASM without dragging Bevy in.
3. The engine should support "pluggable, composable, optional systems" and
   content should be editable without engineering.
4. Build time matters: 20 workers, `CARGO_TARGET_DIR` under `/tmp`, sccache
   global, home disk nearly full.

The current workspace has two crates:

```
crates/stellar-engine   # depends on bevy, glam, serde, thiserror
crates/stellar-demo     # depends on bevy + stellar-engine
```

Within `stellar-engine`, `src/physics/` is Bevy-free by convention only. Cargo
cannot enforce "this module must not use Bevy": a `use bevy::...` in `physics/`
compiles fine, and `cargo test -p stellar-engine` still builds the Bevy
dependency graph. The demo's system definition is currently hardcoded in
`crates/stellar-demo/src/main.rs`, and the engine has no plugin/content
boundary designed yet.

## Decision

Adopt a **three-crate workspace** with compile-time-enforced boundaries:

```
crates/stellar-physics  # pure Rust kernel: state, integrator, force, collision.
                        # Dependencies: glam (DVec3) + serde (optional feature).
                        # NO Bevy dependency. No rendering, ECS, assets, or Time.
crates/stellar-engine   # Bevy integration: components, resources, systems,
                        # plugins, rendering/lighting adapters, camera/frame
                        # origin, input/collision scheduling.
                        # Depends on stellar-physics + bevy.
crates/stellar-demo     # First game: system spec/data files, assets, ship
                        # control, HUD, binary. Depends on stellar-engine only.
```

Boundary rules:

- `stellar-demo` must not be depended on by any other crate. Demo-only types
  (`Ship`, planet materials, HUD, system assets, content loader UI) live in
  demo, not engine.
- `stellar-engine` never imports demo types and exposes functionality through
  explicit `Plugin`/feature composition, not a single monolithic plugin that
  assumes the pocket solar system. Engine defines generic components/resources
  (e.g., `PhysicsWorld` resource wrapper, `PhysicsBody`, `RenderOrigin`,
  `SimTime`, camera/controller abstractions) and schedule sets.
- `stellar-physics` owns no Bevy types (`Entity`, `Transform`, `Time`, math
  types from Bevy) and no I/O. Bevy systems adapt it.
- Demo content definitions are data (see below), loaded by demo code; engine
  only defines/provides a content schema/hook if it wants to be reusable.

`Cargo.lock` is committed (application/workspace binary). CI checks:

- `cargo tree -p stellar-physics` contains no `bevy*` packages;
- `cargo test -p stellar-physics` runs headless (no window/GPU) and is fast;
- `cargo check -p stellar-engine`, `cargo check -p stellar-demo` pass;
- a grep/dependency check that demo is not in the dependency tree of engine.

A minimal plugin/composition contract is part of the split (e.g.,
`PhysicsPlugin`, `LightingPlugin`, `RenderFramePlugin`, `ShipControlPlugin` are
independently addable; a `StellarPlugin` or demo `AppBuilder` composes them).
Feature flags for optional heavy subsystems (e.g., GPU force backend later,
debug overlays) live in the engine crate, not the physics crate.

## Alternatives considered

1. **Keep two crates (current plan):** Simplest, but the Bevy-free kernel is
   only a convention. A worker can accidentally add Bevy to physics, and
   headless tests pull in Bevy build/link surface. Rejected because the
   boundary is a stated architectural requirement and is cheap to enforce with
   a third crate.
2. **Single crate with modules:** Fastest to start, but fails the "engine used
   by multiple games" and game-agnostic separation requirement most directly.
   Rejected.
3. **Many small crates (physics-math, collision, integrator, render, lighting,
   input, etc.):** Better isolation long-term, but multiplies workspace
   boilerplate, compile invocations, and coordination cost for a 20-worker
   first release. Rejected for v0.1; can split `stellar-physics` internals or
   carve lighting/render crates later behind stable APIs.
4. **Demo as examples-only (no binary crate):** Possible for a small demo, but
   first release needs a shipped game binary, HUD, camera, controls, and
   release artifacts. Keep a dedicated `stellar-demo` crate.

## Consequences

**Positive**

- Bevy-free physics is enforced by Cargo, not by reviewer memory.
- Physics tests and benchmarks compile/run quickly without Bevy and can later
  target GPU/WASM/no_std ports.
- Engine/game boundary is explicit; a second game can depend on
  `stellar-engine` without pulling in pocket-solar-system content or assets.
- Forces the plugin/content-schema design early, before demo code accumulates
  in `main.rs`.

**Negative / costs**

- One extra crate split and re-export surface; workers must update imports and
  avoid circular dependencies (e.g., engine must own all adapters).
- The physics API (`Body`, `PhysicsWorld`, `Vec3d`, `StepConfig`, collision
  types) becomes a public contract; versioning/semver discipline is needed later.
- Some types (e.g., `glam::DVec3` alias, serde derives) are shared across the
  boundary; make `serde` optional in `stellar-physics` if portability demands it.
- `crates/stellar-demo/src/main.rs` must move system data into data files and
  replace the direct `PhysicsWorld` ownership with engine resource/components;
  the broken M0 demo should be repaired as part of this work.

**Verification required to accept**

- Workspace has three crates and builds with `CARGO_TARGET_DIR=/tmp/...`.
- `cargo tree -p stellar-physics` shows no Bevy package; `cargo test -p
  stellar-physics` passes headless.
- `stellar-engine` has at least `PhysicsPlugin` + frame-origin adapter compiling
  and a smoke test proving a demo can add it.
- CI workflow enforces the dependency checks above.
- Demo system data is loaded from a data file (not only hardcoded Rust) and at
  least one crate-boundary test/check exists.
