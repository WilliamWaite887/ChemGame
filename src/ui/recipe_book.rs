//! The recipe book: sidebar, entries, recipe trees and their text.

use super::*;
use crate::recipe_focus::Batch;
use bevy::input_focus::{FocusCause, InputFocus};
use chem_sim::{Reaction, ReactionProcess};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ManualPicker {
    Purpose,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ManualDetails {
    Map,
    Effects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ManualOrigin {
    Experiment,
    Stock(crate::orders::Remedy),
    Recipe(ReactionId),
    Notebook {
        in_book: bool,
        drawer: bool,
        tab: reference::Tab,
        book_tab: BookTab,
        book_recipe: Option<ReactionId>,
        method: Option<reference::guide::Method>,
        map_open: bool,
        effects_open: bool,
    },
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ManualFocus {
    Search,
    Purpose,
    Status,
    PurposeChoice(BookSection),
    StatusChoice(BookFilter),
    Return,
    Index(ReactionId),
    Experiment(ReactionId),
    Prerequisite(ReactionId),
    Stock(ReactionId, crate::orders::Remedy),
    Notebook(ReactionId, Option<reference::guide::Method>),
    Guide(ReactionId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ManualState {
    pub(super) search: String,
    pub(super) searching: bool,
    pub(super) picker: Option<ManualPicker>,
    pub(super) origins: Vec<ManualOrigin>,
    pub(super) map_open: bool,
    pub(super) effects_open: bool,
    pub(super) example: Option<(ReactionId, Units)>,
}

impl ManualState {
    pub(super) fn example(&self, id: ReactionId) -> Option<Units> {
        self.example
            .filter(|(recipe, _)| *recipe == id)
            .map(|(_, amount)| amount)
    }

    pub(super) fn batch_amount(&self, id: ReactionId, order: Option<Units>) -> Units {
        self.example(id)
            .or(order)
            .unwrap_or_else(|| ContainerKind::Bottle.capacity())
    }
}

#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub(super) enum ManualPane {
    Index(BookSection, BookFilter, String, usize, Option<ManualPicker>),
    Recipe(ReactionId),
    Map(ReactionId),
    Stock(Department, Option<crate::orders::Remedy>),
    Backpack,
}

#[derive(Resource, Default)]
pub(super) struct ManualScrolls(Vec<(ManualPane, Vec2)>);

impl ManualScrolls {
    pub(super) fn remember(&mut self, key: &ManualPane, position: &ScrollPosition) {
        self.0.retain(|(saved, _)| saved != key);
        self.0
            .push((key.clone(), Vec2::new(position.x, position.y)));
        if self.0.len() > 20 {
            self.0.remove(0);
        }
    }

    fn pane(&self, key: ManualPane, node: Node) -> impl Bundle {
        let mut position = ScrollPosition::default();
        if let Some((_, offset)) = self.0.iter().find(|(saved, _)| *saved == key) {
            position.x = offset.x;
            position.y = offset.y;
        }
        (key, node, position, ScrollPane, SkipScrollRestore)
    }
}

impl BookView {
    pub(crate) fn close_manual_view(&mut self) {
        self.manual.searching = false;
        self.manual.picker = None;
        self.manual.origins.clear();
    }

    pub(super) fn reset_manual_detail(&mut self) {
        self.open_recipe = None;
        self.tree_open.clear();
        self.manual.map_open = false;
        self.manual.effects_open = false;
    }

    pub(super) fn open_manual_recipe(&mut self, id: ReactionId, origin: Option<ManualOrigin>) {
        if let Some(origin) = origin {
            self.manual.origins.push(origin);
        } else {
            self.manual.origins.clear();
        }
        self.reset_manual_detail();
        self.tab = BookTab::Recipes;
        self.open_recipe = Some(id);
        self.manual.searching = false;
        self.manual.picker = None;
        self.notebook.ignore_book_recipe = false;
        self.manual_focus = Some(ManualFocus::Return);
    }

    pub(super) fn open_manual_from_notebook(
        &mut self,
        id: ReactionId,
        method: Option<reference::guide::Method>,
        mode: &mut InteractionMode,
    ) {
        let in_book = matches!(*mode, InteractionMode::ReadingBook(_));
        let drawer = self.reference_open(*mode);
        let tab = self.notebook.tab;
        let origin = ManualOrigin::Notebook {
            in_book,
            drawer,
            tab,
            book_tab: self.tab,
            book_recipe: self.open_recipe,
            method,
            map_open: self.manual.map_open,
            effects_open: self.manual.effects_open,
        };
        self.notebook.drawer = None;
        self.notebook.searching = false;
        self.open_manual_recipe(id, Some(origin));
        if !in_book {
            *mode = mode.toggled_book();
        }
    }

    pub(crate) fn back_in_manual(&mut self, mode: &mut InteractionMode) -> bool {
        if !matches!(*mode, InteractionMode::ReadingBook(_)) || self.tab != BookTab::Recipes {
            return false;
        }
        if let Some(picker) = self.manual.picker.take() {
            self.manual_focus = Some(match picker {
                ManualPicker::Purpose => ManualFocus::Purpose,
                ManualPicker::Status => ManualFocus::Status,
            });
            return true;
        }
        let Some(id) = self.open_recipe else {
            return false;
        };
        self.reset_manual_detail();
        self.manual_focus = Some(match self.manual.origins.pop() {
            Some(ManualOrigin::Experiment) => ManualFocus::Experiment(id),
            Some(ManualOrigin::Stock(class)) => {
                self.tab = BookTab::Stock;
                ManualFocus::Stock(id, class)
            }
            Some(ManualOrigin::Recipe(parent)) => {
                self.open_recipe = Some(parent);
                ManualFocus::Prerequisite(id)
            }
            Some(ManualOrigin::Notebook {
                in_book,
                drawer,
                tab,
                book_tab,
                book_recipe,
                method,
                map_open,
                effects_open,
            }) => {
                if !in_book {
                    *mode = mode.toggled_book();
                }
                self.notebook.tab = tab;
                self.notebook.drawer = drawer.then_some(*mode);
                self.tab = book_tab;
                self.open_recipe = book_recipe;
                self.manual.map_open = map_open;
                self.manual.effects_open = effects_open;
                ManualFocus::Notebook(id, method)
            }
            None => ManualFocus::Index(id),
        });
        true
    }
}

pub(super) fn restore_focus(
    mut book: ResMut<BookView>,
    marked: Query<(Entity, &ManualFocus)>,
    focus: Option<ResMut<InputFocus>>,
) {
    if book.manual_focus.is_none() {
        return;
    }
    if let (Some(wanted), Some(mut focus)) = (book.manual_focus.take(), focus) {
        if let Some((entity, _)) = marked.iter().find(|(_, key)| **key == wanted) {
            focus.set(entity, FocusCause::Navigated);
        }
    }
}

pub(super) fn compact_manual(viewport: Vec2, scale: f32) -> bool {
    let effective = viewport / scale.max(0.1);
    effective.x < 1010.0 || effective.y < 590.0
}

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

#[derive(Component)]
pub(super) struct ManualShell;

fn manual_tint(accent: Color, opacity: f32) -> BackgroundGradient {
    // Keep the saturated accent on the outline and icon. The reading surface
    // stays dark even for the brightest categories and an active result.
    let accent = accent.to_srgba();
    let pigment = Color::srgb(accent.red * 0.48, accent.green * 0.48, accent.blue * 0.48);
    BackgroundGradient::from(LinearGradient::to_right(vec![
        ColorStop::percent(pigment.with_alpha(opacity), 0),
        ColorStop::percent(pigment.with_alpha(opacity * 0.24), 48),
        ColorStop::percent(pigment.with_alpha(0.0), 100),
    ]))
}

fn manual_state_icon(state: RecipeState) -> BookIcon {
    match state {
        RecipeState::Recorded => BookIcon::Recorded,
        RecipeState::Ready => BookIcon::Ready,
        RecipeState::Frontier => BookIcon::Frontier,
        RecipeState::Locked => BookIcon::Locked,
    }
}

fn manual_emblem(icons: &BookIconAssets, icon: BookIcon, accent: Color, size: f32) -> impl Bundle {
    (
        Node {
            width: px(size),
            height: px(size),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(accent.with_alpha(0.13)),
        BorderColor::all(accent.with_alpha(0.42)),
        Pickable::IGNORE,
        children![icon_image(icons, icon, size * 0.65, accent)],
    )
}

fn manual_button_node() -> Node {
    Node {
        min_width: px(0),
        min_height: px(44),
        max_width: percent(100),
        margin: UiRect::ZERO,
        column_gap: px(7),
        ..machine_button_node()
    }
}

fn manual_control_icon(
    parent: &mut ChildSpawnerCommands,
    control: Entity,
    icons: &BookIconAssets,
    icon: BookIcon,
    color: Color,
) {
    let image = parent.spawn(icon_image(icons, icon, 17.0, color)).id();
    parent
        .commands()
        .entity(control)
        .insert_children(0, &[image]);
}

fn manual_purpose(section: BookSection) -> (BookIcon, Color) {
    match section {
        BookSection::All => (BookIcon::All, BOOK_ACCENT),
        BookSection::Heading(category) => (
            BookIcon::category(Some(category)),
            category_color(Some(category)),
        ),
        BookSection::Acids => (BookIcon::Ph, Color::srgb(1.0, 0.42, 0.26)),
        BookSection::Bases => (BookIcon::Ph, Color::srgb(0.59, 0.62, 1.0)),
    }
}

fn manual_button(
    parent: &mut ChildSpawnerCommands,
    fonts: &reference::Fonts,
    text: impl Into<String>,
    action: PanelAction,
    tone: ButtonTone,
    selected: bool,
) -> Entity {
    let text = text.into();
    let (background, border) = button_colors(tone, Interaction::None, selected);
    let mut control = parent.spawn((
        Button,
        action,
        tone,
        manual_button_node(),
        BackgroundColor(background),
        BorderColor::all(border),
        accessibility_label(&text, Role::Button),
    ));
    if selected {
        control.insert(Selected);
    }
    control.with_child((
        reference::words(fonts, text, 16.0, TEXT, selected),
        TextLayout::linebreak(LineBreak::WordOrCharacter),
    ));
    control.id()
}

fn manual_column() -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        row_gap: px(8),
        min_width: px(0),
        min_height: px(0),
        ..default()
    }
}

fn manual_row() -> Node {
    Node {
        column_gap: px(8),
        row_gap: px(6),
        ..wrap_row()
    }
}

fn manual_scroller() -> Node {
    Node {
        flex_basis: px(0),
        flex_grow: 1.0,
        padding: UiRect::right(px(4)),
        overflow: Overflow::scroll_y(),
        ..manual_column()
    }
}

struct Manual<'a> {
    db: &'a ChemDb,
    knowledge: &'a Knowledge,
    progress: RecipeProgress,
    view: &'a BookView,
    icons: &'a BookIconAssets,
    fonts: &'a reference::Fonts,
    scrolls: &'a ManualScrolls,
    focused: Option<&'a BookOrder>,
    compact: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_reference_book(
    commands: &mut Commands,
    db: &ChemDb,
    knowledge: &Knowledge,
    view: &BookView,
    at_machine: bool,
    career_stage: CareerStage,
    successes: u32,
    icons: &BookIconAssets,
    entrance: bookmarks::PanelEntrance,
    carried: &[(CarrySlot, StoredItem)],
    orders: &[BookOrder],
    focused_order: Option<Entity>,
    stock: &StationStatusSnapshot,
    fonts: &reference::Fonts,
    scrolls: &ManualScrolls,
    compact: bool,
) {
    let manual = Manual {
        db,
        knowledge,
        view,
        icons,
        fonts,
        scrolls,
        compact,
        progress: RecipeProgress::new(db, knowledge),
        focused: focused_order
            .and_then(|entity| orders.iter().find(|order| order.entity == entity)),
    };
    let accent = match view.tab {
        BookTab::Recipes => manual_purpose(view.category).1,
        BookTab::Stock => department_accent(view.stock_department.unwrap_or(Department::Medical)),
        BookTab::Backpack => LABEL_INK,
    };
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
                    ManualShell,
                    Node {
                        width: percent(95),
                        max_width: px(1360),
                        height: percent(92),
                        padding: UiRect::all(px(if compact { 10.0 } else { 15.0 })),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(9)),
                        overflow: Overflow::clip(),
                        ..manual_column()
                    },
                    BackgroundColor(PANEL_BG),
                    shell_chrome(accent),
                ))
                .with_children(|page| {
                    page.spawn(Node {
                        justify_content: JustifyContent::SpaceBetween,
                        flex_shrink: 0.0,
                        ..manual_row()
                    })
                    .with_children(|header| {
                        header.spawn(manual_row()).with_children(|title| {
                            title.spawn(manual_emblem(icons, BookIcon::Book, accent, 38.0));
                            title.spawn(reference::words(
                                fonts,
                                "Chemistry Field Manual",
                                25.0,
                                TEXT,
                                true,
                            ));
                        });
                        header.spawn(manual_row()).with_children(|tools| {
                            if compact && view.tab == BookTab::Recipes && view.open_recipe.is_some()
                            {
                                manual.back_button(tools);
                            }
                            if !compact && view.tab == BookTab::Recipes {
                                tools.spawn(icon_image(icons, BookIcon::Recorded, 17.0, GOOD_TEXT));
                                tools.spawn(reference::words(
                                    fonts,
                                    format!(
                                        "{}/{} recorded",
                                        knowledge.known_count(),
                                        db.reactions.recipe_count()
                                    ),
                                    15.0,
                                    TEXT_SECONDARY,
                                    false,
                                ));
                                tools.spawn(icon_image(icons, BookIcon::Research, 17.0, LABEL_INK));
                                tools.spawn(reference::words(
                                    fonts,
                                    format!("{} research", knowledge.research_points),
                                    15.0,
                                    TEXT_SECONDARY,
                                    false,
                                ));
                            }
                            manual_button(
                                tools,
                                fonts,
                                if at_machine {
                                    "Back to machine"
                                } else {
                                    "Back to lab"
                                },
                                PanelAction::CloseBook,
                                ButtonTone::Utility,
                                false,
                            );
                        });
                    });
                    if !(compact && view.tab == BookTab::Recipes && view.open_recipe.is_some()) {
                        page.spawn(manual_row()).with_children(|tabs| {
                            for (index, tab) in BookTab::ALL.into_iter().enumerate() {
                                let item = manual_button(
                                    tabs,
                                    fonts,
                                    tab.label(),
                                    PanelAction::ShowBookTab(tab),
                                    ButtonTone::Utility,
                                    tab == view.tab,
                                );
                                tabs.commands()
                                    .entity(item)
                                    .insert(crate::menu::NavigationTab(0, index));
                                let icon = match tab {
                                    BookTab::Recipes => BookIcon::Book,
                                    BookTab::Stock => BookIcon::Orders,
                                    BookTab::Backpack => BookIcon::Inputs,
                                };
                                manual_control_icon(
                                    tabs,
                                    item,
                                    icons,
                                    icon,
                                    if tab == view.tab {
                                        accent
                                    } else {
                                        TEXT_SECONDARY
                                    },
                                );
                            }
                            manual_button(
                                tabs,
                                fonts,
                                "Bench Reference",
                                PanelAction::OpenNotebook,
                                ButtonTone::Utility,
                                false,
                            );
                            if view.guide_active() {
                                manual_button(
                                    tabs,
                                    fonts,
                                    "Resume guide",
                                    PanelAction::OpenNotebookGuide,
                                    ButtonTone::Primary,
                                    false,
                                );
                            }
                        });
                    }
                    page.spawn(accent_rule(accent.with_alpha(0.85)));
                    page.spawn(Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        min_width: px(0),
                        column_gap: px(12),
                        overflow: Overflow::clip(),
                        ..default()
                    })
                    .with_children(|content| match view.tab {
                        BookTab::Backpack => {
                            content
                                .spawn(scrolls.pane(ManualPane::Backpack, manual_scroller()))
                                .with_children(|pane| backpack_body(pane, view, carried, icons));
                        }
                        BookTab::Stock => stock_book(content, &manual, stock),
                        BookTab::Recipes => {
                            manual.recipes(content, career_stage, successes, orders)
                        }
                    });
                });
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

fn stock_book(
    columns: &mut ChildSpawnerCommands,
    manual: &Manual,
    station: &StationStatusSnapshot,
) {
    use crate::utility_ai::supply::{intake_location, stock_matches, stock_name, stock_use};

    let Manual {
        db,
        knowledge,
        progress,
        view,
        fonts,
        icons,
        scrolls,
        ..
    } = manual;
    let department = view.stock_department.unwrap_or(Department::Medical);
    let accent = department_accent(department);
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
            page.spawn(manual_row()).with_children(|tabs| {
                for (index, choice) in Department::ALL.into_iter().enumerate() {
                    let tab = manual_button(
                        tabs,
                        fonts,
                        choice.label(),
                        PanelAction::ShowDepartmentStock(Some(choice), None),
                        ButtonTone::Utility,
                        choice == department,
                    );
                    tabs.commands()
                        .entity(tab)
                        .insert(crate::menu::NavigationTab(1, index));
                }
            });
            page.spawn((
                Node {
                    padding: UiRect::axes(px(9), px(6)),
                    border: UiRect {
                        left: px(3),
                        ..UiRect::all(px(1))
                    },
                    border_radius: BorderRadius::all(px(5)),
                    justify_content: JustifyContent::SpaceBetween,
                    ..manual_row()
                },
                manual_tint(accent, 0.24),
                BorderColor {
                    left: accent,
                    ..BorderColor::all(accent.with_alpha(0.40))
                },
            ))
            .with_children(|header| {
                header.spawn(manual_row()).with_children(|identity| {
                    identity.spawn(manual_emblem(icons, BookIcon::Orders, accent, 34.0));
                    identity
                        .spawn(Node {
                            row_gap: px(0),
                            ..manual_column()
                        })
                        .with_children(|text| {
                            text.spawn(reference::words(
                                fonts,
                                format!("{} intake", department.label()),
                                21.0,
                                TEXT,
                                true,
                            ));
                            text.spawn(reference::words(
                                fonts,
                                intake_location(department),
                                16.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                        });
                });
                if view.stock_class.is_some() {
                    manual_button(
                        header,
                        fonts,
                        "View all categories",
                        PanelAction::ShowDepartmentStock(Some(department), None),
                        ButtonTone::Utility,
                        false,
                    );
                }
            });
            page.spawn(scrolls.pane(
                ManualPane::Stock(department, view.stock_class),
                manual_scroller(),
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
                            Node {
                                flex_shrink: 0.0,
                                row_gap: px(6),
                                border: UiRect::all(px(1)),
                                ..section()
                            },
                            BackgroundColor(INSET_BG),
                            BorderColor::all(accent.with_alpha(0.28)),
                            manual_tint(accent, 0.11),
                        ))
                        .with_children(|card| {
                            card.spawn(manual_row()).with_children(|heading| {
                                manual_button(
                                    heading,
                                    fonts,
                                    name,
                                    PanelAction::ShowDepartmentStock(
                                        Some(department),
                                        (!fixed).then_some(class),
                                    ),
                                    ButtonTone::Utility,
                                    fixed,
                                );
                                if let Some(stock) = status {
                                    let state = supply_intake::stock_status(stock);
                                    let label_text = format!(
                                        "{state} · Space for {} · {} inbound",
                                        stock.room,
                                        stock.incoming
                                    );
                                    heading.spawn(reference::words(
                                        fonts,
                                        label_text,
                                        16.0,
                                        TEXT_SECONDARY,
                                        false,
                                    ));
                                }
                            });
                            card.spawn(reference::words(
                                fonts,
                                stock_use(department, class),
                                16.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                            if fixed || view.stock_class.is_none() {
                                for (group, products, requires_research) in [
                                    ("Available to make or obtain", &progress.available, false),
                                    ("Ready to study", &progress.ready_products, true),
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
                                    card.spawn(reference::words(
                                        fonts,
                                        group,
                                        16.0,
                                        BOOK_ACCENT,
                                        true,
                                    ));
                                    card.spawn(manual_row()).with_children(|row| {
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
                                                let item = manual_button(
                                                    row,
                                                    fonts,
                                                    reagent.name.as_str(),
                                                    PanelAction::OpenStockRecipe(recipe.id, class),
                                                    ButtonTone::Utility,
                                                    false,
                                                );
                                                row.commands()
                                                    .entity(item)
                                                    .insert(ManualFocus::Stock(recipe.id, class));
                                            } else {
                                                row.spawn((
                                                    Node {
                                                        padding: UiRect::axes(px(11), px(7)),
                                                        border_radius: BorderRadius::all(px(4)),
                                                        ..default()
                                                    },
                                                    BackgroundColor(SECTION_BG),
                                                ))
                                                .with_child(reference::words(
                                                    fonts,
                                                    reagent.name.as_str(),
                                                    16.0,
                                                    TEXT_SECONDARY,
                                                    false,
                                                ));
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

impl Manual<'_> {
    fn recipes(
        &self,
        content: &mut ChildSpawnerCommands,
        stage: CareerStage,
        successes: u32,
        orders: &[BookOrder],
    ) {
        if let Some(id) = self.view.open_recipe.filter(|_| self.compact) {
            self.recipe(content, self.db.reactions.get(id));
            return;
        }
        let view = self.view;
        let tier = |reaction: &Reaction| {
            self.focused
                .and_then(|order| order.tier_of(self.db, reaction))
        };
        let mut visible: Vec<_> = recipes_in(self.db, self.knowledge, view.category)
            .into_iter()
            .filter(|recipe| {
                filter_matches(view.filter, self.progress.state(self.knowledge, recipe))
            })
            .filter(|recipe| book::matches_query(self.db, recipe, &view.manual.search))
            .collect();
        visible.sort_by_cached_key(|recipe| {
            (
                std::cmp::Reverse(tier(recipe)),
                book::query_rank(self.db, recipe, &view.manual.search),
                self.progress.state(self.knowledge, recipe),
                product_name(self.db, recipe.id),
            )
        });
        let (page, pages, first, last) = book_page_window(visible.len(), view.page);
        let selected = view
            .open_recipe
            .or_else(|| visible.get(first).map(|recipe| recipe.id));
        content
            .spawn(Node {
                width: percent(if self.compact { 100.0 } else { 36.0 }),
                flex_shrink: 0.0,
                ..manual_column()
            })
            .with_children(|index| {
                self.search_controls(index);
                index
                    .spawn(Node {
                        justify_content: JustifyContent::SpaceBetween,
                        flex_shrink: 0.0,
                        ..manual_row()
                    })
                    .with_children(|summary| {
                        let count = match visible.len() {
                            1 => "1 recipe".into(),
                            count => format!("{count} recipes"),
                        };
                        summary.spawn(reference::words(
                            self.fonts,
                            count,
                            16.0,
                            TEXT_SECONDARY,
                            false,
                        ));
                        if !orders.is_empty() {
                            manual_button(
                                summary,
                                self.fonts,
                                format!("Orders ({})", orders.len()),
                                PanelAction::OpenManualOrders,
                                ButtonTone::Utility,
                                false,
                            );
                        }
                    });
                index
                    .spawn(self.scrolls.pane(
                        ManualPane::Index(
                            view.category,
                            view.filter,
                            view.manual.search.clone(),
                            page,
                            view.manual.picker,
                        ),
                        manual_scroller(),
                    ))
                    .with_children(|results| {
                        if let Some(picker) = view.manual.picker {
                            self.picker(results, picker);
                            return;
                        }
                        if let Some(order) = self.focused {
                            results.spawn(reference::words(
                                self.fonts,
                                format!("Matching {}", order.label),
                                15.0,
                                ORDER_ACCENT,
                                true,
                            ));
                        }
                        let unfiltered = view.manual.search.trim().is_empty()
                            && view.category == BookSection::All
                            && view.filter == BookFilter::All;
                        if unfiltered && self.focused.is_none() {
                            if let Some((_, recipe)) =
                                self.progress.recommendation(self.db, self.knowledge)
                            {
                                let choice = manual_button(
                                    results,
                                    self.fonts,
                                    format!(
                                        "Next experiment · {}",
                                        product_name(self.db, recipe.id)
                                    ),
                                    PanelAction::OpenManualExperiment(recipe.id),
                                    ButtonTone::Utility,
                                    false,
                                );
                                results
                                    .commands()
                                    .entity(choice)
                                    .insert(ManualFocus::Experiment(recipe.id));
                            }
                        }
                        if visible.is_empty() {
                            results.spawn(reference::words(
                                self.fonts,
                                "No recipes match. Try a different search or filter.",
                                16.0,
                                TEXT_SECONDARY,
                                false,
                            ));
                        }
                        for recipe in &visible[first..last] {
                            self.result(
                                results,
                                recipe,
                                tier(recipe),
                                !self.compact && selected == Some(recipe.id),
                            );
                        }
                        if unfiltered {
                            if self.compact {
                                results.spawn(reference::words(
                                    self.fonts,
                                    format!(
                                        "{} of {} recorded · {} research",
                                        self.knowledge.known_count(),
                                        self.db.reactions.recipe_count(),
                                        self.knowledge.research_points
                                    ),
                                    15.0,
                                    TEXT_SECONDARY,
                                    false,
                                ));
                            }
                            results.spawn((
                                reference::words(
                                    self.fonts,
                                    format!("{} · {successes} completed orders", stage.label()),
                                    15.0,
                                    TEXT_SECONDARY,
                                    false,
                                ),
                                TooltipSource::new(stage.label(), stage.expectation()),
                            ));
                        }
                    });
                if pages > 1 && view.manual.picker.is_none() {
                    index.spawn(manual_row()).with_children(|pager| {
                        let tone = |enabled| {
                            if enabled {
                                ButtonTone::Utility
                            } else {
                                ButtonTone::Disabled
                            }
                        };
                        manual_button(
                            pager,
                            self.fonts,
                            "Previous",
                            PanelAction::SetBookPage(page.saturating_sub(1)),
                            tone(page > 0),
                            false,
                        );
                        pager.spawn(reference::words(
                            self.fonts,
                            format!("Page {}/{}", page + 1, pages),
                            15.0,
                            TEXT_SECONDARY,
                            false,
                        ));
                        manual_button(
                            pager,
                            self.fonts,
                            "Next",
                            PanelAction::SetBookPage(page + 1),
                            tone(page + 1 < pages),
                            false,
                        );
                    });
                }
            });
        if !self.compact {
            if let Some(id) = selected {
                self.recipe(content, self.db.reactions.get(id));
            }
        }
    }

    fn search_controls(&self, index: &mut ChildSpawnerCommands) {
        let view = self.view;
        let query = &view.manual.search;
        let field = if view.manual.searching {
            format!("Search  {query}|")
        } else if query.is_empty() {
            "Search by name or use".into()
        } else {
            format!("Search  {query}")
        };
        index.spawn(manual_row()).with_children(|controls| {
            let search = manual_button(
                controls,
                self.fonts,
                field,
                PanelAction::SearchManual,
                ButtonTone::Utility,
                view.manual.searching,
            );
            controls.commands().entity(search).insert((
                ManualFocus::Search,
                Node {
                    flex_grow: 1.0,
                    justify_content: JustifyContent::Start,
                    ..manual_button_node()
                },
            ));
            manual_control_icon(
                controls,
                search,
                self.icons,
                BookIcon::Research,
                BOOK_ACCENT,
            );
            if !query.is_empty() {
                manual_button(
                    controls,
                    self.fonts,
                    "Clear search",
                    PanelAction::ClearManualSearch,
                    ButtonTone::Utility,
                    false,
                );
            }
        });
        index.spawn(manual_row()).with_children(|controls| {
            for (picker, caption, focus) in [
                (
                    ManualPicker::Purpose,
                    format!("Purpose · {}", view.category.name()),
                    ManualFocus::Purpose,
                ),
                (
                    ManualPicker::Status,
                    format!("Status · {}", view.filter.label()),
                    ManualFocus::Status,
                ),
            ] {
                let control = manual_button(
                    controls,
                    self.fonts,
                    caption,
                    PanelAction::ShowManualPicker(picker),
                    ButtonTone::Utility,
                    view.manual.picker == Some(picker),
                );
                controls.commands().entity(control).insert(focus);
                if picker == ManualPicker::Purpose {
                    let (icon, accent) = manual_purpose(view.category);
                    manual_control_icon(controls, control, self.icons, icon, accent);
                }
            }
        });
    }

    fn picker(&self, results: &mut ChildSpawnerCommands, picker: ManualPicker) {
        match picker {
            ManualPicker::Purpose => {
                for (index, purpose) in BookSection::sidebar().enumerate() {
                    let (known, total) = category_counts(self.db, self.knowledge, purpose);
                    let option = manual_button(
                        results,
                        self.fonts,
                        format!("{} · {known}/{total} recorded", purpose.name()),
                        PanelAction::ShowCategory(purpose),
                        ButtonTone::Utility,
                        self.view.category == purpose,
                    );
                    let (icon, accent) = manual_purpose(purpose);
                    manual_control_icon(results, option, self.icons, icon, accent);
                    results.commands().entity(option).insert((
                        crate::menu::NavigationTab(1, index),
                        ManualFocus::PurposeChoice(purpose),
                        TooltipSource::new(purpose.name(), purpose.blurb()),
                    ));
                }
            }
            ManualPicker::Status => {
                for (index, filter) in BookFilter::ALL.into_iter().enumerate() {
                    let option = manual_button(
                        results,
                        self.fonts,
                        filter.label(),
                        PanelAction::ShowBookFilter(filter),
                        ButtonTone::Utility,
                        self.view.filter == filter,
                    );
                    results.commands().entity(option).insert((
                        crate::menu::NavigationTab(2, index),
                        ManualFocus::StatusChoice(filter),
                        TooltipSource::new(filter.label(), filter.explanation()),
                    ));
                }
            }
        }
    }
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

impl Manual<'_> {
    fn result(
        &self,
        pane: &mut ChildSpawnerCommands,
        recipe: &Reaction,
        matched: Option<Medal>,
        selected: bool,
    ) {
        let state = self.progress.state(self.knowledge, recipe);
        let title = product_name(self.db, recipe.id);
        let category = reaction_categories(self.db, recipe.id).first().copied();
        let accent = category_color(category);
        let product = recipe
            .product_ids()
            .next()
            .map(|id| self.db.reagents.get(id));
        let purpose = product.and_then(|r| r.treats.as_deref()).or_else(|| {
            reaction_categories(self.db, recipe.id)
                .first()
                .map(|category| category.label())
        });
        let mut card = pane.spawn((
            Button,
            ButtonTone::Utility,
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(11), px(8)),
                border: UiRect {
                    left: px(3),
                    ..UiRect::all(px(1))
                },
                border_radius: BorderRadius::all(px(5)),
                row_gap: px(3),
                ..manual_column()
            },
            BackgroundColor(if selected { BUTTON_ACTIVE } else { SECTION_BG }),
            BorderColor {
                left: accent,
                ..BorderColor::all(if selected {
                    BOOK_ACCENT
                } else {
                    accent.with_alpha(0.38)
                })
            },
            manual_tint(accent, if selected { 0.30 } else { 0.22 }),
            accessibility_label(format!("{title}, {}", state.label()), Role::Button),
            PanelAction::OpenRecipe(recipe.id),
            ManualFocus::Index(recipe.id),
        ));
        if selected {
            card.insert(Selected);
        }
        card.with_children(|row| {
            row.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(3),
                    bottom: px(3),
                    width: px(3),
                    border_radius: BorderRadius::all(px(2)),
                    ..default()
                },
                BackgroundColor(accent),
                Pickable::IGNORE,
            ));
            if let Some(tier) = matched {
                order_match_outline(row, tier);
            }
            row.spawn(manual_row()).with_children(|name| {
                name.spawn(icon_image(
                    self.icons,
                    BookIcon::category(category),
                    18.0,
                    accent,
                ));
                if let Some(product) = product {
                    let [r, g, b] = product.color;
                    name.spawn(swatch_chip(Color::srgb(r, g, b)));
                }
                name.spawn(reference::words(self.fonts, title, 18.0, TEXT, true));
            });
            if let Some(purpose) = purpose {
                row.spawn(reference::words(
                    self.fonts,
                    purpose,
                    15.0,
                    TEXT_SECONDARY,
                    false,
                ));
            }
            row.spawn(manual_row()).with_children(|status| {
                status
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border_radius: BorderRadius::all(px(4)),
                            ..manual_row()
                        },
                        BackgroundColor(INSET_BG),
                    ))
                    .with_children(|stamp| {
                        stamp.spawn(icon_image(
                            self.icons,
                            manual_state_icon(state),
                            14.0,
                            state.color(),
                        ));
                        stamp.spawn(reference::words(
                            self.fonts,
                            state.label(),
                            14.0,
                            state.color(),
                            true,
                        ));
                    });
                if let Some(tier) = matched {
                    status
                        .spawn((
                            Node {
                                padding: UiRect::axes(px(6), px(2)),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(tier.color()),
                        ))
                        .with_child(reference::words(
                            self.fonts,
                            tier.label().to_uppercase(),
                            13.0,
                            INSET_BG,
                            true,
                        ));
                }
            });
        });
    }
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
        (Some(min), _, None) => format!("≥{min:.1}"),
        (None, _, Some(max)) => format!("≤{max:.1}"),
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
    traits.push(book::recipe_station(reaction).to_string());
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

pub(super) fn processing_value(reaction: &chem_sim::Reaction) -> String {
    match (&reaction.process, reaction.rate) {
        (chem_sim::ReactionProcess::Staged, _) => "Feed, condition, then finish".to_string(),
        (chem_sim::ReactionProcess::Agitated { .. }, Some(rate)) => {
            format!("Agitation at {rate}/s")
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
        effects.spawn(manual_row()).with_children(|facts| {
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
        effects.spawn(manual_row()).with_children(|routes| {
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
            effects.spawn(manual_row()).with_children(|world| {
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

impl Manual<'_> {
    fn back_button(&self, row: &mut ChildSpawnerCommands) {
        let caption = match self.view.manual.origins.last() {
            Some(ManualOrigin::Stock(class)) => format!(
                "Back to {} stock",
                crate::utility_ai::supply::stock_name(
                    self.view.stock_department.unwrap_or(Department::Medical), *class,
                )
            ),
            Some(ManualOrigin::Recipe(parent)) => {
                format!("Back to {}", product_name(self.db, *parent))
            }
            Some(ManualOrigin::Notebook { .. }) => "Back to Bench Reference".into(),
            _ => "Back to results".into(),
        };
        let back = manual_button(
            row,
            self.fonts,
            caption,
            PanelAction::CloseRecipe,
            ButtonTone::Utility,
            false,
        );
        row.commands().entity(back).insert(ManualFocus::Return);
    }

    fn recipe(&self, content: &mut ChildSpawnerCommands, recipe: &Reaction) {
        content
            .spawn((
                Node {
                    flex_basis: px(0),
                    flex_grow: 1.0,
                    padding: UiRect::all(px(if self.compact { 8.0 } else { 13.0 })),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                    ..manual_column()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|page| {
                if !self.compact && self.view.open_recipe.is_some() {
                    page.spawn(manual_row())
                        .with_children(|row| self.back_button(row));
                }
                page.spawn(
                    self.scrolls
                        .pane(ManualPane::Recipe(recipe.id), manual_scroller()),
                )
                .with_children(|pane| {
                    let state = self.progress.state(self.knowledge, recipe);
                    let product = recipe
                        .product_ids()
                        .next()
                        .map(|id| self.db.reagents.get(id));
                    let category = reaction_categories(self.db, recipe.id).first().copied();
                    let accent = category_color(category);
                    pane.spawn((
                        Node {
                            flex_shrink: 0.0,
                            row_gap: px(4),
                            padding: UiRect::axes(px(11), px(8)),
                            border: UiRect {
                                left: px(3),
                                ..UiRect::all(px(1))
                            },
                            border_radius: BorderRadius::all(px(6)),
                            ..manual_column()
                        },
                        BackgroundColor(SECTION_BG),
                        BorderColor {
                            left: accent,
                            ..BorderColor::all(accent.with_alpha(0.44))
                        },
                        manual_tint(accent, 0.28),
                    ))
                    .with_children(|identity| {
                        identity
                            .spawn(Node {
                                justify_content: JustifyContent::SpaceBetween,
                                ..manual_row()
                            })
                            .with_children(|heading| {
                                heading.spawn(manual_row()).with_children(|name| {
                                    name.spawn(manual_emblem(
                                        self.icons,
                                        BookIcon::category(category),
                                        accent,
                                        36.0,
                                    ));
                                    if let Some(product) = product {
                                        let [r, g, b] = product.color;
                                        name.spawn(swatch_chip(Color::srgb(r, g, b)));
                                    }
                                    name.spawn(reference::words(
                                        self.fonts,
                                        product_name(self.db, recipe.id),
                                        30.0,
                                        TEXT,
                                        true,
                                    ));
                                });
                                heading
                                    .spawn((
                                        Node {
                                            padding: UiRect::axes(px(7), px(3)),
                                            border_radius: BorderRadius::all(px(4)),
                                            ..manual_row()
                                        },
                                        BackgroundColor(INSET_BG),
                                    ))
                                    .with_children(|record| {
                                        record.spawn(icon_image(
                                            self.icons,
                                            manual_state_icon(state),
                                            16.0,
                                            state.color(),
                                        ));
                                        record.spawn(reference::words(
                                            self.fonts,
                                            state.label(),
                                            15.0,
                                            state.color(),
                                            true,
                                        ));
                                    });
                            });
                        if let Some(use_case) = product
                            .and_then(|definition| definition.treats.as_deref())
                            .or_else(|| category.map(Category::label))
                        {
                            identity
                                .spawn(reference::words(self.fonts, use_case, 17.0, TEXT, false));
                        }
                    });
                    if self.knowledge.is_known(recipe.id) {
                        self.recorded_recipe(pane, recipe, product);
                    } else {
                        self.study(pane, recipe, state);
                    }
                });
            });
    }

    fn recorded_recipe(
        &self,
        pane: &mut ChildSpawnerCommands,
        recipe: &Reaction,
        product: Option<&chem_sim::Reagent>,
    ) {
        let order = book::order_amount(self.db, recipe, self.focused);
        let amount = self.view.manual.batch_amount(recipe.id, order);
        let goal = self
            .focused
            .and_then(|order| order.recipe_goal(self.db, recipe))
            .filter(|goal| goal.amount == amount);
        if let Some(order) = self.focused.filter(|_| self.compact && order.is_some()) {
            pane.spawn(reference::words(
                self.fonts,
                order.label.clone(),
                16.0,
                ORDER_ACCENT,
                false,
            ));
        }
        let same_guide = self.view.recipe_focus.root == Some(recipe.id)
            && self
                .view
                .focus_batch(self.db)
                .is_some_and(|(_, target)| target == amount)
            && goal.is_none_or(|goal| self.view.notebook.goal == Some(goal));
        let procedure = match recipe.process {
            ReactionProcess::Ambient if recipe.catalysts.is_empty() => {
                "Combine the inputs in one vessel."
            }
            ReactionProcess::Ambient => "Combine the inputs over the catalyst.",
            ReactionProcess::Agitated { .. } => {
                "Prepare Feed A and Feed B separately, then agitate."
            }
            ReactionProcess::Staged => "Run the stages in order.",
        };
        pane.spawn(Node {
            justify_content: JustifyContent::SpaceBetween,
            ..manual_row()
        })
        .with_children(|row| {
            let accent = reaction_process_color(recipe);
            row.spawn(Node { row_gap: px(2), ..manual_column() }).with_children(|method| {
                method.spawn(manual_row()).with_children(|station| {
                    station.spawn(icon_image(self.icons, reaction_process_icon(recipe), 21.0, accent));
                    station.spawn(reference::words(self.fonts, book::recipe_station(recipe), 18.0, BOOK_ACCENT, true));
                });
                method.spawn(reference::words(self.fonts, procedure, 16.0, TEXT, false));
            });
            let guide = manual_button(
                row,
                self.fonts,
                if same_guide {
                    "Resume guide"
                } else if goal.is_some() {
                    "Guide this order"
                } else {
                    "Guide recipe"
                },
                if same_guide {
                    PanelAction::OpenNotebookGuide
                } else if let Some(goal) = goal {
                    PanelAction::GuideOrder(goal)
                } else {
                    PanelAction::GuideRecipeBatch(recipe.id, amount)
                },
                ButtonTone::Primary,
                false,
            );
            row.commands()
                .entity(guide)
                .insert(ManualFocus::Guide(recipe.id));
        });
        let facts = RecipePresentation::new(recipe, None);
        if let Some(overdose) = product.and_then(|definition| definition.overdose) {
            self.warning(
                pane,
                BookIcon::Overdose,
                format!("Dose warning · Overdose above {overdose} in one dose."),
            );
        }
        if let Some(warning) = facts.overheat.as_deref() {
            self.warning(
                pane,
                BookIcon::Heat,
                format!("Overheat warning · {warning}"),
            );
        }
        self.formula(pane, recipe, amount, order);
        self.conditions(pane, recipe, product, facts);
        self.prerequisites(pane, recipe);
        if let Some(product) = product {
            self.effects(pane, recipe.id, product);
        }
    }

    fn formula(
        &self,
        pane: &mut ChildSpawnerCommands,
        recipe: &Reaction,
        amount: Units,
        order: Option<Units>,
    ) {
        let batch = recipe
            .product_ids()
            .next()
            .and_then(|id| Batch::for_product(recipe, id, amount));
        let part = part_size(&recipe.reactants);
        pane.spawn((
            Node {
                flex_shrink: 0.0,
                row_gap: px(5),
                padding: UiRect::axes(px(10), px(7)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                ..manual_column()
            },
            BackgroundColor(Color::srgb(0.055, 0.095, 0.13)),
            BorderColor::all(BOOK_ACCENT.with_alpha(0.40)),
            manual_tint(BOOK_ACCENT, 0.10),
        ))
        .with_children(|formula| {
            formula
                .spawn(Node {
                    justify_content: JustifyContent::SpaceBetween,
                    ..manual_row()
                })
                .with_children(|toolbar| {
                    toolbar.spawn(manual_row()).with_children(|title| {
                        title.spawn(icon_image(self.icons, BookIcon::Inputs, 20.0, BOOK_ACCENT));
                        title.spawn(label("FORMULA", 15.0, BOOK_ACCENT));
                    });
                    toolbar.spawn(manual_row()).with_children(|batch_controls| {
                        batch_controls.spawn(reference::words(
                            self.fonts,
                            "Example batch",
                            16.0,
                            TEXT_SECONDARY,
                            false,
                        ));
                        if let Some(target) = order {
                            manual_button(
                                batch_controls,
                                self.fonts,
                                format!("Order · {target}"),
                                PanelAction::SetManualBatch(recipe.id, None),
                                ButtonTone::Utility,
                                target == amount,
                            );
                        }
                        for size in [
                            Units::whole(10),
                            Units::whole(20),
                            ContainerKind::Bottle.capacity(),
                        ] {
                            if Some(size) != order {
                                manual_button(
                                    batch_controls,
                                    self.fonts,
                                    size.to_string(),
                                    PanelAction::SetManualBatch(recipe.id, Some(size)),
                                    ButtonTone::Utility,
                                    size == amount,
                                );
                            }
                        }
                    });
                });
            for group in book::recipe_inputs(self.db, recipe) {
                let accent = if group.catalyst {
                    LABEL_INK
                } else {
                    BOOK_ACCENT
                };
                formula.spawn(reference::words(
                    self.fonts,
                    if group.catalyst {
                        "Catalyst · not consumed".into()
                    } else {
                        group.title
                    },
                    16.0,
                    accent,
                    true,
                ));
                for (reagent, authored) in group.inputs {
                    let definition = self.db.reagents.get(reagent);
                    let [r, g, b] = definition.color;
                    formula
                        .spawn((
                            Node {
                                justify_content: JustifyContent::SpaceBetween,
                                padding: UiRect::axes(px(7), px(3)),
                                border_radius: BorderRadius::all(px(4)),
                                ..manual_row()
                            },
                            BackgroundColor(Color::srgba(0.48, 0.68, 0.83, 0.065)),
                        ))
                        .with_children(|row| {
                            row.spawn(manual_row()).with_children(|ingredient| {
                                ingredient.spawn(swatch_chip(Color::srgb(r, g, b)));
                                ingredient.spawn(reference::words(
                                    self.fonts,
                                    &definition.name,
                                    17.0,
                                    TEXT,
                                    false,
                                ));
                                if !group.catalyst {
                                    ingredient.spawn(reference::words(
                                        self.fonts,
                                        parts(authored, part),
                                        16.0,
                                        TEXT_SECONDARY,
                                        false,
                                    ));
                                }
                            });
                            let measure = if group.catalyst {
                                Some(authored)
                            } else {
                                batch.and_then(|batch| batch.input(authored))
                            };
                            if let Some(measure) = measure {
                                row.spawn(reference::words(
                                    self.fonts,
                                    format!("Measure {measure}"),
                                    16.0,
                                    TEXT,
                                    true,
                                ));
                            }
                        });
                }
            }
            formula.spawn(accent_rule(BOOK_ACCENT.with_alpha(0.44)));
            for &(id, authored) in &recipe.products {
                let quantity = batch
                    .and_then(|batch| batch.input(authored))
                    .map_or_else(|| yield_text(recipe, authored), |made| made.to_string());
                formula.spawn(reference::words(
                    self.fonts,
                    format!("Makes {quantity} {}", self.db.reagents.get(id).name),
                    16.0,
                    TEXT,
                    true,
                ));
            }
        });
    }

    fn conditions(
        &self,
        pane: &mut ChildSpawnerCommands,
        recipe: &Reaction,
        product: Option<&chem_sim::Reagent>,
        facts: RecipePresentation,
    ) {
        pane.spawn(manual_row()).with_children(|row| {
            self.reading(
                row,
                BookIcon::Duration,
                Color::srgb(0.76, 0.68, 0.96),
                format!("Processing · {}", facts.processing),
            );
            if recipe.min_temp.is_some() || recipe.max_temp.is_some() {
                self.reading(
                    row,
                    BookIcon::Temperature,
                    HPLC_IMPURITY,
                    format!("Temperature · {}", facts.temperature),
                );
            }
            if let Some(ph) = facts.ph {
                self.reading(row, BookIcon::Ph, BOOK_ACCENT, format!("pH · {ph}"));
            }
            if let Some(purity) = facts.minimum_purity {
                self.reading(
                    row,
                    BookIcon::Purity,
                    GOOD_TEXT,
                    format!("Input purity · {purity}"),
                );
            }
        });
        if matches!(recipe.process, ReactionProcess::Staged) {
            for stage in preparation_line(self.db, recipe).lines() {
                pane.spawn(reference::words(self.fonts, stage, 16.0, TEXT, false));
            }
        }
        if let Some(product) = product {
            for behavior in self.db.reactions.iter().filter(|r| {
                r.residue && !r.material_only && r.reactants.iter().any(|(id, _)| *id == product.id)
            }) {
                let hazard = behavior
                    .hints
                    .first()
                    .map_or("Leaves residue.", String::as_str);
                self.warning(pane, BookIcon::Harm, format!("Reaction hazard · {hazard}"));
            }
        }
    }

    fn reading(
        &self,
        pane: &mut ChildSpawnerCommands,
        icon: BookIcon,
        accent: Color,
        text: String,
    ) {
        pane.spawn((
            Node {
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                ..manual_row()
            },
            BackgroundColor(accent.with_alpha(0.07)),
            BorderColor::all(accent.with_alpha(0.32)),
        ))
        .with_children(|reading| {
            reading.spawn(icon_image(self.icons, icon, 16.0, accent));
            reading.spawn(reference::words(self.fonts, text, 16.0, TEXT, false));
        });
    }

    fn warning(&self, pane: &mut ChildSpawnerCommands, icon: BookIcon, text: String) {
        pane.spawn((
            Node {
                padding: UiRect::axes(px(8), px(6)),
                border: UiRect {
                    left: px(3),
                    ..UiRect::all(px(1))
                },
                border_radius: BorderRadius::all(px(5)),
                ..manual_row()
            },
            BackgroundColor(HPLC_IMPURITY.with_alpha(0.09)),
            BorderColor {
                left: HPLC_IMPURITY,
                ..BorderColor::all(HPLC_IMPURITY.with_alpha(0.32))
            },
        ))
        .with_children(|warning| {
            warning.spawn(icon_image(self.icons, icon, 19.0, HPLC_IMPURITY));
            warning.spawn(reference::words(self.fonts, text, 16.0, TEXT, true));
        });
    }

    fn prerequisites(&self, pane: &mut ChildSpawnerCommands, recipe: &Reaction) {
        let mut shown = HashSet::new();
        for &(input, _) in recipe.reactants.iter().chain(&recipe.catalysts) {
            let Some(producer) = self.db.reactions.producer_of(input) else {
                continue;
            };
            if producer.id == recipe.id || !shown.insert(producer.id) {
                continue;
            }
            if shown.len() == 1 {
                pane.spawn(reference::words(
                    self.fonts,
                    "Prerequisite recipes",
                    17.0,
                    TEXT,
                    true,
                ));
            }
            let verb = if self.knowledge.is_known(producer.id) {
                "View"
            } else {
                "Study"
            };
            let link = manual_button(
                pane,
                self.fonts,
                format!("{verb} {}", self.db.reagents.get(input).name),
                PanelAction::OpenManualPrerequisite(recipe.id, producer.id),
                ButtonTone::Utility,
                false,
            );
            pane.commands()
                .entity(link)
                .insert(ManualFocus::Prerequisite(producer.id));
        }
        let open = self.view.open_recipe == Some(recipe.id) && self.view.manual.map_open;
        let map = manual_button(
            pane,
            self.fonts,
            if open {
                "Hide dependency map"
            } else {
                "Show dependency map"
            },
            PanelAction::ToggleManualDetails(recipe.id, ManualDetails::Map),
            ButtonTone::Utility,
            false,
        );
        manual_control_icon(pane, map, self.icons, BookIcon::Dependency, BOOK_ACCENT);
        pane.commands().entity(map).insert(Node {
            justify_content: JustifyContent::Start,
            ..manual_button_node()
        });
        if open {
            pane.spawn(reference::words(
                self.fonts,
                "Inputs feed into the product on the right.",
                16.0,
                TEXT_SECONDARY,
                false,
            ));
            pane.spawn(self.scrolls.pane(
                ManualPane::Map(recipe.id),
                Node {
                    flex_shrink: 0.0,
                    padding: UiRect::vertical(px(6)),
                    overflow: Overflow::scroll_x(),
                    ..default()
                },
            ))
            .with_children(|tree| {
                tree_branch(
                    tree,
                    self.db,
                    self.knowledge,
                    &self.progress,
                    &self.view.tree_open,
                    TreeStep::Root(recipe),
                    0,
                    0,
                    &mut HashSet::new(),
                    self.icons,
                );
            });
        }
    }

    fn effects(
        &self,
        pane: &mut ChildSpawnerCommands,
        recipe: ReactionId,
        product: &chem_sim::Reagent,
    ) {
        let open = self.view.open_recipe == Some(recipe) && self.view.manual.effects_open;
        let details = manual_button(
            pane,
            self.fonts,
            if open {
                "Hide effects and properties"
            } else {
                "Show effects and properties"
            },
            PanelAction::ToggleManualDetails(recipe, ManualDetails::Effects),
            ButtonTone::Utility,
            false,
        );
        manual_control_icon(pane, details, self.icons, BookIcon::Status, BOOK_ACCENT);
        pane.commands().entity(details).insert(Node {
            justify_content: JustifyContent::Start,
            ..manual_button_node()
        });
        if !open {
            return;
        }
        let properties = product.material.description();
        if !properties.is_empty() {
            pane.spawn(reference::words(
                self.fonts,
                properties,
                16.0,
                TEXT_SECONDARY,
                false,
            ));
        }
        if crate::knowledge::mastery::candidate(self.db, product.id) {
            let mastery = &self.knowledge.mastery;
            pane.spawn(reference::words(
                self.fonts,
                if mastery.is_mastered(&product.key) {
                    "Ingredient mastered".into()
                } else {
                    format!(
                        "Ingredient mastery · {}/3 downstream batches",
                        mastery.progress(&product.key)
                    )
                },
                16.0,
                GOOD_TEXT,
                false,
            ));
        }
        for (department, use_case) in stocked_by(product) {
            pane.spawn(reference::words(
                self.fonts,
                format!("{} stock · {use_case}", department.label()),
                16.0,
                TEXT_SECONDARY,
                false,
            ));
        }
        effects_dashboard(pane, product, self.icons);
    }

    fn study(&self, pane: &mut ChildSpawnerCommands, recipe: &Reaction, state: RecipeState) {
        pane.spawn(reference::words(
            self.fonts,
            state.explanation(),
            17.0,
            TEXT,
            false,
        ));
        pane.spawn(reference::words(
            self.fonts,
            recipe_complexity_line(recipe),
            16.0,
            BOOK_ACCENT,
            false,
        ));
        let hints = self.knowledge.visible_hints(self.db, recipe.id);
        if !hints.is_empty() {
            pane.spawn(reference::words(
                self.fonts,
                "Research hints",
                18.0,
                TEXT,
                true,
            ));
            for hint in hints {
                pane.spawn(reference::words(self.fonts, hint, 16.0, TEXT, false));
            }
        }
        let points = self.knowledge.research_points;
        pane.spawn(reference::words(
            self.fonts,
            format!("{points} research available"),
            16.0,
            TEXT_SECONDARY,
            false,
        ));
        if self.knowledge.hint_available(self.db, recipe.id) {
            if points >= HINT_COST {
                pane.spawn(manual_row()).with_children(|row| {
                    manual_button(
                        row,
                        self.fonts,
                        format!("Reveal hint · {HINT_COST} research"),
                        PanelAction::BuyHint(recipe.id),
                        ButtonTone::Primary,
                        false,
                    );
                });
            } else {
                pane.spawn(reference::words(
                    self.fonts,
                    format!("{HINT_COST} research required to reveal a hint."),
                    16.0,
                    TEXT_SECONDARY,
                    false,
                ));
            }
        }
    }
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
            card.spawn(manual_row()).with_children(|facts| {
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
