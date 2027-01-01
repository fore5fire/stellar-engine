//! Mapping physics bodies to rendered entities.
//!
//! [`BodyRenderPlugin`] reads a [`PhysicsState`] (a resource wrapping the
//! Bevy-free [`PhysicsWorld`]) and keeps one visual entity per body:
//!
//! * [`reconcile_body_visuals`] (Update) spawns a [`BodyVisual`] entity
//!   for every body that does not have one yet and despawns visuals for
//!   bodies that left the world. Spawning is therefore automatic whether
//!   bodies are added at startup or mid-flight.
//! * [`sync_body_transforms`] (Update, after reconcile) writes each
//!   visual's `Transform` from the body's f64 barycentric position via
//!   [`FrameOrigin::to_local`], so transforms are always local-frame
//!   offsets and survive frame-origin re-centring.
//!
//! Meshes and materials are built **once** and cached in
//! [`BodyVisualAssets`]: a single unit sphere (icosphere) shared by all
//! round bodies, a dedicated unit octahedron marker for ships, and a
//! small deterministic palette of [`StandardMaterial`]s per [`Kind`].
//! Nothing is recreated per frame, and no asset is built per body — only
//! per (kind, palette index).
//!
//! Scale: meshes are unit-radius; a body's `Transform.scale` is its
//! collision radius in metres, except the ship, whose visual is scaled
//! by `radius * 0.6` (see [`visual_scale`]) so the chase camera frames
//! it instead of filling the screen with one flat face. Stars get HDR emissive materials
//! (`emissive` values well above 1.0) so they exceed the bloom threshold
//! and desaturate to white under ACES tonemapping (see
//! [`super::lighting`]). Planets/moons/dwarfs are shaded `StandardMaterial`s
//! with distinct tints; asteroids and comets are dark, rough rock; the
//! ship is a bright emissive marker so it stays findable in the dark.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::physics::{Body, BodyId, Kind, PhysicsWorld};
use crate::render::frame_origin::FrameOrigin;

/// Resource wrapping the Bevy-free physics kernel for render systems.
///
/// The game layer owns stepping: insert a `PhysicsState`, advance
/// `state.world` with `PhysicsWorld::step` (or any custom driver), and the
/// render systems below follow automatically. Rendering never writes back
/// into the world.
#[derive(Resource)]
pub struct PhysicsState {
    pub world: PhysicsWorld,
}

impl PhysicsState {
    pub fn new(world: PhysicsWorld) -> Self {
        Self { world }
    }

    pub fn body(&self, id: BodyId) -> Option<&Body> {
        self.world.get(id)
    }
}

/// Marks a rendered entity as the visual for one physics body.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct BodyVisual {
    pub id: BodyId,
    pub kind: Kind,
    /// Collision radius in metres; the visual is a unit mesh scaled by
    /// [`visual_scale`] (full radius, except ships at `radius * 0.6`).
    pub radius_m: f32,
}

/// Cached meshes/materials for all body kinds. Built lazily on first
/// reconcile; afterwards only read.
#[derive(Resource)]
pub struct BodyVisualAssets {
    /// Unit-radius icosphere shared by every round body.
    pub sphere_mesh: Handle<Mesh>,
    /// Unit octahedron used as the ship marker (scaled by `radius * 0.6`).
    pub ship_mesh: Handle<Mesh>,
    /// Per-kind material palettes in a fixed kind order, indexed by
    /// [`palette_index`]. A `Vec` (not `HashMap`) because `Kind` has no
    /// `Hash` impl; eight entries make the lookup trivial.
    pub materials: Vec<(Kind, Vec<Handle<StandardMaterial>>)>,
}

impl BodyVisualAssets {
    pub fn palette(&self, kind: Kind) -> Option<&[Handle<StandardMaterial>]> {
        self.materials
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, palette)| palette.as_slice())
    }
}

/// Deterministic palette slot for a body of `kind`, from its stable id.
/// Pure function so tint assignment is stable across runs and testable.
pub fn palette_index(kind: Kind, id: BodyId) -> usize {
    // SplitMix64-style hash of the id; stars get only two slots so the
    // binary (unequal) pair reads as hot/cool rather than random.
    let mut h = id.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    let count = palette_len(kind);
    (h % count as u64) as usize
}

pub fn palette_len(kind: Kind) -> usize {
    match kind {
        Kind::Star => 2,
        Kind::Planet | Kind::Moon | Kind::DwarfPlanet => 6,
        Kind::Asteroid | Kind::Comet | Kind::Other => 4,
        Kind::Ship => 1,
    }
}

/// Pure `StandardMaterial` for a body of `kind` in palette slot `index`.
///
/// Split out from asset creation so the visual mapping is unit-testable
/// headlessly. Star materials are HDR emissive; rocky bodies are dark and
/// rough; ships are bright emissive markers.
pub fn material_for_kind(kind: Kind, index: usize) -> StandardMaterial {
    let index = index % palette_len(kind);
    match kind {
        Kind::Star => {
            // Hot blue-white vs warm amber. Emissive >> 1 nits drives bloom.
            let (r, g, b) = if index == 0 {
                (8.0, 9.0, 14.0)
            } else {
                (14.0, 7.0, 2.0)
            };
            StandardMaterial {
                base_color: Color::BLACK,
                emissive: LinearRgba::rgb(r, g, b),
                unlit: true,
                fog_enabled: false,
                ..default()
            }
        }
        Kind::Planet => tinted(planet_tints()[index], 0.85),
        Kind::Moon => tinted(moon_tints()[index], 1.0),
        Kind::DwarfPlanet => tinted(dwarf_tints()[index], 0.95),
        Kind::Asteroid => tinted(asteroid_tints()[index], 1.0),
        Kind::Comet => {
            // Icy blue-grey rock, slightly less rough than asteroids.
            StandardMaterial {
                base_color: comet_tints()[index].into(),
                perceptual_roughness: 0.7,
                metallic: 0.0,
                ..default()
            }
        }
        Kind::Ship => StandardMaterial {
            // Bright orange/amber HDR emissive: unmistakably a ship and
            // distinct from every planet/moon/dwarf tint (incl. the
            // warm-brown planet tint) and from the beige this used to be.
            base_color: Color::srgb(1.0, 0.45, 0.05),
            emissive: LinearRgba::rgb(4.0, 1.2, 0.15),
            perceptual_roughness: 0.4,
            metallic: 0.3,
            ..default()
        },
        Kind::Other => tinted(other_tints()[index], 0.9),
    }
}

#[cfg(test)]
fn max_channel(c: LinearRgba) -> f32 {
    c.red.max(c.green).max(c.blue)
}

fn tinted(color: Color, roughness: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        perceptual_roughness: roughness,
        metallic: 0.0,
        ..default()
    }
}

fn planet_tints() -> [Color; 6] {
    [
        Color::srgb(0.55, 0.35, 0.20),
        Color::srgb(0.20, 0.40, 0.75),
        Color::srgb(0.75, 0.65, 0.45),
        Color::srgb(0.45, 0.65, 0.35),
        Color::srgb(0.80, 0.35, 0.30),
        Color::srgb(0.65, 0.55, 0.80),
    ]
}

fn moon_tints() -> [Color; 6] {
    [
        Color::srgb(0.62, 0.62, 0.64),
        Color::srgb(0.55, 0.52, 0.50),
        Color::srgb(0.70, 0.68, 0.60),
        Color::srgb(0.45, 0.47, 0.55),
        Color::srgb(0.58, 0.55, 0.45),
        Color::srgb(0.66, 0.66, 0.66),
    ]
}

fn dwarf_tints() -> [Color; 6] {
    [
        Color::srgb(0.70, 0.60, 0.45),
        Color::srgb(0.55, 0.48, 0.40),
        Color::srgb(0.65, 0.55, 0.50),
        Color::srgb(0.45, 0.50, 0.55),
        Color::srgb(0.72, 0.66, 0.52),
        Color::srgb(0.50, 0.45, 0.42),
    ]
}

fn asteroid_tints() -> [Color; 4] {
    [
        Color::srgb(0.30, 0.28, 0.26),
        Color::srgb(0.38, 0.34, 0.30),
        Color::srgb(0.26, 0.24, 0.24),
        Color::srgb(0.34, 0.32, 0.34),
    ]
}

fn comet_tints() -> [Color; 4] {
    [
        Color::srgb(0.55, 0.65, 0.75),
        Color::srgb(0.50, 0.60, 0.70),
        Color::srgb(0.60, 0.68, 0.72),
        Color::srgb(0.45, 0.55, 0.65),
    ]
}

fn other_tints() -> [Color; 4] {
    [
        Color::srgb(0.50, 0.50, 0.50),
        Color::srgb(0.40, 0.45, 0.50),
        Color::srgb(0.55, 0.45, 0.40),
        Color::srgb(0.45, 0.50, 0.45),
    ]
}

/// Visual scale (in metres) for a body of `kind` with collision `radius`.
///
/// Round bodies render at their full collision radius. The ship renders
/// at `radius * 0.6`: a full-radius (40 m across) flat marker under a
/// 40 m-behind chase camera filled the frame, while 0.6x keeps the
/// collision radius honest for physics without dominating the view.
/// Both the initial spawn transform and [`sync_body_transforms`] use
/// this so they can never drift apart.
pub fn visual_scale(kind: Kind, radius: f64) -> f32 {
    let radius = radius.max(1.0) as f32;
    if kind == Kind::Ship {
        radius * 0.6
    } else {
        radius
    }
}

/// Unit octahedron (vertices at ±X, ±Y, ±Z) with flat-shaded faces.
///
/// Bevy 0.20 has no octahedron primitive, so build it directly: each of
/// the 8 triangular faces gets its own vertices/normals. Face winding is
/// corrected against the face centroid so every normal points outward
/// regardless of the hand-written triangle order.
fn build_octahedron_mesh() -> Mesh {
    let px = Vec3::new(1.0, 0.0, 0.0);
    let nx = Vec3::new(-1.0, 0.0, 0.0);
    let py = Vec3::new(0.0, 1.0, 0.0);
    let ny = Vec3::new(0.0, -1.0, 0.0);
    let pz = Vec3::new(0.0, 0.0, 1.0);
    let nz = Vec3::new(0.0, 0.0, -1.0);
    let faces: [[Vec3; 3]; 8] = [
        [px, py, pz],
        [pz, py, nx],
        [nx, py, nz],
        [nz, py, px],
        [px, ny, nz],
        [nz, ny, nx],
        [nx, ny, pz],
        [pz, ny, px],
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    for mut face in faces {
        let normal = (face[1] - face[0]).cross(face[2] - face[0]).normalize();
        if normal.dot((face[0] + face[1] + face[2]) / 3.0) < 0.0 {
            face.swap(1, 2);
        }
        let normal = (face[1] - face[0]).cross(face[2] - face[0]).normalize();
        positions.extend_from_slice(&face);
        normals.extend_from_slice(&[normal; 3]);
        uvs.extend_from_slice(&[Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(0.5, 1.0)]);
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_indices(Indices::U32((0..24).collect()))
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
}

fn build_assets(
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
) -> BodyVisualAssets {
    // Ico(4): 2560 faces — plenty for spheres viewed from distance, cheap
    // to share. `Sphere::mesh().ico()` returns Result in 0.20; fall back
    // to a UV sphere if a subdivision error ever occurred, rather than
    // panicking in a runtime path.
    let sphere_mesh = match Sphere::new(1.0).mesh().ico(4) {
        Ok(mesh) => meshes.add(mesh),
        Err(_) => meshes.add(Sphere::new(1.0).mesh().uv(32, 16)),
    };
    let ship_mesh = meshes.add(build_octahedron_mesh());
    let mut map = Vec::new();
    for kind in [
        Kind::Star,
        Kind::Planet,
        Kind::Moon,
        Kind::DwarfPlanet,
        Kind::Asteroid,
        Kind::Comet,
        Kind::Ship,
        Kind::Other,
    ] {
        let handles: Vec<_> = (0..palette_len(kind))
            .map(|i| materials.add(material_for_kind(kind, i)))
            .collect();
        map.push((kind, handles));
    }
    BodyVisualAssets {
        sphere_mesh,
        ship_mesh,
        materials: map,
    }
}

/// Spawns/despawns [`BodyVisual`] entities so the set matches `PhysicsState`.
///
/// Runs every Update; cheap when nothing changed (one pass over bodies and
/// one over existing visuals, both small for the intended N).
pub fn reconcile_body_visuals(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Option<Res<BodyVisualAssets>>,
    visuals: Query<(Entity, &BodyVisual)>,
) {
    let Some(state) = state else { return };
    let assets = match assets {
        Some(a) => a,
        None => {
            commands.insert_resource(build_assets(&mut meshes, &mut materials));
            return; // spawns happen next frame once the resource exists
        }
    };
    let existing: std::collections::HashSet<BodyId> =
        visuals.iter().map(|(_, v)| v.id).collect();
    for body in &state.world.bodies {
        if existing.contains(&body.id) {
            continue;
        }
        let Some(palette) = assets.palette(body.kind) else {
            continue;
        };
        let Some(material) = palette.get(palette_index(body.kind, body.id)) else {
            continue;
        };
        let mesh = if body.kind == Kind::Ship {
            assets.ship_mesh.clone()
        } else {
            assets.sphere_mesh.clone()
        };
        let radius = body.radius.max(1.0) as f32;
        commands.spawn((
            BodyVisual {
                id: body.id,
                kind: body.kind,
                radius_m: radius,
            },
            Mesh3d(mesh),
            MeshMaterial3d(material.clone()),
            // Initial transform is overwritten by sync_body_transforms in
            // the same frame (ordered after this system).
            Transform::from_scale(Vec3::splat(visual_scale(body.kind, body.radius))),
        ));
    }
    // Despawn visuals whose body has left the world.
    let live: std::collections::HashSet<BodyId> =
        state.world.bodies.iter().map(|b| b.id).collect();
    for (entity, visual) in &visuals {
        if !live.contains(&visual.id) {
            commands.entity(entity).despawn();
        }
    }
}

/// Writes local-frame transforms for every [`BodyVisual`] from physics.
///
/// Position comes from `FrameOrigin::to_local`; scale is
/// [`visual_scale`] of the body's radius (unit mesh; ships at 0.6x).
/// Rotation is preserved — orientation animation is a game
/// concern. Bodies that vanished keep their last transform until reconcile
/// despawns them.
pub fn sync_body_transforms(
    state: Option<Res<PhysicsState>>,
    origin: Res<FrameOrigin>,
    mut query: Query<(&BodyVisual, &mut Transform)>,
) {
    let Some(state) = state else { return };
    for (visual, mut transform) in &mut query {
        let Some(body) = state.body(visual.id) else {
            continue;
        };
        transform.translation = origin.to_local(body.position);
        transform.scale = Vec3::splat(visual_scale(visual.kind, body.radius));
    }
}

/// Plugin: registers body-visual reconciliation and per-frame transform sync.
///
/// Requires a [`FrameOrigin`] resource (inserted here if absent) and
/// `Assets<Mesh>` / `Assets<StandardMaterial>` (provided by `DefaultPlugins`
/// or, in headless tests, by the `AssetPlugin` this plugin adds if missing).
pub struct BodyRenderPlugin;

impl Plugin for BodyRenderPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy::asset::AssetPlugin>() {
            app.add_plugins(bevy::asset::AssetPlugin::default());
        }
        // `init_asset` (not just AssetPlugin) is what creates the
        // `Assets<T>` resources; MeshPlugin/PbrPlugin do this in a
        // full app, so register them here for headless/minimal use.
        // Guarded: `init_asset` *replaces* any existing `Assets<T>`
        // resource (fresh allocator/storage), which orphans indices the
        // AssetServer already reserved and panics on the next insert.
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        if !app.world().contains_resource::<Assets<StandardMaterial>>() {
            app.init_asset::<StandardMaterial>();
        }
        app.init_resource::<FrameOrigin>()
            .add_systems(Update, reconcile_body_visuals)
            .add_systems(Update, sync_body_transforms.after(reconcile_body_visuals));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::Vec3d as DVec3;

    fn make_app(bodies: Vec<Body>) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(BodyRenderPlugin);
        let mut world = PhysicsWorld::new();
        for b in bodies {
            world.add(b);
        }
        app.insert_resource(PhysicsState::new(world));
        app
    }

    fn body(kind: Kind, radius: f64) -> Body {
        let mut b = Body::new(BodyId(0), "test", kind, 1.0e24, radius);
        b.position = DVec3::new(1.0e9, 2.0e8, -3.0e8);
        b
    }

    #[test]
    fn materials_distinct_per_kind() {
        let star = material_for_kind(Kind::Star, 0);
        assert!(max_channel(star.emissive) > 1.0, "star must be HDR emissive");
        assert!(star.unlit);
        let planet = material_for_kind(Kind::Planet, 0);
        let moon = material_for_kind(Kind::Moon, 0);
        assert_ne!(planet.base_color, moon.base_color);
        assert!(max_channel(planet.emissive) <= 1.0);
        let rock = material_for_kind(Kind::Asteroid, 0);
        assert!(rock.perceptual_roughness >= 0.95);
        let ship = material_for_kind(Kind::Ship, 0);
        assert!(max_channel(ship.emissive) > 1.0, "ship marker must glow");
        // Orange/amber, not beige: red dominates, then green, then blue.
        assert!(
            ship.emissive.red > ship.emissive.green && ship.emissive.green > ship.emissive.blue,
            "ship emissive must be orange/amber: {:?}",
            ship.emissive
        );
        assert!(
            ship.base_color.to_linear().red > ship.base_color.to_linear().green
                && ship.base_color.to_linear().green > ship.base_color.to_linear().blue,
            "ship base colour must be orange/amber"
        );
    }

    #[test]
    fn visual_scale_ships_are_sixty_percent() {
        assert_eq!(visual_scale(Kind::Ship, 20.0), 12.0);
        assert_eq!(visual_scale(Kind::Planet, 100_000.0), 100_000.0);
        assert_eq!(visual_scale(Kind::Star, 7_000_000.0), 7_000_000.0);
        // Radius floor: degenerate bodies still render at >= 1 m.
        assert_eq!(visual_scale(Kind::Ship, 0.0), 0.6);
    }

    #[test]
    fn headless_ship_sync_uses_sixty_percent_scale() {
        let mut app = make_app(vec![body(Kind::Ship, 20.0)]);
        app.update();
        app.update();
        let scales: Vec<Vec3> = app
            .world_mut()
            .query_filtered::<&Transform, With<BodyVisual>>()
            .iter(app.world())
            .map(|t| t.scale)
            .collect();
        assert_eq!(scales, vec![Vec3::splat(12.0)]);
    }

    #[test]
    fn palette_index_in_range_and_deterministic() {
        for kind in [
            Kind::Star,
            Kind::Planet,
            Kind::Moon,
            Kind::DwarfPlanet,
            Kind::Asteroid,
            Kind::Comet,
            Kind::Ship,
            Kind::Other,
        ] {
            for id in [1u64, 2, 42, 1_000_003] {
                let i = palette_index(kind, BodyId(id));
                assert!(i < palette_len(kind), "{kind:?} {id} -> {i}");
                assert_eq!(i, palette_index(kind, BodyId(id)));
            }
        }
    }

    #[test]
    fn headless_reconcile_and_sync() {
        let mut app = make_app(vec![body(Kind::Planet, 100_000.0), body(Kind::Star, 7_000_000.0)]);
        app.update();
        app.update(); // second pass: assets built on first, spawns land after
        let mut count = 0;
        let mut positions = Vec::new();
        for (visual, transform) in app
            .world_mut()
            .query::<(&BodyVisual, &Transform)>()
            .iter(app.world())
        {
            count += 1;
            positions.push((visual.kind, transform.translation, transform.scale));
        }
        assert_eq!(count, 2);
        // Origin is the barycentre (default), so local == f32 barycentric;
        // check the conversion used the frame origin and the scale.
        for (kind, translation, scale) in positions {
            assert_eq!(translation, Vec3::new(1.0e9, 2.0e8, -3.0e8));
            let expected = match kind {
                Kind::Planet => 100_000.0,
                Kind::Star => 7_000_000.0,
                _ => unreachable!(),
            };
            assert_eq!(scale, Vec3::splat(expected));
        }
    }

    #[test]
    fn headless_recenter_moves_transforms() {
        let mut app = make_app(vec![body(Kind::Planet, 1_000.0)]);
        app.update();
        app.update();
        // Focus the frame origin on the body: local transform must be zero.
        app.world_mut()
            .resource_mut::<FrameOrigin>()
            .recenter_around(DVec3::new(1.0e9, 2.0e8, -3.0e8));
        app.update();
        let transforms: Vec<Vec3> = app
            .world_mut()
            .query::<&Transform>()
            .iter(app.world())
            .map(|t| t.translation)
            .collect();
        assert_eq!(transforms, vec![Vec3::ZERO]);
    }
}
