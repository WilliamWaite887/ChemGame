//! Rendered Analyzer smoke test for a disposable solo or direct co-op session.

use super::*;
use crate::containers::{ContainerKind, HeldBy, InventorySlot};
use crate::interaction::{InteractRequested, InteractionMode};
use crate::machines::{
    self, AnalyzeRequested, EjectRequested, LoadRequested, MachineSlot, PurifyRequested,
};
use crate::net::LaunchMode;
use crate::player::{Chemist, LocalPlayer, Look, EYE_HEIGHT};
use bevy::render::view::screenshot::{save_to_disk, Screenshot};
use chem_sim::Units;
use std::time::Instant;

#[derive(Component, Clone, Serialize, Deserialize, MapEntities)]
struct Fixture {
    #[entities]
    worker: Entity,
    #[entities]
    machine: Entity,
    #[entities]
    item: Entity,
    stage: u8,
}

#[derive(Resource)]
struct Run {
    started: Instant,
    entered: Instant,
    stage: u8,
    sent: bool,
}

pub(super) fn install(app: &mut App) {
    app.replicate::<Fixture>().add_systems(
        Update,
        drive
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<crate::lab::MapReady>),
    );
}

fn seed(world: &mut World, solo: bool) {
    let Some(worker) =
        world
            .query::<(Entity, &Chemist)>()
            .iter(world)
            .find_map(|(entity, chemist)| {
                ((chemist.client == ClientId::Server) == solo).then_some(entity)
            })
    else {
        return;
    };
    let Some((machine, origin, front)) = world
        .query::<(Entity, &Machine, &Transform, &machines::Facing)>()
        .iter(world)
        .find_map(|(entity, machine, at, front)| {
            (machine.kind == MachineKind::Analyzer).then_some((entity, at.translation, front.0))
        })
    else {
        return;
    };
    world.get_mut::<Transform>(worker).unwrap().translation =
        (origin + front * 1.7).with_y(EYE_HEIGHT);
    let mut vessel = Container::new(ContainerKind::LargeBeaker);
    let db = world.resource::<ChemDb>();
    let _ = vessel
        .solution
        .add_profiled(db.reagent("kelotane"), Units::whole(20), 0.8, 7.0);
    let _ = vessel.solution.add(db.reagent("water"), Units::whole(20));
    let item = world
        .spawn((
            vessel,
            SampleId(42),
            InventorySlot {
                owner: worker,
                slot: CarrySlot::Pack(3),
            },
            Transform::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id();
    world.spawn((
        Fixture {
            worker,
            machine,
            item,
            stage: 0,
        },
        Replicated,
        crate::until_we_leave_the_lab(),
    ));
}

fn drive(world: &mut World) {
    let Some(local) = world
        .query_filtered::<Entity, With<LocalPlayer>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let mode = *world.resource::<LaunchMode>();
    let authority = !matches!(mode, LaunchMode::Join(_));
    let now = Instant::now();
    if !world.contains_resource::<Run>() {
        world.insert_resource(Run {
            started: now,
            entered: now,
            stage: u8::MAX,
            sent: false,
        });
    }
    let found = world
        .query::<(Entity, &Fixture)>()
        .iter(world)
        .next()
        .map(|(entity, f)| (entity, f.clone()));
    if world.resource::<Run>().started.elapsed().as_secs() > 45 {
        let stage = found.as_ref().map(|(_, fixture)| fixture.stage);
        eprintln!("Analyzer playtest timed out at {stage:?}");
        world.write_message(AppExit::error());
        return;
    }
    let Some((entity, f)) = found else {
        if authority && world.resource::<Run>().started.elapsed().as_secs_f32() > 1.0 {
            seed(world, matches!(mode, LaunchMode::Singleplayer));
        }
        return;
    };
    if world.resource::<Run>().stage != f.stage {
        let mut run = world.resource_mut::<Run>();
        run.stage = f.stage;
        run.entered = now;
        run.sent = false;
        info!("Analyzer playtest stage {}", f.stage);
    }
    let age = world.resource::<Run>().entered.elapsed().as_secs_f32();
    if f.stage == 8 && age > 1.0 {
        let report = world
            .get::<ClippedReport>(f.item)
            .expect("each peer receives the clipped report");
        assert_eq!(report.0.chemicals[0].amount_raw, 1350);
        println!("Analyzer playtest complete: 13.5u at 95% purity, 26.5u discarded, re-scanned and clipped the report.");
        world.write_message(AppExit::Success);
        return;
    }
    if !authority && local != f.worker {
        return;
    }
    if local == f.worker && age > 0.65 && !world.resource::<Run>().sent && send(world, &f) {
        world.resource_mut::<Run>().sent = true;
    }
    if authority && f.stage < 8 && advanced(world, &f) {
        world.get_mut::<Fixture>(entity).unwrap().stage += 1;
    }
}

fn send(world: &mut World, f: &Fixture) -> bool {
    let machine = f.machine;
    let visit = world
        .get::<machines::Machine>(machine)
        .and_then(|machine| machine.access.visit(f.worker));
    let turn = world
        .get::<machines::Machine>(machine)
        .and_then(|machine| machine.operator_turn(f.worker));
    if (1..=6).contains(&f.stage) && (visit.is_none() || turn.is_none()) {
        return false;
    }
    let visit = visit.unwrap_or_default();
    let turn = turn.unwrap_or_default();
    match f.stage {
        0 => {
            let Some((origin, eye)) = world
                .get::<Transform>(machine)
                .zip(world.get::<Transform>(f.worker))
            else {
                return false;
            };
            let view = Transform::from_translation(eye.translation)
                .looking_at(origin.translation + Vec3::Y * 0.36, Vec3::Y);
            let (yaw, pitch, _) = view.rotation.to_euler(EulerRot::YXZ);
            world.entity_mut(f.worker).insert(Look { yaw, pitch });
            world.write_message(InteractRequested { target: machine });
        }
        1 => {
            if world.get::<InteractionMode>(f.worker)
                != Some(&InteractionMode::UsingMachine(machine))
            {
                return false;
            }
            world.write_message(LoadRequested {
                visit,
                machine,
                item: f.item,
                slot: MachineSlot::A,
                from: CarrySlot::Pack(3),
            });
        }
        2 | 4 => {
            world.write_message(AnalyzeRequested { turn, machine });
        }
        3 => {
            let Some(sample) = world.get::<Container>(f.item) else {
                return false;
            };
            let db = world.resource::<ChemDb>();
            let Ok(pass) = machines::hplc::pass(db, &sample.solution, db.reagent("kelotane"))
            else {
                return false;
            };
            let message = PurifyRequested {
                turn,
                machine,
                item: f.item,
                forecast: pass.report,
            };
            shot(world, "mixed");
            world.write_message(message.clone());
            world.write_message(message);
        }
        5 => {
            let Some(report_id) = world
                .get::<AnalyzerSnapshot>(machine)
                .filter(|scan| scan.report.chemicals.len() == 1)
                .map(|scan| scan.report.id)
            else {
                return false;
            };
            shot(world, "refined");
            world.write_message(PrintReportRequested {
                turn,
                machine,
                report_id,
            });
        }
        6 => {
            world.write_message(EjectRequested {
                visit,
                machine,
                item: f.item,
                slot: MachineSlot::A,
            });
        }
        7 => {
            world.write_message(machines::CombineHandsRequested);
        }
        _ => return false,
    }
    true
}

fn advanced(world: &mut World, f: &Fixture) -> bool {
    let scan = world.get::<AnalyzerSnapshot>(f.machine);
    match f.stage {
        0 => world
            .get::<Machine>(f.machine)
            .is_some_and(|machine| machine.in_use_by == Some(f.worker)),
        1 => world
            .get::<InSlot>(f.item)
            .is_some_and(|slot| slot.0 == f.machine),
        2 => scan.is_some_and(|scan| scan.item == f.item && scan.report.chemicals.len() == 2),
        3 => world.get::<HplcReport>(f.machine).is_some_and(|pass| {
            assert_eq!(pass.product_amount, Units::from_raw(1350));
            assert_eq!(pass.waste_amount, Units::from_raw(2650));
            assert!((pass.product_purity - 0.95).abs() < 0.001);
            assert_eq!(
                world
                    .get::<Container>(f.item)
                    .unwrap()
                    .solution
                    .total_volume(),
                pass.product_amount
            );
            true
        }),
        4 => scan.is_some_and(|scan| scan.report.sample == 42 && scan.report.chemicals.len() == 1),
        5 => world
            .query::<(&AnalysisReport, &InventorySlot)>()
            .iter(world)
            .any(|(report, slot)| report.sample == 42 && slot.owner == f.worker),
        6 => world
            .get::<HeldBy>(f.item)
            .is_some_and(|holder| holder.0 == f.worker),
        7 => world.get::<ClippedReport>(f.item).is_some_and(|report| {
            let text = report.0.read(Some(world.resource::<ChemDb>()));
            assert!(text.contains("95.0% purity") && text.contains("Overdose above 15u"));
            true
        }),
        _ => false,
    }
}

fn shot(world: &mut World, name: &str) {
    let directory = crate::saves::data_root();
    world
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(directory.join(format!("analyzer-{name}.png"))));
}
