//! Physics kernel: pure Rust, no Bevy dependency.
//!
//! Units: meters, kilograms, seconds. All state is f64. Rendering adapts
//! this state into f32 local-frame transforms (see `docs/adr/0002`).
//!
//! Docking (`attachment`) keeps carrier attitude `R = identity` in
//! v0.2 (see that module's docs); port frames are `Quatd`.

pub mod attachment;
pub mod attitude;
mod body;
pub mod collision;
pub mod contact;
mod force;
mod integrator;
pub mod pn;
pub mod roche;
mod world;

pub use attachment::{
    ApproachState, Attachment, AttachmentError, AttachmentState, CaptureCriteria, CaptureOutcome,
    CaptureReject, DockPort, DockTracker, DwellRecord, PortId, PortState, UndockEvent,
    evaluate_capture, port_state, undock,
};
pub use attitude::BodyAttitude;
pub use body::{Body, BodyId, Kind};
pub use contact::{
    Collider, CollisionFilter, ContactConfig, ContactEvent, ContactOutcome, ContactRecord,
    ContactState, ContactStepResult, advance_with_contacts, collider_of, toi_colliders,
};
pub use force::{compute_accelerations, potential_energy};
pub use integrator::{AccelCache, Integrator, StepConfig, step_yoshida4, step_yoshida4_cached};
pub use pn::compute_pn_accelerations;
pub use roche::{
    ROCHE_FLUID_COEFFICIENT, ROCHE_RIGID_COEFFICIENT, hill_radius, is_inside_roche, roche_limit,
};
pub use world::PhysicsWorld;

/// Double-precision 3-vector (SI). A thin alias over glam's `DVec3` so the
/// kernel's public API does not leak glam types into game code.
pub type Vec3d = glam::DVec3;

/// Double-precision quaternion (f64 attitude). A thin alias over glam's
/// `DQuat`, used by `attachment` port frames; ADR-0006 §3.
pub type Quatd = glam::DQuat;

/// Gravitational constant, m^3 kg^-1 s^-2 (CODATA 2018).
pub const G: f64 = 6.674_30e-11;

/// Speed of light, m/s. Used for relativistic checks, never as a clamp.
pub const C: f64 = 299_792_458.0;
