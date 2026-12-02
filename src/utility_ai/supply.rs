//! Abstract operating reserves for departments without a physical inventory.
//!
//! Completed orders refill these reserves. Shortages slow work, increase
//! accidents, and eventually cost standing and stability. Medical is excluded
//! entirely: its five treatment classes come from actual batches in `AidIntakes`.
//! Botany and Security also manage their own inventory and replenishment.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use rand::prelude::*;

use super::aid::StockLevel;
use super::jobs::JobDomain;
use crate::instability::StabilityEvent;
use crate::orders::{Department, Need, OrderKind, OrderResolved, Remedy, Shift};
use crate::radio::{RadioEntry, RadioLog};

/// Seconds after entering the station before anything runs down, so a co-op
/// group can gather before the first cost lands.
const GRACE_SECONDS: f32 = 180.0;
/// How often supplies are drawn down. Stepped rather than per frame so the
/// saved levels, and therefore `progress.ron`, change at most this often.
const TICK_SECONDS: f32 = 10.0;
/// How long a full store lasts with nothing delivered.
const FULL_TO_EMPTY_SECONDS: f32 = 40.0 * 60.0;
/// What one good delivery from a department's own crew puts back.
const REFILL_PER_ORDER: f32 = 0.4;
/// Below this a department reads "low" and starts working slower and less
/// safely. Both effects grow linearly to their worst at empty.
const LOW: f32 = 0.35;
/// A department sends someone to the counter only below this, counting the
/// refill its open orders will bring. No more than [`REFILL_PER_ORDER`], so a
/// department never has more than one order open for the same shortage.
const ASK_BELOW: f32 = 0.4;
const _: () = assert!(ASK_BELOW <= REFILL_PER_ORDER);
/// Where a fresh career's departments start: see [`DepartmentSupplies::fresh`].
const FRESH_LEVELS: (f32, f32) = (0.45, 0.9);
/// How much longer a job takes at empty: 0.6 is 60% longer.
const EMPTY_PACE_COST: f32 = 0.6;
/// How much likelier an accident is at empty: 1.5 is two and a half times.
const EMPTY_RISK_BONUS: f32 = 1.5;
/// Seconds spent out of supplies per point of standing, and of stability, lost.
const OUT_PENALTY_SECONDS: f32 = 120.0;
/// How much harder an empty department leans on the order draw: 3.0 makes it
/// four times as likely to be the one asking as a fully stocked one.
const NEED_BOOST: f32 = 3.0;
/// Same slowdown `shift::impatience` gives a called shift: stopping to read
/// the debrief is legitimate, but a career parked for an hour still finds the
/// station has got on without it.
const DEBRIEF_SLOWDOWN: f32 = 3.0;
/// How much longer a job takes in a department the Blob has fully covered:
/// 3.0 is four times as long. Grows linearly with how much is covered.
const INFESTED_PACE_COST: f32 = 3.0;
/// How much likelier an accident is in a fully covered department.
const INFESTED_RISK_BONUS: f32 = 3.0;
/// How much longer a job takes while the rogue AI holds the department's
/// terminal: 1.0 is twice as long. Lighter than the Blob, which is physically
/// in the room.
const INTERFERED_PACE_COST: f32 = 1.0;
/// How much likelier an accident is with the terminal seized.
const INTERFERED_RISK_BONUS: f32 = 1.0;
/// How much longer a job takes while a chemist has the department's air duct
/// shut in maintenance: 0.5 is half as long again. Enough that shutting every
/// duct against the rogue AI is a real price, not a free precaution.
const STALE_AIR_PACE_COST: f32 = 0.5;
/// How much likelier an accident is in stale air.
const STALE_AIR_RISK_BONUS: f32 = 0.5;

/// Departments whose store is something real they draw down and ask for
/// themselves, so the clock, the generic refill and the generic ask leave
/// them alone: Botany's nutrient tank (`botany`), Security's restraint kit
/// (`security_asks`), and Medical's medicine batches (`medical_stock`).
/// Medical has no numeric reserve or generic shortage penalties.
pub(crate) fn self_stocked(department: Department) -> bool {
    matches!(
        department,
        Department::Botany | Department::Security | Department::Medical
    )
}

/// What a department stocks from its supply intake: the jobs a donated bottle
/// has to do, judged on what is really in it (`Remedy::accepts`). Medical
/// accepts its bottles by label instead, so its classes only decide what a
/// donation is worth. Empty: the department takes no stock from Chemistry.
///
/// The first class is the department's reserve, the level its routine work
/// draws. Botany's others are treatment shelves (`botany::SHELVES`). A
/// reagent is filed under the first class whose job it does
/// ([`stock_class_of`]), so the order matters: ammonia and sterilizine are
/// both toxic enough to count as pesticide, and go to the tank and the
/// sterilant shelf.
pub(crate) fn stock_classes(department: Department) -> &'static [Remedy] {
    const MEDICAL: [Remedy; 5] = [
        Remedy::Stock(Need::Burns),
        Remedy::Stock(Need::Bleeding),
        Remedy::Stock(Need::Poisoning),
        Remedy::Stock(Need::Breathing),
        Remedy::Stock(Need::Concussion),
    ];
    match department {
        Department::Medical => &MEDICAL,
        Department::Botany => &[Remedy::Fertiliser, Remedy::Sterilant, Remedy::Pesticide],
        Department::Security => &[Remedy::Restraint],
        Department::Engineering | Department::Cargo | Department::Service | Department::Bridge => {
            &[]
        }
    }
}

/// Which of `department`'s stores a reagent goes into: the first class whose
/// job it does.
pub(crate) fn stock_class_of(
    department: Department,
    reagent: &chem_sim::Reagent,
) -> Option<Remedy> {
    stock_classes(department)
        .iter()
        .copied()
        .find(|class| class.accepts(reagent))
}

/// What a stock class is called on the lab's signs and the intake panel.
pub(crate) fn class_name(class: Remedy) -> &'static str {
    match class {
        Remedy::Stock(need) | Remedy::Treat(need) => super::medical_stock::CLASSES
            .iter()
            .find(|(class, ..)| *class == need)
            .map_or("Medicine", |(_, _, name, _)| *name),
        Remedy::Fertiliser => "Fertiliser",
        Remedy::Restraint => "Restraint",
        Remedy::Coolant => "Coolant",
        Remedy::Suppressant => "Suppressant",
        Remedy::Sealant => "Sealant",
        Remedy::Heat => "Igniter",
        Remedy::Charge => "Charge",
        Remedy::Wash(_) => "Cleaner",
        Remedy::Pesticide => "Pesticide",
        Remedy::Sterilant => "Sterilant",
        Remedy::Analysis => "Analysis",
    }
}

/// The units in `contents` that do one of `department`'s stock jobs.
pub(crate) fn working_units(
    department: Department,
    contents: &chem_sim::Solution,
    db: &crate::chem_data::ChemDb,
) -> chem_sim::Units {
    let classes = stock_classes(department);
    contents
        .iter()
        .filter(|(id, _)| {
            let reagent = db.reagents.get(*id);
            classes.iter().any(|class| class.accepts(reagent))
        })
        .fold(chem_sim::Units::ZERO, |sum, (_, amount)| sum + amount)
}

/// The least one piece of a department's work takes from its store.
fn smallest_draw(department: Department) -> f32 {
    match department {
        Department::Botany => super::botany::FEED_DRAW,
        Department::Security => super::security_asks::KIT_DRAW,
        _ => 0.0,
    }
}

/// How much of a department's store one working unit puts back: 25 units
/// fill it from empty.
pub(crate) const STOCK_PER_UNIT: f32 = 0.04;

/// Working units a donation needs to pay one delivery: 0.4 of a store, what
/// one window restock order used to put back.
pub(crate) const UNITS_PER_DELIVERY: f32 = 10.0;

/// The director pushes a rate here; supplies never inspect director state.
/// Accumulate weighted seconds so a rate change inside a ten-second stock
/// tick applies only to the time spent at that rate.
#[derive(Clone, Debug)]
struct BackgroundDrain {
    multiplier: f32,
    tick: f32,
}

impl Default for BackgroundDrain {
    fn default() -> Self {
        Self {
            multiplier: 1.0,
            tick: 0.0,
        }
    }
}

#[derive(Resource, Clone, Debug, Default)]
pub struct DepartmentSupplies {
    /// Missing means full: a save from before supplies. A fresh career is
    /// seeded part stocked by `reset_supplies`.
    levels: HashMap<Department, f32>,
    /// Session scratch, never saved. Reloading gives a fresh grace period for
    /// the reason `shift::impatience` gives one.
    session_age: f32,
    tick: f32,
    background_drain: BackgroundDrain,
    out_for: HashMap<Department, f32>,
    /// How much of each department something hostile has physically covered
    /// (the Blob), 0 to 1. Work slows and accidents rise with it. Session
    /// state, rewritten every tick by whoever owns the growth; never saved.
    infestation: HashMap<Department, f32>,
    /// The reading each department's desk last spoke about. Kept between
    /// frames because Botany and Security draw their stores in their own
    /// systems, so a drop rarely happens inside [`run_supplies`].
    announced: HashMap<Department, StockLevel>,
    /// Stock classes whose store has not opened yet ([`mark_offline_reserves`]):
    /// nothing it takes is discovered, and its slot in the career has not
    /// come or its recipe is not ready to study. The department copes without it: nothing
    /// is drawn, it never reads low or out, and nobody is sent to the window.
    /// A useful bottle that reaches its box still goes in. Empty by default,
    /// so a store is online until the lab is shown not to have an answer.
    offline: HashSet<Remedy>,
    /// Departments whose terminal the rogue AI holds, 0 to 1. Session state,
    /// rewritten every tick by `rogue_ai`; never saved.
    interference: HashMap<Department, f32>,
    /// Departments whose maintenance air duct is shut. Session state,
    /// rewritten every tick by `rogue_ai::ducts` from the saved valve list.
    stale_air: HashSet<Department>,
}

impl DepartmentSupplies {
    /// Sets background consumption only. Physical uses, shortage penalties,
    /// and delivery refills do not consult this rate. It is session scratch,
    /// excluded from the saved stock snapshot.
    pub(crate) fn set_background_drain_multiplier(&mut self, multiplier: f32) {
        self.background_drain.multiplier = if multiplier.is_finite() {
            multiplier.clamp(0.5, 2.0)
        } else {
            1.0
        };
    }

    /// A fresh career's: part stocked, each department at its own level, so
    /// the first asks come soon and not all at once.
    pub fn fresh(rng: &mut impl Rng) -> Self {
        let mut supplies = Self::default();
        for department in Department::ALL
            .into_iter()
            .filter(|department| *department != Department::Medical)
        {
            supplies.set(
                department,
                rng.random_range(FRESH_LEVELS.0..=FRESH_LEVELS.1),
            );
        }
        supplies
    }

    pub fn level(&self, department: Department) -> f32 {
        if department == Department::Medical {
            return 1.0;
        }
        self.levels.get(&department).copied().unwrap_or(1.0)
    }

    /// Puts `amount` back into this department's store.
    pub(super) fn refill(&mut self, department: Department, amount: f32) {
        let level = self.level(department);
        self.set(department, level + amount);
        self.out_for.remove(&department);
    }

    /// Below [`LOW`]: the department works slower and less safely.
    pub(crate) fn running_low(&self, department: Department) -> bool {
        self.online(department) && self.level(department) < LOW
    }

    /// Not enough left for the department's next piece of work: Botany cannot
    /// feed a bed, Security cannot check its kit. The reading, the shortage
    /// penalties and the urgent window visit all turn on this one line, so a
    /// tank with a few dregs in it never stalls a bed while nobody asks.
    pub(crate) fn run_out(&self, department: Department) -> bool {
        let level = self.level(department);
        self.online(department) && (level <= 0.0 || level < smallest_draw(department))
    }

    /// Whether this department's reserve, its first stock class, has opened
    /// ([`mark_offline_reserves`]), so it is drawn down and the department
    /// needs the chemist.
    pub(crate) fn online(&self, department: Department) -> bool {
        stock_classes(department)
            .first()
            .is_none_or(|class| self.class_online(*class))
    }

    /// Whether this stock class's store has opened.
    pub(crate) fn class_online(&self, class: Remedy) -> bool {
        !self.offline.contains(&class)
    }

    /// Whether any of the department's stores has opened, so its box wants
    /// stock.
    pub(crate) fn takes_stock(&self, department: Department) -> bool {
        stock_classes(department)
            .iter()
            .any(|class| self.class_online(*class))
    }

    /// How many working units this department's store has room for.
    pub(crate) fn room_units(&self, department: Department) -> f32 {
        (1.0 - self.level(department)).max(0.0) / STOCK_PER_UNIT
    }

    /// Takes `amount` from this department's store, if it has that much. An
    /// offline store is not drawn: the department copes without it.
    pub(crate) fn draw(&mut self, department: Department, amount: f32) -> bool {
        if !self.online(department) {
            return true;
        }
        let level = self.level(department);
        if level < amount {
            return false;
        }
        self.set(department, level - amount);
        true
    }

    /// Takes up to `amount`: whatever is left, when that is less.
    pub(crate) fn use_up(&mut self, department: Department, amount: f32) {
        if !self.online(department) {
            return;
        }
        let level = self.level(department);
        self.set(department, level - amount);
    }

    fn set(&mut self, department: Department, level: f32) {
        if department == Department::Medical {
            return;
        }
        self.levels.insert(department, level.clamp(0.0, 1.0));
    }

    /// `0` at or above [`LOW`], `1` when empty, and `0` while offline.
    fn shortage(&self, department: Department) -> f32 {
        if !self.online(department) {
            return 0.0;
        }
        ((LOW - self.level(department)) / LOW).clamp(0.0, 1.0)
    }

    /// Multiplier on how long a job takes.
    pub fn pace_scale(&self, department: Department) -> f32 {
        (1.0 + EMPTY_PACE_COST * self.shortage(department))
            * (1.0 + INFESTED_PACE_COST * self.infestation(department))
            * (1.0 + INTERFERED_PACE_COST * self.interference(department))
            * (1.0 + STALE_AIR_PACE_COST * self.stale(department))
    }

    /// Multiplier on a job's authored accident risk.
    pub fn risk_scale(&self, department: Department) -> f32 {
        (1.0 + EMPTY_RISK_BONUS * self.shortage(department))
            * (1.0 + INFESTED_RISK_BONUS * self.infestation(department))
            * (1.0 + INTERFERED_RISK_BONUS * self.interference(department))
            * (1.0 + STALE_AIR_RISK_BONUS * self.stale(department))
    }

    /// Relative chance this department's crew is the next to place an order.
    pub fn order_weight(&self, department: Department) -> f32 {
        1.0 + NEED_BOOST * (1.0 - self.level(department))
    }

    /// Whether this department needs to send someone, given `open` orders of
    /// its own already on their way.
    pub fn asking(&self, department: Department, open: usize) -> bool {
        self.level(department) + REFILL_PER_ORDER * (open as f32) < ASK_BELOW
    }

    pub fn reading(&self, department: Department) -> StockLevel {
        let level = self.level(department);
        if !self.online(department) {
            StockLevel::Stocked
        } else if self.run_out(department) {
            StockLevel::Out
        } else if level < LOW {
            StockLevel::Low
        } else {
            StockLevel::Stocked
        }
    }

    /// How much of this department is covered by hostile growth, 0 to 1.
    pub fn infestation(&self, department: Department) -> f32 {
        self.infestation.get(&department).copied().unwrap_or(0.0)
    }

    /// Replaces every department's coverage. Missing means clear.
    pub fn set_infestation(&mut self, coverage: HashMap<Department, f32>) {
        let coverage: HashMap<Department, f32> = coverage
            .into_iter()
            .filter(|(_, share)| *share > 0.0)
            .map(|(department, share)| (department, share.min(1.0)))
            .collect();
        if self.infestation != coverage {
            self.infestation = coverage;
        }
    }

    /// How much of this department's control the rogue AI holds, 0 to 1.
    pub fn interference(&self, department: Department) -> f32 {
        self.interference.get(&department).copied().unwrap_or(0.0)
    }

    /// Replaces every department's interference. Missing means clear.
    pub fn set_interference(&mut self, held: HashMap<Department, f32>) {
        let held: HashMap<Department, f32> = held
            .into_iter()
            .filter(|(_, share)| *share > 0.0)
            .map(|(department, share)| (department, share.min(1.0)))
            .collect();
        if self.interference != held {
            self.interference = held;
        }
    }

    /// `1` while this department breathes stale air, else `0`.
    fn stale(&self, department: Department) -> f32 {
        if self.stale_air.contains(&department) {
            1.0
        } else {
            0.0
        }
    }

    /// Replaces the set of departments with a shut air duct.
    pub fn set_stale_air(&mut self, shut: HashSet<Department>) {
        if self.stale_air != shut {
            self.stale_air = shut;
        }
    }

    pub fn snapshot(&self) -> HashMap<Department, f32> {
        self.levels
            .iter()
            .filter(|(department, _)| **department != Department::Medical)
            .map(|(department, level)| (*department, *level))
            .collect()
    }

    pub fn restore(&mut self, levels: &HashMap<Department, f32>) {
        for (department, level) in levels {
            if *department == Department::Medical {
                continue;
            }
            self.set(*department, *level);
        }
    }
}

/// A save's own levels replace these: `shift::load_progress` restores after
/// `UtilityResetSet`.
fn reset_supplies(mut supplies: ResMut<DepartmentSupplies>) {
    *supplies = DepartmentSupplies::fresh(&mut rand::rng());
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_supplies(
    time: Res<Time>,
    mut resolved: MessageReader<OrderResolved>,
    mut supplies: ResMut<DepartmentSupplies>,
    mut problems: ResMut<super::DepartmentProblemDirector>,
    mut stability: MessageWriter<StabilityEvent>,
    mut shift: Option<ResMut<Shift>>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    // Only honest, completed work for the department's own crew: an illicit
    // or antagonist order is not the department being supplied.
    for report in resolved.read() {
        if report.kind != OrderKind::Normal || !report.outcome.is_good() {
            continue;
        }
        let Some(department) = Department::from_role(&report.role) else {
            continue;
        };
        // Botany's tank is refilled by fertiliser it asked for, Security's kit
        // by what subdues, not by any order their crew happens to place.
        if self_stocked(department) {
            continue;
        }
        let level = supplies.level(department);
        supplies.set(department, level + REFILL_PER_ORDER);
        supplies.out_for.remove(&department);
    }

    let dt = time.delta_secs();
    supplies.session_age += dt;
    supplies.tick += dt;
    let multiplier = supplies.background_drain.multiplier;
    supplies.background_drain.tick += dt * multiplier;
    if supplies.tick >= TICK_SECONDS {
        let elapsed = std::mem::take(&mut supplies.tick);
        let background_elapsed = std::mem::take(&mut supplies.background_drain.tick);
        if supplies.session_age >= GRACE_SECONDS {
            let debrief = shift.as_ref().is_some_and(|shift| shift.called);
            let background_elapsed = if debrief {
                background_elapsed / DEBRIEF_SLOWDOWN
            } else {
                background_elapsed
            };
            let elapsed = if debrief {
                elapsed / DEBRIEF_SLOWDOWN
            } else {
                elapsed
            };
            for department in Department::ALL {
                // Medical has no operating-supply resource. Its real medicine
                // batches and patients own both readiness and consequences.
                if department == Department::Medical {
                    supplies.out_for.remove(&department);
                    continue;
                }
                // Drawn down by real work (feeding beds, checking kit), not
                // by the clock.
                if !self_stocked(department) && supplies.online(department) {
                    let level = supplies.level(department);
                    supplies.set(
                        department,
                        level - background_elapsed / FULL_TO_EMPTY_SECONDS,
                    );
                }
                if !supplies.run_out(department) {
                    supplies.out_for.remove(&department);
                    continue;
                }
                let out_for = supplies.out_for.entry(department).or_default();
                *out_for += elapsed;
                while *out_for >= OUT_PENALTY_SECONDS {
                    *out_for -= OUT_PENALTY_SECONDS;
                    if let Some(shift) = shift.as_mut() {
                        shift.adjust(department, -1);
                    }
                    stability.write(StabilityEvent::SupplyShortage);
                }
            }
        }
    }

    // Said on the radio as it gets worse, never as it recovers, so the player
    // hears about a shortage without being told the same thing twice. The
    // first reading after a load is only noted.
    for department in Department::ALL {
        if department == Department::Medical {
            continue;
        }
        let now = supplies.reading(department);
        let Some(was) = supplies.announced.insert(department, now) else {
            continue;
        };
        if now >= was {
            continue;
        }
        let text = match (now, department) {
            (StockLevel::Low, Department::Botany) => {
                "the nutrient tank's running low. The beds won't keep growing on water alone."
            }
            (StockLevel::Out, Department::Botany) => {
                "the nutrient tank's empty. The beds are starving and everything's going slow."
            }
            (StockLevel::Low, Department::Security) => {
                "the restraint kit's running low. Officers are being told to ask nicely."
            }
            (StockLevel::Out, Department::Security) => {
                "the restraint kit's empty. If anyone needs subduing, we'll be shouting at them."
            }
            (StockLevel::Low, _) => {
                "we're running low on what Chemistry sends us. Work's slowing down."
            }
            (StockLevel::Out, _) => {
                "we're out of Chemistry supplies. Everything's taking longer and people are getting careless."
            }
            (StockLevel::Stocked, _) => continue,
        };
        if let Some(radio) = radio.as_mut() {
            radio.push(
                RadioEntry::new(
                    crate::radio::channel_for(department.label()),
                    format!("{}: {text}", department.label()),
                )
                .speaker(format!("{} Desk", department.label()))
                .negative(),
            );
        }
    }

    for department in Department::ALL {
        problems.set_risk_scale(
            JobDomain::from_department(department),
            supplies.risk_scale(department),
        );
    }
}

/// How often a store's online state is rechecked when nothing was learned.
const ONLINE_CHECK_SECONDS: f32 = 5.0;

/// The station age ([`crate::orders::Shift::station_age_seconds`]) at which a
/// store opens even though Chemistry has not discovered anything it takes.
/// Staggered, so a fresh career learns one store before the next competes
/// with it. A class without a slot opens only on discovery. Pesticide needs
/// none: dispensed sulfur does the job from the first minute.
// ponytail: first guesses; tune from fresh-career playtests.
fn opens_by(class: Remedy) -> u32 {
    match class {
        Remedy::Fertiliser => 5 * 60,
        Remedy::Sterilant => 10 * 60,
        Remedy::Restraint => 15 * 60,
        _ => u32::MAX,
    }
}

/// Takes each stock class's store offline until the lab is ready for it, and
/// opens it the moment the chemist discovers a recipe it takes. Failing
/// that, it opens at its slot in the career ([`opens_by`]) if its recipe is
/// ready to study, every input already obtainable: the department's need is
/// then how the station teaches discovery, technique and all. A store whose
/// answer is further out stays offline, so it never asks for a recipe the
/// chemist has no way yet to reach.
fn mark_offline_reserves(
    time: Res<Time>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    mut supplies: ResMut<DepartmentSupplies>,
    mut since: Local<f32>,
) {
    let (Some(knowledge), Some(db)) = (knowledge, db) else {
        return;
    };
    *since += time.delta_secs();
    if !knowledge.is_changed() && *since < ONLINE_CHECK_SECONDS {
        return;
    }
    *since = 0.0;
    let made = knowledge.available_reagents(&db);
    let studied = knowledge.development_reagents(&db);
    let age = shift.map_or(0, |shift| shift.station_age_seconds);
    let takes = |class: Remedy, reagents: &HashSet<chem_sim::ReagentId>| {
        reagents
            .iter()
            .any(|reagent| class.accepts(db.reagents.get(*reagent)))
    };
    let offline: HashSet<Remedy> = Department::ALL
        .into_iter()
        .filter(|department| *department != Department::Medical)
        .flat_map(|department| stock_classes(department).iter().copied())
        .filter(|class| {
            !takes(*class, &made) && !(age >= opens_by(*class) && takes(*class, &studied))
        })
        .collect();
    if supplies.offline != offline {
        supplies.offline = offline;
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<DepartmentSupplies>()
        .add_message::<OrderResolved>()
        .add_message::<StabilityEvent>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            reset_supplies
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            Update,
            (mark_offline_reserves, run_supplies)
                .chain()
                .after(crate::arc::director::DirectorDecisions)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct Charged(usize);

    fn count_stability(mut events: MessageReader<StabilityEvent>, mut charged: ResMut<Charged>) {
        charged.0 += events
            .read()
            .filter(|event| matches!(event, StabilityEvent::SupplyShortage))
            .count();
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DepartmentSupplies>()
            .init_resource::<super::super::DepartmentProblemDirector>()
            .init_resource::<Shift>()
            .init_resource::<Charged>()
            .add_message::<OrderResolved>()
            .add_message::<StabilityEvent>()
            .add_systems(Update, (run_supplies, count_stability).chain());
        app
    }

    fn run_for(app: &mut App, seconds: u32) {
        for _ in 0..seconds {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs(1));
            app.update();
        }
    }

    fn delivered(role: &str, kind: OrderKind) -> OrderResolved {
        OrderResolved {
            name: format!("someone in {role}"),
            role: role.into(),
            reagent: None,
            category: None,
            outcome: crate::orders::Outcome::Success,
            kind,
            quality: None,
            development: false,
            campaign: None,
            counter_step: None,
        }
    }

    /// Builds the schedule, which is where two of a system's own parameters
    /// that clash (B0001) would panic: a clash no build or other test sees.
    #[test]
    fn the_schedule_builds_without_query_conflicts() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((mark_offline_reserves, run_supplies));
        schedule.initialize(&mut world).unwrap();
    }

    /// A store that has not opened yet is out of play: work does not
    /// draw it, it never reads low or out, and so nobody is sent and nothing
    /// is charged. A useful bottle that reaches it still goes in.
    #[test]
    fn an_offline_store_is_never_drawn_short_or_charged() {
        let mut supplies = DepartmentSupplies::default();
        supplies.use_up(Department::Security, 0.99);
        supplies.offline.insert(Remedy::Restraint);
        let level = supplies.level(Department::Security);
        assert!(supplies.draw(Department::Security, 0.5), "the work goes ahead");
        supplies.use_up(Department::Security, 0.5);
        assert_eq!(supplies.level(Department::Security), level, "and draws nothing");
        assert!(!supplies.run_out(Department::Security));
        assert!(!supplies.running_low(Department::Security));
        assert_eq!(supplies.reading(Department::Security), StockLevel::Stocked);
        assert_eq!(supplies.risk_scale(Department::Security), 1.0);
        supplies.refill(Department::Security, 0.2);
        assert!(supplies.level(Department::Security) > level, "a bottle still lands");
    }

    /// Which of Botany's and Security's stores are open in a fresh career
    /// that has learned what `learn` teaches it and is `age` station-seconds
    /// old.
    fn opened(
        learn: impl FnOnce(&mut crate::knowledge::Knowledge, &crate::chem_data::ChemDb),
        age: u32,
    ) -> Vec<Remedy> {
        let db = crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let mut known = crate::knowledge::Knowledge::new(&db);
        learn(&mut known, &db);
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(db)
            .insert_resource(known)
            .insert_resource(crate::orders::Shift {
                station_age_seconds: age,
                ..default()
            })
            .init_resource::<DepartmentSupplies>()
            .add_systems(Update, mark_offline_reserves);
        app.update();
        let supplies = app.world().resource::<DepartmentSupplies>();
        [Department::Botany, Department::Security]
            .into_iter()
            .flat_map(|department| stock_classes(department).iter().copied())
            .filter(|class| supplies.class_online(*class))
            .collect()
    }

    /// Stores open one at a time in a fresh career: the tank at its slot,
    /// the restraint kit later, each asking for a recipe that is ready to
    /// study but not yet discovered. Sterilizine is further off than that, so
    /// its shelf waits. Falsified by opening them together, or at start.
    #[test]
    fn stores_open_one_at_a_time_on_the_career_clock() {
        use Remedy::{Fertiliser, Pesticide, Restraint};
        let fresh = |_: &mut crate::knowledge::Knowledge, _: &crate::chem_data::ChemDb| {};
        assert_eq!(
            opened(fresh, 0),
            [Pesticide],
            "dispensed sulfur does the job"
        );
        assert_eq!(opened(fresh, opens_by(Fertiliser)), [Fertiliser, Pesticide]);
        assert_eq!(
            opened(fresh, opens_by(Restraint)),
            [Fertiliser, Pesticide, Restraint]
        );
    }

    /// Discovering what a store takes opens it at once, whatever the clock;
    /// a recipe brought within study opens its store at its slot.
    #[test]
    fn discovering_what_a_store_takes_opens_it_early() {
        let learn = |keys: &'static [&'static str]| {
            move |known: &mut crate::knowledge::Knowledge, db: &crate::chem_data::ChemDb| {
                for key in keys {
                    let reagent = db.reagent(key);
                    assert!(
                        !known.available_reagents(db).contains(&reagent),
                        "starts undiscovered"
                    );
                    known.learn(db.reactions.producer_of(reagent).unwrap().id);
                }
            }
        };
        assert_eq!(
            opened(learn(&["ammonia"]), 0),
            [Remedy::Fertiliser, Remedy::Pesticide]
        );
        let cleaner = learn(&["ammonia", "space_cleaner"]);
        assert!(
            opened(cleaner, opens_by(Remedy::Sterilant)).contains(&Remedy::Sterilant),
            "sterilizine is ready to study"
        );
    }

    /// Below the smallest draw is out, at it is not: Botany cannot feed a bed
    /// on the dregs, and must not be left starving with nobody asking.
    #[test]
    fn out_means_too_little_for_the_next_piece_of_work() {
        let mut supplies = DepartmentSupplies::default();
        supplies.use_up(Department::Botany, 1.0 - super::super::botany::FEED_DRAW);
        assert!(!supplies.run_out(Department::Botany), "exactly one feed left");
        supplies.use_up(Department::Botany, 0.001);
        assert!(supplies.run_out(Department::Botany));
        assert_eq!(supplies.reading(Department::Botany), StockLevel::Out);
        supplies.refill(Department::Botany, 10.0 * STOCK_PER_UNIT);
        assert!(!supplies.run_out(Department::Botany), "one bottle recovers it");
    }

    /// The AFK run that asked for this: nothing delivered, lab never opened.
    /// Falsified by removing the drain, or the penalty loop.
    #[test]
    fn a_department_nobody_supplies_runs_out_then_costs_standing_and_stability() {
        let mut app = app();
        let standing = app.world().resource::<Shift>().standing(Department::Cargo);

        run_for(&mut app, GRACE_SECONDS as u32 - 10);
        let supplies = app.world().resource::<DepartmentSupplies>();
        assert_eq!(
            supplies.level(Department::Cargo),
            1.0,
            "the grace was spent"
        );

        run_for(&mut app, 10 + FULL_TO_EMPTY_SECONDS as u32 + 10);
        let supplies = app.world().resource::<DepartmentSupplies>();
        for department in Department::ALL {
            if !self_stocked(department) {
                assert_eq!(supplies.reading(department), StockLevel::Out);
            }
        }
        assert_eq!(
            app.world().resource::<Charged>().0,
            0,
            "charged before any wait"
        );

        run_for(&mut app, 2 * OUT_PENALTY_SECONDS as u32);
        assert_eq!(
            app.world().resource::<Shift>().standing(Department::Cargo),
            standing - 2,
        );
        assert_eq!(
            app.world().resource::<Charged>().0,
            2 * (Department::ALL.len() - 3),
            "each department out of supplies costs the station",
        );
    }

    /// Botany's store is its nutrient tank and Security's its restraint kit:
    /// only real work draws them down, but running dry still costs. Falsified
    /// by draining either on the clock again, or by skipping it in the penalty
    /// loop.
    #[test]
    fn a_self_stocked_store_does_not_drain_on_the_clock_but_still_costs_when_empty() {
        for department in [Department::Botany, Department::Security] {
            let mut app = app();
            let standing = app.world().resource::<Shift>().standing(department);
            run_for(
                &mut app,
                GRACE_SECONDS as u32 + FULL_TO_EMPTY_SECONDS as u32 + 10,
            );
            assert_eq!(
                app.world()
                    .resource::<DepartmentSupplies>()
                    .level(department),
                1.0,
                "{department:?}"
            );

            assert!(app
                .world_mut()
                .resource_mut::<DepartmentSupplies>()
                .draw(department, 1.0));
            run_for(&mut app, OUT_PENALTY_SECONDS as u32 + 10);
            assert_eq!(
                app.world().resource::<Shift>().standing(department),
                standing - 1,
                "{department:?}"
            );
        }
    }

    /// Falsified by refilling every department, or by counting illicit or
    /// personal work.
    #[test]
    fn a_completed_order_refills_only_the_department_whose_crew_placed_it() {
        let mut app = app();
        let low: HashMap<_, _> = Department::ALL.map(|department| (department, 0.1)).into();
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .restore(&low);
        app.world_mut()
            .write_message(delivered("Engineering", OrderKind::Normal));
        app.world_mut()
            .write_message(delivered("Cargo", OrderKind::Illicit));
        app.world_mut()
            .write_message(delivered("Bridge", OrderKind::Personal));
        app.world_mut()
            .write_message(delivered("Security", OrderKind::Normal));
        app.update();

        let supplies = app.world().resource::<DepartmentSupplies>();
        assert!((supplies.level(Department::Engineering) - 0.5).abs() < 1e-5);
        assert!(
            (supplies.level(Department::Security) - 0.1).abs() < 1e-5,
            "the kit refills only from what subdues"
        );
        assert!((supplies.level(Department::Cargo) - 0.1).abs() < 1e-5);
        assert!((supplies.level(Department::Bridge) - 0.1).abs() < 1e-5);
        assert!((supplies.level(Department::Botany) - 0.1).abs() < 1e-5);
    }

    #[test]
    fn a_rate_change_inside_a_stock_tick_only_applies_to_its_own_elapsed_time() {
        let mut app = app();
        run_for(&mut app, GRACE_SECONDS as u32);
        let before = app
            .world()
            .resource::<DepartmentSupplies>()
            .level(Department::Cargo);
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .set_background_drain_multiplier(2.0);
        run_for(&mut app, 5);
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .set_background_drain_multiplier(0.5);
        run_for(&mut app, 5);
        let supplies = app.world().resource::<DepartmentSupplies>();
        assert!(
            (before - supplies.level(Department::Cargo) - 12.5 / FULL_TO_EMPTY_SECONDS).abs()
                < 1e-5
        );
        assert_eq!(supplies.level(Department::Botany), 1.0);
    }

    #[test]
    fn a_stocked_department_is_untouched_and_an_empty_one_pays_in_full() {
        let mut supplies = DepartmentSupplies::default();
        supplies.restore(&HashMap::from([
            (Department::Cargo, LOW),
            (Department::Service, 0.0),
        ]));
        for stocked in [Department::Botany, Department::Cargo] {
            assert_eq!(supplies.pace_scale(stocked), 1.0);
            assert_eq!(supplies.risk_scale(stocked), 1.0);
        }
        assert_eq!(
            supplies.pace_scale(Department::Service),
            1.0 + EMPTY_PACE_COST
        );
        assert_eq!(
            supplies.risk_scale(Department::Service),
            1.0 + EMPTY_RISK_BONUS
        );
        assert_eq!(supplies.order_weight(Department::Service), 1.0 + NEED_BOOST);
        assert_eq!(supplies.order_weight(Department::Botany), 1.0);
    }

    /// Falsified by counting no refill for an open order: a department would
    /// then keep sending people for one shortage, past the HUD's rows.
    /// (`ASK_BELOW <= REFILL_PER_ORDER` is checked where they are declared.)
    #[test]
    fn a_department_asks_once_per_shortage() {
        let mut supplies = DepartmentSupplies::default();
        supplies.restore(&HashMap::from([(Department::Cargo, 0.0)]));
        assert!(supplies.asking(Department::Cargo, 0));
        assert!(!supplies.asking(Department::Cargo, 1));
        assert!(!supplies.asking(Department::Botany, 0), "full never asks");
    }

    /// Falsified by starting full again, or by seeding over a restored save.
    #[test]
    fn a_fresh_career_starts_part_stocked_and_a_save_keeps_its_own_levels() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<DepartmentSupplies>();
        world.run_system_once(reset_supplies).unwrap();
        let supplies = world.resource::<DepartmentSupplies>();
        for department in Department::ALL {
            let level = supplies.level(department);
            if department == Department::Medical {
                assert_eq!(level, 1.0, "Medical has no numeric operating supply");
            } else {
                assert!((FRESH_LEVELS.0..=FRESH_LEVELS.1).contains(&level));
            }
        }

        world
            .resource_mut::<DepartmentSupplies>()
            .restore(&HashMap::from([(Department::Medical, 0.95)]));
        assert_eq!(
            world
                .resource::<DepartmentSupplies>()
                .level(Department::Medical),
            1.0
        );
    }

    #[test]
    fn stale_air_costs_only_a_department_whose_duct_is_shut() {
        let mut supplies = DepartmentSupplies::default();
        supplies.set_stale_air(HashSet::from([Department::Medical]));
        assert_eq!(
            supplies.pace_scale(Department::Medical),
            1.0 + STALE_AIR_PACE_COST
        );
        assert_eq!(
            supplies.risk_scale(Department::Medical),
            1.0 + STALE_AIR_RISK_BONUS
        );
        assert_eq!(supplies.pace_scale(Department::Botany), 1.0);
        assert_eq!(supplies.risk_scale(Department::Botany), 1.0);
        supplies.set_stale_air(HashSet::new());
        assert_eq!(supplies.pace_scale(Department::Medical), 1.0);
        assert_eq!(supplies.risk_scale(Department::Medical), 1.0);
    }
    #[test]
    fn medical_has_no_operating_drain_refill_or_shortage_penalty_even_in_a_legacy_save() {
        let mut app = app();
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .restore(&HashMap::from([(Department::Medical, 0.0)]));
        run_for(
            &mut app,
            GRACE_SECONDS as u32 + OUT_PENALTY_SECONDS as u32 * 3,
        );
        let supplies = app.world().resource::<DepartmentSupplies>();
        assert_eq!(supplies.level(Department::Medical), 1.0);
        assert_eq!(supplies.pace_scale(Department::Medical), 1.0);
        assert_eq!(supplies.risk_scale(Department::Medical), 1.0);
        assert!(!supplies.snapshot().contains_key(&Department::Medical));
        assert_eq!(
            app.world()
                .resource::<Shift>()
                .standing(Department::Medical),
            0
        );
        assert_eq!(app.world().resource::<Charged>().0, 0);
        app.world_mut()
            .write_message(delivered("Medical", OrderKind::Normal));
        app.update();
        assert!(!app
            .world()
            .resource::<DepartmentSupplies>()
            .snapshot()
            .contains_key(&Department::Medical));
    }
}
