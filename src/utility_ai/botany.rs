//! Botany production on the shared utility, job, and incident contracts.
//!
//! A plot is a real authority-side fact. Workers advance one named plot at a
//! time, and the final processing step creates a physical `Produce` entity on
//! the authored output shelf. This module does not select actors or move them;
//! it only publishes work and resolves consequences after the shared action
//! lifecycle confirms the exact ticket owner completed it.

use bevy::prelude::*;
use chem_sim::{Solution, Units};
use serde::{Deserialize, Serialize};

use super::department::{control_for_resident, DepartmentRoster};
use super::jobs::{
    JobBoard, JobCapability, JobDomain, JobTicket, JobTicketId, JobTicketState, NarrativeTier,
    NpcJobProfile, UtilitySpots,
};
use super::{
    stable_text_key, ActionResult, ActionTarget, ControlOwner, DepartmentProblemCandidate,
    DepartmentProblemDirector, DepartmentProblemPolicy, IncidentCreated, IncidentKind,
    IncidentLedger, Normalized, ProblemPermitDecision, ProblemStabilitySnapshot, ReservationKey,
    UtilityActionId, UtilityActionResolved, UtilityAgent, UtilityBucket,
};
use crate::chem_data::ChemDb;
use crate::containers::{HeldBy, Stored};
use crate::crew::{Ambient, CrewMember, StationResident};
use crate::lab::MachineSpotId;
use crate::orders::{DeliveryReceipt, Department, Order, Remedy, Shift};
use crate::produce::{CropQuality, Produce, ProduceCatalog, ProduceId};
use crate::radio::{channel_for, RadioEntry, RadioLog};

pub const BOTANY_SECOND_CORE: &str = "Agronomist Vale";
pub const BOTANY_SUPPORT: [&str; 2] = crate::crew::fluff::BOTANY_SUPPORT_NAMES;
const BOTANY_CORE: [&str; 2] = ["Botanist Ivy", BOTANY_SECOND_CORE];

const INSPECT_CAPABILITY: &str = "botany.inspect";
const IRRIGATE_CAPABILITY: &str = "botany.irrigate";
const TEND_CAPABILITY: &str = "botany.tend";
const HARVEST_CAPABILITY: &str = "botany.harvest";
const PROCESS_CAPABILITY: &str = "botany.process";
const BOTANY_CAPABILITIES: [&str; 6] = [
    INSPECT_CAPABILITY,
    IRRIGATE_CAPABILITY,
    TEND_CAPABILITY,
    HARVEST_CAPABILITY,
    PROCESS_CAPABILITY,
    super::aid::assessment_capability(JobDomain::Botany),
];
pub(super) const BOTANY_ROSTER: DepartmentRoster = DepartmentRoster {
    domain: JobDomain::Botany,
    core: &BOTANY_CORE,
    expected_core: 2,
    support: &BOTANY_SUPPORT,
    expected_support: 2,
    capabilities: &BOTANY_CAPABILITIES,
};

/// The real beds. Each id is a floor `utility_spot` in the aisle beside one
/// `bot.grow_plot` (or, in the Nursery, one `bot.hydro_rack`) in `lab.map`,
/// which is where a worker stands to work it, and each grows this crop (an
/// index into `station.produce.ron`) for Service.
pub(crate) const BEDS: [(&str, ProduceId); 10] = [
    ("botany.bed.1", ProduceId(0)),     // ambrosia
    ("botany.bed.2", ProduceId(3)),     // corn
    ("botany.bed.3", ProduceId(1)),     // aloe
    ("botany.bed.4", ProduceId(8)),     // coffee cherries
    ("botany.bed.5", ProduceId(10)),    // fermentation culture
    ("botany.bed.6", ProduceId(2)),     // poppy
    ("botany.nursery.1", ProduceId(0)), // ambrosia
    ("botany.nursery.2", ProduceId(1)), // aloe
    ("botany.nursery.3", ProduceId(3)), // corn
    ("botany.nursery.4", ProduceId(5)), // ambrosia deus
];
const OUTPUT_SHELF_SPOT: &str = "botany.output.shelf";
const BOTANY_SPOTS: [&str; 11] = [
    BEDS[0].0,
    BEDS[1].0,
    BEDS[2].0,
    BEDS[3].0,
    BEDS[4].0,
    BEDS[5].0,
    BEDS[6].0,
    BEDS[7].0,
    BEDS[8].0,
    BEDS[9].0,
    OUTPUT_SHELF_SPOT,
];

/// How long a processed bed rests before it is replanted.
///
/// Long enough that a bed visibly lies fallow rather than the greenhouse
/// reading as a conveyor belt, short enough that six beds keep the department
/// — and Service downstream of it — in continuous work.
const REGROW_SECONDS: f32 = 90.0;
/// The beds change in steps, not every frame, so the saved state (and
/// `progress.ron`) changes at most this often.
const STEP_SECONDS: f32 = 10.0;
// ponytail: first-guess drift rates, tune them from the ailog after a playtest.
/// A watered bed dries out in four minutes.
const WATER_PER_SECOND: f32 = 1.0 / 240.0;
/// A fed bed's nutrients last ten minutes of growing.
const NUTRIENT_PER_SECOND: f32 = 1.0 / 600.0;
/// A watered, fed crop ripens in five minutes.
const GROWTH_PER_SECOND: f32 = 1.0 / 300.0;
/// Below this a bed is watered, or fed.
const TOP_UP_BELOW: f32 = 0.35;
/// What one feed takes from the nutrient tank, which is Botany's supply level.
pub(super) const FEED_DRAW: f32 = super::supply::STOCK_PER_UNIT;
/// A tank at least this full counts as fully stocked toward crop quality.
const WELL_FED: f32 = 0.5;
/// Chance per step that a bed picks up pests or blight.
const OUTBREAK_CHANCE: f64 = 1.0 / 360.0;
/// A dry or starved bed, or a crop left sitting ripe, is this much likelier to.
const STRESSED_OUTBREAK_SCALE: f64 = 5.0;
/// At most this many beds in trouble at once.
const MAX_OUTBREAKS: usize = 2;
/// How fast an outbreak spreads: from nothing to a lost crop in ten minutes.
const TROUBLE_PER_SECOND: f32 = 1.0 / 600.0;
/// From here a worker can see it, and the crop stops growing. What is left,
/// six minutes, is longer than a botanist waits at the counter.
const TROUBLE_NOTICED: f32 = 0.4;
/// Request names that settle a bed: `botany:<bed id>`, or the tank.
const REQUEST: &str = "botany:";
const TANK: &str = "tank";
/// The receipt name of a delivery for the nutrient tank, whoever carries it.
pub const TANK_REQUEST: &str = "botany:tank";
/// How long Botany waits, once the tank runs low, for Grower Aleksy to make
/// the ask himself while his thread is on its first step.
const ALEKSY_FIRST_CLAIM_SECONDS: f32 = 60.0;
// ponytail: first-guess pollen numbers; tune from a playtest.
/// Chance per step that a ripe bed sheds a puff of pollen.
const POLLEN_CHANCE: f64 = 1.0 / 3.0;
/// Units of pollen in one puff.
const POLLEN_UNITS: i32 = 3;
/// Radius of a puff, metres.
const POLLEN_FOOTPRINT: f32 = 1.5;
/// Seconds of hay fever that send someone to Chemistry for something for it.
const HAY_FEVER_ASK_AT: f32 = 8.0;
/// Nobody asks about their hay fever twice inside this many seconds.
const HAY_FEVER_COOLDOWN: f32 = 600.0;
/// Most of a bed's leftover chemistry one harvest carries out of the soil.
const RESIDUE_PER_HARVEST: i32 = 10;
/// Crops Chemistry may have asked for at once, waiting or growing. Every
/// other bed always grows for Service.
pub const MAX_CROP_REQUESTS: usize = 2;
/// What a bed grown for Chemistry puts in the locker when it is harvested.
pub const CROP_REQUEST_YIELD: usize = 3;
const MAX_PHYSICAL_OUTPUT: usize = 4;
const OUTPUT_SHELF_RADIUS_SQUARED: f32 = 1.0;
/// How many of the shared locker's slots Botany may fill with produce, so a
/// busy greenhouse never crowds the player out of their own storage.
const BOTANY_LOCKER_SHARE: usize = 6;
const BOTANY_TOXIC_EXPOSURE: &str = "botany.processing.toxic_exposure";
const BOTANY_TASTE_TEST: &str = "botany.feeding.taste_test";
const BOTANY_SNACK: &str = "botany.harvest.snack";
/// What the tank holds when nobody has delivered anything yet.
const DEFAULT_FERTILISER: &str = "ammonia";
/// One swig from the nutrient tank, and how much tank junk comes with it.
const SWIG_UNITS: i32 = 5;
const SWIG_RESIDUE_UNITS: i32 = 2;
/// The soil a crop eaten off the plant brings with it.
const SNACK_RESIDUE_UNITS: i32 = 3;
const BOTANY_PROBLEM_POLICY: DepartmentProblemPolicy = DepartmentProblemPolicy {
    domain: JobDomain::Botany,
    opening_grace: 60.0,
    domain_cooldown: 120.0,
    actor_cooldown: 300.0,
    unresolved_cap: 1,
    window_cap: 3,
};

/// Where a bed is in its crop's life. Water and nutrients are levels on the
/// bed, not states: a dry bed is still growing, just not getting anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BotanyPlotState {
    Growing,
    Ripe,
    Harvested,
    /// Spent, and resting before it is replanted.
    Fallow,
    Quarantined,
}

/// One real bed. `crop` is the same interned identity used by the grinder,
/// inventory, replication, and save system.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotanyPlot {
    pub id: String,
    pub crop: ProduceId,
    pub state: BotanyPlotState,
    /// 0 when planted, ripe at 1.
    pub growth: f32,
    pub water: f32,
    pub nutrient: f32,
    /// Seconds a fallow bed has left before it is replanted.
    pub rest: f32,
    pub harvests_completed: u32,
    /// How far a pest outbreak has got, 0 (none) to 1 (the crop is lost).
    #[serde(default)]
    pub pests: f32,
    /// The same, for rot and mould.
    #[serde(default)]
    pub blight: f32,
    /// What the bed waits on from Chemistry, once a worker has looked at it
    /// and seen what is wrong.
    #[serde(default)]
    pub awaiting: Option<Remedy>,
    /// Chemistry left in the soil: whatever came with a treatment and was not
    /// spent on the trouble, and whatever the tank fed it. Each harvest for
    /// Service carries some of it into the kitchen.
    #[serde(default = "Solution::unbounded")]
    pub residue: Solution,
    /// Planted because Chemistry asked: the harvest goes to the locker, and
    /// the bed goes back to its own crop afterwards.
    #[serde(default)]
    pub for_chemistry: bool,
    /// Botany's stock score ([`BotanyWorkState::stock_score`]) summed over
    /// each step this crop has grown, and how many steps that is. Its mean
    /// is the crop's quality at harvest.
    #[serde(default)]
    pub stocked: f32,
    #[serde(default)]
    pub stocked_steps: u32,
}

impl BotanyPlot {
    fn planted(id: &str, crop: ProduceId, growth: f32, water: f32, nutrient: f32) -> Self {
        Self {
            id: id.into(),
            crop,
            state: BotanyPlotState::Growing,
            growth,
            water,
            nutrient,
            rest: 0.0,
            harvests_completed: 0,
            pests: 0.0,
            blight: 0.0,
            awaiting: None,
            residue: Solution::unbounded(),
            for_chemistry: false,
            stocked: 0.0,
            stocked_steps: 0,
        }
    }

    /// How well this crop has been grown so far. One grown while nothing of
    /// Botany's was the chemist's to keep stocked is `Good`.
    pub fn quality(&self) -> CropQuality {
        if self.stocked_steps == 0 {
            return CropQuality::Good;
        }
        CropQuality::from_score(self.stocked / self.stocked_steps as f32)
    }

    /// The worse of pests and blight.
    pub fn trouble(&self) -> f32 {
        self.pests.max(self.blight)
    }

    /// What would put it right, if anything is wrong with it.
    fn remedy_needed(&self) -> Option<Remedy> {
        if self.pests > 0.0 && self.pests >= self.blight {
            Some(Remedy::Pesticide)
        } else if self.blight > 0.0 {
            Some(Remedy::Sterilant)
        } else {
            None
        }
    }

    /// Puts the bed right: the trouble is gone, and what treated it leaves
    /// behind goes into the soil.
    fn treat(&mut self, mut left: Solution) {
        self.pests = 0.0;
        self.blight = 0.0;
        self.awaiting = None;
        let _ = left.transfer_to(&mut self.residue, left.total_volume());
    }

    /// What one harvest carries out of the soil.
    fn harvest_residue(&mut self) -> Solution {
        self.residue.split(Units::whole(RESIDUE_PER_HARVEST))
    }

    fn go_fallow(&mut self) {
        self.state = BotanyPlotState::Fallow;
        self.rest = REGROW_SECONDS;
        self.growth = 0.0;
        self.stocked = 0.0;
        self.stocked_steps = 0;
        self.pests = 0.0;
        self.blight = 0.0;
        self.awaiting = None;
    }

    pub fn dry(&self) -> bool {
        self.water < TOP_UP_BELOW
    }

    pub fn starved(&self) -> bool {
        self.nutrient < TOP_UP_BELOW
    }

    /// Advances the bed by `dt` seconds. A crop grows only while it has both
    /// water and nutrients and nothing visibly eating it; a fallow bed counts
    /// down its rest, then replants. Returns true if an outbreak has just
    /// taken the crop.
    fn step(&mut self, dt: f32) -> bool {
        if self.state != BotanyPlotState::Fallow && self.trouble() > 0.0 {
            for trouble in [&mut self.pests, &mut self.blight] {
                if *trouble > 0.0 {
                    *trouble = (*trouble + TROUBLE_PER_SECOND * dt).min(1.0);
                }
            }
            if self.trouble() >= 1.0 {
                self.go_fallow();
                return true;
            }
        }
        match self.state {
            BotanyPlotState::Growing => {
                let thriving =
                    self.water > 0.0 && self.nutrient > 0.0 && self.trouble() < TROUBLE_NOTICED;
                self.water = (self.water - WATER_PER_SECOND * dt).max(0.0);
                if thriving {
                    self.nutrient = (self.nutrient - NUTRIENT_PER_SECOND * dt).max(0.0);
                    self.growth = (self.growth + GROWTH_PER_SECOND * dt).min(1.0);
                    if self.growth >= 1.0 {
                        self.state = BotanyPlotState::Ripe;
                    }
                }
            }
            BotanyPlotState::Fallow => {
                self.rest -= dt;
                if self.rest <= 0.0 {
                    self.rest = 0.0;
                    self.growth = 0.0;
                    self.state = BotanyPlotState::Growing;
                }
            }
            BotanyPlotState::Ripe | BotanyPlotState::Harvested | BotanyPlotState::Quarantined => {}
        }
        false
    }

    /// Whether the bed is open to an outbreak, and how exposed it is.
    fn exposure(&self) -> Option<bool> {
        if self.trouble() > 0.0 {
            return None;
        }
        match self.state {
            BotanyPlotState::Growing => Some(self.dry() || self.starved()),
            // A crop left standing ripe starts to rot.
            BotanyPlotState::Ripe | BotanyPlotState::Harvested => Some(true),
            BotanyPlotState::Fallow | BotanyPlotState::Quarantined => None,
        }
    }
}

/// Botany's treatment shelves, beside the nutrient tank, in the order its
/// stock classes list them (`supply::stock_classes`). A bed that needs one
/// is treated from its shelf; only when the shelf cannot does a botanist go
/// to the window.
pub(crate) const SHELVES: [Remedy; 2] = [Remedy::Sterilant, Remedy::Pesticide];
/// Treatments a shelf holds.
pub(crate) const SHELF_TREATMENTS: u32 = 3;

/// What one treatment takes off a shelf: what a window answer is measured in.
pub(crate) const TREATMENT: Units = Units::whole(super::remedies::REMEDY_UNITS);

/// One treatment shelf. Counted in whole treatments, like Medical's doses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreatmentShelf {
    /// Units on it that do its job.
    pub working: Units,
    /// What treating a bed leaves in its soil, a treatment's share at a
    /// time: a poison, which is never used up, and whatever came in the
    /// bottle with it. What does the job is spent on the trouble.
    pub residue: Solution,
}

impl TreatmentShelf {
    fn holding(working: Units) -> Self {
        Self {
            working,
            residue: Solution::unbounded(),
        }
    }

    pub fn treatments(&self) -> u32 {
        (self.working.raw() / TREATMENT.raw()) as u32
    }

    /// One treatment off the shelf: what it leaves in a bed's soil.
    fn take(&mut self) -> Option<Solution> {
        if self.working < TREATMENT {
            return None;
        }
        let share =
            self.residue.total_volume().as_f64() * TREATMENT.as_f64() / self.working.as_f64();
        self.working -= TREATMENT;
        Some(self.residue.split(Units::from_f64(share)))
    }
}

/// A fresh career's shelves: one treatment each, so the first pests are
/// dealt with in-house while the lab finds its feet.
fn fresh_shelves() -> std::collections::HashMap<Remedy, TreatmentShelf> {
    SHELVES
        .into_iter()
        .map(|class| (class, TreatmentShelf::holding(TREATMENT)))
        .collect()
}

/// Whether a bed picks up pests or blight this step, given whether it is
/// stressed and a uniform roll in `0..1`.
fn outbreak(stressed: bool, roll: f64) -> bool {
    let scale = if stressed {
        STRESSED_OUTBREAK_SCALE
    } else {
        1.0
    };
    roll < OUTBREAK_CHANCE * scale
}

/// A running Botany shift.
///
/// Backpressure comes from the shelf and the locker — world facts the player
/// can see and empty — rather than from a counter that silently ends the
/// department's day: `publish_botany_tickets` refuses to publish a
/// `ProcessHarvest` while neither has room.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotanyWorkState {
    pub plots: Vec<BotanyPlot>,
    pub completed_batches: u32,
    /// What came into the nutrient tank with the fertiliser and is not
    /// fertiliser. Every feed carries its share into the bed it feeds.
    #[serde(default = "Solution::unbounded")]
    pub tank_residue: Solution,
    /// Crops Chemistry has paid for, oldest first, waiting for a bed to come
    /// free. See [`Self::request_crop`].
    #[serde(default)]
    pub requests: Vec<ProduceId>,
    /// The reagent key of the fertiliser last poured in, which is what a
    /// botanist swallows if they drink from the tank.
    #[serde(default)]
    pub fertiliser: Option<String>,
    /// The treatment shelves, by class ([`SHELVES`]).
    #[serde(default = "fresh_shelves")]
    pub shelves: std::collections::HashMap<Remedy, TreatmentShelf>,
}

impl Default for BotanyWorkState {
    /// Staggered, so the beds do not all want the same thing at once.
    fn default() -> Self {
        let growth = [0.9, 0.6, 0.3, 0.75, 0.45, 0.15, 0.5, 0.2, 0.85, 0.05];
        let water = [0.8, 0.5, 1.0, 0.3, 0.9, 0.6, 0.7, 0.4, 0.95, 0.55];
        let nutrient = [0.9, 0.7, 0.5, 1.0, 0.4, 0.8, 0.6, 0.95, 0.45, 0.75];
        Self {
            plots: BEDS
                .iter()
                .enumerate()
                .map(|(index, (id, crop))| {
                    BotanyPlot::planted(id, *crop, growth[index], water[index], nutrient[index])
                })
                .collect(),
            completed_batches: 0,
            tank_residue: Solution::unbounded(),
            requests: Vec::new(),
            fertiliser: None,
            shelves: fresh_shelves(),
        }
    }
}

/// Something a bed did on its own that the station hears about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BedEvent {
    /// An outbreak took the crop.
    Lost(usize),
    /// Replanted with a crop Chemistry asked for.
    Planted(usize),
}

impl BotanyWorkState {
    pub fn plot(&self, id: &str) -> Option<&BotanyPlot> {
        self.plots.iter().find(|plot| plot.id == id)
    }

    pub fn plot_mut(&mut self, id: &str) -> Option<&mut BotanyPlot> {
        self.plots.iter_mut().find(|plot| plot.id == id)
    }

    /// Takes a saved shift's beds, matched by id, so a bed added or removed
    /// since the save keeps its fresh default instead of breaking the load.
    pub fn restore(&mut self, saved: &BotanyWorkState) {
        for plot in &mut self.plots {
            if let Some(saved) = saved.plot(&plot.id) {
                *plot = saved.clone();
            }
        }
        self.completed_batches = saved.completed_batches;
        self.tank_residue = saved.tank_residue.clone();
        self.requests = saved.requests.clone();
        self.fertiliser = saved.fertiliser.clone();
        self.shelves = saved.shelves.clone();
    }

    /// Whole treatments on `class`'s shelf.
    pub(crate) fn treatments(&self, class: Remedy) -> u32 {
        self.shelves
            .get(&class)
            .map_or(0, TreatmentShelf::treatments)
    }

    /// Working units `class`'s shelf has room for.
    pub(crate) fn shelf_room(&self, class: Remedy) -> Units {
        let held = self
            .shelves
            .get(&class)
            .map_or(Units::ZERO, |shelf| shelf.working);
        (TREATMENT * SHELF_TREATMENTS as i32 - held).max(Units::ZERO)
    }

    /// Whether Botany can take another crop for Chemistry.
    pub fn can_take_request(&self) -> bool {
        self.requests.len() + self.plots.iter().filter(|plot| plot.for_chemistry).count()
            < MAX_CROP_REQUESTS
    }

    /// Queues `crop` for the next bed that comes free. False, and nothing
    /// queued, if Botany already has as many as it will take.
    pub fn request_crop(&mut self, crop: ProduceId) -> bool {
        if !self.can_take_request() {
            return false;
        }
        self.requests.push(crop);
        true
    }

    /// How well Botany is stocked right now, 0 to 1: the nutrient tank is
    /// worth half, the treatment shelves the other half. A store that has not
    /// opened is not the chemist's to keep and does not count; with none
    /// open, `None`.
    fn stock_score(&self, supplies: Option<&super::supply::DepartmentSupplies>) -> Option<f32> {
        use super::aid::StockLevel;
        let supplies = supplies?;
        let mut parts = Vec::new();
        if supplies.online(Department::Botany) {
            let tank = (supplies.level(Department::Botany) / WELL_FED).min(1.0);
            parts.push((tank, SHELVES.len() as f32));
        }
        for class in SHELVES
            .into_iter()
            .filter(|class| supplies.class_online(Department::Botany, *class))
        {
            let shelf = match StockLevel::from_doses(self.treatments(class)) {
                StockLevel::Out => 0.0,
                StockLevel::Low => 0.5,
                StockLevel::Stocked => 1.0,
            };
            parts.push((shelf, 1.0));
        }
        let weight: f32 = parts.iter().map(|(_, weight)| weight).sum();
        (weight > 0.0).then(|| parts.iter().map(|(score, w)| score * w).sum::<f32>() / weight)
    }

    /// Counts one step of `score` toward every growing crop's quality.
    fn record_stock(&mut self, score: f32) {
        for plot in &mut self.plots {
            if plot.state == BotanyPlotState::Growing {
                plot.stocked += score;
                plot.stocked_steps += 1;
            }
        }
    }

    /// Feeds a bed its share of whatever else is in the tank, at `level`
    /// before this feed is drawn.
    fn feed_from_tank(&mut self, plot_index: usize, level: f32) {
        let tank = Units::from_f64(f64::from(level) * super::supply::CAPACITY.as_f64());
        let mut carried = self.take_tank_residue(Units::ONE, tank);
        let soil = &mut self.plots[plot_index].residue;
        let _ = carried.transfer_to(soil, carried.total_volume());
    }

    pub(crate) fn take_tank_residue(&mut self, draw: Units, before: Units) -> Solution {
        let share =
            self.tank_residue.total_volume().as_f64() * draw.as_f64() / before.max(draw).as_f64();
        self.tank_residue.split(Units::from_f64(share))
    }

    /// Advances every bed by `dt`, drawing `roll` (uniform in `0..1`) for
    /// outbreaks. An outbreak only starts once Chemistry could answer it
    /// (`reachable`, see `Knowledge::within_reach`). A bed that comes out of
    /// rest takes the oldest crop Chemistry asked for, or goes back to its
    /// own.
    fn step(
        &mut self,
        dt: f32,
        roll: &mut impl FnMut() -> f64,
        reachable: impl Fn(Remedy) -> bool,
    ) -> Vec<BedEvent> {
        let mut troubled = self
            .plots
            .iter()
            .filter(|plot| plot.trouble() > 0.0)
            .count();
        let mut events = Vec::new();
        for (index, plot) in self.plots.iter_mut().enumerate() {
            let resting = plot.state == BotanyPlotState::Fallow;
            if let Some(stressed) = plot.exposure() {
                if troubled < MAX_OUTBREAKS && outbreak(stressed, roll()) {
                    // Rot takes a standing crop; pests prefer it growing.
                    let rot = plot.state != BotanyPlotState::Growing || roll() < 1.0 / 3.0;
                    let (trouble, remedy) = if rot {
                        (&mut plot.blight, Remedy::Sterilant)
                    } else {
                        (&mut plot.pests, Remedy::Pesticide)
                    };
                    if reachable(remedy) {
                        troubled += 1;
                        *trouble = f32::EPSILON;
                    }
                }
            }
            if plot.step(dt) {
                events.push(BedEvent::Lost(index));
            }
            if resting && plot.state == BotanyPlotState::Growing {
                plot.for_chemistry = !self.requests.is_empty();
                plot.crop = if plot.for_chemistry {
                    events.push(BedEvent::Planted(index));
                    self.requests.remove(0)
                } else {
                    BEDS.iter()
                        .find(|(id, _)| *id == plot.id)
                        .map_or(plot.crop, |(_, crop)| *crop)
                };
            }
        }
        events
    }

    /// The most pressing thing this bed needs done, if anything.
    fn work_for(&self, plot: &BotanyPlot) -> Option<BotanyJobKind> {
        BotanyJobKind::ALL
            .into_iter()
            .find(|kind| self.needs(plot, *kind))
    }

    /// Whether this bed needs this work. Checked again when the work is
    /// finished, since the bed has kept growing meanwhile.
    fn needs(&self, plot: &BotanyPlot, kind: BotanyJobKind) -> bool {
        let tended =
            plot.state != BotanyPlotState::Fallow && plot.state != BotanyPlotState::Quarantined;
        match kind {
            BotanyJobKind::CleanQuarantine => plot.state == BotanyPlotState::Quarantined,
            BotanyJobKind::ProcessHarvest => plot.state == BotanyPlotState::Harvested,
            BotanyJobKind::HarvestPlot => plot.state == BotanyPlotState::Ripe,
            BotanyJobKind::InspectPlot => {
                tended && plot.trouble() >= TROUBLE_NOTICED && plot.awaiting.is_none()
            }
            BotanyJobKind::TreatPlot => {
                tended
                    && plot
                        .awaiting
                        .is_some_and(|remedy| self.treatments(remedy) > 0)
            }
            BotanyJobKind::IrrigatePlot => plot.state == BotanyPlotState::Growing && plot.dry(),
            BotanyJobKind::FeedPlot => plot.state == BotanyPlotState::Growing && plot.starved(),
        }
    }

    fn can_complete(&self, plot_index: usize, kind: BotanyJobKind) -> bool {
        self.plots
            .get(plot_index)
            .is_some_and(|plot| self.needs(plot, kind))
    }

    fn complete(&mut self, plot_index: usize, kind: BotanyJobKind) -> bool {
        if !self.can_complete(plot_index, kind) {
            return false;
        }
        if kind == BotanyJobKind::TreatPlot {
            let remedy = self.plots[plot_index].awaiting.expect("needs checked");
            let left = self
                .shelves
                .get_mut(&remedy)
                .and_then(TreatmentShelf::take)
                .expect("needs checked");
            self.plots[plot_index].treat(left);
            return true;
        }
        let plot = &mut self.plots[plot_index];
        match kind {
            BotanyJobKind::IrrigatePlot => plot.water = 1.0,
            BotanyJobKind::FeedPlot => plot.nutrient = 1.0,
            BotanyJobKind::HarvestPlot => plot.state = BotanyPlotState::Harvested,
            // Seeing what is wrong is what sends someone to the shelf, or to
            // Chemistry when the shelf is bare.
            BotanyJobKind::InspectPlot => plot.awaiting = plot.remedy_needed(),
            BotanyJobKind::ProcessHarvest => {
                plot.harvests_completed = plot.harvests_completed.saturating_add(1);
                self.completed_batches = self.completed_batches.saturating_add(1);
                plot.go_fallow();
                plot.for_chemistry = false;
            }
            BotanyJobKind::CleanQuarantine => plot.go_fallow(),
            BotanyJobKind::TreatPlot => unreachable!("handled above"),
        }
        true
    }
}

/// Provenance retained on the actual output item for later Service, Chemistry,
/// investigation, and save integration. It is authority-only because merely
/// inspecting replicated components must not reveal hidden crop hazards.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct BotanyProduceProvenance {
    pub source_plot: String,
    pub hazardous: bool,
}

/// In priority order: `work_for` takes the first a bed needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotanyJobKind {
    CleanQuarantine,
    ProcessHarvest,
    HarvestPlot,
    InspectPlot,
    /// A bed seen to need pesticide or sterilant, treated from its shelf.
    TreatPlot,
    IrrigatePlot,
    FeedPlot,
}

impl BotanyJobKind {
    const ALL: [Self; 7] = [
        Self::CleanQuarantine,
        Self::ProcessHarvest,
        Self::HarvestPlot,
        Self::InspectPlot,
        Self::TreatPlot,
        Self::IrrigatePlot,
        Self::FeedPlot,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::InspectPlot => "botany.inspect",
            Self::TreatPlot => "botany.treat",
            Self::IrrigatePlot => "botany.irrigate",
            Self::FeedPlot => "botany.feed",
            Self::HarvestPlot => "botany.harvest",
            Self::ProcessHarvest => "botany.process",
            Self::CleanQuarantine => "botany.clean_quarantine",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    fn capability(self) -> &'static str {
        match self {
            Self::InspectPlot => INSPECT_CAPABILITY,
            Self::IrrigatePlot => IRRIGATE_CAPABILITY,
            Self::FeedPlot | Self::TreatPlot | Self::CleanQuarantine => TEND_CAPABILITY,
            Self::HarvestPlot => HARVEST_CAPABILITY,
            Self::ProcessHarvest => PROCESS_CAPABILITY,
        }
    }

    /// Where the worker stands: at the bed itself, except to put the
    /// processed harvest out.
    fn spot(self, plot: &BotanyPlot) -> &str {
        match self {
            Self::ProcessHarvest => OUTPUT_SHELF_SPOT,
            _ => &plot.id,
        }
    }

    fn urgency(self) -> f32 {
        // One shared scale with Security and Bridge (0.30-0.60). These used to
        // sit at 0.92-1.0, which priced every break and every antagonist act
        // against near-maximal work in this department alone, so who ate,
        // rested or acted depended on their department rather than their
        // state. Order within the department is unchanged.
        match self {
            Self::ProcessHarvest => 0.60,
            Self::HarvestPlot => 0.58,
            // The trouble spreads while it waits.
            Self::TreatPlot => 0.57,
            Self::CleanQuarantine => 0.56,
            Self::InspectPlot => 0.55,
            Self::FeedPlot => 0.54,
            Self::IrrigatePlot => 0.50,
        }
    }

    fn perform_seconds(self) -> f32 {
        match self {
            Self::InspectPlot => 4.0,
            Self::IrrigatePlot => 5.0,
            Self::FeedPlot | Self::TreatPlot => 6.0,
            Self::HarvestPlot => 6.5,
            Self::ProcessHarvest => 7.0,
            Self::CleanQuarantine => 7.5,
        }
    }

    fn risk(self) -> Normalized {
        let risk = match self {
            Self::ProcessHarvest => 0.12,
            Self::CleanQuarantine => 0.08,
            // Someone always wants to know what the fertiliser tastes like.
            Self::FeedPlot => 0.06,
            // Or the crops.
            Self::HarvestPlot => 0.05,
            _ => 0.0,
        };
        Normalized::new(risk).expect("Botany job risk is normalized")
    }
}

/// Resolution detail for public department summaries and workplace risk. The
/// physical output entity is present only for the processing step.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct BotanyJobCompleted {
    pub worker: Entity,
    pub plot_id: String,
    pub kind: String,
    pub risk: Normalized,
    pub output: Option<Entity>,
    /// Whether the crop worked was a poisonous one.
    pub hazardous: bool,
}

impl DepartmentProblemDirector {
    pub fn force_next_botany_exposure(&mut self) {
        self.force_next(JobDomain::Botany, BOTANY_TOXIC_EXPOSURE);
    }

    pub fn force_next_botany_taste_test(&mut self) {
        self.force_next(JobDomain::Botany, BOTANY_TASTE_TEST);
    }
}

#[derive(Resource, Default)]
struct BotanyAsks {
    orders: super::remedies::Asks,
    tank_short_since: Option<f32>,
}

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BotanyRestockRequests;

pub(super) fn register(app: &mut App) {
    app.init_resource::<BotanyWorkState>()
        .init_resource::<BotanyAsks>()
        .add_message::<BotanyJobCompleted>()
        .add_message::<DeliveryReceipt>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            reset_botany_production
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            PreUpdate,
            activate_botany_production
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (tick_botany_beds, publish_botany_tickets)
                .chain()
                .in_set(super::UtilityAiSet::BuildContext)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (
                ask_for_botany_remedies.in_set(BotanyRestockRequests),
                receive_botany_remedies,
                ask_for_hay_fever,
                announce_shelves,
            )
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (apply_botany_job_results, apply_botany_workplace_risk)
                .chain()
                .after(super::resolve_reference_actions)
                .in_set(super::UtilityAiSet::Resolve)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[allow(clippy::too_many_arguments)]
fn reset_botany_production(
    mut commands: Commands,
    mut state: ResMut<BotanyWorkState>,
    mut problems: ResMut<DepartmentProblemDirector>,
    mut board: ResMut<JobBoard>,
    mut reservations: ResMut<super::ReservationBook>,
    mut incidents: ResMut<IncidentLedger>,
    mut asks: ResMut<BotanyAsks>,
    outputs: Query<Entity, With<BotanyProduceProvenance>>,
) {
    BOTANY_ROSTER
        .validate()
        .expect("the Botany utility roster must be valid");
    *state = BotanyWorkState::default();
    *asks = BotanyAsks::default();
    problems.reset_domain(BOTANY_PROBLEM_POLICY);
    board.remove_domain(JobDomain::Botany);
    incidents.remove_domain(JobDomain::Botany);
    for spot in BOTANY_SPOTS {
        reservations.release_key(&ReservationKey(format!("utility.spot.{spot}")));
    }
    for output in &outputs {
        commands.entity(output).despawn();
    }
}

fn botany_profile(name: &str) -> Option<NpcJobProfile> {
    let tier = BOTANY_ROSTER.profile_for(name)?.narrative_tier;
    let capabilities: &[&str] = match name {
        "Botanist Ivy" => &[INSPECT_CAPABILITY, HARVEST_CAPABILITY, PROCESS_CAPABILITY],
        BOTANY_SECOND_CORE => &[
            INSPECT_CAPABILITY,
            TEND_CAPABILITY,
            HARVEST_CAPABILITY,
            PROCESS_CAPABILITY,
        ],
        // Six beds dry out every few minutes; one waterer is not enough.
        "Grower Chen" => &[
            INSPECT_CAPABILITY,
            IRRIGATE_CAPABILITY,
            TEND_CAPABILITY,
            HARVEST_CAPABILITY,
        ],
        "Technician Mbatha" => &[IRRIGATE_CAPABILITY, TEND_CAPABILITY, PROCESS_CAPABILITY],
        _ => return None,
    };
    // Core staff also judge what the player leaves at the department's intake.
    let assess = (tier == NarrativeTier::Core)
        .then_some(super::aid::assessment_capability(JobDomain::Botany));
    Some(NpcJobProfile::new(
        JobDomain::Botany,
        tier,
        capabilities
            .iter()
            .copied()
            .chain(assess)
            .map(JobCapability::new),
    ))
}

fn activate_botany_production(
    mut commands: Commands,
    social: Option<Res<crate::social::SocialState>>,
    residents: Query<
        (
            Entity,
            &CrewMember,
            Option<&crate::crew::CrewRoute>,
            Option<&ControlOwner>,
        ),
        (
            With<Ambient>,
            Without<UtilityAgent>,
            Without<crate::social::NpcCommitment>,
            Without<crate::crew::Errand>,
            Without<crate::combat::Pursuit>,
        ),
    >,
) {
    for (entity, member, route, owner) in &residents {
        if social.as_deref().is_some_and(|social| {
            social
                .active_favor
                .as_ref()
                .is_some_and(|favor| favor.owner == member.name)
        }) {
            continue;
        }
        let Some((control, _)) = control_for_resident(&member.name, route, owner, BOTANY_ROSTER)
        else {
            continue;
        };
        let Some(profile) = botany_profile(&member.name) else {
            continue;
        };
        commands
            .entity(entity)
            .insert((control, profile, StationResident));
    }
}

fn plot_ticket_id(plot_id: &str) -> JobTicketId {
    JobTicketId(stable_text_key(&format!("botany.ticket.{plot_id}")))
}

fn output_shelf_count(
    outputs: &Query<(&Transform, Option<&HeldBy>), With<BotanyProduceProvenance>>,
    shelf: Vec3,
) -> usize {
    outputs
        .iter()
        .filter(|(transform, held)| {
            held.is_none()
                && transform.translation.distance_squared(shelf) <= OUTPUT_SHELF_RADIUS_SQUARED
        })
        .count()
}

/// Where a processed harvest goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    /// Botany's output shelf, which Service takes its ingredients from.
    Shelf,
    /// The locker in Shared Storage, for Chemistry.
    Locker,
}

/// Picks where a harvest goes, or `None` to hold it until there is room.
///
/// A crop meant for Chemistry (today: anything Service won't cook) goes to the
/// locker or waits. Anything else goes on the shelf, and a full shelf means
/// Service's pantry is full too, so the surplus goes to Chemistry. That used to
/// be a deadlock: Destroying Angel sat on the shelf forever, Service never took
/// it, and four of them stopped Botany and Service with it.
fn destination(to_chemistry: bool, shelf_free: bool, locker_free: bool) -> Option<Destination> {
    if to_chemistry {
        return locker_free.then_some(Destination::Locker);
    }
    if shelf_free {
        Some(Destination::Shelf)
    } else {
        locker_free.then_some(Destination::Locker)
    }
}

type LockerQuery<'w, 's> = Query<'w, 's, (Entity, &'static MachineSpotId, &'static Transform)>;
type StoredQuery<'w, 's> = Query<'w, 's, (&'static Stored, Has<Produce>)>;

/// The shared locker, where it stands, and how many more items Botany may put
/// in it, if any. `pending` is produce already dropped this frame, not yet
/// spawned.
fn locker_with_room(
    lockers: &LockerQuery,
    stored: &StoredQuery,
    pending: usize,
) -> Option<(Entity, Vec3, usize)> {
    let (locker, _, transform) = lockers
        .iter()
        .find(|(_, id, _)| id.0 == super::aid::SHARED_LOCKER_ID)?;
    let (mut items, mut produce) = (pending, pending);
    for (inside, is_produce) in stored {
        if inside.0 == locker {
            items += 1;
            produce += usize::from(is_produce);
        }
    }
    let free = crate::machines::LOCKER_CAPACITY
        .saturating_sub(items)
        .min(BOTANY_LOCKER_SHARE.saturating_sub(produce));
    (free > 0).then_some((locker, transform.translation, free))
}

/// Grows, dries, and starves the beds, in [`STEP_SECONDS`] steps.
///
/// Touches the resource only when a step lands, so the save (which is
/// rewritten whenever it changes) is not rewritten every frame.
#[allow(clippy::too_many_arguments)]
fn tick_botany_beds(
    mut commands: Commands,
    time: Res<Time>,
    mut since: Local<f32>,
    mut state: ResMut<BotanyWorkState>,
    catalog: Option<Res<ProduceCatalog>>,
    db: Option<Res<ChemDb>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    spots: Option<Res<UtilitySpots>>,
    supplies: Option<Res<super::supply::DepartmentSupplies>>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    use rand::prelude::*;
    *since += time.delta_secs();
    let mut rng = rand::rng();
    // Nothing goes wrong in Botany until Chemistry could put it right.
    let reachable = |remedy| match (knowledge.as_deref(), db.as_deref()) {
        (Some(knowledge), Some(db)) => knowledge.within_reach(db, remedy),
        _ => true,
    };
    while *since >= STEP_SECONDS {
        *since -= STEP_SECONDS;
        // A ripe crop is in flower, and sheds pollen into the room's air as
        // ordinary smoke. Breathing it is hay fever, not harm, so nobody flees
        // it or calls it in (`air::threat::harmful`). Flowering waits for a
        // lab that could treat the hay fever it brings.
        if let (Some(spots), Some(pollen), true) = (
            spots.as_deref(),
            db.as_deref().and_then(|db| db.reagents.id_of("pollen")),
            state
                .plots
                .iter()
                .any(|plot| plot.state == BotanyPlotState::Ripe)
                && reachable(Remedy::Treat(crate::orders::Need::Allergy)),
        ) {
            for plot in &state.plots {
                if plot.state != BotanyPlotState::Ripe || rng.random::<f64>() >= POLLEN_CHANCE {
                    continue;
                }
                let Some(spot) = spots.get(&plot.id) else {
                    continue;
                };
                let mut payload = Solution::unbounded();
                let _ = payload.add(pollen, Units::whole(POLLEN_UNITS));
                if let Some(cloud) = crate::hazards::spawn_smoke(
                    &mut commands,
                    crate::hazards::SmokeKind::Spill { seconds: 3.0 },
                    POLLEN_FOOTPRINT,
                    payload,
                    None,
                    spot.at + Vec3::Y,
                ) {
                    commands.entity(cloud).insert(crate::hazards::Accidental);
                }
            }
        }
        if let Some(score) = state.stock_score(supplies.as_deref()) {
            state.record_stock(score);
        }
        for event in state.step(STEP_SECONDS, &mut || rng.random(), reachable) {
            let Some(radio) = radio.as_deref_mut() else {
                continue;
            };
            let (BedEvent::Lost(index) | BedEvent::Planted(index)) = event;
            let plot = &state.plots[index];
            let (crop, bed) = (crop_name(catalog.as_deref(), plot.crop), bed_name(&plot.id));
            let entry = match event {
                BedEvent::Lost(_) => RadioEntry::new(
                    channel_for("Botany"),
                    format!("We lost the {crop} in {bed}. Whatever was in it got there first."),
                )
                .negative(),
                BedEvent::Planted(_) => RadioEntry::new(
                    channel_for("Botany"),
                    format!("Planted {crop} in {bed} for Chemistry. It'll be a few minutes."),
                )
                .positive(),
            };
            radio.push(entry.speaker("Botany Desk"));
        }
    }
}

/// "bed 3", for `botany.bed.3`.
fn bed_name(id: &str) -> String {
    format!("bed {}", id.rsplit('.').next().unwrap_or(id))
}

fn crop_name(catalog: Option<&ProduceCatalog>, crop: ProduceId) -> String {
    catalog
        .and_then(|catalog| catalog.iter().find(|kind| kind.id == crop))
        .map_or_else(|| "crop".into(), |kind| kind.name.to_lowercase())
}

/// What the botanist sees, never the fix.
fn symptom(remedy: Remedy, crop: &str, bed: &str) -> String {
    match remedy {
        Remedy::Pesticide => format!(
            "Something's eating the {crop} in {bed}. The leaves are lace and it's spreading."
        ),
        Remedy::Sterilant => {
            format!("The {crop} in {bed} has gone grey and soft, and the soil smells of it.")
        }
        Remedy::Fertiliser => {
            "The nutrient tank's nearly dry and the beds are going yellow.".into()
        }
        other => other.need(),
    }
}

/// A tank visitor is due when even the stock in transit cannot feed the next bed.
pub(crate) fn tank_restock_due(
    supplies: Option<&super::supply::DepartmentSupplies>,
    shift: Option<&Shift>,
    incoming: Units,
) -> bool {
    shift.is_none_or(crate::arc::director::pilot_restock_open)
        && supplies.is_some_and(|supplies| {
            supplies.run_out(Department::Botany)
                && supplies.class_amount(Department::Botany, Remedy::Fertiliser) + incoming
                    < Units::ONE
        })
}

/// Sends a botanist for a bed's missing treatment or for an uncovered shortage
/// in the nutrient tank. A donation can send an unheard visitor home.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_botany_remedies(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    catalog: Option<Res<ProduceCatalog>>,
    state: Res<BotanyWorkState>,
    supplies: Option<Res<super::supply::DepartmentSupplies>>,
    asking: Query<(), Or<(With<crate::order_intake::PendingOrder>, With<Order>)>>,
    crew: Query<&CrewMember>,
    retained: Query<&crate::orders::RetainsDelivery>,
    aleksy: Option<Res<crate::botanist::BotanistProgress>>,
    shift: Option<Res<Shift>>,
    mut asks: ResMut<BotanyAsks>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
    stock: (
        Option<Res<super::aid::AidIntakes>>,
        Query<(
            Entity,
            &crate::orders::RetainsDelivery,
            &crate::order_intake::PendingOrder,
        )>,
    ),
) {
    use super::remedies::{send_tech, PATIENCE, REMEDY_UNITS, RETRY_SECONDS};
    let (intakes, visitors) = stock;
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    let incoming = |class| {
        intakes.as_deref().map_or(Units::ZERO, |intakes| {
            intakes.incoming_for(
                Department::Botany,
                class,
                now - super::aid::COLLECTION_GRACE_SECONDS,
                &db,
            )
        })
    };
    let tank_due = tank_restock_due(
        supplies.as_deref(),
        shift.as_deref(),
        incoming(Remedy::Fertiliser),
    );
    if !tank_due {
        super::remedies::withdraw_restock(&mut commands, TANK_REQUEST, &visitors);
    }
    // Aleksy gets the first minute of an actionable shortage. Once that
    // passes, the regular request is attempted before his visit each frame.
    asks.tank_short_since = if tank_due {
        Some(asks.tank_short_since.unwrap_or(now))
    } else {
        None
    };
    let aleksy_first = aleksy
        .as_deref()
        .is_some_and(|progress| progress.step == 0 && !progress.supplied && !progress.closed)
        && asks
            .tank_short_since
            .is_some_and(|since| now - since < ALEKSY_FIRST_CLAIM_SECONDS);
    let tank_asked = retained
        .iter()
        .any(|retains| retains.request == TANK_REQUEST);
    let tank_dry = tank_due && !aleksy_first && !tank_asked;
    // What each bed needs from the window: only what its shelf cannot give.
    let window = |plot: &BotanyPlot| {
        plot.awaiting.filter(|remedy| {
            let stored = state
                .shelves
                .get(remedy)
                .map_or(Units::ZERO, |shelf| shelf.working);
            stored < TREATMENT && stored + incoming(*remedy) < TREATMENT
        })
    };
    for (visitor, retains, _) in &visitors {
        if let Some(plot) = retains
            .request
            .strip_prefix(REQUEST)
            .and_then(|key| state.plot(key))
        {
            if window(plot).is_none() {
                crate::order_intake::withdraw_unheard(&mut commands, visitor);
            }
        }
    }
    let wants = state
        .plots
        .iter()
        .map(|plot| {
            let crop = crop_name(catalog.as_deref(), plot.crop);
            (plot.id.as_str(), window(plot), crop, bed_name(&plot.id))
        })
        .chain(std::iter::once((
            TANK,
            tank_dry.then_some(Remedy::Fertiliser),
            String::new(),
            String::new(),
        )));
    for (key, remedy, crop, bed) in wants {
        let Some(remedy) = remedy else {
            asks.orders.forget(key);
            continue;
        };
        if !asks
            .orders
            .ready(key, now, RETRY_SECONDS, |tech| asking.contains(tech))
        {
            continue;
        }
        let reagent = db.reagent(remedy.reference());
        let order = Order {
            reagent,
            specific: false,
            minimum_purity: 0.0,
            amount: crate::orders::deliverable_amount(
                &db,
                reagent,
                chem_sim::Units::whole(REMEDY_UNITS),
            ),
            plea: format!(
                "{} Whatever you've got that'll deal with that, I'll take it straight back.",
                symptom(remedy, &crop, &bed)
            ),
            patience: PATIENCE,
            waited: 0.0,
            remedy: Some(remedy),
            preferred_form: None,
        };
        match send_tech(
            &mut commands,
            &mut intake,
            &mut residents,
            &crew,
            "Botany",
            order,
            format!("{REQUEST}{key}"),
            "greenhouse request",
        ) {
            Some(tech) => asks.orders.sent(key, tech, now, RETRY_SECONDS),
            None => asks.orders.later(key, now + 2.0),
        }
    }
}

/// Uses up to `budget` of what does `remedy`'s job, leaving everything else.
/// A poison is never used up: amanitin kills the pests and stays in the soil
/// all the same, which is the cost of treating a food crop with it.
fn spend(solution: &mut Solution, remedy: Remedy, db: &ChemDb, mut budget: Units) {
    let working: Vec<(chem_sim::ReagentId, Units)> = solution
        .iter()
        .filter(|(id, _)| {
            let reagent = db.reagents.get(*id);
            remedy.accepts(reagent) && !reagent.categories.contains(&chem_sim::Category::Poisons)
        })
        .collect();
    for (id, amount) in working {
        if !budget.is_positive() {
            break;
        }
        budget -= solution.remove(id, amount.min(budget));
    }
}

/// Who has hay fever and wants something for it. Host only.
#[derive(Default)]
struct HayFever {
    /// The one person at the counter about it, if anyone.
    asking: Option<Entity>,
    /// When each person last asked, by name.
    asked: std::collections::HashMap<String, f32>,
}

/// Someone with hay fever from Botany's pollen asks Chemistry for something
/// for it, one person at a time, and drinks whatever they are handed. It is
/// judged by what it does to the body (`Need::Allergy`), like any patient's.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_hay_fever(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    sufferers: Query<(&CrewMember, &crate::body::Bloodstream), With<StationResident>>,
    asking: Query<(), Or<(With<crate::order_intake::PendingOrder>, With<Order>)>>,
    mut state: Local<HayFever>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let Some(db) = db else {
        return;
    };
    if !shift.as_deref().is_some_and(|shift| shift.accepting_orders) {
        return;
    }
    if state.asking.is_some_and(|asker| asking.contains(asker)) {
        return;
    }
    state.asking = None;
    let now = time.elapsed_secs();
    let Some(member) = sufferers
        .iter()
        .filter(|(_, blood)| {
            blood.0.status(chem_sim::StatusKind::Allergic).remaining >= HAY_FEVER_ASK_AT
        })
        .map(|(member, _)| member)
        .find(|member| {
            state
                .asked
                .get(&member.name)
                .is_none_or(|at| now - at >= HAY_FEVER_COOLDOWN)
                && intake.available(&member.name)
        })
        .cloned()
    else {
        return;
    };
    let mut retry = Timer::from_seconds(0.0, TimerMode::Once);
    let Some(context) = intake.admit(
        crate::order_intake::RequestSource::Personal,
        &member.name,
        &mut retry,
        false,
    ) else {
        return;
    };
    let Some(asker) = crate::crew::recall_resident_for_order(
        &mut commands,
        &mut residents,
        &member.name,
        &member.role,
        0.0,
    ) else {
        intake.cancel_admission(&member.name);
        return;
    };
    let remedy = Remedy::Treat(crate::orders::Need::Allergy);
    let reagent = db.reagent(remedy.reference());
    let order = Order {
        reagent,
        specific: false,
        minimum_purity: 0.0,
        amount: crate::orders::deliverable_amount(&db, reagent, Units::whole(10)),
        plea: "I've been sneezing since I walked through Botany and my eyes won't stop streaming. Got anything for that?".into(),
        patience: super::remedies::PATIENCE,
        waited: 0.0,
        remedy: Some(remedy),
        preferred_form: None,
    };
    commands
        .entity(asker)
        .insert(crate::order_intake::PendingOrder::new(order, context));
    state.asking = Some(asker);
    state.asked.insert(member.name, now);
}

/// Whatever does the job puts the bed right, or refills the tank.
fn receive_botany_remedies(
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    mut receipts: MessageReader<DeliveryReceipt>,
    mut state: ResMut<BotanyWorkState>,
    mut supplies: Option<ResMut<super::supply::DepartmentSupplies>>,
    intakes: Option<Res<super::AidIntakes>>,
    mut asks: ResMut<BotanyAsks>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    use super::remedies::{units_that_work, REMEDY_UNITS, RETRY_SECONDS};
    let Some(db) = db else {
        receipts.clear();
        return;
    };
    for receipt in receipts.read() {
        let Some(key) = receipt.request.strip_prefix(REQUEST) else {
            continue;
        };
        let remedy = if key == TANK {
            Remedy::Fertiliser
        } else {
            match state.plot(key).and_then(|plot| plot.awaiting) {
                Some(remedy) => remedy,
                None => continue,
            }
        };
        let working = units_that_work(&receipt.accepted, remedy, &db);
        let line = if working >= Units::whole(REMEDY_UNITS) {
            if remedy == Remedy::Fertiliser {
                let reserved = intakes.as_deref().map_or(Units::ZERO, |intakes| {
                    intakes.incoming_for(Department::Botany, remedy, f32::NEG_INFINITY, &db)
                });
                let room = supplies.as_deref().map_or(working, |supplies| {
                    supplies.class_room(Department::Botany, remedy)
                });
                let landed = working.min((room - reserved).clamp_non_negative());
                if landed.is_positive() {
                    let volume = receipt.accepted.total_volume();
                    let share =
                        Units::from_f64(volume.as_f64() * landed.as_f64() / working.as_f64());
                    let portion = receipt.accepted.clone().split(share);
                    stock_tank(&mut state, supplies.as_deref_mut(), &portion, landed, &db);
                }
                "That'll feed them. Topping the tank up now.".to_string()
            } else {
                let mut leftover = receipt.accepted.clone();
                spend(&mut leftover, remedy, &db, Units::whole(REMEDY_UNITS));
                state.plot_mut(key).expect("checked above").treat(leftover);
                format!("That'll do it. Treating {} now.", bed_name(key))
            }
        } else {
            asks.orders.later(key, time.elapsed_secs() + RETRY_SECONDS);
            "That won't touch it. I'll be back.".to_string()
        };
        if let Some(radio) = radio.as_deref_mut() {
            radio.push(RadioEntry::new(channel_for("Botany"), line).speaker(&receipt.recipient));
        }
    }
}

/// Pours `units` of what feeds out of `contents` into the nutrient tank, from
/// the window or Botany's supply intake alike. The fertiliser is what a
/// botanist swallows if they drink from the tank, and everything else in the
/// bottle settles in it as residue, which every feed carries into a bed.
pub(super) fn stock_tank(
    state: &mut BotanyWorkState,
    supplies: Option<&mut super::supply::DepartmentSupplies>,
    contents: &Solution,
    units: Units,
    db: &ChemDb,
) {
    if let Some(supplies) = supplies {
        supplies.refill(
            Department::Botany,
            units.as_f32() * super::supply::STOCK_PER_UNIT,
        );
    }
    state.fertiliser = contents
        .iter()
        .filter(|(id, _)| Remedy::Fertiliser.accepts(db.reagents.get(*id)))
        .max_by_key(|(_, amount)| amount.raw())
        .map(|(id, _)| db.reagents.get(id).key.clone());
    let mut leftover = contents.clone();
    // All of it: what did not fit was poured away, not into the residue.
    let all = leftover.total_volume();
    spend(&mut leftover, Remedy::Fertiliser, db, all);
    let _ = leftover.transfer_to(&mut state.tank_residue, leftover.total_volume());
}

/// Puts `units` of what does `class`'s job from `part` on its shelf. What
/// does the job beyond that did not fit and is poured away, with its share
/// of the rest.
fn stock_shelf(
    state: &mut BotanyWorkState,
    class: Remedy,
    mut part: Solution,
    units: Units,
    db: &ChemDb,
) {
    use super::remedies::units_that_work;
    let working = units_that_work(&part, class, db);
    if working > units {
        let over = part.total_volume().as_f64() * (working - units).as_f64() / working.as_f64();
        let _ = part.split(Units::from_f64(over));
    }
    // What does the job is spent on the trouble; a poison never is.
    let all = part.total_volume();
    spend(&mut part, class, db, all);
    let shelf = state
        .shelves
        .entry(class)
        .or_insert_with(|| TreatmentShelf::holding(Units::ZERO));
    shelf.working += units;
    let _ = part.transfer_to(&mut shelf.residue, part.total_volume());
}

/// Each open treatment shelf as staff count it, in whole treatments: for the
/// box's panel, the lab's signs and Botany's stock reading.
pub(super) fn shelf_readings(
    state: &BotanyWorkState,
    supplies: Option<&super::supply::DepartmentSupplies>,
) -> Vec<super::aid::StockReading> {
    SHELVES
        .into_iter()
        .filter(|class| {
            supplies.is_none_or(|supplies| supplies.class_online(Department::Botany, *class))
        })
        .map(|class| {
            let working = state
                .shelves
                .get(&class)
                .map_or(Units::ZERO, |shelf| shelf.working);
            let treatments = state.treatments(class);
            super::aid::StockReading {
                injury: super::supply::class_name(class).into(),
                level: super::aid::StockLevel::from_doses(treatments),
                doses: treatments,
                remaining: working,
                partial: working - TREATMENT * treatments as i32,
                incoming: Units::ZERO,
                shared: false,
                ..Default::default()
            }
        })
        .collect()
}

/// Botany's desk says so when a shelf gets worse, as Medical's does. The
/// first reading after a load is only noted.
fn announce_shelves(
    state: Res<BotanyWorkState>,
    supplies: Option<Res<super::supply::DepartmentSupplies>>,
    mut last: Local<std::collections::HashMap<String, super::aid::StockLevel>>,
    mut radio: Option<ResMut<RadioLog>>,
) {
    for reading in shelf_readings(&state, supplies.as_deref()) {
        let was = last.insert(reading.injury.clone(), reading.level);
        if !was.is_some_and(|was| reading.level < was) {
            continue;
        }
        if let Some(radio) = radio.as_deref_mut() {
            let left = match reading.doses {
                1 => "1 treatment".to_string(),
                n => format!("{n} treatments"),
            };
            radio.push(
                RadioEntry::new(
                    channel_for("Botany"),
                    format!(
                        "{} is {}. {left} left.",
                        reading.injury,
                        reading.level.label()
                    ),
                )
                .speaker("Botany Desk")
                .negative(),
            );
        }
    }
}

/// Stocks Botany from its supply intake: each reagent goes to the store whose
/// job it does first (`supply::stock_class_of`), as much as `landed` says
/// fitted, and the rest of the bottle settles with whichever store took the
/// most of it.
pub(super) fn stock_botany(
    state: &mut BotanyWorkState,
    mut supplies: Option<&mut super::supply::DepartmentSupplies>,
    contents: &Solution,
    landed: &[(Remedy, Units)],
    db: &ChemDb,
) {
    let Some(&(most, _)) = landed
        .iter()
        .filter(|(_, units)| units.is_positive())
        .max_by_key(|(_, units)| *units)
    else {
        return;
    };
    let mut rest = contents.clone();
    let mut parts: Vec<(Remedy, Solution, Units)> = landed
        .iter()
        .map(|&(class, units)| {
            let mut part = Solution::unbounded();
            for (id, amount) in contents.iter().filter(|(id, _)| {
                super::supply::stock_class_of(Department::Botany, db.reagents.get(*id))
                    == Some(class)
            }) {
                let _ = part.add(id, rest.remove(id, amount));
            }
            (class, part, units)
        })
        .collect();
    if let Some((_, part, _)) = parts.iter_mut().find(|(class, ..)| *class == most) {
        let _ = rest.transfer_to(part, rest.total_volume());
    }
    for (class, part, units) in parts.into_iter().filter(|(.., units)| units.is_positive()) {
        if class == Remedy::Fertiliser {
            stock_tank(state, supplies.as_deref_mut(), &part, units, db);
        } else {
            stock_shelf(state, class, part, units, db);
        }
    }
}

/// Whether this crop is one of the poisonous ones, which Service never cooks.
fn crop_hazardous(catalog: Option<&ProduceCatalog>, crop: ProduceId) -> bool {
    catalog
        .and_then(|catalog| catalog.iter().find(|kind| kind.id == crop))
        .is_some_and(|kind| kind.hazardous)
}

#[allow(clippy::too_many_arguments)]
fn publish_botany_tickets(
    time: Res<Time>,
    state: Res<BotanyWorkState>,
    spots: Res<UtilitySpots>,
    catalog: Option<Res<ProduceCatalog>>,
    supplies: Option<Res<super::supply::DepartmentSupplies>>,
    outputs: Query<(&Transform, Option<&HeldBy>), With<BotanyProduceProvenance>>,
    lockers: LockerQuery,
    stored: StoredQuery,
    mut board: ResMut<JobBoard>,
) {
    let shelf = spots.get(OUTPUT_SHELF_SPOT);
    let shelf_has_capacity =
        shelf.is_some_and(|shelf| output_shelf_count(&outputs, shelf.at) < MAX_PHYSICAL_OUTPUT);
    let locker_free = locker_with_room(&lockers, &stored, 0).is_some();
    let tank = supplies
        .as_deref()
        .map_or(1.0, |supplies| supplies.level(Department::Botany));

    for plot in &state.plots {
        let kind = state.work_for(plot).filter(|kind| match kind {
            BotanyJobKind::ProcessHarvest => {
                catalog
                    .as_deref()
                    .is_some_and(|catalog| catalog.iter().any(|produce| produce.id == plot.crop))
                    && destination(
                        plot.for_chemistry || crop_hazardous(catalog.as_deref(), plot.crop),
                        shelf_has_capacity,
                        locker_free,
                    )
                    .is_some()
            }
            // An empty nutrient tank feeds nobody; the bed starves until
            // Chemistry refills it.
            BotanyJobKind::FeedPlot => tank >= FEED_DRAW,
            _ => true,
        });
        let id = plot_ticket_id(&plot.id);
        if let Some(existing) = board.ticket(id) {
            // A bed keeps growing while its ticket waits. An unclaimed ticket
            // for work it no longer needs is replaced; a claimed one is left
            // to finish, and checked again then.
            if existing.state != JobTicketState::Available
                || kind.is_some_and(|kind| existing.kind == kind.id())
            {
                continue;
            }
            board.cancel(id);
        }
        let Some(kind) = kind else {
            continue;
        };
        let Some(spot) = spots.get(kind.spot(plot)) else {
            continue;
        };
        board
            .publish(JobTicket {
                id,
                domain: JobDomain::Botany,
                kind: kind.id().into(),
                target: ActionTarget::Point(spot.at),
                subject: None,
                // Keyed per *plot*, not per job kind or spot. Keying on a
                // shared capacity-1 spot once meant four plots at the same
                // stage collided on one key: the board advertised four jobs
                // when the occupancy filter permitted one, measured as 171
                // `ReservationUnavailable` failures in ninety seconds. Each
                // bed now has its own spot too, but the output shelf is still
                // shared by every bed's processing.
                reservation: ReservationKey(format!("botany.plot.{}", plot.id)),
                reservation_capacity: 1,
                bucket: UtilityBucket::Routine,
                urgency: Normalized::new(kind.urgency()).expect("Botany urgency is normalized"),
                required_capability: JobCapability::new(kind.capability()),
                created_at: time.elapsed_secs(),
                deadline: None,
                risk: kind.risk(),
                perform_seconds: kind.perform_seconds(),
                state: JobTicketState::Available,
            })
            .expect("Botany checked the stable plot ticket before publishing");
    }
}

fn output_position(shelf: Vec3, occupied: usize) -> Vec3 {
    let column = occupied % 2;
    let row = occupied / 2;
    shelf
        + Vec3::new(
            (column as f32 - 0.5) * 0.22,
            0.08,
            (row as f32 - 0.5) * 0.22,
        )
}

#[allow(clippy::too_many_arguments)]
fn apply_botany_job_results(
    mut commands: Commands,
    mut results: MessageReader<UtilityActionResolved>,
    mut completed: MessageWriter<BotanyJobCompleted>,
    mut state: ResMut<BotanyWorkState>,
    mut board: ResMut<JobBoard>,
    spots: Res<UtilitySpots>,
    catalog: Option<Res<ProduceCatalog>>,
    outputs: Query<(&Transform, Option<&HeldBy>), With<BotanyProduceProvenance>>,
    lockers: LockerQuery,
    stored: StoredQuery,
    members: Query<&CrewMember>,
    mut radio: Option<ResMut<RadioLog>>,
    mut supplies: Option<ResMut<super::supply::DepartmentSupplies>>,
) {
    // Spawns land next frame, so count this frame's own drops against the room.
    let mut placed_on_shelf = 0;
    let mut placed_in_locker = 0;
    for result in results.read() {
        if result.key.action != UtilityActionId::PerformJob
            || result.result != ActionResult::Completed
        {
            continue;
        }
        let id = JobTicketId(result.key.target_key);
        let Some(ticket) = board.ticket(id).cloned() else {
            continue;
        };
        if ticket.domain != JobDomain::Botany
            || ticket.state != JobTicketState::Completed(result.claim)
        {
            continue;
        }
        // Not a bed job: the supply box's pickup is Botany's too, and is its
        // owner's to resolve.
        let Some(kind) = BotanyJobKind::from_id(&ticket.kind) else {
            continue;
        };
        let Some(plot_index) = state
            .plots
            .iter()
            .position(|plot| plot_ticket_id(&plot.id) == id)
        else {
            board.cancel(id);
            continue;
        };
        if !state.can_complete(plot_index, kind) {
            board.cancel(id);
            continue;
        }
        let crop = state.plots[plot_index].crop;
        let quality = state.plots[plot_index].quality();
        let hazardous = crop_hazardous(catalog.as_deref(), crop);
        // The tank may have run dry while the worker walked over.
        if kind == BotanyJobKind::FeedPlot
            && supplies
                .as_deref()
                .is_some_and(|supplies| supplies.level(Department::Botany) < FEED_DRAW)
        {
            board.cancel(id);
            continue;
        }

        let prepared_output = if kind == BotanyJobKind::ProcessHarvest {
            let Some(shelf) = spots.get(OUTPUT_SHELF_SPOT) else {
                board.cancel(id);
                continue;
            };
            let occupied = output_shelf_count(&outputs, shelf.at) + placed_on_shelf;
            let locker = locker_with_room(&lockers, &stored, placed_in_locker);
            let Some(catalog) = catalog.as_deref() else {
                board.cancel(id);
                continue;
            };
            let produce = Produce(crop, quality);
            if !catalog.iter().any(|kind| kind.id == crop) {
                board.cancel(id);
                continue;
            }
            let for_chemistry = state.plots[plot_index].for_chemistry;
            match destination(
                for_chemistry || hazardous,
                occupied < MAX_PHYSICAL_OUTPUT,
                locker.is_some(),
            ) {
                Some(Destination::Shelf) => {
                    placed_on_shelf += 1;
                    Some((produce, output_position(shelf.at, occupied), None, 1))
                }
                Some(Destination::Locker) => {
                    let (locker, at, free) = locker.expect("the locker had room");
                    let count = if for_chemistry {
                        CROP_REQUEST_YIELD.min(free)
                    } else {
                        1
                    };
                    placed_in_locker += count;
                    Some((produce, at, Some(locker), count))
                }
                None => {
                    board.cancel(id);
                    continue;
                }
            }
        } else {
            None
        };

        if board.take_completed(id, result.claim).is_err() {
            continue;
        }
        let plot_id = state.plots[plot_index].id.clone();
        if kind == BotanyJobKind::FeedPlot {
            if let Some(supplies) = supplies.as_deref_mut() {
                state.feed_from_tank(plot_index, supplies.level(Department::Botany));
                supplies.draw(Department::Botany, FEED_DRAW);
            }
        }
        // The harvest carries some of the soil's chemistry out, shared across
        // however many items it makes, to the shelf or the locker alike.
        let mut contaminant = match prepared_output {
            Some(_) => state.plots[plot_index].harvest_residue(),
            None => Solution::unbounded(),
        };
        let changed = state.complete(plot_index, kind);
        debug_assert!(changed, "the Botany plot was validated before commit");

        let output = prepared_output.map(|(produce, position, locker, count)| {
            let mut spawn_one = |commands: &mut Commands, remaining: usize| {
                let entity = crate::produce::spawn_produce(commands, produce, position);
                let share = contaminant.total_volume().as_f64() / remaining as f64;
                let dirt = contaminant.split(Units::from_f64(share));
                if !dirt.is_empty() {
                    commands
                        .entity(entity)
                        .insert(crate::produce::ProduceResidue(dirt));
                }
                entity
            };
            let entity = spawn_one(&mut commands, count);
            match locker {
                // No provenance: Service takes anything that carries it.
                Some(locker) => {
                    commands.entity(entity).insert(Stored(locker));
                    for remaining in (1..count).rev() {
                        let more = spawn_one(&mut commands, remaining);
                        commands.entity(more).insert(Stored(locker));
                    }
                    announce_locker_drop(
                        radio.as_deref_mut(),
                        members.get(result.agent).ok(),
                        catalog.as_deref(),
                        crop,
                        count,
                    );
                }
                None => {
                    commands.entity(entity).insert(BotanyProduceProvenance {
                        source_plot: plot_id.clone(),
                        hazardous,
                    });
                }
            }
            entity
        });
        super::work_trace::applied(&mut commands, result);
        completed.write(BotanyJobCompleted {
            worker: result.agent,
            plot_id,
            kind: kind.id().into(),
            risk: ticket.risk,
            output,
            hazardous,
        });
    }
}

/// Tells Chemistry there is produce waiting in the shared locker.
fn announce_locker_drop(
    radio: Option<&mut RadioLog>,
    worker: Option<&CrewMember>,
    catalog: Option<&ProduceCatalog>,
    produce: ProduceId,
    count: usize,
) {
    let (Some(radio), Some(worker), Some(kind)) = (
        radio,
        worker,
        catalog.and_then(|catalog| catalog.iter().find(|kind| kind.id == produce)),
    ) else {
        return;
    };
    radio.push(
        RadioEntry::new(
            channel_for(&worker.role),
            format!("Left {count} {} in the Shared Storage locker.", kind.name),
        )
        .speaker(&worker.name)
        .positive(),
    );
}

/// What went wrong at work. Two of the three are a botanist doing something
/// daft with the real chemistry in front of them, so what they swallow is
/// what Chemistry actually supplied: clean fertiliser is a funny story,
/// ammonia is a Medical case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotanyAccident {
    /// Processing a poisonous crop bare-handed.
    ToxicHandling,
    /// A swig from the nutrient tank, "to see what the plants see".
    TasteTest,
    /// A crop eaten straight off the plant, soil and all.
    Snack,
}

impl BotanyAccident {
    fn for_completion(kind: BotanyJobKind, hazardous: bool) -> Option<Self> {
        match kind {
            BotanyJobKind::ProcessHarvest if hazardous => Some(Self::ToxicHandling),
            BotanyJobKind::FeedPlot => Some(Self::TasteTest),
            BotanyJobKind::HarvestPlot => Some(Self::Snack),
            _ => None,
        }
    }

    fn problem(self) -> &'static str {
        match self {
            Self::ToxicHandling => BOTANY_TOXIC_EXPOSURE,
            Self::TasteTest => BOTANY_TASTE_TEST,
            Self::Snack => BOTANY_SNACK,
        }
    }
}

/// What the worker swallows, taken out of the real tank or bed. Empty for
/// handling a toxic crop, which is skin, not mouth.
fn accident_dose(
    accident: BotanyAccident,
    state: &mut BotanyWorkState,
    plot_id: &str,
    catalog: Option<&ProduceCatalog>,
    db: &ChemDb,
) -> Solution {
    let mut dose = Solution::unbounded();
    match accident {
        BotanyAccident::ToxicHandling => {}
        BotanyAccident::TasteTest => {
            let fertiliser = state.fertiliser.as_deref().unwrap_or(DEFAULT_FERTILISER);
            if let Some(id) = db.reagents.id_of(fertiliser) {
                let _ = dose.add(id, Units::whole(SWIG_UNITS));
            }
            let mut junk = state.tank_residue.split(Units::whole(SWIG_RESIDUE_UNITS));
            let _ = junk.transfer_to(&mut dose, junk.total_volume());
        }
        BotanyAccident::Snack => {
            let Some(plot) = state.plot_mut(plot_id) else {
                return dose;
            };
            if let Some(kind) =
                catalog.and_then(|catalog| catalog.iter().find(|k| k.id == plot.crop))
            {
                for (reagent, amount) in &kind.yields {
                    let _ = dose.add(*reagent, *amount);
                }
            }
            let mut soil = plot.residue.split(Units::whole(SNACK_RESIDUE_UNITS));
            let _ = soil.transfer_to(&mut dose, soil.total_volume());
        }
    }
    dose
}

/// What the station hears. `None` for a harmless swallow nobody needs to
/// know about.
fn accident_line(
    accident: BotanyAccident,
    harmful: bool,
    name: &str,
    crop: &str,
) -> Option<String> {
    Some(match (accident, harmful) {
        (BotanyAccident::ToxicHandling, _) => return None,
        (BotanyAccident::TasteTest, true) => format!(
            "{name} drank from the nutrient tank to see what the plants see. Medical's been called. Nobody else is to drink the fertiliser."
        ),
        (BotanyAccident::TasteTest, false) => format!(
            "{name} tried the fertiliser. Reports it's fine, actually. Nobody else is to try the fertiliser."
        ),
        (BotanyAccident::Snack, true) => format!(
            "{name} ate a {crop} straight off the plant. Medical's on the way. Please stop eating the crops."
        ),
        (BotanyAccident::Snack, false) => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_botany_workplace_risk(
    time: Res<Time>,
    stability: Res<crate::instability::StationStability>,
    db: Option<Res<ChemDb>>,
    catalog: Option<Res<ProduceCatalog>>,
    mut radio: Option<ResMut<RadioLog>>,
    mut completions: MessageReader<BotanyJobCompleted>,
    mut created: MessageWriter<IncidentCreated>,
    mut state: ResMut<BotanyWorkState>,
    mut problems: ResMut<DepartmentProblemDirector>,
    mut incidents: ResMut<IncidentLedger>,
    mut workers: ParamSet<(
        Query<(&CrewMember, &Transform)>,
        Query<(
            &mut crate::body::Body,
            Option<&mut crate::body::Bloodstream>,
        )>,
    )>,
) {
    problems.ensure_policy(BOTANY_PROBLEM_POLICY);

    struct PreparedBotanyProblem {
        candidate: DepartmentProblemCandidate,
        accident: BotanyAccident,
        location: Vec3,
        plot_id: String,
        name: String,
    }

    let mut candidates = Vec::new();
    {
        let workers = workers.p0();
        for completion in completions.read() {
            let Some(accident) = BotanyJobKind::from_id(&completion.kind)
                .and_then(|kind| BotanyAccident::for_completion(kind, completion.hazardous))
            else {
                continue;
            };
            let Some(plot) = state.plot(&completion.plot_id) else {
                continue;
            };
            // Processing a poisonous crop, which has just left the bed fallow.
            if accident == BotanyAccident::ToxicHandling && plot.state != BotanyPlotState::Fallow {
                continue;
            }
            let Ok((member, transform)) = workers.get(completion.worker) else {
                continue;
            };
            candidates.push(PreparedBotanyProblem {
                candidate: DepartmentProblemCandidate::new(
                    accident.problem(),
                    JobDomain::Botany,
                    IncidentKind::Poisoning,
                    completion.worker,
                    completion.risk,
                    stable_text_key(&format!("{}:{}", member.name, completion.plot_id)),
                ),
                accident,
                location: transform.translation,
                plot_id: completion.plot_id.clone(),
                name: member.name.clone(),
            });
        }
    }
    candidates.sort_by(|left, right| left.candidate.deterministic_cmp(&right.candidate));

    let mut workers = workers.p1();
    for prepared in candidates {
        let subject = prepared.candidate.subject;
        let accident = prepared.accident;
        if accident == BotanyAccident::ToxicHandling
            && !state
                .plot(&prepared.plot_id)
                .is_some_and(|plot| plot.state == BotanyPlotState::Fallow)
        {
            continue;
        }
        if accident != BotanyAccident::ToxicHandling && db.is_none() {
            continue;
        }
        let Ok((mut body, mut blood)) = workers.get_mut(subject) else {
            continue;
        };
        let ProblemPermitDecision::Permit(permit) = problems.request_permit(
            prepared.candidate,
            &stability,
            &incidents,
            time.elapsed_secs(),
        ) else {
            continue;
        };

        // Swallowed whatever it was, and only now do we find out what it does.
        let harmful = match db.as_deref() {
            Some(db) if accident != BotanyAccident::ToxicHandling => {
                let mut dose = accident_dose(
                    accident,
                    &mut state,
                    &prepared.plot_id,
                    catalog.as_deref(),
                    db,
                );
                let harmful = crate::chem_world::assess_exposure(
                    &dose,
                    chem_sim::Route::Ingested,
                    &body,
                    &blood.as_deref().cloned().unwrap_or_default(),
                    db,
                )
                .harmful;
                if let Some(blood) = blood.as_deref_mut() {
                    let _ = blood
                        .0
                        .receive(&mut dose, chem_sim::Route::Ingested, &mut body.0, db);
                }
                harmful
            }
            _ => true,
        };
        let crop = state
            .plot(&prepared.plot_id)
            .map(|plot| crop_name(catalog.as_deref(), plot.crop))
            .unwrap_or_else(|| "crop".into());
        if let (Some(line), Some(radio)) = (
            accident_line(accident, harmful, &prepared.name, &crop),
            radio.as_deref_mut(),
        ) {
            let entry = RadioEntry::new(channel_for("Botany"), line).speaker("Botany Desk");
            radio.push(if harmful { entry.negative() } else { entry });
        }
        if !harmful {
            // A funny story, not a casualty: nothing for Medical to do.
            problems.abort(permit);
            continue;
        }

        let snapshot = permit.stability();
        let severity = botany_exposure_severity_from_snapshot(snapshot);
        let Ok(id) = incidents.create(
            IncidentKind::Poisoning,
            JobDomain::Botany,
            subject,
            None,
            prepared.location,
            severity,
            time.elapsed_secs(),
        ) else {
            problems.abort(permit);
            continue;
        };

        let previously_collapsed = body.0.collapsed;
        body.0.apply(chem_sim::Damage::of(
            chem_sim::DamageKind::Toxin,
            botany_exposure_damage_from_snapshot(snapshot),
        ));
        if let Some(blood) = blood {
            blood
                .0
                .reconcile_collapse(&mut body.0, previously_collapsed);
        }
        if accident == BotanyAccident::ToxicHandling {
            state
                .plot_mut(&prepared.plot_id)
                .expect("the Botany plot was rechecked above")
                .state = BotanyPlotState::Quarantined;
        }
        problems.commit(permit);
        created.write(IncidentCreated {
            id,
            kind: IncidentKind::Poisoning,
            department: JobDomain::Botany,
            subject,
            location: prepared.location,
            severity,
        });
    }
}

fn botany_exposure_severity_from_snapshot(snapshot: ProblemStabilitySnapshot) -> Normalized {
    botany_exposure_severity_from_health(snapshot.health())
}

fn botany_exposure_severity_from_health(health: f32) -> Normalized {
    let deterioration = 1.0 - health;
    Normalized::new(0.30 + deterioration * 0.30)
        .expect("the clamped Botany exposure severity is normalized")
}

fn botany_exposure_damage_from_snapshot(snapshot: ProblemStabilitySnapshot) -> chem_sim::Units {
    botany_exposure_damage_from_health(snapshot.health())
}

fn botany_exposure_damage_from_health(health: f32) -> chem_sim::Units {
    let deterioration = 1.0 - health;
    chem_sim::Units::whole(15 + (deterioration * 13.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::body::{Bloodstream, Body};
    use crate::crew::{CrewPosts, CrewRoute, ErrandResolved};
    use crate::utility_ai::{
        begin_reference_actions, consume_utility_arrivals, perform_reference_actions,
        resolve_reference_actions, select_reference_actions, tick_current_actions, LocomotionOwner,
        NpcActivity, ReservationBook, UtilityControlBundle, UtilityDecisionLog,
    };

    #[derive(Resource, Default)]
    struct CompletionLog(Vec<BotanyJobCompleted>);

    fn record_completions(
        mut messages: MessageReader<BotanyJobCompleted>,
        mut log: ResMut<CompletionLog>,
    ) {
        log.0.extend(messages.read().cloned());
    }

    fn insert_test_spots(app: &mut App) {
        for (index, id) in BOTANY_SPOTS.into_iter().enumerate() {
            app.world_mut().resource_mut::<UtilitySpots>().insert(
                id,
                // Kept inside the same few metres of real floor as ever.
                Vec3::new(-4.0 + index as f32 * 0.8, 0.0, 0.0),
                1,
            );
        }
    }

    fn spawn_shared_locker(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                MachineSpotId(super::super::aid::SHARED_LOCKER_ID.into()),
                Transform::from_xyz(6.0, 0.0, 6.0),
            ))
            .id()
    }

    fn produce_catalog() -> ProduceCatalog {
        let config: crate::produce::ProduceConfig =
            ron::from_str(include_str!("../../assets/data/station.produce.ron"))
                .expect("produce data should parse");
        let chemistry = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data should parse");
        ProduceCatalog::from_config(&config, &chemistry.reagents)
    }

    #[test]
    fn authored_botany_cast_has_distinct_tiers_and_qualifications() {
        BOTANY_ROSTER.validate().unwrap();
        let ivy = botany_profile("Botanist Ivy").unwrap();
        let vale = botany_profile(BOTANY_SECOND_CORE).unwrap();
        let chen = botany_profile(BOTANY_SUPPORT[0]).unwrap();
        let mbatha = botany_profile(BOTANY_SUPPORT[1]).unwrap();

        assert_eq!(ivy.narrative_tier, NarrativeTier::Core);
        assert_eq!(vale.narrative_tier, NarrativeTier::Core);
        assert_eq!(chen.narrative_tier, NarrativeTier::Support);
        assert_eq!(mbatha.narrative_tier, NarrativeTier::Support);
        assert!(ivy.can_do(&JobCapability::new(PROCESS_CAPABILITY)));
        assert!(!ivy.can_do(&JobCapability::new(IRRIGATE_CAPABILITY)));
        assert!(chen.can_do(&JobCapability::new(TEND_CAPABILITY)));
        assert!(!chen.can_do(&JobCapability::new(PROCESS_CAPABILITY)));
        assert!(mbatha.can_do(&JobCapability::new(IRRIGATE_CAPABILITY)));
        assert!(mbatha.can_do(&JobCapability::new(PROCESS_CAPABILITY)));
        // The roster listing the capability is not enough: the profile is what
        // the aid ticket is matched against, and it used to drop it.
        let assess =
            JobCapability::new(super::super::aid::assessment_capability(JobDomain::Botany));
        assert!(ivy.can_do(&assess) && vale.can_do(&assess));
        assert!(!chen.can_do(&assess));
    }

    #[test]
    fn only_the_four_authored_botany_workers_migrate() {
        let mut app = App::new();
        app.add_systems(Update, (activate_botany_production, ApplyDeferred).chain());
        for (name, role) in [
            ("Botanist Ivy", "Service"),
            (BOTANY_SECOND_CORE, "Botany"),
            (BOTANY_SUPPORT[0], "Botany"),
            (BOTANY_SUPPORT[1], "Botany"),
            ("Chef Dubois", "Service"),
        ] {
            app.world_mut().spawn((
                CrewMember {
                    name: name.into(),
                    role: role.into(),
                },
                Ambient::new(5.0),
                CrewRoute::standing(),
            ));
        }

        app.update();

        let world = app.world_mut();
        let mut migrated = world.query_filtered::<&CrewMember, With<UtilityAgent>>();
        let names: HashSet<_> = migrated
            .iter(world)
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names.len(), 4);
        assert!(!names.contains("Chef Dubois"));
        assert!(BOTANY_CORE.into_iter().all(|name| names.contains(name)));
        assert!(BOTANY_SUPPORT.into_iter().all(|name| names.contains(name)));
    }

    fn publishing_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<BotanyWorkState>()
            .init_resource::<UtilitySpots>()
            .init_resource::<JobBoard>()
            .insert_resource(produce_catalog())
            .add_systems(Update, publish_botany_tickets);
        insert_test_spots(&mut app);
        app
    }

    fn set_every_bed(app: &mut App, change: impl Fn(&mut BotanyPlot)) {
        let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
        for plot in &mut state.plots {
            change(plot);
        }
    }

    #[test]
    fn ticket_generation_is_bounded_to_one_ticket_per_named_plot() {
        let mut app = publishing_app();
        set_every_bed(&mut app, |plot| plot.water = 0.0);

        for _ in 0..20 {
            app.update();
        }

        assert_eq!(app.world().resource::<JobBoard>().len(), BEDS.len());
        assert!(app
            .world()
            .resource::<JobBoard>()
            .iter()
            .all(|ticket| ticket.domain == JobDomain::Botany));
    }

    #[test]
    fn a_job_advances_only_its_named_plot_through_the_real_lifecycle() {
        let mut state = BotanyWorkState::default();
        let target = state
            .plots
            .iter()
            .position(|plot| plot.id == BEDS[0].0)
            .unwrap();
        let untouched = state.plot(BEDS[1].0).unwrap().clone();
        state.plots[target].water = 0.1;

        assert!(state.complete(target, BotanyJobKind::IrrigatePlot));
        assert_eq!(state.plots[target].water, 1.0);
        assert_eq!(state.plot(&untouched.id), Some(&untouched));
        assert!(
            !state.complete(target, BotanyJobKind::HarvestPlot),
            "not ripe"
        );

        state.plots[target].state = BotanyPlotState::Ripe;
        for kind in [BotanyJobKind::HarvestPlot, BotanyJobKind::ProcessHarvest] {
            assert!(state.complete(target, kind));
        }
        assert_eq!(state.plots[target].state, BotanyPlotState::Fallow);
        assert_eq!(state.plots[target].harvests_completed, 1);
        assert_eq!(state.completed_batches, 1);
        assert!(state.work_for(&state.plots[target]).is_none(), "resting");
    }

    #[test]
    fn a_watered_bed_ripens_on_its_own_and_a_dry_one_stalls() {
        let mut watered = BotanyPlot::planted("a", ProduceId(0), 0.0, 1.0, 1.0);
        let mut dry = BotanyPlot::planted("b", ProduceId(0), 0.0, 0.0, 1.0);
        let mut starved = BotanyPlot::planted("c", ProduceId(0), 0.0, 1.0, 0.0);
        let ripen = 1.0 / GROWTH_PER_SECOND;
        for _ in 0..(ripen / STEP_SECONDS) as usize + 1 {
            // Topped up, as a worker would, so only growth is under test.
            watered.water = 1.0;
            for plot in [&mut watered, &mut dry, &mut starved] {
                plot.step(STEP_SECONDS);
            }
        }
        assert_eq!(watered.state, BotanyPlotState::Ripe);
        assert_eq!(dry.growth, 0.0, "a dry bed does not grow");
        assert_eq!(starved.growth, 0.0, "a starved bed does not grow");
        assert!(watered.nutrient < 1.0, "growing uses nutrients up");
    }

    #[test]
    fn a_harvested_bed_rests_then_replants_its_crop() {
        let mut state = BotanyWorkState::default();
        state.plots[0].state = BotanyPlotState::Harvested;
        assert!(state.complete(0, BotanyJobKind::ProcessHarvest));
        let crop = state.plots[0].crop;
        let mut elapsed = 0.0;
        while state.plots[0].state == BotanyPlotState::Fallow {
            state.step(STEP_SECONDS, &mut || 1.0, |_| true);
            elapsed += STEP_SECONDS;
            assert!(elapsed <= REGROW_SECONDS, "a resting bed never came back");
        }
        assert_eq!(state.plots[0].state, BotanyPlotState::Growing);
        assert!(state.plots[0].growth < 0.1, "replanted, not resumed");
        assert_eq!(state.plots[0].crop, crop);
    }

    /// Six beds in the same state must be six claimable jobs.
    ///
    /// The reservation key used to be `utility.spot.{kind.spot()}`, and the
    /// spots are authored at capacity 1, so plots that had converged on the
    /// same stage collided on one key — 171 `ReservationUnavailable` failures
    /// in ninety seconds of live play.
    ///
    /// Falsifies the per-plot key: key it on the shared shelf spot and only
    /// one processing ticket is claimable.
    #[test]
    fn six_beds_in_the_same_state_are_all_claimable() {
        let mut app = publishing_app();
        app.init_resource::<ReservationBook>();
        set_every_bed(&mut app, |plot| plot.water = 0.0);
        app.update();

        let tickets: Vec<_> = app
            .world()
            .resource::<JobBoard>()
            .iter()
            .filter(|ticket| ticket.domain == JobDomain::Botany)
            .map(|ticket| (ticket.reservation.clone(), ticket.reservation_capacity))
            .collect();
        assert_eq!(tickets.len(), BEDS.len(), "one ticket per bed: {tickets:?}");

        // The kernel's occupancy filter is `claims_on(key) < capacity`, so what
        // matters is that holding one claim never blocks the others.
        let mut book = ReservationBook::default();
        let mut startable = 0;
        for (index, (key, capacity)) in tickets.iter().enumerate() {
            if book.claims_on(key) < (*capacity).max(1) {
                startable += 1;
                let owner = super::super::ReservationOwner {
                    agent: Entity::from_raw_u32(index as u32 + 1).expect("a valid test entity"),
                    action_instance: 1,
                };
                let _ = book.reserve(key.clone(), *capacity, owner);
            }
        }
        assert_eq!(
            startable,
            BEDS.len(),
            "only {startable} beds were workable at once"
        );
    }

    /// A bed keeps growing while its ticket waits, so an unclaimed ticket for
    /// work it no longer needs must give way. Otherwise a stale "water it"
    /// sits on the board and a ripe bed is never harvested.
    #[test]
    fn an_unclaimed_ticket_for_outgrown_work_is_replaced() {
        let mut app = publishing_app();
        set_every_bed(&mut app, |plot| plot.water = 0.0);
        app.update();
        app.world_mut().resource_mut::<BotanyWorkState>().plots[0].state = BotanyPlotState::Ripe;
        app.update();
        let ticket = app
            .world()
            .resource::<JobBoard>()
            .ticket(plot_ticket_id(BEDS[0].0))
            .cloned()
            .unwrap();
        assert_eq!(ticket.kind, BotanyJobKind::HarvestPlot.id());
    }

    #[test]
    fn hazard_is_read_off_the_crop_chemistry() {
        let catalog = produce_catalog();
        assert!(catalog.get(ProduceId(12)).hazardous, "Destroying Angel");
        assert!(!catalog.get(ProduceId(3)).hazardous, "corn");
        for (bed, crop) in BEDS {
            assert!(!catalog.get(crop).hazardous, "{bed} grows food for Service");
        }
    }

    /// Botany's supply level is its nutrient tank: feeding a bed takes from
    /// it, and an empty tank feeds nobody.
    fn feeding_app(tank: f32) -> App {
        let mut app = publishing_app();
        let mut supplies = super::super::supply::DepartmentSupplies::default();
        supplies.draw(Department::Botany, 1.0 - tank);
        app.insert_resource(supplies);
        set_every_bed(&mut app, |plot| {
            plot.water = 1.0;
            plot.nutrient = 1.0;
        });
        app.world_mut().resource_mut::<BotanyWorkState>().plots[0].nutrient = 0.0;
        app.update();
        app
    }

    #[test]
    fn a_starved_bed_is_fed_from_the_botany_tank() {
        let app = feeding_app(1.0);
        let board = app.world().resource::<JobBoard>();
        assert_eq!(
            board
                .ticket(plot_ticket_id(BEDS[0].0))
                .map(|t| t.kind.as_str()),
            Some(BotanyJobKind::FeedPlot.id())
        );
    }

    #[test]
    fn an_empty_tank_feeds_nobody() {
        let app = feeding_app(FEED_DRAW / 2.0);
        assert!(app.world().resource::<JobBoard>().is_empty());
    }

    #[test]
    fn four_workers_advance_named_plots_into_bounded_physical_produce() {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        app.init_resource::<Time>()
            .init_resource::<CrewPosts>()
            .init_resource::<crate::crew::Departments>()
            .init_resource::<ReservationBook>()
            .init_resource::<UtilityDecisionLog>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<CompletionLog>()
            .init_resource::<BotanyWorkState>()
            .insert_resource(produce_catalog())
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<ErrandResolved>()
            .add_message::<UtilityActionResolved>()
            .add_message::<BotanyJobCompleted>()
            .add_systems(
                Update,
                (
                    tick_current_actions,
                    publish_botany_tickets,
                    select_reference_actions,
                    ApplyDeferred,
                    begin_reference_actions,
                    ApplyDeferred,
                    crate::crew::run_errands,
                    consume_utility_arrivals,
                    perform_reference_actions,
                    resolve_reference_actions,
                    apply_botany_job_results,
                    ApplyDeferred,
                    record_completions,
                )
                    .chain(),
            );
        insert_test_spots(&mut app);
        let locker = spawn_shared_locker(&mut app);
        {
            let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
            for plot in &mut state.plots {
                plot.state = BotanyPlotState::Ripe;
                plot.water = 1.0;
                plot.nutrient = 1.0;
            }
            // Destroying Angel: poisonous, so it goes to Chemistry.
            state.plots[0].crop = ProduceId(12);
        }

        let mut worker_entities = Vec::new();
        for (index, name) in BOTANY_CORE.into_iter().chain(BOTANY_SUPPORT).enumerate() {
            let worker = app
                .world_mut()
                .spawn((
                    CrewMember {
                        name: name.into(),
                        role: "Botany".into(),
                    },
                    Transform::from_xyz(-3.0 + index as f32 * 2.0, crate::crew::BODY_OFFSET, -2.0),
                    Body::default(),
                    Bloodstream::default(),
                    CrewRoute::standing(),
                    UtilityControlBundle::new(UtilityAgent::new(200 + index as u64, 0)),
                    botany_profile(name).unwrap(),
                ))
                .id();
            worker_entities.push(worker);
        }

        let mut largest_board = 0;
        for _ in 0..6_000 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            largest_board = largest_board.max(app.world().resource::<JobBoard>().len());
            let state = app.world().resource::<BotanyWorkState>();
            if state.completed_batches == state.plots.len() as u32
                && app.world().resource::<JobBoard>().is_empty()
            {
                break;
            }
        }

        let state = app.world().resource::<BotanyWorkState>();
        assert_eq!(state.completed_batches, state.plots.len() as u32);
        // Each plot has produced, and is now resting rather than retired. This
        // used to assert `== MAX_HARVESTS_PER_PLOT`, which pinned the very
        // exhaustion that ended Botany's day at 25 seconds; what actually
        // matters is that the shift converges without the board running away,
        // which the `largest_board` and emptiness assertions below still check.
        assert!(state.plots.iter().all(|plot| plot.harvests_completed >= 1));
        assert!(
            state
                .plots
                .iter()
                .all(|plot| plot.state == BotanyPlotState::Fallow),
            "a processed bed must be resting, so it can come back"
        );
        assert!(largest_board <= state.plots.len());
        assert!(app.world().resource::<JobBoard>().is_empty());
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            0
        );

        let plot_count = state.plots.len();
        let completed_batches = state.completed_batches;
        assert_eq!(completed_batches, plot_count as u32);
        let world = app.world_mut();
        let mut output_query = world.query::<(
            &crate::produce::Produce,
            Option<&BotanyProduceProvenance>,
            Option<&Stored>,
        )>();
        let outputs: Vec<_> = output_query
            .iter(world)
            .map(|(produce, provenance, stored)| {
                (
                    produce.0,
                    provenance.cloned(),
                    stored.map(|stored| stored.0),
                )
            })
            .collect();
        assert_eq!(outputs.len(), plot_count);
        // Destroying Angel goes to Chemistry, never onto Service's shelf.
        assert!(outputs.iter().any(|(produce, provenance, stored)| {
            *produce == ProduceId(12) && provenance.is_none() && *stored == Some(locker)
        }));
        let on_shelf = outputs
            .iter()
            .filter(|(_, provenance, _)| provenance.is_some())
            .count();
        // Five food crops for a four-item shelf: the surplus went to the locker.
        assert_eq!(on_shelf, MAX_PHYSICAL_OUTPUT.min(plot_count - 1));
        let in_locker = outputs
            .iter()
            .filter(|(_, _, stored)| *stored == Some(locker))
            .count();
        assert_eq!(on_shelf + in_locker, plot_count);
        assert!(outputs
            .iter()
            .all(|(_, provenance, _)| provenance.as_ref().is_none_or(|p| !p.hazardous)));

        let completions = &world.resource::<CompletionLog>().0;
        let workers: HashSet<_> = completions.iter().map(|event| event.worker).collect();
        assert_eq!(
            workers.len(),
            4,
            "Botany did not distribute work across all four residents: {completions:?}"
        );
        let mut workers_query = world.query::<(
            &ControlOwner,
            &LocomotionOwner,
            &NpcActivity,
            &NpcJobProfile,
        )>();
        assert!(workers_query
            .iter(world)
            .all(|(owner, locomotion, _, profile)| {
                *owner == ControlOwner::UtilityAction
                    && *locomotion == LocomotionOwner::None
                    && profile.primary == JobDomain::Botany
            }));
        assert_eq!(worker_entities.len(), 4);
    }

    #[test]
    fn a_harvest_goes_where_there_is_room() {
        use Destination::{Locker, Shelf};
        // (to_chemistry, shelf_free, locker_free) -> where it goes
        for (case, expected) in [
            ((false, true, true), Some(Shelf)),
            ((false, true, false), Some(Shelf)),
            ((false, false, true), Some(Locker)),
            ((false, false, false), None),
            ((true, true, true), Some(Locker)),
            ((true, true, false), None),
            ((true, false, true), Some(Locker)),
        ] {
            assert_eq!(destination(case.0, case.1, case.2), expected, "{case:?}");
        }
    }

    /// One plot waiting to be processed, a full shelf, and a locker holding
    /// `in_locker` produce. Returns whether a process ticket went up.
    fn process_ticket_with(in_locker: usize) -> bool {
        let mut app = publishing_app();
        set_every_bed(&mut app, |plot| plot.state = BotanyPlotState::Fallow);
        app.world_mut().resource_mut::<BotanyWorkState>().plots[0].state =
            BotanyPlotState::Harvested;
        let shelf = app
            .world()
            .resource::<UtilitySpots>()
            .get(OUTPUT_SHELF_SPOT)
            .unwrap()
            .at;
        for _ in 0..MAX_PHYSICAL_OUTPUT {
            app.world_mut().spawn((
                Transform::from_translation(shelf),
                BotanyProduceProvenance {
                    source_plot: BEDS[1].0.into(),
                    hazardous: false,
                },
            ));
        }
        let locker = spawn_shared_locker(&mut app);
        for _ in 0..in_locker {
            app.world_mut()
                .spawn((Produce(ProduceId(0), CropQuality::Good), Stored(locker)));
        }
        app.update();
        let published = app
            .world()
            .resource::<JobBoard>()
            .iter()
            .any(|ticket| ticket.kind == BotanyJobKind::ProcessHarvest.id());
        published
    }

    /// The deadlock: four items Service won't or can't take used to stop
    /// processing for good.
    #[test]
    fn a_full_shelf_sends_surplus_to_the_locker() {
        assert!(process_ticket_with(0));
    }

    #[test]
    fn a_full_shelf_and_locker_hold_the_harvest() {
        assert!(!process_ticket_with(BOTANY_LOCKER_SHARE));
    }

    fn db() -> ChemDb {
        ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    fn quiet() -> impl FnMut() -> f64 {
        || 1.0
    }

    #[test]
    fn a_bed_falls_ill_more_often_when_stressed() {
        assert!(outbreak(false, 0.0));
        assert!(!outbreak(false, OUTBREAK_CHANCE));
        assert!(outbreak(true, OUTBREAK_CHANCE));
        assert!(!outbreak(true, OUTBREAK_CHANCE * STRESSED_OUTBREAK_SCALE));
    }

    #[test]
    fn no_more_than_two_beds_are_in_trouble_at_once() {
        let mut state = BotanyWorkState::default();
        state.step(STEP_SECONDS, &mut || 0.0, |_| true);
        let troubled = state
            .plots
            .iter()
            .filter(|plot| plot.trouble() > 0.0)
            .count();
        assert_eq!(troubled, MAX_OUTBREAKS);
    }

    /// The real event is a worker noticing. Nobody asks Chemistry for
    /// anything until someone has looked at the bed.
    #[test]
    fn an_outbreak_waits_for_inspection_before_anyone_asks() {
        let mut state = BotanyWorkState::default();
        state.plots[0].pests = TROUBLE_NOTICED / 2.0;
        assert_ne!(
            state.work_for(&state.plots[0]),
            Some(BotanyJobKind::InspectPlot)
        );
        state.plots[0].pests = TROUBLE_NOTICED;
        assert_eq!(
            state.work_for(&state.plots[0]),
            Some(BotanyJobKind::InspectPlot)
        );
        assert_eq!(state.plots[0].awaiting, None);

        assert!(state.complete(0, BotanyJobKind::InspectPlot));
        assert_eq!(state.plots[0].awaiting, Some(Remedy::Pesticide));
        assert_ne!(
            state.work_for(&state.plots[0]),
            Some(BotanyJobKind::InspectPlot)
        );

        state.plots[1].blight = TROUBLE_NOTICED;
        assert!(state.complete(1, BotanyJobKind::InspectPlot));
        assert_eq!(state.plots[1].awaiting, Some(Remedy::Sterilant));
    }

    #[test]
    fn a_noticed_outbreak_stops_the_crop_growing() {
        let mut plot = BotanyPlot::planted("a", ProduceId(0), 0.5, 1.0, 1.0);
        plot.pests = TROUBLE_NOTICED;
        plot.step(STEP_SECONDS);
        assert_eq!(plot.growth, 0.5);
    }

    /// Engineering jury-rigs a fault nobody answers; a bed nobody treats is
    /// lost. Either way the station moves on without the chemist.
    #[test]
    fn an_unanswered_outbreak_ruins_the_crop() {
        let mut state = BotanyWorkState::default();
        state.plots[2].pests = TROUBLE_NOTICED;
        state.plots[2].awaiting = Some(Remedy::Pesticide);
        let mut lost = Vec::new();
        let mut elapsed = 0.0;
        while lost.is_empty() {
            lost = state.step(STEP_SECONDS, &mut quiet(), |_| true);
            lost.retain(|event| matches!(event, BedEvent::Lost(_)));
            elapsed += STEP_SECONDS;
            assert!(elapsed < 1.0 / TROUBLE_PER_SECOND, "never lost");
        }
        assert!(
            elapsed > super::super::remedies::PATIENCE,
            "lost before the botanist could have been answered"
        );
        assert_eq!(lost, vec![BedEvent::Lost(2)]);
        let plot = &state.plots[2];
        assert_eq!(plot.state, BotanyPlotState::Fallow);
        assert_eq!((plot.trouble(), plot.awaiting), (0.0, None));
    }

    fn receiving_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<BotanyWorkState>()
            .init_resource::<BotanyAsks>()
            .add_message::<DeliveryReceipt>()
            .add_systems(Update, receive_botany_remedies);
        let mut supplies = super::super::supply::DepartmentSupplies::default();
        supplies.draw(Department::Botany, 0.9);
        app.insert_resource(supplies);
        let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
        state.plots[0].pests = 0.5;
        state.plots[0].awaiting = Some(Remedy::Pesticide);
        app
    }

    fn hand_over(app: &mut App, key: &str, reagent: &str, units: i32) {
        let accepted = {
            let db = app.world().resource::<ChemDb>();
            let mut solution = chem_sim::Solution::unbounded();
            let _ = solution.add(
                db.reagents.id_of(reagent).unwrap(),
                chem_sim::Units::whole(units),
            );
            solution
        };
        app.world_mut().write_message(DeliveryReceipt {
            id: 1,
            recipient: "Agronomist Vale".into(),
            supplier: None,
            accepted,
            claimed_label: String::new(),
            request: format!("{REQUEST}{key}"),
            report: None,
        });
        app.update();
    }

    fn tank(app: &App) -> f32 {
        app.world()
            .resource::<super::super::supply::DepartmentSupplies>()
            .level(Department::Botany)
    }

    #[test]
    fn only_a_poison_clears_pests() {
        let mut app = receiving_app();
        hand_over(&mut app, BEDS[0].0, "water", 10);
        assert_eq!(
            app.world().resource::<BotanyWorkState>().plots[0].awaiting,
            Some(Remedy::Pesticide)
        );
        hand_over(&mut app, BEDS[0].0, "sulfur", 10);
        let plot = &app.world().resource::<BotanyWorkState>().plots[0];
        assert_eq!((plot.pests, plot.awaiting), (0.0, None));
    }

    #[test]
    fn fertiliser_refills_the_tank_and_water_does_not() {
        let mut app = receiving_app();
        let before = tank(&app);
        hand_over(&mut app, TANK, "water", 20);
        assert_eq!(tank(&app), before);
        hand_over(&mut app, TANK, "ammonia", 10);
        assert!(
            (tank(&app) - (before + 10.0 * super::super::supply::STOCK_PER_UNIT)).abs() < 1e-4
        );
    }

    /// The counter grades a delivery by the same rule the bed is treated by,
    /// or a botanist could thank the chemist and then refuse it.
    fn residue_of(app: &App, plot: usize, key: &str) -> Units {
        let db = app.world().resource::<ChemDb>();
        app.world().resource::<BotanyWorkState>().plots[plot]
            .residue
            .volume_of(db.reagents.id_of(key).unwrap())
    }

    /// What a treatment does not spend on the trouble stays in the soil, and
    /// the next harvest for Service carries some of it into the kitchen.
    #[test]
    fn excess_pesticide_lingers_and_rides_the_next_harvest() {
        let mut app = receiving_app();
        hand_over(&mut app, BEDS[0].0, "sulfur", 30);
        assert_eq!(residue_of(&app, 0, "sulfur"), Units::whole(20));
        let carried = app.world_mut().resource_mut::<BotanyWorkState>().plots[0].harvest_residue();
        assert_eq!(carried.total_volume(), Units::whole(RESIDUE_PER_HARVEST));
        assert_eq!(
            residue_of(&app, 0, "sulfur"),
            Units::whole(10),
            "the rest waits"
        );
    }

    #[test]
    fn a_systemic_poison_is_never_spent_on_the_pests() {
        let mut app = receiving_app();
        hand_over(&mut app, BEDS[0].0, "amanitin", 10);
        assert_eq!(
            app.world().resource::<BotanyWorkState>().plots[0].awaiting,
            None,
            "it killed them"
        );
        assert_eq!(
            residue_of(&app, 0, "amanitin"),
            Units::whole(10),
            "and stayed"
        );
    }

    #[test]
    fn a_tainted_fertiliser_spreads_to_the_beds_it_feeds() {
        let mut app = receiving_app();
        let accepted = {
            let db = app.world().resource::<ChemDb>();
            let mut solution = Solution::unbounded();
            let _ = solution.add(db.reagents.id_of("ammonia").unwrap(), Units::whole(10));
            let _ = solution.add(db.reagents.id_of("amanitin").unwrap(), Units::whole(5));
            solution
        };
        app.world_mut().write_message(DeliveryReceipt {
            id: 2,
            recipient: "Agronomist Vale".into(),
            supplier: None,
            accepted,
            claimed_label: String::new(),
            request: format!("{REQUEST}{TANK}"),
            report: None,
        });
        app.update();
        let level = tank(&app);
        let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
        assert_eq!(state.tank_residue.total_volume(), Units::whole(5));
        state.feed_from_tank(3, level);
        let fed = state.plots[3].residue.total_volume();
        assert!(fed.is_positive(), "the feed carried none of it");
        assert_eq!(fed + state.tank_residue.total_volume(), Units::whole(5));
    }

    #[test]
    fn a_clean_bed_harvests_clean() {
        let mut state = BotanyWorkState::default();
        assert!(state.plots[0].harvest_residue().is_empty());
    }

    #[test]
    fn a_crop_request_takes_the_next_replant_and_returns_to_its_own_crop_after() {
        let mut state = BotanyWorkState::default();
        assert!(state.request_crop(ProduceId(12)));
        state.plots[4].state = BotanyPlotState::Harvested;
        assert!(state.complete(4, BotanyJobKind::ProcessHarvest));
        let mut events = Vec::new();
        while state.plots[4].state == BotanyPlotState::Fallow {
            events.extend(state.step(STEP_SECONDS, &mut quiet(), |_| true));
        }
        assert_eq!(events, vec![BedEvent::Planted(4)]);
        assert_eq!(state.plots[4].crop, ProduceId(12));
        assert!(state.plots[4].for_chemistry);
        assert!(state.requests.is_empty());

        // Harvested for Chemistry, it goes back to growing for Service.
        state.plots[4].state = BotanyPlotState::Harvested;
        assert!(state.complete(4, BotanyJobKind::ProcessHarvest));
        while state.plots[4].state == BotanyPlotState::Fallow {
            state.step(STEP_SECONDS, &mut quiet(), |_| true);
        }
        assert_eq!(state.plots[4].crop, BEDS[4].1);
        assert!(!state.plots[4].for_chemistry);
    }

    #[test]
    fn crop_requests_are_capped_so_service_keeps_most_beds() {
        let mut state = BotanyWorkState::default();
        for _ in 0..MAX_CROP_REQUESTS {
            assert!(state.request_crop(ProduceId(1)));
        }
        assert!(!state.request_crop(ProduceId(1)));
        // One planted still counts against the cap.
        state.requests.remove(0);
        state.plots[0].for_chemistry = true;
        assert!(!state.can_take_request());
    }

    /// A Chemistry bed's whole harvest lands in the locker, never on the
    /// Service shelf, even with the shelf empty.
    #[test]
    fn a_chemistry_bed_harvests_into_the_locker() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<BotanyWorkState>()
            .insert_resource(produce_catalog())
            .add_message::<UtilityActionResolved>()
            .add_message::<BotanyJobCompleted>()
            .add_systems(Update, (apply_botany_job_results, ApplyDeferred).chain());
        insert_test_spots(&mut app);
        let locker = spawn_shared_locker(&mut app);
        {
            let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
            state.plots[0].state = BotanyPlotState::Harvested;
            state.plots[0].for_chemistry = true;
            // Grown on a well-stocked Botany.
            state.plots[0].stocked = 9.0;
            state.plots[0].stocked_steps = 10;
            // Leftover pesticide in the soil, which used to stay there when
            // the harvest went to Chemistry.
            let sulfur = db().reagents.id_of("sulfur").unwrap();
            let _ = state.plots[0].residue.add(sulfur, Units::whole(9));
        }
        let worker = app.world_mut().spawn_empty().id();
        let id = plot_ticket_id(BEDS[0].0);
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        {
            let mut board = app.world_mut().resource_mut::<JobBoard>();
            board
                .publish(JobTicket {
                    id,
                    domain: JobDomain::Botany,
                    kind: BotanyJobKind::ProcessHarvest.id().into(),
                    target: ActionTarget::Point(Vec3::ZERO),
                    subject: None,
                    reservation: ReservationKey("test".into()),
                    reservation_capacity: 1,
                    bucket: UtilityBucket::Routine,
                    urgency: Normalized::new(1.0).unwrap(),
                    required_capability: JobCapability::new(PROCESS_CAPABILITY),
                    created_at: 0.0,
                    deadline: None,
                    risk: Normalized::new(0.0).unwrap(),
                    perform_seconds: 1.0,
                    state: JobTicketState::Completed(claim),
                })
                .unwrap();
        }
        app.world_mut().write_message(UtilityActionResolved {
            agent: worker,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();

        let world = app.world_mut();
        let mut stored = world.query::<(&Produce, &Stored)>();
        let in_locker = stored
            .iter(world)
            .filter(|(produce, inside)| {
                **produce == Produce(BEDS[0].1, CropQuality::Prime) && inside.0 == locker
            })
            .count();
        assert_eq!(in_locker, CROP_REQUEST_YIELD, "a prime crop, all of it");
        let mut dirty = world.query::<&crate::produce::ProduceResidue>();
        let carried: Units = dirty.iter(world).map(|dirt| dirt.0.total_volume()).sum();
        assert_eq!(carried, Units::whole(9), "the soil went with the harvest");
        let mut shelf = world.query::<&BotanyProduceProvenance>();
        assert_eq!(shelf.iter(world).count(), 0);
    }

    #[test]
    fn crop_quality_follows_how_well_botany_was_stocked_while_it_grew() {
        use super::super::supply::DepartmentSupplies;
        let mut stocked = BotanyWorkState::default();
        for class in SHELVES {
            stocked.shelves.insert(
                class,
                TreatmentShelf::holding(TREATMENT * SHELF_TREATMENTS as i32),
            );
        }
        let mut supplies = DepartmentSupplies::default();
        assert_eq!(stocked.stock_score(Some(&supplies)), Some(1.0));
        assert_eq!(stocked.stock_score(None), None);

        let mut bare = BotanyWorkState::default();
        for class in SHELVES {
            bare.shelves
                .insert(class, TreatmentShelf::holding(Units::ZERO));
        }
        assert!(supplies.draw(Department::Botany, 1.0));
        assert_eq!(bare.stock_score(Some(&supplies)), Some(0.0));

        let plot = 0;
        assert_eq!(stocked.plots[plot].state, BotanyPlotState::Growing);
        assert_eq!(stocked.plots[plot].quality(), CropQuality::Good);
        for _ in 0..10 {
            stocked.record_stock(1.0);
            bare.record_stock(0.0);
        }
        assert_eq!(stocked.plots[plot].quality(), CropQuality::Prime);
        assert_eq!(bare.plots[plot].quality(), CropQuality::Poor);
        // The next crop starts its own record.
        stocked.plots[plot].go_fallow();
        assert_eq!(stocked.plots[plot].quality(), CropQuality::Good);
    }

    /// Botany's supply-box pickup is a Botany ticket the beds do not own.
    /// Falsified by the bed system cancelling it, which sent Botany to the
    /// box every few seconds all shift without ever emptying it (playtest
    /// 2026-11-30).
    #[test]
    fn a_finished_ticket_the_beds_do_not_own_is_left_for_its_owner() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<BotanyWorkState>()
            .add_message::<UtilityActionResolved>()
            .add_message::<BotanyJobCompleted>()
            .add_systems(Update, apply_botany_job_results);
        let worker = app.world_mut().spawn_empty().id();
        let id = JobTicketId(77);
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        app.world_mut()
            .resource_mut::<JobBoard>()
            .publish(JobTicket {
                id,
                domain: JobDomain::Botany,
                kind: "aid.assess".into(),
                target: ActionTarget::Point(Vec3::ZERO),
                subject: None,
                reservation: ReservationKey("test".into()),
                reservation_capacity: 1,
                bucket: UtilityBucket::Routine,
                urgency: Normalized::new(0.4).unwrap(),
                required_capability: JobCapability::new("botany.assess_aid"),
                created_at: 0.0,
                deadline: None,
                risk: Normalized::ZERO,
                perform_seconds: 3.0,
                state: JobTicketState::Completed(claim),
            })
            .unwrap();
        app.world_mut().write_message(UtilityActionResolved {
            agent: worker,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();
        assert!(app.world().resource::<JobBoard>().ticket(id).is_some());
    }

    #[test]
    fn only_plants_are_requestable() {
        let catalog = produce_catalog();
        let plantable: Vec<_> = catalog.iter().filter(|kind| kind.plantable()).collect();
        assert_eq!(plantable.len(), 18);
        for kind in catalog.iter().filter(|kind| !kind.plantable()) {
            assert!(
                ["Venom", "Pufferfish", "Geode"]
                    .iter()
                    .any(|word| kind.name.contains(word)),
                "{} is not a plant",
                kind.name
            );
        }
    }

    /// Whether a Botany worker goes to the counter for a tank at `level` this
    /// frame.
    fn sends_for_the_tank(level: f32, aleksy: Option<usize>, already_asked: bool) -> bool {
        sends_for_the_tank_with(level, aleksy, already_asked, None)
    }

    /// The same, with a box sent to Botany `box_sent` seconds before now.
    fn sends_for_the_tank_with(
        level: f32,
        aleksy: Option<usize>,
        already_asked: bool,
        box_sent: Option<f32>,
    ) -> bool {
        let mut app = tank_request_fixture(level, aleksy, already_asked, box_sent);
        app.update();
        vale_has_tank_order(&mut app)
    }

    fn tank_request_fixture(
        level: f32,
        aleksy: Option<usize>,
        already_asked: bool,
        box_sent: Option<f32>,
    ) -> App {
        let mut app = App::new();
        let mut intakes = super::super::aid::AidIntakes::default();
        if let Some(ago) = box_sent {
            let mut fertiliser = Solution::unbounded();
            let _ = fertiliser.add(db().reagent("ammonia"), Units::whole(10));
            intakes
                .offer(
                    JobDomain::Botany,
                    super::super::aid::AidProvenance {
                        contributor: Entity::PLACEHOLDER,
                        claimed_label: None,
                        offered_at: -ago,
                        domain: JobDomain::Botany,
                    },
                    fertiliser,
                )
                .unwrap();
        }
        app.insert_resource(intakes);
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<BotanyWorkState>()
            .init_resource::<BotanyAsks>()
            .add_systems(Update, ask_for_botany_remedies);
        let mut supplies = super::super::supply::DepartmentSupplies::default();
        supplies.draw(Department::Botany, 1.0 - level);
        app.insert_resource(supplies);
        if let Some(step) = aleksy {
            app.insert_resource(crate::botanist::BotanistProgress {
                step,
                ..Default::default()
            });
        }
        if already_asked {
            app.world_mut().spawn(crate::orders::RetainsDelivery {
                request: TANK_REQUEST.into(),
            });
        }
        app.world_mut().spawn((
            CrewMember {
                name: BOTANY_SECOND_CORE.into(),
                role: "Botany".into(),
            },
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            StationResident,
            Ambient::new(5.0),
            Transform::default(),
        ));
        app
    }

    fn vale_has_tank_order(app: &mut App) -> bool {
        let world = app.world_mut();
        let mut sent = world.query::<(&CrewMember, &crate::orders::RetainsDelivery)>();
        sent.iter(world).any(|(member, retains)| {
            member.name == BOTANY_SECOND_CORE && retains.request == TANK_REQUEST
        })
    }

    /// Whether a bed seen crawling with pests sends a botanist to the window
    /// while its shelf holds `treatments`.
    fn sends_for_the_bed(treatments: u32) -> bool {
        let mut state = BotanyWorkState::default();
        state.plots[0].pests = TROUBLE_NOTICED;
        state.plots[0].awaiting = Some(Remedy::Pesticide);
        state.shelves.insert(
            Remedy::Pesticide,
            TreatmentShelf::holding(TREATMENT * treatments as i32),
        );
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .insert_resource(state)
            .init_resource::<super::super::aid::AidIntakes>()
            .init_resource::<super::super::supply::DepartmentSupplies>()
            .init_resource::<BotanyAsks>()
            .add_systems(Update, ask_for_botany_remedies);
        app.world_mut().spawn((
            CrewMember {
                name: BOTANY_SECOND_CORE.into(),
                role: "Botany".into(),
            },
            crate::body::Body::default(),
            crate::body::Bloodstream::default(),
            StationResident,
            Ambient::new(5.0),
            Transform::default(),
        ));
        app.update();
        let request = format!("{REQUEST}{}", BEDS[0].0);
        let world = app.world_mut();
        let mut sent = world.query::<&crate::orders::RetainsDelivery>();
        let asked = sent.iter(world).any(|retains| retains.request == request);
        asked
    }

    /// A bed its shelf can treat is treated in-house; only a bare shelf sends
    /// Botany to the window. Falsified by asking Chemistry for what the shelf
    /// already holds.
    #[test]
    fn only_a_bare_shelf_sends_botany_to_the_window_for_a_bed() {
        assert!(!sends_for_the_bed(1), "the shelf has it");
        assert!(sends_for_the_bed(0), "bare");
    }

    /// A worker who sees pests treats the bed from the shelf: one treatment
    /// off it, and its share of what does not get used up, a poison, into
    /// the soil. Falsified by treating without drawing the shelf, or by a
    /// poison vanishing instead of staying in the food.
    #[test]
    fn a_bed_is_treated_from_its_shelf_and_keeps_the_poison() {
        let db = db();
        let mut state = BotanyWorkState::default();
        let mut bottle = Solution::unbounded();
        let _ = bottle.add(db.reagent("amanitin"), Units::whole(10));
        stock_shelf(&mut state, Remedy::Pesticide, bottle, Units::whole(10), &db);
        assert_eq!(state.treatments(Remedy::Pesticide), 2, "one to start, one stocked");

        state.plots[0].pests = TROUBLE_NOTICED;
        assert!(state.complete(0, BotanyJobKind::InspectPlot));
        assert_eq!(state.work_for(&state.plots[0]), Some(BotanyJobKind::TreatPlot));
        assert!(state.complete(0, BotanyJobKind::TreatPlot));
        assert_eq!((state.plots[0].trouble(), state.plots[0].awaiting), (0.0, None));
        assert_eq!(state.treatments(Remedy::Pesticide), 1);
        assert_eq!(
            state.plots[0].residue.volume_of(db.reagent("amanitin")),
            Units::whole(5),
            "half the shelf's amanitin for half its treatments"
        );

        // The last one goes too, and the next bed waits on the window.
        for bed in [1, 2] {
            state.plots[bed].pests = TROUBLE_NOTICED;
            assert!(state.complete(bed, BotanyJobKind::InspectPlot));
        }
        assert!(state.complete(1, BotanyJobKind::TreatPlot));
        assert_ne!(state.work_for(&state.plots[2]), Some(BotanyJobKind::TreatPlot));
        assert_eq!(state.plots[2].awaiting, Some(Remedy::Pesticide));
    }

    /// A low tank is the chemist's to fill through Botany's supply intake.
    /// Only one too dry to feed a bed sends Botany to the window, and the
    /// dregs below one feed count as dry: a bed must never starve with nobody
    /// asking.
    #[test]
    fn only_a_tank_too_dry_to_feed_sends_botany_to_the_window() {
        assert!(!sends_for_the_tank(0.1, None, false), "low is the chemist's to fill");
        assert!(sends_for_the_tank(FEED_DRAW / 2.0, None, false), "dregs cannot feed a bed");
        assert!(sends_for_the_tank(0.0, None, false), "empty");
    }

    /// A box the chemist has sent Botany may yet feed the tank, so nobody is
    /// sent to the window for it until it has had time to be collected.
    #[test]
    fn a_box_on_its_way_holds_the_window_visit_until_its_grace_runs_out() {
        let dry = FEED_DRAW / 2.0;
        assert!(!sends_for_the_tank_with(dry, None, false, Some(10.0)), "it may yet arrive");
        assert!(
            sends_for_the_tank_with(
                dry,
                None,
                false,
                Some(super::super::aid::COLLECTION_GRACE_SECONDS + 1.0)
            ),
            "it has had its chance",
        );
    }

    #[test]
    fn either_unheard_tank_request_goes_home_after_a_refill_but_accepted_work_stays() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<BotanyWorkState>()
            .init_resource::<BotanyAsks>()
            .init_resource::<super::super::supply::DepartmentSupplies>()
            .add_systems(Update, ask_for_botany_remedies);
        let visitor = |app: &mut App, name: &str, source| {
            let order = Order {
                reagent: chem_sim::ReagentId(0),
                specific: false,
                minimum_purity: 0.0,
                amount: Units::whole(10),
                plea: "The tank's dry.".into(),
                patience: 300.0,
                waited: 0.0,
                remedy: Some(Remedy::Fertiliser),
                preferred_form: None,
            };
            let context = crate::order_intake::RequestContext {
                id: 1,
                source,
                campaign: None,
                greeting: crate::order_intake::GreetingKind::Ordinary,
                step: None,
            };
            app.world_mut()
                .spawn((
                    CrewMember {
                        name: name.into(),
                        role: "Botany".into(),
                    },
                    crate::order_intake::PendingOrder::new(order, context),
                    crate::orders::RetainsDelivery {
                        request: TANK_REQUEST.into(),
                    },
                ))
                .id()
        };
        let restock = visitor(
            &mut app,
            BOTANY_SECOND_CORE,
            crate::order_intake::RequestSource::Restock,
        );
        let aleksy = visitor(
            &mut app,
            "Grower Aleksy",
            crate::order_intake::RequestSource::Botanist,
        );
        let accepted = visitor(
            &mut app,
            BOTANY_SECOND_CORE,
            crate::order_intake::RequestSource::Restock,
        );
        let pending = app
            .world_mut()
            .entity_mut(accepted)
            .take::<crate::order_intake::PendingOrder>()
            .unwrap();
        app.world_mut().entity_mut(accepted).insert(pending.order);
        app.update();
        assert!(app
            .world()
            .get::<crate::order_intake::PendingOrder>(restock)
            .is_none());
        assert!(app
            .world()
            .get::<crate::orders::RetainsDelivery>(restock)
            .is_none());
        assert!(app
            .world()
            .get::<crate::order_intake::PendingOrder>(aleksy)
            .is_none());
        assert!(app.world().get::<Order>(accepted).is_some());
    }

    #[test]
    fn aleksy_gets_the_first_claim_on_a_dry_tank() {
        let dry = FEED_DRAW / 2.0;
        assert!(!sends_for_the_tank(dry, Some(0), false), "Aleksy's to make");
        assert!(
            sends_for_the_tank(dry, Some(1), false),
            "past his first ask"
        );
        assert!(
            !sends_for_the_tank(dry, None, true),
            "already being asked for"
        );
    }

    #[test]
    fn botany_fallback_waits_a_minute_from_the_opening_handoff() {
        use crate::arc::director::{GRACE_AGE_SECONDS, GRACE_DELIVERIES};
        use std::time::Duration;

        let mut app = tank_request_fixture(0.0, Some(0), false, None);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_secs(1),
        ))
        .insert_resource(Shift {
            accepting_orders: true,
            ..default()
        });
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(1));
        for _ in 0..100 {
            app.update();
        }
        assert!(!vale_has_tank_order(&mut app));
        {
            let mut shift = app.world_mut().resource_mut::<Shift>();
            shift.station_age_seconds = GRACE_AGE_SECONDS;
            shift.succeeded = GRACE_DELIVERIES;
        }
        for _ in 0..60 {
            app.update();
        }
        assert!(!vale_has_tank_order(&mut app));
        app.update();
        assert!(vale_has_tank_order(&mut app));
    }

    #[test]
    fn ripe_beds_shed_pollen_into_the_air() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(db())
            .init_resource::<BotanyWorkState>()
            .init_resource::<UtilitySpots>()
            .add_systems(Update, tick_botany_beds);
        insert_test_spots(&mut app);
        set_every_bed(&mut app, |plot| plot.state = BotanyPlotState::Ripe);
        for _ in 0..6 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(STEP_SECONDS));
            app.update();
        }
        let pollen = db().reagents.id_of("pollen").unwrap();
        let world = app.world_mut();
        let mut clouds = world.query::<&crate::hazards::SmokePayload>();
        assert!(
            clouds
                .iter(world)
                .any(|payload| payload.0.volume_of(pollen).is_positive()),
            "a greenhouse in flower shed nothing"
        );
    }

    /// Hay fever is weather. Nobody flees a flowering bed or calls it in, but
    /// whoever breathes it sneezes for a while.
    #[test]
    fn pollen_gives_hay_fever_and_no_harm() {
        let db = db();
        let pollen = db.reagents.id_of("pollen").unwrap();
        let mut puff = Solution::unbounded();
        let _ = puff.add(pollen, Units::whole(POLLEN_UNITS));
        let verdict = crate::chem_world::assess_exposure(
            &puff,
            chem_sim::Route::Inhaled,
            &crate::body::Body::default(),
            &crate::body::Bloodstream::default(),
            &db,
        );
        assert!(!verdict.harmful && !verdict.illicit);

        let mut body = crate::body::Body::default();
        let mut blood = crate::body::Bloodstream::default();
        let _ = blood
            .0
            .receive(&mut puff, chem_sim::Route::Inhaled, &mut body.0, &db);
        chem_sim::metabolise(&mut body.0, &mut blood.0, &db);
        assert!(
            blood.0.status(chem_sim::StatusKind::Allergic).remaining >= HAY_FEVER_ASK_AT,
            "one puff is enough to send someone to Chemistry"
        );
        assert!(body.0.damage.toxin.is_zero());
    }

    /// Whether someone with hay fever goes to the counter, and with what ask.
    fn hay_fever_asks(sneezing: bool) -> Vec<Order> {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .insert_resource(crate::orders::Shift {
                accepting_orders: true,
                ..Default::default()
            })
            .add_systems(Update, ask_for_hay_fever);
        let mut blood = crate::body::Bloodstream::default();
        if sneezing {
            blood
                .0
                .add_status(chem_sim::StatusKind::Allergic, 20.0, 1.0);
        }
        app.world_mut().spawn((
            CrewMember {
                name: "Chef Dubois".into(),
                role: "Service".into(),
            },
            crate::body::Body::default(),
            blood,
            StationResident,
            Ambient::new(5.0),
            Transform::default(),
        ));
        app.update();
        let world = app.world_mut();
        let mut pending = world.query::<&crate::order_intake::PendingOrder>();
        pending
            .iter(world)
            .map(|pending| pending.order.clone())
            .collect()
    }

    #[test]
    fn hay_fever_sends_someone_for_something_that_clears_it() {
        assert!(hay_fever_asks(false).is_empty(), "nobody is sneezing");
        let asks = hay_fever_asks(true);
        assert_eq!(asks.len(), 1);
        assert_eq!(
            asks[0].remedy,
            Some(Remedy::Treat(crate::orders::Need::Allergy))
        );
        let plea = asks[0].plea.to_lowercase();
        assert!(
            !plea.contains("diphenhydramine"),
            "names the trouble, not the fix"
        );
    }

    #[test]
    fn the_counter_and_the_bed_agree_on_what_clears_pests() {
        let db = db();
        for (remedy, key) in [
            (Remedy::Pesticide, "sulfur"),
            (Remedy::Pesticide, "water"),
            (Remedy::Sterilant, "sterilizine"),
            (Remedy::Sterilant, "sulfur"),
            (Remedy::Fertiliser, "saltpetre"),
            (Remedy::Fertiliser, "dylovene"),
        ] {
            let id = db.reagents.id_of(key).unwrap();
            let mut solution = chem_sim::Solution::unbounded();
            let _ =
                solution.add_profiled(id, chem_sim::Units::whole(10), 1.0, db.reagents.get(id).ph);
            let (outcome, _) = crate::orders::grade(
                crate::orders::Wanted::Remedy(remedy),
                chem_sim::Units::whole(10),
                &solution,
                crate::containers::ContainerKind::Beaker,
                &db,
            );
            assert_eq!(
                outcome == crate::orders::Outcome::Success,
                super::super::remedies::units_that_work(&solution, remedy, &db)
                    >= chem_sim::Units::whole(10),
                "the counter and the bed disagree on {key} for {remedy:?}"
            );
        }
    }

    #[test]
    fn the_botanist_describes_the_trouble_and_never_the_fix() {
        let db = db();
        for remedy in [Remedy::Pesticide, Remedy::Sterilant, Remedy::Fertiliser] {
            let plea = symptom(remedy, "corn", "bed 2").to_lowercase();
            let fix = db
                .reagents
                .get(db.reagent(remedy.reference()))
                .name
                .to_lowercase();
            for word in [fix.as_str(), "pesticide", "fertiliser", "sterili"] {
                assert!(
                    !plea.contains(word),
                    "{remedy:?}'s plea names the fix: {plea}"
                );
            }
        }
    }

    #[test]
    fn the_botany_schedule_builds_without_query_conflicts() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .init_resource::<BotanyWorkState>()
            .init_resource::<BotanyAsks>()
            .init_resource::<UtilitySpots>()
            .init_resource::<JobBoard>()
            .init_resource::<super::super::supply::DepartmentSupplies>()
            .add_message::<DeliveryReceipt>()
            .add_message::<UtilityActionResolved>()
            .add_message::<BotanyJobCompleted>()
            .add_systems(
                Update,
                (
                    tick_botany_beds,
                    publish_botany_tickets,
                    ask_for_botany_remedies,
                    receive_botany_remedies,
                    apply_botany_job_results,
                )
                    .chain(),
            );
        app.update();
    }

    #[test]
    fn forced_toxic_processing_targets_the_exact_worker_and_quarantines_the_plot() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::instability::StationStability>()
            .init_resource::<DepartmentProblemDirector>()
            .init_resource::<IncidentLedger>()
            .init_resource::<super::super::MedicalCaseLedger>()
            .init_resource::<ReservationBook>()
            .init_resource::<BotanyWorkState>()
            .add_message::<BotanyJobCompleted>()
            .add_message::<IncidentCreated>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    apply_botany_workplace_risk,
                    super::super::medical::open_cases_from_incidents,
                    ApplyDeferred,
                )
                    .chain(),
            );
        let toxin_plot = BEDS[0].0;
        {
            let mut state = app.world_mut().resource_mut::<BotanyWorkState>();
            let plot = state.plot_mut(toxin_plot).unwrap();
            plot.crop = ProduceId(12);
            plot.state = BotanyPlotState::Fallow;
        }
        let worker = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Botanist Ivy".into(),
                    role: "Service".into(),
                },
                Transform::from_xyz(2.0, crate::crew::BODY_OFFSET, 3.0),
                Body::default(),
                Bloodstream::default(),
                UtilityControlBundle::new(UtilityAgent::new(700, 0)),
                botany_profile("Botanist Ivy").unwrap(),
            ))
            .id();
        let bystander = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Grower Chen".into(),
                    role: "Botany".into(),
                },
                Transform::from_xyz(2.5, crate::crew::BODY_OFFSET, 3.0),
                Body::default(),
                Bloodstream::default(),
                UtilityControlBundle::new(UtilityAgent::new(701, 0)),
                botany_profile("Grower Chen").unwrap(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<DepartmentProblemDirector>()
            .force_next_botany_exposure();
        app.world_mut().write_message(BotanyJobCompleted {
            worker,
            plot_id: toxin_plot.into(),
            kind: BotanyJobKind::ProcessHarvest.id().into(),
            risk: Normalized::new(0.12).unwrap(),
            output: None,
            hazardous: true,
        });

        app.update();

        assert_eq!(
            app.world().get::<Body>(worker).unwrap().0.damage.toxin,
            chem_sim::Units::whole(15)
        );
        assert_eq!(
            app.world().get::<Body>(bystander).unwrap().0.damage.toxin,
            chem_sim::Units::ZERO
        );
        assert_eq!(
            app.world()
                .resource::<BotanyWorkState>()
                .plot(toxin_plot)
                .unwrap()
                .state,
            BotanyPlotState::Quarantined
        );
        let incidents = app.world().resource::<IncidentLedger>();
        let incident = incidents
            .active()
            .next()
            .expect("toxic processing opens a Medical-compatible incident");
        assert_eq!(incident.subject, worker);
        assert_eq!(incident.kind, IncidentKind::Poisoning);
        assert_eq!(incident.department, JobDomain::Botany);
        assert_eq!(incidents.active().count(), 1);
        let first_incident = incident.id;
        let cases = app.world().resource::<super::super::MedicalCaseLedger>();
        let case = cases
            .active()
            .next()
            .expect("the shared Medical adapter opens a poisoning case");
        assert_eq!(case.patient, worker);
        assert_eq!(case.incident, first_incident);
        assert_eq!(case.kind, IncidentKind::Poisoning);
        assert_eq!(cases.active().count(), 1);
        assert!(app
            .world()
            .get::<super::super::medical::MedicalPatient>(worker)
            .is_some());
        assert_eq!(
            app.world().get::<ControlOwner>(worker),
            Some(&ControlOwner::MedicalTransport)
        );

        // A second forced exposure remains queued while the shared unresolved
        // cap is occupied. Once Medical resolves that exact case, the same
        // real processing candidate may consume it.
        app.world_mut()
            .resource_mut::<BotanyWorkState>()
            .plot_mut(toxin_plot)
            .unwrap()
            .state = BotanyPlotState::Fallow;
        app.world_mut()
            .resource_mut::<DepartmentProblemDirector>()
            .force_next_botany_exposure();
        app.world_mut().write_message(BotanyJobCompleted {
            worker: bystander,
            plot_id: toxin_plot.into(),
            kind: BotanyJobKind::ProcessHarvest.id().into(),
            risk: Normalized::new(0.12).unwrap(),
            output: None,
            hazardous: true,
        });
        app.update();
        assert_eq!(
            app.world().get::<Body>(bystander).unwrap().0.damage.toxin,
            chem_sim::Units::ZERO
        );
        assert_eq!(
            app.world()
                .resource::<DepartmentProblemDirector>()
                .forced_count(JobDomain::Botany, BOTANY_TOXIC_EXPOSURE),
            1
        );

        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .resolve(first_incident)
            .unwrap();
        app.world_mut().write_message(BotanyJobCompleted {
            worker: bystander,
            plot_id: toxin_plot.into(),
            kind: BotanyJobKind::ProcessHarvest.id().into(),
            risk: Normalized::new(0.12).unwrap(),
            output: None,
            hazardous: true,
        });
        app.update();
        assert_eq!(
            app.world().get::<Body>(bystander).unwrap().0.damage.toxin,
            chem_sim::Units::whole(15)
        );
        assert_eq!(
            app.world()
                .resource::<DepartmentProblemDirector>()
                .forced_count(JobDomain::Botany, BOTANY_TOXIC_EXPOSURE),
            0
        );
        assert_eq!(app.world().resource::<IncidentLedger>().active().count(), 1);
    }

    /// One forced accident of `kind` on bed 0, returning the worker's toxin
    /// damage, whether an incident opened, and what the radio said.
    fn goofy_accident(
        kind: BotanyJobKind,
        setup: impl FnOnce(&mut BotanyWorkState),
    ) -> (chem_sim::Units, bool, Vec<String>) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::instability::StationStability>()
            .init_resource::<DepartmentProblemDirector>()
            .init_resource::<IncidentLedger>()
            .init_resource::<RadioLog>()
            .init_resource::<BotanyWorkState>()
            .insert_resource(db())
            .insert_resource(produce_catalog())
            .add_message::<BotanyJobCompleted>()
            .add_message::<IncidentCreated>()
            .add_systems(Update, apply_botany_workplace_risk);
        setup(&mut app.world_mut().resource_mut::<BotanyWorkState>());
        let worker = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Grower Chen".into(),
                    role: "Botany".into(),
                },
                Transform::default(),
                crate::body::Body::default(),
                crate::body::Bloodstream::default(),
            ))
            .id();
        let problem = match kind {
            BotanyJobKind::FeedPlot => BOTANY_TASTE_TEST,
            _ => BOTANY_SNACK,
        };
        app.world_mut()
            .resource_mut::<DepartmentProblemDirector>()
            .force_next(JobDomain::Botany, problem);
        app.world_mut().write_message(BotanyJobCompleted {
            worker,
            plot_id: BEDS[0].0.into(),
            kind: kind.id().into(),
            risk: kind.risk(),
            output: None,
            hazardous: false,
        });
        app.update();
        let toxin = app
            .world()
            .get::<crate::body::Body>(worker)
            .unwrap()
            .0
            .damage
            .toxin;
        let opened = app
            .world()
            .resource::<IncidentLedger>()
            .active()
            .next()
            .is_some();
        let lines = app
            .world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .map(|entry| entry.text.clone())
            .collect();
        (toxin, opened, lines)
    }

    /// A botanist drinks from the tank. What the tank holds decides whether
    /// that is a Medical case or a funny story.
    #[test]
    fn a_swig_of_ammonia_is_a_medical_case_and_saltpetre_is_a_story() {
        let (toxin, opened, lines) = goofy_accident(BotanyJobKind::FeedPlot, |state| {
            state.fertiliser = Some("ammonia".into());
        });
        assert!(opened && toxin.is_positive(), "ammonia is a poisoning");
        assert!(lines.iter().any(|line| line.contains("nutrient tank")));

        let (toxin, opened, lines) = goofy_accident(BotanyJobKind::FeedPlot, |state| {
            state.fertiliser = Some("saltpetre".into());
        });
        assert!(!opened && toxin.is_zero(), "clean fertiliser hurts nobody");
        assert!(lines.iter().any(|line| line.contains("fine, actually")));
    }

    #[test]
    fn eating_a_destroying_angel_off_the_plant_is_a_poisoning_and_corn_is_lunch() {
        let (_, opened, lines) = goofy_accident(BotanyJobKind::HarvestPlot, |state| {
            state.plots[0].crop = ProduceId(12);
        });
        assert!(opened, "Destroying Angel");
        assert!(lines
            .iter()
            .any(|line| line.contains("straight off the plant")));

        let (toxin, opened, lines) = goofy_accident(BotanyJobKind::HarvestPlot, |state| {
            state.plots[0].crop = ProduceId(3);
        });
        assert!(
            !opened && toxin.is_zero() && lines.is_empty(),
            "corn is lunch"
        );
    }

    /// The soil decides too: corn grown in pesticide residue is not lunch.
    #[test]
    fn a_crop_from_poisoned_soil_poisons_the_snacker() {
        let amanitin = db().reagents.id_of("amanitin").unwrap();
        let (_, opened, _) = goofy_accident(BotanyJobKind::HarvestPlot, |state| {
            state.plots[0].crop = ProduceId(3);
            let _ = state.plots[0].residue.add(amanitin, Units::whole(10));
        });
        assert!(opened);
    }

    #[test]
    fn poor_stability_increases_exposure_severity_without_exceeding_bounds() {
        assert_eq!(botany_exposure_severity_from_health(1.0).get(), 0.30);
        assert_eq!(
            botany_exposure_damage_from_health(1.0),
            chem_sim::Units::whole(15)
        );
        assert_eq!(botany_exposure_severity_from_health(0.0).get(), 0.60);
        assert_eq!(
            botany_exposure_damage_from_health(0.0),
            chem_sim::Units::whole(28)
        );
        assert!(botany_exposure_severity_from_health(0.0).get() <= 1.0);
    }
}
