//! Deterministic orbital-body scanning runtime.
//!
//! This module is deliberately Bevy-free. Physics adapters provide an
//! f64 [`GateSample`]; scanning only reads that sample and never mutates a
//! body or a physics world. Hidden [`ScanProfile`] values are derived from
//! integer substreams and are not serializable. Player knowledge is stored
//! in [`ScanRecord`] and [`ScanSession`] values instead.
//!
//! The module is not registered in `main.rs` yet. Its unit tests can be run
//! by including this file from a small test harness with the `stellar-engine`,
//! `serde`, and `serde_json` dependencies.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub use stellar_engine::physics::{BodyId, Kind, Vec3d};

/// Normalized fixed-point work equal to 100 percent of a stage.
pub const WORK_ONE: u64 = 1u64 << 32;
/// Version of the `sections.scanning` snapshot payload.
pub const SCANNING_SECTION_VERSION: u32 = 1;
/// Domain separator for the body substream.
pub const DOMAIN_BODY: u64 = 0x5343_414e_424f_4459; // "SCANBODY"
/// Domain separator for the scan-profile substream.
pub const DOMAIN_SCAN: u64 = 0x5343_414e_5052_4621; // "SCANPRF!"

const SPLITMIX_GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;
const PPM_ONE: u32 = 1_000_000;

/// Stable sensor content identifier.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct SensorId(pub u64);

/// Stable instrument identifier. Ship and handheld instruments are independent.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct InstrumentId(pub u64);

/// Acquisition stages, in their mandatory order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ScanStage {
    Detect,
    Survey,
    Detailed,
}

impl ScanStage {
    pub const ALL: [Self; 3] = [Self::Detect, Self::Survey, Self::Detailed];

    pub const fn index(self) -> usize {
        match self {
            Self::Detect => 0,
            Self::Survey => 1,
            Self::Detailed => 2,
        }
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Detect),
            1 => Some(Self::Survey),
            2 => Some(Self::Detailed),
            _ => None,
        }
    }

    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Detect => Some(Self::Survey),
            Self::Survey => Some(Self::Detailed),
            Self::Detailed => None,
        }
    }
}

/// The completed prefix of a target's acquisition record.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RecordPhase {
    Unknown,
    Detected,
    Surveyed,
    Complete,
}

/// Content loading/validation failure. These are errors, not silent clamps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentError(pub String);

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ContentError {}

/// Runtime operation failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    Content(ContentError),
    Profile(String),
    UnknownSensor(SensorId),
    InvalidPower(u8),
    NoIncompleteStage,
    StageNotCompleted(ScanStage),
    SessionActive(InstrumentId),
    StageAlreadyActive {
        instrument: InstrumentId,
        target: BodyId,
        stage: ScanStage,
    },
    UnknownInstrument(InstrumentId),
    InvalidSession(InstrumentId),
    TargetMismatch {
        expected: BodyId,
        actual: BodyId,
    },
    InvalidProgress(BodyId),
    ContentSpecMismatch,
    InvalidFixedStep(String),
    InvalidGateSample(String),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Content(error) => write!(f, "scan content error: {error}"),
            Self::Profile(error) => write!(f, "scan profile error: {error}"),
            Self::UnknownSensor(id) => write!(f, "unknown sensor profile {}", id.0),
            Self::InvalidPower(power) => write!(f, "power setting must be 1..=100, got {power}"),
            Self::NoIncompleteStage => f.write_str("target has no incomplete scan stage"),
            Self::StageNotCompleted(stage) => {
                write!(f, "cannot refresh incomplete {stage:?} stage")
            }
            Self::SessionActive(instrument) => {
                write!(
                    f,
                    "instrument {} already has an active session",
                    instrument.0
                )
            }
            Self::StageAlreadyActive {
                instrument,
                target,
                stage,
            } => write!(
                f,
                "instrument {} already has an active {stage:?} scan of body {}",
                instrument.0, target.0
            ),
            Self::UnknownInstrument(instrument) => {
                write!(f, "unknown instrument {}", instrument.0)
            }
            Self::InvalidSession(instrument) => {
                write!(f, "invalid session state for instrument {}", instrument.0)
            }
            Self::TargetMismatch { expected, actual } => write!(
                f,
                "gate sample target {} does not match session target {}",
                actual.0, expected.0
            ),
            Self::InvalidProgress(target) => {
                write!(f, "invalid partial progress for body {}", target.0)
            }
            Self::ContentSpecMismatch => f.write_str("scan content identity mismatch"),
            Self::InvalidFixedStep(error) => write!(f, "invalid fixed step: {error}"),
            Self::InvalidGateSample(error) => write!(f, "invalid gate sample: {error}"),
        }
    }
}

impl std::error::Error for ScanError {}

impl From<ContentError> for ScanError {
    fn from(error: ContentError) -> Self {
        Self::Content(error)
    }
}

/// Whether range is measured to the body centre or its near limb.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RangeMetric {
    Center,
    NearLimb,
}

/// The two supported deterministic falloff laws.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Falloff {
    /// Active radar/lidar: inverse fourth power.
    Active,
    /// Passive optical/IR: inverse square.
    Passive,
}

/// Motion gate for orbital and stationary-platform scans.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum MotionGate {
    Orbital { max_angular_rate_rad_s: f64 },
    Stationary { max_platform_speed_m_s: f64 },
}

impl MotionGate {
    fn validate(self) -> Result<(), ContentError> {
        match self {
            Self::Orbital {
                max_angular_rate_rad_s,
            } if max_angular_rate_rad_s.is_finite() && max_angular_rate_rad_s > 0.0 => Ok(()),
            Self::Stationary {
                max_platform_speed_m_s,
            } if max_platform_speed_m_s.is_finite() && max_platform_speed_m_s >= 0.0 => Ok(()),
            Self::Orbital { .. } => Err(ContentError(
                "orbital angular-rate limit must be finite and positive".into(),
            )),
            Self::Stationary { .. } => Err(ContentError(
                "stationary platform-speed limit must be finite and non-negative".into(),
            )),
        }
    }
}

/// Sensor settings for one acquisition stage.
#[derive(Clone, Debug, PartialEq)]
pub struct StageSensorProfile {
    pub stage: ScanStage,
    pub gate_range_m: f64,
    pub reference_range_m: f64,
    pub range_metric: RangeMetric,
    pub falloff: Falloff,
    pub cone_half_angle_rad: f64,
    pub dwell_nominal_s: f64,
    pub nominal_power_draw: f64,
    pub motion: MotionGate,
}

impl StageSensorProfile {
    /// Construct a centre-range, omnidirectional stage profile.
    pub fn new(
        stage: ScanStage,
        gate_range_m: f64,
        reference_range_m: f64,
        dwell_nominal_s: f64,
        nominal_power_draw: f64,
        falloff: Falloff,
        motion: MotionGate,
    ) -> Self {
        Self {
            stage,
            gate_range_m,
            reference_range_m,
            range_metric: RangeMetric::Center,
            falloff,
            cone_half_angle_rad: std::f64::consts::PI,
            dwell_nominal_s,
            nominal_power_draw,
            motion,
        }
    }

    fn validate(&self) -> Result<(), ContentError> {
        if !self.gate_range_m.is_finite() || self.gate_range_m <= 0.0 {
            return Err(ContentError(
                "gate range must be finite and positive".into(),
            ));
        }
        if !self.reference_range_m.is_finite() || self.reference_range_m <= 0.0 {
            return Err(ContentError(
                "reference range must be finite and positive".into(),
            ));
        }
        // Equality would remove the range/power/dwell trade-off entirely.
        if self.reference_range_m >= self.gate_range_m {
            return Err(ContentError(
                "reference range must be strictly smaller than gate range".into(),
            ));
        }
        if !self.cone_half_angle_rad.is_finite()
            || self.cone_half_angle_rad <= 0.0
            || self.cone_half_angle_rad > std::f64::consts::PI
        {
            return Err(ContentError("cone half angle must be in (0, pi]".into()));
        }
        if !self.dwell_nominal_s.is_finite() || self.dwell_nominal_s <= 0.0 {
            return Err(ContentError(
                "nominal dwell must be finite and positive".into(),
            ));
        }
        if !self.nominal_power_draw.is_finite() || self.nominal_power_draw <= 0.0 {
            return Err(ContentError(
                "nominal power draw must be finite and positive".into(),
            ));
        }
        self.motion.validate()
    }
}

/// All stage settings belonging to one sensor.
#[derive(Clone, Debug, PartialEq)]
pub struct SensorProfile {
    pub id: SensorId,
    pub stages: Vec<StageSensorProfile>,
}

impl SensorProfile {
    pub fn new(id: SensorId, stages: Vec<StageSensorProfile>) -> Result<Self, ContentError> {
        let sensor = Self { id, stages };
        sensor.validate()?;
        Ok(sensor)
    }

    fn validate(&self) -> Result<(), ContentError> {
        if self.stages.len() != ScanStage::ALL.len() {
            return Err(ContentError(format!(
                "sensor {} must contain exactly three stages",
                self.id.0
            )));
        }
        for (index, stage) in self.stages.iter().enumerate() {
            if stage.stage != ScanStage::ALL[index] {
                return Err(ContentError(format!(
                    "sensor {} stages must be Detect, Survey, Detailed",
                    self.id.0
                )));
            }
            stage.validate()?;
            if index > 0 {
                let previous = &self.stages[index - 1];
                if stage.gate_range_m >= previous.gate_range_m {
                    return Err(ContentError(format!(
                        "sensor {} gate ranges must strictly decrease",
                        self.id.0
                    )));
                }
                if stage.dwell_nominal_s <= previous.dwell_nominal_s {
                    return Err(ContentError(format!(
                        "sensor {} nominal dwells must strictly increase",
                        self.id.0
                    )));
                }
                if stage.nominal_power_draw <= previous.nominal_power_draw {
                    return Err(ContentError(format!(
                        "sensor {} power draws must strictly increase",
                        self.id.0
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn stage(&self, stage: ScanStage) -> Option<&StageSensorProfile> {
        self.stages.get(stage.index())
    }
}

/// Immutable sensor content used by the pure runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanCatalog {
    pub sensors: Vec<SensorProfile>,
}

impl ScanCatalog {
    pub fn new(sensors: Vec<SensorProfile>) -> Result<Self, ContentError> {
        let catalog = Self { sensors };
        for (index, sensor) in catalog.sensors.iter().enumerate() {
            sensor.validate()?;
            if catalog.sensors[..index]
                .iter()
                .any(|previous| previous.id == sensor.id)
            {
                return Err(ContentError(format!("duplicate sensor id {}", sensor.id.0)));
            }
        }
        Ok(catalog)
    }

    pub fn sensor(&self, id: SensorId) -> Option<&SensorProfile> {
        self.sensors.iter().find(|sensor| sensor.id == id)
    }

    pub fn stage_profile(
        &self,
        sensor_id: SensorId,
        stage: ScanStage,
    ) -> Option<&StageSensorProfile> {
        self.sensor(sensor_id)?.stage(stage)
    }
}

/// Raw f64 geometry and sensor inputs for one fixed substep.
///
/// Positions and velocities are barycentric. `angular_rate_rad_s` is supplied
/// by the physics adapter; [`GateSample::with_relative_velocity`] can derive it
/// from scanner/target velocities without passing through f32.
#[derive(Clone, Debug, PartialEq)]
pub struct GateSample {
    pub target: BodyId,
    pub scanner_position: Vec3d,
    pub target_position: Vec3d,
    pub target_radius_m: f64,
    pub scanner_forward: Vec3d,
    pub angular_rate_rad_s: f64,
    pub platform_speed_m_s: f64,
    pub available_power: f64,
    /// Zero means blocked; otherwise terrain/atmosphere line-of-sight attenuation.
    pub los_factor: f64,
    /// Additional content atmosphere attenuation, in (0, 1].
    pub atmosphere_factor: f64,
    /// Optional stable blocker identity for HUD/error reporting.
    pub blocked_by: Option<BodyId>,
}

impl GateSample {
    pub fn new(
        target: BodyId,
        scanner_position: Vec3d,
        target_position: Vec3d,
        target_radius_m: f64,
        scanner_forward: Vec3d,
        available_power: f64,
    ) -> Self {
        Self {
            target,
            scanner_position,
            target_position,
            target_radius_m,
            scanner_forward,
            angular_rate_rad_s: 0.0,
            platform_speed_m_s: 0.0,
            available_power,
            los_factor: 1.0,
            atmosphere_factor: 1.0,
            blocked_by: None,
        }
    }

    /// Centre distance in f64, before any presentation cast.
    pub fn center_distance_m(&self) -> f64 {
        (self.target_position - self.scanner_position).length()
    }

    /// Derive angular rate from relative barycentric velocity.
    pub fn with_relative_velocity(
        mut self,
        scanner_velocity: Vec3d,
        target_velocity: Vec3d,
    ) -> Self {
        let delta = self.target_position - self.scanner_position;
        let distance = delta.length();
        let relative_velocity = target_velocity - scanner_velocity;
        self.angular_rate_rad_s = if distance > 0.0 && distance.is_finite() {
            relative_velocity.cross(delta / distance).length() / distance
        } else {
            0.0
        };
        self
    }
}

/// Why a session is not accumulating work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockReason {
    OutOfRange,
    OutOfCone,
    LineOfSight,
    BlockedBy(BodyId),
    TargetTooFast,
    StationaryRequired,
    InsufficientPower,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GateError {
    InvalidSample(String),
    Blocked(BlockReason),
}

/// Evaluated signal factors for a passing gate sample.
#[derive(Clone, Debug, PartialEq)]
pub struct GateEvaluation {
    pub center_range_m: f64,
    pub range_m: f64,
    pub range_factor: f64,
    pub power_factor: f64,
    pub cone_factor: f64,
    pub los_factor: f64,
    pub motion_factor: f64,
    pub atmosphere_factor: f64,
    pub requested_draw: f64,
    pub rate: f64,
}

fn finite_vec(vector: Vec3d) -> bool {
    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite()
}

fn validate_gate_sample(sample: &GateSample, power_setting: u8) -> Result<(), GateError> {
    if !(1..=100).contains(&power_setting) {
        return Err(GateError::InvalidSample(
            "power setting must be 1..=100".into(),
        ));
    }
    if !finite_vec(sample.scanner_position) || !finite_vec(sample.target_position) {
        return Err(GateError::InvalidSample(
            "positions must be finite f64 vectors".into(),
        ));
    }
    if !finite_vec(sample.scanner_forward) {
        return Err(GateError::InvalidSample(
            "scanner forward must be finite".into(),
        ));
    }
    if !sample.target_radius_m.is_finite() || sample.target_radius_m < 0.0 {
        return Err(GateError::InvalidSample(
            "target radius must be finite and non-negative".into(),
        ));
    }
    if !sample.angular_rate_rad_s.is_finite() || sample.angular_rate_rad_s < 0.0 {
        return Err(GateError::InvalidSample(
            "angular rate must be finite and non-negative".into(),
        ));
    }
    if !sample.platform_speed_m_s.is_finite() || sample.platform_speed_m_s < 0.0 {
        return Err(GateError::InvalidSample(
            "platform speed must be finite and non-negative".into(),
        ));
    }
    if !sample.available_power.is_finite() || sample.available_power < 0.0 {
        return Err(GateError::InvalidSample(
            "available power must be finite and non-negative".into(),
        ));
    }
    if !sample.los_factor.is_finite()
        || !(0.0..=1.0).contains(&sample.los_factor)
        || !sample.atmosphere_factor.is_finite()
        || !(0.0..=1.0).contains(&sample.atmosphere_factor)
        || sample.atmosphere_factor == 0.0
    {
        return Err(GateError::InvalidSample(
            "LOS/atmosphere factors must be finite; LOS in [0,1], atmosphere in (0,1]".into(),
        ));
    }
    Ok(())
}

/// Evaluate range, power, cone, LOS, and motion gates in deterministic priority order.
pub fn evaluate_gates(
    sample: &GateSample,
    profile: &StageSensorProfile,
    power_setting: u8,
) -> Result<GateEvaluation, GateError> {
    validate_gate_sample(sample, power_setting)?;
    profile
        .validate()
        .map_err(|error| GateError::InvalidSample(error.0))?;

    let power_factor = f64::from(power_setting) / 100.0;
    let requested_draw = profile.nominal_power_draw * power_factor;
    if requested_draw > sample.available_power {
        return Err(GateError::Blocked(BlockReason::InsufficientPower));
    }

    let center_range_m = sample.center_distance_m();
    if !center_range_m.is_finite() {
        return Err(GateError::InvalidSample(
            "centre range is not finite".into(),
        ));
    }
    let range_m = match profile.range_metric {
        RangeMetric::Center => center_range_m,
        RangeMetric::NearLimb => (center_range_m - sample.target_radius_m).max(0.0),
    };
    if range_m > profile.gate_range_m {
        return Err(GateError::Blocked(BlockReason::OutOfRange));
    }
    let range_factor = range_factor(range_m, profile.reference_range_m, profile.falloff)
        .map_err(|error| GateError::InvalidSample(error.0))?;

    // At coincident positions every direction is equivalent; avoid a 0/0
    // direction while retaining finite range and rate values.
    let cone_factor = if center_range_m == 0.0 {
        1.0
    } else {
        let forward_length = sample.scanner_forward.length();
        if !forward_length.is_finite() || forward_length <= 0.0 {
            return Err(GateError::InvalidSample(
                "scanner forward must be non-zero".into(),
            ));
        }
        let direction = (sample.target_position - sample.scanner_position) / center_range_m;
        let forward = sample.scanner_forward / forward_length;
        let dot = (direction.x * forward.x + direction.y * forward.y + direction.z * forward.z)
            .clamp(-1.0, 1.0);
        if dot < profile.cone_half_angle_rad.cos() {
            return Err(GateError::Blocked(BlockReason::OutOfCone));
        }
        1.0
    };

    if sample.blocked_by.is_some() || sample.los_factor == 0.0 {
        return Err(GateError::Blocked(match sample.blocked_by {
            Some(body) => BlockReason::BlockedBy(body),
            None => BlockReason::LineOfSight,
        }));
    }

    let motion_factor = match profile.motion {
        MotionGate::Orbital {
            max_angular_rate_rad_s,
        } => {
            if sample.angular_rate_rad_s > max_angular_rate_rad_s {
                return Err(GateError::Blocked(BlockReason::TargetTooFast));
            }
            let ratio = sample.angular_rate_rad_s / max_angular_rate_rad_s;
            1.0 / (1.0 + ratio * ratio)
        }
        MotionGate::Stationary {
            max_platform_speed_m_s,
        } => {
            if sample.platform_speed_m_s > max_platform_speed_m_s {
                return Err(GateError::Blocked(BlockReason::StationaryRequired));
            }
            1.0
        }
    };

    let rate = range_factor
        * power_factor
        * cone_factor
        * sample.los_factor
        * motion_factor
        * sample.atmosphere_factor;
    if !rate.is_finite() || rate < 0.0 {
        return Err(GateError::InvalidSample(
            "evaluated scan rate is not finite".into(),
        ));
    }

    Ok(GateEvaluation {
        center_range_m,
        range_m,
        range_factor,
        power_factor,
        cone_factor,
        los_factor: sample.los_factor,
        motion_factor,
        atmosphere_factor: sample.atmosphere_factor,
        requested_draw,
        rate,
    })
}

/// Deterministic range falloff. The active law uses multiplications, not `powf`.
pub fn range_factor(
    range_m: f64,
    reference_range_m: f64,
    falloff: Falloff,
) -> Result<f64, ContentError> {
    if !range_m.is_finite() || range_m < 0.0 {
        return Err(ContentError("range must be finite and non-negative".into()));
    }
    if !reference_range_m.is_finite() || reference_range_m <= 0.0 {
        return Err(ContentError(
            "reference range must be finite and positive".into(),
        ));
    }
    if range_m <= reference_range_m {
        // This also defines the zero/near-limb case without division by zero.
        return Ok(1.0);
    }
    let x = reference_range_m / range_m;
    Ok(match falloff {
        Falloff::Active => x * x * x * x,
        Falloff::Passive => x * x,
    })
}

/// Convert one fixed-step rate to Q32 work.
///
/// The specified rounding rule is nearest integer, ties away from zero. A
/// value at or above one normalized work unit saturates to [`WORK_ONE`];
/// excess work is discarded at stage completion rather than carried onward.
pub fn work_increment_q32(
    fixed_dt_s: f64,
    rate: f64,
    dwell_nominal_s: f64,
) -> Result<u64, ScanError> {
    if !fixed_dt_s.is_finite() || fixed_dt_s <= 0.0 {
        return Err(ScanError::InvalidFixedStep(
            "fixed_dt_s must be finite and positive".into(),
        ));
    }
    if !rate.is_finite() || rate < 0.0 {
        return Err(ScanError::InvalidFixedStep(
            "rate must be finite and non-negative".into(),
        ));
    }
    if !dwell_nominal_s.is_finite() || dwell_nominal_s <= 0.0 {
        return Err(ScanError::InvalidFixedStep(
            "dwell_nominal_s must be finite and positive".into(),
        ));
    }
    let scaled = fixed_dt_s * rate / dwell_nominal_s;
    if !scaled.is_finite() || scaled < 0.0 {
        return Err(ScanError::InvalidFixedStep(
            "normalized work increment is not finite".into(),
        ));
    }
    if scaled >= 1.0 {
        return Ok(WORK_ONE);
    }
    let fixed = scaled * WORK_ONE as f64;
    // scaled < 1 makes this finite and keeps the cast in range.
    Ok(fixed.round().min(WORK_ONE as f64) as u64)
}

/// Integer work counter for the next incomplete stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageProgress {
    pub stage: ScanStage,
    pub work_q32: u64,
}

impl StageProgress {
    /// Display-only conversion; authoritative progress remains `work_q32`.
    pub fn coverage_for_hud(&self) -> f32 {
        self.work_q32 as f32 / WORK_ONE as f32
    }
}

/// Completion metadata retained with player knowledge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedStage {
    pub stage: ScanStage,
    pub completion_step: u64,
    pub sensor_profile_id: SensorId,
    pub power_setting: u8,
}

/// Per-save player knowledge for one body. Hidden profile truth is not here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRecord {
    pub target: BodyId,
    pub completed: Vec<CompletedStage>,
    pub progress: Option<StageProgress>,
    pub first_seen_step: u64,
    pub content_version: u32,
}

impl ScanRecord {
    pub fn new(target: BodyId, first_seen_step: u64, content_version: u32) -> Self {
        Self {
            target,
            completed: Vec::new(),
            progress: None,
            first_seen_step,
            content_version,
        }
    }

    pub fn phase(&self) -> RecordPhase {
        match self.completed.len() {
            0 => RecordPhase::Unknown,
            1 => RecordPhase::Detected,
            2 => RecordPhase::Surveyed,
            _ => RecordPhase::Complete,
        }
    }

    pub fn next_stage(&self) -> Option<ScanStage> {
        ScanStage::from_index(self.completed.len())
    }

    pub fn has_completed(&self, stage: ScanStage) -> bool {
        self.completed
            .iter()
            .any(|completed| completed.stage == stage)
    }

    pub fn is_complete(&self) -> bool {
        self.completed.len() == ScanStage::ALL.len()
    }

    pub fn validate(&self) -> Result<(), ScanSnapshotError> {
        if self.completed.len() > ScanStage::ALL.len() {
            return Err(ScanSnapshotError::InvalidRecord {
                target: self.target,
                reason: "more than three completed stages".into(),
            });
        }
        for (index, completed) in self.completed.iter().enumerate() {
            if completed.stage != ScanStage::ALL[index] {
                return Err(ScanSnapshotError::InvalidRecord {
                    target: self.target,
                    reason: "completed stages are not an ordered prefix".into(),
                });
            }
            if !(1..=100).contains(&completed.power_setting) {
                return Err(ScanSnapshotError::InvalidRecord {
                    target: self.target,
                    reason: "completed stage has invalid power".into(),
                });
            }
        }
        if let Some(progress) = &self.progress {
            if self.next_stage() != Some(progress.stage) {
                return Err(ScanSnapshotError::InvalidRecord {
                    target: self.target,
                    reason: "progress is not for the next incomplete stage".into(),
                });
            }
            if progress.work_q32 > WORK_ONE {
                return Err(ScanSnapshotError::InvalidRecord {
                    target: self.target,
                    reason: "work_q32 exceeds WORK_ONE".into(),
                });
            }
        }
        Ok(())
    }
}

/// Instrument state. `Paused` wraps the underlying Running/Blocked state so
/// pausing is orthogonal and does not discard the gate failure reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Idle,
    Running,
    Blocked(BlockReason),
    Paused(Box<SessionState>),
}

impl SessionState {
    pub fn base_state(&self) -> &SessionState {
        match self {
            Self::Paused(inner) => inner.base_state(),
            _ => self,
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused(_))
    }

    pub fn pause(&mut self) -> bool {
        if !self.is_active() || self.is_paused() {
            return false;
        }
        let base = self.clone();
        *self = Self::Paused(Box::new(base));
        true
    }

    pub fn resume(&mut self) -> bool {
        let Self::Paused(inner) = self else {
            return false;
        };
        if matches!(inner.as_ref(), Self::Idle | Self::Paused(_)) {
            return false;
        }
        *self = inner.as_ref().clone();
        true
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Idle | Self::Running | Self::Blocked(_) => Ok(()),
            Self::Paused(inner) => match inner.as_ref() {
                Self::Running | Self::Blocked(_) => inner.validate(),
                Self::Idle | Self::Paused(_) => {
                    Err("paused session must wrap Running or Blocked".into())
                }
            },
        }
    }
}

/// Serializable instrument session. Partial ordinary-stage work lives in the
/// target's [`ScanRecord`], not in this reveal-input record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSession {
    pub instrument: InstrumentId,
    pub target: BodyId,
    pub stage: ScanStage,
    pub state: SessionState,
    pub sensor_profile_id: SensorId,
    pub power_setting: u8,
}

impl ScanSession {
    pub fn new(
        instrument: InstrumentId,
        target: BodyId,
        stage: ScanStage,
        sensor_profile_id: SensorId,
        power_setting: u8,
    ) -> Self {
        Self {
            instrument,
            target,
            stage,
            state: SessionState::Idle,
            sensor_profile_id,
            power_setting,
        }
    }
}

/// A completion or gate transition emitted by a fixed-step advance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanCompletion {
    pub instrument: InstrumentId,
    pub target: BodyId,
    pub stage: ScanStage,
    pub completion_step: u64,
    pub sensor_profile_id: SensorId,
    pub power_setting: u8,
    /// True for a display refresh of an already completed stage.
    pub refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanEvent {
    Blocked {
        instrument: InstrumentId,
        target: BodyId,
        stage: ScanStage,
        reason: BlockReason,
    },
    Completed(ScanCompletion),
}

/// Content identity carried by the scanning snapshot section.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanContentIdentity {
    pub spec_version: u32,
    pub system_seed: u64,
}

impl ScanContentIdentity {
    pub const fn new(spec_version: u32, system_seed: u64) -> Self {
        Self {
            spec_version,
            system_seed,
        }
    }
}

/// Versioned scanning section payload. Records and sessions are ordered Vecs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanningSnapshot {
    pub content: ScanContentIdentity,
    pub records: Vec<ScanRecord>,
    pub sessions: Vec<ScanSession>,
}

/// Typed scanning snapshot failure. Decode/validate builds staging data before
/// a runtime swap, so errors leave live state untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanSnapshotError {
    UnsupportedVersion {
        found: u32,
        supported: u32,
    },
    ContentSpecMismatch,
    Malformed(String),
    InvalidRecord {
        target: BodyId,
        reason: String,
    },
    InvalidSession {
        instrument: InstrumentId,
        reason: String,
    },
    UnsortedRecords,
    DuplicateRecord(BodyId),
    UnsortedSessions,
    DuplicateSession(InstrumentId),
    MissingTarget(BodyId),
    MissingInstrument(InstrumentId),
    UnknownSensor(SensorId),
}

impl fmt::Display for ScanSnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "unsupported scanning section version {found}; supported {supported}"
            ),
            Self::ContentSpecMismatch => f.write_str("scanning content identity mismatch"),
            Self::Malformed(error) => write!(f, "malformed scanning section: {error}"),
            Self::InvalidRecord { target, reason } => {
                write!(f, "invalid scan record for body {}: {reason}", target.0)
            }
            Self::InvalidSession { instrument, reason } => write!(
                f,
                "invalid scan session for instrument {}: {reason}",
                instrument.0
            ),
            Self::UnsortedRecords => f.write_str("scan records are not sorted by BodyId"),
            Self::DuplicateRecord(target) => {
                write!(f, "duplicate scan record for body {}", target.0)
            }
            Self::UnsortedSessions => f.write_str("scan sessions are not sorted by instrument id"),
            Self::DuplicateSession(instrument) => {
                write!(f, "duplicate scan session for instrument {}", instrument.0)
            }
            Self::MissingTarget(target) => {
                write!(f, "scan references missing body {}", target.0)
            }
            Self::MissingInstrument(instrument) => {
                write!(f, "scan references missing instrument {}", instrument.0)
            }
            Self::UnknownSensor(sensor) => {
                write!(f, "scan references unknown sensor {}", sensor.0)
            }
        }
    }
}

impl std::error::Error for ScanSnapshotError {}

impl ScanningSnapshot {
    /// Validate content, stable ordering, references, prefixes, and sessions.
    pub fn validate(
        &self,
        expected_content: &ScanContentIdentity,
        valid_targets: &[BodyId],
        valid_instruments: &[InstrumentId],
        catalog: &ScanCatalog,
    ) -> Result<(), ScanSnapshotError> {
        if &self.content != expected_content {
            return Err(ScanSnapshotError::ContentSpecMismatch);
        }
        for pair in self.records.windows(2) {
            if pair[0].target == pair[1].target {
                return Err(ScanSnapshotError::DuplicateRecord(pair[0].target));
            }
            if pair[0].target > pair[1].target {
                return Err(ScanSnapshotError::UnsortedRecords);
            }
        }
        for record in &self.records {
            if !valid_targets.contains(&record.target) {
                return Err(ScanSnapshotError::MissingTarget(record.target));
            }
            if record.content_version != self.content.spec_version {
                return Err(ScanSnapshotError::InvalidRecord {
                    target: record.target,
                    reason: "record content version does not match section".into(),
                });
            }
            record.validate()?;
            for completed in &record.completed {
                if catalog
                    .stage_profile(completed.sensor_profile_id, completed.stage)
                    .is_none()
                {
                    return Err(ScanSnapshotError::UnknownSensor(
                        completed.sensor_profile_id,
                    ));
                }
            }
        }
        for pair in self.sessions.windows(2) {
            if pair[0].instrument == pair[1].instrument {
                return Err(ScanSnapshotError::DuplicateSession(pair[0].instrument));
            }
            if pair[0].instrument > pair[1].instrument {
                return Err(ScanSnapshotError::UnsortedSessions);
            }
        }
        for session in &self.sessions {
            if !valid_instruments.contains(&session.instrument) {
                return Err(ScanSnapshotError::MissingInstrument(session.instrument));
            }
            if !valid_targets.contains(&session.target) {
                return Err(ScanSnapshotError::MissingTarget(session.target));
            }
            if !(1..=100).contains(&session.power_setting) {
                return Err(ScanSnapshotError::InvalidSession {
                    instrument: session.instrument,
                    reason: "invalid power setting".into(),
                });
            }
            session
                .state
                .validate()
                .map_err(|reason| ScanSnapshotError::InvalidSession {
                    instrument: session.instrument,
                    reason,
                })?;
            if catalog
                .stage_profile(session.sensor_profile_id, session.stage)
                .is_none()
            {
                return Err(ScanSnapshotError::UnknownSensor(session.sensor_profile_id));
            }
            if session.state.base_state() != &SessionState::Idle {
                let record = self
                    .records
                    .iter()
                    .find(|record| record.target == session.target)
                    .ok_or(ScanSnapshotError::MissingTarget(session.target))?;
                let is_next = record.next_stage() == Some(session.stage);
                let is_refresh = record.has_completed(session.stage);
                if !is_next && !is_refresh {
                    return Err(ScanSnapshotError::InvalidSession {
                        instrument: session.instrument,
                        reason: "active session skips or invalidates the stage prefix".into(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Encode the section data. The envelope owns the section version.
    pub fn encode_section(&self, catalog: &ScanCatalog) -> Result<String, ScanSnapshotError> {
        let mut targets: Vec<BodyId> = self
            .records
            .iter()
            .map(|record| record.target)
            .chain(self.sessions.iter().map(|session| session.target))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        let mut instruments: Vec<InstrumentId> = self
            .sessions
            .iter()
            .map(|session| session.instrument)
            .collect();
        instruments.sort_unstable();
        instruments.dedup();
        self.validate(&self.content, &targets, &instruments, catalog)?;
        serde_json::to_string(self).map_err(|error| ScanSnapshotError::Malformed(error.to_string()))
    }

    /// Decode and fully validate a staging snapshot before returning it.
    pub fn decode_section(
        json: &str,
        section_version: u32,
        expected_content: &ScanContentIdentity,
        valid_targets: &[BodyId],
        valid_instruments: &[InstrumentId],
        catalog: &ScanCatalog,
    ) -> Result<Self, ScanSnapshotError> {
        if section_version != SCANNING_SECTION_VERSION {
            return Err(ScanSnapshotError::UnsupportedVersion {
                found: section_version,
                supported: SCANNING_SECTION_VERSION,
            });
        }
        let snapshot: Self = serde_json::from_str(json)
            .map_err(|error| ScanSnapshotError::Malformed(error.to_string()))?;
        snapshot.validate(expected_content, valid_targets, valid_instruments, catalog)?;
        Ok(snapshot)
    }
}

/// Pure multi-instrument scanning state. BTreeMaps make iteration and snapshot
/// ordering independent of hash randomization.
#[derive(Clone, Debug)]
pub struct ScanRuntime {
    content: ScanContentIdentity,
    records: BTreeMap<BodyId, ScanRecord>,
    sessions: BTreeMap<InstrumentId, ScanSession>,
    /// Display-only refresh work is not player knowledge and is intentionally
    /// not part of the scanning snapshot section.
    refresh_work: BTreeMap<InstrumentId, u64>,
}

impl ScanRuntime {
    pub fn new(content: ScanContentIdentity) -> Self {
        Self {
            content,
            records: BTreeMap::new(),
            sessions: BTreeMap::new(),
            refresh_work: BTreeMap::new(),
        }
    }

    pub fn content(&self) -> ScanContentIdentity {
        self.content
    }

    pub fn record(&self, target: BodyId) -> Option<&ScanRecord> {
        self.records.get(&target)
    }

    pub fn session(&self, instrument: InstrumentId) -> Option<&ScanSession> {
        self.sessions.get(&instrument)
    }

    pub fn records(&self) -> impl Iterator<Item = &ScanRecord> {
        self.records.values()
    }

    pub fn sessions(&self) -> impl Iterator<Item = &ScanSession> {
        self.sessions.values()
    }

    fn ensure_record(&mut self, target: BodyId, step_count: u64) -> Result<(), ScanError> {
        if let Some(record) = self.records.get(&target) {
            if record.content_version != self.content.spec_version {
                return Err(ScanError::ContentSpecMismatch);
            }
            return Ok(());
        }
        self.records.insert(
            target,
            ScanRecord::new(target, step_count, self.content.spec_version),
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn start_session(
        &mut self,
        instrument: InstrumentId,
        target: BodyId,
        stage: ScanStage,
        sensor_profile_id: SensorId,
        power_setting: u8,
        catalog: &ScanCatalog,
        refresh: bool,
    ) -> Result<(), ScanError> {
        if !(1..=100).contains(&power_setting) {
            return Err(ScanError::InvalidPower(power_setting));
        }
        if catalog.stage_profile(sensor_profile_id, stage).is_none() {
            return Err(ScanError::UnknownSensor(sensor_profile_id));
        }
        if let Some(existing) = self.sessions.get(&instrument) {
            if existing.state != SessionState::Idle {
                return Err(ScanError::SessionActive(instrument));
            }
        }
        for (other_instrument, other) in &self.sessions {
            if *other_instrument != instrument
                && other.target == target
                && other.stage == stage
                && other.state.is_active()
            {
                return Err(ScanError::StageAlreadyActive {
                    instrument: *other_instrument,
                    target,
                    stage,
                });
            }
        }

        let same_idle_session = self.sessions.get(&instrument).is_some_and(|existing| {
            existing.state == SessionState::Idle
                && existing.target == target
                && existing.stage == stage
        });
        if refresh {
            let record = self
                .records
                .get(&target)
                .ok_or(ScanError::StageNotCompleted(stage))?;
            if !record.has_completed(stage) {
                return Err(ScanError::StageNotCompleted(stage));
            }
        } else {
            let record = self
                .records
                .get(&target)
                .ok_or(ScanError::NoIncompleteStage)?;
            if record.next_stage() != Some(stage) {
                return Err(ScanError::NoIncompleteStage);
            }
            if record
                .progress
                .as_ref()
                .is_some_and(|progress| progress.stage != stage)
            {
                return Err(ScanError::InvalidProgress(target));
            }
        }

        if !same_idle_session {
            self.refresh_work.remove(&instrument);
        }
        if !refresh {
            let record = self
                .records
                .get_mut(&target)
                .ok_or(ScanError::NoIncompleteStage)?;
            if record.progress.is_none() {
                record.progress = Some(StageProgress { stage, work_q32: 0 });
            }
        } else if !same_idle_session {
            self.refresh_work.insert(instrument, 0);
        }

        self.sessions.insert(
            instrument,
            ScanSession {
                instrument,
                target,
                stage,
                state: SessionState::Running,
                sensor_profile_id,
                power_setting,
            },
        );
        Ok(())
    }

    /// Start or resume only the next incomplete stage.
    pub fn start_next(
        &mut self,
        instrument: InstrumentId,
        target: BodyId,
        sensor_profile_id: SensorId,
        power_setting: u8,
        step_count: u64,
        catalog: &ScanCatalog,
    ) -> Result<(), ScanError> {
        if !(1..=100).contains(&power_setting) {
            return Err(ScanError::InvalidPower(power_setting));
        }
        if catalog.sensor(sensor_profile_id).is_none() {
            return Err(ScanError::UnknownSensor(sensor_profile_id));
        }
        if self
            .sessions
            .get(&instrument)
            .is_some_and(|session| session.state != SessionState::Idle)
        {
            return Err(ScanError::SessionActive(instrument));
        }
        self.ensure_record(target, step_count)?;
        let stage = self
            .records
            .get(&target)
            .and_then(ScanRecord::next_stage)
            .ok_or(ScanError::NoIncompleteStage)?;
        self.start_session(
            instrument,
            target,
            stage,
            sensor_profile_id,
            power_setting,
            catalog,
            false,
        )
    }

    /// Start a display-only refresh of an already completed stage.
    pub fn start_refresh(
        &mut self,
        instrument: InstrumentId,
        target: BodyId,
        stage: ScanStage,
        sensor_profile_id: SensorId,
        power_setting: u8,
        catalog: &ScanCatalog,
    ) -> Result<(), ScanError> {
        self.start_session(
            instrument,
            target,
            stage,
            sensor_profile_id,
            power_setting,
            catalog,
            true,
        )
    }

    /// Cancel/stow returns to Idle while retaining ordinary record progress.
    pub fn cancel(&mut self, instrument: InstrumentId) -> bool {
        if let Some(session) = self.sessions.get_mut(&instrument) {
            session.state = SessionState::Idle;
            true
        } else {
            false
        }
    }

    pub fn stow(&mut self, instrument: InstrumentId) -> bool {
        self.cancel(instrument)
    }

    /// Pause without clearing the session or its underlying gate state.
    pub fn pause(&mut self, instrument: InstrumentId) -> bool {
        self.sessions
            .get_mut(&instrument)
            .is_some_and(|session| session.state.pause())
    }

    /// Reassert an active hold/start after pause or snapshot load.
    pub fn resume(&mut self, instrument: InstrumentId) -> Result<(), ScanError> {
        let session = self
            .sessions
            .get_mut(&instrument)
            .ok_or(ScanError::UnknownInstrument(instrument))?;
        if session.state.resume() {
            Ok(())
        } else {
            Err(ScanError::InvalidSession(instrument))
        }
    }

    /// Advance exactly one fixed simulation substep. Callers must not coalesce
    /// substeps: each call has one specified Q32 rounding operation.
    pub fn advance(
        &mut self,
        instrument: InstrumentId,
        sample: &GateSample,
        fixed_dt_s: f64,
        step_count: u64,
        catalog: &ScanCatalog,
    ) -> Result<Vec<ScanEvent>, ScanError> {
        if !fixed_dt_s.is_finite() || fixed_dt_s <= 0.0 {
            return Err(ScanError::InvalidFixedStep(
                "fixed_dt_s must be finite and positive".into(),
            ));
        }
        let session = self
            .sessions
            .get(&instrument)
            .cloned()
            .ok_or(ScanError::UnknownInstrument(instrument))?;
        if sample.target != session.target {
            return Err(ScanError::TargetMismatch {
                expected: session.target,
                actual: sample.target,
            });
        }
        if matches!(session.state, SessionState::Idle | SessionState::Paused(_)) {
            return Ok(Vec::new());
        }
        let profile = catalog
            .stage_profile(session.sensor_profile_id, session.stage)
            .ok_or(ScanError::UnknownSensor(session.sensor_profile_id))?;
        let evaluation = match evaluate_gates(sample, profile, session.power_setting) {
            Ok(evaluation) => evaluation,
            Err(GateError::InvalidSample(error)) => {
                return Err(ScanError::InvalidGateSample(error));
            }
            Err(GateError::Blocked(reason)) => {
                if let Some(active) = self.sessions.get_mut(&instrument) {
                    active.state = SessionState::Blocked(reason.clone());
                }
                return Ok(vec![ScanEvent::Blocked {
                    instrument,
                    target: session.target,
                    stage: session.stage,
                    reason,
                }]);
            }
        };

        let record = self
            .records
            .get(&session.target)
            .ok_or(ScanError::InvalidProgress(session.target))?;
        let refresh = record.has_completed(session.stage);
        let current_work = if refresh {
            self.refresh_work.get(&instrument).copied().unwrap_or(0)
        } else {
            if record.next_stage() != Some(session.stage) {
                return Err(ScanError::InvalidProgress(session.target));
            }
            match &record.progress {
                Some(progress) if progress.stage == session.stage => progress.work_q32,
                _ => return Err(ScanError::InvalidProgress(session.target)),
            }
        };
        if current_work > WORK_ONE {
            return Err(ScanError::InvalidProgress(session.target));
        }
        let increment = work_increment_q32(fixed_dt_s, evaluation.rate, profile.dwell_nominal_s)?;
        let new_work = current_work.saturating_add(increment);

        // Validate the transition before changing the session state.
        if !refresh && record.next_stage() != Some(session.stage) {
            return Err(ScanError::InvalidProgress(session.target));
        }
        if let Some(active) = self.sessions.get_mut(&instrument) {
            active.state = SessionState::Running;
        }

        if new_work < WORK_ONE {
            if refresh {
                self.refresh_work.insert(instrument, new_work);
            } else if let Some(record) = self.records.get_mut(&session.target) {
                if let Some(progress) = &mut record.progress {
                    if progress.stage == session.stage {
                        progress.work_q32 = new_work;
                    }
                }
            }
            return Ok(Vec::new());
        }

        // Excess fixed-point work is deliberately discarded at completion.
        let completion = ScanCompletion {
            instrument,
            target: session.target,
            stage: session.stage,
            completion_step: step_count,
            sensor_profile_id: session.sensor_profile_id,
            power_setting: session.power_setting,
            refresh,
        };
        if refresh {
            self.refresh_work.remove(&instrument);
        } else {
            let record = self
                .records
                .get_mut(&session.target)
                .ok_or(ScanError::InvalidProgress(session.target))?;
            record.completed.push(CompletedStage {
                stage: session.stage,
                completion_step: step_count,
                sensor_profile_id: session.sensor_profile_id,
                power_setting: session.power_setting,
            });
            record.progress = None;
        }
        if let Some(active) = self.sessions.get_mut(&instrument) {
            active.state = SessionState::Idle;
        }
        Ok(vec![ScanEvent::Completed(completion)])
    }

    pub fn snapshot(&self) -> ScanningSnapshot {
        ScanningSnapshot {
            content: self.content,
            records: self.records.values().cloned().collect(),
            sessions: self.sessions.values().cloned().collect(),
        }
    }

    pub fn encode_snapshot(&self, catalog: &ScanCatalog) -> Result<String, ScanSnapshotError> {
        self.snapshot().encode_section(catalog)
    }

    /// Validate a complete replacement, pause restored active sessions, and
    /// swap only after every record/session has passed validation.
    pub fn restore_snapshot(
        &mut self,
        snapshot: ScanningSnapshot,
        expected_content: &ScanContentIdentity,
        valid_targets: &[BodyId],
        valid_instruments: &[InstrumentId],
        catalog: &ScanCatalog,
    ) -> Result<(), ScanSnapshotError> {
        if &self.content != expected_content {
            return Err(ScanSnapshotError::ContentSpecMismatch);
        }
        snapshot.validate(expected_content, valid_targets, valid_instruments, catalog)?;

        let mut records = BTreeMap::new();
        for record in snapshot.records {
            records.insert(record.target, record);
        }
        let mut sessions = BTreeMap::new();
        for mut session in snapshot.sessions {
            if session.state.is_active() && !session.state.is_paused() {
                let base = session.state.clone();
                session.state = SessionState::Paused(Box::new(base));
            }
            sessions.insert(session.instrument, session);
        }

        self.records = records;
        self.sessions = sessions;
        self.refresh_work.clear();
        self.content = *expected_content;
        Ok(())
    }

    pub fn restore_json(
        &mut self,
        json: &str,
        section_version: u32,
        expected_content: &ScanContentIdentity,
        valid_targets: &[BodyId],
        valid_instruments: &[InstrumentId],
        catalog: &ScanCatalog,
    ) -> Result<(), ScanSnapshotError> {
        let snapshot = ScanningSnapshot::decode_section(
            json,
            section_version,
            expected_content,
            valid_targets,
            valid_instruments,
            catalog,
        )?;
        self.restore_snapshot(
            snapshot,
            expected_content,
            valid_targets,
            valid_instruments,
            catalog,
        )
    }
}

// ---------------------------------------------------------------------------
// Deterministic hidden profile derivation
// ---------------------------------------------------------------------------

fn mix64(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// Domain-separated integer substream derivation.
///
/// This is the SplitMix64 finalizer applied to the seed, salt, domain, and the
/// standard golden-gamma increment. All operations are wrapping integer ops.
pub fn splitmix64(seed: u64, salt: u64, domain: u64) -> u64 {
    mix64(
        seed.wrapping_add(salt)
            .wrapping_add(domain)
            .wrapping_add(SPLITMIX_GOLDEN),
    )
}

pub fn body_seed(system_seed: u64, body_id: BodyId) -> u64 {
    splitmix64(system_seed, body_id.0, DOMAIN_BODY)
}

pub fn profile_seed(body_seed: u64, content_spec_version: u32) -> u64 {
    splitmix64(body_seed, u64::from(content_spec_version), DOMAIN_SCAN)
}

struct IntegerStream {
    state: u64,
}

impl IntegerStream {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(SPLITMIX_GOLDEN);
        mix64(self.state)
    }

    /// Unbiased bounded mapping using rejection sampling and integer ops only.
    fn bounded(&mut self, bound: u64) -> u64 {
        debug_assert!(bound > 0);
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next_u64();
            if value >= threshold {
                return value % bound;
            }
        }
    }

    fn range_u32(&mut self, range: (u32, u32)) -> u32 {
        let low = u64::from(range.0);
        let high = u64::from(range.1);
        let span = high - low + 1;
        (low + self.bounded(span)) as u32
    }

    fn chance(&mut self, chance_ppm: u32) -> bool {
        self.bounded(u64::from(PPM_ONE)) < u64::from(chance_ppm)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CompositionClass {
    Rocky,
    VolatileRich,
    Metallic,
    Icy,
    Gaseous,
    Asteroidal,
    Cometary,
}

/// Integer fraction in parts per million. Vectors sum to exactly 1,000,000.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionEntry {
    pub name: String,
    pub fraction_ppm: u32,
}

impl CompositionEntry {
    pub fn new(name: impl Into<String>, fraction_ppm: u32) -> Self {
        Self {
            name: name.into(),
            fraction_ppm,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtmosphereProfile {
    pub gases: Vec<CompositionEntry>,
    pub pressure_pa: u32,
    pub temp_k_range: (u32, u32),
    pub breathable: bool,
    pub toxic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceProfile {
    pub kind: String,
    pub abundance_ppm: u32,
    pub depth_m: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnomalyProfile {
    pub kind: String,
}

/// Hidden truth. Deliberately no Serialize/Deserialize implementation: only
/// player records and reveal inputs cross the save boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanProfile {
    pub body_id: BodyId,
    pub kind: Kind,
    pub composition_class: CompositionClass,
    pub composition: Vec<CompositionEntry>,
    pub atmosphere: Option<AtmosphereProfile>,
    pub surface_temp_k: u32,
    pub albedo_ppm: u32,
    pub resources: Vec<ResourceProfile>,
    pub anomalies: Vec<AnomalyProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtmosphereTemplate {
    pub gases: Vec<CompositionEntry>,
    pub pressure_pa_range: (u32, u32),
    pub temp_k_range: (u32, u32),
    pub breathable: bool,
    pub toxic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTemplate {
    pub kind: String,
    pub chance_ppm: u32,
    pub abundance_ppm_range: (u32, u32),
    pub depth_m_range: (u32, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnomalyTemplate {
    pub kind: String,
    pub chance_ppm: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileTemplate {
    pub kind: Kind,
    pub composition_class: CompositionClass,
    pub weight: u32,
    pub composition: Vec<CompositionEntry>,
    pub atmosphere: Option<AtmosphereTemplate>,
    pub surface_temp_k_range: (u32, u32),
    pub albedo_ppm_range: (u32, u32),
    pub resource: Option<ResourceTemplate>,
    pub anomaly: Option<AnomalyTemplate>,
}

impl ProfileTemplate {
    pub fn new(
        kind: Kind,
        composition_class: CompositionClass,
        weight: u32,
        composition: Vec<CompositionEntry>,
    ) -> Self {
        Self {
            kind,
            composition_class,
            weight,
            composition,
            atmosphere: None,
            surface_temp_k_range: (250, 350),
            albedo_ppm_range: (100_000, 200_000),
            resource: None,
            anomaly: None,
        }
    }
}

/// Content tables and explicit authored body overrides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileContent {
    pub templates: Vec<ProfileTemplate>,
    pub authored: Vec<ScanProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    InvalidContent(String),
    MissingTemplate(Kind),
    AuthoredKindMismatch(BodyId),
    InvalidProfile(String),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContent(error) => write!(f, "invalid profile content: {error}"),
            Self::MissingTemplate(kind) => write!(f, "no scan template for {kind:?}"),
            Self::AuthoredKindMismatch(body) => {
                write!(f, "authored profile kind does not match body {}", body.0)
            }
            Self::InvalidProfile(error) => write!(f, "invalid scan profile: {error}"),
        }
    }
}

impl std::error::Error for ProfileError {}

fn validate_composition(entries: &[CompositionEntry]) -> Result<(), String> {
    if entries.is_empty() {
        return Err("composition must not be empty".into());
    }
    let mut sum = 0u64;
    for (index, entry) in entries.iter().enumerate() {
        if entry.name.is_empty() {
            return Err("composition entry name must not be empty".into());
        }
        if entry.fraction_ppm == 0 || entry.fraction_ppm > PPM_ONE {
            return Err("composition fraction must be in 1..=1000000 ppm".into());
        }
        if entries[..index]
            .iter()
            .any(|previous| previous.name == entry.name)
        {
            return Err("duplicate composition entry".into());
        }
        sum += u64::from(entry.fraction_ppm);
    }
    if sum != u64::from(PPM_ONE) {
        return Err("composition fractions must sum to 1000000 ppm".into());
    }
    Ok(())
}

fn validate_range(range: (u32, u32), allow_zero: bool) -> Result<(), String> {
    if range.0 > range.1 || (!allow_zero && range.0 == 0) {
        return Err("invalid integer range".into());
    }
    Ok(())
}

fn validate_atmosphere(atmosphere: &AtmosphereProfile) -> Result<(), String> {
    validate_composition(&atmosphere.gases)?;
    if atmosphere.pressure_pa == 0 {
        return Err("atmosphere pressure must be positive".into());
    }
    validate_range(atmosphere.temp_k_range, false)
}

impl ScanProfile {
    pub fn validate(&self) -> Result<(), ProfileError> {
        validate_composition(&self.composition).map_err(ProfileError::InvalidProfile)?;
        if let Some(atmosphere) = &self.atmosphere {
            validate_atmosphere(atmosphere).map_err(ProfileError::InvalidProfile)?;
        }
        if self.surface_temp_k == 0 {
            return Err(ProfileError::InvalidProfile(
                "surface temperature must be positive".into(),
            ));
        }
        if !(50_000..=700_000).contains(&self.albedo_ppm) {
            return Err(ProfileError::InvalidProfile(
                "albedo must be in 50000..=700000 ppm".into(),
            ));
        }
        for resource in &self.resources {
            if resource.kind.is_empty() || resource.abundance_ppm > PPM_ONE {
                return Err(ProfileError::InvalidProfile(
                    "invalid resource signature".into(),
                ));
            }
        }
        if self.anomalies.iter().any(|anomaly| anomaly.kind.is_empty()) {
            return Err(ProfileError::InvalidProfile(
                "anomaly kind must not be empty".into(),
            ));
        }
        Ok(())
    }
}

impl ProfileContent {
    pub fn new(
        templates: Vec<ProfileTemplate>,
        authored: Vec<ScanProfile>,
    ) -> Result<Self, ProfileError> {
        let content = Self {
            templates,
            authored,
        };
        content.validate()?;
        Ok(content)
    }

    pub fn validate(&self) -> Result<(), ProfileError> {
        for (index, template) in self.templates.iter().enumerate() {
            if template.weight == 0 {
                return Err(ProfileError::InvalidContent(format!(
                    "template {index} has zero weight"
                )));
            }
            validate_composition(&template.composition).map_err(ProfileError::InvalidContent)?;
            validate_range(template.surface_temp_k_range, false)
                .map_err(ProfileError::InvalidContent)?;
            validate_range(template.albedo_ppm_range, false)
                .map_err(ProfileError::InvalidContent)?;
            if template.albedo_ppm_range.0 < 50_000 || template.albedo_ppm_range.1 > 700_000 {
                return Err(ProfileError::InvalidContent(
                    "albedo range is outside 50000..=700000 ppm".into(),
                ));
            }
            if let Some(atmosphere) = &template.atmosphere {
                validate_composition(&atmosphere.gases).map_err(ProfileError::InvalidContent)?;
                validate_range(atmosphere.pressure_pa_range, false)
                    .map_err(ProfileError::InvalidContent)?;
                validate_range(atmosphere.temp_k_range, false)
                    .map_err(ProfileError::InvalidContent)?;
            }
            if let Some(resource) = &template.resource {
                if resource.kind.is_empty() || resource.chance_ppm > PPM_ONE {
                    return Err(ProfileError::InvalidContent(
                        "invalid resource template".into(),
                    ));
                }
                validate_range(resource.abundance_ppm_range, true)
                    .map_err(ProfileError::InvalidContent)?;
                if resource.abundance_ppm_range.1 > PPM_ONE {
                    return Err(ProfileError::InvalidContent(
                        "resource abundance exceeds 1000000 ppm".into(),
                    ));
                }
                validate_range(resource.depth_m_range, true)
                    .map_err(ProfileError::InvalidContent)?;
            }
            if let Some(anomaly) = &template.anomaly {
                if anomaly.kind.is_empty() || anomaly.chance_ppm > PPM_ONE {
                    return Err(ProfileError::InvalidContent(
                        "invalid anomaly template".into(),
                    ));
                }
            }
        }
        for (index, profile) in self.authored.iter().enumerate() {
            profile.validate()?;
            if self.authored[..index]
                .iter()
                .any(|previous| previous.body_id == profile.body_id)
            {
                return Err(ProfileError::InvalidContent(format!(
                    "duplicate authored body {}",
                    profile.body_id.0
                )));
            }
        }
        Ok(())
    }
}

fn select_template<'a>(
    stream: &mut IntegerStream,
    kind: Kind,
    content: &'a ProfileContent,
) -> Result<&'a ProfileTemplate, ProfileError> {
    let mut total = 0u64;
    for template in content
        .templates
        .iter()
        .filter(|template| template.kind == kind)
    {
        total = total
            .checked_add(u64::from(template.weight))
            .ok_or_else(|| ProfileError::InvalidContent("template weight overflow".into()))?;
    }
    if total == 0 {
        return Err(ProfileError::MissingTemplate(kind));
    }
    let mut ticket = stream.bounded(total);
    for template in content
        .templates
        .iter()
        .filter(|template| template.kind == kind)
    {
        let weight = u64::from(template.weight);
        if ticket < weight {
            return Ok(template);
        }
        ticket -= weight;
    }
    Err(ProfileError::InvalidContent(
        "weighted template selection fell through".into(),
    ))
}

/// Derive a profile from an already derived profile seed. Draw order is fixed:
/// template, temperature, albedo, atmosphere pressure, resource chance and
/// values, then anomaly chance. Composition and gas fractions are table data.
pub fn derive_profile_from_seed(
    seed: u64,
    body_id: BodyId,
    kind: Kind,
    content: &ProfileContent,
) -> Result<ScanProfile, ProfileError> {
    content.validate()?;
    if let Some(authored) = content
        .authored
        .iter()
        .find(|profile| profile.body_id == body_id)
    {
        if authored.kind != kind {
            return Err(ProfileError::AuthoredKindMismatch(body_id));
        }
        return Ok(authored.clone());
    }

    let mut stream = IntegerStream::new(seed);
    let template = select_template(&mut stream, kind, content)?;
    let surface_temp_k = stream.range_u32(template.surface_temp_k_range);
    let albedo_ppm = stream.range_u32(template.albedo_ppm_range);
    let atmosphere = match &template.atmosphere {
        Some(template) => {
            let pressure_pa = stream.range_u32(template.pressure_pa_range);
            Some(AtmosphereProfile {
                gases: template.gases.clone(),
                pressure_pa,
                temp_k_range: template.temp_k_range,
                breathable: template.breathable,
                toxic: template.toxic,
            })
        }
        None => None,
    };
    let resources = match &template.resource {
        Some(resource) if stream.chance(resource.chance_ppm) => {
            let abundance_ppm = stream.range_u32(resource.abundance_ppm_range);
            let depth_m = stream.range_u32(resource.depth_m_range);
            vec![ResourceProfile {
                kind: resource.kind.clone(),
                abundance_ppm,
                depth_m,
            }]
        }
        _ => Vec::new(),
    };
    let anomalies = match &template.anomaly {
        Some(anomaly) if stream.chance(anomaly.chance_ppm) => {
            vec![AnomalyProfile {
                kind: anomaly.kind.clone(),
            }]
        }
        _ => Vec::new(),
    };
    let profile = ScanProfile {
        body_id,
        kind,
        composition_class: template.composition_class,
        composition: template.composition.clone(),
        atmosphere,
        surface_temp_k,
        albedo_ppm,
        resources,
        anomalies,
    };
    profile.validate()?;
    Ok(profile)
}

/// Derive the independent body and scan substreams from stable identity.
pub fn derive_scan_profile(
    system_seed: u64,
    content_spec_version: u32,
    body_id: BodyId,
    kind: Kind,
    content: &ProfileContent,
) -> Result<ScanProfile, ProfileError> {
    let body_seed = body_seed(system_seed, body_id);
    let scan_seed = profile_seed(body_seed, content_spec_version);
    derive_profile_from_seed(scan_seed, body_id, kind, content)
}

/// Orbital remote inference versus handheld in-situ measurement.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ScanContext {
    Orbital,
    Handheld,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MeasurementMode {
    Unknown,
    Estimated,
    Measured,
}

/// Stage-gated player readout. It is rebuilt from a profile and is never saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanReadout {
    pub stage: ScanStage,
    pub sensor_profile_id: SensorId,
    pub power_setting: u8,
    pub measurement: MeasurementMode,
    pub composition_class: Option<CompositionClass>,
    pub composition: Option<Vec<CompositionEntry>>,
    pub atmosphere_present: Option<bool>,
    pub atmosphere: Option<AtmosphereProfile>,
    pub temperature_band_k: Option<(u32, u32)>,
    pub surface_temp_k: Option<u32>,
    pub resources: Option<Vec<ResourceProfile>>,
    pub anomalies: Option<Vec<AnomalyProfile>>,
}

/// Reveal only fields gated by `stage`. Power and sensor identity are reveal
/// inputs/metadata; they never alter the hidden profile.
pub fn reveal(
    profile: &ScanProfile,
    stage: ScanStage,
    context: ScanContext,
    sensor_profile_id: SensorId,
    power_setting: u8,
) -> Result<ScanReadout, ScanError> {
    if !(1..=100).contains(&power_setting) {
        return Err(ScanError::InvalidPower(power_setting));
    }
    profile
        .validate()
        .map_err(|error| ScanError::Profile(error.to_string()))?;
    let mut readout = ScanReadout {
        stage,
        sensor_profile_id,
        power_setting,
        measurement: match stage {
            ScanStage::Detect => MeasurementMode::Unknown,
            ScanStage::Survey => MeasurementMode::Estimated,
            ScanStage::Detailed => match context {
                ScanContext::Orbital => MeasurementMode::Estimated,
                ScanContext::Handheld => MeasurementMode::Measured,
            },
        },
        composition_class: Some(profile.composition_class),
        composition: None,
        atmosphere_present: None,
        atmosphere: None,
        temperature_band_k: None,
        surface_temp_k: None,
        resources: None,
        anomalies: None,
    };
    match stage {
        ScanStage::Detect => {}
        ScanStage::Survey => {
            readout.atmosphere_present = Some(profile.atmosphere.is_some());
            readout.temperature_band_k = Some((
                profile.surface_temp_k.saturating_sub(25),
                profile.surface_temp_k.saturating_add(25),
            ));
        }
        ScanStage::Detailed => {
            readout.composition = Some(profile.composition.clone());
            readout.atmosphere_present = Some(profile.atmosphere.is_some());
            readout.atmosphere = profile.atmosphere.clone();
            readout.surface_temp_k = Some(profile.surface_temp_k);
            readout.resources = Some(profile.resources.clone());
            readout.anomalies = Some(profile.anomalies.clone());
        }
    }
    Ok(readout)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: BodyId = BodyId(7);
    const OTHER_TARGET: BodyId = BodyId(8);
    const INSTRUMENT: InstrumentId = InstrumentId(1);
    const OTHER_INSTRUMENT: InstrumentId = InstrumentId(2);
    const SENSOR: SensorId = SensorId(9);

    fn identity() -> ScanContentIdentity {
        ScanContentIdentity::new(3, 42)
    }

    fn catalog() -> ScanCatalog {
        let orbital = MotionGate::Orbital {
            max_angular_rate_rad_s: 4.0,
        };
        let stages = vec![
            StageSensorProfile::new(
                ScanStage::Detect,
                1_000.0,
                100.0,
                1.0,
                1.0,
                Falloff::Passive,
                orbital,
            ),
            StageSensorProfile::new(
                ScanStage::Survey,
                500.0,
                50.0,
                2.0,
                2.0,
                Falloff::Passive,
                orbital,
            ),
            StageSensorProfile::new(
                ScanStage::Detailed,
                200.0,
                20.0,
                4.0,
                4.0,
                Falloff::Active,
                orbital,
            ),
        ];
        ScanCatalog::new(vec![
            SensorProfile::new(SENSOR, stages).expect("valid test sensor"),
        ])
        .expect("valid test catalog")
    }

    fn sample() -> GateSample {
        GateSample::new(
            TARGET,
            Vec3d::ZERO,
            Vec3d::new(0.0, 0.0, 10.0),
            1.0,
            Vec3d::new(0.0, 0.0, 1.0),
            100.0,
        )
    }

    fn runtime() -> ScanRuntime {
        ScanRuntime::new(identity())
    }

    fn start_next(rt: &mut ScanRuntime, catalog: &ScanCatalog, step: u64) {
        rt.start_next(INSTRUMENT, TARGET, SENSOR, 100, step, catalog)
            .expect("start next stage");
    }

    fn complete_stage(rt: &mut ScanRuntime, catalog: &ScanCatalog, stage: ScanStage, step: u64) {
        start_next(rt, catalog, step);
        assert_eq!(rt.session(INSTRUMENT).unwrap().stage, stage);
        let dwell = catalog
            .stage_profile(SENSOR, stage)
            .unwrap()
            .dwell_nominal_s;
        let events = rt
            .advance(INSTRUMENT, &sample(), dwell, step, catalog)
            .expect("complete fixed step");
        assert!(matches!(events.as_slice(), [ScanEvent::Completed(_)]));
        assert_eq!(rt.session(INSTRUMENT).unwrap().state, SessionState::Idle);
    }

    fn planet_template() -> ProfileTemplate {
        let mut template = ProfileTemplate::new(
            Kind::Planet,
            CompositionClass::Rocky,
            1,
            vec![
                CompositionEntry::new("rock", 600_000),
                CompositionEntry::new("water", 400_000),
            ],
        );
        template.surface_temp_k_range = (280, 320);
        template.albedo_ppm_range = (100_000, 200_000);
        template.atmosphere = Some(AtmosphereTemplate {
            gases: vec![
                CompositionEntry::new("nitrogen", 700_000),
                CompositionEntry::new("co2", 300_000),
            ],
            pressure_pa_range: (1_000, 2_000),
            temp_k_range: (250, 350),
            breathable: false,
            toxic: false,
        });
        template.resource = Some(ResourceTemplate {
            kind: "water-ice".into(),
            chance_ppm: 500_000,
            abundance_ppm_range: (100_000, 900_000),
            depth_m_range: (0, 100),
        });
        template.anomaly = Some(AnomalyTemplate {
            kind: "test-anomaly".into(),
            chance_ppm: 250_000,
        });
        template
    }

    fn profile_content() -> ProfileContent {
        ProfileContent::new(vec![planet_template()], Vec::new()).expect("valid profile content")
    }

    #[test]
    fn detect_survey_detailed_cannot_skip() {
        let catalog = catalog();
        let mut rt = runtime();
        complete_stage(&mut rt, &catalog, ScanStage::Detect, 1);
        assert_eq!(rt.record(TARGET).unwrap().phase(), RecordPhase::Detected);
        assert!(matches!(
            rt.start_refresh(
                INSTRUMENT,
                TARGET,
                ScanStage::Detailed,
                SENSOR,
                100,
                &catalog,
            ),
            Err(ScanError::StageNotCompleted(ScanStage::Detailed))
        ));
        complete_stage(&mut rt, &catalog, ScanStage::Survey, 2);
        complete_stage(&mut rt, &catalog, ScanStage::Detailed, 3);
        let record = rt.record(TARGET).unwrap();
        assert!(record.is_complete());
        assert_eq!(
            record
                .completed
                .iter()
                .map(|completed| completed.stage)
                .collect::<Vec<_>>(),
            ScanStage::ALL
        );
        assert!(matches!(
            rt.start_next(INSTRUMENT, TARGET, SENSOR, 100, 4, &catalog),
            Err(ScanError::NoIncompleteStage)
        ));
    }

    #[test]
    fn block_cancel_target_switch_pause_resume_preserve_work() {
        let catalog = catalog();
        let mut rt = runtime();
        start_next(&mut rt, &catalog, 1);
        rt.advance(INSTRUMENT, &sample(), 0.5, 2, &catalog).unwrap();
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            WORK_ONE / 2
        );
        assert!(rt.cancel(INSTRUMENT));
        assert_eq!(rt.session(INSTRUMENT).unwrap().state, SessionState::Idle);
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            WORK_ONE / 2
        );

        start_next(&mut rt, &catalog, 3);
        assert!(rt.pause(INSTRUMENT));
        rt.advance(INSTRUMENT, &sample(), 100.0, 4, &catalog)
            .unwrap();
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            WORK_ONE / 2
        );
        rt.resume(INSTRUMENT).unwrap();

        let mut out_of_range = sample();
        out_of_range.target_position = Vec3d::new(0.0, 0.0, 2_000.0);
        rt.advance(INSTRUMENT, &out_of_range, 0.25, 5, &catalog)
            .unwrap();
        assert_eq!(
            rt.session(INSTRUMENT).unwrap().state,
            SessionState::Blocked(BlockReason::OutOfRange)
        );
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            WORK_ONE / 2
        );
        rt.advance(INSTRUMENT, &sample(), 0.25, 6, &catalog)
            .unwrap();
        assert_eq!(rt.session(INSTRUMENT).unwrap().state, SessionState::Running);
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            3 * WORK_ONE / 4
        );
        // The first instrument cannot change target underneath its session.
        assert!(matches!(
            rt.start_next(INSTRUMENT, OTHER_TARGET, SENSOR, 100, 7, &catalog),
            Err(ScanError::SessionActive(_))
        ));
        rt.cancel(INSTRUMENT);
        rt.start_next(INSTRUMENT, OTHER_TARGET, SENSOR, 100, 8, &catalog)
            .unwrap();
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            3 * WORK_ONE / 4
        );
    }

    #[test]
    fn refresh_does_not_regress_or_repay() {
        let catalog = catalog();
        let mut rt = runtime();
        for (index, stage) in ScanStage::ALL.into_iter().enumerate() {
            complete_stage(&mut rt, &catalog, stage, index as u64 + 1);
        }
        let before = rt.record(TARGET).unwrap().clone();
        rt.start_refresh(INSTRUMENT, TARGET, ScanStage::Detect, SENSOR, 100, &catalog)
            .unwrap();
        let events = rt
            .advance(INSTRUMENT, &sample(), 1.0, 11, &catalog)
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [ScanEvent::Completed(ScanCompletion { refresh: true, .. })]
        ));
        assert_eq!(rt.record(TARGET).unwrap(), &before);
        assert_eq!(rt.session(INSTRUMENT).unwrap().state, SessionState::Idle);
    }

    #[test]
    fn active_double_range_is_sixteenfold() {
        let near = range_factor(100.0, 100.0, Falloff::Active).unwrap();
        let doubled = range_factor(200.0, 100.0, Falloff::Active).unwrap();
        assert_eq!(near, 1.0);
        assert_eq!(doubled, 1.0 / 16.0);
    }

    #[test]
    fn passive_double_range_is_fourfold() {
        let near = range_factor(100.0, 100.0, Falloff::Passive).unwrap();
        let doubled = range_factor(200.0, 100.0, Falloff::Passive).unwrap();
        assert_eq!(near, 1.0);
        assert_eq!(doubled, 1.0 / 4.0);
    }

    #[test]
    fn half_power_doubles_dwell() {
        let catalog = catalog();
        let profile = catalog.stage_profile(SENSOR, ScanStage::Detect).unwrap();
        let full = evaluate_gates(&sample(), profile, 100).unwrap();
        let half = evaluate_gates(&sample(), profile, 50).unwrap();
        assert_eq!(half.rate, full.rate * 0.5);
        let full_work = work_increment_q32(1.0, full.rate, profile.dwell_nominal_s).unwrap();
        let half_work = work_increment_q32(1.0, half.rate, profile.dwell_nominal_s).unwrap();
        let double_dwell = work_increment_q32(2.0, half.rate, profile.dwell_nominal_s).unwrap();
        assert_eq!(half_work * 2, full_work);
        assert_eq!(double_dwell, full_work);
    }

    #[test]
    fn insufficient_budget_is_refused() {
        let catalog = catalog();
        let mut rt = runtime();
        start_next(&mut rt, &catalog, 1);
        let mut sample = sample();
        sample.available_power = 0.5;
        let events = rt.advance(INSTRUMENT, &sample, 1.0, 2, &catalog).unwrap();
        assert!(matches!(
            events.as_slice(),
            [ScanEvent::Blocked {
                reason: BlockReason::InsufficientPower,
                ..
            }]
        ));
        assert_eq!(
            rt.session(INSTRUMENT).unwrap().state,
            SessionState::Blocked(BlockReason::InsufficientPower)
        );
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            0
        );
    }

    #[test]
    fn reference_range_is_distinct_from_gate() {
        let catalog = catalog();
        let mut profile = catalog
            .stage_profile(SENSOR, ScanStage::Detect)
            .unwrap()
            .clone();
        profile.reference_range_m = profile.gate_range_m;
        assert!(profile.validate().is_err());
        profile.reference_range_m = profile.gate_range_m + 1.0;
        assert!(profile.validate().is_err());
    }

    #[test]
    fn surface_range_and_zero_range_are_finite() {
        assert_eq!(range_factor(0.0, 100.0, Falloff::Active).unwrap(), 1.0);
        let catalog = catalog();
        let mut profile = catalog
            .stage_profile(SENSOR, ScanStage::Detailed)
            .unwrap()
            .clone();
        profile.range_metric = RangeMetric::NearLimb;
        let mut near_surface = sample();
        near_surface.target_position = Vec3d::new(0.0, 0.0, 0.5);
        near_surface.target_radius_m = 1.0;
        let evaluation = evaluate_gates(&near_surface, &profile, 100).unwrap();
        assert_eq!(evaluation.range_m, 0.0);
        assert!(evaluation.rate.is_finite());

        let mut coincident = sample();
        coincident.target_position = Vec3d::ZERO;
        let evaluation = evaluate_gates(&coincident, &profile, 100).unwrap();
        assert_eq!(evaluation.range_m, 0.0);
        assert!(evaluation.rate.is_finite());
    }

    #[test]
    fn cone_los_motion_and_stationary_gates() {
        let catalog = catalog();
        let mut profile = catalog
            .stage_profile(SENSOR, ScanStage::Detect)
            .unwrap()
            .clone();
        profile.cone_half_angle_rad = 0.2;
        let mut behind = sample();
        behind.target_position = Vec3d::new(0.0, 0.0, -10.0);
        assert!(matches!(
            evaluate_gates(&behind, &profile, 100),
            Err(GateError::Blocked(BlockReason::OutOfCone))
        ));

        let mut blocked = sample();
        blocked.los_factor = 0.0;
        assert!(matches!(
            evaluate_gates(&blocked, &profile, 100),
            Err(GateError::Blocked(BlockReason::LineOfSight))
        ));

        let mut orbital = profile.clone();
        orbital.motion = MotionGate::Orbital {
            max_angular_rate_rad_s: 1.0,
        };
        let mut fast = sample();
        fast.angular_rate_rad_s = 2.0;
        assert!(matches!(
            evaluate_gates(&fast, &orbital, 100),
            Err(GateError::Blocked(BlockReason::TargetTooFast))
        ));

        let mut stationary = profile;
        stationary.motion = MotionGate::Stationary {
            max_platform_speed_m_s: 0.1,
        };
        let mut moving = sample();
        moving.platform_speed_m_s = 1.0;
        assert!(matches!(
            evaluate_gates(&moving, &stationary, 100),
            Err(GateError::Blocked(BlockReason::StationaryRequired))
        ));
    }

    #[test]
    fn geometry_is_f64_before_display() {
        let scanner = Vec3d::new(1_000_000_000.0, 0.0, 0.0);
        let target = Vec3d::new(1_000_000_002.0, 0.0, 0.0);
        let sample = GateSample::new(
            TARGET,
            scanner,
            target,
            1.0,
            Vec3d::new(1.0, 0.0, 0.0),
            100.0,
        );
        assert_eq!(sample.center_distance_m(), 2.0);
    }

    #[test]
    fn same_substeps_different_frame_partition_match() {
        let catalog = catalog();
        let mut first = runtime();
        let mut second = runtime();
        start_next(&mut first, &catalog, 1);
        start_next(&mut second, &catalog, 1);
        let run_frame = |rt: &mut ScanRuntime, frame: &[f64], start_step: u64| {
            for (index, dt) in frame.iter().enumerate() {
                rt.advance(
                    INSTRUMENT,
                    &sample(),
                    *dt,
                    start_step + index as u64,
                    &catalog,
                )
                .unwrap();
            }
        };
        run_frame(&mut first, &[0.25, 0.25, 0.25, 0.25], 2);
        run_frame(&mut second, &[0.25, 0.25], 2);
        run_frame(&mut second, &[0.25, 0.25], 4);
        assert_eq!(first.snapshot(), second.snapshot());
    }

    #[test]
    fn pause_warp_and_completion_step_are_fixed_step() {
        let catalog = catalog();
        let mut rt = runtime();
        start_next(&mut rt, &catalog, 1);
        rt.pause(INSTRUMENT);
        rt.advance(INSTRUMENT, &sample(), 1_000.0, 100, &catalog)
            .unwrap();
        assert_eq!(
            rt.record(TARGET)
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .work_q32,
            0
        );
        rt.resume(INSTRUMENT).unwrap();
        let events = rt
            .advance(INSTRUMENT, &sample(), 1.0, 101, &catalog)
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [ScanEvent::Completed(ScanCompletion {
                completion_step: 101,
                ..
            })]
        ));
    }

    #[test]
    fn same_body_seed_same_profile() {
        let content = profile_content();
        let first = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        let second = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        assert_eq!(first, second);
        assert_eq!(body_seed(42, TARGET), splitmix64(42, TARGET.0, DOMAIN_BODY));
    }

    #[test]
    fn body_substreams_are_independent() {
        let first_seed = body_seed(42, TARGET);
        let second_seed = body_seed(42, OTHER_TARGET);
        assert_ne!(first_seed, second_seed);
        assert_ne!(profile_seed(first_seed, 3), profile_seed(second_seed, 3));
        let content = profile_content();
        let first = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        let second = derive_scan_profile(42, 3, OTHER_TARGET, Kind::Planet, &content).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn authored_override_wins() {
        let generated =
            derive_scan_profile(42, 3, TARGET, Kind::Planet, &profile_content()).unwrap();
        let mut authored = generated.clone();
        authored.composition_class = CompositionClass::Icy;
        authored.surface_temp_k = 999;
        let content = ProfileContent::new(vec![planet_template()], vec![authored.clone()])
            .expect("valid authored content");
        let derived = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        assert_eq!(derived, authored);
    }

    #[test]
    fn reveal_is_stage_gated_and_deterministic() {
        let profile = derive_scan_profile(42, 3, TARGET, Kind::Planet, &profile_content()).unwrap();
        let detect = reveal(
            &profile,
            ScanStage::Detect,
            ScanContext::Orbital,
            SENSOR,
            100,
        )
        .unwrap();
        let survey = reveal(
            &profile,
            ScanStage::Survey,
            ScanContext::Orbital,
            SENSOR,
            100,
        )
        .unwrap();
        let orbital = reveal(
            &profile,
            ScanStage::Detailed,
            ScanContext::Orbital,
            SENSOR,
            100,
        )
        .unwrap();
        let handheld = reveal(
            &profile,
            ScanStage::Detailed,
            ScanContext::Handheld,
            SENSOR,
            100,
        )
        .unwrap();
        assert!(detect.composition.is_none());
        assert!(survey.composition.is_none());
        assert!(survey.atmosphere.is_none());
        assert!(orbital.composition.is_some());
        assert_eq!(orbital.measurement, MeasurementMode::Estimated);
        assert_eq!(handheld.measurement, MeasurementMode::Measured);
        assert_eq!(
            orbital,
            reveal(
                &profile,
                ScanStage::Detailed,
                ScanContext::Orbital,
                SENSOR,
                100
            )
            .unwrap()
        );
    }

    #[test]
    fn scan_does_not_mutate_physics() {
        let catalog = catalog();
        let mut rt = runtime();
        let mut body = stellar_engine::physics::Body::new(TARGET, "test", Kind::Planet, 1.0, 1.0);
        body.position = Vec3d::new(0.0, 0.0, 10.0);
        let before = (
            body.position.x.to_bits(),
            body.position.y.to_bits(),
            body.position.z.to_bits(),
            body.velocity.x.to_bits(),
            body.velocity.y.to_bits(),
            body.velocity.z.to_bits(),
        );
        let sample = GateSample::new(
            body.id,
            Vec3d::ZERO,
            body.position,
            body.radius,
            Vec3d::new(0.0, 0.0, 1.0),
            100.0,
        );
        start_next(&mut rt, &catalog, 1);
        rt.advance(INSTRUMENT, &sample, 0.25, 2, &catalog).unwrap();
        let after = (
            body.position.x.to_bits(),
            body.position.y.to_bits(),
            body.position.z.to_bits(),
            body.velocity.x.to_bits(),
            body.velocity.y.to_bits(),
            body.velocity.z.to_bits(),
        );
        assert_eq!(before, after);
    }

    #[test]
    fn mid_detect_survey_detailed_roundtrip() {
        let catalog = catalog();
        for completed_count in 0..ScanStage::ALL.len() {
            let mut original = runtime();
            for index in 0..completed_count {
                complete_stage(
                    &mut original,
                    &catalog,
                    ScanStage::ALL[index],
                    index as u64 + 1,
                );
            }
            let stage = ScanStage::ALL[completed_count];
            start_next(&mut original, &catalog, 10);
            let dwell = catalog
                .stage_profile(SENSOR, stage)
                .unwrap()
                .dwell_nominal_s;
            original
                .advance(INSTRUMENT, &sample(), dwell * 0.5, 11, &catalog)
                .unwrap();
            let json = original.encode_snapshot(&catalog).unwrap();
            let mut restored = runtime();
            restored
                .restore_json(
                    &json,
                    SCANNING_SECTION_VERSION,
                    &identity(),
                    &[TARGET],
                    &[INSTRUMENT],
                    &catalog,
                )
                .unwrap();
            assert_eq!(
                restored.record(TARGET).unwrap().progress,
                original.record(TARGET).unwrap().progress
            );
            assert!(restored.session(INSTRUMENT).unwrap().state.is_paused());
            restored.resume(INSTRUMENT).unwrap();
            let first_events = original
                .advance(INSTRUMENT, &sample(), dwell * 0.5, 12, &catalog)
                .unwrap();
            let second_events = restored
                .advance(INSTRUMENT, &sample(), dwell * 0.5, 12, &catalog)
                .unwrap();
            assert_eq!(first_events, second_events);
            assert_eq!(original.snapshot(), restored.snapshot());
        }
    }

    #[test]
    fn load_rederives_readout_without_profile() {
        let catalog = catalog();
        let content = profile_content();
        let profile = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        let expected = reveal(
            &profile,
            ScanStage::Detailed,
            ScanContext::Orbital,
            SENSOR,
            100,
        )
        .unwrap();
        let mut rt = runtime();
        for (index, stage) in ScanStage::ALL.into_iter().enumerate() {
            complete_stage(&mut rt, &catalog, stage, index as u64 + 1);
        }
        let json = rt.encode_snapshot(&catalog).unwrap();
        assert!(!json.contains("surface_temp_k"));
        assert!(!json.contains("composition_class"));
        let decoded = ScanningSnapshot::decode_section(
            &json,
            SCANNING_SECTION_VERSION,
            &identity(),
            &[TARGET],
            &[INSTRUMENT],
            &catalog,
        )
        .unwrap();
        assert_eq!(decoded.records.len(), 1);
        let rederived = derive_scan_profile(42, 3, TARGET, Kind::Planet, &content).unwrap();
        assert_eq!(
            reveal(
                &rederived,
                ScanStage::Detailed,
                ScanContext::Orbital,
                SENSOR,
                100,
            )
            .unwrap(),
            expected
        );
    }

    #[test]
    fn records_and_sessions_have_stable_order() {
        let catalog = catalog();
        let mut rt = runtime();
        rt.start_next(OTHER_INSTRUMENT, OTHER_TARGET, SENSOR, 100, 1, &catalog)
            .unwrap();
        rt.start_next(INSTRUMENT, TARGET, SENSOR, 100, 2, &catalog)
            .unwrap();
        let snapshot = rt.snapshot();
        assert_eq!(
            snapshot
                .records
                .iter()
                .map(|record| record.target)
                .collect::<Vec<_>>(),
            vec![TARGET, OTHER_TARGET]
        );
        assert_eq!(
            snapshot
                .sessions
                .iter()
                .map(|session| session.instrument)
                .collect::<Vec<_>>(),
            vec![INSTRUMENT, OTHER_INSTRUMENT]
        );
    }

    #[test]
    fn corrupt_newer_mismatched_and_missing_target_sections_are_atomic() {
        let catalog = catalog();
        let mut live = runtime();
        start_next(&mut live, &catalog, 1);
        live.advance(INSTRUMENT, &sample(), 0.5, 2, &catalog)
            .unwrap();
        let before = live.snapshot();
        let json = live.encode_snapshot(&catalog).unwrap();

        let mut corrupt = before.clone();
        corrupt.records[0].progress.as_mut().unwrap().work_q32 = WORK_ONE + 1;
        assert!(
            live.restore_snapshot(corrupt, &identity(), &[TARGET], &[INSTRUMENT], &catalog,)
                .is_err()
        );
        assert_eq!(live.snapshot(), before);

        assert!(matches!(
            ScanningSnapshot::decode_section(
                &json,
                SCANNING_SECTION_VERSION + 1,
                &identity(),
                &[TARGET],
                &[INSTRUMENT],
                &catalog,
            ),
            Err(ScanSnapshotError::UnsupportedVersion { .. })
        ));
        assert!(matches!(
            ScanningSnapshot::decode_section(
                &json,
                SCANNING_SECTION_VERSION,
                &ScanContentIdentity::new(4, 42),
                &[TARGET],
                &[INSTRUMENT],
                &catalog,
            ),
            Err(ScanSnapshotError::ContentSpecMismatch)
        ));
        assert!(matches!(
            ScanningSnapshot::decode_section(
                &json,
                SCANNING_SECTION_VERSION,
                &identity(),
                &[],
                &[INSTRUMENT],
                &catalog,
            ),
            Err(ScanSnapshotError::MissingTarget(_))
        ));
        assert_eq!(live.snapshot(), before);
    }

    #[test]
    fn fixed_point_rounding_golden_vectors() {
        let quantum = 1.0 / WORK_ONE as f64;
        assert_eq!(work_increment_q32(quantum * 0.49, 1.0, 1.0).unwrap(), 0);
        assert_eq!(work_increment_q32(quantum * 0.5, 1.0, 1.0).unwrap(), 1);
        assert_eq!(work_increment_q32(quantum * 1.5, 1.0, 1.0).unwrap(), 2);
        assert_eq!(work_increment_q32(1.0, 1.0, 1.0).unwrap(), WORK_ONE);
        // Excess work saturates for completion and is not carried forward.
        assert_eq!(work_increment_q32(2.0, 1.0, 1.0).unwrap(), WORK_ONE);
    }

    #[test]
    fn sensor_and_profile_content_validation_is_loud() {
        let catalog = catalog();
        let mut stages = catalog.sensors[0].stages.clone();
        stages[1].gate_range_m = stages[0].gate_range_m;
        assert!(SensorProfile::new(SENSOR, stages).is_err());
        let mut bad_template = planet_template();
        bad_template.composition[0].fraction_ppm = 1;
        assert!(ProfileContent::new(vec![bad_template], Vec::new()).is_err());
    }
}
