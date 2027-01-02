# Content versioning for scripts, data, and saves

- **Status:** Research / specification only; no engine, scripting, content, or save code changed.
- **Baseline:** `docs/research/save-migration.md`, ADR-0007, ADR-0013,
  `docs/research/mod-loader.md`, `script-determinism.md`,
  `dialogue-schema.md`, and `save-system.md`.
- **Question:** how can executable scripts, declarative data, resolved mod
  packs, and save files evolve without confusing schema compatibility with
  content identity or deterministic replay identity?

## 0. Decision

Use several independent version axes. A single release number, mod version,
or snapshot version cannot describe all of them.

| Axis | Field and location | Owner | Bump when |
|---|---|---|---|
| Snapshot envelope | top-level `format: "stellar-snapshot"`, `version: u32` | `stellar-engine` | The engine payload's shape or meaning changes. |
| Snapshot section | `sections.<name>.version: u32` | The section's crate | That section's outer payload shape or meaning changes. |
| Mod manifest | `schema: u32` | Mod/content author | The manifest's own fields, dependency syntax, or override syntax change. |
| Mod package | `version: semver` | Mod author | The published package changes; used for dependency constraints, not as a schema version. |
| Declarative data | `schema: u32`, plus `type` and stable `id` | Data author | That data type's fields, types, units, enums, or reference semantics change. |
| Script binding API | `api: u32` in `// stellar-script api=N` and the mod manifest | Engine binding table / game layer | A binding is renamed, removed, or changes arity, types, units, return meaning, scope, or execution classification. Pure additions do not require a bump. |
| Script persisted state | `state_schema_version: u32` per script | Script author | Durable variables, quest/flag state, or their meaning change. This is independent of the scripting section version and the script API. |
| Content identity | `content_spec_version`, `system_seed`, `content_digest` | Content author / resolved content loader | The binding-relevant definition set changes; the digest changes for every included semantic edit. |
| Source identity | `source_hash` per script/data file | Content loader | Any exact source-byte edit; this is identity, not a schema bump. |
| Reload generation | `generation: u64` in the live `ContentSet` | Scripting runtime | Each successful candidate installation; never a persisted compatibility version. |

**Naming note:** this note uses `schema` for mod manifests and declarative
data documents, following `mod-loader.md`. `dialogue-schema.md` currently
uses `schema_version` for the same kind of data-document version. The data
loader must choose and migrate that spelling explicitly; it must not silently
accept two different meanings of the field.

The important separation is:

- `version` / `schema` describes a **serialized structure**.
- `api` describes the **binding contract** seen by source code.
- `state_schema_version` describes **host-owned state** produced by a script.
- `content_spec_version` / `content_digest` describe **definition identity**.
- `source_hash` describes the **exact content bytes** used for replay.
- `generation` only identifies a live reload; it is not a compatibility
  contract.

## 1. Resolved content and metadata shapes

### 1.1 One resolved `ContentSet`

Scripts, data documents, and mods are loaded as one immutable, fully resolved
`ContentSet`, not as independently mutable files:

```text
ContentSet {
    generation: u64,                 // live reload counter only
    mods: sorted resolved records,   // id, package version, schema, api, dependencies
    scripts: sorted map<script_id, CompiledScriptMetadata>,
    data: sorted map<(data_type, data_id), ValidatedDataMetadata>,
    source_hashes: sorted map<content_key, hash>,
    content_digest: hash,
}
```

Dependency order is topological for validation and initialization, with ties
broken by sorted mod ID. Authoritative script execution instead uses sorted
final content IDs, so dependency tie-breaking cannot change RNG draw order.
Overrides replace a whole script or data record; they never deep-merge JSON.

### 1.2 Manifest and data examples

```jsonc
// stellar.mod.json
{
  "schema": 1,
  "id": "example.delivery",
  "version": "1.4.0",
  "api": 1,
  "dependencies": { "stellar.core": ">=1.0.0, <2.0.0" },
  "scripts": {
    "example.delivery.delivery": "scripts/delivery.rhai"
  },
  "data": {
    "quests.escort": "data/quests/escort.json"
  },
  "overrides": {}
}
```

```jsonc
// data/quests/escort.json
{
  "schema": 1,
  "type": "quest",
  "id": "quests.escort",
  "stages": []
}
```

The manifest's `api` and the script header's `api` must agree. The data
`type` and `id` must agree with the manifest declaration. Package semver is
used to select compatible providers; it does not replace `schema`, `api`, or
`content_spec_version`.

### 1.3 Script and save metadata

A script declares its binding API, while its persisted-state schema is
metadata associated with the script ID:

```rhai
// stellar-script api=1
fn on_fixed_step(step, dt) {
    // Host-owned state is accessed through bindings, not Rhai globals.
}
```

Conceptual target save metadata (the version numbers are examples, not a
claim about the current implementation):

```jsonc
{
  "format": "stellar-snapshot",
  "version": 1,
  "engine": { "...": "engine-owned state" },
  "sections": {
    "demo": {
      "version": 2,
      "data": {
        "system_seed": 42,
        "content_spec_version": 7,
        "content_digest": "sha256:..."
      }
    },
    "scripting": {
      "version": 1,
      "data": {
        "script_set": [
          {
            "id": "example.delivery.delivery",
            "path": "scripts/delivery.rhai",
            "api": 1,
            "state_schema_version": 2,
            "source_hash": "sha256:..."
          }
        ],
        "variables": { "...": "host-owned script state" },
        "rng_word": 123
      }
    }
  }
}
```

The resolved mod set and sorted source hashes for scripts **and data** are
also recorded in the save/replay content metadata. Replay headers additionally
record the binary/target identity and simulation rules. A hot-reload
`generation` is session metadata and must not be used to decide whether an old
save can be decoded.

### 1.4 Digest contract

`content_digest` is a versioned digest, for example `sha256:<hex>`, over a
canonical semantic view of the resolved definitions. It must have a written
canonicalization rule:

- sort content IDs, paths, and maps; preserve arrays whose order is semantic;
- use stable numeric encoding (integers in decimal and floats by a specified
  round-trip or `f64::to_bits` representation);
- include stable IDs/names/kinds, authoritative mass/radius data, port layouts,
  declared checkpoint data, data schemas, and other definitions that affect
  saved-state binding or deterministic generation;
- exclude runtime positions/velocities, RNG state, HUD state, and explicitly
  declared presentation-only fields;
- never iterate a `HashMap`/`HashSet` into the digest.

The digest is a drift guard, not a security boundary. `source_hash` is
computed over exact UTF-8 source bytes and therefore changes even for a comment
edit. A same-version change to an included definition must produce a digest
mismatch; a version number alone is not sufficient protection.

## 2. Compatibility rules

### 2.1 General gate

For every serialized `version`, `schema`, and `state_schema_version`:

1. Missing, zero, malformed, or wrong-typed versions are errors.
2. A version newer than the loader supports is a hard error; never downgrade
   or guess its semantics.
3. An older version is accepted only through a declared ordered migration
   chain or an explicit compatibility shim. It is not accepted merely because
   the current struct has defaults.
4. An equal version still requires strict validation. Unknown fields in a
   closed schema, missing required fields, and invalid references are errors.
5. An additive field may retain its version only when the default is a proven
   identity value **and every supported reader accepts the same file**. A
   closed-schema reader that rejects unknown fields requires a schema bump or
   an explicit forward-compatibility rule.

For script APIs, the loader has an explicit installed set or range; holes are
unsupported, and `SCRIPT_API_VERSION` being newest does not make every lower
version acceptable. An older API is accepted only with the registered
compatibility shim for that API; a newer API is rejected. Adding a binding is
non-breaking. Renaming, removing, or changing a binding's signature, units,
meaning, or schedule requires an API bump and a shim or migration.

The declared major selects a whole profile of bindings, provided scope
variables, hooks, and shims. Compile and run each script against that matching
profile; never register all majors into one last-registration-wins Rhai
engine. Rust binding/profile changes require a binary restart and full script
revalidation. Ordinary hot reload replaces script source, not the running
binding table.

For content identity, the default is exact matching of seed, spec version,
and digest. Any exception is a named compatibility/remap rule with tests; it
is not an implicit “close enough” comparison.

### 2.2 Change matrix

| Change | Required action | Old save/data behavior |
|---|---|---|
| Engine payload rename, type/unit change, removal | Bump envelope `version`; add an engine `N -> N+1` migration. Do not rewrite opaque sections. | Migrate exactly or refuse; never default authoritative state. |
| Section payload change | Bump that section's `version`; add its own chain. | Migrate in the section decoder or refuse; envelope version need not change. |
| Mod manifest shape/dependency/override syntax change | Bump manifest `schema`; migrate the manifest. | Older manifests need a chain; newer manifests are rejected. |
| Data field rename/type/unit/enum/reference change | Bump data `schema`; add a data migration. Update content identity if resolved semantics change. | Migrate the document or refuse; dangling references are errors. |
| Pure additive binding | No API bump; add descriptor and tests. | Existing scripts remain valid; new scripts may use the binding. |
| Binding rename/removal/signature/unit/schedule change | Bump `api`; provide a compatibility shim or documented migration. | Old source needs the shim; otherwise reject it. |
| Durable script variable/quest/flag shape or meaning change | Bump that script's `state_schema_version`; migrate its namespaced state. Bump the scripting section only if its outer payload also changes. | Migrate per script in sorted script-ID order or refuse. |
| Generated body/port ID, kind, authoritative mass/radius, or referenced checkpoint change | Bump `content_spec_version` and update `content_digest`; add a content/section migration if one exists. | Default hard `ContentSpecMismatch`; no silent retuning or rebinding. |
| New body/port/station | Declare an additive compatibility rule if old saves are to load, or bump content identity and require migration/refusal. | Never merge generated bodies into a loaded world. Additions are not automatically compatible. |
| Body/port removed, renamed, or ID reassigned | Bump content identity; normally refuse old saves. | Missing IDs/ports are hard errors; never rebind to a nearest port. |
| Spawn checkpoint or initial conditions change | Classify whether it affects loaded state or only new games. Use a section/content migration when it affects saved semantics. | Generation-only changes may leave old saves loadable; respawn/reference changes need explicit handling. |
| Script source edit | Record a new `source_hash` and live `generation`; no schema bump by itself. | Hot reload may preserve state if API/state schema are compatible. Save/replay requires the recorded source or a declared compatibility rule. |
| Visual-only mesh/material/colour/lighting change | No content-spec bump and no semantic-digest change when excluded as presentation-only. | Old saves load normally; exact replay still requires the recorded bytes when those bytes are part of the replay header. |
| Legacy payload missing content/script metadata | Do not invent seed, digest, API, or state schema. | Refuse by default, or use a separately reviewed, fixture-tested legacy migration. |

A content digest mismatch with an unchanged version is always an error. It
means an included definition changed without the required version bump; the
loader must not repair it by guessing.

### 2.3 Hot reload, save/load, and replay are different operations

- **Hot reload:** build and validate a whole candidate `ContentSet`, then swap
  it at a fixed-step boundary. With the same API and state schemas, preserve
  host variables, quest state, staged tuning, trigger edge state, RNG words,
  and queued typed commands. Do not rerun `on_load` merely because a file
  changed. A state-schema bump or ID/port rebinding is rejected live and is
  deferred to a scene/checkpoint load.
- **Save/load:** restore host-owned state; do not replay from step zero and do
  not save VM frames. By default, the recorded content identity, script API,
  state schema, and source hashes must match the resolved set. A declared
  migration/compat rule is the only exception.
- **Replay:** requires the same binary/target, simulation rules, resolved mod
  set, source hashes, APIs, state schemas, content identity, and input log.
  A script/data source mismatch is a typed content mismatch, not permission to
  run different behaviour and call it a replay.

Thus a behavior-only hot reload can be safe for the live session without
making an older save replay-compatible. The old save remains tied to its
recorded source identity.

## 3. Migration triggers and chain contract

A change triggers migration only on its owning axis:

| Trigger | Migration owner |
|---|---|
| Engine field shape/meaning change | Envelope chain in `stellar-engine`; sections remain opaque. |
| Section field shape/meaning change | That section's decoder/migration chain. |
| Manifest field/dependency/override syntax change | Manifest loader. |
| Data document field/type/reference change | Data-type loader. |
| Binding contract change | API compatibility shim plus, if needed, script/source migration. |
| Durable script state change | Per-script `state_schema_version` chain inside the scripting section. |
| Definition identity change | Content compatibility/migration plus section validation; never an engine-only rewrite. |

Every migration step follows the save-migration discipline:

1. Pure `Value -> Value` (or an equivalent typed, deterministic) transformation;
   no I/O, clock, RNG, live-world access, or unordered iteration.
2. Exactly `N -> N+1`; stamp `N+1`, not the final current version, and run the
   chain in a loop until the owning version is current.
3. Validate every source key/type consumed. Renames move and delete the old
   key; conversions are lossless; malformed, overflowing, narrowing, or unknown
   values return a typed error.
4. Preserve array order and unrelated values. Never clamp, saturate, substitute
   a default for authoritative state, drop a body/attachment, or rebind an ID.
5. Published steps and old fixtures are immutable; fix forward with a new step.
6. Loading migrates only in memory. It never rewrites the original save; the
   next explicit atomic save writes the current representation.

Content migrations may additionally require an explicit user action or a new
scene/checkpoint. They must not silently rewrite a save to make it appear
compatible.

## 4. Validation

### 4.1 Authoring and CI

Run a headless content validator over the complete resolved pack:

- discover mods only from immediate children of `mods/`; require
  `stellar.mod.json`, valid IDs/semver, supported schemas/APIs, and confined
  normalized paths (reject absolute paths, `..`, and symlink escapes);
- resolve dependencies to exactly one provider, satisfy semver constraints,
  reject cycles/missing providers/duplicate providers, and break valid ties by
  sorted mod ID;
- reject duplicate mod/content IDs and undeclared conflicts; require explicit
  whole-record overrides with the previous provider and dependency;
- parse every data document with duplicate-key detection, closed-schema field
  checks, type/range/unit checks, and cross-file reference validation;
- compile every script with strict variables against its declared API profile;
  require one canonical leading `// stellar-script api=N` declaration (positive
  decimal `u32`, no duplicates or trailing junk), and check manifest/header
  agreement. If `api_version()` is implemented as an alternative, validate it
  during compilation and require agreement when both forms are present. Check
  entry-point arity and reject filesystem/network/process/wall-clock/ambient-RNG
  capabilities;
- apply the same file-size, file-count, nesting, mod-count, and total-data
  budgets in development and release;
- compute canonical source hashes and the semantic content digest only after
  validation, using deterministic ordering.

Errors name the mod ID, content key, path, and field where available. Invalid
content never partially installs.

### 4.2 Reload validation

On a coalesced file change, hash the new bytes and skip unchanged candidates.
Build a candidate `ContentSet` from the live set plus all changes; compile and
validate every changed manifest, data document, and script. Require all of them
to pass before one atomic installation at a fixed-step boundary. On any
failure, keep the entire previous set live and report the error; a first-ever
broken script has inert hooks. Runtime errors skip only the failing hook
invocation and roll back that hook's queued commands.

### 4.3 Save validation

Before writing:

- require a valid resolved `ContentSet` and current envelope/section versions;
- stamp seed, content spec version, semantic digest, resolved mod/source
  identity, per-script API, source hash, and state schema;
- capture only at a substep boundary, with no script hook in flight and no
  pending authoritative command queue;
- recursively reject non-finite authoritative numbers, illegal RNG state,
  invalid attitudes, and invalid references; use the closed `ScriptValue` set,
  not arbitrary Rhai `Dynamic` values;
- serialize deterministically, write atomically, then re-read and fully
  validate the landed file before committing metadata.

### 4.4 Load validation

Load into staging, in this order:

1. Parse and migrate the envelope without touching section payloads.
2. Stage each required section and run its own schema migration.
3. Validate content seed/spec/digest and resolve the recorded mod/content set.
4. Compile the recorded scripts; check API support, source hashes, and per-script
   state schemas. Run declared state migrations in sorted script-ID order.
5. Regenerate the deterministic reference system from the saved seed and verify
   every saved body ID/name/kind and every attachment/port reference. Missing
   or rebound IDs/ports are hard errors.
6. Strictly decode all staged state and validate finite values, references, and
   section invariants.

Only after every step succeeds may the complete replacement world, config,
control, docking, and scripting state be swapped in. Any failure returns a
typed error containing the relevant path/field and found/expected identity,
leaves live state unchanged, and does not rewrite the source file.

### 4.5 Replay and resolved-content handshake

Replay/lockstep metadata includes the resolved mod set and sorted source
hashes, script APIs and state schemas, content digest, seed, simulation rules,
binary/target identity, and the input log. A mismatch is refused before the
first step. The same resolved set and input log must produce bitwise identical
authoritative state; different source bytes never qualify as the same replay.

## 5. Worked examples

### 5.1 Script API and state schema are independent

Suppose `delivery.rhai` changes its durable variable name from
`escort_spawned` to `spawned` and adds `escort_id`. The binding API remains
`api=1`; the script's persisted state becomes `state_schema_version=2`.
A v1-to-v2 state migration moves `escort_spawned` to `spawned`, preserves its
boolean value, adds the new ID only from an authoritative saved value (or
refuses if that value is unavailable), and stamps version 2. It does not bump
the scripting section unless the section's outer fields also changed.

A missing source key, wrong value type, or unrecoverable ID is a migration
error, not a default. A script declaring `api=2` against a build supporting
only API 1 is rejected before execution.

### 5.2 Data schema migration

```jsonc
// v1
{ "schema": 1, "type": "quest", "id": "quests.escort", "stages": [] }

// v2 after renaming stages -> stage_list
{ "schema": 2, "type": "quest", "id": "quests.escort", "stage_list": [] }
```

The v1-to-v2 step moves the array without reordering it, deletes `stages`,
stamps `schema: 2`, and leaves `type` and `id` unchanged. A v1 fixture must
load through the real validator. A document containing both names, an unknown
field, or no source array is rejected rather than silently choosing one.

### 5.3 Save decisions

Given a save with seed `42`, content spec `7`, digest `A`, script API `1`,
state schema `1`, and source hash `H1`:

| Current condition | Result |
|---|---|
| Same seed/spec/digest, same script metadata and `H1` | Validate and load. |
| Same versions but digest `B` | `ContentSpecMismatch`; an included definition changed without a bump. |
| Same script API/state schema but source `H2` | `ScriptSetMismatch` by default; restore `H1` or use a declared compatibility rule. |
| Older state schema `1`, current `2`, with a v1-to-v2 step | Migrate staged state, then validate and replay against the fixture oracle. |
| Newer state schema or API | Reject; never run the old payload with guessed semantics. |
| Saved body/port missing from regenerated content | Reject; do not rebind or drop the saved reference. |

In every refused case, the live world and all staged sections remain
bitwise unchanged.

### 5.4 Hot reload example

A behavior-only edit keeps `api=1` and `state_schema_version=2`. The candidate
compiles and validates, then swaps at a substep boundary; quest variables,
RNG word, trigger edge state, and already queued commands survive, and
`on_load` does not run. A parse error keeps the previous complete set. A
state-schema bump is rejected live even if the script compiles; it takes
effect only through a scene/checkpoint load or an explicit rewind workflow.

## 6. Required tests

### 6.1 Version and validation tests

- `script_api_header_gate`: missing, malformed, duplicate, newer, and older
  APIs without a shim are rejected; manifest/header disagreement is rejected;
  an additive binding does not require an API bump.
- `binding_breaking_change_requires_migration`: a rename/signature/unit change
  bumps the API descriptor and has a shim or explicit rejection test.
- `versioned_profiles_do_not_cross_register`: with profiles 1 and 2 installed,
  each script runs only against its declared profile, even when names overlap.
- `engine_upgrade_revalidates_scripts`: a new binary recompiles the full script
  set; additive same-major scripts load, while incompatible scripts reject the
  candidate rather than running against new bindings.
- `data_schema_golden_migration`: every data version has a hand-written old
  input and expected output; cover renames, lossless conversions, unrelated
  keys, missing keys, wrong types, unknown enums, and duplicate keys.
- `manifest_and_reference_validation`: malformed manifests, dependency
  cycles/missing providers, duplicate IDs, illegal overrides/path escapes,
  unknown fields, and dangling references are rejected without partial install.
- `canonical_digest_stability`: sorted input order produces the same digest;
  an included same-version edit changes it; excluded presentation fields do
  not; numeric and array ordering follow the canonical rule.

### 6.2 Frozen fixture and migration tests

For every published envelope, section, data, manifest, and script-state
version, commit a fixture generated by that version before the next bump.
The fixture manifest records the generating commit/release, scenario, and
historical replay oracle. Tests never regenerate or tidy old fixtures.

Required layers:

1. **Golden step tests:** exact `N -> N+1` stamping, source-key removal,
   converted values, unchanged unrelated data, and malformed-input errors.
2. **Fixture load-and-replay:** load real fixture text through the production
   path, migrate to current, and compare the complete authoritative state to
   the historical oracle after a fixed number of substeps. Include physics,
   attachments/contacts, quest/script variables, staged tuning, trigger state,
   and RNG words; compare floats with `to_bits()`.
3. **Chain completeness:** every version below current has a migration arm and
   fixture; every version reaches current in exactly the required number of
   steps. A version bump without both fails CI.
4. **Round-trip stability:** load -> save -> reload is stable, but this never
   replaces the historical replay oracle.

### 6.3 Content and failure-atomicity tests

- `content_identity_roundtrip`: a save records and reloads seed, spec,
  digest, resolved source identity, APIs, and state schemas.
- `content_mismatch_is_clean_refusal`: changed seed, spec version, digest,
  body ID, or port returns the expected typed error and leaves world, config,
  control, docking, and scripting state unchanged.
- `script_set_mismatch_is_clean_refusal`: a source hash or API mismatch is
  rejected before stepping; the recorded old source can load when available.
- `legacy_missing_identity_is_not_defaulted`: old payloads without required
  content/script metadata either follow an explicit reviewed migration or are
  refused; they never receive an invented digest/seed/schema.
- `hot_reload_preserves_state_and_rejects_schema_bump`: a good behavior edit
  swaps at a boundary without rerunning `on_load` or duplicating spawns; a bad
  edit keeps the last-good set; a state-schema bump is rejected live.
- `replay_identity_and_frame_cadence`: identical resolved content and inputs
  replay bitwise in one process, after save/load, in a separate process, and
  under different frame batching; any content/source mismatch fails fast.
- `failed_load_is_atomic`: a failure in a later section, script, data document,
  content check, or ID/port check leaves every live resource unchanged and
  leaves the original file intact.

Recommended CI coverage is `cargo test -p stellar-engine`,
`cargo test -p stellar-scripting`, `cargo test -p stellar-demo`, plus the
headless content validator and old-save F5/F9 hand tests.

## 7. Current gaps and implementation order

The current tree has a script API constant/header check, a scripting section
version, and serializable host script state, but it does not yet provide the
complete contract above: the demo save lacks content identity, the scripting
state lacks resolved script source/API/state-schema metadata, the mod/data
loader is proposed rather than implemented, and the envelope migration chain
is still a stub. Implement in this order:

1. Ratify field names and canonical digest semantics; add content/script
   identity metadata and typed mismatch errors.
2. Add strict manifest/data/script validation and frozen fixtures.
3. Implement each schema's ordered migration chain, including per-script state
   migrations.
4. Wire resolved-content preflight into save/load and replay headers.
5. Prove hot-reload atomicity, state preservation, and failed-load atomicity.

## Sources

- `docs/research/save-migration.md` and `save-migration-impl.md` — independent
  envelope/section/content axes, migration-chain and fixture discipline.
- `docs/adr/0007-snapshot-schema.md` — snapshot envelope, sections, content
  identity, deterministic save/load, and validate-then-swap behavior.
- `docs/adr/0013-scripting-hot-reload.md` — script API headers, resolved
  script identity, fixed-step reload, and persistence constraints.
- `docs/research/mod-loader.md` — manifest/data schemas, resolved `ContentSet`,
  dependencies, overrides, source hashes, and reload validation.
- `docs/research/script-determinism.md` — script state schema, source identity,
  replay metadata, and state-preserving reload semantics.
- `docs/research/dialogue-schema.md` — declarative data validation and stable
  content references.
- `docs/research/save-system.md` — save/load atomicity and content mismatch
  behavior.
