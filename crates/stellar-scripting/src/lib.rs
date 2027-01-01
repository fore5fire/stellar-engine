//! Game-side Rhai scripting with hot reload for the Stellar engine.
//!
//! Design (see `docs/adr/0013-scripting-hot-reload.md`; the prompt's
//! scaffold design was followed where the ADR was still being written,
//! and the crate was then aligned to the ADR — deviations noted below):
//!
//! * [`ScriptingPlugin`] registers a [`ScriptEngine`] resource wrapping a
//!   locked-down `rhai::Engine`, a [`ScriptState`] resource, and a
//!   [`CompiledScripts`] registry.
//! * `.rhai` files under the `scripts/` asset directory are loaded as
//!   [`ScriptAsset`]s through a custom [`AssetLoader`] (Bevy 0.20.1 has
//!   no built-in plain-text asset). Bevy's file watcher (`file_watcher`
//!   feature) reloads them on disk edits; `Added`/`Modified` asset
//!   events feed the registry.
//! * Reloads are validate-then-swap: all changed scripts are compiled
//!   into a candidate registry, which replaces the live one only if
//!   every script parses. A bad edit is logged and the previous version
//!   keeps running — scripting never crashes the game.
//! * The v1 binding API (`log`, `get_time`/`sim_time`, `set_thrust`,
//!   `spawn_marker`) is record-only and lives in [`bindings`]; the game
//!   layer drains [`ScriptState`] and applies real effects.
//!
//! Deviations from the original brief:
//! * Rhai 1.x removed `Engine::set_safe_mode`. Safety is structural
//!   instead: no module resolver is installed (so `import` cannot read
//!   files), no filesystem functions are registered, and operation /
//!   call-level / collection limits bound runaway scripts.
//! * Bevy 0.20.1 has no `Text` asset type, so [`ScriptAsset`] + a custom
//!   loader replace "scripts as `Text` assets".
//! * ADR-0013 D3 also calls for a per-frame coalescing queue with
//!   content-hash dedupe, generation counters, and a `ScriptReloaded`
//!   message at the fixed-step boundary. This scaffold coalesces by
//!   frame (all events in one `Update` compile into one candidate) but
//!   defers dedupe/generation/event plumbing until the demo wires the
//!   fixed-step schedule. The validate-then-swap core is in place.

pub mod asset;
pub mod bindings;
pub mod registry;

pub use asset::{ScriptAsset, ScriptLoader};
pub use bindings::{
    ScriptState, ScriptStateInner, SpawnedMarker, new_engine, register_core_bindings,
};
pub use registry::{CompiledScripts, ScriptCompileError, ScriptRegistry};

use bevy::asset::{AssetEvent, AssetPlugin, Assets, LoadedFolder};
use bevy::prelude::*;
use rhai::Engine;

/// Asset-folder (relative to the `AssetPlugin` root) watched for scripts.
pub const SCRIPTS_FOLDER: &str = "scripts";

/// Resource wrapping the locked-down Rhai engine used for all scripts.
#[derive(Resource)]
pub struct ScriptEngine {
    pub engine: Engine,
}

/// Keeps the `LoadedFolder` handle alive so the `scripts/` folder (and
/// its assets) stay loaded for the lifetime of the app.
#[derive(Resource)]
pub struct ScriptFolderHandle(pub Handle<LoadedFolder>);

/// Plugin that wires up hot-reloaded Rhai scripting.
///
/// Adds an [`AssetPlugin`] with file watching enabled if the host app
/// has not added one (host apps with their own `AssetPlugin` keep their
/// configuration; the `file_watcher` feature still enables watching).
pub struct ScriptingPlugin;

impl Plugin for ScriptingPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AssetPlugin>() {
            app.add_plugins(AssetPlugin {
                watch_for_changes_override: Some(true),
                ..default()
            });
        }
        app.init_asset::<ScriptAsset>()
            .register_asset_loader(ScriptLoader);

        let (state, shared) = ScriptState::new();
        app.insert_resource(state)
            .insert_resource(ScriptEngine {
                engine: new_engine(&shared),
            })
            .insert_resource(CompiledScripts::default())
            .add_systems(Startup, load_script_folder)
            .add_systems(Update, poll_script_events);
    }
}

/// Initial load of the whole `scripts/` folder. Subsequent edits arrive
/// as `AssetEvent`s and are handled by [`poll_script_events`].
fn load_script_folder(mut commands: Commands, server: Res<AssetServer>) {
    let handle = server.load_folder(SCRIPTS_FOLDER);
    info!("stellar-scripting: watching `{SCRIPTS_FOLDER}/` for .rhai scripts");
    commands.insert_resource(ScriptFolderHandle(handle));
}

/// Feed `Added`/`Modified` script assets into the compiled registry.
///
/// All changes seen in one frame are compiled into a single candidate
/// registry; the live registry is swapped only if every change parses.
/// Parse failures are logged and the previous registry is kept.
fn poll_script_events(
    mut commands: Commands,
    mut reader: MessageReader<AssetEvent<ScriptAsset>>,
    assets: Res<Assets<ScriptAsset>>,
    server: Res<AssetServer>,
    engine: Res<ScriptEngine>,
    compiled: Res<CompiledScripts>,
) {
    let mut updates: Vec<(String, String)> = Vec::new();
    let mut removals: Vec<String> = Vec::new();

    for event in reader.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                if let (Some(path), Some(asset)) = (server.get_path(*id), assets.get(*id)) {
                    updates.push((
                        path.path().to_string_lossy().into_owned(),
                        asset.source.clone(),
                    ));
                }
            }
            AssetEvent::Removed { id } => {
                if let Some(path) = server.get_path(*id) {
                    removals.push(path.path().to_string_lossy().into_owned());
                }
            }
            _ => {}
        }
    }
    if updates.is_empty() && removals.is_empty() {
        return;
    }

    let mut candidate = compiled.0.clone();
    if !removals.is_empty() {
        for name in &removals {
            candidate.remove(name);
        }
    }
    if !updates.is_empty() {
        match candidate.try_reload_all(&engine.engine, &updates) {
            Ok(next) => {
                candidate = next;
            }
            Err(err) => {
                // Keep the previous registry wholesale: a partially
                // reloaded set would be worse than a stale one.
                warn!("stellar-scripting: rejecting script reload: {err}");
                return;
            }
        }
    }
    commands.insert_resource(CompiledScripts(candidate));
}

// Note: no system advances the script clock. Per ADR-0013 D4/D5,
// `get_time()`/`sim_time()` report *simulation* time only, so the
// game layer sets it from the fixed-step clock via
// `ScriptState::set_time` — a wall-clock system here would violate
// determinism.
