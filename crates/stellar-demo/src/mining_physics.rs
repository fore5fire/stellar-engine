//! Adapter from the demo mining runtime to the real physics world.
//!
//! Mining is a game-layer concern; the physics kernel only exposes the
//! state mutation it needs (mass/radius update + force-cache
//! invalidation). Mass is conserved by the runtime before this adapter
//! is called; the adapter re-checks it defensively.

use stellar_engine::physics::{BodyId, PhysicsWorld};

use crate::mining::{MassLossEvent, MiningError, MiningPhysics, PhysicsBodySnapshot};

impl MiningPhysics for PhysicsWorld {
    fn body(&self, id: BodyId) -> Option<PhysicsBodySnapshot> {
        self.get(id).map(|b| PhysicsBodySnapshot {
            mass_kg: b.mass,
            radius_m: b.radius,
            position: b.position,
            velocity: b.velocity,
        })
    }

    fn apply_mass_loss(&mut self, event: &MassLossEvent) -> Result<(), MiningError> {
        let excavated = event.excavated_mass_kg;
        let captured = event.captured_mass_kg;
        let vented = event.vented_mass_kg;
        if ![excavated, captured, vented]
            .into_iter()
            .all(|m| m.is_finite() && m >= 0.0)
        {
            return Err(MiningError::PhysicsRejected(
                "non-finite or negative mass".to_string(),
            ));
        }
        if (captured + vented - excavated).abs() > 1.0e-6 * excavated.max(1.0) {
            return Err(MiningError::PhysicsRejected(
                "captured + vented must equal excavated mass".to_string(),
            ));
        }
        let source = self
            .get_mut(event.source)
            .ok_or(MiningError::MissingBody(event.source))?;
        let source_old_mass = source.mass;
        let source_new_mass = source_old_mass - excavated;
        if source_new_mass <= 0.0 {
            return Err(MiningError::PhysicsRejected(
                "source would be fully excavated".to_string(),
            ));
        }
        source.mass = source_new_mass;
        // The runtime computes the radius from the excavated volume
        // rule; physics must use that authoritative value.
        if !event.source_radius_after_m.is_finite() || event.source_radius_after_m <= 0.0 {
            return Err(MiningError::PhysicsRejected(
                "invalid source_radius_after_m".to_string(),
            ));
        }
        source.radius = event.source_radius_after_m;

        let ship = self
            .get_mut(event.ship)
            .ok_or(MiningError::MissingBody(event.ship))?;
        let ship_old_mass = ship.mass;
        let ship_new_mass = ship_old_mass + captured;
        ship.mass = ship_new_mass;
        ship.radius *= (ship_new_mass / ship_old_mass).cbrt();

        // Gravity changed: force cache must not be reused.
        self.clear_accel_cache();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mining::{MassLossEvent, MiningPhysics};
    use std::collections::BTreeMap;
    use stellar_engine::physics::{Body, BodyId, Kind, PhysicsWorld, Vec3d};

    fn world_with_bodies() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        let mut asteroid = Body::new(BodyId(1), "rock", Kind::Asteroid, 1.0e12, 1000.0);
        asteroid.position = Vec3d::new(1.0e6, 0.0, 0.0);
        world.add(asteroid);
        let mut ship = Body::new(BodyId(2), "ship", Kind::Ship, 1.0e9, 20.0);
        ship.position = Vec3d::new(1.0e6 + 2000.0, 0.0, 0.0);
        world.add(ship);
        world
    }

    fn event(excavated: f64, captured: f64, vented: f64) -> MassLossEvent {
        MassLossEvent {
            source: BodyId(1),
            ship: BodyId(2),
            excavated: BTreeMap::new(),
            captured: BTreeMap::new(),
            vented: BTreeMap::new(),
            excavated_mass_kg: excavated,
            captured_mass_kg: captured,
            vented_mass_kg: vented,
            excavation_density_kg_m3: 3000.0,
            // Matches the constant-density cbrt scaling used elsewhere.
            source_radius_after_m: 1000.0 * ((1.0e12 - excavated) / 1.0e12f64).cbrt(),
            vent_velocity: Vec3d::ZERO,
            actual_on_time_s: 1.0,
        }
    }

    #[test]
    fn adapter_updates_mass_and_radius_and_conserves_mass() {
        let mut world = world_with_bodies();
        let before = world.get(BodyId(1)).unwrap().clone();
        let event = event(1.0e9, 6.0e8, 4.0e8);
        world.apply_mass_loss(&event).unwrap();
        let after = world.get(BodyId(1)).unwrap();
        assert!((after.mass - (before.mass - 1.0e9)).abs() < 1.0);
        assert!(after.radius < before.radius, "radius must shrink");
        let ship = world.get(BodyId(2)).unwrap();
        assert!((ship.mass - 1.6e9).abs() < 1.0);
        assert!(ship.radius > 20.0, "ship radius must grow");
        // Total mass is conserved (captured + vented = excavated).
        let total_before = before.mass + 1.0e9;
        let total_after = after.mass + ship.mass + 4.0e8;
        assert!((total_after - total_before).abs() < 1.0);
    }

    #[test]
    fn adapter_rejects_missing_bodies_and_bad_mass() {
        let mut world = world_with_bodies();
        let mut missing = event(1.0e9, 6.0e8, 4.0e8);
        missing.source = BodyId(99);
        assert!(matches!(
            world.apply_mass_loss(&missing),
            Err(MiningError::MissingBody(BodyId(99)))
        ));
        // captured + vented != excavated: mass is not conserved.
        let bad = event(1.0e9, 5.0e8, 0.0);
        assert!(matches!(
            world.apply_mass_loss(&bad),
            Err(MiningError::PhysicsRejected(_))
        ));
        let negative = event(-1.0, 0.0, 0.0);
        assert!(matches!(
            world.apply_mass_loss(&negative),
            Err(MiningError::PhysicsRejected(_))
        ));
    }
}
