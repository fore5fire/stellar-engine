//! Fixed-step shield recharge helpers.
//!
//! This module is deliberately pure: callers supply both the simulation time
//! and the fixed substep duration. It does not read a wall clock, accumulate
//! render-frame time, or use randomness. [`ShieldFacing::regen_rate`] is the
//! effective per-facing rate after the emitter/power cascade has run, in
//! charge units per second; an offline or destroyed emitter is therefore
//! represented by a zero rate and retains its existing charge.

use crate::combat::{ShieldBank, ShieldFacing, ShipRecord};

fn nonnegative_finite(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Apply one facing's recharge rate for a fixed step and clamp to capacity.
///
/// This is the rate-only primitive; [`tick_facing`] adds the recharge-delay
/// check. A non-finite or non-positive `dt_s` does nothing. For the calculation,
/// negative or non-finite charge, capacity, and rate values are treated as
/// zero. Only `charge` is written; the authored parameters are left unchanged.
/// The return value is the charge added after capacity normalization.
pub fn recharge_facing(facing: &mut ShieldFacing, dt_s: f64) -> f64 {
    if !dt_s.is_finite() || dt_s <= 0.0 {
        return 0.0;
    }

    let capacity = nonnegative_finite(facing.max_charge);
    let starting_charge = nonnegative_finite(facing.charge).min(capacity);
    let rate = nonnegative_finite(facing.regen_rate);
    let next_charge = (starting_charge + rate * dt_s).min(capacity);
    let added = next_charge - starting_charge;
    facing.charge = next_charge;
    added
}

/// Advance one facing at a fixed simulation boundary.
///
/// Recharge occurs only when `sim_time_s - last_hit_s` is at least
/// `recharge_delay_s`. The `-inf` sentinel used by [`ShieldFacing`] means that
/// there was no hit and therefore does not block recharge. Invalid or
/// non-finite timing inputs leave the facing unchanged. The return value is
/// the charge added by this step.
pub fn tick_facing(facing: &mut ShieldFacing, sim_time_s: f64, dt_s: f64) -> f64 {
    if !sim_time_s.is_finite()
        || !dt_s.is_finite()
        || dt_s < 0.0
        || !facing.recharge_delay_s.is_finite()
        || facing.recharge_delay_s < 0.0
    {
        return 0.0;
    }

    let elapsed_s = sim_time_s - facing.last_hit_s;
    if elapsed_s.is_nan() || elapsed_s < facing.recharge_delay_s {
        return 0.0;
    }

    recharge_facing(facing, dt_s)
}

/// Recharge all facings in an online shield bank for one fixed step.
///
/// An offline bank is left completely unchanged, including its charge. Facings
/// are visited in their stored order, and each uses its own rate and delay.
pub fn tick_shields(shields: &mut ShieldBank, sim_time_s: f64, dt_s: f64) {
    if !shields.online {
        return;
    }

    for facing in &mut shields.facings {
        tick_facing(facing, sim_time_s, dt_s);
    }
}

/// Recharge a ship's shields unless the ship is destroyed.
///
/// A destroyed ship is left completely unchanged. Otherwise, the bank's
/// `online` gate is applied by [`tick_shields`].
pub fn tick_ship(ship: &mut ShipRecord, sim_time_s: f64, dt_s: f64) {
    if ship.destroyed {
        return;
    }

    tick_shields(&mut ship.shields, sim_time_s, dt_s);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facing(charge: f64) -> ShieldFacing {
        ShieldFacing {
            charge,
            max_charge: 100.0,
            regen_rate: 20.0,
            recharge_delay_s: 1.0,
            last_hit_s: 0.0,
        }
    }

    fn bank() -> ShieldBank {
        ShieldBank {
            facings: std::array::from_fn(|_| facing(10.0)),
            online: true,
        }
    }

    #[test]
    fn recharge_clamps_to_capacity() {
        let mut facing = facing(90.0);

        let added = recharge_facing(&mut facing, 1.0);

        assert_eq!(added, 10.0);
        assert_eq!(facing.charge, 100.0);
        assert_eq!(recharge_facing(&mut facing, 1.0), 0.0);
        assert_eq!(facing.charge, 100.0);
    }

    #[test]
    fn tick_respects_delay_and_is_deterministic() {
        let mut first = bank();
        let mut second = first.clone();

        tick_shields(&mut first, 0.5, 1.0);
        tick_shields(&mut second, 0.5, 1.0);
        assert_eq!(first, second);
        assert_eq!(first.facings[0].charge, 10.0);

        tick_shields(&mut first, 1.0, 1.0);
        tick_shields(&mut second, 1.0, 1.0);
        assert_eq!(first, second);
        assert_eq!(first.facings[0].charge, 30.0);
    }

    #[test]
    fn offline_bank_and_destroyed_ship_retain_charge() {
        let mut offline = bank();
        offline.online = false;
        let before = offline.clone();
        tick_shields(&mut offline, 10.0, 1.0);
        assert_eq!(offline, before);

        let mut ship = ShipRecord {
            shields: bank(),
            destroyed: true,
            ..Default::default()
        };
        let before = ship.clone();
        tick_ship(&mut ship, 10.0, 1.0);
        assert_eq!(ship, before);
    }
}
