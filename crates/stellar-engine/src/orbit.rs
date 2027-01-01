//! Pure two-body Keplerian orbit geometry.
//!
//! This module extracts the predicted-orbit mathematics previously
//! inlined in the demo (`crates/stellar-demo/src/main.rs`,
//! `predicted_orbit_points`) into a reusable, Bevy-free, f64-only form.
//! Callers pass *relative* state — position and velocity of the orbiting
//! body measured from the central body, in the barycentric f64 frame
//! (see `docs/research/docking-nav.md` §2) — and `mu = G * M_central`.
//! Returned points are relative to the central body; callers add the
//! central body's position (and convert through `FrameOrigin` for
//! display) themselves. No physics state is read or mutated here.
//!
//! # Sampling
//!
//! [`orbit_points`] samples by eccentric anomaly `E` for bound
//! (elliptic) orbits and by hyperbolic anomaly `F` for unbound
//! (hyperbolic) orbits, in the perifocal frame (P = periapsis
//! direction, Q = `h_hat x P`, `h = r x v`). For elliptic orbits the
//! samples are `E = 2*pi*i / segments` for `i in 0..segments`, so the
//! first point is periapsis (or, for a near-circular orbit, the
//! caller's current position — periapsis is undefined there, so P is
//! anchored on `r_hat`, as in the demo) and the closing point at
//! `E = 2*pi` is omitted as a duplicate of the first.
//!
//! For hyperbolic orbits the samples span `F in [-F_MAX, F_MAX]`
//! symmetrically about periapsis (`F = 0` is periapsis; the first
//! sample is on the incoming branch, the last on the outgoing one).
//! A fixed `F_MAX` is a display choice, not physics: it bounds the
//! drawn branch at a finite distance from the central body.
//!
//! # Degenerate inputs
//!
//! [`orbit_points`] returns an empty `Vec` for radial degenerates
//! (`h = 0`: velocity parallel to position, including zero velocity),
//! for parabolic states (`energy == 0`, which has neither eccentric
//! nor hyperbolic anomaly), and for non-finite or otherwise invalid
//! inputs (`mu <= 0`, `r == 0`, `segments == 0`). Radial trajectories
//! are still bound or unbound in the energy sense — see [`is_bound`] —
//! they simply have no orbital plane to sample. [`orbital_elements`]
//! never panics either: degenerate inputs yield `NaN` fields, and
//! `period` is `NaN` for any unbound (or otherwise non-elliptic) state.

use glam::DVec3;

/// Below this eccentricity the periapsis direction is treated as
/// undefined and P is anchored on the current relative position.
/// Matches the threshold in the demo's `predicted_orbit_points`.
const CIRCULAR_ECCENTRICITY_EPSILON: f64 = 1.0e-8;

/// Half-range of hyperbolic-anomaly samples for hyperbolic orbits.
/// `F = 0` is periapsis; `+/-F_MAX` are the incoming/outgoing ends.
const HYPERBOLIC_ANOMALY_MAX: f64 = 2.0;

/// The three Keplerian quantities a caller most often needs from a
/// relative state. All quantities are in SI units (`a` in metres,
/// `e` dimensionless, `period` in seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitalElements {
    /// Semi-major axis, from vis-viva / energy: `a = -mu / (2 * energy)`.
    ///
    /// Positive for bound (elliptic) orbits, negative for hyperbolic
    /// orbits (its magnitude is the conventional hyperbolic
    /// semi-major axis), infinite for a parabolic state, `NaN` for
    /// degenerate inputs.
    pub a: f64,
    /// Eccentricity, the magnitude of the eccentricity vector
    /// `(v x h) / mu - r_hat`. `0` is circular, `< 1` elliptic,
    /// `== 1` parabolic, `> 1` hyperbolic. `NaN` for degenerate inputs.
    pub e: f64,
    /// Orbital period from Kepler's third law,
    /// `2 * pi * sqrt(a^3 / mu)`. Only defined for bound elliptic
    /// orbits; `NaN` for hyperbolic, parabolic, and degenerate states.
    pub period: f64,
}

/// Returns `true` if the relative state is bound to the central body:
/// specific orbital energy `v^2 / 2 - mu / r` is negative. This is an
/// energy test only — a radial trajectory (`h = 0`) can be bound even
/// though [`orbit_points`] cannot sample it, and a parabolic state
/// (`energy == 0`) is not bound. Invalid inputs (`mu <= 0`, `r == 0`,
/// non-finite state) return `false`.
pub fn is_bound(relative_position: DVec3, relative_velocity: DVec3, mu: f64) -> bool {
    if !(mu.is_finite() && mu > 0.0)
        || !relative_position.is_finite()
        || !relative_velocity.is_finite()
    {
        return false;
    }
    let r = relative_position.length();
    if !(r.is_finite() && r > 0.0) {
        return false;
    }
    let energy = 0.5 * relative_velocity.length_squared() - mu / r;
    energy.is_finite() && energy < 0.0
}

/// Computes [`OrbitalElements`] for a relative state. Pure helper;
/// never panics. Degenerate inputs (`mu <= 0`, `r == 0`, non-finite
/// state) yield all-`NaN` fields.
pub fn orbital_elements(
    relative_position: DVec3,
    relative_velocity: DVec3,
    mu: f64,
) -> OrbitalElements {
    if !(mu.is_finite() && mu > 0.0)
        || !relative_position.is_finite()
        || !relative_velocity.is_finite()
    {
        return OrbitalElements {
            a: f64::NAN,
            e: f64::NAN,
            period: f64::NAN,
        };
    }
    let r = relative_position.length();
    if !(r.is_finite() && r > 0.0) {
        return OrbitalElements {
            a: f64::NAN,
            e: f64::NAN,
            period: f64::NAN,
        };
    }
    let energy = 0.5 * relative_velocity.length_squared() - mu / r;
    if !energy.is_finite() {
        return OrbitalElements {
            a: f64::NAN,
            e: f64::NAN,
            period: f64::NAN,
        };
    }
    // Energy 0 is parabolic: a is infinite by the vis-viva formula.
    let a = if energy == 0.0 {
        f64::INFINITY
    } else {
        -mu / (2.0 * energy)
    };
    let e = eccentricity_vector(relative_position, relative_velocity, mu, r).length();
    let period = if energy < 0.0 && a.is_finite() && a > 0.0 && e.is_finite() && e < 1.0 {
        2.0 * std::f64::consts::PI * (a * a * a / mu).sqrt()
    } else {
        f64::NAN
    };
    OrbitalElements { a, e, period }
}

/// Eccentricity vector `(v x h) / mu - r_hat`: points at periapsis,
/// magnitude is the eccentricity. Callers must guarantee `mu > 0`
/// and `r > 0`.
fn eccentricity_vector(
    relative_position: DVec3,
    relative_velocity: DVec3,
    mu: f64,
    r: f64,
) -> DVec3 {
    let h_vec = relative_position.cross(relative_velocity);
    relative_velocity.cross(h_vec) / mu - relative_position / r
}

/// Samples the two-body Keplerian orbit through a relative state.
///
/// Returns `segments` points relative to the central body (see the
/// module docs for the sampling convention), or an empty `Vec` for
/// radial degenerates, parabolic states, and invalid inputs.
pub fn orbit_points(
    relative_position: DVec3,
    relative_velocity: DVec3,
    mu: f64,
    segments: usize,
) -> Vec<DVec3> {
    if segments == 0
        || !(mu.is_finite() && mu > 0.0)
        || !relative_position.is_finite()
        || !relative_velocity.is_finite()
    {
        return Vec::new();
    }
    let r = relative_position.length();
    if !(r.is_finite() && r > 0.0) {
        return Vec::new();
    }
    let h_vec = relative_position.cross(relative_velocity);
    let h_mag = h_vec.length();
    // Radial degenerate: no angular momentum, no orbital plane.
    if !(h_mag.is_finite() && h_mag > 0.0) {
        return Vec::new();
    }
    let energy = 0.5 * relative_velocity.length_squared() - mu / r;
    if !energy.is_finite() || energy == 0.0 {
        return Vec::new(); // parabolic: no eccentric/hyperbolic anomaly
    }
    let a = -mu / (2.0 * energy);
    if !a.is_finite() {
        return Vec::new();
    }
    let e_vec = eccentricity_vector(relative_position, relative_velocity, mu, r);
    let e = e_vec.length();
    if !e.is_finite() {
        return Vec::new();
    }
    let h_hat = h_vec / h_mag;
    let p_dir = if e > CIRCULAR_ECCENTRICITY_EPSILON {
        e_vec / e
    } else {
        // Near-circular: periapsis is undefined; anchor P on the
        // current relative position so the first sample lands there.
        relative_position / r
    };
    let q_dir = h_hat.cross(p_dir);
    if !(q_dir.length_squared() > 0.0 && q_dir.is_finite()) {
        return Vec::new();
    }
    let q_dir = q_dir.normalize();

    let mut points = Vec::with_capacity(segments);
    if energy < 0.0 {
        // Elliptic: a > 0, e < 1 required for eccentric-anomaly sampling.
        if !(a > 0.0 && e < 1.0) {
            return Vec::new();
        }
        let sqrt_term = (1.0 - e * e).max(0.0).sqrt();
        for i in 0..segments {
            let anomaly = 2.0 * std::f64::consts::PI * i as f64 / segments as f64;
            let x_pf = a * (anomaly.cos() - e);
            let y_pf = a * sqrt_term * anomaly.sin();
            points.push(p_dir * x_pf + q_dir * y_pf);
        }
    } else {
        // Hyperbolic: a < 0, e > 1. Sample by hyperbolic anomaly F
        // in [-F_MAX, F_MAX], using |a| so perifocal coordinates
        // stay in the standard form x = |a| (e - cosh F),
        // y = |a| sqrt(e^2 - 1) sinh F (F = 0 at periapsis).
        if !(a < 0.0 && e > 1.0) {
            return Vec::new();
        }
        let a_mag = -a;
        let sqrt_term = (e * e - 1.0).max(0.0).sqrt();
        for i in 0..segments {
            let anomaly = if segments == 1 {
                0.0
            } else {
                -HYPERBOLIC_ANOMALY_MAX
                    + 2.0 * HYPERBOLIC_ANOMALY_MAX * i as f64 / (segments - 1) as f64
            };
            let x_pf = a_mag * (e - anomaly.cosh());
            let y_pf = a_mag * sqrt_term * anomaly.sinh();
            points.push(p_dir * x_pf + q_dir * y_pf);
        }
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    // Reference case from docs/research/docking-nav.md §1: a planet
    // of mass 1e24 kg (mu = G * M) and a 1e6 m orbit.
    const MU: f64 = 6.674_30e13;
    const RADIUS: f64 = 1.0e6;

    fn assert_close(actual: f64, expected: f64, rel_tol: f64) {
        assert!(
            (actual - expected).abs() <= rel_tol * expected.abs().max(1.0),
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn circular_orbit_points_stay_at_orbital_radius() {
        let circular_speed = (MU / RADIUS).sqrt();
        let points = orbit_points(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, circular_speed, 0.0),
            MU,
            64,
        );
        assert_eq!(points.len(), 64);
        for p in &points {
            assert!(p.is_finite());
            assert_close(p.length(), RADIUS, 1.0e-9);
        }
        // E = 0 anchors on the ship for the near-circular case.
        assert_close(
            (points[0] - DVec3::new(RADIUS, 0.0, 0.0)).length(),
            0.0,
            1.0,
        );
    }

    #[test]
    fn eccentric_orbit_periapsis_and_apoapsis_distances() {
        // a = 1e6 m, e = 0.5: periapsis a(1-e) = 5e5 m,
        // apoapsis a(1+e) = 1.5e6 m. Start at periapsis.
        let a = 1.0e6;
        let e = 0.5;
        let periapsis = a * (1.0 - e);
        // Vis-viva at periapsis.
        let speed = (MU * (2.0 / periapsis - 1.0 / a)).sqrt();
        let points = orbit_points(
            DVec3::new(periapsis, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU,
            64,
        );
        assert_eq!(points.len(), 64);
        let min_r = points
            .iter()
            .map(|p| p.length())
            .fold(f64::INFINITY, f64::min);
        let max_r = points.iter().map(|p| p.length()).fold(0.0, f64::max);
        assert_close(min_r, periapsis, 1.0e-9);
        assert_close(max_r, a * (1.0 + e), 1.0e-9);
        // Sample 0 is periapsis; sample segments/2 is E = pi, apoapsis.
        assert_close(points[0].length(), periapsis, 1.0e-9);
        assert_close(points[32].length(), a * (1.0 + e), 1.0e-9);

        let elements = orbital_elements(
            DVec3::new(periapsis, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU,
        );
        assert_close(elements.a, a, 1.0e-9);
        assert_close(elements.e, e, 1.0e-9);
    }

    #[test]
    fn hyperbolic_case_returns_points() {
        // Start at periapsis moving faster than escape speed.
        let escape_speed = (2.0 * MU / RADIUS).sqrt();
        let speed = 1.5 * escape_speed;
        let points = orbit_points(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU,
            33,
        );
        assert_eq!(points.len(), 33);
        assert!(points.iter().all(|p| p.is_finite()));
        // Middle sample (F = 0) is periapsis, at the starting radius;
        // the branches recede symmetrically from it.
        assert_close(points[16].length(), RADIUS, 1.0e-9);
        assert_close(points[0].length(), points[32].length(), 1.0e-12);
        assert!(points[0].length() > RADIUS);
        assert!(points[32].length() > RADIUS);
        let min_r = points
            .iter()
            .map(|p| p.length())
            .fold(f64::INFINITY, f64::min);
        assert_close(min_r, RADIUS, 1.0e-9);

        let elements = orbital_elements(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU,
        );
        assert!(
            elements.e > 1.0,
            "eccentricity {} should be > 1",
            elements.e
        );
        assert!(
            elements.a < 0.0,
            "hyperbolic semi-major axis should be negative"
        );
        assert!(elements.period.is_nan(), "hyperbolic orbit has no period");
        assert!(!is_bound(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU
        ));
    }

    #[test]
    fn period_matches_keplers_third_law() {
        // Circular orbit: a = RADIUS.
        let circular_speed = (MU / RADIUS).sqrt();
        let circular = orbital_elements(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, circular_speed, 0.0),
            MU,
        );
        assert_close(circular.a, RADIUS, 1.0e-9);
        assert_close(circular.e, 0.0, 1.0);
        assert_close(
            circular.period,
            2.0 * PI * (RADIUS.powi(3) / MU).sqrt(),
            1.0e-9,
        );
        assert!(is_bound(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, circular_speed, 0.0),
            MU
        ));

        // Eccentric orbit with a = 2e6 m: period depends only on a.
        let a = 2.0e6;
        let e = 0.3;
        let periapsis = a * (1.0 - e);
        let speed = (MU * (2.0 / periapsis - 1.0 / a)).sqrt();
        let eccentric = orbital_elements(
            DVec3::new(periapsis, 0.0, 0.0),
            DVec3::new(0.0, speed, 0.0),
            MU,
        );
        assert_close(eccentric.a, a, 1.0e-9);
        assert_close(eccentric.e, e, 1.0e-9);
        assert_close(eccentric.period, 2.0 * PI * (a.powi(3) / MU).sqrt(), 1.0e-9);
    }

    #[test]
    fn radial_degenerate_returns_empty() {
        // Velocity parallel to position (bound speed): h = 0.
        let circular_speed = (MU / RADIUS).sqrt();
        assert!(
            orbit_points(
                DVec3::new(RADIUS, 0.0, 0.0),
                DVec3::new(circular_speed, 0.0, 0.0),
                MU,
                32
            )
            .is_empty()
        );
        // Zero velocity and zero segments are degenerate too.
        assert!(orbit_points(DVec3::new(RADIUS, 0.0, 0.0), DVec3::ZERO, MU, 32).is_empty());
        assert!(
            orbit_points(
                DVec3::new(RADIUS, 0.0, 0.0),
                DVec3::new(0.0, circular_speed, 0.0),
                MU,
                0
            )
            .is_empty()
        );
        // A radial state is still bound by energy, even though it has
        // no plane to sample.
        assert!(is_bound(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(circular_speed, 0.0, 0.0),
            MU
        ));
    }

    #[test]
    fn escape_speed_is_not_bound() {
        let escape_speed = (2.0 * MU / RADIUS).sqrt();
        assert!(!is_bound(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, escape_speed, 0.0),
            MU
        ));
        // The energy here is 0 up to rounding (it lands a few ulps
        // hyperbolic), so this is the e ~= 1, period-less boundary:
        // do not assert a parabolic `orbit_points` result, which
        // depends on the sign of that rounding error.
        let elements = orbital_elements(
            DVec3::new(RADIUS, 0.0, 0.0),
            DVec3::new(0.0, escape_speed, 0.0),
            MU,
        );
        assert_close(elements.e, 1.0, 1.0e-9);
        assert!(elements.period.is_nan());
    }
}
