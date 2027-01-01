//! Roche-limit and Hill-radius queries: pure functions over [`Body`]s.
//!
//! No destruction, no mutation, no state. This module only answers
//! "where is the limit?" and "is this body inside its nearest primary's
//! limit?". Turning an answer into a breakup (crossing-armed, with
//! hysteresis) is the tidal pass described in `docs/research/destruction.md`
//! §2.4, which is deliberately not implemented here.
//!
//! Roche limit (destruction.md §2.1), in the mass/radius form the kernel
//! can evaluate from `Body` fields alone (density cancels):
//!
//! ```text
//! d_R = C * r_sat * (M_primary / M_sat)^(1/3)
//! ```
//!
//! `C = 2.44` for a strengthless fluid (gravity-dominated) satellite and
//! `C = 1.26` for a rigid/monolithic one (refined rigid treatments give
//! ~1.44; the rigid value used here is the 1.26 quoted in the research
//! doc). The kernel has no material/strength field, so [`is_inside_roche`]
//! uses the fluid coefficient by default: it is the conservative choice,
//! disrupting farther out.
//!
//! Hill radius: the Hill sphere of `satellite` around `primary` at
//! separation `distance`:
//!
//! ```text
//! r_H = distance * (M_sat / (3 * M_primary))^(1/3)
//! ```
//!
//! This matches the convention already used in
//! `crates/stellar-physics/tests/hill.rs` (planet about a star:
//! `a * (m_planet / (3 * M_star))^(1/3)`), with `primary` the dominant
//! body and `satellite` the body whose Hill sphere is wanted.

use super::{Body, BodyId, Kind, PhysicsWorld};

/// Roche coefficient for a fluid (strengthless, gravity-dominated)
/// satellite. Roche (1877), as quoted in destruction.md §2.1.
pub const ROCHE_FLUID_COEFFICIENT: f64 = 2.44;

/// Roche coefficient for a rigid / monolithic satellite
/// (destruction.md §2.1; refined rigid treatments give ~1.44).
pub const ROCHE_RIGID_COEFFICIENT: f64 = 1.26;

/// Roche-limit distance (centre to centre, metres) of `satellite`
/// around `primary`.
///
/// `fluid` selects the coefficient: [`ROCHE_FLUID_COEFFICIENT`] (2.44)
/// when `true`, [`ROCHE_RIGID_COEFFICIENT`] (1.26) when `false`.
///
/// Returns `0.0` for degenerate inputs (non-finite or non-positive
/// primary/satellite mass, or non-finite / non-positive satellite
/// radius): a body with no usable mass/radius has no tidal limit, and
/// `0.0` can never be "inside" (`distance < 0.0` is always false).
/// Callers with physical bodies always get the positive formula value.
/// The roles are the caller's: `primary` should be the more massive
/// body (destruction.md §2.2); the formula itself is evaluated as given.
pub fn roche_limit(primary: &Body, satellite: &Body, fluid: bool) -> f64 {
    if !primary.mass.is_finite()
        || primary.mass <= 0.0
        || !satellite.mass.is_finite()
        || satellite.mass <= 0.0
        || !satellite.radius.is_finite()
        || satellite.radius <= 0.0
    {
        return 0.0;
    }
    let coefficient = if fluid {
        ROCHE_FLUID_COEFFICIENT
    } else {
        ROCHE_RIGID_COEFFICIENT
    };
    coefficient * satellite.radius * (primary.mass / satellite.mass).cbrt()
}

/// Hill radius (metres) of `satellite` around `primary` at the given
/// separation `distance` (centre to centre):
/// `distance * (M_sat / (3 * M_primary))^(1/3)`.
///
/// Returns `0.0` for degenerate inputs (non-finite or non-positive
/// masses, or non-finite / non-positive `distance`).
pub fn hill_radius(primary: &Body, satellite: &Body, distance: f64) -> f64 {
    if !primary.mass.is_finite()
        || primary.mass <= 0.0
        || !satellite.mass.is_finite()
        || satellite.mass <= 0.0
        || !distance.is_finite()
        || distance <= 0.0
    {
        return 0.0;
    }
    distance * (satellite.mass / (3.0 * primary.mass)).cbrt()
}

/// Whether `satellite` is currently inside the fluid Roche limit of its
/// nearest massive primary. Returns that primary's id when inside, and
/// `None` when the satellite is missing, ineligible, has no more-massive
/// primary, or is at or outside the nearest primary's fluid limit.
///
/// Rules (destruction.md §2.2, §5):
/// * Eligible satellites: `Moon | DwarfPlanet | Asteroid | Comet |
///   Planet`. Never `Ship` (structural strength) or `Star` (primaries
///   only), and never a docked child.
/// * Eligible primaries: any non-`Ship` body more massive than the
///   satellite, not itself a docked child. The *nearest* such body by
///   centre distance is the only one checked — the fluid limit is
///   recomputed from that pair's current masses/radii.
/// * Both roles require finite, positive mass and finite, positive
///   radius (visual-only bodies have no self-gravity model).
///
/// Pure query: no state is recorded, so in particular this does *not*
/// implement the crossing-armed trigger of destruction.md §2.4 — on
/// the pocket system every moon is born inside its fluid limit (§2.3),
/// and a naive `d < d_R` trigger would shred all of them on step one.
pub fn is_inside_roche(world: &PhysicsWorld, satellite: BodyId) -> Option<BodyId> {
    let satellite = world.get(satellite)?.clone();
    if !is_eligible_satellite(&satellite) || world.is_attached_child(satellite.id) {
        return None;
    }

    // Nearest more-massive eligible primary by centre distance.
    let mut nearest: Option<(f64, Body)> = None;
    for candidate in &world.bodies {
        if candidate.id == satellite.id || !is_eligible_primary(candidate, &satellite) {
            continue;
        }
        let distance = candidate.position.distance(satellite.position);
        if !distance.is_finite() {
            continue;
        }
        // Strict `<`: on an exact distance tie the first body in world
        // (insertion) order wins, keeping the choice deterministic.
        if nearest.as_ref().is_none_or(|(best, _)| distance < *best) {
            nearest = Some((distance, candidate.clone()));
        }
    }
    let (distance, primary) = nearest?;
    if distance < roche_limit(&primary, &satellite, true) {
        Some(primary.id)
    } else {
        None
    }
}

fn is_eligible_satellite(body: &Body) -> bool {
    matches!(
        body.kind,
        Kind::Moon | Kind::DwarfPlanet | Kind::Asteroid | Kind::Comet | Kind::Planet
    ) && body.mass.is_finite()
        && body.mass > 0.0
        && body.radius.is_finite()
        && body.radius > 0.0
}

fn is_eligible_primary(candidate: &Body, satellite: &Body) -> bool {
    candidate.kind != Kind::Ship
        && candidate.mass.is_finite()
        && candidate.mass > satellite.mass
        && candidate.radius.is_finite()
        && candidate.radius > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vec3d;
    use std::f64::consts::PI;

    fn body(id: u64, name: &str, kind: Kind, mass: f64, radius: f64) -> Body {
        Body::new(BodyId(id), name, kind, mass, radius)
    }

    fn at(mut b: Body, x: f64) -> Body {
        b.position = Vec3d::new(x, 0.0, 0.0);
        b
    }

    fn rel_err(actual: f64, expected: f64) -> f64 {
        (actual - expected).abs() / expected
    }

    // ------------------------------------------------------------------
    // Roche limit: Earth-Moon sanity
    // ------------------------------------------------------------------

    #[test]
    fn earth_moon_roche_limit_fluid_and_rigid() {
        // Real Earth / Moon (mass kg, radius m). The fluid value is
        // ~18.4e6 m (18,400 km) and the rigid value ~9.5e6 m
        // (~9,000 km): the ~9,000 km figure is the *rigid* limit.
        let earth = body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6);
        let moon = body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6);

        let fluid = roche_limit(&earth, &moon, true);
        let rigid = roche_limit(&earth, &moon, false);

        // Hand-computed: 2.44 * 1.7374e6 * (5.972e24 / 7.342e22)^(1/3)
        // = 2.44 * 1.7374e6 * 4.3328 ≈ 1.8368e7 m.
        assert!(
            rel_err(fluid, 1.8368e7) < 0.01,
            "fluid Earth-Moon Roche limit {fluid:.4e} m, expected ~1.8368e7 m"
        );
        // 1.26 * 1.7374e6 * 4.3328 ≈ 9.485e6 m.
        assert!(
            rel_err(rigid, 9.485e6) < 0.01,
            "rigid Earth-Moon Roche limit {rigid:.4e} m, expected ~9.485e6 m"
        );
        // The two coefficients differ by exactly their ratio.
        assert!(
            rel_err(
                fluid / rigid,
                ROCHE_FLUID_COEFFICIENT / ROCHE_RIGID_COEFFICIENT
            ) < 1e-12,
            "fluid/rigid ratio {}/{}",
            fluid,
            rigid
        );
        // The Moon's real orbit (3.844e8 m) is far outside both limits.
        assert!(fluid < 3.844e8 && rigid < fluid);
    }

    #[test]
    fn roche_limit_rejects_degenerate_inputs() {
        let earth = body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6);
        let moon = body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6);
        assert_eq!(
            roche_limit(&body(3, "x", Kind::Moon, 0.0, 1.0), &moon, true),
            0.0
        );
        assert_eq!(
            roche_limit(&earth, &body(4, "x", Kind::Moon, 0.0, 1.0), true),
            0.0
        );
        assert_eq!(
            roche_limit(&earth, &body(5, "x", Kind::Moon, 1.0, 0.0), true),
            0.0
        );
        assert_eq!(
            roche_limit(&earth, &body(6, "x", Kind::Moon, f64::NAN, 1.0), true),
            0.0
        );
        assert!(roche_limit(&earth, &moon, true) > 0.0);
    }

    // ------------------------------------------------------------------
    // is_inside_roche
    // ------------------------------------------------------------------

    #[test]
    fn is_inside_roche_tracks_distance_against_fluid_limit() {
        let earth = at(body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6), 0.0);
        let limit = roche_limit(
            &earth,
            &body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6),
            true,
        );
        assert!(rel_err(limit, 1.8368e7) < 0.01);

        let mut world = PhysicsWorld::new();
        world.add(earth);
        // Inside the fluid limit, but outside the rigid one: the query
        // uses the fluid coefficient, so it must report inside.
        let inside = world.add(at(
            body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6),
            0.5 * limit,
        ));
        assert_eq!(is_inside_roche(&world, inside), Some(BodyId(1)));

        // At (and beyond) the fluid limit: outside.
        let mut world = PhysicsWorld::new();
        world.add(at(body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6), 0.0));
        let outside = world.add(at(
            body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6),
            2.0 * limit,
        ));
        assert_eq!(is_inside_roche(&world, outside), None);
        // Exactly at the limit is not inside (`<`, not `<=`).
        let mut world = PhysicsWorld::new();
        world.add(at(body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6), 0.0));
        let at_limit = world.add(at(body(2, "Moon", Kind::Moon, 7.342e22, 1.7374e6), limit));
        assert_eq!(is_inside_roche(&world, at_limit), None);
    }

    #[test]
    fn is_inside_roche_excludes_ships_stars_and_unknown_ids() {
        let mut world = PhysicsWorld::new();
        world.add(at(body(1, "Earth", Kind::Planet, 5.972e24, 6.371e6), 0.0));
        // A ship parked well inside the (would-be) fluid limit is never
        // a Roche satellite (destruction.md §2.2, §5.1).
        let ship = world.add(at(body(2, "Meridian", Kind::Ship, 1.5e9, 20.0), 1.0e6));
        assert_eq!(is_inside_roche(&world, ship), None);
        // A star is a primary only, never a satellite.
        let star = world.add(at(body(3, "Astraea", Kind::Star, 1.2e29, 6.0e6), 2.0e6));
        assert_eq!(is_inside_roche(&world, star), None);
        // Unknown id.
        assert_eq!(is_inside_roche(&world, BodyId(999)), None);
    }

    #[test]
    fn is_inside_roche_uses_nearest_massive_primary_only() {
        // Satellite sits inside the *far* primary's (much larger) limit
        // but outside the *near* primary's. The contract is "nearest
        // massive primary", so the answer is None.
        let mut world = PhysicsWorld::new();
        // Near limit: 2.44 * 1e4 * (1e24/1e20)^(1/3) ≈ 5.3e5 m < 3e6 m.
        // Far limit:  2.44 * 1e4 * (1e32/1e20)^(1/3) ≈ 2.4e8 m > 9.7e7 m.
        let near = world.add(at(body(1, "Near", Kind::Planet, 1.0e24, 6.0e6), 0.0));
        let _far = world.add(at(body(2, "Far", Kind::Star, 1.0e32, 6.0e6), 1.0e8));
        let satellite = world.add(at(body(3, "Rock", Kind::Asteroid, 1.0e20, 1.0e4), 3.0e6));
        let near_limit = roche_limit(
            world.get(near).unwrap(),
            world.get(satellite).unwrap(),
            true,
        );
        assert!(3.0e6 > near_limit, "fixture: satellite outside near limit");
        let far_limit = roche_limit(
            world.get(BodyId(2)).unwrap(),
            world.get(satellite).unwrap(),
            true,
        );
        assert!(
            (1.0e8 - 3.0e6) < far_limit,
            "fixture: satellite inside far limit"
        );
        assert_eq!(is_inside_roche(&world, satellite), None);
    }

    // ------------------------------------------------------------------
    // Pocket system (matching crates/stellar-demo/src/system.rs values)
    // ------------------------------------------------------------------

    /// Planet table from `system.rs::PLANETS`:
    /// (name, radius m, mass kg, moon count).
    const POCKET_PLANETS: &[(&str, f64, f64, usize)] = &[
        ("Veyra", 2.4e5, 8.0e23, 1),
        ("Ondine", 3.0e5, 2.0e24, 0),
        ("Corvina", 8.0e5, 5.0e25, 4),
        ("Thalia", 6.5e5, 2.0e25, 2),
        ("Kestrel", 3.5e5, 6.0e24, 2),
        ("Sirocco", 4.5e5, 1.2e25, 3),
    ];

    /// Mass from radius and bulk density, as `system.rs::mass_from_radius`
    /// (floor at the 1e9 kg gravitating threshold, never binding here).
    fn mass_from_radius(radius: f64, rho: f64) -> f64 {
        (4.0 / 3.0 * PI * radius.powi(3) * rho).max(1.0e9)
    }

    /// Small world with the same planet table and moon parameter
    /// ranges as `system.rs`: moon orbits 3.6-8.0 planetary radii,
    /// moon radii 4e4-8e4 m (Corvina I: 9e4 m, the gas giant's large
    /// moon), moon densities 1200-2000 kg/m^3. Planets are spaced
    /// 1e8 m apart so each moon's nearest massive body is its planet.
    fn pocket_moon_world() -> (PhysicsWorld, Vec<(BodyId, BodyId)>) {
        let mut world = PhysicsWorld::new();
        let mut pairs = Vec::new(); // (moon id, planet id)
        for (pi, &(name, radius, mass, moon_count)) in POCKET_PLANETS.iter().enumerate() {
            let planet_pos = pi as f64 * 1.0e8;
            let planet = world.add(at(body(0, name, Kind::Planet, mass, radius), planet_pos));
            for k in 0..moon_count {
                let factor = [3.6, 5.0, 6.5, 8.0][k % 4];
                let moon_radius = if name == "Corvina" && k == 0 {
                    9.0e4
                } else {
                    [4.0e4, 5.5e4, 7.0e4, 8.0e4][k % 4]
                };
                let rho = [1200.0, 1600.0, 2000.0, 1500.0][k % 4];
                // Phases spaced around the orbit, as in system.rs, so
                // sibling moons are chord-separated (> own orbit
                // radius) and the planet stays each moon's nearest
                // massive body.
                let phase = k as f64 * 2.0 * PI / moon_count as f64;
                let mut moon_body = body(
                    0,
                    &format!("{name} moon {k}"),
                    Kind::Moon,
                    mass_from_radius(moon_radius, rho),
                    moon_radius,
                );
                let d = factor * radius;
                moon_body.position = Vec3d::new(planet_pos + d * phase.cos(), d * phase.sin(), 0.0);
                let moon = world.add(moon_body);
                pairs.push((moon, planet));
            }
        }
        (world, pairs)
    }

    #[test]
    fn pocket_system_moons_all_inside_fluid_roche_limit() {
        // destruction.md §2.3 / §6.2: with the actual system.rs values
        // (planet densities 1.4-3.3e7 kg/m^3, moons 1200-2000 kg/m^3 at
        // 3.6-8 planetary radii) every moon sits at only 6-17% of its
        // fluid Roche limit — *inside* the disruption zone, not outside
        // it. This audit test pins that fact (d / d_R,fluid < 0.2 for
        // every moon) so a content change that moves a moon outside the
        // limit fails loudly. It is why a naive `d < d_R` trigger needs
        // the crossing-armed rule of §2.4 before it can ever be enabled.
        let (world, pairs) = pocket_moon_world();
        assert_eq!(pairs.len(), 12, "system.rs has 12 moons");
        for (moon_id, planet_id) in pairs {
            let moon = world.get(moon_id).unwrap();
            let planet = world.get(planet_id).unwrap();
            let d = moon.position.distance(planet.position);
            let fluid = roche_limit(planet, moon, true);
            assert!(
                d < fluid,
                "{}: orbit {d:.3e} m is not inside fluid limit {fluid:.3e} m",
                moon.name
            );
            assert!(
                d / fluid < 0.2,
                "{}: d/d_R,fluid = {:.3} (destruction.md §2.3: all < 0.2)",
                moon.name,
                d / fluid
            );
            assert_eq!(
                is_inside_roche(&world, moon_id),
                Some(planet_id),
                "{} should be inside its planet's fluid limit",
                moon.name
            );
        }
    }

    // ------------------------------------------------------------------
    // Hill radius
    // ------------------------------------------------------------------

    #[test]
    fn hill_radius_for_veyra_moon() {
        // Veyra from system.rs; a mid-range moon (radius 6e4 m, density
        // 1600 kg/m^3) at 5.0 planetary radii = 1.2e6 m.
        let veyra = body(1, "Veyra", Kind::Planet, 8.0e23, 2.4e5);
        let moon = body(
            2,
            "Veyra I",
            Kind::Moon,
            mass_from_radius(6.0e4, 1600.0),
            6.0e4,
        );
        let distance = 5.0 * veyra.radius;
        let hill = hill_radius(&veyra, &moon, distance);
        // Hand-computed: 1.2e6 * (1.4476e18 / (3 * 8.0e23))^(1/3)
        // ≈ 1.2e6 * 0.00845 ≈ 1.014e4 m.
        assert!(
            rel_err(hill, 1.014e4) < 0.05,
            "Veyra moon Hill radius {hill:.4e} m, expected ~1.014e4 m"
        );
        // A moon's Hill sphere about its planet is a small fraction of
        // its orbit distance.
        assert!(
            hill > 0.0 && hill < 0.1 * distance,
            "hill {hill} vs d {distance}"
        );
    }

    #[test]
    fn hill_radius_matches_planet_about_star_convention() {
        // Same convention as tests/hill.rs: `a * (m_sat / (3 M_primary))^(1/3)`.
        // Veyra (8.0e23 kg) at its system.rs semi-major axis 3.0e8 m
        // from Astraea (1.2e29 kg).
        let astraea = body(1, "Astraea", Kind::Star, 1.2e29, 6.0e6);
        let veyra = body(2, "Veyra", Kind::Planet, 8.0e23, 2.4e5);
        let hill = hill_radius(&astraea, &veyra, 3.0e8);
        assert!(
            rel_err(hill, 3.9149e6) < 0.01,
            "Veyra Hill radius about Astraea {hill:.4e} m, expected ~3.9149e6 m"
        );
        // Linear in distance, and degenerate inputs give 0.
        assert!(rel_err(hill_radius(&astraea, &veyra, 6.0e8), 2.0 * hill) < 1e-12);
        assert_eq!(hill_radius(&astraea, &veyra, 0.0), 0.0);
        assert_eq!(
            hill_radius(&body(3, "x", Kind::Star, 0.0, 1.0), &veyra, 1.0e8),
            0.0
        );
    }
}
