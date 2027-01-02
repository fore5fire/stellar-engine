use stellar_engine::combat::{
    CombatState, DamageEvent, DamageOutcome, DamageSource, Facing, ModuleId, ModuleKind,
    ModuleRecord, ShipRecord,
};
use stellar_engine::physics::{BodyId, Vec3d};

const TARGET: BodyId = BodyId(7);
const HULL: ModuleId = ModuleId(1);
const WEAPON: ModuleId = ModuleId(2);

fn combat_state() -> CombatState {
    let mut ship = ShipRecord::default();
    ship.modules.insert(
        HULL,
        ModuleRecord::new(HULL, ModuleKind::Hull, 100.0),
    );
    ship.modules.insert(
        WEAPON,
        ModuleRecord::new(WEAPON, ModuleKind::Weapon { hardpoint: 0 }, 20.0),
    );

    ship.shields.online = true;
    let fore = &mut ship.shields.facings[Facing::Fore.index()];
    fore.charge = 30.0;
    fore.max_charge = 100.0;
    fore.regen_rate = 10.0;
    fore.recharge_delay_s = 1.0;
    for facing in &mut ship.shields.facings {
        // Keep the fixture JSON-finite while exercising non-default shield data.
        facing.last_hit_s = 0.0;
    }

    let mut state = CombatState {
        next_shot_id: 42,
        ..Default::default()
    };
    state.ships.insert(TARGET, ship);
    state
}

fn damage_event(raw_damage: f64, module: Option<ModuleId>) -> DamageEvent {
    DamageEvent {
        target: TARGET,
        source: DamageSource::Phaser {
            shooter: BodyId(99),
        },
        point: Vec3d::ZERO,
        direction: -Vec3d::Z,
        raw_damage,
        facing: Facing::Fore,
        module,
        toi_s: 0.0,
    }
}

#[test]
fn shield_overflow_reaches_module_then_hull() {
    let mut state = combat_state();
    let ship = state.ships.get_mut(&TARGET).unwrap();
    ship.shields.facings[Facing::Fore.index()].charge = 5.0;
    ship.modules.get_mut(&WEAPON).unwrap().hp = 10.0;

    let outcome = state
        .apply_damage(&damage_event(30.0, Some(WEAPON)))
        .unwrap();

    assert_eq!(
        outcome,
        DamageOutcome {
            shield_absorbed: 5.0,
            module_damage: 10.0,
            hull_damage: 15.0,
            destroyed_module: Some(WEAPON),
            destroyed_hull: false,
        }
    );
    let ship = state.ships.get(&TARGET).unwrap();
    assert_eq!(ship.shields.facings[Facing::Fore.index()].charge, 0.0);
    assert_eq!(ship.modules[&WEAPON].hp, 0.0);
    assert!(!ship.modules[&WEAPON].online);
    assert_eq!(ship.modules[&HULL].hp, 85.0);
    assert!(!ship.destroyed);
}

#[test]
fn module_destruction_without_overflow_preserves_hull() {
    let mut state = combat_state();
    let ship = state.ships.get_mut(&TARGET).unwrap();
    ship.shields.online = false;
    ship.modules.get_mut(&WEAPON).unwrap().hp = 10.0;

    let outcome = state
        .apply_damage(&damage_event(10.0, Some(WEAPON)))
        .unwrap();

    assert_eq!(
        outcome,
        DamageOutcome {
            module_damage: 10.0,
            destroyed_module: Some(WEAPON),
            ..Default::default()
        }
    );
    let ship = state.ships.get(&TARGET).unwrap();
    assert_eq!(ship.modules[&WEAPON].hp, 0.0);
    assert!(!ship.modules[&WEAPON].online);
    assert_eq!(ship.modules[&HULL].hp, 100.0);
    assert!(!ship.destroyed);
}

#[test]
fn hull_destruction_marks_ship_destroyed_and_ignores_later_hits() {
    let mut state = combat_state();
    state
        .ships
        .get_mut(&TARGET)
        .unwrap()
        .shields
        .online = false;

    let outcome = state.apply_damage(&damage_event(100.0, None)).unwrap();
    assert_eq!(outcome.hull_damage, 100.0);
    assert!(outcome.destroyed_hull);

    let ship = state.ships.get(&TARGET).unwrap();
    assert_eq!(ship.modules[&HULL].hp, 0.0);
    assert!(!ship.modules[&HULL].online);
    assert!(ship.destroyed);

    let before = state.clone();
    assert_eq!(
        state.apply_damage(&damage_event(10.0, None)),
        Some(DamageOutcome::default())
    );
    assert_eq!(state, before);
}

#[test]
fn combat_state_serde_roundtrip() {
    let state = combat_state();
    let json = serde_json::to_string(&state).unwrap();
    let decoded: CombatState = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, state);
}
