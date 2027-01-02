# Research brief: Script binding API versioning

**Status:** Research specification / proposed contract; no code changes.
**Audience:** Implementers of `stellar-engine` binding descriptors,
`stellar-scripting` validation/reload, and content-pack maintainers.
**Inputs read:** `docs/adr/0013-scripting-hot-reload.md` (D2, D3, D5, D7),
`docs/research/script-errors.md`, `docs/research/script-bindings.md`,
`docs/research/script-determinism.md`, and the current
`crates/stellar-scripting/src/{registry,bindings,lib}.rs` scaffold.
ADR-0013 wins if this brief differs from it.

## 0. Decision

Version the **script-visible contract**, not individual Rust functions.
The initial contract is API major **1**. A script declares that contract
with a header; the loader selects the matching compatibility profile,
validates the whole candidate script set, and only then swaps it in.

The important rules are:

1. The canonical declaration is `// stellar-script api=1`.
2. Additive changes within a major are backwards-compatible. Renaming,
   removing, or changing the meaning of an existing contract element
   requires a new major.
3. Deprecation is a warning and migration path, never an immediate
   breakage.
4. Rust binding changes cannot hot-reload into a running process. An
   engine/API upgrade requires a new binary and full script validation;
   it must never run an old AST against an unversioned new binding table.
5. An invalid or unsupported declaration rejects the candidate reload and
   preserves the last-good registry. It never pauses or crashes the game.

## 1. Declaration and version metadata

### 1.1 Header syntax

Every script declares one API major in its leading comment block, before
any executable statement:

```rhai
// stellar-script api=1

fn on_fixed_step(step, dt) {
    set_thrust_scale(1.25);
}
```

The canonical form is exactly `// stellar-script api=N`, where `N` is a
decimal `u32` greater than zero. Surrounding whitespace may be trimmed,
but missing digits, signs, fractional versions, duplicate declarations,
and trailing junk are errors. API versions start at 1; `api=0` is not an
implicit legacy declaration.

ADR-0013 also permits an `api_version()` declaration. If that alternative
is implemented, it must be checked during validation, not first invocation.
If a script contains both mechanisms, their values must agree; conflicting
or duplicate declarations are compile errors.

Missing, malformed, duplicate, or unsupported declarations produce a
`ScriptError` with `phase: Compile`, the script path, and a header position
when available. An unsupported-version diagnostic must state both the
declared version and the supported versions, for example:

```text
scripts/combat.rhai:1:1  Unsupported script API version 2
    hint: this engine supports API 1; update the engine or migrate the script
```

The current supported set is exactly `{1}`. `SCRIPT_API_VERSION: u32 = 1`
denotes the newest version, not permission to accept every lower number.
Future loaders must use an explicit set or range of installed profiles;
holes in that set are unsupported.

### 1.2 Versioned profiles and descriptors

A script's compiled generation records its path, source hash, declared API
major, and generation number. Each installed API major has a profile containing
its binding descriptors, provided `Scope` variables, hook contracts, and
compatibility shims.

A descriptor's API metadata identifies when it was introduced and whether it
is deprecated. The script's single header version selects the whole profile;
per-binding metadata does not allow scripts to mix arbitrary major versions.

When more than one major is installed, scripts must be compiled and run with
their own matching profile. Registering every major's functions into one
last-registration-wins Rhai `Engine` is invalid: two majors may give the same
name different semantics.

## 2. Compatibility rules

An existing valid API-1 program must behave identically under every later
API-1 engine. Internal Rust refactors and diagnostic wording changes are
allowed when they do not alter that contract.

| Change | Classification | Required action |
|---|---|---|
| Add a new binding | Non-breaking | Stay in the same major |
| Add an overload with new argument types | Non-breaking | Keep existing overloads unchanged |
| Add an optional argument through a new overload | Non-breaking | Do not change the old signature |
| Add a provided `Scope` variable or engine constant | Non-breaking | Update validation and runtime scopes together |
| Add a new hook or optional event field | Non-breaking only if existing scripts' observable behaviour is unchanged | Otherwise make a major change |
| Rename or remove a binding, hook, variable, or event field | Breaking | New major and migration/shim |
| Change argument order, arity, return type, map/array shape, units, coordinate frame, ID meaning, or error sentinel | Breaking | New major and migration/shim |
| Change mutation timing, command ordering, hook ordering, deterministic RNG behaviour, or gameplay semantics for existing inputs | Breaking | New major and migration/shim |
| Fix an implementation bug that changes script-visible gameplay behaviour | Breaking | New major; do not disguise it as a patch release |

Adding an optional argument by silently changing an existing function's
signature is not compatible. Rhai overloads must preserve all old call forms.
Likewise, adding a returned map key is only non-breaking when existing valid
scripts cannot observe different behaviour; otherwise it is a contract change.

## 3. Deprecation and removal

A deprecated descriptor records at least its since-version, replacement, and
a designer-facing message. Direct-call lint should warn where it can detect a
call; documentation and runtime diagnostics cover indirect calls. A warning
never blocks compilation or reload and never forces a source edit.

Example:

```rhai
// stellar-script api=1

// Deprecated: use set_thrust_scale(scale), which has the same staged semantics.
set_thrust(2.0);
```

Expected diagnostic:

```text
scripts/combat.rhai:4:1  Warning: set_thrust is deprecated
    hint: use set_thrust_scale(2.0); API 1 compatibility is retained
```

The old binding continues to run with its documented behaviour. Removal from
the script-visible API requires a new major. When retiring a major, the engine
must either keep its compatibility shim for at least one milestone or ship a
documented migration, as required by ADR-0013. If neither is provided, that
major is unsupported and scripts declaring it fail validation rather than
being silently reinterpreted as a newer API.

## 4. Reload behaviour when scripts or the engine API change

### 4.1 Ordinary script reload

For each coalesced reload batch:

1. Parse and validate every changed script's API declaration before executing
   any script code.
2. Select the declared major's installed profile and compile/lint against that
   same profile, including its validation `Scope` and hook descriptors.
3. Build the complete candidate registry off the live path. Any failure rejects
   the whole candidate.
4. At a fixed-step boundary, atomically install an accepted candidate and its
   matching profiles. Each successfully swapped script gets a new generation
   and emits `ScriptReloaded`.
5. On rejection, keep the previous registry and generation unchanged, emit no
   success event, and report the compile/lint error. With no previous good
   version, use inert no-op hooks.

A rejected reload has no gameplay side effects. A successful behaviour-only
reload preserves host-owned authoritative state and discards Rhai-local VM
state, as specified by ADR-0013.

### 4.2 Engine/API upgrades

The binding descriptor table is immutable for a running process. Changing Rust
bindings therefore requires an engine build and restart; script hot reload does
not hot-reload Rust code.

On engine startup, recompile and validate the full script set against the new
binary's installed profiles:

- **Additive, same major:** existing scripts need no edits. They are compiled
  again with the new binary, and newly added bindings become available.
- **New major with old-major shim:** `api=1` and `api=2` scripts may coexist,
  each using its own profile. The loader must not rewrite `api=1` headers or
  silently translate scripts to API 2.
- **Old major no longer supported:** scripts declaring it fail validation.
  A same-process live registry remains untouched on rejection. After a restart
  there is no previous live AST to preserve; do not install a partial candidate.
  Script hooks remain inert until a complete valid set is loaded.

If a future tool supports replacing an entire engine API profile live, that
operation is one transaction: candidate scripts + candidate profiles + candidate
registry swap together at a fixed-step boundary, or the old profiles and registry
remain together on any failure. Mixing generations is forbidden.

Snapshot/replay metadata must record each script's path, source hash, declared
API major, and the engine/binary identity. A replay requiring an unavailable
profile or a mismatched script set fails fast instead of running different
semantics.

## 5. Migration example

Suppose API 2 renames `set_thrust` to `set_thrust_scale` and changes
`sim_time()` from seconds to integer ticks. Both changes require API 2 because
the second changes units and meaning.

| API 1 script | API 2 migration |
|---|---|
| `// stellar-script api=1` | `// stellar-script api=2` |
| `set_thrust(2.0);` | `set_thrust_scale(2.0);` |
| `if sim_time() >= 10.0 { ... }` | `if sim_step() >= 10 { ... }` |

An engine retaining the API-1 shim can still load the unchanged API-1 script.
The designer chooses when to migrate; an engine update never performs that edit
implicitly. If API 1 is unsupported, the old script is rejected with an
unsupported-version error and last-good behaviour is preserved where a live
registry exists.

## 6. Acceptance tests

These tests are headless wherever possible and use fake descriptor profiles so
both sides of an upgrade can be tested without a window.

| Test | Setup and assertion |
|---|---|
| `valid_header_selects_api_1` | `// stellar-script api=1` compiles with profile 1 and records `api_version == 1`. |
| `header_parser_rejects_ambiguity` | Missing, empty, zero, negative, fractional, duplicate, conflicting, and trailing-junk declarations are compile errors; none enters the registry. |
| `unsupported_major_keeps_last_good` | Load a good API-1 generation, then reload with `api=2` while only profile 1 exists. Assert an unsupported-version `Compile` error, unchanged AST/source hash/generation, old behaviour, and no `ScriptReloaded`. |
| `first_bad_version_is_inert` | Start with an unsupported declaration and no prior generation. Assert no panic, inert hooks, broken/last-good status, and a continuing simulation. |
| `fix_and_save_recovers` | Replace the bad declaration with `api=1`. Assert validation succeeds, generation increments at the fixed-step boundary, and the error clears. |
| `mixed_batch_is_all_or_nothing` | Submit one valid edit and one unsupported edit. Assert the entire candidate is rejected and every live generation remains unchanged. |
| `additive_change_stays_compatible` | Add a binding and a new overload under API 1. Assert unchanged API-1 scripts still compile and run with identical results; no header edit is required. |
| `breaking_change_requires_new_major` | Exercise a rename, unit change, return-shape change, and mutation-timing change. Assert each requires a new major and cannot be accepted as an API-1 additive change. |
| `deprecation_warns_but_runs` | Mark an API-1 binding deprecated. Assert a warning/migration hint, successful compile and reload, and unchanged old-binding behaviour. |
| `versioned_profiles_do_not_cross_register` | Install profiles 1 and 2 with different semantics for one name. Assert each script runs only against its declared profile. |
| `engine_upgrade_revalidates_every_script` | Build a new binary/profile and restart with old script sources. Assert full recompilation; additive same-major scripts load unchanged and incompatible scripts reject the candidate rather than running against new bindings. |
| `rejected_profile_swap_is_atomic` | If live profile replacement is implemented, fail one script during a profile upgrade. Assert old profiles + old registry remain installed together and no partial swap occurs. |
| `reload_metadata_is_replayable` | Assert snapshots/replay headers contain path, source hash, API major, and binary identity; an unavailable or mismatched profile fails fast. |
| `swap_boundary_is_whole_substeps` | Race an accepted reload against substep execution. Assert each substep uses either the old or new generation, never both, and authoritative host state survives a successful behaviour-only reload. |

## 7. Implementation checklist

- Replace the scaffold's “highest version only” check with explicit supported
  profile lookup and strict declaration parsing.
- Store API major and source hash with each compiled generation.
- Keep versioned binding/`Scope` registration separate from Rhai's VM ownership
  boundary: `stellar-engine` remains Rhai-free.
- Emit deprecation warnings from descriptor metadata without blocking reload.
- Document every major's compatibility policy and migrations in
  `docs/script-bindings.md` when that document is implemented or updated.
