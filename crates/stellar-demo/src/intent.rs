//! Ship input seam: producers write [`ShipIntent`], one consumer applies it.
//!
//! Implements the Wave 2 (W2.3) refactor from `docs/research/gamepad.md`
//! §3. Input is sampled once per rendered frame, never per physics
//! substep, so look speed and thrust cannot depend on warp or substep
//! count. Producers (`keyboard_intent`, `mouse_intent`) only write the
//! frame-scoped [`ShipIntent`]; `apply_intent` integrates attitude from
//! `attitude_rate` once per frame and resolves the edge actions; then
//! `step_physics` (in `main.rs`) calls [`apply_thrust`] per substep with
//! the frozen intent. No producer or consumer reads `ButtonInput` /
//! `AccumulatedMouseMotion` after `apply_intent`, and `apply_thrust`
//! reads no input types at all.
//!
//! Schedule (see `main.rs`):
//!
//! ```text
//! reset_intent -> (mouse_capture, keyboard_intent, mouse_intent)
//!              -> apply_intent -> handle_quicksave -> step_physics
//! ```
//!
//! `mouse_capture` is a mouse-only cursor side effect (Escape / click);
//! it is not flight intent and a future gamepad producer never touches
//! it. Gamepad production is deferred to v0.3 (the `bevy` `gamepad`
//! feature is not enabled in this wave); the `IntentSource::Gamepad`
//! variant and the [`ShipIntent::merge`] clamp rules are already in
//! place so that producer can be added without touching physics.
//!
//! Keyboard behaviour is identical to the pre-refactor `handle_input`:
//! W/S/A/D/R/F set thrust components to ±1, diagonals are clamped to
//! unit length by `merge` (exactly what the old `dir.normalize()`
//! produced), Shift boosts, mouse look integrates with the same
//! 0.003 px sensitivity and `yaw * orientation * pitch` composition,
//! and 1-4 / P / H / O keep their warp/pause/HUD/orbit meanings.

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions};
use stellar_engine::physics::{Kind, Vec3d};
use stellar_engine::render::PhysicsState;

use crate::perf_harness::BenchConfig;
use crate::{ShipControl, SimConfig};

/// Torch-drive acceleration, m/s^2. Chosen so a ~5e8 m crossing takes
/// ~10 minutes at full thrust (see docs/demo-system.md). This is a demo
/// drive, not a realistic chemical engine; Newtonian kinematics only.
pub const THRUST: f64 = 3_000.0;
/// Shift / bumper boost multiplier, as before the refactor.
pub const BOOST: f64 = 4.0;
/// Mouse-look sensitivity, radians per pixel, as before the refactor.
pub const MOUSE_SENSITIVITY: f32 = 0.003;
/// Warp ladder walked by `WarpIntent::Step` (gamepad DPad in v0.3).
pub const WARP_LADDER: [f64; 4] = [1.0, 10.0, 100.0, 1000.0];

/// Which producer last wrote an intent this frame. HUD/debug only;
/// never physics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentSource {
    Keyboard,
    Mouse,
    Gamepad,
    Autopilot,
}

/// Edge warp request: absolute (keyboard 1-4) or one ladder step
/// (future gamepad DPad Up/Down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WarpIntent {
    Set(f64),
    Step(i8),
}

/// Frame-scoped desired ship input. Written ONLY by producers in
/// `Update`, consumed once by `apply_intent` (attitude + edges) and by
/// [`apply_thrust`] (thrust, per substep, from the frozen value).
/// Contains no device, entity, or Bevy input types, so keyboard,
/// gamepad, and autopilot are indistinguishable downstream.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub struct ShipIntent {
    /// Ship-local desired thrust: x = strafe (right +), y = vertical
    /// (up +), z = forward (+, ship forward is +Z). Components in
    /// [-1, 1]; length clamped to <= 1.0 by [`ShipIntent::merge`], so
    /// keyboard diagonals have the same magnitude as single axes.
    pub thrust: Vec3,
    /// Desired ship-local attitude rates, rad/s, real time (not
    /// warped): x = pitch, y = yaw, z = roll. Integrated once per
    /// rendered frame by `apply_intent`.
    pub attitude_rate: Vec3,
    /// Torch boost. Multiplies thrust by [`BOOST`], as before.
    pub boost: bool,
    /// Edge actions, consumed and cleared by `apply_intent`. First
    /// writer wins per frame (keyboard runs before mouse).
    pub warp: Option<WarpIntent>,
    pub pause_toggle: bool,
    pub hud_toggle: bool,
    pub orbit_toggle: bool,
    pub source: Option<IntentSource>,
}

impl ShipIntent {
    /// Merge one producer's intent into the frame's intent.
    ///
    /// Continuous fields add: thrust is then clamped to unit length
    /// (preserving direction, as the old `normalize()` did); attitude
    /// rates add without clamping because they are physical rad/s
    /// (mouse flicks legitimately exceed 1 rad/s, and the producers
    /// write disjoint fields today). `boost` is OR; edge actions are
    /// first-writer-wins. `source` tracks the last active producer.
    pub fn merge(&mut self, next: Self) {
        if next.thrust != Vec3::ZERO
            || next.attitude_rate != Vec3::ZERO
            || next.boost
            || next.warp.is_some()
            || next.pause_toggle
            || next.hud_toggle
            || next.orbit_toggle
        {
            self.source = next.source;
        }
        self.thrust += next.thrust;
        if self.thrust.length_squared() > 1.0 {
            self.thrust = self.thrust.normalize();
        }
        self.attitude_rate += next.attitude_rate;
        self.boost |= next.boost;
        if self.warp.is_none() {
            self.warp = next.warp;
        }
        self.pause_toggle |= next.pause_toggle;
        self.hud_toggle |= next.hud_toggle;
        self.orbit_toggle |= next.orbit_toggle;
    }
}

/// Ship-local thrust vector from six digital keys. Components are ±1
/// (unclamped); [`ShipIntent::merge`] applies the unit-length clamp.
pub fn thrust_from_keys(
    forward: bool,
    reverse: bool,
    right: bool,
    left: bool,
    up: bool,
    down: bool,
) -> Vec3 {
    Vec3::new(
        right as i32 as f32 - left as i32 as f32,
        up as i32 as f32 - down as i32 as f32,
        forward as i32 as f32 - reverse as i32 as f32,
    )
}

/// Mouse delta -> ship-local attitude rate (rad/s), real time.
///
/// Sign/composition match the pre-refactor code exactly: yaw is
/// `from_rotation_y(-dx * sensitivity)`, pitch is
/// `from_rotation_x(-dy * sensitivity)`, integrated as
/// `yaw * orientation * pitch`. Dividing by `dt` here and multiplying
/// by `dt` in `apply_intent` reproduces the old per-frame delta
/// integration. Zero or non-finite `dt` yields zero rate.
pub fn attitude_rate_from_mouse(delta: Vec2, dt: f32) -> Vec3 {
    if !dt.is_finite() || dt <= 0.0 || !delta.is_finite() {
        return Vec3::ZERO;
    }
    Vec3::new(
        -delta.y * MOUSE_SENSITIVITY / dt,
        -delta.x * MOUSE_SENSITIVITY / dt,
        0.0,
    )
}

/// One step up (+1) or down (-1) the warp ladder, clamped at the ends.
/// Non-ladder warps (e.g. set by `--bench`) snap to the nearest rung
/// first, then step.
pub fn apply_warp_step(current: f64, step: i8) -> f64 {
    let index = WARP_LADDER
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (*a - current)
                .abs()
                .partial_cmp(&(*b - current).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    let next = (index as i32 + step as i32).clamp(0, WARP_LADDER.len() as i32 - 1) as usize;
    WARP_LADDER[next]
}

/// Resolve a [`WarpIntent`] against the current warp. `Set` applies
/// only finite positive values; `Step` walks [`WARP_LADDER`].
pub fn resolve_warp(current: f64, warp: WarpIntent) -> f64 {
    match warp {
        WarpIntent::Set(w) if w.is_finite() && w > 0.0 => w,
        WarpIntent::Set(_) => current,
        WarpIntent::Step(step) => apply_warp_step(current, step),
    }
}

/// First system of the input chain: intent is frame-scoped, so a
/// released key, dropped capture, or disconnected pad yields zero
/// thrust next frame, never stale thrust.
pub fn reset_intent(mut intent: ResMut<ShipIntent>) {
    *intent = ShipIntent::default();
}

/// Mouse capture / release only (Escape toggles, left click captures).
/// Split out of the old `handle_input`; flight input goes through
/// `keyboard_intent` / `mouse_intent` instead.
pub fn mouse_capture(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut cursor: Single<&mut CursorOptions>,
    mut control: ResMut<ShipControl>,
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
}

/// Keyboard producer: thrust, boost, and warp/pause/HUD/orbit edges.
/// `--bench` owns warp and pause, exactly as before — warp/pause
/// edges are not even produced while a bench phase runs.
pub fn keyboard_intent(
    keys: Res<ButtonInput<KeyCode>>,
    bench: Res<BenchConfig>,
    mut intent: ResMut<ShipIntent>,
) {
    let mut next = ShipIntent::default();
    next.thrust = thrust_from_keys(
        keys.pressed(KeyCode::KeyW),
        keys.pressed(KeyCode::KeyS),
        keys.pressed(KeyCode::KeyD),
        keys.pressed(KeyCode::KeyA),
        keys.pressed(KeyCode::KeyR),
        keys.pressed(KeyCode::KeyF),
    );
    next.boost = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if !bench.active {
        if keys.just_pressed(KeyCode::Digit1) {
            next.warp = Some(WarpIntent::Set(1.0));
        }
        if keys.just_pressed(KeyCode::Digit2) {
            next.warp = Some(WarpIntent::Set(10.0));
        }
        if keys.just_pressed(KeyCode::Digit3) {
            next.warp = Some(WarpIntent::Set(100.0));
        }
        if keys.just_pressed(KeyCode::Digit4) {
            next.warp = Some(WarpIntent::Set(1000.0));
        }
        if keys.just_pressed(KeyCode::KeyP) {
            next.pause_toggle = true;
        }
    }
    if keys.just_pressed(KeyCode::KeyH) {
        next.hud_toggle = true;
    }
    if keys.just_pressed(KeyCode::KeyO) {
        next.orbit_toggle = true;
    }
    if next != ShipIntent::default() {
        next.source = Some(IntentSource::Keyboard);
        intent.merge(next);
    }
}

/// Mouse-look producer: converts this frame's accumulated motion to an
/// attitude rate. Writes nothing when the cursor is not captured
/// (the old code only looked while captured).
pub fn mouse_intent(
    time: Res<Time>,
    motion: Res<AccumulatedMouseMotion>,
    control: Res<ShipControl>,
    mut intent: ResMut<ShipIntent>,
) {
    if !control.mouse_captured || motion.delta == Vec2::ZERO {
        return;
    }
    let rate = attitude_rate_from_mouse(motion.delta, time.delta_secs());
    if rate == Vec3::ZERO {
        return;
    }
    let mut next = ShipIntent::default();
    next.attitude_rate = rate;
    next.source = Some(IntentSource::Mouse);
    intent.merge(next);
}

/// Sole consumer of intent for attitude and edge actions. Integrates
/// `attitude_rate * dt` once per frame (real time, warp-independent),
/// then resolves warp/pause/HUD/orbit edges and clears them so they
/// fire exactly once. Runs regardless of `paused` (so P unpauses);
/// only `step_physics` is pause-gated. Thrust/boost are left in place
/// for `step_physics` this frame.
pub fn apply_intent(
    time: Res<Time>,
    mut intent: ResMut<ShipIntent>,
    mut control: ResMut<ShipControl>,
    mut config: ResMut<SimConfig>,
    bench: Res<BenchConfig>,
) {
    let dt = time.delta_secs();
    if intent.attitude_rate != Vec3::ZERO && dt.is_finite() && dt > 0.0 {
        let yaw = Quat::from_rotation_y(intent.attitude_rate.y * dt);
        let pitch = Quat::from_rotation_x(intent.attitude_rate.x * dt);
        let roll = Quat::from_rotation_z(intent.attitude_rate.z * dt);
        control.orientation = (yaw * control.orientation * pitch * roll).normalize();
    }
    if !bench.active {
        if let Some(warp) = intent.warp.take() {
            config.warp = resolve_warp(config.warp, warp);
        }
        if intent.pause_toggle {
            intent.pause_toggle = false;
            config.paused = !config.paused;
        }
    } else {
        // --bench owns warp/pause; drop any stale edges defensively.
        intent.warp = None;
        intent.pause_toggle = false;
    }
    if intent.hud_toggle {
        intent.hud_toggle = false;
        control.show_hud = !control.show_hud;
    }
    if intent.orbit_toggle {
        intent.orbit_toggle = false;
        control.show_orbit = !control.show_orbit;
    }
}

/// Pure thrust-acceleration calculation: ship-local intent rotated by
/// attitude, scaled by [`THRUST`] (times [`BOOST`] when boosting).
/// Zero intent yields exactly zero — the caller always assigns, so no
/// stale thrust survives a released key.
pub fn thrust_acceleration(intent: &ShipIntent, orientation: Quat) -> Vec3d {
    if intent.thrust == Vec3::ZERO {
        return Vec3d::ZERO;
    }
    let rotated = orientation * intent.thrust;
    let scale = THRUST * if intent.boost { BOOST } else { 1.0 };
    Vec3d::new(rotated.x as f64, rotated.y as f64, rotated.z as f64) * scale
}

/// Apply the frozen frame intent as ship `external_accel`, called
/// once per physics substep by `step_physics`. Same thrust constants
/// and attitude rotation as the pre-refactor `apply_thrust`; the only
/// change is that direction comes from intent (already unit-clamped by
/// `merge`) instead of re-reading `ButtonInput` and normalizing here.
/// No drag, no terminal velocity, no speed cap.
pub fn apply_thrust(state: &mut PhysicsState, intent: &ShipIntent, control: &ShipControl) {
    let Some(ship_index) = state.world.bodies.iter().position(|b| b.kind == Kind::Ship) else {
        return;
    };
    state.world.bodies[ship_index].external_accel =
        thrust_acceleration(intent, control.orientation);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_vec(actual: Vec3, expected: Vec3, tol: f32) {
        assert!(
            (actual - expected).length() < tol,
            "expected {expected:?}, got {actual:?}"
        );
    }

    #[test]
    fn thrust_from_keys_single_and_diagonal() {
        assert_eq!(
            thrust_from_keys(true, false, false, false, false, false),
            Vec3::Z
        );
        assert_eq!(
            thrust_from_keys(false, true, false, false, false, false),
            Vec3::NEG_Z
        );
        assert_eq!(
            thrust_from_keys(false, false, true, false, true, false),
            Vec3::new(1.0, 1.0, 0.0)
        );
        assert_eq!(
            thrust_from_keys(true, true, true, true, true, true),
            Vec3::ZERO
        );
    }

    #[test]
    fn merge_clamps_diagonal_to_unit_length() {
        // W+D must equal the old normalize() result: same direction,
        // magnitude 1 (not sqrt(2) * THRUST).
        let mut intent = ShipIntent::default();
        intent.merge(ShipIntent {
            thrust: thrust_from_keys(true, false, true, false, false, false),
            source: Some(IntentSource::Keyboard),
            ..Default::default()
        });
        assert!((intent.thrust.length() - 1.0).abs() < 1e-6);
        approx_vec(
            intent.thrust,
            Vec3::new(1.0, 0.0, 1.0) / std::f32::consts::SQRT_2,
            1e-6,
        );
        // Single-axis thrust is untouched by the clamp.
        let mut single = ShipIntent::default();
        single.merge(ShipIntent {
            thrust: Vec3::Z,
            ..Default::default()
        });
        assert_eq!(single.thrust, Vec3::Z);
    }

    #[test]
    fn merge_boost_or_and_warp_first_writer_wins() {
        let mut intent = ShipIntent::default();
        intent.merge(ShipIntent {
            warp: Some(WarpIntent::Set(10.0)),
            ..Default::default()
        });
        intent.merge(ShipIntent {
            warp: Some(WarpIntent::Set(100.0)),
            boost: true,
            ..Default::default()
        });
        assert_eq!(intent.warp, Some(WarpIntent::Set(10.0)));
        assert!(intent.boost);
    }

    #[test]
    fn mouse_rate_sign_and_dt_scaling() {
        // Positive dx -> negative yaw rate (old from_rotation_y(-dx*s));
        // positive dy -> negative pitch rate.
        let rate = attitude_rate_from_mouse(Vec2::new(100.0, 50.0), 0.5);
        assert!((rate.y - (-100.0 * MOUSE_SENSITIVITY / 0.5)).abs() < 1e-6);
        assert!((rate.x - (-50.0 * MOUSE_SENSITIVITY / 0.5)).abs() < 1e-6);
        assert_eq!(rate.z, 0.0);
        // Integrating rate * dt recovers delta * sensitivity exactly.
        assert!((rate.y * 0.5 + 100.0 * MOUSE_SENSITIVITY).abs() < 1e-6);
        assert_eq!(
            attitude_rate_from_mouse(Vec2::new(1.0, 1.0), 0.0),
            Vec3::ZERO
        );
        assert_eq!(
            attitude_rate_from_mouse(Vec2::new(1.0, 1.0), f32::NAN),
            Vec3::ZERO
        );
    }

    #[test]
    fn warp_ladder_steps_clamp_at_ends() {
        assert_eq!(apply_warp_step(1.0, 1), 10.0);
        assert_eq!(apply_warp_step(10.0, -1), 1.0);
        assert_eq!(apply_warp_step(1.0, -1), 1.0);
        assert_eq!(apply_warp_step(1000.0, 1), 1000.0);
        assert_eq!(apply_warp_step(100.0, 1), 1000.0);
        assert_eq!(resolve_warp(1.0, WarpIntent::Set(50.0)), 50.0);
        assert_eq!(resolve_warp(10.0, WarpIntent::Set(-1.0)), 10.0);
    }

    #[test]
    fn thrust_acceleration_zero_analog_and_boost() {
        let intent = ShipIntent {
            thrust: Vec3::Z,
            ..Default::default()
        };
        assert_eq!(
            thrust_acceleration(&intent, Quat::IDENTITY),
            Vec3d::new(0.0, 0.0, THRUST)
        );
        let half = ShipIntent {
            thrust: Vec3::new(0.0, 0.0, 0.5),
            ..Default::default()
        };
        assert_eq!(
            thrust_acceleration(&half, Quat::IDENTITY),
            Vec3d::new(0.0, 0.0, THRUST * 0.5)
        );
        let boosted = ShipIntent {
            thrust: Vec3::Z,
            boost: true,
            ..Default::default()
        };
        assert_eq!(
            thrust_acceleration(&boosted, Quat::IDENTITY),
            Vec3d::new(0.0, 0.0, THRUST * BOOST)
        );
        assert_eq!(
            thrust_acceleration(&ShipIntent::default(), Quat::IDENTITY),
            Vec3d::ZERO
        );
        // Rotated by attitude: identity->X rotation maps +Z to -Y.
        let rotated = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let accel = thrust_acceleration(&intent, rotated);
        // f32 quaternion rotation: cos(pi/2) is ~4.4e-8, not 0.
        assert!((accel.y + THRUST).abs() < 1.0e-3, "{accel:?}");
    }
}
