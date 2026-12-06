//! The storage locker panel.

use super::*;

/// The shelf.
///
/// Every row is one stored item and a button to get it back. There is no
/// "put in" button on purpose: things go in the way everything else in the lab
/// goes in, by carrying them over and pressing E, and a panel button for it
/// would be a second way to do the thing the walk-up already does.
pub(super) fn locker_body(
    panel: &mut ChildSpawnerCommands,
    stored: &[StoredItem],
    store_key: &str,
    icons: &BookIconAssets,
) {
    let occupied = stacks(stored).len();
    let free = LOCKER_CAPACITY.saturating_sub(occupied);
    let accent = machine_accent(MachineKind::Locker);
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(14)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|capacity| {
            capacity
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: px(5),
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(
                        "SHELF CAPACITY",
                        13.0,
                        section_title_color(MachineKind::Locker),
                    ));
                    header.spawn(label(
                        format!("{occupied} / {LOCKER_CAPACITY} stored"),
                        17.0,
                        TEXT,
                    ));
                });
            capacity
                .spawn(Node {
                    width: percent(100),
                    column_gap: px(4),
                    ..default()
                })
                .with_children(|bar| {
                    for slot in 0..LOCKER_CAPACITY {
                        bar.spawn((
                            Node {
                                flex_grow: 1.0,
                                height: px(7),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(if slot < occupied { accent } else { SECTION_BG }),
                        ));
                    }
                });
            capacity.spawn(label(
                if free == 0 {
                    "Shelf full".to_string()
                } else {
                    format!("{free} spaces free  |  Store · {store_key}")
                },
                13.0,
                if free == 0 {
                    Color::srgb(1.0, 0.68, 0.54)
                } else {
                    TEXT_SECONDARY
                },
            ));
        });
    panel.spawn(label(
        "STORED ITEMS",
        13.0,
        section_title_color(MachineKind::Locker),
    ));
    if stored.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    min_height: px(124),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    row_gap: px(10),
                    padding: UiRect::all(px(18)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|empty| {
                empty.spawn(label("Empty", 18.0, TEXT_DIM));
            });
    }
    stored_item_rows(panel, stored, accent, icons);
}

/// One row per stored item, each with a button to take it back.
pub(super) fn stored_item_rows(
    panel: &mut ChildSpawnerCommands,
    stored: &[StoredItem],
    accent: Color,
    icons: &BookIconAssets,
) {
    for (item, count) in stacks(stored) {
        panel.spawn((Node {
            width: percent(100), flex_shrink: 0.0, align_items: AlignItems::Center,
            padding: UiRect::all(px(12)), column_gap: px(14),
            border: UiRect::left(px(3)), border_radius: BorderRadius::all(px(6)), ..default()
        }, BackgroundColor(INSET_BG), BorderColor::all(accent.with_alpha(0.4))))
        .with_children(|row| {
            stored_portrait(row, icons, item.art, item.liquid, 88.0, 66.0);
            row.spawn(Node {
                flex_direction: FlexDirection::Column, flex_grow: 1.0, flex_basis: px(0),
                min_width: px(0), row_gap: px(6), ..default()
            }).with_children(|copy| {
                copy.spawn(Node { column_gap: px(8), align_items: AlignItems::Center, ..default() })
                    .with_children(|name| {
                        name.spawn(label(&item.name, 17.0, TEXT));
                        if count > 1 { name.spawn(label(format!("×{count}"), 17.0, accent)); }
                    });
                if !item.detail.is_empty() { copy.spawn(label(&item.detail, 14.0, TEXT_SECONDARY)); }
            });
            row.spawn(styled_button("Take", PanelAction::Take(item.item), ButtonTone::Primary))
                .insert((TooltipSource::new(format!("Take {}", item.name), "Moves this item into a free carry slot, or sets it down beside you if you are full."), accessibility_label(format!("Take {}", item.name), Role::Button)));
        });
    }
}
