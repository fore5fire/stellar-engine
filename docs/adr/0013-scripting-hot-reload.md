# ADR-0013: Game-layer scripting language, binding API, and hot reload

- **Status:** Proposed (decision-grade; no code changes in this ADR)
- **Date:** 2027-01-06
- **Depends on:** ADR-0001 (crate split), ADR-0002 (units/frames), ADR-0003 (integrator/determinism), ADR-0006 (contacts/attachments), ADR-0007 (versioned snapshot sections), ADR-0010 (ship modules)
- **Inputs read:** `requirements.md` (scripting item), `docs/PLAN-v0.2.md` (§5 frozen contracts), `crates/stellar-engine/src/lib.rs`, `crates/stellar-demo/src/main.rs`, ADR-0001, `docs/research/script-errors.md`, `docs/research/determinism.md`, `docs/research/cutscenes.md`, workspace `Cargo.toml`, and the in-progress `crates/stellar-scripting` scaffold (`Cargo.toml`, `src/{lib,asset,registry,bindings}.rs`).
- **Research note:** `docs/research/scripting.md` did **not** exist on disk when this ADR was written. `docs/research/script-errors.md` did; its error model is adopted by reference here (it wins on error presentation, this ADR wins on reload mechanics). Reconcile against `scripting.md` when it lands.

## Context

`requirements.md` now requires: *"Game-side scripting language for content designers (separate layer from engine and game code): build scenes and interactions, tweak combat, flight model, etc. — most foreseeable content knobs exposed. Script changes hot-reload without a code build/restart (embedded VM + file-watch reload, ADR-0013). Engine exposes a binding API; the game layer owns the VM and reload."*

The project already fixes several constraints that scripting must respect:

- **Three layers.** ADR-0001 splits `stellar-physics` (pure f64 kernel) and `stellar-engine` (Bevy adapters) from `stellar-demo` (game content). The requirement adds a *third* code layer, scripting, which is **not** engine code and **not** game logic, but sits on the game side of the boundary.
- **Frozen contracts.** `StepConfig`/integrator semantics, the SI f64 authoritative state, `FrameOrigin` presentation-only, lighting presets, and Bevy-free physics are frozen (`PLAN-v0.2.md` §5). Scripts must not become a back door to mutate engine internals (no changing `G`, softening, Yoshida weights, or writing f32 `Transform`s / render-local positions).
- **Determinism.** The kernel is bitwise-deterministic per binary/arch given the same initial state and per-substep `external_accel` sequence (`docs/research/determinism.md`). The live loop is *not* currently a recordable input stream: substep count comes from wall-clock `Time::delta_secs()`, attitude is `Quat`, and scripts that read wall clock or run per-frame would destroy replay/lockstep determinism.
- **A scaffold already exists.** `crates/stellar-scripting` (Rhai 1.x, `ScriptAsset` + `ScriptLoader`, `ScriptRegistry` with validate-then-swap, `ScriptingPlugin`, 4 record-only bindings) is in the workspace but is *not* wired into `stellar-demo`, and its `lib.rs` predates this ADR. Its crate split and asset/registry shape align with this decision; two things in it contradict this ADR and must change before acceptance — `update_script_time` feeds scripts wall-clock `Time::elapsed_secs_f64()`, and the plugin runs in `Update` rather than the fixed-step phase.

## Decision

### D1 — Language: Rhai 1.x (embedded, sandboxed, pure Rust)

Use **Rhai 1.x** as the content-scripting language. This affirms the expected answer, on these criteria:

1. **Hot reload.** Rhai compiles source to an `AST` first; the game can `compile` a candidate off the live path and `run_ast` only after a successful swap. Per-script ASTs are `Send + Sync` behind `Arc`, so a registry of compiled scripts can be replaced atomically. No global interpreter state to tear down (unlike a Lua state with mutable globals).
2. **Sandboxing.** Rhai has no filesystem, network, process, or OS access unless explicitly registered. With no module resolver installed, `import` cannot read files; capabilities are exactly the bindings the game registers. Operation, call-level, string/array/map size limits bound runaway or accidental infinite loops as catchable errors. (Rhai 1.x has no `set_safe_mode`; safety is structural: no resolver + no I/O bindings + limits.)
3. **Bevy fit.** Rhai is pure Rust with no Bevy dependency and no C toolchain; it compiles for `wasm32-unknown-unknown`, so the same game crate and script assets build for the web target. Registered Rust functions must be `Send + Sync + 'static`, which fits Bevy resources via `Arc<Mutex<...>>` or a command queue; scripts never hold `Entity`/`World` references, only stable game IDs and command messages. Bevy 0.20.1 has no plain-text asset type, so the game registers a tiny `ScriptAsset` + `ScriptLoader` for `.rhai` (already prototyped) and loads the folder through `AssetServer`.
4. **Error reporting for content designers.** Rhai errors carry 1-based line/character positions; `ParseErrorType` and `EvalAltResult` distinguish parse vs runtime failures; `strict_variables` moves undefined variables/modules to compile time; `compile()` vs `eval_ast()` gives the honest compile-time/runtime split. Adopt `docs/research/script-errors.md` wholesale: normalized `ScriptError { script, generation, phase, position, message, hint, raw }`, `file:line:col` + source excerpt + caret + plain-language message + hint; compile errors block the reload swap, runtime errors skip the call; raw Rust error text is log-only.

**Alternatives rejected:**

| Option | Why rejected |
|---|---|
| **Lua via `mlua`** | Smaller/faster VM, but `mlua` links a C Lua runtime (`vendored` builds C), which complicates the pure-Rust four-target pipeline and the WASM/web target (Lua-to-wasm needs Emscripten or a C-to-wasm build of `lua54`, not a drop-in for the existing wasm bundle). Lua globals are mutable shared interpreter state, making validate-then-swap reload and state-survival semantics harder to guarantee. Error objects are string-oriented and need more work to produce structured `file:line:col` + hints. Lua is not disqualified, but Rhai satisfies wasm + hot-reload + sandbox with fewer moving parts in this workspace. |
| **Python via PyO3** | Requires an embedded CPython runtime; no practical `wasm32-unknown-unknown` build (PyO3 targets native Python, Pyodide is a separate WASM Python distribution); heavy startup and binary/packaging footprint; GIL and FFI surface are disproportionate for tuning scripts; a non-starter for the four-platform + web release pipeline. |
| **JavaScript/QuickJS (not asked, noted)** | Adds a C engine and another language/runtime to vendor; same wasm/FFI concerns as Lua. |
| **No VM: RON/JSON data files only** | Simplest and deterministic, but requirements explicitly ask for an embedded VM and "interactions/quest hooks", which need conditionals, functions, and event callbacks, not just constants. Data files may still carry purely declarative content (dialogue trees per `dialogue-schema.md`); scripting is for logic and hooks. |

**Known Rhai costs (accepted):** slower than Lua for tight numeric loops — so scripts are for tuning, definitions, and coarse event logic, never per-body per-substep hot loops (physics stays in Rust); no static "strict functions" mode because Rhai overloads by argument types — the reload lint does a heuristic unknown-function check, and the runtime check is authoritative; dynamic types mean type errors can surface on first real-state call — documented in `docs/script-bindings.md`, with operation/type errors reported at position and the call skipped.

### D2 — Layering: engine exposes a typed binding API; game owns VM, loading, reload

Three layers, with a compile-time-enforced boundary:

```
crates/stellar-physics   # pure f64 kernel (unchanged, Bevy-free, rhai-free)
crates/stellar-engine    # Bevy adapters + script-AGNOSTIC binding API types
                         #   & operations (no rhai dependency, ever)
crates/stellar-scripting # GAME-LAYER reusable library: Rhai VM, ScriptAsset
                         #   loader, asset watching, registry/reload, error
                         #   presentation, binding registration helpers
crates/stellar-demo      # game: demo script bindings, hook dispatch, apply
                         #   systems, assets/scripts/*.rhai content
```

- **Engine (`stellar-engine`):** owns the authoritative API surface the bindings wrap. It defines and documents typed operations and data (a `script_api` module or equivalent public surface): body queries (`get_body`, ship/body IDs, relative state), intent/command writes (`set_thrust` → `ShipIntent`, spawn/despawn commands), event streams (contacts, docking, triggers), tuning resources (`FlightTuning`, `CombatTuning`, module values), HUD command messages, snapshot-namespaced script variables, deterministic fixed-step PRNG, and the fixed-step schedule set where script hooks execute. It exposes these as normal Rust types/functions plus a static **binding descriptor table** (name, arity/type contract, mutation/presentation classification, API version). Engine never depends on `rhai` or `stellar-scripting`; a game may embed it without scripting at all. Gameplay never mutates `Transform`s or `PhysicsWorld` internals through scripting: script effects are commands drained by engine systems at a substep boundary.
- **`stellar-scripting` (new crate — yes):** a reusable *game-layer* library, not engine and not demo content. Depends on `stellar-engine` (for the typed API/descriptors), `bevy` (asset/resource/schedule glue), `rhai`. Owns: the locked-down `Engine` configuration, `ScriptAsset`/`ScriptLoader`, folder watching and `AssetEvent` handling, `ScriptRegistry` (compiled `AST`s keyed by path in a `BTreeMap`), validate-then-swap reload, the `ScriptError` pipeline and dev console/HUD model, generic registration of engine binding descriptors, and deterministic scheduling of hooks. It must not hard-code pocket-system names, flight constants, or demo assets. A second game depends on `stellar-engine` + `stellar-scripting`; a game without scripting ignores it.
- **Game (`stellar-demo`):** owns game-specific bindings and content: demo identifiers, flight/combat tuning resources, interactions, quest/dialogue hooks, `assets/scripts/*.rhai`. Its plugin adds `ScriptingPlugin` and the demo binding set, registers hook dispatch, and drains script commands into `ShipIntent`/HUD/spawn systems. Hot-reload policy for dev vs release (`file_watcher` native dev; no watcher on wasm/release) is a game/app choice; the crate supports both.

Why not put the VM in `stellar-engine`? It would pull `rhai` into every engine consumer, violate "engine is game-agnostic" and "game layer owns the VM", and block games that choose no scripting. Why not in `stellar-demo` only? A reusable `stellar-scripting` crate keeps the demo thin, is headless-testable, and gives a second game the same asset/reload/error machinery without copying it. Why not fold the VM into `stellar-physics`? Scripting is not physics; the kernel must stay Bevy-free and rhai-free (ADR-0001).

Boundary checks: `cargo tree -p stellar-engine` contains no `rhai`; `cargo tree -p stellar-scripting` contains no `stellar-demo`; `stellar-physics` contains neither.

### D3 — Hot reload: scripts are assets, validate-then-swap, never a restart

**Mechanism (native dev):**

1. Scripts live under the game's asset root as `scripts/**/*.rhai` (for the demo: `crates/stellar-demo/assets/scripts/`). A custom `ScriptAsset` + `ScriptLoader` reads UTF-8 text; loading is fail-safe (a read/UTF-8 error fails only that asset, never the game loop).
2. `ScriptingPlugin` loads the folder with `AssetServer::load_folder("scripts")` and relies on Bevy's `file_watcher` feature (declared in `stellar-scripting/Cargo.toml`; feature unification enables the watcher for the workspace build; the host's `AssetPlugin` file root and watch settings must keep watching enabled in dev). On wasm/release there is no filesystem watcher: scripts are served/bundled as static assets and initial load still goes through the same loader/registry path; hot reload is a dev-capability, not a shipped-web one.
3. `AssetEvent<ScriptAsset>` `Added`/`Modified`/`Removed` events feed a **per-frame coalescing queue** keyed by asset path (editors write atomically or in chunks; debounce/dedupe by content hash so no-op saves cost nothing). Read errors and deletions do not corrupt the live registry.
4. **Validate-then-swap.** All changes seen in a frame are compiled into a *candidate* registry (`try_reload_all`): compile with `strict_variables` on, an API-version header check, and entry-point/arity lint against the binding/hook descriptor table. If **every** changed script passes, the candidate replaces the live registry atomically and each swapped script's generation increments, emitting `ScriptReloaded`. If **any** fails, the entire candidate is rejected, the previous registry stays live, and the error surfaces in the console/log (`phase: Compile`); the designer's file on disk remains fixed without blocking gameplay.
5. **Swap boundary.** A swap never happens mid-call or mid-substep. It is installed at the fixed-step boundary so substep `k` runs entirely under generation `g` and substep `k+1` under `g+1`. No restart, no scene rebuild, no physics reset. Release/native builds still watch only if explicitly enabled; release always keeps keep-last-good and logs errors.

**What survives reload:** authoritative game/engine state survives untouched — `PhysicsWorld` bodies, `ShipSnapshot` state, `ShipIntent`/inputs already applied, attachments/dock state, quest/flag variables (`docs/research/quests.md`, `dialogue-schema.md`), snapshot sections (ADR-0007). **Script-local VM state does not survive:** Rhai globals/variables/closures are ephemeral and discarded when the AST is replaced; a script that needs state across reload must store it through game bindings (`get_var`/`set_var`, namespaced, snapshot-persisted), not in Rhai globals. **Definitions are re-registered, not replayed:** declarative content a script defines (tuning values, spawn definitions, trigger/quest hook declarations) is re-derived idempotently from the new AST at the swap boundary; existing spawned bodies are not respawned/teleported (declarative spawn specs apply to future spawns; live tuning resources are overwritten by the new definition). Hook entry points (`on_fixed_step`, `on_contact`, …) re-bind to the new AST and resume at the next fixed step. A script that has never compiled has inert no-op hook stubs (`✕ broken`), never a stalled game.

**Reload safety:** a bad edit never crashes, never pauses the simulation, and never replaces a working script (`docs/research/script-errors.md` golden rule). No `unwrap`/`expect`/`panic` on any script-input path; binding functions validate arguments and return errors rather than panicking; `catch_unwind` at the eval boundary is the last-resort guard; resource limits (defaults: `max_operations = 1_000_000`, `max_call_levels = 64`, string/array/map sizes 65 536 — tuned in one place, smoke-run tighter) turn infinite loops/runaway recursion into catchable errors; no module resolver, no I/O bindings; runtime errors skip only the failing hook invocation for that step, are de-duplicated/throttled per `(script, generation, phase, position, message)`, and retry on the next step (fix-and-save recovers with no restart). Dev-only console/status HUD per script (`✓ loaded gen N`, `⚠ last-good gen N`, `✕ broken`, `… reloading`), release logs only.

**Script API version:** `SCRIPT_API_VERSION: u32 = 1` in the engine binding table. Every script declares it in a header comment (`// stellar-script api=1`, or calls `api_version()`); the reload compile step rejects a script requiring an unsupported version as a compile-phase `ScriptError` (keep-last-good). Additive bindings/optional args are non-breaking; renaming, removing, or changing the meaning/units of a binding bumps the major version; the engine keeps the previous version's compatibility shim for at least one milestone or ships a documented migration. The provided constants/variables Scope (`dt`, `sim_step`, engine constants) is part of the versioned contract — removing a provided variable is a breaking change. API-version and descriptor changes are documented in `docs/script-bindings.md` (created by implementation, not this ADR).

### D4 — Binding surface v1

All bindings are registered from the engine's descriptor table by `stellar-scripting`; game-specific entries come from the game crate. Coordinates are barycentric f64 metres/seconds (`Vec3d` as a map/array of 3 numbers); IDs are stable `BodyId`s, never `Entity`; positions exposed to scripts are authoritative sim values, never `FrameOrigin` locals or `Transform`s. Mutating bindings enqueue commands applied at the next substep boundary; queries read the fixed-step state. The foreseeable knobs:

**Simulation queries / clock**
- `sim_step() -> i64` (canonical deterministic clock), `sim_time() -> f64` (derived from step count; **never wall clock**), `dt() -> f64` (fixed substep).
- `get_body(id) -> map{id, name, kind, mass, radius, pos, vel}` / `body_exists(id)`, `get_ship()`, `nearest_body(pos, kind?)`, `relative_state(a, b)`.
- `sim_time()` / `get_time()` defined as simulation time only.

**Flight model knobs (game layer, not physics `StepConfig`)**
- Tunables: max thrust, boost multiplier, reverse/strafe/vertical factors, pitch/yaw/roll attitude rates (and any rate damping/assist gains), camera chase offsets, orbit-prediction horizon. Read/write via `get_flight_tuning()` / `set_flight_tuning(map)` or named setters; changes take effect next substep. Frozen engine knobs (`G`, softening, integrator, Yoshida weights) are **not** bindable.
- Scripted input: `set_ship_thrust(vec3 or scalar)`, `set_ship_attitude(yaw, pitch, roll)` / `ship_intent_*` that write the same `ShipIntent` resource keyboard/gamepad/autopilot write (README `ShipIntent` seam from PLAN-v0.2 §2.2).

**Combat values**
- Shield max / regen / regen delay / recharge rate, hull HP, damage multipliers, phaser damage/range/arc/cooldown/energy cost, torpedo damage/speed/turn rate/ammo, module HP and destruction thresholds (`ADR-0010`), weapon accuracy/falloff, faction relation/standing values. Named getters/setters or a `CombatTuning` map; module-level hooks (`on_module_destroyed`).

**Scene / spawn definitions**
- Declarative `define_body(spec)` / `spawn_body(spec)` with `name`, `kind`, `mass_kg`, `radius_m`, initial `position`/`velocity` **or** Kepler orbit elements around a parent body, visual/collider descriptor, optional `ports` (dock port offsets/frames per ADR-0006), and optional `tags`.
- `define_station(spec)` / `define_port(...)`, `despawn(id)` (only script-owned/flagged bodies; never the player ship implicitly), `define_scenario(name, spec)` with ship start state, initial tuning, and active script set. Runtime spawns are commands queued and applied at a substep boundary; deterministic generation order determines `BodyId`s (so snapshot/reload reproduces IDs).

**Interaction triggers**
- Declarative `define_trigger({ id, shape: sphere|box, anchor: body+offset, condition: enter/exit/proximity/speed/dock?, action })`; hooks `on_trigger_enter(trigger_id, body_id)`, `on_trigger_exit(...)`, `on_contact(event)`, `on_dock(port_id, ship_id)`, `on_undock(port_id, ship_id)`, `on_hail(target_id)`. Trigger evaluation is deterministic fixed-step over sorted IDs, not frame-dependent; actions are commands (HUD message, spawn, quest effect, scripted intent/cutscene per `docs/research/cutscenes.md`).

**Quest / dialogue hooks**
- Quest: `define_quest(id, {stages, objectives, rewards})`, hooks `on_quest_offer/accept/stage/complete/fail`, guards/effects evaluated on fixed-step or explicit game events; `quest_state(id)`, `set_quest_state(id, state)`, `set_flag(name, value)`, `get_flag(name)`, `faction_standing(faction)`, `set_faction_standing(faction, value)`.
- Dialogue (trees are JSON per `docs/research/dialogue-schema.md`, loaded by the game; scripts provide guard/effect logic only): `dialogue_guard(guard_spec) -> bool`, `apply_dialogue_effect(effect)`, hooks `on_dialogue_start(tree_id)` / `on_dialogue_end(tree_id, end_id)`. Dialogue line text stays in localisation keys, not scripts.

**HUD / presentation commands (never feed physics)**
- `hud_message(text, seconds?)`, `hud_clear()`, `set_objective(text, progress?)`, `hud_marker(pos, label, color?)`, `hud_tag(body_id, label)`, `spawn_marker(x, y, z)`. These write a presentation command queue drained by UI systems; scripts cannot read render/frame state, camera transforms, or wall-clock timers for gameplay decisions.

**Persistence / deterministic randomness**
- `get_var(key)`, `set_var(key, value)` in a snapshot section (ADR-0007, `serde_json` round-trip), `has_var`, namespaced per script path.
- `rand()` / `rand_range(a, b)` backed by a deterministic PRNG whose state is in the snapshot and advanced in a fixed order per script — never `thread_rng`, `Instant`, or OS entropy.

**Windowing / time-warp**
- `time_warp()` / `paused()` read-only queries; scripts may not change warp/pause directly (game/input owns it; cutscene pinning is a game mechanism, `cutscenes.md`). `on_fixed_step(step, dt)` is the primary gameplay entry point; other named hooks are fixed-step or event-driven per the descriptor table. Per-frame UI formatting, if any, is presentation-only and must be pure over sim state.

**Explicitly not bindable in v1:** `PhysicsWorld` internals, `StepConfig`/integrator/softening/`G`, f32 `Transform`s or `FrameOrigin` locals, filesystem/network/process/time APIs, Bevy `Entity`/`World`, `HashMap` iteration over gameplay, and any wall-clock timer.

### D5 — Determinism: scripts run in fixed step, never wall-clock

This is the load-bearing trap; the current scaffold violates both halves and must be corrected.

1. **Fixed-step scheduling.** Gameplay hooks (`on_fixed_step`, triggers, quest/combat logic, spawn commands) run in the fixed-step phase at substep boundaries, with fixed `dt = SUBSTEP`, not in render `Update`. The number of substeps per rendered frame may vary with wall-clock accumulator/warp (per `determinism.md`); scripts observe only the substep count and see identical inputs regardless of frame cadence. Pure presentation commands (HUD text/markers) are queued at the fixed step and drained later in `Update`; they never feed the simulation. The scaffold's `poll_script_events`/`update_script_time` in `Update` and its `Time::elapsed_secs_f64()` clock must be replaced by a fixed-step driver and a sim-step clock (`sim_step` + `step_count * dt`), with `get_time()` returning simulation time.
2. **No wall clock, no hidden entropy.** No binding exposes `Time::delta_secs()`, `std::time`, `Instant`, or OS randomness. `sim_step` (u64) is the canonical clock; `sim_time` is derived and treated as approximate for display. Any script-visible randomness uses a deterministic PRNG state stored in the snapshot and advanced in a fixed script/hook order.
3. **Deterministic ordering and command application.** Scripts are iterated in `BTreeMap` path order (registry is already `BTreeMap`), hooks in declared order, commands applied in emission order at the substep boundary. No parallel script execution and no unordered iteration in trigger/entity sets. Reload swaps happen only at substep boundaries, and a reload is part of the script's state/identity: for replay/lockstep, the script set (path + AST/source hash + API version) is recorded in the snapshot/replay header; a reload during a recorded run either bumps generation in the header or is blocked during replay. Two peers running different script versions must fail fast on header mismatch, not diverge silently.
4. **Scripted inputs are part of the replay log.** A scripted flight/combat sequence is quantised to substeps (`cutscenes.md` §1): the script produces a per-substep `ShipIntent`/command stream from `(snapshot state, sim_step, deterministic PRNG)`; `docs/research/determinism.md` §7's input log records `external_accel` per substep. A script that samples wall-clock or frame delta, reads `Transform`/render state, or depends on how many substeps ran in a frame is rejected by the replay test.
5. **Persistence and load.** Script vars, quest/flags, and content spec version/seed live in snapshot sections; on load, scripts are compiled and definitions re-registered before the first substep, with stable generation order so `BodyId`s match. A snapshot does not save VM frames — it saves authoritative game state; a script mid-hook is never saved.

**The determinism trap, stated plainly:** the easy, wrong design binds `get_time()` to real time, runs hooks in `Update` with variable frame delta, iterates a `HashMap`, and swaps scripts whenever the watcher fires. That game is flyable but unreplayable, non-lockstep, and behaves differently on a 30 fps vs 144 fps machine. The correct design gives scripts a fixed-step clock and sim state only, drains commands at substep boundaries, and treats the script generation/version as recorded run metadata.

### D6 — Error reporting and safety posture

Adopt `docs/research/script-errors.md` §0–§5 as the implementation contract: one normalized `ScriptError` record (`script`, `generation`, `phase`, `position`, `message`, `hint`, `raw`); render as `file:line:col  message` + source excerpt + caret + hint; strict-variables compile catches undefined variables/modules; heuristic unknown-function lint warns; runtime errors report at call site, de-duplicate with repeat counts, skip the failing call, and never cancel other hooks or the physics step; per-script status HUD in dev; release logs only. The golden rule — a bad script never crashes the game, never pauses the simulation, never replaces a working script — is enforced by keep-last-good, `Result`-not-panic at every boundary, resource limits, sandboxed bindings, and substep-isolated swaps. Open details (`docs/research/script-errors.md` §8: exact entry-point list/arities, production vs smoke operation limits, editor click-to-jump vs excerpt-only, `print()` visibility) are resolved in implementation and recorded in `docs/script-bindings.md`; the ADR does not pin them beyond the defaults above.

### D7 — Consequences and verification

**Positive:** designers can tune flight/combat, define scenes/triggers/quest hooks and fix scripts with edit-and-save, no rebuild/restart; engine stays scripting-agnostic and rhai-free; VM/loader/reload/error machinery is reusable by a second game; reload failures degrade to last-good; deterministic scripted inputs compose with replay, snapshots and future lockstep.

**Negative / costs:** adds `rhai` to the game-side dependency graph (not engine/physics) and a fourth workspace crate; Rhai is dynamic so unknown bindings/type errors can surface at runtime (mitigated by lint + console); scripts cannot keep VM-local state across reload unless persisted through bindings; web builds ship scripts without file-watch hot reload; content scripts are a new attack surface bounded by sandbox/limits/descriptor table, not zero risk; the existing scaffold needs targeted corrections (fixed-step scheduling, sim clock, API header/hooks, full v1 bindings, demo wiring).

**Acceptance (headless where possible):**

- `cargo tree -p stellar-engine` has no `rhai`/`stellar-scripting`; `cargo tree -p stellar-scripting` has no `stellar-demo`/`stellar-physics` runtime dependency beyond engine (and no demo content); `stellar-physics` has no Bevy/rhai.
- Hot-reload test: watch a temp asset tree (or inject `AssetEvent<ScriptAsset>`), modify a good script → registry generation bumps, no restart; write a parse error → old AST still runs, error has `file:line:col` + excerpt, `⚠ last-good` status; fix and save → new generation loads and error clears; first-ever broken script → hooks are inert no-ops, game continues; delete → hooks removed.
- Determinism test: from a snapshot, run a scripted-intent scenario for N substeps twice with same AST hash → bitwise identical state; run the same script under two different frame-cadence schedules (e.g. 1 vs 7 substeps per frame) → bitwise identical state; assert no binding exposes wall clock/OS RNG; reload at substep boundary → either old or new generation for each whole substep, never both.
- Binding tests: each v1 binding has a descriptor (name, arity/type, mutation classification) and a unit test; v1 surface covers queries, flight tuning/intent, combat, scene/spawn, triggers, quest/dialogue hooks, HUD, persistence, deterministic PRNG; forbidden knobs (`StepConfig`, `G`, transform/render state, I/O) are absent and an error is returned if attempted.
- Sandbox tests: no `import`/filesystem/network; operation/call-level limits terminate runaway loops as catchable errors; malformed args return errors, never panic; mutex poisoning handled without panic.
- Designer-error tests per `docs/research/script-errors.md` §7; wasm build compiles and loads bundled scripts without watcher; demo runs with scripting plugin and a sample script without regressing existing headless tests, screenshots, or perf budget.
- API version check: script declaring unsupported `api=` is rejected at compile with a clear error and keeps last-good; additive binding addition does not bump major; binding rename/removal requires doc/migration.

**Deferred / follow-ups:** `docs/research/scripting.md` reconciliation (not on disk at writing); Rhai custom types vs map/array argument conventions; final hook list/arities and operation limits; editor click-to-jump integration; quests/dialogue/factions implementation (research briefs exist; scripting surfaces hooks only); cutscene scripted-intent integration (`docs/research/cutscenes.md`); online lockstep script-version handshake (ADR-0009) once networking lands; ship-module scripts (ADR-0010) once modules are implemented.
