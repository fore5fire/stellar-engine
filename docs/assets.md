# Vendored assets (local testing only)

## Source

- Site: https://bachnewton.github.io/space-game-assets/#common-resolve
- Manifest host: `https://space-game-assets.shipwright-studios.workers.dev/`
- Manifest: `https://space-game-assets.shipwright-studios.workers.dev/models.json`
  (a JSON array of `{set, file, name, group, kind, size, sum, pieces?}`).
  Always fetch from the **workers.dev host**, not the GitHub Pages host —
  the Pages site only links to it. The viewer's `viewer/load.js` confirms
  this: `LIST = fetch(HOST + 'models.json')` with `HOST` from a
  `<meta name="models">` tag.

## Downloaded

Set: **`common-resolve`** ("01 Common Resolve (Humans)"), 43 entries in the
manifest. Two models were vendored into
`crates/stellar-demo/assets/common-resolve/` (paths relative to the
`stellar-demo` crate root, i.e. under `AssetPlugin::default().file_path`):

| File | Model name | Manifest `size` | Downloaded | Pieces | Verified |
| --- | --- | --- | --- | --- | --- |
| `common-resolve/common_resolve.glb` | Ship | 6,299,304 B | 6,299,304 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/good_errand.glb` | Small craft: Good Errand | 1,730,404 B | 1,730,404 B | 1 (none) | byte size matches manifest; `glTF` magic OK |

Selection: the ship is the only `common-resolve` entry whose name contains
"Ship" (hence also the smallest such). Good Errand is a small craft under
2 MB. Neither entry is chunked, but the download must handle the
manifest's `pieces` field in general: large models are served as
`file.0`, `file.1`, … and must be concatenated **in order** and checked
against the manifest `size` (this is exactly what `viewer/load.js` does:
`bytes(m.pieces ? range(m.pieces).map(i => `${m.file}.${i}`) : [m.file], m.size)`).

Download method: `curl -sL --fail -o <dest> <HOST><file>`. (Python
`urllib` gets a 403 from the worker — use curl.)

## License status: UNKNOWN

**The site gives no license.** No `LICENSE`, no license field in
`models.json`, no terms on the site. **Do not assume redistribution
rights.** Until the owner confirms terms in writing:

- The demo ships **procedural geometry by default** (octahedron ship
  marker, generated bodies/starfield).
- These two GLBs are **local-testing fixtures only**. They may be used to
  exercise the glTF loading path on a developer machine; they must not be
  redistributed, bundled into release artifacts, or published as part of
  this repository until the license question is resolved.
- If the license is denied or unconfirmed, delete
  `crates/stellar-demo/assets/` and the `asset_tests` module, and keep the
  procedural fallback.

## Headless load test

`crates/stellar-demo/src/asset_tests.rs` (wired from `main.rs` with a
single `#[cfg(test)] #[path = "asset_tests.rs"] mod asset_tests;` line —
bin-only crates cannot be imported by `tests/`, so the test lives in a
`#[cfg(test)]` module instead):

```sh
CARGO_TARGET_DIR=/tmp/stellar-target cargo test -p stellar-demo --bin stellar-demo asset_tests
```

It builds `MinimalPlugins` + `AssetPlugin::default()` +
`GltfPlugin::default()`, calls `app.finish()` explicitly (the glTF loader
is registered there; `App::update()` does not finish plugins), loads each
GLB via `AssetServer`, and polls `app.update()` (30 s timeout, fail-fast
on `LoadState::Failed`) until the `Gltf` asset appears. Observed counts:

- `common_resolve.glb`: 152 meshes, 1 scene, 310 nodes, 22 materials
- `good_errand.glb`: 73 meshes, 1 scene, 111 nodes, 15 materials

Headless gotchas found while writing it:

1. Asset paths are relative to `AssetPlugin::default().file_path`
   (`"assets/"`), so the test loads `"common-resolve/..."`, not
   `"assets/common-resolve/..."`.
2. `GltfPlugin` expects other asset types to be initialized by their own
   plugins; headless, that means explicit
   `app.init_asset::<...>()` for `AnimationClip`, `Image`, `Mesh`,
   `StandardMaterial`, and `WorldAsset` — otherwise the loader panics on
   the first animation clip / texture / mesh / scene.

## Loading plan (later milestone — not implemented yet)

1. Load the player ship with
   `asset_server.load(GltfAssetLabel::Scene(0).from_asset("common-resolve/common_resolve.glb"))`
   wrapped in `WorldAssetRoot`, replacing the octahedron ship marker in
   `main.rs`. Keep the procedural marker as the fallback when the asset
   fails to load (license, missing file, headless).
2. **Hide helper nodes on spawn.** Both GLBs contain game-logic helper
   shapes that carry real meshes and would render as visible proxy boxes
   if shown: 66 in `common_resolve.glb`, 33 in `good_errand.glb`. Hide any
   node whose name matches the viewer's rule from `viewer/load.js`:

   ```js
   HIDE = /^(Collision|Trigger)(_|$)|_Light_Unsafe/   // helper shapes for the game, not for the eye
   ```

   i.e. `Collision_*`, `Trigger_*`, and `*_Light_Unsafe` nodes. In Bevy,
   walk the spawned scene and set `Visibility::Hidden` on matching nodes
   (or skip spawning them if using `Gltf` sub-asset handles directly).
   `Collision_*` volumes are candidates for future physics colliders, not
   rendering.
3. Scale/orient check once rendered: both files have a single scene root
   (`CommonResolve` / `GoodErrand`) and no `defaultScene`; confirm the
   ship's forward axis against the demo's thrust convention before
   replacing the marker.
4. Revisit only after the license status above is resolved — if terms
   forbid redistribution, the ship stays procedural and these files are
   deleted.
