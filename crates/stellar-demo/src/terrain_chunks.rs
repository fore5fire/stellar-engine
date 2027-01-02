//! Pure CPU chunk-grid management, per-chunk LOD selection, and mesh caching
//! for a baked terrain [`Heightfield`].
//!
//! A [`ChunkGrid`] covers the patch with non-overlapping 128 m chunks. The
//! [`TerrainChunkManager`] keeps the selected LOD separately from its mesh
//! cache, so invalidating a mesh does not discard the LOD hysteresis state.
//! Mesh replacement is atomic per chunk: a failed build leaves the previous
//! mesh and LOD untouched.
//!
//! This module has no Bevy dependency. After editing a heightfield, call
//! [`TerrainChunkManager::refresh_chunk`] to rebuild its selected mesh, or
//! invalidate one/all meshes and let the next LOD update rebuild them.
//!
//! `terrain_chunks` is intentionally not registered in `main.rs` yet. Adding
//! `mod terrain_chunks;` beside `mod terrain_mesh;` is the remaining wiring
//! step; its unit tests therefore are not run by the crate's normal test task
//! until that registration is added.

use std::collections::HashMap;

use glam::Vec4;

use crate::terrain::Heightfield;
use crate::terrain_mesh::{
    BiomeSample, CHUNK_SIZE_M, ChunkId, ChunkMesh, Lod, MeshBuildError, MeshMapping,
    build_chunk_mesh, regolith_tint,
};

/// The fixed-size chunk grid covering one square heightfield patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChunkGrid {
    patch_size_m: f64,
    side: usize,
}

impl ChunkGrid {
    /// Validate the heightfield layout and construct its chunk grid.
    ///
    /// As with [`crate::terrain_mesh::build_chunk_mesh`], the patch extent must
    /// be a positive integer multiple of [`CHUNK_SIZE_M`], and the heightfield
    /// must contain exactly one row-major node array for its declared grid.
    pub fn new(field: &Heightfield) -> Result<Self, MeshBuildError> {
        let side = validated_grid_side(field)?;
        Ok(Self {
            patch_size_m: field.size_m,
            side,
        })
    }

    pub fn patch_size_m(self) -> f64 {
        self.patch_size_m
    }

    /// Number of chunks along each patch edge.
    pub fn side(self) -> usize {
        self.side
    }

    pub fn chunk_count(self) -> usize {
        self.side * self.side
    }

    pub fn contains(self, chunk: ChunkId) -> bool {
        chunk.x < self.side && chunk.y < self.side
    }

    /// Iterate in row-major order, with x varying fastest.
    pub fn chunks(self) -> impl Iterator<Item = ChunkId> {
        let side = self.side;
        (0..self.chunk_count()).map(move |index| ChunkId::new(index % side, index / side))
    }

    /// Lower-left patch-plane coordinate, or `None` for an out-of-grid chunk.
    pub fn origin(self, chunk: ChunkId) -> Option<(f64, f64)> {
        self.contains(chunk)
            .then(|| chunk.origin(self.patch_size_m))
    }

    /// Patch-plane centre, or `None` for an out-of-grid chunk.
    pub fn center(self, chunk: ChunkId) -> Option<(f64, f64)> {
        self.contains(chunk)
            .then(|| chunk.center(self.patch_size_m))
    }

    /// Chunk bounds as `(min_x, min_y, max_x, max_y)`, or `None` if outside
    /// the grid. Adjacent chunks share an edge but do not overlap in area.
    pub fn bounds(self, chunk: ChunkId) -> Option<(f64, f64, f64, f64)> {
        let (min_x, min_y) = self.origin(chunk)?;
        Some((min_x, min_y, min_x + CHUNK_SIZE_M, min_y + CHUNK_SIZE_M))
    }
}

#[derive(Clone, Debug)]
struct ChunkState {
    lod: Lod,
    mesh: Option<ChunkMesh>,
}

/// Owns chunk LOD state and at most one cached mesh per chunk.
///
/// The default tint is [`regolith_tint`]. Use [`TerrainChunkManager::with_tint`]
/// to supply the content-specific biome classifier/tint pipeline.
pub struct TerrainChunkManager<F = fn(&BiomeSample) -> Vec4> {
    grid: ChunkGrid,
    mapping: MeshMapping,
    tint: F,
    states: HashMap<ChunkId, ChunkState>,
}

impl TerrainChunkManager<fn(&BiomeSample) -> Vec4> {
    /// Construct a manager using the provisional regolith tint.
    pub fn new(field: &Heightfield, mapping: MeshMapping) -> Result<Self, MeshBuildError> {
        Self::with_tint(field, mapping, regolith_tint as fn(&BiomeSample) -> Vec4)
    }
}

impl<F> TerrainChunkManager<F>
where
    F: Fn(&BiomeSample) -> Vec4,
{
    /// Construct a manager with a custom per-vertex biome tint hook.
    pub fn with_tint(
        field: &Heightfield,
        mapping: MeshMapping,
        tint: F,
    ) -> Result<Self, MeshBuildError> {
        Ok(Self {
            grid: ChunkGrid::new(field)?,
            mapping,
            tint,
            states: HashMap::new(),
        })
    }

    pub fn grid(&self) -> ChunkGrid {
        self.grid
    }

    /// Number of chunks currently holding a mesh, not the grid's total size.
    pub fn cache_len(&self) -> usize {
        self.states
            .values()
            .filter(|state| state.mesh.is_some())
            .count()
    }

    pub fn is_cache_empty(&self) -> bool {
        self.cache_len() == 0
    }

    /// The selected LOD even when its mesh has been invalidated.
    pub fn selected_lod(&self, chunk: ChunkId) -> Option<Lod> {
        self.states.get(&chunk).map(|state| state.lod)
    }

    pub fn cached_mesh(&self, chunk: ChunkId) -> Option<&ChunkMesh> {
        self.states.get(&chunk)?.mesh.as_ref()
    }

    /// Select a chunk's LOD from its camera distance and altitude, then build
    /// or replace its mesh if necessary.
    ///
    /// With no previous state, nominal distance selection is used. Subsequent
    /// selections use [`Lod::select_with_hysteresis`]. The return value is
    /// `true` when a mesh was built and `false` on a cache hit.
    pub fn update_chunk_lod(
        &mut self,
        field: &Heightfield,
        chunk: ChunkId,
        distance_m: f64,
        altitude_m: f64,
    ) -> Result<bool, MeshBuildError> {
        let current = self
            .selected_lod(chunk)
            .unwrap_or_else(|| Lod::from_distance(distance_m));
        let lod = Lod::select_with_hysteresis(distance_m, current, altitude_m);
        self.set_lod(field, chunk, lod)
    }

    /// Update every grid chunk. The callback receives the chunk and its
    /// patch-plane centre and returns `(distance_m, altitude_m)` for LOD
    /// selection. The return value counts meshes built during this update.
    ///
    /// Builds are atomic per chunk, not across the whole grid: if a build
    /// fails, earlier chunks in this call remain updated.
    pub fn update_all_lods(
        &mut self,
        field: &Heightfield,
        mut view: impl FnMut(ChunkId, (f64, f64)) -> (f64, f64),
    ) -> Result<usize, MeshBuildError> {
        let chunks: Vec<ChunkId> = self.grid.chunks().collect();
        let mut built = 0;
        for chunk in chunks {
            let center = self
                .grid
                .center(chunk)
                .ok_or(MeshBuildError::InvalidChunk)?;
            let (distance_m, altitude_m) = view(chunk, center);
            if self.update_chunk_lod(field, chunk, distance_m, altitude_m)? {
                built += 1;
            }
        }
        Ok(built)
    }

    /// Set an explicit LOD, building a new mesh unless the same LOD is already
    /// cached. Changing LOD replaces the old mesh only after a successful build.
    /// The return value is `true` when a mesh was built and `false` on a hit.
    ///
    /// A cache hit does not sample `field`; call [`Self::refresh_chunk`] after
    /// editing heights when the selected LOD should remain unchanged.
    pub fn set_lod(
        &mut self,
        field: &Heightfield,
        chunk: ChunkId,
        lod: Lod,
    ) -> Result<bool, MeshBuildError> {
        if self
            .states
            .get(&chunk)
            .is_some_and(|state| state.lod == lod && state.mesh.is_some())
        {
            return Ok(false);
        }

        let mesh = build_chunk_mesh(field, chunk, lod, self.mapping, |sample| {
            (self.tint)(sample)
        })?;
        self.states.insert(
            chunk,
            ChunkState {
                lod,
                mesh: Some(mesh),
            },
        );
        Ok(true)
    }

    /// Rebuild the selected mesh even if it is already cached.
    ///
    /// Returns `false` if no LOD has been selected for the chunk. On a build
    /// error, the previous mesh and selected LOD are preserved.
    pub fn refresh_chunk(
        &mut self,
        field: &Heightfield,
        chunk: ChunkId,
    ) -> Result<bool, MeshBuildError> {
        let Some(lod) = self.selected_lod(chunk) else {
            return Ok(false);
        };
        let mesh = build_chunk_mesh(field, chunk, lod, self.mapping, |sample| {
            (self.tint)(sample)
        })?;
        let state = self
            .states
            .get_mut(&chunk)
            .ok_or(MeshBuildError::InvalidChunk)?;
        state.mesh = Some(mesh);
        Ok(true)
    }

    /// Invalidate one chunk's mesh while retaining its selected LOD.
    /// Returns `true` if a cached mesh was removed.
    pub fn invalidate_chunk(&mut self, chunk: ChunkId) -> bool {
        self.states
            .get_mut(&chunk)
            .and_then(|state| state.mesh.take())
            .is_some()
    }

    /// Invalidate every cached mesh while retaining all selected LODs.
    /// Returns the number of meshes removed.
    pub fn invalidate_all(&mut self) -> usize {
        let mut invalidated = 0;
        for state in self.states.values_mut() {
            if state.mesh.take().is_some() {
                invalidated += 1;
            }
        }
        invalidated
    }
}

/// Validate the same heightfield invariants required by mesh generation and
/// return the number of chunks along one edge.
fn validated_grid_side(field: &Heightfield) -> Result<usize, MeshBuildError> {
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
        || rounded_chunks > usize::MAX as f64
    {
        return Err(MeshBuildError::InvalidHeightfield);
    }
    let side = rounded_chunks as usize;
    side.checked_mul(side)
        .ok_or(MeshBuildError::InvalidHeightfield)?;
    Ok(side)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_field(size_m: f64, step_m: f64) -> Heightfield {
        let nodes = (size_m / step_m).round() as usize + 1;
        let mut heights = Vec::with_capacity(nodes * nodes);
        for iy in 0..nodes {
            for ix in 0..nodes {
                heights.push((ix + iy) as f32);
            }
        }
        Heightfield {
            size_m,
            step_m,
            heights,
        }
    }

    fn manager(field: &Heightfield) -> TerrainChunkManager {
        TerrainChunkManager::new(field, MeshMapping::TangentPlane).unwrap()
    }

    #[test]
    fn grid_covers_heightfield_without_gaps_or_overlaps() {
        let field = make_field(2.0 * CHUNK_SIZE_M, 32.0);
        let grid = ChunkGrid::new(&field).unwrap();
        assert_eq!(grid.side(), 2);
        assert_eq!(grid.chunk_count(), 4);

        let mut coverage = [false; 4];
        for chunk in grid.chunks() {
            assert!(grid.contains(chunk));
            let index = chunk.y * grid.side() + chunk.x;
            assert!(!coverage[index], "chunk {chunk:?} covered twice");
            coverage[index] = true;

            let expected_x = -CHUNK_SIZE_M + chunk.x as f64 * CHUNK_SIZE_M;
            let expected_y = -CHUNK_SIZE_M + chunk.y as f64 * CHUNK_SIZE_M;
            assert_eq!(
                grid.bounds(chunk),
                Some((
                    expected_x,
                    expected_y,
                    expected_x + CHUNK_SIZE_M,
                    expected_y + CHUNK_SIZE_M,
                ))
            );
        }
        assert!(coverage.into_iter().all(|covered| covered));
        assert_eq!(
            grid.bounds(ChunkId::new(0, 0)),
            Some((-128.0, -128.0, 0.0, 0.0))
        );
        assert_eq!(
            grid.bounds(ChunkId::new(1, 1)),
            Some((0.0, 0.0, 128.0, 128.0))
        );
        assert!(!grid.contains(ChunkId::new(2, 0)));
        assert_eq!(grid.bounds(ChunkId::new(0, 2)), None);
    }

    #[test]
    fn grid_rejects_partial_or_invalid_heightfields() {
        let partial = make_field(CHUNK_SIZE_M + 1.0, 32.0);
        assert_eq!(
            ChunkGrid::new(&partial).err(),
            Some(MeshBuildError::InvalidHeightfield)
        );

        let mut wrong_node_count = make_field(CHUNK_SIZE_M, 32.0);
        wrong_node_count.heights.pop();
        assert_eq!(
            ChunkGrid::new(&wrong_node_count).err(),
            Some(MeshBuildError::InvalidHeightfield)
        );
    }

    #[test]
    fn lod_changes_replace_only_the_affected_chunk_mesh() {
        let field = make_field(2.0 * CHUNK_SIZE_M, 32.0);
        let mut manager = manager(&field);
        let near = ChunkId::new(0, 0);
        let far = ChunkId::new(1, 1);

        assert!(manager.set_lod(&field, near, Lod::L0).unwrap());
        assert!(manager.set_lod(&field, far, Lod::L4).unwrap());
        assert!(!manager.set_lod(&field, near, Lod::L0).unwrap());
        assert_eq!(manager.cache_len(), 2);

        assert!(manager.set_lod(&field, near, Lod::L2).unwrap());
        assert_eq!(manager.selected_lod(near), Some(Lod::L2));
        assert_eq!(manager.cached_mesh(near).unwrap().lod, Lod::L2);
        assert_eq!(manager.selected_lod(far), Some(Lod::L4));
        assert_eq!(manager.cached_mesh(far).unwrap().lod, Lod::L4);
        assert_eq!(manager.cache_len(), 2);

        // L2 -> L1 at 150 m crosses the upgrade threshold. At 120 m the
        // nominal L0 request is inside L1's upgrade hysteresis band, so L1
        // is retained.
        assert!(manager.update_chunk_lod(&field, near, 150.0, 0.0).unwrap());
        assert_eq!(manager.selected_lod(near), Some(Lod::L1));
        assert!(!manager.update_chunk_lod(&field, near, 120.0, 0.0).unwrap());
        assert_eq!(manager.selected_lod(near), Some(Lod::L1));
    }

    #[test]
    fn all_chunk_lods_can_change_independently() {
        let field = make_field(2.0 * CHUNK_SIZE_M, 32.0);
        let mut manager = manager(&field);
        let near = ChunkId::new(0, 0);

        let built = manager
            .update_all_lods(&field, |chunk, _center| {
                if chunk == near {
                    (0.0, 0.0)
                } else {
                    (300.0, 0.0)
                }
            })
            .unwrap();
        assert_eq!(built, 4);
        assert_eq!(manager.selected_lod(near), Some(Lod::L0));
        for chunk in manager.grid().chunks() {
            if chunk != near {
                assert_eq!(manager.selected_lod(chunk), Some(Lod::L2));
            }
        }

        // The same view is a cache hit for every chunk.
        assert_eq!(
            manager
                .update_all_lods(&field, |chunk, _center| {
                    if chunk == near {
                        (0.0, 0.0)
                    } else {
                        (300.0, 0.0)
                    }
                })
                .unwrap(),
            0
        );

        // Reversing the view changes every chunk's tier.
        let built = manager
            .update_all_lods(&field, |chunk, _center| {
                if chunk == near {
                    (300.0, 0.0)
                } else {
                    (0.0, 0.0)
                }
            })
            .unwrap();
        assert_eq!(built, 4);
        assert_eq!(manager.selected_lod(near), Some(Lod::L2));
        for chunk in manager.grid().chunks() {
            if chunk != near {
                assert_eq!(manager.selected_lod(chunk), Some(Lod::L0));
            }
        }
    }

    #[test]
    fn invalidation_preserves_lod_state_and_failed_build_is_atomic() {
        let mut field = make_field(2.0 * CHUNK_SIZE_M, 32.0);
        let mut manager = manager(&field);
        let changed = ChunkId::new(0, 0);
        let untouched = ChunkId::new(1, 1);
        manager.set_lod(&field, changed, Lod::L0).unwrap();
        manager.set_lod(&field, untouched, Lod::L1).unwrap();

        assert!(manager.invalidate_chunk(changed));
        assert!(!manager.invalidate_chunk(changed));
        assert!(manager.cached_mesh(changed).is_none());
        assert_eq!(manager.selected_lod(changed), Some(Lod::L0));
        assert!(manager.cached_mesh(untouched).is_some());

        field.heights[0] = 123.0;
        assert!(manager.refresh_chunk(&field, changed).unwrap());
        assert_eq!(
            manager.cached_mesh(changed).unwrap().vertices[0].position.z,
            123.0
        );

        let mut invalid = field.clone();
        invalid.heights.clear();
        assert!(manager.set_lod(&invalid, changed, Lod::L3).is_err());
        assert_eq!(manager.selected_lod(changed), Some(Lod::L0));
        assert_eq!(manager.cached_mesh(changed).unwrap().lod, Lod::L0);

        assert_eq!(manager.invalidate_all(), 2);
        assert!(manager.is_cache_empty());
        assert_eq!(manager.selected_lod(changed), Some(Lod::L0));
        assert_eq!(manager.selected_lod(untouched), Some(Lod::L1));
        assert!(!manager.refresh_chunk(&field, ChunkId::new(0, 1)).unwrap());
    }
}
