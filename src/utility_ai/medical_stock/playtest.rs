//! Opt-in ticker lookup, intake, staff navigation, treatment and LAN smoke test.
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
    bottle: Entity,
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
    pickup_requested: bool,
    inspect_sent: bool,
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
    world.resource::<LaunchMode>().role()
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

fn face(world: &mut World, player: Entity, eye: Vec3, focus: Vec3) {
    world.get_mut::<Transform>(player).unwrap().translation = eye;
    let direction = (focus - eye).normalize();
    let mut look = world.get_mut::<crate::player::Look>(player).unwrap();
    look.yaw = (-direction.x).atan2(-direction.z);
    look.pitch = direction.y.asin();
}

fn view_ticker(world: &mut World, local: Entity, elapsed: f32) {
    use crate::machines::{Machine, MachineKind};

    let Some(ticker) = world
        .query_filtered::<&GlobalTransform, With<crate::lab::tb::SupplyBoard>>()
        .iter(world)
        .next()
        .map(GlobalTransform::translation)
    else {
        return;
    };
    let mut benches: Vec<_> = world
        .query::<(&Machine, &Transform)>()
        .iter(world)
        .filter(|(machine, _)| machine.kind == MachineKind::ChemMaster5000)
        .map(|(_, at)| at.translation)
        .collect();
    benches.sort_by(|a, b| a.x.total_cmp(&b.x));
    if benches.len() != 2 {
        return;
    }
    let (bench, name, settle) = if elapsed < 5.0 {
        (benches[0], "ticker-left-chemmaster", 4.0)
    } else {
        (benches[1], "ticker-right-chemmaster", 7.0)
    };
    let eye = (bench + Vec3::Z * 2.2).with_y(crate::player::EYE_HEIGHT);
    face(world, local, eye, ticker.with_x(eye.x.lerp(ticker.x, 0.55)));
    if elapsed > settle {
        shot(world, name);
    }
}

fn check_stock_lookup(world: &mut World, local: Entity) {
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::input::ButtonState;
    use bevy::window::PrimaryWindow;
    use crate::local_input::{Context, LocalInputFrame};

    if matches!(world.get::<InteractionMode>(local), Some(InteractionMode::ReadingBook(_))) {
        let mut actions = world.query::<&crate::ui::PanelAction>();
        let db = world.resource::<ChemDb>();
        let kelotane = db.reagent("kelotane");
        let link = actions.iter(world).any(|action| match action {
            crate::ui::PanelAction::OpenStockRecipe(recipe, _) => db
                .reactions
                .get(*recipe)
                .product_ids()
                .any(|product| product == kelotane),
            _ => false,
        });
        let intake_directions = crate::ui::font_safe_text("Medical intake · Shared Storage · north wall");
        let directions = world.query::<&Text>().iter(world).any(|text| text.0 == intake_directions);
        if link && directions {
            shot(world, "ticker-stock-book");
        }
        return;
    }

    let Some((ticker, at)) = world
        .query_filtered::<(Entity, &GlobalTransform), With<crate::lab::tb::SupplyBoard>>()
        .iter(world)
        .next()
        .map(|(entity, transform)| (entity, transform.translation()))
    else {
        return;
    };
    let target = at - Vec3::X * 0.95;
    let eye = (target + Vec3::Z * 1.8).with_y(crate::player::EYE_HEIGHT);
    face(world, local, eye, target);
    let window = world.query_filtered::<Entity, With<PrimaryWindow>>().single(world).unwrap();
    if !world.get::<Window>(window).unwrap().focused {
        world.get_mut::<Window>(window).unwrap().focused = true;
        return;
    }
    if world.resource::<Run>().inspect_sent
        || world.resource::<LocalInputFrame>().context != Context::Roaming
        || !world.get::<crate::interaction::Focus>(local).is_some_and(|focus| focus.target == Some(ticker))
    {
        return;
    }
    world.write_message(KeyboardInput {
        key_code: world.resource::<crate::settings::Settings>().bindings.interact,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window,
    });
    world.resource_mut::<Run>().inspect_sent = true;
}

fn capture_botany_stock(world: &mut World) {
    if world.resource::<Run>().shots.contains("botany-stock-list") {
        return;
    }
    world.resource_mut::<crate::ui::BookView>().show_department_stock(
        Some(crate::orders::Department::Botany),
        Some(crate::orders::Remedy::Pesticide),
    );
    if world.query::<&Text>().iter(world).any(|text| text.0 == "Amanitin") {
        shot(world, "botany-stock-list");
    }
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
        .query::<(Entity, &crate::machines::IntakeDepartment)>()
        .iter(world)
        .find(|(_, intake)| intake.0 == crate::orders::Department::Medical)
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
    let bottle = world.spawn((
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
    )).id();
    world.entity_mut(worker).insert(ActiveHand(Hand::Right));
    Some(Checkpoint {
        worker,
        intake,
        bottle,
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
        let solo = role(world) == "solo";
        if solo {
            if elapsed < 8.0 {
                view_ticker(world, local, elapsed);
                return;
            }
            if elapsed < 12.0 {
                check_stock_lookup(world, local);
                return;
            }
            if elapsed < 14.0 && world.resource::<Run>().shots.contains("ticker-stock-book") {
                capture_botany_stock(world);
                return;
            }
            if !world.resource::<Run>().shots.contains("ticker-stock-book") {
                let sent = world.resource::<Run>().inspect_sent;
                let mode = world.get::<InteractionMode>(local);
                let focus = world.get::<crate::interaction::Focus>(local).and_then(|focus| focus.target);
                finish(world, format!("FAIL: ticker lookup did not show the Burns recipe. Inspect sent: {sent}. Mode: {mode:?}. Focus: {focus:?}.\n"));
                return;
            }
            world.entity_mut(local).insert(InteractionMode::Roaming);
            let interact = world.resource::<crate::settings::Settings>().bindings.interact;
            world.resource_mut::<ButtonInput<KeyCode>>().release(interact);
        }
        if authority && elapsed > 3.0 {
            if let Some(fixture) = seed(world) {
                world.spawn((Replicated, fixture, crate::until_we_leave_the_lab()));
                world.resource_mut::<Run>().phase_at = elapsed;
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
        face(world, local, stand.with_y(crate::player::EYE_HEIGHT), at);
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
                let turn = world
                    .get::<crate::machines::Machine>(fixture.intake)
                    .and_then(|machine| machine.operator_turn(fixture.worker));
                if let (Some(turn), Some(review)) = (
                    turn,
                    world
                        .get::<crate::utility_ai::DonationReview>(fixture.intake)
                        .filter(|review| review.can_donate() && !world.resource::<Run>().offered),
                ) {
                    let line = review.bottles.first().expect("one bottle at intake");
                    assert_eq!((line.take, line.keep), (Units::whole(25), DOSE));
                    let review = review.revision;
                    world.write_message(super::super::OfferAidRequested {
                        turn,
                        department: crate::orders::Department::Medical,
                        review,
                        cancel: false,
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
                if total == Units::whole(30) {
                    assert!(
                        world.resource::<Run>().visited,
                        "staff must reach the intake before storing medicine"
                    );
                    let mut overflow = world.query::<(&crate::analysis_reports::SampleId, &crate::containers::Stored, &Container)>();
                    assert!(overflow.iter(world).any(|(sample, stored, bottle)| {
                        sample.0 == 901 && stored.0 == fixture.intake && bottle.solution.total_volume() == super::DOSE
                    }), "the original bottle holds the 5u that did not fit");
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
            if local == fixture.worker && age > 1.0 && !world.resource::<Run>().pickup_requested {
                shot(world, "3-stored");
                let visit = world
                    .get::<crate::machines::Machine>(fixture.intake)
                    .and_then(|machine| machine.access.visit(fixture.worker));
                if let Some(visit) = visit.filter(|_| {
                    world
                        .get::<crate::containers::Stored>(fixture.bottle)
                        .is_some_and(|stored| stored.0 == fixture.intake)
                }) {
                    world.write_message(crate::machines::TakeRequested {
                        visit,
                        machine: fixture.intake,
                        item: fixture.bottle,
                    });
                    world.resource_mut::<Run>().pickup_requested = true;
                }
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
                let reclaimed = world.query::<(&crate::analysis_reports::SampleId, &InventorySlot, &Container)>()
                    .iter(world)
                    .any(|(sample, slot, bottle)| sample.0 == 901 && slot.owner == fixture.worker && bottle.solution.total_volume() == DOSE);
                if healed && resolved && reclaimed {
                    assert_eq!(
                        remaining,
                        Units::whole(25),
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
                assert_eq!(status.stock[0].remaining, Units::whole(25));
                assert_eq!(status.stock[0].doses, 5);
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
                        "PASS\nRole: {}\n30u offered at a shelf with 25u room.\nStaff collected 25u, and the worker reclaimed 5u in the original bottle.\nMild burn recovered using one dose; 30u became 25u.\nFive class readings replicated with five burn doses.\n",
                        role
                    ),
                );
            }
        }
        _ => unreachable!(),
    }
}
