//! The ChemMaster 5000 panel.

use super::*;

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
fn stock_grid(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    amount: Units,
    purity: f32,
) {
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
) {
    let selected = amount.map(|a| a.0).unwrap_or(Units::whole(10));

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
                            const STEPS: [i32; 5] = [1, 5, 10, 25, 50];
                            section.spawn(wrap_row()).with_children(|row| {
                                for step in STEPS {
                                    let units = Units::whole(step);
                                    let mut entity = row.spawn(styled_button(
                                        format!("{step}u"),
                                        PanelAction::SetAmount(units),
                                        ButtonTone::Choice,
                                    ));
                                    if units == selected {
                                        entity.insert(Selected);
                                    }
                                }
                                let custom = !STEPS.iter().any(|s| Units::whole(*s) == selected);
                                packager::amount_field(
                                    row,
                                    draft,
                                    if custom {
                                        selected.to_string()
                                    } else {
                                        "Custom".into()
                                    },
                                    custom,
                                );
                            });
                        },
                    );

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::RawReagent,
                        "BASE STOCK MANIFOLD",
                        "Choose a stock vial; the selected volume enters the loaded vessel.",
                        |section| {
                            stock_grid(section, db, selected, knowledge.dispense_purity());
                        },
                    );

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
