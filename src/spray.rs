//! Authority-owned airborne chemistry. The visible cloud follows the same
//! trajectory that decides contact; a missed shot remains liquid on the floor.
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::containers::{Container, ContainerKind, Hand};
use crate::lab::{Solid, SprayBarrier, WalkableAreas};
use crate::net::is_authority;

pub(crate) struct SprayPlugin;
impl Plugin for SprayPlugin {
    fn build(&self, app: &mut App) {
        app.replicate::<SprayCloud>().add_systems(
            Update,
            (
                // After the body handler, so the payload an impact spawns is
                // flushed before the request that names it is read next frame.
                advance
                    .run_if(is_authority)
                    .after(crate::body::handle_apply_held),
                dress,
                expand_cloud,
            )
                .run_if(in_state(crate::AppState::Playing)),
        );
    }
}

#[derive(Component, Serialize, Deserialize)]
#[require(Visibility)]
pub(crate) struct SprayCloud {
    color: [f32; 3],
    kind: ContainerKind,
    radius: f32,
}

#[derive(Component)]
pub(crate) struct Flight {
    actor: Entity,
    client: ClientId,
    hand: Hand,
    kind: ContainerKind,
    solution: chem_sim::Solution,
    velocity: Vec3,
    age: f32,
    floor: f32,
    travelled: f32,
}

#[derive(Component)]
pub(crate) struct ImpactPayload {
    remaining: f32,
    point: Vec3,
    actor: Entity,
    floor: f32,
}

pub(crate) fn launch(
    commands: &mut Commands,
    db: &ChemDb,
    actor: Entity,
    client: ClientId,
    item: Entity,
    hand: Hand,
    at: &Transform,
    direction: Vec3,
    source: &mut Container,
) -> Option<Vec3> {
    if !direction.is_finite() || direction.length_squared() < 0.0001 {
        return None;
    }
    let Some(direction) = direction.try_normalize() else {
        return None;
    };
    let kind = source.kind;
    // A dart carries its whole chamber; every other tool a measured dose.
    let (solution, _) = source.mutate(db, |s| {
        s.split(if kind == ContainerKind::SyringeGun {
            s.total_volume()
        } else {
            kind.application_dose()
        })
    });
    if solution.is_empty() {
        return None;
    }
    // The authority supplies the origin. The client supplies only a unit aim
    // direction, so it cannot shoot from the far side of a wall.
    let side = if hand == Hand::Left { -0.17 } else { 0.17 };
    let origin = at.translation + *at.right() * side + Vec3::Y * (kind.nozzle().y - 0.22);
    let speed = match kind {
        ContainerKind::SprayBottle => 7.0,
        ContainerKind::PressureSprayer => 14.0,
        ContainerKind::WaterGun => 16.0,
        _ => 22.0,
    };
    let color = solution.color(&db.reagents);
    commands.spawn((
        SprayCloud {
            color,
            kind,
            radius: 0.018,
        },
        Flight {
            actor,
            client,
            hand,
            kind,
            solution,
            velocity: direction * speed,
            age: 0.0,
            floor: at.translation.y - crate::player::EYE_HEIGHT,
            travelled: 0.0,
        },
        Transform::from_translation(origin)
            .with_rotation(Quat::from_rotation_arc(Vec3::NEG_Z, direction)),
        Replicated,
        crate::fx::FxOnly,
        crate::until_we_leave_the_lab(),
    ));
    crate::stagecraft::action(
        commands,
        crate::stagecraft::ActionCue {
            actor,
            item: Some(item),
            kind: crate::stagecraft::ActionKind::Spray.with_hand(hand),
            target: origin + direction * kind.reach(),
        },
    );
    Some(origin)
}

/// A spent dart is an ordinary syringe again, lying where it came down, with
/// whatever the shot did not deliver still inside.
fn land_syringe(commands: &mut Commands, at: Vec3, leftover: &mut chem_sim::Solution) {
    let mut syringe = Container::new(ContainerKind::Syringe);
    let volume = leftover.total_volume();
    let _ = leftover.transfer_to(&mut syringe.solution, volume);
    let lift = crate::containers::set_down_lift(Some(&syringe));
    commands.spawn((
        syringe,
        Transform::from_translation(at + Vec3::Y * lift),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));
}

/// Swept segments avoid tunnelling through thin doors and moving targets.
fn box_hit(from: Vec3, to: Vec3, center: Vec3, half: Vec3) -> Option<f32> {
    let delta = to - from;
    let mut enter = 0.0_f32;
    let mut exit = 1.0_f32;
    for axis in 0..3 {
        let low = center[axis] - half[axis];
        let high = center[axis] + half[axis];
        if delta[axis].abs() < 0.000001 {
            if from[axis] < low || from[axis] > high {
                return None;
            }
        } else {
            let a = (low - from[axis]) / delta[axis];
            let b = (high - from[axis]) / delta[axis];
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
            if enter > exit {
                return None;
            }
        }
    }
    (exit >= 0.0 && enter <= 1.0).then_some(enter.max(0.0))
}

fn floor_hit(
    from: Vec3,
    to: Vec3,
    areas: Option<&WalkableAreas>,
    fallback: f32,
) -> Option<(f32, Vec3)> {
    let crossing = |a: f32, b: f32| {
        let above = from.y - a;
        let below = to.y - b;
        if above >= -0.001 && below <= 0.0 && above > below {
            let t = (above / (above - below)).clamp(0.0, 1.0);
            Some((t, from.lerp(to, t)))
        } else {
            None
        }
    };
    if let Some(areas) = areas.filter(|a| !a.regions().is_empty()) {
        areas
            .regions()
            .iter()
            .filter_map(|region| {
                let hit = crossing(region.floor_at(from), region.floor_at(to))?;
                region.bounds.holds(hit.1).then_some(hit)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    } else {
        crossing(fallback, fallback)
    }
}

type Targets<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        Option<&'static Solid>,
        Has<Body>,
        Option<&'static Container>,
        Has<crate::blob::BlobSite>,
        Has<crate::changeling::ChangelingTissue>,
        Has<crate::rogue_ai::AiDevice>,
        Has<crate::player::Chemist>,
        Has<crate::containers::InventorySlot>,
    ),
    (
        Without<Flight>,
        Without<ImpactPayload>,
        Or<(
            With<Solid>,
            With<Body>,
            With<Container>,
            With<crate::blob::BlobSite>,
            With<crate::changeling::ChangelingTissue>,
            With<crate::rogue_ai::AiDevice>,
        )>,
    ),
>;

pub(crate) fn advance(
    mut commands: Commands,
    time: Res<Time>,
    areas: Option<Res<WalkableAreas>>,
    barriers: Query<(&Transform, &SprayBarrier), Without<Flight>>,
    targets: Targets,
    mut flights: Query<(Entity, &mut Flight, &mut Transform, &mut SprayCloud)>,
    mut payloads: Query<(Entity, &mut ImpactPayload, &mut Container)>,
    mut requests: MessageWriter<FromClient<ApplyHeldRequested>>,
) {
    for (entity, mut payload, mut container) in &mut payloads {
        payload.remaining -= time.delta_secs();
        if payload.remaining <= 0.0 {
            // An inactive/unsupported surface may decline the application.
            // Its unconsumed liquid drains onto the floor instead of vanishing.
            let below = payload.point.with_y(payload.floor - 10.0);
            if let Some((_, point)) =
                floor_hit(payload.point, below, areas.as_deref(), payload.floor)
            {
                let solution =
                    std::mem::replace(&mut container.solution, chem_sim::Solution::unbounded());
                crate::chem_world::spawn_puddle(
                    &mut commands,
                    solution,
                    point,
                    Some(payload.actor),
                );
            }
            commands.entity(entity).despawn();
        }
    }
    for (entity, mut flight, mut transform, mut cloud) in &mut flights {
        let mut left = time.delta_secs().min(0.25);
        while left > 0.000001 {
            let dt = left.min(1.0 / 120.0);
            left -= dt;
            flight.age += dt;
            let from = transform.translation;
            flight.velocity.y -= 9.8 * dt;
            flight.velocity *= (-1.2 * dt).exp();
            let to = from + flight.velocity * dt;
            flight.travelled += from.distance(to);
            let width = if flight.kind.is_cone_spray() {
                (flight.travelled * flight.kind.cone_half_angle_deg().to_radians().tan())
                    .clamp(0.018, 1.6)
            } else {
                (0.018 + flight.travelled * 0.015).min(0.065)
            };
            cloud.radius = width;
            let direction = flight.velocity.normalize_or_zero();
            let transverse = Vec3::new(
                (1.0 - direction.x * direction.x).max(0.0).sqrt(),
                (1.0 - direction.y * direction.y).max(0.0).sqrt(),
                (1.0 - direction.z * direction.z).max(0.0).sqrt(),
            ) * width;
            let mut hit = floor_hit(from, to, areas.as_deref(), flight.floor)
                .map(|(t, p)| (t, p, None, true));
            for (at, barrier) in &barriers {
                if let Some(t) = box_hit(from, to, at.translation, barrier.half_extents) {
                    if hit.as_ref().is_none_or(|h| t < h.0) {
                        let point = from.lerp(to, t);
                        let top = flight.velocity.y < 0.0
                            && point.y >= at.translation.y + barrier.half_extents.y - 0.01;
                        hit = Some((t, point, None, top));
                    }
                }
            }
            let mut body_hits = Vec::new();
            for (target, at, solid, body, container, blob, tissue, ai, chemist, carried) in &targets
            {
                if target == flight.actor
                    || (!body && container.is_none() && !blob && !tissue && !ai && solid.is_none())
                {
                    continue;
                }
                // Held containers move with the actor, but their replicated root
                // is not a collision body. Only placed containers catch spray.
                if container.is_some() && carried {
                    continue;
                }
                let responsive = body || blob || tissue || ai || container.is_some();
                let center = if body && chemist {
                    at.translation - Vec3::Y * 0.65
                } else {
                    at.translation
                };
                let half = solid.map_or_else(
                    || {
                        if body {
                            Vec3::new(0.28, 0.8, 0.28)
                        } else if let Some(container) = container {
                            let (radius, height) = container.kind.dimensions();
                            Vec3::new(radius, height * 0.5, radius)
                        } else {
                            Vec3::splat(0.48)
                        }
                    },
                    |s| s.half_extents,
                );
                // Walls always use their real bounds, rather than the width of
                // the cloud: a wide cone cannot dose through a neighbouring wall.
                let half = half + if responsive { transverse } else { Vec3::ZERO };
                if let Some(t) = box_hit(from, to, center, half) {
                    if responsive
                        && (barriers.iter().any(|(at_barrier, barrier)| {
                            crate::interaction::authority_segment_blocked(
                                from,
                                at.translation,
                                at_barrier.translation,
                                barrier.half_extents,
                            )
                        }) || targets.iter().any(|(wall, wall_at, solid, ..)| {
                            wall != target
                                && solid.is_some_and(|s| {
                                    crate::interaction::authority_segment_blocked(
                                        from,
                                        at.translation,
                                        wall_at.translation,
                                        s.half_extents,
                                    )
                                })
                        }))
                    {
                        continue;
                    }
                    if body {
                        body_hits.push((target, t));
                    }
                    if hit.as_ref().is_none_or(|h| t < h.0) {
                        let p = from.lerp(to, t);
                        let top = !responsive
                            && flight.velocity.y < 0.0
                            && p.y >= center.y + half.y - 0.01;
                        hit = Some((t, p, responsive.then_some(target), top));
                    }
                }
            }
            if let Some((contact, point, target, floor)) = hit {
                if let Some(target) = target {
                    let mut recipients = vec![target];
                    if flight.kind.is_cone_spray() && body_hits.iter().any(|(e, _)| *e == target) {
                        // A broad cloud can catch adjacent bodies at the same
                        // contact plane, sharing this shot's fixed liquid dose.
                        recipients = body_hits
                            .iter()
                            .filter(|(_, t)| *t <= contact + 0.001)
                            .map(|(e, _)| *e)
                            .collect();
                        recipients.sort();
                    }
                    let share = chem_sim::Units::from_f64(
                        flight.solution.total_volume().as_f64() / recipients.len() as f64,
                    );
                    let last = recipients.len() - 1;
                    for (index, recipient) in recipients.into_iter().enumerate() {
                        let amount = if index == last {
                            flight.solution.total_volume()
                        } else {
                            share
                        };
                        let solution = flight.solution.split(amount);
                        let payload = commands
                            .spawn((
                                Container {
                                    kind: flight.kind,
                                    solution,
                                },
                                ImpactPayload {
                                    remaining: 0.5,
                                    point,
                                    actor: flight.actor,
                                    floor: flight.floor,
                                },
                                Visibility::Hidden,
                                crate::until_we_leave_the_lab(),
                            ))
                            .id();
                        requests.write(FromClient {
                            client_id: flight.client,
                            message: ApplyHeldRequested {
                                hand: flight.hand,
                                target: Some(recipient),
                                point: Some(point),
                                aim: None,
                                spray_payload: Some(payload),
                            },
                        });
                    }
                    if flight.kind == ContainerKind::SyringeGun {
                        let ground = Vec3::new(point.x, flight.floor, point.z);
                        land_syringe(&mut commands, ground, &mut flight.solution);
                    }
                    commands.entity(entity).despawn();
                    break;
                } else if floor && flight.kind == ContainerKind::SyringeGun {
                    land_syringe(&mut commands, point, &mut flight.solution);
                    commands.entity(entity).despawn();
                    break;
                } else if floor {
                    let solution =
                        std::mem::replace(&mut flight.solution, chem_sim::Solution::unbounded());
                    crate::chem_world::spawn_puddle(
                        &mut commands,
                        solution,
                        point,
                        Some(flight.actor),
                    );
                    commands.entity(entity).despawn();
                    break;
                } else {
                    // Walls shed liquid downward; ceiling undersides stop its
                    // upward motion and let it fall. Both retain the payload.
                    transform.translation = point - (to - from).normalize_or_zero() * 0.015;
                    flight.velocity = Vec3::new(0.0, flight.velocity.y.min(0.0), 0.0);
                }
            } else {
                transform.translation = to;
                if let Some(direction) = flight.velocity.try_normalize() {
                    transform.rotation = Quat::from_rotation_arc(Vec3::NEG_Z, direction);
                }
            }
            // Outside the authored station, never invent a spill on another
            // deck. In-bounds airborne shots normally land in under 3 seconds.
            if flight.age > 8.0 {
                commands.entity(entity).despawn();
                break;
            }
        }
    }
}

#[derive(Component)]
struct DropOffset(Vec3);

#[cfg(test)]
pub(crate) fn finish_flights(app: &mut App) {
    for _ in 0..400 {
        if app
            .world_mut()
            .query::<&Flight>()
            .iter(app.world())
            .next()
            .is_none()
        {
            break;
        }
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.02));
        app.update();
    }
    // The handler reads an impact's request on the update after `advance`.
    app.update();
}

fn dress(
    mut commands: Commands,
    clouds: Query<(Entity, &SprayCloud), Added<SprayCloud>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
) {
    let (Some(mut meshes), Some(mut materials)) = (meshes, materials) else {
        return;
    };
    if clouds.is_empty() {
        return;
    }
    let mesh = meshes.add(Sphere::new(0.008));
    let dart = meshes.add(Cylinder::new(0.008, 0.09));
    for (entity, cloud) in &clouds {
        let color = cloud.color;
        if cloud.kind == ContainerKind::SyringeGun {
            commands.spawn((
                Mesh3d(dart.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgb(color[0], color[1], color[2]),
                    unlit: true,
                    ..default()
                })),
                // The cylinder's axis is Y; the flight's travel is -Z.
                Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                ChildOf(entity),
                crate::fx::FxOnly,
            ));
            continue;
        }
        let material = materials.add(StandardMaterial {
            base_color: Color::srgba(color[0], color[1], color[2], 0.8),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        });
        for i in 0..24 {
            let a = i as f32 * 2.399963;
            let r = ((i % 7) as f32 + 1.0) / 7.0;
            let offset = Vec3::new(a.cos() * r, a.sin() * r, (i as f32 / 24.0) * 0.32);
            commands.spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                Transform::from_translation(Vec3::new(
                    offset.x * 0.018,
                    offset.y * 0.018,
                    offset.z,
                )),
                DropOffset(offset),
                ChildOf(entity),
                crate::fx::FxOnly,
            ));
        }
    }
}

fn expand_cloud(
    clouds: Query<&SprayCloud>,
    mut drops: Query<(&ChildOf, &DropOffset, &mut Transform)>,
) {
    for (parent, offset, mut at) in &mut drops {
        if let Ok(cloud) = clouds.get(parent.parent()) {
            at.translation = Vec3::new(
                offset.0.x * cloud.radius,
                offset.0.y * cloud.radius,
                offset.0.z,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chem_world::ChemicalPuddle;
    use bevy::ecs::system::RunSystemOnce;
    use chem_sim::{ChemData, Units};

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(ChemDb(
                ChemData::from_ron(
                    include_str!("../assets/data/chem.reagents.ron"),
                    include_str!("../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_message::<FromClient<ApplyHeldRequested>>()
            .add_message::<crate::stagecraft::ActionCue>()
            .add_systems(Update, advance);
        app
    }

    fn fire(app: &mut App, kind: ContainerKind, direction: Vec3, floor: f32) -> Entity {
        let actor = app
            .world_mut()
            .spawn(Transform::from_xyz(
                0.0,
                crate::player::EYE_HEIGHT + floor,
                0.0,
            ))
            .id();
        let mut source = Container::new(kind);
        let reagent = app.world().resource::<ChemDb>().reagent("space_cleaner");
        let _ = source
            .solution
            .add_profiled(reagent, Units::whole(12), 0.6, 7.0);
        source.solution.temperature = chem_sim::Kelvin(310.0);
        let item = app.world_mut().spawn(source).id();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      db: Res<ChemDb>,
                      transforms: Query<&Transform>,
                      mut sources: Query<&mut Container>| {
                    launch(
                        &mut commands,
                        &db,
                        actor,
                        ClientId::Server,
                        item,
                        Hand::Right,
                        transforms.get(actor).unwrap(),
                        direction,
                        &mut sources.get_mut(item).unwrap(),
                    );
                },
            )
            .unwrap();
        item
    }

    fn tick(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    #[test]
    fn free_air_shot_is_airborne_before_landing_with_its_entire_chemistry() {
        let mut app = app();
        let item = fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        assert_eq!(
            app.world()
                .get::<Container>(item)
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(9)
        );
        let cues: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<crate::stagecraft::ActionCue>>()
            .drain()
            .collect();
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, crate::stagecraft::ActionKind::Spray);
        tick(&mut app, 0.1);
        let at = app
            .world_mut()
            .query_filtered::<&Transform, With<Flight>>()
            .single(app.world())
            .unwrap();
        assert!(at.translation.z < -0.5 && at.translation.y > 1.0);
        assert_eq!(
            app.world_mut()
                .query::<&ChemicalPuddle>()
                .iter(app.world())
                .count(),
            0
        );
        finish_flights(&mut app);
        let (puddle, at) = app
            .world_mut()
            .query::<(&ChemicalPuddle, &Transform)>()
            .single(app.world())
            .unwrap();
        assert_eq!(puddle.solution.total_volume(), Units::whole(3));
        let reagent = app.world().resource::<ChemDb>().reagent("space_cleaner");
        assert!((puddle.solution.purity_of(reagent) - 0.6).abs() < 0.00001);
        assert_eq!(puddle.solution.temperature, chem_sim::Kelvin(310.0));
        assert!(at.translation.y.abs() < 0.001);
        assert!(at.translation.z < -2.0);
    }

    #[test]
    fn upward_spray_falls_back_onto_the_same_deck() {
        let mut app = app();
        let mut areas = WalkableAreas::default();
        let bounds = crate::lab::Bounds {
            min_x: -20.0,
            max_x: 20.0,
            min_z: -20.0,
            max_z: 20.0,
        };
        areas.push_surface(bounds, None, None, crate::lab::FloorProfile::Flat(0.0));
        areas.push_surface(bounds, None, None, crate::lab::FloorProfile::Flat(4.0));
        app.insert_resource(areas);
        fire(&mut app, ContainerKind::SprayBottle, Vec3::Y, 4.0);
        tick(&mut app, 0.1);
        let at = app
            .world_mut()
            .query_filtered::<&Transform, With<Flight>>()
            .single(app.world())
            .unwrap();
        assert!(at.translation.y > 6.0);
        finish_flights(&mut app);
        let (puddle, at) = app
            .world_mut()
            .query::<(&ChemicalPuddle, &Transform)>()
            .single(app.world())
            .unwrap();
        assert!((at.translation.y - 4.0).abs() < 0.001);
        assert_eq!(puddle.solution.total_volume(), Units::whole(3));
    }

    #[test]
    fn every_spray_stops_at_the_ceiling_underside_and_falls_to_the_floor() {
        for kind in [
            ContainerKind::SprayBottle,
            ContainerKind::PressureSprayer,
            ContainerKind::WaterGun,
            ContainerKind::ChemicalJet,
        ] {
            let mut app = app();
            let underside = 3.0 - crate::lab::CEILING_PANEL_DROP;
            app.world_mut().spawn((
                Transform::from_xyz(0.0, underside + 0.1, 0.0),
                SprayBarrier {
                    half_extents: Vec3::new(4.0, 0.1, 4.0),
                },
            ));
            let item = fire(&mut app, kind, Vec3::Y, 0.0);
            let mut touched = false;
            for _ in 0..100 {
                tick(&mut app, 0.02);
                let mut flights = app.world_mut().query::<(&Flight, &Transform)>();
                let Some((flight, at)) = flights.iter(app.world()).next() else {
                    break;
                };
                assert!(
                    at.translation.y <= underside + 0.001,
                    "{kind:?} passed through the roof"
                );
                if flight.velocity.y <= 0.0 && at.translation.y > underside - 0.08 {
                    touched = true;
                }
            }
            assert!(touched, "{kind:?} never reached the ceiling");
            finish_flights(&mut app);
            let (puddle, at) = app
                .world_mut()
                .query::<(&ChemicalPuddle, &Transform)>()
                .single(app.world())
                .unwrap();
            assert!(
                at.translation.y.abs() < 0.001,
                "liquid belongs on the floor, not atop the roof"
            );
            assert_eq!(puddle.solution.total_volume(), kind.application_dose());
            assert_eq!(
                app.world()
                    .get::<Container>(item)
                    .unwrap()
                    .solution
                    .total_volume(),
                Units::whole(12) - kind.application_dose()
            );
        }
    }

    #[test]
    fn a_broad_spray_cannot_dose_a_body_on_the_other_side_of_the_ceiling() {
        let mut app = app();
        app.world_mut().spawn((
            Transform::from_xyz(0.0, 3.05, 0.0),
            SprayBarrier {
                half_extents: Vec3::new(4.0, 0.05, 4.0),
            },
        ));
        app.world_mut()
            .spawn((Transform::from_xyz(0.17, 4.03, 0.0), Body::default()));
        fire(&mut app, ContainerKind::PressureSprayer, Vec3::Y, 0.0);
        finish_flights(&mut app);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .next()
            .is_none());
        assert_eq!(
            app.world_mut()
                .query::<&ChemicalPuddle>()
                .single(app.world())
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
    }

    #[test]
    fn thin_wall_catches_a_jet_and_its_liquid_runs_down_in_front() {
        let mut app = app();
        app.world_mut().spawn((
            Transform::from_xyz(0.0, 1.5, -1.0),
            Solid {
                half_extents: Vec3::new(2.0, 1.5, 0.015),
            },
        ));
        app.world_mut()
            .spawn((Transform::from_xyz(0.0, 0.93, -2.0), Body::default()));
        fire(&mut app, ContainerKind::ChemicalJet, Vec3::NEG_Z, 0.0);
        finish_flights(&mut app);
        let (puddle, at) = app
            .world_mut()
            .query::<(&ChemicalPuddle, &Transform)>()
            .single(app.world())
            .unwrap();
        assert!(at.translation.z > -0.985);
        assert_eq!(puddle.solution.total_volume(), Units::whole(5));
        assert!(app
            .world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .next()
            .is_none());
    }

    #[test]
    fn a_body_intercepts_the_actual_cloud_after_travel_time() {
        let mut app = app();
        let target = app
            .world_mut()
            .spawn((Transform::from_xyz(0.0, 0.93, -2.0), Body::default()))
            .id();
        fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        tick(&mut app, 0.05);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .next()
            .is_none());
        finish_flights(&mut app);
        let requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, Some(target));
        let payload = requests[0].spray_payload.unwrap();
        assert_eq!(
            app.world()
                .get::<Container>(payload)
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
        assert_eq!(
            app.world_mut()
                .query::<&ChemicalPuddle>()
                .iter(app.world())
                .count(),
            0
        );
    }

    #[test]
    fn dropping_or_emptying_the_tool_cannot_change_an_airborne_payload() {
        let mut app = app();
        let item = fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        app.world_mut().entity_mut(item).despawn();
        finish_flights(&mut app);
        assert_eq!(
            app.world_mut()
                .query::<&ChemicalPuddle>()
                .single(app.world())
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
    }

    #[test]
    fn the_wire_carries_aim_but_never_an_authority_impact_override() {
        let request = ApplyHeldRequested {
            hand: Hand::Left,
            target: None,
            point: None,
            aim: Some(Vec3::Y),
            spray_payload: Some(Entity::PLACEHOLDER),
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(!wire.contains("spray_payload"));
        let decoded: ApplyHeldRequested = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded.aim, request.aim);
        assert_eq!(decoded.spray_payload, None);
    }

    #[test]
    fn a_placed_container_can_catch_the_travelling_liquid() {
        let mut app = app();
        let receiver = app
            .world_mut()
            .spawn((
                Container::new(ContainerKind::Beaker),
                Transform::from_xyz(0.17, 1.45, -0.8),
            ))
            .id();
        fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        finish_flights(&mut app);
        let requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, Some(receiver));
        assert_eq!(
            app.world()
                .get::<Container>(requests[0].spray_payload.unwrap())
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
    }

    #[test]
    fn replicated_cloud_state_dresses_real_droplets_and_controls_their_spread() {
        let mut app = app();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .add_systems(Update, (dress, expand_cloud).chain().after(advance));
        fire(&mut app, ContainerKind::PressureSprayer, Vec3::NEG_Z, 0.0);
        tick(&mut app, 0.1);
        let cloud = app
            .world_mut()
            .query::<&SprayCloud>()
            .single(app.world())
            .unwrap();
        assert!(cloud.radius > 0.4);
        let wire = postcard::to_allocvec(cloud).unwrap();
        let received: SprayCloud = postcard::from_bytes(&wire).unwrap();
        assert_eq!(received.color, cloud.color);
        assert_eq!(received.radius, cloud.radius);
        assert_eq!(received.kind, ContainerKind::PressureSprayer);
        let mut drops = app
            .world_mut()
            .query::<(&Mesh3d, &Transform, &DropOffset)>();
        assert_eq!(drops.iter(app.world()).count(), 24);
        assert!(drops
            .iter(app.world())
            .any(|(_, t, _)| t.translation.x.abs() > 0.2));
        finish_flights(&mut app);
        assert_eq!(
            app.world_mut()
                .query::<&DropOffset>()
                .iter(app.world())
                .count(),
            0
        );
    }
}
