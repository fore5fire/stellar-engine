//! Pure fixed-step EVA suit life support.
//!
//! This module is deliberately independent of Bevy and of the physics
//! integrator. It does not own a suit pose, velocity, capture dwell, or thrust
//! solver. The caller supplies the applied throttle and the actual delta-v
//! used by that solver. All durations are simulated seconds; render frames and
//! wall-clock time never affect resource accounting.
//!
//! The module is not registered in `main.rs` yet. Its unit tests can be run
//! by including this file from a test harness with the `serde` dependency.

use serde::{Deserialize, Serialize};

/// Consumable suit resources.
///
/// `jet_delta_v_mps` is a propellant budget, not a change to suit mass. The
/// state is serialisable so a suit snapshot can carry it with the suit.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LifeSupportState {
    /// Remaining oxygen, kilograms.
    pub oxygen_kg: f64,
    /// Remaining electrical energy, joules.
    pub energy_j: f64,
    /// Remaining jet propellant expressed as delta-v, metres per second.
    pub jet_delta_v_mps: f64,
}

impl Default for LifeSupportState {
    fn default() -> Self {
        Self::new(&LifeSupportConfig::default())
    }
}

/// Capacities, consumption rates, and airlock service rates for a suit.
///
/// Rates are expressed per simulated second. Invalid or negative numeric
/// configuration values are treated as zero when a step is performed, keeping
/// malformed input from introducing NaNs or negative resource debt.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LifeSupportConfig {
    /// Oxygen capacity, kilograms.
    pub oxygen_capacity_kg: f64,
    /// Electrical energy capacity, joules.
    pub energy_capacity_j: f64,
    /// Jet propellant capacity, metres per second of delta-v.
    pub jet_delta_v_capacity_mps: f64,
    /// Base oxygen consumption, kilograms per second.
    pub base_o2_rate: f64,
    /// Additional oxygen consumption at unit exertion, kilograms per second.
    pub exertion_o2_rate: f64,
    /// Idle electrical draw, watts.
    pub idle_power_w: f64,
    /// CO2 scrubber electrical draw, watts.
    pub scrubber_power_w: f64,
    /// Electrical draw at unit applied throttle, watts.
    pub thrust_power_w: f64,
    /// Airlock oxygen refill rate, kilograms per second.
    pub oxygen_service_rate: f64,
    /// Airlock electrical refill rate, joules per second.
    pub energy_service_rate: f64,
    /// Airlock jet delta-v refill rate, metres per second per second.
    pub jet_delta_v_service_rate: f64,
}

impl Default for LifeSupportConfig {
    fn default() -> Self {
        Self {
            oxygen_capacity_kg: 2.0,
            energy_capacity_j: 10_000.0,
            jet_delta_v_capacity_mps: 100.0,
            base_o2_rate: 0.001,
            exertion_o2_rate: 0.004,
            idle_power_w: 10.0,
            scrubber_power_w: 20.0,
            thrust_power_w: 200.0,
            oxygen_service_rate: 0.02,
            energy_service_rate: 1_000.0,
            jet_delta_v_service_rate: 10.0,
        }
    }
}

/// Depletion flags and control gates derived from the current resources.
///
/// These flags do not implement death, respawn, or any change to gravity,
/// mass, contacts, tethers, or walking physics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSupportFlags {
    pub oxygen_depleted: bool,
    pub energy_depleted: bool,
    pub jet_delta_v_depleted: bool,
    /// True exactly while oxygen is depleted.
    pub critical_life_support: bool,
    /// Translation thrust requires both electrical energy and jet delta-v.
    pub translation_thrust_enabled: bool,
    /// Scrubbing requires both oxygen and electrical energy.
    pub scrubber_enabled: bool,
}

/// Explicit airlock service intent.
///
/// Capture and pinning alone do not refill resources. All three conditions
/// must hold for service to be active: the suit is pinned, the airlock is
/// compatible, and the player explicitly requests service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirlockService {
    pub pinned: bool,
    pub compatible_airlock: bool,
    pub requested: bool,
}

impl AirlockService {
    pub const fn new(pinned: bool, compatible_airlock: bool, requested: bool) -> Self {
        Self {
            pinned,
            compatible_airlock,
            requested,
        }
    }

    pub const fn active(&self) -> bool {
        self.pinned && self.compatible_airlock && self.requested
    }
}

impl LifeSupportState {
    /// Create a full state using the supplied capacities.
    pub fn new(config: &LifeSupportConfig) -> Self {
        let config = config.sanitized();
        Self {
            oxygen_kg: config.oxygen_capacity_kg,
            energy_j: config.energy_capacity_j,
            jet_delta_v_mps: config.jet_delta_v_capacity_mps,
        }
    }

    /// Derive depletion flags and control gates from the current resources.
    pub fn flags(&self) -> LifeSupportFlags {
        let oxygen_depleted = depleted(self.oxygen_kg);
        let energy_depleted = depleted(self.energy_j);
        let jet_delta_v_depleted = depleted(self.jet_delta_v_mps);
        LifeSupportFlags {
            oxygen_depleted,
            energy_depleted,
            jet_delta_v_depleted,
            critical_life_support: oxygen_depleted,
            translation_thrust_enabled: !energy_depleted && !jet_delta_v_depleted,
            scrubber_enabled: !oxygen_depleted && !energy_depleted,
        }
    }

    pub fn translation_thrust_enabled(&self) -> bool {
        self.flags().translation_thrust_enabled
    }

    pub fn scrubber_enabled(&self) -> bool {
        self.flags().scrubber_enabled
    }

    pub fn critical_life_support(&self) -> bool {
        self.flags().critical_life_support
    }

    /// Advance one free-suit fixed simulation step.
    ///
    /// `exertion` and `applied_throttle` are clamped to `0..=1`.
    /// `applied_throttle` is q after the suit solver's resource limiting, and
    /// `applied_delta_v_mps` is the actual delta-v used by that solver, not the
    /// requested impulse. If energy or jet delta-v is already depleted, both
    /// are forced to zero for this step. The scrubber draw is omitted when
    /// oxygen or energy is already depleted. Resources are clamped at zero.
    ///
    /// Non-positive or non-finite `dt_s` leaves the state unchanged.
    pub fn step_free(
        &mut self,
        config: &LifeSupportConfig,
        dt_s: f64,
        exertion: f64,
        applied_throttle: f64,
        applied_delta_v_mps: f64,
    ) -> LifeSupportFlags {
        if !valid_dt(dt_s) {
            return self.flags();
        }

        let config = config.sanitized();
        self.clamp_to_capacity(&config);
        let before = self.flags();
        let exertion = unit_interval(exertion);
        let (throttle, delta_v) = if before.translation_thrust_enabled {
            (
                unit_interval(applied_throttle),
                nonnegative(applied_delta_v_mps),
            )
        } else {
            (0.0, 0.0)
        };

        let oxygen_rate = config.base_o2_rate + config.exertion_o2_rate * exertion;
        let scrubber_power = if before.scrubber_enabled {
            config.scrubber_power_w
        } else {
            0.0
        };
        let thrust_power = if throttle > 0.0 && before.translation_thrust_enabled {
            config.thrust_power_w * throttle
        } else {
            0.0
        };
        let power_rate = config.idle_power_w + scrubber_power + thrust_power;

        self.oxygen_kg = (self.oxygen_kg - oxygen_rate * dt_s).max(0.0);
        self.energy_j = (self.energy_j - power_rate * dt_s).max(0.0);
        self.jet_delta_v_mps = (self.jet_delta_v_mps - delta_v).max(0.0);
        self.flags()
    }

    /// Advance one pinned-suit fixed simulation step.
    ///
    /// Pinned suits use idle consumption: base oxygen use plus idle power and
    /// any available scrubber power. There is no exertion or thruster draw.
    /// Service refills are applied only when [`AirlockService::active`] is
    /// true, and are net of that idle consumption. Every resource is clamped
    /// to its configured capacity. Capture alone therefore cannot refill a
    /// suit, and servicing does not touch pose or velocity.
    ///
    /// Non-positive or non-finite `dt_s` leaves the state unchanged.
    pub fn step_pinned(
        &mut self,
        config: &LifeSupportConfig,
        dt_s: f64,
        service: AirlockService,
    ) -> LifeSupportFlags {
        if !valid_dt(dt_s) {
            return self.flags();
        }

        let config = config.sanitized();
        self.clamp_to_capacity(&config);
        let before = self.flags();
        let scrubber_power = if before.scrubber_enabled {
            config.scrubber_power_w
        } else {
            0.0
        };
        let power_rate = config.idle_power_w + scrubber_power;
        let servicing = service.active();
        let oxygen_refill = if servicing {
            config.oxygen_service_rate * dt_s
        } else {
            0.0
        };
        let energy_refill = if servicing {
            config.energy_service_rate * dt_s
        } else {
            0.0
        };
        let jet_refill = if servicing {
            config.jet_delta_v_service_rate * dt_s
        } else {
            0.0
        };

        self.oxygen_kg = clamp_resource(
            self.oxygen_kg - config.base_o2_rate * dt_s + oxygen_refill,
            config.oxygen_capacity_kg,
        );
        self.energy_j = clamp_resource(
            self.energy_j - power_rate * dt_s + energy_refill,
            config.energy_capacity_j,
        );
        self.jet_delta_v_mps = clamp_resource(
            self.jet_delta_v_mps + jet_refill,
            config.jet_delta_v_capacity_mps,
        );
        self.flags()
    }

    fn clamp_to_capacity(&mut self, config: &LifeSupportConfig) {
        self.oxygen_kg = clamp_resource(self.oxygen_kg, config.oxygen_capacity_kg);
        self.energy_j = clamp_resource(self.energy_j, config.energy_capacity_j);
        self.jet_delta_v_mps =
            clamp_resource(self.jet_delta_v_mps, config.jet_delta_v_capacity_mps);
    }
}

impl LifeSupportConfig {
    fn sanitized(self) -> Self {
        Self {
            oxygen_capacity_kg: nonnegative(self.oxygen_capacity_kg),
            energy_capacity_j: nonnegative(self.energy_capacity_j),
            jet_delta_v_capacity_mps: nonnegative(self.jet_delta_v_capacity_mps),
            base_o2_rate: nonnegative(self.base_o2_rate),
            exertion_o2_rate: nonnegative(self.exertion_o2_rate),
            idle_power_w: nonnegative(self.idle_power_w),
            scrubber_power_w: nonnegative(self.scrubber_power_w),
            thrust_power_w: nonnegative(self.thrust_power_w),
            oxygen_service_rate: nonnegative(self.oxygen_service_rate),
            energy_service_rate: nonnegative(self.energy_service_rate),
            jet_delta_v_service_rate: nonnegative(self.jet_delta_v_service_rate),
        }
    }
}

fn valid_dt(dt_s: f64) -> bool {
    dt_s.is_finite() && dt_s > 0.0
}

fn depleted(value: f64) -> bool {
    !value.is_finite() || value <= 0.0
}

fn nonnegative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn unit_interval(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn clamp_resource(value: f64, capacity: f64) -> f64 {
    nonnegative(value).min(nonnegative(capacity))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> LifeSupportConfig {
        LifeSupportConfig {
            oxygen_capacity_kg: 10.0,
            energy_capacity_j: 1_000.0,
            jet_delta_v_capacity_mps: 100.0,
            base_o2_rate: 0.1,
            exertion_o2_rate: 0.2,
            idle_power_w: 10.0,
            scrubber_power_w: 5.0,
            thrust_power_w: 20.0,
            oxygen_service_rate: 1.0,
            energy_service_rate: 100.0,
            jet_delta_v_service_rate: 10.0,
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1.0e-12,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn free_steps_consume_configured_rates() {
        let config = test_config();
        let mut state = LifeSupportState::new(&config);

        let flags = state.step_free(&config, 2.0, 0.5, 0.25, 3.0);

        // Oxygen: (0.1 + 0.2 * 0.5) * 2 = 0.4 kg.
        assert_close(state.oxygen_kg, 9.6);
        // Power: (10 idle + 5 scrubber + 20 * 0.25 thrust) * 2 = 40 J.
        assert_close(state.energy_j, 960.0);
        assert_close(state.jet_delta_v_mps, 97.0);
        assert!(flags.translation_thrust_enabled);
        assert!(flags.scrubber_enabled);

        // A zero-length step is not a render-frame or wall-clock update.
        let before = state;
        state.step_free(&config, 0.0, 1.0, 1.0, 10.0);
        assert_eq!(state, before);
    }

    #[test]
    fn depletion_clamps_resources_and_sets_control_gates() {
        let config = test_config();
        let mut state = LifeSupportState {
            oxygen_kg: 0.05,
            energy_j: 5.0,
            jet_delta_v_mps: 0.1,
        };

        let flags = state.step_free(&config, 1.0, 1.0, 1.0, 1.0);

        assert_eq!(state.oxygen_kg, 0.0);
        assert_eq!(state.energy_j, 0.0);
        assert_eq!(state.jet_delta_v_mps, 0.0);
        assert!(flags.oxygen_depleted);
        assert!(flags.energy_depleted);
        assert!(flags.jet_delta_v_depleted);
        assert!(flags.critical_life_support);
        assert!(!flags.translation_thrust_enabled);
        assert!(!flags.scrubber_enabled);
    }

    #[test]
    fn depletion_gates_are_independent() {
        let no_energy = LifeSupportState {
            oxygen_kg: 1.0,
            energy_j: 0.0,
            jet_delta_v_mps: 1.0,
        };
        let flags = no_energy.flags();
        assert!(!flags.translation_thrust_enabled);
        assert!(!flags.scrubber_enabled);
        assert!(!flags.critical_life_support);

        let no_oxygen = LifeSupportState {
            oxygen_kg: 0.0,
            energy_j: 1.0,
            jet_delta_v_mps: 1.0,
        };
        let flags = no_oxygen.flags();
        assert!(flags.critical_life_support);
        assert!(!flags.scrubber_enabled);
        assert!(flags.translation_thrust_enabled);

        let no_jet = LifeSupportState {
            oxygen_kg: 1.0,
            energy_j: 1.0,
            jet_delta_v_mps: 0.0,
        };
        let flags = no_jet.flags();
        assert!(!flags.translation_thrust_enabled);
        assert!(flags.scrubber_enabled);
        assert!(!flags.critical_life_support);
    }

    #[test]
    fn airlock_service_is_explicit_net_and_capacity_limited() {
        let config = test_config();
        let mut state = LifeSupportState {
            oxygen_kg: 5.0,
            energy_j: 500.0,
            jet_delta_v_mps: 50.0,
        };
        let capture_only = AirlockService::new(true, true, false);
        let servicing = AirlockService::new(true, true, true);

        // Capture/pinning without an explicit service request only consumes.
        state.step_pinned(&config, 1.0, capture_only);
        assert_close(state.oxygen_kg, 4.9);
        assert_close(state.energy_j, 485.0);
        assert_close(state.jet_delta_v_mps, 50.0);

        // Service refills at the configured rates after idle consumption.
        state.step_pinned(&config, 1.0, servicing);
        assert_close(state.oxygen_kg, 5.8);
        assert_close(state.energy_j, 570.0);
        assert_close(state.jet_delta_v_mps, 60.0);

        let mut full = LifeSupportState::new(&config);
        full.step_pinned(&config, 10.0, servicing);
        assert_eq!(full.oxygen_kg, config.oxygen_capacity_kg);
        assert_eq!(full.energy_j, config.energy_capacity_j);
        assert_eq!(full.jet_delta_v_mps, config.jet_delta_v_capacity_mps);
    }

    #[test]
    fn incompatible_or_unpinned_service_does_not_refill() {
        let config = test_config();
        let mut state = LifeSupportState {
            oxygen_kg: 5.0,
            energy_j: 500.0,
            jet_delta_v_mps: 50.0,
        };

        state.step_pinned(&config, 1.0, AirlockService::new(false, true, true));
        assert_close(state.oxygen_kg, 4.9);
        assert_close(state.energy_j, 485.0);
        assert_close(state.jet_delta_v_mps, 50.0);
    }
}
