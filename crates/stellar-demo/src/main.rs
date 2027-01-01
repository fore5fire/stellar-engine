//! Stellar demo: pocket binary-star solar system.
//!
//! Fly a ship with 6-DoF Newtonian thrust (no speed limit, no drag) through
//! a high-precision n-body system. Engine code lives in `stellar-engine`;
//! this binary only owns the demo scene, flight model, HUD, and time warp.
//!
//! Controls:
//! - Mouse (click to capture): yaw / pitch the ship
//! - W / S: thrust forward / reverse, A / D: strafe, R / F: vertical
//! - Shift: torch boost (4x thrust). 1-4: time warp 1x / 10x / 100x / 1000x
//! - P: pause. H: toggle HUD. Esc: release / capture mouse.
//! - O: toggle predicted orbit lines (on by default): the ship's
//!   two-body orbit about its nearest massive body, drawn as markers.
//! - --screenshot PATH: capture one frame after ~3 s and exit.

mod perf_harness;
mod station;
mod system;

use perf_harness::{BenchConfig, PerfStats};

#[cfg(test)]
#[path = "asset_tests.rs"]
mod asset_tests;

use bevy::asset::LoadState;
use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::gltf::Gltf;
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::render::view::Msaa;
use bevy::render::view::screenshot::{Capturing, Screenshot, save_to_disk};
use bevy::window::{CursorGrabMode, CursorOptions, WindowResolution};
use stellar_engine::physics::collision::earliest_impact;
use stellar_engine::physics::{BodyId, G, Kind, StepConfig, Vec3d};
use stellar_engine::render::{
    BodyRenderPlugin, BodyVisual, FrameOrigin, LightingPlugin, PhysicsState, StarfieldPlugin,
    body_render::sync_body_transforms,
    lighting::{StarLightProfile, StarLightProfiles},
};
use system::{MIN_GRAVITATING_MASS, build_pocket_system, recommended_softening};

/// Number of marker points sampled along the predicted orbit.
const ORBIT_POINT_COUNT: usize = 64;

/// Torch-drive acceleration, m/s^2. Chosen so a ~5e8 m crossing takes
/// ~10 minutes at full thrust (see docs/demo-system.md). This is a demo
/// drive, not a realistic chemical engine; Newtonian kinematics only.
const THRUST: f64 = 3_000.0;
const BOOST: f64 = 4.0;
/// Fixed physics substep, seconds of sim time.
const SUBSTEP: f64 = 1.0;
/// Maximum substeps per rendered frame (guards against spiral of death).
const MAX_SUBSTEPS_PER_FRAME: usize = 8_000;

#[derive(Resource)]
struct SimConfig {
    step: StepConfig,
    warp: f64,
    paused: bool,
    accumulator: f64,
}

#[derive(Resource)]
struct ShipControl {
    /// Kinematic ship attitude (visual + thrust direction).
    orientation: Quat,
    /// Barycentric state at spawn, restored on impact respawn.
    spawn_position: Vec3d,
    spawn_velocity: Vec3d,
    mouse_captured: bool,
    show_hud: bool,
    /// Transient HUD message (e.g. an impact respawn notice), shown in
    /// `update_hud` while `message_time > 0`.
    message: String,
    /// Seconds of real time remaining before `message` stops displaying.
    /// Decremented by `update_hud`.
    message_time: f32,
    /// Whether the predicted-orbit markers are drawn (O key; default on).
    show_orbit: bool,
}

/// Asset path for the player-ship glTF, relative to
/// `AssetPlugin::default().file_path` (`assets/`). Bevy resolves it
/// from the working directory, so this assumes the demo is run with
/// the crate's `assets/` directory as the asset root (as the headless
/// `asset_tests` do); if the file is not found there the load fails
/// and the procedural octahedron marker is kept (see
/// [`attach_ship_model`]). Keep the path as-is.
const SHIP_MODEL_PATH: &str = "common-resolve/common_resolve.glb";
/// Child scale for the loaded ship scene under the ship's `BodyVisual`.
///
/// Measured from the GLB's JSON chunk (POSITION accessor min/max,
/// propagated through the node hierarchy): native world AABB is
/// X 104.0, Y 22.03, Z 244.8 units (visible-only: 102.24 x 22.03 x 244.8),
/// longest axis Z, centre near (0, 3.44, -2.1). The parent visual is
/// scaled by `radius * 0.25` = 20 * 0.25 = 5 m (see
/// `stellar_engine::render::body_render::visual_scale`), so the model's
/// world length is `5 * SHIP_MODEL_CHILD_SCALE * 244.8`; 0.0245 gives
/// ~30 m long (12.7 m wide, 2.7 m high), inside the 20-40 m target.
/// Model forward is +Z (bow/Collision_Bow at Z ~+120, MainEngines at
/// Z ~-124), matching the demo's thrust convention, so no extra
/// rotation is applied — the child inherits the parent's scale and
/// `sync_ship_orientation` rotation.
const SHIP_MODEL_CHILD_SCALE: f32 = 0.0245;
/// Frames to wait for the ship model before warning (but keep waiting):
/// ~10 s at 60 fps. The load is expected to be far faster; this only
/// surfaces a stuck load instead of leaving it silent.
const SHIP_MODEL_WARN_AFTER_FRAMES: u32 = 600;

#[derive(Resource, Clone, Copy, PartialEq, Eq, Default)]
enum ShipModelState {
    #[default]
    Waiting,
    Attached,
    Failed,
}

#[derive(Resource)]
struct ShipModel {
    handle: Handle<Gltf>,
    state: ShipModelState,
    wait_frames: u32,
    warned_slow: bool,
}

#[derive(Component)]
struct ShipModelRoot;

#[derive(Resource, Default)]
struct ScreenshotRequest {
    path: Option<String>,
    taken: bool,
    delay_s: f32,
}

fn main() {
    let mut screenshot_path = None;
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--screenshot") {
        screenshot_path = args.get(pos + 1).cloned();
    }
    // --bench: fixed wall-time measurement at warp 1x and 10x after a
    // warm-up, then print a summary table and exit 0. Normal play is
    // unchanged when absent. --bench-seconds <n> shortens the measured
    // phases (default 10 s each; see docs/perf-v0.2.md).
    let bench_active = args.iter().any(|a| a == "--bench");
    let bench_duration_secs = args
        .iter()
        .position(|a| a == "--bench-seconds")
        .and_then(|pos| args.get(pos + 1))
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(perf_harness::BENCH_DEFAULT_SECS);

    let world = build_pocket_system();
    let softening = recommended_softening(&world);
    let ship = world
        .bodies
        .iter()
        .find(|b| b.kind == Kind::Ship)
        .expect("system defines a ship");
    let (spawn_position, spawn_velocity) = (ship.position, ship.velocity);
    // Opening composition: aim ship forward (+Z in the attitude frame)
    // from the ship toward its parking-orbit planet. All orbits lie in
    // the ecliptic (X-Y plane), so IDENTITY attitude would put the
    // chase camera looking along +Z, ~90 deg off every body. The
    // parking planet is the planet closest to the barycentre
    // (smallest semi-major axis: Veyra, PLANETS[0] in system.rs, the
    // planet the ship was placed relative to). The direction is
    // computed in f64 barycentric space, then converted component-wise
    // to Bevy's f32 Vec3 and normalised before the arc rotation.
    let spawn_orientation = world
        .bodies
        .iter()
        .filter(|b| b.kind == Kind::Planet)
        .min_by(|a, b| {
            a.position
                .length_squared()
                .partial_cmp(&b.position.length_squared())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|planet| {
            let d = planet.position - ship.position;
            if d.length_squared() <= 0.0 {
                return Quat::IDENTITY;
            }
            let dir_bevy = Vec3::new(d.x as f32, d.y as f32, d.z as f32).normalize();
            if dir_bevy.is_finite() {
                Quat::from_rotation_arc(Vec3::Z, dir_bevy)
            } else {
                Quat::IDENTITY
            }
        })
        .unwrap_or(Quat::IDENTITY);
    // Per-star light profiles (docs/lighting-spec.md §2.2), keyed by
    // BodyId and matched by name so insertion order cannot matter.
    let mut star_profiles = StarLightProfiles::default();
    for star in world.bodies.iter().filter(|b| b.kind == Kind::Star) {
        let profile = match star.name.as_str() {
            "Astraea" => StarLightProfile::astraea(),
            "Vesper" => StarLightProfile::vesper(),
            _ => StarLightProfile::fallback(star.radius),
        };
        star_profiles.insert(star.id, profile);
    }

    App::new()
        .add_plugins(
            DefaultPlugins
                // Absolute asset root (crate assets dir) so loads work
                // regardless of CWD or CARGO_TARGET_DIR location.
                .set(AssetPlugin {
                    file_path: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("assets")
                        .to_string_lossy()
                        .into_owned(),
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Stellar — Pocket System".into(),
                        resolution: WindowResolution::new(1280, 720),
                        // Explicit: resizable, at the compositor's default
                        // position (no `position` override). The portrait
                        // 1092x1404 capture despite this 1280x720 request is
                        // treated as a compositor artifact; re-verified on
                        // re-shoot.
                        resizable: true,
                        ..default()
                    }),
                    ..default()
                }),
        )
        .insert_resource(PhysicsState::new(world))
        .insert_resource(star_profiles)
        .insert_resource(SimConfig {
            step: StepConfig {
                softening,
                ..default()
            },
            warp: 1.0,
            paused: false,
            accumulator: 0.0,
        })
        .insert_resource(ShipControl {
            orientation: spawn_orientation,
            spawn_position,
            spawn_velocity,
            mouse_captured: false,
            show_hud: true,
            message: String::new(),
            message_time: 0.0,
            show_orbit: true,
        })
        .insert_resource(ScreenshotRequest {
            path: screenshot_path,
            taken: false,
            delay_s: 3.0,
        })
        .insert_resource(PerfStats::default())
        .insert_resource(BenchConfig::new(bench_active, bench_duration_secs))
        // No explicit glTF plugin: `DefaultPlugins` already adds
        // `bevy_gltf::GltfPlugin` under the `3d` feature (verified in
        // bevy_internal 0.20.1 `default_plugins.rs`; the workspace
        // enables `3d` for `bevy`). Adding it again would be a duplicate.
        .add_plugins((BodyRenderPlugin, StarfieldPlugin, LightingPlugin))
        .add_systems(Startup, (setup, load_ship_model))
        .add_systems(
            Update,
            (
                record_frame_start.before(handle_input),
                handle_input,
                step_physics,
                recenter_on_ship,
                attach_ship_model,
                hide_ship_helper_nodes,
                update_camera.after(sync_body_transforms),
                sync_ship_orientation.after(sync_body_transforms),
                update_predicted_orbit
                    .after(sync_body_transforms)
                    .after(recenter_on_ship),
                update_hud,
                handle_screenshot,
                record_frame.after(handle_screenshot),
                bench_tick.after(record_frame),
            ),
        )
        .run();
}

fn setup(mut commands: Commands) {
    // Camera: local-frame, far plane far beyond the whole pocket system so
    // distant bodies are never frustum-culled by the default far=1000.
    // Exposure/Tonemapping/Msaa are given explicitly in the bundle:
    // under DefaultPlugins, CameraPlugin/Core3dPlugin register
    // #[require] defaults (Exposure::BLENDER ev100 9.7,
    // Tonemapping::TonyMcMapface, Msaa::Sample4) on Camera3d, and
    // BundleInfo filters required components already present
    // explicitly (bevy_ecs bundle/info.rs), so explicit bundle values
    // win over those defaults. Hdr is not a Camera3d requirement
    // (Camera3d only requires Camera+Projection; Hdr arrives only via
    // Bloom's #[require(Hdr)] or LightingPlugin), so it is added
    // explicitly here too. This also keeps the spec look even before
    // LightingPlugin's ensure_camera_post_settings first runs.
    commands.spawn((
        Camera3d::default(),
        Exposure { ev100: 15.0 },
        Tonemapping::AcesFitted,
        Hdr,
        Msaa::Off,
        Camera {
            clear_color: ClearColorConfig::Custom(Color::srgb(0.002, 0.004, 0.012)),
            ..default()
        },
        Projection::Perspective(PerspectiveProjection {
            near: 0.1,
            far: 1.0e11,
            ..default()
        }),
        Transform::from_xyz(0.0, 1.0e6, 3.0e6).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Text::default(),
        Node {
            position_type: PositionType::Absolute,
            top: px(12),
            left: px(12),
            ..default()
        },
    ));
}

/// Starts loading the player-ship glTF (Startup). Only the handle is
/// stored here: `BodyRenderPlugin::reconcile_body_visuals` spawns the
/// ship's `BodyVisual` on the first Update, so attaching the scene is
/// deferred to [`attach_ship_model`]. Bevy 0.20 has no `GltfAsset`
/// type — the loaded asset is `bevy::gltf::Gltf` (the task brief's
/// `GltfAsset`/`GltfScene` names are pre-0.20); spawning uses
/// `WorldAssetRoot` on `Gltf::scenes[0]` instead.
fn load_ship_model(mut commands: Commands, asset_server: Res<AssetServer>) {
    let handle: Handle<Gltf> = asset_server.load(SHIP_MODEL_PATH);
    info!("loading ship model {SHIP_MODEL_PATH:?}");
    commands.insert_resource(ShipModel {
        handle,
        state: ShipModelState::Waiting,
        wait_frames: 0,
        warned_slow: false,
    });
}

/// Attaches the loaded ship scene as a child of the ship's `BodyVisual`
/// (query `(&BodyVisual, Entity)` filtered to `kind == Kind::Ship`).
///
/// Runs every Update until it attaches or gives up, because both the
/// asset and the visual entity appear asynchronously. The child
/// inherits the parent visual's `radius * 0.25` scale and its
/// `sync_ship_orientation` rotation; [`SHIP_MODEL_CHILD_SCALE`] is
/// applied on the child itself. On success the parent's procedural
/// octahedron (`Mesh3d`/`MeshMaterial3d`) is removed so the model
/// replaces — rather than sits inside — the marker.
///
/// Fallback: on `LoadState::Failed` (the polling equivalent of
/// `AssetLoadFailedEvent<Gltf>`; the load state is checked before any
/// spawn attempt) or a scene-less `Gltf`, log a warning, mark the
/// model `Failed`, and leave the octahedron untouched. A model that
/// simply has not arrived yet is waited on (with one slow-load
/// warning); nothing here panics.
fn attach_ship_model(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    world_assets: Res<Assets<WorldAsset>>,
    mut model: ResMut<ShipModel>,
    visuals: Query<(Entity, &BodyVisual)>,
) {
    if model.state != ShipModelState::Waiting {
        return;
    }
    if let Some(LoadState::Failed(err)) = asset_server.get_load_state(&model.handle) {
        warn!("ship model {SHIP_MODEL_PATH:?} failed to load ({err:?}); keeping octahedron marker");
        model.state = ShipModelState::Failed;
        return;
    }
    let Some(gltf) = gltfs.get(&model.handle) else {
        model.wait_frames += 1;
        if model.wait_frames == SHIP_MODEL_WARN_AFTER_FRAMES && !model.warned_slow {
            model.warned_slow = true;
            warn!(
                "ship model {SHIP_MODEL_PATH:?} still not loaded after \
                 {SHIP_MODEL_WARN_AFTER_FRAMES} frames; keeping octahedron marker meanwhile"
            );
        }
        return;
    };
    let Some(scene) = gltf.scenes.first().cloned() else {
        warn!("ship model {SHIP_MODEL_PATH:?} loaded with no scenes; keeping octahedron marker");
        model.state = ShipModelState::Failed;
        return;
    };
    // The scene is a `WorldAsset` sub-asset; wait until it itself is
    // resident before spawning a root for it.
    if world_assets.get(&scene).is_none() {
        return;
    }
    let Some((ship, _)) = visuals.iter().find(|(_, v)| v.kind == Kind::Ship) else {
        return; // reconcile_body_visuals has not spawned it yet
    };
    commands.entity(ship).with_children(|parent| {
        parent.spawn((
            ShipModelRoot,
            WorldAssetRoot(scene),
            Transform::from_scale(Vec3::splat(SHIP_MODEL_CHILD_SCALE)),
        ));
        // Ship-local fill light: the chase camera usually sees the hull's
        // shadowed side, which reads as pure black. A short-range warm
        // point light (no shadows) lifts the hull so it reads as a
        // starship at a glance. Parent-space units: the visual is scaled
        // by radius * 0.25 (5 m), so a local offset of 1 is ~5 m. Placed
        // aft/down toward the camera (negative Z = behind the bow), not
        // forward — verification-6 showed a forward light underlights
        // the visible stern faces.
        parent.spawn((
            PointLight {
                color: Color::srgb(1.0, 0.9, 0.78),
                intensity: 60_000_000.0,
                range: 200.0,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_xyz(-1.0, -0.7, -2.0),
        ));
    });
    commands
        .entity(ship)
        .remove::<(Mesh3d, MeshMaterial3d<StandardMaterial>)>();
    model.state = ShipModelState::Attached;
    info!(
        "attached ship model {SHIP_MODEL_PATH:?} (child scale {SHIP_MODEL_CHILD_SCALE}) to ship visual"
    );
}

/// Viewer rule from `viewer/load.js`:
/// `/^(Collision|Trigger)(_|$)|_Light_Unsafe/` — game-logic helper
/// shapes (`Collision_*`, `Trigger_*`, `*_Light_Unsafe`) that carry
/// real meshes and must not render.
fn is_helper_node(name: &str) -> bool {
    name == "Collision"
        || name.starts_with("Collision_")
        || name == "Trigger"
        || name.starts_with("Trigger_")
        || name.contains("_Light_Unsafe")
}

/// Hides helper nodes in the spawned ship scene.
///
/// `WorldAssetRoot` instantiation is deferred (the spawner runs after
/// `Update`), and Bevy 0.20's scene spawn gives every glTF node a
/// `Name`, so filtering is done after spawn: walk the
/// [`ShipModelRoot`]'s descendants every frame and set
/// `Visibility::Hidden` on helper-named nodes (hiding a node hides
/// its subtree). Idempotent and cheap (one ship, ~310 nodes); a
/// no-op before the instance materialises or after all helpers are
/// hidden.
fn hide_ship_helper_nodes(
    mut nodes: Query<(Entity, Option<&Name>, &mut Visibility, &Children)>,
    roots: Query<Entity, With<ShipModelRoot>>,
) {
    let mut stack: Vec<Entity> = Vec::new();
    for root in &roots {
        if let Ok((_, _, _, children)) = nodes.get(root) {
            // `Children::iter()` already yields `Entity` by value.
            stack.extend(children.iter());
        }
    }
    let mut visited = std::collections::HashSet::new();
    while let Some(entity) = stack.pop() {
        if !visited.insert(entity) {
            continue;
        }
        let children: Vec<Entity> = if let Ok((_, name, mut visibility, children)) =
            nodes.get_mut(entity)
        {
            if name.is_some_and(|n| is_helper_node(n.as_str())) && *visibility != Visibility::Hidden
            {
                *visibility = Visibility::Hidden;
            }
            children.iter().collect()
        } else {
            Vec::new()
        };
        stack.extend(children);
    }
}

/// Mouse look + warp/pause keys. Ship attitude is kinematic; thrust is
/// applied as `external_accel` in `step_physics`.
fn handle_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cursor: Single<&mut CursorOptions>,
    mut control: ResMut<ShipControl>,
    mut config: ResMut<SimConfig>,
    bench: Res<BenchConfig>,
) {
    if keys.just_pressed(KeyCode::Escape) {
        control.mouse_captured = !control.mouse_captured;
        cursor.visible = !control.mouse_captured;
        cursor.grab_mode = if control.mouse_captured {
            CursorGrabMode::Locked
        } else {
            CursorGrabMode::None
        };
    }
    if mouse.just_pressed(MouseButton::Left) && !control.mouse_captured {
        control.mouse_captured = true;
        cursor.visible = false;
        cursor.grab_mode = CursorGrabMode::Locked;
    }
    if control.mouse_captured {
        let (dx, dy) = (motion.delta.x, motion.delta.y);
        let sensitivity = 0.003;
        let yaw = Quat::from_rotation_y(-dx * sensitivity);
        let pitch = Quat::from_rotation_x(-dy * sensitivity);
        control.orientation = (yaw * control.orientation * pitch).normalize();
    }
    // --bench owns the warp (and pause state) so a stray keypress
    // cannot invalidate a measured phase.
    if !bench.active {
        if keys.just_pressed(KeyCode::Digit1) {
            config.warp = 1.0;
        }
        if keys.just_pressed(KeyCode::Digit2) {
            config.warp = 10.0;
        }
        if keys.just_pressed(KeyCode::Digit3) {
            config.warp = 100.0;
        }
        if keys.just_pressed(KeyCode::Digit4) {
            config.warp = 1000.0;
        }
        if keys.just_pressed(KeyCode::KeyP) {
            config.paused = !config.paused;
        }
    }
    if keys.just_pressed(KeyCode::KeyH) {
        control.show_hud = !control.show_hud;
    }
    if keys.just_pressed(KeyCode::KeyO) {
        control.show_orbit = !control.show_orbit;
    }
}

/// Fixed-step physics with time warp. Ship thrust is set as
/// `external_accel` for each substep (the integrator consumes it).
/// After each substep, the (now current) state is used as the start of
/// the next substep for a swept ship-impact check; see
/// [`respawn_on_impact`] for the response policy.
fn step_physics(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
    mut perf: ResMut<PerfStats>,
) {
    if config.paused {
        return;
    }
    // Resolve the ship once per frame: `BodyId` is stable across substeps,
    // so the per-substep collision check needs no `Kind::Ship` scan.
    let ship_id = state
        .world
        .bodies
        .iter()
        .find(|b| b.kind == Kind::Ship)
        .map(|b| b.id);
    let body_count = state.world.bodies.len();
    config.accumulator += time.delta_secs() as f64 * config.warp;
    // Time only the substep loop (thrust + Yoshida-4 step + swept
    // impact check); the accumulator update and backlog drop are
    // bookkeeping, not physics.
    let physics_start = std::time::Instant::now();
    let mut steps = 0;
    while config.accumulator >= SUBSTEP && steps < MAX_SUBSTEPS_PER_FRAME {
        apply_thrust(&mut state, &keys, &control);
        state.world.step(SUBSTEP, &config.step);
        if let Some(ship_id) = ship_id {
            respawn_on_impact(&mut state, ship_id, &mut control);
        }
        config.accumulator -= SUBSTEP;
        steps += 1;
    }
    let physics_ms = physics_start.elapsed().as_secs_f64() * 1000.0;
    perf.record_physics(physics_ms, steps as u64, body_count);
    if steps == MAX_SUBSTEPS_PER_FRAME && config.accumulator >= SUBSTEP {
        // Drop the backlog rather than spiral; warp is effectively clamped.
        config.accumulator = 0.0;
    }
}

/// Swept ship-impact check and response, called after each substep.
///
/// The post-step state is treated as the substep-start state for the
/// *next* substep, so `earliest_impact` predicts the constant-velocity
/// chord over `[now, now + SUBSTEP]` and the ship respawns before it can
/// actually reach the body. This is deliberately conservative: it may
/// fire up to one substep early (and `earliest_impact` ignores gravity
/// during the predicted chord), but it cannot tunnel at any speed — the
/// speed-invariance comes from the swept quadratic, not from `SUBSTEP`.
///
/// Limitation (v0.1): the integrator is *not* re-simulated to the time
/// of impact. The full advance-to-TOI loop from `docs/research/collision.md`
/// §4.2 (chord-interpolate all bodies to `t*`, fire the event, re-query
/// the remainder of the substep) is future work; at pocket speeds a
/// one-substep-early respawn is good enough.
///
/// Response policy (v0.1): respawn, not destroy. The ship is restored
/// to `ShipControl::spawn_position` / `spawn_velocity`, a HUD message is
/// shown, and the impact is logged. No score/lives state exists yet.
fn respawn_on_impact(state: &mut PhysicsState, ship_id: BodyId, control: &mut ShipControl) {
    let Some(event) = earliest_impact(&state.world, ship_id, SUBSTEP) else {
        return;
    };
    let target_name = state
        .world
        .get(event.body)
        .map(|b| b.name.clone())
        .unwrap_or_else(|| format!("BodyId({})", event.body.0));
    info!(
        "ship impact with {target_name} (BodyId({})) at TOI {:.3} s, relative speed {:.0} m/s — respawning ship",
        event.body.0, event.toi_s, event.relative_speed
    );
    if let Some(ship) = state.world.get_mut(ship_id) {
        ship.position = control.spawn_position;
        ship.velocity = control.spawn_velocity;
        ship.external_accel = Vec3d::ZERO;
    }
    control.message = format!(
        "Impact with {target_name} at {:.0} m/s - respawned",
        event.relative_speed
    );
    control.message_time = 5.0;
}

/// Thrust along the ship's attitude axes: W/S forward, A/D strafe, R/F up.
/// No drag, no terminal velocity, no speed cap — pure Newtonian acceleration.
fn apply_thrust(
    state: &mut ResMut<PhysicsState>,
    keys: &ButtonInput<KeyCode>,
    control: &ShipControl,
) {
    let Some(ship_index) = state.world.bodies.iter().position(|b| b.kind == Kind::Ship) else {
        return;
    };
    let boost = if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
        BOOST
    } else {
        1.0
    };
    let mut dir = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        dir += Vec3::Z;
    }
    if keys.pressed(KeyCode::KeyS) {
        dir -= Vec3::Z;
    }
    if keys.pressed(KeyCode::KeyD) {
        dir += Vec3::X;
    }
    if keys.pressed(KeyCode::KeyA) {
        dir -= Vec3::X;
    }
    if keys.pressed(KeyCode::KeyR) {
        dir += Vec3::Y;
    }
    if keys.pressed(KeyCode::KeyF) {
        dir -= Vec3::Y;
    }
    if dir.length_squared() == 0.0 {
        return;
    }
    // Ship forward is +Z in the attitude frame; thrust follows the ship.
    let rotated = control.orientation * dir.normalize();
    state.world.bodies[ship_index].external_accel =
        Vec3d::new(rotated.x as f64, rotated.y as f64, rotated.z as f64) * THRUST * boost;
}

fn recenter_on_ship(state: Res<PhysicsState>, mut origin: ResMut<FrameOrigin>) {
    if let Some(ship) = state.world.bodies.iter().find(|b| b.kind == Kind::Ship) {
        origin.maybe_recenter_around(ship.position);
    }
}

fn update_camera(
    state: Res<PhysicsState>,
    origin: Res<FrameOrigin>,
    control: Res<ShipControl>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
) {
    let Some(ship) = state.world.bodies.iter().find(|b| b.kind == Kind::Ship) else {
        return;
    };
    let ship_local = origin.to_local(ship.position);
    // Chase camera: 90 m behind (ship forward is +Z), 25 m above and
    // 10 m to the right (over-the-shoulder). The ship's visual is
    // radius*0.25 = 5 m, so 90 m back frames it small instead of
    // filling the frame with one flat face.
    let forward = control.orientation * Vec3::Z;
    let up = control.orientation * Vec3::Y;
    let right = control.orientation * Vec3::X;
    camera.translation = ship_local - forward * 90.0 + up * 25.0 + right * 10.0;
    camera.look_at(ship_local, up);
}

/// Rotates the ship's visual to match `ShipControl::orientation`.
///
/// `sync_body_transforms` (engine) writes position+scale only and
/// deliberately preserves rotation, so this demo-side system runs
/// after it and is the sole writer of the ship visual's rotation.
fn sync_ship_orientation(
    control: Res<ShipControl>,
    mut query: Query<(&BodyVisual, &mut Transform)>,
) {
    for (visual, mut transform) in &mut query {
        if visual.kind == Kind::Ship {
            transform.rotation = control.orientation;
        }
    }
}

/// Marks one of the predicted-orbit marker spheres; `index` is its
/// position in the eccentric-anomaly sample order (0..64).
#[derive(Component)]
struct PredictedOrbit {
    index: usize,
}

/// Shared mesh/material for all orbit markers, built once on first use.
#[derive(Resource)]
struct OrbitMarkerAssets {
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

/// Pure two-body orbit prediction: returns `ORBIT_POINT_COUNT` local-frame
/// points for the ship's ellipse about `central` (fixed central mass,
/// `mu = G * central.mass`), or `None` if the relative state is not a
/// bound ellipse (hyperbolic/parabolic/degenerate).
///
/// Points are sampled by eccentric anomaly `E` in `[0, 2*pi)`, built in
/// the perifocal frame (P = periapsis direction, Q = `h_hat x P`), then
/// converted from barycentric to local frame via `origin.to_local`.
fn predicted_orbit_points(
    ship_pos: Vec3d,
    ship_vel: Vec3d,
    central_pos: Vec3d,
    central_vel: Vec3d,
    central_mass: f64,
    origin: &FrameOrigin,
) -> Option<Vec<Vec3>> {
    let mu = G * central_mass;
    if !(mu.is_finite() && mu > 0.0) {
        return None;
    }
    let r_vec = ship_pos - central_pos;
    let v_vec = ship_vel - central_vel;
    let r = r_vec.length();
    if !(r.is_finite() && r > 0.0) {
        return None;
    }
    let h_vec = r_vec.cross(v_vec);
    let h_mag = h_vec.length();
    if !(h_mag.is_finite() && h_mag > 0.0) {
        return None;
    }
    let energy = 0.5 * v_vec.length_squared() - mu / r;
    if !energy.is_finite() || energy >= 0.0 {
        return None; // unbound: no ellipse to sample
    }
    let a = -mu / (2.0 * energy);
    if !(a.is_finite() && a > 0.0) {
        return None;
    }
    let h_hat = h_vec / h_mag;
    // Eccentricity vector: points at periapsis, magnitude = e.
    let e_vec = v_vec.cross(h_vec) / mu - r_vec / r;
    let e = e_vec.length();
    if !e.is_finite() || e >= 1.0 {
        return None;
    }
    let p_dir = if e > 1.0e-8 {
        e_vec / e
    } else {
        // Near-circular: periapsis is undefined; anchor P on the
        // current relative position so E = 0 lands on the ship.
        r_vec / r
    };
    let q_dir = h_hat.cross(p_dir);
    let q_dir = if q_dir.length_squared() > 0.0 {
        q_dir.normalize()
    } else {
        return None;
    };
    let sqrt_term = (1.0 - e * e).max(0.0).sqrt();
    let mut points = Vec::with_capacity(ORBIT_POINT_COUNT);
    for i in 0..ORBIT_POINT_COUNT {
        let anomaly = 2.0 * std::f64::consts::PI * i as f64 / ORBIT_POINT_COUNT as f64;
        let x_pf = a * (anomaly.cos() - e);
        let y_pf = a * sqrt_term * anomaly.sin();
        let barycentric = central_pos + p_dir * x_pf + q_dir * y_pf;
        points.push(origin.to_local(barycentric));
    }
    Some(points)
}

/// Draws the ship's predicted two-body orbit about its nearest massive
/// body (excluding the ship itself; mass > `MIN_GRAVITATING_MASS`).
///
/// Line rendering: Bevy 0.20's `examples/3d/lines.rs` builds a
/// `LineStrip` mesh but pairs it with a custom `Material` whose
/// fragment shader is an external asset
/// (`assets/shaders/line_material.wesl`) loaded via `MaterialPlugin`.
/// This demo may only edit `main.rs`, so that asset cannot be added,
/// and the custom material/shader cannot be verified headlessly.
/// Fallback (per task brief): 64 tiny unlit emissive spheres along the
/// orbit, each labelled `PredictedOrbit`. A pooled set of marker
/// entities is updated in place; missing ones are spawned, excess ones
/// despawned, and all are despawned when the O toggle is off or no
/// bound orbit exists.
fn update_predicted_orbit(
    mut commands: Commands,
    state: Res<PhysicsState>,
    origin: Res<FrameOrigin>,
    control: Res<ShipControl>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Option<Res<OrbitMarkerAssets>>,
    mut markers: Query<(Entity, &mut Transform, &PredictedOrbit)>,
) {
    let ship = state.world.bodies.iter().find(|b| b.kind == Kind::Ship);
    let central = ship.and_then(|ship| {
        state
            .world
            .bodies
            .iter()
            .filter(|b| b.id != ship.id && b.mass > MIN_GRAVITATING_MASS)
            .min_by(|a, b| {
                let da = (a.position - ship.position).length_squared();
                let db = (b.position - ship.position).length_squared();
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let points = if control.show_orbit {
        central.and_then(|central| {
            ship.map(|ship| {
                predicted_orbit_points(
                    ship.position,
                    ship.velocity,
                    central.position,
                    central.velocity,
                    central.mass,
                    &origin,
                )
            })
            .flatten()
        })
    } else {
        None
    };
    let Some(points) = points else {
        for (entity, _, _) in &mut markers {
            commands.entity(entity).despawn();
        }
        return;
    };
    let Some(assets) = assets else {
        // First enabled frame: build the shared marker assets once;
        // markers spawn on the next frame.
        let mesh = match Sphere::new(1.0).mesh().ico(2) {
            Ok(mesh) => meshes.add(mesh),
            Err(_) => meshes.add(Sphere::new(1.0).mesh().uv(12, 8)),
        };
        commands.insert_resource(OrbitMarkerAssets {
            mesh,
            material: materials.add(StandardMaterial {
                base_color: Color::srgb(0.2, 1.0, 0.9),
                unlit: true,
                ..default()
            }),
        });
        return;
    };
    // Marker radius: a small fraction of the farthest sample's
    // distance from the local origin, floored and capped so markers
    // stay findable at any orbit size.
    let a = points.iter().map(|p| p.length()).fold(0.0f32, f32::max);
    let radius = (a * 0.004).clamp(1000.0, 1.0e6);
    let mut seen = std::collections::HashSet::new();
    for (entity, mut transform, marker) in &mut markers {
        if marker.index < points.len() {
            seen.insert(marker.index);
            transform.translation = points[marker.index];
            transform.scale = Vec3::splat(radius);
            transform.rotation = Quat::IDENTITY;
        } else {
            commands.entity(entity).despawn();
        }
    }
    for index in 0..points.len() {
        if !seen.contains(&index) {
            commands.spawn((
                PredictedOrbit { index },
                Mesh3d(assets.mesh.clone()),
                MeshMaterial3d(assets.material.clone()),
                Transform::from_translation(points[index]).with_scale(Vec3::splat(radius)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circular_orbit_points_stay_at_orbital_radius() {
        let mass = 1.0e27;
        let radius = 1.0e8;
        let circular_speed = (G * mass / radius).sqrt();
        let origin = FrameOrigin::default();
        let points = predicted_orbit_points(
            Vec3d::new(radius, 0.0, 0.0),
            Vec3d::new(0.0, circular_speed, 0.0),
            Vec3d::ZERO,
            Vec3d::ZERO,
            mass,
            &origin,
        )
        .expect("circular orbit must be bound");
        assert_eq!(points.len(), ORBIT_POINT_COUNT);
        for p in &points {
            assert!(
                (p.length() - radius as f32).abs() < radius as f32 * 1.0e-4,
                "point {p:?} not at orbital radius"
            );
        }
        // E = 0 anchors on the ship for the near-circular case.
        assert!((points[0] - Vec3::new(radius as f32, 0.0, 0.0)).length() < 1.0);
    }

    #[test]
    fn helper_node_filter_matches_viewer_rule() {
        for helper in [
            "Collision",
            "Collision_Bow",
            "Collision_AirlockDoor_01",
            "Trigger",
            "Trigger_Zone",
            "Airlock_01_Light_Unsafe",
            "X_Light_UnsafeY",
        ] {
            assert!(is_helper_node(helper), "{helper} should be hidden");
        }
        for visible in [
            "CommonResolve",
            "Bridge",
            "CollisionX",
            "TriggerX",
            "Airlock_01_Light_Safe",
            "EngineLight_1",
            "MainEngines",
        ] {
            assert!(!is_helper_node(visible), "{visible} should stay visible");
        }
    }

    #[test]
    fn ship_model_child_scale_gives_20_to_40_m_ship() {
        // Native longest extent 244.8, parent visual scale 5 m
        // (ship radius 20 * 0.25): world length = 5 * scale * 244.8.
        let world_length = 5.0 * SHIP_MODEL_CHILD_SCALE * 244.8;
        assert!(
            (20.0..=40.0).contains(&world_length),
            "world length {world_length} m outside 20-40 m target"
        );
    }

    #[test]
    fn hyperbolic_state_has_no_predicted_orbit() {
        let origin = FrameOrigin::default();
        assert!(
            predicted_orbit_points(
                Vec3d::new(1.0e8, 0.0, 0.0),
                Vec3d::new(0.0, 1.0e6, 0.0), // far above escape speed
                Vec3d::ZERO,
                Vec3d::ZERO,
                1.0e27,
                &origin,
            )
            .is_none()
        );
    }
}

/// First `Update` system: stamp the frame start for [`PerfStats`].
fn record_frame_start(mut perf: ResMut<PerfStats>) {
    perf.begin_frame();
}

/// Last `Update` system before `bench_tick`: fold the elapsed frame
/// time into the rolling [`PerfStats`] windows.
fn record_frame(mut perf: ResMut<PerfStats>) {
    perf.record_frame();
}

/// `--bench` driver: when the current phase (warm-up, then warp 1x
/// and 10x) has run for its wall-time budget, bank a summary of the
/// rolling [`PerfStats`] window, reset the stats, and move on. After
/// the last phase, print the table and exit 0. No-op in normal play.
fn bench_tick(
    mut bench: ResMut<BenchConfig>,
    mut perf: ResMut<PerfStats>,
    mut config: ResMut<SimConfig>,
) {
    if !bench.active || !bench.phase_done() {
        return;
    }
    if bench.is_warmup() {
        info!(
            "--bench warm-up done ({} s); discarding {} frames",
            bench.phase_duration_secs(),
            perf.frames()
        );
    } else if let Some(warp) = bench.current_warp() {
        let duration_secs = bench.phase_duration_secs();
        let summary = perf.summary();
        bench.results.push(perf_harness::BenchPhaseResult {
            warp,
            duration_secs,
            summary,
        });
    }
    perf.reset();
    bench.advance();
    // After advancing, phase_index > warps.len() means every measured
    // phase has run (checking is_last_phase() here would exit before
    // the final phase ever ran).
    if bench.phase_index > bench.warps.len() {
        bench.print_table();
        std::process::exit(0);
    }
    if let Some(warp) = bench.current_warp() {
        config.warp = warp;
        config.paused = false;
        config.accumulator = 0.0;
        info!(
            "--bench phase: warp {}x for {} s",
            warp,
            bench.phase_duration_secs()
        );
    }
}

fn update_hud(
    time: Res<Time>,
    state: Res<PhysicsState>,
    config: Res<SimConfig>,
    mut control: ResMut<ShipControl>,
    mut text: Single<&mut Text>,
    perf: Res<PerfStats>,
) {
    // Transient messages (e.g. impact respawns) expire on real time,
    // even while the HUD itself is hidden.
    if control.message_time > 0.0 {
        control.message_time -= time.delta_secs();
    }
    if !control.show_hud {
        text.0 = String::new();
        return;
    }
    let Some(ship) = state.world.bodies.iter().find(|b| b.kind == Kind::Ship) else {
        text.0 = String::new();
        return;
    };
    // Ship speed relative to the nearest other body (the parking-orbit
    // planet at spawn), not the barycentric speed: the latter is mostly
    // the planet's orbital velocity about the binary and reads as
    // ~280 km/s for a ship that is barely moving locally.
    let (nearest_name, rel_speed) = state
        .world
        .bodies
        .iter()
        .filter(|b| b.kind != Kind::Ship)
        .min_by(|a, b| {
            let da = (a.position - ship.position).length_squared();
            let db = (b.position - ship.position).length_squared();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|nearest| {
            (
                nearest.name.clone(),
                (ship.velocity - nearest.velocity).length(),
            )
        })
        .unwrap_or_else(|| ("none".into(), ship.velocity.length()));
    let barycentric_speed = ship.velocity.length();
    text.0 = format!(
        "Stellar pocket system - bodies: {}  warp: {}x  {}\n\
         speed rel. to {}: {:.0} m/s (barycentric {:.0} m/s, {:.4} c)  sim t: {:.0} s\n\
         FPS: {:.1} (rolling 60)  frame: {:.2} ms (p95 {:.2})  physics: {:.2} ms (p95 {:.2})\n\
         Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost   1-4: warp   P: pause   O: orbit lines on/off",
        state.world.bodies.len(),
        config.warp,
        if config.paused { "PAUSED" } else { "" },
        nearest_name,
        rel_speed,
        barycentric_speed,
        barycentric_speed / stellar_engine::physics::C,
        state.world.sim_time_s,
        perf.fps(),
        perf.mean_frame_ms(),
        perf.p95_frame_ms(),
        perf.mean_physics_ms(),
        perf.p95_physics_ms(),
    );
    if control.message_time > 0.0 {
        text.0.push_str(&format!("\n{}", control.message));
    }
}

fn handle_screenshot(
    mut commands: Commands,
    time: Res<Time>,
    mut request: ResMut<ScreenshotRequest>,
    capturing: Query<Entity, With<Capturing>>,
) {
    let Some(path) = request.path.clone() else {
        return;
    };
    if !request.taken {
        request.delay_s -= time.delta_secs();
        if request.delay_s <= 0.0 {
            request.taken = true;
            commands
                .spawn(Screenshot::primary_window())
                .observe(save_to_disk(path));
        }
        return;
    }
    // The save is asynchronous (observer runs on a later frame); only exit
    // once the capture has fully finished, or the PNG is lost.
    if capturing.is_empty() {
        std::process::exit(0);
    }
}
