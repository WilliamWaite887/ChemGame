use super::*;

const ENTRIES: [(Action, &str); 7] = [
    (Action::Crew, "Crew"),
    (Action::Label, "Label"),
    (Action::Drop, "Drop"),
    (Action::Drink, "Drink"),
    (Action::Apply, "Apply"),
    (Action::RadioLog, "Radio"),
    (Action::Book, "Book"),
];
const MENUS: [(Action, &str); 3] = [
    (Action::Book, "Book"),
    (Action::Crew, "Crew"),
    (Action::RadioLog, "Radio"),
];
/// Clockwise from the top, so four cells land top/right/bottom/left.
const PACK: [(Action, &str); 4] = [
    (Action::PackSlot1, "1"),
    (Action::PackSlot2, "2"),
    (Action::PackSlot3, "3"),
    (Action::PackSlot4, "4"),
];
/// How far accumulated mouse travel can take the pointer from the centre.
const POINTER_RADIUS: f32 = 120.0;
/// Inside this the pointer aims at nothing, so a bare tap-release does nothing.
const DEAD_ZONE: f32 = 25.0;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WheelKind {
    /// Press to open, Confirm to choose.
    #[default]
    Actions,
    /// Held: Book, Crew, Radio.
    Menus,
    /// Held: swap the active hand with a backpack cell.
    Pack,
}
impl WheelKind {
    fn entries(self) -> &'static [(Action, &'static str)] {
        match self {
            Self::Actions => &ENTRIES,
            Self::Menus => &MENUS,
            Self::Pack => &PACK,
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::Actions => {
                "Choose an action
Confirm to use
Back to close"
            }
            Self::Menus => "Release to choose",
            Self::Pack => {
                "Release to swap
with your hand"
            }
        }
    }
}

/// The wedge a direction points at, clockwise from the top (screen y is down).
fn sector(direction: Vec2, count: usize) -> usize {
    let angle = (direction.x.atan2(-direction.y) + std::f32::consts::TAU) % std::f32::consts::TAU;
    ((angle / std::f32::consts::TAU * count as f32).round() as usize) % count
}

pub(super) struct WheelPlugin;
impl Plugin for WheelPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, wheel_input.in_set(InputSet::Overlays))
            .add_systems(Update, (wheel_clicks, draw_wheel).chain());
    }
}

/// Closing the overlay exposes only its single confirmed action this frame.
/// The underlying Interact, Back and Confirm edges cannot pass through it.
fn finish(frame: &mut LocalInputFrame, wheel: &mut ActionWheelState, action: Option<Action>) {
    wheel.open = false;
    wheel.confirmed = false;
    frame.consume_all();
    frame.held &= !(Action::ProximityVoice.bit() | Action::HandsetVoice.bit());
    if wheel.hold.is_none() {
        frame.movement = Vec2::ZERO;
    }
    frame.look_rate = Vec2::ZERO;
    frame.controller_look_displacement = Vec2::ZERO;
    frame.mouse_displacement = Vec2::ZERO;
    if let Some(action) = action {
        frame.pressed = action.bit();
        frame.consumed &= !action.bit();
    }
}

fn wheel_input(
    mut frame: ResMut<LocalInputFrame>,
    mut wheel: ResMut<ActionWheelState>,
    time: Res<Time<Real>>,
) {
    if !wheel.open {
        if frame.context != Context::Roaming {
            return;
        }
        let (kind, hold) = if frame.take(Action::Wheel) {
            (WheelKind::Actions, None)
        } else if frame.take(Action::MenuWheel) {
            (WheelKind::Menus, Some(Action::MenuWheel))
        } else if frame.take(Action::PackWheel) {
            (WheelKind::Pack, Some(Action::PackWheel))
        } else {
            return;
        };
        *wheel = ActionWheelState {
            open: true,
            kind,
            hold,
            ..default()
        };
        frame.context = Context::Wheel;
    } else if frame.context != Context::Wheel {
        // Focus loss, a disconnect followed by another screen, or text entry
        // cancels the wheel. Nothing is executed as a side effect.
        finish(&mut frame, &mut wheel, None);
        return;
    } else {
        let pause = frame.take(Action::Pause);
        if pause || frame.take(Action::Back) {
            finish(&mut frame, &mut wheel, pause.then_some(Action::Pause));
            return;
        }
        let entries = wheel.kind.entries();
        let step = i32::from(frame.take(Action::Right) || frame.take(Action::Down))
            - i32::from(frame.take(Action::Left) || frame.take(Action::Up));
        if step != 0 {
            wheel.selected =
                (wheel.selected as i32 + step).rem_euclid(entries.len() as i32) as usize;
            wheel.aimed = true;
        }
        if frame.navigation.length() > 0.6 {
            wheel.selected = sector(frame.navigation, entries.len());
            wheel.aimed = true;
        }
        if let Some(hold) = wheel.hold {
            if frame.mouse_displacement != Vec2::ZERO {
                wheel.pointer =
                    (wheel.pointer + frame.mouse_displacement).clamp_length_max(POINTER_RADIUS);
                wheel.aimed = wheel.pointer.length() > DEAD_ZONE;
                if wheel.aimed {
                    wheel.selected = sector(wheel.pointer, entries.len());
                }
            }
            if !frame.held(hold) {
                let action = wheel.aimed.then(|| entries[wheel.selected].0);
                finish(&mut frame, &mut wheel, action);
                return;
            }
        }
        wheel.repeat += time.delta_secs();
        if wheel.confirmed || frame.take(Action::Confirm) {
            let action = entries[wheel.selected].0;
            finish(&mut frame, &mut wheel, Some(action));
            return;
        }
    }
    // Merely moving focus cannot execute an item or transmit voice. A hold
    // wheel lets the chemist keep walking; the camera still holds still.
    frame.consume_all();
    frame.held &= !(Action::ProximityVoice.bit() | Action::HandsetVoice.bit());
    if wheel.hold.is_none() {
        frame.movement = Vec2::ZERO;
    }
    frame.mouse_displacement = Vec2::ZERO;
    frame.controller_look_displacement = Vec2::ZERO;
    frame.look_rate = Vec2::ZERO;
}

#[derive(Component)]
struct WheelRoot(WheelKind);
#[derive(Component)]
struct WheelEntry(usize);
#[derive(Component)]
struct WheelPointer;
fn wheel_clicks(
    mut wheel: ResMut<ActionWheelState>,
    buttons: Query<(&Interaction, &WheelEntry), Changed<Interaction>>,
) {
    if !wheel.open {
        return;
    }
    for (interaction, entry) in &buttons {
        if *interaction == Interaction::Pressed {
            wheel.selected = entry.0;
            wheel.confirmed = true;
        }
    }
}

/// The circle the wedges sit on, in px.
const CIRCLE: Vec2 = Vec2::new(420.0, 320.0);
const POINTER_DOT: f32 = 10.0;

#[allow(clippy::type_complexity)]
fn draw_wheel(
    mut commands: Commands,
    wheel: Res<ActionWheelState>,
    roots: Query<(Entity, &WheelRoot)>,
    mut entries: Query<(&WheelEntry, &mut BorderColor)>,
    mut pointer: Query<&mut Node, With<WheelPointer>>,
    local: Query<Entity, With<LocalPlayer>>,
    carried: Query<(
        &crate::containers::InventorySlot,
        Option<&crate::containers::Container>,
        Option<&crate::interaction::Interactable>,
        Option<&crate::labels::Label>,
    )>,
) {
    let mut drawn = false;
    for (root, drawn_kind) in &roots {
        if wheel.open && drawn_kind.0 == wheel.kind {
            drawn = true;
        } else {
            commands.entity(root).try_despawn();
        }
    }
    if !wheel.open {
        return;
    }
    let hold = wheel.hold.is_some();
    for (entry, mut border) in &mut entries {
        let lit = entry.0 == wheel.selected && (!hold || wheel.aimed);
        *border = BorderColor::all(if lit {
            crate::ui::BOOK_ACCENT
        } else {
            crate::ui::TEXT_DIM
        });
    }
    let dot = CIRCLE / 2.0 + wheel.pointer * 0.9 - POINTER_DOT / 2.0;
    for mut node in &mut pointer {
        node.left = px(dot.x);
        node.top = px(dot.y);
    }
    if drawn {
        return;
    }
    let kind = wheel.kind;
    let names: Vec<String> = match kind {
        WheelKind::Pack => {
            let owner = local.single().ok();
            (0..PACK.len() as u8)
                .map(|cell| {
                    let name = carried
                        .iter()
                        .find(|(slot, ..)| {
                            Some(slot.owner) == owner
                                && slot.slot == crate::containers::CarrySlot::Pack(cell)
                        })
                        .map_or(
                            "empty".to_string(),
                            |(_, container, interactable, label)| {
                                crate::ui::carried_item_name(container, interactable, label)
                            },
                        );
                    format!("{}  {name}", cell + 1)
                })
                .collect()
        }
        _ => kind
            .entries()
            .iter()
            .map(|(_, name)| name.to_string())
            .collect(),
    };
    commands
        .spawn((
            WheelRoot(kind),
            crate::menu::NavigationScope(900),
            GlobalZIndex(900),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
            // A hold wheel is a glance mid-walk: keep the room visible.
            BackgroundColor(Color::srgba(
                0.01,
                0.02,
                0.03,
                if hold { 0.35 } else { 0.85 },
            )),
        ))
        .with_children(|root| {
            root.spawn(Node {
                width: px(CIRCLE.x),
                height: px(CIRCLE.y),
                max_width: percent(95),
                max_height: percent(85),
                ..default()
            })
            .with_children(|circle| {
                circle.spawn((
                    crate::ui::label(kind.hint(), 16.0, crate::ui::TEXT),
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(32),
                        top: percent(40),
                        ..default()
                    },
                ));
                for (i, label) in names.iter().enumerate() {
                    let angle = i as f32 / names.len() as f32 * std::f32::consts::TAU;
                    circle
                        .spawn(crate::ui::button(label.clone(), WheelEntry(i)))
                        .insert(Node {
                            position_type: PositionType::Absolute,
                            left: percent(38.0 + angle.sin() * 33.0),
                            top: percent(42.0 - angle.cos() * 37.0),
                            width: percent(24),
                            height: px(40),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(2)),
                            overflow: Overflow::clip(),
                            ..default()
                        });
                }
                if hold {
                    circle.spawn((
                        WheelPointer,
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(dot.x),
                            top: px(dot.y),
                            width: px(POINTER_DOT),
                            height: px(POINTER_DOT),
                            border_radius: BorderRadius::all(percent(50)),
                            ..default()
                        },
                        BackgroundColor(crate::ui::BOOK_ACCENT),
                    ));
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wheel_highlight_requires_confirmation_and_draws_without_duplicate_components() {
        let mut app = App::new();
        app.init_resource::<LocalInputFrame>()
            .init_resource::<ActionWheelState>()
            .init_resource::<Time<Real>>()
            .add_plugins(WheelPlugin);
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.context = Context::Roaming;
            frame.update_digital(Action::Wheel.bit());
        }
        app.update();
        assert!(app.world().resource::<ActionWheelState>().open);
        app.world_mut()
            .resource_mut::<LocalInputFrame>()
            .update_digital(Action::Right.bit());
        app.update();
        assert_eq!(app.world().resource::<ActionWheelState>().selected, 1);
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Label));
        app.world_mut()
            .resource_mut::<LocalInputFrame>()
            .update_digital(Action::Confirm.bit());
        app.update();
        assert!(!app.world().resource::<ActionWheelState>().open);
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Label));
    }
    #[test]
    fn closing_exposes_only_the_confirmed_action_and_cancel_exposes_none() {
        let mut frame = LocalInputFrame::default();
        frame.update_digital(
            Action::Confirm.bit() | Action::Interact.bit() | Action::ProximityVoice.bit(),
        );
        let mut wheel = ActionWheelState {
            open: true,
            ..default()
        };
        finish(&mut frame, &mut wheel, Some(Action::Drop));
        assert!(frame.take(Action::Drop));
        assert!(!frame.take(Action::Drop));
        assert!(!frame.take(Action::Interact));
        assert!(!frame.take(Action::Confirm));
        assert!(!frame.held(Action::ProximityVoice));
        frame.update_digital(Action::Back.bit());
        finish(&mut frame, &mut wheel, None);
        assert!(!frame.take(Action::Back));
    }

    fn hold_app(hold: Action) -> App {
        let mut app = App::new();
        app.init_resource::<LocalInputFrame>()
            .init_resource::<ActionWheelState>()
            .init_resource::<Time<Real>>()
            .add_plugins(WheelPlugin);
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        frame.context = Context::Roaming;
        frame.update_digital(hold.bit());
        app.update();
        app
    }
    /// One held frame with this much mouse travel, then the release.
    fn aim_and_release(app: &mut App, hold: Action, travel: Vec2) {
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(hold.bit());
            frame.mouse_displacement = travel;
        }
        app.update();
        app.world_mut()
            .resource_mut::<LocalInputFrame>()
            .update_digital(0);
        app.update();
        assert!(!app.world().resource::<ActionWheelState>().open);
    }
    #[test]
    fn pack_wheel_aims_with_the_mouse_and_fires_on_release() {
        let mut app = hold_app(Action::PackWheel);
        let wheel = app.world().resource::<ActionWheelState>();
        assert!(wheel.open && wheel.kind == WheelKind::Pack);
        assert!(app.world().resource::<ActionWheelState>().follows_mouse());
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(Action::PackWheel.bit());
            frame.mouse_displacement = Vec2::new(60.0, 0.0);
            frame.movement = Vec2::Y;
        }
        app.update();
        let frame = app.world().resource::<LocalInputFrame>();
        assert_eq!(frame.movement, Vec2::Y, "the chemist keeps walking");
        assert_eq!(
            frame.mouse_displacement,
            Vec2::ZERO,
            "the camera does not turn"
        );
        let wheel = app.world().resource::<ActionWheelState>();
        assert!(wheel.aimed && wheel.selected == 1);
        aim_and_release(&mut app, Action::PackWheel, Vec2::ZERO);
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        assert!(frame.take(Action::PackSlot2));
        assert!(!frame.take(Action::PackSlot1));
    }
    #[test]
    fn releasing_a_hold_wheel_in_the_dead_zone_does_nothing() {
        let mut app = hold_app(Action::PackWheel);
        aim_and_release(&mut app, Action::PackWheel, Vec2::new(10.0, 5.0));
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        assert!(Action::ALL.iter().all(|a| !frame.take(*a)));
    }
    #[test]
    fn menu_wheel_released_toward_the_top_opens_the_book() {
        let mut app = hold_app(Action::MenuWheel);
        assert_eq!(
            app.world().resource::<ActionWheelState>().kind,
            WheelKind::Menus
        );
        aim_and_release(&mut app, Action::MenuWheel, Vec2::new(0.0, -80.0));
        assert!(app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::Book));
    }
}
