//! Comet tails: presentation-only visuals for [`Kind::Comet`] bodies.
//!
//! Each comet gets **two** tail entities, one per [`TailKind`]:
//!
//! * **Dust tail** — broad, warm, shorter. [`TailKind::Dust`].
//! * **Ion tail** — narrow, blue, longer. [`TailKind::Ion`].
//!
//! # Geometry
//!
//! Both tails share the same unit-mesh construction
//! ([`build_tail_mesh`]): a tapered cone lying on the local **+Z** axis,
//! with its base (radius 1, full opacity) at `z = 0` and an apex at
//! `z = 1`. The mesh is built once and cached in [`CometTailAssets`];
//! per frame [`sync_comet_tails`] only rewrites the entity's
//! `Transform` — translation to the nucleus (via
//! [`FrameOrigin::to_local`]), rotation mapping +Z away from the
//! nearest star, and scale `(base_radius, base_radius, length)` — and
//! toggles [`Visibility`]. Nothing is rebuilt per frame and nothing is
//! ever written back into physics.
//!
//! Opacity falloff along the length is baked into the mesh as
//! per-vertex colours ([`Mesh::ATTRIBUTE_COLOR`], alpha =
//! [`TailKind::peak_alpha`] × [`opacity_profile`]); the material is
//! `unlit` + [`AlphaMode::Blend`] + double-sided (`cull_mode: None`),
//! so the vertex colour *is* the final base colour (Bevy replaces
//! `base_color` with the vertex colour when `VERTEX_COLORS` is set).
//!
//! # Tail model
//!
//! Direction and distance are computed in **f64** from
//! [`PhysicsState`] barycentric positions
//! ([`nearest_star`], [`tail_direction`]); only the finished direction
//! and the nucleus position cross to f32, via the same
//! [`FrameOrigin`] conversion the body visuals use. The tail points
//! directly away from the nearest star — no orbital-plane bending, no
//! velocity aberration (documented simplification).
//!
//! Length follows a `1/r²` star-flux law normalised at
//! [`CometTailSettings::reference_distance_m`]:
//!
//! ```text
//! flux(r)   = clamp((reference / max(r, 1 m))², 0, 1)
//! length    = max_length(kind) * flux(r)
//! ```
//!
//! [`tail_visible`] hides the tail when the flux drops below
//! [`CometTailSettings::min_visible_flux`], so distant comets get no
//! tail instead of a degenerate sliver. Base width is a fixed fraction
//! of the length ([`TailKind::width_fraction`]), keeping the cone's
//! aspect constant as it stretches and shrinks.
//!
//! # Wiring (orchestrator's job — not done by this module)
//!
//! This file is deliberately not yet registered: it is not reachable
//! from the crate until the orchestrator adds `pub mod comet;` to
//! `render/mod.rs` (and, if desired, a re-export there) and adds
//! [`CometTailPlugin`] to the app alongside [`BodyRenderPlugin`]. The
//! plugin itself only needs a [`PhysicsState`] and a [`FrameOrigin`]
//! (the latter is initialised by the plugin if absent); asset
//! resources are initialised lazily/guarded, like the other render
//! plugins, so it also works under `MinimalPlugins`.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::physics::{Body, BodyId, Kind, Vec3d as DVec3};
use crate::render::body_render::PhysicsState;
use crate::render::frame_origin::FrameOrigin;

/// Which of a comet's two tails an entity represents.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TailKind {
    /// Broad, warm, dust-scattered tail.
    #[default]
    Dust,
    /// Narrow, blue, ionised-gas tail.
    Ion,
}

impl TailKind {
    /// Maximum tail length (m) at [`CometTailSettings::reference_distance_m`].
    pub fn max_length(&self, settings: &CometTailSettings) -> f64 {
        match self {
            TailKind::Dust => settings.dust_max_length_m,
            TailKind::Ion => settings.ion_max_length_m,
        }
    }

    /// Base radius as a fraction of the tail length (constant cone aspect).
    pub fn width_fraction(self) -> f64 {
        match self {
            TailKind::Dust => 0.025,
            TailKind::Ion => 0.008,
        }
    }

    /// Vertex-colour alpha at the base (`z = 0`); fades to 0 at the apex.
    pub fn peak_alpha(self) -> f32 {
        match self {
            TailKind::Dust => 0.5,
            TailKind::Ion => 0.7,
        }
    }

    /// Exponent of the `(1 - t)^exponent` opacity falloff along the length.
    pub fn opacity_exponent(self) -> f32 {
        match self {
            TailKind::Dust => 1.5,
            TailKind::Ion => 2.0,
        }
    }

    /// Tint carried by the vertex colours (linear-ish RGB, unit scale).
    pub fn tint(self) -> Vec3 {
        match self {
            // Warm amber dust.
            TailKind::Dust => Vec3::new(1.0, 0.72, 0.42),
            // Ionised-gas blue.
            TailKind::Ion => Vec3::new(0.45, 0.65, 1.0),
        }
    }
}

/// Marks a tail entity as one of the two tails of a comet body.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CometTail {
    /// The comet this tail belongs to.
    pub id: BodyId,
    /// Dust or ion tail.
    pub tail: TailKind,
}

/// Tunables for the tail model. Presentation-only; defaults match the
/// pocket-system scale (~1e8–1e9 m) used by the demo.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct CometTailSettings {
    /// Distance (m) at which relative star flux is 1.0.
    pub reference_distance_m: f64,
    /// Dust-tail length (m) at the reference distance.
    pub dust_max_length_m: f64,
    /// Ion-tail length (m) at the reference distance.
    pub ion_max_length_m: f64,
    /// Tails are hidden when relative flux falls below this.
    pub min_visible_flux: f64,
    /// Radial segments per ring in [`build_tail_mesh`].
    pub radial_segments: u32,
    /// Rings along the length in [`build_tail_mesh`] (apex is extra).
    pub rings: u32,
}

impl Default for CometTailSettings {
    fn default() -> Self {
        Self {
            reference_distance_m: 1.0e9,
            dust_max_length_m: 2.0e7,
            ion_max_length_m: 4.0e7,
            min_visible_flux: 0.02,
            radial_segments: 16,
            rings: 8,
        }
    }
}

/// Relative star flux at `distance_m`: `(reference / r)²`, clamped to
/// `[0, 1]`. Non-finite distances give 0 (no tail); a zero/tiny
/// distance saturates at 1 instead of dividing by zero.
pub fn star_flux(distance_m: f64, settings: &CometTailSettings) -> f64 {
    if !distance_m.is_finite() {
        return 0.0;
    }
    let reference = settings.reference_distance_m;
    if !reference.is_finite() || reference <= 0.0 {
        return 0.0;
    }
    let r = distance_m.max(1.0);
    ((reference / r).powi(2)).clamp(0.0, 1.0)
}

/// Tail length (m) for `kind` at `distance_m` from the nearest star:
/// `max_length(kind) * flux`. Monotonically decreasing in distance.
pub fn tail_length(distance_m: f64, kind: TailKind, settings: &CometTailSettings) -> f64 {
    kind.max_length(settings) * star_flux(distance_m, settings)
}

/// Whether a tail at `distance_m` from its star should be drawn at all.
pub fn tail_visible(distance_m: f64, settings: &CometTailSettings) -> bool {
    let flux = star_flux(distance_m, settings);
    flux > 0.0 && flux >= settings.min_visible_flux
}

/// Unit tail direction: from the star toward (and past) the comet,
/// normalised in f64. `None` when the comet sits on the star or either
/// position is non-finite (the caller keeps the previous orientation).
pub fn tail_direction(comet_position: DVec3, star_position: DVec3) -> Option<DVec3> {
    let d = comet_position - star_position;
    if !d.is_finite() {
        return None;
    }
    let len = d.length();
    if len <= 0.0 || !len.is_finite() {
        return None;
    }
    Some(d / len)
}

/// Nearest [`Kind::Star`] body to `comet_position` by f64 squared
/// distance. Ties keep the first star in body order. Non-finite
/// positions are skipped. `None` when the world has no usable star.
pub fn nearest_star(comet_position: DVec3, bodies: &[Body]) -> Option<&Body> {
    if !comet_position.is_finite() {
        return None;
    }
    bodies
        .iter()
        .filter(|b| b.kind == Kind::Star && b.position.is_finite())
        .min_by(|a, b| {
            let da = comet_position.distance_squared(a.position);
            let db = comet_position.distance_squared(b.position);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Opacity profile along the tail: `t = 0` at the nucleus, `1` at the
/// apex. Returns the 0..=1 falloff factor (before
/// [`TailKind::peak_alpha`]); non-finite `t` gives 0.
pub fn opacity_profile(t: f64, kind: TailKind) -> f32 {
    if !t.is_finite() {
        return 0.0;
    }
    let t = t.clamp(0.0, 1.0);
    (1.0 - t).powf(kind.opacity_exponent() as f64) as f32
}

/// Base radius (m) for a tail of `length_m`: a fixed fraction of the
/// length, floored at 1 m so a degenerate length never collapses the
/// mesh to zero width.
pub fn tail_base_radius(length_m: f64, kind: TailKind) -> f64 {
    if !length_m.is_finite() || length_m <= 0.0 {
        return 1.0;
    }
    (length_m * kind.width_fraction()).max(1.0)
}

/// Unit tapered cone on +Z: base ring (radius 1) at `z = 0`, apex at
/// `z = 1`, radius profile `(1 - t)^0.75`. Vertex colours carry the
/// kind's tint and the [`opacity_profile`] alpha falloff. Normals are
/// radial (the material is unlit, so they are only approximate).
pub fn build_tail_mesh(kind: TailKind, settings: &CometTailSettings) -> Mesh {
    let segments = settings.radial_segments.max(4) as usize;
    let rings = settings.rings.max(2) as usize;
    let tint = kind.tint();
    let vertex_color = |t: f64| {
        Vec4::new(
            tint.x,
            tint.y,
            tint.z,
            kind.peak_alpha() * opacity_profile(t, kind),
        )
    };

    let mut positions: Vec<Vec3> = Vec::with_capacity(rings * segments + 2);
    let mut normals: Vec<Vec3> = Vec::with_capacity(rings * segments + 2);
    let mut uvs: Vec<Vec2> = Vec::with_capacity(rings * segments + 2);
    let mut colors: Vec<Vec4> = Vec::with_capacity(rings * segments + 2);

    // Rings stop short of the apex (t < 1); the apex vertex caps
    // the last ring, so no ring is degenerate at radius 0.
    for ring in 0..rings {
        let t = ring as f64 / rings as f64;
        let radius = (1.0 - t) as f32;
        let radius = radius.powf(0.75);
        for seg in 0..segments {
            let angle = 2.0 * std::f32::consts::PI * seg as f32 / segments as f32;
            let (sin, cos) = angle.sin_cos();
            positions.push(Vec3::new(cos * radius, sin * radius, t as f32));
            normals.push(Vec3::new(cos, sin, 0.0));
            uvs.push(Vec2::new(seg as f32 / segments as f32, t as f32));
            colors.push(vertex_color(t));
        }
    }
    // Base cap centre (z = 0, full opacity) and apex (z = 1, alpha 0).
    let base_centre = positions.len() as u32;
    positions.push(Vec3::ZERO);
    normals.push(Vec3::new(0.0, 0.0, -1.0));
    uvs.push(Vec2::new(0.5, 0.0));
    colors.push(vertex_color(0.0));

    let apex = positions.len() as u32;
    positions.push(Vec3::new(0.0, 0.0, 1.0));
    normals.push(Vec3::new(0.0, 0.0, 1.0));
    uvs.push(Vec2::new(0.5, 1.0));
    colors.push(vertex_color(1.0));

    let ring_index =
        |ring: usize, seg: usize| -> u32 { (ring * segments + (seg % segments)) as u32 };
    let mut indices: Vec<u32> = Vec::new();
    // Base cap fan.
    for seg in 0..segments {
        indices.extend_from_slice(&[base_centre, ring_index(0, seg + 1), ring_index(0, seg)]);
    }
    // Side quads between consecutive rings.
    for ring in 0..rings.saturating_sub(1) {
        for seg in 0..segments {
            let a = ring_index(ring, seg);
            let b = ring_index(ring, seg + 1);
            let c = ring_index(ring + 1, seg);
            let d = ring_index(ring + 1, seg + 1);
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    // Apex fan from the last ring.
    for seg in 0..segments {
        indices.extend_from_slice(&[
            apex,
            ring_index(rings - 1, seg),
            ring_index(rings - 1, seg + 1),
        ]);
    }

    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_indices(Indices::U32(indices))
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
}

/// Transparent, unlit tail material. Vertex colours (tint + falloff
/// alpha) drive the final colour; `Blend` makes the falloff visible.
fn tail_material(_kind: TailKind) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::WHITE,
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        fog_enabled: false,
        // Double-sided: a semi-transparent cone reads correctly from
        // inside, outside, and edge-on; winding then does not matter.
        cull_mode: None,
        ..default()
    }
}

/// Cached tail meshes/materials — two of each, built once on first
/// reconcile and never per frame. See [`build_tail_mesh`].
#[derive(Resource)]
pub struct CometTailAssets {
    pub dust_mesh: Handle<Mesh>,
    pub ion_mesh: Handle<Mesh>,
    pub dust_material: Handle<StandardMaterial>,
    pub ion_material: Handle<StandardMaterial>,
}

impl CometTailAssets {
    pub fn mesh_for(&self, kind: TailKind) -> &Handle<Mesh> {
        match kind {
            TailKind::Dust => &self.dust_mesh,
            TailKind::Ion => &self.ion_mesh,
        }
    }

    pub fn material_for(&self, kind: TailKind) -> &Handle<StandardMaterial> {
        match kind {
            TailKind::Dust => &self.dust_material,
            TailKind::Ion => &self.ion_material,
        }
    }
}

fn build_assets(
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    settings: &CometTailSettings,
) -> CometTailAssets {
    CometTailAssets {
        dust_mesh: meshes.add(build_tail_mesh(TailKind::Dust, settings)),
        ion_mesh: meshes.add(build_tail_mesh(TailKind::Ion, settings)),
        dust_material: materials.add(tail_material(TailKind::Dust)),
        ion_material: materials.add(tail_material(TailKind::Ion)),
    }
}

/// Spawns one tail entity per [`TailKind`] for every [`Kind::Comet`]
/// body, and despawns tails whose comet has left the world.
///
/// Runs every Update (cheap when nothing changed); initial transforms
/// are identity/hidden and [`sync_comet_tails`] corrects them in the
/// same frame. Bevy systems take one parameter per resource/query;
/// that is idiomatic.
pub fn reconcile_comet_tails(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut assets: Option<ResMut<CometTailAssets>>,
    settings: Option<Res<CometTailSettings>>,
    tails: Query<(Entity, &CometTail)>,
) {
    let Some(state) = state else { return };
    let settings = settings.as_deref().copied().unwrap_or_default();
    let Some(assets) = assets.as_deref_mut() else {
        commands.insert_resource(build_assets(&mut meshes, &mut materials, &settings));
        return; // spawns happen next frame once the resource exists
    };
    let live: std::collections::HashSet<(BodyId, TailKind)> = state
        .world
        .bodies
        .iter()
        .filter(|b| b.kind == Kind::Comet)
        .flat_map(|b| [TailKind::Dust, TailKind::Ion].map(move |tail| (b.id, tail)))
        .collect();
    let existing: std::collections::HashSet<(BodyId, TailKind)> =
        tails.iter().map(|(_, t)| (t.id, t.tail)).collect();
    for body in &state.world.bodies {
        if body.kind != Kind::Comet {
            continue;
        }
        for tail in [TailKind::Dust, TailKind::Ion] {
            if existing.contains(&(body.id, tail)) {
                continue;
            }
            commands.spawn((
                CometTail { id: body.id, tail },
                Mesh3d(assets.mesh_for(tail).clone()),
                MeshMaterial3d(assets.material_for(tail).clone()),
                // Identity/hidden until sync_comet_tails (ordered
                // after this system) writes the real transform.
                Transform::default(),
                Visibility::Hidden,
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
            ));
        }
    }
    // Despawn tails whose comet has left the world.
    for (entity, tail) in &tails {
        if !live.contains(&(tail.id, tail.tail)) {
            commands.entity(entity).despawn();
        }
    }
}

/// Updates every tail's transform and visibility from current physics.
///
/// Position is the comet's `FrameOrigin::to_local` position; rotation
/// maps the mesh's +Z axis away from the nearest star (computed in
/// f64); scale is `(base_radius, base_radius, length)` from the
/// `1/r²` flux law. Tails are hidden when there is no comet, no star,
/// a degenerate direction, or negligible flux. Rotation is left
/// untouched when the direction is degenerate, mirroring
/// `sync_star_lights`.
pub fn sync_comet_tails(
    state: Option<Res<PhysicsState>>,
    origin: Res<FrameOrigin>,
    settings: Res<CometTailSettings>,
    mut query: Query<(&CometTail, &mut Transform, &mut Visibility)>,
) {
    let Some(state) = state else { return };
    for (tail, mut transform, mut visibility) in &mut query {
        let Some(comet) = state.body(tail.id).filter(|b| b.kind == Kind::Comet) else {
            *visibility = Visibility::Hidden;
            continue;
        };
        let Some(star) = nearest_star(comet.position, &state.world.bodies) else {
            *visibility = Visibility::Hidden;
            continue;
        };
        let distance = comet.position.distance(star.position);
        if !tail_visible(distance, &settings) {
            *visibility = Visibility::Hidden;
            continue;
        }
        let Some(direction) = tail_direction(comet.position, star.position) else {
            *visibility = Visibility::Hidden;
            continue;
        };
        let length = tail_length(distance, tail.tail, &settings);
        let base_radius = tail_base_radius(length, tail.tail);
        transform.translation = origin.to_local(comet.position);
        let dir = Vec3::new(direction.x as f32, direction.y as f32, direction.z as f32)
            .normalize_or_zero();
        if dir != Vec3::ZERO {
            // look_to aims -Z along its argument, so aim -Z at the
            // star to put the mesh's +Z (the tail) away from it.
            let up = if dir.dot(Vec3::Y).abs() > 0.9999 {
                Vec3::X
            } else {
                Vec3::Y
            };
            transform.look_to(-dir, up);
        }
        transform.scale = Vec3::new(base_radius as f32, base_radius as f32, length as f32);
        *visibility = Visibility::Visible;
    }
}

/// Plugin: reconciles tail entities for comet bodies and syncs their
/// transforms every frame.
///
/// Requires a [`PhysicsState`] (inserted by the game layer). The
/// [`FrameOrigin`] and [`CometTailSettings`] resources are initialised
/// here if absent; mesh/material assets are built lazily on first
/// reconcile, following [`super::body_render::BodyRenderPlugin`].
/// **Not registered anywhere yet** — the orchestrator must add
/// `pub mod comet;` and `app.add_plugins(CometTailPlugin)` (see the
/// module docs).
pub struct CometTailPlugin;

impl Plugin for CometTailPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy::asset::AssetPlugin>() {
            app.add_plugins(bevy::asset::AssetPlugin::default());
        }
        // Guarded: `init_asset` *replaces* any existing `Assets<T>`
        // resource (fresh allocator/storage), which orphans indices
        // the AssetServer already reserved and panics on the next
        // insert. DefaultPlugins already inits these; this covers
        // MinimalPlugins.
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        if !app.world().contains_resource::<Assets<StandardMaterial>>() {
            app.init_asset::<StandardMaterial>();
        }
        app.init_resource::<FrameOrigin>()
            .init_resource::<CometTailSettings>()
            .add_systems(Update, reconcile_comet_tails)
            .add_systems(Update, sync_comet_tails.after(reconcile_comet_tails));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{PhysicsWorld, Vec3d as DVec3};

    fn settings() -> CometTailSettings {
        CometTailSettings::default()
    }

    #[test]
    fn star_flux_is_inverse_square_and_clamped() {
        let s = settings();
        assert_eq!(star_flux(s.reference_distance_m, &s), 1.0);
        assert_eq!(star_flux(2.0 * s.reference_distance_m, &s), 0.25);
        assert_eq!(star_flux(0.5 * s.reference_distance_m, &s), 1.0, "clamped");
        assert_eq!(star_flux(0.0, &s), 1.0, "zero distance saturates, no NaN");
        assert!(star_flux(1.0e12, &s) <= 1.0e-6);
        assert_eq!(star_flux(f64::NAN, &s), 0.0);
        assert_eq!(star_flux(f64::INFINITY, &s), 0.0);
    }

    #[test]
    fn tail_length_scales_with_flux() {
        let s = settings();
        assert_eq!(
            tail_length(s.reference_distance_m, TailKind::Dust, &s),
            s.dust_max_length_m
        );
        assert_eq!(
            tail_length(s.reference_distance_m, TailKind::Ion, &s),
            s.ion_max_length_m
        );
        assert!(
            tail_length(s.reference_distance_m, TailKind::Ion, &s)
                > tail_length(s.reference_distance_m, TailKind::Dust, &s),
            "ion tail is longer"
        );
        // 1/r²: doubling the distance quarters the length.
        assert_eq!(
            tail_length(2.0 * s.reference_distance_m, TailKind::Dust, &s),
            s.dust_max_length_m / 4.0
        );
        let near = tail_length(1.5e9, TailKind::Dust, &s);
        let far = tail_length(2.0e9, TailKind::Dust, &s);
        assert!(near > far && far > 0.0);
    }

    #[test]
    fn tail_direction_points_away_from_star() {
        let dir = tail_direction(DVec3::new(1.0, 0.0, 0.0), DVec3::ZERO).unwrap();
        assert_eq!(dir, DVec3::new(1.0, 0.0, 0.0));
        let dir = tail_direction(DVec3::ZERO, DVec3::new(3.0, 0.0, 0.0)).unwrap();
        assert_eq!(dir, DVec3::new(-1.0, 0.0, 0.0));
        let dir = tail_direction(DVec3::new(1.0, 1.0, 0.0), DVec3::ZERO).unwrap();
        assert!((dir.length() - 1.0).abs() < 1e-12);
        assert!(dir.x > 0.0 && dir.y > 0.0);
        assert_eq!(
            tail_direction(DVec3::ZERO, DVec3::ZERO),
            None,
            "coincident comet/star has no direction"
        );
        assert_eq!(
            tail_direction(DVec3::new(f64::NAN, 0.0, 0.0), DVec3::ZERO),
            None
        );
    }

    #[test]
    fn nearest_star_picks_closest_star_only() {
        let mut star_near = Body::new(BodyId(1), "near", Kind::Star, 1.0, 7.0e6);
        star_near.position = DVec3::new(1.0e8, 0.0, 0.0);
        let mut star_far = Body::new(BodyId(2), "far", Kind::Star, 1.0, 7.0e6);
        star_far.position = DVec3::new(0.0, 5.0e8, 0.0);
        let mut planet = Body::new(BodyId(3), "planet", Kind::Planet, 1.0, 1.0e5);
        planet.position = DVec3::new(1.0, 0.0, 0.0); // closer, but not a star
        let bodies = vec![star_far, planet.clone(), star_near];
        assert_eq!(
            nearest_star(DVec3::ZERO, &bodies).map(|b| b.id),
            Some(BodyId(1))
        );
        assert!(
            nearest_star(DVec3::ZERO, &[planet]).is_none(),
            "planets are not stars"
        );
        assert!(nearest_star(DVec3::ZERO, &[]).is_none());
    }

    #[test]
    fn opacity_profile_fades_base_to_apex() {
        for kind in [TailKind::Dust, TailKind::Ion] {
            assert_eq!(opacity_profile(0.0, kind), 1.0);
            assert_eq!(opacity_profile(1.0, kind), 0.0);
            assert_eq!(opacity_profile(2.0, kind), 0.0, "clamped above 1");
            assert_eq!(opacity_profile(-1.0, kind), 1.0, "clamped below 0");
            assert_eq!(opacity_profile(f64::NAN, kind), 0.0);
            assert!(
                opacity_profile(0.25, kind) > opacity_profile(0.75, kind),
                "{kind:?} must fade with t"
            );
        }
        // Ion (exponent 2) falls faster than dust (exponent 1.5).
        assert!(opacity_profile(0.5, TailKind::Ion) < opacity_profile(0.5, TailKind::Dust));
    }

    #[test]
    fn tail_visible_threshold() {
        let s = settings();
        assert!(tail_visible(s.reference_distance_m, &s));
        // Boundary: distance where flux == min_visible_flux.
        let boundary = s.reference_distance_m / s.min_visible_flux.sqrt();
        assert!(tail_visible(boundary, &s));
        assert!(!tail_visible(boundary * 1.01, &s));
        assert!(!tail_visible(f64::INFINITY, &s));
    }

    fn mesh_positions(mesh: &Mesh) -> Vec<Vec3> {
        match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(bevy::mesh::VertexAttributeValues::Float32x3(v)) => {
                v.iter().map(|p| Vec3::from_array(*p)).collect()
            }
            other => panic!("expected Float32x3 positions, got {other:?}"),
        }
    }

    fn mesh_colors(mesh: &Mesh) -> Vec<Vec4> {
        match mesh.attribute(Mesh::ATTRIBUTE_COLOR) {
            Some(bevy::mesh::VertexAttributeValues::Float32x4(v)) => {
                v.iter().map(|c| Vec4::from_array(*c)).collect()
            }
            other => panic!("expected Float32x4 colors, got {other:?}"),
        }
    }

    #[test]
    fn build_tail_mesh_is_unit_cone_with_alpha_falloff() {
        let s = settings();
        for kind in [TailKind::Dust, TailKind::Ion] {
            let mesh = build_tail_mesh(kind, &s);
            let positions = mesh_positions(&mesh);
            let colors = mesh_colors(&mesh);
            let segments = s.radial_segments as usize;
            // Rings + base centre + apex.
            assert_eq!(positions.len(), s.rings as usize * segments + 2);
            assert_eq!(colors.len(), positions.len());
            // Base ring at z = 0 with radius 1, full peak alpha.
            assert_eq!(positions[0].z, 0.0);
            assert!((positions[0].length() - 1.0).abs() < 1e-6);
            assert!((colors[0].w - kind.peak_alpha()).abs() < 1e-6);
            // Last ring is before the apex; apex is the final vertex.
            let last_ring_start = (s.rings as usize - 1) * segments;
            assert!(positions[last_ring_start].z > 0.0 && positions[last_ring_start].z < 1.0);
            let apex = positions.last().unwrap();
            assert_eq!(*apex, Vec3::new(0.0, 0.0, 1.0));
            assert_eq!(colors.last().unwrap().w, 0.0, "apex alpha is 0");
            // Alpha strictly decreases along the rings.
            let mut prev = f32::INFINITY;
            for ring in 0..s.rings as usize {
                let alpha = colors[ring * segments].w;
                assert!(
                    alpha < prev,
                    "{kind:?} ring {ring} alpha {alpha} not decreasing"
                );
                prev = alpha;
            }
            // Index count: base fan + side quads + apex fan.
            let indices = mesh.indices().expect("indexed mesh");
            let count = indices.iter().count();
            assert_eq!(
                count,
                segments * 3 + (s.rings as usize - 1) * segments * 6 + segments * 3
            );
        }
    }

    fn make_app(bodies: Vec<Body>) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(CometTailPlugin);
        let mut world = PhysicsWorld::new();
        for b in bodies {
            world.add(b);
        }
        app.insert_resource(PhysicsState::new(world));
        app
    }

    fn body_at(kind: Kind, radius: f64, position: DVec3) -> Body {
        Body::new(BodyId(0), "test", kind, 1.0e24, radius).with_position(position)
    }

    trait WithPosition {
        fn with_position(self, position: DVec3) -> Self;
    }

    impl WithPosition for Body {
        fn with_position(mut self, position: DVec3) -> Self {
            self.position = position;
            self
        }
    }

    #[test]
    fn headless_sync_points_tail_away_from_star() {
        // Comet 1e9 m from the star: flux = 1, full-length tails.
        let mut app = make_app(vec![
            body_at(Kind::Star, 7.0e6, DVec3::ZERO),
            body_at(Kind::Comet, 1.0e3, DVec3::new(1.0e9, 0.0, 0.0)),
        ]);
        for _ in 0..3 {
            app.update();
        }
        let tails: Vec<(TailKind, Transform, Visibility)> = app
            .world_mut()
            .query::<(&CometTail, &Transform, &Visibility)>()
            .iter(app.world())
            .map(|(tail, transform, visibility)| (tail.tail, *transform, *visibility))
            .collect();
        assert_eq!(tails.len(), 2, "one dust + one ion tail");
        let settings = CometTailSettings::default();
        for (kind, transform, visibility) in tails {
            assert_eq!(visibility, Visibility::Visible);
            assert_eq!(transform.translation, Vec3::new(1.0e9, 0.0, 0.0));
            // +Z (mesh tail axis) maps away from the star: +X here.
            assert!(
                (transform.rotation * Vec3::Z - Vec3::X).length() < 1e-5,
                "{kind:?} tail must point away from the star"
            );
            let expected_length = tail_length(1.0e9, kind, &settings);
            assert!((transform.scale.z - expected_length as f32).abs() < 1.0);
            assert_eq!(transform.scale.x, transform.scale.y);
        }
    }

    #[test]
    fn headless_sync_hides_tail_beyond_flux_threshold() {
        // 1e11 m: flux = 1e-4 < min_visible_flux.
        let mut app = make_app(vec![
            body_at(Kind::Star, 7.0e6, DVec3::ZERO),
            body_at(Kind::Comet, 1.0e3, DVec3::new(1.0e11, 0.0, 0.0)),
        ]);
        for _ in 0..3 {
            app.update();
        }
        let visibilities: Vec<Visibility> = app
            .world_mut()
            .query_filtered::<&Visibility, With<CometTail>>()
            .iter(app.world())
            .copied()
            .collect();
        assert_eq!(visibilities.len(), 2);
        assert!(
            visibilities.iter().all(|v| *v == Visibility::Hidden),
            "distant tails must hide: {visibilities:?}"
        );
    }
}
