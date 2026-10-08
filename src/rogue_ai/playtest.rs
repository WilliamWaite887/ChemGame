//! Opt-in solo/LAN rendered acceptance; fixtures shorten setup, actions use
//! production authority handlers and mapped messages. Never installed normally.
use super::*;
use crate::{
    body::Body,
    containers::{CarrySlot, Container, ContainerKind, Hand, InventorySlot},
    interaction::InteractionMode,
    net::LaunchMode,
    player::{Chemist, LocalPlayer},
    AppState,
};
use bevy::{
    ecs::entity::MapEntities,
    render::view::screenshot::{save_to_disk, Screenshot},
};
use std::collections::HashSet;

#[derive(Component, Clone, Serialize, Deserialize, MapEntities)]
struct Fixture {
    step: u8,
    #[entities]
    target: Entity,
    #[entities]
    operator: Entity,
}

#[derive(Resource, Default)]
struct Scenario {
    started: Option<std::time::Instant>,
    phase: Option<u8>,
    phase_at: f32,
    sent: HashSet<(u8, u8)>,
    shots: HashSet<String>,
    key: Option<KeyCode>,
    paused_hold: Option<f32>,
}

pub(super) fn install(app: &mut App) {
    app.replicate::<Fixture>()
        .init_resource::<Scenario>()
        .add_systems(
            PreUpdate,
            input.in_set(crate::local_input::InputSet::TestInjection),
        )
        .add_systems(
            PostUpdate,
            drive
                .run_if(in_state(AppState::Playing))
                .run_if(resource_exists::<MapReady>),
        );
}

fn input(
    mut scenario: ResMut<Scenario>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<bevy::input::mouse::AccumulatedMouseMotion>,
) {
    keys.reset_all();
    mouse.reset_all();
    motion.delta = Vec2::ZERO;
    if let Some(key) = scenario.key.take() {
        keys.press(key);
    }
}

fn output(world: &World) -> std::path::PathBuf {
    let role = match world.resource::<LaunchMode>() {
        LaunchMode::Singleplayer => "solo",
        LaunchMode::Join(_) => "client",
        _ => "host",
    };
    std::path::PathBuf::from("target/joyeuse-playtest").join(role)
}

fn shot(world: &mut World, name: &str) {
    if !world.resource_mut::<Scenario>().shots.insert(name.into()) {
        return;
    }
    let path = output(world);
    std::fs::create_dir_all(&path).unwrap();
    world
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(path.join(format!("{name}.png"))));
}

fn once(world: &mut World, step: u8, action: u8) -> bool {
    world.resource_mut::<Scenario>().sent.insert((step, action))
}

fn act(world: &mut World, fixture: &Fixture, choice: AiConsoleChoice) -> bool {
    let Some(view) = world.resource::<console_ui::View>().0.clone() else {
        return false;
    };
    if view.target != fixture.target {
        return false;
    }
    world.write_message(AiConsoleAction {
        target: fixture.target,
        session: view.session,
        choice,
    });
    true
}

fn advance_step(world: &mut World, entity: Entity, fixture: &mut Fixture, step: u8) {
    fixture.step = step;
    world.entity_mut(entity).insert(fixture.clone());
}

fn seed_progress(world: &mut World, phase: AiPhase, choice: bool) {
    let mut campaign = Campaign::new(AntagId::Ai, crate::arc::Mode::Chemist, 1);
    let arc = campaign
        .active_by_antag_mut(AntagId::Ai)
        .expect("seeded AI arc");
    arc.lifecycle = crate::arc::ArcLifecycle::Module;
    let id = arc.id;
    let sync = world.resource::<Script>().sync_seconds;
    world.insert_resource(campaign);
    world.insert_resource(AiProgress {
        campaign: Some(id),
        phase,
        drift_total: 300.0,
        drift_left: 300.0,
        sync_left: sync,
        access: Access::Authorized,
        purge: if choice {
            Purge {
                stage: 3,
                counter: Countermeasure::Choice,
                ..default()
            }
        } else {
            Purge::default()
        },
        ..default()
    });
}

fn equip(world: &mut World, player: Entity, contents: &[(&str, i32)]) {
    let occupied: Vec<_> = world
        .query::<(Entity, &InventorySlot)>()
        .iter(world)
        .filter(|(_, s)| s.owner == player && s.slot == CarrySlot::Hand(Hand::Right))
        .map(|(e, _)| e)
        .collect();
    for entity in occupied {
        world.entity_mut(entity).remove::<InventorySlot>();
    }
    let mut container = Container::new(ContainerKind::Beaker);
    let db = world.resource::<crate::chem_data::ChemDb>();
    for (key, units) in contents {
        assert_eq!(
            container
                .solution
                .add(db.reagent(key), chem_sim::Units::whole(*units)),
            chem_sim::Units::ZERO
        );
    }
    world.spawn((
        Replicated,
        container,
        InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Right),
        },
        Transform::default(),
        Visibility::default(),
        crate::until_we_leave_the_lab(),
    ));
}

fn pour(world: &mut World, target: Entity) {
    world.write_message(crate::body::ApplyHeldRequested {
        aim: None,
        spray_payload: None,
        hand: Hand::Right,
        target: Some(target),
        point: None,
    });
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
        .resource_mut::<Scenario>()
        .started
        .get_or_insert_with(std::time::Instant::now);
    let elapsed = started.elapsed().as_secs_f32();
    if elapsed > 3.0 {
        assert_eq!(
            *world.resource::<State<crate::menu::MenuScreen>>().get(),
            crate::menu::MenuScreen::Hidden,
            "A connected player must not retain the Joining menu or its controls"
        );
    }
    let authority = !matches!(world.resource::<LaunchMode>(), LaunchMode::Join(_));
    if elapsed > 180.0 {
        let path = output(world);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("result.txt"),
            format!(
                "FAIL: Joyeuse scenario timed out at {:?}\n",
                world.resource::<Scenario>().phase
            ),
        )
        .unwrap();
        world.write_message(AppExit::Success);
        return;
    }
    let found = world
        .query::<(Entity, &Fixture)>()
        .iter(world)
        .next()
        .map(|(e, f)| (e, f.clone()));
    let Some((entity, mut fixture)) = found else {
        if authority && elapsed > 4.0 {
            let solo = matches!(world.resource::<LaunchMode>(), LaunchMode::Singleplayer);
            let players: Vec<_> = world
                .query::<(Entity, &Chemist)>()
                .iter(world)
                .map(|(e, c)| (e, c.client))
                .collect();
            if !solo && players.len() < 2 {
                return;
            }
            let operator = players
                .iter()
                .find(|(_, client)| {
                    if solo {
                        *client == ClientId::Server
                    } else {
                        *client != ClientId::Server
                    }
                })
                .unwrap()
                .0;
            let Some(target) = world
                .query::<(Entity, &AiDevice)>()
                .iter(world)
                .find(|(_, d)| d.role == DeviceRole::Core)
                .map(|(e, _)| e)
            else {
                return;
            };
            world.insert_resource(AiProgress::default());
            world.resource_mut::<AiStation>().memory.upkeep_filled = 3;
            world.spawn((
                Replicated,
                Fixture {
                    step: 0,
                    target,
                    operator,
                },
                crate::until_we_leave_the_lab(),
            ));
        }
        return;
    };
    if world.resource::<Scenario>().phase != Some(fixture.step) {
        let mut scenario = world.resource_mut::<Scenario>();
        scenario.phase = Some(fixture.step);
        scenario.phase_at = elapsed;
    }
    let age = elapsed - world.resource::<Scenario>().phase_at;
    if authority {
        let core = world.get::<Transform>(fixture.target).unwrap().translation;
        let players: Vec<_> = world
            .query_filtered::<Entity, With<Chemist>>()
            .iter(world)
            .collect();
        for player in players {
            world.get_mut::<Transform>(player).unwrap().translation = core + Vec3::Z * 1.6;
            world.entity_mut(player).insert(Body::default());
        }
    }
    let operator = local == fixture.operator;
    let view = world.resource::<console_ui::View>().0.clone();
    match fixture.step {
        0 => {
            if once(world, 0, 0) {
                world.write_message(crate::interaction::InteractRequested {
                    target: fixture.target,
                });
            }
            if age > 1.0 && view.is_some() && once(world, 0, 1) {
                act(world, &fixture, AiConsoleChoice::Role);
            }
            if age > 3.0 {
                shot(world, "01-role");
            }
            if authority && age > 5.0 {
                seed_progress(world, AiPhase::Drift, false);
                advance_step(world, entity, &mut fixture, 11);
            }
        }
        11..=13 => {
            let step = fixture.step;
            if age > 1.0 && view.is_some() && once(world, step, 0) {
                act(world, &fixture, AiConsoleChoice::Role);
            }
            if age > 3.0 {
                shot(
                    world,
                    match step {
                        11 => "01b-early-drift",
                        12 => "01c-middle-drift",
                        _ => "01d-late-drift",
                    },
                );
            }
            if authority && age > 5.0 {
                if step == 13 {
                    seed_progress(world, AiPhase::Rogue, false);
                    advance_step(world, entity, &mut fixture, 1);
                } else {
                    world.resource_mut::<AiProgress>().drift_left =
                        if step == 11 { 150.0 } else { 60.0 };
                    advance_step(world, entity, &mut fixture, step + 1);
                }
            }
        }
        1 => {
            if age > 1.0
                && view.as_ref().is_some_and(|v| {
                    v.actions
                        .iter()
                        .any(|(a, _)| *a == AiConsoleChoice::Transfer)
                })
                && once(world, 1, 0)
            {
                act(world, &fixture, AiConsoleChoice::Transfer);
            }
            if age > 3.0 {
                shot(world, "02-transfer");
            }
            if authority && age > 5.0 {
                advance_step(world, entity, &mut fixture, 2);
            }
        }
        2 => {
            if operator && once(world, 2, 0) {
                act(world, &fixture, AiConsoleChoice::BeginPurge);
            }
            if age > 2.0 {
                shot(world, "03-running-stage");
            }
            if age > 3.0 && once(world, 2, 1) {
                world.resource_mut::<Scenario>().key = Some(KeyCode::Escape);
            }
            if authority && age > 4.0 && once(world, 2, 2) {
                let purge = &world.resource::<AiProgress>().purge;
                assert!(purge.holder.is_none(), "Esc must release the operator");
                assert!(purge.hold > 0.0);
                world.resource_mut::<Scenario>().paused_hold = Some(purge.hold);
            }
            if authority && age > 5.0 {
                assert_eq!(
                    world.resource::<AiProgress>().purge.hold,
                    world.resource::<Scenario>().paused_hold.unwrap()
                );
                if !matches!(world.resource::<LaunchMode>(), LaunchMode::Singleplayer) {
                    // The guest started the purge; the host explicitly takes
                    // the unoccupied role after both have logged out.
                    fixture.operator = world
                        .query::<(Entity, &Chemist)>()
                        .iter(world)
                        .find(|(_, chemist)| chemist.client == ClientId::Server)
                        .unwrap()
                        .0;
                }
                advance_step(world, entity, &mut fixture, 3);
            }
        }
        3 => {
            if once(world, 3, 0) {
                world.write_message(crate::interaction::InteractRequested {
                    target: fixture.target,
                });
            }
            if age > 0.5 && view.as_ref().is_some_and(|v| v.text.contains("PAUSED")) {
                shot(world, "03b-paused-stage");
            }
            if operator && age > 1.0 && view.is_some() && once(world, 3, 1) {
                act(world, &fixture, AiConsoleChoice::HoldPurge);
            }
            if view
                .as_ref()
                .is_some_and(|v| v.text.contains("THERMAL LIMIT"))
            {
                shot(world, "04-thermal");
            }
            if authority
                && matches!(
                    world.resource::<AiProgress>().purge.counter,
                    Countermeasure::Thermal { .. }
                )
                && age > 12.0
            {
                equip(world, fixture.operator, &[("cryostylane", 20)]);
                advance_step(world, entity, &mut fixture, 4);
            }
        }
        4 => {
            if operator && age > 1.0 && once(world, 4, 0) {
                pour(world, fixture.target);
            }
            if operator && age > 2.0 && once(world, 4, 1) {
                pour(world, fixture.target);
            }
            if authority
                && age > 3.0
                && world.resource::<AiProgress>().purge.counter == Countermeasure::None
            {
                advance_step(world, entity, &mut fixture, 5);
            }
        }
        5 => {
            if operator && once(world, 5, 0) {
                act(world, &fixture, AiConsoleChoice::HoldPurge);
            }
            if view
                .as_ref()
                .is_some_and(|v| v.text.contains("COUPLING ENERGIZED"))
            {
                shot(world, "05-shield");
            }
            if authority
                && age > 12.0
                && world.resource::<AiProgress>().purge.counter == Countermeasure::Shield
            {
                equip(
                    world,
                    fixture.operator,
                    &[("uranium", 10), ("aluminium", 10)],
                );
                advance_step(world, entity, &mut fixture, 6);
            }
        }
        6 => {
            if operator && age > 1.0 && once(world, 6, 0) {
                pour(world, fixture.target);
            }
            if authority
                && age > 3.0
                && world.resource::<AiProgress>().purge.counter == Countermeasure::None
            {
                assert!(world.resource::<AiProgress>().pulses > 0);
                advance_step(world, entity, &mut fixture, 7);
            }
        }
        7 => {
            if operator && once(world, 7, 0) {
                act(world, &fixture, AiConsoleChoice::HoldPurge);
            }
            if view.as_ref().is_some_and(|v| {
                v.actions
                    .iter()
                    .any(|(a, _)| *a == AiConsoleChoice::Restore)
            }) {
                shot(world, "06-choice");
            }
            if authority
                && age > 12.0
                && world.resource::<AiProgress>().purge.counter == Countermeasure::Choice
            {
                advance_step(world, entity, &mut fixture, 8);
            }
        }
        8 => {
            if operator && age > 1.0 && once(world, 8, 0) {
                act(world, &fixture, AiConsoleChoice::Restore);
            }
            if age > 3.0 {
                shot(world, "07-restored");
            }
            if authority && age > 5.0 {
                assert_eq!(world.resource::<AiStation>().memory.restorations, 1);
                assert_eq!(world.resource::<AiStation>().memory.upkeep_filled, 3);
                seed_progress(world, AiPhase::Purge, true);
                advance_step(world, entity, &mut fixture, 9);
            }
        }
        9 => {
            if operator && age > 1.0 && once(world, 9, 0) {
                act(world, &fixture, AiConsoleChoice::Wipe);
            }
            if age > 3.0 {
                shot(world, "08-wiped");
            }
            if authority && age > 5.0 {
                assert_eq!(world.resource::<AiStation>().memory.restorations, 0);
                assert_eq!(world.resource::<AiStation>().memory.upkeep_filled, 0);
                advance_step(world, entity, &mut fixture, 10);
            }
        }
        10 => {
            if authority && age < 2.0 {
                return;
            }
            let path = output(world);
            std::fs::create_dir_all(&path).unwrap();
            let shots = world.resource::<Scenario>().shots.len();
            let mode = world.get::<InteractionMode>(local).copied();
            std::fs::write(path.join("result.txt"), format!("PASS: Joyeuse rendered acceptance\nAuthority: {authority}\nScreenshots: {shots}\nMode: {mode:?}\nRole and transfer questions; Esc pauses purge; coolant and EMP counterplay; Restore retains memory; Wipe clears memory.\nSetup uses staged fixtures and relocation; gameplay actions use real handlers.\n")).unwrap();
            world.write_message(AppExit::Success);
        }
        _ => {}
    }
}
