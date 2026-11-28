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

#[derive(Component)]
pub(super) struct ShopCatalogue;

#[derive(Clone, Copy)]
pub(super) struct SellerArt<'a> {
    pub(super) icons: &'a BookIconAssets,
    pub(super) accent: Color,
    pub(super) station: Option<&'a StationData>,
    pub(super) catalog: Option<&'a ProduceCatalog>,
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
            ShopCatalogue,
            ScrollPosition::default(),
        ))
        .with_children(|catalogue| match selected {
            ShopTab::Department(department) => {
                draw_department_shop(catalogue, shift, department, station, recipes_known, icons);
                if department == Department::Engineering {
                    super::draw_bench_shop(catalogue, mastery, tanks, shift, station, icons);
                }
                draw_department_sellers(catalogue, shift, department, catalog, station, icons);
            }
            ShopTab::Underworld => draw_underworld(catalogue, shift, icons),
        });
}

/// Catalogue cards wrap in pairs; a narrow board naturally falls back to one.
pub(super) fn product_grid() -> Node {
    Node {
        width: percent(100),
        flex_wrap: FlexWrap::Wrap,
        column_gap: px(8),
        row_gap: px(8),
        flex_shrink: 0.0,
        align_items: AlignItems::Stretch,
        ..default()
    }
}

pub(super) enum OfferArt {
    Products(Vec<(ItemArt, u32)>),
    Service(BookIcon, &'static str),
}

impl OfferArt {
    pub(super) fn item(art: ItemArt) -> Self {
        Self::Products(vec![(art, 1)])
    }

    pub(super) fn requisition(kind: RequisitionKind) -> Self {
        use RequisitionKind as R;
        match kind {
            // Representative vessels: the purchase deepens the next resupply,
            // rather than promising a particular pack composition here.
            R::Glassware => Self::Products(vec![
                (ItemArt::Container(ContainerKind::Beaker), 0),
                (ItemArt::Container(ContainerKind::LargeBeaker), 0),
            ]),
            R::ProduceCrate => Self::item(ItemArt::Parcel),
            R::AntitoxinCrate | R::KitchenCarePackage => {
                Self::item(ItemArt::Container(ContainerKind::Bottle))
            }
            R::ResearchGrant => Self::Service(BookIcon::Research, "+2 research"),
            R::SecondOpinion => Self::Service(BookIcon::Heal, "Ward against a wrong dose"),
            R::QuietWord => Self::Service(BookIcon::Controlled, "Clear current suspicion"),
            R::LookTheOtherWay => Self::Service(BookIcon::Ready, "Block the next raid"),
            R::ChainOfCustody => Self::Service(BookIcon::Key, "Guard against theft"),
            R::SecondInspection => Self::Service(BookIcon::Recorded, "Guard against sabotage"),
            R::CompedRound => Self::Service(BookIcon::Duration, "More patience next order"),
        }
    }

    pub(super) fn npc(
        kind: NpcRequisitionKind,
        station: Option<&StationData>,
        catalog: Option<&ProduceCatalog>,
    ) -> Self {
        use crate::combat::MeleeKind as M;
        use NpcRequisitionKind as N;
        match kind {
            N::IvyPack(id) => catalog.and_then(|c| c.pack(id)).map_or_else(
                || Self::item(ItemArt::Parcel),
                |pack| {
                    Self::Products(
                        pack.items
                            .iter()
                            .map(|(id, count)| (ItemArt::Produce(*id), *count))
                            .collect(),
                    )
                },
            ),
            N::IvyCrop(id) => Self::Products(vec![(
                ItemArt::Produce(id),
                crate::utility_ai::CROP_REQUEST_YIELD as u32,
            )]),
            N::SatoPack(id) => station.and_then(|s| s.config.supply.pack(id)).map_or_else(
                || Self::item(ItemArt::Parcel),
                |pack| {
                    Self::Products(
                        [
                            (
                                ItemArt::Container(ContainerKind::Beaker),
                                pack.beakers as u32,
                            ),
                            (
                                ItemArt::Container(ContainerKind::LargeBeaker),
                                pack.large as u32,
                            ),
                        ]
                        .into_iter()
                        .filter(|(_, count)| *count > 0)
                        .collect(),
                    )
                },
            ),
            N::LindqvistOverclock => Self::item(ItemArt::Overclock),
            N::LindqvistSyringeGun => Self::item(ItemArt::Container(ContainerKind::SyringeGun)),
            N::LindqvistPressureSprayer => {
                Self::item(ItemArt::Container(ContainerKind::PressureSprayer))
            }
            N::LindqvistChemicalJet => Self::item(ItemArt::Container(ContainerKind::ChemicalJet)),
            N::SatoWaterGun => Self::item(ItemArt::Container(ContainerKind::WaterGun)),
            N::LindqvistWrench => Self::item(ItemArt::Melee(M::Wrench)),
            N::LindqvistAxe => Self::item(ItemArt::Melee(M::Axe)),
            N::BexBaton => Self::item(ItemArt::Melee(M::Baton)),
            N::BexStaff => Self::item(ItemArt::Melee(M::Staff)),
            N::LindqvistBench(module) => Self::item(ItemArt::Bench(module)),
            N::LindqvistTank => Self::item(ItemArt::Container(ContainerKind::StockTank)),
            N::SatoCarton(form, count) => Self::Products(vec![(ItemArt::Container(form), count)]),
        }
    }
}

pub(super) enum OfferState {
    Available,
    Locked(String),
    Owned,
}

/// A product display with the same purchase action and authority checks.
/// Details are attached to both the card and its controller-focusable button.
#[allow(clippy::too_many_arguments)]
pub(super) fn offer(
    panel: &mut ChildSpawnerCommands,
    title: &str,
    description: &str,
    price: u32,
    credits: u32,
    action: PanelAction,
    state: OfferState,
    icons: &BookIconAssets,
    art: &OfferArt,
    accent: Color,
) {
    let locked = match &state {
        OfferState::Locked(reason) => Some(reason.as_str()),
        _ => None,
    };
    let available = matches!(state, OfferState::Available);
    let details = match &state {
        OfferState::Locked(reason) => format!("{description}\n\n{reason}"),
        OfferState::Owned => format!("Fitted. {description}"),
        OfferState::Available if price > credits => {
            format!("{description}\n\nNeeds {} more credits.", price - credits)
        }
        OfferState::Available => description.to_string(),
    };
    let mut card = panel.spawn((
        Node {
            flex_basis: percent(47),
            flex_grow: 1.0,
            min_width: px(180),
            flex_shrink: 0.0,
            padding: UiRect::all(px(10)),
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            border: UiRect::top(px(2)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(INSET_BG),
        BorderColor::all(accent.with_alpha(if available { 0.65 } else { 0.25 })),
        Interaction::None,
        TooltipSource::new(title, &details),
    ));
    if !available || price > credits {
        card.insert((
            crate::menu::NavigableTooltip,
            accessibility_label(
                format!("{title}, {price} credits. {details}"),
                Role::GenericContainer,
            ),
        ));
    }
    card.with_children(|card| {
        card.spawn(label(title, 14.0, TEXT));
        card.spawn((
            Node {
                width: percent(100),
                height: px(78),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(5)),
                column_gap: px(2),
                ..default()
            },
            BackgroundColor(accent.with_alpha(0.055)),
            Pickable::IGNORE,
        ))
        .with_children(|stage| match art {
            OfferArt::Products(products) => {
                let width = if products.len() > 1 { 52.0 } else { 104.0 };
                for (item, count) in products {
                    stage
                        .spawn((
                            Node {
                                width: px(width),
                                height: px(76),
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                ..default()
                            },
                            Pickable::IGNORE,
                        ))
                        .with_children(|object| {
                            object.spawn(portrait(icons, *item, width, width * 0.75));
                            let caption = match item {
                                ItemArt::Container(kind) if *count > 1 => {
                                    format!("{} x{count}", kind.capacity())
                                }
                                ItemArt::Container(kind) if products.len() > 1 => {
                                    kind.capacity().to_string()
                                }
                                _ if *count > 1 || products.len() > 1 && *count > 0 => {
                                    format!("x{count}")
                                }
                                _ => String::new(),
                            };
                            if !caption.is_empty() {
                                object.spawn((
                                    label(caption, 10.0, accent),
                                    Node {
                                        position_type: PositionType::Absolute,
                                        bottom: px(1),
                                        align_self: AlignSelf::Center,
                                        ..default()
                                    },
                                ));
                            }
                        });
                }
            }
            OfferArt::Service(icon, _) => {
                stage
                    .spawn((
                        Node {
                            width: px(58),
                            height: px(58),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(29)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BorderColor::all(accent.with_alpha(0.4)),
                        BackgroundColor(accent.with_alpha(0.08)),
                        Pickable::IGNORE,
                    ))
                    .with_children(|seal| {
                        seal.spawn(icon_image(icons, *icon, 34.0, accent));
                    });
            }
        });
        if let OfferArt::Service(_, effect) = art {
            card.spawn(label(*effect, 11.0, accent));
        }
        if let Some(reason) = locked {
            card.spawn(label(reason, 11.0, TEXT_SECONDARY));
        }
        card.spawn(Node {
            width: percent(100),
            flex_grow: 1.0,
            align_items: AlignItems::End,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(5),
            ..default()
        })
        .with_children(|footer| {
            footer.spawn(label(
                format!("{price} cr"),
                14.0,
                if price > credits { TEXT_DIM } else { TEXT },
            ));
            footer
                .spawn(styled_button(
                    match state {
                        OfferState::Available => "Buy",
                        OfferState::Locked(_) => "Locked",
                        OfferState::Owned => "Fitted",
                    },
                    action,
                    if available && price <= credits {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Disabled
                    },
                ))
                .insert((
                    TooltipSource::new(title, &details),
                    accessibility_label(
                        format!("{title}, {price} credits. {details}"),
                        Role::Button,
                    ),
                ));
        });
    });
}
