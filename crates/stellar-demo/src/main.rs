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
//! - --screenshot PATH: capture one frame after ~3 s and exit.

mod system;

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Capturing, Screenshot, save_to_disk};
use bevy::window::{CursorGrabMode, CursorOptions, WindowResolution};
use stellar_engine::physics::{Kind, StepConfig, Vec3d};
use stellar_engine::render::{
    BodyRenderPlugin, FrameOrigin, LightingPlugin, PhysicsState, StarfieldPlugin,
    body_render::sync_body_transforms,
};
use system::{build_pocket_system, recommended_softening};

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
    /// Barycentric state at spawn, for impact respawn (wired in M3).
    #[allow(dead_code)]
    spawn_position: Vec3d,
    #[allow(dead_code)]
    spawn_velocity: Vec3d,
    mouse_captured: bool,
    show_hud: bool,
}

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

    let world = build_pocket_system();
    let softening = recommended_softening(&world);
    let ship = world
        .bodies
        .iter()
        .find(|b| b.kind == Kind::Ship)
        .expect("system defines a ship");
    let (spawn_position, spawn_velocity) = (ship.position, ship.velocity);

    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Stellar — Pocket System".into(),
                resolution: WindowResolution::new(1280, 720),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(PhysicsState::new(world))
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
            orientation: Quat::IDENTITY,
            spawn_position,
            spawn_velocity,
            mouse_captured: false,
            show_hud: true,
        })
        .insert_resource(ScreenshotRequest {
            path: screenshot_path,
            taken: false,
            delay_s: 3.0,
        })
        .add_plugins((BodyRenderPlugin, StarfieldPlugin, LightingPlugin))
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                handle_input,
                step_physics,
                recenter_on_ship,
                update_camera.after(sync_body_transforms),
                update_hud,
                handle_screenshot,
            ),
        )
        .run();
}

fn setup(mut commands: Commands) {
    // Camera: local-frame, far plane far beyond the whole pocket system so
    // distant bodies are never frustum-culled by the default far=1000.
    commands.spawn((
        Camera3d::default(),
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

/// Mouse look + warp/pause keys. Ship attitude is kinematic; thrust is
/// applied as `external_accel` in `step_physics`.
fn handle_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cursor: Single<&mut CursorOptions>,
    mut control: ResMut<ShipControl>,
    mut config: ResMut<SimConfig>,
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
    if keys.just_pressed(KeyCode::KeyH) {
        control.show_hud = !control.show_hud;
    }
}

/// Fixed-step physics with time warp. Ship thrust is set as
/// `external_accel` for each substep (the integrator consumes it).
fn step_physics(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    control: Res<ShipControl>,
) {
    if config.paused {
        return;
    }
    config.accumulator += time.delta_secs() as f64 * config.warp;
    let mut steps = 0;
    while config.accumulator >= SUBSTEP && steps < MAX_SUBSTEPS_PER_FRAME {
        apply_thrust(&mut state, &keys, &control);
        state.world.step(SUBSTEP, &config.step);
        config.accumulator -= SUBSTEP;
        steps += 1;
    }
    if steps == MAX_SUBSTEPS_PER_FRAME && config.accumulator >= SUBSTEP {
        // Drop the backlog rather than spiral; warp is effectively clamped.
        config.accumulator = 0.0;
    }
}

/// Thrust along the ship's attitude axes: W/S forward, A/D strafe, R/F up.
/// No drag, no terminal velocity, no speed cap — pure Newtonian acceleration.
fn apply_thrust(state: &mut ResMut<PhysicsState>, keys: &ButtonInput<KeyCode>, control: &ShipControl) {
    let Some(ship_index) = state
        .world
        .bodies
        .iter()
        .position(|b| b.kind == Kind::Ship)
    else {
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
    state.world.bodies[ship_index].external_accel = Vec3d::new(
        rotated.x as f64,
        rotated.y as f64,
        rotated.z as f64,
    ) * THRUST
        * boost;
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
    // Chase camera: 40 m behind (ship forward is +Z) and 12 m above
    // the ship (ship radius 20 m).
    let forward = control.orientation * Vec3::Z;
    let up = control.orientation * Vec3::Y;
    camera.translation = ship_local - forward * 40.0 + up * 12.0;
    camera.look_at(ship_local, up);
}

fn update_hud(
    state: Res<PhysicsState>,
    config: Res<SimConfig>,
    control: Res<ShipControl>,
    mut text: Single<&mut Text>,
) {
    if !control.show_hud {
        text.0 = String::new();
        return;
    }
    let Some(ship) = state.world.bodies.iter().find(|b| b.kind == Kind::Ship) else {
        text.0 = String::new();
        return;
    };
    let speed = ship.velocity.length();
    text.0 = format!(
        "Stellar pocket system — bodies: {}  warp: {}x  {}\n\
         Ship speed: {:.0} m/s  ({:.4} c)  sim t: {:.0} s\n\
         Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost   1-4: warp   P: pause",
        state.world.bodies.len(),
        config.warp,
        if config.paused { "PAUSED" } else { "" },
        speed,
        speed / stellar_engine::physics::C,
        state.world.sim_time_s,
    );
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
