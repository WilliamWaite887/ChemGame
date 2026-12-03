//! World-space department stock chart and priority readout.

use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};

use super::{lettering, Dressed, SignLine};
use crate::{
    interaction::Interactable,
    lab::tb::SupplyBoard,
    orders::{Department, Remedy},
    utility_ai::{supply::stock_name, PublicAidStatus, StockLevel, StockReading},
};

pub(super) const BOARD: Vec2 = Vec2::new(4.60, 1.10);
const BOARD_DEPTH: f32 = 0.06;
const CHART_WIDTH: f32 = 4.24;
const TRACK_WIDTH: f32 = 0.42;
const TRACK_HEIGHT: f32 = 0.43;
const TRACK_BASE: f32 = -0.135;
pub(super) const FOOTER_TALL: f32 = 0.115;

#[derive(Component)]
pub(super) struct BarFill(usize);

#[derive(Component)]
pub(super) enum BoardLine {
    Percent(usize),
    Footer,
}

struct ColumnAssets {
    color: Handle<StandardMaterial>,
    symbol: Handle<Mesh>,
    label: Handle<Mesh>,
}

#[derive(Resource)]
pub(super) struct TickerAssets {
    board: Handle<Mesh>,
    title: Handle<Mesh>,
    rule: Handle<Mesh>,
    track: Handle<Mesh>,
    fill: Handle<Mesh>,
    footer: Handle<Mesh>,
    panel: Handle<StandardMaterial>,
    chrome: Handle<StandardMaterial>,
    muted: Handle<StandardMaterial>,
    text: Handle<StandardMaterial>,
    nominal: Handle<StandardMaterial>,
    advisory: Handle<StandardMaterial>,
    required: Handle<StandardMaterial>,
    columns: [ColumnAssets; 7],
}

pub(super) fn load_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut unlit = |base_color| {
        materials.add(StandardMaterial {
            base_color,
            unlit: true,
            ..default()
        })
    };
    commands.insert_resource(TickerAssets {
        board: meshes.add(Cuboid::new(BOARD.x, BOARD.y, BOARD_DEPTH)),
        title: meshes.add(lettering("DEPARTMENT STOCK", CHART_WIDTH, 0.10)),
        rule: meshes.add(Rectangle::new(CHART_WIDTH, 0.008)),
        track: meshes.add(Rectangle::new(TRACK_WIDTH, TRACK_HEIGHT)),
        fill: meshes.add(Rectangle::new(TRACK_WIDTH - 0.032, TRACK_HEIGHT)),
        footer: meshes.add(Rectangle::new(CHART_WIDTH, 0.155)),
        panel: unlit(Color::srgb(0.035, 0.055, 0.071)),
        chrome: unlit(Color::srgb(0.105, 0.17, 0.205)),
        muted: unlit(Color::srgb(0.082, 0.128, 0.164)),
        text: unlit(Color::srgb(0.84, 0.92, 0.96)),
        nominal: unlit(Color::srgb(0.64, 0.94, 0.70)),
        advisory: unlit(Color::srgb(1.0, 0.79, 0.36)),
        required: unlit(Color::srgb(1.0, 0.53, 0.45)),
        columns: Department::ALL.map(|department| ColumnAssets {
            color: unlit(crate::ui::department_accent(department)),
            symbol: meshes.add(symbol_mesh(department)),
            label: meshes.add(lettering(
                department.label(),
                CHART_WIDTH / 7.0 - 0.045,
                0.075,
            )),
        }),
    });
}

pub(super) fn dress(
    mut commands: Commands,
    assets: Option<Res<TickerAssets>>,
    boards: Query<Entity, (With<SupplyBoard>, Without<Dressed>)>,
) {
    let Some(assets) = assets else { return };
    let face = BOARD_DEPTH * 0.5;
    let cell = CHART_WIDTH / Department::ALL.len() as f32;
    let track_center = TRACK_BASE + TRACK_HEIGHT * 0.5;
    for board in &boards {
        commands
            .entity(board)
            .insert((
                Dressed,
                Visibility::default(),
                Interactable::new("Inspect stock levels"),
            ))
            .with_children(|parent| {
                parent.spawn((
                    Name::new("Department stock ticker"),
                    Mesh3d(assets.board.clone()),
                    MeshMaterial3d(assets.panel.clone()),
                ));
                for side in [Quat::IDENTITY, Quat::from_rotation_y(std::f32::consts::PI)] {
                    let at = |x, y, depth| {
                        Transform::from_translation(side * Vec3::new(x, y, face + depth))
                            .with_rotation(side)
                    };
                    parent.spawn((
                        Mesh3d(assets.title.clone()),
                        MeshMaterial3d(assets.text.clone()),
                        at(0.0, 0.453, 0.002),
                    ));
                    parent.spawn((
                        Mesh3d(assets.rule.clone()),
                        MeshMaterial3d(assets.chrome.clone()),
                        at(0.0, 0.374, 0.002),
                    ));
                    parent.spawn((
                        Mesh3d(assets.rule.clone()),
                        MeshMaterial3d(assets.chrome.clone()),
                        at(0.0, TRACK_BASE, 0.002),
                    ));
                    parent.spawn((
                        Mesh3d(assets.footer.clone()),
                        MeshMaterial3d(assets.muted.clone()),
                        at(0.0, -0.455, 0.002),
                    ));
                    parent.spawn((
                        BoardLine::Footer,
                        SignLine {
                            shown: String::new(),
                            width: CHART_WIDTH - 0.20,
                            tall: FOOTER_TALL,
                        },
                        Mesh3d::default(),
                        MeshMaterial3d(assets.text.clone()),
                        at(0.0, -0.455, 0.004),
                    ));
                    for (index, column) in assets.columns.iter().enumerate() {
                        let center = (index as f32 + 0.5) * cell - CHART_WIDTH * 0.5;
                        parent.spawn((
                            Mesh3d(assets.track.clone()),
                            MeshMaterial3d(assets.muted.clone()),
                            at(center, track_center, 0.003),
                        ));
                        parent.spawn((
                            BarFill(index),
                            Mesh3d(assets.fill.clone()),
                            MeshMaterial3d(column.color.clone()),
                            at(center, track_center, 0.005),
                            Visibility::Hidden,
                        ));
                        parent.spawn((
                            Mesh3d(column.symbol.clone()),
                            MeshMaterial3d(column.color.clone()),
                            at(center, -0.224, 0.002),
                        ));
                        parent.spawn((
                            Mesh3d(column.label.clone()),
                            MeshMaterial3d(assets.text.clone()),
                            at(center, -0.335, 0.002),
                        ));
                        parent.spawn((
                            BoardLine::Percent(index),
                            SignLine {
                                shown: String::new(),
                                width: cell,
                                tall: 0.071,
                            },
                            Mesh3d::default(),
                            MeshMaterial3d(assets.text.clone()),
                            at(center, 0.33, 0.002),
                        ));
                    }
                }
            });
    }
}

pub(super) fn refresh(
    assets: Option<Res<TickerAssets>>,
    aid: Query<&PublicAidStatus>,
    mut bars: Query<(&BarFill, &mut Transform, &mut Visibility)>,
    mut lines: Query<(
        &BoardLine,
        &mut SignLine,
        &mut MeshMaterial3d<StandardMaterial>,
    )>,
) {
    let Some(assets) = assets else { return };
    let fills = Department::ALL.map(|department| {
        let report = aid.iter().find(|report| report.department == department)?;
        fill_fraction(&report.stock)
    });
    let (message, attention) = footer(priority(aid.iter()), fills.iter().all(Option::is_some));
    let footer_material = match attention {
        Some(StockLevel::Out) => &assets.required,
        Some(StockLevel::Low) => &assets.advisory,
        Some(StockLevel::Stocked) => &assets.nominal,
        None => &assets.text,
    };
    for (BarFill(index), mut at, mut visible) in &mut bars {
        let fraction = fills[*index].unwrap_or_default();
        let visibility = if fraction > 0.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        visible.set_if_neq(visibility);
        if fraction > 0.0 && at.scale.y != fraction {
            at.scale.y = fraction;
            at.translation.y = TRACK_BASE + TRACK_HEIGHT * fraction * 0.5;
        }
    }
    for (line, mut lettering, mut material) in &mut lines {
        let (shown, color) = match *line {
            BoardLine::Footer => (message.clone(), footer_material),
            BoardLine::Percent(index) => (
                fills[index].map_or_else(|| "--".into(), |fill| format!("{:.0}%", fill * 100.0)),
                &assets.text,
            ),
        };
        if lettering.shown != shown {
            lettering.shown = shown;
        }
        if material.0 != *color {
            material.0 = color.clone();
        }
    }
}

/// Rated shelf capacity, including stock reserved for work that is still in
/// standby. Stock in transit will register once it reaches the shelf.
pub(super) fn fill_fraction(readings: &[StockReading]) -> Option<f32> {
    let (on_hand, capacity) = readings
        .iter()
        .fold((0_i64, 0_i64), |(on_hand, capacity), row| {
            let limit = row.capacity.raw().max(0);
            (
                on_hand + i64::from(row.remaining.raw().clamp(0, limit)),
                capacity + i64::from(limit),
            )
        });
    (capacity > 0).then(|| on_hand as f32 / capacity as f32)
}

pub(super) fn footer(
    priority: Option<(Department, Remedy, StockLevel)>,
    all_reported: bool,
) -> (String, Option<StockLevel>) {
    if let Some((department, remedy, level)) = priority {
        let alert = if level == StockLevel::Out {
            "RESTOCK REQUIRED"
        } else {
            "RESTOCK ADVISORY"
        };
        return (
            format!(
                "{alert} - {} / {}",
                department.label(),
                stock_name(department, remedy)
            ),
            Some(level),
        );
    }
    if all_reported {
        ("STATION NOMINAL".into(), Some(StockLevel::Stocked))
    } else {
        ("AWAITING STOCK DATA".into(), None)
    }
}

pub(crate) fn priority<'a>(
    rows: impl IntoIterator<Item = &'a PublicAidStatus>,
) -> Option<(Department, Remedy, StockLevel)> {
    let rows: Vec<_> = rows.into_iter().collect();
    Department::ALL
        .into_iter()
        .filter_map(|department| {
            rows.iter()
                .copied()
                .find(|aid| aid.department == department)
        })
        .flat_map(|aid| {
            aid.stock.iter().filter_map(move |reading| {
                let needs_stock = !reading.later
                    && reading.level != StockLevel::Stocked
                    && !reading.incoming.is_positive();
                needs_stock.then_some((aid.department, reading.class?, reading.level))
            })
        })
        .min_by_key(|(_, _, level)| *level)
}

/// Nine-pixel departmental symbols in the same style as the wall lettering.
#[rustfmt::skip]
fn symbol(department: Department) -> [&'static str; 9] {
    match department {
        // Cross, shield, gear, freight crate, utensils, sprout, antenna.
        Department::Medical => [
            "...###...", "...###...", "...###...", "#########", "#########",
            "#########", "...###...", "...###...", "...###...",
        ],
        Department::Security => [
            ".#######.", "#########", "##.....##", "##.....##", "##.....##",
            ".##...##.", "..##.##..", "...###...", "....#....",
        ],
        Department::Engineering => [
            "...###...", ".#.###.#.", ".#######.", "###...###", "###...###",
            "###...###", ".#######.", ".#.###.#.", "...###...",
        ],
        Department::Cargo => [
            ".#######.", "##..#..##", "#.#.#.#.#", "#..###..#", "#...#...#",
            "#...#...#", "##..#..##", ".##.#.##.", "..#####..",
        ],
        Department::Service => [
            "#.#.#..#.", "#.#.#.##.", "#####.##.", ".###..##.", "..#...##.",
            "..#....#.", "..#....#.", "..#....#.", "..#....#.",
        ],
        Department::Botany => [
            "......###", ".....####", "##...###.", "####.##..", ".#####...",
            "...##....", "....#....", "....#....", "..#####..",
        ],
        Department::Bridge => [
            "#.......#", ".#.....#.", "#.#...#.#", ".#..#..#.", "...###...",
            "..#.###..", ".#..#..#.", "....#....", "..#####..",
        ],
    }
}

fn symbol_mesh(department: Department) -> Mesh {
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let pixel = 0.13 / 9.0;
    for (row, line) in symbol(department).into_iter().enumerate() {
        for (column, value) in line.bytes().enumerate() {
            if value != b'#' {
                continue;
            }
            let x = (column as f32 - 4.5) * pixel;
            let y = (3.5 - row as f32) * pixel;
            let base = positions.len() as u32;
            positions.extend([
                [x, y, 0.0],
                [x + pixel, y, 0.0],
                [x + pixel, y + pixel, 0.0],
                [x, y + pixel, 0.0],
            ]);
            indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    let normals = vec![[0.0, 0.0, 1.0]; positions.len()];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_indices(Indices::U32(indices))
}
