//! Root-UI coordinates and measured, unobstructed placement for world labels.
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct AvoidProjected;

pub(crate) fn to_ui(point: Vec2, viewport: Rect, scale: f32) -> Vec2 {
    (point - viewport.min) / scale.max(0.01)
}

pub(crate) fn bounds(world: &mut World) -> Vec<Rect> {
    world
        .query_filtered::<(&ComputedNode, &UiGlobalTransform, &Visibility), With<AvoidProjected>>()
        .iter(world)
        .filter(|(n, _, v)| **v != Visibility::Hidden && n.size().min_element() > 0.0)
        .map(|(n, t, _)| {
            Rect::from_center_size(
                t.translation * n.inverse_scale_factor(),
                n.size() * n.inverse_scale_factor(),
            )
            .inflate(8.0)
        })
        .collect()
}

/// Never clamp an object label away from its object and retain a false pointer.
pub(crate) fn place(anchor: Vec2, size: Vec2, viewport: Vec2, obstacles: &[Rect]) -> Option<Vec2> {
    if !size.is_finite() || size.min_element() <= 0.0 {
        return None;
    }
    let candidates = [
        anchor - Vec2::new(size.x * 0.5, size.y + 12.0),
        anchor + Vec2::new(12.0, -size.y * 0.5),
        anchor - Vec2::new(size.x + 12.0, size.y * 0.5),
        anchor + Vec2::new(-size.x * 0.5, 12.0),
    ];
    candidates.into_iter().find(|p| {
        let rect = Rect::from_corners(*p, *p + size);
        p.min_element() >= 8.0
            && (viewport - rect.max).min_element() >= 8.0
            && !obstacles
                .iter()
                .any(|other| rect.intersect(*other).size().min_element() > 0.0)
    })
}

pub(crate) fn edge(
    direction: Vec2,
    viewport: Vec2,
    size: Vec2,
    obstacles: &[Rect],
) -> Option<Vec2> {
    let half = (viewport - size) * 0.5 - Vec2::splat(12.0);
    if half.min_element() <= 0.0 {
        return None;
    }
    let direction = direction.normalize_or_zero();
    let distance =
        (half.x / direction.x.abs().max(0.001)).min(half.y / direction.y.abs().max(0.001));
    let point = (viewport - size) * 0.5 + direction * distance;
    let rect = Rect::from_corners(point, point + size);
    (!obstacles
        .iter()
        .any(|other| rect.intersect(*other).size().min_element() > 0.0))
    .then_some(point)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scaled_viewport_origin_and_long_labels_stay_in_ui_space() {
        let viewport = Rect::from_corners(Vec2::new(100.0, 60.0), Vec2::new(1380.0, 780.0));
        for scale in [0.75, 1.0, 1.25, 1.5] {
            let at = to_ui(viewport.center(), viewport, scale);
            assert_eq!(at * scale, Vec2::new(640.0, 360.0));
            let size = Vec2::new(240.0, 120.0);
            let point = place(at, size, viewport.size() / scale, &[]).unwrap();
            assert!(point.y + size.y < at.y);
            assert!(point.x >= 8.0);
        }
    }
    #[test]
    fn labels_move_beside_obstacles_or_are_suppressed() {
        let at = Vec2::new(400.0, 300.0);
        let size = Vec2::new(240.0, 60.0);
        let blocked = Rect::from_corners(Vec2::new(250.0, 180.0), Vec2::new(400.0, 300.0));
        assert!(
            place(at, size, Vec2::new(800.0, 600.0), &[blocked])
                .unwrap()
                .x
                > at.x
        );
        assert!(place(
            at,
            size,
            Vec2::new(800.0, 600.0),
            &[Rect::from_corners(Vec2::ZERO, Vec2::splat(1000.0))]
        )
        .is_none());
        assert!(edge(Vec2::X, Vec2::new(800.0, 600.0), size, &[]).unwrap().x > 500.0);
    }
}
