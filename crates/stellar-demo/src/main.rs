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
use stellar_engine::physics::collision::earliest_impact;
use stellar_engine::physics::{BodyId, Kind, StepConfig, Vec3d};
use stellar_engine::render::{
    BodyRenderPlugin, FrameOrigin, LightingPlugin, PhysicsState, StarfieldPlugin,
    body_render::sync_body_transforms,
    lighting::{StarLightProfile, StarLightProfiles},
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
        .add_plugins(DefaultPlugins.set(WindowPlugin {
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
        }))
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
/// After each substep, the (now current) state is used as the start of
/// the next substep for a swept ship-impact check; see
/// [`respawn_on_impact`] for the response policy.
fn step_physics(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PhysicsState>,
    mut config: ResMut<SimConfig>,
    mut control: ResMut<ShipControl>,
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
    config.accumulator += time.delta_secs() as f64 * config.warp;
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

fn update_hud(
    time: Res<Time>,
    state: Res<PhysicsState>,
    config: Res<SimConfig>,
    mut control: ResMut<ShipControl>,
    mut text: Single<&mut Text>,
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
        .map(|nearest| (nearest.name.clone(), (ship.velocity - nearest.velocity).length()))
        .unwrap_or_else(|| ("none".into(), ship.velocity.length()));
    let barycentric_speed = ship.velocity.length();
    text.0 = format!(
        "Stellar pocket system - bodies: {}  warp: {}x  {}\n\
         speed rel. to {}: {:.0} m/s (barycentric {:.0} m/s, {:.4} c)  sim t: {:.0} s\n\
         Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost   1-4: warp   P: pause",
        state.world.bodies.len(),
        config.warp,
        if config.paused { "PAUSED" } else { "" },
        nearest_name,
        rel_speed,
        barycentric_speed,
        barycentric_speed / stellar_engine::physics::C,
        state.world.sim_time_s,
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
