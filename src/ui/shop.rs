//! Local catalogue navigation. Prices and purchases still use the authority.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShopTab {
    Department(Department),
    Underworld,
}

impl Default for ShopTab {
    fn default() -> Self {
        Self::Department(Department::Medical)
    }
}

#[derive(Resource, Default)]
pub(super) struct ShopView {
    pub(super) tab: ShopTab,
}

/// Values the catalogue renders that can change without changing department standing.
#[derive(Default, PartialEq)]
pub(super) struct ShopSnapshot {
    credits: u32,
    paycheck: Vec<(String, u32)>,
    sellers: [i32; 4],
    underworld: Vec<crate::orders::UnderworldItem>,
}

impl ShopSnapshot {
    pub(super) fn new(shift: &Shift) -> Self {
        Self {
            credits: shift.credits,
            paycheck: shift
                .paycheck
                .iter()
                .map(|(payer, amount)| (payer.clone(), *amount))
                .collect(),
            sellers: [
                "Botanist Ivy",
                "Miner Sato",
                "Tech Lindqvist",
                crate::social::BEX,
            ]
            .map(|name| shift.npc_standing(name)),
            underworld: shift.underworld_menu.clone(),
        }
    }
}

impl ShopView {
    pub(super) fn visible_tab(&self, shift: &Shift) -> ShopTab {
        if self.tab == ShopTab::Underworld && shift.underworld_menu.is_empty() {
            ShopTab::default()
        } else {
            self.tab
        }
    }
}

pub(super) fn accent(department: Department) -> Color {
    match department {
        Department::Medical => Color::srgb(0.48, 0.86, 0.76),
        Department::Security => Color::srgb(0.96, 0.56, 0.48),
        Department::Engineering => Color::srgb(0.98, 0.76, 0.36),
        Department::Cargo => Color::srgb(0.78, 0.65, 0.96),
        Department::Service => Color::srgb(0.96, 0.65, 0.78),
        Department::Botany => Color::srgb(0.62, 0.86, 0.40),
        Department::Bridge => BOOK_ACCENT,
    }
}

fn departments() -> impl Iterator<Item = Department> {
    Department::ALL.into_iter().filter(|&department| {
        RequisitionKind::ALL
            .into_iter()
            .any(|kind| kind.department() == department)
            || matches!(
                department,
                Department::Security
                    | Department::Engineering
                    | Department::Cargo
                    | Department::Botany
            )
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    panel: &mut ChildSpawnerCommands,
    view: &ShopView,
    shift: &Shift,
    icons: &BookIconAssets,
    station: Option<&StationData>,
    catalog: Option<&ProduceCatalog>,
    recipes_known: usize,
    mastery: &crate::knowledge::mastery::Mastery,
    tanks: usize,
) {
    let selected = view.visible_tab(shift);
    panel.spawn(heading("DEPARTMENT SHOP"));
    draw_wallet(panel, shift);
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|tabs| {
            let mut choices: Vec<_> = departments().map(ShopTab::Department).collect();
            if !shift.underworld_menu.is_empty() {
                choices.push(ShopTab::Underworld);
            }
            for tab in choices {
                let (title, icon, color) = match tab {
                    ShopTab::Department(department) => (
                        department.label(),
                        department_icon(department),
                        accent(department),
                    ),
                    ShopTab::Underworld => (
                        "Underworld",
                        BookIcon::Illicit,
                        category_color(Some(Category::Illicit)),
                    ),
                };
                let mut entity = tabs.spawn((
                    Button,
                    Node {
                        flex_basis: percent(30),
                        flex_grow: 1.0,
                        min_width: px(100),
                        min_height: px(44),
                        padding: UiRect::axes(px(10), px(8)),
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(if tab == selected {
                        BUTTON_ACTIVE
                    } else {
                        INSET_BG
                    }),
                    BorderColor::all(color.with_alpha(0.45)),
                    PanelAction::ShowShopTab(tab),
                    accessibility_label(format!("{} shop tab", title), Role::Tab),
                ));
                if tab == selected {
                    entity.insert(Selected);
                }
                entity.with_children(|button| {
                    button.spawn(icon_image(icons, icon, 18.0, color));
                    button.spawn(label(title, 13.0, TEXT));
                    button.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(7),
                            right: px(7),
                            bottom: px(0),
                            height: px(if tab == selected { 3 } else { 1 }),
                            ..default()
                        },
                        BackgroundColor(color.with_alpha(if tab == selected { 1.0 } else { 0.22 })),
                        Pickable::IGNORE,
                    ));
                });
            }
        });
    panel
        .spawn((
            Node {
                width: percent(100),
                // Fixed, not capped: a short department's catalogue would
                // otherwise shrink the board, re-centre it, and move the tabs
                // out from under the pointer mid-sweep.
                height: vh(43),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::right(px(5)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPane,
            ScrollPosition::default(),
        ))
        .with_children(|catalogue| match selected {
            ShopTab::Department(department) => {
                draw_department_shop(catalogue, shift, department, station, recipes_known);
                if department == Department::Engineering {
                    super::draw_bench_shop(catalogue, mastery, tanks, shift, station);
                }
                draw_department_sellers(catalogue, shift, department, catalog, station);
            }
            ShopTab::Underworld => draw_underworld(catalogue, shift),
        });
}

/// Item copy wraps independently of the fixed price button.
#[allow(clippy::too_many_arguments)]
pub(super) fn offer(
    panel: &mut ChildSpawnerCommands,
    title: &str,
    description: &str,
    price: u32,
    credits: u32,
    action: PanelAction,
    locked: Option<String>,
) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                padding: UiRect::all(px(12)),
                align_items: AlignItems::Center,
                column_gap: px(12),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|row| {
            row.spawn(Node {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                row_gap: px(5),
                ..default()
            })
            .with_children(|copy| {
                copy.spawn(label(title, 15.0, TEXT));
                copy.spawn(label(
                    locked.as_deref().unwrap_or(description),
                    12.0,
                    TEXT_SECONDARY,
                ));
            });
            row.spawn(styled_button(
                if locked.is_some() {
                    "Locked".to_string()
                } else {
                    format!("{price} cr")
                },
                action,
                if locked.is_some() || price > credits {
                    ButtonTone::Disabled
                } else {
                    ButtonTone::Primary
                },
            ))
            .insert((
                Node {
                    min_width: px(78),
                    flex_shrink: 0.0,
                    padding: UiRect::axes(px(10), px(8)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                },
                TooltipSource::new(title, description),
                accessibility_label(format!("Buy {title}, {price} credits"), Role::Button),
            ));
        });
}
