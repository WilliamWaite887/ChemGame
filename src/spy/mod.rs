//! The Syndicate spy: a physical theft operation, the first replacement arc
//! from `docs/antagonist-expansion-plan.md` (section 5, packets P0–P1).
//!
//! Runs only for a campaign whose [`crate::arc::ArcLifecycle`] is `Module`,
//! which today means the debug antagonist test save. Ordinary careers still
//! draw the legacy Spy arc until this one passes its playtest gate.
//!
//! One operative under a service cover walks the whole operation in person:
//! plant an extraction transmitter in Cargo, clamp a tamper module on the
//! Bridge assay locker, open the locker, carry the cartridge to the
//! transmitter and send it. Every step is visible work at a real site and
//! stops when they are interrupted — nothing happens where they are not.
//!
//! The player can stop it early (cut the tamper, seize the transmitter, take
//! the cartridge into custody once the tampering is known), or catch them:
//! once exposed they are fair game ([`InterventionGrounds`]), strike back with
//! a warned [`CommittedStrike`], throw one smoke charge, and surrender when
//! beaten. Capture is an explicit secure interaction, never mere collapse.
//!
//! **Private versus public.** [`SpyState`] is host-only and saved in
//! `progress.ron`; it holds who the operative is and what they plan.
//! Everything peers need is a projection: [`SpyDevice`] on the fixtures,
//! [`CarriesCartridge`] on the operative, and the [`AssayCartridge`] item.
//!
//! **One source of truth.** Interactions and the operative mutate
//! [`SpyOperation`]; [`sync_world`] makes the entities match it. That is also
//! the whole of reload: entities are rebuilt from the saved operation. The one
//! exception is a loose cartridge, which the world snapshot owns (see
//! `world_state`); the operation never re-creates one it has let go of.

use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, Solution, StatusKind};
use serde::{Deserialize, Serialize};

use crate::arc::director::PressureLeases;
use crate::arc::{ArcOutcome, Campaign, CampaignId};
use crate::body::{Bloodstream, Body};
use crate::combat::{CommittedStrike, InterventionGrounds};
use crate::crew::{CrewDef, CrewRoute, Errand, ErrandGoal};
use crate::hazards::{SmokeCloud, SmokePayload};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::threat;
use crate::utility_ai::{Discharged, ReturnedOnDischarge};
use crate::AppState;

pub struct SpyPlugin;

impl Plugin for SpyPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(threat::ScriptPlugin::<SpyScript>::new(
            "data/station.spy.ron",
            "spy.ron",
        ))
        .init_resource::<SpyState>()
        .add_systems(OnEnter(AppState::Playing), load_spy_visuals);
        support::register(app);
        case::register(app);
        app.add_systems(
            Update,
            (
                (
                    handle_spy_interactions,
                    drive_operation,
                    sync_world,
                    admit_to_medical,
                )
                    .chain()
                    // Admission lands the same frame Medical opens the case,
                    // so the lent control state is never seen half-built.
                    .before(crate::utility_ai::UtilityAiSet::BuildContext)
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(spy_active),
                (
                    dress_spy_devices,
                    dress_cartridges,
                    dress_carried_cartridges,
                ),
            )
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

/// This save drew the replacement Spy and its arc is still open.
fn spy_active(campaign: Option<Res<Campaign>>) -> bool {
    campaign.is_some_and(|campaign| {
        campaign
            .module_arc(crate::arc::AntagId::Spy)
            .is_some_and(|arc| arc.outcome.is_none())
    })
}

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

#[derive(Asset, TypePath, Deserialize, Clone, Debug)]
pub struct SpyScript {
    pub operative: OperativeDef,
    pub sites: Vec<SiteDef>,
    pub begin_after_seconds: f32,
    pub work: WorkTimes,
    pub tamper_modules: u32,
    pub disruption_charges: u32,
    pub disruption_trigger_metres: f32,
    pub disruption_radius: f32,
    pub disruption_seconds: f32,
    pub strike: StrikeDef,
    pub surrender_damage: f32,
    pub witness_metres: f32,
    pub lines: SpyLines,
    pub support: support::SupportDef,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OperativeDef {
    pub name: String,
    pub role: String,
    pub color: [f32; 3],
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteRole {
    Transmitter,
    Tamper,
    Locker,
    Cache,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SiteDef {
    pub role: SiteRole,
    pub spot: String,
}

#[derive(Deserialize, Clone, Copy, Debug)]
pub struct WorkTimes {
    pub plant: f32,
    pub install: f32,
    pub restock: f32,
    pub theft: f32,
    pub extraction: f32,
}

#[derive(Deserialize, Clone, Copy, Debug)]
pub struct StrikeDef {
    pub brute: i32,
    pub reach: f32,
    pub warning: f32,
    pub recovery: f32,
    pub every: f32,
}

impl StrikeDef {
    fn component(self) -> CommittedStrike {
        CommittedStrike::new(
            self.brute,
            self.reach,
            self.warning,
            self.recovery,
            self.every,
        )
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct SpyLines {
    /// A crew member who sees the clamp. What they saw, not what to do.
    pub tamper_report: String,
    /// The chemist's own realisation on watching the operative at work.
    pub exposed: String,
    /// A crew member who hears the relay transmitting.
    pub extraction_warning: String,
    pub surrendered: String,
    /// An exposed operative back on their feet after Medical: the warning
    /// that they are about to be trouble again.
    pub recovered: String,
    pub secured: String,
    pub withdrawn: String,
    pub extracted: String,
    /// Read off the cut clamp: points at the relay.
    pub clamp_tag: String,
    /// Read off the seized relay: names the operative.
    pub relay_tag: String,
}

impl SpyScript {
    fn site(&self, spots: &CrisisSpots, role: SiteRole) -> Option<Vec3> {
        let def = self.sites.iter().find(|site| site.role == role)?;
        spots.get(&def.spot).map(|transform| transform.translation)
    }
}

pub(crate) type Script = threat::Authored<SpyScript>;

// ---------------------------------------------------------------------------
// Private, persisted state
// ---------------------------------------------------------------------------

/// The live operation, if this save has one. Host-only: never replicated,
/// because it names the operative and their next move.
#[derive(Resource, Default, Clone, Debug)]
pub struct SpyState(pub Option<SpyOperation>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpyPhase {
    /// Not on the station yet.
    Cover,
    PlantTransmitter,
    InstallTamper,
    /// Fetching another tamper module after one was cut.
    Restock,
    TheftAttempt,
    CarryingObjective,
    Extracting,
    /// Holding the cartridge with no transmitter left to send it through.
    Stranded,
    /// Gave up the operation and is leaving.
    Withdrawing,
    Resolved,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TamperState {
    #[default]
    None,
    Installing,
    Armed,
    Cut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransmitterState {
    #[default]
    None,
    Planted,
    Transmitting,
    Seized,
}

/// Where the one cartridge is. `World` means the world snapshot owns it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CartridgeCustody {
    Locker,
    Operative,
    World,
    Extracted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperativeCustody {
    Free,
    Surrendered,
    Secured,
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpyOperation {
    pub campaign: CampaignId,
    pub phase: SpyPhase,
    /// Seconds until the operative arrives, while in [`SpyPhase::Cover`].
    pub begin_in: f32,
    /// Remaining work at the current site; `None` while travelling.
    pub work_left: Option<f32>,
    pub tamper_stock: u32,
    pub disruption_stock: u32,
    pub tamper: TamperState,
    pub transmitter: TransmitterState,
    pub cartridge: CartridgeCustody,
    /// Publicly exposed by a witnessed act. Never reset.
    pub exposed: bool,
    pub custody: OperativeCustody,
    /// Where the operative was last seen standing, for reload.
    pub operative_at: Option<[f32; 3]>,
    /// Injuries at last save, so a reload does not heal them.
    #[serde(default)]
    pub operative_damage: Damage,
    pub tamper_reported: bool,
    pub extraction_warned: bool,
    /// What Security can do on the chemist's behalf (rule 4G.2).
    #[serde(default)]
    pub support: support::SecuritySupport,
    /// Which evidence has been read (see `case`).
    #[serde(default)]
    pub case: case::CaseFile,
    /// Seconds left of the visible pause after Medical discharges them,
    /// before the operation resumes.
    #[serde(default)]
    pub recovering: f32,
}

impl SpyOperation {
    fn new(campaign: CampaignId, script: &SpyScript) -> Self {
        Self {
            campaign,
            phase: SpyPhase::Cover,
            begin_in: script.begin_after_seconds,
            work_left: None,
            tamper_stock: script.tamper_modules,
            disruption_stock: script.disruption_charges,
            tamper: TamperState::None,
            transmitter: TransmitterState::None,
            cartridge: CartridgeCustody::Locker,
            exposed: false,
            custody: OperativeCustody::Free,
            operative_at: None,
            operative_damage: Damage::default(),
            tamper_reported: false,
            extraction_warned: false,
            support: support::SecuritySupport::default(),
            case: case::CaseFile::default(),
            recovering: 0.0,
        }
    }

    /// Whether the operative should currently be standing on the station.
    fn operative_present(&self) -> bool {
        !matches!(self.phase, SpyPhase::Cover | SpyPhase::Resolved)
            && matches!(
                self.custody,
                OperativeCustody::Free | OperativeCustody::Surrendered
            )
    }

    /// Securable: beaten or given up, and publicly known for what they are.
    /// An unexposed operative on the floor looks like any other casualty.
    fn securable(&self, down: bool) -> bool {
        self.exposed
            && (self.custody == OperativeCustody::Surrendered
                || (self.custody == OperativeCustody::Free && down))
    }

    fn destination(&self) -> Option<SiteRole> {
        Some(match self.phase {
            SpyPhase::PlantTransmitter
            | SpyPhase::CarryingObjective
            | SpyPhase::Extracting
            | SpyPhase::Stranded
            | SpyPhase::Withdrawing => SiteRole::Transmitter,
            SpyPhase::InstallTamper => SiteRole::Tamper,
            SpyPhase::Restock => SiteRole::Cache,
            SpyPhase::TheftAttempt => SiteRole::Locker,
            SpyPhase::Cover | SpyPhase::Resolved => return None,
        })
    }

    /// The strategic re-plan: what the operative should do given what the
    /// player has done to the operation. Pure, so it is testable alone.
    fn replan(&mut self) {
        use SpyPhase::*;
        if matches!(self.phase, Cover | Resolved | Withdrawing) {
            return;
        }
        let before = self.phase;
        let carrying = self.cartridge == CartridgeCustody::Operative;
        if self.transmitter == TransmitterState::Seized {
            // Nowhere left to send it: hold on and hide, or give up.
            self.phase = if carrying { Stranded } else { Withdrawing };
        } else if !carrying && self.cartridge != CartridgeCustody::Locker {
            // The cartridge is out of reach: the theft is over.
            self.phase = Withdrawing;
        } else if self.tamper == TamperState::Cut
            && matches!(self.phase, InstallTamper | TheftAttempt)
        {
            self.phase = if self.tamper_stock > 0 {
                Restock
            } else {
                Withdrawing
            };
        }
        if self.phase != before {
            self.work_left = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Public projection
// ---------------------------------------------------------------------------

/// A replicated fixture of the operation, as everyone can see it.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpyDevice {
    Locker { holds_cartridge: bool },
    Tamper(TamperState),
    Transmitter(TransmitterState),
}

impl SpyDevice {
    fn label(self) -> &'static str {
        match self {
            SpyDevice::Locker {
                holds_cartridge: true,
            } => "Restricted assay locker",
            SpyDevice::Locker { .. } => "Restricted assay locker (empty)",
            SpyDevice::Tamper(TamperState::Installing) => "Someone is clamping this — cut it loose",
            SpyDevice::Tamper(TamperState::Armed) => "Tamper module, armed — cut it loose",
            SpyDevice::Tamper(_) => "Tamper module (cut)",
            SpyDevice::Transmitter(TransmitterState::Planted) => "Folded relay — seize it",
            SpyDevice::Transmitter(TransmitterState::Transmitting) => {
                "Relay, transmitting — seize it"
            }
            SpyDevice::Transmitter(_) => "Relay (seized)",
        }
    }

    fn color(self) -> Color {
        match self {
            SpyDevice::Locker { .. } => Color::srgb(0.30, 0.34, 0.40),
            SpyDevice::Tamper(TamperState::Installing) => Color::srgb(0.85, 0.62, 0.18),
            SpyDevice::Tamper(TamperState::Armed) => Color::srgb(0.95, 0.45, 0.10),
            SpyDevice::Transmitter(TransmitterState::Transmitting) => Color::srgb(0.95, 0.25, 0.20),
            SpyDevice::Transmitter(TransmitterState::Planted) => Color::srgb(0.45, 0.48, 0.52),
            _ => Color::srgb(0.18, 0.18, 0.20),
        }
    }

    fn size(self) -> Vec3 {
        match self {
            SpyDevice::Locker { .. } => Vec3::new(0.6, 1.2, 0.45),
            SpyDevice::Tamper(_) => Vec3::new(0.2, 0.12, 0.08),
            SpyDevice::Transmitter(_) => Vec3::new(0.4, 0.45, 0.4),
        }
    }

    /// Height of the root above the floor marker.
    fn lift(self) -> f32 {
        match self {
            SpyDevice::Tamper(_) => 1.1,
            _ => self.size().y * 0.5,
        }
    }
}

/// The objective: a pickable item once it is loose in the world. Stable per
/// campaign, so a save and a second peer agree which cartridge this is.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssayCartridge {
    pub campaign: u64,
}

/// The operative is visibly carrying the cartridge.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CarriesCartridge;

/// Host-only: which body is the operative.
#[derive(Component)]
pub struct SpyOperative;

fn spawn_cartridge(commands: &mut Commands, campaign: CampaignId, at: Vec3) -> Entity {
    commands
        .spawn((
            AssayCartridge {
                campaign: campaign.0,
            },
            Transform::from_translation(at),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

// ---------------------------------------------------------------------------
// Tuning helpers
// ---------------------------------------------------------------------------

/// Rule 4G.3: more chemists, faster operative. Sampled when a work step
/// starts, so a guest joining mid-step does not swing it.
fn pressure_scale(chemists: usize) -> f32 {
    (1.0 / (1.0 + 0.2 * chemists.saturating_sub(1) as f32)).max(0.6)
}

fn work_seconds(script: &SpyScript, phase: SpyPhase) -> f32 {
    match phase {
        SpyPhase::PlantTransmitter => script.work.plant,
        SpyPhase::InstallTamper => script.work.install,
        SpyPhase::Restock => script.work.restock,
        SpyPhase::TheftAttempt => script.work.theft,
        SpyPhase::Extracting => script.work.extraction,
        _ => 0.0,
    }
}

const ARRIVE_METRES: f32 = 1.3;
const SAME_DECK_BAND: f32 = 1.2;

fn at_site(from: Vec3, site: Vec3) -> bool {
    Vec2::new(from.x - site.x, from.z - site.z).length() <= ARRIVE_METRES
        && (from.y - site.y).abs() < SAME_DECK_BAND + crate::crew::BODY_OFFSET
}

fn clear_line(from: Vec3, to: Vec3, solids: &Query<(&Transform, &Solid)>) -> bool {
    !solids.iter().any(|(transform, solid)| {
        crate::interaction::authority_segment_blocked(
            from,
            to,
            transform.translation,
            solid.half_extents,
        )
    })
}

/// Down, or in Medical's hands: either way they cannot resist being secured.
fn helpless(body: &Body, blood: Option<&Bloodstream>, in_medical: bool) -> bool {
    in_medical || !able(body, blood)
}

fn able(body: &Body, blood: Option<&Bloodstream>) -> bool {
    !body.0.collapsed
        && !blood.is_some_and(|blood| {
            blood.0.incapacitated() || blood.0.status(StatusKind::Sedated).intensity > 0.0
        })
}

// ---------------------------------------------------------------------------
// The operative
// ---------------------------------------------------------------------------

type OperativeQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
        Has<Errand>,
        Option<&'static CommittedStrike>,
        Has<ReturnedOnDischarge>,
        Has<Discharged>,
    ),
    With<SpyOperative>,
>;

type ChemistBodies<'w, 's> = Query<'w, 's, (&'static Transform, &'static Body), With<Chemist>>;

/// Advances the operation by one tick.
#[allow(clippy::too_many_arguments)]
fn drive_operation(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    spots: Res<CrisisSpots>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut leases: ResMut<PressureLeases>,
    operatives: OperativeQuery,
    chemists: ChemistBodies,
    solids: Query<(&Transform, &Solid)>,
) {
    let Some(script) = script else {
        return;
    };
    let script = &script.0;
    let dt = time.delta_secs();
    let Some(arc_id) = campaign
        .module_arc(crate::arc::AntagId::Spy)
        .map(|arc| arc.id)
    else {
        return;
    };
    // A new arc on the same career: the old operation is history.
    if state.0.as_ref().is_none_or(|op| op.campaign != arc_id) {
        state.0 = Some(SpyOperation::new(arc_id, script));
        // An arc saved under the old storyline (`arc::adopt_replacements`):
        // department help already delivered against it is banked, once, as
        // Security's sedative doses.
        let credit = campaign
            .active_by_id(arc_id)
            .is_some_and(|arc| arc.countered.contains(&true));
        if credit {
            if let (Some(arc), Some(op)) = (campaign.active_by_id_mut(arc_id), state.0.as_mut()) {
                arc.countered.fill(false);
                op.support.delivered = true;
                op.support.doses = script.support.doses;
            }
        }
    }
    let Some(op) = state.0.as_mut() else {
        return;
    };
    // A transmitting relay is the Spy's countdown to a loss.
    leases.set(arc_id, op.transmitter == TransmitterState::Transmitting);
    if op.phase == SpyPhase::Resolved {
        return;
    }
    if op.phase == SpyPhase::Cover {
        op.begin_in -= dt;
        if op.begin_in <= 0.0 {
            op.phase = SpyPhase::PlantTransmitter;
        }
        return;
    }

    let Ok((operative, transform, body, blood, walking, strike, in_medical, discharged)) =
        operatives.single()
    else {
        // `sync_world` spawns them; the operation waits one frame.
        return;
    };
    let at = transform.translation;
    op.operative_at = Some(at.to_array());
    op.operative_damage = body.0.damage;
    let busy = strike.is_some_and(CommittedStrike::busy);

    if discharged {
        // Medical is done with them. They take a visible moment before they
        // are anyone's problem again, and an exposed one says so.
        commands.entity(operative).remove::<Discharged>();
        op.recovering = RECOVERY_SECONDS;
        op.work_left = None;
        if op.exposed && op.custody == OperativeCustody::Free {
            crate::speech::say(
                &mut commands,
                operative,
                script.lines.recovered.clone(),
                crate::speech::SpeechTone::Urgent,
            );
        }
    }
    if op.custody != OperativeCustody::Free || in_medical {
        // Nothing progresses while Medical has them: no theft, no
        // extraction, nothing done remotely from a bed.
        return;
    }
    if op.recovering > 0.0 {
        op.recovering = (op.recovering - dt).max(0.0);
        return;
    }

    let can_act = able(body, blood);
    if !can_act {
        // Down: they let go of the cartridge, and nothing progresses.
        if op.cartridge == CartridgeCustody::Operative {
            op.cartridge = CartridgeCustody::World;
            spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
        }
        return;
    }

    if op.exposed && body.0.total().as_f32() >= script.surrender_damage {
        op.custody = OperativeCustody::Surrendered;
        op.work_left = None;
        if op.cartridge == CartridgeCustody::Operative {
            op.cartridge = CartridgeCustody::World;
            spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
        }
        commands.entity(operative).remove::<Errand>();
        crate::speech::say(
            &mut commands,
            operative,
            script.lines.surrendered.clone(),
            crate::speech::SpeechTone::Wary,
        );
        return;
    }

    // Witnessed illicit work exposes them. Planting a relay or fetching kit
    // looks like ordinary maintenance; clamping a locker or carrying the
    // cartridge does not.
    let illicit = op.cartridge == CartridgeCustody::Operative
        || (op.work_left.is_some()
            && matches!(
                op.phase,
                SpyPhase::InstallTamper | SpyPhase::TheftAttempt | SpyPhase::Extracting
            ));
    if !op.exposed && illicit {
        let seen = chemists.iter().any(|(chemist, chemist_body)| {
            !chemist_body.0.collapsed
                && chemist.translation.distance(at) <= script.witness_metres
                && (chemist.translation.y - at.y).abs() < SAME_DECK_BAND + crate::crew::BODY_OFFSET
                && clear_line(chemist.translation, at, &solids)
        });
        if seen {
            op.exposed = true;
            radio.push(
                // The chemist saw it themselves; nobody radioed it in.
                RadioEntry::new(RadioChannel::Lab, script.lines.exposed.clone()).negative(),
            );
        }
    }

    // One smoke charge, thrown when someone closes in.
    if op.exposed && op.disruption_stock > 0 && !busy {
        let close = chemists.iter().any(|(chemist, chemist_body)| {
            !chemist_body.0.collapsed
                && chemist.translation.distance(at) <= script.disruption_trigger_metres
        });
        if close {
            // Committed the moment it leaves the hand: spent even if it misses
            // or the game is saved a frame later.
            op.disruption_stock -= 1;
            commands.spawn((
                SmokeCloud {
                    radius: script.disruption_radius,
                    remaining: script.disruption_seconds,
                },
                SmokePayload(Solution::unbounded()),
                Transform::from_translation(at),
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: operative,
                    item: None,
                    kind: crate::stagecraft::ActionKind::Apply,
                    target: at,
                },
            );
        }
    }

    // Changes of plan are the operative's own business; the station only
    // learns of them by seeing something (see `case`).
    op.replan();

    let Some(role) = op.destination() else {
        return;
    };
    let Some(site) = script.site(&spots, role) else {
        // Validated by the map tests; a missing marker suspends the operation
        // rather than walking somewhere invented.
        return;
    };

    if !at_site(at, site) {
        op.work_left = None;
        if !walking && !busy {
            crate::crew::send_on_errand_with_reach(
                &mut commands,
                operative,
                ErrandGoal::Point(Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z)),
                ARRIVE_METRES * 0.7,
            );
        }
        return;
    }
    if busy {
        return;
    }

    match op.phase {
        SpyPhase::Stranded => return,
        SpyPhase::Withdrawing => {
            op.custody = OperativeCustody::Withdrawn;
            op.phase = SpyPhase::Resolved;
            commands.entity(operative).despawn();
            if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                crate::arc::finish_with_line(
                    arc,
                    spy,
                    ArcOutcome::StoppedDirectly,
                    &mut radio,
                    Some(&script.lines.withdrawn),
                );
            }
            return;
        }
        SpyPhase::CarryingObjective => {
            op.phase = SpyPhase::Extracting;
            op.work_left = None;
        }
        _ => {}
    }

    if op.work_left.is_none() {
        // Starting work here. Some steps commit something up front.
        match op.phase {
            SpyPhase::InstallTamper => {
                if op.tamper_stock == 0 {
                    op.phase = SpyPhase::Withdrawing;
                    return;
                }
                op.tamper_stock -= 1;
                // Reported only when someone sees it (`case`).
                op.tamper = TamperState::Installing;
            }
            SpyPhase::TheftAttempt if op.tamper != TamperState::Armed => {
                // No armed clamp to open it with: go back and fit one.
                op.phase = SpyPhase::InstallTamper;
                return;
            }
            SpyPhase::Extracting => {
                // Another arc's urgent phase has the station's attention:
                // wait at the relay, cartridge in hand, until it has room.
                if !leases.room_for(arc_id, chemists.iter().count()) {
                    return;
                }
                leases.set(arc_id, true);
                // Reported only when someone hears it (`case`).
                op.transmitter = TransmitterState::Transmitting;
            }
            _ => {}
        }
        op.work_left =
            Some(work_seconds(script, op.phase) * pressure_scale(chemists.iter().count()));
        crate::stagecraft::action(
            &mut commands,
            crate::stagecraft::ActionCue {
                actor: operative,
                item: None,
                kind: crate::stagecraft::ActionKind::Apply,
                target: site,
            },
        );
        return;
    }

    let left = op.work_left.unwrap_or(0.0) - dt;
    if left > 0.0 {
        op.work_left = Some(left);
        return;
    }
    op.work_left = None;
    match op.phase {
        SpyPhase::PlantTransmitter => {
            op.transmitter = TransmitterState::Planted;
            op.phase = SpyPhase::InstallTamper;
        }
        SpyPhase::InstallTamper => {
            op.tamper = TamperState::Armed;
            op.phase = SpyPhase::TheftAttempt;
        }
        SpyPhase::Restock => {
            op.tamper = TamperState::None;
            op.phase = SpyPhase::InstallTamper;
        }
        SpyPhase::TheftAttempt => {
            op.cartridge = CartridgeCustody::Operative;
            op.phase = SpyPhase::CarryingObjective;
        }
        SpyPhase::Extracting => {
            op.cartridge = CartridgeCustody::Extracted;
            op.transmitter = TransmitterState::Seized;
            op.phase = SpyPhase::Resolved;
            op.custody = OperativeCustody::Withdrawn;
            commands.entity(operative).despawn();
            if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                crate::arc::finish_with_line(
                    arc,
                    spy,
                    ArcOutcome::PlotSucceeded,
                    &mut radio,
                    Some(&script.lines.extracted),
                );
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Player interventions
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn handle_spy_interactions(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    chemists: Query<(Entity, &Chemist)>,
    chemist_bodies: Query<(&Transform, &Body), With<Chemist>>,
    solids: Query<(&Transform, &Solid)>,
    devices: Query<(&SpyDevice, &Transform)>,
    operatives: Query<
        (&Transform, &Body, Option<&Bloodstream>, Has<ReturnedOnDischarge>),
        With<SpyOperative>,
    >,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        requests.clear();
        return;
    };
    let script = &script.0;
    for request in requests.read() {
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((player_at, player_body)) = chemist_bodies.get(player) else {
            continue;
        };
        if player_body.0.collapsed {
            continue;
        }
        let player_at = player_at.translation;
        let in_reach = |target: Vec3| {
            crate::interaction::authority_target_in_reach(
                player_at,
                target,
                crate::interaction::REACH,
            ) && clear_line(player_at, target, &solids)
        };

        if let Ok((device, transform)) = devices.get(request.target) {
            if !in_reach(transform.translation) {
                continue;
            }
            match device {
                SpyDevice::Tamper(TamperState::Installing | TamperState::Armed)
                    if op.tamper != TamperState::Cut =>
                {
                    op.tamper = TamperState::Cut;
                    radio.push(
                        RadioEntry::new(RadioChannel::Lab, "You cut the clamp loose. It's dead.")
                            .positive(),
                    );
                }
                SpyDevice::Transmitter(
                    TransmitterState::Planted | TransmitterState::Transmitting,
                ) if op.transmitter != TransmitterState::Seized
                    && op.cartridge != CartridgeCustody::Extracted =>
                {
                    op.transmitter = TransmitterState::Seized;
                    radio.push(
                        RadioEntry::new(
                            RadioChannel::Lab,
                            "You fold the relay shut and pull its power cell.",
                        )
                        .positive(),
                    );
                }
                SpyDevice::Locker { .. } if op.cartridge == CartridgeCustody::Locker => {
                    // Only once someone has reason to: the tampering is what
                    // makes pulling a restricted sample defensible.
                    if op.tamper == TamperState::None {
                        radio.push(RadioEntry::new(
                            RadioChannel::Lab,
                            "It's sealed, and nothing about it looks wrong.",
                        ));
                        continue;
                    }
                    op.cartridge = CartridgeCustody::World;
                    let front = transform.translation + transform.rotation * Vec3::Z * 0.45;
                    spawn_cartridge(&mut commands, op.campaign, Vec3::new(front.x, 1.0, front.z));
                    radio.push(
                        RadioEntry::new(
                            RadioChannel::Lab,
                            "You pull the assay cartridge out of the locker. It's yours to keep safe now.",
                        )
                        .positive(),
                    );
                }
                _ => {}
            }
            continue;
        }

        if let Ok((transform, body, blood, in_medical)) = operatives.get(request.target) {
            let down = helpless(body, blood, in_medical);
            if !in_reach(transform.translation) || !op.securable(down) {
                continue;
            }
            let at = transform.translation;
            if op.cartridge == CartridgeCustody::Operative {
                op.cartridge = CartridgeCustody::World;
                spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
            }
            op.custody = OperativeCustody::Secured;
            op.phase = SpyPhase::Resolved;
            op.work_left = None;
            commands.entity(request.target).despawn();
            if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                crate::arc::finish_with_line(
                    arc,
                    spy,
                    ArcOutcome::StoppedDirectly,
                    &mut radio,
                    Some(&script.lines.secured),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Making the world match the operation (also: reload)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_world(
    mut commands: Commands,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    state: Res<SpyState>,
    mut devices: Query<(Entity, &mut SpyDevice, &mut Interactable)>,
    operatives: Query<
        (
            Entity,
            &Body,
            Option<&Bloodstream>,
            Option<&InterventionGrounds>,
            Has<CommittedStrike>,
            Has<CarriesCartridge>,
            Has<Interactable>,
            Has<ReturnedOnDischarge>,
        ),
        With<SpyOperative>,
    >,
    mut missing_reported: Local<bool>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_ref()) else {
        return;
    };
    let script = &script.0;

    // Fixtures.
    let mut want: Vec<SpyDevice> = vec![SpyDevice::Locker {
        holds_cartridge: op.cartridge == CartridgeCustody::Locker,
    }];
    if op.tamper != TamperState::None {
        want.push(SpyDevice::Tamper(op.tamper));
    }
    if op.transmitter != TransmitterState::None {
        want.push(SpyDevice::Transmitter(op.transmitter));
    }
    for wanted in want {
        let same_kind =
            |device: &SpyDevice| std::mem::discriminant(device) == std::mem::discriminant(&wanted);
        if let Some((_, mut device, mut interactable)) =
            devices.iter_mut().find(|(_, device, _)| same_kind(device))
        {
            if *device != wanted {
                *device = wanted;
                interactable.label = wanted.label().to_string();
            }
            continue;
        }
        let role = match wanted {
            SpyDevice::Locker { .. } => SiteRole::Locker,
            SpyDevice::Tamper(_) => SiteRole::Tamper,
            SpyDevice::Transmitter(_) => SiteRole::Transmitter,
        };
        let Some(site) = script.site(&spots, role) else {
            if !*missing_reported {
                *missing_reported = true;
                error!("spy: missing crisis spot for {role:?}; the operation is suspended");
            }
            continue;
        };
        commands.spawn((
            wanted,
            Interactable::new(wanted.label()),
            Transform::from_translation(Vec3::new(site.x, wanted.lift(), site.z)),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
    }

    // The operative.
    let operative = operatives.single().ok();
    if !op.operative_present() {
        if let Some((entity, ..)) = operative {
            commands.entity(entity).despawn();
        }
        return;
    }
    let Some((entity, body, blood, grounds, has_strike, carries, prompt, in_medical)) = operative
    else {
        spawn_operative(&mut commands, script, op);
        return;
    };

    let down = helpless(body, blood, in_medical);
    let wanted_grounds = match op.custody {
        OperativeCustody::Surrendered => Some(InterventionGrounds::Surrendered),
        _ if op.exposed && grounds != Some(&InterventionGrounds::ActivelyHostile) => {
            Some(InterventionGrounds::ExposedFleeing)
        }
        _ => grounds.copied(),
    };
    let mut entity_commands = commands.entity(entity);
    if wanted_grounds.as_ref() != grounds {
        if let Some(wanted) = wanted_grounds {
            entity_commands.insert(wanted);
        }
    }
    // No swing from a hospital bed, nor in the moment after getting out of one.
    let wants_strike = op.exposed
        && op.custody == OperativeCustody::Free
        && !in_medical
        && op.recovering <= 0.0;
    if wants_strike && !has_strike {
        entity_commands.insert(script.strike.component());
    } else if !wants_strike && has_strike {
        entity_commands.remove::<CommittedStrike>();
    }
    let wants_carry = op.cartridge == CartridgeCustody::Operative;
    if wants_carry && !carries {
        entity_commands.insert(CarriesCartridge);
    } else if !wants_carry && carries {
        entity_commands.remove::<CarriesCartridge>();
    }
    let wants_prompt = op.securable(down);
    if wants_prompt && !prompt {
        entity_commands.insert(Interactable::new("Secure the operative"));
    } else if !wants_prompt && prompt {
        entity_commands.remove::<Interactable>();
    }
}

/// How long a discharged operative stands getting their bearings.
const RECOVERY_SECONDS: f32 = 6.0;

/// A down operative is a casualty like anyone else: Medical collects them,
/// beds them and treats them. The operative is not a station resident, so
/// they are lent Medical's control state for the stay (and handed back on
/// discharge, see `utility_ai::ReturnedOnDischarge`). Custody stays with the
/// operation throughout: treatment is not capture, and a patient can still be
/// secured on the ward.
#[allow(clippy::type_complexity)]
fn admit_to_medical(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<SpyState>,
    incidents: Option<ResMut<crate::utility_ai::IncidentLedger>>,
    mut created: MessageWriter<crate::utility_ai::IncidentCreated>,
    operatives: Query<
        (Entity, &Transform, &Body, Option<&Bloodstream>),
        (
            With<SpyOperative>,
            Without<ReturnedOnDischarge>,
            Without<Discharged>,
        ),
    >,
) {
    let (Some(op), Some(mut incidents)) = (state.0.as_ref(), incidents) else {
        return;
    };
    if !matches!(
        op.custody,
        OperativeCustody::Free | OperativeCustody::Surrendered
    ) {
        return;
    }
    for (entity, transform, body, blood) in &operatives {
        if able(body, blood) {
            continue;
        }
        let kind = crate::crew::utility_casualty_kind(body, blood);
        let severity = crate::crew::utility_casualty_severity(body);
        let location = transform.translation;
        let department = crate::utility_ai::JobDomain::Medical;
        let Ok(id) = incidents.create(
            kind,
            department,
            entity,
            None,
            location,
            severity,
            time.elapsed_secs(),
        ) else {
            // The ledger is full or already tracks them; try again later.
            continue;
        };
        created.write(crate::utility_ai::IncidentCreated {
            id,
            kind,
            department,
            subject: entity,
            location,
            severity,
        });
        let seed = op.campaign.0 ^ 0x5350_5900;
        let mut control = crate::utility_ai::UtilityControlBundle::new(
            crate::utility_ai::UtilityAgent::new(seed, 0),
        );
        // Medical's own state from the first frame; it opens the case before
        // the frame ends (see the `.before` on this system's registration).
        control.control = crate::utility_ai::ControlOwner::MedicalTransport;
        commands
            .entity(entity)
            .remove::<Errand>()
            .remove::<CommittedStrike>()
            .insert((control, ReturnedOnDischarge));
    }
}

fn spawn_operative(commands: &mut Commands, script: &SpyScript, op: &SpyOperation) {
    let def = CrewDef {
        name: script.operative.name.clone(),
        role: script.operative.role.clone(),
        color: script.operative.color,
    };
    let entity = crate::crew::spawn_crew_member(commands, &def, 0.0);
    // Never a counter visitor: `drive_operation` owns where they walk.
    let mut entity_commands = commands.entity(entity);
    entity_commands.remove::<CrewRoute>().insert(SpyOperative);
    if let Some(at) = op.operative_at {
        entity_commands
            .remove::<crate::crew::NeedsDepartmentPlacement>()
            .insert(Transform::from_translation(Vec3::from_array(at)));
    }
    if op.operative_damage.total().is_positive() {
        let mut body = Body::default();
        body.0.apply(op.operative_damage);
        entity_commands.insert(body);
    }
    if op.exposed && op.custody == OperativeCustody::Free {
        // A restored fight restarts from a full cooldown, never mid-swing.
        entity_commands.insert(InterventionGrounds::ExposedFleeing);
    }
}

// ---------------------------------------------------------------------------
// Presentation (every peer)
// ---------------------------------------------------------------------------

#[derive(Component)]
struct SpyDeviceVisual(Handle<StandardMaterial>);

#[derive(Component)]
struct SpyDeviceDressed;

#[derive(Resource)]
struct SpyVisualAssets {
    locker: Handle<WorldAsset>,
    tamper: Handle<WorldAsset>,
    relay: Handle<WorldAsset>,
    cartridge: Handle<WorldAsset>,
}

impl SpyVisualAssets {
    fn device(&self, device: SpyDevice) -> Handle<WorldAsset> {
        match device {
            SpyDevice::Locker { .. } => self.locker.clone(),
            SpyDevice::Tamper(_) => self.tamper.clone(),
            SpyDevice::Transmitter(_) => self.relay.clone(),
        }
    }
}

fn load_spy_visuals(mut commands: Commands, assets: Res<AssetServer>) {
    let scene = |name: &str| {
        assets.load(GltfAssetLabel::Scene(0).from_asset(format!("3dassets/glb/{name}.glb")))
    };
    commands.insert_resource(SpyVisualAssets {
        locker: scene("spy_assay_locker"),
        tamper: scene("spy_tamper"),
        relay: scene("spy_relay"),
        cartridge: scene("spy_assay_cartridge"),
    });
}

fn dress_spy_devices(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Option<Res<SpyVisualAssets>>,
    added: Query<(Entity, &SpyDevice), Without<SpyDeviceDressed>>,
    changed: Query<(&SpyDevice, &Children), Changed<SpyDevice>>,
    visuals: Query<&SpyDeviceVisual>,
) {
    let Some(assets) = assets else { return };
    for (entity, device) in &added {
        commands.entity(entity).insert(SpyDeviceDressed);
        commands.spawn((
            Name::new("Spy device model"),
            WorldAssetRoot(assets.device(*device)),
            Transform::from_xyz(
                0.0,
                if matches!(device, SpyDevice::Tamper(_)) {
                    0.0
                } else {
                    -device.lift()
                },
                0.0,
            ),
            Visibility::Inherited,
            ChildOf(entity),
        ));
        let material = materials.add(StandardMaterial {
            base_color: device.color(),
            perceptual_roughness: 0.6,
            ..default()
        });
        commands.spawn((
            SpyDeviceVisual(material.clone()),
            Mesh3d(meshes.add(Cuboid::from_size(Vec3::new(0.07, 0.04, 0.03)))),
            MeshMaterial3d(material),
            Transform::from_xyz(0.0, 0.06, -device.size().z * 0.56),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
    for (device, children) in &changed {
        for child in children.iter() {
            if let Ok(visual) = visuals.get(child) {
                if let Some(mut material) = materials.get_mut(&visual.0) {
                    material.base_color = device.color();
                }
            }
        }
    }
}

fn dress_cartridges(
    mut commands: Commands,
    assets: Option<Res<SpyVisualAssets>>,
    added: Query<Entity, (With<AssayCartridge>, Without<CartridgeDressed>)>,
) {
    let Some(assets) = assets else { return };
    for entity in &added {
        commands.entity(entity).insert((
            CartridgeDressed,
            Interactable::new("Assay cartridge"),
            Visibility::Inherited,
        ));
        commands.spawn((
            crate::containers::ContainerVisual(entity),
            WorldAssetRoot(assets.cartridge.clone()),
            Transform::default(),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
}

#[derive(Component)]
struct CartridgeDressed;

#[derive(Component)]
struct CarriedCartridgeVisual;

#[derive(Component)]
struct CarriedCartridgeDressed;

fn dress_carried_cartridges(
    mut commands: Commands,
    assets: Option<Res<SpyVisualAssets>>,
    added: Query<Entity, (With<CarriesCartridge>, Without<CarriedCartridgeDressed>)>,
    mut removed: RemovedComponents<CarriesCartridge>,
    visuals: Query<(Entity, &ChildOf), With<CarriedCartridgeVisual>>,
) {
    let Some(assets) = assets else { return };
    for entity in &added {
        commands.entity(entity).insert(CarriedCartridgeDressed);
        commands.spawn((
            CarriedCartridgeVisual,
            WorldAssetRoot(assets.cartridge.clone()),
            // Tucked under the arm, at hip height on the body root.
            Transform::from_xyz(0.28, 0.05, 0.1),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
    for entity in removed.read() {
        if let Ok(mut entity_commands) = commands.get_entity(entity) {
            entity_commands.remove::<CarriedCartridgeDressed>();
        }
        for (visual, parent) in &visuals {
            if parent.parent() == entity {
                commands.entity(visual).despawn();
            }
        }
    }
}

mod case;
mod support;

pub use case::SpyLead;

#[cfg(test)]
mod tests;
