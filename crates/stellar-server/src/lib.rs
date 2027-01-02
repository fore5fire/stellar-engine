//! Headless dedicated-server skeleton (ADR-0009 D4/D5, PLAN-v0.3 Wave 3).
//!
//! This crate is the first, transport-free slice of `stellar-server`:
//! no Bevy, no render, no QUIC/WebTransport, no session manager, no
//! saves. It owns exactly one [`PhysicsWorld`] and advances it only
//! through [`Server::tick`], a caller-supplied fixed substep. Nothing
//! here reads a wall clock: `tick` advances simulated time by exactly
//! the `dt` it is given, so two runs fed the same seed and the same
//! input sequence produce bitwise-identical state regardless of when
//! or how fast they execute (same-binary, same-target scope, as in
//! ADR-0009 D3 / ADR-0007).
//!
//! ## World source (gap)
//!
//! The demo's system definition (`crates/stellar-demo/src/system.rs`,
//! `build_pocket_system`) is demo-only: it depends on `stellar-engine`
//! (and therefore Bevy), so a Bevy-free server cannot link it. The
//! shared, Bevy-free system-spec crate ADR-0009 D2/D5 calls for
//! (static system spec sent once over the reliable stream) does not
//! exist yet. Until it lands, this crate generates a minimal built-in
//! pocket world in [`build_pocket_world`]: 2 stars + 1 planet + 1 ship
//! (the ship is required for ship thrust intents to mean anything).
//! When a shared system-spec crate exists, `Server::new` should build
//! from it instead; the `tick` / input-log / snapshot surface below is
//! world-source-agnostic.
//!
//! ## Contacts (gap)
//!
//! The demo steps through `advance_with_contacts` (ADR-0006). This
//! skeleton uses plain [`PhysicsWorld::step`]: contact/attachment
//! policy for an authoritative server (merges, ship-vs-body handling,
//! reliable `ContactEvent` delivery) is not decided in this slice and
//! plain stepping keeps the input log a complete description of the
//! run. Replacing `step` with `step_with_contacts` is a follow-up
//! that must preserve the replay tests below.
//!
//! ## Input log and replay
//!
//! Every `tick` records one [`SubstepRecord`] holding the `dt` and
//! the *applied* inputs (valid ship targets only, magnitude clamped
//! to [`ServerConfig::max_thrust_accel`], last-wins per ship). The
//! log is therefore a sufficient description of the run:
//! [`Server::replay`] rebuilds a fresh server from the seed and
//! re-ticks the recorded records, landing on bitwise-identical
//! state. Raw, unvalidated input never enters the log, so replay
//! cannot diverge from the original run through clamping or
//! duplicate/invalid inputs.

pub mod access;
pub mod session;
pub mod tick;

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};
use stellar_physics::{Body, BodyId, G, Kind, PhysicsWorld, StepConfig, Vec3d, potential_energy};

/// Default fixed substep, seconds. Matches the demo's `SUBSTEP`
/// (`crates/stellar-demo/src/main.rs`). `tick` still takes `dt`
/// explicitly; this is only the default for [`ServerConfig`] and the
/// CLI.
pub const DEFAULT_DT: f64 = 1.0;

/// Default maximum ship thrust acceleration, m/s^2. Matches the
/// demo's `THRUST` (`crates/stellar-demo/src/intent.rs`).
pub const DEFAULT_MAX_THRUST_ACCEL: f64 = 3_000.0;

/// One ship thrust intent for one substep.
///
/// `thrust` is a desired *external acceleration* (m/s^2) in
/// barycentric coordinates, applied to the target body for exactly
/// this substep (ADR-0009 D2: a level, piecewise-constant over the
/// substeps it covers; the integrator consumes it after the step).
/// It is not a ship-local axis vector: attitude handling is a
/// client/presentation concern in v0.3, and the server applies only
/// the acceleration it is handed. Inputs targeting a non-ship or an
/// unknown [`BodyId`] are ignored, and magnitudes above
/// [`ServerConfig::max_thrust_accel`] are clamped, so a hostile or
/// buggy client cannot inject arbitrary acceleration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShipInput {
    pub body_id: BodyId,
    pub thrust: Vec3d,
}

/// One recorded substep: the `dt` actually stepped and the inputs
/// actually applied, in application order. Serialisable so a log can
/// be persisted for later replay (save/replay support in ADR-0009 D3
/// builds on this shape).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubstepRecord {
    pub dt: f64,
    pub inputs: Vec<ShipInput>,
}

/// An input log: one [`SubstepRecord`] per `tick`, in tick order.
/// The complete input-side description of a run (given the seed).
pub type InputLog = Vec<SubstepRecord>;

/// Server tuning. Deliberately transport-free: warp, tick rate, and
/// session limits are policy layered on top of this in later waves
/// (ADR-0009 D4), not properties of the simulation driver.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerConfig {
    /// Default substep for callers that use [`Server::run`]. `tick`
    /// itself always takes an explicit `dt`.
    pub dt: f64,
    /// Maximum magnitude of a ship thrust acceleration, m/s^2.
    pub max_thrust_accel: f64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            dt: DEFAULT_DT,
            max_thrust_accel: DEFAULT_MAX_THRUST_ACCEL,
        }
    }
}

/// The authoritative simulation host for one session (skeleton:
/// exactly one world, no networking, no lobby).
pub struct Server {
    world: PhysicsWorld,
    step_config: StepConfig,
    config: ServerConfig,
    input_log: InputLog,
}

impl Server {
    /// Build a server on the built-in pocket world for `seed`.
    pub fn new(seed: u64) -> Self {
        Self::with_config(seed, ServerConfig::default())
    }

    /// Build a server on the built-in pocket world for `seed` with
    /// custom tuning. Softening is derived from the built world
    /// (half the smallest body radius, as in the demo's
    /// `recommended_softening`), not taken from `config`.
    pub fn with_config(seed: u64, config: ServerConfig) -> Self {
        assert!(
            config.dt.is_finite() && config.dt > 0.0,
            "ServerConfig.dt must be finite and positive, got {}",
            config.dt
        );
        assert!(
            config.max_thrust_accel.is_finite() && config.max_thrust_accel > 0.0,
            "ServerConfig.max_thrust_accel must be finite and positive, got {}",
            config.max_thrust_accel
        );
        let world = build_pocket_world(seed);
        let softening = 0.5
            * world
                .bodies
                .iter()
                .map(|b| b.radius)
                .fold(f64::INFINITY, f64::min);
        Self {
            world,
            step_config: StepConfig {
                softening,
                ..Default::default()
            },
            config,
            input_log: Vec::new(),
        }
    }

    pub fn config(&self) -> ServerConfig {
        self.config
    }

    pub fn world(&self) -> &PhysicsWorld {
        &self.world
    }

    /// The single controllable ship's id, if the world has one.
    pub fn ship_id(&self) -> Option<BodyId> {
        self.world
            .bodies
            .iter()
            .find(|b| b.kind == Kind::Ship)
            .map(|b| b.id)
    }

    /// Advance exactly one fixed substep.
    ///
    /// Applies `inputs` (see [`ShipInput`] for validation/clamping),
    /// steps the world once by `dt`, and appends a [`SubstepRecord`]
    /// with the `dt` and applied inputs to the input log. Reads no
    /// wall clock; identical `(seed, dt, inputs)` sequences always
    /// produce identical state.
    ///
    /// # Panics
    ///
    /// Panics if `dt` is not finite and positive.
    pub fn tick(&mut self, dt: f64, inputs: &[ShipInput]) {
        assert!(
            dt.is_finite() && dt > 0.0,
            "tick dt must be finite and positive, got {dt}"
        );
        let applied = self.validate_inputs(inputs);
        // Zero every ship's external acceleration first so a ship
        // with no input this substep (or an invalid input) starts
        // from exactly zero rather than any stale value, then apply
        // the validated set. The integrator consumes these after
        // the step, so this is belt-and-braces for direct world
        // mutation between ticks.
        for body in &mut self.world.bodies {
            if body.kind == Kind::Ship {
                body.external_accel = Vec3d::ZERO;
            }
        }
        for input in &applied {
            if let Some(body) = self.world.get_mut(input.body_id) {
                body.external_accel = input.thrust;
            }
        }
        self.world.step(dt, &self.step_config);
        self.input_log.push(SubstepRecord {
            dt,
            inputs: applied,
        });
    }

    /// Run `ticks` substeps at this server's configured default `dt`,
    /// calling `inputs` with the 0-based tick index to obtain each
    /// substep's inputs. Convenience for headless drivers (the CLI);
    /// equivalent to looping [`Server::tick`].
    pub fn run(&mut self, ticks: u64, mut inputs: impl FnMut(u64) -> Vec<ShipInput>) {
        for index in 0..ticks {
            let dt = self.config.dt;
            self.tick(dt, &inputs(index));
        }
    }

    /// Filter/clamp/deduplicate raw inputs into the set actually
    /// applied (and logged). Order is first-occurrence order; a
    /// repeated target keeps its last value (latest-wins, ADR-0009 D2).
    fn validate_inputs(&self, inputs: &[ShipInput]) -> Vec<ShipInput> {
        let mut applied: Vec<ShipInput> = Vec::new();
        for input in inputs {
            if !input.thrust.x.is_finite()
                || !input.thrust.y.is_finite()
                || !input.thrust.z.is_finite()
            {
                continue;
            }
            let Some(body) = self.world.get(input.body_id) else {
                continue;
            };
            if body.kind != Kind::Ship {
                continue;
            }
            let thrust = clamp_accel(input.thrust, self.config.max_thrust_accel);
            match applied.iter_mut().find(|a| a.body_id == input.body_id) {
                Some(existing) => existing.thrust = thrust,
                None => applied.push(ShipInput {
                    body_id: input.body_id,
                    thrust,
                }),
            }
        }
        applied
    }

    /// The recorded input log, in tick order. Feed it to
    /// [`Server::replay`] (with the same seed and config) to rebuild
    /// this run bitwise.
    pub fn input_log(&self) -> &[SubstepRecord] {
        &self.input_log
    }

    /// Rebuild a run from its seed and input log: construct a fresh
    /// server and re-tick every recorded record. With the default
    /// config this reproduces the original run's final state
    /// bitwise; use [`Server::replay_with_config`] if the original
    /// used custom tuning.
    pub fn replay(seed: u64, log: &[SubstepRecord]) -> Self {
        Self::replay_with_config(seed, ServerConfig::default(), log)
    }

    /// [`Server::replay`] with an explicit config matching the
    /// original run's.
    pub fn replay_with_config(seed: u64, config: ServerConfig, log: &[SubstepRecord]) -> Self {
        let mut server = Self::with_config(seed, config);
        for record in log {
            server.tick(record.dt, &record.inputs);
        }
        server
    }

    /// Export the current world as a JSON snapshot via the physics
    /// state's own `Serialize` impl (unquantized f64, ADR-0007 save
    /// shape; the ADR-0007 envelope / `stellar-save` extraction is a
    /// later wave — this is a raw physics-state snapshot, not a
    /// wire snapshot and not a versioned save file).
    pub fn snapshot_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.world)
    }

    /// Total mechanical energy (kinetic + softened potential, J),
    /// computed from the physics state. Diagnostic only; thrust
    /// inputs change it, gravity alone (symplectic Yoshida-4) keeps
    /// it bounded.
    pub fn total_energy(&self) -> f64 {
        let kinetic: f64 = self.world.bodies.iter().map(Body::kinetic_energy).sum();
        kinetic + potential_energy(&self.world.bodies, self.step_config.softening)
    }

    pub fn body_count(&self) -> usize {
        self.world.bodies.len()
    }
}

fn clamp_accel(thrust: Vec3d, max: f64) -> Vec3d {
    let length = thrust.length();
    if length > max && length > 0.0 {
        thrust * (max / length)
    } else {
        thrust
    }
}

// ---------------------------------------------------------------------------
// Minimal built-in pocket world (gap: see crate docs).
//
// 2 stars in a binary orbit (total mass and 2 h period taken from the
// demo's Astraea/Vesper so the numbers are familiar), 1 circumbinary
// planet, 1 ship in a parking orbit about the planet. Only the
// planet's and ship's orbital phases depend on `seed`; masses,
// semi-major axes and eccentricities are fixed, so every seed gives a
// stable system of the same shape. Initial state comes from
// Keplerian elements, never hand-picked velocities.
// ---------------------------------------------------------------------------

const STAR_MASSES: [(f64, f64); 2] = [
    // (mass kg, radius m)
    (1.2e29, 6.0e6), // Astraea
    (3.0e28, 3.2e6), // Vesper
];
const STAR_NAMES: [&str; 2] = ["Astraea", "Vesper"];
const BINARY_PERIOD_S: f64 = 2.0 * 3600.0;
const BINARY_ECCENTRICITY: f64 = 0.15;
const PLANET_MASS: f64 = 8.0e23;
const PLANET_RADIUS: f64 = 2.4e5;
const PLANET_SEMI_MAJOR: f64 = 3.0e8;
const PLANET_ECCENTRICITY: f64 = 0.005;
const SHIP_MASS: f64 = 1.5e9;
const SHIP_RADIUS: f64 = 20.0;
const SHIP_ORBIT_RADII: f64 = 6.0;

/// Deterministic xorshift64* (same shape as the demo's RNG), used
/// only for orbital phases.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

/// Keplerian elements (semi-major axis, eccentricity, mean anomaly,
/// circular inclination fixed to the xy-plane) to a Cartesian state
/// in an inertial frame whose node line is the x-axis. Newton-solved
/// eccentric anomaly, 5 passes, starting from the mean anomaly.
fn keplerian_to_state(mu: f64, a: f64, e: f64, mean_anomaly: f64) -> (Vec3d, Vec3d) {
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
    (Vec3d::new(pos_x, pos_y, 0.0), Vec3d::new(vel_x, vel_y, 0.0))
}

fn semi_major_axis_for_period(m: f64, period_s: f64) -> f64 {
    (G * m * period_s * period_s / (4.0 * PI * PI)).cbrt()
}

fn make_body(
    name: &str,
    kind: Kind,
    mass: f64,
    radius: f64,
    position: Vec3d,
    velocity: Vec3d,
) -> Body {
    let mut body = Body::new(BodyId(0), name, kind, mass, radius);
    body.position = position;
    body.velocity = velocity;
    body
}

/// Build the server's minimal built-in pocket world: 2 stars + 1
/// planet + 1 ship, deterministic in `seed` (phases only).
pub fn build_pocket_world(seed: u64) -> PhysicsWorld {
    let mut rng = Rng::new(seed);
    let mut world = PhysicsWorld::new();
    let m_total: f64 = STAR_MASSES.iter().map(|(m, _)| m).sum();

    // Binary stars: relative Keplerian orbit about the COM, split by
    // mass ratio so total momentum is zero. Phase 0 = periapsis.
    let a_bin = semi_major_axis_for_period(m_total, BINARY_PERIOD_S);
    let (rel_pos, rel_vel) = keplerian_to_state(G * m_total, a_bin, BINARY_ECCENTRICITY, 0.0);
    for (i, (mass, radius)) in STAR_MASSES.iter().enumerate() {
        let fraction = if i == 0 {
            -(STAR_MASSES[1].0 / m_total)
        } else {
            STAR_MASSES[0].0 / m_total
        };
        world.add(make_body(
            STAR_NAMES[i],
            Kind::Star,
            *mass,
            *radius,
            rel_pos * fraction,
            rel_vel * fraction,
        ));
    }

    // Circumbinary planet (periapsis 2.985e8 m clears the binary
    // apastron ~2.71e8 m, as in the demo system).
    let planet_phase = rng.range(0.0, 2.0 * PI);
    let (planet_pos, planet_vel) = keplerian_to_state(
        G * m_total,
        PLANET_SEMI_MAJOR,
        PLANET_ECCENTRICITY,
        planet_phase,
    );
    world.add(make_body(
        "Veyra",
        Kind::Planet,
        PLANET_MASS,
        PLANET_RADIUS,
        planet_pos,
        planet_vel,
    ));

    // Ship in a circular parking orbit about the planet.
    let ship_phase = rng.range(0.0, 2.0 * PI);
    let (off_pos, off_vel) = keplerian_to_state(
        G * PLANET_MASS,
        PLANET_RADIUS * SHIP_ORBIT_RADII,
        0.0,
        ship_phase,
    );
    world.add(make_body(
        "Meridian",
        Kind::Ship,
        SHIP_MASS,
        SHIP_RADIUS,
        planet_pos + off_pos,
        planet_vel + off_vel,
    ));

    // Recentring: subtract the centre of mass from all positions.
    let com = world.centre_of_mass();
    for body in &mut world.bodies {
        body.position -= com;
    }
    world
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bitwise comparison of two worlds: every body field that can
    /// affect future evolution, compared by `to_bits` (not `==` on
    /// f64, which would accept -0.0/0.0 and mask NaN differences).
    fn assert_worlds_bitwise_equal(a: &PhysicsWorld, b: &PhysicsWorld) {
        assert_eq!(a.bodies.len(), b.bodies.len(), "body count");
        assert_eq!(a.step_count, b.step_count, "step_count");
        assert_eq!(
            a.sim_time_s.to_bits(),
            b.sim_time_s.to_bits(),
            "sim_time_s bits"
        );
        for (x, y) in a.bodies.iter().zip(b.bodies.iter()) {
            assert_eq!(x.id, y.id, "id");
            assert_eq!(x.name, y.name, "name");
            assert_eq!(x.kind, y.kind, "kind");
            assert_eq!(x.mass.to_bits(), y.mass.to_bits(), "{} mass", x.name);
            assert_eq!(x.radius.to_bits(), y.radius.to_bits(), "{} radius", x.name);
            for (label, p, q) in [
                ("position", x.position, y.position),
                ("velocity", x.velocity, y.velocity),
                ("external_accel", x.external_accel, y.external_accel),
            ] {
                assert_eq!(p.x.to_bits(), q.x.to_bits(), "{} {label}.x", x.name);
                assert_eq!(p.y.to_bits(), q.y.to_bits(), "{} {label}.y", x.name);
                assert_eq!(p.z.to_bits(), q.z.to_bits(), "{} {label}.z", x.name);
            }
        }
    }

    /// Scripted thrust: +Z 100 m/s^2 on even ticks, -X 50 m/s^2 on
    /// ticks divisible by 3, nothing otherwise. Deterministic and
    /// exercises both gravity and thrust.
    fn scripted_inputs(server: &Server, tick: u64) -> Vec<ShipInput> {
        let Some(ship_id) = server.ship_id() else {
            return Vec::new();
        };
        if tick.is_multiple_of(3) {
            vec![ShipInput {
                body_id: ship_id,
                thrust: Vec3d::new(-50.0, 0.0, 0.0),
            }]
        } else if tick.is_multiple_of(2) {
            vec![ShipInput {
                body_id: ship_id,
                thrust: Vec3d::new(0.0, 0.0, 100.0),
            }]
        } else {
            Vec::new()
        }
    }

    fn run_scripted(seed: u64, ticks: u64) -> Server {
        let mut server = Server::new(seed);
        for tick in 0..ticks {
            let inputs = scripted_inputs(&server, tick);
            server.tick(DEFAULT_DT, &inputs);
        }
        server
    }

    #[test]
    fn pocket_world_has_two_stars_one_planet_one_ship() {
        let world = build_pocket_world(42);
        assert_eq!(world.bodies.len(), 4);
        let count = |kind: Kind| world.bodies.iter().filter(|b| b.kind == kind).count();
        assert_eq!(count(Kind::Star), 2);
        assert_eq!(count(Kind::Planet), 1);
        assert_eq!(count(Kind::Ship), 1);
        // No initial overlaps, and the seed only perturbs phases.
        for i in 0..world.bodies.len() {
            for j in (i + 1)..world.bodies.len() {
                let d = world.bodies[i].position.distance(world.bodies[j].position);
                assert!(
                    d > world.bodies[i].radius + world.bodies[j].radius,
                    "{} and {} overlap",
                    world.bodies[i].name,
                    world.bodies[j].name
                );
            }
        }
        assert_eq!(
            build_pocket_world(42).bodies[1].position,
            build_pocket_world(42).bodies[1].position,
            "same seed must rebuild identical state"
        );
    }

    #[test]
    fn replay_determinism_100_ticks() {
        // Run 100 ticks with scripted thrust, then reload the input
        // log into a fresh server and require bitwise-identical
        // state (positions, velocities, step count, sim time).
        let original = run_scripted(42, 100);
        assert_eq!(original.input_log().len(), 100);
        assert_eq!(original.world().step_count, 100);

        let replayed = Server::replay(42, original.input_log());
        assert_worlds_bitwise_equal(original.world(), replayed.world());
        // The replay re-records the same (already applied) inputs.
        assert_eq!(replayed.input_log(), original.input_log());
        assert_eq!(
            replayed.snapshot_json().unwrap(),
            original.snapshot_json().unwrap(),
            "snapshot export must match for identical runs"
        );
        assert_eq!(
            replayed.total_energy().to_bits(),
            original.total_energy().to_bits()
        );
    }

    #[test]
    fn fixed_step_advances_by_supplied_dt_not_wall_clock() {
        // `tick` takes its dt from the caller only: ten ticks of
        // dt = 2.5 advance sim_time_s by exactly 25.0 and step_count
        // by 10, no matter how long the calls take in wall time.
        let mut server = Server::new(7);
        for _ in 0..10 {
            server.tick(2.5, &[]);
        }
        assert_eq!(server.world().step_count, 10);
        assert_eq!(server.world().sim_time_s.to_bits(), 25.0f64.to_bits());
        assert_eq!(server.input_log().len(), 10);
        assert!(server.input_log().iter().all(|r| r.dt == 2.5));

        // Same seed, same dt sequence, same (empty) inputs, run
        // separately: identical state. Timing of the two runs is
        // irrelevant because no wall clock enters `tick`.
        let mut again = Server::new(7);
        for _ in 0..10 {
            again.tick(2.5, &[]);
        }
        let mut independent = Server::new(7);
        for _ in 0..10 {
            independent.tick(2.5, &[]);
        }
        assert_worlds_bitwise_equal(again.world(), independent.world());
    }

    #[test]
    fn thrust_changes_state_and_zero_input_does_not() {
        let mut thrusting = Server::new(42);
        let ship = thrusting.ship_id().unwrap();
        let before = thrusting.world().get(ship).unwrap().velocity;
        thrusting.tick(
            1.0,
            &[ShipInput {
                body_id: ship,
                thrust: Vec3d::new(100.0, 0.0, 0.0),
            }],
        );
        let after = thrusting.world().get(ship).unwrap().velocity;
        assert!(
            (after.x - before.x).abs() > 90.0,
            "thrust should change velocity by ~a*dt, {before} -> {after}"
        );
        // external_accel is consumed by the integrator.
        assert_eq!(
            thrusting.world().get(ship).unwrap().external_accel,
            Vec3d::ZERO
        );

        // A thrust-free tick is not a no-op (gravity acts), but the
        // input log records an empty input set.
        let mut idle = Server::new(42);
        idle.tick(1.0, &[]);
        assert_eq!(idle.input_log().last().unwrap().inputs.len(), 0);
    }

    #[test]
    fn invalid_and_over_limit_inputs_are_filtered_and_clamped() {
        let mut server = Server::new(42);
        let ship = server.ship_id().unwrap();
        let planet = server
            .world()
            .bodies
            .iter()
            .find(|b| b.kind == Kind::Planet)
            .unwrap()
            .id;
        server.tick(
            1.0,
            &[
                ShipInput {
                    body_id: BodyId(999_999),
                    thrust: Vec3d::new(100.0, 0.0, 0.0),
                },
                ShipInput {
                    body_id: planet,
                    thrust: Vec3d::new(100.0, 0.0, 0.0),
                },
                ShipInput {
                    body_id: ship,
                    thrust: Vec3d::new(f64::NAN, 0.0, 0.0),
                },
                // Over the limit, and a second entry for the same
                // ship: last wins, clamped to the limit.
                ShipInput {
                    body_id: ship,
                    thrust: Vec3d::new(1.0e9, 0.0, 0.0),
                },
                ShipInput {
                    body_id: ship,
                    thrust: Vec3d::new(0.0, 0.0, 2.0 * DEFAULT_MAX_THRUST_ACCEL),
                },
            ],
        );
        let recorded = &server.input_log()[0].inputs;
        assert_eq!(recorded.len(), 1, "only the ship's last input survives");
        assert_eq!(recorded[0].body_id, ship);
        assert!(
            (recorded[0].thrust.length() - DEFAULT_MAX_THRUST_ACCEL).abs() < 1e-6,
            "clamped thrust: {:?}",
            recorded[0].thrust
        );
        // Replay of the filtered log still reproduces the run.
        let replayed = Server::replay(42, server.input_log());
        assert_worlds_bitwise_equal(server.world(), replayed.world());
    }

    #[test]
    fn snapshot_export_round_trips_through_physics_state() {
        let mut server = Server::new(42);
        for tick in 0..20 {
            let inputs = scripted_inputs(&server, tick);
            server.tick(DEFAULT_DT, &inputs);
        }
        let json = server.snapshot_json().expect("serialize world");
        let restored: PhysicsWorld = serde_json::from_str(&json).expect("deserialize snapshot");
        assert_worlds_bitwise_equal(server.world(), &restored);
        assert!(server.total_energy().is_finite());
    }
}
