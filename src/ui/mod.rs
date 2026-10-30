//! Machine control panels.
//!
//! Panels are pure presentation. Every button carries a [`PanelAction`] which
//! one system turns into a message; nothing here mutates a solution.
//!
//! The whole panel is rebuilt whenever the state it shows changes, rather than
//! patching individual nodes. At this size that is far simpler to keep correct,
//! and it only happens on user action.

use std::collections::{HashSet, VecDeque};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use chem_sim::{Category, ChemFamily, DamageKind, Kelvin, ReactionId, ReagentId, Units};

use crate::arc::{ArcScript, Campaign, Reveal};
use crate::audio::{PlaySfx, Sfx};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::containers::{
    CarrySlot, Container, ContainerKind, Hand, InSlot, InSlotB, InSlotC, InventorySlot, Stored,
    BACKPACK_SLOTS,
};
use crate::crew::CrewMember;
use crate::interaction::{leave_machine, Interactable, InteractionMode, LeaveMachineRequested};
use crate::knowledge::{
    product_name, reaction_categories, BuyHintRequested, Knowledge, RecipeDiscovered,
    UnlockAllRequested, UpgradeDispenserRequested, DISPENSE_PURITY, HINT_COST,
};
use crate::machines::{
    slotted_container, slotted_container_b, slotted_container_c, stored_in, AdjustPhRequested,
    AgitateDirection, AgitateRequested, AgitationRun, AnalyzeRequested, Buffer, BufferDirection,
    BufferTransferRequested, DispenseAmount, DispenseRequested, EjectRequested, EmptyRequested,
    GrindRequested, Hopper, HplcReport, LoadRequested, Machine, MachineKind, MachineSlot,
    PackageRequested, PurifyRequested, SetHeaterPower, SetTargetTemperature, TakeRequested,
    Thermostat, LOCKER_CAPACITY, TEMPERATURE_MAX, TEMPERATURE_MIN,
};
use crate::orders::{Department, DevelopmentOrder, GlasswarePackId, Order, Shift, StationData};
use crate::player::LocalPlayer;
use crate::produce::{ProduceCatalog, ProduceId};
use crate::radio::{RadioChannel, RadioEntry, RadioLog, RadioPriority, RadioTone};
use crate::shift::{
    can_call_it, shift_report, CallItAShift, CareerStage, ConditionChange, NpcRequisitionKind,
    NpcRequisitionRequested, OpenUpAgain, RequisitionKind, RequisitionRequested, ShiftReport,
    ToggleAcceptingOrders, AXE_COST, BATON_COST, CHEMICAL_JET_COST, OVERCLOCK_COST,
    PRESSURE_SPRAYER_COST, STAFF_COST, SYRINGE_GUN_COST, WATER_GUN_COST, WRENCH_COST,
};
use crate::social::{
    resident_department, ConversationHistory, FavorOutcome, PersonalHistory, PublicRelationship,
    RelationshipTier,
};
use crate::AppState;

mod book;
mod bookmarks;
pub(crate) mod crew_directory;
pub(crate) mod cult;
#[cfg(test)]
pub(crate) mod design_preview;
pub(crate) mod icons;
mod medical;
pub(crate) mod mixing;

#[cfg(debug_assertions)]
pub(crate) fn show_medical_playtest_status(world: &mut World, player: Entity) {
    world.resource_mut::<SocialView>().department = Department::Medical;
    world.resource_mut::<SocialView>().resident = None;
    world.entity_mut(player).insert(InteractionMode::Social {
        machine: None,
        return_to_book: false,
    });
}
pub(crate) mod projected;
mod shop;
mod tooltip;

use accesskit::Role;
use book::{ProfileCoverage, RecipePresentation};
pub(crate) use bookmarks::MenusTab;
use crew_directory::spawn_social_directory;
pub(crate) use icons::{icon_image, BookIcon, BookIconAssets};
use shop::{ShopTab, ShopView};
use tooltip::{accessibility_label, TooltipSource, TooltipState};

/// How many orders the queue can show at once.
///
/// One row per department: each sends one person per shortage, and a queue
/// shorter than that hides the order that is about to expire, which is the
/// one the player most needs. `the_order_queue_has_a_slot_for_every_concurrent_order`
/// holds the two together.
pub(crate) const ORDER_SLOTS: usize = 7;
/// Feed lines allowed to wait for a slot before the oldest is counted missed.
const RADIO_PENDING_CAPACITY: usize = 6;
/// Routine and ambient radio lines on screen at once, bottom-left. More than
/// one so a burst drains in parallel; few enough to stay out of the room.
const RADIO_FEED_SLOTS: usize = 3;

// Shared with the main menu, so the first screen the player sees and every
// panel afterwards are visibly the same game.
pub(crate) const PANEL_BG: Color = Color::srgba(0.07, 0.08, 0.10, 0.97);
pub(crate) const SECTION_BG: Color = Color::srgba(0.12, 0.13, 0.16, 0.9);
pub(crate) const TEXT: Color = Color::srgb(0.88, 0.90, 0.94);
pub(crate) const TEXT_DIM: Color = Color::srgb(0.55, 0.59, 0.66);
/// Body copy on inset cards, brighter than secondary instrument captions.
pub(crate) const TEXT_SECONDARY: Color = Color::srgb(0.74, 0.79, 0.86);
pub(crate) const INSET_BG: Color = Color::srgb(0.055, 0.07, 0.095);
/// A failed connection attempt, shown on the mode screen after a bounce back
/// from `AppState::Connecting` - the one place in the menu that needs to say
/// something went wrong out loud rather than staying silent.
pub(crate) const ERROR_TEXT: Color = Color::srgb(0.85, 0.35, 0.35);
/// The counterpart to [`ERROR_TEXT`], for the one notice on the standing board
/// that can carry good news: an arc that ended with the station still standing.
pub(crate) const GOOD_TEXT: Color = Color::srgb(0.45, 0.80, 0.50);
/// Whatever the player wrote on a bottle themselves - see [`crate::labels`].
///
/// Its own colour, and warmer than anything the readouts use, because a label
/// is the one piece of text in this UI the *game* did not write. Every number
/// beside it is measured; this is a claim, and it needs to look like one.
pub(crate) const LABEL_INK: Color = Color::srgb(0.92, 0.82, 0.55);
pub(crate) const BUTTON_IDLE: Color = Color::srgb(0.20, 0.23, 0.29);
const BUTTON_HOVER: Color = Color::srgb(0.28, 0.33, 0.41);
const BUTTON_BORDER: Color = Color::srgb(0.42, 0.49, 0.60);
/// The "this is the one that is currently set" tint, shared by the dispense
/// amount row, the book's open tab and the settings screen's presets.
///
/// Darker than it looks like it should be: at the lighter blue this used to be,
/// `TEXT` on top of it only hit 4.10:1 contrast, under the 4.5:1 WCAG AA floor
/// for normal-size text. This value keeps it reading as "the blue one" next to
/// `BUTTON_HOVER`/`BUTTON_IDLE` while landing at 7.78:1.
pub(crate) const BUTTON_ACTIVE: Color = Color::srgb(0.10, 0.28, 0.40);
const BUTTON_ACTIVE_HOVER: Color = Color::srgb(0.12, 0.37, 0.52);
const BUTTON_ACTIVE_BORDER: Color = Color::srgb(0.30, 0.72, 0.92);
const BUTTON_PRIMARY: Color = Color::srgb(0.06, 0.31, 0.46);
const BUTTON_PRIMARY_HOVER: Color = Color::srgb(0.09, 0.40, 0.57);
const BUTTON_UTILITY: Color = Color::srgb(0.13, 0.16, 0.21);
const BUTTON_UTILITY_HOVER: Color = Color::srgb(0.20, 0.24, 0.31);
const BUTTON_UTILITY_BORDER: Color = Color::srgb(0.34, 0.41, 0.51);
const BUTTON_TOGGLE: Color = Color::srgb(0.10, 0.33, 0.21);
const BUTTON_TOGGLE_HOVER: Color = Color::srgb(0.13, 0.43, 0.27);
const BUTTON_TOGGLE_BORDER: Color = Color::srgb(0.42, 0.78, 0.50);
const BUTTON_CAUTION: Color = Color::srgb(0.34, 0.15, 0.16);
const BUTTON_CAUTION_HOVER: Color = Color::srgb(0.46, 0.20, 0.20);
const BUTTON_CAUTION_BORDER: Color = Color::srgb(0.85, 0.39, 0.36);
const BUTTON_DISABLED: Color = Color::srgb(0.10, 0.11, 0.14);
const BUTTON_DISABLED_BORDER: Color = Color::srgb(0.22, 0.24, 0.29);

/// Low-alpha tint pair for a "pay attention" callout box (a safety warning),
/// built from [`ERROR_TEXT`] so the tint and the icon/border read as the same
/// color family without the body text itself needing to turn red.
pub(crate) const WARNING_BG: Color = Color::srgba(0.85, 0.35, 0.35, 0.12);
pub(crate) const WARNING_BORDER: Color = Color::srgba(0.85, 0.35, 0.35, 0.5);
/// The same shape as [`WARNING_BG`]/[`WARNING_BORDER`], tinted toward
/// [`BOOK_ACCENT`]-family blue instead, for a "worth trying" callout rather
/// than a caution.
pub(crate) const TIP_BG: Color = Color::srgba(0.34, 0.66, 0.82, 0.12);
pub(crate) const TIP_BORDER: Color = Color::srgba(0.34, 0.66, 0.82, 0.5);

/// Each recipe heading's own hue, so a page, a card and a sidebar tab can be
/// told apart by colour before anyone reads them. Saturated enough to carry an
/// icon on `BUTTON_IDLE`; never used for body text.
pub(crate) fn category_color(category: Option<Category>) -> Color {
    match category {
        None => BOOK_ACCENT,
        Some(Category::Trauma) => Color::srgb(0.95, 0.38, 0.36),
        Some(Category::Burns) => Color::srgb(0.98, 0.58, 0.24),
        Some(Category::Antitoxins) => Color::srgb(0.36, 0.86, 0.52),
        Some(Category::Airloss) => Color::srgb(0.42, 0.70, 0.98),
        Some(Category::Radiation) => Color::srgb(0.78, 0.94, 0.30),
        Some(Category::Stimulants) => Color::srgb(0.98, 0.52, 0.80),
        Some(Category::Poisons) => Color::srgb(0.68, 0.50, 0.96),
        Some(Category::Pyrotechnics) => Color::srgb(1.00, 0.76, 0.26),
        Some(Category::Precursors) => Color::srgb(0.80, 0.68, 0.52),
        Some(Category::Utility) => Color::srgb(0.46, 0.84, 0.86),
        Some(Category::Illicit) => Color::srgb(0.94, 0.26, 0.50),
    }
}

/// A heading's hue faded toward `TEXT_DIM`: still recognisable as that heading
/// on an unselected tab, without every tab shouting at once.
fn category_color_muted(category: Option<Category>) -> Color {
    category_color(category).mix(&TEXT_DIM, 0.45)
}

/// Each workstation's identity colour: its panel frame, and the "Workstation"
/// chip in the book, so a recipe card's chip and the machine it names match.
pub(crate) fn machine_accent(kind: MachineKind) -> Color {
    match kind {
        MachineKind::ChemMaster5000 => Color::srgb(0.30, 0.78, 0.86),
        MachineKind::MixingChamber => Color::srgb(0.66, 0.52, 0.96),
        MachineKind::ReactionChamber => Color::srgb(0.98, 0.54, 0.28),
        MachineKind::Grinder => Color::srgb(0.88, 0.74, 0.36),
        MachineKind::Analyzer => Color::srgb(0.30, 0.86, 0.58),
        MachineKind::DeliveryWindow => Color::srgb(0.96, 0.80, 0.36),
        MachineKind::StandingBoard => Color::srgb(0.40, 0.66, 0.98),
        MachineKind::Locker => Color::srgb(0.62, 0.70, 0.80),
        MachineKind::MedicalSupplyIntake => Color::srgb(0.38, 0.80, 0.69),
        MachineKind::Mailbox => Color::srgb(0.90, 0.58, 0.38),
    }
}

/// A section title inside a machine panel: the machine's accent, pulled a
/// quarter of the way toward `TEXT` so a 12pt caption still reads cleanly.
pub(crate) fn section_title_color(kind: MachineKind) -> Color {
    machine_accent(kind).mix(&TEXT, 0.25)
}

/// Border, glow and top-down wash for a full panel frame, all in one accent.
/// Bake the wash into an opaque base: a transparent gradient lets the world
/// and HUD text show through, even when the frame has a `BackgroundColor`.
pub(crate) fn shell_chrome(accent: Color) -> impl Bundle {
    (
        BorderColor::all(accent.mix(&PANEL_BG, 0.35)),
        BoxShadow(vec![
            ShadowStyle {
                color: Color::BLACK.with_alpha(0.55),
                x_offset: px(0),
                y_offset: px(10),
                spread_radius: px(2),
                blur_radius: px(28),
            },
            ShadowStyle {
                color: accent.with_alpha(0.16),
                x_offset: px(0),
                y_offset: px(0),
                spread_radius: px(1),
                blur_radius: px(18),
            },
        ]),
        BackgroundGradient::from(LinearGradient::to_bottom(vec![
            ColorStop::percent(
                PANEL_BG.with_alpha(1.0).mix(&accent.with_alpha(1.0), 0.11),
                0,
            ),
            ColorStop::percent(PANEL_BG.with_alpha(1.0), 32),
        ])),
    )
}

/// A thin rule under a panel title that fades from the accent to nothing.
pub(crate) fn accent_rule(accent: Color) -> impl Bundle {
    (
        Node {
            width: percent(100),
            height: px(2),
            flex_shrink: 0.0,
            border_radius: BorderRadius::all(px(1)),
            ..default()
        },
        BackgroundGradient::from(LinearGradient::to_right(vec![
            ColorStop::auto(accent),
            ColorStop::auto(accent.with_alpha(0.25)),
            ColorStop::auto(accent.with_alpha(0.0)),
        ])),
        Pickable::IGNORE,
    )
}

/// Named type scale, so a call site picks a size that means something instead
/// of a bare float. Not retrofitted across every existing `label()` call in
/// this file (that's a purely mechanical follow-up); used for new/changed
/// call sites going forward, starting with the ones fixed alongside it.
pub(crate) const FONT_SIZE_HEADING: f32 = 22.0;
pub(crate) const FONT_SIZE_TITLE: f32 = 17.0;
pub(crate) const FONT_SIZE_BODY: f32 = 16.0;
pub(crate) const FONT_SIZE_LABEL: f32 = 14.0;
pub(crate) const FONT_SIZE_CAPTION: f32 = 13.0;
pub(crate) const FONT_SIZE_LABEL_SMALL: f32 = 12.0;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        cult::register(app);
        app.add_systems(
            OnEnter(AppState::Playing),
            (
                spawn_order_queue,
                reset_radio_dispatch,
                spawn_vitals_panel,
                spawn_hotbar,
                spawn_room_label,
                bookmarks::spawn_bookmarks,
                reset_social_view,
            ),
        )
        .add_systems(
            Update,
            (
                (crew_directory::capture_state, handle_panel_clicks).chain(),
                drag_thermostat_slider,
                step_thermostat_slider,
                button_feedback,
                // Before `sync_panel`: it reads `BookmarkFlight` to decide
                // whether the screen a tab is turning into may draw yet, and a
                // frame-stale answer there shows the panel one frame early.
                (
                    bookmarks::click_bookmarks,
                    bookmarks::update_bookmark_keys,
                    bookmarks::animate_bookmarks,
                ),
                (
                    sync_panel,
                    restore_panel_scroll,
                    crew_directory::restore_state,
                    tick_hold_buttons,
                )
                    .chain(),
                // After the spawn, so a panel drawn this frame takes its first
                // entrance step now rather than flashing at full size for one
                // frame - the same reason `sync_thermostat_slider` sits here.
                bookmarks::animate_panel_entrance,
                finish_radio_auto_scroll,
                // After the rebuild, so a track drawn this frame has its fill
                // patched in this frame rather than sitting one frame stale -
                // the same ordering `settings::sync_sliders` uses and for the
                // same reason.
                sync_thermostat_slider,
                (
                    animate_beaker_previews,
                    update_beaker_tips,
                    mixing::update_live_readouts,
                    update_reward_bars,
                ),
                update_phase_banner,
                (update_order_queue, update_ai_request_slot, fit_order_queue).chain(),
                (update_vitals_panel, update_hotbar, update_room_label),
                (
                    toggle_radio_log,
                    update_radio_dispatch,
                    animate_radio_dispatch,
                    draw_radio_log,
                )
                    .chain(),
                scroll_active_pane,
                announce_discoveries,
                announce_accepting_toggle,
                (announce_mailbox_full, show_toasts, expire_toasts).chain(),
                tooltip::update_tooltips,
            )
                .chain()
                .run_if(in_state(AppState::Playing)),
        )
        // Reuses the one scroll idiom above for the main menu's own
        // Settings/Controls/Credits screens and the legal gates that precede
        // them - see `ScrollPane`'s doc comment. A separate registration rather
        // than widening the chain above's `run_if`: everything else in that
        // chain is Playing-only gameplay presentation with no business running
        // in the menu at all.
        .add_systems(
            Update,
            scroll_active_pane.run_if(crate::legal::in_menu_like_state),
        )
        // The bundled bitmap font intentionally has a compact glyph set.
        // Normalize presentation text after every state-specific UI system so
        // authored prose and live readouts cannot render missing-glyph boxes.
        .add_systems(Last, normalize_changed_ui_text)
        .init_resource::<BookView>()
        .init_resource::<BookIconAssets>()
        .init_resource::<TooltipState>()
        .init_resource::<mixing::PackagingDraft>()
        .init_resource::<mixing::AmountDraft>()
        .init_resource::<mixing::TransferTargets>()
        .add_systems(
            Update,
            mixing::type_label
                .before(crate::inspection::input)
                .before(crate::interaction::panel_input)
                .before(handle_panel_clicks)
                .run_if(in_state(AppState::Playing)),
        )
        .init_resource::<HplcView>()
        .init_resource::<SocialView>()
        .init_resource::<crew_directory::DirectoryState>()
        .init_resource::<ShopView>()
        .init_resource::<LastPanel>()
        .init_resource::<CarriedScroll>()
        .init_resource::<LastSignState>()
        .init_resource::<ThermostatDrag>()
        .init_resource::<EmptyHold>()
        .init_resource::<RadioDispatchQueue>()
        .init_resource::<RadioLogOpen>()
        .add_message::<ShowToast>();
    }
}

/// Root of the currently open panel.
#[derive(Component)]
struct PanelRoot;

/// Marks the currently chosen option in a group of buttons.
///
/// `pub(crate)` only because it is part of `button_feedback`'s query, which the
/// menu runs too; nothing outside this module adds it.
#[derive(Component)]
pub(crate) struct Selected;

/// A button-shaped drag surface whose authored background is meaningful.
/// Generic hover/pressed feedback must not repaint the entire slider track.
#[derive(Component)]
pub(crate) struct PreserveButtonBackground;

/// Visual role for a shared UI control. Machine panels reuse a small number of
/// interaction shapes, so their colour and feedback should communicate what a
/// control *means* before the player has read every label.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ButtonTone {
    /// One option in a set: dispense amount, reagent, package, or table row.
    #[default]
    Choice,
    /// Advances the machine's main workflow: analyze, agitate, grind, package.
    Primary,
    /// Leaves or rearranges the workflow without changing the chemistry.
    Utility,
    /// A currently-enabled persistent state such as chamber power.
    ToggleOn,
    /// Irreversible or easy-to-misclick actions such as emptying a vessel.
    Caution,
    /// Visible for discoverability, but not currently actionable.
    Disabled,
}

/// What a button does when clicked.
///
/// Crate-visible so the training walkthrough can find and watch the controls
/// it points at. The variants it matches carry only crate-public types; the
/// book and shop tabs some others carry stay private to this module.
#[derive(Component, Clone)]
#[allow(private_interfaces)]
pub(crate) enum PanelAction {
    SetAmount(Units),
    Dispense(ReagentId),
    /// Acidic (`true`) or basic buffer on the beaker in this slot.
    AdjustPh(MachineSlot, bool),
    UnlockAll,
    /// Which physical vessel to act on: mixers expose A/B and delivery
    /// windows expose all three tray positions.
    Eject(MachineSlot),
    /// Load (or swap in) whichever hand/pack slot is picked up in the panel's
    /// carried footer.
    LoadSlot(MachineSlot),
    /// Take one named item out of the open locker. Carries the item because a
    /// locker holds many, unlike every slot in the lab, which holds one.
    Take(Entity),
    Empty(MachineSlot),
    ToBuffer(ReagentId, Units, MachineSlot),
    ToContainer(ReagentId, Units, MachineSlot),
    /// Mixing Chamber only: from this beaker into the other one.
    ToOtherBeaker(ReagentId, Units, MachineSlot),
    Agitate(AgitateDirection),
    Package(ContainerKind),
    FinishPackage,
    DonateMedicalMedicine,
    /// Hear a visitor's request through the delivery window being worked.
    HearRequest(Entity, u64),
    FocusPackageLabel,
    /// Start typing a custom transfer amount - see [`mixing::AmountDraft`].
    FocusAmount,
    /// Mixing Chamber: where this side's transfer buttons pour (`C` is the
    /// chamber) - see [`mixing::TransferTargets`].
    SetTransferTarget(MachineSlot, MachineSlot),
    PrintReport(u64),
    Analyze,
    /// Locally highlights a band in the analyzer. The actual separation is
    /// still requested by [`PanelAction::Purify`]'s single Start button.
    SelectHplc(ReagentId),
    Purify(ReagentId),
    Grind {
        all: bool,
    },
    TogglePower,
    BuyHint(ReactionId),
    UpgradeDispenser,
    ShowCategory(BookSection),
    /// Focus an accepted order in the manual, or unfocus it if it already is.
    FocusOrder(Entity),
    ShowBookTab(BookTab),
    /// Click a carry slot: picks it up if nothing is picked up, otherwise
    /// moves what is picked up into it. Clicking the picked-up slot again puts
    /// it back down, so there is always a way out without moving anything.
    ///
    /// The flag is whether the slot had something in it when the cell was
    /// drawn, so that clicking an empty slot with nothing selected does
    /// nothing rather than arming a move that cannot go anywhere.
    CarrySlotClicked(CarrySlot, bool),
    ShowBookFilter(BookFilter),
    SetBookPage(usize),
    OpenRecipe(ReactionId),
    CloseRecipe,
    /// Open or close a made ingredient's recipe in the tree screen, by its
    /// place in the tree - see [`BookView::tree_open`].
    ToggleTreeNode(u64),
    /// Prop a recipe up on the machine reference rail. Distinct from
    /// [`PanelAction::OpenRecipe`] so that picking one beside the machine does
    /// not also navigate the book to that recipe's tree screen.
    ShowRailRecipe(ReactionId),
    CloseRailRecipe,
    /// Browse a heading on the rail. Distinct from
    /// [`PanelAction::ShowCategory`], which also clears the book's open recipe
    /// and would drop whatever the chemist has propped up.
    ShowRailCategory(Option<Category>),
    /// The rail's way into the full manual. The same toggle as the book key,
    /// so the machine claim survives and closing the book returns here.
    OpenBook,
    CloseBook,
    ToggleAcceptingOrders,
    CallItAShift,
    OpenUpAgain,
    Requisition(RequisitionKind),
    NpcPack(NpcRequisitionKind),
    /// Buy one authored underworld offer, by index.
    Underworld(u32),
    ShowShopTab(ShopTab),
    ShowSocialDepartment(Department),
    SelectSocialResident(String),
    CloseSocialResident,
    /// Answer a live illicit approach from this crew member.
    ///
    /// Carries the requester's name and the chosen response. The response is
    /// re-validated against the authored terms on the way through — the UI only
    /// ever builds buttons from `LiveApproaches::options_for`, but a stale
    /// button from a previous frame must not be able to commit a deal the
    /// requester never offered.
    AnswerApproach(String, crate::utility_ai::DealResponse),
    CloseSocial,
    Close,
}

/// Local navigation inside the social directory. The relationships and heard
/// lines are save data; which department and person this player is currently
/// looking at are only presentation.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub(crate) struct SocialView {
    department: Department,
    resident: Option<String>,
    compact: bool,
}

impl Default for SocialView {
    fn default() -> Self {
        Self {
            department: Department::Medical,
            resident: None,
            compact: false,
        }
    }
}

pub(crate) fn visible_order_department(world: &World) -> Option<Department> {
    world
        .get_resource::<SocialView>()
        .map(|view| view.department)
}

pub(crate) fn dismiss_social_popup(view: Option<&mut SocialView>) -> bool {
    view.is_some_and(|view| view.resident.take().is_some())
}

fn reset_social_view(
    mut view: ResMut<SocialView>,
    mut directory: ResMut<crew_directory::DirectoryState>,
) {
    *view = SocialView::default();
    *directory = default();
}

/// Which of the manual's two halves is open.
///
/// The book is the one screen a chemist already opens constantly, so the
/// backpack lives in it rather than behind a key of its own. Presentation
/// state, like [`BookFilter`]: neither replicated nor saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BookTab {
    #[default]
    Recipes,
    Backpack,
}

impl BookTab {
    const ALL: [Self; 2] = [Self::Recipes, Self::Backpack];

    fn label(self) -> &'static str {
        match self {
            Self::Recipes => "Recipes",
            Self::Backpack => "Backpack",
        }
    }

    fn icon(self) -> BookIcon {
        match self {
            Self::Recipes => BookIcon::Book,
            Self::Backpack => BookIcon::Inputs,
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Self::Recipes => "Every recorded and discoverable method in the manual.",
            Self::Backpack => {
                "What you are carrying. Move things between your hands and your pack."
            }
        }
    }
}

/// Which heading the reference book is open at. `None` is the "All" tab.
///
/// Local presentation state: it is neither replicated nor saved, because which
/// page a chemist happens to have open is nobody else's business and is not
/// worth a line in `save.ron`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BookFilter {
    #[default]
    All,
    Recorded,
    Ready,
    Frontier,
    Locked,
}

impl BookFilter {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Recorded,
        Self::Ready,
        Self::Frontier,
        Self::Locked,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Recorded => "Recorded",
            Self::Ready => "Ready",
            Self::Frontier => "Frontier",
            Self::Locked => "Locked",
        }
    }

    fn icon(self) -> BookIcon {
        match self {
            Self::All => BookIcon::All,
            Self::Recorded => BookIcon::Recorded,
            Self::Ready => BookIcon::Ready,
            Self::Frontier => BookIcon::Frontier,
            Self::Locked => BookIcon::Locked,
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Self::All => "Every method in the selected chemistry category.",
            Self::Recorded => "The complete formula and handling record is in your notebook.",
            Self::Ready => "Every required material is obtainable with your current knowledge.",
            Self::Frontier => "One nearby precursor discovery will bring this within reach.",
            Self::Locked => "The dependency chain has not reached your research frontier.",
        }
    }
}

/// How close a recipe is to being usable. This is deliberately based on the
/// player's actual notebook and obtainable reagents, not on an authored tier:
/// when they discover a precursor, its downstream methods move forward too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RecipeState {
    Recorded,
    Ready,
    Frontier,
    Locked,
}

impl RecipeState {
    fn label(self) -> &'static str {
        match self {
            Self::Recorded => "RECORDED",
            Self::Ready => "READY TO STUDY",
            Self::Frontier => "ON THE FRONTIER",
            Self::Locked => "LOCKED",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Recorded => GOOD_TEXT,
            Self::Ready => Color::srgb(0.42, 0.76, 0.94),
            Self::Frontier => Color::srgb(0.90, 0.72, 0.34),
            Self::Locked => TEXT_DIM,
        }
    }

    fn icon(self) -> BookIcon {
        match self {
            Self::Recorded => BookIcon::Recorded,
            Self::Ready => BookIcon::Ready,
            Self::Frontier => BookIcon::Frontier,
            Self::Locked => BookIcon::Locked,
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Self::Recorded => {
                "Complete method recorded. Formula, process and handling data are available."
            }
            Self::Ready => {
                "All inputs can be obtained now. Experiment or spend research to reveal the method."
            }
            Self::Frontier => "Discover one nearby precursor to bring this method within reach.",
            Self::Locked => "This method remains beyond the current dependency frontier.",
        }
    }
}

/// A sidebar heading: one of the treatment categories, or one of the two that
/// file by pH instead, so a chemist after "something acidic" need not search
/// headings that say nothing about acidity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BookSection {
    #[default]
    All,
    Heading(Category),
    Acids,
    Bases,
}

impl From<Option<Category>> for BookSection {
    fn from(category: Option<Category>) -> Self {
        category.map_or(Self::All, Self::Heading)
    }
}

impl BookSection {
    /// "All" first, and it is what a fresh book opens on.
    fn sidebar() -> impl Iterator<Item = Self> {
        std::iter::once(Self::All)
            .chain(Category::ALL.map(Self::Heading))
            .chain([Self::Acids, Self::Bases])
    }

    fn category(self) -> Option<Category> {
        match self {
            Self::Heading(category) => Some(category),
            Self::All | Self::Acids | Self::Bases => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::All => "All recipes",
            Self::Heading(category) => category.label(),
            Self::Acids => "Acids",
            Self::Bases => "Bases",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Self::All => "Every recorded and discoverable method in the manual.",
            Self::Heading(category) => category.blurb(),
            Self::Acids => "Methods whose product sits at pH 4 or below.",
            Self::Bases => "Methods whose product sits at pH 10 or above.",
        }
    }

    /// Whether a method is filed here. Acids and Bases go by the product's
    /// own pH, the same lines a filter wash is judged against.
    fn holds(self, db: &ChemDb, reaction: &chem_sim::Reaction) -> bool {
        let ph = || {
            reaction
                .products
                .first()
                .map_or(7.0, |(id, _)| db.reagents.get(*id).ph)
        };
        match self {
            Self::All => true,
            Self::Heading(category) => reaction_categories(db, reaction.id).contains(&category),
            Self::Acids => ph() <= chem_sim::ACID_PH,
            Self::Bases => ph() >= chem_sim::BASE_PH,
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Acids => Color::srgb(1.00, 0.36, 0.20),
            Self::Bases => Color::srgb(0.40, 0.46, 1.00),
            Self::All | Self::Heading(_) => category_color(self.category()),
        }
    }

    fn muted(self) -> Color {
        self.color().mix(&TEXT_DIM, 0.45)
    }

    fn icon(self) -> BookIcon {
        match self {
            Self::Acids | Self::Bases => BookIcon::Ph,
            Self::All | Self::Heading(_) => BookIcon::category(self.category()),
        }
    }
}

/// An accepted order, as the manual's order strip shows it.
struct BookOrder {
    entity: Entity,
    label: String,
    wanted: crate::orders::Wanted,
    /// What a clean delivery of a potency-1 medicine would move standing by
    /// right now. Falls as the requester waits, so it is in the panel
    /// signature: the glow recolours when a tier is lost.
    success_base: i32,
}

impl BookOrder {
    /// The tier a clean, full batch of `product` would earn for this order
    /// now, or `None` if the order would not take it. The same standing
    /// `orders::predict` gives a perfect beaker, so the glow and the bar
    /// under the beaker agree.
    fn tier_for(&self, db: &ChemDb, product: ReagentId) -> Option<Medal> {
        self.wanted.accepts(db, product).then(|| {
            let potency = db.reagents.get(product).potency;
            Medal::of(&crate::orders::Prediction {
                outcome: crate::orders::Outcome::Success,
                standing: self.success_base + potency.saturating_sub(1) as i32,
                credits: 0,
            })
        })
    }

    /// [`Self::tier_for`] a method's product.
    fn tier_of(&self, db: &ChemDb, reaction: &chem_sim::Reaction) -> Option<Medal> {
        reaction
            .products
            .first()
            .and_then(|(product, _)| self.tier_for(db, *product))
    }
}

/// The accent for focused orders and gold reward matches.
const ORDER_ACCENT: Color = Color::srgb(1.00, 0.80, 0.30);

/// The bar under a beaker preview: what handing this beaker in right now
/// would earn, for the focused order or else the first one it suits, in the
/// tier's colour with the reward written on it. Plain red with nothing on it
/// when the counter would refuse it. A feel, not a rule - the tier is only
/// the colour of `orders::predict`'s standing.
#[derive(Component)]
struct RewardBar(Entity);

#[derive(Component)]
struct RewardBarText;

/// Ordered worst to best, so the book can sort the best rewards first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Medal {
    Refused,
    Bronze,
    Silver,
    Gold,
}

impl Medal {
    fn of(prediction: &crate::orders::Prediction) -> Self {
        if !prediction.outcome.is_good() {
            return Self::Refused;
        }
        match prediction.standing {
            ..=1 => Self::Bronze,
            2..=3 => Self::Silver,
            _ => Self::Gold,
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Refused => Color::srgb(0.78, 0.22, 0.20),
            Self::Bronze => Color::srgb(0.80, 0.50, 0.25),
            Self::Silver => Color::srgb(0.80, 0.83, 0.88),
            Self::Gold => ORDER_ACCENT,
        }
    }

    /// The chip behind it: the book's inset, tinted. A refusal is tinted
    /// hard enough to read as red with nothing written on it.
    fn fill(self) -> Color {
        let tint = if self == Self::Refused { 0.45 } else { 0.14 };
        BOOK_INSET.mix(&self.color(), tint)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Refused => "Not accepted",
            Self::Bronze => "Bronze",
            Self::Silver => "Silver",
            Self::Gold => "Gold",
        }
    }
}

/// The bar's hover text: the reward, or what stands in the way of one.
fn medal_reason(
    order: &Order,
    prediction: &crate::orders::Prediction,
    solution: &chem_sim::Solution,
) -> String {
    use crate::orders::Outcome;
    let ph = solution.ph();
    match prediction.outcome {
        Outcome::Success => format!(
            "{:+} standing, {} cr owed.",
            prediction.standing, prediction.credits
        ),
        Outcome::Wrong => match order.remedy {
            Some(crate::orders::Remedy::Wash(residue)) if !residue.ph_ok(ph) => {
                format!("Wants {}. This is at pH {ph:.1}.", residue.wants())
            }
            _ => "Nothing in it is what this order wants.".into(),
        },
        Outcome::Short => format!("Not enough of it: the order is for {}.", order.amount),
        Outcome::Impure => "Something else is mixed in with it.".into(),
        Outcome::Overdose => "Too strong for a single dose.".into(),
        Outcome::Expired => "The order has run out.".into(),
    }
}

/// Repaints every [`RewardBar`] from its beaker (or the Mixing Chamber's own
/// vessel) and the accepted orders.
#[allow(clippy::too_many_arguments)]
fn update_reward_bars(
    db: Res<ChemDb>,
    book: Res<BookView>,
    containers: Query<&Container>,
    buffers: Query<&Buffer>,
    orders: Query<(Entity, &CrewMember, &Order), With<crate::order_intake::AcceptedOrder>>,
    mut bars: Query<(
        &RewardBar,
        &Children,
        &mut Visibility,
        &mut BackgroundColor,
        &mut BorderColor,
        &mut TooltipSource,
    )>,
    mut texts: Query<(&mut Text, &mut TextColor), With<RewardBarText>>,
    // ponytail: built once per session; a hot-reloaded reaction table keeps
    // the old step counts until restart. Only credits read it.
    mut steps: Local<Option<std::collections::HashMap<ReagentId, u32>>>,
) {
    if bars.is_empty() {
        return;
    }
    let steps = steps.get_or_insert_with(|| db.synthesis_steps());
    let mut accepted: Vec<_> = orders.iter().collect();
    accepted.sort_by_key(|(entity, ..)| *entity);
    for (bar, children, mut visibility, mut fill, mut edge, mut tip) in &mut bars {
        // The chamber's vessel is graded as the beaker it will be poured into.
        let vessel = containers
            .get(bar.0)
            .map(|container| (&container.solution, container.kind))
            .or_else(|_| {
                buffers
                    .get(bar.0)
                    .map(|buffer| (&buffer.0, crate::containers::ContainerKind::Beaker))
            });
        let reading = vessel
            .ok()
            .filter(|(solution, _)| !solution.is_empty())
            .and_then(|(solution, kind)| {
                let predict =
                    |order: &Order| crate::orders::predict(order, solution, kind, &db, steps);
                let focused = book
                    .focused_order
                    .and_then(|focus| accepted.iter().find(|(entity, ..)| *entity == focus));
                let (_, member, order) = focused
                    .or_else(|| {
                        accepted.iter().find(|(_, _, order)| {
                            predict(order).outcome != crate::orders::Outcome::Wrong
                        })
                    })
                    .or(accepted.first())?;
                Some((member, order, predict(order), solution))
            });
        let Some((member, order, prediction, solution)) = reading else {
            *visibility = Visibility::Hidden;
            continue;
        };
        *visibility = Visibility::Inherited;
        let tier = Medal::of(&prediction);
        fill.0 = tier.fill();
        *edge = BorderColor::all(tier.color());
        let words = if tier == Medal::Refused {
            String::new()
        } else {
            format!(
                "{:+} standing
{} cr",
                prediction.standing, prediction.credits
            )
        };
        for child in children.iter() {
            if let Ok((mut text, mut color)) = texts.get_mut(child) {
                if text.0 != words {
                    text.0.clone_from(&words);
                }
                color.0 = tier.color();
            }
        }
        *tip = TooltipSource::new(
            format!("{} for {}", tier.label(), member.name),
            medal_reason(order, &prediction, solution),
        );
    }
}

#[derive(Resource, Default)]
struct BookView {
    tab: BookTab,
    /// The slot a chemist has picked up from, waiting for somewhere to put it.
    /// Click-to-select then click-to-place rather than drag-and-drop: it is
    /// less code, and it works on a controller without a cursor.
    held_slot: Option<CarrySlot>,
    category: BookSection,
    /// The accepted order the chemist is working toward, by the crew member
    /// carrying it. Every method that would satisfy it glows. Stale once that
    /// order is gone, which reads as nothing focused.
    focused_order: Option<Entity>,
    filter: BookFilter,
    page: usize,
    /// The recipe whose tree screen is open, if any. `None` is the list.
    open_recipe: Option<ReactionId>,
    /// Made ingredients whose own recipe is opened out in the tree screen,
    /// keyed by their path from the product rather than by recipe: a shared
    /// precursor (sulphuric acid) feeds several branches, and opening it on
    /// one must not open every copy. Cleared whenever a different recipe is
    /// opened.
    tree_open: Vec<u64>,
    /// The recipe the machine reference rail is showing, when the player
    /// picked one from the rail's own list. Separate from `open_recipe` so
    /// that browsing the book does not disturb what a chemist has propped up
    /// beside the machine, and so that closing the rail's detail does not also
    /// back the book out of its tree screen. Falls back to `open_recipe` when
    /// unset - see [`rail_subject`].
    rail_recipe: Option<ReactionId>,
    /// The heading the rail is browsing. Its own rather than shared with
    /// `category` because the two screens are read at different moments: the
    /// book is where a chemist plans, the rail is what they keep open while
    /// working, and switching one must not reshuffle the other. Sharing it
    /// would also mean the rail's tabs inherited `ShowCategory`, which clears
    /// `open_recipe` and would drop whatever is propped up.
    ///
    /// `None` is "All recipes", and it is what the rail opens on. A specific
    /// heading would be the shorter list, but a chemist's recorded methods are
    /// scattered across headings and most headings hold none of them - a fresh
    /// save knows three methods, filed under three different headings, so any
    /// default but this one opens on an empty list.
    rail_category: Option<Category>,
}

pub(crate) fn visible_recipe(world: &World) -> Option<ReactionId> {
    world
        .get_resource::<BookView>()
        .filter(|view| view.tab == BookTab::Recipes)
        .and_then(|view| view.open_recipe)
}

/// The scripted acceptance driver presses the same recipe control as a player.
#[cfg(debug_assertions)]
pub(crate) fn tutorial_open_recipe(world: &mut World, reaction: ReactionId) {
    world.spawn((
        PanelAction::OpenRecipe(reaction),
        Interaction::Pressed,
        crate::until_we_leave_the_lab(),
    ));
}

/// The analyzer band this player has highlighted.
///
/// Selection is presentation state, like the open page of the research book:
/// it is neither saved nor replicated. The separation result itself remains
/// authoritative and replicated through [`HplcReport`].
#[derive(Resource, Default)]
struct HplcView {
    selected: Option<ReagentId>,
}

/// Local-only panel state bundled so [`sync_panel`] remains within Bevy's
/// system-parameter arity while the book and analyzer each keep independent
/// presentation state.
#[derive(SystemParam)]
struct PanelViews<'w, 's> {
    book: Res<'w, BookView>,
    shop: Res<'w, ShopView>,
    hplc: Res<'w, HplcView>,
    icons: Res<'w, BookIconAssets>,
    packaging: Res<'w, mixing::PackagingDraft>,
    amount: Res<'w, mixing::AmountDraft>,
    targets: Res<'w, mixing::TransferTargets>,
    mixing_scroll: Query<'w, 's, (&'static mixing::ScrollArea, &'static ScrollPosition)>,
    reports: Query<'w, 's, &'static crate::analysis_reports::AnalyzerSnapshot>,
    panes: Query<'w, 's, &'static ScrollPosition, (With<ScrollPane>, Without<SkipScrollRestore>)>,
    children: Query<'w, 's, &'static Children>,
    carried: ResMut<'w, CarriedScroll>,
    /// For the rail's full-book button, which names the book key now that
    /// the side tabs advertise the wheels instead.
    settings: Option<Res<'w, crate::settings::Settings>>,
    instructions: Option<Res<'w, crate::local_input::presentation::InstructionBindings>>,
    accepted: Query<
        'w,
        's,
        (Entity, &'static CrewMember, &'static Order),
        With<crate::order_intake::AcceptedOrder>,
    >,
}

/// Scroll offsets of the panel `sync_panel` just tore down, depth-first, for
/// [`restore_panel_scroll`] to hand to the rebuilt panes. Empty when the
/// rebuild was a navigation (new screen, page, tab), which should start at the
/// top.
#[derive(Resource, Default)]
struct CarriedScroll(Vec<f32>);

/// A rebuild because a radio line landed or a standing ticked must not yank a
/// player reading a long list back to the top - `sync_panel` despawns every
/// pane, and a fresh one starts at zero.
fn restore_panel_scroll(
    mut carried: ResMut<CarriedScroll>,
    roots: Query<Entity, Added<PanelRoot>>,
    children: Query<&Children>,
    mut panes: Query<&mut ScrollPosition, (With<ScrollPane>, Without<SkipScrollRestore>)>,
) {
    if carried.0.is_empty() {
        return;
    }
    let offsets = std::mem::take(&mut carried.0);
    let fresh: Vec<Entity> = roots
        .iter()
        .flat_map(|root| children.iter_descendants_depth_first(root))
        .filter(|entity| panes.contains(*entity))
        .collect();
    // A different pane count means a different layout; matching by position
    // would scroll the wrong list.
    if fresh.len() != offsets.len() {
        return;
    }
    for (entity, y) in fresh.into_iter().zip(offsets) {
        if let Ok(mut position) = panes.get_mut(entity) {
            position.y = y;
        }
    }
}

/// Everything the open panel displays, flattened for comparison.
///
/// Rebuilding is driven by comparing this against last frame's rather than by
/// change-detection filters. Change detection here has to span the mode, the
/// machine, a container that can be swapped out from under the panel, and the
/// buffer - and a missed signal shows the player stale contents, which in a
/// chemistry game means dosing off numbers that are no longer true. The
/// comparison is a few dozen integers; correctness is worth far more.
/// The last signature [`sync_panel`] drew, so an unchanged panel is not
/// rebuilt every frame.
///
/// A resource rather than the `Local<PanelSignature>` it was, so
/// `crate::session` can clear it: leaving a stale signature behind meant the
/// first panel opened in a *second* session could compare equal to one from
/// the first and simply never draw.
#[derive(Resource, Default)]
pub struct LastPanel(PanelSignature);

#[derive(PartialEq)]
struct PanelSignature {
    mode: InteractionMode,
    container: Option<Entity>,
    contents: Vec<(ReagentId, Units)>,
    /// Per-reagent purity and pH fingerprints. The HPLC renders these values,
    /// and two reagents can trade quality while leaving the aggregate average
    /// unchanged, so the aggregate `quality` tuple cannot invalidate it alone.
    profiles: Vec<(ReagentId, i16, i16)>,
    /// pH to two decimals and average purity to whole percent, matching the
    /// visible readout. Buffering may change pH without changing any amount,
    /// so `contents` alone cannot invalidate the panel.
    quality: Option<(i16, i16)>,
    /// The Mixing Chamber's second beaker. `None` for every other machine,
    /// which never has one.
    container_b: Option<Entity>,
    contents_b: Vec<(ReagentId, Units)>,
    profiles_b: Vec<(ReagentId, i16, i16)>,
    quality_b: Option<(i16, i16)>,
    /// Delivery windows alone have a third tray position.
    container_c: Option<Entity>,
    contents_c: Vec<(ReagentId, Units)>,
    profiles_c: Vec<(ReagentId, i16, i16)>,
    quality_c: Option<(i16, i16)>,
    buffer: Vec<(ReagentId, Units)>,
    hopper: Vec<ProduceId>,
    /// What the open locker holds, already rendered to the lines the panel
    /// draws. Kept as the finished strings rather than the entity ids because
    /// a beaker's *contents* can change while it sits on the shelf, and the ids
    /// alone would not notice.
    stored: Vec<StoredItem>,
    /// A batch is still running in the loaded container. Here so the readout
    /// stops saying so the moment it finishes; the *numbers* moving while it
    /// runs are already covered by `contents` above, which is what actually
    /// shows the batch progressing.
    reacting: bool,
    reacting_b: bool,
    reacting_c: bool,
    /// Replicated Mixing Chamber run, rounded to tenths so its visible timer
    /// updates smoothly without rebuilding the entire panel every frame.
    agitation: Option<(Entity, MachineSlot, i32, i32)>,
    packaging: mixing::PackagingDraft,
    amount_draft: mixing::AmountDraft,
    transfer_targets: mixing::TransferTargets,
    report: Option<u64>,
    buffer_metrics: Option<(i16, i16)>,
    security_text: String,
    amount: Option<Units>,
    /// Whole seconds of EMP lockout remaining. The coarse bucket keeps the
    /// warning live without rebuilding a complex instrument every frame.
    disabled_seconds: u16,
    known_recipes: usize,
    career_stage: CareerStage,
    /// The book's open heading. Here rather than tracked separately because
    /// switching tab is exactly the same kind of change as any other: it
    /// alters what the panel shows, so it rebuilds the panel.
    book_category: BookSection,
    /// The order strip and which order is focused: an order arriving or
    /// leaving changes the strip, and focusing changes what glows.
    book_orders: Vec<(Entity, String, i32)>,
    book_focus: Option<Entity>,
    /// Which half of the manual is open, and which slot is picked up inside
    /// the backpack half. Same rationale as `book_category`.
    book_tab: BookTab,
    book_held_slot: Option<CarrySlot>,
    /// What the local chemist is carrying, already rendered to the lines the
    /// backpack draws. The finished strings rather than the entity ids, for
    /// the same reason `stored` is: a beaker's *contents* change while it sits
    /// in your pack, and the ids alone would not notice. **Without this the
    /// panel never redraws after a move** - the move is applied by the
    /// authority a frame later, so nothing else in this signature has changed
    /// by the time the click is handled.
    carried: Vec<(CarrySlot, StoredItem)>,
    /// What is loaded in the Medical donation box, and whether it is sealed.
    donation_box: Option<medical::DonationBox>,
    /// Who is at the delivery window being worked.
    window_visitors: Vec<WindowVisitor>,
    /// The mailbox's fill and who is on the way to it, for the window and the
    /// mailbox itself.
    deliveries: Deliveries,
    book_filter: BookFilter,
    book_page: usize,
    /// The recipe whose tree screen is open, if any - same rationale as
    /// `book_category`: opening or closing it changes what the panel shows.
    book_recipe: Option<ReactionId>,
    book_tree_open: Vec<u64>,
    /// The recipe propped up on the machine reference rail, and the heading it
    /// is browsing. Same rationale again: both change what the panel shows.
    rail_recipe: Option<ReactionId>,
    rail_category: Option<Category>,
    /// The standing board draws entirely from these, so without them its
    /// panel would freeze on whatever it happened to show first.
    department_standing: Vec<(Department, i32)>,
    /// Botanist Ivy's own individual standing - what her personal shop's
    /// affordability dimming reads. Almost always moves in step with
    /// `department_standing`'s Botany entry (an individual delta moves that
    /// department's shown average too), but tracked explicitly rather than
    /// relying on that correlation, the same way `arc` is tracked separately
    /// from the plot number it is derived from.
    ivy_standing: i32,
    shop_tab: ShopTab,
    shop: shop::ShopSnapshot,
    accepting_orders: bool,
    /// Which of the board's two tabs is open - same rationale as
    /// `book_category`: switching tab changes what the panel shows, so it
    /// rebuilds the panel.
    /// Local social-directory navigation and the public, qualitative snapshot
    /// it renders. Exact impressions and secret roles never enter this type.
    social_view: SocialView,
    social_residents: Vec<ResidentSocialSnapshot>,
    social_conditions: StationStatusSnapshot,
    /// The selected department's orders. Countdowns tick in place, so only an
    /// order arriving, changing stage or leaving rebuilds the directory.
    department_orders: Vec<DepartmentOrderLine>,
    /// Latest delivered transmission. Unlike the old snapshot-only radio tab,
    /// this makes an open board update as traffic arrives.
    radio_sequence: Option<u64>,
    /// Which of the board's three stages is drawn: open, wrapping up, or
    /// debriefing. Carries the whole report rather than just the flag, because
    /// the numbers on a debrief keep moving - the other chemist can still be
    /// delivering while this one reads it - and a stale debrief is exactly the
    /// stale readout this signature exists to prevent.
    board: BoardStage,
    research_points: u32,
    /// The ChemMaster's purity tier. Without it the stock-purity readout and
    /// the recalibrate button would both freeze at whatever they showed when
    /// the panel opened - the upgrade lands in `Knowledge`, which nothing else
    /// in this signature tracks.
    dispenser_tier: u32,
    /// What the standing board says about the campaign. Same reasoning as
    /// `department_standing`: the board draws from it, so without it here the
    /// board would freeze on whatever the arc happened to be when it first
    /// opened. Deliberately *not* the plot number - that is never shown, and
    /// tracking it would rebuild the panel every time the meter ticked.
    arcs: Vec<ArcHeadline>,
    /// Chamber state. The sample's temperature is **rounded to 5K** for exactly
    /// the reason the countdown above is absent: while a chamber runs it moves
    /// every frame, and comparing the raw value would rebuild the panel every
    /// frame with it. Five kelvin is fine enough to watch a batch climb and
    /// coarse enough to cost one rebuild every second or so.
    ///
    /// The *target* is deliberately **not** here any more - it used to be,
    /// rounded the same way, but that meant every ~5K of dragging the slider
    /// rebuilt the whole panel out from under the mouse. The live target is
    /// patched in place by `sync_thermostat_slider` instead, the same
    /// "rebuild on structure, patch on value" split `settings::sync_sliders`
    /// uses for exactly the same reason.
    temperature: Option<i32>,
    powered: bool,
    /// Latest analyzer result, if this machine has run a separation.
    hplc_report: Option<HplcReport>,
    /// Local analyzer band selection. Included so choosing a row immediately
    /// repaints the chromatogram and Start button without touching chemistry.
    hplc_selection: Option<ReagentId>,
}

impl Default for PanelSignature {
    fn default() -> Self {
        PanelSignature {
            // Deliberately unreachable: the default must differ from any real
            // state, or the first frame with no panel open would compare equal
            // and skip the despawn of a panel left over from last frame. A
            // placeholder machine is the one mode no player can ever be in -
            // `ReadingBook(None)` is a real state a chemist can start a frame
            // in, so it would not do.
            mode: InteractionMode::UsingMachine(Entity::PLACEHOLDER),
            container: None,
            contents: Vec::new(),
            profiles: Vec::new(),
            quality: None,
            container_b: None,
            contents_b: Vec::new(),
            profiles_b: Vec::new(),
            quality_b: None,
            container_c: None,
            contents_c: Vec::new(),
            profiles_c: Vec::new(),
            quality_c: None,
            buffer: Vec::new(),
            hopper: Vec::new(),
            stored: Vec::new(),
            reacting: false,
            reacting_b: false,
            reacting_c: false,
            agitation: None,
            packaging: default(),
            amount_draft: default(),
            transfer_targets: default(),
            report: None,
            buffer_metrics: None,
            security_text: String::new(),
            amount: None,
            disabled_seconds: u16::MAX,
            known_recipes: usize::MAX,
            career_stage: CareerStage::Mastery,
            book_category: BookSection::All,
            book_orders: Vec::new(),
            book_focus: None,
            book_tab: BookTab::Recipes,
            book_held_slot: None,
            carried: Vec::new(),
            donation_box: None,
            window_visitors: Vec::new(),
            deliveries: Deliveries::default(),
            book_filter: BookFilter::All,
            book_page: 0,
            book_recipe: None,
            book_tree_open: Vec::new(),
            rail_recipe: None,
            rail_category: None,
            department_standing: Vec::new(),
            ivy_standing: i32::MIN,
            shop_tab: ShopTab::default(),
            shop: default(),
            // Neither `true` nor `false` alone is guaranteed to differ from
            // the first real frame's value, so the vector above carries the
            // "never compared yet" signal on its own - this field just needs
            // *a* starting value.
            accepting_orders: false,
            // Same reasoning again: the vector above is what guarantees a
            // difference on the first comparison, so this only needs a value.
            social_view: SocialView::default(),
            social_residents: Vec::new(),
            social_conditions: StationStatusSnapshot::default(),
            department_orders: Vec::new(),
            radio_sequence: None,
            board: BoardStage::Open,
            research_points: u32::MAX,
            dispenser_tier: u32::MAX,
            arcs: Vec::new(),
            temperature: Some(i32::MAX),
            powered: true,
            hplc_report: None,
            hplc_selection: None,
        }
    }
}

/// Which of the standing board's three stages is showing.
///
/// The board is the only place a shift can be ended, and ending one is two
/// deliberate steps: put the sign down, then - once whoever is still at the
/// counter has been served or has given up - call it. Modelling that as one
/// value rather than a pair of booleans read at three call sites is what keeps
/// the panel, the signature and the click handler from ever disagreeing about
/// which buttons exist.
#[derive(Debug, PartialEq, Eq, Clone)]
enum BoardStage {
    /// Taking requests. One button: put the sign down.
    Open,
    /// The sign is down and the lab is closing up. `clear` is whether the
    /// counter has actually emptied, which is what makes "Call it a shift"
    /// live rather than merely drawn.
    WrappingUp { clear: bool },
    /// The shift has been called. This is the debrief, and it is a *screen*,
    /// not a state gate: the world is still running behind it, and the other
    /// chemist can still be at the window while this one reads.
    Debrief(ShiftReport),
}

/// Everything the standing board is allowed to say about the campaign.
///
/// Built once, in [`arc_headline`], so the rule about what may be shown at
/// which [`Reveal`] tier lives in exactly one place rather than being spread
/// through the panel-drawing code.
/// `pub(crate)` for `crate::ending`, which needs exactly this rule and must not
/// re-derive it: "may the screen name them?" has one correct answer and it is
/// this one.
#[derive(PartialEq, Eq, Clone)]
pub(crate) struct ArcHeadline {
    /// `None` until [`Reveal::Named`] - before that the board can say
    /// something is wrong, but not what.
    pub(crate) name: Option<String>,
    /// Counter-track progress, once the track has opened.
    pub(crate) countered: usize,
    pub(crate) total: usize,
    /// Cult-only case file: discovered anchors and the number neutralised.
    pub(crate) incidents: usize,
    pub(crate) treated_incidents: usize,
    cult_sites: usize,
    cult_pending: usize,
    cult_spent: usize,
    cult_next: Option<String>,
    /// Crew publicly named as working for them. See `CampaignArc::exposed`.
    exposed: Vec<String>,
    /// A replacement arc's public lead: what is wrong, where, what to do.
    case_line: Option<String>,
    cleanup_only: bool,
    finale_active: bool,
    support_only: bool,
    /// A replacement arc: fought out on the station, not through the old
    /// department countermeasure track.
    module: bool,
    resolved: Option<bool>,
}

/// What the board may show, given how much the station has worked out.
///
/// `None` while the antagonist is still [`Reveal::Hidden`]: the board is a
/// public notice, and the whole arc depends on it not being one yet.
pub(crate) fn arc_headline(
    roster: &Campaign,
    campaign: &crate::arc::CampaignArc,
    script: Option<&ArcScript>,
) -> Option<ArcHeadline> {
    arc_headline_with_case(roster, campaign, script, None)
}

/// [`arc_headline`] plus a replacement arc's public case line. A discovered
/// lead makes the notice public even before the reveal tiers climb: the
/// station has physically found something.
fn arc_headline_with_case(
    roster: &Campaign,
    campaign: &crate::arc::CampaignArc,
    script: Option<&ArcScript>,
    case_line: Option<String>,
) -> Option<ArcHeadline> {
    // A physical ritual anchor is already evidence in the chemist's own lab.
    // It may not identify the Cult by name yet, but hiding the case file after
    // the player has seen it would make the new investigation unreadable.
    if campaign.reveal == Reveal::Hidden
        && campaign.outcome.is_none()
        && campaign.objectives.is_empty()
        && campaign.exposed.is_empty()
        && roster.cult_aftermath.pending() == 0
        && case_line.is_none()
    {
        return None;
    }
    let named = campaign.reveal == Reveal::Named || campaign.outcome.is_some();
    Some(ArcHeadline {
        finale_active: false,
        name: named.then(|| {
            script
                .and_then(|script| script.antagonist(campaign.antag))
                .map(|def| def.display.clone())
                // The script is an asset; if it somehow is not loaded, the
                // short menu label still names the right thing.
                .unwrap_or_else(|| campaign.antag.label().to_string())
        }),
        countered: campaign.countered.iter().filter(|done| **done).count(),
        total: campaign.countered.len(),
        incidents: campaign.objectives.len(),
        treated_incidents: campaign.resolved_objectives(),
        cult_sites: roster
            .cult_aftermath
            .sites
            .iter()
            .filter(|site| site.placed)
            .count(),
        cult_pending: roster.cult_aftermath.pending(),
        cult_spent: roster.cult_aftermath.spent_pending(),
        cult_next: roster
            .cult_aftermath
            .visible()
            .next()
            .map(|site| site.site.name.clone()),
        exposed: campaign.exposed.clone(),
        cleanup_only: campaign.reveal == Reveal::Hidden
            && campaign.outcome.is_none()
            && campaign.objectives.is_empty()
            && campaign.exposed.is_empty()
            && case_line.is_none(),
        case_line,
        support_only: script
            .and_then(|script| script.antagonist(campaign.antag))
            .is_some_and(|def| def.counter_role == crate::arc::CounterTrackRole::SupportOnly),
        module: campaign.module_owned(),
        resolved: campaign.player_won(),
    })
}

/// One notice per arc the station has discovered, oldest first. A hidden arc
/// posts nothing. `cases` are the replicated replacement-arc leads, each on
/// its own antagonist's notice only.
fn board_notices(
    roster: &Campaign,
    script: Option<&ArcScript>,
    cases: &[(crate::arc::AntagId, String)],
) -> Vec<ArcHeadline> {
    let mut arcs: Vec<_> = roster.arcs().collect();
    arcs.sort_by_key(|arc| arc.id.0);
    let mut notices: Vec<ArcHeadline> = arcs
        .into_iter()
        .filter_map(|arc| {
            let case = cases
                .iter()
                .find(|(antag, _)| *antag == arc.antag)
                .map(|(_, line)| line.clone());
            arc_headline_with_case(roster, arc, script, case)
        })
        .collect();
    // The station's Cult cleanup is one list, not one per arc: a hidden arc's
    // cleanup-only notice gives way to a real one, and only the first notice
    // carries the list.
    if notices.iter().any(|notice| !notice.cleanup_only) {
        notices.retain(|notice| !notice.cleanup_only);
    } else {
        notices.truncate(1);
    }
    for notice in notices.iter_mut().skip(1) {
        notice.cult_sites = 0;
    }
    notices
}

/// Rounds a temperature to the granularity [`PanelSignature`] compares at.
fn panel_temperature(kelvin: Kelvin) -> i32 {
    (kelvin.0 / 5.0).round() as i32
}

fn panel_quality(solution: &chem_sim::Solution) -> (i16, i16) {
    (
        (solution.ph() * 100.0).round() as i16,
        (solution.average_purity() * 100.0).round() as i16,
    )
}

fn panel_profiles(solution: &chem_sim::Solution) -> Vec<(ReagentId, i16, i16)> {
    solution
        .iter()
        .map(|(reagent, _)| {
            (
                reagent,
                (solution.purity_of(reagent) * 100.0).round() as i16,
                (solution.reagent_ph(reagent) * 100.0).round() as i16,
            )
        })
        .collect()
}

/// The optional fittings a panel draws from: not every machine has an amount
/// dial, a buffer or a hopper, and the panel body decides what to do with the
/// ones its machine happens to carry.
type MachineParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static Machine,
        Option<&'static DispenseAmount>,
        Option<&'static Buffer>,
        Option<&'static Hopper>,
        Option<&'static Thermostat>,
        Option<&'static AgitationRun>,
        Option<&'static HplcReport>,
    ),
>;

/// Whatever a container is holding.
/// What is in the slot, and what is written on the outside of it.
///
/// `crate::labels::Label` rides along here rather than as a seventeenth
/// `sync_panel` parameter, which Bevy's sixteen-parameter ceiling has no room
/// for - and it belongs here anyway: a container's label is part of reading
/// the container, not a separate lookup.
/// Everyone a delivery window might list: who they are, whether they are
/// waiting to be heard or on an order, which counter they reached, and where
/// they stand.
type WindowCrowd<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        Option<&'static crate::order_intake::AwaitingConversation>,
        Option<&'static Order>,
        Option<&'static crate::crew::AtCounter>,
        &'static Transform,
    ),
    Or<(With<crate::order_intake::AwaitingConversation>, With<Order>)>,
>;

type SlotContents<'w, 's> =
    Query<'w, 's, (&'static Container, Option<&'static crate::labels::Label>)>;

/// All machine placement relations, bundled so the tertiary delivery tray
/// does not push panel synchronization over Bevy's parameter ceiling.
#[derive(SystemParam)]
struct SlottedView<'w, 's> {
    a: Query<'w, 's, (Entity, &'static InSlot)>,
    b: Query<'w, 's, (Entity, &'static InSlotB)>,
    c: Query<'w, 's, (Entity, &'static InSlotC)>,
}

/// What a locker's panel reads. Bundled because `sync_panel` is already close
/// to Bevy's sixteen-parameter ceiling, and because these two are only ever
/// used together.
#[derive(SystemParam)]
struct StorageView<'w, 's> {
    stored: Query<'w, 's, (Entity, &'static Stored)>,
    /// The Medical donation box's lock.
    sealed: Query<'w, 's, &'static crate::machines::DonationSealed>,
    /// The crosshair label every pickable thing already carries. Reading the
    /// name from here rather than matching on the item's type is what lets a
    /// locker list something this module has never heard of.
    labels: Query<'w, 's, &'static Interactable>,
    written: Query<'w, 's, &'static crate::labels::Label>,
    /// What anyone is carrying, hands and pack alike. Filtered to the local
    /// chemist by [`carried_items`]; bundled here rather than as its own
    /// `sync_panel` parameter because that system is one off Bevy's ceiling,
    /// and because naming an item is exactly what `labels`/`written` above
    /// already do for the locker.
    carried: Query<'w, 's, (Entity, &'static InventorySlot)>,
    local: Query<'w, 's, Entity, With<LocalPlayer>>,
    /// Beakers the local chemist filled, whose contents they remember.
    loaded: Query<'w, 's, &'static crate::containers::LoadedBy>,
    db: Res<'w, ChemDb>,
    /// Everyone waiting on the chemist, to be heard or for an order: what the
    /// delivery window lists. Here for the same ceiling as `carried`.
    crowd: WindowCrowd<'w, 's>,
    /// Where each machine stands, for a delivery window's public front.
    placed: Query<'w, 's, &'static Transform, With<Machine>>,
    stations: Option<Res<'w, crate::lab::DeliveryStations>>,
    /// Which machine is the mailbox, and who is bringing what to it.
    kinds: Query<'w, 's, (Entity, &'static Machine)>,
    parcels: Query<'w, 's, (&'static CrewMember, &'static crate::mailbox::Parcel)>,
    /// What each item would stack as on a shelf.
    parts: crate::containers::StackParts<'w, 's>,
}

/// What the standing board reads on top of [`Shift`] itself.
///
/// Bundled for the same reason [`StorageView`] is - `sync_panel` is one
/// parameter off Bevy's sixteen-parameter ceiling - and because the query
/// exists solely to answer the board's one extra question: is anyone still
/// waiting at the counter?
#[derive(SystemParam)]
struct BoardView<'w, 's> {
    shift: Res<'w, Shift>,
    security: Option<Res<'w, crate::security_case::SecurityCaseSummary>>,
    /// Sato's/Lindqvist's own personal-pack catalogs live off `StationData.
    /// config.supply`, not a promoted resource of their own the way produce
    /// packs are - folded in here for the same "one off the ceiling" reason
    /// `radio`/`tab` already are.
    station: Option<Res<'w, StationData>>,
    /// Crew who walked in and are still holding an order. Residents are
    /// filtered out because they live here: they are never what a shift is
    /// waiting on, and counting them would mean the sign could never come
    /// down at all.
    waiting: Query<
        'w,
        's,
        (),
        (
            Or<(With<Order>, With<crate::order_intake::AwaitingConversation>)>,
            crate::crew::NotResident,
        ),
    >,
    /// The full chatter history, for the board's own scrollable section -
    /// folded in here rather than added to `sync_panel` directly, which is
    /// already at Bevy's sixteen-parameter ceiling.
    radio: Res<'w, RadioLog>,
    /// Which of the board's two tabs is open - same reason `radio` is here
    /// rather than a bare `sync_panel` parameter.
    radio_scroll:
        Query<'w, 's, (&'static ScrollPosition, &'static ComputedNode), With<RadioHistoryPane>>,
    social_view: Res<'w, SocialView>,
    social_residents: Query<'w, 's, SocialResidentData, With<crate::crew::StationResident>>,
    /// Replicated department condition and intake state. A guest holds these
    /// components too, which is what lets the whole menu draw on a client
    /// without ever reading the authority-only job board.
    department_status: Query<'w, 's, DepartmentStatusData>,
    /// The replacement Spy's public case line. Replicated, so a guest's board
    /// says the same thing.
    ritual: Query<'w, 's, &'static crate::cult::presentation::RitualPresentation>,
    spy_lead: Query<'w, 's, &'static crate::spy::SpyLead>,
    /// The replacement Changeling's, likewise.
    changeling_lead: Query<'w, 's, &'static crate::changeling::ChangelingLead>,
    /// The rogue AI's, carried on the command core.
    ai_lead: Query<'w, 's, &'static crate::rogue_ai::AiLead>,
    /// Every order on its way, at the window, or accepted — all replicated, so
    /// the directory's order lists draw on a guest too.
    orders: Query<'w, 's, DepartmentOrderData>,
}

type DepartmentOrderData = (
    Entity,
    &'static CrewMember,
    Option<&'static Order>,
    Option<&'static crate::order_intake::AwaitingConversation>,
);

/// One order on a department's page. The request itself is only shown once
/// accepted; before that the chemist has not heard it yet.
#[derive(Clone, Debug, PartialEq)]
struct DepartmentOrderLine {
    entity: Entity,
    name: String,
    stage: OrderStage,
    /// The plea and requirements, for an accepted order only.
    detail: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OrderStage {
    Active,
    Waiting,
    Walking,
}

impl OrderStage {
    fn label(self) -> &'static str {
        match self {
            OrderStage::Active => "ACTIVE",
            OrderStage::Waiting => "WAITING AT THE WINDOW",
            OrderStage::Walking => "ON THE WAY",
        }
    }
}

/// Everything the Crew menu reads about one department's current condition.
///
/// A named alias for the same reason [`SocialResidentData`] is one: both are
/// replicated, public facts, and the tuple crossed clippy's complexity bar.
type DepartmentStatusData = (
    &'static crate::utility_ai::PublicDepartmentStatus,
    Option<&'static crate::utility_ai::PublicAidStatus>,
);

/// Everything the Crew menu reads about one resident.
///
/// A named alias because the tuple crossed clippy's complexity threshold when
/// the live-approach component joined it — all four are replicated, public
/// facts, which is the property that matters here.
type SocialResidentData = (
    &'static CrewMember,
    Option<&'static PublicRelationship>,
    Option<&'static ConversationHistory>,
    Option<&'static crate::utility_ai::PublicApproach>,
    Option<&'static crate::utility_ai::PublicCrewStatus>,
);

impl BoardView<'_, '_> {
    fn case_lines(&self) -> Vec<(crate::arc::AntagId, String)> {
        let spy = self
            .spy_lead
            .iter()
            .find_map(|lead| lead.text())
            .map(|line| (crate::arc::AntagId::Spy, line.to_string()));
        let changeling = self
            .changeling_lead
            .iter()
            .find_map(|lead| lead.0.clone())
            .map(|line| (crate::arc::AntagId::Changeling, line));
        let ai = self
            .ai_lead
            .iter()
            .find_map(|lead| lead.0.clone())
            .map(|line| (crate::arc::AntagId::Ai, line));
        spy.into_iter().chain(changeling).chain(ai).collect()
    }

    fn stage(&self, knowledge: &Knowledge) -> BoardStage {
        board_stage(&self.shift, knowledge, self.waiting.iter().count())
    }

    fn radio_scroll_state(&self) -> RadioScrollState {
        let Some((position, computed)) = self.radio_scroll.iter().next() else {
            return RadioScrollState {
                offset: 0.0,
                at_bottom: true,
            };
        };
        let limit = (computed.content_size().y - computed.size().y).max(0.0);
        RadioScrollState {
            offset: position.y,
            at_bottom: position.y >= limit - 4.0,
        }
    }

    fn social_snapshot(&self) -> Vec<ResidentSocialSnapshot> {
        let mut residents: Vec<_> = self
            .social_residents
            .iter()
            .filter_map(|(member, relationship, history, approach, status)| {
                let department = resident_department(&member.name)
                    .or_else(|| Department::from_role(&member.role))?;
                Some(ResidentSocialSnapshot {
                    name: member.name.clone(),
                    department,
                    relationship: relationship.cloned().unwrap_or_default(),
                    relationship_tracked: relationship.is_some(),
                    history: history.cloned().unwrap_or_default(),
                    approach: approach.cloned(),
                    status: status.cloned(),
                })
            })
            .collect();
        residents.sort_by(|a, b| a.name.cmp(&b.name));
        residents
    }
}

/// What the Crew menu shows about one department's current condition.
///
/// Built from replicated components only. `None` means the projection has not
/// published yet (a fresh join, or a client one frame ahead), and the menu
/// renders the department without a condition line rather than inventing one.
#[derive(Clone, Debug, Default, PartialEq)]
struct DepartmentStatusSnapshot {
    status: Option<crate::utility_ai::PublicDepartmentStatus>,
    aid: Option<crate::utility_ai::PublicAidStatus>,
}

/// Every department's condition at once, plus the selected one.
///
/// The two travel together everywhere — the rail draws all seven, the page
/// draws the selected one — so they are one parameter rather than two. The
/// rail *is* the crew overview: the plan is explicit that the Crew menu must
/// not grow a second competing screen, and a seven-row rail that already lists
/// every department is the natural place for seven conditions.
#[derive(Clone, Debug, Default, PartialEq)]
struct StationStatusSnapshot {
    departments: Vec<(Department, DepartmentStatusSnapshot)>,
    selected: DepartmentStatusSnapshot,
}

impl StationStatusSnapshot {
    fn get(&self, department: Department) -> Option<&DepartmentStatusSnapshot> {
        self.departments
            .iter()
            .find(|(other, _)| *other == department)
            .map(|(_, snapshot)| snapshot)
    }
}

impl BoardView<'_, '_> {
    fn department_snapshot(&self, department: Department) -> DepartmentStatusSnapshot {
        let found = self
            .department_status
            .iter()
            .find(|(status, _)| status.department == department);
        DepartmentStatusSnapshot {
            status: found.map(|(status, _)| *status),
            aid: found.and_then(|(_, aid)| aid.cloned()),
        }
    }

    fn station_snapshot(&self, selected: Department) -> StationStatusSnapshot {
        StationStatusSnapshot {
            departments: Department::ALL
                .into_iter()
                .map(|department| (department, self.department_snapshot(department)))
                .collect(),
            selected: self.department_snapshot(selected),
        }
    }

    /// This department's orders, accepted first (soonest due on top), then
    /// those at the window, then those still walking. A requester whose role
    /// is no department (the training customer) is listed on every page
    /// rather than on none.
    fn department_orders(&self, department: Department, db: &ChemDb) -> Vec<DepartmentOrderLine> {
        let mut lines: Vec<_> = self
            .orders
            .iter()
            .filter(|(_, member, ..)| {
                Department::from_role(&member.role).is_none_or(|own| own == department)
            })
            .filter_map(|(entity, member, order, awaiting)| {
                let (stage, remaining) = match (order, awaiting) {
                    (Some(order), _) => (OrderStage::Active, order.remaining()),
                    (None, Some(awaiting)) if awaiting.arrived => (OrderStage::Waiting, 0.0),
                    (None, Some(_)) => (OrderStage::Walking, 0.0),
                    (None, None) => return None,
                };
                let line = DepartmentOrderLine {
                    entity,
                    name: member.name.clone(),
                    stage,
                    detail: order.map(|order| {
                        (
                            order.plea.clone(),
                            crate::order_intake::requirements(order, db),
                        )
                    }),
                };
                Some((line, remaining))
            })
            .collect();
        lines.sort_by(|(a, a_left), (b, b_left)| {
            a.stage
                .cmp(&b.stage)
                .then(a_left.total_cmp(b_left))
                .then(a.entity.cmp(&b.entity))
        });
        lines.into_iter().map(|(line, _)| line).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResidentSocialSnapshot {
    name: String,
    department: Department,
    relationship: PublicRelationship,
    relationship_tracked: bool,
    status: Option<crate::utility_ai::PublicCrewStatus>,
    history: ConversationHistory,
    /// A live illicit approach from this person, if the player has heard one.
    /// Replicated, and carries only what was said to their face.
    approach: Option<crate::utility_ai::PublicApproach>,
}

#[derive(Clone, Copy)]
struct RadioScrollState {
    offset: f32,
    at_bottom: bool,
}

/// Which stage the board is at right now.
///
/// `clear` comes from `shift::can_call_it` rather than from a local
/// `waiting == 0` so the button and the authority's own check are the same
/// rule - a button that lights up on a condition the server then refuses reads
/// as the game being broken.
///
/// Pure, and separate from [`BoardView::stage`], so the three-stage rule can be
/// checked without a world to hang a query off.
fn board_stage(shift: &Shift, knowledge: &Knowledge, waiting: usize) -> BoardStage {
    if shift.called {
        return BoardStage::Debrief(shift_report(shift, knowledge));
    }
    if shift.accepting_orders {
        return BoardStage::Open;
    }
    BoardStage::WrappingUp {
        clear: can_call_it(shift, waiting),
    }
}

/// One line of a locker's contents.
#[derive(Clone, PartialEq, Eq)]
struct StoredItem {
    item: Entity,
    name: String,
    /// What is in it, for glassware. Empty for anything that is not a
    /// container, which is most of what a locker will eventually hold.
    detail: String,
    /// What a carried slot draws for it.
    icon: ItemIcon,
    /// What it shares a locker or mailbox space with, if anything.
    stack: Option<crate::containers::StackKey>,
    /// Colour and level of whatever is in it, for that icon.
    liquid: Option<Liquid>,
}

/// Reads a locker's contents into the lines its panel draws.
///
/// Glassware is the one special case, because "Beaker" on its own is useless
/// when there are six of them on the shelf. Everything else falls back to the
/// `Interactable` label it already needed to be pickable at all - so a new kind
/// of item shows up here correctly named without this function learning
/// anything about it.
fn stored_items(
    locker: Entity,
    _db: &ChemDb,
    view: &StorageView,
    containers: &SlotContents,
) -> Vec<StoredItem> {
    stored_in(locker, &view.stored)
        .into_iter()
        .map(|item| describe_item(item, view, containers))
        .collect()
}

/// Names one item the way a shelf or a backpack lists it.
///
/// Shared by both because they ask the identical question and a beaker on a
/// shelf and a beaker in a pack should never read differently.
fn describe_item(item: Entity, view: &StorageView, containers: &SlotContents) -> StoredItem {
    let entry = containers.get(item).ok();
    let container = entry.map(|(container, _)| container);
    // A shelf of identical beakers is exactly what labelling is for, so what
    // is written on one wins over its kind here.
    let name = view
        .written
        .get(item)
        .ok()
        .filter(|marked| !marked.0.trim().is_empty())
        .map(|marked| format!("\"{}\"", marked.0))
        .or_else(|| container.map(|container| container.kind.label().to_string()))
        .or_else(|| view.labels.get(item).ok().map(|label| label.label.clone()))
        .unwrap_or_else(|| "Item".to_string());
    let detail = container.map_or_else(String::new, |container| {
        if entry.is_some_and(|(_, label)| label.is_some()) {
            String::new()
        } else {
            let known =
                crate::inspection::loaded_by(view.loaded.get(item).ok(), view.local.iter().next())
                    .then_some(&*view.db);
            crate::inspection::container_description(container, known)
        }
    });
    let liquid = container.and_then(|container| Liquid::of(container, &view.db));
    StoredItem {
        item,
        name,
        detail,
        icon: ItemIcon::of(container),
        liquid,
        stack: crate::containers::stack_key_of(&view.parts, item),
    }
}

/// A shelf's items as the stacks it holds them in: each stack's first item
/// and how many it holds. Same chunking as `containers::spaces`, so there are
/// exactly as many of these as spaces taken.
fn stacks(items: &[StoredItem]) -> Vec<(&StoredItem, usize)> {
    let mut stacks: Vec<(&StoredItem, usize)> = Vec::new();
    for item in items {
        let open = item.stack.and_then(|key| {
            stacks.iter_mut().find(|(head, count)| {
                head.stack == Some(key) && *count < crate::containers::STACK_LIMIT
            })
        });
        match open {
            Some((_, count)) => *count += 1,
            None => stacks.push((item, 1)),
        }
    }
    stacks
}

/// What the local chemist is carrying, in `all_carry_slots` order.
///
/// Only occupied slots appear; the panel draws the empty ones from
/// `all_carry_slots` itself, so a slot missing here *is* an empty slot.
fn carried_items(view: &StorageView, containers: &SlotContents) -> Vec<(CarrySlot, StoredItem)> {
    let Some(player) = view.local.iter().next() else {
        return Vec::new();
    };
    let mut carried: Vec<_> = view
        .carried
        .iter()
        .filter(|(_, slot)| slot.owner == player)
        .map(|(item, slot)| (slot.slot, describe_item(item, view, containers)))
        .collect();
    // Sorted so the signature comparison is stable: query iteration order is
    // not, and an unstable order here would rebuild the panel every frame.
    carried.sort_by_key(|(slot, _)| carry_slot_order(*slot));
    carried
}

/// A total order over carry slots: hands first, then the pack in index order.
///
/// Matches `all_carry_slots`, which is what the panel draws in.
fn carry_slot_order(slot: CarrySlot) -> u8 {
    match slot {
        CarrySlot::Hand(Hand::Left) => 0,
        CarrySlot::Hand(Hand::Right) => 1,
        CarrySlot::Pack(index) => 2 + index,
    }
}

#[allow(clippy::too_many_arguments)]
/// Whether these two modes are the *same screen*, for entrance purposes.
///
/// Coarser than `==`: a chemist opening the book over a machine and one opening
/// it on the floor are the same screen arriving. Only a change of screen
/// replays the entrance animation.
fn same_screen(before: InteractionMode, after: InteractionMode) -> bool {
    fn screen(mode: InteractionMode) -> u8 {
        match mode {
            InteractionMode::ReadingBook(_) => 1,
            InteractionMode::Social { .. } => 2,
            _ => 0,
        }
    }
    screen(before) == screen(after)
}

fn sync_panel(
    mut commands: Commands,
    db: Res<ChemDb>,
    existing: Query<Entity, With<PanelRoot>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    machines: MachineParts,
    slotted: SlottedView,
    containers: SlotContents,
    storage: StorageView,
    knowledge: Res<Knowledge>,
    mut views: PanelViews,
    catalog: Option<Res<ProduceCatalog>>,
    campaign: Option<Res<Campaign>>,
    arc_script: Option<Res<crate::arc::Script>>,
    board: BoardView,
    previous: ResMut<LastPanel>,
) {
    let shift = &board.shift;
    let mode = modes.iter().next().copied().unwrap_or_default();
    let open_machine = match mode {
        InteractionMode::UsingMachine(machine) => Some(machine),
        _ => None,
    };
    let loaded_entity = open_machine.and_then(|machine| slotted_container(machine, &slotted.a));
    let slot = loaded_entity.and_then(|entity| containers.get(entity).ok());
    let loaded = slot.map(|(container, _)| container);
    let marked = slot.and_then(|(_, marked)| marked);
    // The Mixing Chamber's second beaker. `slotted_container_b` simply never
    // matches for any other machine, since only the Mixing Chamber ever gets
    // an `InSlotB` in the first place.
    let loaded_entity_b = open_machine.and_then(|machine| slotted_container_b(machine, &slotted.b));
    let loaded_b = loaded_entity_b
        .and_then(|entity| containers.get(entity).ok())
        .map(|(container, _)| container);
    let marked_b = loaded_entity_b
        .and_then(|entity| containers.get(entity).ok())
        .and_then(|(_, marked)| marked);
    let loaded_entity_c = open_machine.and_then(|machine| slotted_container_c(machine, &slotted.c));
    let slot_c = loaded_entity_c.and_then(|entity| containers.get(entity).ok());
    let loaded_c = slot_c.map(|(container, _)| container);
    let marked_c = slot_c.and_then(|(_, marked)| marked);
    // Derived from the beaker and the chemistry rather than read off a marker
    // component, so a guest can answer it too. `machines::Reacting` is the
    // authority's own bookkeeping and is deliberately not on the wire; a
    // client holds the same solution and the same recipes, so it does not need
    // to be told.
    let reacting =
        loaded.is_some_and(|container| chem_sim::is_reacting(&container.solution, &db.reactions));
    let reacting_b =
        loaded_b.is_some_and(|container| chem_sim::is_reacting(&container.solution, &db.reactions));
    let reacting_c =
        loaded_c.is_some_and(|container| chem_sim::is_reacting(&container.solution, &db.reactions));
    let machine_parts = open_machine.and_then(|machine| machines.get(machine).ok());

    // Built before the signature so both the comparison and the panel body can
    // read it - the signature itself is moved into `previous` on the way past.
    let mut arcs = campaign.as_deref().map_or_else(Vec::new, |roster| {
        board_notices(
            roster,
            arc_script.as_deref().map(|s| &s.0),
            &board.case_lines(),
        )
    });
    if board
        .ritual
        .iter()
        .any(|state| state.phase == crate::cult::presentation::RitualPhase::Finale)
    {
        for arc in &mut arcs {
            if arc.incidents > 0 {
                arc.finale_active = true;
            }
        }
    }
    // Same reasoning as `arc` above: built once, read by both the comparison
    // and the panel body, because the signature is moved into `previous`.
    let stage = board.stage(&knowledge);
    let career_stage = CareerStage::from_progress(
        board.shift.succeeded,
        knowledge.known_count(),
        db.reactions.recipe_count(),
    );
    // Work phases change frequently. Only a directory displaying them should
    // rebuild for those changes; machine panels must keep their controls alive.
    let social_residents = if matches!(mode, InteractionMode::Social { .. }) {
        board.social_snapshot()
    } else {
        Vec::new()
    };
    let department_orders = if matches!(mode, InteractionMode::Social { .. }) {
        board.department_orders(board.social_view.department, &db)
    } else {
        Vec::new()
    };

    // Only for the locker, and only while its panel is open. Reading every
    // stored item on every frame of every other panel would be a scan of the
    // whole lab's contents to produce an empty vector.
    let stored = match (open_machine, machine_parts) {
        (Some(locker), Some((machine, ..)))
            if matches!(machine.kind, MachineKind::Locker | MachineKind::Mailbox) =>
        {
            stored_items(locker, &db, &storage, &containers)
        }
        _ => Vec::new(),
    };
    let deliveries = match machine_parts {
        Some((machine, ..))
            if matches!(
                machine.kind,
                MachineKind::DeliveryWindow | MachineKind::Mailbox
            ) =>
        {
            deliveries(&storage)
        }
        _ => Deliveries::default(),
    };

    // Only while the backpack tab is open, for the same reason `stored` is
    // gated above: otherwise every frame of every other panel pays for a scan
    // of everything anyone in the lab is carrying.
    let carried = match mode {
        InteractionMode::ReadingBook(_) if views.book.tab == BookTab::Backpack => {
            carried_items(&storage, &containers)
        }
        // The machine panel's footer shows the same hands and pack.
        InteractionMode::UsingMachine(_) => carried_items(&storage, &containers),
        _ => Vec::new(),
    };

    // Only while the manual is open, like `carried` above.
    let book_orders: Vec<BookOrder> = match mode {
        InteractionMode::ReadingBook(_) | InteractionMode::UsingMachine(_) => {
            let mut orders: Vec<_> = views
                .accepted
                .iter()
                .map(|(entity, member, order)| BookOrder {
                    entity,
                    label: format!(
                        "{}: {}",
                        member.name,
                        crate::order_intake::requirements(order, &db)
                    ),
                    wanted: crate::orders::wanted_for(order, crate::orders::OrderKind::Normal, &db),
                    success_base: crate::orders::reputation_delta(
                        crate::orders::Outcome::Success,
                        order.waited,
                        order.patience,
                        1,
                    ),
                })
                .collect();
            orders.sort_by_key(|order| order.entity);
            orders
        }
        _ => Vec::new(),
    };

    let donation_box = match (open_machine, machine_parts) {
        (Some(intake), Some((machine, ..))) if machine.kind == MachineKind::MedicalSupplyIntake => {
            Some(medical::DonationBox::read(intake, &storage, &containers))
        }
        _ => None,
    };
    let window_visitors = match (open_machine, machine_parts) {
        (Some(window), Some((machine, ..))) if machine.kind == MachineKind::DeliveryWindow => {
            window_visitors(window, &storage, &db)
        }
        _ => Vec::new(),
    };

    let signature = PanelSignature {
        packaging: views.packaging.clone(),
        amount_draft: views.amount.clone(),
        transfer_targets: views.targets.clone(),
        // No temperature: drift rebuilt the whole panel every few frames and
        // threw away the scroll. `mixing::update_live_readouts` patches it.
        buffer_metrics: machine_parts
            .and_then(|(_, _, b, ..)| b)
            .map(|b| panel_quality(&b.0)),
        security_text: board
            .security
            .as_deref()
            .map_or(String::new(), |s| s.text.clone()),
        report: open_machine
            .and_then(|e| views.reports.get(e).ok())
            .map(|s| s.report.id),
        mode,
        container: loaded_entity,
        contents: loaded
            .map(|container| container.solution.iter().collect())
            .unwrap_or_default(),
        profiles: loaded
            .map(|container| panel_profiles(&container.solution))
            .unwrap_or_default(),
        quality: loaded.map(|container| panel_quality(&container.solution)),
        container_b: loaded_entity_b,
        contents_b: loaded_b
            .map(|container| container.solution.iter().collect())
            .unwrap_or_default(),
        profiles_b: loaded_b
            .map(|container| panel_profiles(&container.solution))
            .unwrap_or_default(),
        quality_b: loaded_b.map(|container| panel_quality(&container.solution)),
        container_c: loaded_entity_c,
        contents_c: loaded_c
            .map(|container| container.solution.iter().collect())
            .unwrap_or_default(),
        profiles_c: loaded_c
            .map(|container| panel_profiles(&container.solution))
            .unwrap_or_default(),
        quality_c: loaded_c.map(|container| panel_quality(&container.solution)),
        buffer: machine_parts
            .and_then(|(_, _, buffer, _, _, _, _)| buffer)
            .map(|buffer| buffer.0.iter().collect())
            .unwrap_or_default(),
        hopper: machine_parts
            .and_then(|(_, _, _, hopper, _, _, _)| hopper)
            .map(|hopper| hopper.0.clone())
            .unwrap_or_default(),
        stored: stored.clone(),
        reacting,
        reacting_b,
        reacting_c,
        agitation: machine_parts
            .and_then(|(_, _, _, _, _, run, _)| run)
            .map(|run| {
                (
                    run.destination,
                    run.direction.destination(),
                    (run.elapsed_secs * 10.0).floor() as i32,
                    (run.expected_secs * 10.0).round() as i32,
                )
            }),
        amount: machine_parts
            .and_then(|(_, amount, _, _, _, _, _)| amount)
            .map(|a| a.0),
        disabled_seconds: machine_parts
            .map(|(machine, ..)| machine.disabled_for.ceil().max(0.0) as u16)
            .unwrap_or(0),
        known_recipes: knowledge.known_count(),
        career_stage,
        book_category: views.book.category,
        book_orders: book_orders
            .iter()
            .map(|order| (order.entity, order.label.clone(), order.success_base))
            .collect(),
        book_focus: views.book.focused_order,
        book_tab: views.book.tab,
        book_held_slot: views.book.held_slot,
        carried: carried.clone(),
        donation_box: donation_box.clone(),
        window_visitors: window_visitors.clone(),
        deliveries: deliveries.clone(),
        book_filter: views.book.filter,
        book_page: views.book.page,
        book_recipe: views.book.open_recipe,
        book_tree_open: views.book.tree_open.clone(),
        rail_recipe: views.book.rail_recipe,
        rail_category: views.book.rail_category,
        department_standing: Department::ALL
            .into_iter()
            .map(|dept| (dept, shift.standing(dept)))
            .collect(),
        ivy_standing: shift.npc_standing("Botanist Ivy"),
        shop_tab: views.shop.visible_tab(shift),
        shop: shop::ShopSnapshot::new(shift),
        accepting_orders: shift.accepting_orders,
        social_view: board.social_view.clone(),
        social_residents: social_residents.clone(),
        social_conditions: if matches!(mode, InteractionMode::Social { .. })
            || machine_parts
                .as_ref()
                .is_some_and(|(machine, ..)| machine.kind == MachineKind::MedicalSupplyIntake)
        {
            board.station_snapshot(board.social_view.department)
        } else {
            StationStatusSnapshot::default()
        },
        department_orders: department_orders.clone(),
        radio_sequence: board.radio.entries.back().map(|entry| entry.sequence),
        board: stage.clone(),
        research_points: knowledge.research_points,
        dispenser_tier: knowledge.dispenser_tier(),
        arcs: arcs.clone(),
        // Only tracked while a chamber panel is open, so no other machine pays
        // for the extra comparison.
        temperature: machine_parts
            .filter(|(machine, ..)| machine.kind == MachineKind::ReactionChamber)
            .and(loaded)
            .map(|container| panel_temperature(container.solution.temperature)),
        powered: machine_parts
            .and_then(|(_, _, _, _, thermostat, _, _)| thermostat)
            .is_some_and(|thermostat| thermostat.powered),
        hplc_report: machine_parts
            .filter(|(machine, ..)| machine.kind == MachineKind::Analyzer)
            .and_then(|(_, _, _, _, _, _, report)| report)
            .copied(),
        hplc_selection: views.hplc.selected,
    };

    if signature == previous.0 {
        return;
    }
    // An arrival, not a rebuild: the screen changed, so this panel is the one a
    // bookmark tab has just finished handing off to and should fade up. A page
    // turn or a live readout tick leaves the mode alone and must not replay the
    // entrance - `sync_panel` rebuilds far more often than the screen changes.
    let entrance = if same_screen(previous.0.mode, mode) {
        bookmarks::PanelEntrance::settled()
    } else {
        bookmarks::PanelEntrance::arriving()
    };
    let same_view = previous.0.mode == signature.mode
        && previous.0.container == signature.container
        && previous.0.container_b == signature.container_b
        && previous.0.container_c == signature.container_c
        && previous.0.book_category == signature.book_category
        && previous.0.book_tab == signature.book_tab
        && previous.0.book_held_slot == signature.book_held_slot
        && previous.0.book_filter == signature.book_filter
        && previous.0.book_page == signature.book_page
        && previous.0.book_recipe == signature.book_recipe
        && previous.0.rail_recipe == signature.rail_recipe
        && previous.0.rail_category == signature.rail_category
        && previous.0.social_view.department == signature.social_view.department
        && previous.0.social_view.compact == signature.social_view.compact
        && previous.0.shop_tab == signature.shop_tab
        && previous.0.hplc_selection == signature.hplc_selection;
    previous.into_inner().0 = signature;

    let offsets = if same_view {
        existing
            .iter()
            .flat_map(|root| views.children.iter_descendants_depth_first(root))
            .filter_map(|entity| views.panes.get(entity).ok())
            .map(|position| position.y)
            .collect()
    } else {
        Vec::new()
    };
    views.carried.0 = offsets;

    for panel in &existing {
        commands.entity(panel).despawn();
    }

    // The book covers the machine panel rather than sitting beside it: there is
    // one screen's worth of room, and a chemist reading a recipe is reading,
    // not dispensing. The claim is still theirs, so it comes straight back.
    if let InteractionMode::ReadingBook(at_machine) = mode {
        spawn_reference_book(
            &mut commands,
            &db,
            &knowledge,
            &views.book,
            at_machine.is_some(),
            career_stage,
            board.shift.succeeded,
            board
                .station
                .as_deref()
                .and_then(|station| station.config.next_milestone(knowledge.known_count())),
            &views.icons,
            entrance,
            &carried,
            &book_orders,
        );
        return;
    }
    if matches!(mode, InteractionMode::Social { .. }) {
        let station_conditions = board.station_snapshot(board.social_view.department);
        spawn_social_directory(
            &mut commands,
            &board.social_view,
            &social_residents,
            shift,
            &views.icons,
            entrance,
            &station_conditions,
            &department_orders,
        );
        return;
    }
    if open_machine.is_none() {
        return;
    }
    let Some((machine, amount, buffer, hopper, thermostat, agitation, hplc_report)) = machine_parts
    else {
        return;
    };

    // Only the machines that actually run a recipe. A grinder, an analyzer, a
    // locker, a delivery window and the standing board have nothing to read a
    // formula against.
    let rail = matches!(
        machine.kind,
        MachineKind::ChemMaster5000 | MachineKind::MixingChamber | MachineKind::ReactionChamber
    );

    commands
        .spawn((
            // Full-screen flex wrapper so the panel stays centred at any
            // resolution without hardcoded offsets.
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            GlobalZIndex(30),
            PanelRoot,
            crate::capture::CapturePanel,
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|screen| {
            // The card and the reference rail sit side by side as two equal
            // halves, so the width cap moves out here onto the pair. Left on
            // the card it would be per-child, and the card would refuse to
            // yield any room for the rail on a narrow screen - the row would
            // simply overflow.
            //
            // `Stretch` rather than `Center` so the two halves are the same
            // height as each other, which is most of what makes them read as a
            // matched pair rather than a panel with something bolted beside it.
            screen
                .spawn(Node {
                    max_width: percent(96),
                    // A cap, not a fixed height, so a short panel like the
                    // Reaction Chamber's stays a short box rather than a
                    // full-screen column of empty background. The rail has a
                    // fixed height of its own, so its tabs never resize the pair.
                    max_height: percent(90),
                    align_items: AlignItems::Stretch,
                    column_gap: px(12),
                    ..default()
                })
                .with_children(|screen| {
                    screen
                        .spawn((
                            Node {
                                // Its own authored width, rail or no rail. The rail is
                                // a small box set beside it, not a second half, so the
                                // machine keeps the size it was designed at.
                                width: px(
                                    if matches!(
                                        machine.kind,
                                        MachineKind::ChemMaster5000
                                            | MachineKind::StandingBoard
                                            | MachineKind::MixingChamber
                                    ) {
                                        1040
                                    } else {
                                        760
                                    },
                                ),
                                // Shrinkable so the rail beside it gets its share at
                                // 1366x768 and on a Steam Deck; `width` above is the
                                // preferred size, not a floor, without this.
                                min_width: px(0),
                                flex_direction: FlexDirection::Column,
                                padding: UiRect::all(px(18)),
                                row_gap: px(10),
                                border: UiRect::all(px(2)),
                                border_radius: BorderRadius::all(px(8)),
                                ..default()
                            },
                            BackgroundColor(PANEL_BG),
                            shell_chrome(machine_accent(machine.kind)),
                            crate::tutorial::GuidePanelHost,
                        ))
                        .with_children(|panel| {
                            let accent = machine_accent(machine.kind);
                            panel
                                .spawn(Node {
                                    width: percent(100),
                                    justify_content: JustifyContent::SpaceBetween,
                                    align_items: AlignItems::Center,
                                    ..default()
                                })
                                .with_children(|header| {
                                    header.spawn(row()).with_children(|title| {
                                        title.spawn((
                                            Node {
                                                width: px(10),
                                                height: px(10),
                                                margin: UiRect::right(px(6)),
                                                border_radius: BorderRadius::all(px(5)),
                                                ..default()
                                            },
                                            BackgroundColor(accent),
                                            BoxShadow::new(
                                                accent.with_alpha(0.7),
                                                px(0),
                                                px(0),
                                                px(1),
                                                px(8),
                                            ),
                                        ));
                                        title.spawn(heading(machine.kind.label()));
                                    });
                                    header.spawn(styled_button(
                                        "Close  (Esc)",
                                        PanelAction::Close,
                                        ButtonTone::Utility,
                                    ));
                                });
                            panel.spawn(accent_rule(accent));
                            panel
                                .spawn((
                                    Node {
                                        width: percent(100),
                                        // Capped, never grown: a body that grew to fill
                                        // its half would turn every short panel - the
                                        // Reaction Chamber, an empty Mixing Chamber -
                                        // into a tall box mostly full of nothing.
                                        min_height: px(0),
                                        max_height: vh(76),
                                        flex_direction: FlexDirection::Column,
                                        row_gap: px(10),
                                        overflow: Overflow::scroll_y(),
                                        ..default()
                                    },
                                    ScrollPosition::default(),
                                    ScrollPane,
                                ))
                                .with_children(|body| {
                                    if machine.disabled_for > 0.0 {
                                        body.spawn(label(
                                            format!(
                                        "⚠ ELECTROMAGNETIC LOCKOUT - controls recovering in {:.0}s",
                                        machine.disabled_for.ceil()
                                    ),
                                            15.0,
                                            ERROR_TEXT,
                                        ));
                                    }

                                    match machine.kind {
                                        MachineKind::ChemMaster5000 => {
                                            chemmaster5000_body(
                                                body,
                                                &db,
                                                &knowledge,
                                                amount,
                                                loaded_entity,
                                                loaded,
                                                marked,
                                                reacting,
                                                &views.icons,
                                                &views.amount,
                                            );
                                        }
                                        MachineKind::MixingChamber => {
                                            mixing::body(
                                                body,
                                                &db,
                                                open_machine.unwrap(),
                                                buffer,
                                                loaded_entity,
                                                loaded,
                                                loaded_entity_b,
                                                loaded_b,
                                                agitation,
                                                &views.packaging,
                                                &views.amount,
                                                &views.targets,
                                                std::array::from_fn(|index| {
                                                    views
                                                        .mixing_scroll
                                                        .iter()
                                                        .find(|(area, _)| area.0 == index)
                                                        .map_or(0.0, |(_, position)| position.y)
                                                }),
                                            );
                                        }
                                        MachineKind::Analyzer => {
                                            if let Some(snapshot) =
                                                open_machine.and_then(|e| views.reports.get(e).ok())
                                            {
                                                if loaded_entity == Some(snapshot.item)
                                                    && loaded.is_some_and(|c| {
                                                        snapshot.report.matches(&c.solution, &db)
                                                    })
                                                {
                                                    body.spawn(styled_button(
                                                        "Print Report",
                                                        PanelAction::PrintReport(
                                                            snapshot.report.id,
                                                        ),
                                                        ButtonTone::Primary,
                                                    ));
                                                }
                                            }
                                            analyzer_body(
                                                body,
                                                &db,
                                                &knowledge,
                                                loaded,
                                                hplc_report,
                                                buffer,
                                                views.hplc.selected,
                                            );
                                        }
                                        MachineKind::Grinder => {
                                            grinder_body(
                                                body,
                                                &db,
                                                catalog.as_deref(),
                                                hopper,
                                                loaded_entity,
                                                loaded,
                                                marked,
                                                reacting,
                                            );
                                        }
                                        MachineKind::DeliveryWindow => {
                                            delivery_window_body(
                                                body,
                                                &db,
                                                [
                                                    (
                                                        MachineSlot::A,
                                                        loaded_entity,
                                                        loaded,
                                                        marked,
                                                        reacting,
                                                    ),
                                                    (
                                                        MachineSlot::B,
                                                        loaded_entity_b,
                                                        loaded_b,
                                                        marked_b,
                                                        reacting_b,
                                                    ),
                                                    (
                                                        MachineSlot::C,
                                                        loaded_entity_c,
                                                        loaded_c,
                                                        marked_c,
                                                        reacting_c,
                                                    ),
                                                ],
                                                &window_visitors,
                                                &deliveries,
                                            );
                                        }
                                        MachineKind::StandingBoard => {
                                            let radio_scroll = board.radio_scroll_state();
                                            standing_board_body(
                                                body,
                                                shift,
                                                &stage,
                                                &arcs,
                                                &board.radio,
                                                radio_scroll,
                                                board.station.as_deref(),
                                                catalog.as_deref(),
                                                knowledge.known_count(),
                                                &views.shop,
                                                &views.icons,
                                                board
                                                    .security
                                                    .as_deref()
                                                    .map(|case| case.text.as_str())
                                                    .unwrap_or(""),
                                            );
                                        }
                                        MachineKind::ReactionChamber => {
                                            heater_body(
                                                body,
                                                &db,
                                                &knowledge,
                                                thermostat,
                                                loaded_entity,
                                                loaded,
                                                reacting,
                                            );
                                        }
                                        MachineKind::MedicalSupplyIntake => {
                                            medical::intake_body(
                                                body,
                                                &views.icons,
                                                &board.station_snapshot(Department::Medical),
                                                donation_box.as_ref().expect("intake box snapshot"),
                                            );
                                        }
                                        MachineKind::Locker => {
                                            let store_key =
                                                crate::local_input::presentation::binding_label(
                                                    "{interact}",
                                                    views
                                                        .settings
                                                        .as_deref()
                                                        .map_or(KeyCode::KeyE, |s| {
                                                            s.bindings.interact
                                                        }),
                                                    views.instructions.as_deref(),
                                                );
                                            locker_body(body, &stored, &store_key);
                                        }
                                        MachineKind::Mailbox => {
                                            mailbox_body(body, &stored, &deliveries);
                                        }
                                    }
                                });
                            carried_footer(
                                panel,
                                &views.icons,
                                machine.kind,
                                views.book.held_slot,
                                &carried,
                                [
                                    loaded_entity.is_some(),
                                    loaded_entity_b.is_some(),
                                    loaded_entity_c.is_some(),
                                ],
                            );
                        });

                    if rail {
                        let book_key = crate::local_input::presentation::binding_label(
                            "{book}",
                            views
                                .settings
                                .as_deref()
                                .map_or(KeyCode::KeyB, |settings| settings.bindings.book),
                            views.instructions.as_deref(),
                        );
                        machine_reference_rail(
                            screen,
                            &db,
                            &knowledge,
                            &views.book,
                            &views.icons,
                            &book_key,
                            &book_orders,
                        );
                    }
                });
        });
}

/// Lab service controls, the shop and the station's radio history share one
/// screen. Relationship records live in the anytime Social screen.
///
/// One panel rather than a modal, exactly like the old shift board: this is
/// per-player `InteractionMode`, and a modal would trap one chemist on a
/// summary screen while the other was still working the counter.
#[allow(clippy::too_many_arguments)]
fn standing_board_body(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    stage: &BoardStage,
    arcs: &[ArcHeadline],
    radio: &RadioLog,
    radio_scroll: RadioScrollState,
    station: Option<&StationData>,
    catalog: Option<&ProduceCatalog>,
    recipes_known: usize,
    shop_view: &ShopView,
    icons: &BookIconAssets,
    security_text: &str,
) {
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(20),
            row_gap: px(16),
            ..default()
        })
        .with_children(|columns| {
            columns
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(12),
                    flex_grow: 1.0,
                    flex_basis: px(330),
                    min_width: px(260),
                    ..default()
                })
                .with_children(|service| {
                    service.spawn(heading("LAB SERVICE"));
                    service.spawn(label(
                        format!("SHIFT {}", shift.shift_number),
                        14.0,
                        TEXT_SECONDARY,
                    ));
                    for arc in arcs {
                        draw_arc_warning(service, arc);
                    }
                    match stage {
                        BoardStage::Debrief(report) => {
                            draw_debrief(service, report);
                            draw_paycheck(service, shift);
                        }
                        _ => draw_sign_controls(service, shift, stage),
                    }
                    service
                        .spawn((
                            Node {
                                width: percent(100),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(10),
                                padding: UiRect::all(px(14)),
                                min_height: px(180),
                                border: UiRect::top(px(2)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            BackgroundColor(INSET_BG),
                            BorderColor::all(BOOK_ACCENT.with_alpha(0.45)),
                        ))
                        .with_children(|evidence| {
                            evidence.spawn(label("STATION INTELLIGENCE", 13.0, BOOK_ACCENT));
                            if !security_text.trim().is_empty() {
                                evidence.spawn(label(security_text, 14.0, TEXT));
                            }
                            for arc in arcs {
                                draw_arc_evidence(evidence, arc);
                            }
                            if security_text.trim().is_empty()
                                && !arcs
                                    .iter()
                                    .any(|arc| arc.resolved.is_none() || arc.cult_pending > 0)
                            {
                                evidence.spawn(label(
                                    "No investigation reports filed.",
                                    14.0,
                                    TEXT_SECONDARY,
                                ));
                            }
                        });
                });
            columns
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(10),
                    flex_grow: 1.3,
                    flex_basis: px(430),
                    min_width: px(280),
                    ..default()
                })
                .with_children(|shop_panel| {
                    shop::draw(
                        shop_panel,
                        shop_view,
                        shift,
                        icons,
                        station,
                        catalog,
                        recipes_known,
                    );
                });
        });
    panel.spawn(accent_rule(
        machine_accent(MachineKind::StandingBoard).with_alpha(0.45),
    ));
    panel.spawn(label("STATION RADIO", 13.0, TEXT_SECONDARY));
    let mut pane = panel.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            max_height: vh(16),
            overflow: Overflow::scroll_y(),
            ..default()
        },
        ScrollPosition(Vec2::new(0.0, radio_scroll.offset)),
        ScrollPane,
        RadioHistoryPane,
    ));
    if radio_scroll.at_bottom {
        pane.insert(ScrollToRadioBottom);
    }
    pane.with_children(|scroll| draw_radio_history(scroll, radio));
}

fn department_icon(department: Department) -> BookIcon {
    match department {
        Department::Medical => BookIcon::Heal,
        Department::Security => BookIcon::Controlled,
        Department::Engineering => BookIcon::ReactionChamber,
        Department::Cargo => BookIcon::Inputs,
        Department::Service => BookIcon::Orders,
        Department::Botany => BookIcon::RawReagent,
        Department::Bridge => BookIcon::Recorded,
    }
}

fn relationship_label(tier: RelationshipTier) -> &'static str {
    match tier {
        RelationshipTier::Burned => "Burned",
        RelationshipTier::Wary => "Wary",
        RelationshipTier::Neutral => "Neutral",
        RelationshipTier::Trusted => "Trusted",
    }
}

fn relationship_color(tier: RelationshipTier) -> Color {
    match tier {
        RelationshipTier::Burned => ERROR_TEXT,
        RelationshipTier::Wary => Color::srgb(0.92, 0.72, 0.34),
        RelationshipTier::Neutral => TEXT_DIM,
        RelationshipTier::Trusted => GOOD_TEXT,
    }
}

fn outcome_label(outcome: FavorOutcome) -> &'static str {
    match outcome {
        FavorOutcome::Unresolved => "No personal outcome yet",
        FavorOutcome::Helped => "You helped them",
        FavorOutcome::Compromised => "The last favor became complicated",
        FavorOutcome::Refused => "You refused their last request",
        FavorOutcome::Deceived => "Their last explanation did not hold up",
    }
}

fn personal_history_label(history: PersonalHistory) -> &'static str {
    match history {
        PersonalHistory::New => "No shared personal history yet",
        PersonalHistory::InProgress => "A personal matter is still unfolding",
        PersonalHistory::Established => "You have an established history together",
    }
}

fn standing_label(standing: i32) -> &'static str {
    if standing > 0 {
        "Good"
    } else if standing < 0 {
        "Strained"
    } else {
        "Unproven"
    }
}

fn signed_standing(standing: i32) -> String {
    if standing > 0 {
        format!("+{standing}")
    } else {
        standing.to_string()
    }
}

fn draw_department_order(pane: &mut ChildSpawnerCommands, order: &DepartmentOrderLine) {
    let accent = match order.stage {
        OrderStage::Active => BOOK_ACCENT,
        OrderStage::Waiting => Color::srgb(0.92, 0.78, 0.36),
        OrderStage::Walking => TEXT_DIM,
    };
    pane.spawn((
        Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            padding: UiRect::all(px(11)),
            row_gap: px(5),
            border: UiRect::left(px(3)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(BOOK_INSET),
        BorderColor::all(accent),
    ))
    .with_children(|card| {
        card.spawn(Node {
            align_items: AlignItems::Center,
            column_gap: px(10),
            flex_wrap: FlexWrap::Wrap,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(order.name.clone(), 15.0, TEXT));
            header.spawn(label(order.stage.label(), 11.0, accent));
        });
        match &order.detail {
            Some((plea, requirements)) => {
                card.spawn(label(plea.clone(), 13.0, TEXT_DIM));
                card.spawn(label(requirements.clone(), 14.0, BOOK_ACCENT));
                card.spawn((
                    label("", 12.0, TEXT_DIM),
                    crate::order_intake::ui::Countdown(order.entity),
                ));
            }
            None if order.stage == OrderStage::Waiting => {
                card.spawn(label(
                    "At the window. Talk to them to hear the request.",
                    12.0,
                    TEXT_DIM,
                ));
            }
            None => {
                card.spawn(label("Walking to the window.", 12.0, TEXT_DIM));
            }
        }
    });
}

/// The player-facing name for a response.
///
/// Plain verbs rather than system names: the panel is a record of a
/// conversation, so it says what the player would have said.
fn approach_answer_label(response: &crate::utility_ai::DealResponse) -> &'static str {
    use crate::utility_ai::DealResponse as R;
    match response {
        R::Cooperate => "Agree",
        R::Negotiate => "Offer less",
        R::Counteroffer { .. } => "Offer something else",
        R::Delay => "Put them off",
        R::Refuse => "Say no",
        // Named separately because they are different acts, not one act with a
        // setting: each hands over something physically different and is caught
        // by a different means.
        R::Deceive { method } => match method {
            crate::utility_ai::DeceptionMethod::Diluted => "Water it down",
            crate::utility_ai::DeceptionMethod::Substituted => "Swap it for something else",
            crate::utility_ai::DeceptionMethod::Marked => "Agree, but mark it",
        },
        R::Report => "Tell Security",
    }
}

/// What each answer actually does, in the terms the player can act on.
///
/// States the trade rather than the mechanism — no meters, no numbers. The
/// hints for `Say no` and `Tell Security` are deliberately different: refusing
/// closes the offer, reporting closes it *and* spends the player's standing
/// with the people who make such offers.
fn approach_answer_hint(response: &crate::utility_ai::DealResponse) -> &'static str {
    use crate::utility_ai::DealResponse as R;
    match response {
        R::Cooperate => "Hand over exactly what they asked for. Best terms, and they will have it.",
        R::Negotiate => "Supply part of it for part of the reward.",
        R::Counteroffer { .. } => "Offer a safer substitute instead. Worth less to them.",
        R::Delay => "Say nothing yet. They will ask again.",
        R::Refuse => "Turn them down. The offer goes away.",
        R::Deceive { method } => match method {
            crate::utility_ai::DeceptionMethod::Diluted => {
                "Hand over less than you promised. Shows up in the dose, if it is used."
            }
            crate::utility_ai::DeceptionMethod::Substituted => {
                "Hand over something else under the same label. The chemistry will not match."
            }
            crate::utility_ai::DeceptionMethod::Marked => {
                "Hand over the real thing, tagged. Traceable back to you if anyone looks."
            }
        },
        R::Report => "Take it to Security. Closes the offer and costs you off-book access.",
    }
}

fn draw_resident_record(panel: &mut ChildSpawnerCommands, resident: &ResidentSocialSnapshot) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(11)),
                row_gap: px(6),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
            BorderColor::all(relationship_color(resident.relationship.tier)),
        ))
        .with_children(|record| {
            record
                .spawn(Node {
                    align_items: AlignItems::Center,
                    column_gap: px(10),
                    flex_wrap: FlexWrap::Wrap,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(resident.name.clone(), 18.0, TEXT));
                    if resident.relationship_tracked {
                        header.spawn(label(
                            relationship_label(resident.relationship.tier).to_uppercase(),
                            11.0,
                            relationship_color(resident.relationship.tier),
                        ));
                    }
                });
            if resident.relationship_tracked {
                record.spawn(label(
                    personal_history_label(resident.relationship.personal_history),
                    12.0,
                    TEXT_DIM,
                ));
                record.spawn(label(
                    outcome_label(resident.relationship.last_outcome),
                    12.0,
                    TEXT_DIM,
                ));
            }
            // A live approach, if this person has made one. Deliberately not
            // labelled "illicit": the panel states the terms the player was
            // given and lets them judge, rather than tagging the character as
            // a criminal, which would hand the player an answer the station
            // has not earned.
            if let Some(approach) = &resident.approach {
                record.spawn(label("THEY ASKED YOU FOR", 13.0, BOOK_ACCENT));
                record.spawn(label(
                    format!("{} — {} units", approach.reagent, approach.amount),
                    13.0,
                    TEXT,
                ));
                record.spawn(label(
                    match &approach.answered {
                        Some(response) => {
                            format!("You said: {}", approach_answer_label(response))
                        }
                        None => "You have not answered yet.".to_string(),
                    },
                    12.0,
                    TEXT_DIM,
                ));
                record.spawn(wrap_row()).with_children(|choices| {
                    for option in &approach.options {
                        let chosen = approach.answered.as_ref() == Some(option);
                        let mut entity = choices.spawn(icon_control(
                            PanelAction::AnswerApproach(resident.name.clone(), option.clone()),
                            approach_answer_label(option).to_string(),
                            approach_answer_hint(option),
                            170.0,
                            52.0,
                        ));
                        entity.with_children(|card| {
                            card.spawn(label(approach_answer_label(option), 13.0, TEXT));
                        });
                        if chosen {
                            entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                        }
                    }
                });
            }

            record.spawn(label(
                "REMEMBERED DIALOGUE · NEWEST FIRST",
                13.0,
                BOOK_ACCENT,
            ));
            if resident.history.lines.is_empty() {
                record.spawn(label(
                    "No conversation with this resident has been recorded in this save.",
                    12.0,
                    TEXT_DIM,
                ));
            } else {
                for (index, line) in resident.history.lines.iter().rev().enumerate() {
                    let latest = index == 0;
                    record
                        .spawn((
                            Node {
                                width: percent(100),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(4),
                                padding: UiRect::axes(px(9), px(6)),
                                border: UiRect::left(px(2)),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(if latest {
                                Color::srgba(0.12, 0.20, 0.25, 0.95)
                            } else {
                                Color::srgba(0.11, 0.13, 0.16, 0.9)
                            }),
                            BorderColor::all(if latest { BOOK_ACCENT } else { Color::NONE }),
                        ))
                        .with_children(|entry| {
                            entry.spawn(label(
                                if latest {
                                    format!("LATEST · {}", line.timestamp_label())
                                } else {
                                    line.timestamp_label()
                                },
                                11.0,
                                if latest { BOOK_ACCENT } else { TEXT_DIM },
                            ));
                            entry.spawn(label(
                                format!("{}: {}", line.speaker, line.text),
                                12.0,
                                TEXT,
                            ));
                        });
                }
            }
        });
}

/// The station's radio history, oldest first - the same order the small
/// always-on HUD feed reads, just the whole log instead of its last few
/// lines.
///
/// Rendered declaratively from whatever snapshot `BoardView` supplied this
/// rebuild, not patched in place: `radio_scroll_state` carries the reader's
/// offset (or bottom-pinning) across each rebuild, and
/// `PanelSignature.department_standing` already forces a rebuild on
/// essentially every delivery anyway, so this is current whenever the board
/// legitimately redraws for any other reason.
#[derive(Component)]
struct RadioHistoryPane;

#[derive(Component)]
struct ScrollToRadioBottom;

fn finish_radio_auto_scroll(
    mut commands: Commands,
    mut panes: Query<(Entity, &mut ScrollPosition, &ComputedNode), With<ScrollToRadioBottom>>,
) {
    for (entity, mut position, computed) in &mut panes {
        let limit = (computed.content_size().y - computed.size().y).max(0.0);
        position.y = limit;
        // A zero limit may simply mean layout has not run for this new pane
        // yet. Leave the marker for one more frame in that case.
        if limit > 0.0 || computed.size().y > 0.0 {
            commands.entity(entity).remove::<ScrollToRadioBottom>();
        }
    }
}

fn draw_radio_history(panel: &mut ChildSpawnerCommands, radio: &RadioLog) {
    panel.spawn(label("Radio log", 15.0, TEXT));
    if radio.entries.is_empty() {
        panel.spawn(label("Nothing on the wire yet.", 12.0, TEXT_DIM));
        return;
    }
    for entry in &radio.entries {
        draw_radio_row(panel, entry);
    }
}

/// One line of radio history, shared by the board and the recent-radio overlay.
fn draw_radio_row(panel: &mut ChildSpawnerCommands, entry: &RadioEntry) {
    let accent = radio_channel_color(entry.channel);
    let message = match entry.tone {
        RadioTone::Positive => Color::srgb(0.70, 0.90, 0.72),
        RadioTone::Negative => Color::srgb(0.92, 0.76, 0.72),
        RadioTone::Neutral => TEXT,
    };
    let marker = match entry.priority {
        RadioPriority::RedAlert => "  ·  RED ALERT",
        RadioPriority::StationWide => "  ·  STATION-WIDE",
        RadioPriority::Urgent => "  ·  URGENT",
        _ if entry.announcement => "  ·  ANNOUNCEMENT",
        _ => "",
    };
    let speaker = entry.speaker.as_deref().unwrap_or("Open carrier");
    panel
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(10), px(7)),
                row_gap: px(3),
                border: UiRect::left(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.09, 0.10, 0.12, 0.86)),
            BorderColor::all(accent),
        ))
        .with_children(|row| {
            row.spawn(label(
                format!(
                    "{}  ·  {}  ·  {}{}",
                    entry.channel.tag(),
                    entry.channel.label(),
                    speaker,
                    marker
                ),
                12.0,
                accent,
            ));
            row.spawn(label(entry.text.clone(), 13.0, message));
        });
}

/// The wallet line at the top of the shop: what can be spent now, and what
/// this shift has earned that only lands once it's called.
fn draw_wallet(panel: &mut ChildSpawnerCommands, shift: &Shift) {
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(12)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|wallet| {
            wallet.spawn(label(format!("{} cr available", shift.credits), 21.0, TEXT));
            if !shift.called {
                let owed: u32 = shift.paycheck.values().sum();
                wallet.spawn(label(
                    format!("{owed} cr pending  |  paid at shift end"),
                    12.0,
                    TEXT_SECONDARY,
                ));
            }
        });
}

/// The debrief's paycheck: what was paid in, by department.
fn draw_paycheck(panel: &mut ChildSpawnerCommands, shift: &Shift) {
    let total: u32 = shift.paycheck.values().sum();
    panel.spawn(label(format!("Paycheck  ¢{total}"), 15.0, TEXT));
    for (payer, amount) in &shift.paycheck {
        panel.spawn(label(format!("  {payer}  ¢{amount}"), 12.0, TEXT_DIM));
    }
}

/// The underworld's menu. Absent until the first illicit delivery opens it
/// (`Shift::underworld_open`); a purchase arrives by courier, in person.
fn draw_underworld(panel: &mut ChildSpawnerCommands, shift: &Shift) {
    if shift.underworld_menu.is_empty() {
        return;
    }
    panel.spawn(label(
        "COURIER OFFERS",
        13.0,
        category_color(Some(Category::Illicit)),
    ));
    panel.spawn(label(
        "Paid here; delivered in person at the window.",
        13.0,
        TEXT_SECONDARY,
    ));
    for item in &shift.underworld_menu {
        let (low, high) = item.amounts;
        let caption = if low == high {
            format!("{} {low}u", item.label)
        } else {
            format!("{} {low}-{high}u", item.label)
        };
        shop::offer(
            panel,
            &caption,
            "Courier delivery",
            item.price,
            shift.credits,
            PanelAction::Underworld(item.offer),
            (!item.available).then(|| "Not yet available".to_string()),
        );
    }
}

/// One department's requisitions, priced by its standing.
fn draw_department_shop(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    department: Department,
    station: Option<&StationData>,
    recipes_known: usize,
) {
    let kinds: Vec<_> = RequisitionKind::ALL
        .into_iter()
        .filter(|kind| kind.department() == department)
        .collect();
    if kinds.is_empty() {
        return;
    }
    panel.spawn(label(
        format!(
            "{}  |  standing {}",
            department.label(),
            signed_standing(shift.standing(department))
        ),
        14.0,
        shop::accent(department),
    ));
    for kind in kinds {
        let locked = station
            .and_then(|station| station.config.requisition_unlocks_at(kind))
            .filter(|&at| recipes_known < at)
            .map(|at| format!("Unlocks at {at} recorded recipes"));
        shop::offer(
            panel,
            kind.label(),
            kind.blurb(),
            kind.price(shift),
            shift.credits,
            PanelAction::Requisition(kind),
            locked,
        );
    }
}

fn draw_department_sellers(
    panel: &mut ChildSpawnerCommands,
    shift: &Shift,
    department: Department,
    catalog: Option<&ProduceCatalog>,
    station: Option<&StationData>,
) {
    match department {
        Department::Botany => {
            if let Some(catalog) = catalog {
                let packs = catalog.packs().iter().map(|pack| {
                    (
                        pack.label.clone(),
                        pack.blurb.clone(),
                        pack.cost,
                        PanelAction::NpcPack(NpcRequisitionKind::IvyPack(pack.id)),
                    )
                });
                let crops = catalog.iter().filter(|kind| kind.plantable).map(|kind| {
                    (
                        format!("Grow {}", kind.name),
                        format!(
                            "Ivy plants a bed of {} for Chemistry. When it is ripe, {} go to the Shared Storage locker. That bed is not feeding Service meanwhile, and Botany takes {} at most.",
                            kind.name,
                            crate::utility_ai::CROP_REQUEST_YIELD,
                            crate::utility_ai::MAX_CROP_REQUESTS,
                        ),
                        crate::shift::CROP_REQUEST_COST,
                        PanelAction::NpcPack(NpcRequisitionKind::IvyCrop(kind.id)),
                    )
                });
                let items: Vec<_> = packs.chain(crops).collect();
                draw_seller_section(
                    panel,
                    "Botanist Ivy",
                    shift.npc_standing("Botanist Ivy"),
                    shift.credits,
                    "Sells themed packs, or grows you a crop, off her own trust.",
                    &items,
                );
            }
        }
        Department::Cargo => {
            if let Some(station) = station {
                let mut items: Vec<_> = station
                    .config
                    .supply
                    .personal_packs
                    .iter()
                    .enumerate()
                    .map(|(index, pack)| {
                        (
                            pack.label.clone(),
                            pack.blurb.clone(),
                            pack.cost,
                            PanelAction::NpcPack(NpcRequisitionKind::SatoPack(GlasswarePackId(
                                index as u32,
                            ))),
                        )
                    })
                    .collect();
                items.push((
                    "Water Gun".to_string(),
                    "Cheap and weak. Fires a broad airborne spray; nearby bodies share its dose, and missed liquid falls onto the floor."
                        .to_string(),
                    WATER_GUN_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::SatoWaterGun),
                ));
                draw_seller_section(
                    panel,
                    "Miner Sato",
                    shift.npc_standing("Miner Sato"),
                    shift.credits,
                    "Sells glassware directly, off his own trust - faster than waiting on the deficit check.",
                    &items,
                );
            }
        }
        Department::Engineering => draw_seller_section(
            panel,
            "Tech Lindqvist",
            shift.npc_standing("Tech Lindqvist"),
            shift.credits,
            "Sells chemistry delivery tools, an overclock coil, and heavy melee tools.",
            &[
                (
                    "Overclock Coil".to_string(),
                    "Temporarily doubles the chamber's heating rate. Repurchasing tops up charges."
                        .to_string(),
                    OVERCLOCK_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistOverclock),
                ),
                (
                    "Syringe Gun".to_string(),
                    "A syringe with real range - draws and injects from well beyond arm's reach."
                        .to_string(),
                    SYRINGE_GUN_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistSyringeGun),
                ),
                (
                    "Pressure Sprayer".to_string(),
                    "A pressurized sprayer with a longer airborne arc. Nearby bodies share its broad spray; missed liquid lands on the floor."
                        .to_string(),
                    PRESSURE_SPRAYER_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistPressureSprayer),
                ),
                (
                    "Chemical Jet".to_string(),
                    "Fires a narrow 5u chemical jet. Aim its falling arc at bodies or exposed surfaces; missed liquid becomes a floor spill.".to_string(),
                    CHEMICAL_JET_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistChemicalJet),
                ),
                (
                    "Emergency Axe".to_string(),
                    crate::combat::MeleeKind::Axe.description().to_string(),
                    AXE_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistAxe),
                ),
                (
                    "Wrench".to_string(),
                    "Heavy steel. A slow swing that lands hard.".to_string(),
                    WRENCH_COST,
                    PanelAction::NpcPack(NpcRequisitionKind::LindqvistWrench),
                ),
            ],
        ),
        Department::Security => draw_seller_section(
            panel,
            crate::social::BEX,
            shift.npc_standing(crate::social::BEX),
            shift.credits,
            "Issues defensive melee tools to a chemist the Warden trusts to use them.",
            &[(
                "Security Baton".to_string(),
                "Light and quick, with a little more reach than a fist.".to_string(),
                BATON_COST,
                PanelAction::NpcPack(NpcRequisitionKind::BexBaton),
            ), (
                "Defensive Staff".to_string(),
                crate::combat::MeleeKind::Staff.description().to_string(),
                STAFF_COST,
                PanelAction::NpcPack(NpcRequisitionKind::BexStaff),
            )],
        ),
        // Bridge trades in information, not supplies, so it has no shop —
        // the same as Medical and Service.
        Department::Medical | Department::Service | Department::Bridge => {}
    }
}

/// One NPC's own personal shop - the individual-standing sibling of
/// [`draw_department_shop`], spending [`Shift::npc_standing`] rather than a
/// department average. Phase 1 has exactly one seller; a second one
/// generalizes this into a loop the same way `draw_department_shop` loops
/// `Department::ALL`, rather than hardcoding Ivy by name here.
/// One NPC's own personal shop - the individual-standing sibling of
/// [`draw_department_shop`], spending [`Shift::npc_standing`] rather than a
/// department average. Generic over the seller: `items` is already resolved
/// to `(label, blurb, cost, action)` tuples by the caller, since each
/// seller's own catalog (Ivy's produce packs, Sato's glassware packs,
/// Lindqvist's single tool) has a genuinely different payload shape with no
/// shared cross-seller RON schema.
fn draw_seller_section(
    panel: &mut ChildSpawnerCommands,
    seller_name: &str,
    seller_standing: i32,
    credits: u32,
    seller_blurb: &str,
    items: &[(String, String, i32, PanelAction)],
) {
    if items.is_empty() {
        return;
    }

    panel.spawn(label(
        format!(
            "{seller_name}  ·  standing {}",
            signed_standing(seller_standing)
        ),
        14.0,
        TEXT,
    ));
    for (item_label, blurb, cost, action) in items {
        shop::offer(
            panel,
            item_label,
            blurb,
            crate::shift::price_at(*cost, seller_standing),
            credits,
            action.clone(),
            None,
        );
    }
    panel.spawn(label(seller_blurb, 12.0, TEXT_SECONDARY));
}

/// The sign, and the second stage that ends the shift.
fn draw_sign_controls(panel: &mut ChildSpawnerCommands, shift: &Shift, stage: &BoardStage) {
    panel.spawn(label(
        match stage {
            BoardStage::Open => "Taking requests.",
            BoardStage::WrappingUp { clear: false } => {
                "Sign is down. Someone is still at the counter - serve them, or wait them out."
            }
            BoardStage::WrappingUp { clear: true } => {
                "Sign is down and the counter is clear. Call it whenever you're ready."
            }
            // Drawn by `draw_debrief` instead; this function is never reached
            // with one.
            BoardStage::Debrief(_) => "",
        },
        13.0,
        TEXT_DIM,
    ));
    panel.spawn(wrap_row()).with_children(|row| {
        let caption = if shift.accepting_orders {
            "Stop taking requests"
        } else {
            "Start taking requests"
        };
        row.spawn(styled_button(
            caption,
            PanelAction::ToggleAcceptingOrders,
            if shift.accepting_orders {
                ButtonTone::ToggleOn
            } else {
                ButtonTone::Primary
            },
        ));

        // Only live once the sign is down *and* nobody is left waiting. Drawn
        // dead rather than hidden while the counter is busy, for the same
        // reason an unaffordable requisition is: a button that appears out of
        // nowhere is a button the player never learns exists.
        if let BoardStage::WrappingUp { clear } = stage {
            row.spawn(styled_button(
                "Call it a shift",
                PanelAction::CallItAShift,
                if *clear {
                    ButtonTone::Caution
                } else {
                    ButtonTone::Disabled
                },
            ));
        }
    });
}

/// The end-of-shift debrief.
///
/// Everything on it is a *difference* - this shift against the one before,
/// never the career total, which the HUD already shows and which nobody needs
/// two readouts of. That is the whole point of the beat: a career total only
/// ever goes up, so it can never tell you whether the last hour went well.
///
/// A panel body rather than a full-screen modal, deliberately. The world is
/// still running behind it: crew who were already at the counter are still
/// waiting, the arc is still drifting, and in co-op the other chemist is very
/// possibly still working. Stopping the game to show a summary would make
/// reading it a cost.
fn draw_debrief(panel: &mut ChildSpawnerCommands, report: &ShiftReport) {
    panel.spawn(label(
        format!("SHIFT {} - DEBRIEF", report.number),
        18.0,
        TEXT,
    ));

    if report.is_quiet() {
        panel.spawn(label(
            "Nothing came in and nothing went out. Some shifts are like that.",
            13.0,
            TEXT_DIM,
        ));
    } else {
        panel.spawn(label(
            format!(
                "Delivered {}   ·   botched {}",
                report.delivered, report.botched
            ),
            15.0,
            if report.botched > report.delivered {
                ERROR_TEXT
            } else {
                TEXT
            },
        ));
    }

    if report.recipes > 0 {
        panel.spawn(label(
            format!(
                "{} new {} written up.",
                report.recipes,
                if report.recipes == 1 {
                    "recipe"
                } else {
                    "recipes"
                }
            ),
            13.0,
            GOOD_TEXT,
        ));
    }
    if report.research != 0 {
        // "Banked", not "earned": hints and dispenser tiers come out of the
        // same pot, so a productive shift that spent everything nets zero and
        // a shift that only shopped goes negative. See `ShiftReport::research`.
        panel.spawn(label(
            format!("Research banked  {:+}", report.research),
            13.0,
            if report.research < 0 { TEXT_DIM } else { TEXT },
        ));
    }

    if let Some(change) = report.condition_change {
        let (text, tone) = match change {
            ConditionChange::Improved => (
                "Station condition improved during this shift. Quality Chemistry support is making a difference.",
                GOOD_TEXT,
            ),
            ConditionChange::Deteriorated => (
                "Station condition deteriorated during this shift. Outstanding Chemistry support needs priority.",
                ERROR_TEXT,
            ),
        };
        panel.spawn(label(text, 13.0, tone));
    }

    panel.spawn(label("Standing", 15.0, TEXT));
    if report.standing.is_empty() {
        panel.spawn(label("  Nobody's opinion moved.", 12.0, TEXT_DIM));
    } else {
        for (department, delta) in &report.standing {
            panel.spawn(label(
                format!("  {}  {:+}", department.label(), delta),
                13.0,
                if *delta < 0 { ERROR_TEXT } else { GOOD_TEXT },
            ));
        }
    }

    panel.spawn(label(
        "Spend what you've earned before you open up again - requisitions are below.",
        12.0,
        TEXT_DIM,
    ));
    panel.spawn(row()).with_children(|row| {
        row.spawn(styled_button(
            "Open up again",
            PanelAction::OpenUpAgain,
            ButtonTone::Primary,
        ));
    });
}

/// The campaign notice at the top of the standing board.
///
/// Says as little as the station actually knows. At [`Reveal::Suspected`] that
/// is only "something is wrong" - [`ArcHeadline::name`] is `None` and there is
/// nothing here that could give the answer away early.
/// Only current threats get a headline. Resolved arcs remain in campaign history.
fn draw_arc_warning(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.cleanup_only || arc.resolved == Some(true) {
        return;
    }
    let title = if arc.resolved == Some(false) {
        "STATION LOST".to_string()
    } else if let Some(name) = &arc.name {
        format!("ALERT - {name}")
    } else {
        "ALERT - SOMETHING IS ABOARD".to_string()
    };
    let accent = Color::srgb(1.0, 0.68, 0.54);
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(12)),
                border: UiRect::left(px(3)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.17, 0.10, 0.09)),
            BorderColor::all(accent),
        ))
        .with_children(|notice| {
            notice.spawn(label(title, 15.0, accent));
            notice.spawn(label(
                if arc.resolved == Some(false) {
                    "Command has stopped answering."
                } else {
                    "A current threat has been reported on the station. Review the leads below."
                },
                13.0,
                TEXT,
            ));
        });
}

fn draw_arc_evidence(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.resolved.is_some() && arc.cult_pending == 0 {
        return;
    }
    if !arc.cleanup_only && arc.resolved.is_none() {
        let detail = if arc.module {
            "Reported out on the station. Investigate the physical evidence.".to_string()
        } else if arc.name.is_none() {
            "Command has not identified the threat. Departments are filing unexplained requests."
                .to_string()
        } else if arc.total > 0 && arc.support_only {
            format!(
                "Support reports: {} / {}. Findings point toward direct intervention.",
                arc.countered, arc.total
            )
        } else if arc.total > 0 {
            format!(
                "Countermeasures: {} / {}. Departments are requesting the rest.",
                arc.countered, arc.total
            )
        } else {
            "Departments are investigating.".to_string()
        };
        panel.spawn(label(detail, 14.0, TEXT_SECONDARY));
    }
    if arc.incidents > 0 && arc.resolved.is_none() {
        let status = if arc.finale_active {
            "Chapel rite active - sealing required before the countdown ends."
        } else if arc.treated_incidents >= crate::cult::FINALE_WARDS {
            "Source exposed - the Chapel focus can be confronted."
        } else if arc.treated_incidents >= 3 {
            "Outer wards failing - the pattern is drawing toward a source."
        } else if arc.treated_incidents > 0 {
            "Pattern emerging - direct intervention is weakening it."
        } else {
            "Ritual signs documented - none neutralised yet."
        };
        panel.spawn(label(format!("Case file: {status}"), 14.0, TEXT));
    }
    if let (Some(case), None) = (&arc.case_line, arc.resolved) {
        panel.spawn(label(format!("Case file: {case}"), 14.0, TEXT));
    }
    if !arc.exposed.is_empty() && arc.resolved.is_none() {
        panel.spawn(label(
            format!("Persons of interest: {}.", arc.exposed.join(", ")),
            14.0,
            TEXT,
        ));
    }
    draw_cult_cleanup(panel, arc);
}

fn draw_cult_cleanup(panel: &mut ChildSpawnerCommands, arc: &ArcHeadline) {
    if arc.cult_sites > 0 {
        let cleanup = if arc.cult_pending == 0 {
            "Cleanup: all known sites cleared.".to_string()
        } else {
            format!(
                "Cleanup: {} sites remain ({} spent). Space Cleaner for residue; empty hands for spent shrines, caches and banners.",
                arc.cult_pending, arc.cult_spent
            )
        };
        panel.spawn(label(cleanup, 12.0, TEXT_DIM));
        if let Some(site) = &arc.cult_next {
            panel.spawn(label(
                format!("Next cleanup report: {site}."),
                12.0,
                TEXT_DIM,
            ));
        }
    }
}

/// Fixed cell width for every base-stock chip. One size rather than a size
/// parameter per panel: this is the only panel that calls [`chip_grid`] so
/// far, and a shared constant is one fewer thing for a future caller to get
/// wrong when it does too.
const BASE_STOCK_CHIP_WIDTH: f32 = 150.0;

/// Every dispensable reagent, grouped by [`ChemFamily`] in display order and
/// alphabetised within each group - the grid a chemist actually wants to
/// scan, instead of one alphabetised wall of ~30 names.
fn base_stock_groups(db: &ChemDb) -> Vec<(&'static str, Vec<GridChip<PanelAction>>)> {
    ChemFamily::ALL
        .into_iter()
        .filter_map(|family| {
            let mut reagents: Vec<&chem_sim::Reagent> = db
                .reagents
                .dispensable()
                .filter(|r| r.family == family)
                .collect();
            if reagents.is_empty() {
                return None;
            }
            reagents.sort_by(|a, b| a.name.cmp(&b.name));
            let chips = reagents
                .into_iter()
                .map(|r| GridChip {
                    label: r.name.clone(),
                    swatch: Color::srgb(r.color[0], r.color[1], r.color[2]),
                    action: PanelAction::Dispense(r.id),
                    selected: false,
                })
                .collect();
            Some((family.label(), chips))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn chemmaster5000_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    amount: Option<&DispenseAmount>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
    icons: &BookIconAssets,
    draft: &mixing::AmountDraft,
) {
    let selected = amount.map(|a| a.0).unwrap_or(Units::whole(10));

    panel.spawn(wrap_row()).with_children(|strip| {
        fact_chip(
            strip,
            icons,
            BookIcon::ChemMaster,
            "CM-5000",
            "ChemMaster compounder",
            "Station reagent supply and live sample workstation.",
            BOOK_ACCENT,
        );
        fact_chip(
            strip,
            icons,
            BookIcon::Inputs,
            selected.to_string(),
            "Transfer volume",
            "Each reagent control dispenses this exact amount into the loaded vessel.",
            BOOK_ACCENT,
        );
        fact_chip(
            strip,
            icons,
            BookIcon::Research,
            knowledge.research_points.to_string(),
            "Research bank",
            "Research is retained here for chemistry method development.",
            Color::srgb(0.76, 0.68, 0.96),
        );
        fact_chip(
            strip,
            icons,
            BookIcon::Recorded,
            format!(
                "{}/{}",
                knowledge.known_count(),
                db.reactions.recipe_count()
            ),
            "Recorded methods",
            "Methods currently documented in the chemistry field manual.",
            GOOD_TEXT,
        );
        fact_chip(
            strip,
            icons,
            BookIcon::Purity,
            format!("{:.0}%", knowledge.dispense_purity() * 100.0),
            "Stock purity",
            "Purity of every reagent this unit dispenses. Reactions inherit it, \
             so each step built on impure stock carries the loss forward.",
            if knowledge.next_upgrade_cost().is_none() {
                GOOD_TEXT
            } else {
                HPLC_IMPURITY
            },
        );
        if let Some(container) = loaded {
            fact_chip(
                strip,
                icons,
                BookIcon::Purity,
                format!("{:.0}%", container.solution.average_purity() * 100.0),
                "Average purity",
                "Volume-weighted purity of everything in the loaded vessel.",
                HPLC_CLEAN,
            );
            fact_chip(
                strip,
                icons,
                BookIcon::Temperature,
                container.solution.temperature.to_string(),
                "Sample temperature",
                "Live temperature of the loaded vessel.",
                Color::srgb(0.95, 0.55, 0.32),
            );
        }
    });

    panel
        .spawn(Node {
            width: percent(100),
            align_items: AlignItems::FlexStart,
            column_gap: px(12),
            ..default()
        })
        .with_children(|workspace| {
            workspace
                .spawn(Node {
                    flex_basis: percent(0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                    ..default()
                })
                .with_children(|controls| {
                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Inputs,
                        "METERED TRANSFER",
                        "Choose the exact volume used by every stock control.",
                        |section| {
                            const STEPS: [i32; 5] = [1, 5, 10, 25, 50];
                            section.spawn(wrap_row()).with_children(|row| {
                                for step in STEPS {
                                    let units = Units::whole(step);
                                    let mut entity = row.spawn(styled_button(
                                        format!("{step}u"),
                                        PanelAction::SetAmount(units),
                                        ButtonTone::Choice,
                                    ));
                                    if units == selected {
                                        entity.insert(Selected);
                                    }
                                }
                                let custom = !STEPS.iter().any(|s| Units::whole(*s) == selected);
                                mixing::amount_field(
                                    row,
                                    draft,
                                    if custom {
                                        selected.to_string()
                                    } else {
                                        "Custom".into()
                                    },
                                    custom,
                                );
                            });
                        },
                    );

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Purity,
                        "COLUMN CALIBRATION",
                        "Better filtration media raises the purity of everything \
                         this unit dispenses.",
                        |section| {
                            let tier = knowledge.dispenser_tier();
                            let max = Knowledge::max_dispenser_tier();
                            section.spawn(label(
                                format!(
                                    "Tier {tier} of {max}   •   dispensing at {:.0}%",
                                    knowledge.dispense_purity() * 100.0
                                ),
                                13.0,
                                TEXT,
                            ));
                            // Same rule as the hint purchase: only offer the
                            // button when it can actually go through.
                            match knowledge.next_upgrade_cost() {
                                None => {
                                    section.spawn(label(
                                        "Fully calibrated. Stock dispenses clean.",
                                        12.0,
                                        GOOD_TEXT,
                                    ));
                                }
                                Some(cost) if knowledge.research_points >= cost => {
                                    section.spawn(styled_button(
                                        format!("Recalibrate  ({cost} research)"),
                                        PanelAction::UpgradeDispenser,
                                        ButtonTone::Primary,
                                    ));
                                }
                                Some(cost) => {
                                    section.spawn(label(
                                        format!(
                                            "Needs {cost} research to recalibrate \
                                             to {:.0}%.",
                                            DISPENSE_PURITY
                                                .get(tier as usize + 1)
                                                .copied()
                                                .unwrap_or(1.0)
                                                * 100.0
                                        ),
                                        12.0,
                                        TEXT_DIM,
                                    ));
                                }
                            }
                        },
                    );

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::RawReagent,
                        "BASE STOCK MANIFOLD",
                        "Select a reagent by swatch and name; it enters the loaded vessel.",
                        |section| {
                            chip_grid(section, BASE_STOCK_CHIP_WIDTH, base_stock_groups(db));
                        },
                    );

                    instrument_card(
                        controls,
                        icons,
                        BookIcon::Research,
                        "METHOD ARCHIVE",
                        "Research controls remain secondary to live compounding.",
                        |section| {
                            section.spawn(label(
                                format!("{} research banked", knowledge.research_points),
                                13.0,
                                TEXT,
                            ));
                            // Debug-only: the handler on the other end
                            // (`knowledge::handle_unlock_all`) is compiled
                            // out of release builds too, so this would be a
                            // button that silently did nothing in a shipped
                            // game rather than the playtest shortcut it looks
                            // like.
                            #[cfg(debug_assertions)]
                            if knowledge.known_count() < db.reactions.recipe_count() {
                                section.spawn(styled_button(
                                    "PLAYTEST: unlock all chemistry",
                                    PanelAction::UnlockAll,
                                    ButtonTone::Caution,
                                ));
                            }
                        },
                    );
                });

            workspace
                .spawn(Node {
                    width: px(318),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    ..default()
                })
                .with_children(|sample| {
                    chemmaster_sample_card(
                        sample,
                        db,
                        icons,
                        container_entity,
                        loaded,
                        marked,
                        reacting,
                    );
                });
        });
}

fn instrument_card(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    title: &'static str,
    explanation: &'static str,
    build: impl FnOnce(&mut ChildSpawnerCommands),
) {
    panel
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(4),
            row_gap: px(2),
            ..default()
        })
        .with_children(|heading| {
            heading
                .spawn(icon_badge(title, explanation, 30.0))
                .with_children(|badge| {
                    badge.spawn(icon_image(
                        icons,
                        icon,
                        19.0,
                        machine_accent(MachineKind::ChemMaster5000),
                    ));
                });
            heading.spawn(label(
                title,
                12.0,
                section_title_color(MachineKind::ChemMaster5000),
            ));
            heading.spawn(label(explanation, 12.0, TEXT_DIM));
        });
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(9)),
                row_gap: px(5),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(BOOK_INSET),
            BorderColor::all(Color::srgba(0.25, 0.34, 0.42, 0.80)),
        ))
        .with_children(build);
}

#[allow(clippy::too_many_arguments)]
fn chemmaster_sample_card(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    icons: &BookIconAssets,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    instrument_card(
        panel,
        icons,
        BookIcon::MixingChamber,
        "LIVE SAMPLE",
        "The vessel is the primary ChemMaster 5000 instrument.",
        |section| {
            section
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::Center,
                    padding: UiRect::vertical(px(8)),
                    ..default()
                })
                .with_children(|center| {
                    beaker_preview_sized(center, container_entity, 146.0, 214.0);
                });

            let Some(container) = loaded else {
                section.spawn(label("NO VESSEL LOADED", 14.0, TEXT_DIM));
                section.spawn(label(
                    "Carry a beaker to the ChemMaster 5000 and press E.",
                    11.0,
                    TEXT_DIM,
                ));
                return;
            };

            section.spawn(label(
                format!(
                    "{}  |  {} / {}",
                    container.kind.label(),
                    container.solution.total_volume(),
                    container.kind.capacity()
                ),
                15.0,
                TEXT,
            ));

            if let Some(marked) = marked.filter(|marked| !marked.0.trim().is_empty()) {
                section.spawn(label(format!("MARKED: \"{}\"", marked.0), 12.0, LABEL_INK));
            }

            section.spawn(wrap_row()).with_children(|facts| {
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Ph,
                    format!("{:.2}", container.solution.ph()),
                    "Sample pH",
                    "Live acidity or alkalinity of the full vessel.",
                    Color::srgb(0.58, 0.72, 0.96),
                );
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Purity,
                    format!("{:.0}%", container.solution.average_purity() * 100.0),
                    "Average purity",
                    "Volume-weighted purity across the loaded mixture.",
                    HPLC_CLEAN,
                );
                fact_chip(
                    facts,
                    icons,
                    BookIcon::Temperature,
                    container.solution.temperature.to_string(),
                    "Sample temperature",
                    "Live vessel temperature; some reactions require an authored range.",
                    Color::srgb(0.95, 0.55, 0.32),
                );
            });

            if container.solution.is_empty() {
                section.spawn(label("VESSEL EMPTY", 12.0, TEXT_DIM));
            } else {
                section.spawn(label("REAGENT PROFILE", 12.0, TEXT_DIM));
                for (reagent, quantity) in container.solution.iter() {
                    let definition = db.reagents.get(reagent);
                    let [r, g, b] = definition.color;
                    section.spawn(row()).with_children(|token| {
                        token.spawn(swatch_chip(Color::srgb(r, g, b)));
                        token.spawn(label(definition.name.clone(), 12.0, TEXT));
                        token.spawn(label(quantity.to_string(), 12.0, BOOK_ACCENT));
                        token.spawn(label(
                            format!("{:.0}%", container.solution.purity_of(reagent) * 100.0),
                            11.0,
                            TEXT_DIM,
                        ));
                    });
                }
            }

            if reacting {
                section
                    .spawn(icon_badge(
                        "Reaction active",
                        "The mixture is still processing; its composition remains live.",
                        42.0,
                    ))
                    .with_children(|status| {
                        status.spawn(icon_image(icons, BookIcon::DirectMix, 18.0, GOOD_TEXT));
                        status.spawn(label("PROCESSING", 13.0, GOOD_TEXT));
                    });
            }

            section.spawn(row()).with_children(|actions| {
                actions.spawn(styled_button(
                    "Eject vessel",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                hold_to_empty(actions, "Empty vessel", MachineSlot::A);
            });
        },
    );
}

/// The reaction chamber's target-temperature dial.
///
/// Only one is ever alive: a client only ever has one panel open, unlike
/// `settings::Knob`, which has to tell several simultaneous sliders apart.
#[derive(Component)]
pub(crate) struct TempSlider;

/// The filled portion of [`TempSlider`], resized to match the live target.
#[derive(Component)]
struct TempSliderFill;

/// The number printed above [`TempSlider`].
#[derive(Component)]
struct TempSliderReadout;

/// The value a chemist is currently dragging the dial to, before the server
/// has echoed it back - so their own view never fights their own input
/// waiting on a round trip. `None` the rest of the time, when the track just
/// shows whatever `Thermostat.target` has replicated.
#[derive(Resource, Default)]
struct ThermostatDrag(Option<f32>);

const TEMP_SLIDER_TRACK_HEIGHT: f32 = 18.0;

/// Where `kelvin` sits along the dial, as 0..=1.
fn temp_fraction_of(kelvin: f32) -> f32 {
    ((kelvin - TEMPERATURE_MIN) / (TEMPERATURE_MAX - TEMPERATURE_MIN)).clamp(0.0, 1.0)
}

/// The temperature `fraction` of the way along the dial.
fn temp_at_fraction(fraction: f32) -> f32 {
    TEMPERATURE_MIN + (TEMPERATURE_MAX - TEMPERATURE_MIN) * fraction.clamp(0.0, 1.0)
}

#[derive(Clone, Debug, PartialEq)]
struct ChamberForecast {
    product: String,
    target: String,
    ph_target: Option<PhTarget>,
    lines: Vec<String>,
    ready: bool,
    hazardous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PhTarget {
    min: f32,
    max: f32,
    optimum: Option<f32>,
}

fn reaction_is_hazardous(reaction: &chem_sim::Reaction, temperature: Kelvin) -> bool {
    reaction.effects.iter().any(|effect| {
        matches!(
            effect,
            chem_sim::ReactionEffect::Explosion(_)
                | chem_sim::ReactionEffect::ExplosionProfile { .. }
                | chem_sim::ReactionEffect::Pulse { .. }
                | chem_sim::ReactionEffect::PulseProfile { .. }
                | chem_sim::ReactionEffect::Emp(_)
                | chem_sim::ReactionEffect::EmpProfile { .. }
                | chem_sim::ReactionEffect::Electric(_)
                | chem_sim::ReactionEffect::ElectricProfile { .. }
        )
    }) || (reaction.is_overheated(temperature)
        && matches!(reaction.overheat, chem_sim::Overheat::Detonate { .. }))
}

/// Whether `solution` currently satisfies every gating condition
/// (`Reaction::max_scale`) of some reaction with a destructive effect - the
/// same "which reactions can run right now" test `chem_sim::is_reacting`
/// uses internally, widened past rated reactions so an instantaneous
/// hazardous reaction is still caught for the one tick before it resolves.
///
/// Deliberately not gated on `Knowledge`, unlike the REACTION MONITOR's
/// forecast (`represented_chamber_reactions`/`chamber_forecast`): this is a
/// physical read of the beaker, the same category of fact as
/// `Solution::color` or `chem_sim::is_reacting`, not a spoiler of the recipe
/// book - it names no product or recipe, only "something in here is
/// dangerous."
fn solution_is_hazardous(solution: &chem_sim::Solution, reactions: &chem_sim::ReactionSet) -> bool {
    reactions.iter().any(|reaction| {
        reaction.max_scale(solution).is_some()
            && reaction_is_hazardous(reaction, solution.temperature)
    })
}

fn chamber_target(reaction: &chem_sim::Reaction) -> String {
    let mut controls = Vec::new();
    match (reaction.min_temp, reaction.max_temp) {
        (Some(minimum), Some(maximum)) => {
            controls.push(format!("{:.0}–{:.0}K", minimum.0, maximum.0));
        }
        (Some(minimum), None) => controls.push(format!("≥{:.0}K", minimum.0)),
        (None, Some(maximum)) => controls.push(format!("≤{:.0}K", maximum.0)),
        (None, None) => {}
    }
    match (reaction.min_ph, reaction.max_ph) {
        (Some(minimum), Some(maximum)) => controls.push(format!("pH {minimum:.1}–{maximum:.1}")),
        (Some(minimum), None) => controls.push(format!("pH ≥{minimum:.1}")),
        (None, Some(maximum)) => controls.push(format!("pH ≤{maximum:.1}")),
        (None, None) => {}
    }
    if let Some(minimum) = reaction.min_purity {
        controls.push(format!("≥{:.0}% pure", minimum * 100.0));
    }
    if controls.is_empty() {
        "ambient".to_string()
    } else {
        controls.join("  ·  ")
    }
}

fn ph_target(reaction: &chem_sim::Reaction) -> Option<PhTarget> {
    (reaction.min_ph.is_some() || reaction.max_ph.is_some()).then_some(PhTarget {
        min: reaction.min_ph.unwrap_or(0.0),
        max: reaction.max_ph.unwrap_or(14.0),
        optimum: reaction.optimal_ph,
    })
}

fn represented_chamber_reactions<'a>(
    db: &'a ChemDb,
    knowledge: &Knowledge,
    solution: &chem_sim::Solution,
) -> Vec<&'a chem_sim::Reaction> {
    let mut candidates: Vec<_> = db
        .reactions
        .iter()
        .filter(|reaction| {
            reaction.process.is_ambient()
                && knowledge.is_known(reaction.id)
                && reaction
                    .reactants
                    .iter()
                    .all(|(reagent, _)| solution.volume_of(*reagent).is_positive())
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| product_name(db, a.id).cmp(&product_name(db, b.id)))
    });
    candidates
}

fn highest_priority<'a>(reactions: &[&'a chem_sim::Reaction]) -> Option<&'a chem_sim::Reaction> {
    reactions.iter().copied().fold(None, |selected, reaction| {
        Some(match selected {
            Some(current) if current.priority >= reaction.priority => current,
            _ => reaction,
        })
    })
}

/// The best known ambient method represented by the loaded ingredients.
/// Locked methods remain absent: feedback helps execute earned knowledge
/// without disclosing the recipe book.
fn chamber_forecast(
    db: &ChemDb,
    knowledge: &Knowledge,
    solution: &chem_sim::Solution,
) -> Option<ChamberForecast> {
    let ingredients_present = |reaction: &chem_sim::Reaction| {
        reaction.process.is_ambient()
            && reaction
                .reactants
                .iter()
                .all(|(reagent, _)| solution.volume_of(*reagent).is_positive())
    };
    let candidates: Vec<&chem_sim::Reaction> =
        represented_chamber_reactions(db, knowledge, solution)
            .into_iter()
            .filter(|reaction| ingredients_present(reaction))
            .collect();
    let active: Vec<&chem_sim::Reaction> = candidates
        .iter()
        .copied()
        .filter(|reaction| reaction.max_scale(solution).is_some())
        .collect();
    let reaction = highest_priority(&active).or_else(|| highest_priority(&candidates))?;
    let ready = reaction.max_scale(solution).is_some();
    let mut lines = Vec::new();
    let temperature = solution.temperature;

    if let Some(minimum) = reaction.min_temp {
        if temperature < minimum {
            lines.push(format!(
                "Temperature low: {temperature}; heat to at least {minimum}."
            ));
        }
    }
    if let Some(maximum) = reaction.max_temp {
        if temperature > maximum {
            lines.push(format!(
                "Temperature high: {temperature}; cool to {maximum} or below."
            ));
        }
    }
    let ph = solution.ph();
    match (reaction.min_ph, reaction.max_ph) {
        (Some(minimum), _) if ph < minimum => lines.push(format!(
            "pH too acidic: {ph:.1}; add basic buffer to reach {minimum:.1} or above."
        )),
        (_, Some(maximum)) if ph > maximum => lines.push(format!(
            "pH too alkaline: {ph:.1}; add acidic buffer to reach {maximum:.1} or below."
        )),
        _ if reaction.min_ph.is_some() || reaction.max_ph.is_some() => lines.push(format!(
            "pH {ph:.1} is inside the operating range{}.",
            reaction
                .optimal_ph
                .map(|optimum| format!("; optimum {optimum:.1}"))
                .unwrap_or_default()
        )),
        _ => {}
    }
    let purity = solution.average_purity();
    if let Some(minimum) = reaction.min_purity {
        if purity < minimum {
            lines.push(format!(
                "Input purity too low: {:.0}%; requires {:.0}%.",
                purity * 100.0,
                minimum * 100.0
            ));
        } else {
            lines.push(format!(
                "Input purity {:.0}% meets the {:.0}% minimum.",
                purity * 100.0,
                minimum * 100.0
            ));
        }
    }
    for higher in candidates
        .iter()
        .copied()
        .filter(|other| other.priority > reaction.priority)
    {
        let missing: Vec<&str> = higher
            .catalysts
            .iter()
            .filter(|(reagent, amount)| !solution.contains_at_least(*reagent, *amount))
            .map(|(reagent, _)| db.reagents.get(*reagent).name.as_str())
            .collect();
        if !missing.is_empty() {
            lines.push(format!(
                "Safer {} route blocked: missing {}.",
                product_name(db, higher.id),
                missing.join(", ")
            ));
        }
    }
    if ready {
        let rate = reaction
            .step_limit(1.0, temperature)
            .map(|amount| format!("approximately {amount} reaction-u/s"))
            .unwrap_or_else(|| "instant once conditions are met".to_string());
        lines.push(format!(
            "Process ready: {rate}; predicted output purity {:.0}%.",
            reaction.product_purity(solution) * 100.0
        ));
    }
    if reaction.is_overheated(temperature) {
        lines.push("DANGER: batch is beyond its authored overheat threshold.".to_string());
    }
    let hazardous = reaction_is_hazardous(reaction, temperature);
    if hazardous {
        lines.push("DANGER: this method releases explosive energy.".to_string());
    }

    Some(ChamberForecast {
        product: product_name(db, reaction.id),
        target: chamber_target(reaction),
        ph_target: ph_target(reaction),
        lines,
        ready,
        hazardous,
    })
}

fn ph_fraction(ph: f32) -> f32 {
    (ph / 14.0).clamp(0.0, 1.0)
}

/// Keeps a fixed-width marker visible at both clipped ends of the pH track.
fn ph_marker_percent(ph: f32) -> f32 {
    1.0 + ph_fraction(ph) * 98.0
}

/// The acidic/basic buffer pair shared by every machine that offers one.
fn ph_buffer_buttons(parent: &mut ChildSpawnerCommands, slot: MachineSlot) {
    parent.spawn(row()).with_children(|buttons| {
        buttons.spawn(styled_button(
            "Acidic buffer -1 pH",
            PanelAction::AdjustPh(slot, true),
            ButtonTone::Utility,
        ));
        buttons.spawn(styled_button(
            "Basic buffer +1 pH",
            PanelAction::AdjustPh(slot, false),
            ButtonTone::Utility,
        ));
    });
}

fn buffer_guidance(forecast: Option<&ChamberForecast>, ph: f32) -> String {
    if let Some(line) = forecast.and_then(|forecast| {
        forecast
            .lines
            .iter()
            .find(|line| line.contains("add acidic buffer") || line.contains("add basic buffer"))
    }) {
        return line.clone();
    }
    let Some(target) = forecast.and_then(|forecast| forecast.ph_target) else {
        return "Buffer: no adjustment indicated.".to_string();
    };
    let Some(optimum) = target.optimum else {
        return "Buffer: pH is inside the operating range.".to_string();
    };
    if ph > optimum + 0.05 {
        format!(
            "pH is usable; add acidic buffer toward the {optimum:.1} optimum for better purity."
        )
    } else if ph < optimum - 0.05 {
        format!("pH is usable; add basic buffer toward the {optimum:.1} optimum for better purity.")
    } else {
        format!("Buffer: pH is at the {optimum:.1} optimum.")
    }
}

fn ph_gauge(section: &mut ChildSpawnerCommands, ph: f32, target: Option<PhTarget>) {
    section
        .spawn((
            Node {
                position_type: PositionType::Relative,
                width: percent(100),
                height: px(14),
                margin: UiRect::vertical(px(5)),
                border_radius: BorderRadius::all(px(7)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(Color::srgb(0.10, 0.11, 0.14)),
        ))
        .with_children(|track| {
            for (width, color) in [
                (43.0, Color::srgb(0.82, 0.30, 0.23)),
                (14.0, Color::srgb(0.30, 0.76, 0.39)),
                (43.0, Color::srgb(0.34, 0.38, 0.86)),
            ] {
                track.spawn((
                    Node {
                        width: percent(width),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(color),
                ));
            }
            if let Some(target) = target {
                track.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(ph_fraction(target.min) * 100.0),
                        width: percent((ph_fraction(target.max) - ph_fraction(target.min)) * 100.0),
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.95, 0.97, 1.0, 0.34)),
                ));
                if let Some(optimum) = target.optimum {
                    track.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(ph_marker_percent(optimum)),
                            width: px(2),
                            height: percent(100),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(1.0, 1.0, 1.0)),
                    ));
                }
            }
            track.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(ph_marker_percent(ph)),
                    width: px(4),
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.06, 0.07, 0.09)),
            ));
        });
}

/// Reaction-chamber instrument panel. It exposes the actual process controls
/// and forecasts known methods without pretending the chamber owns buffer
/// reservoirs: buffers still have to be prepared and added as reagents.
fn heater_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    thermostat: Option<&Thermostat>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    reacting: bool,
) {
    let thermostat = thermostat.copied().unwrap_or_default();
    let current = loaded.map(|container| container.solution.temperature);
    let forecast =
        loaded.and_then(|container| chamber_forecast(db, knowledge, &container.solution));

    panel
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                "PROCESS CONTROLS",
                12.0,
                section_title_color(MachineKind::ReactionChamber),
            ));
            header.spawn(styled_button(
                if thermostat.powered {
                    "● Chamber on"
                } else {
                    "○ Chamber off"
                },
                PanelAction::TogglePower,
                if thermostat.powered {
                    ButtonTone::ToggleOn
                } else {
                    ButtonTone::Utility
                },
            ));
        });

    panel
        .spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Row,
            column_gap: px(8),
            ..default()
        })
        .with_children(|controls| {
            controls
                .spawn((
                    Node {
                        flex_basis: percent(0),
                        flex_grow: 1.15,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(SECTION_BG),
                ))
                .with_children(|thermal| {
                    thermal.spawn(label("THERMAL CONTROL", 13.0, section_title_color(MachineKind::ReactionChamber)));
                    thermal
                        .spawn(Node {
                            width: percent(100),
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::End,
                            ..default()
                        })
                        .with_children(|readout| {
                            readout.spawn(label(
                                current
                                    .map(|value| format!("Reading  {:.0} K", value.0))
                                    .unwrap_or_else(|| "Reading  - K".to_string()),
                                15.0,
                                Color::srgb(0.66, 0.78, 0.92),
                            ));
                            readout.spawn((
                                Text::new(format!("Target  {:.0} K", thermostat.target.0)),
                                TextFont::from_font_size(14.0),
                                TextColor(Color::srgb(0.52, 0.75, 0.96)),
                                TempSliderReadout,
                            ));
                        });

                    thermal
                        .spawn((
                            Button,
                            Node {
                                position_type: PositionType::Relative,
                                width: percent(100),
                                height: px(TEMP_SLIDER_TRACK_HEIGHT),
                                margin: UiRect::vertical(px(8)),
                                border_radius: BorderRadius::all(
                                    px(TEMP_SLIDER_TRACK_HEIGHT / 2.0),
                                ),
                                ..default()
                            },
                            BackgroundColor(Color::srgb(0.08, 0.09, 0.12)),
                            TempSlider,
                            crate::settings::NavigableSlider,
                            PreserveButtonBackground,
                        ))
                        .with_children(|track| {
                            track.spawn((
                                Node {
                                    width: percent(temp_fraction_of(thermostat.target.0) * 100.0),
                                    height: percent(100),
                                    border_radius: BorderRadius::all(px(
                                        TEMP_SLIDER_TRACK_HEIGHT / 2.0
                                    )),
                                    ..default()
                                },
                                BackgroundColor(BUTTON_ACTIVE),
                                TempSliderFill,
                            ));
                        });
                    thermal.spawn(label(
                        format!("{TEMPERATURE_MIN:.0} K                                    {TEMPERATURE_MAX:.0} K"),
                        12.0,
                        TEXT_DIM,
                    ));
                });

            controls
                .spawn((
                    Node {
                        flex_basis: percent(0),
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(SECTION_BG),
                ))
                .with_children(|quality| {
                    quality.spawn(label("SOLUTION CONTROL", 13.0, section_title_color(MachineKind::ReactionChamber)));
                    if let Some(container) = loaded {
                        let ph = container.solution.ph();
                        quality.spawn(label(
                            format!(
                                "pH  {:.2}       purity  {:.0}%",
                                ph,
                                container.solution.average_purity() * 100.0
                            ),
                            15.0,
                            TEXT,
                        ));
                        ph_gauge(quality, ph, forecast.as_ref().and_then(|f| f.ph_target));
                        let guidance = buffer_guidance(forecast.as_ref(), ph);
                        quality.spawn(label(guidance, 13.0, TEXT_DIM));
                        ph_buffer_buttons(quality, MachineSlot::A);
                    } else {
                        quality.spawn(label("pH  -       purity  -", 15.0, TEXT_DIM));
                        ph_gauge(quality, 7.0, None);
                        quality.spawn(label("Load a beaker to begin monitoring.", 13.0, TEXT_DIM));
                    }
                });
        });

    panel.spawn(label(
        "REACTION MONITOR",
        13.0,
        section_title_color(MachineKind::ReactionChamber),
    ));
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(14)),
                row_gap: px(12),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|monitor| match loaded {
            Some(container) => {
                let represented = represented_chamber_reactions(db, knowledge, &container.solution);
                if represented.is_empty() {
                    monitor.spawn(label(
                        "No known ambient method is represented by this sample.",
                        14.0,
                        TEXT_SECONDARY,
                    ));
                }
                for reaction in represented.into_iter().take(3) {
                    let ready = reaction.max_scale(&container.solution).is_some();
                    let hazardous = reaction_is_hazardous(reaction, container.solution.temperature);
                    let tone = if hazardous {
                        Color::srgb(1.0, 0.68, 0.54)
                    } else if ready {
                        GOOD_TEXT
                    } else {
                        Color::srgb(1.0, 0.78, 0.42)
                    };
                    monitor
                        .spawn(Node {
                            width: percent(100),
                            flex_direction: FlexDirection::Column,
                            row_gap: px(7),
                            ..default()
                        })
                        .with_children(|method| {
                            method
                                .spawn(Node {
                                    width: percent(100),
                                    flex_wrap: FlexWrap::Wrap,
                                    align_items: AlignItems::Center,
                                    column_gap: px(12),
                                    row_gap: px(6),
                                    ..default()
                                })
                                .with_children(|header| {
                                    header.spawn(label(product_name(db, reaction.id), 17.0, TEXT));
                                    header
                                        .spawn((
                                            Node {
                                                padding: UiRect::axes(px(8), px(4)),
                                                border_radius: BorderRadius::all(px(4)),
                                                ..default()
                                            },
                                            BackgroundColor(tone.with_alpha(0.10)),
                                        ))
                                        .with_children(|status| {
                                            status.spawn(label(
                                                if hazardous {
                                                    "HAZARD"
                                                } else if ready {
                                                    "READY"
                                                } else {
                                                    "BLOCKED"
                                                },
                                                12.0,
                                                tone,
                                            ));
                                        });
                                });
                            method.spawn(label(chamber_target(reaction), 14.0, TEXT_SECONDARY));
                        });
                }
                if let Some(forecast) = &forecast {
                    monitor.spawn(accent_rule(
                        machine_accent(MachineKind::ReactionChamber).with_alpha(0.35),
                    ));
                    monitor
                        .spawn(label(
                            format!("NEXT STEP  /  {}", forecast.product),
                            13.0,
                            section_title_color(MachineKind::ReactionChamber),
                        ))
                        .insert(TooltipSource::new(
                            &forecast.product,
                            format!(
                                "{}  |  {}",
                                if forecast.hazardous {
                                    "Hazardous method"
                                } else if forecast.ready {
                                    "Conditions ready"
                                } else {
                                    "Conditions blocked"
                                },
                                forecast.target,
                            ),
                        ));
                    for line in forecast.lines.iter().take(3) {
                        let danger = line.starts_with("DANGER:");
                        monitor
                            .spawn((
                                Node {
                                    width: percent(100),
                                    align_items: AlignItems::Start,
                                    column_gap: px(9),
                                    ..default()
                                },
                                BackgroundColor(Color::NONE),
                            ))
                            .with_children(|guidance| {
                                guidance.spawn((
                                    Node {
                                        width: px(4),
                                        height: px(4),
                                        margin: UiRect::top(px(7)),
                                        flex_shrink: 0.0,
                                        ..default()
                                    },
                                    BackgroundColor(if danger {
                                        Color::srgb(1.0, 0.68, 0.54)
                                    } else {
                                        machine_accent(MachineKind::ReactionChamber)
                                    }),
                                ));
                                guidance.spawn((
                                    label(
                                        line,
                                        14.0,
                                        if danger {
                                            Color::srgb(1.0, 0.68, 0.54)
                                        } else {
                                            TEXT
                                        },
                                    ),
                                    Node {
                                        flex_grow: 1.0,
                                        flex_basis: px(0),
                                        flex_shrink: 1.0,
                                        min_width: px(0),
                                        ..default()
                                    },
                                ));
                            });
                    }
                }
            }
            None => {
                monitor.spawn(label(
                    "Load a sample to forecast known methods.",
                    14.0,
                    TEXT_SECONDARY,
                ));
            }
        });

    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            section.spawn(row()).with_children(|preview_row| {
                beaker_preview(preview_row, container_entity);
                preview_row
                    .spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                        flex_grow: 1.0,
                        ..default()
                    })
                    .with_children(|beaker| {
                        beaker
                            .spawn(Node {
                                width: percent(100),
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                ..default()
                            })
                            .with_children(|header| {
                                header.spawn(label(
                                    loaded
                                        .map(|container| {
                                            format!(
                                                "BEAKER   {} / {}",
                                                container.solution.total_volume(),
                                                container.kind.capacity()
                                            )
                                        })
                                        .unwrap_or_else(|| "BEAKER   - / -".to_string()),
                                    13.0,
                                    TEXT,
                                ));
                                header.spawn(styled_button(
                                    "Eject",
                                    PanelAction::Eject(MachineSlot::A),
                                    ButtonTone::Utility,
                                ));
                            });
                        if let Some(container) = loaded {
                            if container.solution.is_empty() {
                                beaker.spawn(label("Empty.", 12.0, TEXT_DIM));
                            } else {
                                beaker.spawn(wrap_row()).with_children(|contents| {
                                    for (reagent, amount) in container.solution.iter() {
                                        contents.spawn(label(
                                            format!(
                                                "{amount} {}   ",
                                                db.reagents.get(reagent).name
                                            ),
                                            11.0,
                                            TEXT_DIM,
                                        ));
                                    }
                                });
                            }
                        } else {
                            beaker.spawn(label("Carry a beaker over and press E.", 12.0, TEXT_DIM));
                        }
                        if reacting {
                            beaker.spawn(label("◌ Reaction in progress", 13.0, GOOD_TEXT));
                        }
                    });
            });
        });
}

/// Drags the reaction chamber's dial while the mouse is held on it.
///
/// The same shape as `settings::drag_sliders`, but scoped to a specific
/// machine over the network rather than a local resource: dragging writes
/// `SetTargetTemperature` requests, and the server - not this system - is
/// what actually moves `Thermostat.target`. Only one [`TempSlider`] is ever
/// alive at once, so unlike `drag_sliders` this never has to work out *which*
/// track a press landed on.
fn drag_thermostat_slider(
    mouse: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window>,
    track: Query<(&Interaction, &ComputedNode, &UiGlobalTransform), With<TempSlider>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut held: Local<bool>,
    mut drag: ResMut<ThermostatDrag>,
    mut set_target: MessageWriter<SetTargetTemperature>,
) {
    if !mouse.pressed(MouseButton::Left) {
        *held = false;
        drag.0 = None;
        return;
    }
    let Ok((interaction, node, transform)) = track.single() else {
        // No slider on screen - the panel is closed, or showing a different
        // machine - so there is nothing to drag and nothing to keep held.
        *held = false;
        drag.0 = None;
        return;
    };
    if !*held {
        *held = *interaction != Interaction::None;
    }
    if !*held {
        return;
    }
    let Some(InteractionMode::UsingMachine(machine)) = modes.iter().next().copied() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let Some(local) = node.normalize_point(*transform, cursor * window.scale_factor()) else {
        return;
    };
    let value = temp_at_fraction(local.x + 0.5);
    if drag.0 != Some(value) {
        drag.0 = Some(value);
        set_target.write(SetTargetTemperature {
            machine,
            target: Kelvin(value),
        });
    }
}

/// Keeps the dial's fill and printed value on the live target.
fn step_thermostat_slider(
    mut adjustments: MessageReader<crate::settings::AdjustFocusedSlider>,
    tracks: Query<(), With<TempSlider>>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    thermostats: Query<&Thermostat>,
    mut target: MessageWriter<SetTargetTemperature>,
) {
    let Some(InteractionMode::UsingMachine(machine)) = modes.iter().next().copied() else {
        adjustments.clear();
        return;
    };
    let Ok(thermostat) = thermostats.get(machine) else {
        adjustments.clear();
        return;
    };
    for adjustment in adjustments.read() {
        if tracks.contains(adjustment.entity) {
            target.write(SetTargetTemperature {
                machine,
                target: Kelvin(
                    (thermostat.target.0 + adjustment.direction.signum() * 5.0)
                        .clamp(TEMPERATURE_MIN, TEMPERATURE_MAX),
                ),
            });
        }
    }
}

/// Keeps the dial's fill and printed value on the live target.
///
/// Reads the locally-held drag value first, so the dragging chemist's own
/// view never fights their own input while it waits on a round trip to the
/// server; falls back to the replicated `Thermostat.target` otherwise, which
/// is what draws it correctly the instant the panel opens, before any drag
/// has happened at all.
fn sync_thermostat_slider(
    drag: Res<ThermostatDrag>,
    thermostats: Query<&Thermostat>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    mut fills: Query<&mut Node, With<TempSliderFill>>,
    mut readouts: Query<&mut Text, With<TempSliderReadout>>,
) {
    let value = match drag.0 {
        Some(value) => Some(value),
        None => match modes.iter().next().copied() {
            Some(InteractionMode::UsingMachine(machine)) => thermostats
                .get(machine)
                .ok()
                .map(|thermostat| thermostat.target.0),
            _ => None,
        },
    };
    let Some(value) = value else {
        return;
    };
    for mut node in &mut fills {
        node.width = percent(temp_fraction_of(value) * 100.0);
    }
    for mut text in &mut readouts {
        let wanted = format!("{value:.0}K");
        if text.0 != wanted {
            text.0 = wanted;
        }
    }
}

/// Two beaker slots sharing one buffer, rather than the single slot every
/// other machine has: pull a reagent from Beaker A into the buffer, then push
/// it into Beaker B, without ejecting one to swap the other in.
const HPLC_CLEAN: Color = Color::srgb(0.24, 0.86, 0.58);
const HPLC_IMPURITY: Color = Color::srgb(0.96, 0.62, 0.20);
const HPLC_INVERSE: Color = Color::srgb(0.88, 0.12, 0.48);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HplcProfile {
    Clean,
    Impure,
    Recoverable,
}

impl HplcProfile {
    fn of(purity: f32, recoverable: bool) -> Self {
        if recoverable {
            Self::Recoverable
        } else if purity < 0.98 {
            Self::Impure
        } else {
            Self::Clean
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Clean => "CLEAN",
            Self::Impure => "IMPURITY",
            Self::Recoverable => "INVERSE",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Clean => HPLC_CLEAN,
            Self::Impure => HPLC_IMPURITY,
            Self::Recoverable => HPLC_INVERSE,
        }
    }
}

fn selected_hplc_reagent(
    solution: &chem_sim::Solution,
    requested: Option<ReagentId>,
) -> Option<ReagentId> {
    requested
        .filter(|reagent| solution.volume_of(*reagent).is_positive())
        .or_else(|| solution.iter().next().map(|(reagent, _)| reagent))
}

fn hplc_cell(text: impl Into<String>, width: f32, size: f32, color: Color) -> impl Bundle {
    (
        Node {
            width: px(width),
            flex_shrink: 0.0,
            align_self: AlignSelf::Stretch,
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            ..default()
        },
        children![(
            Text::new(text.into()),
            TextFont::from_font_size(size),
            TextColor(color),
        )],
    )
}

/// A compact chromatogram. The x position is a stable presentation band, not
/// a fake scientific mass measurement; height is the reagent's share and the
/// orange cap is the measured impurity fraction. Authored inverse material is
/// magenta because the HPLC can recover its paired useful reagent.
fn hplc_graph(
    section: &mut ChildSpawnerCommands,
    db: &ChemDb,
    solution: &chem_sim::Solution,
    selected: ReagentId,
) {
    let bands: Vec<_> = solution.iter().collect();
    let total = solution.total_volume().as_f32().max(0.01);

    section
        .spawn((
            Node {
                position_type: PositionType::Relative,
                width: percent(100),
                height: px(164),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.045, 0.052, 0.065)),
        ))
        .with_children(|graph| {
            graph.spawn((
                Text::new("ABSORBANCE"),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
                Node {
                    position_type: PositionType::Absolute,
                    left: px(8),
                    top: px(5),
                    ..default()
                },
            ));
            graph.spawn((
                Text::new("RETENTION  →"),
                TextFont::from_font_size(12.0),
                TextColor(TEXT_DIM),
                Node {
                    position_type: PositionType::Absolute,
                    right: px(8),
                    bottom: px(3),
                    ..default()
                },
            ));

            for bottom in [42.0, 82.0, 122.0] {
                graph.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(30),
                        bottom: px(bottom),
                        width: percent(94),
                        height: px(1),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.50, 0.56, 0.65, 0.14)),
                ));
            }
            graph.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(30),
                    bottom: px(22),
                    width: percent(94),
                    height: px(2),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.70, 0.74, 0.80)),
            ));
            graph.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(29),
                    bottom: px(22),
                    width: px(2),
                    height: px(126),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.70, 0.74, 0.80)),
            ));

            for (index, (reagent, amount)) in bands.iter().copied().enumerate() {
                let definition = db.reagents.get(reagent);
                let purity = solution.purity_of(reagent);
                let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
                let position = 10.0 + 82.0 * (index as f32 + 0.5) / bands.len() as f32;
                let height = (34.0 + amount.as_f32() / total * 92.0).clamp(34.0, 126.0);

                if reagent == selected {
                    graph.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(position - 2.5),
                            bottom: px(22),
                            width: percent(5),
                            height: px(126),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.25, 0.92, 0.58, 0.10)),
                    ));
                }

                // Total measured band. Impure and inverse-capable material
                // carry their diagnostic colour behind the clean fraction.
                graph.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(position),
                        bottom: px(23),
                        width: px(9),
                        height: px(height),
                        ..default()
                    },
                    BackgroundColor(profile.color()),
                ));
                if profile == HplcProfile::Impure {
                    graph.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: percent(position),
                            bottom: px(23),
                            width: px(5),
                            height: px((height * purity).max(3.0)),
                            ..default()
                        },
                        BackgroundColor(HPLC_CLEAN),
                    ));
                }
                graph.spawn((
                    Text::new((index + 1).to_string()),
                    TextFont::from_font_size(12.0),
                    TextColor(if reagent == selected {
                        HPLC_CLEAN
                    } else {
                        TEXT_DIM
                    }),
                    Node {
                        position_type: PositionType::Absolute,
                        left: percent(position),
                        bottom: px(3),
                        ..default()
                    },
                ));
            }
        });
}

fn analyzer_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    loaded: Option<&Container>,
    report: Option<&HplcReport>,
    chamber: Option<&Buffer>,
    requested_selection: Option<ReagentId>,
) {
    let selected = loaded
        .and_then(|container| selected_hplc_reagent(&container.solution, requested_selection));
    // A hint, not the gate: the server re-derives this exactly. Rejects are
    // everything but the selected band plus the share of it that is lost.
    let blocked = chamber
        .zip(loaded)
        .zip(selected)
        .is_some_and(|((chamber, loaded), selected)| {
            let band = loaded.solution.volume_of(selected).as_f32();
            let lost = if db.reagents.get(selected).recovers_to.is_some() {
                0.4
            } else {
                0.1
            };
            let rejects = loaded.solution.total_volume().as_f32() - band + band * lost;
            rejects > chamber.0.available_volume().as_f32()
        });

    panel
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|header| {
            header.spawn(label("HPLC / MASS PROFILE", 12.0, GOOD_TEXT));
            if let Some(reagent) = selected {
                let definition = db.reagents.get(reagent);
                let text = definition
                    .recovers_to
                    .as_deref()
                    .and_then(|key| db.reagents.id_of(key))
                    .map(|recovered| format!("Recover {}", db.reagents.get(recovered).name))
                    .unwrap_or_else(|| format!("Purify {}", definition.name));
                header.spawn(styled_button(
                    text,
                    PanelAction::Purify(reagent),
                    ButtonTone::Primary,
                ));
            }
        });

    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            let Some(container) = loaded else {
                section.spawn(label(
                    "INPUT SAMPLE   -   no container loaded. Carry one over and press E.",
                    14.0,
                    TEXT_DIM,
                ));
                return;
            };
            if container.solution.is_empty() {
                section.spawn(label(
                    "INPUT SAMPLE   -   container is empty.",
                    14.0,
                    TEXT_DIM,
                ));
                section.spawn(styled_button(
                    "Eject",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                return;
            }
            let selected = selected.expect("a non-empty solution has a selectable reagent");

            section.spawn(label(
                format!(
                    "INPUT SAMPLE   {} / {}   •   pH {:.2}   •   {:.0}% average purity",
                    container.solution.total_volume(),
                    container.kind.capacity(),
                    container.solution.ph(),
                    container.solution.average_purity() * 100.0,
                ),
                13.0,
                TEXT,
            ));
            hplc_graph(section, db, &container.solution, selected);
            section.spawn(wrap_row()).with_children(|legend| {
                for (name, color) in [
                    ("■ clean fraction", HPLC_CLEAN),
                    ("■ impurity", HPLC_IMPURITY),
                    ("■ recoverable inverse", HPLC_INVERSE),
                    ("▯ selected band", Color::srgb(0.45, 0.95, 0.68)),
                ] {
                    legend.spawn(label(name, 12.0, color));
                }
            });

            section
                .spawn(Node {
                    width: percent(100),
                    padding: UiRect::axes(px(8), px(3)),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn(hplc_cell("BAND / REAGENT", 250.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("VOLUME", 100.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("PURITY", 90.0, 12.0, TEXT_DIM));
                    row.spawn(hplc_cell("PROFILE", 130.0, 12.0, TEXT_DIM));
                });

            section
                .spawn((
                    Node {
                        width: percent(100),
                        max_height: px(154),
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    ScrollPane,
                ))
                .with_children(|table| {
                    for (index, (reagent, amount)) in container.solution.iter().enumerate() {
                        let definition = db.reagents.get(reagent);
                        let purity = container.solution.purity_of(reagent);
                        let profile = HplcProfile::of(purity, definition.recovers_to.is_some());
                        let is_selected = reagent == selected;
                        let (background, border) =
                            button_colors(ButtonTone::Choice, Interaction::None, is_selected);
                        let mut row = table.spawn((
                            Button,
                            Node {
                                width: percent(100),
                                min_height: px(30),
                                padding: UiRect::axes(px(8), px(4)),
                                align_items: AlignItems::Center,
                                border: UiRect::all(px(1)),
                                ..default()
                            },
                            BackgroundColor(background),
                            BorderColor::all(border),
                            ButtonTone::Choice,
                            PanelAction::SelectHplc(reagent),
                        ));
                        if is_selected {
                            row.insert(Selected);
                        }
                        row.with_children(|row| {
                            let [r, g, b] = definition.color;
                            row.spawn(hplc_cell(
                                format!("{:02}   {}", index + 1, definition.name),
                                250.0,
                                13.0,
                                Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55),
                            ));
                            row.spawn(hplc_cell(amount.to_string(), 100.0, 13.0, TEXT));
                            row.spawn(hplc_cell(
                                format!("{:.0}%", purity * 100.0),
                                90.0,
                                13.0,
                                if purity >= 0.98 {
                                    GOOD_TEXT
                                } else {
                                    HPLC_IMPURITY
                                },
                            ));
                            row.spawn(hplc_cell(profile.label(), 130.0, 12.0, profile.color()));
                        });
                        let material = definition.material.description();
                        if !material.is_empty() {
                            table.spawn(label(material, 12.0, HPLC_IMPURITY));
                        }
                    }
                });

            let unknown = db
                .reactions
                .iter()
                .filter(|reaction| !knowledge.is_known(reaction.id))
                .filter(|reaction| {
                    reaction
                        .product_ids()
                        .any(|id| container.solution.volume_of(id).is_positive())
                })
                .count();
            section.spawn(row()).with_children(|row| {
                row.spawn(styled_button(
                    "Analyze",
                    PanelAction::Analyze,
                    ButtonTone::Primary,
                ));
                row.spawn(styled_button(
                    "Eject",
                    PanelAction::Eject(MachineSlot::A),
                    ButtonTone::Utility,
                ));
                row.spawn(label(
                    if unknown == 0 {
                        "No unrecorded signatures".to_string()
                    } else {
                        format!("{unknown} unrecorded signature(s)")
                    },
                    12.0,
                    if unknown == 0 { TEXT_DIM } else { GOOD_TEXT },
                ));
            });
        });

    if let Some(report) = report {
        let source = &db.reagents.get(report.source).name;
        let product = &db.reagents.get(report.product).name;
        panel.spawn(label(
            if report.recovered_inverse {
                format!(
                    "LAST RUN   {source} {:.0}% → {product} {} at {:.0}%   •   reject {}",
                    report.input_purity * 100.0,
                    report.product_amount,
                    report.product_purity * 100.0,
                    report.reject_amount,
                )
            } else {
                format!(
                    "LAST RUN   {source} {} at {:.0}% → {} at {:.0}%   •   reject {}",
                    report.input_amount,
                    report.input_purity * 100.0,
                    report.product_amount,
                    report.product_purity * 100.0,
                    report.reject_amount,
                )
            },
            12.0,
            GOOD_TEXT,
        ));
    }

    let Some(chamber) = chamber else {
        return;
    };
    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            section.spawn(label(
                format!(
                    "REJECT CHAMBER   {} / {}   •   pH {:.2}",
                    chamber.0.total_volume(),
                    chamber.0.max_volume(),
                    chamber.0.ph(),
                ),
                13.0,
                TEXT,
            ));
            if blocked {
                section.spawn(label(
                    "Chamber too full for this run. Pour some into a beaker first.",
                    12.0,
                    HPLC_IMPURITY,
                ));
            }
            if chamber.0.is_empty() {
                section.spawn(label("Empty", 12.0, TEXT_DIM));
            } else {
                hold_to_empty(section, "Empty chamber", MachineSlot::C);
            }
            for (reagent, amount) in chamber.0.iter() {
                section.spawn(row()).with_children(|line| {
                    line.spawn(label(
                        format!(
                            "{}  {}  {:.0}%",
                            db.reagents.get(reagent).name,
                            amount,
                            chamber.0.purity_of(reagent) * 100.0
                        ),
                        13.0,
                        TEXT,
                    ));
                    if loaded.is_some() {
                        line.spawn(styled_button(
                            "To beaker",
                            PanelAction::ToContainer(reagent, amount, MachineSlot::A),
                            ButtonTone::Primary,
                        ));
                    }
                });
            }
            if loaded.is_none() && !chamber.0.is_empty() {
                section.spawn(label(
                    "Load a beaker to pour from the chamber.",
                    12.0,
                    TEXT_DIM,
                ));
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn grinder_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    catalog: Option<&ProduceCatalog>,
    hopper: Option<&Hopper>,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    panel.spawn(label(
        "Extracts produce straight into the beaker. Fast, and never clean \
         what comes out still has to go through the Mixing Chamber.",
        13.0,
        TEXT_DIM,
    ));

    panel.spawn(label("Hopper", 13.0, TEXT_DIM));
    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(|section| {
            let (Some(catalog), Some(hopper)) = (catalog, hopper) else {
                return;
            };
            if hopper.0.is_empty() {
                section.spawn(label(
                    "Empty. Carry produce over from the counter and press E.",
                    14.0,
                    TEXT_DIM,
                ));
                return;
            }

            // Grouped by kind: five separate "Poppy" rows tell the player
            // nothing a count does not.
            for kind in catalog.iter() {
                let count = hopper.0.iter().filter(|id| **id == kind.id).count();
                if count == 0 {
                    continue;
                }
                let yields = kind
                    .yields
                    .iter()
                    .map(|(id, amount)| format!("{amount} {}", db.reagents.get(*id).name))
                    .collect::<Vec<_>>()
                    .join(" + ");
                let [r, g, b] = kind.color;
                section.spawn(label(
                    format!("{count} × {:<20} → {yields}", kind.name),
                    14.0,
                    Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55),
                ));
            }
        });

    panel.spawn(row()).with_children(|row| {
        row.spawn(styled_button(
            "Grind one",
            PanelAction::Grind { all: false },
            ButtonTone::Primary,
        ));
        row.spawn(styled_button(
            "Grind all",
            PanelAction::Grind { all: true },
            ButtonTone::Primary,
        ));
    });

    container_readout(panel, db, container_entity, loaded, marked, reacting, true);
}

/// The shelf.
///
/// Every row is one stored item and a button to get it back. There is no
/// "put in" button on purpose: things go in the way everything else in the lab
/// goes in, by carrying them over and pressing E, and a panel button for it
/// would be a second way to do the thing the walk-up already does.
fn locker_body(panel: &mut ChildSpawnerCommands, stored: &[StoredItem], store_key: &str) {
    let occupied = stacks(stored).len();
    let free = LOCKER_CAPACITY.saturating_sub(occupied);
    let accent = machine_accent(MachineKind::Locker);
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(14)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|capacity| {
            capacity
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: px(5),
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(
                        "SHELF CAPACITY",
                        13.0,
                        section_title_color(MachineKind::Locker),
                    ));
                    header.spawn(label(
                        format!("{occupied} / {LOCKER_CAPACITY} stored"),
                        17.0,
                        TEXT,
                    ));
                });
            capacity
                .spawn(Node {
                    width: percent(100),
                    column_gap: px(4),
                    ..default()
                })
                .with_children(|bar| {
                    for slot in 0..LOCKER_CAPACITY {
                        bar.spawn((
                            Node {
                                flex_grow: 1.0,
                                height: px(7),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(if slot < occupied { accent } else { SECTION_BG }),
                        ));
                    }
                });
            capacity.spawn(label(if free == 0 {
            "Shelf full. Take an item to make room.".to_string()
        } else {
            format!("{free} spaces free  |  Store your held item with {store_key} at the locker.")
        }, 13.0, if free == 0 { Color::srgb(1.0, 0.68, 0.54) } else { TEXT_SECONDARY }));
            capacity.spawn(label(
                "Medical donations go to the Medical supply intake.",
                13.0,
                machine_accent(MachineKind::MedicalSupplyIntake),
            ));
        });
    panel.spawn(label(
        "STORED ITEMS",
        13.0,
        section_title_color(MachineKind::Locker),
    ));
    if stored.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    min_height: px(124),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    row_gap: px(10),
                    padding: UiRect::all(px(18)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|empty| {
                empty.spawn(label("Ready for your supplies", 18.0, TEXT));
                empty.spawn(label(
                    "Glassware, tools and produce share this shelf.",
                    14.0,
                    TEXT_SECONDARY,
                ));
            });
    }
    stored_item_rows(panel, stored, accent);
    panel.spawn(label(
        "Take returns items to a free hand or backpack slot.",
        13.0,
        TEXT_SECONDARY,
    ));
}

/// One row per stored item, each with a button to take it back.
fn stored_item_rows(panel: &mut ChildSpawnerCommands, stored: &[StoredItem], accent: Color) {
    for (index, (item, count)) in stacks(stored).into_iter().enumerate() {
        panel.spawn((Node {
            width: percent(100), flex_shrink: 0.0, align_items: AlignItems::Center,
            padding: UiRect::all(px(12)), column_gap: px(14),
            border: UiRect::left(px(3)), border_radius: BorderRadius::all(px(6)), ..default()
        }, BackgroundColor(INSET_BG), BorderColor::all(accent.with_alpha(0.4))))
        .with_children(|row| {
            row.spawn((label(format!("{:02}", index + 1), 14.0, accent), Node { width: px(24), flex_shrink: 0.0, ..default() }));
            row.spawn(Node {
                flex_direction: FlexDirection::Column, flex_grow: 1.0, flex_basis: px(0),
                min_width: px(0), row_gap: px(6), ..default()
            }).with_children(|copy| {
                copy.spawn(Node { column_gap: px(8), align_items: AlignItems::Center, ..default() })
                    .with_children(|name| {
                        name.spawn(label(&item.name, 17.0, TEXT));
                        if count > 1 { name.spawn(label(format!("×{count}"), 17.0, accent)); }
                    });
                if !item.detail.is_empty() { copy.spawn(label(&item.detail, 14.0, TEXT_SECONDARY)); }
            });
            row.spawn(styled_button("Take", PanelAction::Take(item.item), ButtonTone::Primary))
                .insert(TooltipSource::new(format!("Take {}", item.name), "Moves this item into a free carry slot, or sets it down beside you if you are full."));
        });
    }
}

/// How full the mailbox is and who is on the way to it.
#[derive(Clone, Default, PartialEq)]
struct Deliveries {
    /// Spaces taken by what is already in.
    in_box: usize,
    /// Further spaces what is on the way will take, once it stacks.
    arriving: usize,
    /// Courier and what they are bringing.
    coming: Vec<(String, String)>,
}

fn deliveries(view: &StorageView) -> Deliveries {
    use crate::containers::{spaces, stack_key_of};
    let held: Vec<_> = view
        .kinds
        .iter()
        .filter(|(_, machine)| machine.kind == MachineKind::Mailbox)
        .map(|(entity, _)| entity)
        .min()
        .map_or_else(Vec::new, |mailbox| stored_in(mailbox, &view.stored))
        .into_iter()
        .map(|item| stack_key_of(&view.parts, item))
        .collect();
    let on_the_way = view
        .parcels
        .iter()
        .flat_map(|(_, parcel)| parcel.items.iter().copied());
    let in_box = spaces(held.iter().copied());
    let mut coming: Vec<_> = view
        .parcels
        .iter()
        .map(|(member, parcel)| (member.name.clone(), parcel.contents.clone()))
        .collect();
    coming.sort();
    Deliveries {
        in_box,
        arriving: spaces(held.into_iter().chain(on_the_way)) - in_box,
        coming,
    }
}

/// The mailbox: how full it is, then what is in it.
///
/// Spaces a courier is still walking over with show on the bar, dimmer, so a
/// box that looks half empty never surprises anyone by being full.
fn mailbox_body(panel: &mut ChildSpawnerCommands, stored: &[StoredItem], deliveries: &Deliveries) {
    let accent = machine_accent(MachineKind::Mailbox);
    let title = section_title_color(MachineKind::Mailbox);
    mailbox_gauge(panel, deliveries);
    panel.spawn(label("IN THE BOX", 13.0, title));
    if stored.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(12), px(10)),
                    border_radius: BorderRadius::all(px(6)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|row| {
                row.spawn(label("Empty", 14.0, TEXT_DIM));
            });
    }
    stored_item_rows(panel, stored, accent);
}

/// "7 / 12" over a bar: posted spaces solid, spaces on the way dim.
fn mailbox_gauge(panel: &mut ChildSpawnerCommands, deliveries: &Deliveries) {
    use crate::mailbox::MAILBOX_CAPACITY;
    let accent = machine_accent(MachineKind::Mailbox);
    let coming = deliveries.arriving;
    panel
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(14)),
                border_radius: BorderRadius::all(px(6)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(INSET_BG),
        ))
        .with_children(|gauge| {
            gauge
                .spawn(Node {
                    width: percent(100),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label(
                        "MAILBOX",
                        13.0,
                        section_title_color(MachineKind::Mailbox),
                    ));
                    header.spawn(label(
                        format!("{} / {MAILBOX_CAPACITY}", deliveries.in_box),
                        17.0,
                        if deliveries.in_box + coming >= MAILBOX_CAPACITY {
                            Color::srgb(1.0, 0.68, 0.54)
                        } else {
                            TEXT
                        },
                    ));
                });
            gauge
                .spawn(Node {
                    width: percent(100),
                    column_gap: px(4),
                    ..default()
                })
                .with_children(|bar| {
                    for slot in 0..MAILBOX_CAPACITY {
                        bar.spawn((
                            Node {
                                flex_grow: 1.0,
                                height: px(7),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(if slot < deliveries.in_box {
                                accent
                            } else if slot < deliveries.in_box + coming {
                                accent.with_alpha(0.35)
                            } else {
                                SECTION_BG
                            }),
                        ));
                    }
                });
        });
}

/// The window's view of incoming mail: how full the box is, then each courier
/// on the way.
fn deliveries_section(panel: &mut ChildSpawnerCommands, deliveries: &Deliveries) {
    let accent = machine_accent(MachineKind::Mailbox);
    panel.spawn(label(
        "DELIVERIES",
        13.0,
        section_title_color(MachineKind::DeliveryWindow),
    ));
    mailbox_gauge(panel, deliveries);
    for (courier, contents) in &deliveries.coming {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(12), px(9)),
                    row_gap: px(4),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
                BorderColor::all(accent.with_alpha(0.5)),
            ))
            .with_children(|row| {
                row.spawn(Node {
                    column_gap: px(10),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|name| {
                    name.spawn(label(courier, 16.0, TEXT));
                    name.spawn(label("On the way", 13.0, TEXT_SECONDARY));
                });
                row.spawn(label(contents, 13.0, TEXT));
            });
    }
}

/// The counter tray.
///
/// There are no buttons to hand anything over: the window matches on its own
/// the moment somebody at the counter wants what is in it. So the panel's job
/// is to say what will happen and, when nothing does, why not.
type DeliverySlotView<'a> = (
    MachineSlot,
    Option<Entity>,
    Option<&'a Container>,
    Option<&'a crate::labels::Label>,
    bool,
);

/// One person at the delivery window being worked, as its panel lists them.
#[derive(Clone, PartialEq)]
struct WindowVisitor {
    entity: Entity,
    name: String,
    role: String,
    /// Waiting to be heard at the hatch, with the request to ask for.
    request: Option<u64>,
    /// What their accepted order asks for.
    wants: Option<String>,
}

/// Everyone at `window`'s lane who is waiting on the chemist, people to hear
/// first. The hatch's glass is between them, so this list is how they are
/// reached.
fn window_visitors(window: Entity, view: &StorageView, db: &ChemDb) -> Vec<WindowVisitor> {
    let Ok(at) = view.placed.get(window) else {
        return Vec::new();
    };
    let lane = view
        .stations
        .as_deref()
        .and_then(|stations| stations.lane_at(at.translation))
        .unwrap_or(crate::lab::DeliveryLane::Public);
    let mut visitors: Vec<_> = view
        .crowd
        .iter()
        .filter(|(_, member, waiting, _, counter, _)| {
            // The order HUD's rule where the counter has not said.
            let theirs = counter.map_or(
                if member.role == "Medical" {
                    crate::lab::DeliveryLane::Medical
                } else {
                    crate::lab::DeliveryLane::Public
                },
                |counter| counter.0,
            );
            theirs == lane && waiting.is_none_or(|waiting| waiting.arrived)
        })
        .map(
            |(entity, member, waiting, order, _, standing)| WindowVisitor {
                entity,
                name: member.name.clone(),
                role: member.role.clone(),
                request: waiting
                    .filter(|_| crate::order_intake::at_window_front(at, standing.translation))
                    .map(|waiting| waiting.id),
                wants: order.map(|order| crate::order_intake::requirements(order, db)),
            },
        )
        .collect();
    visitors.sort_by(|a, b| {
        b.request
            .is_some()
            .cmp(&a.request.is_some())
            .then_with(|| a.name.cmp(&b.name))
    });
    visitors
}

/// A small status tag, the reaction monitor's style.
fn status_badge(parent: &mut ChildSpawnerCommands, text: &str, tone: Color) {
    parent
        .spawn((
            Node {
                padding: UiRect::axes(px(8), px(4)),
                border_radius: BorderRadius::all(px(4)),
                ..default()
            },
            BackgroundColor(tone.with_alpha(0.10)),
        ))
        .with_children(|badge| {
            badge.spawn(label(text, 12.0, tone));
        });
}

/// The hatch: who is at it, then the three trays on its sill.
fn delivery_window_body(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    slots: [DeliverySlotView<'_>; 3],
    visitors: &[WindowVisitor],
    deliveries: &Deliveries,
) {
    let accent = machine_accent(MachineKind::DeliveryWindow);
    let title = section_title_color(MachineKind::DeliveryWindow);
    let waiting_tone = Color::srgb(0.96, 0.77, 0.42);
    panel.spawn(label("AT THE WINDOW", 13.0, title));
    if visitors.is_empty() {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(12), px(10)),
                    border_radius: BorderRadius::all(px(6)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(INSET_BG),
            ))
            .with_children(|row| {
                row.spawn(label("Nobody waiting", 14.0, TEXT_DIM));
            });
    }
    for visitor in visitors {
        panel
            .spawn((
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(12), px(9)),
                    column_gap: px(14),
                    border: UiRect::left(px(3)),
                    border_radius: BorderRadius::all(px(6)),
                    ..default()
                },
                BackgroundColor(INSET_BG),
                BorderColor::all(if visitor.request.is_some() {
                    waiting_tone
                } else {
                    accent.with_alpha(0.4)
                }),
            ))
            .with_children(|row| {
                row.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    row_gap: px(4),
                    ..default()
                })
                .with_children(|copy| {
                    copy.spawn(Node {
                        column_gap: px(10),
                        align_items: AlignItems::Center,
                        ..default()
                    })
                    .with_children(|name| {
                        name.spawn(label(&visitor.name, 16.0, TEXT));
                        name.spawn(label(&visitor.role, 13.0, TEXT_SECONDARY));
                    });
                    match (&visitor.request, &visitor.wants) {
                        (Some(_), _) => {
                            copy.spawn(label("Waiting to speak", 13.0, waiting_tone));
                        }
                        (None, Some(wants)) => {
                            copy.spawn(Node {
                                column_gap: px(10),
                                flex_wrap: FlexWrap::Wrap,
                                ..default()
                            })
                            .with_children(|order| {
                                order.spawn(label(wants, 13.0, TEXT));
                                order.spawn((
                                    label("", 13.0, accent),
                                    crate::order_intake::ui::Countdown(visitor.entity),
                                ));
                            });
                        }
                        (None, None) => {
                            copy.spawn(label("Waiting", 13.0, TEXT_DIM));
                        }
                    }
                });
                if let Some(id) = visitor.request {
                    row.spawn(styled_button(
                        "Hear request",
                        PanelAction::HearRequest(visitor.entity, id),
                        ButtonTone::Primary,
                    ));
                }
            });
    }

    panel.spawn(label("TRAYS", 13.0, title));
    panel
        .spawn(Node {
            width: percent(100),
            column_gap: px(8),
            align_items: AlignItems::Stretch,
            flex_shrink: 0.0,
            ..default()
        })
        .with_children(|tray| {
            for (slot, entity, loaded, marked, reacting) in slots {
                delivery_slot_card(tray, db, slot, entity, loaded, marked, reacting);
            }
        });

    deliveries_section(panel, deliveries);
}

fn delivery_slot_card(
    tray: &mut ChildSpawnerCommands,
    db: &ChemDb,
    slot: MachineSlot,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
) {
    let slot_name = match slot {
        MachineSlot::A => "A",
        MachineSlot::B => "B",
        MachineSlot::C => "C",
    };
    let (status, tone) = match loaded {
        None => ("EMPTY", TEXT_DIM),
        Some(container) if container.solution.is_empty() => ("NOTHING IN IT", TEXT_DIM),
        Some(_) if reacting => ("REACTING", Color::srgb(0.95, 0.88, 0.45)),
        Some(_) => ("AWAITING MATCH", GOOD_TEXT),
    };
    tray.spawn((
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(12)),
            row_gap: px(8),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(INSET_BG),
    ))
    .with_children(|card| {
        card.spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .with_children(|header| {
            header.spawn(label(
                format!("TRAY {slot_name}"),
                13.0,
                section_title_color(MachineKind::DeliveryWindow),
            ));
            status_badge(header, status, tone);
        });
        card.spawn(Node {
            column_gap: px(10),
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|item| {
            beaker_preview(item, container_entity);
            item.spawn(Node {
                flex_direction: FlexDirection::Column,
                min_width: px(0),
                row_gap: px(3),
                ..default()
            })
            .with_children(|copy| {
                let Some(container) = loaded else {
                    copy.spawn(label("Empty", 14.0, TEXT_DIM));
                    return;
                };
                match marked.filter(|marked| !marked.0.trim().is_empty()) {
                    Some(marked) => copy.spawn(label(format!("\"{}\"", marked.0), 15.0, LABEL_INK)),
                    None => copy.spawn(label(container.kind.label(), 15.0, TEXT)),
                };
                copy.spawn(label(
                    format!(
                        "{} / {}",
                        container.solution.total_volume(),
                        container.kind.capacity()
                    ),
                    13.0,
                    TEXT_SECONDARY,
                ));
            });
        });
        let Some(container) = loaded else {
            return;
        };
        let contents = container
            .solution
            .iter()
            .map(|(reagent, quantity)| format!("{quantity} {}", db.reagents.get(reagent).name))
            .collect::<Vec<_>>()
            .join(" · ");
        if !contents.is_empty() {
            card.spawn(label(contents, 13.0, TEXT));
            card.spawn(label(
                format!(
                    "pH {:.2}  ·  {:.0}% pure",
                    container.solution.ph(),
                    container.solution.average_purity() * 100.0
                ),
                12.0,
                Color::srgb(0.66, 0.78, 0.92),
            ));
        }
        card.spawn(styled_button(
            "Eject",
            PanelAction::Eject(slot),
            ButtonTone::Utility,
        ))
        .insert(TooltipSource::new(
            format!("Eject tray {slot_name}"),
            "Return this container to the chemist without changing its contents.",
        ));
    });
}

/// Shared contents readout for whatever is sitting in the machine's slot.
#[allow(clippy::too_many_arguments)]
fn container_readout(
    panel: &mut ChildSpawnerCommands,
    db: &ChemDb,
    container_entity: Option<Entity>,
    loaded: Option<&Container>,
    marked: Option<&crate::labels::Label>,
    reacting: bool,
    show_empty_button: bool,
) {
    card(panel, "Loaded container", |section| {
        section.spawn(row()).with_children(|preview_row| {
            beaker_preview(preview_row, container_entity);
            preview_row
                .spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    flex_grow: 1.0,
                    ..default()
                })
                .with_children(|column| {
                    let Some(container) = loaded else {
                        column.spawn(label(
                            "No container loaded. Carry a beaker over and press E.",
                            14.0,
                            TEXT_DIM,
                        ));
                        return;
                    };

                    column.spawn(label(
                        format!(
                            "{}   {} / {}",
                            container.kind.label(),
                            container.solution.total_volume(),
                            container.kind.capacity()
                        ),
                        15.0,
                        TEXT,
                    ));

                    // Under the real readout, never instead of it. The
                    // chemist always knows what they made; the label is what
                    // everyone *else* will read, and seeing both at once is
                    // the point of showing it here at all.
                    if let Some(marked) = marked.filter(|marked| !marked.0.trim().is_empty()) {
                        column.spawn(label(format!("Marked \"{}\"", marked.0), 13.0, LABEL_INK));
                    }

                    if container.solution.is_empty() {
                        column.spawn(label("Empty.", 14.0, TEXT_DIM));
                    } else {
                        column.spawn(label(
                            format!(
                                "pH {:.2}   ·   purity {:.0}%   ·   {}",
                                container.solution.ph(),
                                container.solution.average_purity() * 100.0,
                                container.solution.temperature
                            ),
                            13.0,
                            Color::srgb(0.66, 0.78, 0.92),
                        ));
                        for (reagent, quantity) in container.solution.iter() {
                            column.spawn(label(
                                format!(
                                    "{}  {}   ({:.0}% pure)",
                                    quantity,
                                    db.reagents.get(reagent).name,
                                    container.solution.purity_of(reagent) * 100.0
                                ),
                                14.0,
                                TEXT,
                            ));
                        }
                    }

                    // Some recipes take real seconds. The numbers above are already
                    // moving while one runs - that is the actual readout - but a
                    // chemist watching them needs to know the difference between
                    // "not finished yet" and "this is all you are getting".
                    if reacting {
                        column.spawn(label("Still reacting…", 13.0, GOOD_TEXT));
                    }

                    column.spawn(row()).with_children(|row| {
                        row.spawn(styled_button(
                            "Eject",
                            PanelAction::Eject(MachineSlot::A),
                            ButtonTone::Utility,
                        ));
                        if show_empty_button {
                            hold_to_empty(row, "Empty", MachineSlot::A);
                        }
                    });
                });
        });
    });
}

// ---------------------------------------------------------------------------
// Reference book
// ---------------------------------------------------------------------------

pub(crate) const BOOK_ACCENT: Color = Color::srgb(0.34, 0.66, 0.82);
const BOOK_PAPER: Color = Color::srgba(0.10, 0.12, 0.14, 0.98);
const BOOK_INSET: Color = Color::srgba(0.075, 0.085, 0.105, 0.96);

fn icon_control<A: Component>(
    action: A,
    title: impl Into<String>,
    body: impl Into<String>,
    width: f32,
    height: f32,
) -> impl Bundle {
    let title = title.into();
    (
        Button,
        Node {
            width: px(width),
            min_height: px(height),
            padding: UiRect::all(px(7)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(BUTTON_IDLE),
        BorderColor::all(Color::srgba(0.30, 0.36, 0.43, 0.75)),
        TooltipSource::new(title.clone(), body),
        accessibility_label(title, Role::Button),
        action,
    )
}

fn icon_badge(title: impl Into<String>, body: impl Into<String>, min_width: f32) -> impl Bundle {
    let title = title.into();
    (
        crate::menu::NavigableTooltip,
        Node {
            min_width: px(min_width),
            min_height: px(30),
            padding: UiRect::axes(px(7), px(5)),
            align_items: AlignItems::Center,
            column_gap: px(5),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
            ..default()
        },
        BackgroundColor(BOOK_INSET),
        BorderColor::all(Color::srgba(0.25, 0.31, 0.38, 0.75)),
        Interaction::default(),
        Pickable {
            should_block_lower: false,
            is_hoverable: true,
        },
        TooltipSource::new(title.clone(), body),
        accessibility_label(title, Role::Image),
    )
}

fn fact_chip(
    parent: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    value: impl Into<String>,
    title: impl Into<String>,
    body: impl Into<String>,
    color: Color,
) {
    parent
        .spawn(icon_badge(title, body, 42.0))
        .with_children(|chip| {
            chip.spawn(icon_image(icons, icon, 18.0, color));
            chip.spawn(label(value.into(), 12.0, TEXT));
        });
}

fn status_seal(parent: &mut ChildSpawnerCommands, icons: &BookIconAssets, state: RecipeState) {
    parent
        .spawn(icon_badge(state.label(), state.explanation(), 34.0))
        .with_children(|seal| {
            seal.spawn(icon_image(icons, state.icon(), 19.0, state.color()));
            seal.spawn(label(state.label(), 13.0, state.color()));
        });
}

fn reaction_process_icon(reaction: &chem_sim::Reaction) -> BookIcon {
    match reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if reaction.min_temp.is_some() || reaction.max_temp.is_some() {
                BookIcon::ReactionChamber
            } else {
                BookIcon::DirectMix
            }
        }
        chem_sim::ReactionProcess::Agitated { .. } => BookIcon::MixingChamber,
    }
}

/// The colour of the machine [`reaction_process_icon`] names, so the book's
/// chip matches that machine's panel frame. A direct mixture needs no machine.
fn reaction_process_color(reaction: &chem_sim::Reaction) -> Color {
    match reaction_process_icon(reaction) {
        BookIcon::ReactionChamber => machine_accent(MachineKind::ReactionChamber),
        BookIcon::MixingChamber => machine_accent(MachineKind::MixingChamber),
        _ => BOOK_ACCENT,
    }
}

fn reaction_process_label(reaction: &chem_sim::Reaction) -> &'static str {
    match reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if reaction.min_temp.is_some() || reaction.max_temp.is_some() {
                "Reaction Chamber"
            } else {
                "Direct mixture"
            }
        }
        chem_sim::ReactionProcess::Agitated { .. } => "Mixing Chamber",
    }
}

fn filter_color(filter: BookFilter) -> Color {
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
fn spawn_reference_book(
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
    // The next rung of the discovery ladder, so the book says what the next
    // few recipes are worth.
    next_milestone: Option<&crate::orders::MilestoneDef>,
    icons: &BookIconAssets,
    // Fades and settles the shell when a bookmark tab just handed off to it;
    // `settled` for an ordinary rebuild, which must not replay the entrance.
    entrance: bookmarks::PanelEntrance,
    // Empty unless the backpack tab is open - `sync_panel` only reads it then.
    carried: &[(CarrySlot, StoredItem)],
    orders: &[BookOrder],
) {
    let focused = view
        .focused_order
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
                    crate::tutorial::GuidePanelHost,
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
                            title.spawn(label("LAB COPY", 12.0, TEXT_DIM));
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
                                    86.0,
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
                            "Methods recorded",
                            "Complete methods currently written in this career's notebook.",
                            GOOD_TEXT,
                        );
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Research,
                            knowledge.research_points.to_string(),
                            "Research",
                            "Spend research on a locked method to reveal its next authored hint.",
                            Color::srgb(0.76, 0.68, 0.96),
                        );
                        fact_chip(
                            strip,
                            icons,
                            BookIcon::Key,
                            "B / ESC",
                            "Close manual",
                            if at_machine {
                                "Return to the machine panel without releasing your claim."
                            } else {
                                "Close the manual and return to the lab."
                            },
                            TEXT_DIM,
                        );
                    });
                    let stage_progress = career_stage
                        .next_success_threshold()
                        .map(|next| format!(" Next stage at {next} successful orders."))
                        .unwrap_or_default();
                    let milestone_progress = next_milestone
                        .map(|milestone| {
                            format!(
                                " At {} recipes: {}.",
                                milestone.recipes_known,
                                milestone.summary()
                            )
                        })
                        .unwrap_or_default();
                    book.spawn(label(
                        format!(
                            "CURRENT FOCUS  /  {}.{stage_progress}{milestone_progress}",
                            career_stage.expectation()
                        ),
                        12.0,
                        Color::srgb(0.70, 0.81, 0.96),
                    ));
                    if view.tab == BookTab::Recipes && !orders.is_empty() {
                        order_strip(book, orders, focused.map(|order| order.entity));
                    }

                    let progress = RecipeProgress::new(db, knowledge);
                    let comparing_medicine = view.tab == BookTab::Recipes
                        && view.open_recipe.is_none()
                        && focused.is_some_and(|order| {
                            matches!(
                                order.wanted,
                                crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(_))
                            )
                        });
                    book.spawn(Node {
                        column_gap: px(16),
                        align_items: AlignItems::Start,
                        flex_grow: 1.0,
                        min_height: px(0),
                        flex_basis: if comparing_medicine { px(0) } else { Val::Auto },
                        overflow: if comparing_medicine {
                            Overflow::clip()
                        } else {
                            Overflow::default()
                        },
                        ..default()
                    })
                    .with_children(|columns| {
                        match (view.tab, view.open_recipe) {
                            (BookTab::Backpack, _) => backpack_body(columns, view, carried, icons),
                            (BookTab::Recipes, Some(id)) => spawn_recipe_tree(
                                columns,
                                db,
                                knowledge,
                                &progress,
                                db.reactions.get(id),
                                &view.tree_open,
                                icons,
                            ),
                            (BookTab::Recipes, None)
                                if focused.is_some_and(|order| {
                                    matches!(
                                        order.wanted,
                                        crate::orders::Wanted::Remedy(
                                            crate::orders::Remedy::Stock(_)
                                        )
                                    )
                                }) =>
                            {
                                medical::comparison(
                                    columns,
                                    db,
                                    knowledge,
                                    focused.expect("focused stock order"),
                                );
                            }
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

/// The accepted orders, one button each: pick one and everything that would
/// satisfy it receives an inset frame. Picking it again lets go.
fn order_strip(book: &mut ChildSpawnerCommands, orders: &[BookOrder], focused: Option<Entity>) {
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
        strip.spawn(label(
            if orders.iter().any(|order| {
                Some(order.entity) == focused
                    && matches!(
                        order.wanted,
                        crate::orders::Wanted::Remedy(crate::orders::Remedy::Stock(_))
                    )
            }) {
                "Choose a treatment below. Any matching medicine can fill this stock order."
            } else if focused.is_some() {
                "Frames match the reward tier: bronze, silver, or gold; best rewards first."
            } else {
                "Pick an order to mark the methods that can fill it."
            },
            12.0,
            TEXT_DIM,
        ));
    });
}

/// The column of headings, each with how much of it the chemist has recorded.
fn book_sidebar(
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

const BOOK_PAGE_SIZE: usize = 6;

/// Everything needed to classify the notebook without re-walking the reaction
/// graph once for every badge. `ready_products` are one successful experiment
/// away; permitting those as inputs defines the next visible frontier.
struct RecipeProgress {
    available: HashSet<ReagentId>,
    ready_products: HashSet<ReagentId>,
}

impl RecipeProgress {
    fn new(db: &ChemDb, knowledge: &Knowledge) -> Self {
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

    fn state(&self, knowledge: &Knowledge, reaction: &chem_sim::Reaction) -> RecipeState {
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
    fn recommendation<'a>(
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

fn reaction_inputs_are_in(reaction: &chem_sim::Reaction, reagents: &HashSet<ReagentId>) -> bool {
    reaction
        .reactants
        .iter()
        .chain(reaction.catalysts.iter())
        .all(|(id, _)| reagents.contains(id))
}

fn filter_matches(filter: BookFilter, state: RecipeState) -> bool {
    matches!(filter, BookFilter::All)
        || matches!(
            (filter, state),
            (BookFilter::Recorded, RecipeState::Recorded)
                | (BookFilter::Ready, RecipeState::Ready)
                | (BookFilter::Frontier, RecipeState::Frontier)
                | (BookFilter::Locked, RecipeState::Locked)
        )
}

/// What clicking a carry slot does: the new selection, and the move to send.
///
/// Pure so the three-way rule can be checked without a panel to click on.
/// `occupied` is whether the clicked slot had something in it when its cell
/// was drawn.
fn carry_slot_click(
    selected: Option<CarrySlot>,
    clicked: CarrySlot,
    occupied: bool,
) -> (Option<CarrySlot>, Option<(CarrySlot, CarrySlot)>) {
    match selected {
        // Clicking the picked-up slot again puts it back down. Always a way
        // out of a selection without moving anything.
        Some(from) if from == clicked => (None, None),
        Some(from) => (None, Some((from, clicked))),
        // Picking up an empty slot would arm a move that could only ever be a
        // no-op, and leave the panel claiming to hold nothing.
        None => (occupied.then_some(clicked), None),
    }
}

/// The backpack screen: two hands and four pack slots, and what is in them.
///
/// Click a slot to pick it up, click another to move it there. Two full slots
/// swap. Clicking the picked-up slot again puts it back down, so there is
/// always a way out of a selection without moving anything.
///
/// Drag-and-drop was the alternative and is worse here: it needs pointer
/// capture, a drag ghost and a drop-target hit test, and none of it works on a
/// controller. Click-to-place is the same two presses either way.
fn backpack_body(
    columns: &mut ChildSpawnerCommands,
    view: &BookView,
    carried: &[(CarrySlot, StoredItem)],
    icons: &BookIconAssets,
) {
    let held = view.held_slot;
    let item_in = |slot: CarrySlot| {
        carried
            .iter()
            .find(|(carried_slot, _)| *carried_slot == slot)
            .map(|(_, item)| item)
    };

    columns
        .spawn(Node {
            flex_grow: 1.0,
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
            ..default()
        })
        .with_children(|pane| {
            section_header(
                pane,
                icons,
                BookIcon::Inputs,
                "CARRIED",
                "Your hands are visible to everyone in the lab. Your pack is not.",
            );
            pane.spawn(label(
                match held {
                    Some(slot) => match item_in(slot) {
                        Some(item) => format!(
                            "Holding {}. Pick a slot to move it to, or click it again to put it back.",
                            item.name
                        ),
                        // The item moved or vanished while picked up - another
                        // chemist took it, or it was consumed. Say so rather
                        // than leaving a selection pointing at nothing.
                        None => "That slot is empty now. Pick another.".to_string(),
                    },
                    None => "Click a slot to pick it up, then click where it should go.".to_string(),
                },
                13.0,
                if held.is_some() { BOOK_ACCENT } else { TEXT_DIM },
            ));

            let pack: Vec<_> = (0..BACKPACK_SLOTS).map(CarrySlot::Pack).collect();
            for (title, blurb, slots) in [
                (
                    "HANDS",
                    "Held in the open. An item here can be used, handed over and seen.",
                    &Hand::ALL.map(CarrySlot::Hand)[..],
                ),
                (
                    "PACK",
                    "Out of sight and out of reach. Nothing in here can be used until it is back in a hand.",
                    &pack[..],
                ),
            ] {
                pane.spawn(label(title, 11.0, BOOK_ACCENT));
                pane.spawn(label(blurb, 12.0, TEXT_DIM));
                pane.spawn((
                    Node {
                        width: percent(100),
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(8),
                        row_gap: px(8),
                        padding: UiRect::all(px(8)),
                        border_radius: BorderRadius::all(px(7)),
                        ..default()
                    },
                    BackgroundColor(BOOK_INSET),
                ))
                .with_children(|grid| {
                    for slot in slots {
                        carry_slot_cell(grid, icons, *slot, item_in(*slot), held, 150.0);
                    }
                });
            }
        });
}

/// Hands and pack along the bottom of a machine panel, so a vessel can be
/// swapped between them and loaded into a tray without closing the machine.
///
/// Click a cell to pick it up, then click a cell to swap with it or a "Load"
/// button to put it in that tray - the same two-click model as the backpack
/// screen, and the load buttons only appear once something is picked up.
fn carried_footer(
    panel: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    kind: MachineKind,
    held: Option<CarrySlot>,
    carried: &[(CarrySlot, StoredItem)],
    occupied: [bool; 3],
) {
    let trays = match kind {
        MachineKind::MixingChamber => 2,
        MachineKind::DeliveryWindow => 3,
        MachineKind::ChemMaster5000
        | MachineKind::Grinder
        | MachineKind::Analyzer
        | MachineKind::ReactionChamber => 1,
        MachineKind::StandingBoard
        | MachineKind::Locker
        | MachineKind::MedicalSupplyIntake
        | MachineKind::Mailbox => return,
    };
    let item_in = |slot: CarrySlot| {
        carried
            .iter()
            .find(|(carried_slot, _)| *carried_slot == slot)
            .map(|(_, item)| item)
    };
    panel.spawn(accent_rule(machine_accent(kind)));
    // No heading or how-to line: the cells explain themselves on hover, and
    // the load buttons only exist once there is something picked up to load.
    if held.is_some() {
        panel
            .spawn(Node {
                width: percent(100),
                align_items: AlignItems::Center,
                column_gap: px(8),
                flex_wrap: FlexWrap::Wrap,
                ..default()
            })
            .with_children(|row| {
                for (index, slot) in [MachineSlot::A, MachineSlot::B, MachineSlot::C]
                    .into_iter()
                    .take(trays)
                    .enumerate()
                {
                    let verb = if occupied[index] {
                        "Swap into"
                    } else {
                        "Load into"
                    };
                    let target = if trays == 1 {
                        "machine".to_string()
                    } else {
                        format!("tray {}", ["A", "B", "C"][index])
                    };
                    row.spawn(styled_button(
                        format!("{verb} {target}"),
                        PanelAction::LoadSlot(slot),
                        ButtonTone::Primary,
                    ));
                }
            });
    }
    panel
        .spawn(Node {
            width: percent(100),
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .with_children(|grid| {
            for slot in crate::containers::all_carry_slots() {
                // Hands, then a rule, then the pack: the pair on the left is
                // the pair in the hotbar.
                if slot == CarrySlot::Pack(0) {
                    grid.spawn((
                        Node {
                            width: px(1),
                            margin: UiRect::horizontal(px(4)),
                            ..default()
                        },
                        BackgroundColor(HOTBAR_EDGE),
                    ));
                }
                carry_slot_cell(grid, icons, slot, item_in(slot), held, 108.0);
            }
        });
}

/// One slot of the backpack screen.
fn carry_slot_cell(
    grid: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    slot: CarrySlot,
    item: Option<&StoredItem>,
    held: Option<CarrySlot>,
    width: f32,
) {
    let name = match slot {
        CarrySlot::Hand(hand) => hand.label().to_string(),
        CarrySlot::Pack(index) => format!("Pack {}", index + 1),
    };
    // The bubble says what is in a vessel - the cell has no room for it - and
    // nothing else: no how-to lines, and no bubble at all over anything whose
    // contents are not known.
    let contents = item
        .filter(|item| !item.detail.is_empty())
        .map(|item| format!("{}: {}", item.name, item.detail));
    let mut entity = grid.spawn(icon_control(
        PanelAction::CarrySlotClicked(slot, item.is_some()),
        name.clone(),
        contents.clone().unwrap_or_default(),
        width,
        92.0,
    ));
    if contents.is_none() {
        entity.remove::<TooltipSource>();
    }
    // `icon_control` lays its children out in a row, which suits the filter
    // tabs it was written for — an icon beside a count. A slot stacks a
    // caption, the item's icon and its name, or they run together into
    // "Left handEmpty".
    //
    // Overridden with a second `insert` rather than a `Node` in the spawn
    // tuple: two of the same component in one bundle is a **runtime panic**
    // (`Bundle … has duplicate components`), which compiles and tests clean
    // and only fires when the cell is actually drawn.
    entity.insert(Node {
        width: px(width),
        min_height: px(92),
        padding: UiRect::all(px(6)),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::SpaceBetween,
        align_items: AlignItems::Center,
        row_gap: px(2),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(6)),
        overflow: Overflow::clip(),
        ..default()
    });
    // Filled slots stand forward on the ordinary button face; empty ones sink
    // to the darker utility face, so the row reads as "what I have" at a glance
    // instead of six identical grey boxes.
    let selected = held == Some(slot);
    let tone = if item.is_some() {
        ButtonTone::Choice
    } else {
        ButtonTone::Utility
    };
    let (face, edge) = button_colors(tone, Interaction::None, selected);
    entity.insert((tone, BackgroundColor(face), BorderColor::all(edge)));
    if selected {
        entity.insert((
            Selected,
            BoxShadow(vec![ShadowStyle {
                color: BUTTON_ACTIVE_BORDER.with_alpha(0.35),
                x_offset: px(0),
                y_offset: px(0),
                spread_radius: px(0),
                blur_radius: px(12),
            }]),
        ));
    }
    let caption = match slot {
        CarrySlot::Hand(_) => HAND_ACCENT.mix(&TEXT_DIM, 0.35),
        CarrySlot::Pack(_) => TEXT_DIM,
    };
    // About 7px a character at 12pt, inside the padding and border.
    let name_chars = ((width - 14.0) / 7.2) as usize;
    entity.with_children(|cell| {
        cell.spawn((
            label(name, 11.0, caption),
            Node {
                align_self: AlignSelf::Start,
                ..default()
            },
        ));
        // Kept at full height when empty, so every name sits on one line.
        cell.spawn(Node {
            width: percent(100),
            height: px(SLOT_ICON_ROW),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::End,
            ..default()
        })
        .with_children(|icon| match item.map(|item| (item.icon, item.liquid)) {
            Some((ItemIcon::Glass, liquid)) => {
                icon.spawn(slot_glass()).with_children(|glass| {
                    glass.spawn(slot_fill(liquid));
                });
            }
            Some((ItemIcon::Glyph(glyph), liquid)) => {
                icon.spawn(icon_image(
                    icons,
                    glyph,
                    SLOT_GLYPH_SIZE,
                    glyph_tint(liquid),
                ));
            }
            None => {}
        });
        // The label if it has one, else what the thing is; the contents line
        // lives in the hover bubble.
        let (text, color) = match item {
            // Only a written label is quoted (`describe_item`).
            Some(item) if item.name.starts_with('"') => (item.name.clone(), LABEL_INK),
            Some(item) => (item.name.clone(), TEXT),
            None => ("Empty".to_string(), TEXT_DIM.with_alpha(0.6)),
        };
        cell.spawn((
            label(clip_chars(text, name_chars), 12.0, color),
            TextLayout {
                justify: Justify::Center,
                linebreak: LineBreak::NoWrap,
            },
        ));
    });
}

/// The browse screen: category navigation stays fixed at the left while the
/// right side holds state filters, a bounded page of large cards and paging.
fn book_entries(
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
                    pane.spawn(label(blurb, 14.0, TEXT_DIM));

                    if let Some((state, reaction)) = progress.recommendation(db, knowledge) {
                        let guidance = match state {
                            RecipeState::Ready => "all inputs are obtainable now",
                            RecipeState::Frontier => "one precursor discovery away",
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

fn book_page_window(total: usize, requested_page: usize) -> (usize, usize, usize, usize) {
    let page_count = total.div_ceil(BOOK_PAGE_SIZE).max(1);
    let page = requested_page.min(page_count - 1);
    let first = page * BOOK_PAGE_SIZE;
    let last = (first + BOOK_PAGE_SIZE).min(total);
    (page, page_count, first, last)
}

/// One method card. It carries only the information needed to choose a recipe;
/// the exact formula and full effect audit belong on the detail screen.
#[derive(Component)]
struct OrderMatchOutline;

/// The thick reward-coloured frame stays inside the card during hover feedback.
fn order_match_outline(parent: &mut ChildSpawnerCommands, tier: Medal) {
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

fn book_entry(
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

fn temperature_value(reaction: &chem_sim::Reaction) -> String {
    match (reaction.min_temp, reaction.max_temp) {
        (Some(min), Some(max)) => format!("{min}–{max}"),
        (Some(min), None) => format!("≥{min}"),
        (None, Some(max)) => format!("≤{max}"),
        (None, None) => "ambient".to_string(),
    }
}

fn ph_value(reaction: &chem_sim::Reaction) -> String {
    match (reaction.min_ph, reaction.optimal_ph, reaction.max_ph) {
        (Some(min), Some(optimum), Some(max)) => {
            format!("{min:.1}–{max:.1}  ◇{optimum:.1}")
        }
        (Some(min), _, Some(max)) => format!("{min:.1}–{max:.1}"),
        _ => "unrestricted".to_string(),
    }
}

fn overheat_explanation(reaction: &chem_sim::Reaction) -> String {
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

fn recipe_complexity_line(reaction: &chem_sim::Reaction) -> String {
    let mut traits = vec![format!(
        "{} input{}",
        reaction.reactants.len() + reaction.catalysts.len(),
        if reaction.reactants.len() + reaction.catalysts.len() == 1 {
            ""
        } else {
            "s"
        }
    )];
    traits.push(match reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if reaction.min_temp.is_some() || reaction.max_temp.is_some() {
                "temperature-controlled".to_string()
            } else {
                "direct mixture".to_string()
            }
        }
        chem_sim::ReactionProcess::Agitated { .. } => "staged mixing".to_string(),
    });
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
const MAX_TREE_DEPTH: usize = 8;

fn section_header(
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

fn reagent_token(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    reagent: ReagentId,
    amount: Units,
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
            token.spawn(label(amount.to_string(), 16.0, TEXT));
            token.spawn(label(definition.name.clone(), 13.0, TEXT));
        });
}

/// Which recipe the rail's detail block is showing, if any.
///
/// The player's own rail pick wins; otherwise the book's open recipe carries
/// over, which is what makes "open it in the manual, press Esc, keep working"
/// do the obvious thing - [`BookView::open_recipe`] already survives that
/// transition untouched (see `InteractionMode::toggled_book`).
fn rail_subject(view: &BookView) -> Option<ReactionId> {
    view.rail_recipe.or(view.open_recipe)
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
fn rail_recipes<'a>(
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
/// It keeps the book's own shape - headings across the top, methods under them,
/// one open at a time - so there is nothing new to learn. What it drops is
/// everything with no formula to show: see [`rail_recipes`].
///
/// Spoiler discipline comes free from that filter, but is still asserted
/// rather than assumed: [`formula_strip`] carries no gate of its own - the
/// gate lives in its callers, here and in [`render_recipe_node`] - so the
/// `is_known` check below is what keeps the research economy honest if the
/// list's filter ever loosens again.
#[derive(Component)]
pub(crate) struct MachineReferenceRail;

fn machine_reference_rail(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    view: &BookView,
    icons: &BookIconAssets,
    book_key: &str,
    orders: &[BookOrder],
) {
    let subject = rail_subject(view);
    // The same focus the manual has: what satisfies it glows and comes first.
    let focused = view
        .focused_order
        .and_then(|entity| orders.iter().find(|order| order.entity == entity));
    let tier =
        |reaction: &chem_sim::Reaction| focused.and_then(|order| order.tier_of(db, reaction));

    parent
        .spawn((
            Node {
                // A reference box, not a second panel: roughly half the
                // machine card's width. Fixed height, so switching category or
                // picking a method never resizes it - an auto-height rail
                // re-centred on every tab click and walked its own tabs out
                // from under the pointer. `align_self` overrides the row's
                // `Stretch`; `cult::sync_hud` owns it (and `max_height`) from
                // here on.
                width: percent(38),
                max_width: px(430),
                min_width: px(0),
                height: vh(66),
                align_self: AlignSelf::Center,
                // A sibling of the machine card rather than part of it, so the
                // formula stays put while the machine's own body scrolls -
                // which is the entire point. The method list and the formula
                // below it each scroll on their own, so this root does not.
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(12)),
                border: UiRect::all(px(2)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(PANEL_BG),
            shell_chrome(category_color(view.rail_category)),
            MachineReferenceRail,
        ))
        .with_children(|rail| {
            // Wraps so the button drops under the title on a narrow rail
            // rather than being clipped off its edge.
            rail.spawn(Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(4),
                flex_shrink: 0.0,
                ..default()
            })
            .with_children(|header| {
                header.spawn(icon_image(icons, BookIcon::Book, 20.0, BOOK_ACCENT));
                header.spawn(label(
                    "BENCH REFERENCE",
                    15.0,
                    Color::srgb(0.90, 0.94, 0.96),
                ));
                header.spawn(Node {
                    flex_grow: 1.0,
                    ..default()
                });
                // The rail only shows recorded methods; the full manual is
                // one press away, and the button names the key that also
                // opens it from here.
                header.spawn(button(
                    format!("Full book  ·  {book_key}"),
                    PanelAction::OpenBook,
                ));
            });
            if !orders.is_empty() {
                order_strip(rail, orders, focused.map(|order| order.entity));
            }

            // Headings, as the book has them, in one wrapped strip across the
            // top of the column.
            rail.spawn(Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
                flex_shrink: 0.0,
                ..default()
            })
            .with_children(|tabs| {
                for tab in std::iter::once(None).chain(Category::ALL.map(Some)) {
                    let name = match tab {
                        Some(category) => category.label(),
                        None => "All recipes",
                    };
                    let recorded = rail_recipes(db, knowledge, tab).len();
                    let mut entity = tabs.spawn(icon_control(
                        PanelAction::ShowRailCategory(tab),
                        name,
                        match tab {
                            Some(category) => category.blurb(),
                            None => "Every method you have recorded.",
                        },
                        38.0,
                        32.0,
                    ));
                    entity.with_children(|control| {
                        control.spawn(icon_image(
                            icons,
                            BookIcon::category(tab),
                            16.0,
                            if tab == view.rail_category {
                                category_color(tab)
                            } else if recorded == 0 {
                                // Nothing recorded under this heading yet;
                                // still reachable, just not advertised.
                                Color::srgb(0.38, 0.43, 0.48)
                            } else {
                                category_color_muted(tab)
                            },
                        ));
                    });
                    if tab == view.rail_category {
                        entity.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                    }
                }
            });

            let mut listed = rail_recipes(db, knowledge, view.rail_category);
            // Stable, so the alphabetical order holds within each half.
            listed.sort_by_key(|reaction| std::cmp::Reverse(tier(reaction)));
            rail.spawn(label(
                match view.rail_category {
                    Some(category) => category.label().to_string(),
                    None => "All recipes".to_string(),
                },
                13.0,
                category_color(view.rail_category),
            ));
            // The list scrolls inside its own part of the column so that
            // picking a long-listed method does not push its own formula off
            // the bottom - the formula is what the chemist is here to read.
            //
            // Grown into the fixed-height rail when nothing is picked, and
            // capped so a picked method's formula still gets its share.
            rail.spawn((
                Node {
                    width: percent(100),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(2),
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    min_height: px(0),
                    max_height: if subject.is_some() { vh(26) } else { Val::Auto },
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                ScrollPane,
            ))
            .with_children(|list| {
                if listed.is_empty() {
                    list.spawn(label(
                        "Nothing recorded under this heading yet. The manual (B) has the rest.",
                        12.0,
                        TEXT_DIM,
                    ));
                }
                for reaction in &listed {
                    let picked = subject == Some(reaction.id);
                    let mut option = list.spawn((
                        Button,
                        Node {
                            width: percent(100),
                            align_items: AlignItems::Center,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: px(6),
                            padding: UiRect::axes(px(6), px(3)),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        },
                        BackgroundColor(SECTION_BG),
                        accessibility_label(
                            format!("Show {}", product_name(db, reaction.id)),
                            Role::Button,
                        ),
                        PanelAction::ShowRailRecipe(reaction.id),
                    ));
                    option.with_children(|row| {
                        // No status marker: every method here is recorded, so
                        // a seal on each row would say the same thing twelve
                        // times. The product's own colour is the thing that
                        // actually distinguishes one row from the next.
                        if let Some((product, _)) = reaction.products.first() {
                            let [r, g, b] = db.reagents.get(*product).color;
                            row.spawn(swatch_chip(Color::srgb(r, g, b)));
                        }
                        row.spawn(label(product_name(db, reaction.id), 13.0, TEXT));
                    });
                    // The same marker the book's category tabs use, so
                    // `button_feedback` highlights the open one for free.
                    if picked {
                        option.insert((Selected, BackgroundColor(BUTTON_ACTIVE)));
                    }
                    if let Some(reward) = tier(reaction) {
                        option.insert(Node {
                            width: percent(100),
                            align_items: AlignItems::Center,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: px(6),
                            padding: UiRect::axes(px(9), px(7)),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        });
                        option.with_children(|row| {
                            order_match_outline(row, reward);
                        });
                    }
                }
            });

            let Some(reaction) = subject.map(|id| db.reactions.get(id)) else {
                return;
            };
            rail.spawn(Node {
                width: percent(100),
                height: px(1),
                margin: UiRect::vertical(px(2)),
                flex_shrink: 0.0,
                ..default()
            })
            .insert(BackgroundColor(Color::srgba(0.30, 0.40, 0.48, 0.55)));
            rail.spawn(row()).with_children(|title| {
                if let Some((product, _)) = reaction.products.first() {
                    let [r, g, b] = db.reagents.get(*product).color;
                    title.spawn(swatch_chip(Color::srgb(r, g, b)));
                }
                title.spawn(label(product_name(db, reaction.id), 16.0, TEXT));
            });

            // The open method's own pane. Bounded and scrolling for the same
            // reason the list above is: a formula with several inputs plus its
            // conditions is taller than the space left over, and the half it
            // would push off is the half being read.
            rail.spawn((
                Node {
                    width: percent(100),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(5),
                    flex_shrink: 1.0,
                    min_height: px(0),
                    max_height: vh(34),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                ScrollPane,
            ))
            .with_children(|detail| {
                // The list can only offer recorded methods, but `subject` also
                // accepts the book's pin, and that one can be anything the
                // chemist opened in the manual. `formula_strip` has no gate of
                // its own, so this is the one that matters.
                if !knowledge.is_known(reaction.id) {
                    detail.spawn(label(
                        "Not recorded yet. The manual (B) has its hints and what it would \
                         cost to study.",
                        12.0,
                        TEXT_DIM,
                    ));
                    return;
                }
                formula_strip(detail, db, reaction, icons);
                let presentation = RecipePresentation::new(reaction, None);
                let mut conditions = vec![presentation.processing, presentation.temperature];
                conditions.extend(presentation.ph);
                conditions.extend(presentation.minimum_purity);
                detail.spawn(label(conditions.join("  ·  "), 12.0, TEXT_DIM));
                detail.spawn(label(preparation_line(db, reaction), 12.0, TEXT_DIM));
            });

            rail.spawn(styled_button(
                "Clear",
                PanelAction::CloseRailRecipe,
                ButtonTone::Utility,
            ));
        });
}

fn formula_strip(
    parent: &mut ChildSpawnerCommands,
    db: &ChemDb,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
) {
    card(parent, "FORMULA", |formula| {
        formula.spawn(wrap_row()).with_children(|line| {
            for (index, &(reagent, amount)) in reaction.reactants.iter().enumerate() {
                if index > 0 {
                    line.spawn(label("+", 18.0, TEXT_DIM));
                }
                reagent_token(line, db, reagent, amount);
            }
            line.spawn(label("→", 24.0, BOOK_ACCENT));
            for (index, &(reagent, amount)) in reaction.products.iter().enumerate() {
                if index > 0 {
                    line.spawn(label("+", 18.0, TEXT_DIM));
                }
                reagent_token(line, db, reagent, amount);
            }
        });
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
                    reagent_token(catalysts, db, reagent, amount);
                }
            });
        }
    });
}

fn process_dashboard(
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
                    chem_sim::ReactionProcess::Agitated { .. } => BookIcon::Agitate,
                    chem_sim::ReactionProcess::Ambient => BookIcon::DirectMix,
                },
                match reaction.process {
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

        if let chem_sim::ReactionProcess::Agitated { side_a, side_b } = &reaction.process {
            process.spawn(label("PREPARE SEPARATELY", 12.0, TEXT_DIM));
            process.spawn(wrap_row()).with_children(|sides| {
                sides.spawn(label("A", 13.0, BOOK_ACCENT));
                for &(reagent, amount) in side_a {
                    reagent_token(sides, db, reagent, amount);
                }
                sides.spawn(label("/  B", 13.0, BOOK_ACCENT));
                for &(reagent, amount) in side_b {
                    reagent_token(sides, db, reagent, amount);
                }
            });
        }
    });
}

fn processing_value(reaction: &chem_sim::Reaction) -> String {
    match (&reaction.process, reaction.rate) {
        (chem_sim::ReactionProcess::Agitated { .. }, Some(rate)) => {
            format!("4–8s  /  {rate}u·s⁻¹")
        }
        (_, Some(rate)) => format!("{rate}u·s⁻¹"),
        (_, None) => "instant".to_string(),
    }
}

fn profile_fact(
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

fn effects_dashboard(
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
            profile_fact(
                facts,
                icons,
                BookIcon::Overdose,
                "OVERDOSE EFFECTS",
                if coverage.overdose_effects == 0 {
                    "none".to_string()
                } else {
                    effect_list(&product.overdose_effects)
                },
                "Effects applied while the bloodstream quantity exceeds its overdose threshold.",
                Color::srgb(0.93, 0.58, 0.36),
            );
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
            profile_fact(
                facts,
                icons,
                BookIcon::Aftereffect,
                "AFTEREFFECTS",
                if coverage.after_effects == 0 {
                    "none".to_string()
                } else {
                    effect_list(&product.after_effects)
                },
                "Effects applied when the reagent finally clears from the body.",
                Color::srgb(0.78, 0.68, 0.92),
            );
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

        effects.spawn(label("WORLD BEHAVIOR", 13.0, Color::srgb(0.60, 0.74, 0.92)));
        effects.spawn(wrap_row()).with_children(|world| {
            if coverage.world_effects == 0 {
                fact_chip(
                    world,
                    icons,
                    BookIcon::Utility,
                    "none",
                    "World behavior",
                    "No direct environmental effect.",
                    TEXT_DIM,
                );
            } else {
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
            }
        });
    });
}

fn world_effect_icon(effect: &chem_sim::WorldEffect) -> (BookIcon, &'static str, Color) {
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
fn spawn_recipe_tree(
    columns: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    root: &chem_sim::Reaction,
    open: &[u64],
    icons: &BookIconAssets,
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
                    recipe_detail(pane, db, knowledge, progress, root, icons);
                });
        });
}

/// What a [`tree_branch`] is drawing.
#[derive(Clone, Copy)]
enum TreeStep<'a> {
    /// The recipe the screen is about. Drawn through its own reaction rather
    /// than `producer_of` its product, which may name a different method.
    Root(&'a chem_sim::Reaction),
    Input {
        reagent: ReagentId,
        amount: Units,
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
fn tree_branch(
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
fn tree_bracket(first: bool, last: bool) -> impl Bundle {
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
fn tree_connector() -> impl Bundle {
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
fn tree_card(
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
        TreeStep::Input {
            reagent,
            amount,
            catalyst,
        } => (Some(reagent), Some(amount), catalyst),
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
            if let (Some(definition), Some(reagent)) = (definition, reagent) {
                if definition.dispensable && !knowledge.is_reagent_unlocked(db, reagent) {
                    card.spawn(label(
                        format!("locked at ChemMaster 5000 / tier {}", definition.tier),
                        12.0,
                        Color::srgb(0.80, 0.60, 0.45),
                    ));
                }
            }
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
fn recipe_detail(
    pane: &mut ChildSpawnerCommands,
    db: &ChemDb,
    knowledge: &Knowledge,
    progress: &RecipeProgress,
    reaction: &chem_sim::Reaction,
    icons: &BookIconAssets,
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
            formula_strip(entry, db, reaction, icons);
            process_dashboard(entry, db, reaction, icons);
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
        entry.spawn(label(recipe_complexity_line(reaction), 13.0, TEXT_DIM));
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
                        format!("Study further  ({HINT_COST} research)"),
                        PanelAction::BuyHint(reaction.id),
                    ));
                } else {
                    row.spawn(label(
                        format!("Needs {HINT_COST} research to study further."),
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
fn recipes_in<'a>(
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
fn category_counts(db: &ChemDb, knowledge: &Knowledge, section: BookSection) -> (usize, usize) {
    let recipes = recipes_in(db, knowledge, section);
    let known = recipes
        .iter()
        .filter(|reaction| knowledge.is_known(reaction.id))
        .count();
    (known, recipes.len())
}

/// Marks whichever scrollable region the currently-open panel has - the
/// reference book's entry list or formula tree, or the standing board's
/// radio-history-plus-shop pane. Shared rather than one marker per panel:
/// `sync_panel` despawns the whole `PanelRoot` subtree before rebuilding it,
/// and only ever shows the book *or* one machine panel at a time, so there is
/// never more than one scrollable region alive at once for this to be
/// ambiguous about.
///
/// `pub(crate)`: `settings::settings_body`/`controls_body` reuse it for the
/// same reason a machine panel does - the pre-game Settings/Controls screens
/// and the pause-reached ones both got dense enough to outgrow a bare window,
/// and this is the one scroll idiom the UI already has. Still never more than
/// one alive at once: the pause overlay only exists while `Paused` is true,
/// which requires roaming to be false, so it can never coexist with a machine
/// panel's own pane; and of the pre-menu states only the legal gate spawns one,
/// on a screen that is the only thing alive at the time.
#[derive(Component)]
pub(crate) struct ScrollPane;

/// Temporary instruction panes are recreated after the main panel restores its scroll.
#[derive(Component)]
pub(crate) struct SkipScrollRestore;

/// Mouse wheel scrolls whichever panel is open.
///
/// Written straight onto the one scrollable node rather than through Bevy's
/// pointer-hover scroll events: the cursor is grabbed and invisible while a
/// panel is open, so there is no hover target to route through, and only one
/// [`ScrollPane`] ever exists at a time for this to be ambiguous about.
fn scroll_active_pane(
    mut wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut book: Query<
        (
            Entity,
            &mut ScrollPosition,
            &ComputedNode,
            &UiGlobalTransform,
        ),
        With<ScrollPane>,
    >,
) {
    let scrolled: f32 = wheel
        .read()
        .map(|event| match event.unit {
            bevy::input::mouse::MouseScrollUnit::Line => event.y * 24.0,
            bevy::input::mouse::MouseScrollUnit::Pixel => event.y,
        })
        .sum();
    if scrolled == 0.0 {
        return;
    }

    let cursor = windows
        .iter()
        .next()
        .and_then(Window::physical_cursor_position);
    // A board contains a radio pane inside its page. Wheel input goes to the
    // smallest pane under the pointer that has somewhere to go, so scrolling
    // the radio does not also move the surrounding service controls, and a
    // recipe tree that fits does not swallow the page's scroll.
    let travel = |node: &ComputedNode| (node.content_size() - node.size()).max(Vec2::ZERO);
    let hovered = cursor.and_then(|cursor| {
        book.iter()
            .filter(|(_, _, node, transform)| {
                travel(node) != Vec2::ZERO
                    && node
                        .normalize_point(**transform, cursor)
                        .is_some_and(|p| p.x.abs() <= 0.5 && p.y.abs() <= 0.5)
            })
            .min_by(|a, b| (a.2.size().x * a.2.size().y).total_cmp(&(b.2.size().x * b.2.size().y)))
            .map(|(entity, ..)| entity)
    });
    let only = (book.iter().count() == 1).then(|| book.iter().next().unwrap().0);
    for (entity, mut position, computed, _) in &mut book {
        if Some(entity) != hovered.or(only) {
            continue;
        }
        // Content bigger than the box is exactly how far it can travel. A pane
        // that only overflows sideways - the recipe tree - takes the wheel
        // horizontally.
        let limit = travel(computed) * computed.inverse_scale_factor();
        if limit.y == 0.0 && limit.x > 0.0 {
            position.x = (position.x - scrolled).clamp(0.0, limit.x);
        } else {
            position.y = (position.y - scrolled).clamp(0.0, limit.y);
        }
    }
}

/// Renders a recipe as `1 Oxygen + 1 Carbon + 1 Sugar  →  3 Inaprovaline`.
/// Workstation and provenance instructions for a known recipe.
fn preparation_line(db: &ChemDb, reaction: &chem_sim::Reaction) -> String {
    let ingredients = |side: &[(ReagentId, Units)]| {
        side.iter()
            .map(|(id, amount)| format!("{amount} {}", db.reagents.get(*id).name))
            .collect::<Vec<_>>()
            .join(" + ")
    };
    match &reaction.process {
        chem_sim::ReactionProcess::Ambient => {
            if reaction.min_temp.is_some() || reaction.max_temp.is_some() {
                "Workstation: Reaction Chamber; ordinary container mixing is allowed once the temperature is valid."
                    .to_string()
            } else {
                "Workstation: ordinary container or ChemMaster 5000; combines on contact."
                    .to_string()
            }
        }
        chem_sim::ReactionProcess::Agitated { side_a, side_b } => format!(
            "Workstation: Mixing Chamber. Prepare separately: [{}]  /  [{}], then agitate either direction.",
            ingredients(side_a),
            ingredients(side_b)
        ),
    }
}

/// Temperature envelope and player-facing duration for a known recipe.
#[cfg(test)]
fn condition_line(reaction: &chem_sim::Reaction) -> String {
    let temperature = match (reaction.min_temp, reaction.max_temp) {
        (Some(min), Some(max)) => format!("Temperature: {min} to {max}"),
        (Some(min), None) => format!("Temperature: at least {min}"),
        (None, Some(max)) => format!("Temperature: no more than {max}"),
        (None, None) => "Temperature: ambient is fine".to_string(),
    };
    let processing = match (&reaction.process, reaction.rate) {
        (chem_sim::ReactionProcess::Agitated { .. }, Some(rate)) => {
            format!("Agitation: typically 4–8s for an order batch ({rate} reaction-u/s)")
        }
        (_, Some(rate)) => format!("Processing: timed at {rate} reaction-u/s"),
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

/// Body, crash, route and station behavior for the product of a known recipe.
#[cfg(test)]
fn reagent_profile_lines(reagent: &chem_sim::Reagent) -> Vec<String> {
    let body = effect_list(&reagent.effects);
    let overdose = effect_list(&reagent.overdose_effects);
    let critical = effect_list(&reagent.critical_effects);
    let after = effect_list(&reagent.after_effects);
    let world = reagent
        .world_effects
        .iter()
        .map(world_effect_text)
        .collect::<Vec<_>>()
        .join(", ");

    let mut lines = Vec::new();
    lines.push(format!(
        "Chemical profile: pH {:.1}, {}.",
        reagent.ph,
        if reagent.controlled {
            "controlled substance"
        } else {
            "unrestricted"
        }
    ));
    if let Some(explosive) = reagent.explosive {
        lines.push(format!(
            "Energetic hazard: activates at {:.0} K (strength {:.1}, modifier {:.1}).",
            explosive.activation_temp.0, explosive.strength, explosive.modifier
        ));
    }
    lines.push(format!(
        "Bodily effects: {}",
        if body.is_empty() {
            if reagent.intentionally_inert {
                "intentionally inert".to_string()
            } else {
                "no direct bloodstream effect".to_string()
            }
        } else {
            body
        }
    ));
    if !reagent.targeted_purges.is_empty() {
        let targets = reagent
            .targeted_purges
            .iter()
            .map(|(target, amount)| format!("{} {amount}/tick", target.replace('_', " ")))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Targeted bloodstream purge: {targets}."));
    }
    lines.push(format!(
        "Overdose effects: {}",
        if overdose.is_empty() {
            "none"
        } else {
            &overdose
        }
    ));
    if !critical.is_empty() {
        lines.push(format!("Critical overdose: {critical}"));
    }
    lines.push(format!(
        "Aftereffects when cleared: {}",
        if after.is_empty() { "none" } else { &after }
    ));
    lines.push(if reagent.effects.is_empty() && reagent.overdose_effects.is_empty() {
        "Application routes: environmental release; no therapeutic body route."
            .to_string()
    } else {
        "Application routes: inject (full/fast), ingest (slow/60%), patch (full/topical), aimed spray (35% topical), splash or puddle contact (15%), smoke inhalation (40% direct)."
            .to_string()
    });
    lines.push(format!(
        "World behavior: {}",
        if world.is_empty() {
            "none".to_string()
        } else {
            world
        }
    ));
    lines
}

fn effect_list(effects: &[chem_sim::ReagentEffect]) -> String {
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

fn world_effect_text(effect: &chem_sim::WorldEffect) -> String {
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

fn recipe_line(db: &ChemDb, reaction: &chem_sim::Reaction) -> String {
    let part = |pairs: &[(ReagentId, Units)]| {
        pairs
            .iter()
            .map(|(id, amount)| format!("{} {}", amount, db.reagents.get(*id).name))
            .collect::<Vec<_>>()
            .join(" + ")
    };

    let mut line = format!(
        "{}  →  {}",
        part(&reaction.reactants),
        part(&reaction.products)
    );
    if !reaction.catalysts.is_empty() {
        // Catalysts read as ingredients unless they are called out, and a
        // player who consumes their only plasma has learned the wrong lesson.
        line.push_str(&format!(
            "     (catalyst: {}, not consumed)",
            part(&reaction.catalysts)
        ));
    }
    line
}

// ---------------------------------------------------------------------------
// Order queue
// ---------------------------------------------------------------------------

#[derive(Component)]
struct OrderSlot(usize);

/// JOYEUSE's open request. Its own row, outside the department slots: it is
/// not a crew order and does not take one of their places.
#[derive(Component)]
struct AiRequestSlot;

#[derive(Component)]
struct ShiftReadout;

/// Compact, undisclosed call-over indicators for the two waiting visitors.
#[derive(Component)]
struct PleaLine;

/// Which phase the lab is in, and what ends it.
#[derive(Component)]
struct PhaseBanner;

#[derive(Component)]
struct OrderQueue;

#[derive(Component)]
struct HudCardHeader;

// The disjointness filters are noisy inline; naming them keeps the queue
// system's signature readable.
type ShiftText<'w, 's> = Single<
    'w,
    's,
    &'static mut Text,
    (
        With<ShiftReadout>,
        Without<OrderSlot>,
        Without<PleaLine>,
        Without<PhaseBanner>,
    ),
>;
type PleaText<'w, 's> = Single<
    'w,
    's,
    (&'static mut Text, &'static mut Node),
    (
        With<PleaLine>,
        Without<OrderSlot>,
        Without<ShiftReadout>,
        Without<PhaseBanner>,
    ),
>;
type BannerText<'w, 's> = Single<
    'w,
    's,
    &'static mut Text,
    (
        With<PhaseBanner>,
        Without<OrderSlot>,
        Without<ShiftReadout>,
        Without<PleaLine>,
    ),
>;

/// Fixed slots, filled in each frame.
///
/// The queue shows a live countdown, so rebuilding it on change would mean
/// rebuilding every frame. Writing into pre-spawned rows keeps it to a couple
/// of string comparisons instead.
fn spawn_order_queue(mut commands: Commands, icons: Res<BookIconAssets>) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(16),
                right: px(16),
                width: px(350),
                max_width: percent(36),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(12)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.035, 0.05, 0.07, 0.97)),
            BorderColor::all(Color::srgb(0.21, 0.31, 0.40)),
            OrderQueue,
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|queue| {
            queue
                .spawn(Node {
                    column_gap: px(9),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(icon_image(&icons, BookIcon::Orders, 20.0, BOOK_ACCENT));
                    header.spawn(label("ORDER DESK", 16.0, TEXT));
                });
            queue.spawn((label("", 12.0, LABEL_INK), PhaseBanner));
            queue.spawn(accent_rule(BOOK_ACCENT.with_alpha(0.5)));
            for index in 0..ORDER_SLOTS {
                queue
                    .spawn((
                        hud_card_node(),
                        BackgroundColor(INSET_BG),
                        BorderColor::all(BOOK_ACCENT),
                        OrderSlot(index),
                    ))
                    .with_children(|card| {
                        spawn_hud_card_text(card, |field| (OrderCardText(index, field),))
                    });
            }
            queue
                .spawn((
                    hud_card_node(),
                    BackgroundColor(INSET_BG),
                    BorderColor::all(LABEL_INK),
                    AiRequestSlot,
                ))
                .with_children(|card| spawn_hud_card_text(card, |field| (AiRequestText(field),)));
            queue.spawn((
                label("", 13.0, TEXT_SECONDARY),
                PleaLine,
                Node {
                    display: Display::None,
                    padding: UiRect::all(px(10)),
                    border_radius: BorderRadius::all(px(5)),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.085, 0.12, 0.13)),
            ));
            queue.spawn((label("", 12.0, TEXT_SECONDARY), ShiftReadout));
        });
}

#[derive(Clone, Copy)]
enum HudField {
    Name,
    Timer,
    Requirement,
    Detail,
}
#[derive(Component)]
struct OrderCardText(usize, HudField);
#[derive(Component)]
struct AiRequestText(HudField);

#[derive(Component)]
struct HudCardField(HudField);

struct HudOrderLine {
    name: String,
    timer: String,
    requirement: String,
    detail: String,
    accent: Color,
}
impl HudOrderLine {
    fn text(&self, field: HudField) -> &str {
        match field {
            HudField::Name => &self.name,
            HudField::Timer => &self.timer,
            HudField::Requirement => &self.requirement,
            HudField::Detail => &self.detail,
        }
    }
}

fn hud_card_node() -> Node {
    Node {
        display: Display::None,
        width: percent(100),
        flex_direction: FlexDirection::Column,
        row_gap: px(3),
        padding: UiRect::axes(px(9), px(6)),
        border: UiRect {
            left: px(3),
            right: px(1),
            top: px(1),
            bottom: px(1),
        },
        border_radius: BorderRadius::all(px(5)),
        ..default()
    }
}

fn spawn_hud_card_text<B: Bundle>(card: &mut ChildSpawnerCommands, marker: impl Fn(HudField) -> B) {
    card.spawn((
        Node {
            width: percent(100),
            column_gap: px(8),
            align_items: AlignItems::Start,
            ..default()
        },
        HudCardHeader,
    ))
    .with_children(|header| {
        header.spawn((
            label("", 13.0, TEXT_SECONDARY),
            marker(HudField::Name),
            HudCardField(HudField::Name),
            Node {
                min_width: px(0),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                ..default()
            },
        ));
        header.spawn((
            label("", 14.0, BOOK_ACCENT),
            marker(HudField::Timer),
            HudCardField(HudField::Timer),
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(6), px(2)),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(Color::srgb(0.10, 0.15, 0.20)),
        ));
    });
    card.spawn((
        label("", 16.0, TEXT),
        marker(HudField::Requirement),
        HudCardField(HudField::Requirement),
    ));
    card.spawn((
        label("", 11.0, TEXT_SECONDARY),
        marker(HudField::Detail),
        HudCardField(HudField::Detail),
    ));
}

/// Crowded queues use two lines per card so every department and JOYEUSE
/// remain on screen, including with a larger UI scale. Holds and practice
/// remain in the timer chip; R&D also carries its qualifier there.
fn fit_order_queue(
    scale: Option<Res<UiScale>>,
    cameras: Query<&Camera>,
    mut nodes: Query<
        (
            &mut Node,
            Option<&OrderSlot>,
            Has<AiRequestSlot>,
            Has<HudCardHeader>,
            Option<&HudCardField>,
            Has<OrderQueue>,
        ),
        Or<(
            With<OrderSlot>,
            With<AiRequestSlot>,
            With<HudCardHeader>,
            With<HudCardField>,
            With<OrderQueue>,
        )>,
    >,
    mut fonts: Query<(&HudCardField, &mut TextFont)>,
) {
    let count = nodes
        .iter()
        .filter(|(node, slot, ai, _, _, _)| {
            (slot.is_some() || *ai) && node.display != Display::None
        })
        .count();
    let height = cameras
        .iter()
        .filter(|camera| camera.is_active)
        .find_map(Camera::logical_viewport_size)
        .map_or(768.0, |size| size.y)
        / scale.as_deref().map_or(1.0, |scale| scale.0.max(0.1));
    let dense = count > 4 || 100.0 + count as f32 * 82.0 > height - 32.0;
    for (mut node, slot, ai, header, field, queue) in &mut nodes {
        let mut wanted = (*node).clone();
        if queue {
            wanted.padding = UiRect::all(px(if dense { 8 } else { 12 }));
            wanted.row_gap = px(if dense { 3 } else { 6 });
            wanted.max_width = percent(if dense { 43 } else { 36 });
        } else if slot.is_some() || ai {
            wanted.padding =
                UiRect::axes(px(if dense { 7 } else { 9 }), px(if dense { 2 } else { 6 }));
            wanted.row_gap = px(if dense { 0 } else { 3 });
        } else if header {
            wanted.column_gap = px(if dense { 6 } else { 8 });
        } else if let Some(field) = field {
            match field.0 {
                HudField::Detail => {
                    wanted.display = if dense { Display::None } else { Display::Flex };
                }
                HudField::Timer => {
                    wanted.padding =
                        UiRect::axes(px(if dense { 5 } else { 6 }), px(if dense { 1 } else { 2 }));
                }
                _ => {}
            }
        }
        if *node != wanted {
            *node = wanted;
        }
    }
    for (field, mut font) in &mut fonts {
        let wanted = match field.0 {
            HudField::Name => {
                if dense {
                    12.0
                } else {
                    13.0
                }
            }
            HudField::Timer => {
                if dense {
                    12.0
                } else {
                    14.0
                }
            }
            HudField::Requirement => {
                if dense {
                    14.0
                } else {
                    16.0
                }
            }
            HudField::Detail => 11.0,
        };
        if font.font_size != bevy::text::FontSize::Px(wanted) {
            font.font_size = bevy::text::FontSize::Px(wanted);
        }
    }
}

fn hud_order_line(
    member: &CrewMember,
    order: &Order,
    development: bool,
    held: bool,
    db: &ChemDb,
) -> HudOrderLine {
    let practice = member.name == "Practice Customer";
    let remaining = order.remaining().ceil() as u32;
    let department = Department::from_role(&member.role);
    let accent = if held {
        LABEL_INK
    } else if !development && !practice && order.remaining() < 30.0 {
        Color::srgb(1.0, 0.66, 0.52)
    } else {
        department.map_or(BOOK_ACCENT, shop::accent)
    };
    HudOrderLine {
        name: member.name.clone(),
        timer: if held {
            "HOLD".into()
        } else if practice {
            "PRACTICE".into()
        } else if development {
            format!("{}:{:02} R&D", remaining / 60, remaining % 60)
        } else {
            format!("{}:{:02}", remaining / 60, remaining % 60)
        },
        requirement: crate::order_intake::requirements(order, db),
        detail: if held {
            "SECURITY HOLD - delivery paused".into()
        } else if practice {
            "UNTIMED PRACTICE".into()
        } else {
            format!(
                "{}  |  {}",
                department.map_or(member.role.as_str(), |d| d.label()),
                if development {
                    "OPTIONAL R&D"
                } else if remaining < 30 {
                    "DUE SOON"
                } else {
                    "ACCEPTED"
                }
            )
        },
        accent,
    }
}

/// The one line that tells the player which shift this is and whether the lab
/// is taking requests.
///
/// Pure so all three wordings can be checked at once. There is still no phase
/// clock - the sign and the shift boundary are both the player's own, worked
/// at the standing board - but the number is what turns "another order" into
/// "shift six", which is the whole reason shifts came back.
fn accepting_banner_line(shift: &Shift) -> String {
    let state = if shift.called {
        "CLOSED OUT - debrief at the board"
    } else if shift.accepting_orders {
        "OPEN - crew are coming in"
    } else {
        "CLOSED - not accepting requests"
    };
    // A drain nobody can see is indistinguishable from a bug, and this is the
    // one line already on screen saying the lab is shut. `closure_pressure` is
    // points already taken from every department, so it reads as a running
    // total rather than a warning the player has to interpret. Zero whenever
    // the lab is open, so the open banner is untouched - see
    // `shift::impatience`.
    let souring = match shift.closure_pressure {
        0 => String::new(),
        points => format!("  |  departments souring (-{points})"),
    };
    format!("SHIFT {}  |  {state}{souring}", shift.shift_number)
}

fn update_phase_banner(
    shift: Res<Shift>,
    banner: BannerText,
    session: Option<Res<crate::session::SessionKind>>,
) {
    let line = if session.as_deref() == Some(&crate::session::SessionKind::Training) {
        "TRAINING | UNTIMED PRACTICE".to_string()
    } else {
        accepting_banner_line(&shift)
    };
    let mut banner = banner.into_inner();
    if banner.0 != line {
        banner.0 = line;
    }
}

#[allow(clippy::too_many_arguments)]
fn update_order_queue(
    db: Res<ChemDb>,
    settings: Option<Res<crate::settings::Settings>>,
    instructions: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    shift: Res<Shift>,
    orders: Query<(
        &CrewMember,
        &Order,
        Has<DevelopmentOrder>,
        Has<crate::security_case::OrderHold>,
    )>,
    waiting: Query<(&CrewMember, &crate::order_intake::AwaitingConversation)>,
    mut slots: Query<(&OrderSlot, &mut Node, &mut BorderColor)>,
    mut labels: Query<
        (&OrderCardText, &mut Text, &mut TextColor),
        (Without<ShiftReadout>, Without<PleaLine>),
    >,
    readout: ShiftText,
    plea_line: PleaText,
) {
    let mut accepted: Vec<_> = orders.iter().collect();
    accepted.sort_by(|a, b| {
        a.1.remaining()
            .total_cmp(&b.1.remaining())
            .then(a.0.name.cmp(&b.0.name))
    });
    let lines: Vec<_> = accepted
        .iter()
        .map(|(member, order, development, held)| {
            hud_order_line(member, order, *development, *held, &db)
        })
        .collect();
    for (slot, mut node, mut border) in &mut slots {
        let entry = lines.get(slot.0);
        let display = if entry.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        if let Some(entry) = entry {
            let wanted = BorderColor::all(entry.accent.with_alpha(0.65));
            if *border != wanted {
                *border = wanted;
            }
        }
    }
    for (label, mut text, mut color) in &mut labels {
        let Some(line) = lines.get(label.0) else {
            continue;
        };
        let next = font_safe_text(line.text(label.1));
        if text.0 != next {
            text.0 = next;
        }
        let wanted = match label.1 {
            HudField::Timer => line.accent,
            HudField::Requirement => TEXT,
            _ => TEXT_SECONDARY,
        };
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
    let mut visitors: Vec<_> = waiting.iter().collect();
    visitors.sort_by_key(|(_, p)| p.id);
    let calls = visitors
        .iter()
        .map(|(member, p)| {
            format!(
                "{} / {} window\n{}",
                member.name,
                if member.role == "Medical" {
                    "Medical"
                } else {
                    "Public"
                },
                if p.arrived {
                    "WAITING TO SPEAK"
                } else {
                    "ON THE WAY"
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let (mut plea_text, mut plea_node) = plea_line.into_inner();
    plea_node.display = if calls.is_empty() {
        Display::None
    } else {
        Display::Flex
    };
    if plea_text.0 != calls {
        plea_text.0 = calls;
    }
    let extra = accepted.len().saturating_sub(ORDER_SLOTS);
    let summary = format!(
        "{} active{}  |  {}: Crew & orders\n{} delivered  /  {} botched",
        accepted.len(),
        if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        },
        crate::local_input::presentation::binding_label(
            "{social}",
            settings
                .as_deref()
                .map_or(KeyCode::KeyN, |s| s.bindings.social),
            instructions.as_deref()
        ),
        shift.succeeded,
        shift.botched
    );
    let mut readout = readout.into_inner();
    if readout.0 != summary {
        readout.0 = summary;
    }
}

fn update_ai_request_slot(
    cards: Query<&crate::rogue_ai::AiRequestCard>,
    slot: Single<(&mut Node, &mut BorderColor), With<AiRequestSlot>>,
    mut labels: Query<(&AiRequestText, &mut Text, &mut TextColor)>,
) {
    let (mut node, mut border) = slot.into_inner();
    let card = cards.iter().next();
    let display = if card.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != display {
        node.display = display;
    }
    let Some(card) = card else {
        return;
    };
    let line = HudOrderLine {
        name: "JOYEUSE".into(),
        timer: format!("{}:{:02}", card.seconds / 60, card.seconds % 60),
        requirement: format!("{}u {}", card.units, card.reagent),
        detail: "BRIDGE CORE INTAKE".into(),
        accent: if card.seconds < 30 {
            Color::srgb(1.0, 0.66, 0.52)
        } else {
            LABEL_INK
        },
    };
    let wanted = BorderColor::all(line.accent.with_alpha(0.65));
    if *border != wanted {
        *border = wanted;
    }
    for (label, mut text, mut color) in &mut labels {
        let next = font_safe_text(line.text(label.0));
        if text.0 != next {
            text.0 = next;
        }
        let wanted = match label.0 {
            HudField::Timer => line.accent,
            HudField::Requirement => TEXT,
            _ => TEXT_SECONDARY,
        };
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
}

// ---------------------------------------------------------------------------
// Discovery toast
// ---------------------------------------------------------------------------

/// A purchase the mailbox had no room for.
fn announce_mailbox_full(
    mut refused: MessageReader<crate::mailbox::MailboxFull>,
    mut toasts: MessageWriter<ShowToast>,
) {
    if refused.read().last().is_some() {
        toasts.write(ShowToast {
            kicker: "",
            title: "Mailbox full".to_string(),
            subtitle: String::new(),
            background: Color::srgba(0.24, 0.12, 0.09, 0.94),
        });
    }
}

#[derive(Component)]
struct Toast(Timer);

/// Something worth interrupting for.
///
/// A message rather than a direct spawn so that [`show_toasts`] is the only
/// thing that ever puts one on screen. Despawning through `Commands` is
/// deferred, so two spawners in the same frame - a recipe discovered as the
/// shift ends, or a reaction cascade discovering two at once - would each see a
/// stale "no toasts exist" and stack their cards at the same position.
#[derive(Message)]
struct ShowToast {
    kicker: &'static str,
    title: String,
    subtitle: String,
    background: Color,
}

/// Puts up at most one card per frame.
///
/// One at a time on purpose: two moments worth interrupting for that land
/// together are still one interruption, and stacked cards would cover the room.
/// The newest wins, because it is the one describing what just happened.
fn show_toasts(
    mut commands: Commands,
    mut requests: MessageReader<ShowToast>,
    existing: Query<Entity, With<Toast>>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    for toast in &existing {
        commands.entity(toast).despawn();
    }
    spawn_toast(
        &mut commands,
        request.kicker,
        request.title.clone(),
        request.subtitle.clone(),
        request.background,
    );
}

fn spawn_toast(
    commands: &mut Commands,
    kicker: &'static str,
    title: String,
    subtitle: String,
    background: Color,
) {
    let kicker_text = kicker.to_string();
    let kicker_color = Color::srgb(0.95, 0.88, 0.45);

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: percent(22),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Toast(Timer::from_seconds(4.5, TimerMode::Once)),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|toast| {
            toast
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(22), px(12)),
                        row_gap: px(3),
                        border_radius: BorderRadius::all(px(6)),
                        ..default()
                    },
                    BackgroundColor(background),
                ))
                .with_children(|card| {
                    card.spawn(label(kicker_text, 12.0, kicker_color));
                    card.spawn(label(title, 20.0, TEXT));
                    card.spawn(label(subtitle, 12.0, TEXT_DIM));
                });
        });
}

/// A brief banner when a recipe is worked out.
///
/// The radio carries it too, but the radio is a slow feed you might be looking
/// away from - and discovering a recipe is the one moment that deserves to
/// interrupt.
fn announce_discoveries(
    mut discovered: MessageReader<RecipeDiscovered>,
    mut toasts: MessageWriter<ShowToast>,
) {
    for event in discovered.read() {
        toasts.write(ShowToast {
            kicker: "RECIPE RECORDED",
            title: event.name.clone(),
            subtitle: "Added to your reference book (B)".to_string(),
            background: Color::srgba(0.10, 0.20, 0.13, 0.94),
        });
    }
}

/// What the sign toast last said, so it only fires on an actual change.
///
/// A resource rather than the `Local<Option<bool>>` it was, for the reason
/// `LastPanel` is one: a `Local` cannot be reset from outside, so a session
/// that ended with the sign down left `Some(false)` behind and the *next*
/// session announced itself as "back open" on its first frame.
#[derive(Resource, Default)]
pub struct LastSignState(Option<(bool, bool)>);

/// Toasts when the sign flips or the shift is called.
///
/// Watches `Shift` from `Update` rather than the messages themselves, because
/// this runs on both ends - a joined chemist needs to notice their partner
/// flipping the sign too, and only the replicated resource reaches them, not
/// the client message that caused it.
fn announce_accepting_toggle(
    shift: Res<Shift>,
    mut announced: ResMut<LastSignState>,
    mut toasts: MessageWriter<ShowToast>,
) {
    let now = (shift.accepting_orders, shift.called);
    if announced.0 == Some(now) {
        return;
    }
    // Don't toast the very first frame - that would just announce "open" the
    // instant every session starts.
    let first_run = announced.0.is_none();
    announced.0 = Some(now);
    if first_run {
        return;
    }

    let (kicker, subtitle, background) = match now {
        // Called takes precedence over the sign: the sign is necessarily down
        // for a shift to be called at all, so reporting "closed" here would be
        // announcing the lesser half of what just happened.
        (_, true) => (
            "SHIFT OVER",
            format!(
                "Shift {} closed out. Debrief at the board.",
                shift.shift_number
            ),
            Color::srgba(0.12, 0.16, 0.24, 0.94),
        ),
        (true, false) => (
            "OPEN",
            "Taking requests again.".to_string(),
            Color::srgba(0.10, 0.20, 0.13, 0.94),
        ),
        (false, false) => (
            "CLOSED",
            "Not accepting requests for a while.".to_string(),
            Color::srgba(0.18, 0.15, 0.09, 0.94),
        ),
    };

    toasts.write(ShowToast {
        kicker,
        title: "Chemistry".to_string(),
        subtitle,
        background,
    });
}

fn expire_toasts(mut commands: Commands, time: Res<Time>, mut toasts: Query<(Entity, &mut Toast)>) {
    for (entity, mut toast) in &mut toasts {
        if toast.0.tick(time.delta()).just_finished() {
            commands.entity(entity).despawn();
        }
    }
}

// ---------------------------------------------------------------------------
// Two-hand hotbar
// ---------------------------------------------------------------------------

#[derive(Component)]
struct HotbarCell(Hand);

#[derive(Component)]
enum HotbarText {
    Side(Hand),
    Key(Hand),
    Name(Hand),
    Amount(Hand),
}

/// A hotbar cell's [`slot_glass`], shown only while the hand holds glassware.
#[derive(Component)]
struct HotbarGlass(Hand);

/// The liquid inside a [`HotbarGlass`].
#[derive(Component)]
struct HotbarFill(Hand);

/// A hotbar cell's glyph, for anything in the hand that is not glassware.
#[derive(Component)]
struct HotbarGlyph(Hand);

/// The keycap-and-verb inspect hint, shown only on the active, occupied hand.
#[derive(Component)]
struct HotbarHint(Hand);

/// Gold for "the hand the next click acts with": the hotbar's active border,
/// and the hand captions in a machine panel's carried row, so the two read as
/// the same pair of hands.
const HAND_ACCENT: Color = Color::srgb(0.92, 0.80, 0.42);
const HOTBAR_EMPTY: Color = Color::srgba(0.045, 0.055, 0.075, 0.92);
const HOTBAR_HOLDING: Color = Color::srgba(0.09, 0.11, 0.145, 0.96);
const HOTBAR_EDGE: Color = Color::srgba(0.30, 0.36, 0.43, 0.55);

/// Characters of item name a 120px hotbar cell shows whole at 11pt.
const HOTBAR_NAME_CHARS: usize = 16;
const SLOT_GLASS_WIDTH: f32 = 22.0;
const SLOT_GLASS_HEIGHT: f32 = 28.0;
const SLOT_GLYPH_SIZE: f32 = 26.0;
/// The icon row's height, kept whether or not it holds anything so an empty
/// slot's name sits where a full one's does.
const SLOT_ICON_ROW: f32 = 30.0;

/// A solution's colour and how full its vessel is, quantised so a carried item
/// can sit in the `Eq` panel signature without rebuilding the panel every frame
/// over a float that moved in the fourth decimal place.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Liquid {
    rgb: [u8; 3],
    percent: u8,
}

impl Liquid {
    fn of(container: &Container, db: &ChemDb) -> Option<Self> {
        let fill = fill_fraction(container);
        if fill <= 0.0 {
            return None;
        }
        let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        let [r, g, b] = container.solution.color(&db.reagents);
        Some(Self {
            rgb: [byte(r), byte(g), byte(b)],
            // A drop still shows: 0% would read as empty.
            percent: (fill * 100.0).round().max(1.0) as u8,
        })
    }

    fn color(self) -> Color {
        let [r, g, b] = self.rgb;
        Color::srgb_u8(r, g, b)
    }
}

/// What a slot draws for the thing in it, the way an inventory game does:
/// glassware as a little beaker holding its own liquid, everything else as its
/// glyph from the book's icon set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemIcon {
    Glass,
    Glyph(BookIcon),
}

impl ItemIcon {
    fn of(container: Option<&Container>) -> Self {
        let Some(container) = container else {
            // ponytail: one generic glyph for every non-container item; give
            // `Interactable` an icon when wrenches and crops need telling apart.
            return Self::Glyph(BookIcon::Utility);
        };
        Self::Glyph(match container.kind {
            // A bottle borrows the beaker's silhouette; it is the same idea.
            ContainerKind::Beaker | ContainerKind::LargeBeaker | ContainerKind::Bottle => {
                return Self::Glass
            }
            ContainerKind::Syringe | ContainerKind::SyringeGun => BookIcon::Inject,
            ContainerKind::Pill => BookIcon::Ingest,
            ContainerKind::Patch => BookIcon::Patch,
            ContainerKind::SprayBottle
            | ContainerKind::PressureSprayer
            | ContainerKind::WaterGun
            | ContainerKind::ChemicalJet => BookIcon::Spray,
            ContainerKind::SmokeProjector => BookIcon::Smoke,
            ContainerKind::ChemicalCharge5
            | ContainerKind::ChemicalCharge10
            | ContainerKind::ChemicalCharge20 => BookIcon::Explosive,
            ContainerKind::PhPaper
            | ContainerKind::PhPaperStrongAcid
            | ContainerKind::PhPaperAcid
            | ContainerKind::PhPaperNeutral
            | ContainerKind::PhPaperBase
            | ContainerKind::PhPaperStrongBase => BookIcon::Ph,
            ContainerKind::Mop => BookIcon::Clean,
        })
    }
}

/// A glyph takes the colour of what it holds, lifted toward `TEXT` so a dark
/// liquid's syringe still shows on a dark cell.
fn glyph_tint(liquid: Option<Liquid>) -> Color {
    liquid.map_or(TEXT_SECONDARY, |liquid| liquid.color().mix(&TEXT, 0.3))
}

/// The machine panel's beaker in miniature: same glass, same rounded foot,
/// same opaque liquid. Its one child is a [`slot_fill`].
fn slot_glass() -> impl Bundle {
    (
        Node {
            width: px(SLOT_GLASS_WIDTH),
            height: px(SLOT_GLASS_HEIGHT),
            flex_shrink: 0.0,
            border: UiRect::all(px(2)),
            border_radius: BorderRadius {
                top_left: px(3),
                top_right: px(3),
                bottom_left: px(8),
                bottom_right: px(8),
            },
            overflow: Overflow::clip(),
            ..default()
        },
        BackgroundColor(Color::srgba(0.09, 0.10, 0.13, 0.65)),
        BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.28)),
        Pickable::IGNORE,
    )
}

/// Height, colour and surface line of a [`slot_fill`].
fn slot_fill_paint(liquid: Option<Liquid>) -> (Val, Color, Color) {
    match liquid {
        Some(liquid) => {
            let color = liquid.color();
            (
                percent(liquid.percent),
                color,
                color.mix(&Color::WHITE, 0.35),
            )
        }
        None => (percent(0), Color::NONE, Color::NONE),
    }
}

fn slot_fill(liquid: Option<Liquid>) -> impl Bundle {
    let (height, color, surface) = slot_fill_paint(liquid);
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            right: px(0),
            bottom: px(0),
            height,
            border: UiRect::top(px(1)),
            border_radius: BorderRadius::bottom(px(6)),
            ..default()
        },
        BackgroundColor(color),
        BorderColor::all(surface),
        Pickable::IGNORE,
    )
}

/// `text` made font-safe and cut to `max` characters, for a centred name under
/// a slot icon: centred text wider than its cell clips at both ends. Cut with
/// "..." because the UI font has no "…" - and after `font_safe_text`, so the
/// count is of what is actually drawn.
fn clip_chars(text: String, max: usize) -> String {
    let text = font_safe_text(text);
    if text.chars().count() <= max {
        return text;
    }
    let mut cut: String = text.chars().take(max.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

/// Everything a hotbar cell needs off the thing in the slot: what kind of
/// glassware it is, what a non-container item calls itself, and whatever the
/// player wrote on it.
type HotbarItems<'w, 's> = Query<
    'w,
    's,
    (
        &'static InventorySlot,
        Option<&'static Container>,
        Option<&'static Interactable>,
        Option<&'static crate::labels::Label>,
    ),
>;

/// A cell is 120px wide and its name does not wrap, so anything much over
/// eleven characters is cut off mid-word. These are the kinds whose full
/// `label()` is too long; everything else already fits.
fn hotbar_container_name(kind: ContainerKind) -> &'static str {
    match kind {
        ContainerKind::ChemicalCharge5 => "Charge 5s",
        ContainerKind::ChemicalCharge10 => "Charge 10s",
        ContainerKind::ChemicalCharge20 => "Charge 20s",
        ContainerKind::PhPaper
        | ContainerKind::PhPaperStrongAcid
        | ContainerKind::PhPaperAcid
        | ContainerKind::PhPaperNeutral
        | ContainerKind::PhPaperBase
        | ContainerKind::PhPaperStrongBase => "pH Paper",
        ContainerKind::SmokeProjector => "Smoke Proj.",
        ContainerKind::LargeBeaker => "Lg. Beaker",
        ContainerKind::PressureSprayer => "Press. Spr.",
        ContainerKind::ChemicalJet => "Chem. Jet",
        ContainerKind::SprayBottle => "Spray Btl.",
        ContainerKind::Patch => "Patch",
        _ => kind.label(),
    }
}

/// How much of a label a hotbar cell can show.
///
/// `labels::MAX_LABEL` (28) is sized for a bottle read at the counter, not for
/// a slot this narrow. Cut short rather than wrapped, because the cell also
/// has to hold a key number and a volume, and a name that reflows would move
/// both of them.
const HOTBAR_LABEL_CHARS: usize = 13;

fn hotbar_label(marked: &crate::labels::Label) -> String {
    let text = marked.0.trim();
    if text.chars().count() <= HOTBAR_LABEL_CHARS {
        return format!("\"{text}\"");
    }
    let cut: String = text.chars().take(HOTBAR_LABEL_CHARS).collect();
    format!("\"{cut}…\"")
}

/// The short name a carried item shows in a hotbar cell or pack wheel wedge.
/// The label wins over the kind: four identical beakers otherwise all read
/// "Beaker", and telling them apart means opening each one.
pub(crate) fn carried_item_name(
    container: Option<&Container>,
    interactable: Option<&Interactable>,
    label: Option<&crate::labels::Label>,
) -> String {
    match (container, interactable, label) {
        (_, _, Some(marked)) if !marked.0.trim().is_empty() => hotbar_label(marked),
        (Some(container), _, _) => hotbar_container_name(container.kind).to_string(),
        (None, Some(interactable), _) => interactable.label.clone(),
        _ => "Item".to_string(),
    }
}

fn spawn_hotbar(mut commands: Commands, icons: Res<BookIconAssets>) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(18),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(20),
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    padding: UiRect::all(px(5)),
                    column_gap: px(5),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    ..default()
                },
                BackgroundColor(PANEL_BG.with_alpha(0.86)),
                BorderColor::all(HOTBAR_EDGE.with_alpha(0.35)),
                BoxShadow(vec![ShadowStyle {
                    color: Color::BLACK.with_alpha(0.45),
                    x_offset: px(0),
                    y_offset: px(6),
                    spread_radius: px(0),
                    blur_radius: px(16),
                }]),
            ))
            .with_children(|bar| {
                for slot in Hand::ALL {
                    bar.spawn((
                        Node {
                            width: px(120),
                            height: px(84),
                            flex_direction: FlexDirection::Column,
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::Center,
                            padding: UiRect::all(px(5)),
                            border: UiRect::all(px(2)),
                            border_radius: BorderRadius::all(px(6)),
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        BackgroundColor(HOTBAR_EMPTY),
                        BorderColor::all(HOTBAR_EDGE),
                        BoxShadow::default(),
                        HotbarCell(slot),
                    ))
                    .with_children(|cell| {
                        cell.spawn(Node {
                            width: percent(100),
                            justify_content: JustifyContent::SpaceBetween,
                            align_items: AlignItems::Center,
                            ..default()
                        })
                        .with_children(|header| {
                            header.spawn((
                                Text::new(match slot {
                                    Hand::Left => "L",
                                    Hand::Right => "R",
                                }),
                                TextFont::from_font_size(12.0),
                                TextColor(TEXT_DIM),
                                HotbarText::Side(slot),
                            ));
                            header
                                .spawn((
                                    Node {
                                        align_items: AlignItems::Center,
                                        column_gap: px(3),
                                        ..default()
                                    },
                                    Visibility::Hidden,
                                    HotbarHint(slot),
                                ))
                                .with_children(|hint| {
                                    hint.spawn((
                                        Node {
                                            padding: UiRect::axes(px(4), px(0)),
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(3)),
                                            ..default()
                                        },
                                        BackgroundColor(HAND_ACCENT.with_alpha(0.10)),
                                        BorderColor::all(HAND_ACCENT.with_alpha(0.55)),
                                        children![(
                                            Text::new(""),
                                            TextFont::from_font_size(10.0),
                                            TextColor(HAND_ACCENT),
                                            HotbarText::Key(slot),
                                        )],
                                    ));
                                    hint.spawn((
                                        Text::new("inspect"),
                                        TextFont::from_font_size(10.0),
                                        TextColor(TEXT_DIM),
                                    ));
                                });
                        });
                        // The item itself, with its volume in the corner the
                        // way an inventory game puts a stack count.
                        cell.spawn(Node {
                            width: percent(100),
                            height: px(SLOT_ICON_ROW),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::End,
                            ..default()
                        })
                        .with_children(|icon| {
                            icon.spawn((slot_glass(), HotbarGlass(slot)))
                                .with_children(|glass| {
                                    glass.spawn((slot_fill(None), HotbarFill(slot)));
                                });
                            icon.spawn((
                                icon_image(
                                    &icons,
                                    BookIcon::Utility,
                                    SLOT_GLYPH_SIZE,
                                    TEXT_SECONDARY,
                                ),
                                HotbarGlyph(slot),
                            ));
                            icon.spawn((
                                Text::new(""),
                                TextFont::from_font_size(10.0),
                                TextColor(TEXT_SECONDARY),
                                Node {
                                    position_type: PositionType::Absolute,
                                    right: px(0),
                                    bottom: px(0),
                                    ..default()
                                },
                                HotbarText::Amount(slot),
                            ));
                        });
                        cell.spawn((
                            Text::new(""),
                            TextFont::from_font_size(11.0),
                            TextColor(TEXT),
                            // Fixed-height cell: a name that wrapped would push
                            // out through the bottom border. `clip_chars` keeps
                            // it inside the width instead.
                            TextLayout {
                                justify: Justify::Center,
                                linebreak: LineBreak::NoWrap,
                            },
                            HotbarText::Name(slot),
                        ));
                    });
                }
            });
        });
}

/// Two cues, deliberately kept separate: the **border** marks the active hand,
/// the **fill** marks a hand with something in it. Painting both with one
/// colour would make "holding" and "about to act with" indistinguishable, and
/// those are exactly the two things a chemist needs to tell apart at a glance.
/// The icon is a third: what is *in* the hand, glassware drawn holding its own
/// liquid.
#[allow(clippy::too_many_arguments)]
fn update_hotbar(
    db: Res<ChemDb>,
    icons: Res<BookIconAssets>,
    local: Query<(Entity, &crate::containers::ActiveHand), With<LocalPlayer>>,
    items: HotbarItems,
    settings: Option<Res<crate::settings::Settings>>,
    instructions: Option<Res<crate::local_input::presentation::InstructionBindings>>,
    mut cells: Query<
        (
            &HotbarCell,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut BoxShadow,
        ),
        Without<HotbarFill>,
    >,
    mut glasses: Query<(&HotbarGlass, &mut Node), (Without<HotbarFill>, Without<HotbarGlyph>)>,
    mut fills: Query<
        (
            &HotbarFill,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        (
            Without<HotbarCell>,
            Without<HotbarGlass>,
            Without<HotbarGlyph>,
        ),
    >,
    mut glyphs: Query<
        (&HotbarGlyph, &mut Node, &mut ImageNode),
        (Without<HotbarGlass>, Without<HotbarFill>),
    >,
    mut hints: Query<(&HotbarHint, &mut Visibility)>,
    mut texts: Query<(&HotbarText, &mut Text, &mut TextColor)>,
) {
    let Ok((owner, active)) = local.single() else {
        return;
    };
    let item_in = |hand: Hand| {
        items
            .iter()
            .find(|(entry, _, _, _)| entry.owner == owner && entry.slot == CarrySlot::Hand(hand))
    };
    // What the icon row draws for a hand: nothing, or an icon and its liquid.
    let shown = |hand: Hand| {
        item_in(hand).map(|(_, container, _, _)| {
            (
                ItemIcon::of(container),
                container.and_then(|container| Liquid::of(container, &db)),
            )
        })
    };
    let display = |on: bool| if on { Display::Flex } else { Display::None };

    for (cell, mut background, mut border, mut shadow) in &mut cells {
        let wanted_background = if item_in(cell.0).is_some() {
            HOTBAR_HOLDING
        } else {
            HOTBAR_EMPTY
        };
        let (wanted_border, wanted_shadow) = if cell.0 == active.0 {
            (
                HAND_ACCENT,
                BoxShadow(vec![ShadowStyle {
                    color: HAND_ACCENT.with_alpha(0.28),
                    x_offset: px(0),
                    y_offset: px(0),
                    spread_radius: px(0),
                    blur_radius: px(12),
                }]),
            )
        } else {
            (HOTBAR_EDGE, BoxShadow::default())
        };
        if background.0 != wanted_background {
            background.0 = wanted_background;
        }
        let wanted_border = BorderColor::all(wanted_border);
        if *border != wanted_border {
            *border = wanted_border;
        }
        if *shadow != wanted_shadow {
            *shadow = wanted_shadow;
        }
    }

    for (glass, mut node) in &mut glasses {
        let wanted = display(matches!(shown(glass.0), Some((ItemIcon::Glass, _))));
        if node.display != wanted {
            node.display = wanted;
        }
    }

    for (fill, mut node, mut color, mut surface) in &mut fills {
        let (height, wanted_color, wanted_surface) =
            slot_fill_paint(shown(fill.0).and_then(|(_, liquid)| liquid));
        if node.height != height {
            node.height = height;
        }
        if color.0 != wanted_color {
            color.0 = wanted_color;
        }
        let wanted_surface = BorderColor::all(wanted_surface);
        if *surface != wanted_surface {
            *surface = wanted_surface;
        }
    }

    for (glyph, mut node, mut image) in &mut glyphs {
        let (wanted_display, wanted) = match shown(glyph.0) {
            Some((ItemIcon::Glyph(icon), liquid)) => {
                (Display::Flex, Some((icons.image(icon), glyph_tint(liquid))))
            }
            _ => (Display::None, None),
        };
        if node.display != wanted_display {
            node.display = wanted_display;
        }
        if let Some((handle, tint)) = wanted {
            if image.image != handle {
                image.image = handle;
            }
            if image.color != tint {
                image.color = tint;
            }
        }
    }

    // Only on the active hand, and only when there is something to look at.
    // No "click to use" or "scroll to swap": those are learned in the first
    // ten seconds and then read as clutter forever after.
    for (hint, mut visibility) in &mut hints {
        let wanted = if hint.0 == active.0 && item_in(hint.0).is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }

    for (part, mut text, mut color) in &mut texts {
        let slot = match part {
            HotbarText::Side(slot)
            | HotbarText::Key(slot)
            | HotbarText::Name(slot)
            | HotbarText::Amount(slot) => *slot,
        };
        let item = item_in(slot);
        let (wanted, wanted_color) = match part {
            HotbarText::Side(_) => (
                text.0.clone(),
                if slot == active.0 {
                    HAND_ACCENT
                } else {
                    TEXT_DIM
                },
            ),
            HotbarText::Key(_) => (
                crate::local_input::presentation::binding_label(
                    "{inspect}",
                    settings
                        .as_deref()
                        .map_or(KeyCode::KeyI, |s| s.bindings.inspect),
                    instructions.as_deref(),
                ),
                HAND_ACCENT,
            ),
            // The label if it has one, else what the thing is.
            HotbarText::Name(_) => match item {
                Some((_, container, interactable, marked)) => (
                    clip_chars(
                        carried_item_name(container, interactable, marked),
                        HOTBAR_NAME_CHARS,
                    ),
                    if marked.is_some_and(|m| !m.0.trim().is_empty()) {
                        LABEL_INK
                    } else {
                        TEXT
                    },
                ),
                None => ("Empty".to_string(), TEXT_DIM.with_alpha(0.6)),
            },
            // Only a volume: an empty glass, a tool and a wrench all say what
            // they are through the icon already.
            HotbarText::Amount(_) => match item {
                Some((_, Some(container), _, _)) if !container.solution.is_empty() => (
                    format!("{}", container.solution.total_volume()),
                    TEXT_SECONDARY,
                ),
                _ => (String::new(), TEXT_SECONDARY),
            },
        };
        if text.0 != wanted {
            text.0 = wanted;
        }
        if color.0 != wanted_color {
            color.0 = wanted_color;
        }
    }
}

// ---------------------------------------------------------------------------
// Vitals
// ---------------------------------------------------------------------------

/// Reagents listed in the bloodstream readout before it starts summarising.
const BLOOD_SLOTS: usize = 6;

/// Every piece of text in the vitals panel, tagged by what it says.
///
/// One marker with variants rather than five separate marker components: the
/// order queue needed a `Without<>` chain per marker to keep its queries
/// disjoint, and that grows quadratically. This panel writes all of its text
/// through a single query.
#[derive(Component, PartialEq)]
enum VitalsText {
    Damage(DamageKind),
    Blood(usize),
    Status,
    Collapse,
}

/// The coloured fill inside a damage bar.
#[derive(Component)]
struct DamageBar(DamageKind);

/// A damage type's colour is the colour of the medicine that treats it, taken
/// straight from `chem.reagents.ron`.
///
/// Brute is bicaridine red, burn is dermaline orange, toxin is dylovene green,
/// oxygen is dexalin blue. A player who has made those four learns the mapping
/// from the bars without a word of tutorial text.
fn damage_color(kind: DamageKind) -> Color {
    match kind {
        DamageKind::Brute => Color::srgb(0.85, 0.25, 0.25),
        DamageKind::Burn => Color::srgb(0.95, 0.62, 0.20),
        DamageKind::Toxin => Color::srgb(0.42, 0.70, 0.36),
        DamageKind::Oxygen => Color::srgb(0.40, 0.65, 0.95),
    }
}

/// Fixed slots, filled in each frame - the same pattern as the order queue and
/// for the same reason. Four bars that decay every tick would otherwise force a
/// full despawn-and-rebuild of the panel every frame.
#[derive(Component)]
pub(crate) struct VitalsPanel;

fn spawn_vitals_panel(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(16),
                right: px(16),
                width: px(280),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(12)),
                row_gap: px(5),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.07, 0.09, 0.82)),
            VitalsPanel,
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(13.0),
                TextColor(Color::srgb(0.95, 0.45, 0.45)),
                VitalsText::Collapse,
            ));
            panel.spawn(label("CONDITION", 12.0, TEXT_DIM));

            for kind in DamageKind::ALL {
                panel.spawn(row()).with_children(|line| {
                    line.spawn((
                        Text::new(kind.label()),
                        TextFont::from_font_size(12.0),
                        TextColor(damage_color(kind)),
                        Node {
                            min_width: px(46),
                            ..default()
                        },
                    ));
                    // Track, with the fill as a child. The fill's width is the
                    // only thing the update touches.
                    line.spawn((
                        Node {
                            width: px(150),
                            height: px(9),
                            border_radius: BorderRadius::all(px(4)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.16, 0.17, 0.20, 0.9)),
                        children![(
                            Node {
                                width: percent(0),
                                height: percent(100),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            BackgroundColor(damage_color(kind)),
                            DamageBar(kind),
                        )],
                    ));
                    line.spawn((
                        Text::new(""),
                        TextFont::from_font_size(12.0),
                        TextColor(TEXT_DIM),
                        VitalsText::Damage(kind),
                    ));
                });
            }

            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(12.0),
                TextColor(Color::srgb(0.80, 0.72, 0.95)),
                VitalsText::Status,
            ));
            panel.spawn(label("BLOODSTREAM", 12.0, TEXT_DIM));
            for index in 0..BLOOD_SLOTS {
                panel.spawn((
                    Text::new(""),
                    TextFont::from_font_size(13.0),
                    TextColor(TEXT),
                    VitalsText::Blood(index),
                ));
            }
        });
}

/// One bloodstream row: what it is, how much is left, and whether it is past
/// its overdose threshold.
///
/// Pure so the overdose wording can be tested without a running app.
fn blood_line(db: &ChemDb, reagent: ReagentId, quantity: Units) -> (String, Color) {
    let definition = db.reagents.get(reagent);
    let overdosing = matches!(definition.overdose, Some(threshold) if quantity > threshold);
    let line = if overdosing {
        format!("{:<15}{:>7}  OD", definition.name, quantity.to_string())
    } else {
        format!("{:<15}{:>7}", definition.name, quantity.to_string())
    };

    let [r, g, b] = definition.color;
    let color = if overdosing {
        // The book's own warning colour, so an overdose reads the same
        // everywhere it appears.
        Color::srgb(0.90, 0.62, 0.45)
    } else {
        Color::srgb(0.45 + r * 0.55, 0.45 + g * 0.55, 0.45 + b * 0.55)
    };
    (line, color)
}

fn update_vitals_panel(
    db: Res<ChemDb>,
    me: Query<(&Body, &Bloodstream), With<LocalPlayer>>,
    mut bars: Query<(&DamageBar, &mut Node)>,
    mut texts: Query<(&VitalsText, &mut Text, &mut TextColor)>,
) {
    let Ok((body, blood)) = me.single() else {
        return;
    };
    let contents = blood.0.contents();

    for (bar, mut node) in &mut bars {
        let wanted = percent(body.0.fraction(bar.0) * 100.0);
        if node.width != wanted {
            node.width = wanted;
        }
    }

    let statuses: Vec<&str> = blood
        .0
        .active_statuses()
        .map(|(kind, _)| kind.label())
        .collect();

    for (slot, mut text, mut color) in &mut texts {
        let (line, wanted) = match slot {
            VitalsText::Damage(kind) => {
                let amount = body.0.damage.get(*kind);
                let line = if amount.is_positive() {
                    format!("{amount}")
                } else {
                    String::new()
                };
                (line, TEXT_DIM)
            }
            VitalsText::Blood(index) => match contents.get(*index) {
                // The last slot summarises the overflow rather than silently
                // hiding it - a chemist needs to know there is more in them
                // than the panel has room for.
                Some(_) if *index == BLOOD_SLOTS - 1 && contents.len() > BLOOD_SLOTS => (
                    format!("+{} more", contents.len() - (BLOOD_SLOTS - 1)),
                    TEXT_DIM,
                ),
                Some((reagent, quantity)) => blood_line(&db, *reagent, *quantity),
                None => (String::new(), TEXT),
            },
            VitalsText::Status => {
                let line = if statuses.is_empty() {
                    String::new()
                } else {
                    statuses.join(" · ")
                };
                (line, Color::srgb(0.80, 0.72, 0.95))
            }
            VitalsText::Collapse => {
                let line = if body.0.collapsed {
                    "COLLAPSED".to_string()
                } else {
                    String::new()
                };
                (line, Color::srgb(0.95, 0.45, 0.45))
            }
        };

        if text.0 != line {
            text.0 = line;
        }
        if color.0 != wanted {
            color.0 = wanted;
        }
    }
}

// ---------------------------------------------------------------------------
// Radio feed
// ---------------------------------------------------------------------------

/// Which room the chemist is standing in.
///
/// Worth a line of screen for the same reason the rooms are tinted: the lab is
/// five rooms now, and a player who has walked through two doorways looking for
/// the grinder should not have to work out where they ended up from the wall
/// colour. Top-left is the one free corner - orders sit top-right, the radio
/// bottom-left and vitals bottom-right.
#[derive(Component)]
struct RoomLabel;

fn spawn_room_label(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(16),
                left: px(16),
                padding: UiRect::axes(px(10), px(6)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.08, 0.70)),
            crate::until_we_leave_the_lab(),
            projected::AvoidProjected,
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new(""),
                TextFont::from_font_size(13.0),
                TextColor(TEXT_DIM),
                RoomLabel,
            ));
        });
}

fn update_room_label(
    chemists: Query<&Transform, With<LocalPlayer>>,
    mut labels: Query<&mut Text, With<RoomLabel>>,
    areas: Res<crate::lab::WalkableAreas>,
) {
    let Ok(chemist) = chemists.single() else {
        return;
    };
    // Doorways fall outside every room rectangle, so mid-stride there is no
    // room to name. Holding the last one beats blinking the label off and on
    // every time the player crosses a threshold.
    let Some(room) = areas.room_at(chemist.translation) else {
        return;
    };
    for mut text in &mut labels {
        if text.0 != room {
            text.0 = room.to_string();
        }
    }
}

#[derive(Clone)]
struct DispatchItem {
    entry: RadioEntry,
    remaining: f32,
}

impl DispatchItem {
    fn new(entry: RadioEntry) -> Self {
        Self {
            remaining: dispatch_seconds(&entry),
            entry,
        }
    }

    /// Fades in over 0.2s and out over the last 0.5s.
    fn alpha(&self) -> f32 {
        let elapsed = dispatch_seconds(&self.entry) - self.remaining;
        (elapsed / 0.2).clamp(0.0, 1.0) * (self.remaining / 0.5).clamp(0.0, 1.0)
    }
}

/// What the radio HUD is showing, and what is waiting for room.
///
/// Urgent-and-above lines take the one top banner, a higher priority preempting
/// a lower one. Everything else shares a short stack bottom-left, so a burst
/// drains several at a time instead of single file. Silent lines are the
/// chemist's own action feedback rather than radio traffic: they skip both and
/// show at once under the crosshair. A line that would wait too long is counted
/// as missed instead of vanishing - it is still in the Standing Board's
/// history, and the feed's chip says so.
#[derive(Resource, Default)]
struct RadioDispatchQueue {
    baselined: bool,
    cursor: Option<u64>,
    pending: VecDeque<DispatchItem>,
    banner: Option<DispatchItem>,
    feed: Vec<DispatchItem>,
    note: Option<DispatchItem>,
    missed: u32,
}

impl RadioDispatchQueue {
    fn ingest(&mut self, log: &RadioLog) {
        if !self.baselined {
            self.baselined = true;
            self.cursor = log.entries.back().map(|entry| entry.sequence);
            return;
        }
        self.cursor = self.cursor.max(log.history_through());
        let cursor = self.cursor;
        let arrivals: Vec<RadioEntry> = log
            .entries
            .iter()
            .filter(|entry| cursor.is_none_or(|cursor| entry.sequence > cursor))
            .cloned()
            .collect();
        for entry in arrivals {
            self.cursor = Some(entry.sequence);
            self.enqueue(entry);
        }
    }

    fn enqueue(&mut self, entry: RadioEntry) {
        let incoming = DispatchItem::new(entry);
        if incoming.entry.silent {
            // Newest wins: it describes what the chemist just did.
            self.note = Some(incoming);
            return;
        }
        let preempts = incoming.entry.priority >= RadioPriority::Urgent
            && self
                .banner
                .as_ref()
                .is_some_and(|banner| incoming.entry.priority > banner.entry.priority);
        if preempts {
            if let Some(interrupted) = self.banner.take() {
                self.pending.push_front(interrupted);
            }
            self.banner = Some(incoming);
        } else {
            self.pending.push_back(incoming);
        }
        self.trim_pending();
    }

    /// Only feed traffic is ever trimmed; an urgent line always gets its banner.
    fn trim_pending(&mut self) {
        let feed_waiting = |pending: &VecDeque<DispatchItem>| {
            pending
                .iter()
                .filter(|item| item.entry.priority < RadioPriority::Urgent)
                .count()
        };
        while feed_waiting(&self.pending) > RADIO_PENDING_CAPACITY {
            let Some(discard) = self
                .pending
                .iter()
                .position(|item| item.entry.priority == RadioPriority::Ambient)
                .or_else(|| {
                    self.pending
                        .iter()
                        .position(|item| item.entry.priority == RadioPriority::Routine)
                })
            else {
                break;
            };
            self.pending.remove(discard);
            self.missed += 1;
        }
    }

    fn tick(&mut self, delta: f32) {
        for slot in [&mut self.banner, &mut self.note] {
            if slot.as_mut().is_some_and(|item| {
                item.remaining -= delta;
                item.remaining <= 0.0
            }) {
                *slot = None;
            }
        }
        self.feed.retain_mut(|item| {
            item.remaining -= delta;
            item.remaining > 0.0
        });
    }

    fn start_next(&mut self) {
        if self.banner.is_none() {
            let highest = self
                .pending
                .iter()
                .map(|item| item.entry.priority)
                .filter(|priority| *priority >= RadioPriority::Urgent)
                .max();
            if let Some(highest) = highest {
                let index = self
                    .pending
                    .iter()
                    .position(|item| item.entry.priority == highest)
                    .unwrap_or(0);
                self.banner = self.pending.remove(index);
            }
        }
        while self.feed.len() < RADIO_FEED_SLOTS {
            let Some(index) = self
                .pending
                .iter()
                .position(|item| item.entry.priority < RadioPriority::Urgent)
            else {
                break;
            };
            self.feed.extend(self.pending.remove(index));
        }
    }

    fn shown(&self) -> impl Iterator<Item = &DispatchItem> {
        self.banner.iter().chain(&self.feed).chain(&self.note)
    }
}

fn dispatch_seconds(entry: &RadioEntry) -> f32 {
    if entry.silent {
        return 3.5;
    }
    let base: f32 = match entry.priority {
        RadioPriority::Ambient => 5.0,
        RadioPriority::Routine => 7.0,
        RadioPriority::Urgent => 9.0,
        RadioPriority::StationWide => 10.0,
        // The klaxon behind it runs a little over eight seconds; the card
        // should still be up when it finishes.
        RadioPriority::RedAlert => 12.0,
    };
    // A PA bulletin is the *least* urgent thing on the radio and the longest
    // thing to listen to - the fanfare in front of it runs nearly nine
    // seconds. Taking the card away four seconds into the jingle would leave
    // the player listening to a punchline they can no longer read.
    if entry.announcement {
        base.max(11.0)
    } else {
        base
    }
}

/// The top banner's root, keyed by the line it shows.
#[derive(Component)]
struct RadioBanner(u64);

/// The bottom-left stack's root, keyed by everything that changes its layout.
#[derive(Component, Clone, Default, PartialEq)]
struct RadioFeed {
    lines: Vec<u64>,
    missed: u32,
}

#[derive(Component)]
struct RadioFeedCard(u64);

/// The silent-line note under the crosshair.
#[derive(Component)]
struct ActionNote(u64);

/// Base colours, keyed by sequence so each card fades on its own clock.
#[derive(Component)]
struct RadioCardBackground(u64, Color);

#[derive(Component)]
struct RadioCardText(u64, Color);

fn reset_radio_dispatch(mut queue: ResMut<RadioDispatchQueue>, mut log_open: ResMut<RadioLogOpen>) {
    *queue = RadioDispatchQueue::default();
    *log_open = RadioLogOpen::default();
}

#[allow(clippy::too_many_arguments)]
fn update_radio_dispatch(
    mut commands: Commands,
    time: Res<Time>,
    log: Res<RadioLog>,
    mut queue: ResMut<RadioDispatchQueue>,
    history_open: Query<(), With<RadioHistoryPane>>,
    log_open: Res<RadioLogOpen>,
    settings: Option<Res<crate::settings::Settings>>,
    banners: Query<(Entity, &RadioBanner)>,
    feeds: Query<(Entity, &RadioFeed)>,
    notes: Query<(Entity, &ActionNote)>,
) {
    queue.ingest(&log);
    queue.tick(time.delta_secs());
    queue.start_next();
    // Reading either history is catching up on what was missed.
    if !history_open.is_empty() || log_open.0 {
        queue.missed = 0;
    }

    let banner = queue.banner.as_ref().map(|item| item.entry.sequence);
    if banners.iter().next().map(|(_, shown)| shown.0) != banner {
        for (entity, _) in &banners {
            commands.entity(entity).despawn();
        }
        if let Some(item) = &queue.banner {
            spawn_radio_banner(&mut commands, &item.entry);
        }
    }

    // The overlay already shows these lines; the stack would sit under it.
    let feed = if log_open.0 {
        RadioFeed::default()
    } else {
        RadioFeed {
            lines: queue.feed.iter().map(|item| item.entry.sequence).collect(),
            missed: queue.missed,
        }
    };
    let shown = feeds
        .iter()
        .next()
        .map(|(_, shown)| shown.clone())
        .unwrap_or_default();
    if shown != feed {
        for (entity, _) in &feeds {
            commands.entity(entity).despawn();
        }
        if feed != RadioFeed::default() {
            let key = radio_log_key(settings.as_deref());
            spawn_radio_feed(&mut commands, &queue.feed, feed, key);
        }
    }

    let note = queue.note.as_ref().map(|item| item.entry.sequence);
    if notes.iter().next().map(|(_, shown)| shown.0) != note {
        for (entity, _) in &notes {
            commands.entity(entity).despawn();
        }
        if let Some(item) = &queue.note {
            spawn_action_note(&mut commands, &item.entry);
        }
    }
}

fn radio_body_color(entry: &RadioEntry) -> Color {
    match entry.tone {
        RadioTone::Positive => Color::srgb(0.70, 0.93, 0.72),
        RadioTone::Negative => Color::srgb(0.96, 0.78, 0.70),
        RadioTone::Neutral => TEXT,
    }
}

fn spawn_radio_banner(commands: &mut Commands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let channel = radio_channel_color(entry.channel);
    let body = radio_body_color(entry);
    let heading = match entry.priority {
        RadioPriority::RedAlert => "RED ALERT".to_string(),
        RadioPriority::StationWide => "BRIDGE PRIORITY".to_string(),
        _ if entry.announcement => "STATION ANNOUNCEMENT".to_string(),
        _ => format!("{}  ·  {}", entry.channel.tag(), entry.channel.label()),
    };
    let speaker = entry.speaker.as_deref().unwrap_or("Open carrier");
    // `>=`, not `==`: a red alert is station-wide traffic too, and reading it
    // as an ordinary department line would be the one card in the game that
    // most needs the treatment losing it.
    let background = if entry.priority >= RadioPriority::StationWide {
        Color::srgba(0.20, 0.07, 0.06, 0.96)
    } else {
        Color::srgba(0.18, 0.10, 0.07, 0.95)
    };

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(64),
                left: px(0),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(40),
            RadioBanner(seq),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|outer| {
            outer
                .spawn((
                    Node {
                        width: px(680),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(14)),
                        row_gap: px(4),
                        border: UiRect::left(px(6)),
                        border_radius: BorderRadius::all(px(7)),
                        ..default()
                    },
                    BackgroundColor(background),
                    BorderColor::all(channel),
                    RadioCardBackground(seq, background),
                ))
                .with_children(|card| {
                    card.spawn((
                        Text::new(heading),
                        TextFont::from_font_size(14.0),
                        TextColor(channel),
                        RadioCardText(seq, channel),
                    ));
                    card.spawn((
                        Text::new(speaker.to_string()),
                        TextFont::from_font_size(15.0),
                        TextColor(TEXT),
                        RadioCardText(seq, TEXT),
                    ));
                    card.spawn((
                        Text::new(entry.text.clone()),
                        TextFont::from_font_size(17.0),
                        TextColor(body),
                        RadioCardText(seq, body),
                    ));
                });
        });
}

/// Rebuilt whole whenever a line arrives, leaves or the missed count moves;
/// each card's fade is keyed to its own line, so a rebuild never re-animates
/// the cards that were already up.
fn spawn_radio_feed(
    commands: &mut Commands,
    items: &[DispatchItem],
    feed: RadioFeed,
    key: KeyCode,
) {
    let missed = feed.missed;
    commands
        .spawn((
            // Clear of the push-to-talk indicator, which owns the corner
            // itself (`voice::capture::spawn_transmitting_indicator`).
            Node {
                position_type: PositionType::Absolute,
                bottom: px(52),
                left: px(16),
                width: px(480),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                row_gap: px(6),
                ..default()
            },
            // Routine traffic stays readable around a workstation without
            // covering its controls or stock rows. Urgent banners remain above.
            GlobalZIndex(25),
            feed,
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|column| {
            if missed > 0 {
                column
                    .spawn((
                        Node {
                            padding: UiRect::axes(px(8), px(3)),
                            border_radius: BorderRadius::all(px(5)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.18, 0.15, 0.09, 0.92)),
                    ))
                    .with_children(|chip| {
                        chip.spawn((
                            Text::new(format!(
                                "+{missed} missed  ·  {} for recent radio",
                                crate::settings::key_label(key)
                            )),
                            TextFont::from_font_size(12.0),
                            TextColor(Color::srgb(0.95, 0.85, 0.55)),
                        ));
                    });
            }
            // Oldest on top, newest nearest the screen edge.
            for item in items {
                spawn_feed_card(column, &item.entry);
            }
        });
}

fn spawn_feed_card(column: &mut ChildSpawnerCommands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let channel = radio_channel_color(entry.channel);
    let body = radio_body_color(entry);
    let background = Color::srgba(0.05, 0.06, 0.08, 0.90);
    let source = if entry.announcement {
        "PA".to_string()
    } else {
        entry.channel.tag().to_string()
    };
    let heading = match entry.speaker.as_deref() {
        Some(speaker) => format!("{source}  ·  {speaker}"),
        None => source,
    };
    column
        .spawn((
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(12), px(8)),
                row_gap: px(2),
                border: UiRect::left(px(4)),
                border_radius: BorderRadius::all(px(6)),
                ..default()
            },
            BackgroundColor(background),
            BorderColor::all(channel),
            RadioCardBackground(seq, background),
            RadioFeedCard(seq),
        ))
        .with_children(|card| {
            card.spawn((
                Text::new(heading),
                TextFont::from_font_size(12.0),
                TextColor(channel),
                RadioCardText(seq, channel),
            ));
            card.spawn((
                Text::new(entry.text.clone()),
                TextFont::from_font_size(14.0),
                TextColor(body),
                RadioCardText(seq, body),
            ));
        });
}

/// Just under the crosshair, where the chemist is already looking when they
/// do the thing it describes.
fn spawn_action_note(commands: &mut Commands, entry: &RadioEntry) {
    let seq = entry.sequence;
    let background = Color::srgba(0.05, 0.06, 0.08, 0.75);
    let body = radio_body_color(entry);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: percent(56),
                width: percent(100),
                justify_content: JustifyContent::Center,
                ..default()
            },
            GlobalZIndex(40),
            ActionNote(seq),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|outer| {
            outer
                .spawn((
                    Node {
                        max_width: px(560),
                        padding: UiRect::axes(px(12), px(5)),
                        border_radius: BorderRadius::all(px(5)),
                        ..default()
                    },
                    BackgroundColor(background),
                    RadioCardBackground(seq, background),
                ))
                .with_children(|note| {
                    note.spawn((
                        Text::new(entry.text.clone()),
                        TextFont::from_font_size(15.0),
                        TextColor(body),
                        RadioCardText(seq, body),
                    ));
                });
        });
}

/// Lines the recent-radio overlay shows; the board keeps the full history.
const RADIO_LOG_LINES: usize = 8;

/// The recent-radio overlay is up. Local and never saved. It takes neither the
/// cursor nor the chemist's feet, so it can be read on the move - the moment it
/// exists for is a line that scrolled past while you were across the station.
#[derive(Resource, Default)]
pub(crate) struct RadioLogOpen(pub(crate) bool);

/// Keyed by the newest line drawn, so it redraws only when traffic lands.
#[derive(Component)]
struct RadioLogOverlay(Option<u64>);

/// Falls back to the [`crate::settings::Bindings`] default before the settings
/// file has loaded.
fn radio_log_key(settings: Option<&crate::settings::Settings>) -> KeyCode {
    settings.map_or(KeyCode::KeyM, |settings| settings.bindings.radio_log)
}

fn toggle_radio_log(
    mut input: Option<ResMut<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Option<Res<crate::settings::Settings>>,
    mut open: ResMut<RadioLogOpen>,
) {
    let key = radio_log_key(settings.as_deref());
    if crate::local_input::take_action(
        &mut input,
        crate::local_input::Action::RadioLog,
        keys.just_pressed(key),
    ) {
        open.0 = !open.0;
    }
}

fn draw_radio_log(
    mut commands: Commands,
    open: Res<RadioLogOpen>,
    log: Res<RadioLog>,
    settings: Option<Res<crate::settings::Settings>>,
    overlays: Query<(Entity, &RadioLogOverlay)>,
) {
    let newest = log.entries.back().map(|entry| entry.sequence);
    let shown = overlays.iter().next().map(|(_, overlay)| overlay.0);
    if open.0 && shown == Some(newest) {
        return;
    }
    for (entity, _) in &overlays {
        commands.entity(entity).despawn();
    }
    if !open.0 {
        return;
    }
    let key = crate::settings::key_label(radio_log_key(settings.as_deref()));
    let recent = log.entries.len().saturating_sub(RADIO_LOG_LINES);
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(56),
                left: px(16),
                width: px(520),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(10)),
                row_gap: px(5),
                border_radius: BorderRadius::all(px(7)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.08, 0.90)),
            GlobalZIndex(45),
            RadioLogOverlay(newest),
            crate::until_we_leave_the_lab(),
        ))
        .with_children(|panel| {
            panel.spawn(label(
                format!("RECENT RADIO  ·  {key} to close  ·  full log at the Standing Board"),
                12.0,
                TEXT_DIM,
            ));
            if log.entries.is_empty() {
                panel.spawn(label("Nothing on the wire yet.", 12.0, TEXT_DIM));
            }
            for entry in log.entries.iter().skip(recent) {
                draw_radio_row(panel, entry);
            }
        });
}

fn animate_radio_dispatch(
    queue: Res<RadioDispatchQueue>,
    mut banners: Query<(&RadioBanner, &mut Node), Without<RadioFeedCard>>,
    mut feed_cards: Query<(&RadioFeedCard, &mut Node), Without<RadioBanner>>,
    mut backgrounds: Query<(&RadioCardBackground, &mut BackgroundColor)>,
    mut texts: Query<(&RadioCardText, &mut TextColor)>,
) {
    let alpha = |seq: u64| {
        queue
            .shown()
            .find(|item| item.entry.sequence == seq)
            .map_or(0.0, DispatchItem::alpha)
    };
    for (banner, mut node) in &mut banners {
        node.top = px(64.0 - (1.0 - alpha(banner.0)) * 18.0);
    }
    for (card, mut node) in &mut feed_cards {
        node.left = px(-(1.0 - alpha(card.0)) * 24.0);
    }
    for (base, mut color) in &mut backgrounds {
        color.0 = base.1.with_alpha(base.1.alpha() * alpha(base.0));
    }
    for (base, mut color) in &mut texts {
        color.0 = base.1.with_alpha(base.1.alpha() * alpha(base.0));
    }
}

fn radio_channel_color(channel: RadioChannel) -> Color {
    match channel {
        RadioChannel::Bridge => Color::srgb(0.96, 0.74, 0.25),
        RadioChannel::Medical => Color::srgb(0.45, 0.76, 0.96),
        RadioChannel::Security => Color::srgb(0.92, 0.34, 0.30),
        RadioChannel::Engineering => Color::srgb(0.94, 0.72, 0.24),
        RadioChannel::Cargo => Color::srgb(0.72, 0.52, 0.29),
        RadioChannel::Service => Color::srgb(0.48, 0.82, 0.43),
        RadioChannel::Lab => Color::srgb(0.65, 0.50, 0.90),
        RadioChannel::Common => Color::srgb(0.70, 0.73, 0.80),
        RadioChannel::Botany => Color::srgb(0.62, 0.86, 0.36),
    }
}

// ---------------------------------------------------------------------------
// Beaker preview
// ---------------------------------------------------------------------------
//
// A live visual of whatever is loaded into a machine's beaker, shared by the
// ChemMaster 5000, Mixing Chamber and Reaction Chamber panels. Every dynamic
// piece (fill height, blended colour, heat glow, hazard flash, bubble
// motion) is repainted every frame by `animate_beaker_previews`, entirely
// independent of `sync_panel`'s despawn/rebuild-on-signature-diff cycle:
// `PanelSignature` carries no temperature signal at all outside the
// Reaction Chamber (`panel_temperature`, tracked only while that panel is
// open), so nothing here can afford to rely on a rebuild to stay current.

const BEAKER_PREVIEW_WIDTH: f32 = 64.0;
const BEAKER_PREVIEW_HEIGHT: f32 = 96.0;
const BEAKER_BORDER_WIDTH: f32 = 2.0;
// The glass's own corners, echoed on `BeakerFill` (bottom only - a liquid's
// top edge is its flat surface, not a rounded lip) so the fill reads as
// poured into this exact vessel rather than an unrelated rectangle clipped
// inside it.
const BEAKER_TOP_RADIUS: f32 = 4.0;
const BEAKER_BOTTOM_RADIUS: f32 = 16.0;
const BEAKER_BUBBLE_COUNT: usize = 5;
const BEAKER_BUBBLE_RISE_SECS: f32 = 2.4;
const BEAKER_HAZARD_ALPHA_MIN: f32 = 0.12;
const BEAKER_HAZARD_ALPHA_MAX: f32 = 0.42;
const BEAKER_HAZARD_HZ: f32 = 2.2;

/// Which loaded container a beaker-preview piece belongs to, carried
/// directly on every per-frame-mutated part rather than looked up through
/// the hierarchy - keeps `animate_beaker_previews` a flat query per part,
/// like `DamageBar`/`TempSliderFill`. Mirrors `LiquidVisual { container }`
/// (`src/containers/mod.rs`), the 3D-mesh version of this same fill. Unlike
/// the always-alone `TempSlider`, more than one beaker preview can be alive
/// at once - the Mixing Chamber's beakers A and B.
#[derive(Component, Clone, Copy)]
struct BeakerOf(Entity);

/// Rectangular clipping window whose height is volume/capacity. Its child is a
/// full-height [`BeakerFill`] so the rounded lower silhouette never gets
/// rescaled at low volumes.
#[derive(Component, Clone, Copy)]
struct BeakerFillMask {
    inner_height: f32,
}

/// One continuous, vessel-shaped liquid layer revealed through
/// [`BeakerFillMask`]. The `bevy_ui` counterpart to `update_liquid_visuals`'s
/// mesh scale/tint (`src/containers/mod.rs`).
#[derive(Component)]
struct BeakerFill;

/// The outer glass, retinted from live temperature via `BoxShadow`.
#[derive(Component)]
struct BeakerGlow;

/// Full-cover translucent overlay, alpha-pulsed while the loaded solution is
/// primed for a hazardous reaction.
#[derive(Component)]
struct BeakerHazardFlash;

/// One rising bubble. `seed` (0..1, evenly spaced across
/// `BEAKER_BUBBLE_COUNT`) offsets its phase and horizontal column so a
/// beaker's bubbles never move in lockstep. Deterministic rather than
/// `rand`-seeded - nothing here needs to differ run to run, and `rand` is
/// not otherwise a dependency of this module.
#[derive(Component)]
struct BeakerBubble {
    seed: f32,
    inner_width: f32,
    inner_height: f32,
    bottom_radius: f32,
    size: f32,
}

fn beaker_fill_height(fill: f32, inner_height: f32) -> f32 {
    fill.clamp(0.0, 1.0) * inner_height.max(0.0)
}

fn beaker_wall_inset(height_above_bottom: f32, bottom_radius: f32) -> f32 {
    let radius = bottom_radius.max(0.0);
    let height = height_above_bottom.max(0.0);
    if radius == 0.0 || height >= radius {
        return 0.0;
    }
    let from_center = height - radius;
    radius
        - (radius * radius - from_center * from_center)
            .max(0.0)
            .sqrt()
}

/// Centrepiece live preview of a loaded container, spawned beside - never
/// instead of - a panel's own compact text readout. `container` is the
/// loaded container's entity, already computed by `sync_panel` as
/// `loaded_entity`/`loaded_entity_b`, or `None` to draw a dim static
/// placeholder with no marker components at all, so an idle machine costs
/// `animate_beaker_previews` nothing to skip.
///
/// Deliberately takes no solution/reacting/hazard data of its own: every
/// dynamic pixel is repainted every frame by `animate_beaker_previews`
/// straight from a fresh container lookup, so nothing here can go stale
/// between `sync_panel` rebuilds.
fn beaker_preview(panel: &mut ChildSpawnerCommands, container: Option<Entity>) {
    beaker_preview_sized(
        panel,
        container,
        BEAKER_PREVIEW_WIDTH,
        BEAKER_PREVIEW_HEIGHT,
    );
}

/// Scaled form used when a machine treats the vessel as its main instrument
/// instead of a supporting thumbnail. Dynamic fill and hazard behavior remain
/// shared with every compact preview through the same marker components.
fn beaker_preview_sized(
    panel: &mut ChildSpawnerCommands,
    container: Option<Entity>,
    width: f32,
    height: f32,
) {
    let scale = (width / BEAKER_PREVIEW_WIDTH).clamp(1.0, 2.5);
    let top_radius = (BEAKER_TOP_RADIUS * scale).min(8.0);
    let bottom_radius = (BEAKER_BOTTOM_RADIUS * scale).min(30.0);
    let bubble_size = (6.0 * scale.sqrt()).min(9.0);
    let inner_width = (width - BEAKER_BORDER_WIDTH * 2.0).max(0.0);
    let inner_height = (height - BEAKER_BORDER_WIDTH * 2.0).max(0.0);
    let inner_top_radius = (top_radius - BEAKER_BORDER_WIDTH).max(0.0);
    let inner_bottom_radius = (bottom_radius - BEAKER_BORDER_WIDTH).max(0.0);
    // The glass over its reward bar, as one column in the caller's layout.
    let mut stack = panel.spawn(Node {
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::Center,
        row_gap: px(4),
        flex_shrink: 0.0,
        ..default()
    });
    stack.with_children(|panel| {
        let mut glass = panel.spawn((
            Node {
                position_type: PositionType::Relative,
                width: px(width),
                height: px(height),
                flex_shrink: 0.0,
                border: UiRect::all(px(BEAKER_BORDER_WIDTH)),
                border_radius: BorderRadius {
                    top_left: px(top_radius),
                    top_right: px(top_radius),
                    bottom_left: px(bottom_radius),
                    bottom_right: px(bottom_radius),
                },
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(Color::srgba(0.09, 0.10, 0.13, 0.65)),
            BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.16)),
        ));
        let Some(entity) = container else {
            return; // Dim static glass outline; nothing to animate.
        };
        glass.insert((
            BeakerOf(entity),
            BeakerGlow,
            BoxShadow::default(),
            Interaction::default(),
            TooltipSource::new("Contents", ""),
        ));
        glass.with_children(|glass| {
            glass
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        bottom: px(0),
                        height: px(0),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    BeakerOf(entity),
                    BeakerFillMask { inner_height },
                ))
                .with_children(|mask| {
                    mask.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            right: px(0),
                            bottom: px(0),
                            height: px(inner_height),
                            border_radius: BorderRadius {
                                top_left: px(inner_top_radius),
                                top_right: px(inner_top_radius),
                                bottom_left: px(inner_bottom_radius),
                                bottom_right: px(inner_bottom_radius),
                            },
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                        BeakerOf(entity),
                        BeakerFill,
                    ));
                });
            for i in 0..BEAKER_BUBBLE_COUNT {
                glass.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(bubble_size),
                        height: px(bubble_size),
                        left: percent(50.0),
                        bottom: px(0),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    BackgroundColor(Color::NONE),
                    BeakerOf(entity),
                    BeakerBubble {
                        seed: i as f32 / BEAKER_BUBBLE_COUNT as f32,
                        inner_width,
                        inner_height,
                        bottom_radius: inner_bottom_radius,
                        size: bubble_size,
                    },
                ));
            }
            // Spawned last so it paints on top of the fill and bubbles, matching
            // the z-order convention `ph_gauge` already relies on for its needle.
            glass.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                    border_radius: BorderRadius {
                        top_left: px(inner_top_radius),
                        top_right: px(inner_top_radius),
                        bottom_left: px(inner_bottom_radius),
                        bottom_right: px(inner_bottom_radius),
                    },
                    ..default()
                },
                BackgroundColor(ERROR_TEXT.with_alpha(0.0)),
                BeakerOf(entity),
                BeakerHazardFlash,
            ));
        });
        // Hidden, not removed, until there is an order to read it against, so
        // the panel does not jump when one arrives.
        panel.spawn((
            // The book's chip, outlined and lettered in the tier's colour.
            Node {
                min_width: px(width),
                min_height: px(20),
                padding: UiRect::axes(px(6), px(3)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Medal::Refused.fill()),
            BorderColor::all(Medal::Refused.color()),
            Visibility::Hidden,
            Interaction::default(),
            TooltipSource::new("", ""),
            RewardBar(entity),
            children![(
                Text::new(""),
                TextFont::from_font_size(11.0),
                TextLayout::justify(Justify::Center),
                TextColor(Medal::Refused.color()),
                RewardBarText,
            )],
        ));
    });
}

/// Hover bubble on a machine's beaker: what is in it, if the local chemist
/// loaded it themselves (or it is a machine's own vessel, which the panel
/// already itemises).
fn update_beaker_tips(
    db: Res<ChemDb>,
    local: Query<Entity, With<LocalPlayer>>,
    containers: Query<(&Container, Option<&crate::containers::LoadedBy>)>,
    buffers: Query<&Buffer>,
    mut glasses: Query<(&BeakerOf, &mut TooltipSource), With<BeakerGlow>>,
) {
    let viewer = local.iter().next();
    for (of, mut tip) in &mut glasses {
        let body = if let Ok((container, loaded)) = containers.get(of.0) {
            if container.solution.is_empty() {
                "Empty".to_string()
            } else {
                crate::inspection::container_description(
                    container,
                    crate::inspection::loaded_by(loaded, viewer).then_some(&*db),
                )
            }
        } else if let Ok(buffer) = buffers.get(of.0) {
            if buffer.0.is_empty() {
                "Empty".to_string()
            } else {
                crate::inspection::known_contents(&buffer.0, &db)
            }
        } else {
            continue;
        };
        if tip.body != body {
            tip.body = body;
        }
    }
}

/// Repaints every live [`beaker_preview`] from its container's current
/// state. Runs every frame, unconditionally, right after `sync_panel` in the
/// same `Update` chain - the same ordering `sync_thermostat_slider` already
/// documents: a widget spawned this frame is corrected before it is ever
/// drawn. Like `update_vitals_panel`/`sync_thermostat_slider`, this does not
/// gate on `Changed<Container>` - see the section banner above for why that
/// would be too coarse for this widget.
#[allow(clippy::too_many_arguments)]
fn animate_beaker_previews(
    time: Res<Time>,
    db: Res<ChemDb>,
    containers: Query<&Container>,
    buffers: Query<&Buffer>,
    agitations: Query<&AgitationRun>,
    mut fill_masks: Query<
        (&BeakerOf, &BeakerFillMask, &mut Node),
        (
            With<BeakerFillMask>,
            Without<BeakerFill>,
            Without<BeakerBubble>,
            Without<BeakerHazardFlash>,
        ),
    >,
    mut fills: Query<
        (&BeakerOf, &mut BackgroundColor),
        (
            With<BeakerFill>,
            Without<BeakerFillMask>,
            Without<BeakerBubble>,
            Without<BeakerHazardFlash>,
        ),
    >,
    mut glows: Query<(&BeakerOf, &mut BoxShadow)>,
    mut hazards: Query<
        (&BeakerOf, &mut BackgroundColor),
        (With<BeakerHazardFlash>, Without<BeakerFill>),
    >,
    mut bubbles: Query<
        (&BeakerOf, &BeakerBubble, &mut Node, &mut BackgroundColor),
        (
            Without<BeakerFill>,
            Without<BeakerFillMask>,
            Without<BeakerHazardFlash>,
        ),
    >,
) {
    let t = time.elapsed_secs();
    let read = |entity| {
        containers
            .get(entity)
            .ok()
            .map(|c| Container {
                kind: c.kind,
                solution: c.solution.clone(),
            })
            .or_else(|| {
                buffers.get(entity).ok().map(|b| Container {
                    kind: ContainerKind::LargeBeaker,
                    solution: b.0.clone(),
                })
            })
    };

    for (of, mask, mut node) in &mut fill_masks {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let wanted_height = px(beaker_fill_height(fill, mask.inner_height));
        if node.height != wanted_height {
            node.height = wanted_height;
        }
    }

    for (of, mut background) in &mut fills {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let wanted_color = if fill > 0.0 {
            let [r, g, b] = container.solution.color(&db.reagents);
            Color::srgb(r, g, b)
        } else {
            Color::NONE
        };
        if background.0 != wanted_color {
            background.0 = wanted_color;
        }
    }

    for (of, mut shadow) in &mut glows {
        let Some(container) = read(of.0) else {
            continue;
        };
        let wanted = BoxShadow(vec![heat_glow(container.solution.temperature)]);
        if *shadow != wanted {
            *shadow = wanted;
        }
    }

    for (of, mut background) in &mut hazards {
        let Some(container) = read(of.0) else {
            continue;
        };
        let hazardous = solution_is_hazardous(&container.solution, &db.reactions);
        let alpha = if hazardous {
            let phase = (t * BEAKER_HAZARD_HZ * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            BEAKER_HAZARD_ALPHA_MIN + (BEAKER_HAZARD_ALPHA_MAX - BEAKER_HAZARD_ALPHA_MIN) * phase
        } else {
            0.0
        };
        let wanted = ERROR_TEXT.with_alpha(alpha);
        if background.0 != wanted {
            background.0 = wanted;
        }
    }

    for (of, bubble, mut node, mut background) in &mut bubbles {
        let Some(container) = read(of.0) else {
            continue;
        };
        let fill = fill_fraction(&container);
        let reacting = chem_sim::is_reacting(&container.solution, &db.reactions);
        let agitating = agitations.iter().any(|run| run.destination == of.0);
        let active = (reacting || agitating) && fill > 0.04;

        let phase = (t / BEAKER_BUBBLE_RISE_SECS + bubble.seed).fract();
        let fill_height = fill * bubble.inner_height;
        let bottom = phase * (fill_height - bubble.size).max(0.0);
        let wall_inset = beaker_wall_inset(bottom, bubble.bottom_radius);
        let wobble = (t * 3.0 + bubble.seed * std::f32::consts::TAU).sin() * 3.0;
        let column = 16.0 + bubble.seed * 68.0;
        let across = ((column + wobble) / 100.0).clamp(0.0, 1.0);
        let available_width = (bubble.inner_width - wall_inset * 2.0 - bubble.size).max(0.0);
        let left = wall_inset + across * available_width;

        node.bottom = px(bottom);
        node.left = px(left);

        let alpha = if active { 0.5 } else { 0.0 };
        let [r, g, b] = container.solution.color(&db.reagents);
        let lighten = |c: f32| c + (1.0 - c) * 0.6;
        let wanted = Color::srgba(lighten(r), lighten(g), lighten(b), alpha);
        if background.0 != wanted {
            background.0 = wanted;
        }
    }
}

fn fill_fraction(container: &Container) -> f32 {
    let volume = container.solution.total_volume();
    if !volume.is_positive() {
        return 0.0;
    }
    (volume.as_f32() / container.solution.max_volume().as_f32()).clamp(0.0, 1.0)
}

/// Colour/blur/spread for the beaker's ambient-temperature glow: fully
/// transparent at `Kelvin::AMBIENT`, warming toward red/orange at
/// `TEMPERATURE_MAX` or cooling toward blue at `TEMPERATURE_MIN` - the same
/// domain the Reaction Chamber's thermostat slider already sweeps.
fn heat_glow(temperature: Kelvin) -> ShadowStyle {
    let k = temperature.0;
    let ambient = Kelvin::AMBIENT.0;
    let (base, deviation) = if k >= ambient {
        (
            Color::srgb(0.95, 0.35, 0.15),
            ((k - ambient) / (TEMPERATURE_MAX - ambient)).clamp(0.0, 1.0),
        )
    } else {
        (
            Color::srgb(0.30, 0.55, 0.95),
            ((ambient - k) / (ambient - TEMPERATURE_MIN)).clamp(0.0, 1.0),
        )
    };
    ShadowStyle {
        color: base.with_alpha(deviation * 0.65),
        x_offset: px(0),
        y_offset: px(0),
        spread_radius: px(2.0 + deviation * 6.0),
        blur_radius: px(6.0 + deviation * 16.0),
    }
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

/// Converts the handful of typographic Unicode characters used by authored
/// copy into equivalents supported by the bundled UI font.
///
/// Keeping this at the presentation boundary preserves readable source prose
/// and accessibility labels while guaranteeing that dynamic strings from data
/// files receive the same treatment as hard-coded HUD readouts.
pub(crate) fn font_safe_text(text: impl AsRef<str>) -> String {
    let mut safe = String::with_capacity(text.as_ref().len());
    for character in text.as_ref().chars() {
        safe.push_str(match character {
            '\u{2014}' | '\u{2013}' | '\u{2212}' => "-",
            '\u{00b7}' => "|",
            '\u{2192}' => "->",
            '\u{2190}' => "<-",
            '\u{2026}' => "...",
            '\u{2022}' | '\u{25a0}' | '\u{25cf}' => "*",
            '\u{2265}' => ">=",
            '\u{2264}' => "<=",
            '\u{2039}' | '\u{25c2}' => "<",
            '\u{203a}' | '\u{25b8}' => ">",
            '\u{00b0}' => " deg",
            '\u{26a0}' => "!",
            '\u{207b}' => "^-",
            '\u{00b9}' => "1",
            '\u{201c}' | '\u{201d}' => "\"",
            '\u{2018}' | '\u{2019}' => "'",
            '\u{25c7}' => "OPT ",
            '\u{25af}' => "-",
            '\u{00b1}' => "+/-",
            '\u{25cb}' | '\u{25cc}' => "o",
            '\u{2248}' => "~",
            '\u{00d7}' => "x",
            '\u{00a2}' => "cr ",
            _ => {
                safe.push(character);
                continue;
            }
        });
    }
    safe
}

/// Flattens the Markdown authored files use into something the menu can show:
/// bold and code markers drop away, and `[label](url)` becomes `label (url)`
/// so a link's destination survives in a UI that cannot be clicked.
///
/// Lives here beside [`font_safe_text`] because both are presentation-boundary
/// text transforms, and two screens now render repository Markdown: Credits
/// from `CREDITS.md`, and the legal gate from `EULA.md`/`PRIVACY.md`.
pub(crate) fn plain_markdown(input: &str) -> String {
    let mut text = input.replace("**", "").replace('`', "");
    while let Some(open) = text.find('[') {
        let Some(label_end) = text[open + 1..].find("](").map(|at| open + 1 + at) else {
            break;
        };
        let url_start = label_end + 2;
        let Some(url_end) = text[url_start..].find(')').map(|at| url_start + at) else {
            break;
        };
        let label = text[open + 1..label_end].to_string();
        let url = text[url_start..url_end].to_string();
        text.replace_range(open..=url_end, &format!("{label} ({url})"));
    }
    text
}

fn normalize_changed_ui_text(mut text: Query<&mut Text, Changed<Text>>) {
    for mut text in &mut text {
        let safe = font_safe_text(&text.0);
        if safe != text.0 {
            text.0 = safe;
        }
    }
}

pub(crate) fn heading(text: impl Into<String>) -> impl Bundle {
    (
        Text::new(font_safe_text(text.into())),
        TextFont::from_font_size(FONT_SIZE_HEADING),
        TextColor(TEXT),
    )
}

pub(crate) fn label(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (
        Text::new(font_safe_text(text.into())),
        TextFont::from_font_size(size),
        TextColor(color),
    )
}

pub(crate) fn row() -> impl Bundle {
    Node {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::Center,
        column_gap: px(4),
        ..default()
    }
}

pub(crate) fn wrap_row() -> impl Bundle {
    Node {
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::Wrap,
        align_items: AlignItems::Center,
        ..default()
    }
}

fn section() -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        padding: UiRect::all(px(10)),
        row_gap: px(3),
        border_radius: BorderRadius::all(px(5)),
        ..default()
    }
}

/// Generic over the action so the menu's buttons look like the lab's without
/// the two sharing an action enum - a panel button dispenses a reagent, a menu
/// button opens a save, and neither wants the other's variants.
pub(crate) fn button<A: Component>(text: impl Into<String>, action: A) -> impl Bundle {
    styled_button(text, action, ButtonTone::Choice)
}

/// How long an Empty button has to be held before it fires.
const HOLD_TO_EMPTY_SECS: f32 = 1.5;

/// Marks a button that only acts once held for [`HOLD_TO_EMPTY_SECS`], with a
/// fill that grows across it meanwhile. Releasing early drains the fill and
/// does nothing.
#[derive(Component)]
pub(crate) struct HoldToConfirm;

#[derive(Component)]
struct HoldFill;

/// What is keeping a hold going.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HoldInput {
    Mouse,
    /// Controller South, Enter or Space: only a one-frame Pressed edge reaches
    /// the button, so the held Confirm action plus focus stands in for it.
    Confirm,
}

/// The one Empty button being held, if any.
///
/// Lives here rather than on the button for the same reason
/// [`ThermostatDrag`] does: `sync_panel` despawns and respawns the whole
/// panel whenever any readout changes (a reacting beaker, a cooling buffer),
/// so anything stored on the button entity is thrown away mid-hold. Keyed by
/// machine and slot, a rebuilt button is recognised as the same control.
#[derive(Resource, Default)]
struct EmptyHold {
    target: Option<(Entity, MachineSlot)>,
    input: Option<HoldInput>,
    held: f32,
    /// Set on completion so one long press fires once, not repeatedly.
    fired: bool,
}

fn hold_to_empty(parent: &mut ChildSpawnerCommands, text: &str, slot: MachineSlot) {
    parent
        .spawn((
            styled_button(text, PanelAction::Empty(slot), ButtonTone::Caution),
            HoldToConfirm,
        ))
        .with_children(|button| {
            button.spawn((
                HoldFill,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    height: percent(100),
                    width: px(0),
                    ..default()
                },
                BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.28)),
            ));
        });
}

fn empty_slot(action: &PanelAction) -> Option<MachineSlot> {
    match action {
        PanelAction::Empty(slot) => Some(*slot),
        _ => None,
    }
}

/// Runs after `sync_panel` so a button rebuilt this frame gets its fill
/// patched now instead of flashing empty for a frame.
#[allow(clippy::too_many_arguments)]
fn tick_hold_buttons(
    time: Res<Time>,
    mouse: Res<ButtonInput<MouseButton>>,
    actions: Option<Res<crate::local_input::LocalInputFrame>>,
    focus: Res<bevy::input_focus::InputFocus>,
    modes: Query<&InteractionMode, With<LocalPlayer>>,
    buttons: Query<(Entity, Ref<Interaction>, &PanelAction, &Children), With<HoldToConfirm>>,
    any_button: Query<(), With<Button>>,
    mut fills: Query<&mut Node, With<HoldFill>>,
    mut hold: ResMut<EmptyHold>,
    mut empty: MessageWriter<EmptyRequested>,
    mut play: MessageWriter<PlaySfx>,
) {
    let machine = modes.iter().find_map(|mode| mode.claimed_machine());

    // A fresh press starts a hold: mouse-down for a mouse, the one-frame
    // synthetic press for a controller.
    if hold.input.is_none() {
        let pressed = buttons
            .iter()
            .filter(|(_, interaction, ..)| **interaction == Interaction::Pressed)
            .find_map(|(_, _, action, _)| empty_slot(action));
        if let (Some(machine), Some(slot)) = (machine, pressed) {
            *hold = EmptyHold {
                target: Some((machine, slot)),
                input: Some(if mouse.pressed(MouseButton::Left) {
                    HoldInput::Mouse
                } else {
                    HoldInput::Confirm
                }),
                held: 0.0,
                fired: false,
            };
        }
    }

    let target = hold.target.filter(|(m, _)| Some(*m) == machine);
    let matching: Vec<_> = buttons
        .iter()
        .filter(|(_, _, action, _)| {
            target.is_some_and(|(_, slot)| empty_slot(action) == Some(slot))
        })
        .map(|(entity, interaction, ..)| (entity, interaction))
        .collect();
    let input_held = match hold.input {
        Some(HoldInput::Mouse) => mouse.pressed(MouseButton::Left),
        Some(HoldInput::Confirm) => actions
            .as_ref()
            .is_some_and(|frame| frame.held(crate::local_input::Action::Confirm)),
        None => false,
    };
    // Is the pointer (or focus) still on the control? `None` is "can't tell
    // this frame", which pauses rather than cancels: a button rebuilt this
    // frame has no Interaction computed yet, and focus moves to the rebuilt
    // button a frame after the old one is despawned.
    let on_target = match hold.input {
        Some(HoldInput::Mouse) => {
            if matching
                .iter()
                .any(|(_, i)| matches!(**i, Interaction::Pressed | Interaction::Hovered))
            {
                Some(true)
            } else if matching.iter().any(|(_, i)| !i.is_added()) {
                Some(false)
            } else {
                None
            }
        }
        Some(HoldInput::Confirm) => match focus.get() {
            Some(f) if matching.iter().any(|(e, _)| *e == f) => Some(true),
            Some(f) if any_button.contains(f) => Some(false),
            _ => None,
        },
        None => Some(false),
    };

    if target.is_none() || !input_held || on_target == Some(false) {
        hold.input = None;
        hold.fired = false;
        hold.held = (hold.held - time.delta_secs() * 4.0).max(0.0);
        if hold.held == 0.0 || target.is_none() {
            *hold = EmptyHold::default();
        }
    } else if on_target == Some(true) && !hold.fired {
        hold.held += time.delta_secs();
        if hold.held >= HOLD_TO_EMPTY_SECS {
            hold.held = HOLD_TO_EMPTY_SECS;
            hold.fired = true;
            play.write(PlaySfx(Sfx::UiClick));
            if let Some((machine, slot)) = target {
                empty.write(EmptyRequested { machine, slot });
            }
        }
    }

    for (_, _, action, children) in &buttons {
        let mine = hold
            .target
            .is_some_and(|(m, slot)| Some(m) == machine && empty_slot(action) == Some(slot));
        let width = percent(if mine {
            hold.held / HOLD_TO_EMPTY_SECS * 100.0
        } else {
            0.0
        });
        for child in children {
            if let Ok(mut node) = fills.get_mut(*child) {
                if node.width != width {
                    node.width = width;
                }
            }
        }
    }
}

/// Shared button shape with semantic colour. A brighter edge and slightly
/// heavier lower border keep controls legible against both `PANEL_BG` and
/// `SECTION_BG` without introducing an art-heavy second UI system.
pub(crate) fn styled_button<A: Component>(
    text: impl Into<String>,
    action: A,
    tone: ButtonTone,
) -> impl Bundle {
    let (background, border) = button_colors(tone, Interaction::None, false);
    (
        Button,
        Node {
            padding: UiRect::axes(px(11), px(6)),
            margin: UiRect::all(px(3)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect {
                left: px(1),
                right: px(1),
                top: px(1),
                bottom: px(2),
            },
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(background),
        BorderColor::all(border),
        tone,
        action,
        children![(
            Text::new(font_safe_text(text.into())),
            TextFont::from_font_size(FONT_SIZE_LABEL),
            TextColor(TEXT),
        )],
    )
}

/// A small colour sample: makes a reagent recognisable by colour before a
/// player has read its name, using nothing but a coloured `Node` rectangle
/// since the lab has no icon or image assets. Bordered in `TEXT_DIM` rather
/// than left bare, because a near-black reagent's true colour (carbon's is
/// barely lighter than the panel background) would otherwise vanish into
/// whatever it sits on instead of reading as a discrete swatch.
fn swatch_chip(color: Color) -> impl Bundle {
    (
        Node {
            width: px(12),
            height: px(12),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(2)),
            flex_shrink: 0.0,
            ..default()
        },
        BackgroundColor(color),
        BorderColor::all(TEXT_DIM),
    )
}

/// One button inside a [`chip_grid`]: a label, the swatch colour that makes
/// it recognisable at a glance, and the action pressing it fires.
struct GridChip<A: Component> {
    label: String,
    swatch: Color,
    action: A,
    /// Painted `BUTTON_ACTIVE` by `button_feedback`, the same marker the
    /// dispense-amount row and book tabs use - most grids never set this,
    /// but a picker that remembers "last used" gets it for free.
    selected: bool,
}

/// A single grid cell: a swatch-and-label button at a fixed width, so a row
/// of these lines up like a grid instead of wrapping ragged, name-length
/// buttons.
fn chip_button<A: Component>(
    text: impl Into<String>,
    swatch: Color,
    width: f32,
    action: A,
) -> impl Bundle {
    let text = text.into();
    let (background, border) = button_colors(ButtonTone::Choice, Interaction::None, false);
    (
        Button,
        Node {
            width: px(width),
            padding: UiRect::axes(px(10), px(6)),
            margin: UiRect::all(px(3)),
            align_items: AlignItems::Center,
            column_gap: px(6),
            border: UiRect {
                left: px(1),
                right: px(1),
                top: px(1),
                bottom: px(2),
            },
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(background),
        BorderColor::all(border),
        ButtonTone::Choice,
        TooltipSource::new(
            text.clone(),
            "Dispense the selected transfer volume of this base reagent.",
        ),
        accessibility_label(text.clone(), Role::Button),
        action,
        children![
            swatch_chip(swatch),
            (
                Text::new(font_safe_text(text)),
                TextFont::from_font_size(14.0),
                TextColor(TEXT),
            ),
        ],
    )
}

/// A same-width grid of swatch-and-label buttons, split into labelled
/// sub-groups - the shape every "pick one of many named, colour-coded
/// things" picker in the lab wants. Built for the ChemMaster 5000's chemical
/// list, but kept generic so another panel can group the same way later.
/// Empty groups are skipped rather than printing a bare heading over
/// nothing.
fn chip_grid<A: Component>(
    panel: &mut ChildSpawnerCommands,
    cell_width: f32,
    groups: Vec<(&str, Vec<GridChip<A>>)>,
) {
    for (heading, chips) in groups {
        if chips.is_empty() {
            continue;
        }
        panel.spawn(label(heading, 13.0, TEXT_DIM));
        panel.spawn(wrap_row()).with_children(|row| {
            for chip in chips {
                let mut entity = row.spawn(chip_button(
                    chip.label,
                    chip.swatch,
                    cell_width,
                    chip.action,
                ));
                if chip.selected {
                    entity.insert(Selected);
                }
            }
        });
    }
}

/// A titled card: a dim heading above a tinted [`section()`] box - the "this
/// is one coherent group of controls" unit the whole panel now uses.
/// `container_readout` was the only place this shape already existed; this
/// pulls it out so every group in a panel (amounts, stock, readouts) is
/// visibly the same kind of thing instead of four one-off layouts.
fn card(
    panel: &mut ChildSpawnerCommands,
    title: impl Into<String>,
    build: impl FnOnce(&mut ChildSpawnerCommands),
) {
    panel.spawn(label(title.into(), 13.0, TEXT_DIM));
    panel
        .spawn((section(), BackgroundColor(SECTION_BG)))
        .with_children(build);
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

pub(crate) type ChangedButtons<'w, 's> = Query<
    'w,
    's,
    (
        &'static Interaction,
        &'static mut BackgroundColor,
        Option<&'static mut BorderColor>,
        Has<Selected>,
        Option<&'static ButtonTone>,
    ),
    (
        Changed<Interaction>,
        With<Button>,
        Without<PreserveButtonBackground>,
    ),
>;

fn button_colors(tone: ButtonTone, interaction: Interaction, selected: bool) -> (Color, Color) {
    if selected {
        return match interaction {
            Interaction::Hovered => (BUTTON_ACTIVE_HOVER, BUTTON_ACTIVE_BORDER),
            Interaction::Pressed => (BUTTON_PRIMARY, BUTTON_ACTIVE_BORDER),
            Interaction::None => (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
        };
    }

    match tone {
        ButtonTone::Choice => match interaction {
            Interaction::Hovered => (BUTTON_HOVER, BUTTON_ACTIVE_BORDER),
            Interaction::Pressed => (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
            Interaction::None => (BUTTON_IDLE, BUTTON_BORDER),
        },
        ButtonTone::Primary => match interaction {
            Interaction::Hovered => (BUTTON_PRIMARY_HOVER, BUTTON_ACTIVE_BORDER),
            Interaction::Pressed => (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
            Interaction::None => (BUTTON_PRIMARY, BUTTON_ACTIVE_BORDER),
        },
        ButtonTone::Utility => match interaction {
            Interaction::Hovered => (BUTTON_UTILITY_HOVER, BUTTON_BORDER),
            Interaction::Pressed => (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
            Interaction::None => (BUTTON_UTILITY, BUTTON_UTILITY_BORDER),
        },
        ButtonTone::ToggleOn => match interaction {
            Interaction::Hovered => (BUTTON_TOGGLE_HOVER, BUTTON_TOGGLE_BORDER),
            Interaction::Pressed => (BUTTON_TOGGLE, BUTTON_TOGGLE_BORDER),
            Interaction::None => (BUTTON_TOGGLE, BUTTON_TOGGLE_BORDER),
        },
        ButtonTone::Caution => match interaction {
            Interaction::Hovered => (BUTTON_CAUTION_HOVER, BUTTON_CAUTION_BORDER),
            Interaction::Pressed => (BUTTON_CAUTION, BUTTON_CAUTION_BORDER),
            Interaction::None => (BUTTON_CAUTION, BUTTON_CAUTION_BORDER),
        },
        ButtonTone::Disabled => (BUTTON_DISABLED, BUTTON_DISABLED_BORDER),
    }
}

pub(crate) fn button_feedback(mut buttons: ChangedButtons) {
    for (interaction, mut background, border, selected, tone) in &mut buttons {
        let (fill, edge) = button_colors(tone.copied().unwrap_or_default(), *interaction, selected);
        background.0 = fill;
        if let Some(mut border) = border {
            *border = BorderColor::all(edge);
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// Every message a panel button can send.
///
/// Bundled into one `SystemParam` because Bevy caps a system at sixteen
/// parameters and the panel is the one place that can emit all of them. Adding
/// a machine means adding a writer here, not widening the system signature.
#[derive(SystemParam)]
struct PanelMessages<'w> {
    dispense: MessageWriter<'w, DispenseRequested>,
    adjust_ph: MessageWriter<'w, AdjustPhRequested>,
    agitate: MessageWriter<'w, AgitateRequested>,
    eject: MessageWriter<'w, EjectRequested>,
    load: MessageWriter<'w, LoadRequested>,
    take: MessageWriter<'w, TakeRequested>,
    donate: MessageWriter<'w, crate::utility_ai::OfferAidRequested>,
    hear: MessageWriter<'w, crate::order_intake::OpenOrderConversation>,
    transfer: MessageWriter<'w, BufferTransferRequested>,
    package: MessageWriter<'w, PackageRequested>,
    print: MessageWriter<'w, crate::analysis_reports::PrintReportRequested>,
    analyze: MessageWriter<'w, AnalyzeRequested>,
    purify: MessageWriter<'w, PurifyRequested>,
    grind: MessageWriter<'w, GrindRequested>,
    set_power: MessageWriter<'w, SetHeaterPower>,
    toggle_accepting: MessageWriter<'w, ToggleAcceptingOrders>,
    call_it: MessageWriter<'w, CallItAShift>,
    open_up: MessageWriter<'w, OpenUpAgain>,
    requisition: MessageWriter<'w, RequisitionRequested>,
    npc_requisition: MessageWriter<'w, NpcRequisitionRequested>,
    underworld: MessageWriter<'w, crate::antagonist::UnderworldPurchaseRequested>,
    leave_machine: MessageWriter<'w, LeaveMachineRequested>,
    unlock_all: MessageWriter<'w, UnlockAllRequested>,
    buy_hint: MessageWriter<'w, BuyHintRequested>,
    answer_approach: MessageWriter<'w, crate::utility_ai::AnswerApproachRequested>,
    upgrade_dispenser: MessageWriter<'w, UpgradeDispenserRequested>,
    move_item: MessageWriter<'w, crate::containers::MoveItemRequested>,
    play: MessageWriter<'w, PlaySfx>,
}

#[allow(clippy::too_many_arguments)]
fn handle_panel_clicks(
    buttons: Query<(Entity, &Interaction, &PanelAction, Option<&ButtonTone>), Changed<Interaction>>,
    mut modes: Query<(Entity, &mut InteractionMode), With<LocalPlayer>>,
    mut machine_views: ParamSet<(Query<&mut Machine>, Query<(Entity, &Machine)>)>,
    mut amounts: Query<&mut DispenseAmount>,
    mut out: PanelMessages,
    thermostats: Query<&Thermostat>,
    // Read-only mirrors of `handle_eject`'s own occupancy check - client-side,
    // so `Sfx::Eject` (and the request itself) only fires when there is
    // actually something to eject, not on every press of a button that is
    // drawn live regardless of whether the slot is empty.
    slotted: Query<(Entity, &InSlot)>,
    slotted_b: Query<(Entity, &InSlotB)>,
    slotted_c: Query<(Entity, &InSlotC)>,
    // No `ResMut<Knowledge>`/`Res<ChemDb>` here any more: buying a hint was the
    // only thing that needed them, and it now goes through the authority like
    // every other career-wide purchase. Holding a `ResMut` every frame for one
    // rare branch was also an exclusive-access constraint against every system
    // that merely reads the notebook.
    mut book: ResMut<BookView>,
    mut hplc_view: ResMut<HplcView>,
    directories: (ResMut<SocialView>, ResMut<ShopView>),
    mut packaging: ResMut<mixing::PackagingDraft>,
    mut amount_draft: ResMut<mixing::AmountDraft>,
    mut targets: ResMut<mixing::TransferTargets>,
    activation: crate::menu::ControlActivation,
) {
    let (mut social_view, mut shop_view) = directories;
    let Some((player, mut mode)) = modes.iter_mut().next() else {
        return;
    };
    let open_machine = match *mode {
        InteractionMode::UsingMachine(machine) => Some(machine),
        _ => None,
    };
    let shop_board = machine_views
        .p1()
        .iter()
        .find(|(_, machine)| machine.kind == MachineKind::StandingBoard)
        .map(|(entity, _)| entity);

    for (entity, interaction, action, tone) in &buttons {
        if *interaction != Interaction::Pressed
            || tone == Some(&ButtonTone::Disabled)
            || !activation.accepts(entity)
        {
            continue;
        }

        // Actions available without a machine panel open: the book's own
        // controls, and closing whatever is up.
        match action {
            PanelAction::ShowShopTab(tab) => {
                shop_view.tab = *tab;
                continue;
            }
            PanelAction::BuyHint(reaction) => {
                out.buy_hint.write(BuyHintRequested {
                    reaction: *reaction,
                });
                continue;
            }
            // Career-wide like the hint purchase, so it goes out before the
            // machine guard even though the button lives on the ChemMaster.
            PanelAction::UpgradeDispenser => {
                out.upgrade_dispenser.write(UpgradeDispenserRequested);
                continue;
            }
            PanelAction::UnlockAll => {
                out.unlock_all.write(UnlockAllRequested);
                continue;
            }
            PanelAction::ShowCategory(category) => {
                book.category = *category;
                book.page = 0;
                book.open_recipe = None;
                continue;
            }
            PanelAction::FocusOrder(order) => {
                // Focusing opens the whole manual, where what glows is sorted
                // first; it is rarely all under one heading.
                if book.focused_order == Some(*order) {
                    book.focused_order = None;
                } else {
                    book.focused_order = Some(*order);
                    book.category = BookSection::All;
                    book.rail_category = None;
                    book.page = 0;
                    book.open_recipe = None;
                }
                continue;
            }
            PanelAction::ShowBookTab(tab) => {
                book.tab = *tab;
                // A selection is meaningless once the backpack is off screen,
                // and leaving one set would have the tab open mid-move next
                // time with no way to see what is picked up.
                book.held_slot = None;
                continue;
            }
            PanelAction::CarrySlotClicked(slot, occupied) => {
                let (selection, move_item) = carry_slot_click(book.held_slot, *slot, *occupied);
                book.held_slot = selection;
                if let Some((from, to)) = move_item {
                    out.move_item
                        .write(crate::containers::MoveItemRequested { from, to });
                }
                continue;
            }
            PanelAction::ShowBookFilter(filter) => {
                book.filter = *filter;
                book.page = 0;
                book.open_recipe = None;
                continue;
            }
            PanelAction::SetBookPage(page) => {
                book.page = *page;
                continue;
            }
            PanelAction::OpenRecipe(reaction) => {
                book.open_recipe = Some(*reaction);
                book.tree_open.clear();
                continue;
            }
            PanelAction::CloseRecipe => {
                book.open_recipe = None;
                book.tree_open.clear();
                continue;
            }
            PanelAction::ToggleTreeNode(path) => {
                if book.tree_open.contains(path) {
                    book.tree_open.retain(|open| open != path);
                } else {
                    book.tree_open.push(*path);
                }
                continue;
            }
            // The rail lives on the machine panel, but its selection is pure
            // presentation state like every other book control here, so it
            // goes out before the machine guard too.
            PanelAction::ShowRailRecipe(reaction) => {
                book.rail_recipe = Some(*reaction);
                continue;
            }
            PanelAction::CloseRailRecipe => {
                book.rail_recipe = None;
                continue;
            }
            PanelAction::ShowRailCategory(category) => {
                book.rail_category = *category;
                continue;
            }
            PanelAction::OpenBook | PanelAction::CloseBook => {
                *mode = mode.toggled_book();
                return;
            }
            PanelAction::ShowSocialDepartment(department) => {
                social_view.department = *department;
                social_view.resident = None;
                continue;
            }
            PanelAction::SelectSocialResident(resident) => {
                social_view.resident =
                    (social_view.resident.as_ref() != Some(resident)).then(|| resident.clone());
                continue;
            }
            PanelAction::CloseSocialResident => {
                social_view.resident = None;
                continue;
            }
            PanelAction::AnswerApproach(requester, response) => {
                // The authority re-validates: this only says what the player
                // clicked. See `handle_approach_answers`.
                out.answer_approach
                    .write(crate::utility_ai::AnswerApproachRequested {
                        requester: requester.clone(),
                        response: response.clone(),
                    });
                continue;
            }
            PanelAction::CloseSocial => {
                social_view.resident = None;
                *mode = mode.toggled_social();
                return;
            }
            PanelAction::Requisition(kind) => {
                if let Some(board) = shop_board {
                    out.requisition
                        .write(RequisitionRequested { board, kind: *kind });
                    out.play.write(PlaySfx(Sfx::RequisitionConfirm));
                }
                continue;
            }
            PanelAction::NpcPack(kind) => {
                if let Some(board) = shop_board {
                    out.npc_requisition
                        .write(NpcRequisitionRequested { board, kind: *kind });
                    out.play.write(PlaySfx(Sfx::RequisitionConfirm));
                }
                continue;
            }
            PanelAction::Underworld(offer) => {
                if let Some(board) = shop_board {
                    out.underworld
                        .write(crate::antagonist::UnderworldPurchaseRequested {
                            board,
                            offer: *offer,
                        });
                    out.play.write(PlaySfx(Sfx::RequisitionConfirm));
                }
                continue;
            }
            PanelAction::Close => {
                // A pick-up made in the machine's carried footer must not
                // reappear as a half-made move on the backpack tab.
                book.held_slot = None;
                let mut machines = machine_views.p0();
                leave_machine(player, &mut mode, &mut machines, &mut out.leave_machine);
                return;
            }
            _ => {}
        }

        let Some(machine) = open_machine else {
            continue;
        };
        if !matches!(action, PanelAction::FocusPackageLabel) {
            packaging.editing = false;
        }
        if !matches!(action, PanelAction::FocusAmount) {
            amount_draft.editing = false;
        }
        match action {
            PanelAction::SetAmount(units) => {
                if let Ok(mut amount) = amounts.get_mut(machine) {
                    amount.0 = *units;
                }
            }
            PanelAction::Dispense(reagent) => {
                out.dispense.write(DispenseRequested {
                    machine,
                    reagent: *reagent,
                });
            }
            PanelAction::AdjustPh(slot, acidic) => {
                out.adjust_ph.write(AdjustPhRequested {
                    machine,
                    slot: *slot,
                    acidic: *acidic,
                });
            }
            PanelAction::Eject(slot) => {
                let occupied = match slot {
                    MachineSlot::A => slotted_container(machine, &slotted).is_some(),
                    MachineSlot::B => slotted_container_b(machine, &slotted_b).is_some(),
                    MachineSlot::C => slotted_container_c(machine, &slotted_c).is_some(),
                };
                if occupied {
                    out.eject.write(EjectRequested {
                        machine,
                        slot: *slot,
                    });
                }
            }
            PanelAction::LoadSlot(slot) => {
                if let Some(from) = book.held_slot.take() {
                    out.load.write(LoadRequested {
                        machine,
                        slot: *slot,
                        from,
                    });
                }
            }
            PanelAction::HearRequest(target, id) => {
                out.hear.write(crate::order_intake::OpenOrderConversation {
                    target: *target,
                    id: *id,
                });
            }
            PanelAction::DonateMedicalMedicine => {
                out.donate.write(crate::utility_ai::OfferAidRequested { department: Department::Medical });
            }
            PanelAction::Take(item) => {
                out.take.write(TakeRequested {
                    machine,
                    item: *item,
                });
            }
            // Sent by `tick_hold_buttons` once the hold completes, not on press.
            PanelAction::Empty(_) => {}
            PanelAction::ToBuffer(reagent, amount, slot) => {
                out.transfer.write(BufferTransferRequested {
                    machine,
                    reagent: *reagent,
                    amount: *amount,
                    direction: BufferDirection::ToBuffer,
                    slot: *slot,
                });
            }
            PanelAction::ToContainer(reagent, amount, slot) => {
                out.transfer.write(BufferTransferRequested {
                    machine,
                    reagent: *reagent,
                    amount: *amount,
                    direction: BufferDirection::ToContainer,
                    slot: *slot,
                });
            }
            PanelAction::ToOtherBeaker(reagent, amount, slot) => {
                out.transfer.write(BufferTransferRequested {
                    machine,
                    reagent: *reagent,
                    amount: *amount,
                    direction: BufferDirection::ToOtherBeaker,
                    slot: *slot,
                });
            }
            PanelAction::Agitate(direction) => {
                out.agitate.write(AgitateRequested {
                    machine,
                    direction: *direction,
                });
            }
            PanelAction::Package(kind) => {
                packaging.kind = *kind;
                packaging.editing = false;
            }
            PanelAction::FocusPackageLabel => {
                packaging.editing = true;
            }
            PanelAction::SetTransferTarget(from, to) => targets.set(*from, *to),
            PanelAction::FocusAmount => {
                amount_draft.cursor = amount_draft.text.len();
                amount_draft.editing = true;
            }
            PanelAction::FinishPackage => {
                packaging.nonce += 1;
                out.package.write(PackageRequested {
                    machine,
                    kind: packaging.kind,
                    label: (!packaging.text.trim().is_empty()).then(|| packaging.text.clone()),
                    nonce: packaging.nonce,
                });
                packaging.editing = false;
            }
            PanelAction::PrintReport(report_id) => {
                out.print
                    .write(crate::analysis_reports::PrintReportRequested {
                        machine,
                        report_id: *report_id,
                    });
            }
            PanelAction::Analyze => {
                out.analyze.write(AnalyzeRequested { machine });
            }
            PanelAction::SelectHplc(reagent) => {
                hplc_view.selected = Some(*reagent);
            }
            PanelAction::Purify(reagent) => {
                out.purify.write(PurifyRequested {
                    machine,
                    reagent: *reagent,
                });
            }
            PanelAction::Grind { all } => {
                out.grind.write(GrindRequested { machine, all: *all });
            }
            PanelAction::TogglePower => {
                let on = thermostats
                    .get(machine)
                    .is_ok_and(|thermostat| !thermostat.powered);
                out.set_power.write(SetHeaterPower { machine, on });
            }
            // The board's own. Requests, not writes: the server owns the
            // standing, the sign and the shift, and a client that moved any of
            // them locally would be corrected out from under the player a
            // frame later.
            PanelAction::ToggleAcceptingOrders => {
                out.toggle_accepting
                    .write(ToggleAcceptingOrders { board: machine });
            }
            PanelAction::CallItAShift => {
                out.call_it.write(CallItAShift { board: machine });
            }
            PanelAction::OpenUpAgain => {
                out.open_up.write(OpenUpAgain { board: machine });
            }
            // Handled above, before the machine guard.
            PanelAction::BuyHint(_)
            | PanelAction::UpgradeDispenser
            | PanelAction::UnlockAll
            | PanelAction::ShowCategory(_)
            | PanelAction::FocusOrder(_)
            | PanelAction::ShowBookTab(_)
            | PanelAction::CarrySlotClicked(_, _)
            | PanelAction::ShowBookFilter(_)
            | PanelAction::SetBookPage(_)
            | PanelAction::OpenRecipe(_)
            | PanelAction::CloseRecipe
            | PanelAction::ToggleTreeNode(_)
            | PanelAction::ShowRailRecipe(_)
            | PanelAction::CloseRailRecipe
            | PanelAction::ShowRailCategory(_)
            | PanelAction::OpenBook
            | PanelAction::CloseBook
            | PanelAction::ShowSocialDepartment(_)
            | PanelAction::ShowShopTab(_)
            | PanelAction::SelectSocialResident(_)
            | PanelAction::CloseSocialResident
            | PanelAction::CloseSocial
            // Handled above, where it writes its request and `continue`s.
            | PanelAction::AnswerApproach(_, _)
            | PanelAction::Requisition(_)
            | PanelAction::NpcPack(_)
            | PanelAction::Underworld(_)
            | PanelAction::Close => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Falsified by a medal on a delivery the counter would refuse, or by
    /// tiers that do not climb with standing.
    #[test]
    fn the_medal_climbs_with_what_the_delivery_earns() {
        use crate::orders::{Outcome, Prediction};
        let medal = |outcome, standing| {
            Medal::of(&Prediction {
                outcome,
                standing,
                credits: 0,
            })
        };
        assert_eq!(medal(Outcome::Impure, 5), Medal::Refused);
        assert_eq!(medal(Outcome::Success, 1), Medal::Bronze);
        assert_eq!(medal(Outcome::Success, 2), Medal::Silver);
        assert_eq!(medal(Outcome::Success, 3), Medal::Silver);
        assert_eq!(medal(Outcome::Success, 4), Medal::Gold);
    }

    #[test]
    fn pressed_slider_tracks_keep_their_authored_dark_background() {
        let track_color = Color::srgb(0.08, 0.09, 0.12);
        let mut app = App::new();
        app.add_systems(Update, button_feedback);
        let slider = app
            .world_mut()
            .spawn((
                Button,
                Interaction::Pressed,
                BackgroundColor(track_color),
                PreserveButtonBackground,
            ))
            .id();
        let ordinary = app
            .world_mut()
            .spawn((Button, Interaction::Pressed, BackgroundColor(BUTTON_IDLE)))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<BackgroundColor>(slider).unwrap().0,
            track_color
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(ordinary).unwrap().0,
            BUTTON_ACTIVE
        );
    }

    #[test]
    fn shared_button_roles_have_distinct_idle_and_hover_feedback() {
        let interactive = [
            ButtonTone::Choice,
            ButtonTone::Primary,
            ButtonTone::Utility,
            ButtonTone::ToggleOn,
            ButtonTone::Caution,
        ];
        let idle = interactive.map(|tone| button_colors(tone, Interaction::None, false).0);

        for (index, tone) in interactive.into_iter().enumerate() {
            assert_ne!(
                idle[index],
                button_colors(tone, Interaction::Hovered, false).0,
                "{tone:?} needs visible hover feedback"
            );
            for other in idle.iter().skip(index + 1) {
                assert_ne!(
                    idle[index], *other,
                    "button roles must not collapse together"
                );
            }
        }

        assert_eq!(
            button_colors(ButtonTone::Disabled, Interaction::None, false),
            button_colors(ButtonTone::Disabled, Interaction::Hovered, false),
            "disabled controls must not light up as if actionable"
        );
        assert_eq!(
            button_colors(ButtonTone::Choice, Interaction::None, true),
            (BUTTON_ACTIVE, BUTTON_ACTIVE_BORDER),
            "selected choices need a stable authored state"
        );
    }

    #[derive(Component)]
    struct TestButtonAction;

    #[test]
    fn shared_buttons_ship_with_a_visible_edge_and_semantic_tone() {
        let mut world = World::new();
        let entity = world
            .spawn(styled_button(
                "Analyze",
                TestButtonAction,
                ButtonTone::Primary,
            ))
            .id();

        assert_eq!(world.get::<ButtonTone>(entity), Some(&ButtonTone::Primary));
        assert!(world.get::<BorderColor>(entity).is_some());
        assert_eq!(world.get::<Node>(entity).unwrap().border.bottom, px(2));
    }

    #[test]
    fn analyzer_cells_center_their_text_inside_the_full_row_height() {
        let mut world = World::new();
        let cell = world
            .spawn(hplc_cell("01   Carbon", 250.0, 13.0, TEXT))
            .id();
        let node = world.get::<Node>(cell).unwrap();

        assert_eq!(node.align_self, AlignSelf::Stretch);
        assert_eq!(node.flex_direction, FlexDirection::Column);
        assert_eq!(node.justify_content, JustifyContent::Center);
    }

    #[test]
    fn beaker_fill_uses_a_continuous_full_height_silhouette() {
        let inner_height = 210.0;
        for units in [1, 5, 10, 15, 20, 25, 30] {
            let fill = units as f32 / 100.0;
            let expected = units as f32 * 2.1;
            assert!((beaker_fill_height(fill, inner_height) - expected).abs() < 0.001);
        }
        assert_eq!(beaker_fill_height(-1.0, inner_height), 0.0);
        assert_eq!(beaker_fill_height(2.0, inner_height), inner_height);
    }

    #[test]
    fn social_standing_uses_signed_balances_and_plain_statuses() {
        assert_eq!(signed_standing(12), "+12");
        assert_eq!(signed_standing(0), "0");
        assert_eq!(signed_standing(-12), "-12");
        assert_eq!(standing_label(-12), "Strained");
    }

    /// Lets a test drive the condition line the way the projection would.
    /// Defaults to "nothing published", which is the fresh-join state.
    #[derive(Resource, Default)]
    struct FixtureStatus(DepartmentStatusSnapshot);

    fn spawn_social_screen_fixture(
        mut commands: Commands,
        icons: Res<BookIconAssets>,
        status: Option<Res<FixtureStatus>>,
    ) {
        let residents = crate::social::RESIDENT_NAMES
            .into_iter()
            .map(|name| ResidentSocialSnapshot {
                name: name.into(),
                department: resident_department(name).unwrap(),
                relationship_tracked: true,
                status: None,
                relationship: PublicRelationship::default(),
                history: ConversationHistory::default(),
                approach: None,
            })
            .collect::<Vec<_>>();
        let fallback = DepartmentStatusSnapshot::default();
        let selected = status.as_ref().map_or(&fallback, |status| &status.0);
        // The rail shows every department. The fixture drives one, so the
        // other six stay unpublished — which also exercises the mixed case a
        // real client sees while the projection is catching up.
        let station = StationStatusSnapshot {
            departments: Department::ALL
                .into_iter()
                .map(|department| {
                    let snapshot = match selected.status {
                        Some(public) if public.department == department => selected.clone(),
                        _ => DepartmentStatusSnapshot::default(),
                    };
                    (department, snapshot)
                })
                .collect(),
            selected: selected.clone(),
        };
        spawn_social_directory(
            &mut commands,
            &SocialView::default(),
            &residents,
            &Shift::default(),
            &icons,
            // This fixture asserts on the finished screen's contents, not on
            // how it arrives, so it starts settled.
            bookmarks::PanelEntrance::settled(),
            &station,
            &[
                DepartmentOrderLine {
                    entity: Entity::PLACEHOLDER,
                    name: "Dr. Vance".into(),
                    stage: OrderStage::Active,
                    detail: Some(("Burns on deck two.".into(), "10u Kelotane".into())),
                },
                DepartmentOrderLine {
                    entity: Entity::PLACEHOLDER,
                    name: "Orderly Pike".into(),
                    stage: OrderStage::Waiting,
                    detail: None,
                },
                DepartmentOrderLine {
                    entity: Entity::PLACEHOLDER,
                    name: "Medic Lark".into(),
                    stage: OrderStage::Walking,
                    detail: None,
                },
            ],
        );
    }

    #[test]
    fn social_screen_uses_a_visible_department_directory_without_secret_labels() {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<BookIconAssets>()
            .add_systems(Startup, spawn_social_screen_fixture);
        app.update();

        let mut text = app.world_mut().query::<&Text>();
        let visible = text
            .iter(app.world())
            .map(|text| text.0.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("CREW DIRECTORY"));
        for department in Department::ALL {
            assert!(
                visible.contains(department.label()),
                "{} needs a visible directory label",
                department.label()
            );
        }
        assert!(visible.contains("Dr. Vance"));
        assert!(visible.contains("Nurse Okonkwo"));
        assert!(visible.contains("DEPARTMENT REPUTATION"));
        assert!(visible.contains("Unproven"));
        assert!(visible.contains("MATERIAL RESERVES"));
        assert!(visible.contains("ACTIVE JOBS"));
        assert!(visible.contains("ACTIVE ORDERS"));
        assert!(visible.contains("10u Kelotane"));
        assert!(visible.contains("WAITING AT THE WINDOW"));
        assert!(visible.contains("ON THE WAY"));
        for secret in ["ANTAGONIST", "WARM", "BLUNT", "CAUTIOUS", "EXACTING"] {
            assert!(
                !visible.to_uppercase().contains(secret),
                "the social screen leaked secret state: {secret}"
            );
        }
    }

    fn crew_menu_text(status: Option<FixtureStatus>) -> String {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<BookIconAssets>()
            .add_systems(Startup, spawn_social_screen_fixture);
        if let Some(status) = status {
            app.insert_resource(status);
        }
        app.update();
        let mut text = app.world_mut().query::<&Text>();
        text.iter(app.world())
            .map(|text| text.0.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn department_status(
        condition: crate::utility_ai::DepartmentCondition,
        reason: crate::utility_ai::ConditionReason,
    ) -> FixtureStatus {
        FixtureStatus(DepartmentStatusSnapshot {
            status: Some(crate::utility_ai::PublicDepartmentStatus {
                department: Department::Medical,
                condition,
                reason,
                workers_present: 2,
                workers_total: 3,
                supply: crate::utility_ai::StockLevel::Stocked,
                supply_percent: Some(84),
            }),
            aid: None,
        })
    }

    #[test]
    fn a_changing_department_condition_changes_what_the_crew_menu_says() {
        use crate::utility_ai::{ConditionReason, DepartmentCondition};
        let calm = crew_menu_text(Some(department_status(
            DepartmentCondition::OnSchedule,
            ConditionReason::WorkInProgress { count: 0 },
        )));
        assert!(calm.contains("On schedule"), "{calm}");

        let swamped = crew_menu_text(Some(department_status(
            DepartmentCondition::Backlogged,
            ConditionReason::QueuedWork { count: 4 },
        )));
        assert!(swamped.contains("Backlogged"));
        assert!(!swamped.contains("jobs waiting"));
        assert!(!swamped.contains("jobs underway"));
        assert!(!swamped.contains("on duty"));
        assert!(!swamped.contains("On schedule"));
    }

    #[test]
    fn the_directory_rail_doubles_as_the_crew_overview() {
        // The plan forbids a second competing screen, so the overview is the
        // rail: every department is already listed there, and its condition
        // goes beside its standing. One glance says where to go.
        use crate::utility_ai::{ConditionReason, DepartmentCondition};
        let visible = crew_menu_text(Some(department_status(
            DepartmentCondition::Emergency,
            ConditionReason::ActiveIncident { count: 1 },
        )));
        for department in Department::ALL {
            assert!(
                visible.contains(department.label()),
                "{} left the rail",
                department.label(),
            );
        }
        // Medical is the fixture's department, and its condition rides along.
        assert!(visible.contains("Emergency"), "{visible}");
    }

    #[test]
    fn the_crew_menu_shows_its_roster_without_repeating_workload_or_private_scores() {
        use crate::utility_ai::{ConditionReason, DepartmentCondition};
        let visible = crew_menu_text(Some(department_status(
            DepartmentCondition::Strained,
            ConditionReason::AllWorkersEngaged { count: 3 },
        )));
        assert!(visible.contains("DEPARTMENT CREW"));
        assert!(!visible.contains("on duty"));
        for leak in ["SCORE", "UTILITY", "URGENCY", "RESERVATION", "TICKET"] {
            assert!(
                !visible.to_uppercase().contains(leak),
                "the crew menu leaked private AI state: {leak}",
            );
        }
    }

    #[test]
    fn an_unpublished_department_gets_no_invented_condition() {
        // A fresh join has no projection yet. Saying "On schedule" would be
        // asserting a fact the station has not published.
        let visible = crew_menu_text(None);
        assert!(visible.contains("CREW DIRECTORY"));
        assert!(!visible.contains("On schedule"), "{visible}");
        assert!(!visible.contains("Backlogged"));
    }

    #[test]
    fn donated_contents_appear_only_as_the_claim_that_was_written_on_them() {
        // The spoiler boundary: the menu shows what the label said and how far
        // the department has got, never what is actually in the container.
        let visible = crew_menu_text(Some(FixtureStatus(DepartmentStatusSnapshot {
            status: Some(crate::utility_ai::PublicDepartmentStatus {
                department: Department::Medical,
                condition: crate::utility_ai::DepartmentCondition::Busy,
                reason: crate::utility_ai::ConditionReason::WorkInProgress { count: 1 },
                workers_present: 2,
                workers_total: 3,
                supply: crate::utility_ai::StockLevel::Stocked,
                supply_percent: Some(84),
            }),
            aid: Some(crate::utility_ai::PublicAidStatus {
                department: Department::Medical,
                state: Some(crate::utility_ai::AidState::Accepted),
                claimed_label: Some("saline".into()),
                stock: Vec::new(),

                notice: None,
            }),
        })));
        assert!(visible.contains("Accepted"));
        assert!(visible.contains("saline"));
    }

    /// The shelf readiness the player stocks against must actually reach the
    /// page, including when nothing has been donated yet — "Burns: out" is
    /// the line that tells them what to make.
    #[test]
    fn medical_shelf_readiness_is_shown_per_injury_even_before_a_donation() {
        use crate::utility_ai::{StockLevel, StockReading};
        let visible = crew_menu_text(Some(FixtureStatus(DepartmentStatusSnapshot {
            status: Some(crate::utility_ai::PublicDepartmentStatus {
                department: Department::Medical,
                condition: crate::utility_ai::DepartmentCondition::OnSchedule,
                reason: crate::utility_ai::ConditionReason::WorkInProgress { count: 0 },
                workers_present: 4,
                workers_total: 4,
                supply: crate::utility_ai::StockLevel::Stocked,
                supply_percent: Some(84),
            }),
            aid: Some(crate::utility_ai::PublicAidStatus {
                department: Department::Medical,
                state: None,
                claimed_label: None,
                stock: vec![
                    StockReading {
                        injury: "Burns".into(),
                        doses: 3,
                        level: StockLevel::Stocked,

                        remaining: chem_sim::Units::ZERO,
                        partial: chem_sim::Units::ZERO,
                        incoming: chem_sim::Units::ZERO,
                        shared: false,
                    },
                    StockReading {
                        injury: "Poison".into(),
                        doses: 0,
                        level: StockLevel::Out,

                        remaining: chem_sim::Units::ZERO,
                        partial: chem_sim::Units::ZERO,
                        incoming: chem_sim::Units::ZERO,
                        shared: false,
                    },
                ],

                notice: None,
            }),
        })));
        assert!(visible.contains("Burns: stocked"), "{visible}");
        assert!(visible.contains("Poison: out"), "{visible}");
    }

    #[test]
    fn a_rebuilt_panel_keeps_its_scroll() {
        let mut app = App::new();
        app.insert_resource(CarriedScroll(vec![120.0]))
            .add_systems(Update, restore_panel_scroll);
        let pane = app
            .world_mut()
            .spawn((ScrollPane, ScrollPosition::default()))
            .id();
        app.world_mut().spawn(PanelRoot).add_child(pane);
        app.update();
        assert_eq!(app.world().get::<ScrollPosition>(pane).unwrap().y, 120.0);
        assert!(app.world().resource::<CarriedScroll>().0.is_empty());
    }

    #[test]
    fn rebuilt_content_scroll_ignores_the_temporary_training_instruction_pane() {
        let mut app = App::new();
        app.insert_resource(CarriedScroll(vec![120.0]))
            .add_systems(Update, restore_panel_scroll);
        let guidance = app
            .world_mut()
            .spawn((ScrollPane, SkipScrollRestore, ScrollPosition::default()))
            .id();
        let contents = app
            .world_mut()
            .spawn((ScrollPane, ScrollPosition::default()))
            .id();
        app.world_mut()
            .spawn(PanelRoot)
            .add_children(&[guidance, contents]);
        app.update();
        assert_eq!(app.world().get::<ScrollPosition>(guidance).unwrap().y, 0.0);
        assert_eq!(
            app.world().get::<ScrollPosition>(contents).unwrap().y,
            120.0
        );
    }

    /// An app that can run `handle_panel_clicks`.
    ///
    /// Every writer in [`PanelMessages`] has to be registered or the system
    /// fails parameter validation and panics, whichever button the test
    /// actually presses.
    fn panel_click_app() -> App {
        let mut app = App::new();
        app.init_resource::<BookView>()
            .init_resource::<mixing::PackagingDraft>()
            .init_resource::<mixing::AmountDraft>()
            .init_resource::<mixing::TransferTargets>()
            .init_resource::<HplcView>()
            .init_resource::<SocialView>()
            .init_resource::<ShopView>()
            .add_message::<DispenseRequested>()
            .add_message::<AdjustPhRequested>()
            .add_message::<AgitateRequested>()
            .add_message::<EjectRequested>()
            .add_message::<LoadRequested>()
            .add_message::<TakeRequested>()
            .add_message::<crate::utility_ai::OfferAidRequested>()
            .add_message::<crate::order_intake::OpenOrderConversation>()
            .add_message::<EmptyRequested>()
            .add_message::<BufferTransferRequested>()
            .add_message::<PackageRequested>()
            .add_message::<AnalyzeRequested>()
            .add_message::<crate::analysis_reports::PrintReportRequested>()
            .add_message::<PurifyRequested>()
            .add_message::<GrindRequested>()
            .add_message::<SetHeaterPower>()
            .add_message::<ToggleAcceptingOrders>()
            .add_message::<CallItAShift>()
            .add_message::<OpenUpAgain>()
            .add_message::<RequisitionRequested>()
            .add_message::<NpcRequisitionRequested>()
            .add_message::<crate::antagonist::UnderworldPurchaseRequested>()
            .add_message::<LeaveMachineRequested>()
            .add_message::<UnlockAllRequested>()
            .add_message::<BuyHintRequested>()
            .add_message::<crate::utility_ai::AnswerApproachRequested>()
            .add_message::<UpgradeDispenserRequested>()
            .add_message::<crate::containers::MoveItemRequested>()
            .add_message::<PlaySfx>()
            .add_systems(Update, handle_panel_clicks);
        app
    }

    #[test]
    fn tutorial_reading_evidence_tracks_the_actual_recipe_tab_and_department_page() {
        let mut app = panel_click_app();
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::ReadingBook(None)));
        assert_eq!(visible_recipe(app.world()), None);
        let recipe = ReactionId(0);
        app.world_mut()
            .spawn((PanelAction::OpenRecipe(recipe), Interaction::Pressed));
        app.update();
        assert_eq!(visible_recipe(app.world()), Some(recipe));
        app.world_mut().spawn((
            PanelAction::ShowBookTab(BookTab::Backpack),
            Interaction::Pressed,
        ));
        app.update();
        assert_eq!(visible_recipe(app.world()), None);
        app.world_mut().spawn((
            PanelAction::ShowSocialDepartment(Department::Cargo),
            Interaction::Pressed,
        ));
        app.update();
        assert_eq!(
            visible_order_department(app.world()),
            Some(Department::Cargo)
        );
        app.world_mut().resource_mut::<SocialView>().resident =
            Some(crate::social::RESIDENT_NAMES[0].into());
        assert_eq!(
            visible_order_department(app.world()),
            Some(Department::Cargo)
        );
    }

    #[test]
    fn social_navigation_and_shops_do_not_require_an_open_machine_panel() {
        let mut app = panel_click_app();
        let board = app
            .world_mut()
            .spawn(Machine::new(MachineKind::StandingBoard))
            .id();
        app.world_mut().spawn((
            LocalPlayer,
            InteractionMode::Social {
                machine: None,
                return_to_book: false,
            },
        ));
        app.world_mut().spawn((
            Interaction::Pressed,
            PanelAction::ShowSocialDepartment(Department::Cargo),
        ));
        app.world_mut().spawn((
            Interaction::Pressed,
            PanelAction::Requisition(RequisitionKind::Glassware),
        ));
        app.world_mut().spawn((
            Interaction::Pressed,
            PanelAction::CallItAShift,
            ButtonTone::Disabled,
        ));

        app.update();

        assert_eq!(
            app.world().resource::<SocialView>().department,
            Department::Cargo
        );
        let messages = app.world().resource::<Messages<RequisitionRequested>>();
        let mut cursor = messages.get_cursor();
        let sent: Vec<_> = cursor.read(messages).collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].board, board);
        assert_eq!(sent[0].kind, RequisitionKind::Glassware);
        let messages = app.world().resource::<Messages<CallItAShift>>();
        let mut cursor = messages.get_cursor();
        assert_eq!(cursor.read(messages).count(), 0);
    }

    #[test]
    fn directory_support_names_toggle_the_personnel_bubble() {
        let mut app = panel_click_app();
        app.world_mut().spawn((
            LocalPlayer,
            InteractionMode::Social {
                machine: None,
                return_to_book: false,
            },
        ));
        let button = app
            .world_mut()
            .spawn((
                Interaction::Pressed,
                PanelAction::SelectSocialResident("Orderly Imani".into()),
            ))
            .id();
        app.update();
        assert_eq!(
            app.world().resource::<SocialView>().resident.as_deref(),
            Some("Orderly Imani")
        );
        app.world_mut().entity_mut(button).insert(Interaction::None);
        app.update();
        app.world_mut()
            .entity_mut(button)
            .insert(Interaction::Pressed);
        app.update();
        assert!(app.world().resource::<SocialView>().resident.is_none());
    }

    #[test]
    fn directory_escape_dismisses_the_bubble_before_leaving_the_department() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<crate::settings::Settings>()
            .init_resource::<crate::settings::Paused>()
            .init_resource::<crate::settings::PauseScreen>()
            .init_resource::<crate::settings::Rebinding>()
            .init_resource::<crate::interaction::CursorReleased>()
            .init_resource::<SocialView>()
            .add_message::<LeaveMachineRequested>()
            .add_systems(Update, crate::interaction::panel_input);
        app.world_mut()
            .spawn(bevy::window::CursorOptions::default());
        let social = InteractionMode::Social {
            machine: None,
            return_to_book: false,
        };
        let player = app.world_mut().spawn((LocalPlayer, social)).id();
        app.world_mut().resource_mut::<SocialView>().resident = Some("Orderly Imani".into());
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        assert!(app.world().resource::<SocialView>().resident.is_none());
        assert_eq!(*app.world().get::<InteractionMode>(player).unwrap(), social);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset(KeyCode::Escape);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        assert_eq!(
            *app.world().get::<InteractionMode>(player).unwrap(),
            InteractionMode::Roaming
        );
    }

    #[test]
    fn a_hotbar_cell_shows_a_short_label_whole_and_quotes_it() {
        // Quoted so it can never be mistaken for something the game wrote -
        // a bottle marked "Bicaridine" must not read like a bottle the game
        // is telling you contains bicaridine.
        let marked = crate::labels::Label("Bicaridine".to_string());
        assert_eq!(hotbar_label(&marked), "\"Bicaridine\"");
    }

    #[test]
    fn a_hotbar_cell_cuts_a_long_label_short_rather_than_reflowing_the_row() {
        // `labels::MAX_LABEL` is sized for a bottle, not for this cell, and a
        // name that wrapped would move the key number and the volume with it.
        let marked = crate::labels::Label("x".repeat(crate::labels::MAX_LABEL));
        let shown = hotbar_label(&marked);
        assert!(
            shown.ends_with("…\""),
            "a cut label has to look cut: {shown}"
        );
        assert!(
            shown.chars().count() < crate::labels::MAX_LABEL,
            "the whole point was not to print all {} characters: {shown}",
            crate::labels::MAX_LABEL
        );
    }

    #[test]
    fn cutting_a_label_short_never_splits_a_character() {
        // `MAX_LABEL` counts characters and so does this, but the two used to
        // be easy to write as byte slices - which panics on any label a
        // player types with an accent in it.
        let marked = crate::labels::Label("é".repeat(crate::labels::MAX_LABEL));
        assert_eq!(
            hotbar_label(&marked).chars().filter(|c| *c == 'é').count(),
            HOTBAR_LABEL_CHARS
        );
    }

    #[test]
    fn a_higher_priority_preempts_the_banner_and_resumes_it_after() {
        let mut queue = RadioDispatchQueue {
            banner: Some(DispatchItem::new(
                RadioEntry::new(RadioChannel::Medical, "urgent").urgent(),
            )),
            ..default()
        };
        queue.enqueue(RadioEntry::new(RadioChannel::Bridge, "bridge").station_wide());
        assert_eq!(
            queue.banner.as_ref().unwrap().entry.priority,
            RadioPriority::StationWide
        );
        assert_eq!(queue.pending.front().unwrap().entry.text, "urgent");
    }

    #[test]
    fn a_burst_fills_the_feed_at_once_and_leaves_the_banner_free() {
        let mut queue = RadioDispatchQueue::default();
        for index in 0..RADIO_FEED_SLOTS + 1 {
            queue.enqueue(RadioEntry::new(
                RadioChannel::Cargo,
                format!("routine {index}"),
            ));
        }
        queue.enqueue(RadioEntry::new(RadioChannel::Security, "urgent").urgent());
        queue.start_next();
        assert_eq!(queue.feed.len(), RADIO_FEED_SLOTS);
        assert_eq!(queue.feed[0].entry.text, "routine 0");
        assert_eq!(queue.banner.as_ref().unwrap().entry.text, "urgent");
        assert_eq!(queue.pending.len(), 1);
    }

    #[test]
    fn silent_lines_skip_the_radio_and_show_at_once() {
        let mut queue = RadioDispatchQueue::default();
        for index in 0..RADIO_FEED_SLOTS + RADIO_PENDING_CAPACITY {
            queue.enqueue(RadioEntry::new(
                RadioChannel::Cargo,
                format!("routine {index}"),
            ));
        }
        queue.enqueue(RadioEntry::new(RadioChannel::Lab, "it barely notices").silent());
        assert_eq!(queue.note.as_ref().unwrap().entry.text, "it barely notices");
        assert!(queue.pending.iter().all(|item| !item.entry.silent));
    }

    #[test]
    fn first_arrival_after_an_empty_baseline_is_presented() {
        let mut queue = RadioDispatchQueue::default();
        let mut log = RadioLog::default();
        queue.ingest(&log);
        assert!(queue.pending.is_empty());
        log.push(RadioEntry::new(RadioChannel::Cargo, "first arrival"));
        queue.ingest(&log);
        assert_eq!(queue.pending.front().unwrap().entry.text, "first arrival");
    }

    #[test]
    fn cult_guest_skips_historical_countdown_banners_but_presents_new_warnings() {
        let mut queue = RadioDispatchQueue::default();
        let mut guest = RadioLog::default();
        queue.ingest(&guest);
        let mut host = RadioLog::default();
        for seconds in [60, 30] {
            host.push(
                RadioEntry::new(
                    RadioChannel::Common,
                    format!("Chapel rite: {seconds} seconds remain."),
                )
                .negative()
                .urgent()
                .station_wide(),
            );
        }
        guest.replace_snapshot(host.entries.iter().cloned());
        queue.ingest(&guest);
        assert!(queue.pending.is_empty());
        assert!(queue.banner.is_none());
        host.push(
            RadioEntry::new(RadioChannel::Common, "Chapel rite: 10 seconds remain.")
                .negative()
                .urgent()
                .station_wide(),
        );
        guest.replace_snapshot(host.entries.iter().cloned());
        queue.ingest(&guest);
        queue.ingest(&guest);
        assert_eq!(queue.pending.len(), 1);
        assert_eq!(
            queue.pending.front().unwrap().entry.text,
            "Chapel rite: 10 seconds remain."
        );
    }

    #[test]
    fn dispatch_congestion_counts_ambient_missed_before_routine() {
        let mut queue = RadioDispatchQueue::default();
        queue.pending.push_back(DispatchItem::new(
            RadioEntry::new(RadioChannel::Bridge, "ambient").ambient(),
        ));
        for index in 0..RADIO_PENDING_CAPACITY {
            queue.pending.push_back(DispatchItem::new(RadioEntry::new(
                RadioChannel::Common,
                format!("routine {index}"),
            )));
        }
        queue.pending.push_back(DispatchItem::new(
            RadioEntry::new(RadioChannel::Security, "urgent").urgent(),
        ));
        queue.trim_pending();
        assert_eq!(queue.pending.len(), RADIO_PENDING_CAPACITY + 1);
        assert!(queue
            .pending
            .iter()
            .all(|item| item.entry.text != "ambient"));
        assert!(queue.pending.iter().any(|item| item.entry.text == "urgent"));
        assert_eq!(
            queue.missed, 1,
            "a trimmed line is counted, never lost silently"
        );
    }

    #[test]
    fn a_dial_reads_back_what_was_dragged_onto_it() {
        // Mirrors `settings::a_dial_reads_back_what_was_dragged_onto_it`: the
        // reaction chamber's dial is the same fraction-of-a-range shape, just
        // scoped to a machine over the network instead of a local resource.
        for fraction in [0.0, 0.25, 0.5, 1.0] {
            let value = temp_at_fraction(fraction);
            assert!(
                (temp_fraction_of(value) - fraction).abs() < 1e-5,
                "the dial lost the value at {fraction}"
            );
        }
    }

    #[test]
    fn dragging_past_either_end_of_the_dial_clamps() {
        // The drag reads a raw cursor position, which is routinely outside
        // the track - pulling toward an end is how you reach it.
        assert_eq!(temp_at_fraction(-3.0), TEMPERATURE_MIN);
        assert_eq!(temp_at_fraction(4.0), TEMPERATURE_MAX);
    }

    #[test]
    fn ph_gauge_clamps_to_the_instrument_scale() {
        assert_eq!(ph_fraction(-1.0), 0.0);
        assert_eq!(ph_fraction(7.0), 0.5);
        assert_eq!(ph_fraction(15.0), 1.0);
        assert_eq!(ph_marker_percent(0.0), 1.0);
        assert_eq!(ph_marker_percent(14.0), 99.0);
    }

    #[test]
    fn chamber_recommends_the_optimum_even_inside_a_legal_ph_range() {
        let forecast = ChamberForecast {
            product: "Test medicine".to_string(),
            target: "pH 5.0–9.0".to_string(),
            ph_target: Some(PhTarget {
                min: 5.0,
                max: 9.0,
                optimum: Some(7.0),
            }),
            lines: vec!["pH 6.0 is inside the operating range; optimum 7.0.".to_string()],
            ready: true,
            hazardous: false,
        };

        assert!(buffer_guidance(Some(&forecast), 6.0).contains("basic buffer"));
        assert!(buffer_guidance(Some(&forecast), 8.0).contains("acidic buffer"));
        assert!(buffer_guidance(Some(&forecast), 7.0).contains("at the 7.0 optimum"));
    }

    #[test]
    fn hplc_selection_falls_back_when_the_sample_changes() {
        let (db, _) = book_fixture();
        let water = db.reagent("water");
        let oxygen = db.reagent("oxygen");
        let mut sample = chem_sim::Solution::unbounded();
        let definition = db.reagents.get(water);
        let _ = sample.add_profiled(water, Units::whole(5), 1.0, definition.ph);

        assert_eq!(selected_hplc_reagent(&sample, Some(water)), Some(water));
        assert_eq!(
            selected_hplc_reagent(&sample, Some(oxygen)),
            Some(water),
            "a stale local selection must not leave Start pointed at absent material"
        );
    }

    /// The bug this guards: hold progress lived on the button, and
    /// `sync_panel` rebuilds the whole panel whenever a readout moves, so a
    /// reacting or cooling sample reset the hold over and over.
    #[test]
    fn an_empty_hold_survives_the_panel_being_rebuilt() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(100),
            ))
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<bevy::input_focus::InputFocus>()
            .init_resource::<EmptyHold>()
            .add_message::<EmptyRequested>()
            .add_message::<PlaySfx>()
            .add_systems(Update, tick_hold_buttons);
        let machine = app.world_mut().spawn_empty().id();
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::UsingMachine(machine)));
        let spawn_button = |world: &mut World, interaction: Interaction| {
            world
                .spawn((
                    Button,
                    interaction,
                    HoldToConfirm,
                    PanelAction::Empty(MachineSlot::A),
                ))
                .with_child((HoldFill, Node::default()))
                .id()
        };
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        let first = spawn_button(app.world_mut(), Interaction::Pressed);
        for _ in 0..8 {
            app.update();
        }
        let before = app.world().resource::<EmptyHold>().held;
        assert!(before > 0.0 && !app.world().resource::<EmptyHold>().fired);

        // The panel rebuilds: a new button with no Interaction computed yet.
        app.world_mut().entity_mut(first).despawn();
        let second = spawn_button(app.world_mut(), Interaction::None);
        app.update();
        assert!(
            app.world().resource::<EmptyHold>().held >= before,
            "a rebuild must not reset the hold"
        );
        *app.world_mut().get_mut::<Interaction>(second).unwrap() = Interaction::Hovered;
        for _ in 0..10 {
            app.update();
        }
        assert!(app.world().resource::<EmptyHold>().fired);
    }

    #[test]
    fn hplc_profiles_distinguish_quality_and_recoverable_inverse_material() {
        assert_eq!(HplcProfile::of(1.0, false), HplcProfile::Clean);
        assert_eq!(HplcProfile::of(0.97, false), HplcProfile::Impure);
        assert_eq!(HplcProfile::of(1.0, true), HplcProfile::Recoverable);
    }

    #[test]
    fn chamber_targets_compact_all_authored_operating_constraints() {
        let (db, _) = book_fixture();
        let reaction = db.reactions.find("nitric_acid").unwrap();
        let target = chamber_target(reaction);

        assert!(target.contains("480K"));
        if reaction.min_ph.is_some() || reaction.max_ph.is_some() {
            assert!(target.contains("pH"));
        }
        if reaction.min_purity.is_some() {
            assert!(target.contains("pure"));
        }
    }

    #[test]
    fn panel_quality_notices_buffering_without_an_amount_change() {
        let (db, _) = book_fixture();
        let water = db.reagent("water");
        let mut sample = chem_sim::Solution::unbounded();
        let _ = sample.add_profiled(water, Units::whole(10), 1.0, 7.0);
        let before_contents: Vec<_> = sample.iter().collect();
        let before_quality = panel_quality(&sample);

        sample.shift_ph(-2.0);

        assert_eq!(before_contents, sample.iter().collect::<Vec<_>>());
        assert_ne!(before_quality, panel_quality(&sample));
    }

    #[test]
    fn panel_profiles_notice_quality_swaps_hidden_by_the_average() {
        let (db, _) = book_fixture();
        let water = db.reagent("water");
        let oxygen = db.reagent("oxygen");
        let mut first = chem_sim::Solution::unbounded();
        let mut second = chem_sim::Solution::unbounded();
        for (solution, water_purity, oxygen_purity) in
            [(&mut first, 0.9, 0.7), (&mut second, 0.7, 0.9)]
        {
            let _ = solution.add_profiled(
                water,
                Units::whole(10),
                water_purity,
                db.reagents.get(water).ph,
            );
            let _ = solution.add_profiled(
                oxygen,
                Units::whole(10),
                oxygen_purity,
                db.reagents.get(oxygen).ph,
            );
        }

        assert_eq!(panel_quality(&first), panel_quality(&second));
        assert_ne!(panel_profiles(&first), panel_profiles(&second));
    }

    #[test]
    fn chamber_forecast_explains_a_known_blocked_temperature_without_leaking_methods() {
        let (db, mut knowledge) = book_fixture();
        let chemistry = db.0.clone();
        knowledge.unlock_all(&chemistry);
        let mut sample = chem_sim::Solution::unbounded();
        for key in ["fluorosulfuric_acid", "hydrogen_peroxide", "nitrogen"] {
            let reagent = db.reagent(key);
            let definition = db.reagents.get(reagent);
            let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
        }

        let forecast = chamber_forecast(&db, &knowledge, &sample).unwrap();
        assert_eq!(forecast.product, "Nitric Acid");
        assert!(!forecast.ready);
        assert!(forecast
            .lines
            .iter()
            .any(|line| line.contains("heat to at least 480.0K")));

        let fresh_knowledge = Knowledge::new(&chemistry);
        assert!(
            chamber_forecast(&db, &fresh_knowledge, &sample).is_none(),
            "the equipment must not reveal an unrecorded recipe"
        );
    }

    #[test]
    fn chamber_forecast_calls_out_an_unstabilized_explosive_route() {
        let (db, mut knowledge) = book_fixture();
        let chemistry = db.0.clone();
        knowledge.unlock_all(&chemistry);
        let mut sample = chem_sim::Solution::unbounded();
        for key in ["glycerol", "sulphuric_acid", "nitric_acid"] {
            let reagent = db.reagent(key);
            let definition = db.reagents.get(reagent);
            let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
        }

        let forecast = chamber_forecast(&db, &knowledge, &sample).unwrap();
        assert_eq!(forecast.product, "Ash");
        assert!(forecast.ready);
        assert!(forecast.hazardous);
        assert!(forecast
            .lines
            .iter()
            .any(|line| line.contains("missing Stabilizing Agent")));
        assert!(forecast
            .lines
            .iter()
            .any(|line| line.starts_with("DANGER:")));
    }

    #[test]
    fn solution_is_hazardous_flags_the_same_explosive_route_the_forecast_does() {
        let (db, _knowledge) = book_fixture();
        let mut sample = chem_sim::Solution::unbounded();
        for key in ["glycerol", "sulphuric_acid", "nitric_acid"] {
            let reagent = db.reagent(key);
            let definition = db.reagents.get(reagent);
            let _ = sample.add_profiled(reagent, Units::ONE, 1.0, definition.ph);
        }
        assert!(solution_is_hazardous(&sample, &db.reactions));
        assert!(!solution_is_hazardous(
            &chem_sim::Solution::unbounded(),
            &db.reactions
        ));
    }

    #[test]
    fn the_banner_reads_the_accepting_sign() {
        let mut shift = Shift {
            accepting_orders: true,
            ..default()
        };
        assert!(accepting_banner_line(&shift).contains("OPEN"));
        // The number is the point of the line: it is what turns "another
        // order" into "shift six".
        assert!(accepting_banner_line(&shift).contains("SHIFT 1"));

        shift.accepting_orders = false;
        let closed = accepting_banner_line(&shift);
        assert!(closed.contains("CLOSED"));
        assert!(!closed.contains("debrief"));
        assert!(
            closed.is_ascii(),
            "the HUD font only supports ASCII punctuation"
        );

        shift.called = true;
        shift.shift_number = 6;
        let called = accepting_banner_line(&shift);
        assert!(
            called.is_ascii(),
            "the HUD font only supports ASCII punctuation"
        );
        assert!(called.contains("SHIFT 6"));
        assert!(
            called.contains("debrief"),
            "a called shift has somewhere to go, and the banner has to say where"
        );
    }

    #[test]
    fn font_safe_text_replaces_the_missing_glyphs_seen_in_instrument_readouts() {
        assert_eq!(font_safe_text("400.0K–473.0K"), "400.0K-473.0K");
        assert_eq!(font_safe_text("pH 4.0–10.0  ◇7.2"), "pH 4.0-10.0  OPT 7.2");
        assert_eq!(font_safe_text("≥60%"), ">=60%");
        assert_eq!(font_safe_text("Balance: ¢50"), "Balance: cr 50");
        assert_eq!(
            font_safe_text("SHIFT 4  ·  CLOSED - not accepting requests"),
            "SHIFT 4  |  CLOSED - not accepting requests"
        );
    }

    #[test]
    fn font_safe_text_covers_every_typographic_symbol_authored_in_the_ui() {
        let authored = "-·–→…•≥‹°■≤−⚠▸⁻¹←○“”‘’›◇▯±●≈◌×¢";
        let safe = font_safe_text(authored);
        assert!(
            safe.is_ascii(),
            "normalization left a non-ASCII glyph: {safe}"
        );
    }

    #[test]
    fn the_board_offers_call_it_a_shift_only_once_the_counter_is_clear() {
        let (_, knowledge) = book_fixture();

        let open = Shift {
            accepting_orders: true,
            ..default()
        };
        assert!(matches!(
            board_stage(&open, &knowledge, 0),
            BoardStage::Open
        ));

        // The sign is down but somebody is still waiting: the button is drawn,
        // dead, rather than appearing out of nowhere the moment they leave.
        let closing = Shift {
            accepting_orders: false,
            ..default()
        };
        assert!(matches!(
            board_stage(&closing, &knowledge, 2),
            BoardStage::WrappingUp { clear: false }
        ));
        assert!(matches!(
            board_stage(&closing, &knowledge, 0),
            BoardStage::WrappingUp { clear: true }
        ));

        let called = Shift {
            accepting_orders: false,
            called: true,
            shift_number: 3,
            ..default()
        };
        let BoardStage::Debrief(report) = board_stage(&called, &knowledge, 0) else {
            panic!("a called shift shows its debrief");
        };
        assert_eq!(report.number, 3);
    }

    #[test]
    fn a_debrief_that_is_still_moving_rebuilds_the_panel() {
        // The report is in `PanelSignature` rather than just the `called` flag
        // because the world keeps running behind the debrief: in co-op the
        // other chemist can still be delivering, and a debrief frozen on the
        // numbers it opened with is the stale readout the signature exists to
        // prevent.
        let (_, knowledge) = book_fixture();
        let mut shift = Shift {
            accepting_orders: false,
            called: true,
            succeeded: 4,
            opened_at: Some(crate::orders::ShiftSnapshot::default()),
            ..default()
        };
        let before = board_stage(&shift, &knowledge, 0);

        shift.succeeded = 5;
        assert_ne!(before, board_stage(&shift, &knowledge, 0));
    }

    // -- the reference book's grouping --------------------------------------

    fn book_fixture() -> (ChemDb, Knowledge) {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should load");
        let knowledge = Knowledge::new(&data);
        (ChemDb(data), knowledge)
    }

    // -- the machine reference rail -----------------------------------------

    #[test]
    fn the_rail_lists_only_recorded_methods() {
        // The rail is a small box beside a machine, not the manual. A method
        // with no recorded formula has nothing to show there, and those are
        // the bulk of the book early on - listing them is what made the first
        // version unreadably long.
        let (db, knowledge) = book_fixture();
        let listed = rail_recipes(&db, &knowledge, None);

        assert!(
            listed
                .iter()
                .all(|reaction| knowledge.is_known(reaction.id)),
            "only a recorded method has a formula to read"
        );
        assert_eq!(
            listed.len(),
            knowledge.known_count(),
            "and every recorded method is reachable from some heading"
        );
        assert!(
            listed.len() < recipes_in(&db, &knowledge, BookSection::All).len(),
            "the whole point is that this is shorter than the book"
        );
    }

    #[test]
    fn a_method_the_chemist_learns_appears_on_the_rail() {
        let (db, mut knowledge) = book_fixture();
        let unknown = *db
            .reactions
            .iter()
            .find(|reaction| !reaction.residue && !knowledge.is_known(reaction.id))
            .map(|reaction| &reaction.id)
            .expect("a fresh chemist has plenty left to learn");

        assert!(!rail_recipes(&db, &knowledge, None)
            .iter()
            .any(|reaction| reaction.id == unknown));

        knowledge.learn(unknown);

        assert!(
            rail_recipes(&db, &knowledge, None)
                .iter()
                .any(|reaction| reaction.id == unknown),
            "recording a method is what puts it on the bench"
        );
    }

    #[test]
    fn the_rail_opens_on_a_heading_that_has_something_in_it() {
        // A fresh chemist's three recorded methods are filed under three
        // different headings, so every specific heading opens empty. "All"
        // is the only default that shows the chemist their own notebook.
        let (db, knowledge) = book_fixture();
        let view = BookView::default();

        assert!(
            !rail_recipes(&db, &knowledge, view.rail_category).is_empty(),
            "the rail must not open on an empty list"
        );
    }

    #[test]
    fn every_rail_heading_holds_only_that_heading_s_methods() {
        let (db, knowledge) = book_fixture();

        for category in Category::ALL {
            for reaction in rail_recipes(&db, &knowledge, Some(category)) {
                assert!(
                    reaction_categories(&db, reaction.id).contains(&category),
                    "{} is filed under {category:?} but does not belong to it",
                    reaction.key
                );
            }
        }
    }

    #[test]
    fn the_rail_falls_back_from_its_own_pick_to_the_book_pin() {
        let (db, _) = book_fixture();
        let one = db.reactions.get(ReactionId(0));
        let two = db.reactions.get(ReactionId(1));

        assert_eq!(
            rail_subject(&BookView {
                rail_recipe: Some(two.id),
                open_recipe: Some(one.id),
                ..default()
            }),
            Some(two.id),
            "the chemist's own rail pick wins"
        );
        assert_eq!(
            rail_subject(&BookView {
                open_recipe: Some(one.id),
                ..default()
            }),
            Some(one.id),
            "otherwise the book pin carries over from the manual"
        );
        assert_eq!(
            rail_subject(&BookView::default()),
            None,
            "and nothing is propped up until something is chosen"
        );
    }

    #[test]
    fn browsing_the_rail_does_not_disturb_the_book() {
        // `ShowCategory` clears `open_recipe`; the rail's own tabs must not,
        // or changing heading beside the machine would drop whatever formula
        // the chemist is working from.
        let mut view = BookView {
            open_recipe: Some(ReactionId(3)),
            category: BookSection::Heading(Category::Trauma),
            ..default()
        };

        view.rail_category = Some(Category::Burns);
        view.rail_recipe = Some(ReactionId(5));

        assert_eq!(view.open_recipe, Some(ReactionId(3)));
        assert_eq!(view.category, BookSection::Heading(Category::Trauma));
        assert_eq!(rail_subject(&view), Some(ReactionId(5)));
    }

    #[test]
    fn sb16_residue_reactions_do_not_occupy_cards_or_research_progress() {
        let (db, knowledge) = book_fixture();
        let cards = recipes_in(&db, &knowledge, BookSection::All);
        assert!(cards.iter().all(|r| !r.residue));
        assert_eq!(db.reactions.len() - cards.len(), 17);
        assert_eq!(
            knowledge.known_count(),
            crate::knowledge::STARTING_RECIPES.len()
        );
        let ash = db.reagent("ash");
        assert!(knowledge.available_reagents(&db).contains(&ash));
        assert!(db
            .reactions
            .iter()
            .filter(|r| r.residue)
            .all(|r| knowledge.is_known(r.id)));
        assert!(db
            .reactions
            .iter()
            .any(|r| !r.residue && r.reactants.iter().any(|(id, _)| *id == ash)));
    }

    /// Falsified by filing Acids or Bases by heading rather than by the
    /// product's pH, or by leaving either empty.
    #[test]
    fn acids_and_bases_are_filed_by_the_product_s_ph() {
        let (db, knowledge) = book_fixture();
        let ph = |reaction: &chem_sim::Reaction| db.reagents.get(reaction.products[0].0).ph;
        let acids = recipes_in(&db, &knowledge, BookSection::Acids);
        let bases = recipes_in(&db, &knowledge, BookSection::Bases);
        assert!(!acids.is_empty() && !bases.is_empty());
        assert!(acids.iter().all(|r| ph(r) <= chem_sim::ACID_PH));
        assert!(bases.iter().all(|r| ph(r) >= chem_sim::BASE_PH));
    }

    /// Falsified by glowing on shelf heading rather than what the order
    /// accepts: a poisoning would light up helbital.
    /// Falsified by one glow colour for every method (a gold glow on a
    /// silver reward), or by a tier that ignores how long they have waited.
    #[test]
    fn the_glow_is_the_tier_a_clean_batch_would_earn() {
        let (db, _) = book_fixture();
        use crate::orders::{Need, Remedy, Wanted};
        let order = |success_base| BookOrder {
            entity: Entity::PLACEHOLDER,
            label: String::new(),
            wanted: Wanted::Remedy(Remedy::Treat(Need::Poisoning)),
            success_base,
        };
        let tier = |base, key| order(base).tier_for(&db, db.reagent(key));
        // Dylovene is potency 2, calomel 3: a fresh order tells them apart.
        assert_eq!(tier(2, "dylovene"), Some(Medal::Silver));
        assert_eq!(tier(2, "calomel"), Some(Medal::Gold));
        assert_eq!(tier(1, "calomel"), Some(Medal::Silver), "it has waited");
        assert_eq!(tier(2, "helbital"), None, "not taken at all");
    }

    #[test]
    fn what_glows_is_what_the_order_would_accept() {
        let (db, _) = book_fixture();
        let glowing = |wanted: crate::orders::Wanted| -> Vec<String> {
            db.reactions
                .iter()
                .filter(|r| !r.residue)
                .filter(|r| wanted.accepts(&db, r.products[0].0))
                .map(|r| r.key.clone())
                .collect()
        };
        use crate::orders::{Need, Remedy, Wanted};
        let poisoning = glowing(Wanted::Remedy(Remedy::Treat(Need::Poisoning)));
        assert!(
            poisoning.iter().any(|key| key == "dylovene"),
            "{poisoning:?}"
        );
        assert!(
            !poisoning.iter().any(|key| key == "helbital"),
            "{poisoning:?}"
        );
        let named = glowing(Wanted::Exact(db.reagent("calomel")));
        assert!(named.iter().all(|key| key == "calomel"), "{named:?}");
    }

    #[test]
    fn every_recipe_is_reachable_from_some_tab() {
        // The "All" tab is a convenience, not the only way in. A recipe that
        // appears under no heading is one a player browsing by ailment can
        // never find, and nothing on screen would say so.
        let (db, knowledge) = book_fixture();
        let mut filed: Vec<&str> = Vec::new();
        for category in Category::ALL {
            for reaction in recipes_in(&db, &knowledge, BookSection::Heading(category)) {
                filed.push(&reaction.key);
            }
        }

        for reaction in db.reactions.iter().filter(|r| !r.residue) {
            assert!(
                filed.contains(&reaction.key.as_str()),
                "'{}' appears under no heading",
                reaction.key
            );
        }
    }

    #[test]
    fn a_tab_leads_with_what_the_chemist_can_already_make() {
        // Recorded first, then alphabetical. A fresh chemist knows kelotane and
        // not dermaline, so Burns must open on kelotane.
        let (db, knowledge) = book_fixture();
        let burns = recipes_in(&db, &knowledge, BookSection::Heading(Category::Burns));
        let keys: Vec<&str> = burns.iter().map(|r| r.key.as_str()).collect();

        assert_eq!(keys.first(), Some(&"kelotane"), "{keys:?}");
        assert!(keys.contains(&"dermaline"), "{keys:?}");
        // Tricordrazine treats all four types, so it is filed here as well as
        // under trauma - the count columns deliberately overlap.
        assert!(keys.contains(&"tricordrazine"), "{keys:?}");

        let (known, total) =
            category_counts(&db, &knowledge, BookSection::Heading(Category::Burns));
        assert_eq!(known, 1, "only kelotane is known at the start");
        assert_eq!(total, keys.len());
    }

    #[test]
    fn the_all_tab_counts_every_recipe_exactly_once() {
        // The header line reads "N of M recorded" off `Knowledge`, and the All
        // tab has to agree with it or one of the two is lying.
        let (db, knowledge) = book_fixture();
        let (known, total) = category_counts(&db, &knowledge, BookSection::All);

        assert_eq!(total, db.reactions.recipe_count());
        assert_eq!(known, knowledge.known_count());
    }

    #[test]
    fn ready_badges_match_the_actual_experiment_frontier() {
        let (db, knowledge) = book_fixture();
        let progress = RecipeProgress::new(&db, &knowledge);
        let badged: HashSet<_> = db
            .reactions
            .iter()
            .filter(|reaction| progress.state(&knowledge, reaction) == RecipeState::Ready)
            .map(|reaction| reaction.id)
            .collect();
        let reachable: HashSet<_> = knowledge.frontier(&db).into_iter().collect();

        assert_eq!(badged, reachable);
    }

    #[test]
    fn the_book_always_recommends_an_actionable_next_method() {
        let (db, knowledge) = book_fixture();
        let progress = RecipeProgress::new(&db, &knowledge);
        let (state, reaction) = progress
            .recommendation(&db, &knowledge)
            .expect("a fresh notebook needs a next method");

        assert_eq!(state, RecipeState::Ready);
        assert!(!knowledge.is_known(reaction.id));
        assert!(reaction_inputs_are_in(reaction, &progress.available));
    }

    #[test]
    fn book_progress_states_partition_every_recipe() {
        let (db, knowledge) = book_fixture();
        let progress = RecipeProgress::new(&db, &knowledge);
        let counts = [
            RecipeState::Recorded,
            RecipeState::Ready,
            RecipeState::Frontier,
            RecipeState::Locked,
        ]
        .map(|state| {
            db.reactions
                .iter()
                .filter(|reaction| {
                    !reaction.residue && progress.state(&knowledge, reaction) == state
                })
                .count()
        });

        assert_eq!(
            counts.into_iter().sum::<usize>(),
            db.reactions.recipe_count()
        );
        assert_eq!(counts[0], knowledge.known_count());
    }

    /// The cell is a fixed 72px tall and its name line does not wrap, so a
    /// name wider than the cell is cut off mid-word instead of reflowing.
    /// "Large Beaker" did exactly that and pushed the volume line out through
    /// the bottom border; `hotbar_container_name` shortens the offenders.
    ///
    /// Bounds the *authored* string rather than measuring glyphs, which needs
    /// no font and no `World`. The limit is calibrated against the observed
    /// failure, not derived: 96px wide, less 6px padding and a 3px border each
    /// side, leaves 78px, and "Large Beaker" — twelve characters — wrapped in
    /// it. Eleven is the largest that is known to fit.
    #[test]
    fn every_hotbar_container_name_fits_on_one_line() {
        const MAX_CHARS: usize = 11;
        for kind in ContainerKind::ALL {
            let shown = hotbar_container_name(kind);
            assert!(
                shown.chars().count() <= MAX_CHARS,
                "{kind:?} shows {shown:?} ({} chars) — too wide for the cell, \
                 add a shorter name to `hotbar_container_name`",
                shown.chars().count()
            );
        }
    }

    /// Actually spawn every slot cell, in every state it can be drawn in.
    ///
    /// Two of the same component in one bundle is a **runtime panic** in Bevy
    /// (`Bundle … has duplicate components`), not a compile error — so
    /// `icon_control`'s own `Node` plus a second `Node` for the column layout
    /// passed `cargo check`, passed every test, and crashed the game the
    /// moment the tab was clicked. Nothing else in the suite spawns a cell.
    ///
    /// This is deliberately a spawn test rather than an assertion about the
    /// layout: what it is guarding is that building the widget does not
    /// panic. Any component collision added later fails it immediately.
    #[test]
    fn every_carry_slot_cell_spawns_without_panicking() {
        let mut app = App::new();
        // A glyph cell loads its icon, so the real icon set has to exist.
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            ImagePlugin::default(),
        ))
        .init_resource::<BookIconAssets>();
        let item = StoredItem {
            item: Entity::PLACEHOLDER,
            name: "\"Bicaridine batch\"".into(),
            detail: "30u · pH 7.0".into(),
            icon: ItemIcon::Glass,
            liquid: Some(Liquid {
                rgb: [200, 60, 60],
                percent: 60,
            }),
            stack: None,
        };
        let bare = StoredItem {
            item: Entity::PLACEHOLDER,
            name: "Syringe".into(),
            detail: String::new(),
            icon: ItemIcon::Glyph(BookIcon::Inject),
            liquid: None,
            stack: None,
        };
        // Through `Commands`, because that is what the panel itself uses -
        // `World::spawn` hands out a different spawner type, and the point of
        // this test is to build the widget exactly the way the game does.
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let icons = app.world().resource::<BookIconAssets>();
            let mut commands = Commands::new(&mut queue, app.world());
            commands.spawn(Node::default()).with_children(|grid| {
                for slot in crate::containers::all_carry_slots() {
                    for contents in [None, Some(&item), Some(&bare)] {
                        // Unselected, selected, and with a *different*
                        // slot selected: the three ways a cell is drawn.
                        for held in [None, Some(slot), Some(CarrySlot::Pack(3))] {
                            carry_slot_cell(grid, icons, slot, contents, held, 150.0);
                        }
                    }
                }
            });
        }
        // The spawn is deferred, so the duplicate-component panic fires here.
        queue.apply(app.world_mut());
    }

    #[test]
    fn clicking_carry_slots_picks_up_places_and_cancels() {
        let left = CarrySlot::Hand(Hand::Left);
        let right = CarrySlot::Hand(Hand::Right);
        let pack = CarrySlot::Pack(0);

        // Nothing selected: an occupied slot is picked up, an empty one is not.
        assert_eq!(carry_slot_click(None, right, true), (Some(right), None));
        assert_eq!(carry_slot_click(None, pack, false), (None, None));

        // Something selected: any other slot is the destination, full or not.
        // A full destination is a swap, which `handle_move_item` already does.
        assert_eq!(
            carry_slot_click(Some(right), pack, false),
            (None, Some((right, pack)))
        );
        assert_eq!(
            carry_slot_click(Some(right), left, true),
            (None, Some((right, left)))
        );

        // Clicking what is already picked up cancels, and must never emit a
        // move: `from == to` would be a no-op on the authority, but a panel
        // that sent one would be claiming a move it did not make.
        assert_eq!(carry_slot_click(Some(pack), pack, true), (None, None));
    }

    /// The panel only redraws when its signature compares unequal, so anything
    /// the backpack *shows* has to be in the signature or moving an item looks
    /// like nothing happened.
    ///
    /// The move itself is applied by the authority a frame after the click, so
    /// by then the tab and the selection are both back to what they were - the
    /// carried set is the only thing left that differs. This is the number-one
    /// "it compiles fine and looks broken" mistake in this module.
    #[test]
    fn the_panel_signature_notices_an_item_changing_slot() {
        let item = |slot| {
            (
                slot,
                StoredItem {
                    item: Entity::PLACEHOLDER,
                    name: "Beaker".into(),
                    detail: "30u water".into(),
                    icon: ItemIcon::Glass,
                    liquid: None,
                    stack: None,
                },
            )
        };
        let with = |carried, tab, held| PanelSignature {
            carried,
            book_tab: tab,
            book_held_slot: held,
            ..Default::default()
        };

        let in_hand = with(
            vec![item(CarrySlot::Hand(Hand::Right))],
            BookTab::Backpack,
            None,
        );
        assert!(
            in_hand != with(vec![item(CarrySlot::Pack(0))], BookTab::Backpack, None),
            "the same beaker in a different slot must rebuild the panel"
        );
        assert!(
            in_hand != with(Vec::new(), BookTab::Recipes, None),
            "switching tab must rebuild the panel"
        );
        assert!(
            in_hand
                != with(
                    vec![item(CarrySlot::Hand(Hand::Right))],
                    BookTab::Backpack,
                    Some(CarrySlot::Pack(1)),
                ),
            "picking a slot up has to repaint it as selected"
        );
    }

    #[test]
    fn every_carry_slot_has_exactly_one_place_in_the_panel_order() {
        // `carried_items` sorts by this so the signature comparison is stable;
        // two slots sharing a key would make the order depend on query
        // iteration, and the panel would rebuild every frame.
        let mut seen: Vec<_> = crate::containers::all_carry_slots()
            .map(carry_slot_order)
            .collect();
        let total = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), total, "every slot needs its own sort key");
        assert_eq!(
            total,
            2 + BACKPACK_SLOTS as usize,
            "two hands and the whole pack"
        );
    }

    /// Two clicks in the backpack must reach the authority as one move.
    ///
    /// The book's own controls are handled before `handle_panel_clicks`'
    /// machine guard, so this has to work with no machine open at all - a
    /// chemist rearranging their pack in the middle of a corridor is the
    /// normal case, not the exception.
    #[test]
    fn placing_a_carried_item_sends_one_move_and_clears_the_selection() {
        let mut app = panel_click_app();
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::ReadingBook(None)));

        let right = CarrySlot::Hand(Hand::Right);
        let pack = CarrySlot::Pack(2);

        // Pick up the right hand. Nothing crosses the wire yet: the authority
        // has no business knowing what a chemist is looking at.
        let click = app
            .world_mut()
            .spawn((
                Interaction::Pressed,
                PanelAction::CarrySlotClicked(right, true),
            ))
            .id();
        app.update();
        assert_eq!(app.world().resource::<BookView>().held_slot, Some(right));
        let messages = app
            .world()
            .resource::<Messages<crate::containers::MoveItemRequested>>();
        assert_eq!(messages.get_cursor().read(messages).count(), 0);

        // Place it into an empty pack cell.
        app.world_mut().entity_mut(click).despawn();
        app.world_mut().spawn((
            Interaction::Pressed,
            PanelAction::CarrySlotClicked(pack, false),
        ));
        app.update();

        assert_eq!(
            app.world().resource::<BookView>().held_slot,
            None,
            "placing an item must clear the selection, or the next click moves it again"
        );
        let messages = app
            .world()
            .resource::<Messages<crate::containers::MoveItemRequested>>();
        let mut cursor = messages.get_cursor();
        let sent: Vec<_> = cursor.read(messages).collect();
        assert_eq!(sent.len(), 1, "two clicks are one move, not two");
        assert_eq!((sent[0].from, sent[0].to), (right, pack));
    }

    /// Switching tab drops a half-finished move.
    ///
    /// A selection that survived the tab would have the backpack open next
    /// time already holding something, with no visible cue why the next click
    /// moved an item the chemist had forgotten they picked up.
    #[test]
    fn leaving_the_backpack_tab_forgets_what_was_picked_up() {
        let mut app = panel_click_app();
        app.world_mut()
            .spawn((LocalPlayer, InteractionMode::ReadingBook(None)));
        app.world_mut().resource_mut::<BookView>().held_slot = Some(CarrySlot::Pack(0));

        app.world_mut().spawn((
            Interaction::Pressed,
            PanelAction::ShowBookTab(BookTab::Recipes),
        ));
        app.update();

        let view = app.world().resource::<BookView>();
        assert_eq!(view.tab, BookTab::Recipes);
        assert_eq!(view.held_slot, None);
    }

    #[test]
    fn book_pages_never_grow_back_into_an_unbounded_list() {
        let (db, _) = book_fixture();
        let total = db.reactions.recipe_count();
        let (page, pages, first, last) = book_page_window(total, usize::MAX);
        assert_eq!(pages, total.div_ceil(BOOK_PAGE_SIZE));
        assert_eq!(
            page,
            pages - 1,
            "a stale page selection clamps to the final page"
        );
        assert_eq!(last, total);
        assert!(last - first <= BOOK_PAGE_SIZE);

        assert_eq!(book_page_window(0, 5), (0, 1, 0, 0));
    }

    #[test]
    fn the_known_method_names_agitation_sides_station_and_time() {
        let (db, _) = book_fixture();
        let bicaridine = db.reactions.find("bicaridine").unwrap();
        let preparation = preparation_line(&db, bicaridine);
        let conditions = condition_line(bicaridine);

        assert!(preparation.contains("Mixing Chamber"));
        assert!(preparation.contains("Inaprovaline"));
        assert!(preparation.contains("Carbon"));
        assert!(conditions.contains("4–8s"));

        let starter = db.reactions.find("inaprovaline").unwrap();
        assert!(preparation_line(&db, starter).contains("ChemMaster"));
        assert!(condition_line(starter).contains("instant"));

        let phlogiston = db.reactions.find("phlogiston").unwrap();
        assert!(condition_line(phlogiston).contains("detonates above 420.0K"));
    }

    #[test]
    fn the_known_profile_lists_body_crash_routes_and_world_behavior() {
        let (db, _) = book_fixture();
        let meth = db.reagents.get(db.reagent("methamphetamine"));
        let meth_lines = reagent_profile_lines(meth).join("\n");
        assert!(meth_lines.contains("Bodily effects"));
        assert!(meth_lines.contains("Aftereffects"));
        assert!(meth_lines.contains("Application routes"));

        let napalm = db.reagents.get(db.reagent("napalm"));
        let napalm_lines = reagent_profile_lines(napalm).join("\n");
        assert!(napalm_lines.contains("World behavior"));
        assert!(napalm_lines.contains("flammable"));
        assert!(napalm_lines.contains("slippery"));
    }

    #[test]
    fn every_crafted_profile_explicitly_covers_the_reference_book_audit_fields() {
        let (db, _) = book_fixture();
        for reaction in db.reactions.iter() {
            for product in reaction.product_ids() {
                let reagent = db.reagents.get(product);
                let lines = reagent_profile_lines(reagent).join("\n");
                for heading in [
                    "Bodily effects:",
                    "Overdose effects:",
                    "Aftereffects when cleared:",
                    "Application routes:",
                    "World behavior:",
                ] {
                    assert!(
                        lines.contains(heading),
                        "{} has no {heading} reference-book line",
                        reagent.key
                    );
                }
            }
        }
    }

    #[test]
    fn every_authored_recipe_reaches_the_visual_presentation_model() {
        let (db, _) = book_fixture();
        assert_eq!(
            db.reactions.recipe_count(),
            147,
            "update the visual audit when recipe breadth changes"
        );

        for reaction in db.reactions.iter() {
            let product = reaction
                .products
                .first()
                .map(|(id, _)| db.reagents.get(*id));
            let view = RecipePresentation::new(reaction, product);

            assert_eq!(
                view.input_count,
                reaction.reactants.len() + reaction.catalysts.len()
            );
            assert_eq!(view.catalyst_count, reaction.catalysts.len());
            assert_eq!(
                view.ph.is_some(),
                reaction.min_ph.is_some() || reaction.max_ph.is_some()
            );
            assert_eq!(view.minimum_purity.is_some(), reaction.min_purity.is_some());
            assert_eq!(view.overheat.is_some(), reaction.overheat_temp.is_some());
            assert!(!view.temperature.is_empty());
            assert!(!view.processing.is_empty());

            if let (Some(reagent), Some(profile)) = (product, view.profile.as_ref()) {
                assert_eq!(profile.ph, reagent.ph);
                assert_eq!(profile.controlled, reagent.controlled);
                assert_eq!(profile.explosive, reagent.explosive.is_some());
                assert_eq!(profile.bodily_effects, reagent.effects.len());
                assert_eq!(profile.targeted_purges, reagent.targeted_purges.len());
                assert_eq!(profile.overdose_effects, reagent.overdose_effects.len());
                assert_eq!(profile.critical_effects, reagent.critical_effects.len());
                assert_eq!(profile.after_effects, reagent.after_effects.len());
                assert_eq!(profile.world_effects, reagent.world_effects.len());
            }
        }
    }

    // -- the standing board's campaign notice ------------------------------

    fn campaign_at(reveal: Reveal) -> Campaign {
        let mut campaign = Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().reveal = reveal;
        campaign
    }

    #[test]
    fn the_board_says_nothing_while_the_antagonist_is_hidden() {
        // The board is a public notice. Before the station has worked anything
        // out, there is nothing public to post - and posting early would hand
        // the player the answer the whole arc is built around.
        assert!(arc_headline(
            &campaign_at(Reveal::Hidden),
            campaign_at(Reveal::Hidden).sole(),
            None
        )
        .is_none());
    }

    #[test]
    fn a_discovered_lead_is_posted_without_naming_the_antagonist() {
        let hidden = campaign_at(Reveal::Hidden);
        let headline =
            arc_headline_with_case(&hidden, hidden.sole(), None, Some("Clamp found.".into()))
                .expect("physical evidence is public");
        assert_eq!(headline.case_line.as_deref(), Some("Clamp found."));
        assert!(headline.name.is_none(), "a lead is not a name");
        assert!(!headline.cleanup_only);
    }

    #[test]
    fn a_suspected_antagonist_is_announced_without_being_named() {
        let headline = arc_headline(
            &campaign_at(Reveal::Suspected),
            campaign_at(Reveal::Suspected).sole(),
            None,
        )
        .expect("something is on the board once the station suspects");
        assert!(
            headline.name.is_none(),
            "suspecting something is not the same as knowing what it is"
        );
    }

    #[test]
    fn a_named_antagonist_is_named() {
        let headline = arc_headline(
            &campaign_at(Reveal::Named),
            campaign_at(Reveal::Named).sole(),
            None,
        )
        .expect("a named antagonist belongs on the board");
        assert_eq!(
            headline.name.as_deref(),
            Some("the Cult"),
            "with no script loaded it should still fall back to the short label"
        );
    }

    #[test]
    fn a_resolved_arc_is_always_safe_to_post() {
        // Even one that ended while still officially hidden: it is over, and
        // the board has to be able to say how it went.
        let mut lost = campaign_at(Reveal::Hidden);
        lost.sole_mut().outcome = Some(crate::arc::ArcOutcome::PlotSucceeded);

        let headline = arc_headline(&lost, lost.sole(), None).expect("a finished arc is public");
        assert_eq!(headline.resolved, Some(false));
        assert!(headline.name.is_some(), "there is nothing left to protect");
    }

    #[test]
    fn the_board_counts_the_counter_track() {
        let mut campaign = campaign_at(Reveal::Named);
        campaign.sole_mut().countered = vec![true, true, false, false];

        let headline = arc_headline(&campaign, campaign.sole(), None).unwrap();
        assert_eq!((headline.countered, headline.total), (2, 4));
    }

    #[test]
    fn old_cult_cleanup_remains_visible_without_naming_a_new_hidden_antagonist() {
        let script: crate::cult::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let mut campaign = campaign_at(Reveal::Hidden);
        campaign
            .sole_mut()
            .objectives
            .resize(script.guard_ward_index(0) + 1, false);
        campaign.sole_mut().objectives[0] = true;
        campaign.sole_mut().outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
        let arc = campaign.active[0].clone();
        campaign.cult_aftermath.advance(&arc, &script);
        campaign.cult_aftermath.sites[0].cleared = true;
        let mut next = Campaign::new(crate::arc::AntagId::Spy, crate::arc::Mode::Chemist, 4);
        next.cult_aftermath = campaign.cult_aftermath;
        let headline = arc_headline(&next, next.sole(), None).unwrap();
        assert!(headline.name.is_none());
        assert_eq!(headline.incidents, 0);
        assert_eq!(headline.cult_pending, 5);
        assert_eq!(headline.cult_spent, 5);
        assert!(headline.cleanup_only);
        assert_eq!(
            headline.cult_next.as_deref(),
            Some("Etched Medical wall panel")
        );
        for site in &mut next.cult_aftermath.sites {
            site.cleared = true;
        }
        assert!(arc_headline(&next, next.sole(), None).is_none());
    }

    fn spy_and_blob() -> Campaign {
        use crate::arc::{AntagId, CampaignId};
        let mut roster = Campaign::new(AntagId::Spy, crate::arc::Mode::Chemist, 0);
        let mut blob = roster.sole().clone();
        blob.id = CampaignId(2);
        blob.antag = AntagId::Blob;
        roster.active.push(blob);
        roster
    }

    #[test]
    fn the_board_posts_each_discovered_arc_and_hides_the_undiscovered_one() {
        use crate::arc::AntagId;
        let mut roster = spy_and_blob();
        roster.active_by_antag_mut(AntagId::Blob).unwrap().reveal = Reveal::Suspected;

        let notices = board_notices(&roster, None, &[]);
        assert_eq!(notices.len(), 1, "the hidden Spy posts nothing");
        assert!(notices[0].name.is_none() && notices[0].case_line.is_none());

        let notices = board_notices(&roster, None, &[(AntagId::Spy, "Clamp found.".into())]);
        let cases: Vec<_> = notices.iter().map(|n| n.case_line.as_deref()).collect();
        assert_eq!(
            cases,
            vec![Some("Clamp found."), None],
            "the Spy's lead goes on the Spy's notice only"
        );
    }

    #[test]
    fn two_hidden_arcs_share_one_cult_cleanup_notice() {
        let script: crate::cult::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let mut cult = campaign_at(Reveal::Hidden);
        cult.sole_mut()
            .objectives
            .resize(script.guard_ward_index(0) + 1, false);
        cult.sole_mut().outcome = Some(crate::arc::ArcOutcome::StoppedDirectly);
        let arc = cult.active[0].clone();
        cult.cult_aftermath.advance(&arc, &script);

        let mut roster = spy_and_blob();
        roster.cult_aftermath = cult.cult_aftermath;
        let notices = board_notices(&roster, None, &[]);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].cleanup_only);

        roster.active[1].reveal = Reveal::Named;
        let notices = board_notices(&roster, None, &[]);
        assert_eq!(notices.len(), 1, "the cleanup rides on the real notice");
        assert!(!notices[0].cleanup_only && notices[0].cult_sites > 0);
    }

    #[test]
    fn the_delivery_window_lists_who_is_waiting_and_offers_to_hear_them() {
        let mut app = App::new();
        design_preview::resources(&mut app);
        design_preview::prepare(&mut app, "delivery-window");
        app.update();
        let shown: Vec<String> = app
            .world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|text| text.0.clone())
            .collect();
        for line in [
            "Engineer Okafor",
            "Waiting to speak",
            "Grower Chen",
            "EMPTY",
        ] {
            assert!(shown.iter().any(|shown| shown == line), "missing {line:?}");
        }
        assert!(shown.iter().any(|line| line.contains("to treat poisoning")));
        assert_eq!(
            shown
                .iter()
                .filter(|line| *line == "AWAITING MATCH")
                .count(),
            2
        );
        // Only the visitor waiting at the hatch can be heard; the one already
        // holding an order is waiting for the delivery instead.
        let hear: Vec<u64> = app
            .world_mut()
            .query::<&PanelAction>()
            .iter(app.world())
            .filter_map(|action| match action {
                PanelAction::HearRequest(_, id) => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(hear, [3]);
    }
}
