use super::*;
#[test]
fn training_characters_can_be_targeted_by_the_normal_interaction_system() {
    let mut world = World::new();
    for (name, kind) in [
        ("Lab Instructor", Actor::Instructor),
        ("Practice Patient", Actor::Patient),
        ("Practice Customer", Actor::Customer),
    ] {
        let entity = actor(&mut world, name, kind, Vec3::ZERO);
        assert_eq!(
            world
                .get::<crate::interaction::Interactable>(entity)
                .expect("visible training characters need an interactable root for mesh targeting")
                .label,
            name
        );
    }
}

#[test]
fn training_content_links_and_goals_are_valid() {
    let lessons = Lessons::default();
    let book = crate::textbook::Textbook::default();
    // Every focus names a machine or training marker the station map authors.
    let map = std::fs::read_to_string("assets/maps/lab.map").expect("station map");
    assert_eq!(lessons.0.len(), 13);
    assert_eq!(lessons.0.iter().filter(|l| l.core).count(), 6);
    let mut ids = HashSet::new();
    for l in &lessons.0 {
        assert!(ids.insert(&l.id));
        assert!(!l.stages.is_empty());
        assert!(!l.recap.is_empty());
        for stage in &l.stages {
            assert!(book.0.iter().any(|a| a.id == stage.article));
            assert!(
                map.contains(&format!("\"id\" \"{}\"", stage.focus)),
                "focus `{}` is not a lab.map marker",
                stage.focus
            );
            assert!(stage.hints.iter().all(|h| !h.is_empty()));
            assert!(!stage.objective.is_empty());
            assert!(!stage.next_action.is_empty());
            assert!(!stage.marker.is_empty());
            let authored = [
                &stage.marker,
                &stage.objective,
                &stage.next_action,
                &stage.explanation,
                &l.recap,
            ];
            for text in stage.hints.iter().chain(authored) {
                assert!(
                    !crate::textbook::expand(text, &crate::settings::Settings::default())
                        .contains('{')
                );
            }
        }
    }
    let inspections: Vec<_> = lessons
        .0
        .iter()
        .flat_map(|lesson| {
            lesson
                .stages
                .iter()
                .filter(|stage| stage.goal == Goal::Inspect)
                .map(|_| lesson.id.as_str())
        })
        .collect();
    assert_eq!(
        inspections,
        ["delivery"],
        "inspection is required only at its introduction"
    );
}
#[test]
fn progress_roundtrip_distinguishes_skipped_and_completed() {
    let mut p = TrainingProgress {
        version: 1,
        resume: Some("batch".into()),
        ..default()
    };
    p.completed.insert("bearings".into());
    p.skipped.insert("request".into());
    assert_eq!(
        ron::from_str::<TrainingProgress>(&ron::to_string(&p).unwrap()).unwrap(),
        p
    );
}
#[test]
fn curriculum_never_requires_an_advanced_recipe() {
    let text = include_str!("../../assets/data/lab.training.ron");
    for spoiler in [
        "Bicaridine",
        "Dexalin",
        "Libital",
        "Penthrite",
        "Space Cleaner",
    ] {
        assert!(!text.contains(spoiler));
    }
}

fn app() -> (App, Entity, Entity, Entity) {
    use crate::machines::*;
    let mut app = crate::machines::tests::test_app();
    app.insert_resource(SessionKind::Training)
        .init_resource::<Lessons>()
        .init_resource::<crate::settings::Paused>()
        .init_resource::<crate::textbook::TextbookView>()
        .init_resource::<crate::orders::Shift>()
        .add_message::<DeliveryEvidence>()
        .add_message::<crate::interaction::observations::ActionCommitted>()
        .add_message::<FromClient<AnalyzeRequested>>()
        .add_message::<crate::orders::OrderResolved>()
        .add_message::<crate::chem_world::ChemicalExposure>()
        .add_systems(
            Update,
            (handle_analyze, crate::analysis_reports::scan).chain(),
        )
        .add_systems(Update, crate::orders::handle_delivery)
        .add_systems(PostUpdate, observe);
    let client = ClientId::Client(app.world_mut().spawn_empty().id());
    let worker = app
        .world_mut()
        .spawn((
            LocalPlayer,
            crate::player::Chemist { client },
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            crate::containers::ActiveHand::default(),
            InteractionMode::Roaming,
            Transform::from_xyz(0.0, 1.7, 1.0),
        ))
        .id();
    let mut machine = Machine::new(MachineKind::ChemMaster5000);
    machine.in_use_by = Some(worker);
    let bench = app
        .world_mut()
        .spawn((
            machine,
            DispenseAmount(Units::whole(5)),
            Transform::default(),
            crate::lab::Solid {
                half_extents: Vec3::splat(0.5),
            },
            Buffer(Solution::unbounded()),
        ))
        .id();
    let beaker = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::Beaker),
            InSlot(bench),
            Transform::default(),
        ))
        .id();
    let mut runner = Runner::new("delivery".into());
    runner.ready = true;
    runner.evidence.initial.insert(beaker);
    app.insert_resource(runner);
    (app, worker, bench, beaker)
}
fn send<T: Message>(app: &mut App, message: T)
where
    FromClient<T>: Message,
{
    let client_id = app
        .world_mut()
        .query::<&crate::player::Chemist>()
        .iter(app.world())
        .next()
        .unwrap()
        .client;
    app.world_mut()
        .write_message(FromClient { client_id, message });
    app.update();
}
#[test]
fn actual_preparation_analysis_packaging_and_delivery_complete_only_after_verified_handoff() {
    use crate::machines::*;
    let (mut app, worker, bench, beaker) = app();
    let reagent = |app: &App, key: &str| {
        app.world()
            .resource::<crate::chem_data::ChemDb>()
            .reagent(key)
    };
    let silicon = reagent(&app, "silicon");
    let carbon = reagent(&app, "carbon");
    let kelotane = reagent(&app, "kelotane");
    send(
        &mut app,
        DispenseRequested {
            machine: bench,
            reagent: silicon,
        },
    );
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Batch10));
    send(
        &mut app,
        DispenseRequested {
            machine: bench,
            reagent: carbon,
        },
    );
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Batch10));
    // A request sent to the wrong machine is rejected and cannot count as analysis.
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    send(
        &mut app,
        PackageRequested {
            machine: bench,
            kind: ContainerKind::Bottle,
            label: None,
            nonce: 1,
        },
    );
    assert!(
        !app.world().resource::<Runner>().evidence.has(Goal::Package),
        "empty reservoir request must not pass"
    );
    send(
        &mut app,
        BufferTransferRequested {
            machine: bench,
            reagent: kelotane,
            amount: Units::whole(10),
            direction: BufferDirection::ToBuffer,
            slot: MachineSlot::A,
        },
    );
    send(
        &mut app,
        PackageRequested {
            machine: bench,
            kind: ContainerKind::Bottle,
            label: None,
            nonce: 2,
        },
    );
    let bottle = *app
        .world()
        .resource::<Runner>()
        .evidence
        .packages
        .iter()
        .next()
        .unwrap();
    app.world_mut()
        .entity_mut(worker)
        .insert(InteractionMode::Inspecting {
            item: bottle,
            machine: None,
        });
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Inspect));
    assert!(app
        .world()
        .get::<Container>(beaker)
        .unwrap()
        .solution
        .is_empty());
    let epoch = app.world().resource::<Runner>().epoch;
    let customer = app
        .world_mut()
        .spawn((
            crate::crew::CrewMember {
                name: "Practice Customer".into(),
                role: "Medical".into(),
            },
            crate::orders::Order {
                reagent: kelotane,
                specific: true,
                minimum_purity: 0.0,
                amount: Units::whole(10),
                plea: "practice".into(),
                patience: 600.0,
                waited: 0.0,
            },
            crate::crew::CrewRoute::standing(),
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            crate::order_intake::RequestContext {
                id: epoch,
                source: crate::order_intake::RequestSource::Specific,
                campaign: None,
                greeting: crate::order_intake::GreetingKind::Ordinary,
                step: None,
            },
        ))
        .id();
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Deliver));
    send(
        &mut app,
        crate::interaction::InteractRequested { target: customer },
    );
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Deliver));
    assert!(app.world().get::<Container>(bottle).is_none());
    assert!(!app.world().contains_resource::<crate::saves::SaveSlot>());
}
#[test]
fn switching_hands_needs_both_hands_full_and_the_left_one_active() {
    use crate::containers::{ActiveHand, CarrySlot, Hand, HeldBy, InventorySlot};
    let (mut app, worker, _, _) = app();
    let hold = |app: &mut App, hand: Hand| {
        app.world_mut().spawn((
            Container::new(ContainerKind::Beaker),
            HeldBy(worker),
            InventorySlot {
                owner: worker,
                slot: CarrySlot::Hand(hand),
            },
        ));
        app.update();
    };
    hold(&mut app, Hand::Right);
    hold(&mut app, Hand::Left);
    assert!(
        !app.world().resource::<Runner>().evidence.has(Goal::Select),
        "a second pickup is not a switch"
    );
    app.world_mut()
        .entity_mut(worker)
        .insert(ActiveHand(Hand::Left));
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Select));
}
#[test]
fn joyeuse_introduction_requires_the_real_chemistry_terminal_panel() {
    let (mut app, worker, _, _) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "bearings".into();
    app.init_resource::<crate::rogue_ai::console_ui::View>();
    app.world_mut()
        .resource_mut::<crate::textbook::TextbookView>()
        .visited
        .insert("joyeuse".into());
    app.update();
    assert!(!app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Terminal));
    // A console mode without a real target, or another department's terminal, is insufficient.
    app.world_mut()
        .entity_mut(worker)
        .insert(InteractionMode::AiConsole);
    let mut device = crate::rogue_ai::AiDevice::idle(
        "ai.terminal.medical",
        crate::rogue_ai::DeviceRole::Terminal,
    );
    let target = app.world_mut().spawn(device.clone()).id();
    app.world_mut()
        .resource_mut::<crate::rogue_ai::console_ui::View>()
        .0 = Some(crate::rogue_ai::AiConsoleOpened {
        target,
        title: "JOYEUSE".into(),
        text: String::new(),
        actions: vec![],
        session: 1,
    });
    app.update();
    assert!(!app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Terminal));
    device.spot = crate::rogue_ai::LAB_TERMINAL.into();
    app.world_mut().entity_mut(target).insert(device);
    app.update();
    assert!(app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Terminal));
}
#[test]
fn hplc_is_available_in_training_and_career_without_unlocking_recipes() {
    use crate::machines::*;
    let (mut app, _, bench, beaker) = app();
    let reagent = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    let _ = app
        .world_mut()
        .get_mut::<Container>(beaker)
        .unwrap()
        .solution
        .add(reagent, Units::whole(10));
    send(
        &mut app,
        PurifyRequested {
            machine: bench,
            reagent,
        },
    );
    assert_eq!(
        app.world().get::<HplcReport>(bench).unwrap().product_amount,
        Units::whole(9)
    );
    assert_eq!(
        app.world()
            .resource::<crate::knowledge::Knowledge>()
            .known_count(),
        crate::knowledge::STARTING_RECIPES.len()
    );
    app.world_mut().entity_mut(bench).remove::<HplcReport>();
    app.insert_resource(SessionKind::Career);
    send(
        &mut app,
        PurifyRequested {
            machine: bench,
            reagent,
        },
    );
    assert!(app.world().get::<HplcReport>(bench).is_some());
    assert_eq!(
        app.world()
            .resource::<crate::knowledge::Knowledge>()
            .known_count(),
        crate::knowledge::STARTING_RECIPES.len(),
        "using HPLC must not bypass recipe discovery"
    );
}
#[test]
fn stale_delivery_generation_and_seeded_bottles_cannot_complete_an_exercise() {
    let (mut app, _, _, _) = app();
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    let mut actual = Solution::unbounded();
    let _ = actual.add(kel, Units::whole(10));
    let seeded = app
        .world_mut()
        .spawn(Container {
            kind: ContainerKind::Bottle,
            solution: actual.clone(),
        })
        .id();
    app.world_mut()
        .resource_mut::<Runner>()
        .evidence
        .initial
        .insert(seeded);
    app.world_mut().write_message(DeliveryEvidence {
        request: 0,
        container: seeded,
        kind: ContainerKind::Bottle,
        actual,
        outcome: crate::orders::Outcome::Success,
    });
    app.update();
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Package));
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Deliver));
}

#[test]
fn measured_mistake_accepts_both_correction_and_fresh_preparation() {
    use crate::machines::*;
    for remake in [false, true] {
        let (mut app, _, bench, bottle) = app();
        let kel = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagent("kelotane");
        let si = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagent("silicon");
        let carbon = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagent("carbon");
        app.world_mut().entity_mut(bottle).insert(MistakeSample);
        let mut c = app.world_mut().get_mut::<Container>(bottle).unwrap();
        let _ = c.solution.add(kel, Units::whole(10));
        let _ = c.solution.add(si, Units::whole(5));
        app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
        send(&mut app, AnalyzeRequested { machine: bench });
        assert!(app
            .world()
            .resource::<Runner>()
            .evidence
            .has(Goal::AnalyzeMistake));
        assert!(!app.world().resource::<Runner>().evidence.has(Goal::Repair));
        app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::ChemMaster5000;
        if remake {
            app.world_mut().entity_mut(bottle).remove::<InSlot>();
            app.world_mut()
                .spawn((Container::new(ContainerKind::Beaker), InSlot(bench)));
            app.world_mut().get_mut::<DispenseAmount>(bench).unwrap().0 = Units::whole(10);
            send(
                &mut app,
                DispenseRequested {
                    machine: bench,
                    reagent: si,
                },
            );
        }
        send(
            &mut app,
            DispenseRequested {
                machine: bench,
                reagent: carbon,
            },
        );
        assert!(app.world().resource::<Runner>().evidence.has(Goal::Repair));
    }
}

#[test]
fn restarting_discards_pending_actions_and_evidence_but_keeps_profile() {
    let (mut app, _, bench, _) = app();
    let first_epoch = app.world().resource::<Runner>().epoch;
    let mut profile = TrainingProgress {
        version: 1,
        resume: Some("mistake".into()),
        ..default()
    };
    profile.completed.insert("delivery".into());
    app.insert_resource(Profile(profile));
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: crate::machines::AnalyzeRequested { machine: bench },
    });
    app.world_mut()
        .resource_mut::<Runner>()
        .evidence
        .set(Goal::Analyze);
    clear_session(app.world_mut());
    assert!(app
        .world()
        .resource::<Messages<FromClient<crate::machines::AnalyzeRequested>>>()
        .is_empty());
    assert!(!app.world().contains_resource::<Runner>());
    assert!(app
        .world()
        .resource::<Profile>()
        .0
        .completed
        .contains("delivery"));
    for lesson in Lessons::default().0 {
        let resumed = Runner::new(lesson.id);
        assert_eq!(resumed.stage, 0);
        assert_ne!(resumed.epoch, first_epoch);
        assert!(!resumed.ready);
        assert!(resumed.evidence.goals.is_empty());
    }
}

#[test]
fn full_inventory_keeps_packaged_material_available_for_recovery() {
    use crate::{containers::*, machines::*};
    let (mut app, worker, bench, _) = app();
    for slot in all_carry_slots() {
        app.world_mut().spawn((
            Container::new(ContainerKind::Beaker),
            InventorySlot {
                owner: worker,
                slot,
            },
        ));
    }
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    let _ = app
        .world_mut()
        .get_mut::<Buffer>(bench)
        .unwrap()
        .0
        .add(kel, Units::whole(10));
    send(
        &mut app,
        PackageRequested {
            machine: bench,
            kind: ContainerKind::Bottle,
            label: None,
            nonce: 57,
        },
    );
    let bottle = *app
        .world()
        .resource::<Runner>()
        .evidence
        .packages
        .iter()
        .next()
        .expect("physical output remains available");
    assert_eq!(
        app.world()
            .get::<Container>(bottle)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(10)
    );
    assert!(app.world().get::<HeldBy>(bottle).is_none());
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Deliver));
}

#[test]
fn separating_the_measured_leftover_is_a_valid_recovery() {
    use crate::machines::*;
    let (mut app, _, bench, bottle) = app();
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    let si = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("silicon");
    app.world_mut().entity_mut(bottle).insert(MistakeSample);
    let mut c = app.world_mut().get_mut::<Container>(bottle).unwrap();
    let _ = c.solution.add(kel, Units::whole(10));
    let _ = c.solution.add(si, Units::whole(5));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(&mut app, AnalyzeRequested { machine: bench });
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    send(
        &mut app,
        BufferTransferRequested {
            machine: bench,
            reagent: kel,
            amount: Units::whole(10),
            direction: BufferDirection::ToBuffer,
            slot: MachineSlot::A,
        },
    );
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Repair));
    assert_eq!(
        app.world()
            .get::<Container>(bottle)
            .unwrap()
            .solution
            .volume_of(si),
        Units::whole(5)
    );
    assert_eq!(
        app.world().get::<Buffer>(bench).unwrap().0.volume_of(kel),
        Units::whole(10)
    );
}

#[test]
fn independent_course_requires_one_verified_twenty_unit_supply_handoff() {
    use crate::machines::*;
    let (mut app, worker, bench, beaker) = app();
    app.add_message::<crate::orders::DeliveryReceipt>();
    app.world_mut().resource_mut::<Runner>().lesson = "independent".into();
    app.insert_resource(TrainingSpots(HashMap::from([(
        "customer".into(),
        Transform::default(),
    )])));
    let db = app.world().resource::<crate::chem_data::ChemDb>().0.clone();
    let kel = db.reagent("kelotane");
    app.world_mut().get_mut::<DispenseAmount>(bench).unwrap().0 = Units::whole(10);
    for key in ["silicon", "carbon"] {
        send(
            &mut app,
            DispenseRequested {
                machine: bench,
                reagent: db.reagent(key),
            },
        );
    }
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Batch20));
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    send(
        &mut app,
        EjectRequested {
            machine: bench,
            slot: MachineSlot::A,
        },
    );
    assert_eq!(app.world().get::<HeldBy>(beaker).unwrap().0, worker);
    let runner = app.world_mut().remove_resource::<Runner>().unwrap();
    spawn_customer(app.world_mut(), &runner, 20, true);
    app.world_mut().insert_resource(runner);
    let customer = app
        .world_mut()
        .query_filtered::<Entity, With<crate::orders::Order>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .entity_mut(customer)
        .insert(crate::crew::CrewRoute::standing());
    assert!(app
        .world()
        .get::<crate::orders::RetainsDelivery>(customer)
        .is_some());
    assert_eq!(
        crate::orders::grade(
            crate::orders::Wanted::Exact(kel),
            Units::whole(20),
            &app.world().get::<Container>(beaker).unwrap().solution,
            ContainerKind::Beaker,
            &crate::chem_data::ChemDb(db)
        )
        .0,
        crate::orders::Outcome::Success
    );
    send(
        &mut app,
        crate::interaction::InteractRequested { target: customer },
    );
    assert_eq!(app.world().resource::<Runner>().evidence.deliveries, 1);
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Deliver));
    assert!(app
        .world()
        .get::<crate::body::Bloodstream>(customer)
        .unwrap()
        .0
        .is_empty());
    assert_eq!(
        app.world()
            .resource::<Messages<crate::orders::DeliveryReceipt>>()
            .len(),
        1
    );
}

#[test]
fn one_growing_batch_cannot_substitute_for_two_measured_batches() {
    use crate::machines::*;
    let (mut app, _, bench, beaker) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "measurement".into();
    let db = app.world().resource::<crate::chem_data::ChemDb>().0.clone();
    for _ in 0..2 {
        for key in ["silicon", "carbon"] {
            send(
                &mut app,
                DispenseRequested {
                    machine: bench,
                    reagent: db.reagent(key),
                },
            );
        }
    }
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Batch10));
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Batch20));
    assert!(!app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Measured));
    let mut second = Container::new(ContainerKind::Beaker);
    let _ = second
        .solution
        .add(db.reagent("kelotane"), Units::whole(10));
    let second = app.world_mut().spawn(second).id();
    app.update();
    let evidence = &app.world().resource::<Runner>().evidence;
    assert!(evidence.has(Goal::Measured));
    assert_eq!(evidence.measured, HashSet::from([beaker, second]));
}

#[test]
fn unrelated_machine_load_does_not_teach_loading_the_dispenser() {
    let (mut app, _, bench, _) = app();
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    app.update();
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Load));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::ChemMaster5000;
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Load));
}

#[test]
fn scan_requires_the_clean_requested_batch_and_can_be_corrected_in_place() {
    use crate::machines::*;
    let (mut app, _, bench, beaker) = app();
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    let db = app.world().resource::<crate::chem_data::ChemDb>().0.clone();
    for (key, n) in [("kelotane", 9), ("water", 1)] {
        let _ = app
            .world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .add(db.reagent(key), Units::whole(n));
    }
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    assert!(app
        .world()
        .resource::<Runner>()
        .feedback
        .contains("clean 10u"));
    let mut clean = Solution::unbounded();
    let _ = clean.add(db.reagent("kelotane"), Units::whole(10));
    app.world_mut()
        .get_mut::<Container>(beaker)
        .unwrap()
        .solution = clean;
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Analyze));
}

#[test]
fn ph_paper_and_neutral_correction_must_follow_the_same_adjusted_sample() {
    use crate::interaction::observations::ActionCommitted;
    let (mut app, worker, _, sample) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "ph".into();
    app.world_mut()
        .entity_mut(sample)
        .insert(PracticeSample::Ph);
    let water = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("water");
    let mut solution = Solution::unbounded();
    let _ = solution.add(water, Units::whole(20));
    solution.buffer_ph(-1.0, 0.0);
    app.world_mut()
        .get_mut::<Container>(sample)
        .unwrap()
        .solution = solution;
    app.update();
    assert!(
        !app.world().resource::<Runner>().evidence.has(Goal::PhShift),
        "acidification misses the authored target"
    );
    app.world_mut()
        .get_mut::<Container>(sample)
        .unwrap()
        .solution
        .buffer_ph(2.0, 0.0);
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::PhShift));
    let strip = app
        .world_mut()
        .spawn(Container::new(ContainerKind::PhPaperNeutral))
        .id();
    app.update();
    assert!(
        !app.world().resource::<Runner>().evidence.has(Goal::PhStrip),
        "a used strip alone is insufficient"
    );
    for (tested, ph) in [(Entity::PLACEHOLDER, 8.0), (sample, 6.0)] {
        app.world_mut().write_message(ActionCommitted::PaperTest {
            actor: worker,
            strip,
            sample: tested,
            ph,
        });
        app.update();
        assert!(!app.world().resource::<Runner>().evidence.has(Goal::PhStrip));
    }
    app.world_mut().write_message(ActionCommitted::PaperTest {
        actor: worker,
        strip,
        sample,
        ph: 8.0,
    });
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::PhStrip));
    app.world_mut()
        .get_mut::<Container>(sample)
        .unwrap()
        .solution
        .buffer_ph(-1.0, 0.0);
    app.update();
    assert!(app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::PhReturn));
}

#[test]
fn packaging_requires_two_five_unit_forms_including_a_syringe() {
    use crate::machines::*;
    let (mut app, _, bench, _) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "application".into();
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    for (nonce, kind, amount) in [
        (1, ContainerKind::Patch, 10),
        (2, ContainerKind::Patch, 5),
        (3, ContainerKind::Bottle, 5),
        (4, ContainerKind::Syringe, 5),
    ] {
        let mut contents = Solution::unbounded();
        let _ = contents.add(kel, Units::whole(amount));
        app.world_mut().get_mut::<Buffer>(bench).unwrap().0 = contents;
        send(
            &mut app,
            PackageRequested {
                machine: bench,
                kind,
                label: None,
                nonce,
            },
        );
        assert_eq!(
            app.world()
                .resource::<Runner>()
                .evidence
                .has(Goal::TwoForms),
            nonce == 4
        );
    }
    assert_eq!(app.world().resource::<Runner>().evidence.packages.len(), 3);
}

#[test]
fn spontaneous_patient_improvement_does_not_count_as_administering_the_practice_dose() {
    let (mut app, _, _, _) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "application".into();
    app.world_mut().spawn((
        Actor::Patient,
        crate::body::Body::default(),
        crate::body::Bloodstream::default(),
    ));
    app.update();
    let evidence = &app.world().resource::<Runner>().evidence;
    assert!(!evidence.has(Goal::Treated));
    assert!(!evidence.has(Goal::Recovered));
}

#[test]
fn warm_unrelated_nitrogen_and_old_hplc_report_do_not_complete_practice() {
    use crate::machines::*;
    let (mut app, _, bench, beaker) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "thermal".into();
    let n = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("nitrogen");
    let mut c = app.world_mut().get_mut::<Container>(beaker).unwrap();
    let _ = c.solution.add(n, Units::whole(20));
    c.solution.temperature.0 = 330.0;
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::ReactionChamber;
    app.update();
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Warm));
    app.world_mut()
        .entity_mut(beaker)
        .insert(PracticeSample::Thermal);
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Warm));
    assert!(!app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Purified));
}

#[test]
fn spills_outside_the_authored_bay_are_not_exercise_evidence() {
    let (mut app, worker, _, _) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "spills".into();
    app.insert_resource(TrainingSpots(HashMap::from([(
        "experiment".into(),
        Transform::default(),
    )])));
    let water = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("water");
    let mut solution = Solution::unbounded();
    let _ = solution.add(water, Units::whole(10));
    let puddle = app
        .world_mut()
        .spawn((
            crate::chem_world::ChemicalPuddle::from_solution(solution, Some(worker)),
            Transform::from_xyz(50.0, 0.0, 0.0),
        ))
        .id();
    app.update();
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Puddle));
    app.world_mut()
        .get_mut::<Transform>(puddle)
        .unwrap()
        .translation = Vec3::ZERO;
    app.update();
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Puddle));
}

#[test]
fn failed_independent_delivery_keeps_supplies_and_explains_missing_measurement() {
    let (mut app, _, _, _) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "independent".into();
    app.insert_resource(TrainingSpots(HashMap::from([(
        "customer".into(),
        Transform::default(),
    )])));
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    let mut actual = Solution::unbounded();
    let _ = actual.add(kel, Units::whole(20));
    let bottle = app
        .world_mut()
        .spawn(Container {
            kind: ContainerKind::Beaker,
            solution: actual.clone(),
        })
        .id();
    app.world_mut()
        .resource_mut::<Runner>()
        .evidence
        .packages
        .insert(bottle);
    let epoch = app.world().resource::<Runner>().epoch;
    app.world_mut().write_message(DeliveryEvidence {
        request: epoch,
        container: bottle,
        kind: ContainerKind::Beaker,
        actual,
        outcome: crate::orders::Outcome::Success,
    });
    app.update();
    let runner = app.world().resource::<Runner>();
    assert_eq!(runner.epoch, epoch);
    assert_eq!(runner.evidence.deliveries, 0);
    assert!(!runner.evidence.has(Goal::Deliver));
    assert!(runner.feedback.contains("matching measurement"));
    assert!(
        app.world().get::<Container>(bottle).is_some(),
        "feedback does not force-reset supplies"
    );
}

#[test]
fn analyzing_one_sample_does_not_certify_a_bottle_from_another() {
    use crate::machines::*;
    let (mut app, _, bench, analyzed) = app();
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    let mut solution = Solution::unbounded();
    let _ = solution.add(kel, Units::whole(10));
    app.world_mut()
        .get_mut::<Container>(analyzed)
        .unwrap()
        .solution = solution.clone();
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(&mut app, AnalyzeRequested { machine: bench });
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    app.world_mut().entity_mut(analyzed).remove::<InSlot>();
    app.world_mut().spawn((
        Container {
            kind: ContainerKind::Beaker,
            solution,
        },
        InSlot(bench),
    ));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    send(
        &mut app,
        BufferTransferRequested {
            machine: bench,
            reagent: kel,
            amount: Units::whole(10),
            direction: BufferDirection::ToBuffer,
            slot: MachineSlot::A,
        },
    );
    send(
        &mut app,
        PackageRequested {
            machine: bench,
            kind: ContainerKind::Bottle,
            label: None,
            nonce: 900,
        },
    );
    let evidence = &app.world().resource::<Runner>().evidence;
    let bottle = *evidence.packages.iter().next().unwrap();
    assert!(
        evidence.package_reports[&bottle].is_empty(),
        "measurement must follow its sample through the mixer"
    );
}

#[test]
fn recaps_keep_their_reading_time_while_paused_or_in_a_panel() {
    let mut world = World::new();
    let mut runner = Runner::new("bearings".into());
    runner.recap = "You learned the controls.".into();
    runner.recap_left = 3.0;
    world.insert_resource(runner);
    world.insert_resource(crate::settings::Paused(true));
    let mut time = Time::<()>::default();
    time.advance_by(std::time::Duration::from_secs(1));
    world.insert_resource(time);
    let player = world
        .spawn((LocalPlayer, InteractionMode::ReadingBook(None)))
        .id();
    advance(&mut world);
    assert_eq!(world.resource::<Runner>().recap_left, 3.0);
    world.resource_mut::<crate::settings::Paused>().0 = false;
    advance(&mut world);
    assert_eq!(world.resource::<Runner>().recap_left, 3.0);
    world.entity_mut(player).insert(InteractionMode::Roaming);
    advance(&mut world);
    assert_eq!(world.resource::<Runner>().recap_left, 2.0);
}

#[test]
fn extraction_accepts_a_fresh_second_aloe_batch_in_a_reused_beaker() {
    use crate::machines::*;
    let (mut app, _, bench, beaker) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "extraction".into();
    let aloe = app
        .world()
        .resource::<crate::produce::ProduceCatalog>()
        .iter()
        .find(|p| p.name == "Aloe")
        .unwrap()
        .id;
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Grinder;
    app.world_mut().entity_mut(bench).insert(Hopper(vec![aloe]));
    send(
        &mut app,
        GrindRequested {
            machine: bench,
            all: true,
        },
    );
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Ground));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::MixingChamber;
    send(
        &mut app,
        BufferTransferRequested {
            machine: bench,
            reagent: kel,
            amount: Units::whole(30),
            direction: BufferDirection::ToBuffer,
            slot: MachineSlot::A,
        },
    );
    assert!(app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Extracted));
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(
        &mut app,
        PurifyRequested {
            machine: bench,
            reagent: kel,
        },
    );
    assert!(
        !app.world()
            .resource::<Runner>()
            .evidence
            .has(Goal::Purified),
        "the first extraction's spent material is insufficient"
    );
    // Ordinary reuse leaves fibre in the receiver; a second real grind still creates a new batch.
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Grinder;
    app.world_mut()
        .get_mut::<Hopper>(bench)
        .unwrap()
        .0
        .push(aloe);
    send(
        &mut app,
        GrindRequested {
            machine: bench,
            all: true,
        },
    );
    assert!(app
        .world()
        .get::<Container>(beaker)
        .unwrap()
        .solution
        .volume_of(kel)
        .is_positive());
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(
        &mut app,
        PurifyRequested {
            machine: bench,
            reagent: kel,
        },
    );
    assert!(app
        .world()
        .resource::<Runner>()
        .evidence
        .has(Goal::Purified));
}

#[test]
fn independent_supply_verification_requires_bulk_glassware() {
    let (mut app, _, bench, sample) = app();
    app.world_mut().resource_mut::<Runner>().lesson = "independent".into();
    let kel = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("kelotane");
    {
        let mut container = app.world_mut().get_mut::<Container>(sample).unwrap();
        container.kind = ContainerKind::Bottle;
        let _ = container.solution.add(kel, Units::whole(20));
    }
    app.world_mut().get_mut::<Machine>(bench).unwrap().kind = MachineKind::Analyzer;
    send(
        &mut app,
        crate::machines::AnalyzeRequested { machine: bench },
    );
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Batch20));
    assert!(!app.world().resource::<Runner>().evidence.has(Goal::Analyze));
    assert!(app
        .world()
        .resource::<Runner>()
        .feedback
        .contains("supply beaker"));
    app.world_mut().get_mut::<Container>(sample).unwrap().kind = ContainerKind::Beaker;
    send(
        &mut app,
        crate::machines::AnalyzeRequested { machine: bench },
    );
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Batch20));
    assert!(app.world().resource::<Runner>().evidence.has(Goal::Analyze));
}
