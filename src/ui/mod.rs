//! Machine control panels.
//!
//! Panels are pure presentation. Every button carries a [`PanelAction`] which
//! one system turns into a message; nothing here mutates a solution.
//!
//! The whole panel is rebuilt whenever the state it shows changes, rather than
//! patching individual nodes. At this size that is far simpler to keep correct,
//! and it only happens on user action.

use std::collections::{HashSet, VecDeque};

use bevy::ecs::system::EntityCommands;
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
use crate::interaction::{
    leave_machine, Interactable, InteractionMode, LocalMachineVisit, MachinePanelAction,
    MachinePanelRequested,
};
use crate::knowledge::{
    product_name, reaction_categories, BuyHintRequested, Knowledge, RecipeDiscovered,
    UnlockAllRequested, UpgradeDispenserRequested, DISPENSE_PURITY, HINT_COST,
};
use crate::machines::{
    slotted_container, slotted_container_b, slotted_container_c, stored_in, AdjustPhRequested,
    AnalyzeRequested, Buffer, DispenseAmount, DispenseRequested,
    EjectRequested, EmptyRequested, GrindRequested, HplcReport, LoadRequested, Machine,
    MachineKind, MachineSlot, PackageRequested, PurifyRequested, SetHeaterPower,
    SetTargetTemperature, TakeRequested, Thermostat, LOCKER_CAPACITY, TEMPERATURE_MAX,
    TEMPERATURE_MIN,
};
use crate::orders::{Department, DevelopmentOrder, GlasswarePackId, Order, Shift, StationData};
use crate::player::LocalPlayer;
use crate::produce::{CropQuality, Produce, ProduceCatalog};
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
pub(crate) mod focus_card;
pub(crate) mod icons;
mod item_art;
use item_art::portrait;
pub(crate) use item_art::{stored_portrait, ItemArt, ItemPortraits};
mod supply_intake;
/// A department's identity colour, for its pages here and its signs in the lab.
pub(crate) use shop::accent as department_accent;
pub(crate) mod packager;
mod reference;
pub(crate) use reference::mentor::NewSoloCareer;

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

// Panel bodies and HUD pieces, one file each. Their items are `pub(super)`
// and glob-imported so this module and its siblings share one namespace.
mod analyzer;
mod beaker;
mod board;
mod carry_grid;
mod coop;
mod chemmaster;
mod delivery;
mod grinder;
mod hotbar;
mod hud_orders;
mod locker;
mod machine_access;
mod radio_feed;
mod reaction_chamber;
mod recipe_book;
use recipe_book::incident_page;
mod toasts;
mod vitals;
use analyzer::*;
pub(crate) use beaker::{beaker_preview_sized, instrument_preview, InstrumentGlass};
use beaker::*;
use board::*;
use carry_grid::*;
pub(crate) use carry_grid::{bench_inventory_footer, BenchInventoryPlugin};
use chemmaster::*;
use delivery::*;
use grinder::*;
pub(crate) use hotbar::Liquid;
use hotbar::*;
pub(crate) use hud_orders::spawn_order_queue;
use hud_orders::*;
use locker::*;
pub(crate) use radio_feed::RadioLogOpen;
use radio_feed::*;
use reaction_chamber::*;
use recipe_book::*;
pub use toasts::LastSignState;
use toasts::*;
pub(crate) use vitals::VitalsPanel;
use vitals::*;

use accesskit::Role;
use book::{ProfileCoverage, RecipePresentation};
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

/// Each workstation's identity colour: its panel frame, and the "Workstation"
/// chip in the book, so a recipe card's chip and the machine it names match.
pub(crate) fn machine_accent(kind: MachineKind) -> Color {
    match kind {
        MachineKind::ChemMaster5000 => Color::srgb(0.30, 0.78, 0.86),
        MachineKind::Packager => Color::srgb(0.66, 0.52, 0.96),
        MachineKind::ReactionChamber => Color::srgb(0.98, 0.54, 0.28),
        MachineKind::Grinder => Color::srgb(0.88, 0.74, 0.36),
        MachineKind::Analyzer => Color::srgb(0.30, 0.86, 0.58),
        MachineKind::DeliveryWindow => Color::srgb(0.96, 0.80, 0.36),
        MachineKind::StandingBoard => Color::srgb(0.40, 0.66, 0.98),
        MachineKind::Locker => Color::srgb(0.62, 0.70, 0.80),
        MachineKind::SupplyIntake => Color::srgb(0.38, 0.80, 0.69),
        MachineKind::SynthesisBench => Color::srgb(0.3, 0.8, 0.8),
        MachineKind::Mailbox => Color::srgb(0.90, 0.58, 0.38),
        MachineKind::GlasswareRack => Color::srgb(0.70, 0.86, 0.95),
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
pub(crate) const FONT_SIZE_LABEL: f32 = 14.0;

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
                reference::spawn_reminder,
                reference::waypoint::spawn,
            ),
        )
        .add_systems(
            Update,
            (
                (crew_directory::capture_state, handle_panel_clicks).chain(),
                drag_thermostat_slider,
                step_thermostat_slider,
                (button_feedback, reference::button_feedback),
                // Before `sync_panel`: it reads `BookmarkFlight` to decide
                // whether the screen a tab is turning into may draw yet, and a
                // frame-stale answer there shows the panel one frame early.
                (
                    bookmarks::click_bookmarks,
                    bookmarks::update_bookmark_keys,
                    bookmarks::animate_bookmarks,
                ),
                (
                    reference::mentor::update,
                    reference::guide::update.after(crate::recipe_focus::evaluate_local),
                    incident_page::update_selection,
                    sync_panel,
                    machine_access::disable_buttons,
                    restore_panel_scroll,
                    crew_directory::restore_state,
                    recipe_book::restore_focus,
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
                    packager::update_live_readouts,
                    update_reward_bars,
                    focus_card::patch,
                    reference::update_readouts,
                    reference::waypoint::update.after(reference::guide::update),
                    coop::update_markers,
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
                incident_page::announce,
                announce_accepting_toggle,
                (
                    announce_mailbox_full,
                    coop::announce_handoff,
                    show_toasts,
                    expire_toasts,
                )
                    .chain(),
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
        .add_systems(Startup, reference::load_fonts)
        .init_resource::<BookView>()
        .init_resource::<recipe_book::ManualScrolls>()
        .init_resource::<BookIconAssets>()
        .init_resource::<reference::Fonts>()
        .init_resource::<reference::Scrolls>()
        .init_resource::<reference::guide::Readout>()
        .init_resource::<TooltipState>()
        .init_resource::<packager::PackagingDraft>()
        .init_resource::<packager::AmountDraft>()
        .add_systems(
            Update,
            packager::type_label
                .before(crate::inspection::input)
                .before(crate::interaction::panel_input)
                .before(handle_panel_clicks)
                .run_if(in_state(AppState::Playing)),
        )
        .add_systems(
            Update,
            reference::type_search
                .before(crate::interaction::panel_input)
                .before(handle_panel_clicks)
                .run_if(in_state(AppState::Playing)),
        )
        .add_systems(OnExit(AppState::Playing), reference::reset)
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
    MachineAccess(MachinePanelAction),
    BatchPicker(Entity),
    SendAnalyzerBatch(Entity, Entity),
    DismissAnalyzerBatch(Entity),
    UseNextBeaker(Entity, Option<Entity>),
    SetAmount(Units),
    Dispense(ReagentId),
    ShowChemMasterTab(ChemMasterTab),
    SearchMastery,
    ClearMasterySearch,
    ToggleMasteryCategories,
    ShowMasteryCategory(Option<Category>),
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
    Package(ContainerKind),
    /// Open, or close again, the restock menu on one form's card.
    Restock(ContainerKind),
    /// Start typing how many empties the open restock menu orders.
    FocusRestockCount,
    FinishPackage,
    /// How much each package takes: one of the metered steps.
    PackageAmount(Units),
    /// Pour the packager's beaker into its vessel (`true`), or back.
    PackagerPour(bool),
    /// Fill, draw from or drain one stock tank at the open ChemMaster.
    Tank(Entity, crate::machines::tanks::TankOp),
    /// Send what is loaded in this department's supply intake.
    Donate(Department, u64),
    CancelDonation(Department, u64),
    /// Hear a visitor's request through the delivery window being worked.
    HearRequest(Entity, u64),
    FocusPackageLabel,
    /// Start typing a custom transfer amount - see [`packager::AmountDraft`].
    FocusAmount,
    PrintReport(u64),
    Analyze,
    /// Locally highlights a reagent in the loaded sample.
    SelectHplc(Entity, ReagentId),
    Purify(Entity, HplcReport),
    /// One of this kind and quality, or everything that fits.
    Grind(Option<Produce>),
    TogglePower,
    BuyHint(ReactionId),
    UpgradeDispenser,
    ShowCategory(BookSection),
    /// Focus an accepted order in the manual, or unfocus it if it already is.
    /// Work toward a recorded recipe - see [`crate::recipe_focus`].
    GuideRecipeBatch(ReactionId, Units),
    ClearRecipeFocus,
    /// Stay on one step of the focused chain instead of following missing
    /// prerequisites.
    PinFocusStep(ReactionId),
    ResumeFocusStep,
    OpenNotebook,
    OpenManualOrders,
    OpenNotebookGuide,
    StartMentor,
    DismissMentor,
    CloseNotebook,
    NotebookTab(reference::Tab),
    NotebookDetails,
    NotebookOrders,
    NotebookOrder(reference::guide::OrderKey),
    NotebookAlternatives,
    ViewManualRecipe(ReactionId, Option<reference::guide::Method>),
    GuideOrder(reference::guide::OrderGoal),
    ContinueNotebookRecipe,
    ToggleNotebookReminder,
    SearchNotebook,
    ClearNotebookSearch,
    SearchManual,
    ClearManualSearch,
    ShowManualPicker(ManualPicker),
    SetManualBatch(ReactionId, Option<Units>),
    ToggleManualDetails(ReactionId, ManualDetails),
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
    OpenManualExperiment(ReactionId),
    OpenManualPrerequisite(ReactionId, ReactionId),
    OpenStockRecipe(ReactionId, crate::orders::Remedy),
    OpenIncident(crate::arc::CampaignId),
    OpenIncidentRecipe(crate::arc::CampaignId, ReactionId, Option<Units>),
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
    ToggleRailCategories,
    /// The rail's way into the full manual. The same toggle as the book key,
    /// so the machine claim survives and closing the book returns here.
    OpenBook,
    /// A supply box's way into the manual, showing only what that box takes;
    /// `None` shows everything again.
    ShowDepartmentStock(Option<Department>, Option<crate::orders::Remedy>),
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
    Stock,
    Backpack,
    Incidents,
}

impl BookTab {
    const ALL: [Self; 4] = [Self::Recipes, Self::Stock, Self::Backpack, Self::Incidents];

    fn label(self) -> &'static str {
        match self {
            Self::Recipes => "Recipes",
            Self::Stock => "Department Stock",
            Self::Backpack => "Backpack",
            Self::Incidents => "Incidents",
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
            Self::All => "All statuses",
            Self::Recorded => "Recorded",
            Self::Ready => "Ready to study",
            Self::Frontier => "Needs a prerequisite",
            Self::Locked => "Locked",
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Self::All => "All recipes in this category.",
            Self::Recorded => "Recipes you have recorded.",
            Self::Ready => "You can obtain every ingredient with your recorded recipes.",
            Self::Frontier => "Missing ingredient recipes can be discovered now.",
            Self::Locked => "Requires ingredients from further recipe discoveries.",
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
            Self::Recorded => "Recorded",
            Self::Ready => "Ready to study",
            Self::Frontier => "Needs a prerequisite",
            Self::Locked => "Locked",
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

    fn explanation(self) -> &'static str {
        match self {
            Self::Recorded => "Formula, preparation and effects recorded.",
            Self::Ready => "You can obtain every ingredient.",
            Self::Frontier => "Discover the missing ingredient recipes first.",
            Self::Locked => "Requires ingredients from further recipe discoveries.",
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

    fn name(self) -> &'static str {
        match self {
            Self::All => "All recipes",
            Self::Heading(Category::Trauma) => "Physical injuries",
            Self::Heading(Category::Antitoxins) => "Poisoning treatments",
            Self::Heading(Category::Airloss) => "Breathing and stabilization",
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
}

/// An accepted order, as the manual's order strip shows it.
struct BookOrder {
    entity: Entity,
    sequence: u64,
    label: String,
    wanted: crate::orders::Wanted,
    /// How much was asked for, so a recipe can be shown at that size.
    amount: Units,
    minimum_purity: f32,
    /// What a clean delivery of a potency-1 medicine would move standing by
    /// right now. Falls as the requester waits, so it is in the panel
    /// signature: the glow recolours when a tier is lost.
    success_base: i32,
}

impl BookOrder {
    fn mastered_match(&self, db: &ChemDb, knowledge: &Knowledge, product: ReagentId) -> bool {
        if knowledge.dispense_purity() < self.minimum_purity
            || !self.wanted.accepts(db, product)
            || !knowledge.is_mastered_product(db, product)
        {
            return false;
        }
        match self.wanted {
            crate::orders::Wanted::Remedy(remedy) => remedy.ph_ok(db.reagents.get(product).ph),
            _ => true,
        }
    }

    fn recipe_goal(
        &self,
        db: &ChemDb,
        reaction: &chem_sim::Reaction,
    ) -> Option<reference::guide::OrderGoal> {
        let product = reaction.product_ids().next()?;
        self.wanted
            .accepts(db, product)
            .then_some(reference::guide::OrderGoal {
                key: reference::guide::OrderKey {
                    entity: self.entity,
                    sequence: self.sequence,
                },
                method: reference::guide::Method::Recipe(reaction.id, product),
                amount: self.amount,
            })
    }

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
    orders: Query<(Entity, &CrewMember, &Order, &crate::order_intake::AcceptedOrder)>,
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
    let focused_order = book.matching_order(|key| {
        orders.get(key.entity).is_ok_and(|(_, _, _, accepted)| accepted.sequence == key.sequence)
    });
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
                let focused = focused_order
                    .and_then(|focus| accepted.iter().find(|(entity, ..)| *entity == focus));
                let (_, member, order, _) = focused
                    .or_else(|| {
                        accepted.iter().find(|(_, _, order, _)| {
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
pub(crate) struct BookView {
    tab: BookTab,
    incident: Option<crate::arc::CampaignId>,
    returning_to_incident: bool,
    /// The slot a chemist has picked up from, waiting for somewhere to put it.
    /// Click-to-select then click-to-place rather than drag-and-drop: it is
    /// less code, and it works on a controller without a cursor.
    pub(crate) held_slot: Option<CarrySlot>,
    batch_picker: Option<Entity>,
    category: BookSection,
    /// The accepted order the chemist is working toward, by the crew member
    /// carrying it. Every method that would satisfy it glows. Stale once that
    /// order is gone, which reads as nothing focused.
    focused_order: Option<Entity>,
    filter: BookFilter,
    manual: recipe_book::ManualState,
    manual_focus: Option<ManualFocus>,
    stock_department: Option<Department>,
    stock_class: Option<crate::orders::Remedy>,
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
    rail_categories_open: bool,
    chemmaster: ChemMasterView,
    /// What the chemist is working toward. Kept apart from every browsing
    /// field above: paging, filtering or opening another recipe never moves
    /// it, only the focus controls do.
    pub(crate) recipe_focus: crate::recipe_focus::RecipeFocus,
    manual_guide_amount: Option<(ReactionId, Units)>,
    notebook: reference::State,
}

impl BookView {
    pub(crate) fn show_department_stock(
        &mut self,
        department: Option<Department>,
        class: Option<crate::orders::Remedy>,
    ) {
        self.tab = BookTab::Stock;
        self.stock_department = department;
        self.stock_class = class;
        self.reset_manual_detail();
        self.manual.origins.clear();
        self.manual.searching = false;
        self.manual.picker = None;
        self.notebook.drawer = None;
        self.notebook.searching = false;
    }

    pub(crate) fn active_recipe_focus(&self) -> crate::recipe_focus::RecipeFocus {
        let Some(restock) = self.notebook.mentor.restock() else {
            return self.recipe_focus;
        };
        crate::recipe_focus::RecipeFocus { root: Some(restock.recipe), pinned: None }
    }

    pub(crate) fn focus_batch(&self, db: &ChemDb) -> Option<(ReagentId, Units)> {
        if let Some(restock) = self.notebook.mentor.restock() {
            return Some(restock.batch());
        }
        let root = self.recipe_focus.root?;
        if let Some(goal) = self.notebook.goal.filter(|goal| goal.method.reaction() == Some(root)) {
            return Some((goal.method.product()?, goal.amount));
        }
        let recipe = db.reactions.get(root);
        let amount = self
            .manual_guide_amount
            .filter(|(reaction, _)| *reaction == root)
            .map_or_else(
                || self.manual.batch_amount(root, None),
                |(_, amount)| amount,
            );
        Some((recipe.product_ids().next()?, amount))
    }

    pub(crate) fn recipe_search(&self) -> Option<(crate::local_input::text_entry::Target, &str)> {
        use crate::local_input::text_entry::Target;
        if let Some(machine) = self.chemmaster.editing {
            Some((Target::MasterySearch(machine), &self.chemmaster.search))
        } else if self.notebook.searching {
            Some((Target::NotebookSearch, &self.notebook.search))
        } else {
            self.manual
                .searching
                .then_some((Target::ManualSearch, &self.manual.search))
        }
    }

    pub(crate) fn close_mastery_categories(&mut self, mode: InteractionMode) -> bool {
        matches!(mode, InteractionMode::UsingMachine(_))
            && std::mem::take(&mut self.chemmaster.categories_open)
    }

    pub(crate) fn dismiss_reference(&mut self, mode: InteractionMode) -> bool {
        if !self.reference_open(mode) {
            return false;
        }
        self.notebook.drawer = None;
        self.notebook.searching = false;
        if matches!(mode, InteractionMode::ReadingBook(_))
            && self.notebook.tab == reference::Tab::Guide
        {
            self.manual_focus = self.open_recipe.map(ManualFocus::Guide);
        }
        true
    }

    pub(crate) fn reference_open(&self, mode: InteractionMode) -> bool {
        self.notebook.drawer == Some(mode)
    }

    pub(crate) fn guide_active(&self) -> bool {
        self.notebook.goal.is_some()
            || self.active_recipe_focus().root.is_some()
            || self.notebook.mentor.instruction().is_some()
    }

    pub(crate) fn open_guide_in_book(&mut self, mode: InteractionMode) {
        let mentor = self.notebook.mentor.offered() || self.notebook.mentor.instruction().is_some();
        let walking_guide = mode == InteractionMode::ReadingBook(None) && self.guide_active();
        if matches!(mode, InteractionMode::ReadingBook(_))
            && (mentor || walking_guide)
        {
            self.notebook.tab = reference::Tab::Guide;
            self.notebook.drawer = Some(mode);
        }
    }

    fn matching_order(&self, still_open: impl FnOnce(reference::guide::OrderKey) -> bool) -> Option<Entity> {
        match self.notebook.goal.map(|goal| goal.key).or(self.notebook.order) {
            Some(key) => still_open(key).then_some(key.entity),
            None => self.focused_order,
        }
    }
}

/// The analyzer band this player has highlighted.
///
/// Selection is presentation state, like the open page of the research book:
/// it is neither saved nor replicated. The separation result itself remains
/// authoritative and replicated through [`HplcReport`].
#[derive(Resource, Default)]
struct HplcView {
    selected: Option<(Entity, ReagentId)>,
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
    packaging: Res<'w, packager::PackagingDraft>,
    amount: Res<'w, packager::AmountDraft>,
    packager_scroll: Query<'w, 's, (&'static packager::ScrollArea, &'static ScrollPosition)>,
    reports: Query<'w, 's, &'static crate::analysis_reports::AnalyzerSnapshot>,
    accounts: Query<'w, 's, &'static crate::player::PlayerAccount>,
    teammates:
        Query<'w, 's, (Entity, &'static crate::player::PlayerAccount), With<crate::player::Player>>,
    handoffs: Query<'w, 's, &'static crate::coop_signals::AnalyzerHandoff>,
    recent_move: Option<Res<'w, crate::coop_signals::RecentContainerMove>>,
    handoff_result: Option<Res<'w, crate::coop_signals::HandoffResult>>,
    fills: Query<'w, 's, (), With<crate::machines::Filling>>,
    report_outputs: Query<'w, 's, &'static crate::analysis_reports::ReportOutput>,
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
        (Entity, &'static CrewMember, &'static Order, &'static crate::order_intake::AcceptedOrder),
        With<crate::order_intake::AcceptedOrder>,
    >,
    focus: Option<Res<'w, crate::recipe_focus::FocusEvaluation>>,
    tanks: Query<'w, 's, (Entity, &'static crate::machines::tanks::StockTank)>,
    notebook_fonts: Option<Res<'w, reference::Fonts>>,
    notebook_scrolls: Option<ResMut<'w, reference::Scrolls>>,
    notebook_panes: Query<'w, 's, &'static ScrollPosition, With<reference::NotebookScroll>>,
    manual_scrolls: Option<ResMut<'w, ManualScrolls>>,
    manual_panes: Query<'w, 's, (&'static ManualPane, &'static ScrollPosition)>,
    guide: Option<Res<'w, reference::guide::Readout>>,
    cameras: Query<'w, 's, &'static Camera>,
    ui_scale: Option<Res<'w, UiScale>>,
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
    access: Option<machine_access::PanelStatus>,
    batch: coop::BatchPanel,
    recent_move: Option<String>,
    filling: bool,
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
    /// A delivery window's second tray. `None` for every other machine,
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
    /// The open packager's stock: a count changing redraws its form buttons.
    stock: Option<crate::machines::ContainerStock>,
    /// Every stock tank, in bay order: the ChemMaster lists them and the
    /// shop counts them.
    tanks: Vec<(Entity, Vec<(ReagentId, Units)>, (i16, i16))>,
    packaging: packager::PackagingDraft,
    amount_draft: packager::AmountDraft,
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
    book_orders: Vec<(Entity, u64, String, i32, f32)>,
    book_focus: Option<Entity>,
    /// Which half of the manual is open, and which slot is picked up inside
    /// the backpack half. Same rationale as `book_category`.
    book_tab: BookTab,
    incident_shelf: incident_page::Shelf,
    book_stock: (Option<Department>, Option<crate::orders::Remedy>),
    book_held_slot: Option<CarrySlot>,
    /// What the local chemist is carrying, already rendered to the lines the
    /// backpack draws. The finished strings rather than the entity ids, for
    /// the same reason `stored` is: a beaker's *contents* change while it sits
    /// in your pack, and the ids alone would not notice. **Without this the
    /// panel never redraws after a move** - the move is applied by the
    /// authority a frame later, so nothing else in this signature has changed
    /// by the time the click is handled.
    carried: Vec<(CarrySlot, StoredItem)>,
    /// What is loaded in the open supply intake, and whether it is sealed.
    donation_box: Option<supply_intake::DonationBox>,
    /// Who is at the delivery window being worked.
    window_visitors: Vec<WindowVisitor>,
    /// The mailbox's fill and who is on the way to it, for the window and the
    /// mailbox itself.
    deliveries: Deliveries,
    book_filter: BookFilter,
    book_page: usize,
    manual: ManualState,
    manual_compact: bool,
    /// The recipe whose tree screen is open, if any - same rationale as
    /// `book_category`: opening or closing it changes what the panel shows.
    book_recipe: Option<ReactionId>,
    book_tree_open: Vec<u64>,
    /// The recipe propped up on the machine reference rail, and the heading it
    /// is browsing. Same rationale again: both change what the panel shows.
    rail_recipe: Option<ReactionId>,
    rail_category: Option<Category>,
    rail_categories_open: bool,
    notebook: reference::State,
    notebook_orders: Vec<reference::guide::OrderPage>,
    notebook_advice: Option<reference::guide::Advice>,
    notebook_phase: Option<reference::guide::Phase>,
    notebook_wide: bool,
    manual_guide_amount: Option<(ReactionId, Units)>,
    /// The focused recipe, the step being guided and any unrecorded recipe it
    /// waits on: these change the focus card's layout. Its amounts and status
    /// are patched in place by `recipe_focus::patch_card`, so a reading
    /// moving never rebuilds the panel under a typed amount or a scroll.
    recipe_focus: (Option<ReactionId>, Option<ReactionId>, Option<ReactionId>),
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
    mastery: crate::knowledge::mastery::Mastery,
    chemmaster: ChemMasterView,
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
    /// Includes the current scan's validity and the exact quoted yield.
    analyzer: Option<AnalyzerReadout>,
}

impl Default for PanelSignature {
    fn default() -> Self {
        PanelSignature {
            access: None,
            batch: Default::default(),
            recent_move: None,
            filling: false,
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
            stored: Vec::new(),
            reacting: false,
            reacting_b: false,
            reacting_c: false,
            stock: None,
            tanks: Vec::new(),
            packaging: default(),
            amount_draft: default(),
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
            incident_shelf: default(),
            book_stock: (None, None),
            book_held_slot: None,
            carried: Vec::new(),
            donation_box: None,
            window_visitors: Vec::new(),
            deliveries: Deliveries::default(),
            book_filter: BookFilter::All,
            book_page: 0,
            manual: default(),
            manual_compact: false,
            book_recipe: None,
            book_tree_open: Vec::new(),
            rail_recipe: None,
            rail_category: None,
            rail_categories_open: false,
            notebook: reference::State::default(),
            notebook_orders: Vec::new(),
            notebook_advice: None,
            notebook_phase: None,
            notebook_wide: false,
            manual_guide_amount: None,
            recipe_focus: (None, None, None),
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
            mastery: crate::knowledge::mastery::Mastery::default(),
            chemmaster: ChemMasterView::default(),
            dispenser_tier: u32::MAX,
            arcs: Vec::new(),
            temperature: Some(i32::MAX),
            powered: true,
            analyzer: None,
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
    incident_guide: Option<crate::arc::CampaignId>,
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
    let incident_guide = roster.incident_guide(campaign).map(|_| campaign.id);
    // A physical ritual anchor is already evidence in the chemist's own lab.
    // It may not identify the Cult by name yet, but hiding the case file after
    // the player has seen it would make the new investigation unreadable.
    if campaign.reveal == Reveal::Hidden
        && campaign.outcome.is_none()
        && campaign.objectives.is_empty()
        && campaign.exposed.is_empty()
        && roster.cult_aftermath.pending() == 0
        && case_line.is_none()
        && incident_guide.is_none()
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
            && case_line.is_none()
            && incident_guide.is_none(),
        case_line,
        incident_guide,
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
                .map(|(_, line)| line.clone())
                .or_else(|| {
                    let incident = arc.incident.as_ref()?;
                    (arc.antag == crate::arc::AntagId::Blob).then(|| {
                        format!("{} Latest report near {}.", incident.clue, incident.place)
                    })
                });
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
/// dial, a buffer or a thermostat, and the panel body decides what to do with the
/// ones its machine happens to carry.
type MachineParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static Machine,
        Option<&'static DispenseAmount>,
        Option<&'static Buffer>,
        Option<&'static Thermostat>,
        Option<&'static crate::machines::ContainerStock>,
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
    /// A supply intake's lock, and whose box it is.
    sealed: Query<'w, 's, &'static crate::machines::DonationSealed>,
    donation_reviews: Query<'w, 's, &'static crate::utility_ai::DonationReview>,
    donation_slots: Query<'w, 's, &'static crate::machines::DonationSlot>,
    intake_departments: Query<'w, 's, &'static crate::machines::IntakeDepartment>,
    /// The crosshair label every pickable thing already carries. Reading the
    /// name from here rather than matching on the item's type is what lets a
    /// locker list something this module has never heard of.
    labels: Query<'w, 's, &'static Interactable>,
    portraits: ItemPortraits<'w, 's>,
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
    /// The same portrait used by the item's shop listing.
    art: ItemArt,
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

/// An item's full name, where there is room for it: a shelf line, the pack
/// wheel's readout. A shelf of identical beakers is exactly what labelling is
/// for, so what is written on one wins over its kind.
pub(crate) fn item_name(
    container: Option<&Container>,
    interactable: Option<&Interactable>,
    label: Option<&crate::labels::Label>,
) -> String {
    match (label, container, interactable) {
        (Some(marked), _, _) if !marked.0.trim().is_empty() => format!("\"{}\"", marked.0),
        (_, Some(container), _) => container.kind.label().to_string(),
        (_, None, Some(interactable)) => interactable.label.clone(),
        _ => "Item".to_string(),
    }
}

/// Names one item the way a shelf or a backpack lists it.
///
/// Shared by both because they ask the identical question and a beaker on a
/// shelf and a beaker in a pack should never read differently.
fn describe_item(item: Entity, view: &StorageView, containers: &SlotContents) -> StoredItem {
    let entry = containers.get(item).ok();
    let container = entry.map(|(container, _)| container);
    let name = item_name(
        container,
        view.labels.get(item).ok(),
        view.written.get(item).ok(),
    );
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
        art: ItemArt::of(container, view.portraits.get(item).unwrap_or_default()),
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
    // The next beaker on a Packager or the second delivery tray.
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
    let local_actor = storage.local.iter().next();
    let access = machine_parts
        .filter(|(machine, ..)| machine.kind.has_shared_panel())
        .zip(local_actor)
        .map(|((machine, ..), actor)| {
            machine_access::PanelStatus::read(machine, actor, &views.accounts)
        });
    let filling = open_machine.is_some_and(|machine| views.fills.contains(machine));
    let analyzer_report = open_machine
        .and_then(|machine| views.reports.get(machine).ok())
        .filter(|snapshot| loaded_entity == Some(snapshot.item))
        .map(|snapshot| &snapshot.report);
    let analyzer = machine_parts
        .filter(|(machine, ..)| machine.kind == MachineKind::Analyzer)
        .map(|(_, _, _, _, _, last_pass)| {
            let selection = views.hplc.selected
                .filter(|(item, _)| Some(*item) == loaded_entity)
                .map(|(_, reagent)| reagent);
            AnalyzerReadout::new(
                &db,
                loaded,
                analyzer_report,
                selection,
                last_pass.copied(),
                views.report_outputs.iter().any(|output| Some(output.0) == open_machine),
            )
        });

    // Built before the signature so both the comparison and the panel body can
    // read it - the signature itself is moved into `previous` on the way past.
    let mut arcs = campaign.as_deref().map_or_else(Vec::new, |roster| {
        board_notices(
            roster,
            arc_script.as_deref().map(|s| &s.0),
            &board.case_lines(),
        )
    });
    let incident_shelf = if matches!(mode, InteractionMode::ReadingBook(_)) {
        incident_page::Shelf::new(campaign.as_deref(), &views.book)
    } else {
        incident_page::Shelf::default()
    };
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
            if matches!(
                machine.kind,
                MachineKind::Locker | MachineKind::Mailbox | MachineKind::Grinder
            ) =>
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
    let show_batch = open_machine.is_some()
        || (matches!(mode, InteractionMode::ReadingBook(_)) && views.book.tab == BookTab::Backpack);
    let batch = if let Some(actor) = local_actor.filter(|_| show_batch) {
        let item = if let Some(selected) = views.book.held_slot {
            carried.iter().find(|(slot, item)| *slot == selected && matches!(item.art, ItemArt::Container(kind) if crate::coop_signals::can_handoff(kind))).map(|(_, item)| item.item)
        } else {
            loaded_entity.filter(|_| {
                loaded.is_some_and(|container| crate::coop_signals::can_handoff(container.kind))
            })
        };
        let mut teammates = Vec::new();
        if item.is_some() {
            teammates.extend(
                views
                    .teammates
                    .iter()
                    .filter(|(peer, _)| *peer != actor)
                    .map(|(peer, account)| (peer, crate::player::display_name(account.0))),
            );
            teammates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        }
        coop::BatchPanel {
            item,
            picker: views.book.batch_picker,
            teammates,
            received: views.handoffs.get(actor).ok().copied(),
            result: views
                .handoff_result
                .as_ref()
                .and_then(|notice| notice.0)
                .map(|(result, _)| result),
        }
    } else {
        coop::BatchPanel::default()
    };
    let recent_move = views
        .recent_move
        .as_ref()
        .and_then(|moves| moves.0)
        .zip(local_actor)
        .filter(|((notice, _), _)| Some(notice.station) == open_machine)
        .map(|((notice, _), actor)| coop::container_move_text(notice, actor, &views.accounts));

    // Only while the manual is open, like `carried` above.
    let book_orders: Vec<BookOrder> = match mode {
        InteractionMode::ReadingBook(_) | InteractionMode::UsingMachine(_) => {
            let mut orders: Vec<_> = views
                .accepted
                .iter()
                .map(|(entity, member, order, accepted)| BookOrder {
                    entity,
                    sequence: accepted.sequence,
                    label: format!(
                        "{}: {}",
                        member.name,
                        crate::order_intake::requirements(order, &db)
                    ),
                    wanted: crate::orders::wanted_for(order, crate::orders::OrderKind::Normal, &db),
                    amount: order.amount,
                    minimum_purity: order.minimum_purity,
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
        (Some(intake), Some((machine, ..))) if machine.kind == MachineKind::SupplyIntake => {
            Some(supply_intake::DonationBox::read(intake, &storage, &containers))
        }
        _ => None,
    };
    let window_visitors = match (open_machine, machine_parts) {
        (Some(window), Some((machine, ..))) if machine.kind == MachineKind::DeliveryWindow => {
            window_visitors(window, &storage, &db)
        }
        _ => Vec::new(),
    };

    let mut tanks: Vec<(u8, Entity, &Container)> = views
        .tanks
        .iter()
        .filter_map(|(entity, tank)| {
            containers
                .get(entity)
                .ok()
                .map(|(container, _)| (tank.bay, entity, container))
        })
        .collect();
    tanks.sort_by_key(|(bay, ..)| *bay);
    let tanks: Vec<(Entity, &Container)> = tanks.into_iter().map(|(_, e, c)| (e, c)).collect();

    let focus = views.focus.as_deref().and_then(|focus| focus.0.as_ref());
    let focused_order = views.book.matching_order(|key| {
        views.accepted.get(key.entity).is_ok_and(|(_, _, _, accepted)| accepted.sequence == key.sequence)
    });
    let order =
        focused_order.and_then(|entity| book_orders.iter().find(|order| order.entity == entity));
    let default_guide = reference::guide::Readout::default();
    let guide = views.guide.as_deref().unwrap_or(&default_guide);
    let viewport = views.cameras.iter().filter(|camera| camera.is_active)
        .find_map(Camera::logical_viewport_size).unwrap_or(Vec2::new(1280.0, 800.0));
    let scale = views.ui_scale.as_deref().map_or(1.0, |scale| scale.0);
    let wide = reference::can_dock(viewport, scale);
    let compact = recipe_book::compact_manual(viewport, scale);
    let drawer = views.book.notebook.drawer == Some(mode);
    let rail = !drawer && machine_parts.is_some_and(|(machine, ..)| reference::is_docked(machine.kind, wide));
    let signature = PanelSignature {
        access: access.clone(),
        batch: batch.clone(),
        recent_move: recent_move.clone(),
        filling,
        packaging: views.packaging.clone(),
        amount_draft: views.amount.clone(),
        // No temperature: drift rebuilt the whole panel every few frames and
        // threw away the scroll. `packager::update_live_readouts` patches it.
        buffer_metrics: machine_parts
            .and_then(|(_, _, b, ..)| b)
            .map(|b| panel_quality(&b.0)),
        security_text: board
            .security
            .as_deref()
            .map_or(String::new(), |s| s.text.clone()),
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
            .and_then(|(_, _, buffer, _, _, _)| buffer)
            .map(|buffer| buffer.0.iter().collect())
            .unwrap_or_default(),
        stored: stored.clone(),
        reacting,
        reacting_b,
        reacting_c,
        stock: machine_parts
            .and_then(|(_, _, _, _, stock, _)| stock)
            .cloned(),
        tanks: tanks
            .iter()
            .map(|(entity, container)| {
                (
                    *entity,
                    container.solution.iter().collect(),
                    panel_quality(&container.solution),
                )
            })
            .collect(),
        amount: machine_parts
            .and_then(|(_, amount, _, _, _, _)| amount)
            .map(|a| a.0),
        disabled_seconds: machine_parts
            .map(|(machine, ..)| machine.disabled_for.ceil().max(0.0) as u16)
            .unwrap_or(0),
        known_recipes: knowledge.known_count(),
        career_stage,
        book_category: views.book.category,
        book_orders: book_orders
            .iter()
            .map(|order| {
                (
                    order.entity,
                    order.sequence,
                    order.label.clone(),
                    order.success_base,
                    order.minimum_purity,
                )
            })
            .collect(),
        book_focus: focused_order,
        book_tab: views.book.tab,
        incident_shelf: incident_shelf.clone(),
        book_stock: (views.book.stock_department, views.book.stock_class),
        book_held_slot: views.book.held_slot,
        carried: carried.clone(),
        donation_box: donation_box.clone(),
        window_visitors: window_visitors.clone(),
        deliveries: deliveries.clone(),
        book_filter: views.book.filter,
        book_page: views.book.page,
        manual: views.book.manual.clone(),
        manual_compact: compact,
        book_recipe: views.book.open_recipe,
        book_tree_open: views.book.tree_open.clone(),
        rail_recipe: views.book.rail_recipe,
        rail_category: views.book.rail_category,
        rail_categories_open: views.book.rail_categories_open,
        notebook: views.book.notebook.clone(),
        notebook_orders: guide.orders.clone(),
        notebook_advice: guide.advice.clone(),
        notebook_phase: guide.phase(),
        notebook_wide: wide,
        manual_guide_amount: views.book.manual_guide_amount,
        recipe_focus: (
            views.book.active_recipe_focus().root,
            focus.map(crate::recipe_focus::Evaluation::step),
            focus.and_then(|evaluation| evaluation.unknown),
        ),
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
        social_conditions: if matches!(mode, InteractionMode::Social { .. }) {
            board.station_snapshot(board.social_view.department)
        } else if matches!(mode, InteractionMode::ReadingBook(_))
            && views.book.tab == BookTab::Stock
        {
            board.station_snapshot(views.book.stock_department.unwrap_or(Department::Medical))
        } else if let Some(donation) = &donation_box {
            board.station_snapshot(donation.department)
        } else {
            StationStatusSnapshot::default()
        },
        department_orders: department_orders.clone(),
        radio_sequence: board.radio.entries.back().map(|entry| entry.sequence),
        board: stage.clone(),
        research_points: knowledge.research_points,
        mastery: knowledge.mastery.clone(),
        chemmaster: views.book.chemmaster.clone(),
        dispenser_tier: knowledge.dispenser_tier(),
        arcs: arcs.clone(),
        // Only tracked while a chamber panel is open, so no other machine pays
        // for the extra comparison.
        temperature: machine_parts
            .filter(|(machine, ..)| machine.kind == MachineKind::ReactionChamber)
            .and(loaded)
            .map(|container| panel_temperature(container.solution.temperature)),
        powered: machine_parts
            .and_then(|(_, _, _, thermostat, _, _)| thermostat)
            .is_some_and(|thermostat| thermostat.powered),
        analyzer,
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
    // Loading a vessel, picking a recipe on the bench reference or opening its
    // picker keeps every list where the player left it: the manifold jumping
    // back to the top on a click is what made the panels feel unstable. The
    // rail builds the same panes either way (`reference::rail`), so offsets
    // still land on the pane they came from.
    let same_view = previous.0.mode == signature.mode
        && previous.0.book_category == signature.book_category
        && previous.0.book_tab == signature.book_tab
        && previous.0.book_stock == signature.book_stock
        && previous.0.book_held_slot == signature.book_held_slot
        && previous.0.book_filter == signature.book_filter
        && previous.0.book_page == signature.book_page
        && previous.0.book_recipe == signature.book_recipe
        && previous.0.chemmaster.tab == signature.chemmaster.tab
        && previous.0.chemmaster.search == signature.chemmaster.search
        && previous.0.chemmaster.category == signature.chemmaster.category
        && (signature.chemmaster.tab != ChemMasterTab::Mastery
            || !machine_parts
                .is_some_and(|(machine, ..)| machine.kind == MachineKind::ChemMaster5000)
            || previous.0.book_focus == signature.book_focus)
        && previous.0.social_view.department == signature.social_view.department
        && previous.0.social_view.compact == signature.social_view.compact
        && previous.0.shop_tab == signature.shop_tab
        && (analyzer.is_none() || previous.0.container == signature.container);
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
    let fallback_fonts = reference::Fonts::default();
    let fonts = views.notebook_fonts.as_deref().unwrap_or(&fallback_fonts);
    let mut fallback_manual_scrolls = ManualScrolls::default();
    let manual_scrolls = views
        .manual_scrolls
        .as_deref_mut()
        .unwrap_or(&mut fallback_manual_scrolls);
    for (key, position) in &views.manual_panes {
        manual_scrolls.remember(key, position);
    }
    let notebook_scroll = views.notebook_scrolls.as_deref_mut().map_or(0.0, |scrolls| {
        if let Some(pane) = views.notebook_panes.iter().next() {
            scrolls.remember(pane.y);
        }
        scrolls.open((rail || drawer).then(|| views.book.notebook.page(&views.book, focus)))
    });
    let book_key = crate::local_input::presentation::binding_label(
        "{book}",
        views.settings.as_deref().map_or(KeyCode::KeyB, |settings| settings.bindings.book),
        views.instructions.as_deref(),
    );
    let notebook_accent = mode.claimed_machine()
        .and_then(|entity| machines.get(entity).ok())
        .map_or(BOOK_ACCENT, |(machine, ..)| machine_accent(machine.kind));
    let notebook = reference::Notebook {
        db: &db,
        knowledge: &knowledge,
        book: &views.book,
        order,
        fonts,
        icons: &views.icons,
        readout: guide,
        focus,
        book_key: &book_key,
        scroll: notebook_scroll,
        accent: notebook_accent,
    };
    if drawer {
        notebook.drawer(&mut commands, matches!(mode, InteractionMode::ReadingBook(_)));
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
            &views.icons,
            entrance,
            &carried,
            &batch,
            &book_orders,
            focused_order,
            &board.station_snapshot(views.book.stock_department.unwrap_or(Department::Medical)),
            fonts,
            manual_scrolls,
            compact,
            &incident_shelf,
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
    let Some((machine, amount, buffer, thermostat, stock, _)) = machine_parts
    else {
        return;
    };

    if machine.kind == MachineKind::SynthesisBench {
        return;
    }
    // The packager docks just above the hotbar at its own height, leaving the
    // machine itself in view above it.
    let docked = machine.kind == MachineKind::Packager;

    commands
        .spawn((
            // Full-screen flex wrapper so the panel stays centred at any
            // resolution without hardcoded offsets.
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: if docked {
                    AlignItems::FlexEnd
                } else {
                    AlignItems::Center
                },
                // Clears the hotbar: 18 off the floor plus an 84 slot,
                // padding and border.
                padding: UiRect::bottom(px(if docked { 124 } else { 0 })),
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
                    // Fixed, not content-sized: a panel that grew and shrank
                    // with its text re-centred on every change, so every
                    // button in it jumped. The body scrolls instead. The
                    // docked packager too: content-sized, its top edge rose
                    // the moment the vessel held anything.
                    height: if docked {
                        px(680)
                    } else if analyzer.is_some() && loaded.is_none() {
                        px(282)
                    } else if machine.kind == MachineKind::Grinder {
                        // The hopper and beaker are one fixed line; at 90% the
                        // panel was two-thirds empty.
                        px(486)
                    } else if machine.kind == MachineKind::Locker {
                        // Twelve fixed tiles, so a fixed height.
                        px(500)
                    } else if machine.kind == MachineKind::Mailbox {
                        px(548)
                    } else {
                        percent(90)
                    },
                    max_height: percent(100),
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
                                            | MachineKind::Packager
                                    ) {
                                        1040
                                    } else if machine.kind == MachineKind::Analyzer {
                                        880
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
                        ))
                        .with_children(|panel| {
                            let accent = machine_accent(machine.kind);
                            let show_guide = guide.at_handoff(machine.kind)
                                || (views.book.notebook.mentor.restock().is_some()
                                    && (machine.kind == MachineKind::Packager
                                        || (!rail && machine.kind == MachineKind::ChemMaster5000)
                                        || donation_box.as_ref().is_some_and(|box_| box_.department == Department::Medical)));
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
                                        title.spawn(heading(donation_box.as_ref().map_or_else(
                                            || machine.kind.label().to_string(),
                                            |donation| {
                                                crate::machines::intake_label(donation.department)
                                            },
                                        )));
                                    });
                                    header.spawn(wrap_row()).with_children(|controls| {
                                        if !show_guide && !rail && matches!(machine.kind, MachineKind::ChemMaster5000 | MachineKind::ReactionChamber) {
                                            controls.spawn(styled_button("Bench Reference", PanelAction::OpenNotebook, ButtonTone::Utility));
                                        }
                                        if show_guide {
                                            controls.spawn(styled_button("Guide", PanelAction::OpenNotebookGuide, ButtonTone::Utility));
                                        }
                                        controls.spawn(styled_button("Close  (Esc)", PanelAction::Close, ButtonTone::Utility));
                                    });
                                });
                            panel.spawn(accent_rule(accent));
                            if let Some(access) = &access {
                                access.draw(panel);
                            }
                            batch.draw(panel);
                            if let Some(notice) = &recent_move {
                                panel.spawn(label(notice.clone(), 13.0, TEXT_SECONDARY));
                            }
                            if show_guide {
                                if let Some(instruction) = &guide.instruction {
                                    reference::next_action(panel, fonts, instruction);
                                }
                            }
                            panel
                                .spawn((
                                    Node {
                                        width: percent(100),
                                        // Fills the fixed-height card and scrolls.
                                        flex_grow: 1.0,
                                        min_height: px(0),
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
                                                &tanks,
                                                &views.book.chemmaster,
                                                order,
                                            );
                                        }
                                        MachineKind::Packager => {
                                            packager::trays(
                                                body,
                                                loaded_entity,
                                                loaded_entity_b.zip(loaded_b),
                                                loaded_entity_c.zip(loaded_c),
                                                filling,
                                            );
                                            packager::body(
                                                body,
                                                &db,
                                                &views.icons,
                                                loaded_entity,
                                                loaded,
                                                buffer.map(|b| &b.0),
                                                stock,
                                                &views.packaging,
                                                &views.amount,
                                                views
                                                    .packager_scroll
                                                    .iter()
                                                    .find(|(area, _)| area.0 == 0)
                                                    .map_or(0.0, |(_, position)| position.y),
                                                shift,
                                                board.station.as_deref(),
                                            );
                                        }
                                        MachineKind::Analyzer => {
                                            analyzer_body(
                                                body,
                                                &db,
                                                loaded_entity.zip(loaded),
                                                analyzer_report,
                                                analyzer.expect("Analyzer panel has a readout"),
                                                machine.disabled_for > 0.0,
                                            );
                                        }
                                        MachineKind::Grinder => {
                                            grinder_body(
                                                body,
                                                &db,
                                                &views.icons,
                                                catalog.as_deref(),
                                                &stored,
                                                loaded_entity,
                                                loaded,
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
                                                &knowledge.mastery,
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
                                        MachineKind::SupplyIntake => {
                                            let donation =
                                                donation_box.as_ref().expect("intake box snapshot");
                                            supply_intake::intake_body(
                                                body,
                                                &views.icons,
                                                &board.station_snapshot(donation.department),
                                                donation,
                                            );
                                        }
                                        MachineKind::Locker => {
                                            locker_body(
                                                body,
                                                &db,
                                                catalog.as_deref(),
                                                &stored,
                                                &views.icons,
                                            );
                                        }
                                        // Neither opens this panel.
                                        MachineKind::SynthesisBench
                                        | MachineKind::GlasswareRack => {}
                                        MachineKind::Mailbox => {
                                            mailbox_body(
                                                body,
                                                &db,
                                                catalog.as_deref(),
                                                &stored,
                                                &deliveries,
                                                &views.icons,
                                            );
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
                                local_actor.is_some_and(|actor| {
                                    machine.access.visit(actor).is_some()
                                        && machine.operator_turn(actor).is_none()
                                }),
                            );
                        });

                    if rail {
                        notebook.panel(screen, false, false);
                    }
                });
        });
}

pub(crate) const BOOK_ACCENT: Color = Color::srgb(0.34, 0.66, 0.82);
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
    sized_fact_chip(parent, 42.0, icons, icon, value, title, body, color);
}

/// A [`fact_chip`] whose value changes while the panel is open, wide enough
/// for its longest reading ("1000.0K") so ticking numbers don't nudge the
/// chips beside it.
fn live_fact_chip(
    parent: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    icon: BookIcon,
    value: impl Into<String>,
    title: impl Into<String>,
    body: impl Into<String>,
    color: Color,
) {
    sized_fact_chip(parent, 92.0, icons, icon, value, title, body, color);
}

#[allow(clippy::too_many_arguments)]
fn sized_fact_chip(
    parent: &mut ChildSpawnerCommands,
    min_width: f32,
    icons: &BookIconAssets,
    icon: BookIcon,
    value: impl Into<String>,
    title: impl Into<String>,
    body: impl Into<String>,
    color: Color,
) {
    parent
        .spawn(icon_badge(title, body, min_width))
        .with_children(|chip| {
            chip.spawn(icon_image(icons, icon, 18.0, color));
            chip.spawn(label(value.into(), 12.0, TEXT));
        });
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

pub(crate) fn wrap_row() -> Node {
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
    turn: u64,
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
    modes: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    buttons: Query<(Entity, Ref<Interaction>, &PanelAction, &Children), With<HoldToConfirm>>,
    any_button: Query<(), With<Button>>,
    mut fills: Query<&mut Node, With<HoldFill>>,
    mut hold: ResMut<EmptyHold>,
    mut empty: MessageWriter<EmptyRequested>,
    mut play: MessageWriter<PlaySfx>,
) {
    let operating = modes.iter().find_map(|(actor, mode)| {
        let InteractionMode::UsingMachine(machine) = *mode else {
            return None;
        };
        let turn = machines.get(machine).ok()?.operator_turn(actor)?;
        Some((machine, turn))
    });
    let machine = operating.map(|(machine, _)| machine);
    if hold.target.is_some() && operating != hold.target.map(|(machine, _)| (machine, hold.turn)) {
        *hold = EmptyHold::default();
    }

    // A fresh press starts a hold: mouse-down for a mouse, the one-frame
    // synthetic press for a controller.
    if hold.input.is_none() {
        let pressed = buttons
            .iter()
            .filter(|(_, interaction, ..)| {
                **interaction == Interaction::Pressed
                    && interaction.is_changed()
                    && (!mouse.pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Left))
            })
            .find_map(|(_, _, action, _)| empty_slot(action));
        if let (Some((machine, turn)), Some(slot)) = (operating, pressed) {
            *hold = EmptyHold {
                target: Some((machine, slot)),
                turn,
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
                empty.write(EmptyRequested {
                    machine,
                    slot,
                    turn: hold.turn,
                });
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
    styled_button_with_node(text, action, tone, machine_button_node())
}

pub(crate) fn machine_button_node() -> Node {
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
    }
}

/// Lets a spatial instrument panel tighten spacing without replacing the
/// shared font, feedback, accessible button role or semantic colours.
pub(crate) fn styled_button_with_node<A: Component>(
    text: impl Into<String>,
    action: A,
    tone: ButtonTone,
    node: Node,
) -> impl Bundle {
    let (background, border) = button_colors(tone, Interaction::None, false);
    (
        Button,
        node,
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
pub(crate) fn swatch_chip(color: Color) -> impl Bundle {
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

/// A titled card: a dim heading above a tinted [`section()`] box - the "this
/// is one coherent group of controls" unit the whole panel uses, so every
/// group (amounts, stock, readouts) is visibly the same kind of thing.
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
        Or<(Changed<Interaction>, Changed<ButtonTone>)>,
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
    eject: MessageWriter<'w, EjectRequested>,
    load: MessageWriter<'w, LoadRequested>,
    take: MessageWriter<'w, TakeRequested>,
    donate: MessageWriter<'w, crate::utility_ai::OfferAidRequested>,
    hear: MessageWriter<'w, crate::order_intake::OpenOrderConversation>,
    package: MessageWriter<'w, PackageRequested>,
    packager_pour: MessageWriter<'w, crate::machines::PackagerPourRequested>,
    tank: MessageWriter<'w, crate::machines::tanks::TankRequested>,
    print: MessageWriter<'w, crate::analysis_reports::PrintReportRequested>,
    analyze: MessageWriter<'w, AnalyzeRequested>,
    purify: MessageWriter<'w, PurifyRequested>,
    grind: MessageWriter<'w, GrindRequested>,
    set_power: MessageWriter<'w, SetHeaterPower>,
    set_amount: MessageWriter<'w, crate::machines::SetDispenseAmount>,
    toggle_accepting: MessageWriter<'w, ToggleAcceptingOrders>,
    call_it: MessageWriter<'w, CallItAShift>,
    open_up: MessageWriter<'w, OpenUpAgain>,
    requisition: MessageWriter<'w, RequisitionRequested>,
    npc_requisition: MessageWriter<'w, NpcRequisitionRequested>,
    underworld: MessageWriter<'w, crate::antagonist::UnderworldPurchaseRequested>,
    machine_access: MessageWriter<'w, MachinePanelRequested>,
    batch_handoff: Option<ResMut<'w, Messages<crate::coop_signals::BatchHandoffRequested>>>,
    dismiss_batch: Option<ResMut<'w, Messages<crate::coop_signals::DismissBatchHandoff>>>,
    next_beaker: Option<ResMut<'w, Messages<crate::machines::packaging::UseStagedBeaker>>>,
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
    machine_views: Query<(Entity, &Machine)>,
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
    mut packaging: ResMut<packager::PackagingDraft>,
    mut amount_draft: ResMut<packager::AmountDraft>,
    activation: crate::menu::ControlActivation,
    accepted: Query<&crate::order_intake::AcceptedOrder>,
    (mut local_visit, transfer_items): (
        Option<ResMut<LocalMachineVisit>>,
        machine_access::TransferItems,
    ),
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
        .iter()
        .find(|(_, machine)| machine.kind == MachineKind::StandingBoard)
        .map(|(entity, _)| entity);
    let station = open_machine
        .and_then(|machine| machine_views.get(machine).ok())
        .map(|(_, machine)| machine);
    let turn = station
        .and_then(|machine| machine.operator_turn(player))
        .unwrap_or_default();
    let visit = station.and_then(|machine| machine.access.visit(player));

    for (entity, interaction, action, tone) in &buttons {
        if *interaction != Interaction::Pressed
            || tone == Some(&ButtonTone::Disabled)
            || !activation.accepts(entity)
            || station.is_some_and(|machine| {
                !machine_access::allows_action(
                    action,
                    player,
                    machine,
                    &transfer_items,
                    book.held_slot,
                )
            })
        {
            continue;
        }

        if !matches!(action, PanelAction::SearchMastery) {
            book.chemmaster.editing = None;
        }
        if !matches!(action, PanelAction::ToggleMasteryCategories) {
            book.chemmaster.categories_open = false;
        }
        // Actions available without a machine panel open: the book's own
        // controls, and closing whatever is up.
        match action {
            PanelAction::ShowChemMasterTab(tab) => {
                book.chemmaster.tab = *tab;
                continue;
            }
            PanelAction::SearchMastery => {
                book.manual.searching = false;
                book.notebook.searching = false;
                amount_draft.editing = false;
                book.chemmaster.editing = open_machine;
                continue;
            }
            PanelAction::ClearMasterySearch => {
                book.chemmaster.search.clear();
                continue;
            }
            PanelAction::ToggleMasteryCategories => {
                book.chemmaster.categories_open = !book.chemmaster.categories_open;
                continue;
            }
            PanelAction::ShowMasteryCategory(category) => {
                book.chemmaster.category = *category;
                continue;
            }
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
            PanelAction::UpgradeDispenser => {
                if let Some(machine) = open_machine {
                    out.upgrade_dispenser
                        .write(UpgradeDispenserRequested { machine, turn });
                }
                continue;
            }
            PanelAction::UnlockAll => {
                out.unlock_all.write(UnlockAllRequested);
                continue;
            }
            PanelAction::ShowCategory(category) => {
                book.category = *category;
                book.page = 0;
                book.reset_manual_detail();
                book.manual.origins.clear();
                book.manual.picker = None;
                book.manual_focus = Some(ManualFocus::Purpose);
                continue;
            }
            PanelAction::GuideRecipeBatch(reaction, amount) => {
                if matches!(*mode, InteractionMode::ReadingBook(_))
                    && !book.reference_open(*mode)
                    && book.open_recipe != Some(*reaction)
                {
                    book.open_manual_recipe(*reaction, None);
                }
                book.manual_guide_amount = Some((*reaction, *amount));
                book.notebook.mentor.dismiss();
                book.recipe_focus.focus(*reaction);
                book.notebook.goal = None;
                book.notebook.tab = reference::Tab::Guide;
                book.notebook.details = false;
                if matches!(*mode, InteractionMode::ReadingBook(_)) {
                    book.notebook.drawer = Some(*mode);
                }
                continue;
            }
            PanelAction::ClearRecipeFocus => {
                book.notebook.mentor.dismiss();
                book.recipe_focus = default();
                book.manual_guide_amount = None;
                book.notebook.goal = None;
                continue;
            }
            PanelAction::PinFocusStep(reaction) => {
                book.recipe_focus.pin(*reaction);
                continue;
            }
            PanelAction::ResumeFocusStep => {
                book.recipe_focus.pinned = None;
                continue;
            }
            PanelAction::OpenNotebook
            | PanelAction::OpenNotebookGuide
            | PanelAction::OpenManualOrders => {
                book.manual.searching = false;
                if matches!(action, PanelAction::OpenNotebookGuide) {
                    book.notebook.tab = reference::Tab::Guide;
                } else if matches!(action, PanelAction::OpenManualOrders) {
                    book.notebook.tab = reference::Tab::Orders;
                }
                if mode.is_roaming() {
                    *mode = mode.toggled_book();
                }
                book.notebook.drawer = Some(*mode);
                continue;
            }
            PanelAction::StartMentor | PanelAction::DismissMentor => {
                if matches!(action, PanelAction::StartMentor) {
                    if !book.notebook.mentor.start() {
                        continue;
                    }
                    book.notebook.reminder_collapsed = false;
                    book.notebook.details = false;
                } else {
                    book.notebook.mentor.dismiss();
                }
                book.dismiss_reference(*mode);
                if matches!(*mode, InteractionMode::ReadingBook(_)) {
                    *mode = mode.toggled_book();
                }
                continue;
            }
            PanelAction::CloseNotebook => {
                book.dismiss_reference(*mode);
                continue;
            }
            PanelAction::NotebookTab(tab) => {
                book.notebook.tab = *tab;
                book.notebook.searching = false;
                book.rail_categories_open = false;
                continue;
            }
            PanelAction::NotebookDetails => {
                book.notebook.details = !book.notebook.details;
                continue;
            }
            PanelAction::NotebookOrders => {
                book.notebook.tab = reference::Tab::Orders;
                book.notebook.order = None;
                book.focused_order = None;
                continue;
            }
            PanelAction::NotebookOrder(order) => {
                book.notebook.order = Some(*order);
                book.notebook.alternatives = false;
                book.focused_order = Some(order.entity);
                book.page = 0;
                continue;
            }
            PanelAction::NotebookAlternatives => {
                book.notebook.alternatives = !book.notebook.alternatives;
                continue;
            }
            PanelAction::GuideOrder(goal) => {
                if accepted.get(goal.key.entity).is_ok_and(|accepted| accepted.sequence == goal.key.sequence) {
                    book.notebook.mentor.dismiss();
                    book.recipe_focus = default();
                    book.manual_guide_amount = None;
                    if let Some(recipe) = goal.method.reaction() {
                        if matches!(*mode, InteractionMode::ReadingBook(_))
                            && !book.reference_open(*mode)
                            && book.open_recipe != Some(recipe)
                        {
                            book.open_manual_recipe(recipe, None);
                        }
                        book.recipe_focus.focus(recipe);
                    }
                    book.focused_order = Some(goal.key.entity);
                    book.page = 0;
                    book.notebook.goal = Some(*goal);
                    book.notebook.tab = reference::Tab::Guide;
                    book.notebook.details = false;
                    if matches!(*mode, InteractionMode::ReadingBook(_)) {
                        book.notebook.drawer = Some(*mode);
                    }
                }
                continue;
            }
            PanelAction::ContinueNotebookRecipe => {
                book.notebook.goal = None;
                book.focused_order = None;
                book.recipe_focus.pinned = None;
                continue;
            }
            PanelAction::ToggleNotebookReminder => {
                book.notebook.reminder_collapsed = !book.notebook.reminder_collapsed;
                continue;
            }
            PanelAction::SearchNotebook => {
                book.notebook.searching = true;
                book.rail_categories_open = false;
                continue;
            }
            PanelAction::ClearNotebookSearch => {
                book.notebook.search.clear();
                book.notebook.searching = false;
                continue;
            }
            PanelAction::SearchManual => {
                book.manual.searching = true;
                book.manual.picker = None;
                continue;
            }
            PanelAction::ClearManualSearch => {
                book.manual.search.clear();
                book.manual.searching = false;
                book.page = 0;
                book.reset_manual_detail();
                book.manual.origins.clear();
                book.manual_focus = Some(ManualFocus::Search);
                continue;
            }
            PanelAction::ShowManualPicker(picker) => {
                book.manual.searching = false;
                book.manual.picker = if book.manual.picker == Some(*picker) {
                    None
                } else {
                    Some(*picker)
                };
                book.manual_focus = Some(match (picker, book.manual.picker.is_some()) {
                    (ManualPicker::Purpose, true) => ManualFocus::PurposeChoice(book.category),
                    (ManualPicker::Status, true) => ManualFocus::StatusChoice(book.filter),
                    (ManualPicker::Purpose, false) => ManualFocus::Purpose,
                    (ManualPicker::Status, false) => ManualFocus::Status,
                });
                continue;
            }
            PanelAction::SetManualBatch(reaction, amount) => {
                book.manual.example = amount.map(|amount| (*reaction, amount));
                continue;
            }
            PanelAction::ToggleManualDetails(recipe, details) => {
                book.open_recipe = Some(*recipe);
                let open = match details {
                    ManualDetails::Map => &mut book.manual.map_open,
                    ManualDetails::Effects => &mut book.manual.effects_open,
                };
                *open = !*open;
                continue;
            }
            PanelAction::ViewManualRecipe(reaction, method) => {
                book.open_manual_from_notebook(*reaction, *method, &mut mode);
                return;
            }
            PanelAction::OpenStockRecipe(reaction, class) => {
                book.open_manual_recipe(*reaction, Some(ManualOrigin::Stock(*class)));
                continue;
            }
            PanelAction::OpenIncident(id) => {
                book.open_incident(*id);
                if !matches!(*mode, InteractionMode::ReadingBook(_)) {
                    *mode = mode.toggled_book();
                }
                continue;
            }
            PanelAction::OpenIncidentRecipe(id, reaction, amount) => {
                let origin = ManualOrigin::Incident { id: *id, example: book.manual.example };
                book.manual.origins.clear();
                book.open_manual_recipe(*reaction, Some(origin));
                book.manual.example = amount.map(|amount| (*reaction, amount));
                continue;
            }
            PanelAction::ShowBookTab(tab) => {
                book.tab = *tab;
                book.reset_manual_detail();
                book.manual.origins.clear();
                book.manual.searching = false;
                book.manual.picker = None;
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
                book.reset_manual_detail();
                book.manual.origins.clear();
                book.manual.picker = None;
                book.manual_focus = Some(ManualFocus::Status);
                continue;
            }
            PanelAction::SetBookPage(page) => {
                book.page = *page;
                book.reset_manual_detail();
                book.manual.origins.clear();
                continue;
            }
            PanelAction::OpenRecipe(reaction) => {
                book.open_manual_recipe(*reaction, None);
                continue;
            }
            PanelAction::OpenManualExperiment(reaction) => {
                book.manual.origins.clear();
                book.open_manual_recipe(*reaction, Some(ManualOrigin::Experiment));
                continue;
            }
            PanelAction::OpenManualPrerequisite(parent, reaction) => {
                book.open_manual_recipe(*reaction, Some(ManualOrigin::Recipe(*parent)));
                continue;
            }
            PanelAction::CloseRecipe => {
                book.back_in_manual(&mut mode);
                return;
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
                book.rail_categories_open = false;
                book.notebook.details = false;
                book.notebook.searching = false;
                continue;
            }
            PanelAction::CloseRailRecipe => {
                book.rail_recipe = None;
                book.notebook.ignore_book_recipe = true;
                book.notebook.details = false;
                continue;
            }
            PanelAction::ShowRailCategory(category) => {
                book.rail_category = *category;
                book.rail_categories_open = false;
                continue;
            }
            PanelAction::ToggleRailCategories => {
                book.rail_categories_open = !book.rail_categories_open;
                continue;
            }
            PanelAction::OpenBook | PanelAction::CloseBook => {
                book.rail_categories_open = false;
                book.notebook.drawer = None;
                book.notebook.searching = false;
                book.close_manual_view();
                *mode = mode.toggled_book();
                return;
            }
            PanelAction::ShowDepartmentStock(department, class) => {
                book.show_department_stock(*department, *class);
                if !matches!(*mode, InteractionMode::ReadingBook(_)) {
                    *mode = mode.toggled_book();
                }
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
                // A packager restock menu closes on Buy.
                packaging.restock = None;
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
                leave_machine(
                    &mut mode,
                    local_visit.as_deref_mut(),
                    &mut out.machine_access,
                );
                return;
            }
            PanelAction::MachineAccess(action) => {
                if let (Some(machine), Some(visit)) = (open_machine, visit) {
                    out.machine_access.write(MachinePanelRequested {
                        machine,
                        visit: Some(visit),
                        action: *action,
                    });
                }
                return;
            }
            PanelAction::BatchPicker(item) => {
                book.batch_picker = (book.batch_picker != Some(*item)).then_some(*item);
                return;
            }
            PanelAction::SendAnalyzerBatch(item, recipient) => {
                if let Some(writer) = out.batch_handoff.as_deref_mut() {
                    writer.write(crate::coop_signals::BatchHandoffRequested {
                        item: *item,
                        recipient: *recipient,
                    });
                }
                book.batch_picker = None;
                return;
            }
            PanelAction::DismissAnalyzerBatch(item) => {
                if let Some(writer) = out.dismiss_batch.as_deref_mut() {
                    writer.write(crate::coop_signals::DismissBatchHandoff { item: *item });
                }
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
        if !matches!(action, PanelAction::FocusRestockCount) {
            if let Some(restock) = packaging.restock.as_mut() {
                restock.editing = false;
            }
        }
        match action {
            PanelAction::SetAmount(units) => {
                out.set_amount.write(crate::machines::SetDispenseAmount {
                    turn,
                    machine,
                    amount: *units,
                });
            }
            PanelAction::Dispense(reagent) => {
                out.dispense.write(DispenseRequested {
                    turn,
                    machine,
                    reagent: *reagent,
                });
            }
            PanelAction::AdjustPh(slot, acidic) => {
                out.adjust_ph.write(AdjustPhRequested {
                    turn,
                    machine,
                    slot: *slot,
                    acidic: *acidic,
                });
            }
            PanelAction::Eject(slot) => {
                let vessel = match slot {
                    MachineSlot::A => slotted_container(machine, &slotted),
                    MachineSlot::B => slotted_container_b(machine, &slotted_b),
                    MachineSlot::C => slotted_container_c(machine, &slotted_c),
                };
                if let Some(item) = vessel {
                    out.eject.write(EjectRequested {
                        visit: visit.unwrap_or_default(),
                        machine,
                        item,
                        slot: *slot,
                    });
                }
            }
            PanelAction::LoadSlot(slot) => {
                if let Some((from, item)) = book.held_slot.take()
                    .and_then(|from| transfer_items.carried(player, from).map(|item| (from, item)))
                {
                    out.load.write(LoadRequested {
                        visit: visit.unwrap_or_default(),
                        machine,
                        item,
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
            PanelAction::Donate(department, review) | PanelAction::CancelDonation(department, review) => {
                out.donate.write(crate::utility_ai::OfferAidRequested {
                    turn,
                    department: *department,
                    review: *review,
                    cancel: matches!(action, PanelAction::CancelDonation(..)),
                });
            }
            PanelAction::Take(item) => {
                out.take.write(TakeRequested {
                    visit: visit.unwrap_or_default(),
                    machine,
                    item: *item,
                });
            }
            // Sent by `tick_hold_buttons` once the hold completes, not on press.
            PanelAction::Empty(_) => {}
            PanelAction::Package(kind) => {
                packaging.kind = *kind;
                packaging.editing = false;
            }
            PanelAction::Restock(form) => {
                // Opens straight into typing the count.
                packaging.restock = match &packaging.restock {
                    Some(open) if open.form == *form => None,
                    _ => Some(packager::RestockDraft {
                        form: *form,
                        text: String::new(),
                        cursor: 0,
                        editing: true,
                    }),
                };
            }
            PanelAction::FocusRestockCount => {
                if let Some(restock) = packaging.restock.as_mut() {
                    restock.cursor = restock.text.len();
                    restock.editing = true;
                }
            }
            PanelAction::Tank(tank, op) => {
                out.tank.write(crate::machines::tanks::TankRequested {
                    turn,
                    machine,
                    tank: *tank,
                    op: *op,
                });
            }
            PanelAction::PackagerPour(into_vessel) => {
                out.packager_pour.write(crate::machines::PackagerPourRequested {
                    turn,
                    machine,
                    into_vessel: *into_vessel,
                });
            }
            PanelAction::FocusPackageLabel => {
                packaging.editing = true;
            }
            PanelAction::FocusAmount => {
                // Opens empty, not on the last thing typed: keys appended to
                // it, and once it held two decimals or eight characters every
                // key was refused and the field looked stuck.
                if !amount_draft.editing {
                    amount_draft.text.clear();
                    amount_draft.cursor = 0;
                }
                amount_draft.editing = true;
            }
            PanelAction::PackageAmount(units) => {
                packaging.amount = *units;
            }
            PanelAction::FinishPackage => {
                if slotted_container_c(machine, &slotted_c).is_some() {
                    continue;
                }
                packaging.nonce += 1;
                out.package.write(PackageRequested {
                    turn,
                    machine,
                    kind: packaging.kind,
                    label: (!packaging.text.trim().is_empty()).then(|| packaging.text.clone()),
                    amount: Some(packaging.amount),
                    nonce: packaging.nonce,
                });
                packaging.editing = false;
            }
            PanelAction::PrintReport(report_id) => {
                out.print
                    .write(crate::analysis_reports::PrintReportRequested {
                        turn,
                        machine,
                        report_id: *report_id,
                    });
            }
            PanelAction::UseNextBeaker(staged, current) => {
                if let Some(writer) = out.next_beaker.as_deref_mut() {
                    writer.write(crate::machines::packaging::UseStagedBeaker { machine, turn, staged: *staged, current: *current });
                }
            }
            PanelAction::Analyze => {
                out.analyze.write(AnalyzeRequested { turn, machine });
            }
            PanelAction::SelectHplc(item, reagent) => {
                hplc_view.selected = Some((*item, *reagent));
            }
            PanelAction::Purify(item, forecast) => {
                out.purify.write(PurifyRequested {
                    turn,
                    machine,
                    item: *item,
                    forecast: *forecast,
                });
            }
            PanelAction::Grind(only) => {
                out.grind.write(GrindRequested {
                    turn,
                    machine,
                    only: *only,
                });
            }
            PanelAction::TogglePower => {
                let on = thermostats
                    .get(machine)
                    .is_ok_and(|thermostat| !thermostat.powered);
                out.set_power.write(SetHeaterPower { turn, machine, on });
            }
            // The board's own. Requests, not writes: the server owns the
            // standing, the sign and the shift, and a client that moved any of
            // them locally would be corrected out from under the player a
            // frame later.
            PanelAction::ToggleAcceptingOrders => {
                out.toggle_accepting
                    .write(ToggleAcceptingOrders { turn, board: machine });
            }
            PanelAction::CallItAShift => {
                out.call_it.write(CallItAShift { turn, board: machine });
            }
            PanelAction::OpenUpAgain => {
                out.open_up.write(OpenUpAgain { turn, board: machine });
            }
            // Handled above, before the machine guard.
            PanelAction::BuyHint(_)
            | PanelAction::MachineAccess(_)
            | PanelAction::BatchPicker(_)
            | PanelAction::SendAnalyzerBatch(..)
            | PanelAction::DismissAnalyzerBatch(_)
            | PanelAction::UpgradeDispenser
            | PanelAction::UnlockAll
            | PanelAction::ShowCategory(_)
            | PanelAction::GuideRecipeBatch(..)
            | PanelAction::ClearRecipeFocus
            | PanelAction::PinFocusStep(_)
            | PanelAction::ResumeFocusStep
            | PanelAction::OpenNotebook
            | PanelAction::OpenManualOrders
            | PanelAction::OpenNotebookGuide
            | PanelAction::StartMentor
            | PanelAction::DismissMentor
            | PanelAction::CloseNotebook
            | PanelAction::NotebookTab(_)
            | PanelAction::NotebookDetails
            | PanelAction::NotebookOrders
            | PanelAction::NotebookOrder(_)
            | PanelAction::NotebookAlternatives
            | PanelAction::ViewManualRecipe(..)
            | PanelAction::GuideOrder(_)
            | PanelAction::ContinueNotebookRecipe
            | PanelAction::ToggleNotebookReminder
            | PanelAction::SearchNotebook
            | PanelAction::ClearNotebookSearch
            | PanelAction::SearchManual
            | PanelAction::ClearManualSearch
            | PanelAction::ShowManualPicker(_)
            | PanelAction::SetManualBatch(..)
            | PanelAction::ToggleManualDetails(..)
            | PanelAction::ShowBookTab(_)
            | PanelAction::CarrySlotClicked(_, _)
            | PanelAction::ShowBookFilter(_)
            | PanelAction::SetBookPage(_)
            | PanelAction::OpenRecipe(_)
            | PanelAction::OpenManualExperiment(_)
            | PanelAction::OpenManualPrerequisite(..)
            | PanelAction::OpenStockRecipe(..)
            | PanelAction::OpenIncident(_)
            | PanelAction::OpenIncidentRecipe(..)
            | PanelAction::CloseRecipe
            | PanelAction::ToggleTreeNode(_)
            | PanelAction::ShowRailRecipe(_)
            | PanelAction::CloseRailRecipe
            | PanelAction::ShowRailCategory(_)
            | PanelAction::ToggleRailCategories
            | PanelAction::OpenBook
            | PanelAction::CloseBook
            | PanelAction::ShowDepartmentStock(..)
            | PanelAction::ShowSocialDepartment(_)
            | PanelAction::ShowShopTab(_)
            | PanelAction::ShowChemMasterTab(_)
            | PanelAction::SearchMastery
            | PanelAction::ClearMasterySearch
            | PanelAction::ToggleMasteryCategories
            | PanelAction::ShowMasteryCategory(_)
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

fn draw_bench_shop(
    panel: &mut ChildSpawnerCommands,
    mastery: &crate::knowledge::mastery::Mastery,
    shift: &Shift,
    station: Option<&StationData>,
    icons: &BookIconAssets,
) {
    let Some(station) = station else { return };
    panel.spawn(label("SYNTHESIS BENCH MODULES", 14.0, TEXT));
    panel.spawn(shop::product_grid()).with_children(|grid| {
        for module in crate::bench::BenchModuleKind::ALL {
            let owned = mastery.purchased_modules.contains(&module.index());
            let available = mastery.module_available(module);
            let requirement = match module {
                crate::bench::BenchModuleKind::HeatPlate => {
                    "Two 10u Saline-Glucose or Stabilizing Agent batches at 70% purity"
                }
                crate::bench::BenchModuleKind::DosingPump => "Master one recipe",
                crate::bench::BenchModuleKind::CoolingCoil => {
                    "Two heated staged batches at 70% purity"
                }
                crate::bench::BenchModuleKind::DualFeed => {
                    "Master three recipes and complete two staged methods"
                }
            };
            let kind = NpcRequisitionKind::LindqvistBench(module);
            let price = kind.price(shift, station, None).unwrap_or(0);
            let description = match module {
                crate::bench::BenchModuleKind::HeatPlate => {
                    "Adds controlled heating to the synthesis bench."
                }
                crate::bench::BenchModuleKind::DosingPump => {
                    "Meters feed delivery into the reaction vessel."
                }
                crate::bench::BenchModuleKind::CoolingCoil => {
                    "Adds cooling control for temperature-sensitive staged methods."
                }
                crate::bench::BenchModuleKind::DualFeed => {
                    "Controls delivery from both feed vessels for staged chemistry."
                }
            };
            shop::offer(
                grid,
                module.label(),
                description,
                price,
                shift.credits,
                PanelAction::NpcPack(kind),
                if owned {
                    shop::OfferState::Owned
                } else if !available {
                    shop::OfferState::Locked(requirement.into())
                } else {
                    shop::OfferState::Available
                },
                icons,
                &shop::OfferArt::item(ItemArt::Bench(module)),
                shop::accent(Department::Engineering),
            );
        }
    });
}

#[cfg(test)]
mod tests;
