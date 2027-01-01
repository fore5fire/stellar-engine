//! Swept (continuous) sphere-vs-sphere collision detection for the ship.
//!
//! Bevy-free, f64, SI units. Design follows `docs/research/collision.md`:
//! exact relative-motion quadratic for the narrow phase (§1), ship-centric
//! uniform spatial hash with Amanatides–Woo segment traversal for the broad
//! phase (§3). No integrator behaviour is changed here; this module only
//! *predicts* impacts from a substep-start state.
//!
//! ## Narrow phase
//!
//! [`time_of_impact`] takes only relative quantities — `d0 = p_A(0) - p_B(0)`
//! and `delta = (v_A - v_B) * h` — and solves `|d0 + s·delta| = r_A + r_B`
//! for `s ∈ [0, 1]` with the cancellation-safe `q`-form. It is exact for
//! straight-segment motion, hence speed-invariant: no terminal velocity, no
//! tunnelling at any relative speed. Callers must compute `d0`/`delta` from
//! positions relative to the ship (local frame), not by subtracting
//! barycentric absolutes far from the origin (§1.4).
//!
//! ## Broad phase
//!
//! [`CollisionGrid::build`] snapshots every body with `radius > 0` (the
//! chord `start -> start + v·dt`) into a uniform hash of 1024 km cells.
//! Bodies with `radius > 256 km` (`cell_size / 4`) go on a `large_bodies`
//! list instead — hashing a star-sized sphere would fill thousands of
//! cells. Rebuild from scratch per substep: at N ≈ 2250 this is µs-scale
//! next to the O(N²) gravity step and avoids stale-cell bookkeeping.
//! [`CollisionGrid::query`] walks the ship's swept segment with an
//! Amanatides–Woo DDA, expanding each visited cell by the ship radius plus
//! the largest small-body radius (so the ship's swept *sphere*, not just
//! its centreline, is covered), then applies the swept-AABB reject and the
//! relative closest-approach prefilter. It returns *candidates only* —
//! [`earliest_impact`] runs the narrow phase over them.
//!
//! ## Substep / TOI re-simulation policy (§4)
//!
//! This module never steps the world. The intended caller loop is:
//!
//! 1. Hold the substep-start state (`state0`); call [`earliest_impact`]
//!    with the substep length `h`. It predicts the chord `state0 ->
//!    state0 + v·h` with constant velocities (the same straight-segment
//!    approximation the integrator's chord uses, §4.1). Calling it after
//!    stepping would be wrong: positions/velocities would already be at
//!    `t + h` and gravity kicks would have altered the velocities.
//! 2. If an event is returned, advance *all* bodies by chord interpolation
//!    to `t* = state0 + s*·(state1 - state0)` (O(N), no extra integrator
//!    calls — re-integrating with `dt = t*` is strictly more accurate for
//!    the other bodies' gravity during the partial step and is the
//!    documented upgrade path if chord error ever matters at valid `h`).
//! 3. Fire the impact event; the game/demo owns the policy (destroy,
//!    bounce, stop, dock, ignore). The kernel only guarantees the
//!    *earliest* hit wins.
//! 4. Re-query the remainder of the substep (`t* -> state1`) against the
//!    post-response state. Cap the loop at 4 impacts per substep; on
//!    exhaustion stop the ship rather than loop forever.
//! 5. Re-fire suppression: a hit at exactly `s = 1` leaves the next
//!    substep starting in contact, which the `c <= 0` early-out reports
//!    again at `s = 0`. Suppress with a one-substep "just impacted body"
//!    stamp, or have every response move the ship out of contact
//!    (bounce / push-out). Pick one at the call site — the kernel
//!    deliberately does not remember state between calls.

use super::{Body, BodyId, PhysicsWorld, Vec3d};
use std::collections::{HashMap, HashSet};

/// Broad-phase cell edge length, meters (1024 km, brief §3.2).
pub const CELL_SIZE_M: f64 = 1_024_000.0;

/// Bodies strictly larger than this are kept on the unconditional
/// `large_bodies` list instead of being hashed: `CELL_SIZE_M / 4` (§3.2).
pub const LARGE_BODY_THRESHOLD_M: f64 = CELL_SIZE_M / 4.0;

/// Relative tolerance for treating a slightly negative discriminant as a
/// grazing (tangent) hit instead of a miss (§1.4). Only converts
/// rounding-level misses into a touch at closest approach.
const GRAZING_TOL: f64 = 1e-12;

/// A narrow-phase hit. `s` is the substep parameter in `[0, 1]` at first
/// contact; `normal` is the unit vector from B toward A at contact
/// (`d(s*) / |d(s*)|`); `rel_disp_at_hit` is the relative displacement
/// `d(s*) = d0 + s*·delta` at contact (its length is `radius_sum`, except
/// for the `s = 0` overlap early-out, where it is `d0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub s: f64,
    pub normal: Vec3d,
    pub rel_disp_at_hit: Vec3d,
}

/// Earliest impact of the ship over one substep, as reported by
/// [`earliest_impact`]. `toi_s` is in seconds from substep start
/// (`s * dt`); `relative_speed` is `|v_ship - v_body|` in m/s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionEvent {
    pub body: BodyId,
    pub toi_s: f64,
    pub normal: Vec3d,
    pub relative_speed: f64,
}

/// Exact time of impact between two spheres moving on straight segments
/// over one substep, or `None` if they do not touch within `s ∈ [0, 1]`.
///
/// `d0` is the relative position at substep start (`p_A - p_B`), `delta`
/// the relative displacement over the substep (`(v_A - v_B) * h`), and
/// `radius_sum` the sum of collision radii. Non-finite inputs or a
/// negative radius sum yield `None` rather than poisoning callers.
pub fn time_of_impact(d0: Vec3d, delta: Vec3d, radius_sum: f64) -> Option<Hit> {
    // Non-finite or negative inputs return None (rather than poisoning
    // callers with NaN); no debug_assert here so debug and release agree.
    if !(d0.x.is_finite()
        && d0.y.is_finite()
        && d0.z.is_finite()
        && delta.x.is_finite()
        && delta.y.is_finite()
        && delta.z.is_finite()
        && radius_sum.is_finite()
        && radius_sum >= 0.0)
    {
        return None;
    }

    let a = delta.dot(delta);
    let b = 2.0 * d0.dot(delta);
    let c = d0.dot(d0) - radius_sum * radius_sum;

    // No relative motion: contact only if already overlapping.
    if a == 0.0 {
        return if c <= 0.0 {
            Some(hit_at_zero(d0))
        } else {
            None
        };
    }
    // Already overlapping (including centre containment): report s = 0,
    // never the exit root. Response policy is the caller's (§4.2).
    if c <= 0.0 {
        return Some(hit_at_zero(d0));
    }
    // Receding from a non-overlap: closest approach is at s = 0.
    if b >= 0.0 {
        return None;
    }

    let mut disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        if disc >= -GRAZING_TOL * b * b {
            disc = 0.0; // grazing, lost to rounding
        } else {
            return None;
        }
    }

    // Cancellation-safe q-form: b < 0 here, so q is the large root's
    // numerator and c / q recovers the small (entry) root accurately.
    let q = -0.5 * (b - disc.sqrt());
    let s = c / q;
    if !(0.0..=1.0).contains(&s) {
        return None;
    }

    let rel_disp_at_hit = d0 + delta * s;
    let len = rel_disp_at_hit.length();
    let normal = if len == 0.0 {
        // Exact centre hit with R == 0: any axis; contact point is the
        // shared centre regardless.
        Vec3d::X
    } else {
        rel_disp_at_hit / len
    };
    Some(Hit {
        s,
        normal,
        rel_disp_at_hit,
    })
}

fn hit_at_zero(d0: Vec3d) -> Hit {
    let len = d0.length();
    Hit {
        s: 0.0,
        normal: if len == 0.0 { Vec3d::X } else { d0 / len },
        rel_disp_at_hit: d0,
    }
}

type CellKey = (i64, i64, i64);

#[derive(Clone, Copy, Debug)]
struct BodySnapshot {
    id: BodyId,
    start: Vec3d,
    end: Vec3d,
    radius: f64,
}

/// Ship-centric uniform spatial hash, rebuilt per substep via
/// [`CollisionGrid::build`]. See the module docs for the layout.
pub struct CollisionGrid {
    cells: HashMap<CellKey, Vec<usize>>,
    /// Snapshot indices of bodies larger than [`LARGE_BODY_THRESHOLD_M`].
    large_bodies: Vec<usize>,
    bodies: Vec<BodySnapshot>,
    /// Largest radius among hashed (small) bodies; used to inflate the
    /// DDA traversal so the ship's swept sphere is covered.
    max_small_radius: f64,
}

impl CollisionGrid {
    /// Snapshot `bodies` at their current positions and build the hash.
    /// Each body's chord end is `position + velocity * dt` (constant
    /// velocity over the substep, §4.1); the same `dt` must be passed to
    /// [`CollisionGrid::query`]. Bodies with `radius <= 0` are visual
    /// only and never inserted (§3.5).
    pub fn build(bodies: &[Body], dt: f64) -> Self {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let mut grid = CollisionGrid {
            cells: HashMap::new(),
            large_bodies: Vec::new(),
            bodies: Vec::with_capacity(bodies.len()),
            max_small_radius: 0.0,
        };
        for body in bodies {
            if !(body.radius > 0.0) || !body.radius.is_finite() {
                continue;
            }
            let snapshot = BodySnapshot {
                id: body.id,
                start: body.position,
                end: body.position + body.velocity * dt,
                radius: body.radius,
            };
            let index = grid.bodies.len();
            grid.bodies.push(snapshot);
            if body.radius > LARGE_BODY_THRESHOLD_M {
                grid.large_bodies.push(index);
            } else {
                grid.max_small_radius = grid.max_small_radius.max(body.radius);
                let min = cell_key(body.position - Vec3d::splat(body.radius));
                let max = cell_key(body.position + Vec3d::splat(body.radius));
                for cx in min.0..=max.0 {
                    for cy in min.1..=max.1 {
                        for cz in min.2..=max.2 {
                            grid.cells.entry((cx, cy, cz)).or_default().push(index);
                        }
                    }
                }
            }
        }
        grid
    }

    /// Ids of the bodies on the unconditional `large_bodies` list.
    pub fn large_bodies(&self) -> Vec<BodyId> {
        self.large_bodies
            .iter()
            .map(|&i| self.bodies[i].id)
            .collect()
    }

    /// Candidate bodies that might touch the ship over `[0, dt]`:
    /// DDA-traversed cells (plus `large_bodies`) filtered by swept-AABB
    /// overlap and the relative closest-approach prefilter. Narrow-phase
    /// TOI is *not* run here. The result is deduplicated and in the
    /// input order of [`CollisionGrid::build`].
    pub fn query(
        &self,
        ship_pos: Vec3d,
        ship_vel: Vec3d,
        ship_radius: f64,
        dt: f64,
    ) -> Vec<BodyId> {
        if !(ship_radius >= 0.0 && ship_radius.is_finite()) || !dt.is_finite() || dt <= 0.0 {
            return Vec::new();
        }
        let ship_end = ship_pos + ship_vel * dt;

        // Visit every cell the segment passes through, expanded by
        // ship_radius + max_small_radius so a body whose bounding sphere
        // overlaps the ship's swept sphere is always in a visited cell.
        // Bodies are inserted into every cell their bounding sphere
        // overlaps, so the expansion only needs to reach the body centre
        // (within ship_radius + its own radius of the segment).
        let inflation = ship_radius + self.max_small_radius;
        let neighbour = (inflation / CELL_SIZE_M).floor() as i64 + 1;

        let mut seen: HashSet<usize> = HashSet::new();
        let mut candidates: Vec<usize> = Vec::new();
        for cell in dda_cells(ship_pos, ship_end) {
            for dx in -neighbour..=neighbour {
                for dy in -neighbour..=neighbour {
                    for dz in -neighbour..=neighbour {
                        if let Some(indices) =
                            self.cells.get(&(cell.0 + dx, cell.1 + dy, cell.2 + dz))
                        {
                            for &index in indices {
                                if seen.insert(index) {
                                    candidates.push(index);
                                }
                            }
                        }
                    }
                }
            }
        }
        for &index in &self.large_bodies {
            if seen.insert(index) {
                candidates.push(index);
            }
        }
        candidates.sort_unstable();

        candidates
            .into_iter()
            .filter(|&index| {
                let body = &self.bodies[index];
                swept_aabb_overlap(ship_pos, ship_end, ship_radius, body)
                    && closest_approach_within(
                        ship_pos,
                        ship_vel,
                        dt,
                        body,
                        ship_radius + body.radius,
                    )
            })
            .map(|index| self.bodies[index].id)
            .collect()
    }
}

fn cell_key(p: Vec3d) -> CellKey {
    (
        (p.x / CELL_SIZE_M).floor() as i64,
        (p.y / CELL_SIZE_M).floor() as i64,
        (p.z / CELL_SIZE_M).floor() as i64,
    )
}

/// Amanatides–Woo voxel traversal: every cell intersected by the segment
/// `from -> to` (parameterised by `t ∈ [0, 1]`), in traversal order.
fn dda_cells(from: Vec3d, to: Vec3d) -> Vec<CellKey> {
    let dir = to - from;
    let mut cell = cell_key(from);
    let step = (
        dir.x.signum() as i64,
        dir.y.signum() as i64,
        dir.z.signum() as i64,
    );
    let t_delta = (
        if dir.x == 0.0 {
            f64::INFINITY
        } else {
            CELL_SIZE_M / dir.x.abs()
        },
        if dir.y == 0.0 {
            f64::INFINITY
        } else {
            CELL_SIZE_M / dir.y.abs()
        },
        if dir.z == 0.0 {
            f64::INFINITY
        } else {
            CELL_SIZE_M / dir.z.abs()
        },
    );
    let mut t_max = (
        first_boundary_t(from.x, cell.0, step.0, dir.x),
        first_boundary_t(from.y, cell.1, step.1, dir.y),
        first_boundary_t(from.z, cell.2, step.2, dir.z),
    );

    let mut visited = Vec::with_capacity(8);
    visited.push(cell);
    loop {
        // Advance along the axis whose boundary is reached first.
        let (axis, t) = if t_max.0 <= t_max.1 && t_max.0 <= t_max.2 {
            (0, t_max.0)
        } else if t_max.1 <= t_max.2 {
            (1, t_max.1)
        } else {
            (2, t_max.2)
        };
        if !(t <= 1.0) {
            break;
        }
        match axis {
            0 => {
                cell.0 += step.0;
                t_max.0 += t_delta.0;
            }
            1 => {
                cell.1 += step.1;
                t_max.1 += t_delta.1;
            }
            _ => {
                cell.2 += step.2;
                t_max.2 += t_delta.2;
            }
        }
        visited.push(cell);
    }
    visited
}

/// Parameter `t` at which the ray first leaves the current cell along one
/// axis; infinity for zero direction.
fn first_boundary_t(origin: f64, cell: i64, step: i64, dir: f64) -> f64 {
    if dir == 0.0 {
        return f64::INFINITY;
    }
    let boundary = if step > 0 {
        (cell as f64 + 1.0) * CELL_SIZE_M
    } else {
        cell as f64 * CELL_SIZE_M
    };
    (boundary - origin) / dir
}

/// Swept-AABB overlap of the ship's and the candidate's swept spheres
/// (`min/max(start, end) ± radius`). Necessary, not sufficient (§3.3).
fn swept_aabb_overlap(
    ship_start: Vec3d,
    ship_end: Vec3d,
    ship_radius: f64,
    body: &BodySnapshot,
) -> bool {
    let ship_min = ship_start.min(ship_end) - Vec3d::splat(ship_radius);
    let ship_max = ship_start.max(ship_end) + Vec3d::splat(ship_radius);
    let body_min = body.start.min(body.end) - Vec3d::splat(body.radius);
    let body_max = body.start.max(body.end) + Vec3d::splat(body.radius);
    ship_min.x <= body_max.x
        && body_min.x <= ship_max.x
        && ship_min.y <= body_max.y
        && body_min.y <= ship_max.y
        && ship_min.z <= body_max.z
        && body_min.z <= ship_max.z
}

/// Relative closest-approach prefilter (§3.3): true iff the minimum
/// distance between the two chords over the substep is within
/// `radius_sum` (with a conservative relative epsilon so rounding-level
/// grazing cases reach the narrow phase, which applies its own clamp).
fn closest_approach_within(
    ship_pos: Vec3d,
    ship_vel: Vec3d,
    dt: f64,
    body: &BodySnapshot,
    radius_sum: f64,
) -> bool {
    let d0 = ship_pos - body.start;
    let delta = (ship_end_of(ship_pos, ship_vel, dt) - ship_pos) - (body.end - body.start);
    let a = delta.dot(delta);
    let s_star = if a == 0.0 {
        0.0
    } else {
        (-(d0.dot(delta)) / a).clamp(0.0, 1.0)
    };
    let min_dist = (d0 + delta * s_star).length();
    min_dist <= radius_sum * (1.0 + 1e-12) + 1e-12
}

fn ship_end_of(ship_pos: Vec3d, ship_vel: Vec3d, dt: f64) -> Vec3d {
    ship_pos + ship_vel * dt
}

/// Earliest ship impact over one substep, or `None`.
///
/// `world` must hold the **substep-start** state; bodies are predicted
/// forward by `dt` at constant velocity (see the module docs for the
/// full TOI re-simulation policy). Runs the broad phase
/// ([`CollisionGrid::query`]) then the narrow phase
/// ([`time_of_impact`]) over the candidates and returns the smallest `s`.
/// The ship itself is never reported. This does not modify `world` and
/// does not change integrator stepping.
pub fn earliest_impact(world: &PhysicsWorld, ship_id: BodyId, dt: f64) -> Option<CollisionEvent> {
    if !dt.is_finite() || dt <= 0.0 {
        return None;
    }
    let ship = world.get(ship_id)?;
    if !(ship.radius >= 0.0 && ship.radius.is_finite()) {
        return None;
    }

    let grid = CollisionGrid::build(&world.bodies, dt);
    let candidates = grid.query(ship.position, ship.velocity, ship.radius, dt);

    let mut earliest: Option<(f64, CollisionEvent)> = None;
    for candidate in candidates {
        if candidate == ship_id {
            continue;
        }
        let body = world.get(candidate)?;
        let d0 = ship.position - body.position;
        let delta = (ship.velocity - body.velocity) * dt;
        if let Some(hit) = time_of_impact(d0, delta, ship.radius + body.radius) {
            if earliest.as_ref().is_none_or(|(s, _)| hit.s < *s) {
                earliest = Some((
                    hit.s,
                    CollisionEvent {
                        body: candidate,
                        toi_s: hit.s * dt,
                        normal: hit.normal,
                        relative_speed: (ship.velocity - body.velocity).length(),
                    },
                ));
            }
        }
    }
    earliest.map(|(_, event)| event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{C, Kind};

    const R: f64 = 20.0;

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn head_on_09c_analytic_toi() {
        // Brief §1.3 worked example: distance 1000 m, R = 20 m, so contact
        // after 980 m at 0.9c. Choose h so the substep displacement is
        // exactly 1000 m; then s* = 0.98 and t* = 980 / 0.9c.
        let h = 1000.0 / (0.9 * C);
        let delta = Vec3d::new(-0.9 * C * h, 0.0, 0.0);
        let hit = time_of_impact(Vec3d::new(1000.0, 0.0, 0.0), delta, R).expect("head-on hit");
        assert!(approx(hit.s, 0.98, 1e-12), "s = {}", hit.s);
        assert!(
            approx(hit.s * h, 3.632_142_369_935_4e-6, 1e-18),
            "t* = {}",
            hit.s * h
        );
        assert!(
            hit.normal.distance(Vec3d::X) < 1e-12,
            "normal = {:?}",
            hit.normal
        );
        assert!(
            hit.rel_disp_at_hit.distance(Vec3d::new(R, 0.0, 0.0)) < 1e-9,
            "rel_disp = {:?}",
            hit.rel_disp_at_hit
        );
    }

    #[test]
    fn speed_invariance() {
        // Same geometry and same displacement (2000 m), speeds spanning
        // 1e-9c..0.999c: s* must be identical (contact after 1000 - 20 =
        // 980 m of the 2000 m displacement).
        for speed in [0.999 * C, 0.9 * C, 1e-9 * C] {
            let h = 2000.0 / speed;
            let hit = time_of_impact(
                Vec3d::new(1000.0, 0.0, 0.0),
                Vec3d::new(-speed * h, 0.0, 0.0),
                R,
            )
            .expect("hit at any speed");
            assert!(
                approx(hit.s, 980.0 / 2000.0, 1e-12),
                "speed {speed}: s = {}",
                hit.s
            );
        }
    }

    #[test]
    fn grazing_tangent_and_milli_mm_either_side() {
        let d0 = Vec3d::new(1000.0, R, 0.0);
        let delta = Vec3d::new(-1000.0, 0.0, 0.0);
        let hit = time_of_impact(d0, delta, R).expect("tangent is a hit");
        assert!(approx(hit.s, 1.0, 1e-12), "s = {}", hit.s);
        assert!(
            hit.normal.distance(Vec3d::Y) < 1e-12,
            "normal = {:?}",
            hit.normal
        );

        assert!(time_of_impact(Vec3d::new(1000.0, R + 0.001, 0.0), delta, R).is_none());
        let inside = time_of_impact(Vec3d::new(1000.0, R - 0.001, 0.0), delta, R)
            .expect("1 mm inside the tangent is a hit");
        assert!(inside.s < 1.0);
    }

    #[test]
    fn separating_and_receding() {
        let d0 = Vec3d::new(1000.0, 0.0, 0.0);
        // Straight away: discriminant would be positive, roots negative.
        assert!(time_of_impact(d0, Vec3d::new(1000.0, 0.0, 0.0), R).is_none());
        // Receding diagonally, b > 0 early-out.
        assert!(time_of_impact(d0, Vec3d::new(1000.0, 1000.0, 0.0), R).is_none());
        // Approaching but passes behind: both roots < 0.
        assert!(
            time_of_impact(
                Vec3d::new(-1000.0, 0.0, 0.0),
                Vec3d::new(-1000.0, 0.0, 0.0),
                R
            )
            .is_none()
        );
    }

    #[test]
    fn containment_reports_s_zero() {
        let hit = time_of_impact(Vec3d::new(10.0, 0.0, 0.0), Vec3d::new(-1000.0, 0.0, 0.0), R)
            .expect("overlap is a hit");
        assert_eq!(hit.s, 0.0);
        assert!(hit.normal.distance(Vec3d::X) < 1e-12);
        assert!(hit.rel_disp_at_hit.distance(Vec3d::new(10.0, 0.0, 0.0)) < 1e-12);

        // Coincident centres: still s = 0, with an arbitrary axis normal.
        let hit =
            time_of_impact(Vec3d::ZERO, Vec3d::new(5.0, 0.0, 0.0), R).expect("centres coincide");
        assert_eq!(hit.s, 0.0);
        assert!(approx(hit.normal.length(), 1.0, 1e-12));
    }

    #[test]
    fn stationary_target() {
        // Target at rest: delta is purely the ship's displacement.
        let hit = time_of_impact(
            Vec3d::new(1000.0, 0.0, 0.0),
            Vec3d::new(-1000.0, 0.0, 0.0),
            R,
        )
        .expect("hit");
        assert!(approx(hit.s, 0.98, 1e-12));
    }

    #[test]
    fn zero_relative_velocity() {
        assert!(time_of_impact(Vec3d::new(10.0, 0.0, 0.0), Vec3d::ZERO, R).is_some());
        assert!(time_of_impact(Vec3d::new(1000.0, 0.0, 0.0), Vec3d::ZERO, R).is_none());
    }

    #[test]
    fn substep_boundary() {
        let d0 = Vec3d::new(1000.0, 0.0, 0.0);
        // Root exactly at s = 1 is a hit.
        assert!(time_of_impact(d0, Vec3d::new(-980.0, 0.0, 0.0), R).is_some());
        // Root at s = 1 + 1e-9 is not this substep's hit.
        let delta = Vec3d::new(-980.0 / (1.0 + 1e-9), 0.0, 0.0);
        assert!(time_of_impact(d0, delta, R).is_none());
    }

    #[test]
    fn normal_direction_off_axis() {
        // d(s) stays on the ray from the origin through (1000, 100, 0).
        let d0 = Vec3d::new(1000.0, 100.0, 0.0);
        let delta = Vec3d::new(-1000.0, -100.0, 0.0);
        let hit = time_of_impact(d0, delta, R).expect("hit");
        let expected_s = 1.0 - R / d0.length();
        assert!(approx(hit.s, expected_s, 1e-12), "s = {}", hit.s);
        assert!(
            hit.normal.distance(d0 / d0.length()) < 1e-12,
            "normal = {:?}",
            hit.normal
        );
        assert!(approx(hit.rel_disp_at_hit.length(), R, 1e-9));
    }

    #[test]
    fn non_finite_inputs_return_none() {
        assert!(time_of_impact(Vec3d::new(f64::NAN, 0.0, 0.0), Vec3d::X, R).is_none());
        assert!(time_of_impact(Vec3d::X, Vec3d::new(f64::INFINITY, 0.0, 0.0), R).is_none());
        assert!(time_of_impact(Vec3d::X, Vec3d::X, -1.0).is_none());
    }

    #[test]
    fn symmetry_under_swapping_bodies() {
        let d0 = Vec3d::new(1234.0, -567.0, 890.0);
        let delta = Vec3d::new(-2000.0, 300.0, -400.0);
        let forward = time_of_impact(d0, delta, 800.0).expect("forward hit");
        let swapped = time_of_impact(-d0, -delta, 800.0).expect("swapped hit");
        assert!(approx(forward.s, swapped.s, 1e-12));
        assert!(forward.normal.distance(-swapped.normal) < 1e-12);
    }

    /// Deterministic xorshift64* PRNG (no `rand` dependency).
    struct XorShift64Star(u64);
    impl XorShift64Star {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn next_f64(&mut self) -> f64 {
            // Top 53 bits -> uniform in [0, 1).
            (self.next_u64() >> 11) as f64 / 9_007_199_254_740_992.0
        }
        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.next_f64()
        }
        fn random_dir(&mut self) -> Vec3d {
            // Rejection-sample a unit vector in the cube.
            loop {
                let v = Vec3d::new(
                    self.range(-1.0, 1.0),
                    self.range(-1.0, 1.0),
                    self.range(-1.0, 1.0),
                );
                let len2 = v.length_squared();
                if (1e-6..=1.0).contains(&len2) {
                    return v / len2.sqrt();
                }
            }
        }
    }

    #[test]
    fn brute_force_dense_sampling_comparison() {
        const CASES: usize = 300;
        const SAMPLES: usize = 2000;
        let mut rng = XorShift64Star(0x9E37_79B9_7F4A_7C15);
        let mut hits = 0usize;
        let mut misses = 0usize;

        for case in 0..CASES {
            let r_sum = rng.range(1.0, 1e5);
            let d0 = rng.random_dir() * rng.range(10.0, 1e6);
            let delta = if case % 2 == 0 {
                // Free random motion: |delta| up to 1e9 m.
                rng.random_dir() * rng.range(10.0, 1e9)
            } else {
                // Constructed guaranteed hit: place d(s_hit) on the
                // contact sphere, so a hit at exactly s_hit exists.
                let s_hit = rng.range(0.05, 0.95);
                let at_hit = rng.random_dir() * r_sum;
                (at_hit - d0) / s_hit
            };

            // Brute-force oracle: dense sampling of the segment.
            let step = 1.0 / SAMPLES as f64;
            let mut first_penetration: Option<f64> = None;
            let mut samples: Vec<(f64, f64)> = Vec::with_capacity(SAMPLES + 1);
            for i in 0..=SAMPLES {
                let s = i as f64 * step;
                let dist = (d0 + delta * s).length();
                samples.push((s, dist));
                if first_penetration.is_none() && dist <= r_sum {
                    first_penetration = Some(s);
                }
            }

            let hit = time_of_impact(d0, delta, r_sum);
            match hit {
                Some(h) => {
                    hits += 1;
                    assert!((0.0..=1.0).contains(&h.s), "case {case}: s = {}", h.s);
                    assert!(h.normal.is_finite(), "case {case}: normal not finite");
                    assert!(
                        approx(h.normal.length(), 1.0, 1e-9),
                        "case {case}: normal not unit"
                    );
                    if h.s > 0.0 {
                        // 1e-7 relative, not tighter: for near-grazing hits
                        // disc << b^2 and the discriminant's cancellation
                        // caps |d(s*)| accuracy at ~eps * b^2/disc. The
                        // root s itself stays accurate (q-form); the
                        // sampled-penetration assertions below are the
                        // strict anti-tunnelling oracle.
                        assert!(
                            approx(h.rel_disp_at_hit.length(), r_sum, r_sum * 1e-7 + 1e-9),
                            "case {case}: |rel_disp| = {}",
                            h.rel_disp_at_hit.length()
                        );
                    } else {
                        // s = 0 overlap early-out: rel_disp_at_hit is d0,
                        // whose length is <= r_sum by construction.
                        assert!(h.rel_disp_at_hit.length() <= r_sum);
                    }
                    // No sample strictly before s* - step may penetrate.
                    for &(s, dist) in &samples {
                        if s < h.s - step {
                            assert!(
                                dist > r_sum,
                                "case {case}: sample at s={s} penetrates (dist {dist} <= {r_sum}) before hit s={}",
                                h.s
                            );
                        }
                    }
                    // If sampling saw penetration, the root precedes the
                    // first penetrating sample.
                    if let Some(first) = first_penetration {
                        assert!(
                            h.s <= first + 1e-12,
                            "case {case}: hit s={} after first penetrating sample {first}",
                            h.s
                        );
                    }
                }
                None => {
                    misses += 1;
                    // A hit-free solver must not have sampled penetration
                    // *unless* the penetration window is narrower than the
                    // sampling step (possible for tiny R / huge delta);
                    // only assert the conservative implication: if a
                    // sample penetrates, the window spans a sample, and
                    // the solver's miss would be checked by (b) above for
                    // hits — here we assert the discriminant logic via a
                    // second, finer oracle around the closest approach.
                    if let Some(first) = first_penetration {
                        // Penetration was seen but solver missed: refine
                        // around the first penetrating sample; if the
                        // segment truly dips below R, this is a bug.
                        let s_star = closest_approach_s(d0, delta);
                        let min_dist = (d0 + delta * s_star).length();
                        assert!(
                            min_dist > r_sum || first > 1.0,
                            "case {case}: solver missed a real hit (min_dist {min_dist} <= {r_sum})"
                        );
                        let _ = first;
                    }
                }
            }
        }
        assert!(hits >= 100, "too few constructed hits: {hits}");
        assert!(misses > 0, "no misses generated");
    }

    fn closest_approach_s(d0: Vec3d, delta: Vec3d) -> f64 {
        let a = delta.dot(delta);
        if a == 0.0 {
            0.0
        } else {
            (-(d0.dot(delta)) / a).clamp(0.0, 1.0)
        }
    }

    fn make_body(id: u64, kind: Kind, radius: f64, position: Vec3d, velocity: Vec3d) -> Body {
        let mut body = Body::new(BodyId(id), format!("body-{id}"), kind, 1.0, radius);
        body.position = position;
        body.velocity = velocity;
        body
    }

    #[test]
    fn broad_phase_finds_true_hit_and_prunes_far_body() {
        let dt = 1.0;
        let bodies = vec![
            make_body(
                1,
                Kind::Ship,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(1.0e6, 0.0, 0.0),
            ),
            // True hit: closest approach 10 km < R = 20 km + 10 m.
            make_body(
                2,
                Kind::Planet,
                20_000.0,
                Vec3d::new(500_000.0, 10_000.0, 0.0),
                Vec3d::ZERO,
            ),
            // Far away: swept AABBs do not overlap.
            make_body(
                3,
                Kind::Planet,
                100_000.0,
                Vec3d::new(5.0e9, 0.0, 0.0),
                Vec3d::ZERO,
            ),
            // Near the ship's line but laterally beyond R: closest-approach reject.
            make_body(
                4,
                Kind::Asteroid,
                1_000.0,
                Vec3d::new(500_000.0, 500_000.0, 0.0),
                Vec3d::ZERO,
            ),
        ];
        let grid = CollisionGrid::build(&bodies, dt);
        let candidates = grid.query(Vec3d::ZERO, Vec3d::new(1.0e6, 0.0, 0.0), 10.0, dt);
        assert!(
            candidates.contains(&BodyId(2)),
            "true hit missing: {candidates:?}"
        );
        assert!(
            !candidates.contains(&BodyId(3)),
            "far body not pruned: {candidates:?}"
        );
        assert!(
            !candidates.contains(&BodyId(4)),
            "lateral miss not pruned: {candidates:?}"
        );
    }

    #[test]
    fn large_body_tested_unconditionally() {
        let dt = 1.0;
        let bodies = vec![
            make_body(
                1,
                Kind::Ship,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(1.0e6, 0.0, 0.0),
            ),
            // Star: radius > 256 km threshold. Its bounding sphere reaches
            // the ship's segment (3e6 m lateral < 7e6 m radius) but it is
            // never hashed, so only the unconditional list can find it.
            make_body(
                2,
                Kind::Star,
                7.0e6,
                Vec3d::new(500_000.0, 3.0e6, 0.0),
                Vec3d::ZERO,
            ),
            // Small body in a cell far from the segment.
            make_body(
                3,
                Kind::Asteroid,
                1_000.0,
                Vec3d::new(500_000.0, 2.0e6, 0.0),
                Vec3d::ZERO,
            ),
        ];
        let grid = CollisionGrid::build(&bodies, dt);
        assert_eq!(grid.large_bodies(), vec![BodyId(2)]);
        let candidates = grid.query(Vec3d::ZERO, Vec3d::new(1.0e6, 0.0, 0.0), 10.0, dt);
        assert!(
            candidates.contains(&BodyId(2)),
            "large body missing: {candidates:?}"
        );
        assert!(
            !candidates.contains(&BodyId(3)),
            "far small body not pruned: {candidates:?}"
        );
    }

    #[test]
    fn corner_body_reported_exactly_once() {
        let dt = 1.0;
        // Body centred on a cell corner: inserted into 8 cells.
        let corner = Vec3d::splat(CELL_SIZE_M);
        let bodies = vec![
            make_body(
                1,
                Kind::Ship,
                10.0,
                Vec3d::ZERO,
                Vec3d::new(2.0 * CELL_SIZE_M, 0.0, 0.0),
            ),
            make_body(2, Kind::Asteroid, 200_000.0, corner, Vec3d::ZERO),
        ];
        let grid = CollisionGrid::build(&bodies, dt);
        // Ship flies along the diagonal through the corner.
        let candidates = grid.query(
            Vec3d::ZERO,
            Vec3d::new(2.0 * CELL_SIZE_M, 2.0 * CELL_SIZE_M, 2.0 * CELL_SIZE_M),
            10.0,
            dt,
        );
        assert_eq!(
            candidates.iter().filter(|&&id| id == BodyId(2)).count(),
            1,
            "corner body reported more than once: {candidates:?}"
        );
    }

    #[test]
    fn earliest_impact_head_on_at_09c() {
        let mut world = PhysicsWorld::new();
        let ship = world.add(make_body(
            0,
            Kind::Ship,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(0.9 * C, 0.0, 0.0),
        ));
        // Planet 4e6 m ahead; substep displacement at 0.9c, h = 1/60 s
        // is ~4.494e6 m >> planet diameter, so only CCD catches it.
        world.add(make_body(
            0,
            Kind::Planet,
            100_000.0,
            Vec3d::new(4.0e6, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let dt = 1.0 / 60.0;
        let event = earliest_impact(&world, ship, dt).expect("impact expected");
        let expected_s = (4.0e6 - 100_010.0) / (0.9 * C * dt);
        assert!(
            approx(event.toi_s, expected_s * dt, 1e-9),
            "toi_s = {}",
            event.toi_s
        );
        // Ship sits behind the planet (west of it), so the normal from
        // B (planet) toward A (ship) at contact points in -X.
        assert!(
            event.normal.distance(Vec3d::NEG_X) < 1e-12,
            "normal = {:?}",
            event.normal
        );
        assert!(
            approx(event.relative_speed, 0.9 * C, 1e-6),
            "rel speed = {}",
            event.relative_speed
        );
    }

    #[test]
    fn earliest_impact_miss_returns_none() {
        let mut world = PhysicsWorld::new();
        let ship = world.add(make_body(
            0,
            Kind::Ship,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1.0e6, 0.0, 0.0),
        ));
        world.add(make_body(
            0,
            Kind::Planet,
            20_000.0,
            Vec3d::new(500_000.0, 1.0e6, 0.0),
            Vec3d::ZERO,
        ));
        assert!(earliest_impact(&world, ship, 1.0).is_none());
        assert!(earliest_impact(&world, BodyId(999), 1.0).is_none());
    }

    #[test]
    fn earliest_impact_picks_earliest_candidate() {
        let mut world = PhysicsWorld::new();
        let ship = world.add(make_body(
            0,
            Kind::Ship,
            10.0,
            Vec3d::ZERO,
            Vec3d::new(1.0e6, 0.0, 0.0),
        ));
        let near = world.add(make_body(
            0,
            Kind::Planet,
            10_000.0,
            Vec3d::new(300_000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        world.add(make_body(
            0,
            Kind::Planet,
            10_000.0,
            Vec3d::new(600_000.0, 0.0, 0.0),
            Vec3d::ZERO,
        ));
        let event = earliest_impact(&world, ship, 1.0).expect("impact expected");
        assert_eq!(event.body, near);
        assert!(
            approx(event.toi_s, (300_000.0 - 10_010.0) / 1.0e6, 1e-12),
            "toi_s = {}",
            event.toi_s
        );
    }
}
