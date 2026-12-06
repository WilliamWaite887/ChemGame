//! The Grinder panel: the hopper's plants on the left, the beaker they grind
//! into on the right.

use super::*;
use crate::containers::StackKey;
use super::locker::{quality_pips, yield_chips, yield_line};
use crate::machines::HOPPER_CAPACITY;
use crate::produce::ProduceKind;

/// The line's fixed height, so loading a plant or filling the beaker never
/// moves a button.
const LINE_HEIGHT: f32 = 268.0;
const BEAKER_WIDTH: f32 = 250.0;
const HOPPER_COLUMNS: u16 = 4;

/// The plant a stored item is, and its kind, if it is produce.
fn kind_of<'a>(
    catalog: &'a ProduceCatalog,
    item: &StoredItem,
) -> Option<(Produce, &'a ProduceKind)> {
    match item.stack {
        Some(StackKey::Produce(produce)) => Some((produce, catalog.get(produce.0))),
        _ => None,
    }
}

pub(super) fn grinder_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    catalog: Option<&ProduceCatalog>,
    hopper: &[StoredItem],
    beaker: Option<Entity>,
    loaded: Option<&Container>,
) {
    let Some(catalog) = catalog else {
        return;
    };
    let title = section_title_color(MachineKind::Grinder);
    let room = loaded.map(|c| c.solution.available_volume());
    // What Grind all adds: plant by plant, in the order the server takes them,
    // skipping any that no longer fit. Soil residue is server-only, so a dirty
    // plant can still come up a few units short of this.
    let mut queue: Vec<_> = hopper.iter().collect();
    queue.sort_by_key(|item| item.item.to_bits());
    let mut left = room.unwrap_or(Units::ZERO);
    let mut adds = Units::ZERO;
    for (produce, kind) in queue.iter().filter_map(|item| kind_of(catalog, item)) {
        let total = kind.total_yield(produce.1);
        if total <= left {
            left -= total;
            adds += total;
        }
    }

    panel
        .spawn(Node {
            width: percent(100),
            height: px(LINE_HEIGHT),
            flex_shrink: 0.0,
            column_gap: px(10),
            ..default()
        })
        .with_children(|line| {
            let tiles = stacks(hopper);
            station(
                line,
                Node {
                    flex_grow: 1.0,
                    ..default()
                },
                header("HOPPER".into(), title, format!("{} / {HOPPER_CAPACITY}", tiles.len())),
                |p| {
                    p.spawn(Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        display: Display::Grid,
                        grid_template_columns: RepeatedGridTrack::fr(HOPPER_COLUMNS, 1.0),
                        grid_template_rows: RepeatedGridTrack::fr(
                            HOPPER_CAPACITY.div_ceil(HOPPER_COLUMNS as usize) as u16,
                            1.0,
                        ),
                        row_gap: px(6),
                        column_gap: px(6),
                        ..default()
                    })
                    .with_children(|grid| {
                        for index in 0..HOPPER_CAPACITY {
                            match tiles.get(index).and_then(|(item, count)| {
                                kind_of(catalog, item).map(|plant| (*item, *count, plant))
                            }) {
                                Some((item, count, (produce, kind))) => {
                                    let fits = room
                                        .is_some_and(|room| kind.total_yield(produce.1) <= room);
                                    produce_tile(grid, db, icons, item, count, produce, kind, fits);
                                }
                                None => {
                                    grid.spawn(empty_space());
                                }
                            }
                        }
                    });
                },
            );
            beaker_station(line, db, icons, beaker, loaded, adds, title);
        });
}

/// A station's title on the left and a reading on the right.
fn header(title: String, color: Color, reading: String) -> impl Bundle {
    (
        Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            ..default()
        },
        children![label(title, 13.0, color), label(reading, 13.0, TEXT)],
    )
}

/// One titled column of the line, on the section background.
fn station(
    line: &mut ChildSpawnerCommands,
    node: Node,
    title: impl Bundle,
    build: impl FnOnce(&mut ChildSpawnerCommands),
) {
    line.spawn((
        Node {
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            padding: UiRect::all(px(10)),
            border_radius: BorderRadius::all(px(6)),
            ..node
        },
        BackgroundColor(SECTION_BG),
    ))
    .with_children(|column| {
        column.spawn(title);
        build(column);
    });
}

/// One stack in the hopper. The face grinds one of it; the corner button
/// hands one back.
#[allow(clippy::too_many_arguments)]
fn produce_tile(
    grid: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    item: &StoredItem,
    count: usize,
    produce: Produce,
    kind: &ProduceKind,
    fits: bool,
) {
    let tone = if fits {
        ButtonTone::Choice
    } else {
        ButtonTone::Disabled
    };
    let (face, edge) = button_colors(tone, Interaction::None, false);
    let [r, g, b] = kind.color;
    let tint = Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55);
    let quality = produce.1;
    grid.spawn(Node {
        min_width: px(0),
        ..default()
    })
    .with_children(|cell| {
        cell.spawn((
            Button,
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: px(3),
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(face),
            BorderColor::all(edge),
            tone,
            PanelAction::Grind(Some(produce)),
            TooltipSource::new(
                format!("{} {}", quality.label(), kind.name),
                yield_line(db, kind, quality),
            ),
            accessibility_label(format!("Grind one {}", kind.name), Role::Button),
        ))
        .with_children(|face| {
            face.spawn(portrait(icons, ItemArt::Produce(kind.id), 52.0, 39.0));
            face.spawn((
                label(kind.name.clone(), 12.0, if fits { tint } else { TEXT_DIM }),
                Node {
                    max_width: percent(100),
                    overflow: Overflow::clip(),
                    ..default()
                },
                TextLayout::default().with_no_wrap(),
            ));
            yield_chips(face, db, kind, quality);
            face.spawn(label(
                if fits {
                    format!("x{count}")
                } else {
                    format!("x{count}  No room")
                },
                11.0,
                if fits { TEXT } else { ERROR_TEXT },
            ));
        });
        cell.spawn(quality_pips(quality));
        cell.spawn(styled_button_with_node(
            "-",
            PanelAction::Take(item.item),
            ButtonTone::Utility,
            Node {
                position_type: PositionType::Absolute,
                top: px(3),
                right: px(3),
                width: px(22),
                height: px(22),
                padding: UiRect::ZERO,
                margin: UiRect::ZERO,
                ..machine_button_node()
            },
        ))
        .insert((
            TooltipSource::new(format!("Take out {}", kind.name), String::new()),
            accessibility_label(format!("Take out one {}", kind.name), Role::Button),
        ));
    });
}

/// The beaker the hopper grinds into: how full, what is in it, Grind all,
/// and the ways to get it back out.
fn beaker_station(
    line: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    beaker: Option<Entity>,
    loaded: Option<&Container>,
    adds: Units,
    title: Color,
) {
    let heading = header(
        loaded.map_or("BEAKER".into(), |c| c.kind.label().to_uppercase()),
        title,
        loaded.map_or(String::new(), |c| {
            format!("{} / {}", c.solution.total_volume(), c.solution.max_volume())
        }),
    );
    let node = Node {
        width: px(BEAKER_WIDTH),
        flex_shrink: 0.0,
        ..default()
    };
    station(line, node, heading, |p| {
        // A fixed stage, so loading or swapping never moves anything below.
        p.spawn(Node {
            width: percent(100),
            height: px(66),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|stage| match loaded {
            Some(glass)
                if matches!(glass.kind, ContainerKind::Beaker | ContainerKind::LargeBeaker) =>
            {
                beaker_preview_sized(stage, beaker, 46.0, 56.0);
            }
            Some(glass) => {
                stage.spawn(portrait(icons, ItemArt::Container(glass.kind), 76.0, 57.0));
            }
            None => {
                stage.spawn((
                    ImageNode {
                        image: icons
                            .items
                            .image(ItemArt::Container(ContainerKind::LargeBeaker)),
                        color: Color::srgba(1.0, 1.0, 1.0, 0.3),
                        ..default()
                    },
                    Node {
                        width: px(76),
                        height: px(57),
                        ..default()
                    },
                    Pickable::IGNORE,
                ));
            }
        });
        p.spawn((
            Node {
                width: percent(100),
                flex_grow: 1.0,
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
                padding: UiRect::all(px(6)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(INSET_BG),
            ScrollPane,
        ))
        .with_children(|list| {
            let Some(solution) = loaded.map(|c| &c.solution).filter(|s| !s.is_empty()) else {
                list.spawn(label("Empty", 13.0, TEXT_DIM));
                return;
            };
            for (reagent, amount) in solution.iter() {
                let definition = db.reagents.get(reagent);
                let [r, g, b] = definition.color;
                list.spawn((
                    Node {
                        width: percent(100),
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    children![
                        swatch_chip(Color::srgb(r, g, b)),
                        (
                            label(definition.name.clone(), 13.0, TEXT),
                            Node {
                                flex_grow: 1.0,
                                ..default()
                            },
                        ),
                        label(amount.to_string(), 13.0, BOOK_ACCENT),
                    ],
                ));
            }
        });
        let wide = Node {
            width: percent(100),
            margin: UiRect::ZERO,
            ..machine_button_node()
        };
        p.spawn(styled_button_with_node(
            if adds.is_positive() {
                format!("Grind all  +{adds}")
            } else {
                "Grind all".into()
            },
            PanelAction::Grind(None),
            if adds.is_positive() {
                ButtonTone::Primary
            } else {
                ButtonTone::Disabled
            },
            wide,
        ));
        p.spawn(Node {
            width: percent(100),
            column_gap: px(6),
            ..default()
        })
        .with_children(|row| {
            let half = Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                margin: UiRect::ZERO,
                ..machine_button_node()
            };
            row.spawn(styled_button_with_node(
                "Eject",
                PanelAction::Eject(MachineSlot::A),
                if loaded.is_some() {
                    ButtonTone::Utility
                } else {
                    ButtonTone::Disabled
                },
                half,
            ));
            if loaded.is_some_and(|c| !c.solution.is_empty()) {
                hold_to_empty(row, "Empty", MachineSlot::A);
            } else {
                row.spawn(styled_button(
                    "Empty",
                    PanelAction::Empty(MachineSlot::A),
                    ButtonTone::Disabled,
                ));
            }
        });
    });
}
