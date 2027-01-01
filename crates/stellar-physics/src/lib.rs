//! Physics kernel: pure Rust, no Bevy dependency.
//!
//! Units: meters, kilograms, seconds. All state is f64. Rendering adapts
//! this state into f32 local-frame transforms (see `docs/adr/0002`).

mod body;
pub mod collision;
pub mod contact;
mod force;
mod integrator;
mod world;

pub use body::{Body, BodyId, Kind};
pub use contact::{
    Collider, CollisionFilter, ContactConfig, ContactEvent, ContactOutcome, ContactRecord,
    ContactState, ContactStepResult, advance_with_contacts, collider_of, toi_colliders,
};
pub use force::{compute_accelerations, potential_energy};
pub use integrator::{AccelCache, Integrator, StepConfig, step_yoshida4, step_yoshida4_cached};
pub use world::{AttachmentState, PhysicsWorld};

/// Double-precision 3-vector (SI). A thin alias over glam's `DVec3` so the
/// kernel's public API does not leak glam types into game code.
pub type Vec3d = glam::DVec3;

/// Gravitational constant, m^3 kg^-1 s^-2 (CODATA 2018).
pub const G: f64 = 6.674_30e-11;

/// Speed of light, m/s. Used for relativistic checks, never as a clamp.
pub const C: f64 = 299_792_458.0;
