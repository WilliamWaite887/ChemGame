//! The backpack panel and the bench's carried-items footer.

use super::*;

/// What clicking a carry slot does: the new selection, and the move to send.
///
/// Pure so the three-way rule can be checked without a panel to click on.
/// `occupied` is whether the clicked slot had something in it when its cell
/// was drawn.
pub(super) fn carry_slot_click(
    selected: Option<CarrySlot>,
    clicked: CarrySlot,
    occupied: bool,
) -> (Option<CarrySlot>, Option<(CarrySlot, CarrySlot)>) {
    match selected {
        // Clicking the picked-up slot again puts it back down. Always a way
        // out of a selection without moving anything.
        Some(from) if from == clicked => (None, None),
        Some(from) => (None, Some((from, clicked))),
        // Picking up an empty slot would arm a move that could only ever be a
        // no-op, and leave the panel claiming to hold nothing.
        None => (occupied.then_some(clicked), None),
    }
}

/// The backpack screen: two hands and four pack slots, and what is in them.
///
/// Click a slot to pick it up, click another to move it there. Two full slots
/// swap. Clicking the picked-up slot again puts it back down, so there is
/// always a way out of a selection without moving anything.
///
/// Drag-and-drop was the alternative and is worse here: it needs pointer
/// capture, a drag ghost and a drop-target hit test, and none of it works on a
/// controller. Click-to-place is the same two presses either way.
pub(super) fn backpack_body(
    columns: &mut ChildSpawnerCommands,
    view: &BookView,
    carried: &[(CarrySlot, StoredItem)],
    icons: &BookIconAssets,
) {
    let held = view.held_slot;
    let item_in = |slot: CarrySlot| {
        carried
            .iter()
            .find(|(carried_slot, _)| *carried_slot == slot)
            .map(|(_, item)| item)
    };

    columns
        .spawn(Node {
            flex_grow: 1.0,
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
            ..default()
        })
        .with_children(|pane| {
            section_header(
                pane,
                icons,
                BookIcon::Inputs,
                "CARRIED",
                "Your hands are visible to everyone in the lab. Your pack is not.",
            );
            if let Some(slot) = held {
                pane.spawn(label(
                    item_in(slot).map_or_else(
                        || "Item no longer available".to_string(),
                        |item| format!("Selected: {}", item.name),
                    ),
                    13.0,
                    BOOK_ACCENT,
                ));
            }

            let pack: Vec<_> = (0..BACKPACK_SLOTS).map(CarrySlot::Pack).collect();
            for (title, blurb, slots) in [
                (
                    "HANDS",
                    "Held in the open. An item here can be used, handed over and seen.",
                    &Hand::ALL.map(CarrySlot::Hand)[..],
                ),
                (
                    "PACK",
                    "Out of sight and out of reach. Nothing in here can be used until it is back in a hand.",
                    &pack[..],
                ),
            ] {
                pane.spawn(label(title, 11.0, BOOK_ACCENT));
                pane.spawn(label(blurb, 12.0, TEXT_DIM));
                pane.spawn((
                    Node {
                        width: percent(100),
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(8),
                        row_gap: px(8),
                        padding: UiRect::all(px(8)),
                        border_radius: BorderRadius::all(px(7)),
                        ..default()
                    },
                    BackgroundColor(BOOK_INSET),
                ))
                .with_children(|grid| {
                    for slot in slots {
                        carry_slot_cell(grid, icons, *slot, item_in(*slot), held, 150.0);
                    }
                });
            }
        });
}

/// Hands and pack along the bottom of a machine panel, so a vessel can be
/// swapped between them and loaded into a tray without closing the machine.
///
/// Click a cell to pick it up, then click a cell to swap with it or a "Load"
/// button to put it in that tray - the same two-click model as the backpack
/// screen, and the load buttons only appear once something is picked up.
pub(super) fn carried_footer(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    kind: MachineKind,
    held: Option<CarrySlot>,
    carried: &[(CarrySlot, StoredItem)],
    occupied: [bool; 3],
    viewer: bool,
) {
    let storage = matches!(kind, MachineKind::Locker | MachineKind::SupplyIntake);
    let trays = match kind {
        MachineKind::DeliveryWindow => 3,
        MachineKind::Packager => 2,
        MachineKind::ChemMaster5000
        | MachineKind::Grinder
        | MachineKind::Analyzer
        | MachineKind::ReactionChamber
        | MachineKind::Locker
        | MachineKind::SupplyIntake => 1,
        MachineKind::StandingBoard
        | MachineKind::Mailbox
        | MachineKind::SynthesisBench
        | MachineKind::GlasswareRack => return,
    };
    panel.spawn(accent_rule(machine_accent(kind)));
    // A picked-up plant goes in the grinder's hopper, not its beaker slot.
    let portable = carried.iter().any(|(at, item)| {
        Some(*at) == held
            && matches!(item.art, ItemArt::Container(kind) if kind != ContainerKind::StockTank)
    });
    let plant = !viewer
        && kind == MachineKind::Grinder
        && held.is_some_and(|slot| {
            carried.iter().any(|(at, item)| {
                *at == slot && matches!(item.stack, Some(crate::containers::StackKey::Produce(_)))
            })
        });
    // No heading or how-to line: the cells explain themselves on hover, and
    // the load buttons only exist once there is something picked up to load.
    if portable || plant {
        panel
            .spawn(Node {
                width: percent(100),
                align_items: AlignItems::Center,
                column_gap: px(8),
                flex_wrap: FlexWrap::Wrap,
                ..default()
            })
            .with_children(|row| {
                for (index, slot) in [MachineSlot::A, MachineSlot::B, MachineSlot::C]
                    .into_iter()
                    .take(trays)
                    .enumerate()
                {
                    if viewer && occupied[index] {
                        continue;
                    }
                    let verb = if occupied[index] && !plant { "Swap" } else { "Load" };
                    let target = if plant {
                        "hopper".to_string()
                    } else if storage {
                        if kind == MachineKind::Locker {
                            "locker".to_string()
                        } else {
                            "intake".to_string()
                        }
                    } else if kind == MachineKind::Packager {
                        ["active slot", "staging tray"][index].to_string()
                    } else if trays == 1 {
                        "machine".to_string()
                    } else {
                        format!("tray {}", ["A", "B", "C"][index])
                    };
                    row.spawn(styled_button(
                        format!("{verb} into {target}"),
                        PanelAction::LoadSlot(slot),
                        ButtonTone::Primary,
                    ));
                }
            });
    }
    carried_grid(panel, icons, held, carried);
}

pub(super) fn carried_grid(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    held: Option<CarrySlot>,
    carried: &[(CarrySlot, StoredItem)],
) {
    let item_in = |slot: CarrySlot| {
        carried
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, item)| item)
    };
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .with_children(|grid| {
            for slot in crate::containers::all_carry_slots() {
                // Hands, then a rule, then the pack: the pair on the left is
                // the pair in the hotbar.
                if slot == CarrySlot::Pack(0) {
                    grid.spawn((
                        Node {
                            width: px(1),
                            margin: UiRect::horizontal(px(4)),
                            ..default()
                        },
                        BackgroundColor(HOTBAR_EDGE),
                    ));
                }
                carry_slot_cell(grid, icons, slot, item_in(slot), held, 108.0);
            }
        });
}

/// The bench uses the same inventory cells, selection, tooltips and two-click
/// move/swap path as every enclosed chemistry machine.
pub(crate) struct BenchInventoryPlugin;
impl Plugin for BenchInventoryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            sync_bench_inventory
                .after(crate::bench::ui::BenchUiUpdate)
                .run_if(in_state(AppState::Playing)),
        );
    }
}

#[derive(Component, Default)]
pub(super) struct BenchInventoryFooter {
    pub(super) shown: Option<BenchInventoryReading>,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct BenchInventoryReading {
    pub(super) selected: Option<CarrySlot>,
    pub(super) active: Hand,
    pub(super) cell_width: u16,
    pub(super) items: Vec<(CarrySlot, StoredItem)>,
}

pub(crate) fn bench_inventory_footer() -> impl Bundle {
    (
        BenchInventoryFooter::default(),
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            row_gap: px(5),
            ..default()
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sync_bench_inventory(
    mut commands: Commands,
    icons: Option<Res<BookIconAssets>>,
    book: Res<BookView>,
    storage: StorageView,
    containers: SlotContents,
    mut footers: Query<(
        Entity,
        &mut BenchInventoryFooter,
        Option<&Children>,
        &ComputedNode,
    )>,
    active: Query<&crate::containers::ActiveHand, With<LocalPlayer>>,
    cells: Query<(Entity, &CarryCell, Option<&Children>, &Interaction)>,
    parents: Query<&ChildOf>,
) {
    if footers.is_empty() {
        return;
    }
    let Some(icons) = icons else { return };
    let carried = carried_items(&storage, &containers);
    let available = footers.iter().next().map_or(0.0, |(_, _, _, node)| {
        node.size().x * node.inverse_scale_factor()
    });
    let cell_width = if available > 0.0 {
        ((available - 46.0) / 6.0).clamp(80.0, 108.0).floor() as u16
    } else {
        108
    };
    let next = BenchInventoryReading {
        selected: book.held_slot,
        active: active.iter().next().map_or(Hand::Right, |h| h.0),
        cell_width,
        items: carried,
    };
    for (entity, mut footer, children, _) in &mut footers {
        if footer.shown.as_ref() == Some(&next) {
            continue;
        }
        if let Some(previous) = &footer.shown {
            let selected = next.selected.or(Some(CarrySlot::Hand(next.active)));
            for (cell, slot, children, interaction) in &cells {
                let mut ancestor = cell;
                let mut belongs = false;
                for _ in 0..8 {
                    let Ok(parent) = parents.get(ancestor) else {
                        break;
                    };
                    ancestor = parent.parent();
                    if ancestor == entity {
                        belongs = true;
                        break;
                    }
                }
                if !belongs {
                    continue;
                }
                let item = next
                    .items
                    .iter()
                    .find(|(s, _)| *s == slot.0)
                    .map(|(_, i)| i);
                let old = previous
                    .items
                    .iter()
                    .find(|(s, _)| *s == slot.0)
                    .map(|(_, i)| i);
                if item != old || previous.cell_width != next.cell_width {
                    // Only non-interactive icon/name children are replaced.
                    // The focused slot, its hover state and navigation survive.
                    if let Some(children) = children {
                        for child in children {
                            commands.entity(*child).despawn();
                        }
                    }
                    paint_carry_cell(
                        &mut commands.entity(cell),
                        &icons,
                        slot.0,
                        item,
                        selected,
                        next.cell_width as f32,
                    );
                } else {
                    carry_cell_tone(
                        &mut commands.entity(cell),
                        item.is_some(),
                        selected == Some(slot.0),
                        *interaction,
                    );
                }
            }
        } else {
            // The initial grid is built once. Its six button entities remain
            // alive until the bench closes, even as items change or move.
            if let Some(children) = children {
                for child in children {
                    commands.entity(*child).despawn();
                }
            }
            commands.entity(entity).with_children(|panel| {
                panel.spawn(accent_rule(machine_accent(MachineKind::SynthesisBench)));
                carried_grid(
                    panel,
                    &icons,
                    next.selected.or(Some(CarrySlot::Hand(next.active))),
                    &next.items,
                );
            });
        }
        footer.shown = Some(next.clone());
    }
}

/// One slot of the backpack screen.
pub(super) fn carry_slot_cell(
    grid: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    slot: CarrySlot,
    item: Option<&StoredItem>,
    held: Option<CarrySlot>,
    width: f32,
) {
    let mut entity = grid.spawn((CarryCell(slot), Button));
    paint_carry_cell(&mut entity, icons, slot, item, held, width);
}

#[derive(Component)]
pub(super) struct CarryCell(pub(super) CarrySlot);

pub(super) fn paint_carry_cell(
    entity: &mut EntityCommands,
    icons: &BookIconAssets,
    slot: CarrySlot,
    item: Option<&StoredItem>,
    held: Option<CarrySlot>,
    width: f32,
) {
    let name = match slot {
        CarrySlot::Hand(hand) => hand.label().to_string(),
        CarrySlot::Pack(index) => format!("Pack {}", index + 1),
    };
    // The bubble says what is in a vessel - the cell has no room for it - and
    // nothing else: no how-to lines, and no bubble at all over anything whose
    // contents are not known.
    let contents = item
        .filter(|item| !item.detail.is_empty())
        .map(|item| format!("{}: {}", item.name, item.detail));
    entity.insert(icon_control(
        PanelAction::CarrySlotClicked(slot, item.is_some()),
        name.clone(),
        contents.clone().unwrap_or_default(),
        width,
        92.0,
    ));
    if contents.is_none() {
        entity.remove::<TooltipSource>();
    }
    // `icon_control` lays its children out in a row, which suits the filter
    // tabs it was written for — an icon beside a count. A slot stacks a
    // caption, the item's icon and its name, or they run together into
    // "Left handEmpty".
    //
    // Overridden with a second `insert` rather than a `Node` in the spawn
    // tuple: two of the same component in one bundle is a **runtime panic**
    // (`Bundle … has duplicate components`), which compiles and tests clean
    // and only fires when the cell is actually drawn.
    entity.insert(Node {
        width: px(width),
        min_height: px(92),
        padding: UiRect::all(px(6)),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::SpaceBetween,
        align_items: AlignItems::Center,
        row_gap: px(2),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(6)),
        overflow: Overflow::clip(),
        ..default()
    });
    // Filled slots stand forward on the ordinary button face; empty ones sink
    // to the darker utility face, so the row reads as "what I have" at a glance
    // instead of six identical grey boxes.
    carry_cell_tone(
        entity,
        item.is_some(),
        held == Some(slot),
        Interaction::None,
    );
    let caption = match slot {
        CarrySlot::Hand(_) => HAND_ACCENT.mix(&TEXT_DIM, 0.35),
        CarrySlot::Pack(_) => TEXT_DIM,
    };
    // About 7px a character at 12pt, inside the padding and border.
    let name_chars = ((width - 14.0) / 7.2) as usize;
    entity.with_children(|cell| {
        cell.spawn((
            label(name, 11.0, caption),
            Node {
                align_self: AlignSelf::Start,
                ..default()
            },
        ));
        // Kept at full height when empty, so every name sits on one line.
        cell.spawn(Node {
            width: percent(100),
            height: px(SLOT_ICON_ROW),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::End,
            ..default()
        })
        .with_children(|icon| {
            if let Some(item) = item {
                stored_portrait(icon, icons, item.art, item.liquid, 44.0, SLOT_ICON_ROW);
            }
        });
        // The label if it has one, else what the thing is; the contents line
        // lives in the hover bubble.
        let (text, color) = match item {
            // Only a written label is quoted (`describe_item`).
            Some(item) if item.name.starts_with('"') => (item.name.clone(), LABEL_INK),
            Some(item) => (item.name.clone(), TEXT),
            None => ("Empty".to_string(), TEXT_DIM.with_alpha(0.6)),
        };
        cell.spawn((
            label(clip_chars(text, name_chars), 12.0, color),
            TextLayout {
                justify: Justify::Center,
                linebreak: LineBreak::NoWrap,
            },
        ));
    });
}

pub(super) fn carry_cell_tone(
    entity: &mut EntityCommands,
    occupied: bool,
    selected: bool,
    interaction: Interaction,
) {
    let tone = if occupied {
        ButtonTone::Choice
    } else {
        ButtonTone::Utility
    };
    let (face, edge) = button_colors(tone, interaction, selected);
    entity.insert((tone, BackgroundColor(face), BorderColor::all(edge)));
    if selected {
        entity.insert((
            Selected,
            BoxShadow(vec![ShadowStyle {
                color: BUTTON_ACTIVE_BORDER.with_alpha(0.35),
                x_offset: px(0),
                y_offset: px(0),
                spread_radius: px(0),
                blur_radius: px(12),
            }]),
        ));
    } else {
        entity.remove::<(Selected, BoxShadow)>();
    }
}
