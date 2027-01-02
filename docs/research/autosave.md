# Research: autosave policy

**Status:** Proposed target policy. No implementation is implied by this document.

This brief defines the demo-owned autosave state machine above the ADR-0007
snapshot codec. It supplements `docs/research/save-system.md`; the snapshot
format, slot metadata format, and general corruption protocol remain defined
there. Autosave writes snapshots only at valid simulation substep boundaries.

## 1. Defaults and ownership

- The slot manager owns trigger detection, coalescing, throttling, ring
  selection, settings, and user feedback. The engine codec owns snapshot
  encoding and validation and has no autosave policy.
- Autosave is enabled by default. Versioned preferences in `settings.json`
  control enablement, wall interval, simulation interval, and ring size; they
  are separate from `index.json`.
- Defaults are four ring slots (`autosave-00` through `autosave-03`), a
  120-wall-second interval, a 600-simulation-second interval, and a minimum
  of 30 wall seconds between ordinary ring writes.
- Disabling autosave does not delete or make existing ring snapshots
  unloadable. Benchmarks skip autosave. WASM reports saves as unavailable;
  it must not claim a successful autosave without a filesystem adapter.

## 2. Triggers and pending writes

Every trigger raises a **pending request**. The request does not write
immediately. The slot manager captures and writes at the next valid substep
boundary, coalesces simultaneous requests, and performs at most one ring
write per frame. A request waiting for the throttle remains pending; a
docking request takes priority over an already pending ordinary request.

| Trigger | Required behavior |
|---|---|
| Docking and undocking | Save only after the attachment, dwell, and contact/attachment transition has settled. Docking may override the normal wall-clock throttle; undocking follows the same settled-transition path. |
| Warp change | Save after the new warp has been applied and remains unchanged for one frame. Rapid warp changes coalesce into one request. |
| Interval | Raise a request when either 120 wall seconds or 600 simulation seconds has elapsed since the last successful autosave, whichever comes first. The ordinary 30-wall-second minimum between writes still applies. |
| Session start | Save at the first boundary of a fresh run. Do not do this after a load, and skip benchmarks. |
| Clean shutdown | Make one best-effort ring write at a boundary. Never delay exit indefinitely and never autosave on panic or abort. |

Ordinary contacts, input events, pause changes, loads, and F9 are not
autosave triggers. Paused sessions still use the wall-clock interval; the
simulation-time interval simply does not advance while paused.

A failed request is cleared rather than retried in a tight loop. A later
trigger may retry. Log the failure and show at most one transient HUD notice
per failure episode; autosave failure never stops the simulation. Successful
writes reset the failure notification state.

## 3. Throttling and timer reset

- Use monotonic elapsed time where available for throttling; wall timestamps
  in metadata remain display data.
- The 30-wall-second minimum applies between successful ring writes for
  ordinary triggers. Docking/undocking is the exception. Failed writes do not
  advance the timer or ring.
- At high warp, the simulation-time arm can request a save before 120 wall
  seconds, but the minimum wall spacing prevents disk thrashing. While
  paused, the wall-clock arm can still request one.
- After a **successful** load, reset the wall timer to the load time and the
  simulation timer to the loaded snapshot's simulation time. This prevents an
  immediate interval autosave from replacing the recovery ring with the
  just-restored state. A failed load leaves timers and live state unchanged.
- Manual and quicksave writes do not count as autosave writes and do not
  reset the autosave interval.

## 4. Ring rotation

1. Prefer an empty ring slot. Otherwise select the slot with the lowest
   current generation; empty slots count as oldest. Break equal-generation
   ties by slot ID for deterministic behavior.
2. Advance a slot's generation and the ring allocation only after the new
   snapshot and its index metadata have both been committed successfully.
   A failed write therefore cannot consume a ring position.
3. Each ring slot retains one `.prev` generation where a previous valid
   generation exists. Rotation never deletes another slot's files.
4. If `index.json` is missing or corrupt, rebuild by scanning and fully
   parsing primary and `.prev` snapshots. Mark recovered entries `rebuilt`
   and clear unverifiable generation/thumbnail associations.
5. If reliable generations cannot be recovered, use the documented fallback
   ordering `(sim_time_s, step_count, mtime)` ascending, then slot ID as the
   final tie-breaker. This is only a deterministic replacement ordering; it
   must not be presented as the original generation order or used to reuse
   generation-scoped thumbnail names.

An automatic write must not replace a good `.prev` with a corrupt primary or
otherwise destroy the last recoverable generation. If the verified write
protocol cannot preserve both existing generations, skip that slot for
automatic writing and select another empty or verified-good slot. If no safe
destination exists, report the autosave failure and retain the evidence.

## 5. Corruption and durability safety

The autosave path uses the same binding protocol as every other slot class:

1. Capture and recursively validate the complete snapshot in memory,
   including finite numeric state and every required section. Capture or
   encoding failure touches no destination.
2. Write a sibling temporary file, flush and `sync_all`, then fully parse and
   decode the temporary snapshot before committing it.
3. Install the new snapshot with atomic replacement where supported. Never
   use remove-then-rename as a fallback. Preserve the old primary as `.prev`
   without overwriting the only good backup.
4. Re-read and fully validate the landed file and verify its hash where
   metadata exists. Atomically update the index last, and sync the parent
   directory where supported.
5. If verification or restoration fails, report the original and restoration
   errors. Do not claim the old save is safe without evidence. If the index
   cannot be updated, force a scan/rebuild before another ring write; retain
   the valid landed snapshot for recovery.
6. For an explicitly selected autosave slot, load primary then that same
   slot's `.prev`, with complete staged validation before replacing live
   state. If both fail, return a typed error, mark the entry corrupt on a
   best-effort index update, and leave live state unchanged.

Corrupt snapshots and backups are never automatically deleted. Only stale
temporary files may be cleaned automatically; corrupt evidence requires
explicit user deletion or a separately verified recovery protocol.

## 6. Interaction with manual and quicksave slots

- Autosave writes only `autosave-*` ring slots. It never writes, renames, or
  deletes `manual-*` or `quicksave` entries.
- Manual saves are explicit, user-confirmed writes to manual slots. F5 writes
  only `quicksave`. Neither class advances the autosave ring or consumes its
  throttle.
- F9 never triggers autosave and never silently loads a manual or autosave
  slot. The target F9 contract is quicksave primary followed by
  `quicksave.json.prev`; autosave recovery is available through the explicit
  load menu.
- Manual overwrite/delete confirmation and per-slot `.prev` behavior remain
  independent of autosave. Disabling autosave is a writer preference, not a
  deletion or load restriction.

## 7. Required tests

The following are proposed acceptance tests, not claims of current coverage:

- `autosave_ring_rotates_and_never_touches_manual`: five successful triggers
  produce `00, 01, 02, 03, 00`; manual and quicksave bytes remain unchanged,
  and a failed write does not advance the ring.
- `docking_and_undocking_wait_for_settled_boundary`: no save occurs during
  mid-contact/dwell resolution; settled dock and undock transitions save, and
  docking can bypass the ordinary wall throttle.
- `warp_changes_settle_and_coalesce`: rapid warp changes produce one request
  after the one-frame settle, with at most one ring write per frame.
- `dual_interval_and_min_wall_spacing`: test wall 120 s, simulation 600 s,
  high-warp operation, paused operation, and the 30-second ordinary write
  minimum; verify docking is the exception.
- `post_load_timer_reset`: a successful load starts fresh wall/simulation
  intervals; a failed load does not reset them or mutate live state.
- `session_start_and_shutdown_policy`: fresh runs save at the first boundary,
  loads and benchmarks do not produce a session-start save, clean shutdown is
  bounded, and panic/abort performs no autosave.
- `autosave_failure_is_nonfatal`: an unwritable root logs/notifies once,
  leaves the simulation running, clears the failed request, and allows a
  later trigger to retry.
- `write_failure_preserves_last_good_generation`: inject capture, temp-write,
  rename, landed-file verification, and index failures; prove the previous
  good generation remains recoverable and remove-then-rename is never used.
- `corrupt_primary_uses_same_slot_previous`: a corrupt primary falls back only
  to that slot's valid `.prev`; if both are corrupt, live state remains
  bitwise unchanged and both files are retained.
- `corrupt_slot_is_not_automatic_overwrite_target`: a corrupt primary cannot
  replace a good `.prev`; the allocator skips an unsafe slot or reports that
  no safe destination exists.
- `index_rebuild_uses_deterministic_fallback`: missing/corrupt index recovery
  validates snapshots, marks entries rebuilt, and uses the documented
  simulation-time/step-count/mtime ordering without guessing generations.
- `manual_quick_and_f9_are_isolated`: manual/F5 writes do not advance the
  ring, autosave never touches their files, and F9 neither triggers nor
  silently loads autosave/manual slots.
- `bench_and_wasm_never_claim_autosave`: benchmarks skip writes and WASM shows
  a labelled unavailable state rather than reporting success.
