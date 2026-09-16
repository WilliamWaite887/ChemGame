use super::*;

const ENTRIES: [(Action, &str); 5] = [
    (Action::Crew, "Crew"),
    (Action::Label, "Label"),
    (Action::Drop, "Drop"),
    (Action::Drink, "Drink"),
    (Action::Apply, "Apply"),
];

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
    frame.movement = Vec2::ZERO;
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
        if frame.context != Context::Roaming || !frame.take(Action::Wheel) {
            return;
        }
        wheel.open = true;
        wheel.selected = 0;
        wheel.repeat = 0.0;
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
        let step = i32::from(frame.take(Action::Right) || frame.take(Action::Down))
            - i32::from(frame.take(Action::Left) || frame.take(Action::Up));
        wheel.selected = (wheel.selected as i32 + step).rem_euclid(ENTRIES.len() as i32) as usize;
        if frame.navigation.length() > 0.6 {
            // Clockwise from the top, matching the positions in draw_wheel.
            let angle = (frame.navigation.x.atan2(-frame.navigation.y) + std::f32::consts::TAU)
                % std::f32::consts::TAU;
            wheel.selected = ((angle / std::f32::consts::TAU * ENTRIES.len() as f32).round()
                as usize)
                % ENTRIES.len();
        }
        wheel.repeat += time.delta_secs();
        if wheel.confirmed || frame.take(Action::Confirm) {
            let action = ENTRIES[wheel.selected].0;
            finish(&mut frame, &mut wheel, Some(action));
            return;
        }
    }
    // Merely moving focus cannot execute an item or transmit movement/voice.
    frame.consume_all();
    frame.held &= !(Action::ProximityVoice.bit() | Action::HandsetVoice.bit());
    frame.movement = Vec2::ZERO;
    frame.mouse_displacement = Vec2::ZERO;
    frame.controller_look_displacement = Vec2::ZERO;
    frame.look_rate = Vec2::ZERO;
}

#[derive(Component)]
struct WheelRoot;
#[derive(Component)]
struct WheelEntry(usize);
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
fn draw_wheel(
    mut commands: Commands,
    wheel: Res<ActionWheelState>,
    roots: Query<Entity, With<WheelRoot>>,
    mut entries: Query<(&WheelEntry, &mut BorderColor)>,
) {
    if !wheel.open {
        for root in &roots {
            commands.entity(root).try_despawn();
        }
        return;
    }
    for (entry, mut border) in &mut entries {
        *border = BorderColor::all(if entry.0 == wheel.selected {
            crate::ui::BOOK_ACCENT
        } else {
            crate::ui::TEXT_DIM
        });
    }
    if !roots.is_empty() {
        return;
    }
    commands
        .spawn((
            WheelRoot,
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
            BackgroundColor(Color::srgba(0.01, 0.02, 0.03, 0.85)),
        ))
        .with_children(|root| {
            root.spawn(Node {
                width: px(420),
                height: px(320),
                max_width: percent(95),
                max_height: percent(85),
                ..default()
            })
            .with_children(|circle| {
                circle.spawn((
                    crate::ui::label(
                        "Choose an action\nConfirm to use\nBack to close",
                        16.0,
                        crate::ui::TEXT,
                    ),
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(32),
                        top: percent(40),
                        ..default()
                    },
                ));
                for (i, (_, label)) in ENTRIES.iter().enumerate() {
                    let angle = i as f32 / ENTRIES.len() as f32 * std::f32::consts::TAU;
                    circle
                        .spawn(crate::ui::button(*label, WheelEntry(i)))
                        .insert(Node {
                            position_type: PositionType::Absolute,
                            left: percent(38.0 + angle.sin() * 33.0),
                            top: percent(42.0 - angle.cos() * 37.0),
                            width: percent(24),
                            height: px(40),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(2)),
                            ..default()
                        });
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
}
