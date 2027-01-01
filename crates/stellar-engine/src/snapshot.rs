//! Versioned, deterministic save/load for authoritative simulation state.
//!
//! Implements ADR-0007 (over `PLAN-v0.2.md` §2.4). The on-disk format is a
//! JSON envelope with a fixed header and a map of named sections:
//!
//! ```json
//! {
//!   "format": "stellar-snapshot",
//!   "version": 1,
//!   "engine": {
//!     "world": { "...": "PhysicsWorld: bodies, next_id, step_count, sim_time_s" },
//!     "step_config": { "integrator": "Yoshida4", "softening": 1.0 },
//!     "accumulator_s": 0.0,
//!     "warp": 1.0,
//!     "paused": false
//!   },
//!   "sections": {
//!     "demo": { "version": 1, "data": { "...": "demo payload" } }
//!   }
//! }
//! ```
//!
//! Rules that make this deterministic (ADR-0007 §1, §4):
//!
//! * `serde_json` is enabled with the `float_roundtrip` feature, so
//!   `parse(format(x)) == x` bitwise for every finite `f64` (including
//!   subnormals and `-0.0`). The tests verify this through the real JSON
//!   text path rather than assuming it.
//! * Only authoritative f64 physics state is serialised: `PhysicsWorld`,
//!   `StepConfig`, accumulator/warp/pause, and attachments. `AccelCache`
//!   is `#[serde(skip)]` on [`PhysicsWorld`] — it is a deterministic
//!   function of (bodies in insertion order, softening), so a loaded world
//!   starts cold and recomputes it exactly on the first step. No
//!   `Transform`, `FrameOrigin`, camera, LOD or interpolation state is
//!   saved; presentation is recomputed on load.
//! * A snapshot is only taken at a substep boundary: any body with a
//!   non-zero `external_accel` (unconsumed thrust) is rejected with
//!   [`SnapshotError::NotAtStepBoundary`]. On load, `external_accel` is
//!   forced to zero as a defensive no-op for boundary saves.
//! * `version > CURRENT_VERSION` is a typed error, never a panic and
//!   never a partial load. Unknown section *names* are ignored; a
//!   section whose version is newer than the registered implementation
//!   supports is an error. Unknown *required* sections are errors only
//!   when the caller asks for them via [`Snapshot::require_section`].
//! * File writes are atomic: serialise to a sibling temporary file,
//!   `flush` + `sync_all`, then `rename` over the destination. A failed
//!   write never corrupts the previous save.
//!
//! The engine knows no demo types. Games implement [`SnapshotSection`]
//! for their own state and register instances in a [`SectionRegistry`].
//! File I/O helpers ([`Snapshot::save`], [`Snapshot::load`],
//! [`write_atomic`]) are provided for convenience; the codec itself
//! ([`Snapshot::snapshot_world`], [`Snapshot::to_json`],
//! [`Snapshot::from_json`]) is pure and usable without a filesystem.
//!
//! Attachments live inside `PhysicsWorld` itself (ADR-0006): W1.1
//! added a serde-defaulted `PhysicsWorld::attachments` placeholder
//! (expanded in place by the Wave 2 attachment work) plus a
//! serde-defaulted `contact_state`, so both round-trip through the
//! `world` payload with no separate engine field.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::physics::{PhysicsWorld, StepConfig, Vec3d};

/// Literal value of the envelope `format` field.
pub const SNAPSHOT_FORMAT: &str = "stellar-snapshot";

/// Current envelope / engine-payload schema version.
///
/// Monotonically increasing integer, not semver. Bumping this requires a
/// migration step in [`migrate_value`] and a committed fixture test.
pub const CURRENT_VERSION: u32 = 1;

/// Backwards-compatible alias for [`CURRENT_VERSION`].
pub const SCHEMA_VERSION: u32 = CURRENT_VERSION;

/// Errors returned by snapshot capture, serialisation, and load.
///
/// Nothing in this module panics on bad input: corrupt files, wrong
/// format, newer versions, missing sections, and non-finite physics
/// state are all typed errors so callers (e.g. a quickload key) can log
/// and keep the running simulation untouched.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// Filesystem failure (missing file, unwritable directory, ...).
    #[error("snapshot I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed JSON, or a JSON value that does not decode as a
    /// snapshot (wrong field types, `null` where a number belongs, ...).
    #[error("snapshot JSON error: {0}")]
    BadJson(#[from] serde_json::Error),

    /// The `format` field is not `"stellar-snapshot"` (or is missing).
    #[error("not a stellar snapshot (format: {found:?})")]
    WrongFormat { found: String },

    /// The envelope version is newer than this build supports. Loading
    /// it would risk silently misreading state, so it is refused whole.
    #[error("unsupported snapshot version {found} (supported: {supported})")]
    UnsupportedVersion { found: u32, supported: u32 },

    /// A registered section's stored version is newer than the
    /// implementation supports.
    #[error("unsupported version {found} for section {name:?} (supported: {supported})")]
    UnsupportedSectionVersion {
        name: String,
        found: u32,
        supported: u32,
    },

    /// A caller asked for a section by name and the snapshot has none.
    #[error("snapshot is missing required section {name:?}")]
    MissingSection { name: String },

    /// A physics / sim value is NaN or infinite. `serde_json` would
    /// serialise such values as `null`, which fails to decode, so
    /// they are rejected before writing instead of producing a
    /// corrupt-on-load file.
    #[error("non-finite value in snapshot field {field}")]
    NonFinite { field: String },

    /// Capture attempted while a body still carries unconsumed
    /// `external_accel` — i.e. not at a substep boundary.
    #[error("body {body_id} has unconsumed external_accel; snapshot only at a substep boundary")]
    NotAtStepBoundary { body_id: u64 },

    /// The same section name was encoded/registered twice.
    #[error("duplicate snapshot section {name:?}")]
    DuplicateSection { name: String },

    /// A [`SnapshotSection`] implementation failed to encode/decode.
    #[error("snapshot section {name:?} failed: {message}")]
    Section { name: String, message: String },

    /// The envelope is structurally invalid (e.g. not a JSON object,
    /// missing or non-integer `version`).
    #[error("invalid snapshot envelope: {message}")]
    InvalidEnvelope { message: String },

    /// The destination path has no file name to derive a temp file from.
    #[error("invalid snapshot path {path:?}: {message}")]
    InvalidPath { path: String, message: String },
}

impl SnapshotError {
    /// Convenience constructor for section encode/decode failures.
    pub fn section(name: &str, message: impl Into<String>) -> Self {
        Self::Section {
            name: name.to_owned(),
            message: message.into(),
        }
    }
}

/// Fixed-step / time-warp / pause state that must restore exactly so
/// the next frame does not change the number of substeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimState {
    /// Leftover simulated time not yet consumed by a substep, seconds.
    pub accumulator_s: f64,
    /// Time-warp multiplier (1.0, 10.0, 100.0, 1000.0, ...).
    pub warp: f64,
    pub paused: bool,
}

impl Default for SimState {
    fn default() -> Self {
        Self {
            accumulator_s: 0.0,
            warp: 1.0,
            paused: false,
        }
    }
}

impl SimState {
    pub fn new(accumulator_s: f64, warp: f64, paused: bool) -> Self {
        Self {
            accumulator_s,
            warp,
            paused,
        }
    }

    fn from_engine(engine: &EnginePayload) -> Self {
        Self {
            accumulator_s: engine.accumulator_s,
            warp: engine.warp,
            paused: engine.paused,
        }
    }

    fn apply_to(&self, engine: &mut EnginePayload) {
        engine.accumulator_s = self.accumulator_s;
        engine.warp = self.warp;
        engine.paused = self.paused;
    }
}

/// Engine-owned, authoritative payload: physics state plus the
/// step/warp state needed to continue stepping deterministically.
///
/// `world` already carries `sim_time_s`, `step_count`, `next_id`,
/// contact hysteresis (`contact_state`) and attachment state
/// (`attachments`, placeholder in W1.1) via its serde derives; there
/// are no duplicate top-level copies.
// No `Debug` derive: `PhysicsWorld` does not implement it (and
// `world.rs` is owned by another Wave 1 task).
#[derive(Clone, Serialize, Deserialize)]
pub struct EnginePayload {
    pub world: PhysicsWorld,
    pub step_config: StepConfig,
    #[serde(default)]
    pub accumulator_s: f64,
    #[serde(default = "default_warp")]
    pub warp: f64,
    #[serde(default)]
    pub paused: bool,
}

fn default_warp() -> f64 {
    1.0
}

impl EnginePayload {
    pub fn new(world: PhysicsWorld, step_config: StepConfig) -> Self {
        Self {
            world,
            step_config,
            accumulator_s: 0.0,
            warp: 1.0,
            paused: false,
        }
    }
}

impl Default for EnginePayload {
    fn default() -> Self {
        Self::new(PhysicsWorld::default(), StepConfig::default())
    }
}

// Manual `Debug` (no derive): `PhysicsWorld` has no `Debug` impl.
impl std::fmt::Debug for EnginePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnginePayload")
            .field(
                "world",
                &format_args!(
                    "PhysicsWorld(bodies={}, step_count={}, sim_time_s={})",
                    self.world.bodies.len(),
                    self.world.step_count,
                    self.world.sim_time_s
                ),
            )
            .field("step_config", &self.step_config)
            .field("accumulator_s", &self.accumulator_s)
            .field("warp", &self.warp)
            .field("paused", &self.paused)
            .finish()
    }
}

/// One named, versioned section in the envelope's `sections` map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionEnvelope {
    pub version: u32,
    pub data: Value,
}

/// A game-owned piece of snapshot state.
///
/// The section owns its own state: `encode` serialises the current
/// state into a JSON value, and `decode` restores it from a stored
/// value. The engine checks the stored version against
/// [`SnapshotSection::version`] before calling `decode`, so
/// implementations may assume `version <= self.version()` (and can
/// still enforce their own exact-version policy inside `decode`).
///
/// Implementations must be `Send + Sync` so they can live in a
/// [`SectionRegistry`] alongside Bevy resources. Encoding must not
/// depend on render state: sections carry simulation-relevant state
/// only (see ADR-0007 §3).
pub trait SnapshotSection: Send + Sync {
    /// Stable section name, e.g. `"demo"`. Lookups are by name.
    fn name(&self) -> &'static str;
    /// Version of the payload produced by `encode`.
    fn version(&self) -> u32;
    /// Serialise this section's state.
    fn encode(&self) -> Result<Value, SnapshotError>;
    /// Restore this section's state from a stored payload.
    fn decode(&mut self, data: &Value, version: u32) -> Result<(), SnapshotError>;
}

/// Name-keyed registry of [`SnapshotSection`] instances.
///
/// Registration order is irrelevant to the output file: sections are
/// stored in a `BTreeMap`, so serialised bytes are deterministic
/// regardless of registration order.
#[derive(Default)]
pub struct SectionRegistry {
    sections: Vec<Box<dyn SnapshotSection>>,
}

impl SectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, section: Box<dyn SnapshotSection>) -> Result<(), SnapshotError> {
        if self.sections.iter().any(|s| s.name() == section.name()) {
            return Err(SnapshotError::DuplicateSection {
                name: section.name().to_owned(),
            });
        }
        self.sections.push(section);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.sections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&dyn SnapshotSection> {
        self.sections
            .iter()
            .find(|s| s.name() == name)
            .map(|s| s.as_ref())
    }

    /// Borrowed view suitable for [`Snapshot::snapshot_world`].
    pub fn sections(&self) -> Vec<&dyn SnapshotSection> {
        self.sections.iter().map(|s| s.as_ref()).collect()
    }

    /// Decode every registered section present in `snapshot`.
    /// Unknown stored sections are ignored; missing registered
    /// sections are left untouched (use
    /// [`Snapshot::require_section`] when a section is mandatory).
    pub fn apply(&mut self, snapshot: &Snapshot) -> Result<(), SnapshotError> {
        // Inlined rather than collecting `&mut dyn` refs: `Box<dyn
        // SnapshotSection>` carries a 'static trait-object bound that
        // fights the borrow of `self` in a collected Vec.
        for section in self.sections.iter_mut() {
            if let Some(envelope) = snapshot.sections.get(section.name()) {
                if envelope.version > section.version() {
                    return Err(SnapshotError::UnsupportedSectionVersion {
                        name: section.name().to_owned(),
                        found: envelope.version,
                        supported: section.version(),
                    });
                }
                section.decode(&envelope.data, envelope.version)?;
            }
        }
        Ok(())
    }
}

/// A decoded (or to-be-encoded) snapshot: the versioned envelope.
///
/// Construct with [`Snapshot::snapshot_world`] (validating capture)
/// or [`Snapshot::save`]; restore with [`Snapshot::load`] or
/// [`Snapshot::from_json`]. The caller swaps `engine.world` into the
/// live simulation only after load has fully succeeded.
#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: String,
    pub version: u32,
    pub engine: EnginePayload,
    #[serde(default)]
    pub sections: BTreeMap<String, SectionEnvelope>,
}

// Manual `Debug` (no derive: see `EnginePayload`).
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("format", &self.format)
            .field("version", &self.version)
            .field("engine", &self.engine)
            .field("sections", &self.sections)
            .finish()
    }
}

impl Snapshot {
    /// Capture a snapshot at a substep boundary.
    ///
    /// Validates that no body carries unconsumed `external_accel`
    /// ([`SnapshotError::NotAtStepBoundary`]) and that every physics /
    /// sim value is finite ([`SnapshotError::NonFinite`]), then
    /// encodes each supplied section.
    pub fn snapshot_world(
        world: &PhysicsWorld,
        step_config: &StepConfig,
        sim: &SimState,
        sections: &[&dyn SnapshotSection],
    ) -> Result<Self, SnapshotError> {
        let mut engine = EnginePayload::new(world.clone(), step_config.clone());
        sim.apply_to(&mut engine);
        let mut snapshot = Self {
            format: SNAPSHOT_FORMAT.to_owned(),
            version: CURRENT_VERSION,
            engine,
            sections: BTreeMap::new(),
        };
        snapshot.validate_finite()?;
        snapshot.validate_step_boundary()?;
        for section in sections {
            let envelope = SectionEnvelope {
                version: section.version(),
                data: section.encode()?,
            };
            if snapshot
                .sections
                .insert(section.name().to_owned(), envelope)
                .is_some()
            {
                return Err(SnapshotError::DuplicateSection {
                    name: section.name().to_owned(),
                });
            }
        }
        Ok(snapshot)
    }

    /// Capture and atomically write to `path`. See [`Snapshot::save_to`].
    pub fn save(
        path: impl AsRef<Path>,
        world: &PhysicsWorld,
        step_config: &StepConfig,
        sim: &SimState,
        sections: &[&dyn SnapshotSection],
    ) -> Result<(), SnapshotError> {
        Self::snapshot_world(world, step_config, sim, sections)?.save_to(path)
    }

    /// Serialise to pretty JSON text, validating finiteness first.
    ///
    /// This is the raw codec: unlike [`Snapshot::load`], it preserves
    /// `external_accel` bitwise (and does not enforce the step-boundary
    /// rule). Capture and file writes go through the validating paths
    /// instead, so a boundary save always has zero `external_accel`.
    pub fn to_json(&self) -> Result<String, SnapshotError> {
        if self.format != SNAPSHOT_FORMAT {
            return Err(SnapshotError::WrongFormat {
                found: self.format.clone(),
            });
        }
        if self.version != CURRENT_VERSION {
            return Err(SnapshotError::UnsupportedVersion {
                found: self.version,
                supported: CURRENT_VERSION,
            });
        }
        self.validate_finite()?;
        serde_json::to_string_pretty(self).map_err(SnapshotError::from)
    }

    /// Parse JSON text into a snapshot (raw codec; see [`Snapshot::to_json`]).
    ///
    /// Checks `format` and `version` on the decoded `Value` before any
    /// typed deserialisation, so a newer version or a foreign file is
    /// refused without partially decoding physics state. Older
    /// versions pass through [`migrate_value`] first.
    pub fn from_json(text: &str) -> Result<Self, SnapshotError> {
        let value: Value = serde_json::from_str(text)?;
        check_format(&value)?;
        let version = envelope_version(&value)?;
        if version > CURRENT_VERSION {
            return Err(SnapshotError::UnsupportedVersion {
                found: version,
                supported: CURRENT_VERSION,
            });
        }
        let value = migrate_value(value)?;
        let snapshot: Self = serde_json::from_value(value)?;
        // Defensive re-check: typed decoding must agree with the header.
        if snapshot.format != SNAPSHOT_FORMAT {
            return Err(SnapshotError::WrongFormat {
                found: snapshot.format,
            });
        }
        if snapshot.version != CURRENT_VERSION {
            return Err(SnapshotError::UnsupportedVersion {
                found: snapshot.version,
                supported: CURRENT_VERSION,
            });
        }
        Ok(snapshot)
    }

    /// Atomically write this snapshot to `path` (temp file + rename).
    ///
    /// Re-validates the step-boundary and finiteness rules so a
    /// hand-constructed `Snapshot` cannot bypass them via this path.
    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<(), SnapshotError> {
        self.validate_step_boundary()?;
        write_atomic(path, &self.to_json()?)
    }

    /// Alias for [`Snapshot::save_to`], named for callers that think
    /// in files rather than destinations. Same atomic write and the
    /// same step-boundary / finiteness re-validation.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> Result<(), SnapshotError> {
        self.save_to(path)
    }

    /// Load a snapshot from `path` and apply load-side policy.
    ///
    /// Missing/corrupt/wrong-version files return typed errors; the
    /// caller never sees a partial snapshot. `external_accel` is
    /// forced to zero on every body (a no-op for boundary saves, which
    /// capture requires). The returned world's `AccelCache` is cold
    /// (`#[serde(skip)]` on `PhysicsWorld`); it recomputes exactly on
    /// the first step.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SnapshotError> {
        let text = fs::read_to_string(path)?;
        let mut snapshot = Self::from_json(&text)?;
        for body in &mut snapshot.engine.world.bodies {
            body.external_accel = Vec3d::ZERO;
        }
        Ok(snapshot)
    }

    /// Alias for [`Snapshot::load`], named for callers that think in
    /// files rather than paths. Same error behaviour and the same
    /// `external_accel` zeroing on load.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, SnapshotError> {
        Self::load(path)
    }

    /// Sim time (seconds) carried by the snapshot's world.
    pub fn sim_time_s(&self) -> f64 {
        self.engine.world.sim_time_s
    }

    /// Substep count carried by the snapshot's world.
    pub fn step_count(&self) -> u64 {
        self.engine.world.step_count
    }

    /// The snapshot's accumulator / warp / pause state.
    pub fn sim(&self) -> SimState {
        SimState::from_engine(&self.engine)
    }

    /// A stored section by name, if present.
    pub fn section(&self, name: &str) -> Option<&SectionEnvelope> {
        self.sections.get(name)
    }

    /// A stored section by name; an error if absent.
    pub fn require_section(&self, name: &str) -> Result<&SectionEnvelope, SnapshotError> {
        self.sections
            .get(name)
            .ok_or_else(|| SnapshotError::MissingSection {
                name: name.to_owned(),
            })
    }

    /// Decode each supplied section from the stored payloads.
    ///
    /// Sections absent from the file are left untouched; stored
    /// sections with no supplied implementation are ignored (a save
    /// from a build with a plugin this build lacks). A stored version
    /// newer than the implementation's is an error.
    pub fn apply_sections(
        &self,
        sections: &mut [&mut dyn SnapshotSection],
    ) -> Result<(), SnapshotError> {
        for section in sections {
            if let Some(envelope) = self.sections.get(section.name()) {
                if envelope.version > section.version() {
                    return Err(SnapshotError::UnsupportedSectionVersion {
                        name: section.name().to_owned(),
                        found: envelope.version,
                        supported: section.version(),
                    });
                }
                section.decode(&envelope.data, envelope.version)?;
            }
        }
        Ok(())
    }

    /// Split into the pieces a load swaps into the live simulation.
    pub fn into_parts(self) -> (PhysicsWorld, StepConfig, SimState) {
        let sim = SimState::from_engine(&self.engine);
        (self.engine.world, self.engine.step_config, sim)
    }

    fn validate_finite(&self) -> Result<(), SnapshotError> {
        let engine = &self.engine;
        for (i, body) in engine.world.bodies.iter().enumerate() {
            check_finite(&body.mass, &format!("bodies[{i}].mass"))?;
            check_finite(&body.radius, &format!("bodies[{i}].radius"))?;
            check_vec3_finite(&body.position, &format!("bodies[{i}].position"))?;
            check_vec3_finite(&body.velocity, &format!("bodies[{i}].velocity"))?;
            check_vec3_finite(&body.external_accel, &format!("bodies[{i}].external_accel"))?;
        }
        check_finite(&engine.world.sim_time_s, "world.sim_time_s")?;
        check_finite(&engine.step_config.softening, "step_config.softening")?;
        check_finite(&engine.accumulator_s, "accumulator_s")?;
        check_finite(&engine.warp, "warp")?;
        Ok(())
    }

    fn validate_step_boundary(&self) -> Result<(), SnapshotError> {
        for body in &self.engine.world.bodies {
            if body.external_accel != Vec3d::ZERO {
                return Err(SnapshotError::NotAtStepBoundary { body_id: body.id.0 });
            }
        }
        Ok(())
    }
}

fn check_finite(value: &f64, field: &str) -> Result<(), SnapshotError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(SnapshotError::NonFinite {
            field: field.to_owned(),
        })
    }
}

fn check_vec3_finite(value: &Vec3d, field: &str) -> Result<(), SnapshotError> {
    check_finite(&value.x, &format!("{field}.x"))?;
    check_finite(&value.y, &format!("{field}.y"))?;
    check_finite(&value.z, &format!("{field}.z"))?;
    Ok(())
}

fn check_format(value: &Value) -> Result<(), SnapshotError> {
    let found = value
        .get("format")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| "<missing>".to_owned());
    if found == SNAPSHOT_FORMAT {
        Ok(())
    } else {
        Err(SnapshotError::WrongFormat { found })
    }
}

fn envelope_version(value: &Value) -> Result<u32, SnapshotError> {
    match value.get("version").and_then(Value::as_u64) {
        Some(v) if v <= u32::MAX as u64 => Ok(v as u32),
        _ => Err(SnapshotError::InvalidEnvelope {
            message: "missing or non-integer \"version\"".to_owned(),
        }),
    }
}

/// Migrate an older envelope `Value` to [`CURRENT_VERSION`].
///
/// Only v1 exists, so there is no chain yet: any version below current
/// is refused. Adding a migration means adding an arm that transforms
/// the `Value` (additively) and bumps the local version, plus a
/// committed fixture test that the old file still loads and replays.
fn migrate_value(value: Value) -> Result<Value, SnapshotError> {
    let version = envelope_version(&value)?;
    if version < CURRENT_VERSION {
        return Err(SnapshotError::UnsupportedVersion {
            found: version,
            supported: CURRENT_VERSION,
        });
    }
    Ok(value)
}

/// Write `contents` to `path` atomically: sibling temp file
/// (`<file_name>.tmp.<pid>`), flush + `sync_all`, then `rename`.
///
/// On any failure before the rename the temp file is removed and the
/// destination (if any) is left untouched. If the rename-over-existing
/// fails, remove-then-rename is attempted only after the temp file is
/// fully written and synced; a second failure is returned as an error
/// (the temp file is cleaned up best-effort).
pub fn write_atomic(path: impl AsRef<Path>, contents: &str) -> Result<(), SnapshotError> {
    let path = path.as_ref();
    let file_name = path.file_name().ok_or_else(|| SnapshotError::InvalidPath {
        path: path.display().to_string(),
        message: "path has no file name".to_owned(),
    })?;
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let temp = parent.join(format!(
        "{}.tmp.{}",
        file_name.to_string_lossy(),
        std::process::id()
    ));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }

    if fs::rename(&temp, path).is_err() {
        // Rename-over-existing failed (platform-specific); the temp
        // file is fully written and synced, so fall back to
        // remove-then-rename and surface failure if that fails too.
        let _ = fs::remove_file(path);
        if let Err(err) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{Body, BodyId, G, Integrator, Kind};
    use std::path::PathBuf;

    // ---- helpers ----------------------------------------------------

    fn circular_velocity(mass: f64, radius: f64) -> f64 {
        (G * mass / radius).sqrt()
    }

    fn add_body(
        world: &mut PhysicsWorld,
        name: &str,
        kind: Kind,
        mass: f64,
        radius: f64,
        pos: Vec3d,
        vel: Vec3d,
    ) -> BodyId {
        let mut body = Body::new(BodyId(0), name, kind, mass, radius);
        body.position = pos;
        body.velocity = vel;
        world.add(body)
    }

    /// A small pocket-like system: binary-ish star, circumbinary
    /// planet, moon, and ship, all on circular orbits. Built directly
    /// (no demo dependency — the engine must not know demo types).
    fn pocket_world() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        let star_mass = 2.0e30;
        let planet_mass = 1.0e24;
        let planet_radius = 1.0e6;
        let planet_orbit = 1.0e9;
        let planet_vel = circular_velocity(star_mass, planet_orbit);
        add_body(
            &mut world,
            "star",
            Kind::Star,
            star_mass,
            1.0e7,
            Vec3d::ZERO,
            Vec3d::ZERO,
        );
        add_body(
            &mut world,
            "planet",
            Kind::Planet,
            planet_mass,
            planet_radius,
            Vec3d::new(planet_orbit, 0.0, 0.0),
            Vec3d::new(0.0, planet_vel, 0.0),
        );
        // Moon: planet velocity + circular velocity about the planet.
        let moon_dist = 1.0e8;
        let moon_vel = circular_velocity(planet_mass, moon_dist);
        add_body(
            &mut world,
            "moon",
            Kind::Moon,
            1.0e20,
            4.0e4,
            Vec3d::new(planet_orbit + moon_dist, 0.0, 0.0),
            Vec3d::new(0.0, planet_vel + moon_vel, 0.0),
        );
        // Ship: parking orbit about the planet.
        let ship_dist = planet_radius * 6.0;
        let ship_vel = circular_velocity(planet_mass, ship_dist);
        add_body(
            &mut world,
            "ship",
            Kind::Ship,
            1.5e9,
            20.0,
            Vec3d::new(planet_orbit, ship_dist, 0.0),
            Vec3d::new(-ship_vel, planet_vel, 0.0),
        );
        world
    }

    fn test_config() -> StepConfig {
        StepConfig {
            integrator: Integrator::Yoshida4,
            softening: 1.0,
            pn: false,
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "stellar-snapshot-test-{}-{name}.json",
            std::process::id()
        ))
    }

    fn assert_bit_eq(a: f64, b: f64, what: &str) {
        assert_eq!(a.to_bits(), b.to_bits(), "{what}: {a:?} vs {b:?}");
    }

    fn assert_bodies_bitwise(a: &[Body], b: &[Body]) {
        assert_eq!(a.len(), b.len(), "body count");
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.id, y.id);
            assert_eq!(x.name, y.name);
            assert_eq!(x.kind, y.kind);
            assert_bit_eq(x.mass, y.mass, &format!("body {} mass", x.id.0));
            assert_bit_eq(x.radius, y.radius, &format!("body {} radius", x.id.0));
            for (label, (u, v)) in [
                ("position", (&x.position, &y.position)),
                ("velocity", (&x.velocity, &y.velocity)),
                ("external_accel", (&x.external_accel, &y.external_accel)),
            ] {
                assert_bit_eq(u.x, v.x, &format!("body {} {label}.x", x.id.0));
                assert_bit_eq(u.y, v.y, &format!("body {} {label}.y", x.id.0));
                assert_bit_eq(u.z, v.z, &format!("body {} {label}.z", x.id.0));
            }
        }
    }

    fn assert_worlds_bitwise(a: &PhysicsWorld, b: &PhysicsWorld) {
        assert_bodies_bitwise(&a.bodies, &b.bodies);
        assert_eq!(a.step_count, b.step_count, "step_count");
        assert_bit_eq(a.sim_time_s, b.sim_time_s, "sim_time_s");
        assert_eq!(a.contact_state.active.len(), b.contact_state.active.len());
        assert_eq!(a.attachments.is_empty(), b.attachments.is_empty());
    }

    /// A typed demo-style section owned by the test, not the engine.
    #[derive(Clone, Debug, PartialEq)]
    struct TestSection {
        hud_mode: String,
        rng_state: u64,
        contact_message: String,
    }

    impl Default for TestSection {
        fn default() -> Self {
            Self {
                hud_mode: "normal".to_owned(),
                rng_state: 42,
                contact_message: String::new(),
            }
        }
    }

    impl SnapshotSection for TestSection {
        fn name(&self) -> &'static str {
            "demo"
        }
        fn version(&self) -> u32 {
            1
        }
        fn encode(&self) -> Result<Value, SnapshotError> {
            Ok(serde_json::json!({
                "hud_mode": self.hud_mode,
                "rng_state": self.rng_state,
                "contact_message": self.contact_message,
            }))
        }
        fn decode(&mut self, data: &Value, version: u32) -> Result<(), SnapshotError> {
            if version != 1 {
                return Err(SnapshotError::section(
                    self.name(),
                    format!("unsupported demo section version {version}"),
                ));
            }
            let this = TestSection {
                hud_mode: data
                    .get("hud_mode")
                    .and_then(Value::as_str)
                    .ok_or_else(|| SnapshotError::section(self.name(), "missing hud_mode"))?
                    .to_owned(),
                rng_state: data
                    .get("rng_state")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| SnapshotError::section(self.name(), "missing rng_state"))?,
                contact_message: data
                    .get("contact_message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            };
            if this.rng_state == 0 {
                // xorshift64* zero-state is illegal (demo system.rs
                // guards seed == 0); reject, never silently fix.
                return Err(SnapshotError::section(
                    self.name(),
                    "rng_state must be non-zero",
                ));
            }
            *self = this;
            Ok(())
        }
    }

    // ---- round-trip -------------------------------------------------

    #[test]
    fn snapshot_roundtrip_bitwise() {
        let mut world = pocket_world();
        let cfg = test_config();
        // Warm the AccelCache so the test proves it is dropped, not
        // serialised, and does not affect state.
        for _ in 0..20 {
            world.step(10.0, &cfg);
        }
        let section = TestSection {
            hud_mode: "docked".to_owned(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
            contact_message: "contact".to_owned(),
        };

        let snapshot = Snapshot::snapshot_world(&world, &cfg, &SimState::default(), &[&section])
            .expect("capture");
        let json = snapshot.to_json().expect("encode");
        assert!(
            !json.contains("accel_cache"),
            "AccelCache must not be serialised:\n{json}"
        );
        assert!(json.contains("\"format\": \"stellar-snapshot\""));
        assert!(json.contains("\"version\": 1"));

        let loaded = Snapshot::from_json(&json).expect("decode");
        assert_worlds_bitwise(&world, &loaded.engine.world);
        assert_eq!(loaded.engine.step_config.integrator, cfg.integrator);
        assert_bit_eq(
            loaded.engine.step_config.softening,
            cfg.softening,
            "softening",
        );
        assert_eq!(loaded.sim_time_s(), world.sim_time_s);
        assert_eq!(loaded.step_count(), world.step_count);
        assert_eq!(loaded.sim(), SimState::default());

        let mut restored = TestSection::default();
        loaded
            .apply_sections(&mut [&mut restored])
            .expect("apply section");
        assert_eq!(restored, section);
    }

    #[test]
    fn snapshot_roundtrip_f64_edge_corpus_bitwise() {
        // Edge f64s through the real JSON text path: -0.0, subnormals,
        // near-max magnitude, and values with low mantissa bits set.
        // No stepping: this is a codec guarantee, not a dynamics test.
        let mut world = PhysicsWorld::new();
        let mut b1 = Body::new(BodyId(0), "edge1", Kind::Other, 1.0e308, 5e-324);
        b1.position = Vec3d::new(-0.0, 1e-308, 1.7976931348623157e308);
        b1.velocity = Vec3d::new(1.0 + f64::EPSILON, -0.0, 2.0f64.powi(-1074));
        b1.external_accel = Vec3d::new(0.1 + 0.2, 1.0 / 3.0, -1.0e308);
        world.add(b1);
        let mut b2 = Body::new(BodyId(0), "edge2", Kind::Other, 1e-308, 1.0);
        b2.position = Vec3d::new(123456789.12345679, -987654321.9876543, 42.0);
        b2.velocity = Vec3d::new(5e-324, -5e-324, 0.0);
        world.add(b2);
        let cfg = StepConfig {
            integrator: Integrator::Leapfrog2,
            softening: 42.5,
            pn: false,
        };

        let snapshot = Snapshot {
            format: SNAPSHOT_FORMAT.to_owned(),
            version: CURRENT_VERSION,
            engine: EnginePayload::new(world.clone(), cfg.clone()),
            sections: BTreeMap::new(),
        };
        // Raw codec preserves external_accel bitwise; only the
        // boundary-validating capture/save paths reject it.
        let json = snapshot.to_json().expect("encode edge corpus");
        let loaded = Snapshot::from_json(&json).expect("decode edge corpus");
        assert_worlds_bitwise(&world, &loaded.engine.world);
        assert_eq!(loaded.engine.step_config.integrator, Integrator::Leapfrog2);
        assert_bit_eq(loaded.engine.step_config.softening, 42.5, "softening");
    }

    #[test]
    fn world_attachment_and_contact_state_roundtrip() {
        // Attachments/contact state live on PhysicsWorld (W1.1
        // placeholders, serde-defaulted). They must be present in the
        // JSON world payload and survive a round-trip.
        let snapshot =
            Snapshot::snapshot_world(&pocket_world(), &test_config(), &SimState::default(), &[])
                .unwrap();
        let json = snapshot.to_json().unwrap();
        assert!(json.contains("\"attachments\""), "{json}");
        assert!(json.contains("\"contact_state\""), "{json}");
        let loaded = Snapshot::from_json(&json).unwrap();
        assert!(loaded.engine.world.attachments.is_empty());
        assert!(loaded.engine.world.contact_state.active.is_empty());
    }

    #[test]
    fn docked_pair_snapshot_roundtrips_via_file_helpers() {
        // A docked pair: a station (carrier) and a ship (child)
        // held at a fixed residual pose from the carrier, sharing
        // the carrier's velocity (pinned, ADR-0006 §2.4). This
        // verifies the pair's f64 state, ids, and future evolution
        // round-trip through the file helpers. The render-side
        // `DockState` mirror is presentation-only and intentionally
        // not serialised. (Physics `AttachmentState` entries are
        // not exercised here: its `BTreeMap<(BodyId, PortId), …>`
        // keys do not serialize as JSON map keys — a W2.1 physics
        // serde gap to fix before snapshot-with-attachment tests
        // can use it; engine code must not work around it.)
        let carrier_pos = Vec3d::new(1.0e9, 2.0e8, -3.0e8);
        let carrier_vel = Vec3d::new(0.0, 120.0, 0.0);
        let residual = Vec3d::new(120.0, 0.0, 0.0);
        let mut world = PhysicsWorld::new();
        let carrier = add_body(
            &mut world,
            "station",
            Kind::Other,
            1.0e12,
            1000.0,
            carrier_pos,
            carrier_vel,
        );
        let child = add_body(
            &mut world,
            "ship",
            Kind::Ship,
            1.5e9,
            20.0,
            carrier_pos + residual,
            carrier_vel,
        );
        let cfg = test_config();
        let path = temp_path("docked-pair");
        let _ = fs::remove_file(&path);
        let snapshot = Snapshot::snapshot_world(&world, &cfg, &SimState::default(), &[])
            .expect("capture docked pair");
        snapshot.save_to_file(&path).expect("save_to_file");
        let loaded = Snapshot::load_from_file(&path).expect("load_from_file");
        assert_worlds_bitwise(&world, &loaded.engine.world);
        // The residual pose survives exactly, as do the ids.
        let loaded_carrier = loaded.engine.world.get(carrier).expect("carrier");
        let loaded_child = loaded.engine.world.get(child).expect("child");
        assert_eq!(loaded_child.position - loaded_carrier.position, residual);
        assert_eq!(loaded_child.velocity, loaded_carrier.velocity);
        assert_eq!(loaded_child.kind, Kind::Ship);
        // And the restored pair evolves deterministically from here
        // (bitwise, cold cache included).
        let mut restored = loaded.engine.world;
        for _ in 0..100 {
            world.step(10.0, &cfg);
            restored.step(10.0, &cfg);
        }
        assert_worlds_bitwise(&world, &restored);
        let _ = fs::remove_file(&path);
    }

    // ---- replay determinism -----------------------------------------

    #[test]
    fn replay_determinism() {
        let mut original = pocket_world();
        let cfg = test_config();
        for _ in 0..20 {
            original.step(10.0, &cfg);
        }
        let path = temp_path("replay");
        let _ = fs::remove_file(&path);
        Snapshot::save(&path, &original, &cfg, &SimState::default(), &[]).unwrap();
        let loaded = Snapshot::load(&path).unwrap();
        assert_worlds_bitwise(&original, &loaded.engine.world);
        let mut restored = loaded.engine.world;

        // 1000 fixed substeps from both worlds: the cold cache on the
        // loaded world must recompute to bitwise-identical state.
        for _ in 0..1000 {
            original.step(10.0, &cfg);
            restored.step(10.0, &cfg);
        }
        assert_worlds_bitwise(&original, &restored);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn ids_stable_across_save() {
        let mut world = pocket_world();
        let cfg = test_config();
        for _ in 0..5 {
            world.step(1.0, &cfg);
        }
        let path = temp_path("ids");
        let _ = fs::remove_file(&path);
        Snapshot::save(&path, &world, &cfg, &SimState::default(), &[]).unwrap();
        let loaded = Snapshot::load(&path).unwrap();
        let mut restored = loaded.engine.world;

        for body in &world.bodies {
            assert!(
                restored.get(body.id).is_some(),
                "loaded world lost body {}",
                body.id.0
            );
        }
        // next_id continues identically: a new body gets the same id
        // in both worlds, with no collision.
        let new_in_original = world.add(Body::new(BodyId(0), "new", Kind::Asteroid, 1.0, 1.0));
        let new_in_loaded = restored.add(Body::new(BodyId(0), "new", Kind::Asteroid, 1.0, 1.0));
        assert_eq!(new_in_original, new_in_loaded);
        assert!(world.get(new_in_original).is_some());
        assert!(restored.get(new_in_loaded).is_some());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn mid_warp_and_paused_roundtrip() {
        let world = pocket_world();
        let sim = SimState::new(0.37, 100.0, true);
        let path = temp_path("warp-paused");
        let _ = fs::remove_file(&path);
        Snapshot::save(&path, &world, &test_config(), &sim, &[]).unwrap();
        let loaded = Snapshot::load(&path).unwrap();
        assert_eq!(loaded.sim(), sim);
        assert_bit_eq(loaded.engine.accumulator_s, 0.37, "accumulator_s");
        assert_bit_eq(loaded.engine.warp, 100.0, "warp");
        assert!(loaded.engine.paused);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn origin_is_presentation_only() {
        use crate::render::FrameOrigin;
        let mut world = pocket_world();
        let cfg = test_config();
        for _ in 0..5 {
            world.step(10.0, &cfg);
        }
        let path = temp_path("origin");
        let _ = fs::remove_file(&path);
        Snapshot::save(&path, &world, &cfg, &SimState::default(), &[]).unwrap();

        // Load twice, presenting from two different frame origins.
        // The snapshot carries no origin; physics futures are identical.
        let focus = world.bodies[1].position;
        let mut origin_a = FrameOrigin::new(Vec3d::new(1.0e9, 0.0, 0.0));
        origin_a.recenter_around(focus);
        // Second presentation: 500 m off-focus, within the recenter
        // threshold so maybe_recenter_around leaves it alone.
        let mut origin_b = FrameOrigin::new(focus + Vec3d::new(500.0, 0.0, 0.0));
        assert!(!origin_b.maybe_recenter_around(focus));
        assert_ne!(origin_a.origin, origin_b.origin);

        let mut a = Snapshot::load(&path).unwrap().engine.world;
        let mut b = Snapshot::load(&path).unwrap().engine.world;
        for _ in 0..100 {
            a.step(10.0, &cfg);
            b.step(10.0, &cfg);
        }
        assert_worlds_bitwise(&a, &b);
        let _ = fs::remove_file(&path);
    }

    // ---- error behaviour --------------------------------------------

    #[test]
    fn version_mismatch_is_error_not_panic() {
        let snapshot =
            Snapshot::snapshot_world(&pocket_world(), &test_config(), &SimState::default(), &[])
                .unwrap();
        for found in [0u32, 99] {
            let mut value: Value = serde_json::from_str(&snapshot.to_json().unwrap()).unwrap();
            value["version"] = serde_json::json!(found);
            let path = temp_path(&format!("version-{found}"));
            let _ = fs::remove_file(&path);
            fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
            let err = Snapshot::load(&path).unwrap_err();
            assert!(
                matches!(err, SnapshotError::UnsupportedVersion { found: f, supported: 1 } if f == found),
                "version {found}: unexpected error {err:?}"
            );
            let _ = fs::remove_file(&path);
        }
    }

    #[test]
    fn corrupt_and_missing_files_are_errors() {
        let path = temp_path("corrupt");
        let _ = fs::remove_file(&path);
        fs::write(&path, "not json {{").unwrap();
        assert!(matches!(
            Snapshot::load(&path).unwrap_err(),
            SnapshotError::BadJson(_)
        ));

        let good =
            Snapshot::snapshot_world(&pocket_world(), &test_config(), &SimState::default(), &[])
                .unwrap()
                .to_json()
                .unwrap();
        fs::write(&path, &good[..good.len() / 2]).unwrap();
        assert!(matches!(
            Snapshot::load(&path).unwrap_err(),
            SnapshotError::BadJson(_)
        ));
        let _ = fs::remove_file(&path);

        let missing = temp_path("does-not-exist");
        let _ = fs::remove_file(&missing);
        assert!(matches!(
            Snapshot::load(&missing).unwrap_err(),
            SnapshotError::Io(_)
        ));
    }

    #[test]
    fn wrong_format_is_error() {
        let mut value: Value = serde_json::from_str(
            &Snapshot::snapshot_world(&pocket_world(), &test_config(), &SimState::default(), &[])
                .unwrap()
                .to_json()
                .unwrap(),
        )
        .unwrap();
        value["format"] = serde_json::json!("something-else");
        assert!(matches!(
            Snapshot::from_json(&serde_json::to_string(&value).unwrap()).unwrap_err(),
            SnapshotError::WrongFormat { .. }
        ));
    }

    #[test]
    fn capture_rejects_non_boundary_and_non_finite() {
        let mut world = pocket_world();
        world.bodies[0].external_accel = Vec3d::new(1.0, 0.0, 0.0);
        assert!(matches!(
            Snapshot::snapshot_world(&world, &test_config(), &SimState::default(), &[]),
            Err(SnapshotError::NotAtStepBoundary { body_id: 1 })
        ));

        let mut world = pocket_world();
        world.bodies[1].mass = f64::NAN;
        assert!(matches!(
            Snapshot::snapshot_world(&world, &test_config(), &SimState::default(), &[]),
            Err(SnapshotError::NonFinite { .. })
        ));
    }

    #[test]
    fn load_forces_external_accel_to_zero() {
        // Write via the raw codec (allows non-zero external_accel),
        // then load: policy zeroes it without touching anything else.
        let mut world = pocket_world();
        world.bodies[1].external_accel = Vec3d::new(2.0, 0.0, 0.0);
        let snapshot = Snapshot {
            format: SNAPSHOT_FORMAT.to_owned(),
            version: CURRENT_VERSION,
            engine: EnginePayload::new(world, test_config()),
            sections: BTreeMap::new(),
        };
        let path = temp_path("external-accel");
        let _ = fs::remove_file(&path);
        fs::write(&path, snapshot.to_json().unwrap()).unwrap();
        let loaded = Snapshot::load(&path).unwrap();
        assert_eq!(loaded.engine.world.bodies[1].external_accel, Vec3d::ZERO);
        assert_eq!(loaded.engine.world.bodies[1].mass, 1.0e24);
        let _ = fs::remove_file(&path);
    }

    // ---- sections ---------------------------------------------------

    #[test]
    fn unknown_sections_ignored_and_newer_section_rejected() {
        let section = TestSection {
            rng_state: 12345,
            ..Default::default()
        };
        let mut snapshot = Snapshot::snapshot_world(
            &pocket_world(),
            &test_config(),
            &SimState::default(),
            &[&section],
        )
        .unwrap();
        snapshot.sections.insert(
            "mystery-plugin".to_owned(),
            SectionEnvelope {
                version: 7,
                data: serde_json::json!({ "anything": true }),
            },
        );
        let json = snapshot.to_json().unwrap();
        let loaded = Snapshot::from_json(&json).unwrap();
        let mut restored = TestSection::default();
        loaded
            .apply_sections(&mut [&mut restored])
            .expect("unknown sections must be ignored");
        assert_eq!(restored.rng_state, 12345);

        // Newer version of a known section is a typed error.
        let mut newer: Value = serde_json::from_str(&json).unwrap();
        newer["sections"]["demo"]["version"] = serde_json::json!(99);
        let loaded_newer = Snapshot::from_json(&serde_json::to_string(&newer).unwrap()).unwrap();
        let mut restored2 = TestSection::default();
        assert!(matches!(
            loaded_newer
                .apply_sections(&mut [&mut restored2])
                .unwrap_err(),
            SnapshotError::UnsupportedSectionVersion { .. }
        ));
        // ...and asking for a section that is not there is an error,
        // while an unknown-but-present section is fine to require.
        assert!(matches!(
            loaded.require_section("nope").unwrap_err(),
            SnapshotError::MissingSection { .. }
        ));
        assert!(loaded.require_section("mystery-plugin").is_ok());
    }

    #[test]
    fn section_registry_roundtrip_and_duplicate_rejection() {
        let mut registry = SectionRegistry::new();
        let section = TestSection {
            contact_message: "hi".to_owned(),
            ..Default::default()
        };
        registry.register(Box::new(section)).unwrap();
        assert!(registry.register(Box::new(TestSection::default())).is_err());

        let snapshot = Snapshot::snapshot_world(
            &pocket_world(),
            &test_config(),
            &SimState::default(),
            &registry.sections(),
        )
        .unwrap();
        let loaded = Snapshot::from_json(&snapshot.to_json().unwrap()).unwrap();
        let mut registry2 = SectionRegistry::new();
        registry2
            .register(Box::new(TestSection::default()))
            .unwrap();
        registry2.apply(&loaded).unwrap();
        let restored = registry2.get("demo").expect("demo section");
        // Reach the concrete state via a second registry round-trip:
        // encode must now reflect the decoded values.
        let encoded = restored.encode().unwrap();
        assert_eq!(encoded["contact_message"], "hi");
    }

    #[test]
    fn section_decode_rejects_zero_rng_state() {
        let mut section = TestSection::default();
        let data = serde_json::json!({
            "hud_mode": "normal", "rng_state": 0, "contact_message": ""
        });
        assert!(section.decode(&data, 1).is_err());
    }

    // ---- atomic write -----------------------------------------------

    #[test]
    fn atomic_write_preserves_previous_save_on_failure() {
        let path = temp_path("atomic");
        let _ = fs::remove_file(&path);
        Snapshot::save(
            &path,
            &pocket_world(),
            &test_config(),
            &SimState::default(),
            &[],
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        assert!(!before.is_empty());

        // A failing capture must not touch the existing file.
        let mut world = pocket_world();
        world.bodies[0].external_accel = Vec3d::new(1.0, 0.0, 0.0);
        assert!(Snapshot::save(&path, &world, &test_config(), &SimState::default(), &[]).is_err());
        assert_eq!(fs::read(&path).unwrap(), before, "previous save corrupted");

        // No temp file is left behind by either the good or bad save.
        let temp = path.parent().unwrap().join(format!(
            "{}.tmp.{}",
            path.file_name().unwrap().to_string_lossy(),
            std::process::id()
        ));
        assert!(!temp.exists(), "leftover temp file {temp:?}");

        // A successful overwrite replaces the old contents.
        let sim = SimState {
            paused: true,
            ..Default::default()
        };
        Snapshot::save(&path, &pocket_world(), &test_config(), &sim, &[]).unwrap();
        assert_ne!(fs::read(&path).unwrap(), before);
        assert!(Snapshot::load(&path).unwrap().engine.paused);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn write_atomic_to_missing_directory_is_error() {
        let path = std::env::temp_dir()
            .join("stellar-snapshot-no-such-dir-xyz")
            .join("save.json");
        assert!(matches!(
            write_atomic(&path, "{}"),
            Err(SnapshotError::Io(_))
        ));
        assert!(!path.exists());
    }
}
