// Included in the Cult test module to reuse authored-data fixtures.

fn polish_ward_app() -> (App, Entity, Entity, Entity) {
    let mut app = campaign_app();
    app.add_message::<FromClient<InteractRequested>>()
        .add_message::<crate::audio::EmitWorldSfx>()
        .add_systems(Update, handle_incident_delivery);
    let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
    app.world_mut()
        .resource_mut::<crate::arc::Campaign>()
        .sole_mut()
        .reserve_objectives(2);
    let ward = app
        .world_mut()
        .spawn((
            RitualAnchor {
                index: 1,
                name: "test ward".into(),
                clue: "A mark".into(),
                treatment: "dylovene".into(),
                amount: Units::whole(10),
            },
            CultSiteOwner(campaign),
            Transform::from_xyz(1.0, 0.0, 0.0),
        ))
        .id();
    let player = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Transform::default(),
            Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand::default(),
        ))
        .id();
    let db = app.world().resource::<ChemDb>();
    let mut vessel = Container::new(ContainerKind::Beaker);
    let _ = vessel.solution.add_profiled(
        db.reagents.id_of("tricordrazine").unwrap(),
        Units::whole(25),
        0.7,
        5.5,
    );
    let _ = vessel.solution.add_profiled(
        db.reagents.id_of("water").unwrap(),
        Units::whole(8),
        0.9,
        6.2,
    );
    vessel.solution.temperature = chem_sim::Kelvin(345.0);
    let vessel = app
        .world_mut()
        .spawn((
            vessel,
            InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ))
        .id();
    (app, player, ward, vessel)
}

fn polish_use(app: &mut App, client_id: ClientId, target: Entity) {
    app.world_mut().write_message(FromClient {
        client_id,
        message: InteractRequested { target },
    });
}

#[test]
fn cult_ward_consumes_exact_category_dose_and_preserves_vessel_and_profiles() {
    let (mut app, _, ward, vessel) = polish_ward_app();
    polish_use(&mut app, ClientId::Server, ward);
    app.update();
    assert!(app.world().get::<RitualAnchor>(ward).is_none());
    let db = app.world().resource::<ChemDb>();
    let solution = &app.world().get::<Container>(vessel).unwrap().solution;
    let peer = db.reagents.id_of("tricordrazine").unwrap();
    let water = db.reagents.id_of("water").unwrap();
    assert_eq!(solution.volume_of(peer), Units::whole(15));
    assert_eq!(solution.volume_of(water), Units::whole(8));
    assert_eq!(solution.temperature, chem_sim::Kelvin(345.0));
    assert_eq!(solution.purity_of(peer), 0.7);
    assert_eq!(solution.reagent_ph(peer), 5.5);
    assert_eq!(solution.purity_of(water), 0.9);
    assert_eq!(solution.reagent_ph(water), 6.2);
    assert_eq!(
        app.world()
            .resource::<Messages<crate::audio::EmitWorldSfx>>()
            .len(),
        2
    );
}

#[test]
fn cult_ward_invalid_authority_requests_never_consume_or_emit_success() {
    for invalid in [
        "remote",
        "wall",
        "nan-player",
        "nan-target",
        "collapsed",
        "sedated",
        "wrong-client",
        "wrong-owner",
    ] {
        let (mut app, player, ward, vessel) = polish_ward_app();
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
                app.world_mut().spawn((
                    Transform::from_xyz(0.5, 0.0, 0.0),
                    crate::lab::Solid {
                        half_extents: Vec3::new(0.1, 2.0, 2.0),
                    },
                ));
            }
            "nan-player" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation
                    .x = f32::NAN
            }
            "nan-target" => {
                app.world_mut()
                    .get_mut::<Transform>(ward)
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
                app.world_mut().get_mut::<CultSiteOwner>(ward).unwrap().0 =
                    crate::arc::CampaignId(999)
            }
            _ => unreachable!(),
        }
        polish_use(&mut app, client, ward);
        app.update();
        assert_eq!(
            app.world().get::<Container>(vessel).unwrap().solution,
            before,
            "{invalid}"
        );
        assert!(app.world().get::<RitualAnchor>(ward).is_some(), "{invalid}");
        assert!(
            app.world()
                .resource::<Messages<crate::audio::EmitWorldSfx>>()
                .is_empty(),
            "{invalid}"
        );
    }
}

#[test]
fn cult_insufficient_ward_dose_is_atomic_and_empty_vessels_survive() {
    for amount in [9, 10] {
        let (mut app, _, ward, vessel) = polish_ward_app();
        let reagent = app
            .world()
            .resource::<ChemDb>()
            .reagents
            .id_of("dylovene")
            .unwrap();
        let mut dose = chem_sim::Solution::unbounded();
        let _ = dose.add(reagent, Units::whole(amount));
        app.world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution = dose.clone();
        polish_use(&mut app, ClientId::Server, ward);
        app.update();
        let remaining = &app.world().get::<Container>(vessel).unwrap().solution;
        if amount == 9 {
            assert_eq!(*remaining, dose);
            assert!(app.world().get::<RitualAnchor>(ward).is_some());
        } else {
            assert!(remaining.is_empty());
            assert!(app.world().get::<RitualAnchor>(ward).is_none());
        }
    }
}

#[test]
fn cult_duplicate_and_two_player_ward_use_resolves_once() {
    let (mut app, _, ward, vessel) = polish_ward_app();
    let connection = app.world_mut().spawn_empty().id();
    let second = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Client(connection),
            },
            Transform::default(),
            Body::default(),
            crate::body::Bloodstream::default(),
            ActiveHand::default(),
        ))
        .id();
    let mut second_contents = Container::new(ContainerKind::Beaker);
    second_contents.solution = app
        .world()
        .get::<Container>(vessel)
        .unwrap()
        .solution
        .clone();
    let second_vessel = app
        .world_mut()
        .spawn((
            second_contents,
            InventorySlot {
                owner: second,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ))
        .id();
    let before = app
        .world()
        .get::<Container>(second_vessel)
        .unwrap()
        .solution
        .clone();
    polish_use(&mut app, ClientId::Server, ward);
    polish_use(&mut app, ClientId::Server, ward);
    polish_use(&mut app, ClientId::Client(connection), ward);
    app.update();
    assert_eq!(
        app.world()
            .get::<Container>(second_vessel)
            .unwrap()
            .solution,
        before
    );
    assert_eq!(
        app.world()
            .resource::<Messages<crate::audio::EmitWorldSfx>>()
            .len(),
        2
    );
}

#[test]
fn cult_campaign_reconciliation_adopts_legacy_only_when_aftermath_matches() {
    for wave in [
        None,
        Some(crate::arc::CampaignId(1)),
        Some(crate::arc::CampaignId(99)),
    ] {
        let mut app = campaign_app();
        app.init_resource::<CultIncidentsRestored>()
            .add_systems(Update, reconcile_campaign);
        app.world_mut().resource_mut::<CultProgress>().next_stage = 3;
        app.world_mut().resource_mut::<CultProgress>().sacrament = vec![("space_drugs".into(), 7)];
        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .cult_aftermath
            .wave_owner = wave;
        app.update();
        let progress = app.world().resource::<CultProgress>();
        assert_eq!(progress.campaign, Some(crate::arc::CampaignId(1)));
        assert_eq!(
            progress.next_stage,
            if wave == Some(crate::arc::CampaignId(99)) {
                0
            } else {
                3
            }
        );
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .cult_aftermath
                .wave_owner,
            wave
        );
    }
}

#[test]
fn cult_matching_owner_retains_progress_and_new_campaign_restores_altar_once() {
    let mut app = campaign_app();
    app.init_resource::<CultIncidentsRestored>()
        .add_systems(Update, (reconcile_campaign, restore_incidents).chain());
    app.update();
    let first = app
        .world_mut()
        .query_filtered::<Entity, With<RitualAnchor>>()
        .single(app.world())
        .unwrap();
    app.world_mut().resource_mut::<CultProgress>().next_stage = 2;
    app.update();
    assert_eq!(app.world().resource::<CultProgress>().next_stage, 2);
    app.world_mut()
        .resource_mut::<crate::arc::Campaign>()
        .sole_mut()
        .id = crate::arc::CampaignId(2);
    app.insert_resource(RiteOpen {
        campaign: crate::arc::CampaignId(1),
        remaining: 90.0,
        ..default()
    });
    app.update();
    app.update();
    assert!(app.world().get_entity(first).is_err());
    assert!(app.world().get_resource::<RiteOpen>().is_none());
    assert_eq!(app.world().resource::<CultProgress>().next_stage, 0);
    assert_eq!(
        app.world().resource::<CultIncidentsRestored>().0,
        Some(crate::arc::CampaignId(2))
    );
    assert_eq!(
        app.world_mut()
            .query::<&RitualAnchor>()
            .iter(app.world())
            .count(),
        1
    );
}

#[test]
fn cult_completed_owner_resets_without_erasing_station_aftermath() {
    let mut app = campaign_app();
    app.init_resource::<CultIncidentsRestored>()
        .add_systems(Update, reconcile_campaign);
    app.world_mut().resource_mut::<CultProgress>().campaign = Some(crate::arc::CampaignId(1));
    app.world_mut().resource_mut::<CultProgress>().next_stage = 4;
    app.world_mut()
        .resource_mut::<crate::arc::Campaign>()
        .cult_aftermath
        .wave_owner = Some(crate::arc::CampaignId(1));
    app.world_mut()
        .resource_mut::<crate::arc::Campaign>()
        .sole_mut()
        .outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
    let aftermath = app
        .world()
        .resource::<crate::arc::Campaign>()
        .cult_aftermath
        .clone();
    app.update();
    assert!(app.world().resource::<CultProgress>().campaign.is_none());
    assert_eq!(app.world().resource::<CultProgress>().next_stage, 0);
    assert_eq!(
        app.world()
            .resource::<crate::arc::Campaign>()
            .cult_aftermath,
        aftermath
    );
}

#[test]
fn cult_seed_respects_chemistry_incapacity_spy_exclusion_and_full_wave_caps() {
    for excluded in ["chemistry", "collapsed", "sedated", "spy"] {
        let mut app = conversion_app();
        app.add_systems(Update, arm_hold_breaker.before(seed_converts));
        let resident = resident(&mut app, "Steward Amari");
        app.world_mut().resource_mut::<CultProgress>().next_stage = 1;
        match excluded {
            "chemistry" => {
                let reference = app
                    .world()
                    .resource::<ChemDb>()
                    .reagents
                    .id_of(&script().conversion.break_treatment)
                    .unwrap();
                let _ = app
                    .world_mut()
                    .get_mut::<crate::body::Bloodstream>(resident)
                    .unwrap()
                    .0
                    .blood
                    .add(reference, Units::from_raw(1));
            }
            "collapsed" => {
                app.world_mut()
                    .get_mut::<Body>(resident)
                    .unwrap()
                    .0
                    .collapsed = true
            }
            "sedated" => app
                .world_mut()
                .get_mut::<crate::body::Bloodstream>(resident)
                .unwrap()
                .0
                .add_status(chem_sim::StatusKind::Sedated, 10.0, 3.0),
            "spy" => {
                app.world_mut()
                    .entity_mut(resident)
                    .insert(crate::spy::SpyOperative);
            }
            _ => unreachable!(),
        }
        app.update();
        assert!(members(&app).is_empty(), "{excluded}");
        assert_eq!(app.world().resource::<CultProgress>().seeded, 0);
    }
    let mut app = conversion_app();
    app.world_mut().resource_mut::<CultProgress>().next_stage = 1;
    let cap = script().conversion.caps(1).members;
    for index in 0..cap {
        turn(&mut app, &format!("Existing {index}"), 0.3);
    }
    app.update();
    assert_eq!(app.world().resource::<CultProgress>().seeded, 1);
}

#[test]
fn cult_rite_departure_collapse_interruption_and_deconversion_remove_current_quorum() {
    for disruption in ["departure", "collapse", "interruption", "deconversion"] {
        let mut app = rite_app();
        for name in ["Ada", "Bo"] {
            resident(&mut app, name);
            turn(&mut app, name, 0.3);
        }
        open_rite(&mut app);
        qualify(&mut app, "Ada", "chapel.pew.1");
        qualify(&mut app, "Bo", "chapel.pew.2");
        tick(&mut app, 0.1);
        assert_eq!(app.world().resource::<RiteOpen>().attendees.len(), 2);
        let bo = app
            .world_mut()
            .query::<(Entity, &CrewMember)>()
            .iter(app.world())
            .find(|(_, crew)| crew.name == "Bo")
            .unwrap()
            .0;
        match disruption {
            "departure" => {
                app.world_mut()
                    .get_mut::<Transform>(bo)
                    .unwrap()
                    .translation = Vec3::X * 10.0
            }
            "collapse" => app.world_mut().get_mut::<Body>(bo).unwrap().0.collapsed = true,
            "interruption" => app
                .world_mut()
                .get_mut::<crate::utility_ai::CurrentAction>(bo)
                .unwrap()
                .finish(crate::utility_ai::ActionResult::Interrupted),
            "deconversion" => {
                app.world_mut()
                    .resource_mut::<crate::allegiance::AllegianceLedger>()
                    .get_mut("Bo")
                    .unwrap()
                    .broken = true;
            }
            _ => unreachable!(),
        }
        app.world_mut().resource_mut::<CultProgress>().sacrament = vec![("space_drugs".into(), 10)];
        let plot = app.world().resource::<crate::arc::Campaign>().sole().plot;
        tick(&mut app, script().conversion.rite_seconds);
        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            plot,
            "{disruption}"
        );
        assert_eq!(
            app.world().resource::<CultProgress>().sacrament[0].1,
            10,
            "{disruption}"
        );
        assert!((devotion(&app, "Ada") - 0.3).abs() < 1e-4);
    }
}

#[test]
fn cult_guard_detects_only_capable_same_deck_players_through_open_sightlines() {
    for blocked in ["wall", "deck", "collapsed", "sedated", "open"] {
        let mut app = campaign_app();
        app.add_message::<crate::audio::EmitWorldSfx>()
            .add_systems(Update, aggro_cultists);
        let guard = app
            .world_mut()
            .spawn((
                Cultist {
                    wards_incident: Some(3),
                    tier: CultistTier::Watching,
                },
                Transform::default(),
            ))
            .id();
        let player = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Transform::from_xyz(2.0, 0.0, 0.0),
                Body::default(),
                crate::body::Bloodstream::default(),
            ))
            .id();
        match blocked {
            "wall" => {
                app.world_mut().spawn((
                    Transform::from_xyz(1.0, 0.0, 0.0),
                    crate::lab::Solid {
                        half_extents: Vec3::new(0.1, 2.0, 2.0),
                    },
                ));
            }
            "deck" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation
                    .y = 4.0
            }
            "collapsed" => app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true,
            "sedated" => app
                .world_mut()
                .get_mut::<crate::body::Bloodstream>(player)
                .unwrap()
                .0
                .add_status(chem_sim::StatusKind::Sedated, 10.0, 3.0),
            _ => {}
        }
        app.update();
        app.update();
        assert_eq!(
            app.world().get::<crate::combat::Pursuit>(guard).is_some(),
            blocked == "open",
            "{blocked}"
        );
        assert_eq!(
            app.world()
                .resource::<Messages<crate::audio::EmitWorldSfx>>()
                .len(),
            usize::from(blocked == "open"),
            "{blocked}"
        );
    }
}

#[test]
fn cult_rite_close_releases_pew_claims_through_the_normal_utility_resolver() {
    let mut app = rite_app();
    app.init_resource::<crate::utility_ai::ReservationBook>()
        .add_message::<crate::utility_ai::UtilityActionResolved>()
        .add_systems(Update, release_closed_attendance.after(run_rites));
    for name in ["Ada", "Bo"] {
        resident(&mut app, name);
        turn(&mut app, name, 0.3);
    }
    open_rite(&mut app);
    for (name, pew) in [("Ada", "chapel.pew.1"), ("Bo", "chapel.pew.2")] {
        qualify(&mut app, name, pew);
        let entity = app
            .world_mut()
            .query::<(Entity, &CrewMember)>()
            .iter(app.world())
            .find(|(_, crew)| crew.name == name)
            .unwrap()
            .0;
        app.world_mut()
            .resource_mut::<crate::utility_ai::ReservationBook>()
            .reserve(
                crate::utility_ai::ReservationKey(format!("utility.spot.{pew}")),
                1,
                crate::utility_ai::ReservationOwner {
                    agent: entity,
                    action_instance: entity.to_bits(),
                },
            )
            .unwrap();
    }
    assert_eq!(
        app.world()
            .resource::<crate::utility_ai::ReservationBook>()
            .active_claim_count(),
        2
    );
    tick(&mut app, script().conversion.rite_seconds + 0.1);
    assert_eq!(
        app.world()
            .resource::<crate::utility_ai::ReservationBook>()
            .active_claim_count(),
        0
    );
    assert_eq!(
        app.world_mut()
            .query::<&crate::utility_ai::CurrentAction>()
            .iter(app.world())
            .count(),
        0
    );
}

#[test]
fn cult_finale_activation_uses_the_same_authority_checks_as_treatment() {
    for invalid in ["remote", "wall", "nan", "collapsed", "wrong-owner", "valid"] {
        let (mut app, player, _, _) = polish_ward_app();
        app.add_message::<crate::showdown::RequestShowdown>()
            .add_systems(Update, start_finale);
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .sole_mut()
            .objectives = vec![true; FINALE_WARDS];
        let focus = app
            .world_mut()
            .spawn((
                RitualFocus,
                CultSiteOwner(campaign),
                Transform::from_xyz(1.0, 0.0, 0.0),
            ))
            .id();
        match invalid {
            "remote" => {
                app.world_mut()
                    .get_mut::<Transform>(player)
                    .unwrap()
                    .translation = Vec3::X * 100.0
            }
            "wall" => {
                app.world_mut().spawn((
                    Transform::from_xyz(0.5, 0.0, 0.0),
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
            "wrong-owner" => {
                app.world_mut().get_mut::<CultSiteOwner>(focus).unwrap().0 =
                    crate::arc::CampaignId(999)
            }
            _ => {}
        }
        polish_use(&mut app, ClientId::Server, focus);
        app.update();
        assert_eq!(
            app.world().resource::<CultProgress>().finale_started,
            invalid == "valid",
            "{invalid}"
        );
        assert_eq!(
            app.world()
                .resource::<Messages<crate::showdown::RequestShowdown>>()
                .len(),
            usize::from(invalid == "valid")
        );
    }
}

#[test]
fn cult_category_consumption_uses_stable_reagent_order_and_returns_actual_units() {
    let db = ChemDb(data());
    let reference = db.reagents.id_of("dylovene").unwrap();
    let mut matching = [reference, db.reagents.id_of("tricordrazine").unwrap()];
    matching.sort();
    let mut solution = chem_sim::Solution::unbounded();
    for reagent in matching {
        let _ = solution.add_profiled(reagent, Units::whole(8), 0.75, 5.0);
    }
    let removed =
        crate::orders::consume_category_units(&db, &mut solution, reference, Units::whole(10));
    assert_eq!(removed, Units::whole(10));
    assert_eq!(solution.volume_of(matching[0]), Units::ZERO);
    assert_eq!(solution.volume_of(matching[1]), Units::whole(6));
    assert_eq!(solution.purity_of(matching[1]), 0.75);
    assert_eq!(
        crate::orders::consume_category_units(&db, &mut solution, reference, Units::whole(100)),
        Units::whole(6)
    );
    assert!(solution.is_empty());
}
