//! Stellar Engine — a game-agnostic engine for realistic space simulation.
//!
//! Design principles (see `docs/adr/` and `PLAN.md`):
//!
//! * **Physics is SI and f64.** The [`physics`] kernel is pure Rust with no
//!   Bevy dependency, so it can be unit-tested headlessly and later ported to
//!   a GPU compute kernel or WASM. Bevy systems adapt physics state into
//!   f32 `Transform`s through a double-precision frame origin.
//! * **No speed limit, no terminal velocity.** Ship motion is Newtonian
//!   acceleration (thrust + gravity). Collision detection is continuous
//!   (swept), so relativistic relative speeds cannot tunnel.
//! * **Gravity is high-order.** Bodies above the mass threshold are integrated
//!   with a 4th-order Yoshida composition of leapfrog; see
//!   `docs/research/integrator.md`.
//! * **Games depend on this crate; this crate never depends on a game.**

pub mod physics;
pub mod render;

pub use physics::collision::{CollisionEvent, CollisionGrid, Hit, earliest_impact, time_of_impact};
pub use physics::{Body, BodyId, PhysicsWorld, Vec3d};
