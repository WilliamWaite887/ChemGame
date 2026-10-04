//! The JOYEUSE console panel, client-side. The authority decides every
//! word; this only draws the latest [`AiConsoleOpened`] and sends button
//! presses back. Modelled on the Security case conversation panel.

use bevy::prelude::*;

use super::{AiConsoleAction, AiConsoleChoice, AiConsoleOpened, AiDevice};
use crate::interaction::InteractionMode;
use crate::player::LocalPlayer;
use crate::AppState;

#[derive(Resource, Default)]
pub(crate) struct View(pub(crate) Option<AiConsoleOpened>);

/// The panel the local player actually opened, rather than a menu visit.
pub(crate) fn visible_terminal(world: &World) -> Option<Entity> {
    world
        .get_resource::<View>()?
        .0
        .as_ref()
        .map(|view| view.target)
}
#[derive(Component)]
struct Panel;
#[derive(Component)]
struct ButtonAction(Option<AiConsoleChoice>);

type Pressed<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Interaction, &'static ButtonAction),
    (Changed<Interaction>, With<Button>),
>;

/// Terminal green on black: reads as a machine talking, not a person.
const SCREEN: Color = Color::srgb(0.02, 0.05, 0.04);
const PHOSPHOR: Color = Color::srgb(0.62, 0.95, 0.74);
const FRAME: Color = Color::srgb(0.20, 0.42, 0.32);

pub(super) fn register(app: &mut App) {
    app.init_resource::<View>()
        .add_systems(OnExit(AppState::Playing), reset)
        .add_systems(
            Update,
            (opened, buttons, closed, draw)
                .chain()
                .run_if(in_state(AppState::Playing)),
        );
}

fn reset(mut view: ResMut<View>) {
    *view = View::default();
}

fn opened(
    mut messages: MessageReader<AiConsoleOpened>,
    mut view: ResMut<View>,
    mut modes: Query<&mut InteractionMode, With<LocalPlayer>>,
) {
    for message in messages.read() {
        for mut mode in &mut modes {
            if mode.is_roaming() || *mode == InteractionMode::AiConsole {
                *mode = InteractionMode::AiConsole;
                view.0 = Some(message.clone());
            }
        }
    }
}

fn buttons(
    buttons: Pressed,
    view: Res<View>,
    mut modes: Query<&mut InteractionMode, With<LocalPlayer>>,
    mut requests: MessageWriter<AiConsoleAction>,
    activation: crate::menu::ControlActivation,
) {
    for (entity, interaction, action) in &buttons {
        if *interaction != Interaction::Pressed || !activation.accepts(entity) {
            continue;
        }
        for mut mode in &mut modes {
            if *mode != InteractionMode::AiConsole {
                continue;
            }
            match (action.0, view.0.as_ref()) {
                // The console stays up: the authority answers with a new screen.
                (Some(choice), Some(view)) => {
                    requests.write(AiConsoleAction {
                        target: view.target,
                        choice,
                    });
                }
                _ => *mode = InteractionMode::Roaming,
            }
        }
    }
}

/// Tells the authority when the console closes, however it closed (Esc, the
/// log-off button), so it stops pushing refreshes that would reopen it.
fn closed(
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    view: Res<View>,
    mut was_open: Local<bool>,
    mut requests: MessageWriter<AiConsoleAction>,
) {
    let open = modes.iter().any(|mode| *mode == InteractionMode::AiConsole);
    if *was_open && !open {
        if let Some(view) = view.0.as_ref() {
            requests.write(AiConsoleAction {
                target: view.target,
                choice: AiConsoleChoice::LogOff,
            });
        }
    }
    *was_open = open;
}

fn draw(
    mut commands: Commands,
    mut modes: Query<&mut InteractionMode, With<LocalPlayer>>,
    view: Res<View>,
    panels: Query<Entity, With<Panel>>,
    targets: Query<(), With<AiDevice>>,
    mut signature: Local<Option<(Entity, String, usize)>>,
) {
    let Some(mut mode) = modes.iter_mut().next() else {
        return;
    };
    if *mode == InteractionMode::AiConsole
        && view
            .0
            .as_ref()
            .is_none_or(|v| targets.get(v.target).is_err())
    {
        *mode = InteractionMode::Roaming;
    }
    let shown = if *mode == InteractionMode::AiConsole {
        view.0.as_ref()
    } else {
        None
    };
    let next = shown.map(|v| (v.target, v.text.clone(), v.actions.len()));
    if *signature == next && (next.is_none() || !panels.is_empty()) {
        return;
    }
    *signature = next;
    for panel in &panels {
        commands.entity(panel).despawn();
    }
    let Some(view) = shown else {
        return;
    };
    commands
        .spawn((
            Panel,
            crate::until_we_leave_the_lab(),
            GlobalZIndex(60),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.01, 0.01, 0.72)),
        ))
        .with_children(|root| {
            root.spawn((
                crate::tutorial::GuidePanelHost,
                Node {
                    width: percent(88),
                    max_width: px(820),
                    max_height: vh(90),
                    padding: UiRect::all(px(24)),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(16),
                    border: UiRect::all(px(2)),
                    ..default()
                },
                BackgroundColor(SCREEN),
                BorderColor::all(FRAME),
            ))
            .with_children(|panel| {
                panel.spawn((
                    Text::new(crate::ui::font_safe_text(&view.title)),
                    TextFont::from_font_size(22.0),
                    TextColor(PHOSPHOR),
                ));
                panel
                    .spawn((
                        Node {
                            max_height: vh(50),
                            overflow: Overflow::scroll_y(),
                            ..default()
                        },
                        ScrollPosition::default(),
                        crate::ui::ScrollPane,
                    ))
                    .with_children(|body| {
                        body.spawn((
                            Text::new(crate::ui::font_safe_text(&view.text)),
                            TextFont::from_font_size(18.0),
                            TextColor(PHOSPHOR.with_alpha(0.9)),
                        ));
                    });
                panel
                    .spawn(Node {
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(10),
                        row_gap: px(10),
                        ..default()
                    })
                    .with_children(|row| {
                        for (action, label) in view
                            .actions
                            .iter()
                            .map(|(a, l)| (Some(*a), l.as_str()))
                            .chain(std::iter::once((None, "Log off (Esc)")))
                        {
                            row.spawn((
                                Button,
                                ButtonAction(action),
                                Node {
                                    padding: UiRect::axes(px(16), px(12)),
                                    ..default()
                                },
                                BackgroundColor(crate::ui::BUTTON_IDLE),
                            ))
                            .with_children(|button| {
                                button.spawn((
                                    Text::new(crate::ui::font_safe_text(label)),
                                    TextFont::from_font_size(16.0),
                                    TextColor(Color::WHITE),
                                ));
                            });
                        }
                    });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_systems_have_disjoint_access() {
        let mut world = World::new();
        let mut schedule = bevy::ecs::schedule::Schedule::default();
        schedule.add_systems((opened, buttons, closed, draw).chain());
        schedule.initialize(&mut world).expect("schedule builds");
    }
}
