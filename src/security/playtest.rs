//! Opt-in rendered solo/co-op acceptance through real patrols and raid movement.
use super::*;
use crate::crew::CrewMember;
use crate::utility_ai::{ActionTarget, CurrentAction, UtilityActionId};
use bevy::ecs::entity::MapEntities;
use bevy::render::view::screenshot::{save_to_disk, Screenshot};
use bevy_replicon::prelude::*;
use chem_sim::{Route, Units};
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Serialize, Deserialize, MapEntities)]
struct Fixture {
    phase: u8,
    #[entities]
    batches: Vec<Entity>,
    #[entities]
    hidden: Entity,
    #[entities]
    rinsed: Entity,
    #[entities]
    patrol: Entity,
    #[entities]
    raid: Option<Entity>,
    warning_at: f32,
    first_search_at: Option<f32>,
    counterplayed: bool,
}

#[derive(Resource, Default)]
struct Scenario {
    started: Option<std::time::Instant>,
    shots: std::collections::HashSet<String>,
    patrol_seen: bool,
    notice_seen: bool,
    deadline: Option<std::time::Instant>,
}

pub(super) fn install(app: &mut App) {
    app.replicate::<Fixture>()
        .init_resource::<Scenario>()
        .add_systems(
            Update,
            drive
                .run_if(in_state(AppState::Playing))
                .run_if(resource_exists::<crate::lab::MapReady>),
        );
}

fn output(world: &World) -> std::path::PathBuf {
    let role = match world.resource::<crate::net::LaunchMode>() {
        crate::net::LaunchMode::Singleplayer => "solo",
        crate::net::LaunchMode::Join(_) => "client",
        _ => "host",
    };
    std::path::PathBuf::from("target/security-raid-playtest").join(role)
}

fn finish(world: &mut World, text: String, failed: bool) {
    let directory = output(world);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("result.txt"), text).unwrap();
    world.write_message(if failed {
        AppExit::error()
    } else {
        AppExit::Success
    });
}

fn shot(world: &mut World, name: &str, target: Vec3) {
    if !world.resource_mut::<Scenario>().shots.insert(name.into()) {
        return;
    }
    world
        .resource_mut::<crate::capture::CaptureState>()
        .free_camera = true;
    let mut eye = world
        .resource::<crate::nav::NavGraph>()
        .standable_goal(target + Vec3::new(2.0, 0.0, 3.0));
    eye.y = target.y + 1.0;
    for mut camera in world
        .query_filtered::<&mut Transform, With<crate::player::PlayerCamera>>()
        .iter_mut(world)
    {
        *camera = Transform::from_translation(eye).looking_at(target + Vec3::Y * 0.3, Vec3::Y);
    }
    let directory = output(world);
    std::fs::create_dir_all(&directory).unwrap();
    world
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(directory.join(format!("{name}.png"))));
}

fn seed(world: &mut World, patrol: Entity, point: Vec3) -> Option<Fixture> {
    let locker = world
        .query_filtered::<Entity, With<crate::security_case::CaseLocker>>()
        .iter(world)
        .next()?;
    let mut batches = Vec::new();
    // Use authored, reachable floor centres so neither this driver nor the
    // officer can teleport through furniture to claim a successful search.
    for (index, authored_room) in ["Chemistry", "Mixing Hall", "Reaction Bay"]
        .into_iter()
        .enumerate()
    {
        let areas = world.resource::<crate::lab::WalkableAreas>();
        // Current station maps call Chemistry's main room Mixing Hall. Exercise
        // a second separated aisle there when no Chemistry room is authored.
        let room = if authored_room == "Chemistry"
            && !areas
                .regions()
                .iter()
                .any(|r| r.room.as_deref() == Some(authored_room))
        {
            "Mixing Hall"
        } else {
            authored_room
        };
        let mut regions: Vec<_> = areas
            .regions()
            .iter()
            .filter(|region| region.room.as_deref() == Some(room))
            .collect();
        regions.sort_by(|a, b| {
            let area = |bounds: crate::lab::Bounds| {
                (bounds.max_x - bounds.min_x) * (bounds.max_z - bounds.min_z)
            };
            area(b.bounds).total_cmp(&area(a.bounds))
        });
        let region = regions
            .get(if index == 0 && room == "Mixing Hall" {
                1
            } else {
                0
            })
            .or_else(|| regions.first())?;
        let mut at = region.bounds.center();
        at.y = region.floor_at(at) + 0.15;
        let mut container = Container::new(crate::containers::ContainerKind::LargeBeaker);
        let _ = container.solution.add(
            world.resource::<ChemDb>().reagent("space_drugs"),
            Units::whole(10),
        );
        let batch = world
            .spawn((
                Replicated,
                container,
                Transform::from_translation(at),
                Visibility::default(),
                crate::containers::Stored(locker),
                crate::interaction::Interactable::new("Drug batch"),
                crate::until_we_leave_the_lab(),
            ))
            .id();
        batches.push(batch);
    }
    let mut container = Container::new(crate::containers::ContainerKind::LargeBeaker);
    let _ = container.solution.add(
        world.resource::<ChemDb>().reagent("space_drugs"),
        Units::whole(10),
    );
    let hidden = world
        .spawn((
            Replicated,
            container,
            crate::containers::Stored(locker),
            Transform::default(),
            Visibility::Hidden,
            crate::until_we_leave_the_lab(),
        ))
        .id();
    let at = world.get::<Transform>(batches[0])?.translation + Vec3::Z * 0.4;
    let mut rinse = Container::new(crate::containers::ContainerKind::LargeBeaker);
    let _ = rinse.solution.add(
        world.resource::<ChemDb>().reagent("space_drugs"),
        Units::whole(10),
    );
    let rinsed = world
        .spawn((
            Replicated,
            rinse,
            crate::containers::Stored(locker),
            Transform::from_translation(at),
            Visibility::Hidden,
            crate::until_we_leave_the_lab(),
        ))
        .id();
    let data = world.resource::<ChemDb>().0.clone();
    for (i, side) in [Vec3::X, Vec3::NEG_X, Vec3::Z].into_iter().enumerate() {
        let mut at = world
            .resource::<crate::nav::NavGraph>()
            .standable_goal(point + side * 1.2);
        at.y += crate::crew::BODY_OFFSET;
        let mut blood = chem_sim::Bloodstream::default();
        let mut vitals = chem_sim::Vitals::default();
        let mut dose = Solution::unbounded();
        let _ = dose.add(data.reagents.id_of("space_drugs").unwrap(), Units::whole(8));
        blood.receive(&mut dose, Route::Injected, &mut vitals, &data);
        world.spawn((
            Replicated,
            crate::crew::CrewMember {
                name: format!("Raid test resident {}", i + 1),
                role: "Service".into(),
            },
            crate::crew::StationResident,
            crate::crew::CrewRoute::standing(),
            crate::crew::CrewAppearance {
                face_variant: i as u8,
                ..default()
            },
            crate::body::Body(vitals),
            crate::body::Bloodstream(blood),
            Transform::from_translation(at),
            Visibility::default(),
            crate::until_we_leave_the_lab(),
        ));
    }
    Some(Fixture {
        phase: 0,
        batches,
        hidden,
        rinsed,
        patrol,
        raid: None,
        warning_at: 0.0,
        first_search_at: None,
        counterplayed: false,
    })
}

fn drive(world: &mut World) {
    let authority = !matches!(
        world.resource::<crate::net::LaunchMode>(),
        crate::net::LaunchMode::Join(_)
    );
    let started = *world
        .resource_mut::<Scenario>()
        .started
        .get_or_insert_with(std::time::Instant::now);
    if started.elapsed().as_secs() > 240 {
        let details: Vec<_> = world
            .query::<(Entity, &RaidOfficer, &Transform, &CrewRoute)>()
            .iter(world)
            .map(|(entity, raid, at, route)| {
                format!(
                    "{entity:?} at {:?}, target {:?}, checked {:?}, elapsed {}, route {}",
                    at.translation,
                    raid.target,
                    raid.checked,
                    raid.elapsed,
                    route.routing_diagnostic()
                )
            })
            .collect();
        finish(
            world,
            format!("FAILED: raid scenario timed out\n{}", details.join("\n")),
            true,
        );
        return;
    }
    let fixture = world
        .query::<(Entity, &Fixture)>()
        .iter(world)
        .next()
        .map(|(entity, fixture)| (entity, fixture.clone()));
    let Some((entity, mut fixture)) = fixture else {
        if authority && started.elapsed().as_secs_f32() > 4.0 {
            world.resource_mut::<Shift>().accepting_orders = false;
            if !matches!(
                world.resource::<crate::net::LaunchMode>(),
                crate::net::LaunchMode::Singleplayer
            ) && world.query::<&crate::player::Chemist>().iter(world).count() < 2
            {
                return;
            }
            let patrol = world
                .query::<(Entity, &CurrentAction, &CrewMember)>()
                .iter(world)
                .find(|(_, action, member)| {
                    member.role == "Security"
                        && action.key.action == UtilityActionId::PerformJob
                        && action.key.target_key
                            == crate::utility_ai::stable_text_key("security.station_patrol")
                })
                .and_then(|(entity, action, _)| match action.target {
                    Some(ActionTarget::Point(at)) => Some((entity, at)),
                    _ => None,
                });
            if let Some((patrol, point)) = patrol {
                if let Some(fixture) = seed(world, patrol, point) {
                    world.spawn((Replicated, fixture, crate::until_we_leave_the_lab()));
                    world.resource_mut::<Scenario>().patrol_seen = true;
                    shot(world, "01-patrol-discovery", point);
                }
            }
        }
        return;
    };
    if authority && fixture.phase == 0 {
        let discoveries = world
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|entry| {
                entry.text.contains("Raid test resident") && entry.text.contains("looks drugged")
            })
            .count();
        if discoveries >= 3 && world.resource::<RaidSchedule>().clock.is_armed() {
            world.resource_mut::<Scenario>().notice_seen = true;
            for batch in fixture
                .batches
                .iter()
                .copied()
                .chain([fixture.hidden, fixture.rinsed])
            {
                world
                    .entity_mut(batch)
                    .remove::<crate::containers::Stored>()
                    .insert(Visibility::Inherited);
            }
            fixture.phase = 1;
            fixture.warning_at = world.resource::<Time>().elapsed_secs();
            world.entity_mut(entity).insert(fixture.clone());
        }
    }
    if authority && fixture.phase == 1 {
        if !fixture.counterplayed
            && world.resource::<Time>().elapsed_secs() - fixture.warning_at >= 3.0
        {
            let locker = world
                .query_filtered::<Entity, With<crate::security_case::CaseLocker>>()
                .iter(world)
                .next()
                .unwrap();
            world
                .entity_mut(fixture.hidden)
                .insert((crate::containers::Stored(locker), Visibility::Hidden));
            world
                .get_mut::<Container>(fixture.rinsed)
                .unwrap()
                .solution
                .clear();
            fixture.counterplayed = true;
            world.entity_mut(entity).insert(fixture.clone());
        }
        if let Some(raid) = world
            .query_filtered::<Entity, With<RaidOfficer>>()
            .iter(world)
            .next()
        {
            if fixture.raid.is_none() {
                fixture.raid = Some(raid);
                fixture.first_search_at = Some(world.resource::<Time>().elapsed_secs());
                world.entity_mut(entity).insert(fixture.clone());
            }
        }
        let complete = fixture.batches.iter().all(|batch| {
            world
                .get::<crate::security_case::CaseCustody>(*batch)
                .is_some()
        });
        if complete
            && fixture
                .raid
                .is_some_and(|raid| world.get::<RaidOfficer>(raid).is_none())
        {
            fixture.phase = 2;
            world.entity_mut(entity).insert(fixture.clone());
            world.resource_mut::<Scenario>().deadline =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        }
    }
    if fixture.phase >= 1 {
        if let Some(raid) = fixture
            .raid
            .and_then(|raid| world.get::<Transform>(raid))
            .map(|at| at.translation)
        {
            let count = fixture
                .batches
                .iter()
                .filter(|batch| {
                    world
                        .get::<crate::security_case::CaseCustody>(**batch)
                        .is_some()
                })
                .count();
            shot(world, &format!("02-search-{count}"), raid);
        }
    }
    if fixture.phase == 2 {
        let seized = fixture.batches.iter().all(|batch| {
            world
                .get::<crate::security_case::CaseCustody>(*batch)
                .is_some()
                && world
                    .get::<Container>(*batch)
                    .is_some_and(|container| container.solution.total_volume() == Units::whole(10))
        });
        let hidden = world
            .get::<crate::containers::Stored>(fixture.hidden)
            .is_some()
            && world
                .get::<crate::security_case::CaseCustody>(fixture.hidden)
                .is_none();
        let rinsed = world
            .get::<Container>(fixture.rinsed)
            .is_some_and(|c| c.solution.is_empty())
            && world
                .get::<crate::security_case::CaseCustody>(fixture.rinsed)
                .is_none();
        if !seized || !hidden || !rinsed {
            return;
        }
        let ready = if authority {
            world
                .resource::<Scenario>()
                .deadline
                .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        } else {
            true
        };
        if ready {
            let text = format!("Security raid completed\nAuthority: {authority}\nPatrol discovery and warning: {}\nThree batches seized with contents preserved: {seized}\nStock hidden during warning untouched: {hidden}\nRinsed stock untouched: {rinsed}\nWarning window: {:.2} simulation seconds\nClosed sign: {}\n",
                !authority || (world.resource::<Scenario>().patrol_seen && world.resource::<Scenario>().notice_seen),
                fixture.first_search_at.unwrap_or(fixture.warning_at) - fixture.warning_at,
                !world.resource::<Shift>().accepting_orders);
            finish(world, text, false);
        }
    }
}
