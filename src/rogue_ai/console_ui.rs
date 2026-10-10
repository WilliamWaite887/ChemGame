//! The JOYEUSE console panel, client-side. The authority decides every
//! word; this only draws the latest [`AiConsoleOpened`] and sends button
//! presses back. Modelled on the Security case conversation panel.

use bevy::prelude::*;

use super::{
    AiConsoleAction, AiConsoleChoice, AiConsoleClosed, AiConsoleOpened, AiConsoleUpdated, AiDevice,
};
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
struct ScreenText;
#[derive(Component)]
struct ButtonAction(Option<AiConsoleChoice>);
/// Console controls receive JOYEUSE's validated feedback instead of a generic click.
#[derive(Component)]
pub(crate) struct TerminalButton;
type PanelSignature = (Entity, String, Vec<(AiConsoleChoice, String)>);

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
            (closed, opened, updated, buttons, draw, closed_after_draw)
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
                        session: view.session,
                    });
                }
                _ => *mode = InteractionMode::Roaming,
            }
        }
    }
}

fn updated(
    mut messages: MessageReader<AiConsoleUpdated>,
    mut view: ResMut<View>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
) {
    for message in messages.read() {
        if modes.iter().any(|mode| *mode == InteractionMode::AiConsole) {
            if let Some(current) = view.0.as_mut() {
                if current.target == message.0.target && current.session == message.0.session {
                    *current = message.0.clone();
                }
            }
        }
    }
}

fn release_closed_view(view: &mut View, open: bool, requests: &mut MessageWriter<AiConsoleClosed>) {
    if !open {
        if let Some(view) = view.0.take() {
            requests.write(AiConsoleClosed {
                target: view.target,
                session: view.session,
            });
        }
    }
}

fn closed(
    mut view: ResMut<View>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut requests: MessageWriter<AiConsoleClosed>,
) {
    release_closed_view(
        &mut view,
        modes.iter().any(|mode| *mode == InteractionMode::AiConsole),
        &mut requests,
    );
}

// Run again after button logout or target removal in draw. Clearing View makes
// both paths idempotent, and also suppresses delayed refreshes immediately.
fn closed_after_draw(
    mut view: ResMut<View>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut requests: MessageWriter<AiConsoleClosed>,
) {
    release_closed_view(
        &mut view,
        modes.iter().any(|mode| *mode == InteractionMode::AiConsole),
        &mut requests,
    );
}

fn draw(
    mut commands: Commands,
    mut modes: Query<&mut InteractionMode, With<LocalPlayer>>,
    view: Res<View>,
    panels: Query<Entity, With<Panel>>,
    targets: Query<(), With<AiDevice>>,
    mut screen_text: Query<&mut Text, With<ScreenText>>,
    mut signature: Local<Option<PanelSignature>>,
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
    let next = shown.map(|v| (v.target, v.text.clone(), v.actions.clone()));
    if *signature == next && (next.is_none() || !panels.is_empty()) {
        return;
    }
    if let (Some(previous), Some(next), Some(view)) = (&*signature, &next, shown) {
        if previous.0 == next.0 && previous.2 == next.2 && !panels.is_empty() {
            if let Ok(mut text) = screen_text.single_mut() {
                text.0 = crate::ui::font_safe_text(&view.text);
                *signature = Some(next.clone());
                return;
            }
        }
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
                            ScreenText,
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
                                TerminalButton,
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
        schedule.add_systems((closed, opened, updated, buttons, draw, closed_after_draw).chain());
        schedule.initialize(&mut world).expect("schedule builds");
    }

    #[test]
    fn periodic_text_updates_preserve_buttons_and_keyboard_focus() {
        use bevy::input_focus::{FocusCause, InputFocus};
        let mut app = App::new();
        app.init_resource::<View>()
            .init_resource::<InputFocus>()
            .add_systems(Update, draw);
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::AiConsole));
        let target = app
            .world_mut()
            .spawn(AiDevice::idle(
                super::super::CORE,
                super::super::DeviceRole::Core,
            ))
            .id();
        app.world_mut().resource_mut::<View>().0 = Some(AiConsoleOpened {
            target,
            session: 1,
            title: "JOYEUSE".into(),
            text: "Stage progress: 10%".into(),
            actions: vec![(AiConsoleChoice::HoldPurge, "Run purge stage".into())],
        });
        app.update();
        let buttons: Vec<_> = app
            .world_mut()
            .query_filtered::<Entity, With<Button>>()
            .iter(app.world())
            .collect();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(buttons[0], FocusCause::Navigated);
        app.world_mut()
            .resource_mut::<View>()
            .0
            .as_mut()
            .unwrap()
            .text = "Stage progress: 20%".into();
        app.update();
        let after: Vec<_> = app
            .world_mut()
            .query_filtered::<Entity, With<Button>>()
            .iter(app.world())
            .collect();
        assert_eq!(after, buttons);
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(buttons[0]));
        assert_eq!(
            app.world_mut()
                .query_filtered::<&Text, With<ScreenText>>()
                .single(app.world())
                .unwrap()
                .0,
            "Stage progress: 20%"
        );
        app.world_mut()
            .resource_mut::<View>()
            .0
            .as_mut()
            .unwrap()
            .actions = vec![(AiConsoleChoice::Wipe, "WIPE".into())];
        app.update();
        assert!(buttons
            .into_iter()
            .all(|entity| app.world().get_entity(entity).is_err()));
    }

    #[test]
    fn late_refreshes_cannot_reopen_a_closed_panel_or_overwrite_a_new_session() {
        let mut app = App::new();
        app.init_resource::<View>()
            .add_message::<AiConsoleOpened>()
            .add_message::<AiConsoleUpdated>()
            .add_message::<AiConsoleClosed>()
            .add_systems(Update, (closed, opened, updated, closed_after_draw).chain());
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let target = app.world_mut().spawn_empty().id();
        let screen = |session, text: &str| AiConsoleOpened {
            target,
            session,
            title: "JOYEUSE".into(),
            text: text.into(),
            actions: vec![],
        };
        app.world_mut().write_message(screen(1, "Opened"));
        app.update();
        assert_eq!(
            app.world().get::<InteractionMode>(player),
            Some(&InteractionMode::AiConsole)
        );
        app.world_mut()
            .entity_mut(player)
            .insert(InteractionMode::Roaming);
        app.world_mut()
            .write_message(AiConsoleUpdated(screen(1, "Late stage update")));
        app.update();
        assert!(app.world().resource::<View>().0.is_none());
        assert_eq!(
            app.world().get::<InteractionMode>(player),
            Some(&InteractionMode::Roaming)
        );
        let closed = app
            .world_mut()
            .resource_mut::<Messages<AiConsoleClosed>>()
            .drain()
            .last()
            .unwrap();
        assert_eq!(closed.session, 1);
        app.world_mut().write_message(screen(2, "New session"));
        app.world_mut()
            .write_message(AiConsoleUpdated(screen(1, "Old update")));
        app.update();
        assert_eq!(
            app.world().resource::<View>().0.as_ref().unwrap().text,
            "New session"
        );
        app.world_mut()
            .write_message(AiConsoleUpdated(screen(2, "Current stage")));
        app.update();
        assert_eq!(
            app.world().resource::<View>().0.as_ref().unwrap().text,
            "Current stage"
        );
    }
}
