# Stellar Engine — Overview & Next Work

> Companion to `docs/architecture.md` (single-page crate map) and
> `STOPPING_POINT.md` (verified state). This document describes what is
> built, the architecture in use, and the recommended next work with its
> architecture.

## 1. What is built

### Shipped (v0.1.0, GitHub Releases + live web build)

- **Pocket binary-star solar system** (`stellar-demo`): 2 unequal stars,
  6 planets, ~12 moons, 25 dwarf planets, ~200 gravitating asteroids,
  8 comets, 1 flyable ship — 254 bodies total.
- **High-precision n-body gravity**: f64 SI state, 4th-order Yoshida
  composition of leapfrog (3 force evaluations/step with a validated
  acceleration cache), Plummer softening, fixed-step substeps with time
  warp (1x/10x/100x/1000x).
- **Speed-invariant collision**: swept-sphere time-of-impact (exact
  relative-motion quadratic, cancellation-safe), spatial-hash broad
  phase with DDA traversal. Tested at 0.9c–0.999c relative speed with
  no tunneling.
- **6-DoF Newtonian flight**: torch drive (3000 m/s², 4x boost), no
  speed limit, no drag, chase camera, predicted two-body orbit lines.
- **Multi-star lighting**: two directional lights with 1/r² illuminance
  from authored per-star profiles, EV100 15 exposure, ACES tone mapping,
  HDR emissive stars + bloom, one shadow cascade (Medium preset).
- **Real ship model**: `common_resolve.glb` attached to the ship visual
  with a ship-local fill light; procedural fallback marker on load
  failure.
- **Builds**: Windows, Linux, macOS-arm64, WebAssembly (GitHub
  Releases); web build hosted at `stellar.walrus.sturdyhippo.com`.

### Wave 1/2 (committed, 504 tests green workspace-wide)

- **Contact core** (`stellar-physics::contact`): TOI-accurate advance
  loop, inelastic ship response (stop/slide), body-body merge with
  momentum conservation, collision filters, contact events.
- **Docking** (`stellar-physics::attachment` + `stellar-engine::dock`):
  dock ports, capture criteria (distance/lateral/speed/alignment/dwell),
  docked kinematic constraint, undock, port markers, `DockState`
  presentation mirror. Demo: station spawn + capture + autosave.
- **Save system** (`stellar-engine::snapshot` + demo `save.rs`):
  versioned JSON envelope with exact f64 round-trip, atomic writes,
  quicksave + 9 manual slots + 4-entry autosave ring, async thumbnails.
- **Input** (demo `intent.rs`, `intent_gamepad.rs`, `bindings_input.rs`):
  `ShipIntent` seam (keyboard/mouse/gamepad/autopilot all produce the
  same intent), binding tables with remap capture, conflict detection.
- **Rhai scripting** (`stellar-scripting`): hot-reloadable content
  scripts via Bevy AssetServer file watching — edit a `.rhai` file and
  the game swaps the compiled registry without rebuild or restart; bad
  scripts keep the previous version. Binding API v1: flight, combat,
  bodies, scenes, events, HUD. Script state is part of the snapshot.
- **Attitude** (`stellar-physics::attitude`): per-body orientation +
  angular velocity side-table, exact exponential-map update; planets
  and moons spin visually.
- **1PN relativistic kicks** (`stellar-physics::pn`): EIH perturbation
  behind `StepConfig.pn` (off by default; Newtonian step bitwise
  identical when off).
- **Roche/Hill checks** (`stellar-physics::roche`): pure functions for
  tidal disruption and Hill spheres.
- **Rendering**: LOD tiers by angular size with hysteresis, comet dust +
  ion tails, atmosphere LUT shell skeleton, frame stack (`FrameId`),
  cutscene timeline model, reusable orbit geometry, starfield with
  Milky Way band + magnitude/temperature ladders.
- **Audio** (demo `audio.rs`): procedural `Decodable` generators and
  baked WAV one-shots (wiring pending — Bevy `audio` feature enabled).
- **Networking foundation**: `stellar-net` (versioned postcard protocol
  + tiered focus-relative delta quantization, < 64 kbps budget tests)
  and `stellar-server` (headless, replay-deterministic server skeleton).

### Research & decision library (`docs/`)

ADR-0001…0016, PLAN-v0.2/v0.3/v0.4 (+ review), and ~30 research briefs
(networking, scripting, determinism, LOD, docking, atmosphere, terrain,
biomes, quests, economy, factions, EVA, animation, audio, combat,
mining, scanning, autopilot, formations, launcher, save slots,
quantization, …). `requirements.md` is the checklist of record.

## 2. Architecture in use

### Crate layering (three layers + foundations)

```
stellar-demo        game layer: scene, flight, HUD, saves, scripts,
                    station, terrain/biomes/textures (content)
        │  depends on
stellar-scripting   Rhai VM + hot reload + binding API + script state
        │  depends on
stellar-engine      Bevy plugins: render, lighting, dock, snapshot,
                    perf, frames, LOD, comet, atmosphere, cutscene, orbit
        │  depends on
stellar-physics     pure Rust f64 n-body kernel (NO Bevy):
                    integrator, force, collision, contact, attachment,
                    attitude, pn, roche
        │
stellar-net         wire protocol + quantization (transport-free)
stellar-server      headless authoritative server skeleton (physics only)
```

Rules that hold the design together:

1. **Physics is f64 SI and Bevy-free.** Rendering converts through a
   single f64 frame origin to f32 `Transform`s; render state never flows
   back into physics.
2. **Engine never depends on a game.** Games depend on the engine;
   scripting belongs to the game layer, with the engine exposing typed
   bindings.
3. **No speed limit, no drag, no terminal velocity.** Newtonian
   acceleration only; relativistic kinematics is a later, pluggable
   model (1PN kicks exist behind a flag).
4. **Determinism first**: fixed-step symplectic integration, precomputed
   constants, seeded RNG, snapshot/replay tests. Scripts run only in the
   fixed-step schedule.
5. **Hot reload without restart** for content (Rhai + asset watcher);
   bad scripts never crash the game.

### Key invariants and seams

- `PhysicsWorld` (bodies + attitudes + attachments) is the single
  authoritative state; `StepConfig` controls integrator/softening/PN.
- `FrameOrigin` + `FrameId` stack: presentation only, derived per frame.
- `StepConfig`/`Snapshot` envelope: save/load and net keyframes share
  the same state model.
- `ShipIntent`: the only input to flight; producers are interchangeable.
- `ScriptingPlugin`: scripts are assets; bindings stage physics effects
  into a DEFER queue drained at substep boundaries.

## 3. Recommended next work and its architecture

Ordered by downstream leverage (aligns with PLAN-v0.3/v0.4 + review):

### A. Finish verification & hygiene (do first)

- Vision-check `docs/screenshot-wave2.png` with a **vision-capable**
  model (deepseek); nemochonk cannot read images.
- Clear the demo's ~255 clippy warnings (warning-only in CI).
- Rebuild sccache or keep using `RUSTC_WRAPPER=`.

Architecture: no new modules; use `scripts/verify.sh` and the existing
CI clippy jobs.

### B. Networking transport (v0.3, first feature)

- **Architecture**: keep `stellar-net` transport-free; add a QUIC
  transport crate/feature (`quinn` native, `wtransport` for browsers)
  behind `stellar-net`. Reliable streams: Hello/Welcome/SystemSpec/
  keyframes/events. Datagrams: `InputFrame` (with ack) + `SnapshotDelta`.
  `stellar-server` becomes the authoritative simulator (physics only,
  no Bevy); clients interpolate snapshots in f64 focus-relative space
  (150 ms nominal delay, ADR-0009/0016).
- **Why this seam**: protocol and quantization are already tested;
  the server is replay-deterministic. The next work is transport +
  client sync, not protocol redesign.
- **Acceptance**: two local clients see the same 254-body state within
  quantization error; snapshot bandwidth < 64 kbps; reconnect via
  reliable keyframe.

### C. Ship modules & combat (v0.4, largest feature)

- **Architecture**: ADR-0010 — one hull `Body` plus authoritative
  `ModuleRecord`s in a `CombatState` (keyed by `BodyId`/`ModuleId`,
  `#[serde(default)]` so saves stay compatible). Weapons are bodies
  (torpedoes) or hitscan events (phasers) resolved through the existing
  contact solver; shields are charge/recharge state with facings.
  Damage events flow into snapshots and (later) the net protocol.
- **Why this seam**: modules are state, not child bodies — avoids
  reworking attachments and the collision filters. Combat reuses
  `contact.rs` events instead of a parallel collision system.
- **Acceptance**: module damage/destruction is deterministic, saved,
  and networked; HUD shows module/shield state.

### D. EVA + terrain (v0.4)

- **Architecture**: ADR-0011 frame stack (`FrameId::Surface`) +
  ADR-0015 tangent-plane heightfield patches (baked grid is the
  collision authority, analytic height lookup for walking). Suit is a
  normal body with thrust/tether; first-person camera resolves through
  the surface frame. Biomes are a pure `biome_at` function over scan
  profile + terrain fields.
- **Why this seam**: the frame stack and heightfield generator already
  exist as pure modules; EVA is the first real consumer, proving the
  design before more content depends on it.
- **Acceptance**: walk on Veyra with correct surface normal and no
  swimming across frame transitions; save/load preserves suit state.

### E. Content & polish

- Quests/dialogue (data-driven JSON graphs + effects), economy
  (stock-vs-target prices), NPC behaviours (priority FSM on
  `ShipIntent`), procedural audio integration, launcher (egui +
  headless updater, GitHub Releases source).

## 4. Working agreements for this session

- Subagents use **nemochonk-nano** (`model: "litellm/nemochonk-nano"`);
  glimmer's backend is down. Vision checks need a vision-capable model
  (deepseek) — spawn failures (-122) may require retrying later.
- Build/test with the home-cache target and `RUSTC_WRAPPER=` (see
  `STOPPING_POINT.md`).
- Commit in logical chunks; push `release/v0.1.0`; `main` push needs
  explicit authorization.
