use super::*;

#[test]
fn authored_docks_keep_the_bench_socket_contact_surfaces() {
    let geometry = crate::lab::asset_checks::load(&format!(
        "{}/bench_vessel_stands.glb",
        crate::lab::STATION_KIT
    ));
    for (name, socket) in [
        ("bench_feed_a", BenchSocket::FeedA),
        ("bench_feed_b", BenchSocket::FeedB),
        ("bench_reaction", BenchSocket::Reaction),
        ("bench_collection", BenchSocket::Collection),
    ] {
        assert!(
            geometry.nodes[name].distance(socket.offset()) < 0.0001,
            "{name}"
        );
    }
}
use crate::containers::{CarrySlot, Hand};

fn app() -> (App, Entity, Entity) {
    let mut app = App::new();
    let db = ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    );
    app.insert_resource(db)
        .init_resource::<Time>()
        .init_resource::<BenchCatalog>()
        .add_message::<FromClient<BenchCommand>>()
        .add_message::<ReactionsFired>()
        .add_message::<crate::audio::EmitWorldSfx>()
        .add_systems(
            Update,
            (
                ensure_fixed_vessels,
                fit_purchased_modules,
                handle_commands,
                tick_benches,
                crate::machines::tick_reactions,
            )
                .chain(),
        );
    let bench = app
        .world_mut()
        .spawn((
            Machine::new(MachineKind::SynthesisBench),
            BenchState::default(),
            Transform::default(),
        ))
        .id();
    let player = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            InteractionMode::UsingMachine(bench),
            Transform::from_xyz(0.0, 1.7, 1.0),
            crate::containers::ActiveHand::default(),
        ))
        .id();
    (app, bench, player)
}
fn send(app: &mut App, bench: Entity, client: ClientId, nonce: u64, action: BenchAction) {
    let revision = app.world().get::<BenchState>(bench).unwrap().revisions[action.control()];
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: BenchCommand {
            bench,
            nonce,
            revision,
            action,
        },
    });
    app.update();
}
fn vessel(app: &mut App, bench: Entity, socket: BenchSocket, key: &str, amount: f64) -> Entity {
    let mut c = Container::new(ContainerKind::LargeBeaker);
    let id = app.world().resource::<ChemDb>().reagent(key);
    let _ = c
        .solution
        .add_profiled(id, Units::from_f64(amount), 0.8, 7.0);
    if let Some(entity) = socket_item(app.world_mut(), bench, socket) {
        app.world_mut()
            .get_mut::<Container>(entity)
            .unwrap()
            .solution = c.solution;
        return entity;
    }
    app.world_mut()
        .spawn((c, InBench { bench, socket }, Transform::default()))
        .id()
}

fn advance(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
    }
}

#[test]
fn one_carried_vessel_can_fill_both_feeds_and_collect_the_potassium_iodide() {
    let (mut app, bench, owner) = app();
    let potassium = app.world().resource::<ChemDb>().reagent("potassium");
    let iodine = app.world().resource::<ChemDb>().reagent("iodine");
    let product = app.world().resource::<ChemDb>().reagent("potassium_iodide");
    let mut source = Container::new(ContainerKind::Beaker);
    let _ = source
        .solution
        .add_profiled(potassium, Units::whole(10), 0.85, 9.0);
    let _ = source
        .solution
        .add_profiled(iodine, Units::whole(10), 0.92, 5.0);
    source.solution.temperature = Kelvin(300.0);
    let from = CarrySlot::Pack(2);
    let source = app
        .world_mut()
        .spawn((
            source,
            InventorySlot { owner, slot: from },
            Transform::default(),
        ))
        .id();
    let foreign = app.world_mut().spawn_empty().id();
    let mut private = Container::new(ContainerKind::Beaker);
    let _ = private.solution.add(potassium, Units::whole(20));
    let private = app
        .world_mut()
        .spawn((
            private,
            InventorySlot {
                owner: foreign,
                slot: from,
            },
        ))
        .id();
    let pour = |socket, source, reagent, amount| BenchAction::PourReagent {
        socket,
        source,
        reagent,
        amount: Units::whole(amount),
    };
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        pour(BenchSocket::FeedA, private, potassium, 10),
    );
    let a = socket_item(app.world_mut(), bench, BenchSocket::FeedA).unwrap();
    let b = socket_item(app.world_mut(), bench, BenchSocket::FeedB).unwrap();
    assert!(app.world().get::<Container>(a).unwrap().solution.is_empty());
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        pour(BenchSocket::FeedA, source, potassium, 7),
    );
    let charge = &app.world().get::<Container>(a).unwrap().solution;
    assert_eq!(charge.total_volume(), Units::whole(7));
    assert_eq!(charge.volume_of(iodine), Units::ZERO);
    assert!((charge.purity_of(potassium) - 0.85).abs() < 0.001);
    assert!((charge.reagent_ph(potassium) - 9.0).abs() < 0.001);
    assert!((charge.temperature.0 - 300.0).abs() < 0.001);
    let remainder = &app.world().get::<Container>(source).unwrap().solution;
    assert_eq!(remainder.volume_of(potassium), Units::whole(3));
    assert_eq!(remainder.volume_of(iodine), Units::whole(10));

    send(
        &mut app,
        bench,
        ClientId::Server,
        3,
        BenchAction::ReturnFeed {
            socket: BenchSocket::FeedA,
            destination: source,
        },
    );
    assert!(app.world().get::<Container>(a).unwrap().solution.is_empty());
    send(
        &mut app,
        bench,
        ClientId::Server,
        4,
        pour(BenchSocket::FeedA, source, potassium, 10),
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        5,
        pour(BenchSocket::FeedB, source, iodine, 10),
    );
    assert_eq!(app.world().get::<InventorySlot>(source).unwrap().slot, from);
    assert!(app
        .world()
        .get::<Container>(source)
        .unwrap()
        .solution
        .is_empty());
    assert_eq!(
        app.world()
            .get::<Container>(b)
            .unwrap()
            .solution
            .volume_of(iodine),
        Units::whole(10)
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        6,
        BenchAction::Eject(BenchSocket::FeedA),
    );
    assert!(app.world().get::<InBench>(a).is_some());
    for index in 0..2 {
        send(
            &mut app,
            bench,
            ClientId::Server,
            7 + index as u64,
            BenchAction::Feed {
                index,
                running: true,
                rate: 2.0,
                target: None,
            },
        );
    }
    advance(&mut app, 120);
    send(
        &mut app,
        bench,
        ClientId::Server,
        9,
        BenchAction::Load {
            socket: BenchSocket::Collection,
            from: Some(from),
        },
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        10,
        BenchAction::Collect(Units::whole(20)),
    );
    advance(&mut app, 60);
    send(
        &mut app,
        bench,
        ClientId::Server,
        11,
        BenchAction::Eject(BenchSocket::Collection),
    );
    let bottle = app.world().get::<Container>(source).unwrap();
    assert_eq!(bottle.solution.volume_of(product), Units::whole(20));
    assert_eq!(
        app.world().get::<InventorySlot>(source).unwrap().owner,
        owner
    );
}

#[test]
fn concurrent_gravity_feeds_agitate_the_entire_prepared_batch_without_an_instant_transfer() {
    for collecting in [false, true] {
        let (mut app, bench, actor) = app();
        let a = vessel(&mut app, bench, BenchSocket::FeedA, "inaprovaline", 1.2);
        let b = vessel(&mut app, bench, BenchSocket::FeedB, "carbon", 1.2);
        let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "water", 0.0);
        app.world_mut().entity_mut(a).insert(LoadedBy(vec![actor]));
        for index in 0..2 {
            send(
                &mut app,
                bench,
                ClientId::Server,
                index as u64 + 1,
                BenchAction::Feed {
                    index,
                    running: true,
                    rate: 0.1,
                    target: None,
                },
            );
        }
        let state = app.world().get::<BenchState>(bench).unwrap();
        assert!(state.modules.iter().all(|installed| !installed));
        assert!(state.feeds.iter().all(|feed| feed.running));
        assert!(app
            .world()
            .get::<Container>(reaction)
            .unwrap()
            .solution
            .is_empty());
        assert!(app.world().get::<BenchAgitation>(reaction).is_none());

        advance(&mut app, 1);
        let bicaridine = app.world().resource::<ChemDb>().reagent("bicaridine");
        assert_eq!(
            app.world()
                .get::<Container>(reaction)
                .unwrap()
                .solution
                .volume_of(bicaridine),
            Units::from_f64(0.02),
            "only this quantum's incoming liquid can react"
        );
        assert!(app.world().get::<BenchAgitation>(reaction).is_some());
        // Every quantum consumes its whole dose. Preparation must survive the
        // sub-unit tail in the source rather than stranding the end of the batch.
        advance(&mut app, 39);
        let collection = collecting.then(|| {
            let collection = vessel(&mut app, bench, BenchSocket::Collection, "water", 0.0);
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::ZERO);
            send(
                &mut app,
                bench,
                ClientId::Server,
                3,
                BenchAction::Collect(Units::from_f64(2.4)),
            );
            collection
        });
        advance(&mut app, 81);
        for source in [a, b] {
            assert!(app
                .world()
                .get::<Container>(source)
                .unwrap()
                .solution
                .is_empty());
        }
        let made = std::iter::once(reaction)
            .chain(collection)
            .map(|entity| {
                app.world()
                    .get::<Container>(entity)
                    .unwrap()
                    .solution
                    .volume_of(bicaridine)
            })
            .fold(Units::ZERO, |total, amount| total + amount);
        assert_eq!(made, Units::from_f64(2.4), "collecting: {collecting}");
        let state = app.world().get::<BenchState>(bench).unwrap();
        assert!(state
            .feeds
            .iter()
            .all(|feed| !feed.running && feed.delivered == Units::from_f64(1.2)));
        assert!(app.world().get::<BenchAgitation>(reaction).is_none());
        for entity in std::iter::once(reaction).chain(collection) {
            assert_eq!(app.world().get::<LoadedBy>(entity).unwrap().0, vec![actor]);
        }
    }
}

#[test]
fn agitation_requires_separate_preparation_and_actual_overlapping_delivery() {
    for scenario in ["empty feed", "full reactor", "premixed"] {
        let (mut app, bench, _) = app();
        let a = vessel(&mut app, bench, BenchSocket::FeedA, "inaprovaline", 2.0);
        vessel(
            &mut app,
            bench,
            BenchSocket::FeedB,
            if scenario == "premixed" {
                "water"
            } else {
                "carbon"
            },
            if scenario == "empty feed" { 0.0 } else { 2.0 },
        );
        let reaction = vessel(
            &mut app,
            bench,
            BenchSocket::Reaction,
            "water",
            if scenario == "full reactor" {
                100.0
            } else {
                0.0
            },
        );
        if scenario == "premixed" {
            let carbon = app.world().resource::<ChemDb>().reagent("carbon");
            let _ = app
                .world_mut()
                .get_mut::<Container>(a)
                .unwrap()
                .solution
                .add(carbon, Units::whole(2));
        }
        for index in 0..2 {
            send(
                &mut app,
                bench,
                ClientId::Server,
                index as u64 + 1,
                BenchAction::Feed {
                    index,
                    running: true,
                    rate: 2.0,
                    target: None,
                },
            );
        }
        advance(&mut app, 20);
        let bicaridine = app.world().resource::<ChemDb>().reagent("bicaridine");
        assert_eq!(
            app.world()
                .get::<Container>(reaction)
                .unwrap()
                .solution
                .volume_of(bicaridine),
            Units::ZERO,
            "{scenario} granted agitation"
        );
        assert!(
            app.world().get::<BenchAgitation>(reaction).is_none(),
            "{scenario}"
        );
    }
}

#[test]
fn one_side_poured_over_the_other_in_the_reactor_agitates_the_whole_batch() {
    // (side waiting in the reactor, how it got there, side fed over it, product, made)
    for (bed, fed, product, made) in [
        (("inaprovaline", 2.0), ("carbon", 2.0), "bicaridine", 4.0),
        // A catalyst is a side too: plasma loaded first, oxygen fed over it.
        (("plasma", 1.0), ("oxygen", 4.0), "dexalin", 2.0),
    ] {
        for poured_first in [false, true] {
            let (mut app, bench, _) = app();
            let reaction = if poured_first {
                // Fed in on its own first, the sequential pour.
                vessel(&mut app, bench, BenchSocket::FeedA, bed.0, bed.1);
                let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "water", 0.0);
                send(
                    &mut app,
                    bench,
                    ClientId::Server,
                    1,
                    BenchAction::Feed {
                        index: 0,
                        running: true,
                        rate: 2.0,
                        target: None,
                    },
                );
                advance(&mut app, 20);
                reaction
            } else {
                vessel(&mut app, bench, BenchSocket::Reaction, bed.0, bed.1)
            };
            let feed = vessel(&mut app, bench, BenchSocket::FeedB, fed.0, fed.1);
            send(
                &mut app,
                bench,
                ClientId::Server,
                2,
                BenchAction::Feed {
                    index: 1,
                    running: true,
                    rate: 2.0,
                    target: None,
                },
            );
            advance(&mut app, 60);
            let db = app.world().resource::<ChemDb>();
            let (product, fed_id) = (db.reagent(product), db.reagent(fed.0));
            let solution = &app.world().get::<Container>(reaction).unwrap().solution;
            let case = format!("{} over {}, poured first: {poured_first}", fed.0, bed.0);
            assert!(
                app.world()
                    .get::<Container>(feed)
                    .unwrap()
                    .solution
                    .is_empty(),
                "{case}"
            );
            assert_eq!(solution.volume_of(product), Units::from_f64(made), "{case}");
            assert_eq!(
                solution.volume_of(fed_id),
                Units::ZERO,
                "{case}: the tail reacted"
            );
        }
    }
}

#[test]
fn coop_controls_lease_independently_and_reject_replays_and_distant_actors() {
    let (mut app, bench, host) = app();
    let connection = app.world_mut().spawn_empty().id();
    let guest = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Client(connection),
            },
            InteractionMode::UsingMachine(bench),
            Transform::from_xyz(1.0, 1.7, 1.0),
            crate::containers::ActiveHand::default(),
        ))
        .id();
    vessel(&mut app, bench, BenchSocket::FeedA, "sugar", 10.0);
    vessel(&mut app, bench, BenchSocket::FeedB, "water", 10.0);
    let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "water", 10.0);
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 2.0,
            target: None,
        },
    );
    send(
        &mut app,
        bench,
        ClientId::Client(connection),
        1,
        BenchAction::Buffer { acidic: true },
    );
    assert!(app.world().get::<BenchState>(bench).unwrap().feeds[0].running);
    assert!(
        (app.world()
            .get::<Container>(reaction)
            .unwrap()
            .solution
            .ph()
            - 6.0)
            .abs()
            < 0.001
    );
    send(
        &mut app,
        bench,
        ClientId::Client(connection),
        2,
        BenchAction::Feed {
            index: 1,
            running: true,
            rate: 2.0,
            target: None,
        },
    );
    assert!(app
        .world()
        .get::<BenchState>(bench)
        .unwrap()
        .feeds
        .iter()
        .all(|feed| feed.running));
    // The other operator cannot move the same valve inside its lease.
    send(
        &mut app,
        bench,
        ClientId::Client(connection),
        3,
        BenchAction::Feed {
            index: 0,
            running: false,
            rate: 2.0,
            target: None,
        },
    );
    assert!(app.world().get::<BenchState>(bench).unwrap().feeds[0].running);
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Feed {
            index: 0,
            running: false,
            rate: 2.0,
            target: None,
        },
    );
    assert!(
        app.world().get::<BenchState>(bench).unwrap().feeds[0].running,
        "replayed nonce closed the valve"
    );
    app.world_mut()
        .get_mut::<Transform>(host)
        .unwrap()
        .translation = Vec3::splat(100.0);
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Feed {
            index: 0,
            running: false,
            rate: 2.0,
            target: None,
        },
    );
    assert!(app.world().get::<BenchState>(bench).unwrap().feeds[0].running);
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_secs(1));
    send(
        &mut app,
        bench,
        ClientId::Client(connection),
        4,
        BenchAction::Feed {
            index: 0,
            running: false,
            rate: 2.0,
            target: None,
        },
    );
    assert!(!app.world().get::<BenchState>(bench).unwrap().feeds[0].running);
    assert!(app
        .world()
        .get::<Machine>(bench)
        .unwrap()
        .in_use_by
        .is_none());
    assert!(app.world().get::<Chemist>(guest).is_some());
}

#[test]
fn the_collection_socket_ejects_to_a_free_carry_slot() {
    let (mut app, bench, actor) = app();
    let item = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::Beaker),
            HeldBy(actor),
            InventorySlot {
                owner: actor,
                slot: CarrySlot::Hand(Hand::Right),
            },
            Transform::default(),
        ))
        .id();
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Load {
            socket: BenchSocket::Collection,
            from: None,
        },
    );
    assert_eq!(
        app.world().get::<InBench>(item).unwrap().socket,
        BenchSocket::Collection
    );
    assert!(app.world().get::<HeldBy>(item).is_none());
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Eject(BenchSocket::Collection),
    );
    assert!(app.world().get::<InBench>(item).is_none());
    assert_eq!(app.world().get::<HeldBy>(item).unwrap().0, actor);
    assert_eq!(
        app.world().get::<InventorySlot>(item).unwrap().slot,
        CarrySlot::Hand(Hand::Right)
    );
}

#[test]
fn a_selected_pack_vessel_swaps_atomically_and_cannot_take_someone_elses_item() {
    let (mut app, bench, actor) = app();
    let previous = vessel(&mut app, bench, BenchSocket::Collection, "water", 10.0);
    let incoming = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::LargeBeaker),
            InventorySlot {
                owner: actor,
                slot: CarrySlot::Pack(2),
            },
            Transform::default(),
        ))
        .id();
    let stranger = app.world_mut().spawn_empty().id();
    let private = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::LargeBeaker),
            InventorySlot {
                owner: stranger,
                slot: CarrySlot::Pack(1),
            },
            Transform::default(),
        ))
        .id();
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Load {
            socket: BenchSocket::Collection,
            from: Some(CarrySlot::Pack(1)),
        },
    );
    assert!(app.world().get::<InBench>(previous).is_some());
    assert_eq!(
        app.world().get::<InventorySlot>(private).unwrap().owner,
        stranger
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Load {
            socket: BenchSocket::Collection,
            from: Some(CarrySlot::Pack(2)),
        },
    );
    assert_eq!(
        app.world().get::<InBench>(incoming).unwrap().socket,
        BenchSocket::Collection
    );
    assert!(app.world().get::<InventorySlot>(incoming).is_none());
    assert!(app.world().get::<InBench>(previous).is_none());
    assert_eq!(
        *app.world().get::<InventorySlot>(previous).unwrap(),
        InventorySlot {
            owner: actor,
            slot: CarrySlot::Pack(2),
        }
    );
    assert!(app.world().get::<HeldBy>(previous).is_none());
    assert_eq!(
        *app.world().get::<InteractionMode>(actor).unwrap(),
        InteractionMode::UsingMachine(bench)
    );
    assert!(app
        .world()
        .get::<Machine>(bench)
        .unwrap()
        .in_use_by
        .is_none());
}

#[test]
fn heater_and_exact_cutoff_require_purchased_modules() {
    let (mut app, bench, _) = app();
    vessel(&mut app, bench, BenchSocket::FeedA, "sugar", 10.0);
    vessel(&mut app, bench, BenchSocket::Reaction, "water", 10.0);
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Thermal {
            target: 400.0,
            powered: true,
        },
    );
    assert!(!app.world().get::<BenchState>(bench).unwrap().powered);
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 4.0,
            target: Some(Units::whole(5)),
        },
    );
    assert!(!app.world().get::<BenchState>(bench).unwrap().feeds[0].running);
    let mut knowledge = crate::knowledge::Knowledge::default();
    knowledge
        .mastery
        .purchased_modules
        .insert(BenchModuleKind::DosingPump.index());
    app.insert_resource(knowledge);
    send(
        &mut app,
        bench,
        ClientId::Server,
        3,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 4.0,
            target: Some(Units::whole(5)),
        },
    );
    for _ in 0..20 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
    }
    let state = app.world().get::<BenchState>(bench).unwrap();
    assert_eq!(state.feeds[0].delivered, Units::whole(5));
    assert!(!state.feeds[0].running);
    let encoded = postcard::to_allocvec(state).unwrap();
    let decoded: BenchState = postcard::from_bytes(&encoded).unwrap();
    assert_eq!(*state, decoded, "late join state changed the apparatus");
}

#[test]
fn a_purchased_module_fits_every_bench_including_one_added_later() {
    let (mut app, bench, _) = app();
    let mut knowledge = crate::knowledge::Knowledge::default();
    knowledge
        .mastery
        .purchased_modules
        .insert(BenchModuleKind::HeatPlate.index());
    app.insert_resource(knowledge);
    app.update();
    let second = app
        .world_mut()
        .spawn((
            Machine::new(MachineKind::SynthesisBench),
            BenchState::default(),
            Transform::from_xyz(4.0, 0.0, 0.0),
        ))
        .id();
    app.update();
    for b in [bench, second] {
        let state = app.world().get::<BenchState>(b).unwrap();
        assert!(state.has(BenchModuleKind::HeatPlate));
        assert!(!state.has(BenchModuleKind::DosingPump));
    }
}

#[test]
fn collection_carries_a_batch_prepared_for_an_order() {
    use crate::security_case::preparation::{PreparedBatches, PreparedForOrder};
    let (mut app, bench, _) = app();
    app.init_resource::<PreparedBatches>();
    let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "kelotane", 20.0);
    let collection = vessel(&mut app, bench, BenchSocket::Collection, "water", 0.0);
    let solution = app
        .world()
        .get::<Container>(reaction)
        .unwrap()
        .solution
        .clone();
    app.world_mut().resource_mut::<PreparedBatches>().set(
        reaction,
        Some(PreparedForOrder::new(7, &solution)),
        &solution,
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Collect(Units::whole(5)),
    );
    advance(&mut app, 20);
    let batches = app.world().resource::<PreparedBatches>();
    for (vessel, volume) in [(collection, 5), (reaction, 15)] {
        let solution = &app.world().get::<Container>(vessel).unwrap().solution;
        assert_eq!(solution.total_volume(), Units::whole(volume));
        assert_eq!(batches.get(vessel, solution).map(|p| p.request), Some(7));
    }
}

#[test]
fn an_emp_closes_valves_and_removes_heat_without_destroying_modules() {
    let (mut app, bench, _) = app();
    {
        let mut state = app.world_mut().get_mut::<BenchState>(bench).unwrap();
        state.modules = [true; 4];
        state.powered = true;
        state.feeds[0].running = true;
    }
    app.world_mut()
        .get_mut::<Machine>(bench)
        .unwrap()
        .disabled_for = 5.0;
    app.update();
    let state = app.world().get::<BenchState>(bench).unwrap();
    assert!(!state.powered && !state.feeds[0].running);
    assert!(state.modules.iter().all(|x| *x));
}

#[test]
fn unfinished_material_keeps_reacting_after_collection_from_the_fixed_vessel() {
    let (mut app, bench, actor) = app();
    let a = vessel(&mut app, bench, BenchSocket::FeedA, "inaprovaline", 6.0);
    app.world_mut().entity_mut(a).insert(LoadedBy(vec![actor]));
    vessel(&mut app, bench, BenchSocket::FeedB, "carbon", 6.0);
    let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "water", 0.0);
    for index in 0..2 {
        send(
            &mut app,
            bench,
            ClientId::Server,
            index as u64 + 1,
            BenchAction::Feed {
                index,
                running: true,
                rate: 2.0,
                target: None,
            },
        );
    }
    advance(&mut app, 1);
    assert!(app.world().get::<BenchAgitation>(reaction).is_some());
    advance(&mut app, 29);
    let keys: Vec<_> = app
        .world()
        .get::<BenchAgitation>(reaction)
        .unwrap()
        .0
        .reactions()
        .map(|id| {
            app.world()
                .resource::<ChemDb>()
                .reactions
                .get(id)
                .key
                .clone()
        })
        .collect();
    assert_eq!(keys, vec!["bicaridine"]);
    let collection = vessel(&mut app, bench, BenchSocket::Collection, "water", 0.0);
    send(
        &mut app,
        bench,
        ClientId::Server,
        3,
        BenchAction::Collect(Units::whole(12)),
    );
    for _ in 0..35 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
    }
    send(
        &mut app,
        bench,
        ClientId::Server,
        4,
        BenchAction::Eject(BenchSocket::Collection),
    );
    for _ in 0..100 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
    }
    let bicaridine = app.world().resource::<ChemDb>().reagent("bicaridine");
    assert_eq!(
        app.world()
            .get::<Container>(collection)
            .unwrap()
            .solution
            .volume_of(bicaridine),
        Units::whole(12)
    );
    assert!(app.world().get::<InBench>(reaction).is_some());
    assert!(app
        .world()
        .get::<Container>(reaction)
        .unwrap()
        .solution
        .is_empty());
    assert!(app.world().get::<BenchAgitation>(collection).is_none());
    assert!(app.world().get::<LoadedBy>(collection).is_some());
}

#[test]
fn changing_a_running_pump_preserves_its_delivered_amount() {
    let (mut app, bench, _) = app();
    app.world_mut()
        .get_mut::<BenchState>(bench)
        .unwrap()
        .modules[BenchModuleKind::DosingPump.index()] = true;
    vessel(&mut app, bench, BenchSocket::FeedA, "sugar", 10.0);
    vessel(&mut app, bench, BenchSocket::Reaction, "water", 10.0);
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 2.0,
            target: Some(Units::whole(5)),
        },
    );
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_millis(500));
    app.update();
    assert_eq!(
        app.world().get::<BenchState>(bench).unwrap().feeds[0].delivered,
        Units::ONE
    );
    // A new render frame carries the edit; it spends the same pump target.
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::ZERO);
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 4.0,
            target: Some(Units::whole(5)),
        },
    );
    assert_eq!(
        app.world().get::<BenchState>(bench).unwrap().feeds[0].delivered,
        Units::ONE
    );
    for _ in 0..15 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
    }
    assert_eq!(
        app.world().get::<BenchState>(bench).unwrap().feeds[0].delivered,
        Units::whole(5)
    );
}

#[test]
fn repeated_metered_completions_keep_provenance_but_chime_once() {
    let (mut app, _, _) = app();
    let carrier = app.world_mut().spawn_empty().id();
    app.world_mut().resource_scope(|world, db: Mut<ChemDb>| {
        for _ in 0..2 {
            let mut solution = chem_sim::Solution::new(Units::whole(100));
            for key in ["oxygen", "carbon", "sugar"] {
                let _ = solution.add(db.reagent(key), Units::ONE);
            }
            let report = chem_sim::resolve(&mut solution, &db.reactions);
            assert!(!report.events.is_empty());
            publish(world, carrier, report, &db);
        }
    });
    let mut cursor = MessageCursor::<ReactionsFired>::default();
    let completions: Vec<_> = cursor
        .read(app.world().resource::<Messages<ReactionsFired>>())
        .collect();
    assert_eq!(completions.len(), 2);
    assert!(completions[0].chime);
    assert!(!completions[1].chime);
    assert_eq!(completions[0].reactions, completions[1].reactions);
    assert!(!completions[1].manufacture.is_empty());
}

#[test]
fn the_fixed_reactor_cannot_be_ejected_or_swapped_and_accepts_only_available_pour_volume() {
    let (mut app, bench, actor) = app();
    app.update();
    let reactor = socket_item(app.world_mut(), bench, BenchSocket::Reaction).unwrap();
    let water = app.world().resource::<ChemDb>().reagent("water");
    let mut source = Container::new(ContainerKind::LargeBeaker);
    let _ = source
        .solution
        .add_profiled(water, Units::whole(95), 0.8, 6.0);
    let source = app
        .world_mut()
        .spawn((
            source,
            InventorySlot {
                owner: actor,
                slot: CarrySlot::Pack(0),
            },
        ))
        .id();
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::Load {
            socket: BenchSocket::Reaction,
            from: Some(CarrySlot::Pack(0)),
        },
    );
    assert_eq!(
        socket_item(app.world_mut(), bench, BenchSocket::Reaction),
        Some(reactor)
    );
    assert_eq!(
        app.world()
            .get::<Container>(reactor)
            .unwrap()
            .solution
            .volume_of(water),
        Units::whole(95)
    );
    assert!(app
        .world()
        .get::<Container>(source)
        .unwrap()
        .solution
        .is_empty());
    assert!(app.world().get::<InventorySlot>(source).is_some());
    assert!(app
        .world()
        .get::<LoadedBy>(reactor)
        .unwrap()
        .0
        .contains(&actor));
    let _ = app
        .world_mut()
        .get_mut::<Container>(source)
        .unwrap()
        .solution
        .add(water, Units::whole(15));
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Load {
            socket: BenchSocket::Reaction,
            from: Some(CarrySlot::Pack(0)),
        },
    );
    assert_eq!(
        app.world()
            .get::<Container>(reactor)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(100)
    );
    assert_eq!(
        app.world()
            .get::<Container>(source)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(10)
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        3,
        BenchAction::Eject(BenchSocket::Reaction),
    );
    assert_eq!(
        socket_item(app.world_mut(), bench, BenchSocket::Reaction),
        Some(reactor)
    );
    assert!(app.world().get::<InventorySlot>(reactor).is_none());
    let count = app
        .world_mut()
        .query::<&InBench>()
        .iter(app.world())
        .filter(|s| s.bench == bench && s.socket == BenchSocket::Reaction)
        .count();
    assert_eq!(count, 1);
}

#[test]
fn transfers_merge_preparation_and_preserve_existing_loaders() {
    let (mut app, _, actor) = app();
    let other = app.world_mut().spawn_empty().id();
    let methods: Vec<_> = app
        .world()
        .resource::<ChemDb>()
        .reactions
        .iter()
        .filter(|r| matches!(r.process, chem_sim::ReactionProcess::Agitated { .. }))
        .take(2)
        .map(|r| r.key.clone())
        .collect();
    assert_eq!(methods.len(), 2);
    let first = app
        .world()
        .resource::<ChemDb>()
        .reactions
        .restore_activation(&methods[..1]);
    let second = app
        .world()
        .resource::<ChemDb>()
        .reactions
        .restore_activation(&methods[1..]);
    let expected: Vec<_> = first.reactions().chain(second.reactions()).collect();
    let mut source = Container::new(ContainerKind::LargeBeaker);
    let water = app.world().resource::<ChemDb>().reagent("water");
    let _ = source.solution.add(water, Units::whole(5));
    let source = app
        .world_mut()
        .spawn((source, LoadedBy(vec![other]), BenchAgitation(second)))
        .id();
    let destination = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::LargeBeaker),
            LoadedBy(vec![actor]),
            BenchAgitation(first),
        ))
        .id();
    for _ in 0..2 {
        assert!(transfer(app.world_mut(), source, destination, |from, to| {
            from.transfer_to(to, Units::ONE)
        })
        .is_positive());
    }
    let active = &app.world().get::<BenchAgitation>(destination).unwrap().0;
    assert_eq!(active.reactions().count(), 2);
    for id in expected {
        assert!(active.contains(id));
    }
    assert_eq!(
        app.world().get::<LoadedBy>(destination).unwrap().0,
        vec![actor, other]
    );
}

#[test]
fn feeding_over_the_catalyst_bed_reacts_without_the_catalyst_entering_the_batch() {
    let (mut app, bench, actor) = app();
    let db = app.world().resource::<ChemDb>();
    let (carbon, fluorine, sugar) = (
        db.reagent("carbon"),
        db.reagent("fluorine"),
        db.reagent("sugar"),
    );
    let (copper, helbital) = (db.reagent("copper"), db.reagent("helbital"));
    let water = db.reagent("water");
    let feed = vessel(&mut app, bench, BenchSocket::FeedA, "carbon", 5.0);
    for id in [fluorine, sugar] {
        let _ = app
            .world_mut()
            .get_mut::<Container>(feed)
            .unwrap()
            .solution
            .add_profiled(id, Units::whole(5), 0.8, 7.0);
    }
    let reaction = vessel(&mut app, bench, BenchSocket::Reaction, "water", 0.0);
    let mut source = Container::new(ContainerKind::Beaker);
    let _ = source
        .solution
        .add_profiled(copper, Units::whole(2), 0.8, 7.0);
    let _ = source.solution.add(water, Units::ONE);
    let source = app
        .world_mut()
        .spawn((
            source,
            InventorySlot {
                owner: actor,
                slot: CarrySlot::Pack(0),
            },
        ))
        .id();
    send(
        &mut app,
        bench,
        ClientId::Server,
        1,
        BenchAction::PourReagent {
            socket: BenchSocket::Catalyst,
            source,
            reagent: copper,
            amount: Units::whole(2),
        },
    );
    let bed = socket_item(app.world_mut(), bench, BenchSocket::Catalyst).unwrap();
    assert_eq!(
        app.world()
            .get::<Container>(bed)
            .unwrap()
            .solution
            .volume_of(copper),
        Units::whole(2)
    );
    assert_eq!(
        app.world()
            .get::<Container>(bed)
            .unwrap()
            .solution
            .volume_of(water),
        Units::ZERO
    );
    assert_eq!(
        app.world()
            .get::<Container>(source)
            .unwrap()
            .solution
            .volume_of(water),
        Units::ONE
    );
    send(
        &mut app,
        bench,
        ClientId::Server,
        2,
        BenchAction::Feed {
            index: 0,
            running: true,
            rate: 2.0,
            target: None,
        },
    );
    advance(&mut app, 200);

    let made = app
        .world()
        .get::<Container>(reaction)
        .unwrap()
        .solution
        .clone();
    assert!(made.volume_of(helbital).is_positive());
    assert_eq!(made.volume_of(copper), Units::ZERO);
    // Five reaction-units at 1% each wore the copper from 80% to 75%, and
    // the helbital it made could not come out purer than that as it went.
    let worn = app
        .world()
        .get::<Container>(bed)
        .unwrap()
        .solution
        .purity_of(copper);
    assert!((worn - 0.75).abs() < 0.001, "{worn}");
    assert!(made.purity_of(helbital) < 0.8);
    assert!(made.purity_of(helbital) >= worn - 0.001);
    // The feed ran dry long ago and the grace has passed: the bed no longer
    // counts, so ingredients added straight to the reactor just sit there.
    for id in [carbon, fluorine, sugar] {
        let _ = app
            .world_mut()
            .get_mut::<Container>(reaction)
            .unwrap()
            .solution
            .add_profiled(id, Units::whole(3), 0.8, 7.0);
    }
    advance(&mut app, 50);
    assert_eq!(
        app.world()
            .get::<Container>(reaction)
            .unwrap()
            .solution
            .volume_of(carbon),
        Units::whole(3)
    );
    let bed_contents = &app.world().get::<Container>(bed).unwrap();
    assert_eq!(bed_contents.kind, ContainerKind::Beaker);
    assert_eq!(
        bed_contents.solution.volume_of(copper),
        Units::from_f64(2.0)
    );

    send(&mut app, bench, ClientId::Server, 3, BenchAction::Dump);
    assert!(app
        .world()
        .get::<Container>(bed)
        .unwrap()
        .solution
        .is_empty());
}
