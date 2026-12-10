//! The notebook beside the lab instruments, with a single page of work at a time.
use super::*;
use crate::recipe_focus::{Batch, Evaluation};
use chem_sim::{Reaction, ReactionProcess};

mod analysis;
pub(super) mod guide;
pub(super) mod mentor;
pub(super) mod waypoint;

const NOTEBOOK_WARNING: Color = Color::srgb(0.99, 0.68, 0.60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Recipes,
    Orders,
    Guide,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Recipes, Self::Orders, Self::Guide];
    fn title(self) -> &'static str {
        match self {
            Self::Recipes => "Recipes",
            Self::Orders => "Orders",
            Self::Guide => "Guide",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    pub(super) tab: Tab,
    pub(super) drawer: Option<InteractionMode>,
    pub(super) details: bool,
    pub(super) alternatives: bool,
    pub(super) ignore_book_recipe: bool,
    pub(super) order: Option<guide::OrderKey>,
    pub(super) goal: Option<guide::OrderGoal>,
    pub(super) search: String,
    pub(super) searching: bool,
    pub(super) reminder_collapsed: bool,
    pub(super) mentor: mentor::State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Recipes(Option<Category>, String, bool),
    Recipe(ReactionId),
    Orders,
    Order(guide::OrderKey),
    Guide(
        Option<guide::OrderKey>,
        Option<ReactionId>,
        Option<ReactionId>,
    ),
}

impl State {
    pub(super) fn page(&self, book: &BookView, focus: Option<&Evaluation>) -> Page {
        match self.tab {
            Tab::Recipes => rail_subject(book).map_or_else(
                || {
                    Page::Recipes(
                        book.rail_category,
                        self.search.clone(),
                        book.rail_categories_open,
                    )
                },
                Page::Recipe,
            ),
            Tab::Orders => self.order.map_or(Page::Orders, Page::Order),
            Tab::Guide => Page::Guide(
                self.goal.map(|goal| goal.key),
                book.active_recipe_focus().root,
                focus.map(Evaluation::step),
            ),
        }
    }
}

pub(super) fn reset(
    mut commands: Commands,
    mut book: ResMut<BookView>,
    mut scrolls: ResMut<Scrolls>,
    manual_scrolls: Option<ResMut<ManualScrolls>>,
    mut readout: ResMut<guide::Readout>,
) {
    commands.remove_resource::<mentor::NewSoloCareer>();
    book.notebook = State::default();
    book.focused_order = None;
    book.rail_recipe = None;
    book.rail_category = None;
    book.rail_categories_open = false;
    book.reset_manual_detail();
    book.manual = default();
    book.manual_focus = None;
    book.manual_guide_amount = None;
    book.chemmaster = default();
    if let Some(mut scrolls) = manual_scrolls {
        *scrolls = default();
    }
    *scrolls = Scrolls::default();
    *readout = guide::Readout::default();
}

pub(super) fn type_search(
    editor: Option<ResMut<crate::local_input::text_entry::TextEntry>>,
    mut book: ResMut<BookView>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
) {
    use crate::local_input::text_entry::Target;
    let Some((target, text)) = book.recipe_search() else {
        return;
    };
    let manual = target == Target::ManualSearch;
    let visible = modes.iter().any(|mode| match (target, *mode) {
        (Target::MasterySearch(machine), InteractionMode::UsingMachine(open)) => machine == open,
        (Target::MasterySearch(_), _) => false,
        (_, InteractionMode::ReadingBook(_)) if manual => {
            book.tab == BookTab::Recipes && !book.reference_open(*mode)
        }
        (_, InteractionMode::ReadingBook(_) | InteractionMode::UsingMachine(_)) => !manual,
        _ => false,
    });
    if !visible {
        book.notebook.searching = false;
        book.manual.searching = false;
        book.chemmaster.editing = None;
        return;
    }
    let Some(mut editor) = editor else { return };
    let mut draft = text.to_owned();
    let Some((_, outcome)) = editor.apply(target, &mut draft) else {
        return;
    };
    if matches!(target, Target::MasterySearch(_)) {
        book.chemmaster.search = draft;
        if outcome.is_some() {
            book.chemmaster.editing = None;
        }
    } else if manual {
        if draft != book.manual.search {
            book.manual.search = draft;
            book.page = 0;
            book.reset_manual_detail();
            book.manual.origins.clear();
        }
        if outcome.is_some() {
            book.manual.searching = false;
            book.manual_focus = Some(ManualFocus::Search);
        }
    } else {
        if book.notebook.search != draft {
            book.notebook.search = draft;
        }
        if outcome.is_some() {
            book.notebook.searching = false;
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct Scrolls {
    pub(super) anchor: Option<Page>,
    list: Vec<(Page, f32)>,
}

impl Scrolls {
    pub(super) fn remember(&mut self, offset: f32) {
        if let Some(page) = self.anchor.clone() {
            self.list.retain(|(saved, _)| *saved != page);
            self.list.push((page, offset));
            if self.list.len() > 12 {
                self.list.remove(0);
            }
        }
    }

    pub(super) fn open(&mut self, page: Option<Page>) -> f32 {
        self.anchor = page;
        self.anchor
            .as_ref()
            .and_then(|page| self.list.iter().find(|(saved, _)| saved == page))
            .map_or(0.0, |(_, offset)| *offset)
    }
}

#[derive(Resource, Default)]
pub(crate) struct Fonts {
    regular: Handle<Font>,
    bold: Handle<Font>,
}

pub(super) fn load_fonts(mut fonts: ResMut<Fonts>, assets: Res<AssetServer>) {
    fonts.regular = assets.load("ui/fonts/AtkinsonHyperlegible-Regular.ttf");
    fonts.bold = assets.load("ui/fonts/AtkinsonHyperlegible-Bold.ttf");
}

#[derive(Component)]
pub(super) struct NotebookScroll;
#[derive(Component)]
pub(super) struct NextAction;
#[derive(Component)]
pub(super) struct PhaseLabel;
#[derive(Component)]
pub(super) struct Reminder;
#[derive(Component)]
pub(super) struct MentorCaption;
#[derive(Component)]
pub(super) struct ReminderHint;
#[derive(Component)]
pub(super) struct ReminderInstruction;

#[derive(Component, Clone, Copy)]
pub(super) enum Tone {
    Quiet,
    ListItem,
    FocusedRecipe,
    Selected,
    Primary,
}

pub(super) fn can_dock(viewport: Vec2, scale: f32) -> bool {
    let effective = viewport / scale.max(0.1);
    effective.x >= 1200.0 && effective.y >= 700.0
}

pub(super) fn is_docked(kind: MachineKind, wide: bool) -> bool {
    wide && matches!(
        kind,
        MachineKind::ChemMaster5000 | MachineKind::ReactionChamber
    )
}

pub(super) fn words(
    fonts: &Fonts,
    text: impl Into<String>,
    size: f32,
    color: Color,
    bold: bool,
) -> impl Bundle {
    (
        Text::new(font_safe_text(text.into())),
        TextFont::from_font_size(size).with_font(if bold {
            fonts.bold.clone()
        } else {
            fonts.regular.clone()
        }),
        TextColor(color),
        Pickable::IGNORE,
    )
}

fn colors(tone: Tone, interaction: Interaction) -> (Color, Color) {
    let style = match tone {
        Tone::Primary => ButtonTone::Primary,
        Tone::Quiet | Tone::ListItem | Tone::FocusedRecipe | Tone::Selected => ButtonTone::Utility,
    };
    button_colors(
        style,
        interaction,
        matches!(tone, Tone::FocusedRecipe | Tone::Selected),
    )
}

fn button(
    parent: &mut ChildSpawnerCommands,
    fonts: &Fonts,
    caption: impl Into<String>,
    action: PanelAction,
    tone: Tone,
) -> Entity {
    let caption = caption.into();
    let (background, edge) = colors(tone, Interaction::None);
    let list_item = matches!(tone, Tone::ListItem | Tone::FocusedRecipe);
    let mut button = parent.spawn((
        Button,
        action,
        tone,
        PreserveButtonBackground,
        Node {
            min_width: px(0),
            min_height: px(34),
            flex_shrink: 0.0,
            column_gap: px(8),
            flex_direction: if list_item {
                FlexDirection::Column
            } else {
                FlexDirection::Row
            },
            align_items: if list_item {
                AlignItems::FlexStart
            } else {
                AlignItems::Center
            },
            padding: UiRect::axes(px(10), px(6)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BackgroundColor(background),
        BorderColor::all(edge),
        accessibility_label(&caption, Role::Button),
    ));
    if matches!(tone, Tone::Selected) {
        button.insert(Selected);
    }
    if list_item {
        button.with_child(words(fonts, caption, 17.0, TEXT, true));
    } else {
        button.with_child((label(caption, 14.0, TEXT), Pickable::IGNORE));
    }
    button.id()
}

pub(super) fn button_feedback(
    mut buttons: Query<
        (&Tone, &Interaction, &mut BackgroundColor, &mut BorderColor),
        Changed<Interaction>,
    >,
) {
    for (&tone, &interaction, mut fill, mut edge) in &mut buttons {
        let (background, border) = colors(tone, interaction);
        fill.0 = background;
        *edge = BorderColor::all(border);
    }
}

fn card() -> impl Bundle {
    (
        Node {
            width: percent(100),
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            row_gap: px(7),
            padding: UiRect::all(px(12)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BorderColor::all(BUTTON_UTILITY_BORDER.with_alpha(0.70)),
        BackgroundColor(INSET_BG),
    )
}

pub(super) struct Notebook<'a> {
    pub(super) db: &'a ChemDb,
    pub(super) knowledge: &'a Knowledge,
    pub(super) book: &'a BookView,
    pub(super) order: Option<&'a BookOrder>,
    pub(super) fonts: &'a Fonts,
    pub(super) icons: &'a BookIconAssets,
    pub(super) readout: &'a guide::Readout,
    pub(super) focus: Option<&'a Evaluation>,
    pub(super) book_key: &'a str,
    pub(super) scroll: f32,
    pub(super) accent: Color,
}

impl Notebook<'_> {
    pub(super) fn drawer(&self, commands: &mut Commands, in_book: bool) {
        commands
            .spawn((
                PanelRoot,
                crate::menu::NavigationScope(55),
                GlobalZIndex(55),
                Pickable {
                    should_block_lower: true,
                    is_hoverable: true,
                },
                Node {
                    position_type: PositionType::Absolute,
                    width: percent(100),
                    height: percent(100),
                    justify_content: JustifyContent::End,
                    align_items: AlignItems::Center,
                    padding: UiRect::right(percent(3)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.015, 0.02, 0.025, 0.63)),
                crate::until_we_leave_the_lab(),
            ))
            .with_children(|root| self.panel(root, true, in_book));
    }

    pub(super) fn panel(&self, parent: &mut ChildSpawnerCommands, drawer: bool, in_book: bool) {
        let state = &self.book.notebook;
        parent
            .spawn((
                MachineReferenceRail,
                Node {
                    width: px(if drawer { 490 } else { 392 }),
                    max_width: percent(if drawer { 95 } else { 37 }),
                    min_width: px(0),
                    height: if drawer { percent(88) } else { percent(100) },
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(12),
                    padding: UiRect::all(px(15)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(PANEL_BG),
                shell_chrome(self.accent),
            ))
            .with_children(|notebook| {
                notebook
                    .spawn(Node {
                        width: percent(100),
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        row_gap: px(6),
                        column_gap: px(8),
                        flex_shrink: 0.0,
                        ..default()
                    })
                    .with_children(|header| {
                        header.spawn(row()).with_children(|title| {
                            title.spawn(icon_image(self.icons, BookIcon::Book, 17.0, self.accent));
                            title.spawn(label("BENCH REFERENCE", 17.0, TEXT));
                        });
                        header.spawn(wrap_row()).with_children(|controls| {
                            if !in_book {
                                button(
                                    controls,
                                    self.fonts,
                                    format!("Field Manual  {}", self.book_key),
                                    PanelAction::OpenBook,
                                    Tone::Quiet,
                                );
                            }
                            if drawer {
                                button(
                                    controls,
                                    self.fonts,
                                    "Close",
                                    PanelAction::CloseNotebook,
                                    Tone::Quiet,
                                );
                            }
                        });
                    });
                notebook.spawn(wrap_row()).with_children(|tabs| {
                    for (index, tab) in Tab::ALL.into_iter().enumerate() {
                        let tone = if state.tab == tab {
                            Tone::Selected
                        } else {
                            Tone::Quiet
                        };
                        let item = button(
                            tabs,
                            self.fonts,
                            tab.title(),
                            PanelAction::NotebookTab(tab),
                            tone,
                        );
                        tabs.commands()
                            .entity(item)
                            .insert(crate::menu::NavigationTab(2, index));
                    }
                });
                notebook.spawn(accent_rule(self.accent.with_alpha(0.75)));
                let mut position = ScrollPosition::default();
                position.y = self.scroll;
                notebook
                    .spawn((
                        NotebookScroll,
                        ScrollPane,
                        SkipScrollRestore,
                        position,
                        Node {
                            width: percent(100),
                            min_height: px(0),
                            flex_grow: 1.0,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(10),
                            overflow: Overflow::scroll_y(),
                            ..default()
                        },
                    ))
                    .with_children(|page| match state.tab {
                        Tab::Recipes => self.recipes(page),
                        Tab::Orders => self.orders(page),
                        Tab::Guide => self.guide(page),
                    });
            });
    }

    fn recipes(&self, page: &mut ChildSpawnerCommands) {
        if let Some(id) = rail_subject(self.book) {
            if self.knowledge.is_known(id) {
                self.recipe(page, self.db.reactions.get(id));
                return;
            }
        }
        let state = &self.book.notebook;
        let category = self
            .book
            .rail_category
            .map_or("All categories", Category::label);
        page.spawn(wrap_row()).with_children(|filters| {
            let search = if state.searching {
                format!("Search  {}|", state.search)
            } else if state.search.is_empty() {
                "Search by name or use".into()
            } else {
                format!("Search  {}", state.search)
            };
            button(
                filters,
                self.fonts,
                search,
                PanelAction::SearchNotebook,
                Tone::Quiet,
            );
            if !state.search.is_empty() {
                button(
                    filters,
                    self.fonts,
                    "Clear search",
                    PanelAction::ClearNotebookSearch,
                    Tone::Quiet,
                );
            }
            button(
                filters,
                self.fonts,
                category,
                PanelAction::ToggleRailCategories,
                Tone::Quiet,
            );
        });
        if self.book.rail_categories_open {
            page.spawn(card()).with_children(|categories| {
                for category in std::iter::once(None).chain(Category::ALL.map(Some)) {
                    let tone = if self.book.rail_category == category {
                        Tone::Selected
                    } else {
                        Tone::Quiet
                    };
                    button(
                        categories,
                        self.fonts,
                        category.map_or("All categories", Category::label),
                        PanelAction::ShowRailCategory(category),
                        tone,
                    );
                }
            });
            return;
        }
        let mut recipes: Vec<_> = rail_recipes(self.db, self.knowledge, self.book.rail_category)
            .into_iter()
            .filter(|recipe| book::matches_query(self.db, recipe, &state.search))
            .map(|recipe| {
                let matched = self.order.is_some_and(|order| {
                    recipe.product_ids().next().is_some_and(|product| {
                        order.mastered_match(self.db, self.knowledge, product)
                    })
                });
                (recipe, matched)
            })
            .collect();
        recipes.sort_by_key(|(_, matched)| !matched);
        let empty = recipes.is_empty();
        for (recipe, matched) in recipes {
            let name = product_name(self.db, recipe.id);
            let item = button(
                page,
                self.fonts,
                name,
                PanelAction::ShowRailRecipe(recipe.id),
                if matched {
                    Tone::FocusedRecipe
                } else {
                    Tone::ListItem
                },
            );
            page.commands().entity(item).with_children(|entry| {
                entry.spawn(row()).with_children(|station| {
                    if let Some(id) = recipe.product_ids().next() {
                        let [r, g, b] = self.db.reagents.get(id).color;
                        station.spawn(swatch_chip(Color::srgb(r, g, b)));
                    }
                    station.spawn(words(
                        self.fonts,
                        if matched {
                            "ChemMaster Mastery · Fits order"
                        } else {
                            book::recipe_station(recipe)
                        },
                        14.0,
                        if matched {
                            ORDER_ACCENT
                        } else {
                            TEXT_SECONDARY
                        },
                        false,
                    ));
                });
            });
        }
        if empty {
            page.spawn(words(
                self.fonts,
                "No recorded recipes match.",
                16.0,
                TEXT_SECONDARY,
                false,
            ));
        }
    }

    fn recipe(&self, page: &mut ChildSpawnerCommands, recipe: &Reaction) {
        button(
            page,
            self.fonts,
            "Back to recipes",
            PanelAction::CloseRailRecipe,
            Tone::Quiet,
        );
        page.spawn(words(
            self.fonts,
            product_name(self.db, recipe.id),
            27.0,
            TEXT,
            true,
        ));
        if let Some(purpose) = recipe
            .product_ids()
            .next()
            .and_then(|id| self.db.reagents.get(id).treats.as_deref())
        {
            page.spawn(words(self.fonts, purpose, 16.0, TEXT_SECONDARY, false));
        }
        page.spawn(words(
            self.fonts,
            book::recipe_station(recipe),
            16.0,
            BOOK_ACCENT,
            false,
        ));
        let amount = self
            .book
            .manual
            .batch_amount(recipe.id, book::order_amount(self.db, recipe, self.order));
        let goal = self
            .order
            .and_then(|order| order.recipe_goal(self.db, recipe))
            .filter(|goal| goal.amount == amount);
        let focused = self.book.recipe_focus.root == Some(recipe.id)
            && self
                .book
                .focus_batch(self.db)
                .is_some_and(|(_, target)| target == amount)
            && goal.is_none_or(|goal| self.book.notebook.goal == Some(goal));
        button(
            page,
            self.fonts,
            if focused {
                "Open guide"
            } else if goal.is_some() {
                "Guide this order"
            } else {
                "Guide recipe"
            },
            if focused {
                PanelAction::NotebookTab(Tab::Guide)
            } else if let Some(goal) = goal {
                PanelAction::GuideOrder(goal)
            } else {
                PanelAction::GuideRecipeBatch(recipe.id, amount)
            },
            Tone::Primary,
        );
        self.manual_link(page, recipe.id, None, Tone::Quiet);
        let batch = recipe
            .product_ids()
            .next()
            .and_then(|id| Batch::for_product(recipe, id, amount));
        self.ingredients(page, recipe, batch, None);
        self.details_button(page, recipe);
    }

    fn manual_link(
        &self,
        page: &mut ChildSpawnerCommands,
        recipe: ReactionId,
        method: Option<guide::Method>,
        tone: Tone,
    ) {
        let caption = if self.knowledge.is_known(recipe) {
            "View in Field Manual"
        } else {
            "Study in Field Manual"
        };
        let item = button(
            page,
            self.fonts,
            caption,
            PanelAction::ViewManualRecipe(recipe, method),
            tone,
        );
        page.commands()
            .entity(item)
            .insert(ManualFocus::Notebook(recipe, method));
    }

    fn order_recipe(&self, method: guide::Method) -> Option<ReactionId> {
        method.reaction().or_else(|| {
            let recipe = self.db.reactions.producer_of(method.product()?)?;
            self.knowledge.is_known(recipe.id).then_some(recipe.id)
        })
    }

    fn details_button(&self, page: &mut ChildSpawnerCommands, recipe: &Reaction) {
        let open = self.book.notebook.details;
        button(
            page,
            self.fonts,
            if open { "Hide details" } else { "Details" },
            PanelAction::NotebookDetails,
            Tone::Quiet,
        );
        if open {
            let presentation = RecipePresentation::new(recipe, None);
            page.spawn(card()).with_children(|details| {
                details.spawn(words(
                    self.fonts,
                    recipe_line(self.db, recipe),
                    15.0,
                    TEXT,
                    false,
                ));
                let mut conditions = vec![presentation.temperature, presentation.processing];
                conditions.extend(presentation.ph.map(|ph| format!("pH {ph}")));
                conditions.extend(
                    presentation
                        .minimum_purity
                        .map(|purity| format!("Input purity {purity}")),
                );
                details.spawn(words(
                    self.fonts,
                    conditions.join("  /  "),
                    15.0,
                    TEXT_SECONDARY,
                    false,
                ));
                if matches!(recipe.process, ReactionProcess::Staged) {
                    details.spawn(words(
                        self.fonts,
                        preparation_line(self.db, recipe),
                        15.0,
                        TEXT_SECONDARY,
                        false,
                    ));
                }
                if let Some(warning) = presentation.overheat {
                    details.spawn(words(self.fonts, warning, 15.0, NOTEBOOK_WARNING, true));
                }
            });
        }
    }

    fn ingredients(
        &self,
        page: &mut ChildSpawnerCommands,
        recipe: &Reaction,
        batch: Option<Batch>,
        focus: Option<&Evaluation>,
    ) {
        let input_group =
            |page: &mut ChildSpawnerCommands, heading, inputs: &[(ReagentId, Units)], catalyst| {
                page.spawn(card()).with_children(|group| {
                    group.spawn(words(self.fonts, heading, 16.0, BOOK_ACCENT, true));
                    let part = part_size(&recipe.reactants);
                    for &(id, authored) in inputs {
                        let def = self.db.reagents.get(id);
                        let [r, g, b] = def.color;
                        let amount = if catalyst {
                            Some(authored)
                        } else {
                            batch.and_then(|batch| batch.input(authored))
                        };
                        let measured = amount
                            .map_or_else(|| parts(authored, part), |amount| amount.to_string());
                        group
                            .spawn(Node {
                                flex_wrap: FlexWrap::Wrap,
                                row_gap: px(3),
                                column_gap: px(8),
                                align_items: AlignItems::Center,
                                ..default()
                            })
                            .with_children(|line| {
                                line.spawn(swatch_chip(Color::srgb(r, g, b)));
                                line.spawn((
                                    words(self.fonts, &def.name, 16.0, TEXT, false),
                                    Node {
                                        min_width: px(0),
                                        flex_grow: 1.0,
                                        ..default()
                                    },
                                ));
                                line.spawn(label(measured, 15.0, TEXT));
                                if focus.is_some() {
                                    focus_card::amount(line, id);
                                }
                            });
                    }
                });
            };
        if focus.is_none() {
            if let Some(batch) = batch {
                page.spawn(words(
                    self.fonts,
                    format!("Example batch makes {}.", batch.output),
                    16.0,
                    TEXT_SECONDARY,
                    false,
                ));
            }
        }
        for group in book::recipe_inputs(self.db, recipe) {
            input_group(page, group.title, &group.inputs, group.catalyst);
        }
    }

    fn orders(&self, page: &mut ChildSpawnerCommands) {
        if let Some(advice) = &self.readout.advice {
            button(
                page,
                self.fonts,
                "Back to orders",
                PanelAction::NotebookOrders,
                Tone::Quiet,
            );
            page.spawn(words(self.fonts, &advice.page.name, 27.0, TEXT, true));
            page.spawn(words(
                self.fonts,
                &advice.page.requirements,
                16.0,
                TEXT_SECONDARY,
                false,
            ));
            if let Some((first, alternatives)) = advice.choices.split_first() {
                page.spawn(card()).with_children(|card| {
                    card.spawn(words(self.fonts, "Recommended", 14.0, ORDER_ACCENT, true));
                    card.spawn(words(self.fonts, &first.title, 21.0, TEXT, true));
                    card.spawn(words(
                        self.fonts,
                        &first.reason,
                        16.0,
                        TEXT_SECONDARY,
                        false,
                    ));
                    button(
                        card,
                        self.fonts,
                        "Guide this order",
                        PanelAction::GuideOrder(guide::OrderGoal {
                            key: advice.page.key,
                            method: first.method,
                            amount: advice.page.amount,
                        }),
                        Tone::Primary,
                    );
                    if let Some(recipe) = self.order_recipe(first.method) {
                        self.manual_link(card, recipe, Some(first.method), Tone::Quiet);
                    }
                });
                if !alternatives.is_empty() {
                    let open = self.book.notebook.alternatives;
                    button(
                        page,
                        self.fonts,
                        if open {
                            "Hide alternatives"
                        } else {
                            "Alternatives"
                        },
                        PanelAction::NotebookAlternatives,
                        Tone::Quiet,
                    );
                    if open {
                        for choice in alternatives {
                            page.spawn(card()).with_children(|option| {
                                let item = format!("Guide: {}", choice.title);
                                button(
                                    option,
                                    self.fonts,
                                    item,
                                    PanelAction::GuideOrder(guide::OrderGoal {
                                        key: advice.page.key,
                                        method: choice.method,
                                        amount: advice.page.amount,
                                    }),
                                    Tone::Quiet,
                                );
                                let reward = choice.reward.map_or_else(
                                    || choice.reason.clone(),
                                    |reward| {
                                        format!(
                                            "{}  {} reward for a clean batch.",
                                            choice.reason,
                                            reward.label()
                                        )
                                    },
                                );
                                option.spawn(words(
                                    self.fonts,
                                    reward,
                                    15.0,
                                    TEXT_SECONDARY,
                                    false,
                                ));
                                if let Some(recipe) = self.order_recipe(choice.method) {
                                    self.manual_link(option, recipe, Some(choice.method), Tone::Quiet);
                                }
                            });
                        }
                    }
                }
            } else {
                if let Some(missing) = &advice.missing {
                    page.spawn(words(self.fonts, missing, 16.0, NOTEBOOK_WARNING, false));
                }
                if let Some(study) = advice.study {
                    self.manual_link(page, study, None, Tone::Primary);
                }
            }
        } else if self.readout.orders.is_empty() {
            page.spawn(words(
                self.fonts,
                "No accepted orders. Speak to a requester at a delivery window to start one.",
                16.0,
                TEXT_SECONDARY,
                false,
            ));
        } else {
            for order in &self.readout.orders {
                page.spawn(card()).with_children(|row| {
                    button(
                        row,
                        self.fonts,
                        &order.name,
                        PanelAction::NotebookOrder(order.key),
                        Tone::Quiet,
                    );
                    row.spawn(words(
                        self.fonts,
                        &order.requirements,
                        16.0,
                        TEXT_SECONDARY,
                        false,
                    ));
                });
            }
        }
    }

    fn guide(&self, page: &mut ChildSpawnerCommands) {
        let mentor = &self.book.notebook.mentor;
        if mentor.offered() {
            page.spawn(words(self.fonts, mentor::NAME, 22.0, TEXT, true));
            page.spawn(words(self.fonts, mentor::INVITATION, 17.0, TEXT, false));
            page.spawn(wrap_row()).with_children(|buttons| {
                button(buttons, self.fonts, "Show me", PanelAction::StartMentor, Tone::Primary);
                button(buttons, self.fonts, "Dismiss", PanelAction::DismissMentor, Tone::Quiet);
            });
            return;
        }
        let Some(step) = &self.readout.instruction else {
            page.spawn(words(
                self.fonts,
                "Choose a recipe or order to get step-by-step help.",
                17.0,
                TEXT_SECONDARY,
                false,
            ));
            return;
        };
        let order = self.book.notebook.goal.and_then(|goal| {
            self.readout
                .orders
                .iter()
                .find(|order| order.key == goal.key)
        });
        if mentor.instruction().is_some() {
            page.spawn(words(self.fonts, mentor::NAME, 22.0, TEXT, true));
        } else if let Some(order) = order {
            page.spawn(words(
                self.fonts,
                format!("Order for {}", order.name),
                22.0,
                TEXT,
                true,
            ));
            page.spawn(words(
                self.fonts,
                &order.requirements,
                15.0,
                TEXT_SECONDARY,
                false,
            ));
        } else if let Some(focus) = self.focus {
            page.spawn(words(
                self.fonts,
                product_name(self.db, focus.root),
                24.0,
                TEXT,
                true,
            ));
        }
        next_action(page, self.fonts, step);
        if mentor.instruction().is_some() && mentor.finished() {
            button(page, self.fonts, "Done", PanelAction::DismissMentor, Tone::Quiet);
            return;
        }
        if matches!(step.phase, guide::Phase::Closed | guide::Phase::Returned) {
            if self.book.recipe_focus.root.is_some() {
                button(
                    page,
                    self.fonts,
                    "Keep making this recipe",
                    PanelAction::ContinueNotebookRecipe,
                    Tone::Primary,
                );
            }
            button(
                page,
                self.fonts,
                "Back to orders",
                PanelAction::NotebookOrders,
                Tone::Quiet,
            );
        }
        let preparing = matches!(
            step.phase,
            guide::Phase::Prepare | guide::Phase::Fix | guide::Phase::Wait
        );
        if let Some(focus) = self.focus.filter(|_| preparing) {
            let recipe = self.db.reactions.get(focus.step());
            if focus.step() != focus.root {
                page.spawn(words(
                    self.fonts,
                    format!("Preparing {}", product_name(self.db, focus.step())),
                    17.0,
                    TEXT_SECONDARY,
                    true,
                ));
            }
            if focus.path.len() > 1 || self.book.recipe_focus.pinned.is_some() {
                page.spawn(wrap_row()).with_children(|steps| {
                    for &id in &focus.path {
                        button(
                            steps,
                            self.fonts,
                            product_name(self.db, id),
                            PanelAction::PinFocusStep(id),
                            if focus.step() == id {
                                Tone::Selected
                            } else {
                                Tone::Quiet
                            },
                        );
                    }
                    if self.book.recipe_focus.pinned.is_some() {
                        button(
                            steps,
                            self.fonts,
                            "Resume auto-follow",
                            PanelAction::ResumeFocusStep,
                            Tone::Quiet,
                        );
                    }
                });
            }
            let batch = focus
                .product
                .zip(focus.target)
                .and_then(|(product, amount)| Batch::for_product(recipe, product, amount));
            self.ingredients(page, recipe, batch, Some(focus));
            focus_card::yield_readout(page, self.db, focus);
            for input in &focus.inputs {
                if let crate::recipe_focus::Source::Make(id) = input.source {
                    button(
                        page,
                        self.fonts,
                        format!("Prepare {}", self.db.reagents.get(input.reagent).name),
                        PanelAction::PinFocusStep(id),
                        Tone::Quiet,
                    );
                }
            }
            if let Some(unknown) = focus.unknown {
                self.manual_link(page, unknown, None, Tone::Quiet);
            } else {
                self.manual_link(page, recipe.id, None, Tone::Quiet);
            }
            self.details_button(page, recipe);
        }
        page.spawn(wrap_row()).with_children(|tools| {
            button(
                tools,
                self.fonts,
                "Stop guide",
                PanelAction::ClearRecipeFocus,
                Tone::Quiet,
            );
            button(
                tools,
                self.fonts,
                if self.book.notebook.reminder_collapsed {
                    "Expand walking reminder"
                } else {
                    "Collapse walking reminder"
                },
                PanelAction::ToggleNotebookReminder,
                Tone::Quiet,
            );
        });
    }
}

fn phase_color(phase: guide::Phase) -> Color {
    match phase {
        guide::Phase::Complete | guide::Phase::Deliver | guide::Phase::AtWindow | guide::Phase::ReturnSample | guide::Phase::Returned | guide::Phase::Restocked => GOOD_TEXT,
        guide::Phase::Fix | guide::Phase::Closed => NOTEBOOK_WARNING,
        _ => BOOK_ACCENT,
    }
}

pub(super) fn next_action(
    parent: &mut ChildSpawnerCommands,
    fonts: &Fonts,
    step: &guide::Instruction,
) {
    parent.spawn(card()).with_children(|card| {
        card.spawn((
            PhaseLabel,
            words(
                fonts,
                step.phase.label(),
                15.0,
                phase_color(step.phase),
                true,
            ),
        ));
        card.spawn((NextAction, words(fonts, &step.text, 19.0, TEXT, true)));
    });
}

pub(super) fn spawn_reminder(mut commands: Commands, fonts: Res<Fonts>, assets: Res<AssetServer>) {
    commands
        .spawn((
            Reminder,
            Node {
                display: Display::None,
                position_type: PositionType::Absolute,
                top: px(17),
                left: percent(26),
                width: percent(30),
                max_width: px(520),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(8)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            GlobalZIndex(5),
            BackgroundColor(PANEL_BG),
            BorderColor::all(BUTTON_UTILITY_BORDER),
            Pickable::IGNORE,
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|root| {
            root.spawn((MentorCaption, Node {
                display: Display::None,
                column_gap: px(8),
                align_items: AlignItems::Center,
                ..default()
            })).with_children(|header| {
                // Portrait crop of the helmeted chemist in the existing lab art.
                let mut portrait = ImageNode::new(assets.load("ui/menu/lab.png"));
                portrait.rect = Some(Rect::new(1890.0, 318.0, 2210.0, 638.0));
                header.spawn((portrait, Pickable::IGNORE, Node {
                    width: px(36),
                    height: px(36),
                    flex_shrink: 0.0,
                    border_radius: BorderRadius::all(px(4)),
                    ..default()
                }));
                header.spawn(words(&fonts, mentor::NAME, 15.0, BOOK_ACCENT, true));
            });
            root.spawn((ReminderInstruction, words(&fonts, "", 16.0, TEXT, true)));
            root.spawn((ReminderHint, words(&fonts, "", 13.0, TEXT_SECONDARY, false)));
        });
}

pub(super) fn update_readouts(
    readout: Res<guide::Readout>,
    book: Res<BookView>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    paused: Option<Res<crate::settings::Paused>>,
    settings: Option<Res<crate::settings::Settings>>,
    bindings: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    mut reminders: Query<&mut Node, With<Reminder>>,
    mut captions: Query<&mut Node, (With<MentorCaption>, Without<Reminder>)>,
    mut texts: Query<
        (
            &mut Text,
            &mut TextColor,
            Has<PhaseLabel>,
            Has<NextAction>,
            Has<ReminderInstruction>,
            Has<ReminderHint>,
        ),
        Or<(With<PhaseLabel>, With<NextAction>, With<ReminderInstruction>, With<ReminderHint>)>,
    >,
) {
    let step = readout.instruction.as_ref();
    let mentor = &book.notebook.mentor;
    let invitation = mentor.offered();
    let roaming = modes.iter().any(InteractionMode::is_roaming)
        && !paused.is_some_and(|paused| paused.0);
    let visible = roaming && (step.is_some() || invitation);
    let hint = visible.then(|| {
        let book_key = crate::local_input::presentation::binding_label(
            "{book}",
            settings.as_deref().map_or(KeyCode::KeyB, |settings| settings.bindings.book),
            bindings.as_deref(),
        );
        font_safe_text(format!("Open Guide [{book_key}]"))
    });
    for mut node in &mut captions {
        let display = if invitation || mentor.instruction().is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
    }
    for mut node in &mut reminders {
        let display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
    }
    let action = step.map(|step| font_safe_text(&step.text));
    let reminder = if invitation {
        mentor::INVITATION
    } else if book.notebook.reminder_collapsed {
        ""
    } else {
        action.as_deref().unwrap_or("")
    };
    for (mut text, mut color, phase, next_action, walking_step, walking_hint) in &mut texts {
        let value = if walking_hint {
            hint.as_deref().unwrap_or("")
        } else if walking_step {
            reminder
        } else if let Some(step) = step.filter(|_| phase) {
            let tone = phase_color(step.phase);
            if color.0 != tone {
                color.0 = tone;
            }
            step.phase.label()
        } else if let Some(action) = action.as_deref().filter(|_| next_action) {
            action
        } else {
            continue;
        };
        if text.0 != value {
            text.0 = value.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_uses_scaled_viewport_and_bench_always_uses_a_drawer() {
        assert!(can_dock(Vec2::new(1200.0, 700.0), 1.0));
        assert!(!can_dock(Vec2::new(1199.0, 700.0), 1.0));
        assert!(!can_dock(Vec2::new(1200.0, 699.0), 1.0));
        assert!(!can_dock(Vec2::new(1280.0, 800.0), 1.5));
        assert!(is_docked(MachineKind::ChemMaster5000, true));
        assert!(is_docked(MachineKind::ReactionChamber, true));
        assert!(!is_docked(MachineKind::SynthesisBench, true));
    }
}
