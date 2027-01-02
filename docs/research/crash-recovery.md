# Research: crash recovery, atomic writes, and last-good saves

**Status:** Proposed target contract. No implementation is implied by this
document.

**Scope:** local filesystem snapshots and their save index. The broader slot,
autosave, migration, and content-identity rules remain in
`docs/research/save-system.md`; this document defines the crash-safety
protocol and its acceptance tests.

## 1. Recovery invariants

1. A snapshot is captured and validated completely at a substep boundary
   before any destination is touched.
2. A write never truncates a destination or removes it to make room for a new
   generation. A process crash may leave the old file, the new file, or a
   temporary file, but never a partially written destination.
3. A save must not destroy the last verified-good generation. If the protocol
   cannot preserve that generation, the save fails and the existing files are
   retained for recovery.
4. Temporary files are uncommitted and are never load candidates.
5. Loads are staged and validated in full. A failed load leaves the live
   simulation, configuration, and control state unchanged.
6. The index is display metadata, not authoritative state. It is updated last
   and can be rebuilt by scanning and validating save files.

## 2. Files and temporary files

A slot uses the existing layout:

```text
<slot>.json          # current generation
<slot>.json.prev     # previous verified-good generation
<slot>.json.tmp.<pid>.<unique>  # uncommitted write
index.json           # display metadata; also written atomically
```

The temporary file must be a **sibling** of its destination, so the final
rename stays on one filesystem. Use a unique name and `create_new` semantics;
never reuse another writer's temporary file. Cleanup is best-effort and may
remove only stale temporary files after confirming that no writer is active.
Corrupt primary and `.prev` files are evidence: never delete them
automatically.

## 3. Atomic save protocol

1. **Capture and encode in memory.** Validate the boundary, all finite numeric
   fields, required sections, and content identity. Serialize the complete
   snapshot and required metadata. Any failure touches no destination.
2. **Write and sync a sibling temporary file.** Create it uniquely, write all
   bytes, flush, call `sync_all`, and close it. Re-read the temporary file and
   fully parse, migrate, validate, and decode it into staging state. Record
   its byte hash. A bad temporary file is never installed.
3. **Preserve the old generation non-destructively.** If the current primary
   is valid, copy it to a synced sibling temporary file, validate that copy,
   and atomically install it as `.prev`. Do not first delete an existing
   `.prev`, and do not move the primary away before the new file is ready.
   If the primary is corrupt or preservation would overwrite the only good
   `.prev`, abort the save or select another safe slot; never replace a good
   backup with a corrupt primary.
4. **Install the new snapshot atomically.** Rename the new temporary file over
   the primary only where the platform provides safe replacement semantics.
   Never use remove-then-rename as a fallback. On platforms without safe
   replacement, fail or use a verified generation-file plus atomic-pointer
   design; do not claim crash safety without one.
5. **Make the rename durable and verify the landed file.** Sync the parent
   directory where supported. Re-read the primary, verify its hash, and run
   the complete validation/decode path again. Only then atomically update
   `index.json` using the same temporary-file/sync/rename discipline. Advance
   generation or autosave-ring state only after that metadata commit.
6. **Handle failure without hiding it.** Before installation, the old primary
   and `.prev` remain in place. After installation, retain the previous good
   generation for fallback and report verification/restoration errors. If the
   index update fails, the valid snapshot may be recovered by a scan, but do
   not silently claim a fully committed save or advance the ring.

A failed temporary-file write may leave a stale temp file; it must not affect
subsequent loads. A failed index write may leave a valid but unindexed
snapshot; startup scanning must recover it without deleting either generation.

## 4. Crash and power-loss behavior

| Point of failure | Required recoverable state |
|---|---|
| Capture, temp write, flush, or temp sync fails | Old primary and `.prev` are unchanged; only the temp file may be cleaned. |
| Temp is valid but crash occurs before installation | Old generation remains loadable; temp is ignored. |
| Crash during rename | Atomic filesystem semantics expose old or new complete data, never a truncated hybrid; the previous generation remains available. |
| Crash after primary installation but before index update | New primary is valid and old `.prev` remains; missing/stale index is rebuilt by scanning. |
| Index write fails | Valid snapshot remains recoverable; metadata is marked incomplete and rebuilt rather than silently trusted. |
| Power loss | File `sync_all` protects contents, and parent-directory sync is required where supported for rename durability. Without it, recovery may fall back to `.prev` or scan; this limitation must be reported. |

## 5. Load and startup recovery

- Startup may rebuild a missing or corrupt index by scanning primary and
  `.prev` files. Every candidate is parsed, migrated, validated, and decoded;
  invalid files are retained and marked, not deleted.
- An explicitly selected slot tries its primary and then only that same
  slot's `.prev`. This includes the case where a crash left the primary
  missing. It never silently crosses slot classes or selects another slot.
- Each attempt performs hash checking when metadata is available, plus full
  envelope, section, finite-value, and content-identity validation before any
  live state is swapped.
- If both generations fail, return a typed error and leave live state
  bitwise unchanged. Do not automatically repair files by deleting evidence.
- Temporary files are never loaded. Startup cleanup removes only stale temp
  files, and only when there is no active writer.

## 6. Current implementation gaps

The current code does not yet satisfy this contract. In particular,
`stellar-engine::snapshot::write_atomic` and the demo byte writer contain a
remove-then-rename fallback; `SaveManager::retire_previous` removes an old
`.prev` and moves the primary before the new write; restoration and index
errors are not fully handled; and the parent directory is not synced after
rename. The protocol above specifies the required corrections rather than
claiming they are complete.

## 7. Required acceptance tests

These are proposed tests, not claims of existing coverage. Filesystem faults
should be injected at each protocol step, with byte comparisons before and
after the failure.

- `atomic_write_preserves_destination_on_temp_failure`: inject create, write,
  flush, and sync failures; the old destination remains byte-identical and
  loadable.
- `atomic_write_never_uses_remove_then_rename`: inject replacement-rename
  failure and prove the old destination is never removed or left missing.
- `temp_is_fully_validated_before_commit`: malformed JSON, a bad required
  section, non-finite values, and content mismatches in the temp file leave
  both primary and `.prev` untouched.
- `crash_before_install_leaves_last_good`: terminate a writer subprocess at
  temp creation, sync, and pre-rename points; restart and load the old
  generation.
- `crash_after_install_before_index_recovers`: terminate after primary
  installation and before index commit; scan/rebuild recovers the valid new
  snapshot and retains `.prev`.
- `last_good_survives_failed_overwrite`: after two good saves, inject failures
  into a third save and prove at least the previous verified generation remains
  loadable.
- `corrupt_primary_uses_same_slot_prev`: corrupt only the primary; explicit
  load succeeds from the same slot's `.prev` with the expected generation.
- `corrupt_primary_cannot_destroy_good_prev`: attempt an overwrite or autosave
  with a corrupt primary and valid backup; the backup is not deleted or
  replaced, and the unsafe slot is skipped or the save reports an error.
- `load_failure_leaves_live_state_unchanged`: corrupt both generations or
  supply an invalid section; world, simulation, and control state remain
  bitwise unchanged.
- `index_failure_is_recoverable`: inject an index-write failure; the snapshot
  remains valid, scanning rebuilds metadata, and ring state does not advance
  as though the commit succeeded.
- `temp_cleanup_is_narrow`: stale temp files are removed only when safe;
  primary, `.prev`, and corrupt evidence files are never removed by cleanup.
- `concurrent_writers_have_distinct_temps`: simultaneous writers cannot reuse
  or delete one another's temporary files.

Additionally, perform a manual/process-kill verification during a real save
and a power-loss or filesystem-fault-injection test for directory-sync
behavior. Record which generation was recovered at every interruption point.
