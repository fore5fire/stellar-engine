//! Procedural orbital station definition: pure data, no rendering.
//!
//! A station is an ordinary gravitating [`Body`] in a low orbit around a
//! parent planet, built from Keplerian elements exactly like the moons
//! and the ship in `system.rs` — never hand-picked velocities. Dock ports
//! are pure data attached to the station *definition* ([`StationSpec`]);
//! Wave 3 wires this module into `main.rs` and the engine's docking
//! layer. Nothing here renders, reads input, or steps physics.
//!
//! ## Why `Kind::Other` and not `Kind::Station`
//!
//! `stellar-physics`'s [`Kind`] enum is a closed, serialised kernel
//! type (PLAN-v0.2 §5.6 freezes its existing variants; adding one is a
//! physics-crate change owned by the physics wave, not this demo
//! content module). Stations are therefore built as `Kind::Other`
//! bodies whose names carry the `"Station "` prefix (e.g.
//! `"Station Veyra"`), which is how Wave 3 distinguishes them without
//! a kernel change. If a dedicated variant lands later, only the
//! `kind:` argument in [`build_station_orbit`] changes; the orbit,
//! mass, radius, and port data do not.
//!
//! ## Attitude limitation (v0.2)
//!
//! [`Body`] carries no orientation, and physics does not model station
//! spin yet (PLAN-v0.2 §2.2 sets `ω = 0` for v0.2 stations). Port
//! geometry therefore assumes the station's local frame is *fixed and
//! coincident with the barycentric axes*: [`port_world_position`] is
//! `station.position + port.local_offset` with no rotation, and
//! [`port_world_velocity`] is the station centre-of-mass velocity with
//! the `ω × r` term omitted. When attitude lands, replace those two
//! helpers with `x + R(attitude) · offset` and
//! `v + ω × (R · offset)` — no other part of this module changes.
//!
//! Units: metres, kilograms, seconds, degrees only where the field name
//! says `_deg` (mirroring `system.rs`'s planet table).

use crate::system::MIN_GRAVITATING_MASS;
use serde::{Deserialize, Serialize};
use stellar_engine::physics::{Body, BodyId, G, Kind, Vec3d};

/// Default station mass, kg. Well above [`MIN_GRAVITATING_MASS`]
/// (1e9 kg) so the station is a full n-body gravity source, like every
/// other body in `system.rs`.
pub const DEFAULT_STATION_MASS: f64 = 2.0e11;

/// Default station collision/surface radius, m.
pub const DEFAULT_STATION_RADIUS: f64 = 120.0;

/// Default parking-orbit distance, in planetary radii. Inside the
/// required 3–4 radii low-orbit band (clear of the planet's surface
/// and Roche/overlap zone, cf. the moon floor of 3.5 radii).
pub const DEFAULT_ORBIT_RADIUS_RADII: f64 = 3.5;

/// Largest eccentricity a station orbit may have (`e <= 0.01`).
pub const MAX_STATION_ECCENTRICITY: f64 = 0.01;

// ---------------------------------------------------------------------------
// Dock port
// ---------------------------------------------------------------------------

/// One docking port, authored in the station's local frame.
///
/// Capture criteria are the PLAN-v0.2 §2.2 gates: a vessel must be
/// within [`Self::max_distance`] of the port, moving within
/// [`Self::max_relative_speed`] relative to the station, and closing
/// along the approach axis within [`Self::max_approach_angle_deg`] —
/// and it must hold all three for [`Self::dwell_time_s`] seconds.
/// Dwell is state, not a property of an instant, so the predicate
/// ([`Self::capture_ready`]) checks the instantaneous gates only;
/// Wave 3's capture state machine accumulates dwell while the
/// predicate stays true. The defaults are the §2.2 example gates
/// (≤ 0.5 m, ≤ 1.5 m/s, ≤ 5°, 1 s dwell); tune per-port via
/// [`StationSpec`] if a station needs different values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockPort {
    /// Human-readable port name, e.g. `"Port A"`.
    pub name: String,
    /// Port position relative to the station centre, in the station's
    /// local frame (barycentric axes under the v0.2 attitude
    /// limitation — see the module docs).
    pub local_offset: Vec3d,
    /// Outward port normal: the direction from the station centre
    /// through the port, away from the station. A docking vessel
    /// approaches along `-forward`. Unit vector.
    pub forward: Vec3d,
    /// Local up axis. Unit vector, orthogonal to `forward`.
    pub up: Vec3d,
    /// Local right axis (`forward × up`). Unit vector, orthogonal to
    /// both `forward` and `up`.
    pub right: Vec3d,
    /// Maximum distance from the port world position for capture, m.
    pub max_distance: f64,
    /// Maximum speed relative to the station centre of mass, m/s.
    pub max_relative_speed: f64,
    /// Maximum angle between the vessel's relative velocity and the
    /// approach direction (`-forward`), degrees. 0° = head-on
    /// approach along the port axis.
    pub max_approach_angle_deg: f64,
    /// Continuous time all instantaneous gates must hold before
    /// capture, seconds. Tracked by the caller; not checked by
    /// [`Self::capture_ready`].
    pub dwell_time_s: f64,
}

impl Default for DockPort {
    fn default() -> Self {
        Self {
            name: "Port A".to_string(),
            // 150 m along +X: just outside the 120 m station radius,
            // on the +X surface.
            local_offset: Vec3d::new(150.0, 0.0, 0.0),
            forward: Vec3d::X,
            up: Vec3d::Y,
            right: Vec3d::Z,
            max_distance: 0.5,
            max_relative_speed: 1.5,
            max_approach_angle_deg: 5.0,
            dwell_time_s: 1.0,
        }
    }
}

impl DockPort {
    /// Whether this port's data is usable: finite, non-negative
    /// criteria and an orthonormal, unit-length local frame. The
    /// default port satisfies this; [`build_station_orbit`] asserts it
    /// for every port in a spec.
    pub fn is_valid(&self) -> bool {
        let axes = [self.forward, self.up, self.right];
        let finite = [self.local_offset, self.forward, self.up, self.right]
            .into_iter()
            .all(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite());
        let unit = axes.iter().all(|v| (v.length() - 1.0).abs() <= 1.0e-9);
        let orthogonal = axes
            .iter()
            .enumerate()
            .all(|(i, a)| axes[i + 1..].iter().all(|b| a.dot(*b).abs() <= 1.0e-9));
        let criteria = [
            self.max_distance,
            self.max_relative_speed,
            self.max_approach_angle_deg,
            self.dwell_time_s,
        ]
        .into_iter()
        .all(|c| c.is_finite() && c >= 0.0);
        finite && unit && orthogonal && criteria
    }

    /// Evaluate every instantaneous capture gate for a vessel at
    /// `(vessel_position, vessel_velocity)` against this port on
    /// `station`. Dwell is deliberately not evaluated — it requires
    /// history. NaN/non-finite inputs fail every gate via the `<=`
    /// comparisons (they never compare true).
    pub fn evaluate_capture(
        &self,
        station: &Body,
        vessel_position: Vec3d,
        vessel_velocity: Vec3d,
    ) -> CaptureEvaluation {
        let distance = vessel_position.distance(port_world_position(station, self));
        // Port velocity is the station centre-of-mass velocity in
        // v0.2 (ω = 0); see port_world_velocity.
        let relative_velocity = vessel_velocity - port_world_velocity(station, self);
        let relative_speed = relative_velocity.length();
        // Approach direction is `-forward` (inward, toward the
        // station). A zero relative velocity has no direction: report
        // the worst angle so the gate fails rather than passing on a
        // degenerate acos.
        let approach_angle_deg = if relative_speed > 0.0 && self.forward.length_squared() > 0.0 {
            let cos = relative_velocity
                .normalize()
                .dot(-self.forward.normalize())
                .clamp(-1.0, 1.0);
            cos.acos().to_degrees()
        } else {
            180.0
        };
        let distance_ok = distance <= self.max_distance;
        let speed_ok = relative_speed <= self.max_relative_speed;
        let angle_ok = approach_angle_deg <= self.max_approach_angle_deg;
        CaptureEvaluation {
            distance,
            relative_speed,
            approach_angle_deg,
            distance_ok,
            speed_ok,
            angle_ok,
            ready: distance_ok && speed_ok && angle_ok,
        }
    }

    /// Instantaneous capture predicate: all of distance, relative
    /// speed, and approach angle within this port's gates. Dwell
    /// ([`Self::dwell_time_s`]) must be accumulated by the caller
    /// while this stays true.
    pub fn capture_ready(
        &self,
        station: &Body,
        vessel_position: Vec3d,
        vessel_velocity: Vec3d,
    ) -> bool {
        self.evaluate_capture(station, vessel_position, vessel_velocity)
            .ready
    }
}

/// Measured gate values from [`DockPort::evaluate_capture`], so HUD /
/// diagnostics can show *which* gate failed instead of a bare bool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptureEvaluation {
    /// Distance from the vessel to the port world position, m.
    pub distance: f64,
    /// Speed relative to the station centre of mass, m/s.
    pub relative_speed: f64,
    /// Angle between the relative velocity and `-forward`, degrees.
    pub approach_angle_deg: f64,
    pub distance_ok: bool,
    pub speed_ok: bool,
    pub angle_ok: bool,
    /// All three instantaneous gates pass. Dwell not included.
    pub ready: bool,
}

/// Port position in barycentric f64 space.
///
/// v0.2 attitude limitation: no rotation is applied — the local frame
/// is assumed coincident with the barycentric axes (see module docs).
/// This is the *only* place port geometry meets world state; Wave 3
/// must compute capture geometry from here, never from render-local
/// transforms (PLAN-v0.2 §2.2 precision traps).
pub fn port_world_position(station: &Body, port: &DockPort) -> Vec3d {
    station.position + port.local_offset
}

/// Port velocity in barycentric f64 space.
///
/// v0.2: station spin is not modelled (`ω = 0`), so this is the
/// station centre-of-mass velocity. When spin lands it becomes
/// `station.velocity + ω × (R · local_offset)`; callers should use
/// this helper rather than `station.velocity` directly so that
/// change stays in one place.
pub fn port_world_velocity(station: &Body, _port: &DockPort) -> Vec3d {
    station.velocity
}

// ---------------------------------------------------------------------------
// Station spec and orbit builder
// ---------------------------------------------------------------------------

/// Pure-data definition of a procedural station: its low orbit about a
/// parent planet, its physical size/mass, and its dock ports.
///
/// The station's name is derived from the parent planet by
/// [`build_station_orbit`] (`"Station <planet>"`), so a spec stays
/// planet-agnostic and the `"Station "` prefix (the `Kind::Other`
/// discriminator — see the module docs) cannot be forgotten.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StationSpec {
    /// Parking-orbit semi-major axis, in planetary radii. Must be
    /// 3–8 (low orbit; the demo places the station in the ship's
    /// 6-radius parking orbit so it is nearby and visible).
    pub orbit_radius_radii: f64,
    /// Orbital eccentricity. Must be `<= 0.01`.
    pub eccentricity: f64,
    /// Orbital inclination about the node line (x-axis), degrees.
    /// Must be in (-90°, 90°): positive angular-momentum z-component,
    /// i.e. prograde with the ecliptic orbits in `system.rs`.
    pub inclination_deg: f64,
    /// Mean anomaly at build time, radians, measured from periapsis
    /// (same convention as `system.rs`'s Keplerian helper).
    pub mean_anomaly: f64,
    /// Station mass, kg. Must be `>= MIN_GRAVITATING_MASS`.
    pub mass: f64,
    /// Station collision/surface radius, m. Must be positive.
    pub radius: f64,
    /// Dock ports, authored in the station local frame. Must be
    /// non-empty and every port must satisfy [`DockPort::is_valid`].
    pub ports: Vec<DockPort>,
}

impl Default for StationSpec {
    fn default() -> Self {
        Self {
            orbit_radius_radii: DEFAULT_ORBIT_RADIUS_RADII,
            eccentricity: 0.0,
            inclination_deg: 0.0,
            mean_anomaly: 0.9,
            mass: DEFAULT_STATION_MASS,
            radius: DEFAULT_STATION_RADIUS,
            ports: vec![DockPort::default()],
        }
    }
}

/// Build a station as an ordinary [`Body`] in a low orbit about
/// `planet`, from `spec`.
///
/// The station's state is the planet's state plus a two-body Keplerian
/// offset about the planet (same approximation as the moons and ship
/// in `system.rs`: the station's own mass and other bodies' gravity
/// are ignored at build time). The resulting body gets `BodyId(0)`,
/// the placeholder [`PhysicsWorld::add`](stellar_engine::physics::PhysicsWorld::add)
/// replaces with a real id, and `Kind::Other` under the name
/// `"Station <planet.name>"` (see the module docs for why).
///
/// # Panics
///
/// Panics if `planet` has non-positive mass/radius, or if `spec`
/// violates its documented invariants (orbit 3–4 radii,
/// `e <= 0.01`, prograde inclination, mass above the gravitating
/// threshold, positive radius, non-empty valid ports). Invalid
/// content should fail loudly at build time, not fly wrong.
pub fn build_station_orbit(planet: &Body, spec: &StationSpec) -> Body {
    assert!(planet.mass > 0.0, "parent planet mass must be positive");
    assert!(planet.radius > 0.0, "parent planet radius must be positive");
    assert!(
        (3.0..=8.0).contains(&spec.orbit_radius_radii),
        "station orbit_radius_radii {} outside 3-8 planetary radii",
        spec.orbit_radius_radii
    );
    assert!(
        (0.0..=MAX_STATION_ECCENTRICITY).contains(&spec.eccentricity),
        "station eccentricity {} outside 0..={MAX_STATION_ECCENTRICITY}",
        spec.eccentricity
    );
    assert!(
        spec.inclination_deg.abs() < 90.0,
        "station inclination {} deg is not prograde (|incl| < 90 deg)",
        spec.inclination_deg
    );
    assert!(
        spec.mass >= MIN_GRAVITATING_MASS,
        "station mass {:.3e} kg below MIN_GRAVITATING_MASS {:.3e} kg",
        spec.mass,
        MIN_GRAVITATING_MASS
    );
    assert!(spec.radius > 0.0, "station radius must be positive");
    assert!(
        !spec.ports.is_empty(),
        "station spec must define at least one dock port"
    );
    assert!(
        spec.ports.iter().all(DockPort::is_valid),
        "station spec contains an invalid dock port"
    );

    let a = spec.orbit_radius_radii * planet.radius;
    let (offset_pos, offset_vel) = keplerian_to_state(
        G * planet.mass,
        a,
        spec.eccentricity,
        spec.inclination_deg.to_radians(),
        spec.mean_anomaly,
    );
    let mut body = Body::new(
        BodyId(0),
        format!("Station {}", planet.name),
        Kind::Other,
        spec.mass,
        spec.radius,
    );
    body.position = planet.position + offset_pos;
    body.velocity = planet.velocity + offset_vel;
    body
}

/// Keplerian elements -> Cartesian offset state, copied from
/// `system.rs` (its helper is private to that module).
///
/// `mean_anomaly` is measured from periapsis; the eccentric anomaly
/// is solved by Newton iteration (5 passes, starting from M). The
/// orbital plane is rotated by `incl` about the x-axis (node line),
/// so `incl = 0` gives a prograde orbit in the ecliptic (x-y plane).
fn keplerian_to_state(mu: f64, a: f64, e: f64, incl: f64, mean_anomaly: f64) -> (Vec3d, Vec3d) {
    let mut eccentric_anomaly = mean_anomaly;
    for _ in 0..5 {
        eccentric_anomaly -= (eccentric_anomaly - e * eccentric_anomaly.sin() - mean_anomaly)
            / (1.0 - e * eccentric_anomaly.cos());
    }
    let cos_e = eccentric_anomaly.cos();
    let sin_e = eccentric_anomaly.sin();
    let sqrt_1me2 = (1.0 - e * e).sqrt();
    let r = a * (1.0 - e * cos_e);

    let true_anomaly = (sqrt_1me2 * sin_e).atan2(cos_e - e);
    let (pos_x, pos_y) = (r * true_anomaly.cos(), r * true_anomaly.sin());

    let scale = (mu * a).sqrt() / r;
    let (vel_x, vel_y) = (-scale * sin_e, scale * sqrt_1me2 * cos_e);

    let (cos_i, sin_i) = (incl.cos(), incl.sin());
    (
        Vec3d::new(pos_x, pos_y * cos_i, pos_y * sin_i),
        Vec3d::new(vel_x, vel_y * cos_i, vel_y * sin_i),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// A Veyra-like parent: the values the default station is
    /// normally built around.
    fn test_planet() -> Body {
        let mut planet = Body::new(BodyId(1), "Veyra", Kind::Planet, 8.0e23, 2.4e5);
        planet.position = Vec3d::new(3.0e8, 0.0, 0.0);
        planet.velocity = Vec3d::new(0.0, 2.8e5, 0.0);
        planet
    }

    fn station_at_origin() -> Body {
        let mut station = build_station_orbit(&test_planet(), &StationSpec::default());
        station.position = Vec3d::ZERO;
        station.velocity = Vec3d::new(100.0, -50.0, 25.0);
        station
    }

    /// Semi-major axis and eccentricity recovered from the relative
    /// state via vis-viva and the eccentricity vector.
    fn recovered_orbit(planet: &Body, station: &Body) -> (f64, f64) {
        let r_vec = station.position - planet.position;
        let v_vec = station.velocity - planet.velocity;
        let r = r_vec.length();
        let mu = G * planet.mass;
        let a = 1.0 / (2.0 / r - v_vec.length_squared() / mu);
        let h = r_vec.cross(v_vec);
        let e_vec = v_vec.cross(h) / mu - r_vec / r;
        (a, e_vec.length())
    }

    #[test]
    fn default_spec_and_port_are_valid() {
        let spec = StationSpec::default();
        assert!((3.0..=4.0).contains(&spec.orbit_radius_radii));
        assert!(spec.eccentricity <= MAX_STATION_ECCENTRICITY);
        assert!(spec.mass >= MIN_GRAVITATING_MASS);
        assert_eq!(spec.mass, 2.0e11);
        assert_eq!(spec.radius, 120.0);
        assert_eq!(spec.ports.len(), 1);
        assert!(spec.ports[0].is_valid());
        // PLAN-v0.2 §2.2 example capture gates.
        assert_eq!(spec.ports[0].max_distance, 0.5);
        assert_eq!(spec.ports[0].max_relative_speed, 1.5);
        assert_eq!(spec.ports[0].max_approach_angle_deg, 5.0);
        assert_eq!(spec.ports[0].dwell_time_s, 1.0);
    }

    #[test]
    fn station_is_kind_other_with_station_prefix_above_threshold() {
        let station = build_station_orbit(&test_planet(), &StationSpec::default());
        // No Kind::Station exists (closed kernel enum); Other + the
        // "Station " name prefix is the v0.2 discriminator.
        assert_eq!(station.kind, Kind::Other);
        assert_eq!(station.name, "Station Veyra");
        assert!(station.name.starts_with("Station "));
        assert!(station.mass >= MIN_GRAVITATING_MASS);
        assert_eq!(station.mass, 2.0e11);
        assert_eq!(station.radius, 120.0);
        assert_eq!(
            station.id,
            BodyId(0),
            "placeholder id for PhysicsWorld::add"
        );
    }

    #[test]
    fn station_orbit_is_bound_and_matches_vis_viva() {
        let planet = test_planet();
        let spec = StationSpec::default();
        let station = build_station_orbit(&planet, &spec);

        let r_vec = station.position - planet.position;
        let v_vec = station.velocity - planet.velocity;
        let r = r_vec.length();
        let design_a = spec.orbit_radius_radii * planet.radius;
        assert!(
            (r - design_a).abs() / design_a < 1.0e-12,
            "circular orbit r {r} vs design {design_a}"
        );
        // Vis-viva speed for the design semi-major axis.
        let expected_speed = (G * planet.mass * (2.0 / r - 1.0 / design_a)).sqrt();
        assert!(
            (v_vec.length() - expected_speed).abs() / expected_speed < 1.0e-9,
            "relative speed {} vs vis-viva {expected_speed}",
            v_vec.length()
        );
        // Bound: negative specific energy and recovered a in 3-4 radii.
        let energy = 0.5 * v_vec.length_squared() - G * planet.mass / r;
        assert!(energy < 0.0, "station orbit is unbound: energy {energy}");
        let (a, e) = recovered_orbit(&planet, &station);
        assert!((a - design_a).abs() / design_a < 1.0e-9, "recovered a {a}");
        assert!(e <= MAX_STATION_ECCENTRICITY, "recovered e {e}");
        // Prograde: angular momentum has a positive z-component.
        assert!(r_vec.cross(v_vec).z > 0.0, "station orbit is not prograde");
    }

    #[test]
    fn eccentric_station_orbit_stays_bound_and_within_band() {
        let planet = test_planet();
        let spec = StationSpec {
            orbit_radius_radii: 4.0,
            eccentricity: 0.01,
            inclination_deg: 5.0,
            mean_anomaly: PI, // apoapsis
            ..StationSpec::default()
        };
        let station = build_station_orbit(&planet, &spec);
        let r = (station.position - planet.position).length();
        let design_a = 4.0 * planet.radius;
        assert!(
            (r - design_a * 1.01).abs() / design_a < 1.0e-9,
            "apoapsis r {r} vs a(1+e) {}",
            design_a * 1.01
        );
        let (a, e) = recovered_orbit(&planet, &station);
        assert!((a - design_a).abs() / design_a < 1.0e-9, "recovered a {a}");
        assert!((e - 0.01).abs() < 1.0e-9, "recovered e {e}");
        assert!(
            (station.position - planet.position)
                .cross(station.velocity - planet.velocity)
                .z
                > 0.0
        );
    }

    #[test]
    fn custom_spec_values_are_respected() {
        let spec = StationSpec {
            orbit_radius_radii: 3.0,
            mass: 5.0e11,
            radius: 200.0,
            ..StationSpec::default()
        };
        let station = build_station_orbit(&test_planet(), &spec);
        assert_eq!(station.mass, 5.0e11);
        assert_eq!(station.radius, 200.0);
        let (a, _) = recovered_orbit(&test_planet(), &station);
        assert!((a - 3.0 * 2.4e5).abs() < 1.0, "recovered a {a}");
    }

    #[test]
    #[should_panic(expected = "orbit_radius_radii")]
    fn orbit_below_three_radii_is_rejected() {
        let spec = StationSpec {
            orbit_radius_radii: 2.5,
            ..StationSpec::default()
        };
        let _ = build_station_orbit(&test_planet(), &spec);
    }

    #[test]
    #[should_panic(expected = "eccentricity")]
    fn eccentricity_above_limit_is_rejected() {
        let spec = StationSpec {
            eccentricity: 0.02,
            ..StationSpec::default()
        };
        let _ = build_station_orbit(&test_planet(), &spec);
    }

    #[test]
    fn port_world_position_offset_magnitude() {
        let station = station_at_origin();
        let port = DockPort::default();
        let world_pos = port_world_position(&station, &port);
        // Identity frame (v0.2 attitude limitation): world offset is
        // exactly the local offset.
        assert_eq!(world_pos, station.position + port.local_offset);
        assert!(
            (world_pos.distance(station.position) - port.local_offset.length()).abs() < 1.0e-12
        );
        // 3-4-5 triangle offset: magnitude 130 m regardless of frame.
        let tilted = DockPort {
            local_offset: Vec3d::new(30.0, 40.0, 120.0),
            ..DockPort::default()
        };
        let pos = port_world_position(&station, &tilted);
        assert!((pos.distance(station.position) - 130.0).abs() < 1.0e-12);
        // ω = 0 in v0.2: port velocity is the station's velocity.
        assert_eq!(port_world_velocity(&station, &port), station.velocity);
    }

    /// Vessel placed exactly at the port, closing head-on at 1 m/s
    /// (inside all default gates) — the reference "ready" state that
    /// the rejection tests perturb one gate at a time.
    fn ready_vessel(station: &Body, port: &DockPort) -> (Vec3d, Vec3d) {
        (
            port_world_position(station, port),
            station.velocity - port.forward * 1.0,
        )
    }

    #[test]
    fn capture_ready_inside_all_gates() {
        let station = station_at_origin();
        let port = DockPort::default();
        let (pos, vel) = ready_vessel(&station, &port);
        let eval = port.evaluate_capture(&station, pos, vel);
        assert!(
            eval.distance_ok && eval.speed_ok && eval.angle_ok,
            "{eval:?}"
        );
        assert!(eval.ready);
        assert!(eval.distance.abs() < 1.0e-12, "distance {}", eval.distance);
        assert!((eval.relative_speed - 1.0).abs() < 1.0e-12);
        assert!(
            eval.approach_angle_deg.abs() < 1.0e-9,
            "angle {}",
            eval.approach_angle_deg
        );
        assert!(port.capture_ready(&station, pos, vel));
    }

    #[test]
    fn capture_rejects_outside_distance_only() {
        let station = station_at_origin();
        let port = DockPort::default();
        let (pos, vel) = ready_vessel(&station, &port);
        // 2× the distance gate, but speed and angle still perfect.
        let eval = port.evaluate_capture(&station, pos + Vec3d::X * (2.0 * port.max_distance), vel);
        assert!(
            !eval.distance_ok && eval.speed_ok && eval.angle_ok,
            "{eval:?}"
        );
        assert!(!eval.ready);
        assert!(!port.capture_ready(&station, pos + Vec3d::X * (2.0 * port.max_distance), vel));
    }

    #[test]
    fn capture_rejects_too_fast_only() {
        let station = station_at_origin();
        let port = DockPort::default();
        let (pos, _) = ready_vessel(&station, &port);
        // 2 m/s closing (PLAN §2.2 rejection case), head-on, at the port.
        let eval = port.evaluate_capture(&station, pos, station.velocity - port.forward * 2.0);
        assert!(
            eval.distance_ok && !eval.speed_ok && eval.angle_ok,
            "{eval:?}"
        );
        assert!(!eval.ready);
    }

    #[test]
    fn capture_rejects_wrong_approach_angle() {
        let station = station_at_origin();
        let port = DockPort::default();
        let (pos, _) = ready_vessel(&station, &port);
        // Leaving the station (velocity along +forward): 180° off.
        let eval = port.evaluate_capture(&station, pos, station.velocity + port.forward * 1.0);
        assert!(
            eval.distance_ok && eval.speed_ok && !eval.angle_ok,
            "{eval:?}"
        );
        assert!((eval.approach_angle_deg - 180.0).abs() < 1.0e-9);
        assert!(!eval.ready);
        // Purely lateral drift: 90° off the approach axis.
        let eval = port.evaluate_capture(&station, pos, station.velocity + port.up * 1.0);
        assert!(!eval.angle_ok && !eval.ready, "{eval:?}");
        assert!((eval.approach_angle_deg - 90.0).abs() < 1.0e-9);
    }

    #[test]
    fn capture_rejects_zero_relative_velocity() {
        let station = station_at_origin();
        let port = DockPort::default();
        // Co-moving with the station: speed and distance gates pass
        // but there is no approach direction, so the angle gate fails.
        let eval = port.evaluate_capture(
            &station,
            port_world_position(&station, &port),
            station.velocity,
        );
        assert!(
            eval.distance_ok && eval.speed_ok && !eval.angle_ok,
            "{eval:?}"
        );
        assert!(!eval.ready);
    }
}
