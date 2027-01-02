//! Docking presentation adapters (PLAN-v0.2 §2.2, ADR-0006).
//!
//! This module is render-side only. It never captures, releases, or
//! integrates anything, and it never writes to [`PhysicsWorld`].
//! Docking *physics* — capture gates, dwell, the pinned kinematic
//! constraint, and release velocity — belongs to `stellar-physics`
//! (`attachment.rs`, Wave 2.1). When that lands, the demo projects
//! authoritative attachment state into [`DockState`] here; until then
//! the demo writes [`DockState`] directly from its own capture logic.
//!
//! # `DockState` contract (demo writes, render reads)
//!
//! [`DockState`] is a presentation mirror of "which child visual is
//! currently held at which carrier, and at what residual pose":
//!
//! * **Writer:** the demo (or any game). On capture it inserts one
//!   entry, keyed by the *child* `BodyId`, via [`DockState::dock`] /
//!   [`DockState::dock_at`]; on undock it removes the entry via
//!   [`DockState::undock`]. The demo is the only writer. Render
//!   systems in this module only ever read it.
//! * **Reader:** [`sync_docked_visuals`]. It looks the entry up by
//!   child `BodyId`, finds the carrier body in [`PhysicsState`], and
//!   places the child's `BodyVisual` at
//!   `carrier.position + attachment.residual_offset` converted through
//!   [`FrameOrigin::to_local`], with `attachment.residual_rotation` as
//!   its orientation. While an entry exists the child visual gets a
//!   [`DockedBy`] marker; when the entry disappears the marker is
//!   removed and the next [`sync_body_transforms`] pass restores the
//!   child's own physics position.
//! * **Residual pose:** `residual_offset` is in *carrier-local* f64
//!   metres relative to the carrier body's origin, and
//!   `residual_rotation` is the child's orientation in that same
//!   carrier-local frame. v0.2 carriers have identity attitude, so
//!   the barycentric child position is `carrier.position +
//!   residual_offset` and the world orientation is
//!   `residual_rotation` — the same form as ADR-0006 §2.4's
//!   `x_child = x_carrier + r_total`. A demo that captures relative
//!   to a specific port should fold the port offset into
//!   `residual_offset` before inserting the entry; this module does
//!   not need to know which port (that is kept, if at all, in the
//!   optional `port_id` for HUD/debugging).
//! * **No teleport, no physics:** inserting an entry moves only a
//!   render `Transform`. If the demo's capture logic has not yet
//!   pinned the child body in physics, the visual will sit at the
//!   residual pose while the body still flies free — the demo must
//!   keep the two in step. This module deliberately does not try to
//!   reconcile them.
//! * **Origin safety:** all positioning goes through
//!   [`FrameOrigin::to_local`] in f64 first, exactly like
//!   `sync_body_transforms`. Re-centring the frame origin moves
//!   parent and child visuals together and can never change the
//!   residual pose.
//! * **Not saved:** `DockState` is presentation state and is never
//!   serialised by the snapshot envelope (ADR-0008 §3.6.5). Authoritative
//!   attachment state, when W2.1 lands, is stored on `PhysicsWorld`
//!   (`PhysicsWorld::attachments`, `#[serde(default)]`) and round-trips
//!   through `snapshot.rs`; the demo rebuilds `DockState` from it on
//!   load.
//! * **Undock:** removing the entry is the whole contract. No
//!   separation velocity, dwell, or gate is handled here.
//!
//! # Port markers
//!
//! [`DockPorts`] is the demo-authored registry of dock ports:
//! carrier `BodyId` -> list of [`DockPortDefinition`] (port id and
//! carrier-local f64 offset). [`reconcile_dock_port_markers`] spawns
//! one small marker entity per definition (tagged [`DockPortVisual`])
//! and despawns markers whose carrier or definition disappears;
//! [`sync_dock_port_markers`] places each marker at
//! `carrier.position + offset` via `FrameOrigin` every frame.
//! Markers are deliberately *independent* entities, not `ChildOf`
//! the carrier visual: a carrier visual's `Transform.scale` is its
//! collision radius, so a child entity's offset would be scaled by
//! that radius. A `DockPortVisual` carrying the f64 offset keeps the
//! conversion in one place and origin-safe.
//!
//! # Relative navigation
//!
//! [`relative_nav`] is a pure f64 helper for HUDs: range, closing
//! speed, and transverse (lateral) speed between two bodies. See its
//! documentation for the exact sign conventions.

use std::collections::{BTreeMap, HashMap, HashSet};

use bevy::prelude::*;

use crate::physics::{Body, BodyId, Vec3d};
use crate::render::FrameOrigin;
use crate::render::body_render::{BodyVisual, PhysicsState};

/// Double-precision quaternion alias (glam 0.34, matching the
/// physics crate's `Quatd` convention). Bevy's `Quat` is glam 0.33
/// and is a different type; [`dock.rs`] converts component-wise at
/// the render boundary, never by transmuting.
pub type Quatd = glam::DQuat;

/// Port marker scale as a fraction of the carrier's collision radius.
pub const PORT_MARKER_FRACTION: f64 = 0.02;
/// Minimum port-marker radius in metres (so markers on tiny carriers
/// stay visible).
pub const PORT_MARKER_MIN_M: f32 = 2.0;
/// Maximum port-marker radius in metres (so markers on stars do not
/// swallow the frame).
pub const PORT_MARKER_MAX_M: f32 = 50.0;

/// One authored dock port on a carrier body.
///
/// `offset` is in carrier-local f64 metres from the carrier origin
/// (v0.2 carriers have identity attitude, so it is also the
/// barycentric offset from the carrier position).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockPortDefinition {
    pub id: u64,
    pub offset: Vec3d,
}

impl DockPortDefinition {
    pub fn new(id: u64, offset: Vec3d) -> Self {
        Self { id, offset }
    }
}

/// Demo-authored dock-port registry: carrier `BodyId` -> ports.
///
/// Inserted (empty) by [`DockPlugin`]. The demo populates it when it
/// spawns station content; render systems only read it. Ports are
/// stored in a `BTreeMap` so marker reconciliation iterates in
/// deterministic carrier-id order.
#[derive(Resource, Clone, Debug, Default)]
pub struct DockPorts {
    pub ports: BTreeMap<BodyId, Vec<DockPortDefinition>>,
}

impl DockPorts {
    /// Adds a port, replacing any existing port with the same `id`
    /// on the same carrier. Insertion order per carrier is kept.
    pub fn add_port(&mut self, carrier: BodyId, definition: DockPortDefinition) {
        let entry = self.ports.entry(carrier).or_default();
        if let Some(existing) = entry.iter_mut().find(|p| p.id == definition.id) {
            *existing = definition;
        } else {
            entry.push(definition);
        }
    }

    /// Ports for `carrier`, in insertion order (empty if none).
    pub fn ports_for(&self, carrier: BodyId) -> &[DockPortDefinition] {
        self.ports.get(&carrier).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Removes every port for `carrier`.
    pub fn remove_carrier(&mut self, carrier: BodyId) {
        self.ports.remove(&carrier);
    }

    /// Total number of port definitions across all carriers.
    pub fn len(&self) -> usize {
        self.ports.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.ports.is_empty()
    }
}

/// Presentation pose of a docked child, relative to its carrier.
///
/// See the module-level [`DockState`] contract for the frame
/// conventions: `residual_offset` and `residual_rotation` are in the
/// carrier-local frame (identity attitude in v0.2), measured from
/// the carrier body's origin.
#[derive(Clone, Debug, PartialEq)]
pub struct DockAttachment {
    /// Carrier (parent) body id.
    pub parent: BodyId,
    /// Port the child docked at, if the writer knows it. HUD and
    /// debugging only; placement does not use it.
    pub port_id: Option<u64>,
    /// Carrier-local f64 offset from the carrier origin.
    pub residual_offset: Vec3d,
    /// Carrier-local orientation.
    pub residual_rotation: Quatd,
}

impl DockAttachment {
    /// Attachment at `residual_offset` with identity orientation.
    pub fn new(parent: BodyId, residual_offset: Vec3d) -> Self {
        Self {
            parent,
            port_id: None,
            residual_offset,
            residual_rotation: Quatd::IDENTITY,
        }
    }

    pub fn with_port(mut self, port_id: u64) -> Self {
        self.port_id = Some(port_id);
        self
    }

    pub fn with_pose(mut self, residual_offset: Vec3d, residual_rotation: Quatd) -> Self {
        self.residual_offset = residual_offset;
        self.residual_rotation = residual_rotation;
        self
    }
}

/// Render-side mirror of docked pairs: child `BodyId` ->
/// [`DockAttachment`].
///
/// Written only by the demo (see the module contract); read only by
/// [`sync_docked_visuals`]. Inserted (empty) by [`DockPlugin`].
#[derive(Resource, Clone, Debug, Default)]
pub struct DockState {
    pub attachments: BTreeMap<BodyId, DockAttachment>,
}

impl DockState {
    /// Records `child` as docked at `attachment.parent` with the
    /// given residual pose. Replaces any existing entry for `child`.
    pub fn dock(&mut self, child: BodyId, attachment: DockAttachment) {
        self.attachments.insert(child, attachment);
    }

    /// Convenience: dock `child` at `parent` with an identity
    /// orientation at carrier-local `residual_offset`.
    pub fn dock_at(&mut self, child: BodyId, parent: BodyId, residual_offset: Vec3d) {
        self.attachments
            .insert(child, DockAttachment::new(parent, residual_offset));
    }

    /// Removes the dock record for `child`, returning it if present.
    /// This is the whole undock contract for rendering.
    pub fn undock(&mut self, child: BodyId) -> Option<DockAttachment> {
        self.attachments.remove(&child)
    }

    pub fn is_docked(&self, child: BodyId) -> bool {
        self.attachments.contains_key(&child)
    }

    /// Parent (carrier) of a docked child, if any.
    pub fn parent_of(&self, child: BodyId) -> Option<BodyId> {
        self.attachments.get(&child).map(|a| a.parent)
    }

    pub fn get(&self, child: BodyId) -> Option<&DockAttachment> {
        self.attachments.get(&child)
    }

    pub fn len(&self) -> usize {
        self.attachments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty()
    }

    pub fn clear(&mut self) {
        self.attachments.clear();
    }
}

/// Marker for a spawned dock-port marker entity.
///
/// Carries the f64 carrier-local offset so
/// [`sync_dock_port_markers`] can place the marker from physics
/// state via [`FrameOrigin`] every frame, without depending on the
/// carrier visual's (radius-scaled) transform.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct DockPortVisual {
    pub carrier: BodyId,
    pub port_id: u64,
    pub offset: Vec3d,
}

/// Marker on a child visual that is currently docked: the contained
/// `BodyId` is the carrier (parent). Inserted and removed by
/// [`sync_docked_visuals`] in lock-step with [`DockState`].
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockedBy(pub BodyId);

/// HUD-relative-navigation data for one ship/target pair.
///
/// All values are f64, computed from barycentric positions and
/// velocities (see [`relative_nav`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelativeNav {
    /// Distance ship -> target, metres (always >= 0).
    pub range: f64,
    /// Closing speed, m/s: positive when the target is approaching
    /// the ship along the line of sight, negative when receding.
    /// Zero when the bodies coincide (no line-of-sight direction).
    pub closure: f64,
    /// Transverse (lateral) relative speed, m/s: the component of
    /// the relative velocity perpendicular to the line of sight.
    /// Zero for a purely head-on or directly receding approach.
    pub lateral: f64,
}

/// Relative navigation between `ship` and `target` (both physics
/// bodies, barycentric f64).
///
/// With `r = target.position - ship.position` and
/// `v = target.velocity - ship.velocity`:
///
/// * `range = |r|`
/// * `closure = -(r_hat . v)` when `range > 0`, else `0`
/// * `lateral = |v - (r_hat . v) r_hat|` when `range > 0`, else
///   `|v|` (with no line of sight every velocity is transverse).
pub fn relative_nav(ship: &Body, target: &Body) -> RelativeNav {
    relative_nav_state(
        ship.position,
        ship.velocity,
        target.position,
        target.velocity,
    )
}

/// Core of [`relative_nav`] over raw f64 positions/velocities, so
/// HUDs that track a reference point rather than a body origin can
/// use the same math.
pub fn relative_nav_state(
    ship_position: Vec3d,
    ship_velocity: Vec3d,
    target_position: Vec3d,
    target_velocity: Vec3d,
) -> RelativeNav {
    let r = target_position - ship_position;
    let v = target_velocity - ship_velocity;
    let range = r.length();
    if range == 0.0 || !range.is_finite() {
        return RelativeNav {
            range: 0.0,
            closure: 0.0,
            lateral: v.length(),
        };
    }
    let axis = r / range;
    let radial = v.dot(axis);
    RelativeNav {
        range,
        closure: -radial,
        lateral: (v - axis * radial).length(),
    }
}

/// Marker mesh radius (metres) for a carrier of the given radius:
/// 2% of the radius, clamped to a visible, non-dominating range.
/// Pure, so marker sizing is unit-testable without assets.
pub fn port_marker_scale(carrier_radius: f64) -> f32 {
    ((carrier_radius.max(1.0) * PORT_MARKER_FRACTION) as f32)
        .clamp(PORT_MARKER_MIN_M, PORT_MARKER_MAX_M)
}

/// Shared mesh/material for all port markers. Built lazily on first
/// reconciliation (same pattern as `BodyVisualAssets`).
#[derive(Resource)]
pub struct DockVisualAssets {
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

fn build_dock_assets(
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
) -> DockVisualAssets {
    let mesh = match Sphere::new(1.0).mesh().ico(2) {
        Ok(mesh) => meshes.add(mesh),
        Err(_) => meshes.add(Sphere::new(1.0).mesh().uv(16, 8)),
    };
    let material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.0, 0.9, 1.0),
        emissive: LinearRgba::rgb(0.2, 1.5, 2.0),
        perceptual_roughness: 0.35,
        metallic: 0.2,
        ..default()
    });
    DockVisualAssets { mesh, material }
}

fn quatd_to_quat(q: Quatd) -> Quat {
    Quat::from_xyzw(q.x as f32, q.y as f32, q.z as f32, q.w as f32).normalize()
}

/// Spawns a marker for every registry port whose carrier exists in
/// [`PhysicsState`], and despawns markers for carriers/ports that
/// have disappeared. Runs in `PostUpdate` so a freshly spawned
/// `BodyVisual` from `Update` is already present.
pub fn reconcile_dock_port_markers(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    registry: Res<DockPorts>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut assets: Option<ResMut<DockVisualAssets>>,
    existing: Query<(Entity, &DockPortVisual)>,
) {
    let Some(state) = state else { return };
    let Some(assets) = assets.as_deref_mut() else {
        commands.insert_resource(build_dock_assets(&mut meshes, &mut materials));
        return; // markers spawn next frame once assets exist
    };
    // Desired markers, deterministic (BTreeMap carrier order,
    // registry insertion order per carrier).
    let mut desired: Vec<(BodyId, u64, Vec3d, f32)> = Vec::new();
    for (carrier, ports) in &registry.ports {
        if let Some(body) = state.body(*carrier) {
            for port in ports {
                desired.push((
                    *carrier,
                    port.id,
                    port.offset,
                    port_marker_scale(body.radius),
                ));
            }
        }
    }
    let desired_keys: HashSet<(BodyId, u64)> = desired
        .iter()
        .map(|(carrier, id, _, _)| (*carrier, *id))
        .collect();
    let existing_keys: HashSet<(BodyId, u64)> = existing
        .iter()
        .map(|(_, marker)| (marker.carrier, marker.port_id))
        .collect();
    for (carrier, id, offset, scale) in desired {
        if existing_keys.contains(&(carrier, id)) {
            continue;
        }
        commands.spawn((
            DockPortVisual {
                carrier,
                port_id: id,
                offset,
            },
            Mesh3d(assets.mesh.clone()),
            MeshMaterial3d(assets.material.clone()),
            Transform::from_scale(Vec3::splat(scale)),
        ));
    }
    // Despawn stale markers (carrier gone from physics or registry).
    for (entity, marker) in &existing {
        if !desired_keys.contains(&(marker.carrier, marker.port_id)) {
            commands.entity(entity).despawn();
        }
    }
}

/// Places every [`DockPortVisual`] at `carrier.position + offset`
/// via [`FrameOrigin`], and restores its marker scale from the
/// carrier's current radius.
pub fn sync_dock_port_markers(
    state: Option<Res<PhysicsState>>,
    origin: Res<FrameOrigin>,
    mut query: Query<(&DockPortVisual, &mut Transform)>,
) {
    let Some(state) = state else { return };
    for (marker, mut transform) in &mut query {
        let Some(body) = state.body(marker.carrier) else {
            continue;
        };
        transform.translation = origin.to_local(body.position + marker.offset);
        transform.scale = Vec3::splat(port_marker_scale(body.radius));
    }
}

/// Syncs docked child visuals to their carriers via [`FrameOrigin`]
/// (see the module [`DockState`] contract), tagging them with
/// [`DockedBy`] while docked and removing the tag on undock.
///
/// Runs in `PostUpdate`, after `sync_body_transforms` in `Update`,
/// so a docked child's transform is the final one written each
/// frame. Scale is left untouched (it belongs to
/// `sync_body_transforms`); only translation and rotation are
/// driven from `DockState`.
pub fn sync_docked_visuals(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    origin: Res<FrameOrigin>,
    dock_state: Res<DockState>,
    mut visuals: Query<(Entity, &BodyVisual, Option<&DockedBy>, &mut Transform)>,
) {
    let Some(state) = state else { return };
    let collected: Vec<(Entity, BodyId, Option<BodyId>, Transform)> = visuals
        .iter()
        .map(|(entity, visual, docked, transform)| {
            (entity, visual.id, docked.map(|d| d.0), *transform)
        })
        .collect();
    let mut by_child: HashMap<BodyId, (Entity, Option<BodyId>)> = HashMap::new();
    for (entity, child, docked, _) in &collected {
        by_child.insert(*child, (*entity, *docked));
    }
    // Apply DockState -> visuals (BTreeMap order: deterministic).
    // Transform writes go through the live query again via the
    // collected entity handles by re-querying is awkward, so use
    // `world` access through the query's stored transforms: instead,
    // mutate via a second iteration over the query.
    let mut transform_updates: Vec<(BodyId, Vec3, Quat)> = Vec::new();
    for (child, attachment) in &dock_state.attachments {
        let Some((entity, current)) = by_child.get(child) else {
            continue;
        };
        if *current != Some(attachment.parent) {
            commands.entity(*entity).insert(DockedBy(attachment.parent));
        }
        let Some(parent_body) = state.body(attachment.parent) else {
            continue;
        };
        transform_updates.push((
            *child,
            origin.to_local(parent_body.position + attachment.residual_offset),
            quatd_to_quat(attachment.residual_rotation),
        ));
    }
    for (child, translation, rotation) in transform_updates {
        if let Some((_, _, _, mut transform)) = visuals
            .iter_mut()
            .find(|(_, visual, _, _)| visual.id == child)
        {
            transform.translation = translation;
            transform.rotation = rotation;
        }
    }
    // Remove stale DockedBy tags (undocked, or re-docked elsewhere
    // is handled above). sync_body_transforms will restore the
    // child's own physics transform next frame.
    for (entity, child, docked, _) in &collected {
        if let Some(parent) = docked {
            let still_docked = dock_state.get(*child).is_some_and(|a| a.parent == *parent);
            if !still_docked {
                commands.entity(*entity).remove::<DockedBy>();
            }
        }
    }
}

/// Plugin: registers [`DockState`] and [`DockPorts`] (both empty),
/// ensures asset resources exist, and runs the port-marker and
/// docked-visual systems in `PostUpdate`.
///
/// Additive and safe to add alongside [`BodyRenderPlugin`]; it does
/// not require `PhysicsState` to exist (systems no-op without it)
/// and never touches physics. The demo authors [`DockPorts`] and
/// maintains [`DockState`] (see the module contract).
pub struct DockPlugin;

impl Plugin for DockPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy::asset::AssetPlugin>() {
            app.add_plugins(bevy::asset::AssetPlugin::default());
        }
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        if !app.world().contains_resource::<Assets<StandardMaterial>>() {
            app.init_asset::<StandardMaterial>();
        }
        app.init_resource::<FrameOrigin>()
            .init_resource::<DockState>()
            .init_resource::<DockPorts>()
            .add_systems(
                PostUpdate,
                (reconcile_dock_port_markers, sync_dock_port_markers).chain(),
            )
            .add_systems(PostUpdate, sync_docked_visuals);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{Body, Kind};

    fn body_at(kind: Kind, radius: f64, pos: Vec3d, vel: Vec3d) -> Body {
        let mut body = Body::new(BodyId(0), "test", kind, 1.0e24, radius);
        body.position = pos;
        body.velocity = vel;
        body
    }

    fn make_app(bodies: Vec<Body>) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(crate::render::BodyRenderPlugin);
        app.add_plugins(DockPlugin);
        let mut world = crate::physics::PhysicsWorld::new();
        for b in bodies {
            world.add(b);
        }
        app.insert_resource(PhysicsState::new(world));
        app
    }

    #[test]
    fn relative_nav_head_on_closing() {
        let ship = body_at(Kind::Ship, 20.0, Vec3d::ZERO, Vec3d::ZERO);
        let target = body_at(
            Kind::Other,
            100.0,
            Vec3d::new(100.0, 0.0, 0.0),
            Vec3d::new(-10.0, 0.0, 0.0),
        );
        let nav = relative_nav(&ship, &target);
        assert_eq!(nav.range, 100.0);
        assert_eq!(nav.closure, 10.0);
        assert_eq!(nav.lateral, 0.0);
    }

    #[test]
    fn relative_nav_receding_and_transverse() {
        let ship = body_at(Kind::Ship, 20.0, Vec3d::ZERO, Vec3d::ZERO);
        // Receding directly: negative closure, no lateral.
        let receding = body_at(
            Kind::Other,
            100.0,
            Vec3d::new(100.0, 0.0, 0.0),
            Vec3d::new(5.0, 0.0, 0.0),
        );
        let nav = relative_nav(&ship, &receding);
        assert_eq!(nav.range, 100.0);
        assert_eq!(nav.closure, -5.0);
        assert_eq!(nav.lateral, 0.0);
        // Purely crossing at 90 degrees: no closure, full lateral.
        let crossing = body_at(
            Kind::Other,
            100.0,
            Vec3d::new(0.0, 100.0, 0.0),
            Vec3d::new(10.0, 0.0, 0.0),
        );
        let nav = relative_nav(&ship, &crossing);
        assert_eq!(nav.range, 100.0);
        assert_eq!(nav.closure, 0.0);
        assert_eq!(nav.lateral, 10.0);
        // Mixed: 100 m along +X, closing 6 and crossing 8.
        let mixed = body_at(
            Kind::Other,
            100.0,
            Vec3d::new(100.0, 0.0, 0.0),
            Vec3d::new(-6.0, 8.0, 0.0),
        );
        let nav = relative_nav_state(Vec3d::ZERO, Vec3d::ZERO, mixed.position, mixed.velocity);
        assert_eq!(nav.range, 100.0);
        assert_eq!(nav.closure, 6.0);
        assert_eq!(nav.lateral, 8.0);
    }

    #[test]
    fn relative_nav_coincident_is_finite() {
        let ship = body_at(Kind::Ship, 20.0, Vec3d::new(1.0, 2.0, 3.0), Vec3d::ZERO);
        let target = body_at(
            Kind::Other,
            100.0,
            Vec3d::new(1.0, 2.0, 3.0),
            Vec3d::new(3.0, 4.0, 0.0),
        );
        let nav = relative_nav(&ship, &target);
        assert_eq!(nav.range, 0.0);
        assert_eq!(nav.closure, 0.0);
        assert_eq!(nav.lateral, 5.0);
        assert!(nav.range.is_finite() && nav.closure.is_finite() && nav.lateral.is_finite());
    }

    #[test]
    fn dock_state_dock_and_undock_api() {
        let mut state = DockState::default();
        assert!(state.is_empty());
        state.dock_at(BodyId(2), BodyId(1), Vec3d::new(10.0, 0.0, 0.0));
        assert!(state.is_docked(BodyId(2)));
        assert_eq!(state.parent_of(BodyId(2)), Some(BodyId(1)));
        assert_eq!(state.len(), 1);
        let removed = state.undock(BodyId(2)).expect("docked entry");
        assert_eq!(removed.parent, BodyId(1));
        assert_eq!(removed.residual_offset, Vec3d::new(10.0, 0.0, 0.0));
        assert!(!state.is_docked(BodyId(2)));
        assert_eq!(state.undock(BodyId(2)), None);
        // Full pose form keeps port id and rotation.
        let pose = DockAttachment::new(BodyId(1), Vec3d::ZERO)
            .with_port(7)
            .with_pose(
                Vec3d::new(1.0, 2.0, 3.0),
                Quatd::from_axis_angle(Vec3d::Y, 0.5),
            );
        state.dock(BodyId(3), pose);
        assert_eq!(state.get(BodyId(3)).unwrap().port_id, Some(7));
    }

    #[test]
    fn dock_ports_registry_add_and_replace() {
        let mut registry = DockPorts::default();
        registry.add_port(
            BodyId(1),
            DockPortDefinition::new(1, Vec3d::new(10.0, 0.0, 0.0)),
        );
        registry.add_port(
            BodyId(1),
            DockPortDefinition::new(2, Vec3d::new(0.0, 20.0, 0.0)),
        );
        registry.add_port(
            BodyId(1),
            DockPortDefinition::new(1, Vec3d::new(11.0, 0.0, 0.0)),
        );
        assert_eq!(registry.len(), 2);
        assert_eq!(
            registry.ports_for(BodyId(1))[0].offset,
            Vec3d::new(11.0, 0.0, 0.0)
        );
        assert!(registry.ports_for(BodyId(99)).is_empty());
        registry.remove_carrier(BodyId(1));
        assert!(registry.is_empty());
    }

    #[test]
    fn port_marker_scale_clamps() {
        assert_eq!(port_marker_scale(100.0), 2.0); // 2% = 2, at floor
        assert_eq!(port_marker_scale(10_000.0), 50.0); // 2% = 200 -> cap
        assert!((port_marker_scale(1000.0) - 20.0).abs() < 1e-6);
        assert_eq!(port_marker_scale(0.0), 2.0); // degenerate radius floor
    }

    #[test]
    fn dock_plugin_initialises_resources_headless() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(DockPlugin);
        assert!(app.world().resource::<DockState>().is_empty());
        assert!(app.world().resource::<DockPorts>().is_empty());
        app.update();
        assert!(app.world().resource::<DockState>().is_empty());
    }

    #[test]
    fn headless_port_markers_spawn_and_follow_parent() {
        let station_pos = Vec3d::new(1.0e9, 2.0e8, -3.0e8);
        let mut app = make_app(vec![body_at(Kind::Other, 1000.0, station_pos, Vec3d::ZERO)]);
        app.world_mut().resource_mut::<DockPorts>().add_port(
            BodyId(1),
            DockPortDefinition::new(1, Vec3d::new(100.0, 0.0, 0.0)),
        );
        app.update();
        app.update();
        app.update();
        let markers: Vec<(DockPortVisual, Vec3)> = app
            .world_mut()
            .query::<(&DockPortVisual, &Transform)>()
            .iter(app.world())
            .map(|(m, t)| (*m, t.translation))
            .collect();
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].0.carrier, BodyId(1));
        assert_eq!(markers[0].0.port_id, 1);
        let origin = *app.world().resource::<FrameOrigin>();
        assert_eq!(
            markers[0].1,
            origin.to_local(station_pos + Vec3d::new(100.0, 0.0, 0.0))
        );
        // Parent moves: marker follows through FrameOrigin.
        let moved = station_pos + Vec3d::new(500.0, -25.0, 10.0);
        app.world_mut().resource_mut::<PhysicsState>().world.bodies[0].position = moved;
        app.update();
        let after: Vec<Vec3> = app
            .world_mut()
            .query::<(&DockPortVisual, &Transform)>()
            .iter(app.world())
            .map(|(_, t)| t.translation)
            .collect();
        assert_eq!(
            after,
            vec![origin.to_local(moved + Vec3d::new(100.0, 0.0, 0.0))]
        );
    }

    #[test]
    fn headless_docked_child_syncs_to_parent_then_undocks() {
        let parent_pos = Vec3d::new(1.0e9, 2.0e8, -3.0e8);
        let mut app = make_app(vec![
            body_at(Kind::Other, 1000.0, parent_pos, Vec3d::new(0.0, 100.0, 0.0)),
            body_at(Kind::Ship, 20.0, Vec3d::ZERO, Vec3d::ZERO),
        ]);
        let residual = Vec3d::new(10.0, 0.0, 0.0);
        app.world_mut()
            .resource_mut::<DockState>()
            .dock_at(BodyId(2), BodyId(1), residual);
        // Centre the render frame on the parent: at a 1e9 m barycentric
        // offset, a 10 m residual is below f32 quantization (ulp = 64 m),
        // so the local frame must be recentred first (as the demo does
        // via recenter_on_ship).
        app.world_mut()
            .resource_mut::<FrameOrigin>()
            .recenter_around(parent_pos);
        app.update();
        app.update();
        let origin = *app.world().resource::<FrameOrigin>();
        let (translation, docked) = app
            .world_mut()
            .query_filtered::<(&Transform, Option<&DockedBy>), With<BodyVisual>>()
            .iter(app.world())
            .find(|(t, _)| t.translation == origin.to_local(parent_pos + residual))
            .map(|(t, d)| (t.translation, d.copied()))
            .expect("docked ship visual at residual pose");
        assert_eq!(translation, origin.to_local(parent_pos + residual));
        assert_eq!(docked, Some(DockedBy(BodyId(1))));
        // Undock: tag removed and physics transform restored next frame.
        app.world_mut()
            .resource_mut::<DockState>()
            .undock(BodyId(2));
        app.update();
        let ship_transforms: Vec<(Vec3, Option<BodyId>)> = app
            .world_mut()
            .query_filtered::<(&BodyVisual, &Transform, Option<&DockedBy>), With<BodyVisual>>()
            .iter(app.world())
            .filter(|(v, _, _)| v.kind == Kind::Ship)
            .map(|(_, t, d)| (t.translation, d.map(|d| d.0)))
            .collect();
        assert_eq!(ship_transforms, vec![(origin.to_local(Vec3d::ZERO), None)]);
    }

    #[test]
    fn headless_docked_child_rotation_follows_residual_pose() {
        let parent_pos = Vec3d::new(1.0e9, 0.0, 0.0);
        let mut app = make_app(vec![
            body_at(Kind::Other, 1000.0, parent_pos, Vec3d::ZERO),
            body_at(Kind::Ship, 20.0, Vec3d::ZERO, Vec3d::ZERO),
        ]);
        let rotation = Quatd::from_axis_angle(Vec3d::Y, std::f64::consts::FRAC_PI_2);
        app.world_mut().resource_mut::<DockState>().dock(
            BodyId(2),
            DockAttachment::new(BodyId(1), Vec3d::new(5.0, 0.0, 0.0))
                .with_pose(Vec3d::new(5.0, 0.0, 0.0), rotation),
        );
        app.update();
        app.update();
        let rotation_found = app
            .world_mut()
            .query_filtered::<(&BodyVisual, &Transform), With<BodyVisual>>()
            .iter(app.world())
            .find(|(v, _)| v.kind == Kind::Ship)
            .map(|(_, t)| t.rotation)
            .expect("ship visual");
        let expected = Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_2);
        assert!(
            rotation_found.dot(expected).abs() > 0.999_999,
            "rotation {rotation_found:?} != expected {expected:?}"
        );
    }
}
