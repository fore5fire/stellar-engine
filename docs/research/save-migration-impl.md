# Snapshot migration implementation plan

- **Status:** Implementation plan only; no engine or demo code changed.
- **Baseline:** ADR-0007 and `docs/research/save-migration.md`.
- **Current code:** `CURRENT_VERSION = 1`; `migrate_value()` is a stub that rejects every older envelope. Demo section version is 1 and has no content identity fields.

## 1. Design constraints

Keep three version axes independent:

| Axis | Owner | Change that bumps it |
|---|---|---|
| Envelope / engine schema | `stellar-engine` (`CURRENT_VERSION`) | Engine payload shape or meaning |
| Section schema | Section crate (`DEMO_SECTION_VERSION` for demo) | That section's payload shape or meaning |
| Content spec | Demo/content author | Generated definitions that affect saved-state binding |

The engine migration chain must operate only on `serde_json::Value` and must leave `sections` opaque. It must not depend on demo or physics types. Each migration is pure, runs before typed deserialization, transforms exactly `N -> N+1`, and stamps `N+1`, never `CURRENT_VERSION`. A failed migration returns a typed error and never mutates the live world or rewrites the source file.

Use hard errors for missing, wrong-typed, overflowing, narrowing, or otherwise unconvertible authoritative state. Do not clamp, guess defaults, rebind attachments, or merge regenerated bodies into a loaded world. Presentation-only section fields may default; simulation state may not.

## 2. Planned module layout

```text
crates/stellar-engine/src/
  snapshot.rs                         # public codec and load orchestration
  snapshot/migrations.rs              # dispatch loop, migration table, errors
  snapshot/migrations/v1.rs           # migrate_v1_to_v2 when v2 is introduced
  snapshot/migrations/v2.rs           # future step; one file per published step

crates/stellar-engine/tests/
  snapshot_migration.rs               # integration tests through Snapshot::from_json
  support/replay.rs                   # full-state bitwise comparison and replay oracle
  fixtures/
    fixtures.toml                     # fixture manifest and historical oracles
    v1/
      pocket-world.json
      docked-pair.json
      mid-warp-paused.json
    v2/                               # added when CURRENT_VERSION becomes 2

crates/stellar-demo/src/
  save.rs                             # demo section codec and F5/F9 preflight
  content.rs                          # content identity, canonical digest, validation
  system.rs                           # seed and deterministic content generation

crates/stellar-demo/tests/
  fixtures/demo-v1.json               # section-owned frozen fixture
```

`snapshot.rs` declares the migrations submodule and delegates `migrate_value` to it. Demo section migration remains in demo code; the engine registry continues to treat section data as opaque. If fixture generation exposes the existing attachment map-key serde limitation, fix that physics serialization prerequisite before claiming attachment fixture coverage.

## 3. Envelope migration chain

1. Add `SnapshotError::Migration { from, field, message }` (or equivalent structured variant) for malformed or unconvertible old values. Preserve `UnsupportedVersion` for version 0 and versions newer than the build.
2. Replace the stub with a loop:

   ```text
   parse JSON -> check format -> read envelope version
   reject version 0 and version > CURRENT
   while version < CURRENT:
       migrate_one(version, value)       # exactly version -> version + 1
       re-read and validate output version
   typed decode once -> re-check format and CURRENT version
   ```

3. Use a single migration table of function pointers, indexed by source version, with a compile-time assertion that its length is `CURRENT_VERSION - 1`. The runtime bounds check is a safety net, not the completeness mechanism. A bump without a step and fixture must fail CI at compile time or in the chain-completeness test.
4. Each step must validate every source key it consumes, preserve array order and unrelated values, and return `Migration` on malformed input. Renames move and delete the old key; type conversions must be lossless. Published steps are immutable; fix forward with a new step.
5. Keep `Snapshot::load`/`from_json` as the only migration entry point. `to_json` continues to refuse non-current envelopes. Loading does not write the migrated value back to disk; the next explicit atomic save does.
6. At the first actual envelope bump, audit snapshot-facing structs and add `deny_unknown_fields` where compatible. This catches stale keys left by an incomplete migration; it does not replace strict handling of missing defaulted fields.

Section versions use the same one-step-at-a-time discipline inside the owning section's decode/migration helper. The demo's current exact-version check becomes a section chain when it first bumps. Section fixtures are tested through `apply_sections`; engine fixtures must not rewrite demo data.

## 4. Fixture protocol

Generate fixtures **before** the schema bump, using the build that actually wrote that version. Commit the JSON verbatim and compute its replay oracle with that build. Never regenerate, tidy, or repair an old fixture in a test. A correction requires a new file and a manifest explanation.

The initial v1 corpus should include:

- a multi-body world with an ID gap so `next_id` is exercised;
- non-empty contact and attachment state, once the attachment JSON representation is serializable;
- non-default `accumulator_s`, `warp`, and `paused` in at least one save;
- a demo section with real HUD/state and a non-zero RNG word when RNG state is wired;
- scenario names such as `pocket-world`, `docked-pair`, and `mid-warp-paused`.

`fixtures.toml` records each fixture's envelope version, generating commit/release, scenario, path, replay step count/dt, and expected post-replay digest. The oracle is historical input, not a value derived by the code under test. Demo section fixtures live with the demo and have their own version/oracle metadata.

For every published version, including the current version, have at least one fixture. At `CURRENT_VERSION = 1`, the v1 fixture proves current decode and replay. After a bump, the same frozen v1 fixture becomes the `v1 -> CURRENT` migration test.

## 5. Content versioning

Content identity belongs in the demo section, not the engine envelope. Add and strictly validate:

- `system_seed` (currently the private `SEED = 42` in `system.rs`);
- `content_spec_version` (initially 1, owned by the content author);
- `content_digest` over an explicitly defined canonical view of definition tables;
- `saved_rng_state` when the actual RNG owner is connected—never invent or default it.

`content.rs` should expose the current identity and a canonical digest function; `system.rs` should expose the seed and a deterministic generation/validation entry point. Use a stable field order and stable numeric encoding (or `f64::to_bits` in the canonical view), and a small documented hash such as FNV-1a as a drift guard, not a security boundary. Hash definition data that affects binding—IDs/names/kinds, authoritative mass/radius data, port layouts, and declared checkpoint data—not runtime positions, velocities, HUD, meshes, or RNG state.

On F9, preflight the raw demo section before applying it or swapping world/config/control:

1. Run the demo section's own migration on staged data.
2. Require well-formed content metadata and compare seed, spec version, and digest with the current identity. Any mismatch is a typed `ContentSpecMismatch` (or a section error carrying the same structured details), with no fallback.
3. Regenerate the deterministic reference system from the saved seed and verify every saved body ID/name/kind and every saved attachment/port reference. Missing or rebound IDs/ports are hard errors.
4. Only after all preflight and section validation succeeds, apply the staged section and swap the complete replacement state.

The digest policy must be explicit about additive content. The research table's “new body/port loads normally” case is an exception, not a free pass: either declare a versioned compatibility rule that ignores only newly added definitions, or reject the digest mismatch. The same rule applies to mass/radius/kind retuning and checkpoint changes. Visual-only changes should not bump content version.

**Legacy demo v1 decision:** existing demo v1 payloads have no content identity. Do not silently supply a digest or treat missing authoritative metadata as current. The safe default is a typed refusal with an actionable message. If old-save compatibility is required, add a separately reviewed v1-to-v2 compatibility rule, fixture-test its known seed/version assumptions and strict ID/port checks, and document that legacy saves cannot receive same-version digest protection. New saves must always carry the full identity.

## 6. Tests

Add three layers of migration tests:

1. **Golden step tests:** for every step, hand-written input and expected output `Value`; assert exact `N+1` stamping, source-key removal/conversion, unchanged unrelated data, and errors for missing keys, wrong types, overflow, and unknown enum tags.
2. **Fixture load-and-replay:** parse real fixture text through `Snapshot::from_json` (and demo fixtures through `apply_sections`), assert the current envelope/section version, then replay a fixed number of substeps and compare the complete authoritative state to the manifest oracle. Compare every f64 with `to_bits()`, including body fields, `next_id`, `step_count`, `sim_time_s`, `StepConfig`, contacts, attachments, dwell state, `SimState`, and section state. Also test load -> save -> reload stability, but never substitute it for the historical oracle.
3. **Completeness and negative tests:** every version below current has a migration arm and fixture; every published version has a fixture; a vN fixture reaches current in exactly `CURRENT - N` steps. Cover version 0, newer versions, wrong format, malformed JSON, deleted required keys, unknown current-version fields, newer registered sections, content version/seed/digest mismatches, and ID/port mismatches.

Strengthen the existing test helpers: comparing only attachment emptiness or contact lengths is insufficient. Add a failed-load test proving the live world, config, and control remain unchanged.

Run:

```text
cargo test -p stellar-physics   # if attachment serialization is a prerequisite
cargo test -p stellar-engine
cargo test -p stellar-demo
```

Also perform the demo F5/F9 old-fixture hand test and verify corrupt/newer/content-mismatched files show an error without changing the running simulation.

## 7. Sequence for each future schema bump

1. Classify the change using the field taxonomy; bump only the affected version axis.
2. Commit old-version fixtures and historical replay oracles first.
3. Add the pure `N -> N+1` step and golden/malformed-input tests.
4. Bump `CURRENT_VERSION` and/or the owning section/content version as appropriate.
5. Add strict unknown-field handling where applicable and update content metadata/digest policy.
6. Run engine, physics (if touched), and demo tests plus the old-save F5/F9 hand test.
7. Record the migration and any intentionally refused old saves in ADR-0007 or a follow-up note. Keep all published steps and fixtures indefinitely.
