//! One presentation model shared by roaming HUD, panels and world guidance.
use super::*;

#[derive(Resource, Default, Clone, PartialEq)]
pub(crate) struct TrainingTaskView {
    pub revision: u64,
    pub title: String,
    pub objective: String,
    pub next_action: String,
    pub progress: String,
    pub feedback: String,
    pub recap: String,
}

#[derive(Component)]
pub(crate) struct GuidePanelHost;
#[derive(Component)]
pub(super) struct GuideStrip;
#[derive(Component)]
pub(super) struct GuideStripText;

pub(super) fn refresh(world: &mut World) {
    let Some(runner) = world.get_resource::<Runner>() else {
        return;
    };
    let Some(lesson) = world
        .resource::<Lessons>()
        .0
        .iter()
        .find(|l| l.id == runner.lesson)
    else {
        world.insert_resource(TrainingTaskView::default());
        return;
    };
    let stage = lesson.stages.get(runner.stage);
    let mut view = TrainingTaskView {
        revision: runner.revision,
        title: if runner.finished {
            "Exercise complete".into()
        } else {
            lesson.title.clone()
        },
        objective: stage.map_or_else(String::new, |s| s.objective.clone()),
        next_action: stage.map_or_else(String::new, |s| {
            if lesson.id == "independent" {
                if runner.hint > 0 {
                    s.hints[runner.hint - 1].clone()
                } else {
                    String::new()
                }
            } else {
                s.next_action.clone()
            }
        }),
        progress: if lesson.id == "independent" && stage.is_some_and(|s| s.goal == Goal::Deliver) {
            format!("{} of 1 order delivered", runner.evidence.deliveries)
        } else {
            let step = (runner.stage + 1).min(lesson.stages.len());
            let core = world
                .resource::<Lessons>()
                .0
                .iter()
                .filter(|l| l.core)
                .position(|l| l.id == lesson.id);
            core.map_or_else(
                || format!("Step {step} of {}", lesson.stages.len()),
                |n| {
                    format!(
                        "Exercise {} of 6 · Step {step} of {}",
                        n + 1,
                        lesson.stages.len()
                    )
                },
            )
        },
        feedback: if runner.feedback.is_empty() {
            world
                .get_resource::<super::guidance::GuidanceState>()
                .map_or_else(String::new, |s| s.feedback.clone())
        } else {
            runner.feedback.clone()
        },
        recap: if runner.recap_left > 0.0 {
            runner.recap.clone()
        } else {
            String::new()
        },
    };
    let stage = stage.cloned();
    if let Some(stage) = stage {
        if !view.next_action.is_empty() {
            if let Some(instruction) = super::guidance::inventory_instruction(world, &stage) {
                view.next_action = instruction;
            }
        }
    }
    let settings = world.get_resource::<crate::settings::Settings>();
    if let Some(settings) = settings {
        let labels = world.get_resource::<crate::local_input::presentation::InstructionBindings>();
        for text in [
            &mut view.objective,
            &mut view.next_action,
            &mut view.feedback,
            &mut view.recap,
        ] {
            *text = crate::textbook::expand_for_input(text, settings, labels);
        }
    }
    let previous = world.get_resource::<TrainingTaskView>();
    view.revision = previous.map_or(1, |p| p.revision);
    if previous != Some(&view) {
        view.revision += 1;
        world.insert_resource(view);
    }
}

pub(super) fn sync_panels(
    mut commands: Commands,
    view: Res<TrainingTaskView>,
    hosts: Query<(Entity, Option<&Children>), With<GuidePanelHost>>,
    strips: Query<Entity, With<GuideStrip>>,
    mut texts: Query<&mut Text, With<GuideStripText>>,
    runner: Option<Res<Runner>>,
) {
    // A walkthrough bubble says the same thing, pointing at the control.
    if view.objective.is_empty() || runner.is_some_and(|r| r.walkthroughs.showing) {
        for strip in &strips {
            commands.entity(strip).try_despawn();
        }
        return;
    }
    let content = [
        view.progress.as_str(),
        view.objective.as_str(),
        view.next_action.as_str(),
        view.feedback.as_str(),
        view.recap.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    if view.is_changed() {
        for mut text in &mut texts {
            text.set_if_neq(Text::new(content.clone()));
        }
    }
    for (host, children) in &hosts {
        if children.is_some_and(|c| c.iter().any(|e| strips.contains(e))) {
            continue;
        }
        let strip = commands
            .spawn((
                GuideStrip,
                crate::ui::projected::AvoidProjected,
                Node {
                    width: percent(100),
                    max_height: vh(20),
                    flex_shrink: 0.0,
                    overflow: Overflow::scroll_y(),
                    padding: UiRect::all(px(8)),
                    ..default()
                },
                BackgroundColor(crate::ui::TIP_BG),
                crate::ui::ScrollPane,
                crate::ui::SkipScrollRestore,
                ScrollPosition::default(),
                children![(
                    Text::new(content.clone()),
                    TextFont::from_font_size(14.0),
                    TextColor(crate::ui::TEXT),
                    GuideStripText
                )],
            ))
            .id();
        commands.entity(host).insert_children(0, &[strip]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(lesson: &str) -> App {
        let mut app = App::new();
        app.init_resource::<Lessons>()
            .init_resource::<TrainingTaskView>()
            .init_resource::<crate::settings::Settings>()
            .insert_resource(Runner::new(lesson.into()))
            .add_systems(Update, (refresh, sync_panels).chain());
        app
    }
    #[test]
    fn newly_opened_panels_receive_the_same_task_and_remove_it_for_free_practice() {
        let mut app = app("delivery");
        app.update();
        let host = app
            .world_mut()
            .spawn((Node::default(), GuidePanelHost))
            .id();
        app.update();
        let objective = app.world().resource::<TrainingTaskView>().objective.clone();
        let text = app
            .world_mut()
            .query_filtered::<&Text, With<GuideStripText>>()
            .single(app.world())
            .unwrap();
        assert!(text.0.contains(&objective));
        assert!(text.0.contains("Load the sample"));
        assert_eq!(app.world().get::<Children>(host).unwrap().len(), 1);
        app.world_mut().resource_mut::<Runner>().lesson = "free".into();
        app.update();
        assert!(app
            .world_mut()
            .query_filtered::<Entity, With<GuideStrip>>()
            .iter(app.world())
            .next()
            .is_none());
    }
    #[test]
    fn independent_objective_is_visible_but_actions_wait_for_a_requested_hint() {
        let mut app = app("independent");
        app.update();
        assert!(!app
            .world()
            .resource::<TrainingTaskView>()
            .objective
            .is_empty());
        assert!(app
            .world()
            .resource::<TrainingTaskView>()
            .next_action
            .is_empty());
        app.world_mut().resource_mut::<Runner>().hint = 1;
        app.update();
        assert!(!app
            .world()
            .resource::<TrainingTaskView>()
            .next_action
            .is_empty());
        app.world_mut().resource_mut::<Runner>().stage = 3;
        app.world_mut().resource_mut::<Runner>().evidence.deliveries = 1;
        app.update();
        assert_eq!(
            app.world().resource::<TrainingTaskView>().progress,
            "1 of 1 order delivered"
        );
    }
}
