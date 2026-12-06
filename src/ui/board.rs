//! The standing board: lab service, station intelligence, shop and radio.

use super::*;

/// Lab service controls, the shop and the station's radio history share one
/// screen. Relationship records live in the anytime Social screen.
///
/// One panel rather than a modal, exactly like the old shift board: this is
/// per-player `InteractionMode`, and a modal would trap one chemist on a
/// summary screen while the other was still working the counter.
#[allow(clippy::too_many_arguments)]
pub(super) fn standing_board_body(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    stage: &BoardStage,
    arcs: &[ArcHeadline],
    radio: &RadioLog,
    radio_scroll: RadioScrollState,
    station: Option<&StationData>,
    catalog: Option<&ProduceCatalog>,
    recipes_known: usize,
    mastery: &crate::knowledge::mastery::Mastery,
    tanks: usize,
    shop_view: &ShopView,
    icons: &BookIconAssets,
    security_text: &str,
) {
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(20),
            row_gap: px(16),
            ..default()
        })
        .with_children(|columns| {
            columns
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(12),
                    flex_grow: 1.0,
                    flex_basis: px(330),
                    min_width: px(260),
                    ..default()
                })
                .with_children(|service| {
                    service.spawn(heading("LAB SERVICE"));
                    service.spawn(label(
                        format!("SHIFT {}", shift.shift_number),
                        14.0,
                        TEXT_SECONDARY,
                    ));
                    for arc in arcs {
                        draw_arc_warning(service, arc);
                    }
                    match stage {
                        BoardStage::Debrief(report) => {
                            draw_debrief(service, report);
                            draw_paycheck(service, shift);
                        }
                        _ => draw_sign_controls(service, shift, stage),
                    }
                    service
                        .spawn((
                            Node {
                                width: percent(100),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(10),
                                padding: UiRect::all(px(14)),
                                min_height: px(180),
                                border: UiRect::top(px(2)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            BackgroundColor(INSET_BG),
                            BorderColor::all(BOOK_ACCENT.with_alpha(0.45)),
                        ))
                        .with_children(|evidence| {
                            evidence.spawn(label("STATION INTELLIGENCE", 13.0, BOOK_ACCENT));
                            if !security_text.trim().is_empty() {
                                evidence.spawn(label(security_text, 14.0, TEXT));
                            }
                            for arc in arcs {
                                draw_arc_evidence(evidence, arc);
                            }
                            if security_text.trim().is_empty()
                                && !arcs
                                    .iter()
                                    .any(|arc| arc.resolved.is_none() || arc.cult_pending > 0)
                            {
                                evidence.spawn(label(
                                    "No investigation reports filed.",
                                    14.0,
                                    TEXT_SECONDARY,
                                ));
                            }
                        });
                });
            columns
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(10),
                    flex_grow: 1.3,
                    flex_basis: px(430),
                    min_width: px(280),
                    ..default()
                })
                .with_children(|shop_panel| {
                    shop::draw(
                        shop_panel,
                        shop_view,
                        shift,
                        icons,
                        station,
                        catalog,
                        recipes_known,
                        mastery,
                        tanks,
                    );
                });
        });
    panel.spawn(accent_rule(
        machine_accent(MachineKind::StandingBoard).with_alpha(0.45),
    ));
    panel.spawn(label("STATION RADIO", 13.0, TEXT_SECONDARY));
    let mut pane = panel.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            max_height: vh(16),
            overflow: Overflow::scroll_y(),
            ..default()
        },
        ScrollPosition(Vec2::new(0.0, radio_scroll.offset)),
        ScrollPane,
        RadioHistoryPane,
    ));
    if radio_scroll.at_bottom {
        pane.insert(ScrollToRadioBottom);
    }
    pane.with_children(|scroll| draw_radio_history(scroll, radio));
}

pub(super) fn department_icon(department: Department) -> BookIcon {
    match department {
        Department::Medical => BookIcon::Heal,
        Department::Security => BookIcon::Controlled,
        Department::Engineering => BookIcon::ReactionChamber,
        Department::Cargo => BookIcon::Inputs,
        Department::Service => BookIcon::Orders,
        Department::Botany => BookIcon::RawReagent,
        Department::Bridge => BookIcon::Recorded,
    }
}

pub(super) fn relationship_label(tier: RelationshipTier) -> &'static str {
    match tier {
        RelationshipTier::Burned => "Burned",
        RelationshipTier::Wary => "Wary",
        RelationshipTier::Neutral => "Neutral",
        RelationshipTier::Trusted => "Trusted",
    }
}

pub(super) fn relationship_color(tier: RelationshipTier) -> Color {
    match tier {
        RelationshipTier::Burned => ERROR_TEXT,
        RelationshipTier::Wary => Color::srgb(0.92, 0.72, 0.34),
        RelationshipTier::Neutral => TEXT_DIM,
        RelationshipTier::Trusted => GOOD_TEXT,
    }
}

pub(super) fn outcome_label(outcome: FavorOutcome) -> &'static str {
    match outcome {
        FavorOutcome::Unresolved => "No personal outcome yet",
        FavorOutcome::Helped => "You helped them",
        FavorOutcome::Compromised => "The last favor became complicated",
        FavorOutcome::Refused => "You refused their last request",
        FavorOutcome::Deceived => "Their last explanation did not hold up",
    }
}

pub(super) fn personal_history_label(history: PersonalHistory) -> &'static str {
    match history {
        PersonalHistory::New => "No shared personal history yet",
        PersonalHistory::InProgress => "A personal matter is still unfolding",
        PersonalHistory::Established => "You have an established history together",
    }
}

pub(super) fn standing_label(standing: i32) -> &'static str {
    if standing > 0 {
        "Good"
    } else if standing < 0 {
        "Strained"
    } else {
        "Unproven"
    }
}

pub(super) fn signed_standing(standing: i32) -> String {
    if standing > 0 {
        format!("+{standing}")
    } else {
        standing.to_string()
    }
}

pub(super) fn draw_department_order(pane: &mut ChildSpawnerCommands, order: &DepartmentOrderLine) {
    let accent = match order.stage {
        OrderStage::Active => BOOK_ACCENT,
        OrderStage::Waiting => Color::srgb(0.92, 0.78, 0.36),
        OrderStage::Walking => TEXT_DIM,
    };
    pane.spawn((
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            padding: UiRect::all(px(11)),
            row_gap: px(5),
            border: UiRect::left(px(3)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(BOOK_INSET),
        BorderColor::all(accent),
    ))
    .with_children(|card| {
        card.spawn(Node {
            align_items: AlignItems::Center,
            column_gap: px(10),
            flex_wrap: FlexWrap::Wrap,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(order.name.clone(), 15.0, TEXT));
            header.spawn(label(order.stage.label(), 11.0, accent));
        });
        match &order.detail {
            Some((plea, requirements)) => {
                card.spawn(label(plea.clone(), 13.0, TEXT_DIM));
                card.spawn(label(requirements.clone(), 14.0, BOOK_ACCENT));
                card.spawn((
                    label("", 12.0, TEXT_DIM),
                    crate::order_intake::ui::Countdown(order.entity),
                ));
            }
            None if order.stage == OrderStage::Waiting => {
                card.spawn(label(
                    "At the window. Talk to them to hear the request.",
                    12.0,
                    TEXT_DIM,
                ));
            }
            None => {
                card.spawn(label("Walking to the window.", 12.0, TEXT_DIM));
            }
        }
    });
}

/// The player-facing name for a response.
///
/// Plain verbs rather than system names: the panel is a record of a
/// conversation, so it says what the player would have said.
pub(super) fn approach_answer_label(response: &crate::utility_ai::DealResponse) -> &'static str {
    use crate::utility_ai::DealResponse as R;
    match response {
        R::Cooperate => "Agree",
        R::Negotiate => "Offer less",
        R::Counteroffer { .. } => "Offer something else",
        R::Delay => "Put them off",
        R::Refuse => "Say no",
        // Named separately because they are different acts, not one act with a
        // setting: each hands over something physically different and is caught
        // by a different means.
        R::Deceive { method } => match method {
            crate::utility_ai::DeceptionMethod::Diluted => "Water it down",
            crate::utility_ai::DeceptionMethod::Substituted => "Swap it for something else",
            crate::utility_ai::DeceptionMethod::Marked => "Agree, but mark it",
        },
        R::Report => "Tell Security",
    }
}

/// What each answer actually does, in the terms the player can act on.
///
/// States the trade rather than the mechanism — no meters, no numbers. The
/// hints for `Say no` and `Tell Security` are deliberately different: refusing
/// closes the offer, reporting closes it *and* spends the player's standing
/// with the people who make such offers.
pub(super) fn approach_answer_hint(response: &crate::utility_ai::DealResponse) -> &'static str {
    use crate::utility_ai::DealResponse as R;
    match response {
        R::Cooperate => "Hand over exactly what they asked for. Best terms, and they will have it.",
        R::Negotiate => "Supply part of it for part of the reward.",
        R::Counteroffer { .. } => "Offer a safer substitute instead. Worth less to them.",
        R::Delay => "Say nothing yet. They will ask again.",
        R::Refuse => "Turn them down. The offer goes away.",
        R::Deceive { method } => match method {
            crate::utility_ai::DeceptionMethod::Diluted => {
                "Hand over less than you promised. Shows up in the dose, if it is used."
            }
            crate::utility_ai::DeceptionMethod::Substituted => {
                "Hand over something else under the same label. The chemistry will not match."
            }
            crate::utility_ai::DeceptionMethod::Marked => {
                "Hand over the real thing, tagged. Traceable back to you if anyone looks."
            }
        },
        R::Report => "Take it to Security. Closes the offer and costs you off-book access.",
    }
}

pub(super) fn draw_resident_record(
    panel: &mut ChildSpawnerCommands,
    resident: &ResidentSocialSnapshot,
) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(11)),
                row_gap: px(6),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
            BorderColor::all(relationship_color(resident.relationship.tier)),
        ))
        .with_children(|record| {
            record
                .spawn(Node {
                    align_items: AlignItems::Center,
                    column_gap: px(10),
                    flex_wrap: FlexWrap::Wrap,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(resident.name.clone(), 18.0, TEXT));
                    if resident.relationship_tracked {
                        header.spawn(label(
                            relationship_label(resident.relationship.tier).to_uppercase(),
                            11.0,
                            relationship_color(resident.relationship.tier),
                        ));
                    }
                });
            if resident.relationship_tracked {
                record.spawn(label(
                    personal_history_label(resident.relationship.personal_history),
                    12.0,
                    TEXT_DIM,
                ));
                record.spawn(label(
                    outcome_label(resident.relationship.last_outcome),
                    12.0,
                    TEXT_DIM,
                ));
            }
            // A live approach, if this person has made one. Deliberately not
            // labelled "illicit": the panel states the terms the player was
            // given and lets them judge, rather than tagging the character as
            // a criminal, which would hand the player an answer the station
            // has not earned.
            if let Some(approach) = &resident.approach {
                record.spawn(label("THEY ASKED YOU FOR", 13.0, BOOK_ACCENT));
                record.spawn(label(
                    format!("{} — {} units", approach.reagent, approach.amount),
                    13.0,
                    TEXT,
                ));
                record.spawn(label(
                    match &approach.answered {
                        Some(response) => {
                            format!("You said: {}", approach_answer_label(response))
                        }
                        None => "You have not answered yet.".to_string(),
                    },
                    12.0,
                    TEXT_DIM,
                ));
                record.spawn(wrap_row()).with_children(|choices| {
                    for option in &approach.options {
                        let chosen = approach.answered.as_ref() == Some(option);
                        let mut entity = choices.spawn(icon_control(
                            PanelAction::AnswerApproach(resident.name.clone(), option.clone()),
                            approach_answer_label(option).to_string(),
                            approach_answer_hint(option),
                            170.0,
                            52.0,
                        ));
                        entity.with_children(|card| {
                            card.spawn(label(approach_answer_label(option), 13.0, TEXT));
                        });
                        if chosen {
                            entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                        }
                    }
                });
            }

            record.spawn(label(
                "REMEMBERED DIALOGUE · NEWEST FIRST",
                13.0,
                BOOK_ACCENT,
            ));
            if resident.history.lines.is_empty() {
                record.spawn(label(
                    "No conversation with this resident has been recorded in this save.",
                    12.0,
                    TEXT_DIM,
                ));
            } else {
                for (index, line) in resident.history.lines.iter().rev().enumerate() {
                    let latest = index == 0;
                    record
                        .spawn((
                            Node {
                                width: percent(100),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(4),
                                padding: UiRect::axes(px(9), px(6)),
                                border: UiRect::left(px(2)),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(if latest {
                                Color::srgba(0.12, 0.20, 0.25, 0.95)
                            } else {
                                Color::srgba(0.11, 0.13, 0.16, 0.9)
                            }),
                            BorderColor::all(if latest { BOOK_ACCENT } else { Color::NONE }),
                        ))
                        .with_children(|entry| {
                            entry.spawn(label(
                                if latest {
                                    format!("LATEST · {}", line.timestamp_label())
                                } else {
                                    line.timestamp_label()
                                },
                                11.0,
                                if latest { BOOK_ACCENT } else { TEXT_DIM },
                            ));
                            entry.spawn(label(
                                format!("{}: {}", line.speaker, line.text),
                                12.0,
                                TEXT,
                            ));
                        });
                }
            }
        });
}

/// The station's radio history, oldest first - the same order the small
/// always-on HUD feed reads, just the whole log instead of its last few
/// lines.
///
/// Rendered declaratively from whatever snapshot `BoardView` supplied this
/// rebuild, not patched in place: `radio_scroll_state` carries the reader's
/// offset (or bottom-pinning) across each rebuild, and
/// `PanelSignature.department_standing` already forces a rebuild on
/// essentially every delivery anyway, so this is current whenever the board
/// legitimately redraws for any other reason.
#[derive(Component)]
pub(super) struct RadioHistoryPane;

#[derive(Component)]
pub(super) struct ScrollToRadioBottom;

pub(super) fn finish_radio_auto_scroll(
    mut commands: Commands,
    mut panes: Query<(Entity, &mut ScrollPosition, &ComputedNode), With<ScrollToRadioBottom>>,
) {
    for (entity, mut position, computed) in &mut panes {
        let limit = (computed.content_size().y - computed.size().y).max(0.0);
        position.y = limit;
        // A zero limit may simply mean layout has not run for this new pane
        // yet. Leave the marker for one more frame in that case.
        if limit > 0.0 || computed.size().y > 0.0 {
            commands.entity(entity).remove::<ScrollToRadioBottom>();
        }
    }
}

pub(super) fn draw_radio_history(panel: &mut ChildSpawnerCommands, radio: &RadioLog) {
    panel.spawn(label("Radio log", 15.0, TEXT));
    if radio.entries.is_empty() {
        panel.spawn(label("Nothing on the wire yet.", 12.0, TEXT_DIM));
        return;
    }
    for entry in &radio.entries {
        draw_radio_row(panel, entry);
    }
}

/// One line of radio history, shared by the board and the recent-radio overlay.
pub(super) fn draw_radio_row(panel: &mut ChildSpawnerCommands, entry: &RadioEntry) {
    let accent = radio_channel_color(entry.channel);
    let message = match entry.tone {
        RadioTone::Positive => Color::srgb(0.70, 0.90, 0.72),
        RadioTone::Negative => Color::srgb(0.92, 0.76, 0.72),
        RadioTone::Neutral => TEXT,
    };
    let marker = match entry.priority {
        RadioPriority::RedAlert => "  ·  RED ALERT",
        RadioPriority::StationWide => "  ·  STATION-WIDE",
        RadioPriority::Urgent => "  ·  URGENT",
        _ if entry.announcement => "  ·  ANNOUNCEMENT",
        _ => "",
    };
    let speaker = entry.speaker.as_deref().unwrap_or("Open carrier");
    panel
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(10), px(7)),
                row_gap: px(3),
                border: UiRect::left(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.09, 0.10, 0.12, 0.86)),
            BorderColor::all(accent),
        ))
        .with_children(|row| {
            row.spawn(label(
                format!(
                    "{}  ·  {}  ·  {}{}",
                    entry.channel.tag(),
                    entry.channel.label(),
                    speaker,
                    marker
                ),
                12.0,
                accent,
            ));
            row.spawn(label(entry.text.clone(), 13.0, message));
        });
}

/// The wallet line at the top of the shop: what can be spent now, and what
/// this shift has earned that only lands once it's called.
pub(super) fn draw_wallet(panel: &mut ChildSpawnerCommands, shift: &Shift) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(12)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|wallet| {
            wallet.spawn(label(format!("{} cr available", shift.credits), 21.0, TEXT));
            if !shift.called {
                let owed: u32 = shift.paycheck.values().sum();
                wallet.spawn(label(
                    format!("{owed} cr pending  |  paid at shift end"),
                    12.0,
                    TEXT_SECONDARY,
                ));
            }
        });
}

/// The debrief's paycheck: what was paid in, by department.
pub(super) fn draw_paycheck(panel: &mut ChildSpawnerCommands, shift: &Shift) {
    let total: u32 = shift.paycheck.values().sum();
    panel.spawn(label(format!("Paycheck  ¢{total}"), 15.0, TEXT));
    for (payer, amount) in &shift.paycheck {
        panel.spawn(label(format!("  {payer}  ¢{amount}"), 12.0, TEXT_DIM));
    }
}

/// The underworld's menu. Absent until the first illicit delivery opens it
/// (`Shift::underworld_open`); a purchase arrives by courier, in person.
pub(super) fn draw_underworld(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    icons: &BookIconAssets,
) {
    if shift.underworld_menu.is_empty() {
        return;
    }
    panel.spawn(label(
        "COURIER OFFERS",
        13.0,
        category_color(Some(Category::Illicit)),
    ));
    panel.spawn(label(
        "Paid here; delivered in person at the window.",
        13.0,
        TEXT_SECONDARY,
    ));
    panel.spawn(shop::product_grid()).with_children(|grid| {
        for item in &shift.underworld_menu {
            let (low, high) = item.amounts;
            let caption = if low == high {
                format!("{} {low}u", item.label)
            } else {
                format!("{} {low}-{high}u", item.label)
            };
            shop::offer(
                grid,
                &caption,
                "Courier delivery",
                item.price,
                shift.credits,
                PanelAction::Underworld(item.offer),
                if item.available {
                    shop::OfferState::Available
                } else {
                    shop::OfferState::Locked("Not yet available".to_string())
                },
                icons,
                &shop::OfferArt::Service(BookIcon::Illicit, "Transferred into held vessel"),
                category_color(Some(Category::Illicit)),
            );
        }
    });
}

/// One department's requisitions, priced by its standing.
pub(super) fn draw_department_shop(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    department: Department,
    station: Option<&StationData>,
    recipes_known: usize,
    icons: &BookIconAssets,
) {
    let kinds: Vec<_> = RequisitionKind::ALL
        .into_iter()
        .filter(|kind| kind.department() == department)
        .collect();
    if kinds.is_empty() {
        return;
    }
    panel.spawn(label(
        format!(
            "{}  |  standing {}",
            department.label(),
            signed_standing(shift.standing(department))
        ),
        14.0,
        shop::accent(department),
    ));
    panel.spawn(shop::product_grid()).with_children(|grid| {
        for kind in kinds {
            let locked = station
                .and_then(|station| station.config.requisition_unlocks_at(kind))
                .filter(|&at| recipes_known < at)
                .map(|at| format!("Unlocks at {at} recorded recipes"));
            shop::offer(
                grid,
                kind.label(),
                kind.blurb(),
                kind.price(shift),
                shift.credits,
                PanelAction::Requisition(kind),
                locked.map_or(shop::OfferState::Available, shop::OfferState::Locked),
                icons,
                &shop::OfferArt::requisition(kind),
                shop::accent(department),
            );
        }
    });
}

pub(super) fn draw_department_sellers(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    department: Department,
    catalog: Option<&ProduceCatalog>,
    station: Option<&StationData>,
    icons: &BookIconAssets,
) {
    let presentation = shop::SellerArt {
        icons,
        accent: shop::accent(department),
        station,
        catalog,
    };
    match department {
        Department::Botany => {
            if let Some(catalog) = catalog {
                let packs = catalog.packs().iter().map(|pack| {
                    (
                        pack.label.clone(),
                        pack.blurb.clone(),
                        pack.cost,
                        PanelAction::NpcPack(NpcRequisitionKind::IvyPack(pack.id)),
                    )
                });
                let crops = catalog.iter().filter(|kind| kind.plantable()).map(|kind| {
                    (
                        format!("Grow {}", kind.name),
                        format!(
                            "Ivy plants a bed of {} for Chemistry. When it is ripe, {} go to the Shared Storage locker. That bed is not feeding Service meanwhile, and Botany takes {} at most.",
                            kind.name,
                            crate::utility_ai::CROP_REQUEST_YIELD,
                            crate::utility_ai::MAX_CROP_REQUESTS,
                        ),
                        crate::shift::CROP_REQUEST_COST,
                        PanelAction::NpcPack(NpcRequisitionKind::IvyCrop(kind.id)),
                    )
                });
                let items: Vec<_> = packs.chain(crops).collect();
                draw_seller_section(
                    panel,
                    "Botanist Ivy",
                    shift.npc_standing("Botanist Ivy"),
                    shift.credits,
                    "Sells themed packs, or grows you a crop, off her own trust.",
                    &items,
                    presentation,
                );
            }
        }
        Department::Cargo => {
            if let Some(station) = station {
                let mut items: Vec<_> = station
                    .config
                    .supply
                    .personal_packs
                    .iter()
                    .enumerate()
                    .map(|(index, pack)| {
                        (
                            pack.label.clone(),
                            pack.blurb.clone(),
                            pack.cost,
                            PanelAction::NpcPack(NpcRequisitionKind::SatoPack(GlasswarePackId(
                                index as u32,
                            ))),
                        )
                    })
                    .collect();
                items.push((
                    "Water Gun".to_string(),
                    "Cheap and weak. Fires a broad airborne spray; nearby bodies share its dose, and missed liquid falls onto the floor."
                        .to_string(),
                    WATER_GUN_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::SatoWaterGun),
                ));
                draw_seller_section(
                    panel,
                    "Miner Sato",
                    shift.npc_standing("Miner Sato"),
                    shift.credits,
                    "Sells glassware directly, off his own trust - faster than waiting on the deficit check.",
                    &items,
                    presentation,
                );
            }
        }
        Department::Engineering => draw_seller_section(
            panel,
            "Tech Lindqvist",
            shift.npc_standing("Tech Lindqvist"),
            shift.credits,
            "Sells chemistry delivery tools, an overclock coil, and heavy melee tools.",
            &[
                (
                    "Overclock Coil".to_string(),
                    "Temporarily doubles the chamber's heating rate. Repurchasing tops up charges."
                        .to_string(),
                    OVERCLOCK_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistOverclock),
                ),
                (
                    "Syringe Gun".to_string(),
                    "A syringe with real range - draws and injects from well beyond arm's reach."
                        .to_string(),
                    SYRINGE_GUN_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistSyringeGun),
                ),
                (
                    "Pressure Sprayer".to_string(),
                    "A pressurized sprayer with a longer airborne arc. Nearby bodies share its broad spray; missed liquid lands on the floor."
                        .to_string(),
                    PRESSURE_SPRAYER_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistPressureSprayer),
                ),
                (
                    "Chemical Jet".to_string(),
                    "Fires a narrow 5u chemical jet. Aim its falling arc at bodies or exposed surfaces; missed liquid becomes a floor spill.".to_string(),
                    CHEMICAL_JET_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistChemicalJet),
                ),
                (
                    "Emergency Axe".to_string(),
                    crate::combat::MeleeKind::Axe.description().to_string(),
                    AXE_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistAxe),
                ),
                (
                    "Wrench".to_string(),
                    "Heavy steel. A slow swing that lands hard.".to_string(),
                    WRENCH_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistWrench),
                ),
            ],
            presentation,
        ),
        Department::Security => draw_seller_section(
            panel,
            crate::social::BEX,
            shift.npc_standing(crate::social::BEX),
            shift.credits,
            "Issues defensive melee tools to a chemist the Warden trusts to use them.",
            &[(
                "Security Baton".to_string(),
                "Light and quick, with a little more reach than a fist.".to_string(),
                BATON_COST,
                PanelAction::NpcPack(NpcRequisitionKind::BexBaton),
            ), (
                "Defensive Staff".to_string(),
                crate::combat::MeleeKind::Staff.description().to_string(),
                STAFF_COST,
                PanelAction::NpcPack(NpcRequisitionKind::BexStaff),
            )],
            presentation,
        ),
        // Bridge trades in information, not supplies, so it has no shop —
        // the same as Medical and Service.
        Department::Medical | Department::Service | Department::Bridge => {}
    }
}

/// One NPC's own personal shop - the individual-standing sibling of
/// [`draw_department_shop`], spending [`Shift::npc_standing`] rather than a
/// department average. Generic over the seller: `items` is already resolved
/// to `(label, blurb, cost, action)` tuples by the caller, since each
/// seller's own catalog (Ivy's produce packs, Sato's glassware packs,
/// Lindqvist's single tool) has a genuinely different payload shape with no
/// shared cross-seller RON schema.
pub(super) fn draw_seller_section(
    panel: &mut ChildSpawnerCommands,
    seller_name: &str,
    seller_standing: i32,
    credits: u32,
    seller_blurb: &str,
    items: &[(String, String, i32, PanelAction)],
    presentation: shop::SellerArt,
) {
    if items.is_empty() {
        return;
    }

    panel.spawn((
        label(
            format!(
                "{seller_name}  ·  standing {}",
                signed_standing(seller_standing)
            ),
            14.0,
            TEXT,
        ),
        Interaction::None,
        TooltipSource::new(seller_name, seller_blurb),
    ));
    panel.spawn(shop::product_grid()).with_children(|grid| {
        for (item_label, blurb, cost, action) in items {
            let art = match action {
                PanelAction::NpcPack(kind) => {
                    shop::OfferArt::npc(*kind, presentation.station, presentation.catalog)
                }
                _ => shop::OfferArt::item(ItemArt::Parcel),
            };
            shop::offer(
                grid,
                item_label,
                blurb,
                crate::shift::price_at(*cost, seller_standing),
                credits,
                action.clone(),
                shop::OfferState::Available,
                presentation.icons,
                &art,
                presentation.accent,
            );
        }
    });
}

/// The sign, and the second stage that ends the shift.
pub(super) fn draw_sign_controls(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    stage: &BoardStage,
) {
    panel.spawn(label(
        match stage {
            BoardStage::Open => "Taking requests.",
            BoardStage::WrappingUp { clear: false } => {
                "Sign is down. Someone is still at the counter - serve them, or wait them out."
            }
            BoardStage::WrappingUp { clear: true } => {
                "Sign is down and the counter is clear. Call it whenever you're ready."
            }
            // Drawn by `draw_debrief` instead; this function is never reached
            // with one.
            BoardStage::Debrief(_) => "",
        },
        13.0,
        TEXT_DIM,
    ));
    panel.spawn(wrap_row()).with_children(|row| {
        let caption = if shift.accepting_orders {
            "Stop taking requests"
        } else {
            "Start taking requests"
        };
        row.spawn(styled_button(
            caption,
            PanelAction::ToggleAcceptingOrders,
            if shift.accepting_orders {
                ButtonTone::ToggleOn
            } else {
                ButtonTone::Primary
            },
        ));

        // Only live once the sign is down *and* nobody is left waiting. Drawn
        // dead rather than hidden while the counter is busy, for the same
        // reason an unaffordable requisition is: a button that appears out of
        // nowhere is a button the player never learns exists.
        if let BoardStage::WrappingUp { clear } = stage {
            row.spawn(styled_button(
                "Call it a shift",
                PanelAction::CallItAShift,
                if *clear {
                    ButtonTone::Caution
                } else {
                    ButtonTone::Disabled
                },
            ));
        }
    });
}

/// The end-of-shift debrief.
///
/// Everything on it is a *difference* - this shift against the one before,
/// never the career total, which the HUD already shows and which nobody needs
/// two readouts of. That is the whole point of the beat: a career total only
/// ever goes up, so it can never tell you whether the last hour went well.
///
/// A panel body rather than a full-screen modal, deliberately. The world is
/// still running behind it: crew who were already at the counter are still
/// waiting, the arc is still drifting, and in co-op the other chemist is very
/// possibly still working. Stopping the game to show a summary would make
/// reading it a cost.
pub(super) fn draw_debrief(panel: &mut ChildSpawnerCommands, report: &ShiftReport) {
    panel.spawn(label(
        format!("SHIFT {} - DEBRIEF", report.number),
        18.0,
        TEXT,
    ));

    if report.is_quiet() {
        panel.spawn(label(
            "Nothing came in and nothing went out. Some shifts are like that.",
            13.0,
            TEXT_DIM,
        ));
    } else {
        panel.spawn(label(
            format!(
                "Delivered {}   ·   botched {}",
                report.delivered, report.botched
            ),
            15.0,
            if report.botched > report.delivered {
                ERROR_TEXT
            } else {
                TEXT
            },
        ));
    }

    if report.recipes > 0 {
        panel.spawn(label(
            format!(
                "{} new {} written up.",
                report.recipes,
                if report.recipes == 1 {
                    "recipe"
                } else {
                    "recipes"
                }
            ),
            13.0,
            GOOD_TEXT,
        ));
    }
    if report.research != 0 {
        // "Banked", not "earned": hints and dispenser tiers come out of the
        // same pot, so a productive shift that spent everything nets zero and
        // a shift that only shopped goes negative. See `ShiftReport::research`.
        panel.spawn(label(
            format!("Research banked  {:+}", report.research),
            13.0,
            if report.research < 0 { TEXT_DIM } else { TEXT },
        ));
    }

    if let Some(change) = report.condition_change {
        let (text, tone) = match change {
            ConditionChange::Improved => (
                "Station condition improved during this shift. Quality Chemistry support is making a difference.",
                GOOD_TEXT,
            ),
            ConditionChange::Deteriorated => (
                "Station condition deteriorated during this shift. Outstanding Chemistry support needs priority.",
                ERROR_TEXT,
            ),
        };
        panel.spawn(label(text, 13.0, tone));
    }

    panel.spawn(label("Standing", 15.0, TEXT));
    if report.standing.is_empty() {
        panel.spawn(label("  Nobody's opinion moved.", 12.0, TEXT_DIM));
    } else {
        for (department, delta) in &report.standing {
            panel.spawn(label(
                format!("  {}  {:+}", department.label(), delta),
                13.0,
                if *delta < 0 { ERROR_TEXT } else { GOOD_TEXT },
            ));
        }
    }

    panel.spawn(label(
        "Spend what you've earned before you open up again - requisitions are below.",
        12.0,
        TEXT_DIM,
    ));
    panel.spawn(row()).with_children(|row| {
        row.spawn(styled_button(
            "Open up again",
            PanelAction::OpenUpAgain,
            ButtonTone::Primary,
        ));
    });
}

/// The campaign notice at the top of the standing board.
///
/// Says as little as the station actually knows. At [`Reveal::Suspected`] that
/// is only "something is wrong" - [`ArcHeadline::name`] is `None` and there is
/// nothing here that could give the answer away early.
/// Only current threats get a headline. Resolved arcs remain in campaign history.
pub(super) fn draw_arc_warning(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.cleanup_only || arc.resolved == Some(true) {
        return;
    }
    let title = if arc.resolved == Some(false) {
        "STATION LOST".to_string()
    } else if let Some(name) = &arc.name {
        format!("ALERT - {name}")
    } else {
        "ALERT - SOMETHING IS ABOARD".to_string()
    };
    let accent = Color::srgb(1.0, 0.68, 0.54);
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(12)),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.17, 0.10, 0.09)),
            BorderColor::all(accent),
        ))
        .with_children(|notice| {
            notice.spawn(label(title, 15.0, accent));
            notice.spawn(label(
                if arc.resolved == Some(false) {
                    "Command has stopped answering."
                } else {
                    "A current threat has been reported on the station. Review the leads below."
                },
                13.0,
                TEXT,
            ));
        });
}

pub(super) fn draw_arc_evidence(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.resolved.is_some() && arc.cult_pending == 0 {
        return;
    }
    if !arc.cleanup_only && arc.resolved.is_none() {
        let detail = if arc.module {
            "Reported out on the station. Investigate the physical evidence.".to_string()
        } else if arc.name.is_none() {
            "Command has not identified the threat. Departments are filing unexplained requests."
                .to_string()
        } else if arc.total > 0 && arc.support_only {
            format!(
                "Support reports: {} / {}. Findings point toward direct intervention.",
                arc.countered, arc.total
            )
        } else if arc.total > 0 {
            format!(
                "Countermeasures: {} / {}. Departments are requesting the rest.",
                arc.countered, arc.total
            )
        } else {
            "Departments are investigating.".to_string()
        };
        panel.spawn(label(detail, 14.0, TEXT_SECONDARY));
    }
    if arc.incidents > 0 && arc.resolved.is_none() {
        let status = if arc.finale_active {
            "Chapel rite active - sealing required before the countdown ends."
        } else if arc.treated_incidents >= crate::cult::FINALE_WARDS {
            "Source exposed - the Chapel focus can be confronted."
        } else if arc.treated_incidents >= 3 {
            "Outer wards failing - the pattern is drawing toward a source."
        } else if arc.treated_incidents > 0 {
            "Pattern emerging - direct intervention is weakening it."
        } else {
            "Ritual signs documented - none neutralised yet."
        };
        panel.spawn(label(format!("Case file: {status}"), 14.0, TEXT));
    }
    if let (Some(case), None) = (&arc.case_line, arc.resolved) {
        panel.spawn(label(format!("Case file: {case}"), 14.0, TEXT));
    }
    if let Some(id) = arc.incident_guide {
        panel.spawn(wrap_row()).with_children(|row| {
            row.spawn(styled_button("Open incident in Field Manual", PanelAction::OpenIncident(id), ButtonTone::Primary));
        });
    }
    if !arc.exposed.is_empty() && arc.resolved.is_none() {
        panel.spawn(label(
            format!("Persons of interest: {}.", arc.exposed.join(", ")),
            14.0,
            TEXT,
        ));
    }
    draw_cult_cleanup(panel, arc);
}

pub(super) fn draw_cult_cleanup(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.cult_sites > 0 {
        let cleanup = if arc.cult_pending == 0 {
            "Cleanup: all known sites cleared.".to_string()
        } else {
            format!(
                "Cleanup: {} sites remain ({} spent). Space Cleaner for residue; empty hands for spent shrines, caches and banners.",
                arc.cult_pending, arc.cult_spent
            )
        };
        panel.spawn(label(cleanup, 12.0, TEXT_DIM));
        if let Some(site) = &arc.cult_next {
            panel.spawn(label(
                format!("Next cleanup report: {site}."),
                12.0,
                TEXT_DIM,
            ));
        }
    }
}
