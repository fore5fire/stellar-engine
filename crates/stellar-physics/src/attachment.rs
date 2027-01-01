//! Docking attachments: ports, capture gates with dwell, the pinned
//! docked constraint, and undock. Implements ADR-0006 §2 (PLAN-v0.2
//! §2.2, `docs/research/docking-nav.md` §2/§4).
//!
//! Pure Rust + `glam` + `serde`, barycentric f64 only — no Bevy, no
//! I/O, no f32. All gate geometry is computed from [`PhysicsWorld`]
//! state in f64; `FrameOrigin` / render `Transform`s never enter here,
//! so origin rebasing cannot move a docked child or trip a gate.
//!
//! ## v0.2 station-attitude simplification
//!
//! `Body` carries no attitude or angular-velocity field (adding one
//! would break its serde/struct-literal contract). Carriers therefore
//! use orientation `R = identity` in v0.2: a port's world offset is its
//! carrier-local `offset` verbatim, and its world frame is `port.frame`.
//! The formulas keep the general `ω × r` terms, so when a future
//! `Body.attitude` lands only the carrier-rotation lookup in
//! [`port_state`] / [`project_attachments`] changes. Stations in v0.2
//! set `angular_velocity = Vec3d::ZERO` ("station attitude is a fixed
//! frame"); the math and tests support non-zero `ω` so spinning
//! stations work unchanged.
//!
//! ## Axis convention (docking-nav §4.1 trap)
//!
//! The alignment gate compares the port's outward axis (`port.frame`
//! applied to +Z) with the approaching body's `+Z`
//! (`approach.frame * +Z`). Callers must therefore define
//! `ApproachState::frame`'s +Z as the docking-interface normal
//! pointing *out of* the ship's docking face — i.e. `-forward` for a
//! nose-first dock — not as the ship's thrust/forward axis. The gate
//! is a dot product (`>= cos(max_angle_rad)`), never `acos`.
//!
//! ## Capture, pinning, undock
//!
//! * Capture evaluates distance / lateral / relative speed /
//!   alignment against the *current* port state every call, and
//!   accumulates dwell only while all gates pass (dwell state lives in
//!   [`AttachmentState::dwell`], a [`DockTracker`], never in `Body`).
//!   On acceptance the residual pose is stored and the child's
//!   position/velocity are **not** modified (`capture_no_teleport`).
//! * While attached, the child is pinned: it is excluded from force
//!   accumulation, integration, and contacts, and is re-projected from
//!   the carrier after every free-body integration
//!   (`x_child = x_carrier + r_total`,
//!   `v_child = v_carrier + ω × r_total`). The carrier absorbs the
//!   child's momentum — the documented v0.2 test-particle
//!   approximation (PLAN §2.2). Docked pairs are excluded from
//!   contacts by `is_child`, never by deleting a body.
//! * Undock recomputes the pinned state, restores free integration,
//!   and sets `velocity = v_carrier + ω × r_total + separation_velocity`
//!   at the pinned position (no jump).

use super::{
    Body, BodyId, PhysicsWorld, Quatd, StepConfig, Vec3d, integrator::step_yoshida4_cached,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stable identity of a dock port on a carrier. Ports are keyed by
/// `(carrier, PortId)` in [`AttachmentState::ports`].
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct PortId(pub u64);

/// A dock port authored as content, stored in physics f64 state
/// (not on `Body`, not in render transforms).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DockPort {
    pub id: PortId,
    pub carrier: BodyId,
    /// Port origin in carrier-local f64 metres. Carrier frame = body
    /// frame; with carrier orientation `R = identity` in v0.2, the
    /// world offset is `offset` itself.
    pub offset: Vec3d,
    /// Port-local -> carrier-local rotation (f64 unit quaternion).
    /// Identity means port axes align with carrier axes; the port
    /// outward axis is +Z.
    pub frame: Quatd,
    /// Carrier spin vector, rad/s, in the barycentric frame. Default
    /// zero: v0.2 stations are non-spinning, but `ω × r` is supported.
    pub angular_velocity: Vec3d,
}

impl DockPort {
    /// Port with identity frame and zero angular velocity.
    pub fn new(id: PortId, carrier: BodyId, offset: Vec3d) -> Self {
        Self {
            id,
            carrier,
            offset,
            frame: Quatd::IDENTITY,
            angular_velocity: Vec3d::ZERO,
        }
    }

    /// Builder: set the port-local -> carrier-local frame.
    pub fn with_frame(mut self, frame: Quatd) -> Self {
        self.frame = frame;
        self
    }

    /// Builder: set the carrier spin vector (rad/s).
    pub fn with_angular_velocity(mut self, angular_velocity: Vec3d) -> Self {
        self.angular_velocity = angular_velocity;
        self
    }

    /// Unit outward normal (port frame applied to +Z), in the
    /// carrier/barycentric frame under the v0.2 identity-carrier
    /// simplification.
    pub fn axis(&self) -> Vec3d {
        self.frame * Vec3d::Z
    }

    /// The port's local frame axes as unit vectors `(x, y, z)`:
    /// `frame` applied to the carrier-frame axes.
    pub fn local_axes(&self) -> (Vec3d, Vec3d, Vec3d) {
        (
            self.frame * Vec3d::X,
            self.frame * Vec3d::Y,
            self.frame * Vec3d::Z,
        )
    }
}

/// Barycentric f64 state of a port at the current world state.
/// Recomputed on demand — never cached (docking-nav §0.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortState {
    pub position: Vec3d,
    /// Includes `ω × r`.
    pub velocity: Vec3d,
    /// Unit outward normal.
    pub axis: Vec3d,
    /// World orientation of the port frame (carrier `R = identity`).
    pub frame: Quatd,
    pub carrier_velocity: Vec3d,
}

/// Current world state of `port`, or `None` if its carrier is absent.
pub fn port_state(world: &PhysicsWorld, port: &DockPort) -> Option<PortState> {
    let carrier = world.get(port.carrier)?;
    let r = port.offset; // R = identity in v0.2 (see module docs)
    Some(PortState {
        position: carrier.position + r,
        velocity: carrier.velocity + port.angular_velocity.cross(r),
        axis: port.frame * Vec3d::Z,
        frame: port.frame,
        carrier_velocity: carrier.velocity,
    })
}

/// One active docking: a child body pinned to a port on a carrier,
/// holding the pose captured at dock time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    /// Pinned body (the ship in v0.2).
    pub child: BodyId,
    pub carrier: BodyId,
    pub port: PortId,
    /// Residual captured pose in the port-local frame, f64. Captured
    /// without snapping; bounded by the capture criteria. The
    /// constraint holds the child at exactly this pose, so capture
    /// never teleports.
    pub port_local_offset: Vec3d,
    pub port_local_frame: Quatd,
    /// Capture time (`world.sim_time_s`), for diagnostics/determinism.
    pub attached_at_s: f64,
}

/// Dwell accumulated for one `(approach, carrier, port)` candidate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DwellRecord {
    pub dwell_s: f64,
}

/// Dwell tracking across substeps, keyed by
/// `(approach body, carrier, port)`. This is the only dwell state:
/// it lives inside [`AttachmentState`] on `PhysicsWorld` (serialized,
/// deterministic `BTreeMap`), never in `Body` or in caller locals, so
/// dwell survives snapshots and resets deterministically on any gate
/// failure.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DockTracker {
    pub records: BTreeMap<(BodyId, BodyId, PortId), DwellRecord>,
}

impl DockTracker {
    /// Dwell accumulated for `key` (0.0 if none).
    pub fn dwell_s(&self, key: (BodyId, BodyId, PortId)) -> f64 {
        self.records.get(&key).map_or(0.0, |r| r.dwell_s)
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Add `dt` to `key`'s dwell and return the new total.
    pub fn accumulate(&mut self, key: (BodyId, BodyId, PortId), dt: f64) -> f64 {
        let rec = self.records.entry(key).or_default();
        rec.dwell_s += dt;
        rec.dwell_s
    }

    /// Reset `key`'s dwell to zero (the record is dropped; equivalent
    /// to a zero record for every reader).
    pub fn reset(&mut self, key: (BodyId, BodyId, PortId)) {
        self.records.remove(&key);
    }

    /// Drop `key`'s record and return it.
    pub fn take(&mut self, key: (BodyId, BodyId, PortId)) -> Option<DwellRecord> {
        self.records.remove(&key)
    }

    /// Drop every record involving `id` as approach or carrier.
    pub fn clear_for_id(&mut self, id: BodyId) {
        self.records.retain(|(a, c, _), _| *a != id && *c != id);
    }
}

/// Persistent attachment state stored on `PhysicsWorld`
/// (`#[serde(default)]` at the call site), so ports, attachments, and
/// dwell timers are part of the engine snapshot.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AttachmentState {
    /// `(carrier, PortId)` -> port. `BTreeMap` for deterministic
    /// serialization/iteration.
    pub ports: BTreeMap<(BodyId, PortId), DockPort>,
    /// Keyed by child id.
    pub attachments: BTreeMap<BodyId, Attachment>,
    /// Dwell per candidate approach, see [`DockTracker`].
    pub dwell: DockTracker,
}

impl AttachmentState {
    /// Insert (or replace) a port; returns the previous port, if any.
    pub fn insert_port(&mut self, port: DockPort) -> Option<DockPort> {
        self.ports.insert((port.carrier, port.id), port)
    }

    pub fn get_port(&self, carrier: BodyId, port: PortId) -> Option<&DockPort> {
        self.ports.get(&(carrier, port))
    }

    pub fn is_child(&self, id: BodyId) -> bool {
        self.attachments.contains_key(&id)
    }

    /// Alias of [`is_child`](Self::is_child) (ADR-0006 §2.2 wording).
    pub fn is_attached_child(&self, id: BodyId) -> bool {
        self.is_child(id)
    }

    pub fn attachment_of(&self, child: BodyId) -> Option<&Attachment> {
        self.attachments.get(&child)
    }

    pub fn is_empty(&self) -> bool {
        self.ports.is_empty() && self.attachments.is_empty() && self.dwell.is_empty()
    }

    /// Cleanup for `PhysicsWorld::remove` / merge (§2.6): drop ports
    /// on the removed body, drop an attachment where the removed body
    /// is the child, and release children of a removed carrier in
    /// place at their current pinned state (`v = v_carrier + ω × r`,
    /// computed while the carrier still exists). Dwell records
    /// involving the id are dropped. The accel cache is cleared by
    /// the caller (`remove`).
    pub(crate) fn release_for_id(&mut self, id: BodyId, bodies: &mut [Body]) {
        let to_drop: Vec<BodyId> = self
            .attachments
            .values()
            .filter(|a| a.child == id || a.carrier == id)
            .map(|a| a.child)
            .collect();
        for child in to_drop {
            // Release a carrier's child at its pinned state before
            // dropping the attachment (child == id: nothing to set).
            // Copy carrier/port state out first: the child write
            // borrows `bodies` mutably.
            let released = self.attachments.get(&child).cloned().and_then(|att| {
                if att.carrier != id || att.child == id {
                    return None;
                }
                let port = self.ports.get(&(att.carrier, att.port))?.clone();
                let carrier = bodies.iter().find(|b| b.id == att.carrier)?.clone();
                let r_total = total_offset(&port, &att);
                Some((att.child, port, carrier, r_total))
            });
            if let Some((child_id, port, carrier, r_total)) = released
                && let Some(child_body) = bodies.iter_mut().find(|b| b.id == child_id)
            {
                child_body.position = carrier.position + r_total;
                child_body.velocity = carrier.velocity + port.angular_velocity.cross(r_total);
                child_body.external_accel = Vec3d::ZERO;
            }
            self.attachments.remove(&child);
        }
        self.ports.retain(|(carrier, _), _| *carrier != id);
        self.dwell.clear_for_id(id);
    }
}

/// Capture gates, all config (ADR-0006 §2.2 defaults, matching
/// `docs/research/docking-nav.md` §4). Defaults are verified against
/// the ADR: 1.0 m distance, 0.5 m lateral, 1.5 m/s relative speed,
/// 5°, 1.0 s dwell.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureCriteria {
    pub max_distance_m: f64,         // default 1.0
    pub max_lateral_m: f64,          // default 0.5
    pub max_relative_speed_mps: f64, // default 1.5
    pub max_angle_rad: f64,          // default 5 degrees = 0.08726646259971647
    pub dwell_s: f64,                // default 1.0
}

impl Default for CaptureCriteria {
    fn default() -> Self {
        Self {
            max_distance_m: 1.0,
            max_lateral_m: 0.5,
            max_relative_speed_mps: 1.5,
            max_angle_rad: 5.0f64.to_radians(),
            dwell_s: 1.0,
        }
    }
}

/// Why a capture evaluation did not (yet) dock. `Dwelling` is part of
/// the ADR-0006 enum shape; [`evaluate_capture`] reports in-progress
/// dwell as [`CaptureOutcome::Pending`] instead of rejecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureReject {
    AlreadyAttached,
    UnknownBody,
    UnknownPort,
    SelfDock,
    TooFar,
    LateralTooLarge,
    TooFast,
    Misaligned,
    Dwelling,
}

/// Result of one [`evaluate_capture`] call.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureOutcome {
    Accepted {
        attachment: Attachment,
        /// `port.frame.inverse() * (x_child - x_port)` at capture.
        residual_offset: Vec3d,
    },
    /// All gates passed; dwell so far, still short of `criteria.dwell_s`.
    Pending {
        dwell_s: f64,
    },
    Rejected(CaptureReject),
}

/// The approaching body, as supplied by the caller in f64 (never from
/// a render `Transform`). `frame`'s +Z is the docking-interface
/// normal pointing out of the ship's docking face (see module docs).
#[derive(Clone, Copy, Debug)]
pub struct ApproachState {
    pub body: BodyId,
    pub frame: Quatd,
    /// Body-frame docking reference offset (usually `Vec3d::ZERO`).
    pub point_offset: Vec3d,
}

/// Evaluate capture of `approach.body` onto `carrier`'s `port`,
/// accumulating dwell in `world.attachments` while all gates pass.
///
/// Gates (ADR-0006 §2.3), in order: existence/state; distance;
/// lateral; relative speed vs `PortState::velocity` (includes
/// `ω × r`); alignment (dot product). Any gate failure resets the
/// dwell record for `(body, carrier, port)`. On acceptance the
/// residual pose is stored and the child's position/velocity are
/// left untouched; the free-body set changes, so the accel cache is
/// cleared. `dt` is the substep length in sim seconds.
pub fn evaluate_capture(
    world: &mut PhysicsWorld,
    approach: &ApproachState,
    carrier: BodyId,
    port_id: PortId,
    approach_velocity: Vec3d,
    criteria: &CaptureCriteria,
    dt: f64,
) -> CaptureOutcome {
    let reject = |world: &mut PhysicsWorld, reason: CaptureReject| -> CaptureOutcome {
        // Any gate failure resets dwell for this candidate.
        world
            .attachments
            .dwell
            .reset((approach.body, carrier, port_id));
        CaptureOutcome::Rejected(reason)
    };

    if approach.body == carrier {
        return reject(world, CaptureReject::SelfDock);
    }
    if world.attachments.is_child(approach.body) {
        return reject(world, CaptureReject::AlreadyAttached);
    }
    let Some(ship) = world.get(approach.body).cloned() else {
        return reject(world, CaptureReject::UnknownBody);
    };
    if world.get(carrier).is_none() {
        return reject(world, CaptureReject::UnknownBody);
    }
    let Some(port) = world.attachments.get_port(carrier, port_id).cloned() else {
        return reject(world, CaptureReject::UnknownPort);
    };
    let Some(state) = port_state(world, &port) else {
        return reject(world, CaptureReject::UnknownBody);
    };

    // Reference point and relative state, barycentric f64.
    let x_ref = ship.position + approach.frame * approach.point_offset;
    let r = x_ref - state.position;
    if !r.is_finite() || !approach_velocity.is_finite() {
        return reject(world, CaptureReject::TooFar);
    }
    if r.length() > criteria.max_distance_m {
        return reject(world, CaptureReject::TooFar);
    }
    let axial = r.dot(state.axis);
    let lateral = r - state.axis * axial;
    if lateral.length() > criteria.max_lateral_m {
        return reject(world, CaptureReject::LateralTooLarge);
    }
    if (approach_velocity - state.velocity).length() > criteria.max_relative_speed_mps {
        return reject(world, CaptureReject::TooFast);
    }
    let approach_axis = approach.frame * Vec3d::Z;
    if state.axis.dot(approach_axis) < criteria.max_angle_rad.cos() {
        return reject(world, CaptureReject::Misaligned);
    }

    // All gates passed: accumulate dwell (sim time, not frames).
    if dt.is_finite() && dt > 0.0 {
        let dwell = world
            .attachments
            .dwell
            .accumulate((approach.body, carrier, port_id), dt);
        if dwell < criteria.dwell_s {
            return CaptureOutcome::Pending { dwell_s: dwell };
        }
    } else {
        return CaptureOutcome::Pending {
            dwell_s: world
                .attachments
                .dwell
                .dwell_s((approach.body, carrier, port_id)),
        };
    }

    // Acceptance: store the residual pose from the *unmodified* state.
    // Use the body origin (not `x_ref`) so the stored pose pins the
    // origin; `port_local_offset` is in the port frame.
    let residual_offset = port.frame.inverse() * (ship.position - state.position);
    let residual_frame = port.frame.inverse() * approach.frame;
    let attachment = Attachment {
        child: approach.body,
        carrier,
        port: port_id,
        port_local_offset: residual_offset,
        port_local_frame: residual_frame,
        attached_at_s: world.sim_time_s,
    };
    world
        .attachments
        .dwell
        .reset((approach.body, carrier, port_id));
    world
        .attachments
        .attachments
        .insert(approach.body, attachment.clone());
    world.clear_accel_cache();
    CaptureOutcome::Accepted {
        attachment,
        residual_offset,
    }
}

/// Carrier-relative offset of a pinned child:
/// `port.offset + port.frame * port_local_offset` (carrier `R = identity`).
fn total_offset(port: &DockPort, attachment: &Attachment) -> Vec3d {
    port.offset + port.frame * attachment.port_local_offset
}

/// Re-project every attached child from its carrier's current state
/// (§2.4), in ascending child `BodyId` order. Called after every
/// free-body integration and after every TOI interpolation in the
/// contact loop. Missing carrier/port entries are skipped; cleanup
/// (`remove`/merge) drops such attachments.
pub(crate) fn project_attachments(world: &mut PhysicsWorld) {
    if world.attachments.attachments.is_empty() {
        return;
    }
    let snapshot: Vec<Attachment> = world.attachments.attachments.values().cloned().collect();
    for attachment in snapshot {
        let Some(port) = world
            .attachments
            .get_port(attachment.carrier, attachment.port)
            .cloned()
        else {
            continue;
        };
        let Some(carrier) = world.get(attachment.carrier).cloned() else {
            continue;
        };
        let r_total = total_offset(&port, &attachment);
        if let Some(child) = world.get_mut(attachment.child) {
            child.position = carrier.position + r_total;
            child.velocity = carrier.velocity + port.angular_velocity.cross(r_total);
            child.external_accel = Vec3d::ZERO;
        }
    }
}

/// Integrate only the free bodies by `dt` (excluding attached
/// children from force accumulation and integration), then project
/// the children from their carriers. With no attachments this is
/// exactly `step_yoshida4_cached` on `world.bodies`. Free bodies are
/// stepped as a contiguous slice: children are taken out in
/// descending index order (preserving free-body order) and
/// re-inserted at their original indices, so pair accumulation
/// order for free bodies is unchanged.
pub(crate) fn integrate_free_bodies(world: &mut PhysicsWorld, dt: f64, config: &StepConfig) {
    let child_indices: Vec<usize> = world
        .bodies
        .iter()
        .enumerate()
        .filter(|(_, b)| world.attachments.is_child(b.id))
        .map(|(i, _)| i)
        .collect();
    if child_indices.is_empty() {
        step_yoshida4_cached(&mut world.bodies, dt, config, &mut world.accel_cache);
        return;
    }
    let mut extracted: Vec<(usize, Body)> = Vec::with_capacity(child_indices.len());
    for &index in child_indices.iter().rev() {
        extracted.push((index, world.bodies.remove(index)));
    }
    step_yoshida4_cached(&mut world.bodies, dt, config, &mut world.accel_cache);
    for (index, body) in extracted.into_iter().rev() {
        world.bodies.insert(index, body);
    }
    project_attachments(world);
}

/// Why [`undock`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentError {
    /// No attachment for `child`.
    NotAttached,
    /// Child or carrier body is absent (attachment left in place).
    UnknownBody,
    /// Port is absent (attachment left in place).
    UnknownPort,
}

/// Release of a docked child.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UndockEvent {
    pub child: BodyId,
    pub carrier: BodyId,
    pub port: PortId,
    /// Barycentric inertial velocity assigned to the child.
    pub release_velocity: Vec3d,
}

/// Undock `child`: recompute the pinned state from the carrier,
/// remove the attachment, and restore free integration with
/// `velocity = v_carrier + ω × r_total + separation_velocity` at the
/// pinned position (no jump). With `separation_velocity == ZERO`
/// the velocity is exactly the carrier point velocity. The
/// previously docked pair becomes contact-eligible next substep.
pub fn undock(
    world: &mut PhysicsWorld,
    child: BodyId,
    separation_velocity: Vec3d,
) -> Result<UndockEvent, AttachmentError> {
    let attachment = world
        .attachments
        .attachment_of(child)
        .cloned()
        .ok_or(AttachmentError::NotAttached)?;
    let port = world
        .attachments
        .get_port(attachment.carrier, attachment.port)
        .cloned()
        .ok_or(AttachmentError::UnknownPort)?;
    let carrier = world
        .get(attachment.carrier)
        .cloned()
        .ok_or(AttachmentError::UnknownBody)?;
    if world.get(child).is_none() {
        return Err(AttachmentError::UnknownBody);
    }

    let r_total = total_offset(&port, &attachment);
    let position = carrier.position + r_total;
    let point_velocity = carrier.velocity + port.angular_velocity.cross(r_total);
    let release_velocity = point_velocity + separation_velocity;

    world
        .attachments
        .dwell
        .reset((child, attachment.carrier, attachment.port));
    world.attachments.attachments.remove(&child);
    world.clear_accel_cache();
    if let Some(child_body) = world.get_mut(child) {
        child_body.position = position;
        child_body.velocity = release_velocity;
        child_body.external_accel = Vec3d::ZERO;
    }
    Ok(UndockEvent {
        child,
        carrier: attachment.carrier,
        port: attachment.port,
        release_velocity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    fn body(id: u64, kind: Kind, mass: f64, radius: f64, pos: Vec3d, vel: Vec3d) -> Body {
        let mut b = Body::new(BodyId(id), format!("body-{id}"), kind, mass, radius);
        b.position = pos;
        b.velocity = vel;
        b
    }

    fn step_cfg() -> StepConfig {
        StepConfig {
            integrator: crate::Integrator::Yoshida4,
            softening: 1.0,
            pn: false,
        }
    }

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// Carrier (id 2, station) at origin at rest, port offset (0,0,10),
    /// identity frame, zero spin. Ship (id 1) at `pos` with `vel`.
    fn dock_world(ship_pos: Vec3d, ship_vel: Vec3d) -> (PhysicsWorld, DockPort) {
        let mut world = PhysicsWorld::new();
        world.add(body(1, Kind::Ship, 1.0, 5.0, ship_pos, ship_vel));
        world.add(body(2, Kind::Other, 1.0, 5.0, Vec3d::ZERO, Vec3d::ZERO));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(0.0, 0.0, 10.0));
        world.attachments.insert_port(port.clone());
        (world, port)
    }

    fn approach(body_id: u64) -> ApproachState {
        ApproachState {
            body: BodyId(body_id),
            frame: Quatd::IDENTITY,
            point_offset: Vec3d::ZERO,
        }
    }

    fn capture(world: &mut PhysicsWorld, port: &DockPort, dt: f64) -> CaptureOutcome {
        evaluate_capture(
            world,
            &approach(1),
            BodyId(2),
            port.id,
            world.get(BodyId(1)).unwrap().velocity,
            &CaptureCriteria::default(),
            dt,
        )
    }

    #[test]
    fn criteria_defaults_match_adr_0006() {
        let c = CaptureCriteria::default();
        assert_eq!(c.max_distance_m, 1.0);
        assert_eq!(c.max_lateral_m, 0.5);
        assert_eq!(c.max_relative_speed_mps, 1.5);
        assert!(approx(c.max_angle_rad, 5.0f64.to_radians(), 1e-15));
        assert_eq!(c.dwell_s, 1.0);
    }

    #[test]
    fn port_state_in_moving_frame() {
        let mut world = PhysicsWorld::new();
        world.add(body(
            2,
            Kind::Other,
            1.0,
            5.0,
            Vec3d::new(1000.0, 2000.0, 3000.0),
            Vec3d::new(10.0, -20.0, 30.0),
        ));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(100.0, 0.0, 0.0))
            .with_angular_velocity(Vec3d::new(0.0, 0.0, 0.1));
        let state = port_state(&world, &port).unwrap();
        assert_eq!(state.position, Vec3d::new(1100.0, 2000.0, 3000.0));
        // v + ω × r = (10,-20,30) + (0,0,0.1)×(100,0,0) = (10,-10,30)
        assert_eq!(state.velocity, Vec3d::new(10.0, -10.0, 30.0));
        assert_eq!(state.axis, Vec3d::Z);
        assert_eq!(state.carrier_velocity, Vec3d::new(10.0, -20.0, 30.0));

        // Rotated frame: +90° about Y sends +Z to +X.
        let rotated = DockPort::new(PortId(2), BodyId(2), Vec3d::new(0.0, 0.0, 10.0)).with_frame(
            Quatd::from_axis_angle(Vec3d::Y, std::f64::consts::FRAC_PI_2),
        );
        let state = port_state(&world, &rotated).unwrap();
        assert!(state.axis.distance(Vec3d::X) < 1e-12, "{:?}", state.axis);
        assert_eq!(state.position, Vec3d::new(1000.0, 2000.0, 3010.0));
        let (x, y, z) = rotated.local_axes();
        // +90° about Y: X -> -Z, Y -> Y, Z -> X.
        assert!(x.distance(Vec3d::NEG_Z) < 1e-12 && y.distance(Vec3d::Y) < 1e-12);
        assert!(z.distance(Vec3d::X) < 1e-12);

        // Missing carrier.
        assert!(port_state(&world, &DockPort::new(PortId(3), BodyId(99), Vec3d::ZERO)).is_none());
    }

    #[test]
    fn capture_accept_and_no_teleport() {
        // Ship 0.2 m out along the port axis, zero relative velocity.
        let (mut world, port) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        let before = world.get(BodyId(1)).unwrap().clone();
        match capture(&mut world, &port, 1.0) {
            CaptureOutcome::Accepted {
                attachment,
                residual_offset,
            } => {
                assert_eq!(attachment.child, BodyId(1));
                assert_eq!(attachment.carrier, BodyId(2));
                assert_eq!(attachment.port, PortId(1));
                // 10.2 - 10.0 is 0.1999999999999993 in f64, so compare
                // the residual with a tolerance, not bitwise.
                assert!(residual_offset.distance(Vec3d::new(0.0, 0.0, 0.2)) < 1e-12);
                assert_eq!(attachment.port_local_offset, residual_offset);
                assert_eq!(attachment.port_local_frame, Quatd::IDENTITY);
                assert_eq!(attachment.attached_at_s, 0.0);
            }
            other => panic!("expected Accepted, got {other:?}"),
        }
        let after = world.get(BodyId(1)).unwrap();
        assert_eq!(
            after.position, before.position,
            "capture must not move the child"
        );
        assert_eq!(
            after.velocity, before.velocity,
            "capture must not change velocity"
        );
        assert!(world.attachments.is_child(BodyId(1)));
        // Projecting the stored residual reproduces the capture state.
        project_attachments(&mut world);
        let projected = world.get(BodyId(1)).unwrap();
        assert_eq!(projected.position, before.position);
        assert_eq!(projected.velocity, before.velocity);
    }

    #[test]
    fn capture_thresholds_accept_reject_matrix() {
        // Each case: fresh world, one dt=1.0 call (full dwell in one
        // substep), so Pending cannot mask a gate decision.
        let cases: Vec<(&str, Vec3d, Vec3d, Quatd, CaptureOutcome)> = vec![
            (
                "baseline accept",
                Vec3d::new(0.0, 0.0, 10.5),
                Vec3d::ZERO,
                Quatd::IDENTITY,
                CaptureOutcome::Accepted {
                    attachment: Attachment {
                        child: BodyId(1),
                        carrier: BodyId(2),
                        port: PortId(1),
                        port_local_offset: Vec3d::new(0.0, 0.0, 0.5),
                        port_local_frame: Quatd::IDENTITY,
                        attached_at_s: 0.0,
                    },
                    residual_offset: Vec3d::new(0.0, 0.0, 0.5),
                },
            ),
            (
                "distance boundary 1.0",
                Vec3d::new(0.0, 0.0, 11.0),
                Vec3d::ZERO,
                Quatd::IDENTITY,
                CaptureOutcome::Accepted {
                    attachment: Attachment {
                        child: BodyId(1),
                        carrier: BodyId(2),
                        port: PortId(1),
                        port_local_offset: Vec3d::new(0.0, 0.0, 1.0),
                        port_local_frame: Quatd::IDENTITY,
                        attached_at_s: 0.0,
                    },
                    residual_offset: Vec3d::new(0.0, 0.0, 1.0),
                },
            ),
            (
                "too far 2 m",
                Vec3d::new(0.0, 0.0, 12.0),
                Vec3d::ZERO,
                Quatd::IDENTITY,
                CaptureOutcome::Rejected(CaptureReject::TooFar),
            ),
            (
                "lateral 0.6 > 0.5",
                Vec3d::new(0.6, 0.0, 10.0),
                Vec3d::ZERO,
                Quatd::IDENTITY,
                CaptureOutcome::Rejected(CaptureReject::LateralTooLarge),
            ),
            (
                "lateral boundary 0.5",
                Vec3d::new(0.5, 0.0, 10.0),
                Vec3d::ZERO,
                Quatd::IDENTITY,
                CaptureOutcome::Accepted {
                    attachment: Attachment {
                        child: BodyId(1),
                        carrier: BodyId(2),
                        port: PortId(1),
                        port_local_offset: Vec3d::new(0.5, 0.0, 0.0),
                        port_local_frame: Quatd::IDENTITY,
                        attached_at_s: 0.0,
                    },
                    residual_offset: Vec3d::new(0.5, 0.0, 0.0),
                },
            ),
            (
                "too fast 2.0 m/s",
                Vec3d::new(0.0, 0.0, 10.2),
                Vec3d::new(2.0, 0.0, 0.0),
                Quatd::IDENTITY,
                CaptureOutcome::Rejected(CaptureReject::TooFast),
            ),
            (
                "speed boundary 1.5",
                Vec3d::new(0.0, 0.0, 10.2),
                Vec3d::new(1.5, 0.0, 0.0),
                Quatd::IDENTITY,
                CaptureOutcome::Accepted {
                    attachment: Attachment {
                        child: BodyId(1),
                        carrier: BodyId(2),
                        port: PortId(1),
                        port_local_offset: Vec3d::new(0.0, 0.0, 0.2),
                        port_local_frame: Quatd::IDENTITY,
                        attached_at_s: 0.0,
                    },
                    residual_offset: Vec3d::new(0.0, 0.0, 0.2),
                },
            ),
            (
                "aligned 4.9 deg",
                Vec3d::new(0.0, 0.0, 10.2),
                Vec3d::ZERO,
                Quatd::from_axis_angle(Vec3d::X, 4.9f64.to_radians()),
                CaptureOutcome::Accepted {
                    attachment: Attachment {
                        child: BodyId(1),
                        carrier: BodyId(2),
                        port: PortId(1),
                        port_local_offset: Vec3d::new(0.0, 0.0, 0.2),
                        port_local_frame: Quatd::from_axis_angle(Vec3d::X, 4.9f64.to_radians()),
                        attached_at_s: 0.0,
                    },
                    residual_offset: Vec3d::new(0.0, 0.0, 0.2),
                },
            ),
            (
                "misaligned 5.1 deg",
                Vec3d::new(0.0, 0.0, 10.2),
                Vec3d::ZERO,
                Quatd::from_axis_angle(Vec3d::X, 5.1f64.to_radians()),
                CaptureOutcome::Rejected(CaptureReject::Misaligned),
            ),
            (
                "antiparallel (nose-first convention violation)",
                Vec3d::new(0.0, 0.0, 10.2),
                Vec3d::ZERO,
                Quatd::from_axis_angle(Vec3d::X, std::f64::consts::PI),
                CaptureOutcome::Rejected(CaptureReject::Misaligned),
            ),
        ];
        for (name, pos, vel, frame, expected) in cases {
            let (mut world, port) = dock_world(pos, vel);
            let outcome = evaluate_capture(
                &mut world,
                &ApproachState {
                    body: BodyId(1),
                    frame,
                    point_offset: Vec3d::ZERO,
                },
                BodyId(2),
                port.id,
                vel,
                &CaptureCriteria::default(),
                1.0,
            );
            match (&outcome, &expected) {
                (
                    CaptureOutcome::Accepted {
                        attachment: got,
                        residual_offset: got_res,
                    },
                    CaptureOutcome::Accepted {
                        attachment: want,
                        residual_offset: want_res,
                    },
                ) => {
                    // Residuals come from a subtraction like
                    // 10.2 - 10.0, so compare them approximately;
                    // identity fields and the frame compare exactly.
                    assert_eq!(
                        (got.child, got.carrier, got.port, got.attached_at_s),
                        (want.child, want.carrier, want.port, want.attached_at_s),
                        "case {name}"
                    );
                    assert_eq!(got.port_local_frame, want.port_local_frame, "case {name}");
                    assert!(
                        got_res.distance(*want_res) < 1e-12,
                        "case {name}: residual {got_res:?} vs {want_res:?}"
                    );
                    assert_eq!(got.port_local_offset, *got_res, "case {name}");
                }
                _ => assert_eq!(outcome, expected, "case {name}"),
            }
        }
    }

    #[test]
    fn capture_state_rejects() {
        // Unknown port.
        let (mut world, _port) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        let outcome = evaluate_capture(
            &mut world,
            &approach(1),
            BodyId(2),
            PortId(99),
            Vec3d::ZERO,
            &CaptureCriteria::default(),
            1.0,
        );
        assert_eq!(
            outcome,
            CaptureOutcome::Rejected(CaptureReject::UnknownPort)
        );

        // Unknown approach body.
        let outcome = evaluate_capture(
            &mut world,
            &approach(42),
            BodyId(2),
            PortId(1),
            Vec3d::ZERO,
            &CaptureCriteria::default(),
            1.0,
        );
        assert_eq!(
            outcome,
            CaptureOutcome::Rejected(CaptureReject::UnknownBody)
        );

        // Unknown carrier.
        let outcome = evaluate_capture(
            &mut world,
            &approach(1),
            BodyId(42),
            PortId(1),
            Vec3d::ZERO,
            &CaptureCriteria::default(),
            1.0,
        );
        assert_eq!(
            outcome,
            CaptureOutcome::Rejected(CaptureReject::UnknownBody)
        );

        // Self-dock.
        let outcome = evaluate_capture(
            &mut world,
            &approach(2),
            BodyId(2),
            PortId(1),
            Vec3d::ZERO,
            &CaptureCriteria::default(),
            1.0,
        );
        assert_eq!(outcome, CaptureOutcome::Rejected(CaptureReject::SelfDock));

        // Already attached: second capture on a docked ship.
        let (mut world, port) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        assert_eq!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Rejected(CaptureReject::AlreadyAttached)
        );
    }

    #[test]
    fn dwell_accumulates_and_resets_on_violation() {
        let (mut world, port) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        assert_eq!(
            capture(&mut world, &port, 0.4),
            CaptureOutcome::Pending { dwell_s: 0.4 }
        );
        assert_eq!(
            capture(&mut world, &port, 0.4),
            CaptureOutcome::Pending { dwell_s: 0.8 }
        );
        // Violation resets: move the ship 5 m away.
        world.get_mut(BodyId(1)).unwrap().position = Vec3d::new(0.0, 0.0, 15.0);
        assert_eq!(
            capture(&mut world, &port, 0.4),
            CaptureOutcome::Rejected(CaptureReject::TooFar)
        );
        assert_eq!(
            world
                .attachments
                .dwell
                .dwell_s((BodyId(1), BodyId(2), PortId(1))),
            0.0
        );
        // Back in gate: dwell restarts from zero, not from 0.8.
        world.get_mut(BodyId(1)).unwrap().position = Vec3d::new(0.0, 0.0, 10.2);
        assert_eq!(
            capture(&mut world, &port, 0.4),
            CaptureOutcome::Pending { dwell_s: 0.4 }
        );
        // Completing the dwell accepts (0.4 + 0.6 = 1.0).
        assert!(matches!(
            capture(&mut world, &port, 0.6),
            CaptureOutcome::Accepted { .. }
        ));
        assert!(
            world.attachments.dwell.is_empty(),
            "dwell cleared on accept"
        );
    }

    #[test]
    fn docked_child_follows_parent_exactly_over_100_steps() {
        // Station moving linearly (only other body is the pinned child,
        // excluded from gravity), port on +X, spin ω=(0,0,0.1) so the
        // child rides a 10 m arm: v_child = v_carrier + (0,1,0).
        // The ship's initial velocity is the port point velocity
        // (10,2,-1) + ω×r = (10,3,-1), so the speed gate passes.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            5.0,
            Vec3d::new(10.0, 0.0, 0.0),
            Vec3d::new(10.0, 3.0, -1.0),
        ));
        world.add(body(
            2,
            Kind::Other,
            1.0,
            5.0,
            Vec3d::ZERO,
            Vec3d::new(10.0, 2.0, -1.0),
        ));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(10.0, 0.0, 0.0))
            .with_angular_velocity(Vec3d::new(0.0, 0.0, 0.1));
        world.attachments.insert_port(port.clone());
        // Ship velocity must equal the port point velocity at capture.
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));

        let expected_r = Vec3d::new(10.0, 0.0, 0.0);
        for step in 0..100 {
            world.step(0.1, &step_cfg());
            let carrier = world.get(BodyId(2)).unwrap();
            let child = world.get(BodyId(1)).unwrap();
            // Exactness is the projection assignment itself:
            // `child.position == carrier.position + r`. The recovered
            // difference `(carrier + r) - carrier` is not bitwise `r`
            // once the carrier has moved (f64 rounding), so assert
            // the assignment form.
            assert_eq!(
                child.position,
                carrier.position + expected_r,
                "step {step}: child offset drifted"
            );
            assert_eq!(
                child.velocity,
                carrier.velocity + Vec3d::new(0.0, 1.0, 0.0),
                "step {step}: child velocity is not carrier + ω×r"
            );
            assert_eq!(child.external_accel, Vec3d::ZERO);
            // Station itself is not accelerated by its pinned child.
            assert_eq!(carrier.velocity, Vec3d::new(10.0, 2.0, -1.0));
        }
        let carrier = world.get(BodyId(2)).unwrap();
        assert!(
            approx(carrier.position.x, 100.0, 1e-9),
            "carrier x = {}",
            carrier.position.x
        );
        assert_eq!(world.step_count, 100);
    }

    #[test]
    fn undock_restores_port_frame_velocity() {
        // Same geometry as the follow test: ship starts at the port
        // point velocity (10,3,-1) so capture's speed gate passes.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            5.0,
            Vec3d::new(10.0, 0.0, 0.0),
            Vec3d::new(10.0, 3.0, -1.0),
        ));
        world.add(body(
            2,
            Kind::Other,
            1.0,
            5.0,
            Vec3d::ZERO,
            Vec3d::new(10.0, 2.0, -1.0),
        ));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(10.0, 0.0, 0.0))
            .with_angular_velocity(Vec3d::new(0.0, 0.0, 0.1));
        world.attachments.insert_port(port.clone());
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        for _ in 0..10 {
            world.step(0.1, &step_cfg());
        }
        let pinned_pos = world.get(BodyId(1)).unwrap().position;
        let pinned_vel = world.get(BodyId(1)).unwrap().velocity;

        // Zero separation: release velocity is exactly the carrier
        // point velocity, position unchanged (no jump).
        let event = undock(&mut world, BodyId(1), Vec3d::ZERO).unwrap();
        assert_eq!(event.release_velocity, pinned_vel);
        assert_eq!(event.release_velocity, Vec3d::new(10.0, 3.0, -1.0));
        let child = world.get(BodyId(1)).unwrap();
        assert_eq!(child.position, pinned_pos);
        assert_eq!(child.velocity, pinned_vel);
        assert!(!world.attachments.is_child(BodyId(1)));

        // Free flight: no other gravitating body of consequence
        // (station mass 1 kg at 10 m), velocity persists to rounding.
        world.step(0.1, &step_cfg());
        assert!(
            world.get(BodyId(1)).unwrap().velocity.distance(pinned_vel) < 1e-9,
            "{:?} vs {pinned_vel:?}",
            world.get(BodyId(1)).unwrap().velocity
        );

        // Not attached anymore.
        assert_eq!(
            undock(&mut world, BodyId(1), Vec3d::ZERO),
            Err(AttachmentError::NotAttached)
        );
        assert_eq!(
            undock(&mut world, BodyId(99), Vec3d::ZERO),
            Err(AttachmentError::NotAttached)
        );

        // Undock with a separation delta adds exactly that delta
        // (fresh world: carrier at rest, port on +Z, zero spin, so
        // the point velocity is zero).
        let (mut world2, port2) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        assert!(matches!(
            capture(&mut world2, &port2, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        let event = undock(&mut world2, BodyId(1), Vec3d::new(0.0, 0.0, 2.0)).unwrap();
        assert_eq!(event.release_velocity, Vec3d::new(0.0, 0.0, 2.0));
        assert_eq!(
            world2.get(BodyId(1)).unwrap().position,
            Vec3d::new(0.0, 0.0, 10.2)
        );
    }

    #[test]
    fn docked_pair_produces_no_contact_events() {
        use crate::contact::{CollisionFilter, ContactConfig, advance_with_contacts};
        // Port 20 m from the station centre; radii 10 + 10 => the
        // pair sits exactly at contact distance while docked.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0,
            10.0,
            Vec3d::new(0.0, 0.0, 20.0),
            Vec3d::ZERO,
        ));
        world.add(body(2, Kind::Other, 1.0, 10.0, Vec3d::ZERO, Vec3d::ZERO));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(0.0, 0.0, 20.0));
        world.attachments.insert_port(port.clone());
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        for _ in 0..100 {
            let result = advance_with_contacts(
                &mut world,
                0.1,
                &step_cfg(),
                &ContactConfig::default(),
                &CollisionFilter::default(),
            );
            assert!(
                result.events.is_empty(),
                "docked pair fired: {:?}",
                result.events
            );
            assert!(!result.saturated);
        }
        assert!(approx(
            (world.get(BodyId(1)).unwrap().position - world.get(BodyId(2)).unwrap().position)
                .length(),
            20.0,
            1e-9
        ));
    }

    #[test]
    fn carrier_removal_releases_child_in_place() {
        let (mut world, port) = dock_world(Vec3d::new(0.0, 0.0, 10.2), Vec3d::ZERO);
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        let pinned = world.get(BodyId(1)).unwrap().clone();
        world.remove(BodyId(2));
        assert!(world.get(BodyId(2)).is_none());
        assert!(!world.attachments.is_child(BodyId(1)));
        assert!(world.attachments.ports.is_empty());
        let child = world.get(BodyId(1)).unwrap();
        assert_eq!(child.position, pinned.position);
        assert_eq!(child.velocity, pinned.velocity);
        // Undock now fails cleanly; the child steps freely.
        assert_eq!(
            undock(&mut world, BodyId(1), Vec3d::ZERO),
            Err(AttachmentError::NotAttached)
        );
        world.step(0.1, &step_cfg());
    }

    #[test]
    fn docked_child_excluded_from_gravity() {
        // Station (mass 1e6) and a docked ship of equal mass 10 m
        // apart: if the child were integrated, the station would be
        // pulled hard (G*1e6/100 ~ 6.7e-7 m/s^2, visible over steps).
        // Pinned, the station has no other free body and moves
        // exactly linearly.
        let mut world = PhysicsWorld::new();
        world.add(body(
            1,
            Kind::Ship,
            1.0e6,
            1.0,
            Vec3d::new(0.0, 0.0, 10.0),
            Vec3d::new(0.0, 0.0, 1.0),
        ));
        world.add(body(2, Kind::Other, 1.0e6, 1.0, Vec3d::ZERO, Vec3d::ZERO));
        let port = DockPort::new(PortId(1), BodyId(2), Vec3d::new(0.0, 0.0, 10.0))
            .with_angular_velocity(Vec3d::new(0.0, 0.0, 1.0));
        // ω × r = (0,0,1)×(0,0,10) = 0, so port velocity is zero;
        // set ship velocity to 0 for capture, then re-derive below.
        world.get_mut(BodyId(1)).unwrap().velocity = Vec3d::ZERO;
        world.attachments.insert_port(port.clone());
        assert!(matches!(
            capture(&mut world, &port, 1.0),
            CaptureOutcome::Accepted { .. }
        ));
        for _ in 0..10 {
            world.step(1.0, &step_cfg());
        }
        let station = world.get(BodyId(2)).unwrap();
        assert_eq!(
            station.position,
            Vec3d::ZERO,
            "station moved: {:?}",
            station.position
        );
        assert_eq!(station.velocity, Vec3d::ZERO);
    }
}
