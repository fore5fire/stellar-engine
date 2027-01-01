//! Headless glTF load tests for the locally vendored `common-resolve`
//! assets in `crates/stellar-demo/assets/` (see `docs/assets.md`).
//!
//! These tests deliberately do NOT render: they build a bare Bevy `App`
//! (`MinimalPlugins` + `AssetPlugin` + `GltfPlugin`) and poll until the
//! `Gltf` asset appears in `Assets<Gltf>`. That exercises the real file
//! reader, the glTF loader, and sub-asset (mesh/material/image) creation
//! without needing a window or GPU.
//!
//! Run with:
//! `CARGO_TARGET_DIR=/tmp/stellar-target cargo test -p stellar-demo --bin stellar-demo asset_tests`
//!
//! License note: the asset source publishes no license (see
//! `docs/assets.md`). These files are local-testing fixtures only; the
//! demo ships procedural geometry by default.

use bevy::asset::AssetPlugin;
use bevy::gltf::Gltf;
use bevy::prelude::*;
use std::time::{Duration, Instant};

/// How long to wait for a glTF asset to finish loading before failing.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Build a headless app, load `path` as a `Gltf`, and return
/// `(mesh_count, scene_count, node_count, material_count)` once the
/// asset is available (polling `app.update()`).
fn load_gltf_headless(path: &str) -> (usize, usize, usize, usize) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(AssetPlugin::default())
        .add_plugins(bevy::gltf::GltfPlugin::default());
    // `App::update()` does not call `Plugin::finish()`; the glTF loader is
    // only registered in `GltfPlugin::finish()`, so finish explicitly.
    // The GLBs contain animations; `GltfPlugin` expects the animation
    // asset types to be initialized (normally by `AnimationPlugin`,
    // which we skip headless). Without this the loader panics on the
    // first animation clip.
    app.init_asset::<bevy::animation::AnimationClip>();
    app.init_asset::<bevy::image::Image>();
    app.init_asset::<bevy::mesh::Mesh>();
    app.init_asset::<bevy::pbr::StandardMaterial>();
    app.init_asset::<bevy::world_serialization::WorldAsset>();
    app.finish();

    let handle: Handle<Gltf> = {
        let server = app.world().resource::<AssetServer>();
        server.load(path.to_owned())
    };

    let started = Instant::now();
    loop {
        app.update();
        // Fail fast on a load error instead of polling until the timeout.
        if let Some(bevy::asset::LoadState::Failed(err)) = app
            .world()
            .resource::<AssetServer>()
            .get_load_state(&handle)
        {
            panic!("failed to load Gltf asset {path:?}: {err:?}");
        }
        {
            let assets = app.world().resource::<Assets<Gltf>>();
            if let Some(gltf) = assets.get(&handle) {
                return (
                    gltf.meshes.len(),
                    gltf.scenes.len(),
                    gltf.nodes.len(),
                    gltf.materials.len(),
                );
            }
        }
        if started.elapsed() > LOAD_TIMEOUT {
            panic!("timed out after {LOAD_TIMEOUT:?} waiting for Gltf asset {path:?} to load");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn player_ship_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        // Paths are relative to `AssetPlugin::default().file_path`
        // ("assets/"), not to the crate root.
        load_gltf_headless("common-resolve/common_resolve.glb");
    eprintln!(
        "common_resolve.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Ship GLB must contain at least one mesh");
    assert!(scenes > 0, "Ship GLB must contain at least one scene");
    assert!(nodes > 0, "Ship GLB must contain at least one node");
}

#[test]
fn small_craft_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) = load_gltf_headless("common-resolve/good_errand.glb");
    eprintln!(
        "good_errand.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Good Errand GLB must contain at least one mesh");
    assert!(
        scenes > 0,
        "Good Errand GLB must contain at least one scene"
    );
    assert!(nodes > 0, "Good Errand GLB must contain at least one node");
}

#[test]
fn derelict_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        load_gltf_headless("common-resolve/space/derelict.glb");
    eprintln!(
        "derelict.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Derelict GLB must contain at least one mesh");
    assert!(scenes > 0, "Derelict GLB must contain at least one scene");
    assert!(nodes > 0, "Derelict GLB must contain at least one node");
}

#[test]
fn beacon_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) = load_gltf_headless("common-resolve/space/beacon.glb");
    eprintln!("beacon.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials");
    assert!(meshes > 0, "Beacon GLB must contain at least one mesh");
    assert!(scenes > 0, "Beacon GLB must contain at least one scene");
    assert!(nodes > 0, "Beacon GLB must contain at least one node");
}

#[test]
fn satellite_a_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        load_gltf_headless("common-resolve/space/satellite_a.glb");
    eprintln!(
        "satellite_a.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Satellite A GLB must contain at least one mesh");
    assert!(
        scenes > 0,
        "Satellite A GLB must contain at least one scene"
    );
    assert!(nodes > 0, "Satellite A GLB must contain at least one node");
}

#[test]
fn shield_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        load_gltf_headless("common-resolve/effects/shield.glb");
    eprintln!("shield.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials");
    assert!(meshes > 0, "Shield GLB must contain at least one mesh");
    assert!(scenes > 0, "Shield GLB must contain at least one scene");
    assert!(nodes > 0, "Shield GLB must contain at least one node");
}

#[test]
fn fieldglass_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        load_gltf_headless("common-resolve/equipment/fieldglass.glb");
    eprintln!(
        "fieldglass.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Fieldglass GLB must contain at least one mesh");
    assert!(scenes > 0, "Fieldglass GLB must contain at least one scene");
    assert!(nodes > 0, "Fieldglass GLB must contain at least one node");
}

#[test]
fn longreach_glb_loads_with_meshes_and_scenes() {
    let (meshes, scenes, nodes, materials) =
        load_gltf_headless("common-resolve/equipment/longreach.glb");
    eprintln!(
        "longreach.glb: {meshes} meshes, {scenes} scenes, {nodes} nodes, {materials} materials"
    );
    assert!(meshes > 0, "Longreach GLB must contain at least one mesh");
    assert!(scenes > 0, "Longreach GLB must contain at least one scene");
    assert!(nodes > 0, "Longreach GLB must contain at least one node");
}
