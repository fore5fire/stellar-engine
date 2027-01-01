# Research brief: Starlark (`starlark-rust`) for content scripting

Status: decision-grade recommendation, research only. No engine code.
Audience: implementer of the content-definition loaders (engine) and the
scripting plugin (game layer). Subordinate to ADR-0001 (crate split),
`docs/research/scripting.md`, `docs/research/dialogue-schema.md`, and
`docs/research/quests.md`. Where this brief and those documents
disagree, they win and the disagreement is flagged.

Inputs read: `crates/stellar-scripting/` (Rhai already implemented),
`docs/research/{scripting,script-bindings,dialogue-schema,quests}.md`,
the `starlark-rust` README and crate docs, the Starlark spec
(`bazelbuild/starlark`), and independent runtime benchmarks.

Current state (verified, not assumed): **Rhai is already adopted and
wired** (`crates/stellar-scripting`, `rhai = "1"`, `ScriptAsset` +
hot reload, binding API v1). Dialogue and quests are already specced
as **JSON graphs** (`dialogue-schema.md`, `quests.md`). No `starlark`
dependency exists anywhere in the workspace. This brief therefore
answers one question: does Starlark earn a *second* scripting layer
for content definitions, on top of Rhai + JSON?

---

## 0. Recommendation in one paragraph

**Do not add Starlark now.** Keep Rhai for behaviour (events, combat
tweaks, hot-reloaded imperative scripts — it is already built) and
keep JSON for content definitions (dialogue, quests, scenes — already
specced, validated at load, cached immutable). Starlark's genuine
strength is *declarative, deterministic, load-once content* — exactly
what JSON already covers for Stellar — and its one structural edge
over JSON (computation inside a definition: loops, conditionals,
shared helpers via `load()`) is real but not yet a demonstrated need.
The cost of the second language is large: a ~3.5 MB crate with ~40
transitive dependencies, +5.6 MiB stripped binary, ~6.6 MiB idle RSS,
an API the upstream README explicitly does not stabilise between
releases, no Bevy or game precedent found, and a non-`no_std`
`std`-only codebase. Revisit only if content authors demonstrably
need computed definitions; then use the load-once / freeze path in
§5, pinned to one version, and re-measure on Linux + `wasm32`.

The float concern that motivated this brief is **no longer a
blocker** (§2): current `starlark-rust` (0.14.x) implements
IEEE-754 `f64` floats natively, including binding unpacking.
Floats were the old Starlark limitation; they are not the reason to
reject this crate — cost and duplication are.

---

## 1. What the crate is

`starlark` (crates.io, 0.14.3 at time of writing) is Meta's Rust
implementation of the Starlark language — the deterministic,
Python-inspired configuration language used by Bazel, Buck, and
Buck2 (whose rule language it is). It is a large, mature, fuzz-tested
project with a linter, LSP server, and debugger, but it is built for
build systems, not games: the README's two stated non-goals are
*API stability between releases* ("we do not aim for API stability
between releases, preferring to iterate quickly") and minimal
dependencies ("we do not aim for minimal dependencies"). The
workspace ships as six crates (`starlark`, `starlark_syntax`,
`starlark_map`, `starlark_derive`, `starlark_lsp`, `starlark_bin`),
with the main crate pulling in `num-bigint`, `regex`, `dashmap`,
`blake3`, `serde_json`, and more (~40 dependencies, 3.5 MB of source,
~28 s average docs.rs build). Only 43 crates depend on it, and the
notable dependents are build tooling (`starlark_lsp`, `pyoxidizer`,
`tugger`), not games. **No Bevy integration and no game embedding
was found** — the only in-repo wasm example is a bare REPL demo
(`starlark_js_example`). [1][2][3]

## 2. Float verdict: supported, not integer-only

The "classic Starlark is integer-only" premise is outdated. The
current Starlark spec defines `float` as an IEEE 754 double,
with `/` yielding float, mixed int/float arithmetic, and `float()`
conversion. `starlark-rust` implements it fully:

- `starlark/src/values/types/float/float.rs`: `StarlarkFloat` over
  `f64`, with formatting, comparison, hashing.
- `UnpackFloat(f64)`: binding parameters accept **int or float**
  (`1` and `1.0` both unpack to `1.0`), so a `#[starlark_module]`
  function taking `UnpackFloat` needs no conversion ceremony.
- Caveats only: division/remainder by zero is a dynamic error;
  int→float conversion fails if the (arbitrary-precision) int is
  too large; NaN comparisons are spec-special (all NaNs compare
  equal and greater than any non-NaN float).

So physics-flavoured content values (`thrust_scale = 1.25`,
`range_m = 450.5`) are first-class in Starlark. The JSON/serde
fallback in §6 is therefore an *ergonomics/validation* choice, not a
workaround for a missing feature. [4][5][6]

## 3. API shape

The embedder's surface, per the crate-root docs (verified against
`starlark/src/lib.rs` on `main`):

1. **Parse**: `AstModule::parse(filename, source, &Dialect)`.
   `Dialect::Standard` follows the spec; `Dialect::Extended` (or
   field overrides, e.g. `enable_types`) turns on extensions such
   as type annotations and top-level statements.
2. **Globals**: `Globals::standard()` for the spec stdlib, or
   `GlobalsBuilder::new().with(my_module).build()` to add host
   functions.
3. **Run**: `Module::with_temp_heap(|module| { let mut eval =
   Evaluator::new(&module); eval.eval_module(ast, &globals) })`.
   `Evaluator` is where limits, loaders, print handlers, and
   `eval.extra` (host state, downcast by bindings) live.
4. **Bindings**: `#[starlark_module]` on a function taking
   `&mut GlobalsBuilder`; inner functions become Starlark-visible,
   with typed Rust parameters (`i32`, `String`, `UnpackFloat`,
   `Value`, …) and `anyhow::Result` returns. Host types that live
   in Starlark itself need the heavier `StarlarkValue` trait +
   `#[starlark_value]`.
5. **Call back**: `eval_function(value, args, kwargs)` calls a
   Starlark `def` from Rust; `Module::freeze_named(...)` freezes a
   module for reuse via `load()` (frozen values are `Send`/`Sync`).

Notably, there is **no `Eval` type** in current releases — the
historical name in many blog posts. The entry points are
`AstModule` + `Module` + `Evaluator`. Also notable: the crate
extends the spec with recursion and top-level `for` (the spec
forbids both), which helps content generation but weakens the
"finite execution by construction" guarantee — limits (§4) are
therefore mandatory, not optional. [7]

## 4. Sandbox guarantees

Strong by construction, with two host-policy holes to close:

- **No I/O by default.** No filesystem, network, or process
  builtins exist. `load("x.star")` fails until the host installs a
  `FileLoader` (`eval.set_loader(...)`) — importing is a host
  capability, not a language feature.
- **Deterministic and hermetic** (spec): same input, same output;
  `print` goes through a `PrintHandler`, and the default handler
  writes to **stderr** — set `eval.set_print_handler(...)` in a
  game so content can't spam the console.
- **Resource limits on the `Evaluator`**: `set_max_callstack_size`,
  `set_max_heap_size`, `set_max_tick_count`, plus
  `set_check_cancelled` for cooperative cancellation. These are
  the DoS controls; the crate does not bound execution without
  them once recursion/top-level statements are enabled.
- **Freezing** makes evaluated modules immutable and shareable
  across threads — the right shape for "parse once, use forever"
  content.

Residual risks: creating circular data structures can stack-overflow
(upstream README, known limitation); `#[starlark_module]` bindings
are arbitrary Rust and escape the sandbox entirely if given
capabilities — the same rule as Rhai bindings in
`crates/stellar-scripting/src/bindings.rs`. [4][7][8]

## 5. Minimal example (Rust + Starlark)

Adapted from the crate's own docs.rs "enhanced JSON" example (§3),
showing a content definition that computes a value and hands
plain data (including floats) to the host via `eval.extra`:

```rust
use std::cell::RefCell;
use starlark::any::ProvidesStaticType;
use starlark::environment::{GlobalsBuilder, Module};
use starlark::eval::Evaluator;
use starlark::syntax::{AstModule, Dialect};
use starlark::values::Value;
use starlark::values::none::NoneType;

// Host side: collect one JSON string per `quest(...)` call.
#[derive(Debug, ProvidesStaticType, Default)]
struct Store(RefCell<Vec<String>>);

impl Store {
    fn add(&self, x: String) { self.0.borrow_mut().push(x); }
}

#[starlark_module]
fn stellar_content(builder: &mut GlobalsBuilder) {
    fn quest(def: Value, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        eval.extra.unwrap()
            .downcast_ref::<Store>().unwrap()
            .add(def.to_json()?); // Value -> JSON, floats included
        Ok(NoneType)
    }
}

fn load_quests(source: &str) -> anyhow::Result<Vec<String>> {
    let ast = AstModule::parse("content.star", source.to_owned(), &Dialect::Standard)?;
    let globals = GlobalsBuilder::new().with(stellar_content).build();
    let store = Store::default();
    Module::with_temp_heap(|module| {
        let mut eval = Evaluator::new(&module);
        eval.set_max_heap_size(1 << 20)?;
        eval.set_max_tick_count(1_000_000)?;
        eval.extra = Some(&store);
        eval.eval_module(ast, &globals)
    })?;
    Ok(store.0.into_inner())
}
```

```starlark
# content.star — declarative, computed at load, frozen afterwards.
def haul_quest(ship_class, payout_per_tonne):
    return {
        "id": "veyra_dock.haul_offer",
        "kind": "haul",
        "ship_class": ship_class,
        "payout_per_tonne": payout_per_tonne,   # float, fine
        "thrust_scale": 1.25,
        "waypoints": [{"name": "veyra_dock", "range_m": 450.5}],
    }

quest(haul_quest("freighter", 12.5))
```

The Rust side then deserialises each JSON string into a typed
`QuestDef` with serde and validates it — the same validation gate
`dialogue-schema.md` specifies for JSON, with Starlark only adding
the `def`/loop computation *before* that gate.

## 6. Float workaround (not needed, but the safe pattern anyway)

Because floats are native, no scaling trick (e.g. millistars) is
required. The pattern above — `Value::to_json()` → `serde_json::Value`
→ typed Rust struct — is still the recommended extraction path:

- It preserves exact `f64` through the same `serde_json` the
  workspace already uses (`float_roundtrip` enabled in the root
  `Cargo.toml`), so float round-tripping is identical to the
  existing JSON content path.
- It keeps Starlark values out of the engine: bindings receive a
  `Value` only at the `emit`/`quest` boundary, and everything
  downstream is plain Rust data — consistent with ADR-0001's
  "scripts never touch physics types directly".
- Direct binding parameters should use `UnpackFloat(f64)` (§2),
  which also accepts bare ints, so content authors need not write
  `1.0` for whole-number quantities.

## 7. Wasm verdict: possible, unproven for this project

- **It builds for `wasm32`**: the 0.10.0 changelog entry is
  "Make it work on 32 bit architectures, including WASM"; 0.14
  fixed a WASM `Instant::now()` panic; `rustyline` (the REPL
  dependency) is gated behind `cfg(not(target_arch = "wasm32"))`,
  so wasm builds drop it. The repo's `starlark_js_example` builds
  and serves a wasm REPL. [9][10]
- **But support is opportunistic, not guaranteed.** GitHub issue
  #109 ("WASM / JS Support", open since 2024) was answered only
  with "presumably if you compiled it with the WASM target it
  should be possible, but I've never done so" — no CI target,
  no documented wasm build, no `no_std` story (the crate is
  `std`-only; contrast Rhai, which advertises WASM and `no_std`
  as first-class targets). [11]
- **Cost on wasm is unmeasured.** The independent benchmark below
  measured ~6.6 MiB idle RSS and +5.6 MiB stripped binary on
  macOS; wasm32 wasm size and heap behaviour for this crate have
  no published numbers. Given Bevy `webgl2` is already a workspace
  target, Starlark would need a `cargo check --target
  wasm32-unknown-unknown` smoke test plus a wasm size measurement
  before any adoption decision. Verdict: **plausible, not
  demonstrated** — Rhai's wasm story is strictly better
  evidenced. [12]

## 8. Performance

Only one independent, like-for-like measurement set was found
(macOS arm64, rustc 1.98.1, `starlark` 0.14 vs `rhai` 1.26 —
**Linux numbers do not exist; re-measure before locking anything**):

| Metric | Starlark | Rhai |
|---|---|---|
| Create evaluator | 2,709 ns | 66,476 ns |
| Eval trivial (`1+1`, parse+run) | 1,620 ns | **549 ns** |
| 1000-line source parse+run | 842 µs | **460 µs** |
| Integer loop, 10⁶ iterations | **18.1 ms** | 34.5 ms |
| Idle RSS | 6.58 MiB | 2.88 MiB |
| Stripped binary delta | +5.6 MiB | +2.6 MiB |
| Peak RSS, 10⁶-iteration loop | **45.2 MiB** (scales with loop count) | 3.60 MiB (flat) |

Reading: Starlark is faster per iteration in a tight loop but
slower to parse, much heavier idle, and its heap retains
per-iteration values (peak RSS grew 7.6 → 8.9 → 45.2 MiB across
the loop sweep). For Stellar this profile fits *load-once content
evaluation* (parse cost paid once, result frozen) and fits
*per-frame behaviour* poorly — which is Rhai's job anyway.
No benchmark suggests Starlark is a throughput win for content
loading either: JSON parsing is orders of magnitude cheaper than
either interpreter, and Starlark only beats JSON when definitions
actually compute something. [12]

## 9. Content vs behaviour, concretely for Stellar

| Use | Verdict | Why |
|---|---|---|
| Scenes / dialogue / quests as data | **JSON today; Starlark only if definitions need computation** | JSON graphs are already specced with closed condition/effect enums and load-time validation. Starlark adds `def`/loops/`load()` sharing (e.g. one `haul_quest()` helper for 20 variants) — valuable only if authoring pain shows up. |
| Balance tuning (combat, economy) | **Starlark-plausible, Rhai-adequate** | Numeric tables with derived values (e.g. falloff curves) are natural Starlark; but Rhai binding API v1 already stages tuning values at substep boundaries. |
| Events, combat tweaks, hot reload | **Rhai, keep** | Imperative handlers, mutation, live reload during play. Starlark's model is evaluate-then-freeze; there is no hot-reload precedent and freezing fights mutation. |
| Determinism-sensitive sim input | **Neither in the hot loop** | Already the rule in `scripting.md`: scripts never run inside physics. Starlark's determinism is a genuine plus for *content generation* (seeded, reproducible packs) if that need arises. |

## 10. If revisited: adoption checklist

1. Pin one `starlark` version (upstream API churns between minor
   releases — budget a rebase per bump).
2. `cargo check --target wasm32-unknown-unknown` + wasm size
   measurement; confirm `rustyline` stays gated out.
3. Linux benchmark re-run (RSS + parse) against the table in §8.
4. Scope strictly to load-once content: set heap/tick/call-stack
   limits, no `FileLoader` unless a curated allow-list, freeze
   every module, extract via `to_json()` → typed serde structs.
5. One language for the author-facing surface of each artefact
   type: do not let the same quest be expressible in JSON, Rhai,
   and Starlark.

---

## Sources

1. `starlark-rust` README — canonical repo, Buck2 dependency,
   API-stability and dependency non-goals, circular-structure
   stack-overflow caveat. https://github.com/facebook/starlark-rust
2. crates.io `starlark` — version 0.14.3, 43 dependents,
   Apache-2.0. https://crates.io/crates/starlark
3. crates.io `starlark` 0.14.2 `Cargo.toml` — ~40 dependencies;
   `rustyline` gated `cfg(not(target_arch = "wasm32"))`.
   https://docs.rs/crate/starlark/0.14.2/source/Cargo.toml
4. Starlark spec — determinism/hermeticity, `float` type (IEEE 754
   double), division/float rules, no user types/exceptions.
   https://github.com/bazelbuild/starlark/blob/master/spec.md
5. `starlark/src/values/types/float/float.rs` — `StarlarkFloat`
   (`f64`) implementation.
   https://github.com/facebook/starlark-rust/blob/main/starlark/src/values/types/float/float.rs
6. `starlark/src/values/types/float/unpack.rs` — `UnpackFloat`
   accepts int or float. https://github.com/facebook/starlark-rust/blob/main/starlark/src/values/types/float/unpack.rs
7. `starlark/src/lib.rs` crate docs — `AstModule`/`Module`/
   `Evaluator` example, `#[starlark_module]` bindings, `emit` →
   `to_json()` pattern, `load()` + freeze, `Dialect` extensions.
   https://docs.rs/crate/starlark/latest/starlark/
8. `starlark/src/eval/runtime/evaluator.rs` —
   `set_max_callstack_size`, `set_max_heap_size`,
   `set_max_tick_count`, `set_check_cancelled`,
   `set_print_handler`, `eval.extra`.
   https://github.com/facebook/starlark-rust/blob/main/starlark/src/eval/runtime/evaluator.rs
9. `starlark-rust` CHANGELOG — 0.10.0 "Make it work on 32 bit
   architectures, including WASM"; 0.14 WASM `Instant::now()` fix.
   https://github.com/facebook/starlark-rust/blob/main/CHANGELOG.md
10. `starlark_js_example` — `wasm32-unknown-unknown` REPL demo.
    https://github.com/facebook/starlark-rust/tree/main/starlark_js_example
11. Issue #109 "WASM / JS Support" — open; maintainer: untested,
    no docs. https://github.com/facebook/starlark-rust/issues/109
12. Independent runtime comparison (macOS arm64, starlark 0.14 vs
    rhai 1.26): RSS, binary size, parse/loop timings, sandbox
    probes, heap-growth finding.
    https://github.com/aakshintala/fiber/issues/3
13. Rhai sandboxing docs (comparison baseline; Rhai already
    implemented in `crates/stellar-scripting`).
    https://rhai.rs/book/safety/sandbox.html
