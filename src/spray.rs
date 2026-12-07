//! Authority-owned airborne chemistry. The visible cloud follows the same
//! trajectory that decides contact. A shot that strikes the floor pools there;
//! one that strikes a wall or ceiling wets whatever grows or hangs within its
//! splash, and the rest clings as a film that drips off by what it is.
use std::collections::HashMap;

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Runoff, Units};
use serde::{Deserialize, Serialize};

use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::chem_world::ChemicalPuddle;
use crate::containers::{Container, ContainerKind, Hand};
use crate::lab::{Solid, SprayBarrier, WalkableAreas};
use crate::net::is_authority;

/// How often a film lets a drip go. Liquid runs off a wall faster than it
/// gathers into a drop under a ceiling. First-pass numbers.
const WALL_DRIP_SECONDS: f32 = 1.0;
const CEILING_DRIP_SECONDS: f32 = 2.0;
/// The smallest drip worth a flight; a film's runny part leaves in about three.
const DRIP: Units = Units::whole(1);
/// How long fuel, lube and glue hang on before they too start to run.
const CLING_SECONDS: f32 = 40.0;

pub(crate) struct SprayPlugin;
impl Plugin for SprayPlugin {
    fn build(&self, app: &mut App) {
        app.replicate::<SprayCloud>().add_systems(
            Update,
            (
                // After the body handler, so the payload an impact spawns is
                // flushed before the request that names it is read next frame.
                (advance, drip_films)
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
    /// Whose spill it becomes.
    owner: Option<Entity>,
    /// Never strikes this: the shooter, for a shot just leaving the nozzle.
    /// A drip has none, so it can land on the chemist who sprayed it.
    skip: Option<Entity>,
    /// The connection to answer for anything it lands on. A drip off a film
    /// nobody owns has none, and lands only on surfaces.
    client: Option<ClientId>,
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
    owner: Option<Entity>,
    floor: f32,
    /// The wall or ceiling the shot struck, when it reached its recipient
    /// through that surface. What the recipient declines clings there.
    surface: Option<Vec3>,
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
    let direction = direction.try_normalize()?;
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
            owner: Some(actor),
            skip: Some(actor),
            client: Some(client),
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
/// Returns how far along the segment it enters, and the face it enters
/// through as an outward normal.
fn box_hit(from: Vec3, to: Vec3, center: Vec3, half: Vec3) -> Option<(f32, Vec3)> {
    let delta = to - from;
    let mut enter = 0.0_f32;
    let mut exit = 1.0_f32;
    // Starting inside, the face is the one it was heading away from.
    let mut normal = -delta.normalize_or_zero();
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
            if a.min(b) > enter {
                enter = a.min(b);
                normal = Vec3::ZERO;
                normal[axis] = -delta[axis].signum();
            }
            exit = exit.min(a.max(b));
            if enter > exit {
                return None;
            }
        }
    }
    (exit >= 0.0 && enter <= 1.0).then_some((enter.max(0.0), normal))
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
        Option<&'static crate::blob::BlobSite>,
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

/// Shares the whole shot among `recipients` through the same request a held
/// application makes, so every receiver keeps its own rules. What one
/// declines clings to `surface` if the shot reached it through a wall or
/// ceiling, and otherwise falls to the floor.
fn deliver(
    commands: &mut Commands,
    requests: &mut MessageWriter<FromClient<ApplyHeldRequested>>,
    flight: &mut Flight,
    client: ClientId,
    recipients: &[Entity],
    point: Vec3,
    surface: Option<Vec3>,
) {
    let share = Units::from_f64(flight.solution.total_volume().as_f64() / recipients.len() as f64);
    let last = recipients.len() - 1;
    for (index, &recipient) in recipients.iter().enumerate() {
        let amount = if index == last {
            flight.solution.total_volume()
        } else {
            share
        };
        let payload = commands
            .spawn((
                Container {
                    kind: flight.kind,
                    solution: flight.solution.split(amount),
                },
                ImpactPayload {
                    remaining: 0.5,
                    point,
                    owner: flight.owner,
                    floor: flight.floor,
                    surface,
                },
                Visibility::Hidden,
                crate::until_we_leave_the_lab(),
            ))
            .id();
        requests.write(FromClient {
            client_id: client,
            message: ApplyHeldRequested {
                hand: flight.hand,
                target: Some(recipient),
                point: Some(point),
                aim: None,
                spray_payload: Some(payload),
            },
        });
    }
}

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
            // An inactive/unsupported recipient may decline the application.
            // Its unconsumed liquid stays on the surface it was struck
            // through, or drains onto the floor, instead of vanishing.
            let solution =
                std::mem::replace(&mut container.solution, chem_sim::Solution::unbounded());
            if let Some(normal) = payload.surface {
                crate::chem_world::spawn_film(
                    &mut commands,
                    solution,
                    payload.point,
                    normal,
                    payload.owner,
                );
            } else if let Some((_, point)) = floor_hit(
                payload.point,
                payload.point.with_y(payload.floor - 10.0),
                areas.as_deref(),
                payload.floor,
            ) {
                crate::chem_world::spawn_puddle(&mut commands, solution, point, payload.owner);
            }
            commands.entity(entity).despawn();
        }
    }
    // Whether a wall, door or ceiling panel stands between two points. A
    // fixture's own collider never hides it.
    let occluded = |from: Vec3, to: Vec3, except: Entity| {
        barriers.iter().any(|(at, barrier)| {
            crate::interaction::authority_segment_blocked(
                from,
                to,
                at.translation,
                barrier.half_extents,
            )
        }) || targets.iter().any(|(wall, wall_at, solid, ..)| {
            wall != except
                && solid.is_some_and(|s| {
                    crate::interaction::authority_segment_blocked(
                        from,
                        to,
                        wall_at.translation,
                        s.half_extents,
                    )
                })
        })
    };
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
                .map(|(t, p)| (t, p, None, Vec3::Y));
            for (at, barrier) in &barriers {
                if let Some((t, normal)) = box_hit(from, to, at.translation, barrier.half_extents) {
                    if hit.as_ref().is_none_or(|h| t < h.0) {
                        hit = Some((t, from.lerp(to, t), None, normal));
                    }
                }
            }
            let mut body_hits = Vec::new();
            for (target, at, solid, body, container, blob, tissue, ai, chemist, carried) in &targets
            {
                if Some(target) == flight.skip
                    || (!body
                        && container.is_none()
                        && blob.is_none()
                        && !tissue
                        && !ai
                        && solid.is_none())
                {
                    continue;
                }
                // Held containers move with the actor, but their replicated root
                // is not a collision body. Only placed containers catch spray.
                if container.is_some() && carried {
                    continue;
                }
                let responsive = body || blob.is_some() || tissue || ai || container.is_some();
                // Anything that answers needs somebody to answer for the shot.
                if responsive && flight.client.is_none() {
                    continue;
                }
                let (center, half) = contact_box(at, solid, body, chemist, container, blob);
                // Walls always use their real bounds, rather than the width of
                // the cloud: a wide cone cannot dose through a neighbouring wall.
                let half = half + if responsive { transverse } else { Vec3::ZERO };
                if let Some((t, normal)) = box_hit(from, to, center, half) {
                    if responsive && occluded(from, center, target) {
                        continue;
                    }
                    if body {
                        body_hits.push((target, t));
                    }
                    if hit.as_ref().is_none_or(|h| t < h.0) {
                        hit = Some((t, from.lerp(to, t), responsive.then_some(target), normal));
                    }
                }
            }
            if let Some((contact, point, target, normal)) = hit {
                let floor = normal.y > 0.5;
                if let (Some(target), Some(client)) = (target, flight.client) {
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
                    deliver(
                        &mut commands,
                        &mut requests,
                        &mut flight,
                        client,
                        &recipients,
                        point,
                        None,
                    );
                    if flight.kind == ContainerKind::SyringeGun {
                        let ground = Vec3::new(point.x, flight.floor, point.z);
                        land_syringe(&mut commands, ground, &mut flight.solution);
                    }
                    commands.entity(entity).despawn();
                    break;
                } else if flight.kind == ContainerKind::SyringeGun {
                    if floor {
                        land_syringe(&mut commands, point, &mut flight.solution);
                        commands.entity(entity).despawn();
                        break;
                    }
                    // A dart glances off walls and ceiling undersides and falls.
                    transform.translation = point - (to - from).normalize_or_zero() * 0.015;
                    flight.velocity = Vec3::new(0.0, flight.velocity.y.min(0.0), 0.0);
                } else if floor {
                    let solution =
                        std::mem::replace(&mut flight.solution, chem_sim::Solution::unbounded());
                    crate::chem_world::spawn_puddle(&mut commands, solution, point, flight.owner);
                    commands.entity(entity).despawn();
                    break;
                } else {
                    // A wall or ceiling. The splash wets what is mounted on
                    // it, as far as the cloud is wide or the film spreads.
                    let reach = width.max(crate::chem_world::radius_for(
                        flight.solution.total_volume(),
                    ));
                    let lip = point + normal * 0.05;
                    let mut fixtures: Vec<Entity> = targets
                        .iter()
                        .filter(|(_, _, _, _, _, blob, tissue, ai, ..)| {
                            blob.is_some() || *tissue || *ai
                        })
                        .filter_map(|(target, at, solid, _, _, blob, ..)| {
                            let (center, radius) = blob.map_or_else(
                                || {
                                    (
                                        at.translation,
                                        solid.map_or(0.48, |s| s.half_extents.max_element()),
                                    )
                                },
                                |site| crate::blob::contact_sphere(site, at),
                            );
                            let toward = center - point;
                            (toward.length() <= reach + radius
                                && toward.dot(normal) >= -radius
                                && !occluded(lip, center, target))
                            .then_some(target)
                        })
                        .collect();
                    fixtures.sort();
                    match flight.client.filter(|_| !fixtures.is_empty()) {
                        Some(client) => deliver(
                            &mut commands,
                            &mut requests,
                            &mut flight,
                            client,
                            &fixtures,
                            point,
                            Some(normal),
                        ),
                        None => {
                            let solution = std::mem::replace(
                                &mut flight.solution,
                                chem_sim::Solution::unbounded(),
                            );
                            crate::chem_world::spawn_film(
                                &mut commands,
                                solution,
                                point,
                                normal,
                                flight.owner,
                            );
                        }
                    }
                    commands.entity(entity).despawn();
                    break;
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

/// The box a spray has to pass through to strike a target, before a cone's
/// width is added. Blob tissue is its drawn sphere, wherever it is mounted.
fn contact_box(
    at: &Transform,
    solid: Option<&Solid>,
    body: bool,
    chemist: bool,
    container: Option<&Container>,
    blob: Option<&crate::blob::BlobSite>,
) -> (Vec3, Vec3) {
    if let Some(site) = blob {
        let (center, radius) = crate::blob::contact_sphere(site, at);
        return (center, Vec3::splat(radius));
    }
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
    (center, half)
}

/// Films on walls and ceilings let go of what runs. What flashes off goes at
/// once, runny liquid leaves a drip at a time, and fuel, lube and glue hang on
/// for [`CLING_SECONDS`] first. Each drip is a real shot falling from the
/// film, so it pools below or lands on whoever is standing underneath.
fn drip_films(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    chemists: Query<&crate::player::Chemist>,
    mut films: Query<(Entity, &Transform, &mut ChemicalPuddle)>,
    mut clocks: Local<HashMap<Entity, (f32, f32)>>,
) {
    let dt = time.delta_secs();
    clocks.retain(|entity, _| films.contains(*entity));
    for (entity, at, mut film) in &mut films {
        let Some(normal) = film.normal else {
            continue;
        };
        let interval = if normal.y < -0.5 {
            CEILING_DRIP_SECONDS
        } else {
            WALL_DRIP_SECONDS
        };
        // The first beat is a full interval away, so a new film's one-shot
        // effects (a cleaner's scrub, an acid's bite) act before it thins.
        let (age, wait) = clocks.entry(entity).or_insert((0.0, interval));
        *age += dt;
        *wait -= dt;
        if *wait > 0.0 {
            continue;
        }
        *wait = interval;
        let temperature = film.solution.temperature;
        let runoff = |id| db.reagents.get(id).runoff(temperature);
        let _gone = film
            .solution
            .split_where(|id| runoff(id) == Runoff::Evaporates);
        let clung_long_enough = *age >= CLING_SECONDS;
        let mut runny = film
            .solution
            .split_where(|id| clung_long_enough || runoff(id) == Runoff::Drips);
        let size = Units::from_f64(runny.total_volume().as_f64() / 3.0).max(DRIP);
        let drip = runny.split(size);
        let rest = runny.total_volume();
        runny.transfer_to(&mut film.solution, rest);
        if drip.is_empty() {
            continue;
        }
        commands.spawn((
            SprayCloud {
                color: drip.color(&db.reagents),
                kind: ContainerKind::SprayBottle,
                radius: 0.018,
            },
            Flight {
                owner: film.owner,
                skip: None,
                client: film
                    .owner
                    .and_then(|owner| chemists.get(owner).ok())
                    .map(|chemist| chemist.client),
                hand: Hand::Right,
                kind: ContainerKind::SprayBottle,
                solution: drip,
                velocity: Vec3::ZERO,
                age: 0.0,
                // Only read without walkable areas, i.e. in headless tests,
                // where the floor is level at zero.
                floor: 0.0,
                travelled: 0.0,
            },
            Transform::from_translation(at.translation + normal * 0.03)
                .with_rotation(Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::NEG_Y)),
            Replicated,
            crate::fx::FxOnly,
            crate::until_we_leave_the_lab(),
        ));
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
    use bevy::ecs::system::RunSystemOnce;
    use chem_sim::ChemData;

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
            .add_systems(Update, (advance, drip_films));
        app
    }

    /// One shot of 12u of `key` at 60% purity, from a chemist standing on
    /// `floor`. Returns the sprayer item.
    fn fire_with(
        app: &mut App,
        kind: ContainerKind,
        key: &str,
        direction: Vec3,
        floor: f32,
    ) -> Entity {
        let actor = app
            .world_mut()
            .spawn((
                Transform::from_xyz(0.0, crate::player::EYE_HEIGHT + floor, 0.0),
                crate::player::Chemist {
                    client: ClientId::Server,
                },
            ))
            .id();
        let mut source = Container::new(kind);
        let reagent = app.world().resource::<ChemDb>().reagent(key);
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

    fn fire(app: &mut App, kind: ContainerKind, direction: Vec3, floor: f32) -> Entity {
        fire_with(app, kind, "water", direction, floor)
    }

    fn tick(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    fn films(app: &mut App) -> Vec<(ChemicalPuddle, Transform)> {
        app.world_mut()
            .query::<(&ChemicalPuddle, &Transform)>()
            .iter(app.world())
            .filter(|(spill, _)| !spill.on_floor())
            .map(|(spill, at)| (spill.clone(), *at))
            .collect()
    }

    fn pools(app: &mut App) -> Vec<(ChemicalPuddle, Transform)> {
        app.world_mut()
            .query::<(&ChemicalPuddle, &Transform)>()
            .iter(app.world())
            .filter(|(spill, _)| spill.on_floor())
            .map(|(spill, at)| (spill.clone(), *at))
            .collect()
    }

    fn pooled(app: &mut App) -> Units {
        pools(app)
            .iter()
            .map(|(spill, _)| spill.solution.total_volume())
            .sum()
    }

    /// Runs until every shot has landed and every film has dripped or
    /// flashed off. Empty films are left for `chem_world` to clear, so a
    /// film counts as gone once it holds nothing.
    fn finish_films(app: &mut App) {
        for _ in 0..1500 {
            let flying = app
                .world_mut()
                .query::<&Flight>()
                .iter(app.world())
                .next()
                .is_some();
            if !flying && films(app).iter().all(|(film, _)| film.solution.is_empty()) {
                break;
            }
            tick(app, 0.02);
        }
        app.update();
    }

    /// The one item a check expects, failing loudly on none or several.
    fn only<T>(items: Vec<T>) -> T {
        assert_eq!(items.len(), 1, "expected exactly one");
        items.into_iter().next().unwrap()
    }

    fn requests(app: &mut App) -> Vec<ApplyHeldRequested> {
        app.world_mut()
            .resource_mut::<Messages<FromClient<ApplyHeldRequested>>>()
            .drain()
            .map(|request| request.message)
            .collect()
    }

    fn ceiling(app: &mut App) -> f32 {
        let underside = 3.0 - crate::lab::CEILING_PANEL_DROP;
        app.world_mut().spawn((
            Transform::from_xyz(0.0, underside + 0.1, 0.0),
            SprayBarrier {
                half_extents: Vec3::new(4.0, 0.1, 4.0),
            },
        ));
        underside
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
        assert!(pools(&mut app).is_empty());
        finish_flights(&mut app);
        let (puddle, at) = only(pools(&mut app));
        assert_eq!(puddle.solution.total_volume(), Units::whole(3));
        let water = app.world().resource::<ChemDb>().reagent("water");
        assert!((puddle.solution.purity_of(water) - 0.6).abs() < 0.00001);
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
        let (puddle, at) = only(pools(&mut app));
        assert!((at.translation.y - 4.0).abs() < 0.001);
        assert_eq!(puddle.solution.total_volume(), Units::whole(3));
    }

    #[test]
    fn every_spray_wets_the_ceiling_underside_then_drips_to_the_floor() {
        for kind in [
            ContainerKind::SprayBottle,
            ContainerKind::PressureSprayer,
            ContainerKind::WaterGun,
            ContainerKind::ChemicalJet,
        ] {
            let mut app = app();
            let underside = ceiling(&mut app);
            let item = fire(&mut app, kind, Vec3::Y, 0.0);
            for _ in 0..100 {
                tick(&mut app, 0.02);
                let mut flights = app.world_mut().query::<(&Flight, &Transform)>();
                let Some((_, at)) = flights.iter(app.world()).next() else {
                    break;
                };
                assert!(
                    at.translation.y <= underside + 0.001,
                    "{kind:?} passed through the roof"
                );
            }
            let (film, at) = only(films(&mut app));
            assert_eq!(film.normal, Some(Vec3::NEG_Y), "{kind:?} film faces down");
            assert!((at.translation.y - underside).abs() < 0.05);
            assert_eq!(film.solution.total_volume(), kind.application_dose());
            assert!(pools(&mut app).is_empty(), "{kind:?} clung before it fell");

            finish_films(&mut app);
            assert!(
                pools(&mut app)
                    .iter()
                    .all(|(_, at)| at.translation.y.abs() < 0.001),
                "liquid belongs on the floor, not atop the roof"
            );
            assert_eq!(pooled(&mut app), kind.application_dose(), "{kind:?}");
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
        finish_films(&mut app);
        assert!(requests(&mut app).is_empty());
        assert_eq!(pooled(&mut app), Units::whole(3));
    }

    #[test]
    fn thin_wall_catches_a_jet_and_its_film_runs_down_in_front() {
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
        let (film, at) = only(films(&mut app));
        assert_eq!(film.normal, Some(Vec3::Z), "faces the shooter");
        assert!(at.translation.z > -0.985 && at.translation.y > 0.5);
        finish_films(&mut app);
        assert_eq!(pooled(&mut app), Units::whole(5));
        assert!(pools(&mut app)
            .iter()
            .all(|(_, at)| at.translation.z > -0.985));
        assert!(requests(&mut app).is_empty());
    }

    #[test]
    fn a_ceiling_strike_wets_growth_hanging_beside_it_and_what_it_refuses_clings() {
        let mut app = app();
        let underside = ceiling(&mut app);
        // Clear of the shot's own path, inside the splash it makes up there.
        let growth = app
            .world_mut()
            .spawn((
                Transform::from_xyz(1.0, underside - 0.2, 0.0),
                crate::changeling::ChangelingTissue {
                    campaign: 0,
                    state: crate::changeling::TissueState::Live,
                    rupture: 0,
                },
            ))
            .id();
        fire(&mut app, ContainerKind::SprayBottle, Vec3::Y, 0.0);
        finish_flights(&mut app);
        let request = only(requests(&mut app));
        assert_eq!(request.target, Some(growth));
        assert_eq!(
            app.world()
                .get::<Container>(request.spray_payload.unwrap())
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
        // Nothing here takes it up, so after a moment it is wet ceiling.
        tick(&mut app, 0.6);
        let (film, _) = only(films(&mut app));
        assert_eq!(film.normal, Some(Vec3::NEG_Y));
        assert_eq!(film.solution.total_volume(), Units::whole(3));
    }

    #[test]
    fn blob_tissue_is_struck_across_its_drawn_mass_not_a_box_round_its_marker() {
        let mut app = app();
        // Wall growth facing the shooter. Its marker is far enough aside that
        // the old 0.48 m marker box missed the shot; its drawn core does not.
        let site = app
            .world_mut()
            .spawn((
                Transform::from_xyz(-0.55, crate::player::EYE_HEIGHT - 0.3, -2.0),
                crate::blob::BlobSite {
                    campaign: 0,
                    index: 0,
                    parent: None,
                    role: crate::blob::SiteRole::Core,
                    mount: crate::blob::SiteMount::Wall,
                    stage: crate::blob::BlobVisualStage::Active,
                    rupture: 0,
                    warning: false,
                    spread: 0,
                    grown: 20,
                    burn: 0,
                    phase: 0,
                    seared: 0,
                },
            ))
            .id();
        fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        finish_flights(&mut app);
        let request = only(requests(&mut app));
        assert_eq!(request.target, Some(site));
    }

    #[test]
    fn a_ceiling_drip_lands_on_whoever_stands_beneath() {
        let mut app = app();
        ceiling(&mut app);
        // Angled, so the shot itself lands nowhere near where it will drip.
        fire(
            &mut app,
            ContainerKind::PressureSprayer,
            Vec3::new(0.0, 1.0, -1.0),
            0.0,
        );
        finish_flights(&mut app);
        let (_, at) = only(films(&mut app));
        let beneath = app
            .world_mut()
            .spawn((
                Transform::from_xyz(at.translation.x, 0.93, at.translation.z),
                Body::default(),
            ))
            .id();
        finish_films(&mut app);
        let dripped = requests(&mut app);
        assert!(!dripped.is_empty());
        assert!(dripped
            .iter()
            .all(|request| request.target == Some(beneath) && request.spray_payload.is_some()));
    }

    #[test]
    fn a_cleaner_film_flashes_off_instead_of_pooling() {
        let mut app = app();
        app.world_mut().spawn((
            Transform::from_xyz(0.0, 1.5, -1.0),
            Solid {
                half_extents: Vec3::new(2.0, 1.5, 0.015),
            },
        ));
        fire_with(
            &mut app,
            ContainerKind::SprayBottle,
            "space_cleaner",
            Vec3::NEG_Z,
            0.0,
        );
        finish_flights(&mut app);
        assert_eq!(films(&mut app).len(), 1);
        finish_films(&mut app);
        assert_eq!(pooled(&mut app), Units::ZERO);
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
        assert!(requests(&mut app).is_empty());
        finish_flights(&mut app);
        let request = only(requests(&mut app));
        assert_eq!(request.target, Some(target));
        assert_eq!(
            app.world()
                .get::<Container>(request.spray_payload.unwrap())
                .unwrap()
                .solution
                .total_volume(),
            Units::whole(3)
        );
        assert!(pools(&mut app).is_empty());
    }

    #[test]
    fn dropping_or_emptying_the_tool_cannot_change_an_airborne_payload() {
        let mut app = app();
        let item = fire(&mut app, ContainerKind::SprayBottle, Vec3::NEG_Z, 0.0);
        app.world_mut().entity_mut(item).despawn();
        finish_flights(&mut app);
        assert_eq!(pooled(&mut app), Units::whole(3));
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
        let request = only(requests(&mut app));
        assert_eq!(request.target, Some(receiver));
        assert_eq!(
            app.world()
                .get::<Container>(request.spray_payload.unwrap())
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
