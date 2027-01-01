//! End-to-end hot-reload proof (headless, no window/GPU).
//!
//! Tests 1–3 exercise the exact re-parse + swap path the plugin uses:
//! [`ScriptRegistry::try_reload_all`] (called by `poll_script_events` in
//! `lib.rs`) builds a candidate registry and the caller installs it with
//! a single assignment only on success. The last test additionally runs
//! a real Bevy `App` with `file_watcher` so disk edits travel the full
//! `AssetServer -> AssetEvent -> registry` route.

use bevy::asset::AssetPlugin;
use bevy::prelude::*;
use rhai::Engine;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use stellar_scripting::{
    CompiledScripts, ScriptCompileError, ScriptEngine, ScriptRegistry, ScriptState,
    ScriptStateInner, ScriptingPlugin, new_engine,
};

/// Headless engine + shared state, the same pair `ScriptingPlugin` builds.
fn headless() -> (Engine, Arc<Mutex<ScriptStateInner>>) {
    let (_resource, shared) = ScriptState::new();
    (new_engine(&shared), shared)
}

fn snapshot(state: &Arc<Mutex<ScriptStateInner>>) -> ScriptStateInner {
    state.lock().unwrap().clone()
}

fn reset(state: &Arc<Mutex<ScriptStateInner>>) {
    let mut guard = state.lock().unwrap();
    guard.logs.clear();
    guard.markers.clear();
    guard.thrust_scale = 0.0;
    guard.time = 0.0;
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "stellar-scripting-test-{tag}-{}-{nanos}",
        std::process::id(),
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn example_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

/// Poll `app.update()` until `pred` holds, or fail after `timeout`.
fn wait_until(app: &mut App, timeout: Duration, what: &str, pred: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        app.update();
        if pred(app) {
            return;
        }
    }
    panic!("timed out waiting for {what}");
}

/// Pump the app for `dur` without asserting, giving the file watcher
/// time to deliver (and the plugin to reject) an edit.
fn pump(app: &mut App, dur: Duration) {
    let deadline = Instant::now() + dur;
    while Instant::now() < deadline {
        app.update();
    }
}

// Test 1: load hello.rhai from disk, run it, assert its side effects.
#[test]
fn test1_load_hello_from_disk_and_run() {
    let (engine, state) = headless();
    let source = std::fs::read_to_string(example_path("hello.rhai"))
        .expect("examples/hello.rhai must exist");

    let mut registry = ScriptRegistry::new();
    registry.load(&engine, "hello.rhai", &source).unwrap();
    assert!(registry.contains("hello.rhai"));

    state.lock().unwrap().set_time(12.5);
    registry.run(&engine, "hello.rhai").unwrap();

    let snap = snapshot(&state);
    assert_eq!(
        snap.logs,
        vec![
            "hello from stellar-scripting".to_string(),
            "hello: thrust set to 1.5 at t=12.5".to_string(),
        ]
    );
    assert_eq!(snap.thrust_scale, 1.5);
}

// The spawn_marker example defines an `on_contact` handler; running it
// must produce the marker / thrust / log side effects.
#[test]
fn test_spawn_marker_example_on_contact_handler() {
    let (engine, state) = headless();
    let source = std::fs::read_to_string(example_path("spawn_marker.rhai"))
        .expect("examples/spawn_marker.rhai must exist");

    let mut registry = ScriptRegistry::new();
    registry
        .load(&engine, "spawn_marker.rhai", &source)
        .unwrap();
    registry.run(&engine, "spawn_marker.rhai").unwrap();

    let snap = snapshot(&state);
    assert_eq!(
        snap.markers.len(),
        1,
        "on_contact handler should spawn exactly one marker"
    );
    assert_eq!(snap.markers[0].position, [10.0, 0.0, 0.0]);
    assert_eq!(snap.thrust_scale, 1.5);
    assert_eq!(
        snap.logs,
        vec!["contact with station.trading_post at 12.5".to_string()]
    );
}

// Test 2: overwrite the file, reload through the plugin's
// `try_reload_all` + single-assignment swap, assert new behaviour live
// and the old one gone.
#[test]
fn test2_overwrite_and_reload_swaps_behaviour() {
    let (engine, state) = headless();
    let dir = temp_dir("v2");
    let path = dir.join("hot.rhai");
    std::fs::write(
        &path,
        "// stellar-script api=1\nlog(\"v1\"); set_thrust(1.0);",
    )
    .unwrap();

    let mut registry = ScriptRegistry::new();
    let source = std::fs::read_to_string(&path).unwrap();
    registry.load(&engine, "hot.rhai", &source).unwrap();
    registry.run(&engine, "hot.rhai").unwrap();
    assert_eq!(snapshot(&state).logs, vec!["v1".to_string()]);
    assert_eq!(snapshot(&state).thrust_scale, 1.0);

    // Overwrite on disk, then reload exactly as poll_script_events does.
    std::fs::write(
        &path,
        "// stellar-script api=1\nlog(\"v2\"); set_thrust(3.5); spawn_marker(1.0, 2.0, 3.0);",
    )
    .unwrap();
    let source = std::fs::read_to_string(&path).unwrap();
    let candidate = registry
        .try_reload_all(&engine, &[("hot.rhai".to_string(), source)])
        .expect("valid v2 must compile");
    registry = candidate; // the atomic swap

    reset(&state);
    registry.run(&engine, "hot.rhai").unwrap();
    let snap = snapshot(&state);
    assert_eq!(
        snap.logs,
        vec!["v2".to_string()],
        "old v1 behaviour must be gone"
    );
    assert_eq!(snap.thrust_scale, 3.5);
    assert_eq!(snap.markers.len(), 1);
    assert_eq!(snap.markers[0].position, [1.0, 2.0, 3.0]);

    let _ = std::fs::remove_dir_all(&dir);
}

// Test 3: invalid script on reload -> error reported, previous version
// still runs, no panic.
#[test]
fn test3_invalid_reload_keeps_previous_and_reports_error() {
    let (engine, state) = headless();
    let dir = temp_dir("bad");
    let path = dir.join("hot.rhai");
    std::fs::write(
        &path,
        "// stellar-script api=1\nlog(\"good\"); set_thrust(2.0);",
    )
    .unwrap();

    let mut registry = ScriptRegistry::new();
    registry
        .load(
            &engine,
            "hot.rhai",
            &std::fs::read_to_string(&path).unwrap(),
        )
        .unwrap();
    registry.run(&engine, "hot.rhai").unwrap();
    assert_eq!(snapshot(&state).thrust_scale, 2.0);

    // Syntax error.
    std::fs::write(&path, "// stellar-script api=1\nlet broken = ;").unwrap();
    let err = registry
        .try_reload_all(
            &engine,
            &[(
                "hot.rhai".to_string(),
                std::fs::read_to_string(&path).unwrap(),
            )],
        )
        .expect_err("syntax error must be rejected");
    assert!(
        matches!(err, ScriptCompileError::Parse { .. }),
        "expected Parse error, got: {err:?}"
    );
    assert!(
        format!("{err}").contains("hot.rhai"),
        "error must name the script: {err}"
    );

    // Strict-mode undefined variable is also a compile-time rejection.
    let err = registry
        .try_reload_all(
            &engine,
            &[(
                "hot.rhai".to_string(),
                "// stellar-script api=1\nlog(some_undefined_variable);".to_string(),
            )],
        )
        .expect_err("undefined variable must be rejected at compile time");
    assert!(matches!(err, ScriptCompileError::Parse { .. }));

    // Previous version untouched and still runnable.
    reset(&state);
    registry.run(&engine, "hot.rhai").unwrap();
    let snap = snapshot(&state);
    assert_eq!(snap.logs, vec!["good".to_string()]);
    assert_eq!(snap.thrust_scale, 2.0);

    let _ = std::fs::remove_dir_all(&dir);
}

// Full stack: disk edit -> Bevy file_watcher -> AssetEvent -> plugin
// reload, including a broken edit and a fix-and-recover.
#[test]
fn app_file_watcher_hot_reload() {
    let root = temp_dir("app");
    let scripts = root.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(
        scripts.join("hello.rhai"),
        "// stellar-script api=1\nlog(\"v1\"); set_thrust(1.0);",
    )
    .unwrap();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(AssetPlugin {
            file_path: root.to_string_lossy().into_owned(),
            watch_for_changes_override: Some(true),
            ..default()
        })
        .add_plugins(ScriptingPlugin);
    app.finish();

    wait_until(
        &mut app,
        Duration::from_secs(15),
        "initial script load",
        |app| {
            app.world()
                .resource::<CompiledScripts>()
                .0
                .contains("scripts/hello.rhai")
        },
    );
    {
        let engine = app.world().resource::<ScriptEngine>();
        let compiled = app.world().resource::<CompiledScripts>();
        compiled
            .0
            .run(&engine.engine, "scripts/hello.rhai")
            .unwrap();
    }
    assert_eq!(
        app.world().resource::<ScriptState>().drain_logs(),
        vec!["v1".to_string()]
    );

    // Good edit: new behaviour must go live.
    std::fs::write(
        scripts.join("hello.rhai"),
        "// stellar-script api=1\nlog(\"v2\"); set_thrust(3.5);",
    )
    .unwrap();
    wait_until(
        &mut app,
        Duration::from_secs(15),
        "hot reload of edited script",
        |app| {
            let engine = app.world().resource::<ScriptEngine>();
            let compiled = app.world().resource::<CompiledScripts>();
            compiled.0.run(&engine.engine, "scripts/hello.rhai").is_ok()
                && app
                    .world()
                    .resource::<ScriptState>()
                    .snapshot()
                    .is_some_and(|s| s.thrust_scale == 3.5)
        },
    );

    // Broken edit: pump long enough for the watcher to see and reject
    // it, then verify v2 is still the live version.
    std::fs::write(
        scripts.join("hello.rhai"),
        "// stellar-script api=1\nlet broken = ;",
    )
    .unwrap();
    pump(&mut app, Duration::from_secs(3));
    app.world().resource::<ScriptState>().drain_logs();
    {
        let engine = app.world().resource::<ScriptEngine>();
        let compiled = app.world().resource::<CompiledScripts>();
        compiled
            .0
            .run(&engine.engine, "scripts/hello.rhai")
            .unwrap();
    }
    assert_eq!(
        app.world()
            .resource::<ScriptState>()
            .snapshot()
            .map(|s| s.thrust_scale),
        Some(3.5),
        "broken edit must keep last-good v2"
    );

    // Fix-and-recover: a good edit swaps in again, no restart.
    std::fs::write(
        scripts.join("hello.rhai"),
        "// stellar-script api=1\nlog(\"v3\"); set_thrust(2.5);",
    )
    .unwrap();
    wait_until(
        &mut app,
        Duration::from_secs(15),
        "fix-and-recover reload",
        |app| {
            let engine = app.world().resource::<ScriptEngine>();
            let compiled = app.world().resource::<CompiledScripts>();
            compiled.0.run(&engine.engine, "scripts/hello.rhai").is_ok()
                && app
                    .world()
                    .resource::<ScriptState>()
                    .snapshot()
                    .is_some_and(|s| s.thrust_scale == 2.5)
        },
    );

    let _ = std::fs::remove_dir_all(&root);
}
