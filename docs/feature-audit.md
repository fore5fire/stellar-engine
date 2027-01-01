# Bevy 0.20.1 feature audit

Audit of the Bevy feature set actually enabled by this workspace against
what the code uses. No code was changed; this is a read-only audit of the
working tree as found (which contains uncommitted / untracked in-progress
files, notably `crates/stellar-demo/src/intent_gamepad.rs` — see §4).

## 1. Where the features are declared

Single definition, in `Cargo.toml` (`[workspace.dependencies]`):

```toml
bevy = { version = "0.20.1", default-features = false, features = [
    "3d", "ui", "default_font", "png", "keyboard", "mouse", "x11", "wayland",
    "webgl2",
] }
```

Both Bevy consumers inherit it verbatim (`bevy.workspace = true`):
`crates/stellar-engine/Cargo.toml` and `crates/stellar-demo/Cargo.toml`.
`crates/stellar-physics` is Bevy-free by design. There are **no**
per-crate feature overrides and **no** `[target.*.dependencies]` tables
anywhere in the workspace — the same feature set is used for every
target (Linux, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`,
`wasm32-unknown-unknown`).

## 2. Method

- Verified every feature definition against the vendored registry
  sources: `~/.cargo/registry/src/*/bevy-0.20.1/Cargo.toml`,
  `bevy_internal-0.20.1`, `bevy_winit-0.20.1`, `bevy_input-0.20.1`,
  `bevy_text-0.20.1`, `bevy_image-0.20.1`, `bevy_audio-0.20.1`,
  `bevy_render-0.20.1`, `winit-0.30.13`.
- Confirmed the *effective* feature closure with
  `cargo tree -p stellar-demo --edges features -i bevy_input` (and
  `-i bevy_audio` / `-i rodio` / `-i png`).
- Grepped all of `crates/` for the feature-gated APIs (`KeyCode`,
  `MouseButton`, `AccumulatedMouseMotion`, `Gamepad*`, `Text`, `Node`,
  `Camera3d`, `Mesh3d`, `StandardMaterial`, `DirectionalLight`,
  `Pickable`, `Gizmos`, `AnimationPlayer`, `AudioSink`, …), inspected
  the shipped `.glb` files for embedded image formats, and checked
  `.github/workflows/{ci,release}.yml` and `docs/PLAN-v0.2.md`.

Key structural fact: **`3d` and `ui` both pull in `default_platform`**,
and `default_platform` is

```toml
default_platform = ["std", "bevy_gilrs", "bevy_winit", "bevy_clipboard",
    "default_font", "multi_threaded", "webgl2", "x11", "wayland",
    "custom_cursor", "sysinfo_plugin"]
```

while `3d`/`ui` → `common_api` → `png`. So five of the nine explicitly
listed features are re-declarations of features already enabled
transitively. Deleting them individually changes nothing.

## 3. Direct features (the nine listed in the workspace)

| Feature | Pulls in (top level) | Used? Evidence | Needed for Win / macOS / wasm | Risk if removed |
|---|---|---|---|---|
| `3d` | `default_app`, `default_platform`, `3d_bevy_render` (`3d_api`, `bevy_render`, `bevy_core_pipeline`, `bevy_gizmos_render`, `bevy_anti_alias`, `bevy_gltf`, `bevy_pbr`, `bevy_post_process`, `gltf_animation`), `scene`, `picking` | **Yes — core.** `Camera3d`, `Exposure`/`Hdr`/`Tonemapping`/`Msaa` (`crates/stellar-demo/src/main.rs:310-349`), `Mesh3d` + `StandardMaterial` + procedural `Mesh` (`crates/stellar-engine/src/render/body_render.rs`, `starfield.rs`), `DirectionalLight`/`GlobalAmbientLight` (`render/lighting.rs`), `bevy::gltf::Gltf` + `WorldAssetRoot` ship model (`main.rs:357-428`, `asset_tests.rs`) | All three (the whole game is 3D PBR) | **Compile break everywhere.** `DefaultPlugins` loses `PbrPlugin`/`GltfPlugin`/`CorePipelinePlugin`; demo and engine render code stop compiling. Never remove. |
| `ui` | `default_app`, `default_platform`, `ui_api` (`common_api`, `bevy_input_focus`, `bevy_ui`), `ui_bevy_render`, `scene`, `picking`, `bevy_ui_widgets` | **Yes — minimal.** Only the HUD: `Text::default()` + `Node` spawn and `update_hud` (`main.rs:340-348, 1062-1124`). No `Button`/`Interaction`/`TextInput` widgets anywhere. | All three (HUD renders on every target) | Compile break for the HUD (`Text`/`Node` are `bevy_ui`/`bevy_text`); also drops `ui_bevy_render`. Removing it and replacing the HUD with `Text2d` would be a rewrite, not a feature tidy. Keep. |
| `default_font` | `bevy_internal/default_font` → `bevy_text/default_font` (registers the embedded font in `bevy_text/src/lib.rs`) | **Yes, indirectly.** The HUD uses `Text::default()` (`main.rs:340`) with no explicit font handle; without the embedded font there is nothing to render it with. No `.ttf` is loaded anywhere. | All three | **No effect if only the explicit entry is removed** — still pulled in by `default_platform`. If `default_platform` were ever pruned, removing this too would leave the HUD fontless (blank/broken text). Keep (or re-add explicitly when pruning). |
| `png` | `bevy_image/png` → `image/png` | **Yes, indirectly.** No standalone `.png` file is loaded, but 6 of the 8 shipped GLBs embed `image/png` textures (all of `common-resolve/*.glb` except `space/derelict.glb` and `space/satellite_a.glb`), decoded as glTF sub-assets (`asset_tests.rs` loads every one). The starfield texture is procedural `Image::new`, not PNG. | All three (same GLBs ship on every target) | **No effect if only the explicit entry is removed** — still pulled in by `common_api`. Removing PNG decoding outright would fail those 6 GLBs' textures at load. Keep. |
| `keyboard` | `bevy_input/keyboard`, `bevy_input_focus?/keyboard` | **Yes.** `ButtonInput<KeyCode>` in `crates/stellar-demo/src/intent.rs` (`keyboard_intent`, `mouse_capture`) and `crates/stellar-demo/src/save.rs` (F5/F9). | All three | **Compile break** (`KeyCode`/`ButtonInput<KeyCode>` are `#[cfg(feature = "keyboard")]` in `bevy_input`). Not pulled in by anything else — this explicit entry is load-bearing. Keep. |
| `mouse` | `bevy_input/mouse`, `bevy_input_focus?/mouse` | **Yes.** `ButtonInput<MouseButton>`, `AccumulatedMouseMotion`, `CursorOptions`/`CursorGrabMode` in `intent.rs` (mouse look + capture). | All three | **Compile break** (same gating as `keyboard`). Not pulled in by anything else — load-bearing. Keep. |
| `x11` | `bevy_winit/x11` → `winit/x11` | **Implicit only.** No X11 API in the codebase; used via `WinitPlugin` (`DefaultPlugins`). | **Linux X11 only**; no-op on Windows, macOS, wasm | **No effect if only the explicit entry is removed** — still pulled in by `default_platform`. Removing it for real: X11 sessions lose the window (Wayland-only fallback). See §4. |
| `wayland` | `bevy_winit/wayland` → `winit/wayland`, `wayland-csd-adwaita` | **Implicit only.** Same as `x11`. | **Linux Wayland only**; no-op elsewhere | **No effect if only the explicit entry is removed** — still pulled in by `default_platform`. Removing it for real: Wayland sessions fail to open a window. Release CI installs `libwayland-dev libxkbcommon-dev` for this (`release.yml`). See §4. |
| `webgl2` | `bevy_internal/webgl` → `wgpu/webgl` on `bevy_render` etc. | **Implicit only** (renderer backend), plus the lighting preset caps it by: `LightingPlatformCaps.webgl2` downgrades High→Medium in `crates/stellar-engine/src/render/lighting.rs:244`. No WebGL API in code. | **wasm only**; no-op on native targets | **No effect if only the explicit entry is removed** — still pulled in by `default_platform`. Removing it for real breaks `wasm32` (no `webgpu` feature is enabled, so wgpu has no WebGL backend on wasm). Native builds unaffected. See §4. |

**Bottom line for the direct list: none of the nine is unused, but
five (`default_font`, `png`, `x11`, `wayland`, `webgl2`) are redundant
re-declarations.** The genuinely load-bearing explicit entries are
`3d`, `ui`, `keyboard`, `mouse`.

## 4. Platform-specific features enabled unconditionally

`x11`, `wayland` and `webgl2` are enabled for every target, but this
is **not currently breaking anything**, and target-specific tables
would not fix a broken build:

- `winit` gates its X11/Wayland native dependencies behind
  `cfg(all(unix, not(any(redox, wasm, android, ios, macos))))` in its
  own `Cargo.toml`, so enabling `x11`/`wayland` on Windows, macOS or
  wasm pulls in no native deps and compiles to nothing. The
  `webgl2` → `wgpu/webgl` feature is likewise inert on native targets.
  This matches the CI matrix (`ci.yml`: `cargo check` on
  Windows/macOS/wasm) and the v0.1.0 release builds on all four
  platforms.
- The real costs are: (1) Linux system dependencies that must be
  installed for the build (`libwayland-dev`, `libxkbcommon-dev`,
  `libudev-dev` in `release.yml` — `libudev` is for `gilrs`, see §5);
  (2) feature unification locks the whole workspace to the union of
  all targets' features, so nothing can be pruned per-target today;
  (3) build time / binary size on non-Linux targets from carrying
  `wgpu/webgl` feature surface.

**Would target-specific dependency tables help? Yes — but only after
replacing `default_platform`.** Today `default_platform` re-adds all
three features, so moving `x11`/`wayland`/`webgl2` into target tables
while keeping `3d`/`ui` changes *nothing*. The prerequisite is to
stop using `default_platform` and spell out its contents explicitly:

- Shared: `3d`, `ui`, `keyboard`, `mouse`, `png`, `default_font`,
  `std`, `multi_threaded`, `bevy_winit`, `bevy_gilrs` (if gamepad is
  wanted), plus whatever `3d`/`ui` already pull.
- Linux only: `x11`, `wayland`.
- `wasm32` only: `webgl2`.

That is a medium-risk refactor, not a tidy-up: `default_platform` also
supplies `bevy_clipboard`, `custom_cursor` and `sysinfo_plugin`, and
dropping it without re-adding `std`/`multi_threaded`/`bevy_winit`
breaks windowed and multithreaded rendering. If done, verify with the
existing CI matrix (`cargo check` on `x86_64-pc-windows-msvc`,
`aarch64-apple-darwin`, `wasm32-unknown-unknown`). It is **not needed
for correctness today** and should not block v0.2; do it only if
build time or Linux system-dependency friction becomes a real cost.

## 5. What `3d`/`ui` pull in that the code does not (or barely) use

Transitive top-level features, grouped. "Unused" here means: no call
site found in `crates/` — most of these are not removable without
dropping `3d`/`ui` anyway, because they are part of the `3d_api` /
`common_api` / `default_platform` bundles.

| Transitive feature | Status |
|---|---|
| `default_app` (`bevy_asset`, `bevy_log`, `bevy_state`, `async_executor`, `reflect_auto_register`) | **Used** — `AssetPlugin`/`AssetServer` (GLBs), logging, states are part of `DefaultPlugins`. `reflect_auto_register` is inert (no `Reflect` derives in the codebase; snapshots use serde). |
| `default_platform` | **Used as a bundle** — see §4. Components: `std`, `multi_threaded` (used), `bevy_winit` (used), `bevy_gilrs` (present, see gamepad below), `bevy_clipboard` (no clipboard call sites — unused), `custom_cursor` (no custom cursor image; only grab mode — unused), `sysinfo_plugin` (no `Diagnostics` usage; perf is custom in `perf_harness.rs` — unused). |
| `3d_api` / `common_api` (`bevy_animation`, `bevy_camera`, `bevy_color`, `bevy_curve`, `bevy_gizmos`, `bevy_image`, `bevy_mesh`, `bevy_shader`, `bevy_material`, `bevy_text`, `bevy_window`, `hdr`, `png`) | Mixed. Used: camera, image, mesh, material, text, window, hdr (`Hdr` in `main.rs`), png (§3). **Unused:** `bevy_animation` (no `AnimationPlayer`; `asset_tests.rs` only `init_asset::<AnimationClip>()` so GLB animation sub-assets can parse), `bevy_curve` (no curve API), `bevy_gizmos` (no `Gizmos` call sites; orbit markers are `Mesh3d` spheres, `main.rs:834`). |
| `3d_bevy_render` (`bevy_render`, `bevy_core_pipeline`, `bevy_gizmos_render`, `bevy_anti_alias`, `bevy_gltf`, `bevy_pbr`, `bevy_post_process`, `gltf_animation`) | Used: render, core_pipeline (tonemapping), anti_alias (`Msaa`), gltf, pbr, post_process (bloom). **Unused:** `bevy_gizmos_render` (plugin only), `gltf_animation` (no animation playback). |
| `3d_api` extras: `bevy_light`, `bevy_mikktspace`, `ktx2`, `morph`, `morph_animation`, `smaa_luts`, `tonemapping_luts`, `zstd_rust` | `bevy_light` **used** (`DirectionalLight`). `tonemapping_luts` used via `Tonemapping`. **Latent/unused:** `ktx2` + `zstd_rust` (no `.ktx2` assets; no GLB uses KTX2 textures), `morph`/`morph_animation` (no morph code; glTF loader support only), `smaa_luts` (no SMAA use; MSAA only), `bevy_mikktspace` (glTF normal-map tangents, loader-internal). These are format support for the glTF loader, not dead weight to remove individually. |
| `ui_api` / `ui_bevy_render` (`bevy_input_focus`, `bevy_ui`, `bevy_ui_render`) | **Used** — HUD only (§3, `ui`). |
| `scene` (`bevy_world_serialization`, `bevy_scene`) | **Used** — `WorldAssetRoot` for GLB scenes (`main.rs:428`); `asset_tests.rs` `init_asset::<WorldAsset>()`. |
| `picking` (`bevy_picking`, `mesh_picking`, `sprite_picking`, `ui_picking`) | **Unused.** No `Pickable`, `RayCast`, picking `Observer`, or `PickingPlugin` call sites anywhere. Pulled in by both `3d` and `ui`. |
| `bevy_ui_widgets` | **Unused.** No `Button`/`TextInput`/`Interaction` widgets; the HUD is a bare `Text` + `Node`. Pulled in by `ui`. |

No other features are enabled: in particular `audio`, `gamepad`
(explicitly — see below), `touch`, `serialize`, `http`/`https`,
`web`, `webgpu`, `2d`, and the image formats `jpeg`/`webp`/`hdr`
(as standalone features) are all off.

## 6. Missing features

### Gamepad — needed for the in-progress producer, already enabled transitively

`docs/PLAN-v0.2.md` defers native gamepad support to v0.3 (intent
refactor only), but the working tree now contains
`crates/stellar-demo/src/intent_gamepad.rs` (untracked, **not yet
wired**: no `mod intent_gamepad;` in `main.rs`, not in the schedule).
Two corrections to its own header comments and to `intent.rs:23-24`:

- The `gamepad` feature **is already enabled**, transitively:
  `cargo tree --edges features` shows
  `default_platform → bevy_gilrs → gamepad → bevy_input/gamepad`
  (`bevy_gilrs` unconditionally depends on `bevy_input` with
  `features = ["gamepad"]`). `GilrsPlugin` is also already added by
  `DefaultPlugins`. Wiring the producer needs only the `mod`
  declaration and schedule entry — no `Cargo.toml` change.
- The comments claiming "the `gamepad` feature is not enabled" are
  stale and should be corrected when the module is wired.

Recommendation: add `"gamepad"` explicitly anyway. It documents the
dependency and survives any future pruning of `default_platform`
(§4), where it would otherwise silently disappear. No `serialize`
feature is needed for it — `intent_gamepad.rs` deliberately avoids
serde on `GamepadAxis`/`GamepadButton`.

### Audio — absent, but not a v0.2 requirement found in the plan

No audio anywhere: no `audio` feature, no `AudioPlugin` (not added by
`DefaultPlugins` without it), no `AudioSink`/`Play` usage, no audio
assets, and `cargo tree -i bevy_audio` / `-i rodio` print nothing
(`bevy_audio`/`rodio` entries in `Cargo.lock` are stale leftovers from
an earlier resolution). `docs/PLAN-v0.2.md` and `requirements.md`
contain no audio/sound requirement, so this is a gap only if v0.2
scope grows a sound requirement. If it does: enable `audio`
(`bevy_audio` + `vorbis` only) first and add `wav`/`mp3`/`flac`/`aac`
only for formats actually shipped — `audio-all-formats` pulls all of
them. Wasm audio via `rodio`/`cpal` also needs a separate check.

### Other absences (correct for current targets)

- `touch` — no `TouchInput` anywhere; release targets are desktop +
  wasm desktop browsers only. Needed only for a mobile target.
- `http`/`https`/`web` — all assets are local files under
  `crates/stellar-demo/assets/`; correct to leave off.
- `serialize` — snapshots and saves use serde/serde_json
  (`crates/stellar-engine/src/snapshot.rs`), not Bevy reflection
  serialization; correct to leave off.
- `webgpu` — wasm uses WebGL2 (`webgl2`); WebGPU would be a separate
  renderer decision and is not needed while `webgl2` is on.

## 7. Recommendations (in priority order)

1. **Do nothing for correctness.** The current list builds on all
   four release targets; every direct feature is used or load-bearing.
2. **Fix the stale gamepad comments** and, when wiring
   `intent_gamepad.rs`, add `"gamepad"` explicitly (§6) — cheap
   insurance against `default_platform` pruning.
3. **Do not delete the five redundant entries as a "cleanup" on its
   own** — it is a no-op while `3d`/`ui` remain; only do it as part
   of the §4 `default_platform` replacement, if that refactor is
   ever scheduled.
4. **Audio:** add `audio` only when a v0.2 sound requirement exists;
   pick formats from actual assets, not `audio-all-formats`.
