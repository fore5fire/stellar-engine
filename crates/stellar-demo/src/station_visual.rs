//! Procedural station visual builder: pure Bevy mesh construction.
//!
//! [`build_station_mesh`] turns a pure-data [`StationSpec`] (see
//! `station.rs`) into a flat list of ready-to-spawn `(Mesh,
//! StandardMaterial)` parts: a ring, a central hub, spokes, solar
//! panels, and one dock-port marker per [`DockPort`]. Nothing here
//! registers a system, touches assets, reads input, or steps physics;
//! wiring into `main.rs` / `BodyRenderPlugin` is a later step (see
//! "Wiring" in the task report). This module is deliberately not
//! `mod`-declared anywhere yet, so it does not compile as part of the
//! crate until that wiring lands — it is verified standalone with
//! `rustfmt --edition 2024 --check`.
//!
//! ## Units and placement
//!
//! Meshes are built in *unit space*: `1.0` mesh unit is one
//! [`StationSpec::radius`], exactly the convention `body_render` uses
//! for unit spheres. Callers apply
//! [`station_visual_scale`] (the radius in metres, floored at 1) as a
//! uniform `Transform.scale`, so a marker placed at
//! `port.local_offset / radius` in unit space lands at
//! `port.local_offset` metres from the station centre. All part
//! transforms are baked into the vertex positions at build time, so
//! each returned mesh can be spawned at the station's origin with
//! only the shared scale applied.
//!
//! The builder is deterministic: fixed segment counts, fixed angles,
//! and ports emitted in `spec.ports` order. No RNG, no time, no
//! hashing.
//!
//! ## Part order (stable, for callers and tests)
//!
//! 1. ring (torus, see below)
//! 2. central hub (cylinder)
//! 3. [`SPOKE_COUNT`] spokes (cylinders, hub -> ring)
//! 4. [`SOLAR_PANEL_COUNT`] solar panels (thin cuboids)
//! 5. one port marker per `spec.ports` entry, in spec order
//!
//! The ring is a full torus, not a literal "torus segment": the
//! `Torus` primitive already approximates a tube around a ring, and
//! the spokes + hub give it the assembled-station read the brief
//! asked for. A partial-arc ring would need a custom mesh for no
//! benefit at this fidelity.

use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;

use crate::station::{DockPort, StationSpec};

/// Ring centreline radius, in unit space (`1.0` = spec radius).
pub const RING_MAJOR_RADIUS: f32 = 0.85;
/// Ring tube radius, in unit space. Inner edge is `0.78`, outer `0.92`.
pub const RING_MINOR_RADIUS: f32 = 0.07;
/// Torus segments around the ring.
pub const RING_MAJOR_RESOLUTION: usize = 48;
/// Torus segments around the tube.
pub const RING_MINOR_RESOLUTION: usize = 12;

/// Central hub radius, in unit space.
pub const HUB_RADIUS: f32 = 0.22;
/// Central hub height (Y axis), in unit space.
pub const HUB_HEIGHT: f32 = 0.48;
/// Hub cylinder resolution.
pub const HUB_RESOLUTION: u32 = 32;

/// Number of spokes from hub to ring.
pub const SPOKE_COUNT: usize = 8;
/// Spoke radius, in unit space.
pub const SPOKE_RADIUS: f32 = 0.035;
/// Spoke inner end, measured from the station centre (embedded in the
/// hub so no gap shows at the joint).
pub const SPOKE_START: f32 = 0.10;
/// Spoke cylinder resolution.
pub const SPOKE_RESOLUTION: u32 = 12;

/// Number of solar panels, mounted radially between spokes.
pub const SOLAR_PANEL_COUNT: usize = 4;
/// Panel length along the radial axis, in unit space.
pub const SOLAR_PANEL_LENGTH: f32 = 0.55;
/// Panel width (tangential), in unit space.
pub const SOLAR_PANEL_WIDTH: f32 = 0.28;
/// Panel thickness (Y), in unit space — deliberately thin.
pub const SOLAR_PANEL_THICKNESS: f32 = 0.015;
/// Panel inner edge, measured from the station centre (embedded in
/// the hub). Outer edge lands at `0.18 + 0.55 = 0.73`, inside the
/// ring's inner edge (`0.78`).
pub const SOLAR_PANEL_START: f32 = 0.18;

/// Port-marker radius, in unit space.
pub const PORT_MARKER_RADIUS: f32 = 0.045;
/// Port-marker length along the port's `forward`, in unit space.
pub const PORT_MARKER_LENGTH: f32 = 0.14;
/// Port-marker cylinder resolution.
pub const PORT_MARKER_RESOLUTION: u32 = 16;

/// Uniform scale (metres per mesh unit) for a station of `spec`.
///
/// Mirrors `body_render::visual_scale` for round bodies: the mesh is
/// unit-radius, so the scale is the spec radius itself. Non-finite or
/// non-positive radii floor to `1.0` so a degenerate spec still
/// produces a renderable, finite transform instead of NaN vertices
/// via a NaN scale.
pub fn station_visual_scale(spec: &StationSpec) -> f32 {
    if spec.radius.is_finite() && spec.radius > 1.0 {
        spec.radius as f32
    } else {
        1.0
    }
}

/// Unit-space position of `port`'s marker for `spec`.
///
/// This is the builder's placement math: the f64 `local_offset` (the
/// v0.2 fixed-frame offset from `station.rs`, no attitude rotation)
/// converted to f32 and divided by [`station_visual_scale`], so
/// `port_marker_position(spec, port) * station_visual_scale(spec)`
/// recovers `port.local_offset` to f32 precision. Tests assert
/// against this helper directly, never against rendered geometry.
/// Non-finite offset components are treated as `0.0`.
pub fn port_marker_position(spec: &StationSpec, port: &DockPort) -> Vec3 {
    Vec3::new(
        finite_f32(port.local_offset.x),
        finite_f32(port.local_offset.y),
        finite_f32(port.local_offset.z),
    ) / station_visual_scale(spec)
}

/// Transform baking a port marker into unit space: translated to
/// [`port_marker_position`] and rotated so the marker's local +Y
/// (its cylinder axis) points along the port's `forward`. This is
/// the exact transform [`build_station_mesh`] bakes into each marker
/// mesh. A zero or non-finite `forward` falls back to +X rather than
/// producing a NaN rotation.
pub fn port_marker_transform(spec: &StationSpec, port: &DockPort) -> Transform {
    let forward = port_forward(port);
    Transform::from_rotation(Quat::from_rotation_arc(Vec3::Y, forward))
        .with_translation(port_marker_position(spec, port))
}

/// Number of `(Mesh, StandardMaterial)` parts [`build_station_mesh`]
/// returns for `spec`: ring + hub + spokes + panels + one marker per
/// port. An empty `ports` list is tolerated here (base parts only),
/// even though `build_station_orbit` rejects it.
pub fn station_part_count(spec: &StationSpec) -> usize {
    2 + SPOKE_COUNT + SOLAR_PANEL_COUNT + spec.ports.len()
}

/// Build every visual part of the station described by `spec`.
///
/// Pure and deterministic: same spec in, same meshes (positions,
/// normals, UVs, indices) and materials out, every call. Parts are
/// in the stable order documented at the top of this module. Each
/// mesh already carries its local placement in its vertices, so a
/// caller only needs `Mesh3d` + `MeshMaterial3d` + a uniform
/// `Transform` of scale [`station_visual_scale`].
pub fn build_station_mesh(spec: &StationSpec) -> Vec<(Mesh, StandardMaterial)> {
    let mut parts = Vec::with_capacity(station_part_count(spec));
    parts.push((ring_mesh(), ring_material()));
    parts.push((hub_mesh(), hub_material()));
    for i in 0..SPOKE_COUNT {
        parts.push((spoke_mesh(i), spoke_material()));
    }
    for i in 0..SOLAR_PANEL_COUNT {
        parts.push((solar_panel_mesh(i), solar_panel_material()));
    }
    for port in &spec.ports {
        parts.push((port_marker_mesh(spec, port), port_marker_material()));
    }
    parts
}

fn finite_f32(value: f64) -> f32 {
    if value.is_finite() { value as f32 } else { 0.0 }
}

fn port_forward(port: &DockPort) -> Vec3 {
    let forward = Vec3::new(
        finite_f32(port.forward.x),
        finite_f32(port.forward.y),
        finite_f32(port.forward.z),
    );
    if forward.length_squared() > 1e-12 {
        forward.normalize()
    } else {
        Vec3::X
    }
}

fn ring_mesh() -> Mesh {
    Torus::new(
        RING_MAJOR_RADIUS - RING_MINOR_RADIUS,
        RING_MAJOR_RADIUS + RING_MINOR_RADIUS,
    )
    .mesh()
    .major_resolution(RING_MAJOR_RESOLUTION)
    .minor_resolution(RING_MINOR_RESOLUTION)
    .build()
}

fn hub_mesh() -> Mesh {
    Cylinder::new(HUB_RADIUS, HUB_HEIGHT)
        .mesh()
        .resolution(HUB_RESOLUTION)
        .build()
}

/// Spoke `i`'s transform: cylinder axis (local +Y) aimed radially
/// outward in the XZ ring plane, spanning [`SPOKE_START`] to the
/// ring centreline.
fn spoke_transform(i: usize) -> Transform {
    let angle = i as f32 * std::f32::consts::TAU / SPOKE_COUNT as f32;
    let dir = Vec3::new(angle.cos(), 0.0, angle.sin());
    let length = RING_MAJOR_RADIUS - SPOKE_START;
    Transform::from_rotation(Quat::from_rotation_arc(Vec3::Y, dir))
        .with_translation(dir * (SPOKE_START + length * 0.5))
}

fn spoke_mesh(i: usize) -> Mesh {
    Cylinder::new(SPOKE_RADIUS, RING_MAJOR_RADIUS - SPOKE_START)
        .mesh()
        .resolution(SPOKE_RESOLUTION)
        .build()
        .transformed_by(spoke_transform(i))
}

/// Solar panel `i`'s transform: thin cuboid with its local X along
/// the radial direction, offset by half a spoke step so panels sit
/// between spokes.
fn solar_panel_transform(i: usize) -> Transform {
    let angle = i as f32 * std::f32::consts::TAU / SOLAR_PANEL_COUNT as f32
        + std::f32::consts::TAU / (2.0 * SPOKE_COUNT as f32);
    let dir = Vec3::new(angle.cos(), 0.0, angle.sin());
    // Cuboid local +X -> dir: rotation about Y by -angle maps +X to
    // (cos angle, 0, sin angle).
    Transform::from_rotation(Quat::from_rotation_y(-angle))
        .with_translation(dir * (SOLAR_PANEL_START + SOLAR_PANEL_LENGTH * 0.5))
}

fn solar_panel_mesh(i: usize) -> Mesh {
    Cuboid::new(SOLAR_PANEL_LENGTH, SOLAR_PANEL_THICKNESS, SOLAR_PANEL_WIDTH)
        .mesh()
        .build()
        .transformed_by(solar_panel_transform(i))
}

fn port_marker_mesh(spec: &StationSpec, port: &DockPort) -> Mesh {
    Cylinder::new(PORT_MARKER_RADIUS, PORT_MARKER_LENGTH)
        .mesh()
        .resolution(PORT_MARKER_RESOLUTION)
        .build()
        .transformed_by(port_marker_transform(spec, port))
}

fn hull_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(0.55, 0.58, 0.62),
        metallic: 0.6,
        perceptual_roughness: 0.5,
        ..default()
    }
}

fn ring_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(0.38, 0.42, 0.48),
        metallic: 0.7,
        perceptual_roughness: 0.4,
        ..default()
    }
}

fn hub_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(0.68, 0.70, 0.74),
        metallic: 0.5,
        perceptual_roughness: 0.45,
        ..default()
    }
}

fn spoke_material() -> StandardMaterial {
    hull_material()
}

fn solar_panel_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(0.05, 0.13, 0.38),
        metallic: 0.4,
        perceptual_roughness: 0.3,
        ..default()
    }
}

fn port_marker_material() -> StandardMaterial {
    // Orange/amber identity, like the ship marker in body_render:
    // findable at a glance, dim enough not to flood bloom. Lit
    // (unlit: false) so the emissive term actually applies.
    StandardMaterial {
        base_color: Color::srgb(1.0, 0.45, 0.05),
        emissive: LinearRgba::rgb(1.5, 0.5, 0.1),
        metallic: 0.3,
        perceptual_roughness: 0.4,
        ..default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::physics::Vec3d;

    fn multi_port_spec() -> StationSpec {
        StationSpec {
            ports: vec![
                DockPort::default(),
                DockPort {
                    name: "Port B".to_string(),
                    local_offset: Vec3d::new(30.0, 40.0, 120.0),
                    forward: Vec3d::Y,
                    up: Vec3d::Z,
                    right: Vec3d::X,
                    ..DockPort::default()
                },
                DockPort {
                    name: "Port C".to_string(),
                    local_offset: Vec3d::new(-90.0, 0.0, 60.0),
                    forward: Vec3d::NEG_Z,
                    up: Vec3d::Y,
                    right: Vec3d::X,
                    ..DockPort::default()
                },
            ],
            ..StationSpec::default()
        }
    }

    fn position_values(mesh: &Mesh) -> Vec<[f32; 3]> {
        match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
            other => panic!("expected Float32x3 POSITION, got {other:?}"),
        }
    }

    #[test]
    fn scale_maps_radius_and_floors_degenerate() {
        assert_eq!(station_visual_scale(&StationSpec::default()), 120.0);
        let spec = StationSpec {
            radius: 200.0,
            ..StationSpec::default()
        };
        assert_eq!(station_visual_scale(&spec), 200.0);
        // Floor: degenerate radii still give a finite, non-zero scale.
        for radius in [0.0, -5.0, 0.5, f64::NAN, f64::INFINITY] {
            let spec = StationSpec {
                radius,
                ..StationSpec::default()
            };
            assert_eq!(station_visual_scale(&spec), 1.0, "radius {radius}");
        }
    }

    #[test]
    fn part_count_matches_builder_for_default_and_multi_port() {
        let default_spec = StationSpec::default();
        assert_eq!(
            station_part_count(&default_spec),
            2 + SPOKE_COUNT + SOLAR_PANEL_COUNT + 1
        );
        assert_eq!(
            build_station_mesh(&default_spec).len(),
            station_part_count(&default_spec)
        );

        let spec = multi_port_spec();
        assert_eq!(spec.ports.len(), 3);
        assert_eq!(build_station_mesh(&spec).len(), station_part_count(&spec));

        // No ports: base structure only, no panic.
        let empty = StationSpec {
            ports: vec![],
            ..StationSpec::default()
        };
        assert_eq!(
            build_station_mesh(&empty).len(),
            2 + SPOKE_COUNT + SOLAR_PANEL_COUNT
        );
    }

    #[test]
    fn every_mesh_has_vertices() {
        for spec in [StationSpec::default(), multi_port_spec()] {
            let parts = build_station_mesh(&spec);
            assert!(!parts.is_empty());
            for (index, (mesh, _)) in parts.iter().enumerate() {
                assert!(mesh.count_vertices() > 0, "part {index} has no vertices");
                assert!(
                    !position_values(mesh).is_empty(),
                    "part {index} has no positions"
                );
            }
        }
    }

    #[test]
    fn port_marker_positions_match_dockport_offsets() {
        // Placement math only: port_marker_position /
        // port_marker_transform, never mesh vertices.
        let spec = StationSpec::default();
        let port = &spec.ports[0];
        let pos = port_marker_position(&spec, port);
        // 150 m along +X at radius 120 m -> 1.25 units.
        assert!(
            (pos - Vec3::new(1.25, 0.0, 0.0)).length() < 1e-6,
            "pos {pos:?}"
        );
        // Scaling back by station_visual_scale recovers the offset.
        let recovered = pos * station_visual_scale(&spec);
        assert!(
            (recovered - Vec3::new(150.0, 0.0, 0.0)).length() < 1e-3,
            "recovered {recovered:?}"
        );
        // The transform the builder bakes uses the same placement.
        assert_eq!(port_marker_transform(&spec, port).translation, pos);
    }

    #[test]
    fn port_marker_positions_match_for_arbitrary_offsets_and_forwards() {
        let spec = multi_port_spec();
        for port in &spec.ports {
            assert!(port.is_valid(), "fixture port {} invalid", port.name);
            let pos = port_marker_position(&spec, port);
            let expected = Vec3::new(
                port.local_offset.x as f32,
                port.local_offset.y as f32,
                port.local_offset.z as f32,
            ) / station_visual_scale(&spec);
            assert!(
                (pos - expected).length() < 1e-6,
                "{}: {pos:?} vs {expected:?}",
                port.name
            );
            // Transform: translation is the placement, and its local
            // +Y (cylinder axis) points along the port forward.
            let transform = port_marker_transform(&spec, port);
            assert_eq!(transform.translation, expected);
            let axis = transform.rotation * Vec3::Y;
            let forward = Vec3::new(
                port.forward.x as f32,
                port.forward.y as f32,
                port.forward.z as f32,
            );
            assert!((axis - forward).length() < 1e-5, "{}: {axis:?}", port.name);
        }
    }

    #[test]
    fn degenerate_port_falls_back_without_nan() {
        let spec = StationSpec::default();
        let port = DockPort {
            local_offset: Vec3d::new(f64::NAN, 0.0, 0.0),
            forward: Vec3d::ZERO,
            ..DockPort::default()
        };
        let transform = port_marker_transform(&spec, &port);
        assert!(transform.translation.is_finite());
        assert_eq!(transform.translation, Vec3::ZERO);
        assert!(
            (transform.rotation * Vec3::Y - Vec3::X).length() < 1e-5,
            "degenerate forward must fall back to +X"
        );
        assert!(port_marker_mesh(&spec, &port).count_vertices() > 0);
    }

    #[test]
    fn spokes_and_panels_are_deterministically_placed() {
        // Spoke 0 points along +X, spoke 2 along +Z, both at the
        // midpoint between SPOKE_START and the ring centreline.
        let mid = SPOKE_START + (RING_MAJOR_RADIUS - SPOKE_START) * 0.5;
        assert!((spoke_transform(0).translation - Vec3::new(mid, 0.0, 0.0)).length() < 1e-6);
        assert!((spoke_transform(2).translation - Vec3::new(0.0, 0.0, mid)).length() < 1e-6);
        // Panels sit half a spoke-step (22.5 deg) off the spokes and
        // their outer edge stays inside the ring's inner edge.
        let panel_mid = SOLAR_PANEL_START + SOLAR_PANEL_LENGTH * 0.5;
        let panel_pos = solar_panel_transform(0).translation;
        assert!((panel_pos.length() - panel_mid).abs() < 1e-6);
        assert!(SOLAR_PANEL_START + SOLAR_PANEL_LENGTH < RING_MAJOR_RADIUS - RING_MINOR_RADIUS);
    }

    #[test]
    fn build_is_deterministic() {
        let spec = multi_port_spec();
        let first = build_station_mesh(&spec);
        let second = build_station_mesh(&spec);
        assert_eq!(first.len(), second.len());
        for (index, ((mesh_a, material_a), (mesh_b, material_b))) in
            first.iter().zip(second.iter()).enumerate()
        {
            assert_eq!(
                mesh_a.count_vertices(),
                mesh_b.count_vertices(),
                "part {index} vertex count"
            );
            assert_eq!(
                position_values(mesh_a),
                position_values(mesh_b),
                "part {index} positions"
            );
            assert_eq!(
                material_a.base_color, material_b.base_color,
                "part {index} material"
            );
        }
    }

    #[test]
    fn port_markers_are_last_and_one_per_port() {
        // Ordering guarantee for wiring: markers occupy the tail,
        // in spec order. Verified through the placement helper (the
        // same math baked into the meshes), not vertex inspection.
        let spec = multi_port_spec();
        let parts = build_station_mesh(&spec);
        let marker_start = parts.len() - spec.ports.len();
        assert_eq!(
            marker_start,
            station_part_count(&StationSpec {
                ports: vec![],
                ..spec.clone()
            })
        );
        for (offset, port) in spec.ports.iter().enumerate() {
            let marker = &parts[marker_start + offset];
            assert!(marker.0.count_vertices() > 0, "{}", port.name);
            // Marker material is the emissive amber, distinct from
            // the hull grey used for structure.
            assert_ne!(marker.1.base_color, ring_material().base_color);
            assert_eq!(
                port_marker_position(&spec, port),
                port_marker_transform(&spec, port).translation
            );
        }
    }
}
