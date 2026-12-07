//! Stock categories and operating reserves for department work.
//!
//! Crew jobs consume stock. Medical uses real doses, Botany has a nutrient tank
//! and treatment shelves, and Security has a chemical restraint kit alongside
//! its other supplies.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use chem_sim::Units;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use super::aid::StockLevel;
use super::jobs::JobDomain;
use crate::instability::StabilityEvent;
use crate::orders::{DeliveryReceipt, Department, Need, Order, Remedy, RetainsDelivery, Shift};
use crate::radio::{RadioEntry, RadioLog};

/// Time for a co-op group to gather before shortages cost standing.
const GRACE_SECONDS: f32 = 180.0;
/// How often the station checks the consequences of shortages.
const TICK_SECONDS: f32 = 10.0;
/// Below this a department reads "low" and starts working slower and less
/// safely. Both effects grow linearly to their worst at empty. Counted in
/// units, so raising [`CAPACITY`] adds cushion above it without moving it.
const LOW: f32 = 8.75 * STOCK_PER_UNIT;
/// Where a fresh career's departments start, in units: see
/// [`DepartmentSupplies::fresh`]. The rest of the store is the chemist's to fill.
const FRESH_LEVELS: (f32, f32) = (11.25 * STOCK_PER_UNIT, 22.5 * STOCK_PER_UNIT);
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

/// Departments whose work draws its own stock and asks for specific supplies.
pub(crate) fn self_stocked(department: Department) -> bool {
    !stock_classes(department).is_empty()
}

/// What a department stocks from its supply intake: the jobs a donated bottle
/// has to do, judged on what is really in it (`Remedy::accepts`). Medical
/// accepts its bottles by label instead, so its classes only decide what a
/// donation is worth. Empty: the department takes no stock from Chemistry.
///
/// Display order, with the primary class first for legacy save migration.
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
        Department::Security => &[Remedy::Restraint, Remedy::EvidenceCleaner],
        Department::Engineering => &[Remedy::Coolant, Remedy::Suppressant, Remedy::Sealant],
        Department::Cargo => &[Remedy::PackingFoam, Remedy::EquipmentLubricant],
        Department::Service => &[Remedy::FloorCleaner, Remedy::Refrigerant],
        Department::Bridge => &[Remedy::Refrigerant, Remedy::ContactCleaner],
    }
}

/// Which of `department`'s stores a reagent goes into: the first class whose
/// job it does.
pub(crate) fn stock_class_of(
    department: Department,
    reagent: &chem_sim::Reagent,
) -> Option<Remedy> {
    if department == Department::Engineering && Remedy::Suppressant.accepts(reagent) {
        return Some(Remedy::Suppressant);
    }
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
        Remedy::EvidenceCleaner => "Evidence Cleaner",
        Remedy::PackingFoam => "Packing Foam",
        Remedy::EquipmentLubricant => "Equipment Lubricant",
        Remedy::FloorCleaner => "Floor Cleaner",
        Remedy::Refrigerant => "Coolant",
        Remedy::ContactCleaner => "Contact Cleaner",
    }
}

pub(crate) fn stock_name(department: Department, class: Remedy) -> &'static str {
    match (department, class) {
        (Department::Engineering, Remedy::Suppressant) => "Fire Suppressant",
        (Department::Service, Remedy::Refrigerant) => "Kitchen Coolant",
        (Department::Bridge, Remedy::Refrigerant) => "Console Coolant",
        _ => class_name(class),
    }
}

pub(crate) fn stock_use(department: Department, class: Remedy) -> &'static str {
    match (department, class) {
        (_, Remedy::Stock(Need::Burns)) => "Treats burns",
        (_, Remedy::Stock(Need::Bleeding)) => "Treats traumatic injuries",
        (_, Remedy::Stock(Need::Poisoning)) => "Treats poisoning",
        (_, Remedy::Stock(Need::Breathing)) => "Treats breathing trouble",
        (_, Remedy::Stock(Need::Concussion)) => "Treats concussion",
        (_, Remedy::Fertiliser) => "Feeds Botany's growing beds",
        (_, Remedy::Sterilant) => "Treats rot in Botany's beds",
        (_, Remedy::Pesticide) => "Treats pests in Botany's beds",
        (_, Remedy::Restraint) => "Supplies Security's restraint kit",
        (_, Remedy::EvidenceCleaner) => "Speeds up evidence locker audits",
        (_, Remedy::Coolant) => "Repairs overheating coolant manifolds",
        (_, Remedy::Suppressant) => "Lets Engineering respond to generator fires",
        (_, Remedy::Sealant) => "Patches split air-handler lines",
        (_, Remedy::PackingFoam) => "Speeds up packing freight for dispatch",
        (_, Remedy::EquipmentLubricant) => "Keeps Cargo's sorting equipment moving",
        (_, Remedy::FloorCleaner) => "Speeds up cleaning spills",
        (Department::Service, Remedy::Refrigerant) => "Keeps prepared meals fresh for 15 minutes",
        (Department::Bridge, Remedy::Refrigerant) => "Speeds up station monitoring",
        (_, Remedy::ContactCleaner) => "Speeds up communications work",
        _ => "Supplies department work",
    }
}

/// What one draw from a shelf-stocked class holds and is called: Medical's
/// doses and Botany's treatments. Other stores are counted in units.
pub(crate) fn stock_portion(class: Remedy) -> Option<(Units, &'static str)> {
    match class {
        Remedy::Stock(_) => Some((super::medical_stock::DOSE, "doses")),
        Remedy::Pesticide | Remedy::Sterilant => Some((super::botany::TREATMENT, "treatments")),
        _ => None,
    }
}

pub(crate) fn stock_matches(
    department: Department,
    class: Remedy,
    reagent: &chem_sim::Reagent,
) -> bool {
    if department == Department::Medical {
        stock_classes(department).contains(&class) && class.accepts(reagent)
    } else {
        stock_class_of(department, reagent) == Some(class)
    }
}

pub(crate) fn intake_location(department: Department) -> &'static str {
    if department == Department::Medical {
        "Shared Storage · north wall"
    } else {
        "Shared Storage · department intakes"
    }
}

pub(crate) const CAPACITY: Units = Units::whole(50);
const STARTER: Units = Units::whole(20);

fn base_reserve(class: Remedy) -> bool {
    matches!(class, Remedy::Fertiliser | Remedy::Restraint)
}

pub(crate) fn uses_class_stock(department: Department, class: Remedy) -> bool {
    department != Department::Medical
        && !base_reserve(class)
        && !super::botany::SHELVES.contains(&class)
        && stock_classes(department).contains(&class)
}

pub(crate) fn work_draw(department: Department) -> Units {
    if department == Department::Engineering {
        Units::whole(super::remedies::REMEDY_UNITS)
    } else {
        Units::ONE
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

/// How much of a department's store one working unit puts back: [`CAPACITY`]
/// units fill it from empty.
pub(crate) const STOCK_PER_UNIT: f32 = Units::SCALE as f32 / CAPACITY.raw() as f32;

/// Working units a donation needs to pay one delivery: what one window
/// restock order used to put back.
pub(crate) const UNITS_PER_DELIVERY: f32 = 10.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PilotStock {
    #[default]
    Fertiliser,
    PackingFoam,
}

impl PilotStock {
    pub(crate) const ALL: [Self; 2] = [Self::Fertiliser, Self::PackingFoam];

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    pub(crate) const fn category(self) -> (Department, Remedy) {
        match self {
            Self::Fertiliser => (Department::Botany, Remedy::Fertiliser),
            Self::PackingFoam => (Department::Cargo, Remedy::PackingFoam),
        }
    }

    pub(crate) const fn other(self) -> Self {
        match self {
            Self::Fertiliser => Self::PackingFoam,
            Self::PackingFoam => Self::Fertiliser,
        }
    }
}

/// Counts only changes that landed in the store, in hundredths of a unit.
/// The director samples differences so that several writes in a frame all count.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PilotStockActivity {
    pub landed: i64,
    pub crew: i64,
    pub director: i64,
}

#[derive(Resource, Clone, Debug, Default)]
pub struct DepartmentSupplies {
    /// Missing means full: a save from before supplies. A fresh career is
    /// seeded part stocked by `reset_supplies`.
    levels: HashMap<Department, f32>,
    stock: ClassStock,
    pilot_activity: [PilotStockActivity; 2],
    pilot_craftable: Option<[bool; 2]>,
    /// Work that actually attempted to draw an empty class.
    needed: HashSet<(Department, Remedy)>,
    /// Session scratch, never saved. Reloading gives a fresh grace period for
    /// the reason `shift::impatience` gives one.
    session_age: f32,
    tick: f32,
    /// Director adjustment to retries for unanswered category requests.
    restock_pressure: f32,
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
    offline: HashSet<(Department, Remedy)>,
    /// Departments whose terminal the rogue AI holds, 0 to 1. Session state,
    /// rewritten every tick by `rogue_ai`; never saved.
    interference: HashMap<Department, f32>,
    /// Departments whose maintenance air duct is shut. Session state,
    /// rewritten every tick by `rogue_ai::ducts` from the saved valve list.
    stale_air: HashSet<Department>,
}

pub(crate) type ClassStock = HashMap<Department, HashMap<Remedy, Units>>;

impl DepartmentSupplies {
    pub(crate) fn pilot_activity(&self, pilot: PilotStock) -> PilotStockActivity {
        self.pilot_activity[pilot.index()]
    }

    pub(crate) fn pilot_available(&self, pilot: PilotStock) -> Option<bool> {
        let (department, class) = pilot.category();
        self.pilot_craftable
            .map(|craftable| craftable[pilot.index()] && self.class_online(department, class))
    }

    /// Background use has no job to mark as needing stock. The director keeps
    /// the draw above the next job's reserve before calling this.
    pub(crate) fn use_background(&mut self, pilot: PilotStock, amount: Units) {
        let (department, class) = pilot.category();
        let left = self.class_amount(department, class) - amount;
        debug_assert!(amount.is_positive() && left >= work_draw(department));
        match pilot {
            PilotStock::Fertiliser => self.set(department, left.as_f32() * STOCK_PER_UNIT),
            PilotStock::PackingFoam => {
                self.stock
                    .entry(department)
                    .or_default()
                    .insert(class, left);
            }
        }
        self.pilot_activity[pilot.index()].director += i64::from(amount.raw());
    }

    pub(crate) fn class_amount(&self, department: Department, class: Remedy) -> Units {
        if base_reserve(class) {
            return Units::from_f64(f64::from(self.level(department)) * CAPACITY.as_f64());
        }
        self.stock
            .get(&department)
            .and_then(|stock| stock.get(&class))
            .copied()
            .unwrap_or(STARTER)
    }

    pub(crate) fn class_room(&self, department: Department, class: Remedy) -> Units {
        (CAPACITY - self.class_amount(department, class)).clamp_non_negative()
    }

    pub(crate) fn refill_class(
        &mut self,
        department: Department,
        class: Remedy,
        offered: Units,
    ) -> Units {
        let landed = offered.min(self.class_room(department, class));
        if base_reserve(class) {
            self.refill(department, landed.as_f32() * STOCK_PER_UNIT);
        } else {
            let amount = self.class_amount(department, class) + landed;
            self.stock
                .entry(department)
                .or_default()
                .insert(class, amount);
            if amount >= work_draw(department) {
                self.needed.remove(&(department, class));
            }
            if (department, class) == PilotStock::PackingFoam.category() {
                self.pilot_activity[PilotStock::PackingFoam.index()].landed +=
                    i64::from(landed.raw());
            }
        }
        landed
    }

    pub(crate) fn use_class(&mut self, department: Department, class: Remedy) -> Option<bool> {
        if !self.class_online(department, class) {
            return None;
        }
        let amount = self.class_amount(department, class);
        let draw = work_draw(department);
        if amount < draw {
            self.needed.insert((department, class));
            return Some(false);
        }
        self.stock
            .entry(department)
            .or_default()
            .insert(class, amount - draw);
        if (department, class) == PilotStock::PackingFoam.category() {
            self.pilot_activity[PilotStock::PackingFoam.index()].crew += i64::from(draw.raw());
        }
        Some(true)
    }

    pub(crate) fn class_reading(&self, department: Department, class: Remedy) -> StockLevel {
        let amount = self.class_amount(department, class);
        let draw = work_draw(department);
        if amount < draw {
            StockLevel::Out
        } else if amount < Units::whole(9).max(draw * 2) {
            StockLevel::Low
        } else {
            StockLevel::Stocked
        }
    }

    pub(crate) fn snapshot_classes(&self) -> ClassStock {
        self.stock.clone()
    }

    pub(crate) fn restore_classes(&mut self, classes: &ClassStock) {
        for (department, stock) in classes {
            self.stock.entry(*department).or_default().extend(stock);
        }
    }

    pub(crate) fn set_restock_pressure(&mut self, multiplier: f32) {
        self.restock_pressure = if multiplier.is_finite() {
            multiplier.clamp(0.5, 2.0) - 1.0
        } else {
            0.0
        };
    }

    pub(crate) fn restock_retry_seconds(&self) -> f32 {
        super::remedies::RETRY_SECONDS / self.restock_retry_multiplier()
    }

    pub(crate) fn restock_retry_multiplier(&self) -> f32 {
        1.0 + self.restock_pressure
    }

    /// A fresh career's: part stocked, each department at its own level, so
    /// the first asks come soon and not all at once.
    pub fn fresh(rng: &mut impl Rng) -> Self {
        let mut supplies = Self::default();
        for department in [Department::Botany, Department::Security] {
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
        let primary = stock_classes(department).first().copied();
        if let Some(class) = primary.filter(|class| uses_class_stock(department, *class)) {
            return self.class_amount(department, class).as_f32() / CAPACITY.as_f32();
        }
        self.levels.get(&department).copied().unwrap_or(1.0)
    }

    /// Puts `amount` back into this department's store.
    pub(super) fn refill(&mut self, department: Department, amount: f32) {
        let level = self.level(department);
        self.set(department, level + amount);
        self.out_for.remove(&department);
        if department == Department::Botany {
            let before = Units::from_f64(f64::from(level) * CAPACITY.as_f64());
            let after = self.class_amount(department, Remedy::Fertiliser);
            self.pilot_activity[PilotStock::Fertiliser.index()].landed +=
                i64::from((after - before).clamp_non_negative().raw());
        }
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
            .is_none_or(|class| self.class_online(department, *class))
    }

    /// Whether this stock class's store has opened.
    pub(crate) fn class_online(&self, department: Department, class: Remedy) -> bool {
        !self.offline.contains(&(department, class))
    }

    /// Whether any of the department's stores has opened, so its box wants
    /// stock.
    pub(crate) fn takes_stock(&self, department: Department) -> bool {
        stock_classes(department)
            .iter()
            .any(|class| self.class_online(department, *class))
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
        if department == Department::Botany {
            let before = Units::from_f64(f64::from(level) * CAPACITY.as_f64());
            let after = self.class_amount(department, Remedy::Fertiliser);
            self.pilot_activity[PilotStock::Fertiliser.index()].crew +=
                i64::from((before - after).raw());
        }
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
        let level = level.clamp(0.0, 1.0);
        if let Some(&class) = stock_classes(department)
            .first()
            .filter(|&&class| uses_class_stock(department, class))
        {
            let amount = Units::from_f64(f64::from(level) * CAPACITY.as_f64());
            self.stock
                .entry(department)
                .or_default()
                .insert(class, amount);
        } else {
            self.levels.insert(department, level);
        }
    }

    /// `0` at or above [`LOW`], `1` when empty, and `0` while offline.
    fn shortage(&self, department: Department) -> f32 {
        if !self.online(department)
            || !matches!(department, Department::Botany | Department::Security)
        {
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

    /// Whether a job needs a restock and has nobody already at the window.
    pub fn asking(&self, department: Department, open: usize) -> bool {
        open == 0
            && stock_classes(department).iter().any(|&class| {
                self.needed.contains(&(department, class)) && self.class_online(department, class)
            })
    }

    pub fn reading(&self, department: Department) -> StockLevel {
        if let Some(&class) = stock_classes(department)
            .first()
            .filter(|&&class| uses_class_stock(department, class))
        {
            return if self.class_online(department, class) {
                self.class_reading(department, class)
            } else {
                StockLevel::Stocked
            };
        }
        if !self.online(department) {
            StockLevel::Stocked
        } else if self.run_out(department) {
            StockLevel::Out
        } else if self.running_low(department) {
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
    mut supplies: ResMut<DepartmentSupplies>,
    mut problems: ResMut<super::DepartmentProblemDirector>,
    mut stability: MessageWriter<StabilityEvent>,
    mut shift: Option<ResMut<Shift>>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    let dt = time.delta_secs();
    supplies.session_age += dt;
    supplies.tick += dt;
    if supplies.tick >= TICK_SECONDS {
        let elapsed = std::mem::take(&mut supplies.tick);
        if supplies.session_age >= GRACE_SECONDS {
            let debrief = shift.as_ref().is_some_and(|shift| shift.called);
            let elapsed = if debrief {
                elapsed / DEBRIEF_SLOWDOWN
            } else {
                elapsed
            };
            for department in Department::ALL {
                if !matches!(department, Department::Botany | Department::Security) {
                    continue;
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
            (StockLevel::Low, Department::Cargo) => {
                "packing foam is running low. Bring more to the Cargo supply intake."
            }
            (StockLevel::Low, _) => "a stock shelf is running low. Check the supply board.",
            (StockLevel::Out, _) => "a stock shelf ran out. Check the supply board.",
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
        Remedy::Stock(_) => 0,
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
pub(crate) fn mark_offline_reserves(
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
    let takes = |department, class, reagents: &HashSet<chem_sim::ReagentId>| {
        reagents
            .iter()
            .any(|reagent| stock_matches(department, class, db.reagents.get(*reagent)))
    };
    let offline: HashSet<(Department, Remedy)> = Department::ALL
        .into_iter()
        .flat_map(|department| {
            stock_classes(department)
                .iter()
                .map(move |&class| (department, class))
        })
        .filter(|&(department, class)| {
            !takes(department, class, &made)
                && !(age >= opens_by(class) && takes(department, class, &studied))
        })
        .collect();
    if supplies.offline != offline {
        supplies.offline = offline;
    }
    let craftable = Some(PilotStock::ALL.map(|pilot| {
        let (department, class) = pilot.category();
        takes(department, class, &made)
    }));
    if supplies.pilot_craftable != craftable {
        supplies.pilot_craftable = craftable;
    }
}

pub(super) const STOCK_REQUEST_PREFIX: &str = "stock:";

fn request_key(department: Department, class: Remedy) -> String {
    format!("{STOCK_REQUEST_PREFIX}{}:{class:?}", department.label())
}

#[derive(Resource, Default)]
struct ClassRequests {
    asks: super::remedies::Asks,
    receipts: HashSet<u64>,
}

fn ask_for_classes(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    shift: Option<Res<Shift>>,
    supplies: Res<DepartmentSupplies>,
    intakes: Res<super::AidIntakes>,
    mut requests: ResMut<ClassRequests>,
    visiting: Query<
        (
            Entity,
            &RetainsDelivery,
            Option<&crate::order_intake::PendingOrder>,
        ),
        Or<(With<Order>, With<crate::order_intake::PendingOrder>)>,
    >,
    crew: Query<&crate::crew::CrewMember>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let (Some(db), Some(knowledge)) = (db.as_deref(), knowledge.as_deref()) else {
        return;
    };
    let ready = knowledge.available_reagents(db);
    let now = time.elapsed_secs();
    let visits_open = shift
        .as_deref()
        .is_none_or(crate::arc::director::pilot_restock_open);
    let is_foam = |department, class| (department, class) == PilotStock::PackingFoam.category();
    let needs_stock = |department, class| {
        supplies.needed.contains(&(department, class))
            && supplies.class_online(department, class)
            && (!is_foam(department, class) || visits_open)
    };
    let covered = |department, class| {
        let incoming = intakes.incoming_for(
            department,
            class,
            now - super::aid::COLLECTION_GRACE_SECONDS,
            db,
        );
        supplies.class_amount(department, class) + incoming >= work_draw(department)
    };
    for department in [
        Department::Security,
        Department::Cargo,
        Department::Service,
        Department::Bridge,
    ] {
        let prefix = format!("{STOCK_REQUEST_PREFIX}{}:", department.label());
        let mut visiting_for_stock = false;
        for (entity, retains, pending) in &visiting {
            if retains.request.starts_with(&prefix) {
                let still_short = stock_classes(department).iter().any(|&class| {
                    retains.request == request_key(department, class)
                        && needs_stock(department, class)
                        && (!is_foam(department, class) || !covered(department, class))
                });
                if !still_short && pending.is_some() {
                    crate::order_intake::withdraw_unheard(&mut commands, entity);
                }
                visiting_for_stock = true;
            }
        }
        if visiting_for_stock
            || shift
                .as_deref()
                .is_some_and(|shift| !shift.accepting_orders)
        {
            continue;
        }
        if department == Department::Security
            && (supplies.run_out(department)
                || visiting
                    .iter()
                    .any(|(_, retains, _)| retains.request == super::security_asks::KIT_REQUEST))
        {
            continue;
        }
        for &class in stock_classes(department) {
            if !needs_stock(department, class) || covered(department, class) {
                continue;
            }
            let reagent = db.reagents.iter().find(|reagent| {
                ready.contains(&reagent.id) && stock_matches(department, class, reagent)
            });
            let Some(reagent) = reagent else { continue };
            let key = request_key(department, class);
            let retry = supplies.restock_retry_seconds();
            if !requests
                .asks
                .ready(&key, now, retry, |tech| visiting.contains(tech))
            {
                continue;
            }
            let name = stock_name(department, class);
            let amount = crate::orders::deliverable_amount(
                db,
                reagent.id,
                Units::whole(super::remedies::REMEDY_UNITS),
            );
            let order = Order {
                reagent: reagent.id,
                specific: false,
                minimum_purity: 0.0,
                amount,
                plea: format!(
                    "We're out of {name}. We need {amount} for {}'s stock. {}.",
                    department.label(),
                    stock_use(department, class)
                ),
                patience: super::remedies::PATIENCE,
                waited: 0.0,
                remedy: Some(class),
                preferred_form: None,
            };
            if let Some(tech) = super::remedies::send_tech(
                &mut commands,
                &mut intake,
                &mut residents,
                &crew,
                department.label(),
                order,
                key.clone(),
                "stock request",
            ) {
                requests.asks.sent(&key, tech, now, retry);
            } else {
                requests.asks.later(&key, now + 2.0);
            }
            break;
        }
    }
}

fn receive_class_stock(
    mut receipts: MessageReader<DeliveryReceipt>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    intakes: Res<super::AidIntakes>,
    mut supplies: ResMut<DepartmentSupplies>,
    mut requests: ResMut<ClassRequests>,
) {
    let Some(db) = db.as_deref() else { return };
    for receipt in receipts.read() {
        let Some((role, _)) = receipt
            .request
            .strip_prefix(STOCK_REQUEST_PREFIX)
            .and_then(|key| key.split_once(':'))
        else {
            continue;
        };
        let Some(department) = Department::from_role(role) else {
            continue;
        };
        let Some(&class) = stock_classes(department)
            .iter()
            .find(|&&class| request_key(department, class) == receipt.request)
        else {
            continue;
        };
        if !uses_class_stock(department, class) || !requests.receipts.insert(receipt.id) {
            continue;
        }
        let working: Units = receipt
            .accepted
            .iter()
            .filter(|(id, _)| stock_matches(department, class, db.reagents.get(*id)))
            .map(|(_, amount)| amount)
            .sum();
        let reserved = intakes.incoming_for(department, class, f32::NEG_INFINITY, db);
        let room = (supplies.class_room(department, class) - reserved).clamp_non_negative();
        supplies.refill_class(department, class, working.min(room));
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<DepartmentSupplies>()
        .init_resource::<ClassRequests>()
        .add_message::<DeliveryReceipt>()
        .add_message::<StabilityEvent>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            (reset_supplies, |mut requests: ResMut<ClassRequests>| {
                *requests = default()
            })
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            Update,
            (
                mark_offline_reserves,
                receive_class_stock,
                ask_for_classes,
                run_supplies,
            )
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
    use crate::orders::{OrderKind, OrderResolved};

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

    #[test]
    fn cargo_foam_visits_need_real_work_an_opening_handoff_and_no_incoming_stock() {
        use crate::arc::director::{GRACE_AGE_SECONDS, GRACE_DELIVERIES};
        use crate::chem_data::ChemDb;
        use crate::crew::{Ambient, CrewMember, StationResident};
        use crate::knowledge::Knowledge;
        use crate::order_intake::PendingOrder;
        use crate::utility_ai::{AidProvenance, JobDomain};
        use chem_sim::{ChemData, Solution};

        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let mut knowledge = Knowledge::new(&data);
        for reaction in data.reactions.iter() {
            knowledge.learn(reaction.id);
        }
        let db = ChemDb(data);
        let foam = db.reagent("chemical_foam");
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ClassRequests>()
            .init_resource::<DepartmentSupplies>()
            .init_resource::<super::super::AidIntakes>()
            .insert_resource(Shift {
                accepting_orders: true,
                ..default()
            })
            .insert_resource(knowledge)
            .insert_resource(db)
            .add_systems(Update, ask_for_classes);
        let worker = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Cargo test worker".into(),
                    role: "Cargo".into(),
                },
                crate::body::Body::default(),
                crate::body::Bloodstream::default(),
                StationResident,
                Ambient::new(5.0),
                Transform::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<DepartmentSupplies>()
            .use_background(PilotStock::PackingFoam, Units::whole(12));
        app.update();
        assert!(app.world().get::<PendingOrder>(worker).is_none());
        {
            let mut supplies = app.world_mut().resource_mut::<DepartmentSupplies>();
            for _ in 0..8 {
                assert_eq!(
                    supplies.use_class(Department::Cargo, Remedy::PackingFoam),
                    Some(true)
                );
            }
            assert_eq!(
                supplies.use_class(Department::Cargo, Remedy::PackingFoam),
                Some(false)
            );
        }
        app.update();
        assert!(app.world().get::<PendingOrder>(worker).is_none());
        {
            let mut shift = app.world_mut().resource_mut::<Shift>();
            shift.succeeded = GRACE_DELIVERIES;
            shift.station_age_seconds = GRACE_AGE_SECONDS;
        }
        app.update();
        assert_eq!(
            app.world()
                .get::<PendingOrder>(worker)
                .unwrap()
                .order
                .remedy,
            Some(Remedy::PackingFoam)
        );

        let mut bottle = Solution::unbounded();
        let _ = bottle.add(foam, Units::whole(10));
        app.world_mut()
            .resource_mut::<super::super::AidIntakes>()
            .offer(
                JobDomain::Cargo,
                AidProvenance {
                    contributor: Entity::PLACEHOLDER,
                    claimed_label: None,
                    offered_at: 0.0,
                    domain: JobDomain::Cargo,
                },
                bottle,
            )
            .unwrap();
        app.update();
        assert!(app.world().get::<PendingOrder>(worker).is_none());
        app.update();
        assert!(app.world().get::<PendingOrder>(worker).is_none());
    }

    /// A store that has not opened yet is out of play: work does not
    /// draw it, it never reads low or out, and so nobody is sent and nothing
    /// is charged. A useful bottle that reaches it still goes in.
    #[test]
    fn an_offline_store_is_never_drawn_short_or_charged() {
        let mut supplies = DepartmentSupplies::default();
        supplies.use_up(Department::Security, 0.99);
        supplies
            .offline
            .insert((Department::Security, Remedy::Restraint));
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
            .flat_map(|department| {
                stock_classes(department)
                    .iter()
                    .copied()
                    .map(move |class| (department, class))
            })
            .filter_map(|(department, class)| {
                supplies.class_online(department, class).then_some(class)
            })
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
        supplies.restore(&HashMap::from([(
            Department::Botany,
            super::super::botany::FEED_DRAW,
        )]));
        assert!(!supplies.run_out(Department::Botany), "exactly one feed left");
        supplies.use_up(Department::Botany, 0.001);
        assert!(supplies.run_out(Department::Botany));
        assert_eq!(supplies.reading(Department::Botany), StockLevel::Out);
        supplies.refill(Department::Botany, 10.0 * STOCK_PER_UNIT);
        assert!(!supplies.run_out(Department::Botany), "one bottle recovers it");
    }

    #[test]
    fn elapsed_time_does_not_use_job_supplies() {
        let mut app = app();
        run_for(&mut app, 3000);
        let supplies = app.world().resource::<DepartmentSupplies>();
        assert_eq!(
            supplies.class_amount(Department::Cargo, Remedy::PackingFoam),
            STARTER
        );
        assert_eq!(app.world().resource::<Charged>().0, 0);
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
            run_for(&mut app, GRACE_SECONDS as u32 + 2400 + 10);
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
    fn unrelated_orders_do_not_refill_any_shelf() {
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
        assert!((supplies.level(Department::Engineering) - 0.1).abs() < 1e-5);
        assert!(
            (supplies.level(Department::Security) - 0.1).abs() < 1e-5,
            "the kit refills only from what subdues"
        );
        assert!((supplies.level(Department::Cargo) - 0.1).abs() < 1e-5);
        assert!((supplies.level(Department::Bridge) - 0.1).abs() < 1e-5);
        assert!((supplies.level(Department::Botany) - 0.1).abs() < 1e-5);
    }

    #[test]
    fn a_job_uses_its_own_shelf_and_an_empty_shelf_flags_only_its_request() {
        let mut supplies = DepartmentSupplies::default();
        supplies.restore(&HashMap::from([(Department::Cargo, 0.0)]));
        assert_eq!(
            supplies.use_class(Department::Cargo, Remedy::PackingFoam),
            Some(false)
        );
        assert!(supplies.asking(Department::Cargo, 0));
        assert!(!supplies.asking(Department::Cargo, 1));
        assert_eq!(supplies.pace_scale(Department::Cargo), 1.0);
        assert_eq!(supplies.risk_scale(Department::Cargo), 1.0);
        assert_eq!(
            supplies.use_class(Department::Cargo, Remedy::EquipmentLubricant),
            Some(true)
        );
        assert_eq!(
            supplies.class_amount(Department::Cargo, Remedy::EquipmentLubricant),
            Units::whole(19)
        );
        supplies.refill_class(Department::Cargo, Remedy::PackingFoam, Units::whole(10));
        assert!(!supplies.asking(Department::Cargo, 0));
        assert_eq!(
            supplies.use_class(Department::Cargo, Remedy::PackingFoam),
            Some(true)
        );
        assert_eq!(
            supplies.class_amount(Department::Cargo, Remedy::PackingFoam),
            Units::whole(9)
        );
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
