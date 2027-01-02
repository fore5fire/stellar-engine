//! Pure faction and player-reputation core.
//!
//! This module is deliberately independent of Bevy, the engine, I/O, and
//! serialization. Faction definitions are immutable inputs; the manager owns
//! the scalar reputation state and applies typed deltas in caller-supplied
//! simulation order. Bands are derived from the scalar when read, never stored.
//!
//! The module is not registered in `main.rs` yet. Its tests can be run
//! standalone with:
//!
//! ```text
//! rustc --edition 2024 --test crates/stellar-demo/src/factions.rs -o /tmp/factions-tests
//! /tmp/factions-tests
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Lowest representable player reputation.
pub const MIN_REPUTATION: i32 = -100;
/// Highest representable player reputation.
pub const MAX_REPUTATION: i32 = 100;
/// Basis-point denominator used by trade and propagation modifiers.
pub const BASIS_POINTS: i32 = 10_000;
/// Largest authored trade modifier.
pub const MAX_TRADE_BP: i32 = 5_000;
/// Largest authored faction-to-faction propagation modifier.
pub const MAX_PROPAGATION_BP: i32 = 10_000;

/// Interned faction identifier. IDs are contiguous in definition-file order.
pub type FactionId = u32;

/// The closed vocabulary of player-facing reputation bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReputationBand {
    Hostile,
    Wary,
    Neutral,
    Trusted,
    Ally,
}

/// Alias used by content and quest-condition adapters.
pub type FactionBand = ReputationBand;

impl ReputationBand {
    /// Canonical bands in ascending reputation order.
    pub const ALL: [Self; 5] = [
        Self::Hostile,
        Self::Wary,
        Self::Neutral,
        Self::Trusted,
        Self::Ally,
    ];

    /// Derive the canonical band for a scalar. Out-of-range values are clamped
    /// first, making this helper total even for manually constructed input.
    pub fn from_reputation(reputation: i32) -> Self {
        let reputation = reputation.clamp(MIN_REPUTATION, MAX_REPUTATION);
        if reputation < -40 {
            Self::Hostile
        } else if reputation < -10 {
            Self::Wary
        } else if reputation < 10 {
            Self::Neutral
        } else if reputation < 40 {
            Self::Trusted
        } else {
            Self::Ally
        }
    }

    /// Stable, lower-case content key for this band.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hostile => "hostile",
            Self::Wary => "wary",
            Self::Neutral => "neutral",
            Self::Trusted => "trusted",
            Self::Ally => "ally",
        }
    }

    /// Index in [`ReputationBand::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::Hostile => 0,
            Self::Wary => 1,
            Self::Neutral => 2,
            Self::Trusted => 3,
            Self::Ally => 4,
        }
    }

    /// Canonical half-open range `[gte, lt)`. The ally upper bound is 101 so
    /// that it includes the scalar 100.
    pub const fn range(self) -> (i32, i32) {
        match self {
            Self::Hostile => (-100, -40),
            Self::Wary => (-40, -10),
            Self::Neutral => (-10, 10),
            Self::Trusted => (10, 40),
            Self::Ally => (40, 101),
        }
    }
}

/// Derive a canonical band without storing any band state.
pub fn band_for_reputation(reputation: i32) -> ReputationBand {
    ReputationBand::from_reputation(reputation)
}

/// One half-open band interval in a faction definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandDefinition {
    pub band: ReputationBand,
    pub gte: i32,
    pub lt: i32,
}

impl BandDefinition {
    pub const fn new(band: ReputationBand, gte: i32, lt: i32) -> Self {
        Self { band, gte, lt }
    }

    /// Canonical intervals, including the inclusive ally endpoint via `lt=101`.
    pub const fn canonical() -> [Self; 5] {
        [
            Self::new(ReputationBand::Hostile, -100, -40),
            Self::new(ReputationBand::Wary, -40, -10),
            Self::new(ReputationBand::Neutral, -10, 10),
            Self::new(ReputationBand::Trusted, 10, 40),
            Self::new(ReputationBand::Ally, 40, 101),
        ]
    }

    pub fn contains(&self, reputation: i32) -> bool {
        reputation >= self.gte && reputation < self.lt
    }
}

/// Authoring metadata only. Runtime decisions use the current band instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    PlayerAligned,
    Neutral,
    Hostile,
}

/// NPC-ship aggression policy, evaluated when a ship is spawned or engaged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggression {
    Never,
    HostileBandOnly,
    Always,
}

impl Aggression {
    pub fn attacks_on_sight(self, band: ReputationBand) -> bool {
        match self {
            Self::Never => false,
            Self::HostileBandOnly => band == ReputationBand::Hostile,
            Self::Always => true,
        }
    }
}

/// Docking policy for a band. Physics/attachment code remains faction-blind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockingPermission {
    Allowed,
    Refused,
}

/// Dialogue entry selected by a band's standing effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HailTone {
    Default,
    Wary,
    Refusal,
}

/// Docked-station service keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Service {
    Trade,
    Quest,
    Restricted,
}

/// Static faction-to-faction stance. It is content, not runtime war state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactionStance {
    Allied,
    Friendly,
    Neutral,
    Wary,
    Hostile,
}

/// Standing effects evaluated at the relevant trade, docking, or hail event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingEffects {
    /// `None` refuses trade; `Some(0)` trades at base prices.
    pub trade_bp: Option<i32>,
    pub docking: DockingPermission,
    pub services: BTreeSet<Service>,
    pub hail: HailTone,
}

impl StandingEffects {
    pub fn new(trade_bp: Option<i32>, docking: DockingPermission) -> Self {
        Self {
            trade_bp,
            docking,
            services: BTreeSet::new(),
            hail: HailTone::Default,
        }
    }

    pub fn with_services(mut self, services: impl IntoIterator<Item = Service>) -> Self {
        self.services = services.into_iter().collect();
        self
    }

    pub fn with_hail(mut self, hail: HailTone) -> Self {
        self.hail = hail;
        self
    }

    pub fn allows_service(&self, service: Service) -> bool {
        self.services.contains(&service)
    }
}

/// Canonical standing table from the faction research brief.
pub fn canonical_effects() -> BTreeMap<ReputationBand, StandingEffects> {
    use ReputationBand::{Ally, Hostile, Neutral, Trusted, Wary};

    BTreeMap::from([
        (
            Hostile,
            StandingEffects::new(None, DockingPermission::Refused).with_hail(HailTone::Refusal),
        ),
        (
            Wary,
            StandingEffects::new(Some(1_000), DockingPermission::Allowed)
                .with_services([Service::Trade])
                .with_hail(HailTone::Wary),
        ),
        (
            Neutral,
            StandingEffects::new(Some(0), DockingPermission::Allowed)
                .with_services([Service::Trade]),
        ),
        (
            Trusted,
            StandingEffects::new(Some(-500), DockingPermission::Allowed)
                .with_services([Service::Trade, Service::Quest]),
        ),
        (
            Ally,
            StandingEffects::new(Some(-1_000), DockingPermission::Allowed).with_services([
                Service::Trade,
                Service::Quest,
                Service::Restricted,
            ]),
        ),
    ])
}

/// A directed, depth-one reputation propagation relation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactionRelation {
    pub target: FactionId,
    pub stance: FactionStance,
    pub propagation_bp: i32,
}

impl FactionRelation {
    pub fn new(target: FactionId, propagation_bp: i32) -> Self {
        Self {
            target,
            stance: FactionStance::Neutral,
            propagation_bp,
        }
    }

    pub fn with_stance(mut self, stance: FactionStance) -> Self {
        self.stance = stance;
        self
    }
}

/// Immutable faction content. `bands` may override thresholds, but must cover
/// `[-100, 100]` exactly and use the five closed band IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Faction {
    pub id: FactionId,
    pub name: String,
    pub disposition: Disposition,
    pub default_reputation: i32,
    pub aggression: Aggression,
    pub bands: Vec<BandDefinition>,
    pub effects: BTreeMap<ReputationBand, StandingEffects>,
    /// Relations are kept in definition-file order for deterministic propagation.
    pub relations: Vec<FactionRelation>,
}

impl Faction {
    /// Construct a faction with canonical bands, effects, and neutral metadata.
    pub fn new(id: FactionId, name: impl Into<String>, default_reputation: i32) -> Self {
        Self {
            id,
            name: name.into(),
            disposition: Disposition::Neutral,
            default_reputation,
            aggression: Aggression::HostileBandOnly,
            bands: BandDefinition::canonical().to_vec(),
            effects: canonical_effects(),
            relations: Vec::new(),
        }
    }

    pub fn with_disposition(mut self, disposition: Disposition) -> Self {
        self.disposition = disposition;
        self
    }

    pub fn with_aggression(mut self, aggression: Aggression) -> Self {
        self.aggression = aggression;
        self
    }

    pub fn with_bands(mut self, bands: Vec<BandDefinition>) -> Self {
        self.bands = bands;
        self
    }

    pub fn with_effects(mut self, effects: BTreeMap<ReputationBand, StandingEffects>) -> Self {
        self.effects = effects;
        self
    }

    pub fn with_relations(mut self, relations: Vec<FactionRelation>) -> Self {
        self.relations = relations;
        self
    }

    /// Derive this faction's band from a scalar. Valid manager content always
    /// has a matching interval; the canonical fallback keeps manually built
    /// invalid content total without making band state persistent.
    pub fn band_for(&self, reputation: i32) -> ReputationBand {
        let reputation = reputation.clamp(MIN_REPUTATION, MAX_REPUTATION);
        self.bands
            .iter()
            .find(|band| band.contains(reputation))
            .map(|band| band.band)
            .unwrap_or_else(|| ReputationBand::from_reputation(reputation))
    }

    pub fn effects_for(&self, band: ReputationBand) -> Option<&StandingEffects> {
        self.effects.get(&band)
    }
}

/// Mutable scalar state. Bands are intentionally absent: they are recomputed
/// from these values by [`FactionManager`] or [`Faction::band_for`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReputationState {
    values: BTreeMap<FactionId, i32>,
}

impl ReputationState {
    /// Build state from saved/scalar values, clamping every value on entry.
    pub fn from_values(values: BTreeMap<FactionId, i32>) -> Self {
        Self {
            values: values
                .into_iter()
                .map(|(id, value)| (id, value.clamp(MIN_REPUTATION, MAX_REPUTATION)))
                .collect(),
        }
    }

    pub fn get(&self, faction_id: FactionId) -> Option<i32> {
        self.values.get(&faction_id).copied()
    }

    /// Clamp and write a scalar, returning the previous value when present.
    pub fn set(&mut self, faction_id: FactionId, value: i32) -> Option<i32> {
        self.values
            .insert(faction_id, value.clamp(MIN_REPUTATION, MAX_REPUTATION))
    }

    pub fn values(&self) -> &BTreeMap<FactionId, i32> {
        &self.values
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Causes which a simulation producer may request for a reputation write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReputationCause {
    DialogueEffect,
    QuestCompleted,
    QuestFailed,
    ShipDestroyed,
    Discovery,
    Manual,
    /// Reserved for manager-generated propagation events.
    Propagation,
}

/// A typed request to change one faction's player reputation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReputationDelta {
    pub faction_id: FactionId,
    pub delta: i32,
    pub cause: ReputationCause,
    /// Producer sequence number used for idempotency.
    pub source_seq: u64,
    /// Physics step at which the producer emitted the request.
    pub step_count: u64,
}

impl ReputationDelta {
    pub fn new(faction_id: FactionId, delta: i32, cause: ReputationCause, source_seq: u64) -> Self {
        Self {
            faction_id,
            delta,
            cause,
            source_seq,
            step_count: 0,
        }
    }

    pub fn with_step_count(mut self, step_count: u64) -> Self {
        self.step_count = step_count;
        self
    }
}

/// Observable result of one scalar write, including derived band transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReputationChanged {
    pub faction_id: FactionId,
    pub from: i32,
    pub to: i32,
    pub band_from: ReputationBand,
    pub band_to: ReputationBand,
    pub cause: ReputationCause,
    /// `None` for a primary delta, or the source faction for depth-one propagation.
    pub propagated_from: Option<FactionId>,
    pub source_seq: u64,
    pub step_count: u64,
}

/// A docking request rejected before any attachment/physics operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockingDenied {
    pub faction_id: FactionId,
    pub band: ReputationBand,
}

/// Events emitted by the pure manager for an adapter to forward to its bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactionEvent {
    ReputationChanged(ReputationChanged),
    DockingDenied(DockingDenied),
}

/// Result of a faction docking policy check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockingDecision {
    pub faction_id: FactionId,
    pub band: ReputationBand,
    pub permission: DockingPermission,
}

impl DockingDecision {
    pub fn is_allowed(self) -> bool {
        self.permission == DockingPermission::Allowed
    }
}

/// Final prices after applying standing at trade time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TradeQuote {
    pub faction_id: FactionId,
    pub band: ReputationBand,
    pub buy_price: u64,
    pub sell_price: u64,
    pub trade_bp: i32,
}

/// Errors for an unknown faction, refused trade, or invalid price bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TradeError {
    UnknownFaction(FactionId),
    Refused {
        faction_id: FactionId,
        band: ReputationBand,
    },
    InvalidPriceBounds {
        min_price: u64,
        max_price: u64,
    },
}

impl fmt::Display for TradeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFaction(id) => write!(formatter, "unknown faction id {id}"),
            Self::Refused { faction_id, band } => write!(
                formatter,
                "trade refused for faction {faction_id} in {} band",
                band.as_str()
            ),
            Self::InvalidPriceBounds {
                min_price,
                max_price,
            } => write!(
                formatter,
                "invalid price bounds: min {min_price} > max {max_price}"
            ),
        }
    }
}

impl std::error::Error for TradeError {}

/// Runtime lookup error for docking and other faction-gated requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactionError {
    UnknownFaction(FactionId),
}

impl fmt::Display for FactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFaction(id) => write!(formatter, "unknown faction id {id}"),
        }
    }
}

impl std::error::Error for FactionError {}

/// Deterministic content-validation error with a content path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactionValidationError {
    pub path: String,
    pub message: String,
}

impl FactionValidationError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for FactionValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for FactionValidationError {}

/// Validate IDs, band coverage, effects, and relation references.
///
/// Validation order follows definition order and relation order, so the first
/// error is deterministic as well.
pub fn validate_factions(factions: &[Faction]) -> Result<(), FactionValidationError> {
    for (index, faction) in factions.iter().enumerate() {
        let path = format!("factions[{index}]");
        if faction.id as usize != index {
            return Err(FactionValidationError::new(
                format!("{path}.id"),
                format!("faction IDs must be contiguous in definition order; expected {index}"),
            ));
        }
        if !(MIN_REPUTATION..=MAX_REPUTATION).contains(&faction.default_reputation) {
            return Err(FactionValidationError::new(
                format!("{path}.default_reputation"),
                "default reputation must be in [-100, 100]",
            ));
        }

        if faction.bands.len() != ReputationBand::ALL.len() {
            return Err(FactionValidationError::new(
                format!("{path}.bands"),
                "exactly five bands are required",
            ));
        }

        // Sorting is only for validation. Runtime propagation never iterates
        // this temporary collection; relations retain definition order.
        let mut bands: Vec<&BandDefinition> = faction.bands.iter().collect();
        bands.sort_by_key(|band| (band.gte, band.lt, band.band));
        let mut seen_bands = [false; ReputationBand::ALL.len()];
        let mut next_gte = MIN_REPUTATION;
        for band in bands {
            let band_path = format!("{path}.bands");
            if band.gte < MIN_REPUTATION || band.lt > MAX_REPUTATION + 1 || band.lt <= band.gte {
                return Err(FactionValidationError::new(
                    band_path,
                    "band bounds must be within [-100, 100] with lt > gte",
                ));
            }
            if band.gte != next_gte {
                return Err(FactionValidationError::new(
                    band_path,
                    "bands must cover [-100, 100] without gaps or overlaps",
                ));
            }
            let band_index = band.band.index();
            if seen_bands[band_index] {
                return Err(FactionValidationError::new(
                    band_path,
                    format!("duplicate band id '{}'", band.band.as_str()),
                ));
            }
            seen_bands[band_index] = true;
            next_gte = band.lt;
        }
        if next_gte != MAX_REPUTATION + 1 || seen_bands.iter().any(|seen| !seen) {
            return Err(FactionValidationError::new(
                format!("{path}.bands"),
                "bands must cover the full scalar range and all five band ids",
            ));
        }

        if faction.effects.len() != faction.bands.len() {
            return Err(FactionValidationError::new(
                format!("{path}.effects"),
                "effects must define exactly the bands in this faction",
            ));
        }
        for band in &faction.bands {
            let effects = faction.effects.get(&band.band).ok_or_else(|| {
                FactionValidationError::new(
                    format!("{path}.effects"),
                    format!("missing effects for band '{}'", band.band.as_str()),
                )
            })?;
            if let Some(trade_bp) = effects.trade_bp {
                if !(-MAX_TRADE_BP..=MAX_TRADE_BP).contains(&trade_bp) {
                    return Err(FactionValidationError::new(
                        format!("{path}.effects.{}.trade_bp", band.band.as_str()),
                        "trade_bp must be in [-5000, 5000]",
                    ));
                }
            }
        }

        let mut relation_targets = BTreeSet::new();
        for (relation_index, relation) in faction.relations.iter().enumerate() {
            let relation_path = format!("{path}.relations[{relation_index}]");
            if relation.target as usize >= factions.len() {
                return Err(FactionValidationError::new(
                    format!("{relation_path}.target"),
                    format!("unknown faction id {}", relation.target),
                ));
            }
            if !relation_targets.insert(relation.target) {
                return Err(FactionValidationError::new(
                    format!("{relation_path}.target"),
                    "duplicate relation target",
                ));
            }
            if !(-MAX_PROPAGATION_BP..=MAX_PROPAGATION_BP).contains(&relation.propagation_bp) {
                return Err(FactionValidationError::new(
                    format!("{relation_path}.propagation_bp"),
                    "propagation_bp must be in [-10000, 10000]",
                ));
            }
        }
    }
    Ok(())
}

/// Apply a signed price modifier and clamp to commodity bounds using integer
/// arithmetic and round-half-away-from-zero semantics.
fn adjusted_price(
    base_price: u64,
    delta_bp: i32,
    is_buy: bool,
    min_price: u64,
    max_price: u64,
) -> u64 {
    let multiplier = if is_buy {
        i128::from(BASIS_POINTS) + i128::from(delta_bp)
    } else {
        i128::from(BASIS_POINTS) - i128::from(delta_bp)
    };
    let numerator = i128::from(base_price) * multiplier;
    let rounded = round_half_away(numerator, i128::from(BASIS_POINTS));
    rounded.clamp(i128::from(min_price), i128::from(max_price)) as u64
}

/// Apply standing to cached base prices without modifying those cached prices.
///
/// Buy uses `base * (10000 + delta_bp) / 10000`; sell uses
/// `base * (10000 - delta_bp) / 10000`. Both results are rounded half away
/// from zero and clamped to `[min_price, max_price]`.
pub fn adjusted_prices(
    base_buy_price: u64,
    base_sell_price: u64,
    min_price: u64,
    max_price: u64,
    delta_bp: i32,
) -> Result<(u64, u64), TradeError> {
    if min_price > max_price {
        return Err(TradeError::InvalidPriceBounds {
            min_price,
            max_price,
        });
    }
    Ok((
        adjusted_price(base_buy_price, delta_bp, true, min_price, max_price),
        adjusted_price(base_sell_price, delta_bp, false, min_price, max_price),
    ))
}

/// Round a signed rational to the nearest integer, with ties away from zero.
/// All callers use bounded i32/i64-derived numerators, so the unsigned
/// magnitude conversion cannot overflow.
fn round_half_away(numerator: i128, denominator: i128) -> i128 {
    debug_assert!(denominator > 0);
    let negative = numerator < 0;
    let magnitude = numerator.unsigned_abs();
    let denominator = denominator as u128;
    let quotient = magnitude / denominator;
    let remainder = magnitude % denominator;
    let rounded = if remainder * 2 >= denominator {
        quotient + 1
    } else {
        quotient
    } as i128;
    if negative { -rounded } else { rounded }
}

/// Compute a depth-one propagation delta from the stored, clamped change.
fn propagation_delta(stored_delta: i32, propagation_bp: i32) -> i32 {
    let numerator = i128::from(stored_delta) * i128::from(propagation_bp);
    round_half_away(numerator, i128::from(BASIS_POINTS))
        .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}

fn clamped_add(value: i32, delta: i32) -> i32 {
    (i64::from(value) + i64::from(delta))
        .clamp(i64::from(MIN_REPUTATION), i64::from(MAX_REPUTATION)) as i32
}

/// Owns immutable faction definitions and the single mutable reputation writer.
///
/// Events are applied in the order supplied; this method never sorts by step or
/// sequence number. Duplicate source sequence numbers and unknown factions are
/// deterministic no-ops with warnings. Propagation is emitted directly, never
/// fed back through [`FactionManager::apply_delta`], so it is depth one only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactionManager {
    factions: Vec<Faction>,
    state: ReputationState,
    seen_sequences: BTreeSet<u64>,
    events: Vec<FactionEvent>,
    warnings: Vec<String>,
}

impl Default for FactionManager {
    fn default() -> Self {
        Self {
            factions: Vec::new(),
            state: ReputationState::default(),
            seen_sequences: BTreeSet::new(),
            events: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

impl FactionManager {
    /// Construct a manager and initialize every faction to its default scalar.
    pub fn new(
        factions: impl IntoIterator<Item = Faction>,
    ) -> Result<Self, FactionValidationError> {
        let factions: Vec<Faction> = factions.into_iter().collect();
        validate_factions(&factions)?;
        let mut state = ReputationState::default();
        for faction in &factions {
            state.set(faction.id, faction.default_reputation);
        }
        Ok(Self {
            factions,
            state,
            seen_sequences: BTreeSet::new(),
            events: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// Restore scalar state while initializing newly added factions from their
    /// defaults. Unknown saved faction IDs are typed validation errors.
    pub fn with_state(
        factions: impl IntoIterator<Item = Faction>,
        state: ReputationState,
    ) -> Result<Self, FactionValidationError> {
        let mut manager = Self::new(factions)?;
        for (&faction_id, &value) in state.values() {
            if faction_id as usize >= manager.factions.len() {
                return Err(FactionValidationError::new(
                    "reputation",
                    format!("unknown faction id {faction_id} in saved state"),
                ));
            }
            manager.state.set(faction_id, value);
        }
        Ok(manager)
    }

    pub fn factions(&self) -> &[Faction] {
        &self.factions
    }

    pub fn faction(&self, faction_id: FactionId) -> Option<&Faction> {
        self.factions.get(faction_id as usize)
    }

    pub fn state(&self) -> &ReputationState {
        &self.state
    }

    pub fn reputation(&self, faction_id: FactionId) -> Option<i32> {
        self.state.get(faction_id)
    }

    /// Read the band derived from the current scalar and this faction's bands.
    pub fn band(&self, faction_id: FactionId) -> Option<ReputationBand> {
        let faction = self.faction(faction_id)?;
        let reputation = self.state.get(faction_id)?;
        Some(faction.band_for(reputation))
    }

    pub fn standing_effects(&self, faction_id: FactionId) -> Option<&StandingEffects> {
        let faction = self.faction(faction_id)?;
        let band = self.band(faction_id)?;
        faction.effects.get(&band)
    }

    pub fn docking_permission(&self, faction_id: FactionId) -> Option<DockingPermission> {
        self.standing_effects(faction_id)
            .map(|effects| effects.docking)
    }

    /// Check docking at request time. A refusal emits `DockingDenied`; it does
    /// not touch any physics or attachment state.
    pub fn request_docking(
        &mut self,
        faction_id: FactionId,
    ) -> Result<DockingDecision, FactionError> {
        let (band, permission) = {
            let faction = self
                .factions
                .get(faction_id as usize)
                .ok_or(FactionError::UnknownFaction(faction_id))?;
            let reputation = self
                .state
                .get(faction_id)
                .ok_or(FactionError::UnknownFaction(faction_id))?;
            let band = faction.band_for(reputation);
            let permission = faction
                .effects
                .get(&band)
                .expect("validated faction effects")
                .docking;
            (band, permission)
        };

        if permission == DockingPermission::Refused {
            self.events.push(FactionEvent::DockingDenied(DockingDenied {
                faction_id,
                band,
            }));
        }
        Ok(DockingDecision {
            faction_id,
            band,
            permission,
        })
    }

    /// Evaluate NPC-ship aggression from the band at spawn/engage time.
    pub fn attacks_on_sight(&self, faction_id: FactionId) -> Option<bool> {
        let faction = self.faction(faction_id)?;
        let band = self.band(faction_id)?;
        Some(faction.aggression.attacks_on_sight(band))
    }

    /// Quote a trade using the current band, leaving cached/base prices unchanged.
    pub fn quote_trade(
        &self,
        faction_id: FactionId,
        base_buy_price: u64,
        base_sell_price: u64,
        min_price: u64,
        max_price: u64,
    ) -> Result<TradeQuote, TradeError> {
        let band = self
            .band(faction_id)
            .ok_or(TradeError::UnknownFaction(faction_id))?;
        let effects = self
            .standing_effects(faction_id)
            .expect("validated faction effects");
        let trade_bp = effects
            .trade_bp
            .ok_or(TradeError::Refused { faction_id, band })?;
        let (buy_price, sell_price) = adjusted_prices(
            base_buy_price,
            base_sell_price,
            min_price,
            max_price,
            trade_bp,
        )?;
        Ok(TradeQuote {
            faction_id,
            band,
            buy_price,
            sell_price,
            trade_bp,
        })
    }

    /// Apply one typed delta. Returns `false` for a duplicate, unknown faction,
    /// or an attempt to inject the reserved propagation cause.
    pub fn apply_delta(&mut self, delta: ReputationDelta) -> bool {
        if !self.seen_sequences.insert(delta.source_seq) {
            self.warnings.push(format!(
                "duplicate reputation delta source_seq={}",
                delta.source_seq
            ));
            return false;
        }
        if delta.cause == ReputationCause::Propagation {
            self.warnings.push(format!(
                "propagation cause is reserved for source_seq={}",
                delta.source_seq
            ));
            return false;
        }

        let faction_index = delta.faction_id as usize;
        if faction_index >= self.factions.len() {
            self.warnings.push(format!(
                "unknown faction id {} in reputation delta source_seq={}",
                delta.faction_id, delta.source_seq
            ));
            return false;
        }

        let faction_id = delta.faction_id;
        let relations = self.factions[faction_index].relations.clone();
        let from = self
            .state
            .get(faction_id)
            .expect("initialized faction reputation");
        let band_from = self.factions[faction_index].band_for(from);
        let to = clamped_add(from, delta.delta);
        self.state.set(faction_id, to);

        // Propagation uses the stored change after clamping, not the raw request.
        let stored_delta = to - from;
        if stored_delta == 0 {
            return true;
        }
        let band_to = self.factions[faction_index].band_for(to);
        self.events
            .push(FactionEvent::ReputationChanged(ReputationChanged {
                faction_id,
                from,
                to,
                band_from,
                band_to,
                cause: delta.cause,
                propagated_from: None,
                source_seq: delta.source_seq,
                step_count: delta.step_count,
            }));

        // Definition-file order is authoritative. These writes deliberately do
        // not call apply_delta, which truncates propagation at depth one.
        for relation in relations {
            let prop_delta = propagation_delta(stored_delta, relation.propagation_bp);
            if prop_delta == 0 {
                continue;
            }
            let target_id = relation.target;
            let target_index = target_id as usize;
            let target_from = self
                .state
                .get(target_id)
                .expect("initialized faction reputation");
            let target_to = clamped_add(target_from, prop_delta);
            if target_to == target_from {
                continue;
            }
            let target_band_from = self.factions[target_index].band_for(target_from);
            self.state.set(target_id, target_to);
            let target_band_to = self.factions[target_index].band_for(target_to);
            self.events
                .push(FactionEvent::ReputationChanged(ReputationChanged {
                    faction_id: target_id,
                    from: target_from,
                    to: target_to,
                    band_from: target_band_from,
                    band_to: target_band_to,
                    cause: ReputationCause::Propagation,
                    propagated_from: Some(faction_id),
                    source_seq: delta.source_seq,
                    step_count: delta.step_count,
                }));
        }
        true
    }

    /// Alias for adapters which use singular event-handler terminology.
    pub fn apply_event(&mut self, delta: ReputationDelta) -> bool {
        self.apply_delta(delta)
    }

    /// Apply an event log in emission order, without reordering or batching.
    pub fn apply_events(&mut self, events: impl IntoIterator<Item = ReputationDelta>) {
        for event in events {
            self.apply_delta(event);
        }
    }

    pub fn events(&self) -> &[FactionEvent] {
        &self.events
    }

    pub fn drain_events(&mut self) -> Vec<FactionEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn drain_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(faction_id: FactionId, amount: i32, source_seq: u64) -> ReputationDelta {
        ReputationDelta::new(faction_id, amount, ReputationCause::Manual, source_seq)
    }

    fn test_manager() -> FactionManager {
        let mut a = Faction::new(0, "A", 0);
        a.relations.push(FactionRelation::new(1, 5_000));
        let mut b = Faction::new(1, "B", 0);
        // This relation must not be reached by A's propagated change.
        b.relations.push(FactionRelation::new(2, 10_000));
        FactionManager::new(vec![a, b, Faction::new(2, "C", 0)]).unwrap()
    }

    #[test]
    fn canonical_band_boundaries_are_exact() {
        let cases = [
            (-100, ReputationBand::Hostile),
            (-41, ReputationBand::Hostile),
            (-40, ReputationBand::Wary),
            (-11, ReputationBand::Wary),
            (-10, ReputationBand::Neutral),
            (9, ReputationBand::Neutral),
            (10, ReputationBand::Trusted),
            (39, ReputationBand::Trusted),
            (40, ReputationBand::Ally),
            (100, ReputationBand::Ally),
        ];
        for (value, expected) in cases {
            assert_eq!(band_for_reputation(value), expected, "value {value}");
            assert_eq!(Faction::new(0, "A", 0).band_for(value), expected);
        }
        assert_eq!(band_for_reputation(-1_000), ReputationBand::Hostile);
        assert_eq!(band_for_reputation(1_000), ReputationBand::Ally);
    }

    #[test]
    fn scalar_writes_are_clamped_and_bands_are_derived() {
        let mut state = ReputationState::default();
        state.set(0, 1_000);
        assert_eq!(state.get(0), Some(100));
        state.set(0, -1_000);
        assert_eq!(state.get(0), Some(-100));

        let mut manager = FactionManager::new(vec![Faction::new(0, "A", 0)]).unwrap();
        assert!(manager.apply_delta(delta(0, 10, 1)));
        assert_eq!(manager.reputation(0), Some(10));
        assert_eq!(manager.band(0), Some(ReputationBand::Trusted));
        assert!(manager.apply_delta(delta(0, 1_000, 2)));
        assert_eq!(manager.reputation(0), Some(100));
        assert_eq!(manager.band(0), Some(ReputationBand::Ally));
        assert!(manager.apply_delta(delta(0, -1_000, 3)));
        assert_eq!(manager.reputation(0), Some(-100));
        assert_eq!(manager.band(0), Some(ReputationBand::Hostile));
    }

    #[test]
    fn events_carry_scalar_and_band_transitions() {
        let mut manager = FactionManager::new(vec![Faction::new(0, "A", 0)]).unwrap();
        assert!(manager.apply_delta(delta(0, 10, 7).with_step_count(42)));
        let events = manager.drain_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            FactionEvent::ReputationChanged(change) => {
                assert_eq!(change.faction_id, 0);
                assert_eq!((change.from, change.to), (0, 10));
                assert_eq!(change.band_from, ReputationBand::Neutral);
                assert_eq!(change.band_to, ReputationBand::Trusted);
                assert_eq!(change.cause, ReputationCause::Manual);
                assert_eq!(change.propagated_from, None);
                assert_eq!(change.source_seq, 7);
                assert_eq!(change.step_count, 42);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn duplicate_and_unknown_deltas_are_deterministic_noops() {
        let mut manager = FactionManager::new(vec![Faction::new(0, "A", 0)]).unwrap();
        let event = delta(0, 10, 1);
        assert!(manager.apply_delta(event.clone()));
        assert!(!manager.apply_delta(event));
        assert!(!manager.apply_delta(delta(99, 10, 2)));
        assert_eq!(manager.reputation(0), Some(10));
        assert_eq!(manager.reputation(99), None);
        assert_eq!(manager.warnings().len(), 2);
        assert_eq!(manager.drain_events().len(), 1);
    }

    #[test]
    fn propagation_is_damped_ordered_and_depth_one() {
        let mut manager = test_manager();
        assert!(manager.apply_delta(delta(0, 10, 1)));
        assert_eq!(manager.reputation(0), Some(10));
        assert_eq!(manager.reputation(1), Some(5));
        assert_eq!(manager.reputation(2), Some(0));

        let events = manager.drain_events();
        assert_eq!(events.len(), 2);
        let ids: Vec<FactionId> = events
            .iter()
            .map(|event| match event {
                FactionEvent::ReputationChanged(change) => change.faction_id,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect();
        assert_eq!(ids, vec![0, 1]);
        match &events[1] {
            FactionEvent::ReputationChanged(change) => {
                assert_eq!(change.cause, ReputationCause::Propagation);
                assert_eq!(change.propagated_from, Some(0));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn propagation_rounds_half_away_and_uses_stored_change() {
        let mut negative_a = Faction::new(0, "A", 0);
        negative_a.relations.push(FactionRelation::new(1, 5_000));
        let mut negative = FactionManager::new(vec![negative_a, Faction::new(1, "B", 0)]).unwrap();
        negative.apply_delta(delta(0, -1, 1));
        assert_eq!(negative.reputation(0), Some(-1));
        assert_eq!(negative.reputation(1), Some(-1));

        let mut clamped_a = Faction::new(0, "A", 99);
        clamped_a.relations.push(FactionRelation::new(1, 10_000));
        let mut clamped = FactionManager::new(vec![clamped_a, Faction::new(1, "B", 0)]).unwrap();
        clamped.apply_delta(delta(0, 5, 1));
        assert_eq!(clamped.reputation(0), Some(100));
        // Only the stored +1 propagates, rather than the requested +5.
        assert_eq!(clamped.reputation(1), Some(1));
        assert_eq!(clamped.drain_events().len(), 2);

        // A saturated source stores zero and propagates nothing.
        clamped.apply_delta(delta(0, 5, 2));
        assert_eq!(clamped.reputation(0), Some(100));
        assert_eq!(clamped.reputation(1), Some(1));
        assert!(clamped.drain_events().is_empty());
    }

    #[test]
    fn relation_definition_order_controls_event_order() {
        let mut a = Faction::new(0, "A", 0);
        a.relations = vec![
            FactionRelation::new(2, 10_000),
            FactionRelation::new(1, 10_000),
        ];
        let mut manager =
            FactionManager::new(vec![a, Faction::new(1, "B", 0), Faction::new(2, "C", 0)]).unwrap();
        manager.apply_delta(delta(0, 10, 1));
        let ids: Vec<FactionId> = manager
            .drain_events()
            .iter()
            .map(|event| match event {
                FactionEvent::ReputationChanged(change) => change.faction_id,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect();
        assert_eq!(ids, vec![0, 2, 1]);
    }

    #[test]
    fn replaying_the_same_event_log_reproduces_state_and_events() {
        let log = vec![
            delta(0, 10, 1),
            delta(1, -3, 2),
            delta(0, 4, 3),
            delta(2, 20, 4),
        ];
        let mut first = test_manager();
        let mut second = test_manager();
        first.apply_events(log.clone());
        second.apply_events(log);
        assert_eq!(first.state(), second.state());
        assert_eq!(first.drain_events(), second.drain_events());
    }

    #[test]
    fn standing_modifies_prices_at_trade_time_and_clamps() {
        let wary = FactionManager::new(vec![Faction::new(0, "A", -20)]).unwrap();
        let quote = wary.quote_trade(0, 100, 100, 0, 1_000).unwrap();
        assert_eq!(quote.band, ReputationBand::Wary);
        assert_eq!(quote.trade_bp, 1_000);
        assert_eq!((quote.buy_price, quote.sell_price), (110, 90));

        let trusted = FactionManager::new(vec![Faction::new(0, "A", 20)]).unwrap();
        let quote = trusted.quote_trade(0, 100, 100, 0, 1_000).unwrap();
        assert_eq!((quote.buy_price, quote.sell_price), (95, 105));

        // 5.5 rounds to 6 and 4.5 rounds to 5 (half away from zero).
        assert_eq!(adjusted_prices(5, 5, 0, 100, 1_000).unwrap(), (6, 5));
        // Standing is applied before the commodity's hard price clamps.
        assert_eq!(
            adjusted_prices(100, 100, 95, 105, -1_000).unwrap(),
            (95, 105)
        );
        assert!(adjusted_prices(1, 1, 10, 1, 0).is_err());
    }

    #[test]
    fn hostile_trade_and_docking_are_refused_at_the_gate() {
        let mut manager = FactionManager::new(vec![Faction::new(0, "A", -50)]).unwrap();
        assert!(matches!(
            manager.quote_trade(0, 100, 100, 0, 1_000),
            Err(TradeError::Refused {
                faction_id: 0,
                band: ReputationBand::Hostile
            })
        ));
        let decision = manager.request_docking(0).unwrap();
        assert!(!decision.is_allowed());
        assert_eq!(decision.permission, DockingPermission::Refused);
        assert!(matches!(
            manager.drain_events().as_slice(),
            [FactionEvent::DockingDenied(DockingDenied {
                faction_id: 0,
                band: ReputationBand::Hostile
            })]
        ));

        // A later event can move the faction out of hostile; docking is then
        // allowed without any stored permission flag.
        manager.apply_delta(delta(0, 20, 1));
        assert_eq!(manager.drain_events().len(), 1);
        assert!(manager.request_docking(0).unwrap().is_allowed());
        assert!(manager.drain_events().is_empty());
    }

    #[test]
    fn custom_band_thresholds_are_used_without_storing_band_state() {
        let faction = Faction::new(0, "A", 0).with_bands(vec![
            BandDefinition::new(ReputationBand::Hostile, -100, -40),
            BandDefinition::new(ReputationBand::Wary, -40, -10),
            BandDefinition::new(ReputationBand::Neutral, -10, 20),
            BandDefinition::new(ReputationBand::Trusted, 20, 40),
            BandDefinition::new(ReputationBand::Ally, 40, 101),
        ]);
        let mut manager = FactionManager::new(vec![faction]).unwrap();
        manager.apply_delta(delta(0, 10, 1));
        assert_eq!(manager.reputation(0), Some(10));
        assert_eq!(manager.band(0), Some(ReputationBand::Neutral));
        assert_eq!(band_for_reputation(10), ReputationBand::Trusted);
    }

    #[test]
    fn saved_state_is_clamped_and_unknown_ids_are_rejected() {
        let state = ReputationState::from_values(BTreeMap::from([(0, 500), (1, -500)]));
        let manager = FactionManager::with_state(
            vec![Faction::new(0, "A", 0), Faction::new(1, "B", 0)],
            state,
        )
        .unwrap();
        assert_eq!(manager.reputation(0), Some(100));
        assert_eq!(manager.reputation(1), Some(-100));

        let unknown = ReputationState::from_values(BTreeMap::from([(9, 0)]));
        assert!(FactionManager::with_state(vec![Faction::new(0, "A", 0)], unknown).is_err());
    }

    #[test]
    fn content_validation_rejects_bad_definitions() {
        assert!(FactionManager::new(vec![Faction::new(1, "bad", 0)]).is_err());

        let mut bad_default = Faction::new(0, "bad", 0);
        bad_default.default_reputation = 101;
        assert!(FactionManager::new(vec![bad_default]).is_err());

        let mut missing_effects = Faction::new(0, "bad", 0);
        missing_effects.effects.remove(&ReputationBand::Neutral);
        assert!(FactionManager::new(vec![missing_effects]).is_err());

        let mut dangling_relation = Faction::new(0, "bad", 0);
        dangling_relation
            .relations
            .push(FactionRelation::new(1, 5_000));
        assert!(FactionManager::new(vec![dangling_relation]).is_err());

        let mut bad_bands = Faction::new(0, "bad", 0);
        bad_bands.bands[1] = BandDefinition::new(ReputationBand::Wary, -39, -10);
        assert!(FactionManager::new(vec![bad_bands]).is_err());
    }
}
