//! Engine-side combat state and deterministic damage primitives.
//!
//! This module is the skeleton for ADR-0010. [`CombatState`] is a Bevy
//! [`Resource`] and serde-serializable state; the physics world integration is
//! intentionally left to the owning integration task. In particular, the
//! damage helpers below only edit [`ShipRecord`] and shield/module data. They
//! do **not** edit hull mass, radius, or [`crate::physics::AccelCache`]; those
//! edits must go through the later hull-edit helper described by ADR-0010.
//!
//! All distances and other physics quantities are f64. Module records are
//! stored in a `BTreeMap` so iteration and damage cascades have deterministic
//! ordering.

use std::collections::BTreeMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::physics::{BodyId, Quatd, Vec3d};

/// Stable identity of a module within one ship.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct ModuleId(pub u16);

/// One of the four cardinal shield facings in the hull frame.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Facing {
    Fore,
    Aft,
    Port,
    Starboard,
}

impl Facing {
    /// Facings in the deterministic tie-break order from ADR-0010.
    pub const ALL: [Self; 4] = [Self::Fore, Self::Aft, Self::Port, Self::Starboard];

    /// Index into [`ShieldBank::facings`].
    pub const fn index(self) -> usize {
        match self {
            Self::Fore => 0,
            Self::Aft => 1,
            Self::Port => 2,
            Self::Starboard => 3,
        }
    }
}

/// Authored function of a ship module.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ModuleKind {
    /// The core module; destroying it destroys the ship.
    Hull,
    Reactor,
    Engine,
    ShieldEmitter {
        facing: Facing,
    },
    Weapon {
        hardpoint: u16,
    },
    Cargo,
    Other,
}

/// Authoritative state and content data for one module.
///
/// `offset` is hull-local, in metres, with +Z forward, +X starboard, and +Y
/// dorsal. `radius == 0` marks an internal module that is not individually
/// targetable. A module with `hp == 0` is destroyed and must be offline; it
/// remains in the map so content and HUD state are not lost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModuleRecord {
    pub id: ModuleId,
    pub kind: ModuleKind,
    pub offset: Vec3d,
    pub radius: f64,
    /// Dry mass in kg, including fixed contents.
    pub dry_mass: f64,
    /// Volume in m^3, used by hull-radius bookkeeping.
    pub volume: f64,
    pub hp_max: f64,
    pub hp: f64,
    /// Power draw (>0 consumes, <0 generates), in content units.
    pub power: f64,
    pub online: bool,
    /// Deterministic content ordering key.
    pub order: u16,
}

impl ModuleRecord {
    /// Construct a module with zero geometry/mass/power and full HP.
    pub fn new(id: ModuleId, kind: ModuleKind, hp_max: f64) -> Self {
        Self {
            id,
            kind,
            offset: Vec3d::ZERO,
            radius: 0.0,
            dry_mass: 0.0,
            volume: 0.0,
            hp_max,
            hp: hp_max,
            power: 0.0,
            online: true,
            order: 0,
        }
    }
}

fn never_hit() -> f64 {
    f64::NEG_INFINITY
}

fn is_never_hit(value: &f64) -> bool {
    value.is_infinite() && value.is_sign_negative()
}

/// Charge and recharge parameters for one shield facing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShieldFacing {
    pub charge: f64,
    pub max_charge: f64,
    /// Effectively regen rate after online-emitter scaling.
    pub regen_rate: f64,
    pub recharge_delay_s: f64,
    /// Simulation time of the last hit that drained this facing, or `-inf`.
    /// The sentinel is omitted from JSON and restored on deserialization so
    /// default shield state remains JSON-serializable.
    #[serde(default = "never_hit", skip_serializing_if = "is_never_hit")]
    pub last_hit_s: f64,
}

impl Default for ShieldFacing {
    fn default() -> Self {
        Self {
            charge: 0.0,
            max_charge: 0.0,
            regen_rate: 0.0,
            recharge_delay_s: 0.0,
            last_hit_s: f64::NEG_INFINITY,
        }
    }
}

/// Four-facing shield state for a ship.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShieldBank {
    pub facings: [ShieldFacing; 4],
    pub online: bool,
}

impl Default for ShieldBank {
    fn default() -> Self {
        Self {
            facings: std::array::from_fn(|_| ShieldFacing::default()),
            online: false,
        }
    }
}

/// Authoritative modular state for one hull body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShipRecord {
    /// Hull-local centre of mass of surviving modules plus the core.
    pub com_local: Vec3d,
    pub core_mass: f64,
    pub core_volume: f64,
    /// Hull orientation in the barycentric frame, supplied by flight code.
    pub frame: Quatd,
    /// Modules keyed by their stable [`ModuleId`].
    pub modules: BTreeMap<ModuleId, ModuleRecord>,
    pub shields: ShieldBank,
    pub destroyed: bool,
}

impl Default for ShipRecord {
    fn default() -> Self {
        Self {
            com_local: Vec3d::ZERO,
            core_mass: 0.0,
            core_volume: 0.0,
            frame: Quatd::IDENTITY,
            modules: BTreeMap::new(),
            shields: ShieldBank::default(),
            destroyed: false,
        }
    }
}

/// Ship/module/shield state keyed by the hull body's [`BodyId`].
///
/// Projectile records and weapon queries are later integration work. The shot
/// counter is included now so deterministic shot bookkeeping has a stable home.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CombatState {
    pub ships: BTreeMap<BodyId, ShipRecord>,
    pub next_shot_id: u64,
}

impl CombatState {
    /// Apply an event to its target ship, returning `None` for an unknown ship.
    pub fn apply_damage(&mut self, event: &DamageEvent) -> Option<DamageOutcome> {
        self.ships
            .get_mut(&event.target)
            .map(|ship| apply_damage(ship, event))
    }
}

/// The weapon that produced a [`DamageEvent`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DamageSource {
    Phaser { shooter: BodyId },
    Warhead { body: BodyId },
}

/// A weapon hit awaiting shield and module resolution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DamageEvent {
    pub target: BodyId,
    pub source: DamageSource,
    /// Barycentric f64 impact point.
    pub point: Vec3d,
    /// Unit travel direction of the weapon.
    pub direction: Vec3d,
    /// Damage after weapon falloff, before shield absorption.
    pub raw_damage: f64,
    pub facing: Facing,
    /// Resolved module, or `None` to target the hull module.
    pub module: Option<ModuleId>,
    pub toi_s: f64,
}

/// Result of shield absorption, before module damage is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShieldAbsorption {
    pub absorbed: f64,
    /// Damage remaining after absorption.
    pub remaining: f64,
}

/// Summary of one damage event's effects on a ship.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DamageOutcome {
    pub shield_absorbed: f64,
    /// HP removed from a non-hull target module.
    pub module_damage: f64,
    /// HP removed from the hull, including overflow from a destroyed module.
    pub hull_damage: f64,
    pub destroyed_module: Option<ModuleId>,
    pub destroyed_hull: bool,
}

fn nonnegative_finite(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Absorb damage into one facing, returning the absorbed and remaining amounts.
///
/// An offline bank absorbs nothing. Negative and non-finite damage is treated
/// as zero; negative or non-finite existing charge is normalized to zero when
/// a hit is resolved. The caller owns simulation-time bookkeeping for
/// [`ShieldFacing::last_hit_s`], since this pure helper has no clock input.
pub fn absorb_shield(
    shields: &mut ShieldBank,
    facing: Facing,
    raw_damage: f64,
) -> ShieldAbsorption {
    let incoming = nonnegative_finite(raw_damage);
    if !shields.online {
        return ShieldAbsorption {
            absorbed: 0.0,
            remaining: incoming,
        };
    }

    let facing_state = &mut shields.facings[facing.index()];
    let charge = nonnegative_finite(facing_state.charge);
    let absorbed = incoming.min(charge);
    facing_state.charge = charge - absorbed;
    ShieldAbsorption {
        absorbed,
        remaining: incoming - absorbed,
    }
}

/// Apply one damage event to a ship using ADR-0010's damage ordering.
///
/// Shields absorb first. Remaining damage hits `event.module`, or the hull
/// module when `event.module` is `None`. If a non-hull module is destroyed,
/// overflow continues to the hull. Destroyed modules remain in the map with
/// zero HP and `online = false`; destroying the hull sets [`ShipRecord::destroyed`].
/// No hull body, mass, radius, or acceleration-cache state is touched here.
pub fn apply_damage(ship: &mut ShipRecord, event: &DamageEvent) -> DamageOutcome {
    let mut outcome = DamageOutcome::default();
    if ship.destroyed {
        return outcome;
    }

    let absorption = absorb_shield(&mut ship.shields, event.facing, event.raw_damage);
    outcome.shield_absorbed = absorption.absorbed;
    let remaining = absorption.remaining;
    if remaining <= 0.0 {
        return outcome;
    }

    let hull_id = ship
        .modules
        .iter()
        .find_map(|(id, module)| (module.kind == ModuleKind::Hull).then_some(*id));
    let target_id = event.module.or(hull_id);
    let Some(target_id) = target_id else {
        return outcome;
    };
    let target_is_hull = hull_id == Some(target_id);

    let (applied, overflow, target_destroyed) = {
        let Some(target) = ship.modules.get_mut(&target_id) else {
            return outcome;
        };
        let target_hp = nonnegative_finite(target.hp);
        let applied = remaining.min(target_hp);
        target.hp = target_hp - applied;
        let target_destroyed = target.hp <= 0.0;
        if target_destroyed {
            target.online = false;
        }
        (applied, remaining - applied, target_destroyed)
    };

    if target_is_hull {
        outcome.hull_damage = applied;
        if target_destroyed {
            ship.destroyed = true;
            outcome.destroyed_hull = true;
        }
        return outcome;
    }

    outcome.module_damage = applied;
    if target_destroyed {
        outcome.destroyed_module = Some(target_id);
    }

    if overflow > 0.0 {
        if let Some(hull_id) = hull_id {
            if let Some(hull) = ship.modules.get_mut(&hull_id) {
                let hull_hp = nonnegative_finite(hull.hp);
                let hull_applied = overflow.min(hull_hp);
                hull.hp = hull_hp - hull_applied;
                outcome.hull_damage = hull_applied;
                if hull.hp <= 0.0 {
                    hull.online = false;
                    ship.destroyed = true;
                    outcome.destroyed_hull = true;
                }
            }
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ship() -> ShipRecord {
        let mut ship = ShipRecord::default();
        ship.modules.insert(
            ModuleId(1),
            ModuleRecord::new(ModuleId(1), ModuleKind::Hull, 100.0),
        );
        ship.modules.insert(
            ModuleId(2),
            ModuleRecord::new(ModuleId(2), ModuleKind::Weapon { hardpoint: 0 }, 40.0),
        );
        ship.shields.online = true;
        ship.shields.facings[Facing::Fore.index()].charge = 30.0;
        ship.shields.facings[Facing::Fore.index()].max_charge = 100.0;
        // Keep the serde fixture JSON-finite; the resolver normally maintains
        // this timestamp as hits occur.
        for facing in &mut ship.shields.facings {
            facing.last_hit_s = 0.0;
        }
        ship
    }

    fn test_event(damage: f64, module: Option<ModuleId>) -> DamageEvent {
        DamageEvent {
            target: BodyId(7),
            source: DamageSource::Phaser {
                shooter: BodyId(99),
            },
            point: Vec3d::ZERO,
            direction: -Vec3d::Z,
            raw_damage: damage,
            facing: Facing::Fore,
            module,
            toi_s: 0.0,
        }
    }

    #[test]
    fn shield_absorbs_before_module_damage() {
        let mut ship = test_ship();
        let outcome = apply_damage(&mut ship, &test_event(50.0, Some(ModuleId(2))));

        assert_eq!(outcome.shield_absorbed, 30.0);
        assert_eq!(outcome.module_damage, 20.0);
        assert_eq!(ship.shields.facings[Facing::Fore.index()].charge, 0.0);
        assert_eq!(ship.modules[&ModuleId(2)].hp, 20.0);
        assert_eq!(ship.modules[&ModuleId(1)].hp, 100.0);
    }

    #[test]
    fn module_overflow_reaches_hull_after_shield_overflow() {
        let mut ship = test_ship();
        ship.shields.facings[Facing::Fore.index()].charge = 5.0;
        ship.modules.get_mut(&ModuleId(2)).unwrap().hp = 10.0;

        let outcome = apply_damage(&mut ship, &test_event(30.0, Some(ModuleId(2))));

        assert_eq!(outcome.shield_absorbed, 5.0);
        assert_eq!(outcome.module_damage, 10.0);
        assert_eq!(outcome.hull_damage, 15.0);
        assert_eq!(outcome.destroyed_module, Some(ModuleId(2)));
        assert_eq!(ship.modules[&ModuleId(2)].hp, 0.0);
        assert!(!ship.modules[&ModuleId(2)].online);
        assert_eq!(ship.modules[&ModuleId(1)].hp, 85.0);
        assert!(!ship.destroyed);
    }

    #[test]
    fn offline_shields_leave_charge_and_damage_unchanged() {
        let mut ship = test_ship();
        ship.shields.online = false;

        let outcome = apply_damage(&mut ship, &test_event(20.0, None));

        assert_eq!(outcome.shield_absorbed, 0.0);
        assert_eq!(ship.shields.facings[Facing::Fore.index()].charge, 30.0);
        assert_eq!(ship.modules[&ModuleId(1)].hp, 80.0);
    }

    #[test]
    fn destroying_hull_marks_ship_destroyed_and_ignores_later_hits() {
        let mut ship = test_ship();
        ship.shields.online = false;

        let outcome = apply_damage(&mut ship, &test_event(100.0, None));

        assert!(ship.destroyed);
        assert!(outcome.destroyed_hull);
        assert_eq!(ship.modules[&ModuleId(1)].hp, 0.0);
        assert!(!ship.modules[&ModuleId(1)].online);

        let before = ship.clone();
        let later = apply_damage(&mut ship, &test_event(10.0, None));
        assert_eq!(later, DamageOutcome::default());
        assert_eq!(ship, before);
    }

    #[test]
    fn shield_default_serde_round_trip() {
        let shields = ShieldBank::default();
        let json = serde_json::to_string(&shields).unwrap();
        let decoded: ShieldBank = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, shields);
    }

    #[test]
    fn combat_state_serde_round_trip() {
        let mut state = CombatState::default();
        state.next_shot_id = 42;
        state.ships.insert(BodyId(7), test_ship());

        let json = serde_json::to_string(&state).unwrap();
        let decoded: CombatState = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, state);
    }
}
