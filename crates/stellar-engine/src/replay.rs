//! Pure-Rust replay oracle primitives.
//!
//! This module contains the data and comparison layers of
//! `docs/research/replay-oracle.md`; it deliberately does not read files,
//! sample input, use a wall clock, or mutate a live world. The contact-free
//! driver advances [`PhysicsWorld`] exactly once for each logged record. A
//! runner with contacts, attachments, or game commands must use the same
//! production stepping path and supply the complete typed advance/command
//! configuration rather than silently treating it as contact-free.
//!
//! Canonical hashes are hashes of a versioned byte encoding of the
//! authoritative [`Snapshot`] serde payload, not of JSON text. Object keys
//! are sorted, array/body order is retained, integers have fixed-width
//! little-endian encodings, and finite `f64` values are encoded by their
//! `to_bits()` representation. Consequently `-0.0` and `+0.0` have different
//! hashes. The snapshot codec excludes the acceleration cache and all
//! presentation state; callers must not substitute a render snapshot.
//!
//! The module is intentionally not registered in `lib.rs` yet. Keeping the
//! primitives here makes the format and first-divergence behaviour easy to
//! review before the runner and CI integration are connected.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::physics::{BodyId, PhysicsWorld, Quatd, StepConfig, Vec3d};
use crate::snapshot::{Snapshot, SnapshotError};

/// Literal value of the replay log `format` field.
pub const REPLAY_FORMAT: &str = "stellar-replay";
/// Current replay log schema version.
pub const REPLAY_VERSION: u32 = 1;
/// Version of the canonical byte encoding, independent of the log schema.
pub const CANONICAL_VERSION: u32 = 1;

/// Errors are typed so an invalid artifact fails closed rather than causing
/// a panic or partially replacing a caller's world.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("replay JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("snapshot error: {0}")]
    Snapshot(#[from] SnapshotError),
    #[error("not a stellar replay log (format: {found:?})")]
    WrongFormat { found: String },
    #[error("unsupported replay version {found} (supported: {supported})")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("invalid replay log: {0}")]
    InvalidLog(String),
    #[error("non-finite replay value at {path}")]
    NonFinite { path: String },
    #[error("invalid lowercase SHA-256 hex digest {digest:?}")]
    InvalidHash { digest: String },
    #[error("snapshot hash mismatch: expected {expected}, actual {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("replay environment mismatch: {0}")]
    EnvironmentMismatch(String),
    #[error("replay content digest mismatch: expected {expected}, actual {actual}")]
    ContentMismatch { expected: String, actual: String },
    #[error("replay step mismatch at record {index}: expected {expected}, found {actual}")]
    StepMismatch {
        index: usize,
        expected: u64,
        actual: u64,
    },
    #[error("unknown body {body_id} in replay record {step}")]
    UnknownBody { body_id: u64, step: u64 },
    #[error("duplicate body {body_id} in replay record {step}")]
    DuplicateBody { body_id: u64, step: u64 },
    #[error("unsupported replay advance configuration at step {step}")]
    UnsupportedAdvance { step: u64 },
    #[error("unsupported replay command at record {step}, command {index}")]
    UnsupportedCommand { step: u64, index: usize },
    #[error("canonical state error at {path}: {message}")]
    Canonical { path: String, message: String },
}

fn invalid_log(message: impl Into<String>) -> ReplayError {
    ReplayError::InvalidLog(message.into())
}

/// Binary/target/compiler/profile identity that must match before replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayEnvironment {
    pub git_sha: String,
    pub rustc: String,
    pub target: String,
    pub profile: String,
}

/// Reference to the complete initial authoritative snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitialReplay {
    pub snapshot_file: String,
    pub state_sha256: String,
}

/// Fixed-step configuration. `advance` is optional for the contact-free
/// `PhysicsWorld::step` path; non-empty contact/filter payloads are retained
/// in the log but rejected by the contact-free driver.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReplayAdvance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Value>,
}

impl ReplayAdvance {
    fn is_empty(&self) -> bool {
        self.contact.is_none() && self.filter.is_none()
    }
}

/// One explicit substep in a replay bundle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayStep {
    pub dt: f64,
    pub substeps: u64,
    pub config: StepConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance: Option<ReplayAdvance>,
}

/// Resolved f64 acceleration for one body, in the JSON array form used by
/// the replay format (`[x, y, z]`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExternalAccel {
    pub body_id: BodyId,
    pub value: [f64; 3],
}

/// One absolute substep record. Commands are kept as JSON values so the log
/// can be inspected without teaching this module about game-specific command
/// types. The contact-free driver rejects every command; a full runner must
/// validate and execute them through engine operations.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayRecord {
    pub step: u64,
    #[serde(default)]
    pub external_accel: Vec<ExternalAccel>,
    #[serde(default)]
    pub pre_step: Vec<Value>,
    #[serde(default)]
    pub post_step: Vec<Value>,
}

/// A checkpoint hash and, for the final/full golden snapshot, an optional
/// referenced artifact. Intermediate full snapshots are optional diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCheckpoint {
    pub step: u64,
    pub state_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_file: Option<String>,
}

/// Versioned replay input log. Paths are intentionally just data here; the
/// pure module does not perform filesystem access.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplayBundle {
    pub format: String,
    pub version: u32,
    pub run_id: String,
    pub environment: ReplayEnvironment,
    pub content_digest: String,
    pub initial: InitialReplay,
    pub step: ReplayStep,
    pub records: Vec<ReplayRecord>,
    pub checkpoints: Vec<ReplayCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_trace_file: Option<String>,
}

impl ReplayBundle {
    /// Parse and structurally validate a log without assuming that its first
    /// record is step zero. Use [`ReplayBundle::validate_at`] with the initial
    /// snapshot's `step_count` for a non-zero initial state.
    pub fn from_json(text: &str) -> Result<Self, ReplayError> {
        let value: Value = serde_json::from_str(text)?;
        check_replay_format(&value)?;
        let found = value
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid_log("missing or non-integer replay version"))?;
        if found > u32::MAX as u64 {
            return Err(invalid_log("replay version does not fit u32"));
        }
        let found = found as u32;
        if found != REPLAY_VERSION {
            return Err(ReplayError::UnsupportedVersion {
                found,
                supported: REPLAY_VERSION,
            });
        }
        let bundle: Self = serde_json::from_value(value)?;
        bundle.validate_shape()?;
        Ok(bundle)
    }

    /// Serialise a structurally valid log using the workspace's
    /// `serde_json/float_roundtrip` codec.
    pub fn to_json(&self) -> Result<String, ReplayError> {
        self.validate_shape()?;
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Validate a log whose initial snapshot is at substep zero.
    pub fn validate(&self) -> Result<(), ReplayError> {
        self.validate_at(0)
    }

    /// Validate record/checkpoint boundaries relative to `initial_step`.
    pub fn validate_at(&self, initial_step: u64) -> Result<(), ReplayError> {
        self.validate_shape()?;
        if let Some(first) = self.records.first()
            && first.step != initial_step
        {
            return Err(ReplayError::StepMismatch {
                index: 0,
                expected: initial_step,
                actual: first.step,
            });
        }
        let final_step = self
            .records
            .last()
            .map(|record| {
                record
                    .step
                    .checked_add(1)
                    .ok_or_else(|| invalid_log("last replay record step overflows u64"))
            })
            .transpose()?
            .unwrap_or(initial_step);
        for checkpoint in &self.checkpoints {
            if checkpoint.step < initial_step || checkpoint.step > final_step {
                return Err(invalid_log(format!(
                    "checkpoint step {} is outside [{initial_step}, {final_step}]",
                    checkpoint.step
                )));
            }
        }
        if self
            .checkpoints
            .last()
            .is_none_or(|checkpoint| checkpoint.step != final_step)
        {
            return Err(invalid_log(format!(
                "final checkpoint must be at step {final_step}"
            )));
        }
        Ok(())
    }

    /// Refuse to replay under a different binary/target/profile identity.
    pub fn validate_environment(&self, expected: &ReplayEnvironment) -> Result<(), ReplayError> {
        if &self.environment != expected {
            return Err(ReplayError::EnvironmentMismatch(format!(
                "expected {expected:?}, found {:?}",
                self.environment
            )));
        }
        Ok(())
    }

    /// Refuse to replay different physics rules/content.
    pub fn validate_content_digest(&self, expected: &str) -> Result<(), ReplayError> {
        if self.content_digest != expected {
            return Err(ReplayError::ContentMismatch {
                expected: expected.to_owned(),
                actual: self.content_digest.clone(),
            });
        }
        Ok(())
    }

    /// Validate all environment and content compatibility checks together.
    pub fn validate_compatibility(
        &self,
        environment: &ReplayEnvironment,
        content_digest: &str,
    ) -> Result<(), ReplayError> {
        self.validate_environment(environment)?;
        self.validate_content_digest(content_digest)
    }

    /// Execute only the contact-free production `PhysicsWorld::step` path.
    /// The input world is cloned, so an error never mutates the caller's
    /// live world. Checkpoint hashes are observed for a later comparison
    /// with golden snapshots; this function does not silently update them.
    pub fn execute_contact_free(&self, initial: &Snapshot) -> Result<ReplayExecution, ReplayError> {
        self.validate_at(initial.step_count())?;
        verify_snapshot_hash(initial, &self.initial.state_sha256)?;
        if !step_config_bitwise_eq(&self.step.config, &initial.engine.step_config) {
            return Err(invalid_log(
                "step.config does not bitwise match the initial snapshot",
            ));
        }
        if self
            .step
            .advance
            .as_ref()
            .is_some_and(|advance| !advance.is_empty())
        {
            return Err(ReplayError::UnsupportedAdvance {
                step: initial.step_count(),
            });
        }

        let mut world = initial.engine.world.clone();
        validate_world_finite(&world)?;
        let mut observed = Vec::new();
        let mut next_checkpoint = 0usize;
        while next_checkpoint < self.checkpoints.len()
            && self.checkpoints[next_checkpoint].step == world.step_count
        {
            observed.push(self.observe_checkpoint(&world, initial)?);
            next_checkpoint += 1;
        }

        for (index, record) in self.records.iter().enumerate() {
            if record.step != world.step_count {
                return Err(ReplayError::StepMismatch {
                    index,
                    expected: world.step_count,
                    actual: record.step,
                });
            }
            step_record_contact_free(&mut world, self.step.dt, &self.step.config, record)?;
            validate_world_finite(&world)?;
            while next_checkpoint < self.checkpoints.len()
                && self.checkpoints[next_checkpoint].step == world.step_count
            {
                observed.push(self.observe_checkpoint(&world, initial)?);
                next_checkpoint += 1;
            }
        }
        if next_checkpoint != self.checkpoints.len() {
            return Err(invalid_log("not all checkpoints lie on record boundaries"));
        }
        Ok(ReplayExecution {
            world,
            checkpoints: observed,
        })
    }

    fn observe_checkpoint(
        &self,
        world: &PhysicsWorld,
        initial: &Snapshot,
    ) -> Result<ObservedCheckpoint, ReplayError> {
        let mut snapshot = Snapshot::snapshot_world(world, &self.step.config, &initial.sim(), &[])?;
        // Game sections are authoritative and are not advanced by the
        // contact-free engine step. Preserve their exact envelopes.
        snapshot.sections = initial.sections.clone();
        Ok(ObservedCheckpoint {
            step: world.step_count,
            state_sha256: snapshot_sha256(&snapshot)?,
        })
    }

    fn validate_shape(&self) -> Result<(), ReplayError> {
        if self.format != REPLAY_FORMAT {
            return Err(ReplayError::WrongFormat {
                found: self.format.clone(),
            });
        }
        if self.version != REPLAY_VERSION {
            return Err(ReplayError::UnsupportedVersion {
                found: self.version,
                supported: REPLAY_VERSION,
            });
        }
        if self.run_id.is_empty() {
            return Err(invalid_log("run_id must not be empty"));
        }
        if self.initial.snapshot_file.is_empty() {
            return Err(invalid_log("initial.snapshot_file must not be empty"));
        }
        validate_digest(&self.initial.state_sha256)?;
        validate_digest(&self.content_digest)?;
        if let Some(trace) = &self.event_trace_file
            && trace.is_empty()
        {
            return Err(invalid_log("event_trace_file must not be empty"));
        }
        if !self.step.dt.is_finite() || self.step.dt <= 0.0 {
            return Err(ReplayError::NonFinite {
                path: "step.dt".to_owned(),
            });
        }
        if !self.step.config.softening.is_finite() {
            return Err(ReplayError::NonFinite {
                path: "step.config.softening".to_owned(),
            });
        }
        let record_count = u64::try_from(self.records.len())
            .map_err(|_| invalid_log("too many replay records for u64"))?;
        if self.step.substeps != record_count {
            return Err(invalid_log(format!(
                "step.substeps is {}, but there are {} records",
                self.step.substeps,
                self.records.len()
            )));
        }
        if let Some(advance) = &self.step.advance {
            for (name, value) in [("contact", &advance.contact), ("filter", &advance.filter)] {
                if let Some(value) = value
                    && !value.is_object()
                {
                    return Err(invalid_log(format!(
                        "step.advance.{name} must be an object"
                    )));
                }
            }
        }

        let mut previous_record: Option<u64> = None;
        for (index, record) in self.records.iter().enumerate() {
            if let Some(previous) = previous_record {
                let expected = previous
                    .checked_add(1)
                    .ok_or_else(|| invalid_log("replay record step overflows u64"))?;
                if record.step != expected {
                    return Err(ReplayError::StepMismatch {
                        index,
                        expected,
                        actual: record.step,
                    });
                }
            }
            previous_record = Some(record.step);
            validate_record(record)?;
        }

        if self.checkpoints.is_empty() {
            return Err(invalid_log("at least one checkpoint is required"));
        }
        let mut previous_checkpoint: Option<u64> = None;
        for (index, checkpoint) in self.checkpoints.iter().enumerate() {
            validate_digest(&checkpoint.state_sha256)?;
            if let Some(file) = &checkpoint.snapshot_file
                && file.is_empty()
            {
                return Err(invalid_log(format!(
                    "checkpoint {index} snapshot_file must not be empty"
                )));
            }
            if let Some(previous) = previous_checkpoint
                && checkpoint.step <= previous
            {
                return Err(invalid_log(format!(
                    "checkpoint steps must be strictly increasing at index {index}"
                )));
            }
            previous_checkpoint = Some(checkpoint.step);
        }
        if self
            .checkpoints
            .last()
            .is_none_or(|checkpoint| checkpoint.snapshot_file.is_none())
        {
            return Err(invalid_log(
                "the final checkpoint must reference a full golden snapshot",
            ));
        }
        if let Some(last) = self.records.last() {
            let final_step = last
                .step
                .checked_add(1)
                .ok_or_else(|| invalid_log("last replay record step overflows u64"))?;
            if self
                .checkpoints
                .last()
                .is_some_and(|checkpoint| checkpoint.step != final_step)
            {
                return Err(invalid_log(format!(
                    "final checkpoint must be at step {final_step}"
                )));
            }
        }
        Ok(())
    }
}

fn check_replay_format(value: &Value) -> Result<(), ReplayError> {
    let found = value
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("<missing>")
        .to_owned();
    if found == REPLAY_FORMAT {
        Ok(())
    } else {
        Err(ReplayError::WrongFormat { found })
    }
}

fn validate_digest(digest: &str) -> Result<(), ReplayError> {
    if digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(ReplayError::InvalidHash {
            digest: digest.to_owned(),
        })
    }
}

fn validate_record(record: &ReplayRecord) -> Result<(), ReplayError> {
    let mut seen = BTreeSet::new();
    for acceleration in &record.external_accel {
        for (axis, value) in acceleration.value.iter().enumerate() {
            if !value.is_finite() {
                return Err(ReplayError::NonFinite {
                    path: format!(
                        "records[{}].external_accel[{}].value[{axis}]",
                        record.step, acceleration.body_id.0
                    ),
                });
            }
        }
        if !seen.insert(acceleration.body_id) {
            return Err(ReplayError::DuplicateBody {
                body_id: acceleration.body_id.0,
                step: record.step,
            });
        }
    }
    validate_commands(&record.pre_step, record.step, "pre_step")?;
    validate_commands(&record.post_step, record.step, "post_step")
}

fn validate_commands(commands: &[Value], step: u64, when: &str) -> Result<(), ReplayError> {
    for (index, command) in commands.iter().enumerate() {
        let object = command.as_object().ok_or_else(|| {
            invalid_log(format!("record {step} {when}[{index}] must be an object"))
        })?;
        let operation = object
            .get("op")
            .or_else(|| object.get("command"))
            .and_then(Value::as_str)
            .filter(|operation| !operation.is_empty())
            .ok_or_else(|| {
                invalid_log(format!(
                    "record {step} {when}[{index}] needs a non-empty op or command"
                ))
            })?;
        // Unknown operations are rejected by the executing runner. Keeping
        // the payload opaque here permits game-specific commands without
        // accidentally executing an unknown operation in this module.
        let _ = operation;
    }
    Ok(())
}

/// The result of a pure contact-free replay. `world` is the final state and
/// `checkpoints` contains actual hashes in absolute-step order.
#[derive(Clone)]
pub struct ReplayExecution {
    pub world: PhysicsWorld,
    pub checkpoints: Vec<ObservedCheckpoint>,
}

/// Actual state hash observed at a replay checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedCheckpoint {
    pub step: u64,
    pub state_sha256: String,
}

/// Advance one record through the contact-free production stepping path.
/// All acceleration ids are checked before any body is changed. Unlisted
/// bodies receive exactly zero external acceleration.
pub fn step_record_contact_free(
    world: &mut PhysicsWorld,
    dt: f64,
    config: &StepConfig,
    record: &ReplayRecord,
) -> Result<(), ReplayError> {
    if !dt.is_finite() || dt <= 0.0 {
        return Err(ReplayError::NonFinite {
            path: "step.dt".to_owned(),
        });
    }
    if !config.softening.is_finite() {
        return Err(ReplayError::NonFinite {
            path: "step.config.softening".to_owned(),
        });
    }
    if record.step != world.step_count {
        return Err(invalid_log(format!(
            "record step {} does not match world step {}",
            record.step, world.step_count
        )));
    }
    validate_record(record)?;
    if !record.pre_step.is_empty() {
        return Err(ReplayError::UnsupportedCommand {
            step: record.step,
            index: 0,
        });
    }
    if !record.post_step.is_empty() {
        return Err(ReplayError::UnsupportedCommand {
            step: record.step,
            index: 0,
        });
    }
    // Validate the complete id set before clearing or assigning acceleration.
    for acceleration in &record.external_accel {
        if world.get(acceleration.body_id).is_none() {
            return Err(ReplayError::UnknownBody {
                body_id: acceleration.body_id.0,
                step: record.step,
            });
        }
    }
    for body in &mut world.bodies {
        body.external_accel = Vec3d::ZERO;
    }
    for acceleration in &record.external_accel {
        let body = world
            .get_mut(acceleration.body_id)
            .ok_or(ReplayError::UnknownBody {
                body_id: acceleration.body_id.0,
                step: record.step,
            })?;
        body.external_accel = Vec3d::new(
            acceleration.value[0],
            acceleration.value[1],
            acceleration.value[2],
        );
    }
    world.step(dt, config);
    validate_world_finite(world)
}

fn step_config_bitwise_eq(a: &StepConfig, b: &StepConfig) -> bool {
    a.integrator == b.integrator && a.softening.to_bits() == b.softening.to_bits() && a.pn == b.pn
}

fn validate_world_finite(world: &PhysicsWorld) -> Result<(), ReplayError> {
    for (index, body) in world.bodies.iter().enumerate() {
        for (name, value) in [
            ("mass", body.mass),
            ("radius", body.radius),
            ("position.x", body.position.x),
            ("position.y", body.position.y),
            ("position.z", body.position.z),
            ("velocity.x", body.velocity.x),
            ("velocity.y", body.velocity.y),
            ("velocity.z", body.velocity.z),
            ("external_accel.x", body.external_accel.x),
            ("external_accel.y", body.external_accel.y),
            ("external_accel.z", body.external_accel.z),
        ] {
            check_finite(value, format!("world.bodies[{index}].{name}"))?;
        }
    }
    check_finite(world.sim_time_s, "world.sim_time_s".to_owned())?;

    for ((a, b), record) in &world.contact_state.active {
        let prefix = format!("world.contact_state.active[{};{}]", a.0, b.0);
        check_vec3_finite(record.last_normal, &format!("{prefix}.last_normal"))?;
        check_finite(
            record.last_normal_speed,
            format!("{prefix}.last_normal_speed"),
        )?;
        check_finite(record.last_sim_time_s, format!("{prefix}.last_sim_time_s"))?;
    }
    for ((carrier, port), value) in &world.attachments.ports {
        let prefix = format!("world.attachments.ports[{};{}]", carrier.0, port.0);
        check_vec3_finite(value.offset, &format!("{prefix}.offset"))?;
        check_quat_finite(value.frame, &format!("{prefix}.frame"))?;
        check_vec3_finite(
            value.angular_velocity,
            &format!("{prefix}.angular_velocity"),
        )?;
    }
    for (child, value) in &world.attachments.attachments {
        let prefix = format!("world.attachments.attachments[{}]", child.0);
        check_vec3_finite(
            value.port_local_offset,
            &format!("{prefix}.port_local_offset"),
        )?;
        check_quat_finite(
            value.port_local_frame,
            &format!("{prefix}.port_local_frame"),
        )?;
        check_finite(value.attached_at_s, format!("{prefix}.attached_at_s"))?;
    }
    for ((approach, carrier, port), record) in &world.attachments.dwell.records {
        check_finite(
            record.dwell_s,
            format!(
                "world.attachments.dwell.records[{};{};{}]",
                approach.0, carrier.0, port.0
            ),
        )?;
    }
    for (id, attitude) in &world.attitudes {
        let prefix = format!("world.attitudes[{}]", id.0);
        check_quat_finite(attitude.orientation, &format!("{prefix}.orientation"))?;
        check_vec3_finite(
            attitude.angular_velocity,
            &format!("{prefix}.angular_velocity"),
        )?;
    }
    Ok(())
}

fn validate_snapshot_finite(snapshot: &Snapshot) -> Result<(), ReplayError> {
    validate_world_finite(&snapshot.engine.world)?;
    for (name, value) in [
        (
            "step_config.softening",
            snapshot.engine.step_config.softening,
        ),
        ("accumulator_s", snapshot.engine.accumulator_s),
        ("warp", snapshot.engine.warp),
    ] {
        check_finite(value, format!("engine.{name}"))?;
    }
    for (name, section) in &snapshot.sections {
        validate_json_finite(&section.data, &format!("sections.{name}"))?;
    }
    Ok(())
}

fn validate_json_finite(value: &Value, path: &str) -> Result<(), ReplayError> {
    match value {
        Value::Number(number) if number.is_f64() => {
            if number.as_f64().is_some_and(|value| !value.is_finite()) {
                return Err(ReplayError::NonFinite {
                    path: path.to_owned(),
                });
            }
        }
        Value::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                validate_json_finite(value, &format!("{path}[{index}]"))?;
            }
        }
        Value::Object(object) => {
            for (key, value) in object {
                validate_json_finite(value, &field_path(path, key))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_finite(value: f64, path: String) -> Result<(), ReplayError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(ReplayError::NonFinite { path })
    }
}

fn check_vec3_finite(value: Vec3d, path: &str) -> Result<(), ReplayError> {
    for (axis, component) in [('x', value.x), ('y', value.y), ('z', value.z)] {
        check_finite(component, format!("{path}.{axis}"))?;
    }
    Ok(())
}

fn check_quat_finite(value: Quatd, path: &str) -> Result<(), ReplayError> {
    for (axis, component) in [
        ('x', value.x),
        ('y', value.y),
        ('z', value.z),
        ('w', value.w),
    ] {
        check_finite(component, format!("{path}.{axis}"))?;
    }
    Ok(())
}

/// Encode a JSON value using the versioned canonical byte format. This is
/// used for authoritative snapshot values and for small pure hash tests.
/// Objects are sorted by key; arrays (including ordered bodies) are not.
pub fn canonical_bytes(value: &Value) -> Result<Vec<u8>, ReplayError> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"stellar-canonical-state\0");
    bytes.extend_from_slice(&CANONICAL_VERSION.to_le_bytes());
    encode_value(value, "", &mut bytes)?;
    Ok(bytes)
}

const TAG_NULL: u8 = 0;
const TAG_BOOL: u8 = 1;
const TAG_U64: u8 = 2;
const TAG_I64: u8 = 3;
const TAG_F64: u8 = 4;
const TAG_STRING: u8 = 5;
const TAG_ARRAY: u8 = 6;
const TAG_OBJECT: u8 = 7;

fn encode_value(value: &Value, path: &str, bytes: &mut Vec<u8>) -> Result<(), ReplayError> {
    match value {
        Value::Null => bytes.push(TAG_NULL),
        Value::Bool(value) => {
            bytes.push(TAG_BOOL);
            bytes.push(u8::from(*value));
        }
        Value::Number(number) => encode_number(number, path, bytes)?,
        Value::String(value) => {
            bytes.push(TAG_STRING);
            encode_string(value, bytes);
        }
        Value::Array(values) => {
            bytes.push(TAG_ARRAY);
            push_len(bytes, values.len());
            for (index, value) in values.iter().enumerate() {
                encode_value(value, &format!("{path}[{index}]"), bytes)?;
            }
        }
        Value::Object(object) => {
            bytes.push(TAG_OBJECT);
            push_len(bytes, object.len());
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            for (key, value) in entries {
                encode_string(key, bytes);
                encode_value(value, &field_path(path, key), bytes)?;
            }
        }
    }
    Ok(())
}

fn encode_number(
    number: &serde_json::Number,
    path: &str,
    bytes: &mut Vec<u8>,
) -> Result<(), ReplayError> {
    if number.is_f64() {
        let value = number.as_f64().ok_or_else(|| ReplayError::Canonical {
            path: path.to_owned(),
            message: "float number has no f64 value".to_owned(),
        })?;
        if !value.is_finite() {
            return Err(ReplayError::NonFinite {
                path: path.to_owned(),
            });
        }
        bytes.push(TAG_F64);
        bytes.extend_from_slice(&value.to_bits().to_le_bytes());
    } else if let Some(value) = number.as_u64() {
        bytes.push(TAG_U64);
        bytes.extend_from_slice(&value.to_le_bytes());
    } else if let Some(value) = number.as_i64() {
        bytes.push(TAG_I64);
        bytes.extend_from_slice(&value.to_le_bytes());
    } else {
        return Err(ReplayError::Canonical {
            path: path.to_owned(),
            message: "unsupported JSON number representation".to_owned(),
        });
    }
    Ok(())
}

fn encode_string(value: &str, bytes: &mut Vec<u8>) {
    push_len(bytes, value.len());
    bytes.extend_from_slice(value.as_bytes());
}

fn push_len(bytes: &mut Vec<u8>, len: usize) {
    // Supported Stellar targets have usize <= u64. The explicit cast keeps
    // the encoding fixed-width without a platform-dependent varint.
    bytes.extend_from_slice(&(len as u64).to_le_bytes());
}

fn field_path(path: &str, key: &str) -> String {
    if key
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    } else {
        let key = serde_json::to_string(key).unwrap_or_else(|_| "<key>".to_owned());
        format!("{path}[{key}]")
    }
}

/// Convert a typed snapshot through its real JSON codec, then canonicalize
/// that authoritative value. All typed physics floats, including nested
/// contact/attachment/attitude state, are checked before JSON can turn a
/// non-finite value into `null`.
pub fn snapshot_value(snapshot: &Snapshot) -> Result<Value, ReplayError> {
    validate_snapshot_finite(snapshot)?;
    let text = snapshot.to_json()?;
    Ok(serde_json::from_str(&text)?)
}

/// Canonical bytes for a complete authoritative snapshot.
pub fn canonical_snapshot_bytes(snapshot: &Snapshot) -> Result<Vec<u8>, ReplayError> {
    canonical_bytes(&snapshot_value(snapshot)?)
}

/// SHA-256 of canonical bytes, encoded as 64 lowercase hexadecimal digits.
pub fn canonical_sha256(value: &Value) -> Result<String, ReplayError> {
    Ok(sha256_hex(&canonical_bytes(value)?))
}

/// SHA-256 of a complete canonical snapshot.
pub fn snapshot_sha256(snapshot: &Snapshot) -> Result<String, ReplayError> {
    Ok(sha256_hex(&canonical_snapshot_bytes(snapshot)?))
}

/// Verify an initial/golden snapshot hash without modifying the snapshot.
pub fn verify_snapshot_hash(snapshot: &Snapshot, expected: &str) -> Result<String, ReplayError> {
    validate_digest(expected)?;
    let actual = snapshot_sha256(snapshot)?;
    if actual != expected {
        return Err(ReplayError::HashMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

/// One deterministic, machine-readable field difference. Float differences
/// include the original IEEE bits; `body_id` and `field` are populated for
/// differences below an ordered `bodies` array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDifference {
    pub path: String,
    pub expected: String,
    pub actual: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bits: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_bits: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// Checkpoint failure report suitable for JSON serialization and CI upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DivergenceReport {
    pub run_id: String,
    pub environment: ReplayEnvironment,
    pub checkpoint: u64,
    pub expected_hash: String,
    pub actual_hash: String,
    pub first_difference: FieldDifference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_artifact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_artifact: Option<String>,
}

/// Find the first difference in deterministic traversal order. Object keys
/// are visited in sorted order and arrays in index order. Floating-point
/// numbers are compared by bits, never by approximate equality.
pub fn first_divergence(expected: &Value, actual: &Value) -> Option<FieldDifference> {
    difference_at(Some(expected), Some(actual), "", None)
}

fn difference_at(
    expected: Option<&Value>,
    actual: Option<&Value>,
    path: &str,
    body_id: Option<u64>,
) -> Option<FieldDifference> {
    match (expected, actual) {
        (Some(Value::Null), Some(Value::Null)) => None,
        (Some(Value::Bool(a)), Some(Value::Bool(b))) if a == b => None,
        (Some(Value::Number(a)), Some(Value::Number(b))) if numbers_bitwise_eq(a, b) => None,
        (Some(Value::String(a)), Some(Value::String(b))) if a == b => None,
        (Some(Value::Array(a)), Some(Value::Array(b))) => {
            for index in 0..a.len().max(b.len()) {
                let expected_item = a.get(index);
                let actual_item = b.get(index);
                let next_body = if is_body_array(path) {
                    body_id_from(expected_item).or_else(|| body_id_from(actual_item))
                } else {
                    body_id
                };
                if let Some(difference) = difference_at(
                    expected_item,
                    actual_item,
                    &array_element_path(path, index),
                    next_body,
                ) {
                    return Some(difference);
                }
            }
            None
        }
        (Some(Value::Object(a)), Some(Value::Object(b))) => {
            let mut keys = BTreeSet::new();
            keys.extend(a.keys().map(String::as_str));
            keys.extend(b.keys().map(String::as_str));
            for key in keys {
                if let Some(difference) =
                    difference_at(a.get(key), b.get(key), &field_path(path, key), body_id)
                {
                    return Some(difference);
                }
            }
            None
        }
        _ => Some(make_difference(path, expected, actual, body_id)),
    }
}

fn numbers_bitwise_eq(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    match (a.is_f64(), b.is_f64()) {
        (true, true) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => a.to_bits() == b.to_bits(),
            _ => false,
        },
        (false, false) => a == b,
        _ => false,
    }
}

fn array_element_path(path: &str, index: usize) -> String {
    let field = path.rsplit('.').next().unwrap_or(path);
    let axis = match (index, field) {
        (
            0,
            "position" | "velocity" | "external_accel" | "angular_velocity" | "offset" | "normal"
            | "point" | "axis" | "frame" | "orientation" | "port_local_offset" | "port_local_frame",
        ) => Some("x"),
        (
            1,
            "position" | "velocity" | "external_accel" | "angular_velocity" | "offset" | "normal"
            | "point" | "axis" | "frame" | "orientation" | "port_local_offset" | "port_local_frame",
        ) => Some("y"),
        (
            2,
            "position" | "velocity" | "external_accel" | "angular_velocity" | "offset" | "normal"
            | "point" | "axis" | "frame" | "orientation" | "port_local_offset" | "port_local_frame",
        ) => Some("z"),
        (3, "frame" | "orientation" | "port_local_frame") => Some("w"),
        _ => None,
    };
    if let Some(axis) = axis {
        format!("{path}.{axis}")
    } else {
        format!("{path}[{index}]")
    }
}

fn is_body_array(path: &str) -> bool {
    path == "bodies" || path.ends_with(".bodies")
}

fn body_id_from(value: Option<&Value>) -> Option<u64> {
    value?.get("id")?.as_u64()
}

fn make_difference(
    path: &str,
    expected: Option<&Value>,
    actual: Option<&Value>,
    body_id: Option<u64>,
) -> FieldDifference {
    FieldDifference {
        path: path.to_owned(),
        expected: render_value(expected),
        actual: render_value(actual),
        expected_bits: float_bits(expected),
        actual_bits: float_bits(actual),
        body_id,
        field: body_id.and_then(|_| body_field(path)),
    }
}

fn render_value(value: Option<&Value>) -> String {
    value.map_or_else(
        || "<missing>".to_owned(),
        |value| serde_json::to_string(value).unwrap_or_else(|_| "<unprintable>".to_owned()),
    )
}

fn float_bits(value: Option<&Value>) -> Option<u64> {
    let Value::Number(number) = value? else {
        return None;
    };
    if !number.is_f64() {
        return None;
    }
    let value = number.as_f64()?;
    value.is_finite().then(|| value.to_bits())
}

fn body_field(path: &str) -> Option<String> {
    let start = if let Some(index) = path.rfind(".bodies[") {
        index + 1
    } else if path.starts_with("bodies[") {
        0
    } else {
        return None;
    };
    let after = &path[start + "bodies[".len()..];
    let close = after.find(']')?;
    let field = after[close + 1..].strip_prefix('.')?;
    (!field.is_empty()).then(|| field.to_owned())
}

/// Compare two authoritative snapshot values and return a report only when
/// they differ. Step count is checked first; then canonical bytes/hash and
/// the deterministic field traversal are compared.
#[allow(clippy::too_many_arguments)]
pub fn compare_snapshot_values(
    expected: &Value,
    actual: &Value,
    run_id: &str,
    environment: &ReplayEnvironment,
    checkpoint: u64,
    expected_artifact: Option<&str>,
    actual_artifact: Option<&str>,
) -> Result<Option<DivergenceReport>, ReplayError> {
    let expected_bytes = canonical_bytes(expected)?;
    let actual_bytes = canonical_bytes(actual)?;
    let expected_hash = sha256_hex(&expected_bytes);
    let actual_hash = sha256_hex(&actual_bytes);
    let expected_step = snapshot_step(expected)?;
    let actual_step = snapshot_step(actual)?;

    let difference = if expected_step != actual_step {
        Some(integer_difference(
            "engine.world.step_count",
            expected_step,
            actual_step,
        ))
    } else if expected_bytes != actual_bytes || expected_hash != actual_hash {
        first_divergence(expected, actual).or_else(|| {
            Some(FieldDifference {
                path: "<canonical>".to_owned(),
                expected: expected_hash.clone(),
                actual: actual_hash.clone(),
                expected_bits: None,
                actual_bits: None,
                body_id: None,
                field: None,
            })
        })
    } else {
        None
    };

    Ok(difference.map(|first_difference| DivergenceReport {
        run_id: run_id.to_owned(),
        environment: environment.clone(),
        checkpoint,
        expected_hash,
        actual_hash,
        first_difference,
        expected_artifact: expected_artifact.map(str::to_owned),
        actual_artifact: actual_artifact.map(str::to_owned),
    }))
}

/// Typed-snapshot convenience wrapper around
/// [`compare_snapshot_values`].
#[allow(clippy::too_many_arguments)]
pub fn compare_snapshots(
    expected: &Snapshot,
    actual: &Snapshot,
    run_id: &str,
    environment: &ReplayEnvironment,
    checkpoint: u64,
    expected_artifact: Option<&str>,
    actual_artifact: Option<&str>,
) -> Result<Option<DivergenceReport>, ReplayError> {
    compare_snapshot_values(
        &snapshot_value(expected)?,
        &snapshot_value(actual)?,
        run_id,
        environment,
        checkpoint,
        expected_artifact,
        actual_artifact,
    )
}

/// Bitwise equality for complete authoritative snapshots. Hash equality is
/// also checked, so a hash implementation cannot turn unequal bytes into a
/// false positive.
pub fn snapshots_bitwise_equal(a: &Snapshot, b: &Snapshot) -> Result<bool, ReplayError> {
    let a = snapshot_value(a)?;
    let b = snapshot_value(b)?;
    Ok(canonical_bytes(&a)? == canonical_bytes(&b)? && first_divergence(&a, &b).is_none())
}

fn snapshot_step(value: &Value) -> Result<u64, ReplayError> {
    value
        .get("engine")
        .and_then(|engine| engine.get("world"))
        .and_then(|world| world.get("step_count"))
        .and_then(Value::as_u64)
        .ok_or_else(|| ReplayError::Canonical {
            path: "engine.world.step_count".to_owned(),
            message: "missing or non-integer step_count".to_owned(),
        })
}

fn integer_difference(path: &str, expected: u64, actual: u64) -> FieldDifference {
    FieldDifference {
        path: path.to_owned(),
        expected: expected.to_string(),
        actual: actual.to_string(),
        expected_bits: None,
        actual_bits: None,
        body_id: None,
        field: None,
    }
}

/// SHA-256 implemented locally to keep the oracle pure Rust and avoid a new
/// crate dependency. This is the standard FIPS 180-4 compression function.
pub fn sha256_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256(data);
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const INITIAL: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut state = INITIAL;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, rest) = padded.as_chunks::<64>();
    debug_assert!(
        rest.is_empty(),
        "padded SHA-256 input must be block aligned"
    );
    for block in blocks {
        let mut words = [0u32; 64];
        for (index, word) in block.as_chunks::<4>().0.iter().enumerate().take(16) {
            words[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut digest = [0u8; 32];
    for (chunk, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{Body, BodyAttitude, Kind, Quatd};
    use crate::snapshot::SimState;
    use serde_json::{Map, json};

    fn environment() -> ReplayEnvironment {
        ReplayEnvironment {
            git_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            rustc: "rustc-test".to_owned(),
            target: "x86_64-unknown-linux-gnu".to_owned(),
            profile: "release".to_owned(),
        }
    }

    fn config() -> StepConfig {
        StepConfig {
            integrator: crate::physics::Integrator::Yoshida4,
            softening: 1.0,
            pn: false,
        }
    }

    fn small_world() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        let mut star = Body::new(BodyId(0), "star", Kind::Star, 2.0e30, 1.0e7);
        star.position = Vec3d::ZERO;
        world.add(star);
        let mut ship = Body::new(BodyId(0), "ship", Kind::Ship, 1.0, 10.0);
        ship.position = Vec3d::new(1.0e9, 0.0, 0.0);
        ship.velocity = Vec3d::new(0.0, 1.0e3, 0.0);
        world.add(ship);
        world
    }

    fn snapshot(world: &PhysicsWorld) -> Snapshot {
        Snapshot::snapshot_world(world, &config(), &SimState::default(), &[])
            .expect("valid test snapshot")
    }

    fn record(step: u64, body_id: u64, value: [f64; 3]) -> ReplayRecord {
        ReplayRecord {
            step,
            external_accel: vec![ExternalAccel {
                body_id: BodyId(body_id),
                value,
            }],
            pre_step: Vec::new(),
            post_step: Vec::new(),
        }
    }

    fn bundle(initial: &Snapshot, records: Vec<ReplayRecord>) -> ReplayBundle {
        let final_step = initial.step_count() + records.len() as u64;
        ReplayBundle {
            format: REPLAY_FORMAT.to_owned(),
            version: REPLAY_VERSION,
            run_id: "test-replay".to_owned(),
            environment: environment(),
            content_digest: "0".repeat(64),
            initial: InitialReplay {
                snapshot_file: "initial.json".to_owned(),
                state_sha256: snapshot_sha256(initial).expect("initial hash"),
            },
            step: ReplayStep {
                dt: 0.25,
                substeps: records.len() as u64,
                config: config(),
                advance: None,
            },
            records,
            checkpoints: vec![ReplayCheckpoint {
                step: final_step,
                state_sha256: "0".repeat(64),
                snapshot_file: Some("golden.json".to_owned()),
            }],
            event_trace_file: None,
        }
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"The quick brown fox jumps over the lazy dog"),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592"
        );
    }

    #[test]
    fn canonical_hash_is_order_independent_and_bitwise() {
        let mut a = Map::new();
        a.insert("z".to_owned(), json!(1));
        a.insert("a".to_owned(), json!(-0.0));
        let mut b = Map::new();
        b.insert("a".to_owned(), json!(-0.0));
        b.insert("z".to_owned(), json!(1));
        let a = Value::Object(a);
        let b = Value::Object(b);
        assert_eq!(canonical_bytes(&a).unwrap(), canonical_bytes(&b).unwrap());

        let negative_zero = json!(-0.0f64);
        let positive_zero = json!(0.0f64);
        assert_ne!(
            canonical_sha256(&negative_zero).unwrap(),
            canonical_sha256(&positive_zero).unwrap()
        );
        let difference = first_divergence(&negative_zero, &positive_zero).unwrap();
        assert_eq!(difference.expected_bits, Some((-0.0f64).to_bits()));
        assert_eq!(difference.actual_bits, Some(0.0f64.to_bits()));
    }

    #[test]
    fn snapshot_hash_checks_signed_zero_and_nested_finiteness() {
        let mut world = small_world();
        world.bodies[0].position.x = -0.0;
        let negative = snapshot(&world);
        world.bodies[0].position.x = 0.0;
        let positive = snapshot(&world);
        assert_ne!(
            snapshot_sha256(&negative).unwrap(),
            snapshot_sha256(&positive).unwrap()
        );

        let id = world.bodies[0].id;
        world.set_attitude(
            id,
            BodyAttitude {
                orientation: Quatd::IDENTITY,
                angular_velocity: Vec3d::new(f64::NAN, 0.0, 0.0),
            },
        );
        let invalid = snapshot(&world);
        assert!(matches!(
            snapshot_sha256(&invalid),
            Err(ReplayError::NonFinite { .. })
        ));
    }

    #[test]
    fn log_validation_rejects_bad_versions_and_boundaries() {
        let initial = snapshot(&small_world());
        let log = bundle(&initial, vec![record(0, 2, [1.0, 0.0, 0.0])]);
        let text = log.to_json().unwrap();
        let decoded = ReplayBundle::from_json(&text).unwrap();
        decoded.validate().unwrap();

        let mut wrong_version = log.clone();
        wrong_version.version = 2;
        assert!(matches!(
            wrong_version.validate(),
            Err(ReplayError::UnsupportedVersion { .. })
        ));

        let mut duplicate = log.clone();
        duplicate.records.push(record(0, 2, [0.0; 3]));
        duplicate.step.substeps = 2;
        duplicate.checkpoints[0].step = 2;
        assert!(duplicate.validate().is_err());

        let mut non_finite = log;
        non_finite.records[0].external_accel[0].value[1] = f64::NAN;
        assert!(matches!(
            non_finite.validate(),
            Err(ReplayError::NonFinite { .. })
        ));
    }

    #[test]
    fn small_world_replay_and_first_divergence() {
        let initial_world = small_world();
        let initial = snapshot(&initial_world);
        let ship_id = initial_world.bodies[1].id.0;
        let log = bundle(
            &initial,
            vec![
                record(0, ship_id, [1.0, 0.0, 0.0]),
                record(1, ship_id, [1.0, 2.0, 0.0]),
                record(2, ship_id, [0.0; 3]),
            ],
        );
        let execution = log.execute_contact_free(&initial).unwrap();
        assert_eq!(execution.world.step_count, 3);
        assert_eq!(execution.checkpoints.len(), 1);

        let final_snapshot = snapshot(&execution.world);
        assert!(snapshots_bitwise_equal(&final_snapshot, &final_snapshot).unwrap());

        let mut expected = final_snapshot.clone();
        let body = &mut expected.engine.world.bodies[1];
        body.position.x = f64::from_bits(body.position.x.to_bits() ^ 1);
        let report = compare_snapshots(
            &expected,
            &final_snapshot,
            "test-replay",
            &environment(),
            3,
            Some("expected.json"),
            Some("actual.json"),
        )
        .unwrap()
        .expect("position bit flip must diverge");
        assert_eq!(report.checkpoint, 3);
        assert_eq!(report.first_difference.body_id, Some(ship_id));
        assert_eq!(report.first_difference.field.as_deref(), Some("position.x"));
        assert!(
            report
                .first_difference
                .path
                .contains("bodies[1].position.x")
        );
        assert!(report.first_difference.expected_bits.is_some());
        assert!(report.first_difference.actual_bits.is_some());
    }

    #[test]
    fn step_count_is_reported_before_other_fields() {
        let initial = snapshot(&small_world());
        let mut expected = initial.clone();
        expected.engine.world.step_count += 1;
        expected.engine.world.bodies[0].position.x = 1.0;
        let report = compare_snapshots(
            &expected,
            &initial,
            "test-replay",
            &environment(),
            1,
            None,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(report.first_difference.path, "engine.world.step_count");
    }
}
