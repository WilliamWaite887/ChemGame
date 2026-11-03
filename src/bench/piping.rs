//! Separate, continuous overhead reagent lines. The same centreline builds
//! the glass wall, the liquid core and the moving packets.
use super::*;
use bevy::asset::RenderAssetUsages;
use bevy::mesh::Indices;
use bevy::render::render_resource::PrimitiveTopology;
use std::sync::Arc;

pub(super) const OUTER_RADIUS: f32 = 0.011;
pub(super) const INNER_RADIUS: f32 = 0.008;
pub(super) const UNION_RADIUS: f32 = 0.017;

/// The catalyst chamber both feed lines empty into, over the reactor: the
/// feeds fall through it, and its outlet stub drops into the reactor.
/// `BenchSocket::Catalyst` sits at its base.
pub(super) const CHAMBER_CENTRE: Vec2 = Vec2::new(0.23, -0.02);
pub(super) const CHAMBER_BOTTOM: f32 = 0.80;
pub(super) const CHAMBER_TOP: f32 = 0.985;
pub(super) const CHAMBER_RADIUS: f32 = 0.045;

pub(super) struct Route {
    pub index: usize,
    pub points: Arc<[Vec3]>,
    pub unions: Vec<(Vec3, Vec3)>,
    pub valve: Vec3,
}

pub(super) fn routes() -> [Route; 3] {
    // A runs high and behind B; B runs lower and in front. Their separate
    // reactor outlets also leave room for the collection pickup at the front.
    [
        rounded(
            0,
            &[
                Vec3::new(-0.94, 0.955, -0.045),
                Vec3::new(-0.94, 1.20, -0.045),
                Vec3::new(-0.94, 1.20, -0.15),
                Vec3::new(0.207, 1.20, -0.15),
                Vec3::new(0.207, 1.20, -0.020),
                Vec3::new(0.207, CHAMBER_TOP, -0.020),
            ],
            Vec3::new(-0.70, 1.20, -0.15),
        ),
        rounded(
            1,
            &[
                Vec3::new(-0.382, 0.955, -0.015),
                Vec3::new(-0.382, 1.13, -0.015),
                Vec3::new(-0.382, 1.13, 0.095),
                Vec3::new(0.253, 1.13, 0.095),
                Vec3::new(0.253, 1.13, -0.020),
                Vec3::new(0.253, CHAMBER_TOP, -0.020),
            ],
            Vec3::new(-0.15, 1.13, 0.095),
        ),
        rounded(
            2,
            &[
                Vec3::new(0.23, 0.605, 0.045),
                Vec3::new(0.23, 0.96, 0.045),
                Vec3::new(0.23, 0.96, 0.20),
                Vec3::new(0.94, 0.96, 0.20),
                Vec3::new(0.94, 0.96, 0.0),
                Vec3::new(0.94, 0.70, 0.0),
            ],
            Vec3::new(0.67, 0.96, 0.20),
        ),
    ]
}

/// Out of the chamber's side and down through the tabletop: where a dumped
/// catalyst goes. Not a reagent line: nothing flows in it to animate.
pub(super) fn dump_route() -> Route {
    let side = CHAMBER_CENTRE.x - CHAMBER_RADIUS;
    let z = CHAMBER_CENTRE.y;
    rounded(
        3,
        &[
            Vec3::new(side, 0.83, z),
            Vec3::new(0.11, 0.83, z),
            Vec3::new(0.11, 0.48, z),
        ],
        Vec3::new(0.15, 0.83, z),
    )
}

fn rounded(index: usize, corners: &[Vec3], valve: Vec3) -> Route {
    let mut points = vec![corners[0]];
    let mut unions = vec![(corners[0], (corners[1] - corners[0]).normalize())];
    for triple in corners.windows(3) {
        let incoming = (triple[1] - triple[0]).normalize();
        let outgoing = (triple[2] - triple[1]).normalize();
        let radius = 0.03_f32
            .min(triple[0].distance(triple[1]) * 0.25)
            .min(triple[1].distance(triple[2]) * 0.25);
        let before = triple[1] - incoming * radius;
        let after = triple[1] + outgoing * radius;
        points.push(before);
        unions.push((before - incoming * 0.008, incoming));
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            points.push(before.lerp(triple[1], t).lerp(triple[1].lerp(after, t), t));
        }
        unions.push((after + outgoing * 0.008, outgoing));
    }
    points.push(*corners.last().unwrap());
    unions.push((
        *corners.last().unwrap(),
        (corners[corners.len() - 1] - corners[corners.len() - 2]).normalize(),
    ));
    Route {
        index,
        points: points.into(),
        unions,
        valve,
    }
}

pub(super) fn at_fraction(points: &[Vec3], fraction: f32) -> Vec3 {
    let total: f32 = points.windows(2).map(|p| p[0].distance(p[1])).sum();
    let mut distance = fraction.clamp(0.0, 1.0) * total;
    for segment in points.windows(2) {
        let length = segment[0].distance(segment[1]);
        if distance <= length {
            return segment[0].lerp(segment[1], distance / length.max(0.0001));
        }
        distance -= length;
    }
    *points.last().unwrap()
}

/// A swept, capped tube with real inner walls. A zero inner radius produces
/// the liquid core; both meshes use identical rings through every bend.
pub(super) fn tube_mesh(points: &[Vec3], outer: f32, inner: f32) -> Mesh {
    const SIDES: usize = 12;
    let mut positions = Vec::<[f32; 3]>::new();
    let mut normals = Vec::<[f32; 3]>::new();
    let mut uvs = Vec::<[f32; 2]>::new();
    let mut indices = Vec::<u32>::new();
    let mut frame = Vec3::X;
    let mut frames = Vec::new();
    for (i, point) in points.iter().enumerate() {
        let tangent = if i == 0 {
            points[1] - point
        } else if i + 1 == points.len() {
            point - points[i - 1]
        } else {
            points[i + 1] - points[i - 1]
        }
        .normalize();
        frame = (frame - tangent * frame.dot(tangent)).normalize_or_zero();
        if frame.length_squared() < 0.5 {
            frame = tangent
                .cross(if tangent.y.abs() < 0.9 {
                    Vec3::Y
                } else {
                    Vec3::Z
                })
                .normalize();
        }
        let across = tangent.cross(frame).normalize();
        frames.push((frame, across, tangent));
        for (radius, sign) in [(outer, 1.0), (inner, -1.0)] {
            for side in 0..SIDES {
                let angle = std::f32::consts::TAU * side as f32 / SIDES as f32;
                let radial = frame * angle.cos() + across * angle.sin();
                positions.push((*point + radial * radius).to_array());
                normals.push((radial * sign).to_array());
                uvs.push([side as f32 / SIDES as f32, i as f32 / points.len() as f32]);
            }
        }
    }
    for ring in 0..points.len() - 1 {
        for side in 0..SIDES {
            let next = (side + 1) % SIDES;
            for (wall, reverse) in [(0, false), (SIDES, true)] {
                let a = (ring * SIDES * 2 + wall + side) as u32;
                let b = (ring * SIDES * 2 + wall + next) as u32;
                let c = a + (SIDES * 2) as u32;
                let d = b + (SIDES * 2) as u32;
                if reverse {
                    indices.extend([a, c, b, b, c, d]);
                } else {
                    indices.extend([a, b, c, b, d, c]);
                }
            }
        }
    }
    for (end, sign) in [(0, -1.0), (points.len() - 1, 1.0)] {
        let start = positions.len() as u32;
        let (normal, across, tangent) = frames[end];
        for radius in [outer, inner] {
            for side in 0..SIDES {
                let angle = std::f32::consts::TAU * side as f32 / SIDES as f32;
                positions.push(
                    (points[end] + (normal * angle.cos() + across * angle.sin()) * radius)
                        .to_array(),
                );
                normals.push((tangent * sign).to_array());
                uvs.push([0.0, 0.0]);
            }
        }
        for side in 0..SIDES {
            let a = start + side as u32;
            let b = start + ((side + 1) % SIDES) as u32;
            let c = a + SIDES as u32;
            let d = b + SIDES as u32;
            if sign < 0.0 {
                indices.extend([a, c, b, b, c, d]);
            } else {
                indices.extend([a, b, c, b, d, c]);
            }
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_lines_clear_one_another_and_enter_through_the_open_rims() {
        let [a, b, collection] = routes();
        let routes = [a, b, collection, dump_route()];
        for i in 0..routes.len() {
            for j in i + 1..routes.len() {
                let mut clearance = f32::INFINITY;
                for segment in routes[i].points.windows(2) {
                    let steps = (segment[0].distance(segment[1]) / 0.002).ceil().max(1.0) as u32;
                    for n in 0..=steps {
                        let p = segment[0].lerp(segment[1], n as f32 / steps as f32);
                        for other in routes[j].points.windows(2) {
                            let direction = other[1] - other[0];
                            let t = ((p - other[0]).dot(direction) / direction.length_squared())
                                .clamp(0.0, 1.0);
                            clearance = clearance.min(p.distance(other[0] + direction * t));
                        }
                    }
                }
                assert!(
                    clearance > UNION_RADIUS * 2.0 + 0.01,
                    "lines {i}/{j} intersect or have no fitting clearance: {clearance}"
                );
            }
        }
        for (i, socket) in [BenchSocket::FeedA, BenchSocket::FeedB]
            .into_iter()
            .enumerate()
        {
            let tip = routes[i].points[0];
            for kind in [ContainerKind::Beaker, ContainerKind::LargeBeaker] {
                let (radius, height) = kind.dimensions();
                let base = socket.offset();
                assert!(tip.y > base.y && tip.y < base.y + height);
                assert!(Vec2::new(tip.x - base.x, tip.z - base.z).length() + UNION_RADIUS < radius);
            }
            let outlet = *routes[i].points.last().unwrap();
            assert!(
                outlet.y
                    > BenchSocket::Reaction.offset().y
                        + ContainerKind::LargeBeaker.dimensions().1
                        + OUTER_RADIUS
            );
            // Both feeds empty through the catalyst chamber and fall on into
            // the reactor's mouth.
            let across = Vec2::new(outlet.x, outlet.z);
            assert!((outlet.y - CHAMBER_TOP).abs() < 0.0001);
            assert!(across.distance(CHAMBER_CENTRE) + OUTER_RADIUS < CHAMBER_RADIUS);
            let reactor = BenchSocket::Reaction.offset();
            let mouth = ContainerKind::LargeBeaker.dimensions().0;
            assert!(across.distance(Vec2::new(reactor.x, reactor.z)) < mouth);
        }
        let bed = BenchSocket::Catalyst.offset();
        assert!(Vec2::new(bed.x, bed.z).distance(CHAMBER_CENTRE) < 0.0001);
        assert!((bed.y - CHAMBER_BOTTOM).abs() < 0.0001);
        // The collection pickup rises past the chamber, inside the reactor.
        let pickup = routes[2].points[0];
        let pickup = Vec2::new(pickup.x, pickup.z);
        assert!(pickup.distance(CHAMBER_CENTRE) > CHAMBER_RADIUS + 0.005 + OUTER_RADIUS);
        assert!(
            pickup.distance(Vec2::new(0.23, 0.0)) + OUTER_RADIUS
                < ContainerKind::LargeBeaker.dimensions().0
        );
        assert!(
            routes[2].points.last().unwrap().y
                > BenchSocket::Collection.offset().y
                    + ContainerKind::LargeBeaker.dimensions().1
                    + OUTER_RADIUS
        );
    }
    #[test]
    fn swept_pipe_walls_and_liquid_have_valid_finite_meshes() {
        for route in routes() {
            for (outer, inner) in [(OUTER_RADIUS, INNER_RADIUS), (0.0055, 0.0)] {
                let mesh = tube_mesh(&route.points, outer, inner);
                let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    panic!("positions missing")
                };
                let Some(bevy::mesh::VertexAttributeValues::Float32x3(normals)) =
                    mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
                else {
                    panic!("normals missing")
                };
                assert!(positions.iter().all(|p| Vec3::from_array(*p).is_finite()));
                assert!(normals
                    .iter()
                    .all(|n| (Vec3::from_array(*n).length() - 1.0).abs() < 0.001));
                assert!(mesh.indices().unwrap().iter().all(|i| i < positions.len()));
                assert_eq!(positions.len(), normals.len());
            }
            assert!(at_fraction(&route.points, 0.0).distance(route.points[0]) < 0.0001);
            assert!(
                at_fraction(&route.points, 1.0).distance(*route.points.last().unwrap()) < 0.0001
            );
        }
    }
}
