//! Gravitating body state.

use super::Vec3d;
use serde::{Deserialize, Serialize};

/// Stable identity for a body. Indices into [`super::PhysicsWorld`] are not
/// stable across edits; use this instead.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct BodyId(pub u64);

/// What kind of body this is. Presentation (mesh, material) is a game-side
/// concern; the kernel only needs mass, position, velocity, radius.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Star,
    Planet,
    Moon,
    DwarfPlanet,
    Asteroid,
    Comet,
    Ship,
    Other,
}

/// A single gravitating body. Position/velocity are barycentric (relative to
/// the system's centre of mass), f64, SI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Body {
    pub id: BodyId,
    pub name: String,
    pub kind: Kind,
    /// Mass in kilograms.
    pub mass: f64,
    /// Collision/surface radius in meters (spherical approximation).
    pub radius: f64,
    /// Barycentric position in meters.
    pub position: Vec3d,
    /// Barycentric velocity in m/s.
    pub velocity: Vec3d,
    /// External acceleration applied this substep (e.g. ship thrust).
    /// Zeroed by the integrator after each step.
    #[serde(default)]
    pub external_accel: Vec3d,
}

impl Body {
    pub fn new(id: BodyId, name: impl Into<String>, kind: Kind, mass: f64, radius: f64) -> Self {
        Self {
            id,
            name: name.into(),
            kind,
            mass,
            radius,
            position: Vec3d::ZERO,
            velocity: Vec3d::ZERO,
            external_accel: Vec3d::ZERO,
        }
    }

    /// Kinetic energy, J.
    pub fn kinetic_energy(&self) -> f64 {
        0.5 * self.mass * self.velocity.length_squared()
    }
}
