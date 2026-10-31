//! Fits readable UI and the real glassware together, in logical UI pixels.
//! No camera FOV or apparatus transform is changed to make the layout fit.
use super::*;

pub(super) const MARGIN: f32 = 16.0;
const GAP: f32 = 12.0;
const CENTER: Vec3 = Vec3::new(0.0, 0.85, 0.0);
pub(super) const PITCH: f32 = 12.0_f32.to_radians();

pub(super) struct Layout {
    pub camera: Transform,
    pub cards: [Rect; 4],
    pub vessels: [Rect; 4],
}

pub(super) fn widths(viewport: Vec2) -> [f32; 4] {
    let unit = ((viewport.x - MARGIN * 2.0).min(1480.0) - GAP * 3.0) / 4.5;
    [unit, unit, unit * 1.5, unit]
}

pub(super) fn composition_height(viewport: Vec2) -> f32 {
    // Keep a readable row even at the largest supported UI scale. Controls
    // never scroll or shrink; a crowded mixture uses its existing scroll pane.
    (viewport.y - 560.0).clamp(44.0, 66.0)
}

fn corners(socket: BenchSocket, kind: ContainerKind) -> [Vec3; 8] {
    let (radius, height) = kind.dimensions();
    let center = socket.vessel_offset(kind);
    std::array::from_fn(|i| {
        center
            + Vec3::new(
                if i & 1 == 0 { -radius } else { radius },
                if i & 2 == 0 {
                    -height * 0.5
                } else {
                    height * 0.5
                },
                if i & 4 == 0 { -radius } else { radius },
            )
    })
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.intersect(b).size().min_element() > 0.01
}

/// The lower and upper elevation constraints are solved analytically; only
/// distance and horizontal framing need a bounded search. Each candidate uses
/// the same projection for vessel keep-out rectangles, cards and connectors.
pub(super) fn fit(
    viewport: Vec2,
    fov: f32,
    sizes: [Vec2; 4],
    kinds: [ContainerKind; 4],
    bar: Rect,
    dock: Rect,
    obstacles: &[Rect],
) -> Option<Layout> {
    if viewport.min_element() <= 0.0 || sizes.iter().any(|s| s.min_element() <= 0.0) {
        return None;
    }
    let focal = viewport.y / (2.0 * (fov * 0.5).tan());
    let (sin, cos) = PITCH.sin_cos();
    let forward = Vec3::new(0.0, -sin, -cos);
    let up = Vec3::new(0.0, cos, -sin);
    let points: [[Vec3; 8]; 4] = std::array::from_fn(|i| corners(BenchSocket::ALL[i], kinds[i]));
    let top = bar.max.y + GAP;
    let bottom = dock.min.y - GAP;
    let mut distance = 0.9;
    for _ in 0..170 {
        let mut low = f32::NEG_INFINITY;
        let mut high = f32::INFINITY;
        for (i, corners) in points.iter().enumerate() {
            for point in corners {
                let relative = *point - CENTER;
                let depth = distance + relative.dot(forward);
                if depth <= 0.1 {
                    high = f32::NEG_INFINITY;
                    continue;
                }
                let height = relative.dot(up);
                low = low.max((top - viewport.y * 0.5) * depth / focal + height);
                high = high
                    .min((bottom - sizes[i].y - 16.0 - viewport.y * 0.5) * depth / focal + height);
            }
        }
        for socket in [BenchSocket::FeedA, BenchSocket::FeedB] {
            let relative = Vec3::new(socket.offset().x, 1.25, -0.23) - CENTER;
            let depth = distance + relative.dot(forward);
            if depth > 0.1 {
                low = low.max((top - viewport.y * 0.5) * depth / focal + relative.dot(up));
            }
        }
        if low <= high {
            for shift in [0.0, 0.06, 0.12, 0.18, 0.24, -0.06, -0.12] {
                let pan = shift * viewport.x * distance / focal;
                // Keep the edges of the apparatus in frame as well as the
                // glassware. Its lower cabinet may sit behind the instruments.
                if [-1.3, 1.3].iter().any(|x| {
                    [-0.28, 0.45].iter().any(|z| {
                        let p = Vec3::new(*x, 0.85, *z) - CENTER;
                        let x =
                            viewport.x * 0.5 + (p.x - pan) * focal / (distance + p.dot(forward));
                        x < MARGIN || x > viewport.x - MARGIN
                    })
                }) {
                    continue;
                }
                for step in 0..13 {
                    let elevation = if step == 0 {
                        0.0_f32.clamp(low, high)
                    } else {
                        low + (high - low) * (step - 1) as f32 / 11.0
                    };
                    let eye = CENTER - forward * distance + up * elevation + Vec3::X * pan;
                    let vessels = points.map(|corners| {
                        let mut bounds = Rect {
                            min: Vec2::splat(f32::INFINITY),
                            max: Vec2::splat(f32::NEG_INFINITY),
                        };
                        for point in corners {
                            let relative = point - eye;
                            let depth = relative.dot(forward);
                            let p = Vec2::new(
                                viewport.x * 0.5 + relative.x * focal / depth,
                                viewport.y * 0.5 - relative.dot(up) * focal / depth,
                            );
                            bounds.min = bounds.min.min(p);
                            bounds.max = bounds.max.max(p);
                        }
                        bounds
                    });
                    if vessels.iter().any(|r| {
                        r.min.x < MARGIN
                            || r.max.x > viewport.x - MARGIN
                            || obstacles.iter().any(|o| overlaps(r.inflate(4.0), *o))
                    }) {
                        continue;
                    }
                    let mut cards = [Rect::default(); 4];
                    let mut next_left = MARGIN;
                    let mut valid = true;
                    for i in 0..4 {
                        let remaining: f32 = sizes[i + 1..].iter().map(|s| s.x + GAP).sum();
                        let rightmost = viewport.x - MARGIN - sizes[i].x - remaining;
                        if rightmost + 0.01 < next_left {
                            valid = false;
                            break;
                        }
                        let left = (vessels[i].center().x - sizes[i].x * 0.5)
                            .clamp(next_left, rightmost.max(next_left));
                        let mut y = vessels[i].max.y + 16.0;
                        // HUD cards can extend below the utility bar. Move a
                        // station down beneath them without changing its order.
                        for _ in 0..obstacles.len() + 5 {
                            let rect = Rect::from_corners(
                                Vec2::new(left, y),
                                Vec2::new(left, y) + sizes[i],
                            );
                            let pushed = obstacles
                                .iter()
                                .chain(vessels.iter())
                                .filter(|o| overlaps(rect, o.inflate(4.0)))
                                .map(|o| o.max.y + GAP)
                                .fold(y, f32::max);
                            if pushed <= y + 0.01 {
                                break;
                            }
                            y = pushed;
                        }
                        let rect =
                            Rect::from_corners(Vec2::new(left, y), Vec2::new(left, y) + sizes[i]);
                        if rect.max.y > bottom + 0.01
                            || overlaps(rect, bar)
                            || obstacles
                                .iter()
                                .chain(vessels.iter())
                                .any(|o| overlaps(rect, o.inflate(4.0)))
                        {
                            valid = false;
                            break;
                        }
                        cards[i] = rect;
                        next_left = rect.max.x + GAP;
                    }
                    if valid {
                        return Some(Layout {
                            camera: Transform::from_translation(eye)
                                .looking_at(eye + forward, Vec3::Y),
                            cards,
                            vessels,
                        });
                    }
                }
            }
        }
        distance *= 1.035;
    }
    None
}

pub(super) fn connector(vessel: Rect, card: Rect, segment: u8) -> Rect {
    let start = Vec2::new(vessel.center().x, vessel.max.y + 4.0);
    let end = Vec2::new(card.center().x, card.min.y);
    let elbow = end.y - 7.0;
    match segment {
        0 => Rect::from_corners(start, Vec2::new(start.x + 1.0, elbow)),
        1 => Rect::from_corners(
            Vec2::new(start.x.min(end.x), elbow),
            Vec2::new(start.x.max(end.x) + 1.0, elbow + 1.0),
        ),
        _ => Rect::from_corners(Vec2::new(end.x, elbow), end + Vec2::X),
    }
}
