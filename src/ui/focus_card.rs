//! The focused recipe beside the controls that make it: the chain, each input
//! against the batch in hand, and one status line. Built when the guided step
//! changes; every reading is patched in place by [`patch`].
use super::*;
use crate::recipe_focus::{blocker_text, Evaluation, FocusEvaluation, Source, Status};

#[derive(Component)]
pub(crate) struct FocusAmount(ReagentId);
/// The status line. `workstation` names the machine to use next; the bench
/// leaves it off, being a workstation itself with no room to spare.
#[derive(Component)]
pub(crate) struct FocusStatus {
    workstation: bool,
}
#[derive(Component)]
pub(crate) struct FocusYield;

/// Focus this recipe, or clear it if it is already the focus.
pub(super) fn focus_button(reaction: ReactionId, focus: Option<ReactionId>) -> impl Bundle {
    let focused = focus == Some(reaction);
    styled_button(
        if focused {
            "Clear focus"
        } else {
            "Focus recipe"
        },
        if focused {
            PanelAction::ClearRecipeFocus
        } else {
            PanelAction::FocusRecipe(reaction)
        },
        ButtonTone::Utility,
    )
}

fn have_text(units: Units) -> String {
    if units.is_positive() {
        units.to_string()
    } else {
        "-".into()
    }
}

/// The status line and its colour.
pub(super) fn status_line(
    db: &ChemDb,
    evaluation: &Evaluation,
    workstation: bool,
) -> (String, Color) {
    let name = |id: &ReagentId| db.reagents.get(*id).name.clone();
    let (text, color) = match &evaluation.status {
        Status::Missing(missing) => (
            format!(
                "Missing {}",
                missing.iter().map(name).collect::<Vec<_>>().join(", ")
            ),
            TEXT_SECONDARY,
        ),
        Status::Combined => (
            "Sides mixed in one vessel - not prepared".into(),
            HPLC_IMPURITY,
        ),
        Status::Prepared => ("Prepared".into(), BOOK_ACCENT),
        Status::Reacting => ("Reacting".into(), GOOD_TEXT),
        Status::Paused { stage, blocker } => (
            match blocker {
                Some(blocker) if !matches!(blocker, chem_sim::Blocker::Missing(_)) => {
                    format!("Paused before {stage} - {}", blocker_text(db, *blocker))
                }
                _ => format!("Paused before {stage}"),
            },
            HPLC_IMPURITY,
        ),
        Status::Blocked(blocker) => (blocker_text(db, *blocker), HPLC_IMPURITY),
        Status::Formed(units) => (
            format!("Formed {units} {}", product_name(db, evaluation.step())),
            GOOD_TEXT,
        ),
    };
    match evaluation.workstation.filter(|_| workstation) {
        Some(kind) => (format!("{text}  ·  {}", kind.label()), color),
        None => (text, color),
    }
}

fn yield_line(db: &ChemDb, evaluation: &Evaluation) -> String {
    match (&evaluation.status, evaluation.yields) {
        (Status::Prepared, Some((units, limiting))) => format!(
            "Makes about {units}  ·  limited by {}",
            db.reagents.get(limiting).name
        ),
        _ => String::new(),
    }
}

fn input_row(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    evaluation: &Evaluation,
    reagent: ReagentId,
) {
    let Some(input) = evaluation.inputs.iter().find(|i| i.reagent == reagent) else {
        return;
    };
    let definition = db.reagents.get(reagent);
    let [r, g, b] = definition.color;
    let source = match input.source {
        Source::Stock => "stock",
        Source::Grind => "grinder",
        Source::Make(_) => "recipe",
        Source::Unknown(_) => "unrecorded",
        Source::Elsewhere => "elsewhere",
    };
    let mut row = parent.spawn(Node {
        width: percent(100),
        min_height: px(24),
        align_items: AlignItems::Center,
        column_gap: px(8),
        flex_shrink: 0.0,
        ..default()
    });
    // A made input is a step of its own: pick it to make more of it now.
    if let Source::Make(step) = input.source {
        row.insert((
            Button,
            PanelAction::PinFocusStep(step),
            ButtonTone::Utility,
            BackgroundColor(BUTTON_UTILITY),
            accessibility_label(format!("Make {}", definition.name), Role::Button),
        ));
    }
    row.with_children(|row| {
        row.spawn(swatch_chip(Color::srgb(r, g, b)));
        row.spawn((
            label(
                if input.catalyst {
                    format!("{} (catalyst)", definition.name)
                } else {
                    definition.name.clone()
                },
                13.0,
                TEXT,
            ),
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                ..default()
            },
        ));
        row.spawn(label(
            format!("{} part  ·  {source}", input.ratio.as_f32()),
            11.0,
            TEXT_DIM,
        ));
        row.spawn((
            FocusAmount(reagent),
            label(have_text(input.have), 13.0, TEXT_SECONDARY),
            Node {
                min_width: px(44),
                flex_shrink: 0.0,
                ..default()
            },
        ));
    });
}

fn group(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    evaluation: &Evaluation,
    heading: &str,
    reagents: impl IntoIterator<Item = ReagentId>,
) {
    parent.spawn(label(heading, 12.0, TEXT_SECONDARY));
    for reagent in reagents {
        input_row(parent, db, evaluation, reagent);
    }
}

/// FOCUS, then each step of the chain as a button that stays on it.
fn breadcrumb(crumbs: &mut ChildSpawnerCommands, db: &ChemDb, evaluation: &Evaluation) {
    crumbs.spawn(label("FOCUS", 10.0, BOOK_ACCENT));
    for (index, &reaction) in evaluation.path.iter().enumerate() {
        if index > 0 {
            crumbs.spawn(label(
                if index == 1 { "→ preparing" } else { "→" },
                11.0,
                TEXT_DIM,
            ));
        }
        let mut crumb = crumbs.spawn(styled_button(
            product_name(db, reaction),
            PanelAction::PinFocusStep(reaction),
            ButtonTone::Utility,
        ));
        if reaction == evaluation.step() {
            crumb.insert(Selected);
        }
    }
}

/// The synthesis bench's focus, in place of its title. Its socket cards
/// already read out every vessel, and on a small or scaled screen any extra
/// height in the bar pushes them off the edge - so one line, and the status
/// is clipped rather than wrapped. Picking a step is left to the rail.
pub(crate) fn strip(header: &mut ChildSpawnerCommands, db: &ChemDb, evaluation: &Evaluation) {
    let (status, color) = status_line(db, evaluation, false);
    let one_line = || TextLayout {
        linebreak: bevy::text::LineBreak::NoWrap,
        ..default()
    };
    header
        .spawn(Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            align_items: AlignItems::Center,
            column_gap: px(8),
            overflow: Overflow::clip(),
            ..default()
        })
        .with_children(|clip| {
            clip.spawn(label("FOCUS", 10.0, BOOK_ACCENT));
            clip.spawn((
                label(product_name(db, evaluation.step()), 17.0, TEXT),
                one_line(),
            ));
            clip.spawn((
                FocusStatus { workstation: false },
                label(status, 13.0, color),
                one_line(),
            ));
        });
}

/// The card beside a machine panel.
pub(crate) fn card(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    evaluation: &Evaluation,
) {
    let step = db.reactions.get(evaluation.step());
    parent
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(8)),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(5)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(INSET_BG),
            BorderColor::all(BOOK_ACCENT),
        ))
        .with_children(|card| {
            card.spawn(Node {
                width: percent(100),
                align_items: AlignItems::Center,
                column_gap: px(6),
                flex_wrap: FlexWrap::Wrap,
                ..default()
            })
            .with_children(|crumbs| {
                breadcrumb(crumbs, db, evaluation);
                crumbs.spawn(Node {
                    flex_grow: 1.0,
                    ..default()
                });
                crumbs
                    .spawn(icon_control(
                        PanelAction::ClearRecipeFocus,
                        "Clear focus",
                        "Stop working toward this recipe.",
                        24.0,
                        24.0,
                    ))
                    .with_children(|button| {
                        button.spawn(label("×", 14.0, TEXT_DIM));
                    });
            });
            match &step.process {
                chem_sim::ReactionProcess::Agitated { side_a, side_b } => {
                    let ids = |side: &[(ReagentId, Units)]| {
                        side.iter().map(|(id, _)| *id).collect::<Vec<_>>()
                    };
                    group(card, db, evaluation, "BEAKER A", ids(side_a));
                    group(card, db, evaluation, "BEAKER B", ids(side_b));
                }
                _ => {
                    let ids = step.reactants.iter().map(|(id, _)| *id);
                    group(card, db, evaluation, "INPUTS", ids);
                    if !step.catalysts.is_empty() {
                        let ids = step.catalysts.iter().map(|(id, _)| *id);
                        group(card, db, evaluation, "CATALYST", ids);
                    }
                }
            }
            if matches!(step.process, chem_sim::ReactionProcess::Staged) {
                card.spawn(label(preparation_line(db, step), 11.0, TEXT_SECONDARY));
            }
            let presentation = RecipePresentation::new(step, None);
            let mut conditions = vec![presentation.temperature];
            conditions.extend(presentation.ph);
            conditions.extend(presentation.minimum_purity);
            card.spawn(label(conditions.join("  ·  "), 11.0, TEXT_DIM));
            if let Some(unknown) = evaluation.unknown {
                let heading = "Needs a recipe you have not recorded:";
                card.spawn(label(heading, 11.0, ORDER_ACCENT));
                for hint in knowledge.visible_hints(db, unknown) {
                    card.spawn(label(format!("· {hint}"), 11.0, TEXT_SECONDARY));
                }
            }
            // Patched live as the batch moves: one clipped line each, so a
            // longer reading never re-wraps the card and shifts the rail.
            let one_line = || {
                (
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    Pickable::IGNORE,
                )
            };
            let no_wrap = TextLayout {
                linebreak: bevy::text::LineBreak::NoWrap,
                ..default()
            };
            let (status, color) = status_line(db, evaluation, true);
            card.spawn(one_line()).with_child((
                FocusStatus { workstation: true },
                label(status, 13.0, color),
                no_wrap,
            ));
            let yields = yield_line(db, evaluation);
            card.spawn(one_line())
                .with_child((FocusYield, label(yields, 12.0, TEXT_SECONDARY), no_wrap));
        });
}

/// Readings move every frame a batch runs; the card does not rebuild for them.
pub(crate) fn patch(
    db: Option<Res<ChemDb>>,
    focus: Res<FocusEvaluation>,
    mut amounts: Query<(&FocusAmount, &mut Text), (Without<FocusStatus>, Without<FocusYield>)>,
    mut status: Query<(&FocusStatus, &mut Text, &mut TextColor), Without<FocusYield>>,
    mut yields: Query<&mut Text, (With<FocusYield>, Without<FocusStatus>)>,
) {
    let (Some(db), Some(evaluation)) = (db, focus.0.as_ref()) else {
        return;
    };
    let set = |text: &mut Text, next: String| {
        let next = font_safe_text(next);
        if text.0 != next {
            text.0 = next;
        }
    };
    for (amount, mut text) in &mut amounts {
        if let Some(input) = evaluation.inputs.iter().find(|i| i.reagent == amount.0) {
            set(&mut text, have_text(input.have));
        }
    }
    for (status, mut text, mut color) in &mut status {
        let (line, line_color) = status_line(&db, evaluation, status.workstation);
        set(&mut text, line);
        if color.0 != line_color {
            color.0 = line_color;
        }
    }
    for mut text in &mut yields {
        set(&mut text, yield_line(&db, evaluation));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of<T: Component>(world: &mut World) -> String {
        world
            .query_filtered::<&Text, With<T>>()
            .single(world)
            .unwrap()
            .0
            .clone()
    }

    #[test]
    fn readings_patch_the_card_without_rebuilding_the_panel() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-focus-chain");
        app.update();
        app.update();
        let panel = |world: &mut World| {
            world
                .query_filtered::<Entity, With<PanelRoot>>()
                .single(world)
                .unwrap()
        };
        let drawn = panel(app.world_mut());
        assert_eq!(
            text_of::<FocusStatus>(app.world_mut()),
            "Missing Oxygen, Carbon, Sugar  |  ChemMaster 5000"
        );
        let selected: Vec<_> = app
            .world_mut()
            .query_filtered::<&PanelAction, With<Selected>>()
            .iter(app.world())
            .filter_map(|action| match action {
                PanelAction::PinFocusStep(step) => Some(*step),
                _ => None,
            })
            .collect();
        let db = app.world().resource::<ChemDb>();
        let oxygen = db.reagent("oxygen");
        assert_eq!(
            selected,
            vec![db.reactions.find("inaprovaline").unwrap().id],
            "the breadcrumb marks the prerequisite being prepared"
        );

        // A beaker the chemist filled, sitting on a bench out of the panel.
        let player = app
            .world_mut()
            .query_filtered::<Entity, With<LocalPlayer>>()
            .single(app.world())
            .unwrap();
        let mut beaker = Container::new(crate::containers::ContainerKind::Beaker);
        let _ = beaker.solution.add(oxygen, Units::whole(5));
        app.world_mut()
            .spawn((beaker, crate::containers::LoadedBy(vec![player])));
        app.update();
        app.update();
        assert_eq!(
            panel(app.world_mut()),
            drawn,
            "a reading must not rebuild the panel"
        );
        assert_eq!(
            text_of::<FocusStatus>(app.world_mut()),
            "Missing Carbon, Sugar  |  ChemMaster 5000"
        );
    }

    #[test]
    fn separately_prepared_sides_show_their_yield() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-focus");
        app.update();
        app.update();
        assert_eq!(
            text_of::<FocusStatus>(app.world_mut()),
            "Prepared  |  Synthesis bench"
        );
        assert_eq!(
            text_of::<FocusYield>(app.world_mut()),
            "Makes about 12u  |  limited by Carbon"
        );
    }
}
