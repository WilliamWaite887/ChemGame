use super::*;

const ENTRIES: [(Action, &str); 8] = [
    (Action::Crew, "Crew"),
    (Action::Label, "Label"),
    (Action::Drop, "Drop"),
    (Action::Drink, "Drink"),
    (Action::Apply, "Apply"),
    (Action::RadioLog, "Radio"),
    (Action::Book, "Book"),
    (Action::Ping, "Ping"),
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
    fn card_size(self) -> Vec2 {
        if self == Self::Pack {
            PACK_TILE
        } else {
            CARD_SIZE
        }
    }
    /// Distance from the centre to each card's centre.
    fn radius(self) -> Vec2 {
        match self {
            Self::Actions => Vec2::new(230.0, 196.0),
            Self::Menus => Vec2::new(216.0, 180.0),
            // Picture tiles are narrower than menu cards, so they sit closer
            // in: the pointer's full reach lands well inside each one.
            Self::Pack => Vec2::new(200.0, 168.0),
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
    circles: Query<(&ComputedNode, &UiGlobalTransform), With<WheelCircle>>,
    cards: Query<(&WheelEntry, &ComputedNode, &UiGlobalTransform)>,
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
            if wheel.hold.is_some() {
                wheel.pointer = card_direction(wheel.selected, wheel.kind) * POINTER_RADIUS;
            }
        }
        if frame.navigation.length() > 0.6 {
            if wheel.hold.is_some() {
                wheel.pointer = frame.navigation.normalize() * POINTER_RADIUS;
            } else {
                wheel.selected = sector(frame.navigation, entries.len());
                wheel.aimed = true;
            }
        }
        if let Some(hold) = wheel.hold {
            if frame.mouse_displacement != Vec2::ZERO {
                wheel.pointer =
                    (wheel.pointer + frame.mouse_displacement).clamp_length_max(POINTER_RADIUS);
            }
            let target = aimed_card(wheel.pointer, wheel.kind, &circles, &cards);
            wheel.aimed = target.is_some();
            if let Some(target) = target {
                wheel.selected = target;
            }
            if !frame.held(hold) {
                let action = wheel.aimed.then(|| entries[wheel.selected].0);
                finish(&mut frame, &mut wheel, action);
                return;
            }
        }
        wheel.repeat += time.delta_secs();
        if wheel.confirmed || frame.take(Action::Confirm) {
            let action = (wheel.hold.is_none() || wheel.aimed).then(|| entries[wheel.selected].0);
            finish(&mut frame, &mut wheel, action);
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

#[derive(Clone, PartialEq)]
struct WheelItem {
    name: String,
    detail: &'static str,
    /// A pack cell's picture, and the level of whatever it holds.
    art: Option<(crate::ui::ItemArt, Option<crate::ui::Liquid>)>,
}

#[derive(Component)]
struct WheelRoot(WheelKind, Vec<WheelItem>);
#[derive(Component)]
struct WheelEntry(usize);
#[derive(Component)]
struct WheelCircle;
#[derive(Component)]
struct WheelPointer;
#[derive(Component)]
struct WheelSelection;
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
            wheel.pointer = card_direction(entry.0, wheel.kind) * POINTER_RADIUS;
            wheel.aimed = true;
            wheel.confirmed = true;
        }
    }
}

/// Cards sit outside the central readout, with enough room for item names.
const CIRCLE: Vec2 = Vec2::new(640.0, 520.0);
const CARD_SIZE: Vec2 = Vec2::new(172.0, 86.0);
/// A pack cell is its item's picture: no text until it is aimed at, when the
/// name shows in the centre readout.
const PACK_TILE: Vec2 = Vec2::new(128.0, 104.0);
/// The shop's 4:3 portrait, inside the tile's padding and border.
const PACK_PORTRAIT: Vec2 = Vec2::new(104.0, 78.0);
const POINTER_DOT: f32 = 8.0;
/// A little forgiveness around a card, while the space between cards stays inert.
const AIM_MARGIN: f32 = 8.0;
const DOT_RADIUS: f32 = 144.0;

fn card_direction(index: usize, kind: WheelKind) -> Vec2 {
    (entry_center(index, kind) - CIRCLE / 2.0).normalize()
}

/// Normalized offset shared by the rendered dot and hit testing.
fn dot_offset(pointer: Vec2) -> Vec2 {
    pointer.normalize_or_zero() * DOT_RADIUS / CIRCLE
}

fn distance_to_card(point: Vec2, center: Vec2, size: Vec2) -> f32 {
    ((point - center).abs() - size / 2.0)
        .max(Vec2::ZERO)
        .length()
}

fn aimed_card(
    pointer: Vec2,
    kind: WheelKind,
    circles: &Query<(&ComputedNode, &UiGlobalTransform), With<WheelCircle>>,
    cards: &Query<(&WheelEntry, &ComputedNode, &UiGlobalTransform)>,
) -> Option<usize> {
    if pointer.length() <= DEAD_ZONE {
        return None;
    }
    if let Some((circle, transform)) = circles
        .single()
        .ok()
        .filter(|(circle, _)| circle.size().cmpgt(Vec2::ZERO).all())
    {
        // Use the actual laid-out boxes: UI scaling and wrapped item names can
        // change their size. This is the very same position draw_wheel renders.
        let point = transform.transform_point2(dot_offset(pointer) * circle.size());
        return cards
            .iter()
            .filter_map(|(entry, node, transform)| {
                let local = node.normalize_point(*transform, point)? * node.size();
                let distance = distance_to_card(local, Vec2::ZERO, node.size());
                (distance <= AIM_MARGIN / node.inverse_scale_factor())
                    .then_some((entry.0, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index);
    }
    // Layout is not available on the opening frame or in input-only fixtures.
    // Fall back to the authored rectangles rather than choosing an angular sector.
    let point = CIRCLE / 2.0 + dot_offset(pointer) * CIRCLE;
    (0..kind.entries().len())
        .map(|index| {
            (
                index,
                distance_to_card(point, entry_center(index, kind), kind.card_size()),
            )
        })
        .filter(|(_, distance)| *distance <= AIM_MARGIN)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

fn wheel_accent(kind: WheelKind) -> Color {
    if kind == WheelKind::Pack {
        crate::ui::LABEL_INK
    } else {
        crate::ui::BOOK_ACCENT
    }
}

fn entry_center(index: usize, kind: WheelKind) -> Vec2 {
    let angle = index as f32 / kind.entries().len() as f32 * std::f32::consts::TAU;
    let radius = kind.radius();
    CIRCLE / 2.0 + Vec2::new(angle.sin() * radius.x, -angle.cos() * radius.y)
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn draw_wheel(
    mut commands: Commands,
    wheel: Res<ActionWheelState>,
    roots: Query<(Entity, &WheelRoot)>,
    mut entries: Query<(
        &WheelEntry,
        &Interaction,
        &mut BorderColor,
        &mut BackgroundColor,
    )>,
    mut pointer: Query<&mut Node, With<WheelPointer>>,
    mut selection: Query<&mut Text, With<WheelSelection>>,
    icons: Option<Res<crate::ui::BookIconAssets>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    local: Query<Entity, With<LocalPlayer>>,
    carried: Query<(
        Entity,
        &crate::containers::InventorySlot,
        Option<&crate::containers::Container>,
        Option<&crate::interaction::Interactable>,
        Option<&crate::labels::Label>,
    )>,
    portraits: crate::ui::ItemPortraits,
) {
    if !wheel.open {
        for (root, _) in &roots {
            commands.entity(root).try_despawn();
        }
        return;
    }
    let kind = wheel.kind;
    let items: Vec<WheelItem> = match kind {
        WheelKind::Pack => {
            let owner = local.single().ok();
            (0..PACK.len() as u8)
                .map(|cell| {
                    let item = carried.iter().find(|(_, slot, ..)| {
                        Some(slot.owner) == owner
                            && slot.slot == crate::containers::CarrySlot::Pack(cell)
                    });
                    match item {
                        Some((entity, _, container, interactable, label)) => WheelItem {
                            name: crate::ui::item_name(container, interactable, label),
                            detail: "",
                            art: Some((
                                crate::ui::ItemArt::of(
                                    container,
                                    portraits.get(entity).unwrap_or_default(),
                                ),
                                container.zip(db.as_deref()).and_then(|(container, db)| {
                                    crate::ui::Liquid::of(container, db)
                                }),
                            )),
                        },
                        None => WheelItem {
                            name: "Empty slot".to_string(),
                            detail: "",
                            art: None,
                        },
                    }
                })
                .collect()
        }
        _ => kind
            .entries()
            .iter()
            .map(|(action, name)| WheelItem {
                name: name.to_string(),
                detail: match action {
                    Action::Book => "Recipes & backpack",
                    Action::Crew => "Standing & orders",
                    Action::RadioLog => "Recent messages",
                    _ => "Confirm to use",
                },
                art: None,
            })
            .collect(),
    };
    let mut drawn = false;
    for (root, drawn_kind) in &roots {
        if wheel.open && drawn_kind.0 == kind && drawn_kind.1 == items {
            drawn = true;
        } else {
            commands.entity(root).try_despawn();
        }
    }
    let hold = wheel.hold.is_some();
    let accent = wheel_accent(kind);
    let has_selection = !hold || wheel.aimed;
    let has_pointer = hold && (wheel.aimed || wheel.pointer.length() > DEAD_ZONE);
    let selected_name = crate::ui::font_safe_text(if has_selection {
        items[wheel.selected].name.as_str()
    } else {
        if has_pointer {
            "No selection"
        } else {
            "Aim to select"
        }
    });
    for mut text in &mut selection {
        if text.0 != selected_name {
            text.0.clone_from(&selected_name);
        }
    }
    for (entry, interaction, mut border, mut background) in &mut entries {
        let lit = entry.0 == wheel.selected && has_selection;
        *border = BorderColor::all(if lit { accent } else { accent.with_alpha(0.28) });
        background.0 = if lit {
            Color::srgb(0.10, 0.19, 0.25)
        } else if *interaction == Interaction::Hovered {
            Color::srgb(0.14, 0.18, 0.23)
        } else {
            crate::ui::INSET_BG
        };
    }
    let direction = if wheel.pointer.length() > DEAD_ZONE {
        wheel.pointer.normalize()
    } else {
        card_direction(wheel.selected, kind)
    };
    let dot = Vec2::splat(50.0) + dot_offset(direction) * 100.0;
    for mut node in &mut pointer {
        node.left = percent(dot.x);
        node.top = percent(dot.y);
        node.display = if has_pointer {
            Display::Flex
        } else {
            Display::None
        };
    }
    if drawn {
        return;
    }
    commands
        .spawn((
            WheelRoot(kind, items.clone()),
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
                if hold { 0.25 } else { 0.72 },
            )),
        ))
        .with_children(|root| {
            root.spawn((
                WheelCircle,
                Node {
                    width: px(CIRCLE.x),
                    height: px(CIRCLE.y),
                    max_width: percent(95),
                    max_height: percent(85),
                    ..default()
                },
            ))
            .with_children(|circle| {
                for diameter in [304.0, 272.0] {
                    circle.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(50),
                            top: percent(50),
                            width: px(diameter),
                            height: px(diameter),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(percent(50)),
                            ..default()
                        },
                        BorderColor::all(accent.with_alpha(0.22)),
                        UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
                        Pickable::IGNORE,
                    ));
                }
                circle
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(50),
                            top: percent(50),
                            width: px(204),
                            min_height: px(134),
                            padding: UiRect::all(px(14)),
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            row_gap: px(9),
                            border_radius: BorderRadius::all(px(12)),
                            ..default()
                        },
                        BackgroundColor(crate::ui::INSET_BG),
                        UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
                        Pickable::IGNORE,
                    ))
                    .with_children(|hub| {
                        hub.spawn(crate::ui::label(
                            match kind {
                                WheelKind::Pack => "BACKPACK",
                                WheelKind::Menus => "MENUS",
                                WheelKind::Actions => "ACTIONS",
                            },
                            12.0,
                            accent,
                        ));
                        hub.spawn((
                            crate::ui::label(selected_name, 17.0, crate::ui::TEXT),
                            TextLayout::justify(Justify::Center),
                            WheelSelection,
                        ));
                        hub.spawn((
                            crate::ui::label(kind.hint(), 12.0, crate::ui::TEXT_SECONDARY),
                            TextLayout::justify(Justify::Center),
                        ));
                    });
                let pack = kind == WheelKind::Pack;
                let size = kind.card_size();
                for (i, item) in items.iter().enumerate() {
                    let position = entry_center(i, kind) / CIRCLE * 100.0;
                    let lit = i == wheel.selected && has_selection;
                    circle
                        .spawn((
                            Button,
                            WheelEntry(i),
                            crate::ui::PreserveButtonBackground,
                            Node {
                                position_type: PositionType::Absolute,
                                left: percent(position.x),
                                top: percent(position.y),
                                width: px(size.x),
                                min_height: px(size.y),
                                padding: UiRect::all(px(if pack { 10 } else { 11 })),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(5),
                                justify_content: JustifyContent::Center,
                                align_items: if pack {
                                    AlignItems::Center
                                } else {
                                    AlignItems::Default
                                },
                                border: UiRect::all(px(2)),
                                border_radius: BorderRadius::all(px(8)),
                                ..default()
                            },
                            BackgroundColor(if lit {
                                Color::srgb(0.10, 0.19, 0.25)
                            } else {
                                crate::ui::INSET_BG
                            }),
                            BorderColor::all(if lit { accent } else { accent.with_alpha(0.28) }),
                            UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
                        ))
                        .with_children(|card| {
                            if pack {
                                if let (Some((art, liquid)), Some(icons)) =
                                    (item.art, icons.as_deref())
                                {
                                    crate::ui::stored_portrait(
                                        card,
                                        icons,
                                        art,
                                        liquid,
                                        PACK_PORTRAIT.x,
                                        PACK_PORTRAIT.y,
                                    );
                                }
                                // The digit key that swaps this cell directly.
                                card.spawn((
                                    crate::ui::label(
                                        (i + 1).to_string(),
                                        12.0,
                                        if item.art.is_some() {
                                            accent
                                        } else {
                                            accent.with_alpha(0.45)
                                        },
                                    ),
                                    Node {
                                        position_type: PositionType::Absolute,
                                        left: px(7),
                                        top: px(4),
                                        ..default()
                                    },
                                    Pickable::IGNORE,
                                ));
                                return;
                            }
                            card.spawn(Node {
                                align_items: AlignItems::Center,
                                column_gap: px(7),
                                ..default()
                            })
                            .with_children(|title| {
                                if let Some(icons) = icons.as_deref() {
                                    let icon = match kind.entries()[i].0 {
                                        Action::Book => crate::ui::BookIcon::Book,
                                        Action::Crew => crate::ui::BookIcon::Orders,
                                        Action::RadioLog => crate::ui::BookIcon::Status,
                                        _ => crate::ui::BookIcon::Key,
                                    };
                                    title.spawn(crate::ui::icon_image(icons, icon, 16.0, accent));
                                }
                                title.spawn(crate::ui::label(&item.name, 16.0, crate::ui::TEXT));
                            });
                            card.spawn(crate::ui::label(
                                item.detail,
                                11.0,
                                crate::ui::TEXT_SECONDARY,
                            ));
                        });
                }
                if hold {
                    circle.spawn((
                        WheelPointer,
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(dot.x),
                            top: percent(dot.y),
                            display: if has_pointer {
                                Display::Flex
                            } else {
                                Display::None
                            },
                            width: px(POINTER_DOT),
                            height: px(POINTER_DOT),
                            border_radius: BorderRadius::all(percent(50)),
                            ..default()
                        },
                        BackgroundColor(accent),
                        UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
                        Pickable::IGNORE,
                    ));
                }
            });
        });
}

#[cfg(test)]
pub(crate) fn install_design_preview(app: &mut App) {
    app.init_resource::<ActionWheelState>()
        .add_systems(Update, draw_wheel);
}

#[cfg(test)]
pub(crate) fn set_design_preview(world: &mut World, pack: Option<bool>) {
    let kind = if pack == Some(true) {
        WheelKind::Pack
    } else {
        WheelKind::Menus
    };
    *world.resource_mut::<ActionWheelState>() = match pack {
        Some(pack) => ActionWheelState {
            open: true,
            kind,
            hold: Some(if pack {
                Action::PackWheel
            } else {
                Action::MenuWheel
            }),
            selected: 1,
            aimed: true,
            pointer: card_direction(1, kind) * POINTER_RADIUS,
            ..default()
        },
        None => default(),
    };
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
    fn releasing_between_cards_does_nothing_for_either_hold_wheel() {
        for (hold, gap) in [
            (Action::PackWheel, Vec2::new(80.0, -80.0)),
            (Action::MenuWheel, Vec2::new(80.0, 0.0)),
        ] {
            let mut app = hold_app(hold);
            aim_and_release(&mut app, hold, gap);
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            assert!(
                Action::ALL.iter().all(|a| !frame.take(*a)),
                "a gap must never release the nearest angular sector"
            );
        }
    }

    #[test]
    fn leaving_a_card_clears_its_highlight_but_keeps_the_dot_visible() {
        let mut app = hold_app(Action::PackWheel);
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(Action::PackWheel.bit());
            frame.mouse_displacement = Vec2::new(80.0, 0.0);
        }
        app.update();
        assert!(app.world().resource::<ActionWheelState>().aimed);
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(Action::PackWheel.bit());
            frame.mouse_displacement = Vec2::new(-20.0, -60.0);
        }
        app.update();
        assert!(!app.world().resource::<ActionWheelState>().aimed);
        let world = app.world_mut();
        assert!(world
            .query_filtered::<&Node, With<WheelPointer>>()
            .iter(world)
            .all(|node| node.display == Display::Flex));
        assert!(world
            .query_filtered::<&BorderColor, With<WheelEntry>>()
            .iter(world)
            .all(|border| *border
                == BorderColor::all(wheel_accent(WheelKind::Pack).with_alpha(0.28))));
        aim_and_release(&mut app, Action::PackWheel, Vec2::ZERO);
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::PackSlot2));
    }

    #[test]
    fn analogue_aim_in_a_gap_cannot_confirm_or_release_a_menu() {
        let mut app = hold_app(Action::MenuWheel);
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(Action::MenuWheel.bit());
            frame.navigation = Vec2::X;
        }
        app.update();
        assert!(!app.world().resource::<ActionWheelState>().aimed);
        {
            let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
            frame.update_digital(Action::MenuWheel.bit() | Action::Confirm.bit());
        }
        app.update();
        assert!(!app.world().resource::<ActionWheelState>().open);
        let mut frame = app.world_mut().resource_mut::<LocalInputFrame>();
        assert!(Action::ALL.iter().all(|a| !frame.take(*a)));
    }

    #[test]
    fn hit_testing_uses_the_scaled_rendered_card_bounds() {
        let mut app = hold_app(Action::PackWheel);
        let center = Vec2::new(640.0, 400.0);
        let scale = 1.5;
        let world = app.world_mut();
        for (mut node, mut transform) in world
            .query_filtered::<(&mut ComputedNode, &mut UiGlobalTransform), With<WheelCircle>>()
            .iter_mut(world)
        {
            node.size = CIRCLE * scale;
            node.inverse_scale_factor = scale.recip();
            *transform = UiGlobalTransform::from_translation(center);
        }
        let entries: Vec<_> = world
            .query::<(Entity, &WheelEntry)>()
            .iter(world)
            .map(|(entity, entry)| (entity, entry.0))
            .collect();
        let right = entries.iter().find(|(_, index)| *index == 1).unwrap().0;
        for (entity, index) in entries {
            let mut node = world.get_mut::<ComputedNode>(entity).unwrap();
            node.size = PACK_TILE * scale;
            node.inverse_scale_factor = scale.recip();
            world
                .entity_mut(entity)
                .insert(UiGlobalTransform::from_translation(
                    center + (entry_center(index, WheelKind::Pack) - CIRCLE / 2.0) * scale,
                ));
        }
        world
            .resource_mut::<LocalInputFrame>()
            .update_digital(Action::PackWheel.bit());
        world.resource_mut::<LocalInputFrame>().mouse_displacement = Vec2::new(80.0, 0.0);
        app.update();
        assert!(app.world().resource::<ActionWheelState>().aimed);

        // The dot has not moved, but the rendered box no longer contains it.
        // A sector-based selector or one using stale authored bounds would fire.
        let transform = *app.world().get::<UiGlobalTransform>(right).unwrap();
        app.world_mut()
            .entity_mut(right)
            .insert(UiGlobalTransform::from_translation(
                transform.translation + Vec2::new(0.0, 100.0),
            ));
        aim_and_release(&mut app, Action::PackWheel, Vec2::ZERO);
        assert!(!app
            .world_mut()
            .resource_mut::<LocalInputFrame>()
            .take(Action::PackSlot2));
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
