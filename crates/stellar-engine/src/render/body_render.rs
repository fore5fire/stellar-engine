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
//! [`BodyVisualAssets`]: one unit icosphere per [`LodTier`] (ico(4)/
//! ico(3)/ico(2)) shared by all round bodies, a dedicated unit
//! octahedron marker for ships, and a small deterministic palette of
//! [`StandardMaterial`]s per [`Kind`]. Nothing is recreated per frame,
//! and no asset is built per body — only per (tier, kind) and
//! (kind, palette index). Tier selection is presentation-only
//! ([`super::lod`], ADR-0008 §3): the first `Camera3d`'s distance picks
//! the tier through a hysteretic [`BodyLodStates`] tracker, and a
//! `Mesh3d` handle is swapped only when the tier actually changes.
//! Ships and stars are forced to T0; round bodies (asteroids included)
//! may degrade to T2 when far. With no camera the fallback tier is T1.
//!
//! Scale: meshes are unit-radius; a body's `Transform.scale` is its
//! collision radius in metres, except the ship, whose visual is scaled
//! by `radius * 0.25` (see [`visual_scale`]) so the chase camera frames
//! it small instead of filling the screen with one flat face. Stars get
//! lit HDR emissive materials (`unlit: false`, `emissive` ~1e5, see
//! [`super::lighting`]'s [`StarLightProfile`]s) so they exceed the
//! bloom threshold and desaturate toward white under ACES tonemapping
//! (an `unlit` star would render black: the unlit branch ignores
//! `emissive`). Planets/moons/dwarfs are shaded `StandardMaterial`s
//! with distinct tints; asteroids and comets are dark, rough rock; the
//! ship is a dimly emissive orange octahedron marker so it stays
//! findable without flooding the frame with bloom.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::physics::{Body, BodyAttitude, BodyId, Kind, PhysicsWorld, Quatd, Vec3d as DVec3};
use crate::render::frame_origin::FrameOrigin;
use crate::render::lighting::{
    LightingPlatformCaps, LightingQuality, StarLightProfile, StarLightProfiles, resolve_preset,
};
use crate::render::lod::{LodTier, LodTracker, tier_from_distance};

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
    /// [`visual_scale`] (full radius, except ships at `radius * 0.25`).
    pub radius_m: f32,
}

/// Cached meshes/materials for all body kinds. Built lazily on first
/// reconcile; afterwards only read.
///
/// Sphere cache design: one shared unit-radius icosphere per
/// [`LodTier`], indexed by [`BodyVisualAssets::tier_index`] (T0 →
/// `sphere_meshes[0]` = ico(4), T1 → ico(3), T2 → ico(2)). All round
/// kinds share the same three meshes; a tier change only swaps the
/// visual's `Mesh3d` handle, never builds an asset. The ship ignores
/// tiers and always uses `ship_mesh`.
#[derive(Resource)]
pub struct BodyVisualAssets {
    /// Unit-radius icospheres per [`LodTier`]: `[T0 ico(4), T1 ico(3), T2 ico(2)]`.
    pub sphere_meshes: [Handle<Mesh>; 3],
    /// Unit octahedron used as the ship marker (scaled by `radius * 0.25`).
    pub ship_mesh: Handle<Mesh>,
    /// Per-kind material palettes in a fixed kind order, indexed by
    /// [`palette_index`]. A `Vec` (not `HashMap`) because `Kind` has no
    /// `Hash` impl; eight entries make the lookup trivial.
    pub materials: Vec<(Kind, Vec<Handle<StandardMaterial>>)>,
    /// Profile-driven star materials, cached by body id when a
    /// [`StarLightProfiles`] resource is present (spec §2.2/§2.7).
    pub star_materials: std::collections::HashMap<BodyId, Handle<StandardMaterial>>,
}

impl BodyVisualAssets {
    /// Index into [`Self::sphere_meshes`] for `tier`.
    pub const fn tier_index(tier: LodTier) -> usize {
        match tier {
            LodTier::T0 => 0,
            LodTier::T1 => 1,
            LodTier::T2 => 2,
        }
    }

    /// Shared unit icosphere for `tier`.
    pub fn sphere_mesh(&self, tier: LodTier) -> &Handle<Mesh> {
        &self.sphere_meshes[Self::tier_index(tier)]
    }

    /// Cached mesh for a body of `kind` at `tier`: the ship octahedron
    /// for ships (tier-independent), the per-tier icosphere otherwise.
    pub fn mesh_for(&self, kind: Kind, tier: LodTier) -> &Handle<Mesh> {
        if kind == Kind::Ship {
            &self.ship_mesh
        } else {
            self.sphere_mesh(tier)
        }
    }

    pub fn palette(&self, kind: Kind) -> Option<&[Handle<StandardMaterial>]> {
        self.materials
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, palette)| palette.as_slice())
    }
}

/// Per-body LOD state, keyed by [`BodyId`] via [`LodTracker`].
///
/// Presentation-only: tiers are recomputed from camera distance every
/// frame and are never serialised or fed back into physics
/// (ADR-0008 §3.1, §3.6). Initialised by [`BodyRenderPlugin`].
#[derive(Resource, Default, Debug)]
pub struct BodyLodStates(pub LodTracker);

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
            // Index 0 = Astraea (hot blue-white), 1 = Vesper (cool
            // amber), per docs/lighting-spec.md §2.2. Emissive is HDR
            // (~1e5) so it exceeds the bloom threshold after EV15
            // exposure. `unlit: false` is mandatory: the unlit branch
            // outputs base_color only and ignores emissive, so an
            // unlit black star renders black.
            let profile = if index == 0 {
                StarLightProfile::astraea()
            } else {
                StarLightProfile::vesper()
            };
            star_material(&profile)
        }
        Kind::Planet => tinted(planet_tints()[index], 0.85),
        Kind::Moon => tinted(moon_tints()[index], 1.0),
        Kind::DwarfPlanet => tinted(dwarf_tints()[index], 0.95),
        Kind::Asteroid => tinted(asteroid_tints()[index], 1.0),
        Kind::Comet => {
            // Icy blue-grey rock, slightly less rough than asteroids.
            StandardMaterial {
                base_color: comet_tints()[index],
                perceptual_roughness: 0.7,
                metallic: 0.0,
                ..default()
            }
        }
        Kind::Ship => StandardMaterial {
            // Orange/amber identity with a deliberately dim emissive:
            // unmistakably a ship and distinct from every planet/moon/
            // dwarf tint (incl. the warm-brown planet tint), but its
            // bloom halo stays local instead of flooding the frame.
            base_color: Color::srgb(1.0, 0.45, 0.05),
            emissive: LinearRgba::rgb(1.5, 0.5, 0.1),
            perceptual_roughness: 0.4,
            metallic: 0.3,
            ..default()
        },
        Kind::Other => tinted(other_tints()[index], 0.9),
    }
}

/// Lit HDR star material for one [`StarLightProfile`] (spec §2.7).
/// `unlit: false` so the PBR lighting path adds `emissive * exposure`;
/// `base_color` black means the disc is pure emissive.
pub fn star_material(profile: &StarLightProfile) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::BLACK,
        emissive: profile.emissive,
        unlit: false,
        metallic: 0.0,
        perceptual_roughness: 1.0,
        fog_enabled: false,
        ..default()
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
/// at `radius * 0.25`: a full-radius (40 m across) flat marker under
/// the chase camera filled the frame, while 0.25x keeps the collision
/// radius honest for physics without dominating the view.
/// Both the initial spawn transform and [`sync_body_transforms`] use
/// this so they can never drift apart.
pub fn visual_scale(kind: Kind, radius: f64) -> f32 {
    let radius = radius.max(1.0) as f32;
    if kind == Kind::Ship {
        radius * 0.25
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
        uvs.extend_from_slice(&[
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(0.5, 1.0),
        ]);
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_indices(Indices::U32((0..24).collect()))
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
}

/// Unit-radius icosphere at `level` subdivisions (T0 = ico(4), T1 =
/// ico(3), T2 = ico(2)). `Sphere::mesh().ico()` returns `Result` in
/// 0.20; fall back to a UV sphere if a subdivision error ever occurred,
/// rather than panicking in a runtime path.
fn build_icosphere(meshes: &mut ResMut<Assets<Mesh>>, level: u32) -> Handle<Mesh> {
    match Sphere::new(1.0).mesh().ico(level) {
        Ok(mesh) => meshes.add(mesh),
        Err(_) => meshes.add(Sphere::new(1.0).mesh().uv(32, 16)),
    }
}

fn build_assets(
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
) -> BodyVisualAssets {
    // Three shared tiers, built once: ico(4) = 2560 faces for close
    // bodies, ico(3) = 1280 mid, ico(2) = 320 far. Every round body
    // shares them; only the handle is swapped on a tier change.
    let sphere_meshes = [
        build_icosphere(meshes, LodTier::T0.ico_level()),
        build_icosphere(meshes, LodTier::T1.ico_level()),
        build_icosphere(meshes, LodTier::T2.ico_level()),
    ];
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
        sphere_meshes,
        ship_mesh,
        materials: map,
        star_materials: std::collections::HashMap::new(),
    }
}

/// Viewport height assumed when converting angular diameter to pixels.
/// Matches the 1080 px reference in `lod.rs` (the `tier_from_distance`
/// ratios are its 60°-vFOV / 1080 px equivalents); no `Window` query is
/// taken, so LOD works headlessly and under `MinimalPlugins`.
const LOD_VIEWPORT_HEIGHT_PX: f32 = 1080.0;

/// Owned snapshot of the first `Camera3d` needed for LOD, extracted once
/// per system run so the camera query is not held while visuals iterate.
#[derive(Clone, Copy)]
enum CameraLodInfo {
    Perspective { translation: Vec3, fov: f32 },
    Orthographic { translation: Vec3 },
}

// `Without<BodyVisual>`: sync_body_transforms also mutably queries
// `Transform` on BodyVisuals, so the camera query must be disjoint.
// The nested Query type is idiomatic Bevy; an alias would hide it.
#[allow(clippy::type_complexity)]
fn first_camera(
    cameras: &Query<(&Transform, &Projection), (With<Camera3d>, Without<BodyVisual>)>,
) -> Option<CameraLodInfo> {
    cameras.iter().next().map(|(transform, projection)| {
        match projection {
            Projection::Perspective(perspective) => CameraLodInfo::Perspective {
                translation: transform.translation,
                fov: perspective.fov,
            },
            // Custom projections have no known vFOV; use the
            // distance-ratio fallback like orthographic cameras.
            Projection::Orthographic(_) | Projection::Custom(_) => CameraLodInfo::Orthographic {
                translation: transform.translation,
            },
        }
    })
}

/// f64 visual radius matching [`visual_scale`]: full collision radius,
/// except ships at `radius * 0.25`.
fn visual_radius_f64(kind: Kind, radius_m: f64) -> f64 {
    let radius = radius_m.max(1.0);
    if kind == Kind::Ship {
        radius * 0.25
    } else {
        radius
    }
}

/// Resolve a body's LOD tier from the camera's f64 distance and record
/// it in `tracker` (hysteresis lives in [`LodTracker`]).
///
/// Ships and stars are forced to T0 (ADR-0008 §3.2 / research §2.2:
/// the ship is the focus; star discs are bloom-critical). With no
/// camera the fallback is T1. Perspective cameras use the angular
/// diameter from the f64 distance (camera local `Transform` promoted
/// through `FrameOrigin` to barycentric, never an f32 distance);
/// orthographic cameras fall back to the distance-ratio rule.
fn observe_lod_tier(
    tracker: &mut LodTracker,
    kind: Kind,
    id: BodyId,
    radius_m: f64,
    body_position: DVec3,
    origin: &FrameOrigin,
    camera: Option<CameraLodInfo>,
) -> LodTier {
    if matches!(kind, Kind::Ship | Kind::Star) {
        tracker.force_tier(id, LodTier::T0);
        return LodTier::T0;
    }
    let Some(camera) = camera else {
        tracker.force_tier(id, LodTier::T1);
        return LodTier::T1;
    };
    let translation = match camera {
        CameraLodInfo::Perspective { translation, .. }
        | CameraLodInfo::Orthographic { translation } => translation,
    };
    let camera_barycentric = origin.origin
        + DVec3::new(
            translation.x as f64,
            translation.y as f64,
            translation.z as f64,
        );
    let distance = (camera_barycentric - body_position).length();
    let radius = visual_radius_f64(kind, radius_m);
    match camera {
        CameraLodInfo::Perspective { fov, .. } => {
            tracker.update_from_distance(id, radius, distance, LOD_VIEWPORT_HEIGHT_PX, fov);
        }
        CameraLodInfo::Orthographic { .. } => {
            tracker.force_tier(id, tier_from_distance(radius, distance));
        }
    }
    tracker.tier(id).unwrap_or(LodTier::T1)
}

/// Spawns/despawns [`BodyVisual`] entities so the set matches `PhysicsState`.
///
/// Runs every Update; cheap when nothing changed (one pass over bodies and
/// one over existing visuals, both small for the intended N).
/// Bevy systems take one parameter per resource/query; that is idiomatic.
#[allow(clippy::too_many_arguments)]
// Bevy system parameters: one per resource/query is idiomatic; the
// nested Query type is clearer inline than behind an alias.
#[allow(clippy::type_complexity)]
pub fn reconcile_body_visuals(
    mut commands: Commands,
    state: Option<Res<PhysicsState>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut assets: Option<ResMut<BodyVisualAssets>>,
    profiles: Option<Res<StarLightProfiles>>,
    quality: Option<Res<LightingQuality>>,
    caps: Option<Res<LightingPlatformCaps>>,
    mut lod: ResMut<BodyLodStates>,
    origin: Res<FrameOrigin>,
    cameras: Query<(&Transform, &Projection), (With<Camera3d>, Without<BodyVisual>)>,
    visuals: Query<(Entity, &BodyVisual)>,
) {
    let Some(state) = state else { return };
    let Some(assets) = assets.as_deref_mut() else {
        commands.insert_resource(build_assets(&mut meshes, &mut materials));
        return; // spawns happen next frame once the resource exists
    };
    let resolved = resolve_preset(
        quality.map_or(LightingQuality::Medium, |q| *q),
        caps.map_or_else(LightingPlatformCaps::native, |c| *c),
    );
    let camera = first_camera(&cameras);
    let existing: std::collections::HashSet<BodyId> = visuals.iter().map(|(_, v)| v.id).collect();
    for body in &state.world.bodies {
        if existing.contains(&body.id) {
            continue;
        }
        // Stars use their authored light profile when one is available
        // (data-driven, not palette-hash); otherwise the hot/cool
        // palette entry for the hash slot.
        let material = if body.kind == Kind::Star {
            if let Some(profiles) = profiles.as_deref() {
                if let Some(cached) = assets.star_materials.get(&body.id) {
                    Some(cached.clone())
                } else {
                    let handle =
                        materials.add(star_material(&profiles.profile_for(body.id, body.radius)));
                    assets.star_materials.insert(body.id, handle.clone());
                    Some(handle)
                }
            } else {
                assets
                    .palette(Kind::Star)
                    .and_then(|p| p.get(palette_index(Kind::Star, body.id)))
                    .cloned()
            }
        } else {
            assets
                .palette(body.kind)
                .and_then(|p| p.get(palette_index(body.kind, body.id)))
                .cloned()
        };
        let Some(material) = material else { continue };
        // Initial tier from the first camera's distance (T1 fallback
        // with no camera); sync_body_transforms refines it per frame.
        let tier = observe_lod_tier(
            &mut lod.0,
            body.kind,
            body.id,
            body.radius,
            body.position,
            &origin,
            camera,
        );
        let mesh = assets.mesh_for(body.kind, tier).clone();
        let radius = body.radius.max(1.0) as f32;
        let mut entity = commands.spawn((
            BodyVisual {
                id: body.id,
                kind: body.kind,
                radius_m: radius,
            },
            Mesh3d(mesh),
            MeshMaterial3d(material),
            // Initial transform is overwritten by sync_body_transforms in
            // the same frame (ordered after this system).
            Transform::from_scale(Vec3::splat(visual_scale(body.kind, body.radius))),
        ));
        // Shadow-caster tags (spec §3.3): stars never cast or receive;
        // asteroids/comets cast only on High, not on Low/Medium.
        if body.kind == Kind::Star {
            entity.insert((bevy::light::NotShadowCaster, bevy::light::NotShadowReceiver));
        } else if matches!(body.kind, Kind::Asteroid | Kind::Comet)
            && resolved.quality != LightingQuality::High
        {
            entity.insert(bevy::light::NotShadowCaster);
        }
    }
    // Despawn visuals whose body has left the world.
    let live: std::collections::HashSet<BodyId> = state.world.bodies.iter().map(|b| b.id).collect();
    for (entity, visual) in &visuals {
        if !live.contains(&visual.id) {
            lod.0.remove(visual.id);
            commands.entity(entity).despawn();
        }
    }
}

/// Writes local-frame transforms for every [`BodyVisual`] from physics.
///
/// Position comes from `FrameOrigin::to_local`; scale is
/// [`visual_scale`] of the body's radius (unit mesh; ships at 0.25x).
/// Rotation is preserved — orientation animation is a game
/// concern. Bodies that vanished keep their last transform until reconcile
/// despawns them.
///
/// LOD: each visual's tier is re-observed from the first camera's
/// f64 distance (T1 with no camera; ships/stars forced T0) through the
/// hysteretic [`BodyLodStates`] tracker. The `Mesh3d` handle is swapped
/// only when the resolved mesh differs from the current one, so a
/// stable tier costs no asset churn — the cached per-tier meshes are
/// never rebuilt here.
#[allow(clippy::type_complexity)]
pub fn sync_body_transforms(
    state: Option<Res<PhysicsState>>,
    origin: Res<FrameOrigin>,
    assets: Option<Res<BodyVisualAssets>>,
    mut lod: ResMut<BodyLodStates>,
    cameras: Query<(&Transform, &Projection), (With<Camera3d>, Without<BodyVisual>)>,
    // `Mesh3d` is optional: entities whose visual is a loaded glTF scene
    // (the player ship) have no `Mesh3d` after `attach_ship_model`
    // removes the procedural marker. Requiring it here would skip those
    // entities entirely and leave their Transform at the spawn value.
    mut query: Query<(&BodyVisual, &mut Transform, Option<&mut Mesh3d>)>,
) {
    let (Some(state), Some(assets)) = (state, assets) else {
        return;
    };
    let camera = first_camera(&cameras);
    for (visual, mut transform, mesh) in &mut query {
        let Some(body) = state.body(visual.id) else {
            continue;
        };
        transform.translation = origin.to_local(body.position);
        transform.scale = Vec3::splat(visual_scale(visual.kind, body.radius));
        // Axial rotation from the physics attitude side-table (identity
        // when the body has no attitude entry). Ship attitude is applied
        // afterwards by the demo's sync_ship_orientation.
        transform.rotation = quat_from_quatd(state.world.attitude_of(visual.id).orientation);
        let tier = observe_lod_tier(
            &mut lod.0,
            visual.kind,
            visual.id,
            body.radius,
            body.position,
            &origin,
            camera,
        );
        if let Some(mut mesh) = mesh {
            let target = assets.mesh_for(visual.kind, tier);
            if mesh.0 != *target {
                mesh.0 = target.clone();
            }
        }
    }
}

/// Converts a physics `Quatd` to Bevy's f32 `Quat` and renormalizes.
/// The f32 cast can leave the quaternion slightly non-unit; Bevy
/// `Transform::rotation` expects a unit quaternion.
pub fn quat_from_quatd(q: Quatd) -> Quat {
    Quat::from_xyzw(q.x as f32, q.y as f32, q.z as f32, q.w as f32).normalize()
}

/// Deterministic spin period (seconds, 4-24 h) for a body, derived from
/// its stable id via a splitmix64-style hash. Pure function of the id, so
/// seeding is reproducible across runs.
pub fn seeded_spin_period_s(id: BodyId) -> f64 {
    let mut h = id.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    // 4 h .. 24 h
    14_400.0 + (h % 72_001) as f64
}

/// Seeds prograde (+Y) axial spin for every Planet and Moon in `world`.
/// Existing orientations are preserved (only the spin rate is set);
/// re-seeding is idempotent. Stars, ships, dwarfs and small bodies are
/// left untouched (dwarf rotation is a later refinement).
pub fn seed_planet_attitudes(world: &mut PhysicsWorld) {
    for body in world.bodies.clone() {
        if !matches!(body.kind, Kind::Planet | Kind::Moon) {
            continue;
        }
        let omega = std::f64::consts::TAU / seeded_spin_period_s(body.id);
        let existing = world.attitude_of(body.id);
        world.set_attitude(
            body.id,
            BodyAttitude {
                orientation: existing.orientation,
                angular_velocity: DVec3::new(0.0, omega, 0.0),
            },
        );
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
            .init_resource::<BodyLodStates>()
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
        assert!(
            max_channel(star.emissive) > 1e5,
            "star must be HDR emissive"
        );
        assert!(!star.unlit, "unlit stars render black (emissive ignored)");
        assert_eq!(star.base_color, Color::BLACK);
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
    fn star_material_is_lit_hdr_emissive() {
        // spec §7.3.6: both profiles lit, black base, emissive > 1e5,
        // hot blue > red, cool red > blue, exposed above bloom 1.5.
        let exposure = bevy::camera::Exposure::SUNLIGHT.exposure();
        let hot = material_for_kind(Kind::Star, 0);
        let cool = material_for_kind(Kind::Star, 1);
        for star in [&hot, &cool] {
            assert!(!star.unlit);
            assert_eq!(star.base_color, Color::BLACK);
            assert!(max_channel(star.emissive) > 1e5);
            assert!(
                max_channel(star.emissive) * exposure > 1.5,
                "star must bloom"
            );
        }
        assert!(
            hot.emissive.blue > hot.emissive.red,
            "hot star must be blue-white"
        );
        assert!(
            cool.emissive.red > cool.emissive.blue,
            "cool star must be warm"
        );
        // Ship emissive is far below the bloom threshold at EV15.
        let ship = material_for_kind(Kind::Ship, 0);
        assert!(
            max_channel(ship.emissive) * exposure < 1.5,
            "ship must not bloom"
        );
    }

    #[test]
    fn visual_scale_ships_are_quarter() {
        assert_eq!(visual_scale(Kind::Ship, 20.0), 5.0);
        assert_eq!(visual_scale(Kind::Planet, 100_000.0), 100_000.0);
        assert_eq!(visual_scale(Kind::Star, 7_000_000.0), 7_000_000.0);
        // Radius floor: degenerate bodies still render at >= 1 m.
        assert_eq!(visual_scale(Kind::Ship, 0.0), 0.25);
    }

    #[test]
    fn headless_ship_sync_uses_quarter_scale() {
        let mut app = make_app(vec![body(Kind::Ship, 20.0)]);
        app.update();
        app.update();
        let scales: Vec<Vec3> = app
            .world_mut()
            .query_filtered::<&Transform, With<BodyVisual>>()
            .iter(app.world())
            .map(|t| t.scale)
            .collect();
        assert_eq!(scales, vec![Vec3::splat(5.0)]);
    }

    #[test]
    fn headless_shadow_caster_tags() {
        // Default (Medium) preset: star is NotShadowCaster (+receiver),
        // asteroid is NotShadowCaster, planet casts (no tag).
        let mut app = make_app(vec![
            body(Kind::Star, 7_000_000.0),
            body(Kind::Planet, 100_000.0),
            body(Kind::Asteroid, 1_000.0),
        ]);
        app.update();
        app.update();
        let mut tags = Vec::new();
        for (visual, caster, receiver) in app
            .world_mut()
            .query_filtered::<(
                &BodyVisual,
                Option<&bevy::light::NotShadowCaster>,
                Option<&bevy::light::NotShadowReceiver>,
            ), With<BodyVisual>>()
            .iter(app.world())
        {
            tags.push((visual.kind, caster.is_some(), receiver.is_some()));
        }
        tags.sort_by_key(|(kind, _, _)| format!("{kind:?}"));
        assert!(tags.contains(&(Kind::Star, true, true)), "tags: {tags:?}");
        assert!(
            tags.contains(&(Kind::Planet, false, false)),
            "tags: {tags:?}"
        );
        assert!(
            tags.contains(&(Kind::Asteroid, true, false)),
            "tags: {tags:?}"
        );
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
        let mut app = make_app(vec![
            body(Kind::Planet, 100_000.0),
            body(Kind::Star, 7_000_000.0),
        ]);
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

    fn body_at(kind: Kind, radius: f64, position: DVec3) -> Body {
        let mut b = Body::new(BodyId(0), "test", kind, 1.0e24, radius);
        b.position = position;
        b
    }

    /// App with a perspective camera (60° vFOV) at `camera_pos` (local).
    fn make_app_with_camera(bodies: Vec<Body>, camera_pos: Vec3) -> App {
        let mut app = make_app(bodies);
        app.world_mut().spawn((
            Camera3d::default(),
            Projection::Perspective(PerspectiveProjection {
                near: 0.1,
                far: 1.0e11,
                fov: std::f32::consts::FRAC_PI_3,
                ..default()
            }),
            Transform::from_translation(camera_pos),
        ));
        app
    }

    fn mesh_id_for(app: &mut App, kind: Kind) -> bevy::asset::AssetId<Mesh> {
        app.world_mut()
            .query_filtered::<(&BodyVisual, &Mesh3d), With<BodyVisual>>()
            .iter(app.world())
            .find(|(visual, _)| visual.kind == kind)
            .map(|(_, mesh)| mesh.0.id())
            .expect("visual for kind")
    }

    #[test]
    fn lod_tier_from_synthetic_camera_distance() {
        // Planet R = 2.4e5 m, 60° / 1080 px: 1.24e6 m ≈ 400 px (T0),
        // 5e6 m ≈ 99 px (T1), 5e7 m ≈ 10 px (T2).
        for (distance, tier) in [
            (1.24e6, LodTier::T0),
            (5.0e6, LodTier::T1),
            (5.0e7, LodTier::T2),
        ] {
            let mut app = make_app_with_camera(
                vec![body_at(Kind::Planet, 2.4e5, DVec3::new(distance, 0.0, 0.0))],
                Vec3::ZERO,
            );
            app.update();
            app.update();
            let expected = app
                .world()
                .resource::<BodyVisualAssets>()
                .sphere_mesh(tier)
                .id();
            assert_eq!(
                mesh_id_for(&mut app, Kind::Planet),
                expected,
                "distance {distance} should select {tier:?}"
            );
            // BodyId(0) in the helper auto-allocates to BodyId(1).
            assert_eq!(
                app.world().resource::<BodyLodStates>().0.tier(BodyId(1)),
                Some(tier)
            );
        }
    }

    #[test]
    fn lod_no_camera_falls_back_to_t1() {
        let mut app = make_app(vec![body_at(
            Kind::Planet,
            2.4e5,
            DVec3::new(1.0e9, 0.0, 0.0),
        )]);
        app.update();
        app.update();
        let expected = app
            .world()
            .resource::<BodyVisualAssets>()
            .sphere_mesh(LodTier::T1)
            .id();
        assert_eq!(mesh_id_for(&mut app, Kind::Planet), expected);
    }

    #[test]
    fn lod_ship_and_star_forced_t0_at_any_distance() {
        // Ship/star far beyond any T0 threshold (9e8 m); an asteroid
        // at the same distance is free to degrade to T2.
        let mut ship = body_at(Kind::Ship, 20.0, DVec3::new(9.0e8, 0.0, 0.0));
        ship.id = BodyId(1);
        let mut star = body_at(Kind::Star, 6.0e6, DVec3::new(0.0, 9.0e8, 0.0));
        star.id = BodyId(2);
        let mut asteroid = body_at(Kind::Asteroid, 1.0e3, DVec3::new(0.0, 0.0, 9.0e8));
        asteroid.id = BodyId(3);
        let mut app = make_app_with_camera(vec![ship, star, asteroid], Vec3::ZERO);
        app.update();
        app.update();
        let (ship_mesh, star_mesh, asteroid_mesh) = {
            let assets = app.world().resource::<BodyVisualAssets>();
            (
                assets.ship_mesh.id(),
                assets.sphere_mesh(LodTier::T0).id(),
                assets.sphere_mesh(LodTier::T2).id(),
            )
        };
        assert_eq!(
            mesh_id_for(&mut app, Kind::Ship),
            ship_mesh,
            "ship must use its octahedron marker"
        );
        assert_eq!(
            mesh_id_for(&mut app, Kind::Star),
            star_mesh,
            "star must stay on ico(4)"
        );
        assert_eq!(
            mesh_id_for(&mut app, Kind::Asteroid),
            asteroid_mesh,
            "asteroid may degrade to ico(2)"
        );
        let lod = &app.world().resource::<BodyLodStates>().0;
        assert_eq!(lod.tier(BodyId(1)), Some(LodTier::T0));
        assert_eq!(lod.tier(BodyId(2)), Some(LodTier::T0));
        assert_eq!(lod.tier(BodyId(3)), Some(LodTier::T2));
    }

    #[test]
    fn lod_forced_tiers_tracked_per_body_id() {
        // Distinct ids: ship/star forced T0, planet by distance.
        let mut ship = body_at(Kind::Ship, 20.0, DVec3::new(9.0e8, 0.0, 0.0));
        ship.id = BodyId(1);
        let mut star = body_at(Kind::Star, 6.0e6, DVec3::new(0.0, 9.0e8, 0.0));
        star.id = BodyId(2);
        let mut planet = body_at(Kind::Planet, 2.4e5, DVec3::new(5.0e6, 0.0, 0.0));
        planet.id = BodyId(3);
        let mut app = make_app_with_camera(vec![ship, star, planet], Vec3::ZERO);
        app.update();
        app.update();
        let lod = &app.world().resource::<BodyLodStates>().0;
        assert_eq!(lod.tier(BodyId(1)), Some(LodTier::T0));
        assert_eq!(lod.tier(BodyId(2)), Some(LodTier::T0));
        assert_eq!(lod.tier(BodyId(3)), Some(LodTier::T1));
    }

    #[test]
    fn lod_no_mesh_rebuild_when_tier_unchanged() {
        let mut app = make_app_with_camera(
            vec![body_at(Kind::Planet, 2.4e5, DVec3::new(5.0e6, 0.0, 0.0))],
            Vec3::ZERO,
        );
        app.update();
        app.update();
        // Cache built once: 3 sphere tiers + 1 ship octahedron.
        let added = app.world().resource::<Assets<Mesh>>().len();
        assert_eq!(added, 4, "exactly the cached meshes should exist");
        let before = mesh_id_for(&mut app, Kind::Planet);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(mesh_id_for(&mut app, Kind::Planet), before);
        assert_eq!(
            app.world().resource::<Assets<Mesh>>().len(),
            4,
            "stable tier must not add mesh assets"
        );
        // Tier change swaps the handle but still builds nothing new.
        let camera_entity = app
            .world_mut()
            .query_filtered::<Entity, With<Camera3d>>()
            .iter(app.world())
            .next()
            .expect("camera entity");
        app.world_mut()
            .get_mut::<Transform>(camera_entity)
            .expect("camera transform")
            .translation = Vec3::new(5.0e7, 0.0, 0.0);
        app.update();
        let expected = app
            .world()
            .resource::<BodyVisualAssets>()
            .sphere_mesh(LodTier::T2)
            .id();
        assert_eq!(
            mesh_id_for(&mut app, Kind::Planet),
            expected,
            "far camera should downgrade to ico(2)"
        );
        assert_eq!(
            app.world().resource::<Assets<Mesh>>().len(),
            4,
            "tier change must reuse the cached T2 mesh"
        );
    }

    #[test]
    fn visual_radius_f64_ship_is_quarter() {
        assert_eq!(visual_radius_f64(Kind::Ship, 20.0), 5.0);
        assert_eq!(visual_radius_f64(Kind::Planet, 2.4e5), 2.4e5);
        assert_eq!(visual_radius_f64(Kind::Star, 0.0), 1.0);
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

    fn make_app_with_attitude(body: Body, attitude: BodyAttitude) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(BodyRenderPlugin);
        let mut world = PhysicsWorld::new();
        let id = world.add(body);
        world.set_attitude(id, attitude);
        app.insert_resource(PhysicsState::new(world));
        app
    }

    fn only_rotation(app: &mut App) -> Quat {
        app.world_mut()
            .query_filtered::<&Transform, With<BodyVisual>>()
            .iter(app.world())
            .next()
            .expect("one body visual")
            .rotation
    }

    #[test]
    fn quat_from_quatd_converts_componentwise() {
        let q = Quatd::from_xyzw(0.5, -0.5, 0.25, 0.75);
        assert_eq!(
            quat_from_quatd(q),
            Quat::from_xyzw(0.5, -0.5, 0.25, 0.75).normalize()
        );
        assert_eq!(quat_from_quatd(Quatd::IDENTITY), Quat::IDENTITY);
        // Even a non-unit input becomes a unit quaternion.
        assert!((quat_from_quatd(q).length() - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn sync_body_transforms_applies_attitude_rotation() {
        let mut app = make_app_with_attitude(
            body(Kind::Planet, 100_000.0),
            BodyAttitude {
                orientation: Quatd::from_axis_angle(DVec3::Y, std::f64::consts::FRAC_PI_2),
                angular_velocity: DVec3::new(0.0, 1.0, 0.0),
            },
        );
        app.update();
        app.update();
        let rotation = only_rotation(&mut app);
        // 90° about +Y sends the prime meridian (+Z) to +X.
        assert!(
            (rotation * Vec3::Z - Vec3::X).length() < 1e-5,
            "rotation must come from the attitude: {rotation:?}"
        );
        assert_ne!(rotation, Quat::IDENTITY);
    }

    #[test]
    fn sync_body_transforms_identity_rotation_when_no_attitude() {
        let mut app = make_app(vec![body(Kind::Planet, 100_000.0)]);
        app.update();
        app.update();
        assert_eq!(only_rotation(&mut app), Quat::IDENTITY);
    }

    fn seeded_world() -> PhysicsWorld {
        let mut world = PhysicsWorld::new();
        for (id, kind) in [
            (1, Kind::Planet),
            (2, Kind::Moon),
            (3, Kind::Star),
            (4, Kind::Ship),
            (5, Kind::DwarfPlanet),
        ] {
            world.add(Body::new(BodyId(id), "test", kind, 1.0e24, 1.0e5));
        }
        world
    }

    fn assert_seeded_omega_in_range(attitude: &BodyAttitude) {
        assert_eq!(attitude.angular_velocity.x, 0.0);
        assert_eq!(attitude.angular_velocity.z, 0.0);
        assert!(
            attitude.angular_velocity.y > 0.0,
            "spin must be prograde (+Y)"
        );
        let period = std::f64::consts::TAU / attitude.angular_velocity.y;
        assert!(
            (4.0 * 3600.0..=24.0 * 3600.0).contains(&period),
            "period {period}s outside 4-24 h"
        );
    }

    #[test]
    fn seed_planet_attitudes_deterministic_and_in_range() {
        let mut first = seeded_world();
        seed_planet_attitudes(&mut first);
        let mut second = seeded_world();
        seed_planet_attitudes(&mut second);
        assert_eq!(
            first.attitudes, second.attitudes,
            "seeding must be deterministic"
        );
        assert_eq!(first.attitudes.len(), 2, "only Planet and Moon are seeded");
        for id in [BodyId(1), BodyId(2)] {
            let attitude = first.attitude_of(id);
            assert_eq!(attitude.orientation, Quatd::IDENTITY);
            assert_seeded_omega_in_range(attitude);
        }
        for id in [BodyId(3), BodyId(4), BodyId(5)] {
            assert!(
                !first.attitudes.contains_key(&id),
                "{id:?} must not be seeded"
            );
        }
        // Re-seeding the same world changes nothing.
        seed_planet_attitudes(&mut first);
        assert_eq!(first.attitudes, second.attitudes);
    }

    #[test]
    fn seed_planet_attitudes_preserves_existing_orientation() {
        let mut world = seeded_world();
        let orientation = Quatd::from_axis_angle(DVec3::Y, 1.3);
        world.set_attitude(
            BodyId(1),
            BodyAttitude {
                orientation,
                angular_velocity: DVec3::ZERO,
            },
        );
        seed_planet_attitudes(&mut world);
        let attitude = world.attitude_of(BodyId(1));
        assert_eq!(attitude.orientation, orientation);
        assert_seeded_omega_in_range(attitude);
    }

    #[test]
    fn seed_planet_attitudes_covers_many_ids_in_range() {
        let mut world = PhysicsWorld::new();
        for id in 1..=64u64 {
            world.add(Body::new(BodyId(id), "test", Kind::Planet, 1.0e24, 1.0e5));
        }
        seed_planet_attitudes(&mut world);
        assert_eq!(world.attitudes.len(), 64);
        for id in 1..=64u64 {
            assert_seeded_omega_in_range(world.attitude_of(BodyId(id)));
            let round_tripped =
                std::f64::consts::TAU / world.attitude_of(BodyId(id)).angular_velocity.y;
            assert!(
                (round_tripped - seeded_spin_period_s(BodyId(id))).abs() < 1.0e-6,
                "period round-trip drifted for id {id}: {round_tripped} vs {}",
                seeded_spin_period_s(BodyId(id))
            );
        }
    }
}
