//! Local rogue-control prototype. Its state belongs to the campaign, while
//! the visible cabinets are rebuilt from map spots after loading a save.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::body::{ApplyHeldRequested, Body};
use crate::chem_data::ChemDb;
use crate::containers::{Container, ContainerKind, InventorySlot, item_in_hand};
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
                    (dress_devices, refresh_devices, dress_warnings),
                )
                    .run_if(in_state(crate::AppState::Playing))
                    .run_if(crate::session::career_session),
            );
    }
}

/// A greybox uses existing, map-validated Engineering and maintenance spots.
/// No door or chemistry-machine ownership is taken during this first slice.
const SPOTS: [&str; 4] = [
    "blob.d_engineering",
    "blob.d_hall1",
    "blob.d_hall2",
    "blob.d_engineering_2",
];
const DISRUPTION_SECONDS: f32 = 18.0;
const SYNC_SECONDS: f32 = 600.0;
const WATER_UNITS: f32 = 2.0;
const REQUIRED_STRIKES: u8 = 3;
const ATTACK_WARNING: f32 = 3.0;
const ATTACK_RECOVERY: f32 = 12.0;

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
    FloorRelay,
    VentRelay,
    Monitor,
}

impl DeviceRole {
    fn index(self) -> usize {
        match self {
            Self::Core => 0,
            Self::FloorRelay => 1,
            Self::VentRelay => 2,
            Self::Monitor => 3,
        }
    }

    fn label(self, state: &AiProgress) -> &'static str {
        match self {
            Self::Core if state.isolated => "Isolated command core",
            Self::Core if state.damage >= REQUIRED_STRIKES => "Pull core isolation handle",
            Self::Core if state.disruption_left > 0.0 => "Exposed command coupling",
            Self::Core => "Energized command coupling",
            Self::FloorRelay if state.relays[0] => "Floor discharge relay: pull safety handle",
            Self::FloorRelay => "Isolated floor discharge relay",
            Self::VentRelay if state.relays[1] => "Vent burst relay: pull safety handle",
            Self::VentRelay => "Isolated vent burst relay",
            Self::Monitor => "Tracking monitor",
        }
    }
}

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiProgress {
    pub campaign: Option<CampaignId>,
    /// A pulled handle is durable and cannot be reasserted by ordinary repair.
    pub relays: [bool; 2],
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
    /// Each weapon can have one committed warning and must recover before
    /// looking for a target again. Saves retain the warning and locked point.
    pub attacks: [AttackPhase; 2],
}

impl Default for AiProgress {
    fn default() -> Self {
        Self {
            campaign: None,
            relays: [true; 2],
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
            attacks: [
                AttackPhase::Cooldown { left: 8.0 },
                AttackPhase::Cooldown { left: 25.0 },
            ],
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
}

/// Public device identity and coarse state. Private timers stay on the host.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiDevice {
    pub campaign: u64,
    pub role: DeviceRole,
    pub isolated: bool,
    pub exposed: bool,
    pub broken: bool,
    /// Public, durable coupling damage; the three physical marks mirror hits.
    pub damage: u8,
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

fn active(campaign: &Campaign) -> bool {
    campaign.antag == AntagId::Ai && campaign.module_owned()
}

fn initialize(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    db: Option<Res<ChemDb>>,
    mut progress: ResMut<AiProgress>,
    mut missing_reported: Local<bool>,
) {
    let Some(campaign) = campaign else { return };
    if !active(&campaign) || campaign.outcome.is_some() || progress.campaign == Some(campaign.id) {
        return;
    }
    if SPOTS.iter().any(|spot| spots.get(spot).is_none()) {
        if !*missing_reported {
            error!("rogue AI: missing Engineering map spot; encounter suspended");
            *missing_reported = true;
        }
        return;
    }
    *progress = AiProgress {
        campaign: Some(campaign.id),
        ..default()
    };
    // A first-time forced run must not depend on an NPC vendor having stock.
    // The lab's water supply can refill this bottle after missed windows.
    if let Some(at) = spots.get(SPOTS[1]).map(|spot| spot.translation) {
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

#[allow(clippy::too_many_arguments)]
fn interact(
    mut requests: MessageReader<FromClient<InteractRequested>>,
    campaign: Option<Res<Campaign>>,
    mut progress: ResMut<AiProgress>,
    devices: Query<(&AiDevice, &Transform)>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    solids: Query<(&Transform, &Solid)>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(campaign) = campaign else { return };
    if !active(&campaign) || campaign.outcome.is_some() {
        return;
    }
    for request in requests.read() {
        let Ok((device, at)) = devices.get(request.target) else {
            continue;
        };
        if device.campaign != campaign.id.0
            || valid_action(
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
        let line = match device.role {
            DeviceRole::FloorRelay if progress.relays[0] => {
                progress.relays[0] = false;
                "The floor relay's safety handle locks down. Its discharge circuit goes quiet."
            }
            DeviceRole::VentRelay if progress.relays[1] => {
                progress.relays[1] = false;
                "The vent relay's safety handle locks down. Its shutters go still."
            }
            DeviceRole::Core if progress.damage >= REQUIRED_STRIKES && !progress.isolated => {
                progress.isolated = true;
                progress.relays = [false; 2];
                progress.attacks = [AttackPhase::Recovery {
                    left: ATTACK_RECOVERY,
                }; 2];
                "The broken command coupling is physically isolated. The core shuts down."
            }
            DeviceRole::Core if progress.disruption_left > 0.0 => {
                "The exposed coupling is still intact. Strike its plates before the protection returns."
            }
            DeviceRole::Core => {
                "The coupling is energized. A conductive splash could trip its protection long enough to break it."
            }
            DeviceRole::FloorRelay => "The floor discharge relay is already isolated.",
            DeviceRole::VentRelay => "The vent burst relay is already isolated.",
            DeviceRole::Monitor => {
                "The monitor shows two local sensor feeds: floor coupling and vent. Each has its own relay."
            }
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
    if !active(&campaign) || campaign.outcome.is_some() {
        return;
    }
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok((device, at)) = devices.get(target) else {
            continue;
        };
        if device.campaign != campaign.id.0 || device.role != DeviceRole::Core {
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
    if !active(&campaign) || campaign.outcome.is_some() {
        return;
    }
    for hit in hits.read() {
        let Ok(device) = devices.get(hit.target) else {
            continue;
        };
        if device.campaign != campaign.id.0 || device.role != DeviceRole::Core {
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

fn advance(
    time: Res<Time>,
    arc: Option<Res<crate::arc::Script>>,
    campaign: Option<ResMut<Campaign>>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
) {
    let Some(mut campaign) = campaign else { return };
    if !active(&campaign) || campaign.outcome.is_some() || progress.campaign != Some(campaign.id) {
        return;
    }
    if progress.isolated {
        if let Some(arc) = arc {
            crate::arc::finish_with_line(
                &arc.0,
                &mut campaign,
                ArcOutcome::StoppedDirectly,
                &mut radio,
                Some("Engineering isolated the rogue command core. Its relays are safe."),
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
    if progress.tick(time.delta_secs().min(0.25)) {
        // The hostile leases belong to this campaign. They do not persist
        // into the next shift after the lost arc has been resolved.
        progress.relays = [false; 2];
        progress.attacks = [AttackPhase::Recovery {
            left: ATTACK_RECOVERY,
        }; 2];
        if let Some(arc) = arc {
            crate::arc::finish_with_line(
                &arc.0,
                &mut campaign,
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

fn attack_hits(kind: usize, emitter: Vec3, locked: Vec3, player: Vec3) -> bool {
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
    kind: usize,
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
    if !active(&campaign)
        || campaign.outcome.is_some()
        || progress.campaign != Some(campaign.id)
        || progress.isolated
    {
        return;
    }
    let emitters = [SPOTS[1], SPOTS[0]];
    let dt = time.delta_secs().clamp(0.0, 0.25);
    for kind in 0..2 {
        if !progress.relays[kind] {
            progress.attacks[kind] = AttackPhase::Recovery {
                left: ATTACK_RECOVERY,
            };
            continue;
        }
        let Some(emitter) = spots.get(emitters[kind]).map(|at| at.translation) else {
            continue;
        };
        let phase = progress.attacks[kind];
        progress.attacks[kind] = match phase {
            AttackPhase::Cooldown { left } if left > dt => {
                AttackPhase::Cooldown { left: left - dt }
            }
            AttackPhase::Cooldown { .. } => {
                if progress.attacks.iter().enumerate().any(|(other, phase)| {
                    other != kind
                        && matches!(
                            phase,
                            AttackPhase::Warning { .. } | AttackPhase::Recovery { .. }
                        )
                }) {
                    progress.attacks[kind] = AttackPhase::Cooldown { left: 0.5 };
                    continue;
                }
                let target = chemists.iter().find_map(|(at, body, _)| {
                    let point = at.translation;
                    let range = if kind == 0 { 5.0 } else { 3.4 };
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
                        if kind == 0 { "The floor coupling fixes on a patch of floor. A capacitor begins to charge." }
                        else { "The vent louvers turn toward a fixed lane and begin to pressurize." }).urgent());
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
    }
}

fn sync_world(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    spots: Res<CrisisSpots>,
    mut devices: Query<(Entity, &mut AiDevice, &mut Interactable)>,
) {
    let current = campaign
        .as_ref()
        .filter(|c| active(c) && progress.campaign == Some(c.id));
    for (entity, device, _) in &mut devices {
        if current.is_none_or(|c| device.campaign != c.id.0) {
            commands.entity(entity).despawn();
        }
    }
    let Some(campaign) = current else { return };
    let roles = [
        DeviceRole::Core,
        DeviceRole::FloorRelay,
        DeviceRole::VentRelay,
        DeviceRole::Monitor,
    ];
    for role in roles {
        let Some(at) = spots.get(SPOTS[role.index()]) else {
            continue;
        };
        let wanted = AiDevice {
            campaign: campaign.id.0,
            role,
            isolated: match role {
                DeviceRole::Core => progress.isolated,
                DeviceRole::FloorRelay => !progress.relays[0],
                DeviceRole::VentRelay => !progress.relays[1],
                DeviceRole::Monitor => progress.isolated,
            },
            exposed: role == DeviceRole::Core && progress.disruption_left > 0.0,
            broken: role == DeviceRole::Core && progress.damage >= REQUIRED_STRIKES,
            damage: if role == DeviceRole::Core {
                progress.damage
            } else {
                0
            },
        };
        if let Some((_, mut device, mut prompt)) = devices
            .iter_mut()
            .find(|(_, d, _)| d.campaign == wanted.campaign && d.role == role)
        {
            if *device != wanted {
                *device = wanted;
            }
            let label = role.label(&progress);
            if prompt.label != label {
                prompt.label = label.into();
            }
            continue;
        }
        commands.spawn((
            wanted,
            Interactable::new(role.label(&progress)),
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
    let current = campaign
        .as_ref()
        .filter(|c| active(c) && c.outcome.is_none() && progress.campaign == Some(c.id));
    for (entity, warning) in &warnings {
        let keep = current.is_some_and(|c| warning.campaign == c.id.0
            && matches!(progress.attacks[usize::from(warning.kind)], AttackPhase::Warning { target, .. } if target == warning.target));
        if !keep {
            commands.entity(entity).despawn();
        }
    }
    let Some(campaign) = current else { return };
    for kind in 0..2 {
        let AttackPhase::Warning { target, .. } = progress.attacks[kind] else {
            continue;
        };
        if warnings.iter().any(|(_, warning)| {
            warning.campaign == campaign.id.0
                && usize::from(warning.kind) == kind
                && warning.target == target
        }) {
            continue;
        }
        let locked = Vec3::from_array(target);
        let (at, rotation) = if kind == 0 {
            (locked + Vec3::Y * 0.04, Quat::IDENTITY)
        } else {
            let Some(emitter) = spots.get(SPOTS[0]).map(|at| at.translation) else {
                continue;
            };
            let delta = Vec2::new(locked.x - emitter.x, locked.z - emitter.z).normalize_or_zero();
            let center = emitter + Vec3::new(delta.x * 1.75, 0.65, delta.y * 1.75);
            (center, Quat::from_rotation_y(delta.x.atan2(delta.y)))
        };
        commands.spawn((
            AiWarning {
                campaign: campaign.id.0,
                kind: kind as u8,
                target,
            },
            Transform::from_translation(at).with_rotation(rotation),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }
}

#[derive(Resource)]
struct GreyboxVisuals {
    cabinet: Handle<Mesh>,
    core: Handle<Mesh>,
    handle: Handle<Mesh>,
    cover: Handle<Mesh>,
    damage_mark: Handle<Mesh>,
    monitor: Handle<Mesh>,
    active: Handle<StandardMaterial>,
    safe: Handle<StandardMaterial>,
    exposed: Handle<StandardMaterial>,
    broken: Handle<StandardMaterial>,
    scar: Handle<StandardMaterial>,
    warning_floor: Handle<Mesh>,
    warning_vent: Handle<Mesh>,
    warning: Handle<StandardMaterial>,
}

fn prepare_visuals(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(GreyboxVisuals {
        cabinet: meshes.add(Cuboid::new(0.55, 0.7, 0.25)),
        core: meshes.add(Cuboid::new(0.8, 1.3, 0.65)),
        handle: meshes.add(Cuboid::new(0.14, 0.30, 0.12)),
        cover: meshes.add(Cuboid::new(0.72, 0.56, 0.05)),
        damage_mark: meshes.add(Cuboid::new(0.14, 0.24, 0.04)),
        monitor: meshes.add(Cuboid::new(0.5, 0.16, 0.2)),
        active: materials.add(Color::srgb(0.20, 0.35, 0.45)),
        safe: materials.add(Color::srgb(0.25, 0.30, 0.28)),
        exposed: materials.add(Color::srgb(0.55, 0.39, 0.13)),
        broken: materials.add(Color::srgb(0.52, 0.52, 0.43)),
        scar: materials.add(Color::srgb(0.05, 0.09, 0.10)),
        warning_floor: meshes.add(Cylinder::new(1.0, 0.025)),
        warning_vent: meshes.add(Cuboid::new(1.6, 1.3, 3.5)),
        warning: materials.add(StandardMaterial {
            base_color: Color::srgba(0.85, 0.35, 0.10, 0.27),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        }),
    });
}

fn dress_warnings(
    mut commands: Commands,
    visuals: Option<Res<GreyboxVisuals>>,
    warnings: Query<(Entity, &AiWarning), Without<Dressed>>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, warning) in &warnings {
        let mesh = if warning.kind == 0 {
            visuals.warning_floor.clone()
        } else {
            visuals.warning_vent.clone()
        };
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                parent.spawn((
                    Mesh3d(mesh),
                    MeshMaterial3d(visuals.warning.clone()),
                    Transform::default(),
                ));
            });
    }
}

#[derive(Component)]
struct Dressed;

#[derive(Component, Clone, Copy)]
enum DeviceVisualPart {
    Shell,
    Handle,
    Cover(i8),
    DamageMark(u8),
}

fn device_material(
    device: &AiDevice,
    part: DeviceVisualPart,
    visuals: &GreyboxVisuals,
) -> Handle<StandardMaterial> {
    match part {
        DeviceVisualPart::DamageMark(index) if index < device.damage => visuals.scar.clone(),
        DeviceVisualPart::DamageMark(_) if device.exposed => visuals.exposed.clone(),
        DeviceVisualPart::DamageMark(_) => visuals.active.clone(),
        DeviceVisualPart::Handle if device.broken && !device.isolated => visuals.exposed.clone(),
        _ if device.isolated => visuals.safe.clone(),
        _ if device.broken => visuals.broken.clone(),
        _ if device.exposed => visuals.exposed.clone(),
        _ => visuals.active.clone(),
    }
}

fn handle_transform(device: &AiDevice) -> Transform {
    // The handle hangs down only once isolation is available, then settles
    // lower again when pulled. The shape carries the action without a radio cue.
    let (y, z) = if device.role == DeviceRole::Core {
        (
            if device.isolated {
                -0.20
            } else if device.broken {
                -0.06
            } else {
                0.16
            },
            0.48,
        )
    } else {
        (if device.isolated { -0.08 } else { 0.12 }, 0.19)
    };
    Transform::from_xyz(0.0, y, z)
}

fn cover_transform(device: &AiDevice, face: i8) -> Transform {
    let opened = device.exposed || device.broken || device.isolated;
    Transform::from_xyz(
        0.0,
        if opened { -0.28 } else { 0.32 },
        f32::from(face) * 0.36,
    )
}

fn dress_devices(
    mut commands: Commands,
    visuals: Option<Res<GreyboxVisuals>>,
    devices: Query<(Entity, &AiDevice), (With<AiDevice>, Without<Dressed>)>,
) {
    let Some(visuals) = visuals else { return };
    for (entity, device) in &devices {
        let mesh = match device.role {
            DeviceRole::Core => visuals.core.clone(),
            DeviceRole::Monitor => visuals.monitor.clone(),
            _ => visuals.cabinet.clone(),
        };
        commands
            .entity(entity)
            .insert(Dressed)
            .with_children(|parent| {
                parent.spawn((
                    Mesh3d(mesh),
                    MeshMaterial3d(device_material(device, DeviceVisualPart::Shell, &visuals)),
                    DeviceVisualPart::Shell,
                    Transform::default(),
                ));
                if device.role != DeviceRole::Monitor {
                    parent.spawn((
                        Mesh3d(visuals.handle.clone()),
                        MeshMaterial3d(device_material(device, DeviceVisualPart::Handle, &visuals)),
                        DeviceVisualPart::Handle,
                        handle_transform(device),
                    ));
                }
                if device.role == DeviceRole::Core {
                    for face in [-1, 1] {
                        parent.spawn((
                            Mesh3d(visuals.cover.clone()),
                            MeshMaterial3d(device_material(
                                device,
                                DeviceVisualPart::Cover(face),
                                &visuals,
                            )),
                            DeviceVisualPart::Cover(face),
                            cover_transform(device, face),
                        ));
                    }
                    for index in 0..REQUIRED_STRIKES {
                        // Inset bars become dark, raised fractures as blows land.
                        // Mirror them on both faces so the cue survives approach
                        // from either maintenance corridor.
                        for face in [-1.0, 1.0] {
                            parent.spawn((
                                Mesh3d(visuals.damage_mark.clone()),
                                MeshMaterial3d(device_material(
                                    device,
                                    DeviceVisualPart::DamageMark(index),
                                    &visuals,
                                )),
                                DeviceVisualPart::DamageMark(index),
                                Transform::from_xyz(
                                    (f32::from(index) - 1.0) * 0.22,
                                    0.38,
                                    face * if index < device.damage { 0.36 } else { 0.34 },
                                ),
                            ));
                        }
                    }
                }
            });
    }
}

fn refresh_devices(
    visuals: Option<Res<GreyboxVisuals>>,
    devices: Query<(&AiDevice, &Children), Changed<AiDevice>>,
    mut parts: Query<(
        &DeviceVisualPart,
        &mut MeshMaterial3d<StandardMaterial>,
        &mut Transform,
    )>,
) {
    let Some(visuals) = visuals else { return };
    for (device, children) in &devices {
        for child in children.iter() {
            if let Ok((part, mut assigned, mut transform)) = parts.get_mut(child) {
                assigned.0 = device_material(device, *part, &visuals);
                match part {
                    DeviceVisualPart::Handle => *transform = handle_transform(device),
                    DeviceVisualPart::Cover(face) => *transform = cover_transform(device, *face),
                    DeviceVisualPart::DamageMark(index) => {
                        transform.translation.z = transform.translation.z.signum()
                            * if *index < device.damage { 0.36 } else { 0.34 };
                    }
                    DeviceVisualPart::Shell => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::arc::{ArcLifecycle, Mode};

    #[test]
    fn isolation_handle_moves_through_locked_ready_and_pulled_states() {
        let mut device = AiDevice {
            campaign: 1,
            role: DeviceRole::Core,
            isolated: false,
            exposed: false,
            broken: false,
            damage: 0,
        };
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
        let relay = AiDevice {
            role: DeviceRole::FloorRelay,
            isolated: false,
            ..device
        };
        assert!(
            handle_transform(&relay).translation.y
                > handle_transform(&AiDevice {
                    isolated: true,
                    ..relay
                })
                .translation
                .y
        );
    }

    #[test]
    fn floor_sensor_warns_from_its_local_emitter_when_core_monitor_is_behind_a_wall() {
        let mut campaign = Campaign::new(AntagId::Ai, Mode::Chemist, 0);
        campaign.lifecycle = ArcLifecycle::Module;
        let mut spots = CrisisSpots::default();
        spots.insert(SPOTS[0], Transform::from_xyz(-2.0, 0.0, 2.0));
        spots.insert(SPOTS[1], Transform::from_xyz(0.0, 0.0, 0.0));
        spots.insert(SPOTS[2], Transform::from_xyz(10.0, 0.0, 0.0));
        spots.insert(SPOTS[3], Transform::from_xyz(-2.0, 0.0, 2.0));
        let player = Vec3::new(0.0, 0.0, 2.0);
        let wall = Vec3::new(-1.0, 0.0, 2.0);
        assert!(!clear_segment(
            spots.get(SPOTS[3]).unwrap().translation,
            player,
            [(wall, Vec3::new(0.1, 1.0, 0.4))].into_iter()
        ));
        let mut state = AiProgress {
            campaign: Some(campaign.id),
            ..default()
        };
        state.relays[1] = false;
        state.attacks[0] = AttackPhase::Cooldown { left: 0.0 };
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
            Transform::from_translation(player),
        ));
        app.world_mut().spawn((
            Solid {
                half_extents: Vec3::new(0.1, 1.0, 0.4),
            },
            Transform::from_translation(wall),
        ));
        app.update();
        assert!(matches!(
            app.world().resource::<AiProgress>().attacks[0],
            AttackPhase::Warning { .. }
        ));
    }

    #[test]
    fn extra_strikes_on_broken_coupling_point_to_isolation_instead_of_disruption() {
        let mut campaign = Campaign::new(AntagId::Ai, Mode::Chemist, 0);
        campaign.lifecycle = ArcLifecycle::Module;
        let campaign_id = campaign.id.0;
        let state = AiProgress {
            campaign: Some(campaign.id),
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
                campaign: campaign_id,
                role: DeviceRole::Core,
                isolated: false,
                exposed: false,
                broken: true,
                damage: REQUIRED_STRIKES,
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
    fn forced_run_rebuilds_four_devices_and_keeps_saved_relay_cuts() {
        let map = include_str!("../../assets/maps/lab.map");
        let mut spots = CrisisSpots::default();
        for (index, id) in SPOTS.into_iter().enumerate() {
            assert!(
                map.contains(&format!("\"id\" \"{id}\"")),
                "missing real map marker {id}"
            );
            spots.insert(id, Transform::from_xyz(index as f32 * 2.0, 0.5, 0.0));
        }
        let mut campaign = Campaign::new(AntagId::Ai, Mode::Chemist, 0);
        campaign.lifecycle = ArcLifecycle::Module;
        let id = campaign.id;
        let mut app = App::new();
        app.insert_resource(campaign)
            .insert_resource(spots)
            .init_resource::<AiProgress>()
            .add_systems(Update, (initialize, sync_world).chain());
        app.update();
        assert_eq!(app.world().resource::<AiProgress>().campaign, Some(id));
        let world = app.world_mut();
        let mut devices = world.query::<&AiDevice>();
        assert_eq!(devices.iter(world).count(), 4);
        app.world_mut().resource_mut::<AiProgress>().relays[0] = false;
        app.update();
        assert!(!app.world().resource::<AiProgress>().relays[0]);
        let world = app.world_mut();
        let mut devices = world.query::<&AiDevice>();
        let floor = devices
            .iter(world)
            .find(|device| device.role == DeviceRole::FloorRelay)
            .copied()
            .unwrap();
        assert!(floor.isolated);
        app.world_mut().resource_mut::<AiProgress>().damage = 2;
        app.update();
        let world = app.world_mut();
        let mut devices = world.query::<&AiDevice>();
        let core = devices
            .iter(world)
            .find(|device| device.role == DeviceRole::Core)
            .copied()
            .unwrap();
        assert_eq!(core.damage, 2);
        assert!(!core.broken);
    }

    #[test]
    fn core_requires_disruption_strikes_and_isolation_even_after_both_relays_are_cut() {
        let mut state = AiProgress::default();
        state.relays = [false; 2];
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
        state.relays[1] = false;
        state.disrupt();
        state.strike();
        state.tick(2.0);
        let saved: AiProgress = ron::from_str(&ron::to_string(&state).unwrap()).unwrap();
        assert_eq!(saved, state);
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
