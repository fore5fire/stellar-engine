# Research brief: save-slot thumbnails

**Status:** Research brief / design specification. **No engine code.**
Audience: implementer of the thumbnail layer above
`docs/research/save-slots.md` (slot manager, demo-owned) and the
ADR-0007 snapshot codec (`crates/stellar-engine/src/snapshot.rs`).
**Inputs read:** `docs/research/save-slots.md` (esp. §3.3, §5.3,
§6.2), `crates/stellar-demo/src/save.rs` (the `SaveManager` as
implemented — flat `SlotMeta`, no thumbnail field yet),
`crates/stellar-demo/src/main.rs` (`handle_screenshot`,
`Screenshot::primary_window()` precedent), Bevy 0.20.1 local
registry sources (`bevy_render`, `bevy_image`), and the web
sources in §8.

> **Correction to save-slots.md §6.2 / §3.3 — read this first.**
> §6.2 step 2 ("Capture thumbnail … to a temp file") and step 4
> ("atomically rename the thumbnail temp") read as if a thumbnail
> is a synchronous pre-commit step like the snapshot write. It is
> not. Bevy's `Screenshot` API is **asynchronous**: spawning the
> component only *requests* a capture of the **next** rendered
> frame; the pixels arrive later, on the render thread, via a
> `ScreenshotCaptured` observer [1][2][3]. There is no API that
> returns the frame's pixels synchronously, and waiting for the
> observer would stall the substep-boundary save by 1+ frames
> while the simulation kept stepping. This brief therefore
> reorders the work: **the snapshot is written, verified, and
> indexed first (thumbnail: `null`); the thumbnail is then
> captured fire-and-forget and attached to the index afterwards,
> as pure decoration.** Everything in save-slots.md §6 (R1–R10)
> still holds for the snapshot; the thumbnail inherits none of
> its guarantees and needs none of them — it is never an input
> to loading, and its loss never fails a save.

## 0. Recommendation (TL;DR)

1. **Two-phase save.** Phase 1 is exactly today's `SaveManager`
   write: capture + validate in memory, retire `.prev`,
   `write_atomic`, re-parse/verify, atomic `index.json` update
   with `thumbnail: null`. Return / show the HUD message
   immediately. Phase 2, after the write returns, enqueues a
   thumbnail request for `(slot, generation)`; the next frame a
   `Screenshot::primary_window()` entity is spawned, and its
   `ScreenshotCaptured` observer downscales, encodes, writes,
   and patches `index.json` — best-effort, once, never blocking.
2. **Generation-scoped PNGs in the saves root.**
   `manual-01.g3.png` for generation 3 (same naming as
   save-slots §3.3). The index names the exact file, so a
   thumbnail can never be shown next to a snapshot it does not
   depict — including the `.prev` fallback, via a second field
   `previous_thumbnail` (§2). Keep only `current` + `previous`
   per slot (28 files max, 14 slots × 2).
3. **Budget: 320×180, RGB8, PNG `Fast`, hard cap 64 KiB.**
   Centre-crop to 16:9, `resize_exact(320, 180, Triangle)`,
   drop alpha. Typical space scenes land well under 32 KiB;
   if the first encode exceeds 64 KiB, retry once at 160×90;
   if that still exceeds the cap, drop the thumbnail
   (`null`) rather than store a bloated file. Total worst-case
   disk: 14 × 2 × 64 KiB ≈ 1.8 MiB.
4. **Every failure degrades to `thumbnail: null`.** No window,
   headless/`--bench`, WASM, unsupported pixel format, encode
   error, stale generation, timeout, quit before capture — the
   save already succeeded and stays successful. Log once.
5. **Display is lazy and cached.** The picker decodes only the
   thumbnails it shows, into `Assets<Image>` keyed by
   `(slot, generation)`, and substitutes a generated placeholder
   on any missing/corrupt file. Listing a slot never touches
   the disk for a thumbnail it cannot show.

## 1. Layering and what already exists

| Piece | State today |
|---|---|
| `Screenshot` / `ScreenshotCaptured` / `save_to_disk` | Bevy 0.20.1, `bevy::render::view::screenshot` [1][2]. `ScreenshotPlugin` is added by `WindowRenderPlugin`, which ships in `DefaultPlugins` — no new plugin needed (already relied on by `main.rs::handle_screenshot`). |
| Existing screenshot path | `main.rs::handle_screenshot` spawns `Screenshot::primary_window().observe(save_to_disk(path))` after a delay and only exits when no `Capturing` entity remains — the async precedent this design follows. |
| `SaveManager` | Implemented in `save.rs`: flat `SlotMeta` (no `thumbnail`, no `current`/`previous` nesting), `write_snapshot` does retire → `write_atomic` → verify → `write_index`. `SlotInfo` likewise has no thumbnail field. |
| `write_atomic` | `snapshot.rs`: takes `&str` only. PNG bytes cannot use it as-is (§4.3). |

**Owner:** demo (`save.rs` successor / new `thumbnails.rs` module
in `stellar-demo`). The only engine change this brief flags is
adding a `write_atomic_bytes` sibling to `write_atomic` — a
five-line refactor of the same temp → `flush` → `sync_all` →
`rename` discipline. The demo must not hand-roll its own rename
(save-slots §6, R2).

**Do not reuse `save_to_disk`.** It writes full-resolution
pixels directly to the final path (no downscale, no temp file,
no atomicity, no generation naming), and on WASM it triggers a
browser download instead of writing a file [2]. A custom
observer is required.

## 2. Index changes (delta on the implemented shape)

Keep the current **flat** `SlotMeta` — do not migrate to
save-slots §3.1's nested `{current, previous}` shape in this
task; that is an index-format version bump for a separate
change. Add two backward-compatible fields:

```rust
#[serde(default)]            // old index.json files load as null
thumbnail: Option<String>,          // e.g. "manual-01.g3.png"
#[serde(default)]
previous_thumbnail: Option<String>, // thumbnail of the .prev generation
```

Rules:

- `write_snapshot` sets `thumbnail: None` and shifts the old
  `thumbnail` into `previous_thumbnail` when it retires the old
  file (exactly parallel to the `.prev` file itself).
- The capture observer (§3) may set `thumbnail` only — it never
  touches `previous_thumbnail`, never touches the snapshot, and
  never resurrects a retired generation.
- `SlotInfo` gains the same two fields (`Option<String>`).
  `load_slot_id`'s `.prev` fallback reports the slot's
  `previous_thumbnail` so the load menu can show the fallback's
  own picture (save-slots §8 `thumbnail_generation_matching`).
- `rebuild_index_from_scan`: generation is unknown from a bare
  envelope, so a rebuilt entry gets `thumbnail: None` even if
  orphaned `*.g*.png` files exist. Guessing a generation from a
  filename risks pairing a picture with the wrong snapshot.
  Orphan PNGs are left on disk (never auto-deleted, R7-style);
  they are pruned only when a later save's index update
  supersedes them (§4.4).
- Deleting a slot removes both generation PNGs as well as the
  `.json` / `.prev` / index entry (save-slots §5.3).

## 3. Capture flow (the trap, in detail)

### 3.1 Why the save must not wait

`Screenshot` is a component: spawn it and the renderer copies
the *next* frame's output to a buffer and, asynchronously, maps
it back on `AsyncComputeTaskPool` and forwards it via a channel
[1]. The docs state it plainly: *"Screenshots are captured
asynchronously and may not be available immediately after the
frame that the component is spawned on"* [2]. In 0.20.1 the
main-world side runs `trigger_screenshots` in `Update` and
fires `ScreenshotCaptured`; the screenshot entity is despawned
afterwards [1]. Consequences:

- **Blocking is impossible without stalling the sim.** Holding
  the save until the observer fires means holding it for at
  least one render + readback round-trip, during which
  `step_physics` would either freeze (visible hitch on every
  F5/autosave) or advance past the boundary the snapshot was
  taken at (the thumbnail would depict a *later* state than
  the file). Both are worse than the honest approximation in
  §3.3.
- **The picture is not the saved frame.** `primary_window()`
  renders the *next* frame into a capture target
  (`prepare_screenshots` swaps the output attachment) [1], so
  the thumbnail shows the scene one or two frames after the
  snapshot's substep boundary — camera moved, HUD text
  updated. This is acceptable precisely because thumbnails are
  presentation-only (save-slots §1). The doc and the HUD must
  never claim the thumbnail is a frame-exact record.
- **Duplicates are silently dropped.** `extract_screenshots`
  warns and despawns a second `Screenshot` for a render target
  already being captured [1]. Two saves in one frame therefore
  lose one thumbnail unless requests are serialised (§3.2).

### 3.2 Request queue — one capture in flight

A small demo resource, e.g. `ThumbnailRequests { queue: VecDeque<ThumbnailRequest>, in_flight: Option<ThumbnailRequest> }`
where `ThumbnailRequest { slot: SlotId, generation: u64, requested_frame: u64 }`:

1. After `write_snapshot` returns (phase 1 done, HUD shown),
   the caller enqueues a request. No-op (and no resource
   needed) under `cfg(target_arch = "wasm32")`, in `--bench`,
   or when there is no primary window.
2. A `Update` system drains at most **one** request per frame
   when `in_flight` is `None`: it spawns
   `Screenshot::primary_window().observe(handler)` with
   `(root, slot, generation)` captured by value, and sets
   `in_flight`. The handler clears `in_flight` on arrival.
3. **Stale-request guard (observer side).** On arrival,
   re-read `index.json` (the stateless `SaveManager` idiom) and
   commit only if `slots[key].generation == requested
   generation` and the snapshot file still exists. If the slot
   was re-saved, deleted, or overwritten in between, drop the
   image silently (trace log). This is what makes "F5 twice
   quickly" show the newest generation's picture and never the
   older one landing last.
4. **Timeout.** If `in_flight` survives 120 frames (~2 s at
   60 fps) with no observer — window destroyed, renderer
   wedged — clear it, log once, leave `thumbnail: null`.
   There is no cancellation API; dropping the request is the
   timeout. The stray `Screenshot` entity, if any, is
   despawned by Bevy after its capture [1].
5. **Shutdown / quit.** A request in flight at exit simply
   never lands; the save is already on disk. This is a
   feature of the two-phase design, not a bug.

### 3.3 Ordering relative to the atomic write

| Step | Phase | Blocking? |
|---|---|---|
| Capture + validate `Snapshot` in memory (R1) | 1 | Yes — synchronous, as today |
| Retire old file to `.prev`, `write_atomic`, re-parse + SHA-256 verify (R2–R4) | 1 | Yes — synchronous, as today |
| Atomic `index.json` update, `thumbnail: null` | 1 | Yes — synchronous, as today |
| Return / HUD `Saved (…)` | 1 | — |
| Enqueue thumbnail request | 2 | Trivial |
| Next frame: spawn `Screenshot` | 2 | No |
| Observer: downscale → encode → atomic PNG write → index patch | 2 | No — later frame, never the save path |

This replaces save-slots §6.2 steps 2 and 4: the thumbnail
temp file and its rename move *after* the index commit and
become a second, independent atomic write. A crash between
phases leaves a valid save with `thumbnail: null` — strictly
safer than §6.2's version, where a crash mid-thumbnail could
leave the index pointing at a generation whose picture was
never written.

Autosave uses the identical path: the ring write commits
synchronously at the substep boundary (§4 of save-slots), and
the thumbnail request rides along. Throttling/coalescing of
autosave triggers is unchanged; a thumbnail request is only
enqueued per *committed* autosave, never per trigger.

## 4. Downscaling, encoding, and storage

### 4.1 Pixel pipeline

`ScreenshotCaptured.image` is a `bevy_image::Image` at full
window resolution (the surface format, normally 8-bit sRGB
`Rgba8UnormSrgb` / `Bgra8UnormSrgb`) [1].

1. `image.try_into_dynamic()` → `DynamicImage` (handles the
   BGRA→RGBA swap; supports the 8-bit sRGB formats plus
   `Rgba16Float`/`Rgba32Float` [4]). On `Err` (uninitialised or
   unsupported format) → drop, `null`.
2. **Accept 8-bit only.** If the result is a float variant
   (`ImageRgba32F` / `ImageRgb32F`), drop, `null`, warn once.
   `save_to_disk`'s float→sRGB clamp path [2] is deliberately
   *not* copied: primary-window capture reads the swapchain,
   not an HDR render target, so float output indicates a
   future `Screenshot::image()` retarget, not a normal case —
   and a clipped, washed-out thumbnail is worse than none.
3. Centre-crop to 16:9 (`crop_imm`-style bounds computed from
   `width`/`height`), then `resize_exact(320, 180, FilterType::Triangle)`
   [5]. **Do not use `Image::resize` / `resize_in_place`** —
   those zero-pad or clip raw buffers without resampling [6].
4. `.to_rgb8()` (drop alpha — the surface alpha channel is
   meaningless for a thumbnail, as `save_to_disk` also does [2]).
5. Encode to `Vec<u8>` with `image::codecs::png::PngEncoder`
   at `CompressionType::Fast` (the `image` crate default [7]).
   `Fast` over `Best`: thumbnails are throwaway UI, and
   `Best` costs seconds on photographic PNGs for a few KiB.
   The demo needs a direct `image` dependency for this
   (`image = { version = "0.25", default-features = false, features = ["png"] }`);
   Bevy's `png` feature already enables `bevy_image/png` [8],
   but the crate itself is not re-exported.

### 4.2 Size budget

- Target: **320×180 RGB8, typically 10–40 KiB** (sky/space
  gradients compress well; dense station interiors worst).
- Hard cap: **64 KiB**. If the first encode exceeds it, retry
  once at 160×90; if still over, drop the thumbnail. Never
  store an over-budget PNG "because we already encoded it".
- Worst-case total: 14 slots × 2 generations × 64 KiB ≈
  **1.8 MiB**; expected ≈ 0.5–1 MiB. Encoding a 320×180
  `Fast` PNG is a few milliseconds — acceptable inside the
  observer (a later frame), never on the save path.

### 4.3 Atomic PNG write

The final name is `<key>.g<n>.png` in the saves root, written
via a new engine `write_atomic_bytes(path, &[u8])` that shares
`write_atomic`'s temp → `sync_all` → rename discipline (§1).
Write to `<final>.tmp.<pid>` first, rename only after the
bytes are synced; on any error remove the temp and leave the
index untouched. Only after the rename lands does the observer
patch `index.json` (`thumbnail` set, same temp/sync/rename
discipline) — and that index patch is best-effort: a failure
there leaves a valid PNG unreferenced (an orphan, §2), never
a dangling reference.

### 4.4 Pruning

A successful index patch that sets `thumbnail` for generation
`n+1` supersedes every `*.png` for that slot except
`current` (`g{n+1}`) and `previous` (`g{n}` — the file named
by the just-shifted `previous_thumbnail`). Delete superseded
PNGs **only after** the index write lands; a crash before
the index write leaves harmless orphans, a crash after leaves
no dangling reference. Startup orphan cleanup (§6.2 R8 in
save-slots) additionally deletes only `*.tmp.*` leftovers;
generation PNGs are never bulk-deleted on scan.

## 5. Fallbacks (all non-fatal; save already committed)

| Failure | Result |
|---|---|
| No primary window / headless / `--bench` / WASM | No request enqueued; `thumbnail: null`. WASM is gated at compile time — `save_to_disk`'s browser-download behaviour [2] must never be reachable from this path. |
| No frame presented yet (first frames) | Request times out after 120 frames (§3.2); `null`. |
| Observer never fires / window destroyed mid-capture | Timeout; `null`. |
| `try_into_dynamic` error, float format, encode error | Log once (warn, not error spam); `null`. |
| PNG write / index patch failure (disk full, read-only dir) | `null`; snapshot and index remain valid. R10 applies: degrade, don't crash-loop. |
| Stale generation (re-saved before capture landed) | Image dropped; the newer request owns the slot. |
| Quit between phases | Save loads fine; thumbnail missing. |
| PNG missing/corrupt at display time | Placeholder in the picker (§6); listing still works. |

There is deliberately **no retry** of a failed thumbnail.
The next save of that slot is the natural retry, and autosave
re-captures every ring slot on rotation anyway.

## 6. Displaying in the slot picker

- **Source of truth:** `SlotInfo.thumbnail` (current) /
  `previous_thumbnail` (fallback generation). The picker never
  guesses a filename from a generation number.
- **Lazy decode, cached:** on menu open, decode only the rows
  actually shown. Read the PNG bytes with `std::fs` (the saves
  root is *not* under `AssetPlugin`'s `assets/` root, so
  `AssetServer::load` cannot reach it), decode via the `image`
  crate, and insert into `Assets<Image>` via
  `Image::from_dynamic(dyn_img, /* is_srgb */ true, RenderAssetUsages::MAIN_WORLD | RENDER_WORLD)`
  [4]. Cache handles in a resource keyed by
  `(SlotId, generation)`; evict on menu close and on slot
  delete. A `HashMap` of ≤28 handles is the whole cache.
- **Widget:** a `Node` of 320×180 (or 160×90 displayed) with
  an `ImageNode { image: handle, .. }` [9]. Keep the stored
  320×180 resolution regardless of display size — the same
  file serves a compact list and a detail pane.
- **Placeholder:** one generated 320×180 dark `Image` (created
  once, shared) plus the row's existing text metadata
  (label, timestamp, sim time, warp — save-slots §5.3). Missing
  or undecodable PNG → placeholder, no error surface in the
  menu, no index rewrite during listing (listing is read-only
  in the current `list_slots`).
- **Fallback row:** when a load fell back to `.prev`, the
  detail pane shows `previous_thumbnail` and labels it
  "previous generation" — the picture must match the file
  that was actually loaded.

## 7. Verification required to accept

Headless (no GPU) — factor the pure pieces so these run in
`cargo test -p stellar-demo`:

- `thumbnail_downscale_produces_320x180_rgb8`: synthetic
  `Rgba8UnormSrgb` 1280×720 → 320×180, PNG round-trip via
  `image` decode, dimensions and format asserted.
- `thumbnail_over_budget_falls_back_then_drops`: noisy
  synthetic image forcing >64 KiB → retried at 160×90, or
  dropped when still over cap.
- `thumbnail_commit_rejects_stale_generation`: pure predicate
  `should_commit(requested_generation, index_generation,
  snapshot_exists)` — stale, deleted, and equal cases.
- `index_loads_without_thumbnail_field`: an `index.json`
  written in the current format (no `thumbnail`) deserialises
  with both fields `None`; a save then shifts `thumbnail`
  into `previous_thumbnail` on overwrite.
- `write_atomic_bytes_roundtrip_and_failure_preserves`: new
  engine helper — success lands byte-exact; injected failure
  leaves destination untouched.

Manual / verification-capture (GPU):

- F5 → HUD `Quicksaved` appears immediately; within ~2 frames
  `quicksave.g1.png` appears and the index names it. Save is
  loadable *before* the PNG exists (kill the process between
  phases and confirm F9 still works, thumbnail `null`).
- F5 twice within a few frames → only the newest generation's
  thumbnail is committed; the older request is dropped, no
  duplicate-capture warning.
- Save, fly, save again → `current` and `previous` thumbnails
  are distinct files; corrupt the primary, load the `.prev`,
  and the picker shows the previous generation's picture.
- Delete a slot → both PNGs gone, other slots untouched.
- `--bench` and headless runs produce no `*.png` at all.

## 8. References

1. Bevy 0.20.1, `bevy_render/src/view/window/screenshot.rs`
   (local registry) — `Screenshot` component ("captured
   asynchronously … may not be available immediately"),
   `ScreenshotCaptured`, `trigger_screenshots` / `Update`,
   render-thread readback via `AsyncComputeTaskPool`,
   duplicate-target despawn in `extract_screenshots`,
   `ScreenshotPlugin` registered by `WindowRenderPlugin`.
   https://docs.rs/bevy/latest/bevy/render/view/window/screenshot/struct.Screenshot.html
2. Bevy screenshot example — spawn `Screenshot::primary_window()`
   with `.observe(save_to_disk(path))`; wait on `Capturing`
   before exiting because the save is asynchronous.
   https://bevy.org/examples/window/screenshot/
3. Bevy PR #14833, "Rewrite screenshots" — the
   `prepare_view_*` / capture-target redesign behind the
   current API.
   https://github.com/bevyengine/bevy/pull/14833
4. Bevy 0.20.1, `bevy_image/src/image_texture_conversion.rs`
   (local registry) — `Image::try_into_dynamic` (8-bit sRGB /
   BGRA handling, float variants) and
   `Image::from_dynamic(dyn_img, is_srgb, usages)`.
   https://docs.rs/bevy/latest/bevy/image/struct.Image.html
5. `image` crate, `DynamicImage` — `crop_imm`, `resize_exact`,
   `to_rgb8`, `save_with_format`.
   https://docs.rs/image/latest/image/enum.DynamicImage.html
6. Bevy 0.20.1, `bevy_image/src/image.rs` — `Image::resize`
   "removes information or appends 0 … Does not properly
   scale the contents" (hence §4.1's `resize_exact` instead).
7. `image` crate, `codecs::png::CompressionType` — `Fast` is
   the default; `Best` trades large CPU cost for small gains.
   https://docs.rs/image/latest/image/codecs/png/enum.CompressionType.html
8. Bevy 0.20.1 feature plumbing (local registry) —
   `bevy` `png` → `bevy_internal/png` → `bevy_image/png` →
   `image/png`; `bevy_render` depends on `image` 0.25.
9. Bevy UI `ImageNode` widget.
   https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui/src/widget/image.rs
10. Save & Load Menus (Loto Studios) — slot rows with picture,
    date, and play time (display pattern for §6).
    https://loto-studios.mintlify.app/save-menu/save-load-menus
