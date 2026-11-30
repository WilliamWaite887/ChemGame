//! Map-authored greeting positions and a separate, ordered collection line.
use super::{AcceptedOrder, AwaitingConversation};
use crate::{
    crew::{AtCounter, CrewMember, CrewRoute},
    lab::{DeliveryLane, DeliveryStations, MapReady},
    nav::NavGraph,
    orders::Order,
    AppState,
};
use bevy::prelude::*;

#[derive(Resource, Default)]
pub struct QueuePaths {
    pub public: Vec<Vec3>,
    pub medical: Vec<Vec3>,
    pub clearances: Vec<(Vec3, f32)>,
    /// Centre lines of the walking aisle beside each pickup line. These are
    /// never standing places, even when all eligible customers are waiting.
    pub access: Vec<(Vec3, Vec3)>,
}

#[derive(Resource, Default)]
pub(crate) struct PreparedQueues {
    lanes: [Vec<Vec3>; 2],
}

#[derive(Component, Clone, Copy, Debug)]
pub struct QueuePosition {
    pub target: Vec3,
    pub reached: bool,
    pub pickup: bool,
}

pub struct OrderQueuePlugin;
impl Plugin for OrderQueuePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<QueuePaths>()
            .init_resource::<PreparedQueues>()
            .add_systems(
                Update,
                assign_positions
                    .after(super::accept_orders)
                    .before(crate::crew::walk_route)
                    .run_if(crate::net::is_authority)
                    .run_if(in_state(AppState::Playing))
                    .run_if(resource_exists::<MapReady>),
            );
        #[cfg(feature = "trenchbroom")]
        app.add_systems(
            Update,
            collect_paths
                .before(assign_positions)
                .run_if(resource_exists::<MapReady>),
        );
    }
}

#[cfg(feature = "trenchbroom")]
fn collect_paths(
    mut paths: ResMut<QueuePaths>,
    points: Query<(&crate::lab::tb::QueuePoint, &Transform)>,
) {
    if points.is_empty() {
        return;
    }
    let clearances: Vec<_> = points
        .iter()
        .filter(|(p, _)| p.clearance > 0.0)
        .map(|(p, t)| (t.translation, p.clearance))
        .collect();
    if paths.clearances != clearances {
        paths.clearances = clearances;
    }
    let mut access = Vec::new();
    for lane in ["public_access", "medical_access"] {
        let mut ordered: Vec<_> = points.iter().filter(|(p, _)| p.lane == lane).collect();
        ordered.sort_by_key(|(p, _)| p.sequence);
        access.extend(
            ordered
                .windows(2)
                .map(|pair| (pair[0].1.translation, pair[1].1.translation)),
        );
    }
    if paths.access != access {
        paths.access = access;
    }
    let mut ordered: Vec<_> = points.iter().filter(|(p, _)| p.lane == "public").collect();
    ordered.sort_by_key(|(p, _)| p.sequence);
    let next: Vec<_> = ordered.iter().map(|(_, t)| t.translation).collect();
    if paths.public != next {
        paths.public = next;
    }
    let mut ordered: Vec<_> = points.iter().filter(|(p, _)| p.lane == "medical").collect();
    ordered.sort_by_key(|(p, _)| p.sequence);
    let next: Vec<_> = ordered.iter().map(|(_, t)| t.translation).collect();
    if paths.medical != next {
        paths.medical = next;
    }
}

/// Uses distance along the bent line, never an x-offset that can land in a wall.
pub fn point_along(points: &[Vec3], mut distance: f32) -> Option<Vec3> {
    for pair in points.windows(2) {
        let length = pair[0].distance(pair[1]);
        if distance <= length {
            return Some(pair[0].lerp(pair[1], distance / length.max(0.0001)));
        }
        distance -= length;
    }
    if distance <= 0.001 {
        points.last().copied()
    } else {
        None
    }
}

pub(crate) fn navigable_line(anchors: &[Vec3], nav: &NavGraph) -> Vec<Vec3> {
    let mut line = Vec::new();
    for pair in anchors.windows(2) {
        let from = nav.standable_goal(pair[0]);
        let to = nav.standable_goal(pair[1]);
        if line.is_empty() {
            line.push(from);
        }
        if nav.path(from, to).is_none() {
            return Vec::new();
        }
        line.push(to);
    }
    line
}

/// One metre along the authored route, with additional clearance at sharp
/// corners and beside the greeting positions. Never clamp excess customers
/// onto the last position.
pub(crate) fn standing_points(
    line: &[Vec3],
    greetings: &[Vec3],
    clearances: &[(Vec3, f32)],
    access: &[(Vec3, Vec3)],
) -> Vec<Vec3> {
    let mut result: Vec<Vec3> = Vec::new();
    let mut distance = 0.0;
    while let Some(point) = point_along(line, distance) {
        let clear = result
            .iter()
            .chain(greetings)
            .all(|p| p.distance(point) >= 0.85)
            && clearances
                .iter()
                .all(|(at, radius)| at.distance(point) >= *radius)
            && access.iter().all(|(a, b)| {
                let segment = *b - *a;
                let fraction = ((point - *a).dot(segment) / segment.length_squared().max(0.0001))
                    .clamp(0.0, 1.0);
                // Two body radii, plus a small walking tolerance. Point-only
                // doorway clearances cannot protect the full approach aisle.
                point.distance(a.lerp(*b, fraction)) >= crate::npc_motion::BODY_RADIUS * 2.0 + 0.12
            });
        if clear {
            result.push(point);
            distance += 1.0;
        } else {
            distance += 0.1;
        }
    }
    result
}

#[allow(clippy::type_complexity)]
fn assign_positions(
    mut commands: Commands,
    paths: Res<QueuePaths>,
    stations: Res<DeliveryStations>,
    nav: Res<NavGraph>,
    mut prepared: ResMut<PreparedQueues>,
    mut people: Query<
        (
            Entity,
            &Transform,
            &mut CrewRoute,
            // Everyone waiting to speak: order visitors and witnesses alike.
            Option<&AwaitingConversation>,
            Option<&AcceptedOrder>,
            Option<&mut QueuePosition>,
        ),
        With<CrewMember>,
    >,
    stale: Query<
        Entity,
        (
            With<QueuePosition>,
            Without<AwaitingConversation>,
            Without<Order>,
        ),
    >,
) {
    for entity in &stale {
        commands.entity(entity).remove::<QueuePosition>();
    }
    for (entity, _, route, _, _, place) in &mut people {
        if place.is_some() && route.phase == crate::crew::CrewPhase::Leaving {
            commands.entity(entity).remove::<QueuePosition>();
        }
    }
    for (lane_index, lane) in [DeliveryLane::Public, DeliveryLane::Medical]
        .into_iter()
        .enumerate()
    {
        let station = stations.station(lane);
        let authored = if lane == DeliveryLane::Public {
            &paths.public
        } else {
            &paths.medical
        };
        // The compact no-map fallback still has a real line, oriented to its window.
        let fallback = [
            station.queue_position(2.0),
            station.queue_position(2.0) - station.transform.rotation * Vec3::Z * 50.0,
        ];
        if paths.is_changed()
            || stations.is_changed()
            || nav.is_changed()
            || prepared.lanes[lane_index].is_empty()
        {
            let line = navigable_line(
                if authored.is_empty() {
                    &fallback
                } else {
                    authored
                },
                &nav,
            );
            let greetings = [
                nav.standable_goal(station.queue_position(0.0)),
                nav.standable_goal(station.queue_position(1.0)),
            ];
            prepared.lanes[lane_index] =
                standing_points(&line, &greetings, &paths.clearances, &paths.access);
        }
        let mut waiting: Vec<_> = people
            .iter()
            .filter(|(_, _, r, p, _, _)| r.delivery_lane == lane && p.is_some())
            .map(|(e, _, _, p, _, _)| (e, p.unwrap().id))
            .collect();
        let mut accepted: Vec<_> = people
            .iter()
            .filter(|(_, _, r, _, a, _)| r.delivery_lane == lane && a.is_some())
            .map(|(e, _, _, _, a, _)| (e, a.unwrap().sequence))
            .collect();
        accepted.retain(|(e, _)| {
            people
                .get(*e)
                .is_ok_and(|(_, _, r, _, _, _)| r.phase != crate::crew::CrewPhase::Leaving)
        });
        waiting.sort_by_key(|(_, id)| *id);
        accepted.sort_by_key(|(_, id)| *id);
        let mut greeting_places = std::collections::HashMap::new();
        for (entity, _) in &waiting {
            if let Ok((_, _, _, _, _, Some(place))) = people.get(*entity) {
                if !place.pickup {
                    greeting_places.insert(*entity, place.target);
                }
            }
        }
        for (entity, _) in &waiting {
            if greeting_places.contains_key(entity) {
                continue;
            }
            if let Some(target) = (0..2)
                .map(|slot| nav.standable_goal(station.queue_position(slot as f32)))
                .find(|target| {
                    greeting_places
                        .values()
                        .all(|taken| taken.distance(*target) > 0.5)
                })
            {
                greeting_places.insert(*entity, target);
            }
        }
        for (pickup, list) in [(false, waiting), (true, accepted)] {
            for (index, (entity, _)) in list.iter().enumerate() {
                let raw = if pickup {
                    prepared.lanes[lane_index].get(index).copied()
                } else {
                    greeting_places.get(entity).copied()
                };
                let Some(raw) = raw else {
                    continue;
                };
                let target = nav.standable_goal(raw);
                let Ok((_, at, mut route, _, _, existing)) = people.get_mut(*entity) else {
                    continue;
                };
                if route.phase == crate::crew::CrewPhase::Leaving {
                    continue;
                }
                let reached = crate::nav::flat_distance(at.translation, target) < 0.20;
                let changed = existing
                    .as_ref()
                    .is_none_or(|p| p.target.distance_squared(target) > 0.01 || p.pickup != pickup);
                if changed {
                    route.queue_to(target, lane);
                    commands
                        .entity(*entity)
                        .remove::<AtCounter>()
                        .insert(QueuePosition {
                            target,
                            reached,
                            pickup,
                        });
                } else if let Some(mut existing) = existing {
                    existing.reached = reached;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::PendingOrder;
    use super::*;
    #[test]
    fn queue_follows_a_corner_instead_of_stacking_at_the_last_slot() {
        let path = [Vec3::ZERO, Vec3::X * 2.0, Vec3::new(2.0, 0.0, 20.0)];
        assert_eq!(point_along(&path, 5.0), Some(Vec3::new(2.0, 0.0, 3.0)));
        let slots: Vec<_> = (0..20)
            .map(|i| point_along(&path, i as f32).unwrap())
            .collect();
        for (i, a) in slots.iter().enumerate() {
            for b in slots.iter().skip(i + 1) {
                assert!(a.distance(*b) >= 0.99);
            }
        }
        assert!(point_along(&path, 24.0).is_none());
    }

    #[test]
    fn long_pickup_line_forms_through_the_door_and_middle_customer_can_leave() {
        exercise_long_line(DeliveryLane::Public);
    }

    #[test]
    fn long_medical_line_forms_and_middle_customer_can_leave() {
        exercise_long_line(DeliveryLane::Medical);
    }

    #[test]
    fn security_resident_walks_from_department_to_public_greeting() {
        for frame_ms in [10_u64, 16, 17, 20, 25, 33, 40, 50, 67, 100, 200] {
            for start in [Vec3::new(-96.0, 0.93, 6.5), Vec3::new(-83.85, 0.93, 7.92)] {
                let areas = crate::lab::tb_map::authored_walkable_areas();
                let nav = NavGraph::build(&areas, crate::nav::NAV_RADIUS);
                let stations = crate::lab::tb_map::authored_delivery_stations();
                let original = nav.path(
                    start,
                    stations.station(DeliveryLane::Public).queue_position(0.0),
                );
                let mut app = App::new();
                app.init_resource::<Time>()
                    .init_resource::<crate::crew::Departments>()
                    .init_resource::<PreparedQueues>()
                    .init_resource::<crate::npc_motion::NpcMotion>()
                    .insert_resource(stations)
                    .insert_resource(nav)
                    .insert_resource(areas)
                    .insert_resource(crate::lab::tb_map::authored_queue_paths())
                    .add_systems(
                        Update,
                        (
                            crate::npc_motion::snapshot,
                            assign_positions,
                            crate::crew::walk_route,
                        )
                            .chain(),
                    );
                let officer = app
                    .world_mut()
                    .spawn((
                        CrewMember {
                            name: "Officer Reyes".into(),
                            role: "Security".into(),
                        },
                        Transform::from_translation(start),
                        CrewRoute::arrival_for(DeliveryLane::Public, 0.0),
                        PendingOrder::new(
                            super::super::tests::sample_order(),
                            super::super::RequestContext {
                                id: 1,
                                source: super::super::RequestSource::Security,
                                campaign: None,
                                greeting: super::super::GreetingKind::Ordinary,
                                step: None,
                            },
                        ),
                    ))
                    .id();
                let mut trace = Vec::new();
                for frame in 0..(120_000 / frame_ms) {
                    app.world_mut()
                        .resource_mut::<Time>()
                        .advance_by(std::time::Duration::from_millis(frame_ms));
                    app.update();
                    if frame % 100 == 0 {
                        trace.push((
                            frame,
                            app.world().get::<Transform>(officer).unwrap().translation,
                            app.world()
                                .get::<CrewRoute>(officer)
                                .unwrap()
                                .routing_diagnostic(),
                        ));
                    }
                    assert!(!app.world().get::<CrewRoute>(officer).unwrap().routing_failed(),
                    "A valid Security trip would be withdrawn by intake from {start:?} at {frame_ms}ms; original route {original:?}; trace {trace:?}");
                    if app
                        .world()
                        .get::<QueuePosition>(officer)
                        .is_some_and(|q| q.reached)
                    {
                        break;
                    }
                }
                assert!(app.world().get::<QueuePosition>(officer).unwrap().reached,
                "Security resident never reached public window from {start:?} at {frame_ms}ms; original route {original:?}; trace {trace:?}");
            }
        }
    }

    #[test]
    fn continuous_aisle_prevents_a_pickup_line_sealing_an_incoming_route() {
        let run = |reserve_access: bool| {
            let mut areas = crate::lab::WalkableAreas::default();
            areas.push(
                crate::lab::Bounds {
                    min_x: 0.0,
                    max_x: 12.0,
                    min_z: 0.0,
                    max_z: 4.0,
                },
                None,
            );
            let line = [Vec3::new(6.0, 0.0, 0.5), Vec3::new(6.0, 0.0, 3.5)];
            let access = [(Vec3::new(0.5, 0.0, 2.0), Vec3::new(11.5, 0.0, 2.0))];
            let slots =
                standing_points(&line, &[], &[], if reserve_access { &access } else { &[] });
            let mut app = App::new();
            app.init_resource::<Time>()
                .init_resource::<crate::npc_motion::NpcMotion>()
                .insert_resource(areas)
                .add_systems(Update, crate::npc_motion::snapshot);
            for (i, slot) in slots.iter().enumerate() {
                app.world_mut().spawn((
                    CrewMember {
                        name: format!("Waiting {i}"),
                        role: "Service".into(),
                    },
                    Transform::from_translation(*slot + Vec3::Y * crate::crew::BODY_OFFSET),
                ));
            }
            let start = Vec3::new(1.0, crate::crew::BODY_OFFSET, 2.0);
            let goal = Vec3::new(11.0, crate::crew::BODY_OFFSET, 2.0);
            let incoming = app
                .world_mut()
                .spawn((
                    CrewMember {
                        name: "Incoming".into(),
                        role: "Service".into(),
                    },
                    Transform::from_translation(start),
                ))
                .id();
            let mut at = start;
            for _ in 0..150 {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_millis(200));
                app.update();
                at = app.world_mut().resource_scope(
                    |world, mut motion: Mut<crate::npc_motion::NpcMotion>| {
                        motion.advance(
                            incoming,
                            at,
                            &[goal],
                            0.42,
                            Some(world.resource::<crate::lab::WalkableAreas>()),
                            crate::crew::BODY_OFFSET,
                        )
                    },
                );
                app.world_mut()
                    .get_mut::<Transform>(incoming)
                    .unwrap()
                    .translation = at;
                for slot in &slots {
                    assert!(
                        crate::nav::flat_distance(at, *slot) >= crate::npc_motion::CLEARANCE,
                        "incoming body crossed a waiting customer"
                    );
                }
            }
            at.distance(goal) < 0.2
        };
        assert!(
            !run(false),
            "fixture must reproduce the original blocked approach without aisle protection"
        );
        assert!(
            run(true),
            "an incoming requester must walk through the reserved gap in the pickup line"
        );
    }

    #[test]
    fn new_requesters_reach_both_windows_past_full_pickup_lines() {
        for lane in [DeliveryLane::Public, DeliveryLane::Medical] {
            let areas = crate::lab::tb_map::authored_walkable_areas();
            let nav = NavGraph::build(&areas, crate::nav::NAV_RADIUS);
            let paths = crate::lab::tb_map::authored_queue_paths();
            let stations = crate::lab::tb_map::authored_delivery_stations();
            let station = stations.station(lane);
            let greetings = [0.0, 1.0].map(|slot| nav.standable_goal(station.queue_position(slot)));
            let anchors = if lane == DeliveryLane::Public {
                &paths.public
            } else {
                &paths.medical
            };
            let slots = standing_points(
                &navigable_line(anchors, &nav),
                &greetings,
                &paths.clearances,
                &paths.access,
            );
            let mut app = App::new();
            app.init_resource::<Time>()
                .init_resource::<crate::crew::Departments>()
                .init_resource::<PreparedQueues>()
                .init_resource::<crate::npc_motion::NpcMotion>()
                .insert_resource(stations)
                .insert_resource(nav)
                .insert_resource(areas)
                .insert_resource(paths)
                .add_systems(
                    Update,
                    (
                        crate::npc_motion::snapshot,
                        assign_positions,
                        crate::crew::walk_route,
                    )
                        .chain(),
                );
            // Settled accepted customers are real stationary bodies, not just
            // hypothetical points in a spacing test. Both greetings must be
            // reachable with the entire pickup line already occupied.
            for (i, slot) in slots.iter().take(14).enumerate() {
                let mut route = CrewRoute::standing();
                route.delivery_lane = lane;
                app.world_mut().spawn((
                    CrewMember {
                        name: format!("Accepted {i}"),
                        role: "Service".into(),
                    },
                    Transform::from_translation(*slot + Vec3::Y * crate::crew::BODY_OFFSET),
                    route,
                    super::super::tests::sample_order(),
                    AcceptedOrder { sequence: i as u64 },
                    QueuePosition {
                        target: *slot,
                        reached: true,
                        pickup: true,
                    },
                ));
            }
            app.update();
            let mut arrivals = Vec::new();
            for i in 0..2 {
                arrivals.push(
                    app.world_mut()
                        .spawn((
                            CrewMember {
                                name: format!("Incoming {i}"),
                                role: "Service".into(),
                            },
                            Transform::from_xyz(
                                if lane == DeliveryLane::Public {
                                    9.0
                                } else {
                                    -22.0
                                },
                                crate::crew::BODY_OFFSET,
                                12.0 + i as f32 * 1.0,
                            ),
                            CrewRoute::arrival_for(lane, 0.0),
                            PendingOrder::new(
                                super::super::tests::sample_order(),
                                super::super::RequestContext {
                                    id: 100 + i,
                                    source: super::super::RequestSource::Ordinary,
                                    campaign: None,
                                    greeting: super::super::GreetingKind::Ordinary,
                                    step: None,
                                },
                            ),
                        ))
                        .id(),
                );
            }
            let advance = |app: &mut App| {
                for _ in 0..600 {
                    app.world_mut()
                        .resource_mut::<Time>()
                        .advance_by(std::time::Duration::from_millis(100));
                    app.update();
                    let positions: Vec<_> = app
                        .world_mut()
                        .query::<&Transform>()
                        .iter(app.world())
                        .map(|t| t.translation)
                        .collect();
                    for (i, a) in positions.iter().enumerate() {
                        for b in positions.iter().skip(i + 1) {
                            assert!(
                                a.distance(*b) >= crate::npc_motion::CLEARANCE,
                                "{lane:?}: overlapping bodies {a:?}, {b:?}"
                            );
                        }
                    }
                }
            };
            advance(&mut app);
            for &entity in &arrivals {
                let place = app.world().get::<QueuePosition>(entity).unwrap();
                assert!(
                    place.reached,
                    "{lane:?} incoming requester blocked by pickup line: {:?} -> {:?}; {}",
                    app.world().get::<Transform>(entity).unwrap().translation,
                    place.target,
                    app.world()
                        .resource::<crate::npc_motion::NpcMotion>()
                        .diagnostic(entity, app.world().resource::<crate::lab::WalkableAreas>())
                );
            }
            // Accept the first conversation while the other window visitor
            // remains standing. Moving into pickup must not require that
            // second conversation to be accepted or that an order be served.
            let newly_accepted = arrivals[0];
            app.world_mut()
                .entity_mut(newly_accepted)
                .remove::<(PendingOrder, super::super::AwaitingConversation)>()
                .insert((
                    super::super::tests::sample_order(),
                    AcceptedOrder { sequence: 14 },
                ));
            advance(&mut app);
            let place = app.world().get::<QueuePosition>(newly_accepted).unwrap();
            assert!(place.pickup && place.reached,
                "{lane:?}: accepted requester could not leave greeting for the back of pickup: {:?} -> {:?}",
                app.world().get::<Transform>(newly_accepted).unwrap().translation, place.target);
            assert!(
                app.world()
                    .get::<QueuePosition>(arrivals[1])
                    .unwrap()
                    .reached
            );
        }
    }

    /// A shift of customers from every department, on the real map: in
    /// through the Chemistry entrance, greeted, down the pickup line, served
    /// slowly enough that the line backs up the entrance, and home again.
    /// Nobody may stand still for long anywhere but their own queue place.
    ///
    /// Each of three bugs fails this on its own. A body sliding into the
    /// entrance off the corridor jittered on the spot, far enough from the
    /// door that it never opened (the stall William photographed). A walker
    /// blocked on a long trip aimed its detour at the far end of the trip and
    /// never found one. And the line stood 0.25 m off the entrance's east
    /// edge, a strip nobody could leave once a customer walked into it.
    #[test]
    fn customers_pass_through_the_chemistry_entrance_all_shift_without_stalling() {
        const SERVE_EVERY: f32 = 40.0;
        const STALL: f32 = 8.0;
        let areas = crate::lab::tb_map::authored_walkable_areas();
        let roles = [
            "Security",
            "Engineering",
            "Cargo",
            "Botany",
            "Service",
            "Bridge",
        ];
        let mut departments = crate::crew::Departments::default();
        for role in roles {
            departments.set(
                role.into(),
                crate::lab::tb_map::authored_department_home(role),
            );
        }
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(departments)
            .insert_resource(crate::lab::tb_map::authored_delivery_stations())
            .init_resource::<PreparedQueues>()
            .init_resource::<crate::npc_motion::NpcMotion>()
            .insert_resource(NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .insert_resource(crate::lab::tb_map::authored_queue_paths())
            .add_systems(
                Update,
                (
                    crate::npc_motion::snapshot,
                    assign_positions,
                    crate::crew::walk_route,
                )
                    .chain(),
            );

        struct Customer {
            entity: Entity,
            served: bool,
            greeted_at: Option<f32>,
            last_at: Vec3,
            last_moved: f32,
        }
        let mut customers: Vec<Customer> = Vec::new();
        let mut spawned = 0_u64;
        let mut last_served = 0.0;
        let mut stalls = Vec::new();
        for frame in 0..14_400 {
            let now = frame as f32 * 0.05;
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(50));
            app.update();
            customers.retain(|c| app.world().get_entity(c.entity).is_ok());

            // One arrival every 12 s, never more waiting to be greeted than
            // the intake admits.
            let waiting = customers
                .iter()
                .filter(|c| app.world().get::<PendingOrder>(c.entity).is_some())
                .count();
            if frame % 240 == 0 && waiting < super::super::WAITING_LIMIT {
                let role = roles[spawned as usize % roles.len()];
                let home = crate::lab::tb_map::authored_department_home(role);
                let entity = app
                    .world_mut()
                    .spawn((
                        CrewMember {
                            name: format!("{role} {spawned}"),
                            role: role.into(),
                        },
                        Transform::from_translation(home + Vec3::Y * crate::crew::BODY_OFFSET),
                        CrewRoute::arrival_for(DeliveryLane::Public, 0.0),
                        PendingOrder::new(
                            super::super::tests::sample_order(),
                            super::super::RequestContext {
                                id: spawned,
                                source: super::super::RequestSource::Ordinary,
                                campaign: None,
                                greeting: super::super::GreetingKind::Ordinary,
                                step: None,
                            },
                        ),
                    ))
                    .id();
                customers.push(Customer {
                    entity,
                    served: false,
                    greeted_at: None,
                    last_at: home,
                    last_moved: now,
                });
                spawned += 1;
            }

            // Serve whoever is at the front of the pickup line.
            if now - last_served > SERVE_EVERY {
                let front = customers
                    .iter()
                    .filter(|c| {
                        app.world()
                            .get::<QueuePosition>(c.entity)
                            .is_some_and(|q| q.pickup && q.reached)
                    })
                    .min_by_key(|c| app.world().get::<AcceptedOrder>(c.entity).unwrap().sequence)
                    .map(|c| c.entity);
                if let Some(entity) = front {
                    last_served = now;
                    app.world_mut()
                        .entity_mut(entity)
                        .remove::<(Order, AcceptedOrder)>();
                    app.world_mut()
                        .get_mut::<CrewRoute>(entity)
                        .unwrap()
                        .leave();
                    let customer = customers.iter_mut().find(|c| c.entity == entity).unwrap();
                    customer.served = true;
                    customer.last_moved = now;
                }
            }

            for customer in &mut customers {
                let at = app
                    .world()
                    .get::<Transform>(customer.entity)
                    .unwrap()
                    .translation;
                let place = app.world().get::<QueuePosition>(customer.entity).copied();
                // Accept each order 3 s after its customer reaches the window.
                if place.is_some_and(|q| q.reached && !q.pickup) {
                    let greeted = *customer.greeted_at.get_or_insert(now);
                    if now - greeted > 3.0 {
                        app.world_mut()
                            .entity_mut(customer.entity)
                            .remove::<(PendingOrder, AwaitingConversation)>()
                            .insert((
                                super::super::tests::sample_order(),
                                AcceptedOrder {
                                    sequence: frame as u64,
                                },
                            ));
                    }
                }
                let settled = !customer.served && place.is_some_and(|q| q.reached);
                if settled || crate::nav::flat_distance(at, customer.last_at) > 0.3 {
                    customer.last_at = at;
                    customer.last_moved = now;
                } else if now - customer.last_moved > STALL {
                    stalls.push(format!(
                        "{:.0}s: {} stuck at {at:.2?} heading for {:?}",
                        now,
                        app.world().get::<CrewMember>(customer.entity).unwrap().name,
                        place.map(|q| q.target),
                    ));
                    customer.last_moved = now;
                }
            }
        }
        assert!(spawned >= 30, "only {spawned} customers came");
        assert!(
            stalls.is_empty(),
            "customers stalled:\n{}",
            stalls.join("\n")
        );
    }

    fn exercise_long_line(lane: DeliveryLane) {
        let areas = crate::lab::tb_map::authored_walkable_areas();
        let nav = NavGraph::build(&areas, crate::nav::NAV_RADIUS);
        let paths = crate::lab::tb_map::authored_queue_paths();
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::crew::Departments>()
            .insert_resource(crate::lab::tb_map::authored_delivery_stations())
            .init_resource::<PreparedQueues>()
            .init_resource::<crate::npc_motion::NpcMotion>()
            .insert_resource(nav)
            .insert_resource(areas)
            .insert_resource(paths)
            .add_systems(
                Update,
                (
                    crate::npc_motion::snapshot,
                    assign_positions,
                    crate::crew::walk_route,
                )
                    .chain(),
            );
        let mut customers = Vec::new();
        for i in 0..14 {
            customers.push(
                app.world_mut()
                    .spawn((
                        CrewMember {
                            name: format!("Customer {i}"),
                            role: if lane == DeliveryLane::Public {
                                "Service"
                            } else {
                                "Medical"
                            }
                            .into(),
                        },
                        Transform::from_xyz(
                            (if lane == DeliveryLane::Public {
                                11.0
                            } else {
                                -16.0
                            }) - i as f32 * 1.1,
                            crate::crew::BODY_OFFSET,
                            12.0,
                        ),
                        CrewRoute::arrival_for(lane, 0.0),
                        super::super::tests::sample_order(),
                        AcceptedOrder { sequence: i },
                    ))
                    .id(),
            );
        }
        let advance = |app: &mut App, frames: usize| {
            for _ in 0..frames {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_millis(100));
                app.update();
                let positions: Vec<_> = app
                    .world_mut()
                    .query::<&Transform>()
                    .iter(app.world())
                    .map(|t| t.translation)
                    .collect();
                for (i, a) in positions.iter().enumerate() {
                    for b in positions.iter().skip(i + 1) {
                        assert!(
                            a.distance(*b) >= crate::npc_motion::CLEARANCE,
                            "NPC bodies overlapped: {a:?} and {b:?}"
                        );
                    }
                }
            }
        };
        advance(&mut app, 1400);
        let unreached: Vec<_> = customers
            .iter()
            .filter_map(|e| {
                let p = app.world().get::<QueuePosition>(*e)?;
                (!p.reached).then_some((
                    *e,
                    app.world().get::<Transform>(*e).unwrap().translation,
                    p.target,
                    app.world()
                        .resource::<crate::npc_motion::NpcMotion>()
                        .diagnostic(*e, app.world().resource::<crate::lab::WalkableAreas>()),
                ))
            })
            .collect();
        assert!(
            unreached.is_empty(),
            "customers never reached their queue places: {unreached:?}"
        );
        assert!(customers
            .iter()
            .any(|e| app.world().get::<Transform>(*e).unwrap().translation.z > 10.0));
        let departing = customers.remove(5);
        app.world_mut()
            .entity_mut(departing)
            .remove::<(Order, AcceptedOrder)>();
        let mut route = app.world_mut().get_mut::<CrewRoute>(departing).unwrap();
        *route = CrewRoute::to(Vec3::new(
            if lane == DeliveryLane::Public {
                -15.0
            } else {
                -40.0
            },
            0.0,
            12.0,
        ));
        route.phase = crate::crew::CrewPhase::Leaving;
        advance(&mut app, 1000);
        assert!(
            app.world().get_entity(departing).is_err(),
            "middle customer was trapped behind the line"
        );
        assert!(customers
            .iter()
            .all(|e| app.world().get::<QueuePosition>(*e).unwrap().reached));
    }
}
