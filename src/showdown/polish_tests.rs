// Included in the showdown tests to exercise the production interaction chain.
fn cult_treatment_fixture() -> (App, Entity, Entity, Entity) {
    let mut app = showdown_app(RITUAL);
    app.add_message::<EmitWorldSfx>().add_systems(
        Update,
        (handle_breach_delivery, sync_breach_prompt)
            .chain()
            .after(arm_showdown)
            .before(resolve_showdown),
    );
    advance(&mut app, 0.0);
    app.world_mut()
        .resource_mut::<Messages<EmitWorldSfx>>()
        .clear();
    let breach = app
        .world_mut()
        .query_filtered::<Entity, With<Breach>>()
        .single(app.world())
        .unwrap();
    let player = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Transform::from_translation(TEST_BREACH_SPOT),
            Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand::default(),
        ))
        .id();
    let mut vessel = Container::new(crate::containers::ContainerKind::Beaker);
    let reference = match &script().antagonist(RITUAL).unwrap().showdown {
        ShowdownForm::Ritual { cure_reagent, .. } => cure_reagent.clone(),
        _ => unreachable!(),
    };
    let cure = app
        .world()
        .resource::<ChemDb>()
        .reagents
        .id_of(&reference)
        .unwrap();
    let _ = vessel.solution.add(cure, Units::whole(10));
    let vessel = app
        .world_mut()
        .spawn((
            vessel,
            InventorySlot {
                owner: player,
                slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
            },
        ))
        .id();
    (app, player, breach, vessel)
}

fn cult_use(app: &mut App, client_id: ClientId, target: Entity) {
    app.world_mut().write_message(FromClient {
        client_id,
        message: InteractRequested { target },
    });
}

#[test]
fn cult_partial_sealing_deduplicates_and_caps_coop_doses_without_losing_vessels() {
    let (mut app, player, breach, vessel) = cult_treatment_fixture();
    cult_use(&mut app, ClientId::Server, breach);
    cult_use(&mut app, ClientId::Server, breach);
    advance(&mut app, 0.0);
    assert_eq!(app.world().resource::<Showdown>().treated, Units::whole(10));
    assert!(app
        .world()
        .get::<Container>(vessel)
        .unwrap()
        .solution
        .is_empty());
    assert!(app
        .world()
        .get::<Interactable>(breach)
        .unwrap()
        .label
        .contains("30u"));
    let cure = app
        .world()
        .resource::<ChemDb>()
        .reagents
        .id_of("dylovene")
        .unwrap();
    let _ = app
        .world_mut()
        .get_mut::<Container>(vessel)
        .unwrap()
        .solution
        .add(cure, Units::whole(25));
    // Treat from the other hand after the first dose.
    app.world_mut()
        .get_mut::<InventorySlot>(vessel)
        .unwrap()
        .slot = crate::containers::CarrySlot::Hand(crate::containers::Hand::Left);
    app.world_mut().get_mut::<ActiveHand>(player).unwrap().0 = crate::containers::Hand::Left;
    let connection = app.world_mut().spawn_empty().id();
    let second = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Client(connection),
            },
            Transform::from_translation(TEST_BREACH_SPOT),
            Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand::default(),
        ))
        .id();
    let mut dose = Container::new(crate::containers::ContainerKind::Bottle);
    let _ = dose.solution.add(cure, Units::whole(10));
    let second_vessel = app
        .world_mut()
        .spawn((
            dose,
            InventorySlot {
                owner: second,
                slot: crate::containers::CarrySlot::Hand(crate::containers::Hand::Right),
            },
        ))
        .id();
    cult_use(&mut app, ClientId::Server, breach);
    cult_use(&mut app, ClientId::Client(connection), breach);
    cult_use(&mut app, ClientId::Client(connection), breach);
    advance(&mut app, 0.0);
    assert!(app
        .world()
        .get::<Container>(vessel)
        .unwrap()
        .solution
        .is_empty());
    assert_eq!(
        app.world()
            .get::<Container>(second_vessel)
            .unwrap()
            .solution
            .volume_of(cure),
        Units::whole(5)
    );
    assert!(app.world().get_resource::<Showdown>().is_none());
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedDirectly)
    );
    let cues: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<EmitWorldSfx>>()
        .drain()
        .map(|cue| cue.sound)
        .collect();
    assert_eq!(
        cues.iter()
            .filter(|cue| **cue == crate::audio::Sfx::CultSeal)
            .count(),
        1
    );
}

#[test]
fn cult_breach_rejects_forged_or_incapable_use_without_consumption_or_cues() {
    for invalid in [
        "remote",
        "wall",
        "nan",
        "collapsed",
        "sedated",
        "wrong-client",
        "wrong-owner",
        "missing-owner",
        "nan-target",
    ] {
        let (mut app, player, breach, vessel) = cult_treatment_fixture();
        let before = app
            .world()
            .get::<Container>(vessel)
            .unwrap()
            .solution
            .clone();
        let mut client = ClientId::Server;
        match invalid {
            "remote" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation = Vec3::X * 100.0
            }
            "wall" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation
                    .x -= 1.0;
                app.world_mut().spawn((
                    Transform::from_translation(TEST_BREACH_SPOT - Vec3::X * 0.5),
                    crate::lab::Solid {
                        half_extents: Vec3::new(0.1, 2.0, 2.0),
                    },
                ));
            }
            "nan" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation
                    .x = f32::NAN
            }
            "collapsed" => app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true,
            "sedated" => app
                .world_mut()
                .get_mut::<crate::body::Bloodstream>(player)
                .unwrap()
                .0
                .add_status(chem_sim::StatusKind::Sedated, 10.0, 3.0),
            "wrong-client" => client = ClientId::Client(app.world_mut().spawn_empty().id()),
            "wrong-owner" => {
                app.world_mut().get_mut::<BreachOwner>(breach).unwrap().0 =
                    crate::arc::CampaignId(999)
            }
            "missing-owner" => {
                app.world_mut().entity_mut(breach).remove::<BreachOwner>();
            }
            "nan-target" => {
                app.world_mut()
                    .get_mut::<Transform>(breach)
                    .unwrap()
                    .translation
                    .x = f32::NAN
            }
            _ => unreachable!(),
        }
        cult_use(&mut app, client, breach);
        // Run the production handler itself: combat resolution is independently allowed to end an overwhelmed career.
        app.world_mut()
            .run_system_cached(handle_breach_delivery)
            .unwrap();
        assert_eq!(
            app.world().get::<Container>(vessel).unwrap().solution,
            before,
            "{invalid}"
        );
        assert_eq!(
            app.world().resource::<Showdown>().treated,
            Units::ZERO,
            "{invalid}"
        );
        assert!(
            app.world().resource::<Messages<EmitWorldSfx>>().is_empty(),
            "{invalid}"
        );
    }
}

#[test]
fn cult_existing_bound_pursuers_reduce_synthetic_reinforcements() {
    let mut plain = showdown_app(RITUAL);
    advance(&mut plain, 0.0);
    let hired = synthetic_fighters(&mut plain);
    let mut app = showdown_app(RITUAL);
    let resident = bound_resident(&mut app, "Miner Sato");
    app.world_mut()
        .entity_mut(resident)
        .insert(Pursuit::new(2.0, 9.0, 5));
    *app.world_mut()
        .get_mut::<crate::utility_ai::ControlOwner>(resident)
        .unwrap() = crate::utility_ai::ControlOwner::Pursuit;
    advance(&mut app, 0.0);
    assert_eq!(synthetic_fighters(&mut app), hired - 1);
    assert!(app.world().get::<Pursuit>(resident).is_some());
}

#[test]
fn cult_warning_crossings_emit_only_the_most_urgent_threshold_once() {
    assert_eq!(crossed_ritual_warning(61.0, 59.0), Some(60));
    assert_eq!(crossed_ritual_warning(61.0, 29.0), Some(30));
    assert_eq!(crossed_ritual_warning(61.0, 9.0), Some(10));
    assert_eq!(crossed_ritual_warning(9.0, 8.0), None);
    let mut app = showdown_app(RITUAL);
    advance(&mut app, 0.0);
    app.world_mut().resource_mut::<Showdown>().deadline = 61.0;
    let before = app.world().resource::<RadioLog>().entries.len();
    advance(&mut app, 32.0);
    assert_eq!(app.world().resource::<RadioLog>().entries.len(), before + 1);
    advance(&mut app, 0.1);
    assert_eq!(app.world().resource::<RadioLog>().entries.len(), before + 1);
}
