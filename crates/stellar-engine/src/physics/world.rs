//! `PhysicsWorld`: the mutable set of gravitating bodies plus stepping.
//!
//! The world owns bodies in an insertion-ordered `Vec`. Games spawn bodies
//! and read positions; the world advances them. Rendering, camera, and input
//! live outside this module.

use super::{AccelCache, Body, BodyId, StepConfig, Vec3d, integrator::step_yoshida4_cached};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PhysicsWorld {
    pub bodies: Vec<Body>,
    next_id: u64,
    pub step_count: u64,
    pub sim_time_s: f64,
    /// Cached gravity accelerations for the next step's first kick.
    /// Derived state, not part of the logical world: skipped on
    /// (de)serialisation, so a restored world recomputes it on its
    /// first step.
    #[serde(skip)]
    accel_cache: AccelCache,
}

impl PhysicsWorld {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, mut body: Body) -> BodyId {
        if body.id.0 == 0 {
            self.next_id += 1;
            body.id = BodyId(self.next_id);
        }
        let id = body.id;
        self.bodies.push(body);
        id
    }

    pub fn get(&self, id: BodyId) -> Option<&Body> {
        self.bodies.iter().find(|b| b.id == id)
    }

    pub fn get_mut(&mut self, id: BodyId) -> Option<&mut Body> {
        self.bodies.iter_mut().find(|b| b.id == id)
    }

    pub fn index_of(&self, id: BodyId) -> Option<usize> {
        self.bodies.iter().position(|b| b.id == id)
    }

    /// Centre of mass position (f64). Used to keep the frame origin sane.
    pub fn centre_of_mass(&self) -> Vec3d {
        let mut total = 0.0;
        let mut acc = Vec3d::ZERO;
        for b in &self.bodies {
            total += b.mass;
            acc += b.position * b.mass;
        }
        if total == 0.0 {
            Vec3d::ZERO
        } else {
            acc / total
        }
    }

    /// Advance the world by `dt` seconds using the configured integrator.
    pub fn step(&mut self, dt: f64, config: &StepConfig) {
        step_yoshida4_cached(&mut self.bodies, dt, config, &mut self.accel_cache);
        self.step_count += 1;
        self.sim_time_s += dt;
    }
}
