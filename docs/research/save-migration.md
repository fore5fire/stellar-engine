# Save-file migration across versions

- **Status:** Research / specification (no engine code changed). Baseline:
  `docs/adr/0007-snapshot-schema.md` as implemented in
  `crates/stellar-engine/src/snapshot.rs` (`CURRENT_VERSION = 1`).
- **Inputs read:** `docs/adr/0007-snapshot-schema.md` (esp. §1 migration
  policy, §3 sections, §4 determinism/replay tests, §5 corrupt-save
  behaviour); `crates/stellar-engine/src/snapshot.rs` in full, including
  its test module; `crates/stellar-physics/src/{body,world,integrator}.rs`
  serde derives; `crates/stellar-demo/src/{save,system}.rs` (uncommitted
  WIP in the tree) for the demo section and content seed.
- **Question:** when the envelope, a physics field, a demo section, or
  the *content* (body/port definitions) changes, what must happen to an
  old save file — and how is it proved, in CI, that the old save still
  loads and replays identically?

## 0. Verdict (read this first)

**The design decision in ADR-0007 is right and mostly implemented;
the migration machinery itself does not exist yet.**

1. **Envelope versioning is a single monotonic integer, not semver**
   (`version: u32` next to the literal `format: "stellar-snapshot"`).
   `version > CURRENT` is already a typed `UnsupportedVersion` error,
   `version == CURRENT` deserialises directly, and everything runs on
   the decoded `serde_json::Value` *before* any typed deserialisation,
   so a failed migration never half-updates the live world. That shape
   is correct and should not change.
2. **The chain is a stub.** `migrate_value()` currently refuses *any*
   `version < CURRENT_VERSION` with `UnsupportedVersion` (so a future
   v2 would brick every v1 save rather than migrate it). There is no
   `migrate_vN_to_vN1` function, no dispatch loop, and
   `crates/stellar-engine/tests/fixtures/` does not exist. ADR-0007's
   required `v1_fixture_still_loads` test is therefore unimplemented.
3. **The trap is already latent in the code.** Serde ignores unknown
   JSON fields by default, and several fields already carry
   `#[serde(default)]` (`Body::external_accel`, `PhysicsWorld::{
   contact_state, attachments}`, `EnginePayload::{accumulator_s, warp,
   paused}`). A rename or removal without a migration step therefore
   does not fail the load — it silently substitutes a default and the
   simulation diverges from the one that was saved (§7).
4. **Content versioning is promised but not implemented.** ADR-0007 §3
   requires saving `system_seed` and `content_spec_version` so a load
   against different content fails loudly. Neither field exists in
   `snapshot.rs` or `crates/stellar-demo/src/save.rs` today (the demo
   section has only `DEMO_SECTION_VERSION = 1`); `system.rs` hard-codes
   `SEED = 42`. A content change today is indistinguishable from a
   schema change, and §4 below specifies the separation.
5. **Policy (one line):** authoritative engine/physics state migrates
   exactly or refuses; presentation/HUD section state may default;
   *nothing* is ever repaired by guessing. §6 gives the decision matrix.

The rest of this document is the implementable spec: chain shape (§1–2),
field taxonomy (§3), content versioning (§4), the fixture protocol (§5),
breaking-change policy (§6), the silent-field-loss trap and its guards
(§7), a worked example (§8), and a bump checklist (§9).

---

## 1. Three version axes, kept separate

Conflating these is the root cause of most save-migration bugs: a
*format* change, a *section* change, and a *content* change have
different owners, different failure modes, and different remedies.

| Axis | Field | Owner | Bump when | On load if newer |
|---|---|---|---|---|
| Envelope / engine schema | top-level `version: u32` | `stellar-engine` (`CURRENT_VERSION`) | `engine` payload shape or meaning changes | `UnsupportedVersion` — hard error, no partial load |
| Section schema | `sections.<name>.version: u32` | the section's crate (demo: `DEMO_SECTION_VERSION`) | that section's `data` shape or meaning changes | `UnsupportedSectionVersion` for a *registered* section; unknown names ignored |
| Content spec | `content_spec_version` + `system_seed` (to be added, §4) | demo / content author | generated body/port definitions change (mass, radius, ports, spawn) | `ContentSpecMismatch` — hard error unless a declared compat/remap rule applies |

Rules that follow from the table:

- **Engine migration never touches `sections`.** Sections are opaque
  `Value`s to the engine (ADR-0007 §1). A v1→v2 envelope migration
  that also rewrote a demo section would couple the engine to demo
  types, which ADR-0007 §5.7 / PLAN §2.4 forbids. Sections migrate
  inside their own `decode` (or an analogous section-level step
  function, §2.4), dispatched on the section's own `version`.
- **A bump on one axis does not imply a bump on another.** Adding a HUD
  toggle bumps only the demo section. Adding `Body::spin` bumps the
  envelope. Retuning a station's mass bumps only the content spec.
- **The envelope version is not semver and not a release number.**
  It counts *schema revisions of the file*, starting at 1 for v0.2.
  It must never skip, reset, or be reused after a published save
  exists. Version `0` was never published; it stays an invalid
  envelope (`InvalidEnvelope`/`UnsupportedVersion`), not a chain start.
- **After migration, the in-memory snapshot is stamped `CURRENT`.**
  `Snapshot::to_json` already refuses to write a non-current version,
  which is correct: a migrated save becomes a current save on the next
  F5. Migration is one-way and in-memory; the original file on disk is
  untouched until the next atomic write (§6.3).

## 2. Migration-chain design for the `stellar-snapshot` envelope

### 2.1 Shape

```
from_json(text):
  parse Value                      # BadJson on failure
  check_format(value)              # WrongFormat on failure
  version = envelope_version(value)
  if version > CURRENT:            # UnsupportedVersion, no decode
  value = migrate_value(value)     # the chain, §2.2
  snapshot = serde_json::from_value(value)   # typed decode, once
  re-check format + version == CURRENT
```

`migrate_value` becomes a **loop, not a dispatch on the starting
version**:

```
fn migrate_value(mut value: Value) -> Result<Value, SnapshotError> {
    while envelope_version(&value)? < CURRENT_VERSION {
        let v = envelope_version(&value)?;
        value = migrate_one(v, value)?;   // v -> v+1 only
    }
    Ok(value)
}

fn migrate_one(from: u32, value: Value) -> Result<Value, SnapshotError> {
    match from {
        1 => migrate_v1_to_v2(value),
        // 2 => migrate_v2_to_v3(value),
        _ => Err(UnsupportedVersion { found: from, supported: CURRENT }),
    }
}
```

Why a loop:

- A `match` on the *starting* version invites the classic bug of
  calling the chain one step short and leaving later fields
  uninitialised; a `while version < CURRENT` loop cannot skip a step,
  and each step re-reads the stamped version rather than trusting a
  counter. This is the standard "one step per version, run in a loop"
  discipline reported from real save-format work, and it mirrors how
  database-migration tools apply versioned scripts in order, exactly
  once each [1][2].
- Each step **stamps its own output version** (`value["version"] =
  from + 1`), never `CURRENT_VERSION`. A step that stamped the final
  version would make the loop exit early and skip the remaining steps.
- The match must be **exhaustive by construction**: the number of arms
  is `CURRENT_VERSION - 1`, and bumping `CURRENT_VERSION` without
  adding an arm must fail the build, not the first player load. Prefer
  a single const table / a compile-time assertion
  (`const _: () = assert!(MIGRATIONS.len() == CURRENT_VERSION - 1)`)
  over a bare `match` that silently falls through to `_ => Err(...)`
  at runtime. The runtime error is the safety net, not the mechanism.
- Keep the alternative of per-version typed structs
  (`SaveV1`, `SaveV2`, `FromVersion` conversions, as in
  `serde_evolve`/`serde_versioned` [3][4]) on record and rejected for
  this codebase: the envelope is already `Value`-shaped, sections are
  opaque, and a typed chain would require duplicating the whole
  `PhysicsWorld`/`Body` model per version. `Value`-level steps keep
  exactly one current model. The cost — no compiler checking inside a
  step — is paid for by the fixture protocol in §5, which is
  non-optional for the same reason.

### 2.2 Step contract

Each `migrate_vN_to_vN1(Value) -> Result<Value, SnapshotError>` is:

1. **Pure and total over the old shape.** No I/O, no clock, no RNG,
   no access to the live world, no demo types. Same input `Value` →
   same output `Value` or the same error. This makes steps unit-testable
   in isolation (§5.4) and lets the whole chain run before any typed
   decode.
2. **Additive by default, explicit when not.** Prefer inserting new
   keys with their default and leaving every old key untouched. The
   only destructive operations allowed are *rename* (move the value,
   then delete the old key), *removal* (delete the old key, only when
   the field carried no authoritative state — see §3.4), and *type
   conversion* (§3.3). A step that cannot convert a value faithfully
   returns `Err` (suggested new variant:
   `SnapshotError::Migration { from, field, message }`) rather than
   clamping, saturating, or substituting a default.
3. **Version-stamping and validating.** It sets `version` to `from + 1`
   and may validate that the keys it depends on exist and have the
   expected JSON type. A step that finds the input shape it was not
   written for (hand-edited file, wrong file) errors instead of
   guessing.
4. **Immutable once published.** Like a Flyway versioned migration,
   once a step can be read by a shipped build it must never be edited
   again — fix forward with a new step [2][5]. Editing a published
   step changes what every old save migrates *to*, which is precisely
   what the fixtures exist to catch, but the discipline still holds:
   fixtures freeze the *input*; the step must be the one that was
   shipped with the bump that introduced it.

### 2.3 Where steps live

In `stellar-engine`, next to `migrate_value` (a `migrations.rs`
submodule is the natural home once there is more than one step), one
function per version, each with its own unit test (§5.4). No step may
depend on `stellar-demo`, `stellar-physics` *types* (it works on
`Value`s only — paths are string literals like `"engine.world.bodies"`),
or on the `Snapshot` struct. Physics-crate serde changes are handled
separately, in §3.1.

### 2.4 Section-level chains

Sections already receive their stored `version` in
`SnapshotSection::decode(&mut self, data: &Value, version: u32)`.
The same loop applies, scoped to the section: a section implementation
with `VERSION = 3` dispatches `1 → 2 → 3` on its own `data` `Value`
before decoding, and errors on `version > VERSION` (already done by
`SectionRegistry::apply` / `Snapshot::apply_sections`). The demo
section today rejects `version != 1` outright (`save.rs`); that becomes
its first step when it bumps. Engine fixtures (§5) cover the envelope;
section fixtures are per-section, committed by the section's owner,
and tested through `apply_sections` — a demo-section v1 fixture must
load under a current envelope *and* a current demo section.

## 3. Field-level migration taxonomy

Every field change falls into exactly one row. The decision is made
**before** writing the change, and the row determines whether a
`serde` attribute suffices or an envelope migration step is required.

### 3.1 Additive fields — `#[serde(default)]` is enough, if the default is provably right

Add a field with `#[serde(default)]` (or `#[serde(default =
"fn")]`) and **no envelope bump** when *all* of the following hold:

- The field is absent from every previously written save, and the
  deserialised default is the value the field *would have had* in the
  old build (e.g. `Body::external_accel` defaulting to `Vec3d::ZERO`
  at a step boundary, `PhysicsWorld::contact_state` /
  `attachments` defaulting to empty for saves taken before contacts
  existed — both already done this way).
- The default is a constant, not a function of other fields. A
  default that should be *derived* from saved state (e.g. a dwell
  timer derived from a contact record, a new `spin` derived from
  `velocity`) needs a migration step, because `#[serde(default)]`
  cannot see the other fields.
- The field's absence cannot change physics. If an old save silently
  gaining a non-zero default would alter the future, it is not
  additive — it is a type/semantics change (§3.3).

Note the asymmetry this creates: `#[serde(default)]` without a version
bump means *new builds reading old saves* work, but *old builds
reading new saves* already fail on the version gate only if the
envelope bumped. For a pure `default` addition the version gate is
deliberately *not* the protection — serde's tolerance is. That is
acceptable only because the default is provably identity, and it is
why §7 insists on `deny_unknown_fields`-style auditing at the
*version gate* rather than relying on defaults alone.

### 3.2 Renamed fields — always a migration step; `#[serde(alias)]` is only a bridge

A rename (`warp` → `warp_multiplier`, `radius` → `collision_radius`)
is the highest-risk change in the taxonomy: the old key is present
and the new key is absent, so plain deserialisation either errors
(missing field) or — if the new field is defaulted — **silently
substitutes the default for real saved state** (§7, example 1).

- **Required:** a `migrate_vN_to_vN1` step that moves the value from
  the old key to the new key, deletes the old key, and stamps the new
  version. Order inside the `Vec<Body>` and map iteration must be
  preserved — migrations touch keys, never reorder arrays.
- **`#[serde(alias = "old_name")]` is a temporary bridge only.** It
  makes old saves load without a chain step, but it also makes *new*
  saves load under the old name, and it leaves the old name accepted
  forever. It may be used during a transition release *in addition
  to* a migration step, never instead of one, and must be removed in
  the next bump. Prefer the migration step alone.
- A rename that also changes meaning (same name, new units) is a
  §3.3 type/semantics change, not a rename.

### 3.3 Type changes — migration step, faithful conversion or hard error

Examples: `f64` → `f32` (never — loses bits, breaks the bitwise
replay contract), `u32` → `u64` id (widening, safe), `string` enum
tag → structured enum, `Vec3d` as `[x, y, z]` array → `{x, y, z}`
object, `bool paused` → `enum SimMode`, integer `step_count` stored
as JSON number (fine) vs. string.

Rules:

- **Lossless widening only.** Convert `as u64`, `as f64` from an
  integer, split a packed representation. Reject (typed error, not a
  clamp) any value that does not fit: an id above `u32::MAX` in a
  widening step is fine, an id above `u64::MAX` is corrupt input.
- **Never narrow floats.** `f64 → f32`, truncating a fractional
  `accumulator_s`, or re-serialising through a lossy intermediate
  breaks ADR-0007 §4 bitwise replay. If a type change would narrow,
  the field must be kept at `f64` (or the change is a breaking
  change, §6).
- **Enum renames / new variants:** map old tags to new tags
  explicitly in the step; an unknown tag is a hard error, not a
  fallback to the first variant. Adding a variant that old saves
  cannot produce is free (no migration needed); *removing* a variant
  that old saves may contain requires mapping it or refusing those
  saves (§6).
- **Unit changes** (e.g. `sim_time_s` → `sim_time_ms`) are type
  changes in disguise: the step must rescale with exact arithmetic
  and the field must be renamed or version-gated so a reader cannot
  mistake units. Prefer adding a new field and migrating the old one
  into it, rather than rescaling in place.
- **Structural changes** (splitting one struct into two, moving a
  field from `engine` into a section, or vice versa) are migration
  steps plus, for section moves, a section-version bump. Moving
  state across the engine/section boundary is a breaking change by
  definition: the other side must learn to read it.

### 3.4 Removed fields — drop only in a migration step, only if provably dead

Deleting a field from the struct without a step leaves the old key in
every old save. With serde's default tolerance that key is silently
ignored on load (§7) — which is *correct* only if the field carried
no authoritative state. The step's job is to delete the key
explicitly so that, after the chain, `deny_unknown_fields` (§7.3)
proves no stale key survives. Removing a field that *did* carry
authoritative state (e.g. dropping `next_id`) is a breaking change:
the new build cannot reconstruct it, and must refuse old saves
(§6) rather than invent it. `next_id` is the canonical example:
`ids_stable_across_save` exists precisely because re-deriving it as
`max(id) + 1` is wrong when the highest-id body was removed.

### 3.5 Decision summary

| Change | Envelope bump? | Mechanism |
|---|---|---|
| Add field, constant identity default | No | `#[serde(default)]` |
| Add field, default derived from other fields | Yes | Migration step |
| Rename field | Yes | Migration step (move + delete old key) |
| Lossless widening / representation change | Yes | Migration step, reject overflow |
| Narrowing float, unit change, variant removal | Yes — breaking | §6: map, or refuse |
| Remove dead (non-authoritative) field | Yes | Migration step deletes key |
| Remove authoritative field | — | Breaking: refuse old saves, or reintroduce |
| Add enum variant (unreachable from old saves) | No | Derive only |

## 4. Content versioning: definitions vs. state

### 4.1 The distinction the save format already makes

A save stores **state** (bodies, ids, positions, velocities,
attachments, RNG word) and, per ADR-0007 §3, regenerates **content**
(system geometry) deterministically from `SEED = 42` in
`crates/stellar-demo/src/system.rs`. A content update — retuning a
planet's mass, moving a station, adding a port, changing a spawn —
changes definitions, not the physics kernel. The question is what an
old save means against new definitions.

### 4.2 What is currently missing

ADR-0007 §3 requires the demo section to carry `system_seed: 42`,
`content_spec_version`, and `saved_rng_state: u64`, with a load
against a different spec failing loudly as `ContentSpecMismatch`.
**None of this is implemented**: `snapshot.rs` has no content fields,
`save.rs` saves only `DEMO_SECTION_VERSION = 1` payload, and
`system.rs`'s `SEED` is a compile-time constant. Until §4.3 is
implemented, a content change is undetectable at load time and the
only protection is the (also unimplemented) id-match check. This is
the single most important gap in this document's scope: it is
cheaper to stamp the pair now, before any content change ships.

### 4.3 Specification

1. **Stamp the pair in the demo section** (content is demo-owned, so
   it does not belong in the engine envelope): `system_seed: u64`
   and `content_spec_version: u32`, written on every save, checked
   on every load *before* `SectionRegistry::apply` / before the
   world swap. A new `SnapshotError::ContentSpecMismatch { found,
   expected, seed_found, seed_expected }` (or a section error
   carrying the same data) — never a panic, never a partial swap,
   same contract as `UnsupportedVersion`.
2. **Seed is part of the identity.** Two builds with the same
   `content_spec_version` but different seeds generate different
   systems. Check both; a seed mismatch is a hard error even if the
   version matches.
3. **A content digest catches same-version edits.** A version number
   only changes when the author remembers to bump it. Add a cheap
   canonical digest (e.g. FNV-1a or a short hash over a canonical
   serialisation of the definition tables: body names/kinds/mass/
   radius, port layouts, spawn checkpoints) stored alongside the
   version. A digest mismatch with a matching version is a
   hard error in the same shape — it means the version was not bumped,
   and guessing which definitions the save was written against is
   exactly what this prevents. (The digest is a development guard,
   not a security boundary.)
4. **Verify ids against regenerated content.** After generating the
   system from the saved seed, assert that every saved body id maps
   to a generated body with the same name/kind (ADR-0007 §2's id-match
   rule), and that every saved attachment references a `BodyId` +
   `PortId` that still exists in the new port layout. A missing id
   or port is a hard error (§6) — re-binding an attachment to a
   "nearest" port is a silent physics change.

### 4.4 What a content change may and may not do to an old save

| Content change | Old save | Why |
|---|---|---|
| Visual only: mesh, material, colour, lighting preset | Load normally | Presentation is recomputed; state is authoritative |
| Body mass / radius / kind of a body *present in the save* | Load, but see note | The save carries its own `mass`/`radius`/`kind` — the saved state wins for physics. The definition change affects only *new* games and visual scale. If the new definition is meant to be authoritative (a "rebalanced" station), that is a breaking change and must be a hard error via the digest check, not a silent override |
| New body / port / station added | Load normally | Generated content not in the save simply is not spawned into the loaded world; the loaded world is the saved `Vec<Body>`, not a regeneration. (Do not merge generated bodies into a loaded world — that would invent state) |
| Body removed / renamed, or id reassigned | Hard error | Id-match check (§4.3.4) fails; saved ids would bind to different bodies |
| Port removed / renamed / relocated on a body with saved attachments | Hard error | Attachment state references the port; no safe remap exists |
| Spawn checkpoint moved | Load (state wins) | The checkpoint is only used for respawn; the loaded ship state is from the save. If respawn semantics change, bump the section and migrate the checkpoint explicitly |
| Initial conditions / orbit parameters changed | Load normally | Only affects generation of *new* games; a save is already past genesis. This is the common case and must not brick saves |
| `StepConfig` defaults changed (integrator, softening) | Load, saved config wins | `step_config` is saved; defaults apply only to new worlds. (Changing the *meaning* of a saved `StepConfig` field is an envelope change, §3.3) |

The general principle: **the save is authoritative for state;
content definitions are authoritative only for things the save does
not record** (presentation, respawn points, ports for *future*
docks). When a content change touches something the save *does*
record, the change is a schema change in effect and must go through
the §6 policy, not a quiet content bump.

## 5. Fixture-based migration tests (the test-fixture protocol)

ADR-0007 §4/Verification requires `v1_fixture_still_loads` and one
committed fixture per version. This section makes that a protocol,
because a fixture that is regenerated by the test it guards proves
nothing.

### 5.1 Layout and naming

```
crates/stellar-engine/tests/fixtures/
  v1/
    pocket-world.json          # envelope v1, engine-only
    docked-pair.json           # envelope v1, attachments + contact state
    mid-warp-paused.json       # envelope v1, accumulator/warp/paused
  v2/                          # added when CURRENT_VERSION becomes 2
    ...
  fixtures.toml                # manifest, §5.3
```

- One directory per **envelope** version. Section fixtures live with
  their section's owner (e.g. `crates/stellar-demo/tests/fixtures/demo-v1.json`),
  because section versions are independent (§1).
- File names describe the *scenario*, never the test: the scenario is
  the oracle (§5.2). `pocket-world`, `docked-pair`, `mid-warp-paused`
  reuse the scenarios already exercised by `snapshot_roundtrip_bitwise`,
  `replay_determinism`, and `mid_warp_and_paused_roundtrip` in
  `snapshot.rs` — fixtures must be *real saves of the scenarios the
  physics tests care about*, not minimal `{"version": 1}` stubs.

### 5.2 Fixture contents

Each fixture is a **real save file produced by the build that
originally wrote that version**, committed verbatim. It must include:

- A multi-body world with `next_id` gaps (a removed id) so
  `next_id` reconstruction is exercised.
- Non-trivial `contact_state` and `attachments` state (the two
  `#[serde(default)]` fields — the exact fields most likely to be
  silently defaulted).
- Non-default `accumulator_s` / `warp` / `paused` in at least one
  fixture.
- A demo section with a non-zero `rng_state` and real HUD fields.
- At least one fixture with edge `f64`s (`-0.0`, subnormal) if the
  version's codec claim depends on it; otherwise the f64 corpus test
  in `snapshot_roundtrip_f64_edge_corpus_bitwise` covers the codec.

Fixtures are **frozen inputs**. They are never rewritten by a test,
never "tidied", and never regenerated when a later version ships.
If a fixture is found to be wrong, the fix is a new fixture file
with a distinct name and a manifest entry explaining why — the old
file stays, because it records what a real old build actually wrote.

### 5.3 Manifest

`fixtures.toml` records, per fixture: envelope version, the commit /
release that generated it, the scenario description, and the
**expected replay oracle** (§5.4): the bitwise state digest after
stepping the loaded world a fixed number of substeps (e.g. 1000 at
`dt = 10.0` with the fixture's saved `StepConfig`), computed by the
generation build. The manifest is the only place a fixture's
expectation is stored; the test must not derive expectations from
the code under test.

### 5.4 The tests (three layers, all required)

1. **Load-and-replay against the oracle (the real test).**
   For every fixture with version `< CURRENT_VERSION`: parse via the
   real JSON text path (`Snapshot::from_json` / `Snapshot::load`),
   assert `version == CURRENT_VERSION` after migration, assert the
   loaded world replays **bitwise** (ADR-0007 §4: `to_bits()` on every
   body field, `next_id`, `step_count`, `sim_time_s`, `StepConfig`,
   attachment/contact state) to the manifest's stored post-replay
   digest. This is the only layer that proves a migration preserved
   physics rather than merely producing parseable JSON. A
   self-consistency check (load → save → reload → replay, compare
   the two replays) is *also* required but is weaker: it proves
   migration idempotence and round-trip stability, not historical
   correctness, and must not replace the oracle.
2. **Step unit tests.** Each `migrate_vN_to_vN1` is tested in
   isolation against a hand-written input `Value` and an expected
   output `Value` (golden JSON), including: the source key is gone,
   the target key has the converted value, `version` is exactly
   `N+1`, unrelated keys are byte-for-byte untouched, and a malformed
   input (missing source key, wrong JSON type, overflowing integer)
   errors instead of defaulting. This catches step bugs without
   needing a fixture.
3. **Chain completeness.** A table-driven test asserts that every
   version `1..CURRENT_VERSION` has (a) a migration arm and (b) at
   least one fixture, and that a fixture for version `v` reaches
   `CURRENT_VERSION` in exactly `CURRENT - v` steps. Bumping
   `CURRENT_VERSION` without adding both fails CI, not a player.
   Negative fixtures: `version > CURRENT` → `UnsupportedVersion`;
   `version = 0` → error; a fixture with a *deleted* required key →
   `BadJson`/migration error, never a defaulted load (§7).

The harness should be a single `#[test]` iterating the manifest (or
one generated test per fixture) so a missing version is a named
failure, not a silently skipped directory.

### 5.5 Generating a fixture (one-time, reviewed)

When bumping from `N` to `N+1`: **first** commit a fixture generated
by the current (pre-bump) build, with its oracle computed by that
build; **then** write the migration and bump `CURRENT_VERSION`.
Regenerating after the bump is forbidden — the fixture must record
what version `N` actually wrote, including its bugs. The generation
step is a deliberate, reviewed commit (script or one-off test run,
then the generator is deleted or kept behind an explicit
`--regenerate` flag that normal `cargo test` never invokes).

## 6. Breaking-change policy: hard error vs. best-effort

Default posture: **hard error**. Best-effort is an exception that
must be justified per field, because a "best-effort" load that
succeeds with wrong state is worse than a refused load — the player
sees a plausible world that is not the one they saved.

### 6.1 Decision matrix

| Situation | Policy | Rationale |
|---|---|---|
| `version > CURRENT` | Hard error, no partial load, no panic | Old build cannot know new semantics; already implemented |
| `version < CURRENT`, migration chain exists | Migrate exactly, then load | The normal path |
| Migration step cannot convert faithfully (overflow, narrowing, unknown enum tag, missing required key) | Hard error (`Migration` / `BadJson`) | Guessing invents physics state |
| Physics field removed / renamed without a step | Hard error once §7.3 guards land; silent default today (the bug) | Default ≠ saved value |
| `next_id` not reconstructible | Hard error | Id collisions corrupt identity permanently |
| Content id/port mismatch (§4.3.4) | Hard error | Saved state binds to wrong definition |
| `content_spec_version`/seed/digest mismatch | Hard error | Definitions ≠ those the save was written against |
| Non-finite `f64`, zero RNG state, non-boundary capture | Hard error (already implemented) | Already-correct policy; do not relax |
| Unknown *section name* | Ignore (log one line) | Already implemented; a plugin this build lacks |
| Section version newer than registered impl | Hard error for a registered section | Already implemented |
| Section field missing / cosmetic HUD field absent | Best-effort default | Presentation only; wrong value is a visual difference, not a physics difference. The default must be a *presentation* default, and the section decode must still reject authoritative fields (e.g. `rng_state == 0`) |
| Unknown key inside a *current-version* payload | Hard error after §7.3 (`deny_unknown_fields`) | Within the version gate, an unknown key means a buggy writer or an incomplete migration — never legitimate |
| Field added with constant identity default | Best-effort (serde default) | §3.1; the default is provably what the old build would have used |

### 6.2 What "best-effort" may never mean

- No clamping or saturating a physics value into range.
- No substituting `0`, `1.0`, `false`, or "first variant" for a
  missing/wrong-typed authoritative field.
- No dropping a body, attachment, or contact record to make a load
  succeed.
- No repairing an illegal RNG state (the demo section correctly
  rejects `rng_state == 0` rather than "fixing" it).
- No auto-migrating a newer file backwards, and no load-time
  "upgrade" of the live world on failure. Load builds a complete
  replacement and swaps only on full success (ADR-0007 §5) — that
  invariant is what makes hard errors cheap.

### 6.3 Migration is not destructive to the original file

Migration happens on the in-memory `Value` only. The file on disk
keeps its old version until the next explicit F5, which writes
atomically (temp + `sync_all` + rename, already implemented). A
player who loads a migrated save and immediately quits has not lost
their old file; a player whose migrated load misbehaves can still
recover the original. Do not add a "rewrite the save in place on
load" behaviour — it would turn a recoverable migration bug into
data loss.

### 6.4 Deprecation

Migration steps are kept **indefinitely**. There is no "drop support
for v1 after two releases" in this codebase: the cost of keeping a
step is a few lines and a fixture, and the cost of dropping one is
every save written by an old build. If a step ever becomes genuinely
unmaintainable, that is a versioned hard error with a clear message
and a documented export path — never a silent refusal by deleting
the arm.

## 7. The trap: silent field loss

### 7.1 The mechanism

Serde's default for self-describing formats is to **ignore unknown
fields** [6][7]. Combined with `#[serde(default)]`, a schema change
that was not migrated does not fail — it produces a *plausible,
wrong* world:

1. **Rename without a step.** `warp` (saved: `100.0`) renamed to
   `warp_multiplier` with `#[serde(default = "default_warp")]`:
   old saves load with `warp = 1.0`. The load "succeeds", the HUD
   shows `Loaded`, and the next minute of flight runs at the wrong
   warp. Nothing logs anything.
2. **Removal without a step.** A field is deleted from `Body`; old
   saves still carry it, serde drops it, and any state it encoded
   (e.g. a dwell timer) vanishes without an error.
3. **Type change without a step.** A field changes from `f64` to a
   different representation; if the new field is defaulted, old
   values are discarded in favour of the default.
4. **Section decoders doing the same thing by hand.** The test
   section in `snapshot.rs` uses `.unwrap_or_default()` for
   `contact_message` and strict extraction for `hud_mode` /
   `rng_state` — the right instinct, applied inconsistently. Any
   `.unwrap_or_default()` on an authoritative field is a silent-loss
   site.

This is the failure mode the whole migration apparatus exists to
prevent, and it is invisible to tests that only check "the file
parses" — which is why §5.4 requires *replay against an oracle*,
not just deserialisation.

### 7.2 Why the current code is exposed

Today `CURRENT_VERSION = 1` and `migrate_value` refuses older
versions, so there is nothing to lose yet. The exposure begins with
the first bump if any of these ship together: a `#[serde(default)]`
on the renamed field, a struct change without a fixture, or a
section decode that defaults a field it should reject. All three
are one-line mistakes in otherwise-correct code.

### 7.3 Guards (in order of strength)

1. **Version gate first, typed decode last** — already done. A
   `Value` that has not passed the chain never reaches serde, so an
   incomplete chain cannot be masked by a lenient derive.
2. **`#[serde(deny_unknown_fields)]` on engine payloads once the
   chain exists.** Within the version gate (`version == CURRENT`
   after migration), an unknown key is by definition a bug — either
   the writer wrote something the reader does not know, or a
   migration step failed to rename/delete a key. Denying unknown
   fields converts every silent loss in §7.1 into a typed load
   error. It is compatible with the current structs (no
   `#[serde(flatten)]` anywhere in the snapshot path). It must be
   added *with* the first migration, not before: adding it today
   would only catch hand-edited files, which is fine, but the
   point is to catch incomplete migrations, and there are none yet.
   (Note: `deny_unknown_fields` does not catch a *missing* field
   that is defaulted — that is what the chain and fixtures are for.)
3. **Migration steps assert key consumption.** Each step deletes the
   source key it moved and its unit test (§5.4.2) asserts the
   output contains no source-version-only keys. Combined with (2),
   a leftover key fails the load loudly instead of being dropped.
4. **Save → load → save byte-stability.** A current-version save,
   loaded and re-serialised, must be byte-identical (modulo key
   order, which `BTreeMap` already fixes). Any field the writer
   emits that the reader drops breaks this test — it is a cheap
   global tripwire for §7.1.2 and §7.1.4.
5. **No `unwrap_or_default` on authoritative fields in section
   decoders.** Section decoders must use strict extraction
   (`.ok_or_else(...)`) for anything simulation-relevant and reserve
   defaults for presentation fields, documented as such.

## 8. Worked example: hypothetical v1 → v2

Illustrative only — no such change is proposed. Suppose v2 renames
`EnginePayload::warp` to `warp_multiplier`, adds `Body::spin: f64`
(default `0.0`, identity), and renames `Kind::DwarfPlanet` to
`Kind::Dwarf` in the serialised tag.

- `CURRENT_VERSION` becomes `2`; `migrate_v1_to_v2` moves
  `engine.warp` → `engine.warp_multiplier` (deleting the old key),
  inserts `spin: 0.0` into every `engine.world.bodies[i]`, and maps
  the tag `"DwarfPlanet"` → `"Dwarf"`. It stamps `version: 2`.
  No `serde(alias)`; `spin` gets `#[serde(default)]` so a v2 file
  written before `spin` was added (none — same release) is not a
  concern, and the chain step is the authoritative path for v1.
- Fixtures: `tests/fixtures/v1/pocket-world.json` (generated by the
  v1 build, with a body of kind `DwarfPlanet` and `warp: 100.0`)
  and `v1/docked-pair.json`, both with oracles computed by the v1
  build. The new tests assert the v1 fixtures load at version 2,
  replay 1000 steps bitwise to the v1 oracle, and that a re-save
  contains `warp_multiplier` and no `warp`.
- A v2 file loaded by a v1 build: `UnsupportedVersion` — correct,
  and unchanged by the migration work.
- A v1 file with `warp` deleted by hand: the step errors on the
  missing source key rather than defaulting to `1.0`.

## 9. Bump checklist

When any change in §3.5 with "Yes" lands, in this order:

1. Commit the old-version fixture(s) generated by the *current*
   build, with replay oracles, before touching the schema.
2. Write `migrate_vN_to_vN1` (pure `Value → Value`, stamps `N+1`,
   errors on malformed input) and its golden unit tests.
3. Bump `CURRENT_VERSION` (and the section/content versions only if
   that axis changed, §1). The chain-completeness test must fail
   until (2) and (1) are both present — that failure is the checklist
   working.
4. Add `deny_unknown_fields` to engine payloads at the first bump.
5. Run: `cargo test -p stellar-engine` (roundtrip, replay,
   `vN_fixture_still_loads` for every prior version, chain
   completeness, negative fixtures) and the demo F5/F9 hand test
   with an old-version fixture.
6. Record the change in the ADR or a follow-up research note:
   which row of §3.5 it was, what the migration does, and whether
   any old save is refused under §6.

## Sources

[1] *42 Save Format Changes, No Broken Saves* — one step per version
    in a loop; each step stamps its own version; old shapes kept
    verbatim. https://pcworkman.dev/guides/save-migration-without-breaking-saves/
[2] Flyway — versioned migrations applied in order, exactly once;
    published migrations are immutable, fix forward.
    https://documentation.red-gate.com/flyway/flyway-concepts/migrations/versioned-migrations
[3] `serde_evolve` — versioned structs with per-version conversions.
    https://docs.rs/serde-evolve/latest/serde_evolve/
[4] `serde_versioned` — versioned serialisation with `FromVersion`
    conversions. https://docs.rs/serde_versioned/latest/
[5] Choicekit — save migration: bump `saveVersion` on rename, type
    change, or new required field; apply migrations in sequence.
    https://iceman8911.github.io/choicekit/guides/choicekit/4-migration/
[6] Serde — `#[serde(deny_unknown_fields)]`: by default unknown
    fields are ignored for self-describing formats.
    https://serde.rs/container-attrs
[7] *How to Handle Unknown Fields in Serde* — unknown fields are
    silently discarded by default; a field the struct does not know
    "vanishes". https://www.rustfaq.org/en/how-to-handle-unknown-fields-in-serde/
[8] Save versioning/migration references (read version first; newer
    → refuse; older → migrate step by step).
    https://www.strayspark.studio/blog/complete-guide-save-systems-unreal-engine
[9] Golden/compat fixture practice — one committed fixture per
    format version, decoded by current code in CI, never regenerated
    by the test. https://github.com/OpenStaticFish/ZigCraft/issues/882
