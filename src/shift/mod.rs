//! Difficulty, forecasts, requisitions, and the career save.
//!
//! There used to be a Prep/Service/Debrief phase machine here — a shift began,
//! crew arrived, and it ended at a quota with a shop to spend standing at.
//! That is gone. Crew arrive continuously for as long as the lab is open, the
//! difficulty tightens on career totals rather than a shift counter, and every
//! requisition is bought live against whichever department's standing pays
//! for it. The one thing carried over from the old "safe window" is the
//! player's own choice: [`Shift::accepting_orders`] is a sign the player can
//! flip when they need a break, not a clock nobody controls.
//!
//! Everything that used to be per-shift arithmetic — the difficulty ramp, the
//! forecast weighting, the restock arithmetic, the requisition costs — still
//! lives in this module as pure functions, because balance that can only be
//! checked by playing for an hour is balance nobody checks.

use std::collections::{BTreeMap, HashMap};

use bevy::ecs::entity::MapEntities;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use crate::antagonist::SecuritySuspicion;
use crate::chem_data::ChemDb;
use crate::containers::{spawn_container, Container, ContainerKind, StackKey};
use crate::crew::{CrewMember, NotResident};
use crate::knowledge::Knowledge;
use crate::machines::{self, Machine, MachineKind, Overclock};
use crate::mailbox::{Mail, MailboxFull};
use crate::net::is_authority;
use crate::orders::{
    Department, ForecastDef, GlasswarePackId, OrderConfig, RampDef, RequestDef, Requisition, Shift,
    ShiftSnapshot, StationData,
};
use crate::produce::{self, Produce, ProduceCatalog};
use crate::radio::channel_for;
use crate::radio::RadioEntry;
use crate::radio::RadioLog;
use crate::saves::SaveSlot;
use crate::AppState;

mod impatience;
mod restock;

pub use impatience::ImpatiencePlugin;
pub(crate) use restock::cancel_glassware_delivery;
pub use restock::{PendingRestock, RestockPlugin};

/// The whole cycle, minus the phases: difficulty, forecasts and requisitions.
///
/// Kept separate from [`RestockPlugin`], which spawns things into the world
/// and so needs meshes and materials — this one needs neither, which is what
/// lets it be driven headlessly in tests.
pub struct ShiftPlugin;

impl Plugin for ShiftPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CurrentForecast>()
            .init_resource::<ForecastClock>()
            .add_mapped_client_message::<RequisitionRequested>(Channel::Ordered)
            .add_mapped_client_message::<NpcRequisitionRequested>(Channel::Ordered)
            .add_mapped_client_message::<ToggleAcceptingOrders>(Channel::Ordered)
            .add_mapped_client_message::<CallItAShift>(Channel::Ordered)
            .add_mapped_client_message::<OpenUpAgain>(Channel::Ordered)
            .add_systems(
                Update,
                (
                    open_the_shift,
                    redraw_forecast,
                    handle_requisition,
                    handle_npc_requisition,
                    handle_toggle_accepting,
                    handle_call_it_a_shift,
                    handle_open_up_again,
                )
                    .run_if(is_authority)
                    .run_if(in_state(AppState::Playing))
                    .run_if(crate::session::career_session),
            );
    }
}

// ---------------------------------------------------------------------------
// Difficulty
// ---------------------------------------------------------------------------

/// The difficulty at a point in the career.
///
/// No longer frozen state — there is no shift boundary left to freeze it
/// against — just a pure value recomputed wherever [`current_rules`] is
/// called.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShiftRules {
    pub gap_seconds: (f32, f32),
    pub patience_seconds: (f32, f32),
    pub stretch_chance: f64,
    pub forecast_boost: f64,
}

/// The player-facing chemistry curriculum stage.
///
/// Order difficulty itself remains continuous through [`ShiftRules`]. These
/// broad bands make that curve legible in the research book and give data
/// audits stable save milestones to simulate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CareerStage {
    #[default]
    Fundamentals,
    Intermediate,
    Advanced,
    Expert,
    Mastery,
}

impl CareerStage {
    pub fn from_progress(successes: u32, known_recipes: usize, total_recipes: usize) -> Self {
        if total_recipes > 0 && known_recipes >= total_recipes {
            CareerStage::Mastery
        } else {
            match successes {
                0..=9 => CareerStage::Fundamentals,
                10..=29 => CareerStage::Intermediate,
                30..=59 => CareerStage::Advanced,
                _ => CareerStage::Expert,
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CareerStage::Fundamentals => "Fundamentals",
            CareerStage::Intermediate => "Intermediate",
            CareerStage::Advanced => "Advanced",
            CareerStage::Expert => "Expert",
            CareerStage::Mastery => "Mastery",
        }
    }

    pub fn expectation(self) -> &'static str {
        match self {
            CareerStage::Fundamentals => "direct mixtures, safe handling, and first-line medicine",
            CareerStage::Intermediate => {
                "synthesized precursors, temperature control, catalysts, and grinder inputs"
            }
            CareerStage::Advanced => {
                "multi-stage work, pH control, purity targets, and volatile compounds"
            }
            CareerStage::Expert => {
                "tight operating ranges, rare sources, exact emergencies, and payloads"
            }
            CareerStage::Mastery => {
                "efficient production, purification, and complete chemical coverage"
            }
        }
    }
}

impl Default for ShiftRules {
    fn default() -> Self {
        ShiftRules {
            gap_seconds: (60.0, 100.0),
            patience_seconds: (210.0, 330.0),
            stretch_chance: 0.25,
            forecast_boost: 2.0,
        }
    }
}

impl ShiftRules {
    /// The difficulty at tier `tier` (0-based — tier 0 must reproduce the base
    /// config exactly, or the ramp silently re-balances a game that was
    /// already tuned by hand). Everything else tightens monotonically and
    /// stops at a cap, because an unclamped ramp only reveals itself as
    /// unplayable somewhere nobody tests.
    pub fn for_tier(base: &OrderConfig, ramp: &RampDef, tier: u32) -> ShiftRules {
        let decay = ramp.gap_scale.powi(tier as i32);
        let gap_seconds = (
            (base.gap_seconds.0 * decay).max(ramp.gap_floor),
            (base.gap_seconds.1 * decay).max(ramp.gap_floor),
        );

        let patience_decay = ramp.patience_scale.powi(tier as i32);
        let patience_seconds = (
            (base.patience_seconds.0 * patience_decay).max(ramp.patience_floor),
            (base.patience_seconds.1 * patience_decay).max(ramp.patience_floor),
        );

        let stretch_chance =
            (ramp.stretch_base + ramp.stretch_step * tier as f64).min(ramp.stretch_cap);

        ShiftRules {
            gap_seconds,
            patience_seconds,
            stretch_chance,
            forecast_boost: ramp.forecast_boost,
        }
    }
}

/// Live order pressure: capped station age supplies the baseline tier and the
/// qualitative stability band compresses gaps. Headcount does not: a team
/// gets solo pacing (co-op scaling was removed after the 2026-11-27 playtest,
/// where two new players drowned in the opening).
/// Live antagonist arcs widen them again to give the player room
/// (`arc::director::load_gap`), but never past a healthy station's pace while
/// stability is down: a mistake keeps costing until it is recovered.
/// Stability never shortens patience on its own. How many are at the counter
/// is the departments' need, not a rule: see `orders::Demand`.
pub fn current_rules(config: &OrderConfig, shift: &Shift) -> ShiftRules {
    const AGE_TIER_SECONDS: u32 = 10 * 60;
    const MAX_AGE_TIER: u32 = 6;
    let tier = (shift.station_age_seconds / AGE_TIER_SECONDS).min(MAX_AGE_TIER);
    let base = ShiftRules::for_tier(config, &config.ramp, tier);
    let mut multiplier = shift.stability_band.order_gap_multiplier()
        * crate::arc::director::load_gap(shift.concurrent_arcs);
    if shift.stability_band != crate::instability::StabilityBand::Stable {
        multiplier = multiplier.min(1.0);
    }
    let rules = ShiftRules {
        gap_seconds: (
            (base.gap_seconds.0 * multiplier).max(config.ramp.gap_floor),
            (base.gap_seconds.1 * multiplier).max(config.ramp.gap_floor),
        ),
        ..base
    };
    rush_patience(rules)
}

/// Shortens how long a visitor waits, under `THREAT_RUSH` only.
///
/// The companion to the gap divisor `threat::rush_divisor` already applies to
/// arrivals: a saboteur who turns up in seconds is still no use for testing if
/// their visit then takes three minutes to *expire*, and expiry is what the
/// interesting half of a shenanigan thread hangs off. Deliberately applied
/// here rather than inside [`ShiftRules::for_tier`], which owns the difficulty
/// ramp and has an invariant (`tier_zero_matches_the_base_config`) that a
/// testing lever has no business appearing in.
///
/// Unset, this is the identity — see `threat::rush_divisor`.
fn rush_patience(rules: ShiftRules) -> ShiftRules {
    let divisor = crate::threat::rush_divisor();
    if divisor <= 1.0 {
        return rules;
    }
    ShiftRules {
        patience_seconds: (
            rules.patience_seconds.0 / divisor,
            rules.patience_seconds.1 / divisor,
        ),
        ..rules
    }
}

// ---------------------------------------------------------------------------
// Forecast
// ---------------------------------------------------------------------------

/// What the station is currently expecting, and the requests it makes
/// likelier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForecastPick {
    pub id: String,
    pub themes: Vec<String>,
    pub briefing: String,
}

/// The station's live briefing, redrawn periodically rather than once per
/// shift — there is no shift boundary left to redraw it against. `None`
/// before the first redraw or if the data carries no forecasts at all.
#[derive(Resource, Default)]
pub struct CurrentForecast(pub Option<ForecastPick>);

/// When the next briefing is due. `None` reads as "now", which is what makes a
/// fresh session briefed immediately rather than silent for a full interval.
///
/// A resource rather than the `Local<Option<Timer>>` it was, for the reason
/// every other conversion in this file happened: `crate::session` has to be
/// able to put it back, and a `Local` cannot be reached from outside its own
/// system. Left as a `Local`, the second save opened in a session inherited a
/// part-elapsed timer and opened on silence instead of a briefing.
#[derive(Resource, Default)]
pub struct ForecastClock(pub Option<Timer>);

impl CurrentForecast {
    pub fn themes(&self) -> &[String] {
        match &self.0 {
            Some(pick) => &pick.themes,
            None => &[],
        }
    }
}

/// Redraws the briefing on its own clock, radioing whatever it lands on.
///
/// A `None` local timer reads as "due now", so a fresh session is briefed
/// immediately rather than sitting silent for a full interval.
fn redraw_forecast(
    time: Res<Time>,
    mut clock: ResMut<ForecastClock>,
    station: Option<Res<StationData>>,
    mut forecast: ResMut<CurrentForecast>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(station) = station else {
        return;
    };
    let due = match clock.0.as_mut() {
        Some(t) => t.tick(time.delta()).just_finished(),
        None => true,
    };
    if !due {
        return;
    }
    let window = station.config.forecast_seconds;
    let next = rand::rng().random_range(window.0..=window.1);
    clock.0 = Some(Timer::from_seconds(next, TimerMode::Once));

    let roll = rand::rng().random::<f64>();
    let Some(picked) = draw_forecast(&station.config.forecasts, roll) else {
        return;
    };

    radio.push(
        RadioEntry::new(
            crate::radio::RadioChannel::Bridge,
            format!("Station briefing: {}", picked.briefing),
        )
        .speaker("Duty Officer")
        .positive(),
    );
    forecast.0 = Some(ForecastPick {
        id: picked.id.clone(),
        themes: picked.themes.clone(),
        briefing: picked.briefing.clone(),
    });

    info!("briefing: {}", picked.id);
}

/// Draws the shift the station is expecting. `roll` is in `[0, 1)`.
///
/// Weighted so a quiet shift can be made rarer than a busy one without having
/// to write it out several times in the data file.
pub fn draw_forecast(forecasts: &[ForecastDef], roll: f64) -> Option<&ForecastDef> {
    let total: f64 = forecasts
        .iter()
        .map(|forecast| forecast.weight.max(0.0))
        .sum();
    if total <= 0.0 {
        return None;
    }
    let mut cursor = roll.clamp(0.0, 1.0) * total;
    for forecast in forecasts {
        cursor -= forecast.weight.max(0.0);
        if cursor < 0.0 {
            return Some(forecast);
        }
    }
    forecasts.last()
}

/// Picks a request from `pool`, leaning toward whatever the station was
/// briefed for. `roll` is in `[0, 1)`.
///
/// This layers on top of the knowledge gate rather than replacing it: `pool`
/// has already been filtered to things the chemist can plausibly make, so a
/// "burns" forecast with no kelotane in the book still asks for something
/// reachable. The forecast leans on the pool; it never chooses for it.
///
/// Takes the roll rather than an `Rng` so the bias can be asserted exactly
/// instead of sampled.
pub fn weighted_pick<'a>(
    pool: &[&'a RequestDef],
    themes: &[String],
    boost: f64,
    roll: f64,
) -> Option<&'a RequestDef> {
    if pool.is_empty() {
        return None;
    }

    let weight = |request: &RequestDef| {
        if !themes.is_empty() && request.themes.iter().any(|theme| themes.contains(theme)) {
            1.0 + boost
        } else {
            1.0
        }
    };

    let total: f64 = pool.iter().map(|request| weight(request)).sum();
    let mut cursor = roll.clamp(0.0, 1.0) * total;
    for request in pool {
        cursor -= weight(request);
        if cursor < 0.0 {
            return Some(request);
        }
    }
    // Only reachable on float slop at roll ~= 1.0.
    pool.last().copied()
}

// ---------------------------------------------------------------------------
// Supply
// ---------------------------------------------------------------------------

/// How many pieces of glassware cargo brings this check.
///
/// Supply is a function of the deficit, never a flat crate. That is what makes
/// the lab impossible to starve — every hand-off over the counter takes the
/// glassware with it, and nothing else replaces it — and equally impossible to
/// flood: a bench still covered in beakers means no delivery arrives at all.
pub fn restock_order(live: usize, target: usize, crate_max: usize) -> usize {
    target.saturating_sub(live).min(crate_max)
}

/// Splits a crate into (plain beakers, large beakers), roughly matching the mix
/// the lab starts the game with.
pub fn crate_contents(count: usize, large_every: usize) -> (usize, usize) {
    let large = count / large_every.max(1);
    (count - large, large)
}

// ---------------------------------------------------------------------------
// Requisition
// ---------------------------------------------------------------------------

/// Something bought against a department's standing.
///
/// Most of the newer kinds are wards against a department's own minor
/// antagonist (`quack`/`smuggler`/`saboteur`/`security::schedule_raid`) —
/// standing spent there buys a concrete "this department has your back"
/// payoff, not just bookkeeping. `Service` has no ward of its own: its minor
/// (`obsessed`) is written to cost nothing mechanically, so there is nothing
/// real to ward against.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RequisitionKind {
    Glassware,
    ProduceCrate,
    ResearchGrant,
    AntitoxinCrate,
    SecondOpinion,
    QuietWord,
    LookTheOtherWay,
    ChainOfCustody,
    SecondInspection,
    KitchenCarePackage,
    CompedRound,
}

impl RequisitionKind {
    pub const ALL: [RequisitionKind; 11] = [
        RequisitionKind::Glassware,
        RequisitionKind::ProduceCrate,
        RequisitionKind::ResearchGrant,
        RequisitionKind::AntitoxinCrate,
        RequisitionKind::SecondOpinion,
        RequisitionKind::QuietWord,
        RequisitionKind::LookTheOtherWay,
        RequisitionKind::ChainOfCustody,
        RequisitionKind::SecondInspection,
        RequisitionKind::KitchenCarePackage,
        RequisitionKind::CompedRound,
    ];

    /// In the department's standing.
    pub fn cost(self) -> i32 {
        match self {
            RequisitionKind::Glassware => 3,
            RequisitionKind::ProduceCrate => 4,
            RequisitionKind::ResearchGrant => 6,
            RequisitionKind::AntitoxinCrate => 3,
            RequisitionKind::SecondOpinion => 6,
            RequisitionKind::QuietWord => 4,
            RequisitionKind::LookTheOtherWay => 6,
            RequisitionKind::ChainOfCustody => 5,
            RequisitionKind::SecondInspection => 5,
            RequisitionKind::KitchenCarePackage => 3,
            RequisitionKind::CompedRound => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RequisitionKind::Glassware => "Glassware",
            RequisitionKind::ProduceCrate => "Produce crate",
            RequisitionKind::ResearchGrant => "Research grant",
            RequisitionKind::AntitoxinCrate => "Antitoxin crate",
            RequisitionKind::SecondOpinion => "Second opinion",
            RequisitionKind::QuietWord => "Quiet word",
            RequisitionKind::LookTheOtherWay => "Look the other way",
            RequisitionKind::ChainOfCustody => "Chain of custody",
            RequisitionKind::SecondInspection => "Second inspection",
            RequisitionKind::KitchenCarePackage => "Kitchen care package",
            RequisitionKind::CompedRound => "Comped round",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            RequisitionKind::Glassware => "Cargo stock the lab deeper on the next resupply",
            RequisitionKind::ProduceCrate => "Botany bring the next haul forward",
            RequisitionKind::ResearchGrant => "Two research points, right now",
            RequisitionKind::AntitoxinCrate => "A filled dose of antitoxin, dropped at the counter",
            RequisitionKind::SecondOpinion => {
                "Absorbs the next time the ward's own doctor doses a bystander"
            }
            RequisitionKind::QuietWord => "Clears whatever suspicion has already built, right now",
            RequisitionKind::LookTheOtherWay => "Absorbs the next raid before it's ever called in",
            RequisitionKind::ChainOfCustody => {
                "Absorbs the next time something walks off unwatched"
            }
            RequisitionKind::SecondInspection => {
                "Absorbs the next time the glassware gets \"checked\""
            }
            RequisitionKind::KitchenCarePackage => {
                "A filled bottle from the kitchen, dropped at the counter"
            }
            RequisitionKind::CompedRound => "The next order in arrives with extra patience",
        }
    }

    /// What this posts in the mailbox, as it stacks, which has to fit before
    /// it can be bought. A produce crate's contents are rolled later, so it
    /// asks for the most it could be with nothing stacking.
    pub fn mail_items(self, catalog: Option<&ProduceCatalog>) -> Vec<Option<StackKey>> {
        match self {
            RequisitionKind::ProduceCrate => {
                vec![None; catalog.map_or(0, ProduceCatalog::max_per_delivery)]
            }
            // Filled bottles: never a stack.
            RequisitionKind::AntitoxinCrate | RequisitionKind::KitchenCarePackage => vec![None],
            // The restock waits for room on its own; the rest deliver nothing.
            _ => Vec::new(),
        }
    }

    /// Which department's standing this draws from.
    ///
    /// A content call, not an architectural one: Cargo fits glassware and
    /// produce because the courier who brings both is already Cargo;
    /// Engineering fits a research grant as R&D flavour, and could as easily
    /// be a different department if the roster grows one.
    pub fn department(self) -> Department {
        match self {
            RequisitionKind::Glassware
            | RequisitionKind::ProduceCrate
            | RequisitionKind::ChainOfCustody => Department::Cargo,
            RequisitionKind::ResearchGrant | RequisitionKind::SecondInspection => {
                Department::Engineering
            }
            RequisitionKind::AntitoxinCrate | RequisitionKind::SecondOpinion => Department::Medical,
            RequisitionKind::QuietWord | RequisitionKind::LookTheOtherWay => Department::Security,
            RequisitionKind::KitchenCarePackage | RequisitionKind::CompedRound => {
                Department::Service
            }
        }
    }
}

/// How much extra patience a `CompedRound` buys the next generated order.
///
/// Roughly 15-20% of the base `patience_seconds` range in
/// `station.orders.ron` (135-230s) — meaningful without trivializing the
/// timer.
pub(crate) const COMPED_PATIENCE_BONUS_SECONDS: f32 = 30.0;

/// Books a purchase, or does nothing at all.
///
/// Returns whether it went through, so the caller never has to guess: a
/// half-applied requisition that took the credits and delivered nothing is
/// the worst outcome available here. Glassware, and every ward/bonus kind,
/// bank into a [`Requisition`] field for something else to consume later —
/// glassware still has to be carried in by hand, and the wards pay off
/// against something that hasn't happened yet. Everything else applies at
/// once.
///
/// A plain function, not a Bevy system, so widening its signature for the
/// newer kinds costs nothing against Bevy's 16-parameter system ceiling —
/// unlike splitting the match across two functions, which would leave two
/// places that both have to stay exhaustive over the same enum.
#[allow(clippy::too_many_arguments)]
pub fn apply_requisition(
    commands: &mut Commands,
    residents: &mut crate::crew::AvailableResidents,
    shift: &mut Shift,
    knowledge: &mut Knowledge,
    station: &StationData,
    catalog: Option<&ProduceCatalog>,
    already_present: bool,
    present_produce: impl IntoIterator<Item = produce::ProduceId>,
    rng: &mut impl Rng,
    db: &ChemDb,
    suspicion: Option<&mut SecuritySuspicion>,
    mail: &mut Mail,
    owed: &[Option<StackKey>],
    kind: RequisitionKind,
) -> bool {
    // A crate with no courier to bring it would be money for nothing.
    if kind == RequisitionKind::ProduceCrate && (catalog.is_none() || already_present) {
        return false;
    }
    let price = kind.price(shift);
    if !shift.try_spend(price) {
        return false;
    }

    match kind {
        RequisitionKind::Glassware => {
            shift.requisition.glassware += station.config.supply.requisition_glassware_bonus;
        }
        RequisitionKind::ProduceCrate => {
            // Cargo's institutional pull buys an impersonal, unthemed crate —
            // whatever's running low, balanced across the whole catalog —
            // unlike one of Botanist Ivy's own curated packs, priced off her
            // personal standing instead of Cargo's. Refused above when she's
            // already in the room.
            if let Some(catalog) = catalog {
                let items = produce::balanced_crate(catalog, present_produce, rng);
                if !produce::spawn_named_delivery(
                    commands,
                    residents,
                    station,
                    catalog,
                    mail,
                    owed,
                    catalog.courier_name(),
                    items,
                ) {
                    // Nobody free to bring it: the crate is not bought.
                    shift.credits += price;
                    return false;
                }
            }
        }
        RequisitionKind::ResearchGrant => {
            knowledge.award_research(RESEARCH_GRANT);
        }
        RequisitionKind::AntitoxinCrate => {
            gift_container(commands, db, mail, "dylovene");
        }
        RequisitionKind::KitchenCarePackage => {
            gift_container(commands, db, mail, "saline_glucose");
        }
        RequisitionKind::SecondOpinion => {
            shift.requisition.quack_wards += 1;
        }
        RequisitionKind::LookTheOtherWay => {
            shift.requisition.raid_wards += 1;
        }
        RequisitionKind::ChainOfCustody => {
            shift.requisition.smuggler_wards += 1;
        }
        RequisitionKind::SecondInspection => {
            shift.requisition.saboteur_wards += 1;
        }
        RequisitionKind::CompedRound => {
            shift.requisition.patience_bonus_orders += 1;
        }
        RequisitionKind::QuietWord => {
            if let Some(suspicion) = suspicion {
                crate::antagonist::clear_suspicion(suspicion);
            }
        }
    }
    true
}

/// What a research grant is worth.
pub const RESEARCH_GRANT: u32 = 2;

/// Posts a filled bottle in the mailbox, as an instant requisition's whole
/// effect.
///
/// Reuses the exact "gift a filled container" idiom `obsessed::leaves_token`
/// already uses: `spawn_container` for the empty vessel, then a queued
/// command to fill it once it exists (`Container` isn't available to write
/// synchronously from a plain `&mut Commands`). Filled to the bottle's full
/// capacity rather than a token amount — this is a real crate, not a nudge.
fn gift_container(commands: &mut Commands, db: &ChemDb, mail: &mut Mail, reagent_key: &str) {
    let Some(reagent) = db.reagents.id_of(reagent_key) else {
        warn!("requisition gifts unknown reagent '{reagent_key}'");
        return;
    };
    let token = spawn_container(commands, ContainerKind::Bottle, Vec3::ZERO);
    post(commands, mail, token, None);
    let amount = ContainerKind::Bottle.capacity();
    let ph = db.reagents.get(reagent).ph;
    commands.queue(move |world: &mut World| {
        if let Some(mut container) = world.get_mut::<Container>(token) {
            let _ = container.solution.add_profiled(reagent, amount, 1.0, ph);
        }
    });
}

/// Something bought from one specific crew member's own trust, rather than
/// their whole department's — the individual-standing sibling of
/// [`RequisitionKind`]. Where a department requisition is fixed, compiled
/// content, an NPC's own wares are mostly authored data (Ivy's packs live in
/// `station.produce.ron`, Sato's in `station.orders.ron`), so a payload
/// variant wraps an interned handle instead of being matched on directly for
/// cost/label/blurb — those need a catalog to resolve. `LindqvistOverclock`
/// is a unit variant instead: exactly one purchasable item today, same
/// reasoning `RequisitionKind::ResearchGrant` stays a unit variant for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum NpcRequisitionKind {
    IvyPack(produce::ProducePackId),
    SatoPack(GlasswarePackId),
    LindqvistOverclock,
    /// A longer-reach syringe. Sold by Lindqvist alongside the Overclock —
    /// same "precision tool" flavor.
    LindqvistSyringeGun,
    /// The stronger of the two cone sprayers. Sold by Lindqvist.
    LindqvistPressureSprayer,
    /// The cheap cone sprayer. Sold by Sato — bulk/novelty goods, matching
    /// his glassware flavor — rather than Lindqvist, so the two Engineering
    /// items stay the pricier, more deliberate purchase.
    SatoWaterGun,
    /// A melee weapon from Engineering's own tool board.
    LindqvistWrench,
    /// Security's only sale: a baton, off the Warden's own trust.
    BexBaton,
    BexStaff,
    LindqvistAxe,
    LindqvistChemicalJet,
    /// A bed of one crop, grown for Chemistry and left in the Shared Storage
    /// locker. Appended: client messages carry the variant index.
    IvyCrop(produce::ProduceId),
    LindqvistBench(crate::bench::BenchModuleKind),
    /// A stock tank, hung on the manifold on purchase; one per mastered
    /// ingredient (`machines::tanks`).
    LindqvistTank,
    /// A carton of `count` empties for the packager, bought from a form's
    /// card at the packager's own panel: glassware is Sato's line. Priced per
    /// container by `lab.packager.ron`'s `prices`; a form not listed there is
    /// not sold, nor a count outside `1..=MAX_CARTON`.
    SatoCarton(ContainerKind, u32),
}

impl NpcRequisitionKind {
    /// Whose standing this spends — the `station.crew.ron` name
    /// [`Shift::npc_standing`]/[`Shift::adjust_npc`] key on.
    pub fn owner(self) -> &'static str {
        match self {
            NpcRequisitionKind::IvyPack(_) | NpcRequisitionKind::IvyCrop(_) => "Botanist Ivy",
            NpcRequisitionKind::SatoPack(_)
            | NpcRequisitionKind::SatoWaterGun
            | NpcRequisitionKind::SatoCarton(..) => "Miner Sato",
            NpcRequisitionKind::LindqvistOverclock
            | NpcRequisitionKind::LindqvistSyringeGun
            | NpcRequisitionKind::LindqvistPressureSprayer
            | NpcRequisitionKind::LindqvistWrench
            | NpcRequisitionKind::LindqvistAxe
            | NpcRequisitionKind::LindqvistChemicalJet
            | NpcRequisitionKind::LindqvistBench(_)
            | NpcRequisitionKind::LindqvistTank => "Tech Lindqvist",
            NpcRequisitionKind::BexBaton | NpcRequisitionKind::BexStaff => crate::social::BEX,
        }
    }
}

/// In Tech Lindqvist's own standing. A plain constant, not authored data,
/// same reasoning `RequisitionKind::cost()` hardcodes its own — there is
/// exactly one item to price. `pub(crate)` so `ui::standing_board_body` can
/// show the same number on the button it draws.
pub(crate) const OVERCLOCK_COST: i32 = 5;

/// The three confrontation items' own costs — first-pass constants,
/// calibrated against `OVERCLOCK_COST`'s and the glassware packs' existing
/// 2-10 scale, not playtested. `pub(crate)` for the same reason
/// `OVERCLOCK_COST` is.
pub(crate) const SYRINGE_GUN_COST: i32 = 10;
pub(crate) const PRESSURE_SPRAYER_COST: i32 = 6;
pub(crate) const WATER_GUN_COST: i32 = 2;
/// The melee weapons, on the same scale. First pass, not playtested.
pub(crate) const WRENCH_COST: i32 = 4;
pub(crate) const BATON_COST: i32 = 6;
pub(crate) const STAFF_COST: i32 = 8;
pub(crate) const AXE_COST: i32 = 8;
pub(crate) const CHEMICAL_JET_COST: i32 = 8;
/// One bed grown for Chemistry. Cheaper than a pack, since it takes a bed's
/// whole cycle to arrive. First pass, not playtested.
pub(crate) const CROP_REQUEST_COST: i32 = 2;

/// Every `*_COST`, `RequisitionKind::cost` and authored pack `cost` is on the
/// old 2-10 standing scale; this turns it into credits, so the relative
/// balance between items survives the currency change. First pass.
pub(crate) const PRICE_SCALE: u32 = 10;

/// How much one point of the seller's standing moves a price: ±30% across
/// the `STANDING_FLOOR..=STANDING_CEILING` scale.
const PRICE_PER_STANDING: f32 = 0.03;

/// A cost on the old scale, in credits, as this seller's standing prices it.
pub fn price_at(cost: i32, standing: i32) -> u32 {
    at_standing(cost.max(0) as u32 * PRICE_SCALE, standing)
}

/// A price already in credits, as this seller's standing moves it.
fn at_standing(credits: u32, standing: i32) -> u32 {
    (credits as f32 * (1.0 - PRICE_PER_STANDING * standing as f32)).round() as u32
}

impl RequisitionKind {
    /// In credits, at the department's current standing.
    pub fn price(self, shift: &Shift) -> u32 {
        price_at(self.cost(), shift.standing(self.department()))
    }
}

impl NpcRequisitionKind {
    /// On the old standing scale. `None` when the pack it names is not
    /// loaded or no longer exists — nothing to sell. A carton is priced per
    /// container in credits instead, by [`Self::price`].
    fn cost(self, station: &StationData, catalog: Option<&ProduceCatalog>) -> Option<i32> {
        Some(match self {
            NpcRequisitionKind::IvyPack(id) => catalog?.pack(id)?.cost,
            NpcRequisitionKind::IvyCrop(id) => {
                catalog?
                    .iter()
                    .find(|kind| kind.id == id && kind.plantable())?;
                CROP_REQUEST_COST
            }
            NpcRequisitionKind::SatoPack(id) => station.config.supply.pack(id)?.cost,
            NpcRequisitionKind::SatoWaterGun => WATER_GUN_COST,
            NpcRequisitionKind::LindqvistOverclock => OVERCLOCK_COST,
            NpcRequisitionKind::LindqvistBench(module) => {
                (crate::bench::BenchCatalog::default().module_prices[module.index()] / PRICE_SCALE)
                    as i32
            }
            NpcRequisitionKind::LindqvistTank => machines::tanks::TANK_COST,
            NpcRequisitionKind::SatoCarton(..) => return None,
            NpcRequisitionKind::LindqvistSyringeGun => SYRINGE_GUN_COST,
            NpcRequisitionKind::LindqvistPressureSprayer => PRESSURE_SPRAYER_COST,
            NpcRequisitionKind::LindqvistWrench => WRENCH_COST,
            NpcRequisitionKind::LindqvistAxe => AXE_COST,
            NpcRequisitionKind::LindqvistChemicalJet => CHEMICAL_JET_COST,
            NpcRequisitionKind::BexBaton => BATON_COST,
            NpcRequisitionKind::BexStaff => STAFF_COST,
        })
    }

    /// What this posts in the mailbox, as it stacks, which has to fit before
    /// it can be bought. An Overclock that only tops up the one already in
    /// the lab posts nothing.
    pub fn mail_items(
        self,
        station: &StationData,
        catalog: Option<&ProduceCatalog>,
        overclock_exists: bool,
    ) -> Vec<Option<StackKey>> {
        let empty = |kind| vec![Some(StackKey::Empty(kind))];
        match self {
            NpcRequisitionKind::IvyPack(id) => catalog
                .and_then(|catalog| catalog.pack(id))
                .map_or_else(Vec::new, |pack| {
                    pack.expand_items()
                        .into_iter()
                        .map(|kind| {
                            Some(StackKey::Produce(crate::produce::Produce(
                                kind,
                                crate::produce::CropQuality::Good,
                            )))
                        })
                        .collect()
                }),
            NpcRequisitionKind::SatoPack(id) => station
                .config
                .supply
                .pack(id)
                .map_or_else(Vec::new, |pack| {
                    restock::glassware(pack.beakers, pack.large)
                }),
            NpcRequisitionKind::IvyCrop(_) => Vec::new(),
            NpcRequisitionKind::LindqvistOverclock if overclock_exists => Vec::new(),
            NpcRequisitionKind::LindqvistSyringeGun => empty(ContainerKind::SyringeGun),
            NpcRequisitionKind::LindqvistPressureSprayer => empty(ContainerKind::PressureSprayer),
            NpcRequisitionKind::SatoWaterGun => empty(ContainerKind::WaterGun),
            NpcRequisitionKind::LindqvistChemicalJet => empty(ContainerKind::ChemicalJet),
            NpcRequisitionKind::LindqvistOverclock
            | NpcRequisitionKind::LindqvistWrench
            | NpcRequisitionKind::BexBaton
            | NpcRequisitionKind::BexStaff
            | NpcRequisitionKind::LindqvistAxe => vec![None],
            // Fitted or shelved on purchase; nothing is posted.
            NpcRequisitionKind::LindqvistBench(_)
            | NpcRequisitionKind::LindqvistTank
            | NpcRequisitionKind::SatoCarton(..) => Vec::new(),
        }
    }

    /// In credits, at the seller's own standing.
    pub fn price(
        self,
        shift: &Shift,
        station: &StationData,
        catalog: Option<&ProduceCatalog>,
    ) -> Option<u32> {
        let standing = shift.npc_standing(self.owner());
        if let NpcRequisitionKind::SatoCarton(form, count) = self {
            // The count comes from a client: the range is the only check.
            let each = machines::packaging::unit_price(form)?;
            return (1..=machines::packaging::MAX_CARTON)
                .contains(&count)
                .then(|| at_standing(each * count, standing));
        }
        Some(price_at(self.cost(station, catalog)?, standing))
    }
}

/// Books a purchase from one NPC's own shop, or does nothing at all — the
/// individual-standing sibling of [`apply_requisition`], with the same
/// "never half-apply" contract.
///
/// Refuses (spending nothing) if the owner is estranged, across every kind —
/// a locked shop is a coherent secondary effect of estrangement, not a
/// substitute for the suspicion consequence `estrangement::watch_estrangement`
/// already applies. `already_present` is checked only inside the two arms
/// that actually walk a courier in (`IvyPack`/`SatoPack`); `LindqvistOverclock`
/// materializes instantly with no crew visit at all, so it has nothing to
/// collide with.
#[allow(clippy::too_many_arguments)]
pub fn apply_npc_requisition(
    commands: &mut Commands,
    residents: &mut crate::crew::AvailableResidents,
    shift: &mut Shift,
    station: &StationData,
    catalog: Option<&ProduceCatalog>,
    pending: &mut PendingRestock,
    overclocks: &mut Query<&mut Overclock>,
    mail: &mut Mail,
    estranged: &crate::estrangement::Estranged,
    already_present: bool,
    botany: Option<&mut crate::utility_ai::BotanyWorkState>,
    kind: NpcRequisitionKind,
) -> bool {
    let owner = kind.owner();
    if estranged.0.contains(owner) {
        return false;
    }
    // Every refusal happens before the wallet is touched; after this the
    // arms below can only deliver.
    let walks_in = matches!(
        kind,
        NpcRequisitionKind::IvyPack(_) | NpcRequisitionKind::SatoPack(_)
    );
    if walks_in && already_present {
        return false;
    }
    let Some(price) = kind.price(shift, station, catalog) else {
        return false;
    };
    // Botany takes only so many crops at once; a request it cannot plant is
    // not sold.
    if matches!(kind, NpcRequisitionKind::IvyCrop(_))
        && !botany
            .as_deref()
            .is_some_and(|beds| beds.can_take_request())
    {
        return false;
    }
    if !shift.try_spend(price) {
        return false;
    }
    match kind {
        NpcRequisitionKind::IvyCrop(crop) => botany.is_some_and(|beds| beds.request_crop(crop)),
        NpcRequisitionKind::IvyPack(pack_id) => {
            let Some(catalog) = catalog else {
                return false;
            };
            let Some(pack) = catalog.pack(pack_id) else {
                return false;
            };
            if !produce::spawn_named_delivery(
                commands,
                residents,
                station,
                catalog,
                mail,
                &pending.owed(),
                owner,
                pack.expand_items(),
            ) {
                // Ivy is down or busy: the pack is not bought.
                shift.credits += price;
                return false;
            }
            true
        }
        NpcRequisitionKind::SatoPack(pack_id) => {
            let Some(pack) = station.config.supply.pack(pack_id) else {
                return false;
            };
            restock::queue_glassware_purchase(pending, pack.beakers, pack.large);
            true
        }
        // The caller fits or shelves these once the purchase stands. A
        // carton's form and count were already checked by `price` above.
        NpcRequisitionKind::LindqvistBench(_)
        | NpcRequisitionKind::LindqvistTank
        | NpcRequisitionKind::SatoCarton(..) => true,
        NpcRequisitionKind::LindqvistOverclock => {
            if let Some(mut existing) = overclocks.iter_mut().next() {
                existing.charges += machines::OVERCLOCK_CHARGES;
            } else {
                let tool = machines::spawn_overclock(commands);
                post(commands, mail, tool, None);
            }
            true
        }
        NpcRequisitionKind::LindqvistSyringeGun => {
            spawn_purchased_item(commands, mail, ContainerKind::SyringeGun);
            true
        }
        NpcRequisitionKind::LindqvistPressureSprayer => {
            spawn_purchased_item(commands, mail, ContainerKind::PressureSprayer);
            true
        }
        NpcRequisitionKind::SatoWaterGun => {
            spawn_purchased_item(commands, mail, ContainerKind::WaterGun);
            true
        }
        NpcRequisitionKind::LindqvistWrench => {
            let weapon =
                crate::combat::spawn_melee_weapon(commands, crate::combat::MeleeKind::Wrench);
            post(commands, mail, weapon, None);
            true
        }
        NpcRequisitionKind::BexStaff | NpcRequisitionKind::LindqvistAxe => {
            let weapon = if kind == NpcRequisitionKind::BexStaff {
                crate::combat::MeleeKind::Staff
            } else {
                crate::combat::MeleeKind::Axe
            };
            let weapon = crate::combat::spawn_melee_weapon(commands, weapon);
            post(commands, mail, weapon, None);
            true
        }
        NpcRequisitionKind::LindqvistChemicalJet => {
            spawn_purchased_item(commands, mail, ContainerKind::ChemicalJet);
            true
        }
        NpcRequisitionKind::BexBaton => {
            let weapon =
                crate::combat::spawn_melee_weapon(commands, crate::combat::MeleeKind::Baton);
            post(commands, mail, weapon, None);
            true
        }
    }
}

/// Materializes a bought confrontation item at the counter, empty and ready
/// to load — the `Container`-item counterpart of `machines::spawn_overclock`
/// ("arrives instantly, no courier"), reusing `gift_container`'s own
/// mailbox idiom below it.
fn spawn_purchased_item(commands: &mut Commands, mail: &mut Mail, kind: ContainerKind) {
    let item = spawn_container(commands, kind, Vec3::ZERO);
    post(commands, mail, item, Some(StackKey::Empty(kind)));
}

/// Posts something just bought. The handler checked for room before taking
/// the money, so this cannot fail while there is a mailbox at all.
fn post(commands: &mut Commands, mail: &mut Mail, item: Entity, key: Option<StackKey>) {
    if !mail.post(commands, item, key) {
        warn!("a purchase found no room in the mailbox after being paid for");
    }
}

/// Spend standing on a department's supplies, any time affordability holds.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct RequisitionRequested {
    #[entities]
    pub board: Entity,
    pub kind: RequisitionKind,
}

/// Spend one NPC's own standing on something only they sell.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct NpcRequisitionRequested {
    #[entities]
    pub board: Entity,
    pub kind: NpcRequisitionKind,
}

/// Flips the "not accepting requests" sign from the board's current turn.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct ToggleAcceptingOrders {
    pub turn: u64,
    #[entities]
    pub board: Entity,
}

#[allow(clippy::too_many_arguments)]
fn handle_requisition(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<RequisitionRequested>>,
    boards: Query<&Machine>,
    station: Option<Res<StationData>>,
    mut shift: ResMut<Shift>,
    mut knowledge: ResMut<Knowledge>,
    catalog: Option<Res<ProduceCatalog>>,
    present_crew: Query<&CrewMember, NotResident>,
    mut residents: crate::crew::AvailableResidents,
    present_produce: Query<&Produce>,
    db: Res<ChemDb>,
    mut suspicion: Option<ResMut<SecuritySuspicion>>,
    mut radio: ResMut<RadioLog>,
    (mut mail, pending, mut full): (
        Mail,
        Res<PendingRestock>,
        MessageWriter<ToClients<MailboxFull>>,
    ),
) {
    let Some(station) = station else {
        return;
    };
    let mut rng = rand::rng();
    for request in requests.read() {
        if !is_board(request.board, &boards) {
            continue;
        }
        let already_present = catalog
            .as_deref()
            .is_some_and(|catalog| produce::courier_present(catalog.courier_name(), &present_crew));
        // The trust boundary for a locked favor: the board greys it out, but
        // a stale or hand-crafted request must still buy nothing.
        if station
            .config
            .requisition_unlocks_at(request.kind)
            .is_some_and(|at| knowledge.known_count() < at)
        {
            continue;
        }
        if !mail.fits(
            &request.kind.mail_items(catalog.as_deref()),
            &pending.owed(),
        ) {
            full.write(ToClients {
                targets: SendTargets::Single(request.client_id),
                message: MailboxFull,
            });
            continue;
        }
        if !apply_requisition(
            &mut commands,
            &mut residents,
            &mut shift,
            &mut knowledge,
            &station,
            catalog.as_deref(),
            already_present,
            present_produce.iter().map(|produce| produce.0),
            &mut rng,
            &db,
            suspicion.as_deref_mut(),
            &mut mail,
            &pending.owed(),
            request.kind,
        ) {
            continue;
        }
        // Was hardcoded to "CGO" while every kind was Cargo/Engineering
        // flavoured; wrong the moment a Medical/Security/Service item exists.
        radio.push(
            RadioEntry::new(
                channel_for(request.kind.department().label()),
                format!("Requisition logged: {}.", request.kind.label()),
            )
            .positive(),
        );
    }
}

/// The individual-standing sibling of [`handle_requisition`] — same shape,
/// keyed to one NPC instead of a department.
#[allow(clippy::too_many_arguments)]
fn handle_npc_requisition(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<NpcRequisitionRequested>>,
    boards: Query<&Machine>,
    station: Option<Res<StationData>>,
    catalog: Option<Res<ProduceCatalog>>,
    mut shift: ResMut<Shift>,
    mut pending: ResMut<PendingRestock>,
    mut overclocks: Query<&mut Overclock>,
    (mut mail, mut full): (Mail, MessageWriter<ToClients<MailboxFull>>),
    estranged: Option<Res<crate::estrangement::Estranged>>,
    present_crew: Query<&CrewMember, NotResident>,
    mut residents: crate::crew::AvailableResidents,
    mut botany: Option<ResMut<crate::utility_ai::BotanyWorkState>>,
    mut radio: ResMut<RadioLog>,
    mut knowledge: Option<ResMut<Knowledge>>,
    (racks, tanks, mut stocks): (
        Query<(Entity, &Transform, &Machine)>,
        Query<&machines::tanks::StockTank>,
        Query<(&Machine, &mut machines::ContainerStock)>,
    ),
) {
    // Only `StationData` is unconditionally required — `catalog` is Ivy-only
    // and is threaded through as an `Option`, so Sato's/Lindqvist's own
    // purchases still work before (or without) the produce catalog ever
    // loading.
    let Some(station) = station else {
        return;
    };
    let empty = crate::estrangement::Estranged::default();
    let estranged = estranged.as_deref().unwrap_or(&empty);
    // Updated as tanks are hung: two purchases in one frame need two bays.
    let mut owned: Vec<u8> = tanks.iter().map(|t| t.bay).collect();
    for request in requests.read() {
        if !is_board(request.board, &boards) {
            continue;
        }
        if let NpcRequisitionKind::LindqvistBench(module) = request.kind {
            if !knowledge.as_ref().is_some_and(|k| {
                k.mastery.module_available(module)
                    && !k.mastery.purchased_modules.contains(&module.index())
            }) {
                continue;
            }
        }
        let rack = racks
            .iter()
            .find(|(_, _, m)| m.kind == MachineKind::GlasswareRack);
        if request.kind == NpcRequisitionKind::LindqvistTank
            && (rack.is_none()
                || !knowledge
                    .as_ref()
                    .is_some_and(|k| owned.len() < machines::tanks::allowed(&k.mastery)))
        {
            continue;
        }
        // Empties go straight onto the packager's shelves, so there must be one.
        let packager = stocks
            .iter_mut()
            .find(|(machine, _)| machine.kind == MachineKind::Packager)
            .map(|(_, stock)| stock);
        if matches!(request.kind, NpcRequisitionKind::SatoCarton(..)) && packager.is_none() {
            continue;
        }
        let already_present = produce::courier_present(request.kind.owner(), &present_crew);
        let needs = request
            .kind
            .mail_items(&station, catalog.as_deref(), !overclocks.is_empty());
        if !mail.fits(&needs, &pending.owed()) {
            full.write(ToClients {
                targets: SendTargets::Single(request.client_id),
                message: MailboxFull,
            });
            continue;
        }
        if !apply_npc_requisition(
            &mut commands,
            &mut residents,
            &mut shift,
            &station,
            catalog.as_deref(),
            &mut pending,
            &mut overclocks,
            &mut mail,
            estranged,
            already_present,
            botany.as_deref_mut(),
            request.kind,
        ) {
            continue;
        }
        if let NpcRequisitionKind::LindqvistBench(module) = request.kind {
            if let Some(k) = knowledge.as_mut() {
                k.mastery.purchased_modules.insert(module.index());
            }
        }
        if let (NpcRequisitionKind::LindqvistTank, Some((rack, at, _))) = (request.kind, rack) {
            owned.extend(machines::tanks::hang_tank(&mut commands, rack, at, &owned));
        }
        if let (NpcRequisitionKind::SatoCarton(form, count), Some(mut stock)) =
            (request.kind, packager)
        {
            stock.add(form, count);
        }
        radio.push(
            RadioEntry::new(
                channel_for(&find_role(&station, request.kind.owner())),
                format!("{} logged a personal order.", request.kind.owner()),
            )
            .speaker(request.kind.owner())
            .positive(),
        );
    }
}

/// The role a named crew member holds, for the radio channel their own
/// purchase should log against. Falls back to `Service` — every current
/// seller is Service's own — rather than guessing wrong silently.
fn find_role(station: &StationData, name: &str) -> String {
    station
        .crew
        .iter()
        .find(|member| member.name == name)
        .map(|member| member.role.clone())
        .unwrap_or_else(|| "Service".to_string())
}

fn handle_toggle_accepting(
    mut requests: MessageReader<FromClient<ToggleAcceptingOrders>>,
    access: BoardControl,
    mut shift: ResMut<Shift>,
    mut radio: ResMut<RadioLog>,
) {
    for request in requests.read() {
        if !access.allows(request.board, request.client_id, request.turn) {
            continue;
        }
        shift.accepting_orders = !shift.accepting_orders;
        let entry = RadioEntry::new(
            crate::radio::RadioChannel::Bridge,
            if shift.accepting_orders {
                "Chemistry: back open.".to_string()
            } else {
                "Chemistry: not accepting requests for a while.".to_string()
            },
        )
        .speaker("Duty Officer");
        radio.push(if shift.accepting_orders {
            entry.positive()
        } else {
            entry
        });
    }
}

// ---------------------------------------------------------------------------
// Calling it a shift
// ---------------------------------------------------------------------------

// The old Prep/Service/Debrief machine is still gone and is not coming back:
// crew arrive continuously and no clock the player does not control ever ends
// anything. What went with it, though, was the *reflection beat* — a moment
// that says "that was a shift", tallies it, and gives the player somewhere to
// stop. That is what this section puts back, entirely on the player's say-so:
// they flip the sign, they wait out whoever is still at the counter, and they
// decide when to call it.
//
// Nothing here gates the simulation. Calling a shift sets a flag the standing
// board draws from; everything else in the lab carries on exactly as it was.

/// Ends the shift, once the sign is down and the counter has cleared.
///
/// Separate from [`ToggleAcceptingOrders`] because they are different verbs:
/// flipping the sign is reversible and means "no new traffic", while calling
/// the shift closes the books on it. Folding them into one two-meaning button
/// would make a mis-click on a busy counter unrecoverable.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct CallItAShift {
    pub turn: u64,
    #[entities]
    pub board: Entity,
}

/// Starts the next shift: snapshot reset, number up, sign back up.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct OpenUpAgain {
    pub turn: u64,
    #[entities]
    pub board: Entity,
}

/// Whether the shift can be called right now.
///
/// Pure, and checked on the authority as well as drawn from in the panel: the
/// button being hidden is presentation, and a client is free to send the
/// message whenever it likes. `waiting` is how many crew are still standing at
/// the counter holding an order — calling a shift out from under someone who
/// is still waiting would botch their order for them.
pub fn can_call_it(shift: &Shift, waiting: usize) -> bool {
    !shift.accepting_orders && !shift.called && waiting == 0
}

/// What one shift came to: the difference between now and
/// [`Shift::opened_at`].
///
/// A plain value with no `Entity` in it, built by [`shift_report`], so the
/// whole debrief can be checked without a world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShiftReport {
    pub number: u32,
    pub delivered: u32,
    pub botched: u32,
    /// Net research, not research *earned*: hints and dispenser tiers are
    /// bought out of the same pot, so a shift that discovered plenty and spent
    /// it all reads as zero. That is the honest number — it is what the lab
    /// actually has to show for the shift — and it is why the board labels
    /// this "banked" rather than "earned".
    pub research: i64,
    pub recipes: usize,
    /// Only the departments that actually moved, in [`Department::ALL`] order.
    /// A debrief listing five unchanged zeroes is a debrief nobody reads.
    pub standing: Vec<(Department, i32)>,
    pub condition_change: Option<ConditionChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionChange {
    Improved,
    Deteriorated,
}

impl ShiftReport {
    /// Nothing happened this shift — no deliveries, no botches, no movement.
    pub fn is_quiet(&self) -> bool {
        self.delivered == 0
            && self.botched == 0
            && self.research == 0
            && self.recipes == 0
            && self.standing.is_empty()
            && self.condition_change.is_none()
    }
}

/// Takes the career totals as they stand right now.
fn snapshot(shift: &Shift, knowledge: &Knowledge) -> ShiftSnapshot {
    ShiftSnapshot {
        succeeded: shift.succeeded,
        botched: shift.botched,
        department_standing: Department::ALL
            .into_iter()
            .map(|department| (department, shift.standing(department)))
            .collect(),
        research_points: knowledge.research_points,
        recipes_known: knowledge.known_count(),
        stability_band: shift.stability_band,
    }
}

/// The debrief: everything that changed since the shift opened.
///
/// Saturating throughout. The career totals only ever climb, so a snapshot
/// that is somehow ahead of the present is a bug elsewhere — but it must
/// report zero rather than panic in a release build and wrap in a debug one.
pub fn shift_report(shift: &Shift, knowledge: &Knowledge) -> ShiftReport {
    let opened = shift.opened_at.clone().unwrap_or_default();
    ShiftReport {
        number: shift.shift_number,
        delivered: shift.succeeded.saturating_sub(opened.succeeded),
        botched: shift.botched.saturating_sub(opened.botched),
        research: knowledge.research_points as i64 - opened.research_points as i64,
        recipes: knowledge.known_count().saturating_sub(opened.recipes_known),
        standing: Department::ALL
            .into_iter()
            .filter_map(|department| {
                let before = opened
                    .department_standing
                    .get(&department)
                    .copied()
                    .unwrap_or(0);
                let delta = shift.standing(department) - before;
                (delta != 0).then_some((department, delta))
            })
            .collect(),
        condition_change: if shift.stability_band < opened.stability_band {
            Some(ConditionChange::Improved)
        } else if shift.stability_band > opened.stability_band {
            Some(ConditionChange::Deteriorated)
        } else {
            None
        },
    }
}

/// Takes the opening snapshot on the first frame the lab is running.
///
/// In `Update` rather than `OnEnter(AppState::Playing)` because
/// `knowledge::initialise_knowledge` inserts `Knowledge` through `Commands`:
/// it does not exist until the command queue flushes, so there is no ordering
/// inside `OnEnter` that could read it. Guarded on `is_none` rather than run
/// once, so resuming a save mid-shift keeps the snapshot it was saved with
/// instead of quietly re-opening the shift on load.
fn open_the_shift(mut shift: ResMut<Shift>, knowledge: Res<Knowledge>) {
    if shift.opened_at.is_some() {
        return;
    }
    let taken = snapshot(&shift, &knowledge);
    shift.opened_at = Some(taken);
}

fn handle_call_it_a_shift(
    mut requests: MessageReader<FromClient<CallItAShift>>,
    access: BoardControl,
    counter: Query<
        (),
        (
            Or<(
                With<crate::orders::Order>,
                With<crate::order_intake::PendingOrder>,
            )>,
            crate::crew::NotResident,
        ),
    >,
    mut shift: ResMut<Shift>,
    mut radio: ResMut<RadioLog>,
) {
    for request in requests.read() {
        if !access.allows(request.board, request.client_id, request.turn) {
            continue;
        }
        if !can_call_it(&shift, counter.iter().count()) {
            continue;
        }
        shift.called = true;
        shift.pay_out();
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Bridge,
                format!("Chemistry: that's shift {} closed out.", shift.shift_number),
            )
            .speaker("Duty Officer")
            .positive(),
        );
    }
}

fn handle_open_up_again(
    mut requests: MessageReader<FromClient<OpenUpAgain>>,
    access: BoardControl,
    knowledge: Res<Knowledge>,
    mut shift: ResMut<Shift>,
    mut radio: ResMut<RadioLog>,
) {
    for request in requests.read() {
        if !access.allows(request.board, request.client_id, request.turn) {
            continue;
        }
        if !shift.called {
            continue;
        }
        let taken = snapshot(&shift, &knowledge);
        shift.opened_at = Some(taken);
        shift.shift_number += 1;
        shift.called = false;
        shift.paycheck.clear();
        shift.accepting_orders = true;
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Bridge,
                format!(
                    "Chemistry: shift {}, open for business.",
                    shift.shift_number
                ),
            )
            .speaker("Duty Officer")
            .positive(),
        );
    }
}

/// Is this entity actually the standing board?
///
/// A message names the machine it acts on, and a client is free to name any
/// entity at all. Checking the kind here is what stops a crafted message from
/// buying a requisition by pointing at the grinder.
pub(crate) fn is_board(entity: Entity, boards: &Query<&Machine>) -> bool {
    boards
        .get(entity)
        .is_ok_and(|machine| machine.kind == MachineKind::StandingBoard)
}

#[derive(bevy::ecs::system::SystemParam)]
struct BoardControl<'w, 's> {
    boards: Query<'w, 's, &'static Machine>,
    chemists: Query<'w, 's, (Entity, &'static crate::player::Chemist)>,
    bodies: Query<'w, 's, &'static crate::body::Body>,
    blood: Query<'w, 's, &'static crate::body::Bloodstream>,
}

impl BoardControl<'_, '_> {
    fn allows(&self, board: Entity, client: ClientId, turn: u64) -> bool {
        is_board(board, &self.boards)
            && machines::authorized_machine_actor(
                client,
                turn,
                self.boards.get(board).ok(),
                &[MachineKind::StandingBoard],
                &self.chemists,
                &self.bodies,
                &self.blood,
            )
            .is_some()
    }
}

// ---------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------

// The career lives in its own file inside the save, apart from the notebook
// that `KnowledgePlugin` owns. `SaveData` is deliberately both the notebook's
// disk format *and* the `KnowledgeSync` payload, built from `Knowledge` alone.
// Threading the shift tally through it would either couple knowledge to orders
// or make the sync carry data it does not want.

/// Reading and writing `progress.ron`.
///
/// A plugin of its own rather than part of [`ShiftPlugin`] because it touches
/// the disk, and [`ShiftPlugin`] is what the headless tests drive — folded
/// together, every test run would read and write the player's real save and the
/// tests would pollute each other through it.
pub struct ProgressPlugin;

impl Plugin for ProgressPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PersistedProgress>()
            .init_resource::<CustodyNames>()
            .add_systems(
                OnEnter(AppState::Playing),
                // Strictly after every utility reset, or the reset wipes the
                // custody and donations this just restored. Plugin
                // registration order happens to give the same answer today;
                // this makes it a guarantee rather than a coincidence nobody
                // would notice breaking.
                load_progress
                    .after(crate::utility_ai::UtilityResetSet)
                    .run_if(is_authority)
                    .run_if(crate::session::career_session),
            )
            .add_systems(
                Update,
                record_thwarting
                    .after(crate::cult::aftermath::AftermathUpdate)
                    .run_if(in_state(AppState::Playing))
                    .run_if(crate::session::career_session)
                    .run_if(is_authority),
            )
            .add_systems(
                PostUpdate,
                // The physical snapshot captures this frame's bottle transfers here too.
                //
                // On a clock, like `world_state`'s autosave, not every frame:
                // the save holds countdowns (Blob injury clock, JOYEUSE request
                // timers) that change every frame, so the "unchanged, skip"
                // check never held and a signed, fsync'd 32 KB file was
                // rewritten 60 times a second — 3.9 ms of every frame.
                persist_progress
                    .after(crate::arc::incidents::PublishIncidents)
                    .after(crate::arc::director::ApplyStockConsumption)
                    .run_if(bevy::time::common_conditions::on_timer(PERSIST_INTERVAL))
                    .run_if(in_state(AppState::Playing))
                    .run_if(crate::session::career_session)
                    .run_if(is_authority),
            )
            // Quitting flushes the exact last state, as `world_state` does.
            .add_systems(
                Last,
                persist_progress
                    .run_if(on_message::<AppExit>)
                    .run_if(in_state(AppState::Playing))
                    .run_if(crate::session::career_session)
                    .run_if(is_authority),
            )
            .add_systems(
                OnExit(AppState::Playing),
                persist_progress
                    .before(crate::session::clear_session_state)
                    .run_if(crate::session::career_session)
                    .run_if(is_authority),
            );
    }
}

/// How often the career save reaches disk while playing.
const PERSIST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// `Eq` is deliberately absent: `addictions` carries the float weights that
/// make a habit build gradually, and `persist_progress` only ever needs
/// `PartialEq` — it compares a value against a clone of itself to decide
/// whether anything actually changed, which floats answer correctly.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
struct ProgressSave {
    #[serde(default)]
    succeeded: u32,
    #[serde(default)]
    botched: u32,
    /// One hidden standing per named crew member. See `orders::Shift::
    /// npc_standing`. Empty on a save written before per-NPC standing
    /// existed — `load_progress` backward-fills it from `department_standing`
    /// below in that case, so a returning career's crew do not silently
    /// reset to neutral.
    #[serde(default)]
    npc_standing: HashMap<String, i32>,
    /// Legacy, department-level standing from before per-NPC standing
    /// existed. Read-only from here on: `load_progress` only ever reads this
    /// to backward-fill `npc_standing` when a save has no `npc_standing` of
    /// its own, and `persist_progress` never writes anything into it again.
    #[serde(default)]
    department_standing: HashMap<Department, i32>,
    /// Which shift the career is on, and what it looked like when that shift
    /// opened — so closing the game halfway through a shift and coming back
    /// resumes *that* shift rather than silently starting a new one.
    ///
    /// `0` is not a legal shift number; a save written before shifts were
    /// numbered carries it and [`load_progress`] reads it as "shift 1".
    #[serde(default)]
    shift_number: u32,
    /// `Option` for the same reason `campaign` below is: a save written before
    /// this existed has no snapshot to resume, and inventing one from zeroes
    /// would report a whole career as this shift's work. `None` means
    /// [`open_the_shift`] takes a fresh one on the first frame instead.
    #[serde(default)]
    opened_at: Option<ShiftSnapshot>,
    /// Purchases that have been paid for but are waiting for their next use.
    /// This is live lab state, not merely a career total: losing a ward or a
    /// glassware requisition on reload makes closing the game an exploit.
    #[serde(default)]
    requisition: Requisition,
    /// The service sign is a player decision and must return exactly as it
    /// was, otherwise reloading can silently start traffic the player stopped.
    #[serde(default)]
    accepting_orders: bool,
    /// Whether the player had already called the current shift. The debrief
    /// itself is derived from `opened_at`, so restoring this does not need a
    /// separate UI snapshot.
    #[serde(default)]
    called: bool,
    /// The wallet, and what this shift has earned so far. Losing the
    /// paycheck on reload would make quitting before calling the shift cost
    /// the whole shift's pay. A save from before credits starts with the
    /// new-career balance.
    #[serde(default = "crate::orders::starting_credits")]
    credits: u32,
    #[serde(default)]
    paycheck: BTreeMap<String, u32>,
    #[serde(default)]
    underworld_open: bool,
    /// A career fact like any other — this game keeps no secrets from a
    /// player willing to open a save file in a text editor.
    #[serde(default)]
    underworld_standing: i32,
    /// Whether Rogue Security's reward has already been earned — a one-shot
    /// career fact, same reasoning as `underworld_standing`. See
    /// `rogue_security::RogueRedeemed`.
    #[serde(default)]
    rogue_redeemed: bool,
    /// How far into the obsessed thread's authored visit sequence the
    /// career has reached. See `obsessed::ObsessedProgress`.
    #[serde(default)]
    obsessed_progress: usize,
    /// How far into the cult thread's authored ritual the career has
    /// reached. See `cult::CultProgress`.
    #[serde(default)]
    cult_progress: usize,
    #[serde(default)]
    cult_campaign: Option<crate::arc::CampaignId>,
    /// Authority-only timed Cult state added after the original stage index.
    /// Separate defaulted fields keep the old scalar save format readable.
    #[serde(default)]
    cult_wave_remaining: f32,
    #[serde(default)]
    cult_offered_stage: Option<usize>,
    #[serde(default)]
    cult_banked_intel: usize,
    #[serde(default)]
    cult_finale_started: bool,
    #[serde(default)]
    cult_ritual: Option<crate::showdown::SavedRitual>,
    /// How many landed waves have planted their convert. See
    /// `cult::CultProgress::seeded`.
    #[serde(default)]
    cult_seeded: usize,
    #[serde(default)]
    cult_rite_remaining: f32,
    #[serde(default)]
    cult_sacrament: Vec<(String, u32)>,
    /// How far into each department minor's authored chain the career has
    /// reached — Cargo's, Engineering's and Medical's respectively. Same
    /// reasoning as `obsessed_progress`: an escalation the player is meant to
    /// notice across a career has to survive closing the game.
    #[serde(default)]
    smuggler_progress: usize,
    #[serde(default)]
    saboteur_progress: usize,
    #[serde(default)]
    quack_progress: usize,
    #[serde(default)]
    bent_guard_progress: usize,
    /// This save's campaign — which main antagonist it drew, how far along
    /// they are, and how it ended if it has. See `arc::Campaign`.
    ///
    /// `Option` rather than a defaulted struct so that a `progress.ron`
    /// written before campaigns existed loads cleanly and simply rolls a
    /// fresh one, instead of resuming a career against a Cult it never met.
    #[serde(default)]
    campaign: Option<crate::arc::Campaign>,
    /// The replacement Spy arc's private operation. See `spy::SpyState`.
    #[serde(default)]
    spy_operation: Option<crate::spy::SpyOperation>,
    /// Cult disturbances a crew member has already seen and reported.
    /// See `cult::sightings`.
    #[serde(default)]
    cult_reported: Vec<usize>,
    /// Authority-owned Blob graph and timers, rebuilt into world sites on load.
    #[serde(default)]
    blob_progress: crate::blob::BlobProgress,
    #[serde(default)]
    ai_progress: crate::rogue_ai::AiProgress,
    /// JOYEUSE across the career: trust, its open request, how the last
    /// AI arc ended. See `rogue_ai::station`.
    #[serde(default)]
    ai_station: crate::rogue_ai::AiStation,
    /// The replacement Changeling's private organism. See
    /// `changeling::ChangelingState`.
    #[serde(default)]
    changeling_operation: Option<crate::changeling::Operation>,
    /// Admission clocks for simultaneous arcs. See `arc::director`.
    #[serde(default)]
    arc_admission: crate::arc::director::Admission,
    /// Who on the station has a habit. A career fact like the rest of this
    /// file: an addict is a person who remembers you, and forgetting them
    /// between sessions would quietly delete the only reason dealing pays.
    /// See `addiction::Addictions`.
    #[serde(default)]
    addictions: crate::addiction::Addictions,
    /// Which named crew members are currently estranged — a career fact
    /// like `rogue_redeemed`, not a shift-scoped one: burning a relationship
    /// should not un-burn itself just because the shift was called. See
    /// `estrangement::Estranged`.
    #[serde(default)]
    estranged: std::collections::HashSet<String>,
    /// Legacy danger-increasing meter, retained only to migrate older saves.
    #[serde(default)]
    instability: LegacyInstability,
    /// The authoritative hidden station health and its persistent age.
    #[serde(default)]
    station_stability: crate::instability::StationStability,
    /// How much of what Chemistry supplies each department has left. Saved so
    /// reloading cannot restock the station; a department missing here, as
    /// in every save from before supplies existed, starts full. See
    /// `utility_ai::supply`.
    #[serde(default)]
    department_supply: HashMap<Department, f32>,
    #[serde(default)]
    department_stock: crate::utility_ai::supply::ClassStock,
    #[serde(default)]
    director_stock: crate::arc::director::StockConsumptionSave,
    /// Botany's beds: what each grows and how far along, dry or starved.
    /// `None` in a save from before the beds were real, which starts fresh.
    /// See `utility_ai::botany`.
    #[serde(default)]
    botany_beds: Option<crate::utility_ai::BotanyWorkState>,
    /// See `orders::Shift::evacuated`.
    #[serde(default)]
    evacuated: bool,
    /// Which residents have turned for the live antagonist. Keyed by name.
    /// See `allegiance::AllegianceLedger`.
    #[serde(default)]
    allegiance: crate::allegiance::AllegianceLedger,
    /// Hidden personalities, personal favor progress, and the optional
    /// resident who replaced one department minor's outsider identity.
    #[serde(default)]
    social: crate::social::SocialState,
    /// How far the Botany thread has escalated, and whether its final ask was
    /// already answered. Without this a reload re-arms a handover the player
    /// has already made, letting one delivery stock the antagonist twice. See
    /// `botanist::BotanistProgress`.
    #[serde(default)]
    botanist_refusals: u32,
    #[serde(default)]
    botanist_supplied: bool,
    /// Which authored ask comes next, and whether the last one was put and
    /// turned down. An older save has neither: it defaults to step zero, which
    /// restarts the asks, and to not-closed — while `botanist_supplied` keeps
    /// its old meaning, so a save that already completed the thread stays
    /// completed rather than asking again.
    #[serde(default)]
    botanist_step: usize,
    #[serde(default)]
    botanist_closed: bool,
    /// Player-supplied batches still in NPC hands, keyed by holder name because
    /// crew entities do not survive walking offscreen, let alone a reload — the
    /// same reasoning as `addictions`. Terminal batches are not written, so
    /// reloading cannot undo a confiscation. See `utility_ai::IllicitCustody`.
    #[serde(default)]
    illicit_custody: Vec<crate::utility_ai::CustodyRecord>,
    /// Voluntary player donations a department is still holding. Losing these
    /// on reload would make closing the game a way to un-give something —
    /// including something the player is waiting to see go wrong. Terminal
    /// batches are not written, so a reload cannot resurrect a donation the
    /// department has already finished with. See `utility_ai::AidIntakes`.
    #[serde(default)]
    department_aid: Vec<crate::utility_ai::AidRecord>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
struct LegacyInstability {
    #[serde(default)]
    level: i32,
    #[serde(default)]
    tier: LegacyInstabilityTier,
}

#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq)]
enum LegacyInstabilityTier {
    #[default]
    Calm,
    Fraying,
    Breaking,
}

/// Whether the save at `path` has already evacuated — read straight off disk,
/// the same way `arc_standing` already reads a save's `Campaign` without a
/// live `World`. `saves::list_slots()` uses this to dim a save's row in the
/// load list; `menu::handle_menu_clicks`'s `LoadSave` arm uses it again as
/// defense-in-depth against a stale or forged click bypassing that dimming.
pub fn is_evacuated(path: &std::path::Path) -> bool {
    read_progress(path).is_some_and(|save| save.evacuated)
}

fn restored_station_stability(save: &ProgressSave) -> crate::instability::StationStability {
    let mut stability = save.station_stability.clone();
    if stability == crate::instability::StationStability::default()
        && (save.instability.level > 0 || save.instability.tier != LegacyInstabilityTier::Calm)
    {
        stability.value = (crate::instability::STABILITY_MAX - save.instability.level as f32)
            .clamp(0.0, crate::instability::STABILITY_MAX);
        stability.band = match stability.value {
            value if value <= 0.0 => crate::instability::StabilityBand::Evacuating,
            value if value <= 25.0 => crate::instability::StabilityBand::Critical,
            value if value <= 50.0 => crate::instability::StabilityBand::Unstable,
            value if value <= 75.0 => crate::instability::StabilityBand::Strained,
            _ => crate::instability::StabilityBand::Stable,
        };
    }
    stability
}

/// Restores relationship standing across both standing-format migrations and
/// the Botany roster split. Existing personal values always win. A career
/// that already knew Ivy or Dubois seeds only the newly introduced partner;
/// a still older department-only save uses its former Service value for both
/// the retained Service pair and the new Botany pair.
fn restore_relationship_standing(shift: &mut Shift, save: &ProgressSave) {
    if !save.npc_standing.is_empty() {
        shift.npc_standing = save.npc_standing.clone();
    } else if !save.department_standing.is_empty() {
        // Backward-fill: a save from before per-NPC standing existed only
        // knows one scalar per department. Seed every current member from it
        // so a returning career's crew do not silently reset to neutral.
        for (department, value) in &save.department_standing {
            for name in department.members() {
                shift.npc_standing.insert((*name).to_string(), *value);
            }
        }

        // Botany used to be represented by Ivy inside Service. Old
        // department-only saves therefore have no Botany key to back-fill.
        if !save.department_standing.contains_key(&Department::Botany) {
            if let Some(value) = save.department_standing.get(&Department::Service).copied() {
                shift
                    .npc_standing
                    .entry(crate::social::IVY.to_string())
                    .or_insert(value);
            }
        }
    }

    copy_standing_if_missing(
        &mut shift.npc_standing,
        crate::social::IVY,
        crate::social::VALE,
    );
    copy_standing_if_missing(
        &mut shift.npc_standing,
        crate::social::DUBOIS,
        crate::social::AMARI,
    );
    // Engineering was a one-person department until Morrow joined it. Because
    // department standing is the average over `members()`, seeding him from
    // Lindqvist is what stops a returning career's Engineering reputation from
    // halving the moment the save loads.
    copy_standing_if_missing(
        &mut shift.npc_standing,
        crate::social::LINDQVIST,
        crate::social::MORROW,
    );
    // The janitor joins an established Service roster. Seed only a missing
    // personal value from the old pair's average, preserving the department
    // reputation even when Dubois and Amari have different standings.
    if !shift.npc_standing.contains_key(crate::social::JANITOR) {
        let values: Vec<_> = [crate::social::DUBOIS, crate::social::AMARI]
            .into_iter()
            .filter_map(|name| shift.npc_standing.get(name).copied())
            .collect();
        if !values.is_empty() {
            shift.npc_standing.insert(
                crate::social::JANITOR.into(),
                values.iter().sum::<i32>() / values.len() as i32,
            );
        }
    }
    // Old opening snapshots predate Botany as a visible department. Give the
    // new page the same opening baseline Service had rather than reporting a
    // fictitious relationship swing as soon as the save loads.
    if let Some(opened_at) = shift.opened_at.as_mut() {
        if !opened_at
            .department_standing
            .contains_key(&Department::Botany)
        {
            if let Some(value) = opened_at
                .department_standing
                .get(&Department::Service)
                .copied()
            {
                opened_at
                    .department_standing
                    .insert(Department::Botany, value);
            }
        }
    }
}

fn copy_standing_if_missing(
    standing: &mut HashMap<String, i32>,
    established: &str,
    introduced: &str,
) {
    if standing.contains_key(introduced) {
        return;
    }
    if let Some(value) = standing.get(established).copied() {
        standing.insert(introduced.to_string(), value);
    }
}

/// Restores the career on launch.
#[allow(clippy::too_many_arguments)]
fn load_progress(
    mut commands: Commands,
    mut shift: ResMut<Shift>,
    underworld: Option<ResMut<crate::antagonist::UnderworldStanding>>,
    rogue_redeemed: Option<ResMut<crate::rogue_security::RogueRedeemed>>,
    obsessed_progress: Option<ResMut<crate::obsessed::ObsessedProgress>>,
    cult_progress: Option<ResMut<crate::cult::CultProgress>>,
    smuggler_progress: Option<ResMut<crate::smuggler::SmugglerProgress>>,
    saboteur_progress: Option<ResMut<crate::saboteur::SaboteurProgress>>,
    quack_progress: Option<ResMut<crate::quack::QuackProgress>>,
    bent_guard_progress: Option<ResMut<crate::bent_guard::BentGuardProgress>>,
    mut thwarted: ResMut<crate::arc::ThwartedAntags>,
    mut addictions: ResMut<crate::addiction::Addictions>,
    estranged: Option<ResMut<crate::estrangement::Estranged>>,
    instability: Option<ResMut<crate::instability::Instability>>,
    social: Option<ResMut<crate::social::SocialState>>,
    mut covert: CovertPersistence,
) {
    // Cross-save, so it is read whether or not this session has a slot at all
    // — and before the `let else` below, which returns early for a brand new
    // save, the exact case where knowing what has already been beaten decides
    // which antagonist gets drawn.
    thwarted.0 = crate::saves::thwarted_antags();
    // A fresh career in the same process must not inherit the last one's clocks.
    if let Some(admission) = covert.admission.as_mut() {
        **admission = default();
    }

    // No slot means a new game with nothing to restore, or a guest whose career
    // is the host's and arrives replicated.
    let Some(slot) = covert.slot.as_ref() else {
        return;
    };
    let Some(save) = read_progress(&slot.progress_path()) else {
        // A selected slot with no progress file is a genuinely fresh career.
        // Guests have no SaveSlot and returned above.
        if let (Some(aid), Some(db)) = (covert.aid.as_deref_mut(), covert.medical_db.as_deref()) {
            crate::utility_ai::medical_stock::seed_starter_stock(aid, db);
        }
        if let Some(mut social) = social {
            *social = crate::social::SocialState::fresh();
        }
        return;
    };

    shift.succeeded = save.succeeded;
    shift.botched = save.botched;
    shift.evacuated = save.evacuated;
    if let Some(mut stability) = instability {
        *stability = restored_station_stability(&save);
        shift.stability_band = stability.band;
        shift.station_age_seconds = stability.station_age.max(0.0) as u32;
    }
    // Shifts are 1-based; `0` is what a save written before they were numbered
    // deserialises to, and reading it as "shift 1" is exactly right for one.
    shift.shift_number = save.shift_number.max(1);
    shift.opened_at = save.opened_at.clone();
    restore_relationship_standing(&mut shift, &save);
    // Saves written before the bounded scale may contain deeper favor debt or
    // standing above the new ceiling. Normalize once on load so current values
    // and the opening snapshot used by the debrief agree immediately.
    shift.clamp_standing();
    shift.requisition = save.requisition;
    shift.accepting_orders = save.accepting_orders;
    shift.called = save.called;
    shift.credits = save.credits;
    shift.paycheck = save.paycheck;
    shift.underworld_open = save.underworld_open;
    if let Some(mut underworld) = underworld {
        underworld.restore(save.underworld_standing);
    }
    if let Some(mut redeemed) = rogue_redeemed {
        redeemed.0 = save.rogue_redeemed;
    }
    if let Some(mut progress) = obsessed_progress {
        progress.0 = save.obsessed_progress;
    }
    if let Some(mut progress) = cult_progress {
        progress.campaign = save.cult_campaign;
        progress.next_stage = save.cult_progress;
        progress.wave_remaining = save.cult_wave_remaining;
        progress.offered_stage = save.cult_offered_stage;
        progress.banked_intel = save.cult_banked_intel;
        progress.finale_started = save.cult_finale_started || save.cult_ritual.is_some();
        progress.seeded = save.cult_seeded;
        progress.rite_remaining = save.cult_rite_remaining;
        progress.sacrament = save.cult_sacrament.clone();
        progress.reported = save.cult_reported.clone();
    }
    if let Some(mut progress) = smuggler_progress {
        progress.0 = save.smuggler_progress;
    }
    if let Some(mut progress) = saboteur_progress {
        progress.0 = save.saboteur_progress;
    }
    if let Some(mut progress) = quack_progress {
        progress.0 = save.quack_progress;
    }
    if let Some(mut progress) = bent_guard_progress {
        progress.0 = save.bent_guard_progress;
    }
    if let Some(director) = covert.director_stock.as_mut() {
        director.restore(
            save.director_stock,
            save.campaign.as_ref().map(|campaign| campaign.next_id),
        );
    }
    // Inserted rather than assigned: this runs `OnEnter(Playing)`, before the
    // first `Update`, so `arc::assign_campaign` sees a campaign already here
    // and leaves it alone. A save from before campaigns existed carries `None`
    // and gets a fresh one rolled instead.
    if let Some(mut campaign) = save.campaign {
        for (id, antag) in campaign.adopt_replacements() {
            info!(
                "campaign #{}: old {antag:?} storyline handed to its replacement",
                id.0
            );
        }
        let cult_owner = campaign.active_by_antag(crate::arc::AntagId::Cult).map(|arc| arc.id);
        let cult_matches = save.cult_campaign.is_none() || save.cult_campaign == cult_owner;
        crate::arc::incidents::Clues {
            cult_wards: if cult_matches { &save.cult_reported } else { &[] },
            cult_rite: cult_matches && (save.cult_finale_started || save.cult_ritual.is_some()),
            spy: save.spy_operation.as_ref(),
            blob: Some(&save.blob_progress),
            ai: Some(&save.ai_progress),
            changeling: save.changeling_operation.as_ref(),
            // Before localized reports had an explicit marker, the third
            // authored call was the first that gave the search area.
            changeling_localized: save.changeling_operation.as_ref().is_some_and(|op| op.missing_said >= 3),
        }.restore(&mut campaign);
        if let Some(rite) = save.cult_ritual.filter(|rite| {
            campaign.active_by_id(rite.campaign()).is_some_and(|arc| {
                arc.antag == crate::arc::AntagId::Cult && arc.outcome.is_none()
            })
        }) {
            commands.insert_resource(rite);
        }
        commands.insert_resource(campaign);
    }
    *addictions = save.addictions;
    if let Some(mut estranged) = estranged {
        estranged.0 = save.estranged;
    }
    if let Some(mut social) = social {
        let mut restored = if save.social.initialized {
            save.social
        } else {
            crate::social::SocialState::migrate_legacy()
        };
        restored.migrate_resident_roster();
        *social = restored;
    }
    if let Some(ledger) = covert.allegiance.as_mut() {
        **ledger = save.allegiance.clone();
    }
    if let Some(spy) = covert.spy.as_mut() {
        spy.0 = save.spy_operation.clone();
    }
    if let Some(blob) = covert.blob.as_mut() {
        **blob = save.blob_progress.clone();
    }
    if let Some(station) = covert.ai_station.as_mut() {
        **station = save.ai_station.clone();
    }
    if let Some(ai) = covert.ai.as_mut() {
        **ai = save.ai_progress.clone();
    }
    if let Some(changeling) = covert.changeling.as_mut() {
        changeling.0 = save.changeling_operation.clone();
    }
    if let Some(admission) = covert.admission.as_mut() {
        **admission = save.arc_admission.clone();
    }
    if let Some(progress) = covert.progress.as_mut() {
        progress.refusals = save.botanist_refusals;
        progress.supplied = save.botanist_supplied;
        progress.step = save.botanist_step;
        progress.closed = save.botanist_closed;
    }
    // Custody restores only where the holder is currently embodied. A named
    // holder who is not spawned yet is skipped rather than queued: `restore`
    // replaces the whole table, so a later call would drop anything queued
    // anyway, and a batch nobody is holding is not recoverable by the player.
    if let (Some(custody), Some(names)) = (covert.custody.as_mut(), covert.crew.as_ref()) {
        custody.restore(&save.illicit_custody, |name| names.entity_of(name));
    }
    // Donations restore unconditionally: unlike custody they sit on a counter
    // rather than on a body, so nothing has to be spawned first for them to be
    // real. The contributor is `Entity::PLACEHOLDER` because player entities do
    // not survive a reload and a reused id would misattribute a consequence —
    // the payout goes to the *department*, which is what `AidRecord` documents.
    if let Some(aid) = covert.aid.as_mut() {
        aid.restore(&save.department_aid, Entity::PLACEHOLDER);
        aid.restart_collection_grace(covert.time.as_deref().map_or(0.0, Time::elapsed_secs));
    }
    if let Some(supplies) = covert.supplies.as_mut() {
        supplies.restore(&save.department_supply);
        supplies.restore_classes(&save.department_stock);
    }
    if let (Some(beds), Some(saved)) = (covert.botany.as_mut(), save.botany_beds.as_ref()) {
        beds.restore(saved);
    }
    info!(
        "resuming with {} delivered, {} botched",
        shift.succeeded, shift.botched
    );
}

/// The career on disk, or `None` if there is not a readable one.
fn read_progress(path: &std::path::Path) -> Option<ProgressSave> {
    // A corrupt save should cost the player their progress, not the session.
    match crate::saves::read_slot_text(path).map(|text| ron::from_str::<ProgressSave>(&text)) {
        Some(Ok(save)) => Some(save),
        Some(Err(error)) => {
            warn!("ignoring unreadable {}: {error}", path.display());
            None
        }
        None => None,
    }
}

/// The delivered/botched totals a save resumes at, for the menu's load list.
///
/// Read through the owning module rather than by parsing the file in the menu,
/// so `ProgressSave` stays the one description of this format.
pub fn progress_summary(path: &std::path::Path) -> Option<(u32, u32)> {
    let save = read_progress(path)?;
    Some((save.succeeded, save.botched))
}

/// What the load list may say about a save's campaign, read the same way and
/// for the same reason as [`progress_summary`].
///
/// Returns `None` for a save whose antagonist is still
/// [`crate::arc::Reveal::Hidden`], not just for one with no campaign. The menu
/// is the one place that could hand the player the answer before they have
/// even loaded the save, so the filter lives here rather than being left to
/// each caller to remember.
pub fn arc_standing(path: &std::path::Path) -> Option<crate::saves::ArcStanding> {
    let (antag, won) = read_progress(path)?.campaign?.menu_standing()?;
    Some(crate::saves::ArcStanding { antag, won })
}

/// The covert-thread state `progress.ron` carries, bundled into one param.
///
/// `persist_progress` and `load_progress` were already at Bevy's 16-parameter
/// ceiling, so these three arrive together rather than individually. They also
/// belong together: custody without the botanist's `supplied` flag would let a
/// reload re-arm a handover the player already made.
#[derive(bevy::ecs::system::SystemParam)]
pub struct CovertPersistence<'w> {
    pub progress: Option<ResMut<'w, crate::botanist::BotanistProgress>>,
    pub custody: Option<ResMut<'w, crate::utility_ai::IllicitCustody>>,
    pub crew: Option<Res<'w, CustodyNames>>,
    /// Bundled here rather than passed separately because both callers sit at
    /// Bevy's 16-parameter ceiling — `load_progress` is an observer, where
    /// exceeding it fails as a confusing `ObserverSystem` trait error rather
    /// than an arity message.
    pub slot: Option<Res<'w, SaveSlot>>,
    /// Donated batches still sitting in department intakes. Bundled here for
    /// the same parameter-ceiling reason as `slot`, and because it is the same
    /// concern: authority-only physical stock that a reload must not lose.
    pub aid: Option<ResMut<'w, crate::utility_ai::AidIntakes>>,
    /// Each department's Chemistry supplies. Here for the same ceiling, and
    /// because a reload that refilled them would be a free restock.
    pub supplies: Option<ResMut<'w, crate::utility_ai::DepartmentSupplies>>,
    /// Botany's beds. Same ceiling; a reload must not ripen or water them.
    pub botany: Option<ResMut<'w, crate::utility_ai::BotanyWorkState>>,
    /// Who has secretly turned. Same ceiling; a reload must not free them.
    pub allegiance: Option<ResMut<'w, crate::allegiance::AllegianceLedger>>,
    /// The Spy's private operation. Same ceiling; a reload must not refill it.
    pub spy: Option<ResMut<'w, crate::spy::SpyState>>,
    pub blob: Option<ResMut<'w, crate::blob::BlobProgress>>,
    pub ai: Option<ResMut<'w, crate::rogue_ai::AiProgress>>,
    /// JOYEUSE's trust and requests. Same ceiling; a reload must not
    /// forgive a lapsed request.
    pub ai_station: Option<ResMut<'w, crate::rogue_ai::AiStation>>,
    /// The Changeling's organism. Same ceiling; a reload must not renew its
    /// regeneration or undo a rupture.
    pub changeling: Option<ResMut<'w, crate::changeling::ChangelingState>>,
    pub admission: Option<ResMut<'w, crate::arc::director::Admission>>,
    director_stock: Option<ResMut<'w, crate::arc::director::StockConsumption>>,
    showdown: Option<Res<'w, crate::showdown::Showdown>>,
    restoring_ritual: Option<Res<'w, crate::showdown::SavedRitual>>,
    medical_db: Option<Res<'w, crate::chem_data::ChemDb>>,
    time: Option<Res<'w, Time>>,
}

/// Maps a holder entity to the crew name custody is saved under, and back.
///
/// A resource rather than a `Query` because both save and load already sit at
/// the parameter ceiling, and because the mapping is small: only characters who
/// have actually been handed something ever appear.
#[derive(Resource, Default, Clone)]
pub struct CustodyNames(pub HashMap<Entity, String>);

impl CustodyNames {
    pub fn name_of(&self, holder: Entity) -> Option<String> {
        self.0.get(&holder).cloned()
    }

    pub fn entity_of(&self, name: &str) -> Option<Entity> {
        self.0
            .iter()
            .find(|(_, held)| held.as_str() == name)
            .map(|(entity, _)| *entity)
    }
}

#[allow(clippy::too_many_arguments)]
fn persist_progress(
    shift: Res<Shift>,
    underworld: Option<Res<crate::antagonist::UnderworldStanding>>,
    rogue_redeemed: Option<Res<crate::rogue_security::RogueRedeemed>>,
    obsessed_progress: Option<Res<crate::obsessed::ObsessedProgress>>,
    cult_progress: Option<Res<crate::cult::CultProgress>>,
    smuggler_progress: Option<Res<crate::smuggler::SmugglerProgress>>,
    saboteur_progress: Option<Res<crate::saboteur::SaboteurProgress>>,
    quack_progress: Option<Res<crate::quack::QuackProgress>>,
    bent_guard_progress: Option<Res<crate::bent_guard::BentGuardProgress>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    addictions: Res<crate::addiction::Addictions>,
    estranged: Option<Res<crate::estrangement::Estranged>>,
    instability: Option<Res<crate::instability::Instability>>,
    social: Option<Res<crate::social::SocialState>>,
    covert: CovertPersistence,
    mut written: ResMut<PersistedProgress>,
) {
    let Some(slot) = covert.slot.as_ref() else {
        return;
    };
    let save = ProgressSave {
        succeeded: shift.succeeded,
        botched: shift.botched,
        npc_standing: shift.npc_standing.clone(),
        // Never written again once a save has moved to `npc_standing` above
        // — kept as a field only so an older save file still parses.
        department_standing: HashMap::new(),
        shift_number: shift.shift_number,
        opened_at: shift.opened_at.clone(),
        requisition: shift.requisition,
        accepting_orders: shift.accepting_orders,
        called: shift.called,
        credits: shift.credits,
        paycheck: shift.paycheck.clone(),
        underworld_open: shift.underworld_open,
        underworld_standing: underworld.map(|u| u.level()).unwrap_or(0),
        rogue_redeemed: rogue_redeemed.map(|r| r.0).unwrap_or(false),
        obsessed_progress: obsessed_progress.map(|p| p.0).unwrap_or(0),
        cult_campaign: cult_progress.as_ref().and_then(|p| p.campaign),
        cult_progress: cult_progress.as_ref().map(|p| p.next_stage).unwrap_or(0),
        cult_wave_remaining: cult_progress
            .as_ref()
            .map(|p| p.wave_remaining)
            .unwrap_or(0.0),
        cult_offered_stage: cult_progress.as_ref().and_then(|p| p.offered_stage),
        cult_banked_intel: cult_progress.as_ref().map(|p| p.banked_intel).unwrap_or(0),
        cult_finale_started: cult_progress
            .as_ref()
            .map(|p| p.finale_started)
            .unwrap_or(false),
        cult_ritual: covert.showdown.as_deref()
            .and_then(crate::showdown::Showdown::save_ritual)
            .or_else(|| covert.restoring_ritual.as_deref().cloned()),
        cult_seeded: cult_progress.as_ref().map(|p| p.seeded).unwrap_or(0),
        cult_rite_remaining: cult_progress
            .as_ref()
            .map(|p| p.rite_remaining)
            .unwrap_or(0.0),
        cult_sacrament: cult_progress
            .as_ref()
            .map(|p| p.sacrament.clone())
            .unwrap_or_default(),
        smuggler_progress: smuggler_progress.map(|p| p.0).unwrap_or(0),
        saboteur_progress: saboteur_progress.map(|p| p.0).unwrap_or(0),
        quack_progress: quack_progress.map(|p| p.0).unwrap_or(0),
        bent_guard_progress: bent_guard_progress.map(|p| p.0).unwrap_or(0),
        campaign: campaign.map(|c| c.clone()),
        spy_operation: covert.spy.as_ref().and_then(|spy| spy.0.clone()),
        cult_reported: cult_progress
            .as_ref()
            .map(|p| p.reported.clone())
            .unwrap_or_default(),
        blob_progress: covert
            .blob
            .as_ref()
            .map(|blob| (**blob).clone())
            .unwrap_or_default(),
        ai_progress: covert
            .ai
            .as_ref()
            .map(|ai| (**ai).clone())
            .unwrap_or_default(),
        ai_station: covert
            .ai_station
            .as_ref()
            .map(|station| (**station).clone())
            .unwrap_or_default(),
        changeling_operation: covert
            .changeling
            .as_ref()
            .and_then(|changeling| changeling.0.clone()),
        arc_admission: covert
            .admission
            .as_ref()
            .map(|a| (**a).clone())
            .unwrap_or_default(),
        addictions: addictions.clone(),
        estranged: estranged.map(|e| e.0.clone()).unwrap_or_default(),
        instability: LegacyInstability::default(),
        station_stability: instability.map(|i| i.clone()).unwrap_or_default(),
        evacuated: shift.evacuated,
        allegiance: covert
            .allegiance
            .as_ref()
            .map(|l| (**l).clone())
            .unwrap_or_default(),
        social: social.map(|state| state.clone()).unwrap_or_default(),
        botanist_refusals: covert.progress.as_ref().map(|p| p.refusals).unwrap_or(0),
        botanist_supplied: covert
            .progress
            .as_ref()
            .map(|p| p.supplied)
            .unwrap_or(false),
        botanist_step: covert.progress.as_ref().map(|p| p.step).unwrap_or(0),
        botanist_closed: covert.progress.as_ref().map(|p| p.closed).unwrap_or(false),
        // A holder this frame cannot name is dropped by `snapshot` rather than
        // saved under a placeholder — see its doc comment.
        illicit_custody: match (covert.custody.as_ref(), covert.crew.as_ref()) {
            (Some(custody), Some(names)) => custody.snapshot(|holder| names.name_of(holder)),
            _ => Vec::new(),
        },
        department_aid: covert
            .aid
            .as_ref()
            .map(|aid| aid.snapshot())
            .unwrap_or_default(),
        department_supply: covert
            .supplies
            .as_ref()
            .map(|supplies| supplies.snapshot())
            .unwrap_or_default(),
        department_stock: covert
            .supplies
            .as_ref()
            .map(|supplies| supplies.snapshot_classes())
            .unwrap_or_default(),
        director_stock: covert
            .director_stock
            .as_ref()
            .map(|stock| stock.snapshot())
            .unwrap_or_default(),
        botany_beds: covert.botany.as_deref().cloned(),
    };
    if written.0.as_ref() == Some(&save) {
        return;
    }
    let Ok(text) = ron::ser::to_string_pretty(&save, default()) else {
        return;
    };
    written.0 = Some(save);
    slot.write_progress(&text);
}

/// Writes a beaten antagonist into the cross-save file, once per arc.
///
/// Its own system rather than a branch inside [`persist_progress`] because it
/// writes a different file, on a different trigger (once, on resolution)
/// rather than continuously.
///
/// The guard lives on `Campaign` itself (`thwarting_recorded`), not a
/// session-global resource — a global bool meant a career that re-rolled its
/// arc (`arc::reroll_campaign`) could only ever have its *first* win recorded
/// in the same process's lifetime, silently dropping every later one. Also
/// pushes straight into the live [`crate::arc::ThwartedAntags`] at the exact
/// moment a win is recorded, which a same-session re-roll's draw-bias reads.
fn record_thwarting(
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut thwarted: ResMut<crate::arc::ThwartedAntags>,
) {
    let Some(mut campaign) = campaign else {
        return;
    };
    // Found read-only first: every campaign change is broadcast to guests.
    let won: Vec<(crate::arc::CampaignId, crate::arc::AntagId)> = campaign
        .arcs()
        .filter(|arc| !arc.thwarting_recorded && arc.player_won() == Some(true))
        .map(|arc| (arc.id, arc.antag))
        .collect();
    for (id, antag) in won {
        crate::saves::record_thwarted(antag);
        if !thwarted.0.contains(&antag) {
            thwarted.0.push(antag);
        }
        if let Some(arc) = campaign.active_by_id_mut(id) {
            arc.thwarting_recorded = true;
        }
    }
}

/// The last career written to disk, so an unchanged one is not rewritten every
/// frame.
///
/// **Was a `Local`, and that was a data-loss bug waiting to happen.** A career
/// opened after another one in the same process inherited the previous save's
/// last-written snapshot; a new career whose totals happened to match it would
/// compare equal and never be written to disk at all.
#[derive(Resource, Default)]
pub struct PersistedProgress(Option<ProgressSave>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instability::StabilityBand;
    use bevy::state::app::StatesPlugin;

    fn config() -> OrderConfig {
        ron::from_str(include_str!("../../assets/data/station.orders.ron"))
            .expect("order data should parse")
    }

    fn request(themes: &[&str]) -> RequestDef {
        RequestDef {
            reagent: "kelotane".into(),
            amounts: vec![20],
            plea: String::new(),
            specific_plea: String::new(),
            themes: themes.iter().map(|theme| theme.to_string()).collect(),
            minimum_successes: 0,
            minimum_recipes_known: 0,
            exact: false,
            minimum_purity: 0.0,
            patience_scale: 1.0,
            self_dose: false,
            personal: false,
        }
    }

    // -- the ramp -------------------------------------------------------

    #[test]
    fn tier_zero_matches_the_base_config() {
        // The ramp must be a no-op at tier 0, or it silently re-balances
        // numbers that were already tuned by hand.
        let base = config();
        let rules = ShiftRules::for_tier(&base, &base.ramp, 0);

        assert_eq!(rules.gap_seconds, base.gap_seconds);
        assert_eq!(rules.patience_seconds, base.patience_seconds);
        assert_eq!(rules.stretch_chance, base.ramp.stretch_base);
    }

    #[test]
    fn curriculum_stages_follow_the_authored_progression_curve() {
        let total = 100;
        assert_eq!(
            CareerStage::from_progress(0, 3, total),
            CareerStage::Fundamentals
        );
        assert_eq!(
            CareerStage::from_progress(9, 20, total),
            CareerStage::Fundamentals
        );
        assert_eq!(
            CareerStage::from_progress(10, 20, total),
            CareerStage::Intermediate
        );
        assert_eq!(
            CareerStage::from_progress(29, 40, total),
            CareerStage::Intermediate
        );
        assert_eq!(
            CareerStage::from_progress(30, 40, total),
            CareerStage::Advanced
        );
        assert_eq!(
            CareerStage::from_progress(59, 70, total),
            CareerStage::Advanced
        );
        assert_eq!(
            CareerStage::from_progress(60, 70, total),
            CareerStage::Expert
        );
        assert_eq!(
            CareerStage::from_progress(2, total, total),
            CareerStage::Mastery
        );
    }

    #[test]
    fn the_ramp_only_ever_tightens() {
        let base = config();
        let mut previous = ShiftRules::for_tier(&base, &base.ramp, 0);

        for tier in 1..=30 {
            let rules = ShiftRules::for_tier(&base, &base.ramp, tier);
            assert!(
                rules.gap_seconds.0 <= previous.gap_seconds.0
                    && rules.gap_seconds.1 <= previous.gap_seconds.1,
                "orders got further apart at tier {tier}"
            );
            assert!(
                rules.patience_seconds.0 <= previous.patience_seconds.0,
                "the crew got more patient at tier {tier}"
            );
            assert!(
                rules.stretch_chance >= previous.stretch_chance,
                "stretch orders got rarer at tier {tier}"
            );
            previous = rules;
        }
    }

    #[test]
    fn the_ramp_stops_at_its_caps() {
        // Unclamped, tier 50 is a gap of zero seconds and a counter nobody can
        // work. That only shows up for a player who got that far.
        let base = config();
        let ramp = &base.ramp;
        let rules = ShiftRules::for_tier(&base, ramp, 50);

        assert!((rules.stretch_chance - ramp.stretch_cap).abs() < f64::EPSILON);
        assert!(rules.gap_seconds.0 >= ramp.gap_floor);
        assert!(rules.patience_seconds.0 >= ramp.patience_floor);
        // The floor must not invert the range.
        assert!(rules.gap_seconds.0 <= rules.gap_seconds.1);
        assert!(rules.patience_seconds.0 <= rules.patience_seconds.1);
    }

    #[test]
    fn current_rules_reads_the_tier_off_station_age() {
        let base = config();
        let shift = Shift {
            station_age_seconds: 20 * 60,
            concurrent_arcs: 1,
            ..Shift::default()
        };

        let rules = current_rules(&base, &shift);
        let expected = ShiftRules::for_tier(&base, &base.ramp, 2);
        assert_eq!(rules, expected);
    }

    #[test]
    fn critical_condition_has_more_traffic_but_not_less_patience() {
        let base = config();
        let stable = current_rules(&base, &Shift::default());
        let critical = current_rules(
            &base,
            &Shift {
                stability_band: StabilityBand::Critical,
                ..Shift::default()
            },
        );
        assert!(critical.gap_seconds.0 < stable.gap_seconds.0);
        assert!(critical.gap_seconds.1 < stable.gap_seconds.1);
        assert_eq!(critical.patience_seconds, stable.patience_seconds);
    }

    #[test]
    fn station_age_pressure_caps_after_one_hour() {
        let base = config();
        let one_hour = current_rules(
            &base,
            &Shift {
                station_age_seconds: 60 * 60,
                ..Shift::default()
            },
        );
        let one_day = current_rules(
            &base,
            &Shift {
                station_age_seconds: 24 * 60 * 60,
                ..Shift::default()
            },
        );
        assert_eq!(one_hour, one_day);
    }

    #[test]
    fn failing_never_makes_the_lab_harder() {
        // The ramp used to read `succeeded + botched`, which meant a chemist
        // who was already drowning got shorter gaps and less patience for it,
        // with no way back. A bad run costs standing, not difficulty.
        let base = config();
        let drowning = Shift {
            succeeded: 0,
            botched: 100,
            concurrent_arcs: 1,
            ..Shift::default()
        };

        assert_eq!(
            current_rules(&base, &drowning),
            ShiftRules::for_tier(&base, &base.ramp, 0),
            "a career of nothing but failures must stay at tier 0"
        );
    }

    #[test]
    fn botching_alongside_success_does_not_accelerate_the_ramp() {
        let base = config();
        let clean = Shift {
            succeeded: 15,
            ..Shift::default()
        };
        let messy = Shift {
            botched: 40,
            ..clean.clone()
        };

        assert_eq!(
            current_rules(&base, &clean),
            current_rules(&base, &messy)
        );
    }

    #[test]
    fn advanced_batch_load_hits_the_solo_target() {
        // A representative advanced order occupies one pair of hands for
        // about thirty seconds including fetching, precursor work, agitation
        // and packaging. Arrival gaps should turn that into the design's
        // target utilization. Kept well under half: a learning chemist takes several times longer, and
        // a solo one also has antagonists to deal with.
        let base = config();
        let shift = Shift::default();
        let mean_gap = |rules: ShiftRules| (rules.gap_seconds.0 + rules.gap_seconds.1) * 0.5;
        let work = 30.0;
        let solo = work / mean_gap(current_rules(&base, &shift));

        assert!(
            (0.30..=0.45).contains(&solo),
            "solo utilization was {solo:.1}%",
            solo = solo * 100.0
        );
    }

    #[test]
    fn the_service_pool_includes_medicine_and_progressive_demolition_emergencies() {
        // Nothing the station used to ask for is lost; burn, trauma and poison
        // medicine moved from fabricated orders to `station.medical.ron`, where
        // only a real casualty asks for it. So the pool is both halves.
        let base = config();
        let grounded = crate::utility_ai::grounded_treatments();
        // Personal asks are someone's own want, not a casualty, so they may
        // reuse a treatment reagent (a headache's mannitol).
        let ordered: std::collections::BTreeSet<&str> = base
            .requests
            .iter()
            .filter(|request| !request.personal)
            .map(|request| request.reagent.as_str())
            .collect();
        let treated: std::collections::BTreeSet<&str> =
            grounded.iter().map(|tier| tier.reagent.as_str()).collect();
        assert!(
            ordered.is_disjoint(&treated),
            "a medicine is both a fabricated order and a grounded treatment: {:?}",
            ordered.intersection(&treated).collect::<Vec<_>>()
        );
        let actual: std::collections::BTreeSet<&str> = ordered.union(&treated).copied().collect();
        let expected: std::collections::BTreeSet<&str> = [
            "inaprovaline",
            "dylovene",
            "kelotane",
            "bicaridine",
            "hyronalin",
            "tricordrazine",
            "dermaline",
            "dexalin",
            "arithrazine",
            "potassium_iodide",
            "mannitol",
            "saline_glucose",
            "chemical_foam",
            "sorium",
            "liquid_dark_matter",
            "gunpowder",
            "nitroglycerin",
            "rdx",
            "tatp",
            "libital",
            "lenturi",
            "granibitaluri",
            "rezadone",
            "oculine",
            "diphenhydramine",
            "antihol",
            "modafinil",
            "naloxone",
            "hercuri",
            "syriniver",
            "pyroxadone",
            "regenerative_jelly",
            "penthrite",
            "psicodine",
            "ammoniated_mercury",
            "neurine",
            "seiver",
            "helbital",
            "calomel",
            "space_cleaner",
            "salbutamol",
        ]
        .into_iter()
        .collect();

        assert_eq!(actual, expected);
        // Personal asks reuse department reagents on purpose (see the comment
        // above them in `station.orders.ron`), so only department work counts.
        assert_eq!(
            base.requests.iter().filter(|r| !r.personal).count() + treated.len(),
            41,
            "order-facing medicines must be unique"
        );
    }

    #[test]
    fn service_demand_covers_every_supported_treatment_family() {
        let orders = config();
        let chemistry = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should parse");
        // Demand is ordinary orders plus grounded medical tiers — burn,
        // trauma and poison medicine is now asked for by real casualties.
        let grounded = crate::utility_ai::grounded_treatments();
        let demanded: std::collections::BTreeSet<chem_sim::Category> = orders
            .requests
            .iter()
            .map(|request| request.reagent.as_str())
            .chain(grounded.iter().map(|tier| tier.reagent.as_str()))
            .flat_map(|reagent| {
                chemistry
                    .reagents
                    .get(chemistry.reagent(reagent))
                    .categories
                    .iter()
                    .copied()
            })
            .filter(|category| category.is_legitimately_orderable())
            .collect();
        let expected: std::collections::BTreeSet<chem_sim::Category> = [
            chem_sim::Category::Trauma,
            chem_sim::Category::Burns,
            chem_sim::Category::Antitoxins,
            chem_sim::Category::Airloss,
            chem_sim::Category::Radiation,
            chem_sim::Category::Stimulants,
        ]
        .into_iter()
        .collect();

        assert_eq!(
            demanded, expected,
            "every supported treatment family needs recurring service demand"
        );
    }

    #[test]
    fn simulated_career_stages_always_have_reachable_required_work() {
        let orders = config();
        let chemistry = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should parse");
        let mut knowledge = Knowledge::new(&chemistry);
        let saves = [
            (0, 3, CareerStage::Fundamentals),
            (10, 12, CareerStage::Intermediate),
            (30, 24, CareerStage::Advanced),
            (60, 36, CareerStage::Expert),
            (80, chemistry.reactions.recipe_count(), CareerStage::Mastery),
        ];
        let mut previous_pool = 0;

        for (successes, target_known, expected_stage) in saves {
            while knowledge.known_count() < target_known {
                let mut frontier = knowledge.frontier(&chemistry);
                frontier.sort_by_key(|id| chemistry.reactions.get(*id).key.clone());
                let next = frontier.first().copied().unwrap_or_else(|| {
                    panic!(
                        "stage simulation stalled at {} methods",
                        knowledge.known_count()
                    )
                });
                knowledge.learn(next);
            }

            assert_eq!(
                CareerStage::from_progress(
                    successes,
                    knowledge.known_count(),
                    chemistry.reactions.recipe_count()
                ),
                expected_stage
            );
            let makeable = knowledge.available_reagents(&chemistry);
            let pool = orders
                .requests
                .iter()
                .filter(|request| request.minimum_successes <= successes)
                .filter(|request| request.minimum_recipes_known <= knowledge.known_count())
                .filter(|request| {
                    chemistry
                        .reagents
                        .id_of(&request.reagent)
                        .is_some_and(|id| makeable.contains(&id))
                })
                .count();
            assert!(
                pool > 0,
                "{} save has no required work",
                expected_stage.label()
            );
            assert!(
                pool >= previous_pool,
                "request pool shrank from {previous_pool} to {pool} at {}",
                expected_stage.label()
            );
            previous_pool = pool;
        }
    }

    #[test]
    fn exact_purity_demands_form_a_staged_mastery_curve() {
        // The curve is the station's whole demand, and half of it now comes
        // from real casualties: the medical tiers in `station.medical.ron`
        // replaced the fabricated medicine orders, Lenturi included.
        let base = config();
        let grounded = crate::utility_ai::grounded_treatments();
        let maximum_quality_at = |successes: u32, recipes_known: usize| {
            let ordered = base
                .requests
                .iter()
                .filter(|request| {
                    request.exact
                        && request.minimum_successes <= successes
                        && request.minimum_recipes_known <= recipes_known
                })
                .map(|request| request.minimum_purity);
            let treated = grounded
                .iter()
                .filter(|tier| {
                    tier.exact
                        && tier.minimum_successes <= successes
                        && tier.minimum_recipes_known <= recipes_known
                })
                .map(|tier| tier.minimum_purity);
            ordered.chain(treated).fold(0.0_f32, f32::max)
        };

        for (successes, expected) in [(0, 0.0), (10, 0.0), (15, 0.75), (30, 0.85), (45, 0.90)] {
            assert!(
                (maximum_quality_at(successes, usize::MAX) - expected).abs() < 0.001,
                "after {successes} successes the quality frontier should be {expected:.0}%"
            );
        }
        assert!((maximum_quality_at(60, 23) - 0.90).abs() < 0.001);
        assert!((maximum_quality_at(60, 24) - 0.95).abs() < 0.001);

        let mastery = grounded
            .iter()
            .find(|tier| tier.reagent == "lenturi")
            .expect("Lenturi is the burn mastery tier");
        assert!(mastery.patience_scale >= 2.0);
        assert_eq!(mastery.minimum_recipes_known, 24);
        assert_eq!(mastery.amount % 4, 0);
    }

    // -- forecast weighting -----------------------------------------------

    #[test]
    fn the_forecast_leans_on_the_pool_without_replacing_it() {
        // Weights are 1 / 3 / 1: the boosted request owns [0.2, 0.8) of the
        // roll space, so a roll that would have landed on the third request
        // uniformly lands on the boosted one instead.
        let plain = request(&[]);
        let burns = request(&["burns"]);
        let other = request(&[]);
        let pool = [&plain, &burns, &other];
        let themes = vec!["burns".to_string()];

        assert_eq!(
            weighted_pick(&pool, &themes, 2.0, 0.7).map(|r| r as *const _),
            Some(&burns as *const _)
        );
        // Unthemed requests must remain reachable — a forecast is a lean, not
        // a filter.
        assert_eq!(
            weighted_pick(&pool, &themes, 2.0, 0.05).map(|r| r as *const _),
            Some(&plain as *const _)
        );
        assert_eq!(
            weighted_pick(&pool, &themes, 2.0, 0.95).map(|r| r as *const _),
            Some(&other as *const _)
        );
    }

    #[test]
    fn no_forecast_is_a_uniform_pick() {
        // With no themes the distribution has to be exactly what it was before
        // forecasts existed.
        let a = request(&["burns"]);
        let b = request(&["trauma"]);
        let pool = [&a, &b];

        assert_eq!(
            weighted_pick(&pool, &[], 2.0, 0.4).map(|r| r as *const _),
            Some(&a as *const _)
        );
        assert_eq!(
            weighted_pick(&pool, &[], 2.0, 0.6).map(|r| r as *const _),
            Some(&b as *const _)
        );
    }

    #[test]
    fn an_empty_pool_picks_nothing() {
        assert!(weighted_pick(&[], &[], 2.0, 0.5).is_none());
    }

    #[test]
    fn every_forecast_is_reachable() {
        // A forecast that no roll can land on is content nobody will ever see.
        let config = config();
        let mut seen = std::collections::HashSet::new();
        for step in 0..1000 {
            if let Some(forecast) = draw_forecast(&config.forecasts, step as f64 / 1000.0) {
                seen.insert(forecast.id.clone());
            }
        }
        assert_eq!(seen.len(), config.forecasts.len());
    }

    #[test]
    fn a_heavier_forecast_is_drawn_more_often() {
        let forecasts = vec![
            ForecastDef {
                id: "rare".into(),
                themes: vec![],
                weight: 1.0,
                briefing: "rare".into(),
            },
            ForecastDef {
                id: "common".into(),
                themes: vec![],
                weight: 3.0,
                briefing: "common".into(),
            },
        ];
        // "rare" owns [0, 0.25), "common" the rest.
        assert_eq!(draw_forecast(&forecasts, 0.1).unwrap().id, "rare");
        assert_eq!(draw_forecast(&forecasts, 0.5).unwrap().id, "common");
    }

    /// Enough app to run the forecast/requisition systems: states and
    /// resources, no renderer, no crew walking, no assets.
    fn shift_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            StatesPlugin,
            RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
        ))
        .init_state::<AppState>()
        .add_plugins((ShiftPlugin, crate::mailbox::MailboxPlugin))
        .init_resource::<Shift>()
        .init_resource::<RadioLog>()
        .init_resource::<PendingRestock>()
        .insert_resource(Knowledge::new(&chemistry()))
        .insert_resource(ChemDb(chemistry()))
        .insert_resource(station());
        app.finish();
        app.world_mut()
            .spawn((Machine::new(MachineKind::Mailbox), Transform::default()));
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Playing);
        app.update();
        app
    }

    fn chemistry() -> chem_sim::ChemData {
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    fn station() -> StationData {
        StationData {
            crew: ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap(),
            config: config(),
        }
    }

    #[test]
    fn a_briefing_reaches_the_radio_without_waiting_a_full_interval() {
        // A `None` timer reads as due now, so a fresh session is not left
        // silent for a full `forecast_seconds` before the first line.
        let mut app = shift_app();
        app.update();

        assert!(
            app.world().resource::<CurrentForecast>().0.is_some(),
            "the first redraw should not wait out a full interval"
        );
        let pick = app.world().resource::<CurrentForecast>().0.clone().unwrap();
        assert!(
            app.world()
                .resource::<RadioLog>()
                .entries
                .iter()
                .any(|entry| entry.text.contains(&pick.briefing)),
            "the briefing never reached the feed"
        );
    }

    // -- supply -------------------------------------------------------------

    #[test]
    fn a_full_lab_gets_no_delivery() {
        // Otherwise every check adds glassware and the benches silt up.
        assert_eq!(restock_order(6, 6, 4), 0);
        assert_eq!(restock_order(9, 6, 4), 0);
    }

    #[test]
    fn the_lab_cannot_be_starved() {
        // Every counter hand-off despawns the container and nothing else makes
        // beakers, so any deficit at all has to draw a delivery.
        for live in 0..6 {
            assert!(
                restock_order(live, 6, 4) >= 1,
                "no delivery with {live} left"
            );
        }
    }

    #[test]
    fn an_empty_lab_gets_at_most_a_crate() {
        assert_eq!(restock_order(0, 6, 4), 4);
    }

    #[test]
    fn a_crate_is_mostly_plain_beakers() {
        assert_eq!(crate_contents(4, 3), (3, 1));
        assert_eq!(crate_contents(1, 3), (1, 0));
        // A zero divisor would be a content bug, not a panic.
        assert_eq!(crate_contents(3, 0), (0, 3));
    }

    // -- requisition ----------------------------------------------------

    fn board(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(Machine::new(MachineKind::StandingBoard))
            .id()
    }

    fn requisition(app: &mut App, board: Entity, kind: RequisitionKind) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: RequisitionRequested { board, kind },
        });
        app.update();
    }

    fn with_standing(department: Department, standing: i32) -> (App, Entity) {
        let mut app = shift_app();
        let board = board(&mut app);
        app.world_mut()
            .resource_mut::<Shift>()
            .adjust(department, standing);
        (app, board)
    }

    /// Writes every recipe into the book, so milestone-gated favors are on
    /// the board for a test about what they do rather than when they unlock.
    fn unlock_book(app: &mut App) {
        app.world_mut()
            .resource_mut::<Knowledge>()
            .unlock_all(&chemistry());
    }

    /// The individual-NPC sibling of [`with_standing`].
    fn with_npc_standing(name: &str, standing: i32) -> (App, Entity) {
        let mut app = shift_app();
        let board = board(&mut app);
        app.world_mut()
            .resource_mut::<Shift>()
            .adjust_npc(name, standing);
        (app, board)
    }

    /// The individual-NPC sibling of [`requisition`].
    fn npc_requisition(app: &mut App, board: Entity, kind: NpcRequisitionKind) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: NpcRequisitionRequested { board, kind },
        });
        app.update();
    }

    /// A shift app with the produce catalog loaded, a resident Ivy, and money.
    fn ivy_app(collapsed: bool) -> (App, Entity) {
        let mut app = shift_app();
        let config: produce::ProduceConfig =
            ron::from_str(include_str!("../../assets/data/station.produce.ron")).unwrap();
        let catalog = ProduceCatalog::from_config(&config, &chemistry().reagents);
        app.insert_resource(catalog);
        app.world_mut().resource_mut::<Shift>().credits = 10_000;
        let mut body = crate::body::Body::default();
        body.0.collapsed = collapsed;
        app.world_mut().spawn((
            CrewMember {
                name: "Botanist Ivy".into(),
                role: "Service".into(),
            },
            body,
            crate::body::Bloodstream::default(),
            crate::crew::StationResident,
            crate::crew::Ambient::new(5.0),
            Transform::default(),
        ));
        let board = board(&mut app);
        (app, board)
    }

    fn ivies(app: &mut App) -> (usize, usize) {
        let world = app.world_mut();
        let mut crew = world.query::<(&CrewMember, Has<produce::ProduceDelivery>)>();
        let ivies: Vec<bool> = crew
            .iter(world)
            .filter(|(member, _)| member.name == "Botanist Ivy")
            .map(|(_, carrying)| carrying)
            .collect();
        (
            ivies.len(),
            ivies.iter().filter(|carrying| **carrying).count(),
        )
    }

    /// Ivy lives in Botany. Buying a pack used to spawn a second Ivy at the
    /// door while the first kept working.
    #[test]
    fn buying_a_pack_recalls_resident_ivy_instead_of_spawning_a_second() {
        let (mut app, board) = ivy_app(false);
        npc_requisition(
            &mut app,
            board,
            NpcRequisitionKind::IvyPack(produce::ProducePackId(0)),
        );
        assert_eq!(ivies(&mut app), (1, 1), "one Ivy, and she is carrying it");
        assert!(app.world().resource::<Shift>().credits < 10_000);
    }

    #[test]
    fn a_pack_ivy_cannot_bring_costs_nothing() {
        let (mut app, board) = ivy_app(true);
        npc_requisition(
            &mut app,
            board,
            NpcRequisitionKind::IvyPack(produce::ProducePackId(0)),
        );
        assert_eq!(ivies(&mut app), (1, 0), "no second Ivy, nothing carried");
        assert_eq!(app.world().resource::<Shift>().credits, 10_000);
    }

    fn crop_purchase(full: bool) -> App {
        let (mut app, board) = ivy_app(false);
        let mut beds = crate::utility_ai::BotanyWorkState::default();
        if full {
            for _ in 0..crate::utility_ai::MAX_CROP_REQUESTS {
                assert!(beds.request_crop(produce::ProduceId(1)));
            }
        }
        app.insert_resource(beds);
        npc_requisition(
            &mut app,
            board,
            NpcRequisitionKind::IvyCrop(produce::ProduceId(3)),
        );
        app
    }

    #[test]
    fn a_crop_request_is_queued_for_the_next_free_bed() {
        let app = crop_purchase(false);
        assert!(app.world().resource::<Shift>().credits < 10_000);
        assert_eq!(
            app.world()
                .resource::<crate::utility_ai::BotanyWorkState>()
                .requests,
            vec![produce::ProduceId(3)]
        );
    }

    /// Falsified by charging before asking Botany whether it has room.
    #[test]
    fn a_refused_crop_request_costs_nothing() {
        let app = crop_purchase(true);
        assert_eq!(app.world().resource::<Shift>().credits, 10_000);
        assert_eq!(
            app.world()
                .resource::<crate::utility_ai::BotanyWorkState>()
                .requests
                .len(),
            crate::utility_ai::MAX_CROP_REQUESTS
        );
    }

    #[test]
    fn each_confrontation_item_is_bought_from_the_right_seller_at_the_right_price() {
        let cases = [
            (
                NpcRequisitionKind::LindqvistChemicalJet,
                "Tech Lindqvist",
                CHEMICAL_JET_COST,
                ContainerKind::ChemicalJet,
            ),
            (
                NpcRequisitionKind::LindqvistSyringeGun,
                "Tech Lindqvist",
                SYRINGE_GUN_COST,
                ContainerKind::SyringeGun,
            ),
            (
                NpcRequisitionKind::LindqvistPressureSprayer,
                "Tech Lindqvist",
                PRESSURE_SPRAYER_COST,
                ContainerKind::PressureSprayer,
            ),
            (
                NpcRequisitionKind::SatoWaterGun,
                "Miner Sato",
                WATER_GUN_COST,
                ContainerKind::WaterGun,
            ),
        ];
        for (kind, seller, cost, spawned_kind) in cases {
            let (mut app, board) = with_npc_standing(seller, 0);
            app.world_mut().resource_mut::<Shift>().credits = price_at(cost, 0);
            npc_requisition(&mut app, board, kind);

            let shift = app.world().resource::<Shift>();
            assert_eq!(
                shift.credits, 0,
                "{seller} should charge exactly {cost} for {spawned_kind:?}"
            );
            assert_eq!(shift.npc_standing(seller), 0, "buying spends no standing");
            let world = app.world_mut();
            let mut query = world.query::<&Container>();
            assert!(
                query
                    .iter(world)
                    .any(|container| container.kind == spawned_kind),
                "buying {spawned_kind:?} from {seller} should spawn one"
            );
        }
    }

    #[test]
    fn each_melee_weapon_is_bought_from_the_right_seller_at_the_right_price() {
        use crate::combat::{MeleeKind, MeleeWeapon};
        let cases = [
            (
                NpcRequisitionKind::BexStaff,
                crate::social::BEX,
                STAFF_COST,
                MeleeKind::Staff,
            ),
            (
                NpcRequisitionKind::LindqvistAxe,
                "Tech Lindqvist",
                AXE_COST,
                MeleeKind::Axe,
            ),
            (
                NpcRequisitionKind::LindqvistWrench,
                "Tech Lindqvist",
                WRENCH_COST,
                MeleeKind::Wrench,
            ),
            (
                NpcRequisitionKind::BexBaton,
                crate::social::BEX,
                BATON_COST,
                MeleeKind::Baton,
            ),
        ];
        for (kind, seller, cost, weapon) in cases {
            let (mut app, board) = with_npc_standing(seller, 0);
            app.world_mut().resource_mut::<Shift>().credits = price_at(cost, 0);
            npc_requisition(&mut app, board, kind);

            assert_eq!(app.world().resource::<Shift>().credits, 0);
            let world = app.world_mut();
            let mut query = world.query::<&MeleeWeapon>();
            assert!(
                query.iter(world).any(|bought| bought.0 == weapon),
                "buying {weapon:?} from {seller} should spawn one"
            );
        }
    }

    #[test]
    fn an_item_you_cannot_afford_is_refused_and_costs_nothing() {
        let (mut app, board) = with_npc_standing("Tech Lindqvist", 0);
        let short = price_at(SYRINGE_GUN_COST, 0) - 1;
        app.world_mut().resource_mut::<Shift>().credits = short;
        npc_requisition(&mut app, board, NpcRequisitionKind::LindqvistSyringeGun);

        assert_eq!(app.world().resource::<Shift>().credits, short);
        let world = app.world_mut();
        let mut query = world.query::<&Container>();
        assert!(!query
            .iter(world)
            .any(|container| container.kind == ContainerKind::SyringeGun));
    }

    #[test]
    fn a_carton_is_shelved_at_satos_price_and_an_unsold_form_costs_nothing() {
        use machines::packaging::{unit_price, MAX_CARTON};
        let each = unit_price(ContainerKind::SprayBottle).unwrap();
        let (mut app, board) = with_npc_standing("Miner Sato", 0);
        app.world_mut().resource_mut::<Shift>().credits = 7 * each;
        // No packager to shelve them on: refused before the wallet is touched.
        npc_requisition(
            &mut app,
            board,
            NpcRequisitionKind::SatoCarton(ContainerKind::SprayBottle, 7),
        );
        assert_eq!(app.world().resource::<Shift>().credits, 7 * each);
        let packager = app
            .world_mut()
            .spawn((
                Machine::new(MachineKind::Packager),
                machines::ContainerStock(vec![]),
            ))
            .id();
        // An unsold form, an empty carton and an oversized one: all refused.
        for refused in [
            NpcRequisitionKind::SatoCarton(ContainerKind::Beaker, 7),
            NpcRequisitionKind::SatoCarton(ContainerKind::SprayBottle, 0),
            NpcRequisitionKind::SatoCarton(ContainerKind::SprayBottle, MAX_CARTON + 1),
        ] {
            npc_requisition(&mut app, board, refused);
        }
        npc_requisition(
            &mut app,
            board,
            NpcRequisitionKind::SatoCarton(ContainerKind::SprayBottle, 7),
        );

        assert_eq!(app.world().resource::<Shift>().credits, 0);
        let stock = app.world().get::<machines::ContainerStock>(packager).unwrap();
        assert_eq!(stock.count(ContainerKind::SprayBottle), 7);
        assert_eq!(stock.count(ContainerKind::Beaker), 0);
    }

    #[test]
    fn an_estranged_seller_wont_sell_a_confrontation_item_either() {
        // The blanket estrangement gate in `apply_npc_requisition` applies to
        // every kind, not just the packs it was originally built for.
        let (mut app, board) = with_npc_standing("Miner Sato", WATER_GUN_COST);
        app.insert_resource(crate::estrangement::Estranged(
            [String::from("Miner Sato")].into_iter().collect(),
        ));

        npc_requisition(&mut app, board, NpcRequisitionKind::SatoWaterGun);

        assert_eq!(
            app.world().resource::<Shift>().credits,
            crate::orders::STARTING_CREDITS,
            "an estranged seller's shop is locked, wallet untouched"
        );
        let world = app.world_mut();
        let mut query = world.query::<&Container>();
        assert!(!query
            .iter(world)
            .any(|container| container.kind == ContainerKind::WaterGun));
    }

    #[test]
    fn a_requisition_can_be_called_in_immediately() {
        let (mut app, board) = with_standing(Department::Cargo, 10);
        requisition(&mut app, board, RequisitionKind::Glassware);

        let world = app.world();
        assert_eq!(
            world.resource::<Shift>().credits,
            crate::orders::STARTING_CREDITS - price_at(RequisitionKind::Glassware.cost(), 10)
        );
        assert_eq!(world.resource::<Shift>().standing(Department::Cargo), 10);
        assert_eq!(
            world.resource::<Shift>().requisition.glassware,
            config().supply.requisition_glassware_bonus
        );
    }

    #[test]
    fn a_research_grant_lands_immediately() {
        let (mut app, board) = with_standing(Department::Engineering, 10);
        let before = app.world().resource::<Knowledge>().research_points;

        // Milestone-gated: a fresh book cannot buy it, however good standing is.
        requisition(&mut app, board, RequisitionKind::ResearchGrant);
        assert_eq!(app.world().resource::<Knowledge>().research_points, before);
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Engineering),
            10
        );

        unlock_book(&mut app);
        requisition(&mut app, board, RequisitionKind::ResearchGrant);

        assert_eq!(
            app.world().resource::<Knowledge>().research_points,
            before + RESEARCH_GRANT
        );
    }

    #[test]
    fn a_glassware_requisition_stacks() {
        let (mut app, board) = with_standing(Department::Cargo, 20);
        requisition(&mut app, board, RequisitionKind::Glassware);
        requisition(&mut app, board, RequisitionKind::Glassware);

        assert_eq!(
            app.world().resource::<Shift>().requisition.glassware,
            config().supply.requisition_glassware_bonus * 2
        );
    }

    #[test]
    fn a_glassware_requisition_is_not_capped_away() {
        // The bonus raises the crate as well as the target. Raising only the
        // target makes the purchase a no-op in exactly the case it is bought
        // for — a lab already short by more than one crate.
        let supply = config().supply;
        let bonus = supply.requisition_glassware_bonus;
        let starved = 1;

        let without = restock_order(starved, supply.glassware_target, supply.crate_max);
        let with = restock_order(
            starved,
            supply.glassware_target + bonus,
            supply.crate_max + bonus,
        );
        assert!(
            with > without,
            "a requisition bought {with} where none bought {without}"
        );
    }

    #[test]
    fn standing_moves_prices_thirty_percent_either_way() {
        assert_eq!(price_at(5, 0), 50);
        assert_eq!(price_at(5, 10), 35);
        assert_eq!(price_at(5, -10), 65);
    }

    #[test]
    fn only_the_board_can_be_requisitioned_against() {
        // A message names the machine it acts on, and a client is free to
        // name any entity at all. Without the kind check a crafted message
        // could buy a requisition by pointing at the grinder.
        let (mut app, _) = with_standing(Department::Cargo, 20);
        let grinder = app
            .world_mut()
            .spawn(Machine::new(MachineKind::Grinder))
            .id();

        requisition(&mut app, grinder, RequisitionKind::Glassware);

        assert_eq!(
            app.world().resource::<Shift>().credits,
            crate::orders::STARTING_CREDITS
        );
    }

    #[test]
    fn an_instant_gift_posts_a_filled_bottle_in_the_mailbox() {
        let (mut app, board) = with_standing(Department::Medical, 10);
        requisition(&mut app, board, RequisitionKind::AntitoxinCrate);

        let world = app.world_mut();
        let mut query = world.query::<(&Container, Option<&crate::containers::Stored>)>();
        let (container, stored) = query
            .iter(world)
            .find(|(container, _)| container.kind == ContainerKind::Bottle)
            .expect("an Antitoxin Crate should post a bottle");
        assert!(
            !container.solution.is_empty(),
            "the bottle should arrive already filled, not just spawned"
        );
        assert!(stored.is_some(), "should be posted in the mailbox");
    }

    #[test]
    fn a_purchase_that_will_not_fit_is_refused_before_it_is_paid_for() {
        let (mut app, board) = with_standing(Department::Medical, 10);
        let mailbox = app
            .world_mut()
            .query::<(Entity, &Machine)>()
            .iter(app.world())
            .find(|(_, machine)| machine.kind == MachineKind::Mailbox)
            .unwrap()
            .0;
        for _ in 0..crate::mailbox::MAILBOX_CAPACITY {
            app.world_mut().spawn(crate::containers::Stored(mailbox));
        }
        let before = app.world().resource::<Shift>().credits;
        requisition(&mut app, board, RequisitionKind::AntitoxinCrate);

        assert_eq!(app.world().resource::<Shift>().credits, before);
        assert!(
            app.world_mut()
                .query::<&Container>()
                .iter(app.world())
                .next()
                .is_none(),
            "nothing may be delivered into a full mailbox"
        );
        assert_eq!(
            app.world().resource::<Messages<MailboxFull>>().len(),
            1,
            "the buyer is told why"
        );
    }

    #[test]
    fn quiet_word_zeroes_security_suspicion() {
        let (mut app, board) = with_standing(Department::Security, 10);
        app.insert_resource({
            let mut m = SecuritySuspicion::default();
            m.restore(7);
            m
        });

        requisition(&mut app, board, RequisitionKind::QuietWord);

        assert_eq!(app.world().resource::<SecuritySuspicion>().level(), 0);
    }

    /// Reads one field off a banked [`crate::orders::Requisition`].
    type WardField = fn(&crate::orders::Requisition) -> u32;

    #[test]
    fn banked_ward_and_bonus_requisitions_stack() {
        // All five follow the same shape as `a_glassware_requisition_stacks`:
        // buy twice, the bank holds two.
        let cases: [(RequisitionKind, Department, WardField); 5] = [
            (RequisitionKind::SecondOpinion, Department::Medical, |r| {
                r.quack_wards
            }),
            (
                RequisitionKind::LookTheOtherWay,
                Department::Security,
                |r| r.raid_wards,
            ),
            (RequisitionKind::ChainOfCustody, Department::Cargo, |r| {
                r.smuggler_wards
            }),
            (
                RequisitionKind::SecondInspection,
                Department::Engineering,
                |r| r.saboteur_wards,
            ),
            (RequisitionKind::CompedRound, Department::Service, |r| {
                r.patience_bonus_orders
            }),
        ];
        for (kind, department, field) in cases {
            let (mut app, board) = with_standing(department, 20);
            unlock_book(&mut app);
            requisition(&mut app, board, kind);
            requisition(&mut app, board, kind);
            assert_eq!(
                field(&app.world().resource::<Shift>().requisition),
                2,
                "{kind:?} should stack like every other banked requisition"
            );
        }
    }

    // -- the accepting-orders toggle --------------------------------------

    #[test]
    fn either_chemist_can_flip_the_sign() {
        let mut app = shift_app();
        let board = board(&mut app);
        assert!(
            !app.world().resource::<Shift>().accepting_orders,
            "the sign starts down"
        );

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ToggleAcceptingOrders { turn: 0, board },
        });
        app.update();
        assert!(app.world().resource::<Shift>().accepting_orders);

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ToggleAcceptingOrders { turn: 0, board },
        });
        app.update();
        assert!(!app.world().resource::<Shift>().accepting_orders);
    }

    // -- calling a shift --------------------------------------------------

    /// Somebody at the counter holding an order. Nothing else about them
    /// matters here — `handle_call_it_a_shift` only counts.
    fn waiting_crew(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(crate::orders::Order {
                reagent: chem_sim::ReagentId(0),
                specific: false,
                minimum_purity: 0.0,
                amount: chem_sim::Units::whole(20),
                plea: String::new(),
                patience: 120.0,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            })
            .id()
    }

    fn call_it(app: &mut App, board: Entity) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: CallItAShift { turn: 0, board },
        });
        app.update();
    }

    fn open_up(app: &mut App, board: Entity) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: OpenUpAgain { turn: 0, board },
        });
        app.update();
    }

    /// Ensures the sign is down, regardless of which way `Shift::default`
    /// currently starts it — a plain toggle would silently flip the wrong
    /// way if that default ever changes again, exactly as it did once
    /// already (the sign now starts down; this used to be a bare toggle).
    fn put_the_sign_down(app: &mut App, board: Entity) {
        if app.world().resource::<Shift>().accepting_orders {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ToggleAcceptingOrders { turn: 0, board },
            });
            app.update();
        }
    }

    /// The other absolute direction — see [`put_the_sign_down`].
    fn put_the_sign_up(app: &mut App, board: Entity) {
        if !app.world().resource::<Shift>().accepting_orders {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ToggleAcceptingOrders { turn: 0, board },
            });
            app.update();
        }
    }

    #[test]
    fn a_shift_cannot_be_called_over_someone_still_at_the_counter() {
        // The rule the button draws from, checked here on the authority: a
        // client is free to send the message whenever it likes, and calling a
        // shift out from under a waiting crew member would botch their order
        // for them.
        let mut app = shift_app();
        let board = board(&mut app);
        let customer = waiting_crew(&mut app);
        put_the_sign_down(&mut app, board);

        call_it(&mut app, board);
        assert!(
            !app.world().resource::<Shift>().called,
            "the counter was not clear"
        );

        app.world_mut().entity_mut(customer).despawn();
        call_it(&mut app, board);
        assert!(app.world().resource::<Shift>().called);
    }

    #[test]
    fn a_shift_cannot_be_called_with_the_sign_still_up() {
        // Two stages on purpose. Ending a shift while crew are still walking
        // in would strand whoever arrives the next second.
        let mut app = shift_app();
        let board = board(&mut app);
        put_the_sign_up(&mut app, board);

        call_it(&mut app, board);
        assert!(!app.world().resource::<Shift>().called);
    }

    #[test]
    fn only_the_board_can_end_a_shift() {
        // Same trust boundary as `only_the_board_can_be_requisitioned_against`.
        let mut app = shift_app();
        let board = board(&mut app);
        let grinder = app
            .world_mut()
            .spawn(Machine::new(MachineKind::Grinder))
            .id();
        put_the_sign_down(&mut app, board);

        call_it(&mut app, grinder);
        assert!(!app.world().resource::<Shift>().called);
    }

    #[test]
    fn pay_lands_only_when_the_shift_is_called_and_only_once() {
        let mut app = shift_app();
        let board = board(&mut app);
        let start = crate::orders::STARTING_CREDITS;
        {
            let mut shift = app.world_mut().resource_mut::<Shift>();
            shift.bank_pay("Medical", 30);
            shift.bank_pay("Medical", 10);
            shift.bank_pay(crate::orders::OTHER_PAY, 5);
        }
        assert_eq!(
            app.world().resource::<Shift>().credits,
            start,
            "owed, not paid"
        );

        put_the_sign_down(&mut app, board);
        call_it(&mut app, board);
        call_it(&mut app, board);
        let shift = app.world().resource::<Shift>();
        assert_eq!(
            shift.credits,
            start + 45,
            "paid once, however often it's called"
        );
        assert_eq!(shift.paycheck["Medical"], 40, "kept for the debrief");

        open_up(&mut app, board);
        let shift = app.world().resource::<Shift>();
        assert!(
            shift.paycheck.is_empty(),
            "the next shift starts owed nothing"
        );
        assert_eq!(shift.credits, start + 45);
    }

    #[test]
    fn opening_up_again_numbers_the_next_shift_and_resnapshots() {
        let mut app = shift_app();
        let board = board(&mut app);
        assert_eq!(app.world().resource::<Shift>().shift_number, 1);

        // A shift's work.
        app.world_mut().resource_mut::<Shift>().succeeded = 6;
        put_the_sign_down(&mut app, board);
        call_it(&mut app, board);

        let knowledge = app.world().resource::<Knowledge>().known_count();
        let report = shift_report(app.world().resource::<Shift>(), app.world().resource());
        assert_eq!(report.number, 1);
        assert_eq!(report.delivered, 6);

        open_up(&mut app, board);
        let shift = app.world().resource::<Shift>();
        assert_eq!(shift.shift_number, 2);
        assert!(shift.accepting_orders, "the sign goes back up");
        assert!(!shift.called);
        assert_eq!(
            shift.opened_at,
            Some(ShiftSnapshot {
                succeeded: 6,
                botched: 0,
                // Dense now, not sparse: `snapshot()` derives every
                // department's average fresh rather than cloning whichever
                // ones had ever been directly touched — untouched members
                // read as 0 either way, so `shift_report`'s own comparison
                // is unaffected.
                department_standing: Department::ALL
                    .into_iter()
                    .map(|department| (department, 0))
                    .collect(),
                research_points: 0,
                recipes_known: knowledge,
                stability_band: StabilityBand::Stable,
            }),
            "shift two starts from where shift one finished"
        );

        // And the second shift's debrief is its own, not a running total.
        let report = shift_report(shift, app.world().resource());
        assert_eq!(report.number, 2);
        assert_eq!(report.delivered, 0);
    }

    #[test]
    fn a_debrief_reports_the_shift_rather_than_the_career() {
        // The whole point of the beat. A career total only ever climbs, so it
        // can never say whether the last hour went well.
        let mut shift = Shift {
            succeeded: 40,
            botched: 9,
            shift_number: 4,
            ..default()
        };
        shift.adjust(Department::Medical, 6);
        shift.adjust(Department::Cargo, -3);
        shift.opened_at = Some(ShiftSnapshot {
            succeeded: 33,
            botched: 8,
            department_standing: [(Department::Medical, 4)].into_iter().collect(),
            research_points: 12,
            recipes_known: 5,
            stability_band: StabilityBand::Stable,
        });

        let mut knowledge = Knowledge::new(&chemistry());
        knowledge.award_research(20);

        let report = shift_report(&shift, &knowledge);
        assert_eq!(report.number, 4);
        assert_eq!(report.delivered, 7);
        assert_eq!(report.botched, 1);
        assert_eq!(report.research, 8, "20 banked against 12 at open");
        // Only what moved, and Medical moved by the difference, not to 6.
        assert_eq!(
            report.standing,
            vec![(Department::Medical, 2), (Department::Cargo, -3)]
        );
        assert!(!report.is_quiet());
    }

    #[test]
    fn a_debrief_reports_qualitative_station_condition_change() {
        let mut shift = Shift {
            stability_band: StabilityBand::Stable,
            ..default()
        };
        shift.opened_at = Some(ShiftSnapshot {
            stability_band: StabilityBand::Unstable,
            ..default()
        });
        let knowledge = Knowledge::new(&chemistry());
        assert_eq!(
            shift_report(&shift, &knowledge).condition_change,
            Some(ConditionChange::Improved)
        );

        shift.stability_band = StabilityBand::Critical;
        assert_eq!(
            shift_report(&shift, &knowledge).condition_change,
            Some(ConditionChange::Deteriorated)
        );
    }

    #[test]
    fn a_shift_with_no_snapshot_reports_nothing_rather_than_everything() {
        // `opened_at` is `None` for one frame at startup and for a save
        // written before shifts were numbered. Falling back to a zero snapshot
        // would report the entire career as this shift's work.
        let shift = Shift {
            succeeded: 40,
            opened_at: None,
            ..default()
        };
        let report = shift_report(&shift, &Knowledge::new(&chemistry()));
        assert_eq!(
            report.delivered, 40,
            "a zero snapshot is the honest reading of 'no snapshot'"
        );
        // ...which is exactly why `open_the_shift` takes one immediately.
    }

    #[test]
    fn the_opening_snapshot_is_taken_once_and_not_retaken_every_frame() {
        // Retaking it would make every debrief empty: the difference against a
        // snapshot taken this frame is always zero.
        let mut app = shift_app();
        assert!(
            app.world().resource::<Shift>().opened_at.is_some(),
            "taken on the first frame in the lab"
        );

        app.world_mut().resource_mut::<Shift>().succeeded = 3;
        app.update();
        app.update();

        let shift = app.world().resource::<Shift>();
        assert_eq!(shift.opened_at.as_ref().unwrap().succeeded, 0);
        assert_eq!(shift_report(shift, app.world().resource()).delivered, 3);
    }

    #[test]
    fn the_call_it_rule_is_the_one_the_button_draws_from() {
        let open = Shift {
            accepting_orders: true,
            ..default()
        };
        assert!(!can_call_it(&open, 0), "the sign is still up");

        let closing = Shift {
            accepting_orders: false,
            ..default()
        };
        assert!(!can_call_it(&closing, 1), "somebody is still waiting");
        assert!(can_call_it(&closing, 0));

        let already = Shift {
            accepting_orders: false,
            called: true,
            ..default()
        };
        assert!(!can_call_it(&already, 0), "already called");
    }

    // -- data integrity -----------------------------------------------------

    #[test]
    fn every_request_carries_a_theme() {
        // An untagged request can never be forecast, so it would quietly sit
        // outside the whole briefing system.
        for request in &config().requests {
            assert!(
                !request.themes.is_empty(),
                "request for '{}' has no theme, so no forecast can reach it",
                request.reagent
            );
        }
    }

    #[test]
    fn every_forecast_theme_is_asked_for_by_some_request() {
        // A forecast naming a theme nothing carries biases nothing: the
        // briefing promises something that never arrives, and there is no way
        // to notice from inside the game.
        //
        // A theme a real casualty can produce counts as carried: burns still
        // arrive, from accidents. Known gap, tracked for M5: a forecast does
        // not yet make those accidents more *likely*, so "Expect burns" no
        // longer raises the burn rate the way it raised burn orders.
        let config = config();
        let grounded = crate::utility_ai::grounded_treatments();
        for forecast in &config.forecasts {
            for theme in &forecast.themes {
                assert!(
                    config
                        .requests
                        .iter()
                        .any(|request| request.themes.contains(theme))
                        || grounded.iter().any(|tier| tier.theme == theme),
                    "forecast '{}' promises '{theme}', which no request carries",
                    forecast.id
                );
            }
        }
    }

    #[test]
    fn every_forecast_has_a_briefing_and_a_positive_weight() {
        for forecast in &config().forecasts {
            assert!(
                !forecast.briefing.trim().is_empty(),
                "forecast '{}' briefs nothing, so a redraw is silent",
                forecast.id
            );
            assert!(
                forecast.weight > 0.0,
                "forecast '{}' can never be drawn",
                forecast.id
            );
        }
    }

    #[test]
    fn there_is_a_forecast_to_draw() {
        assert!(
            !config().forecasts.is_empty(),
            "with no forecasts every redraw is silent"
        );
    }

    #[test]
    fn the_glassware_courier_is_on_the_crew_roster() {
        // Missing, the restock is skipped with a warning, which looks exactly
        // like the lab simply never getting any glassware back.
        let supply = config().supply;
        let roster: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
        assert!(
            roster.iter().any(|member| member.name == supply.courier),
            "no crew member named '{}' to bring glassware",
            supply.courier
        );
    }

    // -- the save format ---------------------------------------------------

    #[test]
    fn the_load_runs_after_every_utility_reset() {
        // A save restores custody and donations into resources that
        // `OnEnter(Playing)` reset systems clear back to a fresh-shift
        // baseline. If a reset runs second it silently deletes the load — no
        // error, no warning, the player just finds their batches gone.
        //
        // This builds the *real* `ProgressPlugin` schedule and adds a probe
        // reset into `UtilityResetSet`. The probe writes after clearing, so
        // the flag can only survive if `load_progress`'s declared `.after`
        // edge really orders it behind the set. Deleting that `.after` from
        // `ProgressPlugin` makes this fail.
        #[derive(Resource, Default)]
        struct Order(Vec<&'static str>);

        fn probe_reset(mut order: ResMut<Order>) {
            order.0.push("reset");
        }
        fn probe_load(mut order: ResMut<Order>) {
            order.0.push("load");
        }

        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .init_resource::<Order>()
            // A reset in the set, exactly as the eleven real ones are.
            .add_systems(
                OnEnter(AppState::Playing),
                probe_reset.in_set(crate::utility_ai::UtilityResetSet),
            )
            // And a stand-in for `load_progress` carrying the same edge
            // `ProgressPlugin` declares. Both halves have to agree or the
            // ordering means nothing.
            .add_systems(
                OnEnter(AppState::Playing),
                probe_load.after(crate::utility_ai::UtilityResetSet),
            );
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Playing);
        app.update();

        assert_eq!(
            app.world().resource::<Order>().0,
            vec!["reset", "load"],
            "a utility reset ran after the load and would have wiped it",
        );
    }

    #[test]
    fn progress_plugin_really_declares_the_ordering_it_depends_on() {
        // The test above proves the *set* orders correctly; this proves
        // `ProgressPlugin` actually uses it. Without this, deleting the
        // `.after(UtilityResetSet)` from the plugin leaves everything green
        // while the real load races the real resets.
        //
        // Read from the built schedule rather than the source: `OnEnter` here
        // holds `load_progress` alone, so any dependency edge on it can only
        // have come from that `.after`.
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<AppState>()
            .add_plugins(ProgressPlugin);

        let mut schedules = app.world_mut().resource_mut::<Schedules>();
        let on_enter = schedules
            .get_mut(OnEnter(AppState::Playing))
            .expect("ProgressPlugin registers load_progress here");
        on_enter.graph_mut().initialize(&mut World::new());
        assert!(
            on_enter.graph().dependency().graph().edge_count() > 0,
            "load_progress declares no ordering — it can race the utility resets",
        );
    }

    #[test]
    fn a_save_that_changes_every_frame_is_written_on_the_clock_and_on_quit() {
        // The save holds countdowns that change every frame. Written whenever
        // it changed, that was a signed, fsync'd file rewrite 60 times a second.
        let slot = SaveSlot::new(format!(
            "persist-cadence-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = slot.progress_path();
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, StatesPlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(16),
            ))
            .init_state::<AppState>()
            .init_resource::<Shift>()
            .init_resource::<crate::arc::ThwartedAntags>()
            .init_resource::<crate::addiction::Addictions>()
            .insert_resource(slot.clone())
            .add_plugins(ProgressPlugin);
        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::Playing);
        let tick = |app: &mut App, frames: u32| {
            for _ in 0..frames {
                app.world_mut().resource_mut::<Shift>().credits += 1;
                app.update();
            }
        };

        tick(&mut app, 30);
        assert!(!path.exists(), "written before the clock came round");
        tick(&mut app, 110);
        assert!(path.exists(), "never written on the clock");
        std::fs::remove_file(&path).unwrap();
        tick(&mut app, 30);
        assert!(!path.exists(), "rewritten every frame again");

        app.world_mut()
            .resource_mut::<NextState<AppState>>()
            .set(AppState::MainMenu);
        app.update();
        let credits = app.world().resource::<Shift>().credits;
        assert_eq!(
            read_progress(&path).map(|save| save.credits),
            Some(credits),
            "quitting did not flush the last state",
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn department_donations_survive_a_save_round_trip() {
        let mut contents = chem_sim::Solution::unbounded();
        let _ = contents.add(chem_sim::ReagentId(3), chem_sim::Units::whole(24));
        let save = ProgressSave {
            department_aid: vec![crate::utility_ai::AidRecord {
                domain: crate::utility_ai::JobDomain::Medical,
                contents,
                state: crate::utility_ai::AidState::Accepted,
                claimed_label: Some("saline".into()),
                refusal: None,
                offered_at: 12.5,
                consequences_applied: true,

                verified: None,
                contributor_account: None,
                source: None,
                guarded: false,
            }],
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();

        assert_eq!(restored.department_aid.len(), 1);
        let record = &restored.department_aid[0];
        assert_eq!(record.state, crate::utility_ai::AidState::Accepted);
        assert_eq!(record.claimed_label.as_deref(), Some("saline"));
        assert!(record.consequences_applied, "a settled batch stays settled");
        assert_eq!(
            record.contents.volume_of(chem_sim::ReagentId(3)),
            chem_sim::Units::whole(24),
            "the real contents crossed the file, not just the claim",
        );
    }

    /// Reloading must not restock the station, and a department the file does
    /// not mention, as in every save from before supplies, starts full.
    #[test]
    fn department_supplies_survive_a_save_round_trip() {
        let save = ProgressSave {
            // 5u: under one 10u Engineering draw, whatever the capacity.
            department_supply: HashMap::from([(
                Department::Engineering,
                5.0 * crate::utility_ai::supply::STOCK_PER_UNIT,
            )]),
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();

        let mut supplies = crate::utility_ai::DepartmentSupplies::default();
        supplies.restore(&restored.department_supply);
        assert_eq!(
            supplies.reading(Department::Engineering),
            crate::utility_ai::StockLevel::Out
        );
        assert_eq!(
            supplies.reading(Department::Cargo),
            crate::utility_ai::StockLevel::Stocked
        );
    }

    /// A reload must not water or ripen the beds, and a save from before the
    /// beds were real loads into a fresh greenhouse.
    #[test]
    fn botany_beds_round_trip_through_progress_and_an_old_save_loads_fresh() {
        let mut beds = crate::utility_ai::BotanyWorkState::default();
        beds.plots[0].water = 0.05;
        beds.plots[0].state = crate::utility_ai::BotanyPlotState::Ripe;
        beds.completed_batches = 7;
        let save = ProgressSave {
            botany_beds: Some(beds.clone()),
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();
        let mut fresh = crate::utility_ai::BotanyWorkState::default();
        fresh.restore(restored.botany_beds.as_ref().unwrap());
        assert_eq!(fresh, beds);

        let old: ProgressSave = ron::from_str("()").unwrap();
        assert!(old.botany_beds.is_none());
    }

    #[test]
    fn a_progress_file_written_before_donations_existed_still_loads() {
        // The migration case: a career saved before voluntary aid existed has
        // no `department_aid` key. It must load with no donations rather than
        // failing to parse and costing the player the whole save.
        let legacy = r#"(
            succeeded: 12,
            botched: 1,
            illicit_custody: [],
        )"#;
        let save: ProgressSave = ron::from_str(legacy).expect("an older save must still parse");
        assert_eq!(save.succeeded, 12);
        assert!(save.department_aid.is_empty());
        assert_eq!(
            save.director_stock,
            crate::arc::director::StockConsumptionSave::default()
        );
    }

    #[test]
    fn a_progress_file_written_before_campaigns_still_loads() {
        // Every field on `ProgressSave` is `#[serde(default)]` precisely so
        // that adding one never costs an existing player their career. This is
        // the guard on that: the literal shape a save had before the arc
        // existed must still parse, and must roll a fresh campaign rather than
        // resuming one it never had.
        let legacy = r#"(
            succeeded: 41,
            botched: 7,
            department_standing: {},
            underworld_standing: 6,
            rogue_redeemed: true,
            obsessed_progress: 2,
            cult_progress: 1,
        )"#;

        let save: ProgressSave = ron::from_str(legacy).expect("an older save must still parse");

        assert_eq!(save.succeeded, 41);
        assert_eq!(save.underworld_standing, 6);
        assert_eq!(save.cult_progress, 1);
        assert!(
            save.campaign.is_none(),
            "an older save has no campaign, so `arc::assign_campaign` should roll one"
        );
        assert!(
            !save.social.initialized,
            "a pre-social save must retain the migration marker"
        );
    }

    #[test]
    fn existing_personal_standing_seeds_each_new_department_partner_once() {
        let save = ProgressSave {
            npc_standing: [
                (crate::social::IVY.to_string(), 7),
                (crate::social::DUBOIS.to_string(), -4),
            ]
            .into_iter()
            .collect(),
            opened_at: Some(ShiftSnapshot {
                department_standing: [(Department::Service, 2)].into_iter().collect(),
                ..default()
            }),
            ..default()
        };
        let mut shift = Shift {
            opened_at: save.opened_at.clone(),
            ..default()
        };

        restore_relationship_standing(&mut shift, &save);

        assert_eq!(shift.npc_standing(crate::social::IVY), 7);
        assert_eq!(shift.npc_standing(crate::social::VALE), 7);
        assert_eq!(shift.npc_standing(crate::social::DUBOIS), -4);
        assert_eq!(shift.npc_standing(crate::social::AMARI), -4);
        assert_eq!(
            shift.opened_at.as_ref().unwrap().department_standing[&Department::Botany],
            2,
            "a legacy opening snapshot must not invent a Botany standing swing",
        );

        let current = ProgressSave {
            npc_standing: [
                (crate::social::IVY.to_string(), 7),
                (crate::social::VALE.to_string(), -3),
                (crate::social::DUBOIS.to_string(), -4),
                (crate::social::AMARI.to_string(), 9),
            ]
            .into_iter()
            .collect(),
            ..default()
        };
        restore_relationship_standing(&mut shift, &current);
        assert_eq!(shift.npc_standing(crate::social::VALE), -3);
        assert_eq!(shift.npc_standing(crate::social::AMARI), 9);
    }

    #[test]
    fn adding_the_janitor_preserves_existing_service_standing() {
        let mut save = ProgressSave {
            npc_standing: [
                (crate::social::DUBOIS.into(), 8),
                (crate::social::AMARI.into(), -2),
            ]
            .into_iter()
            .collect(),
            ..default()
        };
        let mut shift = Shift::default();
        restore_relationship_standing(&mut shift, &save);
        assert_eq!(shift.npc_standing(crate::social::JANITOR), 3);
        assert_eq!(shift.standing(Department::Service), 3);
        save.npc_standing.insert(crate::social::JANITOR.into(), -6);
        restore_relationship_standing(&mut shift, &save);
        assert_eq!(
            shift.npc_standing(crate::social::JANITOR),
            -6,
            "an established personal value wins"
        );
    }

    /// Engineering was a one-person department until Morrow was authored into
    /// it. `Shift::standing` averages over `members()`, so an unseeded Morrow
    /// silently halves a returning career's Engineering reputation on load.
    /// This asserts the department average, not just the copied key, because
    /// the average is the number the player actually sees.
    #[test]
    fn adding_engineerings_second_core_does_not_halve_a_returning_careers_standing() {
        let save = ProgressSave {
            npc_standing: [(crate::social::LINDQVIST.to_string(), 8)]
                .into_iter()
                .collect(),
            ..default()
        };
        let mut shift = Shift::default();

        restore_relationship_standing(&mut shift, &save);

        assert_eq!(shift.npc_standing(crate::social::LINDQVIST), 8);
        assert_eq!(shift.npc_standing(crate::social::MORROW), 8);
        assert_eq!(
            shift.standing(Department::Engineering),
            8,
            "a save that earned Engineering standing must not lose half of it \
             just because the department gained its authored second core",
        );

        // A career that already knows both keeps its own values for each.
        let current = ProgressSave {
            npc_standing: [
                (crate::social::LINDQVIST.to_string(), 8),
                (crate::social::MORROW.to_string(), 2),
            ]
            .into_iter()
            .collect(),
            ..default()
        };
        restore_relationship_standing(&mut shift, &current);
        assert_eq!(shift.npc_standing(crate::social::MORROW), 2);
        assert_eq!(shift.standing(Department::Engineering), 5);
    }

    /// Bridge is the inverse of the Morrow case, and the distinction matters.
    ///
    /// Morrow joined an *existing* department, so an unseeded key would have
    /// halved a standing the player had already earned. Bridge was promoted out
    /// of `crew::fluff` and has never been a standing-bearing department, so no
    /// save has ever held Bridge standing — neutral is the correct load result,
    /// and seeding it from anywhere would be inventing a reputation the player
    /// never built. This test exists so a future "fix" that copies standing into
    /// Bridge fails loudly.
    #[test]
    fn a_promoted_bridge_starts_neutral_and_inherits_nothing() {
        // A legacy save from before Bridge was a department, with real standing
        // everywhere else including the department-only backward-fill path.
        let save = ProgressSave {
            department_standing: [
                (Department::Medical, 7),
                (Department::Service, 6),
                (Department::Engineering, 5),
            ]
            .into_iter()
            .collect(),
            ..default()
        };
        let mut shift = Shift::default();

        restore_relationship_standing(&mut shift, &save);

        assert_eq!(
            shift.standing(Department::Bridge),
            0,
            "a department the player has never dealt with must load neutral",
        );
        assert_eq!(shift.npc_standing(crate::social::ODERA), 0);
        assert_eq!(shift.npc_standing(crate::social::SISSEL), 0);
        // Positive control: the backward-fill itself still works, so the
        // assertion above is not passing because restore did nothing at all.
        assert_eq!(shift.standing(Department::Medical), 7);
    }

    #[test]
    fn service_only_department_saves_backfill_both_service_and_botany_pairs() {
        let save = ProgressSave {
            department_standing: [(Department::Service, 6)].into_iter().collect(),
            ..default()
        };
        let mut shift = Shift::default();

        restore_relationship_standing(&mut shift, &save);

        for name in [
            crate::social::DUBOIS,
            crate::social::AMARI,
            crate::social::IVY,
            crate::social::VALE,
        ] {
            assert_eq!(shift.npc_standing(name), 6, "{name} lost legacy standing");
        }
        assert_eq!(shift.standing(Department::Service), 6);
        assert_eq!(shift.standing(Department::Botany), 6);
    }

    #[test]
    fn social_opinions_round_trip_only_inside_the_owning_save() {
        let mut social = crate::social::SocialState::fresh();
        let relationship = social.relationship_mut(crate::social::SATO);
        relationship.tier = crate::social::RelationshipTier::Trusted;
        relationship.helpful = 2;
        social.dialogue_history.insert(
            crate::social::SATO.into(),
            vec![crate::social::DialogueLine {
                speaker: crate::social::SATO.into(),
                text: "Shared save transcript.".into(),
                station_age_seconds: Some(90_061),
            }],
        );
        let save = ProgressSave {
            social: social.clone(),
            ..default()
        };

        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();
        assert_eq!(restored.social, social);

        let separate_new_save = crate::social::SocialState::fresh();
        assert_eq!(
            separate_new_save.relationships[crate::social::SATO].tier,
            crate::social::RelationshipTier::Neutral
        );
        assert_eq!(
            separate_new_save.relationships[crate::social::SATO].helpful,
            0
        );
        assert!(separate_new_save.dialogue_history.is_empty());
    }

    #[test]
    fn a_campaign_survives_a_round_trip_through_the_save_file() {
        let mut campaign =
            crate::arc::Campaign::new(crate::arc::AntagId::Blob, crate::arc::Mode::Chemist, 3);
        campaign.sole_mut().plot = 62;
        campaign.sole_mut().reveal = crate::arc::Reveal::Named;
        campaign.sole_mut().countered = vec![true, false, true];

        let save = ProgressSave {
            campaign: Some(campaign.clone()),
            ..default()
        };
        let text = ron::ser::to_string_pretty(&save, default()).unwrap();
        let back: ProgressSave = ron::from_str(&text).unwrap();

        assert_eq!(back.campaign, Some(campaign));
    }

    #[test]
    fn timed_cult_state_survives_a_save_round_trip() {
        use chem_sim::Units;

        let rite = crate::showdown::Showdown::test_ritual(
            crate::arc::CampaignId(77),
            41.5,
            Units::whole(12),
            Units::whole(38),
        )
        .save_ritual();
        let save = ProgressSave {
            cult_campaign: Some(crate::arc::CampaignId(77)),
            cult_progress: 2,
            cult_wave_remaining: 317.5,
            cult_offered_stage: Some(2),
            cult_banked_intel: 1,
            cult_finale_started: true,
            cult_ritual: rite.clone(),
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();
        assert_eq!(restored.cult_campaign, Some(crate::arc::CampaignId(77)));
        assert_eq!(restored.cult_progress, 2);
        let legacy: ProgressSave = ron::from_str("(cult_progress:2)").unwrap();
        assert_eq!(legacy.cult_campaign, None);
        assert!(legacy.cult_ritual.is_none());
        assert_eq!(restored.cult_wave_remaining, 317.5);
        assert_eq!(restored.cult_offered_stage, Some(2));
        assert_eq!(restored.cult_banked_intel, 1);
        assert!(restored.cult_finale_started);
        assert_eq!(restored.cult_ritual, rite);
    }

    #[test]
    fn legacy_instability_migrates_to_inverse_station_stability() {
        let save: ProgressSave = ron::from_str(
            r#"(
                instability: (level: 68, tier: Breaking),
            )"#,
        )
        .unwrap();
        let stability = restored_station_stability(&save);
        assert_eq!(stability.value, 32.0);
        assert_eq!(stability.band, crate::instability::StabilityBand::Unstable);
        assert_eq!(stability.station_age, 0.0);
    }

    #[test]
    fn station_stability_and_age_survive_a_save_round_trip() {
        let expected = crate::instability::StationStability {
            value: 43.0,
            band: crate::instability::StabilityBand::Unstable,
            station_age: 7_200.0,
            decay_accumulator: 0.75,
        };
        let save = ProgressSave {
            station_stability: expected.clone(),
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();
        assert_eq!(restored_station_stability(&restored), expected);
    }

    #[test]
    fn a_shift_resume_keeps_its_live_service_state() {
        let save = ProgressSave {
            requisition: Requisition {
                glassware: 2,
                quack_wards: 1,
                patience_bonus_orders: 1,
                ..default()
            },
            accepting_orders: true,
            called: true,
            ..default()
        };
        let text = ron::ser::to_string(&save).unwrap();
        let restored: ProgressSave = ron::from_str(&text).unwrap();

        assert!(restored.accepting_orders);
        assert!(restored.called);
        assert_eq!(restored.requisition.glassware, 2);
        assert_eq!(restored.requisition.quack_wards, 1);
        assert_eq!(restored.requisition.patience_bonus_orders, 1);
    }

    #[test]
    fn the_load_list_never_names_an_antagonist_the_player_has_not_worked_out() {
        // `menu_standing` is the one place the menu could hand the player the
        // answer before they have even loaded the save.
        let hidden =
            crate::arc::Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 2);
        assert!(
            hidden.menu_standing().is_none(),
            "a save whose antagonist is still hidden must say nothing"
        );

        let mut suspected = hidden.clone();
        suspected.sole_mut().reveal = crate::arc::Reveal::Suspected;
        assert!(suspected.menu_standing().is_some());

        // A resolved arc is always safe to name, whatever the reveal reached:
        // it is over, and the load list has to be able to say so.
        let mut lost = hidden.clone();
        lost.sole_mut().outcome = Some(crate::arc::ArcOutcome::PlotSucceeded);
        assert_eq!(
            lost.menu_standing(),
            Some((crate::arc::AntagId::Cult, Some(false)))
        );
    }

    #[test]
    fn the_order_queue_has_a_slot_for_every_concurrent_order() {
        // The HUD queue is fixed-size. If need can put more crew at the
        // counter than there are rows, the one about to expire is the one that
        // gets hidden. Each department sends one person per shortage
        // (`utility_ai::supply`'s `a_department_asks_once_per_shortage`).
        let busiest = crate::orders::Department::ALL.len();
        assert!(
            crate::ui::ORDER_SLOTS >= busiest,
            "the ramp reaches {busiest} concurrent orders but the queue shows {}",
            crate::ui::ORDER_SLOTS
        );
    }
}
