//! Pure, presentation-only airlock HUD formatters.
//!
//! These functions read authoritative [`AirlockConfig`] and [`AirlockState`]
//! values and return text. They never mutate the chamber, issue a command, or
//! use wall-clock time, render frames, or interpolation. The authoritative
//! phase remains the source of cycle readiness; pressure and dwell values are
//! never used to promote a phase in this module.
//!
//! This module is intentionally not registered in `main.rs` yet. Registering
//! it and connecting its rows to the demo HUD are separate wiring changes.

use crate::airlock::{AirlockConfig, AirlockPhase, AirlockState, Hatch};

/// Return the exact fixed status token for an authoritative cycle phase.
pub const fn phase_label(phase: AirlockPhase) -> &'static str {
    match phase {
        AirlockPhase::ExteriorReady => "EXTERIOR READY",
        AirlockPhase::Pressurizing => "PRESSURIZING",
        AirlockPhase::EqualizingCabin => "CABIN EQUALIZING",
        AirlockPhase::CabinReady => "CABIN READY",
        AirlockPhase::Depressurizing => "DEPRESSURIZING",
        AirlockPhase::EqualizingExterior => "EXTERIOR EQUALIZING",
        AirlockPhase::Fault => "FAULT",
    }
}

/// Format a phase, including an explicit reason for a fault.
///
/// `fault_reason` is used only when `phase` is [`AirlockPhase::Fault`]. It is
/// a reason, not an already prefixed status (for example, `"PRESSURE
/// NON-FINITE"`). Missing or empty reasons fail closed as `INVALID STATE`.
pub fn format_phase_status(phase: AirlockPhase, fault_reason: Option<&str>) -> String {
    if phase == AirlockPhase::Fault {
        let reason = fault_reason
            .filter(|reason| !reason.is_empty())
            .unwrap_or("INVALID STATE");
        format!("FAULT: {}", ascii_text(reason))
    } else {
        phase_label(phase).to_string()
    }
}

/// Format the first fixed airlock row with an ASCII port label.
pub fn format_phase_row(
    port_label: &str,
    phase: AirlockPhase,
    fault_reason: Option<&str>,
) -> String {
    format!(
        "AIRLOCK: {}   PHASE: {}",
        ascii_text(port_label),
        format_phase_status(phase, fault_reason)
    )
}

/// The pressure boundary or intermediate target associated with a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressureTarget {
    Pressurization,
    Cabin,
    Depressurization,
    Exterior,
}

impl PressureTarget {
    /// Select the target shown for a phase. Fault has no transfer target.
    pub const fn from_phase(phase: AirlockPhase) -> Option<Self> {
        match phase {
            AirlockPhase::ExteriorReady => Some(Self::Exterior),
            AirlockPhase::Pressurizing => Some(Self::Pressurization),
            AirlockPhase::EqualizingCabin | AirlockPhase::CabinReady => Some(Self::Cabin),
            AirlockPhase::Depressurizing => Some(Self::Depressurization),
            AirlockPhase::EqualizingExterior => Some(Self::Exterior),
            AirlockPhase::Fault => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pressurization => "PRESSURIZATION",
            Self::Cabin => "CABIN",
            Self::Depressurization => "DEPRESSURIZATION",
            Self::Exterior => "EXTERIOR",
        }
    }

    fn pressure_pa(self, config: &AirlockConfig) -> f64 {
        match self {
            Self::Pressurization => config.pressurization_target_pa,
            Self::Cabin => config.cabin_pressure_pa,
            Self::Depressurization => config.depressurization_target_pa,
            Self::Exterior => config.exterior_pressure_pa,
        }
    }
}

/// Immutable pressure values used by the fixed pressure rows.
#[derive(Clone, Debug, PartialEq)]
pub struct PressureView {
    pub chamber_pa: f64,
    pub cabin_pa: f64,
    pub exterior_pa: f64,
    pub target: Option<PressureTarget>,
    pub target_pa: Option<f64>,
    pub tolerance_pa: f64,
    /// `chamber_pa - target_pa`, or `None` when that subtraction is not a
    /// valid finite readout.
    pub error_pa: Option<f64>,
    pub gas_kg: f64,
}

impl PressureView {
    pub fn new(config: &AirlockConfig, state: &AirlockState) -> Self {
        let target = PressureTarget::from_phase(state.phase);
        let target_pa = target.map(|target| target.pressure_pa(config));
        let error_pa = target_pa.and_then(|target_pa| {
            if valid_pressure(state.pressure_pa)
                && valid_pressure(target_pa)
                && valid_nonnegative(config.pressure_tolerance_pa)
            {
                let error = state.pressure_pa - target_pa;
                error.is_finite().then_some(error)
            } else {
                None
            }
        });
        Self {
            chamber_pa: state.pressure_pa,
            cabin_pa: config.cabin_pressure_pa,
            exterior_pa: config.exterior_pressure_pa,
            target,
            target_pa,
            tolerance_pa: config.pressure_tolerance_pa,
            error_pa,
            gas_kg: state.gas_kg,
        }
    }

    /// Format chamber, cabin, and exterior pressures in pascals.
    pub fn format_pressure_row(&self) -> String {
        format!(
            "CHAMBER: {}   CABIN: {}   EXTERIOR: {}",
            format_pressure_pa(self.chamber_pa),
            format_pressure_pa(self.cabin_pa),
            format_pressure_pa(self.exterior_pa)
        )
    }

    /// Format the active target, signed boundary error, and tolerance.
    pub fn format_target_row(&self) -> String {
        let target = self.target.map_or("NO TRANSFER", PressureTarget::as_str);
        format!(
            "TARGET: {}   ERROR: {}   TOLERANCE: {}",
            target,
            format_pressure_error(self.error_pa),
            format_pressure_pa(self.tolerance_pa)
        )
    }

    pub fn format_gas(&self) -> String {
        format_gas_kg(self.gas_kg)
    }
}

/// Format one pressure in pascals. Negative and non-finite values are invalid
/// readouts, not values to clamp into apparently valid chamber readings.
pub fn format_pressure_pa(value_pa: f64) -> String {
    if valid_pressure(value_pa) {
        format!("{value_pa:.1} Pa")
    } else {
        "n/a".to_string()
    }
}

/// Format a signed pressure error in pascals.
pub fn format_pressure_error(error_pa: Option<f64>) -> String {
    match error_pa {
        Some(error_pa) if error_pa.is_finite() => format!("{error_pa:+.1} Pa"),
        _ => "n/a".to_string(),
    }
}

/// Format gas mass in kilograms without emitting NaN or infinity.
pub fn format_gas_kg(gas_kg: f64) -> String {
    if valid_nonnegative(gas_kg) {
        format!("{gas_kg:.3} kg")
    } else {
        "n/a".to_string()
    }
}

/// Display state of the authoritative equalization dwell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleStatus {
    NotApplicable,
    NotMatched,
    Reset,
    Accumulating,
    Complete,
}

/// Immutable equalization dwell readout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettleView {
    pub status: SettleStatus,
    pub elapsed_s: f64,
    pub required_s: f64,
}

impl SettleView {
    pub fn new(config: &AirlockConfig, state: &AirlockState) -> Self {
        let status = match state.phase {
            // Ready is authoritative. In particular, reaching the dwell
            // threshold while still equalizing does not promote the phase.
            AirlockPhase::ExteriorReady | AirlockPhase::CabinReady => SettleStatus::Complete,
            AirlockPhase::EqualizingCabin | AirlockPhase::EqualizingExterior => {
                let boundary_pa = if state.phase == AirlockPhase::EqualizingCabin {
                    config.cabin_pressure_pa
                } else {
                    config.exterior_pressure_pa
                };
                let matched =
                    pressure_matches(state.pressure_pa, boundary_pa, config.pressure_tolerance_pa);
                let conditions_maintained = !state.inner_hatch_open
                    && !state.outer_hatch_open
                    && valid_nonnegative(state.equalization_elapsed_s)
                    && valid_nonnegative(config.equalization_dwell_s);
                if !matched {
                    SettleStatus::NotMatched
                } else if !conditions_maintained
                    || state.equalization_elapsed_s >= config.equalization_dwell_s
                {
                    // A phase transition, not this formatter, owns readiness.
                    SettleStatus::Reset
                } else {
                    SettleStatus::Accumulating
                }
            }
            AirlockPhase::Pressurizing | AirlockPhase::Depressurizing | AirlockPhase::Fault => {
                SettleStatus::NotApplicable
            }
        };
        Self {
            status,
            elapsed_s: state.equalization_elapsed_s,
            required_s: config.equalization_dwell_s,
        }
    }

    pub fn format(&self) -> String {
        if !valid_nonnegative(self.elapsed_s) || !valid_nonnegative(self.required_s) {
            return "n/a".to_string();
        }
        match self.status {
            SettleStatus::NotApplicable => "n/a".to_string(),
            SettleStatus::NotMatched => "NOT MATCHED".to_string(),
            SettleStatus::Reset => "RESET".to_string(),
            SettleStatus::Accumulating => format!(
                "ACCUMULATING {:.2}/{:.2} s",
                self.elapsed_s, self.required_s
            ),
            SettleStatus::Complete => "COMPLETE".to_string(),
        }
    }
}

/// Format the three pressure/settle rows, including gas mass.
pub fn format_pressure_rows(config: &AirlockConfig, state: &AirlockState) -> [String; 3] {
    let pressure = PressureView::new(config, state);
    let settle = SettleView::new(config, state);
    [
        pressure.format_pressure_row(),
        pressure.format_target_row(),
        format!(
            "SETTLE: {}   GAS: {}",
            settle.format(),
            pressure.format_gas()
        ),
    ]
}

/// Actual hatch state plus a separate opening-permission or lock reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HatchView {
    pub hatch: Hatch,
    pub open: bool,
    /// `None` means no opening lock is reported. The actual `open` flag is
    /// independent of this permission and is never optimistically changed.
    pub lock_reason: Option<String>,
}

impl HatchView {
    pub fn new(hatch: Hatch, open: bool, lock_reason: Option<String>) -> Self {
        Self {
            hatch,
            open,
            lock_reason,
        }
    }

    /// Derive a display-only permission from the authoritative phase and
    /// pressure/hatch state. This does not issue or validate a command.
    pub fn from_state(config: &AirlockConfig, state: &AirlockState, hatch: Hatch) -> Self {
        let config_invalid = config.validate().is_err();
        let state_invalid =
            !valid_state_numbers(state) || (state.inner_hatch_open && state.outer_hatch_open);
        let lock_reason = if config_invalid || state_invalid {
            Some(if config_invalid {
                "FAULT: INVALID CONFIG".to_string()
            } else {
                "FAULT: INVALID STATE".to_string()
            })
        } else {
            hatch_lock_reason(config, state, hatch)
        };
        let open = match hatch {
            Hatch::Inner => state.inner_hatch_open,
            Hatch::Outer => state.outer_hatch_open,
        };
        Self::new(hatch, open, lock_reason)
    }

    pub fn format(&self) -> String {
        let state = if self.open { "OPEN" } else { "CLOSED" };
        let lock_reason = ascii_text(self.lock_reason.as_deref().unwrap_or("NONE"));
        format!(
            "{}: {}   LOCKED: {}",
            hatch_label(self.hatch),
            state,
            lock_reason
        )
    }
}

/// Format inner and outer hatch rows with independent actual state and lock
/// reasons. Both rows remain visible when either permission is blocked.
pub fn format_hatch_rows(config: &AirlockConfig, state: &AirlockState) -> [String; 2] {
    [
        HatchView::from_state(config, state, Hatch::Inner).format(),
        HatchView::from_state(config, state, Hatch::Outer).format(),
    ]
}

fn hatch_lock_reason(config: &AirlockConfig, state: &AirlockState, hatch: Hatch) -> Option<String> {
    match state.phase {
        AirlockPhase::Fault => Some("FAULT".to_string()),
        AirlockPhase::Pressurizing
        | AirlockPhase::EqualizingCabin
        | AirlockPhase::Depressurizing
        | AirlockPhase::EqualizingExterior => Some(phase_label(state.phase).to_string()),
        AirlockPhase::ExteriorReady => match hatch {
            // The inner hatch remains locked closed throughout the inbound
            // exterior-ready phase.
            Hatch::Inner => Some("EXTERIOR READY".to_string()),
            Hatch::Outer => {
                if state.inner_hatch_open {
                    Some("CLOSE INNER FIRST".to_string())
                } else if !pressure_matches(
                    state.pressure_pa,
                    config.exterior_pressure_pa,
                    config.pressure_tolerance_pa,
                ) {
                    Some("PRESSURE NOT MATCHED".to_string())
                } else {
                    None
                }
            }
        },
        AirlockPhase::CabinReady => match hatch {
            Hatch::Inner => {
                if state.outer_hatch_open {
                    Some("CLOSE OUTER FIRST".to_string())
                } else if !pressure_matches(
                    state.pressure_pa,
                    config.cabin_pressure_pa,
                    config.pressure_tolerance_pa,
                ) {
                    Some("PRESSURE NOT MATCHED".to_string())
                } else {
                    None
                }
            }
            // The outer hatch remains locked closed in the cabin-ready phase.
            Hatch::Outer => Some("CABIN READY".to_string()),
        },
    }
}

fn hatch_label(hatch: Hatch) -> &'static str {
    match hatch {
        Hatch::Inner => "INNER",
        Hatch::Outer => "OUTER",
    }
}

fn valid_pressure(value_pa: f64) -> bool {
    valid_nonnegative(value_pa)
}

fn valid_nonnegative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

fn valid_state_numbers(state: &AirlockState) -> bool {
    valid_nonnegative(state.pressure_pa)
        && valid_nonnegative(state.gas_kg)
        && valid_nonnegative(state.equalization_elapsed_s)
}

fn pressure_matches(pressure_pa: f64, boundary_pa: f64, tolerance_pa: f64) -> bool {
    valid_pressure(pressure_pa)
        && valid_pressure(boundary_pa)
        && valid_nonnegative(tolerance_pa)
        && (pressure_pa - boundary_pa).abs() <= tolerance_pa
}

fn ascii_text(text: &str) -> String {
    text.chars()
        .map(|character| {
            if (' '..='~').contains(&character) {
                character
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> AirlockConfig {
        AirlockConfig {
            cabin_pressure_pa: 101_325.0,
            exterior_pressure_pa: 0.0,
            pressurization_target_pa: 80_000.0,
            depressurization_target_pa: 10_000.0,
            pressure_tolerance_pa: 100.0,
            equalization_dwell_s: 0.5,
            ..AirlockConfig::default()
        }
    }

    fn state(phase: AirlockPhase, pressure_pa: f64) -> AirlockState {
        AirlockState {
            phase,
            pressure_pa,
            gas_kg: 12.345,
            occupant: Some(42),
            ..AirlockState::default()
        }
    }

    #[test]
    fn airlock_ui_phase_labels_match_state() {
        let cases = [
            (AirlockPhase::ExteriorReady, "EXTERIOR READY"),
            (AirlockPhase::Pressurizing, "PRESSURIZING"),
            (AirlockPhase::EqualizingCabin, "CABIN EQUALIZING"),
            (AirlockPhase::CabinReady, "CABIN READY"),
            (AirlockPhase::Depressurizing, "DEPRESSURIZING"),
            (AirlockPhase::EqualizingExterior, "EXTERIOR EQUALIZING"),
        ];
        for (phase, label) in cases {
            assert_eq!(phase_label(phase), label);
            assert_eq!(format_phase_status(phase, None), label);
        }
        assert_eq!(phase_label(AirlockPhase::Fault), "FAULT");
        assert_eq!(
            format_phase_row("Ship/Port-01", AirlockPhase::Fault, Some("BAD PRESSURE")),
            "AIRLOCK: Ship/Port-01   PHASE: FAULT: BAD PRESSURE"
        );
        assert_eq!(
            format_phase_status(AirlockPhase::Fault, None),
            "FAULT: INVALID STATE"
        );
        assert_eq!(
            format_phase_status(AirlockPhase::Fault, Some("bad\nreason")),
            "FAULT: bad?reason"
        );
    }

    #[test]
    fn airlock_ui_pressure_rows_match_state() {
        let config = test_config();
        let mut chamber_state = state(AirlockPhase::EqualizingCabin, 100_900.0);
        chamber_state.equalization_elapsed_s = 0.25;
        let original = chamber_state.clone();
        let rows = format_pressure_rows(&config, &chamber_state);

        assert_eq!(
            rows[0],
            "CHAMBER: 100900.0 Pa   CABIN: 101325.0 Pa   EXTERIOR: 0.0 Pa"
        );
        assert_eq!(
            rows[1],
            "TARGET: CABIN   ERROR: -425.0 Pa   TOLERANCE: 100.0 Pa"
        );
        assert_eq!(rows[2], "SETTLE: NOT MATCHED   GAS: 12.345 kg");
        assert_eq!(chamber_state, original);

        let pressurizing =
            format_pressure_rows(&config, &state(AirlockPhase::Pressurizing, 79_900.0));
        assert!(pressurizing[1].starts_with("TARGET: PRESSURIZATION   ERROR: -100.0 Pa"));
        let depressurizing =
            format_pressure_rows(&config, &state(AirlockPhase::Depressurizing, 10_100.0));
        assert!(depressurizing[1].starts_with("TARGET: DEPRESSURIZATION   ERROR: +100.0 Pa"));
        let fault = format_pressure_rows(&config, &state(AirlockPhase::Fault, 0.0));
        assert!(fault[1].starts_with("TARGET: NO TRANSFER   ERROR: n/a"));
    }

    #[test]
    fn airlock_ui_equalization_dwell_gates_readiness() {
        let config = test_config();
        let mut equalizing = state(AirlockPhase::EqualizingCabin, 101_325.0);
        equalizing.equalization_elapsed_s = 0.25;
        assert_eq!(
            format_pressure_rows(&config, &equalizing)[2],
            "SETTLE: ACCUMULATING 0.25/0.50 s   GAS: 12.345 kg"
        );
        assert_eq!(
            format_hatch_rows(&config, &equalizing)[0],
            "INNER: CLOSED   LOCKED: CABIN EQUALIZING"
        );

        equalizing.pressure_pa = 101_000.0;
        assert!(format_pressure_rows(&config, &equalizing)[2].contains("NOT MATCHED"));
        equalizing.pressure_pa = 101_325.0;
        equalizing.inner_hatch_open = true;
        assert!(format_pressure_rows(&config, &equalizing)[2].contains("RESET"));

        // Even an elapsed value at/above the dwell cannot make this formatter
        // declare ready while the authoritative phase is still equalizing.
        equalizing.inner_hatch_open = false;
        equalizing.equalization_elapsed_s = 0.5;
        assert!(format_pressure_rows(&config, &equalizing)[2].contains("RESET"));

        let ready = state(AirlockPhase::CabinReady, 101_325.0);
        assert!(format_pressure_rows(&config, &ready)[2].contains("COMPLETE"));
        assert_eq!(phase_label(ready.phase), "CABIN READY");
    }

    #[test]
    fn airlock_ui_hatch_permissions_and_interlock() {
        let config = test_config();
        let equalizing = state(AirlockPhase::EqualizingCabin, 100_000.0);
        assert_eq!(
            format_hatch_rows(&config, &equalizing),
            [
                "INNER: CLOSED   LOCKED: CABIN EQUALIZING".to_string(),
                "OUTER: CLOSED   LOCKED: CABIN EQUALIZING".to_string(),
            ]
        );

        let cabin_ready = state(AirlockPhase::CabinReady, 101_325.0);
        assert_eq!(
            format_hatch_rows(&config, &cabin_ready),
            [
                "INNER: CLOSED   LOCKED: NONE".to_string(),
                "OUTER: CLOSED   LOCKED: CABIN READY".to_string(),
            ]
        );
        let mut inner_open = cabin_ready.clone();
        inner_open.inner_hatch_open = true;
        assert_eq!(
            format_hatch_rows(&config, &inner_open)[0],
            "INNER: OPEN   LOCKED: NONE"
        );

        let exterior_ready = state(AirlockPhase::ExteriorReady, 0.0);
        assert_eq!(
            format_hatch_rows(&config, &exterior_ready),
            [
                "INNER: CLOSED   LOCKED: EXTERIOR READY".to_string(),
                "OUTER: CLOSED   LOCKED: NONE".to_string(),
            ]
        );
        let mismatched = state(AirlockPhase::ExteriorReady, 500.0);
        assert_eq!(
            format_hatch_rows(&config, &mismatched)[1],
            "OUTER: CLOSED   LOCKED: PRESSURE NOT MATCHED"
        );

        let mut outer_open = cabin_ready.clone();
        outer_open.outer_hatch_open = true;
        assert_eq!(
            format_hatch_rows(&config, &outer_open)[0],
            "INNER: CLOSED   LOCKED: CLOSE OUTER FIRST"
        );
        let mut inner_open_exterior = exterior_ready;
        inner_open_exterior.inner_hatch_open = true;
        assert_eq!(
            format_hatch_rows(&config, &inner_open_exterior)[1],
            "OUTER: CLOSED   LOCKED: CLOSE INNER FIRST"
        );

        let mut simultaneous = cabin_ready;
        simultaneous.inner_hatch_open = true;
        simultaneous.outer_hatch_open = true;
        let invalid_rows = format_hatch_rows(&config, &simultaneous);
        assert!(invalid_rows[0].contains("FAULT: INVALID STATE"));
        assert!(invalid_rows[1].contains("FAULT: INVALID STATE"));
    }

    #[test]
    fn airlock_ui_invalid_values_are_na_and_ascii() {
        let config = test_config();
        let invalid = AirlockState {
            phase: AirlockPhase::Fault,
            pressure_pa: f64::NAN,
            gas_kg: f64::INFINITY,
            equalization_elapsed_s: f64::NAN,
            ..AirlockState::default()
        };
        let rows = format_pressure_rows(&config, &invalid);
        assert_eq!(
            rows[0],
            "CHAMBER: n/a   CABIN: 101325.0 Pa   EXTERIOR: 0.0 Pa"
        );
        assert!(rows[1].contains("ERROR: n/a"));
        assert_eq!(rows[2], "SETTLE: n/a   GAS: n/a");
        let text = rows.join("\n");
        assert!(text.is_ascii());
        assert!(!text.contains("NaN"));
        assert!(!text.contains("inf"));
        assert_eq!(format_pressure_pa(-1.0), "n/a");
        assert_eq!(format_gas_kg(-1.0), "n/a");
        assert_eq!(format_pressure_error(Some(f64::INFINITY)), "n/a");
        let invalid_settle = SettleView {
            status: SettleStatus::Accumulating,
            elapsed_s: f64::NAN,
            required_s: 0.5,
        };
        assert_eq!(invalid_settle.format(), "n/a");
        let non_ascii_lock = HatchView::new(Hatch::Inner, false, Some("bad\nreason".to_string()));
        assert!(non_ascii_lock.format().ends_with("LOCKED: bad?reason"));

        let invalid_hatches = format_hatch_rows(&config, &invalid);
        assert!(invalid_hatches[0].contains("FAULT: INVALID STATE"));
        assert!(invalid_hatches[1].contains("FAULT: INVALID STATE"));
    }
}
