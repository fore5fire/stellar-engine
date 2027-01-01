//! `PhysicsWorld`: the mutable set of gravitating bodies plus stepping.
//!
//! The world owns bodies in an insertion-ordered `Vec`. Games spawn bodies
//! and read positions; the world advances them. Rendering, camera, and input
//! live outside this module.

use super::{
    AccelCache, Body, BodyId, StepConfig, Vec3d,
    contact::{CollisionFilter, ContactConfig, ContactEvent, ContactState},
    integrator::step_yoshida4_cached,
};
use serde::{Deserialize, Serialize};

/// Placeholder attachment state until W2.1 lands `attachment.rs`.
/// Empty by construction: `is_child` is always false, so the contact
/// loop currently pins nothing. W2.1 expands this type (ports,
/// attachments, dwell) in place without changing the field on
/// `PhysicsWorld`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AttachmentState {
    // Intentionally empty in W1.1; see module-level note above.
}

impl AttachmentState {
    pub fn is_child(&self, _id: BodyId) -> bool {
        false
    }

    pub fn is_empty(&self) -> bool {
        true
    }

    fn release_for_id(&mut self, _id: BodyId) {
        // No ports/attachments exist yet (W2.1).
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PhysicsWorld {
    pub bodies: Vec<Body>,
    next_id: u64,
    pub step_count: u64,
    pub sim_time_s: f64,
    /// Active contact hysteresis records (ADR-0006 §1.6). Serialized
    /// so a snapshot at a substep boundary replays contact episodes
    /// bitwise. Additive: older snapshots deserialize empty.
    #[serde(default)]
    pub contact_state: ContactState,
    /// Dock attachment state (W2.1); placeholder in W1.1. Additive
    /// and `#[serde(default)]` for the same reason.
    #[serde(default)]
    pub attachments: AttachmentState,
    /// Cached gravity accelerations for the next step's first kick.
    /// Derived state, not part of the logical world: skipped on
    /// (de)serialisation, so a restored world recomputes it on its
    /// first step.
    #[serde(skip)]
    pub(crate) accel_cache: AccelCache,
}

impl PhysicsWorld {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, mut body: Body) -> BodyId {
        if body.id.0 == 0 {
            self.next_id += 1;
            body.id = BodyId(self.next_id);
        } else {
            // An explicit id must never be handed out again by a
            // later auto-allocation (ADR-0006 §1.7).
            self.next_id = self.next_id.max(body.id.0);
        }
        let id = body.id;
        self.bodies.push(body);
        id
    }

    /// Remove `id`, returning the removed body. `O(N)` id lookup and
    /// removal (acceptable at N ~ 250; no index map is kept).
    /// Clears the accel cache, prunes contact records involving `id`,
    /// and releases any attachments referencing it. `next_id` is
    /// monotonic: removed ids are never reused.
    pub fn remove(&mut self, id: BodyId) -> Option<Body> {
        let index = self.index_of(id)?;
        let removed = self.bodies.remove(index);
        self.accel_cache.clear();
        self.contact_state
            .active
            .retain(|(a, b), _| *a != id && *b != id);
        self.attachments.release_for_id(id);
        Some(removed)
    }

    /// Merge bodies `a` and `b` into one, returning the survivor id.
    /// Survivor is the heavier body (exact mass tie: lower `BodyId`).
    /// Mass is summed, position/velocity are the pair barycentre and
    /// momentum-conserving velocity, radius is volume-additive
    /// `(r_s³ + r_a³)^(1/3)`, and `external_accel` is mass-weighted.
    /// The absorbed body is removed via [`remove`](Self::remove)
    /// semantics (cache cleared, contact state pruned). `next_id` is
    /// unchanged. Returns `None` if either id is missing or `a == b`.
    pub fn merge(&mut self, a: BodyId, b: BodyId) -> Option<BodyId> {
        if a == b {
            return None;
        }
        let (ia, ib) = (self.index_of(a)?, self.index_of(b)?);
        let survivor_id = {
            let (ma, mb) = (self.bodies[ia].mass, self.bodies[ib].mass);
            if ma > mb {
                a
            } else if mb > ma {
                b
            } else if a < b {
                a
            } else {
                b
            }
        };
        let absorbed_id = if survivor_id == a { b } else { a };
        let (si, ai) = if survivor_id == a { (ia, ib) } else { (ib, ia) };
        let (ms, ma) = (self.bodies[si].mass, self.bodies[ai].mass);
        let total_mass = ms + ma;
        if total_mass.is_finite() && total_mass > 0.0 {
            // Compute combined state first (immutable), then mutate.
            let new_position =
                (self.bodies[si].position * ms + self.bodies[ai].position * ma) / total_mass;
            let new_velocity =
                (self.bodies[si].velocity * ms + self.bodies[ai].velocity * ma) / total_mass;
            let new_radius =
                (self.bodies[si].radius.powi(3) + self.bodies[ai].radius.powi(3)).cbrt();
            let new_external_accel = (self.bodies[si].external_accel * ms
                + self.bodies[ai].external_accel * ma)
                / total_mass;
            let survivor = &mut self.bodies[si];
            survivor.mass = total_mass;
            survivor.position = new_position;
            survivor.velocity = new_velocity;
            survivor.radius = new_radius;
            survivor.external_accel = new_external_accel;
        }
        // Remove the absorbed body; keep survivor's id/name/kind.
        // `remove` clears the cache and prunes contact state.
        self.remove(absorbed_id)?;
        Some(survivor_id)
    }

    /// Invalidate cached accelerations. `pub(crate)`: used by the
    /// contact/attachment trial-integration loops after rollbacks and
    /// state edits that bypass `remove`/`merge`.
    pub(crate) fn clear_accel_cache(&mut self) {
        self.accel_cache.clear();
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
    /// Unchanged: no contact detection or response.
    pub fn step(&mut self, dt: f64, config: &StepConfig) {
        step_yoshida4_cached(&mut self.bodies, dt, config, &mut self.accel_cache);
        self.step_count += 1;
        self.sim_time_s += dt;
    }

    /// Advance by one logical substep with contact detection and
    /// response enabled, returning the contact events for the substep
    /// (empty when nothing was hit). This is the `Vec<ContactEvent>`
    /// facade over [`super::contact::advance_with_contacts`], which
    /// additionally reports saturation; use the free function when
    /// that flag is needed. `step` remains for contact-free callers.
    pub fn step_with_contacts(
        &mut self,
        dt: f64,
        step: &StepConfig,
        contact: &ContactConfig,
        filter: &CollisionFilter,
    ) -> Vec<ContactEvent> {
        super::contact::advance_with_contacts(self, dt, step, contact, filter).events
    }
}
