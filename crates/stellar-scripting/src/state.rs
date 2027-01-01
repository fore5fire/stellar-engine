//! Host-owned, serialisable script state for the `"scripting"`
//! [`SnapshotSection`] (ADR-0007 §3, `docs/research/script-determinism.md`
//! §2.1).
//!
//! This module is the save/load half of script determinism: every
//! piece of script state that can influence a future substep —
//! durable script variables, quest state, staged tuning, trigger
//! edge-state, and the script RNG word — lives here, in `BTreeMap`s,
//! and is captured at a substep boundary. Compiled ASTs, logs, HUD
//! timers, and the wall-clock `time` in [`crate::bindings`] are
//! deliberately *not* part of this state: they are re-derived or
//! presentation-only on load (script-determinism.md §2.1).
//!
//! # Trait shape (adapted, not the ADR draft)
//!
//! ADR-0007 §3 drafts `SnapshotSection` with associated constants
//! `NAME`/`VERSION` and `save`/`load` methods taking a
//! `SnapshotState`. The implemented trait in
//! `crates/stellar-engine/src/snapshot.rs` is different, and this
//! module follows the *implemented* trait:
//!
//! ```rust,ignore
//! pub trait SnapshotSection: Send + Sync {
//!     fn name(&self) -> &'static str;
//!     fn version(&self) -> u32;
//!     fn encode(&self) -> Result<Value, SnapshotError>;
//!     fn decode(&mut self, data: &Value, version: u32)
//!         -> Result<(), SnapshotError>;
//! }
//! ```
//!
//! So `ScriptState` reports `name() == "scripting"` and
//! `version() == 1` through instance methods, and serialises itself
//! as one `serde_json::Value` via `encode`/`decode`.
//!
//! # Wiring still required (not done by this file)
//!
//! * `pub mod state;` in `crates/stellar-scripting/src/lib.rs`
//!   (module not yet registered; this file is verified with
//!   `rustfmt` only).
//! * Dependencies in `crates/stellar-scripting/Cargo.toml`:
//!   `stellar-engine = { path = "../stellar-engine" }` and
//!   `serde_json.workspace = true` — neither is currently declared
//!   by `stellar-scripting`.
//! * Do **not** `pub use state::ScriptState` at the crate root: it
//!   would clash with the existing Bevy-resource
//!   `crate::bindings::ScriptState` (an `Arc<Mutex<ScriptStateInner>>`
//!   handle). Refer to this type as `crate::state::ScriptState`.
//!
//! # Determinism rules
//!
//! * No `HashMap`/`HashSet` anywhere: every map is a `BTreeMap`, so
//!   encoding order is sorted by key and independent of insertion
//!   order or per-process hash seeds.
//! * Script variables are a closed, typed [`ScriptValue`] set (the
//!   serialisable subset of Rhai values), not raw `Dynamic`s, which
//!   are not generally serialisable. Convert at the binding edge
//!   with [`ScriptValue::from_dynamic`] /
//!   [`ScriptValue::to_dynamic`].
//! * The RNG word is a single host-owned `u64` (xorshift64* state).
//!   Zero is illegal for xorshift: `encode` refuses to write it and
//!   `decode` refuses to load it instead of silently fixing it.
//! * Non-finite floats are rejected on both `encode` and `decode`:
//!   `serde_json` would otherwise serialise them as `null` and
//!   corrupt the save on load.
//! * `decode` validates into a fresh value and only then replaces
//!   `self`, so a bad payload never leaves half-restored state.

use std::collections::BTreeMap;

use rhai::Dynamic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stellar_engine::snapshot::{SnapshotError, SnapshotSection};

/// Name of the script-state section in a snapshot envelope.
pub const SCRIPTING_SECTION_NAME: &str = "scripting";

/// Schema version of the payload produced by [`ScriptState::encode`].
/// Bump on any non-additive payload change; additive fields use
/// `#[serde(default)]` and keep the version.
pub const SCRIPTING_SECTION_VERSION: u32 = 1;

/// Default (non-zero) RNG word for a fresh [`ScriptState`].
pub const DEFAULT_RNG_WORD: u64 = 0x9E37_79B9_7F4A_7C15;

/// The closed, serialisable subset of Rhai values that durable
/// script variables may hold.
///
/// Rhai `Dynamic` values in general are not serialisable, so
/// bindings convert to/from this enum at the boundary. Arrays and
/// maps recurse; maps are `BTreeMap`s, so their encoded order is
/// sorted by key regardless of script insertion order. A value
/// whose Dynamic type has no variant here (e.g. a Rhai function or
/// a custom type) is rejected by [`ScriptValue::from_dynamic`]
/// rather than approximated.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ScriptValue {
    /// Rhai `()` — the absence of a value.
    #[default]
    Unit,
    /// Rhai integer (`i64`).
    Int(i64),
    /// Rhai float (`f64`). Must be finite to encode.
    Float(f64),
    /// Rhai boolean.
    Bool(bool),
    /// Rhai string.
    String(String),
    /// Rhai array, in script order (arrays are ordered, so this is
    /// deterministic as stored).
    Array(Vec<ScriptValue>),
    /// Rhai map, keyed by string in sorted order.
    Map(BTreeMap<String, ScriptValue>),
}

impl ScriptValue {
    /// Convert a Rhai value into its serialisable form.
    ///
    /// Returns `None` for types with no [`ScriptValue`] variant
    /// (functions, custom types, ...). Unsupported values nested
    /// inside an array or map also make the whole conversion fail,
    /// so a partially representable value is never stored.
    pub fn from_dynamic(dynamic: &Dynamic) -> Option<Self> {
        if dynamic.is_unit() {
            Some(Self::Unit)
        } else if dynamic.is_int() {
            dynamic.as_int().ok().map(Self::Int)
        } else if dynamic.is_float() {
            dynamic.as_float().ok().map(Self::Float)
        } else if dynamic.is_bool() {
            dynamic.as_bool().ok().map(Self::Bool)
        } else if dynamic.is_string() {
            dynamic
                .as_immutable_string_ref()
                .ok()
                .map(|value| Self::String(value.to_string()))
        } else if dynamic.is_array() {
            let values = dynamic
                .as_array_ref()
                .ok()?
                .iter()
                .map(Self::from_dynamic)
                .collect::<Option<Vec<_>>>()?;
            Some(Self::Array(values))
        } else if dynamic.is_map() {
            let mut entries = BTreeMap::new();
            for (key, value) in dynamic.as_map_ref().ok()? {
                entries.insert(key.to_string(), Self::from_dynamic(value)?);
            }
            Some(Self::Map(entries))
        } else {
            None
        }
    }

    /// Convert back to a Rhai value. Inverse of
    /// [`ScriptValue::from_dynamic`] for every variant.
    pub fn to_dynamic(&self) -> Dynamic {
        match self {
            Self::Unit => Dynamic::UNIT,
            Self::Int(value) => Dynamic::from(*value),
            Self::Float(value) => Dynamic::from(*value),
            Self::Bool(value) => Dynamic::from(*value),
            Self::String(value) => Dynamic::from(value.clone()),
            Self::Array(values) => {
                Dynamic::from_array(values.iter().map(Self::to_dynamic).collect())
            }
            Self::Map(entries) => {
                let mut map = rhai::Map::new();
                for (key, value) in entries {
                    map.insert(key.clone().into(), value.to_dynamic());
                }
                Dynamic::from_map(map)
            }
        }
    }
}

/// Staged tuning written by authoritative script handlers and
/// applied by the host at a substep boundary. Serialised *as
/// applied*, so a load resumes with exactly the tuning in force.
///
/// All fields are multipliers/coefficients around neutral values
/// (`1.0`, damping `0.0`) rather than absolute units, so the
/// defaults are a no-op tuning block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StagedTuning {
    /// Multiplier applied to ship thrust.
    #[serde(default = "default_one")]
    pub thrust_scale: f64,
    /// Damping coefficient applied by the host.
    #[serde(default = "default_zero")]
    pub damping: f64,
    /// Multiplier for phaser power.
    #[serde(default = "default_one")]
    pub phaser_power: f64,
    /// Multiplier for shield recharge rate.
    #[serde(default = "default_one")]
    pub shield_recharge: f64,
    /// Multiplier for torpedo speed.
    #[serde(default = "default_one")]
    pub torpedo_speed: f64,
}

impl Default for StagedTuning {
    fn default() -> Self {
        Self {
            thrust_scale: 1.0,
            damping: 0.0,
            phaser_power: 1.0,
            shield_recharge: 1.0,
            torpedo_speed: 1.0,
        }
    }
}

/// Edge state for one radius trigger.
///
/// Registration (which scripts registered which triggers) is
/// rebuilt from script sources on load; only the `inside` flag —
/// the part that decides whether the next substep sees an edge —
/// is serialised. `body_id` is `BodyId.0` from `stellar-physics`,
/// kept as a plain `u64` so this crate needs no physics types.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TriggerState {
    /// `BodyId.0` of the body the trigger watches.
    #[serde(default)]
    pub body_id: u64,
    /// Trigger centre in the sim frame, in metres.
    #[serde(default)]
    pub center: [f64; 3],
    /// Trigger radius in metres. Must be finite to encode.
    #[serde(default)]
    pub radius: f64,
    /// Whether the watched body was inside the radius at the last
    /// substep boundary. The edge fires on a change of this flag.
    #[serde(default)]
    pub inside: bool,
}

/// Serialisable, host-owned state for all scripts.
///
/// See the module docs for the determinism rules. Instances are
/// plain data: the future host resource/binding layer owns one of
/// these (behind whatever locking the bindings need) and passes
/// `&dyn SnapshotSection` views of it to `Snapshot::save` /
/// `Snapshot::apply_sections`. Do not confuse this with
/// `crate::bindings::ScriptState`, the record-only v1 resource.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptState {
    /// Durable script variables: script path → variable key →
    /// value. Outer and inner maps are `BTreeMap`s, so encoding is
    /// sorted by `(script_path, key)` and insertion-order free.
    #[serde(default)]
    pub variables: BTreeMap<String, BTreeMap<String, ScriptValue>>,
    /// Quest state by quest id, as a state discriminant string
    /// (e.g. `"offered"`, `"active"`, `"completed"`). The
    /// discriminant vocabulary is owned by the quest bindings;
    /// this layer only round-trips the string.
    #[serde(default)]
    pub quests: BTreeMap<String, String>,
    /// Host-owned script RNG state word (xorshift64*). Non-zero;
    /// see the module docs. A missing field in an old payload
    /// defaults to [`DEFAULT_RNG_WORD`], not to `0`.
    #[serde(default = "default_rng_word")]
    pub rng_word: u64,
    /// Trigger edge state by trigger handle.
    #[serde(default)]
    pub triggers: BTreeMap<String, TriggerState>,
    /// Staged tuning block, as applied.
    #[serde(default)]
    pub staged: StagedTuning,
}

impl Default for ScriptState {
    fn default() -> Self {
        Self {
            variables: BTreeMap::new(),
            quests: BTreeMap::new(),
            rng_word: DEFAULT_RNG_WORD,
            triggers: BTreeMap::new(),
            staged: StagedTuning::default(),
        }
    }
}

impl ScriptState {
    /// Create an empty state with the default (non-zero) RNG word.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set (or replace) a durable variable for `script_path`.
    pub fn set_variable(
        &mut self,
        script_path: impl Into<String>,
        key: impl Into<String>,
        value: ScriptValue,
    ) {
        self.variables
            .entry(script_path.into())
            .or_default()
            .insert(key.into(), value);
    }

    /// Look up a durable variable, if any script set one.
    pub fn variable(&self, script_path: &str, key: &str) -> Option<&ScriptValue> {
        self.variables.get(script_path)?.get(key)
    }

    /// Remove a durable variable, returning its previous value.
    pub fn remove_variable(&mut self, script_path: &str, key: &str) -> Option<ScriptValue> {
        self.variables.get_mut(script_path)?.remove(key)
    }

    /// Set a variable from a Rhai value. Returns `false` (and
    /// stores nothing) if the value has no [`ScriptValue`]
    /// representation.
    pub fn set_variable_dynamic(
        &mut self,
        script_path: impl Into<String>,
        key: impl Into<String>,
        dynamic: &Dynamic,
    ) -> bool {
        match ScriptValue::from_dynamic(dynamic) {
            Some(value) => {
                self.set_variable(script_path, key, value);
                true
            }
            None => false,
        }
    }

    /// Draw the next xorshift64* word, advancing [`Self::rng_word`].
    ///
    /// Draws must only happen from authoritative (fixed-substep)
    /// handlers in fixed schedule order (script-determinism.md
    /// §3.1); this method only advances the word, it does not
    /// schedule anything. A zero word — unreachable through
    /// `decode`, which rejects it — is reset to
    /// [`DEFAULT_RNG_WORD`] rather than absorbing at zero.
    pub fn next_rng_word(&mut self) -> u64 {
        if self.rng_word == 0 {
            self.rng_word = DEFAULT_RNG_WORD;
        }
        let mut word = self.rng_word;
        word ^= word >> 12;
        word ^= word << 25;
        word ^= word >> 27;
        self.rng_word = word;
        word.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Reject states that `serde_json` would encode lossily.
    fn validate_finite(&self) -> Result<(), SnapshotError> {
        for (script_path, variables) in &self.variables {
            for (key, value) in variables {
                check_value_finite(value, &format!("variables[{script_path:?}][{key:?}]"))?;
            }
        }
        for (handle, trigger) in &self.triggers {
            for (axis, component) in trigger.center.iter().enumerate() {
                check_finite(*component, &format!("triggers[{handle:?}].center[{axis}]"))?;
            }
            check_finite(&trigger.radius, &format!("triggers[{handle:?}].radius"))?;
        }
        check_finite(&self.staged.thrust_scale, "staged.thrust_scale")?;
        check_finite(&self.staged.damping, "staged.damping")?;
        check_finite(&self.staged.phaser_power, "staged.phaser_power")?;
        check_finite(&self.staged.shield_recharge, "staged.shield_recharge")?;
        check_finite(&self.staged.torpedo_speed, "staged.torpedo_speed")?;
        Ok(())
    }
}

fn default_one() -> f64 {
    1.0
}

fn default_zero() -> f64 {
    0.0
}

fn default_rng_word() -> u64 {
    DEFAULT_RNG_WORD
}

fn check_finite(value: f64, field: &str) -> Result<(), SnapshotError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(SnapshotError::section(
            SCRIPTING_SECTION_NAME,
            format!("non-finite value in {field}"),
        ))
    }
}

fn check_value_finite(value: &ScriptValue, field: &str) -> Result<(), SnapshotError> {
    match value {
        ScriptValue::Float(value) => check_finite(*value, field),
        ScriptValue::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                check_value_finite(value, &format!("{field}[{index}]"))?;
            }
            Ok(())
        }
        ScriptValue::Map(entries) => {
            for (key, value) in entries {
                check_value_finite(value, &format!("{field}[{key:?}]"))?;
            }
            Ok(())
        }
        ScriptValue::Unit | ScriptValue::Int(_) | ScriptValue::Bool(_) | ScriptValue::String(_) => {
            Ok(())
        }
    }
}

impl SnapshotSection for ScriptState {
    fn name(&self) -> &'static str {
        SCRIPTING_SECTION_NAME
    }

    fn version(&self) -> u32 {
        SCRIPTING_SECTION_VERSION
    }

    fn encode(&self) -> Result<Value, SnapshotError> {
        if self.rng_word == 0 {
            return Err(SnapshotError::section(
                self.name(),
                "rng_word must be non-zero (xorshift64* state)",
            ));
        }
        self.validate_finite()?;
        serde_json::to_value(self).map_err(|err| {
            SnapshotError::section(self.name(), format!("failed to encode script state: {err}"))
        })
    }

    fn decode(&mut self, data: &Value, version: u32) -> Result<(), SnapshotError> {
        if version != SCRIPTING_SECTION_VERSION {
            return Err(SnapshotError::section(
                self.name(),
                format!(
                    "unsupported scripting section version {version} \
                     (supported: {SCRIPTING_SECTION_VERSION})"
                ),
            ));
        }
        // Validate into a fresh value; only replace `self` once the
        // whole payload is known-good, so a rejected decode leaves
        // the live state untouched.
        let decoded: ScriptState = serde_json::from_value(data.clone()).map_err(|err| {
            SnapshotError::section(self.name(), format!("failed to decode script state: {err}"))
        })?;
        if decoded.rng_word == 0 {
            return Err(SnapshotError::section(
                self.name(),
                "rng_word must be non-zero (xorshift64* state)",
            ));
        }
        decoded.validate_finite()?;
        *self = decoded;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::snapshot::SnapshotSection;

    /// Encode, run through real JSON text, and decode into a fresh
    /// state — the same path a snapshot file takes.
    fn roundtrip_through_json_text(state: &ScriptState) -> ScriptState {
        let encoded = state.encode().expect("encode");
        let text = serde_json::to_string(&encoded).expect("serialise to JSON text");
        let value: Value = serde_json::from_str(&text).expect("parse JSON text");
        let mut restored = ScriptState::default();
        restored
            .decode(&value, SCRIPTING_SECTION_VERSION)
            .expect("decode");
        restored
    }

    fn populated_state() -> ScriptState {
        let mut state = ScriptState::new();
        state.set_variable(
            "delivery_veyra.rhai",
            "escort_spawned",
            ScriptValue::Bool(true),
        );
        state.set_variable("delivery_veyra.rhai", "escort_id", ScriptValue::Int(7));
        state.set_variable("delivery_veyra.rhai", "offset", ScriptValue::Float(8.5e7));
        state.set_variable(
            "delivery_veyra.rhai",
            "label",
            ScriptValue::String("escort".to_owned()),
        );
        state.set_variable(
            "delivery_veyra.rhai",
            "route",
            ScriptValue::Array(vec![ScriptValue::Int(1), ScriptValue::Float(2.5)]),
        );
        state.set_variable(
            "delivery_veyra.rhai",
            "flags",
            ScriptValue::Map(BTreeMap::from([
                ("armed".to_owned(), ScriptValue::Bool(true)),
                ("count".to_owned(), ScriptValue::Int(3)),
            ])),
        );
        state
            .quests
            .insert("delivery".to_owned(), "active".to_owned());
        state.rng_word = 0xDEAD_BEEF_CAFE_F00D;
        state.triggers.insert(
            "veyra_radius".to_owned(),
            TriggerState {
                body_id: 4,
                center: [1.0e9, 0.0, -0.0],
                radius: 2.0e8,
                inside: true,
            },
        );
        state.staged.thrust_scale = 1.25;
        state.staged.damping = 0.1;
        state
    }

    #[test]
    fn section_identity_is_scripting_v1() {
        let state = ScriptState::default();
        assert_eq!(state.name(), "scripting");
        assert_eq!(state.version(), 1);
    }

    #[test]
    fn roundtrip_through_json_preserves_everything() {
        let state = populated_state();
        let restored = roundtrip_through_json_text(&state);
        assert_eq!(restored, state);
        // Spot-check the fields most likely to regress.
        assert_eq!(
            restored.variable("delivery_veyra.rhai", "escort_spawned"),
            Some(&ScriptValue::Bool(true))
        );
        assert_eq!(restored.rng_word, 0xDEAD_BEEF_CAFE_F00D);
        assert_eq!(restored.triggers["veyra_radius"].inside, true);
        assert_eq!(restored.staged.thrust_scale, 1.25);
    }

    #[test]
    fn empty_state_roundtrips() {
        let state = ScriptState::default();
        assert!(state.variables.is_empty());
        assert!(state.quests.is_empty());
        assert!(state.triggers.is_empty());
        assert_ne!(state.rng_word, 0, "default RNG word must be legal");
        let restored = roundtrip_through_json_text(&state);
        assert_eq!(restored, state);
    }

    #[test]
    fn variable_mutation_is_reflected_after_save_and_load() {
        // Save, load, then mutate: the next save must carry the
        // mutation, and the first decoded copy must not.
        let mut state = ScriptState::new();
        state.set_variable("quest.rhai", "count", ScriptValue::Int(1));
        let first = roundtrip_through_json_text(&state);
        assert_eq!(
            first.variable("quest.rhai", "count"),
            Some(&ScriptValue::Int(1))
        );

        state.set_variable("quest.rhai", "count", ScriptValue::Int(2));
        state.set_variable("other.rhai", "flag", ScriptValue::Bool(true));
        let second = roundtrip_through_json_text(&state);
        assert_eq!(
            second.variable("quest.rhai", "count"),
            Some(&ScriptValue::Int(2))
        );
        assert_eq!(
            second.variable("other.rhai", "flag"),
            Some(&ScriptValue::Bool(true))
        );
        assert_eq!(
            first.variable("quest.rhai", "count"),
            Some(&ScriptValue::Int(1)),
            "earlier decode must not observe later mutations"
        );
        assert_eq!(first.variable("other.rhai", "flag"), None);

        // Removal is a mutation too.
        state.remove_variable("quest.rhai", "count");
        let third = roundtrip_through_json_text(&state);
        assert_eq!(third.variable("quest.rhai", "count"), None);
        assert_eq!(
            third.variable("other.rhai", "flag"),
            Some(&ScriptValue::Bool(true))
        );
    }

    #[test]
    fn rng_word_is_preserved_across_save_and_load() {
        let mut state = ScriptState::new();
        state.rng_word = 0x0123_4567_89AB_CDEF;
        assert_eq!(roundtrip_through_json_text(&state).rng_word, state.rng_word);

        // Advancing the RNG, then saving, preserves the advanced word.
        let drawn = state.next_rng_word();
        assert_ne!(drawn, 0);
        let restored = roundtrip_through_json_text(&state);
        assert_eq!(restored.rng_word, state.rng_word);
        assert_ne!(restored.rng_word, 0x0123_4567_89AB_CDEF);
        // The same word draws the same next value after load.
        assert_eq!(restored.next_rng_word(), {
            let mut copy = state.clone();
            copy.next_rng_word()
        });
    }

    #[test]
    fn encoding_is_sorted_by_key_not_insertion_order() {
        let mut state = ScriptState::new();
        state.set_variable("z_script.rhai", "b", ScriptValue::Int(1));
        state.set_variable("z_script.rhai", "a", ScriptValue::Int(2));
        state.set_variable("a_script.rhai", "x", ScriptValue::Int(3));
        let encoded = state.encode().expect("encode");
        let text = serde_json::to_string(&encoded).expect("serialise");
        assert!(
            text.find("a_script.rhai").unwrap() < text.find("z_script.rhai").unwrap(),
            "script paths must be sorted in the encoding: {text}"
        );
        // Same content inserted in the opposite order encodes identically.
        let mut reversed = ScriptState::new();
        reversed.set_variable("a_script.rhai", "x", ScriptValue::Int(3));
        reversed.set_variable("z_script.rhai", "a", ScriptValue::Int(2));
        reversed.set_variable("z_script.rhai", "b", ScriptValue::Int(1));
        assert_eq!(
            serde_json::to_string(&state.encode().unwrap()).unwrap(),
            serde_json::to_string(&reversed.encode().unwrap()).unwrap()
        );
    }

    #[test]
    fn decode_uses_defaults_for_missing_fields() {
        let mut restored = populated_state();
        restored
            .decode(
                &serde_json::json!({ "rng_word": 123 }),
                SCRIPTING_SECTION_VERSION,
            )
            .expect("partial payload should decode with defaults");
        assert_eq!(restored.rng_word, 123);
        assert!(restored.variables.is_empty());
        assert!(restored.quests.is_empty());
        assert!(restored.triggers.is_empty());
        assert_eq!(restored.staged, StagedTuning::default());
    }

    #[test]
    fn decode_rejects_zero_rng_word_and_newer_version_without_mutating() {
        let mut live = populated_state();
        let before = live.clone();

        let mut bad = serde_json::json!({ "rng_word": 0 });
        assert!(live.decode(&bad, SCRIPTING_SECTION_VERSION).is_err());
        assert_eq!(live, before, "rejected decode must not mutate");

        bad = live.encode().expect("encode live state");
        assert!(live.decode(&bad, 99).is_err());
        assert_eq!(live, before, "version rejection must not mutate");
    }

    #[test]
    fn non_finite_values_are_rejected_on_encode_and_decode() {
        let mut state = ScriptState::new();
        state.set_variable("s.rhai", "bad", ScriptValue::Float(f64::NAN));
        assert!(state.encode().is_err());

        let mut state = ScriptState::new();
        state.triggers.insert(
            "t".to_owned(),
            TriggerState {
                radius: f64::INFINITY,
                ..Default::default()
            },
        );
        assert!(state.encode().is_err());

        // A hand-edited payload carrying a non-finite float (which
        // serde_json can only represent as null) is rejected on
        // decode too, leaving the live state alone.
        let mut live = ScriptState::new();
        let payload = serde_json::json!({
            "rng_word": 42,
            "variables": { "s.rhai": { "bad": { "Float": null } } },
        });
        assert!(live.decode(&payload, SCRIPTING_SECTION_VERSION).is_err());
        assert_eq!(live, ScriptState::new());
    }

    #[test]
    fn dynamic_conversion_roundtrips() {
        let mut map = rhai::Map::new();
        map.insert("n".into(), Dynamic::from(42_i64));
        let cases: Vec<Dynamic> = vec![
            Dynamic::UNIT,
            Dynamic::from(42_i64),
            Dynamic::from(-0.25_f64),
            Dynamic::from(true),
            Dynamic::from("hello".to_owned()),
            Dynamic::from_array(vec![Dynamic::from(1_i64), Dynamic::from("x".to_owned())]),
            Dynamic::from_map(map),
        ];
        for dynamic in cases {
            let value =
                ScriptValue::from_dynamic(&dynamic).expect("representable Dynamic must convert");
            assert_eq!(
                ScriptValue::from_dynamic(&value.to_dynamic()),
                Some(value),
                "Dynamic -> ScriptValue -> Dynamic must be lossless"
            );
        }
        // Unsupported types convert to nothing rather than a guess.
        assert!(ScriptValue::from_dynamic(&Dynamic::from('x')).is_none());
    }

    #[test]
    fn set_variable_dynamic_rejects_unsupported_values() {
        let mut state = ScriptState::new();
        assert!(state.set_variable_dynamic("s.rhai", "ok", &Dynamic::from(1_i64)));
        assert!(!state.set_variable_dynamic("s.rhai", "bad", &Dynamic::from('x')));
        assert_eq!(state.variable("s.rhai", "ok"), Some(&ScriptValue::Int(1)));
        assert_eq!(state.variable("s.rhai", "bad"), None);
    }
}
