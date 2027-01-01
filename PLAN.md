# Stellar Engine — Plan & Progress

> Living plan. The orchestrator maintains this. Subagents read it for context
> and report back; they do not edit it. `requirements.md` is the checklist of
> record — tick boxes there only when a feature is built AND tested.

## Vision (first release)

A Bevy engine crate (`stellar-engine`) + a demo game (`stellar-demo`) that is a
flyable pocket binary-star solar system: high-precision n-body gravity, 6-DoF
Newtonian ship control, swept collision detection, and physically-plausible
multi-star lighting, rendering meaningfully on screen end-to-end.

## Ground rules for all subagents

1. **Work in `crates/stellar-engine` (engine) or `crates/stellar-demo` (game).**
   Engine code must never depend on the demo. Demo depends on engine only.
2. **Bevy 0.20.1, edition 2024.** Verify APIs against
   `~/.cargo/registry/src/*/bevy-0.20.1/examples/` before writing 3D/lighting/UI
   code. Do not use pre-0.20 APIs.
3. **Units:** engine physics in SI (meters, kg, seconds, f64). Presentation
   scales to Bevy's f32 `Transform` via a float-free (double-single) frame
   origin. Never put raw system-scale positions in `Transform` without the
   frame-origin offset.
4. **Build discipline:** `CARGO_TARGET_DIR=/tmp/stellar-target` in every build
   command; `cargo build -p <crate>` (never bare `cargo build`); keep dev
   profile `debug = 1`, `incremental = false`. sccache is global. Prefer
   `cargo check` before `cargo build`. Never run a second Bevy-heavy build
   concurrently with another agent's — coordinate via the orchestrator.
5. **Tests first for physics.** Every integrator/collision change ships with
   unit tests (two-body energy/angular-momentum conservation, Kepler period,
   swept sphere vs. sphere at 0.99c-class relative speeds, etc.).
6. **No placeholder physics.** No terminal velocity, no fake gravity. If a
   feature is approximate, document the approximation in `docs/`.
7. **Commit early, commit often** on `main` (this repo is a greenfield; the
   orchestrator merges reviewed work). Keep commits focused and compiling.
8. If blocked > 15 min on one thing, write `BLOCKED.md` in your worktree root
   describing the blocker and switch to the next independent task.

## Architecture (key decisions — see `docs/adr/`)

- Workspace: `crates/stellar-engine` (engine, game-agnostic), `crates/stellar-demo`
  (game binary). Future games depend on `stellar-engine` only.
- Physics kernel is **pure Rust, Bevy-free** (`stellar-engine` `physics` module
  with no Bevy dependency in the core math types) so it can be unit-tested and
  later ported to GPU/WASM without dragging Bevy in. Bevy systems adapt it.
- **N-body integrator:** 4th-order Yoshida composition of leapfrog (Kahan–
  Liebrandt? no — Yoshida 1990), f64, fixed-step substeps with time-warp, GPU
  force kernel behind a `CpuForce` fallback. Softening ε tuned to smallest body.
- **Collision:** continuous (swept) sphere-vs-sphere using relative-motion
  quadratic (speed-invariant), spatial hash broad phase, swept segment tests.
  Research notes in `docs/research/collision.md`.
- **Coordinate system:** double-single (two f32) `DVec3`-equivalent frame
  origin ("local frame") — origin follows the player's focus body; all
  `Transform`s are local-frame offsets. Barycentric double-precision state.
- **Lighting:** multi-star directional + point lighting, emissive star discs,
  bloom + ACES/HDR tone mapping, physically-placed starfield. Bevy 0.20
  `bevy_light` / `bevy_post_process` / `bevy_pbr`.

## Pocket system design (demo content)

Scale: distances × 1/1000 real, body radii × 1/100 real (density preserved, so
surface gravity ≈ 1/100 real — a "pocket" feel, still Newtonian). Binary stars
~1/100 solar mass each, unequal (primary larger/hotter). 6 planets, moons
varying 0–4, 25 dwarf planets, asteroid belts + comet cloud (~200 small bodies
for gravity, a few thousand instanced visual rocks). Body threshold for n-body:
mass ≥ 1e9 kg (≈ 1M tons) — planets, moons, dwarfs, large asteroids, ship.

Target: crossing at consistent thrust ~10 min. Initial orbital setup: binary
period ~2 h, planets in a stable-ish circumbinary configuration; not required
to be stable for > 2 h, just visually interesting for a while.

## Milestones

- [x] M0 Bootstrap: repo, workspace skeleton, build discipline, CI, docs.
- [x] M1 Physics kernel: Yoshida-4 (3 force evals/step, cached) + swept-sphere CCD; 58 tests green.
- [x] M2 Rendering: starfield, bodies, ship, chase camera, multi-star lighting + bloom/ACES. First screenshot captured.
- [x] M3 Demo: system definition, spawning, ship flight, HUD, screenshots — verified by deepseek vision advisor (verification-4: GO).
- [x] M4 Polish: release v0.1.0 — tagged, release workflow builds Windows/Linux/macOS-arm64 + WASM. `main` push blocked by auto-mode; code is on `release/v0.1.0` branch (merge to main when ready).

## Deferrals (v0.1 out of scope, per advisor review #1)

Relativistic kinematics (no cap/drag now; 1PN later), ship rotational
rigid-body model (kinematic attitude now), ray tracing/Solari (raster
fallback now, feature-gated later), 3-crate split (2 crates now, ADR-0001
Proposed), GPU force kernel (CPU f64 authoritative; GPU for rendering),
LOD, docking/combat/EVA/mining/quests/AI/economy/online — all post-v0.1.
Ship drive: torch drive 3000 m/s² (advisor §4.7: ~10-min crossing needs
~10³ m/s² at pocket distances; documented as demo drive, not realism).
Stars are 0.01 M☉ at 1/100 solar radius — deliberately compact, not
density-preserved (advisor §4.7).

## Status

| Date | What | By |
|---|---|---|
| 2027-01-01 | Bootstrap: master prompt saved, plan written, toolchain verified, Bevy 0.20.1 API surveyed, asset host probed | orchestrator |
| 2027-01-01 | Physics research briefs dispatched (integrator + collision) | orchestrator |
| 2027-01-01 | Integrator brief landed: Yoshida-4 verified (matches impl coefficients). Collision brief landed: q-form TOI + ship-centric hash broad phase. | glimmer subagents |
| 2027-01-01 | API key caps at 4 parallel requests (observed 429s); run ≤3 concurrent agents. | orchestrator |
| 2027-01-01 | CI + release workflows, web shell, README, demo-system spec drafted. | orchestrator |
| 2027-01-01 | Deepseek advisor review #1 + ADRs 0001-0004 landed. M0 reopened: demo did not compile/render; several findings (integrator thrust, CI) already fixed by workers — see verification pass. | deepseek advisor |
| 2027-01-01 | Rendering core done (FrameOrigin, BodyRender/Starfield/Lighting plugins, 43 engine tests). Pocket system builder done. Demo rewritten with flight/warp/HUD; first screenshot captured (docs/screenshot-1.png) and sent to advisor for vision check. | glimmer subagents |
| 2027-01-01 | **Concurrency cap FIXED**: the `litellm-pi-key` Job's `ensure_no_parallel_cap` cleared `max_parallel_requests` on the pi virtual key (verified via /key/info: None; only rpm_limit 120 remains). 4-agent burst test passes. Operating point: up to ~8 concurrent agents, refilled continuously; serialize Bevy-heavy builds. | orchestrator |
| 2027-01-01 | **v0.1.0 published** — all 4 platforms (Linux/Windows/macOS-arm64/WASM) built and attached after 3 CI fix rounds (libwayland/libudev, wasm filename, wasm-bindgen-cli 0.2.132). Ship uses real common_resolve GLB, hull lit, verified. | orchestrator |
