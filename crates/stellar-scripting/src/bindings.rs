//! Binding API v1: pure Rhai functions backed by a shared [`ScriptStateInner`].
//!
//! These bindings are intentionally *record-only* stubs. They append to
//! shared state instead of touching the world, so the whole API is
//! testable without a Bevy `App`. The demo (or game layer) drains
//! `ScriptState` each frame and applies real effects (thrust, markers,
//! log routing). See `docs/adr/0013-scripting-hot-reload.md`.
//!
//! Threading: Rhai requires every registered function to be `Send + Sync +
//! 'static`, so bindings capture `Arc<Mutex<ScriptStateInner>>` by clone.
//! The same `Arc` is stored in the [`ScriptState`] Bevy resource, so a
//! system and the script engine observe one state.

use std::sync::{Arc, Mutex};

use bevy::prelude::Resource;
use rhai::{Engine, EvalAltResult};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A marker spawn requested by a script via `spawn_marker(x, y, z)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpawnedMarker {
    /// Position in the sim frame, in metres.
    pub position: [f64; 3],
}

/// Mutable state written by script bindings. Guarded by a `Mutex` because
/// Rhai callbacks run outside the ECS borrow rules.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ScriptStateInner {
    /// Messages recorded by `log(msg)`, oldest first.
    pub logs: Vec<String>,
    /// Seconds since the game clock started, set by the game layer.
    pub time: f64,
    /// Last value passed to `set_thrust(scale)`; `1.0` by default.
    pub thrust_scale: f64,
    /// Marker spawns requested by `spawn_marker(x, y, z)`, oldest first.
    pub markers: Vec<SpawnedMarker>,
}

impl ScriptStateInner {
    /// Set the clock scripts read through `get_time()`.
    pub fn set_time(&mut self, time: f64) {
        self.time = time;
    }

    /// Lock the shared state, converting a poisoned mutex into an error
    /// instead of panicking. A poisoned lock means a previous binding
    /// panicked while holding it; treat the state as unusable rather than
    /// crashing the game loop.
    pub fn lock(state: &Arc<Mutex<Self>>) -> Result<std::sync::MutexGuard<'_, Self>, ScriptError> {
        state.lock().map_err(|_| ScriptError::StatePoisoned)
    }
}

/// Error surfaced when a binding cannot access shared script state.
#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("script state mutex is poisoned")]
    StatePoisoned,
}

/// Bevy resource wrapping the shared, binding-visible state.
///
/// Holds the same `Arc<Mutex<ScriptStateInner>>` that the engine's
/// bindings captured, so systems can drain or inspect what scripts did.
#[derive(Debug, Resource)]
pub struct ScriptState(pub Arc<Mutex<ScriptStateInner>>);

impl ScriptState {
    /// Create a fresh state and return `(resource, handle)` where the
    /// handle is what [`register_core_bindings`] captures.
    pub fn new() -> (Self, Arc<Mutex<ScriptStateInner>>) {
        let shared = Arc::new(Mutex::new(ScriptStateInner::default()));
        (Self(shared.clone()), shared)
    }

    /// Snapshot the current state, or `None` if the mutex is poisoned.
    pub fn snapshot(&self) -> Option<ScriptStateInner> {
        self.0.lock().ok().map(|guard| guard.clone())
    }

    /// Drain recorded log messages, returning them in order.
    pub fn drain_logs(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|mut g| std::mem::take(&mut g.logs))
            .unwrap_or_default()
    }

    /// Drain requested marker spawns, returning them in order.
    pub fn drain_markers(&self) -> Vec<SpawnedMarker> {
        self.0
            .lock()
            .map(|mut g| std::mem::take(&mut g.markers))
            .unwrap_or_default()
    }

    /// Set the clock scripts read through `get_time()`.
    pub fn set_time(&self, time: f64) {
        if let Ok(mut guard) = self.0.lock() {
            guard.set_time(time);
        }
    }
}

/// Register the v1 core bindings on `engine`, writing into `state`.
///
/// Bindings:
/// * `log(msg)` — record `msg` in `state.logs`.
/// * `get_time()` / `sim_time()` — simulation seconds, set by the game
///   layer (never wall clock; ADR-0013 D4/D5).
/// * `set_thrust(scale)` — record the requested thrust multiplier.
/// * `spawn_marker(x, y, z)` — record a marker spawn request.
///
/// Registering the same binding twice (e.g. calling this on an engine
/// that already has it) replaces the previous registration in Rhai.
pub fn register_core_bindings(engine: &mut Engine, state: &Arc<Mutex<ScriptStateInner>>) {
    let log_state = state.clone();
    engine.register_fn("log", move |msg: String| {
        if let Ok(mut guard) = log_state.lock() {
            guard.logs.push(msg);
        }
    });

    let time_state = state.clone();
    engine.register_fn("get_time", move || -> f64 {
        time_state.lock().map(|g| g.time).unwrap_or(0.0)
    });
    // ADR-0013 D4: `sim_time()` is the canonical name; `get_time()` is
    // the v1 alias. Both read simulation time set by the game layer via
    // `ScriptState::set_time` — never the wall clock.
    let sim_time_state = state.clone();
    engine.register_fn("sim_time", move || -> f64 {
        sim_time_state.lock().map(|g| g.time).unwrap_or(0.0)
    });

    let thrust_state = state.clone();
    engine.register_fn("set_thrust", move |scale: f64| {
        if let Ok(mut guard) = thrust_state.lock() {
            guard.thrust_scale = scale;
        }
    });

    let marker_state = state.clone();
    engine.register_fn("spawn_marker", move |x: f64, y: f64, z: f64| {
        if let Ok(mut guard) = marker_state.lock() {
            guard.markers.push(SpawnedMarker {
                position: [x, y, z],
            });
        }
    });
}

/// Build a locked-down engine with the core bindings registered.
///
/// Safety posture (Rhai 1.x has no `set_safe_mode`; safety is structural):
/// * No module resolver is installed, so `import` cannot read files.
/// * No filesystem/network functions are registered.
/// * Operation, call-level, and collection-size limits bound runaway
///   scripts so a bad reload degrades to a rejected run, not a hang.
pub fn new_engine(state: &Arc<Mutex<ScriptStateInner>>) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(1_000_000)
        .set_max_call_levels(64)
        .set_max_string_size(1 << 16)
        .set_max_array_size(1 << 16)
        .set_max_map_size(1 << 16)
        .set_strict_variables(true);
    register_core_bindings(&mut engine, state);
    engine
}

/// Convenience for tests and tooling: engine bound to a fresh state.
pub fn new_test_engine() -> (Engine, Arc<Mutex<ScriptStateInner>>) {
    let shared = Arc::new(Mutex::new(ScriptStateInner::default()));
    (new_engine(&shared), shared)
}

/// Convert a Rhai runtime error into a readable message for logging.
pub fn runtime_error_message(err: Box<EvalAltResult>) -> String {
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_are_callable_from_script() {
        let (engine, state) = new_test_engine();
        state.lock().unwrap().set_time(42.5);

        engine
            .run(
                r#"
                log("hello from rhai");
                let t = get_time();
                if t != 42.5 { throw "unexpected time"; }
                set_thrust(2.5);
                spawn_marker(1.0, 2.0, 3.0);
                spawn_marker(-4.0, 0.5, 7.25);
                "#,
            )
            .expect("script should run");

        let guard = state.lock().unwrap();
        assert_eq!(guard.logs, vec!["hello from rhai".to_string()]);
        assert_eq!(guard.thrust_scale, 2.5);
        assert_eq!(
            guard.markers,
            vec![
                SpawnedMarker {
                    position: [1.0, 2.0, 3.0]
                },
                SpawnedMarker {
                    position: [-4.0, 0.5, 7.25]
                },
            ]
        );
    }

    #[test]
    fn get_time_reflects_state() {
        let (engine, state) = new_test_engine();
        let before: f64 = engine.eval("get_time()").unwrap();
        assert_eq!(before, 0.0);
        state.lock().unwrap().set_time(7.25);
        let after: f64 = engine.eval("get_time()").unwrap();
        assert_eq!(after, 7.25);
    }

    #[test]
    fn engine_has_no_filesystem_access() {
        let (engine, _) = new_test_engine();
        // No module resolver is installed, so `import` must fail rather
        // than read a file from disk.
        let result = engine.run("import \"hello\" as hello;");
        assert!(
            result.is_err(),
            "import must fail without a module resolver"
        );
        // And there is no `read_file`-style builtin to abuse.
        assert!(engine.eval::<()>("read_file(\"x\")").is_err());
    }

    #[test]
    fn undefined_function_is_an_error_not_a_panic() {
        let (engine, _) = new_test_engine();
        assert!(engine.run("no_such_function(1);").is_err());
    }

    #[test]
    fn script_state_resource_drains_bindings() {
        let (resource, shared) = ScriptState::new();
        let engine = new_engine(&shared);
        engine
            .run("log(\"a\"); log(\"b\"); spawn_marker(9.0, 8.0, 7.0);")
            .unwrap();
        assert_eq!(
            resource.drain_logs(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(resource.drain_logs(), Vec::<String>::new());
        assert_eq!(
            resource.drain_markers(),
            vec![SpawnedMarker {
                position: [9.0, 8.0, 7.0]
            }]
        );
    }
}
