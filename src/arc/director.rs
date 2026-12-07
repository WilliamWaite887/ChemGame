//! Stability-directed admission of simultaneous antagonist arcs
//! (`docs/antagonist-expansion-plan.md` section 18, packet M0).
//!
//! `assign_campaign`/`reroll_campaign` still start a career's first arc and
//! replace a roster whose arcs have all ended. This module (M3) adds the
//! rest: as stability falls it admits more antagonists beside the live ones,
//! one of each type, and it frees a resolved arc's slot after the quiet
//! interval.
//! [`decide`] is the whole rule, pure, and every verdict and action is written
//! to `rosterlog.txt`.
//!
//! The band ceilings are ceilings, not quotas: an open slot never spawns
//! anything by itself. Clocks tick on virtual time, so the singleplayer pause
//! stops them and a save/reload resumes them where they were.
//!
//! The lab's workload also sets the restock retry pace and controls background
//! use of department stock. Consumption runs after the frame's physical work.

mod stock_consumption;
mod stock_pacing;

#[cfg(test)]
pub(crate) use stock_consumption::install_soak_stock_consumption;
pub(crate) use stock_consumption::{ApplyStockConsumption, StockConsumption, StockConsumptionSave};
pub use stock_pacing::DirectorPhase;

use std::collections::HashMap;
use std::fs::File;
use std::time::Instant;

use bevy::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use super::{AntagId, ArcOutcome, Campaign, CampaignArc, CampaignId, Reveal};
use crate::instability::StabilityBand;
use crate::player::Chemist;
use crate::shift::CareerStage;

/// Supplies apply the director's command after its decisions this frame.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DirectorDecisions;

/// A lower band must hold this long before its extra slot counts.
pub const BAND_SETTLE_SECONDS: f32 = 60.0;
// ponytail: both raised after the 2026-12-03 playtest, where every freed slot
// refilled one second after a 90 s quiet. Untuned beyond that.
/// Minimum gap between two major arrivals.
pub const ARRIVAL_SPACING_SECONDS: f32 = 300.0;
/// Quiet after any major arc resolves, before a freed slot or a fresh
/// roster (`arc::reroll_campaign`) takes another.
pub const QUIET_AFTER_RESOLUTION_SECONDS: f32 = 240.0;
/// How long an antagonist that just resolved is kept from walking back in
/// through a freed slot.
pub const SAME_TYPE_RETURN_SECONDS: f32 = 300.0;
/// Resolved arcs remembered for variety and the log; unresolved ones are
/// never trimmed.
const HISTORY_LEN: usize = 8;
const SNAPSHOT_SECONDS: f32 = 20.0;
const VERDICT_SECONDS: f32 = 1.0;

// ponytail: opening thresholds are untuned starting values; move to RON once
// William has played a few fresh saves.
/// Station time (see `instability::advance_station`: it only runs once the lab
/// has been opened) a new save gets before its story starts.
pub const GRACE_AGE_SECONDS: u32 = 12 * 60;
/// Deliveries the player must also have made before the opening ends.
pub const GRACE_DELIVERIES: u32 = 4;
/// The opening ends here regardless, so a struggling player still gets a story.
pub const GRACE_MAX_AGE_SECONDS: u32 = 30 * 60;

/// The director's opening: no antagonist is rolled, no minor thread visits
/// and no lab hazard fires. Ends at the later of [`GRACE_AGE_SECONDS`] and
/// [`GRACE_DELIVERIES`], or at [`GRACE_MAX_AGE_SECONDS`]. Derived from saved
/// career totals, so it needs no save field of its own.
pub fn opening(shift: &crate::orders::Shift) -> bool {
    let age = shift.station_age_seconds;
    age < GRACE_MAX_AGE_SECONDS && (age < GRACE_AGE_SECONDS || shift.succeeded < GRACE_DELIVERIES)
}

pub(crate) fn pilot_restock_open(shift: &crate::orders::Shift) -> bool {
    shift.accepting_orders && !shift.evacuated && !opening(shift)
}

/// Most unresolved major arcs permitted. A worse band admits more: falling
/// stability is a consequence, never relief. `Evacuating` admits nothing.
///
/// A career further along carries more stories at once, but only into a calm
/// lab (`cruising`, the director's Comfort). Handed out on delivery count
/// alone, the 10th delivery in the 2026-12-03 playtest let the Spy in beside a
/// Blob the player was already fighting, and an experienced player was
/// overwhelmed.
pub fn ceiling(band: StabilityBand, stage: CareerStage, cruising: bool) -> usize {
    let grown = match stage {
        _ if !cruising => 1,
        CareerStage::Fundamentals => 1,
        CareerStage::Intermediate => 2,
        CareerStage::Advanced | CareerStage::Expert | CareerStage::Mastery => 3,
    };
    let pressure = match band {
        StabilityBand::Stable => 0,
        StabilityBand::Strained => 1,
        StabilityBand::Unstable => 2,
        StabilityBand::Critical => 4,
        StabilityBand::Evacuating => return 0,
    };
    (grown + pressure).min(AntagId::ALL.len())
}

/// Whether the players know this story is happening: crew have reported
/// seeing it (a witness only ever follows a sighting), the station suspects
/// or named it, or evidence exposed a step. Only a known arc weighs on the
/// director's load; one nobody has noticed is still free to be joined by
/// another. All three are saved.
pub fn known_to_player(arc: &CampaignArc) -> bool {
    arc.incident.is_some() || arc.sighted || arc.reveal != Reveal::Hidden || !arc.exposed.is_empty()
}

// ponytail: untuned load tables, indexed by live arcs (3 = three or more).
/// Shelf request retry pressure per live antagonist arc.
const LOAD_RESTOCK: [f32; 4] = [1.25, 1.0, 0.75, 0.6];
/// The gap between ordinary orders per live antagonist arc. See
/// `shift::current_rules` for the clamp that keeps this from ever relieving
/// a struggling station.
const LOAD_GAP: [f32; 4] = [0.85, 1.0, 1.3, 1.6];

fn load_restock(arcs: u8) -> f32 {
    LOAD_RESTOCK[usize::from(arcs).min(LOAD_RESTOCK.len() - 1)]
}

pub fn load_gap(arcs: u8) -> f32 {
    LOAD_GAP[usize::from(arcs).min(LOAD_GAP.len() - 1)]
}

/// Accident risk while the station is cruising (the director's Comfort on a
/// Stable station): Left 4 Dead's horde for a team doing too well.
// ponytail: untuned.
const COMFORT_RISK: f32 = 1.5;

/// How many arcs may run an immediate high-attention attack, escape or
/// countdown at once: one solo, two in co-op. Schedules pressure, never arc
/// existence; see [`PressureLeases`].
pub fn pressure_budget(chemists: usize) -> usize {
    if chemists > 1 {
        2
    } else {
        1
    }
}

/// Arcs currently running their urgent phase: the Spy's relay transmitting,
/// the Blob budding through a department door. A module asks
/// [`PressureLeases::room_for`] before starting one; without room it waits in
/// plain sight at its preparation step, so nothing completes offscreen while
/// deferred. Each hold is bounded by its own countdown, so none starves.
///
/// Host-only and not saved: each module re-declares its hold every frame
/// with [`PressureLeases::set`], which rebuilds this after a reload.
/// `update_director` drops the holds of resolved arcs, and closes the budget
/// to newcomers while the station relaxes after a peak the players won.
#[derive(Resource, Default, Debug)]
pub struct PressureLeases {
    held: Vec<CampaignId>,
    relaxing: bool,
}

impl PressureLeases {
    /// Whether `id` may run (or keep running) its urgent phase now.
    pub fn room_for(&self, id: CampaignId, chemists: usize) -> bool {
        self.held.contains(&id) || !self.relaxing && self.held.len() < pressure_budget(chemists)
    }

    /// Declares whether `id` is in its urgent phase this frame.
    pub fn set(&mut self, id: CampaignId, urgent: bool) {
        let held = self.held.contains(&id);
        if urgent && !held {
            self.held.push(id);
        } else if !urgent && held {
            self.held.retain(|&h| h != id);
        }
    }
}

/// Why another arc cannot arrive right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Evacuating,
    Paused,
    /// The service sign is down. Nothing new arrives into a closed lab; the
    /// arcs already running carry on.
    ShopClosed,
    /// A resolved arc still holds its roster slot: its ending report and the
    /// re-roll cooldown are still playing out.
    EndingPending,
    AtCeiling,
    /// The station is relaxing after a peak the players resolved.
    Relaxing,
    /// The players are in a peak that has not cost stability. A stumble
    /// releases it: a mistake never holds a story back.
    Peaking,
    BandSettling,
    ArrivalSpacing,
    Quiet,
    AlreadyActive,
    SiteConflict,
    /// Nothing is running: bringing in a fresh arc is the re-roll's job.
    NoLiveArc,
    /// Every eligible antagonist is already here, just left, or clashes.
    NoCandidate,
}

/// What the director should do this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Resolved arcs have sat through the quiet interval beside a live one:
    /// free their slots.
    Retire,
    /// Any of these may arrive now; the caller picks one.
    Admit(Vec<AntagId>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arrival {
    pub id: CampaignId,
    pub antag: AntagId,
    pub outcome: Option<ArcOutcome>,
}

/// Authority-only, saved in `progress.ron`. Never replicated.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Admission {
    /// Next unused campaign id, monotonic across the career. `0` until the
    /// first arc is seen.
    pub next_id: u64,
    pub band: StabilityBand,
    pub band_seconds: f32,
    /// `None` = never happened this career.
    pub since_arrival: Option<f32>,
    pub since_resolution: Option<f32>,
    pub history: Vec<Arrival>,
    /// The antagonist whose arc resolved most recently. It does not come
    /// straight back through a freed slot.
    pub last_resolved: Option<AntagId>,
    /// How far the career has got, which raises the ceiling. Derived from
    /// saved totals every frame by `update_director`, so never saved itself.
    #[serde(skip)]
    pub stage: CareerStage,
    /// The director is in Comfort, which opens the stage's extra slots.
    /// Mirrored every frame by `update_director`, like `stage`.
    #[serde(skip)]
    pub cruising: bool,
    /// The service sign is down. Mirrored every frame by `update_director`.
    #[serde(skip)]
    pub shop_closed: bool,
}

impl Admission {
    /// Advances the clocks by `dt` and folds in the roster as it is now.
    /// Returns what changed, as log text.
    pub fn observe(
        &mut self,
        dt: f32,
        band: StabilityBand,
        arcs: &[(CampaignId, AntagId, Option<ArcOutcome>)],
    ) -> Vec<String> {
        let mut events = Vec::new();
        if band == self.band {
            self.band_seconds += dt;
        } else {
            events.push(format!("band {:?}->{:?}", self.band, band));
            self.band = band;
            self.band_seconds = 0.0;
        }
        for clock in [&mut self.since_arrival, &mut self.since_resolution]
            .into_iter()
            .flatten()
        {
            *clock += dt;
        }
        for &(id, antag, outcome) in arcs {
            self.next_id = self.next_id.max(id.0.saturating_add(1));
            match self.history.iter_mut().find(|seen| seen.id == id) {
                None => {
                    self.history.push(Arrival { id, antag, outcome });
                    self.since_arrival = Some(0.0);
                    events.push(format!("arrival campaign=#{} antag={antag:?}", id.0));
                }
                Some(seen) if seen.outcome.is_none() && outcome.is_some() => {
                    seen.outcome = outcome;
                    self.since_resolution = Some(0.0);
                    self.last_resolved = Some(antag);
                    events.push(format!(
                        "resolved campaign=#{} antag={antag:?} outcome={outcome:?}",
                        id.0
                    ));
                }
                Some(_) => {}
            }
        }
        while self.history.len() > HISTORY_LEN {
            let Some(oldest) = self.history.iter().position(|a| a.outcome.is_some()) else {
                break;
            };
            self.history.remove(oldest);
        }
        events
    }

    /// Station-wide conditions for any new arrival.
    pub fn station_gate(
        &self,
        unresolved: usize,
        paused: bool,
        ending_pending: bool,
    ) -> Result<(), Rejection> {
        let waiting = |clock: Option<f32>, needed: f32| clock.is_some_and(|t| t < needed);
        if self.band == StabilityBand::Evacuating {
            Err(Rejection::Evacuating)
        } else if paused {
            Err(Rejection::Paused)
        } else if self.shop_closed {
            Err(Rejection::ShopClosed)
        } else if ending_pending {
            Err(Rejection::EndingPending)
        } else if unresolved >= ceiling(self.band, self.stage, self.cruising) {
            Err(Rejection::AtCeiling)
        } else if self.band_seconds < BAND_SETTLE_SECONDS {
            Err(Rejection::BandSettling)
        } else if waiting(self.since_arrival, ARRIVAL_SPACING_SECONDS) {
            Err(Rejection::ArrivalSpacing)
        } else if waiting(self.since_resolution, QUIET_AFTER_RESOLUTION_SECONDS) {
            Err(Rejection::Quiet)
        } else {
            Ok(())
        }
    }
}

/// Two antagonists' sites closer than this share a place: an arrival never
/// stages its encounter on top of a live arc's. The Cult's altar and the
/// Blob's tree-A doorway growth are 2.4 m apart.
pub const CLAIM_METRES: f32 = 3.0;

/// Where each antagonist's content stands, as alternative layouts it could
/// use: one per spawn tree for the Blob, one for everything else. A live arc
/// lists only the layout it is using. No entry claims nothing.
pub type Claims = HashMap<AntagId, Vec<Vec<Vec3>>>;

/// Whether `mine` keeps its distance from every layout of every `active` arc.
pub fn clear_of(mine: &[Vec3], active: &[AntagId], claims: &Claims) -> bool {
    active
        .iter()
        .filter_map(|antag| claims.get(antag))
        .flatten()
        .all(|theirs| {
            !mine.iter().any(|at| {
                theirs
                    .iter()
                    .any(|other| at.distance(*other) < CLAIM_METRES)
            })
        })
}

/// Whether `antag` could join the unresolved `active` arcs.
pub fn candidate(antag: AntagId, active: &[AntagId], claims: &Claims) -> Result<(), Rejection> {
    if active.contains(&antag) {
        return Err(Rejection::AlreadyActive);
    }
    let layouts = claims.get(&antag).map_or(&[][..], Vec::as_slice);
    if !layouts.is_empty() && !layouts.iter().any(|mine| clear_of(mine, active, claims)) {
        return Err(Rejection::SiteConflict);
    }
    Ok(())
}

/// The director's whole rule. `arcs` is the roster as it is now; `eligible`
/// is what may arrive beside a live arc (see `arc::rollable`).
///
/// A freed slot needs the quiet interval first. An arrival needs a live arc
/// to join, every station gate open, and a candidate that is not the
/// antagonist that just left. Stability recovering never removes a live arc:
/// the ceiling only stops arrivals.
pub fn decide(
    state: &Admission,
    arcs: &[(CampaignId, AntagId, Option<ArcOutcome>)],
    paused: bool,
    eligible: &[AntagId],
    claims: &Claims,
) -> Result<Decision, Rejection> {
    let active: Vec<AntagId> = arcs
        .iter()
        .filter(|arc| arc.2.is_none())
        .map(|arc| arc.1)
        .collect();
    if active.is_empty() {
        return Err(Rejection::NoLiveArc);
    }
    let ending_pending = active.len() < arcs.len();
    if ending_pending
        && state
            .since_resolution
            .is_none_or(|t| t >= QUIET_AFTER_RESOLUTION_SECONDS)
    {
        return Ok(Decision::Retire);
    }
    state.station_gate(active.len(), paused, ending_pending)?;
    let ready: Vec<AntagId> = eligible
        .iter()
        .copied()
        .filter(|&antag| {
            Some(antag) != state.last_resolved
                || state
                    .since_resolution
                    .is_none_or(|t| t >= SAME_TYPE_RETURN_SECONDS)
        })
        .filter(|&antag| candidate(antag, &active, claims).is_ok())
        .collect();
    if ready.is_empty() {
        return Err(Rejection::NoCandidate);
    }
    Ok(Decision::Admit(ready))
}

// ---------------------------------------------------------------------------
// Live tracking and rosterlog.txt
// ---------------------------------------------------------------------------

pub(super) fn register(app: &mut App) {
    init_resources(app);
    stock_consumption::register(app);
    app.add_systems(OnEnter(crate::AppState::Playing), stock_pacing::reset)
        .add_systems(
            Update,
            update_director
                .in_set(DirectorDecisions)
                .after(super::reroll_campaign)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

fn init_resources(app: &mut App) {
    app.init_resource::<Admission>()
        .init_resource::<RosterLog>()
        .init_resource::<PressureLeases>()
        .init_resource::<stock_pacing::StockPacing>();
}

/// Installs the actual director in a headless order fixture. Missing campaign
/// and map data disable admission only; stock pacing is the production path.
#[cfg(test)]
pub(crate) fn install_soak_director(app: &mut App) {
    init_resources(app);
    app.add_systems(Update, update_director.in_set(DirectorDecisions));
}

#[cfg(test)]
pub(crate) fn stock_pacing_diagnostics(world: &World) -> (&'static str, f32) {
    let pacing = world.resource::<stock_pacing::StockPacing>();
    let supplies = world.resource::<crate::utility_ai::DepartmentSupplies>();
    (pacing.mode(), supplies.restock_retry_multiplier())
}

/// Where each antagonist's authored content stands on this map. `blob_core`
/// is the spawn a live Blob grew from; without one, every tree is an option.
/// The Cult claims its encounter markers, not the cosmetic scars.
pub(crate) fn claims(
    spots: &crate::lab::CrisisSpots,
    blob: Option<&crate::blob::Script>,
    blob_core: Option<usize>,
    spy: Option<&crate::spy::Script>,
) -> Claims {
    let at = |names: &mut dyn Iterator<Item = &str>| -> Vec<Vec3> {
        names
            .filter_map(|name| spots.get(name))
            .map(|t| t.translation)
            .collect()
    };
    let mut claims = Claims::new();
    claims.insert(
        AntagId::Ai,
        vec![at(&mut crate::rogue_ai::CLAIMED.iter().copied())],
    );
    let cult: Vec<Vec3> = spots
        .with_prefix("cult.")
        .into_iter()
        .filter(|(id, _)| !id.starts_with("cult.scar."))
        .map(|(_, t)| t.translation)
        .collect();
    claims.insert(AntagId::Cult, vec![cult]);
    let changeling = spots
        .with_prefix("changeling.")
        .into_iter()
        .map(|(_, t)| t.translation)
        .collect();
    claims.insert(AntagId::Changeling, vec![changeling]);
    if let Some(blob) = blob {
        let cores = blob_core.map_or_else(|| blob.cores(), |core| vec![core]);
        let trees = cores
            .into_iter()
            .map(|core| at(&mut blob.tree_spots(core).into_iter()))
            .collect();
        claims.insert(AntagId::Blob, trees);
    }
    if let Some(spy) = spy {
        claims.insert(
            AntagId::Spy,
            // Departure is shared transit through Cargo Receiving, not a
            // planted fixture or an exclusive encounter. Reserving it would
            // prevent the Spy and Changeling from sharing the station.
            vec![at(&mut spy
                .sites
                .iter()
                .filter(|site| site.role != crate::spy::SiteRole::Departure)
                .map(|site| site.spot.as_str()))],
        );
    }
    claims
}

#[derive(Resource, Default)]
struct RosterLog {
    file: Option<File>,
    started: Option<Instant>,
    snapshot_due: f32,
    verdict_due: f32,
    last_verdict: String,
}

impl RosterLog {
    fn write(&mut self, line: &str) {
        if let Some(file) = &mut self.file {
            crate::game_log::write_stamped(file, self.started, line);
        }
    }
}

/// The arc script, plus what decides a site conflict: the map, the two
/// scripts with authored sites, and which tree a live Blob grew.
type Scripts<'w> = (
    Option<Res<'w, super::Script>>,
    Option<Res<'w, crate::blob::Script>>,
    Option<Res<'w, crate::spy::Script>>,
    Option<Res<'w, crate::lab::CrisisSpots>>,
    Option<Res<'w, crate::blob::BlobProgress>>,
);

#[allow(clippy::too_many_arguments)]
fn update_director(
    time: Res<Time<Virtual>>,
    campaign: Option<ResMut<Campaign>>,
    stability: Option<Res<crate::instability::Instability>>,
    slot: Option<Res<crate::saves::SaveSlot>>,
    (arc_script, blob, spy, spots, blob_progress): Scripts,
    mut shift: ResMut<crate::orders::Shift>,
    chemists: Query<Option<&crate::body::Body>, With<Chemist>>,
    mut state: ResMut<Admission>,
    mut log: ResMut<RosterLog>,
    mut leases: ResMut<PressureLeases>,
    ai_ready: Option<Res<crate::rogue_ai::AiReady>>,
    mut pacing: ResMut<stock_pacing::StockPacing>,
    requests: stock_pacing::Requests,
    (supplies, problems): (
        Option<ResMut<crate::utility_ai::DepartmentSupplies>>,
        Option<ResMut<crate::utility_ai::DepartmentProblemDirector>>,
    ),
    map_ready: Option<Res<crate::lab::MapReady>>,
    mut stability_events: MessageReader<crate::instability::StabilityEvent>,
) {
    // A resolved module may no longer release its lease. Clean it before the
    // pacing decision, including while admission is at its ceiling or quiet.
    if let Some(campaign) = campaign.as_deref() {
        leases.held.retain(|id| {
            campaign
                .arcs()
                .any(|arc| arc.id == *id && arc.outcome.is_none())
        });
    }
    // Order pacing and restock retries read this; written only on change,
    // since `Shift` is replicated on change.
    let concurrent = campaign.as_deref().map_or(0, |campaign| {
        let live = campaign.arcs().filter(|arc| arc.outcome.is_none()).count();
        live.min(u8::MAX as usize) as u8
    });
    if shift.concurrent_arcs != concurrent {
        shift.concurrent_arcs = concurrent;
    }
    // Any loss of stability is a mistake, and a mistake never buys a rest.
    let stumbled = stability_events.read().fold(false, |any, event| {
        any | (crate::instability::event_delta(event) < 0.0)
    });
    let known_arcs = campaign.as_deref().map_or(0, |campaign| {
        campaign
            .arcs()
            .filter(|arc| arc.outcome.is_none() && known_to_player(arc))
            .count()
    });
    let hurt = chemists
        .iter()
        .flatten()
        .map(|body| (body.0.damage.total().as_f32() / chem_sim::COLLAPSE.as_f32()).clamp(0.0, 1.0))
        .fold(0.0, f32::max);
    let load = stock_pacing::Load {
        work: requests.measure(),
        known_arcs,
        hurt,
    };
    let previous_mode = pacing.mode();
    let multiplier = pacing.advance(
        time.delta_secs(),
        load,
        !leases.held.is_empty(),
        shift.accepting_orders && !opening(&shift),
        stumbled,
    );
    let phase = pacing.phase();
    if shift.director_phase != phase {
        shift.director_phase = phase;
    }
    leases.relaxing = phase == DirectorPhase::Relax;
    if let Some(mut supplies) = supplies {
        supplies.set_restock_pressure(multiplier * load_restock(concurrent));
    }
    if let Some(mut problems) = problems {
        let cruising =
            phase == DirectorPhase::Comfort && shift.stability_band == StabilityBand::Stable;
        problems.set_comfort_risk(if cruising { COMFORT_RISK } else { 1.0 });
    }
    // Recipes never move the ceiling: Mastery shares Advanced's.
    state.stage = CareerStage::from_progress(shift.succeeded, 0, 0);
    state.cruising = phase == DirectorPhase::Comfort;
    state.shop_closed = !shift.accepting_orders;

    // Site claims still require the loaded map. Neither this nor any later
    // admission rejection can prevent the restock pacing above.
    let (Some(mut campaign), Some(stability), Some(spots), Some(blob_progress), Some(_)) =
        (campaign, stability, spots, blob_progress, map_ready)
    else {
        return;
    };
    let arcs: Vec<_> = campaign
        .arcs()
        .map(|arc| (arc.id, arc.antag, arc.outcome))
        .collect();
    let events = state.observe(time.delta_secs(), stability.band, &arcs);
    let unresolved: Vec<_> = arcs.iter().filter(|a| a.2.is_none()).collect();

    if log.started.is_none() {
        log.started = Some(Instant::now());
        log.file = crate::game_log::open_truncated("rosterlog.txt");
        let header = super::debug_log::header("Roster director", slot.as_deref());
        log.write(&header);
        log.write("VERDICT = the director's answer now (decision=Retire/Admit acts). EVENT = arrival/resolution/band change/action. SNAP = periodic clocks. t is game seconds.");
    }
    let now = time.elapsed_secs();
    if previous_mode != pacing.mode() {
        log.write(&format!(
            "PACING t={now:.1}s mode={} multiplier={multiplier:.3} intensity={:.2}",
            pacing.mode(),
            pacing.intensity(),
        ));
    }
    for event in &events {
        log.write(&format!("EVENT t={now:.1}s {event}"));
    }

    if events.is_empty() && now < log.verdict_due {
        return;
    }
    log.verdict_due = now + VERDICT_SECONDS;
    let active: Vec<_> = unresolved.iter().map(|a| a.1).collect();
    let gate = state.station_gate(
        unresolved.len(),
        time.is_paused(),
        unresolved.len() < arcs.len(),
    );
    let blob_core = campaign
        .active_by_antag(AntagId::Blob)
        .filter(|arc| arc.outcome.is_none() && blob_progress.campaign == Some(arc.id))
        .and(blob_progress.run.as_ref())
        .map(|run| run.core);
    let claims = claims(&spots, blob.as_deref(), blob_core, spy.as_deref());
    let mut eligible = arc_script
        .as_deref()
        .map(super::rollable)
        .unwrap_or_default();
    super::gate_ai(&mut eligible, ai_ready.as_deref());
    let decision = match decide(&state, &arcs, time.is_paused(), &eligible, &claims) {
        // A breather the players earned is no time for a new story.
        Ok(Decision::Admit(_)) if leases.relaxing => Err(Rejection::Relaxing),
        Ok(Decision::Admit(_)) if pacing.holds_arrivals() => Err(Rejection::Peaking),
        decision => decision,
    };
    match &decision {
        Ok(Decision::Retire) => {
            campaign.retire_resolved();
            log.write(&format!(
                "EVENT t={now:.1}s retired resolved arcs; slots free"
            ));
        }
        Ok(Decision::Admit(ready)) => {
            if let (Some(script), Some(&antag)) =
                (arc_script.as_deref(), ready.choose(&mut rand::rng()))
            {
                let steps = script
                    .antagonist(antag)
                    .map_or(0, |def| def.counter_steps.len());
                let id = campaign.begin(antag, steps, super::lifecycle_for(antag));
                campaign.max_active = campaign.max_active.max(campaign.active.len());
                info!("director: {antag:?} arrives as campaign #{}", id.0);
                log.write(&format!(
                    "EVENT t={now:.1}s admitted campaign=#{} antag={antag:?} from {ready:?}",
                    id.0
                ));
            }
        }
        Err(_) => {}
    }
    let candidates: Vec<_> = AntagId::ALL
        .iter()
        .map(|&antag| match candidate(antag, &active, &claims) {
            Ok(()) => format!("{antag:?}:ok"),
            Err(why) => format!("{antag:?}:{why:?}"),
        })
        .collect();
    let ids: Vec<_> = unresolved
        .iter()
        .map(|(id, antag, _)| format!("#{} {antag:?}", id.0))
        .collect();
    let urgent: Vec<_> = leases.held.iter().map(|id| format!("#{}", id.0)).collect();
    let verdict = format!(
        "band={:?} ceiling={} unresolved=[{}] urgent=[{}] gate={} candidates=[{}] decision={}",
        state.band,
        ceiling(state.band, state.stage, state.cruising),
        ids.join(", "),
        urgent.join(", "),
        gate.map_or_else(|why| format!("{why:?}"), |()| "open".into()),
        candidates.join(" "),
        decision.map_or_else(|why| format!("{why:?}"), |d| format!("{d:?}")),
    );
    if verdict != log.last_verdict {
        log.write(&format!(
            "VERDICT t={now:.1}s stability={:.0} {verdict}",
            stability.value
        ));
        log.last_verdict = verdict;
    }

    if now < log.snapshot_due {
        return;
    }
    log.snapshot_due = now + SNAPSHOT_SECONDS;
    let clock = |c: Option<f32>| c.map_or("never".to_string(), |t| format!("{t:.0}s"));
    let history: Vec<_> = state
        .history
        .iter()
        .map(|a| format!("#{} {:?} {:?}", a.id.0, a.antag, a.outcome))
        .collect();
    let chemists = chemists.iter().count();
    let snap = format!(
        "SNAP t={now:.1}s stability={:.0} band={:?} for {:.0}s | chemists={} pressure_budget={} | stock_pacing={} multiplier={multiplier:.3} intensity={:.2} known_arcs={known_arcs} hurt={hurt:.2} | next_id={} since_arrival={} since_resolution={} | history=[{}]",
        stability.value,
        state.band,
        state.band_seconds,
        chemists,
        pressure_budget(chemists),
        pacing.mode(),
        pacing.intensity(),
        state.next_id,
        clock(state.since_arrival),
        clock(state.since_resolution),
        history.join(", "),
    );
    log.write(&snap);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(band: StabilityBand) -> Admission {
        Admission {
            band,
            band_seconds: BAND_SETTLE_SECONDS,
            ..default()
        }
    }

    #[test]
    fn ceilings_rise_as_stability_falls_and_evacuation_admits_nothing() {
        use StabilityBand::*;
        for cruising in [false, true] {
            let caps: Vec<_> = [Stable, Strained, Unstable, Critical, Evacuating]
                .map(|band| ceiling(band, CareerStage::Fundamentals, cruising))
                .into();
            assert_eq!(caps, [1, 2, 3, 5, 0]);
        }
    }

    #[test]
    fn a_career_further_along_carries_more_stories_only_into_a_calm_lab() {
        use CareerStage::*;
        use StabilityBand::*;
        let stages = [Fundamentals, Intermediate, Advanced, Expert, Mastery];
        assert_eq!(
            stages.map(|stage| ceiling(Stable, stage, true)),
            [1, 2, 3, 3, 3]
        );
        assert_eq!(
            stages.map(|stage| ceiling(Stable, stage, false)),
            [1, 1, 1, 1, 1]
        );
        for cruising in [false, true] {
            for stage in stages {
                let caps = [Stable, Strained, Unstable, Critical]
                    .map(|band| ceiling(band, stage, cruising));
                assert!(
                    caps.windows(2).all(|pair| pair[0] <= pair[1]),
                    "{stage:?} cruising={cruising}: {caps:?}"
                );
                assert_eq!(ceiling(Evacuating, stage, cruising), 0);
            }
        }
        assert_eq!(ceiling(Critical, Mastery, true), AntagId::ALL.len());
    }

    #[test]
    fn a_second_story_waits_for_a_calm_station() {
        let mut state = settled(StabilityBand::Stable);
        state.stage = CareerStage::Intermediate;
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::AtCeiling)
        );
        state.cruising = true;
        assert_eq!(state.station_gate(1, false, false), Ok(()));
    }

    #[test]
    fn a_closed_shop_admits_nobody() {
        let mut state = settled(StabilityBand::Critical);
        assert_eq!(state.station_gate(0, false, false), Ok(()));
        state.shop_closed = true;
        assert_eq!(
            state.station_gate(0, false, false),
            Err(Rejection::ShopClosed)
        );
    }

    #[test]
    fn only_a_story_the_players_have_noticed_counts_as_known() {
        let campaign = Campaign::new(AntagId::Blob, super::super::Mode::Chemist, 3);
        let hidden = campaign.arcs().next().unwrap().clone();
        assert!(!known_to_player(&hidden));
        let mut sighted = hidden.clone();
        sighted.sighted = true;
        let mut suspected = hidden.clone();
        suspected.reveal = Reveal::Suspected;
        let mut exposed = hidden.clone();
        exposed.exposed.push("vent".into());
        for arc in [sighted, suspected, exposed] {
            assert!(known_to_player(&arc), "{arc:?}");
        }
    }

    #[test]
    fn opening_ends_at_the_later_of_time_and_deliveries_or_the_hard_cap() {
        let shift = |age: u32, succeeded: u32| crate::orders::Shift {
            station_age_seconds: age,
            succeeded,
            ..default()
        };
        assert!(opening(&shift(0, 0)));
        assert!(
            opening(&shift(GRACE_AGE_SECONDS - 1, 50)),
            "time not yet up"
        );
        assert!(
            opening(&shift(GRACE_AGE_SECONDS, GRACE_DELIVERIES - 1)),
            "too few deliveries"
        );
        assert!(!opening(&shift(GRACE_AGE_SECONDS, GRACE_DELIVERIES)));
        assert!(!opening(&shift(GRACE_MAX_AGE_SECONDS, 0)), "the hard cap");
    }

    #[test]
    fn load_tables_make_room_for_stories_and_fill_the_quiet() {
        assert_eq!(
            [0, 1, 2, 3, 9].map(load_restock),
            [1.25, 1.0, 0.75, 0.6, 0.6]
        );
        assert_eq!([0, 1, 2, 3, 9].map(load_gap), [0.85, 1.0, 1.3, 1.6, 1.6]);
    }

    #[test]
    fn relief_never_makes_a_struggling_station_calmer_than_a_healthy_one() {
        use StabilityBand::*;
        let config: crate::orders::OrderConfig =
            ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap();
        let gap = |band, arcs| {
            let shift = crate::orders::Shift {
                stability_band: band,
                concurrent_arcs: arcs,
                ..default()
            };
            crate::shift::current_rules(&config, &shift).gap_seconds.0
        };
        for arcs in 0..=4 {
            let gaps = [Stable, Strained, Unstable, Critical].map(|band| gap(band, arcs));
            assert!(
                gaps.windows(2).all(|pair| pair[0] >= pair[1]),
                "{arcs} arcs: {gaps:?}"
            );
            for band in [Strained, Unstable, Critical] {
                assert!(
                    gap(band, arcs) <= gap(Stable, 1),
                    "{band:?} with {arcs} arcs"
                );
            }
        }
    }

    #[test]
    fn a_stable_station_stays_single_arc() {
        let state = settled(StabilityBand::Stable);
        assert_eq!(state.station_gate(0, false, false), Ok(()));
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::AtCeiling)
        );
        assert_eq!(
            settled(StabilityBand::Strained).station_gate(1, false, false),
            Ok(())
        );
    }

    #[test]
    fn a_new_band_must_settle_before_its_slot_opens() {
        let mut state = settled(StabilityBand::Stable);
        state.observe(1.0, StabilityBand::Strained, &[]);
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::BandSettling)
        );
        state.observe(BAND_SETTLE_SECONDS, StabilityBand::Strained, &[]);
        assert_eq!(state.station_gate(1, false, false), Ok(()));
    }

    #[test]
    fn arrivals_and_resolutions_arm_their_clocks_once() {
        let mut state = settled(StabilityBand::Strained);
        let blob = (CampaignId(4), AntagId::Blob, None);
        assert_eq!(
            state.observe(0.0, StabilityBand::Strained, &[blob]).len(),
            1
        );
        assert!(state
            .observe(1.0, StabilityBand::Strained, &[blob])
            .is_empty());
        assert_eq!(state.next_id, 5);
        assert_eq!(
            state.station_gate(1, false, false),
            Err(Rejection::ArrivalSpacing)
        );

        state.observe(ARRIVAL_SPACING_SECONDS, StabilityBand::Strained, &[blob]);
        assert_eq!(state.station_gate(1, false, false), Ok(()));

        let won = (
            CampaignId(4),
            AntagId::Blob,
            Some(ArcOutcome::StoppedDirectly),
        );
        assert_eq!(state.observe(0.0, StabilityBand::Strained, &[won]).len(), 1);
        assert!(state
            .observe(0.0, StabilityBand::Strained, &[won])
            .is_empty());
        assert_eq!(state.station_gate(0, false, false), Err(Rejection::Quiet));
        state.observe(
            QUIET_AFTER_RESOLUTION_SECONDS,
            StabilityBand::Strained,
            &[won],
        );
        assert_eq!(state.station_gate(0, false, false), Ok(()));
    }

    #[test]
    fn pause_evacuation_and_a_pending_ending_block_arrivals() {
        let state = settled(StabilityBand::Critical);
        assert_eq!(state.station_gate(0, true, false), Err(Rejection::Paused));
        assert_eq!(
            state.station_gate(0, false, true),
            Err(Rejection::EndingPending)
        );
        assert_eq!(
            settled(StabilityBand::Evacuating).station_gate(0, false, false),
            Err(Rejection::Evacuating)
        );
    }

    #[test]
    fn history_trims_resolved_arcs_but_never_an_unresolved_one() {
        let mut state = Admission::default();
        let live = (CampaignId(1), AntagId::Cult, None);
        state.observe(0.0, StabilityBand::Stable, &[live]);
        for id in 2..20 {
            let done = (
                CampaignId(id),
                AntagId::Spy,
                Some(ArcOutcome::PlotSucceeded),
            );
            state.observe(0.0, StabilityBand::Stable, &[live, done]);
        }
        assert_eq!(state.history.len(), HISTORY_LEN);
        assert!(state.history.iter().any(|a| a.id == CampaignId(1)));
        assert_eq!(state.next_id, 20);
    }

    #[test]
    fn candidates_need_one_per_type_and_free_sites() {
        let mut claims = Claims::new();
        // Two alternative Blob trees: one on top of the Cult's altar.
        claims.insert(
            AntagId::Blob,
            vec![vec![Vec3::ZERO], vec![Vec3::new(20.0, 0.0, 0.0)]],
        );
        claims.insert(AntagId::Cult, vec![vec![Vec3::new(2.0, 0.0, 0.0)]]);
        claims.insert(AntagId::Spy, vec![vec![Vec3::new(1.0, 0.0, 0.0)]]);

        assert_eq!(candidate(AntagId::Cult, &[], &claims), Ok(()));
        assert_eq!(
            candidate(AntagId::Blob, &[AntagId::Blob], &claims),
            Err(Rejection::AlreadyActive)
        );
        assert_eq!(
            candidate(AntagId::Blob, &[AntagId::Cult], &claims),
            Ok(()),
            "one tree clear of the altar is enough"
        );
        assert_eq!(
            candidate(AntagId::Spy, &[AntagId::Cult], &claims),
            Err(Rejection::SiteConflict),
            "1 m from a live arc's site is taken"
        );
        assert_eq!(
            candidate(AntagId::Cult, &[AntagId::Spy], &claims),
            Err(Rejection::SiteConflict),
            "a conflict blocks either arrival order"
        );
        assert!(
            candidate(AntagId::Spy, &[AntagId::Ai], &claims).is_ok(),
            "an antagonist with no claims clashes with nothing"
        );
    }

    fn live_map(blob_core: Option<&str>) -> Claims {
        let blob: crate::blob::BlobScript =
            ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap();
        let spy: crate::spy::SpyScript =
            ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
        let core = blob_core.map(|id| blob.sites.iter().position(|s| s.id == id).unwrap());
        let blob = crate::threat::Authored(blob);
        let spy = crate::threat::Authored(spy);
        claims(
            &crate::lab::CrisisSpots::authored(),
            Some(&blob),
            core,
            Some(&spy),
        )
    }

    #[test]
    fn the_live_map_separates_every_antagonist() {
        let claims = live_map(None);
        for antag in AntagId::ALL {
            assert!(
                claims[&antag].iter().all(|layout| !layout.is_empty()),
                "{antag:?} has no markers on the map"
            );
        }
        assert_eq!(candidate(AntagId::Spy, &[AntagId::Cult], &claims), Ok(()));
        assert_eq!(candidate(AntagId::Blob, &[AntagId::Spy], &claims), Ok(()));
        // Tree B's Bridge foothold is 1.3 m from the Spy's clamp: a Blob that
        // has not picked its tree yet counts every tree.
        assert_eq!(
            candidate(AntagId::Spy, &[AntagId::Blob], &claims),
            Err(Rejection::SiteConflict)
        );
        let on_b = live_map(Some("b_core"));
        assert_eq!(
            candidate(AntagId::Spy, &[AntagId::Blob], &on_b),
            Err(Rejection::SiteConflict)
        );
        for core in ["a_core", "c_core", "d_core"] {
            let grown = live_map(Some(core));
            assert_eq!(
                candidate(AntagId::Spy, &[AntagId::Blob], &grown),
                Ok(()),
                "{core}"
            );
        }
        // The AI's fixtures are station equipment with their own markers.
        for other in [AntagId::Blob, AntagId::Spy] {
            assert_eq!(candidate(other, &[AntagId::Ai], &claims), Ok(()));
        }
    }

    #[test]
    fn the_live_map_seats_all_five_at_once() {
        let claims = live_map(None);
        let others = [
            AntagId::Spy,
            AntagId::Cult,
            AntagId::Ai,
            AntagId::Changeling,
        ];
        assert_eq!(candidate(AntagId::Blob, &others, &claims), Ok(()));
        // A Blob grown on a tree clear of them all leaves room for each of
        // the others to arrive last.
        for core in ["c_core", "d_core"] {
            let grown = live_map(Some(core));
            for antag in others {
                let rest: Vec<_> = AntagId::ALL.into_iter().filter(|a| *a != antag).collect();
                assert_eq!(
                    candidate(antag, &rest, &grown),
                    Ok(()),
                    "{antag:?} on {core}"
                );
            }
        }
    }

    #[test]
    fn a_blob_grows_clear_of_the_cult_altar() {
        // Tree A's doorway growth hangs over the Cult's altar.
        let claims = live_map(None);
        let blob = &claims[&AntagId::Blob];
        let clear = blob
            .iter()
            .filter(|tree| clear_of(tree, &[AntagId::Cult], &claims))
            .count();
        assert_eq!(clear, blob.len() - 1, "exactly one tree reaches the altar");
        assert_eq!(candidate(AntagId::Blob, &[AntagId::Cult], &claims), Ok(()));
        let both = blob
            .iter()
            .filter(|tree| clear_of(tree, &[AntagId::Cult, AntagId::Spy], &claims))
            .count();
        assert_eq!(both, 2, "trees C and D stay clear of both");

        // A Blob already grown from tree A holds that doorway.
        let on_a = live_map(Some("a_core"));
        assert!(!clear_of(&on_a[&AntagId::Cult][0], &[AntagId::Blob], &on_a));
        let on_b = live_map(Some("b_core"));
        assert!(clear_of(&on_b[&AntagId::Cult][0], &[AntagId::Blob], &on_b));
    }

    #[test]
    fn saves_without_admission_state_load_as_default() {
        let state: Admission = ron::from_str("()").unwrap();
        assert_eq!(state, Admission::default());
        let round: Admission =
            ron::from_str(&ron::to_string(&settled(StabilityBand::Unstable)).unwrap()).unwrap();
        assert_eq!(round, settled(StabilityBand::Unstable));
    }

    // -- M3: the director acting over time -------------------------------

    type Roster = Vec<(CampaignId, AntagId, Option<ArcOutcome>)>;

    /// Runs the director second by second at `band`, applying its decisions
    /// to `roster` the way `update_director` does.
    fn run(state: &mut Admission, roster: &mut Roster, band: StabilityBand, seconds: u32) {
        let eligible = [AntagId::Spy, AntagId::Blob];
        for _ in 0..seconds {
            state.observe(1.0, band, roster);
            match decide(state, roster, false, &eligible, &HashMap::new()) {
                Ok(Decision::Retire) => roster.retain(|arc| arc.2.is_none()),
                Ok(Decision::Admit(ready)) => {
                    let id = CampaignId(roster.iter().map(|a| a.0 .0).max().unwrap_or(0) + 1);
                    roster.push((id, ready[0], None));
                }
                Err(_) => {}
            }
        }
    }

    fn spy_career() -> (Admission, Roster) {
        (
            Admission::default(),
            vec![(CampaignId(1), AntagId::Spy, None)],
        )
    }

    fn live(roster: &Roster) -> Vec<AntagId> {
        roster
            .iter()
            .filter(|a| a.2.is_none())
            .map(|a| a.1)
            .collect()
    }

    #[test]
    fn a_player_holding_stability_near_100_stays_single_arc() {
        let (mut state, mut roster) = spy_career();
        run(&mut state, &mut roster, StabilityBand::Stable, 3600);
        assert_eq!(roster.len(), 1);
    }

    /// Long enough on a Stable station that only the band holds a partner back.
    const LEAD: u32 = ARRIVAL_SPACING_SECONDS as u32;
    const SETTLE: u32 = BAND_SETTLE_SECONDS as u32;

    #[test]
    fn descent_admits_one_partner_once_the_band_has_settled() {
        let (mut state, mut roster) = spy_career();
        run(&mut state, &mut roster, StabilityBand::Stable, LEAD);
        run(&mut state, &mut roster, StabilityBand::Strained, SETTLE - 2);
        assert_eq!(roster.len(), 1, "a new band must hold for a minute first");
        run(&mut state, &mut roster, StabilityBand::Strained, 3);
        assert_eq!(live(&roster), [AntagId::Spy, AntagId::Blob]);
        run(&mut state, &mut roster, StabilityBand::Critical, 600);
        assert_eq!(
            roster.len(),
            2,
            "one of each type: nothing else is eligible beside them yet"
        );
    }

    #[test]
    fn recovery_keeps_both_arcs_and_a_freed_slot_waits_out_the_quiet() {
        let (mut state, mut roster) = spy_career();
        run(&mut state, &mut roster, StabilityBand::Stable, LEAD);
        run(&mut state, &mut roster, StabilityBand::Strained, SETTLE + 1);
        assert_eq!(roster.len(), 2);

        // Stability recovers: nothing already running is taken away.
        run(&mut state, &mut roster, StabilityBand::Stable, 600);
        assert_eq!(live(&roster), [AntagId::Spy, AntagId::Blob]);

        // The Spy is stopped. Its slot stays held through the quiet interval.
        let quiet = QUIET_AFTER_RESOLUTION_SECONDS as u32;
        roster[0].2 = Some(ArcOutcome::StoppedDirectly);
        run(&mut state, &mut roster, StabilityBand::Strained, quiet - 1);
        assert_eq!(roster.len(), 2);
        run(&mut state, &mut roster, StabilityBand::Strained, 2);
        assert_eq!(live(&roster), [AntagId::Blob]);
        assert_eq!(roster.len(), 1, "the finished arc is retired");

        // The slot is free and the band settled, but the Spy does not walk
        // straight back in.
        let back = SAME_TYPE_RETURN_SECONDS as u32 - (quiet + 1);
        run(&mut state, &mut roster, StabilityBand::Strained, back - 2);
        assert_eq!(roster.len(), 1);
        run(&mut state, &mut roster, StabilityBand::Strained, 4);
        assert_eq!(live(&roster), [AntagId::Blob, AntagId::Spy]);
    }

    #[test]
    fn an_oscillating_band_never_settles_into_an_arrival() {
        let (mut state, mut roster) = spy_career();
        run(&mut state, &mut roster, StabilityBand::Stable, 200);
        for _ in 0..20 {
            run(&mut state, &mut roster, StabilityBand::Strained, 30);
            run(&mut state, &mut roster, StabilityBand::Stable, 30);
        }
        assert_eq!(roster.len(), 1);
    }

    #[test]
    fn station_collapse_admits_nothing() {
        let (mut state, mut roster) = spy_career();
        run(&mut state, &mut roster, StabilityBand::Evacuating, 600);
        assert_eq!(roster.len(), 1);
        assert_eq!(
            decide(&state, &roster, false, &[AntagId::Blob], &HashMap::new()),
            Err(Rejection::Evacuating)
        );
    }

    #[test]
    fn any_live_arc_can_be_joined_by_any_other_type() {
        let state = settled(StabilityBand::Critical);
        let eligible = [AntagId::Spy, AntagId::Blob];
        let done = [(CampaignId(1), AntagId::Spy, Some(ArcOutcome::PlotSucceeded))];
        assert_eq!(
            decide(&state, &done[..0], false, &eligible, &HashMap::new()),
            Err(Rejection::NoLiveArc)
        );
        // The playtest that prompted this: a re-rolled legacy AI blocked
        // every arrival while stability fell to Unstable.
        for legacy in [AntagId::Cult, AntagId::Ai] {
            let live = [(CampaignId(2), legacy, None)];
            assert_eq!(
                decide(&state, &live, false, &eligible, &HashMap::new()),
                Ok(Decision::Admit(vec![AntagId::Spy, AntagId::Blob])),
                "{legacy:?}"
            );
        }
        assert_eq!(
            decide(
                &state,
                &[(CampaignId(2), AntagId::Cult, None)],
                false,
                &[AntagId::Cult, AntagId::Ai],
                &HashMap::new()
            ),
            Ok(Decision::Admit(vec![AntagId::Ai])),
            "never a second arc of the same type"
        );
        assert_eq!(
            decide(&state, &done, false, &eligible, &HashMap::new()),
            Err(Rejection::NoLiveArc),
            "an all-resolved roster is the re-roll's to replace"
        );
    }

    /// A Strained, open station with one live Spy, ready for a partner.
    fn live_app() -> App {
        let mut app = App::new();
        let script: crate::arc::ArcScript =
            ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap();
        let blob: crate::blob::BlobScript =
            ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap();
        let spy: crate::spy::SpyScript =
            ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
        let mut campaign = Campaign::new(AntagId::Spy, super::super::Mode::Chemist, 0);
        campaign.active[0].lifecycle = super::super::ArcLifecycle::Module;
        let mut state = settled(StabilityBand::Strained);
        state.observe(
            0.0,
            StabilityBand::Strained,
            &[(CampaignId(1), AntagId::Spy, None)],
        );
        state.since_arrival = Some(ARRIVAL_SPACING_SECONDS);
        app.insert_resource(crate::threat::Authored(script))
            .insert_resource(crate::threat::Authored(blob))
            .insert_resource(crate::threat::Authored(spy))
            .insert_resource(campaign)
            .insert_resource(state)
            .insert_resource(crate::instability::Instability {
                band: StabilityBand::Strained,
                ..default()
            })
            .insert_resource(crate::orders::Shift {
                accepting_orders: true,
                ..default()
            })
            .init_resource::<Time<Virtual>>()
            .init_resource::<PressureLeases>()
            .init_resource::<stock_pacing::StockPacing>()
            .insert_resource(crate::lab::MapReady)
            .insert_resource(crate::lab::CrisisSpots::authored())
            .init_resource::<crate::blob::BlobProgress>()
            .add_message::<crate::instability::StabilityEvent>()
            // Already "open", with no file: a test never writes the real log.
            .insert_resource(RosterLog {
                started: Some(Instant::now()),
                ..default()
            })
            .add_systems(Update, update_director);
        app
    }

    /// Runs one frame of `update_director` one second on, so pacing advances
    /// and the verdict is due again.
    fn second(app: &mut App) {
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .advance_by(std::time::Duration::from_secs(1));
        app.update();
    }

    #[test]
    fn a_clean_peak_holds_a_new_story_and_a_stumble_releases_it() {
        let arcs = |app: &App| app.world().resource::<Campaign>().arcs().count();
        let mut app = live_app();
        app.world_mut()
            .resource_mut::<PressureLeases>()
            .set(CampaignId(1), true);
        second(&mut app);
        assert_eq!(arcs(&app), 1);
        assert!(
            app.world()
                .resource::<RosterLog>()
                .last_verdict
                .ends_with("decision=Peaking"),
            "{}",
            app.world().resource::<RosterLog>().last_verdict
        );
        app.world_mut()
            .write_message(crate::instability::StabilityEvent::SupplyShortage);
        second(&mut app);
        assert_eq!(arcs(&app), 2, "a mistake never holds a story back");
    }

    #[test]
    fn the_live_system_admits_a_partner_and_paces_orders_for_it() {
        let mut app = live_app();
        app.update();
        let roster = app.world().resource::<Campaign>();
        let arcs: Vec<_> = roster.arcs().map(|a| (a.antag, a.module_owned())).collect();
        assert_eq!(arcs.len(), 2);
        assert_eq!(arcs[0], (AntagId::Spy, true));
        let (partner, module) = arcs[1];
        assert_ne!(partner, AntagId::Spy);
        assert_eq!(module, partner != AntagId::Cult);
        assert_eq!(roster.max_active, 2);

        app.update();
        let shift = app.world().resource::<crate::orders::Shift>();
        assert_eq!(shift.concurrent_arcs, 2);
        let config: crate::orders::OrderConfig =
            ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap();
        let paced = crate::shift::current_rules(&config, shift).gap_seconds;
        let alone = crate::shift::current_rules(
            &config,
            &crate::orders::Shift {
                concurrent_arcs: 1,
                ..shift.clone()
            },
        )
        .gap_seconds;
        assert!(
            paced.0 > alone.0,
            "a second emergency slows ordinary orders"
        );
    }

    #[test]
    fn pressure_budget_is_one_solo_two_in_coop() {
        assert_eq!([0, 1, 2, 4].map(pressure_budget), [1, 1, 2, 2]);
    }

    #[test]
    fn one_urgent_phase_at_a_time_solo_and_two_in_coop() {
        let (spy, blob) = (CampaignId(1), CampaignId(2));
        let mut leases = PressureLeases::default();
        leases.set(blob, true);
        assert!(leases.room_for(blob, 1), "a holder keeps its own lease");
        assert!(!leases.room_for(spy, 1));
        assert!(leases.room_for(spy, 2));
        leases.set(blob, true);
        assert_eq!(leases.held, [blob], "declaring again is not a second hold");
        leases.set(blob, false);
        assert!(leases.room_for(spy, 1));
    }
}
