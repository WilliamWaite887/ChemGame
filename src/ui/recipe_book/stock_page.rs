//! The Department Stock page: what each department keeps from Chemistry, how
//! full it is, and which chemicals the chemist can put in it.
use super::*;
use crate::orders::Remedy;
use crate::utility_ai::supply::{
    intake_location, stock_matches, stock_name, stock_portion, stock_use,
};
use crate::utility_ai::{StockLevel, StockReading};

/// Chips a category card shows before "+N more": one row's worth, so thirty
/// toxic pesticides still read at a glance. The focused card shows them all.
const PREVIEW_CHIPS: usize = 6;
const GAUGE_WIDTH: f32 = 280.0;

/// How the chemist comes by a chemical that does a stock job, best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Recorded,
    Raw,
    Study,
}

impl Source {
    const ALL: [Self; 3] = [Self::Recorded, Self::Raw, Self::Study];

    /// The Recipes tab's own status stamps, so the icons mean the same thing
    /// on both pages.
    fn icon(self) -> BookIcon {
        match self {
            Self::Recorded => BookIcon::Recorded,
            Self::Raw => BookIcon::RawReagent,
            Self::Study => BookIcon::Ready,
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Recorded => RecipeState::Recorded.color(),
            Self::Raw => LABEL_INK,
            Self::Study => RecipeState::Ready.color(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Recorded => "Recorded recipes",
            Self::Raw => "Raw ingredients",
            Self::Study => "Ready to study",
        }
    }
}

struct Choice<'a> {
    source: Source,
    reagent: &'a chem_sim::Reagent,
    recipe: Option<ReactionId>,
}

/// The supply board's lamp colours, so a card here matches its column on the
/// lab wall. `None`: on standby, or nothing reported.
fn lamp(level: Option<StockLevel>) -> Color {
    match level {
        Some(StockLevel::Out) => Color::srgb(1.0, 0.53, 0.45),
        Some(StockLevel::Low) => Color::srgb(1.0, 0.79, 0.36),
        Some(StockLevel::Stocked) => Color::srgb(0.64, 0.94, 0.70),
        None => TEXT_DIM,
    }
}

fn live_level(reading: &StockReading) -> Option<StockLevel> {
    (!reading.later).then_some(reading.level)
}

fn class_icon(class: Remedy) -> BookIcon {
    use crate::orders::Need;
    match class {
        Remedy::Stock(Need::Burns) => BookIcon::Burns,
        Remedy::Stock(Need::Bleeding) => BookIcon::Trauma,
        Remedy::Stock(Need::Poisoning) => BookIcon::Antitoxins,
        Remedy::Stock(Need::Breathing) => BookIcon::Airloss,
        Remedy::Stock(_) => BookIcon::Status,
        Remedy::Fertiliser => BookIcon::Heal,
        Remedy::Pesticide => BookIcon::Poisons,
        Remedy::Restraint => BookIcon::Flash,
        Remedy::Coolant | Remedy::Refrigerant => BookIcon::Chill,
        Remedy::Suppressant => BookIcon::Extinguish,
        Remedy::Sealant | Remedy::PackingFoam => BookIcon::Foam,
        Remedy::EquipmentLubricant => BookIcon::Slippery,
        Remedy::Sterilant
        | Remedy::EvidenceCleaner
        | Remedy::FloorCleaner
        | Remedy::ContactCleaner
        | Remedy::Wash(_) => BookIcon::Clean,
        _ => BookIcon::Utility,
    }
}

pub(super) fn body(
    columns: &mut ChildSpawnerCommands,
    manual: &Manual,
    station: &StationStatusSnapshot,
) {
    let Manual {
        view,
        fonts,
        icons,
        scrolls,
        ..
    } = manual;
    let department = view.stock_department.unwrap_or(Department::Medical);
    let accent = department_accent(department);
    let readings = |department| {
        station
            .get(department)
            .and_then(|snapshot| snapshot.aid.as_ref())
            .map_or(&[][..], |aid| aid.stock.as_slice())
    };
    columns
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            align_self: AlignSelf::Stretch,
            min_width: px(0),
            min_height: px(0),
            row_gap: px(8),
            ..default()
        })
        .with_children(|page| {
            page.spawn(manual_row()).with_children(|tabs| {
                for (index, choice) in Department::ALL.into_iter().enumerate() {
                    let tab = manual_button(
                        tabs,
                        fonts,
                        choice.label(),
                        PanelAction::ShowDepartmentStock(Some(choice), None),
                        ButtonTone::Utility,
                        choice == department,
                    );
                    tabs.commands()
                        .entity(tab)
                        .insert(crate::menu::NavigationTab(1, index));
                    manual_control_icon(
                        tabs,
                        tab,
                        icons,
                        department_icon(choice),
                        department_accent(choice),
                    );
                    // The worst live shelf, so a department that needs
                    // Chemistry is visible before its tab is opened.
                    let worst = readings(choice).iter().filter_map(live_level).min();
                    let dot = tabs
                        .spawn((
                            Node {
                                width: px(9),
                                height: px(9),
                                flex_shrink: 0.0,
                                border_radius: BorderRadius::all(px(5)),
                                ..default()
                            },
                            BackgroundColor(
                                worst.map_or(TEXT_DIM.with_alpha(0.3), |level| lamp(Some(level))),
                            ),
                            Pickable::IGNORE,
                        ))
                        .id();
                    tabs.commands().entity(tab).add_child(dot);
                }
            });
            page.spawn((
                Node {
                    padding: UiRect::axes(px(9), px(6)),
                    border: UiRect {
                        left: px(3),
                        ..UiRect::all(px(1))
                    },
                    border_radius: BorderRadius::all(px(5)),
                    justify_content: JustifyContent::SpaceBetween,
                    ..manual_row()
                },
                manual_tint(accent, 0.24),
                BorderColor {
                    left: accent,
                    ..BorderColor::all(accent.with_alpha(0.40))
                },
            ))
            .with_children(|header| {
                header.spawn(manual_row()).with_children(|identity| {
                    identity.spawn(manual_emblem(
                        icons,
                        department_icon(department),
                        accent,
                        34.0,
                    ));
                    identity
                        .spawn(Node {
                            row_gap: px(0),
                            ..manual_column()
                        })
                        .with_children(|text| {
                            text.spawn(reference::words(
                                fonts,
                                format!("{} intake", department.label()),
                                21.0,
                                TEXT,
                                true,
                            ));
                            text.spawn(reference::words(
                                fonts,
                                intake_location(department),
                                16.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                        });
                });
                if view.stock_class.is_some() {
                    manual_button(
                        header,
                        fonts,
                        "View all categories",
                        PanelAction::ShowDepartmentStock(Some(department), None),
                        ButtonTone::Utility,
                        false,
                    );
                }
            });
            page.spawn(scrolls.pane(
                ManualPane::Stock(department, view.stock_class),
                manual_scroller(),
            ))
            .with_children(|cards| {
                for &class in crate::utility_ai::stock_classes(department) {
                    if view.stock_class.is_some_and(|focus| focus != class) {
                        continue;
                    }
                    let name = stock_name(department, class);
                    let reading = readings(department)
                        .iter()
                        .find(|reading| reading.class == Some(class) || reading.injury == name);
                    card(cards, manual, department, class, reading);
                }
            });
        });
}

fn card(
    cards: &mut ChildSpawnerCommands,
    manual: &Manual,
    department: Department,
    class: Remedy,
    reading: Option<&StockReading>,
) {
    let Manual {
        view, fonts, icons, ..
    } = manual;
    let focused = view.stock_class == Some(class);
    let color = lamp(reading.and_then(live_level));
    let choices = choices(manual, department, class);
    cards
        .spawn((
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(12), px(10)),
                row_gap: px(10),
                border: UiRect {
                    left: px(3),
                    ..UiRect::all(px(1))
                },
                border_radius: BorderRadius::all(px(6)),
                ..manual_column()
            },
            BackgroundColor(INSET_BG),
            BorderColor {
                left: color,
                ..BorderColor::all(color.with_alpha(0.28))
            },
            manual_tint(color, 0.18),
        ))
        .with_children(|card| {
            card.spawn(Node {
                width: percent(100),
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(16),
                ..manual_row()
            })
            .with_children(|heading| {
                heading.spawn(manual_row()).with_children(|identity| {
                    identity.spawn(manual_emblem(
                        icons,
                        class_icon(class),
                        department_accent(department),
                        40.0,
                    ));
                    identity
                        .spawn(Node {
                            row_gap: px(1),
                            ..manual_column()
                        })
                        .with_children(|text| {
                            text.spawn(reference::words(
                                fonts,
                                stock_name(department, class),
                                20.0,
                                TEXT,
                                true,
                            ));
                            text.spawn(reference::words(
                                fonts,
                                stock_use(department, class),
                                15.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                        });
                });
                if let Some(reading) = reading {
                    meter(heading, fonts, class, reading, color);
                }
            });
            if choices.is_empty() {
                card.spawn(reference::words(
                    fonts,
                    "No known chemical fits yet",
                    15.0,
                    TEXT_DIM,
                    false,
                ));
                return;
            }
            if !focused {
                // "+1 more" would take the room of the chip it hides.
                let shown = if choices.len() > PREVIEW_CHIPS + 1 {
                    PREVIEW_CHIPS
                } else {
                    choices.len()
                };
                card.spawn(manual_row()).with_children(|row| {
                    for choice in &choices[..shown] {
                        chip(row, manual, class, choice);
                    }
                    let hidden = choices.len() - shown;
                    if hidden > 0 {
                        let text = format!("+{hidden} more");
                        let (fill, edge) =
                            button_colors(ButtonTone::Utility, Interaction::None, false);
                        row.spawn((
                            Button,
                            ButtonTone::Utility,
                            PanelAction::ShowDepartmentStock(Some(department), Some(class)),
                            chip_node(),
                            BackgroundColor(fill),
                            BorderColor::all(edge),
                            accessibility_label(&text, Role::Button),
                        ))
                        .with_child(reference::words(
                            fonts,
                            text,
                            15.0,
                            BOOK_ACCENT,
                            true,
                        ));
                    }
                });
                return;
            }
            for source in Source::ALL {
                let group: Vec<_> = choices
                    .iter()
                    .filter(|choice| choice.source == source)
                    .collect();
                if group.is_empty() {
                    continue;
                }
                card.spawn(manual_row()).with_children(|title| {
                    title.spawn(icon_image(icons, source.icon(), 15.0, source.color()));
                    title.spawn(reference::words(
                        fonts,
                        format!("{} · {}", source.label().to_uppercase(), group.len()),
                        13.0,
                        source.color(),
                        true,
                    ));
                });
                card.spawn(manual_row()).with_children(|row| {
                    for choice in group {
                        chip(row, manual, class, choice);
                    }
                });
            }
        });
}

/// Status lamp, a segmented gauge (one segment per dose or treatment, or per
/// 5u), and the numbers under it. Fixed width, so live stock never reflows
/// the card.
fn meter(
    heading: &mut ChildSpawnerCommands,
    fonts: &reference::Fonts,
    class: Remedy,
    reading: &StockReading,
    color: Color,
) {
    let capacity = reading.capacity.max(reading.remaining + reading.incoming);
    let portion = stock_portion(class);
    let unit = portion
        .map_or(Units::whole(5), |(unit, _)| unit)
        .raw()
        .max(1);
    let segments = (capacity.raw() / unit).clamp(1, 12);
    let fill = |amount: Units, segment: i32| {
        (amount.raw() as f32 / unit as f32 - segment as f32).clamp(0.0, 1.0)
    };
    heading
        .spawn(Node {
            column_gap: px(12),
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|meter| {
            meter
                .spawn((
                    Node {
                        min_width: px(96),
                        padding: UiRect::axes(px(8), px(4)),
                        justify_content: JustifyContent::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    },
                    BackgroundColor(color.with_alpha(0.14)),
                    BorderColor::all(color.with_alpha(0.55)),
                ))
                .with_child(reference::words(
                    fonts,
                    supply_intake::stock_status(reading).to_uppercase(),
                    13.0,
                    color,
                    true,
                ));
            meter
                .spawn(Node {
                    width: px(GAUGE_WIDTH),
                    row_gap: px(5),
                    ..manual_column()
                })
                .with_children(|gauge| {
                    gauge
                        .spawn(Node {
                            width: percent(100),
                            height: px(12),
                            column_gap: px(3),
                            ..default()
                        })
                        .with_children(|bar| {
                            for segment in 0..segments {
                                let held = fill(reading.remaining, segment);
                                let coming =
                                    fill(reading.remaining + reading.incoming, segment) - held;
                                bar.spawn((
                                    Node {
                                        flex_grow: 1.0,
                                        flex_basis: px(0),
                                        height: percent(100),
                                        border_radius: BorderRadius::all(px(2)),
                                        overflow: Overflow::clip(),
                                        ..default()
                                    },
                                    BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.07)),
                                ))
                                .with_children(|cell| {
                                    for (share, tint) in
                                        [(held, color), (coming, color.with_alpha(0.35))]
                                    {
                                        cell.spawn((
                                            Node {
                                                width: percent(share * 100.0),
                                                height: percent(100),
                                                ..default()
                                            },
                                            BackgroundColor(tint),
                                        ));
                                    }
                                });
                            }
                        });
                    gauge
                        .spawn(Node {
                            width: percent(100),
                            justify_content: JustifyContent::SpaceBetween,
                            column_gap: px(8),
                            ..default()
                        })
                        .with_children(|caption| {
                            let held = match portion {
                                Some((unit, noun)) => {
                                    format!(
                                        "{} / {} {noun}",
                                        reading.doses,
                                        capacity.raw() / unit.raw().max(1)
                                    )
                                }
                                None => format!("{} / {capacity}", reading.remaining),
                            };
                            caption
                                .spawn(Node {
                                    column_gap: px(8),
                                    ..default()
                                })
                                .with_children(|amounts| {
                                    amounts.spawn(reference::words(fonts, held, 14.0, TEXT, true));
                                    if reading.incoming.is_positive() {
                                        amounts.spawn(reference::words(
                                            fonts,
                                            format!("+{} inbound", reading.incoming),
                                            14.0,
                                            BOOK_ACCENT,
                                            false,
                                        ));
                                    }
                                });
                            caption.spawn(reference::words(
                                fonts,
                                format!("{} free", reading.room),
                                14.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                        });
                });
        });
}

/// Every chemical the chemist can get or discover that does this job: known
/// recipes, then raw ingredients, then recipes one experiment away.
fn choices<'a>(manual: &Manual<'a>, department: Department, class: Remedy) -> Vec<Choice<'a>> {
    let db: &'a ChemDb = manual.db;
    let Manual {
        knowledge,
        progress,
        ..
    } = manual;
    let mut choices: Vec<_> = db
        .reagents
        .iter()
        .filter(|reagent| stock_matches(department, class, reagent))
        .filter_map(|reagent| {
            let available = progress.available.contains(&reagent.id);
            if !available && !progress.ready_products.contains(&reagent.id) {
                return None;
            }
            let recipe = db
                .reactions
                .iter()
                .filter(|recipe| recipe.product_ids().any(|id| id == reagent.id))
                .map(|recipe| (progress.state(knowledge, recipe), recipe))
                .filter(|(state, _)| matches!(state, RecipeState::Recorded | RecipeState::Ready))
                .min_by_key(|(state, recipe)| (*state, recipe.reactants.len()));
            let source = match (available, recipe) {
                (true, Some((RecipeState::Recorded, _))) => Source::Recorded,
                (true, _) => Source::Raw,
                (false, _) => Source::Study,
            };
            Some(Choice {
                source,
                reagent,
                recipe: recipe.map(|(_, recipe)| recipe.id),
            })
        })
        .collect();
    choices.sort_by(|a, b| (a.source, &a.reagent.name).cmp(&(b.source, &b.reagent.name)));
    choices
}

fn chip_node() -> Node {
    Node {
        padding: UiRect::axes(px(11), px(7)),
        column_gap: px(7),
        align_items: AlignItems::Center,
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(5)),
        ..default()
    }
}

/// One chemical: how it is had, its colour, its name. A chip with a recipe
/// opens it; a raw ingredient with none only says where it comes from.
fn chip(row: &mut ChildSpawnerCommands, manual: &Manual, class: Remedy, choice: &Choice) {
    let Choice {
        source,
        reagent,
        recipe,
    } = *choice;
    let origin = match source {
        Source::Recorded => "Recorded recipe",
        Source::Raw if reagent.dispensable => "ChemMaster stock",
        Source::Raw if reagent.from_produce => "Ground from produce",
        Source::Raw => "Raw ingredient",
        Source::Study => "Ready to study",
    };
    let mut chip = row.spawn((
        chip_node(),
        TooltipSource::new(reagent.name.as_str(), origin),
    ));
    if let Some(recipe) = recipe {
        let (fill, edge) = button_colors(ButtonTone::Utility, Interaction::None, false);
        chip.insert((
            Button,
            ButtonTone::Utility,
            PanelAction::OpenStockRecipe(recipe, class),
            ManualFocus::Stock(recipe, class),
            BackgroundColor(fill),
            BorderColor::all(edge),
            accessibility_label(reagent.name.as_str(), Role::Button),
        ));
    } else {
        chip.insert((
            Interaction::default(),
            BackgroundColor(INSET_BG),
            BorderColor::all(TEXT_DIM.with_alpha(0.22)),
        ));
    }
    let [r, g, b] = reagent.color;
    chip.with_children(|chip| {
        chip.spawn(icon_image(
            manual.icons,
            source.icon(),
            15.0,
            source.color(),
        ));
        chip.spawn(swatch_chip(Color::srgb(r, g, b)));
        // What the chemist can supply today reads brightest.
        chip.spawn(reference::words(
            manual.fonts,
            reagent.name.as_str(),
            15.0,
            if source == Source::Study {
                TEXT_SECONDARY
            } else {
                TEXT
            },
            source == Source::Recorded,
        ));
    });
}
