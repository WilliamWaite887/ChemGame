//! The deliberate supply handoff and the focused medicine comparison share
//! the normal manual, scoring and chemical simulation.
use super::*;

/// What is in the Medical donation box, as the panel draws it.
///
/// Only visible container information belongs here. A plausible label does
/// not certify the chemistry, and this readout must not identify its contents.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct DonationBox {
    loaded: Vec<BoxedBottle>,
    /// The labels of a sent donation still waiting for a medic.
    sealed: Option<Vec<String>>,
}

#[derive(Clone, PartialEq, Eq)]
struct BoxedBottle {
    item: StoredItem,
    amount: Units,
    /// Why Medical would refuse it. The server judges the same things again.
    problem: Option<&'static str>,
}

/// What one of the box's positions shows.
enum Tile<'a> {
    Loaded(&'a BoxedBottle),
    Sent(&'a str),
    Empty,
}

impl DonationBox {
    pub(super) fn read(intake: Entity, view: &StorageView, containers: &SlotContents) -> Self {
        let loaded = stored_in(intake, &view.stored)
            .into_iter()
            .map(|item| {
                let container = containers.get(item).ok().map(|(container, _)| container);
                let labelled = view
                    .written
                    .get(item)
                    .is_ok_and(|label| !label.0.trim().is_empty());
                let amount = container.map_or(Units::ZERO, |c| c.solution.total_volume());
                let problem = if !amount.is_positive() {
                    Some("Empty")
                } else if !labelled {
                    Some("No label")
                } else if container
                    .is_some_and(|c| chem_sim::is_reacting(&c.solution, &view.db.reactions))
                {
                    Some("Still reacting")
                } else {
                    None
                };
                BoxedBottle {
                    item: describe_item(item, view, containers),
                    amount,
                    problem,
                }
            })
            .collect();
        Self {
            loaded,
            sealed: view.sealed.get(intake).ok().map(|sealed| sealed.0.clone()),
        }
    }

    fn can_donate(&self) -> bool {
        self.sealed.is_none()
            && !self.loaded.is_empty()
            && self.loaded.iter().all(|bottle| bottle.problem.is_none())
    }
}

/// One position in the box, drawn like a carry slot: a loaded bottle shows its
/// liquid and is pressed to take it back.
fn box_tile(row: &mut ChildSpawnerCommands, icons: &BookIconAssets, tile: Tile, warning: Color) {
    const WIDTH: f32 = 112.0;
    const TILE_HEIGHT: f32 = 76.0;
    let mut cell = match &tile {
        Tile::Loaded(bottle) => row.spawn(icon_control(
            PanelAction::Take(bottle.item.item),
            format!("Take {}", bottle.item.name),
            bottle.item.detail.clone(),
            WIDTH,
            TILE_HEIGHT,
        )),
        _ => row.spawn(BackgroundColor(SECTION_BG)),
    };
    // A second insert, not a `Node` in the spawn: `icon_control` already
    // carries one, and a duplicate in one bundle panics when drawn.
    cell.insert(Node {
        width: px(WIDTH),
        min_height: px(TILE_HEIGHT),
        padding: UiRect::all(px(6)),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::SpaceBetween,
        align_items: AlignItems::Center,
        row_gap: px(2),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(6)),
        overflow: Overflow::clip(),
        ..default()
    });
    let (caption, caption_color) = match &tile {
        Tile::Loaded(bottle) => match bottle.problem {
            Some(problem) => (problem.to_string(), warning),
            None => (bottle.amount.to_string(), TEXT_DIM),
        },
        Tile::Sent(_) => ("Sent".to_string(), warning),
        Tile::Empty => (String::new(), TEXT_DIM),
    };
    let name_chars = ((WIDTH - 14.0) / 7.2) as usize;
    cell.with_children(|cell| {
        cell.spawn(label(caption, 11.0, caption_color));
        cell.spawn(Node {
            width: percent(100),
            height: px(SLOT_ICON_ROW),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::End,
            ..default()
        })
        .with_children(|icon| match &tile {
            Tile::Loaded(bottle) => match bottle.item.icon {
                ItemIcon::Glass => {
                    icon.spawn(slot_glass()).with_children(|glass| {
                        glass.spawn(slot_fill(bottle.item.liquid));
                    });
                }
                ItemIcon::Glyph(glyph) => {
                    icon.spawn(icon_image(
                        icons,
                        glyph,
                        SLOT_GLYPH_SIZE,
                        glyph_tint(bottle.item.liquid),
                    ));
                }
            },
            Tile::Sent(_) => {
                icon.spawn(slot_glass());
            }
            Tile::Empty => {}
        });
        let (text, color) = match &tile {
            Tile::Loaded(bottle) if bottle.item.name.starts_with('"') => {
                (bottle.item.name.clone(), LABEL_INK)
            }
            Tile::Loaded(bottle) => (bottle.item.name.clone(), TEXT),
            Tile::Sent("") => ("Unlabelled".to_string(), TEXT_DIM),
            Tile::Sent(claim) => (format!("\"{claim}\""), LABEL_INK),
            Tile::Empty => ("Empty".to_string(), TEXT_DIM.with_alpha(0.6)),
        };
        cell.spawn((
            label(clip_chars(text, name_chars), 12.0, color),
            TextLayout {
                justify: Justify::Center,
                linebreak: LineBreak::NoWrap,
            },
        ));
    });
}

fn stock_columns() -> Node {
    Node {
        width: percent(100),
        display: Display::Grid,
        grid_template_columns: vec![
            GridTrack::fr(1.0),
            GridTrack::fr(0.65),
            GridTrack::fr(1.35),
            GridTrack::fr(0.8),
        ],
        align_items: AlignItems::Center,
        column_gap: px(12),
        ..default()
    }
}

pub(super) fn intake_body(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    status: &StationStatusSnapshot,
    donation: &DonationBox,
) {
    use crate::machines::DONATION_BOX_CAPACITY;
    use crate::utility_ai::{AidState, StockLevel};
    let accent = machine_accent(MachineKind::MedicalSupplyIntake);
    let warning = Color::srgb(0.96, 0.77, 0.42);
    panel
        .spawn((
            Node {
                width: percent(100),
                padding: UiRect::all(px(10)),
                align_items: AlignItems::Center,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(6),
                row_gap: px(6),
                border_radius: BorderRadius::all(px(6)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|handoff| {
            handoff
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    min_width: px(128),
                    row_gap: px(4),
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label("DONATION BOX", 12.0, accent));
                    match &donation.sealed {
                        Some(_) => header.spawn(label("Waiting for Medical", 13.0, warning)),
                        None => header.spawn(label(
                            format!("{} / {DONATION_BOX_CAPACITY}", donation.loaded.len()),
                            13.0,
                            TEXT_SECONDARY,
                        )),
                    };
                });
            for index in 0..DONATION_BOX_CAPACITY {
                let tile = match &donation.sealed {
                    Some(sent) => sent.get(index).map_or(Tile::Empty, |c| Tile::Sent(c)),
                    None => donation.loaded.get(index).map_or(Tile::Empty, Tile::Loaded),
                };
                box_tile(handoff, icons, tile, warning);
            }
            // A sent box has nothing to press until Medical collects it.
            if donation.sealed.is_none() {
                handoff.spawn(styled_button(
                    "Donate",
                    PanelAction::DonateMedicalMedicine,
                    if donation.can_donate() {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Disabled
                    },
                ));
            }
        });

    let aid = status
        .get(Department::Medical)
        .and_then(|department| department.aid.as_ref());
    if let Some(aid) = aid {
        if let Some(notice) = &aid.notice {
            panel
                .spawn((
                    section(),
                    BackgroundColor(INSET_BG),
                    BorderColor::all(warning),
                ))
                .insert(Node {
                    border: UiRect::left(px(3)),
                    ..section()
                })
                .with_children(|notice_box| {
                    notice_box.spawn(label(notice, 13.0, warning));
                });
        }
        // While the box is shut it already says the donation is waiting.
        if let Some(state) = aid.state.filter(|_| donation.sealed.is_none()) {
            let (title, detail, color) = match state {
                AidState::AwaitingAssessment => (
                    "Received / Awaiting assessment",
                    "Staff will assess this batch before shelving it.",
                    warning,
                ),
                AidState::Accepted => (
                    "Accepted / Shelving",
                    "Staff are moving this batch into treatment stock.",
                    accent,
                ),
                AidState::Stored => ("Stored", "Available for treatment.", GOOD_TEXT),
                AidState::ReservedForUse => (
                    "In use",
                    "Medical has reserved medicine for treatment.",
                    accent,
                ),
                AidState::Used => (
                    "Used",
                    "This batch has been used for treatment.",
                    TEXT_SECONDARY,
                ),
                AidState::Returned => ("Returned", "Medical has returned this batch.", warning),
                AidState::Rejected => ("Rejected", "Medical has set this batch aside.", ERROR_TEXT),
                AidState::Quarantined => (
                    "Quarantined",
                    "Medical has set this batch aside.",
                    ERROR_TEXT,
                ),
                AidState::Disposed => (
                    "Disposed",
                    "Medical has disposed of this batch.",
                    TEXT_SECONDARY,
                ),
            };
            panel
                .spawn((
                    Node {
                        width: percent(100),
                        padding: UiRect::axes(px(12), px(8)),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4),
                        flex_shrink: 0.0,
                        border: UiRect::left(px(3)),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(INSET_BG),
                    BorderColor::all(color),
                ))
                .with_children(|receipt| {
                    receipt.spawn(label(
                        format!(
                            "{title}: {}",
                            aid.claimed_label.as_deref().unwrap_or("unlabelled")
                        ),
                        14.0,
                        color,
                    ));
                    if aid.notice.is_none() || state != AidState::AwaitingAssessment {
                        receipt.spawn(label(detail, 12.0, TEXT_SECONDARY));
                    }
                });
        }
    }

    panel
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            flex_wrap: FlexWrap::Wrap,
            row_gap: px(4),
            column_gap: px(12),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                "MEDICINE SHELF",
                13.0,
                section_title_color(MachineKind::MedicalSupplyIntake),
            ));
            header.spawn(label("1 complete dose = 5u", 12.0, TEXT_SECONDARY));
        });
    panel
        .spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            row_gap: px(3),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|shelf| {
            shelf
                .spawn(Node {
                    padding: UiRect::horizontal(px(10)),
                    ..stock_columns()
                })
                .with_children(|head| {
                    for title in ["CLASS", "DOSES", "ON SHELF", "INCOMING"] {
                        head.spawn(label(title, 12.0, TEXT_SECONDARY));
                    }
                });
            let Some(aid) = aid.filter(|aid| !aid.stock.is_empty()) else {
                shelf.spawn(label(
                    "Waiting for Medical's stock report...",
                    14.0,
                    TEXT_SECONDARY,
                ));
                return;
            };
            for reading in &aid.stock {
                let color = match reading.level {
                    StockLevel::Out => ERROR_TEXT,
                    StockLevel::Low => warning,
                    StockLevel::Stocked => accent,
                };
                shelf
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(10), px(5)),
                            border_radius: BorderRadius::all(px(4)),
                            ..stock_columns()
                        },
                        BackgroundColor(INSET_BG),
                    ))
                    .with_children(|row| {
                        row.spawn(label(
                            format!(
                                "{}{}",
                                reading.injury,
                                if reading.shared { " *" } else { "" }
                            ),
                            14.0,
                            if reading.level == StockLevel::Stocked {
                                TEXT
                            } else {
                                color
                            },
                        ));
                        let doses = match reading.level {
                            StockLevel::Out if reading.remaining.is_positive() => {
                                "0 / partial".to_string()
                            }
                            StockLevel::Out => "0 / out".to_string(),
                            StockLevel::Low => format!("{} / low", reading.doses),
                            StockLevel::Stocked => reading.doses.to_string(),
                        };
                        row.spawn(label(doses, 14.0, color));
                        let volume = if reading.partial.is_positive() {
                            format!("{} / {} partial", reading.remaining, reading.partial)
                        } else {
                            reading.remaining.to_string()
                        };
                        row.spawn(label(volume, 13.0, TEXT_SECONDARY));
                        row.spawn(label(
                            if reading.incoming.is_positive() {
                                format!("+{}", reading.incoming)
                            } else {
                                "--".into()
                            },
                            14.0,
                            if reading.incoming.is_positive() {
                                accent
                            } else {
                                TEXT_DIM
                            },
                        ));
                    });
            }
            if aid.stock.iter().any(|reading| reading.shared) {
                shelf.spawn(label(
                    "* Shared medicine. Class quantities overlap.",
                    12.0,
                    TEXT_SECONDARY,
                ));
            }
        });
}

pub(super) struct MedicineChoice {
    pub reaction: ReactionId,
    pub name: String,
    pub state: RecipeState,
    pub medal: Medal,
    pub standing: i32,
    pub credits: u32,
    pub research: u32,
    pub rating: crate::utility_ai::medical_stock::TreatmentRating,
}

pub(super) fn choices(
    db: &ChemDb,
    knowledge: &Knowledge,
    focused: &BookOrder,
) -> Vec<MedicineChoice> {
    let crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(need)) = focused.wanted else {
        return Vec::new();
    };
    let progress = RecipeProgress::new(db, knowledge);
    let steps = db.synthesis_steps();
    let mut seen = std::collections::HashSet::new();
    let mut choices: Vec<_> = db
        .reactions
        .iter()
        .filter(|reaction| !reaction.residue)
        .filter_map(|reaction| {
            let product = reaction.products.first()?.0;
            let medal = focused.tier_for(db, product)?;
            if !seen.insert(product) {
                return None;
            }
            let reagent = db.reagents.get(product);
            Some(MedicineChoice {
                reaction: reaction.id,
                name: reagent.name.clone(),
                state: progress.state(knowledge, reaction),
                medal,
                standing: focused.success_base + reagent.potency.saturating_sub(1) as i32,
                credits: crate::orders::delivery_pay(
                    steps.get(&product).copied().unwrap_or(0),
                    reagent.potency,
                    1.0,
                ),
                research: crate::knowledge::research_for_delivery_at_purity(reagent.potency, 1.0),
                rating: crate::utility_ai::medical_stock::treatment_rating(db, product, need),
            })
        })
        .collect();
    choices.sort_by(|a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| {
                b.rating
                    .relief_seconds
                    .unwrap_or(b.rating.healing)
                    .total_cmp(&a.rating.relief_seconds.unwrap_or(a.rating.healing))
            })
            .then_with(|| b.standing.cmp(&a.standing))
            .then_with(|| a.name.cmp(&b.name))
    });
    choices
}

pub(super) fn comparison(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    focused: &BookOrder,
) {
    let crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(need)) = focused.wanted else {
        return;
    };
    columns.spawn(Node {
        width: percent(100), min_height: px(0), height: percent(100),
        flex_direction: FlexDirection::Column, row_gap: px(10), overflow: Overflow::clip(), ..default()
    }).with_children(|pane| {
        pane.spawn(label(format!("{} MEDICINE / CHOOSE YOUR SUPPLY", crate::utility_ai::medical_stock::class_name(need).to_uppercase()), 19.0, TEXT));
        pane.spawn(label("Pure 5u reference dose, normal treatment route, 60 seconds. Rewards assume a clean, complete delivery now.", 12.0, TEXT_SECONDARY));
        pane.spawn((Node {
            width: percent(100), flex_grow: 1.0, flex_basis: px(0), min_height: px(0),
            flex_direction: FlexDirection::Column, row_gap: px(8),
            overflow: Overflow::scroll_y(), ..default()
        }, ScrollPosition::default())).with_children(|list| {
            for choice in choices(db, knowledge, focused) {
                list.spawn(Node {
                    width: percent(100), padding: UiRect::all(px(12)),
                    flex_direction: FlexDirection::Column, row_gap: px(7),
                    border: UiRect::all(px(1)), flex_shrink: 0.0, ..default()
                }).insert((BackgroundColor(SECTION_BG), BorderColor::all(choice.medal.color().with_alpha(0.45))))
                    .with_children(|card| {
                        card.spawn(Node { flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center, column_gap: px(12), row_gap: px(6), ..default() }).with_children(|header| {
                            header.spawn(styled_button(&choice.name, PanelAction::OpenRecipe(choice.reaction), ButtonTone::Primary));
                            header.spawn(label(choice.state.label(), 12.0, choice.state.color()));
                            header.spawn(label(choice.medal.label(), 14.0, choice.medal.color()));
                        });
                        let healing = choice.rating.relief_seconds.map_or_else(
                            || format!("Healing: {:.1} per 5u / {:.2} per second", choice.rating.healing, choice.rating.per_second),
                            |seconds| format!("Relief: {:.0}s sooner per 5u", seconds));
                        card.spawn(Node { flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center, column_gap: px(24), row_gap: px(6), ..default() }).with_children(|scores| {
                            scores.spawn(label(healing, 14.0, GOOD_TEXT));
                            scores.spawn(label(format!("{:+} standing   {} cr   {} research", choice.standing, choice.credits, choice.research), 13.0, TEXT));
                        });
                        if !choice.rating.side_effects.is_empty() {
                            card.spawn(label(format!("Side effects: {}", choice.rating.side_effects.join(", ")), 12.0, ERROR_TEXT));
                        }
                    });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn donation_box_lists_its_bottles_by_label_and_locks_once_sent() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "medical-intake-empty");
        let intake = app
            .world_mut()
            .query::<(Entity, &Machine)>()
            .iter(app.world())
            .find(|(_, machine)| machine.kind == MachineKind::MedicalSupplyIntake)
            .unwrap()
            .0;
        let text = |app: &mut App| -> Vec<String> {
            app.world_mut()
                .query::<&Text>()
                .iter(app.world())
                .map(|text| text.0.clone())
                .collect()
        };
        let donate_tone = |app: &mut App| {
            app.world_mut()
                .query::<(&PanelAction, &ButtonTone)>()
                .iter(app.world())
                .find(|(action, _)| matches!(action, PanelAction::DonateMedicalMedicine))
                .map(|(_, tone)| *tone)
        };
        app.update();
        assert_eq!(
            donate_tone(&mut app),
            Some(ButtonTone::Disabled),
            "an empty box"
        );

        // Water labelled as medicine reads as its label, never its contents.
        let water = app.world().resource::<ChemDb>().reagent("water");
        let mut disguised = Container::new(ContainerKind::Bottle);
        assert_eq!(disguised.solution.add(water, Units::whole(30)), Units::ZERO);
        app.world_mut().spawn((
            disguised,
            crate::labels::Label("Kelotane".into()),
            crate::containers::Stored(intake),
        ));
        app.update();
        let shown = text(&mut app);
        assert!(shown.iter().any(|line| line == "\"Kelotane\""));
        assert!(shown.iter().any(|line| line == "30u"));
        assert!(shown.iter().any(|line| line == "1 / 4"));
        assert!(!shown.iter().any(|line| line.contains("Water")));
        assert_eq!(donate_tone(&mut app), Some(ButtonTone::Primary));

        // One bottle Medical would refuse holds back the whole box.
        let mut unmarked = Container::new(ContainerKind::Bottle);
        assert_eq!(unmarked.solution.add(water, Units::whole(5)), Units::ZERO);
        app.world_mut()
            .spawn((unmarked, crate::containers::Stored(intake)));
        app.update();
        assert!(text(&mut app).iter().any(|line| line == "No label"));
        assert_eq!(donate_tone(&mut app), Some(ButtonTone::Disabled));

        // Sent: the box lists what went and offers nothing to press.
        let loaded: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<crate::containers::Stored>>()
            .iter(app.world())
            .collect();
        for bottle in loaded {
            app.world_mut().entity_mut(bottle).despawn();
        }
        app.world_mut()
            .entity_mut(intake)
            .insert(crate::machines::DonationSealed(vec!["Kelotane".into()]));
        app.update();
        let shown = text(&mut app);
        assert!(shown.iter().any(|line| line == "Waiting for Medical"));
        assert!(shown.iter().any(|line| line == "\"Kelotane\""));
        assert!(shown.iter().any(|line| line == "Sent"));
        assert_eq!(donate_tone(&mut app), None);
    }

    #[test]
    fn medical_renders_exactly_five_class_readings_even_with_a_legacy_operating_percentage() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        let db = app.world().resource::<ChemDb>();
        let mut intakes = crate::utility_ai::AidIntakes::default();
        crate::utility_ai::medical_stock::seed_starter_stock(&mut intakes, db);
        let readings = crate::utility_ai::medical_stock::CLASSES
            .iter()
            .map(|(_, _, name, _)| crate::utility_ai::StockReading {
                injury: (*name).to_string(),
                doses: 2,
                level: crate::utility_ai::StockLevel::Stocked,
                remaining: Units::whole(10),
                partial: Units::ZERO,
                incoming: Units::ZERO,
                shared: false,
            })
            .collect();
        app.world_mut().spawn((
            crate::utility_ai::public::DepartmentStatusRow(Department::Medical),
            crate::utility_ai::PublicDepartmentStatus {
                supply_percent: Some(77),
                ..crate::utility_ai::PublicDepartmentStatus::empty(Department::Medical)
            },
            crate::utility_ai::PublicAidStatus {
                department: Department::Medical,
                state: None,
                claimed_label: None,
                stock: readings,
                notice: None,
            },
        ));
        super::super::design_preview::open_directory(&mut app, Department::Medical, None);
        app.update();
        let mut query = app.world_mut().query::<&Text>();
        let labels: Vec<_> = query
            .iter(app.world())
            .map(|text| text.0.as_str())
            .collect();
        for (_, _, class, _) in crate::utility_ai::medical_stock::CLASSES {
            assert_eq!(
                labels.iter().filter(|text| **text == class).count(),
                1,
                "{class} class card"
            );
        }
        assert!(!labels.contains(&"Operating supplies"));
        assert!(!labels.contains(&"77%"));
        assert_eq!(
            labels
                .iter()
                .filter(|text| **text == "complete doses")
                .count(),
            5
        );
    }

    #[test]
    fn focused_burn_stock_compares_actual_treatments_without_locking_a_reagent() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        let db = app.world().resource::<ChemDb>();
        let knowledge = app.world().resource::<Knowledge>();
        let focused = BookOrder {
            entity: Entity::PLACEHOLDER,
            label: "More burn medicine".into(),
            wanted: crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(
                crate::orders::Need::Burns,
            )),
            success_base: 2,
        };
        let choices = choices(db, knowledge, &focused);
        let kelotane = choices
            .iter()
            .find(|choice| choice.name == "Kelotane")
            .unwrap();
        let dermaline = choices
            .iter()
            .find(|choice| choice.name == "Dermaline")
            .unwrap();
        assert!(dermaline.rating.healing > kelotane.rating.healing);
        assert!(dermaline.standing > kelotane.standing);
        assert!(choices.iter().any(|choice| choice.name == "Tricordrazine"));
        assert!(!choices.iter().any(|choice| choice.name == "Inaprovaline"));
        assert!(!choices.iter().any(|choice| choice.name == "Mannitol"));
        assert!(matches!(
            focused.wanted,
            crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(crate::orders::Need::Burns))
        ));
    }
}
