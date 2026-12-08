//! One local input frame, sampled after live input and playtest injection.
//! Gameplay, UI and voice consume semantic actions rather than controller buttons.
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::interaction::InteractionMode;
use crate::player::LocalPlayer;
use crate::settings::{Bindings, Paused, Rebinding, Settings};
use crate::AppState;

pub(crate) mod presentation;
mod steam;
pub(crate) mod text_entry;
mod wheel;
#[cfg(test)]
pub(crate) use wheel::{install_design_preview, set_design_preview};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Action {
    Interact,
    Back,
    Inspect,
    Wheel,
    Book,
    Pause,
    Sprint,
    ProximityVoice,
    HandsetVoice,
    PackSlot1,
    PackSlot2,
    PackSlot3,
    PackSlot4,
    Crew,
    Label,
    Drop,
    Drink,
    Apply,
    Confirm,
    Up,
    Down,
    Left,
    Right,
    PreviousTab,
    NextTab,
    TextEntry,
    /// Use whatever is in the active hand. `Apply` is its keyboard alias.
    UseHand,
    /// Make the other hand the active one.
    SwitchHand,
    /// Use the active hand's item on the other hand's item.
    CombineHands,
    /// Toggle the recent-radio overlay.
    RadioLog,
    /// Held: the menu wheel. See [`HOLD_WHEELS`].
    MenuWheel,
    /// Held: the backpack wheel.
    PackWheel,
    Ping,
}

/// Wheels that stay open only while their key is held, and choose on release.
/// Their bits are exempt from the context-switch suppression below: opening
/// the wheel is itself a context switch, and suppressing the key that opened
/// it would read as an instant release.
const HOLD_WHEELS: u64 = Action::MenuWheel.bit() | Action::PackWheel.bit();
/// Push-to-talk is exempt too: it is allowed in both Roaming and Panels, so
/// opening a machine mid-sentence switches context under a key still held on
/// purpose — suppressing it cut the voice off until a fresh press.
const HOLD_VOICE: u64 = Action::ProximityVoice.bit() | Action::HandsetVoice.bit();
impl Action {
    pub const ALL: [Self; 33] = [
        Self::Interact,
        Self::Back,
        Self::Inspect,
        Self::Wheel,
        Self::Book,
        Self::Pause,
        Self::Sprint,
        Self::ProximityVoice,
        Self::HandsetVoice,
        Self::PackSlot1,
        Self::PackSlot2,
        Self::PackSlot3,
        Self::PackSlot4,
        Self::Crew,
        Self::Label,
        Self::Drop,
        Self::Drink,
        Self::Apply,
        Self::Confirm,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::PreviousTab,
        Self::NextTab,
        Self::TextEntry,
        Self::UseHand,
        Self::SwitchHand,
        Self::CombineHands,
        Self::RadioLog,
        Self::MenuWheel,
        Self::PackWheel,
        Self::Ping,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Interact => "interact",
            Self::Back => "back",
            Self::Inspect => "inspect",
            Self::Wheel => "wheel",
            Self::Book => "book",
            Self::Pause => "pause",
            Self::Sprint => "sprint",
            Self::ProximityVoice => "proximity_voice",
            Self::HandsetVoice => "handset_voice",
            Self::PackSlot1 => "pack_slot_1",
            Self::PackSlot2 => "pack_slot_2",
            Self::PackSlot3 => "pack_slot_3",
            Self::PackSlot4 => "pack_slot_4",
            Self::Crew => "crew",
            Self::Label => "label",
            Self::Drop => "drop",
            Self::Drink => "drink",
            Self::Apply => "apply",
            Self::Confirm => "confirm",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::PreviousTab => "previous_tab",
            Self::NextTab => "next_tab",
            Self::TextEntry => "text_entry",
            Self::UseHand => "use_hand",
            Self::SwitchHand => "switch_hand",
            Self::CombineHands => "combine_hands",
            Self::RadioLog => "radio_log",
            Self::MenuWheel => "menu_wheel",
            Self::PackWheel => "pack_wheel",
            Self::Ping => "ping",
        }
    }
    const fn bit(self) -> u64 {
        1 << self as u8
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    #[default]
    Blocked,
    Roaming,
    Panels,
    Menu,
    Editing,
    Wheel,
    Rebinding,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControllerSource {
    #[default]
    None,
    Steam(u64),
    Bevy(Entity),
}

#[derive(Resource, Default)]
pub(crate) struct LocalInputFrame {
    pub movement: Vec2,
    pub mouse_displacement: Vec2,
    /// Steam absolute_mouse actions are already integrated by Steam, including
    /// stick rate conversion. Do not multiply these deltas by time again.
    pub controller_look_displacement: Vec2,
    /// Radians per second; unlike mouse displacement, scaled by frame time.
    pub look_rate: Vec2,
    pub navigation: Vec2,
    pub scroll: Vec2,
    pub context: Context,
    pub controller: ControllerSource,
    held: u64,
    pressed: u64,
    consumed: u64,
    suppressed_controller: u64,
    suppressed_keyboard: u64,
    previous_keyboard: u64,
    initialized: bool,
    controller_neutral_required: bool,
}
impl LocalInputFrame {
    pub fn held(&self, action: Action) -> bool {
        self.held & action.bit() != 0
    }
    pub fn pressed(&self, action: Action) -> bool {
        self.pressed & action.bit() != 0 && self.consumed & action.bit() == 0
    }
    pub fn take(&mut self, action: Action) -> bool {
        let active = self.pressed(action);
        if active {
            self.consumed |= action.bit();
        }
        active
    }
    pub fn consume_all(&mut self) {
        self.consumed = u64::MAX;
    }
    pub fn fully_consumed(&self) -> bool {
        self.consumed == u64::MAX
    }
    fn update_digital(&mut self, held: u64) {
        self.pressed = held & !self.held;
        self.held = held;
        self.consumed = 0;
    }
    #[cfg(test)]
    pub(crate) fn press_for_test(&mut self, action: Action) {
        self.update_digital(action.bit());
    }
}

/// Headless unit fixtures may omit the plugin; the live application always
/// consumes the semantic frame, including its context and activation ownership.
pub(crate) fn take_action(
    input: &mut Option<ResMut<LocalInputFrame>>,
    action: Action,
    legacy: bool,
) -> bool {
    input
        .as_deref_mut()
        .map_or(legacy, |input| input.take(action))
}

/// Text entry owns shortcuts while editing. The text adapter sets this before
/// sampling, including packaging and search fields that are not interaction modes.
#[derive(Resource, Default)]
pub(crate) struct TextInputActive(pub bool);
#[derive(Resource, Default)]
pub(crate) struct ActionWheelState {
    pub open: bool,
    pub selected: usize,
    confirmed: bool,
    repeat: f32,
    kind: wheel::WheelKind,
    /// The key or button holding the wheel open, for a hold wheel.
    hold: Option<Action>,
    /// Accumulated mouse travel from the wheel's centre.
    pointer: Vec2,
    /// The dot is on or close to a card. Off in the centre dead zone and in
    /// gaps between cards, so release without a target does nothing.
    aimed: bool,
}

impl ActionWheelState {
    /// A hold wheel aims with the mouse and keeps the cursor captured.
    pub(crate) fn follows_mouse(&self) -> bool {
        self.open && self.hold.is_some()
    }
}

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InputSet {
    TestInjection,
    TextFocus,
    Sample,
    TextActions,
    Overlays,
}

pub(crate) struct LocalInputPlugin;
impl Plugin for LocalInputPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LocalInputFrame>()
            .init_resource::<TextInputActive>()
            .init_resource::<ActionWheelState>()
            .init_resource::<steam::SteamInputBackend>()
            .configure_sets(
                PreUpdate,
                (
                    InputSet::TestInjection.after(bevy::input::InputSystems),
                    InputSet::TextFocus,
                    InputSet::Sample,
                    InputSet::TextActions,
                    InputSet::Overlays,
                )
                    .chain(),
            )
            .add_systems(PreUpdate, sample.in_set(InputSet::Sample));
        app.add_plugins((
            text_entry::TextEntryPlugin,
            wheel::WheelPlugin,
            presentation::InputPresentationPlugin,
        ));
    }
}

pub(crate) fn keyboard_movement(keys: &ButtonInput<KeyCode>, bindings: &Bindings) -> Vec2 {
    Vec2::new(
        u8::from(keys.pressed(bindings.right)) as f32
            - u8::from(keys.pressed(bindings.left)) as f32,
        u8::from(keys.pressed(bindings.back)) as f32
            - u8::from(keys.pressed(bindings.forward)) as f32,
    )
    .clamp_length_max(1.0)
}
fn deadzone(value: Vec2) -> Vec2 {
    let length = value.length();
    if !length.is_finite() || length <= 0.15 {
        Vec2::ZERO
    } else {
        value / length * ((length - 0.15) / 0.85).min(1.0)
    }
}
fn allowed(context: Context, action: Action) -> bool {
    if context == Context::Rebinding {
        return action == Action::Back;
    }
    match action {
        Action::Back | Action::Confirm => context != Context::Blocked,
        Action::Pause => !matches!(context, Context::Blocked | Context::Editing),
        Action::ProximityVoice | Action::HandsetVoice => {
            matches!(context, Context::Roaming | Context::Panels)
        }
        Action::Book | Action::Crew | Action::Inspect | Action::RadioLog => {
            matches!(context, Context::Roaming | Context::Panels)
        }
        Action::MenuWheel | Action::PackWheel => {
            matches!(context, Context::Roaming | Context::Wheel)
        }
        Action::Up | Action::Down | Action::Left | Action::Right => matches!(
            context,
            Context::Panels | Context::Menu | Context::Wheel | Context::Editing
        ),
        Action::PreviousTab | Action::NextTab => matches!(context, Context::Panels | Context::Menu),
        Action::TextEntry => context == Context::Editing,
        _ => context == Context::Roaming,
    }
}

#[allow(clippy::too_many_arguments)]
fn sample(
    keys: Res<ButtonInput<KeyCode>>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut mouse_wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    motion: Res<AccumulatedMouseMotion>,
    settings: Res<Settings>,
    paused: Res<Paused>,
    rebind: Res<Rebinding>,
    state: Res<State<AppState>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    gamepads: Query<(Entity, &Gamepad)>,
    editing: Res<TextInputActive>,
    wheel: Res<ActionWheelState>,
    client: Option<Res<bevy_steamworks::Client>>,
    mut backend: ResMut<steam::SteamInputBackend>,
    mut frame: ResMut<LocalInputFrame>,
) {
    let focused = windows.iter().all(|w| w.focused);
    let mode = modes.iter().next();
    let context = if !focused || backend.overlay_active() {
        Context::Blocked
    } else if rebind.is_armed() {
        Context::Rebinding
    } else if editing.0 || matches!(mode, Some(InteractionMode::Labelling(_))) {
        Context::Editing
    } else if wheel.open {
        Context::Wheel
    } else if paused.0 || *state.get() != AppState::Playing {
        Context::Menu
    } else if mode.is_some_and(InteractionMode::is_roaming) {
        Context::Roaming
    } else {
        Context::Panels
    };
    let mut controller = backend.poll(client.as_deref(), context);
    if controller.source == ControllerSource::None {
        // Keep the selected fallback controller until it disconnects.
        let selected = gamepads
            .iter()
            .find(|(id, _)| frame.controller == ControllerSource::Bevy(*id))
            .or_else(|| gamepads.iter().min_by_key(|(id, _)| id.to_bits()));
        if let Some((entity, pad)) = selected {
            controller = fallback(entity, pad, context);
        }
    }
    if frame.context != context || frame.controller != controller.source {
        frame.suppressed_controller |= controller.held & !(HOLD_WHEELS | HOLD_VOICE);
        frame.controller_neutral_required = true;
    }
    frame.suppressed_controller &= controller.held;
    controller.held &= !frame.suppressed_controller;
    if frame.controller_neutral_required {
        if controller.left == Vec2::ZERO && controller.right == Vec2::ZERO {
            frame.controller_neutral_required = false;
        }
        controller.left = Vec2::ZERO;
        controller.right = Vec2::ZERO;
        controller.look_delta = Vec2::ZERO;
    }
    let bind = &settings.bindings;
    let mut keyboard = 0;
    for (action, key) in [
        (Action::Interact, bind.interact),
        (Action::Inspect, bind.inspect),
        (Action::Book, bind.book),
        (Action::Sprint, bind.sprint),
        (Action::Crew, bind.social),
        (Action::Label, bind.label),
        (Action::Drop, bind.drop),
        (Action::Drink, bind.drink),
        (Action::Apply, bind.apply),
        (Action::ProximityVoice, bind.push_to_talk),
        (Action::HandsetVoice, bind.handset_talk),
        (Action::RadioLog, bind.radio_log),
        (Action::MenuWheel, bind.menu_wheel),
        (Action::PackWheel, bind.pack_wheel),
        (Action::Ping, bind.ping),
        (Action::PackSlot1, KeyCode::Digit1),
        (Action::PackSlot2, KeyCode::Digit2),
        (Action::PackSlot3, KeyCode::Digit3),
        (Action::PackSlot4, KeyCode::Digit4),
        (Action::Back, KeyCode::Escape),
        (Action::Confirm, KeyCode::Enter),
        (Action::Up, KeyCode::ArrowUp),
        (Action::Down, KeyCode::ArrowDown),
        (Action::Left, KeyCode::ArrowLeft),
        (Action::Right, KeyCode::ArrowRight),
    ] {
        if keys.pressed(key) {
            keyboard |= action.bit();
        }
    }
    if matches!(context, Context::Menu | Context::Panels) && keys.pressed(KeyCode::Space) {
        keyboard |= Action::Confirm.bit();
    }
    // Mouse joins the same bitmask every other input resolves through, so
    // `take_action` can arbitrate it and one click cannot be claimed twice.
    // Roaming only: while a panel is open the pointer belongs to the UI, and
    // the wheel is scrolling a list rather than switching hands.
    //
    // The wheel reader is drained unconditionally — an event that arrived
    // while a panel was open must not be delivered later as a hand switch.
    let scrolled = mouse_wheel
        .read()
        .any(|event| event.y != 0.0 || event.x != 0.0);
    if matches!(context, Context::Roaming) {
        if mouse_buttons.pressed(MouseButton::Middle) {
            keyboard |= Action::Ping.bit();
        }
        if mouse_buttons.pressed(MouseButton::Left) {
            keyboard |= Action::UseHand.bit();
        }
        if mouse_buttons.pressed(MouseButton::Right) {
            keyboard |= Action::CombineHands.bit();
        }
        if scrolled {
            keyboard |= Action::SwitchHand.bit();
        }
    }
    // Anything still held across a context switch waits for its release. Not
    // just what was held before: a panel never records the mouse, so the click
    // on a button that closes it (Accept) would otherwise arrive in roaming as
    // a fresh UseHand and punch the customer.
    if frame.initialized && frame.context != context {
        frame.suppressed_keyboard |= keyboard & !(HOLD_WHEELS | HOLD_VOICE);
    }
    frame.suppressed_keyboard &= keyboard;
    frame.previous_keyboard = keyboard;
    frame.initialized = true;
    let mut held = controller.held | (keyboard & !frame.suppressed_keyboard);
    for action in Action::ALL {
        if !allowed(context, action) {
            held &= !action.bit();
        }
    }
    if matches!(
        mode,
        Some(
            InteractionMode::OrderConversation(..)
                | InteractionMode::SecurityConversation
                | InteractionMode::AiConsole
        )
    ) {
        held &= !(Action::Book.bit() | Action::Crew.bit() | Action::Inspect.bit());
    }
    frame.update_digital(held);
    if frame.pressed(Action::Back) || frame.pressed(Action::Pause) {
        frame.consumed = !(Action::Back.bit() | Action::Pause.bit());
    }
    // A held wheel is a glance, not a stop: the chemist keeps walking while
    // choosing. The mouse goes to the wheel's pointer instead of the camera -
    // `wheel::wheel_input` takes it before anything turns the view.
    let walking =
        context == Context::Roaming || (context == Context::Wheel && wheel.follows_mouse());
    frame.movement = if walking {
        keyboard_movement(&keys, bind).clamp_length_max(1.0)
            + if context == Context::Roaming {
                controller.left
            } else {
                Vec2::ZERO
            }
    } else {
        Vec2::ZERO
    };
    frame.mouse_displacement = if matches!(context, Context::Roaming | Context::Wheel) {
        motion.delta
    } else {
        Vec2::ZERO
    };
    frame.controller_look_displacement = if context == Context::Roaming {
        controller.look_delta
    } else {
        Vec2::ZERO
    };
    frame.look_rate = if context == Context::Roaming {
        controller.right * 2.5
    } else {
        Vec2::ZERO
    };
    frame.navigation = if context == Context::Wheel && controller.left == Vec2::ZERO {
        // Either stick aims a wheel - the one held in for it is the natural one.
        controller.right
    } else if matches!(
        context,
        Context::Menu | Context::Panels | Context::Wheel | Context::Editing
    ) {
        controller.left
    } else {
        Vec2::ZERO
    };
    frame.scroll = if matches!(context, Context::Menu | Context::Panels) {
        controller.right
    } else {
        Vec2::ZERO
    };
    frame.context = context;
    frame.controller = controller.source;
}

#[derive(Default)]
struct ControllerFrame {
    source: ControllerSource,
    held: u64,
    left: Vec2,
    right: Vec2,
    look_delta: Vec2,
}
fn fallback(entity: Entity, pad: &Gamepad, context: Context) -> ControllerFrame {
    let roaming = context == Context::Roaming;
    let mut frame = ControllerFrame {
        source: ControllerSource::Bevy(entity),
        left: deadzone(Vec2::new(pad.left_stick().x, -pad.left_stick().y)),
        right: deadzone(Vec2::new(pad.right_stick().x, -pad.right_stick().y)),
        ..default()
    };
    for (button, action) in [
        (
            GamepadButton::South,
            if roaming {
                Action::Interact
            } else {
                Action::Confirm
            },
        ),
        (GamepadButton::East, Action::Back),
        (
            GamepadButton::West,
            if roaming {
                Action::Inspect
            } else {
                Action::TextEntry
            },
        ),
        (GamepadButton::North, Action::Wheel),
        (GamepadButton::Select, Action::Book),
        (GamepadButton::Start, Action::Pause),
        (GamepadButton::LeftThumb, Action::Sprint),
        (GamepadButton::RightThumb, Action::PackWheel),
        (GamepadButton::LeftTrigger2, Action::ProximityVoice),
        (GamepadButton::RightTrigger2, Action::HandsetVoice),
        (GamepadButton::LeftTrigger, Action::PreviousTab),
        (GamepadButton::RightTrigger, Action::NextTab),
        (
            GamepadButton::DPadUp,
            if roaming {
                Action::PackSlot1
            } else {
                Action::Up
            },
        ),
        (
            GamepadButton::DPadRight,
            if roaming {
                Action::PackSlot2
            } else {
                Action::Right
            },
        ),
        (
            GamepadButton::DPadDown,
            if roaming {
                Action::PackSlot3
            } else {
                Action::Down
            },
        ),
        (
            GamepadButton::DPadLeft,
            if roaming {
                Action::PackSlot4
            } else {
                Action::Left
            },
        ),
    ] {
        if pad.pressed(button) {
            frame.held |= action.bit();
        }
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roaming_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::input::InputPlugin,
            bevy::state::app::StatesPlugin,
        ))
        .insert_state(AppState::Playing)
        .init_resource::<Settings>()
        .init_resource::<Paused>()
        .init_resource::<Rebinding>()
        .add_plugins(LocalInputPlugin);
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming));
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.update();
        app
    }

    #[test]
    fn world_ping_uses_the_bound_key_and_middle_mouse() {
        let mut app = roaming_app();
        let key = app.world().resource::<Settings>().bindings.ping;
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Ping));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Middle);
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Ping));
    }

    /// The mouse has to reach the semantic bitmask, not just be read by the
    /// system that wants it.
    ///
    /// `take_action` ignores its `legacy` argument whenever `LocalInputFrame`
    /// exists — which is always, in the live game. A system reading
    /// `ButtonInput<MouseButton>` directly and passing the result as `legacy`
    /// therefore does nothing at all: the click is silently dropped. That is
    /// exactly how left-click and the scroll wheel shipped dead, and only
    /// `sample` populating these bits makes them work.
    #[test]
    fn left_click_and_the_wheel_reach_the_semantic_frame() {
        let mut app = roaming_app();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<LocalInputFrame>()
                .take(Action::UseHand),
            "left click must arrive as UseHand"
        );

        let mut app = roaming_app();
        app.world_mut()
            .write_message(bevy::input::mouse::MouseWheel {
                unit: bevy::input::mouse::MouseScrollUnit::Line,
                x: 0.0,
                y: 1.0,
                window: Entity::PLACEHOLDER,
                phase: bevy::input::touch::TouchPhase::Moved,
            });
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<LocalInputFrame>()
                .take(Action::SwitchHand),
            "a wheel tick must arrive as SwitchHand"
        );

        let mut app = roaming_app();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<LocalInputFrame>()
                .take(Action::CombineHands),
            "right click must arrive as CombineHands"
        );
    }

    #[test]
    fn bundled_steam_configs_keep_the_hand_actions_reachable() {
        let root = "release/steam-input";
        let actions = std::fs::read_to_string(format!("{root}/actions.vdf"))
            .expect("Steam Input action manifest should be readable");
        for action in [
            "apply",
            "use_hand",
            "switch_hand",
            "combine_hands",
            "menu_wheel",
            "pack_wheel",
            "ping",
        ] {
            assert!(
                actions.contains(&format!("\"{action}\" \"#{action}\"")),
                "action manifest is missing {action}"
            );
        }
        for kind in [
            "neptune",
            "xboxone",
            "xbox360",
            "ps4",
            "ps5",
            "switch_pro",
            "generic",
        ] {
            let text = std::fs::read_to_string(format!("{root}/{kind}.vdf"))
                .unwrap_or_else(|error| panic!("reading {kind} Steam config: {error}"));
            for action in ["switch_hand", "combine_hands"] {
                assert!(
                    text.contains(&format!("game_action Gameplay {action}")),
                    "{kind} has no direct binding for {action}"
                );
            }
            // A hold wheel opens into the Panels set; bound only in Gameplay,
            // the hold would read as released the frame the wheel appeared.
            for set in ["Gameplay", "Panels"] {
                assert!(
                    text.contains(&format!("game_action {set} pack_wheel")),
                    "{kind} does not bind pack_wheel in {set}"
                );
            }
            // Applying remains on the controller action wheel; declaring both
            // names lets Steam show a direct binding if the player adds one.
            for action in ["apply", "use_hand"] {
                assert!(
                    text.contains(&format!("\"{action}\" \"#{action}\"")),
                    "{kind} does not declare {action}"
                );
            }
        }
    }

    /// The pointer belongs to the UI while a panel is open: clicking a button
    /// must not also fire the item in your hand.
    #[test]
    fn the_mouse_does_not_act_through_an_open_panel() {
        let mut app = roaming_app();
        {
            let mut modes = app.world_mut().query::<&mut InteractionMode>();
            let mut mode = modes.single_mut(app.world_mut()).unwrap();
            *mode = InteractionMode::ReadingBook(None);
        }
        {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.press(MouseButton::Left);
            buttons.press(MouseButton::Right);
        }
        app.world_mut()
            .write_message(bevy::input::mouse::MouseWheel {
                unit: bevy::input::mouse::MouseScrollUnit::Line,
                x: 0.0,
                y: 1.0,
                window: Entity::PLACEHOLDER,
                phase: bevy::input::touch::TouchPhase::Moved,
            });
        app.update();
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        assert!(!frame.take(Action::UseHand));
        assert!(!frame.take(Action::SwitchHand));
        assert!(!frame.take(Action::CombineHands));
    }

    /// Clicking Accept closes the conversation while the button is still down;
    /// that click must not land in the world as a punch.
    #[test]
    fn the_click_that_closes_a_panel_does_not_act_in_the_world() {
        let mut app = roaming_app();
        let set_mode = |app: &mut App, to: InteractionMode| {
            let mut modes = app.world_mut().query::<&mut InteractionMode>();
            *modes.single_mut(app.world_mut()).unwrap() = to;
        };
        set_mode(&mut app, InteractionMode::ReadingBook(None));
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        set_mode(&mut app, InteractionMode::Roaming);
        app.update();
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::UseHand));
        // Released and pressed again, it is an ordinary click.
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::UseHand));
    }

    /// Opening a machine or the book mid-sentence must not cut the voice off.
    #[test]
    fn push_to_talk_stays_held_across_opening_a_panel() {
        let mut app = roaming_app();
        let ptt = app.world().resource::<Settings>().bindings.push_to_talk;
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(ptt);
        app.update();
        assert!(app
            .world()
            .resource::<LocalInputFrame>()
            .held(Action::ProximityVoice));
        {
            let mut modes = app.world_mut().query::<&mut InteractionMode>();
            *modes.single_mut(app.world_mut()).unwrap() = InteractionMode::ReadingBook(None);
        }
        app.update();
        assert!(app
            .world()
            .resource::<LocalInputFrame>()
            .held(Action::ProximityVoice));
    }

    #[test]
    fn reconnect_and_focus_return_require_release_before_a_new_controller_press() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::input::InputPlugin,
            bevy::state::app::StatesPlugin,
        ))
        .insert_state(AppState::Playing)
        .init_resource::<Settings>()
        .init_resource::<Paused>()
        .init_resource::<Rebinding>()
        .add_plugins(LocalInputPlugin);
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming));
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        app.world_mut()
            .get_mut::<Gamepad>(pad)
            .unwrap()
            .digital_mut()
            .press(GamepadButton::South);
        app.update();
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Interact));
        app.world_mut()
            .get_mut::<Gamepad>(pad)
            .unwrap()
            .digital_mut()
            .release(GamepadButton::South);
        app.update();
        app.world_mut()
            .get_mut::<Gamepad>(pad)
            .unwrap()
            .digital_mut()
            .press(GamepadButton::South);
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Interact));
        app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
        app.update();
        assert!(!app
            .world()
            .resource::<LocalInputFrame>()
            .held(Action::Interact));
        app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
        app.update();
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Interact));
        app.world_mut().entity_mut(pad).despawn();
        app.update();
        assert_eq!(
            app.world().resource::<LocalInputFrame>().controller,
            ControllerSource::None
        );
    }
    #[derive(Resource, Default)]
    struct Inject(bool);
    fn clear_and_inject(mut keys: ResMut<ButtonInput<KeyCode>>, injected: Res<Inject>) {
        keys.reset_all();
        if injected.0 {
            keys.press(KeyCode::KeyW);
            keys.press(KeyCode::KeyE);
        }
    }
    #[test]
    fn input_processing_injection_sampling_and_consumption_are_ordered() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::input::InputPlugin,
            bevy::state::app::StatesPlugin,
        ))
        .insert_state(AppState::Playing)
        .init_resource::<Settings>()
        .init_resource::<Paused>()
        .init_resource::<Rebinding>()
        .insert_resource(Inject(true))
        .add_plugins(LocalInputPlugin)
        .add_systems(PreUpdate, clear_and_inject.in_set(InputSet::TestInjection));
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming));
        app.update();
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        assert_eq!(frame.movement, Vec2::NEG_Y);
        assert!(
            frame.take(Action::Interact),
            "the injected scenario action must reach its consumer this frame"
        );
        assert!(!frame.take(Action::Interact));
        app.world_mut().resource_mut::<Inject>().0 = false;
        app.update();
        let frame = app.world().resource::<LocalInputFrame>();
        assert_eq!(frame.movement, Vec2::ZERO);
        assert!(!frame.held(Action::Interact));
    }
    #[test]
    fn fractional_movement_and_diagonal_cap_are_preserved() {
        let small = deadzone(Vec2::new(0.575, 0.0));
        assert!((small.length() - 0.5).abs() < 0.001);
        assert_eq!(deadzone(Vec2::splat(f32::NAN)), Vec2::ZERO);
        assert!(deadzone(Vec2::ONE).length() <= 1.00001);
    }
    #[test]
    fn activation_is_consumed_once_per_press() {
        let mut frame = LocalInputFrame::default();
        frame.update_digital(Action::Confirm.bit());
        assert!(frame.take(Action::Confirm));
        assert!(!frame.take(Action::Confirm));
        frame.update_digital(Action::Confirm.bit());
        assert!(!frame.pressed(Action::Confirm));
        frame.update_digital(0);
        assert!(!frame.held(Action::Confirm));
    }
    #[test]
    fn editing_blocks_world_shortcuts_and_voice() {
        for action in [
            Action::Interact,
            Action::Drop,
            Action::ProximityVoice,
            Action::HandsetVoice,
            Action::Book,
        ] {
            assert!(!allowed(Context::Editing, action));
        }
        assert!(!allowed(Context::Panels, Action::Interact));
        assert!(allowed(Context::Panels, Action::Confirm));
    }
}
