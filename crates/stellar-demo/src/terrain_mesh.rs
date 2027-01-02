//! Pure CPU chunk-mesh generation for the baked terrain [`Heightfield`].
//!
//! This module deliberately has no Bevy dependency. It emits position, normal,
//! metre-UV, and RGBA vertices plus `u32` triangle-list indices. The heightfield
//! remains the only height authority: no noise, erosion, RNG, or live terrain
//! evaluation happens here.
//!
//! Chunks are 128 m square. [`Lod`] selects the 2/4/8/16/32 m sampling step;
//! L0 has no skirts, while L1–L4 have vertical skirts on all four edges. A
//! skirt duplicates its edge vertices, changes only the patch-local up
//! coordinate, and copies the edge normal, UV, and final biome colour. The
//! renderer must use double-sided culling for these strips.
//!
//! [`MeshMapping::TangentPlane`] is the current `terrain.rs` patch-local
//! `(x, y, h)` convention. [`MeshMapping::Gnomonic`] applies ADR-0015's curved
//! patch mapping and returns fixed patch-local coordinates; body rendering
//! should use the same basis as the surface probe and frame.
//!
//! The biome hook is called once for each surface vertex. It receives the
//! grid-sampled position, height, and slope and returns the final albedo tint
//! (including any content-specific slope darkening). Skirt vertices reuse that
//! colour rather than running a second classification.
//!
//! `terrain_mesh` is intentionally not registered in `main.rs` yet. Adding
//! `mod terrain_mesh;` beside `mod terrain;` is the remaining wiring step.

use glam::{DVec3, Vec2, Vec3, Vec4};

use crate::terrain::{Heightfield, height_at, surface_normal};

/// Chunk extent in patch-plane metres (ADR-0015 D3).
pub const CHUNK_SIZE_M: f64 = 128.0;
/// Sampling steps for L0 through L4, in metres.
pub const LOD_STEPS_M: [f64; 5] = [2.0, 4.0, 8.0, 16.0, 32.0];

const ALTITUDE_CAP_M: f64 = 500.0;
const UPGRADE_HYSTERESIS: f64 = 0.85;
const DOWNGRADE_HYSTERESIS: f64 = 1.15;

/// Terrain detail tier and its grid sampling step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lod {
    L0,
    L1,
    L2,
    L3,
    L4,
}

impl Lod {
    pub const ALL: [Self; 5] = [Self::L0, Self::L1, Self::L2, Self::L3, Self::L4];

    pub const fn index(self) -> usize {
        match self {
            Self::L0 => 0,
            Self::L1 => 1,
            Self::L2 => 2,
            Self::L3 => 3,
            Self::L4 => 4,
        }
    }

    /// Grid sampling step used for both axes of this tier.
    pub fn step_m(self) -> f64 {
        LOD_STEPS_M[self.index()]
    }

    /// Number of quads along each chunk edge at this tier.
    pub fn quads_per_side(self) -> usize {
        (CHUNK_SIZE_M / self.step_m()) as usize
    }

    /// Skirt depth from ADR-0015: zero at L0, otherwise `max(8, 2 * step)`.
    pub fn skirt_depth_m(self) -> f64 {
        if self == Self::L0 {
            0.0
        } else {
            (8.0f64).max(2.0 * self.step_m())
        }
    }

    /// Stateless nominal distance selection. The renderer can apply the
    /// hysteresis-aware [`Lod::select_with_hysteresis`] when LOD state exists.
    /// Non-finite distances conservatively select L4; negative distances are
    /// treated as zero distance.
    pub fn from_distance(distance_m: f64) -> Self {
        if distance_m < 128.0 {
            Self::L0
        } else if distance_m < 256.0 {
            Self::L1
        } else if distance_m < 512.0 {
            Self::L2
        } else if distance_m < 1024.0 {
            Self::L3
        } else {
            Self::L4
        }
    }

    fn upper_band_m(self) -> f64 {
        match self {
            Self::L0 => 128.0,
            Self::L1 => 256.0,
            Self::L2 => 512.0,
            Self::L3 => 1024.0,
            Self::L4 => f64::INFINITY,
        }
    }

    /// Select a tier while retaining the current tier inside hysteresis bands.
    /// Upgrades require entering `0.85` of the nominal target band; downgrades
    /// require leaving `1.15` of the current band. Above 500 m altitude, L2 is
    /// the finest permitted tier. This is pure and has no cached state.
    pub fn select_with_hysteresis(distance_m: f64, current: Self, altitude_m: f64) -> Self {
        let mut selected = if distance_m.is_finite() {
            let nominal = Self::from_distance(distance_m);
            if nominal.index() < current.index() {
                let upgrade_limit = UPGRADE_HYSTERESIS * nominal.upper_band_m();
                if distance_m < upgrade_limit {
                    nominal
                } else {
                    current
                }
            } else if nominal.index() > current.index() {
                let downgrade_limit = DOWNGRADE_HYSTERESIS * current.upper_band_m();
                if distance_m > downgrade_limit {
                    nominal
                } else {
                    current
                }
            } else {
                current
            }
        } else {
            Self::L4
        };

        if altitude_m > ALTITUDE_CAP_M {
            selected = Self::ALL[selected.index().max(Self::L2.index())];
        }
        selected
    }
}

/// Integer chunk coordinate in the patch's row-major chunk grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChunkId {
    pub x: usize,
    pub y: usize,
}

impl ChunkId {
    pub const fn new(x: usize, y: usize) -> Self {
        Self { x, y }
    }

    /// Lower-left patch-plane coordinate of this chunk.
    pub fn origin(self, patch_size_m: f64) -> (f64, f64) {
        let half = patch_size_m / 2.0;
        (
            -half + self.x as f64 * CHUNK_SIZE_M,
            -half + self.y as f64 * CHUNK_SIZE_M,
        )
    }

    /// Patch-plane centre, useful for camera-distance LOD selection.
    pub fn center(self, patch_size_m: f64) -> (f64, f64) {
        let (x, y) = self.origin(patch_size_m);
        (x + CHUNK_SIZE_M / 2.0, y + CHUNK_SIZE_M / 2.0)
    }
}

/// A render-ready vertex in fixed patch-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshVertex {
    pub position: Vec3,
    pub normal: Vec3,
    /// Patch-plane metres, not normalized texture coordinates.
    pub uv: Vec2,
    /// Final linear albedo tint, including any biome slope darkening.
    pub color: Vec4,
}

/// Complete atomic mesh for one `(chunk, LOD)` pair.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkMesh {
    pub chunk: ChunkId,
    pub lod: Lod,
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
}

impl ChunkMesh {
    /// Number of surface-grid vertices, excluding skirt duplicates.
    pub fn surface_vertex_count(&self) -> usize {
        let stride = self.lod.quads_per_side() + 1;
        stride * stride
    }

    /// Number of surface triangle indices, excluding skirt indices.
    pub fn surface_index_count(&self) -> usize {
        6 * self.lod.quads_per_side() * self.lod.quads_per_side()
    }

    pub fn has_skirts(&self) -> bool {
        self.lod != Lod::L0
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Inputs supplied to the biome tint hook at one surface sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeSample {
    pub x_m: f64,
    pub y_m: f64,
    pub height_m: f32,
    /// Central-difference gradient magnitude in metres per metre.
    pub slope: f32,
}

impl BiomeSample {
    /// Normalize elevation using the body profile's authored amplitude.
    /// Invalid amplitudes produce zero rather than a non-finite tint input.
    pub fn normalized_height(&self, amplitude_m: f64) -> f32 {
        if amplitude_m.is_finite() && amplitude_m > 0.0 {
            (self.height_m as f64 / amplitude_m) as f32
        } else {
            0.0
        }
    }
}

/// Mapping from heightfield patch coordinates to fixed mesh-local coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MeshMapping {
    /// Current `terrain.rs` convention: `(x, y, h)` in patch metres.
    TangentPlane,
    /// ADR-0015 gnomonic mapping. The basis is body-fixed and orthonormal;
    /// local coordinates are relative to the datum-sphere anchor.
    Gnomonic {
        body_radius_m: f64,
        anchor_normal: DVec3,
        east: DVec3,
        north: DVec3,
    },
}

#[derive(Clone, Copy)]
enum PreparedMapping {
    TangentPlane,
    Gnomonic {
        body_radius_m: f64,
        anchor_normal: DVec3,
        east: DVec3,
        north: DVec3,
    },
}

impl PreparedMapping {
    fn map_point(&self, x: f64, y: f64, height: f32) -> Vec3 {
        match *self {
            Self::TangentPlane => Vec3::new(x as f32, y as f32, height),
            Self::Gnomonic {
                body_radius_m,
                anchor_normal,
                east,
                north,
            } => {
                // Keep the complete mapping in f64. Only the fixed local
                // result is cast to the renderer's f32 vertex format.
                let direction =
                    (anchor_normal + (x * east + y * north) / body_radius_m).normalize();
                let relative =
                    direction * (body_radius_m + height as f64) - anchor_normal * body_radius_m;
                let local = DVec3::new(
                    relative.dot(east),
                    relative.dot(north),
                    relative.dot(anchor_normal),
                );
                Vec3::new(local.x as f32, local.y as f32, local.z as f32)
            }
        }
    }
}

impl MeshMapping {
    fn prepare(self) -> Result<PreparedMapping, MeshBuildError> {
        match self {
            Self::TangentPlane => Ok(PreparedMapping::TangentPlane),
            Self::Gnomonic {
                body_radius_m,
                anchor_normal,
                east,
                north,
            } => {
                if !body_radius_m.is_finite() || body_radius_m <= 0.0 {
                    return Err(MeshBuildError::InvalidMapping);
                }
                let anchor_normal =
                    unit_basis_vector(anchor_normal).ok_or(MeshBuildError::InvalidMapping)?;
                let east = unit_basis_vector(east).ok_or(MeshBuildError::InvalidMapping)?;
                let north = unit_basis_vector(north).ok_or(MeshBuildError::InvalidMapping)?;
                let orthonormal = anchor_normal.dot(east).abs() <= 1.0e-6
                    && anchor_normal.dot(north).abs() <= 1.0e-6
                    && east.dot(north).abs() <= 1.0e-6;
                let right_handed = east.cross(north).dot(anchor_normal) > 0.0;
                if !orthonormal || !right_handed {
                    return Err(MeshBuildError::InvalidMapping);
                }
                Ok(PreparedMapping::Gnomonic {
                    body_radius_m,
                    anchor_normal,
                    east,
                    north,
                })
            }
        }
    }
}

fn unit_basis_vector(vector: DVec3) -> Option<DVec3> {
    let length_squared = vector.length_squared();
    if length_squared.is_finite() && length_squared > 1.0e-12 {
        Some(vector / length_squared.sqrt())
    } else {
        None
    }
}

/// Errors from validating pure mesh-build inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshBuildError {
    InvalidHeightfield,
    InvalidChunk,
    InvalidMapping,
}

/// Provisional regolith fallback. Content biome hooks should replace this with
/// the shared classifier/tint pipeline rather than adding a second classifier.
pub fn regolith_tint(sample: &BiomeSample) -> Vec4 {
    let shade = 1.0 - 0.35 * sample.slope.clamp(0.0, 1.0);
    Vec4::new(0.55 * shade, 0.45 * shade, 0.35 * shade, 1.0)
}

/// Build a chunk with the provisional regolith tint.
pub fn build_chunk_mesh_with_fallback_tint(
    field: &Heightfield,
    chunk: ChunkId,
    lod: Lod,
    mapping: MeshMapping,
) -> Result<ChunkMesh, MeshBuildError> {
    build_chunk_mesh(field, chunk, lod, mapping, regolith_tint)
}

/// Build one complete chunk mesh from the baked heightfield.
///
/// Surface vertices are row-major (`iy * (quads + 1) + ix`). Each quad emits
/// `[a, b, d, a, d, c]` with counter-clockwise winding viewed from patch-up.
/// L1–L4 then append four skirt strips in south/east/north/west order. Each
/// strip appends one lowered duplicate per edge vertex and reuses the original
/// surface vertex as the top of the strip. The returned mesh is atomic: callers
/// must replace the old `(chunk, LOD)` mesh only after this function succeeds.
pub fn build_chunk_mesh<F>(
    field: &Heightfield,
    chunk: ChunkId,
    lod: Lod,
    mapping: MeshMapping,
    tint: F,
) -> Result<ChunkMesh, MeshBuildError>
where
    F: Fn(&BiomeSample) -> Vec4,
{
    let (origin_x, origin_y) = validate_chunk(field, chunk)?;
    let mapping = mapping.prepare()?;
    let step = lod.step_m();
    let quads = lod.quads_per_side();
    let stride = quads + 1;
    let surface_vertices = stride * stride;
    let surface_indices = 6 * quads * quads;
    let (skirt_vertices, skirt_indices) = if lod == Lod::L0 {
        (0, 0)
    } else {
        (4 * stride, 24 * quads)
    };

    let mut mesh = ChunkMesh {
        chunk,
        lod,
        vertices: Vec::with_capacity(surface_vertices + skirt_vertices),
        indices: Vec::with_capacity(surface_indices + skirt_indices),
    };

    for iy in 0..=quads {
        let y = origin_y + iy as f64 * step;
        for ix in 0..=quads {
            let x = origin_x + ix as f64 * step;
            let height = height_at(field, x, y);
            let normal = surface_normal(field, x, y);
            let slope = if normal.z.is_finite() && normal.z > 0.0 {
                ((normal.x * normal.x + normal.y * normal.y).sqrt() / normal.z) as f32
            } else {
                0.0
            };
            let sample = BiomeSample {
                x_m: x,
                y_m: y,
                height_m: height,
                slope,
            };
            mesh.vertices.push(MeshVertex {
                position: mapping.map_point(x, y, height),
                normal: Vec3::new(normal.x as f32, normal.y as f32, normal.z as f32),
                uv: Vec2::new(x as f32, y as f32),
                color: tint(&sample),
            });
        }
    }

    for iy in 0..quads {
        for ix in 0..quads {
            let a = (iy * stride + ix) as u32;
            let b = a + 1;
            let c = a + stride as u32;
            let d = c + 1;
            mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
    }

    if lod != Lod::L0 {
        let depth = lod.skirt_depth_m() as f32;
        for edge in boundary_edges(quads) {
            append_skirt_edge(&mut mesh, &edge, depth);
        }
    }

    Ok(mesh)
}

fn validate_chunk(field: &Heightfield, chunk: ChunkId) -> Result<(f64, f64), MeshBuildError> {
    if !field.size_m.is_finite()
        || field.size_m <= 0.0
        || !field.step_m.is_finite()
        || field.step_m <= 0.0
    {
        return Err(MeshBuildError::InvalidHeightfield);
    }

    let cells = (field.size_m / field.step_m).round();
    if !cells.is_finite() || cells < 1.0 || cells > (usize::MAX - 1) as f64 {
        return Err(MeshBuildError::InvalidHeightfield);
    }
    let nodes = cells as usize + 1;
    let node_count = nodes
        .checked_mul(nodes)
        .ok_or(MeshBuildError::InvalidHeightfield)?;
    if nodes < 2 || node_count != field.heights.len() {
        return Err(MeshBuildError::InvalidHeightfield);
    }

    let chunk_count = field.size_m / CHUNK_SIZE_M;
    let rounded_chunks = chunk_count.round();
    if !rounded_chunks.is_finite()
        || rounded_chunks < 1.0
        || (chunk_count - rounded_chunks).abs() > 1.0e-9
    {
        return Err(MeshBuildError::InvalidHeightfield);
    }
    let chunk_count = rounded_chunks as usize;
    if chunk.x >= chunk_count || chunk.y >= chunk_count {
        return Err(MeshBuildError::InvalidChunk);
    }

    Ok(chunk.origin(field.size_m))
}

/// Boundary top indices in counter-clockwise order: south, east, north, west.
/// This order makes the skirt triangle winding point out of the chunk.
fn boundary_edges(quads: usize) -> [Vec<u32>; 4] {
    let stride = quads + 1;
    let south = (0..=quads).map(|ix| ix as u32).collect();
    let east = (0..=quads).map(|iy| (iy * stride + quads) as u32).collect();
    let north = (0..=quads)
        .map(|ix| (quads * stride + (quads - ix)) as u32)
        .collect();
    let west = (0..=quads)
        .map(|iy| ((quads - iy) * stride) as u32)
        .collect();
    [south, east, north, west]
}

fn append_skirt_edge(mesh: &mut ChunkMesh, edge: &[u32], depth: f32) {
    let bottom_start = mesh.vertices.len() as u32;
    for &top in edge {
        let mut bottom = mesh.vertices[top as usize].clone();
        // Only patch-up changes. In particular, colour is copied exactly so
        // the skirt and its source edge have identical biome shading.
        bottom.position.z -= depth;
        mesh.vertices.push(bottom);
    }

    for segment in 0..edge.len().saturating_sub(1) {
        let top_a = edge[segment];
        let top_b = edge[segment + 1];
        let bottom_a = bottom_start + segment as u32;
        let bottom_b = bottom_a + 1;
        mesh.indices
            .extend_from_slice(&[top_a, bottom_a, bottom_b, top_a, bottom_b, top_b]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_field(size_m: f64, step_m: f64, height: impl Fn(usize, usize) -> f32) -> Heightfield {
        let nodes = (size_m / step_m).round() as usize + 1;
        let mut heights = Vec::with_capacity(nodes * nodes);
        for iy in 0..nodes {
            for ix in 0..nodes {
                heights.push(height(ix, iy));
            }
        }
        Heightfield {
            size_m,
            step_m,
            heights,
        }
    }

    fn build(field: &Heightfield, lod: Lod) -> ChunkMesh {
        build_chunk_mesh(
            field,
            ChunkId::new(0, 0),
            lod,
            MeshMapping::TangentPlane,
            |_| Vec4::ONE,
        )
        .unwrap()
    }

    #[test]
    fn vertex_and_index_counts_for_every_lod() {
        let field = make_field(CHUNK_SIZE_M, 2.0, |_, _| 0.0);
        let expected = [
            (Lod::L0, 4_225, 24_576),
            (Lod::L1, 1_221, 6_912),
            (Lod::L2, 357, 1_920),
            (Lod::L3, 117, 576),
            (Lod::L4, 45, 192),
        ];
        for (lod, vertex_count, index_count) in expected {
            let mesh = build(&field, lod);
            assert_eq!(mesh.vertices.len(), vertex_count, "{lod:?} vertices");
            assert_eq!(mesh.indices.len(), index_count, "{lod:?} indices");
            assert_eq!(mesh.triangle_count() * 3, mesh.indices.len());
            assert!(
                mesh.indices
                    .iter()
                    .all(|&i| (i as usize) < mesh.vertices.len())
            );
            assert_eq!(mesh.has_skirts(), lod != Lod::L0);
            let quads = lod.quads_per_side();
            assert_eq!(mesh.surface_vertex_count(), (quads + 1) * (quads + 1));
            assert_eq!(mesh.surface_index_count(), 6 * quads * quads);
        }
    }

    #[test]
    fn height_sampling_uses_bilinear_grid_at_lod_positions() {
        // A 4 m source grid with a 2 m L0 mesh puts odd samples halfway
        // between source nodes, exercising bilinear rather than nearest lookup.
        let field = make_field(CHUNK_SIZE_M, 4.0, |ix, iy| (ix * ix + 3 * iy * iy) as f32);
        let mesh = build(&field, Lod::L0);
        let quads = Lod::L0.quads_per_side();
        for iy in 0..=quads {
            for ix in 0..=quads {
                let x = -CHUNK_SIZE_M / 2.0 + ix as f64 * Lod::L0.step_m();
                let y = -CHUNK_SIZE_M / 2.0 + iy as f64 * Lod::L0.step_m();
                let vertex = &mesh.vertices[iy * (quads + 1) + ix];
                let expected = height_at(&field, x, y);
                assert!((vertex.position.z - expected).abs() < 1.0e-5);
                assert_eq!(vertex.uv, Vec2::new(x as f32, y as f32));
            }
        }

        // (-62, -62) is the centre of the first source cell. Its four
        // heights are 0, 1, 3, and 4, so the sampled height is exactly 2.
        let first_cell_centre = &mesh.vertices[1 * (quads + 1) + 1];
        assert_eq!(first_cell_centre.position.z, 2.0);
        // (-56, -56) is source node (2, 2), with height 2² + 3·2² = 16.
        let source_node = &mesh.vertices[4 * (quads + 1) + 4];
        assert_eq!(source_node.position.z, 16.0);
    }

    #[test]
    fn chunk_origin_is_applied_before_height_sampling() {
        let field = make_field(2.0 * CHUNK_SIZE_M, 2.0, |ix, iy| (ix + iy) as f32);
        let mesh = build_chunk_mesh(
            &field,
            ChunkId::new(1, 1),
            Lod::L4,
            MeshMapping::TangentPlane,
            |_| Vec4::ONE,
        )
        .unwrap();
        let quads = Lod::L4.quads_per_side();
        let first = &mesh.vertices[0];
        let last = &mesh.vertices[quads * (quads + 1) + quads];
        assert_eq!(first.position.x, 0.0);
        assert_eq!(first.position.y, 0.0);
        assert_eq!(first.position.z, height_at(&field, 0.0, 0.0));
        assert_eq!(last.position.x, CHUNK_SIZE_M as f32);
        assert_eq!(last.position.y, CHUNK_SIZE_M as f32);
        assert_eq!(
            last.position.z,
            height_at(&field, CHUNK_SIZE_M, CHUNK_SIZE_M)
        );
    }

    #[test]
    fn skirt_indices_reference_vertical_duplicates_with_edge_attributes() {
        let field = make_field(CHUNK_SIZE_M, 2.0, |ix, iy| (ix + 2 * iy) as f32);
        for lod in [Lod::L1, Lod::L2, Lod::L3, Lod::L4] {
            let mesh = build_chunk_mesh(
                &field,
                ChunkId::new(0, 0),
                lod,
                MeshMapping::TangentPlane,
                |sample| Vec4::new(sample.height_m, sample.slope, sample.x_m as f32, 1.0),
            )
            .unwrap();
            let quads = lod.quads_per_side();
            let surface_vertices = mesh.surface_vertex_count();
            let surface_indices = mesh.surface_index_count();
            let depth = lod.skirt_depth_m() as f32;
            let mut vertex_cursor = surface_vertices;
            let mut index_cursor = surface_indices;

            for edge in boundary_edges(quads) {
                for (offset, &top_index) in edge.iter().enumerate() {
                    let top = &mesh.vertices[top_index as usize];
                    let bottom = &mesh.vertices[vertex_cursor + offset];
                    assert_eq!(bottom.position.x, top.position.x);
                    assert_eq!(bottom.position.y, top.position.y);
                    assert!((bottom.position.z - (top.position.z - depth)).abs() < 1.0e-5);
                    assert_eq!(bottom.normal, top.normal);
                    assert_eq!(bottom.uv, top.uv);
                    assert_eq!(bottom.color, top.color);
                }

                for segment in 0..quads {
                    let start = index_cursor + segment * 6;
                    let expected = [
                        edge[segment],
                        (vertex_cursor + segment) as u32,
                        (vertex_cursor + segment + 1) as u32,
                        edge[segment],
                        (vertex_cursor + segment + 1) as u32,
                        edge[segment + 1],
                    ];
                    assert_eq!(&mesh.indices[start..start + 6], &expected);
                }
                vertex_cursor += edge.len();
                index_cursor += 6 * quads;
            }
            assert_eq!(vertex_cursor, mesh.vertices.len());
            assert_eq!(index_cursor, mesh.indices.len());
        }

        let l0 = build(&field, Lod::L0);
        assert_eq!(l0.vertices.len(), l0.surface_vertex_count());
        assert_eq!(l0.indices.len(), l0.surface_index_count());
    }

    #[test]
    fn lod_selection_has_hysteresis_and_altitude_cap() {
        assert_eq!(Lod::from_distance(0.0), Lod::L0);
        assert_eq!(Lod::from_distance(128.0), Lod::L1);
        assert_eq!(Lod::from_distance(256.0), Lod::L2);
        assert_eq!(Lod::from_distance(512.0), Lod::L3);
        assert_eq!(Lod::from_distance(1024.0), Lod::L4);

        let mut current = Lod::L0;
        for distance in [121.6, 134.4, 121.6, 134.4] {
            current = Lod::select_with_hysteresis(distance, current, 0.0);
        }
        assert_eq!(current, Lod::L0);
        current = Lod::select_with_hysteresis(150.0, current, 0.0);
        assert_eq!(current, Lod::L1);
        current = Lod::select_with_hysteresis(120.0, current, 0.0);
        assert_eq!(current, Lod::L1);
        current = Lod::select_with_hysteresis(100.0, current, 0.0);
        assert_eq!(current, Lod::L0);
        assert_eq!(Lod::select_with_hysteresis(0.0, Lod::L0, 501.0), Lod::L2);
    }

    #[test]
    fn gnomonic_mapping_curves_patch_in_f64_before_f32_cast() {
        let mapping = MeshMapping::Gnomonic {
            body_radius_m: 1_000.0,
            anchor_normal: DVec3::Z,
            east: DVec3::X,
            north: DVec3::Y,
        };
        let field = make_field(CHUNK_SIZE_M, 2.0, |_, _| 0.0);
        let mesh =
            build_chunk_mesh(&field, ChunkId::new(0, 0), Lod::L1, mapping, |_| Vec4::ONE).unwrap();
        let quads = Lod::L1.quads_per_side();
        let centre = &mesh.vertices[(quads / 2) * (quads + 1) + quads / 2];
        assert!(centre.position.length() < 1.0e-5);
        let corner = mesh.vertices[0].position;
        assert!(corner.z < 0.0);
        assert!(corner.x > -CHUNK_SIZE_M as f32 / 2.0);
        assert!(corner.is_finite());
    }
}
