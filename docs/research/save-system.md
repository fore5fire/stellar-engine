# Research: overall save system architecture

**Status:** Proposed target architecture and current-code gap analysis. No implementation is implied by this document.

**Inputs:** `docs/adr/0007-snapshot-schema.md`, `docs/research/save-slots.md`, `docs/research/save-thumbnails.md`, and the current snapshot/save code in `crates/stellar-engine/src/snapshot.rs` and `crates/stellar-demo/src/save.rs`.

> The opening status in `save-slots.md` is stale: a partial slot manager, index, `.prev` backup, ring rotation, and thumbnail helpers already exist. This document describes the target contract, reconciles the two research briefs, and identifies what remains to be implemented or corrected.

## 1. Design invariants

1. **One authoritative snapshot format.** Every quicksave, manual save, and autosave is an ADR-0007 `stellar-snapshot` JSON envelope. Slot identity, display metadata, and thumbnails are sidecar data, not physics state.
2. **Capture only at a substep boundary.** No save may contain partially applied thrust, an in-flight contact/attachment resolution, or a mid-step cache. The snapshot is captured and validated completely in memory before a destination is touched.
3. **Validate, then swap.** A load parses, migrates, validates, and decodes all required state into staging values. Live world, simulation configuration, control, docking, and scripting state are replaced only after the entire operation succeeds.
4. **Never destroy the last good generation.** Writes use a synced sibling temporary file and atomic rename where the platform supports it. A slot retains its previous generation as `.prev`; a failed save must not delete the only good file.
5. **Content identity is part of the contract.** A save made with different system content must fail explicitly, never silently regenerate or remap state.
6. **Presentation is optional.** Cameras, render-local transforms, GPU resources, caches, and thumbnails are recomputed or omitted. Their absence never invalidates a save.

The determinism guarantee remains the ADR-0007 same-binary/same-CPU-target guarantee: loading a boundary snapshot and stepping a fixed input script must reproduce authoritative state bitwise. Cross-platform bitwise replay is not claimed.

## 2. Ownership and storage layout

| Layer | Owner | Responsibility |
|---|---|---|
| Snapshot codec | `stellar-engine::snapshot` | Envelope, section registry/codecs, deterministic JSON, validation, migrations, and generic atomic byte-write support. No slot policy or content policy. |
| Slot manager | `stellar-demo` save layer | Save root, slot IDs, index, backups, autosave policy, load/save menus, thumbnails, and HUD reporting. |
| State owners | physics and demo | Define authoritative state and section payloads. Demo state is staged and committed as a unit. |
| Settings | demo | Persistent autosave and UI preferences in a separate, versioned `settings.json`, not in the snapshot index. |

The default root should be the per-user data directory, `<data_dir>/stellar/saves/`, with `--saves-dir <path>` for tests and headless runs. The current relative `saves/` path must not silently create a different save library when the working directory changes. A one-time legacy import may copy a valid `./saves/quicksave.json` into the new root; it must verify the snapshot first and must not move or delete the legacy file.

```text
<root>/
  index.json                 # versioned slot metadata; display only
  settings.json              # versioned player preferences
  quicksave.json
  quicksave.json.prev
  manual-01.json[.prev]      # through manual-09
  autosave-00.json[.prev]    # through autosave-03
  <slot-key>.g<generation>.png
```

WASM has no filesystem save adapter in this design. F5/F9, slots, autosave, and thumbnails must show a labelled unavailable message rather than reporting success. A future IndexedDB adapter can implement the same slot-manager interface without changing the snapshot codec.

## 3. Snapshot envelope and state contract

The envelope remains:

```json
{
  "format": "stellar-snapshot",
  "version": 1,
  "engine": { "world": {}, "step_config": {}, "accumulator_s": 0.0, "warp": 1.0, "paused": false },
  "sections": {
    "demo": { "version": 1, "data": {} }
  }
}
```

- `format` must exactly match; `version` is a monotonically increasing unsigned integer, not semver.
- `engine` contains authoritative physics and time state: ordered bodies and IDs, `next_id`, step count, simulation time, contacts/attachments, `StepConfig`, accumulator remainder, warp, and pause state. Fixed timestep and other simulation inputs must either be saved or be immutable, build-verified constants.
- Registered sections contain game-owned authoritative state. The demo section must include ship/control or intent state needed for continuation, post-load RNG state, docking runtime where it is not already represented by physics attachments, and content identity. HUD message timers and other presentation-only flags may be included only if their restoration policy is explicit.
- The engine must not name demo types. The demo declares which sections are required; unknown optional section names are ignored with a log message. A missing required section, a newer unsupported section version, or a section decode failure is a typed error.
- `AccelCache`, transforms, `FrameOrigin`, camera state, LOD, GPU handles, and generated geometry are not serialized. Generated geometry is recreated from the saved content identity and checked against saved IDs and port definitions.
- Every numeric field that can affect simulation or section state must be finite on both save and load. Validation must cover section values, attitudes, contacts, attachments, dwell timers, and accumulator/warp state, not only the currently checked body fields.
- JSON must have a deterministic representation for all state. Contact pairs, attachment ports, and dwell records with tuple keys must be encoded as ordered arrays of records or another explicit, deterministic representation; serde tuple-keyed JSON maps are not a valid format contract.

## 4. Slots and metadata

### 4.1 Slot classes

| Class | Slots | Writer | Load behavior |
|---|---|---|---|
| Quicksave | `quicksave` | F5 only | F9 only; never another slot |
| Manual | `manual-01` … `manual-09` | Explicit save menu/key with overwrite confirmation | Load menu; deletion requires confirmation |
| Autosave | `autosave-00` … `autosave-03` | Autosave triggers only | Load menu, optionally newest-first; never F9 |

The classes are write-isolated by construction. Autosave never advances or overwrites manual/quicksave entries, and manual/quick writes never advance the ring. Each slot has one `.prev` generation. Deleting a slot removes only that slot's primary, backup, generation-matched thumbnails, and index entry.

### 4.2 Index and generation metadata

The recommended target is index format v2 with per-slot `current` and `previous` entries, because the current flat v1 entry cannot retain full metadata for both generations. A v1-to-v2 migration must preserve existing entries and thumbnail names.

Each `SlotMeta` records generation, wall-clock save time, simulation time, step count, warp/pause, derived location/dock state, body count, content identity, snapshot version, file name, SHA-256, size, thumbnail name, and status (`ok`, `corrupt`, or `rebuilt`). Metadata is display-only: loading always reparses and revalidates the snapshot, and the snapshot wins over a stale index.

Generation numbers are per-slot and monotonic while the index is valid. They scope thumbnail filenames. A bare ADR snapshot does **not** contain a generation, so exact generation recovery after losing `index.json` is impossible from the snapshot alone. Rebuild must therefore parse primary and `.prev` files, use file mtime for unknown wall time, mark entries `rebuilt`, and clear unverifiable thumbnail references. It must not guess a picture/generation pairing or reuse a generation number found in existing thumbnail artifacts. If exact monotonicity across index loss is required, add a versioned slot sidecar or explicit snapshot metadata in a later format revision; do not claim that the current files provide it.

Index corruption triggers a scan/rebuild rather than making valid snapshots inaccessible. Thumbnail and deletion paths must be constructed from validated slot IDs and generation numbers, never from untrusted paths in a corrupt index.

## 5. Autosave policy

Autosave triggers only raise a pending request. The actual write occurs at the next substep boundary, coalesces concurrent triggers, and is limited to one ring write per frame.

| Trigger | Policy |
|---|---|
| Docking and undocking | Save after the transition settles; docking may override the normal wall-clock throttle. |
| Warp change | Save after the new warp has settled for one frame; rapid changes coalesce. |
| Interval | Fire when either 120 wall seconds or 600 simulation seconds has elapsed, whichever comes first. Enforce at least 30 wall seconds between writes, except docking. |
| Session start | Save at the first boundary of a fresh run, not after a load; skip benchmarks. |
| Clean shutdown | Best-effort ring write at a boundary; never block exit indefinitely and never save on panic/abort. |

The ring chooses the empty or lowest-generation entry, with deterministic tie-breaking. After an index rebuild without reliable generations, use a documented fallback ordering based on simulation time, step count, and mtime; do not pretend the fallback is the original generation order.

Autosave is enabled by default, with wall interval, simulation interval, ring size, and enablement persisted in `settings.json`. Loading resets interval timers so a load does not immediately overwrite the recovery ring. F9 never triggers autosave. Autosave failures are logged and shown once transiently; they never stop the simulation or crash-loop on an unwritable disk.

## 6. Thumbnails

Thumbnails follow the asynchronous correction in `save-thumbnails.md`, not the synchronous steps in `save-slots.md` §6.2:

1. Commit and verify the snapshot and index first with `thumbnail: null`.
2. Enqueue a thumbnail request after the save succeeds. Capture at most one Bevy `Screenshot` in flight on a later rendered frame; never wait for readback on the simulation/save path.
3. On arrival, commit only if the slot still exists and its indexed generation still matches. A later save or deletion makes the request stale.
4. Centre-crop to 16:9 and encode RGB8 PNG at 320×180, retrying at 160×90 if necessary. The hard cap is 64 KiB; if both encodings exceed it, omit the thumbnail.
5. Write the PNG to `<slot-key>.g<generation>.png` using atomic byte writes, then atomically patch the index. PNG or index-patch failure leaves a valid save with no thumbnail or a harmless orphan.

There is no retry, no thumbnail in headless/bench/WASM mode, and no save failure caused by capture, encoding, timeout, quit, or a missing window. The picker lazily decodes visible images into a cache and uses a placeholder for missing/corrupt PNGs. Current and previous generations retain their own filenames so a `.prev` load displays the matching picture. Prune superseded PNGs only after the index update that supersedes them. A next-frame capture is an illustrative image, not a frame-exact record of the saved physics state.

## 7. Versioning and migration

- **Envelope version:** `version == CURRENT` deserializes directly. For `version < CURRENT`, apply an ordered chain of pure `serde_json::Value` migrations before typed deserialization. For `version > CURRENT`, return `UnsupportedVersion` without touching live state.
- **Section versions:** Each registered section has its own version and migration chain. Engine migration must not rewrite opaque section payloads. Newer section versions are rejected; missing required sections are errors; unknown optional sections are ignored.
- **Additive changes:** `#[serde(default)]` is allowed only for genuinely additive fields. Renames, removals, transformed values, and semantic changes require an explicit migration step.
- **Fixtures:** Every version transition needs a committed old-format fixture that loads and replays. A failing migration must leave the destination and live simulation untouched.
- **Index/settings versions:** These have independent `format`/`version` headers and migrations. In particular, flat index v1 must be migratable to the recommended nested v2 representation without losing slot data.

## 8. Content versioning

Content identity is separate from schema versioning. The demo/content section stores at least:

```json
{
  "seed": 42,
  "spec_version": 1,
  "spec_hash": "sha256-of-canonical-content-manifest"
}
```

The seed must be nonzero where required by the RNG. `spec_version` identifies the content contract; the hash detects content edits that did not bump the version. On load, regenerate the system from that identity and compare body IDs, port definitions, and attachment references before accepting the staged state. A mismatch returns `ContentSpecMismatch` and leaves live state unchanged.

Post-load RNG state is saved separately from the system-generation seed and is validated as nonzero. Missing content identity in a legacy save may be migrated only when the legacy format is known unambiguously (for example, the existing seed-42/content-v1 format); otherwise it is rejected rather than assumed compatible. Content changes require an explicit content migration or user action, never an automatic silent rewrite.

## 9. Corruption handling and write/load protocols

### 9.1 Save protocol

1. Capture at a boundary, recursively validate finiteness, encode every section, and serialize to bytes. Any failure leaves primary, backup, index, and thumbnails untouched.
2. Write a sibling temporary file, flush and `sync_all`, then fully parse and decode the temporary snapshot before committing it. Verify its bytes/hash where an index entry exists.
3. Preserve the old primary as `.prev` and install the new file using atomic replacement where available. **Do not use remove-then-rename as a fallback**: it can delete the only good save if the second rename fails. On platforms without a safe replacement operation, fail or use a verified backup protocol; surface the error.
4. Re-read and fully validate the landed file, then atomically update the index. An index failure must be visible and trigger rebuild; it must not be silently discarded while claiming a fully committed metadata update. The valid snapshot remains recoverable by scan.
5. Sync the parent directory after rename where supported for power-loss durability. If verification or restoration fails, report both the original and restoration errors; never claim the old save is safe without evidence.

Only stale temporary files may be cleaned automatically. Corrupt snapshots and `.prev` files are retained for inspection or explicit user deletion.

### 9.2 Load protocol

For an explicitly selected slot, try the primary and then that same slot's `.prev` generation. Each attempt performs byte/hash checking when metadata is available, envelope parsing, migration, complete finite validation, required-section decoding into staging state, and content-identity/ID validation. Only then is the complete replacement state swapped in.

- Fallback never crosses slot classes. The recommended F9 behavior is primary → `quicksave.json.prev` only, with an explicit “previous generation” HUD message; it never silently selects a manual or autosave slot. This chooses the behavior in `save-slots.md` §6.4/current code over the conflicting primary-only wording in §5.2. If primary-only F9 is desired instead, that is a deliberate UX change and needs its own contract and test.
- If both generations fail, return a typed error, show `Load failed: <reason>`, mark the entry corrupt on a best-effort index update, and leave live state bitwise unchanged.
- Missing files are normal errors. Wrong format, malformed JSON, wrong types, null/non-finite numbers, unsupported versions, missing required sections, checksum mismatch, and content mismatch never panic or exit.
- A corrupt index is rebuilt from snapshots; an index mismatch never causes a snapshot to be loaded without revalidation.

## 10. Gaps in the current implementation

| Area | Current state | Required gap to close |
|---|---|---|
| Slots and UI | Nine manual slots, four ring entries, index, `.prev`, and basic Shift/Alt handlers exist. | No production slot picker, overwrite/delete confirmation, complete HUD contract, per-user root, `--saves-dir`, legacy import, or WASM stub. `save-slots.md`’s “exactly one save” premise is outdated. |
| Atomic writes | `write_atomic` and the demo PNG writer attempt remove-then-rename after a failed rename; slot code retires the primary before writing and ignores some restoration/index errors. | Remove the destructive fallback, verify the complete section payload before commit, handle restoration/index failures explicitly, and add parent-directory sync. |
| Load staging | Demo control is cloned, but the registry can apply multiple sections sequentially and the demo does not require its section. Dock/runtime resources are not all staged. | Require `demo`, stage every resource/section, and commit only after all validation, including content and dock state, succeeds. |
| Physics JSON | Contacts/attachments/dwell use tuple-keyed maps in Rust; existing roundtrip coverage largely uses empty state. | Define deterministic JSON record encoding and test nonempty contact, attachment, and dwell state. Actual demo docking uses separate `DockState`/`StationRuntime`, which is not restored by the current load path. |
| Validation | Finite checks cover selected fields only; load does not rerun full finite validation. Quaternion components are cast to `f32` without checking overflow, and write verification does not decode sections. | Validate all numeric state on save/load and section data during write verification; reject invalid quaternions and overflow. |
| Migration | `migrate_value` is a v1-only stub; lower versions are refused and demo section versions are exact-only. No committed migration fixtures. | Implement ordered envelope/section migrations and versioned fixture/replay tests. |
| Content identity | System seed is a private constant and no seed/spec/hash is saved or checked. RNG and several continuation inputs are absent from the demo section. | Add content identity, mismatch errors, regenerated-ID/port checks, post-load RNG state, and all required simulation inputs. |
| Metadata | Current index is flat v1 and lacks full previous metadata, hashes, location/dock/body/content fields. Rebuild assigns generation 0 and drops thumbnail associations; listing can trust stale metadata. | Adopt a versioned metadata migration, rebuild safely, expose status, and derive display metadata from verified snapshots. |
| Autosave | Only docking calls `autosave`; other triggers, coalescing, throttling, persistent settings, and post-load timer reset are absent. | Implement the trigger/state machine and ring policy, including undock/warp/interval/session/shutdown behavior. |
| Thumbnails | Encoding, atomic byte writing, queue, and commit helpers/tests exist, but production `main.rs` does not wire capture/request systems. | Wire the two-phase asynchronous flow and test stale generation, timeout, fallback, and picker behavior. |
| Deletion safety | Index-provided thumbnail names are joined to the root without validating that they are simple filenames. | Reject absolute paths, `..`, and foreign names; derive deletion paths from validated slot IDs. |
| Tests | Existing tests cover basic codec roundtrip/replay, slot isolation, ring rotation, fallback, and thumbnail helpers. | Add failure injection, nonempty physics state, migration fixtures, content mismatch, production wiring, and crash-window coverage listed below. |

## 11. Proposed tests

### Codec and deterministic state

- `snapshot_roundtrip_bitwise`: real JSON text, the full f64 edge corpus (`-0.0`, subnormals, large/small finite values), and all authoritative fields.
- `nonempty_contact_attachment_roundtrip`: contacts, attachments, port definitions, and dwell timers survive JSON with deterministic ordering; follow with a 1000-step replay from mid-dock and post-contact states.
- `ids_stable_across_save`: body IDs, insertion order, `next_id`, and regenerated content IDs remain stable.
- `invalid_numeric_state_is_rejected`: NaN/infinity, JSON `null`, invalid attitudes, overflowing quaternion components, and invalid section numbers fail on both save and load.
- `section_failure_is_atomic`: a later section decode failure leaves every staged/live resource unchanged; a missing required `demo` section is an error.

### Migration and content

- `v1_fixture_still_loads_and_replays` plus a fixture for every new envelope/section/index migration.
- `version_mismatch_is_error_not_panic`: wrong format, newer envelope, newer section, missing required section, and unknown optional section have distinct expected outcomes.
- `content_mismatch_is_clean_refusal`: changed seed, spec version, or spec hash returns `ContentSpecMismatch` without mutating live state; legacy missing-identity cases follow the explicit compatibility policy.
- `rng_state_roundtrip`: post-load RNG state is preserved and zero is rejected.

### Slots, durability, and corruption

- `slot_write_preserves_previous_generation`: save twice, corrupt the primary, and load the same slot’s `.prev` with matching metadata/thumbnail.
- `write_failure_never_touches_destination`: inject capture, temp-write, rename, verification, and index failures at each protocol step; the previous good generation remains recoverable.
- `atomic_write_does_not_remove_good_destination`: simulate a failed replacement and prove remove-then-rename cannot delete the only good file.
- `index_rebuild_from_scan`: missing/corrupt index recovers snapshots, marks entries rebuilt, clears unverifiable thumbnails, and never reuses generation-scoped artifact names.
- `load_failure_leaves_live_state_untouched`: corrupt primary and backup, wrong content, and malformed sections all preserve world/sim/control/dock state bitwise.
- `corrupt_files_are_retained`: failed loads mark status without deleting evidence; only explicit deletion removes files.
- `deletion_cannot_escape_root`: malicious absolute/`..` index thumbnail paths are rejected.

### Autosave and thumbnails

- `autosave_ring_rotates_and_never_touches_manual`: five triggers produce ring order 00, 01, 02, 03, 00 while manual/quicksave bytes remain unchanged.
- `autosave_triggers_coalesce_and_throttle`: dock/undock, warp mash, wall/sim intervals at 1000× warp, paused operation, session start, shutdown, and post-load timer reset.
- `autosave_failure_is_nonfatal`: unwritable root logs/reports once and the simulation continues.
- `f9_never_loads_another_slot`: with only manual/autosave entries present, F9 errors or uses only the quicksave backup according to the chosen contract; live state remains unchanged on failure.
- `thumbnail_generation_matching`: current and previous saves have distinct PNGs; a late capture from an older generation is dropped; a `.prev` load shows the previous picture.
- `thumbnail_failures_do_not_fail_save`: headless, bench, WASM, timeout, unsupported format, over-budget encode, and PNG/index write failures leave a loadable snapshot.
- `thumbnail_downscale_and_budget`: synthetic pixels verify 320×180 RGB8 output, 160×90 fallback, and the 64 KiB cap.

### Manual/GPU verification

Exercise F5/F9, manual save/load, docked save/load, autosave during docking and high warp, thumbnail appearance after a later frame, corrupt-file HUD errors, and process termination during a write. Compare authoritative state and reference captures where the ADR requires them; do not require thumbnail or render pixels to be bitwise identical across drivers.

## 12. Product decisions still open

- Confirm whether F9 should permit the same-slot `.prev` fallback (recommended above) or be primary-only.
- Confirm the recommended index v2 migration versus retaining flat v1 with reduced previous-generation metadata.
- Decide how generation monotonicity must survive index loss; a sidecar or explicit snapshot metadata is needed if exact recovery is required.
- Playtest the default four-entry ring, 120 s/600 s intervals, undock autosave, and manual-slot keybinds. These are tunable product choices, not changes to the snapshot format.
