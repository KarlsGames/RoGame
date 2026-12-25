//! Deterministic swept hit tests for the 2.5D plane.
//!
//! These are pure geometry helpers (no rapier dependency) so bullet and melee
//! resolution is deterministic and unit-testable independent of the physics
//! step. They back the spec §9 acceptance criterion "火繩槍 680 px 內零穿模"
//! (musket balls never tunnel through a target) by resolving the **nearest**
//! intersection along the shot rather than letting a fast projectile skip past
//! a collider between frames.
//!
//! All distances are in px.

use glam::Vec2;

/// Epsilon for degenerate segment/direction handling.
const EPS: f32 = 1e-6;

/// Closest point on the segment `a -> b` to point `p`.
#[must_use]
pub fn closest_point_on_segment(a: Vec2, b: Vec2, p: Vec2) -> Vec2 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= EPS {
        return a;
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    a + ab * t
}

/// Ray-vs-circle intersection distance.
///
/// The ray starts at `origin`, travels along unit-normalized `dir`, and is
/// clipped to `max_dist` px. Returns the distance to the **first** surface hit
/// in `[0, max_dist]`, or `None` on a miss. If `origin` is already inside the
/// circle, the hit distance is `0`.
///
/// This is the primitive that guarantees zero tunneling: a shot resolves to the
/// nearest circle it crosses, no matter how far `max_dist` is.
#[must_use]
pub fn ray_circle(
    origin: Vec2,
    dir: Vec2,
    max_dist: f32,
    center: Vec2,
    radius: f32,
) -> Option<f32> {
    let dir_len = dir.length();
    if dir_len <= EPS || max_dist <= 0.0 {
        return None;
    }
    let d = dir / dir_len; // unit direction
    let m = origin - center;
    // |m + t d|^2 = r^2  =>  t^2 + 2 b t + c = 0 with b = m·d, c = |m|^2 - r^2
    let b = m.dot(d);
    let c = m.length_squared() - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None; // ray line misses the circle entirely
    }
    let s = disc.sqrt();
    let t_enter = -b - s;
    let t_exit = -b + s;
    if t_exit < 0.0 {
        return None; // circle is entirely behind the ray
    }
    if t_enter >= 0.0 {
        // Ray starts outside; hit at the entry point if within range.
        if t_enter <= max_dist {
            Some(t_enter)
        } else {
            None
        }
    } else {
        // t_enter < 0 <= t_exit: origin is inside the circle -> immediate hit.
        Some(0.0)
    }
}

/// True when two circles overlap (distance <= sum of radii).
#[must_use]
pub fn circle_overlap(a_center: Vec2, a_radius: f32, b_center: Vec2, b_radius: f32) -> bool {
    let r = a_radius + b_radius;
    a_center.distance_squared(b_center) <= r * r
}

/// True when `p` lies inside (or on) the circle.
#[must_use]
pub fn point_in_circle(p: Vec2, center: Vec2, radius: f32) -> bool {
    p.distance_squared(center) <= radius * radius
}

/// Find the nearest circular target hit by a ray.
///
/// `targets` is a slice of `(center, radius)`. Returns `(index, distance)` of
/// the closest hit within `max_dist`, or `None`. This is the bullet resolution
/// entry point: the nearest target always wins, so a shot can never "pass
/// through" a closer enemy to reach a farther one (spec §9 zero-tunneling).
#[must_use]
pub fn first_hit_along_ray(
    origin: Vec2,
    dir: Vec2,
    max_dist: f32,
    targets: &[(Vec2, f32)],
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (i, &(center, radius)) in targets.iter().enumerate() {
        if let Some(dist) = ray_circle(origin, dir, max_dist, center, radius) {
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((i, dist));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_hits_circle_ahead() {
        // Ray from origin along +X; circle centered at (10, 0) r=2.
        let hit = ray_circle(Vec2::ZERO, Vec2::X, 100.0, Vec2::new(10.0, 0.0), 2.0);
        assert!((hit.unwrap() - 8.0).abs() < 1e-3, "entry at x=8");
    }

    #[test]
    fn ray_misses_circle_to_the_side() {
        let hit = ray_circle(Vec2::ZERO, Vec2::X, 100.0, Vec2::new(10.0, 5.0), 2.0);
        assert!(hit.is_none(), "circle offset off the ray axis");
    }

    #[test]
    fn ray_misses_circle_behind() {
        let hit = ray_circle(Vec2::ZERO, Vec2::X, 100.0, Vec2::new(-10.0, 0.0), 2.0);
        assert!(hit.is_none(), "circle behind the ray");
    }

    #[test]
    fn ray_respects_max_range() {
        // Circle at x=10 but range only 5 -> out of reach.
        let hit = ray_circle(Vec2::ZERO, Vec2::X, 5.0, Vec2::new(10.0, 0.0), 2.0);
        assert!(hit.is_none(), "hit beyond max_dist must be rejected");
    }

    #[test]
    fn musket_zero_tunneling_nearest_target_wins() {
        // Spec §9: a 680px shot must not tunnel past a near enemy to a far one.
        let origin = Vec2::ZERO;
        let dir = Vec2::X;
        let near = (Vec2::new(100.0, 0.0), 10.0);
        let far = (Vec2::new(400.0, 0.0), 10.0);
        let hit = first_hit_along_ray(origin, dir, 680.0, &[far, near]);
        let (idx, dist) = hit.expect("must hit something");
        assert_eq!(idx, 1, "the NEAR enemy (index 1) must win, not the far one");
        assert!((dist - 90.0).abs() < 1e-3, "hit at near enemy's near edge");
    }

    #[test]
    fn first_hit_none_when_all_miss() {
        let hit = first_hit_along_ray(Vec2::ZERO, Vec2::X, 680.0, &[(Vec2::new(0.0, 50.0), 5.0)]);
        assert!(hit.is_none());
    }

    #[test]
    fn origin_inside_circle_hits_at_zero() {
        let hit = ray_circle(Vec2::new(10.0, 0.0), Vec2::X, 100.0, Vec2::ZERO, 30.0);
        assert_eq!(
            hit,
            Some(0.0),
            "starting inside the target is an immediate hit"
        );
    }

    #[test]
    fn circle_overlap_and_point_tests() {
        assert!(circle_overlap(Vec2::ZERO, 5.0, Vec2::new(8.0, 0.0), 3.0));
        assert!(!circle_overlap(Vec2::ZERO, 5.0, Vec2::new(9.0, 0.0), 3.0));
        assert!(point_in_circle(Vec2::new(3.0, 4.0), Vec2::ZERO, 5.0));
        assert!(!point_in_circle(Vec2::new(3.0, 4.0), Vec2::ZERO, 4.9));
    }

    #[test]
    fn closest_point_on_segment_clamps_to_endpoints() {
        let a = Vec2::ZERO;
        let b = Vec2::new(10.0, 0.0);
        assert_eq!(closest_point_on_segment(a, b, Vec2::new(-5.0, 0.0)), a);
        assert_eq!(closest_point_on_segment(a, b, Vec2::new(15.0, 0.0)), b);
        assert_eq!(
            closest_point_on_segment(a, b, Vec2::new(5.0, 3.0)),
            Vec2::new(5.0, 0.0)
        );
    }
}
