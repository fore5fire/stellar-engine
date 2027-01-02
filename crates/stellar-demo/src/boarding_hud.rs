//! Pure, presentation-only boarding HUD readouts and ASCII formatting.
//!
//! The demo adapter supplies immutable snapshots from the same fixed-step
//! capture evaluation used by physics. This module deliberately does not
//! evaluate capture gates, advance dwell, select a physics candidate, or mutate
//! suit/attachment/service state. In particular, it has no clock, render-frame,
//! camera, or active-frame input: identical authoritative snapshots produce
//! identical text.
//!
//! This module is intentionally not registered in `main.rs` yet; wiring it into
//! the demo HUD is a separate change.

use crate::boarding::{CaptureKey, CaptureOutcome, DEFAULT_DWELL_S};
use crate::life_support::AirlockService;
pub use crate::suit_hud::ServiceReadout;

/// The boarding panel mode. Pinned has priority over capture and approach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardingMode {
    Hidden,
    Approach,
    Capturing,
    Pinned,
}

impl BoardingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "HIDDEN",
            Self::Approach => "APPROACH",
            Self::Capturing => "CAPTURING",
            Self::Pinned => "PINNED",
        }
    }
}

/// The four capture gates, in their fixed display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateKind {
    Distance,
    Lateral,
    RelativeSpeed,
    Alignment,
}

impl GateKind {
    pub const ALL: [Self; 4] = [
        Self::Distance,
        Self::Lateral,
        Self::RelativeSpeed,
        Self::Alignment,
    ];

    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Distance => "DIST",
            Self::Lateral => "LAT",
            Self::RelativeSpeed => "SPEED",
            Self::Alignment => "ALIGN",
        }
    }

    pub const fn default_unit(self) -> &'static str {
        match self {
            Self::Distance | Self::Lateral => "m",
            Self::RelativeSpeed => "m/s",
            Self::Alignment => "deg",
        }
    }

    pub const fn decimals(self) -> usize {
        match self {
            Self::Alignment => 1,
            Self::Distance | Self::Lateral | Self::RelativeSpeed => 2,
        }
    }
}

/// Authoritative gate result. The formatter uses `OK` for a passing gate in
/// the compact panel, while [`GateState::as_str`] exposes the explicit `PASS`
/// token for other HUD adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    Pass,
    Fail,
}

impl GateState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
        }
    }
}

/// One capture-gate value and its configured limit.
///
/// `value` and `limit` remain f64 so malformed authoritative snapshots can be
/// displayed as `n/a`; they are never written back to physics. The state is
/// supplied by the capture evaluator, not recomputed here.
#[derive(Clone, Debug, PartialEq)]
pub struct GateReadout {
    pub name: GateKind,
    pub state: GateState,
    pub value: f64,
    pub limit: f64,
    pub unit: &'static str,
}

impl GateReadout {
    pub fn new(name: GateKind, value: f64, limit: f64, state: GateState) -> Self {
        let state = if value.is_finite() && limit.is_finite() {
            state
        } else {
            // A non-finite measurement can never be presented as passing.
            GateState::Fail
        };
        Self {
            name,
            state,
            value,
            limit,
            unit: name.default_unit(),
        }
    }

    pub fn unavailable(name: GateKind) -> Self {
        Self::new(name, f64::NAN, f64::NAN, GateState::Fail)
    }

    /// A non-finite value is fail-closed for display even if a caller mutated
    /// the public fields after construction.
    pub fn effective_state(&self) -> GateState {
        if self.value.is_finite() && self.limit.is_finite() {
            self.state
        } else {
            GateState::Fail
        }
    }

    /// Format one gate using the panel's compact `OK`/`FAIL` labels.
    pub fn format(&self) -> String {
        let status = if self.effective_state() == GateState::Pass {
            "OK"
        } else {
            "FAIL"
        };
        if !self.value.is_finite() || !self.limit.is_finite() {
            return format!("{} n/a {}", self.name.prefix(), status);
        }
        let decimals = self.name.decimals();
        format!(
            "{} {}/{} {} {}",
            self.name.prefix(),
            format_finite(self.value, decimals),
            format_finite(self.limit, decimals),
            ascii_label(self.unit),
            status
        )
    }
}

/// Continuous simulated capture dwell and its presentation reset flag.
///
/// `remaining_s` is derived only for display. It is `NaN` when the supplied
/// elapsed/required values cannot form a meaningful remaining duration; the
/// formatter then prints `n/a` rather than NaN or infinity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DwellReadout {
    pub elapsed_s: f64,
    pub required_s: f64,
    pub remaining_s: f64,
    /// True when the authoritative evaluation rejected a gate and reset this
    /// candidate's dwell. This is presentation metadata, not a new dwell timer.
    pub reset: bool,
}

impl DwellReadout {
    pub fn new(elapsed_s: f64, required_s: f64) -> Self {
        let remaining_s = if valid_duration(elapsed_s) && valid_duration(required_s) {
            (required_s - elapsed_s).max(0.0)
        } else {
            f64::NAN
        };
        Self {
            elapsed_s,
            required_s,
            remaining_s,
            reset: false,
        }
    }

    pub fn reset(required_s: f64) -> Self {
        let mut readout = Self::new(0.0, required_s);
        readout.reset = true;
        readout
    }

    /// Format the fixed dwell progress row.
    pub fn format(&self) -> String {
        if !valid_duration(self.elapsed_s) || !valid_duration(self.required_s) {
            return "DWELL n/a".to_string();
        }
        format!(
            "DWELL {}/{} s",
            format_finite(self.elapsed_s, 2),
            format_finite(self.required_s, 2)
        )
    }

    /// Format remaining simulated dwell without exposing non-finite values.
    pub fn format_remaining(&self) -> String {
        if !valid_duration(self.remaining_s) {
            "n/a".to_string()
        } else {
            format!("{} s", format_finite(self.remaining_s, 2))
        }
    }
}

/// Undock is an explicit action and is available only while pinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndockReadout {
    Available,
    NotPinned,
}

impl UndockReadout {
    pub const fn from_mode(mode: BoardingMode) -> Self {
        match mode {
            BoardingMode::Pinned => Self::Available,
            _ => Self::NotPinned,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "AVAILABLE",
            Self::NotPinned => "NOT_PINNED",
        }
    }
}

/// Human-readable carrier/port identity. Labels are sanitized to single-line
/// ASCII so content names cannot introduce wrapping or non-ASCII glyphs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AirlockReadout {
    pub carrier_label: String,
    pub port_label: String,
}

impl AirlockReadout {
    pub fn new(carrier_label: impl Into<String>, port_label: impl Into<String>) -> Self {
        let carrier_label = carrier_label.into();
        let port_label = port_label.into();
        Self {
            carrier_label: ascii_label(&carrier_label),
            port_label: ascii_label(&port_label),
        }
    }

    pub fn label(&self) -> String {
        format!(
            "{}/{}",
            ascii_label(&self.carrier_label),
            ascii_label(&self.port_label)
        )
    }

    pub fn format(&self) -> String {
        format!("AIRLOCK: {}", self.label())
    }
}

/// Stable identity plus display labels for one ship/station port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardingTarget {
    pub key: CaptureKey,
    pub carrier_label: String,
    pub port_label: String,
}

impl BoardingTarget {
    pub fn new(
        key: CaptureKey,
        carrier_label: impl Into<String>,
        port_label: impl Into<String>,
    ) -> Self {
        let readout = AirlockReadout::new(carrier_label, port_label);
        Self {
            key,
            carrier_label: readout.carrier_label,
            port_label: readout.port_label,
        }
    }

    pub fn readout(&self) -> AirlockReadout {
        AirlockReadout::new(self.carrier_label.clone(), self.port_label.clone())
    }
}

/// Immutable capture-evaluation snapshot for one independent candidate.
///
/// `capture_active` and the gate states come from the fixed-step evaluator.
/// The HUD never advances `dwell` or changes another candidate's record.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardingCandidate {
    pub target: BoardingTarget,
    pub gates: [GateReadout; 4],
    pub dwell: DwellReadout,
    pub capture_active: bool,
    pub compatible: bool,
}

impl BoardingCandidate {
    pub fn new(
        target: BoardingTarget,
        gates: [GateReadout; 4],
        dwell: DwellReadout,
        capture_active: bool,
    ) -> Self {
        Self {
            target,
            gates,
            dwell,
            capture_active,
            compatible: true,
        }
    }

    pub fn with_compatible(mut self, compatible: bool) -> Self {
        self.compatible = compatible;
        self
    }

    /// Build a presentation snapshot from the existing authoritative capture
    /// outcome. Acceptance is represented by the separate attachment input;
    /// this constructor never inserts an attachment itself.
    pub fn from_outcome(
        target: BoardingTarget,
        gates: [GateReadout; 4],
        outcome: &CaptureOutcome,
        required_dwell_s: f64,
    ) -> Self {
        let all_pass = gates
            .iter()
            .all(|gate| gate.effective_state() == GateState::Pass);
        match outcome {
            CaptureOutcome::Pending { dwell_s } => Self::new(
                target,
                gates,
                DwellReadout::new(*dwell_s, required_dwell_s),
                all_pass,
            ),
            CaptureOutcome::Rejected(_) => {
                Self::new(target, gates, DwellReadout::reset(required_dwell_s), false)
            }
            CaptureOutcome::Accepted { .. } => Self::new(
                target,
                gates,
                DwellReadout::new(required_dwell_s, required_dwell_s),
                false,
            ),
        }
    }

    pub fn is_capturing(&self) -> bool {
        self.compatible
            && self.capture_active
            && self
                .gates
                .iter()
                .all(|gate| gate.effective_state() == GateState::Pass)
    }
}

/// Borrowed authoritative inputs needed to reconstruct one boarding view.
pub struct BoardingHudInput<'a> {
    /// False when there is no existing player-controlled suited actor.
    pub suited_player: bool,
    /// Authoritative attachment, if any. It takes priority over candidates.
    pub attachment: Option<&'a BoardingTarget>,
    /// Independent candidate snapshots; selection here is presentation-only.
    pub candidates: &'a [BoardingCandidate],
    /// The same authoritative service snapshot used by the suit HUD.
    pub service: AirlockService,
}

impl<'a> BoardingHudInput<'a> {
    pub fn new(
        suited_player: bool,
        candidates: &'a [BoardingCandidate],
        service: AirlockService,
    ) -> Self {
        Self {
            suited_player,
            attachment: None,
            candidates,
            service,
        }
    }

    pub fn with_attachment(mut self, attachment: &'a BoardingTarget) -> Self {
        self.attachment = Some(attachment);
        self
    }
}

/// Complete immutable boarding panel view. It owns labels and derived readouts,
/// not authoritative simulation state.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardingHudView {
    pub mode: BoardingMode,
    /// `None` exactly when the panel is hidden.
    pub target: Option<AirlockReadout>,
    pub gates: [GateReadout; 4],
    pub dwell: DwellReadout,
    pub service: ServiceReadout,
    pub undock: UndockReadout,
}

impl BoardingHudView {
    pub fn hidden() -> Self {
        Self {
            mode: BoardingMode::Hidden,
            target: None,
            gates: default_gates(),
            dwell: DwellReadout::new(0.0, DEFAULT_DWELL_S),
            service: ServiceReadout::Off,
            undock: UndockReadout::NotPinned,
        }
    }

    pub fn new(input: BoardingHudInput<'_>) -> Self {
        if !input.suited_player {
            return Self::hidden();
        }

        // An authoritative attachment always wins, including while servicing.
        if let Some(attachment) = input.attachment {
            let (gates, dwell) = input
                .candidates
                .iter()
                .find(|candidate| candidate.target.key == attachment.key)
                .map(|candidate| (candidate.gates.clone(), candidate.dwell))
                .unwrap_or_else(|| (default_gates(), DwellReadout::new(0.0, DEFAULT_DWELL_S)));
            return Self {
                mode: BoardingMode::Pinned,
                target: Some(attachment.readout()),
                gates,
                dwell,
                service: ServiceReadout::from_service(input.service),
                undock: UndockReadout::Available,
            };
        }

        let Some(candidate) = select_candidate(input.candidates) else {
            return Self::hidden();
        };
        let mode = if candidate.is_capturing() {
            BoardingMode::Capturing
        } else {
            BoardingMode::Approach
        };
        Self {
            mode,
            target: Some(candidate.target.readout()),
            gates: candidate.gates.clone(),
            dwell: candidate.dwell,
            service: ServiceReadout::from_service(input.service),
            undock: UndockReadout::from_mode(mode),
        }
    }

    /// Primary text prompt, kept separate from the compact panel header so
    /// adapters can use the full pinned identity without changing the layout.
    pub fn primary_prompt(&self) -> String {
        match self.mode {
            BoardingMode::Hidden => String::new(),
            BoardingMode::Approach => "APPROACH AIRLOCK".to_string(),
            BoardingMode::Capturing => "CAPTURING: HOLD STEADY".to_string(),
            BoardingMode::Pinned => self
                .target
                .as_ref()
                .map(|target| format!("CAPTURED: {}", target.label()))
                .unwrap_or_default(),
        }
    }

    /// Format zero rows for Hidden, four fixed rows for Approach/Capturing,
    /// and two fixed rows for Pinned. No row contains an embedded newline.
    pub fn format_rows(&self) -> Vec<String> {
        if self.mode == BoardingMode::Hidden {
            return Vec::new();
        }
        let Some(target) = self.target.as_ref() else {
            // Keep the hidden invariant fail-safe if a view is manually built.
            return Vec::new();
        };

        match self.mode {
            BoardingMode::Hidden => unreachable!(),
            BoardingMode::Approach | BoardingMode::Capturing => {
                let failed_gate = self
                    .gates
                    .iter()
                    .any(|gate| gate.effective_state() == GateState::Fail);
                let dwell =
                    if self.mode == BoardingMode::Approach && (self.dwell.reset || failed_gate) {
                        // A rejected evaluation resets its candidate's dwell. The
                        // explicit flag also covers a restored zero-dwell snapshot.
                        "DWELL: RESET".to_string()
                    } else {
                        self.dwell.format()
                    };
                vec![
                    format!("AIRLOCK: {}   {}", target.label(), self.primary_prompt()),
                    format!("{}   {}", self.gates[0].format(), self.gates[1].format()),
                    format!("{}   {}", self.gates[2].format(), self.gates[3].format()),
                    dwell,
                ]
            }
            BoardingMode::Pinned => vec![
                format!("AIRLOCK: {}   CAPTURED: PINNED", target.label()),
                format!(
                    "SERVICE: {}   UNDOCK: {}",
                    self.service.as_str(),
                    self.undock.as_str()
                ),
            ],
        }
    }

    pub fn format(&self) -> String {
        self.format_rows().join("\n")
    }
}

impl Default for BoardingHudView {
    fn default() -> Self {
        Self::hidden()
    }
}

/// Build an optional panel; `None` means that no suited player or relevant
/// target exists, so a demo adapter should clear any previous panel.
pub fn build_boarding_hud_view(input: BoardingHudInput<'_>) -> Option<BoardingHudView> {
    let view = BoardingHudView::new(input);
    (view.mode != BoardingMode::Hidden).then_some(view)
}

pub fn format_boarding_hud(view: &BoardingHudView) -> String {
    view.format()
}

/// Select only for presentation. Active capture precedes nearby ports; stable
/// carrier/port identity breaks all remaining ties. No candidate is mutated.
fn select_candidate(candidates: &[BoardingCandidate]) -> Option<&BoardingCandidate> {
    candidates
        .iter()
        .filter(|candidate| candidate.compatible)
        .min_by(|left, right| {
            right
                .is_capturing()
                .cmp(&left.is_capturing())
                .then_with(|| left.target.key.carrier.cmp(&right.target.key.carrier))
                .then_with(|| left.target.key.port.cmp(&right.target.key.port))
                .then_with(|| left.target.key.suit.cmp(&right.target.key.suit))
        })
}

fn default_gates() -> [GateReadout; 4] {
    GateKind::ALL.map(GateReadout::unavailable)
}

fn valid_duration(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

fn format_finite(value: f64, decimals: usize) -> String {
    if value.is_finite() {
        format!("{:.*}", decimals, value)
    } else {
        "n/a".to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::physics::{BodyId, PortId};

    fn key(carrier: u64, port: u64) -> CaptureKey {
        CaptureKey::new(BodyId(1), BodyId(carrier), PortId(port))
    }

    fn target(carrier: u64, port: u64, carrier_label: &str, port_label: &str) -> BoardingTarget {
        BoardingTarget::new(key(carrier, port), carrier_label, port_label)
    }

    fn gates(states: [GateState; 4]) -> [GateReadout; 4] {
        [
            GateReadout::new(GateKind::Distance, 0.28, 0.30, states[0]),
            GateReadout::new(GateKind::Lateral, 0.08, 0.10, states[1]),
            GateReadout::new(GateKind::RelativeSpeed, 0.12, 0.20, states[2]),
            GateReadout::new(GateKind::Alignment, 3.0, 5.0, states[3]),
        ]
    }

    fn candidate(target: BoardingTarget, active: bool, elapsed: f64) -> BoardingCandidate {
        BoardingCandidate::new(
            target,
            gates([GateState::Pass; 4]),
            DwellReadout::new(elapsed, DEFAULT_DWELL_S),
            active,
        )
    }

    fn view_for(
        candidates: &[BoardingCandidate],
        attachment: Option<&BoardingTarget>,
        service: AirlockService,
    ) -> BoardingHudView {
        BoardingHudView::new(BoardingHudInput {
            suited_player: true,
            attachment,
            candidates,
            service,
        })
    }

    #[test]
    fn boarding_hud_capture_gate_matrix() {
        let at_distance_limit = GateReadout::new(GateKind::Distance, 0.30, 0.30, GateState::Pass);
        assert_eq!(at_distance_limit.state, GateState::Pass);
        assert_eq!(at_distance_limit.format(), "DIST 0.30/0.30 m OK");
        let beyond_distance = GateReadout::new(GateKind::Distance, 0.31, 0.30, GateState::Fail);
        assert!(beyond_distance.format().ends_with("FAIL"));
        assert_eq!(
            GateReadout::new(GateKind::Lateral, 0.10, 0.10, GateState::Pass).format(),
            "LAT 0.10/0.10 m OK"
        );
        assert_eq!(
            GateReadout::new(GateKind::RelativeSpeed, 0.20, 0.20, GateState::Pass).format(),
            "SPEED 0.20/0.20 m/s OK"
        );
        assert_eq!(
            GateReadout::new(GateKind::Alignment, 5.0, 5.0, GateState::Pass).format(),
            "ALIGN 5.0/5.0 deg OK"
        );

        let target = target(1, 1, "Ship", "Port");
        let mut failing = candidate(target, false, 0.0);
        failing.gates = gates([GateState::Fail; 4]);
        failing.dwell = DwellReadout::reset(DEFAULT_DWELL_S);
        let view = view_for(
            std::slice::from_ref(&failing),
            None,
            AirlockService::default(),
        );
        let rows = view.format_rows();
        assert_eq!(rows.len(), 4);
        assert!(rows[1].matches("FAIL").count() == 2);
        assert!(rows[2].matches("FAIL").count() == 2);
        assert_eq!(rows[3], "DWELL: RESET");
    }

    #[test]
    fn boarding_hud_dwell_progress_reset_and_acceptance() {
        let target = target(1, 1, "Ship", "Port");
        let mut candidate = candidate(target.clone(), false, 0.0);
        let approach = view_for(
            std::slice::from_ref(&candidate),
            None,
            AirlockService::default(),
        );
        assert_eq!(approach.mode, BoardingMode::Approach);
        assert_eq!(approach.format_rows()[3], "DWELL 0.00/0.50 s");

        candidate.capture_active = true;
        candidate.dwell = DwellReadout::new(0.32, DEFAULT_DWELL_S);
        let capturing = view_for(
            std::slice::from_ref(&candidate),
            None,
            AirlockService::default(),
        );
        assert_eq!(capturing.mode, BoardingMode::Capturing);
        assert_eq!(capturing.format_rows()[3], "DWELL 0.32/0.50 s");
        assert_eq!(capturing.dwell.format_remaining(), "0.18 s");

        candidate.dwell = DwellReadout::new(0.49, DEFAULT_DWELL_S);
        let just_before = view_for(
            std::slice::from_ref(&candidate),
            None,
            AirlockService::default(),
        );
        assert_eq!(just_before.mode, BoardingMode::Capturing);
        assert!((just_before.dwell.remaining_s - 0.01).abs() < 1.0e-12);

        let pinned = view_for(
            std::slice::from_ref(&candidate),
            Some(&target),
            AirlockService::new(true, true, false),
        );
        assert_eq!(pinned.mode, BoardingMode::Pinned);
        assert_eq!(pinned.undock, UndockReadout::Available);
        assert!(pinned.format().contains("CAPTURED: PINNED"));

        // Rebuilding from the same fixed-step snapshot does not consume time.
        let rebuilt = view_for(
            std::slice::from_ref(&candidate),
            Some(&target),
            AirlockService::new(true, true, false),
        );
        assert_eq!(pinned, rebuilt);
    }

    #[test]
    fn boarding_hud_capture_is_not_service() {
        let target = target(1, 1, "Ship", "Port");
        let capturing_candidate = candidate(target.clone(), true, 0.25);
        let capturing = view_for(
            std::slice::from_ref(&capturing_candidate),
            None,
            AirlockService::default(),
        );
        assert_eq!(capturing.mode, BoardingMode::Capturing);
        assert_eq!(capturing.service, ServiceReadout::Off);
        assert!(!capturing.format().contains("ACTIVE"));
        assert!(!capturing.format().contains("REFILL"));

        for (service, expected) in [
            (
                AirlockService::new(true, true, false),
                ServiceReadout::Ready,
            ),
            (
                AirlockService::new(true, false, false),
                ServiceReadout::Unavailable,
            ),
            (
                AirlockService::new(true, true, true),
                ServiceReadout::Active,
            ),
        ] {
            let pinned = view_for(&[], Some(&target), service);
            assert_eq!(pinned.mode, BoardingMode::Pinned);
            assert_eq!(pinned.service, expected);
            assert_eq!(pinned.undock, UndockReadout::Available);
            assert!(!pinned.format().contains("REFILL"));
        }
    }

    #[test]
    fn boarding_hud_ship_and_station_targets() {
        for (carrier, port, carrier_label, port_label) in
            [(1, 4, "Ship", "Port"), (2, 7, "Station", "Port")]
        {
            let target = target(carrier, port, carrier_label, port_label);
            let candidate = candidate(target, true, 0.20);
            let view = view_for(
                std::slice::from_ref(&candidate),
                None,
                AirlockService::default(),
            );
            assert_eq!(
                view.target.as_ref().unwrap().label(),
                format!("{carrier_label}/{port_label}")
            );
            assert!(
                view.format_rows()[0].contains(&format!("AIRLOCK: {carrier_label}/{port_label}"))
            );
            // Values are supplied by the moving-port fixed-step evaluator;
            // formatting does not substitute a static-port measurement.
            assert!(view.format().contains("SPEED 0.12/0.20 m/s OK"));
        }
    }

    #[test]
    fn boarding_hud_interface_alignment_not_camera() {
        let aligned = GateReadout::new(GateKind::Alignment, 3.0, 5.0, GateState::Pass);
        let misaligned = GateReadout::new(GateKind::Alignment, 90.0, 5.0, GateState::Fail);
        assert_eq!(aligned.format(), "ALIGN 3.0/5.0 deg OK");
        assert_eq!(misaligned.format(), "ALIGN 90.0/5.0 deg FAIL");

        let target = target(2, 7, "Station", "Port");
        let mut candidate = candidate(target, false, 0.0);
        candidate.gates[3] = misaligned;
        let view = view_for(
            std::slice::from_ref(&candidate),
            None,
            AirlockService::default(),
        );
        assert!(view.format_rows()[2].contains("ALIGN 90.0/5.0 deg FAIL"));
        assert!(!view.format().contains("CAMERA"));
    }

    #[test]
    fn boarding_hud_candidate_independence_and_target_determinism() {
        let first = target(2, 1, "Ship", "A");
        let second = target(1, 9, "Station", "B");
        let mut first_candidate = candidate(first, false, 0.20);
        let mut second_candidate = candidate(second, true, 0.40);
        let candidates = vec![first_candidate.clone(), second_candidate.clone()];
        let active_view = view_for(&candidates, None, AirlockService::default());
        assert_eq!(active_view.target.unwrap().label(), "Station/B");
        assert_eq!(candidates[0].dwell.elapsed_s, 0.20);
        assert_eq!(candidates[1].dwell.elapsed_s, 0.40);

        // With no active capture, stable carrier/port identity chooses the
        // same target regardless of input order.
        second_candidate.capture_active = false;
        first_candidate.capture_active = false;
        let reversed = vec![second_candidate, first_candidate];
        let stable_view = view_for(&reversed, None, AirlockService::default());
        assert_eq!(stable_view.target.unwrap().label(), "Station/B");
    }

    #[test]
    fn boarding_hud_undock_and_transfer_prompts() {
        let ship = target(1, 1, "Ship", "Port");
        let station = target(2, 7, "Station", "Port");
        let pinned = view_for(&[], Some(&ship), AirlockService::new(true, true, false));
        assert!(pinned.format().contains("UNDOCK: AVAILABLE"));

        let station_candidate = candidate(station, false, 0.0);
        let free = view_for(
            std::slice::from_ref(&station_candidate),
            None,
            AirlockService::default(),
        );
        assert_eq!(free.undock, UndockReadout::NotPinned);
        assert!(!free.format().contains("UNDOCK"));
        assert!(!free.format().contains("TRANSFER"));
        assert!(!free.format().contains("SWAP"));
        assert_eq!(free.primary_prompt(), "APPROACH AIRLOCK");

        let no_suit = BoardingHudView::new(BoardingHudInput {
            suited_player: false,
            attachment: Some(&ship),
            candidates: std::slice::from_ref(&station_candidate),
            service: AirlockService::default(),
        });
        assert_eq!(no_suit.mode, BoardingMode::Hidden);
        assert_eq!(no_suit.format(), "");
    }

    #[test]
    fn boarding_hud_render_time_pause_and_frame_switch() {
        let target = target(2, 7, "Station", "Port");
        let candidate = candidate(target, true, 0.32);
        let candidates = [candidate];
        let first = view_for(&candidates, None, AirlockService::default());
        let second = view_for(&candidates, None, AirlockService::default());
        assert_eq!(first, second);
        assert_eq!(first.format(), second.format());
        assert_eq!(first.dwell.elapsed_s, 0.32);
    }

    #[test]
    fn boarding_hud_snapshot_roundtrip_and_pruning() {
        let target = target(1, 1, "Ship", "Port");
        let candidate = candidate(target.clone(), true, 0.25);
        let candidates = [candidate];
        let mid_dwell = view_for(&candidates, None, AirlockService::default());
        let reconstructed = view_for(&candidates, None, AirlockService::default());
        assert_eq!(mid_dwell, reconstructed);

        let pinned = view_for(
            &candidates,
            Some(&target),
            AirlockService::new(true, true, true),
        );
        let pinned_reconstructed = view_for(
            &candidates,
            Some(&target),
            AirlockService::new(true, true, true),
        );
        assert_eq!(pinned, pinned_reconstructed);

        let pruned = BoardingHudView::new(BoardingHudInput {
            suited_player: true,
            attachment: None,
            candidates: &[],
            service: AirlockService::default(),
        });
        assert_eq!(pruned.mode, BoardingMode::Hidden);
        assert_eq!(pruned.target, None);
        assert_eq!(pruned.format(), "");
    }

    #[test]
    fn boarding_hud_ascii_layout_no_clipping() {
        let target = target(2, 7, "Station", "Port");
        let mut candidate = candidate(target, false, 0.0);
        candidate.gates = gates([GateState::Fail; 4]);
        candidate.dwell = DwellReadout::reset(DEFAULT_DWELL_S);
        candidate.gates[0].value = f64::NAN;
        let view = view_for(
            std::slice::from_ref(&candidate),
            None,
            AirlockService::default(),
        );
        let rows = view.format_rows();
        assert_eq!(rows.len(), 4);
        for row in rows {
            assert!(row.is_ascii());
            assert!(!row.contains('\n'));
            assert!(!row.contains("NaN"));
            assert!(!row.contains("inf"));
            assert!(row.len() <= 100, "row is too wide: {row}");
        }
        assert!(view.format().contains("DIST n/a FAIL"));
        assert!(view.format().contains("LAT"));
        assert!(view.format().contains("SPEED"));
        assert!(view.format().contains("ALIGN"));
    }
}
