# Research brief: Game-side scripting language and hot reload

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the script binding API (engine) and the first
script plugin / content pack (demo/game). Subordinate to ADR-0001 (crate
split) and to the scripting item in `requirements.md`. Where this brief and
those documents disagree, they win and the disagreement is flagged.

Inputs read: `requirements.md` (game-side scripting; "Engine exposes a
binding API; the game layer owns the VM and reload"; "most foreseeable
content knobs exposed"; hot reload without a code build/restart, ADR-0013 —
not yet written), `docs/adr/0001-crate-split.md` (three crates;
`stellar-physics` Bevy-free and portable to GPU/WASM; demo content out of
the engine).

Current state (verified, not assumed): **no scripting exists.** No VM
dependency (`rhai`, `mlua`, `pyo3`), no `Script*` type, and no ADR-0013 in
any crate. The names `bevy_rhai` / `bevy_lua` on crates.io do **not** give
a ready-made integration (see §4) — do not plan on them.

---

## 0. Recommendation in one paragraph

Use **Rhai** (`rhai`, pure Rust), owned by the **game/demo crate**, behind a
small VM-agnostic binding API defined in `stellar-engine`. Rhai is the only
candidate that is simultaneously pure Rust (no C runtime to link, vendor,
or cross-compile), `no_std`/WASM-native, sandboxed *by construction* with
first-class resource limits, and panic-free by design — all properties the
physics kernel's portability goal (ADR-0001) and a single-binary launcher
build need. Lua via `mlua` is faster and more familiar to game authors but
is a C library (LuaJIT/Luau) whose sandbox only exists for Luau, and whose
WASM build needs a WASI C runtime; PyO3 embeds CPython under a GIL, ships
a Python DLL/interpreter, has no sandbox at all, and has no supported
`wasm32-unknown-unknown` target. Rhai's interpreter is the slowest of the
three, which is acceptable because scripts must never run in the physics
hot loop (§5, §6). If author familiarity or script throughput later
becomes the binding constraint, `mlua`+Luau is the designated fallback —
the binding API is written so the VM can be swapped without touching
content or engine systems.

---

## 1. Where the VM lives (crate placement, from ADR-0001 + requirements)

```text
crates/stellar-physics   # NO VM. Pure Rust, no I/O. Scripts never call
                         # into it directly; bindings translate to plain
                         # data (f64 / DVec3 / ids) at the engine boundary.
crates/stellar-engine    # VM-agnostic binding API only: a ScriptHost /
                         # binding-signature trait, value/error types,
                         # "script may request X" effect types. No
                         # `rhai` dependency here.
crates/stellar-demo      # First game: depends on `rhai`, owns the
                         # ScriptPlugin, the AssetLoader for .rhai, the
                         # file-watch reload, and all binding
                         # registrations. A second game reuses the
                         # engine API with its own VM/plugin if wanted.
```

This is not a stylistic preference: `requirements.md` explicitly assigns
VM ownership to the game layer, and ADR-0001 forbids game content (and by
extension a game-chosen interpreter) in `stellar-engine`, while
`stellar-physics` must stay free of Bevy *and* of any I/O. A `rhai`
dependency in `stellar-engine` would also break the headless, fast
`cargo test -p stellar-physics` / no-window CI story if it ever leaked.

**Determinism / networking constraint (load-bearing).** Scripts produce
*requests and intents*, never direct mutations of `PhysicsWorld`, ECS
components, or quest state. A script call returns a typed effect
(spawn-request, thrust override, event handler result) that an engine
system applies in fixed order at a substep boundary — the same
"scripted inputs, not state edits" discipline as cutscenes, and the same
reason a dedicated-server / lockstep model (ADR-0009) can replay or
validate content. Consequences: no `&mut World` in a binding, no script
access to `Entity`/`BodyId` handles (stable string ids only, resolved at
apply time), no randomness or wall-clock inside scripts (pass a seeded
`rng` / sim-time value in via the scope), and no script calls inside the
integrator. See `docs/research/determinism.md`.

---

## 2. Comparison

| Criterion | Rhai | Lua via `mlua` (5.1–5.5 / LuaJIT / Luau) | Python via PyO3 |
|---|---|---|---|
| **Implementation** | Pure Rust, few deps (`smallvec`, `thin-vec`, `num-traits`, `ahash`, …) [1] | Safe-ish Rust API over a **C** interpreter; `vendored` builds Lua from C source at build time [2] | Rust bindings over the **CPython C API**; links/loads `libpython` / `python3X.dll` [3] |
| **Speed (script eval)** | AST-walker: 1M iterations ≈ 0.14 s on a 2.6 GHz VM [1]; optional `grain` bytecode VM ≈ 1.8–2× faster [1]. WASM ≈ 30% slower than native [4] | Fastest of the three in practice; LuaJIT is a JIT, Luau is a fast bytecode VM. `mlua` itself adds `lua_pcall` safety overhead at every C-API call [2] | CPython is a mature, fast interpreter, but every Rust↔Python crossing pays GIL attach + `extract`/`cast` conversion cost [5] |
| **Binding cost** | `register_fn` / getters-setters / custom types; clonable Rust values pass via `Scope` with no trait impls [1] | `UserData`, `Function`, serde conversion; rich but borrow/lifetime rules are the sharpest edge in `mlua` | `#[pyclass]`/`#[pyfunction]`; most ergonomic for Python-side types, but `Python<'_>` must be threaded through every call |
| **Sandboxing** | Sandboxed by construction: script sees only its own environment; a non-`mut` `Engine` cannot mutate anything [6]. No `os`/`io`/`package` to strip — there is none | Plain Lua 5.x stdlib is **not** safe: `os.execute`, `io`, `package`, `dofile`/`loadfile` give host access [7]. `Lua::sandbox` exists **only for Luau** [2]; for 5.x you must manually delete/override globals and trust your stripping | **None.** Python can `import os`, `subprocess`, `socket`, … Any script is arbitrary host code. Isolation = OS process/container, not the VM |
| **DoS / runaway limits** | First-class: `set_max_operations` (default **0 = unlimited** — must be set), `set_max_call_levels`, `set_max_string_size`/`array`/`map`, `set_max_variables`, progress callback to abort [8][9] | Luau: allocation limits + VM interrupt hook (Roblox watchdog pattern) [7]. Lua 5.x via `mlua`: hook-based instruction counting only if you wire it; no built-in per-script budget | No per-script budget. `signal.setitimer` is unreliable from Rust threads; a runaway script holds the GIL and freezes the game |
| **Panic safety** | "Don't Panic" guarantee: any panic outside documented panic APIs is a bug [9]; passes Miri [1] | Panics in Rust callbacks are caught and turned into Lua errors, but `mlua` itself is a large amount of `unsafe` over the C API and admits "almost certainly bugs still lurking" [2] | Panics unwind across the C API boundary unless handled; PyO3 documents `Ungil`/panic-handling care. CPython itself is C |
| **WASM** | First-class: WASI and `wasm32-unknown-unknown` (+ `wasm-bindgen`), `no_std` too, full engine < 400 KB [4]. File/module loading unavailable — scripts must be embedded or supplied as strings, which fits the reload design (§6) | Possible but heavy: Lua 5.1–5.5/Luau need a **WASI SDK C runtime** (`wasm32-wasip1/p2`, or `wasm32-unknown-unknown` + WASI C runtime, shared allocator, Wasm exceptions); **LuaJIT and Luau-JIT unsupported** [10] | No supported `wasm32-unknown-unknown` build: needs a hand-built CPython-for-WASM (e.g. `wlr-libpy` experiments) [11]. Treat as desktop-only |
| **no_std / embedded** | Yes [1] | No (C + libc/WASI) | No |
| **Errors for non-programmers** | Typed `Err` variants, every one carrying a `Position` (line:col) — `ErrorFunctionNotFound`, `ErrorMismatchDataType`, `ErrorVariableNotFound`, … [12]. Still Rust-flavoured wording; needs a translator layer (§3) | Runtime errors are strings (`attempt to call a nil value`, `attempt to index a nil value`); structured info only via `debug.traceback`/`debug.getinfo`, which Luau deliberately restricts [7]. `mlua::Error` wraps them | **Best raw tracebacks** (file:line, chained exceptions) and the most familiar to programmers — but the audience here is *content designers*, not Python programmers, and every error may need GIL/PyErr unwrapping |
| **Author familiarity / ecosystem** | New language, JS+Rust-like syntax, no package ecosystem — everything is a binding we write | Huge game-dev familiarity (Roblox/Luau, Factorio, World of Warcraft addons, …), huge ecosystem of stdlib idioms | Best libraries and data tooling; authors can write real programs, not just content |
| **Distribution** | Static, one binary — fits the launcher/auto-update requirement | Static if `vendored`; otherwise a system Lua/JIT library to locate at runtime | Must ship/find a Python interpreter + DLL, version-pin it, and ship `libpython` (PyOxidizer-style packaging) |
| **Threading** | `sync` feature makes `Engine: Send + Sync`; immutable `Engine` is re-entrant [1]. `Lua`/`Python` handles are not freely `Send` (opt-in `send` feature / GIL attach per thread) [2] | | |

**Benchmark honesty note.** `script-bench-rs` benchmarks `mlua` (Lua 5.5,
Luau), `rhai`, Boa, Koto, Roto, QuickJS and Wasm runtimes including
Rust-interop cost, but publishes results as an image for one machine
(macOS / Apple M5 Max) [13]. Do not quote numbers from it without
re-running it on Linux; the qualitative ordering (LuaJIT/Luau > CPython
per-op > Rhai AST-walker, with Rhai's `grain` closing part of the gap)
is consistent with each project's own docs. For Stellar, script speed
only matters if a script runs per substep — which §1 forbids. Measure
again only if profiling says otherwise.

---

## 3. Error messages for non-programmers

All three VMs report *where* something failed; none reports it in
designer language. The deliverable is a translation layer in the game
crate, identical regardless of VM:

1. **Capture position + source excerpt.** Rhai errors carry a `Position`
   [12]; keep the script's source lines next to its AST so a failure can
   render `station.rhai:14:9` plus the offending line with a caret.
   Lua/Python positions must be parsed out of the error string /
   traceback — one more reason to prefer Rhai's structured errors.
2. **Translate codes, don't leak internals.** Map
   `ErrorFunctionNotFound("spawn_station")` → *"You called
   `spawn_station`, but no such function is available in this script.
   Did you mean `spawn_station_at`?"* (offer near-miss binding names),
   `ErrorMismatchDataType` → *"`thrust` needs a number, but got a string
   (`\"fast\"`)."* Never show `Dynamic`, `Scope`, `Entity`, or `BodyId`.
3. **Fail visibly, keep playing.** A bad edit must not crash or wedge the
   game: keep the last-good script set (§6), surface the error in the
   in-game console / editor, and log the raw VM error for developers.
   In production (no file watcher), a failing script is disabled with a
   HUD-free log line, not a modal.
4. **Validate before the player can hit it.** The reload pipeline
   smoke-runs every script's `validate()` / entry points against a
   dry-run scope (§6) so most errors surface at save time, not in flight.

---

## 4. How Bevy games do it — and why there is no crate to reuse

Checked on crates.io (2026-era registry state):

- **`bevy_rhai` 0.3.0** — 134 lines of Rust, last published **2022-04-23**,
  against a Bevy version that no longer exists. Dead; do not depend on it.
- **`bevy_lua` 0.0.1** — a 7-line **name reservation** ("This crate is
  reserved for the Bevy Engine project", 2020-08-14), not an implementation.
  `bevy_scripting` is the same kind of stub. There is no maintained
  `bevy_lua` / `bevy_rhai` to adopt.
- Real Bevy scripting therefore means **hand-rolling a thin plugin over
  the raw VM** (`rhai` / `mlua`), exactly as this brief assumes: a
  `ScriptPlugin` that registers bindings, a `ScriptAsset` loader, and a
  system that invokes script entry points from `PreUpdate`/`Update`.
  Budget ~one plugin, not a dependency. (The `bevy_rhai` idea — expose
  the `Engine` as a `Resource` — is the right shape; the crate is not.)

What Bevy *does* provide for reload is the asset system (§6):

- `AssetPlugin` + the `file_watcher` feature (backed by
  `notify-debouncer-full`) makes the `AssetServer` detect disk changes,
  reload the asset, mutate `Assets<T>`, and emit `AssetEvent::<T>::Modified`
  (plus `Added`/`Removed`/`LoadedWithDependencies`) [14][15].
- `watch_for_changes_override` toggles watching at runtime; `file_watcher`
  is **desktop-only** and is a compile error on Wasm [16].
- Caveat for scripts: `AssetEvent::Modified` mutates the asset *in place*
  for all users of the handle [14]. That is fine for meshes/textures and
  wrong for scripts, which need the previous version to keep running
  until the new one validates (§6). So use the event as a *trigger*, not
  as the storage: load the new source, compile/validate off the main
  thread, then atomically swap the compiled set.

---

## 5. Reload architecture: re-read + re-register, never live patch

### Decision

**Re-read the file, recompile a fresh AST, rebuild the binding
registration from scratch, validate, then atomically swap the whole
script set.** No live patching of a running VM, no mutating globals in
place, no swapping function pointers under a running script.

Why not live patching:

- **Rhai ASTs are immutable once compiled** [1]; a "patch" is a recompile.
  Compiling is cheap (parse + optimize), so recompile everything.
- **Lua global mutation races**: `mlua` shares one `Lua` state; editing
  globals while a coroutine/thread runs can observe half-updated tables,
  and `Lua::sandbox` state changes are global [2][7]. Per-file states
  (one `Lua` per script) fix the race but cost a VM per file.
- **Python module reload** (`importlib.reload`) re-executes module code
  against stale class identities — the classic "old and new class are
  different types" bug. Avoid entirely.
- **State loss is the real cost of re-registration**, and it is handled
  by design: script-local variables die with the old AST, so *all*
  durable script state lives Rust-side in a `ScriptState` keyed by
  stable script id, passed in via the scope on every invocation. Reload
  then changes *behaviour*, never *progress* (quest flags, economy
  tweaks, station config survive an edit).

### Pipeline

```text
disk edit
  └─ notify-debouncer-full (via bevy `file_watcher`)
       └─ AssetServer reloads ScriptAsset (source text only)
            └─ AssetEvent<ScriptAsset>::Modified{id}   (trigger only)
                 └─ script_reload_system (PreUpdate, debounced ~150 ms,
                    coalesce bursts; skip if same content hash)
                      ├─ read source from Assets<ScriptAsset>
                      ├─ AsyncComputeTaskPool:  compile (Engine::compile)
                      │                        + validate (below)
                      ├─ success ──► ArcSwap<ScriptSet>  ──► swap at
                      │              schedule boundary; old Arc drops
                      │              when last in-flight call finishes
                      │              (callers hold Arc<ScriptSet>)
                      │              emit ScriptReloaded { id, version }
                      └─ failure ──► keep last-good ScriptSet untouched
                                     emit ScriptReloadFailed { id, diag }
                                     (diag = translated, §3)
  └─ next script invocation uses the new Arc<ScriptSet>
```

Validation (all must pass before swap; any failure = last-good stays):

1. **Parse/compile** on a *separate, immutable, limit-bounded* `Engine`
   (`set_max_operations`, call-depth, string/array/map caps set
   explicitly — the defaults allow unlimited operations [9]).
   Compiling on one `Engine` and running on another with different
   restrictions does not enforce the restrictions [17], so compile and
   run with the same configured instance.
2. **Static export check**: the script must define the entry points its
   manifest declares (`on_event`, `update`, `validate`, …) and may only
   call registered binding names — catch typos at reload, not in flight.
3. **Dry-run smoke**: invoke `validate()` (if defined) against a
   throwaway scope seeded with a fixture state, with `max_operations`
   set low. It must return without error and must not touch real state
   (dry-run scope has no world bindings — only pure helpers).
4. **Content-hash + version**: store a monotonically increasing
   `script_version` per id; systems that cache by version invalidate
   exactly on swap.

Invariants: the swap is a single `ArcSwap` store — readers never see a
half-built set; a call already executing finishes on the old `Arc`;
reload work never blocks the render/physics threads beyond the swap;
`max_operations` + a progress callback bound every invocation, so a
hot-edited infinite loop degrades to one error, not a hang.

WASM: no `file_watcher` [16]. Scripts are embedded (`include_str!` /
embedded asset source) or fetched and compiled the same way; the
pipeline from `compile` onward is identical, only the trigger differs.

---

## 6. Content-script examples (Rhai, proposed binding API)

Binding names below are a **proposal**, not existing code. Rules applied
throughout: scalar `f64` arguments at the boundary (converted to
`DVec3`/f64 physics types engine-side — never expose `glam`/`bevy` types
to scripts), stable string ids, effects returned to Rust, no `print`-only
side effects in shipped content. Syntax is standard Rhai
(`fn`, `let`, `const`, `for`, `if`, string interpolation) [1].

### 6.1 Spawn a station

```rhai
// content/stations/trading_post.rhai
// Runs once, when the station is first requested (e.g. on quest start).
fn spawn() {
    // id, x, y, z (metres, barycentric), radius_m, faction
    let id = station::spawn("station.trading_post", 0.0, 180000.0, 0.0,
                            900.0, "faction.neutral");
    if id == "" {
        print("spawn: refused — name already in use or position blocked");
        return false;
    }
    station::set_dock_radius(id, 1200.0);
    station::add_service(id, "trade");
    station::add_service(id, "repair");
    return true;
}
```

Rust side: `station::spawn` is a *request* — it records a spawn effect
with the resolved id; the engine spawns the body/station at a substep
boundary and only then do follow-up calls succeed. An empty-string
return (or a `throw`) is a validation failure, not a crash.

### 6.2 Tweak thrust (flight model knob)

```rhai
// content/ships/hauler_thrust.rhai
// Called by the ship system once per ship at spawn and on reload.
// Returns a plain map; the engine applies it as a ShipConfig override.
fn tune(ship_class) {
    if ship_class == "hauler" {
        return #{
            thrust: 42_000.0,        // newtons
            max_delta_v: 0.0,        // 0 = unrestricted (Newtonian)
            spool_up_s: 0.35,
            burn_efficiency: 0.9,
        };
    }
    return #{}; // no override: use the data-file defaults
}
```

The engine reads this map into its own config struct and validates the
keys/types; unknown keys are reload errors (§5), so a typo like
`thrustt` fails loudly in the editor instead of silently doing nothing.

### 6.3 Quest trigger (event handler)

```rhai
// content/quests/first_contact.rhai
// Registered under the stable id "quest.first_contact".
fn on_event(event, state) {
    // `state` is the Rust-owned ScriptState for this quest (persisted);
    // `event` is a plain map: { kind: "docked", target: "station.x", ... }
    if event.kind == "docked" && event.target == "station.trading_post"
       && state.stage == 0 {
        state.stage = 1;
        quest::complete_objective("quest.first_contact", "arrive");
        quest::give_item("token.first_contact", 1);
        dialogue::start("dlg.first_contact.intro");
        return true;
    }
    if event.kind == "hail" && event.from == "ship.courier"
       && state.stage == 1 {
        state.stage = 2;
        faction::reputation("faction.neutral", 5);
        return true;
    }
    return false;
}
```

Note what is absent: no `Entity`, no physics access, no quest-state
mutation except through the `quest::` / `faction::` request bindings and
the Rust-owned `state` map. Reloading this file mid-quest changes the
handler but `state.stage` survives, because state lives Rust-side.

---

## 7. Risks, traps, and exit criteria

1. **The trap: default limits are off.** `set_max_operations(0)` is the
   *default* (unlimited) [8][9]; `unchecked` disables all limits. A
   content loop can hang the game on first edit if limits are not set
   in one central `build_engine()` — there must be exactly one place
   that constructs the `Engine`, and tests must assert its limits.
2. **AST/Engine mismatch.** Restrictions are enforced at compile time;
   running an AST compiled on a permissive `Engine` on a restricted one
   does not re-check [17]. Compile and run with the same instance.
3. **Scripts as a determinism hole.** Any direct world mutation, host
   clock, or unseeded RNG in a script breaks replay, lockstep, and
   save/load (see §1). Review bindings like physics APIs.
4. **In-place `AssetEvent::Modified` semantics** (§4) tempt loading the
   AST as the asset itself; keep assets as source text and swap compiled
   sets via `ArcSwap`.
5. **WASM feature drift.** `file_watcher` is desktop-only [16] and Rhai
   loses file/module APIs on WASM [4]; keep the trigger pluggable and
   the compile/validate/swap path target-independent.
6. **Lua fallback trigger.** Revisit `mlua`+Luau only if (a) measured
   script CPU is a real frame cost after `grain` + invocation budgets,
   or (b) authors overwhelmingly prefer Lua. Then: Luau only (for
   `Lua::sandbox`), vendored, WASI-only for WASM, and re-verify the
   binding API — do not dual-run both VMs.
7. **PyO3 exit.** Reconsider only for a desktop-only, Python-authored
   content pipeline with an OS-level sandbox. Not for this engine's
   WASM/no_std goals.

**Acceptance for ADR-0013 (next step, not this brief):** pin `rhai`
version + features (`sync`, `serde`, `grain` decision), the binding
trait surface, `ScriptAsset` loader, `ArcSwap` reload system, and a
headless test proving a bad edit keeps last-good behaviour and a good
edit swaps atomically. No engine code is written by this brief.

---

## Sources

1. Rhai — README / features (pure Rust, deps, 1M-iteration figure,
   `grain` 1.8–2×, WASM/`no_std`, Don't-Panic, `Scope`):
   <https://github.com/rhaiscript/rhai>
2. `mlua` — README (Lua 5.1–5.5/LuaJIT/Luau, `vendored`, safety/`lua_pcall`
   overhead, panic handling, `Lua::sandbox` Luau-only):
   <https://github.com/mlua-rs/mlua>
3. PyO3 user guide — performance, FAQ (GIL, `libpython` distribution):
   <https://pyo3.rs/main/performance.html> ·
   <https://pyo3.rs/main/faq.html>
4. Rhai Book — WebAssembly build (< 400 KB, ≈30% slower, file/module
   APIs unavailable): <https://rhai.rs/book/start/builds/wasm.html>
5. PyO3 — GIL / extraction cost notes (performance guide, §3 above).
6. Rhai Book — Sand-Boxing (immutable `Engine`, sandboxed by
   construction): <https://rhai.rs/book/safety/sandbox.html>
7. Luau — Embedding a sandboxed Luau VM (`os`/`io`/`package` removal,
   interrupt hook, memory limits): <https://luau.org/sandbox>
8. Rhai Book — Safety & Protection / Maximum Number of Operations
   (default unlimited): <https://rhai.rs/book/safety/>
9. Rhai `api/limits.rs` — `set_max_operations`, `set_max_call_levels`,
   `set_max_string_size`/`array`/`map`, `set_max_variables`:
   <https://docs.rs/rhai/latest/src/rhai/api/limits.rs.html>
10. `mlua` `docs/wasm32.md` (WASI SDK, `wasm32-wasip*`,
    `wasm32-unknown-unknown` + WASI C runtime; LuaJIT/JIT unsupported):
    <https://github.com/mlua-rs/mlua/blob/main/docs/wasm32.md>
11. PyO3 WASM: cross-compiling `wasm32-unknown-unknown` out of scope /
    requires hand-built CPython for WASM (e.g. `wlr-libpy`):
    <https://github.com/PyO3/pyo3/discussions/2306> ·
    <https://wasmlabs.dev/articles/python-wasm-rust/>
12. Rhai `types/error.rs` — typed errors all carrying `Position`:
    <https://docs.rs/rhai/latest/src/rhai/types/error.rs.html>
13. `script-bench-rs` (mlua/rhai/boa/… benchmark harness, image-only
    results): <https://github.com/khvzak/script-bench-rs>
14. Bevy `crates/bevy_asset/src/lib.rs` — hot reloading via
    `AssetServer`, `file_watcher`, `watch_for_changes_override`,
    in-place mutation caveat.
15. Bevy `crates/bevy_asset/src/event.rs` — `AssetEvent::{Added,
    Modified, Removed, LoadedWithDependencies}`.
16. Bevy `crates/bevy_asset/src/io/mod.rs` — `file_watcher` does not
    work on Wasm.
17. Rhai Book — Engine options (AST compiled on one `Engine`, run on
    another with different configuration): <https://rhai.rs/book/engine/options.html>
18. crates.io registry API — `bevy_rhai` 0.3.0 (2022-04-23, 134 LOC),
    `bevy_lua` 0.0.1 / `bevy_scripting` 0.0.1 (2020 name reservations):
    <https://crates.io/api/v1/crates/bevy_rhai> ·
    <https://crates.io/api/v1/crates/bevy_lua>
