//! Rendering core: presentation of f64 physics state in Bevy's f32 world.
//!
//! All transforms are local-frame offsets from a [`FrameOrigin`]
//! (see [`frame_origin`]); physics state is read-only here. The
//! intended demo wiring is:
//!
//! 1. Insert a [`body_render::PhysicsState`] and a camera.
//! 2. Add [`body_render::BodyRenderPlugin`], [`starfield::StarfieldPlugin`]
//!    and [`lighting::LightingPlugin`].
//! 3. Advance the physics world each frame (game-owned) and call
//!    `FrameOrigin::maybe_recenter_around` on the focus body when it
//!    drifts past the threshold. Body visuals, star lights and the
//!    starfield follow automatically.

pub mod atmosphere;
pub mod body_render;
pub mod comet;
pub mod frame_origin;
pub mod frames;
pub mod lighting;
pub mod lod;
pub mod starfield;

pub use body_render::{BodyLodStates, BodyRenderPlugin, BodyVisual, PhysicsState};
pub use frame_origin::FrameOrigin;
pub use lighting::{
    LightingPlatformCaps, LightingPlugin, LightingQuality, ResolvedLighting, StarLight,
    StarLightProfile, StarLightProfiles, StarLightSettings, bloom_for, cascade_config_for,
    default_exposure, illuminance_at, resolve_preset, select_dominant_star, star_light_direction,
};
pub use lod::{LodState, LodTier, LodTracker};
pub use starfield::{Starfield, StarfieldPlugin, StarfieldSettings};
