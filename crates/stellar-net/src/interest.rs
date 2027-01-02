//! Pure interest-management helpers for per-recipient replication.
//!
//! This module implements the bookkeeping primitives from
//! `docs/research/interest-management.md`; it does not step physics, perform
//! I/O, or implement a wire format. Body and client ids are `u64` at the wire
//! boundary, so adapters can convert them to engine-specific identifiers.
//!
//! Interest state is maintained separately for every `(recipient, body)` pair.
//! Call [`update_body_interest`] once per emitted snapshot at an authoritative
//! substep boundary. Dwell counters therefore count emitted snapshots, not
//! wall-clock time or render frames. A focus change must discard the old
//! focus-relative states and start with fresh states.
//!
//! The radii and dwell values are policy inputs, not measured constants. The
//! defaults for the exit margin and dwell lengths are the initial proposals in
//! the research document and remain subject to bandwidth testing.

use std::fmt;

/// Stable body identity at the network boundary.
pub type BodyId = u64;
/// Stable recipient identity at the network boundary.
pub type ClientId = u64;

/// Default multiplicative margin for leaving the near and far sets.
pub const DEFAULT_EXIT_RADIUS_FACTOR: f64 = 1.25;
/// Default number of consecutive qualifying snapshots for near entry.
pub const DEFAULT_NEAR_ENTRY_SNAPSHOTS: u32 = 2;
/// Default number of consecutive snapshots before near becomes far.
pub const DEFAULT_NEAR_TO_FAR_SNAPSHOTS: u32 = 4;
/// Default number of consecutive snapshots before far becomes outside.
pub const DEFAULT_FAR_TO_NONE_SNAPSHOTS: u32 = 8;

/// Replication tier for one recipient and one body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interest {
    /// Full-rate, focus-relative dynamic state.
    Near,
    /// Lower-rate or bounded-batch dynamic state.
    Far,
    /// No dynamic replication for this recipient.
    Outside,
}

impl Interest {
    /// Whether this tier currently replicates dynamic body state.
    pub const fn is_replicated(self) -> bool {
        !matches!(self, Self::Outside)
    }
}

/// Server-owned focus selection for one recipient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientFocus {
    pub client_id: ClientId,
    pub focus_body: BodyId,
}

/// Select a recipient's focus, defaulting to its own ship.
///
/// `server_validated_focus` must be `Some` only after the server has validated
/// the requested presentation target. A client-supplied id is deliberately not
/// an argument: it cannot grant access to an unowned body or change physics.
/// The server adapter remains responsible for selecting the corresponding
/// active frame and resetting focus-relative state when this value changes.
pub fn focus_for_client(
    client_id: ClientId,
    own_ship_body: BodyId,
    server_validated_focus: Option<BodyId>,
) -> ClientFocus {
    ClientFocus {
        client_id,
        focus_body: server_validated_focus.unwrap_or(own_ship_body),
    }
}

/// Invalid interest-policy parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterestConfigError {
    InvalidRadius,
    InvalidExitFactor,
    ZeroDwell,
}

impl fmt::Display for InterestConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRadius => write!(
                f,
                "radii must be finite, non-negative, ordered, and have finite exit thresholds"
            ),
            Self::InvalidExitFactor => {
                write!(f, "exit radius factor must be finite and at least 1.0")
            }
            Self::ZeroDwell => write!(f, "hysteresis dwell lengths must be greater than zero"),
        }
    }
}

impl std::error::Error for InterestConfigError {}

/// Distances and dwell policy for spatial interest transitions.
///
/// Construct with [`InterestConfig::new`] or
/// [`InterestConfig::with_parameters`]. The fields are private so an invalid
/// configuration cannot accidentally be passed to the transition function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterestConfig {
    near_radius_m: f64,
    far_radius_m: f64,
    exit_radius_factor: f64,
    near_entry_snapshots: u32,
    near_to_far_snapshots: u32,
    far_to_none_snapshots: u32,
}

impl InterestConfig {
    /// Construct a policy with the research document's proposed dwell defaults.
    pub fn new(near_radius_m: f64, far_radius_m: f64) -> Result<Self, InterestConfigError> {
        Self::with_parameters(
            near_radius_m,
            far_radius_m,
            DEFAULT_EXIT_RADIUS_FACTOR,
            DEFAULT_NEAR_ENTRY_SNAPSHOTS,
            DEFAULT_NEAR_TO_FAR_SNAPSHOTS,
            DEFAULT_FAR_TO_NONE_SNAPSHOTS,
        )
    }

    /// Construct a policy with explicit distances and transition dwell lengths.
    ///
    /// Near entry uses `near_entry_snapshots` consecutive snapshots unless
    /// `immediate_entry` is requested. Near-to-far and far-to-outside exits use
    /// their respective consecutive-snapshot dwell lengths. The exit thresholds
    /// are `exit_radius_factor * near_radius_m` and
    /// `exit_radius_factor * far_radius_m`.
    pub fn with_parameters(
        near_radius_m: f64,
        far_radius_m: f64,
        exit_radius_factor: f64,
        near_entry_snapshots: u32,
        near_to_far_snapshots: u32,
        far_to_none_snapshots: u32,
    ) -> Result<Self, InterestConfigError> {
        if !near_radius_m.is_finite()
            || !far_radius_m.is_finite()
            || near_radius_m < 0.0
            || far_radius_m <= near_radius_m
        {
            return Err(InterestConfigError::InvalidRadius);
        }
        if !exit_radius_factor.is_finite() || exit_radius_factor < 1.0 {
            return Err(InterestConfigError::InvalidExitFactor);
        }
        if near_entry_snapshots == 0 || near_to_far_snapshots == 0 || far_to_none_snapshots == 0 {
            return Err(InterestConfigError::ZeroDwell);
        }
        if !(near_radius_m * exit_radius_factor).is_finite()
            || !(far_radius_m * exit_radius_factor).is_finite()
        {
            return Err(InterestConfigError::InvalidRadius);
        }

        Ok(Self {
            near_radius_m,
            far_radius_m,
            exit_radius_factor,
            near_entry_snapshots,
            near_to_far_snapshots,
            far_to_none_snapshots,
        })
    }

    pub const fn near_radius_m(&self) -> f64 {
        self.near_radius_m
    }

    pub const fn far_radius_m(&self) -> f64 {
        self.far_radius_m
    }

    pub const fn exit_radius_factor(&self) -> f64 {
        self.exit_radius_factor
    }

    pub const fn near_entry_snapshots(&self) -> u32 {
        self.near_entry_snapshots
    }

    pub const fn near_to_far_snapshots(&self) -> u32 {
        self.near_to_far_snapshots
    }

    pub const fn far_to_none_snapshots(&self) -> u32 {
        self.far_to_none_snapshots
    }
}

/// Per-recipient, per-body hysteresis state.
///
/// Keep one value for each `(client_id, body_id)` pair. The run counters are
/// private so callers cannot accidentally combine counters from different
/// recipients or bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterestState {
    tier: Interest,
    near_entry_run: u32,
    near_exit_run: u32,
    far_exit_run: u32,
}

impl InterestState {
    /// Start a body in a settled tier with all dwell runs cleared.
    pub const fn new(tier: Interest) -> Self {
        Self {
            tier,
            near_entry_run: 0,
            near_exit_run: 0,
            far_exit_run: 0,
        }
    }

    pub const fn tier(self) -> Interest {
        self.tier
    }

    /// Consecutive near-entry qualifications, for diagnostics.
    pub const fn near_entry_run(self) -> u32 {
        self.near_entry_run
    }

    /// Consecutive near-exit qualifications, for diagnostics.
    pub const fn near_exit_run(self) -> u32 {
        self.near_exit_run
    }

    /// Consecutive far-exit qualifications, for diagnostics.
    pub const fn far_exit_run(self) -> u32 {
        self.far_exit_run
    }
}

impl Default for InterestState {
    fn default() -> Self {
        Self::new(Interest::Outside)
    }
}

/// Result of one pure interest-state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterestUpdate {
    pub previous_tier: Interest,
    pub state: InterestState,
}

impl InterestUpdate {
    pub fn current_tier(&self) -> Interest {
        self.state.tier()
    }

    /// Whether the replication tier changed during this snapshot.
    pub fn changed(&self) -> bool {
        self.previous_tier != self.current_tier()
    }

    /// Whether this snapshot entered replication from outside.
    ///
    /// The replication adapter should send the authorized static identity and
    /// a complete current keyframe on this transition before later updates.
    pub fn entered(&self) -> bool {
        self.previous_tier == Interest::Outside && self.current_tier().is_replicated()
    }

    /// Whether this snapshot left replication for outside.
    ///
    /// The adapter should emit an explicit reliable hide/remove notification;
    /// snapshot absence alone is not a removal signal.
    pub fn exited(&self) -> bool {
        self.previous_tier.is_replicated() && self.current_tier() == Interest::Outside
    }
}

/// Nominal spatial classification without hysteresis or entry dwell.
///
/// Both the near and far upper boundaries are inclusive. This helper is useful
/// for initial classification and tests; replication decisions should use
/// [`update_body_interest`] so existing recipients retain hysteresis state.
pub fn interest_for_distance(distance_m: f64, config: &InterestConfig) -> Interest {
    if !distance_m.is_finite() || distance_m < 0.0 {
        return Interest::Outside;
    }
    if distance_m <= config.near_radius_m {
        Interest::Near
    } else if distance_m <= config.far_radius_m {
        Interest::Far
    } else {
        Interest::Outside
    }
}

fn transition(previous: InterestState, state: InterestState) -> InterestUpdate {
    InterestUpdate {
        previous_tier: previous.tier(),
        state,
    }
}

/// Record one near-entry qualification while retaining the current tier if
/// more consecutive snapshots are required.
fn near_entry_attempt(
    previous: InterestState,
    config: &InterestConfig,
    immediate_entry: bool,
) -> InterestState {
    let run = if immediate_entry {
        config.near_entry_snapshots
    } else {
        previous.near_entry_run.saturating_add(1)
    };
    if immediate_entry || run >= config.near_entry_snapshots {
        InterestState::new(Interest::Near)
    } else {
        InterestState {
            tier: previous.tier(),
            near_entry_run: run,
            near_exit_run: 0,
            far_exit_run: 0,
        }
    }
}

/// Advance one body's interest state using an authoritative focus-relative
/// distance.
///
/// * `always_interested` overrides all spatial culling and dwell (own ship,
///   current focus, active hail target, and other always-replicated crew).
/// * `immediate_entry` allows a new or high-priority body to enter near on its
///   first qualifying snapshot. It does not bypass exit dwell.
///
/// The transition rules are:
///
/// * outside -> near: `d <= R_near`, after the configured consecutive entry
///   dwell unless `immediate_entry` is set;
/// * outside -> far: `d <= R_far` (but outside the near-entry case);
/// * near -> far: `d > 1.25 * R_near` (or the configured exit factor) for the
///   configured number of consecutive snapshots;
/// * far -> outside: `d > 1.25 * R_far` (or the configured exit factor) for the
///   configured number of consecutive snapshots.
///
/// Returning inside an exit threshold resets that exit run. Non-finite or
/// negative distances fail closed to `Outside`, except when
/// `always_interested` is true. The caller remains responsible for authoritative
/// lifecycle events and for explicit exit/keyframe wire messages.
pub fn update_body_interest(
    distance_m: f64,
    previous: InterestState,
    config: &InterestConfig,
    always_interested: bool,
    immediate_entry: bool,
) -> InterestUpdate {
    if always_interested {
        return transition(previous, InterestState::new(Interest::Near));
    }
    if !distance_m.is_finite() || distance_m < 0.0 {
        return transition(previous, InterestState::new(Interest::Outside));
    }

    let near_exit_radius = config.near_radius_m * config.exit_radius_factor;
    let far_exit_radius = config.far_radius_m * config.exit_radius_factor;
    let next = match previous.tier() {
        Interest::Outside => {
            if distance_m <= config.near_radius_m {
                near_entry_attempt(previous, config, immediate_entry)
            } else if distance_m <= config.far_radius_m {
                InterestState::new(Interest::Far)
            } else {
                InterestState::new(Interest::Outside)
            }
        }
        Interest::Near => {
            if distance_m <= near_exit_radius {
                // This includes the nominal near boundary and the hysteresis
                // band; any return here restarts the near-to-far dwell.
                InterestState::new(Interest::Near)
            } else {
                let run = previous.near_exit_run.saturating_add(1);
                if run >= config.near_to_far_snapshots {
                    InterestState::new(Interest::Far)
                } else {
                    InterestState {
                        tier: Interest::Near,
                        near_entry_run: 0,
                        near_exit_run: run,
                        far_exit_run: 0,
                    }
                }
            }
        }
        Interest::Far => {
            if distance_m <= config.near_radius_m {
                near_entry_attempt(previous, config, immediate_entry)
            } else if distance_m <= far_exit_radius {
                // This includes both the nominal far boundary and its
                // hysteresis band, and resets any pending far exit.
                InterestState::new(Interest::Far)
            } else {
                let run = previous.far_exit_run.saturating_add(1);
                if run >= config.far_to_none_snapshots {
                    InterestState::new(Interest::Outside)
                } else {
                    InterestState {
                        tier: Interest::Far,
                        near_entry_run: 0,
                        near_exit_run: 0,
                        far_exit_run: run,
                    }
                }
            }
        }
    };
    transition(previous, next)
}

/// One body's contribution to a recipient's egress estimate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyTraffic {
    pub body_id: BodyId,
    pub interest: Interest,
    /// Encoded bytes for this body in one update, including its record overhead.
    pub bytes_per_update: u64,
    /// Average updates per second for this body and recipient.
    pub updates_per_second: f64,
}

impl BodyTraffic {
    pub const fn new(
        body_id: BodyId,
        interest: Interest,
        bytes_per_update: u64,
        updates_per_second: f64,
    ) -> Self {
        Self {
            body_id,
            interest,
            bytes_per_update,
            updates_per_second,
        }
    }
}

/// Traffic inputs for one recipient.
///
/// `other_bytes_per_second` includes headers, attitudes, cosmetics, reliable
/// events, and other non-body records. It is expressed in bytes per second;
/// the estimation functions convert the complete result to bits per second.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientTraffic {
    pub client_id: ClientId,
    pub bodies: Vec<BodyTraffic>,
    pub other_bytes_per_second: f64,
}

/// Estimated egress for one recipient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClientEgress {
    pub client_id: ClientId,
    pub bits_per_second: f64,
}

/// Aggregate and per-recipient bandwidth estimate.
#[derive(Clone, Debug, PartialEq)]
pub struct BandwidthEstimate {
    pub per_client_egress: Vec<ClientEgress>,
    pub aggregate_bits_per_second: f64,
    /// Full-replication egress over the same clients and time interval.
    pub full_replication_bits_per_second: f64,
    /// `1 - aggregate / full_replication`; negative values are retained when
    /// additional records make interest management more expensive.
    pub savings_fraction: f64,
}

/// Invalid bandwidth input or a non-finite arithmetic result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandwidthError {
    InvalidRate,
    InvalidOtherRate,
    InvalidFullReplication,
    Overflow,
}

impl fmt::Display for BandwidthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRate => write!(f, "body update rates must be finite and non-negative"),
            Self::InvalidOtherRate => {
                write!(f, "other-record bandwidth must be finite and non-negative")
            }
            Self::InvalidFullReplication => {
                write!(f, "full-replication bandwidth must be finite and positive")
            }
            Self::Overflow => write!(f, "bandwidth arithmetic exceeded the finite f64 range"),
        }
    }
}

impl std::error::Error for BandwidthError {}

fn valid_rate(rate: f64) -> bool {
    rate.is_finite() && rate >= 0.0
}

/// Estimate one recipient's egress using the research formula.
///
/// For each replicated body, the contribution is
/// `bytes_per_update * updates_per_second`; outside bodies contribute zero.
/// The sum plus other records is multiplied by eight to obtain bits/second.
/// Each recipient is estimated independently, never through a global union of
/// interested bodies.
pub fn estimate_client_egress_bps(client: &ClientTraffic) -> Result<f64, BandwidthError> {
    if !valid_rate(client.other_bytes_per_second) {
        return Err(BandwidthError::InvalidOtherRate);
    }

    let mut bytes_per_second = client.other_bytes_per_second;
    for body in &client.bodies {
        if !valid_rate(body.updates_per_second) {
            return Err(BandwidthError::InvalidRate);
        }
        if body.interest.is_replicated() {
            bytes_per_second += body.bytes_per_update as f64 * body.updates_per_second;
            if !bytes_per_second.is_finite() {
                return Err(BandwidthError::Overflow);
            }
        }
    }

    let bits_per_second = bytes_per_second * 8.0;
    if bits_per_second.is_finite() {
        Ok(bits_per_second)
    } else {
        Err(BandwidthError::Overflow)
    }
}

/// Estimate aggregate egress and savings across all recipients.
///
/// `full_replication_bits_per_second` must describe the same recipient set and
/// time interval as the supplied traffic. The result retains each recipient's
/// estimate separately so callers can report four-client savings without
/// hiding per-client differences.
pub fn estimate_bandwidth(
    clients: &[ClientTraffic],
    full_replication_bits_per_second: f64,
) -> Result<BandwidthEstimate, BandwidthError> {
    if !full_replication_bits_per_second.is_finite() || full_replication_bits_per_second <= 0.0 {
        return Err(BandwidthError::InvalidFullReplication);
    }

    let mut per_client_egress = Vec::with_capacity(clients.len());
    let mut aggregate_bits_per_second = 0.0;
    for client in clients {
        let bits_per_second = estimate_client_egress_bps(client)?;
        aggregate_bits_per_second += bits_per_second;
        if !aggregate_bits_per_second.is_finite() {
            return Err(BandwidthError::Overflow);
        }
        per_client_egress.push(ClientEgress {
            client_id: client.client_id,
            bits_per_second,
        });
    }

    let savings_fraction = 1.0 - aggregate_bits_per_second / full_replication_bits_per_second;
    if !savings_fraction.is_finite() {
        return Err(BandwidthError::Overflow);
    }
    Ok(BandwidthEstimate {
        per_client_egress,
        aggregate_bits_per_second,
        full_replication_bits_per_second,
        savings_fraction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> InterestConfig {
        InterestConfig::with_parameters(100.0, 1_000.0, 1.25, 2, 4, 8).unwrap()
    }

    #[test]
    fn focus_is_per_client_and_server_validated() {
        let first = focus_for_client(1, 10, None);
        let second = focus_for_client(2, 20, Some(30));
        assert_eq!(first.client_id, 1);
        assert_eq!(first.focus_body, 10);
        assert_eq!(second.client_id, 2);
        assert_eq!(second.focus_body, 30);

        // An unvalidated request is not accepted by this API; only the
        // server-validated value can replace the default own-ship focus.
        assert_eq!(focus_for_client(1, 10, None).focus_body, 10);
    }

    #[test]
    fn inclusion_boundaries_are_inclusive() {
        let config = config();
        assert_eq!(interest_for_distance(100.0, &config), Interest::Near);
        assert_eq!(interest_for_distance(100.001, &config), Interest::Far);
        assert_eq!(interest_for_distance(1_000.0, &config), Interest::Far);
        assert_eq!(interest_for_distance(1_000.001, &config), Interest::Outside);
        assert_eq!(interest_for_distance(f64::NAN, &config), Interest::Outside);
        assert_eq!(interest_for_distance(-1.0, &config), Interest::Outside);

        let outside = InterestState::new(Interest::Outside);
        let at_near = update_body_interest(100.0, outside, &config, false, true);
        assert_eq!(at_near.current_tier(), Interest::Near);
        let past_near = update_body_interest(100.001, outside, &config, false, true);
        assert_eq!(past_near.current_tier(), Interest::Far);
        let at_far = update_body_interest(1_000.0, outside, &config, false, true);
        assert_eq!(at_far.current_tier(), Interest::Far);
        let past_far = update_body_interest(1_000.001, outside, &config, false, true);
        assert_eq!(past_far.current_tier(), Interest::Outside);
    }

    #[test]
    fn near_entry_requires_consecutive_snapshots_unless_immediate() {
        let config = config();
        let outside = InterestState::new(Interest::Outside);

        let first = update_body_interest(50.0, outside, &config, false, false);
        assert_eq!(first.current_tier(), Interest::Outside);
        assert!(!first.changed());

        let second = update_body_interest(50.0, first.state, &config, false, false);
        assert_eq!(second.current_tier(), Interest::Near);
        assert!(second.entered());

        // Leaving the qualifying area resets the entry run.
        let interrupted = update_body_interest(2_000.0, first.state, &config, false, false);
        assert_eq!(interrupted.current_tier(), Interest::Outside);
        let restarted = update_body_interest(50.0, interrupted.state, &config, false, false);
        assert_eq!(restarted.current_tier(), Interest::Outside);

        let immediate = update_body_interest(50.0, outside, &config, false, true);
        assert_eq!(immediate.current_tier(), Interest::Near);
        assert!(immediate.entered());
    }

    #[test]
    fn hysteresis_no_churn_and_sustained_crossings_transition_once() {
        let config = config();
        let initial = update_body_interest(
            50.0,
            InterestState::new(Interest::Outside),
            &config,
            false,
            true,
        );
        assert_eq!(initial.current_tier(), Interest::Near);
        let mut state = initial.state;

        // Three snapshots beyond 1.25 * R_near are not enough to demote.
        for _ in 0..3 {
            let update = update_body_interest(126.0, state, &config, false, false);
            assert_eq!(update.current_tier(), Interest::Near);
            assert!(!update.changed());
            state = update.state;
        }

        // Returning to the hysteresis band resets the run.
        let reset = update_body_interest(125.0, state, &config, false, false);
        assert_eq!(reset.current_tier(), Interest::Near);
        state = reset.state;

        // Four consecutive snapshots beyond the threshold demote exactly once.
        for index in 0..4 {
            let update = update_body_interest(126.0, state, &config, false, false);
            if index < 3 {
                assert_eq!(update.current_tier(), Interest::Near);
                assert!(!update.changed());
            } else {
                assert_eq!(update.current_tier(), Interest::Far);
                assert!(update.changed());
            }
            state = update.state;
        }

        // Seven far-exit snapshots do not remove the body; returning to the
        // far hysteresis boundary resets the run again.
        for _ in 0..7 {
            let update = update_body_interest(1_251.0, state, &config, false, false);
            assert_eq!(update.current_tier(), Interest::Far);
            assert!(!update.changed());
            state = update.state;
        }
        let reset = update_body_interest(1_250.0, state, &config, false, false);
        assert_eq!(reset.current_tier(), Interest::Far);
        state = reset.state;

        // Eight sustained snapshots produce one explicit exit transition.
        for index in 0..8 {
            let update = update_body_interest(1_251.0, state, &config, false, false);
            if index < 7 {
                assert_eq!(update.current_tier(), Interest::Far);
                assert!(!update.changed());
            } else {
                assert_eq!(update.current_tier(), Interest::Outside);
                assert!(update.exited());
            }
            state = update.state;
        }

        // Further outside snapshots do not emit repeated exit transitions.
        let repeated = update_body_interest(2_000.0, state, &config, false, false);
        assert!(!repeated.changed());
        assert!(!repeated.exited());
    }

    #[test]
    fn always_interested_bypasses_spatial_culling_and_dwell() {
        let config = config();
        let update = update_body_interest(
            1.0e9,
            InterestState::new(Interest::Outside),
            &config,
            true,
            false,
        );
        assert_eq!(update.current_tier(), Interest::Near);
        assert!(update.entered());

        let still_interested = update_body_interest(f64::NAN, update.state, &config, true, false);
        assert_eq!(still_interested.current_tier(), Interest::Near);
        assert!(!still_interested.changed());
    }

    #[test]
    fn bandwidth_accounts_for_each_client_and_savings() {
        let first = ClientTraffic {
            client_id: 1,
            bodies: vec![
                BodyTraffic::new(10, Interest::Near, 100, 15.0),
                BodyTraffic::new(11, Interest::Far, 50, 1.0),
                BodyTraffic::new(12, Interest::Outside, 999, 100.0),
            ],
            other_bytes_per_second: 10.0,
        };
        let second = ClientTraffic {
            client_id: 2,
            bodies: vec![BodyTraffic::new(20, Interest::Near, 20, 10.0)],
            other_bytes_per_second: 0.0,
        };

        assert_eq!(estimate_client_egress_bps(&first).unwrap(), 12_480.0);
        assert_eq!(estimate_client_egress_bps(&second).unwrap(), 1_600.0);

        let estimate = estimate_bandwidth(&[first, second], 28_160.0).unwrap();
        assert_eq!(estimate.per_client_egress.len(), 2);
        assert_eq!(estimate.per_client_egress[0].client_id, 1);
        assert_eq!(estimate.per_client_egress[0].bits_per_second, 12_480.0);
        assert_eq!(estimate.per_client_egress[1].bits_per_second, 1_600.0);
        assert_eq!(estimate.aggregate_bits_per_second, 14_080.0);
        assert_eq!(estimate.savings_fraction, 0.5);
    }
}
