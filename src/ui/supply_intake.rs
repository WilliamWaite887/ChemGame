//! A department's supply intake: the donation box, and for Medical the shelf
//! it stocks.
use super::*;

/// What is in a supply intake, as the panel draws it.
///
/// Only visible container information belongs here. A plausible label does
/// not certify the chemistry, and this readout must not identify its contents.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct DonationBox {
    /// Whose box it is.
    pub(super) department: Department,
    loaded: Vec<BoxedBottle>,
    /// The labels of a sent donation still waiting for the department's staff.
    sealed: Option<Vec<String>>,
}

#[derive(Clone, PartialEq, Eq)]
struct BoxedBottle {
    item: StoredItem,
    amount: Units,
    /// Why the department would refuse it. The server judges the same things
    /// again.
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
        let department = view
            .intake_departments
            .get(intake)
            .map_or(Department::Medical, |owner| owner.0);
        // Only Medical stocks by label.
        let needs_label = department == Department::Medical;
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
                } else if needs_label && !labelled {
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
            department,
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
            Tile::Loaded(bottle) => stored_portrait(icon, icons, &bottle.item, 40.0, SLOT_ICON_ROW),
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
    use crate::utility_ai::AidState;
    let accent = machine_accent(MachineKind::SupplyIntake);
    let warning = Color::srgb(0.96, 0.77, 0.42);
    let aid = status
        .get(donation.department)
        .and_then(|department| department.aid.as_ref());
    // What the department has and takes comes first, so the chemist can
    // choose a batch before filling bottles for it.
    if donation.department != Department::Medical {
        store_header(panel, icons, donation.department, status);
    }
    if donation.department == Department::Medical || aid.is_some_and(|aid| !aid.stock.is_empty()) {
        treatment_shelf(panel, donation.department, aid, accent, warning);
    }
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
                        Some(_) => header.spawn(label(
                            format!("Waiting for {}", donation.department.label()),
                            13.0,
                            warning,
                        )),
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
            // A sent box has nothing to press until its staff collect it.
            if donation.sealed.is_none() {
                handoff.spawn(styled_button(
                    "Donate",
                    PanelAction::Donate(donation.department),
                    if donation.can_donate() {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Disabled
                    },
                ));
            }
        });

    let who = donation.department.label();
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
                    "Staff will assess this batch before shelving it.".to_string(),
                    warning,
                ),
                AidState::Accepted => (
                    "Accepted / Shelving",
                    "Staff are moving this batch into stock.".to_string(),
                    accent,
                ),
                AidState::Stored => ("Stored", "Available for use.".to_string(), GOOD_TEXT),
                AidState::ReservedForUse => (
                    "In use",
                    format!("{who} has reserved this batch for use."),
                    accent,
                ),
                AidState::Used => (
                    "Used",
                    "This batch has been used up.".to_string(),
                    TEXT_SECONDARY,
                ),
                AidState::Returned => (
                    "Returned",
                    format!("{who} has returned this batch."),
                    warning,
                ),
                AidState::Rejected => (
                    "Rejected",
                    format!("{who} has set this batch aside."),
                    ERROR_TEXT,
                ),
                AidState::Quarantined => (
                    "Quarantined",
                    format!("{who} has set this batch aside."),
                    ERROR_TEXT,
                ),
                AidState::Disposed => (
                    "Disposed",
                    format!("{who} has disposed of this batch."),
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
}

/// A department's store over its box: how full it is, what it takes and how
/// much more will fit.
fn store_header(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    department: Department,
    status: &StationStatusSnapshot,
) {
    let Some(snapshot) = status.get(department) else {
        return;
    };
    super::crew_directory::reserve_gauge(panel, department, snapshot, icons);
    let classes = crate::utility_ai::stock_classes(department);
    if classes.is_empty() {
        panel.spawn(label(
            format!("{} takes no stock from Chemistry.", department.label()),
            14.0,
            TEXT_SECONDARY,
        ));
        return;
    }
    // The reserve is the first class; any treatment shelves have their own
    // table below.
    let line = {
        let takes = crate::utility_ai::class_name(classes[0]);
        match snapshot.status.as_ref().and_then(|status| status.supply_percent) {
            Some(percent) => format!(
                "Takes {takes} · room for {}u",
                (f32::from(100 - percent.min(100)) / 100.0 / crate::utility_ai::STOCK_PER_UNIT)
                    .floor() as u32
            ),
            None => format!("Takes {takes}"),
        }
    };
    // Opens the book on everything this box takes.
    panel.spawn(button(line, PanelAction::ShowStock(Some(department))));
}

/// A treatment shelf: Medical's complete doses per class and what is on its
/// way, or Botany's treatments.
fn treatment_shelf(
    panel: &mut ChildSpawnerCommands,
    department: Department,
    aid: Option<&crate::utility_ai::PublicAidStatus>,
    accent: Color,
    warning: Color,
) {
    use crate::utility_ai::StockLevel;
    let medical = department == Department::Medical;
    let (title, caption, count) = if medical {
        (
            "MEDICINE SHELF",
            format!(
                "1 complete dose = 5u · holds {} a class",
                crate::utility_ai::MEDICAL_SHELF_DOSES
            ),
            "DOSES",
        )
    } else {
        (
            "TREATMENT SHELF",
            format!(
                "1 treatment = {} · holds {} a class",
                crate::utility_ai::TREATMENT,
                crate::utility_ai::SHELF_TREATMENTS
            ),
            "TREATMENTS",
        )
    };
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
                title,
                13.0,
                section_title_color(MachineKind::SupplyIntake),
            ));
            header.spawn(label(caption, 12.0, TEXT_SECONDARY));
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
                    for title in ["CLASS", count, "ON SHELF", "INCOMING"] {
                        head.spawn(label(title, 12.0, TEXT_SECONDARY));
                    }
                });
            let Some(aid) = aid.filter(|aid| !aid.stock.is_empty()) else {
                shelf.spawn(label(
                    format!("Waiting for {}'s stock report...", department.label()),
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
            .find(|(_, machine)| machine.kind == MachineKind::SupplyIntake)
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
                .find(|(action, _)| matches!(action, PanelAction::Donate(Department::Medical)))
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
}
