//! Pure HUD text formatters for scanning, cargo, quests, and combat.
//!
//! Every function in this module is a presentation-only transformation of
//! supplied state. Nothing here mutates a runtime, reads wall-clock time, or
//! spawns/renders entities. Missing state is shown explicitly instead of being
//! silently treated as a successful readout.
//!
//! This module is intentionally not registered in `main.rs` yet. Register it
//! and call these functions from `update_hud` in a separate wiring change.

use stellar_engine::combat::{Facing, ModuleKind, ModuleRecord, ShieldBank, ShipRecord};

use crate::mining::{CargoHold, ResourceCatalog};
use crate::quests::{Objective, ObjectiveKind};
use crate::scanning::{
    BlockReason, RecordPhase, ScanRecord, ScanStage, SessionState, StageProgress, WORK_ONE,
};

/// Format the current stage's scan work and session state.
///
/// `progress` is the authoritative Q32 stage counter from `ScanRecord`; a
/// missing counter is shown as `--`. `state` comes from the corresponding
/// `ScanSession`, so blocked and paused scans remain visible rather than
/// looking like zero-percent progress. Percentages are floored to whole
/// percent; values above `WORK_ONE` are invalid and displayed as `--`.
pub fn format_scan_progress(progress: Option<&StageProgress>, state: &SessionState) -> String {
    let state = format_session_state(state);
    let Some(progress) = progress else {
        return format!("SCAN {state}  progress --");
    };
    let percent = if progress.work_q32 > WORK_ONE {
        "--".to_string()
    } else {
        let percent = (u128::from(progress.work_q32) * 100) / u128::from(WORK_ONE);
        format!("{percent}%")
    };
    format!("SCAN {}  {}  {state}", stage_name(progress.stage), percent)
}

/// Format the player's knowledge of one scanned body.
///
/// The readout reports the completed-stage prefix and the next stage. A body
/// with no record is distinct from a body whose first scan has not finished.
pub fn format_scan_readout(record: Option<&ScanRecord>) -> String {
    let Some(record) = record else {
        return "SCAN no record".to_string();
    };
    let total = ScanStage::ALL.len();
    let status = match (record.phase(), record.next_stage()) {
        (RecordPhase::Complete, _) => "complete".to_string(),
        (phase, Some(next)) => format!("{}  next {}", phase_name(phase), stage_name(next)),
        (phase, None) => phase_name(phase).to_string(),
    };
    format!(
        "SCAN body {}  {status}  {}/{} stages",
        record.target.0,
        record.completed.len(),
        total
    )
}

/// Format cargo mass and density-derived volume against hold capacities.
///
/// Mass uses `kg`, `t` (1000 kg), or `kt` (1,000,000 kg), selected by
/// magnitude. Volume uses `m³`; values below 1000 m³ retain two decimals and
/// larger values are rounded to whole m³. An empty hold is labelled `empty`
/// but still shows its zero totals and capacities. Invalid masses, volumes,
/// capacities, or unknown catalog resources are rendered as `--` rather than
/// causing a HUD panic.
pub fn format_cargo(hold: &CargoHold, catalog: &ResourceCatalog) -> String {
    let empty = if hold.contents.is_empty() {
        " empty"
    } else {
        ""
    };
    let volume = hold.volume_m3(catalog).unwrap_or(f64::NAN);
    format!(
        "CARGO{empty}  mass {} / {}  volume {} / {}",
        format_mass(hold.mass_kg()),
        format_mass(hold.capacity_mass_kg),
        format_volume(volume),
        format_volume(hold.capacity_volume_m3)
    )
}

/// Format one quest objective and its current progress.
///
/// A missing progress entry means zero, matching quest runtime semantics.
/// Displayed progress is capped at the authored requirement; completion is
/// marked `DONE`. `None` denotes the absence of a current objective.
pub fn format_quest_objective(objective: Option<&Objective>, progress: Option<u64>) -> String {
    let Some(objective) = objective else {
        return "QUEST no active objective".to_string();
    };
    let required = objective_required_count(&objective.kind);
    let current = progress.unwrap_or(0).min(required);
    let mut line = format!(
        "QUEST {}  {current}/{required}",
        objective_description(&objective.kind)
    );
    if current >= required {
        line.push_str("  DONE");
    }
    line
}

/// Format module health/online state in stable `ModuleId` order.
///
/// Destroyed records remain visible. Offline but undamaged modules are marked
/// `OFFLINE`, while zero/negative HP is marked `DESTROYED`.
pub fn format_combat_modules(ship: &ShipRecord) -> String {
    if ship.modules.is_empty() {
        return "MODULES none".to_string();
    }
    let online = ship
        .modules
        .values()
        .filter(|module| module.online && module.hp > 0.0)
        .count();
    let mut line = format!("MODULES {online}/{} online", ship.modules.len());
    for module in ship.modules.values() {
        line.push_str("  ");
        line.push_str(&format_module(module));
    }
    line
}

/// Format all four shield facings in the canonical facing order.
///
/// Charges are shown as `current/max` in content units. The bank's master
/// online state is shown even when individual facings retain charge.
pub fn format_shield_summary(shields: &ShieldBank) -> String {
    let state = if shields.online { "online" } else { "offline" };
    let mut line = format!("SHIELDS {state}");
    for facing in Facing::ALL {
        let facing_state = shields.facings[facing.index()];
        line.push_str(&format!(
            "  {} {}/{}",
            facing_name(facing),
            format_number(facing_state.charge),
            format_number(facing_state.max_charge)
        ));
    }
    line
}

/// Format a compact combat module/shield summary for one ship.
///
/// `None` means no combat record is available. A destroyed ship retains its
/// module and shield readout and is prefixed with `DESTROYED`.
pub fn format_combat_summary(ship: Option<&ShipRecord>) -> String {
    let Some(ship) = ship else {
        return "COMBAT no ship  MODULES none  SHIELDS none".to_string();
    };
    let prefix = if ship.destroyed {
        "COMBAT DESTROYED"
    } else {
        "COMBAT"
    };
    format!(
        "{prefix}  {}  {}",
        format_combat_modules(ship),
        format_shield_summary(&ship.shields)
    )
}

fn stage_name(stage: ScanStage) -> &'static str {
    match stage {
        ScanStage::Detect => "Detect",
        ScanStage::Survey => "Survey",
        ScanStage::Detailed => "Detailed",
    }
}

fn phase_name(phase: RecordPhase) -> &'static str {
    match phase {
        RecordPhase::Unknown => "unknown",
        RecordPhase::Detected => "detected",
        RecordPhase::Surveyed => "surveyed",
        RecordPhase::Complete => "complete",
    }
}

fn format_session_state(state: &SessionState) -> String {
    match state {
        SessionState::Idle => "IDLE".to_string(),
        SessionState::Running => "RUNNING".to_string(),
        SessionState::Blocked(reason) => {
            format!("BLOCKED {}", block_reason_name(reason))
        }
        SessionState::Paused(inner) => format!("PAUSED {}", format_session_state(inner)),
    }
}

fn block_reason_name(reason: &BlockReason) -> String {
    match reason {
        BlockReason::OutOfRange => "out of range".to_string(),
        BlockReason::OutOfCone => "out of cone".to_string(),
        BlockReason::LineOfSight => "line of sight".to_string(),
        BlockReason::BlockedBy(id) => format!("blocked by body {}", id.0),
        BlockReason::TargetTooFast => "target too fast".to_string(),
        BlockReason::StationaryRequired => "stationary required".to_string(),
        BlockReason::InsufficientPower => "insufficient power".to_string(),
    }
}

fn format_mass(kg: f64) -> String {
    if !kg.is_finite() || kg < 0.0 {
        return "--".to_string();
    }
    if kg < 1_000.0 {
        format!("{kg:.0} kg")
    } else if kg < 1_000_000.0 {
        format!("{:.2} t", kg / 1_000.0)
    } else {
        format!("{:.2} kt", kg / 1_000_000.0)
    }
}

fn format_volume(m3: f64) -> String {
    if !m3.is_finite() || m3 < 0.0 {
        return "--".to_string();
    }
    if m3 < 1_000.0 {
        format!("{m3:.2} m³")
    } else {
        format!("{m3:.0} m³")
    }
}

fn objective_required_count(kind: &ObjectiveKind) -> u64 {
    match kind {
        ObjectiveKind::Flag { .. } | ObjectiveKind::Dock { .. } => 1,
        ObjectiveKind::Mine { count, .. } | ObjectiveKind::Deliver { count, .. } => *count,
    }
}

fn objective_description(kind: &ObjectiveKind) -> String {
    match kind {
        ObjectiveKind::Flag { flag } => format!("set flag {flag}"),
        ObjectiveKind::Dock { target } => format!("dock at {target}"),
        ObjectiveKind::Mine { resource, .. } => format!("mine {resource}"),
        ObjectiveKind::Deliver { item, .. } => format!("deliver {item}"),
    }
}

fn format_module(module: &ModuleRecord) -> String {
    let status = if module.hp <= 0.0 {
        " DESTROYED"
    } else if !module.online {
        " OFFLINE"
    } else {
        ""
    };
    format!(
        "#{} {} {}/{} HP{status}",
        module.id.0,
        module_kind_name(module.kind),
        format_number(module.hp),
        format_number(module.hp_max)
    )
}

fn module_kind_name(kind: ModuleKind) -> String {
    match kind {
        ModuleKind::Hull => "Hull".to_string(),
        ModuleKind::Reactor => "Reactor".to_string(),
        ModuleKind::Engine => "Engine".to_string(),
        ModuleKind::ShieldEmitter { facing } => {
            format!("ShieldEmitter {}", facing_name(facing))
        }
        ModuleKind::Weapon { hardpoint } => format!("Weapon {hardpoint}"),
        ModuleKind::Cargo => "Cargo".to_string(),
        ModuleKind::Other => "Other".to_string(),
    }
}

fn facing_name(facing: Facing) -> &'static str {
    match facing {
        Facing::Fore => "Fore",
        Facing::Aft => "Aft",
        Facing::Port => "Port",
        Facing::Starboard => "Starboard",
    }
}

fn format_number(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "--".to_string();
    }
    if value == 0.0 {
        "0".to_string()
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::combat::{ModuleId, ShieldFacing};
    use stellar_engine::physics::BodyId;

    use crate::scanning::{CompletedStage, SensorId};

    fn completed(stage: ScanStage) -> CompletedStage {
        CompletedStage {
            stage,
            completion_step: 0,
            sensor_profile_id: SensorId(1),
            power_setting: 100,
        }
    }

    fn scan_record(completed_count: usize) -> ScanRecord {
        let mut record = ScanRecord::new(BodyId(7), 0, 1);
        for stage in ScanStage::ALL.iter().take(completed_count) {
            record.completed.push(completed(*stage));
        }
        record
    }

    #[test]
    fn scan_progress_formats_running_blocked_and_paused_states() {
        let progress = StageProgress {
            stage: ScanStage::Survey,
            work_q32: WORK_ONE / 2,
        };
        assert_eq!(
            format_scan_progress(Some(&progress), &SessionState::Running),
            "SCAN Survey  50%  RUNNING"
        );
        assert_eq!(
            format_scan_progress(
                Some(&progress),
                &SessionState::Blocked(BlockReason::OutOfRange),
            ),
            "SCAN Survey  50%  BLOCKED out of range"
        );
        assert_eq!(
            format_scan_progress(
                Some(&progress),
                &SessionState::Paused(Box::new(SessionState::Running)),
            ),
            "SCAN Survey  50%  PAUSED RUNNING"
        );
    }

    #[test]
    fn scan_progress_handles_empty_and_invalid_work() {
        assert_eq!(
            format_scan_progress(None, &SessionState::Idle),
            "SCAN IDLE  progress --"
        );
        let invalid = StageProgress {
            stage: ScanStage::Detect,
            work_q32: WORK_ONE + 1,
        };
        assert_eq!(
            format_scan_progress(Some(&invalid), &SessionState::Running),
            "SCAN Detect  --  RUNNING"
        );
    }

    #[test]
    fn scan_readout_formats_prefix_and_empty_record() {
        assert_eq!(format_scan_readout(None), "SCAN no record");
        assert_eq!(
            format_scan_readout(Some(&scan_record(0))),
            "SCAN body 7  unknown  next Detect  0/3 stages"
        );
        assert_eq!(
            format_scan_readout(Some(&scan_record(2))),
            "SCAN body 7  surveyed  next Detailed  2/3 stages"
        );
        assert_eq!(
            format_scan_readout(Some(&scan_record(3))),
            "SCAN body 7  complete  3/3 stages"
        );
    }

    #[test]
    fn cargo_formats_empty_and_filled_hold() {
        let catalog = ResourceCatalog::standard();
        let mut hold = CargoHold::new(1_000.0, 10.0).expect("valid capacities");
        assert_eq!(
            format_cargo(&hold, &catalog),
            "CARGO empty  mass 0 kg / 1.00 t  volume 0.00 m³ / 10.00 m³"
        );

        hold.contents.insert("iron_nickel".to_string(), 780.0);
        assert_eq!(
            format_cargo(&hold, &catalog),
            "CARGO  mass 780 kg / 1.00 t  volume 0.10 m³ / 10.00 m³"
        );
    }

    #[test]
    fn cargo_scales_large_values_and_hides_invalid_volume() {
        let catalog = ResourceCatalog::standard();
        let mut hold = CargoHold::default();
        assert_eq!(
            format_cargo(&hold, &catalog),
            "CARGO empty  mass 0 kg / 100.00 kt  volume 0.00 m³ / 20000 m³"
        );

        hold.contents.insert("unknown".to_string(), 1.0);
        assert_eq!(
            format_cargo(&hold, &catalog),
            "CARGO  mass 1 kg / 100.00 kt  volume -- / 20000 m³"
        );
    }

    #[test]
    fn quest_objective_formats_progress_completion_and_empty_state() {
        let objective = Objective::new(
            "mine_iron",
            ObjectiveKind::Mine {
                resource: "iron_ore".to_string(),
                count: 10,
            },
        );
        assert_eq!(
            format_quest_objective(Some(&objective), Some(4)),
            "QUEST mine iron_ore  4/10"
        );
        assert_eq!(
            format_quest_objective(Some(&objective), Some(10)),
            "QUEST mine iron_ore  10/10  DONE"
        );
        assert_eq!(
            format_quest_objective(Some(&objective), None),
            "QUEST mine iron_ore  0/10"
        );
        assert_eq!(
            format_quest_objective(None, None),
            "QUEST no active objective"
        );
    }

    #[test]
    fn quest_objective_describes_flag_dock_and_delivery() {
        let flag = Objective::new(
            "flag",
            ObjectiveKind::Flag {
                flag: "scan_complete".to_string(),
            },
        );
        assert_eq!(
            format_quest_objective(Some(&flag), Some(1)),
            "QUEST set flag scan_complete  1/1  DONE"
        );

        let dock = Objective::new(
            "dock",
            ObjectiveKind::Dock {
                target: "station:vexa_port".to_string(),
            },
        );
        assert_eq!(
            format_quest_objective(Some(&dock), Some(0)),
            "QUEST dock at station:vexa_port  0/1"
        );

        let deliver = Objective::new(
            "deliver",
            ObjectiveKind::Deliver {
                item: "iron_ore".to_string(),
                count: 5,
                consume: true,
            },
        );
        assert_eq!(
            format_quest_objective(Some(&deliver), Some(2)),
            "QUEST deliver iron_ore  2/5"
        );
    }

    fn combat_ship() -> ShipRecord {
        let mut ship = ShipRecord::default();
        ship.modules.insert(
            ModuleId(1),
            ModuleRecord::new(ModuleId(1), ModuleKind::Hull, 100.0),
        );
        let mut weapon = ModuleRecord::new(ModuleId(2), ModuleKind::Weapon { hardpoint: 0 }, 40.0);
        weapon.hp = 0.0;
        weapon.online = false;
        ship.modules.insert(ModuleId(2), weapon);
        ship.shields.online = true;
        ship.shields.facings[Facing::Fore.index()] = ShieldFacing {
            charge: 750.0,
            max_charge: 1_000.0,
            ..ShieldFacing::default()
        };
        ship
    }

    #[test]
    fn combat_formats_modules_and_shield_facings() {
        let ship = combat_ship();
        assert_eq!(
            format_combat_modules(&ship),
            "MODULES 1/2 online  #1 Hull 100/100 HP  #2 Weapon 0 0/40 HP DESTROYED"
        );
        assert_eq!(
            format_shield_summary(&ship.shields),
            "SHIELDS online  Fore 750/1000  Aft 0/0  Port 0/0  Starboard 0/0"
        );
        assert_eq!(
            format_combat_summary(Some(&ship)),
            "COMBAT  MODULES 1/2 online  #1 Hull 100/100 HP  #2 Weapon 0 0/40 HP DESTROYED  SHIELDS online  Fore 750/1000  Aft 0/0  Port 0/0  Starboard 0/0"
        );
    }

    #[test]
    fn combat_handles_empty_offline_and_destroyed_states() {
        assert_eq!(
            format_combat_summary(None),
            "COMBAT no ship  MODULES none  SHIELDS none"
        );
        let empty = ShipRecord::default();
        assert_eq!(
            format_combat_summary(Some(&empty)),
            "COMBAT  MODULES none  SHIELDS offline  Fore 0/0  Aft 0/0  Port 0/0  Starboard 0/0"
        );

        let mut ship = combat_ship();
        ship.destroyed = true;
        assert!(format_combat_summary(Some(&ship)).starts_with("COMBAT DESTROYED"));

        ship.destroyed = false;
        ship.shields.online = false;
        assert!(format_combat_summary(Some(&ship)).contains("SHIELDS offline"));
    }
}
