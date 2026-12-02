//! Scrubber filters: what they catch, what it leaves on them, and what washes
//! it off.
//!
//! Every scrubber loads up with what it filters out of the air, plus a slow
//! baseline of whatever its department's work puts in the air (soil and spores
//! in Botany, grit in Cargo). Full, it fouls and stops drawing. What it is
//! caked with decides what will wash it, and the chemistry decides that, not a
//! table: an acid cake wants a base, a caustic crust an acid, living growth a
//! sterilant, and plain grime any decent cleaner. Nobody names the fix; they
//! describe what they see.
//!
//! Fouled in a department, it is Engineering's fault to fix, and Chemistry's
//! wash to fix it with: a tech comes to the counter describing the cake, takes
//! what is handed over to the grille and does the job. Chemistry's own hood
//! and hall scrubbers are the chemist's to wash by hand, and any scrubber can
//! be washed early by whoever pours the right thing into it.

use std::collections::{BTreeMap, HashMap};

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Category, Reagent, ReagentEffect, Solution, Units, WorldEffect, ACID_PH, BASE_PH};
use serde::{Deserialize, Serialize};

use super::{department, AirSim, AirTuning, SCRUBBER_PREFIX};
use crate::body::ApplyHeldRequested;
use crate::chem_data::ChemDb;
use crate::containers::{item_in_hand, Container, ContainerKind, InventorySlot};
use crate::crew::CrewMember;
use crate::hazards::{SmokeCloud, SmokeKind, SmokePayload};
use crate::interaction::Interactable;
use crate::lab::{CrisisSpots, WalkableAreas};
use crate::machines::chemist_entity;
use crate::orders::{DeliveryReceipt, Order};
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::utility_ai::{
    EngineeringAsset, EngineeringAssetState, EngineeringJobCompleted, EngineeringWorkState,
    IncidentKind, IncidentLedger, IncidentResolved, JobDomain, Normalized, UtilitySpots,
};

/// A scrubber's public state. Every peer turns a fouled one off.
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scrubber {
    /// The `air.scrubber.*` spot.
    pub id: String,
    pub fouled: Option<Residue>,
}

/// `filters` in `station.air.ron`.
#[derive(Deserialize, Clone, Debug)]
pub struct FilterTuning {
    /// Units caught before a filter fouls.
    pub capacity: f32,
    /// Units of a working wash it takes to clean one.
    pub wash_units: u32,
    /// How long a tech waits at the counter for it, seconds.
    pub patience: f32,
    /// How long before a turned-away or unanswered tech asks again, seconds.
    pub retry_seconds: f32,
    /// Baseline wear in a department not listed below, units per minute.
    pub default_per_minute: f32,
    pub departments: Vec<DepartmentWear>,
}

/// What a department's own work puts into its filter.
#[derive(Deserialize, Clone, Debug)]
pub struct DepartmentWear {
    pub department: String,
    pub per_minute: f32,
    pub residue: Residue,
}

impl FilterTuning {
    fn wear(&self, department: &str) -> (f32, Residue) {
        self.departments
            .iter()
            .find(|wear| wear.department == department)
            .map_or((self.default_per_minute, Residue::Grime), |wear| {
                (wear.per_minute, wear.residue)
            })
    }
}

/// What each filter has caught, by residue. Host only.
// ponytail: not saved; a reload starts every filter clean. Save it with the
// AI station state if fouling ever needs to survive one.
#[derive(Resource, Default)]
pub struct FilterLoads {
    loads: HashMap<String, BTreeMap<Residue, f32>>,
    /// The tech currently asking for each scrubber's wash, and when the next
    /// ask may go out.
    asks: crate::utility_ai::remedies::Asks,
}

impl FilterLoads {
    fn add(&mut self, id: &str, residue: Residue, units: f32) {
        *self
            .loads
            .entry(id.to_string())
            .or_default()
            .entry(residue)
            .or_default() += units;
    }

    fn total(&self, id: &str) -> f32 {
        self.loads.get(id).map_or(0.0, |load| load.values().sum())
    }

    /// The residue most of the load is.
    fn dominant(&self, id: &str) -> Option<Residue> {
        self.loads
            .get(id)?
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(residue, _)| *residue)
    }
}

/// How often loads are settled, seconds.
const SETTLE_SECONDS: f32 = 1.0;
/// Request names that settle a scrubber's wash: `scrubber:<spot>`.
const REQUEST: &str = "scrubber:";
/// Where a tech stands to work a grille: a walkable point this far out of
/// the wall, at most.
const SERVICE_REACH: [f32; 4] = [0.9, 1.2, 1.6, 2.0];

fn is_chemistry(id: &str) -> bool {
    department(id) == "chemistry"
}

fn service_spot(id: &str) -> String {
    format!("air.service.{}", id.trim_start_matches(SCRUBBER_PREFIX))
}

fn asset_id(id: &str) -> String {
    id.to_string()
}

fn title(id: &str) -> String {
    let name = department(id);
    let mut chars = name.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

fn label(scrubber: &Scrubber) -> String {
    match scrubber.fouled {
        None => format!("{} air scrubber", title(&scrubber.id)),
        Some(residue) => format!(
            "{} air scrubber, fouled: {}. {}",
            title(&scrubber.id),
            residue.look(),
            residue.needs()
        ),
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<FilterLoads>()
        .add_message::<DeliveryReceipt>()
        .add_systems(OnEnter(crate::AppState::Playing), forget_loads)
        .add_systems(
            Update,
            (
                keep_scrubbers,
                place_service_spots,
                load_filters,
                ask_for_washes.run_if(crate::session::career_session),
                receive_washes,
                finish_repairs,
                wash_by_hand,
            )
                .chain()
                .run_if(resource_exists::<AirSim>)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        );
}

fn forget_loads(mut loads: ResMut<FilterLoads>) {
    *loads = FilterLoads::default();
}

/// One replicated scrubber per `air.scrubber.*` spot, labelled for its state.
fn keep_scrubbers(
    mut commands: Commands,
    spots: Res<CrisisSpots>,
    mut scrubbers: Query<(&Scrubber, &mut Interactable)>,
) {
    for (scrubber, mut prompt) in &mut scrubbers {
        let wanted = label(scrubber);
        if prompt.label != wanted {
            prompt.label = wanted;
        }
    }
    for (id, at) in spots.with_prefix(SCRUBBER_PREFIX) {
        if scrubbers.iter().any(|(scrubber, _)| scrubber.id == id) {
            continue;
        }
        let scrubber = Scrubber {
            id: id.to_string(),
            fouled: None,
        };
        commands.spawn((
            Interactable::new(label(&scrubber)),
            scrubber,
            at,
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

/// A floor point in front of each grille for a tech to work it from.
fn place_service_spots(
    spots: Res<CrisisSpots>,
    areas: Option<Res<WalkableAreas>>,
    utility: Option<ResMut<UtilitySpots>>,
) {
    let (Some(areas), Some(mut utility)) = (areas, utility) else {
        return;
    };
    for (id, at) in spots.with_prefix(SCRUBBER_PREFIX) {
        let key = service_spot(id);
        if utility.get(&key).is_some() {
            continue;
        }
        let out = at.rotation * Vec3::Z;
        let out = Vec2::new(out.x, out.z).normalize_or_zero();
        let floor = Vec3::new(at.translation.x, 0.0, at.translation.z);
        let floor = floor.with_y(if at.translation.y < -0.5 { -3.6 } else { 0.0 });
        // Straight out from the grille first, then round it, nearest first.
        let headings = std::iter::once(out)
            .chain((0..8).map(|i| Vec2::from_angle(i as f32 * std::f32::consts::FRAC_PI_4)));
        let Some(point) = SERVICE_REACH
            .iter()
            .flat_map(|reach| {
                headings
                    .clone()
                    .map(move |h| floor + Vec3::new(h.x, 0.0, h.y) * *reach)
            })
            .find(|point| areas.room_at(*point).is_some())
        else {
            continue;
        };
        utility.insert(key, point, 1);
    }
}

/// Settles what each filter caught this second, from the smoke and from its
/// department's own work, and fouls the full ones. A full filter only fouls
/// once Chemistry could wash it (`Knowledge::within_reach`); until then it
/// keeps catching and fouls the moment a wash comes within reach.
#[allow(clippy::too_many_arguments)]
fn load_filters(
    time: Res<Time>,
    mut clock: Local<f32>,
    mut sim: ResMut<AirSim>,
    tuning: Res<AirTuning>,
    db: Option<Res<ChemDb>>,
    clouds: Query<(Entity, &SmokeCloud, &SmokePayload)>,
    mut scrubbers: Query<&mut Scrubber>,
    mut loads: ResMut<FilterLoads>,
    mut work: Option<ResMut<EngineeringWorkState>>,
    mut radio: Option<ResMut<RadioLog>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
) {
    *clock += time.delta_secs();
    if *clock < SETTLE_SECONDS {
        return;
    }
    let dt = std::mem::take(&mut *clock);
    let Some(db) = db else {
        return;
    };
    let filters = &tuning.filters;

    for (entity, cloud, payload) in &clouds {
        let Some(id) = sim.plume_of(entity) else {
            continue;
        };
        let caught = sim.air.take_filtered(id);
        let total = payload.0.total_volume().as_f32();
        for (index, units) in caught {
            let Some(scrubber) = sim.vent_id(index).map(str::to_string) else {
                continue;
            };
            if let SmokeKind::Haze { .. } = cloud.kind {
                loads.add(&scrubber, Residue::Organic, units);
                continue;
            }
            if cloud.kind == SmokeKind::Obscurant || total <= 0.0 {
                loads.add(&scrubber, Residue::Grime, units);
                continue;
            }
            for (reagent, amount) in payload.0.iter() {
                let residue = Residue::left_by(db.reagents.get(reagent));
                loads.add(&scrubber, residue, units * amount.as_f32() / total);
            }
        }
    }

    for mut scrubber in &mut scrubbers {
        if scrubber.fouled.is_some() {
            continue;
        }
        let (per_minute, residue) = filters.wear(department(&scrubber.id));
        loads.add(&scrubber.id, residue, per_minute / 60.0 * dt);
        if loads.total(&scrubber.id) < filters.capacity {
            continue;
        }
        let residue = loads.dominant(&scrubber.id).unwrap_or(Residue::Grime);
        if knowledge
            .as_deref()
            .is_some_and(|known| !known.within_reach(&db, crate::orders::Remedy::Wash(residue)))
        {
            continue;
        }
        scrubber.fouled = Some(residue);
        let place = title(&scrubber.id);
        if is_chemistry(&scrubber.id) {
            if let Some(radio) = radio.as_deref_mut() {
                radio.push(
                    RadioEntry::new(
                        RadioChannel::Lab,
                        format!(
                            "A {place} scrubber has stopped drawing. Its filter is {}. {}",
                            residue.look(),
                            residue.needs()
                        ),
                    )
                    .negative(),
                );
            }
            continue;
        }
        // Engineering's board shows it the moment it fouls.
        if let Some(work) = work.as_deref_mut() {
            work.assets
                .retain(|asset| asset.id != asset_id(&scrubber.id));
            work.assets.push(EngineeringAsset {
                id: asset_id(&scrubber.id),
                spot: service_spot(&scrubber.id),
                state: EngineeringAssetState::AwaitingSupply,
            });
        }
        if let Some(radio) = radio.as_deref_mut() {
            radio.push(RadioEntry::new(
                RadioChannel::Engineering,
                format!("The {place} scrubber has stopped drawing. Its filter's fouled."),
            ));
        }
    }
}

/// Sends a tech to the counter for each fouled department scrubber, one ask
/// at a time, describing what is on it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_for_washes(
    mut commands: Commands,
    time: Res<Time>,
    tuning: Res<AirTuning>,
    db: Option<Res<ChemDb>>,
    scrubbers: Query<&Scrubber>,
    asking: Query<(), Or<(With<crate::order_intake::PendingOrder>, With<Order>)>>,
    techs: Query<&CrewMember>,
    mut loads: ResMut<FilterLoads>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let Some(db) = db else {
        return;
    };
    let now = time.elapsed_secs();
    let filters = &tuning.filters;
    for scrubber in &scrubbers {
        let Some(residue) = scrubber.fouled else {
            continue;
        };
        if is_chemistry(&scrubber.id) {
            continue;
        }
        let retry = filters.retry_seconds;
        if !loads
            .asks
            .ready(&scrubber.id, now, retry, |tech| asking.contains(tech))
        {
            continue;
        }
        let reagent = db.reagent(residue.reference());
        let order = Order {
            reagent,
            specific: false,
            minimum_purity: 0.0,
            amount: crate::orders::deliverable_amount(
                &db,
                reagent,
                Units::whole(filters.wash_units as i32),
            ),
            plea: format!(
                "The {} scrubber's choked. The filter is {}. {} I'll take it straight down there.",
                title(&scrubber.id),
                residue.look(),
                residue.needs()
            ),
            patience: filters.patience,
            waited: 0.0,
            remedy: Some(crate::orders::Remedy::Wash(residue)),
            preferred_form: None,
        };
        match crate::utility_ai::remedies::send_tech(
            &mut commands,
            &mut intake,
            &mut residents,
            &techs,
            "Engineering",
            order,
            format!("{REQUEST}{}", scrubber.id),
            "filter wash",
        ) {
            Some(tech) => loads.asks.sent(&scrubber.id, tech, now, retry),
            None => loads.asks.later(&scrubber.id, now + 2.0),
        }
    }
}

/// Units of `solution` that would wash `residue` off: none unless the
/// mixture as a whole sits on the right side of neutral.
fn washing_units(solution: &Solution, residue: Residue, db: &ChemDb) -> Units {
    if !residue.ph_ok(solution.ph()) {
        return Units::ZERO;
    }
    solution
        .iter()
        .filter(|(id, _)| residue.washed_by(db.reagents.get(*id)))
        .fold(Units::ZERO, |sum, (_, amount)| sum + amount)
}

/// A delivered wash that will do the job sends the tech to the grille; one
/// that will not is said so, and the ask comes round again.
#[allow(clippy::too_many_arguments)]
fn receive_washes(
    time: Res<Time>,
    tuning: Res<AirTuning>,
    db: Option<Res<ChemDb>>,
    mut receipts: MessageReader<DeliveryReceipt>,
    mut scrubbers: Query<(Entity, &mut Scrubber, &Transform)>,
    mut loads: ResMut<FilterLoads>,
    (mut work, mut incidents, mut resolved): (
        Option<ResMut<EngineeringWorkState>>,
        Option<ResMut<IncidentLedger>>,
        MessageWriter<IncidentResolved>,
    ),
    mut radio: Option<ResMut<RadioLog>>,
) {
    let Some(db) = db else {
        receipts.clear();
        return;
    };
    for receipt in receipts.read() {
        let Some(id) = receipt.request.strip_prefix(REQUEST) else {
            continue;
        };
        let Some((entity, mut scrubber, at)) = scrubbers
            .iter_mut()
            .find(|(_, scrubber, _)| scrubber.id == id)
        else {
            continue;
        };
        let Some(residue) = scrubber.fouled else {
            continue;
        };
        let enough = washing_units(&receipt.accepted, residue, &db)
            >= Units::whole(tuning.filters.wash_units as i32);
        let line = if enough {
            // Engineering opens the fault now, with the wash in hand, and
            // sends whoever is free to the grille with it.
            let asset = work
                .as_deref_mut()
                .and_then(|work| work.asset_mut(&asset_id(id)))
                .filter(|asset| asset.state == EngineeringAssetState::AwaitingSupply);
            let opened = asset
                .zip(incidents.as_deref_mut())
                .and_then(|(asset, incidents)| {
                    let severity = Normalized::new(0.5).expect("0.5 is normalized");
                    let incident = incidents
                        .create(
                            IncidentKind::EquipmentFailure,
                            JobDomain::Engineering,
                            entity,
                            None,
                            at.translation,
                            severity,
                            time.elapsed_secs(),
                        )
                        .ok()?;
                    asset.state = EngineeringAssetState::Faulted { incident, severity };
                    Some(())
                });
            if opened.is_none() {
                // Nothing on Engineering's board to send anyone to: the tech
                // does it on the way past.
                let id = scrubber.id.clone();
                clean(
                    &id,
                    &mut scrubber,
                    &mut loads,
                    work.as_deref_mut(),
                    incidents.as_deref_mut(),
                    &mut resolved,
                );
            }
            format!(
                "That'll shift it. I'll get the {} scrubber going.",
                title(id)
            )
        } else {
            loads
                .asks
                .later(id, time.elapsed_secs() + tuning.filters.retry_seconds);
            format!(
                "That won't touch what's on that filter. {} I'll be back.",
                residue.needs()
            )
        };
        if let Some(radio) = radio.as_deref_mut() {
            radio
                .push(RadioEntry::new(RadioChannel::Engineering, line).speaker(&receipt.recipient));
        }
    }
}

/// Puts a scrubber back to work and settles its Engineering fault, if any.
fn clean(
    id: &str,
    scrubber: &mut Scrubber,
    loads: &mut FilterLoads,
    work: Option<&mut EngineeringWorkState>,
    incidents: Option<&mut IncidentLedger>,
    resolved: &mut MessageWriter<IncidentResolved>,
) {
    scrubber.fouled = None;
    loads.loads.remove(id);
    let Some(work) = work else {
        return;
    };
    let incident = work
        .asset(&asset_id(id))
        .and_then(|asset| match asset.state {
            EngineeringAssetState::Faulted { incident, .. } => Some(incident),
            _ => None,
        });
    if let (Some(incident), Some(incidents)) = (incident, incidents) {
        if incidents.resolve(incident).is_ok() {
            resolved.write(IncidentResolved { id: incident });
        }
    }
    work.assets.retain(|asset| asset.id != asset_id(id));
}

/// A tech who finished the repair has washed the filter.
fn finish_repairs(
    mut done: MessageReader<EngineeringJobCompleted>,
    mut scrubbers: Query<&mut Scrubber>,
    mut loads: ResMut<FilterLoads>,
    mut work: Option<ResMut<EngineeringWorkState>>,
    mut incidents: Option<ResMut<IncidentLedger>>,
    mut resolved: MessageWriter<IncidentResolved>,
) {
    for completion in done.read() {
        let Some(mut scrubber) = scrubbers
            .iter_mut()
            .find(|scrubber| asset_id(&scrubber.id) == completion.asset_id)
        else {
            continue;
        };
        let id = scrubber.id.clone();
        clean(
            &id,
            &mut scrubber,
            &mut loads,
            work.as_deref_mut(),
            incidents.as_deref_mut(),
            &mut resolved,
        );
    }
}

/// Pouring a wash straight into a grille: how Chemistry keeps its own hood
/// clear, and how anyone gets ahead of a filter before it fouls.
#[allow(clippy::too_many_arguments)]
fn wash_by_hand(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    tuning: Res<AirTuning>,
    db: Option<Res<ChemDb>>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<&Transform, With<Chemist>>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut scrubbers: Query<(&mut Scrubber, &Transform)>,
    mut loads: ResMut<FilterLoads>,
    (mut work, mut incidents, mut resolved): (
        Option<ResMut<EngineeringWorkState>>,
        Option<ResMut<IncidentLedger>>,
        MessageWriter<IncidentResolved>,
    ),
    mut radio: Option<ResMut<RadioLog>>,
) {
    let Some(db) = db else {
        requests.clear();
        return;
    };
    let wash = Units::whole(tuning.filters.wash_units as i32);
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        if request.spray_payload.is_some() {
            continue;
        }
        let Ok((mut scrubber, at)) = scrubbers.get_mut(target) else {
            continue;
        };
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(item) = item_in_hand(player, request.hand, &inventory) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        if !matches!(
            container.kind,
            ContainerKind::Beaker | ContainerKind::LargeBeaker | ContainerKind::Bottle
        ) {
            continue;
        }
        let in_reach = bodies.get(player).is_ok_and(|from| {
            crate::interaction::authority_target_in_reach(
                from.translation,
                at.translation,
                container.kind.reach(),
            )
        });
        if !in_reach {
            continue;
        }
        let residue = scrubber
            .fouled
            .or_else(|| loads.dominant(&scrubber.id))
            .unwrap_or(Residue::Grime);
        if washing_units(&container.solution, residue, &db) < wash {
            if let Some(radio) = radio.as_deref_mut() {
                radio.push(
                    RadioEntry::new(
                        RadioChannel::Lab,
                        format!(
                            "It runs off the grille. The filter is still {}. {}",
                            residue.look(),
                            residue.needs()
                        ),
                    )
                    .silent(),
                );
            }
            continue;
        }
        // Only the wash is used, and only as much as the job takes.
        container.mutate(&db, |solution| {
            let mut left = wash;
            let washes: Vec<_> = solution
                .iter()
                .filter(|(id, _)| residue.washed_by(db.reagents.get(*id)))
                .collect();
            for (id, amount) in washes {
                left -= solution.remove(id, amount.min(left));
                if !left.is_positive() {
                    break;
                }
            }
        });
        let id = scrubber.id.clone();
        clean(
            &id,
            &mut scrubber,
            &mut loads,
            work.as_deref_mut(),
            incidents.as_deref_mut(),
            &mut resolved,
        );
        if let Some(radio) = radio.as_deref_mut() {
            radio.push(
                RadioEntry::new(
                    RadioChannel::Lab,
                    format!("The {} scrubber's filter rinses clean.", title(&id)),
                )
                .silent(),
            );
        }
    }
}

/// What a fouled filter is caked with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Residue {
    /// Soot, dust and grit.
    Grime,
    /// Left by acid smoke.
    Acidic,
    /// Left by caustic smoke.
    Caustic,
    /// Soil, spores and mould: it grows.
    Organic,
}

impl Residue {
    #[cfg(test)]
    pub const ALL: [Residue; 4] = [
        Residue::Grime,
        Residue::Acidic,
        Residue::Caustic,
        Residue::Organic,
    ];

    /// What filtering this reagent leaves behind.
    pub fn left_by(reagent: &Reagent) -> Self {
        if reagent.ph <= ACID_PH {
            Residue::Acidic
        } else if reagent.ph >= BASE_PH {
            Residue::Caustic
        } else {
            Residue::Grime
        }
    }

    /// Whether this reagent is the right kind of cleaner for this residue.
    /// An acid or caustic crust also needs the whole mixture pushed past
    /// neutral, which is [`Residue::ph_ok`]'s half. Medicine never counts:
    /// nobody scrubs a filter with burn salve.
    pub fn washed_by(self, reagent: &Reagent) -> bool {
        if reagent
            .categories
            .iter()
            .any(|category| category.is_legitimately_orderable() || *category == Category::Illicit)
        {
            return false;
        }
        let clean = reagent
            .world_effects
            .iter()
            .map(|effect| match effect {
                WorldEffect::Clean { strength } => *strength,
                _ => 0.0,
            })
            .fold(0.0, f32::max);
        match self {
            Residue::Grime => clean >= 1.0,
            Residue::Acidic | Residue::Caustic => clean > 0.0,
            // It has to kill what is growing, not just wipe it.
            Residue::Organic => {
                clean >= 3.0
                    && reagent
                        .effects
                        .iter()
                        .any(|effect| matches!(effect, ReagentEffect::Harm(..)))
            }
        }
    }

    /// Whether a mixture at this pH can lift it. Buffers add no reagent, they
    /// only move the pH, so this is how a cleaner is turned on a crust.
    pub fn ph_ok(self, ph: f32) -> bool {
        match self {
            Residue::Acidic => ph >= BASE_PH,
            Residue::Caustic => ph <= ACID_PH,
            Residue::Grime | Residue::Organic => true,
        }
    }

    /// What it takes, in a few words, for the order queue.
    pub fn wants(self) -> &'static str {
        match self {
            Residue::Grime => "any cleaner",
            Residue::Acidic => "a cleaner buffered to pH 10 or higher",
            Residue::Caustic => "a cleaner buffered to pH 4 or lower",
            Residue::Organic => "a cleaner strong enough to kill it",
        }
    }

    /// How a tech describes it: symptoms, never the cure.
    pub fn look(self) -> &'static str {
        match self {
            Residue::Grime => "furred grey with grit and soot",
            Residue::Acidic => "caked in a sour, crumbling crust that eats through gloves",
            Residue::Caustic => "coated in a slick, soapy crust that burns to the touch",
            Residue::Organic => "grown over with something green and damp",
        }
    }

    /// What washes it, said plainly, with one thing that works. The symptom
    /// alone left players guessing at pH thresholds nobody had told them.
    pub fn needs(self) -> &'static str {
        match self {
            Residue::Grime => {
                "It needs a cleaner, anything that scrubs. Drying agent or space cleaner will do."
            }
            Residue::Acidic => {
                "That's acid. It needs a cleaner pushed alkaline, pH 10 or higher. Space cleaner with basic buffer will do."
            }
            Residue::Caustic => {
                "That's caustic. It needs a cleaner pushed acidic, pH 4 or lower. Space cleaner with acidic buffer will do."
            }
            Residue::Organic => {
                "It's alive. It needs a cleaner strong enough to kill it. Sterilizine will do."
            }
        }
    }

    /// The reagent a request is written around. Only reports ever name it, and
    /// only once something was delivered.
    pub fn reference(self) -> &'static str {
        match self {
            Residue::Grime => "space_cleaner",
            Residue::Acidic => "space_cleaner",
            Residue::Caustic => "space_cleaner",
            Residue::Organic => "sterilizine",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_fouls_with_what_most_of_it_is() {
        let mut loads = FilterLoads::default();
        loads.add("air.scrubber.botany", Residue::Organic, 10.0);
        loads.add("air.scrubber.botany", Residue::Acidic, 25.0);
        loads.add("air.scrubber.botany", Residue::Organic, 4.0);
        assert_eq!(loads.total("air.scrubber.botany"), 39.0);
        assert_eq!(loads.dominant("air.scrubber.botany"), Some(Residue::Acidic));
        assert_eq!(loads.dominant("air.scrubber.cargo"), None);
    }

    #[test]
    fn botany_and_cargo_wear_faster_than_the_rest() {
        let tuning = AirTuning::shipped().filters;
        let (botany, botany_residue) = tuning.wear("botany");
        let (cargo, _) = tuning.wear("cargo");
        let (bridge, bridge_residue) = tuning.wear("bridge");
        assert!(botany > bridge && cargo > bridge);
        assert_eq!(botany_residue, Residue::Organic);
        assert_eq!(bridge_residue, Residue::Grime);
        assert!(bridge > 0.0, "every filter wears a little");
    }

    #[test]
    fn a_scrubber_washes_by_spot_name() {
        assert_eq!(service_spot("air.scrubber.botany"), "air.service.botany");
        assert!(is_chemistry("air.scrubber.chemistry_hood"));
        assert!(!is_chemistry("air.scrubber.cargo"));
        assert_eq!(title("air.scrubber.chemistry_hall"), "Chemistry");
    }

    #[test]
    fn every_scrubber_has_somewhere_to_stand() {
        let areas = crate::lab::tb_map::authored_walkable_areas();
        let mut app = App::new();
        app.insert_resource(CrisisSpots::authored())
            .insert_resource(areas)
            .init_resource::<UtilitySpots>()
            .add_systems(Update, place_service_spots);
        app.update();
        let utility = app.world().resource::<UtilitySpots>();
        let areas = crate::lab::tb_map::authored_walkable_areas();
        for (id, at) in CrisisSpots::authored().with_prefix(SCRUBBER_PREFIX) {
            let spot = utility
                .get(&service_spot(id))
                .unwrap_or_else(|| panic!("{id} has no floor in front of it"));
            // The same room as the grille, not the far side of its wall.
            let grille_room = (1..=6).find_map(|step| {
                let out = at.rotation * Vec3::Z * (step as f32 * 0.25);
                areas.room_at(Vec3::new(
                    at.translation.x + out.x,
                    spot.at.y,
                    at.translation.z + out.z,
                ))
            });
            assert!(grille_room.is_some(), "{id} faces no room");
            assert_eq!(
                areas.room_at(spot.at),
                grille_room,
                "{id} is worked from the wrong room"
            );
        }
    }

    /// As the dispenser pours it: at the reagent's own pH.
    fn solution_of(db: &ChemDb, key: &str, units: i32) -> Solution {
        let id = db.reagents.id_of(key).unwrap();
        let mut s = Solution::unbounded();
        let _ = s.add_profiled(id, Units::whole(units), 1.0, db.reagents.get(id).ph);
        s
    }

    #[test]
    fn the_counter_takes_any_wash_that_works_and_nothing_that_does_not() {
        let db = db();
        // `buffered` pH, as dispenser buffer presses move it.
        let grade = |residue, key, buffered: f32| {
            let mut solution = solution_of(&db, key, 10);
            solution.buffer_ph(buffered, 0.0);
            let (outcome, _) = crate::orders::grade(
                crate::orders::Wanted::Remedy(crate::orders::Remedy::Wash(residue)),
                Units::whole(10),
                &solution,
                ContainerKind::Beaker,
                &db,
            );
            assert_eq!(
                outcome == crate::orders::Outcome::Success,
                washing_units(&solution, residue, &db) >= Units::whole(10),
                "the counter and the grille disagree on {key} for {residue:?}"
            );
            outcome
        };
        use crate::orders::Outcome;
        // Every example `Residue::needs` names really works.
        assert_eq!(grade(Residue::Grime, "drying_agent", 0.0), Outcome::Success);
        assert_eq!(
            grade(Residue::Grime, "space_cleaner", 0.0),
            Outcome::Success
        );
        assert_eq!(
            grade(Residue::Organic, "sterilizine", 0.0),
            Outcome::Success
        );
        assert_eq!(
            grade(Residue::Organic, "space_cleaner", 0.0),
            Outcome::Wrong
        );
        // A crust wants a cleaner turned on it with buffers: not a bare base
        // or acid, and not a cleaner left neutral.
        assert_eq!(grade(Residue::Acidic, "space_cleaner", 0.0), Outcome::Wrong);
        assert_eq!(
            grade(Residue::Acidic, "space_cleaner", 3.0),
            Outcome::Success
        );
        assert_eq!(
            grade(Residue::Caustic, "space_cleaner", -3.0),
            Outcome::Success
        );
        assert_eq!(
            grade(Residue::Caustic, "space_cleaner", 3.0),
            Outcome::Wrong
        );
        assert_eq!(grade(Residue::Acidic, "lye", 0.0), Outcome::Wrong);
        assert_eq!(grade(Residue::Acidic, "ammonia", 0.0), Outcome::Wrong);
    }

    #[test]
    fn a_working_wash_sends_engineering_and_their_repair_clears_the_filter() {
        const ID: &str = "air.scrubber.botany";
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(db())
            .add_message::<DeliveryReceipt>()
            .add_message::<EngineeringJobCompleted>()
            .add_message::<IncidentResolved>()
            .init_resource::<FilterLoads>()
            .init_resource::<IncidentLedger>()
            .init_resource::<EngineeringWorkState>()
            .add_systems(Update, (receive_washes, finish_repairs).chain());
        super::super::open_floor(&mut app);
        let scrubber = app
            .world_mut()
            .spawn((
                Scrubber {
                    id: ID.into(),
                    fouled: Some(Residue::Organic),
                },
                Transform::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<EngineeringWorkState>()
            .assets
            .push(EngineeringAsset {
                id: ID.into(),
                spot: service_spot(ID),
                state: EngineeringAssetState::AwaitingSupply,
            });
        let state = |app: &App| {
            app.world()
                .resource::<EngineeringWorkState>()
                .asset(ID)
                .map(|asset| asset.state)
        };
        let deliver = |app: &mut App, key: &str| {
            let accepted = solution_of(app.world().resource::<ChemDb>(), key, 10);
            app.world_mut().write_message(DeliveryReceipt {
                id: 1,
                recipient: "Tech Lindqvist".into(),
                supplier: None,
                accepted,
                claimed_label: String::new(),
                request: format!("{REQUEST}{ID}"),
                report: None,
            });
            app.update();
        };

        deliver(&mut app, "space_cleaner");
        assert!(
            state(&app) == Some(EngineeringAssetState::AwaitingSupply),
            "wiping is not killing: nobody is sent"
        );
        assert!(
            app.world()
                .resource::<IncidentLedger>()
                .active()
                .next()
                .is_none(),
            "waiting on Chemistry holds no incident"
        );

        deliver(&mut app, "sterilizine");
        assert!(matches!(
            state(&app),
            Some(EngineeringAssetState::Faulted { .. })
        ));
        assert!(app
            .world()
            .get::<Scrubber>(scrubber)
            .unwrap()
            .fouled
            .is_some());

        app.world_mut().write_message(EngineeringJobCompleted {
            worker: scrubber,
            asset_id: ID.into(),
            kind: "engineering.repair".into(),
            risk: Normalized::new(0.0).unwrap(),
        });
        app.update();
        assert_eq!(app.world().get::<Scrubber>(scrubber).unwrap().fouled, None);
        assert_eq!(state(&app), None, "the scrubber leaves the board");
        assert!(
            app.world()
                .resource::<IncidentLedger>()
                .active()
                .next()
                .is_none(),
            "the fault is closed"
        );
    }

    #[test]
    fn the_filter_schedule_builds_without_query_conflicts() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<DeliveryReceipt>()
            .add_message::<EngineeringJobCompleted>()
            .add_message::<IncidentResolved>()
            .add_message::<FromClient<ApplyHeldRequested>>()
            .init_resource::<FilterLoads>()
            .init_resource::<CrisisSpots>()
            .add_systems(
                Update,
                (
                    keep_scrubbers,
                    place_service_spots,
                    load_filters,
                    ask_for_washes,
                    receive_washes,
                    finish_repairs,
                    wash_by_hand,
                )
                    .chain(),
            );
        super::super::open_floor(&mut app);
        app.update();
    }

    fn db() -> crate::chem_data::ChemDb {
        crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        )
    }

    #[test]
    fn the_chemistry_decides_what_washes_each_residue() {
        let db = db();
        let washes = |residue: Residue, key: &str| {
            residue.washed_by(db.reagents.get(db.reagents.id_of(key).unwrap()))
        };
        assert!(washes(Residue::Grime, "space_cleaner"));
        assert!(!washes(Residue::Grime, "water"));
        // A crust takes a cleaner; the pH half is `ph_ok`, on the mixture.
        assert!(washes(Residue::Acidic, "space_cleaner"));
        assert!(!washes(Residue::Acidic, "lye"), "a bare base is no cleaner");
        assert!(!washes(Residue::Caustic, "sulphuric_acid"));
        assert!(Residue::Acidic.ph_ok(BASE_PH) && !Residue::Acidic.ph_ok(7.0));
        assert!(Residue::Caustic.ph_ok(ACID_PH) && !Residue::Caustic.ph_ok(7.0));
        assert!(washes(Residue::Organic, "sterilizine"));
        assert!(
            !washes(Residue::Organic, "space_cleaner"),
            "wiping is not killing"
        );
        assert!(!washes(Residue::Organic, "absorbent_powder"));
    }

    #[test]
    fn every_residue_has_a_reference_wash_and_a_way_to_make_it() {
        let db = db();
        for residue in Residue::ALL {
            let id = db
                .reagents
                .id_of(residue.reference())
                .unwrap_or_else(|| panic!("{residue:?} names an unknown reagent"));
            assert!(
                residue.washed_by(db.reagents.get(id)),
                "{residue:?}'s own reference does not wash it"
            );
        }
    }

    #[test]
    fn acid_smoke_cakes_acid_and_ordinary_smoke_leaves_grime() {
        let db = db();
        let left = |key: &str| Residue::left_by(db.reagents.get(db.reagents.id_of(key).unwrap()));
        assert_eq!(left("sulphuric_acid"), Residue::Acidic);
        assert_eq!(left("ammonia"), Residue::Caustic);
        assert_eq!(left("water"), Residue::Grime);
    }
}
