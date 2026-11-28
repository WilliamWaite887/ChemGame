//! The compact working reference beside a machine, with optional order focus.
use super::*;

#[derive(Component)]
pub(super) struct RecipeList;
#[derive(Component)]
pub(super) struct RecipeDetail;
#[derive(Component)]
pub(super) struct OrderList;
#[derive(Component)]
pub(super) struct FullBookAttention;
#[derive(Component)]
struct IngredientRow;

/// Check all headings, so a category filter cannot masquerade as missing knowledge.
/// A known substitute is enough; an order need not use its reference medicine.
/// Direct dispenser stock is absent from the rail, so it cannot replace the
/// full-book cue when all matching recipes are still unknown.
fn needs_full_book(db: &ChemDb, knowledge: &Knowledge, order: Option<&BookOrder>) -> bool {
    let Some(order) = order else { return false };
    let mut unknown_match = false;
    for reaction in db.reactions.iter().filter(|reaction| !reaction.residue) {
        if order.tier_of(db, reaction).is_some() {
            if knowledge.is_known(reaction.id) {
                return false;
            }
            unknown_match = true;
        }
    }
    unknown_match
}

fn line_button(action: PanelAction, name: impl Into<String>) -> impl Bundle {
    (
        Button,
        action,
        ButtonTone::Utility,
        Node {
            width: percent(100),
            min_height: px(28),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            column_gap: px(8),
            padding: UiRect::axes(px(8), px(5)),
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(BUTTON_UTILITY),
        accessibility_label(name, Role::Button),
    )
}

pub(super) fn rail(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    view: &BookView,
    icons: &BookIconAssets,
    book_key: &str,
    orders: &[BookOrder],
    focus: Option<&crate::recipe_focus::Evaluation>,
) {
    let subject = rail_subject(view);
    let focused = view
        .focused_order
        .and_then(|id| orders.iter().find(|order| order.entity == id));
    // An unrecorded prerequisite is studied in the full book, like an order
    // no recorded recipe can fill.
    let attention = needs_full_book(db, knowledge, focused)
        || focus.is_some_and(|evaluation| evaluation.unknown.is_some());
    let tier =
        |reaction: &chem_sim::Reaction| focused.and_then(|order| order.tier_of(db, reaction));
    let mut listed = rail_recipes(db, knowledge, view.rail_category);
    listed.sort_by_key(|reaction| std::cmp::Reverse(tier(reaction)));

    parent.spawn((
        MachineReferenceRail,
        Node {
            width: percent(38),
            max_width: px(430),
            min_width: px(0),
            height: vh(78),
            min_height: px(0),
            align_self: AlignSelf::Center,
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
            padding: UiRect::all(px(14)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
            overflow: Overflow::clip(),
            ..default()
        },
        BackgroundColor(Color::srgb(0.055, 0.070, 0.085)),
        BorderColor::all(Color::srgb(0.25, 0.33, 0.39)),
    )).with_children(|rail| {
        rail.spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(6),
            row_gap: px(4),
            flex_shrink: 0.0,
            ..default()
        }).with_children(|header| {
            header.spawn(label("BENCH REFERENCE", 13.0, TEXT_SECONDARY));
            let mut book = header.spawn(styled_button(
                format!("Full book  ·  {book_key}"),
                PanelAction::OpenBook,
                ButtonTone::Utility,
            ));
            book.insert(TooltipSource::new("Full book", if attention && focus.is_some_and(|evaluation| evaluation.unknown.is_some()) {
                "The focused recipe needs a recipe you have not recorded. Open the full book to study it."
            } else if attention {
                "No recorded recipe can fill this order. Open the full book to study a matching method."
            } else {
                "Open the chemistry field manual."
            }));
            if attention {
                book.insert(FullBookAttention).with_children(|button| {
                    button.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0), right: px(0), top: px(0), bottom: px(0),
                            border: UiRect::all(px(2)),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        },
                        BorderColor::all(ORDER_ACCENT),
                        Pickable::IGNORE,
                    ));
                });
            }
        });

        // The picker stays in one place. Its menu overlays the working area;
        // opening it never pushes the formula or orders down the screen.
        rail.spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            ..default()
        }).with_children(|picker| {
            let name = view.rail_category.map_or("All recipes", Category::label);
            picker.spawn(line_button(PanelAction::ToggleRailCategories, "Recipe category"))
                .with_children(|button| {
                    button.spawn(icon_image(icons, BookIcon::category(view.rail_category), 16.0, category_color(view.rail_category)));
                    button.spawn((label(format!("{name}  ({})", listed.len()), 13.0, TEXT), Node { flex_grow: 1.0, ..default() }));
                    button.spawn(label(if view.rail_categories_open { "^" } else { "v" }, 14.0, TEXT_DIM));
                });
            // Built closed as well as open, hidden, so the panel's scroll panes
            // keep their count and order for `restore_panel_scroll`.
            {
                picker.spawn((
                    Node {
                        display: if view.rail_categories_open { Display::Flex } else { Display::None },
                        position_type: PositionType::Absolute,
                        top: px(34),
                        width: percent(100),
                        max_height: vh(38),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        padding: UiRect::all(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.08, 0.10, 0.13)),
                    BorderColor::all(BUTTON_UTILITY_BORDER),
                    GlobalZIndex(70),
                    ScrollPosition::default(),
                    ScrollPane,
                )).with_children(|menu| {
                    // Only the pane is kept while closed: hidden buttons would
                    // still be reachable by controller navigation.
                    if !view.rail_categories_open {
                        return;
                    }
                    for tab in std::iter::once(None).chain(Category::ALL.map(Some)) {
                        let name = tab.map_or("All recipes", Category::label);
                        let count = rail_recipes(db, knowledge, tab).len();
                        let mut choice = menu.spawn(line_button(PanelAction::ShowRailCategory(tab), name));
                        if tab == view.rail_category { choice.insert(Selected); }
                        choice.with_children(|row| {
                            row.spawn(icon_image(icons, BookIcon::category(tab), 15.0, category_color_muted(tab)));
                            row.spawn((label(name, 12.0, if count == 0 { TEXT_DIM } else { TEXT }), Node { flex_grow: 1.0, ..default() }));
                            row.spawn(label(count.to_string(), 12.0, TEXT_DIM));
                        });
                    }
                });
            }
        });

        // Below the picker, which must not move between machines.
        if let Some(evaluation) = focus {
            super::focus_card::card(rail, db, knowledge, evaluation);
        }

        // The list keeps a share of the rail whether or not a recipe is open
        // beside it, rather than collapsing to two rows on every click.
        rail.spawn((
            RecipeList,
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(56),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPosition::default(), ScrollPane,
        )).with_children(|list| {
            if listed.is_empty() { list.spawn(label("No recorded recipes", 13.0, TEXT_DIM)); }
            for reaction in listed {
                let name = product_name(db, reaction.id);
                let mut choice = list.spawn(line_button(PanelAction::ShowRailRecipe(reaction.id), format!("Show {name}")));
                if subject == Some(reaction.id) { choice.insert(Selected); }
                choice.with_children(|row| {
                    if let Some((product, _)) = reaction.products.first() {
                        let [r, g, b] = db.reagents.get(*product).color;
                        row.spawn(swatch_chip(Color::srgb(r, g, b)));
                    }
                    row.spawn(label(name, 14.0, TEXT));
                    if let Some(reward) = tier(reaction) { order_match_outline(row, reward); }
                });
            }
        });

        // Built hidden when nothing is open, so the panel's scroll panes keep
        // their count and order for `restore_panel_scroll`.
        let reaction = subject.map(|id| db.reactions.get(id));
        rail.spawn((
            RecipeDetail,
            Node {
                display: if reaction.is_some() { Display::Flex } else { Display::None },
                width: percent(100),
                flex_grow: 2.0,
                flex_basis: px(0),
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
                padding: UiRect::top(px(10)),
                border: UiRect::top(px(1)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BorderColor::all(Color::srgb(0.22, 0.29, 0.34)),
            ScrollPosition::default(), ScrollPane,
        )).with_children(|detail| {
            let Some(reaction) = reaction else { return };
            detail.spawn(Node { width: percent(100), align_items: AlignItems::Center, column_gap: px(6), flex_shrink: 0.0, ..default() }).with_children(|title| {
                title.spawn((label(product_name(db, reaction.id), 19.0, TEXT), Node { flex_grow: 1.0, min_width: px(0), ..default() }));
                if knowledge.is_known(reaction.id) { title.spawn(super::focus_card::focus_button(reaction.id, view.recipe_focus.root)); }
                title.spawn(icon_control(PanelAction::CloseRailRecipe, "Clear recipe", "Remove this recipe from the bench.", 26.0, 26.0))
                    .with_children(|button| { button.spawn(label("×", 16.0, TEXT_DIM)); });
            });
            // A manual pin may be unknown; never disclose its formula here.
            if !knowledge.is_known(reaction.id) {
                detail.spawn(label("Not recorded", 13.0, TEXT_DIM));
                return;
            }
            // Where it is made comes first: the one fact that decides what
            // to do with the ingredients below.
            let station = super::reaction_process_color(reaction);
            let presentation = RecipePresentation::new(reaction, None);
            detail.spawn((
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    padding: UiRect::axes(px(8), px(5)),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                },
                BackgroundColor(INSET_BG.mix(&station, 0.16)),
                BorderColor::all(station),
            )).with_children(|chip| {
                chip.spawn(label(super::reaction_process_label(reaction).to_uppercase(), 14.0, station));
                chip.spawn(label(presentation.processing.clone(), 12.0, TEXT_SECONDARY));
            });
            match &reaction.process {
                chem_sim::ReactionProcess::Agitated { side_a, side_b } => {
                    ingredients(detail, db, "BEAKER A", side_a, station);
                    ingredients(detail, db, "BEAKER B", side_b, station);
                }
                chem_sim::ReactionProcess::Staged | chem_sim::ReactionProcess::Ambient => ingredients(detail, db, "INPUTS", &reaction.reactants, station),
            }
            if matches!(reaction.process, chem_sim::ReactionProcess::Staged) { detail.spawn(label(super::preparation_line(db, reaction), 12.0, TEXT_SECONDARY)); }
            if !reaction.catalysts.is_empty() { ingredients(detail, db, "CATALYST", &reaction.catalysts, Color::srgb(0.82, 0.70, 0.38)); }
            ingredients(detail, db, "OUTPUT", &reaction.products, GOOD_TEXT);
            let mut conditions = vec![presentation.temperature];
            conditions.extend(presentation.ph);
            conditions.extend(presentation.minimum_purity);
            detail.spawn(label(conditions.join("  ·  "), 13.0, TEXT_SECONDARY));
            if let Some(overheat) = presentation.overheat { detail.spawn(label(overheat, 12.0, HPLC_IMPURITY)); }
        });

        // Built hidden with no orders, for the same reason as the detail.
        rail.spawn((Node {
            display: if orders.is_empty() { Display::None } else { Display::Flex },
            width: percent(100),
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            padding: UiRect::top(px(10)),
            border: UiRect::top(px(1)),
            flex_shrink: 0.0,
            ..default()
        }, BorderColor::all(Color::srgb(0.22, 0.29, 0.34))))
        .with_children(|section| {
            section.spawn(label(format!("ORDERS  ·  {}", orders.len()), 12.0, TEXT_SECONDARY));
            section.spawn((
                OrderList,
                Node {
                    width: percent(100),
                    max_height: vh(12),
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(), ScrollPane,
            )).with_children(|list| {
                for order in orders {
                    let mut choice = list.spawn(line_button(PanelAction::FocusOrder(order.entity), &order.label));
                    choice.insert(Node {
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::FlexStart,
                        row_gap: px(3),
                        width: percent(100),
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(8), px(6)),
                        border_radius: BorderRadius::all(px(4)),
                        ..default()
                    });
                    if focused.is_some_and(|focused| focused.entity == order.entity) { choice.insert(Selected); }
                    choice.with_children(|row| {
                        if let Some((name, requirements)) = order.label.split_once(": ") {
                            row.spawn(label(name, 12.0, TEXT_SECONDARY));
                            row.spawn(label(requirements, 13.0, TEXT));
                        } else { row.spawn(label(&order.label, 13.0, TEXT)); }
                    });
                }
            });
        });
    });
}

/// One vessel's worth of a recipe: a boxed group with its heading in the
/// station's colour, so two sides read as two beakers rather than one list.
fn ingredients(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    heading: &str,
    ingredients: &[(ReagentId, Units)],
    accent: Color,
) {
    parent
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(2),
                flex_shrink: 0.0,
                padding: UiRect::new(px(8), px(8), px(5), px(4)),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(4)),
                ..default()
            },
            BackgroundColor(INSET_BG),
            BorderColor::all(accent.with_alpha(0.8)),
        ))
        .with_children(|group| {
            group.spawn(label(heading, 12.0, accent));
            for &(reagent, amount) in ingredients {
                let definition = db.reagents.get(reagent);
                let [r, g, b] = definition.color;
                group
                    .spawn((
                        IngredientRow,
                        Node {
                            width: percent(100),
                            min_height: px(25),
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                            padding: UiRect::vertical(px(3)),
                            border: UiRect::bottom(px(1)),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BorderColor::all(Color::srgba(0.3, 0.4, 0.5, 0.16)),
                    ))
                    .with_children(|row| {
                        row.spawn(swatch_chip(Color::srgb(r, g, b)));
                        row.spawn((
                            label(&definition.name, 14.0, TEXT),
                            Node {
                                flex_grow: 1.0,
                                flex_basis: px(0),
                                min_width: px(0),
                                ..default()
                            },
                        ));
                        row.spawn((
                            label(amount.to_string(), 14.0, TEXT),
                            Node {
                                flex_shrink: 0.0,
                                ..default()
                            },
                        ));
                    });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_book_attention_requires_a_focused_order_with_only_unknown_matches() {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let mut knowledge = Knowledge::new(&data);
        let db = ChemDb(data);
        let product = db.reagent("dermaline");
        let order = BookOrder {
            entity: Entity::PLACEHOLDER,
            label: "Dermaline".into(),
            wanted: crate::orders::Wanted::Exact(product),
            success_base: 3,
        };
        assert!(!needs_full_book(&db, &knowledge, None));
        assert!(needs_full_book(&db, &knowledge, Some(&order)));
        let method = db
            .reactions
            .iter()
            .find(|reaction| !reaction.residue && order.tier_of(&db, reaction).is_some())
            .unwrap();
        knowledge.learn(method.id);
        assert!(!needs_full_book(&db, &knowledge, Some(&order)));
        let raw = BookOrder {
            wanted: crate::orders::Wanted::Exact(db.reagent("water")),
            ..order
        };
        assert!(!needs_full_book(&db, &knowledge, Some(&raw)));
    }

    #[test]
    fn a_known_alternative_suppresses_full_book_attention() {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let knowledge = Knowledge::new(&data);
        let db = ChemDb(data);
        let order = BookOrder {
            entity: Entity::PLACEHOLDER,
            label: "Burn medicine".into(),
            wanted: crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(
                crate::orders::Need::Burns,
            )),
            success_base: 3,
        };
        let matches: Vec<_> = db
            .reactions
            .iter()
            .filter(|reaction| !reaction.residue && order.tier_of(&db, reaction).is_some())
            .collect();
        assert!(matches.len() > 1);
        assert!(matches
            .iter()
            .any(|reaction| knowledge.is_known(reaction.id)));
        assert!(matches
            .iter()
            .any(|reaction| !knowledge.is_known(reaction.id)));
        assert!(!needs_full_book(&db, &knowledge, Some(&order)));
    }

    #[test]
    fn direct_stock_does_not_hide_the_full_book_cue_for_unknown_pesticide_recipes() {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let knowledge = Knowledge::new(&data);
        let db = ChemDb(data);
        let order = BookOrder {
            entity: Entity::PLACEHOLDER,
            label: "For a bed crawling with pests".into(),
            wanted: crate::orders::Wanted::Remedy(crate::orders::Remedy::Pesticide),
            success_base: 3,
        };
        // This available raw alternative used to suppress the cue even though
        // none of the seven starter recipes could be marked in the rail.
        assert!(db
            .reagents
            .dispensable()
            .any(|reagent| reagent.id == db.reagent("sulfur")
                && order.tier_for(&db, reagent.id).is_some()));
        assert!(!rail_recipes(&db, &knowledge, None)
            .iter()
            .any(|reaction| order.tier_of(&db, reaction).is_some()));
        assert!(needs_full_book(&db, &knowledge, Some(&order)));
    }

    #[test]
    fn botany_order_switches_keep_the_full_book_cue_until_a_matching_recipe_is_learned() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-botany-pests");
        app.update();
        let count = |world: &mut World| {
            world
                .query_filtered::<Entity, With<FullBookAttention>>()
                .iter(world)
                .count()
        };
        let pest_order = app.world().resource::<BookView>().focused_order;
        assert_eq!(
            count(app.world_mut()),
            1,
            "the pest order needs a full-book cue"
        );
        let allergy_order = app
            .world_mut()
            .query::<(Entity, &Order)>()
            .iter(app.world())
            .find(|(_, order)| {
                order.remedy == Some(crate::orders::Remedy::Treat(crate::orders::Need::Allergy))
            })
            .unwrap()
            .0;
        app.world_mut().resource_mut::<BookView>().focused_order = Some(allergy_order);
        app.update();
        assert_eq!(
            count(app.world_mut()),
            1,
            "hay fever must still highlight the book"
        );
        app.world_mut().resource_mut::<BookView>().focused_order = None;
        app.update();
        assert_eq!(count(app.world_mut()), 0);
        app.world_mut().resource_mut::<BookView>().focused_order = pest_order;
        app.update();
        assert_eq!(count(app.world_mut()), 1);

        let db = app.world().resource::<ChemDb>();
        let method = db
            .reactions
            .iter()
            .find(|reaction| {
                !reaction.residue
                    && reaction.products.first().is_some_and(|(id, _)| {
                        crate::orders::Remedy::Pesticide.accepts(db.reagents.get(*id))
                    })
            })
            .unwrap()
            .id;
        app.world_mut().resource_mut::<Knowledge>().learn(method);
        app.update();
        assert_eq!(
            count(app.world_mut()),
            0,
            "a matching recorded recipe clears the cue"
        );
    }

    #[test]
    fn full_book_highlight_tracks_focus_and_learning_without_revealing_a_locked_formula() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-unknown-order");
        let db = app.world().resource::<ChemDb>();
        let product = db.reagent("dermaline");
        let method = db
            .reactions
            .iter()
            .find(|reaction| {
                reaction
                    .products
                    .first()
                    .is_some_and(|(id, _)| *id == product)
            })
            .unwrap()
            .id;
        let focused = app.world().resource::<BookView>().focused_order;
        app.world_mut().resource_mut::<BookView>().open_recipe = Some(method);
        app.update();
        let count = |world: &mut World| {
            world
                .query_filtered::<Entity, With<FullBookAttention>>()
                .iter(world)
                .count()
        };
        assert_eq!(count(app.world_mut()), 1);
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<IngredientRow>>()
                .iter(app.world())
                .count(),
            0
        );

        app.world_mut().resource_mut::<BookView>().focused_order = None;
        app.update();
        assert_eq!(count(app.world_mut()), 0);
        app.world_mut().resource_mut::<BookView>().focused_order = focused;
        app.update();
        assert_eq!(count(app.world_mut()), 1);

        app.world_mut().resource_mut::<Knowledge>().learn(method);
        app.update();
        assert_eq!(count(app.world_mut()), 0);
        assert!(
            app.world_mut()
                .query_filtered::<Entity, With<IngredientRow>>()
                .iter(app.world())
                .count()
                > 0
        );
    }

    #[test]
    fn category_picker_redraws_without_dropping_the_working_recipe() {
        let mut app = App::new();
        super::super::design_preview::resources(&mut app);
        super::super::design_preview::prepare(&mut app, "mixing-empty");
        app.update();
        let subject = rail_subject(app.world().resource::<BookView>());
        let count = |world: &mut World| {
            world
                .query::<&PanelAction>()
                .iter(world)
                .filter(|action| matches!(action, PanelAction::ShowRailCategory(_)))
                .count()
        };
        assert_eq!(count(app.world_mut()), 0);
        app.world_mut()
            .resource_mut::<BookView>()
            .rail_categories_open = true;
        app.update();
        assert_eq!(count(app.world_mut()), Category::ALL.len() + 1);
        assert_eq!(rail_subject(app.world().resource::<BookView>()), subject);
    }
}
