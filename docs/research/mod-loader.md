# Mod loader for content scripts and data

- **Status:** Research / proposed specification; no implementation.
- **Inputs read:** `docs/modding-guide.md`, `docs/adr/0013-scripting-hot-reload.md`, and `docs/research/script-determinism.md`.
- **Current baseline:** the demo loads `.rhai` files from one asset root, checks script API headers, compiles candidates, and keeps the last good registry on failure. There is no mod manifest, mod dependency model, declarative content-data format, or mod conflict policy yet.

## 1. Recommended design

Use one immutable, fully resolved `ContentSet` as the unit of loading and reload:

```text
ContentSet {
    generation,
    mods: sorted resolved mod records,
    scripts: sorted map<script_id, CompiledScript>,
    data: sorted map<(data_type, data_id), ValidatedData>,
    source_hashes: sorted map<content_key, hash>,
}
```

A candidate is built from a copy of the live set, validated in full, and swapped only at a safe fixed-step boundary. There is no partial mod, mixed-generation script set, or last-write-wins conflict resolution.

Use three distinct version fields rather than conflating them:

| Field | Purpose |
| --- | --- |
| Mod manifest `schema` | Manifest format version. |
| Script `api` | Scripting/binding API version, conventionally `// stellar-script api=1`. |
| Data document `schema` | Version of that data document's `type`. |

### Proposed layout

```text
<game-asset-root>/
  scripts/                         # existing base-game scripts
  data/                            # proposed base-game data
  mods/
    example.delivery/
      stellar.mod.json
      assets/
        scripts/delivery.rhai
        data/quests/escort.json
```

The base game is provider `stellar.core`. A mod manifest is an explicit opt-in; merely placing a directory under `mods/` without a valid manifest does not load it.

Example `stellar.mod.json`:

```json
{
  "schema": 1,
  "id": "example.delivery",
  "version": "1.4.0",
  "api": 1,
  "dependencies": {
    "stellar.core": ">=1.0.0, <2.0.0"
  },
  "scripts": {
    "example.delivery.delivery": "scripts/delivery.rhai"
  },
  "data": {
    "quests.escort": "data/quests/escort.json"
  },
  "overrides": {}
}
```

`scripts` and `data` map globally unique logical content IDs to paths relative to the mod's `assets/` directory. Data documents repeat their `type` and `id`; the loader rejects a mismatch with the manifest. A data document has the form:

```json
{
  "schema": 1,
  "type": "quest",
  "id": "quests.escort",
  "stages": []
}
```

JSON is recommended for v1 data because it is deterministic, schema-checkable, and already has a Rust/Serde path. Data is declarative only: it never evaluates code. A data reference to a script ID is resolved by the host after mod resolution.

## 2. Discovery and validation

1. Start with the application-supplied game asset root and its `stellar.core` content. Discover only immediate children of `mods/`; do not recursively discover arbitrary nested mod directories.
2. Require `stellar.mod.json` in each enabled mod directory. Require lowercase IDs matching `[a-z0-9][a-z0-9_.-]*`, a semantic version, a supported manifest schema, and a script API version supported by the engine.
3. Reject duplicate mod IDs, duplicate content IDs within a mod, malformed UTF-8, unknown manifest fields at the declared schema, and absolute or parent-escaping paths. Normalize manifest and asset paths to POSIX `/` separators before comparison.
4. Confine every declared path to the mod's `assets/` directory. Reject symlink escapes by default; archive extraction is outside v1.
5. Enforce explicit manifest, file-size, file-count, mod-count, nesting-depth, and total resolved-data budgets. Apply the same limits in development and release so a mod cannot behave differently under different validation settings.
6. Parse and schema-validate every declared data document. Reject unknown fields where the schema is closed, invalid types/ranges/units, duplicate IDs, and unresolved references after all mods are resolved.
7. Compile every declared script with strict variables and the existing API-header checks. A mod is not considered valid because its manifest parses; its complete declared content must validate.

Discovery and validation errors identify the mod ID, content key, and repository/asset path. They never panic the game loop.

## 3. Dependency ordering and conflicts

### Dependency order

Build a graph from each mod's `dependencies` map. Every requirement must resolve to exactly one selected provider and satisfy its semantic-version constraint.

- Topologically sort dependencies before dependents.
- Break otherwise valid ties by sorted mod ID, never directory enumeration or filesystem order.
- Reject missing providers, incompatible versions, duplicate providers, and cycles as candidate errors.
- Use this order for validation and one-time initialization. Do **not** use it as the authoritative script execution order: execution uses sorted final content IDs so dependency tie-breaking cannot change RNG draw order.

### Conflict policy

Content keys are `script:<script_id>` and `data:<data_type>:<data_id>`.

- Two providers declaring the same content key without an explicit override are a conflict; reject the candidate.
- An override must declare the content key and the previous provider in `overrides`, declare a dependency on that provider, and supply the complete replacement under `scripts` or `data` with the same content ID.
- Override chains are allowed only when each link explicitly names the immediately previous provider. Reject ambiguous branches and override cycles.
- Overrides replace a whole script or data record. Do not concatenate scripts or deep-merge JSON objects/arrays in v1.
- Removing a required mod, provider, or overridden content key invalidates the candidate rather than silently changing dependency resolution.

The resolved set therefore has a unique provider for every content key, independent of load order.

## 4. Hot reload

On native development builds:

1. Watch manifests, declared scripts, and declared data. Coalesce `Added`, `Modified`, and `Removed` events by path and content hash.
2. Build one candidate `ContentSet` from the live set plus all coalesced changes. Re-resolve dependencies and overrides, validate all changed manifests/data, and compile all changed scripts.
3. If any change fails, reject the **entire candidate** and keep the previous complete set live. Report all discovered errors where practical; do not install a subset.
4. Install a valid candidate atomically between substep drains and event dispatch, before the next authoritative script tick. Each substep uses exactly one generation.
5. Preserve host-owned quest/script state, staged tuning, trigger edge state, RNG state, and already queued typed commands. Re-register handlers from the new set and do not replay `on_load` merely because a file changed.
6. Reject a live state-schema bump that cannot preserve state; defer it to a scene/checkpoint load. A first-ever broken mod remains inert while the rest of the last-good set runs.

Release and web builds use the same loader and validator on bundled assets but have no filesystem watcher. Replay/snapshot headers record the resolved mod set and sorted source hashes. A mismatch is a typed content mismatch; replay/lockstep must not silently run a different script set.

## 5. Sandboxing and determinism

- Install no Rhai module resolver and register no filesystem, network, process, OS, wall-clock, or ambient-randomness functions.
- Expose only typed bindings using stable game IDs and host-owned command messages. Never expose Bevy `World`/`Entity`, `PhysicsWorld`, integrator settings, or render-local transforms.
- Run authoritative handlers only at fixed-substep boundaries, in sorted final content-ID order, with FIFO deferred commands and host-owned seeded RNG.
- Retain strict variables and the current operation/call/string/array/map limits. Apply operation limits per hook and roll back that hook's queued commands on runtime failure or budget exhaustion.
- Validate data with typed schemas and deterministic sorted iteration. Never allow data to request arbitrary script evaluation or host I/O.
- Treat binding panics as engine bugs; malformed mod input returns errors and keeps the last good set.

## 6. Required tests

Implement the loader as a headless-testable part of `stellar-scripting`; use temporary asset trees and injected asset events rather than relying only on a real watcher.

| Area | Required cases |
| --- | --- |
| Discovery | Nested valid assets; malformed manifest; duplicate mod/content IDs; absolute path; `..` escape; symlink escape; UTF-8 and size-limit failures. |
| Ordering | Dependency chain and diamond produce dependencies first; ties are stable across discovery orders; missing provider, bad version, and cycle are rejected. |
| Conflicts | Undeclared duplicate is rejected; explicit override replaces the whole record; valid override chain works; ambiguous branch and override cycle are rejected. |
| Data | Valid schema passes; wrong `type`/`id`, unknown field, invalid range, duplicate ID, and unresolved reference are rejected without partial installation. |
| Reload | Good edit swaps at a boundary; bad script header/parse, data schema, manifest, dependency, or override keeps the entire previous set; fixing the file loads the next generation. |
| Reload semantics | Coalesced saves cause no no-op generation; deletion removes content only on a valid swap; host state and RNG survive; `on_load` does not replay; first-ever failure is inert. |
| Sandbox | `import`, filesystem, network, process, wall clock, and ambient RNG are unavailable; resource limits are catchable; malformed bindings never panic; failed hooks roll back commands. |
| Determinism | Same resolved set and input log produce bitwise-identical state across frame cadences and separate processes; script-set hash mismatch is rejected. |
| Platform | Native watcher integration reloads without restart; wasm/bundled assets load through the same validator without a watcher. |

## 7. Deferred follow-ups

Do not include archive mods, deep data merges, implicit last-write-wins overrides, per-mod partial reloads, or checkpoint rewind reload in v1. Add them only with explicit versioned semantics and new tests.
