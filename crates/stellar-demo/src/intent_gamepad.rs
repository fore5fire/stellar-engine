//! Gamepad intent producer: polls the active [`Gamepad`] once per
//! rendered frame and writes [`ShipIntent`], like `keyboard_intent` /
//! `mouse_intent` in `intent.rs`. It is a producer only: no physics,
//! no `ShipControl`, no mouse capture, no keyboard synthesis.
//!
//! Bevy 0.20.1 API (verified against `bevy_input-0.20.1` and
//! `examples/input/gamepad_input.rs`): there is **no** global
//! `Res<ButtonInput<GamepadButton>>` / `Res<Axis<GamepadAxis>>`.
//! Each connected pad is an entity with a `Gamepad` component
//! (`#[require(GamepadSettings)]`); poll `Query<&Gamepad>` and use
//! `get()` / `pressed()` / `just_pressed()`. This module therefore
//! takes a `Query<(Entity, &Gamepad)>`, never a button/axis resource.
//! The `bevy` `gamepad` feature must be enabled for this module to
//! compile (it is not yet: the orchestrator adds it with the wiring).
//!
//! Deadzones: `Gamepad::get()` returns the *raw* analog value clamped
//! to [-1, 1] (`Axis::get`); the deadzone/livezone rescale in
//! `AxisSettings` only shapes the `GamepadAxisChangedEvent` payloads,
//! not the stored component value. The producer therefore applies its
//! own deadzone + linear rescale here, on `get()` values, so the
//! configured deadzones are authoritative and unit-testable. Digital
//! buttons use the thresholded `pressed()` / `just_pressed()` form,
//! which `GamepadSettings` *does* gate.
//!
//! Schedule (orchestrator wires this in `main.rs`):
//!
//! ```text
//! reset_intent -> (mouse_capture, keyboard_intent, mouse_intent,
//!                  gamepad_intent) -> apply_intent -> step_physics
//! ```
//!
//! `gamepad_intent` is sampled once per `Update` frame; `apply_intent`
//! integrates attitude once and consumes edge fields, `step_physics`
//! reads only the frozen intent. `--bench` owns warp/pause, so this
//! producer suppresses warp/pause edges while `bench.active`
//! (mirroring `keyboard_intent`; `apply_intent` double-guards).

use bevy::input::gamepad::{Gamepad, GamepadAxis, GamepadButton, GamepadConnectionEvent};
use bevy::prelude::*;

use crate::intent::{IntentSource, ShipIntent, WarpIntent};
use crate::perf_harness::BenchConfig;

/// Default stick deadzone: inside ±this, deflection reads 0.0; beyond
/// it, values rescale linearly so full deflection is still 1.0.
pub const DEFAULT_STICK_DEADZONE: f32 = 0.15;
/// Default analog-trigger deadzone: travel at or below this reads 0.0.
pub const DEFAULT_TRIGGER_DEADZONE: f32 = 0.1;
/// Default full-deflection look rate, rad/s (real time, not warped).
pub const DEFAULT_LOOK_RATE: f32 = 1.8;
/// Default fixed roll rate, rad/s, while a thumb-stick click is held.
pub const DEFAULT_ROLL_RATE: f32 = 1.5;

/// Semantic -> physical binding table (Xbox layout by default).
///
/// Remapping is data: change these fields and the producer follows.
/// Downstream code (`ShipIntent`, physics) never sees `GamepadAxis` /
/// `GamepadButton`. Sign conventions live in [`intent_from_sample`],
/// not here, so a remap cannot silently flip an axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GamepadMapping {
    pub strafe_axis: GamepadAxis,
    pub vertical_axis: GamepadAxis,
    pub look_x_axis: GamepadAxis,
    pub look_y_axis: GamepadAxis,
    pub forward_trigger: GamepadButton,
    pub reverse_trigger: GamepadButton,
    pub boost_left: GamepadButton,
    pub boost_right: GamepadButton,
    pub roll_left: GamepadButton,
    pub roll_right: GamepadButton,
    pub warp_up: GamepadButton,
    pub warp_down: GamepadButton,
    pub pause: GamepadButton,
    pub hud_toggle: GamepadButton,
    pub orbit_toggle: GamepadButton,
}

impl Default for GamepadMapping {
    /// Standard Xbox layout (see `docs/research/gamepad.md` §4).
    fn default() -> Self {
        Self {
            strafe_axis: GamepadAxis::LeftStickX,
            vertical_axis: GamepadAxis::LeftStickY,
            look_x_axis: GamepadAxis::RightStickX,
            look_y_axis: GamepadAxis::RightStickY,
            forward_trigger: GamepadButton::RightTrigger2,
            reverse_trigger: GamepadButton::LeftTrigger2,
            boost_left: GamepadButton::LeftTrigger,
            boost_right: GamepadButton::RightTrigger,
            roll_left: GamepadButton::LeftThumb,
            roll_right: GamepadButton::RightThumb,
            warp_up: GamepadButton::DPadUp,
            warp_down: GamepadButton::DPadDown,
            pause: GamepadButton::Start,
            hud_toggle: GamepadButton::North,
            orbit_toggle: GamepadButton::West,
        }
    }
}

/// Gamepad producer configuration: deadzones, rates, and the binding
/// table. No `Serialize` derive: `GamepadAxis` / `GamepadButton` are
/// only serde-gated in `bevy_input` under the `serialize` feature,
/// which the workspace does not enable.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct GamepadIntentConfig {
    pub mapping: GamepadMapping,
    pub stick_deadzone: f32,
    pub trigger_deadzone: f32,
    pub look_rate: f32,
    pub roll_rate: f32,
}

impl Default for GamepadIntentConfig {
    fn default() -> Self {
        Self {
            mapping: GamepadMapping::default(),
            stick_deadzone: DEFAULT_STICK_DEADZONE,
            trigger_deadzone: DEFAULT_TRIGGER_DEADZONE,
            look_rate: DEFAULT_LOOK_RATE,
            roll_rate: DEFAULT_ROLL_RATE,
        }
    }
}

/// The one pad the producer polls. Set from
/// [`GamepadConnectionEvent`] by [`track_active_gamepad`]; the first
/// pad connected becomes active, and disconnecting it clears the
/// selection (the next frame falls back to the first pad in the
/// query). Never poll-and-sum multiple pads.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveGamepad(pub Option<Entity>);

/// First connected pad wins; clearing happens only on disconnect of
/// the tracked pad. Disconnected pads are already gone from the
/// `Gamepad` query by the next frame, so a stale id is harmless.
pub fn track_active_gamepad(
    mut reader: MessageReader<GamepadConnectionEvent>,
    mut active: ResMut<ActiveGamepad>,
) {
    for event in reader.read() {
        if event.connected() {
            if active.0.is_none() {
                active.0 = Some(event.gamepad);
            }
        } else if active.0 == Some(event.gamepad) {
            active.0 = None;
        }
    }
}

/// Stick axis with deadzone: |value| <= deadzone reads 0.0, beyond it
/// the remainder rescales linearly so full deflection is ±1.0.
/// Non-finite input and a deadzone >= 1.0 both yield 0.0.
pub fn apply_stick_deadzone(value: f32, deadzone: f32) -> f32 {
    if !value.is_finite() || !(0.0..1.0).contains(&deadzone) {
        return 0.0;
    }
    let clamped = value.clamp(-1.0, 1.0);
    if clamped.abs() <= deadzone {
        return 0.0;
    }
    clamped.signum() * (clamped.abs() - deadzone) / (1.0 - deadzone)
}

/// Analog trigger (0..1 travel) with deadzone: travel at or below
/// `deadzone` reads 0.0, beyond it rescales linearly to 1.0 at full
/// pull. Negative / non-finite input reads 0.0.
pub fn apply_trigger_deadzone(value: f32, deadzone: f32) -> f32 {
    if !value.is_finite() || !(0.0..1.0).contains(&deadzone) {
        return 0.0;
    }
    let clamped = value.clamp(0.0, 1.0);
    if clamped <= deadzone {
        0.0
    } else {
        (clamped - deadzone) / (1.0 - deadzone)
    }
}

/// Forward minus reverse trigger travel after deadzone rescaling,
/// clamped to [-1, 1]. Both triggers at full travel cancel to 0.
pub fn trigger_thrust(forward: f32, reverse: f32, deadzone: f32) -> f32 {
    (apply_trigger_deadzone(forward, deadzone) - apply_trigger_deadzone(reverse, deadzone))
        .clamp(-1.0, 1.0)
}

/// Rising edge between two consecutive pressed states. The system
/// itself uses the frame-scoped `Gamepad::just_pressed` (no history
/// resource needed); this helper exists so edge semantics are testable
/// in pure form and for any future history-based producer.
#[allow(dead_code)] // pure helper: exercised by tests; system uses `just_pressed`
pub fn rising_edge(previous: bool, current: bool) -> bool {
    current && !previous
}

/// Device-agnostic snapshot of one frame's pad state, extracted from
/// the `Gamepad` component via [`extract_sample`]. Analog fields are
/// raw `get()` values (clamped by Bevy); `*_held` are thresholded
/// `pressed()` states; `*_just` are frame-scoped `just_pressed()`
/// edges. Kept separate so the mapping to [`ShipIntent`] is pure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GamepadSample {
    pub strafe: f32,
    pub vertical: f32,
    pub look_x: f32,
    pub look_y: f32,
    pub forward_trigger: f32,
    pub reverse_trigger: f32,
    pub boost_held: bool,
    pub roll_left_held: bool,
    pub roll_right_held: bool,
    pub warp_up_just: bool,
    pub warp_down_just: bool,
    pub pause_just: bool,
    pub hud_just: bool,
    pub orbit_just: bool,
}

/// Read one pad through the mapping. Missing axes/buttons report
/// `None` from `get()` and read as 0.0 — never unwrap (a pad only
/// reports the inputs it has).
pub fn extract_sample(gamepad: &Gamepad, mapping: &GamepadMapping) -> GamepadSample {
    GamepadSample {
        strafe: gamepad.get(mapping.strafe_axis).unwrap_or(0.0),
        vertical: gamepad.get(mapping.vertical_axis).unwrap_or(0.0),
        look_x: gamepad.get(mapping.look_x_axis).unwrap_or(0.0),
        look_y: gamepad.get(mapping.look_y_axis).unwrap_or(0.0),
        forward_trigger: gamepad.get(mapping.forward_trigger).unwrap_or(0.0),
        reverse_trigger: gamepad.get(mapping.reverse_trigger).unwrap_or(0.0),
        boost_held: gamepad.pressed(mapping.boost_left) || gamepad.pressed(mapping.boost_right),
        roll_left_held: gamepad.pressed(mapping.roll_left),
        roll_right_held: gamepad.pressed(mapping.roll_right),
        warp_up_just: gamepad.just_pressed(mapping.warp_up),
        warp_down_just: gamepad.just_pressed(mapping.warp_down),
        pause_just: gamepad.just_pressed(mapping.pause),
        hud_just: gamepad.just_pressed(mapping.hud_toggle),
        orbit_just: gamepad.just_pressed(mapping.orbit_toggle),
    }
}

/// Pure mapping: sample + config -> intent, or `None` when the pad
/// contributes nothing this frame.
///
/// Sign conventions (Xbox raw polarity: stick Y up is -1, stick X
/// right is +1):
/// - thrust.x = strafe deflection (right +); thrust.y = -vertical
///   (push up = +y, matching keyboard R); thrust.z = RT2 - LT2.
/// - attitude_rate.x (pitch): look_y raw * look_rate — push up
///   (raw -1) gives a negative pitch rate, which `apply_intent`'s
///   `from_rotation_x(rate * dt)` turns into nose-up, matching the
///   mouse convention. attitude_rate.y (yaw): look_x raw * look_rate
///   (push right = turn right). Roll: +roll_rate on right click,
///   -roll_rate on left click.
/// Warp/pause edges are suppressed while `bench_active`; HUD/orbit
/// edges are not (as with the keyboard producer).
pub fn intent_from_sample(
    sample: &GamepadSample,
    config: &GamepadIntentConfig,
    bench_active: bool,
) -> Option<ShipIntent> {
    let mut next = ShipIntent::default();
    next.thrust = Vec3::new(
        apply_stick_deadzone(sample.strafe, config.stick_deadzone),
        -apply_stick_deadzone(sample.vertical, config.stick_deadzone),
        trigger_thrust(
            sample.forward_trigger,
            sample.reverse_trigger,
            config.trigger_deadzone,
        ),
    );
    next.attitude_rate = Vec3::new(
        apply_stick_deadzone(sample.look_y, config.stick_deadzone) * config.look_rate,
        apply_stick_deadzone(sample.look_x, config.stick_deadzone) * config.look_rate,
        (sample.roll_right_held as i32 - sample.roll_left_held as i32) as f32 * config.roll_rate,
    );
    next.boost = sample.boost_held;
    if !bench_active {
        if sample.warp_up_just {
            next.warp = Some(WarpIntent::Step(1));
        } else if sample.warp_down_just {
            next.warp = Some(WarpIntent::Step(-1));
        }
        next.pause_toggle = sample.pause_just;
    }
    next.hud_toggle = sample.hud_just;
    next.orbit_toggle = sample.orbit_just;
    if next == ShipIntent::default() {
        return None;
    }
    next.source = Some(IntentSource::Gamepad);
    Some(next)
}

/// Gamepad producer: poll the active pad once and merge its intent.
/// No pad (empty query) is a no-op — `reset_intent` already zeroed
/// the frame's intent. Runs in `Update`, chained after
/// `reset_intent` and before `apply_intent`.
pub fn gamepad_intent(
    gamepads: Query<(Entity, &Gamepad)>,
    active: Res<ActiveGamepad>,
    config: Res<GamepadIntentConfig>,
    bench: Res<BenchConfig>,
    mut intent: ResMut<ShipIntent>,
) {
    let Some(gamepad) = active
        .0
        .and_then(|entity| gamepads.get(entity).ok().map(|(_, gamepad)| gamepad))
        .or_else(|| gamepads.iter().next().map(|(_, gamepad)| gamepad))
    else {
        return;
    };
    let sample = extract_sample(gamepad, &config.mapping);
    if let Some(next) = intent_from_sample(&sample, &config, bench.active) {
        intent.merge(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> GamepadIntentConfig {
        GamepadIntentConfig::default()
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn stick_deadzone_zeroes_inside_and_rescales_outside() {
        // Inside / at the deadzone: zero. Just past it: small, not a jump.
        approx(apply_stick_deadzone(0.0, 0.15), 0.0);
        approx(apply_stick_deadzone(0.14, 0.15), 0.0);
        approx(apply_stick_deadzone(-0.15, 0.15), 0.0);
        approx(apply_stick_deadzone(0.16, 0.15), 0.01 / 0.85);
        // Midpoint of the live range maps to 0.5; full deflection to 1.0.
        approx(apply_stick_deadzone(0.575, 0.15), 0.5);
        approx(apply_stick_deadzone(-0.575, 0.15), -0.5);
        approx(apply_stick_deadzone(1.0, 0.15), 1.0);
        approx(apply_stick_deadzone(-1.0, 0.15), -1.0);
        // Out-of-range and degenerate inputs are safe.
        approx(apply_stick_deadzone(2.5, 0.15), 1.0);
        approx(apply_stick_deadzone(f32::NAN, 0.15), 0.0);
        approx(apply_stick_deadzone(0.9, 1.0), 0.0);
    }

    #[test]
    fn trigger_deadzone_and_analog_scaling() {
        approx(apply_trigger_deadzone(0.0, 0.1), 0.0);
        approx(apply_trigger_deadzone(0.1, 0.1), 0.0);
        approx(apply_trigger_deadzone(0.55, 0.1), 0.5);
        approx(apply_trigger_deadzone(1.0, 0.1), 1.0);
        approx(apply_trigger_deadzone(-0.5, 0.1), 0.0);
        approx(apply_trigger_deadzone(1.5, 0.1), 1.0);
        approx(apply_trigger_deadzone(f32::INFINITY, 0.1), 0.0);
    }

    #[test]
    fn trigger_thrust_forward_reverse_and_cancellation() {
        approx(trigger_thrust(1.0, 0.0, 0.1), 1.0);
        approx(trigger_thrust(0.0, 1.0, 0.1), -1.0);
        approx(trigger_thrust(0.55, 0.0, 0.1), 0.5);
        approx(trigger_thrust(1.0, 0.55, 0.1), 0.5);
        // Both full: cancel, never exceed [-1, 1].
        approx(trigger_thrust(1.0, 1.0, 0.1), 0.0);
        approx(trigger_thrust(0.05, 0.0, 0.1), 0.0);
    }

    #[test]
    fn intent_maps_stick_thrust_and_look_signs() {
        let sample = GamepadSample {
            strafe: 0.575,
            vertical: -1.0, // push up
            look_x: 1.0,    // push right
            look_y: -1.0,   // push up
            ..Default::default()
        };
        let intent = intent_from_sample(&sample, &config(), false).expect("non-empty intent");
        assert_eq!(intent.source, Some(IntentSource::Gamepad));
        approx(intent.thrust.x, 0.5);
        approx(intent.thrust.y, 1.0); // up = +y
        approx(intent.thrust.z, 0.0);
        approx(intent.attitude_rate.y, DEFAULT_LOOK_RATE); // right = +yaw
        approx(intent.attitude_rate.x, -DEFAULT_LOOK_RATE); // up = nose-up rate
        assert_eq!(intent.attitude_rate.z, 0.0);
    }

    #[test]
    fn intent_roll_and_boost_are_held_states() {
        let roll = intent_from_sample(
            &GamepadSample {
                roll_right_held: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        approx(roll.attitude_rate.z, DEFAULT_ROLL_RATE);
        let boost = intent_from_sample(
            &GamepadSample {
                boost_held: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        assert!(boost.boost);
        // Both clicks cancel rather than summing.
        let both = intent_from_sample(
            &GamepadSample {
                roll_left_held: true,
                roll_right_held: true,
                ..Default::default()
            },
            &config(),
            false,
        );
        assert_eq!(both, None);
    }

    #[test]
    fn edges_fire_only_on_just_pressed() {
        // A held button (pressed, not just) must not retrigger.
        let held = GamepadSample::default();
        assert_eq!(intent_from_sample(&held, &config(), false), None);
        let warp = intent_from_sample(
            &GamepadSample {
                warp_up_just: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        assert_eq!(warp.warp, Some(WarpIntent::Step(1)));
        let down = intent_from_sample(
            &GamepadSample {
                warp_down_just: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        assert_eq!(down.warp, Some(WarpIntent::Step(-1)));
        let toggles = intent_from_sample(
            &GamepadSample {
                pause_just: true,
                hud_just: true,
                orbit_just: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        assert!(toggles.pause_toggle && toggles.hud_toggle && toggles.orbit_toggle);
        // Up wins when both fire in one frame (first-check order).
        let both = intent_from_sample(
            &GamepadSample {
                warp_up_just: true,
                warp_down_just: true,
                ..Default::default()
            },
            &config(),
            false,
        )
        .unwrap();
        assert_eq!(both.warp, Some(WarpIntent::Step(1)));
    }

    #[test]
    fn bench_suppresses_warp_and_pause_but_not_hud() {
        let intent = intent_from_sample(
            &GamepadSample {
                warp_up_just: true,
                pause_just: true,
                hud_just: true,
                ..Default::default()
            },
            &config(),
            true,
        )
        .expect("hud edge still produced");
        assert_eq!(intent.warp, None);
        assert!(!intent.pause_toggle);
        assert!(intent.hud_toggle);
    }

    #[test]
    fn empty_and_sub_deadzone_samples_yield_no_intent() {
        assert_eq!(
            intent_from_sample(&GamepadSample::default(), &config(), false),
            None
        );
        assert_eq!(
            intent_from_sample(
                &GamepadSample {
                    strafe: 0.1,
                    look_x: -0.14,
                    forward_trigger: 0.09,
                    ..Default::default()
                },
                &config(),
                false
            ),
            None
        );
    }

    #[test]
    fn remapped_config_deadzone_and_rates_are_honored() {
        let mut cfg = config();
        cfg.stick_deadzone = 0.0;
        cfg.look_rate = 2.0;
        cfg.roll_rate = 0.5;
        let intent = intent_from_sample(
            &GamepadSample {
                look_x: 0.5,
                roll_left_held: true,
                ..Default::default()
            },
            &cfg,
            false,
        )
        .unwrap();
        approx(intent.attitude_rate.y, 1.0);
        approx(intent.attitude_rate.z, -0.5);
        // With a zero deadzone, a 0.1 deflection now contributes.
        assert!(
            intent_from_sample(
                &GamepadSample {
                    strafe: 0.1,
                    ..Default::default()
                },
                &cfg,
                false
            )
            .is_some()
        );
    }

    #[test]
    fn default_mapping_is_the_xbox_table() {
        let m = GamepadMapping::default();
        assert_eq!(m.strafe_axis, GamepadAxis::LeftStickX);
        assert_eq!(m.vertical_axis, GamepadAxis::LeftStickY);
        assert_eq!(m.look_x_axis, GamepadAxis::RightStickX);
        assert_eq!(m.look_y_axis, GamepadAxis::RightStickY);
        assert_eq!(m.forward_trigger, GamepadButton::RightTrigger2);
        assert_eq!(m.reverse_trigger, GamepadButton::LeftTrigger2);
        assert_eq!(m.boost_left, GamepadButton::LeftTrigger);
        assert_eq!(m.boost_right, GamepadButton::RightTrigger);
        assert_eq!(m.roll_left, GamepadButton::LeftThumb);
        assert_eq!(m.roll_right, GamepadButton::RightThumb);
        assert_eq!(m.warp_up, GamepadButton::DPadUp);
        assert_eq!(m.warp_down, GamepadButton::DPadDown);
        assert_eq!(m.pause, GamepadButton::Start);
        assert_eq!(m.hud_toggle, GamepadButton::North);
        assert_eq!(m.orbit_toggle, GamepadButton::West);
    }

    #[test]
    fn rising_edge_detects_only_transitions() {
        assert!(rising_edge(false, true));
        assert!(!rising_edge(true, true));
        assert!(!rising_edge(true, false));
        assert!(!rising_edge(false, false));
    }
}
