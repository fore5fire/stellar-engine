//! Deterministic biome colours and per-vertex terrain tints.
//!
//! This module connects the existing [`biome_at`] classifier to the chunk
//! mesh builder. It does not generate terrain, moisture, or random values:
//! the caller supplies the independent moisture field and the baked height
//! field remains authoritative. Classification is therefore shared with
//! scans, while colour and slope shading are pure functions of the supplied
//! inputs.
//!
//! The palette below is the provisional v0.4 linear-albedo default pending
//! the content-driven `biomes.toml` table. In particular, [`Biome::Ocean`]
//! covers both pooled water and shore, so its tint interpolates from a pale
//! shore colour to blue-grey water as moisture increases.
//!
//! `terrain_biomes` is intentionally not registered in `main.rs` yet. Add
//! `mod terrain_biomes;` beside the other terrain modules to compile and run
//! its unit tests through the normal crate test task.

use glam::Vec4;

use crate::biomes::{Biome, ScanProfile, biome_at};
use crate::terrain::Heightfield;
use crate::terrain_mesh::{
    BiomeSample, ChunkId, ChunkMesh, Lod, MeshBuildError, MeshMapping, build_chunk_mesh,
};

/// Return the unshaded linear-albedo colour for a biome.
///
/// This is the palette lookup only. Use [`biome_tint`] for the final vertex
/// colour, including moisture variation and slope darkening.
pub fn biome_color(biome: Biome) -> Vec4 {
    match biome {
        Biome::Ocean => Vec4::new(0.12, 0.28, 0.38, 1.0),
        Biome::Desert => Vec4::new(0.72, 0.56, 0.34, 1.0),
        Biome::Tundra => Vec4::new(0.34, 0.38, 0.24, 1.0),
        Biome::Forest => Vec4::new(0.20, 0.43, 0.16, 1.0),
        Biome::Jungle => Vec4::new(0.10, 0.29, 0.10, 1.0),
        Biome::Rock => Vec4::new(0.43, 0.41, 0.38, 1.0),
        Biome::Ice => Vec4::new(0.84, 0.91, 0.97, 1.0),
        Biome::Volcanic => Vec4::new(0.20, 0.16, 0.14, 1.0),
        Biome::Barren => Vec4::new(0.55, 0.45, 0.35, 1.0),
    }
}

/// Compute the final tint for one classified biome sample.
///
/// Moisture darkens vegetation and blends [`Biome::Ocean`] from shore to
/// water. Slope uses the research defaults: 0.35 for rock/regolith-like
/// surfaces and 0.15 for vegetation, ice, and water. Both moisture and slope
/// are clamped only for colour shading; NaN and infinities use zero so a bad
/// field value cannot produce a non-finite vertex colour. Classification is
/// deliberately separate and receives the original values in
/// [`classify_vertex`].
pub fn biome_tint(biome: Biome, moisture: f32, slope: f32) -> Vec4 {
    let moisture = finite_unit(moisture);
    let base = biome_color(biome);
    let mut color = if biome == Biome::Ocean {
        // Ocean is the enum's combined water/shore row. The classifier uses
        // moisture > 0.6 for water; retain a pale shore at the low edge.
        let water_blend = finite_unit((moisture - 0.6) / 0.4);
        // Sandy shore with low blue so water reads bluer than shore.
        mix_rgb(Vec4::new(0.58, 0.54, 0.30, 1.0), base, water_blend)
    } else {
        let moisture_darkening = match biome {
            Biome::Forest => 0.20,
            Biome::Jungle => 0.10,
            Biome::Tundra => 0.08,
            _ => 0.0,
        };
        scale_rgb(base, 1.0 - moisture_darkening * moisture)
    };

    let slope_factor = match biome {
        Biome::Rock | Biome::Desert | Biome::Volcanic | Biome::Barren => 0.35,
        Biome::Ocean | Biome::Tundra | Biome::Forest | Biome::Jungle | Biome::Ice => 0.15,
    };
    let shade = 1.0 - slope_factor * finite_unit(slope);
    color = scale_rgb(color, shade);
    Vec4::new(color.x, color.y, color.z, 1.0)
}

/// Classify one mesh sample using the same inputs as a handheld scan.
///
/// `amplitude_m` converts the baked height to the normalized elevation expected
/// by [`biome_at`]. Moisture and slope are passed through unchanged so visual
/// classification and scan classification cannot disagree because of clamping.
pub fn classify_vertex(
    profile: &ScanProfile,
    amplitude_m: f64,
    moisture: f32,
    sample: &BiomeSample,
) -> Biome {
    biome_at(
        profile,
        sample.normalized_height(amplitude_m),
        sample.slope,
        moisture,
    )
}

/// Classify and tint one surface vertex.
///
/// This is the direct hook for [`crate::terrain_mesh::build_chunk_mesh`] or
/// [`crate::terrain_chunks::TerrainChunkManager::with_tint`]. The moisture
/// value must come from the independent moisture field at `sample.x_m` and
/// `sample.y_m`; no RNG or mutable state is consulted here.
pub fn vertex_tint(
    profile: &ScanProfile,
    amplitude_m: f64,
    moisture: f32,
    sample: &BiomeSample,
) -> Vec4 {
    let biome = classify_vertex(profile, amplitude_m, moisture, sample);
    biome_tint(biome, moisture, sample.slope)
}

/// Build a chunk whose surface vertices receive deterministic biome tints.
///
/// `moisture` is called once for each surface vertex with its patch-plane
/// `(x_m, y_m)` coordinates. It should be a pure function of those coordinates
/// (normally an independent, counter-seeded fBm field). The existing mesh
/// builder copies each surface colour to its skirt duplicates, so skirts do
/// not cause a second classification or a different tint.
pub fn build_biome_chunk_mesh<F>(
    field: &Heightfield,
    chunk: ChunkId,
    lod: Lod,
    mapping: MeshMapping,
    profile: &ScanProfile,
    amplitude_m: f64,
    moisture: F,
) -> Result<ChunkMesh, MeshBuildError>
where
    F: Fn(f64, f64) -> f32,
{
    build_chunk_mesh(field, chunk, lod, mapping, |sample| {
        let moisture = moisture(sample.x_m, sample.y_m);
        vertex_tint(profile, amplitude_m, moisture, sample)
    })
}

fn finite_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn scale_rgb(color: Vec4, scale: f32) -> Vec4 {
    Vec4::new(color.x * scale, color.y * scale, color.z * scale, color.w)
}

fn mix_rgb(a: Vec4, b: Vec4, amount: f32) -> Vec4 {
    Vec4::new(
        a.x + (b.x - a.x) * amount,
        a.y + (b.y - a.y) * amount,
        a.z + (b.z - a.z) * amount,
        1.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain_mesh::CHUNK_SIZE_M;

    fn temperate() -> ScanProfile {
        ScanProfile {
            surface_temp_k: 288.0,
            pressure_pa: 101_325.0,
            water_fraction: 0.2,
            has_atmosphere: true,
        }
    }

    fn sample(height_m: f32, slope: f32) -> BiomeSample {
        BiomeSample {
            x_m: 12.0,
            y_m: -7.0,
            height_m,
            slope,
        }
    }

    fn moisture_at(x: f64, _y: f64) -> f32 {
        if x < 0.0 { 0.7 } else { 0.2 }
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-6,
            "actual={actual}, expected={expected}"
        );
    }

    #[test]
    fn every_biome_has_a_finite_opaque_palette_colour() {
        let biomes = [
            Biome::Ocean,
            Biome::Desert,
            Biome::Tundra,
            Biome::Forest,
            Biome::Jungle,
            Biome::Rock,
            Biome::Ice,
            Biome::Volcanic,
            Biome::Barren,
        ];
        for biome in biomes {
            let color = biome_color(biome);
            assert!(color.x.is_finite() && color.y.is_finite() && color.z.is_finite());
            assert_eq!(color.w, 1.0, "{biome:?}");
            for channel in [color.x, color.y, color.z] {
                assert!((0.0..=1.0).contains(&channel), "{biome:?}: {channel}");
            }
        }
    }

    #[test]
    fn moisture_and_slope_shading_are_deterministic() {
        let forest_dry = biome_tint(Biome::Forest, 0.0, 0.0);
        let forest_wet = biome_tint(Biome::Forest, 1.0, 0.0);
        assert!(forest_wet.x < forest_dry.x);
        assert!(forest_wet.y < forest_dry.y);
        assert_eq!(forest_wet, biome_tint(Biome::Forest, 1.0, 0.0));

        let rock_flat = biome_color(Biome::Rock);
        let rock_sloped = biome_tint(Biome::Rock, 0.5, 0.5);
        assert_close(rock_sloped.x, rock_flat.x * (1.0 - 0.35 * 0.5));
        assert_close(rock_sloped.y, rock_flat.y * (1.0 - 0.35 * 0.5));
        assert_close(rock_sloped.z, rock_flat.z * (1.0 - 0.35 * 0.5));

        let ice_flat = biome_color(Biome::Ice);
        let ice_sloped = biome_tint(Biome::Ice, 0.5, 0.5);
        assert_close(ice_sloped.x, ice_flat.x * (1.0 - 0.15 * 0.5));
        assert_eq!(ice_sloped.w, 1.0);

        // Non-finite shading inputs fall back to zero rather than poisoning
        // the vertex buffer.
        assert_eq!(
            biome_tint(Biome::Ice, f32::NAN, f32::NAN),
            biome_tint(Biome::Ice, 0.0, 0.0)
        );
        assert_eq!(
            biome_tint(Biome::Rock, f32::INFINITY, f32::NEG_INFINITY),
            biome_tint(Biome::Rock, 1.0, 0.0)
        );
    }

    #[test]
    fn ocean_tint_blends_shore_into_water() {
        let shore = biome_tint(Biome::Ocean, 0.6, 0.0);
        let water = biome_tint(Biome::Ocean, 1.0, 0.0);
        assert!(water.x < shore.x);
        assert!(water.z > shore.z);
        let base = biome_color(Biome::Ocean);
        assert_close(water.x, base.x);
        assert_close(water.y, base.y);
        assert_close(water.z, base.z);
    }

    #[test]
    fn vertex_tint_uses_the_shared_classifier_and_normalized_height() {
        let profile = temperate();
        let flat = sample(20.0, 0.0);
        let expected_biome = biome_at(&profile, 0.2, 0.0, 0.7);
        assert_eq!(expected_biome, Biome::Forest);
        assert_eq!(classify_vertex(&profile, 100.0, 0.7, &flat), expected_biome);
        assert_eq!(
            vertex_tint(&profile, 100.0, 0.7, &flat),
            biome_tint(expected_biome, 0.7, 0.0)
        );

        // Slope and elevation still have the classifier's priority; tinting
        // must not introduce a second visual-only classification rule.
        assert_eq!(
            classify_vertex(&profile, 100.0, 0.7, &sample(20.0, 0.6)),
            Biome::Rock
        );
        assert_eq!(
            classify_vertex(&profile, 100.0, 0.7, &sample(80.0, 0.4)),
            Biome::Rock
        );
        assert_eq!(
            classify_vertex(&profile, 100.0, 0.7, &sample(0.0, 0.0)),
            Biome::Ocean
        );
    }

    #[test]
    fn chunk_builder_assigns_repeatable_per_vertex_colors_and_copies_skirts() {
        let field = Heightfield {
            size_m: CHUNK_SIZE_M,
            step_m: 32.0,
            heights: vec![0.0; 25],
        };
        let profile = temperate();
        let build = || {
            build_biome_chunk_mesh(
                &field,
                ChunkId::new(0, 0),
                Lod::L4,
                MeshMapping::TangentPlane,
                &profile,
                100.0,
                moisture_at,
            )
            .unwrap()
        };
        let first = build();
        let second = build();
        assert_eq!(first, second);

        let quads = Lod::L4.quads_per_side();
        let stride = quads + 1;
        for iy in 0..=quads {
            let y = -CHUNK_SIZE_M / 2.0 + iy as f64 * Lod::L4.step_m();
            for ix in 0..=quads {
                let x = -CHUNK_SIZE_M / 2.0 + ix as f64 * Lod::L4.step_m();
                let sample = BiomeSample {
                    x_m: x,
                    y_m: y,
                    height_m: 0.0,
                    slope: 0.0,
                };
                let expected = vertex_tint(&profile, 100.0, moisture_at(x, y), &sample);
                assert_eq!(first.vertices[iy * stride + ix].color, expected);
            }
        }

        // The two sides use different moisture values, so this is a real
        // per-vertex assignment rather than a single mesh-wide colour.
        assert_ne!(first.vertices[0].color, first.vertices[quads].color);

        let surface_count = first.surface_vertex_count();
        for skirt in &first.vertices[surface_count..] {
            let top = first.vertices[..surface_count]
                .iter()
                .find(|top| {
                    top.position.x == skirt.position.x && top.position.y == skirt.position.y
                })
                .expect("skirt must duplicate a surface edge position");
            assert_eq!(skirt.color, top.color);
        }
    }
}
