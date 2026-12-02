//! Guide controls shared with the Full Book and live recipe readouts.
use super::*;
use crate::recipe_focus::{Evaluation, FocusEvaluation, Status};

#[derive(Component)]
pub(crate) struct FocusAmount(ReagentId);

#[derive(Component)]
pub(crate) struct FocusYield;

pub(super) fn focus_button(reaction: ReactionId, focus: Option<ReactionId>) -> impl Bundle {
    let focused = focus == Some(reaction);
    styled_button(
        if focused {
            "Open guide"
        } else {
            "Guide recipe"
        },
        if focused {
            PanelAction::OpenNotebookGuide
        } else {
            PanelAction::FocusRecipe(reaction)
        },
        ButtonTone::Utility,
    )
}

pub(super) fn amount(line: &mut ChildSpawnerCommands, reagent: ReagentId) {
    line.spawn((FocusAmount(reagent), label("", 13.0, TEXT_SECONDARY)));
}

fn yield_line(db: &ChemDb, evaluation: &Evaluation) -> String {
    match (&evaluation.status, evaluation.yields) {
        (Status::Prepared, Some((units, limiting))) => format!(
            "Prepared batch makes about {units}. Limited by {}.",
            db.reagents.get(limiting).name
        ),
        _ => String::new(),
    }
}

pub(super) fn yield_readout(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    evaluation: &Evaluation,
) {
    parent.spawn((
        FocusYield,
        label(yield_line(db, evaluation), 14.0, TEXT_SECONDARY),
    ));
}

pub(crate) fn patch(
    db: Option<Res<ChemDb>>,
    focus: Res<FocusEvaluation>,
    mut amounts: Query<(&FocusAmount, &mut Text), Without<FocusYield>>,
    mut yields: Query<&mut Text, With<FocusYield>>,
) {
    let (Some(db), Some(evaluation)) = (db, focus.0.as_ref()) else {
        return;
    };
    for (amount, mut text) in &mut amounts {
        if let Some(input) = evaluation
            .inputs
            .iter()
            .find(|input| input.reagent == amount.0)
        {
            let next = if input.have > input.gathered {
                format!("Tank {}", input.have)
            } else {
                format!("Have {}", input.gathered)
            };
            if text.0 != next {
                text.0 = next;
            }
        }
    }
    for mut text in &mut yields {
        let next = font_safe_text(yield_line(&db, evaluation));
        if text.0 != next {
            text.0 = next;
        }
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
    fn readings_patch_the_guide_without_rebuilding_the_panel() {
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
        let first = text_of::<reference::NextAction>(app.world_mut());
        assert!(first.contains("Oxygen at the ChemMaster 5000"), "{first}");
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
            vec![db.reactions.find("inaprovaline").unwrap().id]
        );

        let player = app
            .world_mut()
            .query_filtered::<Entity, With<LocalPlayer>>()
            .single(app.world())
            .unwrap();
        let mut beaker = Container::new(ContainerKind::Beaker);
        let _ = beaker.solution.add(oxygen, Units::whole(2));
        app.world_mut()
            .spawn((beaker, crate::containers::LoadedBy(vec![player])));
        app.update();
        app.update();
        assert_eq!(panel(app.world_mut()), drawn);
        let next = text_of::<reference::NextAction>(app.world_mut());
        assert!(next.contains("Oxygen at the ChemMaster 5000"), "{next}");
        assert_ne!(first, next, "the required pour should decrease");
    }

    #[test]
    fn separately_prepared_sides_show_their_yield() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-focus");
        app.update();
        app.update();
        let yield_text = text_of::<FocusYield>(app.world_mut());
        assert!(yield_text.contains("12u"), "{yield_text}");
        assert!(yield_text.contains("Carbon"), "{yield_text}");
    }
}
