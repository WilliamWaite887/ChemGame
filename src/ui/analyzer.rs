//! Sample readout, chromatogram, and single-pass purification controls.

use super::*;
use crate::analysis_reports::AnalysisReport;
use crate::machines::hplc::{self, Unavailable};

pub(super) const HPLC_CLEAN: Color = Color::srgb(0.24, 0.86, 0.58);
pub(super) const HPLC_IMPURITY: Color = Color::srgb(0.96, 0.62, 0.20);
const HPLC_INVERSE: Color = Color::srgb(0.88, 0.40, 0.72);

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

    fn color(self) -> Color {
        match self {
            Self::Clean => HPLC_CLEAN,
            Self::Impure => HPLC_IMPURITY,
            Self::Recoverable => HPLC_INVERSE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AnalyzerReadout {
    selected: Option<ReagentId>,
    scan: Option<(u64, bool)>,
    paper_at_output: bool,
    pass: Option<Result<HplcReport, Unavailable>>,
    last_pass: Option<HplcReport>,
}

impl AnalyzerReadout {
    pub(super) fn new(
        db: &ChemDb,
        loaded: Option<&Container>,
        report: Option<&AnalysisReport>,
        selection: Option<ReagentId>,
        last_pass: Option<HplcReport>,
        paper_at_output: bool,
    ) -> Self {
        let sample = loaded.map(|container| &container.solution);
        let selected = sample.and_then(|sample| selected_hplc_reagent(sample, selection));
        Self {
            selected,
            scan: report
                .zip(sample)
                .map(|(report, sample)| (report.id, report.matches(sample, db))),
            paper_at_output,
            pass: sample
                .zip(selected)
                .map(|(sample, reagent)| hplc::pass(db, sample, reagent).map(|pass| pass.report)),
            last_pass,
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
        children![label(text, size, color)],
    )
}

pub(super) fn analyzer_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    loaded: Option<(Entity, &Container)>,
    report: Option<&AnalysisReport>,
    readout: AnalyzerReadout,
    locked: bool,
) {
    let Some((item, container)) = loaded else {
        panel
            .spawn((section(), BackgroundColor(SECTION_BG)))
            .with_children(|bay| {
                bay.spawn(label("Sample bay empty", 18.0, TEXT));
                bay.spawn(label(
                    "Load a vessel from your hands or pack.",
                    14.0,
                    TEXT_SECONDARY,
                ));
            });
        return;
    };

    let solution = &container.solution;
    let ready_report = readout
        .scan
        .filter(|(_, current)| *current)
        .map(|(id, _)| id);
    let can_print = ready_report.is_some() && !readout.paper_at_output && !locked;
    panel
        .spawn((
            Node {
                align_items: AlignItems::Center,
                column_gap: px(10),
                padding: UiRect::axes(px(12), px(7)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|header| {
            beaker_preview_sized(header, Some(item), 38.0, 52.0);
            header
                .spawn(Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    ..default()
                })
                .with_children(|sample| {
                    sample.spawn(label(container.kind.label(), 17.0, TEXT));
                    sample.spawn(label(
                        format!(
                            "{} / {}   ·   pH {:.2}   ·   {:.1}% average purity",
                            solution.total_volume(),
                            container.kind.capacity(),
                            solution.ph(),
                            solution.average_purity() * 100.0,
                        ),
                        13.0,
                        TEXT_SECONDARY,
                    ));
                    let (message, color) = if solution.is_empty() {
                        ("Sample vessel is empty", TEXT_DIM)
                    } else {
                        match (readout.scan, readout.paper_at_output) {
                            (Some((_, false)), _) => {
                                ("Sample changed. Analyze again.", HPLC_IMPURITY)
                            }
                            (Some(_), true) => (
                                "Pick up the printed report beside the Analyzer.",
                                HPLC_IMPURITY,
                            ),
                            (Some(_), false) => ("Analysis complete", GOOD_TEXT),
                            (None, _) => ("Analyze to read reagent effects.", TEXT_SECONDARY),
                        }
                    };
                    sample.spawn(label(message, 13.0, color));
                });
            header
                .spawn(Node {
                    column_gap: px(6),
                    row_gap: px(4),
                    justify_content: JustifyContent::End,
                    max_width: percent(49),
                    ..wrap_row()
                })
                .with_children(|actions| {
                    actions.spawn(styled_button(
                        "Analyze",
                        PanelAction::Analyze,
                        if locked || solution.is_empty() {
                            ButtonTone::Disabled
                        } else if can_print {
                            ButtonTone::Utility
                        } else {
                            ButtonTone::Primary
                        },
                    ));
                    actions.spawn(styled_button(
                        "Print Report",
                        PanelAction::PrintReport(ready_report.unwrap_or_default()),
                        if can_print {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Disabled
                        },
                    ));
                    actions.spawn(styled_button(
                        "Eject",
                        PanelAction::Eject(MachineSlot::A),
                        if locked {
                            ButtonTone::Disabled
                        } else {
                            ButtonTone::Utility
                        },
                    ));
                });
        });

    let Some(selected) = readout.selected else {
        return;
    };
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Start,
            column_gap: px(10),
            row_gap: px(10),
            ..default()
        })
        .with_children(|columns| {
            let column = || {
                (
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(290),
                        min_width: px(0),
                        row_gap: px(6),
                        ..section()
                    },
                    BackgroundColor(SECTION_BG),
                )
            };
            columns.spawn(column()).with_children(|composition| {
                composition.spawn(label("Composition", 16.0, TEXT));
                chromatogram(composition, db, item, solution, selected);
                reagent_rows(composition, db, item, solution, selected);
            });
            columns.spawn(column()).with_children(|pass| {
                pass.spawn(label("One-pass forecast", 16.0, TEXT));
                match readout.pass {
                    Some(Ok(forecast)) => forecast_card(pass, db, item, forecast, locked),
                    Some(Err(Unavailable::AlreadyPure)) => {
                        pass.spawn(label(
                            "This reagent is already at 100% purity.",
                            13.0,
                            TEXT_SECONDARY,
                        ));
                    }
                    Some(Err(Unavailable::TooSmall)) => {
                        pass.spawn(label(
                            "Too little of this reagent to retain a product.",
                            13.0,
                            HPLC_IMPURITY,
                        ));
                    }
                    _ => {}
                }
                if let Some(last) = readout.last_pass {
                    pass.spawn(accent_rule(HPLC_CLEAN.with_alpha(0.45)));
                    let product = &db.reagents.get(last.product).name;
                    pass.spawn(label("Last pass", 13.0, TEXT_SECONDARY));
                    pass.spawn(label(
                        format!(
                            "Kept {} {product} at {:.1}%",
                            last.product_amount,
                            last.product_purity * 100.0
                        ),
                        14.0,
                        GOOD_TEXT,
                    ));
                    pass.spawn(label(
                        format!("Discarded {}", last.waste_amount),
                        13.0,
                        HPLC_IMPURITY,
                    ));
                }
            });
        });

    if let Some(report) = report.filter(|_| ready_report.is_some()) {
        report_details(panel, db, report, selected);
    }
}

fn forecast_card(
    pane: &mut ChildSpawnerCommands,
    db: &ChemDb,
    item: Entity,
    forecast: HplcReport,
    locked: bool,
) {
    let source = &db.reagents.get(forecast.source).name;
    let product = &db.reagents.get(forecast.product).name;
    let lost = forecast.input_amount - forecast.product_amount;
    pane.spawn(label(
        format!(
            "Selected  {} {source} at {:.1}%",
            forecast.input_amount,
            forecast.input_purity * 100.0
        ),
        14.0,
        TEXT,
    ));
    pane.spawn(label(
        format!(
            "Keeps  {} {product} at {:.1}%",
            forecast.product_amount,
            forecast.product_purity * 100.0
        ),
        14.0,
        GOOD_TEXT,
    ));
    pane.spawn(label(
        format!(
            "Discards  {} permanently  ·  {} of {source}",
            forecast.waste_amount, lost
        ),
        13.0,
        HPLC_IMPURITY,
    ));
    let retained = forecast.product_amount.as_f32()
        / (forecast.product_amount + forecast.waste_amount).as_f32();
    pane.spawn((
        Node {
            height: px(5),
            width: percent(100),
            margin: UiRect::vertical(px(3)),
            border_radius: BorderRadius::all(px(2)),
            ..default()
        },
        BackgroundColor(HPLC_IMPURITY.with_alpha(0.65)),
    ))
    .with_children(|bar| {
        bar.spawn((
            Node {
                width: percent(retained * 100.0),
                height: percent(100),
                ..default()
            },
            BackgroundColor(HPLC_CLEAN),
        ));
    });
    pane.spawn(styled_button(
        if forecast.recovered_inverse {
            format!("Recover {product}")
        } else {
            format!("Purify {source}")
        },
        PanelAction::Purify(item, forecast),
        if locked {
            ButtonTone::Disabled
        } else {
            ButtonTone::Primary
        },
    ));
}

fn report_details(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    report: &AnalysisReport,
    selected: ReagentId,
) {
    panel
        .spawn((
            Node {
                row_gap: px(6),
                ..section()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|section| {
            if let Some(findings) = &report.findings {
                section.spawn(label("Findings", 16.0, TEXT));
                section.spawn(label(findings, 14.0, TEXT));
            }
            section.spawn(label(
                format!(
                    "Reagent effects   ·   pH {:.2} and {:.1} K at scan",
                    report.ph, report.temperature
                ),
                16.0,
                TEXT,
            ));
            let key = &db.reagents.get(selected).key;
            if let Some(chemical) = report
                .chemicals
                .iter()
                .find(|chemical| &chemical.key == key)
            {
                section.spawn(label(chemical.reading(), 14.0, GOOD_TEXT));
                for line in chemical.effects(Some(db)) {
                    section.spawn(label(line, 14.0, TEXT_SECONDARY));
                }
            }
        });
}

fn reagent_rows(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    item: Entity,
    solution: &chem_sim::Solution,
    selected: ReagentId,
) {
    panel
        .spawn((
            Node {
                max_height: px(126),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                row_gap: px(3),
                ..default()
            },
            ScrollPosition::default(),
            ScrollPane,
        ))
        .with_children(|rows| {
            for (reagent, amount) in solution.iter() {
                let definition = db.reagents.get(reagent);
                let purity = solution.purity_of(reagent);
                let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
                let is_selected = reagent == selected;
                let (background, border) =
                    button_colors(ButtonTone::Choice, Interaction::None, is_selected);
                let mut row = rows.spawn((
                    Button,
                    Node {
                        width: percent(100),
                        min_height: px(30),
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(8), px(3)),
                        column_gap: px(8),
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                        ..default()
                    },
                    BackgroundColor(background),
                    BorderColor::all(border),
                    ButtonTone::Choice,
                    PanelAction::SelectHplc(item, reagent),
                ));
                if is_selected {
                    row.insert(Selected);
                }
                row.with_children(|row| {
                    row.spawn((
                        Node {
                            width: px(5),
                            height: px(12),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(profile.color()),
                    ));
                    row.spawn(label(&definition.name, 14.0, TEXT)).insert(Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        ..default()
                    });
                    row.spawn(hplc_cell(amount.to_string(), 54.0, 13.0, TEXT));
                    row.spawn(hplc_cell(
                        format!("{:.1}%", purity * 100.0),
                        56.0,
                        13.0,
                        profile.color(),
                    ));
                });
            }
        });
}

/// The bars follow the same order as the reagent rows. Their height shows
/// volume share and their colour separates the pure and impure fractions.
fn chromatogram(
    pane: &mut ChildSpawnerCommands,
    db: &ChemDb,
    item: Entity,
    solution: &chem_sim::Solution,
    selected: ReagentId,
) {
    let total = solution.total_volume().as_f32();
    pane.spawn((
        Node {
            width: percent(100),
            height: px(78),
            padding: UiRect::axes(px(10), px(7)),
            column_gap: px(3),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(Color::srgb(0.045, 0.052, 0.065)),
    ))
    .with_children(|graph| {
        for y in [14, 33, 52] {
            graph.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    right: px(10),
                    bottom: px(y),
                    height: px(1),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.49, 0.68, 0.73, 0.18)),
            ));
        }
        for (reagent, amount) in solution.iter() {
            let definition = db.reagents.get(reagent);
            let purity = solution.purity_of(reagent);
            let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
            let height = 8.0 + 53.0 * amount.as_f32() / total;
            let tint = if reagent == selected {
                HPLC_CLEAN.with_alpha(0.12)
            } else {
                Color::NONE
            };
            graph
                .spawn((
                    Button,
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        justify_content: JustifyContent::End,
                        align_items: AlignItems::Center,
                        flex_direction: FlexDirection::Column,
                        ..default()
                    },
                    BackgroundColor(tint),
                    PreserveButtonBackground,
                    PanelAction::SelectHplc(item, reagent),
                    TooltipSource::new(
                        &definition.name,
                        format!("{amount} · {:.1}% purity", purity * 100.0),
                    ),
                ))
                .with_children(|band| {
                    band.spawn((
                        Node {
                            width: percent(66),
                            max_width: px(19),
                            height: px(height),
                            align_items: AlignItems::End,
                            border_radius: BorderRadius::top(px(2)),
                            ..default()
                        },
                        BackgroundColor(profile.color()),
                    ))
                    .with_children(|bar| {
                        if profile == HplcProfile::Impure {
                            bar.spawn((
                                Node {
                                    width: percent(100),
                                    height: percent(purity * 100.0),
                                    ..default()
                                },
                                BackgroundColor(HPLC_CLEAN),
                            ));
                        }
                    });
                });
        }
    });
}
