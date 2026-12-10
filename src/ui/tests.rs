use super::*;

/// Falsified by a medal on a delivery the counter would refuse, or by
/// tiers that do not climb with standing.
#[test]
fn the_medal_climbs_with_what_the_delivery_earns() {
    use crate::orders::{Outcome, Prediction};
    let medal = |outcome, standing| {
        Medal::of(&Prediction {
            outcome,
            standing,
            credits: 0,
        })
    };
    assert_eq!(medal(Outcome::Impure, 5), Medal::Refused);
    assert_eq!(medal(Outcome::Success, 1), Medal::Bronze);
    assert_eq!(medal(Outcome::Success, 2), Medal::Silver);
    assert_eq!(medal(Outcome::Success, 3), Medal::Silver);
    assert_eq!(medal(Outcome::Success, 4), Medal::Gold);
}

#[test]
fn pressed_slider_tracks_keep_their_authored_dark_background() {
    let track_color = Color::srgb(0.08, 0.09, 0.12);
    let mut app = App::new();
    app.add_systems(Update, button_feedback);
    let slider = app
        .world_mut()
        .spawn((
            Button,
            Interaction::Pressed,
            BackgroundColor(track_color),
            PreserveButtonBackground,
        ))
        .id();
    let ordinary = app
        .world_mut()
        .spawn((Button, Interaction::Pressed, BackgroundColor(BUTTON_IDLE)))
        .id();

    app.update();

    assert_eq!(
        app.world().get::<BackgroundColor>(slider).unwrap().0,
        track_color
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(ordinary).unwrap().0,
        BUTTON_ACTIVE
    );
}

#[test]
fn shared_button_roles_have_distinct_idle_and_hover_feedback() {
    let interactive = [
        ButtonTone::Choice,
        ButtonTone::Primary,
        ButtonTone::Utility,
        ButtonTone::ToggleOn,
        ButtonTone::Caution,
    ];
    let idle = interactive.map(|tone| button_colors(tone, Interaction::None, false).0);

    for (index, tone) in interactive.into_iter().enumerate() {
        assert_ne!(
            idle[index],
            button_colors(tone, Interaction::Hovered, false).0,
            "{tone:?} needs visible hover feedback"
        );
        for other in idle.iter().skip(index + 1) {
            assert_ne!(
                idle[index], *other,
                "button roles must not collapse together"
            );
        }
    }

    assert_eq!(
        button_colors(ButtonTone::Disabled, Interaction::None, false),
        button_colors(ButtonTone::Disabled, Interaction::Hovered, false),
        "disabled controls must not light up as if actionable"
    );
    assert_eq!(
        button_colors(ButtonTone::Choice, Interaction::None, true),
        (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
        "selected choices need a stable authored state"
    );
}

#[derive(Component)]
struct TestButtonAction;

#[test]
fn shared_buttons_ship_with_a_visible_edge_and_semantic_tone() {
    let mut world = World::new();
    let entity = world
        .spawn(styled_button(
            "Analyze",
            TestButtonAction,
            ButtonTone::Primary,
        ))
        .id();

    assert_eq!(world.get::<ButtonTone>(entity), Some(&ButtonTone::Primary));
    assert!(world.get::<BorderColor>(entity).is_some());
    assert_eq!(world.get::<Node>(entity).unwrap().border.bottom, px(2));
}

#[test]
fn analyzer_cells_center_their_text_inside_the_full_row_height() {
    let mut world = World::new();
    let cell = world
        .spawn(hplc_cell("01   Carbon", 250.0, 13.0, TEXT))
        .id();
    let node = world.get::<Node>(cell).unwrap();

    assert_eq!(node.align_self, AlignSelf::Stretch);
    assert_eq!(node.flex_direction, FlexDirection::Column);
    assert_eq!(node.justify_content, JustifyContent::Center);
}

#[test]
fn beaker_fill_uses_a_continuous_full_height_silhouette() {
    let inner_height = 210.0;
    for units in [1, 5, 10, 15, 20, 25, 30] {
        let fill = units as f32 / 100.0;
        let expected = units as f32 * 2.1;
        assert!((beaker_fill_height(fill, inner_height) - expected).abs() < 0.001);
    }
    assert_eq!(beaker_fill_height(-1.0, inner_height), 0.0);
    assert_eq!(beaker_fill_height(2.0, inner_height), inner_height);
}

#[test]
fn social_standing_uses_signed_balances_and_plain_statuses() {
    assert_eq!(signed_standing(12), "+12");
    assert_eq!(signed_standing(0), "0");
    assert_eq!(signed_standing(-12), "-12");
    assert_eq!(standing_label(-12), "Strained");
}

/// Lets a test drive the condition line the way the projection would.
/// Defaults to "nothing published", which is the fresh-join state.
#[derive(Resource, Default)]
struct FixtureStatus(DepartmentStatusSnapshot);

fn spawn_social_screen_fixture(
    mut commands: Commands,
    icons: Res<BookIconAssets>,
    status: Option<Res<FixtureStatus>>,
) {
    let residents = crate::social::RESIDENT_NAMES
        .into_iter()
        .map(|name| ResidentSocialSnapshot {
            name: name.into(),
            department: resident_department(name).unwrap(),
            relationship_tracked: true,
            status: None,
            relationship: PublicRelationship::default(),
            history: ConversationHistory::default(),
            approach: None,
        })
        .collect::<Vec<_>>();
    let fallback = DepartmentStatusSnapshot::default();
    let selected = status.as_ref().map_or(&fallback, |status| &status.0);
    // The rail shows every department. The fixture drives one, so the
    // other six stay unpublished — which also exercises the mixed case a
    // real client sees while the projection is catching up.
    let station = StationStatusSnapshot {
        departments: Department::ALL
            .into_iter()
            .map(|department| {
                let snapshot = match selected.status {
                    Some(public) if public.department == department => selected.clone(),
                    _ => DepartmentStatusSnapshot::default(),
                };
                (department, snapshot)
            })
            .collect(),
        selected: selected.clone(),
    };
    spawn_social_directory(
        &mut commands,
        &SocialView::default(),
        &residents,
        &Shift::default(),
        &icons,
        // This fixture asserts on the finished screen's contents, not on
        // how it arrives, so it starts settled.
        bookmarks::PanelEntrance::settled(),
        &station,
        &[
            DepartmentOrderLine {
                entity: Entity::PLACEHOLDER,
                name: "Dr. Vance".into(),
                stage: OrderStage::Active,
                detail: Some(("Burns on deck two.".into(), "10u Kelotane".into())),
            },
            DepartmentOrderLine {
                entity: Entity::PLACEHOLDER,
                name: "Orderly Pike".into(),
                stage: OrderStage::Waiting,
                detail: None,
            },
            DepartmentOrderLine {
                entity: Entity::PLACEHOLDER,
                name: "Medic Lark".into(),
                stage: OrderStage::Walking,
                detail: None,
            },
        ],
    );
}

#[test]
fn social_screen_uses_a_visible_department_directory_without_secret_labels() {
    let mut app = App::new();
    app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<BookIconAssets>()
        .add_systems(Startup, spawn_social_screen_fixture);
    app.update();

    let mut text = app.world_mut().query::<&Text>();
    let visible = text
        .iter(app.world())
        .map(|text| text.0.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("CREW DIRECTORY"));
    for department in Department::ALL {
        assert!(
            visible.contains(department.label()),
            "{} needs a visible directory label",
            department.label()
        );
    }
    assert!(visible.contains("Dr. Vance"));
    assert!(visible.contains("Nurse Okonkwo"));
    assert!(visible.contains("DEPARTMENT REPUTATION"));
    assert!(visible.contains("Unproven"));
    assert!(visible.contains("MATERIAL RESERVES"));
    assert!(visible.contains("ACTIVE JOBS"));
    assert!(visible.contains("ACTIVE ORDERS"));
    assert!(visible.contains("10u Kelotane"));
    assert!(visible.contains("WAITING AT THE WINDOW"));
    assert!(visible.contains("ON THE WAY"));
    for secret in ["ANTAGONIST", "WARM", "BLUNT", "CAUTIOUS", "EXACTING"] {
        assert!(
            !visible.to_uppercase().contains(secret),
            "the social screen leaked secret state: {secret}"
        );
    }
}

fn crew_menu_text(status: Option<FixtureStatus>) -> String {
    let mut app = App::new();
    app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<BookIconAssets>()
        .add_systems(Startup, spawn_social_screen_fixture);
    if let Some(status) = status {
        app.insert_resource(status);
    }
    app.update();
    let mut text = app.world_mut().query::<&Text>();
    text.iter(app.world())
        .map(|text| text.0.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn department_status(
    condition: crate::utility_ai::DepartmentCondition,
    reason: crate::utility_ai::ConditionReason,
) -> FixtureStatus {
    FixtureStatus(DepartmentStatusSnapshot {
        status: Some(crate::utility_ai::PublicDepartmentStatus {
            department: Department::Medical,
            condition,
            reason,
            workers_present: 2,
            workers_total: 3,
            supply: crate::utility_ai::StockLevel::Stocked,
            supply_percent: Some(84),
            takes_stock: true,
        }),
        aid: None,
    })
}

#[test]
fn a_changing_department_condition_changes_what_the_crew_menu_says() {
    use crate::utility_ai::{ConditionReason, DepartmentCondition};
    let calm = crew_menu_text(Some(department_status(
        DepartmentCondition::OnSchedule,
        ConditionReason::WorkInProgress { count: 0 },
    )));
    assert!(calm.contains("On schedule"), "{calm}");

    let swamped = crew_menu_text(Some(department_status(
        DepartmentCondition::Backlogged,
        ConditionReason::QueuedWork { count: 4 },
    )));
    assert!(swamped.contains("Backlogged"));
    assert!(!swamped.contains("jobs waiting"));
    assert!(!swamped.contains("jobs underway"));
    assert!(!swamped.contains("on duty"));
    assert!(!swamped.contains("On schedule"));
}

#[test]
fn the_directory_rail_doubles_as_the_crew_overview() {
    // The plan forbids a second competing screen, so the overview is the
    // rail: every department is already listed there, and its condition
    // goes beside its standing. One glance says where to go.
    use crate::utility_ai::{ConditionReason, DepartmentCondition};
    let visible = crew_menu_text(Some(department_status(
        DepartmentCondition::Emergency,
        ConditionReason::ActiveIncident { count: 1 },
    )));
    for department in Department::ALL {
        assert!(
            visible.contains(department.label()),
            "{} left the rail",
            department.label(),
        );
    }
    // Medical is the fixture's department, and its condition rides along.
    assert!(visible.contains("Emergency"), "{visible}");
}

#[test]
fn the_crew_menu_shows_its_roster_without_repeating_workload_or_private_scores() {
    use crate::utility_ai::{ConditionReason, DepartmentCondition};
    let visible = crew_menu_text(Some(department_status(
        DepartmentCondition::Strained,
        ConditionReason::AllWorkersEngaged { count: 3 },
    )));
    assert!(visible.contains("DEPARTMENT CREW"));
    assert!(!visible.contains("on duty"));
    for leak in ["SCORE", "UTILITY", "URGENCY", "RESERVATION", "TICKET"] {
        assert!(
            !visible.to_uppercase().contains(leak),
            "the crew menu leaked private AI state: {leak}",
        );
    }
}

#[test]
fn an_unpublished_department_gets_no_invented_condition() {
    // A fresh join has no projection yet. Saying "On schedule" would be
    // asserting a fact the station has not published.
    let visible = crew_menu_text(None);
    assert!(visible.contains("CREW DIRECTORY"));
    assert!(!visible.contains("On schedule"), "{visible}");
    assert!(!visible.contains("Backlogged"));
}

#[test]
fn donated_contents_appear_only_as_the_claim_that_was_written_on_them() {
    // The spoiler boundary: the menu shows what the label said and how far
    // the department has got, never what is actually in the container.
    let visible = crew_menu_text(Some(FixtureStatus(DepartmentStatusSnapshot {
        status: Some(crate::utility_ai::PublicDepartmentStatus {
            department: Department::Medical,
            condition: crate::utility_ai::DepartmentCondition::Busy,
            reason: crate::utility_ai::ConditionReason::WorkInProgress { count: 1 },
            workers_present: 2,
            workers_total: 3,
            supply: crate::utility_ai::StockLevel::Stocked,
            supply_percent: Some(84),
            takes_stock: true,
        }),
        aid: Some(crate::utility_ai::PublicAidStatus {
            department: Department::Medical,
            state: Some(crate::utility_ai::AidState::Accepted),
            claimed_label: Some("saline".into()),
            stock: Vec::new(),

            notice: None,
        }),
    })));
    assert!(visible.contains("Accepted"));
    assert!(visible.contains("saline"));
}

/// The shelf readiness the player stocks against must actually reach the
/// page, including when nothing has been donated yet — "Burns: out" is
/// the line that tells them what to make.
#[test]
fn medical_shelf_readiness_is_shown_per_injury_even_before_a_donation() {
    use crate::utility_ai::{StockLevel, StockReading};
    let visible = crew_menu_text(Some(FixtureStatus(DepartmentStatusSnapshot {
        status: Some(crate::utility_ai::PublicDepartmentStatus {
            department: Department::Medical,
            condition: crate::utility_ai::DepartmentCondition::OnSchedule,
            reason: crate::utility_ai::ConditionReason::WorkInProgress { count: 0 },
            workers_present: 4,
            workers_total: 4,
            supply: crate::utility_ai::StockLevel::Stocked,
            supply_percent: Some(84),
            takes_stock: true,
        }),
        aid: Some(crate::utility_ai::PublicAidStatus {
            department: Department::Medical,
            state: None,
            claimed_label: None,
            stock: vec![
                StockReading {
                    injury: "Burns".into(),
                    doses: 3,
                    level: StockLevel::Stocked,
                    remaining: chem_sim::Units::whole(15),
                    partial: chem_sim::Units::ZERO,
                    incoming: chem_sim::Units::ZERO,
                    shared: false,
                    ..Default::default()
                },
                StockReading {
                    injury: "Poison".into(),
                    doses: 0,
                    level: StockLevel::Out,

                    remaining: chem_sim::Units::ZERO,
                    partial: chem_sim::Units::ZERO,
                    incoming: chem_sim::Units::ZERO,
                    shared: false,
                    ..Default::default()
                },
            ],

            notice: None,
        }),
    })));
    assert!(visible.contains("Burns\n3\ncomplete doses\n15u remaining\nstocked"), "{visible}");
    assert!(visible.contains("Poison\n0\ncomplete doses\n0u remaining\nout"), "{visible}");
}

#[test]
fn a_rebuilt_panel_keeps_its_scroll() {
    let mut app = App::new();
    app.insert_resource(CarriedScroll(vec![120.0]))
        .add_systems(Update, restore_panel_scroll);
    let pane = app
        .world_mut()
        .spawn((ScrollPane, ScrollPosition::default()))
        .id();
    app.world_mut().spawn(PanelRoot).add_child(pane);
    app.update();
    assert_eq!(app.world().get::<ScrollPosition>(pane).unwrap().y, 120.0);
    assert!(app.world().resource::<CarriedScroll>().0.is_empty());
}

#[test]
fn rebuilt_content_scroll_ignores_a_pane_marked_skip_restore() {
    let mut app = App::new();
    app.insert_resource(CarriedScroll(vec![120.0]))
        .add_systems(Update, restore_panel_scroll);
    let guidance = app
        .world_mut()
        .spawn((ScrollPane, SkipScrollRestore, ScrollPosition::default()))
        .id();
    let contents = app
        .world_mut()
        .spawn((ScrollPane, ScrollPosition::default()))
        .id();
    app.world_mut()
        .spawn(PanelRoot)
        .add_children(&[guidance, contents]);
    app.update();
    assert_eq!(app.world().get::<ScrollPosition>(guidance).unwrap().y, 0.0);
    assert_eq!(
        app.world().get::<ScrollPosition>(contents).unwrap().y,
        120.0
    );
}

/// An app that can run `handle_panel_clicks`.
///
/// Every writer in [`PanelMessages`] has to be registered or the system
/// fails parameter validation and panics, whichever button the test
/// actually presses.
fn panel_click_app() -> App {
    let mut app = App::new();
    app.init_resource::<BookView>()
        .init_resource::<packager::PackagingDraft>()
        .init_resource::<packager::AmountDraft>()
        .init_resource::<HplcView>()
        .init_resource::<SocialView>()
        .init_resource::<ShopView>()
        .add_message::<DispenseRequested>()
        .add_message::<AdjustPhRequested>()
        .add_message::<EjectRequested>()
        .add_message::<LoadRequested>()
        .add_message::<TakeRequested>()
        .add_message::<crate::utility_ai::OfferAidRequested>()
        .add_message::<crate::order_intake::OpenOrderConversation>()
        .add_message::<EmptyRequested>()
        .add_message::<PackageRequested>()
        .add_message::<crate::machines::PackagerPourRequested>()
        .add_message::<crate::machines::tanks::TankRequested>()
        .add_message::<AnalyzeRequested>()
        .add_message::<crate::analysis_reports::PrintReportRequested>()
        .add_message::<PurifyRequested>()
        .add_message::<GrindRequested>()
        .add_message::<SetHeaterPower>()
        .add_message::<crate::machines::SetDispenseAmount>()
        .add_message::<ToggleAcceptingOrders>()
        .add_message::<CallItAShift>()
        .add_message::<OpenUpAgain>()
        .add_message::<RequisitionRequested>()
        .add_message::<NpcRequisitionRequested>()
        .add_message::<crate::antagonist::UnderworldPurchaseRequested>()
        .add_message::<MachinePanelRequested>()
        .add_message::<UnlockAllRequested>()
        .add_message::<BuyHintRequested>()
        .add_message::<crate::utility_ai::AnswerApproachRequested>()
        .add_message::<UpgradeDispenserRequested>()
        .add_message::<crate::containers::MoveItemRequested>()
        .add_message::<PlaySfx>()
        .add_systems(Update, handle_panel_clicks);
    app
}

#[test]
fn social_navigation_and_shops_do_not_require_an_open_machine_panel() {
    let mut app = panel_click_app();
    let board = app
        .world_mut()
        .spawn(Machine::new(MachineKind::StandingBoard))
        .id();
    app.world_mut().spawn((
        LocalPlayer,
        InteractionMode::Social {
            machine: None,
            return_to_book: false,
        },
    ));
    app.world_mut().spawn((
        Interaction::Pressed,
        PanelAction::ShowSocialDepartment(Department::Cargo),
    ));
    app.world_mut().spawn((
        Interaction::Pressed,
        PanelAction::Requisition(RequisitionKind::Glassware),
    ));
    app.world_mut().spawn((
        Interaction::Pressed,
        PanelAction::CallItAShift,
        ButtonTone::Disabled,
    ));

    app.update();

    assert_eq!(
        app.world().resource::<SocialView>().department,
        Department::Cargo
    );
    let messages = app.world().resource::<Messages<RequisitionRequested>>();
    let mut cursor = messages.get_cursor();
    let sent: Vec<_> = cursor.read(messages).collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].board, board);
    assert_eq!(sent[0].kind, RequisitionKind::Glassware);
    let messages = app.world().resource::<Messages<CallItAShift>>();
    let mut cursor = messages.get_cursor();
    assert_eq!(cursor.read(messages).count(), 0);
}

#[test]
fn a_supply_box_opens_the_category_over_the_intake() {
    use crate::orders::Remedy;
    let mut app = panel_click_app();
    let intake = app.world_mut().spawn_empty().id();
    let player = app
        .world_mut()
        .spawn((LocalPlayer, InteractionMode::UsingMachine(intake)))
        .id();
    let button = app
        .world_mut()
        .spawn((Interaction::Pressed, PanelAction::ShowDepartmentStock(
            Some(Department::Botany), Some(Remedy::Fertiliser),
        )))
        .id();
    app.update();
    let book = app.world().resource::<BookView>();
    assert_eq!(book.tab, BookTab::Stock);
    assert_eq!(book.stock_department, Some(Department::Botany));
    assert_eq!(book.stock_class, Some(Remedy::Fertiliser));
    assert_eq!(
        *app.world().get::<InteractionMode>(player).unwrap(),
        InteractionMode::ReadingBook(Some(intake))
    );

    app.world_mut().entity_mut(button).despawn();
    app.world_mut()
        .spawn((Interaction::Pressed, PanelAction::ShowDepartmentStock(Some(Department::Botany), None)));
    app.update();
    let book = app.world().resource::<BookView>();
    assert_eq!(book.stock_department, Some(Department::Botany));
    assert_eq!(book.stock_class, None);
    assert_eq!(
        *app.world().get::<InteractionMode>(player).unwrap(),
        InteractionMode::ReadingBook(Some(intake)),
        "clearing the filter stays in the book"
    );
}

#[test]
fn directory_support_names_toggle_the_personnel_bubble() {
    let mut app = panel_click_app();
    app.world_mut().spawn((
        LocalPlayer,
        InteractionMode::Social {
            machine: None,
            return_to_book: false,
        },
    ));
    let button = app
        .world_mut()
        .spawn((
            Interaction::Pressed,
            PanelAction::SelectSocialResident("Orderly Imani".into()),
        ))
        .id();
    app.update();
    assert_eq!(
        app.world().resource::<SocialView>().resident.as_deref(),
        Some("Orderly Imani")
    );
    app.world_mut().entity_mut(button).insert(Interaction::None);
    app.update();
    app.world_mut()
        .entity_mut(button)
        .insert(Interaction::Pressed);
    app.update();
    assert!(app.world().resource::<SocialView>().resident.is_none());
}

#[test]
fn directory_escape_dismisses_the_bubble_before_leaving_the_department() {
    let mut app = App::new();
    app.init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<crate::settings::Settings>()
        .init_resource::<crate::settings::Paused>()
        .init_resource::<crate::settings::PauseScreen>()
        .init_resource::<crate::settings::Rebinding>()
        .init_resource::<crate::interaction::CursorReleased>()
        .init_resource::<SocialView>()
        .add_message::<MachinePanelRequested>()
        .add_systems(Update, crate::interaction::panel_input);
    app.world_mut()
        .spawn(bevy::window::CursorOptions::default());
    let social = InteractionMode::Social {
        machine: None,
        return_to_book: false,
    };
    let player = app.world_mut().spawn((LocalPlayer, social)).id();
    app.world_mut().resource_mut::<SocialView>().resident = Some("Orderly Imani".into());
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert!(app.world().resource::<SocialView>().resident.is_none());
    assert_eq!(*app.world().get::<InteractionMode>(player).unwrap(), social);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset(KeyCode::Escape);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert_eq!(
        *app.world().get::<InteractionMode>(player).unwrap(),
        InteractionMode::Roaming
    );
}

#[test]
fn a_hotbar_cell_shows_a_short_label_whole_and_quotes_it() {
    // Quoted so it can never be mistaken for something the game wrote -
    // a bottle marked "Bicaridine" must not read like a bottle the game
    // is telling you contains bicaridine.
    let marked = crate::labels::Label("Bicaridine".to_string());
    assert_eq!(hotbar_label(&marked), "\"Bicaridine\"");
}

#[test]
fn a_hotbar_cell_cuts_a_long_label_short_rather_than_reflowing_the_row() {
    // `labels::MAX_LABEL` is sized for a bottle, not for this cell, and a
    // name that wrapped would move the key number and the volume with it.
    let marked = crate::labels::Label("x".repeat(crate::labels::MAX_LABEL));
    let shown = hotbar_label(&marked);
    assert!(
        shown.ends_with("…\""),
        "a cut label has to look cut: {shown}"
    );
    assert!(
        shown.chars().count() < crate::labels::MAX_LABEL,
        "the whole point was not to print all {} characters: {shown}",
        crate::labels::MAX_LABEL
    );
}

#[test]
fn cutting_a_label_short_never_splits_a_character() {
    // `MAX_LABEL` counts characters and so does this, but the two used to
    // be easy to write as byte slices - which panics on any label a
    // player types with an accent in it.
    let marked = crate::labels::Label("é".repeat(crate::labels::MAX_LABEL));
    assert_eq!(
        hotbar_label(&marked).chars().filter(|c| *c == 'é').count(),
        HOTBAR_LABEL_CHARS
    );
}

#[test]
fn a_higher_priority_preempts_the_banner_and_resumes_it_after() {
    let mut queue = RadioDispatchQueue {
        banner: Some(DispatchItem::new(
            RadioEntry::new(RadioChannel::Medical, "urgent").urgent(),
        )),
        ..default()
    };
    queue.enqueue(RadioEntry::new(RadioChannel::Bridge, "bridge").station_wide());
    assert_eq!(
        queue.banner.as_ref().unwrap().entry.priority,
        RadioPriority::StationWide
    );
    assert_eq!(queue.pending.front().unwrap().entry.text, "urgent");
}

#[test]
fn a_burst_fills_the_feed_at_once_and_leaves_the_banner_free() {
    let mut queue = RadioDispatchQueue::default();
    for index in 0..RADIO_FEED_SLOTS + 1 {
        queue.enqueue(RadioEntry::new(
            RadioChannel::Cargo,
            format!("routine {index}"),
        ));
    }
    queue.enqueue(RadioEntry::new(RadioChannel::Security, "urgent").urgent());
    queue.start_next();
    assert_eq!(queue.feed.len(), RADIO_FEED_SLOTS);
    assert_eq!(queue.feed[0].entry.text, "routine 0");
    assert_eq!(queue.banner.as_ref().unwrap().entry.text, "urgent");
    assert_eq!(queue.pending.len(), 1);
}

#[test]
fn silent_lines_skip_the_radio_and_show_at_once() {
    let mut queue = RadioDispatchQueue::default();
    for index in 0..RADIO_FEED_SLOTS + RADIO_PENDING_CAPACITY {
        queue.enqueue(RadioEntry::new(
            RadioChannel::Cargo,
            format!("routine {index}"),
        ));
    }
    queue.enqueue(RadioEntry::new(RadioChannel::Lab, "it barely notices").silent());
    assert_eq!(queue.note.as_ref().unwrap().entry.text, "it barely notices");
    assert!(queue.pending.iter().all(|item| !item.entry.silent));
}

#[test]
fn first_arrival_after_an_empty_baseline_is_presented() {
    let mut queue = RadioDispatchQueue::default();
    let mut log = RadioLog::default();
    queue.ingest(&log);
    assert!(queue.pending.is_empty());
    log.push(RadioEntry::new(RadioChannel::Cargo, "first arrival"));
    queue.ingest(&log);
    assert_eq!(queue.pending.front().unwrap().entry.text, "first arrival");
}

#[test]
fn cult_guest_skips_historical_countdown_banners_but_presents_new_warnings() {
    let mut queue = RadioDispatchQueue::default();
    let mut guest = RadioLog::default();
    queue.ingest(&guest);
    let mut host = RadioLog::default();
    for seconds in [60, 30] {
        host.push(
            RadioEntry::new(
                RadioChannel::Common,
                format!("Chapel rite: {seconds} seconds remain."),
            )
            .negative()
            .urgent()
            .station_wide(),
        );
    }
    guest.replace_snapshot(host.entries.iter().cloned());
    queue.ingest(&guest);
    assert!(queue.pending.is_empty());
    assert!(queue.banner.is_none());
    host.push(
        RadioEntry::new(RadioChannel::Common, "Chapel rite: 10 seconds remain.")
            .negative()
            .urgent()
            .station_wide(),
    );
    guest.replace_snapshot(host.entries.iter().cloned());
    queue.ingest(&guest);
    queue.ingest(&guest);
    assert_eq!(queue.pending.len(), 1);
    assert_eq!(
        queue.pending.front().unwrap().entry.text,
        "Chapel rite: 10 seconds remain."
    );
}

#[test]
fn dispatch_congestion_counts_ambient_missed_before_routine() {
    let mut queue = RadioDispatchQueue::default();
    queue.pending.push_back(DispatchItem::new(
        RadioEntry::new(RadioChannel::Bridge, "ambient").ambient(),
    ));
    for index in 0..RADIO_PENDING_CAPACITY {
        queue.pending.push_back(DispatchItem::new(RadioEntry::new(
            RadioChannel::Common,
            format!("routine {index}"),
        )));
    }
    queue.pending.push_back(DispatchItem::new(
        RadioEntry::new(RadioChannel::Security, "urgent").urgent(),
    ));
    queue.trim_pending();
    assert_eq!(queue.pending.len(), RADIO_PENDING_CAPACITY + 1);
    assert!(queue
        .pending
        .iter()
        .all(|item| item.entry.text != "ambient"));
    assert!(queue.pending.iter().any(|item| item.entry.text == "urgent"));
    assert_eq!(
        queue.missed, 1,
        "a trimmed line is counted, never lost silently"
    );
}

#[test]
fn a_dial_reads_back_what_was_dragged_onto_it() {
    // Mirrors `settings::a_dial_reads_back_what_was_dragged_onto_it`: the
    // reaction chamber's dial is the same fraction-of-a-range shape, just
    // scoped to a machine over the network instead of a local resource.
    for fraction in [0.0, 0.25, 0.5, 1.0] {
        let value = temp_at_fraction(fraction);
        assert!(
            (temp_fraction_of(value) - fraction).abs() < 1e-5,
            "the dial lost the value at {fraction}"
        );
    }
}

#[test]
fn dragging_past_either_end_of_the_dial_clamps() {
    // The drag reads a raw cursor position, which is routinely outside
    // the track - pulling toward an end is how you reach it.
    assert_eq!(temp_at_fraction(-3.0), TEMPERATURE_MIN);
    assert_eq!(temp_at_fraction(4.0), TEMPERATURE_MAX);
}

#[test]
fn ph_gauge_clamps_to_the_instrument_scale() {
    assert_eq!(ph_fraction(-1.0), 0.0);
    assert_eq!(ph_fraction(7.0), 0.5);
    assert_eq!(ph_fraction(15.0), 1.0);
    assert_eq!(ph_marker_percent(0.0), 1.0);
    assert_eq!(ph_marker_percent(14.0), 99.0);
}

#[test]
fn chamber_recommends_the_optimum_even_inside_a_legal_ph_range() {
    let forecast = ChamberForecast {
        product: "Test medicine".to_string(),
        target: "pH 5.0–9.0".to_string(),
        ph_target: Some(PhTarget {
            min: 5.0,
            max: 9.0,
            optimum: Some(7.0),
        }),
        lines: vec!["pH 6.0 is inside the operating range; optimum 7.0.".to_string()],
        ready: true,
        hazardous: false,
    };

    assert!(buffer_guidance(Some(&forecast), 6.0).contains("basic buffer"));
    assert!(buffer_guidance(Some(&forecast), 8.0).contains("acidic buffer"));
    assert!(buffer_guidance(Some(&forecast), 7.0).contains("at the 7.0 optimum"));
}

#[test]
fn hplc_selection_falls_back_when_the_sample_changes() {
    let (db, _) = book_fixture();
    let water = db.reagent("water");
    let oxygen = db.reagent("oxygen");
    let mut sample = chem_sim::Solution::unbounded();
    let definition = db.reagents.get(water);
    let _ = sample.add_profiled(water, Units::whole(5), 1.0, definition.ph);

    assert_eq!(selected_hplc_reagent(&sample, Some(water)), Some(water));
    assert_eq!(
        selected_hplc_reagent(&sample, Some(oxygen)),
        Some(water),
        "a stale local selection must not leave Start pointed at absent material"
    );
}

/// The bug this guards: hold progress lived on the button, and
/// `sync_panel` rebuilds the whole panel whenever a readout moves, so a
/// reacting or cooling sample reset the hold over and over.
#[test]
fn an_empty_hold_survives_the_panel_being_rebuilt() {
    let mut app = App::new();
    app.add_plugins(bevy::time::TimePlugin)
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ))
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<bevy::input_focus::InputFocus>()
        .init_resource::<EmptyHold>()
        .add_message::<EmptyRequested>()
        .add_message::<PlaySfx>()
        .add_systems(Update, tick_hold_buttons);
    let machine = app
        .world_mut()
        .spawn(Machine::new(MachineKind::ChemMaster5000))
        .id();
    let player = app
        .world_mut()
        .spawn((LocalPlayer, InteractionMode::UsingMachine(machine)))
        .id();
    app.world_mut()
        .get_mut::<Machine>(machine)
        .unwrap()
        .in_use_by = Some(player);
    let spawn_button = |world: &mut World, interaction: Interaction| {
        world
            .spawn((
                Button,
                interaction,
                HoldToConfirm,
                PanelAction::Empty(MachineSlot::A),
            ))
            .with_child((HoldFill, Node::default()))
            .id()
    };
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    let first = spawn_button(app.world_mut(), Interaction::Pressed);
    for _ in 0..8 {
        app.update();
    }
    let before = app.world().resource::<EmptyHold>().held;
    assert!(before > 0.0 && !app.world().resource::<EmptyHold>().fired);

    // The panel rebuilds: a new button with no Interaction computed yet.
    app.world_mut().entity_mut(first).despawn();
    let second = spawn_button(app.world_mut(), Interaction::None);
    app.update();
    assert!(
        app.world().resource::<EmptyHold>().held >= before,
        "a rebuild must not reset the hold"
    );
    *app.world_mut().get_mut::<Interaction>(second).unwrap() = Interaction::Hovered;
    for _ in 0..10 {
        app.update();
    }
    assert!(app.world().resource::<EmptyHold>().fired);
}

#[test]
fn hplc_profiles_distinguish_quality_and_recoverable_inverse_material() {
    assert_eq!(HplcProfile::of(1.0, false), HplcProfile::Clean);
    assert_eq!(HplcProfile::of(0.97, false), HplcProfile::Impure);
    assert_eq!(HplcProfile::of(1.0, true), HplcProfile::Recoverable);
}

#[test]
fn chamber_targets_compact_all_authored_operating_constraints() {
    let (db, _) = book_fixture();
    let reaction = db.reactions.find("nitric_acid").unwrap();
    let target = chamber_target(reaction);

    assert!(target.contains("480K"));
    if reaction.min_ph.is_some() || reaction.max_ph.is_some() {
        assert!(target.contains("pH"));
    }
    if reaction.min_purity.is_some() {
        assert!(target.contains("pure"));
    }
}

#[test]
fn panel_quality_notices_buffering_without_an_amount_change() {
    let (db, _) = book_fixture();
    let water = db.reagent("water");
    let mut sample = chem_sim::Solution::unbounded();
    let _ = sample.add_profiled(water, Units::whole(10), 1.0, 7.0);
    let before_contents: Vec<_> = sample.iter().collect();
    let before_quality = panel_quality(&sample);

    sample.shift_ph(-2.0);

    assert_eq!(before_contents, sample.iter().collect::<Vec<_>>());
    assert_ne!(before_quality, panel_quality(&sample));
}

#[test]
fn panel_profiles_notice_quality_swaps_hidden_by_the_average() {
    let (db, _) = book_fixture();
    let water = db.reagent("water");
    let oxygen = db.reagent("oxygen");
    let mut first = chem_sim::Solution::unbounded();
    let mut second = chem_sim::Solution::unbounded();
    for (solution, water_purity, oxygen_purity) in [(&mut first, 0.9, 0.7), (&mut second, 0.7, 0.9)]
    {
        let _ = solution.add_profiled(
            water,
            Units::whole(10),
            water_purity,
            db.reagents.get(water).ph,
        );
        let _ = solution.add_profiled(
            oxygen,
            Units::whole(10),
            oxygen_purity,
            db.reagents.get(oxygen).ph,
        );
    }

    assert_eq!(panel_quality(&first), panel_quality(&second));
    assert_ne!(panel_profiles(&first), panel_profiles(&second));
}

#[test]
fn chamber_forecast_explains_a_known_blocked_temperature_without_leaking_methods() {
    let (db, mut knowledge) = book_fixture();
    let chemistry = db.0.clone();
    knowledge.unlock_all(&chemistry);
    let mut sample = chem_sim::Solution::unbounded();
    for key in ["fluorosulfuric_acid", "hydrogen_peroxide", "nitrogen"] {
        let reagent = db.reagent(key);
        let definition = db.reagents.get(reagent);
        let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
    }

    let forecast = chamber_forecast(&db, &knowledge, &sample).unwrap();
    assert_eq!(forecast.product, "Nitric Acid");
    assert!(!forecast.ready);
    assert!(forecast
        .lines
        .iter()
        .any(|line| line.contains("heat to at least 480.0K")));

    let fresh_knowledge = Knowledge::new(&chemistry);
    assert!(
        chamber_forecast(&db, &fresh_knowledge, &sample).is_none(),
        "the equipment must not reveal an unrecorded recipe"
    );
}

#[test]
fn chamber_forecast_calls_out_an_unstabilized_explosive_route() {
    let (db, mut knowledge) = book_fixture();
    let chemistry = db.0.clone();
    knowledge.unlock_all(&chemistry);
    let mut sample = chem_sim::Solution::unbounded();
    for key in ["glycerol", "sulphuric_acid", "nitric_acid"] {
        let reagent = db.reagent(key);
        let definition = db.reagents.get(reagent);
        let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
    }

    let forecast = chamber_forecast(&db, &knowledge, &sample).unwrap();
    assert_eq!(forecast.product, "Ash");
    assert!(forecast.ready);
    assert!(forecast.hazardous);
    assert!(forecast
        .lines
        .iter()
        .any(|line| line.contains("missing Stabilizing Agent")));
    assert!(forecast
        .lines
        .iter()
        .any(|line| line.starts_with("DANGER:")));
}

#[test]
fn solution_is_hazardous_flags_the_same_explosive_route_the_forecast_does() {
    let (db, _knowledge) = book_fixture();
    let mut sample = chem_sim::Solution::unbounded();
    for key in ["glycerol", "sulphuric_acid", "nitric_acid"] {
        let reagent = db.reagent(key);
        let definition = db.reagents.get(reagent);
        let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
    }
    assert!(solution_is_hazardous(&sample, &db.reactions));
    assert!(!solution_is_hazardous(
        &chem_sim::Solution::unbounded(),
        &db.reactions
    ));
}

#[test]
fn the_banner_reads_the_accepting_sign() {
    let mut shift = Shift {
        accepting_orders: true,
        ..default()
    };
    assert!(accepting_banner_line(&shift).contains("OPEN"));
    // The number is the point of the line: it is what turns "another
    // order" into "shift six".
    assert!(accepting_banner_line(&shift).contains("SHIFT 1"));

    shift.accepting_orders = false;
    let closed = accepting_banner_line(&shift);
    assert!(closed.contains("CLOSED"));
    assert!(!closed.contains("debrief"));
    assert!(
        closed.is_ascii(),
        "the HUD font only supports ASCII punctuation"
    );

    shift.called = true;
    shift.shift_number = 6;
    let called = accepting_banner_line(&shift);
    assert!(
        called.is_ascii(),
        "the HUD font only supports ASCII punctuation"
    );
    assert!(called.contains("SHIFT 6"));
    assert!(
        called.contains("debrief"),
        "a called shift has somewhere to go, and the banner has to say where"
    );
}

#[test]
fn font_safe_text_replaces_the_missing_glyphs_seen_in_instrument_readouts() {
    assert_eq!(font_safe_text("400.0K–473.0K"), "400.0K-473.0K");
    assert_eq!(font_safe_text("pH 4.0–10.0  ◇7.2"), "pH 4.0-10.0  OPT 7.2");
    assert_eq!(font_safe_text("≥60%"), ">=60%");
    assert_eq!(font_safe_text("Balance: ¢50"), "Balance: cr 50");
    assert_eq!(
        font_safe_text("SHIFT 4  ·  CLOSED - not accepting requests"),
        "SHIFT 4  |  CLOSED - not accepting requests"
    );
}

#[test]
fn font_safe_text_covers_every_typographic_symbol_authored_in_the_ui() {
    let authored = "-·–→…•≥‹°■≤−⚠▸⁻¹←○“”‘’›◇▯±●≈◌×¢";
    let safe = font_safe_text(authored);
    assert!(
        safe.is_ascii(),
        "normalization left a non-ASCII glyph: {safe}"
    );
}

#[test]
fn the_board_offers_call_it_a_shift_only_once_the_counter_is_clear() {
    let (_, knowledge) = book_fixture();

    let open = Shift {
        accepting_orders: true,
        ..default()
    };
    assert!(matches!(
        board_stage(&open, &knowledge, 0),
        BoardStage::Open
    ));

    // The sign is down but somebody is still waiting: the button is drawn,
    // dead, rather than appearing out of nowhere the moment they leave.
    let closing = Shift {
        accepting_orders: false,
        ..default()
    };
    assert!(matches!(
        board_stage(&closing, &knowledge, 2),
        BoardStage::WrappingUp { clear: false }
    ));
    assert!(matches!(
        board_stage(&closing, &knowledge, 0),
        BoardStage::WrappingUp { clear: true }
    ));

    let called = Shift {
        accepting_orders: false,
        called: true,
        shift_number: 3,
        ..default()
    };
    let BoardStage::Debrief(report) = board_stage(&called, &knowledge, 0) else {
        panic!("a called shift shows its debrief");
    };
    assert_eq!(report.number, 3);
}

#[test]
fn a_debrief_that_is_still_moving_rebuilds_the_panel() {
    // The report is in `PanelSignature` rather than just the `called` flag
    // because the world keeps running behind the debrief: in co-op the
    // other chemist can still be delivering, and a debrief frozen on the
    // numbers it opened with is the stale readout the signature exists to
    // prevent.
    let (_, knowledge) = book_fixture();
    let mut shift = Shift {
        accepting_orders: false,
        called: true,
        succeeded: 4,
        opened_at: Some(crate::orders::ShiftSnapshot::default()),
        ..default()
    };
    let before = board_stage(&shift, &knowledge, 0);

    shift.succeeded = 5;
    assert_ne!(before, board_stage(&shift, &knowledge, 0));
}

// -- the reference book's grouping --------------------------------------

fn book_fixture() -> (ChemDb, Knowledge) {
    let data = chem_sim::ChemData::from_ron(
        include_str!("../../assets/data/chem.reagents.ron"),
        include_str!("../../assets/data/chem.reactions.ron"),
    )
    .expect("chemistry data should load");
    let knowledge = Knowledge::new(&data);
    (ChemDb(data), knowledge)
}

/// A recipe reads as parts and a yield, and is scaled to the order in hand in
/// whole units, rounded up so the order is never short.
#[test]
fn a_recipe_reads_in_parts_and_scales_to_the_order() {
    let (db, _) = book_fixture();
    let kelotane = db.reactions.find("kelotane").unwrap();
    let part = super::recipe_book::part_size(&kelotane.reactants);
    assert_eq!(super::recipe_book::parts(kelotane.reactants[0].1, part), "1 part");
    assert_eq!(super::recipe_book::yield_text(kelotane, kelotane.products[0].1), "as much as goes in");
    let order = BookOrder {
        entity: Entity::PLACEHOLDER,
        sequence: 1,
        label: String::new(),
        wanted: crate::orders::Wanted::Exact(db.reagent("kelotane")),
        amount: Units::whole(15),
        minimum_purity: 0.0,
        success_base: 0,
    };
    let requested = book::order_amount(&db, kelotane, Some(&order));
    assert_eq!(requested, Some(Units::whole(15)));
    let batch = crate::recipe_focus::Batch::for_product(
        kelotane,
        kelotane.products[0].0,
        requested.unwrap(),
    )
    .unwrap();
    assert_eq!(batch.output, Units::whole(16));
    assert_eq!(batch.input(kelotane.reactants[0].1), Some(Units::whole(8)));
    // Not this order's product: a bottle instead.
    let order = BookOrder { wanted: crate::orders::Wanted::Exact(db.reagent("dylovene")), ..order };
    let requested = book::order_amount(&db, kelotane, Some(&order));
    assert!(requested.is_none());
    assert_eq!(
        ManualState::default().batch_amount(kelotane.id, requested),
        ContainerKind::Bottle.capacity()
    );
}

#[test]
fn manual_search_matches_public_purpose_and_preserves_research_clues() {
    let (db, knowledge) = book_fixture();
    let kelotane = db.reactions.find("kelotane").unwrap();
    let bicaridine = db.reactions.find("bicaridine").unwrap();
    let ammonia = db.reactions.find("ammonia").unwrap();
    assert!(book::matches_query(&db, kelotane, "BURNS kelo"));
    assert_eq!(book::query_rank(&db, kelotane, "burns"), 1);
    assert!(book::matches_query(&db, ammonia, "fertiliser"));
    assert!(book::matches_query(&db, bicaridine, "physical"));
    assert!(!knowledge.is_known(bicaridine.id));
    assert!(!book::matches_query(&db, bicaridine, "inaprovaline carbon"));

    let mut app = App::new();
    design_preview::resources(&mut app);
    design_preview::prepare(&mut app, "recipe-copy-hint-free");
    app.update();
    let world = app.world_mut();
    assert!(!world.query::<&PanelAction>().iter(world).any(|action| {
        matches!(action, PanelAction::GuideRecipeBatch(id, _) if *id == bicaridine.id)
    }));
    assert!(
        !world
            .query::<&TooltipSource>()
            .iter(world)
            .any(|tooltip| { tooltip.body.contains("1 part Inaprovaline") })
    );
}

#[test]
fn compact_manual_back_restores_the_scrolled_result_and_focus() {
    use bevy::input_focus::InputFocus;

    let mut app = App::new();
    design_preview::resources(&mut app);
    app.init_resource::<InputFocus>()
        .insert_resource(UiScale(1.5));
    design_preview::prepare(&mut app, "recipe-copy-main");
    let world = app.world_mut();
    let kelotane = world
        .resource::<ChemDb>()
        .reactions
        .find("kelotane")
        .unwrap()
        .id;
    {
        let mut view = world.resource_mut::<BookView>();
        view.manual.search = "burns".into();
        view.filter = BookFilter::Recorded;
    }
    app.update();
    let world = app.world_mut();
    let index = world
        .query::<(Entity, &ManualPane)>()
        .iter(world)
        .find_map(|(entity, pane)| matches!(pane, ManualPane::Index(..)).then_some(entity))
        .unwrap();
    world.get_mut::<ScrollPosition>(index).unwrap().y = 37.0;
    world
        .resource_mut::<BookView>()
        .open_manual_recipe(kelotane, None);
    app.update();
    let world = app.world_mut();
    assert!(
        !world
            .query::<&ManualPane>()
            .iter(world)
            .any(|pane| matches!(pane, ManualPane::Index(..)))
    );
    let mut mode = InteractionMode::ReadingBook(None);
    assert!(world.resource_mut::<BookView>().back_in_manual(&mut mode));
    app.update();
    let world = app.world_mut();
    let index = world
        .query::<(&ManualPane, &ScrollPosition)>()
        .iter(world)
        .find_map(|(pane, position)| matches!(pane, ManualPane::Index(..)).then_some(position))
        .unwrap();
    assert_eq!(index.y, 37.0);
    assert_eq!(world.resource::<BookView>().manual.search, "burns");
    let focused = world.resource::<InputFocus>().get().unwrap();
    assert_eq!(
        world.get::<ManualFocus>(focused),
        Some(&ManualFocus::Index(kelotane))
    );
}

#[test]
fn manual_links_return_to_the_same_stock_category_and_bench_drawer() {
    let (db, _) = book_fixture();
    let recipe = db.reactions.find("kelotane").unwrap().id;
    let class = crate::orders::Remedy::Stock(crate::orders::Need::Burns);
    let mut view = BookView::default();
    view.show_department_stock(Some(Department::Medical), Some(class));
    view.open_manual_recipe(recipe, Some(ManualOrigin::Stock(class)));
    let mut mode = InteractionMode::ReadingBook(None);
    assert!(view.back_in_manual(&mut mode));
    assert_eq!(
        (view.tab, view.stock_department, view.stock_class),
        (BookTab::Stock, Some(Department::Medical), Some(class))
    );
    assert_eq!(view.manual_focus, Some(ManualFocus::Stock(recipe, class)));

    let machine = World::new().spawn_empty().id();
    mode = InteractionMode::UsingMachine(machine);
    view.notebook.drawer = Some(mode);
    view.notebook.tab = reference::Tab::Orders;
    let method = reference::guide::Method::UseBatch(db.reagent("kelotane"));
    view.open_manual_from_notebook(recipe, Some(method), &mut mode);
    assert_eq!(mode, InteractionMode::ReadingBook(Some(machine)));
    assert_eq!(view.open_recipe, Some(recipe));
    assert!(view.back_in_manual(&mut mode));
    assert_eq!(mode, InteractionMode::UsingMachine(machine));
    assert_eq!(view.notebook.drawer, Some(mode));
    assert_eq!(view.notebook.tab, reference::Tab::Orders);
    assert_eq!(view.manual_focus, Some(ManualFocus::Notebook(recipe, Some(method))));
}

/// A recipe card is tagged with the departments whose box takes its
/// product, by the box's own judgement. Falsified by tagging sedatives for
/// Security, which refuses medicine (playtest 2026-12-01: a box of chloral
/// hydrate was refused).
#[test]
fn recipe_cards_tag_the_departments_that_stock_them() {
    let (db, _) = book_fixture();
    let tags = |key: &str| -> Vec<(Department, String)> {
        super::recipe_book::stocked_by(db.reagents.get(db.reagent(key)))
    };
    assert_eq!(tags("ammonia"), vec![(Department::Botany, "Fertiliser".to_string())]);
    assert_eq!(tags("flash_powder"), vec![(Department::Security, "Restraint".to_string())]);
    assert!(!tags("chloral_hydrate").iter().any(|(department, _)| *department == Department::Security));
    assert!(tags("kelotane").iter().any(|(department, _)| *department == Department::Medical));
}

#[test]
fn botany_stock_separates_unlinked_chemicals_and_preserves_recipe_links() {
    let mut app = App::new();
    design_preview::resources(&mut app);
    design_preview::prepare(&mut app, "recipe-book");
    let knowledge = Knowledge::new(app.world().resource::<ChemDb>());
    app.insert_resource(knowledge);
    app.world_mut().resource_mut::<BookView>().show_department_stock(
        Some(Department::Botany),
        Some(crate::orders::Remedy::Pesticide),
    );
    app.update();

    let world = app.world_mut();
    let mut labels = world.query::<(&Text, &ChildOf)>();
    let [first_unlinked, next_option, recipe] = ["Amanitin", "Amatoxin", "Lye"].map(|name| {
        labels.iter(world)
            .find_map(|(text, parent)| (text.0 == name).then(|| parent.parent()))
            .unwrap_or_else(|| panic!("{name} is visible on the Pesticide page"))
    });
    assert_ne!(first_unlinked, next_option);
    for option in [first_unlinked, next_option] {
        assert!(world.get::<PanelAction>(option).is_none());
        assert_eq!(world.get::<Node>(option).unwrap().padding, UiRect::axes(px(11), px(7)));
    }
    assert!(matches!(
        world.get::<PanelAction>(recipe),
        Some(PanelAction::OpenStockRecipe(..))
    ));
    let group = world.get::<ChildOf>(first_unlinked).unwrap().parent();
    let layout = world.get::<Node>(group).unwrap();
    assert_eq!(layout.flex_wrap, FlexWrap::Wrap);
    assert_eq!(layout.column_gap, px(8));
    assert_eq!(layout.row_gap, px(6));
}

// -- the machine reference rail -----------------------------------------

#[test]
fn the_rail_lists_only_recorded_methods() {
    // The rail is a small box beside a machine, not the manual. A method
    // with no recorded formula has nothing to show there, and those are
    // the bulk of the book early on - listing them is what made the first
    // version unreadably long.
    let (db, knowledge) = book_fixture();
    let listed = rail_recipes(&db, &knowledge, None);

    assert!(
        listed
            .iter()
            .all(|reaction| knowledge.is_known(reaction.id)),
        "only a recorded method has a formula to read"
    );
    assert_eq!(
        listed.len(),
        knowledge.known_count(),
        "and every recorded method is reachable from some heading"
    );
    assert!(
        listed.len() < recipes_in(&db, &knowledge, BookSection::All).len(),
        "the whole point is that this is shorter than the book"
    );
}

#[test]
fn a_method_the_chemist_learns_appears_on_the_rail() {
    let (db, mut knowledge) = book_fixture();
    let unknown = *db
        .reactions
        .iter()
        .find(|reaction| !reaction.residue && !knowledge.is_known(reaction.id))
        .map(|reaction| &reaction.id)
        .expect("a fresh chemist has plenty left to learn");

    assert!(!rail_recipes(&db, &knowledge, None)
        .iter()
        .any(|reaction| reaction.id == unknown));

    knowledge.learn(unknown);

    assert!(
        rail_recipes(&db, &knowledge, None)
            .iter()
            .any(|reaction| reaction.id == unknown),
        "recording a method is what puts it on the bench"
    );
}

#[test]
fn the_rail_opens_on_a_heading_that_has_something_in_it() {
    // A fresh chemist's three recorded methods are filed under three
    // different headings, so every specific heading opens empty. "All"
    // is the only default that shows the chemist their own notebook.
    let (db, knowledge) = book_fixture();
    let view = BookView::default();

    assert!(
        !rail_recipes(&db, &knowledge, view.rail_category).is_empty(),
        "the rail must not open on an empty list"
    );
}

#[test]
fn every_rail_heading_holds_only_that_heading_s_methods() {
    let (db, knowledge) = book_fixture();

    for category in Category::ALL {
        for reaction in rail_recipes(&db, &knowledge, Some(category)) {
            assert!(
                reaction_categories(&db, reaction.id).contains(&category),
                "{} is filed under {category:?} but does not belong to it",
                reaction.key
            );
        }
    }
}

#[test]
fn the_rail_falls_back_from_its_own_pick_to_the_book_pin() {
    let (db, _) = book_fixture();
    let one = db.reactions.get(ReactionId(0));
    let two = db.reactions.get(ReactionId(1));

    assert_eq!(
        rail_subject(&BookView {
            rail_recipe: Some(two.id),
            open_recipe: Some(one.id),
            ..default()
        }),
        Some(two.id),
        "the chemist's own rail pick wins"
    );
    assert_eq!(
        rail_subject(&BookView {
            open_recipe: Some(one.id),
            ..default()
        }),
        Some(one.id),
        "otherwise the book pin carries over from the manual"
    );
    assert_eq!(
        rail_subject(&BookView::default()),
        None,
        "and nothing is propped up until something is chosen"
    );
}

#[test]
fn browsing_the_rail_does_not_disturb_the_book() {
    // `ShowCategory` clears `open_recipe`; the rail's own tabs must not,
    // or changing heading beside the machine would drop whatever formula
    // the chemist is working from.
    let mut view = BookView {
        open_recipe: Some(ReactionId(3)),
        category: BookSection::Heading(Category::Trauma),
        ..default()
    };

    view.rail_category = Some(Category::Burns);
    view.rail_recipe = Some(ReactionId(5));

    assert_eq!(view.open_recipe, Some(ReactionId(3)));
    assert_eq!(view.category, BookSection::Heading(Category::Trauma));
    assert_eq!(rail_subject(&view), Some(ReactionId(5)));
}

#[test]
fn sb16_residue_reactions_do_not_occupy_cards_or_research_progress() {
    let (db, knowledge) = book_fixture();
    let cards = recipes_in(&db, &knowledge, BookSection::All);
    assert!(cards.iter().all(|r| !r.residue));
    assert_eq!(db.reactions.len() - cards.len(), 17);
    assert_eq!(
        knowledge.known_count(),
        crate::knowledge::STARTING_RECIPES.len()
    );
    let ash = db.reagent("ash");
    assert!(knowledge.available_reagents(&db).contains(&ash));
    assert!(db
        .reactions
        .iter()
        .filter(|r| r.residue)
        .all(|r| knowledge.is_known(r.id)));
    assert!(db
        .reactions
        .iter()
        .any(|r| !r.residue && r.reactants.iter().any(|(id, _)| *id == ash)));
}

/// Falsified by filing Acids or Bases by heading rather than by the
/// product's pH, or by leaving either empty.
#[test]
fn acids_and_bases_are_filed_by_the_product_s_ph() {
    let (db, knowledge) = book_fixture();
    let ph = |reaction: &chem_sim::Reaction| db.reagents.get(reaction.products[0].0).ph;
    let acids = recipes_in(&db, &knowledge, BookSection::Acids);
    let bases = recipes_in(&db, &knowledge, BookSection::Bases);
    assert!(!acids.is_empty() && !bases.is_empty());
    assert!(acids.iter().all(|r| ph(r) <= chem_sim::ACID_PH));
    assert!(bases.iter().all(|r| ph(r) >= chem_sim::BASE_PH));
}

/// Falsified by glowing on shelf heading rather than what the order
/// accepts: a poisoning would light up helbital.
/// Falsified by one glow colour for every method (a gold glow on a
/// silver reward), or by a tier that ignores how long they have waited.
#[test]
fn the_glow_is_the_tier_a_clean_batch_would_earn() {
    let (db, _) = book_fixture();
    use crate::orders::{Need, Remedy, Wanted};
    let order = |success_base| BookOrder {
        entity: Entity::PLACEHOLDER,
        sequence: 1,
        label: String::new(),
        wanted: Wanted::Remedy(Remedy::Treat(Need::Poisoning)),
        amount: Units::whole(10),
        minimum_purity: 0.0,
        success_base,
    };
    let tier = |base, key| order(base).tier_for(&db, db.reagent(key));
    // Dylovene is potency 2, calomel 3: a fresh order tells them apart.
    assert_eq!(tier(2, "dylovene"), Some(Medal::Silver));
    assert_eq!(tier(2, "calomel"), Some(Medal::Gold));
    assert_eq!(tier(1, "calomel"), Some(Medal::Silver), "it has waited");
    assert_eq!(tier(2, "helbital"), None, "not taken at all");
}

#[test]
fn what_glows_is_what_the_order_would_accept() {
    let (db, _) = book_fixture();
    let glowing = |wanted: crate::orders::Wanted| -> Vec<String> {
        db.reactions
            .iter()
            .filter(|r| !r.residue)
            .filter(|r| wanted.accepts(&db, r.products[0].0))
            .map(|r| r.key.clone())
            .collect()
    };
    use crate::orders::{Need, Remedy, Wanted};
    let poisoning = glowing(Wanted::Remedy(Remedy::Treat(Need::Poisoning)));
    assert!(
        poisoning.iter().any(|key| key == "dylovene"),
        "{poisoning:?}"
    );
    assert!(
        !poisoning.iter().any(|key| key == "helbital"),
        "{poisoning:?}"
    );
    let named = glowing(Wanted::Exact(db.reagent("calomel")));
    assert!(named.iter().all(|key| key == "calomel"), "{named:?}");
}

#[test]
fn every_recipe_is_reachable_from_some_tab() {
    // The "All" tab is a convenience, not the only way in. A recipe that
    // appears under no heading is one a player browsing by ailment can
    // never find, and nothing on screen would say so.
    let (db, knowledge) = book_fixture();
    let mut filed: Vec<&str> = Vec::new();
    for category in Category::ALL {
        for reaction in recipes_in(&db, &knowledge, BookSection::Heading(category)) {
            filed.push(&reaction.key);
        }
    }

    for reaction in db.reactions.iter().filter(|r| !r.residue) {
        assert!(
            filed.contains(&reaction.key.as_str()),
            "'{}' appears under no heading",
            reaction.key
        );
    }
}

#[test]
fn a_tab_leads_with_what_the_chemist_can_already_make() {
    // Recorded first, then alphabetical. A fresh chemist knows kelotane and
    // not dermaline, so Burns must open on kelotane.
    let (db, knowledge) = book_fixture();
    let burns = recipes_in(&db, &knowledge, BookSection::Heading(Category::Burns));
    let keys: Vec<&str> = burns.iter().map(|r| r.key.as_str()).collect();

    assert_eq!(keys.first(), Some(&"kelotane"), "{keys:?}");
    assert!(keys.contains(&"dermaline"), "{keys:?}");
    // Tricordrazine treats all four types, so it is filed here as well as
    // under trauma - the count columns deliberately overlap.
    assert!(keys.contains(&"tricordrazine"), "{keys:?}");

    let (known, total) = category_counts(&db, &knowledge, BookSection::Heading(Category::Burns));
    assert_eq!(known, 1, "only kelotane is known at the start");
    assert_eq!(total, keys.len());
}

#[test]
fn the_all_tab_counts_every_recipe_exactly_once() {
    // The header line reads "N of M recorded" off `Knowledge`, and the All
    // tab has to agree with it or one of the two is lying.
    let (db, knowledge) = book_fixture();
    let (known, total) = category_counts(&db, &knowledge, BookSection::All);

    assert_eq!(total, db.reactions.recipe_count());
    assert_eq!(known, knowledge.known_count());
}

#[test]
fn ready_badges_match_the_actual_experiment_frontier() {
    let (db, knowledge) = book_fixture();
    let progress = RecipeProgress::new(&db, &knowledge);
    let badged: HashSet<_> = db
        .reactions
        .iter()
        .filter(|reaction| progress.state(&knowledge, reaction) == RecipeState::Ready)
        .map(|reaction| reaction.id)
        .collect();
    let reachable: HashSet<_> = knowledge.frontier(&db).into_iter().collect();

    assert_eq!(badged, reachable);
}

#[test]
fn the_book_always_recommends_an_actionable_next_method() {
    let (db, knowledge) = book_fixture();
    let progress = RecipeProgress::new(&db, &knowledge);
    let (state, reaction) = progress
        .recommendation(&db, &knowledge)
        .expect("a fresh notebook needs a next method");

    assert_eq!(state, RecipeState::Ready);
    assert!(!knowledge.is_known(reaction.id));
    assert!(reaction_inputs_are_in(reaction, &progress.available));
}

#[test]
fn book_progress_states_partition_every_recipe() {
    let (db, knowledge) = book_fixture();
    let progress = RecipeProgress::new(&db, &knowledge);
    let counts = [
        RecipeState::Recorded,
        RecipeState::Ready,
        RecipeState::Frontier,
        RecipeState::Locked,
    ]
    .map(|state| {
        db.reactions
            .iter()
            .filter(|reaction| !reaction.residue && progress.state(&knowledge, reaction) == state)
            .count()
    });

    assert_eq!(
        counts.into_iter().sum::<usize>(),
        db.reactions.recipe_count()
    );
    assert_eq!(counts[0], knowledge.known_count());
}

/// The cell is a fixed 72px tall and its name line does not wrap, so a
/// name wider than the cell is cut off mid-word instead of reflowing.
/// "Large Beaker" did exactly that and pushed the volume line out through
/// the bottom border; `hotbar_container_name` shortens the offenders.
///
/// Bounds the *authored* string rather than measuring glyphs, which needs
/// no font and no `World`. The limit is calibrated against the observed
/// failure, not derived: 96px wide, less 6px padding and a 3px border each
/// side, leaves 78px, and "Large Beaker" — twelve characters — wrapped in
/// it. Eleven is the largest that is known to fit.
#[test]
fn every_hotbar_container_name_fits_on_one_line() {
    const MAX_CHARS: usize = 11;
    for kind in ContainerKind::ALL {
        let shown = hotbar_container_name(kind);
        assert!(
            shown.chars().count() <= MAX_CHARS,
            "{kind:?} shows {shown:?} ({} chars) — too wide for the cell, \
                 add a shorter name to `hotbar_container_name`",
            shown.chars().count()
        );
    }
}

/// Actually spawn every slot cell, in every state it can be drawn in.
///
/// Two of the same component in one bundle is a **runtime panic** in Bevy
/// (`Bundle … has duplicate components`), not a compile error — so
/// `icon_control`'s own `Node` plus a second `Node` for the column layout
/// passed `cargo check`, passed every test, and crashed the game the
/// moment the tab was clicked. Nothing else in the suite spawns a cell.
///
/// This is deliberately a spawn test rather than an assertion about the
/// layout: what it is guarding is that building the widget does not
/// panic. Any component collision added later fails it immediately.
#[test]
fn every_carry_slot_cell_spawns_without_panicking() {
    let mut app = App::new();
    // A glyph cell loads its icon, so the real icon set has to exist.
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        ImagePlugin::default(),
    ))
    .init_resource::<BookIconAssets>();
    let item = StoredItem {
        item: Entity::PLACEHOLDER,
        name: "\"Bicaridine batch\"".into(),
        detail: "30u · pH 7.0".into(),
        art: ItemArt::Container(ContainerKind::Beaker),
        liquid: Some(Liquid {
            rgb: [200, 60, 60],
            percent: 60,
        }),
        stack: None,
    };
    let bare = StoredItem {
        item: Entity::PLACEHOLDER,
        name: "Syringe".into(),
        detail: String::new(),
        art: ItemArt::Container(ContainerKind::Syringe),
        liquid: None,
        stack: None,
    };
    // Through `Commands`, because that is what the panel itself uses -
    // `World::spawn` hands out a different spawner type, and the point of
    // this test is to build the widget exactly the way the game does.
    let mut queue = bevy::ecs::world::CommandQueue::default();
    {
        let icons = app.world().resource::<BookIconAssets>();
        let mut commands = Commands::new(&mut queue, app.world());
        commands.spawn(Node::default()).with_children(|grid| {
            for slot in crate::containers::all_carry_slots() {
                for contents in [None, Some(&item), Some(&bare)] {
                    // Unselected, selected, and with a *different*
                    // slot selected: the three ways a cell is drawn.
                    for held in [None, Some(slot), Some(CarrySlot::Pack(3))] {
                        carry_slot_cell(grid, icons, slot, contents, held, 150.0);
                    }
                }
            }
        });
    }
    // The spawn is deferred, so the duplicate-component panic fires here.
    queue.apply(app.world_mut());
}

#[test]
fn clicking_carry_slots_picks_up_places_and_cancels() {
    let left = CarrySlot::Hand(Hand::Left);
    let right = CarrySlot::Hand(Hand::Right);
    let pack = CarrySlot::Pack(0);

    // Nothing selected: an occupied slot is picked up, an empty one is not.
    assert_eq!(carry_slot_click(None, right, true), (Some(right), None));
    assert_eq!(carry_slot_click(None, pack, false), (None, None));

    // Something selected: any other slot is the destination, full or not.
    // A full destination is a swap, which `handle_move_item` already does.
    assert_eq!(
        carry_slot_click(Some(right), pack, false),
        (None, Some((right, pack)))
    );
    assert_eq!(
        carry_slot_click(Some(right), left, true),
        (None, Some((right, left)))
    );

    // Clicking what is already picked up cancels, and must never emit a
    // move: `from == to` would be a no-op on the authority, but a panel
    // that sent one would be claiming a move it did not make.
    assert_eq!(carry_slot_click(Some(pack), pack, true), (None, None));
}

/// The panel only redraws when its signature compares unequal, so anything
/// the backpack *shows* has to be in the signature or moving an item looks
/// like nothing happened.
///
/// The move itself is applied by the authority a frame after the click, so
/// by then the tab and the selection are both back to what they were - the
/// carried set is the only thing left that differs. This is the number-one
/// "it compiles fine and looks broken" mistake in this module.
#[test]
fn the_panel_signature_notices_an_item_changing_slot() {
    let item = |slot| {
        (
            slot,
            StoredItem {
                item: Entity::PLACEHOLDER,
                name: "Beaker".into(),
                detail: "30u water".into(),
                art: ItemArt::Container(ContainerKind::Beaker),
                liquid: None,
                stack: None,
            },
        )
    };
    let with = |carried, tab, held| PanelSignature {
        carried,
        book_tab: tab,
        book_held_slot: held,
        ..Default::default()
    };

    let in_hand = with(
        vec![item(CarrySlot::Hand(Hand::Right))],
        BookTab::Backpack,
        None,
    );
    assert!(
        in_hand != with(vec![item(CarrySlot::Pack(0))], BookTab::Backpack, None),
        "the same beaker in a different slot must rebuild the panel"
    );
    assert!(
        in_hand != with(Vec::new(), BookTab::Recipes, None),
        "switching tab must rebuild the panel"
    );
    assert!(
        in_hand
            != with(
                vec![item(CarrySlot::Hand(Hand::Right))],
                BookTab::Backpack,
                Some(CarrySlot::Pack(1)),
            ),
        "picking a slot up has to repaint it as selected"
    );
}

#[test]
fn bench_inventory_keeps_focused_cells_when_selection_contents_and_items_move() {
    let mut app = App::new();
    let db = ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    );
    let water = db.reagent("water");
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        ImagePlugin::default(),
    ))
    .insert_resource(db)
    .init_resource::<BookView>()
    .init_resource::<BookIconAssets>()
    .init_resource::<bevy::input_focus::InputFocus>()
    .add_systems(Update, sync_bench_inventory);
    let actor = app
        .world_mut()
        .spawn((LocalPlayer, crate::containers::ActiveHand(Hand::Right)))
        .id();
    let item = app
        .world_mut()
        .spawn((
            Container::new(crate::containers::ContainerKind::LargeBeaker),
            InventorySlot {
                owner: actor,
                slot: CarrySlot::Hand(Hand::Right),
            },
            crate::containers::LoadedBy(vec![actor]),
        ))
        .id();
    app.world_mut().spawn(bench_inventory_footer());
    app.update();
    let cells: Vec<_> = app
        .world_mut()
        .query::<(Entity, &CarryCell)>()
        .iter(app.world())
        .map(|(e, s)| (e, s.0))
        .collect();
    assert_eq!(cells.len(), 6);
    let pack = cells
        .iter()
        .find(|(_, s)| *s == CarrySlot::Pack(0))
        .unwrap()
        .0;
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .set(pack, bevy::input_focus::FocusCause::Navigated);
    app.world_mut().resource_mut::<BookView>().held_slot = Some(CarrySlot::Hand(Hand::Right));
    app.update();
    let _ = app
        .world_mut()
        .get_mut::<Container>(item)
        .unwrap()
        .solution
        .add(water, Units::whole(10));
    app.update();
    app.world_mut().get_mut::<InventorySlot>(item).unwrap().slot = CarrySlot::Pack(0);
    app.world_mut().resource_mut::<BookView>().held_slot = None;
    app.update();
    for (entity, slot) in cells {
        assert_eq!(app.world().get::<CarryCell>(entity).unwrap().0, slot);
    }
    assert_eq!(
        app.world()
            .resource::<bevy::input_focus::InputFocus>()
            .get(),
        Some(pack)
    );
    assert!(matches!(
        app.world().get::<PanelAction>(pack),
        Some(PanelAction::CarrySlotClicked(CarrySlot::Pack(0), true))
    ));
    assert!(
        app.world().get::<TooltipSource>(pack).is_some(),
        "known moved contents retain their tooltip"
    );
}

#[test]
fn every_carry_slot_has_exactly_one_place_in_the_panel_order() {
    // `carried_items` sorts by this so the signature comparison is stable;
    // two slots sharing a key would make the order depend on query
    // iteration, and the panel would rebuild every frame.
    let mut seen: Vec<_> = crate::containers::all_carry_slots()
        .map(carry_slot_order)
        .collect();
    let total = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), total, "every slot needs its own sort key");
    assert_eq!(
        total,
        2 + BACKPACK_SLOTS as usize,
        "two hands and the whole pack"
    );
}

/// Two clicks in the backpack must reach the authority as one move.
///
/// The book's own controls are handled before `handle_panel_clicks`'
/// machine guard, so this has to work with no machine open at all - a
/// chemist rearranging their pack in the middle of a corridor is the
/// normal case, not the exception.
#[test]
fn placing_a_carried_item_sends_one_move_and_clears_the_selection() {
    let mut app = panel_click_app();
    app.world_mut()
        .spawn((LocalPlayer, InteractionMode::ReadingBook(None)));

    let right = CarrySlot::Hand(Hand::Right);
    let pack = CarrySlot::Pack(2);

    // Pick up the right hand. Nothing crosses the wire yet: the authority
    // has no business knowing what a chemist is looking at.
    let click = app
        .world_mut()
        .spawn((
            Interaction::Pressed,
            PanelAction::CarrySlotClicked(right, true),
        ))
        .id();
    app.update();
    assert_eq!(app.world().resource::<BookView>().held_slot, Some(right));
    let messages = app
        .world()
        .resource::<Messages<crate::containers::MoveItemRequested>>();
    assert_eq!(messages.get_cursor().read(messages).count(), 0);

    // Place it into an empty pack cell.
    app.world_mut().entity_mut(click).despawn();
    app.world_mut().spawn((
        Interaction::Pressed,
        PanelAction::CarrySlotClicked(pack, false),
    ));
    app.update();

    assert_eq!(
        app.world().resource::<BookView>().held_slot,
        None,
        "placing an item must clear the selection, or the next click moves it again"
    );
    let messages = app
        .world()
        .resource::<Messages<crate::containers::MoveItemRequested>>();
    let mut cursor = messages.get_cursor();
    let sent: Vec<_> = cursor.read(messages).collect();
    assert_eq!(sent.len(), 1, "two clicks are one move, not two");
    assert_eq!((sent[0].from, sent[0].to), (right, pack));
}

/// Switching tab drops a half-finished move.
///
/// A selection that survived the tab would have the backpack open next
/// time already holding something, with no visible cue why the next click
/// moved an item the chemist had forgotten they picked up.
#[test]
fn leaving_the_backpack_tab_forgets_what_was_picked_up() {
    let mut app = panel_click_app();
    app.world_mut()
        .spawn((LocalPlayer, InteractionMode::ReadingBook(None)));
    app.world_mut().resource_mut::<BookView>().held_slot = Some(CarrySlot::Pack(0));

    app.world_mut().spawn((
        Interaction::Pressed,
        PanelAction::ShowBookTab(BookTab::Recipes),
    ));
    app.update();

    let view = app.world().resource::<BookView>();
    assert_eq!(view.tab, BookTab::Recipes);
    assert_eq!(view.held_slot, None);
}

#[test]
fn book_pages_never_grow_back_into_an_unbounded_list() {
    let (db, _) = book_fixture();
    let total = db.reactions.recipe_count();
    let (page, pages, first, last) = book_page_window(total, usize::MAX);
    assert_eq!(pages, total.div_ceil(BOOK_PAGE_SIZE));
    assert_eq!(
        page,
        pages - 1,
        "a stale page selection clamps to the final page"
    );
    assert_eq!(last, total);
    assert!(last - first <= BOOK_PAGE_SIZE);

    assert_eq!(book_page_window(0, 5), (0, 1, 0, 0));
}

#[test]
fn the_known_method_names_agitation_sides_station_and_time() {
    let (db, _) = book_fixture();
    let bicaridine = db.reactions.find("bicaridine").unwrap();
    let preparation = preparation_line(&db, bicaridine);
    let conditions = condition_line(bicaridine);

    assert!(preparation.contains("Synthesis bench"));
    assert!(preparation.contains("Inaprovaline"));
    assert!(preparation.contains("Carbon"));
    assert!(conditions.contains("4–8s"));

    let starter = db.reactions.find("inaprovaline").unwrap();
    assert!(preparation_line(&db, starter).contains("ChemMaster"));
    assert!(condition_line(starter).contains("instant"));

    let phlogiston = db.reactions.find("phlogiston").unwrap();
    assert!(condition_line(phlogiston).contains("detonates above 420.0K"));
}

#[test]
fn the_known_profile_lists_body_crash_routes_and_world_behavior() {
    let (db, _) = book_fixture();
    let mut app = App::new();
    design_preview::resources(&mut app);
    let meth = db.reagents.get(db.reagent("methamphetamine"));
    let meth_lines = rendered_effects(app.world_mut(), meth);
    assert!(meth_lines.contains("BODILY EFFECTS"));
    assert!(meth_lines.contains("AFTEREFFECTS"));
    assert!(meth_lines.contains("APPLICATION ROUTES"));

    let napalm = db.reagents.get(db.reagent("napalm"));
    let napalm_lines = rendered_effects(app.world_mut(), napalm);
    assert!(napalm_lines.contains("WORLD BEHAVIOR"));
    assert!(napalm_lines.contains("flammable"));
    assert!(napalm_lines.contains("slippery"));
}

/// Read the production UI entities, rather than a parallel text-only profile.
fn rendered_effects(world: &mut World, reagent: &chem_sim::Reagent) -> String {
    let root = world.resource_scope(|world, icons: Mut<BookIconAssets>| {
        world
            .commands()
            .spawn(Node::default())
            .with_children(|parent| effects_dashboard(parent, reagent, &icons))
            .id()
    });
    world.flush();
    let text = world
        .query::<&Text>()
        .iter(world)
        .map(|text| text.0.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    world.despawn(root);
    text
}

#[test]
fn every_crafted_profile_shows_populated_effects_and_omits_empty_sections() {
    let (db, _) = book_fixture();
    let mut app = App::new();
    design_preview::resources(&mut app);
    for reaction in db.reactions.iter() {
        for product in reaction.product_ids() {
            let reagent = db.reagents.get(product);
            let lines = rendered_effects(app.world_mut(), reagent);
            for heading in ["CHEMICAL PROFILE", "BODILY EFFECTS", "APPLICATION ROUTES"] {
                assert!(
                    lines.contains(heading),
                    "{} has no {heading} reference-book line",
                    reagent.key
                );
            }
            for (heading, present) in [
                ("OVERDOSE EFFECTS", !reagent.overdose_effects.is_empty()),
                ("CRITICAL OVERDOSE", !reagent.critical_effects.is_empty()),
                ("AFTEREFFECTS", !reagent.after_effects.is_empty()),
                ("WORLD BEHAVIOR", !reagent.world_effects.is_empty()),
            ] {
                assert_eq!(
                    lines.contains(heading),
                    present,
                    "{}: {heading}",
                    reagent.key
                );
            }
            for effects in [
                &reagent.effects,
                &reagent.overdose_effects,
                &reagent.critical_effects,
                &reagent.after_effects,
            ] {
                if !effects.is_empty() {
                    assert!(
                        lines.contains(&effect_list(effects)),
                        "{} lost effect details",
                        reagent.key
                    );
                }
            }
            for effect in &reagent.world_effects {
                assert!(
                    lines.contains(&world_effect_text(effect)),
                    "{} lost world behavior",
                    reagent.key
                );
            }
        }
    }
}

#[test]
fn every_authored_recipe_reaches_the_visual_presentation_model() {
    let (db, _) = book_fixture();
    assert_eq!(
        db.reactions.recipe_count(),
        147,
        "update the visual audit when recipe breadth changes"
    );

    for reaction in db.reactions.iter() {
        let product = reaction
            .products
            .first()
            .map(|(id, _)| db.reagents.get(*id));
        let view = RecipePresentation::new(reaction, product);

        assert_eq!(
            view.input_count,
            reaction.reactants.len() + reaction.catalysts.len()
        );
        assert_eq!(view.catalyst_count, reaction.catalysts.len());
        assert_eq!(
            view.ph.is_some(),
            reaction.min_ph.is_some() || reaction.max_ph.is_some()
        );
        assert_eq!(view.minimum_purity.is_some(), reaction.min_purity.is_some());
        assert_eq!(view.overheat.is_some(), reaction.overheat_temp.is_some());
        assert!(!view.temperature.is_empty());
        assert!(!view.processing.is_empty());

        if let (Some(reagent), Some(profile)) = (product, view.profile.as_ref()) {
            assert_eq!(profile.ph, reagent.ph);
            assert_eq!(profile.controlled, reagent.controlled);
            assert_eq!(profile.explosive, reagent.explosive.is_some());
            assert_eq!(profile.bodily_effects, reagent.effects.len());
            assert_eq!(profile.targeted_purges, reagent.targeted_purges.len());
            assert_eq!(profile.overdose_effects, reagent.overdose_effects.len());
            assert_eq!(profile.critical_effects, reagent.critical_effects.len());
            assert_eq!(profile.after_effects, reagent.after_effects.len());
            assert_eq!(profile.world_effects, reagent.world_effects.len());
        }
    }
}

// -- the standing board's campaign notice ------------------------------

fn campaign_at(reveal: Reveal) -> Campaign {
    let mut campaign = Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 4);
    campaign.sole_mut().reveal = reveal;
    campaign
}

#[test]
fn the_board_says_nothing_while_the_antagonist_is_hidden() {
    // The board is a public notice. Before the station has worked anything
    // out, there is nothing public to post - and posting early would hand
    // the player the answer the whole arc is built around.
    assert!(arc_headline(
        &campaign_at(Reveal::Hidden),
        campaign_at(Reveal::Hidden).sole(),
        None
    )
    .is_none());
}

#[test]
fn a_discovered_lead_is_posted_without_naming_the_antagonist() {
    let hidden = campaign_at(Reveal::Hidden);
    let headline =
        arc_headline_with_case(&hidden, hidden.sole(), None, Some("Clamp found.".into()))
            .expect("physical evidence is public");
    assert_eq!(headline.case_line.as_deref(), Some("Clamp found."));
    assert!(headline.name.is_none(), "a lead is not a name");
    assert!(!headline.cleanup_only);
}

#[test]
fn a_suspected_antagonist_is_announced_without_being_named() {
    let headline = arc_headline(
        &campaign_at(Reveal::Suspected),
        campaign_at(Reveal::Suspected).sole(),
        None,
    )
    .expect("something is on the board once the station suspects");
    assert!(
        headline.name.is_none(),
        "suspecting something is not the same as knowing what it is"
    );
}

#[test]
fn a_named_antagonist_is_named() {
    let headline = arc_headline(
        &campaign_at(Reveal::Named),
        campaign_at(Reveal::Named).sole(),
        None,
    )
    .expect("a named antagonist belongs on the board");
    assert_eq!(
        headline.name.as_deref(),
        Some("the Cult"),
        "with no script loaded it should still fall back to the short label"
    );
}

#[test]
fn a_resolved_arc_is_always_safe_to_post() {
    // Even one that ended while still officially hidden: it is over, and
    // the board has to be able to say how it went.
    let mut lost = campaign_at(Reveal::Hidden);
    lost.sole_mut().outcome = Some(crate::arc::ArcOutcome::PlotSucceeded);

    let headline = arc_headline(&lost, lost.sole(), None).expect("a finished arc is public");
    assert_eq!(headline.resolved, Some(false));
    assert!(headline.name.is_some(), "there is nothing left to protect");
}

#[test]
fn the_board_counts_the_counter_track() {
    let mut campaign = campaign_at(Reveal::Named);
    campaign.sole_mut().countered = vec![true, true, false, false];

    let headline = arc_headline(&campaign, campaign.sole(), None).unwrap();
    assert_eq!((headline.countered, headline.total), (2, 4));
}

#[test]
fn old_cult_cleanup_remains_visible_without_naming_a_new_hidden_antagonist() {
    let script: crate::cult::CultScript =
        ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
    let mut campaign = campaign_at(Reveal::Hidden);
    campaign
        .sole_mut()
        .objectives
        .resize(script.guard_ward_index(0) + 1, false);
    campaign.sole_mut().objectives[0] = true;
    campaign.sole_mut().outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
    let arc = campaign.active[0].clone();
    campaign.cult_aftermath.advance(&arc, &script);
    campaign.cult_aftermath.sites[0].cleared = true;
    let mut next = Campaign::new(crate::arc::AntagId::Spy, crate::arc::Mode::Chemist, 4);
    next.cult_aftermath = campaign.cult_aftermath;
    let headline = arc_headline(&next, next.sole(), None).unwrap();
    assert!(headline.name.is_none());
    assert_eq!(headline.incidents, 0);
    assert_eq!(headline.cult_pending, 5);
    assert_eq!(headline.cult_spent, 5);
    assert!(headline.cleanup_only);
    assert_eq!(
        headline.cult_next.as_deref(),
        Some("Etched Medical wall panel")
    );
    for site in &mut next.cult_aftermath.sites {
        site.cleared = true;
    }
    assert!(arc_headline(&next, next.sole(), None).is_none());
}

fn spy_and_blob() -> Campaign {
    use crate::arc::{AntagId, CampaignId};
    let mut roster = Campaign::new(AntagId::Spy, crate::arc::Mode::Chemist, 0);
    let mut blob = roster.sole().clone();
    blob.id = CampaignId(2);
    blob.antag = AntagId::Blob;
    roster.active.push(blob);
    roster
}

#[test]
fn the_board_posts_each_discovered_arc_and_hides_the_undiscovered_one() {
    use crate::arc::AntagId;
    let mut roster = spy_and_blob();
    roster.active_by_antag_mut(AntagId::Blob).unwrap().reveal = Reveal::Suspected;

    let notices = board_notices(&roster, None, &[]);
    assert_eq!(notices.len(), 1, "the hidden Spy posts nothing");
    assert!(notices[0].name.is_none() && notices[0].case_line.is_none());

    let notices = board_notices(&roster, None, &[(AntagId::Spy, "Clamp found.".into())]);
    let cases: Vec<_> = notices.iter().map(|n| n.case_line.as_deref()).collect();
    assert_eq!(
        cases,
        vec![Some("Clamp found."), None],
        "the Spy's lead goes on the Spy's notice only"
    );
}

#[test]
fn two_hidden_arcs_share_one_cult_cleanup_notice() {
    let script: crate::cult::CultScript =
        ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
    let mut cult = campaign_at(Reveal::Hidden);
    cult.sole_mut()
        .objectives
        .resize(script.guard_ward_index(0) + 1, false);
    cult.sole_mut().outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
    let arc = cult.active[0].clone();
    cult.cult_aftermath.advance(&arc, &script);

    let mut roster = spy_and_blob();
    roster.cult_aftermath = cult.cult_aftermath;
    let notices = board_notices(&roster, None, &[]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].cleanup_only);

    roster.active[1].reveal = Reveal::Named;
    let notices = board_notices(&roster, None, &[]);
    assert_eq!(notices.len(), 1, "the cleanup rides on the real notice");
    assert!(!notices[0].cleanup_only && notices[0].cult_sites > 0);
}

#[test]
fn the_delivery_window_lists_who_is_waiting_and_offers_to_hear_them() {
    let mut app = App::new();
    design_preview::resources(&mut app);
    design_preview::prepare(&mut app, "delivery-window");
    app.update();
    let shown: Vec<String> = app
        .world_mut()
        .query::<&Text>()
        .iter(app.world())
        .map(|text| text.0.clone())
        .collect();
    for line in [
        "Engineer Okafor",
        "Waiting to speak",
        "Grower Chen",
        "EMPTY",
    ] {
        assert!(shown.iter().any(|shown| shown == line), "missing {line:?}");
    }
    assert!(shown.iter().any(|line| line.contains("to treat poisoning")));
    assert_eq!(
        shown
            .iter()
            .filter(|line| *line == "AWAITING MATCH")
            .count(),
        2
    );
    // Only the visitor waiting at the hatch can be heard; the one already
    // holding an order is waiting for the delivery instead.
    let hear: Vec<u64> = app
        .world_mut()
        .query::<&PanelAction>()
        .iter(app.world())
        .filter_map(|action| match action {
            PanelAction::HearRequest(_, id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(hear, [3]);
}
