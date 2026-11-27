//! The mailbox and delivery window panels.

use super::*;

/// How full the mailbox is and who is on the way to it.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Deliveries {
    /// Spaces taken by what is already in.
    pub(super) in_box: usize,
    /// Further spaces what is on the way will take, once it stacks.
    pub(super) arriving: usize,
    /// Courier and what they are bringing.
    pub(super) coming: Vec<(String, String)>,
}

pub(super) fn deliveries(view: &StorageView) -> Deliveries {
    use crate::containers::{spaces, stack_key_of};
    let held: Vec<_> = view
        .kinds
        .iter()
        .filter(|(_, machine)| machine.kind == MachineKind::Mailbox)
        .map(|(entity, _)| entity)
        .min()
        .map_or_else(Vec::new, |mailbox| stored_in(mailbox, &view.stored))
        .into_iter()
        .map(|item| stack_key_of(&view.parts, item))
        .collect();
    let on_the_way = view
        .parcels
        .iter()
        .flat_map(|(_, parcel)| parcel.items.iter().copied());
    let in_box = spaces(held.iter().copied());
    let mut coming: Vec<_> = view
        .parcels
        .iter()
        .map(|(member, parcel)| (member.name.clone(), parcel.contents.clone()))
        .collect();
    coming.sort();
    Deliveries {
        in_box,
        arriving: spaces(held.into_iter().chain(on_the_way)) - in_box,
        coming,
    }
}

/// The mailbox: how full it is, then what is in it.
///
/// Spaces a courier is still walking over with show on the bar, dimmer, so a
/// box that looks half empty never surprises anyone by being full.
pub(super) fn mailbox_body(
    panel: &mut ChildSpawnerCommands,
    stored: &[StoredItem],
    deliveries: &Deliveries,
    icons: &BookIconAssets,
) {
    let accent = machine_accent(MachineKind::Mailbox);
    let title = section_title_color(MachineKind::Mailbox);
    mailbox_gauge(panel, deliveries);
    panel.spawn(label("IN THE BOX", 13.0, title));
    if stored.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(12), px(10)),
                    border_radius: BorderRadius::all(px(6)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|row| {
                row.spawn(label("Empty", 14.0, TEXT_DIM));
            });
    }
    stored_item_rows(panel, stored, accent, icons);
}

/// "7 / 12" over a bar: posted spaces solid, spaces on the way dim.
pub(super) fn mailbox_gauge(panel: &mut ChildSpawnerCommands, deliveries: &Deliveries) {
    use crate::mailbox::MAILBOX_CAPACITY;
    let accent = machine_accent(MachineKind::Mailbox);
    let coming = deliveries.arriving;
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(14)),
                border_radius: BorderRadius::all(px(6)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|gauge| {
            gauge
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(
                        "MAILBOX",
                        13.0,
                        section_title_color(MachineKind::Mailbox),
                    ));
                    header.spawn(label(
                        format!("{} / {MAILBOX_CAPACITY}", deliveries.in_box),
                        17.0,
                        if deliveries.in_box + coming >= MAILBOX_CAPACITY {
                            Color::srgb(1.0, 0.68, 0.54)
                        } else {
                            TEXT
                        },
                    ));
                });
            gauge
                .spawn(Node {
                    width: percent(100),
                    column_gap: px(4),
                    ..default()
                })
                .with_children(|bar| {
                    for slot in 0..MAILBOX_CAPACITY {
                        bar.spawn((
                            Node {
                                flex_grow: 1.0,
                                height: px(7),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(if slot < deliveries.in_box {
                                accent
                            } else if slot < deliveries.in_box + coming {
                                accent.with_alpha(0.35)
                            } else {
                                SECTION_BG
                            }),
                        ));
                    }
                });
        });
}

/// The window's view of incoming mail: how full the box is, then each courier
/// on the way.
pub(super) fn deliveries_section(panel: &mut ChildSpawnerCommands, deliveries: &Deliveries) {
    let accent = machine_accent(MachineKind::Mailbox);
    panel.spawn(label(
        "DELIVERIES",
        13.0,
        section_title_color(MachineKind::DeliveryWindow),
    ));
    mailbox_gauge(panel, deliveries);
    for (courier, contents) in &deliveries.coming {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(12), px(9)),
                    row_gap: px(4),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
                BorderColor::all(accent.with_alpha(0.5)),
            ))
            .with_children(|row| {
                row.spawn(Node {
                    column_gap: px(10),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|name| {
                    name.spawn(label(courier, 16.0, TEXT));
                    name.spawn(label("On the way", 13.0, TEXT_SECONDARY));
                });
                row.spawn(label(contents, 13.0, TEXT));
            });
    }
}

/// The counter tray.
///
/// There are no buttons to hand anything over: the window matches on its own
/// the moment somebody at the counter wants what is in it. So the panel's job
/// is to say what will happen and, when nothing does, why not.
pub(super) type DeliverySlotView<'a> = (
    MachineSlot,
    Option<Entity>,
    Option<&'a Container>,
    Option<&'a crate::labels::Label>,
    bool,
);

/// One person at the delivery window being worked, as its panel lists them.
#[derive(Clone, PartialEq)]
pub(super) struct WindowVisitor {
    pub(super) entity: Entity,
    pub(super) name: String,
    pub(super) role: String,
    /// Waiting to be heard at the hatch, with the request to ask for.
    pub(super) request: Option<u64>,
    /// What their accepted order asks for.
    pub(super) wants: Option<String>,
}

/// Everyone at `window`'s lane who is waiting on the chemist, people to hear
/// first. The hatch's glass is between them, so this list is how they are
/// reached.
pub(super) fn window_visitors(
    window: Entity,
    view: &StorageView,
    db: &ChemDb,
) -> Vec<WindowVisitor> {
    let Ok(at) = view.placed.get(window) else {
        return Vec::new();
    };
    let lane = view
        .stations
        .as_deref()
        .and_then(|stations| stations.lane_at(at.translation))
        .unwrap_or(crate::lab::DeliveryLane::Public);
    let mut visitors: Vec<_> = view
        .crowd
        .iter()
        .filter(|(_, member, waiting, _, counter, _)| {
            // The order HUD's rule where the counter has not said.
            let theirs = counter.map_or(
                if member.role == "Medical" {
                    crate::lab::DeliveryLane::Medical
                } else {
                    crate::lab::DeliveryLane::Public
                },
                |counter| counter.0,
            );
            theirs == lane && waiting.is_none_or(|waiting| waiting.arrived)
        })
        .map(
            |(entity, member, waiting, order, _, standing)| WindowVisitor {
                entity,
                name: member.name.clone(),
                role: member.role.clone(),
                request: waiting
                    .filter(|_| crate::order_intake::at_window_front(at, standing.translation))
                    .map(|waiting| waiting.id),
                wants: order.map(|order| crate::order_intake::requirements(order, db)),
            },
        )
        .collect();
    visitors.sort_by(|a, b| {
        b.request
            .is_some()
            .cmp(&a.request.is_some())
            .then_with(|| a.name.cmp(&b.name))
    });
    visitors
}

/// A small status tag, the reaction monitor's style.
pub(super) fn status_badge(parent: &mut ChildSpawnerCommands, text: &str, tone: Color) {
    parent
        .spawn((
            Node {
                padding: UiRect::axes(px(8), px(4)),
                border_radius: BorderRadius::all(px(4)),
                ..default()
            },
            BackgroundColor(tone.with_alpha(0.10)),
        ))
        .with_children(|badge| {
            badge.spawn(label(text, 12.0, tone));
        });
}

/// The hatch: who is at it, then the three trays on its sill.
pub(super) fn delivery_window_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    slots: [DeliverySlotView<'_>; 3],
    visitors: &[WindowVisitor],
    deliveries: &Deliveries,
) {
    let accent = machine_accent(MachineKind::DeliveryWindow);
    let title = section_title_color(MachineKind::DeliveryWindow);
    let waiting_tone = Color::srgb(0.96, 0.77, 0.42);
    panel.spawn(label("AT THE WINDOW", 13.0, title));
    if visitors.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(12), px(10)),
                    border_radius: BorderRadius::all(px(6)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|row| {
                row.spawn(label("Nobody waiting", 14.0, TEXT_DIM));
            });
    }
    for visitor in visitors {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(12), px(9)),
                    column_gap: px(14),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
                BorderColor::all(if visitor.request.is_some() {
                    waiting_tone
                } else {
                    accent.with_alpha(0.4)
                }),
            ))
            .with_children(|row| {
                row.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    row_gap: px(4),
                    ..default()
                })
                .with_children(|copy| {
                    copy.spawn(Node {
                        column_gap: px(10),
                        align_items: AlignItems::Center,
                        ..default()
                    })
                    .with_children(|name| {
                        name.spawn(label(&visitor.name, 16.0, TEXT));
                        name.spawn(label(&visitor.role, 13.0, TEXT_SECONDARY));
                    });
                    match (&visitor.request, &visitor.wants) {
                        (Some(_), _) => {
                            copy.spawn(label("Waiting to speak", 13.0, waiting_tone));
                        }
                        (None, Some(wants)) => {
                            copy.spawn(Node {
                                column_gap: px(10),
                                flex_wrap: FlexWrap::Wrap,
                                ..default()
                            })
                            .with_children(|order| {
                                order.spawn(label(wants, 13.0, TEXT));
                                order.spawn((
                                    label("", 13.0, accent),
                                    crate::order_intake::ui::Countdown(visitor.entity),
                                ));
                            });
                        }
                        (None, None) => {
                            copy.spawn(label("Waiting", 13.0, TEXT_DIM));
                        }
                    }
                });
                if let Some(id) = visitor.request {
                    row.spawn(styled_button(
                        "Hear request",
                        PanelAction::HearRequest(visitor.entity, id),
                        ButtonTone::Primary,
                    ));
                }
            });
    }

    panel.spawn(label("TRAYS", 13.0, title));
    panel
        .spawn(Node {
            width: percent(100),
            column_gap: px(8),
            align_items: AlignItems::Stretch,
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|tray| {
            for (slot, entity, loaded, marked, reacting) in slots {
                delivery_slot_card(tray, db, slot, entity, loaded, marked, reacting);
            }
        });

    deliveries_section(panel, deliveries);
}

pub(super) fn delivery_slot_card(
    tray: &mut ChildSpawnerCommands,
    db: &ChemDb,
    slot: MachineSlot,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    let slot_name = match slot {
        MachineSlot::A => "A",
        MachineSlot::B => "B",
        MachineSlot::C => "C",
    };
    let (status, tone) = match loaded {
        None => ("EMPTY", TEXT_DIM),
        Some(container) if container.solution.is_empty() => ("NOTHING IN IT", TEXT_DIM),
        Some(_) if reacting => ("REACTING", Color::srgb(0.95, 0.88, 0.45)),
        Some(_) => ("AWAITING MATCH", GOOD_TEXT),
    };
    tray.spawn((
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(12)),
            row_gap: px(8),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(INSET_BG),
    ))
    .with_children(|card| {
        card.spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                format!("TRAY {slot_name}"),
                13.0,
                section_title_color(MachineKind::DeliveryWindow),
            ));
            status_badge(header, status, tone);
        });
        card.spawn(Node {
            column_gap: px(10),
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|item| {
            beaker_preview(item, container_entity);
            item.spawn(Node {
                flex_direction: FlexDirection::Column,
                min_width: px(0),
                row_gap: px(3),
                ..default()
            })
            .with_children(|copy| {
                let Some(container) = loaded else {
                    copy.spawn(label("Empty", 14.0, TEXT_DIM));
                    return;
                };
                match marked.filter(|marked| !marked.0.trim().is_empty()) {
                    Some(marked) => copy.spawn(label(format!("\"{}\"", marked.0), 15.0, LABEL_INK)),
                    None => copy.spawn(label(container.kind.label(), 15.0, TEXT)),
                };
                copy.spawn(label(
                    format!(
                        "{} / {}",
                        container.solution.total_volume(),
                        container.kind.capacity()
                    ),
                    13.0,
                    TEXT_SECONDARY,
                ));
            });
        });
        let Some(container) = loaded else {
            return;
        };
        let contents = container
            .solution
            .iter()
            .map(|(reagent, quantity)| format!("{quantity} {}", db.reagents.get(reagent).name))
            .collect::<Vec<_>>()
            .join(" · ");
        if !contents.is_empty() {
            card.spawn(label(contents, 13.0, TEXT));
            card.spawn(label(
                format!(
                    "pH {:.2}  ·  {:.0}% pure",
                    container.solution.ph(),
                    container.solution.average_purity() * 100.0
                ),
                12.0,
                Color::srgb(0.66, 0.78, 0.92),
            ));
        }
        card.spawn(styled_button(
            "Eject",
            PanelAction::Eject(slot),
            ButtonTone::Utility,
        ))
        .insert(TooltipSource::new(
            format!("Eject tray {slot_name}"),
            "Return this container to the chemist without changing its contents.",
        ));
    });
}

/// Shared contents readout for whatever is sitting in the machine's slot.
#[allow(clippy::too_many_arguments)]
pub(super) fn container_readout(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
    show_empty_button: bool,
) {
    card(panel, "Loaded container", |section| {
        section.spawn(row()).with_children(|preview_row| {
            beaker_preview(preview_row, container_entity);
            preview_row
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    flex_grow: 1.0,
                    ..default()
                })
                .with_children(|column| {
                    let Some(container) = loaded else {
                        column.spawn(label("No container loaded", 14.0, TEXT_DIM));
                        return;
                    };

                    column.spawn(label(
                        format!(
                            "{}   {} / {}",
                            container.kind.label(),
                            container.solution.total_volume(),
                            container.kind.capacity()
                        ),
                        15.0,
                        TEXT,
                    ));

                    // Under the real readout, never instead of it. The
                    // chemist always knows what they made; the label is what
                    // everyone *else* will read, and seeing both at once is
                    // the point of showing it here at all.
                    if let Some(marked) = marked.filter(|marked| !marked.0.trim().is_empty()) {
                        column.spawn(label(format!("Marked \"{}\"", marked.0), 13.0, LABEL_INK));
                    }

                    if container.solution.is_empty() {
                        column.spawn(label("Empty.", 14.0, TEXT_DIM));
                    } else {
                        column.spawn(label(
                            format!(
                                "pH {:.2}   ·   purity {:.0}%   ·   {}",
                                container.solution.ph(),
                                container.solution.average_purity() * 100.0,
                                container.solution.temperature
                            ),
                            13.0,
                            Color::srgb(0.66, 0.78, 0.92),
                        ));
                        for (reagent, quantity) in container.solution.iter() {
                            column.spawn(label(
                                format!(
                                    "{}  {}   ({:.0}% pure)",
                                    quantity,
                                    db.reagents.get(reagent).name,
                                    container.solution.purity_of(reagent) * 100.0
                                ),
                                14.0,
                                TEXT,
                            ));
                        }
                    }

                    // Some recipes take real seconds. The numbers above are already
                    // moving while one runs - that is the actual readout - but a
                    // chemist watching them needs to know the difference between
                    // "not finished yet" and "this is all you are getting".
                    if reacting {
                        column.spawn(label("Still reacting…", 13.0, GOOD_TEXT));
                    }

                    column.spawn(row()).with_children(|row| {
                        row.spawn(styled_button(
                            "Eject",
                            PanelAction::Eject(MachineSlot::A),
                            ButtonTone::Utility,
                        ));
                        if show_empty_button {
                            hold_to_empty(row, "Empty", MachineSlot::A);
                        }
                    });
                });
        });
    });
}

// ---------------------------------------------------------------------------
// Reference book
// ---------------------------------------------------------------------------
