//! Pure-Rust mining runtime core.
//!
//! This module owns game-side composition, cargo, prospecting knowledge, and
//! ejecta accounting. It deliberately does not mutate [`PhysicsWorld`](stellar_engine::physics::PhysicsWorld)
//! directly: [`MiningPhysics`] is the integration seam for the physics crate's
//! future atomic mass-transfer operation. A successful [`MiningRuntime::tick`]
//! asks that adapter to apply a [`MassLossEvent`] before committing the matching
//! game-side ledger changes.
//!
//! All maps which can affect iteration order are `BTreeMap`s. Random-looking
//! belt and scan values are stable integer hashes, not RNG-stream draws.

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fmt;

use stellar_engine::physics::{BodyId, Vec3d};

pub const DRILL_RATE_KG_S: f64 = 500.0;
pub const LASER_RATE_KG_S: f64 = 80.0;
pub const LASER_CAPTURE_FRACTION: f64 = 0.60;
pub const LASER_ENRICHMENT: f64 = 4.0;
pub const DEFAULT_MIN_RADIUS_M: f64 = 100.0;

pub const IRON_NICKEL: &str = "iron_nickel";
pub const PLATINUM_GROUP: &str = "platinum_group";
pub const WATER_ICE: &str = "water_ice";
pub const ORGANICS: &str = "organics";
pub const SILICATE: &str = "silicate";

pub type ResourceId = String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PauseReason {
    HoldFull,
    NoTarget(String),
    Depleted(BodyId),
    RadiusFloor(BodyId),
    OutOfRange,
    InvalidGate,
    PowerUnavailable,
    NotAttached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MiningError {
    InvalidTimestep,
    InvalidContent(String),
    InvalidIntent(String),
    MissingBody(BodyId),
    MissingAsteroid(BodyId),
    MissingResource(String),
    CompositionMismatch(BodyId),
    ShipMassMismatch,
    PhysicsRejected(String),
    Paused(PauseReason),
}

impl fmt::Display for MiningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimestep => write!(f, "mining timestep must be finite and positive"),
            Self::InvalidContent(message) => write!(f, "invalid mining content: {message}"),
            Self::InvalidIntent(message) => write!(f, "invalid mining intent: {message}"),
            Self::MissingBody(id) => write!(f, "physics body {id:?} is missing"),
            Self::MissingAsteroid(id) => write!(f, "mining state for {id:?} is missing"),
            Self::MissingResource(id) => write!(f, "resource {id:?} is not in the catalog"),
            Self::CompositionMismatch(id) => {
                write!(f, "composition and physics mass disagree for {id:?}")
            }
            Self::ShipMassMismatch => write!(f, "ship mass and dry mass plus cargo disagree"),
            Self::PhysicsRejected(message) => {
                write!(f, "physics rejected mass transfer: {message}")
            }
            Self::Paused(reason) => write!(f, "mining paused: {reason:?}"),
        }
    }
}

impl std::error::Error for MiningError {}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mineralogy {
    C,
    S,
    M,
}

impl Mineralogy {
    pub fn id(self) -> &'static str {
        match self {
            Self::C => "C",
            Self::S => "S",
            Self::M => "M",
        }
    }

    /// Deliberately uncertain classification probabilities. None of these
    /// probabilities is an exact-class assertion.
    fn probabilities(self) -> [f64; 3] {
        match self {
            Self::C => [0.70, 0.20, 0.10],
            Self::S => [0.20, 0.70, 0.10],
            Self::M => [0.10, 0.20, 0.70],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResourceSpec {
    pub cargo_density_kg_m3: f64,
    pub source_density_kg_m3: f64,
}

impl ResourceSpec {
    pub fn new(cargo_density_kg_m3: f64, source_density_kg_m3: f64) -> Self {
        Self {
            cargo_density_kg_m3,
            source_density_kg_m3,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResourceCatalog {
    pub resources: BTreeMap<ResourceId, ResourceSpec>,
}

impl ResourceCatalog {
    pub fn standard() -> Self {
        let resources = BTreeMap::from([
            (IRON_NICKEL.to_string(), ResourceSpec::new(7_800.0, 7_800.0)),
            (
                PLATINUM_GROUP.to_string(),
                ResourceSpec::new(15_000.0, 15_000.0),
            ),
            (WATER_ICE.to_string(), ResourceSpec::new(920.0, 920.0)),
            (ORGANICS.to_string(), ResourceSpec::new(1_200.0, 1_200.0)),
            (SILICATE.to_string(), ResourceSpec::new(2_700.0, 2_700.0)),
        ]);
        Self { resources }
    }

    pub fn resource(&self, id: &str) -> Result<&ResourceSpec, MiningError> {
        self.resources
            .get(id)
            .ok_or_else(|| MiningError::MissingResource(id.to_string()))
    }

    pub fn validate(&self) -> Result<(), MiningError> {
        if self.resources.is_empty() {
            return Err(MiningError::InvalidContent(
                "resource catalog is empty".to_string(),
            ));
        }
        for (id, spec) in &self.resources {
            if id.is_empty() {
                return Err(MiningError::InvalidContent(
                    "resource id cannot be empty".to_string(),
                ));
            }
            if !spec.cargo_density_kg_m3.is_finite() || spec.cargo_density_kg_m3 <= 0.0 {
                return Err(MiningError::InvalidContent(format!(
                    "resource {id} has invalid cargo density"
                )));
            }
            if !spec.source_density_kg_m3.is_finite() || spec.source_density_kg_m3 <= 0.0 {
                return Err(MiningError::InvalidContent(format!(
                    "resource {id} has invalid source density"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScanSpec {
    pub passive_range_m: f64,
    pub active_range_m: f64,
    pub active_dwell_s: f64,
    pub assay_dwell_s: f64,
    pub sigma_initial_fraction: f64,
    pub sigma_min_fraction: f64,
    pub sigma_floor_kg: f64,
    /// Direct assay is only permitted when content explicitly opts in.
    pub allow_direct_assay: bool,
}

impl Default for ScanSpec {
    fn default() -> Self {
        Self {
            passive_range_m: 1.0e6,
            active_range_m: 2.0e4,
            active_dwell_s: 10.0,
            assay_dwell_s: 60.0,
            sigma_initial_fraction: 0.25,
            sigma_min_fraction: 0.01,
            sigma_floor_kg: 1.0e-6,
            allow_direct_assay: false,
        }
    }
}

impl ScanSpec {
    fn validate(&self) -> Result<(), MiningError> {
        let positive = [
            self.passive_range_m,
            self.active_range_m,
            self.active_dwell_s,
            self.assay_dwell_s,
            self.sigma_floor_kg,
        ];
        if positive.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return Err(MiningError::InvalidContent(
                "scan ranges, dwells, and sigma floor must be positive".to_string(),
            ));
        }
        if !self.sigma_initial_fraction.is_finite()
            || self.sigma_initial_fraction < 0.0
            || !self.sigma_min_fraction.is_finite()
            || self.sigma_min_fraction <= 0.0
        {
            return Err(MiningError::InvalidContent(
                "remote scan sigma fractions are invalid".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BeltConfig {
    pub semi_major_axis_min_m: f64,
    pub semi_major_axis_max_m: f64,
}

impl Default for BeltConfig {
    fn default() -> Self {
        Self {
            semi_major_axis_min_m: 4.20e8,
            semi_major_axis_max_m: 4.60e8,
        }
    }
}

impl BeltConfig {
    fn validate(&self) -> Result<(), MiningError> {
        if !self.semi_major_axis_min_m.is_finite()
            || !self.semi_major_axis_max_m.is_finite()
            || self.semi_major_axis_min_m <= 0.0
            || self.semi_major_axis_max_m <= self.semi_major_axis_min_m
        {
            return Err(MiningError::InvalidContent(
                "belt semi-major-axis band is invalid".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiningContent {
    pub content_version: u32,
    pub system_seed: u64,
    pub resources: ResourceCatalog,
    pub drill_rate_kg_s: f64,
    pub laser_rate_kg_s: f64,
    pub laser_capture_fraction: f64,
    pub laser_enrichment: f64,
    pub min_radius_m: f64,
    pub scan: ScanSpec,
    pub belt: BeltConfig,
}

impl Default for MiningContent {
    fn default() -> Self {
        Self {
            content_version: 1,
            system_seed: 42,
            resources: ResourceCatalog::standard(),
            drill_rate_kg_s: DRILL_RATE_KG_S,
            laser_rate_kg_s: LASER_RATE_KG_S,
            laser_capture_fraction: LASER_CAPTURE_FRACTION,
            laser_enrichment: LASER_ENRICHMENT,
            min_radius_m: DEFAULT_MIN_RADIUS_M,
            scan: ScanSpec::default(),
            belt: BeltConfig::default(),
        }
    }
}

impl MiningContent {
    pub fn validate(&self) -> Result<(), MiningError> {
        self.resources.validate()?;
        self.scan.validate()?;
        self.belt.validate()?;
        if !self.drill_rate_kg_s.is_finite() || self.drill_rate_kg_s <= 0.0 {
            return Err(MiningError::InvalidContent(
                "drill rate must be positive".to_string(),
            ));
        }
        if !self.laser_rate_kg_s.is_finite() || self.laser_rate_kg_s <= 0.0 {
            return Err(MiningError::InvalidContent(
                "laser rate must be positive".to_string(),
            ));
        }
        if !self.laser_capture_fraction.is_finite()
            || self.laser_capture_fraction <= 0.0
            || self.laser_capture_fraction > 1.0
        {
            return Err(MiningError::InvalidContent(
                "laser capture fraction must be in (0, 1]".to_string(),
            ));
        }
        if !self.laser_enrichment.is_finite() || self.laser_enrichment <= 0.0 {
            return Err(MiningError::InvalidContent(
                "laser enrichment must be positive".to_string(),
            ));
        }
        if !self.min_radius_m.is_finite() || self.min_radius_m <= 0.0 {
            return Err(MiningError::InvalidContent(
                "minimum source radius must be positive".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CargoHold {
    /// Resource masses in kg. Volume is always derived from the catalog.
    pub contents: BTreeMap<ResourceId, f64>,
    pub capacity_mass_kg: f64,
    pub capacity_volume_m3: f64,
}

impl Default for CargoHold {
    fn default() -> Self {
        Self {
            contents: BTreeMap::new(),
            capacity_mass_kg: 1.0e8,
            capacity_volume_m3: 2.0e4,
        }
    }
}

impl CargoHold {
    pub fn new(capacity_mass_kg: f64, capacity_volume_m3: f64) -> Result<Self, MiningError> {
        if !capacity_mass_kg.is_finite()
            || !capacity_volume_m3.is_finite()
            || capacity_mass_kg < 0.0
            || capacity_volume_m3 < 0.0
        {
            return Err(MiningError::InvalidContent(
                "cargo capacities must be finite and non-negative".to_string(),
            ));
        }
        Ok(Self {
            contents: BTreeMap::new(),
            capacity_mass_kg,
            capacity_volume_m3,
        })
    }

    pub fn mass_kg(&self) -> f64 {
        sum_masses(&self.contents)
    }

    pub fn volume_m3(&self, catalog: &ResourceCatalog) -> Result<f64, MiningError> {
        let mut volume = 0.0;
        for (id, mass) in &self.contents {
            if !mass.is_finite() || *mass < 0.0 {
                return Err(MiningError::InvalidContent(format!(
                    "cargo resource {id} has invalid mass"
                )));
            }
            volume += mass / catalog.resource(id)?.cargo_density_kg_m3;
        }
        if !volume.is_finite() {
            return Err(MiningError::InvalidContent(
                "cargo volume is not finite".to_string(),
            ));
        }
        Ok(volume)
    }

    pub fn free_mass_kg(&self) -> f64 {
        (self.capacity_mass_kg - self.mass_kg()).max(0.0)
    }

    pub fn free_volume_m3(&self, catalog: &ResourceCatalog) -> Result<f64, MiningError> {
        Ok((self.capacity_volume_m3 - self.volume_m3(catalog)?).max(0.0))
    }

    pub fn validate(&self, catalog: &ResourceCatalog) -> Result<(), MiningError> {
        if !self.capacity_mass_kg.is_finite()
            || !self.capacity_volume_m3.is_finite()
            || self.capacity_mass_kg < 0.0
            || self.capacity_volume_m3 < 0.0
        {
            return Err(MiningError::InvalidContent(
                "cargo capacities are invalid".to_string(),
            ));
        }
        let mass = self.mass_kg();
        let volume = self.volume_m3(catalog)?;
        if !mass.is_finite() || !volume.is_finite() {
            return Err(MiningError::InvalidContent(
                "cargo totals are not finite".to_string(),
            ));
        }
        let mass_tolerance = 1.0e-12 * mass.abs().max(self.capacity_mass_kg).max(1.0);
        let volume_tolerance = 1.0e-12 * volume.abs().max(self.capacity_volume_m3).max(1.0);
        if mass > self.capacity_mass_kg + mass_tolerance
            || volume > self.capacity_volume_m3 + volume_tolerance
        {
            return Err(MiningError::InvalidContent(
                "cargo exceeds a hold capacity".to_string(),
            ));
        }
        Ok(())
    }

    /// Add a complete captured vector atomically. No entry is changed if the
    /// resulting hold would exceed either limit or contain invalid data.
    pub fn add(
        &mut self,
        captured: &BTreeMap<ResourceId, f64>,
        catalog: &ResourceCatalog,
    ) -> Result<(), MiningError> {
        let mut contents = self.contents.clone();
        for (id, mass) in captured {
            if !mass.is_finite() || *mass < 0.0 {
                return Err(MiningError::InvalidContent(format!(
                    "captured resource {id} has invalid mass"
                )));
            }
            catalog.resource(id)?;
            *contents.entry(id.clone()).or_insert(0.0) += *mass;
        }
        let candidate = Self {
            contents,
            capacity_mass_kg: self.capacity_mass_kg,
            capacity_volume_m3: self.capacity_volume_m3,
        };
        candidate.validate(catalog)?;
        *self = candidate;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShipMiningState {
    pub dry_mass_kg: f64,
    pub cargo: CargoHold,
}

impl Default for ShipMiningState {
    fn default() -> Self {
        Self {
            dry_mass_kg: 1.5e9,
            cargo: CargoHold::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EjectaSink {
    pub mass_kg: f64,
    /// Absolute-frame momentum in kg m/s.
    pub momentum: Vec3d,
}

impl Default for EjectaSink {
    fn default() -> Self {
        Self {
            mass_kg: 0.0,
            momentum: Vec3d::ZERO,
        }
    }
}

impl EjectaSink {
    fn validate(&self) -> Result<(), MiningError> {
        if !self.mass_kg.is_finite() || self.mass_kg < 0.0 || !vec_finite(self.momentum) {
            return Err(MiningError::InvalidContent(
                "ejecta sink is invalid".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub mean_kg: f64,
    pub sigma_kg: f64,
    pub quality: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PassiveClassification {
    /// Ordered as C, S, M in the corresponding `Mineralogy` map entries.
    pub probabilities: BTreeMap<Mineralogy, f64>,
    pub density_mean_kg_m3: f64,
    pub density_sigma_kg_m3: f64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProspectingTier {
    Passive,
    Active,
    ContactAssay,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProspectingRecord {
    pub tier: ProspectingTier,
    pub dwell_s: f64,
    pub quality: u8,
    pub observation_step: u64,
    pub estimates: BTreeMap<ResourceId, Estimate>,
    pub exact: bool,
    pub passive: Option<PassiveClassification>,
    pub confirmed_depleted: bool,
}

impl Default for ProspectingRecord {
    fn default() -> Self {
        Self {
            tier: ProspectingTier::Passive,
            dwell_s: 0.0,
            quality: 0,
            observation_step: 0,
            estimates: BTreeMap::new(),
            exact: false,
            passive: None,
            confirmed_depleted: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AsteroidMiningState {
    pub body_id: BodyId,
    pub mineralogy: Mineralogy,
    pub mineable: bool,
    pub initial_mass_kg: f64,
    pub initial_remaining: BTreeMap<ResourceId, f64>,
    pub remaining: BTreeMap<ResourceId, f64>,
    pub scan: ProspectingRecord,
    pub depleted: bool,
    pub mined_total_kg: f64,
}

impl AsteroidMiningState {
    pub fn new(
        body_id: BodyId,
        mineralogy: Mineralogy,
        initial_mass_kg: f64,
        remaining: BTreeMap<ResourceId, f64>,
    ) -> Result<Self, MiningError> {
        validate_mass_values(&remaining)?;
        if !initial_mass_kg.is_finite()
            || initial_mass_kg <= 0.0
            || !close(sum_masses(&remaining), initial_mass_kg)
        {
            return Err(MiningError::CompositionMismatch(body_id));
        }
        Ok(Self {
            body_id,
            mineralogy,
            mineable: true,
            initial_mass_kg,
            initial_remaining: remaining.clone(),
            remaining,
            scan: ProspectingRecord::default(),
            depleted: false,
            mined_total_kg: 0.0,
        })
    }

    pub fn from_belt(composition: &BeltComposition) -> Self {
        Self {
            body_id: composition.body_id,
            mineralogy: composition.mineralogy,
            mineable: true,
            initial_mass_kg: composition.mass_kg,
            initial_remaining: composition.remaining.clone(),
            remaining: composition.remaining.clone(),
            scan: ProspectingRecord::default(),
            depleted: false,
            mined_total_kg: 0.0,
        }
    }

    pub fn validate(&self, catalog: &ResourceCatalog) -> Result<(), MiningError> {
        if !self.initial_mass_kg.is_finite() || self.initial_mass_kg <= 0.0 {
            return Err(MiningError::InvalidContent(format!(
                "asteroid {id:?} has invalid initial mass",
                id = self.body_id
            )));
        }
        validate_mass_map(&self.initial_remaining, catalog)?;
        validate_mass_map(&self.remaining, catalog)?;
        let initial_total = sum_masses(&self.initial_remaining);
        if !close(initial_total, self.initial_mass_kg) {
            return Err(MiningError::CompositionMismatch(self.body_id));
        }
        if !self.mined_total_kg.is_finite() || self.mined_total_kg < 0.0 {
            return Err(MiningError::InvalidContent(format!(
                "asteroid {id:?} has invalid mined total",
                id = self.body_id
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MiningState {
    pub asteroids: BTreeMap<BodyId, AsteroidMiningState>,
    pub ship: ShipMiningState,
    pub ejecta: EjectaSink,
    /// Current prospecting operation. Changing targets resets the new target's
    /// record rather than mixing dwell or estimates between bodies.
    pub prospecting_target: Option<BodyId>,
}

impl MiningState {
    pub fn validate(&self, catalog: &ResourceCatalog) -> Result<(), MiningError> {
        if !self.ship.dry_mass_kg.is_finite() || self.ship.dry_mass_kg < 0.0 {
            return Err(MiningError::InvalidContent(
                "ship dry mass is invalid".to_string(),
            ));
        }
        self.ship.cargo.validate(catalog)?;
        self.ejecta.validate()?;
        for asteroid in self.asteroids.values() {
            asteroid.validate(catalog)?;
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PhysicsBodySnapshot {
    pub mass_kg: f64,
    pub radius_m: f64,
    pub position: Vec3d,
    pub velocity: Vec3d,
}

impl PhysicsBodySnapshot {
    fn validate(&self) -> Result<(), MiningError> {
        if !self.mass_kg.is_finite()
            || self.mass_kg <= 0.0
            || !self.radius_m.is_finite()
            || self.radius_m <= 0.0
            || !vec_finite(self.position)
            || !vec_finite(self.velocity)
        {
            return Err(MiningError::InvalidContent(
                "physics body snapshot is invalid".to_string(),
            ));
        }
        Ok(())
    }
}

/// The physics side of the mining transaction.
///
/// `apply_mass_loss` must be atomic: either all of the event's source/ship
/// mass, radius, velocity, and cache changes happen, or none do. The mining
/// runtime calls it before changing composition or cargo ledgers.
pub trait MiningPhysics {
    fn body(&self, id: BodyId) -> Option<PhysicsBodySnapshot>;
    fn apply_mass_loss(&mut self, event: &MassLossEvent) -> Result<(), MiningError>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct MassLossEvent {
    pub source: BodyId,
    pub ship: BodyId,
    /// Total resource vector removed from the source (D).
    pub excavated: BTreeMap<ResourceId, f64>,
    /// Resource vector added to ship cargo (C).
    pub captured: BTreeMap<ResourceId, f64>,
    /// Resource vector sent to the ejecta sink (V).
    pub vented: BTreeMap<ResourceId, f64>,
    pub excavated_mass_kg: f64,
    pub captured_mass_kg: f64,
    pub vented_mass_kg: f64,
    /// Harmonic density of the actual excavated mix, using source densities.
    pub excavation_density_kg_m3: f64,
    /// Radius resulting from the volume rule; physics must use this value.
    pub source_radius_after_m: f64,
    /// Absolute vent velocity. Defaults to source velocity when not overridden.
    pub vent_velocity: Vec3d,
    pub actual_on_time_s: f64,
}

impl MassLossEvent {
    pub fn validate(&self) -> Result<(), MiningError> {
        if self.source == self.ship {
            return Err(MiningError::InvalidIntent(
                "source and ship must differ".to_string(),
            ));
        }
        validate_mass_values(&self.excavated)?;
        validate_mass_values(&self.captured)?;
        validate_mass_values(&self.vented)?;
        let d = sum_masses(&self.excavated);
        let c = sum_masses(&self.captured);
        let v = sum_masses(&self.vented);
        if !close(d, self.excavated_mass_kg)
            || !close(c, self.captured_mass_kg)
            || !close(v, self.vented_mass_kg)
            || !close(d, c + v)
            || d <= 0.0
        {
            return Err(MiningError::InvalidContent(
                "mass-loss event totals are inconsistent".to_string(),
            ));
        }
        let mut ids = BTreeMap::<ResourceId, ()>::new();
        for id in self
            .excavated
            .keys()
            .chain(self.captured.keys())
            .chain(self.vented.keys())
        {
            ids.insert(id.clone(), ());
        }
        for id in ids.keys() {
            let x = self.excavated.get(id).copied().unwrap_or(0.0);
            let c = self.captured.get(id).copied().unwrap_or(0.0);
            let v = self.vented.get(id).copied().unwrap_or(0.0);
            if !close(x, c + v) {
                return Err(MiningError::InvalidContent(format!(
                    "mass-loss event resource {id} is inconsistent"
                )));
            }
        }
        if !self.excavation_density_kg_m3.is_finite()
            || self.excavation_density_kg_m3 <= 0.0
            || !self.source_radius_after_m.is_finite()
            || self.source_radius_after_m <= 0.0
            || !self.actual_on_time_s.is_finite()
            || self.actual_on_time_s < 0.0
            || !vec_finite(self.vent_velocity)
        {
            return Err(MiningError::InvalidContent(
                "mass-loss event contains invalid physics values".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExtractionPlan {
    pub event: MassLossEvent,
    pub remaining_before: BTreeMap<ResourceId, f64>,
    pub remaining_after: BTreeMap<ResourceId, f64>,
    pub cargo_before: BTreeMap<ResourceId, f64>,
    pub cargo_after: BTreeMap<ResourceId, f64>,
    pub depleted: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MiningTool {
    Drill,
    Laser,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiningIntent {
    pub ship: BodyId,
    pub target: BodyId,
    pub tool: MiningTool,
    /// Required for laser; ignored for drill.
    pub target_resource: Option<ResourceId>,
    /// Optional explicit absolute vent velocity. `None` means source velocity.
    pub vent_velocity: Option<Vec3d>,
}

impl MiningIntent {
    pub fn drill(ship: BodyId, target: BodyId) -> Self {
        Self {
            ship,
            target,
            tool: MiningTool::Drill,
            target_resource: None,
            vent_velocity: None,
        }
    }

    pub fn laser(ship: BodyId, target: BodyId, target_resource: impl Into<ResourceId>) -> Self {
        Self {
            ship,
            target,
            tool: MiningTool::Laser,
            target_resource: Some(target_resource.into()),
            vent_velocity: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MiningEvent {
    Paused(PauseReason),
    MassLoss(MassLossEvent),
    Depleted(BodyId),
    ProspectingCompleted {
        body_id: BodyId,
        tier: ProspectingTier,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProspectingIntent {
    pub target: BodyId,
    pub tier: ProspectingTier,
    /// Active-scan quality in [0, 100]. It is explicit input, not wall time.
    pub quality: u8,
}

impl ProspectingIntent {
    pub fn passive(target: BodyId) -> Self {
        Self {
            target,
            tier: ProspectingTier::Passive,
            quality: 0,
        }
    }

    pub fn active(target: BodyId, quality: u8) -> Self {
        Self {
            target,
            tier: ProspectingTier::Active,
            quality,
        }
    }

    pub fn assay(target: BodyId) -> Self {
        Self {
            target,
            tier: ProspectingTier::ContactAssay,
            quality: 100,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProspectingContext {
    /// Centre-to-centre distance in the barycentric f64 frame.
    pub distance_m: f64,
    /// Current true density supplied by physics; never cached in mining state.
    pub density_kg_m3: f64,
    /// Current physics radius, used only for assay depletion confirmation.
    pub radius_m: f64,
    pub station_keeping: bool,
    pub attached: bool,
    pub power_available: bool,
}

impl ProspectingContext {
    pub fn new(distance_m: f64, density_kg_m3: f64, radius_m: f64) -> Self {
        Self {
            distance_m,
            density_kg_m3,
            radius_m,
            station_keeping: true,
            attached: false,
            power_available: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BeltComposition {
    pub body_id: BodyId,
    pub mineralogy: Mineralogy,
    pub density_kg_m3: f64,
    pub mass_kg: f64,
    pub fractions: BTreeMap<ResourceId, f64>,
    pub remaining: BTreeMap<ResourceId, f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiningRuntime {
    pub state: MiningState,
    pub content: MiningContent,
}

impl Default for MiningRuntime {
    fn default() -> Self {
        Self {
            state: MiningState::default(),
            content: MiningContent::default(),
        }
    }
}

impl MiningRuntime {
    pub fn new(content: MiningContent) -> Result<Self, MiningError> {
        content.validate()?;
        Ok(Self {
            state: MiningState::default(),
            content,
        })
    }

    pub fn insert_asteroid(&mut self, asteroid: AsteroidMiningState) -> Result<(), MiningError> {
        asteroid.validate(&self.content.resources)?;
        if self.state.asteroids.contains_key(&asteroid.body_id) {
            return Err(MiningError::InvalidIntent(format!(
                "asteroid {:?} already exists",
                asteroid.body_id
            )));
        }
        self.state.asteroids.insert(asteroid.body_id, asteroid);
        Ok(())
    }

    /// Generate and register one asteroid without touching any other body's
    /// composition. The caller remains responsible for adding the matching
    /// physics body using `composition.mass_kg` and the supplied radius.
    pub fn generate_belt_asteroid(
        &mut self,
        body_id: BodyId,
        semi_major_axis_m: f64,
        radius_m: f64,
    ) -> Result<BeltComposition, MiningError> {
        let composition =
            generate_belt_composition(&self.content, body_id, semi_major_axis_m, radius_m)?;
        if self.state.asteroids.contains_key(&body_id) {
            return Err(MiningError::InvalidIntent(format!(
                "asteroid {body_id:?} already exists"
            )));
        }
        self.state
            .asteroids
            .insert(body_id, AsteroidMiningState::from_belt(&composition));
        Ok(composition)
    }

    /// Read-only extraction planning. No physics or mining state is mutated.
    pub fn plan_extraction<P: MiningPhysics>(
        &self,
        physics: &P,
        intent: &MiningIntent,
        h: f64,
    ) -> Result<ExtractionPlan, MiningError> {
        if !h.is_finite() || h <= 0.0 {
            return Err(MiningError::InvalidTimestep);
        }
        if intent.ship == intent.target {
            return Err(MiningError::InvalidIntent(
                "source and ship must differ".to_string(),
            ));
        }
        self.content.validate()?;
        self.state.validate(&self.content.resources)?;

        let source = physics
            .body(intent.target)
            .ok_or(MiningError::MissingBody(intent.target))?;
        let ship = physics
            .body(intent.ship)
            .ok_or(MiningError::MissingBody(intent.ship))?;
        source.validate()?;
        ship.validate()?;

        let asteroid = self
            .state
            .asteroids
            .get(&intent.target)
            .ok_or(MiningError::MissingAsteroid(intent.target))?;
        if !asteroid.mineable || asteroid.depleted {
            return Err(MiningError::Paused(PauseReason::Depleted(intent.target)));
        }
        let remaining_total = sum_masses(&asteroid.remaining);
        if !close(remaining_total, source.mass_kg) {
            return Err(MiningError::CompositionMismatch(intent.target));
        }
        let cargo_mass = self.state.ship.cargo.mass_kg();
        let expected_ship_mass = self.state.ship.dry_mass_kg + cargo_mass;
        if !close(expected_ship_mass, ship.mass_kg) {
            return Err(MiningError::ShipMassMismatch);
        }
        if source.radius_m <= self.content.min_radius_m {
            return Err(MiningError::Paused(PauseReason::RadiusFloor(intent.target)));
        }

        let cargo = &self.state.ship.cargo;
        let free_mass = cargo.free_mass_kg();
        let free_volume = cargo.free_volume_m3(&self.content.resources)?;
        if free_mass <= 0.0 || free_volume <= 0.0 {
            return Err(MiningError::Paused(PauseReason::HoldFull));
        }

        let (rate, capture_fraction) = match intent.tool {
            MiningTool::Drill => (self.content.drill_rate_kg_s, 1.0),
            MiningTool::Laser => (
                self.content.laser_rate_kg_s,
                self.content.laser_capture_fraction,
            ),
        };
        let requested = rate * h;
        if !requested.is_finite() || requested <= 0.0 {
            return Err(MiningError::InvalidTimestep);
        }

        let mut weights = BTreeMap::<ResourceId, f64>::new();
        for (id, mass) in &asteroid.remaining {
            if *mass > 0.0 {
                weights.insert(id.clone(), *mass);
            }
        }
        if intent.tool == MiningTool::Laser {
            let target_id = intent.target_resource.clone().unwrap_or_default();
            let target_mass = asteroid.remaining.get(&target_id).copied().unwrap_or(0.0);
            if target_id.is_empty() || target_mass <= 0.0 {
                return Err(MiningError::Paused(PauseReason::NoTarget(target_id)));
            }
            let enriched = target_mass * self.content.laser_enrichment;
            if !enriched.is_finite() {
                return Err(MiningError::InvalidContent(
                    "laser enrichment produced a non-finite weight".to_string(),
                ));
            }
            weights.insert(target_id, enriched);
        }
        let total_weight = sum_masses(&weights);
        if !total_weight.is_finite() || total_weight <= 0.0 {
            return Err(MiningError::Paused(PauseReason::NoTarget(String::new())));
        }

        // Draw first, clamp scarce resources independently, and do not
        // redistribute a shortage during this substep.
        let mut excavated = BTreeMap::<ResourceId, f64>::new();
        for (id, weight) in &weights {
            let proposed = requested * weight / total_weight;
            let available = asteroid.remaining.get(id).copied().unwrap_or(0.0);
            let mass = proposed.min(available);
            if mass > 0.0 {
                excavated.insert(id.clone(), mass);
            }
        }
        if sum_masses(&excavated) <= 0.0 {
            return Err(MiningError::Paused(PauseReason::NoTarget(
                intent.target_resource.clone().unwrap_or_default(),
            )));
        }

        let mut captured = BTreeMap::<ResourceId, f64>::new();
        for (id, mass) in &excavated {
            let mass = mass * capture_fraction;
            if mass > 0.0 {
                captured.insert(id.clone(), mass);
            }
        }
        let captured_total = sum_masses(&captured);
        if captured_total <= 0.0 {
            return Err(MiningError::Paused(PauseReason::HoldFull));
        }
        let mut captured_volume = 0.0;
        for (id, mass) in &captured {
            captured_volume += mass / self.content.resources.resource(id)?.cargo_density_kg_m3;
        }

        // Both hold limits scale the complete resource vector. In particular,
        // laser vent mass is not counted against cargo capacity.
        let mut scale = 1.0_f64;
        if captured_total > free_mass {
            scale = scale.min(free_mass / captured_total);
        }
        if captured_volume > free_volume {
            scale = scale.min(free_volume / captured_volume);
        }
        if !scale.is_finite() || scale <= 0.0 {
            return Err(MiningError::Paused(PauseReason::HoldFull));
        }
        let (mut excavated, mut captured, mut vented) =
            scale_extraction(&excavated, &captured, scale);

        // Radius-floor allowance is a second uniform scale, never an
        // independent radius clamp after a transfer.
        let density = excavation_density(&excavated, &self.content.resources)?;
        let source_volume = sphere_volume(source.radius_m)?;
        let floor_volume = sphere_volume(self.content.min_radius_m)?;
        let allowance = source_volume - floor_volume;
        if !allowance.is_finite() || allowance <= 0.0 {
            return Err(MiningError::Paused(PauseReason::RadiusFloor(intent.target)));
        }
        let removed_volume = sum_masses(&excavated) / density;
        if removed_volume > allowance {
            let radius_scale = allowance / removed_volume;
            if !radius_scale.is_finite() || radius_scale <= 0.0 {
                return Err(MiningError::Paused(PauseReason::RadiusFloor(intent.target)));
            }
            (excavated, captured, vented) = scale_extraction(&excavated, &captured, radius_scale);
        }

        let excavated_mass = sum_masses(&excavated);
        let captured_mass = sum_masses(&captured);
        let vented_mass = sum_masses(&vented);
        if excavated_mass <= 0.0 || excavated_mass >= source.mass_kg {
            return Err(MiningError::Paused(PauseReason::RadiusFloor(intent.target)));
        }
        let density = excavation_density(&excavated, &self.content.resources)?;
        let mut source_radius_after =
            radius_after_volume(source.radius_m, excavated_mass / density)?;
        if source_radius_after < self.content.min_radius_m {
            // Permit only a rounding-scale discrepancy at the exact floor.
            let tolerance = 1.0e-12 * self.content.min_radius_m;
            if self.content.min_radius_m - source_radius_after > tolerance {
                return Err(MiningError::Paused(PauseReason::RadiusFloor(intent.target)));
            }
            source_radius_after = self.content.min_radius_m;
        }
        let actual_on_time_s = excavated_mass / rate;
        let vent_velocity = intent.vent_velocity.unwrap_or(source.velocity);
        if !actual_on_time_s.is_finite() || !vec_finite(vent_velocity) {
            return Err(MiningError::InvalidIntent(
                "extraction produced invalid timing or vent velocity".to_string(),
            ));
        }

        let event = MassLossEvent {
            source: intent.target,
            ship: intent.ship,
            excavated,
            captured,
            vented,
            excavated_mass_kg: excavated_mass,
            captured_mass_kg: captured_mass,
            vented_mass_kg: vented_mass,
            excavation_density_kg_m3: density,
            source_radius_after_m: source_radius_after,
            vent_velocity,
            actual_on_time_s,
        };
        event.validate()?;

        let mut remaining_after = asteroid.remaining.clone();
        for (id, mass) in &event.excavated {
            let old = remaining_after.get(id).copied().unwrap_or(0.0);
            let new = old - mass;
            let tolerance = 1.0e-12 * old.abs().max(1.0);
            if new < -tolerance {
                return Err(MiningError::CompositionMismatch(intent.target));
            }
            remaining_after.insert(id.clone(), new.max(0.0));
        }
        let mut cargo_after = cargo.clone();
        cargo_after.add(&event.captured, &self.content.resources)?;
        if !asteroid.mined_total_kg.is_finite()
            || !(asteroid.mined_total_kg + excavated_mass).is_finite()
            || !(self.state.ejecta.mass_kg + vented_mass).is_finite()
        {
            return Err(MiningError::InvalidContent(
                "mining audit counter would overflow".to_string(),
            ));
        }
        let depleted = depletion_predicate(
            asteroid,
            &remaining_after,
            source_radius_after,
            self.content.min_radius_m,
        );

        Ok(ExtractionPlan {
            event,
            remaining_before: asteroid.remaining.clone(),
            remaining_after,
            cargo_before: cargo.contents.clone(),
            cargo_after: cargo_after.contents,
            depleted,
        })
    }

    /// Execute one fixed substep. There is deliberately no frame-sized loop:
    /// callers invoke this once after each completed physics substep.
    pub fn tick<P: MiningPhysics>(
        &mut self,
        physics: &mut P,
        intent: MiningIntent,
        h: f64,
    ) -> Result<Vec<MiningEvent>, MiningError> {
        let plan = match self.plan_extraction(physics, &intent, h) {
            Ok(plan) => plan,
            Err(MiningError::Paused(reason)) => {
                return Ok(vec![MiningEvent::Paused(reason)]);
            }
            Err(error) => return Err(error),
        };
        physics.apply_mass_loss(&plan.event)?;
        self.commit_plan(&plan);
        let mut events = vec![MiningEvent::MassLoss(plan.event.clone())];
        if plan.depleted {
            events.push(MiningEvent::Depleted(intent.target));
        }
        Ok(events)
    }

    fn commit_plan(&mut self, plan: &ExtractionPlan) {
        let asteroid = self
            .state
            .asteroids
            .get_mut(&plan.event.source)
            .expect("planned asteroid disappeared");
        debug_assert_eq!(asteroid.remaining, plan.remaining_before);
        debug_assert_eq!(self.state.ship.cargo.contents, plan.cargo_before);
        asteroid.remaining = plan.remaining_after.clone();
        asteroid.mined_total_kg += plan.event.excavated_mass_kg;
        asteroid.depleted |= plan.depleted;
        self.state.ship.cargo.contents = plan.cargo_after.clone();
        self.state.ejecta.mass_kg += plan.event.vented_mass_kg;
        self.state.ejecta.momentum += plan.event.vent_velocity * plan.event.vented_mass_kg;
    }

    /// Advance one prospecting operation. Scanning never changes composition,
    /// cargo, ejecta, or physics state.
    pub fn prospect(
        &mut self,
        intent: ProspectingIntent,
        context: ProspectingContext,
        h: f64,
        step_count: u64,
    ) -> Result<Vec<MiningEvent>, MiningError> {
        if !h.is_finite() || h < 0.0 {
            return Err(MiningError::InvalidTimestep);
        }
        self.content.validate()?;
        if intent.quality > 100 {
            return Err(MiningError::InvalidIntent(
                "scan quality must be in [0, 100]".to_string(),
            ));
        }
        if !context.distance_m.is_finite()
            || !context.density_kg_m3.is_finite()
            || context.density_kg_m3 <= 0.0
            || !context.radius_m.is_finite()
            || context.radius_m <= 0.0
        {
            return Err(MiningError::InvalidIntent(
                "prospecting context contains invalid values".to_string(),
            ));
        }
        if !self.state.asteroids.contains_key(&intent.target) {
            return Err(MiningError::MissingAsteroid(intent.target));
        }
        if self.state.prospecting_target != Some(intent.target) {
            self.state.prospecting_target = Some(intent.target);
            if let Some(asteroid) = self.state.asteroids.get_mut(&intent.target) {
                asteroid.scan = ProspectingRecord::default();
            }
        }
        let mut asteroid = self
            .state
            .asteroids
            .get(&intent.target)
            .cloned()
            .ok_or(MiningError::MissingAsteroid(intent.target))?;

        // Stage progression is monotonic. A completed assay is never
        // downgraded by a later passive or active request.
        if asteroid.scan.exact && intent.tier != ProspectingTier::ContactAssay {
            self.state.asteroids.insert(intent.target, asteroid);
            return Ok(vec![MiningEvent::ProspectingCompleted {
                body_id: intent.target,
                tier: ProspectingTier::ContactAssay,
            }]);
        }

        match intent.tier {
            ProspectingTier::Passive => {
                if context.distance_m > self.content.scan.passive_range_m {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::OutOfRange)]);
                }
                let offset = hash01(
                    self.content.content_version,
                    self.content.system_seed,
                    intent.target,
                    "passive-density",
                    "",
                    0,
                ) * 2.0
                    - 1.0;
                let density_sigma = context.density_kg_m3 * 0.25;
                let density_mean =
                    (context.density_kg_m3 * (1.0 + 0.25 * offset)).max(f64::MIN_POSITIVE);
                let probabilities = BTreeMap::from([
                    (Mineralogy::C, asteroid.mineralogy.probabilities()[0]),
                    (Mineralogy::S, asteroid.mineralogy.probabilities()[1]),
                    (Mineralogy::M, asteroid.mineralogy.probabilities()[2]),
                ]);
                asteroid.scan.passive = Some(PassiveClassification {
                    probabilities,
                    density_mean_kg_m3: density_mean,
                    density_sigma_kg_m3: density_sigma,
                });
                asteroid.scan.observation_step = step_count;
                // Preserve a more advanced tier and its saved observations.
                self.state.asteroids.insert(intent.target, asteroid);
                Ok(vec![MiningEvent::ProspectingCompleted {
                    body_id: intent.target,
                    tier: ProspectingTier::Passive,
                }])
            }
            ProspectingTier::Active => {
                if context.distance_m > self.content.scan.active_range_m {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::OutOfRange)]);
                }
                if !context.station_keeping {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::InvalidGate)]);
                }
                if !context.power_available {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::PowerUnavailable)]);
                }
                if asteroid.scan.tier == ProspectingTier::Passive {
                    asteroid.scan.tier = ProspectingTier::Active;
                    asteroid.scan.dwell_s = 0.0;
                }
                asteroid.scan.dwell_s =
                    (asteroid.scan.dwell_s + h).min(self.content.scan.active_dwell_s);
                if asteroid.scan.dwell_s < self.content.scan.active_dwell_s {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(Vec::new());
                }
                asteroid.scan.estimates =
                    remote_estimates(&self.content, &asteroid, intent.quality);
                asteroid.scan.tier = ProspectingTier::Active;
                asteroid.scan.quality = intent.quality;
                asteroid.scan.observation_step = step_count;
                asteroid.scan.exact = false;
                self.state.asteroids.insert(intent.target, asteroid);
                Ok(vec![MiningEvent::ProspectingCompleted {
                    body_id: intent.target,
                    tier: ProspectingTier::Active,
                }])
            }
            ProspectingTier::ContactAssay => {
                if !context.attached {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::NotAttached)]);
                }
                if !context.power_available {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::PowerUnavailable)]);
                }
                let active_complete = asteroid.scan.tier == ProspectingTier::Active
                    && asteroid.scan.dwell_s >= self.content.scan.active_dwell_s;
                let assay_already_started = asteroid.scan.tier == ProspectingTier::ContactAssay;
                if !active_complete
                    && !assay_already_started
                    && !self.content.scan.allow_direct_assay
                {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(vec![MiningEvent::Paused(PauseReason::InvalidGate)]);
                }
                if !assay_already_started {
                    asteroid.scan.tier = ProspectingTier::ContactAssay;
                    asteroid.scan.dwell_s = 0.0;
                    asteroid.scan.estimates.clear();
                    asteroid.scan.exact = false;
                }
                asteroid.scan.dwell_s =
                    (asteroid.scan.dwell_s + h).min(self.content.scan.assay_dwell_s);
                if asteroid.scan.dwell_s < self.content.scan.assay_dwell_s {
                    self.state.asteroids.insert(intent.target, asteroid);
                    return Ok(Vec::new());
                }
                asteroid.scan.estimates = asteroid
                    .remaining
                    .iter()
                    .map(|(id, mass)| {
                        (
                            id.clone(),
                            Estimate {
                                mean_kg: *mass,
                                sigma_kg: 0.0,
                                quality: 100,
                            },
                        )
                    })
                    .collect();
                asteroid.scan.tier = ProspectingTier::ContactAssay;
                asteroid.scan.quality = 100;
                asteroid.scan.observation_step = step_count;
                asteroid.scan.exact = true;
                asteroid.scan.confirmed_depleted = depletion_predicate(
                    &asteroid,
                    &asteroid.remaining,
                    context.radius_m,
                    self.content.min_radius_m,
                );
                self.state.asteroids.insert(intent.target, asteroid);
                Ok(vec![MiningEvent::ProspectingCompleted {
                    body_id: intent.target,
                    tier: ProspectingTier::ContactAssay,
                }])
            }
        }
    }
}

/// Generate a deterministic asteroid composition from its belt position and
/// stable body id. No sequential RNG stream is used, so inserting another body
/// cannot reshuffle existing compositions.
pub fn generate_belt_composition(
    content: &MiningContent,
    body_id: BodyId,
    semi_major_axis_m: f64,
    radius_m: f64,
) -> Result<BeltComposition, MiningError> {
    content.validate()?;
    if !semi_major_axis_m.is_finite() || !radius_m.is_finite() || radius_m <= 0.0 {
        return Err(MiningError::InvalidContent(
            "belt body position or radius is invalid".to_string(),
        ));
    }
    let band = &content.belt;
    let t = ((semi_major_axis_m - band.semi_major_axis_min_m)
        / (band.semi_major_axis_max_m - band.semi_major_axis_min_m))
        .clamp(0.0, 1.0);
    let class_draw = hash01(
        content.content_version,
        content.system_seed,
        body_id,
        "class",
        "",
        0,
    );
    let (p_c, p_s, p_m) = if t < 0.33 {
        (0.35, 0.55, 0.10)
    } else if t < 0.67 {
        (0.40, 0.45, 0.05)
    } else {
        (0.75, 0.20, 0.05)
    };
    // Some authored bands are relative weights rather than normalized
    // probabilities (the mid band sums to 0.90). Normalize before selection.
    let class_draw = class_draw * (p_c + p_s + p_m);
    let mineralogy = if class_draw < p_c {
        Mineralogy::C
    } else if class_draw < p_c + p_s {
        Mineralogy::S
    } else {
        Mineralogy::M
    };

    let (density_lo, density_hi) = match mineralogy {
        Mineralogy::C => (1_300.0, 1_700.0),
        Mineralogy::S => (2_000.0, 2_800.0),
        Mineralogy::M => (3_500.0, 5_000.0),
    };
    let density = density_lo
        + (density_hi - density_lo)
            * hash01(
                content.content_version,
                content.system_seed,
                body_id,
                "density",
                "",
                0,
            );

    let (primary, secondary, primary_range, secondary_range) = match mineralogy {
        Mineralogy::C => (WATER_ICE, ORGANICS, (0.08, 0.25), (0.10, 0.25)),
        Mineralogy::S => (IRON_NICKEL, PLATINUM_GROUP, (0.08, 0.22), (0.0005, 0.003)),
        Mineralogy::M => (IRON_NICKEL, PLATINUM_GROUP, (0.45, 0.70), (0.01, 0.04)),
    };
    let size_factor = if radius_m > 3_000.0 {
        1.0 + 0.3
            * hash01(
                content.content_version,
                content.system_seed,
                body_id,
                "size-grade",
                "",
                0,
            )
    } else {
        1.0
    };
    let mut primary_grade = primary_range.0
        + (primary_range.1 - primary_range.0)
            * hash01(
                content.content_version,
                content.system_seed,
                body_id,
                "grade-primary",
                primary,
                0,
            );
    if mineralogy == Mineralogy::C {
        primary_grade *= 0.6 + 0.8 * t;
    }
    let mut secondary_grade = secondary_range.0
        + (secondary_range.1 - secondary_range.0)
            * hash01(
                content.content_version,
                content.system_seed,
                body_id,
                "grade-secondary",
                secondary,
                0,
            );
    primary_grade *= size_factor;
    secondary_grade *= size_factor;
    let valuable_total = primary_grade + secondary_grade;
    if valuable_total > 0.98 {
        let cap = 0.98 / valuable_total;
        primary_grade *= cap;
        secondary_grade *= cap;
    }
    let silicate_fraction = (1.0 - primary_grade - secondary_grade).max(0.0);
    let fractions = BTreeMap::from([
        (primary.to_string(), primary_grade),
        (secondary.to_string(), secondary_grade),
        (SILICATE.to_string(), silicate_fraction),
    ]);
    let mass = sphere_volume(radius_m)? * density;
    if !mass.is_finite() || mass <= 0.0 {
        return Err(MiningError::InvalidContent(
            "generated asteroid mass is invalid".to_string(),
        ));
    }

    // Assign silicate as the remainder so the resource ledger sums to the
    // density-derived body mass even in the presence of f64 roundoff.
    let mut remaining = BTreeMap::<ResourceId, f64>::new();
    let mut assigned = 0.0;
    for (id, fraction) in &fractions {
        if id == SILICATE {
            continue;
        }
        let mass = mass * fraction;
        remaining.insert(id.clone(), mass);
        assigned += mass;
    }
    remaining.insert(SILICATE.to_string(), (mass - assigned).max(0.0));
    validate_mass_map(&fractions, &content.resources)?;
    validate_mass_map(&remaining, &content.resources)?;
    if !close(sum_masses(&fractions), 1.0) || !close(sum_masses(&remaining), mass) {
        return Err(MiningError::CompositionMismatch(body_id));
    }

    Ok(BeltComposition {
        body_id,
        mineralogy,
        density_kg_m3: density,
        mass_kg: mass,
        fractions,
        remaining,
    })
}

fn sum_masses(map: &BTreeMap<ResourceId, f64>) -> f64 {
    map.values().fold(0.0, |sum, value| sum + value)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1.0e-12 * a.abs().max(b.abs()).max(1.0)
}

fn vec_finite(value: Vec3d) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

fn validate_mass_values(map: &BTreeMap<ResourceId, f64>) -> Result<(), MiningError> {
    for (id, mass) in map {
        if id.is_empty() || !mass.is_finite() || *mass < 0.0 {
            return Err(MiningError::InvalidContent(format!(
                "resource {id} has invalid identity or mass"
            )));
        }
    }
    Ok(())
}

fn validate_mass_map(
    map: &BTreeMap<ResourceId, f64>,
    catalog: &ResourceCatalog,
) -> Result<(), MiningError> {
    validate_mass_values(map)?;
    for id in map.keys() {
        catalog.resource(id)?;
    }
    Ok(())
}

fn sphere_volume(radius_m: f64) -> Result<f64, MiningError> {
    let volume = (4.0 / 3.0) * PI * radius_m.powi(3);
    if !volume.is_finite() || volume <= 0.0 {
        return Err(MiningError::InvalidContent(
            "sphere volume is invalid".to_string(),
        ));
    }
    Ok(volume)
}

fn radius_after_volume(radius_m: f64, removed_volume: f64) -> Result<f64, MiningError> {
    let volume = sphere_volume(radius_m)? - removed_volume;
    if !volume.is_finite() || volume <= 0.0 {
        return Err(MiningError::InvalidContent(
            "source volume after extraction is invalid".to_string(),
        ));
    }
    let radius = (3.0 * volume / (4.0 * PI)).cbrt();
    if !radius.is_finite() || radius <= 0.0 {
        return Err(MiningError::InvalidContent(
            "source radius after extraction is invalid".to_string(),
        ));
    }
    Ok(radius)
}

fn excavation_density(
    excavated: &BTreeMap<ResourceId, f64>,
    catalog: &ResourceCatalog,
) -> Result<f64, MiningError> {
    let mass = sum_masses(excavated);
    if !mass.is_finite() || mass <= 0.0 {
        return Err(MiningError::InvalidContent(
            "cannot compute density of an empty extraction".to_string(),
        ));
    }
    let mut volume = 0.0;
    for (id, mass) in excavated {
        volume += mass / catalog.resource(id)?.source_density_kg_m3;
    }
    if !volume.is_finite() || volume <= 0.0 {
        return Err(MiningError::InvalidContent(
            "excavated volume is invalid".to_string(),
        ));
    }
    Ok(mass / volume)
}

fn scale_extraction(
    excavated: &BTreeMap<ResourceId, f64>,
    captured: &BTreeMap<ResourceId, f64>,
    scale: f64,
) -> (
    BTreeMap<ResourceId, f64>,
    BTreeMap<ResourceId, f64>,
    BTreeMap<ResourceId, f64>,
) {
    let mut x = BTreeMap::new();
    let mut c = BTreeMap::new();
    let mut v = BTreeMap::new();
    for (id, mass) in excavated {
        let x_mass = mass * scale;
        let c_mass = captured.get(id).copied().unwrap_or(0.0) * scale;
        if x_mass > 0.0 {
            x.insert(id.clone(), x_mass);
        }
        if c_mass > 0.0 {
            c.insert(id.clone(), c_mass);
        }
        let v_mass = (x_mass - c_mass).max(0.0);
        if v_mass > 0.0 {
            v.insert(id.clone(), v_mass);
        }
    }
    (x, c, v)
}

fn depletion_predicate(
    asteroid: &AsteroidMiningState,
    remaining: &BTreeMap<ResourceId, f64>,
    radius_m: f64,
    min_radius_m: f64,
) -> bool {
    let total = sum_masses(remaining);
    if total < asteroid.initial_mass_kg * 0.02 || radius_m <= min_radius_m {
        return true;
    }
    let mut has_valuable = false;
    let mut all_valuable_below_threshold = true;
    for (id, initial) in &asteroid.initial_remaining {
        if id == SILICATE || *initial <= 0.0 {
            continue;
        }
        has_valuable = true;
        let current = remaining.get(id).copied().unwrap_or(0.0);
        if current >= initial * 0.01 {
            all_valuable_below_threshold = false;
        }
    }
    has_valuable && all_valuable_below_threshold
}

fn remote_estimates(
    content: &MiningContent,
    asteroid: &AsteroidMiningState,
    quality: u8,
) -> BTreeMap<ResourceId, Estimate> {
    let mut ids = BTreeMap::<ResourceId, ()>::new();
    for id in asteroid
        .initial_remaining
        .keys()
        .chain(asteroid.remaining.keys())
    {
        ids.insert(id.clone(), ());
    }
    let mut estimates = BTreeMap::new();
    for id in ids.keys() {
        let true_mass = asteroid.remaining.get(id).copied().unwrap_or(0.0);
        let sigma_initial = true_mass * content.scan.sigma_initial_fraction;
        let sigma_min = true_mass * content.scan.sigma_min_fraction;
        let sigma = sigma_min
            .max(sigma_initial * (1.0 - quality as f64 / 100.0))
            .max(content.scan.sigma_floor_kg);
        let offset = hash01(
            content.content_version,
            content.system_seed,
            asteroid.body_id,
            "estimate",
            id,
            quality,
        ) * 2.0
            - 1.0;
        estimates.insert(
            id.clone(),
            Estimate {
                mean_kg: (true_mass + offset * sigma).max(0.0),
                sigma_kg: sigma,
                quality,
            },
        );
    }
    estimates
}

/// Stable integer hash channel. The finalizer makes adjacent channel inputs
/// well mixed while retaining exact same-binary/same-target reproducibility.
fn hash01(
    content_version: u32,
    system_seed: u64,
    body_id: BodyId,
    channel: &str,
    key: &str,
    quality: u8,
) -> f64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    hash = hash_bytes(hash, &content_version.to_le_bytes());
    hash = hash_bytes(hash, &system_seed.to_le_bytes());
    hash = hash_bytes(hash, &body_id.0.to_le_bytes());
    hash = hash_bytes(hash, channel.as_bytes());
    hash = hash_bytes(hash, &[0xff]);
    hash = hash_bytes(hash, key.as_bytes());
    hash = hash_bytes(hash, &[0xff, quality]);
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    (hash >> 11) as f64 / 9_007_199_254_740_992.0
}

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: BodyId = BodyId(1);
    const SHIP: BodyId = BodyId(2);

    fn body(mass_kg: f64, radius_m: f64) -> PhysicsBodySnapshot {
        PhysicsBodySnapshot {
            mass_kg,
            radius_m,
            position: Vec3d::ZERO,
            velocity: Vec3d::ZERO,
        }
    }

    #[derive(Clone, Debug)]
    struct MockPhysics {
        bodies: BTreeMap<BodyId, PhysicsBodySnapshot>,
        applied: Vec<MassLossEvent>,
    }

    impl MockPhysics {
        fn new(source: PhysicsBodySnapshot, ship: PhysicsBodySnapshot) -> Self {
            Self {
                bodies: BTreeMap::from([(SOURCE, source), (SHIP, ship)]),
                applied: Vec::new(),
            }
        }
    }

    impl MiningPhysics for MockPhysics {
        fn body(&self, id: BodyId) -> Option<PhysicsBodySnapshot> {
            self.bodies.get(&id).copied()
        }

        fn apply_mass_loss(&mut self, event: &MassLossEvent) -> Result<(), MiningError> {
            event.validate()?;
            let mut source = self
                .bodies
                .get(&event.source)
                .copied()
                .ok_or(MiningError::MissingBody(event.source))?;
            let mut ship = self
                .bodies
                .get(&event.ship)
                .copied()
                .ok_or(MiningError::MissingBody(event.ship))?;
            if event.excavated_mass_kg >= source.mass_kg {
                return Err(MiningError::PhysicsRejected(
                    "source would be exhausted".to_string(),
                ));
            }
            let old_ship_mass = ship.mass_kg;
            let new_ship_mass = old_ship_mass + event.captured_mass_kg;
            if !new_ship_mass.is_finite() || new_ship_mass <= 0.0 {
                return Err(MiningError::PhysicsRejected(
                    "invalid resulting ship mass".to_string(),
                ));
            }
            // This is the same capture/vent momentum convention required of
            // the real physics adapter. Positions and source velocity stay put.
            ship.velocity = (ship.velocity * old_ship_mass
                + source.velocity * event.excavated_mass_kg
                - event.vent_velocity * event.vented_mass_kg)
                / new_ship_mass;
            source.mass_kg -= event.excavated_mass_kg;
            source.radius_m = event.source_radius_after_m;
            ship.mass_kg = new_ship_mass;
            self.bodies.insert(event.source, source);
            self.bodies.insert(event.ship, ship);
            self.applied.push(event.clone());
            Ok(())
        }
    }

    fn asteroid(remaining: &[(&str, f64)]) -> AsteroidMiningState {
        let remaining = remaining
            .iter()
            .map(|(id, mass)| (id.to_string(), *mass))
            .collect::<BTreeMap<_, _>>();
        let mass = sum_masses(&remaining);
        AsteroidMiningState::new(SOURCE, Mineralogy::S, mass, remaining).unwrap()
    }

    fn runtime_with_asteroid(
        asteroid: AsteroidMiningState,
        cargo: CargoHold,
    ) -> (MiningRuntime, MockPhysics) {
        let source_mass = sum_masses(&asteroid.remaining);
        let mut runtime = MiningRuntime::default();
        runtime.state.ship.dry_mass_kg = 1_000.0;
        runtime.state.ship.cargo = cargo;
        runtime.insert_asteroid(asteroid).unwrap();
        let physics = MockPhysics::new(
            body(source_mass, 1_000.0),
            body(1_000.0 + runtime.state.ship.cargo.mass_kg(), 20.0),
        );
        (runtime, physics)
    }

    #[test]
    fn drill_draw_is_proportional_and_fully_captured() {
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 60.0), (WATER_ICE, 30.0), (SILICATE, 10.0)]),
            CargoHold::new(1.0e6, 1.0e6).unwrap(),
        );
        let events = runtime
            .tick(&mut physics, MiningIntent::drill(SHIP, SOURCE), 0.1)
            .unwrap();
        let MiningEvent::MassLoss(event) = &events[0] else {
            panic!("expected mass-loss event");
        };
        assert!((event.excavated_mass_kg - 50.0).abs() < 1.0e-10);
        assert!((event.excavated[IRON_NICKEL] - 30.0).abs() < 1.0e-10);
        assert!((event.excavated[WATER_ICE] - 15.0).abs() < 1.0e-10);
        assert!((event.excavated[SILICATE] - 5.0).abs() < 1.0e-10);
        assert_eq!(event.vented_mass_kg, 0.0);
        assert_eq!(event.captured_mass_kg, event.excavated_mass_kg);
        assert!((runtime.state.ship.cargo.mass_kg() - 50.0).abs() < 1.0e-10);
        assert!((runtime.state.asteroids[&SOURCE].mined_total_kg - 50.0).abs() < 1.0e-10);
    }

    #[test]
    fn laser_draw_is_enriched_and_vents_without_using_hold_volume() {
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 20.0), (WATER_ICE, 40.0), (SILICATE, 40.0)]),
            CargoHold::new(6.0, 1.0e6).unwrap(),
        );
        let mut intent = MiningIntent::laser(SHIP, SOURCE, IRON_NICKEL);
        intent.vent_velocity = Some(Vec3d::new(1.0, 2.0, 3.0));
        let events = runtime.tick(&mut physics, intent, 0.25).unwrap();
        let MiningEvent::MassLoss(event) = &events[0] else {
            panic!("expected mass-loss event");
        };
        // Requested excavation is 20 kg. Weights are 80:40:40, hence
        // 10:5:5 kg excavated. The 6 kg hold binds captured mass, so the
        // complete vector is scaled by 0.5; vent remains 40% of excavation.
        assert!((event.excavated_mass_kg - 10.0).abs() < 1.0e-10);
        assert!((event.captured_mass_kg - 6.0).abs() < 1.0e-10);
        assert!((event.vented_mass_kg - 4.0).abs() < 1.0e-10);
        assert!((event.excavated[IRON_NICKEL] - 5.0).abs() < 1.0e-10);
        assert!((event.excavated[WATER_ICE] - 2.5).abs() < 1.0e-10);
        assert!((event.vented[IRON_NICKEL] - 2.0).abs() < 1.0e-10);
        assert_eq!(event.vent_velocity, Vec3d::new(1.0, 2.0, 3.0));
        assert!((runtime.state.ejecta.mass_kg - 4.0).abs() < 1.0e-10);
        assert_eq!(runtime.state.ejecta.momentum, Vec3d::new(4.0, 8.0, 12.0));
    }

    #[test]
    fn missing_laser_target_pauses_without_mutation() {
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 20.0), (SILICATE, 80.0)]),
            CargoHold::default(),
        );
        let before_state = runtime.state.clone();
        let before_bodies = physics.bodies.clone();
        let events = runtime
            .tick(
                &mut physics,
                MiningIntent::laser(SHIP, SOURCE, PLATINUM_GROUP),
                1.0,
            )
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [MiningEvent::Paused(PauseReason::NoTarget(id))] if id == PLATINUM_GROUP
        ));
        assert_eq!(runtime.state, before_state);
        assert_eq!(physics.bodies, before_bodies);
        assert!(physics.applied.is_empty());
    }

    #[test]
    fn mass_and_volume_hold_caps_bind_at_exact_boundaries() {
        // Mass cap: 460 kg of water is exactly half of the proposed 920 kg.
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(WATER_ICE, 1_000.0)]),
            CargoHold::new(460.0, 1.0e6).unwrap(),
        );
        runtime
            .tick(&mut physics, MiningIntent::drill(SHIP, SOURCE), 1.84)
            .unwrap();
        assert!((runtime.state.ship.cargo.mass_kg() - 460.0).abs() < 1.0e-9);
        assert!(
            (runtime
                .state
                .ship
                .cargo
                .volume_m3(&runtime.content.resources)
                .unwrap()
                - 0.5)
                .abs()
                < 1.0e-12
        );

        // Volume cap: 0.5 m^3 of water is also exactly 460 kg.
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(WATER_ICE, 1_000.0)]),
            CargoHold::new(1.0e6, 0.5).unwrap(),
        );
        runtime
            .tick(&mut physics, MiningIntent::drill(SHIP, SOURCE), 1.84)
            .unwrap();
        assert!((runtime.state.ship.cargo.mass_kg() - 460.0).abs() < 1.0e-9);
        assert!(
            (runtime
                .state
                .ship
                .cargo
                .volume_m3(&runtime.content.resources)
                .unwrap()
                - 0.5)
                .abs()
                < 1.0e-12
        );
    }

    #[test]
    fn prospecting_pauses_without_resetting_and_assay_is_the_only_exact_stage() {
        let (mut runtime, _physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 20.0), (SILICATE, 80.0)]),
            CargoHold::default(),
        );
        let context = ProspectingContext::new(1_000.0, 2_500.0, 1_000.0);
        let before = runtime.state.asteroids[&SOURCE].remaining.clone();
        runtime
            .prospect(ProspectingIntent::passive(SOURCE), context.clone(), 0.0, 1)
            .unwrap();
        let scan = &runtime.state.asteroids[&SOURCE].scan;
        assert!(scan.passive.is_some());
        assert!(!scan.exact);
        assert!(scan.estimates.is_empty());

        runtime
            .prospect(
                ProspectingIntent::active(SOURCE, 50),
                context.clone(),
                5.0,
                2,
            )
            .unwrap();
        assert!((runtime.state.asteroids[&SOURCE].scan.dwell_s - 5.0).abs() < 1.0e-12);
        let paused_context = ProspectingContext {
            distance_m: 30_000.0,
            ..context.clone()
        };
        runtime
            .prospect(
                ProspectingIntent::active(SOURCE, 50),
                paused_context,
                5.0,
                3,
            )
            .unwrap();
        assert!((runtime.state.asteroids[&SOURCE].scan.dwell_s - 5.0).abs() < 1.0e-12);
        runtime
            .prospect(
                ProspectingIntent::active(SOURCE, 50),
                context.clone(),
                5.0,
                4,
            )
            .unwrap();
        let first_estimates = runtime.state.asteroids[&SOURCE].scan.estimates.clone();
        assert!(!first_estimates.is_empty());
        assert!(
            first_estimates
                .values()
                .all(|estimate| estimate.sigma_kg > 0.0)
        );
        assert!(!runtime.state.asteroids[&SOURCE].scan.exact);
        // Same quality and unchanged truth gives the same observation.
        runtime
            .prospect(
                ProspectingIntent::active(SOURCE, 50),
                context.clone(),
                1.0,
                5,
            )
            .unwrap();
        assert_eq!(
            first_estimates,
            runtime.state.asteroids[&SOURCE].scan.estimates
        );
        assert_eq!(before, runtime.state.asteroids[&SOURCE].remaining);

        // Direct assay is not silently allowed by default.
        let direct = runtime.prospect(
            ProspectingIntent::assay(SOURCE),
            ProspectingContext {
                attached: true,
                ..context.clone()
            },
            60.0,
            6,
        );
        // Active scan is complete, so this is a valid assay, not a direct skip.
        direct.unwrap();
        let assay = &runtime.state.asteroids[&SOURCE].scan;
        assert!(assay.exact);
        assert!(
            assay
                .estimates
                .values()
                .all(|estimate| estimate.sigma_kg == 0.0)
        );
        for (id, estimate) in &assay.estimates {
            assert_eq!(
                estimate.mean_kg,
                runtime.state.asteroids[&SOURCE].remaining[id]
            );
        }
    }

    #[test]
    fn belt_generation_is_deterministic_density_derived_and_insertion_stable() {
        let mut runtime = MiningRuntime::default();
        let first = runtime
            .generate_belt_asteroid(BodyId(10), 4.30e8, 2_000.0)
            .unwrap();
        let second = runtime
            .generate_belt_asteroid(BodyId(11), 4.30e8, 2_000.0)
            .unwrap();
        assert_ne!(first.remaining, second.remaining);
        let repeated =
            generate_belt_composition(&runtime.content, BodyId(10), 4.30e8, 2_000.0).unwrap();
        assert_eq!(first, repeated);
        assert!(
            (first.mass_kg - sphere_volume(2_000.0).unwrap() * first.density_kg_m3).abs()
                <= 1.0e-12 * first.mass_kg
        );
        assert!(close(sum_masses(&first.remaining), first.mass_kg));
        assert!(close(sum_masses(&first.fractions), 1.0));
        assert_eq!(
            runtime.state.asteroids[&BodyId(10)].remaining,
            first.remaining
        );
        assert_eq!(
            runtime.state.asteroids[&BodyId(10)].initial_remaining,
            first.remaining
        );
    }

    #[test]
    fn mass_loss_event_preserves_mass_and_momentum_audit() {
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 20.0), (WATER_ICE, 40.0), (SILICATE, 40.0)]),
            CargoHold::default(),
        );
        let mut source = body(100.0, 1_000.0);
        source.velocity = Vec3d::new(3.0, -2.0, 1.0);
        let mut ship = body(1_000.0, 20.0);
        ship.velocity = Vec3d::new(-1.0, 4.0, 2.0);
        physics = MockPhysics::new(source, ship);
        let initial_mass = physics.bodies[&SOURCE].mass_kg + physics.bodies[&SHIP].mass_kg;
        let initial_momentum = physics.bodies[&SOURCE].velocity * physics.bodies[&SOURCE].mass_kg
            + physics.bodies[&SHIP].velocity * physics.bodies[&SHIP].mass_kg;
        let events = runtime
            .tick(
                &mut physics,
                MiningIntent::laser(SHIP, SOURCE, IRON_NICKEL),
                0.25,
            )
            .unwrap();
        let MiningEvent::MassLoss(event) = &events[0] else {
            panic!("expected mass-loss event");
        };
        let final_mass = physics.bodies[&SOURCE].mass_kg
            + physics.bodies[&SHIP].mass_kg
            + runtime.state.ejecta.mass_kg;
        let final_momentum = physics.bodies[&SOURCE].velocity * physics.bodies[&SOURCE].mass_kg
            + physics.bodies[&SHIP].velocity * physics.bodies[&SHIP].mass_kg
            + runtime.state.ejecta.momentum;
        assert!((final_mass - initial_mass).abs() < 1.0e-9);
        assert!((final_momentum - initial_momentum).length() < 1.0e-9);
        assert!(
            (event.excavated_mass_kg - event.captured_mass_kg - event.vented_mass_kg).abs()
                < 1.0e-10
        );
    }

    #[test]
    fn invalid_timestep_is_atomic() {
        let (mut runtime, mut physics) = runtime_with_asteroid(
            asteroid(&[(IRON_NICKEL, 20.0), (SILICATE, 80.0)]),
            CargoHold::default(),
        );
        let before_state = runtime.state.clone();
        let before_bodies = physics.bodies.clone();
        assert_eq!(
            runtime.tick(&mut physics, MiningIntent::drill(SHIP, SOURCE), 0.0),
            Err(MiningError::InvalidTimestep)
        );
        assert_eq!(runtime.state, before_state);
        assert_eq!(physics.bodies, before_bodies);
        assert!(physics.applied.is_empty());
    }
}
