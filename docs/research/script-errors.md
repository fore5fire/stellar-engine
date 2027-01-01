# Research brief: Script error reporting for content designers (Rhai)

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of the game-layer scripting / hot-reload system
(ADR-0013, when written) and the first content designers. Subordinate to
the frozen contracts in ADR-0001 (crate split), ADR-0007 (versioned
snapshot sections), ADR-0003 (integrator / determinism), and
`requirements.md` (scripting requirement, line 46).

Inputs read: `requirements.md` (line 46), `docs/architecture.md`,
`docs/research/cutscenes.md` (§3 scripted inputs, §8 determinism),
`docs/research/determinism.md`, `docs/research/dialogue-schema.md`
(validation-before-load precedent), ADR-0001, ADR-0003, ADR-0007.
`docs/adr/0013-scripting-hot-reload.md` and
`docs/research/scripting.md` **do not exist yet** (checked 2027-01-01);
this brief is written so it can be folded into ADR-0013 without
re-litigating the error model. Where ADR-0013 later disagrees, this
brief's error-reporting sections win on presentation, ADR-0013 wins on
reload mechanics.

Current state (verified, not assumed): **no scripting exists.** No
`rhai` dependency, no VM, no file-watcher reload, no binding API in
any crate. This brief specifies the *error surface* only: what a
designer sees, when, and what the game guarantees when a script is
wrong. The VM, binding registry, and watcher are specified elsewhere
(ADR-0013 / `scripting.md`); this brief only constrains them.

---

## 0. Recommendation in one paragraph

Every Rhai error is rendered as **file:line:column + one source line +
a caret + a plain-language message + a hint**, never as a Rust
`Debug` dump. Errors split into two classes with different gates:
**compile-time** errors (syntax, undefined variables/modules under
strict-variables mode, duplicate definitions) are caught by a
lint/validate step on every reload and **block the swap** — the
previous good compiled script keeps running; **runtime** errors
(unknown function/binding, wrong argument type, out-of-bounds, a
`throw`) cannot always be known until the script runs, so they are
reported at the call site, throttled, and the failing call is skipped
— the game never stops. A dev-only **script console / hot-reload HUD**
shows, per script, whether the live version is current, stale
(last-good), or broken, and lists recent errors. The golden rule, from
which everything else follows: **a bad script never crashes the game,
never pauses the simulation, and never replaces a working script.**

---

## 1. The error model

### 1.1 One internal representation, many presentations

All script failures — parse, lint, runtime — are normalised at the
game-layer boundary into one designer-facing record before they touch
any UI:

```
ScriptError {
    script:    PathBuf,          // content-relative, e.g. scripts/combat.rhai
    generation: u64,             // hot-reload generation this error belongs to
    phase:     Compile | Lint | Runtime,
    position:  Option<(u32 line, u32 col)>,  // 1-based; None only if Rhai
                                             // reports Position::NONE
    severity:  Error | Warning,
    message:   String,           // designer-facing, §2
    hint:      Option<String>,   // "did you mean …?" / fix suggestion, §2
    raw:       String,           // original Rhai Display/Debug, for the log only
}
```

Rules:

- `raw` is **never** shown in the HUD or console by default. It is
  written to the normal application log for developers. The HUD shows
  `message` + `hint`; the console shows `raw` only behind a "raw"
  toggle.
- The record is data, not a panic payload. Every VM entry point
  returns `Result<_, Box<EvalAltResult>>` (Rhai's own convention) and
  the reload/eval boundary converts it. There is no `unwrap()`,
  `expect()`, or `panic!` on any path that touches script input.
- Errors carry the script's **path and generation**. An error from a
  superseded generation is stale by definition and must not overwrite
  the status of the current one (§4).
- A `Position` is Rhai's own `line()` / `position()` accessors:
  1-based line, 1-based character position (the position accessor
  returns `None` at the start of a line), 16-bit resolution
  (65 535 lines / chars per line — a non-issue for content scripts,
  but do not enable Rhai's `no_position` feature, which would erase
  all positions) [1][2]. The column shown to designers is this
  *character* position, not a byte offset and not a tab-expanded
  display column; §2.3 handles rendering accordingly.

### 1.2 Compile-time vs runtime: the gate

| Phase | Caught by | Blocks reload? | Designer sees |
|---|---|---|---|
| Syntax / lexing (`ParseErrorType`) | `Engine::compile` | **Yes** | Parse error, §2.2 |
| Undefined variable / module (`VariableUndefined`, `ModuleUndefined`) | `Engine::compile` under strict-variables mode | **Yes** | "did you mean" error, §2.2 |
| Duplicate / malformed definition, `break` outside loop, … | `Engine::compile` | **Yes** | Parse error, §2.2 |
| Unknown function / binding | Runtime only (see §1.3) | No | First call reports it, §2.4 |
| Wrong argument / return type | Runtime only | No | Type error at call site, §2.4 |
| Index / bounds / arithmetic / `throw` | Runtime only | No | Runtime error, §2.4 |
| Operation / call-level / stack limits | Runtime safety limits (§5.2) | No | "Script stopped: too long / recursed too deep", §2.4 |

Compile errors are *always* detectable before any script body runs
(Rhai compiles to an `AST` first; `eval_ast` runs a pre-compiled
AST) [3]. Runtime errors are not: Rhai function dispatch is
overloaded by name + argument types, so whether a call resolves
depends on runtime types, and whether an index is in bounds depends
on runtime data [4]. Any design promising "all errors on save" is
lying about the second class; the honest split above is the spec.

### 1.3 Why unknown *bindings* cannot be fully compile-checked

Rhai deliberately has no "strict functions" mode: multiple Rust
functions can share one name with different argument types, so call
validity depends on runtime argument types and is unknowable at
compile time [4]. The lint step (§3) therefore does a **heuristic**
unknown-function check against the binding registry (warning, not
error) and the runtime check is authoritative. Undefined *variables*
and *modules*, by contrast, **are** compile-checked when
`Engine::set_strict_variables(true)` is on — Rhai moves them from
runtime `ErrorVariableNotFound` to parse-time `VariableUndefined`,
which is exactly what a designer wants on save [4][5]. Strict mode
must be on for every content script; the only variables a script may
use before definition are those pre-seeded in the external `Scope`
(the engine's provided constants, §3.2).

---

## 2. Designer-facing messages

### 2.1 Format

Every error renders the same way, in console, HUD, and log:

```
scripts/combat.rhai:14:9  Unknown function: set_thrust
    14 |   set_thrust(ship, "fast");
         |   ^^^^^^^^^
    hint: did you mean `apply_thrust`? Bindings are listed in
          docs/script-bindings.md; run `script bindings` in the console.
```

- Header: `path:line:col  <message>` — one line, grep-able.
- Source excerpt: the offending line, prefixed with its number and a
  `|` gutter, followed by a caret line aligned under the position.
  If the position is `NONE` (or the line cannot be read back), omit
  the excerpt and caret rather than inventing one.
- Hint line, only when one exists. A hint that guesses wrong is
  worse than no hint; hints are emitted only by the explicit
  rules in §2.2–§2.4 (nearest-name suggestion within edit distance
  ≤ 2, case-insensitive match, known binding with similar name).
- The caret marks the *character* position Rhai reports. With tabs
  in the source, expand tabs to 4 spaces in both the excerpt and the
  caret line so they stay aligned; with multi-byte characters, count
  characters, not bytes.

This mirrors Rhai's own `rhai-run` error printer (source line +
underlined position) [6], generalised from a CLI to a file-tagged
record.

### 2.2 Parse errors → friendly messages

Mapping for `EvalAltResult::ErrorParsing(ParseErrorType, Position)`.
The first column is the Rhai variant; the second is what the designer
sees. Only common cases get bespoke wording; the tail maps to a
generic "Syntax error" with the raw text preserved in `raw`.

| Rhai `ParseErrorType` | Designer message | Hint |
|---|---|---|
| `VariableUndefined(name)` (strict mode) | `Unknown variable: 'z'` | nearest defined variable / Scope constant, if any |
| `ModuleUndefined(name)` (strict mode) | `Unknown module: 'foo' — import it first` | `import "…" as foo;` if a module of that name exists in the registry |
| `UnexpectedEOF` | `Script ends unexpectedly — a statement, string, or bracket is not closed` | Show the last line; no name guess |
| `BadInput(LexError)` | `Unexpected character or text: <lex detail>` | — |
| `UnknownOperator(op)` | `Unknown operator: '<op>'` | Did you mean `==`, `!=`, `&&`, `||`? (operator table) |
| `MissingToken` / `MissingSymbol` / `ExprExpected` | `Expected <thing> here` | — |
| `MismatchedType(want, got)` | `Expected a <want> here, but found a <got>` | — |
| `DuplicatedVariable(name)` / `VariableExists(name)` | `Variable '<name>' is already defined` | Rename one, or remove the earlier `let` |
| `DuplicatedProperty(name)` | `Property '<name>' is defined twice in this map` | — |
| `FnDuplicatedDefinition(name, argc)` / `FnDuplicatedParam` | `Function '<name>(…)' is already defined` | — |
| `FnMissingName` / `FnMissingParams` / `FnMissingBody` / `WrongFnDefinition` | `Function definition is incomplete` | `fn name(args) { … }` |
| `ForbiddenVariable(name)` / `Reserved(name)` | `'<name>' is a reserved name and cannot be used` | Pick another name |
| `AssignmentToConstant(name)` | `Cannot assign to constant '<name>'` | Use `let` for a variable, or change the value where it is defined |
| `LoopBreak` | `'break' is only allowed inside a loop` | — |
| `ExprTooDeep` / `TooManyFunctions` / `LiteralTooLarge` | `This expression / file is too large for the script engine` | Split the script or simplify the expression |
| anything else | `Syntax error: <raw>` | — |

### 2.3 Positions for parse errors

Parse errors carry a `Position` just like runtime errors [7].
Render them identically to §2.1. For `UnexpectedEOF` the position is
at end-of-input; render the last line with the caret at end of line
and say "script ends here" — do not print an empty excerpt.

### 2.4 Runtime errors → friendly messages

Mapping for `EvalAltResult` variants other than `ErrorParsing`.
Unwrap nested errors first: `ErrorInFunctionCall` and `ErrorInModule`
wrap the *inner* error with the function/module name and the
position of the call site [7]. Display the inner error's message,
with a chain prefix naming where it happened:

```
scripts/combat.rhai:22:5  Unknown function: thrust
    in call to update(ship) at scripts/combat.rhai:22
```

| Rhai `EvalAltResult` | Designer message | Hint |
|---|---|---|
| `ErrorFunctionNotFound(sig)` | `Unknown function: <name>` | Nearest binding/script function (edit distance ≤ 2); check spelling and argument count |
| `ErrorVariableNotFound(name)` | `Unknown variable: '<name>'` | Strict mode should have caught this at compile time; if seen, the script was compiled without it — treat as a bug, still show position |
| `ErrorPropertyNotFound(name)` | `Unknown property: '<name>'` | List the properties valid for this map type, if the binding registry knows them |
| `ErrorIndexNotFound(idx)` / `ErrorArrayBounds(n, i)` / `ErrorStringBounds` / `ErrorBitFieldBounds` | `Index <i> is out of range (only <n> element(s))` | Guard with `len()` / `in` before indexing |
| `ErrorMismatchDataType(want, got)` | `Expected a <want>, but got a <got>` | e.g. "pass a number, not a string"; show the call line |
| `ErrorMismatchOutputType(want, got)` | `Function returned a <got>, but a <want> is required` | — |
| `ErrorIndexingType(type)` | `Cannot index into a <type>` | Use the right accessor for this type |
| `ErrorModuleNotFound(name)` | `Module '<name>' is not loaded` | Check the `import` path / module registration |
| `ErrorUnboundThis` | `'this' is not bound here` | Only usable inside a method / bound script |
| `ErrorAssignmentToConstant` / `ErrorNonPureMethodCallOnConstant` | `Cannot change constant '<name>'` | — |
| `ErrorArithmetic(msg)` | `Arithmetic error: <msg>` (e.g. division by zero) | Guard the divisor |
| `ErrorFor` | `Cannot loop over this value — it is not iterable` | Loop over an array / map / range |
| `ErrorTooManyOperations` | `Script stopped: it ran too long (operation limit)` | Simplify the loop; see §5.2 |
| `ErrorStackOverflow` / `ErrorTooManyVariables` / `ErrorTooManyModules` | `Script stopped: too much recursion / too many variables or modules` | Check for a function calling itself without a stopping condition |
| `ErrorTerminated` / `ErrorDataRace` / `ErrorSystem` / `ErrorCustomSyntax` / `ErrorDataTooLarge` | `Script stopped unexpectedly: <raw>` | "If this repeats, report it — this is an engine problem, not a script typo" |
| `ErrorRuntime(value)` (`throw`) | `Script threw: <value>` | Designer-authored error; print the thrown value verbatim |
| `ErrorDotExpr(name)` | `Cannot access '<name>' this way` | Use the binding's documented accessor |

### 2.5 Severity

- **Error**: the script (or one call) did not run as written.
  Blocks the reload swap (compile phase) or skips the call (runtime).
- **Warning**: lint heuristic only (unknown function name not in the
  registry but possibly defined by the script itself, unused
  variable). Never blocks, never replaces last-good, shown in the
  console and as a `⚠` on the HUD row. Warnings must be few and
  precise; a warning that fires on every save trains designers to
  ignore all of them.

---

## 3. Lint / validate step on reload

Reload is not "compile and hope". Every file change runs the same
pipeline, in order; the first failing gate stops the pipeline and
the last-good AST stays live.

1. **Debounce + read.** Coalesce watcher events (designers' editors
   write atomically or in several chunks); hash the new bytes and
   skip if unchanged. Read errors (file deleted mid-edit, permission)
   are reported as a reload failure, not a script error, and do not
   change the live script.
2. **Compile.** `Engine::compile` (or `compile_with_source` where
   available) with the script path as the source name, strict-variables
   mode on, and a validation `Scope` pre-seeded with exactly the
   constants/variables the engine guarantees at runtime (§3.2).
   Any `ErrorParsing` → `ScriptError{phase: Compile}` → keep last-good.
3. **AST lint.** Walk the compiled AST and check what compilation
   cannot:
   - *Unknown function heuristic*: collect every call site name;
     flag names that are neither (a) a registered binding, (b) a
     function defined in this script, (c) a builtin, nor (d) a
     function-pointer call. Severity: **warning** (§1.3 — overloads
     and fn-pointers make this heuristic, not proof). Report the
     call-site position from the AST node, not a guessed line.
   - *Entry-point contract*: if the script is declared as a hook
     (e.g. `on_update`, `on_hit`), require that function to exist
     with the documented arity. Missing entry point is an **error**
     (the script would silently do nothing — the worst failure
     mode for a designer). This check belongs to the binding/hook
     registry, not to Rhai.
   - *No-op detection* (optional, debug only): a hook whose body is
     empty produces a warning, not an error.
4. **Swap.** Only on full pass: atomically replace the live AST for
   that script, bump its generation, record the new file hash, and
   emit a `ScriptReloaded` event (HUD: `✓ loaded`). Swap happens at
   a frame boundary, never inside a simulation substep (ADR-0003) —
   a half-swapped script must never observe half-updated state.
5. **Optional smoke run (debug builds only).** After a successful
   swap, optionally invoke entry points once against **stub**
   bindings that return inert defaults and a fresh throwaway scope,
   with a tight operation limit. A smoke-run runtime error is
   reported as `phase: Runtime` but does **not** roll back the swap
   (the script may legitimately fail only on real game state). The
   smoke run must never call real bindings: it exists to catch
   "compiles but immediately throws on every call" mistakes, not to
   exercise game logic. Ship builds skip it entirely.

### 3.1 Validation-on-save vs runtime errors — the designer's contract

- **On save (reload):** syntax, undefined variables/modules, and
  entry-point contracts are guaranteed caught. If the HUD shows
  `✓ loaded`, the script *compiles* and its hooks exist. Nothing
  stronger is promised.
- **At runtime:** unknown functions, wrong types, bad indexes, and
  thrown values surface at the first call that triggers them, in
  the console, with position. The call is skipped; the rest of the
  frame proceeds. A script that fails only under rare game states
  (e.g. an empty array) will therefore be found by playing, not by
  saving — say so in the bindings documentation.
- **Never** claim a green HUD means "no errors". The HUD states
  exactly what was checked: `✓ compiled` vs `✓ compiled + smoke OK`.

### 3.2 The provided Scope is part of the error contract

If the validation Scope and the runtime Scope disagree, strict mode
produces false "unknown variable" errors (or hides real ones). The
set of pre-seeded constants/variables is therefore a versioned,
documented list (e.g. `dt`, `time`, engine constants), owned by the
binding registry, and the same list feeds both compile and runtime.
Adding a provided variable is a non-breaking change; removing one
breaks every script that used it — treat it like a breaking API
change.

---

## 4. Script console and hot-reload status HUD

Dev builds only (feature-gated; release builds write the same records
to the log and show nothing). Non-modal, never pauses the simulation,
never blocks input except through its own explicit focus. Toggle with
a debug key binding (e.g. `` ` `` / F3 — final key is the input
mapping's, not this brief's).

### 4.1 Status HUD (per script)

One row per tracked script, worst state wins:

```
scripts/combat.rhai      ✓ loaded   gen 7   12 ms
scripts/npc_patrol.rhai  ⚠ last-good gen 3  —  broken at 14:9
scripts/docking.rhai     ✕ broken   (no good version yet)
scripts/ambient.rhai     … reloading
```

- `✓ loaded` — current file compiled and swapped; shows generation
  and last reload duration (compile+lint time, ms).
- `⚠ last-good` — reload failed; the generation shown is the one
  still running. This is the single most important state: the
  designer must see at a glance that *the game is running their
  older script*, not their new one.
- `✕ broken` — no good version has ever loaded; the script's hooks
  are inert (no-op stubs, §5.1).
- `… reloading` — debounce/compile in flight. Transient; never
  sticky. If a reload takes > 250 ms, show it explicitly — a stuck
  row is a bug to report.
- Selecting a row (or clicking an error in the console) shows the
  error's excerpt + hint beneath the HUD, and, if an external editor
  integration exists, offers "open at line". Without an editor
  integration, the excerpt is the fallback — the HUD must never
  require an editor to be useful.

### 4.2 Console

- Ring buffer, capped (e.g. 200 entries); newest first. Each entry:
  `HH:MM:SS  path:line:col  message` + expandable excerpt/hint +
  `raw` behind a toggle.
- Filter by script path and by phase (Compile / Lint / Runtime).
  Clear button. Copy-as-text for bug reports (includes `raw`).
- **De-duplication:** identical `(script, generation, phase,
  position, message)` runtime errors are collapsed to one entry
  with a repeat count (`× 41`) and a last-seen timestamp. A script
  in a per-frame hook that throws on every frame must not flood the
  buffer or the log — but the first occurrence and the count are
  preserved.
- Throttling is per error identity, not global: a *new* error type
  always appears immediately. Never throttle compile errors.
- `print()` / `debug()` output from scripts goes to the console as
  `out` entries (position attached), distinct from errors, so a
  designer can `print` their way through a bug without polluting
  the error list.

### 4.3 What the HUD must not do

- Not pause, slow, or freeze the game; not steal focus on error.
- Not show raw Rust errors, backtraces, or `EvalAltResult` variant
  names in its default view.
- Not hide the `⚠ last-good` state behind a single global "scripts
  OK" light. Per-script rows only.
- Not persist error state across a successful reload: a fixed script
  clears its row's error immediately on swap.

---

## 5. The golden rule: a bad script never crashes the game

**A bad script never crashes the game, never pauses the simulation,
and never replaces a working script.** This is a hard requirement,
not an aspiration, and it is enforced at five independent layers —
any one alone is insufficient:

1. **Keep-last-good.** Compile/lint failures never touch the live
   AST (§3). A script with no good version runs no-op hook stubs:
   the game calls the same entry points, they return immediately,
   and gameplay continues without the script's behaviour. Missing
   behaviour is visible; a crash is not acceptable.
2. **Result, not panic, at every boundary.** Rhai reports script
   failures as `Result`/`Box<EvalAltResult>`; the boundary converts
   them to `ScriptError` and continues [7]. Binding functions
   registered with the engine follow the same rule: validate
   arguments, return an error `Dynamic` / `Err` instead of panicking
   on bad input from a script. A binding panic is a host bug, and
   the reload/eval boundary is the one place a `catch_unwind` guard
   is justified as a last resort — its only job is to log and keep
   the last-good script, never to hide the failure from the console.
3. **Resource limits.** Scripts run under `set_max_operations`,
   `set_max_call_levels`, and a stack-depth limit, so an infinite
   loop or runaway recursion terminates as a catchable
   `ErrorTooManyOperations` / `ErrorStackOverflow` instead of
   hanging the frame [8]. Limits are generous for real content and
   tight for the §3 smoke run; exceeding them is reported as a
   script error with position, not as a freeze. (Operation counts
   are coarse-grained, not wall-clock guarantees [8] — the limits
   bound CPU per call, they do not make a hostile script safe; the
   binding surface is the actual sandbox.)
4. **Sandboxed surface.** By default Rhai has no file system, no
   network, no process access — capabilities exist only for what
   the binding registry registers [9]. Do not register generic I/O
   bindings for content scripts. Script errors therefore cannot
   corrupt saves or the filesystem; the worst a script can do is
   produce wrong game behaviour, which is what the console is for.
5. **Isolation in time and state.** Reload swaps happen between
   frames/substeps (§3, step 4), and a runtime error in one script
   does not cancel other scripts' hooks or the physics step. A
   failing hook is skipped for that invocation only; the next frame
   retries with the same (still-broken) script, so fixing the file
   and saving recovers with no restart — that recovery loop is the
   entire point of hot reload.

Consequences for implementers, stated plainly: any code path where
a script error can `unwrap`, panic, abort the frame, or leave the
live AST pointing at a partially-valid script is a bug against
this brief, regardless of how "unlikely" the trigger looks.

---

## 6. Worked examples

### 6.1 Undefined variable (strict mode, caught on save)

Script `scripts/npc_patrol.rhai`:

```rhai
let speed = 12.0;
let heading = speed * patrol_radius;   // patrol_radius never defined
```

HUD: `⚠ last-good gen 3 — broken at 3:24`. Console:

```
scripts/npc_patrol.rhai:3:24  Unknown variable: 'patrol_radius'
    3 | let heading = speed * patrol_radius;
      |                     ^^^^^^^^^^^^^^
    hint: did you mean 'speed'? Check the spelling, or add a `let`
          before this line.
```

The previous generation keeps running. Fix, save, `✓ loaded gen 4`.

### 6.2 Unknown binding (runtime only — the §1.3 case)

```rhai
fn on_update(ship) {
    apply_thrust(ship, "forward");   // no such binding; engine has `thrust`
}
```

Compiles fine (function calls are not checked statically [4]).
First `on_update` call:

```
scripts/combat.rhai:4:5  Unknown function: apply_thrust
    4 |     apply_thrust(ship, "forward");
      |     ^^^^^^^^^^^^
    hint: did you mean `thrust`? See docs/script-bindings.md.
```

The call is skipped; `on_update` continues after it if written so.
De-duplicated to `× N` while the typo persists.

### 6.3 Wrong type (runtime)

```rhai
fn on_hit(ship, damage) {
    set_shield(ship, "high");        // binding expects a number
}
```

```
scripts/combat.rhai:2:20  Expected a number, but got a string
    2 |     set_shield(ship, "high");
      |                    ^^^^^^^
    hint: `set_shield` takes a number — pass e.g. 50.0, not "high".
```

### 6.4 Out-of-bounds index (runtime, state-dependent)

```rhai
let target = squad[3];   // squad has 2 members this frame
```

```
scripts/npc_patrol.rhai:7:18  Index 3 is out of range (only 2 element(s))
    7 | let target = squad[3];
      |              ^^^^^^^^
    hint: check `3 < len(squad)` (or `3 in squad`) before indexing.
```

This is the class that only playing finds — §3.1 says so, and the
console's repeat count is how the designer sees it happen in the
field rather than in testing.

### 6.5 Script-thrown error (designer-authored)

```rhai
if fuel <= 0.0 { throw "out of fuel"; }
```

```
scripts/ambient.rhai:6:24  Script threw: out of fuel
    6 | if fuel <= 0.0 { throw "out of fuel"; }
```

Thrown values are printed verbatim; a `throw` is a legitimate
control-flow error the designer wrote, not a bug in the message
layer.

---

## 7. Acceptance tests (headless)

- Parse error on reload: live AST unchanged, HUD shows
  `⚠ last-good` with the old generation, error record has correct
  `file:line:col` and excerpt.
- Strict-mode undefined variable: reported at compile time, not
  first call; runtime `ErrorVariableNotFound` path still handled
  for scripts compiled without strict mode.
- Unknown function / wrong type / out-of-bounds: first call
  reports with position; subsequent identical errors de-duplicate
  with a repeat count; the frame completes and other hooks run.
- Infinite loop: terminates via the operation limit as a script
  error; frame time stays bounded; last-good script still live.
- First-ever load is broken: hooks are no-ops, game runs, HUD
  shows `✕ broken`.
- Fix-and-save recovery: correcting the file swaps in the new
  generation, clears the error, no restart.
- Error inside a called script function: message names the inner
  error and the call-site chain (`ErrorInFunctionCall` unwrapped).
- Position `NONE` (e.g. a binding-originated error): renders
  without excerpt/caret, does not crash the formatter.
- Release build: no HUD; errors still logged; last-good semantics
  identical.

---

## 8. Open questions for ADR-0013 / `scripting.md`

1. Which entry-point / hook names and arities are required per
   script kind? (Needed for the §3 entry-point lint.)
2. Exact operation / call-level / stack limits for production
   scripts vs the smoke run.
3. Is there an editor integration for click-to-jump, or is the
   excerpt-only HUD the v1 contract?
4. Should `print()` output be visible in the HUD console by default
   or only under a verbosity toggle?

---

## 9. Sources

Project sources are cited inline above (`requirements.md` line 46;
ADR-0001, ADR-0003, ADR-0007; `docs/research/cutscenes.md`,
`docs/research/determinism.md`, `docs/research/dialogue-schema.md`).
ADR-0013 and `docs/research/scripting.md` do not exist yet — see
the header note.

External references consulted:

- Rhai, *EvalAltResult* (docs.rs, `rhai` latest) — variant list,
  payloads, positions, `unwrap_inner` / `position` helpers, and
  non-exhaustive warning. Supports §1.1, §2.4.
  <https://docs.rs/rhai/latest/rhai/enum.EvalAltResult.html>
- Rhai, *ParseErrorType* (docs.rs, `rhai` latest) — parse-variant
  list and strict-mode-only variants (`VariableUndefined`,
  `ModuleUndefined`). Supports §2.2.
  <https://docs.rs/rhai/latest/rhai/enum.ParseErrorType.html>
- Rhai, *Position* (docs.rs, `rhai` latest) — 1-based line and
  character position, `None` at line start, 16-bit limits,
  `no_position` feature erasing positions. Supports §1.1, §2.1.
  <https://docs.rs/rhai/latest/rhai/struct.Position.html>
- Rhai Book, *Compile a Script (to AST)* — `Engine::compile` →
  `AST`, `eval_ast` / `run_ast` on pre-compiled ASTs, compile-time
  vs runtime split. Supports §1.2, §3.
  <https://rhai.rs/book/engine/compile.html>
- Rhai Book, *Strict Variables Mode* — `set_strict_variables`
  moves undefined-variable/module errors to compile time, and why
  no "strict functions" mode is possible (overloading). Supports
  §1.2, §1.3, §2.2, §3.
  <https://rhai.rs/book/engine/strict-var.html>
- Rhai, `src/bin/rhai-run.rs` (`eprint_error`) — reference
  presentation: source line + position marker under the error.
  Supports §2.1.
  <https://github.com/rhaiscript/rhai/blob/main/src/bin/rhai-run.rs>
- Rhai Book, *Maximum Number of Operations* and *Limiting Run
  Time* — `set_max_operations` (default unlimited), coarse-grained
  operation counting, progress/termination callbacks. Supports
  §5.2.
  <https://rhai.rs/book/safety/max-operations.html>
  <https://rhai.rs/book/safety/progress.html>
- Rhai Book, *Register a Rust Function* — bindings via
  `Engine::register_fn`; capabilities exist only when registered.
  Supports §5.2 (binding contract), §5.3.
  <https://rhai.rs/book/rust/functions.html>
