//! Input binding tables, capture state machine, and conflict detection.
//!
//! Implements the design in `docs/research/remapping.md` §2–§4 for the
//! demo's input producers: one fixed, named-field table per device
//! family, read only *above* the `ShipIntent` seam (`intent.rs`), so a
//! remap can change future resolved intent but never physics, the
//! replay log, or the state hash. No producer is changed by this
//! module; wiring it into `keyboard_intent` / `mouse_capture` /
//! `mouse_intent` / `gamepad_intent` and the `main.rs` schedule is a
//! separate task (see the module's `Bindings` docs and the report
//! that accompanied this file).
//!
//! Status: **not yet registered** in `main.rs` (`mod bindings_input;`
//! is absent) and the workspace `bevy` features do not yet include
//! `gamepad`, so this file is verified by
//! `rustfmt --edition 2024 --check` only. Registering it also requires
//! enabling the `gamepad` feature (for `GamepadAxis` / `GamepadButton`).
//!
//! Deviations from the research doc, forced by this task's `Action`
//! set (documented here so wiring does not re-litigate them):
//! - There are no `WarpSet1..4` actions. `WarpUp` / `WarpDown` are
//!   warp *steps*, defaulting to `PageUp` / `PageDown` on keyboard
//!   (mirroring the pad's `DPadUp` / `DPadDown`). The current
//!   `Digit1..4` absolute-warp bindings in `keyboard_intent` are not
//!   representable in this enum; keeping them needs `WarpSet*`
//!   actions added to [`Action`] and to every table.
//! - `Capture` is the mouse-capture toggle (`Escape` / left click,
//!   `intent.rs::mouse_capture`), not dock capture. Docking capture
//!   is automatic dwell (`main.rs::update_docking`).
//! - `Undock` defaults to `Backspace` (the current
//!   `update_docking` key); it has no gamepad default.
//! - Every other keyboard default is exactly the hard-coded key in
//!   `intent.rs` / `main.rs` today (W/S/D/A/R/F, Shift, P/H/O, F5/F9
//!   stay reserved and out of the tables).
//!
//! Serde: Bevy's `KeyCode` / `MouseButton` / `GamepadAxis` /
//! `GamepadButton` are only serde-gated behind bevy's `serialize`
//! feature, which the workspace does not enable. As in remapping.md
//! §5.2, tables therefore serialize through demo-owned string names
//! (`"KeyW"`, `"DPadUp"`, `"Left"`, `"Other(3)"`) via private DTOs.
//! An unknown name decodes to an unbound slot instead of failing the
//! whole table; non-finite or out-of-range shaping values fall back
//! to their defaults.

use bevy::input::gamepad::{GamepadAxis, GamepadButton};
use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::MouseButton;
use bevy::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Capture gives up after this long, leaving the table untouched.
pub const CAPTURE_TIMEOUT_S: f32 = 10.0;
/// First pad axis deflection past this magnitude is captured;
/// weaker deflections are still "waiting", not a binding.
pub const CAPTURE_AXIS_THRESHOLD: f32 = 0.6;

/// Semantic input actions, in declaration order. The order is
/// load-bearing: it is the deterministic conflict-resolution order
/// for [`Bindings::resolve_conflicts`] and the intended UI row order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    ThrustForward,
    ThrustBack,
    ThrustRight,
    ThrustLeft,
    ThrustUp,
    ThrustDown,
    Boost,
    WarpUp,
    WarpDown,
    Pause,
    Hud,
    OrbitLines,
    Capture,
    Undock,
}

impl Action {
    /// Every action, in declaration order.
    pub const ALL: [Action; 14] = [
        Action::ThrustForward,
        Action::ThrustBack,
        Action::ThrustRight,
        Action::ThrustLeft,
        Action::ThrustUp,
        Action::ThrustDown,
        Action::Boost,
        Action::WarpUp,
        Action::WarpDown,
        Action::Pause,
        Action::Hud,
        Action::OrbitLines,
        Action::Capture,
        Action::Undock,
    ];

    /// Stable display / diagnostic name (the `Debug` form).
    pub fn name(self) -> &'static str {
        match self {
            Action::ThrustForward => "ThrustForward",
            Action::ThrustBack => "ThrustBack",
            Action::ThrustRight => "ThrustRight",
            Action::ThrustLeft => "ThrustLeft",
            Action::ThrustUp => "ThrustUp",
            Action::ThrustDown => "ThrustDown",
            Action::Boost => "Boost",
            Action::WarpUp => "WarpUp",
            Action::WarpDown => "WarpDown",
            Action::Pause => "Pause",
            Action::Hud => "Hud",
            Action::OrbitLines => "OrbitLines",
            Action::Capture => "Capture",
            Action::Undock => "Undock",
        }
    }

    /// The opposite-direction action, for directional pairs. `None`
    /// for single-slot actions (`Boost`, toggles, `Capture`,
    /// `Undock`); `Boost`'s second slot is a two-slot binding, not an
    /// opposite action.
    pub fn opposite(self) -> Option<Action> {
        Some(match self {
            Action::ThrustForward => Action::ThrustBack,
            Action::ThrustBack => Action::ThrustForward,
            Action::ThrustRight => Action::ThrustLeft,
            Action::ThrustLeft => Action::ThrustRight,
            Action::ThrustUp => Action::ThrustDown,
            Action::ThrustDown => Action::ThrustUp,
            Action::WarpUp => Action::WarpDown,
            Action::WarpDown => Action::WarpUp,
            Action::Boost
            | Action::Pause
            | Action::Hud
            | Action::OrbitLines
            | Action::Capture
            | Action::Undock => return None,
        })
    }

    /// True when two actions form one directional pair (either
    /// direction). Used to tell a legal shared-axis opposite-invert
    /// pair (e.g. `ThrustRight`/`ThrustLeft` on one stick axis) from
    /// an illegal axis reuse.
    pub fn is_opposite_pair(self, other: Action) -> bool {
        self.opposite() == Some(other)
    }

    /// Gamepad actions driven by an analog stick axis. These may not
    /// capture a digital button (remapping.md §3.3).
    pub fn is_axis_action(self) -> bool {
        matches!(
            self,
            Action::ThrustRight | Action::ThrustLeft | Action::ThrustUp | Action::ThrustDown
        )
    }

    /// Gamepad actions that may capture either a stick axis or an
    /// analog trigger button (`LeftTrigger`/`RightTrigger` and their
    /// `2` variants), as today.
    pub fn is_analog_action(self) -> bool {
        matches!(self, Action::ThrustForward | Action::ThrustBack)
    }
}

/// Which slot of a binding a lookup / capture refers to. For
/// directional actions, `Negative` selects the opposite action's
/// slot (`key_for(ThrustForward, Negative)` is the `ThrustBack` key);
/// for `Boost` it selects the secondary slot; for single-slot
/// actions it is unsupported and lookups return `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Positive,
    Negative,
}

impl Direction {
    /// Both slots, positive first — the iteration order used by
    /// conflict scanning so results are deterministic.
    pub const ALL: [Direction; 2] = [Direction::Positive, Direction::Negative];
}

/// Device family of a binding table. Conflicts are only ever
/// within one family: binding `KeyW` and `DPadUp` to the same
/// action (or different families reusing a physical input) is legal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputFamily {
    Keyboard,
    Gamepad,
    Mouse,
}

impl InputFamily {
    pub const ALL: [InputFamily; 3] = [
        InputFamily::Keyboard,
        InputFamily::Gamepad,
        InputFamily::Mouse,
    ];

    pub fn name(self) -> &'static str {
        match self {
            InputFamily::Keyboard => "keyboard",
            InputFamily::Gamepad => "gamepad",
            InputFamily::Mouse => "mouse",
        }
    }
}

/// One physical input, device-agnostic; the variant implies the
/// family. This is the unit conflict detection compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhysicalInput {
    Key(KeyCode),
    MouseButton(MouseButton),
    PadButton(GamepadButton),
    /// Pad axis plus the polarity flag stored with the binding:
    /// `inverted` flips the raw `Gamepad::get` value before the
    /// producer's existing per-axis sign convention
    /// (`intent_gamepad.rs::intent_from_sample`), so opposite
    /// actions sharing one axis store opposite `inverted` values.
    PadAxis {
        axis: GamepadAxis,
        inverted: bool,
    },
}

/// A gamepad binding: a button, or one axis with an invert flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GamepadBinding {
    Button(GamepadButton),
    Axis { axis: GamepadAxis, inverted: bool },
}

impl From<GamepadBinding> for PhysicalInput {
    fn from(binding: GamepadBinding) -> Self {
        match binding {
            GamepadBinding::Button(button) => PhysicalInput::PadButton(button),
            GamepadBinding::Axis { axis, inverted } => PhysicalInput::PadAxis { axis, inverted },
        }
    }
}

/// A mouse-family binding: the `Capture` action has two slots, a
/// key (positive/negative mapping is `Capture`/`Negative`) and a
/// mouse button (`Capture`/`Positive`); mouse *motion* look is not
/// a binding (remapping.md §2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseBinding {
    Key(KeyCode),
    Button(MouseButton),
}

impl From<MouseBinding> for PhysicalInput {
    fn from(binding: MouseBinding) -> Self {
        match binding {
            MouseBinding::Key(key) => PhysicalInput::Key(key),
            MouseBinding::Button(button) => PhysicalInput::MouseButton(button),
        }
    }
}

/// Keys that are never bindable: `Escape` cancels capture and owns
/// mouse release, `F5`/`F9` are quicksave/quickload (`save.rs`).
/// A capture offering `Escape` cancels instead of rejecting, see
/// [`RemapCapture::offer_key`].
pub fn is_reserved_key(key: KeyCode) -> bool {
    matches!(key, KeyCode::Escape | KeyCode::F5 | KeyCode::F9)
}

// ---------------------------------------------------------------------
// Demo-owned string names (serde DTO layer, remapping.md §5.2)
// ---------------------------------------------------------------------

/// Every `KeyCode` unit variant and its stable name. `Unidentified`
/// carries a platform native code and is deliberately absent:
/// encoding it is lossy and decoding it returns `None`.
const KEYCODE_NAMES: &[(&str, KeyCode)] = &[
    ("Backquote", KeyCode::Backquote),
    ("Backslash", KeyCode::Backslash),
    ("BracketLeft", KeyCode::BracketLeft),
    ("BracketRight", KeyCode::BracketRight),
    ("Comma", KeyCode::Comma),
    ("Digit0", KeyCode::Digit0),
    ("Digit1", KeyCode::Digit1),
    ("Digit2", KeyCode::Digit2),
    ("Digit3", KeyCode::Digit3),
    ("Digit4", KeyCode::Digit4),
    ("Digit5", KeyCode::Digit5),
    ("Digit6", KeyCode::Digit6),
    ("Digit7", KeyCode::Digit7),
    ("Digit8", KeyCode::Digit8),
    ("Digit9", KeyCode::Digit9),
    ("Equal", KeyCode::Equal),
    ("IntlBackslash", KeyCode::IntlBackslash),
    ("IntlRo", KeyCode::IntlRo),
    ("IntlYen", KeyCode::IntlYen),
    ("KeyA", KeyCode::KeyA),
    ("KeyB", KeyCode::KeyB),
    ("KeyC", KeyCode::KeyC),
    ("KeyD", KeyCode::KeyD),
    ("KeyE", KeyCode::KeyE),
    ("KeyF", KeyCode::KeyF),
    ("KeyG", KeyCode::KeyG),
    ("KeyH", KeyCode::KeyH),
    ("KeyI", KeyCode::KeyI),
    ("KeyJ", KeyCode::KeyJ),
    ("KeyK", KeyCode::KeyK),
    ("KeyL", KeyCode::KeyL),
    ("KeyM", KeyCode::KeyM),
    ("KeyN", KeyCode::KeyN),
    ("KeyO", KeyCode::KeyO),
    ("KeyP", KeyCode::KeyP),
    ("KeyQ", KeyCode::KeyQ),
    ("KeyR", KeyCode::KeyR),
    ("KeyS", KeyCode::KeyS),
    ("KeyT", KeyCode::KeyT),
    ("KeyU", KeyCode::KeyU),
    ("KeyV", KeyCode::KeyV),
    ("KeyW", KeyCode::KeyW),
    ("KeyX", KeyCode::KeyX),
    ("KeyY", KeyCode::KeyY),
    ("KeyZ", KeyCode::KeyZ),
    ("Minus", KeyCode::Minus),
    ("Period", KeyCode::Period),
    ("Quote", KeyCode::Quote),
    ("Semicolon", KeyCode::Semicolon),
    ("Slash", KeyCode::Slash),
    ("AltLeft", KeyCode::AltLeft),
    ("AltRight", KeyCode::AltRight),
    ("Backspace", KeyCode::Backspace),
    ("CapsLock", KeyCode::CapsLock),
    ("ContextMenu", KeyCode::ContextMenu),
    ("ControlLeft", KeyCode::ControlLeft),
    ("ControlRight", KeyCode::ControlRight),
    ("Enter", KeyCode::Enter),
    ("SuperLeft", KeyCode::SuperLeft),
    ("SuperRight", KeyCode::SuperRight),
    ("ShiftLeft", KeyCode::ShiftLeft),
    ("ShiftRight", KeyCode::ShiftRight),
    ("Space", KeyCode::Space),
    ("Tab", KeyCode::Tab),
    ("Convert", KeyCode::Convert),
    ("KanaMode", KeyCode::KanaMode),
    ("Lang1", KeyCode::Lang1),
    ("Lang2", KeyCode::Lang2),
    ("Lang3", KeyCode::Lang3),
    ("Lang4", KeyCode::Lang4),
    ("Lang5", KeyCode::Lang5),
    ("NonConvert", KeyCode::NonConvert),
    ("Delete", KeyCode::Delete),
    ("End", KeyCode::End),
    ("Help", KeyCode::Help),
    ("Home", KeyCode::Home),
    ("Insert", KeyCode::Insert),
    ("PageDown", KeyCode::PageDown),
    ("PageUp", KeyCode::PageUp),
    ("ArrowDown", KeyCode::ArrowDown),
    ("ArrowLeft", KeyCode::ArrowLeft),
    ("ArrowRight", KeyCode::ArrowRight),
    ("ArrowUp", KeyCode::ArrowUp),
    ("NumLock", KeyCode::NumLock),
    ("Numpad0", KeyCode::Numpad0),
    ("Numpad1", KeyCode::Numpad1),
    ("Numpad2", KeyCode::Numpad2),
    ("Numpad3", KeyCode::Numpad3),
    ("Numpad4", KeyCode::Numpad4),
    ("Numpad5", KeyCode::Numpad5),
    ("Numpad6", KeyCode::Numpad6),
    ("Numpad7", KeyCode::Numpad7),
    ("Numpad8", KeyCode::Numpad8),
    ("Numpad9", KeyCode::Numpad9),
    ("NumpadAdd", KeyCode::NumpadAdd),
    ("NumpadBackspace", KeyCode::NumpadBackspace),
    ("NumpadClear", KeyCode::NumpadClear),
    ("NumpadClearEntry", KeyCode::NumpadClearEntry),
    ("NumpadComma", KeyCode::NumpadComma),
    ("NumpadDecimal", KeyCode::NumpadDecimal),
    ("NumpadDivide", KeyCode::NumpadDivide),
    ("NumpadEnter", KeyCode::NumpadEnter),
    ("NumpadEqual", KeyCode::NumpadEqual),
    ("NumpadHash", KeyCode::NumpadHash),
    ("NumpadMemoryAdd", KeyCode::NumpadMemoryAdd),
    ("NumpadMemoryClear", KeyCode::NumpadMemoryClear),
    ("NumpadMemoryRecall", KeyCode::NumpadMemoryRecall),
    ("NumpadMemoryStore", KeyCode::NumpadMemoryStore),
    ("NumpadMemorySubtract", KeyCode::NumpadMemorySubtract),
    ("NumpadMultiply", KeyCode::NumpadMultiply),
    ("NumpadParenLeft", KeyCode::NumpadParenLeft),
    ("NumpadParenRight", KeyCode::NumpadParenRight),
    ("NumpadStar", KeyCode::NumpadStar),
    ("NumpadSubtract", KeyCode::NumpadSubtract),
    ("Escape", KeyCode::Escape),
    ("Fn", KeyCode::Fn),
    ("FnLock", KeyCode::FnLock),
    ("PrintScreen", KeyCode::PrintScreen),
    ("ScrollLock", KeyCode::ScrollLock),
    ("Pause", KeyCode::Pause),
    ("BrowserBack", KeyCode::BrowserBack),
    ("BrowserFavorites", KeyCode::BrowserFavorites),
    ("BrowserForward", KeyCode::BrowserForward),
    ("BrowserHome", KeyCode::BrowserHome),
    ("BrowserRefresh", KeyCode::BrowserRefresh),
    ("BrowserSearch", KeyCode::BrowserSearch),
    ("BrowserStop", KeyCode::BrowserStop),
    ("Eject", KeyCode::Eject),
    ("LaunchApp1", KeyCode::LaunchApp1),
    ("LaunchApp2", KeyCode::LaunchApp2),
    ("LaunchMail", KeyCode::LaunchMail),
    ("MediaPlayPause", KeyCode::MediaPlayPause),
    ("MediaSelect", KeyCode::MediaSelect),
    ("MediaStop", KeyCode::MediaStop),
    ("MediaTrackNext", KeyCode::MediaTrackNext),
    ("MediaTrackPrevious", KeyCode::MediaTrackPrevious),
    ("Power", KeyCode::Power),
    ("Sleep", KeyCode::Sleep),
    ("AudioVolumeDown", KeyCode::AudioVolumeDown),
    ("AudioVolumeMute", KeyCode::AudioVolumeMute),
    ("AudioVolumeUp", KeyCode::AudioVolumeUp),
    ("WakeUp", KeyCode::WakeUp),
    ("Meta", KeyCode::Meta),
    ("Hyper", KeyCode::Hyper),
    ("Turbo", KeyCode::Turbo),
    ("Abort", KeyCode::Abort),
    ("Resume", KeyCode::Resume),
    ("Suspend", KeyCode::Suspend),
    ("Again", KeyCode::Again),
    ("Copy", KeyCode::Copy),
    ("Cut", KeyCode::Cut),
    ("Find", KeyCode::Find),
    ("Open", KeyCode::Open),
    ("Paste", KeyCode::Paste),
    ("Props", KeyCode::Props),
    ("Select", KeyCode::Select),
    ("Undo", KeyCode::Undo),
    ("Hiragana", KeyCode::Hiragana),
    ("Katakana", KeyCode::Katakana),
    ("F1", KeyCode::F1),
    ("F2", KeyCode::F2),
    ("F3", KeyCode::F3),
    ("F4", KeyCode::F4),
    ("F5", KeyCode::F5),
    ("F6", KeyCode::F6),
    ("F7", KeyCode::F7),
    ("F8", KeyCode::F8),
    ("F9", KeyCode::F9),
    ("F10", KeyCode::F10),
    ("F11", KeyCode::F11),
    ("F12", KeyCode::F12),
    ("F13", KeyCode::F13),
    ("F14", KeyCode::F14),
    ("F15", KeyCode::F15),
    ("F16", KeyCode::F16),
    ("F17", KeyCode::F17),
    ("F18", KeyCode::F18),
    ("F19", KeyCode::F19),
    ("F20", KeyCode::F20),
    ("F21", KeyCode::F21),
    ("F22", KeyCode::F22),
    ("F23", KeyCode::F23),
    ("F24", KeyCode::F24),
    ("F25", KeyCode::F25),
    ("F26", KeyCode::F26),
    ("F27", KeyCode::F27),
    ("F28", KeyCode::F28),
    ("F29", KeyCode::F29),
];

fn keycode_to_name(key: KeyCode) -> String {
    match key {
        KeyCode::Unidentified(_) => "Unidentified".to_string(),
        _ => KEYCODE_NAMES
            .iter()
            .find(|(_, candidate)| *candidate == key)
            .map(|(name, _)| (*name).to_string())
            .unwrap_or_else(|| format!("{key:?}")),
    }
}

fn name_to_keycode(name: &str) -> Option<KeyCode> {
    KEYCODE_NAMES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, key)| *key)
}

fn parse_other(name: &str) -> Option<u32> {
    let inner = name.strip_prefix("Other(")?.strip_suffix(')')?;
    inner.parse().ok()
}

fn mouse_button_to_name(button: MouseButton) -> String {
    match button {
        MouseButton::Left => "Left".to_string(),
        MouseButton::Right => "Right".to_string(),
        MouseButton::Middle => "Middle".to_string(),
        MouseButton::Back => "Back".to_string(),
        MouseButton::Forward => "Forward".to_string(),
        MouseButton::Other(n) => format!("Other({n})"),
    }
}

fn name_to_mouse_button(name: &str) -> Option<MouseButton> {
    Some(match name {
        "Left" => MouseButton::Left,
        "Right" => MouseButton::Right,
        "Middle" => MouseButton::Middle,
        "Back" => MouseButton::Back,
        "Forward" => MouseButton::Forward,
        _ => MouseButton::Other(parse_other(name)? as u16),
    })
}

fn gamepad_button_to_name(button: GamepadButton) -> String {
    match button {
        GamepadButton::Other(n) => format!("Other({n})"),
        _ => GamepadButton::all()
            .iter()
            .find(|candidate| **candidate == button)
            .map(|candidate| format!("{candidate:?}"))
            .unwrap_or_else(|| format!("{button:?}")),
    }
}

fn name_to_gamepad_button(name: &str) -> Option<GamepadButton> {
    GamepadButton::all()
        .iter()
        .find(|candidate| format!("{candidate:?}") == name)
        .copied()
        .or_else(|| parse_other(name).map(GamepadButton::Other))
}

fn gamepad_axis_to_name(axis: GamepadAxis) -> String {
    match axis {
        GamepadAxis::Other(n) => format!("Other({n})"),
        _ => GamepadAxis::all()
            .iter()
            .find(|candidate| **candidate == axis)
            .map(|candidate| format!("{candidate:?}"))
            .unwrap_or_else(|| format!("{axis:?}")),
    }
}

fn name_to_gamepad_axis(name: &str) -> Option<GamepadAxis> {
    GamepadAxis::all()
        .iter()
        .find(|candidate| format!("{candidate:?}") == name)
        .copied()
        .or_else(|| parse_other(name).map(GamepadAxis::Other))
}

// ---------------------------------------------------------------------
// Keyboard table
// ---------------------------------------------------------------------

/// Keyboard bindings: one `Option<KeyCode>` slot per action, plus a
/// second slot for `Boost`. `None` means unbound (legal; the
/// producer contributes nothing for that action). Defaults are the
/// hard-coded keys of `intent.rs` / `main.rs` today.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardBindings {
    pub thrust_forward: Option<KeyCode>,
    pub thrust_back: Option<KeyCode>,
    pub thrust_right: Option<KeyCode>,
    pub thrust_left: Option<KeyCode>,
    pub thrust_up: Option<KeyCode>,
    pub thrust_down: Option<KeyCode>,
    /// First `Boost` slot (`ShiftLeft` by default).
    pub boost_primary: Option<KeyCode>,
    /// Second `Boost` slot (`ShiftRight` by default); OR-ed with
    /// the primary in the producer, as today.
    pub boost_secondary: Option<KeyCode>,
    pub warp_up: Option<KeyCode>,
    pub warp_down: Option<KeyCode>,
    pub pause: Option<KeyCode>,
    pub hud: Option<KeyCode>,
    pub orbit_lines: Option<KeyCode>,
    /// Mouse-capture toggle key (`Escape`, reserved; captures of
    /// this slot are rejected, see `is_reserved_key`).
    pub capture: Option<KeyCode>,
    pub undock: Option<KeyCode>,
}

impl Default for KeyboardBindings {
    fn default() -> Self {
        Self {
            thrust_forward: Some(KeyCode::KeyW),
            thrust_back: Some(KeyCode::KeyS),
            thrust_right: Some(KeyCode::KeyD),
            thrust_left: Some(KeyCode::KeyA),
            thrust_up: Some(KeyCode::KeyR),
            thrust_down: Some(KeyCode::KeyF),
            boost_primary: Some(KeyCode::ShiftLeft),
            boost_secondary: Some(KeyCode::ShiftRight),
            warp_up: Some(KeyCode::PageUp),
            warp_down: Some(KeyCode::PageDown),
            pause: Some(KeyCode::KeyP),
            hud: Some(KeyCode::KeyH),
            orbit_lines: Some(KeyCode::KeyO),
            capture: Some(KeyCode::Escape),
            undock: Some(KeyCode::Backspace),
        }
    }
}

impl KeyboardBindings {
    /// The key bound to `action` in `direction` (see [`Direction`]
    /// for the negative-slot mapping). Pure: no Bevy input reads.
    pub fn key_for(&self, action: Action, direction: Direction) -> Option<KeyCode> {
        use Direction::{Negative, Positive};
        let slot = match (action, direction) {
            (Action::ThrustForward, Positive) => &self.thrust_forward,
            (Action::ThrustForward, Negative) => &self.thrust_back,
            (Action::ThrustBack, Positive) => &self.thrust_back,
            (Action::ThrustBack, Negative) => &self.thrust_forward,
            (Action::ThrustRight, Positive) => &self.thrust_right,
            (Action::ThrustRight, Negative) => &self.thrust_left,
            (Action::ThrustLeft, Positive) => &self.thrust_left,
            (Action::ThrustLeft, Negative) => &self.thrust_right,
            (Action::ThrustUp, Positive) => &self.thrust_up,
            (Action::ThrustUp, Negative) => &self.thrust_down,
            (Action::ThrustDown, Positive) => &self.thrust_down,
            (Action::ThrustDown, Negative) => &self.thrust_up,
            (Action::Boost, Positive) => &self.boost_primary,
            (Action::Boost, Negative) => &self.boost_secondary,
            (Action::WarpUp, Positive) => &self.warp_up,
            (Action::WarpUp, Negative) => &self.warp_down,
            (Action::WarpDown, Positive) => &self.warp_down,
            (Action::WarpDown, Negative) => &self.warp_up,
            (Action::Pause, Positive) => &self.pause,
            (Action::Hud, Positive) => &self.hud,
            (Action::OrbitLines, Positive) => &self.orbit_lines,
            (Action::Capture, Positive) => &self.capture,
            (Action::Undock, Positive) => &self.undock,
            // Single-slot actions have no negative slot.
            (
                Action::Pause | Action::Hud | Action::OrbitLines | Action::Capture | Action::Undock,
                Negative,
            ) => return None,
        };
        *slot
    }

    /// Set the slot selected by `(action, direction)`. Returns
    /// `false` (and changes nothing) for unsupported directions.
    pub fn set_key(&mut self, action: Action, direction: Direction, key: Option<KeyCode>) -> bool {
        use Direction::{Negative, Positive};
        let slot = match (action, direction) {
            (Action::ThrustForward, Positive) => &mut self.thrust_forward,
            (Action::ThrustForward, Negative) => &mut self.thrust_back,
            (Action::ThrustBack, Positive) => &mut self.thrust_back,
            (Action::ThrustBack, Negative) => &mut self.thrust_forward,
            (Action::ThrustRight, Positive) => &mut self.thrust_right,
            (Action::ThrustRight, Negative) => &mut self.thrust_left,
            (Action::ThrustLeft, Positive) => &mut self.thrust_left,
            (Action::ThrustLeft, Negative) => &mut self.thrust_right,
            (Action::ThrustUp, Positive) => &mut self.thrust_up,
            (Action::ThrustUp, Negative) => &mut self.thrust_down,
            (Action::ThrustDown, Positive) => &mut self.thrust_down,
            (Action::ThrustDown, Negative) => &mut self.thrust_up,
            (Action::Boost, Positive) => &mut self.boost_primary,
            (Action::Boost, Negative) => &mut self.boost_secondary,
            (Action::WarpUp, Positive) => &mut self.warp_up,
            (Action::WarpUp, Negative) => &mut self.warp_down,
            (Action::WarpDown, Positive) => &mut self.warp_down,
            (Action::WarpDown, Negative) => &mut self.warp_up,
            (Action::Pause, Positive) => &mut self.pause,
            (Action::Hud, Positive) => &mut self.hud,
            (Action::OrbitLines, Positive) => &mut self.orbit_lines,
            (Action::Capture, Positive) => &mut self.capture,
            (Action::Undock, Positive) => &mut self.undock,
            (
                Action::Pause | Action::Hud | Action::OrbitLines | Action::Capture | Action::Undock,
                Negative,
            ) => return false,
        };
        *slot = key;
        true
    }

    /// True when the action's primary (positive) slot is bound.
    pub fn is_bound(&self, action: Action) -> bool {
        self.key_for(action, Direction::Positive).is_some()
    }

    /// `(positive, negative)` keys for a two-slot action (thrust,
    /// warp, `Boost`), or `None` when the action has no negative
    /// slot or either side is unbound.
    pub fn direction_pair(&self, action: Action) -> Option<(KeyCode, KeyCode)> {
        Some((
            self.key_for(action, Direction::Positive)?,
            self.key_for(action, Direction::Negative)?,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
struct KeyboardBindingsDto {
    thrust_forward: Option<String>,
    thrust_back: Option<String>,
    thrust_right: Option<String>,
    thrust_left: Option<String>,
    thrust_up: Option<String>,
    thrust_down: Option<String>,
    boost_primary: Option<String>,
    boost_secondary: Option<String>,
    warp_up: Option<String>,
    warp_down: Option<String>,
    pause: Option<String>,
    hud: Option<String>,
    orbit_lines: Option<String>,
    capture: Option<String>,
    undock: Option<String>,
}

fn dto_key(key: Option<KeyCode>) -> Option<String> {
    key.map(keycode_to_name)
}

fn from_dto_key(name: Option<String>) -> Option<KeyCode> {
    name.and_then(|name| name_to_keycode(&name))
}

impl From<&KeyboardBindings> for KeyboardBindingsDto {
    fn from(b: &KeyboardBindings) -> Self {
        Self {
            thrust_forward: dto_key(b.thrust_forward),
            thrust_back: dto_key(b.thrust_back),
            thrust_right: dto_key(b.thrust_right),
            thrust_left: dto_key(b.thrust_left),
            thrust_up: dto_key(b.thrust_up),
            thrust_down: dto_key(b.thrust_down),
            boost_primary: dto_key(b.boost_primary),
            boost_secondary: dto_key(b.boost_secondary),
            warp_up: dto_key(b.warp_up),
            warp_down: dto_key(b.warp_down),
            pause: dto_key(b.pause),
            hud: dto_key(b.hud),
            orbit_lines: dto_key(b.orbit_lines),
            capture: dto_key(b.capture),
            undock: dto_key(b.undock),
        }
    }
}

impl From<KeyboardBindingsDto> for KeyboardBindings {
    fn from(dto: KeyboardBindingsDto) -> Self {
        Self {
            thrust_forward: from_dto_key(dto.thrust_forward),
            thrust_back: from_dto_key(dto.thrust_back),
            thrust_right: from_dto_key(dto.thrust_right),
            thrust_left: from_dto_key(dto.thrust_left),
            thrust_up: from_dto_key(dto.thrust_up),
            thrust_down: from_dto_key(dto.thrust_down),
            boost_primary: from_dto_key(dto.boost_primary),
            boost_secondary: from_dto_key(dto.boost_secondary),
            warp_up: from_dto_key(dto.warp_up),
            warp_down: from_dto_key(dto.warp_down),
            pause: from_dto_key(dto.pause),
            hud: from_dto_key(dto.hud),
            orbit_lines: from_dto_key(dto.orbit_lines),
            capture: from_dto_key(dto.capture),
            undock: from_dto_key(dto.undock),
        }
    }
}

impl Serialize for KeyboardBindings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        KeyboardBindingsDto::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for KeyboardBindings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(KeyboardBindingsDto::deserialize(deserializer)?.into())
    }
}

// ---------------------------------------------------------------------
// Gamepad table
// ---------------------------------------------------------------------

/// Gamepad bindings: one `Option<GamepadBinding>` slot per action
/// (second slot for `Boost`), plus the producer shaping values that
/// today live in `intent_gamepad::GamepadIntentConfig` (deadzones,
/// look/roll rates). Defaults are the Xbox table of
/// `docs/research/gamepad.md` §4 / `GamepadMapping::default`.
/// `Capture` and `Undock` have no gamepad default: mouse capture is
/// never pad-driven and undock is keyboard-only today.
#[derive(Clone, Debug, PartialEq)]
pub struct GamepadBindings {
    pub thrust_forward: Option<GamepadBinding>,
    pub thrust_back: Option<GamepadBinding>,
    pub thrust_right: Option<GamepadBinding>,
    pub thrust_left: Option<GamepadBinding>,
    pub thrust_up: Option<GamepadBinding>,
    pub thrust_down: Option<GamepadBinding>,
    pub boost_primary: Option<GamepadBinding>,
    pub boost_secondary: Option<GamepadBinding>,
    pub warp_up: Option<GamepadBinding>,
    pub warp_down: Option<GamepadBinding>,
    pub pause: Option<GamepadBinding>,
    pub hud: Option<GamepadBinding>,
    pub orbit_lines: Option<GamepadBinding>,
    pub capture: Option<GamepadBinding>,
    pub undock: Option<GamepadBinding>,
    pub stick_deadzone: f32,
    pub trigger_deadzone: f32,
    pub look_rate: f32,
    pub roll_rate: f32,
}

impl Default for GamepadBindings {
    fn default() -> Self {
        use GamepadAxis as Axis;
        use GamepadBinding as B;
        use GamepadButton as Btn;
        Self {
            thrust_forward: Some(B::Button(Btn::RightTrigger2)),
            thrust_back: Some(B::Button(Btn::LeftTrigger2)),
            // Opposite actions share one stick axis with opposite
            // `inverted` (see PhysicalInput::PadAxis).
            thrust_right: Some(B::Axis {
                axis: Axis::LeftStickX,
                inverted: false,
            }),
            thrust_left: Some(B::Axis {
                axis: Axis::LeftStickX,
                inverted: true,
            }),
            thrust_up: Some(B::Axis {
                axis: Axis::LeftStickY,
                inverted: true,
            }),
            thrust_down: Some(B::Axis {
                axis: Axis::LeftStickY,
                inverted: false,
            }),
            boost_primary: Some(B::Button(Btn::LeftTrigger)),
            boost_secondary: Some(B::Button(Btn::RightTrigger)),
            warp_up: Some(B::Button(Btn::DPadUp)),
            warp_down: Some(B::Button(Btn::DPadDown)),
            pause: Some(B::Button(Btn::Start)),
            hud: Some(B::Button(Btn::North)),
            orbit_lines: Some(B::Button(Btn::West)),
            capture: None,
            undock: None,
            stick_deadzone: 0.15,
            trigger_deadzone: 0.1,
            look_rate: 1.8,
            roll_rate: 1.5,
        }
    }
}

impl GamepadBindings {
    /// The binding for `action` in `direction`, with the same
    /// negative-slot mapping as [`KeyboardBindings::key_for`].
    pub fn binding_for(&self, action: Action, direction: Direction) -> Option<GamepadBinding> {
        use Direction::{Negative, Positive};
        let slot = match (action, direction) {
            (Action::ThrustForward, Positive) => &self.thrust_forward,
            (Action::ThrustForward, Negative) => &self.thrust_back,
            (Action::ThrustBack, Positive) => &self.thrust_back,
            (Action::ThrustBack, Negative) => &self.thrust_forward,
            (Action::ThrustRight, Positive) => &self.thrust_right,
            (Action::ThrustRight, Negative) => &self.thrust_left,
            (Action::ThrustLeft, Positive) => &self.thrust_left,
            (Action::ThrustLeft, Negative) => &self.thrust_right,
            (Action::ThrustUp, Positive) => &self.thrust_up,
            (Action::ThrustUp, Negative) => &self.thrust_down,
            (Action::ThrustDown, Positive) => &self.thrust_down,
            (Action::ThrustDown, Negative) => &self.thrust_up,
            (Action::Boost, Positive) => &self.boost_primary,
            (Action::Boost, Negative) => &self.boost_secondary,
            (Action::WarpUp, Positive) => &self.warp_up,
            (Action::WarpUp, Negative) => &self.warp_down,
            (Action::WarpDown, Positive) => &self.warp_down,
            (Action::WarpDown, Negative) => &self.warp_up,
            (Action::Pause, Positive) => &self.pause,
            (Action::Hud, Positive) => &self.hud,
            (Action::OrbitLines, Positive) => &self.orbit_lines,
            (Action::Capture, Positive) => &self.capture,
            (Action::Undock, Positive) => &self.undock,
            (
                Action::Pause | Action::Hud | Action::OrbitLines | Action::Capture | Action::Undock,
                Negative,
            ) => return None,
        };
        *slot
    }

    /// Set the slot selected by `(action, direction)`; `false` (and
    /// no change) for unsupported directions.
    pub fn set_binding(
        &mut self,
        action: Action,
        direction: Direction,
        binding: Option<GamepadBinding>,
    ) -> bool {
        use Direction::{Negative, Positive};
        let slot = match (action, direction) {
            (Action::ThrustForward, Positive) => &mut self.thrust_forward,
            (Action::ThrustForward, Negative) => &mut self.thrust_back,
            (Action::ThrustBack, Positive) => &mut self.thrust_back,
            (Action::ThrustBack, Negative) => &mut self.thrust_forward,
            (Action::ThrustRight, Positive) => &mut self.thrust_right,
            (Action::ThrustRight, Negative) => &mut self.thrust_left,
            (Action::ThrustLeft, Positive) => &mut self.thrust_left,
            (Action::ThrustLeft, Negative) => &mut self.thrust_right,
            (Action::ThrustUp, Positive) => &mut self.thrust_up,
            (Action::ThrustUp, Negative) => &mut self.thrust_down,
            (Action::ThrustDown, Positive) => &mut self.thrust_down,
            (Action::ThrustDown, Negative) => &mut self.thrust_up,
            (Action::Boost, Positive) => &mut self.boost_primary,
            (Action::Boost, Negative) => &mut self.boost_secondary,
            (Action::WarpUp, Positive) => &mut self.warp_up,
            (Action::WarpUp, Negative) => &mut self.warp_down,
            (Action::WarpDown, Positive) => &mut self.warp_down,
            (Action::WarpDown, Negative) => &mut self.warp_up,
            (Action::Pause, Positive) => &mut self.pause,
            (Action::Hud, Positive) => &mut self.hud,
            (Action::OrbitLines, Positive) => &mut self.orbit_lines,
            (Action::Capture, Positive) => &mut self.capture,
            (Action::Undock, Positive) => &mut self.undock,
            (
                Action::Pause | Action::Hud | Action::OrbitLines | Action::Capture | Action::Undock,
                Negative,
            ) => return false,
        };
        *slot = binding;
        true
    }

    /// True when the action's primary (positive) slot is bound.
    pub fn is_bound(&self, action: Action) -> bool {
        self.binding_for(action, Direction::Positive).is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum GamepadBindingDto {
    Button { button: String },
    Axis { axis: String, inverted: bool },
}

impl From<GamepadBinding> for GamepadBindingDto {
    fn from(binding: GamepadBinding) -> Self {
        match binding {
            GamepadBinding::Button(button) => Self::Button {
                button: gamepad_button_to_name(button),
            },
            GamepadBinding::Axis { axis, inverted } => Self::Axis {
                axis: gamepad_axis_to_name(axis),
                inverted,
            },
        }
    }
}

impl TryFrom<GamepadBindingDto> for GamepadBinding {
    type Error = ();
    fn try_from(dto: GamepadBindingDto) -> Result<Self, Self::Error> {
        match dto {
            GamepadBindingDto::Button { button } => {
                Ok(Self::Button(name_to_gamepad_button(&button).ok_or(())?))
            }
            GamepadBindingDto::Axis { axis, inverted } => Ok(Self::Axis {
                axis: name_to_gamepad_axis(&axis).ok_or(())?,
                inverted,
            }),
        }
    }
}

fn dto_binding(binding: Option<GamepadBinding>) -> Option<GamepadBindingDto> {
    binding.map(GamepadBindingDto::from)
}

fn from_dto_binding(dto: Option<GamepadBindingDto>) -> Option<GamepadBinding> {
    dto.and_then(|b| GamepadBinding::try_from(b).ok())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
struct GamepadBindingsDto {
    thrust_forward: Option<GamepadBindingDto>,
    thrust_back: Option<GamepadBindingDto>,
    thrust_right: Option<GamepadBindingDto>,
    thrust_left: Option<GamepadBindingDto>,
    thrust_up: Option<GamepadBindingDto>,
    thrust_down: Option<GamepadBindingDto>,
    boost_primary: Option<GamepadBindingDto>,
    boost_secondary: Option<GamepadBindingDto>,
    warp_up: Option<GamepadBindingDto>,
    warp_down: Option<GamepadBindingDto>,
    pause: Option<GamepadBindingDto>,
    hud: Option<GamepadBindingDto>,
    orbit_lines: Option<GamepadBindingDto>,
    capture: Option<GamepadBindingDto>,
    undock: Option<GamepadBindingDto>,
    stick_deadzone: f32,
    trigger_deadzone: f32,
    look_rate: f32,
    roll_rate: f32,
}

impl From<&GamepadBindings> for GamepadBindingsDto {
    fn from(b: &GamepadBindings) -> Self {
        Self {
            thrust_forward: dto_binding(b.thrust_forward),
            thrust_back: dto_binding(b.thrust_back),
            thrust_right: dto_binding(b.thrust_right),
            thrust_left: dto_binding(b.thrust_left),
            thrust_up: dto_binding(b.thrust_up),
            thrust_down: dto_binding(b.thrust_down),
            boost_primary: dto_binding(b.boost_primary),
            boost_secondary: dto_binding(b.boost_secondary),
            warp_up: dto_binding(b.warp_up),
            warp_down: dto_binding(b.warp_down),
            pause: dto_binding(b.pause),
            hud: dto_binding(b.hud),
            orbit_lines: dto_binding(b.orbit_lines),
            capture: dto_binding(b.capture),
            undock: dto_binding(b.undock),
            stick_deadzone: b.stick_deadzone,
            trigger_deadzone: b.trigger_deadzone,
            look_rate: b.look_rate,
            roll_rate: b.roll_rate,
        }
    }
}

fn valid_deadzone(value: f32, default: f32) -> f32 {
    if value.is_finite() && (0.0..1.0).contains(&value) {
        value
    } else {
        default
    }
}

fn valid_rate(value: f32, default: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        default
    }
}

impl From<GamepadBindingsDto> for GamepadBindings {
    fn from(dto: GamepadBindingsDto) -> Self {
        Self {
            thrust_forward: from_dto_binding(dto.thrust_forward),
            thrust_back: from_dto_binding(dto.thrust_back),
            thrust_right: from_dto_binding(dto.thrust_right),
            thrust_left: from_dto_binding(dto.thrust_left),
            thrust_up: from_dto_binding(dto.thrust_up),
            thrust_down: from_dto_binding(dto.thrust_down),
            boost_primary: from_dto_binding(dto.boost_primary),
            boost_secondary: from_dto_binding(dto.boost_secondary),
            warp_up: from_dto_binding(dto.warp_up),
            warp_down: from_dto_binding(dto.warp_down),
            pause: from_dto_binding(dto.pause),
            hud: from_dto_binding(dto.hud),
            orbit_lines: from_dto_binding(dto.orbit_lines),
            capture: from_dto_binding(dto.capture),
            undock: from_dto_binding(dto.undock),
            stick_deadzone: valid_deadzone(dto.stick_deadzone, 0.15),
            trigger_deadzone: valid_deadzone(dto.trigger_deadzone, 0.1),
            look_rate: valid_rate(dto.look_rate, 1.8),
            roll_rate: valid_rate(dto.roll_rate, 1.5),
        }
    }
}

impl Serialize for GamepadBindings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        GamepadBindingsDto::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for GamepadBindings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(GamepadBindingsDto::deserialize(deserializer)?.into())
    }
}

// ---------------------------------------------------------------------
// Mouse table
// ---------------------------------------------------------------------

/// Mouse bindings: mouse look is motion, not a binding
/// (remapping.md §2.3), so the table holds only the look
/// sensitivity and the two `Capture` slots. Defaults are
/// `intent.rs::MOUSE_SENSITIVITY` / `Escape` / left click.
#[derive(Clone, Debug, PartialEq)]
pub struct MouseBindings {
    pub sensitivity: f32,
    /// `Capture` / `Negative`: the key that toggles cursor capture.
    pub capture_key: Option<KeyCode>,
    /// `Capture` / `Positive`: the button that captures the cursor.
    pub capture_button: Option<MouseButton>,
}

impl Default for MouseBindings {
    fn default() -> Self {
        Self {
            sensitivity: 0.003,
            capture_key: Some(KeyCode::Escape),
            capture_button: Some(MouseButton::Left),
        }
    }
}

impl MouseBindings {
    /// The binding for `action` in `direction`. Only `Capture` is
    /// bound on the mouse family; every other action returns `None`.
    pub fn binding_for(&self, action: Action, direction: Direction) -> Option<MouseBinding> {
        match (action, direction) {
            (Action::Capture, Direction::Positive) => self.capture_button.map(MouseBinding::Button),
            (Action::Capture, Direction::Negative) => self.capture_key.map(MouseBinding::Key),
            _ => None,
        }
    }

    /// Set the `Capture` slot selected by `direction`; `false` (and
    /// no change) for any other action.
    pub fn set_binding(
        &mut self,
        action: Action,
        direction: Direction,
        binding: Option<MouseBinding>,
    ) -> bool {
        match (action, direction) {
            (Action::Capture, Direction::Positive) => match binding {
                Some(MouseBinding::Button(button)) => {
                    self.capture_button = Some(button);
                    true
                }
                None => {
                    self.capture_button = None;
                    true
                }
                Some(MouseBinding::Key(_)) => false,
            },
            (Action::Capture, Direction::Negative) => match binding {
                Some(MouseBinding::Key(key)) => {
                    self.capture_key = Some(key);
                    true
                }
                None => {
                    self.capture_key = None;
                    true
                }
                Some(MouseBinding::Button(_)) => false,
            },
            _ => false,
        }
    }

    /// True only for `Capture` with both slots bound.
    pub fn is_bound(&self, action: Action) -> bool {
        matches!(action, Action::Capture)
            && self.capture_key.is_some()
            && self.capture_button.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
struct MouseBindingsDto {
    sensitivity: f32,
    capture_key: Option<String>,
    capture_button: Option<String>,
}

impl From<&MouseBindings> for MouseBindingsDto {
    fn from(b: &MouseBindings) -> Self {
        Self {
            sensitivity: b.sensitivity,
            capture_key: dto_key(b.capture_key),
            capture_button: b.capture_button.map(mouse_button_to_name),
        }
    }
}

impl From<MouseBindingsDto> for MouseBindings {
    fn from(dto: MouseBindingsDto) -> Self {
        Self {
            sensitivity: if dto.sensitivity.is_finite() && dto.sensitivity > 0.0 {
                dto.sensitivity
            } else {
                0.003
            },
            capture_key: from_dto_key(dto.capture_key),
            capture_button: dto
                .capture_button
                .and_then(|name| name_to_mouse_button(&name)),
        }
    }
}

impl Serialize for MouseBindings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MouseBindingsDto::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MouseBindings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(MouseBindingsDto::deserialize(deserializer)?.into())
    }
}

// ---------------------------------------------------------------------
// Aggregate resource + conflict detection / load resolution
// ---------------------------------------------------------------------

/// All binding tables, as one Bevy resource. Producers (once
/// wired) read their family's table only; `ShipIntent`, physics,
/// and the replay log never see this resource.
#[derive(Resource, Clone, Debug, PartialEq, Default)]
pub struct Bindings {
    pub keyboard: KeyboardBindings,
    pub gamepad: GamepadBindings,
    pub mouse: MouseBindings,
}

impl Bindings {
    /// Keyboard convenience: the key bound to `action` in
    /// `direction`. Equivalent to
    /// `self.keyboard.key_for(action, direction)`.
    pub fn key_for(&self, action: Action, direction: Direction) -> Option<KeyCode> {
        self.keyboard.key_for(action, direction)
    }

    /// Whether `action` is bound in `family` (primary slot; `Mouse`
    /// requires both `Capture` slots, see `MouseBindings::is_bound`).
    pub fn is_bound(&self, action: Action, family: InputFamily) -> bool {
        match family {
            InputFamily::Keyboard => self.keyboard.is_bound(action),
            InputFamily::Gamepad => self.gamepad.is_bound(action),
            InputFamily::Mouse => self.mouse.is_bound(action),
        }
    }

    /// The physical input bound to a slot, if any.
    fn physical_input_for(
        &self,
        family: InputFamily,
        action: Action,
        direction: Direction,
    ) -> Option<PhysicalInput> {
        match family {
            InputFamily::Keyboard => self
                .keyboard
                .key_for(action, direction)
                .map(PhysicalInput::Key),
            InputFamily::Gamepad => self
                .gamepad
                .binding_for(action, direction)
                .map(PhysicalInput::from),
            InputFamily::Mouse => self
                .mouse
                .binding_for(action, direction)
                .map(PhysicalInput::from),
        }
    }

    /// Write a physical input into a slot (`None` unbinds).
    /// Returns `false` (and changes nothing) when the input kind
    /// does not fit the family or the slot is unsupported.
    pub fn set_physical(
        &mut self,
        family: InputFamily,
        action: Action,
        direction: Direction,
        input: Option<PhysicalInput>,
    ) -> bool {
        match family {
            InputFamily::Keyboard => match input {
                Some(PhysicalInput::Key(key)) => {
                    self.keyboard.set_key(action, direction, Some(key))
                }
                None => self.keyboard.set_key(action, direction, None),
                Some(_) => false,
            },
            InputFamily::Gamepad => match input {
                Some(PhysicalInput::PadButton(button)) => self.gamepad.set_binding(
                    action,
                    direction,
                    Some(GamepadBinding::Button(button)),
                ),
                Some(PhysicalInput::PadAxis { axis, inverted }) => self.gamepad.set_binding(
                    action,
                    direction,
                    Some(GamepadBinding::Axis { axis, inverted }),
                ),
                None => self.gamepad.set_binding(action, direction, None),
                Some(_) => false,
            },
            InputFamily::Mouse => match input {
                Some(PhysicalInput::Key(key)) => {
                    self.mouse
                        .set_binding(action, direction, Some(MouseBinding::Key(key)))
                }
                Some(PhysicalInput::MouseButton(button)) => {
                    self.mouse
                        .set_binding(action, direction, Some(MouseBinding::Button(button)))
                }
                None => self.mouse.set_binding(action, direction, None),
                Some(_) => false,
            },
        }
    }

    /// Does binding `input` to `(action, direction)` clash with any
    /// *other* slot in the same family? The identical slot is
    /// excluded, so re-binding an action to its current input is
    /// not a conflict. Rules: identical physical inputs conflict;
    /// the same pad axis conflicts at any `inverted` value, except
    /// that opposite actions may share an axis with opposite
    /// `inverted` values (one stick driving both directions).
    pub fn find_conflict(
        &self,
        family: InputFamily,
        action: Action,
        direction: Direction,
        input: PhysicalInput,
    ) -> Option<Conflict> {
        for existing_action in Action::ALL {
            for existing_direction in Direction::ALL {
                if existing_action == action && existing_direction == direction {
                    continue;
                }
                let Some(existing) =
                    self.physical_input_for(family, existing_action, existing_direction)
                else {
                    continue;
                };
                if inputs_conflict(action, input, existing_action, existing) {
                    return Some(Conflict {
                        family,
                        action,
                        direction,
                        existing_action,
                        existing_direction,
                        input,
                        existing_input: existing,
                    });
                }
            }
        }
        None
    }

    /// All conflicts in the tables, in `Action` declaration order
    /// (positive slot before negative). A slot is reported once,
    /// against the earliest claim on its input; later slots on the
    /// same input are the conflicts, never the first claim.
    pub fn validate(&self) -> Vec<Conflict> {
        let mut conflicts = Vec::new();
        for family in InputFamily::ALL {
            let mut claims: Vec<(Action, Direction, PhysicalInput)> = Vec::new();
            // Each physical input is reported once, against its
            // earliest claim; later slots on the same input do not
            // produce duplicate reports.
            let mut reported: Vec<PhysicalInput> = Vec::new();
            for action in Action::ALL {
                for direction in Direction::ALL {
                    let Some(input) = self.physical_input_for(family, action, direction) else {
                        continue;
                    };
                    if let Some((existing_action, existing_direction, existing_input)) = claims
                        .iter()
                        .find(|(a, _, existing)| inputs_conflict(*a, *existing, action, input))
                    {
                        if !reported.contains(&input) {
                            reported.push(input);
                            conflicts.push(Conflict {
                                family,
                                action,
                                direction,
                                existing_action: *existing_action,
                                existing_direction: *existing_direction,
                                input,
                                existing_input: *existing_input,
                            });
                        }
                    } else {
                        claims.push((action, direction, input));
                    }
                }
            }
        }
        conflicts
    }

    /// Load-time conflict resolution (remapping.md §4.3): walk each
    /// family in `Action` declaration order, keep the first claim
    /// on every physical input, and reset every later conflicting
    /// slot to its default-profile binding (or unbind it if the
    /// default itself is already claimed). Returns the repaired
    /// table and every conflict found, in scan order. A clean
    /// table is returned unchanged.
    pub fn resolve_conflicts(&self) -> (Bindings, Vec<Conflict>) {
        let conflicts = self.validate();
        if conflicts.is_empty() {
            return (self.clone(), conflicts);
        }
        let defaults = Bindings::default();
        let mut fixed = self.clone();
        for family in InputFamily::ALL {
            let mut claims: Vec<(Action, Direction, PhysicalInput)> = Vec::new();
            for action in Action::ALL {
                for direction in Direction::ALL {
                    let Some(input) = fixed.physical_input_for(family, action, direction) else {
                        continue;
                    };
                    let clashes = claims
                        .iter()
                        .any(|(a, _, existing)| inputs_conflict(*a, *existing, action, input));
                    if !clashes {
                        claims.push((action, direction, input));
                        continue;
                    }
                    let fallback = defaults.physical_input_for(family, action, direction);
                    let replacement = match fallback {
                        Some(candidate)
                            if claims.iter().any(|(a, _, existing)| {
                                inputs_conflict(*a, *existing, action, candidate)
                            }) =>
                        {
                            None
                        }
                        other => other,
                    };
                    fixed.set_physical(family, action, direction, replacement);
                    if let Some(kept) = replacement {
                        claims.push((action, direction, kept));
                    }
                }
            }
        }
        (fixed, conflicts)
    }
}

/// Two slots clash when they use the same physical input. A pad
/// axis clashes at any `inverted` value, except an opposite-action
/// pair sharing the axis with opposite `inverted` (the one-axis
/// two-directions representation).
fn inputs_conflict(a_action: Action, a: PhysicalInput, b_action: Action, b: PhysicalInput) -> bool {
    // Opposite actions may share one physical input (the dual-slot
    // scheme maps e.g. "forward" and "not back" to the same key/axis);
    // any other pair conflicts on an identical input.
    let opposites = a_action.is_opposite_pair(b_action);
    match (a, b) {
        (PhysicalInput::Key(x), PhysicalInput::Key(y)) => x == y && !opposites,
        (PhysicalInput::MouseButton(x), PhysicalInput::MouseButton(y)) => x == y && !opposites,
        (PhysicalInput::PadButton(x), PhysicalInput::PadButton(y)) => x == y && !opposites,
        (
            PhysicalInput::PadAxis {
                axis: a_axis,
                inverted: a_inverted,
            },
            PhysicalInput::PadAxis {
                axis: b_axis,
                inverted: b_inverted,
            },
        ) => {
            // Opposite actions may share one stick axis (the two
            // directions of the stick); any other pair conflicts only
            // when both claim the same physical direction on that axis
            // (same axis and same `inverted`).
            a_axis == b_axis && a_inverted == b_inverted && !a_action.is_opposite_pair(b_action)
        }
        _ => false,
    }
}

/// A duplicate physical binding found within one family. `action`
/// / `direction` is the (later, losing) slot, `existing_*` the
/// earlier claim that wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub family: InputFamily,
    pub action: Action,
    pub direction: Direction,
    pub existing_action: Action,
    pub existing_direction: Direction,
    pub input: PhysicalInput,
    pub existing_input: PhysicalInput,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct BindingsDto {
    keyboard: KeyboardBindingsDto,
    gamepad: GamepadBindingsDto,
    mouse: MouseBindingsDto,
}

impl From<&Bindings> for BindingsDto {
    fn from(b: &Bindings) -> Self {
        Self {
            keyboard: KeyboardBindingsDto::from(&b.keyboard),
            gamepad: GamepadBindingsDto::from(&b.gamepad),
            mouse: MouseBindingsDto::from(&b.mouse),
        }
    }
}

impl From<BindingsDto> for Bindings {
    fn from(dto: BindingsDto) -> Self {
        Self {
            keyboard: dto.keyboard.into(),
            gamepad: dto.gamepad.into(),
            mouse: dto.mouse.into(),
        }
    }
}

impl Serialize for Bindings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        BindingsDto::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Bindings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(BindingsDto::deserialize(deserializer)?.into())
    }
}

// ---------------------------------------------------------------------
// Capture state machine
// ---------------------------------------------------------------------

/// Why a [`RemapCapture::begin`] was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// A capture is already in progress.
    Busy,
    /// The family / direction cannot bind this action (e.g. a
    /// mouse capture for a thrust action, or the negative slot of
    /// a single-slot action).
    Unsupported { action: Action, family: InputFamily },
}

/// Why an offered input was rejected during capture. Rejections
/// keep the capture open so the user can try another input; only
/// a successful, conflict-free offer (or `Escape` / timeout /
/// explicit cancel) leaves `Capturing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Reserved,
    WrongKind,
    Conflict(Conflict),
}

/// Result of offering one fresh input to [`RemapCapture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// Not capturing, wrong family, or (for axes) below threshold:
    /// nothing happened, capture state unchanged.
    Ignored,
    /// `Escape` was offered; capture cancelled, table untouched.
    Cancelled,
    /// Accepted: the binding was written and capture returned to
    /// `Idle`. The caller must have run this *before* the input
    /// producers for the frame so the captured input cannot also
    /// act as intent (remapping.md §3.1).
    Committed,
    Rejected(RejectReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum CaptureState {
    #[default]
    Idle,
    Capturing {
        action: Action,
        family: InputFamily,
        direction: Direction,
        elapsed: f32,
    },
}

/// Remap capture state. Pure decision layer: the (future) capture
/// system feeds it only *fresh* inputs (`just_pressed` keys,
/// first crossing of [`CAPTURE_AXIS_THRESHOLD`]) and the producers
/// stay suppressed while [`RemapCapture::is_capturing`] holds.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Default)]
pub struct RemapCapture {
    pub state: CaptureState,
}

impl RemapCapture {
    pub fn is_capturing(&self) -> bool {
        matches!(self.state, CaptureState::Capturing { .. })
    }

    /// The capture in progress, if any.
    pub fn target(&self) -> Option<(Action, InputFamily, Direction)> {
        match self.state {
            CaptureState::Capturing {
                action,
                family,
                direction,
                ..
            } => Some((action, family, direction)),
            CaptureState::Idle => None,
        }
    }

    /// Enter `Capturing` for one slot. Returns `Err` without
    /// changing state when busy or when the family/direction
    /// cannot bind the action.
    pub fn begin(
        &mut self,
        action: Action,
        family: InputFamily,
        direction: Direction,
    ) -> Result<(), CaptureError> {
        if self.is_capturing() {
            return Err(CaptureError::Busy);
        }
        if !supports(family, action, direction) {
            return Err(CaptureError::Unsupported { action, family });
        }
        self.state = CaptureState::Capturing {
            action,
            family,
            direction,
            elapsed: 0.0,
        };
        Ok(())
    }

    /// Abandon the capture without changing the table.
    pub fn cancel(&mut self) {
        self.state = CaptureState::Idle;
    }

    /// Advance the capture clock; returns `true` exactly once, on
    /// the frame the capture times out (back to `Idle`).
    pub fn tick(&mut self, dt: f32) -> bool {
        if !dt.is_finite() || dt <= 0.0 {
            return false;
        }
        let timed_out = match &mut self.state {
            CaptureState::Capturing { elapsed, .. } => {
                *elapsed += dt;
                *elapsed >= CAPTURE_TIMEOUT_S
            }
            CaptureState::Idle => return false,
        };
        if timed_out {
            self.state = CaptureState::Idle;
            true
        } else {
            false
        }
    }

    /// Offer a fresh key press. `Escape` cancels any keyboard or
    /// mouse capture; reserved keys are rejected; the mouse
    /// family's key slot is only the `Capture` negative slot.
    pub fn offer_key(&mut self, bindings: &mut Bindings, key: KeyCode) -> CaptureOutcome {
        let Some((action, family, direction)) = self.target() else {
            return CaptureOutcome::Ignored;
        };
        if key == KeyCode::Escape && matches!(family, InputFamily::Keyboard | InputFamily::Mouse) {
            self.state = CaptureState::Idle;
            return CaptureOutcome::Cancelled;
        }
        if !matches!(family, InputFamily::Keyboard | InputFamily::Mouse) {
            return CaptureOutcome::Ignored;
        }
        if family == InputFamily::Mouse && direction != Direction::Negative {
            return CaptureOutcome::Ignored;
        }
        if is_reserved_key(key) {
            return CaptureOutcome::Rejected(RejectReason::Reserved);
        }
        self.commit(bindings, action, family, direction, PhysicalInput::Key(key))
    }

    /// Offer a fresh mouse-button press (mouse family, `Capture`
    /// positive slot only).
    pub fn offer_mouse_button(
        &mut self,
        bindings: &mut Bindings,
        button: MouseButton,
    ) -> CaptureOutcome {
        let Some((action, family, direction)) = self.target() else {
            return CaptureOutcome::Ignored;
        };
        if family != InputFamily::Mouse || direction != Direction::Positive {
            return CaptureOutcome::Ignored;
        }
        self.commit(
            bindings,
            action,
            family,
            direction,
            PhysicalInput::MouseButton(button),
        )
    }

    /// Offer a fresh gamepad button. Axis actions reject buttons
    /// outright; analog thrust actions accept only analog triggers.
    pub fn offer_button(
        &mut self,
        bindings: &mut Bindings,
        button: GamepadButton,
    ) -> CaptureOutcome {
        let Some((action, family, direction)) = self.target() else {
            return CaptureOutcome::Ignored;
        };
        if family != InputFamily::Gamepad {
            return CaptureOutcome::Ignored;
        }
        if action.is_axis_action()
            || (action.is_analog_action()
                && !matches!(
                    button,
                    GamepadButton::LeftTrigger
                        | GamepadButton::RightTrigger
                        | GamepadButton::LeftTrigger2
                        | GamepadButton::RightTrigger2
                ))
        {
            return CaptureOutcome::Rejected(RejectReason::WrongKind);
        }
        self.commit(
            bindings,
            action,
            family,
            direction,
            PhysicalInput::PadButton(button),
        )
    }

    /// Offer a pad-axis deflection. Digital actions reject axes;
    /// deflections below [`CAPTURE_AXIS_THRESHOLD`] are still
    /// waiting (`Ignored`). The sign of the first qualifying
    /// deflection sets `inverted`, so pushing "up" to bind an up
    /// action captures the right polarity.
    pub fn offer_axis(
        &mut self,
        bindings: &mut Bindings,
        axis: GamepadAxis,
        value: f32,
    ) -> CaptureOutcome {
        let Some((action, family, direction)) = self.target() else {
            return CaptureOutcome::Ignored;
        };
        if family != InputFamily::Gamepad {
            return CaptureOutcome::Ignored;
        }
        if !action.is_axis_action() && !action.is_analog_action() {
            return CaptureOutcome::Rejected(RejectReason::WrongKind);
        }
        if !value.is_finite() || value.abs() < CAPTURE_AXIS_THRESHOLD {
            return CaptureOutcome::Ignored;
        }
        self.commit(
            bindings,
            action,
            family,
            direction,
            PhysicalInput::PadAxis {
                axis,
                inverted: value < 0.0,
            },
        )
    }

    /// Conflict-check, then write the binding and go `Idle`.
    fn commit(
        &mut self,
        bindings: &mut Bindings,
        action: Action,
        family: InputFamily,
        direction: Direction,
        input: PhysicalInput,
    ) -> CaptureOutcome {
        if let Some(conflict) = bindings.find_conflict(family, action, direction, input) {
            return CaptureOutcome::Rejected(RejectReason::Conflict(conflict));
        }
        if !bindings.set_physical(family, action, direction, Some(input)) {
            // Kind was already screened by the offer methods; this
            // only guards an internal mismatch.
            return CaptureOutcome::Rejected(RejectReason::WrongKind);
        }
        self.state = CaptureState::Idle;
        CaptureOutcome::Committed
    }
}

/// Can `family` bind `action` in `direction` at all?
fn supports(family: InputFamily, action: Action, direction: Direction) -> bool {
    let direction_ok = match direction {
        Direction::Positive => true,
        Direction::Negative => action.opposite().is_some() || action == Action::Boost,
    };
    match family {
        // Mouse capture is the special case: Positive captures the
        // mouse *button*, Negative captures the *key* (Escape is the
        // cancel key, see `offer_key`).
        InputFamily::Mouse => action == Action::Capture,
        InputFamily::Keyboard => direction_ok,
        InputFamily::Gamepad => direction_ok && action != Action::Capture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(
        bindings: &KeyboardBindings,
        action: Action,
        direction: Direction,
    ) -> Option<KeyCode> {
        bindings.key_for(action, direction)
    }

    #[test]
    fn default_keyboard_binds_every_action() {
        let bindings = KeyboardBindings::default();
        for action in Action::ALL {
            assert!(
                bindings.is_bound(action),
                "{} must be bound on the default keyboard table",
                action.name()
            );
        }
        // Exact current hard-coded keys (intent.rs / main.rs).
        assert_eq!(
            key_of(&bindings, Action::ThrustForward, Direction::Positive),
            Some(KeyCode::KeyW)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustBack, Direction::Positive),
            Some(KeyCode::KeyS)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustRight, Direction::Positive),
            Some(KeyCode::KeyD)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustLeft, Direction::Positive),
            Some(KeyCode::KeyA)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustUp, Direction::Positive),
            Some(KeyCode::KeyR)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustDown, Direction::Positive),
            Some(KeyCode::KeyF)
        );
        assert_eq!(
            key_of(&bindings, Action::Pause, Direction::Positive),
            Some(KeyCode::KeyP)
        );
        assert_eq!(
            key_of(&bindings, Action::Hud, Direction::Positive),
            Some(KeyCode::KeyH)
        );
        assert_eq!(
            key_of(&bindings, Action::OrbitLines, Direction::Positive),
            Some(KeyCode::KeyO)
        );
        assert_eq!(
            key_of(&bindings, Action::Capture, Direction::Positive),
            Some(KeyCode::Escape)
        );
        assert_eq!(
            key_of(&bindings, Action::Undock, Direction::Positive),
            Some(KeyCode::Backspace)
        );
    }

    #[test]
    fn key_for_negative_selects_opposite_or_secondary_slot() {
        let bindings = KeyboardBindings::default();
        assert_eq!(
            key_of(&bindings, Action::ThrustForward, Direction::Negative),
            Some(KeyCode::KeyS)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustBack, Direction::Negative),
            Some(KeyCode::KeyW)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustRight, Direction::Negative),
            Some(KeyCode::KeyA)
        );
        assert_eq!(
            key_of(&bindings, Action::ThrustUp, Direction::Negative),
            Some(KeyCode::KeyF)
        );
        assert_eq!(
            key_of(&bindings, Action::WarpUp, Direction::Negative),
            Some(KeyCode::PageDown)
        );
        assert_eq!(
            key_of(&bindings, Action::Boost, Direction::Positive),
            Some(KeyCode::ShiftLeft)
        );
        assert_eq!(
            key_of(&bindings, Action::Boost, Direction::Negative),
            Some(KeyCode::ShiftRight)
        );
        assert_eq!(key_of(&bindings, Action::Pause, Direction::Negative), None);
        assert_eq!(
            key_of(&bindings, Action::ThrustForward, Direction::Positive),
            bindings.key_for(Action::ThrustForward, Direction::Positive)
        );
    }

    #[test]
    fn direction_pair_covers_thrust_warp_and_boost_only() {
        let bindings = KeyboardBindings::default();
        assert_eq!(
            bindings.direction_pair(Action::ThrustForward),
            Some((KeyCode::KeyW, KeyCode::KeyS))
        );
        assert_eq!(
            bindings.direction_pair(Action::Boost),
            Some((KeyCode::ShiftLeft, KeyCode::ShiftRight))
        );
        assert_eq!(
            bindings.direction_pair(Action::WarpUp),
            Some((KeyCode::PageUp, KeyCode::PageDown))
        );
        assert_eq!(bindings.direction_pair(Action::Pause), None);
        assert_eq!(bindings.direction_pair(Action::Capture), None);
    }

    #[test]
    fn default_gamepad_is_the_xbox_table_except_capture_and_undock() {
        let bindings = GamepadBindings::default();
        for action in Action::ALL {
            let bound = bindings.is_bound(action);
            assert_eq!(
                bound,
                !matches!(action, Action::Capture | Action::Undock),
                "{} default bound state",
                action.name()
            );
        }
        assert_eq!(
            bindings.binding_for(Action::ThrustForward, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::RightTrigger2))
        );
        assert_eq!(
            bindings.binding_for(Action::ThrustBack, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::LeftTrigger2))
        );
        assert_eq!(
            bindings.binding_for(Action::ThrustRight, Direction::Positive),
            Some(GamepadBinding::Axis {
                axis: GamepadAxis::LeftStickX,
                inverted: false
            })
        );
        assert_eq!(
            bindings.binding_for(Action::ThrustLeft, Direction::Positive),
            Some(GamepadBinding::Axis {
                axis: GamepadAxis::LeftStickX,
                inverted: true
            })
        );
        assert_eq!(
            bindings.binding_for(Action::Boost, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::LeftTrigger))
        );
        assert_eq!(
            bindings.binding_for(Action::Boost, Direction::Negative),
            Some(GamepadBinding::Button(GamepadButton::RightTrigger))
        );
        assert_eq!(
            bindings.binding_for(Action::WarpUp, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::DPadUp))
        );
        assert_eq!(
            bindings.binding_for(Action::Pause, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::Start))
        );
        assert_eq!(
            bindings.binding_for(Action::Hud, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::North))
        );
        assert_eq!(
            bindings.binding_for(Action::OrbitLines, Direction::Positive),
            Some(GamepadBinding::Button(GamepadButton::West))
        );
        assert_eq!(bindings.stick_deadzone, 0.15);
        assert_eq!(bindings.trigger_deadzone, 0.1);
        assert_eq!(bindings.look_rate, 1.8);
        assert_eq!(bindings.roll_rate, 1.5);
    }

    #[test]
    fn default_mouse_binds_only_capture_with_current_sensitivity() {
        let mouse = MouseBindings::default();
        assert_eq!(mouse.sensitivity, 0.003);
        assert!(mouse.is_bound(Action::Capture));
        assert!(!mouse.is_bound(Action::ThrustForward));
        assert_eq!(
            mouse.binding_for(Action::Capture, Direction::Positive),
            Some(MouseBinding::Button(MouseButton::Left))
        );
        assert_eq!(
            mouse.binding_for(Action::Capture, Direction::Negative),
            Some(MouseBinding::Key(KeyCode::Escape))
        );
        assert_eq!(mouse.binding_for(Action::Pause, Direction::Positive), None);
    }

    #[test]
    fn bindings_serde_roundtrip_preserves_defaults_and_remaps() {
        let default = Bindings::default();
        let json = serde_json::to_string(&default).unwrap();
        assert_eq!(serde_json::from_str::<Bindings>(&json).unwrap(), default);

        let mut remapped = Bindings::default();
        remapped.keyboard.set_key(
            Action::ThrustForward,
            Direction::Positive,
            Some(KeyCode::KeyJ),
        );
        remapped.gamepad.set_binding(
            Action::WarpUp,
            Direction::Positive,
            Some(GamepadBinding::Button(GamepadButton::South)),
        );
        remapped.mouse.sensitivity = 0.005;
        let json = serde_json::to_string(&remapped).unwrap();
        assert!(json.contains("\"thrust_forward\":\"KeyJ\""), "{json}");
        assert_eq!(serde_json::from_str::<Bindings>(&json).unwrap(), remapped);
    }

    #[test]
    fn serde_unknown_name_unbinds_only_that_slot() {
        let mut value: serde_json::Value = serde_json::to_value(Bindings::default()).unwrap();
        value["keyboard"]["thrust_forward"] = serde_json::json!("NotAKey");
        value["gamepad"]["warp_up"] = serde_json::json!({ "kind": "button", "button": "Nope" });
        value["mouse"]["sensitivity"] = serde_json::json!(-1.0);
        let loaded: Bindings = serde_json::from_value(value).unwrap();
        assert_eq!(
            loaded.key_for(Action::ThrustForward, Direction::Positive),
            None
        );
        assert_eq!(
            loaded.key_for(Action::ThrustBack, Direction::Positive),
            Some(KeyCode::KeyS)
        );
        assert_eq!(
            loaded
                .gamepad
                .binding_for(Action::WarpUp, Direction::Positive),
            None
        );
        assert_eq!(loaded.mouse.sensitivity, 0.003);
    }

    #[test]
    fn capture_commits_a_fresh_key_and_returns_to_idle() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        assert!(!capture.is_capturing());
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::KeyJ),
            CaptureOutcome::Ignored
        );
        capture
            .begin(
                Action::ThrustForward,
                InputFamily::Keyboard,
                Direction::Positive,
            )
            .unwrap();
        assert!(capture.is_capturing());
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::KeyJ),
            CaptureOutcome::Committed
        );
        assert!(!capture.is_capturing());
        assert_eq!(
            bindings.key_for(Action::ThrustForward, Direction::Positive),
            Some(KeyCode::KeyJ)
        );
    }

    #[test]
    fn capture_conflict_is_rejected_without_stealing_the_binding() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(Action::Pause, InputFamily::Keyboard, Direction::Positive)
            .unwrap();
        match capture.offer_key(&mut bindings, KeyCode::KeyW) {
            CaptureOutcome::Rejected(RejectReason::Conflict(conflict)) => {
                assert_eq!(conflict.existing_action, Action::ThrustForward);
            }
            other => panic!("expected conflict rejection, got {other:?}"),
        }
        // Still capturing, Pause untouched, Forward untouched.
        assert!(capture.is_capturing());
        assert_eq!(
            bindings.key_for(Action::Pause, Direction::Positive),
            Some(KeyCode::KeyP)
        );
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::KeyQ),
            CaptureOutcome::Committed
        );
        assert_eq!(
            bindings.key_for(Action::Pause, Direction::Positive),
            Some(KeyCode::KeyQ)
        );
    }

    #[test]
    fn capture_reserved_rejected_and_escape_cancels() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(
                Action::ThrustForward,
                InputFamily::Keyboard,
                Direction::Positive,
            )
            .unwrap();
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::F5),
            CaptureOutcome::Rejected(RejectReason::Reserved)
        );
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::F9),
            CaptureOutcome::Rejected(RejectReason::Reserved)
        );
        assert!(capture.is_capturing());
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::Escape),
            CaptureOutcome::Cancelled
        );
        assert!(!capture.is_capturing());
        assert_eq!(
            bindings.key_for(Action::ThrustForward, Direction::Positive),
            Some(KeyCode::KeyW)
        );
    }

    #[test]
    fn capture_times_out_and_cancel_abandons() {
        let mut capture = RemapCapture::default();
        capture
            .begin(Action::Hud, InputFamily::Keyboard, Direction::Positive)
            .unwrap();
        assert!(!capture.tick(9.9));
        assert!(capture.is_capturing());
        assert!(capture.tick(0.2));
        assert!(!capture.is_capturing());
        assert!(!capture.tick(1.0));

        capture
            .begin(Action::Hud, InputFamily::Keyboard, Direction::Positive)
            .unwrap();
        capture.cancel();
        assert!(!capture.is_capturing());
    }

    #[test]
    fn capture_begin_busy_and_unsupported() {
        let mut capture = RemapCapture::default();
        assert_eq!(
            capture.begin(
                Action::ThrustForward,
                InputFamily::Mouse,
                Direction::Positive
            ),
            Err(CaptureError::Unsupported {
                action: Action::ThrustForward,
                family: InputFamily::Mouse
            })
        );
        assert_eq!(
            capture.begin(Action::Pause, InputFamily::Keyboard, Direction::Negative),
            Err(CaptureError::Unsupported {
                action: Action::Pause,
                family: InputFamily::Keyboard
            })
        );
        assert_eq!(
            capture.begin(Action::Capture, InputFamily::Gamepad, Direction::Positive),
            Err(CaptureError::Unsupported {
                action: Action::Capture,
                family: InputFamily::Gamepad
            })
        );
        capture
            .begin(Action::Hud, InputFamily::Keyboard, Direction::Positive)
            .unwrap();
        assert_eq!(
            capture.begin(Action::Pause, InputFamily::Keyboard, Direction::Positive),
            Err(CaptureError::Busy)
        );
    }

    #[test]
    fn capture_axis_needs_threshold_and_sets_invert_from_sign() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(
                Action::ThrustRight,
                InputFamily::Gamepad,
                Direction::Positive,
            )
            .unwrap();
        // RightStickX is unbound in the defaults, so the capture does
        // not trip the conflict rules (the default LeftStickX pair is
        // the stick's own positive/negative slots).
        assert_eq!(
            capture.offer_axis(&mut bindings, GamepadAxis::RightStickX, 0.5),
            CaptureOutcome::Ignored
        );
        assert!(capture.is_capturing());
        assert_eq!(
            capture.offer_axis(&mut bindings, GamepadAxis::RightStickX, -0.8),
            CaptureOutcome::Committed
        );
        assert_eq!(
            bindings
                .gamepad
                .binding_for(Action::ThrustRight, Direction::Positive),
            Some(GamepadBinding::Axis {
                axis: GamepadAxis::RightStickX,
                inverted: true
            })
        );
    }

    #[test]
    fn capture_wrong_kind_is_rejected() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(Action::Pause, InputFamily::Gamepad, Direction::Positive)
            .unwrap();
        assert_eq!(
            capture.offer_axis(&mut bindings, GamepadAxis::LeftStickX, 1.0),
            CaptureOutcome::Rejected(RejectReason::WrongKind)
        );
        assert!(capture.is_capturing());
        capture.cancel();

        capture
            .begin(
                Action::ThrustRight,
                InputFamily::Gamepad,
                Direction::Positive,
            )
            .unwrap();
        assert_eq!(
            capture.offer_button(&mut bindings, GamepadButton::DPadUp),
            CaptureOutcome::Rejected(RejectReason::WrongKind)
        );
        // Analog thrust accepts an analog trigger, not a d-pad.
        capture.cancel();
        capture
            .begin(
                Action::ThrustForward,
                InputFamily::Gamepad,
                Direction::Positive,
            )
            .unwrap();
        assert_eq!(
            capture.offer_button(&mut bindings, GamepadButton::DPadUp),
            CaptureOutcome::Rejected(RejectReason::WrongKind)
        );
        // LeftTrigger2 is the default thrust_back binding; clear it so
        // the capture is not rejected as a conflict with that slot.
        bindings
            .gamepad
            .set_binding(Action::ThrustBack, Direction::Positive, None);
        assert_eq!(
            capture.offer_button(&mut bindings, GamepadButton::LeftTrigger2),
            CaptureOutcome::Committed
        );
    }

    #[test]
    fn capture_mouse_capture_button_and_key_slots() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(Action::Capture, InputFamily::Mouse, Direction::Positive)
            .unwrap();
        assert_eq!(
            capture.offer_mouse_button(&mut bindings, MouseButton::Right),
            CaptureOutcome::Committed
        );
        assert_eq!(bindings.mouse.capture_button, Some(MouseButton::Right));

        capture
            .begin(Action::Capture, InputFamily::Mouse, Direction::Negative)
            .unwrap();
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::KeyE),
            CaptureOutcome::Committed
        );
        assert_eq!(bindings.mouse.capture_key, Some(KeyCode::KeyE));
    }

    #[test]
    fn capture_boost_secondary_conflicts_with_primary() {
        let mut bindings = Bindings::default();
        let mut capture = RemapCapture::default();
        capture
            .begin(Action::Boost, InputFamily::Keyboard, Direction::Negative)
            .unwrap();
        assert!(matches!(
            capture.offer_key(&mut bindings, KeyCode::ShiftLeft),
            CaptureOutcome::Rejected(RejectReason::Conflict(_))
        ));
        assert_eq!(
            capture.offer_key(&mut bindings, KeyCode::ControlLeft),
            CaptureOutcome::Committed
        );
        assert_eq!(
            bindings.key_for(Action::Boost, Direction::Negative),
            Some(KeyCode::ControlLeft)
        );
    }

    #[test]
    fn validate_and_resolve_restore_default_for_later_claim() {
        let mut bindings = Bindings::default();
        // Pause steals W (ThrustForward's key, earlier in order).
        bindings
            .keyboard
            .set_key(Action::Pause, Direction::Positive, Some(KeyCode::KeyW));
        let conflicts = bindings.validate();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].action, Action::Pause);
        assert_eq!(conflicts[0].existing_action, Action::ThrustForward);

        let (fixed, found) = bindings.resolve_conflicts();
        assert_eq!(found, conflicts);
        assert_eq!(
            fixed.key_for(Action::Pause, Direction::Positive),
            Some(KeyCode::KeyP)
        );
        assert_eq!(
            fixed.key_for(Action::ThrustForward, Direction::Positive),
            Some(KeyCode::KeyW)
        );
        assert!(fixed.validate().is_empty());
        // Clean table resolves to itself.
        assert_eq!(
            Bindings::default().resolve_conflicts().0,
            Bindings::default()
        );
    }

    #[test]
    fn pad_axis_opposite_invert_is_legal_only_for_opposite_pairs() {
        let bindings = Bindings::default();
        assert!(bindings.validate().is_empty(), "defaults must be clean");

        let mut bindings = Bindings::default();
        // ThrustForward on LeftStickX inverted=true clashes with
        // ThrustRight (same axis, opposite invert, not opposites).
        bindings.gamepad.set_binding(
            Action::ThrustForward,
            Direction::Positive,
            Some(GamepadBinding::Axis {
                axis: GamepadAxis::LeftStickX,
                inverted: true,
            }),
        );
        let conflicts = bindings.validate();
        assert_eq!(conflicts.len(), 1);
        // `ThrustForward` is declared before `ThrustRight` in
        // `Action::ALL`, so the validator reports the later claim
        // (ThrustRight's negative slot) losing to the earlier one.
        assert_eq!(conflicts[0].action, Action::ThrustRight);
        assert_eq!(conflicts[0].existing_action, Action::ThrustForward);
    }

    #[test]
    fn is_bound_dispatch_and_unbinding() {
        let mut bindings = Bindings::default();
        assert!(bindings.is_bound(Action::Pause, InputFamily::Keyboard));
        assert!(!bindings.is_bound(Action::Capture, InputFamily::Gamepad));
        assert!(bindings.is_bound(Action::Capture, InputFamily::Mouse));
        bindings
            .keyboard
            .set_key(Action::ThrustForward, Direction::Positive, None);
        assert!(!bindings.is_bound(Action::ThrustForward, InputFamily::Keyboard));
        assert!(!bindings.keyboard.is_bound(Action::ThrustForward));
    }

    #[test]
    fn unbound_mouse_capture_is_not_bound() {
        let mut mouse = MouseBindings::default();
        mouse.capture_button = None;
        assert!(!mouse.is_bound(Action::Capture));
    }
}
