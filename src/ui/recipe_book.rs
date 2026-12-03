//! The recipe book: sidebar, entries, recipe trees and their text.

use super::*;

/// Whether a one-pot recipe needs the Reaction Chamber: only when room
/// temperature sits outside its window. Helbital's 250-550K, for one, reacts
/// in any beaker over its catalyst.
pub(super) fn needs_reaction_chamber(reaction: &chem_sim::Reaction) -> bool {
    let room = Kelvin::AMBIENT.0;
    reaction.min_temp.is_some_and(|t| t.0 > room) || reaction.max_temp.is_some_and(|t| t.0 < room)
}

pub(super) fn reaction_process_icon(reaction: &chem_sim::Reaction) -> BookIcon {
    if !reaction.catalysts.is_empty() {
        return BookIcon::Agitate;
    }
    match reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if needs_reaction_chamber(reaction) {
                BookIcon::ReactionChamber
            } else {
                BookIcon::DirectMix
            }
        }
        chem_sim::ReactionProcess::Staged => BookIcon::Agitate,
        chem_sim::ReactionProcess::Agitated { .. } => BookIcon::Agitate,
    }
}

/// The colour of the machine [`reaction_process_icon`] names, so the book's
/// chip matches that machine's panel frame. A direct mixture needs no machine.
pub(super) fn reaction_process_color(reaction: &chem_sim::Reaction) -> Color {
    match reaction_process_icon(reaction) {
        BookIcon::ReactionChamber => machine_accent(MachineKind::ReactionChamber),
        BookIcon::Agitate => machine_accent(MachineKind::SynthesisBench),
        _ => BOOK_ACCENT,
    }
}

/// Where a recipe is made, in the words the machines use. The one name the
/// book, the bench reference and a locked recipe's clue line all share.
pub(super) fn reaction_process_label(reaction: &chem_sim::Reaction) -> &'static str {
    if !reaction.catalysts.is_empty() {
        return "Synthesis Bench / Catalyst bed";
    }
    match reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if needs_reaction_chamber(reaction) {
                "Reaction Chamber"
            } else {
                "On contact"
            }
        }
        chem_sim::ReactionProcess::Staged | chem_sim::ReactionProcess::Agitated { .. } => {
            "Synthesis bench"
        }
    }
}

pub(super) fn filter_color(filter: BookFilter) -> Color {
    match filter {
        BookFilter::All => BOOK_ACCENT,
        BookFilter::Recorded => RecipeState::Recorded.color(),
        BookFilter::Ready => RecipeState::Ready.color(),
        BookFilter::Frontier => RecipeState::Frontier.color(),
        BookFilter::Locked => RecipeState::Locked.color(),
    }
}

/// The chemist's notes. Known recipes show the full method; locked ones show
/// only what a chemist would plausibly remember - what it treats, how many
/// ingredients, and whatever they have worked out so far.
///
/// Laid out as a sidebar of headings beside a scrolling pane. The single
/// column this replaced was written when there were nine recipes; there are
/// thirty-five now, and a chemist hunting for a burn treatment should not have
/// to scroll past the explosives to find it.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_reference_book(
    commands: &mut Commands,
    db: &ChemDb,
    knowledge: &Knowledge,
    view: &BookView,
    // Opened over a machine panel, which the same key closes back onto. Only
    // the header line differs, but it is the line that tells the player they
    // have not just walked away from the machine.
    at_machine: bool,
    career_stage: CareerStage,
    successes: u32,
    icons: &BookIconAssets,
    // Fades and settles the shell when a bookmark tab just handed off to it;
    // `settled` for an ordinary rebuild, which must not replay the entrance.
    entrance: bookmarks::PanelEntrance,
    // Empty unless the backpack tab is open - `sync_panel` only reads it then.
    carried: &[(CarrySlot, StoredItem)],
    orders: &[BookOrder],
    focused_order: Option<Entity>,
    stock: &StationStatusSnapshot,
) {
    let focused = focused_order
        .and_then(|entity| orders.iter().find(|order| order.entity == entity));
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
                        width: percent(95),
                        max_width: px(1360),
                        height: vh(92),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(16)),
                        row_gap: px(8),
                        border: UiRect::all(px(2)),
                        border_radius: BorderRadius::all(px(10)),
                        ..default()
                    },
                    BackgroundColor(PANEL_BG),
                    shell_chrome(view.category.color()),
                ))
                .with_children(|book| {
                    book.spawn(Node {
                        width: percent(100),
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        ..default()
                    })
                    .with_children(|header| {
                        header.spawn(row()).with_children(|title| {
                            title.spawn(icon_image(icons, BookIcon::Book, 30.0, BOOK_ACCENT));
                            title.spawn(heading("CHEMISTRY FIELD MANUAL"));
                        });
                        // The two halves of the manual. `NavigationTab(0, _)`
                        // puts them on the controller's first tab row, ahead
                        // of the state filters at row 1.
                        header.spawn(row()).with_children(|tabs| {
                            for (index, tab) in BookTab::ALL.into_iter().enumerate() {
                                let mut entity = tabs.spawn(icon_control(
                                    PanelAction::ShowBookTab(tab),
                                    tab.label(),
                                    tab.explanation(),
                                    if tab == BookTab::Stock { 128.0 } else { 86.0 },
                                    52.0,
                                ));
                                entity.insert(crate::menu::NavigationTab(0, index));
                                entity.with_children(|control| {
                                    control.spawn(icon_image(
                                        icons,
                                        tab.icon(),
                                        20.0,
                                        if tab == view.tab {
                                            BOOK_ACCENT
                                        } else {
                                            TEXT_DIM
                                        },
                                    ));
                                    control.spawn(label(tab.label(), 12.0, TEXT));
                                });
                                if tab == view.tab {
                                    entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                                }
                            }
                        });
                        header.spawn(button(
                            if at_machine {
                                "‹ Back to machine"
                            } else {
                                "‹ Back to lab"
                            },
                            PanelAction::CloseBook,
                        ));
                    });
                    book.spawn((
                        Node {
                            width: percent(100),
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            align_items: AlignItems::Center,
                            column_gap: px(6),
                            row_gap: px(5),
                            padding: UiRect::axes(px(8), px(6)),
                            border_radius: BorderRadius::all(px(6)),
                            ..default()
                        },
                        BackgroundColor(BOOK_PAPER),
                    ))
                    .with_children(|strip| {
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Book,
                            career_stage.label(),
                            "Career stage",
                            career_stage.expectation(),
                            BOOK_ACCENT,
                        );
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Orders,
                            successes.to_string(),
                            "Successful orders",
                            "Completed deliveries advance the lab's career expectations.",
                            GOOD_TEXT,
                        );
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Recorded,
                            format!(
                                "{} / {}",
                                knowledge.known_count(),
                                db.reactions.recipe_count()
                            ),
                            "Recipes recorded",
                            "Recipes recorded in this career.",
                            GOOD_TEXT,
                        );
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Research,
                            knowledge.research_points.to_string(),
                            "Research",
                            "Spend research to reveal the next recipe hint.",
                            Color::srgb(0.76, 0.68, 0.96),
                        );
                    });
                    book.spawn(wrap_row()).with_children(|links| {
                        links.spawn(styled_button("Bench Reference", PanelAction::OpenNotebook, ButtonTone::Utility));
                        if view.guide_active() {
                            links.spawn(styled_button("Resume guide", PanelAction::OpenNotebookGuide, ButtonTone::Utility));
                        }
                    });
                    if view.tab == BookTab::Recipes && !orders.is_empty() {
                        order_strip(book, orders, focused.map(|order| order.entity));
                    }

                    let progress = RecipeProgress::new(db, knowledge);
                    book.spawn(Node {
                        column_gap: px(16),
                        align_items: AlignItems::Start,
                        flex_grow: 1.0,
                        min_height: px(0),
                        ..default()
                    })
                    .with_children(|columns| {
                        match (view.tab, view.open_recipe) {
                            (BookTab::Backpack, _) => backpack_body(columns, view, carried, icons),
                            (BookTab::Stock, _) => {
                                stock_book(columns, db, knowledge, &progress, view, stock)
                            }
                            (BookTab::Recipes, Some(id)) => spawn_recipe_tree(
                                columns,
                                db,
                                knowledge,
                                &progress,
                                db.reactions.get(id),
                                &view.tree_open,
                                view.recipe_focus.root,
                                icons,
                                focused,
                            ),
                            (BookTab::Recipes, None) => {
                                book_sidebar(columns, db, knowledge, view.category, icons);
                                book_entries(
                                    columns, db, knowledge, &progress, view, icons, focused,
                                );
                            }
                        }
                    });
                });
        });
}

/// The accepted orders link to the matching-method page in the notebook.
pub(super) fn order_strip(
    book: &mut ChildSpawnerCommands,
    orders: &[BookOrder],
    focused: Option<Entity>,
) {
    book.spawn(wrap_row()).with_children(|strip| {
        strip.spawn(label("ORDERS", 12.0, ORDER_ACCENT));
        for order in orders {
            let mut entity = strip.spawn(button(
                order.label.clone(),
                PanelAction::FocusOrder(order.entity),
            ));
            if focused == Some(order.entity) {
                entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
            }
        }
    });
}

/// The column of headings, each with how much of it the chemist has recorded.
pub(super) fn book_sidebar(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    selected: BookSection,
    icons: &BookIconAssets,
) {
    columns
        .spawn((
            Node {
                width: px(154),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_content: AlignContent::FlexStart,
                column_gap: px(4),
                row_gap: px(4),
                padding: UiRect::all(px(3)),
                flex_shrink: 0.0,
                border_radius: BorderRadius::all(px(7)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
        ))
        .with_children(|sidebar| {
            for (index, tab) in BookSection::sidebar().enumerate() {
                let (known, total) = category_counts(db, knowledge, tab);
                let mut entity = sidebar.spawn(icon_control(
                    PanelAction::ShowCategory(tab),
                    tab.name(),
                    tab.blurb(),
                    72.0,
                    52.0,
                ));
                entity.insert(crate::menu::NavigationTab(0, index));
                entity.with_children(|control| {
                    control.spawn(icon_image(
                        icons,
                        tab.icon(),
                        25.0,
                        if tab == selected {
                            tab.color()
                        } else {
                            tab.muted()
                        },
                    ));
                    control.spawn(label(format!("{known}/{total}"), 12.0, TEXT));
                    // How much of the heading is recorded, as a bar in its colour.
                    control
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(6),
                                right: px(6),
                                bottom: px(4),
                                height: px(2),
                                border_radius: BorderRadius::all(px(1)),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.07)),
                            Pickable::IGNORE,
                        ))
                        .with_child((
                            Node {
                                width: percent(100.0 * known as f32 / total.max(1) as f32),
                                height: percent(100),
                                border_radius: BorderRadius::all(px(1)),
                                ..default()
                            },
                            BackgroundColor(tab.color()),
                            Pickable::IGNORE,
                        ));
                });
                // Same marker the dispense-amount row uses, so `button_feedback`
                // colours the open tab with no extra code.
                if tab == selected {
                    entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                }
            }
        });
}

pub(super) const BOOK_PAGE_SIZE: usize = 6;

/// Everything needed to classify the notebook without re-walking the reaction
/// graph once for every badge. `ready_products` are one successful experiment
/// away; permitting those as inputs defines the next visible frontier.
pub(super) struct RecipeProgress {
    pub(super) available: HashSet<ReagentId>,
    pub(super) ready_products: HashSet<ReagentId>,
}

impl RecipeProgress {
    pub(super) fn new(db: &ChemDb, knowledge: &Knowledge) -> Self {
        let available = knowledge.available_reagents(db);
        let ready_products = db
            .reactions
            .iter()
            .filter(|reaction| !knowledge.is_known(reaction.id))
            .filter(|reaction| reaction_inputs_are_in(reaction, &available))
            .flat_map(|reaction| reaction.product_ids())
            .collect();
        Self {
            available,
            ready_products,
        }
    }

    pub(super) fn state(
        &self,
        knowledge: &Knowledge,
        reaction: &chem_sim::Reaction,
    ) -> RecipeState {
        if knowledge.is_known(reaction.id) {
            return RecipeState::Recorded;
        }
        if reaction_inputs_are_in(reaction, &self.available) {
            return RecipeState::Ready;
        }
        if reaction
            .reactants
            .iter()
            .chain(reaction.catalysts.iter())
            .all(|(id, _)| self.available.contains(id) || self.ready_products.contains(id))
        {
            return RecipeState::Frontier;
        }
        RecipeState::Locked
    }

    /// The smallest useful step from the current notebook: something ready to
    /// discover first, otherwise something one precursor beyond it. This is a
    /// recommendation, not a lock; every card remains browsable.
    pub(super) fn recommendation<'a>(
        &self,
        db: &'a ChemDb,
        knowledge: &Knowledge,
    ) -> Option<(RecipeState, &'a chem_sim::Reaction)> {
        db.reactions
            .iter()
            .filter_map(|reaction| {
                let state = self.state(knowledge, reaction);
                matches!(state, RecipeState::Ready | RecipeState::Frontier)
                    .then_some((state, reaction))
            })
            .min_by_key(|(state, reaction)| {
                (
                    *state,
                    reaction.reactants.len() + reaction.catalysts.len(),
                    product_name(db, reaction.id),
                )
            })
    }
}

pub(super) fn reaction_inputs_are_in(
    reaction: &chem_sim::Reaction,
    reagents: &HashSet<ReagentId>,
) -> bool {
    reaction
        .reactants
        .iter()
        .chain(reaction.catalysts.iter())
        .all(|(id, _)| reagents.contains(id))
}

pub(super) fn filter_matches(filter: BookFilter, state: RecipeState) -> bool {
    matches!(filter, BookFilter::All)
        || matches!(
            (filter, state),
            (BookFilter::Recorded, RecipeState::Recorded)
                | (BookFilter::Ready, RecipeState::Ready)
                | (BookFilter::Frontier, RecipeState::Frontier)
                | (BookFilter::Locked, RecipeState::Locked)
        )
}

/// The browse screen: category navigation stays fixed at the left while the
/// right side holds state filters, a bounded page of large cards and paging.
fn stock_controls() -> Node {
    Node {
        align_items: AlignItems::Center,
        flex_wrap: FlexWrap::Wrap,
        column_gap: px(8),
        row_gap: px(6),
        ..default()
    }
}

fn stock_book(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    view: &BookView,
    station: &StationStatusSnapshot,
) {
    use crate::utility_ai::supply::{intake_location, stock_matches, stock_name, stock_use};

    let department = view.stock_department.unwrap_or(Department::Medical);
    let shelf = station
        .get(department)
        .and_then(|snapshot| snapshot.aid.as_ref());
    columns
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            align_self: AlignSelf::Stretch,
            min_width: px(0),
            min_height: px(0),
            row_gap: px(8),
            ..default()
        })
        .with_children(|page| {
            page.spawn(stock_controls()).with_children(|tabs| {
                for choice in Department::ALL {
                    tabs.spawn(styled_button(
                        choice.label(),
                        PanelAction::ShowDepartmentStock(Some(choice), None),
                        if choice == department {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Utility
                        },
                    ));
                }
            });
            page.spawn(stock_controls()).with_children(|header| {
                header.spawn(label(
                    format!(
                        "{} intake · {}",
                        department.label(),
                        intake_location(department)
                    ),
                    15.0,
                    TEXT_SECONDARY,
                ));
                if view.stock_class.is_some() {
                    header.spawn(styled_button(
                        "View all categories",
                        PanelAction::ShowDepartmentStock(Some(department), None),
                        ButtonTone::Utility,
                    ));
                }
            });
            page.spawn((
                Node {
                    min_height: px(0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    row_gap: px(8),
                    ..default()
                },
                ScrollPosition::default(),
                ScrollPane,
            ))
            .with_children(|categories| {
                for &class in crate::utility_ai::stock_classes(department) {
                    if view.stock_class.is_some_and(|focus| focus != class) {
                        continue;
                    }
                    let name = stock_name(department, class);
                    let status = shelf.and_then(|shelf| {
                        shelf
                            .stock
                            .iter()
                            .find(|reading| reading.class == Some(class) || reading.injury == name)
                    });
                    let fixed = view.stock_class == Some(class);
                    categories
                        .spawn((
                            Node { flex_shrink: 0.0, row_gap: px(6), ..section() },
                            BackgroundColor(INSET_BG),
                        ))
                        .with_children(|card| {
                            card.spawn(stock_controls()).with_children(|heading| {
                                heading.spawn(styled_button(
                                    name,
                                    PanelAction::ShowDepartmentStock(
                                        Some(department),
                                        (!fixed).then_some(class),
                                    ),
                                    if fixed {
                                        ButtonTone::Primary
                                    } else {
                                        ButtonTone::Utility
                                    },
                                ));
                                if let Some(stock) = status {
                                    let state = supply_intake::stock_status(stock);
                                    let label_text = format!(
                                        "{state} · {} free · {} inbound",
                                        stock.room,
                                        stock.incoming
                                    );
                                    heading.spawn(label(label_text, 14.0, TEXT_SECONDARY));
                                }
                            });
                            card.spawn(label(stock_use(department, class), 14.0, TEXT_SECONDARY));
                            if fixed || view.stock_class.is_none() {
                                for (group, products, requires_research) in [
                                    ("Available chemicals", &progress.available, false),
                                    ("Research available", &progress.ready_products, true),
                                ] {
                                    let mut options: Vec<_> = db
                                        .reagents
                                        .iter()
                                        .filter(|r| {
                                            products.contains(&r.id)
                                                && stock_matches(department, class, r)
                                                && (!requires_research
                                                    || !progress.available.contains(&r.id))
                                        })
                                        .collect();
                                    options.sort_by(|a, b| a.name.cmp(&b.name));
                                    if options.is_empty() {
                                        continue;
                                    }
                                    card.spawn(label(group, 13.0, BOOK_ACCENT));
                                    card.spawn(stock_controls()).with_children(|row| {
                                        for reagent in options {
                                            let recipe = db
                                                .reactions
                                                .iter()
                                                .filter(|recipe| {
                                                    recipe.product_ids().any(|id| id == reagent.id)
                                                })
                                                .filter(|recipe| {
                                                    matches!(
                                                        progress.state(knowledge, recipe),
                                                        RecipeState::Recorded | RecipeState::Ready
                                                    )
                                                })
                                                .min_by_key(|recipe| {
                                                    (
                                                        progress.state(knowledge, recipe),
                                                        recipe.reactants.len(),
                                                    )
                                                });
                                            if let Some(recipe) = recipe {
                                                row.spawn(styled_button_with_node(
                                                    reagent.name.as_str(),
                                                    PanelAction::NotebookStudy(recipe.id),
                                                    ButtonTone::Utility,
                                                    Node { margin: UiRect::ZERO, ..machine_button_node() },
                                                ));
                                            } else {
                                                row.spawn((
                                                    Node {
                                                        padding: UiRect::axes(px(11), px(7)),
                                                        border_radius: BorderRadius::all(px(4)),
                                                        ..default()
                                                    },
                                                    BackgroundColor(SECTION_BG),
                                                )).with_child(label(reagent.name.as_str(), 14.0, TEXT_SECONDARY));
                                            }
                                        }
                                    });
                                }
                            }
                        });
                }
            });
        });
}

pub(super) fn book_entries(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    view: &BookView,
    icons: &BookIconAssets,
    // The focused order, if one is.
    focused: Option<&BookOrder>,
) {
    let (title, blurb) = match view.category {
        BookSection::All => (
            "All chemistry",
            "Browse every recorded and discoverable method.",
        ),
        section => (section.name(), section.blurb()),
    };
    let tier =
        |reaction: &chem_sim::Reaction| focused.and_then(|order| order.tier_of(db, reaction));
    let all = recipes_in(db, knowledge, view.category);
    let state_count = |wanted| {
        all.iter()
            .filter(|reaction| progress.state(knowledge, reaction) == wanted)
            .count()
    };
    let recorded = state_count(RecipeState::Recorded);
    let ready = state_count(RecipeState::Ready);
    let frontier = state_count(RecipeState::Frontier);
    let locked = state_count(RecipeState::Locked);
    let mut visible: Vec<_> = all
        .into_iter()
        .filter(|reaction| filter_matches(view.filter, progress.state(knowledge, reaction)))
        .collect();
    visible.sort_by_key(|reaction| {
        (
            // Best reward first; what the order would not take last.
            std::cmp::Reverse(tier(reaction)),
            progress.state(knowledge, reaction),
            crate::knowledge::product_name(db, reaction.id),
        )
    });

    let (page, page_count, first, last) = book_page_window(visible.len(), view.page);

    columns
        .spawn(Node {
            flex_grow: 1.0,
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            row_gap: px(8),
            ..default()
        })
        .with_children(|entries| {
            // Filters and pager sit above the scroll pane, not in it: under a
            // category's blurb and a page of cards they rode up and down with
            // the content, so clicking through them meant re-aiming each time.
            entries
                .spawn(Node {
                    width: percent(100),
                    flex_wrap: FlexWrap::Wrap,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    row_gap: px(6),
                    flex_shrink: 0.0,
                    ..default()
                })
                .with_children(|toolbar| {
                    toolbar.spawn(row()).with_children(|filters| {
                        for (index, filter) in BookFilter::ALL.into_iter().enumerate() {
                            let count = match filter {
                                BookFilter::All => recorded + ready + frontier + locked,
                                BookFilter::Recorded => recorded,
                                BookFilter::Ready => ready,
                                BookFilter::Frontier => frontier,
                                BookFilter::Locked => locked,
                            };
                            let mut entity = filters.spawn(icon_control(
                                PanelAction::ShowBookFilter(filter),
                                filter.label(),
                                filter.explanation(),
                                62.0,
                                62.0,
                            ));
                            entity.insert(crate::menu::NavigationTab(1, index));
                            entity.with_children(|control| {
                                control.spawn(icon_image(
                                    icons,
                                    filter.icon(),
                                    22.0,
                                    if filter == view.filter {
                                        filter_color(filter)
                                    } else {
                                        TEXT_DIM
                                    },
                                ));
                                control.spawn(label(count.to_string(), 12.0, TEXT));
                            });
                            if filter == view.filter {
                                entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                            }
                        }
                    });

                    // Both buttons always, disabled at the ends, and the label
                    // a fixed width, so nothing slides sideways between pages.
                    let tone = |enabled: bool| {
                        if enabled {
                            ButtonTone::Choice
                        } else {
                            ButtonTone::Disabled
                        }
                    };
                    toolbar.spawn(row()).with_children(|pager| {
                        pager.spawn(styled_button(
                            "‹ Previous page",
                            PanelAction::SetBookPage(page.saturating_sub(1)),
                            tone(page > 0),
                        ));
                        pager.spawn((
                            label(
                                if visible.is_empty() {
                                    "Page 1/1  ·  none".to_string()
                                } else {
                                    format!(
                                        "Page {}/{}  ·  {}–{} of {}",
                                        page + 1,
                                        page_count,
                                        first + 1,
                                        last,
                                        visible.len()
                                    )
                                },
                                13.0,
                                TEXT_DIM,
                            ),
                            Node {
                                // Fits the widest "Page 25/25  ·  145–147 of 147".
                                width: px(245),
                                ..default()
                            },
                            TextLayout {
                                linebreak: LineBreak::NoWrap,
                                ..default()
                            },
                        ));
                        pager.spawn(styled_button(
                            "Next page ›",
                            PanelAction::SetBookPage(page + 1),
                            tone(page + 1 < page_count),
                        ));
                    });
                });

            entries
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(8),
                        // vh(69) before the toolbar moved out above it.
                        max_height: vh(60),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    ScrollPane,
                ))
                .with_children(|pane| {
                    pane.spawn(row()).with_children(|heading_row| {
                        heading_row
                            .spawn(icon_badge(title, blurb, 36.0))
                            .with_children(|badge| {
                                badge.spawn(icon_image(
                                    icons,
                                    view.category.icon(),
                                    23.0,
                                    view.category.color(),
                                ));
                            });
                        heading_row.spawn(label(title, 20.0, view.category.color()));
                    });
                    pane.spawn(accent_rule(view.category.color()));

                    if let Some((state, reaction)) = progress.recommendation(db, knowledge) {
                        let guidance = match state {
                            RecipeState::Ready => "all inputs are obtainable now",
                            RecipeState::Frontier => "discover ingredient recipes first",
                            _ => unreachable!("recommendations only use actionable states"),
                        };
                        pane.spawn((
                            Node {
                                width: percent(100),
                                padding: UiRect::axes(px(10), px(7)),
                                align_items: AlignItems::Center,
                                column_gap: px(8),
                                border: UiRect::left(px(3)),
                                border_radius: BorderRadius::all(px(5)),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.11, 0.20, 0.27, 0.88)),
                            BorderColor::from(state.color()),
                        ))
                        .with_children(|next| {
                            next.spawn(icon_image(icons, state.icon(), 24.0, state.color()));
                            next.spawn(label("NEXT EXPERIMENT", 13.0, state.color()));
                            next.spawn(label(product_name(db, reaction.id), 15.0, TEXT));
                            next.spawn(label(guidance, 12.0, TEXT_DIM));
                        });
                    }

                    if visible.is_empty() {
                        pane.spawn(label(
                            "No methods match this view. Try another status or category.",
                            14.0,
                            TEXT_DIM,
                        ));
                        return;
                    }

                    pane.spawn(Node {
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_content: AlignContent::FlexStart,
                        column_gap: px(10),
                        row_gap: px(10),
                        ..default()
                    })
                    .with_children(|cards| {
                        for reaction in &visible[first..last] {
                            book_entry(
                                cards,
                                db,
                                knowledge,
                                progress,
                                reaction,
                                icons,
                                tier(reaction),
                            );
                        }
                    });
                });
        });
}

pub(super) fn book_page_window(
    total: usize,
    requested_page: usize,
) -> (usize, usize, usize, usize) {
    let page_count = total.div_ceil(BOOK_PAGE_SIZE).max(1);
    let page = requested_page.min(page_count - 1);
    let first = page * BOOK_PAGE_SIZE;
    let last = (first + BOOK_PAGE_SIZE).min(total);
    (page, page_count, first, last)
}

/// One method card. It carries only the information needed to choose a recipe;
/// the exact formula and full effect audit belong on the detail screen.
#[derive(Component)]
pub(super) struct OrderMatchOutline;

/// The thick reward-coloured frame stays inside the card during hover feedback.
pub(super) fn order_match_outline(parent: &mut ChildSpawnerCommands, tier: Medal) {
    parent.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(6),
            right: px(2),
            top: px(2),
            bottom: px(2),
            border: UiRect::all(px(3)),
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BorderColor::all(tier.color()),
        Pickable::IGNORE,
        OrderMatchOutline,
    ));
}

pub(super) fn book_entry(
    pane: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
    // Would satisfy the focused order, and what a clean batch would earn.
    // The frame and badge share the reward tier's colour.
    matched: Option<Medal>,
) {
    let state = progress.state(knowledge, reaction);
    let title = product_name(db, reaction.id);
    let product = reaction
        .products
        .first()
        .map(|(id, _)| db.reagents.get(*id));
    let presentation = RecipePresentation::new(reaction, product);
    let categories = reaction_categories(db, reaction.id);
    let hue = category_color(categories.first().copied());
    let mut card = section();
    card.width = percent(48.5);
    card.min_height = px(148);
    card.border = UiRect::all(px(1));
    card.padding.left = px(14);

    let mut entry = pane.spawn((
        Button,
        card,
        BackgroundColor(SECTION_BG),
        BorderColor::all(Color::srgba(0.25, 0.31, 0.38, 0.78)),
        // A child of its own, not the card's colours: `button_feedback`
        // repaints the card's background and border on every hover.
        BackgroundGradient::from(LinearGradient::to_right(vec![
            ColorStop::percent(hue.with_alpha(0.12), 0),
            ColorStop::percent(hue.with_alpha(0.0), 60),
        ])),
        accessibility_label(format!("Open {title}"), Role::Button),
        PanelAction::OpenRecipe(reaction.id),
    ));
    entry.with_children(|entry| {
        if let Some(tier) = matched {
            order_match_outline(entry, tier);
        }
        entry.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                bottom: px(0),
                width: px(4),
                border_radius: BorderRadius::left(px(5)),
                ..default()
            },
            BackgroundColor(if state == RecipeState::Locked {
                hue.mix(&TEXT_DIM, 0.6)
            } else {
                hue
            }),
            Pickable::IGNORE,
        ));
        entry.spawn(row()).with_children(|top| {
            status_seal(top, icons, state);
            if let Some(product) = product {
                let [r, g, b] = product.color;
                top.spawn(swatch_chip(Color::srgb(r, g, b)));
            }
            top.spawn(label(title, 18.0, TEXT));
        });

        entry.spawn(wrap_row()).with_children(|badges| {
            if let Some(tier) = matched {
                badges
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(8), px(5)),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        },
                        BackgroundColor(tier.color()),
                    ))
                    .with_children(|badge| {
                        badge.spawn(label(tier.label().to_uppercase(), 12.0, INSET_BG));
                    });
            }
            for category in categories {
                badges
                    .spawn(icon_badge(category.label(), category.blurb(), 30.0))
                    .with_children(|badge| {
                        badge.spawn(icon_image(
                            icons,
                            BookIcon::category(Some(*category)),
                            17.0,
                            category_color(Some(*category)),
                        ));
                    });
            }
            for (department, takes) in product.map(stocked_by).unwrap_or_default() {
                badges
                    .spawn(icon_badge(
                        format!("{} stock", department.label()),
                        takes.clone(),
                        30.0,
                    ))
                    .with_children(|badge| {
                        badge.spawn(label(
                            format!("{} · {}", department.label(), takes),
                            12.0,
                            department_accent(department),
                        ));
                    });
            }
        });

        if let Some(treats) = product.and_then(|p| p.treats.as_ref()) {
            entry.spawn(label(treats.clone(), 13.0, TEXT_SECONDARY));
        }

        entry.spawn(wrap_row()).with_children(|facts| {
            fact_chip(
                facts,
                icons,
                BookIcon::Inputs,
                presentation.input_count.to_string(),
                "Inputs",
                "Number of reactants and catalysts required by this method.",
                TEXT_DIM,
            );
            fact_chip(
                facts,
                icons,
                reaction_process_icon(reaction),
                reaction_process_label(reaction),
                "Workstation",
                preparation_line(db, reaction),
                reaction_process_color(reaction),
            );
            if presentation.catalyst_count > 0 {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Catalyst,
                    presentation.catalyst_count.to_string(),
                    "Catalyst",
                    "Required for the reaction but not consumed by it.",
                    Color::srgb(0.82, 0.70, 0.38),
                );
            }
            if reaction.min_temp.is_some() || reaction.max_temp.is_some() {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Temperature,
                    presentation.temperature.clone(),
                    "Temperature",
                    "The valid reaction temperature envelope. Exact limits remain printed here.",
                    Color::srgb(0.92, 0.52, 0.34),
                );
            }
            if let Some(ph) = &presentation.ph {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Ph,
                    ph.clone(),
                    "pH window",
                    "The batch must remain inside this acidity range.",
                    Color::srgb(0.64, 0.76, 0.96),
                );
            }
            if let Some(minimum) = &presentation.minimum_purity {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Purity,
                    minimum.clone(),
                    "Minimum purity",
                    "Consumed inputs below this purity prevent the method from starting.",
                    GOOD_TEXT,
                );
            }
            if let (Some(threshold), Some(overheat)) =
                (reaction.overheat_temp, presentation.overheat.as_ref())
            {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Explosive,
                    format!(">{threshold}"),
                    "Overheat hazard",
                    overheat.clone(),
                    Color::srgb(0.94, 0.38, 0.28),
                );
            }
            if let Some(profile) = &presentation.profile {
                if profile.controlled {
                    fact_chip(
                        facts,
                        icons,
                        BookIcon::Controlled,
                        "controlled",
                        "Controlled substance",
                        "Station policy treats this product as controlled material.",
                        Color::srgb(0.86, 0.60, 0.38),
                    );
                }
                if profile.explosive {
                    fact_chip(
                        facts,
                        icons,
                        BookIcon::Explosive,
                        "energetic",
                        "Energetic product",
                        "The product carries its own temperature-triggered explosive profile.",
                        Color::srgb(0.94, 0.38, 0.28),
                    );
                }
            }
        });
    });
}

/// The departments whose supply box takes `product`, each with what it takes
/// it as ("Fertiliser"): the same judgement the box makes, so a tag never
/// promises stock the box then refuses. Medical's shelf counts a medicine
/// for every class it treats; any other store files it under its first job
/// (`supply::stock_class_of`), so ammonia reads as fertiliser, not pesticide.
pub(super) fn stocked_by(product: &chem_sim::Reagent) -> Vec<(Department, String)> {
    Department::ALL
        .into_iter()
        .filter_map(|department| {
            let takes: Vec<&str> = crate::utility_ai::stock_classes(department)
                .iter()
                .filter(|&&class| {
                    crate::utility_ai::supply::stock_matches(department, class, product)
                })
                .map(|&class| crate::utility_ai::supply::stock_name(department, class))
                .collect();
            (!takes.is_empty()).then(|| (department, takes.join(", ")))
        })
        .collect()
}

pub(super) fn temperature_value(reaction: &chem_sim::Reaction) -> String {
    if matches!(reaction.process, chem_sim::ReactionProcess::Staged) {
        return "See each process stage".to_string();
    }
    match (reaction.min_temp, reaction.max_temp) {
        (Some(min), Some(max)) => format!("{min}–{max}"),
        (Some(min), None) => format!("≥{min}"),
        (None, Some(max)) => format!("≤{max}"),
        (None, None) => "ambient".to_string(),
    }
}

pub(super) fn ph_value(reaction: &chem_sim::Reaction) -> String {
    match (reaction.min_ph, reaction.optimal_ph, reaction.max_ph) {
        (Some(min), Some(optimum), Some(max)) => {
            format!("{min:.1}–{max:.1}  ◇{optimum:.1}")
        }
        (Some(min), _, Some(max)) => format!("{min:.1}–{max:.1}"),
        _ => "unrestricted".to_string(),
    }
}

pub(super) fn overheat_explanation(reaction: &chem_sim::Reaction) -> String {
    match reaction.overheat {
        chem_sim::Overheat::ReducedYield { .. } => {
            "Crossing the printed threshold reduces output yield.".to_string()
        }
        chem_sim::Overheat::Detonate { power } => {
            format!("Crossing the printed threshold detonates the batch at power {power:.1}.")
        }
        chem_sim::Overheat::Ruin => {
            "Crossing the printed threshold ruins the entire batch.".to_string()
        }
    }
}

pub(super) fn recipe_complexity_line(reaction: &chem_sim::Reaction) -> String {
    let mut traits = vec![format!(
        "{} input{}",
        reaction.reactants.len() + reaction.catalysts.len(),
        if reaction.reactants.len() + reaction.catalysts.len() == 1 {
            ""
        } else {
            "s"
        }
    )];
    // Named like the reference rail and the bench name them: a two-sided
    // recipe never starts with everything poured into one beaker.
    traits.push(reaction_process_label(reaction).to_string());
    match reaction.process {
        chem_sim::ReactionProcess::Agitated { .. } => traits.push("Beaker A + Beaker B".into()),
        chem_sim::ReactionProcess::Staged => traits.push("staged feed".into()),
        chem_sim::ReactionProcess::Ambient => {}
    }
    if !reaction.catalysts.is_empty() {
        traits.push("catalyst".to_string());
    }
    if reaction.min_ph.is_some() || reaction.max_ph.is_some() {
        traits.push("pH-sensitive".to_string());
    }
    if reaction.min_purity.is_some() {
        traits.push("purity-sensitive".to_string());
    }
    traits.join("  ·  ")
}

/// How many levels of "what feeds this" the tree will open. Current data's
/// deepest chain is a handful; this leaves headroom without being unbounded.
pub(super) const MAX_TREE_DEPTH: usize = 8;

pub(super) fn section_header(
    parent: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    title: &'static str,
    body: &'static str,
) {
    parent.spawn(row()).with_children(|header| {
        header
            .spawn(icon_badge(title, body, 34.0))
            .with_children(|badge| {
                badge.spawn(icon_image(icons, icon, 20.0, BOOK_ACCENT));
            });
        header.spawn(label(title, 13.0, Color::srgb(0.60, 0.74, 0.92)));
    });
}

/// A reagent chip: its colour, how much (parts, or u for a catalyst; none for
/// a product, whose yield follows it), and its name.
pub(super) fn reagent_token(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    reagent: ReagentId,
    quantity: Option<String>,
) {
    let definition = db.reagents.get(reagent);
    let [r, g, b] = definition.color;
    parent
        .spawn((
            Node {
                min_height: px(36),
                padding: UiRect::axes(px(8), px(5)),
                align_items: AlignItems::Center,
                column_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
            BorderColor::all(Color::srgb(
                0.28 + r * 0.42,
                0.28 + g * 0.42,
                0.28 + b * 0.42,
            )),
        ))
        .with_children(|token| {
            token.spawn(swatch_chip(Color::srgb(r, g, b)));
            if let Some(quantity) = quantity {
                token.spawn(label(quantity, 16.0, TEXT));
            }
            token.spawn(label(definition.name.clone(), 13.0, TEXT));
        });
}

/// Which recipe the rail's detail block is showing, if any.
///
/// The player's own rail pick wins; otherwise the book's open recipe carries
/// over, which is what makes "open it in the manual, press Esc, keep working"
/// do the obvious thing - [`BookView::open_recipe`] already survives that
/// transition untouched (see `InteractionMode::toggled_book`).
pub(super) fn rail_subject(view: &BookView) -> Option<ReactionId> {
    view.rail_recipe.or_else(|| {
        (!view.notebook.ignore_book_recipe).then_some(view.open_recipe).flatten()
    })
}

/// What the rail lists under a heading: the methods the chemist has recorded.
///
/// The rail is a working surface, not the whole manual - it is a small box
/// beside a machine. A recorded method is the only kind with a formula to
/// read, and reading a formula while the controls that use it are on screen is
/// the entire reason this exists; every other state is a row that cannot
/// answer the question being asked of it. The manual (B) still holds all of
/// them, hints and purchases included.
///
/// [`recipes_in`] already orders recorded-first then alphabetically, so with
/// one state left the list comes out alphabetical.
pub(super) fn rail_recipes<'a>(
    db: &'a ChemDb,
    knowledge: &Knowledge,
    category: Option<Category>,
) -> Vec<&'a chem_sim::Reaction> {
    recipes_in(db, knowledge, category.into())
        .into_iter()
        .filter(|reaction| knowledge.is_known(reaction.id))
        .collect()
}

/// The reference box beside a machine panel: a working copy of the manual,
/// narrowed to the methods the chemist has recorded.
///
/// This exists so a recipe can be read *while* the controls that use it are on
/// screen. The manual covers the machine panel completely, so consulting it
/// mid-batch means closing the machine, reading, and reopening - the loop this
/// replaces.
///
/// A category picker and bounded list leave room for the selected formula.
/// Orders scroll separately. Only recorded formulas are shown; see
/// [`rail_recipes`] and [`reference::rail`].
///
/// Spoiler discipline comes free from that filter, but is still asserted
/// rather than assumed: [`formula_strip`] carries no gate of its own - the
/// gate lives in its callers, here and in [`render_recipe_node`] - so the
/// `is_known` check below is what keeps the research economy honest if the
/// list's filter ever loosens again.
#[derive(Component)]
pub(crate) struct MachineReferenceRail;

pub(super) fn formula_strip(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
    batch: Option<(String, bool)>,
) {
    let part = part_size(&reaction.reactants);
    card(parent, "FORMULA", |formula| {
        formula.spawn(wrap_row()).with_children(|line| {
            for (index, &(reagent, amount)) in reaction.reactants.iter().enumerate() {
                if index > 0 {
                    line.spawn(label("+", 18.0, TEXT_DIM));
                }
                reagent_token(line, db, reagent, Some(parts(amount, part)));
            }
            line.spawn(label("→", 24.0, BOOK_ACCENT));
            for (index, &(reagent, amount)) in reaction.products.iter().enumerate() {
                if index > 0 {
                    line.spawn(label("+", 18.0, TEXT_DIM));
                }
                reagent_token(line, db, reagent, None);
                line.spawn(label(yield_text(reaction, amount), 13.0, TEXT_DIM));
            }
        });
        if let Some((text, for_order)) = batch {
            formula.spawn(label(text, 14.0, if for_order { ORDER_ACCENT } else { TEXT_SECONDARY }));
        }
        if !reaction.catalysts.is_empty() {
            formula.spawn(row()).with_children(|catalysts| {
                catalysts
                    .spawn(icon_badge(
                        "Catalyst",
                        "Required for the reaction but not consumed by it.",
                        34.0,
                    ))
                    .with_children(|badge| {
                        badge.spawn(icon_image(
                            icons,
                            BookIcon::Catalyst,
                            19.0,
                            Color::srgb(0.82, 0.70, 0.38),
                        ));
                    });
                catalysts.spawn(label("NOT CONSUMED", 12.0, Color::srgb(0.82, 0.70, 0.38)));
                for &(reagent, amount) in &reaction.catalysts {
                    reagent_token(catalysts, db, reagent, Some(amount.to_string()));
                }
            });
        }
    });
}

pub(super) fn process_dashboard(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
) {
    let presentation = RecipePresentation::new(reaction, None);
    card(parent, "PROCESS & LIMITS", |process| {
        process.spawn(wrap_row()).with_children(|facts| {
            fact_chip(
                facts,
                icons,
                reaction_process_icon(reaction),
                reaction_process_label(reaction),
                "Workstation",
                preparation_line(db, reaction),
                reaction_process_color(reaction),
            );
            fact_chip(
                facts,
                icons,
                match reaction.process {
                    chem_sim::ReactionProcess::Staged | chem_sim::ReactionProcess::Agitated { .. } => BookIcon::Agitate,
                    chem_sim::ReactionProcess::Ambient => BookIcon::DirectMix,
                },
                match reaction.process {
                    chem_sim::ReactionProcess::Staged => "feed / condition / finish",
                    chem_sim::ReactionProcess::Agitated { .. } => "staged agitation",
                    chem_sim::ReactionProcess::Ambient => "combine",
                },
                "Procedure",
                preparation_line(db, reaction),
                Color::srgb(0.66, 0.80, 0.93),
            );
            fact_chip(
                facts,
                icons,
                BookIcon::Duration,
                presentation.processing.clone(),
                "Processing time",
                "Instant methods resolve on contact; timed methods consume reaction units each second.",
                Color::srgb(0.76, 0.68, 0.96),
            );
            fact_chip(
                facts,
                icons,
                BookIcon::Temperature,
                presentation.temperature.clone(),
                "Temperature",
                "Valid reaction temperature. Overheat limits are shown separately.",
                Color::srgb(0.92, 0.52, 0.34),
            );
            if let Some(ph) = &presentation.ph {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Ph,
                    ph.clone(),
                    "pH window",
                    "Range and optimum acidity for this method.",
                    Color::srgb(0.64, 0.76, 0.96),
                );
            }
            if let Some(minimum) = &presentation.minimum_purity {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Purity,
                    minimum.clone(),
                    "Minimum purity",
                    "Consumed inputs must meet this purity before the reaction begins.",
                    GOOD_TEXT,
                );
            }
            if let (Some(threshold), Some(overheat)) =
                (reaction.overheat_temp, presentation.overheat.as_ref())
            {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Explosive,
                    format!(">{threshold}"),
                    "Overheat consequence",
                    overheat.clone(),
                    Color::srgb(0.94, 0.38, 0.28),
                );
            }
        });

        if matches!(reaction.process, chem_sim::ReactionProcess::Staged) {
            process.spawn(label(preparation_line(db, reaction), 13.0, TEXT_SECONDARY));
        }
        if let chem_sim::ReactionProcess::Agitated { side_a, side_b } = &reaction.process {
            process.spawn(label("PREPARE SEPARATELY", 12.0, TEXT_DIM));
            let part = part_size(&reaction.reactants);
            process.spawn(wrap_row()).with_children(|sides| {
                sides.spawn(label("A", 13.0, BOOK_ACCENT));
                for &(reagent, amount) in side_a {
                    reagent_token(sides, db, reagent, Some(parts(amount, part)));
                }
                sides.spawn(label("/  B", 13.0, BOOK_ACCENT));
                for &(reagent, amount) in side_b {
                    reagent_token(sides, db, reagent, Some(parts(amount, part)));
                }
            });
        }
    });
}

pub(super) fn processing_value(reaction: &chem_sim::Reaction) -> String {
    match (&reaction.process, reaction.rate) {
        (chem_sim::ReactionProcess::Staged, _) => "Feed, condition, then finish".to_string(),
        (chem_sim::ReactionProcess::Agitated { .. }, Some(rate)) => {
            format!("4–8s  /  {rate}/s")
        }
        (_, Some(rate)) => format!("{rate}/s"),
        (_, None) => "instant".to_string(),
    }
}

pub(super) fn profile_fact(
    parent: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    title: &'static str,
    value: String,
    body: &'static str,
    color: Color,
) {
    parent
        .spawn(icon_badge(title, body, 210.0))
        .with_children(|fact| {
            fact.spawn(icon_image(icons, icon, 22.0, color));
            fact.spawn(Node {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                ..default()
            })
            .with_children(|text| {
                text.spawn(label(title, 13.0, color));
                text.spawn(label(value, 12.0, TEXT));
            });
        });
}

pub(super) fn effects_dashboard(
    parent: &mut ChildSpawnerCommands,
    product: &chem_sim::Reagent,
    icons: &BookIconAssets,
) {
    let coverage = ProfileCoverage::new(product);
    card(parent, "EFFECTS & HANDLING", |effects| {
        effects.spawn(wrap_row()).with_children(|facts| {
            profile_fact(
                facts,
                icons,
                BookIcon::Ph,
                "CHEMICAL PROFILE",
                format!(
                    "pH {:.1}  /  {}",
                    coverage.ph,
                    if coverage.controlled {
                        "controlled"
                    } else {
                        "unrestricted"
                    }
                ),
                "Intrinsic acidity and station control classification.",
                BOOK_ACCENT,
            );
            if coverage.explosive {
                let explosive = product
                    .explosive
                    .expect("coverage tracks explosive profile");
                profile_fact(
                    facts,
                    icons,
                    BookIcon::Explosive,
                    "ENERGETIC HAZARD",
                    format!(
                        "{:.0} K  /  strength {:.1}  /  modifier {:.1}",
                        explosive.activation_temp.0, explosive.strength, explosive.modifier
                    ),
                    "Activation temperature, explosive strength and reagent modifier.",
                    Color::srgb(0.94, 0.38, 0.28),
                );
            }
            profile_fact(
                facts,
                icons,
                if product.effects.iter().any(|effect| {
                    matches!(
                        effect,
                        chem_sim::ReagentEffect::Heal(..)
                            | chem_sim::ReagentEffect::TopicalHeal(..)
                            | chem_sim::ReagentEffect::ConditionalHeal { .. }
                            | chem_sim::ReagentEffect::CriticalHeal(..)
                    )
                }) {
                    BookIcon::Heal
                } else {
                    BookIcon::Status
                },
                "BODILY EFFECTS",
                if coverage.bodily_effects == 0 {
                    if product.intentionally_inert {
                        "intentionally inert".to_string()
                    } else {
                        "no direct bloodstream effect".to_string()
                    }
                } else {
                    effect_list(&product.effects)
                },
                "Effects applied during each bloodstream tick.",
                GOOD_TEXT,
            );
            if coverage.targeted_purges > 0 {
                profile_fact(
                    facts,
                    icons,
                    BookIcon::Purge,
                    "TARGETED PURGE",
                    product
                        .targeted_purges
                        .iter()
                        .map(|(target, amount)| {
                            format!("{} {amount}/tick", target.replace('_', " "))
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                    "Specific bloodstream reagents removed on each tick.",
                    Color::srgb(0.55, 0.82, 0.90),
                );
            }
            if coverage.overdose_effects > 0 {
                profile_fact(
                    facts,
                    icons,
                    BookIcon::Overdose,
                    "OVERDOSE EFFECTS",
                    effect_list(&product.overdose_effects),
                    "Effects applied above the overdose threshold.",
                    Color::srgb(0.93, 0.58, 0.36),
                );
            }
            if coverage.critical_effects > 0 {
                profile_fact(
                    facts,
                    icons,
                    BookIcon::Critical,
                    "CRITICAL OVERDOSE",
                    effect_list(&product.critical_effects),
                    "Additional effects at the critical overdose boundary.",
                    Color::srgb(0.96, 0.34, 0.31),
                );
            }
            if coverage.after_effects > 0 {
                profile_fact(
                    facts,
                    icons,
                    BookIcon::Aftereffect,
                    "AFTEREFFECTS",
                    effect_list(&product.after_effects),
                    "Effects when the chemical clears from the body.",
                    Color::srgb(0.78, 0.68, 0.92),
                );
            }
        });

        effects.spawn(label(
            "APPLICATION ROUTES",
            10.0,
            Color::srgb(0.60, 0.74, 0.92),
        ));
        effects.spawn(wrap_row()).with_children(|routes| {
            if !coverage.has_body_routes {
                fact_chip(
                    routes,
                    icons,
                    BookIcon::Contact,
                    "environment only",
                    "Application route",
                    "No therapeutic body route is available.",
                    TEXT_DIM,
                );
            } else {
                for (icon, value, title, body) in [
                    (
                        BookIcon::Inject,
                        "100% fast",
                        "Inject",
                        "Full dose delivered quickly.",
                    ),
                    (
                        BookIcon::Ingest,
                        "60% slow",
                        "Ingest",
                        "Reduced dose absorbed slowly.",
                    ),
                    (
                        BookIcon::Patch,
                        "100% topical",
                        "Patch",
                        "Full topical dose through a patch.",
                    ),
                    (
                        BookIcon::Spray,
                        "35% topical",
                        "Aimed spray",
                        "Partial topical dose from a directed spray.",
                    ),
                    (
                        BookIcon::Contact,
                        "15% contact",
                        "Splash / puddle",
                        "Small dose transferred by surface contact.",
                    ),
                    (
                        BookIcon::Smoke,
                        "40% direct",
                        "Smoke",
                        "Direct dose received by inhalation.",
                    ),
                ] {
                    fact_chip(routes, icons, icon, value, title, body, BOOK_ACCENT);
                }
            }
        });

        if coverage.world_effects > 0 {
            effects.spawn(label("WORLD BEHAVIOR", 13.0, Color::srgb(0.60, 0.74, 0.92)));
            effects.spawn(wrap_row()).with_children(|world| {
                for effect in &product.world_effects {
                    let (icon, title, color) = world_effect_icon(effect);
                    fact_chip(
                        world,
                        icons,
                        icon,
                        world_effect_text(effect),
                        title,
                        "Environmental behavior when released into the station.",
                        color,
                    );
                }
            });
        }
    });
}

pub(super) fn world_effect_icon(effect: &chem_sim::WorldEffect) -> (BookIcon, &'static str, Color) {
    match effect {
        chem_sim::WorldEffect::Clean { .. } => (BookIcon::Clean, "Clean", GOOD_TEXT),
        chem_sim::WorldEffect::Corrode { .. } => {
            (BookIcon::Corrode, "Corrode", Color::srgb(0.64, 0.82, 0.35))
        }
        chem_sim::WorldEffect::Ignite { .. } => {
            (BookIcon::Ignite, "Ignite", Color::srgb(0.94, 0.42, 0.25))
        }
        chem_sim::WorldEffect::ReleaseSmoke { .. } => (BookIcon::Smoke, "Release smoke", TEXT_DIM),
        chem_sim::WorldEffect::Slippery { .. } => (
            BookIcon::Slippery,
            "Slippery",
            Color::srgb(0.47, 0.76, 0.90),
        ),
        chem_sim::WorldEffect::Flammable { .. } => (
            BookIcon::Flammable,
            "Flammable",
            Color::srgb(0.94, 0.50, 0.24),
        ),
        chem_sim::WorldEffect::Chill { .. } => {
            (BookIcon::Chill, "Chill", Color::srgb(0.50, 0.76, 0.98))
        }
        chem_sim::WorldEffect::Flash { .. } => {
            (BookIcon::Flash, "Flash", Color::srgb(0.95, 0.90, 0.58))
        }
        chem_sim::WorldEffect::ExpandFoam { .. } => (BookIcon::Foam, "Expand foam", TEXT),
        chem_sim::WorldEffect::Extinguish { .. } => (
            BookIcon::Extinguish,
            "Extinguish",
            Color::srgb(0.44, 0.72, 0.96),
        ),
        chem_sim::WorldEffect::Aura {
            status: chem_sim::StatusKind::Irradiated,
            ..
        } => (
            BookIcon::Radiation,
            "Radiates",
            Color::srgb(0.45, 0.90, 0.40),
        ),
        chem_sim::WorldEffect::Aura { .. } => (BookIcon::Smoke, "Fumes", TEXT_DIM),
        chem_sim::WorldEffect::Glow { .. } => {
            (BookIcon::Flash, "Glows", Color::srgb(0.95, 0.90, 0.58))
        }
        chem_sim::WorldEffect::Electrify { .. } => (
            BookIcon::Flash,
            "Electrified",
            Color::srgb(0.40, 0.80, 1.00),
        ),
        chem_sim::WorldEffect::Sticky { .. } => {
            (BookIcon::Slippery, "Sticky", Color::srgb(0.78, 0.60, 0.30))
        }
        chem_sim::WorldEffect::Nourish { .. } => {
            (BookIcon::Heal, "Fertiliser", Color::srgb(0.52, 0.78, 0.36))
        }
    }
}

/// The formula screen for one recipe: a horizontal dependency tree reading
/// left to right into the product, then the product's full write-up.
///
/// Only the product's direct inputs show at first; a made-not-dispensed input
/// opens its own recipe and inputs when clicked. Drawing every step at once
/// repeated a shared precursor (sulphuric acid) at full size on every branch
/// and buried the chain. A locked step never opens: its ingredients stay the
/// same spoiler the hint system withholds everywhere else.
pub(super) fn spawn_recipe_tree(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    root: &chem_sim::Reaction,
    open: &[u64],
    focus: Option<ReactionId>,
    icons: &BookIconAssets,
    focused: Option<&BookOrder>,
) {
    columns
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            row_gap: px(8),
            ..default()
        })
        .with_children(|screen| {
            screen.spawn(row()).with_children(|row| {
                row.spawn(button("‹ Back to list", PanelAction::CloseRecipe));
                if knowledge.is_known(root.id) {
                    row.spawn(focus_card::focus_button(root.id, focus));
                }
            });
            screen
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(6),
                        max_height: vh(67),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    ScrollPane,
                ))
                .with_children(|pane| {
                    if knowledge.is_known(root.id) {
                        section_header(
                            pane,
                            icons,
                            BookIcon::Dependency,
                            "DEPENDENCY MAP",
                            "Inputs flow left into the product on the right. Click a made ingredient to show its recipe.",
                        );
                        pane.spawn((
                            Node {
                                flex_direction: FlexDirection::Row,
                                flex_shrink: 0.0,
                                padding: UiRect::vertical(px(6)),
                                overflow: Overflow::scroll_x(),
                                ..default()
                            },
                            ScrollPosition::default(),
                            ScrollPane,
                        ))
                        .with_children(|tree| {
                            let mut visited = HashSet::new();
                            tree_branch(
                                tree,
                                db,
                                knowledge,
                                progress,
                                open,
                                TreeStep::Root(root),
                                0,
                                0,
                                &mut visited,
                                icons,
                            );
                        });
                    }
                    recipe_detail(pane, db, knowledge, progress, root, icons, focused);
                });
        });
}

/// What a [`tree_branch`] is drawing.
#[derive(Clone, Copy)]
pub(super) enum TreeStep<'a> {
    /// The recipe the screen is about. Drawn through its own reaction rather
    /// than `producer_of` its product, which may name a different method.
    Root(&'a chem_sim::Reaction),
    Input {
        reagent: ReagentId,
        amount: Units,
        /// The consuming recipe's [`part_size`], so reactants read in parts.
        part: Units,
        catalyst: bool,
    },
}

/// One step of the horizontal tree: its inputs in a column on the left when
/// it is open, a connector, then its own card on the right.
///
/// `visited` tracks reactions open on the *current branch* only (inserted on
/// entry, removed before returning) - two branches legitimately sharing an
/// ingredient must both still draw it. Nothing in `chem_sim`'s types rules out
/// an actual cycle, so a repeat simply stays closed rather than recursing.
#[allow(clippy::too_many_arguments)]
pub(super) fn tree_branch(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    open: &[u64],
    step: TreeStep,
    depth: usize,
    path: u64,
    visited: &mut HashSet<ReactionId>,
    icons: &BookIconAssets,
) {
    let producer = match step {
        TreeStep::Root(reaction) => Some(reaction),
        TreeStep::Input { reagent, .. } => db.reactions.producer_of(reagent),
    };
    let expanded = producer.filter(|_| depth == 0 || open.contains(&path));
    let feeds = expanded.filter(|reaction| {
        knowledge.is_known(reaction.id) && depth < MAX_TREE_DEPTH && !visited.contains(&reaction.id)
    });

    parent
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            flex_shrink: 0.0,
            margin: UiRect::vertical(px(3)),
            ..default()
        })
        .with_children(|branch| {
            if let Some(reaction) = feeds {
                visited.insert(reaction.id);
                branch
                    .spawn(Node {
                        flex_direction: FlexDirection::Column,
                        ..default()
                    })
                    .with_children(|inputs| {
                        let reactants = reaction
                            .reactants
                            .iter()
                            .map(|&(id, amount)| (id, amount, false));
                        let catalysts = reaction
                            .catalysts
                            .iter()
                            .map(|&(id, amount)| (id, amount, true));
                        let all: Vec<_> = reactants.chain(catalysts).collect();
                        let part = part_size(&reaction.reactants);
                        for (index, &(reagent, amount, catalyst)) in all.iter().enumerate() {
                            // Where this input sits, not which reagent it is:
                            // see `BookView::tree_open`.
                            let child = {
                                use std::hash::{Hash, Hasher};
                                let mut hasher = std::hash::DefaultHasher::new();
                                (path, index).hash(&mut hasher);
                                hasher.finish()
                            };
                            // Right-aligned so a short branch (a raw leaf beside
                            // an opened sibling) still meets the same bracket,
                            // and its card sits in its own depth's column.
                            inputs
                                .spawn(Node {
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::FlexEnd,
                                    ..default()
                                })
                                .with_children(|input| {
                                    tree_branch(
                                        input,
                                        db,
                                        knowledge,
                                        progress,
                                        open,
                                        TreeStep::Input {
                                            reagent,
                                            amount,
                                            part,
                                            catalyst,
                                        },
                                        depth + 1,
                                        child,
                                        visited,
                                        icons,
                                    );
                                    input.spawn(tree_bracket(index == 0, index + 1 == all.len()));
                                });
                        }
                    });
                branch.spawn(tree_connector());
                visited.remove(&reaction.id);
            }
            tree_card(
                branch,
                db,
                knowledge,
                progress,
                step,
                producer,
                expanded.is_some(),
                depth,
                path,
                icons,
            );
        });
}

/// One input's slice of the bracket gathering a step's inputs: a stub out of
/// the input, and the vertical run only between the first input and the last,
/// so the bracket stops at the outermost stubs instead of overshooting them.
pub(super) fn tree_bracket(first: bool, last: bool) -> impl Bundle {
    let half = |open: bool| {
        (
            Node {
                flex_grow: 1.0,
                border: UiRect::right(px(if open { 0 } else { 2 })),
                ..default()
            },
            BorderColor::all(TEXT_DIM),
        )
    };
    (
        Node {
            width: px(14),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            ..default()
        },
        children![
            half(first),
            (
                Node {
                    height: px(2),
                    ..default()
                },
                BackgroundColor(TEXT_DIM),
            ),
            half(last),
        ],
    )
}

/// The short horizontal line joining a card to the bracket beside it.
pub(super) fn tree_connector() -> impl Bundle {
    (
        Node {
            width: px(14),
            height: px(2),
            flex_shrink: 0.0,
            ..default()
        },
        BackgroundColor(TEXT_DIM),
    )
}

/// One card in the tree. A made ingredient is a button that opens or closes
/// its recipe; a raw one is a plain leaf.
#[allow(clippy::too_many_arguments)]
pub(super) fn tree_card(
    branch: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    step: TreeStep,
    producer: Option<&chem_sim::Reaction>,
    expanded: bool,
    depth: usize,
    path: u64,
    icons: &BookIconAssets,
) {
    let (reagent, amount, catalyst) = match step {
        TreeStep::Root(reaction) => (reaction.products.first().map(|(id, _)| *id), None, false),
        // Catalysts keep real u, as in the formula: they are not a proportion.
        TreeStep::Input {
            reagent,
            amount,
            part,
            catalyst,
        } => (
            Some(reagent),
            Some(if catalyst { amount.to_string() } else { parts(amount, part) }),
            catalyst,
        ),
    };
    let definition = reagent.map(|id| db.reagents.get(id));
    let mut node = section();
    // A fixed width rather than a min/max range: wrapped text is measured
    // against a definite width, and a range let the card size itself to the
    // unwrapped line and then come up short once the text wrapped.
    node.width = px(if expanded { 250 } else { 180 });
    node.flex_shrink = 0.0;
    node.border = UiRect::all(px(1));
    let mut card = branch.spawn((
        node,
        BackgroundColor(SECTION_BG),
        BorderColor::all(if depth == 0 { BOOK_ACCENT } else { TEXT_DIM }),
    ));
    if producer.is_some() && depth > 0 {
        let (background, _) = button_colors(ButtonTone::Choice, Interaction::None, false);
        card.insert((
            Button,
            BackgroundColor(background),
            PanelAction::ToggleTreeNode(path),
        ));
    }
    card.with_children(|card| {
        card.spawn(row()).with_children(|heading| {
            if let Some(definition) = definition {
                let [r, g, b] = definition.color;
                heading.spawn(swatch_chip(Color::srgb(r, g, b)));
            }
            let name = match (definition, producer) {
                (Some(definition), _) => definition.name.clone(),
                (None, Some(reaction)) => product_name(db, reaction.id),
                (None, None) => String::new(),
            };
            heading.spawn(label(
                match amount {
                    Some(amount) => format!(" {amount} {name}"),
                    None => format!(" {name}"),
                },
                if depth == 0 { 18.0 } else { 14.0 },
                TEXT,
            ));
        });
        if catalyst {
            card.spawn(label(
                "catalyst, not consumed",
                12.0,
                Color::srgb(0.82, 0.70, 0.38),
            ));
        }
        let Some(reaction) = producer else {
            card.spawn(label("raw reagent", 12.0, TEXT_DIM));
            return;
        };
        let state = progress.state(knowledge, reaction);
        card.spawn(label(state.label(), 12.0, state.color()));
        if !expanded {
            card.spawn(label("+ show recipe", 12.0, BOOK_ACCENT));
            return;
        }
        if knowledge.is_known(reaction.id) {
            card.spawn(label(recipe_line(db, reaction), 12.0, TEXT));
            card.spawn(wrap_row()).with_children(|facts| {
                fact_chip(
                    facts,
                    icons,
                    reaction_process_icon(reaction),
                    reaction_process_label(reaction),
                    "Process",
                    preparation_line(db, reaction),
                    reaction_process_color(reaction),
                );
            });
        } else {
            card.spawn(label(state.explanation(), 12.0, TEXT_DIM));
        }
        if depth > 0 {
            card.spawn(label("- hide recipe", 12.0, BOOK_ACCENT));
        }
    });
}

/// The product's full write-up under the tree: properties, formula, process,
/// overdose and effects while known; state, hints and the study button while
/// not.
pub(super) fn recipe_detail(
    pane: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
    focused: Option<&BookOrder>,
) {
    let known = knowledge.is_known(reaction.id);
    let state = progress.state(knowledge, reaction);
    let title = product_name(db, reaction.id);
    let product = reaction
        .products
        .first()
        .map(|(id, _)| db.reagents.get(*id));

    let mut node = section();
    node.border = UiRect::left(px(2.0));

    pane.spawn((
        node,
        BackgroundColor(SECTION_BG),
        BorderColor::from(TEXT_DIM),
    ))
    .with_children(|entry| {
        entry.spawn(row()).with_children(|heading| {
            status_seal(heading, icons, state);
            if let Some(product) = product {
                let [r, g, b] = product.color;
                heading.spawn(swatch_chip(Color::srgb(r, g, b)));
            }
            heading.spawn(label(title.clone(), 22.0, TEXT));
        });

        if let Some(product) = product {
            let properties = product.material.description();
            if !properties.is_empty() { entry.spawn(label(properties, 13.0, TEXT_DIM)); }
            for behavior in db.reactions.iter().filter(|r| r.residue && !r.material_only && r.reactants.iter().any(|(id,_)| *id == product.id)) {
                entry.spawn(label(format!("Reaction hazard: {}", behavior.hints.first().map_or("Leaves residue.", String::as_str)), 12.0, HPLC_IMPURITY));
            }
        }
        if let Some(treats) = product.and_then(|p| p.treats.as_ref()) {
            entry.spawn(label(treats.clone(), 15.0, TEXT_DIM));
        }

        if known {
            formula_strip(entry, db, reaction, icons, batch_line(db, reaction, focused));
            process_dashboard(entry, db, reaction, icons);
            if let Some((product,_)) = reaction.products.first() {
                if crate::knowledge::mastery::candidate(db,*product) {
                    let key=&db.reagents.get(*product).key;
                    entry.spawn(label(if knowledge.mastery.is_mastered(key) {"Mastered".to_string()}else{format!("Ingredient mastery: {}/3 successful downstream batches",knowledge.mastery.progress(key))},13.0,GOOD_TEXT));
                }
            }
            if let Some(overdose) = product.and_then(|p| p.overdose) {
                entry.spawn(wrap_row()).with_children(|warning| {
                    fact_chip(
                        warning,
                        icons,
                        BookIcon::Overdose,
                        format!(">{overdose} / dose"),
                        "Overdose threshold",
                        "A single administered dose above this quantity activates overdose effects.",
                        Color::srgb(0.90, 0.62, 0.45),
                    );
                });
            }
            if let Some(product) = product {
                effects_dashboard(entry, product, icons);
            }
            return;
        }

        entry.spawn(label(
            state.explanation(),
            14.0,
            TEXT_DIM,
        ));
        entry.spawn(label(
            recipe_complexity_line(reaction),
            14.0,
            reaction_process_color(reaction),
        ));
        for hint in knowledge.visible_hints(db, reaction.id) {
            entry.spawn(label(
                format!("· {hint}"),
                13.0,
                Color::srgb(0.70, 0.78, 0.62),
            ));
        }
        // Only offer the purchase when it can actually go through; a button
        // that silently does nothing is worse than none.
        if knowledge.hint_available(db, reaction.id) {
            let affordable = knowledge.research_points >= HINT_COST;
            entry.spawn(row()).with_children(|row| {
                if affordable {
                    row.spawn(button(
                        format!("Reveal hint · {HINT_COST} research"),
                        PanelAction::BuyHint(reaction.id),
                    ));
                } else {
                    row.spawn(label(
                        format!("{HINT_COST} research required to reveal a hint."),
                        12.0,
                        TEXT_DIM,
                    ));
                }
            });
        }
    });
}

/// The recipes filed under a heading, or every recipe when none is chosen.
///
/// Recorded ones come first, then alphabetically: what you can actually make
/// belongs at the top of the page, and within that the list has to be somewhere
/// findable rather than in data-file order.
pub(super) fn recipes_in<'a>(
    db: &'a ChemDb,
    knowledge: &Knowledge,
    section: BookSection,
) -> Vec<&'a chem_sim::Reaction> {
    let mut recipes: Vec<&chem_sim::Reaction> = db
        .reactions
        .iter()
        .filter(|reaction| !reaction.residue)
        .filter(|reaction| section.holds(db, reaction))
        .collect();
    recipes.sort_by_key(|reaction| {
        (
            !knowledge.is_known(reaction.id),
            crate::knowledge::product_name(db, reaction.id),
        )
    });
    recipes
}

/// How much of a heading the chemist has written up, for the sidebar.
pub(super) fn category_counts(
    db: &ChemDb,
    knowledge: &Knowledge,
    section: BookSection,
) -> (usize, usize) {
    let recipes = recipes_in(db, knowledge, section);
    let known = recipes
        .iter()
        .filter(|reaction| knowledge.is_known(reaction.id))
        .count();
    (known, recipes.len())
}

pub(super) use crate::recipe_focus::part_size;

/// A recipe input as a proportion, not an amount: "1 part", "3 parts". Real
/// amounts stay in u, on the ChemMaster and on catalysts.
pub(super) fn parts(amount: Units, part: Units) -> String {
    match amount.raw() / part.raw() {
        1 => "1 part".into(),
        n => format!("{n} parts"),
    }
}

/// How much of `product` a recipe makes next to everything that goes in.
pub(super) fn yield_text(reaction: &chem_sim::Reaction, product: Units) -> String {
    let input: i64 = reaction.reactants.iter().map(|(_, u)| u.raw() as i64).sum();
    let shared = crate::recipe_focus::common_amount(product.raw() as i64, input).max(1);
    match (product.raw() as i64 / shared, input / shared) {
        (1, 1) => "as much as goes in".into(),
        (1, 2) => "half of what goes in".into(),
        (1, 3) => "a third of what goes in".into(),
        (2, 3) => "two thirds of what goes in".into(),
        (1, 4) => "a quarter of what goes in".into(),
        (3, 4) => "three quarters of what goes in".into(),
        (n, d) => format!("{n}/{d} of what goes in"),
    }
}

/// `side` in parts of `part`, joined: "1 part Silicon + 1 part Carbon".
fn in_parts(db: &ChemDb, side: &[(ReagentId, Units)], part: Units) -> String {
    side.iter()
        .map(|(id, amount)| format!("{} {}", parts(*amount, part), db.reagents.get(*id).name))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// What to pour for one package of the product: the focused order's amount
/// when it would take this product, otherwise a bottle. Whole units, rounded
/// up together so the proportions hold. True when it is for the order.
pub(super) fn batch_line(
    db: &ChemDb,
    reaction: &chem_sim::Reaction,
    order: Option<&BookOrder>,
) -> Option<(String, bool)> {
    let &(product, _) = reaction.products.first()?;
    let order = order.filter(|order| order.wanted.accepts(db, product));
    let target = order.map_or(ContainerKind::Bottle.capacity(), |order| order.amount);
    let batch = crate::recipe_focus::Batch::for_product(reaction, product, target)?;
    let pour = |side: &[(ReagentId, Units)]| -> Option<String> {
        Some(side.iter()
            .map(|(id, amount)| {
                let amount = batch.input(*amount)?;
                Some(format!("{amount} {}", db.reagents.get(*id).name))
            })
            .collect::<Option<Vec<_>>>()?
            .join(" · "))
    };
    let inputs = match &reaction.process {
        chem_sim::ReactionProcess::Agitated { side_a, side_b } => {
            format!("{}  |  {}", pour(side_a)?, pour(side_b)?)
        }
        _ => pour(&reaction.reactants)?,
    };
    let makes = batch.output;
    let heading = match order {
        Some(_) => format!("For this order ({target})"),
        None => format!("For a bottle ({target})"),
    };
    Some((format!("{heading}: {inputs}  →  {makes}"), order.is_some()))
}

/// Workstation and provenance instructions for a known recipe, with its
/// inputs in parts.
pub(super) fn preparation_line(db: &ChemDb, reaction: &chem_sim::Reaction) -> String {
    let part = part_size(&reaction.reactants);
    let ingredients = |side: &[(ReagentId, Units)]| in_parts(db, side, part);
    match &reaction.process {
        chem_sim::ReactionProcess::Staged => db.reactions.stages(reaction.id).map(|stage| {
            let meta = stage.stage.as_ref().unwrap();
            let mut line = format!("{}. {}: {}", meta.ordinal + 1, meta.title, in_parts(db, &stage.reactants, part_size(&stage.reactants)));
            if let Some(t) = stage.min_temp { line.push_str(&format!("; at least {t}")); }
            if let Some(t) = stage.max_temp { line.push_str(&format!("; no more than {t}")); }
            if let Some(ph) = stage.min_ph { line.push_str(&format!("; pH {ph:.1}–{:.1}", stage.max_ph.unwrap_or(14.0))); }
            if let Some(q) = stage.min_purity { line.push_str(&format!("; input purity ≥{:.0}%", q * 100.0)); }
            if let Some(g) = &meta.feed_guard { line.push_str(&format!("; feed {} slowly (free feed ≤{:.0}% of liquid)", db.reagents.get(g.reagent).name, g.maximum_fraction*100.0)); }
            if let Some(rate)=stage.rate { let yield_u:f32=stage.products.iter().map(|(_,u)|u.as_f32()).sum(); line.push_str(&format!("; {:.2}u/s",rate.as_f32()*yield_u)); }
            if meta.warm_tradeoff { line.push_str("; warmer matures faster and loses more yield"); }
            line
        }).chain(db.reactions.faults(reaction.id).map(|fault| format!("{}: {}",fault.min_temp.map_or("Process failure".to_string(),|t|format!("Above {t}")),if matches!(fault.overheat,chem_sim::Overheat::Detonate{..}){"batch detonates"}else{"material becomes inactive"}))).collect::<Vec<_>>().join("\n"),
        chem_sim::ReactionProcess::Ambient => {
            if needs_reaction_chamber(reaction) {
                "Workstation: Reaction Chamber; ordinary container mixing is allowed once the temperature is valid."
                    .to_string()
            } else if !reaction.catalysts.is_empty() {
                "Workstation: any beaker, or the Synthesis bench's catalyst bed; combines on contact over the catalyst."
                    .to_string()
            } else {
                "Workstation: ordinary container or ChemMaster 5000; combines on contact."
                    .to_string()
            }
        }
        chem_sim::ReactionProcess::Agitated { side_a, side_b } => format!(
            "Workstation: Synthesis bench, or by hand. Prepare separately: [{}]  /  [{}], then pour one into the other.",
            ingredients(side_a),
            ingredients(side_b)
        ),
    }
}

/// Temperature envelope and player-facing duration for a known recipe.
#[cfg(test)]
pub(super) fn condition_line(reaction: &chem_sim::Reaction) -> String {
    let temperature = match (reaction.min_temp, reaction.max_temp) {
        (Some(min), Some(max)) => format!("Temperature: {min} to {max}"),
        (Some(min), None) => format!("Temperature: at least {min}"),
        (None, Some(max)) => format!("Temperature: no more than {max}"),
        (None, None) => "Temperature: ambient is fine".to_string(),
    };
    let processing = match (&reaction.process, reaction.rate) {
        (chem_sim::ReactionProcess::Agitated { .. }, Some(rate)) => {
            format!("Agitation: typically 4–8s for an order batch ({rate}/s)")
        }
        (_, Some(rate)) => format!("Processing: timed at {rate}/s"),
        (_, None) => "Processing: instant".to_string(),
    };
    let overheat = reaction
        .overheat_temp
        .map(|threshold| match reaction.overheat {
            chem_sim::Overheat::ReducedYield { .. } => {
                format!("; yield degrades above {threshold}")
            }
            chem_sim::Overheat::Detonate { power } => {
                format!("; detonates above {threshold} (power {power:.1})")
            }
            chem_sim::Overheat::Ruin => format!("; batch is ruined above {threshold}"),
        })
        .unwrap_or_default();
    let quality = match (reaction.min_ph, reaction.optimal_ph, reaction.max_ph) {
        (Some(min), Some(optimum), Some(max)) => {
            format!("  pH: {min:.1}–{max:.1}, optimum {optimum:.1}.")
        }
        (Some(min), _, Some(max)) => format!("  pH: {min:.1}–{max:.1}."),
        _ => String::new(),
    };
    let purity = reaction
        .min_purity
        .map(|minimum| format!("  Minimum purity: {:.0}%.", minimum * 100.0))
        .unwrap_or_default();
    format!("{temperature}{overheat}.  {processing}.{quality}{purity}")
}

pub(super) fn effect_list(effects: &[chem_sim::ReagentEffect]) -> String {
    effects
        .iter()
        .map(|effect| match effect {
            chem_sim::ReagentEffect::Heal(kind, amount) => {
                format!("heal {} {amount}/tick", kind.label().to_lowercase())
            }
            chem_sim::ReagentEffect::Harm(kind, amount) => {
                format!("deal {} {amount}/tick", kind.label().to_lowercase())
            }
            chem_sim::ReagentEffect::VolumeScaledHarm(kind, amount) => format!(
                "deal {} {amount}/tick per unit in blood",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Contact(kind, amount) => format!(
                "{} contact damage {amount}/10u",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::TopicalHeal(kind, amount) => format!(
                "heal {} {amount}/10u topically",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::ConditionalHeal {
                required,
                kind,
                amount,
            } => format!(
                "heal {} {amount}/tick while {}",
                kind.label().to_lowercase(),
                required.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::ConditionalHarm {
                existing,
                kind,
                amount,
            } => format!(
                "deal {} {amount}/tick while {} damage is already present",
                kind.label().to_lowercase(),
                existing.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::CriticalHeal(kind, amount) => format!(
                "heal {} {amount}/tick while critically injured",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Status {
                kind,
                seconds,
                intensity,
            } => format!("{} ({seconds:.0}s, x{intensity:.1})", kind.label()),
            chem_sim::ReagentEffect::DelayedStatus {
                after_ticks,
                kind,
                seconds,
                intensity,
            } => format!(
                "after {:.0}s: {} ({seconds:.0}s, x{intensity:.1})",
                *after_ticks as f32 * chem_sim::TICK_SECONDS,
                kind.label()
            ),
            chem_sim::ReagentEffect::AccumulatedHarm(kind, amount) => format!(
                "on final clearance: deal {} {amount} per exposure tick",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::DelayedHarm {
                after_ticks,
                kind,
                amount,
            } => format!(
                "after {:.0}s: deal {} {amount}/tick",
                *after_ticks as f32 * chem_sim::TICK_SECONDS,
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Counter {
                kind,
                seconds,
                intensity,
            } => format!(
                "clear {} ({seconds:.0}s, x{intensity:.1})",
                kind.label().to_lowercase()
            ),
            chem_sim::ReagentEffect::Purge(amount) => {
                format!("purge {amount}u harmful reagents/tick")
            }
            chem_sim::ReagentEffect::MedicinePurge(amount) => {
                format!("purge {amount}u medicines/tick")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn world_effect_text(effect: &chem_sim::WorldEffect) -> String {
    match effect {
        chem_sim::WorldEffect::Clean { strength } => {
            format!("cleans residue/puddles x{strength:.1}")
        }
        chem_sim::WorldEffect::Corrode { strength } => {
            format!("corrodes reactive structures x{strength:.1}")
        }
        chem_sim::WorldEffect::Ignite { intensity, seconds } => {
            format!("ignites x{intensity:.1} for {seconds:.0}s")
        }
        chem_sim::WorldEffect::ReleaseSmoke { radius, seconds } => {
            format!("vents smoke {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Slippery { seconds, strength } if *strength < 1.0 => {
            format!("slippery underfoot at a run, for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Aura { status, radius, .. } => format!(
            "anyone within {radius:.1}m feels it: {}",
            status.label().to_lowercase()
        ),
        chem_sim::WorldEffect::Glow { radius, .. } => format!("glows, lighting {radius:.1}m"),
        chem_sim::WorldEffect::Electrify { .. } => {
            "shocks anyone standing in it; touching water carries the current".to_string()
        }
        chem_sim::WorldEffect::Sticky { .. } => {
            "drags at the feet of anyone wading through".to_string()
        }
        chem_sim::WorldEffect::Nourish { .. } => "feeds whatever is growing in it".to_string(),
        chem_sim::WorldEffect::Slippery { seconds, .. } => {
            format!("slippery enough to floor anyone who walks through it, for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Flammable { intensity, seconds } => {
            format!("flammable fuel x{intensity:.1} for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Chill { kelvin_per_unit } => {
            format!("chills surface {kelvin_per_unit:.1}K/u")
        }
        chem_sim::WorldEffect::Flash { radius, seconds } => {
            format!("blinding flash {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::ExpandFoam {
            radius,
            seconds,
            solid,
        } => {
            let kind = if *solid {
                "solid foam barrier"
            } else {
                "chemical foam"
            };
            format!("expands as {kind} {radius:.1}m for {seconds:.0}s")
        }
        chem_sim::WorldEffect::Extinguish { radius, seconds } => {
            format!("extinguishes a {radius:.1}m area by {seconds:.0}s")
        }
    }
}

pub(super) fn recipe_line(db: &ChemDb, reaction: &chem_sim::Reaction) -> String {
    let products = reaction
        .products
        .iter()
        .map(|(id, amount)| {
            format!("{} ({})", db.reagents.get(*id).name, yield_text(reaction, *amount))
        })
        .collect::<Vec<_>>()
        .join(" + ");
    let mut line = format!(
        "{}  →  {products}",
        in_parts(db, &reaction.reactants, part_size(&reaction.reactants))
    );
    if !reaction.catalysts.is_empty() {
        // Catalysts read as ingredients unless they are called out, and a
        // player who consumes their only plasma has learned the wrong lesson.
        // A catalyst is a real amount that must be present, not a proportion.
        let catalysts = reaction
            .catalysts
            .iter()
            .map(|(id, amount)| format!("{amount} {}", db.reagents.get(*id).name))
            .collect::<Vec<_>>()
            .join(" + ");
        line.push_str(&format!("     (catalyst: {catalysts}, not consumed)"));
    }
    line
}

// ---------------------------------------------------------------------------
// Order queue
// ---------------------------------------------------------------------------
