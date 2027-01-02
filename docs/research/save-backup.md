# Research: save backup, rotation, and recovery

**Status:** Proposed contract and test plan. No implementation is implied by this document.

**Inputs:** `docs/research/save-system.md`, `docs/research/save-slots.md`, `docs/adr/0007-snapshot-schema.md`, and the current save/snapshot code. This brief follows `save-system.md` where the older slot brief conflicts with it, especially on atomic replacement and same-slot F9 fallback.

## 1. Backup contract

Each save slot has one authoritative primary snapshot and at most one previous-generation backup:

```text
<root>/
  quicksave.json
  quicksave.json.prev
  manual-01.json
  manual-01.json.prev
  ...
  autosave-00.json
  autosave-00.json.prev
  ...
  autosave-03.json
  autosave-03.json.prev
```

The suffix is exactly `.json.prev`; there is no `.prev.prev` chain. A `.prev` file is not a separate slot and never supplies state to another slot.

The binding invariants are:

1. **Only verified generations rotate.** The primary and `.prev` files must be complete, parseable snapshots that have passed migration, finite-value validation, required-section decoding, and content-identity/ID validation.
2. **One previous generation per slot.** A successful overwrite makes the old primary the new `.prev`; the older `.prev` is superseded only as part of that verified save transaction.
3. **Never destroy the last good generation.** A failed capture, write, replacement, verification, or restoration must not leave only an unverified or missing snapshot. No remove-then-rename fallback is permitted when atomic replacement is unavailable; fail or use a verified backup/holding-copy protocol and surface the error.
4. **Failed operations do not advance policy.** A failed save does not advance the slot generation or autosave ring. Loading, rebuilding the index, and thumbnail work never rotate backups.
5. **Evidence is retained.** Corrupt primaries and backups are not automatically deleted. Only stale temporary files may be cleaned automatically; explicit slot deletion removes that slot's primary, backup, metadata, and generation-matched thumbnails.
6. **Metadata is display-only.** The index may describe current and previous generations, but it never substitutes for parsing and validating a snapshot. The recommended index v2 retains both generations' metadata.

## 2. Save and rotation protocol

The slot manager owns this policy; the snapshot codec remains responsible for the envelope and generic atomic byte writes.

1. Capture at a substep boundary and fully validate and encode the candidate in memory. A capture failure touches no destination.
2. Write the candidate to a sibling temporary file, flush and `sync_all`, then parse and fully decode that temporary file before using it.
3. If a valid primary exists, stage an exact, synced, fully validated copy of it for the `.prev` generation. Do not delete the old primary or old backup during staging. If the primary is corrupt, never replace a valid `.prev` with that corrupt file.
4. Commit with atomic replacement where the platform supports it: install the verified backup copy as `.prev` and the candidate as the primary without remove-then-rename. If safe replacement is unavailable, fail or use a verified holding-copy protocol. The implementation must preserve a recoverable verified generation across every crash window and must not clean up a holding copy that is the only good copy.
5. Re-read and fully validate the landed primary, verify its bytes/hash against the candidate, and sync the parent directory where supported.
6. Atomically update the index last, recording the new current generation and the old primary as previous. Advance the autosave ring only after the snapshot has been verified. An index failure after a valid snapshot install must be surfaced as metadata-stale and trigger scan/rebuild; it must not be silently ignored while claiming a complete metadata commit.

A failure before rotation leaves the original files untouched. A failure during or after rotation must use the verified backup/holding copy to restore or preserve a good generation; if restoration fails, report both the original and restoration errors and retain the artifacts. The API must not claim a fully rolled-back save without evidence.

### Rotation examples

- First save `A`: primary `A`, no `.prev`.
- Successful save `B`: primary `B`, `.prev` is exactly `A`.
- Successful save `C`: primary `C`, `.prev` is exactly `B`; `A` is no longer retained by that slot.
- A failed save `D` never installs an unverified `D` and never leaves only an invalid snapshot.

## 3. Autosave ring rotation

The four autosave slots form a ring, but each slot independently owns its own `.prev` backup.

- Choose the empty or lowest-generation ring entry, with deterministic ring-index tie-breaking. After index loss, use the documented fallback ordering of simulation time, step count, and mtime; do not claim the original generation order is known.
- Normal rotation is `autosave-00` → `01` → `02` → `03` → `00`.
- Wrapping to an occupied entry applies the same verified primary/`.prev` rotation to that entry. The ring is not a single global backup file and does not promise a contiguous eight-generation history.
- Autosave never writes manual or quicksave slots. Manual and quicksave saves never advance the ring. Disabling autosave leaves existing ring entries loadable.
- A failed write does not consume a ring position. A verified snapshot with a failed index patch remains recoverable by scan and must be reported accordingly.

## 4. Restore and recovery

### Load fallback

For an explicitly selected slot, try the primary and then that same slot's `.prev` file. Each attempt performs all applicable checks: trusted metadata hash/size verification, envelope parsing and migration, complete finite validation, required-section decoding into staging state, and content-identity/ID validation. Only after every check succeeds is the complete replacement state swapped in.

- F9 uses `quicksave.json` → `quicksave.json.prev` only, with an explicit “previous generation” message. It never selects a manual or autosave slot. A primary-only F9 policy would be a separate UX decision.
- A missing or invalid primary does not prevent trying its own `.prev`. A valid fallback load is reported as the previous generation; it does not silently promote, rename, or rotate files on disk.
- If both generations fail, return a typed error containing both causes where available, show `Load failed: <reason>`, mark the entry corrupt on a best-effort index update, and leave world, simulation, control, docking, and scripting state bitwise unchanged.
- Missing files are ordinary errors. Malformed JSON, wrong format/types, unsupported versions, non-finite values, missing required sections, checksum mismatch, and content mismatch never panic or exit.
- A trusted index hash mismatch fails that candidate and permits same-slot fallback. After an index rebuild, stale hashes must not be used to reject an otherwise fully valid snapshot; the snapshot remains authoritative and metadata is refreshed/rebuilt.

### Startup and index recovery

If `index.json` is missing or corrupt, scan the known slot IDs and parse both primary and `.prev` files independently. Rebuild current/previous metadata without discarding a valid backup, use file mtime for unknown wall time, mark entries `rebuilt`, and clear unverifiable thumbnail references. Do not guess exact generations or thumbnail/generation pairings after index loss. Valid snapshots remain loadable even when metadata cannot be rebuilt completely.

If the primary is missing or invalid and the `.prev` file is valid, the slot is recoverable through the normal primary-then-backup load path. If both are unusable, retain both for inspection and require explicit user recovery; never silently select another slot.

## 5. Required tests

### Rotation and write safety

- `first_save_has_no_previous_generation`: one save creates a valid primary and no `.prev`.
- `second_save_rotates_exact_previous_bytes`: after saves `A` and `B`, primary hashes to `B` and `.prev` hashes to `A`; index current/previous metadata matches the files.
- `third_save_retires_only_older_previous`: after `A`, `B`, and `C`, primary is `C`, `.prev` is `B`, and other slots are unchanged.
- `failed_capture_preserves_primary_backup_and_index`: non-boundary, non-finite, and section-encoding failures leave all existing bytes unchanged.
- `failed_candidate_write_preserves_good_generation`: inject temp write, sync, and candidate-validation failures; no unverified primary is installed.
- `atomic_replacement_failure_never_deletes_destination`: simulate replacement failure and prove no remove-then-rename fallback occurs; primary or `.prev` remains valid.
- `landed_verification_failure_restores_or_retains_good_copy`: inject a corrupt landed primary; verify restoration or verified holding-copy recovery, and check that restoration errors are reported together with the original error.
- `index_failure_leaves_snapshots_recoverable`: fail the final index patch after a valid install; loading and scan/rebuild still recover the snapshot and report metadata staleness.
- `crash_windows_preserve_a_good_generation`: terminate during candidate staging, backup staging, primary replacement, landed verification, and index update; restart and verify primary/backup/holding-copy recovery. Temporary cleanup must not delete the only good copy.

### Load fallback and recovery

- `corrupt_primary_falls_back_to_same_slot_previous`: save `A` then `B`, corrupt `B`, and verify that loading `A` from `.prev` restores the complete staged state and reports the previous generation.
- `missing_primary_also_uses_own_previous`: remove only the primary and verify the same behavior.
- `both_generations_invalid_leave_live_state_untouched`: corrupt or mismatch primary and backup, including malformed sections and content identity; verify a typed error, retained files, and bitwise-unchanged live state.
- `fallback_never_crosses_slots`: with only manual/autosave alternatives available, F9 errors or uses only `quicksave.json.prev`; it never loads another slot.
- `index_rebuild_recovers_primary_and_previous`: remove/corrupt the index and verify both valid generations are discovered, marked `rebuilt`, and assigned no unverifiable thumbnail or guessed generation pairing.
- `rebuild_with_only_valid_previous_keeps_slot_recoverable`: verify a valid `.prev` is not dropped when the primary is absent or corrupt.
- `corrupt_files_are_retained_and_only_stale_temp_is_cleaned`: failed loads and startup scans preserve evidence while removing only genuinely stale temporary files.
- `explicit_delete_removes_both_generations_only`: deletion removes the selected primary, `.prev`, metadata, and matched thumbnails without touching other slots or escaping the save root.

### Ring behavior

- `autosave_ring_rotates_and_preserves_previous`: five triggers produce ring order `00`, `01`, `02`, `03`, `00`; the fifth save rotates only `autosave-00`'s primary into its `.prev`, while manual/quicksave bytes remain unchanged.
- `ring_selection_after_rebuild_is_deterministic`: missing/corrupt metadata uses simulation time, step count, mtime, and ring-index tie-breaking without claiming exact original generations.
- `failed_autosave_does_not_advance_ring`: injected write/verification failures leave the next ring choice unchanged and the simulation running.

## 6. Current-code gaps to close

The current implementation is not yet a complete proof of this contract. In particular, `SaveManager::retire_previous` removes an existing `.prev` before renaming, `write_atomic` contains a remove-then-rename fallback, restoration and index errors are ignored in important paths, and landed writes are not yet hash-checked with full section validation. The load path also needs to preserve both fallback errors and stage every required state owner. These are implementation gaps, not permission to weaken the invariants above.
