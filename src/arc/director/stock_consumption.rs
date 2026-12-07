//! Paces ordinary stock use around the work that already happened this frame.

use bevy::{ecs::system::SystemParam, prelude::*};
use chem_sim::Units;
use serde::{Deserialize, Serialize};

use crate::arc::Campaign;
use crate::chem_data::ChemDb;
use crate::hazards::{ActiveHazard, IncidentSchedule};
use crate::orders::Shift;
use crate::utility_ai::{
    supply::{PilotStock, PilotStockActivity},
    AidIntakes, BotanyWorkState, DepartmentSupplies, IncidentCreated, StockLevel,
    COLLECTION_GRACE_SECONDS,
};

use super::{pilot_restock_open, DirectorPhase};

const TICK_SECONDS: f64 = 10.0;
const QUIET_GAP_SECONDS: f64 = 60.0;
const REFILL_GRACE_SECONDS: f64 = 180.0;

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ApplyStockConsumption;

struct StockProfile {
    minutes: f64,
    max_rate: f64,
    low: Units,
}

fn profile(pilot: PilotStock) -> StockProfile {
    match pilot {
        PilotStock::Fertiliser => StockProfile {
            minutes: 4.0,
            max_rate: 4.0,
            low: Units::from_raw(874),
        },
        PilotStock::PackingFoam => StockProfile {
            minutes: 6.0,
            max_rate: 3.0,
            low: Units::from_raw(899),
        },
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Target {
    pilot: PilotStock,
    rate: f64,
    /// Units of planned usage left after both actual and background draws.
    /// Negative values record real jobs that ran ahead of the scheduled pace.
    allowance: f64,
    tick: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StockConsumptionSave {
    target: Option<Target>,
    next: PilotStock,
    quiet_gap: f64,
    refill_grace: [f64; 2],
}

#[derive(Resource, Default)]
pub(crate) struct StockConsumption {
    progress: StockConsumptionSave,
    observed: [PilotStockActivity; 2],
    campaign_next_id: Option<u64>,
}

impl StockConsumption {
    pub(crate) fn snapshot(&self) -> StockConsumptionSave {
        self.progress.clone()
    }

    pub(crate) fn restore(
        &mut self,
        progress: StockConsumptionSave,
        campaign_next_id: Option<u64>,
    ) {
        *self = Self {
            progress,
            campaign_next_id,
            ..default()
        };
    }
}

#[derive(Clone, Copy, Default)]
struct Shelf {
    balance: Units,
    available: bool,
    stocked: bool,
    incoming: bool,
    crew: f64,
    refilled: bool,
}

struct Station {
    dt: f64,
    phase: DirectorPhase,
    open: bool,
    hazard: bool,
    new_pressure: bool,
}

impl StockConsumptionSave {
    fn advance(&mut self, station: Station, shelves: [Shelf; 2]) -> Option<(PilotStock, Units)> {
        let quiet = matches!(
            station.phase,
            DirectorPhase::Routine | DirectorPhase::Comfort
        );
        let pace = match station.phase {
            DirectorPhase::Routine => 1.0,
            DirectorPhase::Comfort => 1.25,
            DirectorPhase::Busy => 0.25,
            DirectorPhase::Peak | DirectorPhase::Relax => 0.0,
        };
        for (grace, shelf) in self.refill_grace.iter_mut().zip(shelves) {
            if shelf.refilled {
                *grace = REFILL_GRACE_SECONDS;
            }
        }

        let mut reached_low = false;
        if let Some(target) = &mut self.target {
            let shelf = shelves[target.pilot.index()];
            target.allowance -= shelf.crew;
            reached_low = shelf.available && !shelf.stocked;
            if reached_low || !shelf.available || shelf.refilled {
                self.target = None;
            }
        }
        if station.new_pressure || reached_low {
            self.quiet_gap = QUIET_GAP_SECONDS;
            return None;
        }
        if !station.open || station.hazard || pace == 0.0 || station.dt <= 0.0 {
            return None;
        }
        if self.quiet_gap > 0.0 {
            if quiet {
                self.quiet_gap = (self.quiet_gap - station.dt).max(0.0);
            }
            return None;
        }
        if quiet {
            for (grace, shelf) in self.refill_grace.iter_mut().zip(shelves) {
                if !shelf.refilled {
                    *grace = (*grace - station.dt).max(0.0);
                }
            }
        }

        let Some(target) = &mut self.target else {
            if quiet {
                self.select(shelves);
            }
            return None;
        };
        let pilot = target.pilot;
        let shelf = shelves[pilot.index()];
        if shelf.incoming {
            return None;
        }
        let profile = profile(pilot);
        let rate = (target.rate * pace).min(profile.max_rate);
        let scale = f64::from(Units::SCALE);
        // Save room for the fractional hundredth left over from the last
        // debit, without allowing a second whole hundredth to accumulate.
        let one_tick = rate * TICK_SECONDS / 60.0 + (1.0 - 1e-6) / scale;
        target.allowance = (target.allowance + rate * station.dt / 60.0).min(one_tick);
        target.tick += station.dt;
        if target.tick < TICK_SECONDS {
            return None;
        }
        target.tick %= TICK_SECONDS;

        let floor = if quiet {
            profile.low
        } else {
            profile.low + Units::from_raw(1)
        };
        // Whole hundredths only. The small epsilon keeps an exact fractional
        // remainder from missing its tick due to floating point rounding.
        let due = Units::from_raw((target.allowance * scale + 1e-8).floor() as i32);
        let used = due.min(shelf.balance - floor).clamp_non_negative();
        if !used.is_positive() {
            return None;
        }
        target.allowance -= used.as_f64();
        if shelf.balance - used <= profile.low {
            self.target = None;
            self.quiet_gap = QUIET_GAP_SECONDS;
        }
        Some((pilot, used))
    }

    fn select(&mut self, shelves: [Shelf; 2]) {
        for pilot in [self.next, self.next.other()] {
            let shelf = shelves[pilot.index()];
            let profile = profile(pilot);
            if shelf.available
                && shelf.stocked
                && shelf.balance > profile.low
                && !shelf.incoming
                && self.refill_grace[pilot.index()] == 0.0
            {
                let rate = (shelf.balance - profile.low).as_f64() / profile.minutes;
                self.target = Some(Target {
                    pilot,
                    rate: rate.min(profile.max_rate),
                    allowance: 0.0,
                    tick: 0.0,
                });
                self.next = pilot.other();
                break;
            }
        }
    }
}

#[derive(SystemParam)]
struct Pressure<'w, 's> {
    campaign: Option<Res<'w, Campaign>>,
    incidents: MessageReader<'w, 's, IncidentCreated>,
    schedule: Option<Res<'w, IncidentSchedule>>,
    hazards: Query<'w, 's, (), With<ActiveHazard>>,
}

#[allow(clippy::too_many_arguments)]
fn apply_stock_consumption(
    time: Res<Time<Virtual>>,
    shift: Res<Shift>,
    map: Option<Res<crate::lab::MapReady>>,
    db: Option<Res<ChemDb>>,
    intakes: Option<Res<AidIntakes>>,
    mut botany: Option<ResMut<BotanyWorkState>>,
    mut supplies: ResMut<DepartmentSupplies>,
    mut director: ResMut<StockConsumption>,
    mut pressure: Pressure,
) {
    let next_id = pressure.campaign.as_ref().map(|campaign| campaign.next_id);
    let arrived = next_id.is_some() && next_id != director.campaign_next_id;
    director.campaign_next_id = next_id;
    let new_incident = pressure.incidents.read().count() > 0;
    if arrived || new_incident {
        director.progress.quiet_gap = QUIET_GAP_SECONDS;
    }

    let (Some(_), Some(db)) = (map, db) else {
        return;
    };
    if supplies.pilot_available(PilotStock::Fertiliser).is_none() {
        return;
    }
    let station = Station {
        dt: if time.is_paused() {
            0.0
        } else {
            time.delta_secs_f64()
        },
        phase: shift.director_phase,
        open: pilot_restock_open(&shift),
        hazard: pressure
            .schedule
            .as_deref()
            .is_some_and(IncidentSchedule::warning_pending)
            || !pressure.hazards.is_empty(),
        new_pressure: arrived || new_incident,
    };
    let shelves = PilotStock::ALL.map(|pilot| {
        let (department, class) = pilot.category();
        let available = supplies.pilot_available(pilot) == Some(true)
            && (pilot != PilotStock::Fertiliser || botany.is_some());
        let activity = supplies.pilot_activity(pilot);
        let previous = std::mem::replace(&mut director.observed[pilot.index()], activity);
        let incoming = available
            && intakes.as_ref().is_some_and(|intakes| {
                intakes.incoming_for(
                    department,
                    class,
                    time.elapsed_secs() - COLLECTION_GRACE_SECONDS,
                    &db,
                ) >= Units::ONE
            });
        Shelf {
            balance: supplies.class_amount(department, class),
            available,
            stocked: supplies.reading(department) == StockLevel::Stocked,
            incoming,
            crew: (activity.crew - previous.crew).max(0) as f64 / f64::from(Units::SCALE),
            refilled: activity.landed - previous.landed >= i64::from(Units::SCALE),
        }
    });
    if let Some((pilot, used)) = director.progress.advance(station, shelves) {
        supplies.use_background(pilot, used);
        if pilot == PilotStock::Fertiliser {
            if let Some(botany) = botany.as_mut() {
                botany.take_tank_residue(used, shelves[pilot.index()].balance);
            }
        }
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<StockConsumption>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            (|mut director: ResMut<StockConsumption>| *director = default())
                .in_set(crate::utility_ai::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            PostUpdate,
            apply_stock_consumption
                .in_set(ApplyStockConsumption)
                .after(crate::arc::incidents::PublishIncidents)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[cfg(test)]
pub(crate) fn install_soak_stock_consumption(app: &mut App) {
    app.init_resource::<StockConsumption>()
        .add_message::<IncidentCreated>()
        .add_systems(
            PostUpdate,
            apply_stock_consumption.in_set(ApplyStockConsumption),
        );
}

#[cfg(test)]
mod tests;
