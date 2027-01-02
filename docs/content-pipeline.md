# Content pipeline

This document distinguishes **working code** from **research/ADR designs**. Paths are relative to the repository root. There is not yet one unified content runtime: Rhai hot reload and local save/load are implemented; dialogue is a specification and economy has an unregistered pure core; terrain and planet-texture bakes exist as pure modules but are not connected to gameplay or rendering; networking has codecs and a server skeleton, not an end-to-end session.

## Ownership and boundaries

| Layer | Paths | Responsibility |
|---|---|---|
| Physics engine | `crates/stellar-physics/src/` | Authoritative f64 `PhysicsWorld`, bodies, contacts and attachments. No Bevy, assets or content formats. |
| Engine | `crates/stellar-engine/src/` | Game-agnostic snapshot envelope and `SnapshotSection` trait, Bevy rendering, docking and cutscene data types. It does not own demo content. |
| Reusable game-layer scripting | `crates/stellar-scripting/src/` | Rhai VM, `.rhai` asset loader, compiled registry, reload and binding helpers. This is game-layer infrastructure, not engine code or demo content. |
| Game/demo | `crates/stellar-demo/src/` | System and station definitions, script host, scene attachment, save adapter, HUD/input, and the terrain/texture/biome modules. |
| Content | `crates/stellar-demo/assets/` | Live Rhai scripts and glTF assets. The GLBs are local-testing fixtures with unresolved licensing, not a redistributable art pipeline (`docs/assets.md`). |
| Network infrastructure | `crates/stellar-net/`, `crates/stellar-server/` | Transport-free wire codec/quantization and a headless authoritative-server skeleton. Neither owns game content. |

The intended layering in ADR-0013 is: engine exposes VM-agnostic typed operations; `stellar-scripting` owns the VM/reload machinery; the game owns game-specific bindings and content.

## Status at a glance

| Content | Current state | Hot reload | Snapshot / network |
|---|---|---|---|
| Scenes/system | Procedural system plus one loaded ship glTF scene | No scene swap implemented | Body state saves; visuals are derived. No shared network system spec yet |
| Scripts | Working asset loader, validate-then-swap registry and demo thrust effect | Implemented for native `.rhai` assets | Live script state/ASTs are not in current saves or wire messages |
| Dialogue | Cutscene cue/timeline types only | No dialogue-pack loader or watcher | Proposed quest section/events only |
| Economy | Unregistered pure stock/price core plus research specification | None implemented or specified | No economy snapshot section or wire replication |
| Terrain | Pure heightfield generator and tests | None; profiles are currently Rust values | Planned content identity/regeneration; no terrain replication |
| Planet textures | Pure albedo/normal generators and tests | None | Planned profile/version regeneration; texture bytes are not replicated |

## 1. Scenes and system definitions

### Authoring and loading

- `crates/stellar-demo/src/system.rs` authors the pocket system as Rust data (`PLANETS`, fixed seed 42) and `build_pocket_system()` creates the authoritative `PhysicsWorld`.
- `crates/stellar-demo/src/station.rs` authors station/orbit/dock-port data; `station_visual.rs` builds its procedural visual.
- `crates/stellar-demo/assets/common-resolve/` contains the local-test GLBs. The demo asset root is set to `crates/stellar-demo/assets` in `main.rs`.
- `load_ship_model` loads `common-resolve/common_resolve.glb` through Bevy `AssetServer`. `attach_ship_model` selects `Gltf::scenes[0]`, waits for its `WorldAsset`, and attaches it with `WorldAssetRoot` below the ship's `BodyVisual`. Helper nodes are hidden; load failure leaves the procedural octahedron fallback.
- Other bodies use `BodyRenderPlugin` in `stellar-engine`: shared procedural meshes and palette `StandardMaterial`s reconcile from `PhysicsState`.

### Hot reload, snapshots and network

There is no demo scene hot-swap path: a changed glTF is not rebound by `attach_ship_model`, which stops after `Attached`. The explicit hot-reload path is for Rhai scripts, not scenes.

Local snapshots serialize authoritative body/world records, not mesh assets, `Transform`, `FrameOrigin`, camera or LOD state. Visuals are rebuilt from the restored world. The current demo save does not record a shared content-spec version/digest.

ADR-0013 proposes script-driven scene/spawn definitions, while ADR-0009/0016 propose a shared static `SystemSpec` and `content_digest`. Those are targets, not current bindings or protocol messages. The server skeleton currently builds its own minimal world rather than consuming `stellar-demo::system`.

**Ownership:** game Rust and glTF content author the demo scene; engine renders and persists generic state; future shared-spec/network code must carry content identity without making the engine depend on the demo.

## 2. Scripts

### Working flow

1. Author `crates/stellar-demo/assets/scripts/**/*.rhai`, with `// stellar-script api=1`. The asset-server path is `scripts/...`.
2. `ScriptingPlugin` loads the `scripts` folder. `ScriptLoader` (`asset.rs`) reads UTF-8 into `ScriptAsset`.
3. Native development file watching produces `Added`/`Modified`/`Removed` events. `poll_script_events` (`lib.rs`) coalesces them by frame and builds a candidate `ScriptRegistry`.
4. `registry.rs` checks the API header and compiles every changed script. If any update fails, the whole candidate is rejected and the previous registry remains live.
5. A successful candidate replaces `CompiledScripts`. The demo's `run_scripts` runs the changed registry in name order and logs runtime errors.
6. Current bindings mostly record into `ScriptStateInner`. The demo applies only the staged thrust multiplier in `step_physics`; markers are drained but not rendered, and the default plugin has no real `BodyLookup`.

**Current scheduling caveat:** registry polling and `run_scripts` run in Bevy `Update`, not in a fixed-step script schedule. The target in ADR-0013 and `docs/research/script-determinism.md` is fixed-step hooks, ordered deferred commands, sim-time/RNG only, and reload between substep drains.

### Snapshot and network boundary

Current F5/F9 and save slots include the engine payload and the demo's `ShipControl` (`"demo"` section), but not the compiled ASTs or live `ScriptStateInner`.

`crates/stellar-scripting/src/state.rs` contains a separate durable `"scripting"` snapshot codec for variables, quests, RNG, triggers and staged tuning. It is **not registered in `lib.rs` and is not used by demo saves**, so it is scaffolding rather than a working guarantee.

No script source, script-generation hash or script state is sent by `stellar-net`. The target is to record script-set hashes/content identity in save/replay metadata and reject or resynchronize mismatched peers; authoritative effects should travel as fixed-step inputs/events, not as a second simulation.

**Ownership:** content authors `.rhai`; `stellar-scripting` owns loading/compilation/reload; the demo owns bindings and applying effects; engine snapshot sections can persist game-owned durable state without knowing Rhai.

## 3. Dialogue

### Current and proposed flow

`crates/stellar-engine/src/cutscene.rs` provides JSON `Timeline` data and `DialogueCue { speaker, text_id, ... }`. The cue's text id is deliberately opaque to the engine. There is no dialogue-tree runner, quest manager or dialogue content pack in the crates.

`docs/research/dialogue-schema.md` specifies this target flow:

1. Author `content/dialogue/*.json`, plus `content/npcs.json`, `content/quests/*.json`, `content/factions.json` and `strings/*.json` at the proposed content root. These paths do not currently exist.
2. Discover files in sorted order, parse and validate structure, graph edges and cross-file references, then cache immutable trees in a registry.
3. In development, rebuild and validate the complete pack before an atomic registry swap. Existing sessions retain their old tree; production has no watcher.
4. A session resolves stable content ids against live hailable objects and sends ordered effects through the game quest manager. Text and presentation assets remain keys, not simulation state.
5. Persist durable flags/quest/reputation state in a proposed `"quests"` snapshot section; open sessions are transient. No dialogue wire event or network replication exists.

**Ownership:** engine supplies generic cue/event/data contracts; the game owns the dialogue/quest runtime and content pack; content authors JSON graphs, NPC/quest definitions and localization. ADR-0013 keeps dialogue guard/effect logic in game scripts rather than putting a VM in the engine.

## 4. Economy

`docs/research/economy.md` is the design specification. `crates/stellar-demo/src/economy.rs` now contains a pure `Economy`/`EconomyState` stock-and-price core with validation and deterministic ticks, but the module is not registered in `main.rs`; its own comment says its tests currently run standalone. Money, cargo, haulers, events and content loading are explicitly outside that core, and no economy asset directory exists.

The intended flow is:

1. Author `crates/stellar-demo/assets/economy/commodities.toml`, `markets.toml` and `economy.toml` (proposed, not present).
2. Demo-side `economy_content.rs` would load and validate the tables at startup and intern string ids. No hot-reload path is implemented or specified.
3. The pure core advances production/consumption and prices in fixed order. The research design places the full tick, including haulers and recorded events, in the engine while the demo owns docking, wallet/cargo UI and game events; that full runtime is not implemented.
4. A proposed `"economy"` `SnapshotSection` would store durable economy state and content version. There is no economy snapshot section, network message or replication path; only the proposed content digest can gate a shared economy version.

**Ownership:** content would author TOML; the current core is demo-side, while the research design assigns the generic tick to engine and loaders, markets, haulers and UI to the game.

## 5. Terrain and biomes

### Current code

`crates/stellar-demo/src/terrain.rs` is declared in `main.rs`, but production systems do not call it; its tests exercise the generator directly. `TerrainProfile` is currently authored in Rust. `generate(seed, profile)` performs integer-hash fBm and sequential droplet erosion into a 4096 m, 2 m-spaced `Heightfield`. `height_at` and `surface_normal` read that grid.

There is no terrain mesh builder, `SurfaceProbe` heightfield backend, content watcher or terrain snapshot section. `biomes.rs` likewise provides a pure classifier but is not connected to rendering or scanning.

### Target flow

ADR-0015 and `docs/research/terrain.md` define the target:

- Author versioned `TerrainProfile` content and a surface anchor.
- Bake once to the grid; mesh building, collision and biome queries all read that same grid.
- No hot reload is defined. A content/profile change requires validated regeneration, not a live mesh patch.
- Snapshots record content identity such as body id, terrain spec version and anchor/seed; grids, chunk meshes and LOD are regenerated rather than serialized.
- No terrain data is replicated by the current wire protocol. Future shared content identity must be sufficient for peers to regenerate the same derived content.

**Ownership:** the current bake is demo-side. ADR-0015 assigns height lookup/collision to `stellar-physics`, bake/render orchestration to engine/demo, and profiles/anchors to game content. Render LOD must never become collision authority.

## 6. Textures

### Current code

`crates/stellar-demo/src/textures.rs` is declared in `main.rs`, but only its tests call the generators. `derive_seed`, `generate_heights`, `generate_albedo` and `generate_normal_map` produce deterministic RGBA8 data from a seed and Rust `Palette`; no production texture cache or material upload uses them. `body_render.rs` still uses flat palette materials.

Two separate working texture paths should not be confused with that planet bake:

- `stellar-engine/src/render/starfield.rs` creates a procedural Bevy `Image` for the starfield.
- Bevy loads textures embedded in the local-test glTF ship scene.

There is no planet-texture hot reload, snapshot section or network transfer. The proposed `TextureSource` seam for licensed assets is also unimplemented; unlicensed external art must not become a release dependency.

### Target flow

`docs/research/textures.md` proposes versioned surface profiles, seed-deterministic albedo/normal bakes, lazy caching and palette fallback. Snapshots should carry only texture/profile identity; grids and GPU textures are regenerated and remain presentation-only. Peers likewise regenerate textures from shared content identity rather than receiving texture bytes as authoritative state.

**Ownership:** content supplies profiles and any properly licensed assets; the game currently owns the bake functions and profile selection; engine rendering owns meshes, materials and texture presentation. Terrain/texture spec versions must invalidate derived caches deterministically.

## Save and wire snapshots are different

### Implemented local save path

`stellar-engine/src/snapshot.rs` implements a version-1 JSON envelope containing authoritative engine state plus named game sections. Capture validates finite values and substep boundaries; writes are atomic; loading stages and validates before swapping.

`stellar-demo/src/save.rs` adds quicksave, manual slots, autosaves and thumbnails under `saves/`. Its only production game section is `ShipControl` as `"demo"`. Render state and derived caches are excluded.

### Implemented wire foundation — not an end-to-end network path

- `stellar-net/src/protocol.rs` implements protocol v1, postcard framing, reliable `SnapshotKeyframe`, datagram `SnapshotDelta`, inputs and events.
- `stellar-net/src/quantize.rs` converts position/velocity `BodyState` into focus-relative tiers. Decoded values are render-only and must never be written back to `PhysicsWorld`.
- `stellar-server` advances one authoritative world and records applied inputs for replay. Its `snapshot_json()` is raw `PhysicsWorld` JSON, **not** the ADR-0007 save envelope or a wire snapshot.
- There is no QUIC/WebTransport endpoint, client/session manager, shared demo system spec, or current `SystemSpec`/`SaveTransfer` flow. ADR-0009/0016 remain proposed for those pieces.

The target convergence is: validated content produces a content version/digest; static content is distributed once over a reliable channel; exact save/resync uses the versioned snapshot envelope; dynamic replication carries inputs/events and quantized body state; scripts, terrain, textures and other presentation/content remain derived or versioned rather than becoming hidden authoritative state.
