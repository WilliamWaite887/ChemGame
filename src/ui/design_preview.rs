//! Opt-in screenshots of production UI builders, using disposable presentation fixtures.
//! Run: cargo test --bin chemgame render_ui_design_previews -- --ignored --nocapture
use super::*;
use bevy::{
    asset::RenderAssetUsages,
    camera::RenderTarget,
    render::{
        render_resource::{Extent3d, PollType, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderDevice,
        view::screenshot::{save_to_disk, Screenshot},
        RenderPlugin,
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use std::path::PathBuf;

#[derive(Component)]
struct Fixture;

pub(crate) fn resources(app: &mut App) {
    if !app.is_plugin_added::<TaskPoolPlugin>() {
        app.add_plugins(MinimalPlugins);
    }
    if !app.world().contains_resource::<AssetServer>() {
        app.add_plugins(AssetPlugin::default());
    }
    if !app.is_plugin_added::<ImagePlugin>() {
        app.add_plugins(ImagePlugin::default());
    }
    if app.world().contains_resource::<Assets<Font>>() {
        app.add_systems(Startup, reference::load_fonts);
    }
    let data = chem_sim::ChemData::from_ron(
        include_str!("../../assets/data/chem.reagents.ron"),
        include_str!("../../assets/data/chem.reactions.ron"),
    )
    .unwrap();
    let mut knowledge = Knowledge::new(&data);
    knowledge.unlock_all(&data);
    let produce: crate::produce::ProduceConfig =
        ron::from_str(include_str!("../../assets/data/station.produce.ron")).unwrap();
    app.insert_resource(ProduceCatalog::from_config(&produce, &data.reagents))
        .insert_resource(ChemDb(data))
        .insert_resource(knowledge)
        .insert_resource(StationData {
            crew: Vec::new(),
            config: ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap(),
        })
        .init_resource::<BookView>()
        .init_resource::<ManualScrolls>()
        .init_resource::<BookIconAssets>()
        .init_resource::<reference::Fonts>()
        .init_resource::<reference::Scrolls>()
        .init_resource::<reference::guide::Readout>()
        .init_resource::<HplcView>()
        .init_resource::<ShopView>()
        .init_resource::<SocialView>()
        .init_resource::<crew_directory::DirectoryState>()
        .init_resource::<LastPanel>()
        .init_resource::<CarriedScroll>()
        .init_resource::<Shift>()
        .init_resource::<RadioLog>()
        .init_resource::<packager::PackagingDraft>()
        .init_resource::<packager::AmountDraft>()
        .init_resource::<crate::recipe_focus::FocusEvaluation>()
        .init_resource::<crate::utility_ai::AidIntakes>()
        .add_systems(
            Update,
            (
                crate::utility_ai::publish_donation_reviews,
                reference::mentor::update,
                crate::recipe_focus::evaluate_local,
                reference::guide::update,
                sync_panel,
                focus_card::patch,
                reference::update_readouts,
                restore_panel_scroll,
                crew_directory::restore_state,
                recipe_book::restore_focus,
            )
                .chain(),
        );
}

/// Opens the production directory in a client that has only public components.
pub(crate) fn open_directory(app: &mut App, department: Department, resident: Option<&str>) {
    app.world_mut().resource_mut::<SocialView>().department = department;
    app.world_mut().resource_mut::<SocialView>().resident = resident.map(str::to_string);
    app.world_mut().spawn((
        LocalPlayer,
        InteractionMode::Social {
            machine: None,
            return_to_book: false,
        },
    ));
}

pub(crate) fn bench_notebook_preview(world: &mut World, mode: InteractionMode, open: bool) {
    let mut book = world.resource_mut::<BookView>();
    book.notebook.tab = reference::Tab::Guide;
    book.notebook.drawer = open.then_some(mode);
}

pub(crate) fn bench_beaker_previews(app: &mut App) {
    app.add_systems(Update, animate_beaker_previews.after(crate::bench::ui::BenchUiUpdate));
}

pub(crate) fn assert_visible_notebook_action(world: &mut World) {
    let bounds = |node: &ComputedNode, transform: &UiGlobalTransform| {
        Rect::from_center_size(transform.translation, node.size())
    };
    let (node, transform) = world.query_filtered::<(&ComputedNode, &UiGlobalTransform), With<reference::NotebookScroll>>()
        .single(world).expect("one notebook page");
    let pane = bounds(node, transform);
    let (node, transform) = world.query_filtered::<(&ComputedNode, &UiGlobalTransform), With<reference::NextAction>>()
        .single(world).expect("one next action");
    let action = bounds(node, transform);
    assert!(action.width() > 0.0 && action.height() > 0.0
        && action.min.cmpge(pane.min - Vec2::ONE).all()
        && action.max.cmple(pane.max + Vec2::ONE).all(),
        "next action {action:?} is clipped by notebook page {pane:?}");
}

fn request(world: &mut World, name: &str, role: &str, seconds: f32) -> Entity {
    let reagent = world.resource::<ChemDb>().reagent("dylovene");
    world
        .spawn((
            Fixture,
            CrewMember {
                name: name.into(),
                role: role.into(),
            },
            Order {
                reagent,
                specific: false,
                minimum_purity: 0.0,
                amount: Units::whole(20),
                plea: String::new(),
                patience: 240.0,
                waited: 240.0 - seconds,
                remedy: Some(crate::orders::Remedy::Treat(crate::orders::Need::Poisoning)),
                preferred_form: None,
            },
            crate::order_intake::AcceptedOrder { sequence: 1 },
        ))
        .id()
}

/// Something in each kind of carried slot, for a machine panel's carried row
/// and the hotbar: a metal mix in the active right hand, a labelled antitoxin
/// in the left, water and an empty beaker in the pack.
fn carried(world: &mut World, player: Entity) {
    let db = world.resource::<ChemDb>();
    let mut held = Container::new(ContainerKind::Beaker);
    for reagent in ["sodium", "lithium", "mercury", "lead"] {
        assert_eq!(
            held.solution.add(db.reagent(reagent), Units::whole(10)),
            Units::ZERO
        );
    }
    let mut antitoxin = Container::new(ContainerKind::LargeBeaker);
    assert_eq!(
        antitoxin
            .solution
            .add(db.reagent("dylovene"), Units::whole(60)),
        Units::ZERO
    );
    let mut water = Container::new(ContainerKind::LargeBeaker);
    assert_eq!(
        water.solution.add(db.reagent("water"), Units::whole(25)),
        Units::ZERO
    );
    world
        .entity_mut(player)
        .insert(crate::containers::ActiveHand(Hand::Right));
    for (slot, container) in [
        (CarrySlot::Hand(Hand::Right), held),
        (CarrySlot::Hand(Hand::Left), antitoxin),
        (CarrySlot::Pack(1), water),
        (CarrySlot::Pack(2), Container::new(ContainerKind::Beaker)),
    ] {
        let item = world
            .spawn((
                Fixture,
                InventorySlot {
                    owner: player,
                    slot,
                },
                container,
            ))
            .id();
        if slot == CarrySlot::Hand(Hand::Left) {
            world
                .entity_mut(item)
                .insert(crate::labels::Label("Dylovene batch".into()));
        }
    }
}

fn show_notebook_order(world: &mut World, entity: Entity) {
    let sequence = world.get::<crate::order_intake::AcceptedOrder>(entity).unwrap().sequence;
    let mut book = world.resource_mut::<BookView>();
    book.focused_order = Some(entity);
    book.notebook.tab = reference::Tab::Orders;
    book.notebook.order = Some(reference::guide::OrderKey { entity, sequence });
}

fn medical_intake_fixture(world: &mut World, player: Entity, case: &str) {
    use crate::utility_ai::{
        AidState, PublicAidStatus, PublicDepartmentStatus, StockLevel, StockReading,
    };
    let state = match case {
        "medical-intake-assessment" | "medical-intake-busy" => Some(AidState::AwaitingAssessment),
        "medical-intake-stored" => Some(AidState::Stored),
        _ => None,
    };
    let intake = world
        .spawn((
            Fixture,
            Machine::new(MachineKind::SupplyIntake),
            crate::machines::IntakeDepartment(Department::Medical),
        ))
        .id();
    world.entity_mut(player).insert((
        InteractionMode::UsingMachine(intake),
        crate::containers::ActiveHand(Hand::Right),
    ));
    // A full box is the layout's worst case; the unlabelled case shows one
    // bottle with a problem; the busy case is a box that was sent.
    let loaded = match case {
        "medical-intake" => crate::machines::DONATION_BOX_CAPACITY,
        "medical-intake-unlabelled" => 1,
        _ => 0,
    };
    for _ in 0..loaded {
        let mut medicine = Container::new(ContainerKind::Bottle);
        assert_eq!(
            medicine.solution.add(
                world.resource::<ChemDb>().reagent("kelotane"),
                Units::whole(30)
            ),
            Units::ZERO
        );
        let item = world
            .spawn((Fixture, medicine, crate::containers::Stored(intake)))
            .id();
        if case != "medical-intake-unlabelled" {
            world.entity_mut(item).insert(crate::labels::Label(
                "Kelotane / burn medicine for Medical".into(),
            ));
        }
    }
    // A donation awaiting assessment is a sent box.
    let sent = match case {
        "medical-intake-assessment" => 1,
        "medical-intake-busy" => crate::machines::DONATION_BOX_CAPACITY,
        _ => 0,
    };
    if sent > 0 {
        world
            .entity_mut(intake)
            .insert(crate::machines::DonationSealed(vec![
                "Kelotane / burn medicine for Medical".into();
                sent
            ]));
    }
    let stored = state == Some(AidState::Stored);
    world.spawn((
        Fixture,
        PublicDepartmentStatus::empty(Department::Medical),
        PublicAidStatus {
            department: Department::Medical,
            state,
            claimed_label: state.map(|_| "Kelotane / burn medicine for Medical".into()),
            notice: None,
            stock: [
                (
                    "Burns",
                    if stored { 68 } else { 38 },
                    if stored { 13 } else { 7 },
                    3,
                    if state == Some(AidState::AwaitingAssessment) {
                        30
                    } else {
                        0
                    },
                    true,
                ),
                ("Trauma", 8, 1, 3, 0, true),
                ("Poison", 3, 0, 3, 0, true),
                ("Breathing", 0, 0, 0, 30, false),
                ("Concussion", 10, 2, 0, 0, false),
            ]
            .into_iter()
            .map(
                |(injury, remaining, doses, partial, incoming, shared)| StockReading {
                    injury: injury.into(),
                    level: StockLevel::from_doses(doses),
                    doses,
                    remaining: Units::whole(remaining),
                    partial: Units::whole(partial),
                    incoming: Units::whole(incoming),
                    shared,
                    ..Default::default()
                },
            )
            .collect(),
        },
    ));
    if state.is_some() {
        // Include real routine radio cards to catch overlays hiding stock rows.
        let entries = [
            RadioEntry::new(
                RadioChannel::Bridge,
                "Station briefing: Breach drill on deck two. Asphyxiation cases may be worse.",
            ),
            RadioEntry::new(RadioChannel::Medical, "Stored: Mannitol."),
            RadioEntry::new(RadioChannel::Medical, "Awaiting assessment: Kelotane."),
        ];
        let items: Vec<_> = entries.into_iter().map(DispatchItem::new).collect();
        let feed = RadioFeed {
            lines: vec![0, 0, 0],
            missed: 0,
        };
        spawn_radio_feed(&mut world.commands(), &items, feed, KeyCode::KeyR);
        world.flush();
        let roots: Vec<_> = world
            .query_filtered::<Entity, With<RadioFeed>>()
            .iter(world)
            .collect();
        for root in roots {
            world.entity_mut(root).insert(Fixture);
        }
    }
}

pub(super) fn prepare(app: &mut App, case: &str) {
    let world = app.world_mut();
    let old: Vec<_> = world
        .query_filtered::<Entity, With<Fixture>>()
        .iter(world)
        .collect();
    for entity in old {
        world.despawn(entity);
    }
    *world.resource_mut::<LastPanel>() = default();
    *world.resource_mut::<BookView>() = default();
    *world.resource_mut::<ManualScrolls>() = default();
    *world.resource_mut::<reference::Scrolls>() = default();
    *world.resource_mut::<ShopView>() = default();
    *world.resource_mut::<SocialView>() = default();
    *world.resource_mut::<Shift>() = default();
    let db = world.resource::<ChemDb>();
    let mut knowledge = Knowledge::new(&db.0);
    if !matches!(
        case,
        "mixing-start" | "mixing-unknown-order" | "mixing-botany-pests" | "mixing-botany-allergy"
    ) && !case.starts_with("recipe-copy-")
        && !case.starts_with("manual-")
    {
        knowledge.unlock_all(&db.0);
    }
    if matches!(
        case,
        "chemmaster-mastery"
            | "chemmaster-mastery-filters"
            | "manual-mastery"
            | "manual-mastery-order"
    ) {
        for (key, orders) in [("bicaridine", 5), ("kelotane", 2)] {
            knowledge.learn(db.reactions.find(key).unwrap().id);
            knowledge.mastery.made_recipes.insert(key.into());
            for _ in 0..orders {
                knowledge.credit_mastery(
                    db,
                    [db.reagent(key)],
                    crate::knowledge::mastery::Contribution::Order,
                );
            }
        }
    }
    world.insert_resource(knowledge);
    if matches!(
        case,
        "chemmaster-mastery" | "chemmaster-mastery-filters" | "manual-mastery-order"
    ) {
        let customer = request(world, "Dr. Vance", "Medical", 190.0);
        let bicaridine = world.resource::<ChemDb>().reagent("bicaridine");
        let mut order = world.get_mut::<Order>(customer).unwrap();
        order.reagent = bicaridine;
        order.specific = true;
        order.minimum_purity = 0.8;
        order.remedy = None;
        world.resource_mut::<BookView>().focused_order = Some(customer);
    }
    world.remove_resource::<Campaign>();
    world.remove_resource::<crate::security_case::SecurityCaseSummary>();
    world.remove_resource::<NewSoloCareer>();
    if world.contains_resource::<crate::local_input::ActionWheelState>() {
        crate::local_input::set_design_preview(world, None);
    }
    let player = world
        .spawn((Fixture, LocalPlayer, InteractionMode::Roaming))
        .id();
    match case {
        "security-analysis" | "security-analysis-print" => {
            use crate::analysis_reports::{AnalysisOrder, AnalysisReport, AnalyzerSnapshot, SampleId};
            use reference::guide::{Method, OrderGoal, OrderKey};

            let officer = request(world, "Officer Bex", "Security", 240.0);
            {
                let mut order = world.get_mut::<Order>(officer).unwrap();
                order.remedy = Some(crate::orders::Remedy::Analysis);
                order.amount = Units::ONE;
            }
            let sample = SampleId(71);
            world.entity_mut(officer).insert(AnalysisOrder {
                sequence: 1,
                sample,
                returned: false,
            });
            let analyzer = world.spawn((Fixture, Machine::new(MachineKind::Analyzer))).id();
            let mut bottle = Container::new(ContainerKind::Bottle);
            let db = world.resource::<ChemDb>();
            let _ = bottle.solution.add(db.reagent("water"), Units::whole(10));
            let report = (case == "security-analysis-print")
                .then(|| AnalysisReport::measure(&bottle.solution, db, sample.0, 1.0, None));
            let item = world.spawn((Fixture, bottle, sample, InSlot(analyzer))).id();
            if let Some(report) = report {
                world.entity_mut(analyzer).insert(AnalyzerSnapshot { item, report });
            }
            world.entity_mut(player).insert(InteractionMode::UsingMachine(analyzer));
            world.resource_mut::<BookView>().notebook.goal = Some(OrderGoal {
                key: OrderKey { entity: officer, sequence: 1 },
                method: Method::Analysis,
                amount: Units::ONE,
            });
        }
        "analyzer-empty" | "analyzer-mixed" | "analyzer-completed" => {
            use crate::analysis_reports::{AnalysisReport, AnalyzerSnapshot};
            let analyzer = world.spawn((Fixture, Machine::new(MachineKind::Analyzer))).id();
            world.entity_mut(player).insert(InteractionMode::UsingMachine(analyzer));
            if case != "analyzer-empty" {
                let db = world.resource::<ChemDb>();
                let reagent = db.reagent("kelotane");
                let mut sample = Container::new(ContainerKind::LargeBeaker);
                let _ = sample.solution.add_profiled(reagent, Units::whole(20), 0.80, 7.0);
                let _ = sample.solution.add(db.reagent("water"), Units::whole(20));
                let report = AnalysisReport::measure(&sample.solution, db, 42, 1.0, None);
                let last = (case == "analyzer-completed").then(|| {
                    let pass = crate::machines::hplc::pass(db, &sample.solution, reagent).unwrap();
                    sample.solution = pass.product;
                    pass.report
                });
                let item = world.spawn((Fixture, sample, InSlot(analyzer))).id();
                world.entity_mut(analyzer).insert(AnalyzerSnapshot { item, report });
                if let Some(last) = last {
                    world.entity_mut(analyzer).insert(last);
                }
                world.resource_mut::<HplcView>().selected = Some((item, reagent));
            }
        }
        "mentor-offer" | "mentor-choices" | "mentor-walking" | "mentor-pours"
        | "mentor-packager" | "mentor-intake" => {
            mentor_fixture(world, player, case);
        }
        "medical-comparison" => {
            let accepted = request(world, "Dr. Vance", "Medical", 240.0);
            let kelotane = world.resource::<ChemDb>().reagent("kelotane");
            let mut order = world.get_mut::<Order>(accepted).unwrap();
            order.reagent = kelotane;
            order.amount = Units::whole(30);
            order.plea = "We need more burn medicine for Medical's shelf.".into();
            order.remedy = Some(crate::orders::Remedy::Stock(crate::orders::Need::Burns));
            world.resource_mut::<BookView>().focused_order = Some(accepted);
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
        }
        case if case.starts_with("medical-intake") => medical_intake_fixture(world, player, case),
        "menus" | "backpack" => {
            if case == "backpack" {
                // A tool, a labelled bottle, an empty cell, and plain glass:
                // every way a pack tile can look.
                let in_pack = |slot| InventorySlot {
                    owner: player,
                    slot: CarrySlot::Pack(slot),
                };
                let db = world.resource::<ChemDb>();
                let mut bottle = Container::new(ContainerKind::Bottle);
                assert_eq!(
                    bottle
                        .solution
                        .add(db.reagent("dylovene"), Units::whole(20)),
                    Units::ZERO
                );
                let mut water = Container::new(ContainerKind::LargeBeaker);
                assert_eq!(
                    water.solution.add(db.reagent("water"), Units::whole(25)),
                    Units::ZERO
                );
                world.spawn((
                    Fixture,
                    in_pack(0),
                    Interactable::new("Wrench"),
                    crate::combat::MeleeWeapon(crate::combat::MeleeKind::Wrench),
                ));
                world.spawn((
                    Fixture,
                    in_pack(1),
                    bottle,
                    crate::labels::Label("Dylovene batch".into()),
                ));
                world.spawn((Fixture, in_pack(3), water));
            }
            crate::local_input::set_design_preview(world, Some(case == "backpack"));
        }
        "hotbar" => carried(world, player),
        case if case.starts_with("crew-") => directory_fixture(world, player, case),
        "standing-board"
        | "medical-shop"
        | "security-shop"
        | "botany-shop"
        | "engineering-shop"
        | "engineering-tools-shop"
        | "cargo-shop"
        | "service-shop"
        | "underworld-shop" => {
            let board = world
                .spawn((Fixture, Machine::new(MachineKind::StandingBoard)))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(board));
            let mut campaign =
                Campaign::new(crate::arc::AntagId::Spy, crate::arc::Mode::Chemist, 1);
            let arc = campaign
                .active_by_antag_mut(crate::arc::AntagId::Spy)
                .unwrap();
            arc.reveal = Reveal::Suspected;
            arc.lifecycle = crate::arc::ArcLifecycle::Module;
            world.insert_resource(campaign);
            world.insert_resource(crate::security_case::SecurityCaseSummary {
                text: "EVIDENCE / CARGO RECEIVING\nA seal discrepancy needs investigation. Compare the sample at the HPLC, then bring the printed report to Security.\n\nKeep the sample labelled until the chain of custody is verified.".into(),
                ..default()
            });
            let tab = match case {
                "botany-shop" => ShopTab::Department(Department::Botany),
                "engineering-shop" | "engineering-tools-shop" => {
                    ShopTab::Department(Department::Engineering)
                }
                "security-shop" => ShopTab::Department(Department::Security),
                "cargo-shop" => ShopTab::Department(Department::Cargo),
                "service-shop" => ShopTab::Department(Department::Service),
                "underworld-shop" => {
                    world.resource_mut::<Shift>().underworld_menu =
                        vec![crate::orders::UnderworldItem {
                            offer: 0,
                            label: "Discreet chemical sample".into(),
                            amounts: (10, 20),
                            price: 40,
                            available: true,
                        }];
                    ShopTab::Underworld
                }
                _ => ShopTab::default(),
            };
            world.resource_mut::<ShopView>().tab = tab;
        }
        "locker" | "locker-full" | "locker-empty" | "mailbox" | "mailbox-empty" => {
            let locker = world
                .spawn((
                    Fixture,
                    Machine::new(if case.starts_with("mailbox") {
                        MachineKind::Mailbox
                    } else {
                        MachineKind::Locker
                    }),
                ))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(locker));
            let count = match case {
                "locker-empty" | "mailbox-empty" => 0,
                "locker-full" => LOCKER_CAPACITY,
                _ => 6,
            };
            for index in 0..count {
                let names = [
                    "Antitoxin sample",
                    "Pressure Sprayer",
                    "Aloe harvest for Medical",
                    "Reserved glassware for Cargo Receiving",
                    "Wrench",
                    "Overclock Coil",
                ];
                let entity = world
                    .spawn((
                        Fixture,
                        Stored(locker),
                        Interactable::new(names[index % names.len()]),
                    ))
                    .id();
                match index % 6 {
                    0 => {
                        let reagent = world.resource::<ChemDb>().reagent("dylovene");
                        let mut container = Container::new(ContainerKind::Beaker);
                        let _ = container.solution.add(reagent, Units::whole(20));
                        world
                            .entity_mut(entity)
                            .insert((container, crate::containers::LoadedBy(vec![player])));
                    }
                    1 => {
                        world
                            .entity_mut(entity)
                            .insert(Container::new(ContainerKind::PressureSprayer));
                    }
                    2 => {
                        let aloe = world
                            .resource::<ProduceCatalog>()
                            .iter()
                            .find(|kind| kind.name == "Aloe")
                            .unwrap()
                            .id;
                        world
                            .entity_mut(entity)
                            .insert(crate::produce::Produce(
                                aloe,
                                crate::produce::CropQuality::Prime,
                            ));
                    }
                    3 => {
                        world.entity_mut(entity).insert((
                            Container::new(ContainerKind::LargeBeaker),
                            crate::labels::Label(format!("Reserved glassware {index}")),
                        ));
                    }
                    4 => {
                        world
                            .entity_mut(entity)
                            .insert(crate::combat::MeleeWeapon(crate::combat::MeleeKind::Wrench));
                    }
                    _ => {
                        world
                            .entity_mut(entity)
                            .insert(crate::machines::Overclock { charges: 2 });
                    }
                }
            }
        }
        "packager" | "packager-empty" | "packager-water-gun" => {
            let mut buffer = crate::machines::Buffer(chem_sim::Solution::new(
                ContainerKind::LargeBeaker.capacity(),
            ));
            if case != "packager-empty" {
                let db = world.resource::<ChemDb>();
                let _ = buffer.0.add(db.reagent("kelotane"), Units::whole(62));
                let _ = buffer.0.add(db.reagent("water"), Units::whole(18));
            }
            let machine = world
                .spawn((
                    Fixture,
                    Machine::new(MachineKind::Packager),
                    buffer,
                    crate::machines::ContainerStock::starting(),
                ))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(machine));
            let mut draft = packager::PackagingDraft {
                machine: Some(machine),
                ..default()
            };
            if case == "packager" {
                let mut beaker = Container::new(ContainerKind::LargeBeaker);
                let _ = beaker.solution.add(
                    world.resource::<ChemDb>().reagent("kelotane"),
                    Units::whole(40),
                );
                world.spawn((Fixture, beaker, InSlot(machine)));
            }
            if case == "packager-water-gun" {
                let mut gun = Container::new(ContainerKind::WaterGun);
                let _ = gun.solution.add(
                    world.resource::<ChemDb>().reagent("water"),
                    Units::whole(12),
                );
                world.spawn((Fixture, gun, InSlot(machine)));
                // A charge with no explosive, and a restock bar open.
                draft.kind = ContainerKind::ChemicalCharge5;
                draft.restock = Some(packager::RestockDraft {
                    form: ContainerKind::SprayBottle,
                    text: "12".into(),
                    cursor: 2,
                    editing: false,
                });
            }
            *world.resource_mut::<packager::PackagingDraft>() = draft;
            carried(world, player);
        }
        "grinder" | "grinder-full" | "grinder-empty" => {
            let catalog = world.resource::<ProduceCatalog>();
            let crops: Vec<_> = match case {
                // Ambrosia x2, aloe x2, poppy.
                "grinder" => catalog.iter().take(3).flat_map(|kind| {
                    std::iter::repeat_n((kind.id, kind.name.clone()), 2 - usize::from(kind.id.0 == 2))
                }).collect(),
                // Every space taken, and a beaker too full for the big ones.
                "grinder-full" => catalog.iter().take(crate::machines::HOPPER_CAPACITY)
                    .map(|kind| (kind.id, kind.name.clone())).collect(),
                _ => Vec::new(),
            };
            let machine = world
                .spawn((Fixture, Machine::new(MachineKind::Grinder)))
                .id();
            // Every grade on show: Botany kept well, kept badly, and bought.
            let grades = [
                crate::produce::CropQuality::Prime,
                crate::produce::CropQuality::Good,
                crate::produce::CropQuality::Poor,
                crate::produce::CropQuality::Fair,
            ];
            for (kind, name) in crops {
                world.spawn((
                    Fixture,
                    Stored(machine),
                    Interactable::new(name),
                    crate::produce::Produce(kind, grades[kind.index() % grades.len()]),
                ));
            }
            if case != "grinder-empty" {
                let db = world.resource::<ChemDb>();
                let (dylovene, fibre) = (db.reagent("dylovene"), db.reagent("plant_fibre"));
                let mut beaker = Container::new(ContainerKind::LargeBeaker);
                let (extract, junk) = if case == "grinder-full" { (48, 32) } else { (24, 16) };
                let _ = beaker.solution.add(dylovene, Units::whole(extract));
                let _ = beaker.solution.add(fibre, Units::whole(junk));
                world.spawn((Fixture, beaker, InSlot(machine)));
            }
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(machine));
        }
        "delivery-window" => {
            let window = world
                .spawn((
                    Fixture,
                    Machine::new(MachineKind::DeliveryWindow),
                    Transform::default(),
                ))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(window));
            let db = world.resource::<ChemDb>();
            let (kelotane, dylovene) = (db.reagent("kelotane"), db.reagent("dylovene"));
            let mut labelled = Container::new(ContainerKind::Bottle);
            assert_eq!(
                labelled.solution.add(kelotane, Units::whole(20)),
                Units::ZERO
            );
            world.spawn((
                Fixture,
                labelled,
                crate::labels::Label("Kelotane for Okafor".into()),
                InSlot(window),
            ));
            let mut plain = Container::new(ContainerKind::Beaker);
            assert_eq!(plain.solution.add(dylovene, Units::whole(10)), Units::ZERO);
            world.spawn((Fixture, plain, crate::containers::InSlotC(window)));
            // One at the hatch waiting to be heard, one waiting on an order.
            world.spawn((
                Fixture,
                CrewMember {
                    name: "Engineer Okafor".into(),
                    role: "Engineering".into(),
                },
                crate::order_intake::AwaitingConversation {
                    id: 3,
                    arrived: true,
                },
                Transform::from_xyz(0.0, 0.93, -1.0),
            ));
            let waiting = request(world, "Grower Chen", "Botany", 140.0);
            world
                .entity_mut(waiting)
                .insert(Transform::from_xyz(-1.5, 0.93, -2.5));
            carried(world, player);
        }
        "chemmaster-mastery" | "chemmaster-mastery-empty" | "chemmaster-mastery-filters" => {
            let mut book = world.resource_mut::<BookView>();
            book.chemmaster.tab = ChemMasterTab::Mastery;
            if case == "chemmaster-mastery-filters" {
                book.chemmaster.search = "kel".into();
                book.chemmaster.category = Some(Category::Burns);
                book.chemmaster.categories_open = true;
            }
            let machine = world
                .spawn((
                    Fixture,
                    Machine::new(MachineKind::ChemMaster5000),
                    DispenseAmount::default(),
                ))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(machine));
            if case != "chemmaster-mastery-empty" {
                world.spawn((
                    Fixture,
                    Container::new(ContainerKind::Beaker),
                    InSlot(machine),
                ));
            }
        }
        "manual-mastery" | "manual-mastery-order" => {
            let recipe = world
                .resource::<ChemDb>()
                .reactions
                .find(if case == "manual-mastery-order" {
                    "bicaridine"
                } else {
                    "kelotane"
                })
                .unwrap()
                .id;
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
            world
                .resource_mut::<BookView>()
                .open_manual_recipe(recipe, None);
        }
        "chemmaster-empty"
        | "mixing-start"
        | "mixing-empty"
        | "mixing-orders"
        | "mixing-order-methods"
        | "mixing-busy"
        | "mixing-unknown-order"
        | "mixing-botany-pests"
        | "mixing-botany-allergy"
        | "mixing-category-picker" => {
            // The rail's showcase: a machine that carries the reference rail.
            let machine = world
                .spawn((Fixture, Machine::new(MachineKind::ChemMaster5000)))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(machine));
            let db = world.resource::<ChemDb>();
            let mannitol = db.reagent("mannitol");
            let recipe = db
                .reactions
                .iter()
                .find(|r| r.products.iter().any(|(id, _)| *id == mannitol))
                .unwrap()
                .id;
            let mut view = world.resource_mut::<BookView>();
            view.rail_recipe = Some(recipe);
            view.rail_category = Some(Category::Trauma);
            view.rail_categories_open = case == "mixing-category-picker";
            if case == "mixing-start" || case == "mixing-category-picker" {
                view.rail_recipe = None;
                view.rail_category = None;
            }
            if case.starts_with("mixing-botany-") {
                view.rail_recipe = None;
                view.rail_category = None;
                for (name, remedy) in [
                    (
                        "Grower Chen",
                        crate::orders::Remedy::Treat(crate::orders::Need::Allergy),
                    ),
                    ("Agronomist Vale", crate::orders::Remedy::Pesticide),
                ] {
                    let accepted = request(world, name, "Botany", 200.0);
                    let reagent = world.resource::<ChemDb>().reagent(remedy.reference());
                    let mut order = world.get_mut::<Order>(accepted).unwrap();
                    order.reagent = reagent;
                    order.remedy = Some(remedy);
                    order.amount = Units::whole(10);
                    if (case == "mixing-botany-pests")
                        == (remedy == crate::orders::Remedy::Pesticide)
                    {
                        show_notebook_order(world, accepted);
                    }
                }
            } else if case == "mixing-unknown-order" {
                view.rail_recipe = None;
                view.rail_category = None;
                let accepted = request(world, "Dr. Vance", "Medical", 200.0);
                let dermaline = world.resource::<ChemDb>().reagent("dermaline");
                let mut order = world.get_mut::<Order>(accepted).unwrap();
                order.reagent = dermaline;
                order.specific = true;
                order.remedy = None;
                show_notebook_order(world, accepted);
            } else if matches!(case, "mixing-orders" | "mixing-busy" | "mixing-order-methods") {
                let mut first = None;
                for (index, (name, role)) in [
                    ("Dr. Vance", "Medical"),
                    ("Grower Chen", "Botany"),
                    ("Engineer Okafor", "Engineering"),
                    ("Warden Bex", "Security"),
                    ("Cook Mira", "Service"),
                    ("Miner Sato", "Cargo"),
                    ("Command Liaison", "Bridge"),
                ]
                .into_iter()
                .take(if case == "mixing-busy" {
                    ORDER_SLOTS
                } else {
                    2
                })
                .enumerate()
                {
                    let accepted = request(world, name, role, 60.0 + index as f32 * 20.0);
                    if index == 0 {
                        first = Some(accepted);
                        let mut order = world.get_mut::<Order>(accepted).unwrap();
                        if case == "mixing-order-methods" {
                            order.preferred_form = Some(ContainerKind::Pill);
                        } else {
                            order.reagent = mannitol;
                            order.remedy = Some(crate::orders::Remedy::Stock(
                                crate::orders::Need::Concussion,
                            ));
                        }
                    }
                }
                let mut view = world.resource_mut::<BookView>();
                view.focused_order = first;
                view.rail_category = None;
                if case == "mixing-orders" {
                    view.notebook.tab = reference::Tab::Orders;
                }
                if case == "mixing-order-methods" {
                    show_notebook_order(world, first.expect("order preview has a requester"));
                }
                carried(world, player);
            }
        }
        "mixing-focus" | "mixing-focus-chain" => {
            let machine = world
                .spawn((Fixture, Machine::new(MachineKind::ChemMaster5000)))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(machine));
            let db = world.resource::<ChemDb>();
            let bicaridine = db.reactions.find("bicaridine").unwrap().id;
            if case == "mixing-focus" {
                let mut a = Container::new(ContainerKind::Beaker);
                let mut b = Container::new(ContainerKind::Beaker);
                assert_eq!(
                    a.solution.add(db.reagent("inaprovaline"), Units::whole(10)),
                    Units::ZERO
                );
                assert_eq!(
                    b.solution.add(db.reagent("carbon"), Units::whole(6)),
                    Units::ZERO
                );
                world.spawn((Fixture, a, InSlot(machine)));
                // The other prepared side waits on the bench beside it.
                world.spawn((Fixture, b, crate::containers::LoadedBy(vec![player])));
            }
            let mut view = world.resource_mut::<BookView>();
            view.recipe_focus.focus(bicaridine);
            if case == "mixing-focus" {
                view.recipe_focus.pin(bicaridine);
            }
            view.rail_category = None;
            view.notebook.tab = reference::Tab::Guide;
            carried(world, player);
        }
        "reaction-chamber" => {
            let chamber = world
                .spawn((
                    Fixture,
                    Machine::new(MachineKind::ReactionChamber),
                    Thermostat::default(),
                ))
                .id();
            world
                .entity_mut(player)
                .insert(InteractionMode::UsingMachine(chamber));
            let mut sample = Container::new(ContainerKind::Beaker);
            let db = world.resource::<ChemDb>();
            assert_eq!(
                sample.solution.add(db.reagent("mercury"), Units::whole(10)),
                Units::ZERO
            );
            assert_eq!(
                sample
                    .solution
                    .add(db.reagent("chlorine"), Units::whole(10)),
                Units::ZERO
            );
            let recipe = db
                .reactions
                .iter()
                .find(|r| {
                    r.products
                        .iter()
                        .any(|(id, _)| *id == db.reagent("calomel"))
                })
                .unwrap()
                .id;
            world.spawn((Fixture, sample, InSlot(chamber)));
            world.resource_mut::<BookView>().rail_recipe = Some(recipe);
            carried(world, player);
        }
        case if case.starts_with("recipe-copy-") => {
            let subject = case
                .strip_prefix("recipe-copy-")
                .unwrap()
                .trim_end_matches("-effects");
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
            if subject == "main" {
                return;
            }
            if subject == "ammonia-list" {
                let mut view = world.resource_mut::<BookView>();
                view.category = BookSection::Heading(Category::Precursors);
                view.filter = BookFilter::Ready;
                return;
            }
            let hint = subject.starts_with("hint-");
            let key = if hint { "bicaridine" } else { subject };
            let reaction = world.resource::<ChemDb>().reactions.find(key).unwrap().id;
            let mut view = world.resource_mut::<BookView>();
            view.open_recipe = Some(reaction);
            view.manual.effects_open = case.ends_with("-effects");
            world.resource_scope(|world, mut knowledge: Mut<Knowledge>| {
                if !hint {
                    knowledge.learn(reaction);
                } else if subject != "hint-poor" {
                    knowledge.award_research(6);
                    let db = world.resource::<ChemDb>();
                    if matches!(subject, "hint-paid" | "hint-final") {
                        assert!(knowledge.buy_hint(db, reaction));
                    }
                    if subject == "hint-final" {
                        assert!(knowledge.buy_hint(db, reaction));
                    }
                }
            });
        }
        "manual-search" => {
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
            world.resource_mut::<BookView>().manual.search = "burns".into();
        }
        case if case.starts_with("manual-stock") => {
            use crate::orders::{Need, Remedy};
            use crate::utility_ai::{PublicAidStatus, PublicDepartmentStatus, StockLevel, StockReading};
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
            // Every lamp state, inbound stock and a standby class.
            let reading = |class, level, remaining: f64, capacity, incoming, later| StockReading {
                injury: crate::utility_ai::supply::class_name(class).into(),
                class: Some(class),
                level,
                doses: crate::utility_ai::supply::stock_portion(class)
                    .map_or(0, |(unit, _)| (remaining / unit.as_f64()) as u32),
                remaining: Units::from_f64(remaining),
                capacity: Units::whole(capacity),
                incoming: Units::whole(incoming),
                room: Units::from_f64(capacity as f64 - remaining - incoming as f64),
                later,
                ..default()
            };
            for (department, stock) in [
                (
                    Department::Medical,
                    vec![
                        reading(Remedy::Stock(Need::Burns), StockLevel::Low, 5.0, 30, 10, false),
                        reading(Remedy::Stock(Need::Bleeding), StockLevel::Stocked, 20.0, 30, 0, false),
                        reading(Remedy::Stock(Need::Poisoning), StockLevel::Out, 2.0, 30, 0, false),
                        reading(Remedy::Stock(Need::Breathing), StockLevel::Low, 5.0, 30, 0, false),
                        reading(Remedy::Stock(Need::Concussion), StockLevel::Stocked, 30.0, 30, 0, false),
                    ],
                ),
                (
                    Department::Botany,
                    vec![
                        reading(Remedy::Fertiliser, StockLevel::Stocked, 17.46, 25, 0, true),
                        reading(Remedy::Sterilant, StockLevel::Stocked, 10.0, 30, 0, true),
                        reading(Remedy::Pesticide, StockLevel::Low, 10.0, 30, 0, false),
                    ],
                ),
            ] {
                world.spawn((
                    Fixture,
                    PublicDepartmentStatus::empty(department),
                    PublicAidStatus {
                        department,
                        state: None,
                        claimed_label: None,
                        notice: None,
                        stock,
                    },
                ));
            }
            let (department, class) = match case {
                "manual-stock-botany" => (Department::Botany, None),
                "manual-stock-pesticide" => (Department::Botany, Some(Remedy::Pesticide)),
                _ => (Department::Medical, None),
            };
            world
                .resource_mut::<BookView>()
                .show_department_stock(Some(department), class);
        }
        "manual-incident" => {
            use crate::arc::{AntagId, CampaignId, Mode};
            use crate::arc::incidents::{Incident, Step, Supply};

            let mut roster = Campaign::new(AntagId::Blob, Mode::Chemist, 0);
            let blob = roster.sole().id;
            let cult = CampaignId(roster.next_id);
            let mut second = Campaign::new(AntagId::Cult, Mode::Chemist, 0).active.remove(0);
            second.id = cult;
            roster.active.push(second);
            roster.next_id += 1;
            roster.remember_incident(AntagId::Blob, blob);
            roster.remember_incident(AntagId::Cult, cult);
            roster.active_by_id_mut(blob).unwrap().incident = Some(Incident {
                clue: "A rubbery sheath protects the living tissue underneath.".into(),
                place: "Lower maintenance under Service, via the south stair".into(),
                step: Step::OpenGrowth,
                confirmed: false,
                progress: None,
                supplies: vec![Supply { key: "space_cleaner".into(), amount: Some(Units::ONE) }],
            });
            roster.active_by_id_mut(cult).unwrap().incident = Some(Incident {
                clue: "The station is collecting reports of strange markings.".into(),
                place: "Standing board and department requests".into(),
                step: Step::FindWard,
                confirmed: false,
                progress: None,
                supplies: Vec::new(),
            });
            world.insert_resource(roster);
            world.entity_mut(player).insert(InteractionMode::ReadingBook(None));
            world.resource_mut::<BookView>().open_incident(blob);
        }
        "recipe-book" | "recipe-book-fertiliser" | "recipe-book-fertiliser-late" => {
            let fertiliser = case.starts_with("recipe-book-fertiliser");
            let order = if fertiliser {
                let remaining = if case == "recipe-book-fertiliser-late" {
                    12.0
                } else {
                    220.0
                };
                let order = request(world, "Grower Chen", "Botany", remaining);
                let ammonia = world.resource::<ChemDb>().reagent("ammonia");
                let mut request = world.get_mut::<Order>(order).unwrap();
                request.reagent = ammonia;
                request.amount = Units::whole(10);
                request.remedy = Some(crate::orders::Remedy::Fertiliser);
                order
            } else {
                request(world, "Dr. Lin", "Medical", 200.0)
            };
            world.resource_mut::<BookView>().focused_order = Some(order);
            world
                .entity_mut(player)
                .insert(InteractionMode::ReadingBook(None));
        }
        "order-hud" | "order-hud-busy" => {
            let count = if case == "order-hud-busy" {
                ORDER_SLOTS
            } else {
                2
            };
            let names = [
                "Dr. Lin",
                "Warden Bex",
                "Tech Lindqvist",
                "Miner Sato",
                "Cook Mira",
                "Agronomist Vale",
                "Command Liaison",
            ];
            for index in 0..count {
                request(
                    world,
                    names[index],
                    Department::ALL[index].label(),
                    24.0 + index as f32 * 41.0,
                );
            }
            world.spawn((
                Fixture,
                crate::rogue_ai::AiRequestCard {
                    seconds: 191,
                    units: 20,
                    reagent: "Space Cleaner".into(),
                },
            ));
        }
        _ => panic!("unknown preview case"),
    }
    let compact = world.get_resource::<UiScale>().is_some_and(|scale| scale.0 > 1.0);
    if compact && (case.starts_with("mixing-") || case == "reaction-chamber") {
        let mode = *world.get::<InteractionMode>(player).unwrap();
        world.resource_mut::<BookView>().notebook.drawer = Some(mode);
    }
}

fn mentor_fixture(world: &mut World, player: Entity, case: &str) {
    use bevy::ecs::system::RunSystemOnce;
    use crate::lab::MachineSpotId;
    use crate::utility_ai::{AidIntakes, PublicAidStatus, StockLevel, StockReading};

    world.init_resource::<NewSoloCareer>();
    world.insert_resource(AidIntakes::default());
    world.spawn((
        Fixture,
        PublicAidStatus {
            department: Department::Medical,
            state: None,
            claimed_label: None,
            stock: vec![StockReading {
                injury: "Burns".into(),
                level: StockLevel::Low,
                doses: 1,
                remaining: crate::utility_ai::medical_stock::DOSE,
                partial: Units::ZERO,
                incoming: Units::ZERO,
                shared: false,
                ..Default::default()
            }],
            notice: None,
        },
    ));
    world.run_system_once(reference::mentor::update).unwrap();
    if case == "mentor-choices" {
        let mode = InteractionMode::ReadingBook(None);
        world.entity_mut(player).insert(mode);
        world.resource_mut::<BookView>().open_guide_in_book(mode);
    } else if case != "mentor-offer" {
        let mut book = world.resource_mut::<BookView>();
        assert!(book.notebook.mentor.start());
        book.notebook.tab = reference::Tab::Guide;
        let kelotane = world.resource::<ChemDb>().reagent("kelotane");
        let machine = match case {
            "mentor-walking" | "mentor-pours" => {
                let machine = world.spawn((Fixture, Machine::new(MachineKind::ChemMaster5000))).id();
                world.spawn((Fixture, Container::new(ContainerKind::Beaker), InSlot(machine)));
                machine
            }
            "mentor-packager" => {
                let mut vessel = chem_sim::Solution::unbounded();
                let _ = vessel.add(kelotane, Units::whole(10));
                let machine = world.spawn((
                    Fixture,
                    Machine::new(MachineKind::Packager),
                    crate::machines::Buffer(vessel),
                    crate::machines::ContainerStock::starting(),
                )).id();
                world.spawn((Fixture, Container::new(ContainerKind::Beaker), InSlot(machine)));
                machine
            }
            "mentor-intake" => {
                let machine = world.spawn((
                    Fixture,
                    Machine::new(MachineKind::SupplyIntake),
                    crate::machines::IntakeDepartment(Department::Medical),
                    MachineSpotId("medical.supply_intake".into()),
                )).id();
                let mut bottle = Container::new(ContainerKind::Bottle);
                let _ = bottle.solution.add(kelotane, Units::whole(10));
                world.spawn((
                    Fixture,
                    bottle,
                    crate::containers::Stored(machine),
                    crate::containers::LoadedBy(vec![player]),
                    crate::labels::Label("Kelotane".into()),
                ));
                machine
            }
            _ => unreachable!("unexpected mentor preview"),
        };
        if case != "mentor-walking" {
            world.entity_mut(player).insert(InteractionMode::UsingMachine(machine));
        }
    }
}

fn directory_fixture(world: &mut World, player: Entity, case: &str) {
    use crate::utility_ai::{
        ConditionReason, DepartmentCondition, PublicActivity, PublicAssignment, PublicCrewStatus,
        PublicDepartmentStatus, PublicWorkPhase, StockLevel, StockReading,
    };
    let department = match case {
        "crew-security" => Department::Security,
        "crew-engineering" => Department::Engineering,
        "crew-cargo" => Department::Cargo,
        "crew-service" => Department::Service,
        "crew-botany" => Department::Botany,
        "crew-bridge" => Department::Bridge,
        _ => Department::Medical,
    };
    world.resource_mut::<SocialView>().department = department;
    world.entity_mut(player).insert(InteractionMode::Social {
        machine: None,
        return_to_book: false,
    });
    for (index, dept) in Department::ALL.into_iter().enumerate() {
        world
            .resource_mut::<Shift>()
            .adjust(dept, [24, -7, 14, 6, 11, 22, 4][index]);
        let names: Vec<_> = dept
            .members()
            .iter()
            .copied()
            .chain(
                crate::crew::fluff::support_crew()
                    .iter()
                    .filter_map(|(name, role)| {
                        (Department::from_role(role) == Some(dept)).then_some(*name)
                    }),
            )
            .collect();
        let empty = case == "crew-empty";
        let task = [
            "Treating a patient",
            "Patrolling the station",
            "Servicing air filtration",
            "Sorting freight",
            "Preparing meals",
            "Harvesting crops",
            "Monitoring station systems",
        ][index];
        if case != "crew-unpublished" {
            world.spawn((
                Fixture,
                PublicDepartmentStatus {
                    department: dept,
                    condition: if empty {
                        DepartmentCondition::OnSchedule
                    } else if dept == Department::Security {
                        DepartmentCondition::Strained
                    } else {
                        DepartmentCondition::Busy
                    },
                    reason: ConditionReason::WorkInProgress {
                        count: if empty { 0 } else { 2 },
                    },
                    workers_present: names.len(),
                    workers_total: names.len(),
                    supply: if dept == Department::Security || dept == Department::Botany {
                        StockLevel::Low
                    } else {
                        StockLevel::Stocked
                    },
                    supply_percent: (dept != Department::Medical)
                        .then_some([78, 15, 64, 91, 55, 24, 86][index]),
                    takes_stock: true,
                },
                crate::utility_ai::PublicAidStatus {
                    department: dept,
                    state: None,
                    claimed_label: None,
                    stock: if dept == Department::Medical {
                        ["Burns", "Trauma", "Poison", "Breathing", "Concussion"]
                            .into_iter()
                            .zip([8, 3, 1, 0, 5])
                            .map(|(injury, doses)| StockReading {
                                injury: injury.into(),
                                level: StockLevel::from_doses(doses),
                                doses,

                                remaining: chem_sim::Units::whole(doses as i32 * 5),
                                partial: chem_sim::Units::ZERO,
                                incoming: chem_sim::Units::ZERO,
                                shared: false,
                                ..Default::default()
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },

                    notice: None,
                },
            ));
        }
        for (person, name) in names.into_iter().enumerate() {
            let mut resident = world.spawn((Fixture, crate::crew::StationResident,
                CrewMember { name: name.into(), role: dept.label().into() },
                PublicCrewStatus { activity: if empty { PublicActivity::OnBreak } else { PublicActivity::Working },
                    visibly_hurt: false,
                    work_animation: None,
                    assignment: (!empty && (person < 2 || case == "crew-busy")).then(|| PublicAssignment {
                        department: dept, task: task.into(), phase: if person == 0 { PublicWorkPhase::Working } else { PublicWorkPhase::Traveling },
                    }),
                },
                ConversationHistory { lines: (0..if case == "crew-popup" { 18 } else { 2 }).map(|i| crate::social::DialogueLine {
                    speaker: name.into(), text: if i % 2 == 0 {
                        "We have been using the shelf stock for routine cases. The next delivery will help keep the department running.".into()
                    } else { "Thanks for bringing that batch over. I will check the label and get it where it is needed.".into() },
                    station_age_seconds: Some(110 + i * 137),
                }).collect() },
            ));
            if dept.members().contains(&name) {
                resident.insert(PublicRelationship::default());
            }
        }
    }
    if case == "crew-popup" {
        world.resource_mut::<SocialView>().resident = Some("Nurse Okonkwo".into());
    }
    if case != "crew-empty" && case != "crew-unpublished" {
        request(world, department.members()[0], department.label(), 155.0);
        let reagent = world.resource::<ChemDb>().reagent("dylovene");
        if let Some(mut order) = world.query::<&mut Order>().iter_mut(world).next() {
            order.reagent = reagent;
            order.plea = "A crew member needs treatment after a workplace accident.".into();
        }
        if case == "crew-busy" {
            for (i, name) in ["Paramedic Hale", "Orderly Imani", "Nurse Okonkwo"]
                .into_iter()
                .enumerate()
            {
                request(world, name, department.label(), 25.0 + i as f32 * 30.0);
            }
        }
    }
}

#[test]
fn directory_activity_does_not_rebuild_an_open_machine_panel() {
    let mut app = App::new();
    resources(&mut app);
    prepare(&mut app, "reaction-chamber");
    let crew = app
        .world_mut()
        .spawn((
            crate::crew::StationResident,
            CrewMember {
                name: "Dr. Vance".into(),
                role: "Medical".into(),
            },
            crate::utility_ai::PublicCrewStatus::default(),
        ))
        .id();
    app.update();
    let before = app
        .world_mut()
        .query_filtered::<Entity, With<PanelRoot>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .get_mut::<crate::utility_ai::PublicCrewStatus>(crew)
        .unwrap()
        .activity = crate::utility_ai::PublicActivity::OnBreak;
    app.update();
    assert_eq!(
        app.world_mut()
            .query_filtered::<Entity, With<PanelRoot>>()
            .single(app.world())
            .unwrap(),
        before
    );
}

#[test]
fn department_tabs_draw_only_the_selected_catalogue_and_reset_scroll() {
    let mut app = App::new();
    resources(&mut app);
    prepare(&mut app, "engineering-shop");
    app.update();
    let texts = |world: &mut World| {
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(texts(app.world_mut()).contains("Syringe Gun"));
    assert!(!texts(app.world_mut()).contains("Grow Aloe"));
    app.world_mut().resource_mut::<CarriedScroll>().0 = vec![90.0];
    app.world_mut().resource_mut::<ShopView>().tab = ShopTab::Department(Department::Botany);
    app.update();
    assert!(texts(app.world_mut()).contains("Grow Aloe"));
    assert!(!texts(app.world_mut()).contains("Syringe Gun"));
    assert!(app.world().resource::<CarriedScroll>().0.is_empty());
    assert!(!texts(app.world_mut()).contains("Underworld"));
    app.world_mut().resource_mut::<Shift>().credits = 7;
    app.update();
    assert!(
        texts(app.world_mut()).contains("7 cr available"),
        "a replicated wallet change must redraw affordability"
    );
    app.world_mut()
        .resource_mut::<Shift>()
        .underworld_menu
        .push(crate::orders::UnderworldItem {
            offer: 0,
            label: "Private parcel".into(),
            amounts: (10, 10),
            price: 40,
            available: true,
        });
    app.update();
    assert!(
        texts(app.world_mut()).contains("Underworld"),
        "a newly unlocked catalogue must appear without reopening the board"
    );
}

#[test]
fn storage_portraits_follow_item_components_in_both_storage_menus() {
    let mut app = App::new();
    resources(&mut app);
    for case in ["locker", "mailbox"] {
        prepare(&mut app, case);
        app.update();
        let items = &app.world().resource::<LastPanel>().0.stored;
        for expected in [
            ItemArt::Container(ContainerKind::Beaker),
            ItemArt::Container(ContainerKind::PressureSprayer),
            ItemArt::Container(ContainerKind::LargeBeaker),
            ItemArt::Melee(crate::combat::MeleeKind::Wrench),
            ItemArt::Overclock,
        ] {
            assert!(
                items.iter().any(|item| item.art == expected),
                "{case}: missing {expected:?}"
            );
        }
        assert!(
            items
                .iter()
                .any(|item| matches!(item.art, ItemArt::Produce(_))),
            "{case}: crop lost its identity"
        );
        let beaker = items
            .iter()
            .find(|item| item.art == ItemArt::Container(ContainerKind::Beaker))
            .unwrap()
            .item;
        app.world_mut().get_mut::<Container>(beaker).unwrap().kind = ContainerKind::Bottle;
        app.update();
        assert!(
            app.world()
                .resource::<LastPanel>()
                .0
                .stored
                .iter()
                .any(|item| item.item == beaker
                    && item.art == ItemArt::Container(ContainerKind::Bottle)),
            "{case}: changing the kind must refresh the portrait"
        );
    }
}

#[test]
fn unavailable_shop_details_remain_reachable_by_controller() {
    let mut app = App::new();
    resources(&mut app);
    prepare(&mut app, "engineering-shop");
    app.world_mut().resource_mut::<Shift>().credits = 0;
    app.update();
    let world = app.world_mut();
    let details: Vec<_> = world
        .query_filtered::<&TooltipSource, With<crate::menu::NavigableTooltip>>()
        .iter(world)
        .map(|source| source.title.as_str())
        .collect();
    assert!(
        details.contains(&"Syringe Gun"),
        "unaffordable items still need readable details"
    );
    assert!(
        details.contains(&"Bench heat plate"),
        "locked upgrades still need readable details"
    );
}

#[test]
fn recipe_matches_keep_their_inset_marker_through_hover() {
    let mut app = App::new();
    resources(&mut app);
    app.add_systems(Update, button_feedback.after(sync_panel));
    prepare(&mut app, "recipe-book");
    app.update();
    let marked: Vec<_> = app
        .world_mut()
        .query_filtered::<&ChildOf, With<OrderMatchOutline>>()
        .iter(app.world())
        .map(|parent| parent.parent())
        .collect();
    assert!(
        marked.len() >= 2,
        "the production page must show several matching recipes"
    );
    for parent in &marked {
        assert!(app.world().get::<BoxShadow>(*parent).is_none());
        app.world_mut()
            .entity_mut(*parent)
            .insert(Interaction::Hovered);
    }
    app.update();
    assert_eq!(
        app.world_mut()
            .query_filtered::<Entity, With<OrderMatchOutline>>()
            .iter(app.world())
            .count(),
        marked.len()
    );
}

#[test]
fn focused_orders_keep_bronze_silver_and_gold_reward_colors_through_hover() {
    for (case, expected_tier, exact_count) in [
        ("recipe-book", Medal::Gold, None),
        ("recipe-book-fertiliser", Medal::Silver, Some(2)),
        ("recipe-book-fertiliser-late", Medal::Bronze, Some(2)),
    ] {
        let mut app = App::new();
        resources(&mut app);
        app.add_systems(Update, button_feedback.after(sync_panel));
        prepare(&mut app, case);
        app.update();
        let world = app.world_mut();
        let shown = world
            .query::<&Text>()
            .iter(world)
            .map(|text| text.0.clone())
            .collect::<Vec<_>>();
        assert!(!shown.iter().any(|text| text.contains("MATCH")), "{case}");
        if case.starts_with("recipe-book-fertiliser") {
            assert!(shown.iter().any(|text| text.contains("Ammonia")), "{case}");
            assert!(
                shown.iter().any(|text| text.contains("Saltpetre")),
                "{case}"
            );
        }
        let badges: Vec<_> = world
            .query::<(&Text, &ChildOf)>()
            .iter(world)
            .filter_map(|(text, parent)| {
                let tier = match text.0.as_str() {
                    "BRONZE" => Medal::Bronze,
                    "SILVER" => Medal::Silver,
                    "GOLD" => Medal::Gold,
                    _ => return None,
                };
                let badge = parent.parent();
                let row = world.get::<ChildOf>(badge).unwrap().parent();
                let card = world.get::<ChildOf>(row).unwrap().parent();
                Some((badge, card, tier))
            })
            .collect();
        let expected_badges = badges
            .iter()
            .filter(|(_, _, tier)| *tier == expected_tier)
            .count();
        if let Some(count) = exact_count {
            assert_eq!(
                expected_badges, count,
                "{case}: both fertilisers must earn {expected_tier:?}"
            );
            assert_eq!(
                badges.len(),
                count,
                "{case}: no other recipes should be rewarded"
            );
        } else {
            assert!(
                expected_badges > 0,
                "{case}: a clean Calomel batch must earn Gold"
            );
        }
        let frames: Vec<_> = world
            .query_filtered::<(Entity, &ChildOf), With<OrderMatchOutline>>()
            .iter(world)
            .map(|(entity, parent)| (entity, parent.parent()))
            .collect();
        assert_eq!(
            frames.len(),
            badges.len(),
            "{case}: every rewarded method needs one contained frame"
        );
        let assert_reward_colors = |world: &World| {
            for (badge, _, tier) in &badges {
                assert_eq!(
                    world.get::<BackgroundColor>(*badge).unwrap().0,
                    tier.color(),
                    "{case}: the {tier:?} reward badge must use its own palette"
                );
            }
            for (frame, card) in &frames {
                let tier = badges
                    .iter()
                    .find(|(_, parent, _)| parent == card)
                    .unwrap()
                    .2;
                assert_eq!(
                    world.get::<BorderColor>(*frame).unwrap(),
                    &BorderColor::all(tier.color()),
                    "{case}: the {tier:?} recipe frame must match its reward badge"
                );
                assert!(world.get::<BoxShadow>(*frame).is_none(), "{case}");
                assert!(world.get::<BoxShadow>(*card).is_none(), "{case}");
            }
        };
        assert_reward_colors(world);
        for (_, card) in &frames {
            world.entity_mut(*card).insert(Interaction::Hovered);
        }
        app.update();
        assert_reward_colors(app.world());
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<OrderMatchOutline>>()
                .iter(app.world())
                .count(),
            frames.len(),
            "{case}: hover must preserve the contained reward frames"
        );
        let world = app.world_mut();
        assert!(
            !world
                .query::<&Text>()
                .iter(world)
                .any(|text| text.0.contains("MATCH")),
            "{case}: hover must not introduce MATCH copy"
        );
    }
}

#[test]
fn completed_antagonists_do_not_leave_a_stood_down_notice() {
    let mut app = App::new();
    resources(&mut app);
    prepare(&mut app, "standing-board");
    app.update();
    let text = |world: &mut World| {
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(text(app.world_mut()).contains("SOMETHING IS ABOARD"));
    app.world_mut()
        .resource_mut::<Campaign>()
        .active_by_antag_mut(crate::arc::AntagId::Spy)
        .unwrap()
        .outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
    app.update();
    let shown = text(app.world_mut());
    assert!(!shown.contains("STOOD DOWN"));
    assert!(!shown.contains("SOMETHING IS ABOARD"));
    assert!(shown.contains("Compare the sample"));
}

#[test]
fn every_order_slot_updates_and_security_holds_keep_the_requirement() {
    let mut app = App::new();
    resources(&mut app);
    app.add_systems(Startup, spawn_order_queue).add_systems(
        Update,
        (
            update_phase_banner,
            update_order_queue,
            update_ai_request_slot,
            fit_order_queue,
        )
            .chain(),
    );
    prepare(&mut app, "order-hud-busy");
    app.update();
    let world = app.world_mut();
    assert_eq!(
        world
            .query::<(&OrderSlot, &Node)>()
            .iter(world)
            .filter(|(_, node)| node.display == Display::Flex)
            .count(),
        ORDER_SLOTS
    );
    let order = world
        .query_filtered::<Entity, With<Order>>()
        .iter(world)
        .next()
        .unwrap();
    world
        .entity_mut(order)
        .insert(crate::security_case::OrderHold(1));
    app.update();
    let world = app.world_mut();
    let texts: Vec<_> = world
        .query::<&Text>()
        .iter(world)
        .map(|t| t.0.as_str())
        .collect();
    assert!(texts.iter().any(|t| t.contains("HOLD")));
    assert!(texts.iter().any(|t| t.contains("Command Liaison")));
    assert!(texts.iter().any(|t| t.contains("20u")));
}

#[test]
#[ignore = "requires a GPU; writes production UI screenshots under target/ui-design-preview"]
fn render_ui_design_previews() {
    let manual_only = std::env::var_os("CHEMGAME_FIELD_MANUAL_PREVIEW").is_some();
    let analyzer_only = std::env::var_os("CHEMGAME_ANALYZER_PREVIEW").is_some();
    // `CHEMGAME_PREVIEW=grinder,locker` renders only cases with those prefixes.
    let only = std::env::var("CHEMGAME_PREVIEW").ok();
    let manual_case = |case: &str| case.starts_with("manual-") || case.starts_with("recipe-");
    let capture = |case: &str| {
        if let Some(only) = &only {
            only.split(',').any(|prefix| case.starts_with(prefix))
        } else if analyzer_only {
            case.starts_with("analyzer-") || case.starts_with("security-analysis")
        } else {
            !manual_only || manual_case(case) || matches!(case, "mixing-order-methods" | "mixing-focus-chain")
        }
    };
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .set(AssetPlugin {
                file_path: format!("{}/assets", env!("CARGO_MANIFEST_DIR")),
                ..default()
            })
            .disable::<WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<bevy::log::LogPlugin>(),
    )
    .insert_resource(ClearColor(Color::srgb(0.13, 0.17, 0.21)))
    .init_state::<AppState>();
    resources(&mut app);
    crate::local_input::install_design_preview(&mut app);
    app.add_systems(
        Startup,
        (spawn_order_queue, bookmarks::spawn_bookmarks, spawn_hotbar, reference::spawn_reminder),
    )
    .add_systems(
        Update,
        (
            button_feedback,
            bookmarks::update_bookmark_keys,
            bookmarks::animate_bookmarks,
            bookmarks::animate_panel_entrance,
            update_phase_banner,
            update_order_queue,
            update_ai_request_slot,
            fit_order_queue,
            animate_beaker_previews,
            update_hotbar,
        )
            .chain(),
    )
    .add_systems(Last, normalize_changed_ui_text);
    app.finish();
    app.cleanup();
    let mut target = Image::new_uninit(
        Extent3d {
            width: 1366,
            height: 768,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    let image = app.world_mut().resource_mut::<Assets<Image>>().add(target);
    let camera = app
        .world_mut()
        .spawn((
            Camera2d,
            IsDefaultUiCamera,
            RenderTarget::Image(image.clone().into()),
        ))
        .id();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/ui-design-preview")
        .join(stamp.to_string());
    std::fs::create_dir_all(&output).unwrap();
    fn frame(app: &mut App) {
        app.update();
        app.world()
            .resource::<RenderDevice>()
            .wgpu_device()
            .poll(PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    fn centered_personnel_popup(app: &mut App, viewport: Vec2) {
        let world = app.world_mut();
        let (node, transform) = world
            .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<crew_directory::PersonnelPopup>>()
            .single(world)
            .expect("the selected crew member has one personnel popup");
        assert!(node.size().min_element() > 0.0);
        assert!(
            transform.translation.distance(viewport * 0.5) <= 1.0,
            "personnel popup moved away from the viewport center: {:?}, viewport {viewport:?}",
            transform.translation
        );
        let bounds = Rect::from_center_size(transform.translation, node.size());
        assert!(
            bounds.min.cmpge(Vec2::ZERO).all() && bounds.max.cmple(viewport + Vec2::ONE).all(),
            "personnel popup is outside the viewport: {bounds:?}"
        );
    }
    fn layout(app: &mut App, case: &str, viewport: Vec2) {
        let world = app.world_mut();
        if case.starts_with("recipe-") || case.starts_with("manual-") {
            let (node, transform) = world
                .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<ManualShell>>()
                .single(world)
                .expect("one Field Manual");
            let shell = Rect::from_center_size(transform.translation, node.size());
            let panes: Vec<_> = world
                .query::<(&ManualPane, &ComputedNode, &UiGlobalTransform)>()
                .iter(world)
                .filter(|(pane, ..)| !matches!(pane, ManualPane::Map(_)))
                .map(|(_, node, transform)| {
                    Rect::from_center_size(transform.translation, node.size())
                })
                .collect();
            assert!(!panes.is_empty(), "{case}: the Manual has no reading pane");
            for pane in panes {
                assert!(
                    pane.height() >= 100.0 && pane.width() >= 190.0,
                    "{case}: too little space for the Field Manual: {pane:?}"
                );
                assert!(
                    pane.min.cmpge(shell.min - Vec2::ONE).all()
                        && pane.max.cmple(shell.max + Vec2::ONE).all(),
                    "{case}: reading pane {pane:?} extends past the Field Manual {shell:?}"
                );
            }
            if case == "manual-incident" {
                let (row, recipe) = world
                    .query::<(&PanelAction, &ComputedNode, &UiGlobalTransform, &ChildOf)>()
                    .iter(world)
                    .find_map(|(action, node, transform, parent)| {
                        matches!(action, PanelAction::OpenIncidentRecipe(..)).then(|| {
                            (parent.parent(), Rect::from_center_size(transform.translation, node.size()))
                        })
                    })
                    .expect("the current incident links to its recipe");
                let card = world.get::<ChildOf>(row).unwrap().parent();
                let card = Rect::from_center_size(
                    world.get::<UiGlobalTransform>(card).unwrap().translation,
                    world.get::<ComputedNode>(card).unwrap().size(),
                );
                assert!(recipe.height() > 0.0 && recipe.min.cmpge(card.min - Vec2::ONE).all()
                    && recipe.max.cmple(card.max + Vec2::ONE).all(), "recipe {recipe:?} overflows {card:?}");
            }
            if case == "recipe-copy-bicaridine" {
                let (pane, transform) = world
                    .query::<(&ManualPane, &ComputedNode, &UiGlobalTransform)>()
                    .iter(world)
                    .find_map(|(pane, node, transform)| {
                        matches!(pane, ManualPane::Recipe(_)).then_some((node, transform))
                    })
                    .expect("the recorded method has a reading pane");
                let bounds = Rect::from_center_size(transform.translation, pane.size());
                let readings: Vec<_> = world
                    .query::<(&Text, &ComputedNode, &UiGlobalTransform)>()
                    .iter(world)
                    .filter(|(text, _, _)| {
                        text.0.starts_with("Dose warning") || text.0.starts_with("Measure ")
                    })
                    .map(|(_, node, transform)| {
                        Rect::from_center_size(transform.translation, node.size())
                    })
                    .collect();
                assert_eq!(readings.len(), 3);
                for reading in readings {
                    assert!(
                        reading.min.cmpge(bounds.min - Vec2::ONE).all()
                            && reading.max.cmple(bounds.max + Vec2::ONE).all(),
                        "{case}: dose warning or quantity is outside the initial recipe view: {reading:?}"
                    );
                }
            }
        }
        if case.starts_with("mentor-") {
            let check_bounds = |node: &ComputedNode, transform: &UiGlobalTransform| {
                let bounds = Rect::from_center_size(transform.translation, node.size());
                assert!(node.size().min_element() > 0.0);
                assert!(bounds.min.cmpge(-Vec2::ONE).all() && bounds.max.cmple(viewport + Vec2::ONE).all(),
                    "{case}: mentor content outside the viewport: {bounds:?}");
            };
            match case {
                "mentor-offer" | "mentor-walking" => {
                    let (node, transform, children) = world.query_filtered::<(&ComputedNode, &UiGlobalTransform, &Children), With<reference::Reminder>>()
                        .single(world).unwrap();
                    check_bounds(node, transform);
                    assert!(children.iter().all(|child| world.get::<Button>(child).is_none()));
                    assert!(children.iter().any(|child| {
                        world.get::<Text>(child).is_some_and(|text| text.starts_with("Open Guide ["))
                    }));
                }
                "mentor-choices" => {
                    for start in [true, false] {
                        let (node, transform) = world.query::<(&PanelAction, &ComputedNode, &UiGlobalTransform)>()
                            .iter(world)
                            .find_map(|(action, node, transform)| {
                                matches!((action, start), (PanelAction::StartMentor, true) | (PanelAction::DismissMentor, false))
                                    .then_some((node, transform))
                            })
                            .expect("mentor choice is present");
                        check_bounds(node, transform);
                    }
                }
                _ => {
                    let (node, transform) = world.query_filtered::<(&ComputedNode, &UiGlobalTransform), With<reference::NextAction>>()
                        .single(world).unwrap();
                    check_bounds(node, transform);
                }
            }
        }
        if matches!(case, "packager" | "security-analysis" | "security-analysis-print" | "analyzer-mixed") {
            let (finish, size, transform) = world
                .query::<(Entity, &PanelAction, &ComputedNode, &UiGlobalTransform)>()
                .iter(world)
                .find_map(|(e, action, size, transform)| {
                    let guided_action = matches!(
                        (case, action),
                        ("packager", PanelAction::FinishPackage)
                            | ("security-analysis", PanelAction::Analyze)
                            | ("security-analysis-print", PanelAction::PrintReport(_))
                            | ("analyzer-mixed", PanelAction::Purify(..))
                    );
                    guided_action.then_some((e, size, transform))
                })
                .unwrap_or_else(|| panic!("{case}: the guided machine action is missing"));
            let bounds = Rect::from_center_size(transform.translation, size.size());
            let mut parent = world.get::<ChildOf>(finish).map(ChildOf::parent);
            while let Some(entity) = parent {
                if let (Some(node), Some(size), Some(transform)) = (
                    world.get::<Node>(entity),
                    world.get::<ComputedNode>(entity),
                    world.get::<UiGlobalTransform>(entity),
                ) {
                    if node.overflow.y == OverflowAxis::Scroll {
                        let clip = Rect::from_center_size(transform.translation, size.size());
                        assert!(bounds.min.y >= clip.min.y - 1.0 && bounds.max.y <= clip.max.y + 1.0, "{case}: the guided action must be visible before scrolling: {bounds:?}, clip {clip:?}");
                        break;
                    }
                }
                parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
            }
        }
        for (image, node, transform) in world
            .query::<(&ImageNode, &ComputedNode, &UiGlobalTransform)>()
            .iter(world)
        {
            if image
                .image
                .path()
                .is_some_and(|path| path.path().starts_with("ui/items"))
            {
                let bounds = Rect::from_center_size(transform.translation, node.size());
                assert!(
                    bounds.min.x >= -1.0 && bounds.max.x <= viewport.x + 1.0,
                    "{case}: item portrait overflows the screen horizontally: {bounds:?}"
                );
            }
        }
        let visible_text = world
            .query::<(&Text, &ComputedNode)>()
            .iter(world)
            .filter(|(text, node)| !text.0.is_empty() && node.size().min_element() > 0.0)
            .count();
        assert!(
            visible_text >= 10,
            "{case}: the production UI has no measured content"
        );
        if case == "manual-mastery-order" {
            assert!(world.query::<&PanelAction>().iter(world).any(|action| matches!(
                action,
                PanelAction::GuideOrder(goal) if matches!(goal.method, reference::guide::Method::Dispense(_))
            )));
        }
        if case.starts_with("mixing-") || case == "chemmaster-empty" || case == "reaction-chamber" {
            let (node, transform) = world
                .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<MachineReferenceRail>>()
                .single(world)
                .unwrap();
            let rail = Rect::from_center_size(transform.translation, node.size());
            assert!(
                rail.min.cmpge(Vec2::ZERO).all() && rail.max.cmple(viewport + Vec2::ONE).all(),
                "{case}: reference outside viewport: {rail:?}"
            );
            let (pane, transform) = world
                .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<reference::NotebookScroll>>()
                .single(world).expect("the notebook has one scrolling page");
            let pane = Rect::from_center_size(transform.translation, pane.size());
            assert!(pane.height() >= 100.0, "{case}: notebook has too little reading space");
            if case.starts_with("mixing-focus") {
                assert_visible_notebook_action(world);
            }
        }
        if case.starts_with("medical-intake") {
            for (_, node, transform) in world
                .query::<(&PanelAction, &ComputedNode, &UiGlobalTransform)>()
                .iter(world)
                .filter(|(action, ..)| {
                    matches!(action, PanelAction::Donate(..) | PanelAction::Close)
                })
            {
                let bounds = Rect::from_center_size(transform.translation, node.size());
                assert!(
                    node.size().min_element() > 0.0
                        && bounds.min.cmpge(Vec2::ZERO).all()
                        && bounds.max.cmple(viewport + Vec2::ONE).all(),
                    "{case}: intake control is outside the viewport: {bounds:?}"
                );
            }
            let (pane, transform) = world
                .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<ScrollPane>>()
                .single(world)
                .expect("the intake has one stock and handoff pane");
            let visible = Rect::from_center_size(transform.translation, pane.size());
            let mut classes = 0;
            for (text, node, transform) in world
                .query::<(&Text, &ComputedNode, &UiGlobalTransform)>()
                .iter(world)
            {
                let class = text.0.strip_suffix(" *").unwrap_or(&text.0);
                let is_class = matches!(
                    class,
                    "Burns" | "Trauma" | "Poison" | "Breathing" | "Concussion"
                );
                if !is_class && !text.0.starts_with("* Shared medicine.") {
                    continue;
                }
                classes += usize::from(is_class);
                let bounds = Rect::from_center_size(transform.translation, node.size());
                assert!(
                    bounds.min.cmpge(visible.min - Vec2::ONE).all()
                        && bounds.max.cmple(visible.max + Vec2::ONE).all(),
                    "{case}: {class} is clipped at this UI scale: {bounds:?}, pane {visible:?}"
                );
            }
            assert_eq!(
                classes, 5,
                "{case}: the intake must show exactly five medicine classes"
            );
        }
        if case.starts_with("crew-") {
            for (key, node) in world
                .query::<(&crew_directory::DirectoryPane, &ComputedNode)>()
                .iter(world)
            {
                if matches!(key, crew_directory::DirectoryPane::Roster(_)) {
                    assert!(
                        (node.size().x * node.inverse_scale_factor() - 256.0).abs() < 1.0,
                        "{case}: the crew roster consumed the operations column"
                    );
                }
            }
            for (action, node, transform) in world
                .query::<(&PanelAction, &ComputedNode, &UiGlobalTransform)>()
                .iter(world)
            {
                if matches!(
                    action,
                    PanelAction::CloseSocial | PanelAction::CloseSocialResident
                ) {
                    let bounds = Rect::from_center_size(transform.translation, node.size());
                    assert!(
                        bounds.min.cmpge(Vec2::ZERO).all()
                            && bounds.max.cmple(viewport + Vec2::ONE).all(),
                        "{case}: a close control is outside the viewport: {bounds:?}"
                    );
                }
            }
        }
        if case == "reaction-chamber" {
            let guidance = world
                .query::<(&Text, &ComputedNode)>()
                .iter(world)
                .find(|(text, _)| text.0.starts_with("Temperature low:"))
                .expect("the real chamber forecast must explain its blocked reaction");
            assert!(
                guidance.1.size().min_element() > 0.0,
                "reaction guidance has no measured space and would render blank"
            );
        }
        if case.starts_with("order-hud") {
            let phase = world
                .query_filtered::<&ChildOf, With<PhaseBanner>>()
                .single(world)
                .unwrap()
                .parent();
            let node = world.get::<ComputedNode>(phase).unwrap();
            let transform = world.get::<UiGlobalTransform>(phase).unwrap();
            let bounds = Rect::from_center_size(transform.translation, node.size());
            assert!(
                bounds.min.x >= 0.0
                    && bounds.min.y >= 0.0
                    && bounds.max.x <= viewport.x + 1.0
                    && bounds.max.y <= viewport.y + 1.0,
                "{case}: full order HUD is outside the viewport: {bounds:?}, viewport {viewport:?}"
            );
        }
    }
    let mut shop_tab_anchor: Option<Vec2> = None;
    for case in [
        "mentor-offer",
        "mentor-choices",
        "mentor-walking",
        "mentor-pours",
        "mentor-packager",
        "mentor-intake",
        "menus",
        "backpack",
        "medical-comparison",
        "medical-intake",
        "medical-intake-empty",
        "medical-intake-unlabelled",
        "medical-intake-assessment",
        "medical-intake-stored",
        "medical-intake-busy",
        "standing-board",
        "medical-shop",
        "security-shop",
        "engineering-shop",
        "engineering-tools-shop",
        "cargo-shop",
        "service-shop",
        "underworld-shop",
        "botany-shop",
        "locker",
        "locker-empty",
        "locker-full",
        "mailbox",
        "mailbox-empty",
        "packager",
        "packager-empty",
        "packager-water-gun",
        "security-analysis",
        "security-analysis-print",
        "analyzer-empty",
        "analyzer-mixed",
        "analyzer-completed",
        "grinder",
        "grinder-full",
        "grinder-empty",
        "order-hud",
        "order-hud-busy",
        "delivery-window",
        "chemmaster-empty",
        "chemmaster-mastery-empty",
        "chemmaster-mastery",
        "chemmaster-mastery-filters",
        "manual-mastery",
        "manual-mastery-order",
        "mixing-start",
        "mixing-empty",
        "mixing-orders",
        "mixing-order-methods",
        "mixing-busy",
        "mixing-unknown-order",
        "mixing-botany-pests",
        "mixing-botany-allergy",
        "mixing-category-picker",
        "mixing-focus",
        "mixing-focus-chain",
        "reaction-chamber",
        "hotbar",
        "recipe-book",
        "recipe-book-fertiliser",
        "recipe-book-fertiliser-late",
        "recipe-copy-main",
        "recipe-copy-ammonia-list",
        "recipe-copy-ammonia",
        "recipe-copy-ammonia-effects",
        "recipe-copy-kelotane-effects",
        "recipe-copy-bicaridine",
        "recipe-copy-dexalin",
        "recipe-copy-phlogiston",
        "recipe-copy-phlogiston-effects",
        "recipe-copy-methamphetamine-effects",
        "recipe-copy-hint-free",
        "recipe-copy-hint-paid",
        "recipe-copy-hint-final",
        "recipe-copy-hint-poor",
        "manual-search",
        "manual-stock",
        "manual-stock-botany",
        "manual-stock-pesticide",
        "manual-incident",
    ] {
        if !capture(case) {
            continue;
        }
        prepare(&mut app, case);
        for _ in 0..25 {
            frame(&mut app);
        }
        if case == "engineering-tools-shop" {
            let world = app.world_mut();
            for mut position in world
                .query_filtered::<&mut ScrollPosition, With<shop::ShopCatalogue>>()
                .iter_mut(world)
            {
                position.y = 100_000.0;
            }
            for _ in 0..3 {
                frame(&mut app);
            }
        }
        if case.starts_with("recipe-copy-") && case.ends_with("-effects") {
            let world = app.world_mut();
            for (pane, mut position) in world
                .query::<(&ManualPane, &mut ScrollPosition)>()
                .iter_mut(world)
            {
                if matches!(pane, ManualPane::Recipe(_)) {
                    position.y = 100_000.0;
                }
            }
            for _ in 0..3 {
                frame(&mut app);
            }
        }
        layout(&mut app, case, Vec2::new(1366.0, 768.0));
        if case.ends_with("-board") || case.ends_with("-shop") {
            // Sweeping across the tabs must not mean re-aiming at each one.
            let world = app.world_mut();
            let tabs: Vec<_> = world
                .query::<(&PanelAction, &UiGlobalTransform)>()
                .iter(world)
                .filter(|(action, _)| matches!(action, PanelAction::ShowShopTab(_)))
                .map(|(_, transform)| transform.translation)
                .collect();
            let first = tabs
                .iter()
                .copied()
                .reduce(|a, b| if (a.y, a.x) <= (b.y, b.x) { a } else { b })
                .expect("the board draws its department tabs");
            let anchor = *shop_tab_anchor.get_or_insert(first);
            assert!(
                first.distance(anchor) < 0.5,
                "{case}: the shop tabs moved when the tab changed: {first:?} vs {anchor:?}"
            );
        }
        let path = output.join(format!("{case}-1366x768.png"));
        app.world_mut()
            .spawn(Screenshot::image(image.clone()))
            .observe(save_to_disk(path.clone()));
        for _ in 0..6 {
            frame(&mut app);
        }
        assert!(
            path.exists(),
            "screenshot did not finish: {}",
            path.display()
        );
    }
    let mut deck = Image::new_uninit(
        Extent3d {
            width: 1280,
            height: 800,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    deck.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    let deck = app.world_mut().resource_mut::<Assets<Image>>().add(deck);
    app.world_mut()
        .entity_mut(camera)
        .insert(RenderTarget::Image(deck.clone().into()));
    for case in [
        "mentor-offer",
        "mentor-choices",
        "mentor-walking",
        "mentor-pours",
        "mentor-packager",
        "mentor-intake",
        "backpack",
        "botany-shop",
        "engineering-shop",
        "security-shop",
        "cargo-shop",
        "service-shop",
        "mailbox",
        "packager",
        "security-analysis",
        "security-analysis-print",
        "analyzer-empty",
        "analyzer-mixed",
        "analyzer-completed",
        "medical-intake-assessment",
        "medical-intake-stored",
        "locker-full",
        "delivery-window",
        "mixing-empty",
        "mixing-busy",
        "mixing-unknown-order",
        "mixing-focus",
        "mixing-focus-chain",
        "reaction-chamber",
        "recipe-book",
        "recipe-book-fertiliser",
        "recipe-book-fertiliser-late",
        "recipe-copy-main",
        "recipe-copy-bicaridine",
        "manual-search",
        "manual-stock",
        "manual-incident",
        "order-hud-busy",
    ] {
        if !capture(case) {
            continue;
        }
        prepare(&mut app, case);
        for _ in 0..12 {
            frame(&mut app);
        }
        layout(&mut app, case, Vec2::new(1280.0, 800.0));
        let path = output.join(format!("{case}-1280x800.png"));
        app.world_mut()
            .spawn(Screenshot::image(deck.clone()))
            .observe(save_to_disk(path.clone()));
        for _ in 0..6 {
            frame(&mut app);
        }
        assert!(path.exists());
    }
    for scale in [1.25, 1.5] {
        app.world_mut().resource_mut::<UiScale>().0 = scale;
        for case in [
            "mentor-offer",
            "mentor-choices",
            "mentor-walking",
            "mentor-pours",
            "mentor-packager",
            "mentor-intake",
            "backpack",
            "menus",
            "medical-comparison",
            "medical-intake",
            "medical-intake-empty",
            "medical-intake-assessment",
            "medical-intake-stored",
            "medical-intake-busy",
            "standing-board",
            "engineering-shop",
            "botany-shop",
            "mailbox",
            "packager",
            "security-analysis",
            "security-analysis-print",
            "locker-full",
            "delivery-window",
            "mixing-busy",
            "mixing-start",
            "mixing-order-methods",
            "mixing-focus-chain",
            "mixing-unknown-order",
            "reaction-chamber",
            "recipe-book-fertiliser",
            "recipe-book-fertiliser-late",
            "recipe-copy-main",
            "recipe-copy-bicaridine",
            "recipe-copy-hint-free",
            "manual-search",
            "manual-stock",
            "manual-stock-pesticide",
            "manual-incident",
            "order-hud-busy",
        ] {
            if !capture(case) {
                continue;
            }
            prepare(&mut app, case);
            for _ in 0..25 {
                frame(&mut app);
            }
            layout(&mut app, case, Vec2::new(1280.0, 800.0));
            let path = output.join(format!("{case}-1280x800-scale{scale}.png"));
            app.world_mut()
                .spawn(Screenshot::image(deck.clone()))
                .observe(save_to_disk(path.clone()));
            for _ in 0..6 {
                frame(&mut app);
            }
            assert!(path.exists());
        }
    }
    if manual_only || analyzer_only {
        println!("Selected UI previews in {}", output.display());
        return;
    }
    for (width, height, scale) in [
        (1366, 768, 1.0),
        (1920, 1080, 1.0),
        (1280, 800, 1.25),
        (1280, 800, 1.5),
    ] {
        app.world_mut().resource_mut::<UiScale>().0 = scale;
        let mut target = Image::new_uninit(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
        let target = app.world_mut().resource_mut::<Assets<Image>>().add(target);
        app.world_mut()
            .entity_mut(camera)
            .insert(RenderTarget::Image(target.clone().into()));
        for case in [
            "crew-medical",
            "crew-security",
            "crew-engineering",
            "crew-cargo",
            "crew-service",
            "crew-botany",
            "crew-bridge",
            "crew-empty",
            "crew-unpublished",
            "crew-popup",
            "crew-busy",
        ] {
            prepare(&mut app, case);
            app.world_mut().resource_mut::<SocialView>().compact = width as f32 / scale < 1200.0;
            for frame_index in 0..18 {
                if case == "crew-popup" {
                    // Force live panel rebuilds and record switches: the popup must
                    // be centered on every rendered frame, including its first.
                    if (4..12).contains(&frame_index) {
                        let world = app.world_mut();
                        for mut status in world
                            .query::<&mut crate::utility_ai::PublicDepartmentStatus>()
                            .iter_mut(world)
                        {
                            if status.department == Department::Medical {
                                status.supply_percent =
                                    Some(if frame_index % 2 == 0 { 23 } else { 78 });
                            }
                        }
                    }
                    if frame_index == 8 || frame_index == 12 {
                        app.world_mut().resource_mut::<SocialView>().resident = Some(
                            if frame_index == 8 {
                                "Dr. Vance"
                            } else {
                                "Nurse Okonkwo"
                            }
                            .into(),
                        );
                    }
                }
                frame(&mut app);
                if case == "crew-popup" {
                    centered_personnel_popup(&mut app, Vec2::new(width as f32, height as f32));
                }
            }
            layout(&mut app, case, Vec2::new(width as f32, height as f32));
            let path = output.join(format!("{case}-{width}x{height}-scale{scale}.png"));
            app.world_mut()
                .spawn(Screenshot::image(target.clone()))
                .observe(save_to_disk(path.clone()));
            for _ in 0..6 {
                frame(&mut app);
            }
            assert!(
                path.exists(),
                "directory screenshot did not finish: {}",
                path.display()
            );
        }
    }
    println!("UI previews: {}", output.display());
}
