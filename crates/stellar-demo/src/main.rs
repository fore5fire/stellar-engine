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
//! - F5: quicksave. F9: quickload (saves/quicksave.json).
//! - Shift+1..9: save manual slot 1..9 (saves/manual-01.json .. manual-09.json).
//!   Alt+1..9: load manual slot 1..9. (Shift+1..4 also set warp 1..4x,
//!   as 1-4 are warp keys; the save still happens.)
//! - Docking: fly within a station dock port's capture gates (distance,
//!   relative speed, approach angle) and hold for its dwell time; the
//!   ship docks and an autosave is written. Backspace undocks.
//! - Gamepad (Xbox layout, first connected pad): left stick strafe / up,
//!   triggers forward / reverse, right stick look, DPad warp, Start pause.
//! - O: toggle predicted orbit lines (on by default): the ship's
//!   two-body orbit about its nearest massive body, drawn as markers.
//! - --screenshot PATH: capture one frame after ~3 s and exit.

mod airlock;
mod airlock_hud;
mod audio;
mod bindings_input;
mod biomes;
mod boarding;
mod boarding_hud;
mod combat_feedback;
mod dialogue;
mod economy;
mod eva;
mod factions;
mod formations;
mod guidance;
mod hud_nav;
mod hud_widgets;
mod intent;
mod intent_gamepad;
mod life_support;
mod localization;
mod mining;
mod mining_physics;
mod net_client;
mod npc;
mod perf_harness;
mod quests;
mod save;
mod scanning;
mod star_profiles;
mod station;
mod station_visual;
mod surface_walk;
mod suit_hud;
mod system;
mod terrain;
mod terrain_biomes;
mod terrain_chunks;
mod terrain_mesh;
mod terrain_minimap;
mod textures;
mod vehicle_hud;
mod vehicles;

use intent::{
    ShipIntent, apply_intent, apply_thrust, keyboard_intent, mouse_capture, mouse_intent,
    reset_intent,
};
use intent_gamepad::{ActiveGamepad, GamepadIntentConfig, gamepad_intent, track_active_gamepad};
use perf_harness::{BenchConfig, PerfStats};
use save::{SaveManager, handle_quicksave};
use station::{StationSpec, build_station_orbit};
use station_visual::build_station_mesh;

#[cfg(test)]
#[path = "asset_tests.rs"]
mod asset_tests;

use bevy::asset::LoadState;
use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::gltf::Gltf;
use bevy::prelude::*;
use bevy::render::view::Msaa;
use bevy::render::view::screenshot::{Capturing, Screenshot, save_to_disk};
use bevy::window::WindowResolution;
use stellar_engine::dock::{DockPlugin, DockPortDefinition, DockPorts, DockState, relative_nav};
use stellar_engine::physics::{
    BodyId, CollisionFilter, ContactConfig, G, Kind, StepConfig, Vec3d, advance_with_contacts,
};
use stellar_engine::render::{
    BodyRenderPlugin, BodyVisual, FrameOrigin, LightingPlugin, PhysicsState, StarfieldPlugin,
    body_render::sync_body_transforms,
    lighting::{StarLightProfile, StarLightProfiles},
};
use stellar_scripting::{CompiledScripts, ScriptEngine, ScriptState, ScriptingPlugin};
use system::{MIN_GRAVITATING_MASS, build_pocket_system, recommended_softening};

/// Number of marker points sampled along the predicted orbit.
const ORBIT_POINT_COUNT: usize = 64;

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

/// Demo-side docking state for the single station spawned at startup.
///
/// Holds the station's [`BodyId`] and the [`StationSpec`] it was built
/// from (ports, capture gates) plus the capture state machine's dwell
/// accumulation and the currently docked port (if any). Kept separate
/// from `ShipControl` so `save.rs`'s snapshot section is untouched.
#[derive(Resource)]
struct StationRuntime {
    station_id: BodyId,
    spec: StationSpec,
    /// Port whose instantaneous capture gates are currently satisfied.
    dwell_port: Option<usize>,
    /// Continuous seconds the gates have held for `dwell_port`.
    dwell_s: f64,
    /// Port the ship is docked at, if `DockState` holds the ship.
    docked_port: Option<usize>,
    /// Whether the procedural station visual has been attached.
    visual_attached: bool,
}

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

/// Temperature-driven preset for one star body: the module's
/// `StarProfile::astraea` (8500 K, 6.0e6 m) / `StarProfile::vesper`
/// (4200 K, 3.2e6 m) presets by name, or the 5800 K
/// `StarProfile::fallback` at the body's own radius for unprofiled
/// stars. The module exposes no `default_profiles()` collection, so
/// this name match is the equivalent construction.
fn temperature_profile_for(star: &stellar_engine::physics::Body) -> star_profiles::StarProfile {
    match star.name.as_str() {
        "Astraea" => star_profiles::StarProfile::astraea(),
        "Vesper" => star_profiles::StarProfile::vesper(),
        _ => star_profiles::StarProfile::fallback(star.radius),
    }
}

/// Convert a temperature-derived [`star_profiles::StarProfile`] into
/// the engine `StarLightProfile` consumed by the lighting rig
/// (`sync_star_lights` / `reconcile_body_visuals`).
///
/// Colour and disc emissive are derived from the profile's
/// temperature via Helland: `color_linear_normalized` (max channel
/// pinned to 1.0, as required for a `DirectionalLight` multiplier)
/// and `disc_emissive_linear` (same chromaticity at the compressed
/// `P(T)` disc peak, research §4.3) — no hard-coded tints.
///
/// Luminosity uses the research §4.2 presentation-compressed
/// Stefan–Boltzmann scaling (`from_temperature_compressed`,
/// `p = 0.35` with the `K(T)` efficacy table) rather than the
/// preset's uncompressed `luminosity_cd`: the raw `R²T⁴` ratio is
/// 59:1, which would make Vesper ~12x dimmer than authored
/// (1.27e20 cd vs 1.5e21 cd) and break the EV15 lux calibration.
/// The compressed form is still a function of `(T, R)` only —
/// Astraea reproduces its 7.5e21 cd anchor exactly and Vesper lands
/// at ~1.4e21 cd, within 10% of the authored value — so intensity
/// is temperature-driven without hand-authored numbers.
fn light_profile_from_temperature(profile: &star_profiles::StarProfile) -> StarLightProfile {
    let (r, g, b) = profile.color_linear_normalized();
    let (emissive_r, emissive_g, emissive_b) = profile.disc_emissive_linear();
    let compressed = star_profiles::StarProfile::from_temperature_compressed(
        profile.name.clone(),
        profile.temperature_k,
        profile.radius_m,
    );
    StarLightProfile {
        luminous_intensity_cd: compressed.luminosity_cd,
        color: Color::linear_rgba(r, g, b, 1.0),
        emissive: LinearRgba::rgb(emissive_r, emissive_g, emissive_b),
    }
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
    // Per-star light profiles, keyed by BodyId and matched by name so
    // insertion order cannot matter. Temperatures/luminosities come
    // from the demo `star_profiles` presets (Astraea 8500 K, Vesper
    // 4200 K, 5800 K fallback); the engine `StarLightProfile`s are
    // derived from them in `light_profile_from_temperature`, so no
    // colour or intensity is hard-coded here.
    let mut star_profiles = StarLightProfiles::default();
    for star in world.bodies.iter().filter(|b| b.kind == Kind::Star) {
        let temperature_profile = temperature_profile_for(star);
        star_profiles.insert(
            star.id,
            light_profile_from_temperature(&temperature_profile),
        );
    }

    // Station: one procedural station in low orbit about the innermost
    // planet (smallest barycentric distance, as for the spawn aim).
    // Added to the world before `PhysicsState` so `reconcile_body_visuals`
    // spawns its `BodyVisual` like any other body; `DockPorts` and the
    // procedural visual are wired in Startup / Update below. The ship
    // borrow above is dead by here, so `world` can become mutable.
    let mut world = world;
    let station_spec = StationSpec {
        // Demo framing: place the station slightly inside the ship's
        // parking orbit (5.9 vs 6.0 planetary radii) at the SAME phase
        // as the ship. That puts it ~24 km ahead along the ship ->
        // planet view line, so it is inside the opening chase-cam
        // frustum and large enough to recognise (~45 px), instead of a
        // sub-pixel dot hundreds of km away or a tangential offset
        // outside the frame.
        orbit_radius_radii: 5.9,
        mean_anomaly: 0.9,
        radius: 300.0,
        // Port on the +X hull surface, just outside the 300 m radius;
        // contact parking (320 m from centre) leaves the ship ~30 m
        // from the port, inside the 100 m capture gate.
        ports: vec![station::DockPort {
            local_offset: Vec3d::new(350.0, 0.0, 0.0),
            max_distance: 100.0,
            ..Default::default()
        }],
        ..StationSpec::default()
    };
    let innermost_planet = world
        .bodies
        .iter()
        .filter(|b| b.kind == Kind::Planet)
        .min_by(|a, b| {
            a.position
                .length_squared()
                .partial_cmp(&b.position.length_squared())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .expect("system defines planets")
        .clone();
    let station_id = world.add(build_station_orbit(&innermost_planet, &station_spec));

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
        .insert_resource(StationRuntime {
            station_id,
            spec: station_spec,
            dwell_port: None,
            dwell_s: 0.0,
            docked_port: None,
            visual_attached: false,
        })
        .insert_resource(GamepadIntentConfig::default())
        .insert_resource(ActiveGamepad::default())
        .insert_resource(ShipIntent::default())
        .insert_resource(PerfStats::default())
        .insert_resource(BenchConfig::new(bench_active, bench_duration_secs))
        // No explicit glTF plugin: `DefaultPlugins` already adds
        // `bevy_gltf::GltfPlugin` under the `3d` feature (verified in
        // bevy_internal 0.20.1 `default_plugins.rs`; the workspace
        // enables `3d` for `bevy`). Adding it again would be a duplicate.
        // ScriptingPlugin has no script-directory config: it loads the
        // `scripts/` folder relative to the AssetPlugin root. The
        // AssetPlugin above (CARGO_MANIFEST_DIR/assets) is added first
        // via DefaultPlugins, so the plugin keeps it and scripts live
        // in `crates/stellar-demo/assets/scripts/`.
        .add_plugins((
            BodyRenderPlugin,
            StarfieldPlugin,
            LightingPlugin,
            DockPlugin,
            ScriptingPlugin,
            // DefaultPlugins already includes Bevy's AudioPlugin because
            // the workspace enables Bevy's `audio` feature. Register the
            // procedural content assets and engine mixing policy after it.
            audio::AudioPlugin,
            stellar_engine::audio::AudioPlugin,
        ))
        .add_systems(Startup, (setup, load_ship_model, populate_dock_ports))
        .add_systems(
            Update,
            (
                record_frame_start,
                // Run newly compiled / reloaded scripts before the
                // input chain so staged ScriptState effects (thrust
                // scale) are visible to step_physics this frame.
                run_scripts,
                // Input chain (intent.rs): reset frame-scoped intent,
                // producers write it, apply_intent consumes attitude +
                // edges once, quicksave sees the pre-step boundary
                // state, then step_physics steps with the frozen intent.
                (
                    reset_intent,
                    (mouse_capture, keyboard_intent, mouse_intent, gamepad_intent),
                    apply_intent,
                    handle_quicksave,
                    handle_manual_slots,
                    step_physics,
                    update_docking,
                )
                    .chain(),
                track_active_gamepad,
                recenter_on_ship,
                attach_ship_model,
                attach_station_visual,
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

/// Authors the station's dock ports into the engine [`DockPorts`]
/// registry (Startup, after `DockPlugin` initialised it empty).
/// Port ids are 1-based in spec order; offsets are the spec's
/// carrier-local `local_offset`s, so `reconcile_dock_port_markers`
/// places a marker at each port every frame.
fn populate_dock_ports(station: Res<StationRuntime>, mut registry: ResMut<DockPorts>) {
    for (index, port) in station.spec.ports.iter().enumerate() {
        registry.add_port(
            station.station_id,
            DockPortDefinition::new(index as u64 + 1, port.local_offset),
        );
    }
    info!(
        "authored {} dock port(s) for station BodyId({})",
        station.spec.ports.len(),
        station.station_id.0
    );
}

/// Spawns the station's procedural visual (ring/hub/spokes/panels/
/// port markers, via `station_visual::build_station_mesh`) as children
/// of the station's `BodyVisual`, once that visual exists.
///
/// The meshes are unit-space (1.0 = spec radius) and the parent
/// visual is scaled by `visual_scale` = the station radius, so the
/// children take identity scale and inherit the radius — applying
/// `station_visual_scale` on top would double-scale. The parent's
/// procedural sphere material is removed (its `Mesh3d` is kept, as
/// `sync_body_transforms` requires it) so the sphere does not hide
/// the station inside it.
fn attach_station_visual(
    mut commands: Commands,
    mut station: ResMut<StationRuntime>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    visuals: Query<(Entity, &BodyVisual)>,
) {
    if station.visual_attached {
        return;
    }
    let Some((entity, _)) = visuals.iter().find(|(_, v)| v.id == station.station_id) else {
        return; // reconcile_body_visuals has not spawned it yet
    };
    let parts = build_station_mesh(&station.spec);
    let part_count = parts.len();
    station.visual_attached = true;
    commands.entity(entity).with_children(|parent| {
        for (mesh, material) in parts {
            parent.spawn((
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(materials.add(material)),
                Transform::from_scale(Vec3::splat(1.0)),
            ));
        }
    });
    commands
        .entity(entity)
        .remove::<MeshMaterial3d<StandardMaterial>>();
    info!(
        "attached procedural station visual ({} parts) to BodyId({})",
        part_count, station.station_id.0
    );
}

/// Manual save slots: Shift+Digit1..9 saves, Alt+Digit1..9 loads
/// `SaveManager` manual slots 1..9 (`saves/manual-0N.json`). Runs at
/// the pre-step boundary like `handle_quicksave`, so captures see
/// zero unconsumed thrust. `--bench` owns state and skips both.
fn handle_manual_slots(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
    bench: Res<BenchConfig>,
) {
    if bench.active {
        return;
    }
    let digit = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ]
    .iter()
    .position(|key| keys.just_pressed(*key))
    .map(|index| index + 1);
    let Some(slot) = digit else { return };
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let alt = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);
    let manager = SaveManager::new(std::path::Path::new("saves"));
    if shift {
        match manager.save_slot(slot, &state, &config, &control) {
            Ok(_) => {
                control.message = format!("Saved to slot {slot}");
                control.message_time = 3.0;
            }
            Err(err) => {
                control.message = format!("Save slot {slot} failed: {err}");
                control.message_time = 5.0;
            }
        }
    } else if alt {
        match manager.load_slot(slot, &mut state, &mut config, &mut control) {
            Ok(_) => {
                control.message = format!("Loaded slot {slot}");
                control.message_time = 3.0;
            }
            Err(err) => {
                control.message = format!("Load slot {slot} failed: {err}");
                control.message_time = 5.0;
            }
        }
    }
}

/// Docking state machine, run after `step_physics` each frame.
///
/// Not docked: evaluate every port's instantaneous capture gates
/// (`DockPort::evaluate_capture`) for the ship; while the same port
/// stays ready, accumulate dwell. At the port's `dwell_time_s`, call
/// `DockState::dock_at` (presentation) and pin the ship's physics
/// state to the port (position/velocity matched to the station,
/// thrust zeroed), then autosave. Docked: keep the ship pinned each
/// frame; Backspace undocks (`DockState::undock`) and separates the
/// ship along the port's forward at 5 m/s relative to the station.
fn update_docking(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
    mut dock_state: ResMut<DockState>,
    mut station: ResMut<StationRuntime>,
    bench: Res<BenchConfig>,
) {
    if bench.active {
        return;
    }
    let Some(ship_id) = state
        .world
        .bodies
        .iter()
        .find(|b| b.kind == Kind::Ship)
        .map(|b| b.id)
    else {
        return;
    };
    let Some(station_body) = state.body(station.station_id).cloned() else {
        return;
    };
    if let Some(port_index) = station.docked_port {
        let Some(port) = station.spec.ports.get(port_index).cloned() else {
            station.docked_port = None;
            return;
        };
        if keys.just_pressed(KeyCode::Backspace) {
            dock_state.undock(ship_id);
            station.docked_port = None;
            if let Some(ship) = state.world.get_mut(ship_id) {
                ship.velocity = station_body.velocity + port.forward * 5.0;
                ship.external_accel = Vec3d::ZERO;
            }
            control.message = format!("Undocked from {}", port.name);
            control.message_time = 5.0;
            return;
        }
        // Pinned: ride the station until undock. Zeroing
        // `external_accel` keeps the state at a step boundary.
        if let Some(ship) = state.world.get_mut(ship_id) {
            ship.position = station_body.position + port.local_offset;
            ship.velocity = station_body.velocity;
            ship.external_accel = Vec3d::ZERO;
        }
        return;
    }
    let Some(ship) = state.world.get(ship_id).cloned() else {
        return;
    };
    let ready = station
        .spec
        .ports
        .iter()
        .position(|port| port.capture_ready(&station_body, ship.position, ship.velocity));
    let Some(port_index) = ready else {
        station.dwell_port = None;
        station.dwell_s = 0.0;
        return;
    };
    if station.dwell_port == Some(port_index) {
        station.dwell_s += time.delta_secs() as f64;
    } else {
        station.dwell_port = Some(port_index);
        station.dwell_s = time.delta_secs() as f64;
    }
    let port = station.spec.ports[port_index].clone();
    if station.dwell_s < port.dwell_time_s {
        return;
    }
    dock_state.dock_at(ship_id, station.station_id, port.local_offset);
    station.docked_port = Some(port_index);
    station.dwell_port = None;
    station.dwell_s = 0.0;
    if let Some(ship) = state.world.get_mut(ship_id) {
        ship.position = station_body.position + port.local_offset;
        ship.velocity = station_body.velocity;
        ship.external_accel = Vec3d::ZERO;
    }
    control.message = format!("Docked at {} {}", station_body.name, port.name);
    control.message_time = 5.0;
    info!(
        "docked ship BodyId({}) at {} {} (BodyId({}))",
        ship_id.0, station_body.name, port.name, station.station_id.0
    );
    match SaveManager::new(std::path::Path::new("saves")).autosave(&state, &config, &control) {
        Ok(info) => info!(
            "autosaved on dock to {} (sim t {:.0} s)",
            info.file,
            info.sim_time_s.unwrap_or(0.0)
        ),
        Err(err) => warn!("autosave on dock failed: {err}"),
    }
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
                // Brighter and placed above/behind the ship (toward the
                // chase camera) so the camera-facing hull is lit; the
                // previous below-and-behind offset left the visible
                // faces in shadow.
                intensity: 120_000_000.0,
                range: 300.0,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_xyz(0.0, 2.0, -4.0),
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

/// Shared contact configuration for the demo: fully inelastic
/// (stop/slide), body-body merge on, default hysteresis. Built once;
/// `advance_with_contacts` borrows it per substep.
fn contact_config() -> &'static ContactConfig {
    static CONFIG: std::sync::OnceLock<ContactConfig> = std::sync::OnceLock::new();
    CONFIG.get_or_init(ContactConfig::default)
}

/// Shared collision filter for the demo: ships collide with bodies,
/// bodies merge/collide with each other, ships do not collide with
/// each other (single ship). Built once; borrowed per substep.
fn contact_filter() -> &'static CollisionFilter {
    static FILTER: std::sync::OnceLock<CollisionFilter> = std::sync::OnceLock::new();
    FILTER.get_or_init(CollisionFilter::default)
}

/// Fixed-step physics with time warp. Ship thrust is set as
/// `external_accel` for each substep from the frame-frozen
/// [`ShipIntent`] (see `intent.rs`; the integrator consumes it), and
/// each substep advances through the physics-owned contact solver
/// ([`advance_with_contacts`], ADR-0006 §1) instead of `world.step`
/// plus a predictive respawn. A ship contact therefore stops/slides
/// in place and reports a HUD message; respawn survives only as the
/// inside-a-body fallback in [`respawn_if_inside`].
/// Runs every compiled script whenever `ScriptingPlugin` swaps in a
/// new registry (initial load or a validate-then-swap reload), so
/// script bindings stage their effects in `ScriptState` instead of
/// running only at compile time. Runtime errors are logged and never
/// panic. `CompiledScripts` is replaced via commands, so a reload
/// may take effect one frame after `poll_script_events`.
fn run_scripts(
    state: Res<PhysicsState>,
    mut script_state: ResMut<ScriptState>,
    engine: Res<ScriptEngine>,
    compiled: Res<CompiledScripts>,
) {
    if compiled.0.is_empty() || !compiled.is_changed() {
        return;
    }
    // Scripts read simulation time only (ADR-0013 D4/D5), never wall
    // clock: sync the clock from the physics state before running.
    script_state.set_time(state.world.sim_time_s);
    for name in compiled.0.names().collect::<Vec<_>>() {
        match compiled.0.run(&engine.engine, name) {
            Ok(()) => info!("script reloaded: {name}"),
            Err(err) => warn!("stellar-scripting: failed to run script {name}: {err}"),
        }
    }
    for msg in script_state.drain_logs() {
        info!("script: {msg}");
    }
    // Markers are drained so they cannot accumulate unboundedly; the
    // demo does not render staged markers yet (one staged effect —
    // thrust scale — proves the pipeline).
    let markers = script_state.drain_markers();
    if !markers.is_empty() {
        info!(
            "script: {} marker spawn(s) staged (not yet rendered)",
            markers.len()
        );
    }
}

fn step_physics(
    time: Res<Time>,
    intent: Res<ShipIntent>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
    mut perf: ResMut<PerfStats>,
    script_state: Option<Res<ScriptState>>,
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
    // Time only the substep loop (thrust + contact advance);
    // the accumulator update and backlog drop are bookkeeping,
    // not physics.
    // Staged script effect (DEFER): scripts only record into
    // ScriptState; the staged thrust scale is applied here, at the
    // substep boundary, by scaling the `external_accel` that
    // `apply_thrust` sets (apply_thrust itself lives in intent.rs and
    // stays script-agnostic). Read once per frame, not per substep.
    // `ScriptStateInner::default()` yields 0.0 despite the crate docs
    // saying 1.0, so a non-positive / non-finite value means "no
    // script has staged a scale yet" and falls back to the 1.0 default.
    let script_thrust_scale = script_state
        .as_ref()
        .and_then(|s| s.snapshot())
        .map(|inner| inner.thrust_scale)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0);
    let physics_start = std::time::Instant::now();
    let mut steps = 0;
    while config.accumulator >= SUBSTEP && steps < MAX_SUBSTEPS_PER_FRAME {
        apply_thrust(&mut state, &intent, &control);
        if script_thrust_scale != 1.0 {
            if let Some(ship_id) = ship_id {
                if let Some(ship) = state.world.get_mut(ship_id) {
                    ship.external_accel *= script_thrust_scale;
                }
            }
        }
        let result = advance_with_contacts(
            &mut state.world,
            SUBSTEP,
            &config.step,
            contact_config(),
            contact_filter(),
        );
        if let Some(ship_id) = ship_id {
            for event in &result.events {
                if event.a == ship_id || event.b == ship_id {
                    let other_id = if event.a == ship_id { event.b } else { event.a };
                    let target_name = state
                        .world
                        .get(other_id)
                        .map(|b| b.name.clone())
                        .unwrap_or_else(|| format!("BodyId({})", other_id.0));
                    info!(
                        "ship contact with {target_name} (BodyId({})) at TOI {:.3} s, relative speed {:.0} m/s — velocity damped",
                        other_id.0, event.toi_s, event.relative_speed
                    );
                    control.message = "Contact! Velocity damped".to_string();
                    control.message_time = 5.0;
                }
            }
            respawn_if_inside(&mut state, ship_id, &mut control);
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

/// Fallback respawn, called after each contact substep: if the ship
/// ends the substep *inside* another body (centre separation smaller
/// than the sum of radii), restore the spawn checkpoint and report it.
///
/// This is intentionally a last resort, not the normal response. The
/// contact solver (`advance_with_contacts`) resolves impacts at the
/// time of impact and separates the pair to exactly the sum of radii,
/// so a normal contact never reaches this check — the ship stops and
/// slides instead of teleporting. The fallback exists only for states
/// the solver cannot separate: a saturated substep (resolution cap
/// hit, remainder discarded), a body merged onto the ship, or any
/// future solver path that leaves a penetration. Spawning is the only
/// deterministic recovery that cannot leave the ship stuck inside a
/// collider.
fn respawn_if_inside(state: &mut PhysicsState, ship_id: BodyId, control: &mut ShipControl) {
    let Some(ship) = state.world.get(ship_id) else {
        return;
    };
    let (ship_position, ship_radius) = (ship.position, ship.radius);
    let Some(other) = state.world.bodies.iter().find(|b| {
        b.id != ship_id
            && b.radius.is_finite()
            && b.radius > 0.0
            && (b.position - ship_position).length() < ship_radius + b.radius
    }) else {
        return;
    };
    let target_name = other.name.clone();
    warn!(
        "ship ended a substep inside {target_name} (BodyId({})) — respawning to spawn checkpoint",
        other.id.0
    );
    if let Some(ship) = state.world.get_mut(ship_id) {
        ship.position = control.spawn_position;
        ship.velocity = control.spawn_velocity;
        ship.external_accel = Vec3d::ZERO;
    }
    control.message = format!("Inside {target_name} — respawned to spawn");
    control.message_time = 5.0;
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

    fn test_ship_control() -> ShipControl {
        ShipControl {
            orientation: Quat::IDENTITY,
            spawn_position: Vec3d::new(1.0e8, 0.0, 0.0),
            spawn_velocity: Vec3d::new(0.0, 1000.0, 0.0),
            mouse_captured: false,
            show_hud: true,
            message: String::new(),
            message_time: 0.0,
            show_orbit: true,
        }
    }

    #[test]
    fn respawn_if_inside_only_fires_when_inside_a_body() {
        use stellar_engine::physics::{Body, PhysicsWorld};
        let mut world = PhysicsWorld::new();
        let mut ship = Body::new(BodyId(0), "Ship", Kind::Ship, 1.0, 20.0);
        ship.position = Vec3d::ZERO;
        ship.velocity = Vec3d::new(5.0, 0.0, 0.0);
        let ship_id = world.add(ship);
        let mut planet = Body::new(BodyId(0), "Veyra", Kind::Planet, 1.0e24, 100.0);
        planet.position = Vec3d::new(1000.0, 0.0, 0.0);
        world.add(planet);
        let mut state = PhysicsState::new(world);
        let mut control = test_ship_control();
        // 1000 m apart: not inside, untouched.
        respawn_if_inside(&mut state, ship_id, &mut control);
        assert_eq!(state.world.get(ship_id).unwrap().position, Vec3d::ZERO);
        assert!(control.message.is_empty());
        // Move the ship inside the planet: respawn to the checkpoint.
        state.world.get_mut(ship_id).unwrap().position = Vec3d::new(1005.0, 0.0, 0.0);
        respawn_if_inside(&mut state, ship_id, &mut control);
        let ship = state.world.get(ship_id).unwrap();
        assert_eq!(ship.position, control.spawn_position);
        assert_eq!(ship.velocity, control.spawn_velocity);
        assert!(control.message.contains("respawned"), "{}", control.message);
    }

    #[test]
    fn wired_profiles_are_temperature_driven() {
        // Astraea: 8500 K preset, blue-white (blue-led), anchor intensity.
        let astraea = crate::star_profiles::StarProfile::astraea();
        assert_eq!(astraea.temperature_k, 8500.0);
        let light = light_profile_from_temperature(&astraea);
        assert_eq!(light.luminous_intensity_cd, 7.5e21);
        let (r, g, b) = astraea.color_linear_normalized();
        assert!(b > g && g > r, "8500 K must be blue-led: ({r}, {g}, {b})");
        assert_eq!(light.color.to_linear().red, r);
        assert_eq!(light.color.to_linear().blue, b);
        // Disc emissive shares the chromaticity at the P(T) peak.
        assert!((light.emissive.red - astraea.disc_emissive_linear().0).abs() < f32::EPSILON);

        // Vesper: cool 4200 K companion, red-led, ~5:1 compressed ratio
        // (not the raw 59:1, which would be ~12x dimmer than authored).
        let vesper = crate::star_profiles::StarProfile::vesper();
        assert_eq!(vesper.temperature_k, 4200.0);
        let light = light_profile_from_temperature(&vesper);
        assert!(
            (light.luminous_intensity_cd - 1.5e21).abs() / 1.5e21 < 0.10,
            "vesper intensity {} not within 10% of authored 1.5e21",
            light.luminous_intensity_cd
        );
        let (r, g, b) = vesper.color_linear_normalized();
        assert!(r > g && g > b, "4200 K must be red-led: ({r}, {g}, {b})");

        // Fallback: derived at 5800 K from the given radius.
        let fallback = crate::star_profiles::StarProfile::fallback(3.0e6);
        assert_eq!(fallback.temperature_k, 5800.0);
        let light = light_profile_from_temperature(&fallback);
        assert!(light.luminous_intensity_cd.is_finite() && light.luminous_intensity_cd > 0.0);
    }

    #[test]
    fn temperature_profile_for_matches_presets_by_name() {
        use stellar_engine::physics::{Body, BodyId, Kind};
        let astraea = Body::new(BodyId(0), "Astraea", Kind::Star, 1.0, 6.0e6);
        let vesper = Body::new(BodyId(0), "Vesper", Kind::Star, 1.0, 3.2e6);
        let other = Body::new(BodyId(0), "Unprofiled", Kind::Star, 1.0, 1.0e6);
        assert_eq!(
            temperature_profile_for(&astraea),
            crate::star_profiles::StarProfile::astraea()
        );
        assert_eq!(
            temperature_profile_for(&vesper),
            crate::star_profiles::StarProfile::vesper()
        );
        assert_eq!(
            temperature_profile_for(&other),
            crate::star_profiles::StarProfile::fallback(1.0e6)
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
    dock_state: Res<DockState>,
    station: Res<StationRuntime>,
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
         Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost   1-4: warp   P: pause   O: orbit lines on/off   F5: quicksave   F9: quickload   Shift+1-9: save slot   Alt+1-9: load slot   Backspace: undock",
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
    // Relative-nav to the station when near it (or docked): range,
    // closure (+ = closing), lateral speed, and the closest port's
    // capture gates (distance / relative speed / approach angle).
    if let Some(station_body) = state.body(station.station_id) {
        let nav = relative_nav(ship, station_body);
        if nav.range < 10_000.0 || dock_state.is_docked(ship.id) {
            let closest = station
                .spec
                .ports
                .iter()
                .map(|port| {
                    (
                        port,
                        port.evaluate_capture(station_body, ship.position, ship.velocity),
                    )
                })
                .min_by(|a, b| {
                    a.1.distance
                        .partial_cmp(&b.1.distance)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            match closest {
                Some((port, eval)) => text.0.push_str(&format!(
                    "\n{}: range {:.0} m  closure {:+.1} m/s  lateral {:.1} m/s  | {}: dist {:.1} m (<= {:.1})  rel {:.1} m/s (<= {:.1})  angle {:.1} deg (<= {:.1})  dwell {:.1}/{:.1} s{}",
                    station_body.name, nav.range, nav.closure, nav.lateral,
                    port.name, eval.distance, port.max_distance,
                    eval.relative_speed, port.max_relative_speed,
                    eval.approach_angle_deg, port.max_approach_angle_deg,
                    station.dwell_s, port.dwell_time_s,
                    if dock_state.is_docked(ship.id) { "  DOCKED" } else { "" },
                )),
                None => text.0.push_str(&format!(
                    "\n{}: range {:.0} m  closure {:+.1} m/s  lateral {:.1} m/s",
                    station_body.name, nav.range, nav.closure, nav.lateral
                )),
            }
        }
    }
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
