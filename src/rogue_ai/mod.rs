//! JOYEUSE: the station's own control system, and what happens when it turns.
//!
//! The command core on the Bridge, and the terminals, vents, cameras and two
//! hubs wired to it, are ordinary station fixtures (`ai.*` crisis spots). In
//! every career JOYEUSE answers at its terminals: station status, recipe
//! advisories and its own upkeep requests (`station`). Trust in it rises and
//! falls with how those requests are treated.
//!
//! When the arc director admits the AI arc it first *drifts*: no attacks, just
//! bad advice and odd requests. Then it turns, seizing fixtures down an
//! authored tree from the core (`network`). Seized fixtures fire on chemists a
//! live camera can see (`attacks`); crew who notice report it (`witness`). The
//! way out is a staged purge at the core's console, each stage answered with
//! chemistry (`purge`). Its arc state belongs to the campaign; the fixtures
//! are rebuilt from map spots after a load.
//!
//! Each department vent's air duct has a valve down in maintenance (`ducts`):
//! pour into it to vent a dose into that department, or shut it to take the
//! vent off the air net.

mod attacks;
mod console;
pub(crate) mod console_ui;
mod dialogue;
mod ducts;
mod network;
#[cfg(debug_assertions)]
mod playtest;
mod presentation;
mod purge;
mod readouts;
mod station;
#[cfg(debug_assertions)]
pub(crate) mod visual_review;
mod witness;

pub use console::{
    AiConsoleAction, AiConsoleChoice, AiConsoleClosed, AiConsoleOpened, AiConsoleUpdated,
};
pub(crate) use console_ui::TerminalButton;
pub use ducts::DuctValve;
pub(crate) use ducts::VentSmoke;
pub use station::{AiEnding, AiStation};
pub use witness::AiLead;

use presentation::{
    animate_warnings, dress_devices, dress_ducts, dress_warnings, prepare_visuals, refresh_devices,
    refresh_ducts,
};
#[cfg(test)]
use presentation::{cover_transform, handle_transform};

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignArc, CampaignId};
use crate::lab::{CrisisSpots, MapReady};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub(crate) type Script = crate::threat::Authored<AiScript>;

pub struct RogueAiPlugin;

impl Plugin for RogueAiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::threat::ScriptPlugin::<AiScript>::new(
            "data/station.ai.ron",
            "ai.ron",
        ))
        .init_resource::<AiProgress>()
        .init_resource::<AiStation>()
        .init_resource::<console::Sessions>()
        .add_systems(OnExit(crate::AppState::Playing), console::reset_sessions)
        .init_resource::<AiReady>()
        .add_message::<AiHit>()
        .replicate::<witness::AiLead>()
        .add_mapped_client_message::<AiConsoleAction>(Channel::Ordered)
        .add_mapped_server_message::<AiConsoleOpened>(Channel::Ordered)
        .add_mapped_server_message::<AiConsoleUpdated>(Channel::Ordered)
        .add_mapped_client_message::<AiConsoleClosed>(Channel::Ordered)
        .add_systems(OnEnter(crate::AppState::Playing), prepare_visuals)
        .add_systems(
            Update,
            track_readiness
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing)),
        )
        .add_systems(
            Update,
            ((
                initialize,
                purge::intake,
                purge::pulses,
                receive_strikes,
                station::tick,
                advance,
                purge::request_authorization,
                purge::bank_authorization,
                purge::tick,
                attacks::attacks,
                witness::report,
                network::interference,
                sync_world,
                sync_request_card,
                attacks::sync_warnings,
                witness::lead,
            )
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(resource_exists::<MapReady>)
                .run_if(resource_exists::<Script>)
                .after(crate::threat::PromoteScripts),)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (console::close, console::open, console::act)
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(resource_exists::<MapReady>)
                .run_if(resource_exists::<Script>)
                .run_if(in_state(crate::AppState::Playing))
                .after(crate::threat::PromoteScripts)
                .after(initialize)
                .before(purge::intake),
        )
        .add_systems(
            Update,
            console::refresh
                .run_if(crate::net::is_authority)
                .run_if(resource_exists::<MapReady>)
                .run_if(resource_exists::<Script>)
                .run_if(in_state(crate::AppState::Playing))
                .after(purge::tick)
                .after(console::act),
        )
        // The maintenance duct valves. Not gated on the arc: pouring into a
        // duct works in every career.
        .add_systems(
            Update,
            (
                ducts::toggle,
                ducts::sync,
                ducts::inject,
                ducts::flow,
                ducts::report,
            )
                .chain()
                .run_if(crate::net::is_authority)
                .run_if(resource_exists::<MapReady>)
                .run_if(resource_exists::<Script>)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session)
                .after(crate::threat::PromoteScripts)
                .after(initialize)
                .before(advance),
        )
        .add_systems(
            Update,
            (
                dress_devices,
                refresh_devices,
                dress_warnings,
                animate_warnings,
                dress_ducts,
                refresh_ducts,
            )
                .chain()
                .run_if(in_state(crate::AppState::Playing)),
        );
        console_ui::register(app);
        #[cfg(debug_assertions)]
        visual_review::register(app);
        #[cfg(debug_assertions)]
        if std::env::args().any(|arg| arg == "--joyeuse-playtest") {
            playtest::install(app);
        }
    }
}

pub(crate) const CORE: &str = "ai.core";
/// The spots the AI arc itself occupies, for the director's site claims. Its
/// other fixtures are its own markers too, and nothing else stands on them.
pub(crate) const CLAIMED: [&str; 1] = [CORE];
const TERMINALS: &str = "ai.terminal.";
const VENTS: &str = "ai.vent.";
const CAMERAS: &str = "ai.camera.";
const AIR_HUB: &str = "ai.hub.air";
const CAMERA_HUB: &str = "ai.hub.cameras";
/// The chemists' own terminal. It is JOYEUSE's voice in the lab and never
/// attacks, so the chemistry loop stays usable whatever the AI is doing.
pub(crate) const LAB_TERMINAL: &str = "ai.terminal.chemistry";

/// The reactions that answer the purge's countermeasures: the EMP that drops
/// the shield and the coolant that ends the thermal surge.
const COUNTER_REACTIONS: [&str; 2] = ["emp", "cryostylane"];
const FINAL_TRANSFER_SECONDS: f32 = 60.0;

/// Whether the chemists could make both of [`COUNTER_REACTIONS`] from what
/// they can dispense or produce now. Until they can, the arc roll never
/// picks the AI: a purge they cannot finish would be a soft lock.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct AiReady(pub bool);

pub(crate) fn counters_makeable(
    knowledge: &crate::knowledge::Knowledge,
    data: &chem_sim::ChemData,
) -> bool {
    let available = knowledge.available_reagents(data);
    COUNTER_REACTIONS.iter().all(|key| {
        data.reactions.find(key).is_some_and(|reaction| {
            reaction
                .reactants
                .iter()
                .chain(reaction.catalysts.iter())
                .all(|(id, _)| available.contains(id))
        })
    })
}

fn track_readiness(
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    mut ready: ResMut<AiReady>,
) {
    let (Some(knowledge), Some(db)) = (knowledge, db) else {
        return;
    };
    if !knowledge.is_changed() && !db.is_changed() && !ready.is_added() {
        return;
    }
    let now = counters_makeable(&knowledge, &db);
    if ready.0 != now {
        ready.0 = now;
    }
}

/// How long a committed attack warns before it lands.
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
    /// A department console. Commands a floor discharge at a committed footprint.
    Terminal,
    /// A low wall grille. Bursts along a fixed lane out of the wall.
    Vent,
    /// A wall camera: the AI's eyes in one room.
    Camera,
    /// The air handler in Atmos: every department vent hangs off it.
    AirHub,
    /// Security's camera bank: every camera hangs off it.
    CameraHub,
}

/// What a fixture's attack does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttackKind {
    /// A floor discharge on a committed 1 m footprint.
    Floor,
    /// A burst along a lane straight out of the wall.
    Lane,
}

impl AttackKind {
    /// The kind byte an [`AiWarning`] carries over the wire.
    fn wire(self) -> u8 {
        match self {
            Self::Floor => 0,
            Self::Lane => 1,
        }
    }
}

/// [`AiWarning::kind`] for the heat the core vents during a purge.
pub(crate) const HEAT_WARNING: u8 = 2;

impl DeviceRole {
    fn of_spot(id: &str) -> Option<Self> {
        if id == CORE {
            Some(Self::Core)
        } else if id == AIR_HUB {
            Some(Self::AirHub)
        } else if id == CAMERA_HUB {
            Some(Self::CameraHub)
        } else if id.starts_with(TERMINALS) {
            Some(Self::Terminal)
        } else if id.starts_with(VENTS) {
            Some(Self::Vent)
        } else if id.starts_with(CAMERAS) {
            Some(Self::Camera)
        } else {
            None
        }
    }

    /// What this fixture fires, if anything. The lab terminal never does.
    fn attack_kind(self, spot: &str) -> Option<AttackKind> {
        match self {
            Self::Terminal if spot == LAB_TERMINAL => None,
            Self::Terminal => Some(AttackKind::Floor),
            Self::Vent | Self::AirHub => Some(AttackKind::Lane),
            Self::Core | Self::Camera | Self::CameraHub => None,
        }
    }

    /// Whether interacting opens a console rather than pulling a handle.
    fn has_console(self) -> bool {
        matches!(self, Self::Core | Self::Terminal)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Core => "command core",
            Self::Terminal => "terminal",
            Self::Vent => "vent",
            Self::Camera => "camera",
            Self::AirHub => "air handler",
            Self::CameraHub => "camera bank",
        }
    }
}

/// Where the arc is. Before it exists JOYEUSE is simply online.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiPhase {
    /// Bad advice and odd requests, no attacks.
    #[default]
    Drift,
    /// Seizing fixtures and synchronizing.
    Rogue,
    /// A chemist with command access is running the purge.
    Purge,
    /// It won: the station is locked down until Engineering resets it.
    Lockdown,
}

/// How a chemist got command access at the core.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    #[default]
    None,
    /// The Bridge crew authorized them, after their request was filled.
    Authorized,
    /// Thermite burned the access panel open.
    Forced,
}

/// A fixture the AI has seized. Kept in seizure order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RogueFixture {
    pub spot: String,
    /// A pulled handle is durable and cannot be reasserted.
    pub isolated: bool,
    /// Its parent was isolated, so nothing reaches it any more.
    #[serde(default)]
    pub orphaned: bool,
    /// Saves retain a committed warning and its locked point.
    pub attack: AttackPhase,
    /// Seconds an EMP keeps it quiet.
    #[serde(default)]
    pub silenced: f32,
}

impl RogueFixture {
    fn seized(spot: &str, stagger: usize) -> Self {
        Self {
            spot: spot.to_string(),
            isolated: false,
            orphaned: false,
            // Staggered so two seizures never open fire together.
            attack: AttackPhase::Cooldown {
                left: 8.0 + 6.0 * stagger as f32,
            },
            silenced: 0.0,
        }
    }

    /// Still under the AI's control.
    pub fn live(&self) -> bool {
        !self.isolated && !self.orphaned
    }
}

/// A rogue-phase deal: deliver this to the intake and a department is spared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bargain {
    pub reagent: String,
    pub units: f32,
    pub department: crate::orders::Department,
    /// Decided when offered, from trust. A broken bargain still costs time.
    pub honest: bool,
    pub left: f32,
}

/// A department the AI agreed to leave alone for a while.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ceasefire {
    pub department: crate::orders::Department,
    pub left: f32,
}

/// The staged purge at the core console.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Purge {
    /// Stages completed, 0..=3. The third ends in the wipe/restore choice.
    pub stage: u8,
    /// Seconds held at the console towards the next stage.
    pub hold: f32,
    pub counter: Countermeasure,
    /// Seconds until the next heat burst while a thermal surge is unanswered.
    pub heat_in: f32,
    /// The chemist holding the console. Not saved: whoever reloads walks back.
    #[serde(skip)]
    pub holder: Option<Entity>,
}

/// The AI's answer to a completed purge stage. The purge cannot continue
/// until the chemists answer it back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Countermeasure {
    #[default]
    None,
    /// The core overheats. Cool it with enough coolant at the intake.
    Thermal { cooled: f32 },
    /// The coupling energizes. An EMP within reach drops it.
    Shield,
    /// The last stage: wipe or restore, at the console.
    Choice,
}

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiProgress {
    pub campaign: Option<CampaignId>,
    #[serde(default)]
    pub phase: AiPhase,
    #[serde(default)]
    pub drift_left: f32,
    /// Admission duration; keeps dialogue progression stable as trust changes.
    #[serde(default)]
    pub drift_total: f32,
    #[serde(default)]
    pub fixtures: Vec<RogueFixture>,
    pub sync_left: f32,
    /// The Bridge has aired the final transfer warning for this operation.
    #[serde(default)]
    pub transfer_warned: bool,
    /// Paused while an EMP has the core.
    #[serde(default)]
    pub sync_paused: f32,
    /// A crew member has reported it. Gates the board lead.
    #[serde(default)]
    pub discovered: bool,
    /// Spots a crew member has already reported, so each is reported once.
    #[serde(default)]
    pub reported: Vec<String>,
    /// Whether the one drift-phase tell has gone out.
    #[serde(default)]
    pub drift_reported: bool,
    /// Where a live camera last saw a chemist. Spread leans towards it.
    #[serde(default)]
    pub last_seen: Option<[f32; 3]>,
    /// Where a chemist last isolated something. Spread leans hardest here.
    #[serde(default)]
    pub pull: Option<[f32; 3]>,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub purge: Purge,
    #[serde(default)]
    pub bargain: Option<Bargain>,
    #[serde(default)]
    pub ceasefires: Vec<Ceasefire>,
    #[serde(default)]
    pub lockdown_left: f32,
    /// Odd drift requests the chemists filled. Each is one more fixture at
    /// the turn.
    #[serde(default)]
    pub fed: u32,
    /// How many fixtures it took at the turn. Spread counts on from here.
    #[serde(default)]
    pub turned_with: u32,
    /// Seconds until the Bridge crew next ask for help authorizing a chemist.
    #[serde(default)]
    pub authorization_in: Option<f32>,
    /// Purge stages completed, mirrored onto the core's three links.
    pub damage: u8,
    /// Shut down: purged, or reset after a lockdown.
    pub isolated: bool,
    #[serde(default)]
    pub consoles_opened: u32,
    #[serde(default)]
    pub pulses: u32,
    #[serde(default)]
    pub isolations: u32,
}

impl Default for AiProgress {
    fn default() -> Self {
        Self {
            campaign: None,
            phase: AiPhase::Drift,
            drift_left: 0.0,
            drift_total: 0.0,
            fixtures: Vec::new(),
            sync_left: 0.0,
            transfer_warned: false,
            sync_paused: 0.0,
            discovered: false,
            reported: Vec::new(),
            drift_reported: false,
            last_seen: None,
            pull: None,
            access: Access::None,
            purge: Purge::default(),
            bargain: None,
            ceasefires: Vec::new(),
            lockdown_left: 0.0,
            fed: 0,
            turned_with: 0,
            authorization_in: None,
            damage: 0,
            isolated: false,
            consoles_opened: 0,
            pulses: 0,
            isolations: 0,
        }
    }
}

impl AiProgress {
    /// Whether it has turned and is acting on the station.
    pub fn hostile(&self) -> bool {
        !self.isolated
            && matches!(
                self.phase,
                AiPhase::Rogue | AiPhase::Purge | AiPhase::Lockdown
            )
    }

    /// Everything goes quiet: purged, or reset after a lockdown.
    fn shut_down(&mut self) {
        self.isolated = true;
        self.bargain = None;
        self.ceasefires.clear();
        self.purge.holder = None;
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

    /// Whether the fixture at `spot` is under the AI's control right now.
    fn live(&self, spot: &str) -> bool {
        spot == CORE && self.hostile() || self.fixture(spot).is_some_and(RogueFixture::live)
    }

    /// The share of the transfer done, 0..=100.
    fn percent(&self, script: &AiScript) -> u32 {
        let total = script.sync_seconds.max(1.0);
        (((total - self.sync_left) / total).clamp(0.0, 1.0) * 100.0) as u32
    }
}

// ---------------------------------------------------------------------------
// Authored data
// ---------------------------------------------------------------------------

#[derive(Asset, TypePath, Deserialize, Clone, Debug)]
pub struct AiScript {
    #[serde(default)]
    dialogue: Vec<dialogue::Line>,
    pub fixtures: Vec<FixtureDef>,
    pub drift_seconds: (f32, f32),
    pub relapse_drift_scale: f32,
    pub sync_seconds: f32,
    pub emp_sync_pause_seconds: f32,
    pub initial_seized: (usize, usize),
    pub spread_seconds: f32,
    pub max_seized: usize,
    pub emp_silence_seconds: f32,
    pub console_retaliation: bool,
    pub lockdown_seconds: f32,
    pub trust: TrustDef,
    pub requests: RequestsDef,
    pub hint_cooldown_seconds: f32,
    pub relearn_seconds: f32,
    pub intake: IntakeDef,
    pub bargains: Vec<RequestDef>,
    pub bargain_seconds: f32,
    pub ceasefire_seconds: f32,
    pub bargain_sync_cost: f32,
    pub purge: PurgeDef,
    pub authorization_first_seconds: f32,
    pub authorization_retry_seconds: f32,
    pub lines: Lines,
    pub witness: WitnessLines,
    pub lead: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct FixtureDef {
    pub id: String,
    pub parent: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TrustDef {
    pub request_filled: f32,
    pub request_missed: f32,
    pub wiped_to: f32,
    pub restored_bonus: f32,
    pub lost_to: f32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct RequestsDef {
    pub first_seconds: f32,
    pub every_seconds: (f32, f32),
    pub patience_seconds: f32,
    pub online: Vec<RequestDef>,
    pub drift: Vec<RequestDef>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct RequestDef {
    pub reagent: String,
    pub units: u32,
    pub reason: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct IntakeDef {
    pub loop_reagent: String,
    pub loop_units: u32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PurgeDef {
    pub hold_seconds: f32,
    pub coolant_reagent: String,
    pub coolant_units: u32,
    pub heat_burst_seconds: f32,
    pub force_reagent: String,
    pub force_units: u32,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Lines {
    pub speaker: String,
    pub console_title: String,
    pub greeting: String,
    pub request_open: String,
    pub request_posted: String,
    pub request_filled: String,
    pub request_partial: String,
    pub request_missed: String,
    pub intake_idle: String,
    pub status_header: String,
    pub status_stocked: String,
    pub status_low: String,
    pub status_out: String,
    pub status_injured: String,
    pub status_no_injured: String,
    pub status_loop: String,
    pub advisory: String,
    pub advisory_cooling: String,
    pub advisory_none: String,
    pub advisory_relearning: String,
    pub rogue_terminal: String,
    pub rogue_core: String,
    pub access_required: String,
    pub access_granted: String,
    pub trace_header: String,
    pub trace_live: String,
    pub trace_offline: String,
    pub trace_none: String,
    pub bargain_offer: String,
    pub bargain_kept: String,
    pub bargain_broken: String,
    pub bargain_pending: String,
    pub isolation_notice: String,
    pub retaliation: String,
    pub purge_ready: String,
    pub purge_hold: String,
    pub purge_paused: String,
    pub purge_thermal: String,
    pub purge_shield: String,
    pub purge_choice: String,
    pub purge_wiped: String,
    pub purge_restored: String,
    pub lockdown: String,
    pub lockdown_console: String,
    pub reset: String,
    pub core_struck: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct WitnessLines {
    pub drift: Vec<String>,
    pub terminal: String,
    pub vent: String,
    pub camera: String,
    pub air_hub: String,
    pub camera_hub: String,
    pub core: String,
    /// Crew who see a maintenance duct's dose come out of their vent.
    pub duct_smoke: String,
    /// Crew who see a chemist pour something harmful into a duct.
    pub duct_tamper: String,
}

impl AiScript {
    pub(crate) fn choice_line(&self) -> String {
        fill(
            &self.lines.purge_choice,
            &[(
                "minutes",
                &(self.relearn_seconds / 60.0).ceil().max(0.0).to_string(),
            )],
        )
    }

    #[cfg(test)]
    fn parent(&self, spot: &str) -> Option<&str> {
        self.fixtures
            .iter()
            .find(|fixture| fixture.id == spot)
            .map(|fixture| fixture.parent.as_str())
    }

    /// Seconds of drift at this trust, shortened after a restore.
    fn drift_at(&self, station: &AiStation) -> f32 {
        let (low, high) = self.drift_seconds;
        let base = low + (high - low) * station.trust.clamp(0.0, 1.0);
        if station.ending == Some(AiEnding::Restored) {
            base * self.relapse_drift_scale
        } else {
            base
        }
    }

    /// Fixtures it takes the moment it turns.
    fn initial_at(&self, trust: f32, fed: u32) -> usize {
        let (low, high) = self.initial_seized;
        let span = high as f32 - low as f32;
        (low as f32 + span * trust.clamp(0.0, 1.0)).round() as usize + fed as usize
    }
}

/// `{key}` substitution for authored lines.
pub(crate) fn fill(line: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = line.to_string();
    for (key, value) in pairs {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out
}

/// A JOYEUSE line on the radio.
fn ops_line(script: &AiScript, text: impl Into<String>) -> RadioEntry {
    RadioEntry::new(RadioChannel::Bridge, text).speaker(&script.lines.speaker)
}

// ---------------------------------------------------------------------------
// Public, replicated projection
// ---------------------------------------------------------------------------

/// Public fixture identity and coarse state. Private timers stay on the host.
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiDevice {
    pub spot: String,
    pub role: DeviceRole,
    /// Under the AI's control right now. False for an idle station fixture.
    pub rogue: bool,
    pub isolated: bool,
    /// Its parent was isolated: dark, with its handle still up.
    pub offline: bool,
    /// The core's coupling shield is down (a purge EMP got through).
    pub exposed: bool,
    /// The purge is complete; the handle sits in its ready pose.
    pub broken: bool,
    /// Purge stages completed; the core's three physical links mirror it.
    pub damage: u8,
    /// A fixture whose attack is in its warning phase right now.
    pub charging: bool,
    /// Drifting: its indicator blinks amber now and then.
    pub glitch: bool,
}

impl AiDevice {
    pub(crate) fn idle(spot: &str, role: DeviceRole) -> Self {
        Self {
            spot: spot.to_string(),
            role,
            rogue: false,
            isolated: false,
            offline: false,
            exposed: false,
            broken: false,
            damage: 0,
            charging: false,
            glitch: false,
        }
    }

    fn label(&self) -> &'static str {
        match self.role {
            DeviceRole::Core if self.isolated => "Isolated command core",
            DeviceRole::Core if self.rogue => "Command core console",
            DeviceRole::Core => "Station command core",
            DeviceRole::Terminal if self.isolated => "Isolated station terminal",
            DeviceRole::Terminal => "Station terminal",
            DeviceRole::Vent if self.isolated => "Isolated ventilation outlet",
            DeviceRole::Vent if self.rogue => "Overridden vent: pull isolation handle",
            DeviceRole::Vent => "Ventilation outlet",
            DeviceRole::Camera if self.isolated => "Isolated station camera",
            DeviceRole::Camera if self.rogue => "Tracking camera: isolate",
            DeviceRole::Camera => "Station camera",
            DeviceRole::AirHub if self.isolated => "Isolated air handler",
            DeviceRole::AirHub if self.rogue => "Overridden air handler: pull isolation handle",
            DeviceRole::AirHub => "Air handler",
            DeviceRole::CameraHub if self.isolated => "Isolated camera bank",
            DeviceRole::CameraHub if self.rogue => "Overridden camera bank: pull isolation handle",
            DeviceRole::CameraHub => "Camera bank",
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

/// Whether the arc is running and has turned.
fn hostile(campaign: Option<&Campaign>, progress: &AiProgress) -> bool {
    campaign.is_some_and(|c| running(c, progress)) && progress.hostile()
}

fn initialize(
    campaign: Option<Res<Campaign>>,
    spots: Res<CrisisSpots>,
    script: Res<Script>,
    station: Res<AiStation>,
    mut progress: ResMut<AiProgress>,
    mut missing_reported: Local<bool>,
) {
    let Some(arc) = campaign.as_deref().and_then(ai_arc) else {
        return;
    };
    if arc.outcome.is_some() || progress.campaign == Some(arc.id) {
        return;
    }
    if spots.get(CORE).is_none() {
        if !*missing_reported {
            error!("rogue AI: no `{CORE}` map spot; encounter suspended");
            *missing_reported = true;
        }
        return;
    }
    *progress = AiProgress {
        campaign: Some(arc.id),
        phase: AiPhase::Drift,
        drift_left: script.drift_at(&station),
        drift_total: script.drift_at(&station),
        sync_left: script.sync_seconds,
        ..default()
    };
}

fn receive_strikes(
    mut hits: MessageReader<AiHit>,
    script: Res<Script>,
    devices: Query<&AiDevice>,
    mut radio: ResMut<RadioLog>,
) {
    for hit in hits.read() {
        // A heavy tool gets a line; a fist on a server rack is its own answer.
        if hit.armed
            && devices
                .get(hit.target)
                .is_ok_and(|device| device.role == DeviceRole::Core)
        {
            radio.push(
                RadioEntry::new(RadioChannel::Engineering, script.lines.core_struck.clone())
                    .silent(),
            );
        }
    }
}

/// The arc's phase machine: drift, the turn, spread and synchronization,
/// and the lockdown that follows a lost transfer.
#[allow(clippy::too_many_arguments)]
fn advance(
    time: Res<Time>,
    arc: Option<Res<crate::arc::Script>>,
    campaign: Option<ResMut<Campaign>>,
    spots: Res<CrisisSpots>,
    script: Res<Script>,
    mut station: ResMut<AiStation>,
    mut progress: ResMut<AiProgress>,
    mut radio: ResMut<RadioLog>,
    mut shift: Option<ResMut<crate::orders::Shift>>,
    chemists: Query<(), With<crate::player::Chemist>>,
    mut leases: Option<ResMut<crate::arc::director::PressureLeases>>,
) {
    let Some(mut campaign) = campaign else { return };
    if !running(&campaign, &progress) {
        return;
    }
    let dt = time.delta_secs().clamp(0.0, 0.25);
    if progress.isolated {
        if let (Some(arc), Some(ai)) = (arc, campaign.module_arc_mut(AntagId::Ai)) {
            crate::arc::finish_with_line(
                &arc.0,
                ai,
                ArcOutcome::StoppedDirectly,
                &mut radio,
                Some("The command core was purged. Station fixtures are safe."),
            );
        }
        return;
    }
    match progress.phase {
        AiPhase::Drift => {
            if progress.drift_total <= 0.0 {
                // Pin the inferred duration once when loading an older save.
                progress.drift_total = script.drift_at(&station);
            }
            progress.drift_left -= dt;
            if progress.drift_left <= 0.0 {
                // The turn. Silent: someone has to notice.
                progress.phase = AiPhase::Rogue;
                let initial = script.initial_at(station.trust, progress.fed);
                network::seize(
                    &mut progress,
                    &spots,
                    &script,
                    &station.closed_ducts,
                    initial,
                    &mut rand::rng(),
                );
            }
        }
        AiPhase::Rogue | AiPhase::Purge => {
            let chemists = chemists.iter().count().max(1);
            let wanted = network::wanted(&progress, &script, chemists);
            network::seize(
                &mut progress,
                &spots,
                &script,
                &station.closed_ducts,
                wanted,
                &mut rand::rng(),
            );
            for ceasefire in &mut progress.ceasefires {
                ceasefire.left -= dt;
            }
            progress.ceasefires.retain(|ceasefire| ceasefire.left > 0.0);
            if let Some(bargain) = progress.bargain.as_mut() {
                bargain.left -= dt;
                if bargain.left <= 0.0 {
                    progress.bargain = None;
                }
            }
            let final_window = script.sync_seconds.min(FINAL_TRANSFER_SECONDS);
            let at_final_window = progress.sync_left <= final_window;
            if !progress.discovered
                && !at_final_window
                && progress.sync_left <= script.sync_seconds * 0.5
            {
                progress.discovered = true;
                radio.push(
                    RadioEntry::new(
                        RadioChannel::Bridge,
                        "The Bridge command core is reporting an unauthorized transfer. The command console is on the Bridge.",
                    )
                    .urgent()
                    .station_wide(),
                );
            }
            let can_run_final = at_final_window
                && progress.campaign.is_some_and(|id| {
                    leases.as_deref().is_none_or(|leases| leases.room_for(id, chemists))
                });
            if at_final_window && !progress.transfer_warned {
                // Bargains and older saves can bring the transfer below the
                // checkpoint before the station has issued its warning.
                progress.sync_left = final_window;
                if can_run_final {
                    progress.transfer_warned = true;
                    progress.discovered = true;
                    radio.push(
                        RadioEntry::new(
                            RadioChannel::Bridge,
                            "Unauthorized transfer at the Bridge command core. Lockdown is imminent. Bring up the core's manual purge.",
                        )
                        .urgent()
                        .station_wide(),
                    );
                }
            }
            if can_run_final {
                if let (Some(leases), Some(id)) = (leases.as_deref_mut(), progress.campaign) {
                    leases.set(id, true);
                }
            }
            if progress.sync_paused > 0.0 {
                progress.sync_paused = (progress.sync_paused - dt).max(0.0);
            } else if !at_final_window || can_run_final {
                // A purge in progress fights the transfer: it runs at half speed.
                let rate = if progress.phase == AiPhase::Purge {
                    0.5
                } else {
                    1.0
                };
                let floor = if can_run_final { 0.0 } else { final_window };
                progress.sync_left = (progress.sync_left - dt * rate).max(floor);
            }
            if can_run_final && progress.sync_left <= 0.0 {
                progress.phase = AiPhase::Lockdown;
                progress.lockdown_left = script.lockdown_seconds;
                progress.purge = Purge::default();
                progress.bargain = None;
                progress.ceasefires.clear();
                radio.push(
                    ops_line(&script, script.lines.lockdown.clone())
                        .station_wide()
                        .urgent(),
                );
                if let Some(shift) = shift.as_deref_mut() {
                    for department in network::seized_departments(&progress) {
                        shift.adjust(department, -1);
                    }
                }
            }
        }
        AiPhase::Lockdown => {
            progress.lockdown_left -= dt;
            if progress.lockdown_left <= 0.0 {
                progress.shut_down();
                station.after_loss(&script);
                let reset = station.say(&script, dialogue::Phase::Online, dialogue::Event::Reset);
                if let (Some(arc), Some(ai)) = (arc, campaign.module_arc_mut(AntagId::Ai)) {
                    crate::arc::finish_with_line(
                        &arc.0,
                        ai,
                        ArcOutcome::PlotSucceeded,
                        &mut radio,
                        Some(&script.lines.reset),
                    );
                }
                if let Some(reset) = reset {
                    radio.push(ops_line(&script, reset).silent());
                }
            }
        }
    }
}

/// Keeps one replicated entity per `ai.*` fixture on the map, always, and
/// mirrors the running arc's state onto them.
fn sync_world(
    mut commands: Commands,
    campaign: Option<Res<Campaign>>,
    progress: Res<AiProgress>,
    spots: Res<CrisisSpots>,
    script: Res<Script>,
    mut devices: Query<(&mut AiDevice, &mut Interactable)>,
) {
    // Shown until the next arc replaces this one, so an isolated fixture
    // stays dark after the AI is beaten.
    let live = campaign
        .as_deref()
        .and_then(ai_arc)
        .is_some_and(|arc| progress.campaign == Some(arc.id));
    let drifting = live && !progress.isolated && progress.phase == AiPhase::Drift;
    let hostile = live && progress.hostile();
    let mut fixtures: Vec<(&str, Transform)> =
        spots.get(CORE).map(|at| (CORE, at)).into_iter().collect();
    fixtures.extend(
        script
            .fixtures
            .iter()
            .filter_map(|fixture| spots.get(&fixture.id).map(|at| (fixture.id.as_str(), at))),
    );
    for (spot, at) in fixtures {
        let Some(role) = DeviceRole::of_spot(spot) else {
            continue;
        };
        let seized = if live { progress.fixture(spot) } else { None };
        let core = role == DeviceRole::Core;
        let isolated = if core {
            live && progress.isolated
        } else {
            seized.is_some_and(|fixture| fixture.isolated)
        };
        let wanted = AiDevice {
            spot: spot.to_string(),
            role,
            rogue: if core {
                hostile
            } else {
                seized.is_some_and(RogueFixture::live)
            },
            isolated,
            offline: seized.is_some_and(|fixture| fixture.orphaned && !fixture.isolated),
            exposed: core
                && live
                && (progress.purge.stage >= 2 && progress.purge.counter != Countermeasure::Shield),
            broken: core && live && progress.purge.stage >= 3,
            damage: if core && live { progress.damage } else { 0 },
            charging: seized.is_some_and(|fixture| {
                fixture.live() && matches!(fixture.attack, AttackPhase::Warning { .. })
            }),
            glitch: drifting && matches!(role, DeviceRole::Terminal | DeviceRole::Core),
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

/// JOYEUSE's open request as the order desk shows it, on the core so it
/// replicates. Never says whether the request is odd: spotting that is the
/// player's job.
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRequestCard {
    pub reagent: String,
    pub units: u32,
    /// Whole seconds, so it replicates once a second rather than every frame.
    pub seconds: u32,
}

fn sync_request_card(
    mut commands: Commands,
    station: Res<AiStation>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    cores: Query<(Entity, &AiDevice, Option<&AiRequestCard>)>,
) {
    let Some((core, _, shown)) = cores.iter().find(|(_, d, _)| d.role == DeviceRole::Core) else {
        return;
    };
    let wanted = station.request.as_ref().map(|request| AiRequestCard {
        reagent: station::reagent_name(db.as_deref(), &request.reagent),
        units: (request.units - request.delivered).max(0.0).ceil() as u32,
        seconds: request.left.max(0.0).ceil() as u32,
    });
    match wanted {
        Some(card) if shown != Some(&card) => {
            commands.entity(core).insert(card);
        }
        None if shown.is_some() => {
            commands.entity(core).remove::<AiRequestCard>();
        }
        _ => {}
    }
}

use crate::interaction::Interactable;

#[cfg(test)]
mod tests;
