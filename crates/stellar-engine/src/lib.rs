//! Stellar Engine — a game-agnostic engine for realistic space simulation.
//!
//! Design principles (see `docs/adr/` and `PLAN.md`):
//!
//! * **Physics is SI and f64.** The [`physics`] kernel lives in the
//!   Bevy-free `stellar-physics` crate (re-exported here as `physics`), so
//!   it can be unit-tested headlessly and later ported to a GPU compute
//!   kernel or WASM. Bevy systems adapt physics state into f32 `Transform`s
//!   through a double-precision frame origin.
//! * **No speed limit, no terminal velocity.** Ship motion is Newtonian
//!   acceleration (thrust + gravity). Collision detection is continuous
//!   (swept), so relativistic relative speeds cannot tunnel.
//! * **Gravity is high-order.** Bodies above the mass threshold are integrated
//!   with a 4th-order Yoshida composition of leapfrog; see
//!   `docs/research/integrator.md`.
//! * **Games depend on this crate; this crate never depends on a game.**

// Re-export the whole physics crate as `physics` so existing
// `stellar_engine::physics::...` paths keep working.
pub use stellar_physics as physics;
pub mod audio;
pub mod combat;
pub mod combat_recharge;
pub mod cutscene;
pub mod dock;
pub mod orbit;
pub mod perf;
pub mod replay;
pub mod render;
pub mod snapshot;

pub use physics::collision::{CollisionEvent, CollisionGrid, Hit, earliest_impact, time_of_impact};
pub use physics::{
    AccelCache, Body, BodyId, C, G, Integrator, Kind, PhysicsWorld, StepConfig, Vec3d,
    compute_accelerations, potential_energy, step_yoshida4, step_yoshida4_cached,
};
