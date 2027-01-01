//! Pocket solar system definition: a pure, deterministic builder.
//!
//! All initial state is derived from Keplerian elements (semi-major axis,
//! eccentricity, inclination, mean anomaly) converted to Cartesian state
//! vectors — never hand-picked velocities. The only randomness is a
//! xorshift64 generator seeded with 42, so the system is bit-for-bit
//! reproducible. See `docs/demo-system.md` for the design spec.
//!
//! Note on the binary: the spec lists a separation of 3.0e7 m *and* a
//! period of ~2 h at the given stellar masses (1.2e29 + 3.0e28 kg).
//! Kepler's third law makes those two mutually inconsistent (3.0e7 m
//! would give a ~5.4-minute period), so the semi-major axis is derived
//! from the 2 h period — the requirement the tests enforce. For the
//! total mass 1.5e29 kg that gives a ≈ 2.36e8 m, periapsis
//! a*(1 - e) ≈ 2.01e8 m and apastron a*(1 + e) ≈ 2.71e8 m at e = 0.15.
//! Every planet's periapsis is therefore placed outside the binary
//! apastron plus a 2.5e7 m margin (enforced by
//! `planet_periapsides_clear_of_binary_apastron`).

use std::f64::consts::PI;

use stellar_engine::physics::{Body, BodyId, G, Kind, PhysicsWorld, Vec3d};

/// Fixed RNG seed for the whole system (docs/demo-system.md).
const SEED: u64 = 42;

/// Target binary period, seconds.
const BINARY_PERIOD_S: f64 = 2.0 * 3600.0;

/// Minimum gravitating-body mass: the n-body threshold (PLAN.md / spec).
pub const MIN_GRAVITATING_MASS: f64 = 1.0e9;

// ---------------------------------------------------------------------------
// Asteroid-belt distribution (docs/research/belts.md): truncated-Gaussian
// radial profile, Rayleigh eccentricity / inclination with a uniform node,
// and a q = 3.5 power-law size distribution. Physical masses are derived
// from radius via `mass_from_radius`, never drawn independently.
// ---------------------------------------------------------------------------

const BELT_COUNT: usize = 200;
const BELT_A_MIN: f64 = 4.20e8;
const BELT_A_MAX: f64 = 4.60e8;
const BELT_A_PEAK: f64 = 4.42e8;
const BELT_SIGMA_A: f64 = 1.2e7;
const BELT_SIGMA_E: f64 = 0.011;
const BELT_E_MAX: f64 = 0.03;
const BELT_SIGMA_I_DEG: f64 = 1.6;
const BELT_I_MAX_DEG: f64 = 6.0;
/// Containment (belts.md §2.2): periapsis above Ondine's apastron
/// (3.99e8 m) + 0.5 mutual Hill radius, apastron below Corvina's
/// periapsis (4.704e8 m) - 0.5 mutual Hill radius. Enforced by
/// rejection, never by clipping.
const BELT_PERIAPSIS_MIN: f64 = 4.10e8;
const BELT_APOAPSIS_MAX: f64 = 4.69e8;
const BELT_R_MIN: f64 = 1.5e3;
const BELT_R_MAX: f64 = 6.0e3;
const BELT_SIZE_POWER_LAW_Q: f64 = 3.5;
const BELT_DENSITY_MIN: f64 = 1200.0;
const BELT_DENSITY_MAX: f64 = 2000.0;

// ---------------------------------------------------------------------------
// Deterministic RNG: xorshift64* (no external crates).
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // xorshift state must never be zero.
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

    /// Uniform in [0, 1).
    fn next_f64(&mut self) -> f64 {
        // Top 53 bits -> [0, 1).
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in [lo, hi).
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    /// Log-uniform in [lo, hi].
    #[allow(dead_code)] // Kept for future log-uniform draws; belt sizes are power-law now.
    fn range_log(&mut self, lo: f64, hi: f64) -> f64 {
        (lo.ln() + (hi.ln() - lo.ln()) * self.next_f64()).exp()
    }

    /// Rayleigh-distributed value with parameter `sigma`
    /// (belts.md §4): `x = sigma * sqrt(-2 ln u)`, `u ~ U(0, 1]`.
    /// Using `1 - next_f64()` keeps `u` in (0, 1], so `ln u` is finite
    /// and the result is finite even when `next_f64()` returns 0.
    fn rayleigh(&mut self, sigma: f64) -> f64 {
        let u = 1.0 - self.next_f64();
        sigma * (-2.0 * u.ln()).sqrt()
    }

    /// Truncated Gaussian on `[lo, hi]` by rejection sampling from a
    /// uniform proposal (belts.md §2.2): a candidate is accepted with
    /// probability `exp(-(x - mean)^2 / (2 sigma^2))`. Rejection, not
    /// clipping, so no mass piles up at either bound. Acceptance is
    /// >= ~0.19 on the belt band, so this terminates quickly.
    fn truncated_gaussian(&mut self, mean: f64, sigma: f64, lo: f64, hi: f64) -> f64 {
        loop {
            let candidate = self.range(lo, hi);
            let accept_prob = (-(candidate - mean).powi(2) / (2.0 * sigma * sigma)).exp();
            if self.next_f64() < accept_prob {
                return candidate;
            }
        }
    }

    /// Power-law distributed value on `[r_min, r_max]` with differential
    /// exponent `q` (belts.md §3.1), by inverse CDF:
    /// `r = [r_min^(1-q) + u (r_max^(1-q) - r_min^(1-q))]^(1/(1-q))`.
    fn power_law(&mut self, r_min: f64, r_max: f64, q: f64) -> f64 {
        debug_assert!(q != 1.0, "power_law inverse CDF requires q != 1");
        let exponent = 1.0 / (1.0 - q);
        let lo = r_min.powf(1.0 - q);
        let hi = r_max.powf(1.0 - q);
        (lo + self.next_f64() * (hi - lo)).powf(exponent)
    }
}

// ---------------------------------------------------------------------------
// Keplerian elements -> Cartesian state vector.
// ---------------------------------------------------------------------------

/// Convert Keplerian elements to a position/velocity pair in an inertial
/// frame whose node line is the x-axis and whose orbital plane is rotated
/// by `incl` about x. The orbit is bound to a central mass `mu` (G*m).
///
/// `mean_anomaly` (phase) is measured from periapsis. The eccentric
/// anomaly is solved by Newton iteration (5 passes, starting from M).
/// Returns `(position, velocity)`.
fn keplerian_to_state(mu: f64, a: f64, e: f64, incl: f64, mean_anomaly: f64) -> (Vec3d, Vec3d) {
    keplerian_to_state_with_node(mu, a, e, incl, 0.0, mean_anomaly)
}

/// Like [`keplerian_to_state`], but the orbital plane is additionally
/// rotated by the longitude of the ascending node `node` (Omega) about
/// the z-axis. `node == 0` reproduces the old x-axis node line exactly,
/// so all pre-existing callers keep their states. The belt needs a
/// varying node (belts.md §4.1): with Omega = 0 every orbit shares one
/// node line and the belt is a single tilted ring, not a torus.
fn keplerian_to_state_with_node(
    mu: f64,
    a: f64,
    e: f64,
    incl: f64,
    node: f64,
    mean_anomaly: f64,
) -> (Vec3d, Vec3d) {
    // Solve Kepler's equation M = E - e*sin(E).
    let mut eccentric_anomaly = mean_anomaly;
    for _ in 0..5 {
        eccentric_anomaly -= (eccentric_anomaly - e * eccentric_anomaly.sin() - mean_anomaly)
            / (1.0 - e * eccentric_anomaly.cos());
    }
    let cos_e = eccentric_anomaly.cos();
    let sin_e = eccentric_anomaly.sin();
    let sqrt_1me2 = (1.0 - e * e).sqrt();
    let r = a * (1.0 - e * cos_e);

    // Perifocal coordinates: x toward periapsis, y in orbital plane.
    let true_anomaly = (sqrt_1me2 * sin_e).atan2(cos_e - e);
    let (pos_x, pos_y) = (r * true_anomaly.cos(), r * true_anomaly.sin());

    // v = sqrt(mu*a)/r * (-sin E, sqrt(1-e^2) cos E) in perifocal coords.
    let scale = (mu * a).sqrt() / r;
    let (vel_x, vel_y) = (-scale * sin_e, scale * sqrt_1me2 * cos_e);

    // Rotate by inclination about the x-axis (the node line), then by
    // the node longitude about z.
    let (cos_i, sin_i) = (incl.cos(), incl.sin());
    let (pos_x, pos_y, pos_z) = (pos_x, pos_y * cos_i, pos_y * sin_i);
    let (vel_x, vel_y, vel_z) = (vel_x, vel_y * cos_i, vel_y * sin_i);
    let (cos_o, sin_o) = (node.cos(), node.sin());
    (
        Vec3d::new(
            pos_x * cos_o - pos_y * sin_o,
            pos_x * sin_o + pos_y * cos_o,
            pos_z,
        ),
        Vec3d::new(
            vel_x * cos_o - vel_y * sin_o,
            vel_x * sin_o + vel_y * cos_o,
            vel_z,
        ),
    )
}

/// Semi-major axis giving period `period_s` about central mass `m`.
fn semi_major_axis_for_period(m: f64, period_s: f64) -> f64 {
    (G * m * period_s * period_s / (4.0 * PI * PI)).cbrt()
}

/// Orbital period for semi-major axis `a` about central mass `m`.
/// Used by tests; kept next to `semi_major_axis_for_period` for symmetry.
#[allow(dead_code)]
fn period_for_semi_major_axis(m: f64, a: f64) -> f64 {
    2.0 * PI * (a.powi(3) / (G * m)).sqrt()
}

/// Density-based mass for a spherical body of radius `r` and bulk density
/// `rho` (kg/m^3), floored at the gravitating threshold.
fn mass_from_radius(radius: f64, rho: f64) -> f64 {
    (4.0 / 3.0 * PI * radius.powi(3) * rho).max(MIN_GRAVITATING_MASS)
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

// ---------------------------------------------------------------------------
// Planet table: name, a (m), e, inclination (deg), radius (m), mass (kg),
// moon count, mean-anomaly phase (rad). Composition per docs/demo-system.md:
// rocky inner pair, gas giant, ice giant, desert world, outer cold world.
// ---------------------------------------------------------------------------

struct PlanetSpec {
    name: &'static str,
    a: f64,
    e: f64,
    incl_deg: f64,
    radius: f64,
    mass: f64,
    moons: usize,
    phase: f64,
}

const PLANETS: &[PlanetSpec] = &[
    // Periapsides a*(1-e): 2.985e8, 3.610e8, 4.704e8, 5.700e8, 7.104e8,
    // 8.730e8 m — all outside the binary apastron (2.714e8 m) + 2.5e7 m.
    PlanetSpec {
        name: "Veyra",
        a: 3.00e8,
        e: 0.005,
        incl_deg: 1.0,
        radius: 2.4e5,
        mass: 8.0e23,
        moons: 1,
        phase: 2.6,
    },
    PlanetSpec {
        name: "Ondine",
        a: 3.80e8,
        e: 0.05,
        incl_deg: -2.0,
        radius: 3.0e5,
        mass: 2.0e24,
        moons: 0,
        phase: 0.4,
    },
    PlanetSpec {
        name: "Corvina",
        a: 4.80e8,
        e: 0.02,
        incl_deg: 0.5,
        radius: 8.0e5,
        mass: 5.0e25,
        moons: 4,
        phase: 4.6,
    },
    PlanetSpec {
        name: "Thalia",
        a: 6.00e8,
        e: 0.05,
        incl_deg: 2.5,
        radius: 6.5e5,
        mass: 2.0e25,
        moons: 2,
        phase: 1.7,
    },
    PlanetSpec {
        name: "Kestrel",
        a: 7.40e8,
        e: 0.04,
        incl_deg: -1.5,
        radius: 3.5e5,
        mass: 6.0e24,
        moons: 2,
        phase: 5.9,
    },
    PlanetSpec {
        name: "Sirocco",
        a: 9.00e8,
        e: 0.03,
        incl_deg: 3.0,
        radius: 4.5e5,
        mass: 1.2e25,
        moons: 3,
        phase: 3.1,
    },
];

/// The binary stars: (name, mass kg, radius m).
const STARS: &[(&str, f64, f64)] = &[("Astraea", 1.2e29, 6.0e6), ("Vesper", 3.0e28, 3.2e6)];

const BINARY_ECCENTRICITY: f64 = 0.15;

/// Ship parking-orbit distance in units of the innermost planet's radius.
/// 6.0 (not 2.5) so the parking planet subtends ~22 deg instead of
/// ~44 deg and reads as a shaded sphere with a terminator in the
/// opening frame rather than filling the vertical FOV.
const SHIP_ORBIT_RADII: f64 = 6.0;

/// Build the full pocket solar system. Deterministic (seed 42).
pub fn build_pocket_system() -> PhysicsWorld {
    let mut rng = Rng::new(SEED);
    let mut world = PhysicsWorld::new();

    let (star1_name, m1, r1) = STARS[0];
    let (star2_name, m2, r2) = STARS[1];
    let m_stars = m1 + m2;

    // -- Binary stars: relative Keplerian orbit about the COM, split by
    //    mass ratio so total momentum is exactly zero. Phase 0 = periapsis.
    let a_bin = semi_major_axis_for_period(m_stars, BINARY_PERIOD_S);
    let (rel_pos, rel_vel) = keplerian_to_state(G * m_stars, a_bin, BINARY_ECCENTRICITY, 0.0, 0.0);
    world.add(make_body(
        star1_name,
        Kind::Star,
        m1,
        r1,
        rel_pos * (-(m2 / m_stars)),
        rel_vel * (-(m2 / m_stars)),
    ));
    world.add(make_body(
        star2_name,
        Kind::Star,
        m2,
        r2,
        rel_pos * (m1 / m_stars),
        rel_vel * (m1 / m_stars),
    ));

    // -- Planets (circumbinary, about the stellar barycentre), then moons
    //    and the ship as Keplerian offsets about their parent planet.
    let mut planet_states: Vec<(Vec3d, Vec3d)> = Vec::with_capacity(PLANETS.len());
    for spec in PLANETS {
        let (pos, vel) = keplerian_to_state(
            G * m_stars,
            spec.a,
            spec.e,
            spec.incl_deg.to_radians(),
            spec.phase,
        );
        planet_states.push((pos, vel));
        world.add(make_body(
            spec.name,
            Kind::Planet,
            spec.mass,
            spec.radius,
            pos,
            vel,
        ));
    }

    for (spec, (planet_pos, planet_vel)) in PLANETS.iter().zip(planet_states.iter()) {
        for k in 0..spec.moons {
            // Distance 3.6-8 planetary radii (floor keeps every moon
            // orbit > 3.5 radii, clear of the planet's Roche/overlap
            // zone), prograde circular orbit.
            let dist = spec.radius * rng.range(3.6, 8.0);
            // Phases spaced around the orbit so moons never start stacked.
            let phase = (k as f64) * 2.0 * PI / spec.moons as f64 + rng.range(-0.3, 0.3);
            let incl = rng.range(-5.0, 5.0).to_radians();
            let (off_pos, off_vel) = keplerian_to_state(G * spec.mass, dist, 0.0, incl, phase);
            let radius = if spec.moons == 4 && k == 0 {
                // Gas giant's large, tidally locked moon.
                9.0e4
            } else {
                rng.range(4.0e4, 8.0e4)
            };
            let mass = mass_from_radius(radius, rng.range(1200.0, 2000.0));
            world.add(make_body(
                &format!("{} {}", spec.name, roman(k + 1)),
                Kind::Moon,
                mass,
                radius,
                *planet_pos + off_pos,
                *planet_vel + off_vel,
            ));
        }
    }

    // -- Ship: parking orbit about the innermost planet.
    {
        let inner = &PLANETS[0];
        let (planet_pos, planet_vel) = &planet_states[0];
        let dist = inner.radius * SHIP_ORBIT_RADII;
        let (off_pos, off_vel) = keplerian_to_state(G * inner.mass, dist, 0.0, 0.0, 0.9);
        world.add(make_body(
            "Meridian",
            Kind::Ship,
            1.5e9,
            20.0,
            *planet_pos + off_pos,
            *planet_vel + off_vel,
        ));
    }

    // -- Asteroid belt between the 2nd and 3rd planets (Ondine apastron
    //    3.99e8 m, Corvina periapsis 4.70e8 m), per docs/research/belts.md:
    //    truncated-Gaussian `a` peaked at BELT_A_PEAK, Rayleigh `e` and
    //    unsigned `i` with a uniform node, q = 3.5 power-law radii, and
    //    masses derived from radius. Containment (periapsis above
    //    BELT_PERIAPSIS_MIN, apastron below BELT_APOAPSIS_MAX, e <=
    //    BELT_E_MAX) is enforced by rejection, never by clipping.
    //
    //    A dedicated RNG stream (seed derived from SEED, belts.md §7
    //    sub-seed rule) keeps the planet/moon/dwarf/comet draws on the
    //    main stream bit-identical to before this upgrade: the belt is
    //    the only population whose draw count changed, and isolating it
    //    means that change cannot perturb any other body.
    let mut belt_rng = Rng::new(SEED ^ 0x9E37_79B9_7F4A_7C15);
    for i in 0..BELT_COUNT {
        // Draw order per belts.md §7: a, e, i, Omega, phase, radius, rho.
        // `a` and `e` are rejection-sampled jointly for containment:
        // redraw `e` (up to 100 tries) for a given `a`, then redraw `a`.
        let (a, e) = {
            let mut accepted = None;
            for _ in 0..10_000 {
                let a_candidate =
                    belt_rng.truncated_gaussian(BELT_A_PEAK, BELT_SIGMA_A, BELT_A_MIN, BELT_A_MAX);
                for _ in 0..100 {
                    let e_candidate = belt_rng.rayleigh(BELT_SIGMA_E);
                    if e_candidate <= BELT_E_MAX
                        && a_candidate * (1.0 - e_candidate) > BELT_PERIAPSIS_MIN
                        && a_candidate * (1.0 + e_candidate) < BELT_APOAPSIS_MAX
                    {
                        accepted = Some((a_candidate, e_candidate));
                        break;
                    }
                }
                if accepted.is_some() {
                    break;
                }
            }
            accepted.expect("belt a/e rejection sampling failed to converge")
        };
        let incl = loop {
            let candidate = belt_rng.rayleigh(BELT_SIGMA_I_DEG.to_radians());
            if candidate <= BELT_I_MAX_DEG.to_radians() {
                break candidate;
            }
        };
        let node = belt_rng.range(0.0, 2.0 * PI);
        let phase = belt_rng.range(0.0, 2.0 * PI);
        let (pos, vel) = keplerian_to_state_with_node(G * m_stars, a, e, incl, node, phase);
        let radius = belt_rng.power_law(BELT_R_MIN, BELT_R_MAX, BELT_SIZE_POWER_LAW_Q);
        let mass = mass_from_radius(radius, belt_rng.range(BELT_DENSITY_MIN, BELT_DENSITY_MAX));
        world.add(make_body(
            &format!("Asteroid {:03}", i + 1),
            Kind::Asteroid,
            mass,
            radius,
            pos,
            vel,
        ));
    }

    // -- Dwarf planets: 20 in a Kuiper-like belt, 5 scattered eccentric.
    //    All semi-major axes in 5.5e8..9.5e8 m and every periapsis
    //    >= 3.85e8 m (well outside the binary apastron, 2.71e8 m).
    for i in 0..25 {
        let (a, e) = if i < 20 {
            (rng.range(5.5e8, 8.0e8), rng.range(0.0, 0.08))
        } else {
            (rng.range(7.0e8, 9.5e8), rng.range(0.25, 0.45))
        };
        let incl = rng.range(-5.0, 5.0).to_radians();
        let phase = rng.range(0.0, 2.0 * PI);
        let (pos, vel) = keplerian_to_state(G * m_stars, a, e, incl, phase);
        let radius = rng.range(1.5e4, 6.0e4);
        let mass = mass_from_radius(radius, rng.range(1200.0, 2000.0));
        world.add(make_body(
            &format!("Dwarf {:02}", i + 1),
            Kind::DwarfPlanet,
            mass,
            radius,
            pos,
            vel,
        ));
    }

    // -- Comets: perihelion >= 3.0e8 m (outside the binary apastron,
    //    2.71e8 m), aphelion >= 6.0e8 m. a and e are derived from the
    //    chosen perihelion and aphelion distances so both bounds hold
    //    by construction.
    for i in 0..8 {
        let peri = rng.range(3.0e8, 4.5e8);
        let aph = rng.range(6.0e8, 1.1e9);
        let a = 0.5 * (peri + aph);
        let e = (aph - peri) / (aph + peri);
        let incl = rng.range(-8.0, 8.0).to_radians();
        let phase = rng.range(0.0, 2.0 * PI);
        let (pos, vel) = keplerian_to_state(G * m_stars, a, e, incl, phase);
        let radius = rng.range(3.0e3, 1.2e4);
        let mass = mass_from_radius(radius, rng.range(800.0, 1500.0));
        world.add(make_body(
            &format!("Comet {:02}", i + 1),
            Kind::Comet,
            mass,
            radius,
            pos,
            vel,
        ));
    }

    // -- Guard: no two bodies may start overlapping. Rotating a body's
    //    position and velocity together about the z-axis is a phase shift
    //    of its Keplerian orbit (same a, e, energy), so this preserves
    //    every orbit's shape while separating it deterministically.
    //    Planets, moons, and the ship are placed geometrically clear of
    //    their parents and are never rotated; only free-orbiting bodies
    //    (asteroids, dwarfs, comets) can collide with the stars at t=0.
    deoverlap(&mut world);

    // -- Recentring: subtract the centre of mass from all positions.
    //    Velocities are already (near-)zero-momentum by construction.
    let com = world.centre_of_mass();
    for body in &mut world.bodies {
        body.position -= com;
    }

    // Total momentum must be small relative to total mass x characteristic
    // speed (the largest body speed, from the binary).
    let total_mass: f64 = world.bodies.iter().map(|b| b.mass).sum();
    let momentum: Vec3d = world.bodies.iter().map(|b| b.velocity * b.mass).sum();
    let v_char = world
        .bodies
        .iter()
        .map(|b| b.velocity.length())
        .fold(0.0f64, f64::max);
    assert!(
        momentum.length() < 1.0e-3 * total_mass * v_char,
        "total momentum {momentum:?} too large vs {total_mass} x {v_char}"
    );

    world
}

/// Deterministically separate any initially-overlapping pairs by rotating
/// the smaller of the two bodies (asteroid/dwarf/comet only) about the
/// z-axis. Bounded; returns once a full pass finds no overlaps.
fn deoverlap(world: &mut PhysicsWorld) {
    let rotatable = |kind: Kind| matches!(kind, Kind::Asteroid | Kind::DwarfPlanet | Kind::Comet);
    for _ in 0..100 {
        let mut found_overlap = false;
        for i in 0..world.bodies.len() {
            for j in (i + 1)..world.bodies.len() {
                let (pi, ri, ki) = {
                    let b = &world.bodies[i];
                    (b.position, b.radius, b.kind)
                };
                let (pj, rj, kj) = {
                    let b = &world.bodies[j];
                    (b.position, b.radius, b.kind)
                };
                if pi.distance(pj) > ri + rj {
                    continue;
                }
                found_overlap = true;
                // Rotate the smaller, rotatable body by a fixed angle.
                let target = if rotatable(kj)
                    && (!rotatable(ki) || world.bodies[j].mass <= world.bodies[i].mass)
                {
                    j
                } else if rotatable(ki) {
                    i
                } else {
                    // Neither rotatable (e.g. planet vs star): rotate the
                    // lighter body regardless; planets keep their a/e.
                    if world.bodies[j].mass < world.bodies[i].mass {
                        j
                    } else {
                        i
                    }
                };
                let angle: f64 = 0.37;
                let (cos_a, sin_a) = (angle.cos(), angle.sin());
                let body = &mut world.bodies[target];
                let (x, y) = (body.position.x, body.position.y);
                body.position.x = x * cos_a - y * sin_a;
                body.position.y = x * sin_a + y * cos_a;
                let (x, y) = (body.velocity.x, body.velocity.y);
                body.velocity.x = x * cos_a - y * sin_a;
                body.velocity.y = x * sin_a + y * cos_a;
            }
        }
        if !found_overlap {
            return;
        }
    }
}

/// 1-based Roman numeral for moon designations (I..IV suffice).
fn roman(n: usize) -> &'static str {
    match n {
        1 => "I",
        2 => "II",
        3 => "III",
        4 => "IV",
        _ => "V",
    }
}

/// Recommended Plummer softening for this world: 0.5 x the smallest body
/// radius (docs/research/integrator.md §3).
pub fn recommended_softening(world: &PhysicsWorld) -> f64 {
    0.5 * world
        .bodies
        .iter()
        .map(|b| b.radius)
        .fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn count(world: &PhysicsWorld, kind: Kind) -> usize {
        world.bodies.iter().filter(|b| b.kind == kind).count()
    }

    /// Semi-major axis recovered from a body's (r, v) about the stellar
    /// barycentre via vis-viva: 1/a = 2/r - v^2/(G*M).
    fn semi_major_axis_from_state(body: &Body, central_mass: f64) -> f64 {
        let r = body.position.length();
        let v2 = body.velocity.length_squared();
        1.0 / (2.0 / r - v2 / (G * central_mass))
    }

    #[test]
    fn composition_counts() {
        let world = build_pocket_system();
        assert_eq!(count(&world, Kind::Star), 2, "stars");
        assert_eq!(count(&world, Kind::Planet), 6, "planets");
        assert_eq!(count(&world, Kind::DwarfPlanet), 25, "dwarf planets");
        assert_eq!(count(&world, Kind::Comet), 8, "comets");
        assert_eq!(count(&world, Kind::Ship), 1, "ship");
        // Moons: gas giant 4, ice giant 2, rocky 1, desert 2, outer cold 3.
        assert_eq!(count(&world, Kind::Moon), 12, "moons");
        // ~200 gravitating asteroids.
        assert_eq!(count(&world, Kind::Asteroid), 200, "asteroids");
        let gravitating: usize = world
            .bodies
            .iter()
            .filter(|b| b.kind != Kind::Other)
            .count();
        assert!(
            (240..=270).contains(&gravitating),
            "total gravitating bodies {gravitating} out of expected range"
        );
        // Deterministic: rebuilding gives identical state.
        let again = build_pocket_system();
        assert_eq!(world.bodies.len(), again.bodies.len());
        for (a, b) in world.bodies.iter().zip(again.bodies.iter()) {
            assert_eq!(a.position, b.position, "{} not deterministic", a.name);
            assert_eq!(a.velocity, b.velocity, "{} not deterministic", a.name);
        }
    }

    #[test]
    fn names_are_unique_and_planets_match_table() {
        let world = build_pocket_system();
        let mut seen = std::collections::HashSet::new();
        for body in &world.bodies {
            assert!(
                seen.insert(body.name.clone()),
                "duplicate name {}",
                body.name
            );
        }
        let planets: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Planet)
            .collect();
        assert_eq!(planets.len(), PLANETS.len());
        for (body, spec) in planets.iter().zip(PLANETS.iter()) {
            assert_eq!(body.name, spec.name);
            assert_eq!(body.radius, spec.radius);
            assert_eq!(body.mass, spec.mass);
        }
    }

    #[test]
    fn centre_of_mass_at_origin() {
        let world = build_pocket_system();
        let com = world.centre_of_mass();
        assert!(
            com.length() < 1.0,
            "COM {com:?} is {:.3e} m from origin",
            com.length()
        );
    }

    #[test]
    fn total_momentum_small() {
        let world = build_pocket_system();
        let total_mass: f64 = world.bodies.iter().map(|b| b.mass).sum();
        let momentum: Vec3d = world.bodies.iter().map(|b| b.velocity * b.mass).sum();
        let v_char = world
            .bodies
            .iter()
            .map(|b| b.velocity.length())
            .fold(0.0f64, f64::max);
        assert!(
            momentum.length() < 1.0e-3 * total_mass * v_char,
            "|p| = {:.3e} vs bound {:.3e}",
            momentum.length(),
            1.0e-3 * total_mass * v_char
        );
    }

    #[test]
    fn binary_period_within_ten_percent_of_two_hours() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        assert_eq!(stars.len(), 2);
        let m_total = stars[0].mass + stars[1].mass;
        let rel_pos = stars[1].position - stars[0].position;
        let rel_vel = stars[1].velocity - stars[0].velocity;
        let r = rel_pos.length();
        // 1/a = 2/r - v^2/(G*M) for the relative two-body orbit.
        let a = 1.0 / (2.0 / r - rel_vel.length_squared() / (G * m_total));
        let period = period_for_semi_major_axis(m_total, a);
        assert!(
            (period - BINARY_PERIOD_S).abs() / BINARY_PERIOD_S < 0.10,
            "binary period {period:.1} s vs target {BINARY_PERIOD_S:.1} s"
        );
        // Stars start near periapsis: separation ~ a(1-e).
        assert!(
            (r - a * (1.0 - BINARY_ECCENTRICITY)).abs() < 1.0e-6 * a,
            "initial separation {r} vs periapsis {}",
            a * (1.0 - BINARY_ECCENTRICITY)
        );
    }

    #[test]
    fn every_body_above_gravitating_threshold() {
        let world = build_pocket_system();
        for body in &world.bodies {
            assert!(
                body.mass >= MIN_GRAVITATING_MASS,
                "{} mass {:.3e} < 1e9 kg",
                body.name,
                body.mass
            );
        }
    }

    #[test]
    fn no_initial_overlaps() {
        let world = build_pocket_system();
        for i in 0..world.bodies.len() {
            for j in (i + 1)..world.bodies.len() {
                let d = world.bodies[i].position.distance(world.bodies[j].position);
                assert!(
                    d > world.bodies[i].radius + world.bodies[j].radius,
                    "{} and {} overlap: distance {d:.1} <= radii sum {:.1}",
                    world.bodies[i].name,
                    world.bodies[j].name,
                    world.bodies[i].radius + world.bodies[j].radius
                );
            }
        }
    }

    #[test]
    fn planet_speed_matches_vis_viva() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        let m_stars: f64 = stars.iter().map(|b| b.mass).sum();
        // Check every planet against its design semi-major axis (not the
        // energy-recovered one, which would make the check tautological).
        let planets: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Planet)
            .collect();
        for (body, spec) in planets.iter().zip(PLANETS.iter()) {
            let r = body.position.length();
            let expected = (G * m_stars * (2.0 / r - 1.0 / spec.a)).sqrt();
            let actual = body.velocity.length();
            assert!(
                (actual - expected).abs() / expected < 0.05,
                "{}: speed {actual:.1} vs vis-viva {expected:.1} m/s",
                body.name
            );
        }
    }

    #[test]
    fn planet_orbits_within_spec() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        let m_stars: f64 = stars.iter().map(|b| b.mass).sum();
        for (body, spec) in world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Planet)
            .zip(PLANETS.iter())
        {
            assert!(
                (3.0e8..=9.0e8).contains(&spec.a),
                "{} semi-major axis {} outside spec range",
                spec.name,
                spec.a
            );
            assert!(spec.e <= 0.05, "{} e = {}", spec.name, spec.e);
            assert!(
                spec.incl_deg.abs() <= 3.0,
                "{} inclination {} deg",
                spec.name,
                spec.incl_deg
            );
            assert!(
                (2.0e5..=8.0e5).contains(&spec.radius),
                "{} radius {} outside spec range",
                spec.name,
                spec.radius
            );
            assert!(
                (1.0e23..=5.0e25).contains(&spec.mass),
                "{} mass {} outside spec range",
                spec.name,
                spec.mass
            );
            // Recovered a (about the barycentre, pre-recentre offset is
            // negligible against 1.2e8 m) must match the design value.
            let recovered = semi_major_axis_from_state(body, m_stars);
            assert!(
                (recovered - spec.a).abs() / spec.a < 0.02,
                "{}: recovered a {recovered:.3e} vs design {:.3e}",
                spec.name,
                spec.a
            );
        }
    }

    /// Every planet's periapsis must clear the binary apastron by at
    /// least 2.5e7 m. The apastron is computed from the *built* stars
    /// (relative vis-viva semi-major axis, times 1 + BINARY_ECCENTRICITY),
    /// not from the design constants, so the check tracks the actual
    /// initial conditions.
    #[test]
    fn planet_periapsides_clear_of_binary_apastron() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        assert_eq!(stars.len(), 2);
        let m_total = stars[0].mass + stars[1].mass;
        let rel_pos = stars[1].position - stars[0].position;
        let rel_vel = stars[1].velocity - stars[0].velocity;
        let a_bin = 1.0 / (2.0 / rel_pos.length() - rel_vel.length_squared() / (G * m_total));
        let apastron = a_bin * (1.0 + BINARY_ECCENTRICITY);
        for spec in PLANETS {
            let periapsis = spec.a * (1.0 - spec.e);
            assert!(
                periapsis > apastron + 2.5e7,
                "{} periapsis {periapsis:.3e} not > binary apastron {apastron:.3e} + 2.5e7 m",
                spec.name
            );
        }
    }

    /// Every moon's orbit radius (distance to its planet at t=0; moons
    /// are circular) must exceed 3.5 planetary radii.
    #[test]
    fn every_moon_orbit_radius_exceeds_3p5_planetary_radii() {
        let world = build_pocket_system();
        for body in world.bodies.iter().filter(|b| b.kind == Kind::Moon) {
            let parent_name = body.name.split(' ').next().unwrap();
            let planet = world
                .bodies
                .iter()
                .find(|b| b.kind == Kind::Planet && b.name == parent_name)
                .unwrap_or_else(|| panic!("moon {} has no planet parent", body.name));
            let d = body.position.distance(planet.position);
            assert!(
                d > 3.5 * planet.radius,
                "{} orbit radius {d:.3e} not > 3.5 x {} radius {:.3e}",
                body.name,
                planet.name,
                planet.radius
            );
        }
    }

    #[test]
    fn moons_are_parent_offsets_within_3_to_8_radii() {
        let world = build_pocket_system();
        // Group moons by parent prefix.
        let mut by_parent: HashMap<&str, Vec<&Body>> = HashMap::new();
        for body in world.bodies.iter().filter(|b| b.kind == Kind::Moon) {
            let parent = body.name.split(' ').next().unwrap();
            by_parent.entry(parent).or_default().push(body);
        }
        let mut total = 0;
        for spec in PLANETS {
            let moons = by_parent.get(spec.name).map(Vec::len).unwrap_or(0);
            assert_eq!(moons, spec.moons, "{} moon count", spec.name);
            total += moons;
            let planet = world
                .bodies
                .iter()
                .find(|b| b.kind == Kind::Planet && b.name == spec.name)
                .unwrap();
            for moon in by_parent.get(spec.name).map(Vec::as_slice).unwrap_or(&[]) {
                let d = moon.position.distance(planet.position);
                assert!(
                    d >= 3.5 * spec.radius && d <= 8.0 * spec.radius,
                    "{} distance to {} is {:.3e}, outside 3.5-8 radii ({:.3e})",
                    moon.name,
                    spec.name,
                    d,
                    spec.radius
                );
            }
        }
        assert_eq!(total, 12, "total moon count");
    }

    #[test]
    fn dwarfs_and_comets_within_spec() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        let m_stars: f64 = stars.iter().map(|b| b.mass).sum();
        // Recover (a, e) from (r, v) about the barycentre via vis-viva
        // and the energy/angular-momentum eccentricity formula.
        let orbit = |body: &Body| -> (f64, f64) {
            let r = body.position.length();
            let a = semi_major_axis_from_state(body, m_stars);
            let h = body.position.cross(body.velocity).length();
            let energy = 0.5 * body.velocity.length_squared() - G * m_stars / r;
            let e2 = 1.0 + 2.0 * energy * h * h / (G * m_stars).powi(2);
            (a, e2.max(0.0).sqrt())
        };
        for body in world.bodies.iter().filter(|b| b.kind == Kind::DwarfPlanet) {
            assert!(
                (1.5e4..=6.0e4).contains(&body.radius),
                "{} radius {} outside spec range",
                body.name,
                body.radius
            );
            let (a, e) = orbit(body);
            assert!(
                (5.5e8..=9.5e8).contains(&a),
                "{} semi-major axis {a:.3e} outside 5.5-9.5e8 m",
                body.name
            );
            assert!(
                a * (1.0 - e) > 3.5e8,
                "{} periapsis {:.3e} inside 3.5e8 m (binary apastron zone)",
                body.name,
                a * (1.0 - e)
            );
            assert!(
                a * (1.0 + e) < 1.4e9,
                "{} apastron {:.3e} beyond 1.4e9 m",
                body.name,
                a * (1.0 + e)
            );
        }
        for body in world.bodies.iter().filter(|b| b.kind == Kind::Comet) {
            let (a, e) = orbit(body);
            assert!(e > 0.1, "{} eccentricity {e:.3} not eccentric", body.name);
            let peri = a * (1.0 - e);
            let aph = a * (1.0 + e);
            // Built perihelion range is 3.0e8..4.5e8 m; allow recovery
            // slack from the centre-of-mass recentring.
            assert!(
                peri >= 2.95e8,
                "{} perihelion {peri:.3e} below 2.9e8 m floor",
                body.name
            );
            assert!(
                aph >= 6.0e8,
                "{} aphelion {aph:.3e} below 6.0e8 m floor",
                body.name
            );
        }
    }

    #[test]
    fn asteroids_in_belt_between_planets() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        let m_stars: f64 = stars.iter().map(|b| b.mass).sum();
        for body in world.bodies.iter().filter(|b| b.kind == Kind::Asteroid) {
            let a = semi_major_axis_from_state(body, m_stars);
            // Tolerance: the system is recentred on the COM at spawn, so
            // vis-viva recovery from the origin is off by ~0.02%.
            assert!(
                (4.19e8..=4.61e8).contains(&a),
                "{} semi-major axis {a:.3e} outside belt 4.2-4.6e8 m",
                body.name
            );
            // Belt eccentricity is Rayleigh (sigma 0.011) capped at
            // 0.03 by rejection, keeping periapsis above Ondine's
            // apastron (3.99e8 m) and apastron below Corvina's
            // periapsis (4.70e8 m); assert those separations directly
            // from the recovered orbit.
            let r = body.position.length();
            let h = body.position.cross(body.velocity).length();
            let energy = 0.5 * body.velocity.length_squared() - G * m_stars / r;
            let e2 = 1.0 + 2.0 * energy * h * h / (G * m_stars).powi(2);
            let e = e2.max(0.0).sqrt();
            assert!(e <= 0.04, "{} eccentricity {e:.3} above 0.04", body.name);
            assert!(
                a * (1.0 - e) > 4.1e8,
                "{} periapsis {:.3e} too close to Ondine",
                body.name,
                a * (1.0 - e)
            );
            assert!(
                a * (1.0 + e) < 4.7e8,
                "{} apastron {:.3e} too close to Corvina",
                body.name,
                a * (1.0 + e)
            );
            assert!(
                body.mass >= MIN_GRAVITATING_MASS,
                "{} mass {:.3e} < 1e9 kg",
                body.name,
                body.mass
            );
        }
    }

    /// Recover (a, e) from a body's (r, v) about the stellar barycentre
    /// via vis-viva and the energy/angular-momentum eccentricity formula.
    fn recovered_orbit(body: &Body, central_mass: f64) -> (f64, f64) {
        let r = body.position.length();
        let a = semi_major_axis_from_state(body, central_mass);
        let h = body.position.cross(body.velocity).length();
        let energy = 0.5 * body.velocity.length_squared() - G * central_mass / r;
        let e2 = 1.0 + 2.0 * energy * h * h / (G * central_mass).powi(2);
        (a, e2.max(0.0).sqrt())
    }

    /// Distribution sanity for the belts.md model at seed 42
    /// (deterministic, so fixed tolerances are exact checks, not
    /// sampling luck): mean `a` within 5% of the Gaussian peak, every
    /// body inside the belt band / containment bounds, every mass at
    /// or above the gravitating threshold, radii in the physical band,
    /// masses density-derived, and Rayleigh `e`/`i` means near their
    /// theoretical values (sigma_e * sqrt(pi/2), sigma_i * sqrt(pi/2)).
    #[test]
    fn belt_distribution_matches_research_model() {
        let world = build_pocket_system();
        let stars: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Star)
            .collect();
        let m_stars: f64 = stars.iter().map(|b| b.mass).sum();
        let asteroids: Vec<&Body> = world
            .bodies
            .iter()
            .filter(|b| b.kind == Kind::Asteroid)
            .collect();
        assert_eq!(asteroids.len(), BELT_COUNT);

        let mut sum_a = 0.0;
        let mut sum_e = 0.0;
        let mut radii: Vec<f64> = Vec::with_capacity(asteroids.len());
        for body in &asteroids {
            let (a, e) = recovered_orbit(body, m_stars);
            assert!(
                // 0.1% slack: COM recentring shifts vis-viva recovery.
                (BELT_A_MIN * 0.999..=BELT_A_MAX * 1.001).contains(&a),
                "{} semi-major axis {a:.3e} outside belt bounds [{BELT_A_MIN:.3e}, {BELT_A_MAX:.3e}] m",
                body.name
            );
            assert!(
                a * (1.0 - e) > BELT_PERIAPSIS_MIN,
                "{} periapsis {:.3e} <= containment floor {:.3e} m",
                body.name,
                a * (1.0 - e),
                BELT_PERIAPSIS_MIN
            );
            assert!(
                a * (1.0 + e) < BELT_APOAPSIS_MAX,
                "{} apastron {:.3e} >= containment ceiling {:.3e} m",
                body.name,
                a * (1.0 + e),
                BELT_APOAPSIS_MAX
            );
            // 0.001 slack: COM recentring shifts state-derived e slightly.
            assert!(
                e <= BELT_E_MAX + 0.001,
                "{} eccentricity {e:.4} above cap {BELT_E_MAX}",
                body.name
            );
            assert!(
                body.mass >= MIN_GRAVITATING_MASS,
                "{} mass {:.3e} < threshold {MIN_GRAVITATING_MASS:.3e} kg",
                body.name,
                body.mass
            );
            assert!(
                (BELT_R_MIN..=BELT_R_MAX).contains(&body.radius),
                "{} radius {} m outside physical band [{BELT_R_MIN}, {BELT_R_MAX}] m",
                body.name,
                body.radius
            );
            // Mass must be density-derived (mass_from_radius, rho in
            // [1200, 2000] kg/m^3); the floor never binds at r >= 1.5 km,
            // so the implied density must lie in that range.
            let implied_rho = body.mass / (4.0 / 3.0 * PI * body.radius.powi(3));
            assert!(
                (BELT_DENSITY_MIN..=BELT_DENSITY_MAX).contains(&implied_rho),
                "{} implied density {implied_rho:.1} kg/m^3 outside [{BELT_DENSITY_MIN}, {BELT_DENSITY_MAX}]",
                body.name
            );
            sum_a += a;
            sum_e += e;
            radii.push(body.radius);
        }
        let mean_a = sum_a / asteroids.len() as f64;
        assert!(
            (mean_a - BELT_A_PEAK).abs() / BELT_A_PEAK <= 0.05,
            "mean a {mean_a:.3e} m not within 5% of peak {BELT_A_PEAK:.3e} m"
        );
        let mean_e = sum_e / asteroids.len() as f64;
        let expected_e = BELT_SIGMA_E * (PI / 2.0).sqrt(); // ~0.0138
        assert!(
            (mean_e - expected_e).abs() <= 0.003,
            "mean e {mean_e:.4} vs Rayleigh expectation {expected_e:.4} +- 0.003"
        );
        radii.sort_by(f64::total_cmp);
        let median_r = radii[radii.len() / 2];
        // q = 3.5 inverse-CDF median is ~1.95e3 m; allow a generous band.
        assert!(
            (1.5e3..=3.0e3).contains(&median_r),
            "median radius {median_r:.1} m outside q=3.5 expectation band"
        );
    }

    /// Inclination: recovered from the angular-momentum direction
    /// (unsigned, so node variation is invisible here but the Rayleigh
    /// width is not). Mean should track sigma_i * sqrt(pi/2) ~ 2.0 deg.
    #[test]
    fn belt_inclinations_are_rayleigh_and_unsigned() {
        let world = build_pocket_system();
        let mut sum_deg = 0.0;
        let mut count = 0;
        for body in world.bodies.iter().filter(|b| b.kind == Kind::Asteroid) {
            let h = body.position.cross(body.velocity);
            let incl = (h.z / h.length()).clamp(-1.0, 1.0).acos();
            let deg = incl.to_degrees();
            assert!(
                deg <= BELT_I_MAX_DEG,
                "{} inclination {deg:.2} deg above cap",
                body.name
            );
            sum_deg += deg;
            count += 1;
        }
        assert_eq!(count, BELT_COUNT);
        let mean_deg = sum_deg / count as f64;
        let expected = BELT_SIGMA_I_DEG * (PI / 2.0).sqrt(); // ~2.01 deg
        assert!(
            (mean_deg - expected).abs() <= 0.4,
            "mean inclination {mean_deg:.3} deg vs Rayleigh expectation {expected:.3} +- 0.4"
        );
    }

    #[test]
    fn keplerian_node_rotates_orbit_about_z() {
        // Circular orbit at phase 0: position is along +x with node 0,
        // along +y with node pi/2 (and velocities rotate with it).
        let mu = G * 1.5e29;
        let (pos0, vel0) = keplerian_to_state_with_node(mu, 2.0e8, 0.0, 0.1, 0.0, 0.0);
        let (pos90, vel90) = keplerian_to_state_with_node(mu, 2.0e8, 0.0, 0.1, PI / 2.0, 0.0);
        assert!(
            (pos0.x - 2.0e8).abs() < 1.0 && pos0.y.abs() < 1.0 && pos0.z.abs() < 1.0,
            "{pos0:?}"
        );
        assert!(
            (pos90.y - 2.0e8).abs() < 1.0 && pos90.x.abs() < 1.0 && pos90.z.abs() < 1.0,
            "{pos90:?}"
        );
        assert!(
            (vel0.x.abs() < 1.0) && (vel90.y.abs() < 1.0),
            "velocities must rotate with position"
        );
        assert!(
            (pos0.length() - pos90.length()).abs() < 1e-9,
            "node rotation preserves |r|"
        );
        // Wrapper with node 0 agrees with the explicit node-0 call.
        assert_eq!(keplerian_to_state(mu, 2.0e8, 0.0, 0.1, 0.0), (pos0, vel0));
    }

    #[test]
    fn ship_in_parking_orbit_about_innermost_planet() {
        let world = build_pocket_system();
        let ship = world
            .bodies
            .iter()
            .find(|b| b.kind == Kind::Ship)
            .expect("ship present");
        let inner = world
            .bodies
            .iter()
            .find(|b| b.kind == Kind::Planet && b.name == PLANETS[0].name)
            .unwrap();
        let d = ship.position.distance(inner.position);
        assert!(
            (d - SHIP_ORBIT_RADII * inner.radius).abs() < 1.0,
            "ship distance {d} vs parking orbit {}",
            SHIP_ORBIT_RADII * inner.radius
        );
        // Relative speed matches circular orbit about the planet.
        let rel_v = (ship.velocity - inner.velocity).length();
        let expected = (G * inner.mass / d).sqrt();
        assert!(
            (rel_v - expected).abs() / expected < 0.01,
            "ship relative speed {rel_v:.1} vs circular {expected:.1} m/s"
        );
    }

    #[test]
    fn recommended_softening_is_half_min_radius() {
        let world = build_pocket_system();
        let min_radius = world
            .bodies
            .iter()
            .map(|b| b.radius)
            .fold(f64::INFINITY, f64::min);
        assert_eq!(recommended_softening(&world), 0.5 * min_radius);
        assert_eq!(min_radius, 20.0, "ship should be the smallest body");
    }

    #[test]
    fn keplerian_helper_circular_and_elliptical() {
        // Circular: r == a, v^2 == mu/a, constant radius at any phase.
        let mu = G * 1.5e29;
        for phase in [0.0, 1.0, 2.5, 5.0] {
            let (pos, vel) = keplerian_to_state(mu, 2.0e8, 0.0, 0.0, phase);
            assert!((pos.length() - 2.0e8).abs() < 1.0, "r {phase}");
            assert!(
                (vel.length_squared() - mu / 2.0e8).abs() / (mu / 2.0e8) < 1e-12,
                "v^2 {phase}"
            );
        }
        // Inclined circular: z stays within a*sin(i).
        let (pos, _) = keplerian_to_state(mu, 2.0e8, 0.0, 0.1, 1.3);
        assert!(pos.z.abs() <= 2.0e8 * 0.1 + 1.0, "z {}", pos.z);
        // Eccentric: periapsis/apoapsis distances and vis-viva at both.
        let (peri_pos, peri_vel) = keplerian_to_state(mu, 3.0e8, 0.5, 0.0, 0.0);
        assert!((peri_pos.length() - 1.5e8).abs() < 1.0, "periapsis r");
        let (apo_pos, apo_vel) = keplerian_to_state(mu, 3.0e8, 0.5, 0.0, PI);
        assert!((apo_pos.length() - 4.5e8).abs() < 1.0, "apoapsis r");
        for (pos, vel) in [(peri_pos, peri_vel), (apo_pos, apo_vel)] {
            let expected = (mu * (2.0 / pos.length() - 1.0 / 3.0e8)).sqrt();
            assert!(
                (vel.length() - expected).abs() / expected < 1e-9,
                "vis-viva at r={}",
                pos.length()
            );
        }
    }

    // -----------------------------------------------------------------------
    // Headless stability soak tests.
    //
    // Requirements (PLAN.md / docs/demo-system.md): the pocket system must
    // last "at least a couple hours" of simulated time and "not visibly
    // collapse". These tests integrate the *built* system with the real
    // kernel (`PhysicsWorld::step`, Yoshida-4, `recommended_softening`)
    // and periodically check escape / overlap / energy / finiteness.
    // Checks run only every `check_every` steps: the O(N^2) overlap and
    // potential-energy scans are negligible at that cadence, which is what
    // keeps the 2-hour run fast in a debug (opt-level 1) build.
    // -----------------------------------------------------------------------

    use stellar_engine::physics::{StepConfig, potential_energy};

    /// Total (softened-potential + kinetic) energy, J. Uses the same
    /// Plummer softening as the integrator, per docs/research/integrator.md
    /// §3 — an unsoftened potential would show spurious "drift".
    fn total_energy(world: &PhysicsWorld, eps: f64) -> f64 {
        world.bodies.iter().map(Body::kinetic_energy).sum::<f64>()
            + potential_energy(&world.bodies, eps)
    }

    /// Periodic sanity checks for a soak run: body count and planet count
    /// unchanged, no NaN/infinite state, no body beyond 2e9 m from the
    /// barycentre, and no pair of bodies overlapping (all pairs, including
    /// moon/planet and ship/planet). Panics with the offending body(ies),
    /// distance and sim time so a genuine destabilisation is diagnosable
    /// rather than hidden behind a bare count.
    fn assert_state_sane(world: &PhysicsWorld, initial_body_count: usize, sim_time_s: f64) {
        assert_eq!(
            world.bodies.len(),
            initial_body_count,
            "body count changed at t={sim_time_s:.1} s: {} -> {}",
            initial_body_count,
            world.bodies.len()
        );
        assert_eq!(
            count(world, Kind::Planet),
            6,
            "planet count changed at t={sim_time_s:.1} s"
        );
        let barycentre = world.centre_of_mass();
        for body in &world.bodies {
            assert!(
                body.position.x.is_finite()
                    && body.position.y.is_finite()
                    && body.position.z.is_finite()
                    && body.velocity.x.is_finite()
                    && body.velocity.y.is_finite()
                    && body.velocity.z.is_finite(),
                "{} has non-finite state at t={sim_time_s:.1} s: pos={:?} vel={:?}",
                body.name,
                body.position,
                body.velocity
            );
            let d = body.position.distance(barycentre);
            assert!(
                d < 2.0e9,
                "{} escaped: {:.3e} m from barycentre at t={sim_time_s:.1} s (limit 2e9 m)",
                body.name,
                d
            );
        }
        for i in 0..world.bodies.len() {
            for j in (i + 1)..world.bodies.len() {
                let d = world.bodies[i].position.distance(world.bodies[j].position);
                assert!(
                    d > world.bodies[i].radius + world.bodies[j].radius,
                    "{} and {} overlap at t={sim_time_s:.1} s: distance {:.1} m <= radii sum {:.1} m",
                    world.bodies[i].name,
                    world.bodies[j].name,
                    d,
                    world.bodies[i].radius + world.bodies[j].radius
                );
            }
        }
    }

    struct SoakResult {
        initial_energy: f64,
        final_energy: f64,
        max_drift: f64,
        steps: usize,
    }

    /// Integrate a freshly built pocket system for `duration_s` at fixed
    /// `dt`, checking state sanity and energy drift every `check_every`
    /// steps (and at the final step). Returns the energy bookkeeping so
    /// callers can report measured drift.
    fn run_soak(dt: f64, duration_s: f64, check_every: usize, max_energy_drift: f64) -> SoakResult {
        let mut world = build_pocket_system();
        let eps = recommended_softening(&world);
        let config = StepConfig {
            softening: eps,
            ..Default::default()
        };
        let initial_body_count = world.bodies.len();
        let initial_energy = total_energy(&world, eps);
        assert!(
            initial_energy.is_finite() && initial_energy != 0.0,
            "initial energy {initial_energy} is not finite/non-zero"
        );
        assert_state_sane(&world, initial_body_count, 0.0);

        let steps = (duration_s / dt).round() as usize;
        assert!(
            (steps as f64 * dt - duration_s).abs() < 1.0e-9 * duration_s,
            "dt={dt} does not divide duration {duration_s} into whole steps"
        );
        let mut max_drift = 0.0f64;
        for step in 1..=steps {
            world.step(dt, &config);
            if step % check_every == 0 || step == steps {
                let sim_time_s = step as f64 * dt;
                assert_state_sane(&world, initial_body_count, sim_time_s);
                let energy = total_energy(&world, eps);
                let drift = (energy - initial_energy).abs() / initial_energy.abs();
                max_drift = max_drift.max(drift);
                assert!(
                    drift < max_energy_drift,
                    "energy drift {drift:.3e} exceeds {max_energy_drift:.3e} at step {step} \
                     (t={sim_time_s:.1} s): E={energy:.6e} J vs E0={initial_energy:.6e} J"
                );
            }
        }
        SoakResult {
            initial_energy,
            final_energy: total_energy(&world, eps),
            max_drift,
            steps,
        }
    }

    /// Fast CI guard: 10 minutes of sim time at dt=1 s (600 steps) with a
    /// tight 1e-4 relative energy-drift bound. This is the short-horizon
    /// stand-in for the ignored 2-hour soak below (the full binary period
    /// is 7200 s, which at dt=1 s would be 7200 steps); it exercises the
    /// same kernel path and catches integrator/softening regressions in
    /// seconds while the long test is run on demand in release mode.
    #[test]
    fn ten_minutes_energy_drift_below_1e_minus_4() {
        let result = run_soak(1.0, 600.0, 60, 1.0e-4);
        let final_drift =
            (result.final_energy - result.initial_energy).abs() / result.initial_energy.abs();
        eprintln!(
            "ten_minutes: steps={} E0={:.6e} J E={:.6e} J max_drift={:.3e} final_drift={:.3e}",
            result.steps, result.initial_energy, result.final_energy, result.max_drift, final_drift
        );
        assert!(
            final_drift < 1.0e-4,
            "final energy drift {final_drift:.3e} >= 1e-4"
        );
    }

    /// Two-hour stability soak: 7200 s of sim time at dt=5.0 s (1440
    /// steps, 1440 steps per binary period). The pocket system must not
    /// visibly collapse: no escape beyond 2e9 m from the barycentre, no
    /// overlapping pair, <0.1% total-energy drift, 6 planets and the
    /// original body count intact, no NaN state.
    ///
    /// Ignored in the default (debug) test run so CI stays fast — run it
    /// explicitly, in release mode, with:
    ///
    ///     CARGO_TARGET_DIR=/tmp/stellar-target cargo test --release -p stellar-demo -- --ignored stability_2h
    #[test]
    #[ignore = "2-hour (7200 s sim) soak: run in release with -- --ignored stability_2h"]
    fn stability_2h() {
        let result = run_soak(5.0, 7200.0, 60, 1.0e-3);
        let final_drift =
            (result.final_energy - result.initial_energy).abs() / result.initial_energy.abs();
        eprintln!(
            "stability_2h: steps={} E0={:.6e} J E={:.6e} J max_drift={:.3e} final_drift={:.3e}",
            result.steps, result.initial_energy, result.final_energy, result.max_drift, final_drift
        );
        assert!(
            final_drift < 1.0e-3,
            "final energy drift {final_drift:.3e} >= 1e-3 (0.1%)"
        );
    }
}
