//! Stellar demo: pocket binary-star solar system.
//!
//! M0 bootstrap: a window, a camera, a star, a planet, and the n-body world
//! stepping underneath. Ship flight, lighting, and the full system arrive in
//! later milestones (see PLAN.md).

use bevy::prelude::*;
use stellar_engine::{Body, BodyId, Kind, PhysicsWorld, StepConfig, Vec3d};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .init_resource::<Sim>()
        .add_systems(Startup, setup)
        .add_systems(Update, (step_physics, sync_transforms))
        .run();
}

#[derive(Resource)]
struct Sim {
    world: PhysicsWorld,
    config: StepConfig,
    accumulator: f32,
}

fn setup(mut commands: Commands, mut sim: ResMut<Sim>) {
    // A single star + one planet, just enough to prove the loop end-to-end.
    let star = Body::new(BodyId(1), "Astraea", Kind::Star, 1.5e29, 6.0e6);
    sim.world.add(star);
    let mut planet = Body::new(BodyId(2), "Vireo", Kind::Planet, 1.0e24, 5.0e5);
    planet.position = Vec3d::new(2.0e8, 0.0, 0.0);
    planet.velocity = Vec3d::new(0.0, (stellar_engine::G * 1.5e29 / 2.0e8).sqrt(), 0.0);
    sim.world.add(planet);
    sim.config.softening = 1.0e3;

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 8.0e6, 2.5e8).looking_at(Vec3d::ZERO.as_vec3(), Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            shadows_enabled: true,
            ..default()
        },
        Transform::from_xyz(1.0, 0.5, 0.2).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn step_physics(time: Res<Time>, mut sim: ResMut<Sim>) {
    // Fixed 1-second physics steps, decoupled from render rate.
    sim.accumulator += time.delta_secs();
    while sim.accumulator >= 1.0 {
        sim.world.step(1.0, &sim.config);
        sim.accumulator -= 1.0;
    }
}

fn sync_transforms(world: Res<PhysicsWorld>, mut q: Query<&mut Transform>) {
    // Placeholder: real rendering spawns one entity per body in M2.
    let _ = (world, q);
}
