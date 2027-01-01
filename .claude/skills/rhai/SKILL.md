---
name: rhai
description: Write and debug Rhai scripts for the Stellar Engine game layer (hot-reloadable content scripting). Use when creating or editing .rhai scripts, ScriptingPlugin bindings, or diagnosing script load/reload errors.
---

# Rhai scripting for Stellar

Scripts live in the **game layer** (`crates/stellar-demo/scripts/`), never in
the engine. They are hot-reloaded via Bevy's AssetServer file watching:
edit a `.rhai` file, save, and the game re-parses and atomically swaps the
script registry — **no rebuild, no restart**. A bad script logs an error and
the previous version keeps running. Design docs: `docs/adr/0013-scripting-hot-reload.md`,
`docs/research/script-bindings.md`, `docs/research/script-errors.md`,
`docs/research/script-determinism.md`.

## Language facts (Rhai 1.x)

- Syntax is JS-like: `let x = 42;`, `if x > 0 { ... }`, `for i in 0..10 { ... }`,
  functions `fn name(a, b) { ... }`, arrays `[]`, maps `#{}`.
- Types: `int` (i64), `float` (f64), `bool`, `string`, `array`, `map`,
  `()` (unit), and custom registered types. **No null** — use `()` or a
  sentinel. String interpolation: `"value is ${x}"`.
- Safe mode is ON: no filesystem, no process access, no unsafe. Do not try
  to work around it.
- Errors carry line/column positions — surface them verbatim to designers.

## Rules (non-negotiable)

1. **Scripts run only in the fixed-step physics schedule**, never in render
   `Update`. No wall-clock, no `rand()` — use the seeded `script_random()`
   binding. Determinism is a feature, not a nicety.
2. **Bindings that mutate physics** (thrust, spawn, mass) go through the
   engine binding API and are applied at the next substep boundary, never
   immediately from a script call.
3. **Never crash the game from a script.** Parse errors and strict-mode
   undefined variables/modules block the reload swap; runtime errors are
   caught per-script and logged. If a script would panic, it is a bug in
   the binding, not the script.
4. Scripts are **content, not code**: no engine imports, no `use` of Rust
   types. Everything a script touches comes through the binding API.

## Binding API (v1 — verify against `docs/research/script-bindings.md`)

```rhai
// Flight
set_thrust_scale(1.5);          // multiplier on base thrust
set_boost_multiplier(4.0);
set_damping(0.02);

// Bodies (returns () if not found — check before use)
let b = get_body("Veyra");
if b != () { print(b.position); }   // position is an array [x, y, z] (f64)

// Scenes / warp
load_scene("pocket");
set_warp(10.0);

// Events (registered once, fire per substep)
on_contact("on_impact");
on_dock("on_docked");
on_enter_radius("Veyra", 1.0e6, "on_near_veyra");

// HUD
hud_message("Welcome to the pocket system");
set_objective("Dock with the station");
```

Custom types are passed as maps/arrays at the boundary; do not assume Rust
struct access from scripts.

## Example: quest trigger

```rhai
fn on_enter_radius(name, dist) {
    if name == "Veyra" && dist <= 1.0e6 {
        hud_message("Approaching Veyra");
        set_objective("Orbit Veyra");
    }
}
```

## Workflow

- Edit the `.rhai` file, save, watch the game log for `script reloaded`
  (or the error with line/col). Never rebuild the game for a script change.
- Validate scripts headlessly: `cargo test -p stellar-scripting` runs the
  parse/validate suite over `crates/stellar-scripting/examples/*.rhai`.
- When a script needs a capability that does not exist, **extend the
  binding API** (engine) with a better primitive — do not teach designers
  workarounds in script.

## Anti-patterns

- `while` loops with unbounded iteration (add a guard; scripts are
  sandboxed but CPU is shared).
- Storing state in script globals across reloads — state lives in the
  snapshot/engine, scripts are re-run from a checkpoint on reload.
- Calling physics-mutating bindings from HUD/render code paths.
