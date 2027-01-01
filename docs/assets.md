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

## Manifest inventory: `common-resolve`

Set: **`common-resolve`** ("01 Common Resolve (Humans)"), **43 entries**
in the manifest (fetched 2026-01-01 for this inventory; `pieces` is
absent when the entry is a single file). `sum` is not used for
verification — only `size` and the `glTF` magic are checked (see below).

| # | Name | Kind | Group | Size (bytes) | Pieces | File |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | Ship | thing | Outside | 6,299,304 | — | `common-resolve/common_resolve.glb` |
| 1 | Small craft: Good Errand | thing | Outside | 1,730,404 | — | `common-resolve/good_errand.glb` |
| 2 | Station: Open Door | thing | Outside | 4,286,512 | — | `common-resolve/open_door.glb` |
| 3 | Bridge | room | Inside | 27,942,460 | 2 | `common-resolve/common_resolve_bridge.glb` |
| 4 | Briefing room | room | Inside | 16,275,308 | — | `common-resolve/common_resolve_briefing.glb` |
| 5 | Engine room | room | Inside | 29,628,920 | 2 | `common-resolve/common_resolve_engine_room.glb` |
| 6 | Medical bay | room | Inside | 28,917,896 | 2 | `common-resolve/common_resolve_medical_bay.glb` |
| 7 | Security | room | Inside | 18,458,468 | — | `common-resolve/common_resolve_security.glb` |
| 8 | Elder | person | People | 22,806,036 | — | `common-resolve/civilians/human_elder.glb` |
| 9 | Officer Moss | person | People | 24,625,856 | — | `common-resolve/crew/officer_moss.glb` |
| 10 | Officer Plum | person | People | 23,270,148 | — | `common-resolve/crew/officer_plum.glb` |
| 11 | Officer Slate | person | People | 23,708,064 | — | `common-resolve/crew/officer_slate.glb` |
| 12 | People from the kit | kit | People | 27,119,484 | 2 | `common-resolve/people-kit/human_kit.glb` |
| 13 | Resident | person | People | 23,070,276 | — | `common-resolve/civilians/human_resident.glb` |
| 14 | Spacesuit | person | People | 4,149,348 | — | `common-resolve/human_eva.glb` |
| 15 | Townsperson | person | People | 20,111,576 | — | `common-resolve/civilians/human_townsperson.glb` |
| 16 | Fieldglass | thing | Equipment | 417,220 | — | `common-resolve/equipment/fieldglass.glb` |
| 17 | Longreach | thing | Equipment | 570,568 | — | `common-resolve/equipment/longreach.glb` |
| 18 | Stay | thing | Equipment | 166,176 | — | `common-resolve/equipment/stay.glb` |
| 19 | Capital city | city | Worlds | 16,551,188 | — | `common-resolve/capital/capital.glb` |
| 20 | Cinder | world | Worlds | 7,193,972 | — | `common-resolve/home-system/bodies/cinder.glb` |
| 21 | Farrow | world | Worlds | 7,133,192 | — | `common-resolve/home-system/bodies/farrow.glb` |
| 22 | Foundry | world | Worlds | 7,162,584 | — | `common-resolve/home-system/bodies/foundry.glb` |
| 23 | Hush | world | Worlds | 13,027,860 | — | `common-resolve/home-system/bodies/hush.glb` |
| 24 | Kiln | world | Worlds | 11,282,324 | — | `common-resolve/home-system/bodies/kiln.glb` |
| 25 | Lantern | world | Worlds | 6,893,084 | — | `common-resolve/home-system/bodies/lantern.glb` |
| 26 | Meridian | world | Worlds | 3,060,524 | — | `common-resolve/home-system/bodies/meridian.glb` |
| 27 | Ochre | world | Worlds | 51,517,680 | 3 | `common-resolve/home-system/bodies/ochre.glb` |
| 28 | Patience | world | Worlds | 17,616,232 | — | `common-resolve/home-system/bodies/patience.glb` |
| 29 | Quill | world | Worlds | 10,457,432 | — | `common-resolve/home-system/bodies/quill.glb` |
| 30 | Stillwater | world | Worlds | 10,289,324 | — | `common-resolve/home-system/bodies/stillwater.glb` |
| 31 | Tarry | world | Worlds | 10,579,004 | — | `common-resolve/home-system/bodies/tarry.glb` |
| 32 | Verity | world | Worlds | 42,959,124 | 2 | `common-resolve/home-system/bodies/verity.glb` |
| 33 | Common Resolve Damaged | thing | Damage and wreck | 8,856,100 | — | `common-resolve/damage/common_resolve_damaged.glb` |
| 34 | Common Resolve Wreck | thing | Damage and wreck | 11,401,452 | — | `common-resolve/damage/common_resolve_wreck.glb` |
| 35 | Beacon | thing | In space | 684,844 | — | `common-resolve/space/beacon.glb` |
| 36 | Derelict | thing | In space | 2,347,248 | — | `common-resolve/space/derelict.glb` |
| 37 | Satellite A | thing | In space | 352,188 | — | `common-resolve/space/satellite_a.glb` |
| 38 | Satellite B | thing | In space | 368,008 | — | `common-resolve/space/satellite_b.glb` |
| 39 | Beam | effect | Effects | 8,940 | — | `common-resolve/effects/beam.glb` |
| 40 | Shield | effect | Effects | 1,079,188 | — | `common-resolve/effects/shield.glb` |
| 41 | Torpedo | effect | Effects | 25,908 | — | `common-resolve/effects/torpedo.glb` |
| 42 | Tractor Beam | effect | Effects | 66,428 | — | `common-resolve/effects/tractor_beam.glb` |

## Downloaded

Eight models are vendored into
`crates/stellar-demo/assets/common-resolve/` (paths relative to the
`stellar-demo` crate root, i.e. under `AssetPlugin::default().file_path`):

| File | Model name | Manifest `size` | Downloaded | Pieces | Verified |
| --- | --- | --- | --- | --- | --- |
| `common-resolve/common_resolve.glb` | Ship | 6,299,304 B | 6,299,304 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/good_errand.glb` | Small craft: Good Errand | 1,730,404 B | 1,730,404 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/space/derelict.glb` | Derelict | 2,347,248 B | 2,347,248 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/space/beacon.glb` | Beacon | 684,844 B | 684,844 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/space/satellite_a.glb` | Satellite A | 352,188 B | 352,188 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/effects/shield.glb` | Shield | 1,079,188 B | 1,079,188 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/equipment/fieldglass.glb` | Fieldglass | 417,220 B | 417,220 B | 1 (none) | byte size matches manifest; `glTF` magic OK |
| `common-resolve/equipment/longreach.glb` | Longreach | 570,568 B | 570,568 B | 1 (none) | byte size matches manifest; `glTF` magic OK |

Selection: the ship is the only `common-resolve` entry whose name contains
"Ship" (hence also the smallest such). Good Errand is a small craft under
2 MB. The six additions were chosen as the largest / most diverse
**under-3-MB** entries still available: an in-space wreck
(Derelict), an in-space beacon and satellite, a ship-scale shield
effect, and two pieces of equipment. The preferred categories were
**not all attainable under the < 3 MB cap**: the only station
(Open Door, 4,286,512 B), the smallest room (Security, 18,458,468 B),
and the smallest person/crew model (Spacesuit, 4,149,348 B) are all
over 3 MB, so none was downloaded. (The next-smallest remaining
candidate, Meridian, is 3,060,524 B — also over the cap.)

None of the eight vendored entries is chunked, but the download must
handle the manifest's `pieces` field in general: large models are
served as `file.0`, `file.1`, … and must be concatenated **in order**
and checked against the manifest `size` (this is exactly what
`viewer/load.js` does:
`bytes(m.pieces ? range(m.pieces).map(i => \`${m.file}.${i}\`) : [m.file], m.size)`).
The second batch was fetched with a script that implements exactly
that branch, then verified byte size and `glTF` magic per file before
moving it into place.

Download method: `curl -sL --fail -o <dest> <HOST><file>`. (Python
`urllib` gets a 403 from the worker — use curl.)

## License status: UNKNOWN

**The site gives no license.** No `LICENSE`, no license field in
`models.json`, no terms on the site. **Do not assume redistribution
rights.** Until the owner confirms terms in writing:

- The demo ships **procedural geometry by default** (octahedron ship
  marker, generated bodies/starfield).
- These eight GLBs are **local-testing fixtures only**. They may be used to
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
CARGO_TARGET_DIR=/tmp/stellar-target cargo test -p stellar-demo
```

It builds `MinimalPlugins` + `AssetPlugin::default()` +
`GltfPlugin::default()`, calls `app.finish()` explicitly (the glTF loader
is registered there; `App::update()` does not finish plugins), loads each
GLB via `AssetServer`, and polls `app.update()` (30 s timeout, fail-fast
on `LoadState::Failed`) until the `Gltf` asset appears. Observed counts
(meshes / scenes / nodes / materials, from Bevy's `Gltf` asset):

- `common_resolve.glb`: 152 meshes, 1 scene, 310 nodes, 22 materials
- `good_errand.glb`: 73 meshes, 1 scene, 111 nodes, 15 materials
- `space/derelict.glb`: 141 meshes, 1 scene, 143 nodes, 11 materials
- `space/beacon.glb`: 11 meshes, 1 scene, 14 nodes, 10 materials
- `space/satellite_a.glb`: 7 meshes, 1 scene, 9 nodes, 10 materials
- `effects/shield.glb`: 2 meshes, 1 scene, 3 nodes, 2 materials
- `equipment/fieldglass.glb`: 6 meshes, 1 scene, 14 nodes, 6 materials
- `equipment/longreach.glb`: 6 meshes, 1 scene, 13 nodes, 6 materials

All 8 asset tests pass (`8 passed; 0 failed` with `--bin stellar-demo
asset_tests`); the full `cargo test -p stellar-demo` run is 35 passed,
0 failed, 1 ignored (the 2-hour soak). No vendored asset failed to load.

Headless gotchas found while writing it:

1. Asset paths are relative to `AssetPlugin::default().file_path`
   (`"assets/"`), so the test loads `"common-resolve/..."`, not
   `"assets/common-resolve/..."`.
2. `GltfPlugin` expects other asset types to be initialized by their own
   plugins; headless, that means explicit
   `app.init_asset::<...>()` for `AnimationClip`, `Image`, `Mesh`,
   `StandardMaterial`, and `WorldAsset` — otherwise the loader panics on
   the first animation clip / texture / mesh / scene.

## Per-asset notes

Helper-node counts below use the rule actually implemented in
`main.rs` (`is_helper_node`: name is `Collision`/`Trigger` or starts
with `Collision_`/`Trigger_`, or contains `_Light_Unsafe`) — not a
start-anchored regex, which under-counts the four
`*_Light_Unsafe` nodes in `common_resolve.glb`. "Extent" is the raw
`POSITION` accessor min/max span across all primitives (local units,
before node transforms; for these files node transforms are small
translations/rotations, so this is a usable scale hint, not a measured
world-space bounding box). Every file has exactly one scene and
`scene: 0` as the default, and a single root node (the scene root
name is given in each row).

| File | Root | Animation | Helper nodes (HIDE rule) | Extent (X × Y × Z) | Scale / other hints |
| --- | --- | --- | --- | --- | --- |
| `common_resolve.glb` | `CommonResolve` | Yes — 14 clips: `Airlock_01..04_Open`, `Airlock_01..04_Inner_Open`, `BayDoor_01/02_Open`, `Drive_Ignite`, `FTL_Charge`, `Idle`, `Weapons_Deploy` | 70 (64 `Collision_*`, 2 `Trigger_*`, 4 `*_Light_Unsafe`) | 101.58 × 22.03 × 244.80 | Flagship scale; longest axis (Z) is ~2.4× Good Errand's. Demo scales the spawned child to a 20–40 m ship (`ship_model_child_scale` test). |
| `good_errand.glb` | `GoodErrand` | Yes — 5 clips: `Hatch_Open`, `CollarHatch_Open`, `Drive_Ignite`, `FTL_Charge`, `Gear_Deploy` | 33 (32 `Collision_*`, 1 `Trigger_*`) | 8.94 × 4.80 × 12.04 | Small craft; ~1/20th the length of the flagship. |
| `space/derelict.glb` | `Derelict` | Yes — 1 clip: `Idle` | 135 (all `Collision_*`) | 35.67 × 24.67 × 84.10 | **Almost entirely helpers:** 135 of 143 nodes are `Collision_*`; only 8 non-helper nodes, 6 with meshes (`Hull`, `Inside`, `Fittings`, `FieldRing`, `EntryHatch`, `Pylons`). Hide helpers or nearly everything renders as proxy boxes. No textures/images. Size between Good Errand and the flagship. |
| `space/beacon.glb` | `Beacon` | Yes — 1 clip: `Idle` | 5 (4 `Collision_*`, 1 `Trigger_01`) | 5.10 × 13.70 × 6.50 | Tall, narrow marker; Y is the long axis (~13.7), unlike the Z-long ships. |
| `space/satellite_a.glb` | `Satellite_A` | Yes — 1 clip: `Idle` | 5 (all `Collision_*`) | 7.83 × 7.66 × 7.35 | Roughly cubic, ~7–8 units on a side. No textures/images. |
| `effects/shield.glb` | `shield` | **No** | 0 | 119.40 × 36.22 × 268.54 | Ship-scale bubble, not a prop: larger than the flagship on every axis (compare 101.58 × 22.03 × 244.80), so it presumably envelops a ship. Only 2 meshes (`shield_Mesh`, `ShieldEdge`), no node transforms. |
| `equipment/fieldglass.glb` | `Fieldglass` | Yes — 1 clip: `Scan` | 2 (`Collision_Grip`, `Collision_Head`) | 0.114 × 0.215 × 0.154 | Hand-held scale: longest extent 0.22, ~55× smaller than Good Errand. |
| `equipment/longreach.glb` | `Longreach` | Yes — 1 clip: `Reload` | 4 (`Collision_Barrel`, `Collision_Body`, `Collision_Grips`, `Collision_PowerCell`) | 0.072 × 0.266 × 0.800 | Hand-held weapon scale: longest extent 0.80 (Z), ~15× smaller than Good Errand. |

All eight files use only the `KHR_materials_emissive_strength`
extension and none uses skins/bones.

## Loading plan (later milestone — not implemented yet)

1. Load the player ship with
   `asset_server.load(GltfAssetLabel::Scene(0).from_asset("common-resolve/common_resolve.glb"))`
   wrapped in `WorldAssetRoot`, replacing the octahedron ship marker in
   `main.rs`. Keep the procedural marker as the fallback when the asset
   fails to load (license, missing file, headless).
2. **Hide helper nodes on spawn.** All GLBs contain game-logic helper
   shapes that carry real meshes and would render as visible proxy boxes
   if shown: 70 in `common_resolve.glb`, 33 in `good_errand.glb`, 135 in
   `space/derelict.glb`, 5 each in `beacon.glb` and `satellite_a.glb`, 2
   in `fieldglass.glb`, 4 in `longreach.glb`, 0 in `shield.glb`. Hide any
   node whose name matches the viewer's rule from `viewer/load.js`:

   ```js
   HIDE = /^(Collision|Trigger)(_|$)|_Light_Unsafe/   // helper shapes for the game, not for the eye
   ```

   i.e. `Collision_*`, `Trigger_*`, and `*_Light_Unsafe` nodes. In Bevy,
   walk the spawned scene and set `Visibility::Hidden` on matching nodes
   (or skip spawning them if using `Gltf` sub-asset handles directly).
   `Collision_*` volumes are candidates for future physics colliders, not
   rendering. (`main.rs` already implements this for the ship via
   `is_helper_node` / `hide_ship_helper_nodes`; the counts above use its
   `contains("_Light_Unsafe")` form.)
3. Scale/orient check once rendered: all files have a single scene root
   and no `defaultScene` ambiguity beyond `scene: 0`; confirm each
   model's forward axis against the demo's thrust convention before
   spawning it (ships are Z-long; the Beacon is Y-tall). The shield is
   ship-scale and must be parented/scaled to the ship it protects, not
   spawned at prop scale.
4. Revisit only after the license status above is resolved — if terms
   forbid redistribution, the ship stays procedural and these files are
   deleted.
