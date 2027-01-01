//! Binding API v1: pure Rhai functions backed by a shared [`ScriptStateInner`].
//!
//! These bindings are intentionally *record-only* stubs. They append to
//! shared state instead of touching the world, so the whole API is
//! testable without a Bevy `App`. The demo (or game layer) drains
//! [`ScriptState`] each frame and applies real effects (thrust, markers,
//! log routing). See `docs/adr/0013-scripting-hot-reload.md` and
//! `docs/research/script-bindings.md`.
//!
//! ## DEFER / STAGED semantics
//!
//! No binding applies a physics effect immediately (ADR-0013 D5,
//! `script-bindings.md` §2):
//!
//! * **STAGED** tuning setters (`set_thrust_scale`, `set_boost_multiplier`,
//!   `set_damping`, and the legacy `set_thrust` alias) validate their
//!   argument, update the staged field in [`ScriptStateInner`] (the
//!   latest pending value, last write wins), and append a
//!   [`DeferredCommand`] to the ordered `deferred` queue. The host is
//!   expected to drain the queue (`ScriptState::drain_deferred`) and
//!   apply the commands at the next fixed-substep boundary — never
//!   mid-integration, never from `Update`. The staged fields exist so a
//!   host that only reads state sees the pending value; the queue
//!   preserves emission order for replay/lockstep.
//! * **READ** bindings (`get_time`, `get_body`, `objective`,
//!   `last_error`, `script_random`) read only state the host wrote or
//!   advance the deterministic RNG word. `get_time` returns sim time
//!   written by the host; it never reads a wall clock.
//! * **Event registrations** (`on_contact`, `on_dock`,
//!   `on_enter_radius`) only record the handler into
//!   [`ScriptStateInner`]; they never fire it. Dispatch is host work,
//!   done after a substep commits.
//! * **Presentation** bindings (`hud_message`, `set_objective`) record
//!   into the HUD queues; they never feed physics.
//!
//! Threading: Rhai requires every registered function to be `Send + Sync +
//! 'static`, so bindings capture `Arc<Mutex<ScriptStateInner>>` by clone.
//! The same `Arc` is stored in the [`ScriptState`] Bevy resource, so a
//! system and the script engine observe one state.

use std::sync::{Arc, Mutex, MutexGuard};

use bevy::prelude::Resource;
use rhai::{Dynamic, Engine, EvalAltResult, FnPtr, Map};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default RNG seed used when the host has not called
/// [`ScriptStateInner::set_rng_seed`]. Fixed so two fresh runs with no
/// explicit seeding still produce identical `script_random()` sequences.
pub const DEFAULT_RNG_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// A marker spawn requested by a script via `spawn_marker(x, y, z)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpawnedMarker {
    /// Position in the sim frame, in metres.
    pub position: [f64; 3],
}

/// A HUD message requested by a script via `hud_message(msg[, duration])`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudMessage {
    /// Message text.
    pub text: String,
    /// Display duration in seconds (presentation only; never physics).
    pub duration: f64,
}

/// A flight-tuning mutation staged by a script setter.
///
/// Commands are appended to [`ScriptStateInner::deferred`] in emission
/// order and drained by the host at a substep boundary. They are never
/// applied by the binding itself.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum DeferredCommand {
    /// `set_thrust_scale(f)` / `set_thrust(f)`: multiplier on base thrust.
    SetThrustScale(f64),
    /// `set_boost_multiplier(f)`: multiplier while boosting.
    SetBoostMultiplier(f64),
    /// `set_damping(f)`: linear damping coefficient, 1/s.
    SetDamping(f64),
}

/// A proximity trigger recorded by `on_enter_radius(...)`.
///
/// Recorded only — the binding does not evaluate distances or fire the
/// handler. The host resolves `body_name` / `body_id` against the world
/// and dispatches `handler` (a script function name, or the `fn_name()`
/// of a registered closure) at a substep boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiusTrigger {
    /// Body identified by name, if the registration used a name.
    pub body_name: Option<String>,
    /// Body identified by numeric id, if the registration used an id.
    pub body_id: Option<i64>,
    /// Trigger radius in metres.
    pub distance: f64,
    /// Handler: a script function name, or a closure's `fn_name()`.
    pub handler: String,
}

/// Body snapshot handed to [`BodyLookup`] results and exposed to scripts
/// as a Rhai map by `get_body(name)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BodyInfo {
    /// Stable numeric body id.
    pub id: i64,
    /// Body name.
    pub name: String,
    /// Kind string (e.g. `"planet"`, `"ship"`; see `script-bindings.md` §1).
    pub kind: String,
    /// Mass in kg.
    pub mass: f64,
    /// Collision radius in metres.
    pub radius: f64,
    /// Barycentric position in metres.
    pub position: [f64; 3],
    /// Velocity in m/s.
    pub velocity: [f64; 3],
}

/// Host-provided lookup for `get_body(name)`.
///
/// Returns `Some(BodyInfo)` for a known body and `None` for an unknown
/// name (the binding then returns `()`). The demo wires this to its real
/// physics state; without a lookup, `get_body` always returns `()`.
pub type BodyLookup = Arc<dyn Fn(&str) -> Option<BodyInfo> + Send + Sync>;

/// Mutable state written by script bindings. Guarded by a `Mutex` because
/// Rhai callbacks run outside the ECS borrow rules.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptStateInner {
    /// Messages recorded by `log(msg)`, oldest first.
    pub logs: Vec<String>,
    /// Sim time in seconds, set by the game layer (never a wall clock).
    pub time: f64,
    /// Staged (pending) thrust multiplier; `1.0` by default.
    pub thrust_scale: f64,
    /// Staged (pending) boost multiplier; `4.0` by default.
    pub boost_multiplier: f64,
    /// Staged (pending) linear damping coefficient, 1/s; `0.0` by default.
    pub damping: f64,
    /// Ordered DEFER queue of staged mutations, oldest first.
    pub deferred: Vec<DeferredCommand>,
    /// Marker spawns requested by `spawn_marker(x, y, z)`, oldest first.
    pub markers: Vec<SpawnedMarker>,
    /// HUD messages requested by `hud_message(...)`, oldest first.
    pub hud_messages: Vec<HudMessage>,
    /// Current objective text set by `set_objective(msg)`; empty = none.
    pub objective: String,
    /// Deterministic RNG state word advanced by `script_random()`.
    pub rng_state: u64,
    /// Last binding rejection reason, cleared by the next successful call.
    pub last_error: String,
    /// Last `on_contact(name)` handler registered (last wins); `None` if none.
    pub contact_handler: Option<String>,
    /// Last `on_dock(name)` handler registered (last wins); `None` if none.
    pub dock_handler: Option<String>,
    /// Proximity triggers recorded by `on_enter_radius(...)`, in order.
    pub radius_triggers: Vec<RadiusTrigger>,
}

impl Default for ScriptStateInner {
    fn default() -> Self {
        Self {
            logs: Vec::new(),
            time: 0.0,
            thrust_scale: 1.0,
            boost_multiplier: 4.0,
            damping: 0.0,
            deferred: Vec::new(),
            markers: Vec::new(),
            hud_messages: Vec::new(),
            objective: String::new(),
            rng_state: DEFAULT_RNG_SEED,
            last_error: String::new(),
            contact_handler: None,
            dock_handler: None,
            radius_triggers: Vec::new(),
        }
    }
}

impl ScriptStateInner {
    /// Set the sim clock scripts read through `get_time()`.
    pub fn set_time(&mut self, time: f64) {
        self.time = time;
    }

    /// Seed the deterministic RNG word used by `script_random()`.
    ///
    /// Two runs seeded identically produce identical `script_random()`
    /// sequences; reseeding restarts the sequence.
    pub fn set_rng_seed(&mut self, seed: u64) {
        self.rng_state = seed;
    }

    /// Advance the RNG word and return a float in `[0.0, 1.0)`.
    ///
    /// xorshift64* — deterministic, platform-independent, and free of
    /// any OS/wall-clock entropy. A zero state is reseeded to the
    /// default so the sequence never sticks at zero.
    pub fn next_random(&mut self) -> f64 {
        let mut x = self.rng_state;
        if x == 0 {
            x = DEFAULT_RNG_SEED;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((v >> 11) as f64) / 9_007_199_254_740_992.0
    }

    /// Lock the shared state, converting a poisoned mutex into an error
    /// instead of panicking. A poisoned lock means a previous binding
    /// panicked while holding it; treat the state as unusable rather than
    /// crashing the game loop.
    pub fn lock(state: &Arc<Mutex<Self>>) -> Result<MutexGuard<'_, Self>, ScriptError> {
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

    /// Drain the DEFER queue of staged mutations, returning them in
    /// emission order. The host applies these at a substep boundary.
    pub fn drain_deferred(&self) -> Vec<DeferredCommand> {
        self.0
            .lock()
            .map(|mut g| std::mem::take(&mut g.deferred))
            .unwrap_or_default()
    }

    /// Drain recorded HUD messages, returning them in order.
    pub fn drain_hud_messages(&self) -> Vec<HudMessage> {
        self.0
            .lock()
            .map(|mut g| std::mem::take(&mut g.hud_messages))
            .unwrap_or_default()
    }

    /// Set the sim clock scripts read through `get_time()`.
    pub fn set_time(&self, time: f64) {
        if let Ok(mut guard) = self.0.lock() {
            guard.set_time(time);
        }
    }

    /// Seed the deterministic RNG word used by `script_random()`.
    pub fn set_rng_seed(&self, seed: u64) {
        if let Ok(mut guard) = self.0.lock() {
            guard.set_rng_seed(seed);
        }
    }
}

/// Register the v1 core bindings on `engine`, writing into `state`.
///
/// This is the no-lookup variant: `get_body` always returns `()` until
/// [`register_core_bindings_with_lookup`] is used. `lib.rs` (which owns
/// [`ScriptingPlugin`]) still builds the engine through this path, so
/// wiring a real `BodyLookup` in the demo is outstanding work.
///
/// Bindings:
/// * `log(msg)` — record `msg` in `state.logs`.
/// * `script_random() -> float` — deterministic value in `[0.0, 1.0)`
///   from the RNG word in `state`.
/// * `set_thrust_scale(f)`, `set_boost_multiplier(f)`, `set_damping(f)`
///   — validate, stage into `state`, and enqueue a [`DeferredCommand`];
///   never applied immediately.
/// * `get_time() -> float` — sim time from `state`, never wall clock.
/// * `hud_message(msg[, duration])`, `set_objective(msg)` — record HUD
///   presentation requests.
/// * `get_body(name) -> Map | ()` — body snapshot via the lookup
///   closure, or `()` when unknown / no lookup installed.
/// * `on_contact(name)`, `on_dock(name)` — record a handler name.
/// * `on_enter_radius(body, dist, handler)` — record a proximity
///   trigger (handler by name or closure; body by name or numeric id).
/// * `spawn_marker(x, y, z)` — record a marker spawn request.
/// * `objective()`, `last_error()` — readbacks.
///
/// Registering the same binding twice replaces the previous registration.
pub fn register_core_bindings(engine: &mut Engine, state: &Arc<Mutex<ScriptStateInner>>) {
    register_core_bindings_with_lookup(engine, state, None);
}

/// Like [`register_core_bindings`], but `get_body(name)` consults
/// `lookup` so the host can expose its real physics state.
pub fn register_core_bindings_with_lookup(
    engine: &mut Engine,
    state: &Arc<Mutex<ScriptStateInner>>,
    lookup: Option<BodyLookup>,
) {
    let log_state = state.clone();
    engine.register_fn("log", move |msg: String| {
        if let Ok(mut guard) = log_state.lock() {
            guard.last_error.clear();
            guard.logs.push(msg);
        }
    });

    let random_state = state.clone();
    engine.register_fn("script_random", move || -> f64 {
        random_state
            .lock()
            .map(|mut g| g.next_random())
            .unwrap_or(0.0)
    });

    // STAGED setters: validate, update the staged field, and enqueue a
    // DeferredCommand. Invalid values stage nothing and set last_error.
    let thrust_state = state.clone();
    engine.register_fn("set_thrust_scale", move |scale: f64| {
        stage_thrust_scale(&thrust_state, scale)
    });
    let thrust_alias_state = state.clone();
    engine.register_fn("set_thrust", move |scale: f64| {
        stage_thrust_scale(&thrust_alias_state, scale)
    });

    let boost_state = state.clone();
    engine.register_fn("set_boost_multiplier", move |factor: f64| {
        if let Ok(mut guard) = boost_state.lock() {
            if factor.is_finite() && factor >= 1.0 {
                guard.last_error.clear();
                guard.boost_multiplier = factor;
                guard
                    .deferred
                    .push(DeferredCommand::SetBoostMultiplier(factor));
                true
            } else {
                guard.last_error = format!("set_boost_multiplier: invalid value {factor}");
                false
            }
        } else {
            false
        }
    });

    let damping_state = state.clone();
    engine.register_fn("set_damping", move |k: f64| {
        if let Ok(mut guard) = damping_state.lock() {
            if k.is_finite() && k >= 0.0 {
                guard.last_error.clear();
                guard.damping = k;
                guard.deferred.push(DeferredCommand::SetDamping(k));
                true
            } else {
                guard.last_error = format!("set_damping: invalid value {k}");
                false
            }
        } else {
            false
        }
    });

    let time_state = state.clone();
    engine.register_fn("get_time", move || -> f64 {
        time_state.lock().map(|g| g.time).unwrap_or(0.0)
    });

    let hud_state = state.clone();
    engine.register_fn("hud_message", move |msg: String| {
        if let Ok(mut guard) = hud_state.lock() {
            guard.last_error.clear();
            guard.hud_messages.push(HudMessage {
                text: msg,
                duration: 5.0,
            });
            true
        } else {
            false
        }
    });
    let hud_dur_state = state.clone();
    engine.register_fn("hud_message", move |msg: String, duration: f64| {
        if let Ok(mut guard) = hud_dur_state.lock() {
            if duration.is_finite() && duration > 0.0 {
                guard.last_error.clear();
                guard.hud_messages.push(HudMessage {
                    text: msg,
                    duration,
                });
                true
            } else {
                guard.last_error = format!("hud_message: invalid duration {duration}");
                false
            }
        } else {
            false
        }
    });

    let objective_state = state.clone();
    engine.register_fn("set_objective", move |msg: String| {
        if let Ok(mut guard) = objective_state.lock() {
            guard.last_error.clear();
            guard.objective = msg;
            true
        } else {
            false
        }
    });
    let objective_get_state = state.clone();
    engine.register_fn("objective", move || -> String {
        objective_get_state
            .lock()
            .map(|g| g.objective.clone())
            .unwrap_or_default()
    });

    let error_state = state.clone();
    engine.register_fn("last_error", move || -> String {
        error_state
            .lock()
            .map(|g| g.last_error.clone())
            .unwrap_or_default()
    });

    let lookup: Arc<Option<BodyLookup>> = Arc::new(lookup);
    let body_lookup = lookup.clone();
    engine.register_fn("get_body", move |name: String| -> Dynamic {
        let Some(lookup) = body_lookup.as_ref().as_ref() else {
            return Dynamic::UNIT;
        };
        let Some(info) = lookup(&name) else {
            return Dynamic::UNIT;
        };
        let mut map = Map::new();
        map.insert("id".into(), Dynamic::from(info.id));
        map.insert("name".into(), Dynamic::from(info.name));
        map.insert("kind".into(), Dynamic::from(info.kind));
        map.insert("mass".into(), Dynamic::from(info.mass));
        map.insert("radius".into(), Dynamic::from(info.radius));
        map.insert(
            "position".into(),
            Dynamic::from_array(vec![
                Dynamic::from(info.position[0]),
                Dynamic::from(info.position[1]),
                Dynamic::from(info.position[2]),
            ]),
        );
        map.insert(
            "velocity".into(),
            Dynamic::from_array(vec![
                Dynamic::from(info.velocity[0]),
                Dynamic::from(info.velocity[1]),
                Dynamic::from(info.velocity[2]),
            ]),
        );
        Dynamic::from(map)
    });

    // Event registrations: record only, never fire.
    let contact_state = state.clone();
    engine.register_fn("on_contact", move |name: String| {
        if let Ok(mut guard) = contact_state.lock() {
            guard.last_error.clear();
            guard.contact_handler = Some(name);
        }
    });
    let contact_fn_state = state.clone();
    engine.register_fn("on_contact", move |handler: FnPtr| {
        if let Ok(mut guard) = contact_fn_state.lock() {
            guard.last_error.clear();
            guard.contact_handler = Some(handler.fn_name().to_string());
        }
    });
    let dock_state = state.clone();
    engine.register_fn("on_dock", move |name: String| {
        if let Ok(mut guard) = dock_state.lock() {
            guard.last_error.clear();
            guard.dock_handler = Some(name);
        }
    });
    let dock_fn_state = state.clone();
    engine.register_fn("on_dock", move |handler: FnPtr| {
        if let Ok(mut guard) = dock_fn_state.lock() {
            guard.last_error.clear();
            guard.dock_handler = Some(handler.fn_name().to_string());
        }
    });

    let radius_name_state = state.clone();
    engine.register_fn(
        "on_enter_radius",
        move |body: String, distance: f64, handler: String| {
            record_radius_trigger(&radius_name_state, None, Some(body), distance, handler)
        },
    );
    let radius_name_fn_state = state.clone();
    engine.register_fn(
        "on_enter_radius",
        move |body: String, distance: f64, handler: FnPtr| {
            record_radius_trigger(
                &radius_name_fn_state,
                None,
                Some(body),
                distance,
                handler.fn_name().to_string(),
            )
        },
    );
    let radius_id_state = state.clone();
    engine.register_fn(
        "on_enter_radius",
        move |body: i64, distance: f64, handler: String| {
            record_radius_trigger(&radius_id_state, Some(body), None, distance, handler)
        },
    );
    let radius_id_fn_state = state.clone();
    engine.register_fn(
        "on_enter_radius",
        move |body: i64, distance: f64, handler: FnPtr| {
            record_radius_trigger(
                &radius_id_fn_state,
                Some(body),
                None,
                distance,
                handler.fn_name().to_string(),
            )
        },
    );

    let marker_state = state.clone();
    engine.register_fn("spawn_marker", move |x: f64, y: f64, z: f64| {
        if let Ok(mut guard) = marker_state.lock() {
            guard.last_error.clear();
            guard.markers.push(SpawnedMarker {
                position: [x, y, z],
            });
        }
    });
}

/// Shared validation/staging for `set_thrust_scale` and its legacy alias
/// `set_thrust`. Returns `false` and stages nothing on invalid input.
fn stage_thrust_scale(state: &Arc<Mutex<ScriptStateInner>>, scale: f64) -> bool {
    if let Ok(mut guard) = state.lock() {
        if scale.is_finite() && scale >= 0.0 {
            guard.last_error.clear();
            guard.thrust_scale = scale;
            guard.deferred.push(DeferredCommand::SetThrustScale(scale));
            true
        } else {
            guard.last_error = format!("set_thrust_scale: invalid value {scale}");
            false
        }
    } else {
        false
    }
}

/// Append a [`RadiusTrigger`] and return its 1-based handle (position in
/// the recorded list). Invalid distances record nothing and return `0`.
fn record_radius_trigger(
    state: &Arc<Mutex<ScriptStateInner>>,
    body_id: Option<i64>,
    body_name: Option<String>,
    distance: f64,
    handler: String,
) -> i64 {
    if let Ok(mut guard) = state.lock() {
        if distance.is_finite() && distance >= 0.0 {
            guard.last_error.clear();
            guard.radius_triggers.push(RadiusTrigger {
                body_name,
                body_id,
                distance,
                handler,
            });
            guard.radius_triggers.len() as i64
        } else {
            guard.last_error = format!("on_enter_radius: invalid distance {distance}");
            0
        }
    } else {
        0
    }
}

/// Build a locked-down engine with the core bindings registered.
///
/// Safety posture (Rhai 1.x has no `set_safe_mode`; safety is structural):
/// * No module resolver is installed, so `import` cannot read files.
/// * No filesystem/network functions are registered.
/// * Operation, call-level, and collection-size limits bound runaway
///   scripts so a bad reload degrades to a rejected run, not a hang.
pub fn new_engine(state: &Arc<Mutex<ScriptStateInner>>) -> Engine {
    new_engine_with_lookup(state, None)
}

/// Like [`new_engine`], but `get_body(name)` consults `lookup`.
pub fn new_engine_with_lookup(
    state: &Arc<Mutex<ScriptStateInner>>,
    lookup: Option<BodyLookup>,
) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(1_000_000)
        .set_max_call_levels(64)
        .set_max_string_size(1 << 16)
        .set_max_array_size(1 << 16)
        .set_max_map_size(1 << 16)
        .set_strict_variables(true);
    register_core_bindings_with_lookup(&mut engine, state, lookup);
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
    fn staged_bindings_record_into_deferred_queue() {
        let (engine, state) = new_test_engine();

        let ok: bool = engine
            .eval(
                r#"
                let a = set_thrust_scale(1.25);
                let b = set_boost_multiplier(2.0);
                let c = set_damping(0.01);
                a && b && c
                "#,
            )
            .unwrap();
        assert!(ok, "valid staged setters must return true");

        let guard = state.lock().unwrap();
        assert_eq!(guard.thrust_scale, 1.25);
        assert_eq!(guard.boost_multiplier, 2.0);
        assert_eq!(guard.damping, 0.01);
        assert_eq!(
            guard.deferred,
            vec![
                DeferredCommand::SetThrustScale(1.25),
                DeferredCommand::SetBoostMultiplier(2.0),
                DeferredCommand::SetDamping(0.01),
            ],
            "queue preserves emission order"
        );
        drop(guard);

        // The queue stays pending until the host drains it at a
        // substep boundary (drain API exercised in the next test).
        assert_eq!(state.lock().unwrap().deferred.len(), 3);
    }

    #[test]
    fn drain_deferred_returns_queue_in_order_and_clears() {
        let (resource, shared) = ScriptState::new();
        let engine = new_engine(&shared);
        engine
            .run("set_thrust_scale(1.5); set_damping(0.02);")
            .unwrap();
        assert_eq!(
            resource.drain_deferred(),
            vec![
                DeferredCommand::SetThrustScale(1.5),
                DeferredCommand::SetDamping(0.02),
            ]
        );
        assert!(resource.drain_deferred().is_empty());
    }

    #[test]
    fn invalid_staged_values_rejected_and_stage_nothing() {
        let (engine, state) = new_test_engine();
        // Rhai arrays evaluate to `Vec<Dynamic>`, not `Vec<bool>`.
        let results: Vec<Dynamic> = engine
            .eval(
                r#"
                [
                    set_thrust_scale(-1.0),
                    set_boost_multiplier(0.5),
                    set_damping(-0.1),
                ]
                "#,
            )
            .unwrap();
        assert_eq!(
            results
                .iter()
                .map(|v| v.flatten_clone().as_bool() == Ok(false))
                .collect::<Vec<_>>(),
            vec![true, true, true]
        );
        let guard = state.lock().unwrap();
        assert!(guard.deferred.is_empty());
        assert_eq!(guard.thrust_scale, 1.0);
        assert_eq!(guard.boost_multiplier, 4.0);
        assert_eq!(guard.damping, 0.0);
        assert!(!guard.last_error.is_empty());
    }

    #[test]
    fn script_random_deterministic_across_runs_with_same_seed() {
        let collect = |seed: u64| -> Vec<f64> {
            let (engine, state) = new_test_engine();
            state.lock().unwrap().set_rng_seed(seed);
            (0..5)
                .map(|_| engine.eval::<f64>("script_random()").unwrap())
                .collect()
        };
        let first = collect(42);
        let second = collect(42);
        assert_eq!(first, second, "same seed must replay identically");
        assert!(first.iter().all(|v| (0.0..1.0).contains(v)));
        assert!(
            first.windows(2).any(|w| w[0] != w[1]),
            "RNG must advance between calls"
        );
        assert_ne!(collect(43)[0], first[0], "different seed must diverge");
    }

    #[test]
    fn get_body_returns_map_for_known_and_unit_for_unknown() {
        let lookup: BodyLookup = Arc::new(|name: &str| {
            (name == "Veyra").then(|| BodyInfo {
                id: 7,
                name: "Veyra".to_string(),
                kind: "planet".to_string(),
                mass: 1.0e24,
                radius: 6.0e6,
                position: [1.0e8, 0.0, 0.0],
                velocity: [0.0, 100.0, 0.0],
            })
        });
        let state = Arc::new(Mutex::new(ScriptStateInner::default()));
        let engine = new_engine_with_lookup(&state, Some(lookup));

        let found: Dynamic = engine.eval(r#"get_body("Veyra")"#).unwrap();
        assert!(!found.is_unit());
        let map: Map = found.cast::<Map>();
        assert_eq!(map["id"].as_int().unwrap(), 7);
        assert_eq!(map["name"].clone().into_string().unwrap(), "Veyra");
        assert_eq!(map["kind"].clone().into_string().unwrap(), "planet");
        assert_eq!(map["mass"].as_float().unwrap(), 1.0e24);
        assert_eq!(map["radius"].as_float().unwrap(), 6.0e6);
        let pos: Vec<Dynamic> = map["position"].clone().cast::<Vec<Dynamic>>();
        assert_eq!(pos[0].as_float().unwrap(), 1.0e8);
        let vel: Vec<Dynamic> = map["velocity"].clone().cast::<Vec<Dynamic>>();
        assert_eq!(vel[1].as_float().unwrap(), 100.0);

        let missing: Dynamic = engine.eval(r#"get_body("Nowhere")"#).unwrap();
        assert!(missing.is_unit(), "unknown body must return ()");
    }

    #[test]
    fn get_body_without_lookup_returns_unit() {
        let (engine, _) = new_test_engine();
        let result: Dynamic = engine.eval(r#"get_body("Veyra")"#).unwrap();
        assert!(result.is_unit());
    }

    #[test]
    fn hud_and_objective_recorded() {
        let (engine, state) = new_test_engine();
        engine
            .run(
                r#"
                hud_message("Welcome");
                hud_message("Docking window open", 8.0);
                set_objective("Dock with the station");
                "#,
            )
            .unwrap();
        let guard = state.lock().unwrap();
        assert_eq!(
            guard.hud_messages,
            vec![
                HudMessage {
                    text: "Welcome".to_string(),
                    duration: 5.0
                },
                HudMessage {
                    text: "Docking window open".to_string(),
                    duration: 8.0
                },
            ]
        );
        assert_eq!(guard.objective, "Dock with the station");
        drop(guard);

        let objective: String = engine.eval("objective()").unwrap();
        assert_eq!(objective, "Dock with the station");
    }

    #[test]
    fn event_registrations_recorded_not_fired() {
        let (engine, state) = new_test_engine();
        engine
            .run(
                r#"
                on_contact("on_impact");
                on_dock("on_docked");
                let h1 = on_enter_radius("Veyra", 1.0e6, "on_near_veyra");
                let h2 = on_enter_radius(7, 2.0e6, || { log("must not fire"); });
                if h1 != 1 || h2 != 2 { throw "bad handles"; }
                "#,
            )
            .unwrap();
        let guard = state.lock().unwrap();
        assert_eq!(guard.contact_handler.as_deref(), Some("on_impact"));
        assert_eq!(guard.dock_handler.as_deref(), Some("on_docked"));
        assert_eq!(guard.radius_triggers.len(), 2);
        assert_eq!(guard.radius_triggers[0].body_name.as_deref(), Some("Veyra"));
        assert_eq!(guard.radius_triggers[0].body_id, None);
        assert_eq!(guard.radius_triggers[0].distance, 1.0e6);
        assert_eq!(guard.radius_triggers[0].handler, "on_near_veyra");
        assert_eq!(guard.radius_triggers[1].body_id, Some(7));
        assert!(!guard.radius_triggers[1].handler.is_empty());
        // Registration alone must never fire a handler.
        assert!(guard.logs.is_empty());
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
    fn undefined_function_errors_cleanly() {
        let (engine, _) = new_test_engine();
        assert!(engine.run("no_such_function(1);").is_err());
        assert!(engine.run("no_such_binding(1.0);").is_err());
        // A failed call must not wedge the engine.
        engine.run("log(\"still alive\");").unwrap();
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
