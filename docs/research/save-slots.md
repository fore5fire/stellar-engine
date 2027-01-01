# Research brief: save slots and autosave UX

**Status:** Research brief / design specification. **No engine code.**
Audience: implementer of the slot layer above the ADR-0007 snapshot
codec (demo-owned; see §1).
**Inputs read:** `docs/adr/0007-snapshot-schema.md`,
`crates/stellar-engine/src/snapshot.rs` (incl. its tests),
`crates/stellar-demo/src/save.rs`, `docs/PLAN-v0.2.md` §2.4,
`crates/stellar-demo/src/{main.rs,system.rs}`.

> **Gap this spec closes:** today there is exactly one save:
> `saves/quicksave.json`, relative to the process working directory,
> written by F5 and loaded by F9 (`save.rs::QUICKSAVE_PATH`). There is
> no slot choice, no autosave, no metadata, and no thumbnail. The
> codec underneath is already the hard part — versioned JSON envelope,
> bitwise `f64` round-trip, substep-boundary + finiteness validation,
> atomic temp-file/`sync_all`/`rename` writes, validate-then-swap
> loads. This brief specifies only the **slot manager that sits on
> top of that codec**, owned by the demo, plus the safety rules that
> keep a bad write from ever destroying a good save.

## 0. Recommendation (TL;DR)

1. **Three disjoint slot classes, one file format.** One quicksave
   slot (F5/F9, the existing `quicksave.json`), nine manual slots
   (`manual-01` … `manual-09`), and a four-entry autosave ring
   (`autosave-00` … `autosave-03`) that rotates oldest-first. Every
   slot file is the ADR-0007 `stellar-snapshot` envelope, written via
   `Snapshot::save` / `write_atomic` — no new on-disk format, no
   engine change. Autosave writes only ring slots; manual and
   quicksave writes are only ever user-initiated.
2. **Metadata lives in one demo-owned `index.json`, never in the
   snapshot envelope.** The envelope stays authoritative simulation
   state only (ADR-0007 §2). The index records, per slot, wall-clock
   timestamp, sim time, step count, warp/pause, ship location,
   docked carrier/port, content identity, SHA-256, generation, and
   the thumbnail filename — plus a `previous` copy of the same for
   the last-good generation. If the index is lost or corrupt, it is
   rebuilt by scanning and parsing the slot files themselves.
3. **Autosave on state transitions, not just on a timer.** Docking
   (and undocking), warp-settle, a dual wall-clock/sim-time interval,
   session start, and clean shutdown. Triggers only set a *pending*
   flag; the actual write happens at the next substep boundary, at
   most once per frame, with interval/warp triggers throttled so a
   1000× warp cannot thrash the disk.
4. **The safety rule, stated once:** *validate fully in memory,
   write a fully synced temp file, rename it into place, verify the
   file that landed, and only then retire the previous generation —
   which is always kept as `*.json.prev` until the next successful
   save.* A failed or corrupt write can therefore never overwrite a
   good save; a corrupt load falls back to the previous generation,
   and on load failure the live simulation is never mutated. This
   generalises the guarantees `snapshot.rs` already provides for a
   single file (§6).
5. **F5/F9 semantics stay exactly as they are** (quicksave only,
   never silent fallback to autosave), except that a missing
   quicksave now points the player at the autosave ring in the load
   menu, and F9 never triggers an autosave afterwards.

## 1. Layering: what this spec owns, what it must not touch

| Layer | Owner | Contents |
|---|---|---|
| Snapshot codec | `stellar-engine::snapshot` (ADR-0007) | Envelope `{format, version, engine, sections}`, `SnapshotSection`, `write_atomic`, `SnapshotError`. **Unchanged by this spec.** |
| Slot manager | demo (`save.rs` successor) | Slot ids/paths, `index.json`, thumbnails, autosave triggers, load-menu data, HUD messages. |
| Simulation | engine + physics | `PhysicsWorld`, `StepConfig`, attachments/dock state. Save/load only at substep boundaries. |

Two consequences:

- **Paths, permissions, and wall-clock time are demo concerns**
  (ADR-0007 §5.6, `PLAN` §2.4). The engine already has no path
  knowledge; the slot manager must not leak into it either. The
  only engine follow-up this brief flags — not requires — is
  fsyncing the parent directory after `rename` in `write_atomic`
  for power-loss durability (§6.3); the slot manager works without
  it.
- **Metadata is display-only.** If `index.json` disagrees with the
  snapshot file (e.g. a stale sim time), the snapshot wins and the
  index entry is rewritten on next successful save. Metadata is
  never an input to loading physics state; loading always re-parses
  and re-validates the envelope itself.

## 2. Slot model

### 2.1 Classes

| Class | Slots | Written by | Overwritten by | Load path |
|---|---|---|---|---|
| Quicksave | 1 (`quicksave`) | F5 only | F5 only | F9 only |
| Manual | 9 (`manual-01` … `manual-09`) | Save menu / explicit key | Explicit user choice in the menu (confirmation required, §5.3) | Load menu |
| Autosave ring | 4 (`autosave-00` … `autosave-03`) | Autosave triggers only (§4) | Next autosave, rotating oldest-first | Load menu only (never F9) |

Design points:

- **Manual and autosave are separate namespaces on purpose.** A
  common failure mode of single-pool designs is an autosave quietly
  evicting the player's only manual save. Here the classes cannot
  collide by construction: the ring only ever writes `autosave-*`
  files, and the manual path only ever writes `manual-*` files.
  Keeping manual saves "together" and the autosave history separate
  is the established pattern in existing save systems [1][2].
- **Nine manual slots** matches the single-digit keypad / digit-key
  convention and keeps the load menu one screen. The count is a
  demo constant, not a format property: adding slots later is an
  index-only change (no schema version bump).
- **Ring size four** is the deliberate trade between recovery depth
  and disk churn: at the default interval (§4) that is roughly
  8 minutes of wall-clock history, plus every dock/warp transition
  in between. Two is too thin to survive a corrupt newest entry;
  eight doubles write amplification for little extra safety. The
  size is a constant (`AUTOSAVE_RING_SIZE = 4`), tunable by setting
  only.
- **No deletion of other slots on save.** Writing a slot retires
  only that slot's own previous generation (§6). Deleting a slot is
  a separate, explicit, confirmed menu action that removes the file,
  its `.prev`, its thumbnails, and its index entry — never as a
  side effect of another save.

### 2.2 One format, generation numbers

Every slot file is a byte-for-byte ADR-0007 snapshot. A slot's
identity for metadata purposes is `(class, index)` plus a
monotonically increasing **generation** counter stored in the
index. The generation, not the file mtime, is what distinguishes
"the save I just made" from "the previous good copy" when files are
copied between machines, and it is what makes thumbnails
unambiguous (§3.3).

### 2.3 Root directory

Current behaviour: `saves/` relative to the process working
directory. That is fragile (launching from another directory writes
a different `saves/`). Proposal:

- Default root: the per-user data directory,
  `<data_dir>/stellar/saves/` (e.g. `~/.local/share/stellar/saves/`
  on Linux).
- Override: `--saves-dir <path>` CLI flag (also useful for
  headless tests and for the demo's screenshot/verification runs).
- **One-time legacy import:** if the new root has no `index.json`
  and a legacy `./saves/quicksave.json` exists, import it as the
  `quicksave` slot (copy, not move; verify by parsing before
  indexing it) and show a one-line HUD/log notice. Never delete the
  legacy file automatically.

## 3. Save metadata

### 3.1 Where metadata lives

`index.json` in the saves root, written with the same
temp-file + `sync_all` + `rename` discipline as snapshot files
(it is demo data, so it may reuse `write_atomic` on bytes, or a
`serde_json` serialisation of the same shape). It is **not** a
snapshot and must never be parsed as one. Schema (v1):

```json
{
  "format": "stellar-save-index",
  "version": 1,
  "slots": {
    "quicksave":  { "current": { "...": "SlotMeta" }, "previous": { "...": "SlotMeta" } },
    "manual-01":  { "current": null, "previous": null },
    "autosave-00": { "current": { "...": "SlotMeta" }, "previous": { "...": "SlotMeta" } }
  }
}
```

Each `SlotMeta`:

| Field | Source | Notes |
|---|---|---|
| `generation` | slot manager counter | Monotonic per slot; increments on every successful save. |
| `saved_at_unix_ms` | demo, `SystemTime` at write | **Wall clock**, distinct from sim time. Display as local date/time. Missing/clock-skewed values are cosmetic only. |
| `sim_time_s`, `step_count` | `Snapshot::sim_time_s()` / `step_count()` | Read back from the file that was just verified, not from live state. |
| `warp`, `paused` | `Snapshot::sim()` | From the verified file. |
| `location` | derived from the verified world (§3.2) | Display-only. |
| `docked` | derived from attachments (§3.2) | Display-only. |
| `body_count` | `world.bodies.len()` | Sanity display ("250 bodies"). |
| `content_seed`, `content_spec_version` | demo section / system identity | Mirrors ADR-0007 §3: a load with mismatched content fails loudly, so the menu can warn *before* the player picks it. |
| `snapshot_version` | envelope `version` | Lets the menu mark slots from newer builds as "unsupported" without attempting a load. |
| `file`, `sha256`, `size_bytes` | slot manager | `file` is the slot filename (`autosave-02.json` or `autosave-02.json.prev` for `previous`). SHA-256 is an integrity check only — parse validation is authoritative (§6.4). |
| `thumbnail` | slot manager | Filename of the generation-matched PNG, or `null`. |
| `status` | slot manager | `"ok"`, `"corrupt"` (set after a failed load attempt), `"rebuilt"` (index regenerated from scan). Never blocks listing. |

The index is updated **last**, after the snapshot file and
thumbnail have been written and verified (§6.2). A crash at any
earlier point leaves the index pointing at the previous, still-valid
generation; the newly written files are orphans, harmless, and are
adopted or ignored on next scan.

### 3.2 Location and dock state — derived, deterministic

Location is computed from the *verified* snapshot, never from live
presentation state (camera, `FrameOrigin`, LOD — all recomputed on
load, ADR-0007 §4):

1. Ship = the body with `Kind::Ship` (the demo has one controlled
   ship; if several, the one whose id matches the demo section's
   spawn/checkpoint identity, else lowest id).
2. If the ship has an attachment entry in `world.attachments`, the
   location is `docked at <carrier name> · port <port id>`.
3. Otherwise the location is the nearest other body by Euclidean
   distance, as `near <body name> · <distance> km` (or "in open
   space" if the nearest body is beyond a display threshold).
   Ties break by lowest `BodyId`, so metadata for the same file is
   stable across rebuilds.

This mirrors how save menus show "where and when" a save was made
[5][6] without inventing state the snapshot does not already carry.
If the demo section later stores a richer focus/relative-nav
description, it supersedes this derivation; the field stays
display-only either way.

### 3.3 Thumbnails

- **Capture:** one frame, downscaled to 320×180 PNG, captured from
  the last presented render target at the moment of the save (for
  autosave, the last frame *before* the boundary write). No
  dedicated render pass; if no frame has been presented yet, the
  save still succeeds with `thumbnail: null`.
- **Naming is generation-scoped:** `manual-01.g3.png` for
  generation 3, `manual-01.g2.png` for the previous generation.
  The index references the exact filename, so a thumbnail can never
  be displayed next to a snapshot it does not depict — including
  when loading the `.prev` fallback. Stale thumbnails are pruned
  only after the index update that supersedes them has landed.
- **Failure is non-fatal.** A thumbnail encode/write failure
  degrades the slot to `thumbnail: null`; it never fails the save,
  never blocks the sim, and is logged once. Thumbnails are pure
  presentation and are never read back into simulation state.
- **WASM:** no thumbnails (no filesystem; see §7).

## 4. Autosave triggers

Autosave writes only ring slots, rotating `autosave-00` →
`01` → `02` → `03` → `00` … The next ring position is the slot
whose `current.generation` is lowest (empty counts as −1), which
keeps rotation correct even after manual deletion or a rebuilt
index. Every trigger below only **raises a pending flag**; the
slot manager performs the write at the next substep boundary (the
same boundary rule as F5, ADR-0007 §5) and never more than one
write per frame. If a write is already pending, further triggers
coalesce into it.

| Trigger | Condition | Throttle / notes |
|---|---|---|
| **Docking** | An attachment is established (capture completes, dwell done, contact resolution settled) | No throttle — docking is the canonical "checkpoint worth keeping" and is rarer than any timer. Undocking is recommended as the same path (same flag, same priority); it is the symmetric state transition. |
| **Warp change** | Warp multiplier changed via keys 1–4 (or any warp setter) | *Settle* only: write at the first boundary after the change has been applied and no further warp change has arrived for one frame. Rapid 1→2→3→4 mashing coalesces into one autosave. |
| **Interval** | `wall_now − last_autosave_wall ≥ 120 s` **or** `sim_time_s − last_autosave_sim ≥ 600 s`, whichever fires first | Minimum 30 s wall-clock between autosave *writes* regardless of trigger, except docking which overrides. The sim-time arm matters at 1000× warp (120 wall seconds = 33 sim hours, far too sparse); the wall arm matters while paused at warp 1. |
| **Session start** | First substep boundary after a new run begins (fresh spawn, not after a load) | Gives F9-adjacent recovery a starting point; skipped on `--bench`. |
| **Shutdown** | Clean quit request (window close / exit key) | Best-effort: one write to the ring at the next boundary, then exit proceeds regardless of outcome. Never on panic/abort. |

Explicitly **not** triggers: every fixed substep, every contact
(non-docking) event, mouse/key input, warp *pause*, or load. A
contact that does not dock is transient physics the player can
reproduce; docking is the durable state change.

Toggling: autosave is on by default with a persistent settings
flag (`autosave_enabled`, `autosave_interval_wall_s`,
`autosave_interval_sim_s`, `ring_size`) in the demo config, not the
index. Disabling autosave never deletes existing ring entries —
they remain loadable.

## 5. F5/F9 quicksave interaction

### 5.1 Quicksave is its own slot

F5 writes the `quicksave` slot and nothing else: it does not
advance the autosave ring, does not update manual slots, and does
not count against the autosave throttle. F9 loads the `quicksave`
slot and nothing else. This preserves the current contract
(`save.rs`) exactly, with one extension: the slot manager may now
write `quicksave.json.prev` and a thumbnail alongside it.

### 5.2 F9 never falls back silently

If `quicksave` is missing or corrupt, F9 reports that fact and
leaves the live simulation untouched (current behaviour). If an
autosave ring entry exists, the message says so and points at the
load menu — it does **not** load the autosave automatically. Silent
fallback would restore a state the player did not ask for, at a
sim time they did not choose, and would destroy the mental model
that F9 is a precise undo.

### 5.3 Load/save UX rules

- **Save menu:** list manual slots (empty slots show "New save"),
  quicksave, and the ring (newest first). Occupied manual slots
  require confirmation before overwrite ("Overwrite manual-03?
  Previous copy kept as backup" — the `.prev` retention makes this
  safe, but overwriting is still destructive enough to confirm).
  Deleting requires confirmation and removes the whole slot
  (file, `.prev`, thumbnails, index entry).
- **Load menu:** each row shows thumbnail, label (user-renamed or
  auto-generated from §3.2, e.g. "Docked at Station Kestrel"),
  wall timestamp, sim time, warp, and docked/near location.
  Slots whose `snapshot_version > CURRENT_VERSION` are listed but
  disabled with "saved by a newer build". Slots with
  `status: "corrupt"` are listed with a warning and are tried
  (primary → `.prev`) only on explicit selection.
- **After any load:** reset autosave timers so an immediate
  interval autosave does not overwrite the recovery ring with the
  just-restored state; the first post-load autosave uses the
  normal interval. F9 specifically never triggers an autosave.
- **HUD feedback:** save → `Saved (manual-03)` / `Autosaved`;
  load → `Loaded manual-03`; any failure → `Load failed: <reason>`
  for 5 s, simulation keeps running. Autosave failures are logged
  and shown once, transiently, never as a modal.

## 6. Corruption handling and safety rules

### 6.1 Safety rules (binding)

- **R1 — Validate before touching disk.** Capture through
  `Snapshot::snapshot_world` first: substep-boundary check
  (`NotAtStepBoundary`), finiteness check (`NonFinite`), section
  encode. A failed capture leaves every file untouched (already
  proven by `atomic_write_preserves_previous_save_on_failure`).
- **R2 — No partial writes are ever visible.** Write to a sibling
  temp file `<name>.tmp.<pid>`, `flush` + `sync_all`, then
  `rename` over the destination — the existing `write_atomic`
  contract, which is what makes a crash or kill mid-write leave
  either the old file or the complete new one, never a truncated
  hybrid [3][4][7]. Slot code must not implement its own rename.
- **R3 — Previous generation is always kept.** A successful save
  moves the old `slot.json` to `slot.json.prev` (its metadata
  moves into the index `previous` entry) *before* the new file is
  renamed in, and the `.prev` is retained until the next
  successful save of that slot. One generation of backup, for
  every slot class, including ring slots.
- **R4 — Verify what landed, then commit the index.** After the
  rename, re-read and parse the destination (`Snapshot::from_json`)
  and check its SHA-256 against the bytes just written. Only on
  success is `index.json` updated (atomically, same discipline)
  and the ring rotation advanced. A failed verification restores
  the `.prev` file into place and reports an error.
- **R5 — Load is validate-then-swap, staged.** Parse the file,
  migrate, decode every registered section into *staging* state
  (not live resources), and only then swap world/sim/control in
  one step. Any error — `BadJson`, `WrongFormat`,
  `UnsupportedVersion`, `MissingSection`, `NonFinite`,
  section decode failure — leaves the live simulation bit-for-bit
  untouched. No panics, no exits on bad input (ADR-0007 §5).
- **R6 — Never overwrite a good save with an unverified one.**
  The combination of R1–R4: an unverified file is never renamed
  over a destination, and a verified file still leaves its
  predecessor behind. Overwriting is only ever the result of a
  *successful, verified* write.
- **R7 — Corrupt files are never auto-deleted.** A failed load
  marks the index entry `status: "corrupt"` and keeps the file for
  inspection, a newer build, or manual recovery. Deletion happens
  only by explicit user action or by a successful overwrite.
- **R8 — Orphan cleanup is narrow.** On startup, delete only
  `*.tmp.*` leftovers (uncommitted writes, by definition never
  loaded). Never delete `*.json` or `*.json.prev` during scan.
- **R9 — Classes are write-isolated.** Autosave never writes
  `quicksave`/`manual-*`; manual/quick writes never advance the
  ring. Enforced by slot-id construction, not by a runtime check.
- **R10 — Autosave failure never blocks the sim.** Log, one
  transient HUD note, retry on the next trigger. A disk-full or
  read-only saves directory degrades to "no autosaves" with a
  single warning, not a crash loop.

### 6.2 Write protocol (all slot classes)

1. Capture `Snapshot` in memory (R1). If it fails, stop; no file
   touched.
2. Capture thumbnail (best-effort, §3.3) to a temp file.
3. If a destination exists, rename it to `<name>.json.prev`
   (replacing any older `.prev`). If this rename fails, abort
   before writing anything new.
4. `write_atomic(destination, snapshot_json)`; then atomically
   rename the thumbnail temp to its generation filename.
5. Verify: re-read destination, `from_json`, SHA-256 check.
   On failure, rename `.prev` back over the destination and
   return the error (R4/R6).
6. Atomically update `index.json`: current `previous` ← old
   `current`, `current` ← new metadata; advance ring rotation
   if applicable. Prune thumbnails superseded by this update.

Steps 3–4 are the only window where the destination is absent;
a crash there leaves `.prev` intact and the index pointing at
the previous generation, so the save is still recoverable. This
is strictly stronger than the current single-file behaviour,
where `write_atomic`'s rename-over-existing leaves no fallback
copy at all.

### 6.3 Durability note

`write_atomic` fsyncs the file before rename, but does not fsync
the parent directory, so a power loss can in principle lose the
directory entry of the rename even though the file contents were
durable [3][4]. The slot manager's `.prev` retention bounds the
damage (the previous generation survives), but the recommended
engine follow-up is a best-effort directory `sync_all` after
rename in `write_atomic`. This spec does not depend on it; it is
recorded so it is not lost.

### 6.4 Load protocol and fallback order

For a selected slot, try in order:

1. `slot.json` — parse + version + section decode (staging).
2. If any step fails: `slot.json.prev` — same validation.
3. If both fail: HUD `Load failed: <reason>`, live state
   untouched, index entry marked `corrupt`. No further fallback
   to other slots.

For the autosave ring specifically, the load menu may offer
"load newest autosave" which walks the ring newest → oldest
applying the same per-slot fallback, reporting which entry was
actually used. Manual and quicksave loads never walk other slots.

A checksum mismatch with a parseable file is treated as
corruption (step 2), because a file whose bytes do not match the
index is not the file that was verified at save time. A parse
success with a *stale* index (e.g. after index rebuild) is
accepted and the index entry is refreshed from the file.

## 7. Platform and mode constraints

- **WASM:** slots, autosave, and thumbnails are disabled behind a
  labelled "saves unavailable on web build" stub (ADR-0007 §5);
  F5/F9 must not report success. The codec stays wasm-clean so a
  browser-storage adapter (IndexedDB) can later implement the
  same slot-manager interface.
- **`--bench`:** autosave and quicksave are skipped (current
  behaviour in `handle_quicksave`); the bench owns warp/pause
  state and must not be perturbed by I/O.
- **Paused / mid-warp:** saves are allowed (snapshot at the next
  boundary, warp/pause restored exactly — already tested:
  `mid_warp_and_paused_roundtrip`). Autosave interval uses the
  dual wall/sim rule precisely so pausing does not starve it and
  high warp does not flood it.
- **Mid-TOI contact resolution:** a docking trigger that fires
  before the attachment settles is deferred, not captured; the
  boundary check in `snapshot_world` is the backstop.

## 8. Verification required to accept

Headless demo tests (no rendering required except thumbnails):

- `slot_write_preserves_previous_generation`: save twice, corrupt
  the primary by hand, load falls back to `.prev` and reports it.
- `slot_write_failure_never_touches_destination`: failing capture
  (non-boundary / non-finite) leaves primary, `.prev`, and index
  byte-identical.
- `index_rebuild_from_scan`: delete `index.json`, restart scan —
  slots reappear with metadata derived from the files; wall
  timestamp falls back to file mtime.
- `autosave_ring_rotates_and_never_touches_manual`: five autosave
  triggers write ring slots 00,01,02,03,00; manual and quicksave
  files unchanged byte-for-byte.
- `autosave_triggers_coalesce_and_throttle`: warp mash → one
  autosave; interval at 1000× warp bounded by the 30 s wall
  minimum.
- `f9_missing_quicksave_does_not_load_autosave`: with only a ring
  entry present, F9 errors and the live world is untouched.
- `load_failure_leaves_live_state_untouched`: corrupt primary +
  corrupt `.prev` → `Load failed`, world/sim/control bitwise
  unchanged.
- `thumbnail_generation_matching`: after two saves, the index
  thumbnail for `current` and for `previous` are distinct
  generation filenames; loading `.prev` displays its own thumb.

Manual/verification-capture checks (as in ADR-0007): F5, fly,
F9 → reference frame match; save while docked → load docked;
kill the process mid-autosave → next launch lists the previous
generation and no `*.tmp.*` remains after startup cleanup.

## 9. Out of scope / open questions

- **Out of scope:** cloud sync, multiplayer save transfer
  (ADR-0009's server-owned snapshot is a separate mechanism),
  save compression, binary codec (ADR-0007 alternatives), named
  manual slots beyond the 9 fixed ids (rename only), and
  per-slot encryption.
- **Open:** exact manual-slot keybinds (menu-only vs `Shift+1..9`
  / `Ctrl+F5` variants) — decide with the load-menu UI work;
  whether undocking should autosave by default (recommended yes,
  §4) pending playtesting; default ring size (4) and interval
  (120 s wall / 600 s sim) pending soak data; whether the
  settings flag should persist in `index.json` or a separate
  `settings.json` (recommend separate, so a corrupt index never
  loses player preferences).

## References

1. REminiscence save system — separate manual / auto / quick slot
   namespaces with distinct storage, same serialization format.
   https://deepwiki.com/cyxx/REminiscence/7.2-save-and-load-system
2. RetroArch save-state wrap-around — rotating indexed slots with
   a gap tracking the most recent state.
   https://github.com/libretro/RetroArch/pull/16947
3. Godot `FileAccess` power-loss corruption — why file sync must
   happen *before* rename for crash safety.
   https://github.com/godotengine/godot/issues/98360
4. Godot PR: sync filesystem before rename during atomic write.
   https://github.com/godotengine/godot/pull/98361
5. Save & Load Menus (Loto Studios) — newest-first lists, selected
   slot detail pane with picture, date, and play time.
   https://loto-studios.mintlify.app/save-menu/save-load-menus
6. Folio save/load slots — overwrite and delete ask first, with
   "Keep" focused; slot list with picture, name, date, play time.
   https://fogspire.github.io/Folio/docs/tutorials/save_slots.html
7. Crash Consistency: fsync(), rename(), and durable writes — the
   temp-file → fsync → rename pattern and the either-old-or-new
   guarantee.
   https://0xkiire.com/crash-consistency-fsync-rename/
