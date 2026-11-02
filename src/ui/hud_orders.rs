//! The order queue HUD and the room label.

use super::*;

#[derive(Component)]
pub(super) struct OrderSlot(pub(super) usize);

/// JOYEUSE's open request. Its own row, outside the department slots: it is
/// not a crew order and does not take one of their places.
#[derive(Component)]
pub(super) struct AiRequestSlot;

#[derive(Component)]
pub(super) struct ShiftReadout;

/// Compact, undisclosed call-over indicators for the two waiting visitors.
#[derive(Component)]
pub(super) struct PleaLine;

/// Which phase the lab is in, and what ends it.
#[derive(Component)]
pub(super) struct PhaseBanner;

#[derive(Component)]
pub(super) struct OrderQueue;

#[derive(Component)]
pub(super) struct HudCardHeader;

// The disjointness filters are noisy inline; naming them keeps the queue
// system's signature readable.
pub(super) type ShiftText<'w, 's> = Single<
    'w,
    's,
    &'static mut Text,
    (
        With<ShiftReadout>,
        Without<OrderSlot>,
        Without<PleaLine>,
        Without<PhaseBanner>,
    ),
>;
pub(super) type PleaText<'w, 's> = Single<
    'w,
    's,
    (&'static mut Text, &'static mut Node),
    (
        With<PleaLine>,
        Without<OrderSlot>,
        Without<ShiftReadout>,
        Without<PhaseBanner>,
    ),
>;
pub(super) type BannerText<'w, 's> = Single<
    'w,
    's,
    &'static mut Text,
    (
        With<PhaseBanner>,
        Without<OrderSlot>,
        Without<ShiftReadout>,
        Without<PleaLine>,
    ),
>;

/// Fixed slots, filled in each frame.
///
/// The queue shows a live countdown, so rebuilding it on change would mean
/// rebuilding every frame. Writing into pre-spawned rows keeps it to a couple
/// of string comparisons instead.
pub(crate) fn spawn_order_queue(mut commands: Commands, icons: Res<BookIconAssets>) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(16),
                right: px(16),
                width: px(350),
                max_width: percent(36),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(12)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.035, 0.05, 0.07, 0.97)),
            BorderColor::all(Color::srgb(0.21, 0.31, 0.40)),
            OrderQueue,
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|queue| {
            queue
                .spawn(Node {
                    column_gap: px(9),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(icon_image(&icons, BookIcon::Orders, 20.0, BOOK_ACCENT));
                    header.spawn(label("ORDER DESK", 16.0, TEXT));
                });
            queue.spawn((label("", 12.0, LABEL_INK), PhaseBanner));
            queue.spawn(accent_rule(BOOK_ACCENT.with_alpha(0.5)));
            for index in 0..ORDER_SLOTS {
                queue
                    .spawn((
                        hud_card_node(),
                        BackgroundColor(INSET_BG),
                        BorderColor::all(BOOK_ACCENT),
                        OrderSlot(index),
                    ))
                    .with_children(|card| {
                        spawn_hud_card_text(card, |field| (OrderCardText(index, field),))
                    });
            }
            queue
                .spawn((
                    hud_card_node(),
                    BackgroundColor(INSET_BG),
                    BorderColor::all(LABEL_INK),
                    AiRequestSlot,
                ))
                .with_children(|card| spawn_hud_card_text(card, |field| (AiRequestText(field),)));
            queue.spawn((
                label("", 13.0, TEXT_SECONDARY),
                PleaLine,
                Node {
                    display: Display::None,
                    padding: UiRect::all(px(10)),
                    border_radius: BorderRadius::all(px(5)),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.085, 0.12, 0.13)),
            ));
            queue.spawn((label("", 12.0, TEXT_SECONDARY), ShiftReadout));
        });
}

#[derive(Clone, Copy)]
pub(super) enum HudField {
    Name,
    Timer,
    Requirement,
    Detail,
}
#[derive(Component)]
pub(super) struct OrderCardText(pub(super) usize, pub(super) HudField);
#[derive(Component)]
pub(super) struct AiRequestText(pub(super) HudField);

#[derive(Component)]
pub(super) struct HudCardField(pub(super) HudField);

pub(super) struct HudOrderLine {
    pub(super) name: String,
    pub(super) timer: String,
    pub(super) requirement: String,
    pub(super) detail: String,
    pub(super) accent: Color,
}
impl HudOrderLine {
    pub(super) fn text(&self, field: HudField) -> &str {
        match field {
            HudField::Name => &self.name,
            HudField::Timer => &self.timer,
            HudField::Requirement => &self.requirement,
            HudField::Detail => &self.detail,
        }
    }
}

pub(super) fn hud_card_node() -> Node {
    Node {
        display: Display::None,
        width: percent(100),
        flex_direction: FlexDirection::Column,
        row_gap: px(3),
        padding: UiRect::axes(px(9), px(6)),
        border: UiRect {
            left: px(3),
            right: px(1),
            top: px(1),
            bottom: px(1),
        },
        border_radius: BorderRadius::all(px(5)),
        ..default()
    }
}

pub(super) fn spawn_hud_card_text<B: Bundle>(
    card: &mut ChildSpawnerCommands,
    marker: impl Fn(HudField) -> B,
) {
    card.spawn((
        Node {
            width: percent(100),
            column_gap: px(8),
            align_items: AlignItems::Start,
            ..default()
        },
        HudCardHeader,
    ))
    .with_children(|header| {
        header.spawn((
            label("", 13.0, TEXT_SECONDARY),
            marker(HudField::Name),
            HudCardField(HudField::Name),
            Node {
                min_width: px(0),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                ..default()
            },
        ));
        header.spawn((
            label("", 14.0, BOOK_ACCENT),
            marker(HudField::Timer),
            HudCardField(HudField::Timer),
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(6), px(2)),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.10, 0.15, 0.20)),
        ));
    });
    card.spawn((
        label("", 16.0, TEXT),
        marker(HudField::Requirement),
        HudCardField(HudField::Requirement),
    ));
    card.spawn((
        label("", 11.0, TEXT_SECONDARY),
        marker(HudField::Detail),
        HudCardField(HudField::Detail),
    ));
}

/// Crowded queues use two lines per card so every department and JOYEUSE
/// remain on screen, including with a larger UI scale. Holds and practice
/// remain in the timer chip; R&D also carries its qualifier there.
pub(super) fn fit_order_queue(
    scale: Option<Res<UiScale>>,
    cameras: Query<&Camera>,
    mut nodes: Query<
        (
            &mut Node,
            Option<&OrderSlot>,
            Has<AiRequestSlot>,
            Has<HudCardHeader>,
            Option<&HudCardField>,
            Has<OrderQueue>,
        ),
        Or<(
            With<OrderSlot>,
            With<AiRequestSlot>,
            With<HudCardHeader>,
            With<HudCardField>,
            With<OrderQueue>,
        )>,
    >,
    mut fonts: Query<(&HudCardField, &mut TextFont)>,
) {
    let count = nodes
        .iter()
        .filter(|(node, slot, ai, _, _, _)| {
            (slot.is_some() || *ai) && node.display != Display::None
        })
        .count();
    let height = cameras
        .iter()
        .filter(|camera| camera.is_active)
        .find_map(Camera::logical_viewport_size)
        .map_or(768.0, |size| size.y)
        / scale.as_deref().map_or(1.0, |scale| scale.0.max(0.1));
    let dense = count > 4 || 100.0 + count as f32 * 82.0 > height - 32.0;
    for (mut node, slot, ai, header, field, queue) in &mut nodes {
        let mut wanted = (*node).clone();
        if queue {
            wanted.padding = UiRect::all(px(if dense { 8 } else { 12 }));
            wanted.row_gap = px(if dense { 3 } else { 6 });
            wanted.max_width = percent(if dense { 43 } else { 36 });
        } else if slot.is_some() || ai {
            wanted.padding =
                UiRect::axes(px(if dense { 7 } else { 9 }), px(if dense { 2 } else { 6 }));
            wanted.row_gap = px(if dense { 0 } else { 3 });
        } else if header {
            wanted.column_gap = px(if dense { 6 } else { 8 });
        } else if let Some(field) = field {
            match field.0 {
                HudField::Detail => {
                    wanted.display = if dense { Display::None } else { Display::Flex };
                }
                HudField::Timer => {
                    wanted.padding =
                        UiRect::axes(px(if dense { 5 } else { 6 }), px(if dense { 1 } else { 2 }));
                }
                _ => {}
            }
        }
        if *node != wanted {
            *node = wanted;
        }
    }
    for (field, mut font) in &mut fonts {
        let wanted = match field.0 {
            HudField::Name => {
                if dense {
                    12.0
                } else {
                    13.0
                }
            }
            HudField::Timer => {
                if dense {
                    12.0
                } else {
                    14.0
                }
            }
            HudField::Requirement => {
                if dense {
                    14.0
                } else {
                    16.0
                }
            }
            HudField::Detail => 11.0,
        };
        if font.font_size != bevy::text::FontSize::Px(wanted) {
            font.font_size = bevy::text::FontSize::Px(wanted);
        }
    }
}

pub(super) fn hud_order_line(
    member: &CrewMember,
    order: &Order,
    development: bool,
    held: bool,
    db: &ChemDb,
) -> HudOrderLine {
    let practice = member.name == "Practice Customer";
    let remaining = order.remaining().ceil() as u32;
    let department = Department::from_role(&member.role);
    let accent = if held {
        LABEL_INK
    } else if !development && !practice && order.remaining() < 30.0 {
        Color::srgb(1.0, 0.66, 0.52)
    } else {
        department.map_or(BOOK_ACCENT, shop::accent)
    };
    HudOrderLine {
        name: member.name.clone(),
        timer: if held {
            "HOLD".into()
        } else if practice {
            "PRACTICE".into()
        } else if development {
            format!("{}:{:02} R&D", remaining / 60, remaining % 60)
        } else {
            format!("{}:{:02}", remaining / 60, remaining % 60)
        },
        requirement: crate::order_intake::requirements(order, db),
        detail: if held {
            "SECURITY HOLD - delivery paused".into()
        } else if practice {
            "UNTIMED PRACTICE".into()
        } else {
            format!(
                "{}  |  {}",
                department.map_or(member.role.as_str(), |d| d.label()),
                if development {
                    "OPTIONAL R&D"
                } else if remaining < 30 {
                    "DUE SOON"
                } else {
                    "ACCEPTED"
                }
            )
        },
        accent,
    }
}

/// The one line that tells the player which shift this is and whether the lab
/// is taking requests.
///
/// Pure so all three wordings can be checked at once. There is still no phase
/// clock - the sign and the shift boundary are both the player's own, worked
/// at the standing board - but the number is what turns "another order" into
/// "shift six", which is the whole reason shifts came back.
pub(super) fn accepting_banner_line(shift: &Shift) -> String {
    let state = if shift.called {
        "CLOSED OUT - debrief at the board"
    } else if shift.accepting_orders {
        "OPEN - crew are coming in"
    } else {
        "CLOSED - not accepting requests"
    };
    // A drain nobody can see is indistinguishable from a bug, and this is the
    // one line already on screen saying the lab is shut. `closure_pressure` is
    // points already taken from every department, so it reads as a running
    // total rather than a warning the player has to interpret. Zero whenever
    // the lab is open, so the open banner is untouched - see
    // `shift::impatience`.
    let souring = match shift.closure_pressure {
        0 => String::new(),
        points => format!("  |  departments souring (-{points})"),
    };
    format!("SHIFT {}  |  {state}{souring}", shift.shift_number)
}

pub(super) fn update_phase_banner(
    shift: Res<Shift>,
    banner: BannerText,
    session: Option<Res<crate::session::SessionKind>>,
) {
    let line = if session.as_deref() == Some(&crate::session::SessionKind::Training) {
        "TRAINING | UNTIMED PRACTICE".to_string()
    } else {
        accepting_banner_line(&shift)
    };
    let mut banner = banner.into_inner();
    if banner.0 != line {
        banner.0 = line;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_order_queue(
    db: Res<ChemDb>,
    settings: Option<Res<crate::settings::Settings>>,
    instructions: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    shift: Res<Shift>,
    orders: Query<(
        &CrewMember,
        &Order,
        Has<DevelopmentOrder>,
        Has<crate::security_case::OrderHold>,
    )>,
    waiting: Query<(&CrewMember, &crate::order_intake::AwaitingConversation)>,
    mut slots: Query<(&OrderSlot, &mut Node, &mut BorderColor)>,
    mut labels: Query<
        (&OrderCardText, &mut Text, &mut TextColor),
        (Without<ShiftReadout>, Without<PleaLine>),
    >,
    readout: ShiftText,
    plea_line: PleaText,
) {
    let mut accepted: Vec<_> = orders.iter().collect();
    accepted.sort_by(|a, b| {
        a.1.remaining()
            .total_cmp(&b.1.remaining())
            .then(a.0.name.cmp(&b.0.name))
    });
    let lines: Vec<_> = accepted
        .iter()
        .map(|(member, order, development, held)| {
            hud_order_line(member, order, *development, *held, &db)
        })
        .collect();
    for (slot, mut node, mut border) in &mut slots {
        let entry = lines.get(slot.0);
        let display = if entry.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        if let Some(entry) = entry {
            let wanted = BorderColor::all(entry.accent.with_alpha(0.65));
            if *border != wanted {
                *border = wanted;
            }
        }
    }
    for (label, mut text, mut color) in &mut labels {
        let Some(line) = lines.get(label.0) else {
            continue;
        };
        let next = font_safe_text(line.text(label.1));
        if text.0 != next {
            text.0 = next;
        }
        let wanted = match label.1 {
            HudField::Timer => line.accent,
            HudField::Requirement => TEXT,
            _ => TEXT_SECONDARY,
        };
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
    let mut visitors: Vec<_> = waiting.iter().collect();
    visitors.sort_by_key(|(_, p)| p.id);
    let calls = visitors
        .iter()
        .map(|(member, p)| {
            format!(
                "{} / {} window\n{}",
                member.name,
                if member.role == "Medical" {
                    "Medical"
                } else {
                    "Public"
                },
                if p.arrived {
                    "WAITING TO SPEAK"
                } else {
                    "ON THE WAY"
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let (mut plea_text, mut plea_node) = plea_line.into_inner();
    plea_node.display = if calls.is_empty() {
        Display::None
    } else {
        Display::Flex
    };
    if plea_text.0 != calls {
        plea_text.0 = calls;
    }
    let extra = accepted.len().saturating_sub(ORDER_SLOTS);
    let summary = format!(
        "{} active{}  |  {}: Crew & orders\n{} delivered  /  {} botched",
        accepted.len(),
        if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        },
        crate::local_input::presentation::binding_label(
            "{social}",
            settings
                .as_deref()
                .map_or(KeyCode::KeyN, |s| s.bindings.social),
            instructions.as_deref()
        ),
        shift.succeeded,
        shift.botched
    );
    let mut readout = readout.into_inner();
    if readout.0 != summary {
        readout.0 = summary;
    }
}

pub(super) fn update_ai_request_slot(
    cards: Query<&crate::rogue_ai::AiRequestCard>,
    slot: Single<(&mut Node, &mut BorderColor), With<AiRequestSlot>>,
    mut labels: Query<(&AiRequestText, &mut Text, &mut TextColor)>,
) {
    let (mut node, mut border) = slot.into_inner();
    let card = cards.iter().next();
    let display = if card.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != display {
        node.display = display;
    }
    let Some(card) = card else {
        return;
    };
    let line = HudOrderLine {
        name: "JOYEUSE".into(),
        timer: format!("{}:{:02}", card.seconds / 60, card.seconds % 60),
        requirement: format!("{}u {}", card.units, card.reagent),
        detail: "BRIDGE CORE INTAKE".into(),
        accent: if card.seconds < 30 {
            Color::srgb(1.0, 0.66, 0.52)
        } else {
            LABEL_INK
        },
    };
    let wanted = BorderColor::all(line.accent.with_alpha(0.65));
    if *border != wanted {
        *border = wanted;
    }
    for (label, mut text, mut color) in &mut labels {
        let next = font_safe_text(line.text(label.0));
        if text.0 != next {
            text.0 = next;
        }
        let wanted = match label.0 {
            HudField::Timer => line.accent,
            HudField::Requirement => TEXT,
            _ => TEXT_SECONDARY,
        };
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
}

// ---------------------------------------------------------------------------
// Discovery toast
// ---------------------------------------------------------------------------

/// A purchase the mailbox had no room for.
pub(super) fn announce_mailbox_full(
    mut refused: MessageReader<crate::mailbox::MailboxFull>,
    mut toasts: MessageWriter<ShowToast>,
) {
    if refused.read().last().is_some() {
        toasts.write(ShowToast {
            kicker: "",
            title: "Mailbox full".to_string(),
            subtitle: String::new(),
            background: Color::srgba(0.24, 0.12, 0.09, 0.94),
        });
    }
}

/// Which room the chemist is standing in.
///
/// Worth a line of screen for the same reason the rooms are tinted: the lab is
/// five rooms now, and a player who has walked through two doorways looking for
/// the grinder should not have to work out where they ended up from the wall
/// colour. Top-left is the one free corner - orders sit top-right, the radio
/// bottom-left and vitals bottom-right.
#[derive(Component)]
pub(super) struct RoomLabel;

pub(super) fn spawn_room_label(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(16),
                left: px(16),
                padding: UiRect::axes(px(10), px(6)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.08, 0.70)),
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(13.0),
                TextColor(TEXT_DIM),
                RoomLabel,
            ));
        });
}

pub(super) fn update_room_label(
    chemists: Query<&Transform, With<LocalPlayer>>,
    mut labels: Query<&mut Text, With<RoomLabel>>,
    areas: Res<crate::lab::WalkableAreas>,
) {
    let Ok(chemist) = chemists.single() else {
        return;
    };
    // Doorways fall outside every room rectangle, so mid-stride there is no
    // room to name. Holding the last one beats blinking the label off and on
    // every time the player crosses a threshold.
    let Some(room) = areas.room_at(chemist.translation) else {
        return;
    };
    for mut text in &mut labels {
        if text.0 != room {
            text.0 = room.to_string();
        }
    }
}
