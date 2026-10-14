//! The main menu: how to play, then which save.
//!
//! Three screens, because the two questions are independent. Host and Solo both
//! own a lab, so both ask which save to open it from — one save can be played
//! alone on Monday and hosted on Tuesday, which is why the save screen does not
//! know or care which of the two sent it there. Join asks neither: the host's
//! notebook and career arrive over the wire, so a guest picking a save would be
//! choosing something that is about to be overwritten.
//!
//! The menu is what decides [`LaunchMode`], which until now came from the
//! command line. Those flags still work and still skip the menu — they are how
//! the game gets launched twice from one terminal while testing co-op.

use bevy::ecs::system::SystemParam;
use bevy::input_focus::directional_navigation::DirectionalNavigationPlugin;
use bevy::input_focus::{FocusCause, InputFocus, InputFocusVisible};
use bevy::math::CompassOctant;
use bevy::prelude::*;
use bevy::ui::auto_directional_navigation::{AutoDirectionalNavigation, AutoDirectionalNavigator};

use crate::arc::{AntagId, CampaignChoice};
use crate::net::lobby::LobbyCommand;
use crate::net::{self, ConnectFailed, LaunchMode};
use crate::saves::{self, SaveSlot};
use crate::settings::{self, Rebinding, Settings};
use crate::ui::{
    button, button_feedback, heading, label, row, BUTTON_IDLE, ERROR_TEXT, PANEL_BG, SECTION_BG,
    TEXT, TEXT_DIM,
};
use crate::AppState;

mod backdrop;
mod character;

/// Which menu screen is up.
///
/// A state rather than a resource so each screen gets `OnEnter`/`OnExit`, which
/// is what keeps building and tearing down the UI from being one system that
/// has to remember what it drew last.
#[derive(States, Debug, Clone, Copy, Default, Eq, PartialEq, Hash)]
pub enum MenuScreen {
    /// Not in the menu — either still loading, or playing.
    #[default]
    Hidden,
    /// Host, Join or Solo.
    Mode,
    /// Steam hosting and the two ways a guest can join.
    Multiplayer,
    /// New save, or one of the existing ones.
    Save,
    /// Name a new career before its save slot is chosen.
    NameCareer,
    /// Build the look this player wears in this save: after naming a new one,
    /// on loading one without a look for them, or a guest joining such a lab.
    CharacterCreator,
    Training,
    TrainingLessons,
    /// Debug-only deterministic campaign selection for a fresh chemist save.
    /// Shipping builds do not compile this screen or any route to it.
    #[cfg(debug_assertions)]
    AntagonistTest,
    /// Invite-only or open, asked once before the lobby is created.
    LobbyVisibility,
    /// The pre-game lobby: four seats, ready flags, Invite and Launch.
    Lobby,
    /// Waiting on `AppState::Connecting` to resolve — see its doc comment.
    Connecting,
    /// Sensitivity, FOV, volume, display, and a link to `Controls`. Reached
    /// from `Mode` so a player can tune these before ever opening a save —
    /// previously the pause menu was the only way in. Mirrors
    /// `settings::PauseScreen::Settings`; the two screens share their content
    /// via `settings::settings_body` and only differ in how they're framed
    /// and left.
    Settings,
    /// Key bindings, reached from `Settings` rather than a sibling of it off
    /// `Mode` directly — `Mode`'s job is the one primary decision, and the
    /// pause root already has room to spare that this screen does not.
    Controls,
    /// Verified third-party asset and dependency attribution.
    Credits,
}

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(DirectionalNavigationPlugin)
            .init_state::<MenuScreen>()
            .init_resource::<PendingMode>()
            .init_resource::<ConnectError>()
            .init_resource::<PendingDelete>()
            .init_resource::<PendingRename>()
            .init_resource::<PendingNewCareer>()
            .init_resource::<FeedbackPrompt>()
            .init_resource::<MenuReturn>()
            .init_resource::<MenuSyntheticPress>()
            .init_resource::<MenuStickRepeat>()
            .init_resource::<NavigationState>()
            // Written by this module's click handler, drained by
            // `net::steam::apply_lobby_intent` — the split that keeps Steam
            // out of `handle_menu_clicks`. Initialised here rather than in
            // `SteamPlugin` because the menu writes it whether or not Steam
            // ever came up, and a missing resource would panic the handler.
            .init_resource::<crate::net::lobby::LobbyIntent>()
            // Starts hidden: the game opens under a mouse cursor, and
            // `track_focus_visibility` turns it on the moment anyone navigates.
            .insert_resource(InputFocusVisible(false))
            .add_systems(Startup, backdrop::load_assets)
            .add_systems(
                OnEnter(AppState::MainMenu),
                (backdrop::ensure_environment, open_menu).chain(),
            )
            .add_systems(
                OnEnter(AppState::Lobby),
                (backdrop::ensure_environment, open_lobby).chain(),
            )
            .add_systems(
                OnEnter(AppState::Connecting),
                (backdrop::ensure_environment, open_connecting).chain(),
            )
            // The legal gates come before the menu and draw with its shell, so
            // they need the backdrop's UI camera up before they spawn anything.
            // `ensure_environment` is idempotent, so the menu's own call a
            // moment later is a no-op.
            .add_systems(OnEnter(AppState::Agreement), backdrop::ensure_environment)
            .add_systems(OnEnter(AppState::PreRelease), backdrop::ensure_environment)
            .add_systems(
                OnEnter(AppState::Playing),
                (hide_menu, clear_screen, backdrop::clear_environment).chain(),
            )
            .add_systems(OnEnter(MenuScreen::Mode), show_mode_screen)
            .add_systems(OnEnter(MenuScreen::Multiplayer), show_multiplayer_screen)
            .add_systems(OnEnter(MenuScreen::Save), show_save_screen)
            .add_systems(OnEnter(MenuScreen::NameCareer), show_name_career_screen)
            .add_systems(
                OnEnter(MenuScreen::CharacterCreator),
                (
                    crate::player::load_chemist_assets
                        .run_if(not(resource_exists::<crate::player::ChemistAssets>)),
                    character::show_creator_screen,
                ),
            )
            .add_systems(
                OnExit(MenuScreen::CharacterCreator),
                (clear_screen, character::clear_preview, backdrop::frame_bay),
            )
            .add_systems(
                Update,
                (
                    character::handle_creator_clicks,
                    character::refresh_creator_screen,
                    character::update_preview,
                    character::animate_preview,
                    backdrop::frame_creator,
                )
                    .chain()
                    .run_if(in_state(MenuScreen::CharacterCreator)),
            )
            .add_systems(
                OnEnter(MenuScreen::LobbyVisibility),
                show_lobby_visibility_screen,
            )
            .add_systems(OnEnter(MenuScreen::Lobby), show_lobby_screen)
            .add_systems(OnEnter(MenuScreen::Connecting), show_connecting_screen)
            .add_systems(OnEnter(MenuScreen::Settings), show_settings_screen)
            .add_systems(OnEnter(MenuScreen::Controls), show_controls_screen)
            .add_systems(OnEnter(MenuScreen::Credits), show_credits_screen)
            .add_systems(
                OnExit(MenuScreen::Mode),
                (clear_screen, reset_feedback_prompt),
            )
            .add_systems(OnExit(MenuScreen::Multiplayer), clear_screen)
            // A stale confirmation must not reappear if the player leaves the
            // save list and comes back — cleared here rather than trusted to
            // reset itself, the same defensive footing `open_connecting`
            // already gives `ConnectError`.
            .add_systems(
                OnExit(MenuScreen::Save),
                (clear_screen, reset_pending_delete, reset_pending_rename),
            )
            .add_systems(
                OnExit(MenuScreen::NameCareer),
                (clear_screen, reset_pending_new_career),
            )
            .add_systems(OnExit(MenuScreen::LobbyVisibility), clear_screen)
            .add_systems(OnExit(MenuScreen::Lobby), clear_screen)
            .add_systems(OnExit(MenuScreen::Connecting), clear_screen)
            .add_systems(OnExit(MenuScreen::Settings), clear_screen)
            .add_systems(OnExit(MenuScreen::Controls), clear_screen)
            .add_systems(OnExit(MenuScreen::Credits), clear_screen)
            .add_systems(
                PreUpdate,
                (
                    prepare_menu_navigation,
                    navigate_menu,
                    // Between navigation and the things that draw focus, so
                    // both see this frame's answer rather than last frame's.
                    track_focus_visibility,
                    scroll_focus_into_view,
                    show_menu_focus,
                )
                    .chain()
                    .after(crate::local_input::InputSet::Overlays),
            )
            .add_systems(
                Update,
                (
                    edit_save_name.run_if(in_state(MenuScreen::Save)),
                    edit_new_career_name.run_if(in_state(MenuScreen::NameCareer)),
                    handle_menu_clicks,
                    refresh_save_screen.run_if(in_state(MenuScreen::Save)),
                    refresh_name_career_screen.run_if(in_state(MenuScreen::NameCareer)),
                    refresh_mode_screen.run_if(in_state(MenuScreen::Mode)),
                    refresh_multiplayer_screen.run_if(in_state(MenuScreen::Multiplayer)),
                    refresh_lobby_screen.run_if(in_state(MenuScreen::Lobby)),
                    handle_connect_failure.run_if(in_state(AppState::Connecting)),
                    button_feedback,
                    backdrop::animate_environment,
                )
                    .chain()
                    // Widened past MainMenu/Connecting to cover the legal
                    // gates, which draw with this module's buttons and shell:
                    // without `button_feedback` they would have no hover or
                    // press response at all. The screen-specific systems above
                    // are gated on their own `MenuScreen`, which is `Hidden`
                    // throughout the gates, so they stay inert there.
                    .run_if(crate::legal::in_menu_like_state),
            );
        #[cfg(debug_assertions)]
        app.add_systems(
            OnEnter(MenuScreen::AntagonistTest),
            show_antagonist_test_screen,
        )
        .add_systems(OnExit(MenuScreen::AntagonistTest), clear_screen);
    }
}

/// Root of whichever screen is up. Despawned wholesale on the way out.
#[derive(Component)]
struct MenuRoot;

/// Host or Solo, remembered while the player picks a save.
#[derive(Resource, Default, Clone, Copy)]
struct PendingMode(LaunchMode);

/// Why the last join attempt failed, if it did.
///
/// Shown on the direct-join screen after `handle_connect_failure` bounces back
/// from `AppState::Connecting` — the one place in the menu that has to say
/// something went wrong out loud, since silence is exactly the failure mode
/// this whole feature exists to fix.
#[derive(Resource, Default)]
struct ConnectError(Option<String>);

/// Screen restored after temporarily leaving `MainMenu` to connect.
#[derive(Resource, Default)]
struct MenuReturn(Option<MenuScreen>);

/// A controller/keyboard activation is translated to the same `Interaction`
/// transition a mouse click produces, so every existing button handler stays
/// the single source of truth.
#[derive(Resource, Default)]
struct MenuSyntheticPress(Option<Entity>);

#[derive(Component)]
pub(crate) struct NavigationScope(pub i32);

/// Shoulder navigation cycles the tabs in the focused group, then the primary
/// group when focus is in that panel's content. Ordering follows visible UI order.
#[derive(Component)]
pub(crate) struct NavigationTab(pub u8, pub usize);

/// Informational badges can receive focus to explain their icon, without an
/// activation handler or pretending that they perform a gameplay action.
#[derive(Component)]
pub(crate) struct NavigableTooltip;

#[derive(Resource, Default)]
struct NavigationState {
    eligible: std::collections::HashSet<Entity>,
    order: Vec<Entity>,
    key: String,
    remembered: std::collections::HashMap<String, usize>,
}

/// Mouse and controller activations are both edges on a specific control.
#[derive(SystemParam)]
pub(crate) struct ControlActivation<'w> {
    mouse: Option<Res<'w, ButtonInput<MouseButton>>>,
    synthetic: Option<Res<'w, MenuSyntheticPress>>,
}
impl ControlActivation<'_> {
    pub fn accepts(&self, entity: Entity) -> bool {
        self.mouse
            .as_ref()
            .is_none_or(|mouse| mouse.just_pressed(MouseButton::Left))
            || self
                .synthetic
                .as_ref()
                .is_some_and(|press| press.0 == Some(entity))
    }
}

type NavigationAncestors<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ChildOf>,
        Option<&'static GlobalZIndex>,
        Option<&'static NavigationScope>,
        Option<&'static Node>,
        Option<&'static Visibility>,
        Option<&'static InheritedVisibility>,
    ),
>;
fn navigation_scope(mut entity: Entity, ancestors: &NavigationAncestors) -> Option<(i32, Entity)> {
    let mut scope = (0, entity);
    for _ in 0..128 {
        let Ok((parent, z, explicit, node, visibility, inherited)) = ancestors.get(entity) else {
            return None;
        };
        if node.is_some_and(|n| n.display == Display::None)
            || visibility == Some(&Visibility::Hidden)
            || inherited.is_some_and(|v| !v.get())
        {
            return None;
        }
        let priority = explicit.map(|v| v.0).or_else(|| z.map(|v| v.0));
        if let Some(priority) = priority {
            if priority >= scope.0 {
                scope = (priority, entity);
            }
        }
        let Some(parent) = parent else {
            if scope.0 == 0 {
                scope.1 = entity;
            }
            return Some(scope);
        };
        entity = parent.parent();
    }
    None
}

/// Repeat state for an analogue stick held past the navigation threshold.
#[derive(Resource, Default)]
struct MenuStickRepeat {
    direction: IVec2,
    held_for: f32,
    since_repeat: f32,
}

/// The save awaiting a delete confirmation on the Save screen, if any.
///
/// Its row is swapped for an inline "delete forever / cancel" card instead of
/// its usual load button — a destructive action must never share a hitbox
/// with the everyday one. Plain resource rather than a screen: `MenuScreen`
/// stays `Save` throughout, only this one row's rendering changes.
#[derive(Resource, Default)]
struct PendingDelete(Option<String>);

#[derive(Resource, Default)]
pub(crate) struct PendingRename {
    pub(crate) source: Option<String>,
    pub(crate) draft: String,
    error: Option<String>,
}

#[derive(Resource, Default)]
pub(crate) struct PendingNewCareer {
    pub(crate) back: Option<MenuScreen>,
    pub(crate) draft: String,
    campaign: Option<CampaignChoice>,
    error: Option<String>,
    submit: bool,
    cancel: bool,
}

fn reset_pending_new_career(mut pending: ResMut<PendingNewCareer>) {
    *pending = PendingNewCareer::default();
}

fn reset_pending_rename(mut pending: ResMut<PendingRename>) {
    *pending = PendingRename::default();
}

fn reset_pending_delete(mut pending: ResMut<PendingDelete>) {
    pending.0 = None;
}

/// Whether the landing page is currently warning that feedback leaves the
/// game. Plain resource rather than a screen, for [`PendingDelete`]'s reason:
/// `MenuScreen` stays `Mode` throughout.
#[derive(Resource, Default)]
struct FeedbackPrompt(bool);

fn reset_feedback_prompt(mut prompt: ResMut<FeedbackPrompt>) {
    prompt.0 = false;
}

/// Makes every live menu button discoverable by Bevy's spatial navigator and
/// establishes a deterministic first focus after a screen rebuild.
fn prepare_menu_navigation(
    mut commands: Commands,
    buttons: Query<
        (
            Entity,
            Option<&crate::ui::ButtonTone>,
            Has<AutoDirectionalNavigation>,
            Has<Outline>,
        ),
        Or<(With<Button>, With<NavigableTooltip>)>,
    >,
    ancestors: NavigationAncestors,
    mode: Query<&crate::interaction::InteractionMode, With<crate::player::LocalPlayer>>,
    screen: Res<State<MenuScreen>>,
    pause_screen: Res<settings::PauseScreen>,
    paused: Res<settings::Paused>,
    mut navigation: ResMut<NavigationState>,
    mut focus: ResMut<InputFocus>,
    children: Query<&Children>,
) {
    if let Some(index) = focus
        .get()
        .and_then(|f| navigation.order.iter().position(|e| *e == f))
    {
        let key = navigation.key.clone();
        navigation.remembered.insert(key, index);
    }
    let candidates: Vec<_> = buttons
        .iter()
        .filter(|(_, tone, _, _)| tone != &Some(&crate::ui::ButtonTone::Disabled))
        .filter_map(|(entity, _, _, _)| {
            navigation_scope(entity, &ancestors).map(|scope| (entity, scope))
        })
        .collect();
    let active = candidates
        .iter()
        .map(|(_, scope)| *scope)
        .max_by_key(|(priority, root)| (*priority, root.to_bits()));
    navigation.eligible = candidates
        .iter()
        .filter(|(_, scope)| Some(*scope) == active)
        .map(|(entity, _)| *entity)
        .collect();
    for (entity, _, navigable, outline) in &buttons {
        if navigation.eligible.contains(&entity) {
            if !navigable {
                commands
                    .entity(entity)
                    .insert(AutoDirectionalNavigation::default());
            }
            if !outline {
                commands
                    .entity(entity)
                    .insert(Outline::new(px(2), px(2), Color::NONE));
            }
        } else if navigable {
            commands
                .entity(entity)
                .remove::<AutoDirectionalNavigation>();
            commands
                .entity(entity)
                .insert(Outline::new(px(2), px(2), Color::NONE));
        }
    }
    let mut eligible: Vec<_> = navigation.eligible.iter().copied().collect();
    // Entity indices are recycled after a dynamic rebuild, so sorting them can
    // put the last button first. Follow authored sibling order through the tree.
    eligible.sort_by_key(|entity| {
        let mut current = *entity;
        let mut path = Vec::new();
        for _ in 0..128 {
            let Ok((Some(parent), ..)) = ancestors.get(current) else {
                break;
            };
            path.push(
                children
                    .get(parent.parent())
                    .ok()
                    .and_then(|siblings| siblings.iter().position(|e| e == current))
                    .unwrap_or(0),
            );
            current = parent.parent();
        }
        path.reverse();
        path
    });
    navigation.key = format!(
        "{:?}:{:?}:{:?}:{:?}:{:?}",
        screen.get(),
        paused.0,
        *pause_screen,
        mode.iter().next(),
        active.map(|s| s.0)
    );
    navigation.order = eligible;
    if focus
        .get()
        .is_some_and(|entity| navigation.eligible.contains(&entity))
    {
        return;
    }
    let index = navigation
        .remembered
        .get(&navigation.key)
        .copied()
        .unwrap_or(0)
        .min(navigation.order.len().saturating_sub(1));
    if let Some(restored) = navigation.order.get(index).copied() {
        focus.set(restored, FocusCause::Navigated);
    } else {
        focus.clear();
    }
}

fn stick_direction(stick: Vec2) -> IVec2 {
    if stick.length_squared() < 0.36 {
        IVec2::ZERO
    } else if stick.x.abs() > stick.y.abs() {
        IVec2::new(stick.x.signum() as i32, 0)
    } else {
        IVec2::new(0, stick.y.signum() as i32)
    }
}

#[derive(SystemParam)]
struct MenuControls<'w, 's> {
    time: Res<'w, Time<Real>>,
    actions: Option<ResMut<'w, crate::local_input::LocalInputFrame>>,
    app_state: Res<'w, State<AppState>>,
    pointer: Res<'w, bevy::input::mouse::AccumulatedMouseMotion>,
    mouse: Res<'w, ButtonInput<MouseButton>>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    gamepads: Query<'w, 's, &'static Gamepad>,
    rebinding: Res<'w, Rebinding>,
    rename: Res<'w, PendingRename>,
    new_career: Res<'w, PendingNewCareer>,
}

type MenuButtons<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Interaction,
        Option<&'static MenuAction>,
        Option<&'static crate::tutorial::ui::Action>,
        Has<settings::NavigableSlider>,
    ),
    With<Button>,
>;

/// Keyboard, D-pad, and left-stick navigation for every main-menu screen.
/// Left/right adjusts a focused slider; all other controls use the same
/// automatic spatial relationships as their on-screen layout.
fn navigate_menu(
    mut input: MenuControls,
    navigation: Res<NavigationState>,
    ancestors: NavigationAncestors,
    mut repeat: ResMut<MenuStickRepeat>,
    mut synthetic: ResMut<MenuSyntheticPress>,
    mut navigator: AutoDirectionalNavigator,
    mut buttons: MenuButtons,
    mut scroll_panes: Query<
        (Entity, &mut ScrollPosition, &ComputedNode),
        With<crate::ui::ScrollPane>,
    >,
    mut slider_adjustments: MessageWriter<settings::AdjustFocusedSlider>,
    tabs: Query<(Entity, &NavigationTab, Has<crate::ui::Selected>)>,
) {
    // Release last frame's synthetic press before looking for a new one.
    if let Some(entity) = synthetic.0.take() {
        if let Ok((_, mut interaction, _, _, _)) = buttons.get_mut(entity) {
            *interaction = Interaction::None;
        }
    }
    if input.rename.source.is_some() || input.new_career.back.is_some() {
        return;
    }
    if input.actions.as_ref().is_some_and(|frame| {
        frame.fully_consumed()
            || matches!(
                frame.context,
                crate::local_input::Context::Blocked
                    | crate::local_input::Context::Roaming
                    | crate::local_input::Context::Wheel
                    | crate::local_input::Context::Rebinding
            )
    }) {
        return;
    }

    // While a key binding is armed, its capture system owns the keyboard.
    // Controller input remains available so the user cannot strand focus.
    let keyboard_enabled = !input.rebinding.is_armed();
    let mut direction = IVec2::ZERO;
    if keyboard_enabled {
        direction.x = i32::from(input.keys.just_pressed(KeyCode::ArrowRight))
            - i32::from(input.keys.just_pressed(KeyCode::ArrowLeft));
        direction.y = i32::from(input.keys.just_pressed(KeyCode::ArrowUp))
            - i32::from(input.keys.just_pressed(KeyCode::ArrowDown));
    }

    let mut select = keyboard_enabled
        && (input.keys.just_pressed(KeyCode::Enter) || input.keys.just_pressed(KeyCode::Space));
    let mut back = keyboard_enabled && input.keys.just_pressed(KeyCode::Escape);
    let mut scroll_delta = if keyboard_enabled {
        520.0
            * (i32::from(input.keys.just_pressed(KeyCode::PageDown))
                - i32::from(input.keys.just_pressed(KeyCode::PageUp))) as f32
    } else {
        0.0
    };
    let scroll_to_start = keyboard_enabled && input.keys.just_pressed(KeyCode::Home);
    let scroll_to_end = keyboard_enabled && input.keys.just_pressed(KeyCode::End);
    let mut analogue = IVec2::ZERO;
    for gamepad in input.gamepads.iter().filter(|_| input.actions.is_none()) {
        direction.x += i32::from(gamepad.just_pressed(GamepadButton::DPadRight))
            - i32::from(gamepad.just_pressed(GamepadButton::DPadLeft));
        direction.y += i32::from(gamepad.just_pressed(GamepadButton::DPadUp))
            - i32::from(gamepad.just_pressed(GamepadButton::DPadDown));
        select |= gamepad.just_pressed(GamepadButton::South);
        back |= gamepad.just_pressed(GamepadButton::East);
        scroll_delta += 520.0
            * (i32::from(gamepad.just_pressed(GamepadButton::RightTrigger))
                - i32::from(gamepad.just_pressed(GamepadButton::LeftTrigger))) as f32;
        scroll_delta -= gamepad.right_stick().y * 620.0 * input.time.delta_secs();
        if analogue == IVec2::ZERO {
            analogue = stick_direction(gamepad.left_stick());
        }
    }
    let mut tab_target = None;
    if let Some(frame) = input.actions.as_deref_mut() {
        use crate::local_input::{Action, Context};
        direction = IVec2::new(
            i32::from(frame.take(Action::Right)) - i32::from(frame.take(Action::Left)),
            i32::from(frame.take(Action::Up)) - i32::from(frame.take(Action::Down)),
        );
        select = frame.take(Action::Confirm);
        let tab_step =
            i32::from(frame.take(Action::NextTab)) - i32::from(frame.take(Action::PreviousTab));
        if tab_step != 0 {
            let group = navigator
                .input_focus()
                .and_then(|e| tabs.get(e).ok())
                .map(|(_, tab, _)| tab.0)
                .or_else(|| {
                    tabs.iter()
                        .filter(|(e, _, _)| navigation.eligible.contains(e))
                        .map(|(_, tab, _)| tab.0)
                        .min()
                });
            let mut choices: Vec<_> = tabs
                .iter()
                .filter(|(e, tab, _)| navigation.eligible.contains(e) && Some(tab.0) == group)
                .collect();
            choices.sort_by_key(|(_, tab, _)| tab.1);
            if !choices.is_empty() {
                let current = choices
                    .iter()
                    .position(|(_, _, selected)| *selected)
                    .unwrap_or(0);
                tab_target = Some(
                    choices[(current as i32 + tab_step).rem_euclid(choices.len() as i32) as usize]
                        .0,
                );
            }
        }
        // Playing panels route Back through interaction::panel_input.
        back = frame.context == Context::Menu
            && *input.app_state.get() != AppState::Playing
            && frame.take(Action::Back);
        scroll_delta += frame.scroll.y * 620.0 * input.time.delta_secs();
        analogue = stick_direction(Vec2::new(frame.navigation.x, -frame.navigation.y));
        if analogue == IVec2::ZERO {
            analogue = IVec2::new(
                i32::from(frame.held(Action::Right)) - i32::from(frame.held(Action::Left)),
                i32::from(frame.held(Action::Up)) - i32::from(frame.held(Action::Down)),
            );
        }
    }

    if scroll_delta != 0.0 || scroll_to_start || scroll_to_end {
        let focused_scope = navigator
            .input_focus()
            .and_then(|e| navigation_scope(e, &ancestors));
        let mut cursor = navigator.input_focus();
        let mut selected_pane = None;
        for _ in 0..128 {
            let Some(entity) = cursor else {
                break;
            };
            if scroll_panes.contains(entity) {
                selected_pane = Some(entity);
                break;
            }
            cursor = ancestors
                .get(entity)
                .ok()
                .and_then(|(parent, ..)| parent.map(ChildOf::parent));
        }
        if selected_pane.is_none() {
            selected_pane = scroll_panes
                .iter()
                .filter(|(e, _, node)| {
                    navigation_scope(*e, &ancestors) == focused_scope
                        && node.content_size().y > node.size().y
                })
                .min_by(|a, b| {
                    (a.2.size().x * a.2.size().y).total_cmp(&(b.2.size().x * b.2.size().y))
                })
                .map(|(e, ..)| e);
        }
        for (entity, mut position, computed) in &mut scroll_panes {
            if Some(entity) != selected_pane {
                continue;
            }
            let limit = (computed.content_size().y - computed.size().y).max(0.0)
                * computed.inverse_scale_factor();
            position.y = if scroll_to_start {
                0.0
            } else if scroll_to_end {
                limit
            } else {
                (position.y + scroll_delta).clamp(0.0, limit)
            };
        }
    }

    if analogue == IVec2::ZERO {
        repeat.direction = IVec2::ZERO;
        repeat.held_for = 0.0;
        repeat.since_repeat = 0.0;
    } else if analogue != repeat.direction {
        repeat.direction = analogue;
        repeat.held_for = 0.0;
        repeat.since_repeat = 0.0;
        if direction == IVec2::ZERO {
            direction = analogue;
        }
    } else {
        let delta = input.time.delta_secs();
        repeat.held_for += delta;
        repeat.since_repeat += delta;
        if repeat.held_for >= 0.38 && repeat.since_repeat >= 0.12 {
            repeat.since_repeat = 0.0;
            if direction == IVec2::ZERO {
                direction = analogue;
            }
        }
    }

    direction.x = direction.x.signum();
    direction.y = direction.y.signum();

    if let Some(focused) = navigator.input_focus() {
        let focused_slider = direction.y == 0
            && direction.x != 0
            && buttons
                .get(focused)
                .is_ok_and(|(_, _, _, _, slider)| slider);
        if focused_slider {
            slider_adjustments.write(settings::AdjustFocusedSlider {
                entity: focused,
                direction: direction.x as f32,
            });
            direction = IVec2::ZERO;
        }
    }

    let compass = match (direction.x, direction.y) {
        (0, 1) => Some(CompassOctant::North),
        (0, -1) => Some(CompassOctant::South),
        (1, 0) => Some(CompassOctant::East),
        (-1, 0) => Some(CompassOctant::West),
        (1, 1) => Some(CompassOctant::NorthEast),
        (-1, 1) => Some(CompassOctant::NorthWest),
        (1, -1) => Some(CompassOctant::SouthEast),
        (-1, -1) => Some(CompassOctant::SouthWest),
        _ => None,
    };
    if let Some(compass) = compass {
        let _ = navigator.navigate(compass);
    }

    // Hovered mouse controls take focus without hiding the controller ring.
    for (entity, interaction, _, _, _) in &mut buttons {
        if (input.pointer.delta != Vec2::ZERO || input.mouse.just_pressed(MouseButton::Left))
            && navigation.eligible.contains(&entity)
            && *interaction == Interaction::Hovered
            && navigator.input_focus() != Some(entity)
        {
            navigator
                .manual_directional_navigation
                .focus
                .set(entity, FocusCause::Pressed);
        }
    }

    let target = if tab_target.is_some() {
        tab_target
    } else if back {
        buttons
            .iter()
            .find_map(|(entity, _, menu_action, training_action, _)| {
                if !navigation.eligible.contains(&entity) {
                    return None;
                }
                let menu_back = menu_action.is_some_and(|action| {
                    matches!(
                        action,
                        MenuAction::Back
                            | MenuAction::Cancel
                            | MenuAction::DismissConnectError
                            | MenuAction::LeaveLobby
                            | MenuAction::CancelFeedback
                    )
                });
                let training_back = training_action
                    .is_some_and(|action| matches!(action, crate::tutorial::ui::Action::Back));
                (menu_back || training_back).then_some(entity)
            })
    } else if select {
        navigator.input_focus()
    } else {
        None
    };
    if let Some(entity) = target.filter(|entity| navigation.eligible.contains(entity)) {
        navigator
            .manual_directional_navigation
            .focus
            .set(entity, FocusCause::Navigated);
        if let Ok((_, mut interaction, _, _, _)) = buttons.get_mut(entity) {
            *interaction = Interaction::Pressed;
            synthetic.0 = Some(entity);
        }
    }
}

/// Whether the focus ring — and the tooltip that follows it — should be shown.
///
/// `InputFocus` is always *set*: `prepare_menu_navigation` restores it to the
/// first eligible button whenever a panel opens, so a controller always has
/// somewhere to start. That is right for the focus, and wrong as a cue to the
/// player, because on mouse and keyboard nothing has been selected at all.
///
/// Left visible, it pinned a cyan ring and a tooltip to whichever button
/// happened to be first in a freshly-opened panel, and neither went away when
/// the pointer moved elsewhere.
///
/// So: moving the mouse hides it, pressing a navigation key or a pad button
/// shows it. The player's last input decides, which is the same rule every
/// desktop toolkit uses for focus rings.
fn track_focus_visibility(
    pointer: Res<bevy::input::mouse::AccumulatedMouseMotion>,
    keys: Res<ButtonInput<KeyCode>>,
    gamepads: Query<&Gamepad>,
    mut visible: ResMut<InputFocusVisible>,
) {
    const NAVIGATION_KEYS: [KeyCode; 8] = [
        KeyCode::ArrowUp,
        KeyCode::ArrowDown,
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::Tab,
        KeyCode::Enter,
        KeyCode::Space,
        KeyCode::Escape,
    ];
    let navigated = keys.any_just_pressed(NAVIGATION_KEYS)
        || gamepads
            .iter()
            .any(|pad| pad.get_pressed().next().is_some() || pad.left_stick().length() > 0.5);
    // Mouse motion loses to a navigation press on the same frame: a stick
    // nudge that also jostles the desk should not hide the ring it just moved.
    let wanted = if navigated {
        true
    } else if pointer.delta != Vec2::ZERO {
        false
    } else {
        visible.0
    };
    if visible.0 != wanted {
        visible.0 = wanted;
    }
}

/// Draws a slim cyan ring around the focused control without replacing each
/// button's semantic hover/selected border colour.
fn show_menu_focus(
    focus: Res<InputFocus>,
    visible: Res<InputFocusVisible>,
    mut buttons: Query<(Entity, &mut Outline), With<AutoDirectionalNavigation>>,
) {
    for (entity, mut outline) in &mut buttons {
        outline.color = if visible.0 && focus.get() == Some(entity) {
            Color::srgba(0.30, 0.82, 1.0, 0.90)
        } else {
            Color::NONE
        };
    }
}

fn scroll_focus_into_view(
    focus: Res<InputFocus>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    parents: Query<&ChildOf>,
    mut panes: Query<
        (&ComputedNode, &UiGlobalTransform, &mut ScrollPosition),
        With<crate::ui::ScrollPane>,
    >,
) {
    if !focus.is_changed() {
        return;
    }
    let Some(mut current) = focus.get() else {
        return;
    };
    let Ok((focused, transform)) = nodes.get(current) else {
        return;
    };
    let center = transform.translation.y;
    let half = focused.size().y * 0.5;
    for _ in 0..128 {
        let Ok(parent) = parents.get(current) else {
            break;
        };
        current = parent.parent();
        if let Ok((pane, position, mut scroll)) = panes.get_mut(current) {
            let top = position.translation.y - pane.size().y * 0.5;
            let bottom = position.translation.y + pane.size().y * 0.5;
            let delta = if center - half < top {
                center - half - top
            } else if center + half > bottom {
                center + half - bottom
            } else {
                0.0
            };
            let scale = pane.inverse_scale_factor();
            let limit = (pane.content_size().y - pane.size().y).max(0.0) * scale;
            if delta != 0.0 {
                scroll.y = (scroll.y + delta * scale).clamp(0.0, limit);
            }
            break;
        }
    }
}

/// What a menu button does.
#[derive(Component, Clone)]
pub(crate) enum MenuAction {
    ChooseHost,
    ChooseSolo,
    OpenMultiplayer,
    NewSave,
    ConfirmNewCareer,
    /// Opens deterministic antagonist selection for a fresh chemist save.
    /// Kept out of shipping builds along with its screen and click handler.
    #[cfg(debug_assertions)]
    NewAntagonistTestSave,
    /// Starts a fresh chemist save against this known antagonist.
    #[cfg(debug_assertions)]
    NewTestChemistRun(AntagId),
    /// Starts a fresh chemist save against two antagonists at once: the
    /// first, then the second beside it.
    #[cfg(debug_assertions)]
    NewTestOverlapRun(AntagId, AntagId),
    LoadSave(String),
    /// Creates the Steam lobby at the chosen visibility and opens the seats.
    OpenLobby(crate::net::lobby::Visibility),
    /// A guest saying they are ready, or taking it back.
    ToggleReady,
    /// The host starting the launch countdown.
    Launch,
    /// The host stopping it. A guest un-readying stops it too, but through
    /// `ToggleReady` — the host's poll is what notices.
    CancelLaunch,
    /// Caps the lobby by one seat. Only ever sent for an empty seat; an
    /// occupied one renders a disabled button instead.
    CloseSlot,
    OpenSlot,
    /// Opens Steam's own invite dialog.
    InviteFriend,
    /// Leaves the lobby and returns to the menu.
    LeaveLobby,
    /// Acknowledges a failed join, clearing the card
    /// [`connect_failure_card`] drew.
    DismissConnectError,
    /// Gives up on a `Connecting` attempt and returns to the mode screen.
    Cancel,
    Back,
    Quit,
    OpenTraining,
    JoinDeferredInvite,
    OpenSettings,
    OpenControls,
    OpenCredits,
    /// Puts every dial and display option back where it shipped. Deliberately
    /// leaves `bindings` untouched — see [`MenuAction::RestoreBindings`].
    RestoreDefaults,
    /// Puts every key on the Controls screen back where it shipped. Split
    /// from [`MenuAction::RestoreDefaults`] for the same reason
    /// `settings::PauseAction` splits the two: bindings are a different
    /// category of preference from the perceptual dials, and neither reset
    /// should be able to silently undo the other.
    RestoreBindings,
    /// Arms the inline "delete forever / cancel" card for one save row.
    RequestDeleteSave(String),
    RequestRenameSave(String),
    ConfirmRenameSave,
    CancelRenameSave,
    /// Actually removes the save — only ever sent from that card, never
    /// directly from a load row.
    ConfirmDeleteSave(String),
    CancelDeleteSave,
    /// Arms the "this leaves the game" card over the landing page.
    RequestFeedback,
    /// Actually hands the form URL to the browser — only ever sent from that
    /// card, so nobody is thrown out to a web page by one stray click.
    ConfirmFeedback,
    CancelFeedback,
}

fn open_menu(
    mut commands: Commands,
    mut screen: ResMut<NextState<MenuScreen>>,
    career: Option<Res<crate::tutorial::StartCareer>>,
    lessons: Option<Res<crate::tutorial::ui::ShowLessons>>,
    mut pending: ResMut<PendingMode>,
    mut return_to: ResMut<MenuReturn>,
    join: Option<Res<crate::tutorial::first_run::JoinAfterTraining>>,
    mut launch_mode: ResMut<LaunchMode>,
    mut next: ResMut<NextState<AppState>>,
) {
    if let Some(join) = join {
        // OnExit(Playing) has already closed the solo training transport.
        // Only now may the launch mode change to the accepted invite.
        *launch_mode = join.0;
        commands.remove_resource::<crate::tutorial::first_run::JoinAfterTraining>();
        screen.set(MenuScreen::Hidden);
        next.set(AppState::Connecting);
        return;
    }
    // Done here rather than at startup so it happens exactly once, on the path
    // that is about to list the saves.
    saves::migrate_legacy_saves();
    if lessons.is_some() {
        commands.remove_resource::<crate::tutorial::ui::ShowLessons>();
        screen.set(MenuScreen::TrainingLessons);
    } else if career.is_some() {
        pending.0 = LaunchMode::Singleplayer;
        commands.remove_resource::<crate::tutorial::StartCareer>();
        screen.set(MenuScreen::Save);
    } else if let Some(target) = return_to.0.take() {
        screen.set(target);
    } else {
        screen.set(MenuScreen::Mode);
    }
}

/// Opens the waiting-room screen on the way into `AppState::Connecting`.
///
/// The menu environment deliberately remains alive during the handshake.
/// Clear an older error here so a successful retry cannot leave stale failure
/// copy waiting behind the connecting panel.
fn open_connecting(mut screen: ResMut<NextState<MenuScreen>>, mut error: ResMut<ConnectError>) {
    error.0 = None;
    screen.set(MenuScreen::Connecting);
}

// Connections enter play through the network handshake, rather than the menu's
// career buttons. Both routes must retire the previous menu and its controls.
fn hide_menu(mut screen: ResMut<NextState<MenuScreen>>) {
    screen.set(MenuScreen::Hidden);
}

/// Opens the pre-game lobby on the way into `AppState::Lobby`.
///
/// A host arrives with no lobby yet and is asked how visible it should be; the
/// click on that screen is what actually calls `create_lobby`. Anyone who
/// already has a lobby — a host coming back to the screen, or a guest who
/// accepted an invite — goes straight to the seats. Asking visibility here
/// rather than owning a resource of its own is what keeps the choice from
/// outliving the one lobby it applies to.
fn open_lobby(
    mut commands: Commands,
    mut screen: ResMut<NextState<MenuScreen>>,
    hosted: Option<Res<crate::net::steam::HostedLobby>>,
    joined: Option<Res<crate::net::steam::JoinedLobby>>,
    needs_look: Option<Res<crate::net::steam::NeedsLook>>,
) {
    if hosted.is_none() && joined.is_none() {
        screen.set(MenuScreen::LobbyVisibility);
    } else if joined.is_some() && needs_look.is_some() {
        character::open(
            &mut commands,
            character::Then::Lobby,
            character::Back::LeaveLobby,
            &mut screen,
        );
    } else {
        screen.set(MenuScreen::Lobby);
    }
}

fn clear_screen(mut commands: Commands, roots: Query<Entity, With<MenuRoot>>) {
    for root in &roots {
        commands.entity(root).try_despawn();
    }
}

// ---------------------------------------------------------------------------
// Screens
// ---------------------------------------------------------------------------

fn show_mode_screen(
    mut commands: Commands,
    prompt: Res<FeedbackPrompt>,
    join: Option<Res<crate::tutorial::first_run::DeferredJoin>>,
) {
    render_mode_screen(&mut commands, prompt.0, join.is_some());
}

/// Split from the `OnEnter` system for the reason [`render_save_screen`] is:
/// arming the feedback warning is not a `MenuScreen` transition, so
/// [`refresh_mode_screen`] rebuilds the landing page in place instead.
fn render_mode_screen(commands: &mut Commands, prompt: bool, invited: bool) {
    landing_shell(commands, |panel| {
        if invited {
            panel.spawn(landing_choice(
                "Join invited game",
                "Continue to the invitation you accepted before leaving Training.",
                MenuAction::JoinDeferredInvite,
            ));
        }
        if prompt {
            feedback_confirmation_card(panel);
        }
        panel.spawn(landing_choice(
            "Solo",
            "Choose or begin a chemistry career.",
            MenuAction::ChooseSolo,
        ));
        panel.spawn(landing_choice(
            "Multiplayer",
            "Host or join a lab for up to four chemists.",
            MenuAction::OpenMultiplayer,
        ));
        // Training runs inside the authored station, which only the
        // TrenchBroom build loads.
        #[cfg(feature = "trenchbroom")]
        panel.spawn(landing_choice(
            "Training",
            "Lessons in your own chemistry lab, sealed off from the station.",
            MenuAction::OpenTraining,
        ));
        panel.spawn(landing_choice(
            "Settings",
            "Display, sound, look, and controls.",
            MenuAction::OpenSettings,
        ));
        panel.spawn(landing_choice("Quit", "Close ChemGame.", MenuAction::Quit));
    });
}

/// The form URL the feedback button hands to the browser.
const FEEDBACK_FORM_URL: &str = "https://forms.gle/JSb9RjLRSux1Crmc6";

/// Warns that the feedback button leaves the game before it does.
///
/// Reuses [`connect_failure_card`]'s `NavigationScope(200)` so controller
/// focus is trapped in the card, and its `MenuAction::CancelFeedback` is
/// wired into `navigate_menu`'s Escape/B list next to `Cancel`.
fn feedback_confirmation_card(panel: &mut ChildSpawnerCommands) {
    panel
        .spawn((
            NavigationScope(200),
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                margin: UiRect::vertical(px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(crate::ui::WARNING_BG),
            BorderColor::all(crate::ui::WARNING_BORDER),
        ))
        .with_children(|card| {
            card.spawn(label("Leave the game?", 16.0, TEXT));
            card.spawn(label(
                "This opens a Google Form in your web browser.",
                13.0,
                TEXT_DIM,
            ));
            card.spawn(row()).with_children(|row| {
                row.spawn(button("Open form", MenuAction::ConfirmFeedback));
                row.spawn(button("Cancel", MenuAction::CancelFeedback));
            });
        });
}

/// Rebuilds the landing page when the feedback warning is armed or cleared —
/// the same "rebuild on structure change" idiom [`refresh_save_screen`] uses,
/// and gated to `MenuScreen::Mode` for the same reason.
fn refresh_mode_screen(
    mut commands: Commands,
    prompt: Res<FeedbackPrompt>,
    join: Option<Res<crate::tutorial::first_run::DeferredJoin>>,
    roots: Query<Entity, With<MenuRoot>>,
) {
    if !prompt.is_changed() {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render_mode_screen(&mut commands, prompt.0, join.is_some());
}

/// Hands the form URL to whatever the player browses with.
///
/// Steam's overlay first, since that keeps a fullscreen player in the game,
/// but it silently does nothing when the overlay is disabled or Steam is not
/// running — so the OS handler is the fallback, not the other way round.
fn open_feedback_form(steam: Option<&crate::net::steam::Client>) {
    if let Some(client) = steam {
        client
            .friends()
            .activate_game_overlay_to_web_page(FEEDBACK_FORM_URL);
        return;
    }
    #[cfg(target_os = "windows")]
    let opened = std::process::Command::new("cmd")
        .args(["/C", "start", "", FEEDBACK_FORM_URL])
        .spawn();
    #[cfg(target_os = "macos")]
    let opened = std::process::Command::new("open")
        .arg(FEEDBACK_FORM_URL)
        .spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let opened = std::process::Command::new("xdg-open")
        .arg(FEEDBACK_FORM_URL)
        .spawn();
    if let Err(error) = opened {
        warn!("could not open the feedback form: {error}");
    }
}

/// A failed join the player has to acknowledge, rather than a line of red text
/// they may already have looked past.
///
/// Reuses [`delete_confirmation_card`]'s `NavigationScope(200)`: that is what
/// `prepare_menu_navigation` reads to make everything outside the highest scope
/// unfocusable, so controller focus is trapped in the card without a line of
/// code here knowing about focus at all. The dismiss button carries
/// `MenuAction::Cancel`, which `navigate_menu` already treats as Escape/B.
fn connect_failure_card(panel: &mut ChildSpawnerCommands, reason: &str) {
    panel
        .spawn((
            NavigationScope(200),
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                margin: UiRect::vertical(px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(crate::ui::WARNING_BG),
            BorderColor::all(crate::ui::WARNING_BORDER),
        ))
        .with_children(|card| {
            card.spawn(label("Could not join", 16.0, ERROR_TEXT));
            card.spawn(label(reason.to_string(), 13.0, TEXT_DIM));
            card.spawn(row()).with_children(|row| {
                row.spawn(button("OK", MenuAction::DismissConnectError));
            });
        });
}

fn show_multiplayer_screen(
    mut commands: Commands,
    steam: Option<Res<crate::net::steam::Client>>,
    error: Res<ConnectError>,
) {
    render_multiplayer_screen(&mut commands, steam.is_some(), &error);
}

/// Redraws the screen when a failure is acknowledged, so the card goes away.
///
/// Split from the `OnEnter` system for the reason `refresh_save_screen` is:
/// `MenuScreen` stays `Multiplayer` throughout, only the card's presence
/// changes, so a state transition would be the wrong tool.
fn refresh_multiplayer_screen(
    mut commands: Commands,
    steam: Option<Res<crate::net::steam::Client>>,
    error: Res<ConnectError>,
    roots: Query<Entity, With<MenuRoot>>,
) {
    if !error.is_changed() {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render_multiplayer_screen(&mut commands, steam.is_some(), &error);
}

fn render_multiplayer_screen(commands: &mut Commands, steam: bool, error: &ConnectError) {
    let failure = error.0.clone();
    menu_panel_shell(
        commands,
        MenuRoot,
        "Multiplayer",
        "One shared career, one shared lab, up to four chemists.",
        |panel| {
            if let Some(reason) = &failure {
                connect_failure_card(panel, reason);
            }
            if steam {
                panel.spawn(choice(
                    "Host a lab",
                    "Choose a career and open a friends-only Steam lobby.",
                    MenuAction::ChooseHost,
                ));
            } else {
                panel.spawn(disabled_choice(
                    "Host a lab — Steam unavailable",
                    "Start Steam and relaunch ChemGame to open a lobby.",
                ));
            }
            // Not a button, because joining is not something this screen can
            // do: a lab is reached through a Steam invite, which arrives from
            // outside the game. The line that used to be a "Join a lab" button
            // leading to an address field is this sentence instead — there is
            // no address to type, and an IP was never something a real player
            // had. Hidden without Steam, where none of it is true.
            if steam {
                panel.spawn(label(
                    "Joining: accept a friend's Steam invite, or choose Join Game \
                     from your Steam friends list.",
                    13.0,
                    TEXT_DIM,
                ));
            }
            panel.spawn(choice("Back", "Return to the main menu.", MenuAction::Back));
        },
    );
}

fn show_settings_screen(mut commands: Commands, settings: Res<Settings>) {
    menu_panel_shell(
        &mut commands,
        MenuRoot,
        "Settings",
        settings::SETTINGS_SUBTITLE,
        |panel| {
            settings::settings_body(panel, &settings);
            panel.spawn(choice(
                "Controls",
                "What every key does, and how to change it.",
                MenuAction::OpenControls,
            ));
            panel.spawn(choice(
                "Restore defaults",
                "Puts every dial and display option on this screen back where it shipped.",
                MenuAction::RestoreDefaults,
            ));
            panel.spawn(choice("Back", "", MenuAction::Back));
        },
    );
}

fn show_controls_screen(
    mut commands: Commands,
    settings: Res<Settings>,
    rebinding: Res<Rebinding>,
) {
    menu_panel_shell(
        &mut commands,
        MenuRoot,
        "Controls",
        settings::CONTROLS_SUBTITLE,
        |panel| {
            settings::controls_body(panel, &settings, &rebinding);
            panel.spawn(choice(
                "Restore bindings",
                "Puts every key on this screen back where it shipped.",
                MenuAction::RestoreBindings,
            ));
            panel.spawn(choice("Back", "", MenuAction::Back));
        },
    );
}

fn show_credits_screen(mut commands: Commands) {
    menu_panel_shell(
        &mut commands,
        MenuRoot,
        "Credits & licenses",
        "Verified third-party attribution. Scroll with the wheel, Page Up/Down, or controller bumpers/right stick.",
        |panel| {
            panel
                .spawn((
                    Node {
                        width: percent(100),
                        max_height: vh(68),
                        padding: UiRect::right(px(12)),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    crate::ui::ScrollPane,
                ))
                .with_children(|credits| {
                    credits.spawn((
                        Text::new(credits_text()),
                        TextFont::from_font_size(13.0),
                        TextColor(TEXT_DIM),
                        TextLayout {
                            linebreak: LineBreak::WordBoundary,
                            ..default()
                        },
                        Node {
                            width: percent(100),
                            ..default()
                        },
                    ));
                });
            panel.spawn(choice("Back", "Return to the main menu.", MenuAction::Back));
        },
    );
}

/// Turns the repository's single attribution source into readable menu text.
/// Keeping this derived avoids a second credits list silently going stale.
fn credits_text() -> String {
    let mut out = String::new();
    let mut skip_original_work = false;
    for raw in include_str!("../../CREDITS.md").lines() {
        let line = raw.trim();
        if line.starts_with("## Artwork and models") {
            skip_original_work = true;
            continue;
        }
        if skip_original_work && line.starts_with("## ") {
            skip_original_work = false;
        }
        if skip_original_work {
            continue;
        }
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if line.starts_with("|---") || line.starts_with("| File ") {
            continue;
        }
        if line.starts_with('|') {
            let fields: Vec<_> = line
                .trim_matches('|')
                .split('|')
                .map(|field| crate::ui::plain_markdown(field.trim()))
                .collect();
            if let Some((file, details)) = fields.split_first() {
                out.push_str(file);
                out.push('\n');
                out.push_str("  ");
                out.push_str(&details.join(" - "));
                out.push_str("\n\n");
            }
            continue;
        }
        let heading = line.trim_start_matches('#').trim();
        if heading == "Third-party asset credits" {
            continue;
        }
        if line.starts_with('#') {
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&heading.to_uppercase());
            out.push_str("\n\n");
        } else {
            out.push_str(&crate::ui::plain_markdown(line));
            out.push('\n');
        }
    }
    crate::ui::font_safe_text(out)
}

fn show_save_screen(
    mut commands: Commands,
    pending_mode: Res<PendingMode>,
    pending_delete: Res<PendingDelete>,
    pending_rename: Res<PendingRename>,
) {
    render_save_screen(
        &mut commands,
        pending_mode.0,
        &pending_delete,
        &pending_rename,
    );
}

/// The Save screen's content, factored out of the `OnEnter` system above so
/// `handle_menu_clicks` can rebuild it in place after a delete-flow click —
/// arming or clearing a confirmation is not a `MenuScreen` transition, so
/// there is no `OnEnter` to re-run.
fn render_save_screen(
    commands: &mut Commands,
    mode: LaunchMode,
    pending_delete: &PendingDelete,
    pending_rename: &PendingRename,
) {
    let (title, subtitle) = match mode {
        LaunchMode::HostSteam => (
            "Host a career",
            "The career you choose becomes the shared Steam lab.",
        ),
        _ => (
            "Solo careers",
            "Choose an existing career or begin a new one.",
        ),
    };
    let slots = saves::list_slots();

    menu_panel_shell(commands, MenuRoot, title, subtitle, |panel| {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    max_height: vh(68),
                    padding: UiRect::right(px(10)),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                crate::ui::ScrollPane,
            ))
            .with_children(|list| {
                list.spawn(choice(
                    "New career",
                    "Start over: shift 1, an empty notebook.",
                    MenuAction::NewSave,
                ));
                #[cfg(debug_assertions)]
                list.spawn(choice(
                    "New antagonist test save",
                    "Testing only: start a fresh chemist career against a chosen antagonist.",
                    MenuAction::NewAntagonistTestSave,
                ));

                if slots.is_empty() {
                    list.spawn(label("No saved games yet.", 14.0, TEXT_DIM));
                } else {
                    for slot in slots {
                        if pending_rename.source.as_deref() == Some(slot.name.as_str()) {
                            rename_card(list, pending_rename);
                            continue;
                        }
                        if pending_delete.0.as_deref() == Some(slot.name.as_str()) {
                            delete_confirmation_card(list, &slot.name);
                            continue;
                        }

                        if slot.evacuated {
                            list.spawn(disabled_choice(&slot.name, &slot.detail()));
                        } else {
                            list.spawn(choice(
                                slot.name.clone(),
                                &slot.detail(),
                                MenuAction::LoadSave(slot.name.clone()),
                            ));
                        }
                        list.spawn(row()).with_children(|row| {
                            row.spawn(button(
                                "Rename",
                                MenuAction::RequestRenameSave(slot.name.clone()),
                            ));
                            row.spawn(button(
                                "Delete save",
                                MenuAction::RequestDeleteSave(slot.name.clone()),
                            ));
                        });
                    }
                }
            });

        panel.spawn(row()).with_children(|row| {
            row.spawn(button("Back", MenuAction::Back));
        });
    });
}

/// Rebuilds the Save screen when a delete confirmation is armed or cleared.
///
/// Arming/clearing `PendingDelete` is not a `MenuScreen` transition, so there
/// is no `OnEnter` to redraw the list — the same "rebuild on structure
/// change" idiom `settings::sync_pause_overlay` already documents for its own
/// screen. Gated to `MenuScreen::Save` in `MenuPlugin::build`, so this never
/// runs (and never touches `saves::list_slots()`'s real disk read) anywhere
/// `PendingDelete` cannot possibly be relevant.
fn refresh_save_screen(
    mut commands: Commands,
    pending_mode: Res<PendingMode>,
    pending_delete: Res<PendingDelete>,
    pending_rename: Res<PendingRename>,
    roots: Query<Entity, With<MenuRoot>>,
) {
    if !pending_delete.is_changed() && !pending_rename.is_changed() {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render_save_screen(
        &mut commands,
        pending_mode.0,
        &pending_delete,
        &pending_rename,
    );
}

fn rename_card(panel: &mut ChildSpawnerCommands, pending: &PendingRename) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                margin: UiRect::vertical(px(3)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|card| {
            card.spawn(label("Rename save", 15.0, TEXT));
            card.spawn(label(format!("{}|", pending.draft), 15.0, TEXT));
            card.spawn(label(
                "Type a name, then press Enter or Save name.",
                12.0,
                TEXT_DIM,
            ));
            if let Some(error) = &pending.error {
                card.spawn(label(error.clone(), 12.0, ERROR_TEXT));
            }
            card.spawn(row()).with_children(|row| {
                row.spawn(button("Save name", MenuAction::ConfirmRenameSave));
                row.spawn(button("Cancel", MenuAction::CancelRenameSave));
            });
        });
}

fn commit_save_rename(pending: &mut PendingRename) {
    let Some(source) = pending.source.as_deref() else {
        return;
    };
    match SaveSlot::new(source).rename(&pending.draft) {
        Ok(()) => *pending = PendingRename::default(),
        Err(error) => pending.error = Some(error.to_string()),
    }
}

fn edit_save_name(
    mut pending: ResMut<PendingRename>,
    mut editor: Option<ResMut<crate::local_input::text_entry::TextEntry>>,
) {
    if pending.source.is_none() {
        return;
    }
    let Some(editor) = editor.as_deref_mut() else {
        return;
    };
    let mut draft = pending.draft.clone();
    if let Some((_, outcome)) =
        editor.apply(crate::local_input::text_entry::Target::SaveName, &mut draft)
    {
        if draft != pending.draft {
            pending.draft = draft;
            pending.error = None;
        }
        match outcome {
            Some(crate::local_input::text_entry::Outcome::Submit) => {
                commit_save_rename(&mut pending);
            }
            Some(crate::local_input::text_entry::Outcome::Cancel) => {
                *pending = PendingRename::default();
            }
            None => {}
        }
    }
}

fn render_name_career_screen(commands: &mut Commands, pending: &PendingNewCareer) {
    menu_panel_shell(
        commands,
        MenuRoot,
        "Name your career",
        "Choose the name shown in the career list. You can rename it later.",
        |panel| {
            panel.spawn(label(format!("{}|", pending.draft), 18.0, TEXT));
            panel.spawn(label(
                "Type a name, then press Enter or Create career.",
                12.0,
                TEXT_DIM,
            ));
            if let Some(error) = &pending.error {
                panel.spawn(label(error.clone(), 12.0, ERROR_TEXT));
            }
            panel.spawn(row()).with_children(|row| {
                row.spawn(button("Create career", MenuAction::ConfirmNewCareer));
                row.spawn(button("Back", MenuAction::Back));
            });
        },
    );
}

fn show_name_career_screen(mut commands: Commands, pending: Res<PendingNewCareer>) {
    render_name_career_screen(&mut commands, &pending);
}

fn refresh_name_career_screen(
    mut commands: Commands,
    pending: Res<PendingNewCareer>,
    roots: Query<Entity, With<MenuRoot>>,
) {
    if !pending.is_changed() {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render_name_career_screen(&mut commands, &pending);
}

fn edit_new_career_name(
    mut pending: ResMut<PendingNewCareer>,
    mut editor: Option<ResMut<crate::local_input::text_entry::TextEntry>>,
) {
    if pending.back.is_none() {
        return;
    }
    let Some(editor) = editor.as_deref_mut() else {
        return;
    };
    let mut draft = pending.draft.clone();
    if let Some((_, outcome)) = editor.apply(
        crate::local_input::text_entry::Target::NewCareerName,
        &mut draft,
    ) {
        if draft != pending.draft {
            pending.draft = draft;
            pending.error = None;
        }
        match outcome {
            Some(crate::local_input::text_entry::Outcome::Submit) => pending.submit = true,
            Some(crate::local_input::text_entry::Outcome::Cancel) => pending.cancel = true,
            None => {}
        }
    }
}

/// Replaces one slot's row while its deletion awaits confirmation. A separate
/// card rather than a repurposed load button: a destructive action must never
/// share a hitbox with the everyday one.
fn delete_confirmation_card(panel: &mut ChildSpawnerCommands, name: &str) {
    panel
        .spawn((
            NavigationScope(200),
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(10)),
                margin: UiRect::vertical(px(3)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(SECTION_BG),
        ))
        .with_children(|card| {
            card.spawn(label(format!("Delete '{name}'?"), 15.0, ERROR_TEXT));
            card.spawn(label(
                "Its notebook, career, and live lab are gone for good.",
                12.0,
                TEXT_DIM,
            ));
            card.spawn(row()).with_children(|row| {
                row.spawn(button(
                    "Delete forever",
                    MenuAction::ConfirmDeleteSave(name.to_string()),
                ));
                row.spawn(button("Cancel", MenuAction::CancelDeleteSave));
            });
        });
}

/// Deterministic campaign selection for development and manual testing.
///
/// This is deliberately a separate screen from antagonist-mode unlocks: these
/// buttons create an ordinary chemist campaign and do not grant, consume or
/// imply any cross-save unlock. The whole function is absent from release
/// builds, so the normal new-save flow cannot reveal the hidden roster.
#[cfg(debug_assertions)]
fn show_antagonist_test_screen(mut commands: Commands) {
    menu_panel_shell(
        &mut commands,
        MenuRoot,
        "Antagonist test save",
        "DEBUG TESTING — choose the hidden antagonist for a new chemist career.",
        |panel| {
            for antag in AntagId::ALL {
                panel.spawn(choice(
                    antag.label(),
                    "Force this campaign for a new chemist career.",
                    MenuAction::NewTestChemistRun(antag),
                ));
            }
            for (first, second, detail) in [
                (
                    AntagId::Spy,
                    AntagId::Blob,
                    "Force both at once: the first overlapping pair.",
                ),
                (
                    AntagId::Cult,
                    AntagId::Spy,
                    "The Cult, with the Syndicate working beside it.",
                ),
                (
                    AntagId::Cult,
                    AntagId::Blob,
                    "The Cult, with the Blob growing clear of its altar.",
                ),
            ] {
                panel.spawn(choice(
                    format!("{} + {}", first.label(), second.label()),
                    detail,
                    MenuAction::NewTestOverlapRun(first, second),
                ));
            }
            panel.spawn(row()).with_children(|row| {
                row.spawn(button("Back", MenuAction::Back));
            });
        },
    );
}

/// How visible the lobby should be, asked once before it is created.
///
/// Two options, not Steam's four: with no lobby browser in the game, a
/// `Public` lobby is discoverable by nobody and differs from `FriendsOnly`
/// only in appearing in searches nothing here runs. So "open" means what it
/// can actually mean today — your Steam friends can join from their friends
/// list — and the copy says "friends" rather than "anyone", because that is
/// the truth.
fn show_lobby_visibility_screen(mut commands: Commands) {
    use crate::net::lobby::Visibility;
    menu_panel_shell(
        &mut commands,
        MenuRoot,
        "Open a lab",
        "Who can join, once the lobby is open.",
        |panel| {
            panel.spawn(choice(
                "Invite only",
                "Only friends you invite can join. The lab does not show in your \
                 Steam friends list.",
                MenuAction::OpenLobby(Visibility::InviteOnly),
            ));
            panel.spawn(choice(
                "Open to friends",
                "Any friend on Steam can join from their friends list, without \
                 waiting for an invite.",
                MenuAction::OpenLobby(Visibility::Friends),
            ));
            panel.spawn(row()).with_children(|row| {
                row.spawn(button("Back", MenuAction::Back));
            });
        },
    );
}

fn show_lobby_screen(
    mut commands: Commands,
    view: Option<Res<crate::net::lobby::LobbyView>>,
    error: Res<ConnectError>,
    names: MemberNames,
) {
    render_lobby_screen(&mut commands, view.as_deref(), &error, &names);
}

/// Redraws the seats whenever the lobby changes.
///
/// `LobbyView` is `PartialEq` and only marked changed on a real difference, so
/// this rebuilds on a member joining, a ready flag flipping or a countdown
/// tick — not every frame. Same shape and reasoning as
/// [`refresh_save_screen`].
fn refresh_lobby_screen(
    mut commands: Commands,
    view: Option<Res<crate::net::lobby::LobbyView>>,
    error: Res<ConnectError>,
    names: MemberNames,
    roots: Query<Entity, With<MenuRoot>>,
) {
    let changed = view.as_ref().is_some_and(|view| view.is_changed()) || error.is_changed();
    if !changed {
        return;
    }
    for root in &roots {
        commands.entity(root).try_despawn();
    }
    render_lobby_screen(&mut commands, view.as_deref(), &error, &names);
}

/// Looks up Steam persona names for the people in the lobby.
///
/// A `SystemParam` so the two systems above can share it, and optional so the
/// screen still renders with no Steam at all — which is what lets the menu
/// tests drive it from a hand-built `LobbyView`.
#[derive(SystemParam)]
pub(crate) struct MemberNames<'w> {
    steam: Option<Res<'w, crate::net::steam::Client>>,
}

impl MemberNames<'_> {
    /// That member's Steam name, or a stable stand-in until Steam has it.
    ///
    /// Steam hands back an empty string until a persona is cached, so the
    /// fallback is not a rare path — it is what the first frame after someone
    /// joins actually shows. Falling back to the same generated name the voice
    /// indicator already uses keeps a seat from ever rendering blank.
    fn name(&self, member: bevy_steamworks::SteamId) -> String {
        let persona = self
            .steam
            .as_ref()
            .map(|steam| steam.friends().get_friend(member).name())
            .unwrap_or_default();
        if !persona.trim().is_empty() {
            return persona;
        }
        format!("Chemist {}", member.raw() % 1000)
    }
}

fn render_lobby_screen(
    commands: &mut Commands,
    view: Option<&crate::net::lobby::LobbyView>,
    error: &ConnectError,
    names: &MemberNames,
) {
    use crate::net::lobby::Slot;

    let default_view = crate::net::lobby::LobbyView::default();
    let view = view.unwrap_or(&default_view);
    let subtitle = match view.countdown {
        Some(left) => format!("Launching in {}...", left.ceil() as u32),
        None if view.i_am_host => {
            "Four seats. Close the ones you do not want, then launch when everyone is ready."
                .to_string()
        }
        None => "Four seats. Ready up, and the host will launch.".to_string(),
    };
    let failure = error.0.clone();
    let occupied = view.occupied();
    let can_close = crate::net::lobby::can_close(occupied, view.open_slots);
    let can_open = crate::net::lobby::can_open(view.open_slots);
    let can_launch = view.can_launch();
    let counting_down = view.countdown.is_some();
    let host = view.i_am_host;
    let ready = view.i_am_ready;
    let seats: Vec<(Slot, String)> = view
        .slots
        .iter()
        .map(|slot| {
            let name = match slot {
                Slot::Filled { member, .. } => names.name(*member),
                _ => String::new(),
            };
            (*slot, name)
        })
        .collect();

    menu_panel_shell(commands, MenuRoot, "Lab crew", &subtitle, |panel| {
        if let Some(reason) = &failure {
            connect_failure_card(panel, reason);
        }
        for (slot, name) in &seats {
            panel.spawn(row()).with_children(|row| match slot {
                Slot::Filled {
                    ready, host: owner, ..
                } => {
                    row.spawn(label(name.clone(), 15.0, TEXT));
                    let (status, colour) = if *owner {
                        ("HOST · READY", crate::ui::GOOD_TEXT)
                    } else if *ready {
                        ("READY", crate::ui::GOOD_TEXT)
                    } else {
                        ("NOT READY", TEXT_DIM)
                    };
                    row.spawn(label(status, 13.0, colour));
                    // Dim rather than absent, so the row does not reflow as
                    // people come and go — and `prepare_menu_navigation`
                    // already skips a `Disabled` button, so controller focus
                    // passes over it with no extra code. An occupied seat is
                    // never closable: that would be a kick.
                    if host {
                        row.spawn(crate::ui::styled_button(
                            "X",
                            MenuAction::CloseSlot,
                            crate::ui::ButtonTone::Disabled,
                        ));
                    }
                }
                Slot::Open => {
                    row.spawn(label("Open", 15.0, TEXT_DIM));
                    // A guest gets no button at all, not a dim one: they have
                    // no business being shown a control they do not have.
                    if host && can_close {
                        row.spawn(button("X", MenuAction::CloseSlot));
                    }
                }
                Slot::Closed => {
                    row.spawn(label("Closed", 15.0, TEXT_DIM));
                    if host && can_open {
                        row.spawn(button("Open", MenuAction::OpenSlot));
                    }
                }
            });
        }

        panel.spawn(row()).with_children(|row| {
            // Host and guest alike: `activate_invite_dialog` is friends-scoped,
            // not owner-scoped, so anyone in the lobby can pull a friend in.
            row.spawn(button("Invite", MenuAction::InviteFriend));
            if host {
                if counting_down {
                    row.spawn(button("Cancel launch", MenuAction::CancelLaunch));
                } else {
                    // Dim until every guest is ready. The gate is visible and
                    // unfocusable, which is why no error copy is needed for
                    // pressing it too early — it cannot be pressed.
                    row.spawn(crate::ui::styled_button(
                        "Launch",
                        MenuAction::Launch,
                        if can_launch {
                            crate::ui::ButtonTone::Primary
                        } else {
                            crate::ui::ButtonTone::Disabled
                        },
                    ));
                }
            } else {
                row.spawn(button(
                    if ready { "Not ready" } else { "Ready" },
                    MenuAction::ToggleReady,
                ));
            }
            row.spawn(button("Leave", MenuAction::LeaveLobby));
        });
    });
}

/// The waiting-room screen for `AppState::Connecting`.
///
/// No lab, no gameplay systems, just this — the whole point of the state (see
/// its doc comment on `AppState`) is that a slow or doomed handshake costs
/// nothing more than sitting here with a Cancel button.
fn show_connecting_screen(mut commands: Commands, mode: Res<LaunchMode>) {
    let detail = match *mode {
        LaunchMode::Join(address) => format!("Dialling {address}…"),
        LaunchMode::JoinSteam(_) => "Joining over Steam…".to_string(),
        // Host/HostSteam/Singleplayer never reach this screen; kept only so
        // the match is exhaustive rather than a state nothing should show.
        _ => "Connecting…".to_string(),
    };

    menu_panel_shell(&mut commands, MenuRoot, "Joining a lab", &detail, |panel| {
        panel.spawn(row()).with_children(|row| {
            row.spawn(button("Cancel", MenuAction::Cancel));
        });
    });
}

fn begin_new_career(
    pending: &mut PendingNewCareer,
    back: MenuScreen,
    campaign: Option<CampaignChoice>,
    screen: &mut NextState<MenuScreen>,
) {
    *pending = PendingNewCareer {
        back: Some(back),
        draft: saves::next_slot_name(),
        campaign,
        ..default()
    };
    screen.set(MenuScreen::NameCareer);
}

#[derive(SystemParam)]
struct MenuSaveEdits<'w> {
    rename: ResMut<'w, PendingRename>,
    new_career: ResMut<'w, PendingNewCareer>,
    /// Whose look a save is checked for before opening it.
    account: Res<'w, crate::net::LocalAccount>,
    creator: Option<Res<'w, character::Creator>>,
}

#[allow(clippy::too_many_arguments)]
fn handle_menu_clicks(
    buttons: Query<(&Interaction, &MenuAction), Changed<Interaction>>,
    mut commands: Commands,
    current: Res<State<MenuScreen>>,
    mut screen: ResMut<NextState<MenuScreen>>,
    mut app_state: ResMut<NextState<AppState>>,
    mut mode: ResMut<LaunchMode>,
    mut pending: ResMut<PendingMode>,
    mut pending_delete: ResMut<PendingDelete>,
    edits: MenuSaveEdits,
    mut feedback_prompt: ResMut<FeedbackPrompt>,
    steam: Option<Res<crate::net::steam::Client>>,
    mut intent: ResMut<crate::net::lobby::LobbyIntent>,
    mut connect_error: ResMut<ConnectError>,
    mut return_to: ResMut<MenuReturn>,
    mut settings: ResMut<Settings>,
    mut quit: MessageWriter<AppExit>,
) {
    let MenuSaveEdits {
        rename: mut pending_rename,
        new_career: mut pending_new,
        account,
        creator,
    } = edits;
    let mut clicked: Vec<_> = buttons
        .iter()
        .filter(|(interaction, _)| **interaction == Interaction::Pressed)
        .map(|(_, action)| action.clone())
        .collect();
    if pending_new.submit {
        pending_new.submit = false;
        clicked.push(MenuAction::ConfirmNewCareer);
    } else if pending_new.cancel {
        pending_new.cancel = false;
        clicked.push(MenuAction::Back);
    }

    for action in clicked {
        match action {
            MenuAction::ChooseSolo => {
                pending.0 = LaunchMode::Singleplayer;
                screen.set(MenuScreen::Save);
            }
            MenuAction::ChooseHost => {
                // Steam, not the direct/LAN transport `LaunchMode::Host`
                // still drives — that one stays reachable only via `--host`
                // now, which is how co-op gets tested from one terminal
                // without Steam running (see `net::steam`'s module doc).
                pending.0 = LaunchMode::HostSteam;
                screen.set(MenuScreen::Save);
            }
            MenuAction::OpenMultiplayer => {
                connect_error.0 = None;
                screen.set(MenuScreen::Multiplayer);
            }
            MenuAction::OpenTraining => screen.set(MenuScreen::Training),
            MenuAction::JoinDeferredInvite => {
                commands.queue(crate::tutorial::first_run::leave);
            }
            // No forced antagonist: `arc::assign_campaign` rolls a hidden one,
            // preferring whoever this machine has not beaten.
            MenuAction::NewSave => {
                begin_new_career(&mut pending_new, MenuScreen::Save, None, &mut screen);
            }
            #[cfg(debug_assertions)]
            MenuAction::NewAntagonistTestSave => screen.set(MenuScreen::AntagonistTest),
            #[cfg(debug_assertions)]
            MenuAction::NewTestChemistRun(antag) => begin_new_career(
                &mut pending_new,
                *current.get(),
                Some(CampaignChoice {
                    antag: Some(antag),
                    with: None,
                }),
                &mut screen,
            ),
            #[cfg(debug_assertions)]
            MenuAction::NewTestOverlapRun(first, second) => begin_new_career(
                &mut pending_new,
                *current.get(),
                Some(CampaignChoice {
                    antag: Some(first),
                    with: Some(second),
                }),
                &mut screen,
            ),
            MenuAction::ConfirmNewCareer => {
                if pending_new.back.is_none() {
                    continue;
                }
                match saves::validate_new_slot_name(&pending_new.draft) {
                    Ok(()) => character::open(
                        &mut commands,
                        character::Then::Start {
                            slot: SaveSlot::new(pending_new.draft.clone()),
                            campaign: pending_new.campaign,
                        },
                        character::Back::NameCareer {
                            back: pending_new.back,
                            draft: pending_new.draft.clone(),
                            campaign: pending_new.campaign,
                        },
                        &mut screen,
                    ),
                    Err(error) => pending_new.error = Some(error.to_string()),
                }
            }
            MenuAction::LoadSave(name) => {
                // Defense-in-depth: `show_save_screen` already dims an
                // evacuated save's row and does not attach a working
                // `MenuAction`, but a click is trusted input from this
                // client's own UI, not the network — re-checking here means
                // a stale or forged one still cannot bypass the gate.
                let slot = SaveSlot::new(name);
                if crate::shift::is_evacuated(&slot.progress_path()) {
                    continue;
                }
                // The save carries its own campaign; forcing one here would
                // overwrite the arc already in progress.
                if crate::world_state::saved_looks(&slot).contains_key(&account.id) {
                    start(
                        &mut commands,
                        slot,
                        pending.0,
                        None,
                        &mut mode,
                        &mut app_state,
                        &mut screen,
                    );
                } else {
                    character::open(
                        &mut commands,
                        character::Then::Start {
                            slot,
                            campaign: None,
                        },
                        character::Back::Save,
                        &mut screen,
                    );
                }
            }
            // Only clears the reason; `refresh_multiplayer_screen` is what
            // redraws the screen without the card — the same split the delete
            // card uses between deciding and drawing.
            MenuAction::DismissConnectError => {
                connect_error.0 = None;
            }
            // Every lobby button lands the same way: record the intent and let
            // `steam::apply_lobby_intent` — the system that actually holds
            // `Res<steam::Client>` — carry it out. Same split `PendingDelete`
            // uses above, and it is what keeps this handler free of Steam so
            // the menu tests can drive it with no Steam client in the world.
            MenuAction::OpenLobby(visibility) => {
                intent.0 = Some(LobbyCommand::Create(visibility));
                screen.set(MenuScreen::Lobby);
            }
            MenuAction::ToggleReady => intent.0 = Some(LobbyCommand::ToggleReady),
            MenuAction::Launch => intent.0 = Some(LobbyCommand::Launch),
            MenuAction::CancelLaunch => intent.0 = Some(LobbyCommand::CancelLaunch),
            MenuAction::CloseSlot => intent.0 = Some(LobbyCommand::CloseSlot),
            MenuAction::OpenSlot => intent.0 = Some(LobbyCommand::OpenSlot),
            MenuAction::InviteFriend => intent.0 = Some(LobbyCommand::Invite),
            // Leaving the lobby is the guest's and host's way out of
            // `AppState::Lobby`; the Steam side of it (leave_lobby, dropping
            // `HostedLobby`) is `apply_lobby_intent`'s half.
            MenuAction::LeaveLobby => {
                intent.0 = Some(LobbyCommand::Leave);
                return_to.0 = Some(MenuScreen::Multiplayer);
                app_state.set(AppState::MainMenu);
            }
            MenuAction::Cancel => {
                net::abandon_connection_attempt(&mut commands, *mode);
                return_to.0 = Some(MenuScreen::Multiplayer);
                app_state.set(AppState::MainMenu);
            }
            // Back goes up one level, not all the way out: Controls is
            // reached *through* Settings, so leaving it should land one level
            // up rather than all the way back at Mode.
            MenuAction::Back if *current.get() == MenuScreen::CharacterCreator => {
                if let Some(creator) = &creator {
                    character::go_back(
                        creator,
                        &mut pending_new,
                        &mut intent,
                        &mut return_to,
                        &mut app_state,
                        &mut screen,
                    );
                }
            }
            MenuAction::Back => screen.set(match current.get() {
                MenuScreen::NameCareer => pending_new.back.unwrap_or(MenuScreen::Save),
                #[cfg(debug_assertions)]
                MenuScreen::AntagonistTest => MenuScreen::Save,
                MenuScreen::Controls => MenuScreen::Settings,
                MenuScreen::Save if pending.0 == LaunchMode::HostSteam => MenuScreen::Multiplayer,
                MenuScreen::LobbyVisibility => MenuScreen::Save,
                _ => MenuScreen::Mode,
            }),
            MenuAction::Quit => {
                quit.write(AppExit::Success);
            }
            MenuAction::OpenSettings => screen.set(MenuScreen::Settings),
            MenuAction::OpenControls => screen.set(MenuScreen::Controls),
            MenuAction::OpenCredits => screen.set(MenuScreen::Credits),
            MenuAction::RestoreDefaults => settings::restore_settings_defaults(&mut settings),
            MenuAction::RestoreBindings => settings::restore_bindings_defaults(&mut settings),
            // These three only mutate `PendingDelete`; `refresh_save_screen`
            // (its own system, gated to `MenuScreen::Save`) is what actually
            // redraws the list to match — the same split `settings_body`'s
            // sliders use between the system that decides a value and the one
            // that patches the screen onto it.
            MenuAction::RequestDeleteSave(name) => {
                pending_delete.0 = Some(name);
                *pending_rename = PendingRename::default();
            }
            MenuAction::CancelDeleteSave => {
                pending_delete.0 = None;
            }
            MenuAction::ConfirmDeleteSave(name) => {
                if let Err(error) = SaveSlot::new(name.clone()).delete() {
                    warn!("could not delete save '{name}': {error}");
                }
                pending_delete.0 = None;
            }
            MenuAction::RequestRenameSave(name) => {
                pending_delete.0 = None;
                *pending_rename = PendingRename {
                    draft: name.clone(),
                    source: Some(name),
                    error: None,
                };
            }
            MenuAction::ConfirmRenameSave => commit_save_rename(&mut pending_rename),
            MenuAction::CancelRenameSave => *pending_rename = PendingRename::default(),
            // Same split as the delete flow above: these only move the flag,
            // and `refresh_mode_screen` is what redraws the landing page.
            MenuAction::RequestFeedback => {
                feedback_prompt.0 = true;
            }
            MenuAction::CancelFeedback => {
                feedback_prompt.0 = false;
            }
            MenuAction::ConfirmFeedback => {
                open_feedback_form(steam.as_deref());
                feedback_prompt.0 = false;
            }
        }
    }
}

/// Bounces a failed or timed-out join attempt back to the mode screen with a
/// reason on display, instead of leaving `Connecting` with nothing watching.
fn handle_connect_failure(
    mut failed: MessageReader<ConnectFailed>,
    mut commands: Commands,
    mode: Res<LaunchMode>,
    mut app_state: ResMut<NextState<AppState>>,
    mut error: ResMut<ConnectError>,
    mut return_to: ResMut<MenuReturn>,
) {
    // `.last()`: if several arrive the same frame, only the final word matters
    // — but the read still has to drain the whole reader, or an earlier one
    // would still look unread next frame and fire this again for nothing.
    let Some(failure) = failed.read().last() else {
        return;
    };
    net::abandon_connection_attempt(&mut commands, *mode);
    error.0 = Some(failure.reason.clone());
    // Unconditional, because `Multiplayer` is now the only screen a human
    // joins from: there is no address screen to send a direct-join failure
    // back to, and `show_multiplayer_screen` is what renders the reason.
    return_to.0 = Some(MenuScreen::Multiplayer);
    app_state.set(AppState::MainMenu);
}

/// Opens a save in whichever mode was picked on the first screen.
///
/// The mode and the save are independent on purpose: this is what lets a career
/// played alone be hosted later, and a hosted one be finished alone.
fn start(
    commands: &mut Commands,
    slot: SaveSlot,
    pending: LaunchMode,
    campaign: Option<CampaignChoice>,
    mode: &mut LaunchMode,
    app_state: &mut NextState<AppState>,
    screen: &mut NextState<MenuScreen>,
) {
    info!("opening save '{}'", slot.name());
    commands.insert_resource(crate::session::SessionKind::Career);
    commands.insert_resource(slot);
    // Only for a brand new save. Loading one leaves this absent, so
    // `arc::assign_campaign` sees the campaign `shift::load_progress` restored
    // and never rolls over the top of it.
    if let Some(campaign) = campaign {
        commands.insert_resource(campaign);
    }
    *mode = pending;
    // A Steam host gathers a crew before opening the lab: the lobby is where
    // seats are capped, invites go out and everyone readies up, and
    // `drive_host_countdown` is what finally moves to `Playing`. Solo and the
    // LAN `--host` path have nobody to wait for and go straight in — and
    // `--host-steam` never reaches this function at all (see
    // `net::apply_command_line`), which is what keeps two-terminal testing
    // free of a lobby screen.
    if pending == LaunchMode::HostSteam {
        app_state.set(AppState::Lobby);
        // Left to `open_lobby`'s `OnEnter`, the same way `open_menu` alone
        // decides the screen on entering `MainMenu`.
        return;
    }
    app_state.set(AppState::Playing);
    screen.set(MenuScreen::Hidden);
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

const MENU_RAIL_BG: Color = Color::srgba(0.035, 0.047, 0.061, 0.94);
const MENU_SCRIM: Color = Color::srgba(0.008, 0.012, 0.018, 0.34);
const MENU_ACCENT: Color = Color::srgb(0.30, 0.72, 0.92);

/// The deliberately asymmetric landing page: a quiet work-order rail over the
/// live lab, not a dialog box floating in the middle of an empty screen.
fn landing_shell(commands: &mut Commands, body: impl FnOnce(&mut ChildSpawnerCommands)) {
    commands
        .spawn((
            MenuRoot,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            BackgroundColor(MENU_SCRIM),
        ))
        .with_children(|screen| {
            screen
                .spawn((
                    Node {
                        width: vw(42),
                        min_width: px(410),
                        max_width: px(590),
                        height: percent(100),
                        padding: UiRect::axes(px(48), px(42)),
                        flex_direction: FlexDirection::Column,
                        justify_content: JustifyContent::SpaceBetween,
                        border: UiRect::right(px(1)),
                        ..default()
                    },
                    BackgroundColor(MENU_RAIL_BG),
                    BorderColor::all(Color::srgba(0.30, 0.72, 0.92, 0.28)),
                ))
                .with_children(|rail| {
                    rail.spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                        ..default()
                    })
                    .with_children(|brand| {
                        brand.spawn((
                            Text::new("CHEMGAME"),
                            TextFont::from_font_size(42.0),
                            TextColor(TEXT),
                        ));
                        brand.spawn((
                            Node {
                                width: px(112),
                                height: px(3),
                                margin: UiRect::vertical(px(7)),
                                ..default()
                            },
                            BackgroundColor(MENU_ACCENT),
                        ));
                        brand.spawn(label("STATION CHEMISTRY DIVISION", 12.0, MENU_ACCENT));
                        brand.spawn(label("A shift in the chemistry lab.", 14.0, TEXT_DIM));
                    });
                    rail.spawn(Node {
                        width: percent(100),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(7),
                        ..default()
                    })
                    .with_children(body);
                    rail.spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                        ..default()
                    })
                    .with_children(|footer| {
                        footer.spawn(label(
                            "ARROWS / D-PAD  NAVIGATE     ENTER / A  SELECT",
                            10.0,
                            TEXT_DIM,
                        ));
                        footer.spawn(label(
                            format!("BUILD {}  /  SELECT A SHIFT", env!("CARGO_PKG_VERSION")),
                            11.0,
                            TEXT_DIM,
                        ));
                    });
                });

            screen
                .spawn(button("Credits", MenuAction::OpenCredits))
                .insert(Node {
                    position_type: PositionType::Absolute,
                    right: px(28),
                    bottom: px(24),
                    padding: UiRect::axes(px(16), px(8)),
                    ..default()
                });

            screen
                .spawn(button("Feedback", MenuAction::RequestFeedback))
                .insert(Node {
                    position_type: PositionType::Absolute,
                    left: px(28),
                    bottom: px(24),
                    padding: UiRect::axes(px(16), px(8)),
                    ..default()
                });
        });
}

fn landing_choice(title: &str, detail: &str, action: MenuAction) -> impl Bundle {
    (
        Button,
        Node {
            width: percent(100),
            min_height: px(62),
            padding: UiRect::axes(px(18), px(10)),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::FlexStart,
            justify_content: JustifyContent::Center,
            row_gap: px(1),
            border: UiRect::left(px(4)),
            border_radius: BorderRadius::right(px(5)),
            ..default()
        },
        BackgroundColor(Color::srgb(0.13, 0.16, 0.21)),
        BorderColor::all(Color::srgba(0.30, 0.72, 0.92, 0.48)),
        crate::ui::ButtonTone::Utility,
        action,
        children![
            (
                Text::new(title.to_uppercase()),
                TextFont::from_font_size(19.0),
                TextColor(TEXT),
            ),
            (
                Text::new(detail.to_string()),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
            ),
        ],
    )
}

fn disabled_choice(title: &str, detail: &str) -> impl Bundle {
    (
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::FlexStart,
            row_gap: px(2),
            padding: UiRect::axes(px(14), px(10)),
            margin: UiRect::vertical(px(3)),
            border: UiRect::left(px(3)),
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.08, 0.09, 0.11, 0.90)),
        BorderColor::all(Color::srgba(0.85, 0.35, 0.35, 0.55)),
        children![
            (
                Text::new(crate::ui::font_safe_text(title)),
                TextFont::from_font_size(17.0),
                TextColor(TEXT_DIM),
            ),
            (
                Text::new(detail.to_string()),
                TextFont::from_font_size(13.0),
                TextColor(ERROR_TEXT),
            ),
        ],
    )
}

/// The main-menu work surface used by every screen below the landing page.
pub(crate) fn menu_panel_shell(
    commands: &mut Commands,
    root: impl Bundle,
    title: &str,
    subtitle: &str,
    body: impl FnOnce(&mut ChildSpawnerCommands),
) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                padding: UiRect::left(vw(4)),
                ..default()
            },
            BackgroundColor(MENU_SCRIM),
            root,
        ))
        .with_children(|screen| {
            screen
                .spawn((
                    Node {
                        width: vw(52),
                        min_width: px(480),
                        max_width: px(760),
                        max_height: vh(92),
                        padding: UiRect::all(px(30)),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(10),
                        border: UiRect {
                            left: px(3),
                            right: px(1),
                            top: px(1),
                            bottom: px(1),
                        },
                        border_radius: BorderRadius::right(px(8)),
                        ..default()
                    },
                    BackgroundColor(MENU_RAIL_BG),
                    BorderColor::all(Color::srgba(0.30, 0.72, 0.92, 0.46)),
                ))
                .with_children(|panel| {
                    panel.spawn((
                        Text::new(crate::ui::font_safe_text(title)),
                        TextFont::from_font_size(30.0),
                        TextColor(TEXT),
                    ));
                    panel.spawn(label(subtitle, 14.0, TEXT_DIM));
                    panel.spawn((
                        Node {
                            width: percent(100),
                            height: px(2),
                            margin: UiRect::vertical(px(3)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.30, 0.72, 0.92, 0.38)),
                    ));
                    body(panel);
                });
        });
}

/// The frame every screen shares: title, subtitle, and a column of controls.
///
/// `root` is whatever marks the screen for teardown — [`MenuRoot`] here, and
/// its own marker for the in-game pause menu, which reuses this shell so the
/// two never drift apart visually.
pub(crate) fn menu_shell(
    commands: &mut Commands,
    root: impl Bundle,
    title: &str,
    subtitle: &str,
    body: impl FnOnce(&mut ChildSpawnerCommands),
) {
    commands
        .spawn((
            NavigationScope(100),
            GlobalZIndex(100),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(PANEL_BG),
            root,
        ))
        .with_children(|screen| {
            screen
                .spawn((
                    Node {
                        width: px(520),
                        max_width: percent(96),
                        max_height: percent(92),
                        overflow: Overflow::scroll_y(),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(24)),
                        row_gap: px(10),
                        ..default()
                    },
                    crate::ui::ScrollPane,
                    ScrollPosition::default(),
                ))
                .with_children(|panel| {
                    panel.spawn(heading(title));
                    panel.spawn(label(subtitle, 14.0, TEXT_DIM));
                    // A thin rule between the subtitle and the body, so the
                    // title block reads as its own group rather than just the
                    // first two rows of the same list as everything under it.
                    panel.spawn((
                        Node {
                            width: percent(100),
                            height: px(1),
                            margin: UiRect::vertical(px(2)),
                            ..default()
                        },
                        BackgroundColor(SECTION_BG),
                    ));
                    body(panel);
                });
        });
}

/// A full-width button with a line of explanation under it.
///
/// Wider and taller than a panel button because this is the one screen the
/// player uses with a free cursor and no hurry.
///
/// Generic over the action for the same reason [`menu_shell`] is generic over
/// its root: the pause menu wants exactly this button with an action type of
/// its own, and two copies would drift.
pub(crate) fn choice<A: Component>(
    title: impl Into<String>,
    detail: &str,
    action: A,
) -> impl Bundle {
    (
        Button,
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::FlexStart,
            row_gap: px(2),
            padding: UiRect::axes(px(14), px(10)),
            margin: UiRect::vertical(px(3)),
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BackgroundColor(BUTTON_IDLE),
        action,
        children![
            (
                Text::new(title.into()),
                TextFont::from_font_size(17.0),
                TextColor(TEXT),
            ),
            (
                Text::new(detail.to_string()),
                TextFont::from_font_size(13.0),
                TextColor(TEXT_DIM),
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use bevy::state::app::StatesPlugin;
    use bevy_steamworks::LobbyType;

    use super::*;

    #[test]
    fn entering_play_retires_the_connection_menu_and_its_controls() {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .init_state::<MenuScreen>()
            .init_resource::<ConnectError>()
            .insert_resource(LaunchMode::Join("127.0.0.1:5000".parse().unwrap()))
            .add_systems(OnEnter(AppState::Connecting), open_connecting)
            .add_systems(OnEnter(MenuScreen::Connecting), show_connecting_screen)
            .add_systems(OnExit(MenuScreen::Connecting), clear_screen)
            .add_systems(
                OnEnter(AppState::Playing),
                (hide_menu, clear_screen).chain(),
            );
        app.update();
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Connecting);
        app.update();
        app.update();
        assert_eq!(
            *app.world().resource::<State<MenuScreen>>().get(),
            MenuScreen::Connecting
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<MenuRoot>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<Button>>()
                .iter(app.world())
                .count(),
            1
        );
        // Same state transition as an accepted network handshake, without a
        // menu button explicitly setting MenuScreen::Hidden.
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Playing);
        app.update();
        app.update();
        assert_eq!(
            *app.world().resource::<State<MenuScreen>>().get(),
            MenuScreen::Hidden
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<MenuRoot>>()
                .iter(app.world())
                .count(),
            0
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<Button>>()
                .iter(app.world())
                .count(),
            0
        );
    }

    /// Moving the mouse hides the focus ring; navigating brings it back.
    ///
    /// Both the ring and the hover tooltip read `InputFocusVisible`. It used
    /// to be hardcoded `true`, which left a ring and a bubble stuck on the
    /// first button of every freshly-opened panel with nothing hovering it.
    #[test]
    fn the_focus_ring_follows_the_last_device_the_player_used() {
        let mut app = App::new();
        app.init_resource::<bevy::input::mouse::AccumulatedMouseMotion>()
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(InputFocusVisible(false))
            .add_systems(Update, track_focus_visibility);

        // A navigation key shows it.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ArrowDown);
        app.update();
        assert!(app.world().resource::<InputFocusVisible>().0);

        // It stays shown while nothing at all happens - a ring must not
        // flicker off just because the player stopped to read.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
        app.update();
        assert!(app.world().resource::<InputFocusVisible>().0);

        // Moving the mouse hides it.
        app.world_mut()
            .resource_mut::<bevy::input::mouse::AccumulatedMouseMotion>()
            .delta = Vec2::new(4.0, 0.0);
        app.update();
        assert!(!app.world().resource::<InputFocusVisible>().0);

        // And a key pressed on the same frame as a jostled mouse wins, so a
        // stick nudge that shakes the desk does not hide the ring it moved.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ArrowUp);
        app.update();
        assert!(app.world().resource::<InputFocusVisible>().0);
    }

    #[test]
    fn navigation_scopes_skip_hidden_disabled_and_restore_parent_focus() {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<MenuScreen>()
            .init_resource::<settings::PauseScreen>()
            .init_resource::<settings::Paused>()
            .init_resource::<NavigationState>()
            .init_resource::<InputFocus>()
            .add_systems(Update, prepare_menu_navigation);
        let panel = app
            .world_mut()
            .spawn((
                Node::default(),
                NavigationScope(30),
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let first = app
            .world_mut()
            .spawn((Button, ChildOf(panel), InheritedVisibility::VISIBLE))
            .id();
        let second = app
            .world_mut()
            .spawn((Button, ChildOf(panel), InheritedVisibility::VISIBLE))
            .id();
        app.world_mut().spawn((
            Button,
            ChildOf(panel),
            crate::ui::ButtonTone::Disabled,
            InheritedVisibility::VISIBLE,
        ));
        app.world_mut().spawn((
            Button,
            ChildOf(panel),
            Visibility::Hidden,
            InheritedVisibility::VISIBLE,
        ));
        app.update();
        assert_eq!(app.world().resource::<NavigationState>().eligible.len(), 2);
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(second, FocusCause::Navigated);
        app.update();
        let modal = app
            .world_mut()
            .spawn((
                Node::default(),
                NavigationScope(200),
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let confirm = app
            .world_mut()
            .spawn((Button, ChildOf(modal), InheritedVisibility::VISIBLE))
            .id();
        app.update();
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(confirm));
        assert!(!app
            .world()
            .resource::<NavigationState>()
            .eligible
            .contains(&first));
        app.world_mut().entity_mut(modal).despawn();
        app.update();
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(second));
        app.world_mut().entity_mut(second).despawn();
        app.update();
        assert_eq!(app.world().resource::<InputFocus>().get(), Some(first));
    }

    /// The menu's decision-making without a window, a camera or a renderer.
    ///
    /// Deliberately not exercising the two paths that touch the disk — writing
    /// into the player's real `saves/` from a test run is the trap
    /// `ProgressPlugin` was split out to avoid. Everything up to the write is
    /// here; `saves` covers the layout itself.
    fn menu_app() -> App {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .init_state::<MenuScreen>()
            .init_resource::<PendingMode>()
            .init_resource::<PendingDelete>()
            .init_resource::<PendingRename>()
            .init_resource::<PendingNewCareer>()
            .init_resource::<FeedbackPrompt>()
            .init_resource::<LaunchMode>()
            .init_resource::<ConnectError>()
            .init_resource::<MenuReturn>()
            .init_resource::<Settings>()
            .init_resource::<crate::net::lobby::LobbyIntent>()
            // A fresh identity no save on disk has a look for, so opening any
            // save always passes through the creator.
            .init_resource::<crate::net::LocalAccount>()
            .init_resource::<crate::player::ChosenLook>()
            .add_message::<AppExit>()
            .add_message::<ConnectFailed>()
            .add_systems(OnEnter(AppState::Lobby), open_lobby)
            .add_systems(
                Update,
                (
                    handle_menu_clicks,
                    character::handle_creator_clicks
                        .run_if(resource_exists::<character::Creator>),
                    handle_connect_failure,
                )
                    .chain(),
            );
        app
    }

    /// Finishes the character creator with whatever look it rolled.
    fn finish_look(app: &mut App) {
        assert_eq!(screen(app), MenuScreen::CharacterCreator);
        click(app, character::CreatorAction::Done);
    }

    /// Clicks a button, the way the UI would.
    ///
    /// `Interaction` counts as changed the frame it is spawned, which is what
    /// `handle_menu_clicks` filters on. Twice, because `StateTransition` runs
    /// before `Update`: a state set while handling the click is not the current
    /// state until the following frame.
    fn click(app: &mut App, action: impl Component) {
        app.world_mut().spawn((Interaction::Pressed, action));
        app.update();
        app.update();
    }

    fn screen(app: &App) -> MenuScreen {
        *app.world().resource::<State<MenuScreen>>().get()
    }

    fn state(app: &App) -> AppState {
        *app.world().resource::<State<AppState>>().get()
    }

    #[test]
    fn leaving_first_training_restores_the_invite_only_after_entering_the_menu() {
        let mut app = menu_app();
        let join = LaunchMode::Join("127.0.0.1:5327".parse().unwrap());
        app.add_systems(OnEnter(AppState::MainMenu), open_menu);
        app.insert_resource(crate::tutorial::first_run::JoinAfterTraining(join));
        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::Singleplayer
        );
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::MainMenu);
        app.update();
        assert_eq!(*app.world().resource::<LaunchMode>(), join);
        assert!(!app
            .world()
            .contains_resource::<crate::tutorial::first_run::JoinAfterTraining>());
        app.update();
        assert_eq!(state(&app), AppState::Connecting);
        assert!(!app.world().contains_resource::<SaveSlot>());
    }

    #[test]
    fn the_menu_can_resume_an_invite_after_quitting_training_normally() {
        let mut app = menu_app();
        let join = LaunchMode::Join("127.0.0.1:5327".parse().unwrap());
        app.insert_resource(crate::tutorial::first_run::DeferredJoin(join));
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::MainMenu);
        app.update();
        click(&mut app, MenuAction::JoinDeferredInvite);
        assert_eq!(*app.world().resource::<LaunchMode>(), join);
        assert_eq!(state(&app), AppState::Connecting);
        assert!(!app
            .world()
            .contains_resource::<crate::tutorial::first_run::DeferredJoin>());
    }

    /// Types a line, one keypress per character.

    #[test]
    fn host_and_solo_both_lead_to_the_same_save_screen() {
        // The whole point of separating the two questions: a career is a
        // career, and how many people are working it is a different decision.
        for (chosen, expected) in [
            (MenuAction::ChooseSolo, LaunchMode::Singleplayer),
            (MenuAction::ChooseHost, LaunchMode::HostSteam),
        ] {
            let mut app = menu_app();
            app.world_mut()
                .resource_mut::<NextState<MenuScreen>>()
                .set(MenuScreen::Mode);
            app.update();

            click(&mut app, chosen);
            assert_eq!(screen(&app), MenuScreen::Save);
            assert_eq!(
                *app.world().resource::<LaunchMode>(),
                LaunchMode::Singleplayer,
                "picking a mode must not commit to it until a save is chosen"
            );
            assert_eq!(app.world().resource::<PendingMode>().0, expected);
        }
    }

    #[test]
    fn a_save_started_solo_can_be_hosted() {
        // The requirement in one test: the same slot, opened in either mode,
        // and nothing about the save itself decides which.
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseHost);
        click(&mut app, MenuAction::LoadSave("Chemist".into()));
        finish_look(&mut app);

        // The lobby, not the lab: a Steam host gathers a crew first, and
        // `drive_host_countdown` is what finally opens the lab.
        assert_eq!(state(&app), AppState::Lobby);
        assert_eq!(*app.world().resource::<LaunchMode>(), LaunchMode::HostSteam);
        assert_eq!(
            app.world().resource::<SaveSlot>().name(),
            "Chemist",
            "the lab both chemists work is the save the host picked"
        );
    }

    #[test]
    fn solo_still_goes_straight_to_the_lab() {
        // The lobby branch must not catch singleplayer: there is nobody to
        // gather, and a seat screen would be four empty chairs.
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::LoadSave("Chemist".into()));
        finish_look(&mut app);

        assert_eq!(state(&app), AppState::Playing);
        assert_eq!(screen(&app), MenuScreen::Hidden);
        assert_eq!(
            *app.world().resource::<LaunchMode>(),
            LaunchMode::Singleplayer
        );
    }

    #[test]
    fn choosing_visibility_creates_the_lobby_and_opens_the_seats() {
        use crate::net::lobby::{LobbyIntent, Visibility};

        // Two options that actually differ, and each one is what asks Steam
        // for a lobby — the click is the `create_lobby` call.
        for (visibility, expected) in [
            (Visibility::InviteOnly, LobbyType::Private),
            (Visibility::Friends, LobbyType::FriendsOnly),
        ] {
            let mut app = menu_app();
            click(&mut app, MenuAction::OpenLobby(visibility));

            assert_eq!(screen(&app), MenuScreen::Lobby, "{visibility:?}");
            let intent = app.world().resource::<LobbyIntent>();
            assert_eq!(
                intent.0,
                Some(LobbyCommand::Create(visibility)),
                "{visibility:?}: the click must record a create"
            );
            assert_eq!(
                visibility.lobby_type(),
                expected,
                "{visibility:?}: must map to the Steam type the copy promises"
            );
        }
    }

    #[test]
    fn every_lobby_button_records_an_intent_rather_than_calling_steam() {
        use crate::net::lobby::LobbyIntent;

        // `handle_menu_clicks` has no `Res<steam::Client>` and must never grow
        // one — every menu test here runs with no Steam in the world at all.
        // Each button's whole job is to leave an intent behind.
        for (action, expected) in [
            (MenuAction::ToggleReady, LobbyCommand::ToggleReady),
            (MenuAction::Launch, LobbyCommand::Launch),
            (MenuAction::CancelLaunch, LobbyCommand::CancelLaunch),
            (MenuAction::CloseSlot, LobbyCommand::CloseSlot),
            (MenuAction::OpenSlot, LobbyCommand::OpenSlot),
            (MenuAction::InviteFriend, LobbyCommand::Invite),
            (MenuAction::LeaveLobby, LobbyCommand::Leave),
        ] {
            let mut app = menu_app();
            click(&mut app, action.clone());
            assert_eq!(
                app.world().resource::<LobbyIntent>().0,
                Some(expected),
                "{expected:?} must be recorded for the system that has Steam"
            );
        }
    }

    #[test]
    fn leaving_the_lobby_returns_to_multiplayer() {
        let mut app = menu_app();
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Lobby);
        app.update();

        click(&mut app, MenuAction::LeaveLobby);

        assert_eq!(state(&app), AppState::MainMenu);
        assert_eq!(
            app.world().resource::<MenuReturn>().0,
            Some(MenuScreen::Multiplayer),
            "leaving a lobby lands where hosting started, not the landing page"
        );
    }

    // -- campaigns ---------------------------------------------------------

    #[test]
    fn an_ordinary_new_save_never_names_its_antagonist() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        click(&mut app, MenuAction::ConfirmNewCareer);
        finish_look(&mut app);

        assert_eq!(state(&app), AppState::Playing);
        assert!(
            app.world().get_resource::<CampaignChoice>().is_none(),
            "the menu must not decide, or the whole reveal is spoiled before the lab loads"
        );
    }

    #[test]
    fn a_new_career_uses_the_name_entered_before_starting() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        assert_eq!(screen(&app), MenuScreen::NameCareer);
        let name = format!("Menu Career {}", std::process::id());
        app.world_mut().resource_mut::<PendingNewCareer>().draft = name.clone();
        click(&mut app, MenuAction::ConfirmNewCareer);
        assert!(
            app.world().get_resource::<SaveSlot>().is_none(),
            "nothing opens until the chemist has a look"
        );
        finish_look(&mut app);

        assert_eq!(state(&app), AppState::Playing);
        assert_eq!(app.world().resource::<SaveSlot>().name(), name);
        let built = app.world().resource::<character::Creator>().look;
        assert_eq!(
            app.world().resource::<crate::player::ChosenLook>().0,
            Some(built),
            "the look built is the one the chemist will wear"
        );
    }

    #[test]
    fn a_hosted_new_career_builds_a_look_before_the_lobby() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseHost);
        click(&mut app, MenuAction::NewSave);
        click(&mut app, MenuAction::ConfirmNewCareer);
        assert_ne!(state(&app), AppState::Lobby);
        finish_look(&mut app);
        assert_eq!(state(&app), AppState::Lobby);
        assert!(app.world().resource::<crate::player::ChosenLook>().0.is_some());
    }

    #[test]
    fn backing_out_of_the_creator_keeps_the_typed_name() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        app.world_mut().resource_mut::<PendingNewCareer>().draft = "Kept name".into();
        click(&mut app, MenuAction::ConfirmNewCareer);
        assert_eq!(screen(&app), MenuScreen::CharacterCreator);
        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::NameCareer);
        assert_eq!(app.world().resource::<PendingNewCareer>().draft, "Kept name");
        assert!(app.world().get_resource::<SaveSlot>().is_none());
    }

    #[test]
    fn a_save_with_no_look_for_this_chemist_opens_the_creator_and_back_returns_to_the_list() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::LoadSave("Chemist".into()));
        assert_eq!(screen(&app), MenuScreen::CharacterCreator);
        assert!(app.world().get_resource::<SaveSlot>().is_none());
        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Save);
    }

    #[test]
    fn creator_choices_change_the_look_and_human_keeps_its_gender() {
        use crate::crew::appearance::CrewSpecies;
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        click(&mut app, MenuAction::ConfirmNewCareer);
        let look = |app: &App| app.world().resource::<character::Creator>().look;
        click(&mut app, character::CreatorAction::Gender(CrewSpecies::HumanFeminine));
        click(&mut app, character::CreatorAction::HairStyle(3));
        click(&mut app, character::CreatorAction::HairColor(6));
        click(&mut app, character::CreatorAction::Species(CrewSpecies::HumanMasculine));
        assert_eq!(look(&app).species, CrewSpecies::HumanFeminine);
        assert_eq!((look(&app).hair_style, look(&app).hair_color), (3, 6));
        click(&mut app, character::CreatorAction::Species(CrewSpecies::Veil));
        click(&mut app, character::CreatorAction::Skin(5));
        assert_eq!((look(&app).species, look(&app).skin_tone), (CrewSpecies::Veil, 5));
    }

    /// A guest whose host's save has no look for them builds one before the
    /// crew screen, and backing out leaves the lobby.
    #[test]
    fn a_guest_without_a_saved_look_builds_one_before_taking_a_seat() {
        use crate::net::steam::{JoinedLobby, NeedsLook};
        use bevy_steamworks::LobbyId;
        for finish in [true, false] {
            let mut app = menu_app();
            app.insert_resource(JoinedLobby(LobbyId::from_raw(1)))
                .insert_resource(NeedsLook);
            app.world_mut()
                .resource_mut::<NextState<AppState>>()
                .set(AppState::Lobby);
            app.update();
            app.update();
            assert_eq!(screen(&app), MenuScreen::CharacterCreator);
            if finish {
                finish_look(&mut app);
                assert_eq!(screen(&app), MenuScreen::Lobby);
                assert!(app.world().get_resource::<NeedsLook>().is_none());
                assert!(app.world().resource::<crate::player::ChosenLook>().0.is_some());
            } else {
                click(&mut app, MenuAction::Back);
                assert_eq!(state(&app), AppState::MainMenu);
                assert_eq!(
                    app.world().resource::<crate::net::lobby::LobbyIntent>().0,
                    Some(LobbyCommand::Leave)
                );
            }
        }
    }

    #[test]
    fn a_guest_the_save_already_knows_goes_straight_to_the_seats() {
        use crate::net::steam::JoinedLobby;
        use bevy_steamworks::LobbyId;
        let mut app = menu_app();
        app.insert_resource(JoinedLobby(LobbyId::from_raw(1)));
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Lobby);
        app.update();
        app.update();
        assert_eq!(screen(&app), MenuScreen::Lobby);
    }

    #[test]
    fn an_invalid_new_career_name_keeps_the_editor_open() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        app.world_mut().resource_mut::<PendingNewCareer>().draft = "../escape".into();
        click(&mut app, MenuAction::ConfirmNewCareer);

        assert_eq!(screen(&app), MenuScreen::NameCareer);
        assert!(app.world().get_resource::<SaveSlot>().is_none());
        assert!(app.world().resource::<PendingNewCareer>().error.is_some());
    }

    #[test]
    fn backing_out_of_name_entry_returns_to_the_save_list() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::NewSave);
        assert_eq!(screen(&app), MenuScreen::NameCareer);
        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Save);
        assert!(app.world().get_resource::<SaveSlot>().is_none());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn every_debug_antagonist_choice_starts_an_ordinary_chemist_campaign() {
        for antag in AntagId::ALL {
            let mut app = menu_app();
            click(&mut app, MenuAction::ChooseSolo);
            click(&mut app, MenuAction::NewTestChemistRun(antag));
            click(&mut app, MenuAction::ConfirmNewCareer);
            finish_look(&mut app);

            assert_eq!(state(&app), AppState::Playing);
            let choice = app.world().resource::<CampaignChoice>();
            assert_eq!(choice.antag, Some(antag));
            assert_eq!(choice.with, None);
        }

        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(
            &mut app,
            MenuAction::NewTestOverlapRun(AntagId::Cult, AntagId::Blob),
        );
        click(&mut app, MenuAction::ConfirmNewCareer);
        finish_look(&mut app);
        let choice = app.world().resource::<CampaignChoice>();
        assert_eq!(
            (choice.antag, choice.with),
            (Some(AntagId::Cult), Some(AntagId::Blob))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_picker_is_separate_from_antagonist_mode_unlocks() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseHost);
        click(&mut app, MenuAction::NewAntagonistTestSave);
        assert_eq!(screen(&app), MenuScreen::AntagonistTest);

        click(&mut app, MenuAction::NewTestChemistRun(AntagId::Cult));
        click(&mut app, MenuAction::ConfirmNewCareer);
        finish_look(&mut app);
        assert_eq!(*app.world().resource::<LaunchMode>(), LaunchMode::HostSteam);
        assert_eq!(
            app.world().resource::<CampaignChoice>().antag,
            Some(AntagId::Cult)
        );
    }

    #[test]
    fn loading_a_save_never_forces_a_campaign_over_the_one_it_has() {
        let mut app = menu_app();
        click(&mut app, MenuAction::ChooseSolo);
        click(&mut app, MenuAction::LoadSave("Chemist".into()));

        assert!(
            app.world().get_resource::<CampaignChoice>().is_none(),
            "a loaded save's own arc must survive being loaded"
        );
    }

    /// Starts a LAN dial the way `--join` does, since the menu no longer can.
    ///
    /// The address screen is gone: a player reaches a lab through a Steam
    /// invite, and `LaunchMode::Join` is development-only now. The tests below
    /// still need a dial in flight to cancel or fail, so they set it directly.
    fn start_lan_dial(app: &mut App) {
        *app.world_mut().resource_mut::<LaunchMode>() =
            LaunchMode::Join("192.168.1.40:5327".parse().unwrap());
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Connecting);
        app.update();
    }

    #[test]
    fn cancel_drops_the_attempt_and_returns_to_multiplayer() {
        // The escape hatch that did not exist before this feature: a doomed
        // or just slow handshake used to have no way out but force-quitting.
        let mut app = menu_app();
        start_lan_dial(&mut app);
        assert_eq!(state(&app), AppState::Connecting);

        click(&mut app, MenuAction::Cancel);
        assert_eq!(state(&app), AppState::MainMenu);
        assert_eq!(
            app.world().resource::<MenuReturn>().0,
            Some(MenuScreen::Multiplayer)
        );
    }

    #[test]
    fn every_failure_bounces_to_the_multiplayer_screen() {
        // Without this, a failed or timed-out handshake has nothing watching
        // it: the whole point of `ConnectFailed` is that `Connecting` never
        // just hangs with no way for the player to find out why.
        //
        // One target for both transports, because `Multiplayer` is the only
        // screen a human joins from now. A Steam failure used to land on the
        // address-typing screen, which was never where the invite came from.
        for mode in [
            LaunchMode::Join("192.168.1.40:5327".parse().unwrap()),
            LaunchMode::JoinSteam(crate::net::steam::LobbyId::from_raw(42)),
        ] {
            let mut app = menu_app();
            *app.world_mut().resource_mut::<LaunchMode>() = mode;
            app.world_mut()
                .resource_mut::<NextState<AppState>>()
                .set(AppState::Connecting);
            app.update();
            assert_eq!(state(&app), AppState::Connecting);

            app.world_mut().write_message(ConnectFailed {
                reason: "could not reach the host".to_string(),
            });
            app.update();
            app.update();

            assert_eq!(state(&app), AppState::MainMenu);
            assert_eq!(
                app.world().resource::<ConnectError>().0.as_deref(),
                Some("could not reach the host"),
                "{mode:?}: the reason must survive the bounce"
            );
            assert_eq!(
                app.world().resource::<MenuReturn>().0,
                Some(MenuScreen::Multiplayer),
                "{mode:?}: there is one failure surface, and it is Multiplayer"
            );
        }
    }

    #[test]
    fn acknowledging_a_failure_clears_it() {
        // The card is a modal the player dismisses, not a line of red text
        // that lingers behind the next screen.
        let mut app = menu_app();
        app.world_mut().resource_mut::<ConnectError>().0 = Some("the lobby is full".to_string());

        click(&mut app, MenuAction::DismissConnectError);

        assert!(
            app.world().resource::<ConnectError>().0.is_none(),
            "dismissing must clear the reason so the card stops being drawn"
        );
    }

    #[test]
    fn the_feedback_button_warns_before_leaving() {
        // The whole point of the button: one click must arm a warning and
        // nothing else, so no stray press throws a fullscreen player out to a
        // web page. Cancelling has to put it back, or the warning becomes a
        // trap with only one way out.
        let mut app = menu_app();
        app.world_mut()
            .resource_mut::<NextState<MenuScreen>>()
            .set(MenuScreen::Mode);
        app.update();
        assert!(!app.world().resource::<FeedbackPrompt>().0);

        click(&mut app, MenuAction::RequestFeedback);
        assert!(
            app.world().resource::<FeedbackPrompt>().0,
            "the button must arm the warning rather than open the form"
        );
        assert_eq!(
            screen(&app),
            MenuScreen::Mode,
            "the warning is a card on the landing page, not a screen change"
        );

        click(&mut app, MenuAction::CancelFeedback);
        assert!(
            !app.world().resource::<FeedbackPrompt>().0,
            "cancelling must clear the warning so the card stops being drawn"
        );
    }

    #[test]
    fn no_menu_action_reaches_the_lan_transport() {
        // Multiplayer is Steam-only from the menu. The LAN transport survives
        // behind `--host`/`--join` as test scaffolding (see `LaunchMode::Host`),
        // and nothing a player can click may reach it. `MenuAction` is a closed
        // set, so walking every variant is exhaustive — this fails the moment
        // someone adds a `Connect`-like action back.
        let actions = [
            MenuAction::ChooseHost,
            MenuAction::ChooseSolo,
            MenuAction::OpenMultiplayer,
            MenuAction::NewSave,
            MenuAction::ConfirmNewCareer,
            MenuAction::LoadSave("slot-1".to_string()),
            MenuAction::OpenLobby(crate::net::lobby::Visibility::InviteOnly),
            MenuAction::OpenLobby(crate::net::lobby::Visibility::Friends),
            MenuAction::ToggleReady,
            MenuAction::Launch,
            MenuAction::CancelLaunch,
            MenuAction::CloseSlot,
            MenuAction::OpenSlot,
            MenuAction::InviteFriend,
            MenuAction::LeaveLobby,
            MenuAction::DismissConnectError,
            MenuAction::Cancel,
            MenuAction::Back,
            MenuAction::OpenTraining,
            MenuAction::OpenSettings,
            MenuAction::OpenControls,
            MenuAction::OpenCredits,
            MenuAction::RestoreDefaults,
            MenuAction::RestoreBindings,
            MenuAction::RequestDeleteSave("slot-1".to_string()),
            MenuAction::CancelDeleteSave,
            MenuAction::RequestRenameSave("slot-1".to_string()),
            MenuAction::CancelRenameSave,
            MenuAction::RequestFeedback,
            MenuAction::CancelFeedback,
            // `ConfirmFeedback` is deliberately absent: clicking it launches a
            // real browser. `the_feedback_button_warns_before_leaving` covers
            // the arming half, which is the half a player can reach by accident.
        ];
        for action in actions {
            let mut app = menu_app();
            click(&mut app, action.clone());
            let mode = *app.world().resource::<LaunchMode>();
            assert!(
                !matches!(mode, LaunchMode::Host | LaunchMode::Join(_)),
                "a menu click set {mode:?} — the LAN transport must stay unreachable \
                 from the menu"
            );
        }
    }

    // -- settings, reached before a save is ever chosen --------------------

    #[test]
    fn landing_routes_multiplayer_and_credits_to_their_own_screens() {
        let mut app = menu_app();
        click(&mut app, MenuAction::OpenMultiplayer);
        assert_eq!(screen(&app), MenuScreen::Multiplayer);

        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Mode);

        click(&mut app, MenuAction::OpenCredits);
        assert_eq!(screen(&app), MenuScreen::Credits);
    }

    #[test]
    fn a_host_backtracks_to_multiplayer_not_the_landing_page() {
        let mut app = menu_app();
        click(&mut app, MenuAction::OpenMultiplayer);
        click(&mut app, MenuAction::ChooseHost);
        assert_eq!(screen(&app), MenuScreen::Save);

        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Multiplayer);
    }

    #[test]
    fn credits_are_derived_from_third_party_attribution_only() {
        let credits = credits_text();
        assert!(credits.contains("SOUND EFFECTS - SOURCED FROM TGSTATION"));
        assert!(credits.contains("CODE - VENDORED DEPENDENCY"));
        assert!(!credits.contains("ARTWORK AND MODELS - ORIGINAL WORK"));
        assert!(credits.contains("Freesound 203281 (https://freesound.org"));
    }

    #[test]
    fn settings_is_reachable_from_the_mode_screen() {
        let mut app = menu_app();
        app.world_mut()
            .resource_mut::<NextState<MenuScreen>>()
            .set(MenuScreen::Mode);
        app.update();

        click(&mut app, MenuAction::OpenSettings);
        assert_eq!(screen(&app), MenuScreen::Settings);
    }

    #[test]
    fn controls_is_reachable_from_the_settings_screen() {
        let mut app = menu_app();
        click(&mut app, MenuAction::OpenSettings);
        assert_eq!(screen(&app), MenuScreen::Settings);

        click(&mut app, MenuAction::OpenControls);
        assert_eq!(screen(&app), MenuScreen::Controls);
    }

    #[test]
    fn back_from_controls_returns_to_settings_not_all_the_way_out() {
        let mut app = menu_app();
        click(&mut app, MenuAction::OpenSettings);
        click(&mut app, MenuAction::OpenControls);

        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Settings);
    }

    #[test]
    fn back_from_settings_returns_to_mode() {
        let mut app = menu_app();
        click(&mut app, MenuAction::OpenSettings);

        click(&mut app, MenuAction::Back);
        assert_eq!(screen(&app), MenuScreen::Mode);
    }

    #[test]
    fn restoring_defaults_and_restoring_bindings_leave_each_other_untouched() {
        let mut app = menu_app();
        app.world_mut().resource_mut::<Settings>().fov_degrees = 90.0;
        app.world_mut().resource_mut::<Settings>().bindings.forward = KeyCode::ArrowUp;

        click(&mut app, MenuAction::RestoreDefaults);
        let settings = app.world().resource::<Settings>();
        assert_eq!(settings.fov_degrees, Settings::default().fov_degrees);
        assert_eq!(
            settings.bindings.forward,
            KeyCode::ArrowUp,
            "restoring the dials must not touch bindings"
        );

        click(&mut app, MenuAction::RestoreBindings);
        assert_eq!(
            app.world().resource::<Settings>().bindings.forward,
            Settings::default().bindings.forward
        );
    }

    // -- deleting a save -----------------------------------------------------
    //
    // Deliberately never exercises `MenuAction::ConfirmDeleteSave`: that arm
    // calls `SaveSlot::delete()` against the real `saves_root()`, exactly the
    // disk-touching trap `menu_app`'s own doc comment above says this harness
    // stays clear of. Only the pure `PendingDelete` state transitions are
    // covered here.

    #[test]
    fn requesting_a_delete_arms_the_confirmation() {
        let mut app = menu_app();
        click(&mut app, MenuAction::RequestDeleteSave("Chemist".into()));
        assert_eq!(
            app.world().resource::<PendingDelete>().0.as_deref(),
            Some("Chemist")
        );
    }

    #[test]
    fn cancelling_a_delete_request_clears_it() {
        let mut app = menu_app();
        click(&mut app, MenuAction::RequestDeleteSave("Chemist".into()));
        click(&mut app, MenuAction::CancelDeleteSave);
        assert_eq!(app.world().resource::<PendingDelete>().0, None);
    }

    #[test]
    fn rename_editor_starts_with_the_existing_name_and_can_cancel() {
        let mut app = menu_app();
        click(&mut app, MenuAction::RequestRenameSave("Chemist".into()));
        let rename = app.world().resource::<PendingRename>();
        assert_eq!(rename.source.as_deref(), Some("Chemist"));
        assert_eq!(rename.draft, "Chemist");

        click(&mut app, MenuAction::CancelRenameSave);
        assert!(app.world().resource::<PendingRename>().source.is_none());
    }
}
