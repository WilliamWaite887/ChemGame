//! Rogue station control.
//!
//! The command core, its monitor, and the terminals and vents spread around
//! the station are ordinary station fixtures: they stand on the map (`ai.*`
//! crisis spots) in every career, idle. When the AI arc runs, the core wakes,
//! seizes a couple of fixtures near it and spreads to more as its
//! synchronization advances. Each seized fixture turns its own attack on a
//! chemist nearby until someone pulls its isolation handle. Its state belongs
//! to the campaign; the fixtures are rebuilt from map spots after a load.

mod presentation;
#[cfg(debug_assertions)]
pub(crate) mod visual_review;
#[cfg(test)]
use presentation::{cover_transform, handle_transform};
use presentation::{dress_devices, dress_warnings, prepare_visuals, refresh_devices};

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignArc, CampaignId};
use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::containers::{item_in_hand, Container, ContainerKind, InventorySlot};
use crate::hazards::{HazardFelt, HazardKind};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub struct RogueAiPlugin;

impl Plugin for RogueAiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AiProgress>()
            .add_message::<AiHit>()
            .add_systems(OnEnter(crate::AppState::Playing), prepare_visuals)
            .add_systems(
                Update,
                (
                    (
                        initialize,
                        interact,
                        apply_chemistry,
                        receive_strikes,
                        advance,
                        attacks,
                        sync_world,
                        sync_warnings,
                    )
                        .chain()
                        .run_if(crate::net::is_authority)
                        .run_if(resource_exists::<MapReady>),
                    (dress_devices, refresh_devices, dress_warnings).chain(),
                )
                    .run_if(in_state(crate::AppState::Playing))
                    .run_if(crate::session::career_session),
            );
        #[cfg(debug_assertions)]
        visual_review::register(app);
    }
}

pub(crate) const CORE: &str = "ai.core";
pub(crate) const MONITOR: &str = "ai.monitor";
/// Where a fresh AI run leaves a wrench and a water bottle.
pub(crate) const SUPPLIES: &str = "ai.supplies";
/// The spots the AI arc itself occupies; its fixtures are its own markers too.
pub(crate) const CLAIMED: [&str; 3] = [CORE, MONITOR, SUPPLIES];
const TERMINALS: &str = "ai.terminal.";
const VENTS: &str = "ai.vent.";

const DISRUPTION_SECONDS: f32 = 18.0;
const SYNC_SECONDS: f32 = 600.0;
const WATER_UNITS: f32 = 2.0;
const REQUIRED_STRIKES: u8 = 3;
const ATTACK_WARNING: f32 = 3.0;
const ATTACK_RECOVERY: f32 = 12.0;
/// Fixtures seized when the core wakes, then one more for every
/// `SPREAD_SECONDS` of synchronization, up to `MAX_SEIZED`. Isolating one
/// never frees a slot: an early response keeps the AI small.
const INITIAL_SEIZED: usize = 2;
const SPREAD_SECONDS: f32 = 90.0;
const MAX_SEIZED: usize = 7;
/// Each seizure picks among this many nearest free fixtures, so runs differ.
const SPREAD_CHOICES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum AttackPhase {
    Cooldown { left: f32 },
    Warning { left: f32, target: [f32; 3] },
    Recovery { left: f32 },
}

impl Default for AttackPhase {
    fn default() -> Self {
        Self::Cooldown { left: 8.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceRole {
    Core,
    /// Commands a floor discharge at a committed footprint.
    Terminal,
    /// Bursts along a fixed lane out of itself.
    Vent,
    Monitor,
}

impl DeviceRole {
    fn of_spot(id: &str) -> Option<Self> {
        if id == CORE {
            Some(Self::Core)
        } else if id == MONITOR {
            Some(Self::Monitor)
        } else if id.starts_with(TERMINALS) {
            Some(Self::Terminal)
        } else if id.starts_with(VENTS) {
            Some(Self::Vent)
        } else {
            None
        }
    }

    /// 0 floor discharge, 1 vent burst; `None` for fixtures without one.
    fn attack_kind(self) -> Option<u8> {
        match self {
            Self::Terminal => Some(0),
            Self::Vent => Some(1),
            Self::Core | Self::Monitor => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Core => "command core",
            Self::Terminal => "terminal",
            Self::Vent => "vent",
            Self::Monitor => "monitor",
        }
    }
}

/// A fixture the AI has seized. Kept in seizure order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RogueFixture {
    pub spot: String,
    /// A pulled handle is durable and cannot be reasserted by ordinary repair.
    pub isolated: bool,
    /// Saves retain a committed warning and its locked point.
    pub attack: AttackPhase,
}

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiProgress {
    pub campaign: Option<CampaignId>,
    #[serde(default)]
    pub fixtures: Vec<RogueFixture>,
    pub disruption_left: f32,
    pub damage: u8,
    pub isolated: bool,
    pub sync_left: f32,
    pub warned: bool,
    /// Escalating public time notices, each delivered at most once.
    #[serde(default)]
    pub notice_stage: u8,
    pub chemical_attempts: u32,
    pub effective_doses: u32,
    pub melee_attempts: u32,
    pub effective_hits: u32,
}

impl Default for AiProgress {
    fn default() -> Self {
        Self {
            campaign: None,
            fixtures: Vec::new(),
            disruption_left: 0.0,
            damage: 0,
            isolated: false,
            sync_left: SYNC_SECONDS,
            warned: false,
            notice_stage: 0,
            chemical_attempts: 0,
            effective_doses: 0,
            melee_attempts: 0,
            effective_hits: 0,
        }
    }
}

impl AiProgress {
    fn disrupt(&mut self) -> bool {
        if self.isolated || self.damage >= REQUIRED_STRIKES {
            return false;
        }
        self.disruption_left = DISRUPTION_SECONDS;
        true
    }

    fn strike(&mut self) -> bool {
        if self.isolated || self.damage >= REQUIRED_STRIKES || self.disruption_left <= 0.0 {
            return false;
        }
        self.damage += 1;
        true
    }

    fn tick(&mut self, dt: f32) -> bool {
        if self.isolated || self.damage >= REQUIRED_STRIKES || !dt.is_finite() || dt <= 0.0 {
            return false;
        }
        let unpaused = (dt - self.disruption_left).max(0.0);
        self.disruption_left = (self.disruption_left - dt).max(0.0);
        self.sync_left = (self.sync_left - unpaused).max(0.0);
        self.sync_left <= 0.0
    }

    /// How many fixtures the AI should hold by now, isolated ones included.
    fn wanted_seized(&self) -> usize {
        let elapsed = (SYNC_SECONDS - self.sync_left).max(0.0);
        (INITIAL_SEIZED + (elapsed / SPREAD_SECONDS) as usize).min(MAX_SEIZED)
    }

    /// Everything goes quiet: the core was isolated or the link was cut.
    fn shut_down(&mut self) {
        for fixture in &mut self.fixtures {
            fixture.isolated = true;
            fixture.attack = AttackPhase::Recovery {
                left: ATTACK_RECOVERY,
            };
        }
    }

    fn fixture(&self, spot: &str) -> Option<&RogueFixture> {
        self.fixtures.iter().find(|fixture| fixture.spot == spot)
    }
}

/// Every terminal and vent on the station, with its position.
fn station_fixtures(spots: &CrisisSpots) -> Vec<(&str, Vec3)> {
    [TERMINALS, VENTS]
        .into_iter()
        .flat_map(|prefix| spots.with_prefix(prefix))
        .map(|(id, at)| (id, at.translation))
        .collect()
}

/// Free fixtures, nearest first to the AI's live reach: its seized fixtures
/// that are still live, or the core once none are.
fn spread_candidates<'a>(
    fixtures: &[(&'a str, Vec3)],
    seized: &[RogueFixture],
    core: Vec3,
) -> Vec<&'a str> {
    let mut sources: Vec<Vec3> = seized
        .iter()
        .filter(|fixture| !fixture.isolated)
        .filter_map(|fixture| {
            fixtures
                .iter()
                .find(|(id, _)| *id == fixture.spot)
                .map(|(_, at)| *at)
        })
        .collect();
    if sources.is_empty() {
        sources.push(core);
    }
    let mut free: Vec<(&str, f32)> = fixtures
        .iter()
        .filter(|(id, _)| !seized.iter().any(|fixture| fixture.spot == *id))
        .map(|(id, at)| {
            let near = sources
                .iter()
                .map(|source| source.distance(*at))
                .fold(f32::MAX, f32::min);
            (*id, near)
        })
        .collect();
    free.sort_by(|a, b| a.1.total_cmp(&b.1));
    free.into_iter().map(|(id, _)| id).collect()
}

/// Public fixture identity and coarse state. Private timers stay on the host.
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiDevice {
    pub spot: String,
    pub role: DeviceRole,
    /// Under the AI's control right now. False for an idle station fixture.
    pub rogue: bool,
    pub isolated: bool,
    pub exposed: bool,
    pub broken: bool,
    /// Public, durable coupling damage; the three physical marks mirror hits.
    pub damage: u8,
    /// A fixture whose attack is in its warning phase right now.
    pub charging: bool,
}

impl AiDevice {
    fn label(&self) -> &'static str {
        match self.role {
            DeviceRole::Core if self.isolated => "Isolated command core",
            DeviceRole::Core if !self.rogue => "Station command core",
            DeviceRole::Core if self.broken => "Pull core isolation handle",
            DeviceRole::Core if self.exposed => "Exposed command coupling",
            DeviceRole::Core => "Energized command coupling",
            DeviceRole::Terminal if self.isolated => "Isolated station terminal",
            DeviceRole::Terminal if self.rogue => "Overridden terminal: pull isolation handle",
            DeviceRole::Terminal => "Station terminal",
            DeviceRole::Vent if self.isolated => "Isolated ventilation outlet",
            DeviceRole::Vent if self.rogue => "Overridden vent: pull isolation handle",
            DeviceRole::Vent => "Ventilation outlet",
            DeviceRole::Monitor if self.rogue => "Tracking monitor",
            DeviceRole::Monitor => "Station monitor",
        }
    }
}

#[derive(Message, Clone, Copy, Debug)]
pub struct AiHit {
    pub target: Entity,
    pub armed: bool,
}

/// Replicated mark at the exact committed position; it never follows a player.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiWarning {
    pub campaign: u64,
    pub kind: u8,
    pub target: [f32; 3],
}

/// The AI arc on the roster, when this module runs it.
fn ai_arc(campaign: &Campaign) -> Option<&CampaignArc> {
    campaign.module_arc(AntagId::Ai)
}

/// The AI arc this progress belongs to, if it is the one running.
fn running(campaign: &Campaign, progress: &AiProgress) -> bool {
    ai_arc(campaign).is_some_and(|arc| arc.outcome.is_none() && progress.campaign == Some(arc.id))
}

fn initialize(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    db: Option<Res<ChemDb>>,
    mut progress: ResMut<AiProgress>,
    mut missing_reported: Local<bool>,
) {
    let Some(arc) = campaign.as_deref().and_then(ai_arc) else {
        return;
    };
    if arc.outcome.is_some() || progress.campaign == Some(arc.id) {
        return;
    }
    let Some(core) = spots.get(CORE) else {
        if !*missing_reported {
            error!("rogue AI: no `{CORE}` map spot; encounter suspended");
            *missing_reported = true;
        }
        return;
    };
    *progress = AiProgress {
        campaign: Some(arc.id),
        ..default()
    };
    // A first-time forced run must not depend on an NPC vendor having stock.
    // The lab's water supply can refill this bottle after missed windows.
    let at = spots.get(SUPPLIES).unwrap_or(core).translation;
    commands.spawn((
        crate::combat::MeleeWeapon(crate::combat::MeleeKind::Wrench),
        Transform::from_translation(at + Vec3::new(-0.55, 0.15, 0.0)),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));
    if let Some(db) = db {
        let mut bottle = Container::new(ContainerKind::Bottle);
        let water = db.reagent("water");
        bottle.mutate(&db, |solution| {
            let _ = solution.add(water, chem_sim::Units::whole(20));
        });
        commands.spawn((
            bottle,
            Transform::from_translation(at + Vec3::new(0.55, 0.15, 0.0)),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

fn valid_action(
    request_client: ClientId,
    target: Vec3,
    chemists: &Query<(Entity, &Chemist)>,
    actors: &Query<(&Transform, &Body)>,
    solids: &Query<(&Transform, &Solid)>,
    reach: f32,
) -> Option<Entity> {
    let player = chemist_entity(chemists, request_client)?;
    let (actor, body) = actors.get(player).ok()?;
    if body.0.collapsed
        || !crate::interaction::authority_target_in_reach(actor.translation, target, reach)
        || solids.iter().any(|(at, solid)| {
            crate::interaction::authority_segment_blocked(
                actor.translation,
                target,
                at.translation,
                solid.half_extents,
            )
        })
    {
        return None;
    }
    Some(player)
}

/// What the tracking monitor shows: where the live seized fixtures are.
fn monitor_readout(
    progress: &AiProgress,
    spots: &CrisisSpots,
    areas: Option<&crate::lab::WalkableAreas>,
) -> String {
    let live: Vec<String> = progress
        .fixtures
        .iter()
        .filter(|fixture| !fixture.isolated)
        .filter_map(|fixture| {
            let role = DeviceRole::of_spot(&fixture.spot)?;
            let at = spots.get(&fixture.spot)?.translation;
            let room = areas.and_then(|areas| areas.room_at(at));
            Some(format!("{} {}", role.name(), crate::crew::in_room(room)))
        })
        .collect();
    if live.is_empty() {
        "The monitor lists no overridden fixtures. The core is still synchronizing.".into()
    } else {
        format!(
            "The monitor lists overridden fixtures: {}.",
            live.join(", ")
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn interact(
    mut requests: MessageReader<FromClient<InteractRequested>>,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut progress: ResMut<AiProgress>,
    devices: Query<(&AiDevice, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(campaign) = campaign else { return };
    if !running(&campaign, &progress) {
        requests.clear();
        return;
    }
    for request in requests.read() {
        let Ok((device, at)) = devices.get(request.target) else {
            continue;
        };
        if valid_action(
            request.client_id,
            at.translation,
            &chemists,
            &actors,
            &solids,
            crate::interaction::REACH,
        )
        .is_none()
        {
            continue;
        }
        let line: String = match device.role {
            DeviceRole::Terminal | DeviceRole::Vent => {
                let name = device.role.name();
                match progress
                    .fixtures
                    .iter_mut()
                    .find(|fixture| fixture.spot == device.spot)
                {
                    Some(fixture) if !fixture.isolated => {
                        fixture.isolated = true;
                        fixture.attack = AttackPhase::Recovery {
                            left: ATTACK_RECOVERY,
                        };
                        format!("The {name}'s isolation handle locks down. It goes dark and quiet.")
                    }
                    Some(_) => format!("The {name} is already isolated."),
                    // An idle station fixture: nothing to isolate.
                    None => continue,
                }
            }
            DeviceRole::Core if progress.damage >= REQUIRED_STRIKES && !progress.isolated => {
                progress.isolated = true;
                progress.shut_down();
                "The broken command coupling is physically isolated. The core shuts down.".into()
            }
            DeviceRole::Core if progress.disruption_left > 0.0 => {
                "The exposed coupling is still intact. Strike its plates before the protection returns.".into()
            }
            DeviceRole::Core => {
                "The coupling is energized. A conductive splash could trip its protection long enough to break it.".into()
            }
            DeviceRole::Monitor => monitor_readout(&progress, &spots, areas.as_deref()),
        };
        radio.push(RadioEntry::new(RadioChannel::Engineering, line).silent());
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_chemistry(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    campaign: Option<Res<Campaign>>,
    db: Option<Res<ChemDb>>,
    mut progress: ResMut<AiProgress>,
    devices: Query<(&AiDevice, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(campaign), Some(db)) = (campaign, db) else {
        return;
    };
    if !running(&campaign, &progress) {
        return;
    }
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok((device, at)) = devices.get(target) else {
            continue;
        };
        if device.role != DeviceRole::Core {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(item) = item_in_hand(player, request.hand, &inventory) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        if !matches!(
            kind,
            ContainerKind::Beaker
                | ContainerKind::LargeBeaker
                | ContainerKind::Bottle
                | ContainerKind::SprayBottle
        ) || valid_action(
            request.client_id,
            at.translation,
            &chemists,
            &actors,
            &solids,
            kind.reach(),
        )
        .is_none()
        {
            continue;
        }
        if progress.damage >= REQUIRED_STRIKES {
            progress.chemical_attempts = progress.chemical_attempts.saturating_add(1);
            radio.push(RadioEntry::new(
                RadioChannel::Engineering,
                "The coupling is already broken. Pull the core's isolation handle; no more water is needed.",
            ).silent());
            continue;
        }
        let (dose, _) = container.mutate(&db, |solution| solution.split(kind.application_dose()));
        progress.chemical_attempts = progress.chemical_attempts.saturating_add(1);
        let water = db.reagent("water");
        let effective = dose.volume_of(water).as_f32() * dose.purity_of(water);
        let line = if effective >= WATER_UNITS && progress.disrupt() {
            progress.effective_doses = progress.effective_doses.saturating_add(1);
            "The water shorts the coupling's energized cover. The plates are exposed."
        } else {
            "The coupling's cover does not trip. It needs a substantial clean-water splash."
        };
        radio.push(RadioEntry::new(RadioChannel::Engineering, line).silent());
    }
}

fn receive_strikes(
    mut hits: MessageReader<AiHit>,
    campaign: Option<Res<Campaign>>,
    mut progress: ResMut<AiProgress>,
    devices: Query<&AiDevice>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(campaign) = campaign else { return };
    if !running(&campaign, &progress) {
        hits.clear();
        return;
    }
    for hit in hits.read() {
        let Ok(device) = devices.get(hit.target) else {
            continue;
        };
        if device.role != DeviceRole::Core {
            continue;
        }
        progress.melee_attempts = progress.melee_attempts.saturating_add(1);
        let line = if progress.damage >= REQUIRED_STRIKES {
            "The coupling is already broken. Pull the core's isolation handle to shut it down."
        } else if !hit.armed {
            "Bare hands cannot buckle the command plates. A heavy tool is needed."
        } else if progress.strike() {
            progress.effective_hits = progress.effective_hits.saturating_add(1);
            if progress.damage >= REQUIRED_STRIKES {
                "The coupling breaks. Pull the core's isolation handle to shut it down."
            } else {
                "A coupling plate buckles. The damage will hold even if protection returns."
            }
        } else {
            "The blow glances off the energized cover. Disrupt it first."
        };
        radio.push(RadioEntry::new(RadioChannel::Engineering, line).silent());
    }
}

/// Seizes free fixtures until the AI holds as many as its synchronization
/// has earned it, spreading outward from what it already controls.
fn spread(progress: &mut AiProgress, spots: &CrisisSpots, rng: &mut impl Rng) {
    let Some(core) = spots.get(CORE).map(|at| at.translation) else {
        return;
    };
    let fixtures = station_fixtures(spots);
    while progress.fixtures.len() < progress.wanted_seized() {
        let candidates = spread_candidates(&fixtures, &progress.fixtures, core);
        let nearest = &candidates[..candidates.len().min(SPREAD_CHOICES)];
        let Some(spot) = nearest.choose(rng) else {
            return;
        };
        progress.fixtures.push(RogueFixture {
            spot: spot.to_string(),
            isolated: false,
            // Staggered so two seizures never open fire together.
            attack: AttackPhase::Cooldown {
                left: 8.0 + 6.0 * progress.fixtures.len() as f32,
            },
        });
    }
}

fn advance(
    time: Res<Time>,
    arc: Option<Res<crate::arc::Script>>,
    campaign: Option<ResMut<Campaign>>,
    spots: Res<CrisisSpots>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(mut campaign) = campaign else { return };
    if !running(&campaign, &progress) {
        return;
    }
    if progress.isolated {
        if let (Some(arc), Some(ai)) = (arc, campaign.module_arc_mut(AntagId::Ai)) {
            crate::arc::finish_with_line(
                &arc.0,
                ai,
                ArcOutcome::StoppedDirectly,
                &mut radio,
                Some("Engineering isolated the rogue command core. Station fixtures are safe."),
            );
        }
        return;
    }
    if !progress.warned {
        progress.warned = true;
        radio.push(RadioEntry::new(RadioChannel::Engineering,
            "A command core in Engineering is synchronizing with the station link. Its coupling must be broken and isolated before the transfer finishes.")
            .station_wide());
        return;
    }
    spread(&mut progress, &spots, &mut rand::rng());
    if progress.tick(time.delta_secs().min(0.25)) {
        // The hostile leases belong to this campaign. They do not persist
        // into the next shift after the lost arc has been resolved.
        progress.shut_down();
        if let (Some(arc), Some(ai)) = (arc, campaign.module_arc_mut(AntagId::Ai)) {
            crate::arc::finish_with_line(
                &arc.0,
                ai,
                ArcOutcome::PlotSucceeded,
                &mut radio,
                Some(
                    "The rogue core completed synchronization. Engineering cut the compromised link; station services are recovering.",
                ),
            );
        }
    } else if progress.damage < REQUIRED_STRIKES
        && progress.sync_left <= 120.0
        && progress.notice_stage == 0
    {
        progress.notice_stage = 1;
        radio.push(RadioEntry::new(RadioChannel::Engineering,
            "The command-link transfer is two minutes from completion. Isolate the coupling now.").urgent());
    } else if progress.damage < REQUIRED_STRIKES
        && progress.sync_left <= 30.0
        && progress.notice_stage == 1
    {
        progress.notice_stage = 2;
        radio.push(
            RadioEntry::new(
                RadioChannel::Engineering,
                "Thirty seconds remain on the rogue core's command-link transfer.",
            )
            .urgent(),
        );
    }
}

fn attack_hits(kind: u8, emitter: Vec3, locked: Vec3, player: Vec3) -> bool {
    if (player.y - locked.y).abs() > 1.5 {
        return false;
    }
    if kind == 0 {
        return Vec2::new(player.x - locked.x, player.z - locked.z).length() <= 1.0;
    }
    let to_lock = Vec2::new(locked.x - emitter.x, locked.z - emitter.z);
    let to_player = Vec2::new(player.x - emitter.x, player.z - emitter.z);
    let direction = to_lock.normalize_or_zero();
    let forward = to_player.dot(direction);
    let sideways = to_player.perp_dot(direction).abs();
    forward > 0.2 && forward < 3.5 && sideways < 0.8
}

fn clear_segment(from: Vec3, to: Vec3, blockers: impl Iterator<Item = (Vec3, Vec3)>) -> bool {
    !blockers
        .into_iter()
        .any(|(center, half)| crate::interaction::authority_segment_blocked(from, to, center, half))
}

fn attack_exposes(
    kind: u8,
    emitter: Vec3,
    locked: Vec3,
    player: Vec3,
    blockers: impl Iterator<Item = (Vec3, Vec3)>,
) -> bool {
    attack_hits(kind, emitter, locked, player) && clear_segment(emitter, player, blockers)
}

#[allow(clippy::too_many_arguments)]
fn attacks(
    time: Res<Time>,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    mut progress: ResMut<AiProgress>,
    mut chemists: Query<(&Transform, &mut Body, &Chemist)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
) {
    let Some(campaign) = campaign else { return };
    if !running(&campaign, &progress) || progress.isolated {
        return;
    }
    let dt = time.delta_secs().clamp(0.0, 0.25);
    for index in 0..progress.fixtures.len() {
        let fixture = &progress.fixtures[index];
        if fixture.isolated {
            continue;
        }
        let Some(kind) = DeviceRole::of_spot(&fixture.spot).and_then(DeviceRole::attack_kind)
        else {
            continue;
        };
        let Some(emitter) = spots.get(&fixture.spot).map(|at| at.translation) else {
            continue;
        };
        let next = match fixture.attack {
            AttackPhase::Cooldown { left } if left > dt => {
                AttackPhase::Cooldown { left: left - dt }
            }
            AttackPhase::Cooldown { .. } => {
                // One attack at a time, station-wide: never two committed
                // warnings a chemist cannot both escape.
                let busy = progress
                    .fixtures
                    .iter()
                    .enumerate()
                    .any(|(other, fixture)| {
                        other != index
                            && !fixture.isolated
                            && matches!(
                                fixture.attack,
                                AttackPhase::Warning { .. } | AttackPhase::Recovery { .. }
                            )
                    });
                if busy {
                    progress.fixtures[index].attack = AttackPhase::Cooldown { left: 0.5 };
                    continue;
                }
                let range = if kind == 0 { 5.0 } else { 3.4 };
                let target = chemists.iter().find_map(|(at, body, _)| {
                    let point = at.translation;
                    (!body.0.collapsed
                        && point.distance(emitter) <= range
                        && (point.y - emitter.y).abs() < 1.5
                        && clear_segment(
                            emitter,
                            point,
                            solids
                                .iter()
                                .map(|(wall, solid)| (wall.translation, solid.half_extents)),
                        ))
                    .then_some(point)
                });
                if let Some(point) = target {
                    radio.push(RadioEntry::new(RadioChannel::Engineering,
                        if kind == 0 { "A terminal's floor coupling fixes on a patch of floor. A capacitor begins to charge." }
                        else { "A vent's louvers turn toward a fixed lane and begin to pressurize." }).urgent());
                    AttackPhase::Warning {
                        left: ATTACK_WARNING,
                        target: point.to_array(),
                    }
                } else {
                    AttackPhase::Cooldown { left: 1.0 }
                }
            }
            AttackPhase::Warning { left, target } if left > dt => AttackPhase::Warning {
                left: left - dt,
                target,
            },
            AttackPhase::Warning { target, .. } => {
                let locked = Vec3::from_array(target);
                for (at, mut body, chemist) in &mut chemists {
                    if body.0.collapsed
                        || !attack_exposes(
                            kind,
                            emitter,
                            locked,
                            at.translation,
                            solids
                                .iter()
                                .map(|(wall, solid)| (wall.translation, solid.half_extents)),
                        )
                    {
                        continue;
                    }
                    body.0.apply(chem_sim::Damage::of(
                        if kind == 0 {
                            chem_sim::DamageKind::Burn
                        } else {
                            chem_sim::DamageKind::Toxin
                        },
                        chem_sim::Units::whole(8),
                    ));
                    felt.write(ToClients {
                        targets: SendTargets::Single(chemist.client),
                        message: HazardFelt {
                            kind: if kind == 0 {
                                HazardKind::Blast
                            } else {
                                HazardKind::Smoke
                            },
                            strength: 0.55,
                            from: Some(emitter),
                        },
                    });
                }
                AttackPhase::Recovery {
                    left: ATTACK_RECOVERY,
                }
            }
            AttackPhase::Recovery { left } if left > dt => {
                AttackPhase::Recovery { left: left - dt }
            }
            AttackPhase::Recovery { .. } => AttackPhase::Cooldown { left: 5.0 },
        };
        progress.fixtures[index].attack = next;
    }
}

/// Keeps one replicated entity per `ai.*` fixture on the map, always, and
/// mirrors the running arc's state onto them.
fn sync_world(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    spots: Res<CrisisSpots>,
    mut devices: Query<(&mut AiDevice, &mut Interactable)>,
) {
    // Shown until the next arc replaces this one, so an isolated fixture
    // stays dark after the AI is beaten.
    let live = campaign
        .as_deref()
        .and_then(ai_arc)
        .is_some_and(|arc| progress.campaign == Some(arc.id));
    let mut fixtures: Vec<(&str, Transform)> = [CORE, MONITOR]
        .into_iter()
        .filter_map(|id| spots.get(id).map(|at| (id, at)))
        .collect();
    fixtures.extend(spots.with_prefix(TERMINALS));
    fixtures.extend(spots.with_prefix(VENTS));
    for (spot, at) in fixtures {
        let Some(role) = DeviceRole::of_spot(spot) else {
            continue;
        };
        let seized = if live { progress.fixture(spot) } else { None };
        let isolated = match role {
            DeviceRole::Core | DeviceRole::Monitor => live && progress.isolated,
            _ => seized.is_some_and(|fixture| fixture.isolated),
        };
        let wanted = AiDevice {
            spot: spot.to_string(),
            role,
            rogue: !isolated
                && match role {
                    DeviceRole::Core | DeviceRole::Monitor => live,
                    _ => seized.is_some(),
                },
            isolated,
            exposed: live && role == DeviceRole::Core && progress.disruption_left > 0.0,
            broken: live && role == DeviceRole::Core && progress.damage >= REQUIRED_STRIKES,
            damage: if live && role == DeviceRole::Core {
                progress.damage
            } else {
                0
            },
            charging: seized.is_some_and(|fixture| {
                !fixture.isolated && matches!(fixture.attack, AttackPhase::Warning { .. })
            }),
        };
        if let Some((mut device, mut prompt)) =
            devices.iter_mut().find(|(device, _)| device.spot == spot)
        {
            if *device != wanted {
                *device = wanted;
            }
            let label = device.label();
            if prompt.label != label {
                prompt.label = label.into();
            }
            continue;
        }
        commands.spawn((
            Interactable::new(wanted.label()),
            wanted,
            at,
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

fn sync_warnings(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    spots: Res<CrisisSpots>,
    warnings: Query<(Entity, &AiWarning)>,
) {
    // The running AI arc's id, as its warnings carry it.
    let current = campaign
        .as_deref()
        .filter(|c| running(c, &progress))
        .and_then(ai_arc)
        .map(|arc| arc.id.0);
    // Every committed warning, with the fixture it comes out of.
    let committed: Vec<(u8, [f32; 3], Vec3)> = progress
        .fixtures
        .iter()
        .filter(|fixture| !fixture.isolated)
        .filter_map(|fixture| {
            let AttackPhase::Warning { target, .. } = fixture.attack else {
                return None;
            };
            let kind = DeviceRole::of_spot(&fixture.spot)?.attack_kind()?;
            let emitter = spots.get(&fixture.spot)?.translation;
            Some((kind, target, emitter))
        })
        .collect();
    for (entity, warning) in &warnings {
        let keep = current.is_some_and(|id| {
            warning.campaign == id
                && committed
                    .iter()
                    .any(|(kind, target, _)| *kind == warning.kind && *target == warning.target)
        });
        if !keep {
            commands.entity(entity).despawn();
        }
    }
    let Some(campaign) = current else { return };
    for (kind, target, emitter) in committed {
        if warnings.iter().any(|(_, warning)| {
            warning.campaign == campaign && warning.kind == kind && warning.target == target
        }) {
            continue;
        }
        let locked = Vec3::from_array(target);
        let (at, rotation) = if kind == 0 {
            (locked + Vec3::Y * 0.04, Quat::IDENTITY)
        } else {
            let delta = Vec2::new(locked.x - emitter.x, locked.z - emitter.z).normalize_or_zero();
            let center = emitter + Vec3::new(delta.x * 1.75, 0.65, delta.y * 1.75);
            (center, Quat::from_rotation_y(delta.x.atan2(delta.y)))
        };
        commands.spawn((
            AiWarning {
                campaign,
                kind,
                target,
            },
            Transform::from_translation(at).with_rotation(rotation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::arc::{ArcLifecycle, Mode};

    fn ai_campaign() -> Campaign {
        let mut campaign = Campaign::new(AntagId::Ai, Mode::Chemist, 0);
        campaign.sole_mut().lifecycle = ArcLifecycle::Module;
        campaign
    }

    fn core_device() -> AiDevice {
        AiDevice {
            spot: CORE.into(),
            role: DeviceRole::Core,
            rogue: true,
            isolated: false,
            exposed: false,
            broken: false,
            damage: 0,
            charging: false,
        }
    }

    /// The real map's `ai.*` markers, placed at their authored positions.
    fn map_spots() -> CrisisSpots {
        let map = include_str!("../../assets/maps/lab.map");
        let mut spots = CrisisSpots::default();
        let mut id = None;
        let mut origin = None;
        for line in map.lines() {
            let line = line.trim();
            if line == "{" {
                id = None;
                origin = None;
            } else if let Some(rest) = line.strip_prefix("\"id\" \"") {
                id = Some(rest.trim_end_matches('"').to_string());
            } else if let Some(rest) = line.strip_prefix("\"origin\" \"") {
                let v: Vec<f32> = rest
                    .trim_end_matches('"')
                    .split_whitespace()
                    .filter_map(|n| n.parse().ok())
                    .collect();
                origin = (v.len() == 3).then(|| Vec3::new(-v[1] / 40.0, v[2] / 40.0, -v[0] / 40.0));
            } else if line == "}" {
                if let (Some(id), Some(at)) = (id.take(), origin.take()) {
                    if id.starts_with("ai.") {
                        spots.insert(id, Transform::from_translation(at));
                    }
                }
            }
        }
        spots
    }

    #[test]
    fn the_station_has_its_ai_fixtures_whether_or_not_the_ai_is_running() {
        let spots = map_spots();
        for id in CLAIMED {
            assert!(spots.get(id).is_some(), "missing map marker {id}");
        }
        assert!(spots.with_prefix(TERMINALS).len() >= 5);
        assert!(spots.with_prefix(VENTS).len() >= 5);
        let fixtures = 2 + station_fixtures(&spots).len();

        // A Cult career: every fixture stands on the station, idle.
        let mut app = App::new();
        app.insert_resource(Campaign::new(AntagId::Cult, Mode::Chemist, 0))
            .insert_resource(spots)
            .init_resource::<AiProgress>()
            .add_systems(Update, (initialize, sync_world).chain());
        app.update();
        let world = app.world_mut();
        let devices: Vec<AiDevice> = world.query::<&AiDevice>().iter(world).cloned().collect();
        assert_eq!(devices.len(), fixtures);
        assert!(devices
            .iter()
            .all(|device| !device.rogue && !device.isolated));
    }

    #[test]
    fn the_ai_spreads_from_the_core_as_synchronization_advances() {
        let spots = map_spots();
        let core = spots.get(CORE).unwrap().translation;
        let fixtures = station_fixtures(&spots);
        let mut progress = AiProgress::default();
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);

        spread(&mut progress, &spots, &mut rng);
        assert_eq!(progress.fixtures.len(), INITIAL_SEIZED);
        // The first seizures are among the fixtures nearest the core.
        let nearest = spread_candidates(&fixtures, &[], core);
        assert!(nearest[..SPREAD_CHOICES].contains(&progress.fixtures[0].spot.as_str()));

        // Isolating one frees no slot; only synchronization earns another.
        progress.fixtures[0].isolated = true;
        spread(&mut progress, &spots, &mut rng);
        assert_eq!(progress.fixtures.len(), INITIAL_SEIZED);
        progress.sync_left -= SPREAD_SECONDS;
        spread(&mut progress, &spots, &mut rng);
        assert_eq!(progress.fixtures.len(), INITIAL_SEIZED + 1);

        progress.sync_left = 0.0;
        spread(&mut progress, &spots, &mut rng);
        assert_eq!(progress.fixtures.len(), MAX_SEIZED);
        let mut unique: Vec<_> = progress.fixtures.iter().map(|f| &f.spot).collect();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), MAX_SEIZED, "a fixture is never seized twice");
    }

    #[test]
    fn spread_grows_from_live_fixtures_not_isolated_ones() {
        let fixtures = [
            ("ai.vent.a", Vec3::new(0.0, 0.0, 0.0)),
            ("ai.vent.b", Vec3::new(10.0, 0.0, 0.0)),
            ("ai.vent.c", Vec3::new(11.0, 0.0, 0.0)),
            ("ai.vent.d", Vec3::new(-1.0, 0.0, 0.0)),
        ];
        let seized = |isolated| {
            vec![RogueFixture {
                spot: "ai.vent.b".into(),
                isolated,
                attack: AttackPhase::default(),
            }]
        };
        let core = Vec3::ZERO;
        assert_eq!(
            spread_candidates(&fixtures, &seized(false), core)[0],
            "ai.vent.c"
        );
        // With nothing live, the core is where it reaches from again.
        assert_eq!(
            spread_candidates(&fixtures, &seized(true), core)[0],
            "ai.vent.a"
        );
    }

    #[test]
    fn isolation_handle_moves_through_locked_ready_and_pulled_states() {
        let mut device = core_device();
        let locked = handle_transform(&device).translation.y;
        let closed_cover = cover_transform(&device, 1).translation.y;
        device.exposed = true;
        assert!(cover_transform(&device, 1).translation.y < closed_cover);
        device.damage = REQUIRED_STRIKES;
        device.broken = true;
        let ready = handle_transform(&device).translation.y;
        device.isolated = true;
        let pulled = handle_transform(&device).translation.y;
        assert!(locked > ready && ready > pulled);
        let vent = AiDevice {
            role: DeviceRole::Vent,
            isolated: false,
            ..device
        };
        assert!(
            handle_transform(&vent).translation.y
                > handle_transform(&AiDevice {
                    isolated: true,
                    ..vent.clone()
                })
                .translation
                .y
        );
    }

    /// A seized terminal at the origin and a chemist `at`, run for a frame.
    fn terminal_attack_app(seized: bool, at: Vec3) -> App {
        let campaign = ai_campaign();
        let mut spots = CrisisSpots::default();
        spots.insert(CORE, Transform::from_xyz(-20.0, 0.0, 0.0));
        spots.insert("ai.terminal.test", Transform::default());
        let mut state = AiProgress {
            campaign: Some(campaign.sole().id),
            ..default()
        };
        if seized {
            state.fixtures.push(RogueFixture {
                spot: "ai.terminal.test".into(),
                isolated: false,
                attack: AttackPhase::Cooldown { left: 0.0 },
            });
        }
        let mut app = App::new();
        app.insert_resource(campaign)
            .insert_resource(spots)
            .insert_resource(state)
            .init_resource::<Time>()
            .init_resource::<RadioLog>()
            .add_message::<ToClients<HazardFelt>>()
            .add_systems(Update, attacks);
        app.world_mut().spawn((
            Chemist {
                client: ClientId::Server,
            },
            Body::default(),
            Transform::from_translation(at),
        ));
        app.update();
        app
    }

    #[test]
    fn a_seized_fixture_warns_from_where_it_stands() {
        let app = terminal_attack_app(true, Vec3::new(0.0, 0.0, 2.0));
        assert!(matches!(
            app.world().resource::<AiProgress>().fixtures[0].attack,
            AttackPhase::Warning { .. }
        ));
        let app = terminal_attack_app(true, Vec3::new(0.0, 0.0, 9.0));
        assert!(
            matches!(
                app.world().resource::<AiProgress>().fixtures[0].attack,
                AttackPhase::Cooldown { .. }
            ),
            "out of the terminal's reach"
        );
    }

    #[test]
    fn only_one_fixture_warns_at_a_time() {
        let mut app = terminal_attack_app(true, Vec3::new(0.0, 0.0, 2.0));
        let mut progress = app.world().resource::<AiProgress>().clone();
        progress.fixtures.push(RogueFixture {
            spot: "ai.vent.test".into(),
            isolated: false,
            attack: AttackPhase::Cooldown { left: 0.0 },
        });
        app.world_mut()
            .resource_mut::<CrisisSpots>()
            .insert("ai.vent.test", Transform::from_xyz(0.0, 0.0, 1.0));
        app.insert_resource(progress);
        app.update();
        let attacks: Vec<_> = app
            .world()
            .resource::<AiProgress>()
            .fixtures
            .iter()
            .map(|f| f.attack)
            .collect();
        assert!(matches!(attacks[0], AttackPhase::Warning { .. }));
        assert!(matches!(attacks[1], AttackPhase::Cooldown { .. }));
    }

    #[test]
    fn extra_strikes_on_broken_coupling_point_to_isolation_instead_of_disruption() {
        let campaign = ai_campaign();
        let state = AiProgress {
            campaign: Some(campaign.sole().id),
            damage: REQUIRED_STRIKES,
            ..default()
        };
        let mut app = App::new();
        app.insert_resource(campaign)
            .insert_resource(state)
            .init_resource::<RadioLog>()
            .add_message::<AiHit>()
            .add_systems(Update, receive_strikes);
        let target = app
            .world_mut()
            .spawn(AiDevice {
                broken: true,
                damage: REQUIRED_STRIKES,
                ..core_device()
            })
            .id();
        app.world_mut()
            .resource_mut::<Messages<AiHit>>()
            .write(AiHit {
                target,
                armed: true,
            });
        app.update();
        let feedback = &app
            .world()
            .resource::<RadioLog>()
            .entries
            .back()
            .unwrap()
            .text;
        assert!(feedback.contains("already broken"));
        assert!(feedback.contains("isolation handle"));
        assert_eq!(app.world().resource::<AiProgress>().effective_hits, 0);
    }

    #[test]
    fn fixtures_mirror_seizure_charging_and_isolation() {
        let spots = map_spots();
        let campaign = ai_campaign();
        let id = campaign.sole().id;
        let mut app = App::new();
        app.insert_resource(campaign)
            .insert_resource(spots)
            .init_resource::<AiProgress>()
            .add_systems(Update, (initialize, sync_world).chain());
        app.update();
        assert_eq!(app.world().resource::<AiProgress>().campaign, Some(id));
        let [first, second] = ["ai.vent.engineering", "ai.terminal.cargo"];
        app.world_mut().resource_mut::<AiProgress>().fixtures = vec![
            RogueFixture {
                spot: first.into(),
                isolated: true,
                attack: AttackPhase::default(),
            },
            RogueFixture {
                spot: second.into(),
                isolated: false,
                attack: AttackPhase::Warning {
                    left: 1.0,
                    target: [0.0; 3],
                },
            },
        ];
        app.update();
        let world = app.world_mut();
        let devices: Vec<AiDevice> = world.query::<&AiDevice>().iter(world).cloned().collect();
        let device = |spot: &str| devices.iter().find(|d| d.spot == spot).unwrap();
        assert!(device(first).isolated && !device(first).rogue);
        assert!(device(second).rogue && device(second).charging);
        assert!(device(CORE).rogue);
        let idle = devices
            .iter()
            .filter(|d| matches!(d.role, DeviceRole::Terminal | DeviceRole::Vent))
            .filter(|d| !d.rogue && !d.isolated)
            .count();
        assert_eq!(
            idle,
            devices.len() - 2 - 2,
            "everything else stays an ordinary fixture"
        );
    }

    #[test]
    fn isolating_the_core_shuts_every_fixture_down() {
        let mut state = AiProgress::default();
        state.fixtures.push(RogueFixture {
            spot: "ai.vent.a".into(),
            isolated: false,
            attack: AttackPhase::Warning {
                left: 1.0,
                target: [0.0; 3],
            },
        });
        state.shut_down();
        assert!(state.fixtures.iter().all(|f| f.isolated));
        assert!(matches!(
            state.fixtures[0].attack,
            AttackPhase::Recovery { .. }
        ));
    }

    #[test]
    fn core_requires_disruption_strikes_and_isolation_even_with_every_fixture_cut() {
        let mut state = AiProgress::default();
        assert!(!state.strike());
        assert!(state.disrupt());
        assert!(state.strike());
        state.tick(DISRUPTION_SECONDS + 1.0);
        assert_eq!(state.damage, 1);
        assert!(!state.strike());
        assert!(state.disrupt());
        assert!(state.strike());
        assert!(state.strike());
        assert_eq!(state.damage, REQUIRED_STRIKES);
        assert!(!state.isolated);
        let before = state.sync_left;
        assert!(!state.tick(100.0));
        assert_eq!(state.sync_left, before);
    }

    #[test]
    fn save_round_trip_keeps_separate_control_and_coupling_progress() {
        let mut state = AiProgress {
            campaign: Some(CampaignId(44)),
            ..default()
        };
        state.fixtures.push(RogueFixture {
            spot: "ai.vent.a".into(),
            isolated: true,
            attack: AttackPhase::Recovery { left: 3.0 },
        });
        state.disrupt();
        state.strike();
        state.tick(2.0);
        let saved: AiProgress = ron::from_str(&ron::to_string(&state).unwrap()).unwrap();
        assert_eq!(saved, state);
    }

    #[test]
    fn a_save_from_the_two_relay_prototype_still_loads() {
        let old = "(campaign: Some((3)), relays: (false, true), disruption_left: 0.0, damage: 1, \
                   isolated: false, sync_left: 300.0, warned: true, chemical_attempts: 1, \
                   effective_doses: 1, melee_attempts: 1, effective_hits: 1, \
                   attacks: (Cooldown(left: 1.0), Recovery(left: 2.0)))";
        let loaded: AiProgress = ron::from_str(old).unwrap();
        assert_eq!(loaded.damage, 1);
        assert!(loaded.fixtures.is_empty());
    }

    #[test]
    fn attacks_only_hit_the_committed_footprint_or_vent_lane() {
        let emitter = Vec3::ZERO;
        let locked = Vec3::new(0.0, 0.0, 2.0);
        assert!(attack_hits(0, emitter, locked, Vec3::new(0.5, 0.0, 2.2)));
        assert!(!attack_hits(0, emitter, locked, Vec3::new(1.2, 0.0, 2.0)));
        assert!(attack_hits(1, emitter, locked, Vec3::new(0.5, 0.0, 2.2)));
        assert!(!attack_hits(1, emitter, locked, Vec3::new(1.0, 0.0, 2.2)));
        assert!(!attack_hits(1, emitter, locked, Vec3::new(0.0, 0.0, -1.0)));
        assert!(!attack_hits(1, emitter, locked, Vec3::new(0.0, 2.0, 2.0)));
        let wall = (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.5, 1.0, 0.1));
        assert!(!attack_exposes(
            1,
            emitter,
            locked,
            locked,
            [wall].into_iter()
        ));
        assert!(attack_exposes(
            1,
            emitter,
            locked,
            locked,
            std::iter::empty()
        ));
    }

    #[test]
    fn chemical_disruption_only_pauses_the_remaining_sync_time() {
        let mut state = AiProgress::default();
        state.disruption_left = 2.0;
        state.tick(1.0);
        assert_eq!(state.sync_left, SYNC_SECONDS);
        state.tick(2.0);
        assert_eq!(state.sync_left, SYNC_SECONDS - 1.0);
    }
}
