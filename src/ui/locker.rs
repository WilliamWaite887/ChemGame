//! The storage locker panel, and the item grid it shares with the mailbox.

use super::*;
use crate::containers::StackKey;
use crate::produce::ProduceKind;

const GRID_COLUMNS: u16 = 4;
const TILE_HEIGHT: f32 = 112.0;

/// The shelf: how full it is, then one tile per space.
///
/// There is no "put in" button on purpose: things go in the way everything
/// else in the lab goes in, by carrying them over and pressing E, and a panel
/// button for it would be a second way to do the thing the walk-up already
/// does.
pub(super) fn locker_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    catalog: Option<&ProduceCatalog>,
    stored: &[StoredItem],
    icons: &BookIconAssets,
) {
    let occupied = stacks(stored).len();
    panel
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label("SHELF", 13.0, section_title_color(MachineKind::Locker)));
            header.spawn(label(
                format!("{occupied} / {LOCKER_CAPACITY}"),
                17.0,
                if occupied >= LOCKER_CAPACITY {
                    Color::srgb(1.0, 0.68, 0.54)
                } else {
                    TEXT
                },
            ));
        });
    stored_item_grid(panel, db, catalog, stored, LOCKER_CAPACITY, MachineKind::Locker, icons);
}

/// An empty space in a fixed grid: a dim well, so capacity reads at a glance
/// and the grid never changes shape as it fills.
pub(super) fn empty_space() -> impl Bundle {
    (
        Node {
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(SECTION_BG),
    )
}

/// A plant's quality, as pips pinned to its tile's top-left corner.
pub(super) fn quality_pips(quality: CropQuality) -> impl Bundle {
    let filled = match quality {
        CropQuality::Poor => ERROR_TEXT,
        CropQuality::Fair => Color::srgb(1.0, 0.68, 0.54),
        CropQuality::Good => TEXT_SECONDARY,
        CropQuality::Prime => ORDER_ACCENT,
    };
    (
        Node {
            position_type: PositionType::Absolute,
            top: px(7),
            left: px(7),
            column_gap: px(2),
            ..default()
        },
        Pickable::IGNORE,
        Children::spawn(SpawnIter((0..CropQuality::PIPS).map(move |pip| {
            (
                Node {
                    width: px(5),
                    height: px(5),
                    border_radius: BorderRadius::all(px(1)),
                    ..default()
                },
                BackgroundColor(if pip < quality.pips() {
                    filled
                } else {
                    Color::srgba(1.0, 1.0, 1.0, 0.12)
                }),
                Pickable::IGNORE,
            )
        }))),
    )
}

/// What one plant of this kind and quality grinds to, for a tooltip.
pub(super) fn yield_line(db: &ChemDb, kind: &ProduceKind, quality: CropQuality) -> String {
    kind.yields_at(quality)
        .map(|(id, amount)| format!("{amount} {}", db.reagents.get(id).name))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Colour chips and amounts for what one plant grinds to.
pub(super) fn yield_chips(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    kind: &ProduceKind,
    quality: CropQuality,
) {
    parent.spawn(row()).with_children(|chips| {
        for (id, amount) in kind.yields_at(quality) {
            let [r, g, b] = db.reagents.get(id).color;
            chips.spawn(swatch_chip(Color::srgb(r, g, b)));
            chips.spawn(label(amount.to_string(), 11.0, TEXT_SECONDARY));
        }
    });
}

/// `capacity` tiles: one per stack, in the order they went in, then empty
/// spaces. A tile takes one item from its stack.
pub(super) fn stored_item_grid(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    catalog: Option<&ProduceCatalog>,
    stored: &[StoredItem],
    capacity: usize,
    kind: MachineKind,
    icons: &BookIconAssets,
) {
    let accent = machine_accent(kind);
    let tiles = stacks(stored);
    panel
        .spawn(Node {
            width: percent(100),
            flex_shrink: 0.0,
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::fr(GRID_COLUMNS, 1.0),
            grid_auto_rows: vec![GridTrack::px(TILE_HEIGHT)],
            row_gap: px(6),
            column_gap: px(6),
            ..default()
        })
        .with_children(|grid| {
            for index in 0..capacity.max(tiles.len()) {
                match tiles.get(index) {
                    Some((item, count)) => {
                        stored_tile(grid, db, catalog, item, *count, accent, icons);
                    }
                    None => {
                        grid.spawn(empty_space());
                    }
                }
            }
        });
}

fn stored_tile(
    grid: &mut ChildSpawnerCommands,
    db: &ChemDb,
    catalog: Option<&ProduceCatalog>,
    item: &StoredItem,
    count: usize,
    accent: Color,
    icons: &BookIconAssets,
) {
    let produce = match (item.stack, catalog) {
        (Some(StackKey::Produce(produce)), Some(catalog)) => {
            Some((catalog.get(produce.0), produce.1))
        }
        _ => None,
    };
    // Hover carries only what the tile cannot: a vessel's full contents, or
    // what a plant grinds to.
    let (title, more) = match produce {
        Some((kind, quality)) => (
            format!("{} {}", quality.label(), kind.name),
            yield_line(db, kind, quality),
        ),
        None => (item.name.clone(), item.detail.clone()),
    };
    let (face, edge) = button_colors(ButtonTone::Choice, Interaction::None, false);
    grid.spawn((
        Button,
        Node {
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(4),
            padding: UiRect::all(px(6)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            overflow: Overflow::clip(),
            ..default()
        },
        BackgroundColor(face),
        BorderColor::all(edge),
        ButtonTone::Choice,
        PanelAction::Take(item.item),
        TooltipSource::new(title, more),
        accessibility_label(format!("Take {}", item.name), Role::Button),
    ))
    .with_children(|tile| {
        stored_portrait(tile, icons, item.art, item.liquid, 64.0, 48.0);
        let line = |text: String, size: f32, color: Color| {
            (
                label(text, size, color),
                Node {
                    max_width: percent(100),
                    overflow: Overflow::clip(),
                    ..default()
                },
                TextLayout::default().with_no_wrap(),
                Pickable::IGNORE,
            )
        };
        tile.spawn(line(item.name.clone(), 13.0, TEXT));
        match produce {
            Some((kind, quality)) => {
                yield_chips(tile, db, kind, quality);
                tile.spawn(quality_pips(quality));
            }
            None => {
                tile.spawn(line(item.detail.clone(), 11.0, TEXT_SECONDARY));
            }
        }
        if count > 1 {
            tile.spawn((
                label(format!("x{count}"), 13.0, accent),
                Node {
                    position_type: PositionType::Absolute,
                    top: px(4),
                    right: px(7),
                    ..default()
                },
                Pickable::IGNORE,
            ));
        }
    });
}
