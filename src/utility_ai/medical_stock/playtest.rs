//! Opt-in full-game intake, staff navigation, treatment and LAN replication
//! acceptance. Only installed by --medical-playtest; uses isolated appdata.
use super::*;
use crate::{
    containers::{ActiveHand, CarrySlot, Container, ContainerKind, Hand, InventorySlot},
    interaction::{InteractRequested, InteractionMode},
    net::LaunchMode,
    player::{Chemist, LocalPlayer},
};
use bevy::ecs::entity::MapEntities;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Serialize, Deserialize, MapEntities)]
struct Checkpoint {
    #[entities]
    worker: Entity,
    #[entities]
    intake: Entity,
    #[entities]
    patient: Entity,
    phase: u8,
}

#[derive(Resource, Default)]
struct Run {
    started: Option<std::time::Instant>,
    phase: u8,
    phase_at: f32,
    opened: bool,
    offered: bool,
    visited: bool,
    shots: std::collections::HashSet<&'static str>,
}

pub(super) fn install(app: &mut App) {
    app.replicate::<Checkpoint>()
        .init_resource::<Run>()
        .add_systems(
            Update,
            drive
                .run_if(in_state(crate::AppState::Playing))
                .run_if(resource_exists::<crate::lab::MapReady>),
        );
}

fn role(world: &World) -> &'static str {
    match world.resource::<LaunchMode>() {
        LaunchMode::Singleplayer => "solo",
        LaunchMode::Join(_) => "client",
        _ => "host",
    }
}

fn output(world: &World) -> std::path::PathBuf {
    std::path::PathBuf::from("target/medical-playtest").join(role(world))
}

fn shot(world: &mut World, name: &'static str) {
    if !world.resource_mut::<Run>().shots.insert(name) {
        return;
    }
    let path = output(world).join(format!("{name}.png"));
    world
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(path));
}

fn finish(world: &mut World, message: String) {
    let _ = std::fs::write(output(world).join("result.txt"), &message);
    info!("Medical playtest: {message}");
    world.write_message(AppExit::Success);
}

fn seed(world: &mut World) -> Option<Checkpoint> {
    let solo = role(world) == "solo";
    let worker = world
        .query::<(Entity, &Chemist)>()
        .iter(world)
        .find(|(_, chemist)| {
            if solo {
                chemist.client == ClientId::Server
            } else {
                matches!(chemist.client, ClientId::Client(_))
            }
        })
        .map(|(entity, _)| entity)?;
    let intake = world
        .query::<(Entity, &crate::machines::Machine)>()
        .iter(world)
        .find(|(_, machine)| machine.kind == crate::machines::MachineKind::MedicalSupplyIntake)
        .map(|(entity, _)| entity)?;
    let patient = world
        .query::<(Entity, &CrewMember, &super::super::UtilityAgent)>()
        .iter(world)
        .find(|(_, member, _)| member.name == "Miner Sato")
        .map(|(entity, ..)| entity)?;
    let stocked = super::super::medical::shelf_readiness(
        world.resource::<AidIntakes>(),
        world.resource::<ChemDb>(),
    );
    assert_eq!(stocked.len(), 5);
    assert!(
        stocked
            .iter()
            .all(|reading| reading.remaining == super::DOSE),
        "fresh career starter stock"
    );
    let old: Vec<_> = world
        .query::<(Entity, &InventorySlot)>()
        .iter(world)
        .filter(|(_, slot)| slot.owner == worker && slot.slot == CarrySlot::Hand(Hand::Right))
        .map(|(entity, _)| entity)
        .collect();
    for entity in old {
        world.despawn(entity);
    }
    let mut contents = Solution::unbounded();
    let _ = contents.add(world.resource::<ChemDb>().reagent("kelotane"), RESTOCK);
    let report = crate::analysis_reports::AnalysisReport::measure(
        &contents,
        world.resource::<ChemDb>(),
        901,
        0.0,
        None,
    );
    let at = world.get::<Transform>(worker)?.translation;
    world.spawn((
        Replicated,
        Container {
            kind: ContainerKind::Bottle,
            solution: contents,
        },
        Transform::from_translation(at),
        // Already loaded into the donation box, so the worker's interact
        // opens its panel rather than loading.
        crate::containers::Stored(intake),
        crate::labels::Label("Kelotane".into()),
        crate::analysis_reports::SampleId(901),
        crate::analysis_reports::ClippedReport(report),
        crate::until_we_leave_the_lab(),
    ));
    world.entity_mut(worker).insert(ActiveHand(Hand::Right));
    Some(Checkpoint {
        worker,
        intake,
        patient,
        phase: 0,
    })
}

fn drive(world: &mut World) {
    let Some(local) = world
        .query_filtered::<Entity, With<LocalPlayer>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let started = *world
        .resource_mut::<Run>()
        .started
        .get_or_insert_with(std::time::Instant::now);
    let elapsed = started.elapsed().as_secs_f32();
    let root = output(world);
    let _ = std::fs::create_dir_all(root);
    let authority = role(world) != "client";
    if elapsed > 160.0 {
        let phase = world.resource::<Run>().phase;
        finish(world, format!("FAIL: stalled at phase {phase}\n"));
        return;
    }
    let found = world
        .query::<(Entity, &Checkpoint)>()
        .iter(world)
        .next()
        .map(|(entity, fixture)| (entity, fixture.clone()));
    let Some((entity, mut fixture)) = found else {
        if authority && elapsed > 3.0 {
            if let Some(fixture) = seed(world) {
                world.spawn((Replicated, fixture, crate::until_we_leave_the_lab()));
            }
        }
        return;
    };
    if world.resource::<Run>().phase != fixture.phase {
        let mut run = world.resource_mut::<Run>();
        run.phase = fixture.phase;
        run.phase_at = elapsed;
    }
    let age = elapsed - world.resource::<Run>().phase_at;
    let at = world.get::<Transform>(fixture.intake).unwrap().translation;
    // Position fixture players beside the wall mailbox. Crew still navigate
    // the authored station under the production utility and collision systems.
    if fixture.phase < 3 {
        let stand = at + Vec3::new(0.0, 0.0, 1.5);
        if authority {
            for mut transform in world
                .query_filtered::<&mut Transform, With<Chemist>>()
                .iter_mut(world)
            {
                transform.translation = stand.with_y(crate::player::EYE_HEIGHT);
            }
        }
        world.get_mut::<Transform>(local).unwrap().translation =
            stand.with_y(crate::player::EYE_HEIGHT);
    }
    match fixture.phase {
        0 => {
            if local == fixture.worker && !world.resource::<Run>().opened && age > 0.5 {
                shot(world, "0-intake-mailbox");
            }
            if local == fixture.worker && !world.resource::<Run>().opened && age > 1.25 {
                world.write_message(InteractRequested {
                    target: fixture.intake,
                });
                world.resource_mut::<Run>().opened = true;
            }
            let open = matches!(world.get::<InteractionMode>(local), Some(InteractionMode::UsingMachine(machine)) if *machine == fixture.intake);
            if local == fixture.worker && open && age > 2.0 {
                shot(world, "1-intake-action");
                if !world.resource::<Run>().offered {
                    world.write_message(super::super::OfferAidRequested {
                        department: crate::orders::Department::Medical,
                    });
                    world.resource_mut::<Run>().offered = true;
                }
            }
            if authority
                && world
                    .resource::<AidIntakes>()
                    .in_intake(JobDomain::Medical)
                    .is_some()
            {
                fixture.phase = 1;
                world.entity_mut(entity).insert(fixture);
            }
        }
        1 => {
            // This records a real staff body reaching the authored intake.
            let target = world
                .resource::<super::super::UtilitySpots>()
                .get("medical.aid_intake")
                .unwrap()
                .at;
            let visited = world.query::<(&CrewMember, &Transform)>().iter(world).any(
                |(member, transform)| {
                    member.role == "Medical"
                        && crate::nav::flat_distance(transform.translation, target) < 1.5
                },
            );
            world.resource_mut::<Run>().visited |= visited;
            if local == fixture.worker && age > 0.2 {
                shot(world, "2-assessment");
            }
            if authority {
                let total = super::super::medical::shelf_readiness(
                    world.resource::<AidIntakes>(),
                    world.resource::<ChemDb>(),
                )[0]
                .remaining;
                if total == Units::whole(40) {
                    assert!(
                        world.resource::<Run>().visited,
                        "staff must reach the intake before storing medicine"
                    );
                    let at = target + Vec3::new(0.0, crate::crew::BODY_OFFSET, 3.0);
                    world
                        .get_mut::<Transform>(fixture.patient)
                        .unwrap()
                        .translation = at;
                    world
                        .get_mut::<crate::body::Body>(fixture.patient)
                        .unwrap()
                        .0
                        .damage
                        .burn = Units::whole(18);
                    let now = world.resource::<Time>().elapsed_secs();
                    world
                        .resource_mut::<super::super::IncidentLedger>()
                        .create(
                            super::super::IncidentKind::Burn,
                            JobDomain::Cargo,
                            fixture.patient,
                            None,
                            at,
                            super::super::Normalized::new(0.35).unwrap(),
                            now,
                        )
                        .unwrap();
                    fixture.phase = 2;
                    world.entity_mut(entity).insert(fixture);
                }
            }
        }
        2 => {
            if local == fixture.worker && age > 1.0 {
                shot(world, "3-stored");
            }
            if authority {
                let remaining = super::super::medical::shelf_readiness(
                    world.resource::<AidIntakes>(),
                    world.resource::<ChemDb>(),
                )[0]
                .remaining;
                let healed = world
                    .get::<crate::body::Body>(fixture.patient)
                    .unwrap()
                    .0
                    .damage
                    .burn
                    == Units::ZERO;
                let resolved = world.resource::<MedicalCaseLedger>().iter().any(|case| {
                    case.patient == fixture.patient && case.status == MedicalCaseStatus::Resolved
                });
                if healed && resolved {
                    assert_eq!(
                        remaining,
                        Units::whole(35),
                        "the mild burn must consume exactly one actual 5u dose"
                    );
                    fixture.phase = 3;
                    world.entity_mut(entity).insert(fixture);
                }
            }
        }
        3 => {
            crate::ui::show_medical_playtest_status(world, local);
            if age > 2.0 {
                let status = world
                    .query::<&super::super::PublicAidStatus>()
                    .iter(world)
                    .find(|status| status.department == crate::orders::Department::Medical)
                    .unwrap();
                assert_eq!(status.stock.len(), 5);
                assert_eq!(status.stock[0].remaining, Units::whole(35));
                assert_eq!(status.stock[0].doses, 7);
                let operating_meter = world
                    .query::<&Text>()
                    .iter(world)
                    .any(|text| text.0 == "Operating supplies");
                assert!(
                    !operating_meter,
                    "the real Medical screen contains only medicine classes"
                );
                shot(world, "4-five-classes-after-recovery");
            }
            if age > if role(world) == "host" { 12.0 } else { 5.0 } {
                let role = role(world);
                finish(
                    world,
                    format!(
                        "PASS\nRole: {}\n30u labelled bottle donated through the real intake action message.\nStaff assessed and stored the actual batch.\nMild burn recovered through medicine; 40u became 35u.\nFive public class cards replicated with 7 complete burn doses and no operating meter.\n",
                        role
                    ),
                );
            }
        }
        _ => unreachable!(),
    }
}
