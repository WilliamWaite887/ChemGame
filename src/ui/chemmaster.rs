//! The ChemMaster 5000 panel.

use super::*;
use crate::knowledge::mastery::{self, Contribution};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ChemMasterTab {
    #[default]
    BaseStock,
    Mastery,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ChemMasterView {
    pub tab: ChemMasterTab,
    pub search: String,
    pub editing: Option<Entity>,
    pub category: Option<Category>,
    pub categories_open: bool,
}

pub(super) fn mastery_credit_caption() -> String {
    format!(
        "Successful orders +{}%  ·  Accepted donations +{}%",
        Contribution::Order.points(),
        Contribution::Donation.points(),
    )
}

pub(super) fn mastery_meter(parent: &mut ChildSpawnerCommands, name: &str, progress: u8) {
    let color = if progress == 100 {
        GOOD_TEXT
    } else {
        BOOK_ACCENT
    };
    let mut accessible = accessibility_label(format!("{name} mastery"), Role::ProgressIndicator);
    accessible.0.set_numeric_value(f64::from(progress));
    accessible.0.set_min_numeric_value(0.0);
    accessible.0.set_max_numeric_value(100.0);
    parent
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::Center,
            column_gap: px(9),
            ..default()
        })
        .with_children(|meter| {
            meter
                .spawn((
                    Node {
                        flex_grow: 1.0,
                        height: px(9),
                        overflow: Overflow::clip(),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    },
                    BackgroundColor(INSET_BG),
                    BorderColor::all(BUTTON_BORDER),
                    accessible,
                ))
                .with_child((
                    Node {
                        width: percent(f32::from(progress)),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(color),
                    Pickable::IGNORE,
                ));
            meter.spawn(label(format!("{progress}%"), 14.0, color));
        });
}

/// Fixed width keeps the manifold's reagent portraits aligned as names wrap.
pub(super) const BASE_STOCK_CHIP_WIDTH: f32 = 150.0;

/// Each family's colour on the manifold: its header band, and the stripe and
/// tag on every vial in it, so a hint naming "a halogen" points somewhere
/// visible even after the header has scrolled away.
pub(super) fn family_color(family: ChemFamily) -> Color {
    match family {
        ChemFamily::Metal => Color::srgb(0.74, 0.79, 0.88),
        ChemFamily::GasNonmetal => Color::srgb(0.45, 0.74, 1.00),
        ChemFamily::Halogen => Color::srgb(0.62, 0.90, 0.38),
        ChemFamily::Organic => Color::srgb(0.98, 0.72, 0.36),
        ChemFamily::AcidBaseBuffer => Color::srgb(0.82, 0.58, 0.98),
        ChemFamily::Radioactive => Color::srgb(0.98, 0.92, 0.32),
        ChemFamily::Industrial => Color::srgb(0.98, 0.52, 0.42),
        ChemFamily::Unclassified => TEXT_DIM,
    }
}

/// One vial's family, in the singular, for the tag under its name.
fn family_tag(family: ChemFamily) -> &'static str {
    match family {
        ChemFamily::Metal => "Metal",
        ChemFamily::GasNonmetal => "Nonmetal",
        ChemFamily::Halogen => "Halogen",
        ChemFamily::Organic => "Compound",
        ChemFamily::AcidBaseBuffer => "Buffer",
        ChemFamily::Radioactive => "Radioactive",
        ChemFamily::Industrial => "Industrial",
        ChemFamily::Unclassified => "Other",
    }
}

/// An illustrated stock vial. Every vial has the same fill level: this is a
/// color key for the reagent, not a reading of remaining dispenser stock.
fn stock_vial(parent: &mut ChildSpawnerCommands, color: Color, scale: f32) {
    parent
        .spawn((
            Node {
                width: px(24.0 * scale),
                height: px(36.0 * scale),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::End,
                flex_direction: FlexDirection::Column,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|vial| {
            vial.spawn((
                Node {
                    width: px(16.0 * scale),
                    height: px(5.0 * scale),
                    border_radius: BorderRadius::top(px(2.0 * scale)),
                    ..default()
                },
                BackgroundColor(TEXT_SECONDARY),
                Pickable::IGNORE,
            ));
            vial.spawn((
                Node {
                    width: px(22.0 * scale),
                    height: px(29.0 * scale),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(4.0 * scale)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.65, 0.82, 0.88, 0.10)),
                BorderColor::all(Color::srgba(0.72, 0.86, 0.92, 0.65)),
                Pickable::IGNORE,
            ))
            .with_children(|glass| {
                glass.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        bottom: px(1),
                        left: px(1),
                        right: px(1),
                        height: percent(77),
                        border: UiRect::top(px(1)),
                        ..default()
                    },
                    BackgroundColor(color),
                    BorderColor::all(color.mix(&Color::WHITE, 0.4)),
                    Pickable::IGNORE,
                ));
                glass.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        top: px(3),
                        bottom: px(4),
                        left: px(3),
                        width: px(2.0 * scale),
                        border_radius: BorderRadius::all(px(1)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.33)),
                    Pickable::IGNORE,
                ));
            });
        });
}

/// Every dispensable reagent, grouped by [`ChemFamily`] in display order and
/// alphabetised within each group, under a band in the family's colour.
fn stock_grid(panel: &mut ChildSpawnerCommands, db: &ChemDb, amount: Units, purity: f32) {
    for family in ChemFamily::ALL {
        let mut reagents: Vec<&chem_sim::Reagent> = db
            .reagents
            .dispensable()
            .filter(|r| r.family == family)
            .collect();
        if reagents.is_empty() {
            continue;
        }
        reagents.sort_by(|a, b| a.name.cmp(&b.name));
        let color = family_color(family);
        panel
            .spawn((
                Node {
                    width: percent(100),
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    margin: UiRect::top(px(6)),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                },
                BackgroundColor(INSET_BG.mix(&color, 0.14)),
                BorderColor::all(color),
            ))
            .with_child(label(family.label(), 15.0, color));
        panel.spawn(wrap_row()).with_children(|row| {
            for reagent in reagents {
                let id = reagent.id;
                let name = &reagent.name;
                let [r, g, b] = reagent.color;
                let (face, edge) = button_colors(ButtonTone::Choice, Interaction::None, false);
                row.spawn((
                    Button,
                    Node {
                        width: px(BASE_STOCK_CHIP_WIDTH), min_height: px(66),
                        padding: UiRect::new(px(11), px(8), px(6), px(6)), margin: UiRect::all(px(3)),
                        align_items: AlignItems::Center, column_gap: px(8),
                        border: UiRect::all(px(1)), border_radius: BorderRadius::all(px(5)), ..default()
                    },
                    BackgroundColor(face), BorderColor::all(edge), ButtonTone::Choice,
                    PanelAction::Dispense(id),
                    TooltipSource::new(name, format!("Dispense {amount} of {name} at {:.0}% stock purity into the loaded vessel.", purity * 100.0)),
                    accessibility_label(format!("Dispense {amount} of {name}"), Role::Button),
                )).with_children(|cell| {
                    // The family stripe: a fill of its own, because button
                    // feedback repaints the whole border on hover.
                    cell.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0), top: px(0), bottom: px(0), width: px(4),
                            border_radius: BorderRadius::left(px(5)),
                            ..default()
                        },
                        BackgroundColor(color),
                        Pickable::IGNORE,
                    ));
                    stock_vial(cell, Color::srgb(r, g, b), 0.9);
                    cell.spawn(Node { min_width: px(0), flex_grow: 1.0, flex_basis: px(0), flex_direction: FlexDirection::Column, row_gap: px(4), ..default() })
                        .with_children(|copy| {
                            copy.spawn((label(name, 14.0, TEXT), Pickable::IGNORE));
                            copy.spawn((Node { align_items: AlignItems::Center, column_gap: px(6), ..default() }, Pickable::IGNORE))
                                .with_children(|facts| {
                                    facts.spawn((label(family_tag(family), 11.0, color), Pickable::IGNORE));
                                    facts.spawn((label(amount.to_string(), 11.0, TEXT_SECONDARY), Pickable::IGNORE));
                                });
                        });
                });
            }
        });
    }
}

struct MasteryRow<'a> {
    reagent: &'a chem_sim::Reagent,
    progress: u8,
    matches_order: bool,
}

fn mastery_rows<'a>(
    db: &'a ChemDb,
    knowledge: &Knowledge,
    order: Option<&BookOrder>,
) -> Vec<MasteryRow<'a>> {
    let mut rows: Vec<_> = db
        .reagents
        .iter()
        .filter_map(|reagent| {
            let recipe = mastery::recipe_for(db, reagent.id)?;
            let progress = knowledge.mastery.progress(&recipe.key);
            (progress > 0 && knowledge.is_known(recipe.id)).then(|| MasteryRow {
                reagent,
                progress,
                matches_order: order
                    .is_some_and(|order| order.mastered_match(db, knowledge, reagent.id)),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.matches_order
            .cmp(&a.matches_order)
            .then_with(|| b.progress.cmp(&a.progress))
            .then_with(|| a.reagent.name.cmp(&b.reagent.name))
    });
    rows
}

fn filtered_mastery<'a>(
    rows: &'a [MasteryRow<'a>],
    view: &ChemMasterView,
) -> Vec<&'a MasteryRow<'a>> {
    let query = view.search.to_lowercase();
    rows.iter()
        .filter(|row| {
            view.category
                .is_none_or(|category| row.reagent.categories.contains(&category))
                && (query.trim().is_empty() || {
                    let name = row.reagent.name.to_lowercase();
                    query.split_whitespace().all(|word| name.contains(word))
                })
        })
        .collect()
}

fn mastery_filters(panel: &mut ChildSpawnerCommands, rows: &[MasteryRow], view: &ChemMasterView) {
    let category = |category: Option<Category>| category.map_or("All categories", Category::label);
    panel.spawn(wrap_row()).with_children(|filters| {
        let search = if view.editing.is_some() {
            format!("{}|", view.search)
        } else if view.search.is_empty() {
            "Search chemicals".into()
        } else {
            view.search.clone()
        };
        filters.spawn((
            styled_button_with_node(
                search,
                PanelAction::SearchMastery,
                if view.editing.is_some() {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Utility
                },
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(160),
                    justify_content: JustifyContent::Start,
                    ..machine_button_node()
                },
            ),
            accessibility_label("Search mastery by chemical name", Role::Button),
        ));
        if !view.search.is_empty() {
            filters.spawn((
                styled_button(
                    "Clear",
                    PanelAction::ClearMasterySearch,
                    ButtonTone::Utility,
                ),
                accessibility_label("Clear mastery search", Role::Button),
            ));
        }
        let caret_rotation = if view.categories_open { 225.0 } else { 45.0 };
        filters
            .spawn(styled_button_with_node(
                category(view.category),
                PanelAction::ToggleMasteryCategories,
                if view.categories_open {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Utility
                },
                Node {
                    column_gap: px(10),
                    ..machine_button_node()
                },
            ))
            .with_child((
                Node {
                    width: px(7),
                    height: px(7),
                    border: UiRect {
                        right: px(1.5),
                        bottom: px(1.5),
                        ..default()
                    },
                    ..default()
                },
                BorderColor::all(TEXT_SECONDARY),
                UiTransform::from_rotation(Rot2::degrees(caret_rotation)),
                Pickable::IGNORE,
            ));
    });
    if view.categories_open {
        panel
            .spawn((wrap_row(), BackgroundColor(INSET_BG)))
            .with_children(|menu| {
                let choices = Category::ALL.into_iter().filter(|category| {
                    rows.iter()
                        .any(|row| row.reagent.categories.contains(category))
                });
                for option in std::iter::once(None).chain(choices.map(Some)) {
                    menu.spawn(styled_button(
                        category(option),
                        PanelAction::ShowMasteryCategory(option),
                        if view.category == option {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Utility
                        },
                    ));
                }
            });
    }
}

fn mastery_list(
    panel: &mut ChildSpawnerCommands,
    rows: &[MasteryRow],
    view: &ChemMasterView,
    knowledge: &Knowledge,
    selected: Units,
    loaded: Option<&Container>,
) {
    mastery_filters(panel, rows, view);
    let visible = filtered_mastery(rows, view);
    if visible.is_empty() {
        panel.spawn(label(
            if rows.is_empty() {
                "Make a recipe, then deliver it or a recipe that uses it. Progress appears here after your first credit."
            } else {
                "No chemicals match the current filters."
            },
            14.0,
            TEXT_SECONDARY,
        ));
    }
    let blocked = match loaded {
        None => Some("Load a vessel to dispense."),
        Some(container) if !container.solution.available_volume().is_positive() => {
            Some("The loaded vessel is full.")
        }
        Some(_) => None,
    };
    for &MasteryRow {
        reagent,
        progress,
        matches_order,
    } in visible
    {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(10), px(6)),
                    align_items: AlignItems::Center,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(12),
                    row_gap: px(6),
                    min_height: px(52),
                    border: UiRect::left(px(if matches_order { 3 } else { 0 })),
                    border_radius: BorderRadius::all(px(5)),
                    ..default()
                },
                BackgroundColor(SECTION_BG),
                BorderColor::all(ORDER_ACCENT),
            ))
            .with_children(|row| {
                row.spawn(Node {
                    flex_basis: px(132),
                    flex_grow: 1.0,
                    align_items: AlignItems::Center,
                    column_gap: px(9),
                    ..default()
                })
                .with_children(|name| {
                    let [r, g, b] = reagent.color;
                    stock_vial(name, Color::srgb(r, g, b), 0.7);
                    name.spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                        ..default()
                    })
                    .with_children(|text| {
                        text.spawn(label(&reagent.name, 15.0, TEXT));
                        if matches_order {
                            text.spawn(label("Fits focused order", 11.0, ORDER_ACCENT));
                        }
                    });
                });
                row.spawn(Node {
                    flex_basis: px(140),
                    flex_grow: 2.0,
                    ..default()
                })
                .with_children(|meter| mastery_meter(meter, &reagent.name, progress));
                row.spawn(Node {
                    width: px(124),
                    justify_content: JustifyContent::End,
                    ..default()
                })
                .with_children(|action| {
                    if progress == 100 {
                        let title = format!("Dispense {selected} of {}", reagent.name);
                        let help = blocked.map_or_else(
                            || format!("Stock purity {:.0}%.", knowledge.dispense_purity() * 100.0),
                            str::to_owned,
                        );
                        action.spawn((
                            styled_button(
                                "Dispense",
                                PanelAction::Dispense(reagent.id),
                                if blocked.is_some() {
                                    ButtonTone::Disabled
                                } else {
                                    ButtonTone::Primary
                                },
                            ),
                            accessibility_label(title.clone(), Role::Button),
                            TooltipSource::new(title, help),
                        ));
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mastery_filters_combine_and_focused_matches_sort_first() {
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let mut knowledge = Knowledge::new(&db);
        for (chemical, orders) in [("bicaridine", 5), ("kelotane", 5), ("dylovene", 2)] {
            knowledge.learn(db.reactions.find(chemical).unwrap().id);
            knowledge.mastery.made_recipes.insert(chemical.into());
            for _ in 0..orders {
                knowledge.credit_mastery(&db, [db.reagent(chemical)], Contribution::Order);
            }
        }
        let mut order = BookOrder {
            entity: Entity::PLACEHOLDER,
            sequence: 1,
            label: "Burn treatment".into(),
            wanted: crate::orders::Wanted::Category(Category::Burns),
            amount: Units::whole(10),
            minimum_purity: knowledge.dispense_purity(),
            success_base: 0,
        };
        let rows = mastery_rows(&db, &knowledge, Some(&order));
        assert_eq!(
            rows.len(),
            3,
            "recipes at zero progress stay out of the list"
        );
        assert_eq!(rows[0].reagent.key, "kelotane");
        assert!(rows[0].matches_order);
        assert_eq!(rows[1].reagent.key, "bicaridine");

        let mut view = ChemMasterView {
            search: "  DYL  ".into(),
            category: Some(Category::Antitoxins),
            ..default()
        };
        let visible = filtered_mastery(&rows, &view);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].reagent.key, "dylovene");
        assert_eq!(visible[0].progress, 40);
        view.category = Some(Category::Burns);
        assert!(filtered_mastery(&rows, &view).is_empty());

        order.minimum_purity += 0.01;
        let rows = mastery_rows(&db, &knowledge, Some(&order));
        assert!(rows.iter().all(|row| !row.matches_order));
        assert_eq!(rows[0].reagent.key, "bicaridine");
    }
}

/// One tank: its contents as a swatch you draw from, then Fill and Drain.
fn tank_row(
    section: &mut ChildSpawnerCommands,
    db: &ChemDb,
    tank: Entity,
    container: &Container,
    loaded: bool,
) {
    use crate::machines::tanks::TankOp;
    let solution = &container.solution;
    let capacity = container.kind.capacity();
    let main = solution
        .iter()
        .max_by_key(|&(_, units)| units)
        .map(|(id, _)| db.reagents.get(id));
    let (text, swatch) = match main {
        Some(reagent) => {
            let others = solution.iter().count() - 1;
            (
                format!(
                    "{}{} · {}/{} · {:.0}%",
                    reagent.name,
                    if others > 0 {
                        format!(" +{others}")
                    } else {
                        String::new()
                    },
                    solution.total_volume(),
                    capacity,
                    solution.average_purity() * 100.0
                ),
                Color::srgb(reagent.color[0], reagent.color[1], reagent.color[2]),
            )
        }
        None => (format!("Empty · 0u/{capacity}"), TEXT_DIM),
    };
    section.spawn(wrap_row()).with_children(|row| {
        row.spawn(chip_button(
            text,
            swatch,
            2.0 * BASE_STOCK_CHIP_WIDTH,
            PanelAction::Tank(tank, TankOp::Draw),
        ));
        row.spawn(styled_button(
            "Fill",
            PanelAction::Tank(tank, TankOp::Fill),
            if loaded {
                ButtonTone::Choice
            } else {
                ButtonTone::Disabled
            },
        ));
        row.spawn(styled_button(
            "Drain",
            PanelAction::Tank(tank, TankOp::Drain),
            if main.is_some() {
                ButtonTone::Caution
            } else {
                ButtonTone::Disabled
            },
        ));
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn chemmaster5000_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    amount: Option<&DispenseAmount>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
    icons: &BookIconAssets,
    draft: &packager::AmountDraft,
    tanks: &[(Entity, &Container)],
    view: &ChemMasterView,
    order: Option<&BookOrder>,
) {
    let selected = amount.map(|a| a.0).unwrap_or(Units::whole(10));
    let mastery = mastery_rows(db, knowledge, order);
    let matching = mastery.iter().filter(|row| row.matches_order).count();

    panel.spawn(wrap_row()).with_children(|strip| {
        live_fact_chip(
            strip,
            icons,
            BookIcon::ChemMaster,
            "CM-5000",
            "ChemMaster compounder",
            "Station reagent supply and live sample workstation.",
            BOOK_ACCENT,
        );
        live_fact_chip(
            strip,
            icons,
            BookIcon::Inputs,
            selected.to_string(),
            "Transfer volume",
            "Each reagent control dispenses this exact amount into the loaded vessel.",
            BOOK_ACCENT,
        );
        live_fact_chip(
            strip,
            icons,
            BookIcon::Research,
            knowledge.research_points.to_string(),
            "Research bank",
            "Research is retained here for chemistry method development.",
            Color::srgb(0.76, 0.68, 0.96),
        );
        live_fact_chip(
            strip,
            icons,
            BookIcon::Recorded,
            format!(
                "{}/{}",
                knowledge.known_count(),
                db.reactions.recipe_count()
            ),
            "Recorded methods",
            "Methods currently documented in the chemistry field manual.",
            GOOD_TEXT,
        );
        live_fact_chip(
            strip,
            icons,
            BookIcon::Purity,
            format!("{:.0}%", knowledge.dispense_purity() * 100.0),
            "Stock purity",
            "Purity of every reagent this unit dispenses. Reactions inherit it, \
             so each step built on impure stock carries the loss forward.",
            if knowledge.next_upgrade_cost().is_none() {
                GOOD_TEXT
            } else {
                HPLC_IMPURITY
            },
        );
    });

    panel
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::FlexStart,
            column_gap: px(12),
            ..default()
        })
        .with_children(|workspace| {
            workspace
                .spawn(Node {
                    flex_basis: percent(0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                    ..default()
                })
                .with_children(|controls| {
                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Inputs,
                        "METERED TRANSFER",
                        "Choose the exact volume used by every stock control.",
                        |section| {
                            section.spawn(wrap_row()).with_children(|row| {
                                packager::amount_steps(
                                    row,
                                    draft,
                                    selected,
                                    PanelAction::SetAmount,
                                );
                            });
                        },
                    );

                    controls.spawn(wrap_row()).with_children(|tabs| {
                        for (choice, title) in [
                            (ChemMasterTab::BaseStock, "Base Stock".into()),
                            (
                                ChemMasterTab::Mastery,
                                match matching {
                                    0 => "Mastery".into(),
                                    1 => "Mastery · 1 order match".into(),
                                    count => format!("Mastery · {count} order matches"),
                                },
                            ),
                        ] {
                            tabs.spawn(styled_button(
                                title,
                                PanelAction::ShowChemMasterTab(choice),
                                if view.tab == choice {
                                    ButtonTone::Primary
                                } else {
                                    ButtonTone::Utility
                                },
                            ));
                        }
                    });
                    match view.tab {
                        ChemMasterTab::BaseStock => instrument_card(
                            controls,
                            icons,
                            BookIcon::RawReagent,
                            "BASE STOCK MANIFOLD",
                            "Choose a stock vial; the selected volume enters the loaded vessel.",
                            |section| {
                                stock_grid(section, db, selected, knowledge.dispense_purity())
                            },
                        ),
                        ChemMasterTab::Mastery => instrument_card(
                            controls,
                            icons,
                            BookIcon::Recorded,
                            "RECIPE MASTERY",
                            "Mastered recipes dispense directly into the loaded vessel.",
                            |section| {
                                section.spawn(label(
                                    mastery_credit_caption(),
                                    13.0,
                                    TEXT_SECONDARY,
                                ));
                                mastery_list(section, &mastery, view, knowledge, selected, loaded);
                            },
                        ),
                    }

                    if !tanks.is_empty() {
                        instrument_card(
                            controls,
                            icons,
                            BookIcon::RawReagent,
                            "STOCK TANKS",
                            "Chemistry made here, kept on the wall manifold for both ChemMasters.",
                            |section| {
                                for (tank, container) in tanks {
                                    tank_row(section, db, *tank, container, loaded.is_some());
                                }
                            },
                        );
                    }

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Purity,
                        "COLUMN CALIBRATION",
                        "Better filtration media raises the purity of everything \
                         this unit dispenses.",
                        |section| {
                            let tier = knowledge.dispenser_tier();
                            let max = Knowledge::max_dispenser_tier();
                            section.spawn(label(
                                format!(
                                    "Tier {tier} of {max}   •   dispensing at {:.0}%",
                                    knowledge.dispense_purity() * 100.0
                                ),
                                13.0,
                                TEXT,
                            ));
                            // Same rule as the hint purchase: only offer the
                            // button when it can actually go through.
                            match knowledge.next_upgrade_cost() {
                                None => {
                                    section.spawn(label(
                                        "Fully calibrated. Stock dispenses clean.",
                                        12.0,
                                        GOOD_TEXT,
                                    ));
                                }
                                Some(cost) if knowledge.research_points >= cost => {
                                    section.spawn(styled_button(
                                        format!("Recalibrate  ({cost} research)"),
                                        PanelAction::UpgradeDispenser,
                                        ButtonTone::Primary,
                                    ));
                                }
                                Some(cost) => {
                                    section.spawn(label(
                                        format!(
                                            "Needs {cost} research to recalibrate \
                                             to {:.0}%.",
                                            DISPENSE_PURITY
                                                .get(tier as usize + 1)
                                                .copied()
                                                .unwrap_or(1.0)
                                                * 100.0
                                        ),
                                        12.0,
                                        TEXT_DIM,
                                    ));
                                }
                            }
                        },
                    );

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Research,
                        "METHOD ARCHIVE",
                        "Research available to study new methods in the full book.",
                        |section| {
                            section.spawn(label(
                                format!("{} research banked", knowledge.research_points),
                                13.0,
                                TEXT,
                            ));
                            // Debug-only: the handler on the other end
                            // (`knowledge::handle_unlock_all`) is compiled
                            // out of release builds too, so this would be a
                            // button that silently did nothing in a shipped
                            // game rather than the playtest shortcut it looks
                            // like.
                            #[cfg(debug_assertions)]
                            if knowledge.known_count() < db.reactions.recipe_count() {
                                section.spawn(styled_button(
                                    "PLAYTEST: unlock all chemistry",
                                    PanelAction::UnlockAll,
                                    ButtonTone::Caution,
                                ));
                            }
                        },
                    );
                });

            workspace
                .spawn(Node {
                    width: px(318),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    ..default()
                })
                .with_children(|sample| {
                    chemmaster_sample_card(
                        sample,
                        db,
                        icons,
                        container_entity,
                        loaded,
                        marked,
                        reacting,
                    );
                });
        });
}

pub(super) fn instrument_card(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    title: &'static str,
    explanation: &'static str,
    build: impl FnOnce(&mut ChildSpawnerCommands),
) {
    panel
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(4),
            row_gap: px(2),
            ..default()
        })
        .with_children(|heading| {
            heading
                .spawn(icon_badge(title, explanation, 30.0))
                .with_children(|badge| {
                    badge.spawn(icon_image(
                        icons,
                        icon,
                        19.0,
                        machine_accent(MachineKind::ChemMaster5000),
                    ));
                });
            heading.spawn(label(
                title,
                12.0,
                section_title_color(MachineKind::ChemMaster5000),
            ));
        });
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(9)),
                row_gap: px(5),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
            BorderColor::all(Color::srgba(0.25, 0.34, 0.42, 0.80)),
        ))
        .with_children(build);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn chemmaster_sample_card(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    instrument_card(
        panel,
        icons,
        BookIcon::Packager,
        "LIVE SAMPLE",
        "Contents and live measurements of the loaded container.",
        |section| {
            section
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::Center,
                    padding: UiRect::vertical(px(8)),
                    ..default()
                })
                .with_children(|center| {
                    beaker_preview_sized(center, container_entity, 146.0, 214.0);
                });

            let Some(container) = loaded else {
                section.spawn(label("NO VESSEL LOADED", 14.0, TEXT_DIM));
                return;
            };

            section.spawn(label(
                format!(
                    "{}  |  {} / {}",
                    container.kind.label(),
                    container.solution.total_volume(),
                    container.kind.capacity()
                ),
                15.0,
                TEXT,
            ));

            // Above the reagent list, so the buttons don't walk down the card
            // as reagents are added or the PROCESSING badge comes and goes.
            section.spawn(row()).with_children(|actions| {
                actions.spawn(styled_button(
                    "Eject vessel",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                hold_to_empty(actions, "Empty vessel", MachineSlot::A);
            });

            if let Some(marked) = marked.filter(|marked| !marked.0.trim().is_empty()) {
                section.spawn(label(format!("MARKED: \"{}\"", marked.0), 12.0, LABEL_INK));
            }

            section.spawn(wrap_row()).with_children(|facts| {
                live_fact_chip(
                    facts,
                    icons,
                    BookIcon::Ph,
                    format!("{:.2}", container.solution.ph()),
                    "Sample pH",
                    "Live acidity or alkalinity of the full vessel.",
                    Color::srgb(0.58, 0.72, 0.96),
                );
                live_fact_chip(
                    facts,
                    icons,
                    BookIcon::Purity,
                    format!("{:.0}%", container.solution.average_purity() * 100.0),
                    "Average purity",
                    "Volume-weighted purity across the loaded mixture.",
                    HPLC_CLEAN,
                );
                live_fact_chip(
                    facts,
                    icons,
                    BookIcon::Temperature,
                    container.solution.temperature.to_string(),
                    "Sample temperature",
                    "Live vessel temperature; some reactions require an authored range.",
                    Color::srgb(0.95, 0.55, 0.32),
                );
            });

            if container.solution.is_empty() {
                section.spawn(label("VESSEL EMPTY", 12.0, TEXT_DIM));
            } else {
                section.spawn(label("REAGENT PROFILE", 12.0, TEXT_DIM));
                for (reagent, quantity) in container.solution.iter() {
                    let definition = db.reagents.get(reagent);
                    let [r, g, b] = definition.color;
                    section.spawn(row()).with_children(|token| {
                        stock_vial(token, Color::srgb(r, g, b), 0.55);
                        token.spawn(label(definition.name.clone(), 12.0, TEXT));
                        token.spawn(label(quantity.to_string(), 12.0, BOOK_ACCENT));
                        token.spawn(label(
                            format!("{:.0}%", container.solution.purity_of(reagent) * 100.0),
                            11.0,
                            TEXT_DIM,
                        ));
                    });
                }
            }

            if reacting {
                section
                    .spawn(icon_badge(
                        "Reaction active",
                        "The mixture is still processing; its composition remains live.",
                        42.0,
                    ))
                    .with_children(|status| {
                        status.spawn(icon_image(icons, BookIcon::DirectMix, 18.0, GOOD_TEXT));
                        status.spawn(label("PROCESSING", 13.0, GOOD_TEXT));
                    });
            }
        },
    );
}
