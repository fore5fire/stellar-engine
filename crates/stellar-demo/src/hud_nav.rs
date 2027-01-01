//! Pure HUD relative-navigation formatting and nearest-target
//! selection.
//!
//! Presentation only: nothing here mutates [`PhysicsState`], spawns
//! entities, or reads wall-clock time. The demo's `update_hud`
//! system (wiring still to be added) is expected to look up the ship
//! and its [`nearest_target`], compute a
//! [`stellar_engine::dock::RelativeNav`] with
//! [`stellar_engine::dock::relative_nav`] /
//! [`stellar_engine::dock::relative_nav_state`], and print
//! [`format_relative_nav`] as one HUD line.
//!
//! Sign conventions (matching `RelativeNav` in `stellar-engine`):
//!
//! * `closure > 0`: the target is approaching the ship along the
//!   line of sight; `closure < 0`: receding. Closure is a rate
//!   (m/s), always printed with an explicit sign.
//! * `lateral` is the magnitude of the transverse (perpendicular to
//!   the line of sight) relative velocity, so it is always `>= 0`
//!   and printed unsigned. Note it is a *speed*, not a positional
//!   offset: [`RelativeNav`] carries no lateral distance.
//! * Time-to-contact (TTC) is `range / closure` and is only
//!   meaningful while approaching (`closure > 0`); otherwise `--`
//!   is printed instead of a misleading number.

use stellar_engine::dock::RelativeNav;
use stellar_engine::physics::{BodyId, Kind, Vec3d};
use stellar_engine::render::PhysicsState;

use crate::system::MIN_GRAVITATING_MASS;

/// One-line HUD readout for a ship/target [`RelativeNav`], e.g.
/// `RNG 100 m  CLS +10 m/s  LAT 0 m/s  TTC 10 s`.
///
/// Range and speeds use scale-adaptive units (m / km / Mm / Gm and
/// m/s / km/s / Mm/s) so the line stays readable from dock range to
/// binary-star separation. TTC is shown as `s`, `min`, `h`, or `d`;
/// it is `--` when the target is not closing (`closure <= 0`).
/// Non-finite (or negative-range) input yields all `--` fields
/// rather than printing `NaN` / `inf`.
pub fn format_relative_nav(nav: &RelativeNav) -> String {
    if !nav.range.is_finite()
        || nav.range < 0.0
        || !nav.closure.is_finite()
        || !nav.lateral.is_finite()
    {
        return "RNG --  CLS --  LAT --  TTC --".to_string();
    }
    let ttc = if nav.closure > 0.0 {
        format_duration(nav.range / nav.closure)
    } else {
        "--".to_string()
    };
    format!(
        "RNG {}  CLS {}  LAT {}  TTC {}",
        format_distance(nav.range),
        format_speed_signed(nav.closure),
        format_speed_unsigned(nav.lateral),
        ttc
    )
}

/// Nearest massive body to `ship_id`, by barycentric distance.
///
/// "Massive" means `mass > MIN_GRAVITATING_MASS` (the same
/// threshold `update_predicted_orbit` uses for its central body;
/// strictly greater, so a body exactly at the threshold does not
/// qualify). The ship itself, any body whose kind is
/// [`Kind::Ship`], and every id in `exclude` are skipped, as are
/// bodies with non-finite mass or a non-finite separation. Ties
/// resolve to the first body in `PhysicsWorld::bodies` order.
/// Returns `None` when the ship is absent or no candidate qualifies.
///
/// The returned tuple is `(target_id, target_position,
/// target_velocity)` in barycentric f64 coordinates — the target's
/// own state, not vectors relative to the ship. Callers compute
/// [`RelativeNav`] from it with `relative_nav(ship, target)` or
/// `relative_nav_state(ship.position, ship.velocity, position,
/// velocity)`.
pub fn nearest_target(
    state: &PhysicsState,
    ship_id: BodyId,
    exclude: &[BodyId],
) -> Option<(BodyId, Vec3d, Vec3d)> {
    let ship = state.body(ship_id)?;
    let mut best: Option<(BodyId, Vec3d, Vec3d, f64)> = None; // (id, pos, vel, dist^2)
    for candidate in &state.world.bodies {
        if candidate.id == ship_id
            || candidate.kind == Kind::Ship
            || exclude.contains(&candidate.id)
        {
            continue;
        }
        if !(candidate.mass.is_finite() && candidate.mass > MIN_GRAVITATING_MASS) {
            continue;
        }
        let dist_sq = (candidate.position - ship.position).length_squared();
        if !dist_sq.is_finite() {
            continue;
        }
        if best.is_none_or(|(_, _, _, best_dist_sq)| dist_sq < best_dist_sq) {
            best = Some((
                candidate.id,
                candidate.position,
                candidate.velocity,
                dist_sq,
            ));
        }
    }
    best.map(|(id, position, velocity, _)| (id, position, velocity))
}

/// Distance in metres, scale-adaptive: `m`, `km`, `Mm`, `Gm`.
fn format_distance(metres: f64) -> String {
    if metres < 1_000.0 {
        format!("{metres:.0} m")
    } else if metres < 1_000_000.0 {
        format!("{:.2} km", metres / 1_000.0)
    } else if metres < 1_000_000_000.0 {
        format!("{:.2} Mm", metres / 1_000_000.0)
    } else {
        format!("{:.2} Gm", metres / 1_000_000_000.0)
    }
}

/// Signed speed (closure): explicit `+`/`-`, scale-adaptive by
/// magnitude: `m/s`, `km/s`, `Mm/s`.
fn format_speed_signed(speed: f64) -> String {
    let magnitude = speed.abs();
    if magnitude < 1_000.0 {
        format!("{speed:+.0} m/s")
    } else if magnitude < 1_000_000.0 {
        format!("{:+.2} km/s", speed / 1_000.0)
    } else {
        format!("{:+.2} Mm/s", speed / 1_000_000.0)
    }
}

/// Unsigned speed magnitude (lateral): `m/s`, `km/s`, `Mm/s`.
fn format_speed_unsigned(speed: f64) -> String {
    let magnitude = speed.abs();
    if magnitude < 1_000.0 {
        format!("{magnitude:.0} m/s")
    } else if magnitude < 1_000_000.0 {
        format!("{:.2} km/s", magnitude / 1_000.0)
    } else {
        format!("{:.2} Mm/s", magnitude / 1_000_000.0)
    }
}

/// Duration in seconds, scale-adaptive: `s`, `min`, `h`, `d`.
fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() {
        "--".to_string()
    } else if seconds < 60.0 {
        format!("{seconds:.0} s")
    } else if seconds < 3_600.0 {
        format!("{:.1} min", seconds / 60.0)
    } else if seconds < 86_400.0 {
        format!("{:.2} h", seconds / 3_600.0)
    } else {
        format!("{:.2} d", seconds / 86_400.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::physics::{Body, PhysicsWorld};

    fn nav(range: f64, closure: f64, lateral: f64) -> RelativeNav {
        RelativeNav {
            range,
            closure,
            lateral,
        }
    }

    fn body(id: u64, kind: Kind, mass: f64, position: Vec3d, velocity: Vec3d) -> Body {
        let mut body = Body::new(BodyId(id), format!("body-{id}"), kind, mass, 100.0);
        body.position = position;
        body.velocity = velocity;
        body
    }

    fn state_with(bodies: Vec<Body>) -> PhysicsState {
        let mut world = PhysicsWorld::new();
        for body in bodies {
            world.add(body);
        }
        PhysicsState::new(world)
    }

    // -- format_relative_nav ---------------------------------------------

    #[test]
    fn format_head_on_closing() {
        assert_eq!(
            format_relative_nav(&nav(100.0, 10.0, 0.0)),
            "RNG 100 m  CLS +10 m/s  LAT 0 m/s  TTC 10 s"
        );
    }

    #[test]
    fn format_receding_has_no_time_to_contact() {
        assert_eq!(
            format_relative_nav(&nav(100.0, -5.0, 0.0)),
            "RNG 100 m  CLS -5 m/s  LAT 0 m/s  TTC --"
        );
    }

    #[test]
    fn format_crossing_zero_closure_shows_lateral_only() {
        assert_eq!(
            format_relative_nav(&nav(100.0, 0.0, 10.0)),
            "RNG 100 m  CLS +0 m/s  LAT 10 m/s  TTC --"
        );
    }

    #[test]
    fn format_mixed_closing_and_lateral() {
        // 100 m along, closing 6, crossing 8 (the dock.rs fixture).
        assert_eq!(
            format_relative_nav(&nav(100.0, 6.0, 8.0)),
            "RNG 100 m  CLS +6 m/s  LAT 8 m/s  TTC 17 s"
        );
    }

    #[test]
    fn format_km_scaling_for_range_and_speeds() {
        // 12_345 m at +1500 m/s closing, 2500 m/s lateral:
        // TTC = 12345 / 1500 = 8.23 s -> "8 s".
        assert_eq!(
            format_relative_nav(&nav(12_345.0, 1_500.0, 2_500.0)),
            "RNG 12.35 km  CLS +1.50 km/s  LAT 2.50 km/s  TTC 8 s"
        );
        // Negative closure scales by magnitude, keeping its sign.
        assert_eq!(
            format_relative_nav(&nav(12_345.0, -2_500.0, 0.0)),
            "RNG 12.35 km  CLS -2.50 km/s  LAT 0 m/s  TTC --"
        );
    }

    #[test]
    fn format_megametre_range_and_minute_ttc() {
        // Binary-star scale: 2.36e8 m closing at 280 km/s ->
        // TTC = 842.857 s = 14.0476 min -> "14.0 min".
        assert_eq!(
            format_relative_nav(&nav(2.36e8, 280_000.0, 0.0)),
            "RNG 236.00 Mm  CLS +280.00 km/s  LAT 0 m/s  TTC 14.0 min"
        );
    }

    #[test]
    fn format_gigametre_range_and_megametre_speed() {
        // 1.5e9 / 1.5e6 = 1000 s = 16.666... min -> "16.7 min".
        assert_eq!(
            format_relative_nav(&nav(1.5e9, 1.5e6, 2.0e6)),
            "RNG 1.50 Gm  CLS +1.50 Mm/s  LAT 2.00 Mm/s  TTC 16.7 min"
        );
    }

    #[test]
    fn format_ttc_unit_boundaries() {
        assert_eq!(
            format_relative_nav(&nav(59.0, 1.0, 0.0)),
            "RNG 59 m  CLS +1 m/s  LAT 0 m/s  TTC 59 s"
        );
        assert_eq!(
            format_relative_nav(&nav(60.0, 1.0, 0.0)),
            "RNG 60 m  CLS +1 m/s  LAT 0 m/s  TTC 1.0 min"
        );
        assert_eq!(
            format_relative_nav(&nav(3_600.0, 1.0, 0.0)),
            "RNG 3.60 km  CLS +1 m/s  LAT 0 m/s  TTC 1.00 h"
        );
        assert_eq!(
            format_relative_nav(&nav(172_800.0, 1.0, 0.0)),
            "RNG 172.80 km  CLS +1 m/s  LAT 0 m/s  TTC 2.00 d"
        );
    }

    #[test]
    fn format_coincident_range() {
        // Zero range, no closure: no TTC.
        assert_eq!(
            format_relative_nav(&nav(0.0, 0.0, 5.0)),
            "RNG 0 m  CLS +0 m/s  LAT 5 m/s  TTC --"
        );
        // Zero range but formally closing: already at contact.
        assert_eq!(
            format_relative_nav(&nav(0.0, 5.0, 0.0)),
            "RNG 0 m  CLS +5 m/s  LAT 0 m/s  TTC 0 s"
        );
    }

    #[test]
    fn format_non_finite_or_negative_range_is_all_dashes() {
        assert_eq!(
            format_relative_nav(&nav(f64::NAN, 1.0, 0.0)),
            "RNG --  CLS --  LAT --  TTC --"
        );
        assert_eq!(
            format_relative_nav(&nav(100.0, f64::INFINITY, 0.0)),
            "RNG --  CLS --  LAT --  TTC --"
        );
        assert_eq!(
            format_relative_nav(&nav(-1.0, 1.0, 0.0)),
            "RNG --  CLS --  LAT --  TTC --"
        );
    }

    // -- nearest_target ---------------------------------------------------

    #[test]
    fn nearest_picks_nearest_massive_not_nearest_overall() {
        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            // Nearest overall, but far below the gravitating threshold.
            body(
                2,
                Kind::Asteroid,
                1.0e6,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                3,
                Kind::Planet,
                1.0e24,
                Vec3d::new(1_000.0, 0.0, 0.0),
                Vec3d::new(0.0, 42.0, 0.0),
            ),
            body(
                4,
                Kind::Star,
                1.0e30,
                Vec3d::new(0.0, 5_000.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        let (id, position, velocity) = nearest_target(&state, BodyId(1), &[]).expect("planet");
        assert_eq!(id, BodyId(3));
        assert_eq!(position, Vec3d::new(1_000.0, 0.0, 0.0));
        assert_eq!(velocity, Vec3d::new(0.0, 42.0, 0.0));
    }

    #[test]
    fn nearest_excludes_ship_and_exclusion_list() {
        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            // A second, massive ship-kind body: excluded by kind.
            body(
                2,
                Kind::Ship,
                1.0e12,
                Vec3d::new(10.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                3,
                Kind::Planet,
                1.0e24,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                4,
                Kind::Planet,
                1.0e24,
                Vec3d::new(200.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        assert_eq!(
            nearest_target(&state, BodyId(1), &[]).map(|(id, _, _)| id),
            Some(BodyId(3))
        );
        assert_eq!(
            nearest_target(&state, BodyId(1), &[BodyId(3)]).map(|(id, _, _)| id),
            Some(BodyId(4))
        );
        // Excluding every candidate (and an id that does not exist) -> None.
        assert_eq!(
            nearest_target(&state, BodyId(1), &[BodyId(3), BodyId(4), BodyId(99)]),
            None
        );
    }

    #[test]
    fn nearest_mass_threshold_is_strict() {
        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            body(
                2,
                Kind::Planet,
                MIN_GRAVITATING_MASS,
                Vec3d::new(50.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                3,
                Kind::Planet,
                MIN_GRAVITATING_MASS + 1.0,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        assert_eq!(
            nearest_target(&state, BodyId(1), &[]).map(|(id, _, _)| id),
            Some(BodyId(3))
        );
    }

    #[test]
    fn nearest_tie_keeps_first_in_world_order() {
        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            body(
                2,
                Kind::Planet,
                1.0e24,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                3,
                Kind::Planet,
                1.0e24,
                Vec3d::new(-100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        assert_eq!(
            nearest_target(&state, BodyId(1), &[]).map(|(id, _, _)| id),
            Some(BodyId(2))
        );
    }

    #[test]
    fn nearest_none_when_ship_missing_or_no_massive_body() {
        let empty = state_with(vec![]);
        assert_eq!(nearest_target(&empty, BodyId(1), &[]), None);

        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            body(
                2,
                Kind::Asteroid,
                1.0e6,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        assert_eq!(nearest_target(&state, BodyId(99), &[]), None);
        assert_eq!(nearest_target(&state, BodyId(1), &[]), None);
    }

    #[test]
    fn nearest_skips_non_finite_candidate() {
        let state = state_with(vec![
            body(1, Kind::Ship, 1.5e9, Vec3d::ZERO, Vec3d::ZERO),
            body(
                2,
                Kind::Star,
                1.0e30,
                Vec3d::new(f64::NAN, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            body(
                3,
                Kind::Planet,
                1.0e24,
                Vec3d::new(100.0, 0.0, 0.0),
                Vec3d::ZERO,
            ),
        ]);
        assert_eq!(
            nearest_target(&state, BodyId(1), &[]).map(|(id, _, _)| id),
            Some(BodyId(3))
        );
    }
}
