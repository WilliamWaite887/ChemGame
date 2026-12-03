//! Department operations and centered personnel records. All inputs are public snapshots.
use super::*;
use crate::utility_ai::{DepartmentCondition, StockLevel};
use bevy::input_focus::{FocusCause, InputFocus};
use std::collections::HashMap;

#[derive(Component)]
pub(super) struct DirectoryShell;
#[derive(Component)]
pub(super) struct PersonnelPopup;
#[derive(Component)]
pub(super) struct CrewName(String);
#[derive(Component, Clone, PartialEq, Eq, Hash)]
pub(super) enum DirectoryPane {
    Departments,
    Operations(Department),
    Roster(Department),
    Transcript(String),
}

#[derive(Resource, Default)]
pub(super) struct DirectoryState {
    scrolls: HashMap<DirectoryPane, f32>,
    previous: Option<String>,
    restore_name: Option<String>,
}

fn tint(color: Color, alpha: f32) -> Color {
    color.with_alpha(alpha)
}

pub(super) fn condition_color(condition: DepartmentCondition) -> Color {
    match condition {
        DepartmentCondition::OnSchedule => GOOD_TEXT,
        DepartmentCondition::Busy => TEXT_SECONDARY,
        DepartmentCondition::Strained => Color::srgb(0.92, 0.78, 0.36),
        DepartmentCondition::Backlogged => Color::srgb(0.95, 0.60, 0.28),
        DepartmentCondition::Emergency => ERROR_TEXT,
    }
}

fn stock_color(level: StockLevel, accent: Color) -> Color {
    match level {
        StockLevel::Stocked => accent,
        StockLevel::Low => Color::srgb(0.98, 0.76, 0.36),
        StockLevel::Out => ERROR_TEXT,
    }
}

fn description(department: Department) -> &'static str {
    match department {
        Department::Medical => "Keeps the crew alive. Responds to casualties, treats patients, and maintains the station's medicine shelf.",
        Department::Security => "Keeps the station safe. Patrols the decks, investigates evidence, and responds when trouble reaches the crew.",
        Department::Engineering => "Keeps the station running. Maintains power, cooling, and air filtration, and repairs equipment faults.",
        Department::Cargo => "Keeps supplies moving. Receives, checks, sorts, and dispatches freight, and processes station requisitions.",
        Department::Service => "Keeps the crew fed and the station liveable. Stocks the kitchen, prepares and serves meals, and cleans shared spaces.",
        Department::Botany => "Keeps the station growing. Tends and harvests crops, supplies the kitchen, and raises useful chemical specimens.",
        Department::Bridge => "Keeps the station coordinated. Operates the helm, manages communications, and monitors station systems.",
    }
}

fn reserve_name(department: Department) -> &'static str {
    match department {
        Department::Botany => "Nutrient tank",
        Department::Security => "Restraint kit",
        _ => "Operating supplies",
    }
}

fn block(accent: Color) -> impl Bundle {
    (
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            padding: UiRect::all(px(16)),
            row_gap: px(12),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(9)),
            ..default()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(tint(accent, 0.24)),
    )
}

fn section_heading(
    parent: &mut ChildSpawnerCommands,
    title: &str,
    count: Option<usize>,
    accent: Color,
) {
    parent
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(12),
            ..default()
        })
        .with_children(|row| {
            row.spawn(label(title, 15.0, accent));
            if let Some(count) = count {
                row.spawn(label(format!("{count:02}"), 17.0, TEXT_DIM));
            }
        });
}

fn scroll_node() -> Node {
    Node {
        min_height: px(0),
        min_width: px(0),
        flex_grow: 1.0,
        flex_direction: FlexDirection::Column,
        row_gap: px(14),
        overflow: Overflow::scroll_y(),
        padding: UiRect::right(px(5)),
        ..default()
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_social_directory(
    commands: &mut Commands,
    view: &SocialView,
    residents: &[ResidentSocialSnapshot],
    shift: &Shift,
    icons: &BookIconAssets,
    entrance: bookmarks::PanelEntrance,
    conditions: &StationStatusSnapshot,
    orders: &[DepartmentOrderLine],
) {
    let accent = shop::accent(view.department);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.015, 0.02, 0.025, 0.72)),
            GlobalZIndex(30),
            PanelRoot,
            entrance,
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|screen| {
            screen
                .spawn((
                    Node {
                        width: percent(96),
                        max_width: px(1840),
                        height: vh(92),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(18)),
                        row_gap: px(16),
                        border: UiRect::all(px(2)),
                        border_radius: BorderRadius::all(px(12)),
                        ..default()
                    },
                    BackgroundColor(PANEL_BG),
                    shell_chrome(accent),
                    DirectoryShell,
                ))
                .with_children(|shell| {
                    shell
                        .spawn(Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::Center,
                            column_gap: px(12),
                            ..default()
                        })
                        .with_children(|header| {
                            header
                                .spawn(Node {
                                    align_items: AlignItems::Center,
                                    column_gap: px(10),
                                    ..default()
                                })
                                .with_children(|title| {
                                    title.spawn(icon_image(icons, BookIcon::Orders, 28.0, accent));
                                    title.spawn(label("CREW DIRECTORY", 21.0, TEXT));
                                    if !view.compact {
                                        let lines: usize =
                                            residents.iter().map(|r| r.history.lines.len()).sum();
                                        title.spawn(label(
                                            format!(
                                                "{} CREW  /  {} REMEMBERED LINES",
                                                residents.len(),
                                                lines
                                            ),
                                            10.0,
                                            TEXT_DIM,
                                        ));
                                    }
                                });
                            header.spawn(button("‹ Back to station", PanelAction::CloseSocial));
                        });
                    shell
                        .spawn(Node {
                            min_height: px(0),
                            width: percent(100),
                            flex_grow: 1.0,
                            column_gap: px(16),
                            ..default()
                        })
                        .with_children(|columns| {
                            sidebar(columns, view, shift, icons, conditions);
                            columns
                                .spawn(Node {
                                    min_width: px(0),
                                    min_height: px(0),
                                    flex_grow: 1.0,
                                    flex_direction: FlexDirection::Column,
                                    row_gap: px(14),
                                    ..default()
                                })
                                .with_children(|content| {
                                    department_header(content, view.department, shift, icons);
                                    content
                                        .spawn(Node {
                                            min_height: px(0),
                                            flex_grow: 1.0,
                                            column_gap: px(16),
                                            ..default()
                                        })
                                        .with_children(|body| {
                                            body.spawn((
                                                scroll_node(),
                                                ScrollPosition::default(),
                                                ScrollPane,
                                                SkipScrollRestore,
                                                DirectoryPane::Operations(view.department),
                                            ))
                                            .with_children(|operations| {
                                                stocks(
                                                    operations,
                                                    view.department,
                                                    &conditions.selected,
                                                    icons,
                                                );
                                                if view.compact {
                                                    roster(
                                                        operations, view, residents, icons, true,
                                                    );
                                                }
                                                jobs(operations, view, residents, icons);
                                                operations.spawn(block(accent)).with_children(
                                                    |section| {
                                                        section_heading(
                                                            section,
                                                            "ACTIVE ORDERS",
                                                            Some(orders.len()),
                                                            accent,
                                                        );
                                                        if orders.is_empty() {
                                                            section.spawn(label(
                                                                "No active orders.",
                                                                14.0,
                                                                TEXT_DIM,
                                                            ));
                                                        }
                                                        for order in orders {
                                                            draw_department_order(section, order);
                                                        }
                                                    },
                                                );
                                            });
                                            if !view.compact {
                                                body.spawn((
                                                    Node {
                                                        width: px(256),
                                                        flex_grow: 0.0,
                                                        flex_shrink: 0.0,
                                                        ..scroll_node()
                                                    },
                                                    ScrollPosition::default(),
                                                    ScrollPane,
                                                    SkipScrollRestore,
                                                    DirectoryPane::Roster(view.department),
                                                ))
                                                .with_children(|people| {
                                                    roster(people, view, residents, icons, false)
                                                });
                                            }
                                        });
                                });
                        });
                });
            if let Some(resident) = view
                .resident
                .as_deref()
                .and_then(|name| residents.iter().find(|r| r.name == name))
            {
                screen
                    .spawn((
                        Node {
                            // Use the viewport's center alignment immediately, including
                            // rebuilds. Never reposition this relative to a crew control.
                            position_type: PositionType::Absolute,
                            width: px(480),
                            height: px(520),
                            max_width: vw(90),
                            max_height: vh(72),
                            min_height: px(0),
                            padding: UiRect::all(px(12)),
                            flex_direction: FlexDirection::Column,
                            row_gap: px(8),
                            border: UiRect::all(px(2)),
                            border_radius: BorderRadius::all(px(12)),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(0.055, 0.085, 0.12)),
                        BorderColor::all(accent),
                        BoxShadow::new(
                            Color::srgba(0.0, 0.0, 0.0, 0.7),
                            px(0),
                            px(8),
                            px(2),
                            px(22),
                        ),
                        GlobalZIndex(75),
                        crate::menu::NavigationScope(75),
                        PersonnelPopup,
                    ))
                    .with_children(|popup| {
                        popup
                            .spawn(Node {
                                width: percent(100),
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                flex_shrink: 0.0,
                                ..default()
                            })
                            .with_children(|head| {
                                head.spawn(label("PERSONNEL RECORD", 12.0, accent));
                                head.spawn(button("× Close", PanelAction::CloseSocialResident));
                            });
                        popup
                            .spawn((
                                scroll_node(),
                                ScrollPosition::default(),
                                ScrollPane,
                                SkipScrollRestore,
                                DirectoryPane::Transcript(resident.name.clone()),
                            ))
                            .with_children(|log| draw_resident_record(log, resident));
                    });
            }
        });
}

fn sidebar(
    parent: &mut ChildSpawnerCommands,
    view: &SocialView,
    shift: &Shift,
    icons: &BookIconAssets,
    conditions: &StationStatusSnapshot,
) {
    parent
        .spawn((
            Node {
                width: px(if view.compact { 142.0 } else { 168.0 }),
                min_height: px(0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                row_gap: px(7),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPosition::default(),
            ScrollPane,
            SkipScrollRestore,
            DirectoryPane::Departments,
        ))
        .with_children(|rail| {
            for (index, department) in Department::ALL.into_iter().enumerate() {
                let accent = shop::accent(department);
                let selected = department == view.department;
                let mut control = rail.spawn((
                    Button,
                    PanelAction::ShowSocialDepartment(department),
                    crate::menu::NavigationTab(0, index),
                    PreserveButtonBackground,
                    accessibility_label(department.label(), Role::Button),
                    Node {
                        width: percent(100),
                        min_height: px(76),
                        flex_shrink: 0.0,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(8)),
                        row_gap: px(4),
                        border: UiRect::left(px(if selected { 4.0 } else { 2.0 })),
                        border_radius: BorderRadius::all(px(6)),
                        ..default()
                    },
                    BackgroundColor(tint(accent, if selected { 0.19 } else { 0.045 })),
                    BorderColor::all(tint(accent, if selected { 1.0 } else { 0.35 })),
                ));
                if selected {
                    control.insert(Selected);
                }
                control.insert(TooltipSource::new(
                    department.label(),
                    conditions
                        .get(department)
                        .and_then(|s| s.status)
                        .map_or_else(
                            || description(department).to_string(),
                            |s| {
                                format!(
                                    "{}\n\n{} · {}",
                                    description(department),
                                    s.condition.label(),
                                    s.reason.text()
                                )
                            },
                        ),
                ));
                control.with_children(|card| {
                    card.spawn(Node {
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        ..default()
                    })
                    .with_children(|r| {
                        r.spawn(icon_image(icons, department_icon(department), 20.0, accent));
                        r.spawn(label(department.label(), 13.0, TEXT));
                    });
                    card.spawn(Node {
                        align_items: AlignItems::Center,
                        column_gap: px(8),
                        ..default()
                    })
                    .with_children(|reputation| {
                        reputation.spawn(label(
                            signed_standing(shift.standing(department)),
                            18.0,
                            TEXT,
                        ));
                        reputation.spawn(label(
                            standing_label(shift.standing(department)),
                            10.0,
                            TEXT_SECONDARY,
                        ));
                    });
                    if let Some(status) = conditions.get(department).and_then(|s| s.status) {
                        card.spawn(label(
                            status.condition.label(),
                            11.0,
                            condition_color(status.condition),
                        ));
                    }
                });
            }
        });
}

fn department_header(
    parent: &mut ChildSpawnerCommands,
    department: Department,
    shift: &Shift,
    icons: &BookIconAssets,
) {
    let accent = shop::accent(department);
    parent
        .spawn((
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                padding: UiRect::all(px(16)),
                column_gap: px(16),
                align_items: AlignItems::Center,
                border: UiRect::bottom(px(2)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(tint(accent, 0.08)),
            BorderColor::all(tint(accent, 0.55)),
        ))
        .with_children(|hero| {
            hero.spawn((
                Node {
                    width: px(62),
                    height: px(62),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border_radius: BorderRadius::all(px(10)),
                    ..default()
                },
                BackgroundColor(tint(accent, 0.12)),
            ))
            .with_children(|badge| {
                badge.spawn(icon_image(icons, department_icon(department), 40.0, accent));
            });
            hero.spawn(Node {
                flex_grow: 1.0,
                min_width: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
                ..default()
            })
            .with_children(|text| {
                text.spawn(label(department.label().to_uppercase(), 27.0, TEXT));
                text.spawn(label(description(department), 14.0, TEXT_SECONDARY));
            });
            let standing = shift.standing(department);
            let score_color = if standing > 0 {
                GOOD_TEXT
            } else if standing < 0 {
                ERROR_TEXT
            } else {
                accent
            };
            hero.spawn((
                Node {
                    width: px(168),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(12), px(10)),
                    row_gap: px(4),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    ..default()
                },
                BackgroundColor(tint(accent, 0.10)),
                BorderColor::all(tint(accent, 0.5)),
            ))
            .with_children(|reputation| {
                reputation.spawn(label("DEPARTMENT REPUTATION", 10.0, TEXT_SECONDARY));
                reputation.spawn(label(signed_standing(standing), 36.0, score_color));
                reputation.spawn(label(
                    standing_label(standing).to_uppercase(),
                    12.0,
                    score_color,
                ));
            });
        });
}

fn stocks(
    parent: &mut ChildSpawnerCommands,
    department: Department,
    status: &DepartmentStatusSnapshot,
    icons: &BookIconAssets,
) {
    let accent = shop::accent(department);
    parent.spawn(block(accent)).with_children(|section| {
        section_heading(section, "MATERIAL RESERVES", None, accent);
        section
            .spawn(Node {
                width: percent(100),
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(8),
                row_gap: px(12),
                ..default()
            })
            .with_children(|cards| {
                if department != Department::Medical
                    && status
                        .aid
                        .as_ref()
                        .is_none_or(|aid| aid.stock.iter().all(|stock| stock.class.is_none()))
                {
                    reserve_gauge(cards, department, status, icons);
                }
                for stock in status.aid.iter().flat_map(|aid| &aid.stock) {
                    treatment_gauge(cards, stock, accent);
                }
            });
        if let Some(aid) = status.aid.as_ref().filter(|aid| aid.state.is_some()) {
            section.spawn(label(
                format!(
                    "{}: {}",
                    aid.state.unwrap().label(),
                    aid.claimed_label.as_deref().unwrap_or("unlabelled")
                ),
                12.0,
                TEXT_DIM,
            ));
        }
    });
}

pub(super) fn reserve_gauge(
    parent: &mut ChildSpawnerCommands,
    department: Department,
    status: &DepartmentStatusSnapshot,
    icons: &BookIconAssets,
) {
    let accent = shop::accent(department);
    let reading = status
        .status
        .and_then(|s| s.supply_percent.map(|p| (p, s.supply)));
    let color = reading.map_or(TEXT_DIM, |(_, level)| stock_color(level, accent));
    parent
        .spawn((
            Node {
                min_width: px(210),
                flex_basis: px(220),
                flex_grow: 1.0,
                min_height: px(146),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::all(px(14)),
                row_gap: px(10),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(tint(accent, 0.07)),
            BorderColor::all(tint(color, 0.35)),
        ))
        .with_children(|card| {
            card.spawn(Node {
                align_items: AlignItems::Center,
                column_gap: px(8),
                ..default()
            })
            .with_children(|r| {
                r.spawn(icon_image(icons, department_icon(department), 22.0, accent));
                r.spawn(label(reserve_name(department), 14.0, TEXT_SECONDARY));
            });
            card.spawn(Node {
                align_items: AlignItems::End,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(8),
                ..default()
            })
            .with_children(|r| {
                r.spawn(label(
                    reading.map_or_else(|| "—".into(), |(p, _)| format!("{p}%")),
                    34.0,
                    color,
                ));
                r.spawn(label(
                    reading.map_or("UNAVAILABLE", |(_, level)| match level {
                        StockLevel::Stocked => "STOCKED",
                        StockLevel::Low => "LOW",
                        StockLevel::Out => "EMPTY",
                    }),
                    11.0,
                    color,
                ));
            });
            let fill = reading.map_or(0.0, |(p, _)| p as f32 / 100.0);
            match department {
                Department::Botany => {
                    card.spawn((
                        Node {
                            width: percent(100),
                            height: px(24),
                            padding: UiRect::all(px(3)),
                            border_radius: BorderRadius::all(px(7)),
                            border: UiRect::all(px(1)),
                            ..default()
                        },
                        BackgroundColor(BOOK_INSET),
                        BorderColor::all(tint(accent, 0.4)),
                    ))
                    .with_children(|tank| {
                        tank.spawn((
                            Node {
                                width: percent(fill * 100.0),
                                height: percent(100),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(color),
                        ));
                    });
                }
                _ => {
                    let cells = if department == Department::Security {
                        8
                    } else {
                        12
                    };
                    card.spawn(Node {
                        width: percent(100),
                        height: px(20),
                        column_gap: px(3),
                        ..default()
                    })
                    .with_children(|bar| {
                        for i in 0..cells {
                            let lit = fill * cells as f32 > i as f32;
                            bar.spawn((
                                Node {
                                    flex_grow: 1.0,
                                    height: percent(100),
                                    border_radius: BorderRadius::all(px(
                                        if department == Department::Security {
                                            3.0
                                        } else {
                                            1.0
                                        },
                                    )),
                                    ..default()
                                },
                                BackgroundColor(if lit { color } else { tint(accent, 0.12) }),
                            ));
                        }
                    });
                }
            }
        });
}

fn treatment_gauge(
    parent: &mut ChildSpawnerCommands,
    stock: &crate::utility_ai::StockReading,
    accent: Color,
) {
    let color = if stock.later {
        TEXT_DIM
    } else {
        stock_color(stock.level, accent)
    };
    let doses = stock.class.is_none()
        || matches!(
            stock.class,
            Some(
                crate::orders::Remedy::Stock(_)
                    | crate::orders::Remedy::Sterilant
                    | crate::orders::Remedy::Pesticide
            )
        );
    let fill = if stock.capacity.is_positive() {
        (stock.remaining.as_f32() / stock.capacity.as_f32()).clamp(0.0, 1.0) * 100.0
    } else {
        (stock.doses.min(2) * 45) as f32
    };
    parent
        .spawn((
            Node {
                min_width: px(130),
                flex_basis: px(140),
                flex_grow: 1.0,
                min_height: px(146),
                padding: UiRect::all(px(10)),
                column_gap: px(8),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(tint(accent, 0.045)),
            BorderColor::all(tint(color, 0.30)),
        ))
        .with_children(|card| {
            card.spawn((
                Node {
                    width: px(20),
                    height: px(88),
                    align_self: AlignSelf::Center,
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::ColumnReverse,
                    padding: UiRect::all(px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(7)),
                    ..default()
                },
                BorderColor::all(tint(color, 0.6)),
                BackgroundColor(BOOK_INSET),
            ))
            .with_children(|vial| {
                // Two draws is the existing stocked threshold, not an invented capacity.
                vial.spawn((
                    Node {
                        width: percent(100),
                        height: percent(fill),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    },
                    BackgroundColor(tint(color, 0.8)),
                ));
            });
            card.spawn(Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
                min_width: px(0),
                ..default()
            })
            .with_children(|text| {
                text.spawn(label(&stock.injury, 13.0, TEXT_SECONDARY));
                if doses {
                    text.spawn(label(stock.doses.to_string(), 29.0, color));
                    let count = if stock.doses == 1 {
                        "complete dose"
                    } else {
                        "complete doses"
                    };
                    text.spawn(label(count, 10.0, TEXT_DIM));
                    text.spawn(label(
                        format!("{} remaining", stock.remaining),
                        11.0,
                        TEXT_SECONDARY,
                    ));
                } else {
                    text.spawn(label(stock.remaining.to_string(), 29.0, color));
                    text.spawn(label(format!("{} room", stock.room), 11.0, TEXT_SECONDARY));
                }
                if stock.partial.is_positive() {
                    text.spawn(label(format!("{} partial", stock.partial), 10.0, TEXT_DIM));
                }
                if stock.incoming.is_positive() {
                    text.spawn(label(format!("{} incoming", stock.incoming), 11.0, accent));
                }
                if stock.shared {
                    text.spawn(label("Shared stock", 10.0, TEXT_DIM));
                }
                text.spawn(label(
                    if stock.later {
                        "Later"
                    } else {
                        stock.level.label()
                    },
                    10.0,
                    color,
                ));
            });
        });
}

fn name_control(
    parent: &mut ChildSpawnerCommands,
    resident: &ResidentSocialSnapshot,
    view: &SocialView,
    compact: bool,
) {
    let accent = shop::accent(resident.department);
    let selected = view.resident.as_deref() == Some(resident.name.as_str());
    let mut control = parent.spawn((
        Button,
        PanelAction::SelectSocialResident(resident.name.clone()),
        CrewName(resident.name.clone()),
        PreserveButtonBackground,
        accessibility_label(
            format!("{} · Open personnel record", resident.name),
            Role::Button,
        ),
        Node {
            width: if compact { px(220) } else { percent(100) },
            min_height: px(94),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(12)),
            row_gap: px(7),
            border: UiRect::left(px(3)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(tint(accent, if selected { 0.17 } else { 0.055 })),
        BorderColor::all(tint(accent, if selected { 1.0 } else { 0.4 })),
    ));
    if selected {
        control.insert(Selected);
    }
    control.with_children(|card| {
        card.spawn(label(&resident.name, 14.0, TEXT));
        card.spawn(label(
            resident.status.as_ref().map_or("Status unavailable", |s| {
                s.assignment
                    .as_ref()
                    .map_or_else(|| s.activity.label(), |a| a.task.as_str())
            }),
            11.0,
            accent,
        ));
        if resident.relationship_tracked {
            card.spawn(label(
                relationship_label(resident.relationship.tier),
                10.0,
                relationship_color(resident.relationship.tier),
            ));
        }
    });
}

fn roster(
    parent: &mut ChildSpawnerCommands,
    view: &SocialView,
    residents: &[ResidentSocialSnapshot],
    _icons: &BookIconAssets,
    compact: bool,
) {
    let crew: Vec<_> = residents
        .iter()
        .filter(|r| r.department == view.department)
        .collect();
    parent
        .spawn(block(shop::accent(view.department)))
        .with_children(|section| {
            section_heading(
                section,
                "DEPARTMENT CREW",
                Some(crew.len()),
                shop::accent(view.department),
            );
            section
                .spawn(Node {
                    width: percent(100),
                    flex_direction: if compact {
                        FlexDirection::Row
                    } else {
                        FlexDirection::Column
                    },
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: px(8),
                    column_gap: px(8),
                    ..default()
                })
                .with_children(|list| {
                    for resident in crew {
                        name_control(list, resident, view, compact);
                    }
                });
        });
}

fn jobs(
    parent: &mut ChildSpawnerCommands,
    view: &SocialView,
    residents: &[ResidentSocialSnapshot],
    _icons: &BookIconAssets,
) {
    let assignments: Vec<_> = residents
        .iter()
        .filter_map(|resident| {
            let assignment = resident.status.as_ref()?.assignment.as_ref()?;
            (assignment.department == view.department).then_some((resident, assignment))
        })
        .collect();
    let accent = shop::accent(view.department);
    parent.spawn(block(accent)).with_children(|section| {
        section_heading(section, "ACTIVE JOBS", Some(assignments.len()), accent);
        if assignments.is_empty() {
            section.spawn(label("No active assignments.", 14.0, TEXT_DIM));
        }
        for (resident, assignment) in assignments {
            section
                .spawn((
                    Node {
                        width: percent(100),
                        padding: UiRect::all(px(12)),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(9),
                        border_radius: BorderRadius::all(px(6)),
                        border: UiRect::left(px(3)),
                        ..default()
                    },
                    BackgroundColor(tint(accent, 0.055)),
                    BorderColor::all(tint(accent, 0.55)),
                ))
                .with_children(|job| {
                    job.spawn(Node {
                        width: percent(100),
                        justify_content: JustifyContent::SpaceBetween,
                        align_items: AlignItems::Center,
                        column_gap: px(12),
                        ..default()
                    })
                    .with_children(|r| {
                        r.spawn(label(&assignment.task, 16.0, TEXT));
                        r.spawn(label(assignment.phase.label(), 11.0, accent));
                    });
                    job.spawn((
                        Button,
                        PanelAction::SelectSocialResident(resident.name.clone()),
                        CrewName(resident.name.clone()),
                        PreserveButtonBackground,
                        accessibility_label(
                            format!("{} · Open personnel record", resident.name),
                            Role::Button,
                        ),
                        Node {
                            align_self: AlignSelf::Start,
                            padding: UiRect::axes(px(0), px(3)),
                            border: UiRect::bottom(px(1)),
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                        BorderColor::all(tint(accent, 0.45)),
                    ))
                    .with_children(|name| {
                        name.spawn(label(format!("{} ›", resident.name), 13.0, accent));
                    });
                });
        }
    });
}

pub(super) fn capture_state(
    mut view: ResMut<SocialView>,
    mut state: ResMut<DirectoryState>,
    panes: Query<(&DirectoryPane, &ScrollPosition)>,
    names: Query<&Interaction, With<CrewName>>,
    popup: Query<(&ComputedNode, &UiGlobalTransform), With<PersonnelPopup>>,
    windows: Query<&Window>,
    scale: Option<Res<UiScale>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
) {
    if let Ok(window) = windows.single() {
        view.compact = window.width() / scale.as_ref().map_or(1.0, |s| s.0) < 1200.0;
    }
    for (key, position) in &panes {
        state.scrolls.insert(key.clone(), position.y);
    }
    let pressed = names
        .iter()
        .any(|interaction| *interaction == Interaction::Pressed);
    if !pressed
        && mouse
            .as_ref()
            .is_some_and(|m| m.just_pressed(MouseButton::Left))
        && view.resident.is_some()
    {
        let inside = windows
            .single()
            .ok()
            .and_then(Window::physical_cursor_position)
            .is_some_and(|cursor| {
                popup.iter().any(|(node, transform)| {
                    node.normalize_point(*transform, cursor)
                        .is_some_and(|p| p.x.abs() <= 0.5 && p.y.abs() <= 0.5)
                })
            });
        if !inside {
            view.resident = None;
        }
    }
    if state.previous.is_some() && view.resident.is_none() {
        state.restore_name = state.previous.take();
    }
    state.previous = view.resident.clone();
}

pub(super) fn restore_state(
    view: Res<SocialView>,
    mut state: ResMut<DirectoryState>,
    mut panes: Query<(&DirectoryPane, &mut ScrollPosition), Added<DirectoryPane>>,
    names: Query<(Entity, &CrewName)>,
    mut focus: Option<ResMut<InputFocus>>,
) {
    for (key, mut position) in &mut panes {
        position.y = state.scrolls.get(key).copied().unwrap_or(0.0);
    }
    if state.previous.is_some() && view.resident.is_none() {
        state.restore_name = state.previous.take();
    }
    state.previous = view.resident.clone();
    if let Some(name) = state.restore_name.take() {
        if let Some((entity, _)) = names.iter().find(|(_, n)| n.0 == name) {
            if let Some(focus) = focus.as_deref_mut() {
                focus.set(entity, FocusCause::Navigated);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_updates_keep_both_scrolls_and_closing_restores_crew_focus() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        app.init_resource::<InputFocus>()
            .add_systems(Update, capture_state.before(sync_panel));
        super::super::design_preview::prepare(&mut app, "crew-popup");
        app.update();
        for (key, mut scroll) in app
            .world_mut()
            .query::<(&DirectoryPane, &mut ScrollPosition)>()
            .iter_mut(app.world_mut())
        {
            scroll.y = match key {
                DirectoryPane::Operations(_) => 234.0,
                DirectoryPane::Transcript(_) => 167.0,
                _ => 0.0,
            };
        }
        for mut status in app
            .world_mut()
            .query::<&mut crate::utility_ai::PublicDepartmentStatus>()
            .iter_mut(app.world_mut())
        {
            if status.department == Department::Medical {
                status.supply_percent = Some(23);
            }
        }
        for mut aid in app
            .world_mut()
            .query::<&mut crate::utility_ai::PublicAidStatus>()
            .iter_mut(app.world_mut())
        {
            if aid.department == Department::Medical {
                aid.stock[0].incoming = Units::whole(30);
            }
        }
        app.update();
        let shown = app
            .world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!shown.contains("23%"));
        assert!(shown.contains("30u incoming"));
        assert!(shown.contains("PERSONNEL RECORD"));
        for (key, scroll) in app
            .world_mut()
            .query::<(&DirectoryPane, &ScrollPosition)>()
            .iter(app.world())
        {
            match key {
                DirectoryPane::Operations(_) => assert_eq!(scroll.y, 234.0),
                DirectoryPane::Transcript(_) => assert_eq!(scroll.y, 167.0),
                _ => {}
            }
        }
        app.world_mut().resource_mut::<SocialView>().resident = None;
        app.update();
        let focused = app
            .world()
            .resource::<InputFocus>()
            .get()
            .expect("focus returns to a crew control");
        assert_eq!(
            app.world().get::<CrewName>(focused).unwrap().0,
            "Nurse Okonkwo"
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<PersonnelPopup>>()
                .iter(app.world())
                .count(),
            0
        );
    }
}
