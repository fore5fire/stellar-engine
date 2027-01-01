//! Contact response: TOI-accurate advance, inelastic impulse, body-body
//! merge, and collision filters.
//!
//! Implements ADR-0006 §1 (which supersedes PLAN-v0.2 §2.1 where they
//! differ). This module is pure Rust + `glam` + `serde`, f64 barycentric
//! only — no Bevy, no I/O, no f32.
//!
//! ## Algorithm (`advance_with_contacts`)
//!
//! Each logical substep `dt` is solved iteratively, at most
//! `ContactConfig::max_contacts_per_substep` resolutions:
//!
//! 1. Trial-integrate **all** free bodies over the remaining interval
//!    with the frozen Yoshida/leapfrog integrator. The chord between the
//!    pre- and post-trial states is therefore gravity-shaped, unlike a
//!    constant-velocity `p + v·dt` prediction.
//! 2. Find the earliest contact on that integrated chord with an
//!    all-pairs scan in `world.bodies` index order, using a swept
//!    closest-approach prefilter and the frozen
//!    [`crate::collision::time_of_impact`] narrow phase (sphere-sphere).
//! 3. If there is no hit, commit the trial state (bitwise identical to
//!    `world.step` when no contacts are active).
//! 4. Otherwise rewind to the pre-trial state and advance **all** bodies
//!    to the time of impact `s*` by chord interpolation
//!    (`p = p0 + s*·(p1-p0)`, `v = v0 + s*·(v1-v0)`). This is an
//!    approximation: the quadratic TOI is exact only for the straight
//!    chord, so curvature error is `O(h²·a_rel)` (sagitta
//!    `~0.5·|a_rel|·remaining²`). Callers must keep substeps small enough
//!    that the sagitta stays ≪ the smallest collider radius near a body.
//!    Gravity is reflected in the chord itself via the trial integration,
//!    not by re-integrating the partial interval. Resolve the pair
//!    (§1.4/§1.5), then loop on the remaining time.
//!
//! `external_accel` is piecewise constant over the substep: the
//! integrator zeroes it at the end of every trial, so the substep-start
//! snapshot is restored before every trial (via the pre-trial backup)
//! and zeroed once at the end, keeping the total impulse exactly
//! `a_ext · dt`.
//!
//! ## Response
//!
//! * Ship pairs (and body-body pairs when `body_body_merge` is off):
//!   inelastic impulse — position correction mass-weighted, normal
//!   relative velocity removed (restitution 0 by default; config-only
//!   `restitution > 0` bounces), tangential component preserved (slide).
//! * Non-ship pairs with `body_body_merge` on: inelastic merge —
//!   momentum and pair barycentre conserved, mass summed, radius from
//!   volume conservation `(r_s³ + r_a³)^(1/3)`. Kinetic energy is lost;
//!   do not claim energy conservation for merges. Survivor is the
//!   heavier body (tie: lower `BodyId`).
//!
//! ## Hysteresis
//!
//! Resolved pairs are recorded in `PhysicsWorld::contact_state`
//! (`ContactState`, serialized). A pair is excluded from re-querying
//! while its record is active; at the start of later substeps a still-
//! near pair (`|d| <= R + contact_tolerance·max(R, 1.0)`) that is
//! approaching is pushed/impulsed silently (no new event). Separation
//! beyond the tolerance prunes the record, so a later approach starts a
//! fresh episode and emits a new event. Events are emitted once per
//! contact episode, in resolution order.
//!
//! ## Filters
//!
//! `CollisionFilter` is plain per-call data, **not** a `Body` field
//! (ADR-0006 §1.1/§5.7: adding one would break `Body` serde/struct
//! compatibility). Decorative/visual bodies are excluded two ways:
//! bodies with a non-finite or `<= 0` radius have no collider, and
//! `excluded_pairs` can force-exclude any canonical pair. Docked
//! children (attachment state, W2.1) are excluded dynamically via
//! `world.attachments.is_child`.
//!
//! ## Determinism
//!
//! Pair scans iterate `world.bodies` in index order; canonical pair
//! orientation is by ascending `BodyId`; ties on `s` break by canonical
//! `(min_id, max_id)`. All state maps are `BTreeMap`/`BTreeSet`. No
//! parallel reduction, no `HashMap` iteration in the contact loop.

use super::{
    Body, BodyId, Kind, PhysicsWorld, StepConfig, Vec3d,
    collision::{Hit, time_of_impact},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// v0.2 is sphere-only; new variants are additive later.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Collider {
    Sphere { radius: f64 },
}

/// Accessor seam: `body.radius` remains authoritative in v0.2 and `Body`
/// gains no new fields. A non-finite or non-positive radius means
/// "no collider" (decorative/visual body).
pub fn collider_of(body: &Body) -> Option<Collider> {
    if body.radius.is_finite() && body.radius > 0.0 {
        Some(Collider::Sphere {
            radius: body.radius,
        })
    } else {
        None
    }
}

/// Narrow-phase seam over colliders; v0.2 dispatches Sphere-Sphere to
/// the frozen `time_of_impact(d0, delta, ra + rb)`.
pub fn toi_colliders(a: &Collider, b: &Collider, d0: Vec3d, delta: Vec3d) -> Option<Hit> {
    match (a, b) {
        (Collider::Sphere { radius: ra }, Collider::Sphere { radius: rb }) => {
            time_of_impact(d0, delta, ra + rb)
        }
    }
}

/// Contact solver configuration. Defaults: fully inelastic (restitution
/// 0, stop/slide), body-body merge on, at most 4 resolutions per
/// substep.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContactConfig {
    /// Normal restitution; 0.0 = fully inelastic (stop/slide). Default 0.0.
    pub restitution: f64,
    /// Body-body (non-ship) response: true = merge with momentum
    /// conservation, false = inelastic impulse (stop/slide). Default true.
    pub body_body_merge: bool,
    /// Maximum contact resolutions within one logical substep. Default 4.
    pub max_contacts_per_substep: u32,
    /// Relative separation tolerance for active-contact hysteresis.
    /// Effective tolerance = `contact_tolerance * max(R, 1.0)`,
    /// `R = r_a + r_b`. Default 1e-9.
    pub contact_tolerance: f64,
    /// Relative normal speed threshold (m/s) below which an active pair
    /// is treated as resting/sliding rather than newly approaching.
    /// Default 1e-9.
    pub approach_tolerance: f64,
}

impl Default for ContactConfig {
    fn default() -> Self {
        Self {
            restitution: 0.0,
            body_body_merge: true,
            max_contacts_per_substep: 4,
            contact_tolerance: 1e-9,
            approach_tolerance: 1e-9,
        }
    }
}

/// Per-call collision filter (plain data, not a `Body` field; see module
/// docs). Defaults: ships collide with bodies, ships do not collide
/// with each other (single ship in v0.2), bodies collide with bodies.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CollisionFilter {
    pub ship_vs_body: bool,
    pub ship_vs_ship: bool,
    pub body_vs_body: bool,
    /// Canonical (min_id, max_id) pairs forcibly excluded. `BTreeSet`
    /// so iteration/inspection is deterministic.
    pub excluded_pairs: BTreeSet<(BodyId, BodyId)>,
}

impl Default for CollisionFilter {
    fn default() -> Self {
        Self {
            ship_vs_body: true,
            ship_vs_ship: false,
            body_vs_body: true,
            excluded_pairs: BTreeSet::new(),
        }
    }
}

impl CollisionFilter {
    /// Whether kind rules + explicit exclusions allow this pair.
    /// Collider presence and pinned-child checks are done by callers.
    pub fn allows(&self, a: &Body, b: &Body) -> bool {
        if self.excluded_pairs.contains(&(canonical(a.id, b.id))) {
            return false;
        }
        let a_ship = a.kind == Kind::Ship;
        let b_ship = b.kind == Kind::Ship;
        match (a_ship, b_ship) {
            (true, true) => self.ship_vs_ship,
            (true, false) | (false, true) => self.ship_vs_body,
            (false, false) => self.body_vs_body,
        }
    }
}

/// Outcome of a resolved contact.
#[derive(Clone, Debug, PartialEq)]
pub enum ContactOutcome {
    /// Inelastic (or configured restitution) normal impulse applied.
    /// `normal_impulse` is the scalar magnitude `j >= 0` along the
    /// normal b->a.
    Impulse { normal_impulse: f64 },
    /// Body-body merge performed; `absorbed` was removed from the world.
    Merge { survivor: BodyId, absorbed: BodyId },
}

/// One resolved contact episode. `a` has the smaller `BodyId`, `b` the
/// larger; `normal` points from `b` to `a`. `toi_s` is measured from
/// the start of the logical substep. Speeds are pre-response.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactEvent {
    pub a: BodyId,
    pub b: BodyId,
    pub toi_s: f64,
    /// Barycentric contact point at TOI, f64: `p_b + normal * r_b`
    /// (when separated exactly); midpoint of centres if `R == 0`.
    pub point: Vec3d,
    pub normal: Vec3d,
    /// `|v_a - v_b|` at TOI, m/s.
    pub relative_speed: f64,
    /// `(v_a - v_b) . normal` at TOI, m/s; negative = approaching.
    pub normal_speed: f64,
    pub outcome: ContactOutcome,
}

/// Result of one `advance_with_contacts` logical substep.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactStepResult {
    /// Chronological resolution order (non-decreasing `toi_s` for the
    /// earliest-first loop, canonical pair tie-break). Only new
    /// contact episodes emit events.
    pub events: Vec<ContactEvent>,
    /// True if `max_contacts_per_substep` was exhausted and the
    /// remainder of the substep was discarded (deterministic halt,
    /// not an error). The state is left at the last resolved contact.
    pub saturated: bool,
}

/// One active (persistent) contact record.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContactRecord {
    pub last_normal: Vec3d,
    pub last_normal_speed: f64,
    pub last_sim_time_s: f64,
}

/// Persistent contact state stored on `PhysicsWorld` (serialized,
/// `#[serde(default)]` at the call site) so a snapshot taken at a
/// substep boundary immediately after a contact replays bitwise.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContactState {
    /// Canonical (min_id, max_id) -> record. `BTreeMap` for
    /// deterministic iteration and serialization.
    pub active: BTreeMap<(BodyId, BodyId), ContactRecord>,
}

fn canonical(a: BodyId, b: BodyId) -> (BodyId, BodyId) {
    if a <= b { (a, b) } else { (b, a) }
}

fn inv_mass(mass: f64) -> f64 {
    if mass.is_finite() && mass > 0.0 {
        1.0 / mass
    } else {
        0.0
    }
}

fn separation_tolerance(contact: &ContactConfig, radius_sum: f64) -> f64 {
    contact.contact_tolerance * radius_sum.max(1.0)
}

/// Pair eligibility for a *new* contact query: colliders, filter,
/// pinned children, and not already active.
fn eligible_new(world: &PhysicsWorld, a: &Body, b: &Body, filter: &CollisionFilter) -> bool {
    if collider_of(a).is_none() || collider_of(b).is_none() {
        return false;
    }
    if world.attachments.is_child(a.id) || world.attachments.is_child(b.id) {
        return false;
    }
    if !filter.allows(a, b) {
        return false;
    }
    !world
        .contact_state
        .active
        .contains_key(&canonical(a.id, b.id))
}

/// Swept closest-approach prefilter on the chord: true iff the minimum
/// distance between the two centre chords is within `radius_sum`
/// (conservative relative epsilon, mirroring `collision.rs`). Necessary,
/// not sufficient — the narrow phase decides.
fn closest_approach_within(d0: Vec3d, delta: Vec3d, radius_sum: f64) -> bool {
    let a = delta.dot(delta);
    let s_star = if a == 0.0 {
        0.0
    } else {
        (-(d0.dot(delta)) / a).clamp(0.0, 1.0)
    };
    (d0 + delta * s_star).length() <= radius_sum * (1.0 + 1e-12) + 1e-12
}

/// Mass-weighted position correction: push the pair apart along
/// `normal` (b->a) to exactly `radius_sum` if penetrating.
fn separate(world: &mut PhysicsWorld, ia: usize, ib: usize, normal: Vec3d, radius_sum: f64) {
    let d = world.bodies[ia].position - world.bodies[ib].position;
    let dist = d.length();
    if dist >= radius_sum || !dist.is_finite() {
        return;
    }
    let corr = radius_sum - dist;
    let (ma, mb) = (world.bodies[ia].mass, world.bodies[ib].mass);
    let a_valid = ma.is_finite() && ma > 0.0;
    let b_valid = mb.is_finite() && mb > 0.0;
    if a_valid && b_valid {
        let inv_a = 1.0 / ma;
        let inv_b = 1.0 / mb;
        let w = corr / (inv_a + inv_b);
        world.bodies[ia].position += normal * (w * inv_a);
        world.bodies[ib].position -= normal * (w * inv_b);
    } else if !a_valid && !b_valid {
        // Both degenerate: move `a` by the full correction, leave `b`.
        world.bodies[ia].position += normal * corr;
    } else if !a_valid {
        world.bodies[ia].position += normal * corr;
    } else {
        world.bodies[ib].position -= normal * corr;
    }
}

/// Apply the §1.4 normal impulse if approaching. Returns
/// `(normal_impulse_j, pre_normal_speed, pre_relative_speed)`.
fn apply_impulse(
    world: &mut PhysicsWorld,
    ia: usize,
    ib: usize,
    normal: Vec3d,
    contact: &ContactConfig,
) -> (f64, f64, f64) {
    let v_rel = world.bodies[ia].velocity - world.bodies[ib].velocity;
    let relative_speed = v_rel.length();
    let vn = v_rel.dot(normal);
    let mut j = 0.0;
    if vn < 0.0 {
        let inv_a = inv_mass(world.bodies[ia].mass);
        let inv_b = inv_mass(world.bodies[ib].mass);
        let inv_sum = inv_a + inv_b;
        if inv_sum > 0.0 && inv_sum.is_finite() {
            j = -(1.0 + contact.restitution) * vn / inv_sum;
            world.bodies[ia].velocity += normal * (j * inv_a);
            world.bodies[ib].velocity -= normal * (j * inv_b);
        }
    }
    (j, vn, relative_speed)
}

fn contact_point(ia_pos: Vec3d, ib_pos: Vec3d, normal: Vec3d, rb: f64, radius_sum: f64) -> Vec3d {
    if radius_sum == 0.0 {
        (ia_pos + ib_pos) * 0.5
    } else {
        ib_pos + normal * rb
    }
}

/// Prune active records whose pair is gone, filtered, pinned, or
/// separated beyond tolerance, and silently enforce still-active pairs
/// (position correction if penetrating, impulse if approaching).
/// No events are emitted. Used at the start of a substep and after a
/// committed trial integration.
fn enforce_active_contacts(
    world: &mut PhysicsWorld,
    contact: &ContactConfig,
    filter: &CollisionFilter,
) {
    let keys: Vec<(BodyId, BodyId)> = world.contact_state.active.keys().copied().collect();
    for (a_id, b_id) in keys {
        let (Some(ia), Some(ib)) = (world.index_of(a_id), world.index_of(b_id)) else {
            world.contact_state.active.remove(&(a_id, b_id));
            continue;
        };
        let (a_kind, b_kind, a_rad, b_rad) = {
            let (a, b) = (&world.bodies[ia], &world.bodies[ib]);
            (a.kind, b.kind, a.radius, b.radius)
        };
        let a_body = &world.bodies[ia];
        let b_body = &world.bodies[ib];
        let still_valid = collider_of(a_body).is_some()
            && collider_of(b_body).is_some()
            && !world.attachments.is_child(a_id)
            && !world.attachments.is_child(b_id)
            && filter.allows(a_body, b_body);
        if !still_valid {
            world.contact_state.active.remove(&(a_id, b_id));
            continue;
        }
        let _ = (a_kind, b_kind, a_rad, b_rad);
        let d = world.bodies[ia].position - world.bodies[ib].position;
        let dist = d.length();
        let radius_sum = a_rad + b_rad;
        if dist > radius_sum + separation_tolerance(contact, radius_sum) {
            world.contact_state.active.remove(&(a_id, b_id));
            continue;
        }
        let normal = if dist > 0.0 { d / dist } else { Vec3d::X };
        let v_rel = world.bodies[ia].velocity - world.bodies[ib].velocity;
        let vn = v_rel.dot(normal);
        if dist < radius_sum {
            separate(world, ia, ib, normal, radius_sum);
        }
        if vn < -contact.approach_tolerance {
            // Silent: persistent contact, no new episode event.
            // `apply_impulse` recomputes `vn` from (unchanged)
            // velocities; keep the record's last_normal_speed fresh.
            let (_j, vn_pre, _rel) = apply_impulse(world, ia, ib, normal, contact);
            if let Some(rec) = world.contact_state.active.get_mut(&(a_id, b_id)) {
                rec.last_normal = normal;
                rec.last_normal_speed = vn_pre;
                rec.last_sim_time_s = world.sim_time_s;
            }
        }
    }
}

/// Advance `world` by one logical substep `dt` with contacts enabled.
/// See module docs and ADR-0006 §1.3. `dt <= 0` or non-finite returns
/// an empty result without mutating the world. On success, advances
/// `world.step_count` and `world.sim_time_s` by exactly one substep,
/// even when `saturated`.
pub fn advance_with_contacts(
    world: &mut PhysicsWorld,
    dt: f64,
    step: &StepConfig,
    contact: &ContactConfig,
    filter: &CollisionFilter,
) -> ContactStepResult {
    if !dt.is_finite() || dt <= 0.0 {
        return ContactStepResult::default();
    }

    // Persistent contacts from previous substeps: prune separated /
    // invalid pairs and silently enforce still-touching ones.
    enforce_active_contacts(world, contact, filter);
    world.clear_accel_cache();

    let mut remaining = dt;
    let mut elapsed = 0.0;
    let mut events: Vec<ContactEvent> = Vec::new();
    let mut resolutions: u32 = 0;
    let mut saturated = false;

    // At most `max_contacts_per_substep` resolutions, plus one final
    // trial check (iteration == max) so remaining time still elapses
    // when the last resolution was the final contact.
    loop {
        if remaining <= 0.0 {
            break;
        }
        let backup: Vec<Body> = world.bodies.clone();
        let backup_contact_state = world.contact_state.clone();

        // 1. Trial-integrate free bodies over the remaining interval
        //    (attached children are excluded and re-projected from
        //    their carriers, ADR-0006 §2.4). Consumes (zeroes)
        //    external_accel; the backup restores it below.
        super::attachment::integrate_free_bodies(world, remaining, step);
        let trial: Vec<Body> = world.bodies.clone();

        // 2. Earliest contact on the integrated chord, canonical order.
        let mut best: Option<(f64, BodyId, BodyId, Hit)> = None;
        for i in 0..backup.len() {
            for j in (i + 1)..backup.len() {
                let (a_id, b_id) = canonical(backup[i].id, backup[j].id);
                let (ia, ib) = if backup[i].id == a_id { (i, j) } else { (j, i) };
                let (a0, b0) = (&backup[ia], &backup[ib]);
                let (a1, b1) = (&trial[ia], &trial[ib]);
                if !eligible_new(world, a0, b0, filter) {
                    continue;
                }
                let (Some(ca), Some(cb)) = (collider_of(a0), collider_of(b0)) else {
                    continue;
                };
                let (Collider::Sphere { radius: ra }, Collider::Sphere { radius: rb }) = (ca, cb);
                let d0 = a0.position - b0.position;
                let delta = (a1.position - a0.position) - (b1.position - b0.position);
                if !closest_approach_within(d0, delta, ra + rb) {
                    continue;
                }
                if let Some(hit) = toi_colliders(&ca, &cb, d0, delta) {
                    let better = match &best {
                        None => true,
                        Some((bs, ba, bb, _)) => {
                            hit.s < *bs || (hit.s == *bs && (a_id, b_id) < (*ba, *bb))
                        }
                    };
                    if better {
                        best = Some((hit.s, a_id, b_id, hit));
                    }
                }
            }
        }

        let Some((s, a_id, b_id, hit)) = best else {
            // No contact: commit the trial state. Active pairs stay
            // active (enforced below); if none were active this is
            // bitwise identical to `world.step`.
            world.contact_state = backup_contact_state;
            enforce_active_contacts(world, contact, filter);
            break;
        };

        if resolutions >= contact.max_contacts_per_substep {
            // Resolution cap already spent by previous iterations.
            // Discard the remainder from the last resolved state.
            world.bodies = backup;
            world.contact_state = backup_contact_state;
            world.clear_accel_cache();
            saturated = true;
            break;
        }

        // 3. Rewind and advance ALL bodies to the TOI by chord
        //    interpolation between backup (state0) and trial (state1).
        world.bodies = backup;
        world.clear_accel_cache();
        for body in &mut world.bodies {
            let t = trial
                .iter()
                .find(|t| t.id == body.id)
                .expect("trial/body id");
            body.position += (t.position - body.position) * s;
            body.velocity += (t.velocity - body.velocity) * s;
        }
        // Pinned children are re-projected from their carriers at
        // t*, not chord-interpolated (ADR-0006 §2.4).
        super::attachment::project_attachments(world);

        let advanced = s * remaining;
        elapsed += advanced;
        remaining -= advanced;
        if remaining < 0.0 && remaining > -1e-15 * dt {
            remaining = 0.0;
        }
        resolutions += 1;

        // 4. Resolve the pair at the interpolated state. A merge may
        //    have changed a carrier's state; re-project docked
        //    children onto their (possibly merged) carriers.
        resolve_hit(world, a_id, b_id, hit, contact, elapsed, &mut events);
        super::attachment::project_attachments(world);
    }

    // External accelerations are instantaneous: zero once at the end
    // of the logical substep (the integrator zeroed them on every
    // trial; restore-on-rewind made each trial see the full snapshot,
    // so split pieces sum to exactly `a_ext * dt`).
    for body in &mut world.bodies {
        body.external_accel = Vec3d::ZERO;
    }
    world.step_count += 1;
    world.sim_time_s += dt;
    ContactStepResult { events, saturated }
}

/// Resolve one hit pair at the current (TOI-interpolated) state and
/// push its event. Merge for non-ship pairs when configured, else
/// inelastic impulse. New episodes only are recorded/announced here;
/// callers have already excluded active pairs.
fn resolve_hit(
    world: &mut PhysicsWorld,
    a_id: BodyId,
    b_id: BodyId,
    hit: Hit,
    contact: &ContactConfig,
    elapsed: f64,
    events: &mut Vec<ContactEvent>,
) {
    let (Some(ia), Some(ib)) = (world.index_of(a_id), world.index_of(b_id)) else {
        return;
    };
    let (a_kind, b_kind, ra, rb) = {
        let (a, b) = (&world.bodies[ia], &world.bodies[ib]);
        (a.kind, b.kind, a.radius, b.radius)
    };
    let radius_sum = ra + rb;
    let d = world.bodies[ia].position - world.bodies[ib].position;
    let dist = d.length();
    let normal = if dist > 0.0 { d / dist } else { hit.normal };
    let pre_v_rel = world.bodies[ia].velocity - world.bodies[ib].velocity;
    let relative_speed = pre_v_rel.length();
    let normal_speed = pre_v_rel.dot(normal);
    let point_before = contact_point(
        world.bodies[ia].position,
        world.bodies[ib].position,
        normal,
        rb,
        radius_sum,
    );

    let is_merge = contact.body_body_merge && a_kind != Kind::Ship && b_kind != Kind::Ship;
    if is_merge {
        // Merge at the TOI state, before any penetration correction.
        // `world.merge` determines the survivor (heavier, tie lower id),
        // removes the absorbed body, clears the accel cache, and
        // prunes contact state.
        let Some(survivor) = world.merge(a_id, b_id) else {
            return;
        };
        let absorbed = if survivor == a_id { b_id } else { a_id };
        events.push(ContactEvent {
            a: a_id,
            b: b_id,
            toi_s: elapsed,
            point: point_before,
            normal,
            relative_speed,
            normal_speed,
            outcome: ContactOutcome::Merge { survivor, absorbed },
        });
        return;
    }

    // Impulse: position correction first (event point uses the
    // projected state), then the normal impulse. Tangential
    // velocity is untouched — the ship slides.
    separate(world, ia, ib, normal, radius_sum);
    let point = contact_point(
        world.bodies[ia].position,
        world.bodies[ib].position,
        normal,
        rb,
        radius_sum,
    );
    let (j, _vn, _rel) = apply_impulse(world, ia, ib, normal, contact);
    world.contact_state.active.insert(
        (a_id, b_id),
        ContactRecord {
            last_normal: normal,
            last_normal_speed: normal_speed,
            last_sim_time_s: world.sim_time_s + elapsed,
        },
    );
    events.push(ContactEvent {
        a: a_id,
        b: b_id,
        toi_s: elapsed,
        point,
        normal,
        relative_speed,
        normal_speed,
        outcome: ContactOutcome::Impulse { normal_impulse: j },
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{C, Integrator};

    fn body(id: u64, kind: Kind, mass: f64, radius: f64, pos: Vec3d, vel: Vec3d) -> Body {
        let mut b = Body::new(BodyId(id), format!("body-{id}"), kind, mass, radius);
        b.position = pos;
        b.velocity = vel;
        b
    }

    fn step_cfg() -> StepConfig {
        // Softening 1.0 m (the `StepConfig::default` value): a trial
        // endpoint landing exactly on a body centre must not make
        // gravity singular. Masses in these tests are chosen so the
        // remaining gravity effect is negligible at the tolerances
        // asserted.
        StepConfig {
            integrator: Integrator::Yoshida4,
            softening: 1.0,
            pn: false,
        }
    }

    fn cfg() -> ContactConfig {
        ContactConfig::default()
    }

    fn filt() -> CollisionFilter {
        CollisionFilter::default()
    }

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn separation(world: &PhysicsWorld, a: BodyId, b: BodyId) -> f64 {
        (world.get(a).unwrap().position - world.get(b).unwrap().position).length()
    }

    #[test]
    fn toi_colliders_sphere_parity() {
        let d0 = Vec3d::new(1000.0, 0.0, 0.0);
        let delta = Vec3d::new(-2000.0, 0.0, 0.0);
        let via_colliders = toi_colliders(
            &Collider::Sphere { radius: 10.0 },
            &Collider::Sphere { radius: 10.0 },
            d0,
            delta,
        );
        assert_eq!(via_colliders, time_of_impact(d0, delta, 20.0));
        assert!(via_colliders.is_some());
    }

    #[test]
    fn collider_of_rejects_decorative() {
        assert!(collider_of(&body(1, Kind::Other, 1.0, 0.0, Vec3d::ZERO, Vec3d::ZERO)).is_none());
        assert!(collider_of(&body(1, Kind::Other, 1.0, -5.0, Vec3d::ZERO, Vec3d::ZERO)).is_none());
        assert!(
            collider_of(&body(
                1,
                Kind::Other,
                1.0,
                f64::NAN,
                Vec3d::ZERO,
                Vec3d::ZERO
            ))
            .is_none()
        );
        assert_eq!(
            collider_of(&body(1, Kind::Ship, 1.0, 10.0, Vec3d::ZERO, Vec3d::ZERO)),
            Some(Collider::Sphere { radius: 10.0 })
        );
    }

    #[test]
    fn impact_advances_to_toi_not_early() {
        // Ship 1000 m/s at a 1e6 kg planet 1000 m ahead; R = 30 m, so
        // contact at 970 m / 0.97 s in a 1 s substep. The ship must
        // stop at the contact point, not one substep early and not
        // through the planet.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            20.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1);
        assert!(!result.saturated);
        let ev = &result.events[0];
        assert_eq!((ev.a, ev.b), (BodyId(1), BodyId(2)));
        assert!(approx(ev.toi_s, 0.97, 1e-3), "toi_s = {}", ev.toi_s);
        assert!(ev.normal.distance(Vec3d::NEG_X) < 1e-12, "{:?}", ev.normal);
        assert!(approx(ev.normal_speed, -1000.0, 1e-6));
        assert!(approx(ev.relative_speed, 1000.0, 1e-6));
        assert!(matches!(ev.outcome, ContactOutcome::Impulse { .. }));
        let ship = world.get(BodyId(1)).unwrap();
        assert!(
            approx(ship.position.x, 970.0, 1e-3),
            "ship x = {} (contact at 970)",
            ship.position.x
        );
        assert!(
            ship.velocity.length() < 1e-3,
            "ship vel {:?}",
            ship.velocity
        );
        assert!(
            approx(separation(&world, BodyId(1), BodyId(2)), 30.0, 1e-3),
            "separation {}",
            separation(&world, BodyId(1), BodyId(2))
        );
        assert_eq!(world.step_count, 1);
        assert_eq!(world.sim_time_s, 1.0);
    }

    #[test]
    fn head_on_09c_ship_stops() {
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1000.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(0.9 * C, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e12,
            100_000.0,
            Vec3d::new(4.0e6, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0 / 60.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1, "events: {:?}", result.events);
        let ev = &result.events[0];
        let expected_toi = (4.0e6 - 100_010.0) / (0.9 * C);
        assert!(
            approx(ev.toi_s, expected_toi, 1e-9),
            "toi {} vs {expected_toi}",
            ev.toi_s
        );
        assert!(approx(ev.relative_speed, 0.9 * C, 1e-3));
        let ship = world.get(BodyId(1)).unwrap();
        // Ship stops (planet recoil negligible): |v| << 0.9c, and it
        // does not tunnel past the planet's near surface.
        assert!(ship.velocity.length() < 1.0, "ship vel {:?}", ship.velocity);
        assert!(
            ship.position.x <= 4.0e6 - 100_000.0 + 1.0,
            "tunneled: x = {}",
            ship.position.x
        );
        assert!(ship.position.x > 2.99e6, "x = {}", ship.position.x);
        assert!(approx(
            separation(&world, BodyId(1), BodyId(2)),
            100_010.0,
            1.0
        ));
    }

    #[test]
    fn speed_invariant_contact() {
        // Same geometry (distance 1000, R = 20, displacement 2000):
        // TOI fraction 980/2000 at 1 m/s, 1e4 m/s and 0.99c, no
        // tunnelling at any speed.
        for speed in [1.0, 1.0e4, 0.99 * C] {
            let dt = 2000.0 / speed;
            let mut world = PhysicsWorld::new();
            world.add(body(
                1,
                Kind::Ship,
                1.0,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(speed, 0.0, 0.0),
            ));
            world.add(body(
                2,
                Kind::Planet,
                1.0e6,
                10.0,
                Vec3d::new(1000.0, 0.0, 0.0),
                Vec3d::ZERO,
            ));
            let result = advance_with_contacts(&mut world, dt, &step_cfg(), &cfg(), &filt());
            assert_eq!(result.events.len(), 1, "speed {speed}: {:?}", result.events);
            let ev = &result.events[0];
            assert!(
                approx(ev.toi_s, 980.0 / speed, (980.0 / speed) * 1e-6),
                "speed {speed}: toi {} vs {}",
                ev.toi_s,
                980.0 / speed
            );
            assert!(
                approx(ev.toi_s / dt, 0.49, 1e-6),
                "speed {speed}: fraction {}",
                ev.toi_s / dt
            );
            let ship = world.get(BodyId(1)).unwrap();
            assert!(
                ship.position.x <= 980.0 + 1e-2,
                "speed {speed}: tunneled x={}",
                ship.position.x
            );
            assert!(
                approx(separation(&world, BodyId(1), BodyId(2)), 20.0, 1e-3),
                "speed {speed}: separation {}",
                separation(&world, BodyId(1), BodyId(2))
            );
        }
    }

    #[test]
    fn inelastic_ship_contact_slides() {
        // Ship velocity (1000, 300); the planet centre sits on the
        // ship's trajectory line, offset 10 m perpendicular to it
        // (impact parameter 10 < R = 30, so it hits, not grazes).
        // After the inelastic impulse the velocity must be exactly
        // the pre-impact velocity minus its normal component: normal
        // velocity removed, tangent preserved (slide).
        let v = Vec3d::new(1000.0, 300.0, 0.0);
        let v_hat = v / v.length();
        let perp = Vec3d::new(-v_hat.y, v_hat.x, 0.0);
        let planet_pos = v_hat * 1000.0 + perp * 10.0;
        let mut world = PhysicsWorld::new();
        world.add(body(1, Kind::Ship, 1.0, 10.0, Vec3d::ZERO, v));
        world.add(body(2, Kind::Planet, 1.0e6, 20.0, planet_pos, Vec3d::ZERO));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1, "{:?}", result.events);
        let ev = &result.events[0];
        assert!(ev.normal_speed < 0.0, "{}", ev.normal_speed);
        assert!(
            approx(ev.relative_speed, v.length(), 1e-6),
            "{}",
            ev.relative_speed
        );
        let ship = world.get(BodyId(1)).unwrap();
        // Post-impact velocity is the tangent projection of v, up to
        // the planet's negligible recoil (mass ratio 1e6).
        let expected = v - ev.normal * v.dot(ev.normal);
        assert!(
            ship.velocity.distance(expected) < 1e-3,
            "velocity {:?} vs tangent-projected {:?} (normal {:?})",
            ship.velocity,
            expected,
            ev.normal
        );
        assert!(approx(ship.velocity.dot(ev.normal), 0.0, 1e-3));
        assert!(
            separation(&world, BodyId(1), BodyId(2)) >= 30.0 - 1e-9,
            "penetration: {}",
            separation(&world, BodyId(1), BodyId(2))
        );
    }

    #[test]
    fn grazing_and_initial_overlap() {
        // Exact tangent (impact parameter = R): touches at s = 1,
        // no normal impulse.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            10.0,
            Vec3d::new(1000.0, 20.0, 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1, "{:?}", result.events);
        assert!(approx(result.events[0].toi_s, 1.0, 1e-9));
        // Gravity from the 1e6 kg planet tilts the relative velocity
        // by ~1e-7 m/s over the substep, so exact zero is not
        // expected; the impulse must still be negligible.
        assert!(approx(result.events[0].normal_speed, 0.0, 1e-6));
        assert!(matches!(
            result.events[0].outcome,
            ContactOutcome::Impulse { normal_impulse } if normal_impulse < 1e-6
        ));

        // 1e-9 relative inside the tangent: still a hit, s < 1.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            10.0,
            Vec3d::new(1000.0, 20.0 * (1.0 - 1e-9), 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1);
        assert!(result.events[0].toi_s < 1.0);

        // 1e-9 relative outside the tangent: miss.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            10.0,
            Vec3d::new(1000.0, 20.0 * (1.0 + 1e-9), 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert!(result.events.is_empty(), "{:?}", result.events);

        // Initial overlap: resolves at s = 0, finite, no explosion,
        // separation restored to R.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(990.0, 0.0, 0.0),
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            20.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 0.01, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].toi_s, 0.0);
        for b in &world.bodies {
            assert!(b.position.is_finite() && b.velocity.is_finite(), "{b:?}");
        }
        assert!(
            approx(separation(&world, BodyId(1), BodyId(2)), 30.0, 1e-6),
            "separation {}",
            separation(&world, BodyId(1), BodyId(2))
        );
    }

    /// Two independent pairs 10 km apart, merge off: pair (1, 2)
    /// closes 80 m at 100 m/s -> contact at 0.8 s, both leave at
    /// 50 m/s; pair (3, 4) closes 80 m at 50 m/s -> contact at
    /// 1.6 s, both leave at 25 m/s. Pairs cannot interact within
    /// one 2 s substep, so the second event can only be found by
    /// re-querying the remainder after the first resolution.
    /// Gravity is ~1e-8 m/s^2 at these separations.
    fn two_pair_world() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Asteroid,
            1000.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(100.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Asteroid,
            1000.0,
            10.0,
            Vec3d::new(100.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        world.add(body(
            3,
            Kind::Asteroid,
            1000.0,
            10.0,
            Vec3d::new(10_000.0, 0.0, 0.0),
            Vec3d::new(50.0, 0.0, 0.0),
        ));
        world.add(body(
            4,
            Kind::Asteroid,
            1000.0,
            10.0,
            Vec3d::new(10_100.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        world
    }

    #[test]
    fn multiple_contacts_in_one_step() {
        let mut world = two_pair_world();
        let mut c = cfg();
        c.body_body_merge = false;
        let result = advance_with_contacts(&mut world, 2.0, &step_cfg(), &c, &filt());
        assert_eq!(result.events.len(), 2, "{:?}", result.events);
        assert!(!result.saturated);
        assert_eq!(
            (result.events[0].a, result.events[0].b),
            (BodyId(1), BodyId(2))
        );
        assert_eq!(
            (result.events[1].a, result.events[1].b),
            (BodyId(3), BodyId(4))
        );
        assert!(
            approx(result.events[0].toi_s, 0.8, 1e-6),
            "{}",
            result.events[0].toi_s
        );
        assert!(
            approx(result.events[1].toi_s, 1.6, 1e-6),
            "{}",
            result.events[1].toi_s
        );
        // Pair A: contact at 80/100, then 1.2 s at 50 m/s.
        assert!(approx(
            world.get(BodyId(1)).unwrap().position.x,
            140.0,
            1e-6
        ));
        assert!(approx(
            world.get(BodyId(2)).unwrap().position.x,
            160.0,
            1e-6
        ));
        // Pair B: contact at 10080/10100, then 0.4 s at 25 m/s.
        assert!(approx(
            world.get(BodyId(3)).unwrap().position.x,
            10_090.0,
            1e-6
        ));
        assert!(approx(
            world.get(BodyId(4)).unwrap().position.x,
            10_110.0,
            1e-6
        ));
        assert!(approx(world.get(BodyId(3)).unwrap().velocity.x, 25.0, 1e-6));
    }

    #[test]
    fn saturated_when_resolution_cap_exhausted() {
        let mut world = two_pair_world();
        let mut c = cfg();
        c.body_body_merge = false;
        c.max_contacts_per_substep = 1;
        let result = advance_with_contacts(&mut world, 2.0, &step_cfg(), &c, &filt());
        assert!(result.saturated);
        assert_eq!(result.events.len(), 1);
        // State left at the first contact point; remainder discarded.
        // Interpolation advanced ALL bodies to that TOI, so pair B
        // is 0.8 s along its chord, not at its substep-start state.
        assert!(approx(world.get(BodyId(1)).unwrap().position.x, 80.0, 1e-6));
        assert!(approx(
            world.get(BodyId(2)).unwrap().position.x,
            100.0,
            1e-6
        ));
        assert!(approx(
            world.get(BodyId(3)).unwrap().position.x,
            10_040.0,
            1e-6
        ));
        assert!(approx(world.get(BodyId(3)).unwrap().velocity.x, 50.0, 1e-6));
        assert!(approx(
            world.get(BodyId(4)).unwrap().position.x,
            10_100.0,
            1e-6
        ));
        assert_eq!(world.step_count, 1);
        assert_eq!(world.sim_time_s, 2.0);
    }

    #[test]
    fn body_body_merge_conserves_momentum() {
        // dt chosen to end exactly at the TOI (3.5 s): merged state
        // must be the pair barycentre / momentum at contact.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Asteroid,
            2.0,
            10.0,
            Vec3d::new(-50.0, 0.0, 0.0),
            Vec3d::new(10.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Asteroid,
            1.0,
            20.0,
            Vec3d::new(50.0, 0.0, 0.0),
            Vec3d::new(-10.0, 0.0, 0.0),
        ));
        let p_before = Vec3d::new(2.0 * 10.0 + 1.0 * (-10.0), 0.0, 0.0);
        let result = advance_with_contacts(&mut world, 3.5, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1);
        assert!(matches!(
            result.events[0].outcome,
            ContactOutcome::Merge {
                survivor: BodyId(1),
                absorbed: BodyId(2)
            }
        ));
        assert!(approx(result.events[0].toi_s, 3.5, 1e-9));
        assert!(world.get(BodyId(2)).is_none(), "absorbed must be removed");
        let survivor = world.get(BodyId(1)).unwrap();
        assert_eq!(survivor.mass, 3.0);
        // Barycentre at TOI: (2*(-15) + 1*15) / 3 = -5.
        assert!(
            approx(survivor.position.x, -5.0, 1e-9),
            "{}",
            survivor.position.x
        );
        assert!(approx(survivor.velocity.x, 10.0 / 3.0, 1e-12));
        assert!(
            approx(survivor.radius, 9000.0f64.cbrt(), 1e-9),
            "radius {} vs {}",
            survivor.radius,
            9000.0f64.cbrt()
        );
        let p_after = survivor.velocity * survivor.mass;
        assert!(
            p_after.distance(p_before) / p_before.length() < 1e-12,
            "momentum {p_before:?} -> {p_after:?}"
        );
        assert_eq!(world.bodies.len(), 1);
    }

    #[test]
    fn merge_survivor_is_heavier_regardless_of_id_order() {
        let mut world = PhysicsWorld::new();
        // Heavier body has the larger id; it must still survive.
        world.add(body(
            1,
            Kind::Asteroid,
            1.0,
            10.0,
            Vec3d::new(-50.0, 0.0, 0.0),
            Vec3d::new(10.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Asteroid,
            3.0,
            10.0,
            Vec3d::new(50.0, 0.0, 0.0),
            Vec3d::new(-10.0, 0.0, 0.0),
        ));
        // R = 20, closing distance 80 at 20 m/s -> TOI at 4.0 s;
        // use 4.1 s so the chord root is interior (gravity rounding
        // at exactly s = 1 can land a hair outside [0, 1]).
        let result = advance_with_contacts(&mut world, 4.1, &step_cfg(), &cfg(), &filt());
        assert!(matches!(
            result.events[0].outcome,
            ContactOutcome::Merge {
                survivor: BodyId(2),
                absorbed: BodyId(1)
            }
        ));
        assert!(world.get(BodyId(1)).is_none());
        let survivor = world.get(BodyId(2)).unwrap();
        assert_eq!(survivor.mass, 4.0);
        // Momentum conserved through the merge (pre: 10 - 30 = -20).
        assert!(approx(survivor.velocity.x * survivor.mass, -20.0, 1e-9));
        // Direct merge API: same survivor policy, None on missing ids.
        let mut w2 = PhysicsWorld::new();
        w2.add(body(5, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        w2.add(body(
            6,
            Kind::Asteroid,
            2.0,
            1.0,
            Vec3d::new(10.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        assert_eq!(w2.merge(BodyId(5), BodyId(6)), Some(BodyId(6)));
        assert_eq!(w2.merge(BodyId(5), BodyId(6)), None);
        assert_eq!(w2.merge(BodyId(6), BodyId(6)), None);
    }

    #[test]
    fn filter_exclusion() {
        // Head-on geometry that would collide under defaults.
        let make = || {
            let mut world = PhysicsWorld::new();
            world.add(body(
                1,
                Kind::Ship,
                1.0,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(1000.0, 0.0, 0.0),
            ));
            world.add(body(
                2,
                Kind::Planet,
                1.0e6,
                20.0,
                Vec3d::new(1000.0, 0.0, 0.0),
                Vec3d::ZERO,
            ));
            world
        };
        // ship_vs_body disabled: ship flies through, event-free.
        let mut world = make();
        let mut f = filt();
        f.ship_vs_body = false;
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &f);
        assert!(result.events.is_empty());
        assert!(world.get(BodyId(1)).unwrap().position.x > 990.0);

        // Explicit pair exclusion.
        let mut world = make();
        let mut f = filt();
        f.excluded_pairs.insert((BodyId(1), BodyId(2)));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &f);
        assert!(result.events.is_empty());

        // Decorative body (radius 0) in the path: never a collider,
        // so the ship is not stopped (and never "respawned").
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Other,
            1.0,
            0.0,
            Vec3d::new(500.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let result = advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt());
        assert!(result.events.is_empty());
        assert!(approx(
            world.get(BodyId(1)).unwrap().position.x,
            1000.0,
            1e-9
        ));

        // body_vs_body disabled: asteroids pass through, no merge.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Asteroid,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(100.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Asteroid,
            1.0,
            10.0,
            Vec3d::new(100.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let mut f = filt();
        f.body_vs_body = false;
        let result = advance_with_contacts(&mut world, 2.0, &step_cfg(), &cfg(), &f);
        assert!(result.events.is_empty());
        assert_eq!(world.bodies.len(), 2);

        // ship_vs_ship defaults off; enabling it produces an impulse.
        let make_ships = || {
            let mut world = PhysicsWorld::new();
            world.add(body(
                1,
                Kind::Ship,
                1.0,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(100.0, 0.0, 0.0),
            ));
            world.add(body(
                2,
                Kind::Ship,
                1.0,
                10.0,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ));
            world
        };
        let mut world = make_ships();
        assert!(
            advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt())
                .events
                .is_empty()
        );
        let mut world = make_ships();
        let mut f = filt();
        f.ship_vs_ship = true;
        assert_eq!(
            advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &f)
                .events
                .len(),
            1
        );
    }

    #[test]
    fn no_contact_matches_plain_step_bitwise() {
        let mut a = PhysicsWorld::new();
        a.add(body(
            1,
            Kind::Planet,
            1.0e6,
            20.0,
            Vec3d::ZERO,
            Vec3d::new(0.0, 10.0, 0.0),
        ));
        a.add(body(
            2,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::new(1.0, 0.0, 0.0),
        ));
        let mut b = PhysicsWorld::new();
        b.add(body(
            1,
            Kind::Planet,
            1.0e6,
            20.0,
            Vec3d::ZERO,
            Vec3d::new(0.0, 10.0, 0.0),
        ));
        b.add(body(
            2,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::new(1.0, 0.0, 0.0),
        ));
        a.step(0.5, &step_cfg());
        let result = advance_with_contacts(&mut b, 0.5, &step_cfg(), &cfg(), &filt());
        assert!(result.events.is_empty() && !result.saturated);
        for (x, y) in a.bodies.iter().zip(b.bodies.iter()) {
            assert_eq!(x.position, y.position);
            assert_eq!(x.velocity, y.velocity);
        }
        assert_eq!(a.step_count, b.step_count);
        assert_eq!(a.sim_time_s, b.sim_time_s);
    }

    #[test]
    fn contact_hysteresis_one_event_per_episode() {
        // Resting ship at exactly R from a planet (gravity negligible
        // at 1 kg): first substep fires once, then stays silent while
        // touching. Separating and re-approaching starts a new episode.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(20.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        world.add(body(2, Kind::Planet, 1.0, 10.0, Vec3d::ZERO, Vec3d::ZERO));
        let mut total = 0;
        for _ in 0..10 {
            total += advance_with_contacts(&mut world, 0.1, &step_cfg(), &cfg(), &filt())
                .events
                .len();
        }
        assert_eq!(total, 1, "resting contact must fire once");
        assert!(approx(separation(&world, BodyId(1), BodyId(2)), 20.0, 1e-9));

        // Fly away beyond the hysteresis tolerance (20 -> 40 m), then
        // back: the record is pruned on separation, so a fresh
        // episode must emit again at 20 m into the 0.3 s step.
        world.get_mut(BodyId(1)).unwrap().velocity = Vec3d::new(100.0, 0.0, 0.0);
        advance_with_contacts(&mut world, 0.2, &step_cfg(), &cfg(), &filt());
        world.get_mut(BodyId(1)).unwrap().velocity = Vec3d::new(-100.0, 0.0, 0.0);
        let result = advance_with_contacts(&mut world, 0.3, &step_cfg(), &cfg(), &filt());
        assert_eq!(result.events.len(), 1, "re-approach must fire: {result:?}");
        assert!(
            approx(result.events[0].toi_s, 0.2, 1e-9),
            "{}",
            result.events[0].toi_s
        );
    }

    #[test]
    fn contact_invariant_under_render_origin() {
        // Physics is barycentric f64; translating the whole world by
        // a huge offset (as if the render origin had moved) must not
        // change event times or outcomes. Relative geometry identical.
        let run = |offset: Vec3d| {
            let mut world = PhysicsWorld::new();
            world.add(body(
                1,
                Kind::Ship,
                1.0,
                10.0,
                offset,
                Vec3d::new(1000.0, 0.0, 0.0),
            ));
            world.add(body(
                2,
                Kind::Planet,
                1.0e6,
                20.0,
                offset + Vec3d::new(1000.0, 0.0, 0.0),
                Vec3d::ZERO,
            ));
            advance_with_contacts(&mut world, 1.0, &step_cfg(), &cfg(), &filt())
        };
        let at_origin = run(Vec3d::ZERO);
        let shifted = run(Vec3d::new(1.0e9, -2.0e8, 3.0e8));
        assert_eq!(at_origin.events.len(), shifted.events.len());
        assert!(
            approx(at_origin.events[0].toi_s, shifted.events[0].toi_s, 1e-9),
            "{} vs {}",
            at_origin.events[0].toi_s,
            shifted.events[0].toi_s
        );
        assert_eq!(at_origin.events[0].normal, shifted.events[0].normal);
        assert_eq!(at_origin.events[0].outcome, shifted.events[0].outcome);
    }

    #[test]
    fn no_tunneling_against_brute_force_sampling() {
        // Deterministic pseudo-random geometries across speeds: a
        // brute-force dense sample of the initial chord either dips
        // below R (then a contact event must exist) or the final
        // state must stay separated. Planet mass is huge so the
        // chord is effectively the initial velocity chord.
        struct Xor(u64);
        impl Xor {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545_F491_4F6C_DD1D)
            }
            fn f(&mut self) -> f64 {
                (self.next() >> 11) as f64 / 9_007_199_254_740_992.0
            }
        }
        let mut rng = Xor(0x9E37_79B9_7F4A_7C15);
        let mut hits = 0;
        for _case in 0..200 {
            let speed = [1.0, 1.0e3, 1.0e5, 0.5 * C, 0.99 * C][(rng.next() % 5) as usize];
            let dt = 2000.0 / speed; // fixed 2000 m displacement
            let angle = rng.f() * std::f64::consts::TAU;
            let lateral = (rng.f() * 2.0 - 1.0) * 30.0; // |lat| <= 30, R = 20
            let planet_pos = Vec3d::new(1000.0, lateral * angle.cos(), lateral * angle.sin());
            // Brute-force: dense samples of the constant-velocity chord.
            let mut sampled_penetration = false;
            for k in 0..=2000 {
                let s = k as f64 / 2000.0;
                if (planet_pos - Vec3d::new(2000.0 * s, 0.0, 0.0)).length() <= 20.0 {
                    sampled_penetration = true;
                    break;
                }
            }
            let mut world = PhysicsWorld::new();
            // Planet mass 1 kg: gravity is negligible, so the
            // constant-velocity sampling oracle matches the trial
            // chord. (A massive planet would legitimately bend the
            // chord into hits the oracle cannot see.)
            world.add(body(
                1,
                Kind::Ship,
                1.0,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(speed, 0.0, 0.0),
            ));
            world.add(body(2, Kind::Planet, 1.0, 10.0, planet_pos, Vec3d::ZERO));
            let result = advance_with_contacts(&mut world, dt, &step_cfg(), &cfg(), &filt());
            if sampled_penetration {
                assert_eq!(
                    result.events.len(),
                    1,
                    "sampled penetration but no event (lat {lateral}, speed {speed})"
                );
                hits += 1;
            } else {
                assert!(
                    result.events.is_empty(),
                    "phantom event: {:?}",
                    result.events
                );
            }
            assert!(
                separation(&world, BodyId(1), BodyId(2)) >= 20.0 - 1e-6,
                "tunneled/penetrated: sep {} (lat {lateral}, speed {speed})",
                separation(&world, BodyId(1), BodyId(2))
            );
        }
        assert!(hits > 20, "too few hit cases generated: {hits}");
    }

    #[test]
    fn external_accel_impulse_preserved_through_contact_loop() {
        // Single body, no pairs: total impulse is exactly a_ext * dt
        // even though the trial integration consumes external_accel.
        let mut world = PhysicsWorld::new();
        let mut ship = body(
            1,
            Kind::Ship,
            10.0,
            1.0,
            Vec3d::ZERO,
            Vec3d::new(1.0, 2.0, 3.0),
        );
        ship.external_accel = Vec3d::new(2.0, -1.0, 0.5);
        world.add(ship);
        let result = advance_with_contacts(&mut world, 10.0, &step_cfg(), &cfg(), &filt());
        assert!(result.events.is_empty());
        let ship = world.get(BodyId(1)).unwrap();
        assert!(ship.velocity.distance(Vec3d::new(21.0, -8.0, 8.0)) < 1e-12);
        assert_eq!(ship.external_accel, Vec3d::ZERO);
    }

    #[test]
    fn invalid_dt_does_not_mutate() {
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1.0, 0.0, 0.0),
        ));
        let before = world.bodies.clone();
        for dt in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let result = advance_with_contacts(&mut world, dt, &step_cfg(), &cfg(), &filt());
            assert!(result.events.is_empty() && !result.saturated);
        }
        for (a, b) in world.bodies.iter().zip(before.iter()) {
            assert_eq!(a.position, b.position);
            assert_eq!(a.velocity, b.velocity);
            assert_eq!(a.mass, b.mass);
        }
        assert_eq!(world.step_count, 0);
    }

    #[test]
    fn world_remove_and_id_monotonicity() {
        let mut world = PhysicsWorld::new();
        world.add(body(0, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        world.add(body(0, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        // Explicit id 42 must push next_id past it so auto-allocation
        // never collides.
        world.add(body(42, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        let auto = world.add(body(0, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        assert!(auto.0 > 42, "auto id {auto:?} collides with explicit 42");

        let removed = world.remove(BodyId(1));
        assert!(removed.is_some());
        assert!(world.get(BodyId(1)).is_none());
        assert!(world.remove(BodyId(999)).is_none());
        let after = world.add(body(0, Kind::Asteroid, 1.0, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        assert!(after.0 > auto.0, "id reused after remove: {after:?}");
        // World still steps after removal.
        world.step(0.1, &step_cfg());
    }

    #[test]
    fn step_with_contacts_world_method_returns_events() {
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1000.0, 0.0, 0.0),
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e6,
            20.0,
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let events = world.step_with_contacts(1.0, &step_cfg(), &cfg(), &filt());
        assert_eq!(events.len(), 1);
        assert_eq!(world.step_count, 1);
    }

    #[test]
    fn gravity_curved_approach_still_contacts() {
        // Ship dropped from rest toward a planet; the chord from the
        // gravity-shaped trial integration must find the impact and
        // the post-contact state must not be buried inside the planet.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(2000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        world.add(body(
            2,
            Kind::Planet,
            1.0e17,
            1000.0,
            Vec3d::ZERO,
            Vec3d::ZERO,
        ));
        let mut total_events = 0;
        for _ in 0..20 {
            total_events += advance_with_contacts(&mut world, 5.0, &step_cfg(), &cfg(), &filt())
                .events
                .len();
        }
        assert!(total_events >= 1, "no gravity-curved contact");
        let ship = world.get(BodyId(1)).unwrap();
        assert!(ship.position.is_finite() && ship.velocity.is_finite());
        assert!(
            separation(&world, BodyId(1), BodyId(2)) >= 1010.0 - 1e-6,
            "buried: sep {}",
            separation(&world, BodyId(1), BodyId(2))
        );
    }
}
