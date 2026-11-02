//! The Analyzer panel and its HPLC trace.

use super::*;

/// Two beaker slots sharing one buffer, rather than the single slot every
/// other machine has: pull a reagent from Beaker A into the buffer, then push
/// it into Beaker B, without ejecting one to swap the other in.
pub(super) const HPLC_CLEAN: Color = Color::srgb(0.24, 0.86, 0.58);
pub(super) const HPLC_IMPURITY: Color = Color::srgb(0.96, 0.62, 0.20);
pub(super) const HPLC_INVERSE: Color = Color::srgb(0.88, 0.12, 0.48);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HplcProfile {
    Clean,
    Impure,
    Recoverable,
}

impl HplcProfile {
    pub(super) fn of(purity: f32, recoverable: bool) -> Self {
        if recoverable {
            Self::Recoverable
        } else if purity < 0.98 {
            Self::Impure
        } else {
            Self::Clean
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Clean => "CLEAN",
            Self::Impure => "IMPURITY",
            Self::Recoverable => "INVERSE",
        }
    }

    pub(super) fn color(self) -> Color {
        match self {
            Self::Clean => HPLC_CLEAN,
            Self::Impure => HPLC_IMPURITY,
            Self::Recoverable => HPLC_INVERSE,
        }
    }
}

pub(super) fn selected_hplc_reagent(
    solution: &chem_sim::Solution,
    requested: Option<ReagentId>,
) -> Option<ReagentId> {
    requested
        .filter(|reagent| solution.volume_of(*reagent).is_positive())
        .or_else(|| solution.iter().next().map(|(reagent, _)| reagent))
}

pub(super) fn hplc_cell(
    text: impl Into<String>,
    width: f32,
    size: f32,
    color: Color,
) -> impl Bundle {
    (
        Node {
            width: px(width),
            flex_shrink: 0.0,
            align_self: AlignSelf::Stretch,
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            ..default()
        },
        children![(
            Text::new(text.into()),
            TextFont::from_font_size(size),
            TextColor(color),
        )],
    )
}

/// A compact chromatogram. The x position is a stable presentation band, not
/// a fake scientific mass measurement; height is the reagent's share and the
/// orange cap is the measured impurity fraction. Authored inverse material is
/// magenta because the HPLC can recover its paired useful reagent.
pub(super) fn hplc_graph(
    section: &mut ChildSpawnerCommands,
    db: &ChemDb,
    solution: &chem_sim::Solution,
    selected: ReagentId,
) {
    let bands: Vec<_> = solution.iter().collect();
    let total = solution.total_volume().as_f32().max(0.01);

    section
        .spawn((
            Node {
                position_type: PositionType::Relative,
                width: percent(100),
                height: px(164),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.045, 0.052, 0.065)),
        ))
        .with_children(|graph| {
            graph.spawn((
                Text::new("ABSORBANCE"),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
                Node {
                    position_type: PositionType::Absolute,
                    left: px(8),
                    top: px(5),
                    ..default()
                },
            ));
            graph.spawn((
                Text::new("RETENTION  →"),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
                Node {
                    position_type: PositionType::Absolute,
                    right: px(8),
                    bottom: px(3),
                    ..default()
                },
            ));

            for bottom in [42.0, 82.0, 122.0] {
                graph.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(30),
                        bottom: px(bottom),
                        width: percent(94),
                        height: px(1),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.50, 0.56, 0.65, 0.14)),
                ));
            }
            graph.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(30),
                    bottom: px(22),
                    width: percent(94),
                    height: px(2),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.70, 0.74, 0.80)),
            ));
            graph.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(29),
                    bottom: px(22),
                    width: px(2),
                    height: px(126),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.70, 0.74, 0.80)),
            ));

            for (index, (reagent, amount)) in bands.iter().copied().enumerate() {
                let definition = db.reagents.get(reagent);
                let purity = solution.purity_of(reagent);
                let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
                let position = 10.0 + 82.0 * (index as f32 + 0.5) / bands.len() as f32;
                let height = (34.0 + amount.as_f32() / total * 92.0).clamp(34.0, 126.0);

                if reagent == selected {
                    graph.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(position - 2.5),
                            bottom: px(22),
                            width: percent(5),
                            height: px(126),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.25, 0.92, 0.58, 0.10)),
                    ));
                }

                // Total measured band. Impure and inverse-capable material
                // carry their diagnostic colour behind the clean fraction.
                graph.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(position),
                        bottom: px(23),
                        width: px(9),
                        height: px(height),
                        ..default()
                    },
                    BackgroundColor(profile.color()),
                ));
                if profile == HplcProfile::Impure {
                    graph.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(position),
                            bottom: px(23),
                            width: px(5),
                            height: px((height * purity).max(3.0)),
                            ..default()
                        },
                        BackgroundColor(HPLC_CLEAN),
                    ));
                }
                graph.spawn((
                    Text::new((index + 1).to_string()),
                    TextFont::from_font_size(12.0),
                    TextColor(if reagent == selected {
                        HPLC_CLEAN
                    } else {
                        TEXT_DIM
                    }),
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(position),
                        bottom: px(3),
                        ..default()
                    },
                ));
            }
        });
}

pub(super) fn analyzer_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    loaded: Option<&Container>,
    report: Option<&HplcReport>,
    chamber: Option<&Buffer>,
    requested_selection: Option<ReagentId>,
) {
    let selected = loaded
        .and_then(|container| selected_hplc_reagent(&container.solution, requested_selection));
    // A hint, not the gate: the server re-derives this exactly. Rejects are
    // everything but the selected band plus the share of it that is lost.
    let blocked = chamber
        .zip(loaded)
        .zip(selected)
        .is_some_and(|((chamber, loaded), selected)| {
            let band = loaded.solution.volume_of(selected).as_f32();
            let lost = if db.reagents.get(selected).recovers_to.is_some() {
                0.4
            } else {
                0.1
            };
            let rejects = loaded.solution.total_volume().as_f32() - band + band * lost;
            rejects > chamber.0.available_volume().as_f32()
        });

    panel
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label("HPLC / MASS PROFILE", 12.0, GOOD_TEXT));
            if let Some(reagent) = selected {
                let definition = db.reagents.get(reagent);
                let text = definition
                    .recovers_to
                    .as_deref()
                    .and_then(|key| db.reagents.id_of(key))
                    .map(|recovered| format!("Recover {}", db.reagents.get(recovered).name))
                    .unwrap_or_else(|| format!("Purify {}", definition.name));
                header.spawn(styled_button(
                    text,
                    PanelAction::Purify(reagent),
                    ButtonTone::Primary,
                ));
            }
        });

    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            let Some(container) = loaded else {
                section.spawn(label(
                    "INPUT SAMPLE   -   no container loaded",
                    14.0,
                    TEXT_DIM,
                ));
                return;
            };
            if container.solution.is_empty() {
                section.spawn(label(
                    "INPUT SAMPLE   -   container is empty.",
                    14.0,
                    TEXT_DIM,
                ));
                section.spawn(styled_button(
                    "Eject",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                return;
            }
            let selected = selected.expect("a non-empty solution has a selectable reagent");

            section.spawn(label(
                format!(
                    "INPUT SAMPLE   {} / {}   •   pH {:.2}   •   {:.0}% average purity",
                    container.solution.total_volume(),
                    container.kind.capacity(),
                    container.solution.ph(),
                    container.solution.average_purity() * 100.0,
                ),
                13.0,
                TEXT,
            ));
            hplc_graph(section, db, &container.solution, selected);
            section.spawn(wrap_row()).with_children(|legend| {
                for (name, color) in [
                    ("■ clean fraction", HPLC_CLEAN),
                    ("■ impurity", HPLC_IMPURITY),
                    ("■ recoverable inverse", HPLC_INVERSE),
                    ("▯ selected band", Color::srgb(0.45, 0.95, 0.68)),
                ] {
                    legend.spawn(label(name, 12.0, color));
                }
            });

            section
                .spawn(Node {
                    width: percent(100),
                    padding: UiRect::axes(px(8), px(3)),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn(hplc_cell("BAND / REAGENT", 250.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("VOLUME", 100.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("PURITY", 90.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("PROFILE", 130.0, 12.0, TEXT_DIM));
                });

            section
                .spawn((
                    Node {
                        width: percent(100),
                        max_height: px(154),
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    ScrollPane,
                ))
                .with_children(|table| {
                    for (index, (reagent, amount)) in container.solution.iter().enumerate() {
                        let definition = db.reagents.get(reagent);
                        let purity = container.solution.purity_of(reagent);
                        let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
                        let is_selected = reagent == selected;
                        let (background, border) =
                            button_colors(ButtonTone::Choice, Interaction::None, is_selected);
                        let mut row = table.spawn((
                            Button,
                            Node {
                                width: percent(100),
                                min_height: px(30),
                                padding: UiRect::axes(px(8), px(4)),
                                align_items: AlignItems::Center,
                                border: UiRect::all(px(1)),
                                ..default()
                            },
                            BackgroundColor(background),
                            BorderColor::all(border),
                            ButtonTone::Choice,
                            PanelAction::SelectHplc(reagent),
                        ));
                        if is_selected {
                            row.insert(Selected);
                        }
                        row.with_children(|row| {
                            let [r, g, b] = definition.color;
                            row.spawn(hplc_cell(
                                format!("{:02}   {}", index + 1, definition.name),
                                250.0,
                                13.0,
                                Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55),
                            ));
                            row.spawn(hplc_cell(amount.to_string(), 100.0, 13.0, TEXT));
                            row.spawn(hplc_cell(
                                format!("{:.0}%", purity * 100.0),
                                90.0,
                                13.0,
                                if purity >= 0.98 {
                                    GOOD_TEXT
                                } else {
                                    HPLC_IMPURITY
                                },
                            ));
                            row.spawn(hplc_cell(profile.label(), 130.0, 12.0, profile.color()));
                        });
                        let material = definition.material.description();
                        if !material.is_empty() {
                            table.spawn(label(material, 12.0, HPLC_IMPURITY));
                        }
                    }
                });

            let unknown = db
                .reactions
                .iter()
                .filter(|reaction| !knowledge.is_known(reaction.id))
                .filter(|reaction| {
                    reaction
                        .product_ids()
                        .any(|id| container.solution.volume_of(id).is_positive())
                })
                .count();
            section.spawn(row()).with_children(|row| {
                row.spawn(styled_button(
                    "Analyze",
                    PanelAction::Analyze,
                    ButtonTone::Primary,
                ));
                row.spawn(styled_button(
                    "Eject",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                row.spawn(label(
                    if unknown == 0 {
                        "No unrecorded signatures".to_string()
                    } else {
                        format!("{unknown} unrecorded signature(s)")
                    },
                    12.0,
                    if unknown == 0 { TEXT_DIM } else { GOOD_TEXT },
                ));
            });
        });

    if let Some(report) = report {
        let source = &db.reagents.get(report.source).name;
        let product = &db.reagents.get(report.product).name;
        panel.spawn(label(
            if report.recovered_inverse {
                format!(
                    "LAST RUN   {source} {:.0}% → {product} {} at {:.0}%   •   reject {}",
                    report.input_purity * 100.0,
                    report.product_amount,
                    report.product_purity * 100.0,
                    report.reject_amount,
                )
            } else {
                format!(
                    "LAST RUN   {source} {} at {:.0}% → {} at {:.0}%   •   reject {}",
                    report.input_amount,
                    report.input_purity * 100.0,
                    report.product_amount,
                    report.product_purity * 100.0,
                    report.reject_amount,
                )
            },
            12.0,
            GOOD_TEXT,
        ));
    }

    let Some(chamber) = chamber else {
        return;
    };
    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            section.spawn(label(
                format!(
                    "REJECT CHAMBER   {} / {}   •   pH {:.2}",
                    chamber.0.total_volume(),
                    chamber.0.max_volume(),
                    chamber.0.ph(),
                ),
                13.0,
                TEXT,
            ));
            if blocked {
                section.spawn(label(
                    "Chamber too full for this run. Pour some into a beaker first.",
                    12.0,
                    HPLC_IMPURITY,
                ));
            }
            if chamber.0.is_empty() {
                section.spawn(label("Empty", 12.0, TEXT_DIM));
            } else {
                hold_to_empty(section, "Empty chamber", MachineSlot::C);
            }
            for (reagent, amount) in chamber.0.iter() {
                section.spawn(row()).with_children(|line| {
                    line.spawn(label(
                        format!(
                            "{}  {}  {:.0}%",
                            db.reagents.get(reagent).name,
                            amount,
                            chamber.0.purity_of(reagent) * 100.0
                        ),
                        13.0,
                        TEXT,
                    ));
                    if loaded.is_some() {
                        line.spawn(styled_button(
                            "To beaker",
                            PanelAction::ToContainer(reagent, amount, MachineSlot::A),
                            ButtonTone::Primary,
                        ));
                    }
                });
            }
        });
}
