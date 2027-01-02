//! Deterministic NPC behaviour core.
//!
//! The selector is evaluated in strict priority order:
//! `Safety > Flee > Combat > Mission > Hold`. Each selected branch has its
//! own execution sub-FSM. Mission progress is retained while a higher
//! priority branch preempts it, but mission execution restarts at its initial
//! sub-state when the mission becomes eligible again.
//!
//! This module deliberately contains no physics integration or guidance
//! solver. An adapter consumes [`NpcDecision`] and the mission target and
//! uses the shared guidance layer to produce the actual ship intent.
//!
//! Events are supplied in authoritative simulation order. All timers are
//! integer substep counts derived from `step_count`; the only randomness is
//! the per-NPC integer RNG stored in [`NpcState`]. There is no wall clock,
//! HashMap iteration, or unseeded randomness in this module.

use serde::{Deserialize, Serialize};
use stellar_engine::physics::BodyId;

/// Top-level behaviour selector, ordered by preemption priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Behaviour {
    Safety,
    Flee,
    Combat,
    Mission,
    Hold,
}

/// Why the safety branch latched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetyCause {
    Contact(BodyId),
    WellCapture,
    TargetLost(BodyId),
}

/// Safety execution states. `Abort` remains latched until `SafetyEvent::Cleared`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetyPhase {
    Abort,
    Hold,
}

/// Flee execution states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FleePhase {
    Assess,
    Escape,
    Break,
    Hold,
}

/// Combat engagement states. Weapons are intentionally not modelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CombatPhase {
    Detect,
    Acquire,
    Intercept,
    Engage,
    BreakOff,
}

/// Patrol sub-FSM states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatrolPhase {
    Orbit,
    Advance,
    Scan,
}

/// Trade route sub-FSM states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradePhase {
    SelectDestination,
    Dock,
    Load,
    Unload,
    Undock,
    Transfer,
    Complete,
}

/// Escort sub-FSM states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EscortPhase {
    FormUp,
    Formation,
    LeadLost,
    Hold,
}

/// The current leaf of the active mission sub-FSM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionPhase {
    Patrol(PatrolPhase),
    Trade(TradePhase),
    Escort(EscortPhase),
}

/// Execution state corresponding to the selected top-level branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionState {
    Safety(SafetyPhase),
    Flee(FleePhase),
    Combat(CombatPhase),
    Mission(MissionPhase),
    Hold,
}

/// Safety signals emitted by the physics/docking adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetyEvent {
    Contact(BodyId),
    WellCapture,
    TargetLost(BodyId),
    Cleared,
}

/// Flee signals emitted by the simulation adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FleeEvent {
    Threat(BodyId),
    Assessed,
    EscapeEstablished,
    ThreatCleared(BodyId),
}

/// Combat signals emitted by the simulation adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CombatEvent {
    Hostile(BodyId),
    TargetAcquired,
    Intercepted,
    Engaged,
    TargetCleared(BodyId),
}

/// Mission progress signals. These are consumed only while Mission is selected,
/// except for `MissionComplete`, which is latched even during preemption.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionEvent {
    PhaseReached,
    ScanComplete,
    Docked,
    Undocked,
    TransferComplete,
    LoadComplete,
    UnloadComplete,
    FormationAcquired,
    LeadLost,
    LeadReacquired,
    MissionComplete,
}

/// One authoritative simulation event for an NPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimEvent {
    Safety(SafetyEvent),
    Flee(FleeEvent),
    Combat(CombatEvent),
    Mission(MissionEvent),
}

/// A single cargo manifest entry. Cargo has no physics effect in this core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cargo {
    pub good_id: u64,
    pub quantity: u32,
}

/// Patrol mission definition. Phase points are identified by integer phase
/// indices around `anchor`; no stale Cartesian waypoints are stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatrolMission {
    pub anchor: BodyId,
    pub phase_count: u32,
    pub scan_steps: u32,
}

impl PatrolMission {
    pub fn new(anchor: BodyId, phase_count: u32) -> Self {
        Self {
            anchor,
            phase_count,
            scan_steps: 0,
        }
    }
}

/// Trade mission definition. The route should alternate loading and unloading
/// stops. Destination choice uses the NPC's seeded RNG over this fixed list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeMission {
    pub route: Vec<BodyId>,
    pub cargo: Vec<Cargo>,
    pub dwell_steps: u32,
}

impl TradeMission {
    pub fn new(route: Vec<BodyId>, cargo: Vec<Cargo>) -> Self {
        Self {
            route,
            cargo,
            dwell_steps: 1,
        }
    }
}

/// Escort mission definition. Formation guidance is supplied by the adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscortMission {
    pub lead: BodyId,
}

impl EscortMission {
    pub fn new(lead: BodyId) -> Self {
        Self { lead }
    }
}

/// The three supported mission definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionDefinition {
    Patrol(PatrolMission),
    Trade(TradeMission),
    Escort(EscortMission),
}

impl MissionDefinition {
    pub fn kind(&self) -> MissionKind {
        match self {
            Self::Patrol(_) => MissionKind::Patrol,
            Self::Trade(_) => MissionKind::Trade,
            Self::Escort(_) => MissionKind::Escort,
        }
    }
}

/// Mission category, useful for snapshot/debug dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionKind {
    Patrol,
    Trade,
    Escort,
}

/// Timing configuration shared by the selector and mission sub-FSMs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcConfig {
    pub mission: Option<MissionDefinition>,
    /// Integer substeps to remain in Flee/Hold after the threat clears.
    pub flee_clear_dwell_steps: u32,
    /// Integer substeps to remain in Combat/BreakOff after the target clears.
    pub combat_clear_dwell_steps: u32,
    /// Integer substeps before an unacquired lead sends Escort to Hold.
    pub escort_lost_steps: u32,
}

impl Default for NpcConfig {
    fn default() -> Self {
        Self {
            mission: None,
            flee_clear_dwell_steps: 3,
            combat_clear_dwell_steps: 3,
            escort_lost_steps: 5,
        }
    }
}

/// Snapshot-local patrol progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatrolRuntime {
    pub phase: PatrolPhase,
    pub phase_index: u32,
    pub scan_started_step: Option<u64>,
}

/// Snapshot-local trade progress and cargo payload state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeRuntime {
    pub phase: TradePhase,
    pub route_index: Option<usize>,
    pub cargo: Vec<Cargo>,
    /// Cargo is a manifest in this core; this flag records whether the current
    /// load/unload dwell has completed. It is changed exactly once per dwell.
    pub cargo_loaded: bool,
    pub dwell_started_step: Option<u64>,
}

/// Snapshot-local escort progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscortRuntime {
    pub phase: EscortPhase,
    pub lead_lost_started_step: Option<u64>,
}

/// Persistent mission sub-FSM state. It survives higher-priority preemption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionRuntime {
    Patrol(PatrolRuntime),
    Trade(TradeRuntime),
    Escort(EscortRuntime),
}

impl MissionRuntime {
    fn new(definition: &MissionDefinition) -> Self {
        match definition {
            MissionDefinition::Patrol(_) => Self::Patrol(PatrolRuntime {
                phase: PatrolPhase::Orbit,
                phase_index: 0,
                scan_started_step: None,
            }),
            MissionDefinition::Trade(definition) => Self::Trade(TradeRuntime {
                phase: TradePhase::SelectDestination,
                route_index: None,
                cargo: definition.cargo.clone(),
                cargo_loaded: false,
                dwell_started_step: None,
            }),
            MissionDefinition::Escort(_) => Self::Escort(EscortRuntime {
                phase: EscortPhase::FormUp,
                lead_lost_started_step: None,
            }),
        }
    }

    pub fn kind(&self) -> MissionKind {
        match self {
            Self::Patrol(_) => MissionKind::Patrol,
            Self::Trade(_) => MissionKind::Trade,
            Self::Escort(_) => MissionKind::Escort,
        }
    }

    pub fn phase(&self) -> MissionPhase {
        match self {
            Self::Patrol(runtime) => MissionPhase::Patrol(runtime.phase),
            Self::Trade(runtime) => MissionPhase::Trade(runtime.phase),
            Self::Escort(runtime) => MissionPhase::Escort(runtime.phase),
        }
    }

    /// Restart execution after preemption without discarding route, phase, or
    /// cargo progress. In particular, trade re-selects instead of resuming a
    /// stale dock/transfer leg.
    fn reset_for_resume(&mut self) -> MissionPhase {
        match self {
            Self::Patrol(runtime) => {
                runtime.phase = PatrolPhase::Orbit;
                runtime.scan_started_step = None;
            }
            Self::Trade(runtime) => {
                runtime.phase = TradePhase::SelectDestination;
                runtime.dwell_started_step = None;
            }
            Self::Escort(runtime) => {
                runtime.phase = EscortPhase::FormUp;
                runtime.lead_lost_started_step = None;
            }
        }
        self.phase()
    }

    fn target(&self, definition: &MissionDefinition) -> Option<BodyId> {
        match (self, definition) {
            (Self::Patrol(_), MissionDefinition::Patrol(definition)) => Some(definition.anchor),
            (Self::Trade(runtime), MissionDefinition::Trade(definition)) => runtime
                .route_index
                .and_then(|index| definition.route.get(index))
                .copied(),
            (Self::Escort(_), MissionDefinition::Escort(definition)) => Some(definition.lead),
            _ => None,
        }
    }

    fn tick(
        &mut self,
        definition: &MissionDefinition,
        config: &NpcConfig,
        step_count: u64,
        rng_state: &mut u64,
    ) -> MissionTick {
        match self {
            Self::Patrol(runtime) => {
                let MissionDefinition::Patrol(definition) = definition else {
                    return MissionTick::Complete;
                };
                if definition.phase_count == 0 {
                    return MissionTick::Complete;
                }
                if runtime.phase == PatrolPhase::Scan {
                    if let Some(started) = runtime.scan_started_step {
                        let elapsed = step_count.saturating_sub(started);
                        if elapsed >= u64::from(definition.scan_steps)
                            && !advance_patrol(runtime, definition.phase_count)
                        {
                            return MissionTick::Complete;
                        }
                    }
                }
                MissionTick::Continue(MissionPhase::Patrol(runtime.phase))
            }
            Self::Trade(runtime) => {
                let MissionDefinition::Trade(definition) = definition else {
                    return MissionTick::Complete;
                };
                if definition.route.is_empty() {
                    runtime.phase = TradePhase::Complete;
                    return MissionTick::Complete;
                }
                match runtime.phase {
                    TradePhase::SelectDestination => {
                        select_trade_destination(runtime, &definition.route, rng_state);
                    }
                    TradePhase::Load | TradePhase::Unload => {
                        if let Some(started) = runtime.dwell_started_step {
                            let elapsed = step_count.saturating_sub(started);
                            if elapsed >= u64::from(definition.dwell_steps) {
                                complete_trade_dwell(runtime);
                            }
                        }
                    }
                    TradePhase::Complete => return MissionTick::Complete,
                    _ => {}
                }
                if runtime.phase == TradePhase::Complete {
                    MissionTick::Complete
                } else {
                    MissionTick::Continue(MissionPhase::Trade(runtime.phase))
                }
            }
            Self::Escort(runtime) => {
                let MissionDefinition::Escort(_) = definition else {
                    return MissionTick::Complete;
                };
                if runtime.phase == EscortPhase::LeadLost {
                    if let Some(started) = runtime.lead_lost_started_step {
                        let elapsed = step_count.saturating_sub(started);
                        if elapsed >= u64::from(config.escort_lost_steps) {
                            runtime.phase = EscortPhase::Hold;
                            runtime.lead_lost_started_step = None;
                        }
                    }
                }
                MissionTick::Continue(MissionPhase::Escort(runtime.phase))
            }
        }
    }

    fn handle_event(
        &mut self,
        event: MissionEvent,
        definition: &MissionDefinition,
        step_count: u64,
    ) -> MissionTick {
        if event == MissionEvent::MissionComplete {
            return MissionTick::Complete;
        }
        match self {
            Self::Patrol(runtime) => {
                let MissionDefinition::Patrol(definition) = definition else {
                    return MissionTick::Complete;
                };
                match event {
                    MissionEvent::PhaseReached => match runtime.phase {
                        PatrolPhase::Orbit => runtime.phase = PatrolPhase::Advance,
                        PatrolPhase::Advance => {
                            runtime.phase = PatrolPhase::Scan;
                            runtime.scan_started_step = Some(step_count);
                        }
                        PatrolPhase::Scan => {}
                    },
                    MissionEvent::ScanComplete if runtime.phase == PatrolPhase::Scan => {
                        if !advance_patrol(runtime, definition.phase_count) {
                            return MissionTick::Complete;
                        }
                    }
                    _ => {}
                }
                MissionTick::Continue(MissionPhase::Patrol(runtime.phase))
            }
            Self::Trade(runtime) => {
                let MissionDefinition::Trade(definition) = definition else {
                    return MissionTick::Complete;
                };
                if definition.route.is_empty() {
                    runtime.phase = TradePhase::Complete;
                    return MissionTick::Complete;
                }
                match event {
                    MissionEvent::Docked if runtime.phase == TradePhase::Dock => {
                        let Some(index) = runtime.route_index else {
                            return MissionTick::Complete;
                        };
                        runtime.phase = if index % 2 == 0 {
                            TradePhase::Load
                        } else {
                            TradePhase::Unload
                        };
                        runtime.dwell_started_step = Some(step_count);
                    }
                    MissionEvent::LoadComplete if runtime.phase == TradePhase::Load => {
                        complete_trade_dwell(runtime);
                    }
                    MissionEvent::UnloadComplete if runtime.phase == TradePhase::Unload => {
                        complete_trade_dwell(runtime);
                    }
                    MissionEvent::Undocked if runtime.phase == TradePhase::Undock => {
                        runtime.phase = TradePhase::Transfer;
                    }
                    MissionEvent::TransferComplete if runtime.phase == TradePhase::Transfer => {
                        runtime.phase = TradePhase::SelectDestination;
                        runtime.dwell_started_step = None;
                    }
                    _ => {}
                }
                MissionTick::Continue(MissionPhase::Trade(runtime.phase))
            }
            Self::Escort(runtime) => {
                let MissionDefinition::Escort(_) = definition else {
                    return MissionTick::Complete;
                };
                match event {
                    MissionEvent::FormationAcquired if runtime.phase == EscortPhase::FormUp => {
                        runtime.phase = EscortPhase::Formation;
                    }
                    MissionEvent::LeadLost
                        if matches!(
                            runtime.phase,
                            EscortPhase::FormUp | EscortPhase::Formation
                        ) =>
                    {
                        runtime.phase = EscortPhase::LeadLost;
                        runtime.lead_lost_started_step = Some(step_count);
                    }
                    MissionEvent::LeadReacquired
                        if matches!(runtime.phase, EscortPhase::LeadLost | EscortPhase::Hold) =>
                    {
                        runtime.phase = EscortPhase::FormUp;
                        runtime.lead_lost_started_step = None;
                    }
                    _ => {}
                }
                MissionTick::Continue(MissionPhase::Escort(runtime.phase))
            }
        }
    }
}

/// Result of one mission tick. `Complete` means the mission should fall back to
/// Hold after any higher-priority branch has been considered.
enum MissionTick {
    Continue(MissionPhase),
    Complete,
}

fn advance_patrol(runtime: &mut PatrolRuntime, phase_count: u32) -> bool {
    if phase_count == 0 {
        return false;
    }
    runtime.phase_index = (runtime.phase_index + 1) % phase_count;
    runtime.phase = PatrolPhase::Orbit;
    runtime.scan_started_step = None;
    true
}

fn complete_trade_dwell(runtime: &mut TradeRuntime) {
    match runtime.phase {
        TradePhase::Load => runtime.cargo_loaded = true,
        TradePhase::Unload => runtime.cargo_loaded = false,
        _ => return,
    }
    runtime.phase = TradePhase::Undock;
    runtime.dwell_started_step = None;
}

fn select_trade_destination(runtime: &mut TradeRuntime, route: &[BodyId], rng_state: &mut u64) {
    if route.is_empty() {
        runtime.phase = TradePhase::Complete;
        runtime.route_index = None;
        return;
    }
    // One draw per selection, even for a one-stop route. The fixed route order
    // and integer arithmetic make the choice replayable.
    let draw = next_random(rng_state);
    let next = match runtime.route_index {
        Some(current) if route.len() > 1 => {
            let offset = 1 + (draw % (route.len() as u64 - 1)) as usize;
            current.wrapping_add(offset) % route.len()
        }
        _ => (draw % route.len() as u64) as usize,
    };
    runtime.route_index = Some(next);
    runtime.phase = TradePhase::Dock;
    runtime.dwell_started_step = None;
}

/// Complete snapshot-local NPC state. All fields needed to continue after a
/// save/load are integer/ID/enum state; no transient intent is persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcState {
    pub ship_id: BodyId,
    pub selector: Behaviour,
    pub execution: ExecutionState,
    pub safety: Option<SafetyCause>,
    pub active_threat: Option<BodyId>,
    pub active_target: Option<BodyId>,
    pub state_entered_step: u64,
    pub rng_state: u64,
    pub mission: Option<MissionRuntime>,
    pub mission_complete: bool,
    pub flee_clear_started: Option<u64>,
    pub combat_clear_started: Option<u64>,
}

impl NpcState {
    pub fn new(ship_id: BodyId, master_seed: u64, mission: Option<MissionDefinition>) -> Self {
        Self::with_config(
            ship_id,
            master_seed,
            &NpcConfig {
                mission,
                ..NpcConfig::default()
            },
        )
    }

    pub fn with_config(ship_id: BodyId, master_seed: u64, config: &NpcConfig) -> Self {
        Self {
            ship_id,
            selector: Behaviour::Hold,
            execution: ExecutionState::Hold,
            safety: None,
            active_threat: None,
            active_target: None,
            state_entered_step: 0,
            rng_state: derive_rng_seed(master_seed, ship_id),
            mission: config.mission.as_ref().map(MissionRuntime::new),
            mission_complete: false,
            flee_clear_started: None,
            combat_clear_started: None,
        }
    }

    fn set_execution(&mut self, selector: Behaviour, execution: ExecutionState, step_count: u64) {
        if self.selector != selector || self.execution != execution {
            self.selector = selector;
            self.execution = execution;
            self.state_entered_step = step_count;
        }
    }

    fn enter_flee(&mut self, step_count: u64) {
        self.flee_clear_started = None;
        self.set_execution(
            Behaviour::Flee,
            ExecutionState::Flee(FleePhase::Assess),
            step_count,
        );
    }

    fn enter_combat(&mut self, step_count: u64) {
        self.combat_clear_started = None;
        self.set_execution(
            Behaviour::Combat,
            ExecutionState::Combat(CombatPhase::Detect),
            step_count,
        );
    }
}

/// Owns the immutable configuration and mutable snapshot state for one NPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpcController {
    pub config: NpcConfig,
    pub state: NpcState,
}

impl NpcController {
    pub fn new(ship_id: BodyId, master_seed: u64, mission: Option<MissionDefinition>) -> Self {
        Self::with_config(
            ship_id,
            master_seed,
            NpcConfig {
                mission,
                ..NpcConfig::default()
            },
        )
    }

    pub fn with_config(ship_id: BodyId, master_seed: u64, config: NpcConfig) -> Self {
        let state = NpcState::with_config(ship_id, master_seed, &config);
        Self { config, state }
    }

    /// Advance one authoritative simulation substep. Events must be ordered by
    /// their simulation sequence; the slice is consumed in that order.
    pub fn step(&mut self, step_count: u64, events: &[SimEvent]) -> NpcDecision {
        step_npc(&mut self.state, &self.config, step_count, events)
    }
}

/// The inspectable result of a behaviour decision. Guidance is intentionally
/// outside this core; `target` identifies the current branch's mission/tactical
/// reference for the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcDecision {
    pub behaviour: Behaviour,
    pub execution: ExecutionState,
    pub target: Option<BodyId>,
}

/// Derive a nonzero, per-NPC integer RNG state using integer arithmetic only.
pub fn derive_rng_seed(master_seed: u64, ship_id: BodyId) -> u64 {
    let mut state =
        master_seed ^ ship_id.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    if state == 0 {
        state = 0x9E37_79B9_7F4A_7C15;
    }
    state
}

/// xorshift64* with a zero-state guard. The state is stored in `NpcState`, so
/// one NPC's draws never affect another NPC's stream.
fn next_random(state: &mut u64) -> u64 {
    let mut value = *state;
    if value == 0 {
        value = 0x9E37_79B9_7F4A_7C15;
    }
    value ^= value >> 12;
    value ^= value << 25;
    value ^= value >> 27;
    *state = value;
    value.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

/// Pure transition entry point. The caller supplies the same config and event
/// sequence to reproduce the same state and decision stream.
pub fn step_npc(
    state: &mut NpcState,
    config: &NpcConfig,
    step_count: u64,
    events: &[SimEvent],
) -> NpcDecision {
    sync_mission(state, config);

    // Timers and priority are evaluated before consuming this substep's events.
    refresh_selector(state, config, step_count);
    mission_tick(state, config, step_count);

    for &event in events {
        ingest_event(state, event, step_count);
        refresh_selector(state, config, step_count);
        apply_event(state, config, event, step_count);
        refresh_selector(state, config, step_count);
        mission_tick(state, config, step_count);
    }

    refresh_selector(state, config, step_count);
    decision(state, config)
}

/// Keep a manually restored state consistent with its immutable mission config.
/// Changing mission kind starts a fresh runtime; callers should otherwise keep
/// a mission's definition stable for the lifetime of a controller.
fn sync_mission(state: &mut NpcState, config: &NpcConfig) {
    match config.mission.as_ref() {
        Some(definition) => {
            let replace = match state.mission.as_ref() {
                None => true,
                Some(runtime) => runtime.kind() != definition.kind(),
            };
            if replace {
                state.mission = Some(MissionRuntime::new(definition));
                state.mission_complete = false;
            }
        }
        None => {
            state.mission = None;
            state.mission_complete = true;
        }
    }
}

/// Apply the ordered priority guard table and explicit de-escalation dwell.
fn refresh_selector(state: &mut NpcState, config: &NpcConfig, step_count: u64) {
    // Safety is latched and wins from every execution state.
    if state.safety.is_some() {
        if state.selector != Behaviour::Safety
            || !matches!(state.execution, ExecutionState::Safety(_))
            || matches!(state.execution, ExecutionState::Safety(SafetyPhase::Hold))
        {
            state.set_execution(
                Behaviour::Safety,
                ExecutionState::Safety(SafetyPhase::Abort),
                step_count,
            );
        }
        return;
    }

    // Clearing safety produces one observable Hold step, then lower branches
    // are considered. This prevents an Abort -> Mission transition in one tick.
    if state.selector == Behaviour::Safety {
        match state.execution {
            ExecutionState::Safety(SafetyPhase::Abort) => {
                state.set_execution(
                    Behaviour::Safety,
                    ExecutionState::Safety(SafetyPhase::Hold),
                    step_count,
                );
                return;
            }
            ExecutionState::Safety(SafetyPhase::Hold) if state.state_entered_step == step_count => {
                return;
            }
            _ => state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count),
        }
    }

    // Flee wins over Combat and Mission while its threat is active.
    if state.active_threat.is_some() {
        if state.selector != Behaviour::Flee
            || !matches!(state.execution, ExecutionState::Flee(_))
            || matches!(state.execution, ExecutionState::Flee(FleePhase::Hold))
        {
            state.enter_flee(step_count);
        }
        return;
    }

    if state.selector == Behaviour::Flee {
        let expired = state.flee_clear_started.map_or(true, |started| {
            step_count.saturating_sub(started) >= u64::from(config.flee_clear_dwell_steps)
        });
        if expired {
            state.flee_clear_started = None;
            state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        } else {
            state.set_execution(
                Behaviour::Flee,
                ExecutionState::Flee(FleePhase::Hold),
                step_count,
            );
            return;
        }
    }

    // Combat wins over Mission while its target is active.
    if state.active_target.is_some() {
        if state.selector != Behaviour::Combat
            || !matches!(state.execution, ExecutionState::Combat(_))
            || matches!(
                state.execution,
                ExecutionState::Combat(CombatPhase::BreakOff)
            )
        {
            state.enter_combat(step_count);
        }
        return;
    }

    if state.selector == Behaviour::Combat {
        let expired = state.combat_clear_started.map_or(true, |started| {
            step_count.saturating_sub(started) >= u64::from(config.combat_clear_dwell_steps)
        });
        if expired {
            state.combat_clear_started = None;
            state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        } else {
            state.set_execution(
                Behaviour::Combat,
                ExecutionState::Combat(CombatPhase::BreakOff),
                step_count,
            );
            return;
        }
    }

    // Mission is below both tactical branches; Hold is the fallback.
    if state.mission_complete || state.mission.is_none() || config.mission.is_none() {
        state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        return;
    }
    if state.selector != Behaviour::Mission
        || !matches!(state.execution, ExecutionState::Mission(_))
    {
        let phase = state
            .mission
            .as_mut()
            .expect("mission checked above")
            .reset_for_resume();
        state.set_execution(
            Behaviour::Mission,
            ExecutionState::Mission(phase),
            step_count,
        );
    }
}

/// Consume trigger/latch events before applying phase-specific events. Lower
/// priority requests remain latched while a higher priority branch is active.
fn ingest_event(state: &mut NpcState, event: SimEvent, step_count: u64) {
    match event {
        SimEvent::Safety(SafetyEvent::Contact(other)) => {
            state.safety = Some(SafetyCause::Contact(other));
        }
        SimEvent::Safety(SafetyEvent::WellCapture) => {
            state.safety = Some(SafetyCause::WellCapture);
        }
        SimEvent::Safety(SafetyEvent::TargetLost(target)) => {
            state.safety = Some(SafetyCause::TargetLost(target));
        }
        SimEvent::Safety(SafetyEvent::Cleared) => state.safety = None,
        SimEvent::Flee(FleeEvent::Threat(threat)) => {
            state.active_threat = Some(threat);
            state.flee_clear_started = None;
        }
        SimEvent::Flee(FleeEvent::ThreatCleared(threat)) => {
            if state.active_threat == Some(threat) {
                state.active_threat = None;
                if state.selector == Behaviour::Flee && state.flee_clear_started.is_none() {
                    state.flee_clear_started = Some(step_count);
                }
            }
        }
        SimEvent::Combat(CombatEvent::Hostile(target)) => {
            state.active_target = Some(target);
            state.combat_clear_started = None;
        }
        SimEvent::Combat(CombatEvent::TargetCleared(target)) => {
            if state.active_target == Some(target) {
                state.active_target = None;
                if state.selector == Behaviour::Combat && state.combat_clear_started.is_none() {
                    state.combat_clear_started = Some(step_count);
                }
            }
        }
        SimEvent::Mission(MissionEvent::MissionComplete) => {
            state.mission_complete = true;
        }
        _ => {}
    }
}

/// Apply events that advance the currently selected execution sub-FSM.
fn apply_event(state: &mut NpcState, config: &NpcConfig, event: SimEvent, step_count: u64) {
    match event {
        SimEvent::Flee(FleeEvent::Assessed) => {
            if state.selector == Behaviour::Flee
                && state.active_threat.is_some()
                && state.flee_clear_started.is_none()
                && state.execution == ExecutionState::Flee(FleePhase::Assess)
            {
                state.set_execution(
                    Behaviour::Flee,
                    ExecutionState::Flee(FleePhase::Escape),
                    step_count,
                );
            }
        }
        SimEvent::Flee(FleeEvent::EscapeEstablished) => {
            if state.selector == Behaviour::Flee
                && state.execution == ExecutionState::Flee(FleePhase::Escape)
            {
                state.set_execution(
                    Behaviour::Flee,
                    ExecutionState::Flee(FleePhase::Break),
                    step_count,
                );
            }
        }
        SimEvent::Combat(CombatEvent::TargetAcquired) => {
            if state.selector == Behaviour::Combat
                && state.active_target.is_some()
                && state.execution == ExecutionState::Combat(CombatPhase::Detect)
            {
                state.set_execution(
                    Behaviour::Combat,
                    ExecutionState::Combat(CombatPhase::Acquire),
                    step_count,
                );
            }
        }
        SimEvent::Combat(CombatEvent::Intercepted) => {
            if state.selector == Behaviour::Combat
                && state.execution == ExecutionState::Combat(CombatPhase::Acquire)
            {
                state.set_execution(
                    Behaviour::Combat,
                    ExecutionState::Combat(CombatPhase::Intercept),
                    step_count,
                );
            }
        }
        SimEvent::Combat(CombatEvent::Engaged) => {
            if state.selector == Behaviour::Combat
                && state.execution == ExecutionState::Combat(CombatPhase::Intercept)
            {
                state.set_execution(
                    Behaviour::Combat,
                    ExecutionState::Combat(CombatPhase::Engage),
                    step_count,
                );
            }
        }
        SimEvent::Mission(mission_event) => {
            if state.selector != Behaviour::Mission || state.mission_complete {
                return;
            }
            let Some(definition) = config.mission.as_ref() else {
                return;
            };
            let Some(mut runtime) = state.mission.take() else {
                return;
            };
            let tick = runtime.handle_event(mission_event, definition, step_count);
            state.mission = Some(runtime);
            match tick {
                MissionTick::Continue(phase) => state.set_execution(
                    Behaviour::Mission,
                    ExecutionState::Mission(phase),
                    step_count,
                ),
                MissionTick::Complete => {
                    state.mission_complete = true;
                    state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
                }
            }
        }
        _ => {}
    }
}

/// Advance integer mission dwell timers and perform deterministic destination
/// selection. This is called after selector changes and after every event.
fn mission_tick(state: &mut NpcState, config: &NpcConfig, step_count: u64) {
    if state.selector != Behaviour::Mission {
        return;
    }
    let Some(definition) = config.mission.as_ref() else {
        state.mission_complete = true;
        state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        return;
    };
    let Some(mut runtime) = state.mission.take() else {
        state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        return;
    };
    let tick = runtime.tick(definition, config, step_count, &mut state.rng_state);
    state.mission = Some(runtime);
    match tick {
        MissionTick::Continue(phase) => state.set_execution(
            Behaviour::Mission,
            ExecutionState::Mission(phase),
            step_count,
        ),
        MissionTick::Complete => {
            state.mission_complete = true;
            state.set_execution(Behaviour::Hold, ExecutionState::Hold, step_count);
        }
    }
}

fn decision(state: &NpcState, config: &NpcConfig) -> NpcDecision {
    let target = match state.selector {
        Behaviour::Safety => state.safety.and_then(|cause| match cause {
            SafetyCause::Contact(other) | SafetyCause::TargetLost(other) => Some(other),
            SafetyCause::WellCapture => None,
        }),
        Behaviour::Flee => state.active_threat,
        Behaviour::Combat => state.active_target,
        Behaviour::Mission => match (state.mission.as_ref(), config.mission.as_ref()) {
            (Some(runtime), Some(definition)) => runtime.target(definition),
            _ => None,
        },
        Behaviour::Hold => None,
    };
    NpcDecision {
        behaviour: state.selector,
        execution: state.execution,
        target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patrol_config() -> NpcConfig {
        NpcConfig {
            mission: Some(MissionDefinition::Patrol(PatrolMission {
                anchor: BodyId(1),
                phase_count: 3,
                scan_steps: 2,
            })),
            flee_clear_dwell_steps: 2,
            combat_clear_dwell_steps: 2,
            escort_lost_steps: 2,
        }
    }

    fn trade_config() -> NpcConfig {
        NpcConfig {
            mission: Some(MissionDefinition::Trade(TradeMission {
                route: vec![BodyId(101), BodyId(102), BodyId(103), BodyId(104)],
                cargo: vec![Cargo {
                    good_id: 7,
                    quantity: 12,
                }],
                dwell_steps: 1,
            })),
            flee_clear_dwell_steps: 2,
            combat_clear_dwell_steps: 2,
            escort_lost_steps: 2,
        }
    }

    #[test]
    fn safety_preempts_all_lower_priorities_and_latches() {
        let mut controller = NpcController::with_config(BodyId(10), 42, patrol_config());
        assert_eq!(
            controller.step(0, &[]).behaviour,
            Behaviour::Mission,
            "mission should start below tactical branches"
        );

        let decision = controller.step(
            1,
            &[
                SimEvent::Flee(FleeEvent::Threat(BodyId(2))),
                SimEvent::Combat(CombatEvent::Hostile(BodyId(3))),
                SimEvent::Safety(SafetyEvent::Contact(BodyId(4))),
            ],
        );
        assert_eq!(decision.behaviour, Behaviour::Safety);
        assert_eq!(
            decision.execution,
            ExecutionState::Safety(SafetyPhase::Abort)
        );
        assert_eq!(decision.target, Some(BodyId(4)));
        assert_eq!(controller.state.active_threat, Some(BodyId(2)));
        assert_eq!(controller.state.active_target, Some(BodyId(3)));

        let decision = controller.step(2, &[SimEvent::Safety(SafetyEvent::Cleared)]);
        assert_eq!(decision.behaviour, Behaviour::Safety);
        assert_eq!(
            decision.execution,
            ExecutionState::Safety(SafetyPhase::Hold)
        );

        // The latched lower-priority requests are reconsidered in priority
        // order after the one-step safety Hold.
        let decision = controller.step(3, &[]);
        assert_eq!(decision.behaviour, Behaviour::Flee);
        assert_eq!(decision.execution, ExecutionState::Flee(FleePhase::Assess));
    }

    #[test]
    fn flee_preempts_combat_and_deescalates_with_dwell() {
        let mut controller = NpcController::with_config(BodyId(10), 42, patrol_config());
        controller.step(0, &[]);
        let decision = controller.step(
            1,
            &[
                SimEvent::Combat(CombatEvent::Hostile(BodyId(3))),
                SimEvent::Flee(FleeEvent::Threat(BodyId(2))),
            ],
        );
        assert_eq!(decision.behaviour, Behaviour::Flee);
        assert_eq!(controller.state.active_target, Some(BodyId(3)));

        let decision = controller.step(2, &[SimEvent::Flee(FleeEvent::ThreatCleared(BodyId(2)))]);
        assert_eq!(decision.behaviour, Behaviour::Flee);
        assert_eq!(decision.execution, ExecutionState::Flee(FleePhase::Hold));
        assert_eq!(controller.step(3, &[]).behaviour, Behaviour::Flee);

        // Two integer dwell steps have elapsed; the still-active combat target
        // is next, and combat starts with a fresh Detect state.
        let decision = controller.step(4, &[]);
        assert_eq!(decision.behaviour, Behaviour::Combat);
        assert_eq!(
            decision.execution,
            ExecutionState::Combat(CombatPhase::Detect)
        );

        let decision = controller.step(
            5,
            &[SimEvent::Combat(CombatEvent::TargetCleared(BodyId(3)))],
        );
        assert_eq!(decision.behaviour, Behaviour::Combat);
        assert_eq!(
            decision.execution,
            ExecutionState::Combat(CombatPhase::BreakOff)
        );
        assert_eq!(controller.step(6, &[]).behaviour, Behaviour::Combat);
        let decision = controller.step(7, &[]);
        assert_eq!(decision.behaviour, Behaviour::Mission);
        assert_eq!(
            decision.execution,
            ExecutionState::Mission(MissionPhase::Patrol(PatrolPhase::Orbit))
        );
    }

    #[test]
    fn combat_preempts_mission_without_consuming_mission_events() {
        let mut controller = NpcController::with_config(BodyId(10), 42, patrol_config());
        controller.step(0, &[]);
        let decision = controller.step(
            1,
            &[
                SimEvent::Combat(CombatEvent::Hostile(BodyId(3))),
                SimEvent::Mission(MissionEvent::PhaseReached),
            ],
        );
        assert_eq!(decision.behaviour, Behaviour::Combat);
        let Some(MissionRuntime::Patrol(patrol)) = controller.state.mission.as_ref() else {
            panic!("patrol runtime missing");
        };
        assert_eq!(patrol.phase, PatrolPhase::Orbit);
    }

    #[test]
    fn mission_sub_fsm_events_and_integer_dwells_advance() {
        let mut patrol = NpcController::with_config(BodyId(10), 42, patrol_config());
        patrol.step(0, &[]);
        patrol.step(1, &[SimEvent::Mission(MissionEvent::PhaseReached)]);
        assert_eq!(
            patrol.state.execution,
            ExecutionState::Mission(MissionPhase::Patrol(PatrolPhase::Advance))
        );
        patrol.step(2, &[SimEvent::Mission(MissionEvent::PhaseReached)]);
        assert_eq!(
            patrol.state.execution,
            ExecutionState::Mission(MissionPhase::Patrol(PatrolPhase::Scan))
        );
        patrol.step(3, &[]);
        assert_eq!(
            patrol.state.execution,
            ExecutionState::Mission(MissionPhase::Patrol(PatrolPhase::Scan))
        );
        patrol.step(4, &[]);
        assert_eq!(
            patrol.state.execution,
            ExecutionState::Mission(MissionPhase::Patrol(PatrolPhase::Orbit))
        );

        let mut escort = NpcController::with_config(
            BodyId(11),
            42,
            NpcConfig {
                mission: Some(MissionDefinition::Escort(EscortMission::new(BodyId(99)))),
                ..patrol_config()
            },
        );
        escort.step(0, &[]);
        escort.step(1, &[SimEvent::Mission(MissionEvent::FormationAcquired)]);
        assert_eq!(
            escort.state.execution,
            ExecutionState::Mission(MissionPhase::Escort(EscortPhase::Formation))
        );
        escort.step(2, &[SimEvent::Mission(MissionEvent::LeadLost)]);
        assert_eq!(
            escort.state.execution,
            ExecutionState::Mission(MissionPhase::Escort(EscortPhase::LeadLost))
        );
        escort.step(3, &[]);
        assert_eq!(
            escort.state.execution,
            ExecutionState::Mission(MissionPhase::Escort(EscortPhase::LeadLost))
        );
        escort.step(4, &[]);
        assert_eq!(
            escort.state.execution,
            ExecutionState::Mission(MissionPhase::Escort(EscortPhase::Hold))
        );
    }

    #[test]
    fn trade_cargo_changes_once_per_dwell() {
        // Use a one-stop route so destination selection always picks
        // index 0 (Load); with the multi-stop default route the seeded
        // draw can pick an odd index (Unload), making this test
        // seed-dependent rather than testing cargo dwell behaviour.
        let mut config = trade_config();
        if let Some(MissionDefinition::Trade(trade)) = &mut config.mission {
            trade.route = vec![BodyId(101)];
        }
        let mut controller = NpcController::with_config(BodyId(10), 42, config);
        controller.step(0, &[]);
        controller.step(1, &[SimEvent::Mission(MissionEvent::Docked)]);
        assert_eq!(
            controller.state.execution,
            ExecutionState::Mission(MissionPhase::Trade(TradePhase::Load))
        );
        controller.step(2, &[SimEvent::Mission(MissionEvent::LoadComplete)]);
        let Some(MissionRuntime::Trade(trade)) = controller.state.mission.as_ref() else {
            panic!("trade runtime missing");
        };
        assert!(trade.cargo_loaded);
        assert_eq!(trade.phase, TradePhase::Undock);
        let loaded = trade.cargo_loaded;
        controller.step(3, &[SimEvent::Mission(MissionEvent::LoadComplete)]);
        let Some(MissionRuntime::Trade(trade)) = controller.state.mission.as_ref() else {
            panic!("trade runtime missing");
        };
        assert_eq!(trade.cargo_loaded, loaded);
    }

    #[test]
    fn replay_has_identical_state_and_decision_stream() {
        let config = trade_config();
        let mut first = NpcController::with_config(BodyId(10), 1234, config.clone());
        let mut second = NpcController::with_config(BodyId(10), 1234, config);
        let script: Vec<Vec<SimEvent>> = vec![
            vec![],
            vec![SimEvent::Mission(MissionEvent::Docked)],
            vec![SimEvent::Mission(MissionEvent::LoadComplete)],
            vec![SimEvent::Mission(MissionEvent::Undocked)],
            vec![SimEvent::Mission(MissionEvent::TransferComplete)],
            vec![SimEvent::Combat(CombatEvent::Hostile(BodyId(20)))],
            vec![
                SimEvent::Combat(CombatEvent::TargetAcquired),
                SimEvent::Combat(CombatEvent::Intercepted),
                SimEvent::Combat(CombatEvent::Engaged),
            ],
            vec![SimEvent::Flee(FleeEvent::Threat(BodyId(21)))],
            vec![
                SimEvent::Flee(FleeEvent::Assessed),
                SimEvent::Flee(FleeEvent::EscapeEstablished),
            ],
            vec![SimEvent::Flee(FleeEvent::ThreatCleared(BodyId(21)))],
            vec![],
            vec![],
            vec![SimEvent::Combat(CombatEvent::TargetCleared(BodyId(20)))],
            vec![],
            vec![],
            vec![SimEvent::Mission(MissionEvent::MissionComplete)],
        ];

        for (step, events) in script.iter().enumerate() {
            let first_decision = first.step(step as u64, events);
            let second_decision = second.step(step as u64, events);
            assert_eq!(first_decision, second_decision, "decision at step {step}");
            assert_eq!(first.state, second.state, "state at step {step}");
        }
    }

    #[test]
    fn seeded_trade_destination_stream_is_reproducible() {
        let config = trade_config();
        let mut first = NpcController::with_config(BodyId(10), 777, config.clone());
        let mut second = NpcController::with_config(BodyId(10), 777, config);
        let mut first_route = Vec::new();
        let mut second_route = Vec::new();

        first.step(0, &[]);
        second.step(0, &[]);
        for step in 1..=8 {
            let events = [
                SimEvent::Mission(MissionEvent::Docked),
                SimEvent::Mission(MissionEvent::LoadComplete),
                SimEvent::Mission(MissionEvent::Undocked),
                SimEvent::Mission(MissionEvent::TransferComplete),
            ];
            first.step(step, &events);
            second.step(step, &events);
            let Some(MissionRuntime::Trade(trade)) = first.state.mission.as_ref() else {
                panic!("first trade runtime missing");
            };
            first_route.push(trade.route_index);
            let Some(MissionRuntime::Trade(trade)) = second.state.mission.as_ref() else {
                panic!("second trade runtime missing");
            };
            second_route.push(trade.route_index);
        }
        assert_eq!(first_route, second_route);
    }
}
