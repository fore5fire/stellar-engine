# Research: startup recovery and last-good loads

**Status:** Proposed target contract. No implementation is implied by this
document.

**Scope:** startup handling of local save files after a clean exit, crash, or
power loss. The atomic write protocol is specified in
`docs/research/crash-recovery.md`; slot classes and metadata rules are in
`docs/research/save-system.md`.

## 1. Startup invariants

1. Temporary files are uncommitted and are never load candidates, even when
   they are complete, valid, newer, or the only files present.
2. Cleanup removes only stale temporary files after establishing that no
   writer is active. Uncertainty means “leave the files”.
3. Startup never deletes a primary, `.prev`, corrupt snapshot, or other
   recovery evidence automatically.
4. The index is display metadata, not authority. Every loaded snapshot is
   parsed, migrated, validated, decoded, and checked for content identity.
5. Loading is staged. No candidate failure may partially mutate live world,
   simulation, control, docking, or scripting state.
6. A requested slot falls back only to that same slot's `.prev`; startup never
   silently selects another slot or slot class.

## 2. Startup sequence

1. **Determine the requested load.** Index scanning and recovery may rebuild
   metadata, but must not choose a slot or replace live state without an
   explicit or previously requested load.
2. **Check writer ownership.** Use the save-root ownership/locking protocol
   shared with writers. PID existence, temp-file age, and filename uniqueness
   alone are not proof that a writer is inactive.
   - If a writer is active, or ownership cannot be established safely, skip
     temp cleanup and index rewriting. Read-only snapshot validation may
     continue, with deferred recovery reported.
   - Otherwise, stale temp cleanup and index rebuilding may proceed.
3. **Clean stale temporary files, best effort.** Remove only regular files
   matching the exact sibling temporary-file naming scheme for validated slot
   IDs inside the save root. Never recurse, follow index-supplied paths, or
   remove any other file. Removal failures are logged and do not prevent a
   valid load.
4. **Recover metadata when needed.** A missing, corrupt, or stale index is
   rebuilt by scanning primary and `.prev` files and fully validating them.
   Mark rebuilt entries and clear unverifiable generation/thumbnail pairings;
   do not invent exact generations after index loss. Snapshot files are never
   rewritten by index recovery.
5. **Load the requested slot.** Try `<slot>.json`, then only
   `<slot>.json.prev` if the primary fails. Discard each failed candidate's
   staged state before trying the next candidate.
6. **Validate and commit atomically.** For each candidate, check the index hash
   when available and run the complete envelope, migration, finite-value,
   required-section, decode, content-identity, and ID checks into staging.
   A matching hash is never sufficient by itself. A hash mismatch makes the
   metadata stale; it does not make the snapshot authoritative, and a valid
   unindexed snapshot remains recoverable by the full validation/scan path.
   Swap live state only after the entire selected candidate succeeds.

## 3. Last-good load result

| Candidate outcome | Required result |
| --- | --- |
| Primary valid | Load and commit the primary generation. |
| Primary missing or invalid; same-slot `.prev` valid | Load and commit `.prev`, with an explicit previous-generation indication. |
| Both generations missing or invalid | Return a typed error and leave live state bitwise unchanged. |
| Active writer or unsafe cleanup state | Do not clean temps; a read-only valid load may proceed and deferred cleanup must be reported. |

Fallback never crosses quicksave, manual, and autosave classes. In particular,
F9 may use only `quicksave.json.prev`, never a valid manual or autosave file.
Invalid files remain on disk for diagnosis or explicit user deletion.

## 4. Required acceptance tests

These are proposed tests, not claims of existing coverage. Use byte comparisons
and staged/live-state snapshots around every failure.

- `startup_ignores_valid_temp_files`: a valid temp containing different state
  is never loaded; a temp-only slot cannot satisfy a requested load.
- `stale_temp_cleanup_is_narrow`: with no active writer, a matching stale temp
  may be removed while primary, `.prev`, corrupt evidence, index, and settings
  remain byte-identical.
- `active_or_unknown_writer_preserves_temps`: an active ownership lock and an
  indeterminate ownership state each prevent cleanup; old age or a reused PID
  does not authorize deletion.
- `cleanup_failure_is_nonfatal`: inject temp-removal failures and prove a valid
  primary or same-slot `.prev` still loads with the cleanup error reported.
- `corrupt_or_missing_primary_uses_same_slot_prev`: cover both cases and assert
  the expected previous generation is loaded and identified as fallback.
- `fallback_revalidates_every_candidate`: malformed JSON, bad hashes/metadata,
  missing sections, non-finite values, decode failures, and content mismatch
  cannot bypass full validation; only a fully valid candidate is committed.
- `both_generations_fail_leave_live_state_unchanged`: corrupt both generations
  and verify world, simulation, control, docking, and scripting state remain
  bitwise unchanged while a typed error is returned.
- `fallback_never_crosses_slots`: valid manual/autosave files cannot satisfy a
  quicksave request, and no other slot is silently selected.
- `startup_scan_does_not_autoselect_slot`: metadata recovery without a requested
  load leaves live state unchanged.
- `index_loss_recovers_valid_unindexed_snapshot`: missing/corrupt indexes are
  rebuilt from validated primary and `.prev` files without guessed generation
  or thumbnail associations.
- `stale_index_cannot_override_snapshot_validation`: stale hashes neither make
  an invalid snapshot loadable nor hide a valid unindexed snapshot from scan
  recovery.
- `crash_before_install_restarts_from_old_generation`: kill a writer subprocess
  at temp creation, sync, and pre-rename points; restart must load the old
  generation and never treat the temp as a candidate.
- `crash_after_install_before_index_recovers_new_primary`: kill after primary
  installation but before index commit; startup scan/load recovers the valid
  new primary and retains `.prev`.

During a real save, manually terminate the process at each interruption point
and record which generation startup recovered. Power-loss and directory-sync
fault injection remain as specified in `docs/research/crash-recovery.md`.
