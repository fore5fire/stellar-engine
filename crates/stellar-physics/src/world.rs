//! `PhysicsWorld`: the mutable set of gravitating bodies plus stepping.
//!
//! The world owns bodies in an insertion-ordered `Vec`. Games spawn bodies
//! and read positions; the world advances them. Rendering, camera, and input
//! live outside this module.

use std::collections::BTreeMap;

use super::{
    AccelCache, Body, BodyId, Quatd, StepConfig, Vec3d,
    attachment::{Attachment, AttachmentState, DockPort},
    attitude::BodyAttitude,
    contact::{CollisionFilter, ContactConfig, ContactEvent, ContactState},
};
use serde::{Deserialize, Serialize};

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
    /// Dock attachment state (ADR-0006 §2): ports, attachments, and
    /// dwell. Additive and `#[serde(default)]` for the same reason.
    #[serde(default)]
    pub attachments: AttachmentState,
    /// Body attitude side table (ADR-0011 §1.1, docs/research/attitude.md):
    /// orientation + inertial spin per spinning body. Additive and
    /// `#[serde(default)]`, so old snapshots deserialize with an empty
    /// table (every body identity/zero). `BTreeMap` keeps iteration
    /// `BodyId`-sorted and deterministic for bitwise replay. Absence
    /// of an entry means identity orientation and zero angular
    /// velocity; `add` creates no entry.
    #[serde(default)]
    pub attitudes: BTreeMap<BodyId, BodyAttitude>,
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
    /// releases any attachments referencing it, and prunes the
    /// body's attitude entry. `next_id` is monotonic: removed ids
    /// are never reused. (Merging therefore drops the absorbed
    /// body's attitude and leaves the survivor's untouched — no
    /// mass-weighted spin averaging, per attitude.md §8.)
    pub fn remove(&mut self, id: BodyId) -> Option<Body> {
        let index = self.index_of(id)?;
        // Release docked children in place while the carrier still
        // exists (ADR-0006 §2.6); this drops ports/attachments and
        // dwell records involving `id`.
        self.attachments.release_for_id(id, &mut self.bodies);
        let removed = self.bodies.remove(index);
        self.accel_cache.clear();
        self.contact_state
            .active
            .retain(|(a, b), _| *a != id && *b != id);
        self.attitudes.remove(&id);
        Some(removed)
    }

    /// Register (or replace) a dock port. Ports live in physics state
    /// (`attachments.ports`), never on `Body`.
    pub fn register_port(&mut self, port: DockPort) -> Option<DockPort> {
        self.attachments.insert_port(port)
    }

    pub fn is_attached_child(&self, id: BodyId) -> bool {
        self.attachments.is_child(id)
    }

    pub fn attachment_of(&self, child: BodyId) -> Option<&Attachment> {
        self.attachments.attachment_of(child)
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
    /// Invalidate cached gravity accelerations. Call after any change
    /// that alters body mass, radius, or positions outside the normal
    /// integrator step (spawning, removal, mining mass loss, teleports).
    pub fn clear_accel_cache(&mut self) {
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

    /// Insert or replace the attitude of `id`. Attitudes are
    /// kinematic authoring state (constant inertial ω, no torque);
    /// setting one never touches positions or velocities.
    pub fn set_attitude(&mut self, id: BodyId, attitude: BodyAttitude) {
        self.attitudes.insert(id, attitude);
    }

    /// The attitude of `id`, falling back to identity (orientation
    /// identity, ω = 0) when no entry exists. The fallback is a
    /// shared static, so this returns a reference even for absent
    /// entries — callers never need to special-case non-spinners.
    pub fn attitude_of(&self, id: BodyId) -> &BodyAttitude {
        self.attitudes.get(&id).unwrap_or(&IDENTITY_ATTITUDE)
    }

    /// Barycentric unit surface normal at a body-fixed surface
    /// direction: the body-fixed direction `local_point` (for a
    /// spherical body, the radial offset from the centre; for
    /// future terrain, the local surface normal) mapped through
    /// the body's orientation. In particular `local_point = (0, 1, 0)`
    /// gives the spin pole. Returns `Vec3d::ZERO` for a zero input
    /// direction. Reads the body's attitude (identity if absent);
    /// purely a query — it does not advance or store anything.
    pub fn surface_normal(&self, body: &Body, local_point: Vec3d) -> Vec3d {
        self.attitude_of(body.id).orientation * local_point.normalize_or_zero()
    }

    /// Advance every stored attitude by `dt` seconds.
    ///
    /// This is safe to run once, after the translational step,
    /// because attitude is kinematic in v1: no torque, and the two
    /// subsystems are decoupled (docs/research/attitude.md §6.1).
    /// The translational right-hand sides (`ẋ = v`, `v̇ = a(x)`)
    /// read positions only — gravity is pairwise Newtonian and
    /// `external_accel` is caller-supplied — so they never mention
    /// `q` or `ω`. The attitude right-hand side (`q̇ = ½ Ω(ω) q`,
    /// `ω̇ = 0`) mentions only `ω`, which is constant. The coupled
    /// Jacobian is therefore block-diagonal: attitude cannot
    /// perturb a kick, invalidate the `AccelCache` (whose validity
    /// is positions + softening only), or change translational
    /// accuracy, and attitude is exact over the full `dt` via the
    /// exponential map — no Yoshida substepping (whose negative
    /// middle drift `w0 < 0` would rotate backwards then forwards
    /// for no gain). This stops being true the moment a torque
    /// source (J2, tidal, contact, control) couples the blocks
    /// (attitude.md §6.4/§9); until then, one update per logical
    /// step, over the full `dt`, is the honest placement.
    pub fn advance_attitudes(&mut self, dt: f64) {
        for attitude in self.attitudes.values_mut() {
            attitude.advance(dt);
        }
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
    /// Unchanged: no contact detection or response. When attachments
    /// exist, free bodies integrate and attached children are
    /// re-projected from their carriers (ADR-0006 §2.4); with no
    /// attachments this is exactly the plain Yoshida step.
    pub fn step(&mut self, dt: f64, config: &StepConfig) {
        super::attachment::integrate_free_bodies(self, dt, config);
        // Attitude after the translational step, over the full dt:
        // decoupled from forces (see `advance_attitudes`), so the
        // order is immaterial in v1 and after is chosen so a step
        // that returns early never advances attitude speculatively.
        self.advance_attitudes(dt);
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
        let result = super::contact::advance_with_contacts(self, dt, step, contact, filter);
        // Advance attitude exactly once, after the contact trials
        // have settled, over the full dt (attitude.md §6.3): contact
        // trials roll back translational state, but v1 attitude has
        // no contact coupling (contacts are spherical, radius-only),
        // so a single exact exponential over the whole step is
        // correct. `advance_with_contacts` does not mutate the world
        // at all for non-finite or non-positive dt, so mirror that
        // guard here.
        if dt.is_finite() && dt > 0.0 {
            self.advance_attitudes(dt);
        }
        result.events
    }
}

/// Fallback for [`PhysicsWorld::attitude_of`] when a body has no
/// entry in the attitude side table: identity orientation, zero
/// spin. A single shared static so the accessor can return a
/// reference for absent entries.
static IDENTITY_ATTITUDE: BodyAttitude = BodyAttitude {
    orientation: Quatd::IDENTITY,
    angular_velocity: Vec3d::ZERO,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, StepConfig};

    fn spinning_world() -> (PhysicsWorld, BodyId) {
        let mut world = PhysicsWorld::new();
        let id = world.add(Body::new(BodyId(0), "planet", Kind::Planet, 1.0, 1.0e6));
        world.set_attitude(
            id,
            BodyAttitude {
                orientation: Quatd::IDENTITY,
                angular_velocity: Vec3d::new(0.0, 0.25, 0.0),
            },
        );
        (world, id)
    }

    #[test]
    fn attitude_of_absent_entry_is_identity() {
        let mut world = PhysicsWorld::new();
        let id = world.add(Body::new(BodyId(0), "rock", Kind::Asteroid, 1.0, 10.0));
        assert_eq!(world.attitude_of(id), &BodyAttitude::identity());
        assert_eq!(
            world.attitude_of(BodyId(999)),
            &BodyAttitude::identity(),
            "unknown id also reads as identity"
        );
        assert!(world.attitudes.is_empty(), "add must create no entry");
    }

    #[test]
    fn set_attitude_round_trips_through_accessors() {
        let (mut world, id) = spinning_world();
        assert_eq!(
            world.attitude_of(id).angular_velocity,
            Vec3d::new(0.0, 0.25, 0.0)
        );
        world.set_attitude(id, BodyAttitude::identity());
        assert_eq!(world.attitude_of(id), &BodyAttitude::identity());
    }

    #[test]
    fn surface_normal_maps_local_y_through_orientation() {
        let (mut world, id) = spinning_world();
        // Identity orientation: local +Y stays +Y.
        let body = world.get(id).unwrap().clone();
        assert_eq!(world.surface_normal(&body, Vec3d::Y), Vec3d::Y);
        // Rotate 90° about X: local +Y maps to barycentric +Z.
        world.set_attitude(
            id,
            BodyAttitude {
                orientation: Quatd::from_axis_angle(Vec3d::X, std::f64::consts::FRAC_PI_2),
                angular_velocity: Vec3d::ZERO,
            },
        );
        let normal = world.surface_normal(&body, Vec3d::Y);
        assert!(
            normal.distance(Vec3d::Z) < 1e-12,
            "local +Y through 90° about X: {normal} vs +Z"
        );
        // Non-unit local directions are normalised; zero stays zero.
        assert_eq!(
            world.surface_normal(&body, Vec3d::new(0.0, 5.0, 0.0)),
            normal
        );
        assert_eq!(world.surface_normal(&body, Vec3d::ZERO), Vec3d::ZERO);
    }

    #[test]
    fn step_advances_attitudes_without_touching_positions() {
        let (mut world, id) = spinning_world();
        // A lone body feels no gravity: its position is untouched by
        // the Yoshida step, so any position change would be an
        // attitude leak into translation. The attitude, meanwhile,
        // must rotate by exactly ω·dt.
        let before = world.get(id).unwrap().position;
        let cfg = StepConfig::default();
        world.step(2.0, &cfg);
        assert_eq!(world.get(id).unwrap().position, before);
        let angle: f64 = 0.25 * 2.0;
        let marker = world.attitude_of(id).orientation * Vec3d::Z;
        let expected = Vec3d::new(angle.sin(), 0.0, angle.cos());
        assert!(
            marker.distance(expected) < 1e-12,
            "step attitude: {marker} vs expected {expected}"
        );
    }

    #[test]
    fn step_with_contacts_advances_attitudes_once() {
        use crate::{CollisionFilter, ContactConfig};
        let (mut world, id) = spinning_world();
        let events = world.step_with_contacts(
            2.0,
            &StepConfig::default(),
            &ContactConfig::default(),
            &CollisionFilter::default(),
        );
        assert!(events.is_empty());
        let angle: f64 = 0.25 * 2.0;
        let marker = world.attitude_of(id).orientation * Vec3d::Z;
        assert!(
            marker.distance(Vec3d::new(angle.sin(), 0.0, angle.cos())) < 1e-12,
            "contact step attitude: {marker}"
        );
    }

    #[test]
    fn remove_prunes_attitude_and_merge_keeps_survivor_only() {
        let mut world = PhysicsWorld::new();
        let heavy = world.add(Body::new(BodyId(0), "heavy", Kind::Planet, 10.0, 1.0));
        let light = world.add(Body::new(BodyId(0), "light", Kind::Planet, 1.0, 1.0));
        world.set_attitude(
            heavy,
            BodyAttitude {
                angular_velocity: Vec3d::new(0.0, 0.1, 0.0),
                ..BodyAttitude::identity()
            },
        );
        world.set_attitude(
            light,
            BodyAttitude {
                angular_velocity: Vec3d::new(0.0, 0.9, 0.0),
                ..BodyAttitude::identity()
            },
        );
        assert_eq!(world.merge(heavy, light), Some(heavy));
        assert!(
            !world.attitudes.contains_key(&light),
            "absorbed entry must be dropped"
        );
        assert_eq!(
            world.attitude_of(heavy).angular_velocity,
            Vec3d::new(0.0, 0.1, 0.0),
            "survivor attitude untouched (no ω averaging)"
        );
        world.remove(heavy);
        assert!(world.attitudes.is_empty(), "remove must prune the attitude");
    }

    #[test]
    fn world_serialization_roundtrip_preserves_attitudes() {
        let (world, id) = spinning_world();
        let json = serde_json::to_string(&world).expect("serialize world");
        let restored: PhysicsWorld = serde_json::from_str(&json).expect("deserialize world");
        assert_eq!(restored.attitude_of(id), world.attitude_of(id));
        assert_eq!(restored.attitudes.len(), 1);
    }

    #[test]
    fn pre_attitude_snapshot_deserializes_with_empty_attitudes() {
        // A snapshot written before the side table existed has no
        // `attitudes` key; `#[serde(default)]` must load it as
        // empty (all bodies identity/zero), not fail.
        let mut world = PhysicsWorld::new();
        world.add(Body::new(BodyId(0), "rock", Kind::Asteroid, 1.0, 10.0));
        let mut json = serde_json::to_string(&world).expect("serialize world");
        // Strip the (empty) attitudes field to simulate an old file.
        json = json.replacen(",\"attitudes\":{}", "", 1);
        assert!(
            !json.contains("attitudes"),
            "fixture must omit attitudes: {json}"
        );
        let restored: PhysicsWorld = serde_json::from_str(&json).expect("old snapshot loads");
        assert!(restored.attitudes.is_empty());
        assert_eq!(restored.attitude_of(BodyId(1)), &BodyAttitude::identity());
    }
}
