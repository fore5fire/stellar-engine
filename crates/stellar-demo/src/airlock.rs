//! Pure fixed-step airlock pressure cycles and EVA cycle bookkeeping.
//!
//! This module deliberately has no Bevy or physics-world dependency. It owns
//! chamber gas inventory, pressure phases, hatch permissions, and the opaque
//! occupant identity. The caller remains responsible for docking gates, the
//! authoritative suit pose, attachment projection, and life-support resources.
//! In particular, capturing or undocking here never changes a suit position or
//! velocity.
//!
//! All durations and rates use simulated seconds. There is no wall-clock or
//! render-frame input. The module is not registered in `main.rs` yet.

/// Opaque occupant identity used by the chamber state machine.
///
/// An engine adapter can map this to its `BodyId` without coupling the pressure
/// model to a physics body.
pub type OccupantId = u64;

/// Content-authored airlock configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirlockConfig {
    pub volume_m3: f64,
    pub temperature_k: f64,
    pub gas_constant_j_kg_k: f64,
    pub cabin_pressure_pa: f64,
    pub exterior_pressure_pa: f64,
    pub pressurization_target_pa: f64,
    pub depressurization_target_pa: f64,
    pub pressurization_rate_kg_s: f64,
    pub equalization_rate_kg_s: f64,
    pub vent_rate_kg_s: f64,
    pub pressure_tolerance_pa: f64,
    pub equalization_dwell_s: f64,
}

impl Default for AirlockConfig {
    fn default() -> Self {
        Self {
            volume_m3: 4.0,
            temperature_k: 293.15,
            gas_constant_j_kg_k: 287.05,
            cabin_pressure_pa: 101_325.0,
            exterior_pressure_pa: 0.0,
            pressurization_target_pa: 80_000.0,
            depressurization_target_pa: 10_000.0,
            pressurization_rate_kg_s: 0.01,
            equalization_rate_kg_s: 0.02,
            vent_rate_kg_s: 0.01,
            pressure_tolerance_pa: 100.0,
            equalization_dwell_s: 0.5,
        }
    }
}

/// Why an authored airlock configuration is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirlockConfigError {
    NonFinite(&'static str),
    NonPositive(&'static str),
    Negative(&'static str),
    InvalidBoundaryOrdering,
    InvalidTargetOrdering,
}

impl AirlockConfig {
    /// Validate all authored values and the gas-model derived quantities.
    ///
    /// The pressure ordering is `exterior <= depressurization target <=
    /// pressurization target <= cabin`. This makes the two one-way operations
    /// unambiguous and prevents a malformed chamber from venting during a
    /// fill or filling during a vent.
    pub fn validate(&self) -> Result<(), AirlockConfigError> {
        let finite_fields = [
            ("volume_m3", self.volume_m3),
            ("temperature_k", self.temperature_k),
            ("gas_constant_j_kg_k", self.gas_constant_j_kg_k),
            ("cabin_pressure_pa", self.cabin_pressure_pa),
            ("exterior_pressure_pa", self.exterior_pressure_pa),
            ("pressurization_target_pa", self.pressurization_target_pa),
            (
                "depressurization_target_pa",
                self.depressurization_target_pa,
            ),
            ("pressurization_rate_kg_s", self.pressurization_rate_kg_s),
            ("equalization_rate_kg_s", self.equalization_rate_kg_s),
            ("vent_rate_kg_s", self.vent_rate_kg_s),
            ("pressure_tolerance_pa", self.pressure_tolerance_pa),
            ("equalization_dwell_s", self.equalization_dwell_s),
        ];
        for (name, value) in finite_fields {
            if !value.is_finite() {
                return Err(AirlockConfigError::NonFinite(name));
            }
        }

        for (name, value) in [
            ("volume_m3", self.volume_m3),
            ("temperature_k", self.temperature_k),
            ("gas_constant_j_kg_k", self.gas_constant_j_kg_k),
        ] {
            if value <= 0.0 {
                return Err(AirlockConfigError::NonPositive(name));
            }
        }

        for (name, value) in [
            ("cabin_pressure_pa", self.cabin_pressure_pa),
            ("exterior_pressure_pa", self.exterior_pressure_pa),
            ("pressurization_target_pa", self.pressurization_target_pa),
            (
                "depressurization_target_pa",
                self.depressurization_target_pa,
            ),
            ("pressurization_rate_kg_s", self.pressurization_rate_kg_s),
            ("equalization_rate_kg_s", self.equalization_rate_kg_s),
            ("vent_rate_kg_s", self.vent_rate_kg_s),
            ("pressure_tolerance_pa", self.pressure_tolerance_pa),
            ("equalization_dwell_s", self.equalization_dwell_s),
        ] {
            if value < 0.0 {
                return Err(AirlockConfigError::Negative(name));
            }
        }

        if self.exterior_pressure_pa > self.cabin_pressure_pa {
            return Err(AirlockConfigError::InvalidBoundaryOrdering);
        }
        if self.exterior_pressure_pa > self.depressurization_target_pa
            || self.depressurization_target_pa > self.pressurization_target_pa
            || self.pressurization_target_pa > self.cabin_pressure_pa
        {
            return Err(AirlockConfigError::InvalidTargetOrdering);
        }

        // Check the derived scale as well as the authored values. Extremely
        // large or small finite inputs must fail closed rather than create an
        // infinite mass or a division by zero during a later step.
        let Some(scale) = self.gas_scale() else {
            return Err(AirlockConfigError::NonFinite("gas mass scale"));
        };
        for pressure in [
            self.exterior_pressure_pa,
            self.depressurization_target_pa,
            self.pressurization_target_pa,
            self.cabin_pressure_pa,
        ] {
            let mass = pressure * scale;
            if !mass.is_finite() || (pressure > 0.0 && mass == 0.0) {
                return Err(AirlockConfigError::NonFinite("gas mass"));
            }
        }
        Ok(())
    }

    /// `V / (R_gas * T)`, or `None` if the derived model is not usable.
    fn gas_scale(&self) -> Option<f64> {
        let denominator = self.gas_constant_j_kg_k * self.temperature_k;
        if !denominator.is_finite() || denominator <= 0.0 {
            return None;
        }
        let scale = self.volume_m3 / denominator;
        (scale.is_finite() && scale > 0.0).then_some(scale)
    }
}

/// The pressure phase of a chamber.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AirlockPhase {
    ExteriorReady,
    Pressurizing,
    EqualizingCabin,
    CabinReady,
    Depressurizing,
    EqualizingExterior,
    Fault,
}

/// A chamber hatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hatch {
    Inner,
    Outer,
}

/// Serializable-in-spirit chamber state.
///
/// The fields are public so a snapshot adapter can reproduce the state. Use
/// [`Airlock::from_state`] to validate a restored state; direct mutation of an
/// active [`Airlock`] is intentionally not exposed.
#[derive(Clone, Debug, PartialEq)]
pub struct AirlockState {
    pub phase: AirlockPhase,
    pub pressure_pa: f64,
    pub gas_kg: f64,
    pub inner_hatch_open: bool,
    pub outer_hatch_open: bool,
    pub occupant: Option<OccupantId>,
    pub service_active: bool,
    pub equalization_elapsed_s: f64,
}

impl Default for AirlockState {
    fn default() -> Self {
        Self {
            phase: AirlockPhase::ExteriorReady,
            pressure_pa: 0.0,
            gas_kg: 0.0,
            inner_hatch_open: false,
            outer_hatch_open: false,
            occupant: None,
            service_active: false,
            equalization_elapsed_s: 0.0,
        }
    }
}

/// Errors returned by chamber commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirlockError {
    InvalidDt,
    InvalidDwell,
    InvalidConfig,
    InvalidState,
    WrongPhase,
    HatchInterlock,
    HatchNotOpen,
    OccupantRequired,
    OccupantPresent,
    PressureMismatch,
    ServiceUnavailable,
    CaptureGateFailed,
}

/// A validated chamber and its replayable simulation state.
#[derive(Clone, Debug, PartialEq)]
pub struct Airlock {
    config: AirlockConfig,
    state: AirlockState,
    config_error: Option<AirlockConfigError>,
}

#[derive(Clone, Copy)]
enum TransferMode {
    AddOnly,
    RemoveOnly,
    Either,
}

impl Airlock {
    /// Construct an exterior-ready chamber.
    ///
    /// Invalid authored content produces a `Fault` chamber with both hatches
    /// closed and servicing disabled. Use [`Airlock::try_new`] when the caller
    /// needs the configuration error directly.
    pub fn new(config: AirlockConfig) -> Self {
        if let Err(error) = config.validate() {
            return Self {
                config,
                state: AirlockState {
                    phase: AirlockPhase::Fault,
                    ..AirlockState::default()
                },
                config_error: Some(error),
            };
        }
        let Some(scale) = config.gas_scale() else {
            return Self {
                config,
                state: AirlockState {
                    phase: AirlockPhase::Fault,
                    ..AirlockState::default()
                },
                config_error: Some(AirlockConfigError::NonFinite("gas mass scale")),
            };
        };
        Self {
            config,
            state: AirlockState {
                pressure_pa: config.exterior_pressure_pa,
                gas_kg: config.exterior_pressure_pa * scale,
                ..AirlockState::default()
            },
            config_error: None,
        }
    }

    /// Construct a chamber, returning invalid authored content as an error.
    pub fn try_new(config: AirlockConfig) -> Result<Self, AirlockConfigError> {
        let airlock = Self::new(config);
        match airlock.config_error {
            Some(error) => Err(error),
            None => Ok(airlock),
        }
    }

    /// Restore a snapshot, failing closed if its state violates an invariant.
    pub fn from_state(config: AirlockConfig, state: AirlockState) -> Self {
        let mut airlock = Self::new(config);
        if airlock.config_error.is_some() {
            // Preserve the occupant for the attachment adapter, but never
            // preserve hatches or service intent from an invalid chamber.
            airlock.state.occupant = state.occupant;
            return airlock;
        }
        if Self::state_is_valid(&config, &state) {
            airlock.state = state;
        } else {
            airlock.state = state;
            airlock.enter_fault();
        }
        airlock
    }

    pub fn config(&self) -> &AirlockConfig {
        &self.config
    }

    pub fn state(&self) -> &AirlockState {
        &self.state
    }

    pub fn into_state(self) -> AirlockState {
        self.state
    }

    pub fn config_error(&self) -> Option<AirlockConfigError> {
        self.config_error
    }

    pub fn phase(&self) -> AirlockPhase {
        self.state.phase
    }

    pub fn pressure_pa(&self) -> f64 {
        self.state.pressure_pa
    }

    pub fn gas_kg(&self) -> f64 {
        self.state.gas_kg
    }

    pub fn occupant(&self) -> Option<OccupantId> {
        self.state.occupant
    }

    pub fn service_active(&self) -> bool {
        self.state.service_active
    }

    pub fn is_fault(&self) -> bool {
        self.state.phase == AirlockPhase::Fault
    }

    /// Open or close one hatch, enforcing the chamber interlock.
    ///
    /// Closing is always a safe operation. Opening the inner hatch requires
    /// `CabinReady`; opening the outer hatch requires `ExteriorReady`. Both
    /// hatches can never be open simultaneously. A successful opening cancels
    /// servicing, and any hatch-state change resets equalization dwell.
    pub fn set_hatch_open(&mut self, hatch: Hatch, open: bool) -> Result<(), AirlockError> {
        if !open {
            match hatch {
                Hatch::Inner => self.state.inner_hatch_open = false,
                Hatch::Outer => self.state.outer_hatch_open = false,
            }
            self.state.equalization_elapsed_s = 0.0;
            return Ok(());
        }

        self.ensure_operational()?;
        match hatch {
            Hatch::Inner => {
                if self.state.phase != AirlockPhase::CabinReady {
                    return Err(AirlockError::WrongPhase);
                }
                if self.state.outer_hatch_open {
                    return Err(AirlockError::HatchInterlock);
                }
                if !self.pressure_matches(self.config.cabin_pressure_pa) {
                    return Err(AirlockError::PressureMismatch);
                }
            }
            Hatch::Outer => {
                if self.state.phase != AirlockPhase::ExteriorReady {
                    return Err(AirlockError::WrongPhase);
                }
                if self.state.inner_hatch_open {
                    return Err(AirlockError::HatchInterlock);
                }
                if !self.pressure_matches(self.config.exterior_pressure_pa) {
                    return Err(AirlockError::PressureMismatch);
                }
            }
        }

        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        match hatch {
            Hatch::Inner => self.state.inner_hatch_open = true,
            Hatch::Outer => self.state.outer_hatch_open = true,
        }
        Ok(())
    }

    pub fn open_inner(&mut self) -> Result<(), AirlockError> {
        self.set_hatch_open(Hatch::Inner, true)
    }

    pub fn open_outer(&mut self) -> Result<(), AirlockError> {
        self.set_hatch_open(Hatch::Outer, true)
    }

    /// Capture an occupant only through an open, exterior-equalized outer
    /// hatch. The occupant identity is bookkeeping, not a pose or attachment.
    pub fn capture(&mut self, occupant: OccupantId) -> Result<(), AirlockError> {
        self.ensure_operational()?;
        if self.state.occupant.is_some() {
            return Err(AirlockError::OccupantPresent);
        }
        if self.state.phase != AirlockPhase::ExteriorReady {
            return Err(AirlockError::WrongPhase);
        }
        if !self.state.outer_hatch_open {
            return Err(AirlockError::HatchNotOpen);
        }
        if self.state.inner_hatch_open {
            return Err(AirlockError::HatchInterlock);
        }
        if !self.pressure_matches(self.config.exterior_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.occupant = Some(occupant);
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        Ok(())
    }

    /// Close the outer hatch after capture, preparing an explicit fill.
    pub fn seal_exterior(&mut self) -> Result<(), AirlockError> {
        self.ensure_operational()?;
        self.require_occupant()?;
        if self.state.phase != AirlockPhase::ExteriorReady {
            return Err(AirlockError::WrongPhase);
        }
        if !self.state.outer_hatch_open {
            return Err(AirlockError::HatchNotOpen);
        }
        if self.state.inner_hatch_open {
            return Err(AirlockError::HatchInterlock);
        }
        if !self.pressure_matches(self.config.exterior_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.outer_hatch_open = false;
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        Ok(())
    }

    /// Request the inbound pressurization phase.
    ///
    /// Capture and sealing are separate commands so capture alone can never
    /// implicitly fill the chamber or refill a suit.
    pub fn request_pressurization(&mut self) -> Result<(), AirlockError> {
        self.ensure_operational()?;
        self.require_occupant()?;
        if self.state.phase != AirlockPhase::ExteriorReady {
            return Err(AirlockError::WrongPhase);
        }
        if self.state.inner_hatch_open || self.state.outer_hatch_open {
            return Err(AirlockError::HatchInterlock);
        }
        if !self.pressure_matches(self.config.exterior_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.phase = AirlockPhase::Pressurizing;
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        Ok(())
    }

    /// Begin the outbound reset, closing the inner hatch and cancelling any
    /// service before venting. The occupant remains pinned.
    pub fn begin_outbound(&mut self) -> Result<(), AirlockError> {
        self.ensure_operational()?;
        self.require_occupant()?;
        if self.state.phase != AirlockPhase::CabinReady {
            return Err(AirlockError::WrongPhase);
        }
        if self.state.outer_hatch_open {
            return Err(AirlockError::HatchInterlock);
        }
        if !self.pressure_matches(self.config.cabin_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.inner_hatch_open = false;
        self.state.outer_hatch_open = false;
        self.state.phase = AirlockPhase::Depressurizing;
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        Ok(())
    }

    /// Alias for [`Airlock::begin_outbound`] using the pressure-phase name.
    pub fn request_depressurization(&mut self) -> Result<(), AirlockError> {
        self.begin_outbound()
    }

    /// Set explicit service intent. Service is effective only in a
    /// pressure-safe `CabinReady` state with a pinned occupant and both hatches
    /// closed. A failed request cancels any previous intent.
    pub fn set_service_active(&mut self, active: bool) -> Result<(), AirlockError> {
        if !active {
            self.state.service_active = false;
            return Ok(());
        }
        self.state.service_active = false;
        self.ensure_operational()?;
        if self.state.phase != AirlockPhase::CabinReady {
            return Err(AirlockError::WrongPhase);
        }
        if self.state.occupant.is_none() {
            return Err(AirlockError::OccupantRequired);
        }
        if self.state.inner_hatch_open || self.state.outer_hatch_open {
            return Err(AirlockError::ServiceUnavailable);
        }
        if !self.pressure_matches(self.config.cabin_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.service_active = true;
        Ok(())
    }

    /// Release the pinned occupant after an exterior-equalized cycle.
    ///
    /// No suit pose is stored or changed. The returned identity lets the
    /// attachment adapter perform its existing undock/separation operation.
    pub fn undock(&mut self) -> Result<OccupantId, AirlockError> {
        self.ensure_operational()?;
        let occupant = self.require_occupant()?;
        if self.state.phase != AirlockPhase::ExteriorReady {
            return Err(AirlockError::WrongPhase);
        }
        if !self.state.outer_hatch_open {
            return Err(AirlockError::HatchNotOpen);
        }
        if self.state.inner_hatch_open {
            return Err(AirlockError::HatchInterlock);
        }
        if !self.pressure_matches(self.config.exterior_pressure_pa) {
            return Err(AirlockError::PressureMismatch);
        }
        self.state.occupant = None;
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
        Ok(occupant)
    }

    /// Advance the chamber by one fixed simulation step.
    ///
    /// A zero step is a pause and leaves the state unchanged. Invalid `dt`
    /// values are rejected without mutation. Invalid restored state or an
    /// unusable derived gas calculation enters `Fault`, closes both hatches,
    /// and disables service rather than continuing with unsafe pressure.
    pub fn step(&mut self, dt_s: f64) -> Result<(), AirlockError> {
        if !dt_s.is_finite() || dt_s < 0.0 {
            return Err(AirlockError::InvalidDt);
        }
        if self.config_error.is_some() {
            self.enter_fault();
            return Ok(());
        }
        if !Self::state_is_valid(&self.config, &self.state) {
            self.enter_fault();
            return Ok(());
        }
        if dt_s == 0.0 {
            return Ok(());
        }

        match self.state.phase {
            AirlockPhase::ExteriorReady | AirlockPhase::CabinReady => {
                self.cancel_unsafe_service();
            }
            AirlockPhase::Pressurizing => {
                self.transfer(
                    self.config.pressurization_target_pa,
                    self.config.pressurization_rate_kg_s,
                    dt_s,
                    TransferMode::AddOnly,
                );
                if self.is_fault() {
                    return Ok(());
                }
                if self.target_reached(self.config.pressurization_target_pa) {
                    self.state.phase = AirlockPhase::EqualizingCabin;
                    self.state.equalization_elapsed_s = 0.0;
                    self.state.service_active = false;
                }
            }
            AirlockPhase::EqualizingCabin => {
                self.transfer(
                    self.config.cabin_pressure_pa,
                    self.config.equalization_rate_kg_s,
                    dt_s,
                    TransferMode::Either,
                );
                if self.is_fault() {
                    return Ok(());
                }
                self.advance_equalization(
                    self.config.cabin_pressure_pa,
                    dt_s,
                    AirlockPhase::CabinReady,
                );
            }
            AirlockPhase::Depressurizing => {
                self.transfer(
                    self.config.depressurization_target_pa,
                    self.config.vent_rate_kg_s,
                    dt_s,
                    TransferMode::RemoveOnly,
                );
                if self.is_fault() {
                    return Ok(());
                }
                if self.target_reached(self.config.depressurization_target_pa) {
                    self.state.phase = AirlockPhase::EqualizingExterior;
                    self.state.equalization_elapsed_s = 0.0;
                    self.state.service_active = false;
                }
            }
            AirlockPhase::EqualizingExterior => {
                self.transfer(
                    self.config.exterior_pressure_pa,
                    self.config.equalization_rate_kg_s,
                    dt_s,
                    TransferMode::Either,
                );
                if self.is_fault() {
                    return Ok(());
                }
                self.advance_equalization(
                    self.config.exterior_pressure_pa,
                    dt_s,
                    AirlockPhase::ExteriorReady,
                );
            }
            AirlockPhase::Fault => self.enter_fault(),
        }
        Ok(())
    }

    fn ensure_operational(&self) -> Result<(), AirlockError> {
        if self.config_error.is_some() {
            Err(AirlockError::InvalidConfig)
        } else if self.is_fault() {
            Err(AirlockError::InvalidState)
        } else {
            Ok(())
        }
    }

    fn require_occupant(&self) -> Result<OccupantId, AirlockError> {
        self.state.occupant.ok_or(AirlockError::OccupantRequired)
    }

    fn pressure_matches(&self, boundary_pa: f64) -> bool {
        pressure_matches(
            self.state.pressure_pa,
            boundary_pa,
            self.config.pressure_tolerance_pa,
        )
    }

    fn target_reached(&self, target_pa: f64) -> bool {
        self.pressure_matches(target_pa)
    }

    fn cancel_unsafe_service(&mut self) {
        if self.state.service_active
            && (self.state.phase != AirlockPhase::CabinReady
                || self.state.occupant.is_none()
                || self.state.inner_hatch_open
                || self.state.outer_hatch_open
                || !self.pressure_matches(self.config.cabin_pressure_pa))
        {
            self.state.service_active = false;
        }
    }

    fn transfer(&mut self, target_pa: f64, rate_kg_s: f64, dt_s: f64, mode: TransferMode) {
        let Some(scale) = self.config.gas_scale() else {
            self.enter_fault();
            return;
        };
        let target_mass = target_pa * scale;
        let max_delta = rate_kg_s * dt_s;
        if !target_mass.is_finite()
            || !max_delta.is_finite()
            || max_delta < 0.0
            || !self.state.gas_kg.is_finite()
        {
            self.enter_fault();
            return;
        }

        let difference = target_mass - self.state.gas_kg;
        let mut delta = match mode {
            TransferMode::AddOnly if difference < 0.0 => 0.0,
            TransferMode::RemoveOnly if difference > 0.0 => 0.0,
            TransferMode::AddOnly | TransferMode::RemoveOnly | TransferMode::Either => difference,
        };
        delta = delta.clamp(-max_delta, max_delta);
        let mut new_mass = self.state.gas_kg + delta;
        // Clamp in the transfer direction as a second guard against a
        // floating-point overshoot at the target mass.
        if delta > 0.0 {
            new_mass = new_mass.min(target_mass);
        } else if delta < 0.0 {
            new_mass = new_mass.max(target_mass);
        }
        if !new_mass.is_finite() || new_mass < 0.0 {
            self.enter_fault();
            return;
        }

        self.state.gas_kg = new_mass;
        self.state.pressure_pa = new_mass / scale;
        if !self.state.pressure_pa.is_finite() || self.state.pressure_pa < 0.0 {
            self.enter_fault();
            return;
        }
        if delta > 0.0 && self.state.pressure_pa > target_pa {
            self.state.gas_kg = target_mass;
            self.state.pressure_pa = target_pa;
        } else if delta < 0.0 && self.state.pressure_pa < target_pa {
            self.state.gas_kg = target_mass;
            self.state.pressure_pa = target_pa;
        }
    }

    fn advance_equalization(&mut self, boundary_pa: f64, dt_s: f64, next_phase: AirlockPhase) {
        if !self.pressure_matches(boundary_pa) {
            self.state.equalization_elapsed_s = 0.0;
            return;
        }
        let elapsed = self.state.equalization_elapsed_s + dt_s;
        if !elapsed.is_finite() {
            self.enter_fault();
            return;
        }
        self.state.equalization_elapsed_s = elapsed;
        if elapsed >= self.config.equalization_dwell_s {
            self.state.phase = next_phase;
            self.state.equalization_elapsed_s = 0.0;
            self.state.service_active = false;
        }
    }

    fn enter_fault(&mut self) {
        if !self.state.pressure_pa.is_finite()
            || self.state.pressure_pa < 0.0
            || !self.state.gas_kg.is_finite()
            || self.state.gas_kg < 0.0
        {
            self.state.pressure_pa = 0.0;
            self.state.gas_kg = 0.0;
        }
        self.state.phase = AirlockPhase::Fault;
        self.state.inner_hatch_open = false;
        self.state.outer_hatch_open = false;
        self.state.service_active = false;
        self.state.equalization_elapsed_s = 0.0;
    }

    fn state_is_valid(config: &AirlockConfig, state: &AirlockState) -> bool {
        if !state.pressure_pa.is_finite()
            || !state.gas_kg.is_finite()
            || !state.equalization_elapsed_s.is_finite()
            || state.pressure_pa < 0.0
            || state.gas_kg < 0.0
            || state.equalization_elapsed_s < 0.0
            || (state.inner_hatch_open && state.outer_hatch_open)
        {
            return false;
        }
        if state.phase == AirlockPhase::Fault {
            return !state.inner_hatch_open
                && !state.outer_hatch_open
                && !state.service_active
                && state.equalization_elapsed_s == 0.0;
        }

        let Some(scale) = config.gas_scale() else {
            return false;
        };
        let pressure_from_mass = state.gas_kg / scale;
        if !pressure_from_mass.is_finite()
            || !pressures_equivalent(state.pressure_pa, pressure_from_mass)
        {
            return false;
        }

        if state.service_active
            && (state.phase != AirlockPhase::CabinReady
                || state.occupant.is_none()
                || state.inner_hatch_open
                || state.outer_hatch_open
                || !pressure_matches(
                    state.pressure_pa,
                    config.cabin_pressure_pa,
                    config.pressure_tolerance_pa,
                ))
        {
            return false;
        }

        match state.phase {
            AirlockPhase::ExteriorReady => {
                !state.inner_hatch_open
                    && pressure_matches(
                        state.pressure_pa,
                        config.exterior_pressure_pa,
                        config.pressure_tolerance_pa,
                    )
            }
            AirlockPhase::CabinReady => {
                !state.outer_hatch_open
                    && pressure_matches(
                        state.pressure_pa,
                        config.cabin_pressure_pa,
                        config.pressure_tolerance_pa,
                    )
            }
            AirlockPhase::Pressurizing
            | AirlockPhase::EqualizingCabin
            | AirlockPhase::Depressurizing
            | AirlockPhase::EqualizingExterior => {
                !state.inner_hatch_open && !state.outer_hatch_open && state.occupant.is_some()
            }
            AirlockPhase::Fault => unreachable!(),
        }
    }
}

fn pressure_matches(pressure_pa: f64, boundary_pa: f64, tolerance_pa: f64) -> bool {
    pressure_pa.is_finite()
        && boundary_pa.is_finite()
        && (pressure_pa - boundary_pa).abs() <= tolerance_pa
}

fn pressures_equivalent(a: f64, b: f64) -> bool {
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= 1.0e-9 * scale
}

/// The inbound EVA state-machine view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboundStage {
    ExteriorReady,
    Captured,
    ExteriorSealed,
    Pressurizing,
    EqualizingCabin,
    CabinReady,
    Inactive,
    Fault,
}

/// Result of one fixed-step inbound capture evaluation.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureProgress {
    Pending { dwell_s: f64 },
    Accepted,
    Rejected(AirlockError),
}

/// Inbound EVA cycle driver.
///
/// The caller supplies an aggregate result of the existing distance, speed,
/// lateral, and alignment gates. This type owns only capture dwell and delegates
/// all chamber transitions to [`Airlock`].
#[derive(Clone, Debug, PartialEq)]
pub struct InboundCycle {
    airlock: Airlock,
    capture_dwell_s: f64,
}

impl InboundCycle {
    pub fn new(airlock: Airlock) -> Self {
        Self {
            airlock,
            capture_dwell_s: 0.0,
        }
    }

    pub fn from_config(config: AirlockConfig) -> Self {
        Self::new(Airlock::new(config))
    }

    pub fn airlock(&self) -> &Airlock {
        &self.airlock
    }

    pub fn airlock_mut(&mut self) -> &mut Airlock {
        &mut self.airlock
    }

    pub fn into_airlock(self) -> Airlock {
        self.airlock
    }

    pub fn stage(&self) -> InboundStage {
        match self.airlock.phase() {
            AirlockPhase::ExteriorReady => {
                if self.airlock.occupant().is_some() {
                    if self.airlock.state.outer_hatch_open {
                        InboundStage::Captured
                    } else {
                        InboundStage::ExteriorSealed
                    }
                } else {
                    InboundStage::ExteriorReady
                }
            }
            AirlockPhase::Pressurizing => InboundStage::Pressurizing,
            AirlockPhase::EqualizingCabin => InboundStage::EqualizingCabin,
            AirlockPhase::CabinReady => InboundStage::CabinReady,
            AirlockPhase::Fault => InboundStage::Fault,
            AirlockPhase::Depressurizing | AirlockPhase::EqualizingExterior => {
                InboundStage::Inactive
            }
        }
    }

    pub fn capture_dwell_s(&self) -> f64 {
        self.capture_dwell_s
    }

    /// Evaluate capture gates and accumulate capture dwell at fixed steps.
    ///
    /// A failed gate, an unsafe chamber, or invalid input resets dwell. A
    /// successful acceptance stores only the occupant identity; it does not
    /// touch suit pose or automatically close the outer hatch.
    pub fn evaluate_capture(
        &mut self,
        occupant: OccupantId,
        gates_passed: bool,
        dt_s: f64,
        required_dwell_s: f64,
    ) -> CaptureProgress {
        if !dt_s.is_finite() || dt_s < 0.0 {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::InvalidDt);
        }
        if !required_dwell_s.is_finite() || required_dwell_s < 0.0 {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::InvalidDwell);
        }
        if let Err(error) = self.airlock.ensure_operational() {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(error);
        }
        if self.airlock.state.occupant.is_some() {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::OccupantPresent);
        }
        if self.airlock.state.phase != AirlockPhase::ExteriorReady {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::WrongPhase);
        }
        if !self.airlock.state.outer_hatch_open {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::HatchNotOpen);
        }
        if self.airlock.state.inner_hatch_open {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::HatchInterlock);
        }
        if !self
            .airlock
            .pressure_matches(self.airlock.config.exterior_pressure_pa)
        {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::PressureMismatch);
        }
        if !gates_passed {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::CaptureGateFailed);
        }

        let dwell = self.capture_dwell_s + dt_s;
        if !dwell.is_finite() {
            self.capture_dwell_s = 0.0;
            return CaptureProgress::Rejected(AirlockError::InvalidDt);
        }
        self.capture_dwell_s = dwell;
        if dwell < required_dwell_s {
            return CaptureProgress::Pending { dwell_s: dwell };
        }
        match self.airlock.capture(occupant) {
            Ok(()) => {
                self.capture_dwell_s = 0.0;
                CaptureProgress::Accepted
            }
            Err(error) => {
                self.capture_dwell_s = 0.0;
                CaptureProgress::Rejected(error)
            }
        }
    }

    pub fn seal_exterior(&mut self) -> Result<(), AirlockError> {
        self.airlock.seal_exterior()
    }

    pub fn request_pressurization(&mut self) -> Result<(), AirlockError> {
        self.airlock.request_pressurization()
    }

    pub fn set_service_active(&mut self, active: bool) -> Result<(), AirlockError> {
        self.airlock.set_service_active(active)
    }

    pub fn step(&mut self, dt_s: f64) -> Result<(), AirlockError> {
        self.airlock.step(dt_s)
    }
}

/// The outbound EVA state-machine view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundStage {
    CabinReady,
    Depressurizing,
    EqualizingExterior,
    ExteriorReady,
    Inactive,
    Fault,
}

/// Outbound chamber-reset and undock driver.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboundCycle {
    airlock: Airlock,
}

impl OutboundCycle {
    pub fn new(airlock: Airlock) -> Self {
        Self { airlock }
    }

    pub fn from_config(config: AirlockConfig) -> Self {
        Self::new(Airlock::new(config))
    }

    pub fn airlock(&self) -> &Airlock {
        &self.airlock
    }

    pub fn airlock_mut(&mut self) -> &mut Airlock {
        &mut self.airlock
    }

    pub fn into_airlock(self) -> Airlock {
        self.airlock
    }

    pub fn stage(&self) -> OutboundStage {
        match self.airlock.phase() {
            AirlockPhase::CabinReady => OutboundStage::CabinReady,
            AirlockPhase::Depressurizing => OutboundStage::Depressurizing,
            AirlockPhase::EqualizingExterior => OutboundStage::EqualizingExterior,
            AirlockPhase::ExteriorReady => OutboundStage::ExteriorReady,
            AirlockPhase::Fault => OutboundStage::Fault,
            AirlockPhase::Pressurizing | AirlockPhase::EqualizingCabin => OutboundStage::Inactive,
        }
    }

    pub fn begin_outbound(&mut self) -> Result<(), AirlockError> {
        self.airlock.begin_outbound()
    }

    pub fn request_depressurization(&mut self) -> Result<(), AirlockError> {
        self.airlock.request_depressurization()
    }

    pub fn set_hatch_open(&mut self, hatch: Hatch, open: bool) -> Result<(), AirlockError> {
        self.airlock.set_hatch_open(hatch, open)
    }

    pub fn step(&mut self, dt_s: f64) -> Result<(), AirlockError> {
        self.airlock.step(dt_s)
    }

    pub fn undock(&mut self) -> Result<OccupantId, AirlockError> {
        self.airlock.undock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 0.1;
    const OCCUPANT: OccupantId = 42;

    fn test_config() -> AirlockConfig {
        AirlockConfig {
            volume_m3: 2.0,
            temperature_k: 300.0,
            gas_constant_j_kg_k: 300.0,
            cabin_pressure_pa: 100_000.0,
            exterior_pressure_pa: 0.0,
            pressurization_target_pa: 60_000.0,
            depressurization_target_pa: 20_000.0,
            pressurization_rate_kg_s: 0.5,
            equalization_rate_kg_s: 1.0,
            vent_rate_kg_s: 0.5,
            pressure_tolerance_pa: 50.0,
            equalization_dwell_s: 0.5,
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        let tolerance = 1.0e-8 * expected.abs().max(1.0);
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected}, got {actual}"
        );
    }

    fn captured_airlock(config: AirlockConfig) -> Airlock {
        let mut airlock = Airlock::new(config);
        airlock.open_outer().unwrap();
        airlock.capture(OCCUPANT).unwrap();
        airlock.seal_exterior().unwrap();
        airlock.request_pressurization().unwrap();
        airlock
    }

    fn advance_until(airlock: &mut Airlock, target: AirlockPhase) {
        for _ in 0..10_000 {
            if airlock.phase() == target {
                return;
            }
            assert!(!airlock.is_fault(), "unexpected airlock fault");
            airlock.step(DT).unwrap();
        }
        panic!("did not reach {target:?}");
    }

    fn cabin_ready_airlock(config: AirlockConfig) -> Airlock {
        let mut airlock = captured_airlock(config);
        advance_until(&mut airlock, AirlockPhase::CabinReady);
        airlock
    }

    #[test]
    fn pressurization_matches_mass_reference_without_overshoot() {
        let config = test_config();
        let scale = config.volume_m3 / (config.gas_constant_j_kg_k * config.temperature_k);
        let target_mass = config.pressurization_target_pa * scale;
        let mut expected_mass = config.exterior_pressure_pa * scale;
        let mut airlock = captured_airlock(config);

        for _ in 0..1_000 {
            if airlock.phase() != AirlockPhase::Pressurizing {
                break;
            }
            let max_delta = config.pressurization_rate_kg_s * DT;
            let delta = (target_mass - expected_mass)
                .clamp(-max_delta, max_delta)
                .max(0.0);
            expected_mass += delta;
            airlock.step(DT).unwrap();

            assert_close(airlock.gas_kg(), expected_mass);
            assert_close(airlock.pressure_pa(), expected_mass / scale);
            assert!(airlock.pressure_pa() <= config.pressurization_target_pa + 1.0e-7);
            assert!(!airlock.state.inner_hatch_open);
            assert!(!airlock.state.outer_hatch_open);
        }
        assert_eq!(airlock.phase(), AirlockPhase::EqualizingCabin);

        let paused = airlock.clone();
        airlock.step(0.0).unwrap();
        assert_eq!(airlock.state(), paused.state());
    }

    #[test]
    fn equalization_requires_tolerance_dwell_and_closed_hatches() {
        let config = test_config();
        let scale = config.volume_m3 / (config.gas_constant_j_kg_k * config.temperature_k);
        let state = AirlockState {
            phase: AirlockPhase::EqualizingCabin,
            pressure_pa: config.cabin_pressure_pa,
            gas_kg: config.cabin_pressure_pa * scale,
            occupant: Some(OCCUPANT),
            ..AirlockState::default()
        };
        let mut airlock = Airlock::from_state(config, state);

        assert!(airlock.open_inner().is_err());
        airlock.step(0.25).unwrap();
        assert_eq!(airlock.phase(), AirlockPhase::EqualizingCabin);
        assert_close(airlock.state.equalization_elapsed_s, 0.25);
        assert!(!airlock.state.inner_hatch_open);
        assert!(!airlock.state.outer_hatch_open);

        airlock.step(0.25).unwrap();
        assert_eq!(airlock.phase(), AirlockPhase::CabinReady);
        assert!(!airlock.state.inner_hatch_open);
        airlock.open_inner().unwrap();
        assert!(airlock.state.inner_hatch_open);
        assert!(airlock.set_hatch_open(Hatch::Outer, true).is_err());
        assert!(!airlock.state.outer_hatch_open);
    }

    #[test]
    fn equalization_mismatch_resets_dwell() {
        let mut config = test_config();
        config.equalization_rate_kg_s = 0.0;
        let scale = config.volume_m3 / (config.gas_constant_j_kg_k * config.temperature_k);
        let pressure = config.cabin_pressure_pa - 1_000.0;
        let state = AirlockState {
            phase: AirlockPhase::EqualizingCabin,
            pressure_pa: pressure,
            gas_kg: pressure * scale,
            occupant: Some(OCCUPANT),
            equalization_elapsed_s: 0.4,
            ..AirlockState::default()
        };
        let mut airlock = Airlock::from_state(config, state);
        airlock.step(DT).unwrap();
        assert_eq!(airlock.phase(), AirlockPhase::EqualizingCabin);
        assert_eq!(airlock.state.equalization_elapsed_s, 0.0);
        assert!(!airlock.state.inner_hatch_open);
        assert!(!airlock.state.outer_hatch_open);
    }

    #[test]
    fn inbound_cycle_supports_explicit_service_and_cancels_on_hatch_open() {
        let mut cycle = InboundCycle::from_config(test_config());
        cycle.airlock_mut().open_outer().unwrap();

        assert!(matches!(
            cycle.evaluate_capture(OCCUPANT, true, 0.25, 0.5),
            CaptureProgress::Pending { .. }
        ));
        assert!(matches!(
            cycle.evaluate_capture(OCCUPANT, false, 0.25, 0.5),
            CaptureProgress::Rejected(AirlockError::CaptureGateFailed)
        ));
        assert_eq!(cycle.capture_dwell_s(), 0.0);
        assert!(matches!(
            cycle.evaluate_capture(OCCUPANT, true, 0.25, 0.5),
            CaptureProgress::Pending { .. }
        ));
        assert!(matches!(
            cycle.evaluate_capture(OCCUPANT, true, 0.25, 0.5),
            CaptureProgress::Accepted
        ));
        assert_eq!(cycle.stage(), InboundStage::Captured);

        cycle.seal_exterior().unwrap();
        assert_eq!(cycle.stage(), InboundStage::ExteriorSealed);
        cycle.request_pressurization().unwrap();
        assert_eq!(cycle.stage(), InboundStage::Pressurizing);
        advance_until(cycle.airlock_mut(), AirlockPhase::CabinReady);
        assert_eq!(cycle.stage(), InboundStage::CabinReady);

        // Capture and pressure transitions never implicitly enable service.
        assert!(!cycle.airlock().service_active());
        cycle.set_service_active(true).unwrap();
        assert!(cycle.airlock().service_active());
        cycle.airlock_mut().open_inner().unwrap();
        assert!(!cycle.airlock().service_active());
        assert!(cycle.set_service_active(true).is_err());
    }

    #[test]
    fn outbound_cycle_enforces_vent_and_exterior_interlocks() {
        let config = test_config();
        let mut airlock = cabin_ready_airlock(config);
        airlock.begin_outbound().unwrap();
        assert_eq!(airlock.phase(), AirlockPhase::Depressurizing);
        assert!(!airlock.state.inner_hatch_open);
        assert!(!airlock.state.outer_hatch_open);
        assert!(!airlock.service_active());

        let mut previous_pressure = airlock.pressure_pa();
        for _ in 0..1_000 {
            if airlock.phase() != AirlockPhase::Depressurizing {
                break;
            }
            airlock.step(DT).unwrap();
            assert!(airlock.pressure_pa() <= previous_pressure + 1.0e-7);
            assert!(airlock.pressure_pa() >= config.depressurization_target_pa - 1.0e-7);
            assert!(!airlock.state.outer_hatch_open);
            previous_pressure = airlock.pressure_pa();
        }
        assert_eq!(airlock.phase(), AirlockPhase::EqualizingExterior);
        assert!(airlock.open_outer().is_err());

        advance_until(&mut airlock, AirlockPhase::ExteriorReady);
        assert!(!airlock.state.outer_hatch_open);
        airlock.open_outer().unwrap();
        assert_eq!(airlock.undock().unwrap(), OCCUPANT);
        assert_eq!(airlock.occupant(), None);
    }

    #[test]
    fn snapshot_restore_replays_identically() {
        let mut original = captured_airlock(test_config());
        original.step(DT).unwrap();
        let mut restored = Airlock::from_state(*original.config(), original.state().clone());
        assert_eq!(restored.state(), original.state());

        for _ in 0..100 {
            original.step(DT).unwrap();
            restored.step(DT).unwrap();
        }
        assert_eq!(original.state(), restored.state());
    }

    #[test]
    fn invalid_config_fails_closed() {
        let mut configs = Vec::new();
        let mut zero_volume = test_config();
        zero_volume.volume_m3 = 0.0;
        configs.push(zero_volume);
        let mut non_finite = test_config();
        non_finite.temperature_k = f64::NAN;
        configs.push(non_finite);
        let mut negative_rate = test_config();
        negative_rate.vent_rate_kg_s = -1.0;
        configs.push(negative_rate);
        let mut bad_targets = test_config();
        bad_targets.pressurization_target_pa = bad_targets.cabin_pressure_pa + 1.0;
        configs.push(bad_targets);

        for config in configs {
            let mut airlock = Airlock::new(config);
            assert_eq!(airlock.phase(), AirlockPhase::Fault);
            assert!(airlock.config_error().is_some());
            assert!(!airlock.state.inner_hatch_open);
            assert!(!airlock.state.outer_hatch_open);
            assert!(!airlock.service_active());
            assert!(airlock.open_outer().is_err());
            assert!(airlock.set_service_active(true).is_err());
            airlock.step(DT).unwrap();
            assert_eq!(airlock.phase(), AirlockPhase::Fault);
        }
    }

    #[test]
    fn invalid_restored_hatches_fail_closed() {
        let config = test_config();
        let mut state = Airlock::new(config).into_state();
        state.inner_hatch_open = true;
        state.outer_hatch_open = true;
        let airlock = Airlock::from_state(config, state);
        assert_eq!(airlock.phase(), AirlockPhase::Fault);
        assert!(!airlock.state.inner_hatch_open);
        assert!(!airlock.state.outer_hatch_open);
        assert!(!airlock.service_active());
    }
}
