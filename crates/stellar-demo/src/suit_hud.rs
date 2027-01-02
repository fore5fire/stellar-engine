//! Pure, presentation-only suit HUD view-model construction and formatting.
//!
//! The HUD reads authoritative suit, life-support, tether, ground, and service
//! state but never mutates it. In particular, this module has no clock, render
//! frame, or simulation-step input: identical authoritative state produces
//! identical text. The module is intentionally not registered in `main.rs`
//! yet; wiring it into the demo HUD is a separate change.

use crate::eva::{CarrierState, SuitState, Tether};
use crate::life_support::{AirlockService, LifeSupportConfig, LifeSupportFlags, LifeSupportState};

/// The suit control mode shown in the first HUD row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuitMode {
    FreeFlight,
    Grounded,
    Pinned,
}

impl SuitMode {
    /// Pinning takes precedence over grounding; servicing is reported separately.
    pub const fn from_state(pinned: bool, grounded: bool) -> Self {
        if pinned {
            Self::Pinned
        } else if grounded {
            Self::Grounded
        } else {
            Self::FreeFlight
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FreeFlight => "FREE FLIGHT",
            Self::Grounded => "GROUNDED",
            Self::Pinned => "PINNED",
        }
    }
}

/// HUD-only resource severity. This does not alter any simulation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceBand {
    Nominal,
    Low,
    Critical,
}

impl ResourceBand {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nominal => "NOMINAL",
            Self::Low => "LOW",
            Self::Critical => "CRITICAL",
        }
    }
}

/// A resource value and its configured capacity for display.
///
/// `fraction` is `None` when the capacity is not positive and finite, or when
/// the quotient is not finite. The formatter then prints `n/a` for the
/// percentage instead of emitting NaN or infinity. Values are normalized to
/// zero for display if malformed input is negative or non-finite; this does
/// not write back to the authoritative life-support state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResourceReadout {
    pub value: f64,
    pub capacity: f64,
    pub fraction: Option<f64>,
    pub band: ResourceBand,
}

impl ResourceReadout {
    pub fn new(value: f64, capacity: f64) -> Self {
        let value = finite_nonnegative(value);
        let capacity = finite_nonnegative(capacity);
        let fraction = if capacity > 0.0 {
            let fraction = value / capacity;
            if fraction.is_finite() {
                Some(fraction)
            } else {
                None
            }
        } else {
            None
        };
        let band = if value == 0.0 {
            ResourceBand::Critical
        } else if fraction.map_or(true, |fraction| fraction <= 0.20) {
            // An unavailable fraction is shown as a warning rather than being
            // presented as a healthy resource.
            ResourceBand::Low
        } else {
            ResourceBand::Nominal
        };
        Self {
            value,
            capacity,
            fraction,
            band,
        }
    }

    /// Format oxygen as three decimal kilograms and one decimal percent.
    pub fn format_oxygen(&self) -> String {
        self.format_value(3, "kg")
    }

    /// Format electrical energy as one decimal joule and one decimal percent.
    pub fn format_power(&self) -> String {
        self.format_value(1, "J")
    }

    /// Format jet delta-v as two decimal metres per second.
    pub fn format_jet(&self) -> String {
        self.format_value(2, "m/s")
    }

    fn format_value(&self, decimals: usize, unit: &str) -> String {
        let value = format_finite(self.value, decimals);
        let capacity = format_finite(self.capacity, decimals);
        let percentage = self
            .fraction
            .filter(|fraction| fraction.is_finite())
            .map(|fraction| format!("{:.1}%", fraction * 100.0))
            .unwrap_or_else(|| "n/a".to_string());
        format!("{value}/{capacity} {unit} ({percentage})")
    }

    /// Add a text warning without relying on colour. Nominal rows retain the
    /// compact layout shown in the HUD specification.
    fn with_band(&self, mut text: String) -> String {
        match self.band {
            ResourceBand::Nominal => {}
            ResourceBand::Low => text.push_str(" [LOW]"),
            ResourceBand::Critical => text.push_str(" [CRITICAL]"),
        }
        text
    }
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn format_finite(value: f64, decimals: usize) -> String {
    if value.is_finite() {
        format!("{:.*}", decimals, value)
    } else {
        "n/a".to_string()
    }
}

/// Translation-thrust availability, derived from the solver's depletion gates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrustReadout {
    Ready,
    NoJet,
    NoPower,
    NoPowerAndJet,
}

impl ThrustReadout {
    pub const fn from_flags(flags: LifeSupportFlags) -> Self {
        match (flags.energy_depleted, flags.jet_delta_v_depleted) {
            (false, false) => Self::Ready,
            (false, true) => Self::NoJet,
            (true, false) => Self::NoPower,
            (true, true) => Self::NoPowerAndJet,
        }
    }

    pub fn from_state(state: &LifeSupportState) -> Self {
        Self::from_flags(state.flags())
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::NoJet => "NO JET",
            Self::NoPower => "NO POWER",
            Self::NoPowerAndJet => "NO POWER + JET",
        }
    }
}

/// Scrubber availability and the ASCII reason for a disabled scrubber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrubberReadout {
    On,
    OffNoO2,
    OffNoPower,
    OffNoO2Power,
}

impl ScrubberReadout {
    pub const fn from_flags(flags: LifeSupportFlags) -> Self {
        if flags.scrubber_enabled {
            return Self::On;
        }
        if flags.energy_depleted && flags.jet_delta_v_depleted && flags.oxygen_depleted {
            Self::OffNoO2Power
        } else if flags.energy_depleted {
            // Power is the immediate scrubber gate in the depletion table,
            // including when oxygen is also empty.
            Self::OffNoPower
        } else {
            Self::OffNoO2
        }
    }

    pub fn from_state(state: &LifeSupportState) -> Self {
        Self::from_flags(state.flags())
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "ON",
            Self::OffNoO2 => "OFF: NO O2",
            Self::OffNoPower => "OFF: NO POWER",
            Self::OffNoO2Power => "OFF: NO O2/POWER",
        }
    }
}

/// Airlock service state, kept distinct from the pinned suit mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceReadout {
    Off,
    Ready,
    Active,
    Unavailable,
}

impl ServiceReadout {
    pub const fn from_service(service: AirlockService) -> Self {
        if !service.pinned {
            Self::Off
        } else if service.active() {
            Self::Active
        } else if service.compatible_airlock {
            Self::Ready
        } else {
            Self::Unavailable
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Ready => "READY",
            Self::Active => "ACTIVE",
            Self::Unavailable => "UNAVAILABLE",
        }
    }
}

/// Tether display states include presentation-only dormancy and blocking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TetherStatus {
    None,
    Dormant,
    Slack,
    Taut,
    Blocked,
}

impl TetherStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Dormant => "DORMANT",
            Self::Slack => "SLACK",
            Self::Taut => "TAUT",
            Self::Blocked => "BLOCKED",
        }
    }
}

/// The tether values displayed in the bottom row.
#[derive(Clone, Debug, PartialEq)]
pub struct TetherReadout {
    pub status: TetherStatus,
    pub anchor_label: String,
    pub distance_m: f64,
    pub max_length_m: f64,
    /// `None` means that no radial direction exists (zero range), or that the
    /// supplied state was not finite.
    pub radial_speed_mps: Option<f64>,
}

impl TetherReadout {
    pub fn none() -> Self {
        Self {
            status: TetherStatus::None,
            anchor_label: String::new(),
            distance_m: 0.0,
            max_length_m: 0.0,
            radial_speed_mps: None,
        }
    }

    /// Resolve a tether against the shared carrier attitude and angular
    /// velocity, then derive its display state and barycentric radial speed.
    /// The distance is never clamped to the tether length.
    pub fn from_tether(
        tether: Option<&Tether>,
        suit: &SuitState,
        carrier: &CarrierState,
        anchor_label: &str,
        pinned: bool,
        blocked: bool,
    ) -> Self {
        let Some(tether) = tether else {
            return Self::none();
        };
        let anchor = tether.anchor.resolve(carrier);
        let offset = suit.position - anchor.position;
        let distance = offset.length();
        let radial_speed_mps = if distance > 0.0 && distance.is_finite() {
            let speed = (suit.velocity - anchor.velocity).dot(offset / distance);
            if speed.is_finite() { Some(speed) } else { None }
        } else {
            None
        };
        let status = tether_status(distance, tether.max_length_m, pinned, blocked);
        Self {
            status,
            anchor_label: ascii_label(anchor_label),
            distance_m: distance,
            max_length_m: tether.max_length_m,
            radial_speed_mps,
        }
    }

    /// Format the fixed tether row. Positive radial speed is outward.
    pub fn format(&self) -> String {
        if self.status == TetherStatus::None {
            return "TETHER: NONE".to_string();
        }
        let distance = format_finite(self.distance_m, 2);
        let max_length = format_finite(self.max_length_m, 2);
        let radial = match self.radial_speed_mps {
            Some(speed) if speed.is_finite() => format!("{speed:+.2} m/s"),
            _ => "n/a".to_string(),
        };
        format!(
            "TETHER: {}   {}   {distance}/{max_length} m   radial: {radial}",
            self.status.as_str(),
            self.anchor_label
        )
    }
}

/// Apply the HUD tether status priority after resolving range.
pub fn tether_status(
    distance_m: f64,
    max_length_m: f64,
    pinned: bool,
    blocked: bool,
) -> TetherStatus {
    if pinned {
        TetherStatus::Dormant
    } else if blocked {
        TetherStatus::Blocked
    } else {
        let tolerance = 1.0e-6 * max_length_m.max(1.0);
        if distance_m >= max_length_m - tolerance {
            TetherStatus::Taut
        } else {
            TetherStatus::Slack
        }
    }
}

fn ascii_label(label: &str) -> String {
    label
        .chars()
        .map(|character| {
            if (' '..='~').contains(&character) {
                character
            } else {
                '?'
            }
        })
        .collect()
}

/// Authoritative inputs needed to derive one immutable suit HUD view.
pub struct SuitHudInput<'a> {
    pub suit: &'a SuitState,
    pub life_support: &'a LifeSupportState,
    pub config: &'a LifeSupportConfig,
    pub tether: Option<&'a Tether>,
    pub carrier: &'a CarrierState,
    pub anchor_label: &'a str,
    pub pinned: bool,
    pub grounded: bool,
    pub tether_blocked: bool,
    pub service: AirlockService,
}

/// A complete, immutable suit panel view. It owns only formatted labels and
/// derived values, not a second mutable simulation resource state.
#[derive(Clone, Debug, PartialEq)]
pub struct SuitHudView {
    pub mode: SuitMode,
    pub oxygen: ResourceReadout,
    pub power: ResourceReadout,
    pub jet: ResourceReadout,
    pub thrust: ThrustReadout,
    pub scrubber: ScrubberReadout,
    pub service: ServiceReadout,
    pub tether: TetherReadout,
}

impl SuitHudView {
    pub fn new(input: SuitHudInput<'_>) -> Self {
        let flags = input.life_support.flags();
        Self {
            mode: SuitMode::from_state(input.pinned, input.grounded),
            oxygen: ResourceReadout::new(
                input.life_support.oxygen_kg,
                input.config.oxygen_capacity_kg,
            ),
            power: ResourceReadout::new(
                input.life_support.energy_j,
                input.config.energy_capacity_j,
            ),
            jet: ResourceReadout::new(
                input.life_support.jet_delta_v_mps,
                input.config.jet_delta_v_capacity_mps,
            ),
            thrust: ThrustReadout::from_flags(flags),
            scrubber: ScrubberReadout::from_flags(flags),
            service: ServiceReadout::from_service(input.service),
            tether: TetherReadout::from_tether(
                input.tether,
                input.suit,
                input.carrier,
                input.anchor_label,
                input.pinned,
                input.tether_blocked,
            ),
        }
    }

    /// Format four fixed ASCII rows so simultaneous warnings remain visible.
    pub fn format_rows(&self) -> [String; 4] {
        [
            format!(
                "SUIT: {}   THRUST: {}   SCRUBBER: {}",
                self.mode.as_str(),
                self.thrust.as_str(),
                self.scrubber.as_str()
            ),
            format!(
                "O2: {}   POWER: {}",
                self.oxygen.with_band(self.oxygen.format_oxygen()),
                self.power.with_band(self.power.format_power())
            ),
            format!(
                "JET: {}   SERVICE: {}",
                self.jet.with_band(self.jet.format_jet()),
                self.service.as_str()
            ),
            self.tether.format(),
        ]
    }

    pub fn format(&self) -> String {
        self.format_rows().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eva::TetherAnchor;
    use std::f64::consts::FRAC_PI_2;
    use stellar_engine::physics::{BodyAttitude, Quatd, Vec3d};

    fn test_config() -> LifeSupportConfig {
        LifeSupportConfig {
            oxygen_capacity_kg: 1.0,
            energy_capacity_j: 1_000.0,
            jet_delta_v_capacity_mps: 20.0,
            ..LifeSupportConfig::default()
        }
    }

    fn test_state() -> LifeSupportState {
        LifeSupportState {
            oxygen_kg: 0.85,
            energy_j: 850.0,
            jet_delta_v_mps: 12.0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_view(
        state: &LifeSupportState,
        config: &LifeSupportConfig,
        tether: Option<&Tether>,
        pinned: bool,
        grounded: bool,
        blocked: bool,
        service: AirlockService,
    ) -> SuitHudView {
        let suit = SuitState::new(Vec3d::new(12.0, 0.0, 0.0), Vec3d::new(0.3, 0.0, 0.0));
        let carrier = CarrierState::new(Vec3d::ZERO, Vec3d::ZERO);
        SuitHudView::new(SuitHudInput {
            suit: &suit,
            life_support: state,
            config,
            tether,
            carrier: &carrier,
            anchor_label: "Ship/Hardpoint",
            pinned,
            grounded,
            tether_blocked: blocked,
            service,
        })
    }

    #[test]
    fn suit_hud_resource_rows_match_state() {
        let config = test_config();
        let state = test_state();
        let view = make_view(
            &state,
            &config,
            None,
            false,
            false,
            false,
            AirlockService::default(),
        );
        let rows = view.format_rows();

        assert_eq!(
            rows[1],
            "O2: 0.850/1.000 kg (85.0%)   POWER: 850.0/1000.0 J (85.0%)"
        );
        assert_eq!(rows[2], "JET: 12.00/20.00 m/s (60.0%)   SERVICE: OFF");
        assert_eq!(view.oxygen.band, ResourceBand::Nominal);
        assert_eq!(view.power.band, ResourceBand::Nominal);
        assert_eq!(view.jet.band, ResourceBand::Nominal);

        let low = ResourceReadout::new(0.20, 1.0);
        assert_eq!(low.band, ResourceBand::Low);
        assert_eq!(low.format_oxygen(), "0.200/1.000 kg (20.0%)");
        let nominal = ResourceReadout::new(0.200_001, 1.0);
        assert_eq!(nominal.band, ResourceBand::Nominal);
        let critical = ResourceReadout::new(0.0, 1.0);
        assert_eq!(critical.band, ResourceBand::Critical);
        assert_eq!(critical.format_oxygen(), "0.000/1.000 kg (0.0%)");

        let no_capacity = ResourceReadout::new(1.0, 0.0);
        assert_eq!(no_capacity.fraction, None);
        assert_eq!(no_capacity.format_oxygen(), "1.000/0.000 kg (n/a)");
        assert!(!no_capacity.format_oxygen().contains("NaN"));
    }

    #[test]
    fn suit_hud_depletion_readouts_match_solver_gates() {
        let cases = [
            // oxygen, energy, jet, thrust, scrubber
            (1.0, 1.0, 1.0, "READY", "ON"),
            (1.0, 1.0, 0.0, "NO JET", "ON"),
            (1.0, 0.0, 1.0, "NO POWER", "OFF: NO POWER"),
            (1.0, 0.0, 0.0, "NO POWER + JET", "OFF: NO POWER"),
            (0.0, 1.0, 1.0, "READY", "OFF: NO O2"),
            (0.0, 1.0, 0.0, "NO JET", "OFF: NO O2"),
            (0.0, 0.0, 1.0, "NO POWER", "OFF: NO POWER"),
            (0.0, 0.0, 0.0, "NO POWER + JET", "OFF: NO O2/POWER"),
        ];

        for (oxygen, energy, jet, thrust, scrubber) in cases {
            let state = LifeSupportState {
                oxygen_kg: oxygen,
                energy_j: energy,
                jet_delta_v_mps: jet,
            };
            assert_eq!(ThrustReadout::from_state(&state).as_str(), thrust);
            assert_eq!(ScrubberReadout::from_state(&state).as_str(), scrubber);
        }

        // Oxygen depletion does not disable translation thrust by itself.
        let no_oxygen = LifeSupportState {
            oxygen_kg: 0.0,
            energy_j: 1.0,
            jet_delta_v_mps: 1.0,
        };
        assert!(no_oxygen.flags().translation_thrust_enabled);
        assert_eq!(ThrustReadout::from_state(&no_oxygen), ThrustReadout::Ready);
        assert_eq!(
            ScrubberReadout::from_state(&no_oxygen),
            ScrubberReadout::OffNoO2
        );
    }

    #[test]
    fn suit_hud_simultaneous_warnings_stay_visible() {
        let config = test_config();
        let state = LifeSupportState {
            oxygen_kg: 0.0,
            energy_j: 0.0,
            jet_delta_v_mps: 0.0,
        };
        let tether = Tether::new(TetherAnchor::BodyCenter, 10.0).unwrap();
        let view = make_view(
            &state,
            &config,
            Some(&tether),
            false,
            false,
            true,
            AirlockService::default(),
        );
        let rows = view.format_rows();
        let text = view.format();

        assert!(rows[0].contains("NO POWER + JET"));
        assert!(rows[0].contains("OFF: NO O2/POWER"));
        assert!(rows[1].contains("[CRITICAL]"));
        assert!(rows[2].contains("[CRITICAL]"));
        assert!(rows[3].contains("BLOCKED"));
        assert!(rows[3].contains("12.00/10.00 m"));
        assert!(text.is_ascii());
        assert!(!text.contains("NaN"));
        assert!(!text.contains("inf"));
        assert!(view.oxygen.value >= 0.0);
        assert!(view.power.value >= 0.0);
        assert!(view.jet.value >= 0.0);
    }

    #[test]
    fn suit_hud_tether_states_and_radial_sign() {
        let carrier = CarrierState::new(Vec3d::ZERO, Vec3d::ZERO);
        let tether = Tether::new(TetherAnchor::BodyCenter, 10.0).unwrap();
        let suit = SuitState::new(Vec3d::new(5.0, 0.0, 0.0), Vec3d::new(0.3, 0.0, 0.0));

        let none =
            TetherReadout::from_tether(None, &suit, &carrier, "Ship/Hardpoint", false, false);
        assert_eq!(none.status, TetherStatus::None);
        assert_eq!(none.format(), "TETHER: NONE");

        let slack = TetherReadout::from_tether(
            Some(&tether),
            &suit,
            &carrier,
            "Ship/Hardpoint",
            false,
            false,
        );
        assert_eq!(slack.status, TetherStatus::Slack);
        assert_eq!(slack.distance_m, 5.0);
        assert_eq!(slack.radial_speed_mps, Some(0.3));
        assert_eq!(
            slack.format(),
            "TETHER: SLACK   Ship/Hardpoint   5.00/10.00 m   radial: +0.30 m/s"
        );

        let taut_suit = SuitState::new(Vec3d::new(10.0, 0.0, 0.0), Vec3d::new(0.3, 0.0, 0.0));
        let taut = TetherReadout::from_tether(
            Some(&tether),
            &taut_suit,
            &carrier,
            "Ship/Hardpoint",
            false,
            false,
        );
        assert_eq!(taut.status, TetherStatus::Taut);

        let blocked_suit = SuitState::new(Vec3d::new(12.0, 0.0, 0.0), Vec3d::new(-0.2, 0.0, 0.0));
        let blocked = TetherReadout::from_tether(
            Some(&tether),
            &blocked_suit,
            &carrier,
            "Ship/Hardpoint",
            false,
            true,
        );
        assert_eq!(blocked.status, TetherStatus::Blocked);
        assert_eq!(blocked.distance_m, 12.0);
        assert_eq!(blocked.radial_speed_mps, Some(-0.2));
        assert!(blocked.format().contains("radial: -0.20 m/s"));

        let dormant = TetherReadout::from_tether(
            Some(&tether),
            &blocked_suit,
            &carrier,
            "Ship/Hardpoint",
            true,
            true,
        );
        assert_eq!(dormant.status, TetherStatus::Dormant);

        let zero_range = SuitState::new(Vec3d::ZERO, Vec3d::new(1.0, 0.0, 0.0));
        let zero = TetherReadout::from_tether(
            Some(&tether),
            &zero_range,
            &carrier,
            "Ship/Hardpoint",
            false,
            false,
        );
        assert_eq!(zero.radial_speed_mps, None);
        assert!(zero.format().contains("radial: n/a"));
        assert!(!zero.format().contains("NaN"));
        assert!(!zero.format().contains("inf"));
    }

    #[test]
    fn suit_hud_moving_body_point_anchor() {
        let carrier = CarrierState {
            position: Vec3d::new(100.0, 0.0, 0.0),
            velocity: Vec3d::new(2.0, 0.0, 0.0),
            attitude: BodyAttitude {
                orientation: Quatd::from_rotation_z(FRAC_PI_2),
                angular_velocity: Vec3d::new(0.0, 0.0, 1.0),
            },
        };
        let offset = Vec3d::new(0.0, 3.0, 0.0);
        let anchor = carrier.point_state(offset);
        // R_z(90 degrees) maps local +Y to barycentric -X, and
        // omega cross r maps to barycentric -Y.
        assert!((anchor.position - Vec3d::new(97.0, 0.0, 0.0)).length() < 1.0e-12);
        assert!((anchor.velocity - Vec3d::new(2.0, -3.0, 0.0)).length() < 1.0e-12);

        let tether = Tether::new(TetherAnchor::BodyPoint { offset }, 20.0).unwrap();
        let suit = SuitState::new(
            anchor.position + Vec3d::new(0.0, 12.0, 0.0),
            anchor.velocity + Vec3d::new(0.0, 4.0, 0.0),
        );
        let readout = TetherReadout::from_tether(
            Some(&tether),
            &suit,
            &carrier,
            "Station/Port",
            false,
            false,
        );

        assert!((readout.distance_m - 12.0).abs() < 1.0e-12);
        assert!((readout.radial_speed_mps.unwrap() - 4.0).abs() < 1.0e-12);
        assert_eq!(readout.status, TetherStatus::Slack);
    }

    #[test]
    fn suit_hud_mode_and_service_are_independent() {
        assert_eq!(SuitMode::from_state(true, true), SuitMode::Pinned);
        assert_eq!(SuitMode::from_state(false, true), SuitMode::Grounded);
        assert_eq!(SuitMode::from_state(false, false), SuitMode::FreeFlight);

        let config = test_config();
        let state = test_state();
        let ready = make_view(
            &state,
            &config,
            None,
            true,
            false,
            false,
            AirlockService::new(true, true, false),
        );
        assert_eq!(ready.mode, SuitMode::Pinned);
        assert_eq!(ready.service, ServiceReadout::Ready);

        let active = make_view(
            &state,
            &config,
            None,
            true,
            false,
            false,
            AirlockService::new(true, true, true),
        );
        assert_eq!(active.service, ServiceReadout::Active);

        let unavailable = make_view(
            &state,
            &config,
            None,
            true,
            false,
            false,
            AirlockService::new(true, false, true),
        );
        assert_eq!(unavailable.service, ServiceReadout::Unavailable);

        let free = make_view(
            &state,
            &config,
            None,
            false,
            true,
            false,
            AirlockService::new(false, true, true),
        );
        assert_eq!(free.mode, SuitMode::Grounded);
        assert_eq!(free.service, ServiceReadout::Off);
    }
}
