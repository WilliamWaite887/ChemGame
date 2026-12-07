//! Sound. Every `.ogg` in `assets/sounds/` (sourced from Fulpstation, tgstation or Space
//! Station 14 — see
//! `CREDITS.md`), and the one place that actually calls
//! [`AudioPlayer`]/[`PlaybackSettings`].
//!
//! Presentation only, the same layering [`crate::fx`] already draws between
//! state and how it looks: this module reads other modules' state and
//! messages, and none of them know how playback works. [`PlaySfx`] is the
//! local channel for UI/radio cues. Physical actions instead write
//! [`EmitWorldSfx`] after authority validation; [`fanout_world_sfx`] resolves
//! pooled variants once, plays them for the host, and sends the exact same
//! positioned [`WorldSfx`] to remote clients.

use std::collections::{HashMap, HashSet};

use bevy::audio::Volume;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::StatusKind;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use crate::body::{Bloodstream, Body};
use crate::containers::{HeldBy, InSlot, InSlotB};
use crate::door::Door;
use crate::ending::FinishedArc;
use crate::hazards::ActiveHazard;
use crate::instability::StabilityBand;
use crate::machines::{AgitationRun, Machine, MachineKind, ReactionsFired, Thermostat};
use crate::net::is_authority;
use crate::orders::{CrisisOrder, Shift};
use crate::radio::{RadioChannel, RadioLog, RadioPriority, RadioTone};
use crate::settings::Settings;
use crate::AppState;

mod feedback;
mod selected;

/// Ambient loops, cycled at random rather than once on repeat — see
/// `sound/ambience/general` in tgstation, `CREDITS.md` for licensing.
/// Everything but the two reserved for [`tense_moment`].
const CALM_AMBIENCE: [&str; 10] = [
    "sounds/ambience/ambigen1.ogg",
    "sounds/ambience/ambigen2.ogg",
    "sounds/ambience/ambigen3.ogg",
    "sounds/ambience/ambigen4.ogg",
    "sounds/ambience/ambigen9.ogg",
    "sounds/ambience/ambigen12.ogg",
    "sounds/ambience/ambigen13.ogg",
    selected::MAINTENANCE_AMBIENCE[0],
    selected::MAINTENANCE_AMBIENCE[1],
    "sounds/ambience/shipambience.ogg",
];

/// `ambigen10`/`ambigen11` — noticeably more distressing than the rest of the
/// set, so reserved for while something is actually wrong rather than mixed
/// into ordinary rotation. Only eligible while [`tense_moment`] holds, which
/// is the minority of a shift, so the calm pool still plays the most overall
/// with no weighting needed.
const TENSE_AMBIENCE: [&str; 3] = [
    "sounds/ambience/ambigen10.ogg",
    "sounds/ambience/ambigen11.ogg",
    selected::DISTANT_RUMBLE,
];

/// Quieter than any one-shot — this is a bed, not a cue.
const AMBIENCE_VOLUME: f32 = 0.35;

/// The host-selected ambience pool. Kept deliberately closed so malformed
/// network data cannot name an arbitrary asset path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum AmbiencePool {
    Calm,
    Tense,
}

/// One ordered, bounds-checked ambience choice shared by every listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Message)]
struct AmbienceCue {
    pool: AmbiencePool,
    track: u8,
}

impl AmbienceCue {
    fn is_valid(self) -> bool {
        usize::from(self.track)
            < match self.pool {
                AmbiencePool::Calm => CALM_AMBIENCE.len(),
                AmbiencePool::Tense => TENSE_AMBIENCE.len(),
            }
    }
}

/// The rad klaxon runs for the whole length of a leak — forty seconds, on a
/// seven-second loop — so it is mixed well under a one-shot. It is there to
/// keep the room feeling wrong while you dose up, not to drown out the radio
/// telling you what to do about it.
const RADIATION_ALARM_VOLUME: f32 = 0.4;

pub struct SfxPlugin;

impl Plugin for SfxPlugin {
    fn build(&self, app: &mut App) {
        // Headless apps have no audio output to decode for.
        if app.is_plugin_added::<bevy::audio::AudioPlugin>() {
            bevy::audio::AddAudioSource::add_audio_source::<MuffledSfx>(app);
        }
        app.add_message::<PlaySfx>()
            .add_message::<EmitWorldSfx>()
            .add_server_message::<WorldSfx>(Channel::Ordered)
            .add_server_message::<AmbienceCue>(Channel::Ordered)
            .init_resource::<RadioCursor>()
            .init_resource::<StabilityAudioCursor>()
            .init_resource::<AmbienceCooldown>()
            .init_resource::<VariantCursor>()
            .init_resource::<feedback::FeedbackState>()
            .add_systems(Startup, load_sfx)
            // Baselines against whatever radio history is already there
            // rather than replaying an old save's chatter as fresh blips.
            .add_systems(
                OnEnter(AppState::Playing),
                (
                    clear_menu_ambience,
                    reset_radio_cursor,
                    feedback::reset,
                    |mut cursor: ResMut<StabilityAudioCursor>| cursor.0 = None,
                    |mut cooldown: ResMut<AmbienceCooldown>| {
                        cooldown.0 = None;
                    },
                ),
            )
            // From the first gate onwards, for the same reason the backdrop is
            // up there: the legal screens are the first thing a new player
            // sees, and silence would make them feel like a launcher bolted on
            // in front of the game rather than part of it.
            .add_systems(OnEnter(AppState::Agreement), ensure_menu_ambience)
            .add_systems(OnEnter(AppState::PreRelease), ensure_menu_ambience)
            .add_systems(OnEnter(AppState::MainMenu), ensure_menu_ambience)
            .add_systems(OnEnter(AppState::Connecting), ensure_menu_ambience)
            // UI feedback and the volume dial are application-wide. Keeping
            // these outside Playing makes the main menu feel like part of the
            // game instead of a silent launcher.
            .add_systems(
                Update,
                (
                    (play_ui_click_sfx, feedback::play_panel_sfx, play_sfx).chain(),
                    sync_master_volume,
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    feedback::play_footsteps,
                    feedback::play_heater_transitions,
                    feedback::play_ai_transitions,
                )
                    .run_if(is_authority)
                    .run_if(in_state(AppState::Playing)),
            )
            .add_systems(
                Update,
                (
                    (fanout_world_sfx.run_if(is_authority), play_world_sfx).chain(),
                    play_reaction_sfx.run_if(is_authority),
                    play_collapse_sfx.run_if(is_authority),
                    play_status_sfx.run_if(is_authority),
                    sync_machine_loops,
                    sync_cult_loop.after(crate::cult::presentation::sync_presentation),
                    voice_conveyor_hums,
                    voice_parcel_drops,
                    sync_radiation_alarm,
                    play_crisis_alarm_sfx,
                    play_evacuation_sfx,
                    play_stability_sfx,
                    play_radio_sfx,
                    play_door_sfx.run_if(is_authority),
                    (schedule_ambience.run_if(is_authority), play_ambience).chain(),
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// Every sourced one-shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sfx {
    DispensePour,
    Eject,
    BufferTransfer,
    ReactionOccurred,
    HazardSmoke,
    HazardExplosion,
    MajorAlarm,
    Fall,
    Grinder,
    DoorOpen,
    DoorClosed,
    OrderSuccess,
    RadioBlip,
    RadioMedical,
    RadioSecurity,
    RadioEngineering,
    RadioCargo,
    RadioService,
    RadioBridge,
    RadioUrgent,
    BridgePriority,
    Announce,
    RedAlert,
    ShuttleCalled,
    StabilityNotice,
    StabilityRumble,
    StabilityCritical,
    RequisitionConfirm,
    UiClick,
    UiRefused,
    DirectPour,
    Splash,
    Drink,
    Inject,
    AnalyzerFinish,
    PackagePop,
    GlassClunk,
    Corrosion,
    Ignite,
    Flash,
    Slip,
    RadiationPulse,
    Cough,
    AssaultImpact,
    /// Blob tissue taking a blow.
    BlobStruck,
    /// The Blob core lashing out.
    BlobAttack,
    /// Blob tissue bursting as it dies.
    BlobBurst,
    /// Filing or amending a personal request.
    PaperScribble,
    /// A Cargo parcel entering or completing its handoff.
    CargoBeep,
    /// Security checking a retained sample against its record.
    EvidenceScan,
    /// Someone in the room said something (`crate::speech`). A tick, not a
    /// voice: its whole job is to make a chemist facing a machine panel look
    /// up, which the bubble on its own cannot do.
    Speak,
    CultNotice,
    CultAttackWindup,
    CultWardBreak,
    CultSeal,
    FootstepFloor,
    FootstepMetal,
    BeakerPlace,
    LiquidSlosh,
    BackpackTake,
    BackpackStore,
    SyringeDraw,
    PatchApply,
    ElectricalArc,
    AiCharge,
    AiHardwareStrain,
    AiPowerDown,
    VentBlast,
    LeverStart,
    LeverStop,
    HeaterStart,
    HeaterStop,
    TissueCrack,
    TissueHit,
    TissueBurst,
    ChangelingReveal,
    /// The Changeling's feed: a body thrown against a wall.
    WallThump,
    /// Its victim tapping on a pipe, and the same once they are fading.
    VictimKnock,
    VictimKnockFaint,
    /// The borrowed body shifting at its post. Only heard up close.
    ChangelingSettle,
    /// The Changeling working the Receiving hatch.
    HatchBang,
    SpeakChitter,
    SpeakWarble,
    UiOpen,
    UiClose,
    TerminalError,
    TerminalOff,
    TerminalOn,
    TerminalProcessing,
    TerminalPrompt,
    TerminalConfirm,
    TerminalDeny,
    TerminalSuccess,
}

impl Sfx {
    /// Relative loudness against the master volume dial — 1.0 plays the
    /// source file as-is. The doors are the one pair that came in reading
    /// hotter than everything else at the same dial position.
    fn volume(self) -> f32 {
        match self {
            Sfx::TerminalOn | Sfx::TerminalOff => 0.3,
            Sfx::TerminalProcessing => 0.25,
            Sfx::TerminalPrompt | Sfx::TerminalConfirm => 0.35,
            Sfx::TerminalDeny | Sfx::TerminalError | Sfx::TerminalSuccess => 0.4,
            Sfx::FootstepFloor | Sfx::FootstepMetal => 0.18,
            Sfx::LiquidSlosh | Sfx::BackpackTake | Sfx::BackpackStore => 0.3,
            Sfx::BeakerPlace | Sfx::SyringeDraw | Sfx::PatchApply => 0.4,
            Sfx::HeaterStart | Sfx::HeaterStop => 0.25,
            Sfx::UiOpen | Sfx::UiClose => 0.35,
            Sfx::UiClick => 0.45,
            Sfx::LeverStart | Sfx::LeverStop | Sfx::AiCharge => 0.45,
            Sfx::AiHardwareStrain | Sfx::AiPowerDown => 0.4,
            Sfx::ElectricalArc | Sfx::VentBlast | Sfx::TissueBurst => 0.7,
            Sfx::TissueCrack | Sfx::TissueHit | Sfx::ChangelingReveal => 0.55,
            Sfx::WallThump | Sfx::HatchBang => 0.85,
            Sfx::VictimKnock => 0.5,
            Sfx::VictimKnockFaint => 0.25,
            Sfx::ChangelingSettle => 0.18,
            Sfx::SpeakChitter | Sfx::SpeakWarble => 0.2,
            Sfx::CultNotice | Sfx::CultAttackWindup => 0.55,
            Sfx::CultWardBreak => 0.65,
            Sfx::CultSeal => 0.75,
            Sfx::DoorOpen | Sfx::DoorClosed => 0.5,
            Sfx::DispensePour
            | Sfx::Eject
            | Sfx::BufferTransfer
            | Sfx::ReactionOccurred
            | Sfx::Fall
            | Sfx::Grinder
            | Sfx::DirectPour
            | Sfx::Splash
            | Sfx::Drink
            | Sfx::Inject
            | Sfx::GlassClunk
            | Sfx::Cough => 0.55,
            Sfx::AnalyzerFinish
            | Sfx::PaperScribble
            | Sfx::CargoBeep
            | Sfx::EvidenceScan
            | Sfx::PackagePop
            | Sfx::RadioMedical
            | Sfx::RadioSecurity
            | Sfx::RadioEngineering
            | Sfx::RadioCargo
            | Sfx::RadioService
            | Sfx::RadioBridge
            | Sfx::RadioUrgent => 0.65,
            Sfx::Corrosion
            | Sfx::Ignite
            | Sfx::Flash
            | Sfx::HazardSmoke
            | Sfx::HazardExplosion
            | Sfx::RadiationPulse
            | Sfx::AssaultImpact
            | Sfx::BlobStruck
            | Sfx::BlobAttack
            | Sfx::BlobBurst => 0.8,
            Sfx::Slip => 0.7,
            // Under every other one-shot on purpose. It fires whenever anyone
            // in the room opens their mouth, which is often, and it is meant
            // to be noticed rather than heard.
            Sfx::Speak => 0.35,
            // The full-length station announcements. Held under the one-shots
            // because each runs for several seconds over whatever else the
            // room is doing, and each lands in the same frame as the radio
            // card that explains it. The PA fanfare sits lowest of the three:
            // it fronts a joke, not an emergency.
            Sfx::RedAlert | Sfx::ShuttleCalled => 0.85,
            Sfx::StabilityNotice => 0.65,
            Sfx::StabilityRumble | Sfx::StabilityCritical => 0.7,
            Sfx::Announce => 0.6,
            _ => 1.0,
        }
    }

    /// Sounds from inside a wall or beyond one: heard muffled whenever a wall
    /// stands between them and the listener.
    fn through_walls(self) -> bool {
        matches!(
            self,
            Sfx::WallThump | Sfx::VictimKnock | Sfx::VictimKnockFaint | Sfx::HatchBang
        )
    }

    fn variants(self) -> u8 {
        match self {
            Sfx::RadiationPulse => 12,
            Sfx::Cough => 4,
            Sfx::GlassClunk => 2,
            _ => 1,
        }
    }
}

/// "Play this, on my machine, now." Local rather than networked — every peer
/// that wants a sound writes its own copy of this on its own `App`, the same
/// way `ShowToast` (`crate::ui`) is a local-only UI message.
#[derive(Message, Clone, Copy)]
pub struct PlaySfx(pub Sfx);

/// An authority-confirmed physical sound before it is fanned out to peers.
/// Gameplay systems write this only after their mutation succeeds.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct EmitWorldSfx {
    pub sound: Sfx,
    pub position: Vec3,
}

impl EmitWorldSfx {
    pub const fn new(sound: Sfx, position: Vec3) -> Self {
        Self { sound, position }
    }
}

/// Writes `sound` at `position` if this app has the message registered at all
/// (headless tests often do not).
pub(crate) fn emit_world_sfx(
    sounds: &mut Option<ResMut<Messages<EmitWorldSfx>>>,
    sound: Sfx,
    position: Vec3,
) {
    if let Some(sounds) = sounds {
        sounds.write(EmitWorldSfx::new(sound, position));
    }
}

/// The exact positional cue sent by the authority. `variant` is resolved
/// before transmission so every listener hears the same member of a pool.
#[derive(Message, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldSfx {
    pub sound: Sfx,
    pub variant: u8,
    pub position: Vec3,
}

#[derive(Resource, Default)]
struct VariantCursor(HashMap<Sfx, u8>);

impl VariantCursor {
    fn next(&mut self, sound: Sfx) -> u8 {
        let count = sound.variants();
        if count <= 1 {
            return 0;
        }
        let cursor = self.0.entry(sound).or_insert_with(|| {
            // Start each pool somewhere other than zero without sacrificing
            // the no-immediate-repeat guarantee of the round-robin advance.
            rand::rng().random_range(0..count)
        });
        let selected = *cursor;
        *cursor = (*cursor + 1) % count;
        selected
    }
}

#[derive(Resource, Default)]
struct SfxAssets {
    selected: HashMap<Sfx, Handle<AudioSource>>,
    cult: [Handle<AudioSource>; 4],
    cult_loops: [Handle<AudioSource>; 2],
    dispense_pour: Handle<AudioSource>,
    eject: Handle<AudioSource>,
    buffer_transfer: Handle<AudioSource>,
    reaction_occurred: Handle<AudioSource>,
    hazard_smoke: Handle<AudioSource>,
    hazard_explosion: Handle<AudioSource>,
    major_alarm: Handle<AudioSource>,
    fall: Handle<AudioSource>,
    grinder: Handle<AudioSource>,
    door_open: Handle<AudioSource>,
    door_closed: Handle<AudioSource>,
    order_success: Handle<AudioSource>,
    radio_blip: Handle<AudioSource>,
    /// The two-tone chime in front of a station-wide announcement.
    attention: Handle<AudioSource>,
    /// The full PA fanfare, for the station's own bulletins.
    announce: Handle<AudioSource>,
    red_alert: Handle<AudioSource>,
    shuttle_called: Handle<AudioSource>,
    stability_notice: Handle<AudioSource>,
    stability_rumble: Handle<AudioSource>,
    stability_critical: Handle<AudioSource>,
    /// One-shot alert, not looped — see [`sync_radiation_alarm`].
    radiation_alarm: Handle<AudioSource>,
    requisition_confirm: Handle<AudioSource>,
    ui_click: Handle<AudioSource>,
    ui_refused: Handle<AudioSource>,
    direct_pour: Handle<AudioSource>,
    splash: Handle<AudioSource>,
    drink: Handle<AudioSource>,
    inject: Handle<AudioSource>,
    analyzer_finish: Handle<AudioSource>,
    package_pop: Handle<AudioSource>,
    glass_clunks: [Handle<AudioSource>; 2],
    corrosion: Handle<AudioSource>,
    ignite: Handle<AudioSource>,
    flash: Handle<AudioSource>,
    slip: Handle<AudioSource>,
    radiation_pulses: [Handle<AudioSource>; 12],
    coughs: [Handle<AudioSource>; 4],
    blob_struck: Handle<AudioSource>,
    blob_attack: Handle<AudioSource>,
    blob_burst: Handle<AudioSource>,
    paper_scribble: Handle<AudioSource>,
    cargo_beep: Handle<AudioSource>,
    evidence_scan: Handle<AudioSource>,
    agitation_loop: Handle<AudioSource>,
    heater_loop: Handle<AudioSource>,
    conveyor_loop: Handle<AudioSource>,
    parcel_drop: Handle<AudioSource>,
    calm_ambience: Vec<Handle<AudioSource>>,
    tense_ambience: Vec<Handle<AudioSource>>,
}

impl SfxAssets {
    fn handle(&self, sfx: Sfx, variant: u8) -> Handle<AudioSource> {
        match sfx {
            Sfx::CultNotice => &self.cult[0],
            Sfx::CultAttackWindup => &self.cult[1],
            Sfx::CultWardBreak => &self.cult[2],
            Sfx::CultSeal => &self.cult[3],
            Sfx::DispensePour => &self.dispense_pour,
            Sfx::Eject => &self.eject,
            Sfx::BufferTransfer => &self.buffer_transfer,
            Sfx::ReactionOccurred => &self.reaction_occurred,
            Sfx::HazardSmoke => &self.hazard_smoke,
            Sfx::HazardExplosion => &self.hazard_explosion,
            Sfx::MajorAlarm => &self.major_alarm,
            Sfx::Fall => &self.fall,
            Sfx::Grinder => &self.grinder,
            Sfx::DoorOpen => &self.door_open,
            Sfx::DoorClosed => &self.door_closed,
            Sfx::OrderSuccess => &self.order_success,
            Sfx::RadioBlip => &self.radio_blip,
            Sfx::RadioMedical => &self.analyzer_finish,
            Sfx::RadioSecurity => &self.ui_refused,
            Sfx::RadioEngineering => &self.buffer_transfer,
            Sfx::RadioCargo => &self.requisition_confirm,
            Sfx::RadioService => &self.package_pop,
            Sfx::RadioBridge => &self.ui_click,
            Sfx::RadioUrgent => &self.selected[&sfx],
            Sfx::BridgePriority => &self.attention,
            Sfx::Announce => &self.announce,
            Sfx::RedAlert => &self.red_alert,
            Sfx::ShuttleCalled => &self.shuttle_called,
            Sfx::StabilityNotice => &self.stability_notice,
            Sfx::StabilityRumble => &self.stability_rumble,
            Sfx::StabilityCritical => &self.stability_critical,
            Sfx::RequisitionConfirm => &self.requisition_confirm,
            Sfx::UiClick => &self.selected[&sfx],
            Sfx::UiRefused => &self.ui_refused,
            Sfx::DirectPour => &self.direct_pour,
            Sfx::Splash => &self.splash,
            Sfx::Drink => &self.drink,
            Sfx::Inject => &self.inject,
            Sfx::AnalyzerFinish => &self.analyzer_finish,
            Sfx::PackagePop => &self.package_pop,
            Sfx::GlassClunk => &self.glass_clunks[usize::from(variant) % self.glass_clunks.len()],
            Sfx::Corrosion => &self.corrosion,
            Sfx::Ignite => &self.ignite,
            Sfx::Flash => &self.flash,
            Sfx::Slip => &self.slip,
            Sfx::RadiationPulse => {
                &self.radiation_pulses[usize::from(variant) % self.radiation_pulses.len()]
            }
            Sfx::Cough => &self.coughs[usize::from(variant) % self.coughs.len()],
            Sfx::AssaultImpact => &self.selected[&sfx],
            Sfx::BlobStruck => &self.blob_struck,
            Sfx::BlobAttack => &self.blob_attack,
            Sfx::BlobBurst => &self.blob_burst,
            Sfx::Speak => &self.selected[&sfx],
            Sfx::PaperScribble => &self.paper_scribble,
            Sfx::CargoBeep => &self.cargo_beep,
            Sfx::EvidenceScan => &self.evidence_scan,
            Sfx::AiCharge => &self.selected[&Sfx::ElectricalArc],
            Sfx::FootstepFloor
            | Sfx::FootstepMetal
            | Sfx::BeakerPlace
            | Sfx::LiquidSlosh
            | Sfx::BackpackTake
            | Sfx::BackpackStore
            | Sfx::SyringeDraw
            | Sfx::PatchApply
            | Sfx::ElectricalArc
            | Sfx::AiHardwareStrain
            | Sfx::AiPowerDown
            | Sfx::VentBlast
            | Sfx::LeverStart
            | Sfx::LeverStop
            | Sfx::HeaterStart
            | Sfx::HeaterStop
            | Sfx::TissueCrack
            | Sfx::TissueHit
            | Sfx::TissueBurst
            | Sfx::ChangelingReveal
            | Sfx::WallThump
            | Sfx::VictimKnock
            | Sfx::VictimKnockFaint
            | Sfx::ChangelingSettle
            | Sfx::HatchBang
            | Sfx::SpeakChitter
            | Sfx::SpeakWarble
            | Sfx::UiOpen
            | Sfx::UiClose
            | Sfx::TerminalError
            | Sfx::TerminalOff
            | Sfx::TerminalOn
            | Sfx::TerminalProcessing
            | Sfx::TerminalPrompt
            | Sfx::TerminalConfirm
            | Sfx::TerminalDeny
            | Sfx::TerminalSuccess => &self.selected[&sfx],
        }
        .clone()
    }
}

/// A `Handle<AudioSource>` referring to a still-loading asset plays as soon
/// as it resolves (Bevy's own guarantee — see `AudioPlayer`'s doc), so this
/// needs no loading-state gate: every handle can be requested immediately.
fn load_sfx(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(SfxAssets {
        selected: selected::ONE_SHOTS
            .iter()
            .map(|(sound, path)| (*sound, assets.load(*path)))
            .collect(),
        cult_loops: ["rite_ambience", "finale_ambience"]
            .map(|name| assets.load(format!("sounds/cult/{name}.ogg"))),
        cult: ["notice", "attack_windup", "ward_break", "seal"]
            .map(|name| assets.load(format!("sounds/cult/{name}.ogg"))),
        dispense_pour: assets.load("sounds/dispense_pour.ogg"),
        eject: assets.load("sounds/eject.ogg"),
        buffer_transfer: assets.load("sounds/buffer_transfer.ogg"),
        reaction_occurred: assets.load("sounds/reaction_occurred.ogg"),
        hazard_smoke: assets.load("sounds/hazard_smoke.ogg"),
        hazard_explosion: assets.load("sounds/hazard_explosion.ogg"),
        major_alarm: assets.load("sounds/major_alarm.ogg"),
        fall: assets.load("sounds/fall.ogg"),
        grinder: assets.load("sounds/grinder.ogg"),
        door_open: assets.load("sounds/door_open.ogg"),
        door_closed: assets.load("sounds/door_closed.ogg"),
        order_success: assets.load("sounds/order_success.ogg"),
        radio_blip: assets.load("sounds/radio_blip.ogg"),
        attention: assets.load("sounds/attention.ogg"),
        announce: assets.load("sounds/announce_syndi.ogg"),
        red_alert: assets.load("sounds/redalert.ogg"),
        shuttle_called: assets.load("sounds/shuttlecalled.ogg"),
        stability_notice: assets.load("sounds/stability_notice.ogg"),
        stability_rumble: assets.load("sounds/stability_rumble.ogg"),
        stability_critical: assets.load("sounds/stability_critical.ogg"),
        radiation_alarm: assets.load("sounds/radiation.ogg"),
        requisition_confirm: assets.load("sounds/requisition_confirm.ogg"),
        ui_click: assets.load("sounds/ui_click.ogg"),
        ui_refused: assets.load("sounds/ui_refused.ogg"),
        direct_pour: assets.load("sounds/ss14/glug.ogg"),
        splash: assets.load("sounds/ss14/splash.ogg"),
        drink: assets.load("sounds/ss14/drink.ogg"),
        inject: assets.load("sounds/ss14/hypospray.ogg"),
        analyzer_finish: assets.load("sounds/ss14/scan_finish.ogg"),
        package_pop: assets.load("sounds/ss14/pop.ogg"),
        glass_clunks: [
            assets.load("sounds/ss14/bottle_clunk.ogg"),
            assets.load("sounds/ss14/bottle_clunk_2.ogg"),
        ],
        corrosion: assets.load("sounds/ss14/sizzle.ogg"),
        ignite: assets.load("sounds/ss14/fire.ogg"),
        flash: assets.load("sounds/ss14/flash_bang.ogg"),
        slip: assets.load("sounds/ss14/slip.ogg"),
        radiation_pulses: [
            assets.load("sounds/ss14/radpulse1.ogg"),
            assets.load("sounds/ss14/radpulse2.ogg"),
            assets.load("sounds/ss14/radpulse3.ogg"),
            assets.load("sounds/ss14/radpulse4.ogg"),
            assets.load("sounds/ss14/radpulse5.ogg"),
            assets.load("sounds/ss14/radpulse6.ogg"),
            assets.load("sounds/ss14/radpulse7.ogg"),
            assets.load("sounds/ss14/radpulse8.ogg"),
            assets.load("sounds/ss14/radpulse9.ogg"),
            assets.load("sounds/ss14/radpulse10.ogg"),
            assets.load("sounds/ss14/radpulse11.ogg"),
            assets.load("sounds/ss14/radpulse12.ogg"),
        ],
        coughs: [
            assets.load("sounds/ss14/female_cough_1.ogg"),
            assets.load("sounds/ss14/female_cough_2.ogg"),
            assets.load("sounds/ss14/male_cough_1.ogg"),
            assets.load("sounds/ss14/male_cough_2.ogg"),
        ],
        blob_struck: assets.load("sounds/attackblob.ogg"),
        blob_attack: assets.load("sounds/blobattack.ogg"),
        blob_burst: assets.load("sounds/blob_spore_burst.ogg"),
        paper_scribble: assets.load("sounds/starlight/paper_scribble.ogg"),
        cargo_beep: assets.load("sounds/starlight/cargo_beep.ogg"),
        evidence_scan: assets.load("sounds/starlight/evidence_scan.ogg"),
        agitation_loop: assets.load("sounds/ss14/bubbles.ogg"),
        heater_loop: assets.load(selected::HEATER_LOOP),
        conveyor_loop: assets.load(selected::FAN_LOOP),
        parcel_drop: assets.load("sounds/ss14/soft_thump.ogg"),
        calm_ambience: CALM_AMBIENCE
            .iter()
            .map(|path| assets.load(*path))
            .collect(),
        tense_ambience: TENSE_AMBIENCE
            .iter()
            .map(|path| assets.load(*path))
            .collect(),
    });
}

/// The one place anything actually spawns an `AudioPlayer`.
fn play_sfx(mut commands: Commands, assets: Res<SfxAssets>, mut requests: MessageReader<PlaySfx>) {
    for PlaySfx(sfx) in requests.read() {
        commands.spawn((
            AudioPlayer::new(assets.handle(*sfx, 0)),
            PlaybackSettings::DESPAWN.with_volume(Volume::Linear(sfx.volume())),
        ));
    }
}

/// Both quiet loops that make the menu's reaction chamber feel powered. They
/// survive MainMenu <-> Connecting transitions and are removed atomically as
/// gameplay begins, before the in-lab ambience scheduler takes over.
#[derive(Component)]
struct MenuAmbience;

fn ensure_menu_ambience(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    playing: Query<(), With<MenuAmbience>>,
) {
    if !playing.is_empty() {
        return;
    }
    if let Some(station) = assets.calm_ambience.last() {
        commands.spawn((
            AudioPlayer::new(station.clone()),
            PlaybackSettings::LOOP.with_volume(Volume::Linear(0.16)),
            MenuAmbience,
        ));
    }
    // No heater/agitation loop here: the backdrop's reaction chamber is a
    // presentation-only prop (see `menu::backdrop`), not a `Machine`, so it
    // must not sound like one is running.
}

fn clear_menu_ambience(mut commands: Commands, playing: Query<Entity, With<MenuAmbience>>) {
    for entity in &playing {
        commands.entity(entity).despawn();
    }
}

/// Plays the authority's cue locally and forwards the exact same variant to
/// remote clients. `CLIENTS_ONLY` is essential: echoing to the listen host
/// would make every physical action play twice there.
fn fanout_world_sfx(
    mut requests: MessageReader<EmitWorldSfx>,
    mut variants: ResMut<VariantCursor>,
    mut local: MessageWriter<WorldSfx>,
    mut outgoing: MessageWriter<ToClients<WorldSfx>>,
) {
    for request in requests.read() {
        if !request.position.is_finite() {
            continue;
        }
        let message = WorldSfx {
            sound: request.sound,
            variant: variants.next(request.sound),
            position: request.position,
        };
        local.write(message);
        outgoing.write(ToClients {
            targets: SendTargets::CLIENTS_ONLY,
            message,
        });
    }
}

/// Most fire crackle loops playing at once.
const MAX_FIRE_LOOPS: usize = 3;

/// A one-shot heard through a wall: the same clip, its highs cut and its level
/// dropped, so a bang in the next room sounds like it is in the next room.
/// ponytail: one wall or ten muffle the same; route through the portal graph
/// (`voice::acoustics`) if distance through doors ever needs to matter.
const MUFFLE_HZ: u32 = 700;
const MUFFLE_GAIN: f32 = 0.6;

#[derive(Asset, TypePath, Clone)]
pub struct MuffledSfx(AudioSource);

impl bevy::audio::Decodable for MuffledSfx {
    type Decoder = rodio::source::BltFilter<rodio::Decoder<std::io::Cursor<AudioSource>>>;

    fn decoder(&self) -> Self::Decoder {
        use bevy::audio::Source;
        bevy::audio::Decodable::decoder(&self.0).low_pass(MUFFLE_HZ)
    }
}

/// The muffled copy of `clip`, made once it has loaded and kept after that.
fn muffled_copy(
    clip: &Handle<AudioSource>,
    sources: Option<&Assets<AudioSource>>,
    muffled: Option<&mut Assets<MuffledSfx>>,
    made: &mut HashMap<AssetId<AudioSource>, Handle<MuffledSfx>>,
) -> Option<Handle<MuffledSfx>> {
    if let Some(copy) = made.get(&clip.id()) {
        return Some(copy.clone());
    }
    let source = sources?.get(clip)?.clone();
    let copy = muffled?.add(MuffledSfx(source));
    made.insert(clip.id(), copy.clone());
    Some(copy)
}

/// A world sound still playing, so new copies of it can be counted.
#[derive(Component)]
struct PlayingWorldSfx(Sfx);

/// Most copies of one sound allowed to overlap. A row of spills, or several
/// fires catching at once, otherwise stack dozens of identical clips and clip.
const MAX_SAME_SFX: usize = 3;
// Walking is already spaced by distance per actor. Allow nearby walkers to
// share a frame; distant crew must not consume the listener's playback budget.
const MAX_FOOTSTEP_SFX: usize = 8;
const FOOTSTEP_EARSHOT: f32 = 12.0;
/// The same sound never restarts sooner than this.
const SAME_SFX_GAP: f32 = 0.06;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn play_world_sfx(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    time: Res<Time>,
    mut requests: MessageReader<WorldSfx>,
    listeners: Query<&GlobalTransform, With<SpatialListener>>,
    playing: Query<&PlayingWorldSfx>,
    mut last_started: Local<HashMap<Sfx, f32>>,
    walls: Query<(&Transform, &crate::lab::Solid), With<crate::lab::AcousticOccluder>>,
    (sources, mut muffled, mut made): (
        Option<Res<Assets<AudioSource>>>,
        Option<ResMut<Assets<MuffledSfx>>>,
        Local<HashMap<AssetId<AudioSource>, Handle<MuffledSfx>>>,
    ),
) {
    let now = time.elapsed_secs();
    let ear = listeners.iter().next().map(GlobalTransform::translation);
    let mut live: HashMap<Sfx, usize> = HashMap::new();
    for sound in &playing {
        *live.entry(sound.0).or_default() += 1;
    }
    for request in requests.read() {
        if !request.position.is_finite() {
            continue;
        }
        let footstep = matches!(request.sound, Sfx::FootstepFloor | Sfx::FootstepMetal);
        if footstep
            && ear.is_some_and(|ear| {
                ear.distance_squared(request.position) > FOOTSTEP_EARSHOT * FOOTSTEP_EARSHOT
            })
        {
            continue;
        }
        let count = live.entry(request.sound).or_default();
        if *count
            >= if footstep {
                MAX_FOOTSTEP_SFX
            } else {
                MAX_SAME_SFX
            }
            || !footstep
                && last_started
                    .get(&request.sound)
                    .is_some_and(|then| now - then < SAME_SFX_GAP)
        {
            continue;
        }
        *count += 1;
        last_started.insert(request.sound, now);
        let clip = assets.handle(request.sound, request.variant);
        let behind_a_wall = request.sound.through_walls()
            && ear
                .is_some_and(|ear| !crate::interaction::clear_line(ear, request.position, &walls));
        let muffled_clip = behind_a_wall
            .then(|| muffled_copy(&clip, sources.as_deref(), muffled.as_deref_mut(), &mut made))
            .flatten();
        let volume = request.sound.volume()
            * if muffled_clip.is_some() {
                MUFFLE_GAIN
            } else {
                1.0
            };
        let mut sound = commands.spawn((
            PlaybackSettings::DESPAWN
                .with_volume(Volume::Linear(volume))
                .with_spatial(true),
            Transform::from_translation(request.position),
            PlayingWorldSfx(request.sound),
            crate::until_we_leave_the_lab(),
        ));
        match muffled_clip {
            Some(muffled_clip) => sound.insert(AudioPlayer::<MuffledSfx>(muffled_clip)),
            None => sound.insert(AudioPlayer::new(clip)),
        };
    }
}

/// Keeps every sound scaled by the settings dial — `Settings::master_volume`
/// was carried unread since the knob shipped for exactly this — and ducked
/// while the local chemist is concussed, so the station sounds far away.
///
/// ponytail: `GlobalVolume` only scales sounds started after it changes and
/// is gain, not a low-pass. A per-sink sweep or a `Decodable` filter (the
/// `voice::radio_filter` pattern) if playtest says the muffle reads weak.
fn sync_master_volume(
    settings: Res<Settings>,
    local: Query<&crate::body::Bloodstream, With<crate::player::LocalPlayer>>,
    mut global_volume: ResMut<GlobalVolume>,
) {
    let concussed = local.single().map_or(0.0, |blood| {
        blood.0.status(chem_sim::StatusKind::Concussed).intensity
    });
    let wanted = Volume::Linear(settings.master_volume * (1.0 - 0.35 * concussed.clamp(0.0, 1.0)));
    if global_volume.volume != wanted {
        global_volume.volume = wanted;
    }
}

/// `ReactionsFired` is authority-only. It becomes an [`EmitWorldSfx`] here,
/// then [`fanout_world_sfx`] selects one variant and forwards it to every
/// remote listener through the shared positional-audio path.
#[allow(clippy::too_many_arguments)]
fn play_reaction_sfx(
    mut fired: MessageReader<ReactionsFired>,
    transforms: Query<&Transform>,
    held: Query<&HeldBy>,
    slots: Query<&InSlot>,
    slots_b: Query<&InSlotB>,
    mut play: MessageWriter<EmitWorldSfx>,
    time: Res<Time>,
    mut last: Local<std::collections::HashMap<Entity, f32>>,
) {
    last.retain(|entity, _| transforms.contains(*entity));
    for report in fired.read() {
        if report.reactions.is_empty() && report.effects.is_empty() {
            continue;
        }
        // A recipe completing chimes. Material chemistry speaks for itself:
        // burning has its own crackle loop (`sync_machine_loops`), a
        // water-reactive bang is the hazard's explosion, and only
        // neutralization is left to sizzle.
        let sound = if !report.reactions.is_empty() {
            if !report.chime {
                continue;
            }
            Sfx::ReactionOccurred
        } else if report.effects.iter().any(|effect| {
            matches!(
                effect,
                chem_sim::ReactionEffect::Burn(_) | chem_sim::ReactionEffect::Explosion(_)
            )
        }) {
            continue;
        } else {
            Sfx::Corrosion
        };
        if report.reactions.is_empty() {
            let now = time.elapsed_secs();
            if last
                .get(&report.container)
                .is_some_and(|then| now - then < 1.5)
            {
                continue;
            }
            last.insert(report.container, now);
        }
        if let Some(origin) = report.source {
            play.write(EmitWorldSfx::new(sound, origin.position));
            continue;
        }
        let source = held
            .get(report.container)
            .ok()
            .map(|holder| holder.0)
            .or_else(|| slots.get(report.container).ok().map(|slot| slot.0))
            .or_else(|| slots_b.get(report.container).ok().map(|slot| slot.0))
            .unwrap_or(report.container);
        if let Ok(transform) = transforms.get(source) {
            play.write(EmitWorldSfx::new(sound, transform.translation));
        }
    }
}

/// `Local` tracking rather than `Added<Collapsed>`-style marker: collapse is
/// a field flip on an existing component, not a spawn. This runs only on the
/// authority so a joining client cannot replay a historical collapse.
fn play_collapse_sfx(
    bodies: Query<(Entity, &Body, &Transform), Changed<Body>>,
    mut known_down: Local<HashSet<Entity>>,
    mut play: MessageWriter<EmitWorldSfx>,
) {
    for (entity, body, transform) in &bodies {
        if body.0.collapsed {
            if known_down.insert(entity) {
                play.write(EmitWorldSfx::new(Sfx::Fall, transform.translation));
            }
        } else {
            known_down.remove(&entity);
        }
    }
}

#[derive(Default)]
struct BodyAudioState {
    choking: bool,
    burning: bool,
    unsteady: bool,
    next_cough_at: f32,
    cough_serial: u8,
}

fn cough_interval(entity: Entity, serial: u8) -> f32 {
    10.0 + ((entity.to_bits().wrapping_add(u64::from(serial))) % 5) as f32
}

/// Audible body presentation follows authority bloodstream state and enters
/// the shared positional path. Only choking repeats, on a long deterministic
/// cadence.
fn play_status_sfx(
    time: Res<Time>,
    bodies: Query<(Entity, &Transform, &Bloodstream)>,
    mut states: Local<HashMap<Entity, BodyAudioState>>,
    mut play: MessageWriter<EmitWorldSfx>,
) {
    let now = time.elapsed_secs();
    let mut seen = HashSet::new();
    for (entity, transform, blood) in &bodies {
        seen.insert(entity);
        let choking = blood.0.status(StatusKind::Choking).intensity > 0.0;
        let burning = blood.0.status(StatusKind::Burning).intensity > 0.0;
        let unsteady = blood.0.status(StatusKind::Unsteady).intensity > 0.0;
        let state = states.entry(entity).or_default();

        if choking && (!state.choking || now >= state.next_cough_at) {
            play.write(EmitWorldSfx::new(Sfx::Cough, transform.translation));
            state.cough_serial = state.cough_serial.wrapping_add(1);
            state.next_cough_at = now + cough_interval(entity, state.cough_serial);
        }
        if burning && !state.burning {
            play.write(EmitWorldSfx::new(Sfx::Ignite, transform.translation));
        }
        if unsteady && !state.unsteady {
            play.write(EmitWorldSfx::new(Sfx::Slip, transform.translation));
        }

        state.choking = choking;
        state.burning = burning;
        state.unsteady = unsteady;
        if !choking {
            state.next_cough_at = 0.0;
        }
    }
    states.retain(|entity, _| seen.contains(entity));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MachineLoopKind {
    Agitation,
    Heater,
    /// A burning spill crackles for as long as it burns.
    Fire,
}

#[derive(Component)]
struct MachineLoop {
    owner: Entity,
    kind: MachineLoopKind,
}

fn desired_machine_loops(kind: MachineKind, agitating: bool, heater_powered: bool) -> (bool, bool) {
    (
        agitating,
        kind == MachineKind::ReactionChamber && heater_powered,
    )
}

#[allow(clippy::type_complexity)]
fn sync_machine_loops(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    machines: Query<
        (
            Entity,
            &Transform,
            &Machine,
            Option<&AgitationRun>,
            Option<&Thermostat>,
        ),
        Without<MachineLoop>,
    >,
    in_hand: Query<
        (Entity, &Transform),
        (With<AgitationRun>, Without<Machine>, Without<MachineLoop>),
    >,
    fires: Query<(Entity, &Transform, &crate::chem_world::ChemicalPuddle), Without<MachineLoop>>,
    listeners: Query<&GlobalTransform, With<SpatialListener>>,
    mut playing: Query<(Entity, &MachineLoop, &mut Transform)>,
) {
    let mut desired = HashMap::new();
    // Only the few fires nearest the listener crackle; a dozen identical
    // loops add nothing but clipping.
    let ear = listeners.iter().next().map(GlobalTransform::translation);
    let mut burning: Vec<(Entity, Vec3)> = fires
        .iter()
        .filter(|(_, _, spill)| spill.ignited)
        .map(|(puddle, transform, _)| (puddle, transform.translation))
        .collect();
    if let Some(ear) = ear {
        burning.sort_by(|a, b| a.1.distance(ear).total_cmp(&b.1.distance(ear)));
    }
    for (puddle, position) in burning.into_iter().take(MAX_FIRE_LOOPS) {
        desired.insert((puddle, MachineLoopKind::Fire), position);
    }
    // A batch agitated in a chemist's hands bubbles just as a chamber does.
    for (chemist, transform) in &in_hand {
        desired.insert((chemist, MachineLoopKind::Agitation), transform.translation);
    }
    for (entity, transform, machine, agitation, thermostat) in &machines {
        let (agitation_loop, heater_loop) = desired_machine_loops(
            machine.kind,
            agitation.is_some(),
            thermostat.is_some_and(|thermostat| thermostat.powered),
        );
        if agitation_loop {
            desired.insert((entity, MachineLoopKind::Agitation), transform.translation);
        }
        if heater_loop {
            desired.insert((entity, MachineLoopKind::Heater), transform.translation);
        }
    }

    let mut existing = HashSet::new();
    for (entity, looped, mut transform) in &mut playing {
        let key = (looped.owner, looped.kind);
        if let Some(position) = desired.get(&key) {
            transform.translation = *position;
            existing.insert(key);
        } else {
            commands.entity(entity).despawn();
        }
    }

    for ((owner, kind), position) in desired {
        if existing.contains(&(owner, kind)) {
            continue;
        }
        let (handle, volume) = match kind {
            MachineLoopKind::Agitation => (assets.agitation_loop.clone(), 0.28),
            MachineLoopKind::Heater => (assets.heater_loop.clone(), 0.20),
            MachineLoopKind::Fire => (assets.ignite.clone(), 0.32),
        };
        commands.spawn((
            MachineLoop { owner, kind },
            AudioPlayer::new(handle),
            PlaybackSettings::LOOP
                .with_volume(Volume::Linear(volume))
                .with_spatial(true),
            Transform::from_translation(position),
            crate::until_we_leave_the_lab(),
        ));
    }
}

#[derive(Component)]
struct CultLoop {
    campaign: crate::arc::CampaignId,
    phase: crate::cult::presentation::RitualPhase,
    gain: f32,
    retiring: bool,
}

fn sync_cult_loop(
    mut commands: Commands,
    time: Res<Time<Real>>,
    assets: Res<SfxAssets>,
    rituals: Query<(&crate::cult::presentation::RitualPresentation, &Transform), Without<CultLoop>>,
    mut playing: Query<(
        Entity,
        &mut CultLoop,
        Option<&mut SpatialAudioSink>,
        &mut Transform,
    )>,
) {
    use crate::cult::presentation::RitualPhase;
    let desired = rituals.iter().next();
    let mut retained = false;
    for (entity, mut looped, sink, mut at) in &mut playing {
        let current = desired.filter(|(state, _)| {
            !retained
                && !looped.retiring
                && state.campaign == looped.campaign
                && state.phase == looped.phase
        });
        let target = if let Some((state, position)) = current {
            retained = true;
            at.translation = position.translation;
            if state.phase == RitualPhase::Gathering {
                0.12
            } else {
                0.18
            }
        } else {
            looped.retiring = true;
            0.0
        };
        let step = time.delta_secs() * 0.9;
        if sink.is_some() {
            looped.gain += (target - looped.gain).clamp(-step, step);
        }
        if let Some(mut sink) = sink {
            sink.set_volume(Volume::Linear(looped.gain));
        }
        if looped.retiring && looped.gain <= 0.0 {
            commands.entity(entity).despawn();
        }
    }
    if !retained {
        if let Some((state, at)) = desired {
            let index = usize::from(state.phase == RitualPhase::Finale);
            commands.spawn((
                CultLoop {
                    campaign: state.campaign,
                    phase: state.phase,
                    gain: 0.0,
                    retiring: false,
                },
                AudioPlayer::new(assets.cult_loops[index].clone()),
                PlaybackSettings::LOOP
                    .with_volume(Volume::Linear(0.0))
                    .with_spatial(true),
                *at,
                crate::until_we_leave_the_lab(),
            ));
        }
    }
}

/// `CrisisOrder` replicates for exactly this reason (see its
/// `.replicate::<CrisisOrder>()` registration in `crate::net`, which already
/// leans on the same guarantee for `crisis::pulse_alert_lighting`) — every
/// peer sees the same victim entity appear at the same moment, so the alarm
/// needs no message of its own.
fn play_crisis_alarm_sfx(
    new_crises: Query<(), Added<CrisisOrder>>,
    mut play: MessageWriter<PlaySfx>,
) {
    for () in &new_crises {
        play.write(PlaySfx(Sfx::MajorAlarm));
    }
}

/// Volume of one conveyor hum source. Low, because a line carries several.
const CONVEYOR_HUM_VOLUME: f32 = 0.11;
/// Volume of a parcel landing in a chute.
const PARCEL_DROP_VOLUME: f32 = 0.30;

/// "There is running machinery here." `freight` puts one of these along each
/// belt run and [`voice_conveyor_hums`] gives it a loop.
///
/// The marker lives here rather than in `freight` so that module can stay clear
/// of `AudioPlayer` entirely — this is still the one place playback is
/// configured, as the module doc claims. `freight` says *where* a sound is;
/// what it sounds like and how loud is this module's business.
#[derive(Component)]
pub struct ConveyorHum;

/// "A parcel just landed here." Spawned per drop and despawned with its own
/// playback, so `freight` never has to clean one up.
#[derive(Component)]
pub struct ParcelDrop;

/// Gives a hum marker its loop, in place, so it dies when `freight` clears the
/// belt rather than needing its own reconciliation pass.
fn voice_conveyor_hums(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    hums: Query<Entity, Added<ConveyorHum>>,
) {
    for entity in &hums {
        commands.entity(entity).insert((
            AudioPlayer::new(assets.conveyor_loop.clone()),
            PlaybackSettings::LOOP
                .with_volume(Volume::Linear(CONVEYOR_HUM_VOLUME))
                .with_spatial(true),
        ));
    }
}

fn voice_parcel_drops(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    drops: Query<Entity, Added<ParcelDrop>>,
) {
    for entity in &drops {
        commands.entity(entity).insert((
            AudioPlayer::new(assets.parcel_drop.clone()),
            PlaybackSettings::DESPAWN
                .with_volume(Volume::Linear(PARCEL_DROP_VOLUME))
                .with_spatial(true),
        ));
    }
}

/// Marks the rad klaxon alert, so [`sync_radiation_alarm`] can tell whether
/// one has already sounded for the leak that is currently open — the same
/// shape [`MachineLoop`] uses, minus the owner, because the lab has one alarm
/// however many leaks are open at once.
#[derive(Component)]
struct RadiationAlarm;

/// Sounds the rad klaxon once, the moment something radiological starts
/// leaking into the lab, and clears the marker the moment the last one
/// expires so a later, separate leak sounds its own alert.
///
/// One-shot rather than looping: a klaxon bed running for the entire length
/// of a leak (which can run for minutes) reads as broken, not tense. Using
/// `PlaybackSettings::ONCE` rather than `DESPAWN` is load-bearing — the
/// finished-but-not-despawned entity keeps satisfying `playing.is_empty()`
/// as false, which is what stops this system from re-triggering the alert
/// every tick for as long as the hazard remains active.
///
/// Presentation read straight off replicated state, so it needs no message and
/// no authority gate: `ActiveHazard` is an entity on every peer (see its own
/// doc), which means a guest working the same room hears the same alarm fire
/// once and a leak already running when they join does not re-announce.
///
/// Distinct from [`Sfx::RadiationPulse`], which is the geiger counter by the
/// ChemMaster 5000 — positional, per metabolism tick, and about *where* the source
/// is. This is the room's alarm, and is deliberately not spatial.
fn sync_radiation_alarm(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    hazards: Query<&ActiveHazard>,
    playing: Query<Entity, With<RadiationAlarm>>,
) {
    if hazards.iter().any(|hazard| hazard.radiological) {
        if playing.is_empty() {
            commands.spawn((
                RadiationAlarm,
                AudioPlayer::new(assets.radiation_alarm.clone()),
                PlaybackSettings::ONCE.with_volume(Volume::Linear(RADIATION_ALARM_VOLUME)),
                crate::until_we_leave_the_lab(),
            ));
        }
        return;
    }
    for entity in &playing {
        commands.entity(entity).despawn();
    }
}

/// Calls the shuttle the moment a run is lost.
///
/// Reads `ending::FinishedArc` rather than `arc::Campaign` directly, which
/// buys the one rule that module already had to get right: an arc that
/// resolved in some *earlier* session and is only being loaded back in has
/// already finished, and must not be announced again — see
/// `ending::notice_the_ending`. Going through the same resource means there is
/// one answer to "did this run just end, in front of this player", not two
/// that can disagree.
///
/// The `Local` needs no reset of its own: `crate::session` puts `FinishedArc`
/// back to `None` on the way out of the lab, so the first frame of the next
/// save clears it before any ending can be raised.
fn play_evacuation_sfx(
    finished: Res<FinishedArc>,
    mut announced: Local<bool>,
    mut play: MessageWriter<PlaySfx>,
) {
    let ending = finished.showing();
    // `won`, not a particular `ArcOutcome`: the same outcome is a victory from
    // one chair and a defeat from the other, and it is the side that lost who
    // has somewhere to be.
    if let Some(ending) = ending {
        if !*announced && !ending.won() {
            play.write(PlaySfx(Sfx::ShuttleCalled));
        }
    }
    *announced = ending.is_some();
}

#[derive(Resource, Default)]
struct StabilityAudioCursor(Option<StabilityBand>);

/// Every qualitative condition transition receives the same neutral notice
/// tone alongside its station-wide announcement. Worsening into Unstable adds
/// a distant structural rumble; worsening into Critical adds the heavy hull
/// creak. Recovery stays clean and reassuring with the notice alone. The
/// evacuation sting owns the final transition, so zero never produces both.
fn play_stability_sfx(
    shift: Res<Shift>,
    mut cursor: ResMut<StabilityAudioCursor>,
    mut play: MessageWriter<PlaySfx>,
) {
    let Some(previous) = cursor.0.replace(shift.stability_band) else {
        return;
    };
    if previous == shift.stability_band || shift.stability_band == StabilityBand::Evacuating {
        return;
    }
    play.write(PlaySfx(Sfx::StabilityNotice));
    if shift.stability_band > previous {
        match shift.stability_band {
            StabilityBand::Unstable => {
                play.write(PlaySfx(Sfx::StabilityRumble));
            }
            StabilityBand::Critical => {
                play.write(PlaySfx(Sfx::StabilityCritical));
            }
            StabilityBand::Stable | StabilityBand::Strained | StabilityBand::Evacuating => {}
        }
    }
}

/// Baseline for [`play_radio_sfx`] — `None` means "not seen a frame since
/// entering the lab yet", which is what tells that system to baseline
/// silently instead of replaying old history as fresh blips.
#[derive(Resource, Default)]
struct RadioCursor {
    baselined: bool,
    sequence: Option<u64>,
}

fn reset_radio_cursor(mut cursor: ResMut<RadioCursor>) {
    *cursor = RadioCursor::default();
}

/// `RadioLog` is correct on every peer already — a client only ever writes
/// it via `radio::apply_radio`'s replicated snapshot, the host writes it
/// directly — so watching it for growth reaches every peer for free, no new
/// message needed for either the crisis alarm's follow-up chatter or an
/// ordinary report landing.
///
/// A length compare, not a content diff: `RadioLog` trims its oldest entry
/// past `LOG_CAPACITY`, so a push landing in the same tick as a trim could in
/// principle leave the length unchanged and this would miss it. Cheaper to
/// accept one skipped blip on that rare edge than to give `RadioEntry` — with
/// its several dozen construction sites across every antagonist thread — a
/// sequence number just to close it.
fn play_radio_sfx(
    log: Res<RadioLog>,
    mut cursor: ResMut<RadioCursor>,
    mut play: MessageWriter<PlaySfx>,
) {
    let newest = log.entries.back().map(|entry| entry.sequence);
    if !cursor.baselined {
        cursor.baselined = true;
        cursor.sequence = newest;
        return;
    }
    let last = cursor.sequence.max(log.history_through());
    for entry in log
        .entries
        .iter()
        .filter(|entry| last.is_none_or(|last| entry.sequence > last))
    {
        if entry.silent {
            continue;
        }
        // A bulletin over the PA opens with the station's own fanfare instead
        // of a department ident — it is not coming down one channel, and the
        // joke lands better with something in front of it.
        play.write(PlaySfx(if entry.announcement {
            Sfx::Announce
        } else {
            radio_channel_sfx(entry.channel)
        }));
        if entry.tone == RadioTone::Positive {
            play.write(PlaySfx(Sfx::OrderSuccess));
        }
        match entry.priority {
            // The alert level going up, which the station announces with its
            // klaxon rather than the ordinary chime — so this is an `else`
            // against `StationWide`, not an addition on top of it. Only
            // `showdown::arm_showdown` airs at this level.
            RadioPriority::RedAlert => {
                play.write(PlaySfx(Sfx::RedAlert));
            }
            RadioPriority::StationWide => {
                play.write(PlaySfx(Sfx::BridgePriority));
            }
            RadioPriority::Urgent => {
                play.write(PlaySfx(Sfx::RadioUrgent));
            }
            RadioPriority::Ambient | RadioPriority::Routine => {}
        }
    }
    cursor.sequence = newest.or(last);
}

fn radio_channel_sfx(channel: RadioChannel) -> Sfx {
    match channel {
        RadioChannel::Bridge => Sfx::RadioBridge,
        RadioChannel::Medical => Sfx::RadioMedical,
        RadioChannel::Security => Sfx::RadioSecurity,
        RadioChannel::Engineering => Sfx::RadioEngineering,
        RadioChannel::Cargo => Sfx::RadioCargo,
        // The greenhouse shares the kitchen's tone: they are neighbours.
        RadioChannel::Service | RadioChannel::Botany => Sfx::RadioService,
        RadioChannel::Lab | RadioChannel::Common => Sfx::RadioBlip,
    }
}

/// Door transitions become authority-confirmed positional cues.
///
/// This tracks the `open` field itself instead of relying on `Changed<Door>`:
/// the replicated EMP timer lives in the same component and legitimately
/// changes while counting down. Treating any component write as an open/close
/// edge once produced one audio entity per door per frame, exhausting memory
/// within seconds. First sight is baselined silently so loading a station does
/// not play every closed airlock at once.
fn play_door_sfx(
    doors: Query<(Entity, &Door, &Transform)>,
    mut previous: Local<HashMap<Entity, bool>>,
    mut play: MessageWriter<EmitWorldSfx>,
) {
    let mut live = HashSet::new();
    for (entity, door, transform) in &doors {
        live.insert(entity);
        let Some(was_open) = previous.insert(entity, door.open) else {
            continue;
        };
        if was_open == door.open {
            continue;
        }
        play.write(EmitWorldSfx::new(
            if door.open {
                Sfx::DoorOpen
            } else {
                Sfx::DoorClosed
            },
            transform.translation,
        ));
    }
    previous.retain(|entity, _| live.contains(entity));
}

/// Universal click feedback for every plain button — pause/settings/main
/// menu choices, sliders, the machine panel alike. `handle_panel_clicks`
/// layers its own specific cue (a pour, an eject, a chime) on top for the
/// handful of actions that have one; both landing on the same click reads as
/// "press" then "what happened", not as a double-up.
fn play_ui_click_sfx(
    // Hold-to-confirm buttons click when they complete, not when pressed.
    buttons: Query<
        &Interaction,
        (
            Changed<Interaction>,
            With<Button>,
            Without<crate::ui::HoldToConfirm>,
            Without<crate::rogue_ai::TerminalButton>,
        ),
    >,
    mut play: MessageWriter<PlaySfx>,
) {
    for interaction in &buttons {
        if *interaction == Interaction::Pressed {
            play.write(PlaySfx(Sfx::UiClick));
        }
    }
}

/// Marks whichever ambience loop is currently playing, so [`schedule_ambience`]
/// knows when it has ended and it is time to pick another.
#[derive(Component)]
struct AmbiencePlayer;

/// A crisis is live, or the shift is on its way out — the two moments the
/// station itself would read as "something is wrong", not just "quiet".
/// `Shift::accepting_orders`/`::called` are the same two fields
/// `ui::board_stage` reads for its own `WrappingUp` stage, without pulling in
/// its `waiting`-count query — that count decides whether *the button* is
/// live, not the general mood of the room.
fn tense_moment(shift: &Shift, active_crises: &Query<(), With<CrisisOrder>>) -> bool {
    ambience_pool_for(shift, !active_crises.is_empty()) == AmbiencePool::Tense
}

fn ambience_pool_for(shift: &Shift, active_crisis: bool) -> AmbiencePool {
    if active_crisis || (!shift.accepting_orders && !shift.called) {
        AmbiencePool::Tense
    } else {
        AmbiencePool::Calm
    }
}

/// How long the lab sits in near-silence between one ambience loop ending
/// and the next starting. Rolled fresh for every gap, so the room does not
/// settle into an audible rhythm. Widened from the original (30, 90) — that
/// read as ambience firing back-to-back too often for a room people sit in
/// for a whole shift.
const AMBIENCE_GAP_SECONDS: (f32, f32) = (60.0, 180.0);

/// The countdown to the next ambience pick, while nothing is playing.
/// `None` both before the first gap has been rolled and while a track is
/// actually going — [`schedule_ambience`] rolls a fresh one the moment silence
/// starts rather than keeping a stale countdown from the last one.
#[derive(Resource, Default)]
struct AmbienceCooldown(Option<Timer>);

/// Keeps at most one ambience loop going, with a quiet gap between each and
/// the next — the lab is not meant to have a bed track running back to back,
/// just something in the room now and then. Which pool a pick draws from is
/// decided fresh at that moment, so a track already playing is never cut off
/// mid-loop by a mood change.
fn schedule_ambience(
    time: Res<Time>,
    shift: Res<Shift>,
    active_crises: Query<(), With<CrisisOrder>>,
    rituals: Query<&crate::cult::presentation::RitualPresentation>,
    playing: Query<(), With<AmbiencePlayer>>,
    mut cooldown: ResMut<AmbienceCooldown>,
    mut local: MessageWriter<AmbienceCue>,
    mut outgoing: MessageWriter<ToClients<AmbienceCue>>,
) {
    if !playing.is_empty() {
        cooldown.0 = None;
        return;
    }
    let timer = cooldown.0.get_or_insert_with(|| {
        let gap = rand::rng().random_range(AMBIENCE_GAP_SECONDS.0..=AMBIENCE_GAP_SECONDS.1);
        Timer::from_seconds(gap, TimerMode::Once)
    });
    if !timer.tick(time.delta()).is_finished() {
        return;
    }
    cooldown.0 = None;

    let pool = if tense_moment(&shift, &active_crises)
        || rituals
            .iter()
            .any(|state| state.phase == crate::cult::presentation::RitualPhase::Finale)
    {
        AmbiencePool::Tense
    } else {
        AmbiencePool::Calm
    };
    let pool_len = match pool {
        AmbiencePool::Calm => CALM_AMBIENCE.len(),
        AmbiencePool::Tense => TENSE_AMBIENCE.len(),
    };
    let cue = AmbienceCue {
        pool,
        track: rand::rng().random_range(0..pool_len) as u8,
    };
    local.write(cue);
    outgoing.write(ToClients {
        targets: SendTargets::CLIENTS_ONLY,
        message: cue,
    });
}

fn ambience_handle(assets: &SfxAssets, cue: AmbienceCue) -> Option<&Handle<AudioSource>> {
    if !cue.is_valid() {
        return None;
    }
    let pool = match cue.pool {
        AmbiencePool::Calm => &assets.calm_ambience,
        AmbiencePool::Tense => &assets.tense_ambience,
    };
    pool.get(usize::from(cue.track))
}

/// Plays the host's cue locally on every peer. The listen host receives its
/// local message directly while the wire targets clients only, so it never
/// hears a doubled copy.
fn play_ambience(
    mut commands: Commands,
    assets: Res<SfxAssets>,
    mut cues: MessageReader<AmbienceCue>,
    playing: Query<Entity, With<AmbiencePlayer>>,
) {
    for cue in cues.read().copied() {
        let Some(handle) = ambience_handle(&assets, cue) else {
            continue;
        };
        // Peers normally finish the identical asset together. Replacing any
        // straggler also makes a valid later cue authoritative without ever
        // letting two ambience beds overlap.
        for entity in &playing {
            commands.entity(entity).despawn();
        }
        commands.spawn((
            AudioPlayer::new(handle.clone()),
            PlaybackSettings::DESPAWN.with_volume(Volume::Linear(AMBIENCE_VOLUME)),
            AmbiencePlayer,
            crate::until_we_leave_the_lab(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    #[derive(Resource, Default)]
    struct HeardRadio(Vec<Sfx>);

    fn collect_radio_sfx(mut messages: MessageReader<PlaySfx>, mut heard: ResMut<HeardRadio>) {
        heard.0.extend(messages.read().map(|message| message.0));
    }

    #[test]
    fn first_arrival_after_an_empty_baseline_plays_once() {
        let mut app = App::new();
        app.init_resource::<RadioLog>()
            .init_resource::<RadioCursor>()
            .init_resource::<HeardRadio>()
            .add_message::<PlaySfx>()
            .add_systems(Update, (play_radio_sfx, collect_radio_sfx).chain());
        app.update();
        app.world_mut()
            .resource_mut::<RadioLog>()
            .push(crate::radio::RadioEntry::new(
                RadioChannel::Cargo,
                "first arrival",
            ));
        app.update();
        assert_eq!(app.world().resource::<HeardRadio>().0, [Sfx::RadioCargo]);
    }

    #[test]
    fn cult_guest_skips_historical_countdown_audio_but_hears_the_next_live_warning_once() {
        let mut app = App::new();
        app.init_resource::<RadioLog>()
            .init_resource::<RadioCursor>()
            .init_resource::<HeardRadio>()
            .add_message::<PlaySfx>()
            .add_message::<crate::radio::RadioSync>()
            .add_systems(
                Update,
                (crate::radio::apply_radio, play_radio_sfx, collect_radio_sfx).chain(),
            );
        app.update();
        let mut host = RadioLog::default();
        for seconds in [60, 30] {
            host.push(
                crate::radio::RadioEntry::new(
                    RadioChannel::Common,
                    format!("Chapel rite: {seconds} seconds remain."),
                )
                .negative()
                .urgent()
                .station_wide(),
            );
        }
        app.world_mut().write_message(crate::radio::RadioSync(
            host.entries.iter().cloned().collect(),
        ));
        app.update();
        assert!(app.world().resource::<HeardRadio>().0.is_empty());
        host.push(
            crate::radio::RadioEntry::new(RadioChannel::Common, "Chapel rite: 10 seconds remain.")
                .negative()
                .urgent()
                .station_wide(),
        );
        app.world_mut().write_message(crate::radio::RadioSync(
            host.entries.iter().cloned().collect(),
        ));
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<HeardRadio>().0,
            [Sfx::RadioBlip, Sfx::BridgePriority]
        );
    }

    #[test]
    fn silent_action_feedback_keeps_its_text_without_playing_radio_or_success_chimes() {
        let heard = heard_from(vec![
            crate::radio::RadioEntry::new(RadioChannel::Lab, "The joint opens")
                .positive()
                .silent(),
            crate::radio::RadioEntry::new(RadioChannel::Bridge, "A crew report"),
        ]);
        assert_eq!(heard, [Sfx::RadioBridge]);
    }

    /// Drives [`play_radio_sfx`] over a fresh log, baselining first so the
    /// pushed entries are the only thing it hears.
    fn heard_from(entries: Vec<crate::radio::RadioEntry>) -> Vec<Sfx> {
        let mut app = App::new();
        app.init_resource::<RadioLog>()
            .init_resource::<RadioCursor>()
            .init_resource::<HeardRadio>()
            .add_message::<PlaySfx>()
            .add_systems(Update, (play_radio_sfx, collect_radio_sfx).chain());
        app.update();
        for entry in entries {
            app.world_mut().resource_mut::<RadioLog>().push(entry);
            app.update();
        }
        app.world().resource::<HeardRadio>().0.clone()
    }

    fn stability_sfx_for(transitions: &[StabilityBand]) -> Vec<Sfx> {
        let mut app = App::new();
        app.init_resource::<Shift>()
            .init_resource::<StabilityAudioCursor>()
            .init_resource::<HeardRadio>()
            .add_message::<PlaySfx>()
            .add_systems(Update, (play_stability_sfx, collect_radio_sfx).chain());
        app.update();
        for band in transitions {
            app.world_mut().resource_mut::<Shift>().stability_band = *band;
            app.update();
        }
        app.world().resource::<HeardRadio>().0.clone()
    }

    #[test]
    fn stability_announcements_layer_damage_sounds_only_when_worsening() {
        assert_eq!(
            stability_sfx_for(&[
                StabilityBand::Strained,
                StabilityBand::Unstable,
                StabilityBand::Critical,
                StabilityBand::Unstable,
                StabilityBand::Stable,
            ]),
            [
                Sfx::StabilityNotice,
                Sfx::StabilityNotice,
                Sfx::StabilityRumble,
                Sfx::StabilityNotice,
                Sfx::StabilityCritical,
                Sfx::StabilityNotice,
                Sfx::StabilityNotice,
            ]
        );
    }

    #[test]
    fn evacuation_keeps_its_dedicated_sting() {
        assert!(stability_sfx_for(&[StabilityBand::Evacuating]).is_empty());
    }

    #[test]
    fn the_alert_level_going_up_sounds_the_klaxon_instead_of_the_chime() {
        // `showdown::arm_showdown` is the only line in the game that airs at
        // `RedAlert`, and the whole reason it has its own priority rather than
        // a second cue stacked on `StationWide` is that they must not both
        // play over the one announcement.
        let heard = heard_from(vec![
            crate::radio::RadioEntry::new(RadioChannel::Bridge, "an ordinary bridge priority")
                .station_wide(),
            crate::radio::RadioEntry::new(RadioChannel::Bridge, "it is coming here").red_alert(),
        ]);
        assert_eq!(
            heard,
            [
                Sfx::RadioBridge,
                Sfx::BridgePriority,
                Sfx::RadioBridge,
                Sfx::RedAlert
            ]
        );
    }

    #[test]
    fn a_pa_bulletin_opens_with_the_fanfare_rather_than_its_channel_ident() {
        // And the same line *without* the flag stays an ordinary bridge blip —
        // the Bridge talking to one department is not an announcement.
        let heard = heard_from(vec![
            crate::radio::RadioEntry::new(RadioChannel::Bridge, "morale remains mandatory")
                .ambient()
                .over_the_pa(),
            crate::radio::RadioEntry::new(RadioChannel::Bridge, "security, status on the thing")
                .ambient(),
        ]);
        assert_eq!(heard, [Sfx::Announce, Sfx::RadioBridge]);
    }

    #[test]
    fn every_pa_bulletin_in_the_data_is_actually_addressed_to_the_station() {
        // The fanfare is nine seconds long. Setting the flag on a line that
        // reads as one department talking to another would make the station
        // sound like it is interrupting itself, so the data is checked rather
        // than trusted.
        let script: crate::radio::RadioScript =
            ron::from_str(include_str!("../../assets/data/station.radio.ron")).unwrap();
        let announcements = script
            .ambient_lines
            .iter()
            .filter(|line| line.announcement)
            .count();
        assert!(announcements > 0, "nothing is read over the PA at all");
        for line in script.ambient_lines.iter().filter(|line| line.announcement) {
            assert_eq!(
                line.channel,
                RadioChannel::Bridge,
                "'{}' is announced from a department channel",
                line.text
            );
        }
        for exchange in &script.exchanges {
            for line in &exchange.lines {
                assert!(
                    !line.announcement,
                    "'{}' is half of a two-hander, not a bulletin",
                    line.text
                );
            }
        }
        // The fanfare should stay an event. Everything else in the quiet-period
        // pool — department chatter and two-handers alike — has to outnumber it.
        let pool = script.ambient_lines.len() + script.exchanges.len();
        assert!(
            announcements * 2 < pool,
            "{announcements} of {pool} quiet-period picks would open with the fanfare"
        );
    }

    const SS14_FILES: [&str; 31] = [
        "bottle_clunk.ogg",
        "bottle_clunk_2.ogg",
        "bubbles.ogg",
        "buzz_loop.ogg",
        "drink.ogg",
        "female_cough_1.ogg",
        "female_cough_2.ogg",
        "fire.ogg",
        "flash_bang.ogg",
        "glug.ogg",
        "hypospray.ogg",
        "male_cough_1.ogg",
        "male_cough_2.ogg",
        "pop.ogg",
        "radpulse1.ogg",
        "radpulse2.ogg",
        "radpulse3.ogg",
        "radpulse4.ogg",
        "radpulse5.ogg",
        "radpulse6.ogg",
        "radpulse7.ogg",
        "radpulse8.ogg",
        "radpulse9.ogg",
        "radpulse10.ogg",
        "radpulse11.ogg",
        "radpulse12.ogg",
        "scan_finish.ogg",
        "sizzle.ogg",
        "slip.ogg",
        "soft_thump.ogg",
        "splash.ogg",
    ];

    const ORIGINAL_ONE_SHOTS: [&str; 21] = [
        "sounds/attention.ogg",
        "sounds/announce_syndi.ogg",
        "sounds/redalert.ogg",
        "sounds/shuttlecalled.ogg",
        "sounds/radiation.ogg",
        "sounds/dispense_pour.ogg",
        "sounds/eject.ogg",
        "sounds/buffer_transfer.ogg",
        "sounds/reaction_occurred.ogg",
        "sounds/hazard_smoke.ogg",
        "sounds/hazard_explosion.ogg",
        "sounds/major_alarm.ogg",
        "sounds/fall.ogg",
        "sounds/grinder.ogg",
        "sounds/door_open.ogg",
        "sounds/door_closed.ogg",
        "sounds/order_success.ogg",
        "sounds/radio_blip.ogg",
        "sounds/requisition_confirm.ogg",
        "sounds/ui_click.ogg",
        "sounds/ui_refused.ogg",
    ];

    const STARLIGHT_CC0_FILES: [&str; 3] =
        ["paper_scribble.ogg", "cargo_beep.ogg", "evidence_scan.ogg"];

    #[test]
    fn every_registered_sound_path_exists() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        for path in ORIGINAL_ONE_SHOTS
            .into_iter()
            .chain(CALM_AMBIENCE)
            .chain(TENSE_AMBIENCE)
            .chain(selected::paths())
        {
            assert!(
                assets.join(path).is_file(),
                "missing registered sound {path}"
            );
        }
        for file in SS14_FILES {
            assert!(
                assets.join("sounds/ss14").join(file).is_file(),
                "missing registered sound sounds/ss14/{file}"
            );
        }
        for file in STARLIGHT_CC0_FILES {
            assert!(
                assets.join("sounds/starlight").join(file).is_file(),
                "missing registered sound sounds/starlight/{file}"
            );
        }
    }

    #[test]
    fn every_imported_starlight_sound_has_a_cc0_credit_row() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let credits = fs::read_to_string(root.join("CREDITS.md")).expect("CREDITS.md");
        for file in STARLIGHT_CC0_FILES {
            assert!(
                credits.lines().any(|row| {
                    row.contains(&format!("`starlight/{file}`")) && row.contains("CC0 1.0")
                }),
                "{file} needs an explicit CC0 credit row"
            );
        }
    }

    #[test]
    fn nearby_walkers_share_a_frame_and_distant_steps_do_not_use_their_budget() {
        let mut app = App::new();
        let mut assets = SfxAssets::default();
        assets
            .selected
            .insert(Sfx::FootstepFloor, Handle::default());
        app.insert_resource(assets)
            .init_resource::<Time>()
            .add_message::<WorldSfx>()
            .add_systems(Update, play_world_sfx);
        app.world_mut()
            .spawn((SpatialListener::new(0.18), GlobalTransform::default()));
        for x in [100.0, 101.0, 102.0, 1.0, 2.0] {
            app.world_mut().write_message(WorldSfx {
                sound: Sfx::FootstepFloor,
                variant: 0,
                position: Vec3::X * x,
            });
        }
        app.update();
        let playing: Vec<_> = app
            .world_mut()
            .query_filtered::<&Transform, With<PlayingWorldSfx>>()
            .iter(app.world())
            .map(|at| at.translation.x)
            .collect();
        assert_eq!(playing, [1.0, 2.0]);
    }

    /// Falsified by a bang behind a wall that plays clear, a bang in the open
    /// that plays muffled, or a muffled clip that decodes to nothing.
    #[test]
    fn a_bang_behind_a_wall_is_heard_muffled() {
        use bevy::audio::Decodable;
        let bytes = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets/sounds/sound_items_weapons_genhit1.ogg"),
        )
        .unwrap();
        let mut sources = Assets::<AudioSource>::default();
        let clip = sources.add(AudioSource {
            bytes: bytes.into(),
        });
        let mut assets = SfxAssets::default();
        assets.selected.insert(Sfx::WallThump, clip.clone());
        let mut app = App::new();
        app.insert_resource(assets)
            .insert_resource(sources)
            .init_resource::<Assets<MuffledSfx>>()
            .init_resource::<Time>()
            .add_message::<WorldSfx>()
            .add_systems(Update, play_world_sfx);
        app.world_mut()
            .spawn((SpatialListener::new(0.18), GlobalTransform::default()));
        // A wall between the listener and x = 5, nothing toward x = -5.
        app.world_mut().spawn((
            Transform::from_xyz(2.5, 0.0, 0.0),
            crate::lab::Solid {
                half_extents: Vec3::new(0.1, 2.0, 2.0),
            },
            crate::lab::AcousticOccluder,
        ));
        let thump = |app: &mut App, x: f32| {
            app.world_mut().write_message(WorldSfx {
                sound: Sfx::WallThump,
                variant: 0,
                position: Vec3::X * x,
            });
            app.update();
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs(1));
        };
        thump(&mut app, 5.0);
        thump(&mut app, -5.0);
        let muffled: Vec<_> = app
            .world_mut()
            .query_filtered::<&Transform, With<AudioPlayer<MuffledSfx>>>()
            .iter(app.world())
            .map(|at| at.translation.x)
            .collect();
        let clear: Vec<_> = app
            .world_mut()
            .query_filtered::<&Transform, With<AudioPlayer<AudioSource>>>()
            .iter(app.world())
            .map(|at| at.translation.x)
            .collect();
        assert_eq!(muffled, [5.0]);
        assert_eq!(clear, [-5.0]);
        let copy = app
            .world()
            .resource::<Assets<MuffledSfx>>()
            .iter()
            .next()
            .unwrap()
            .1
            .clone();
        let mut samples = copy.decoder().peekable();
        assert!(samples.peek().is_some());
        assert!(samples.all(|sample| sample.is_finite()));
    }

    #[test]
    fn every_selected_fulp_clip_decodes_with_the_games_audio_decoder() {
        use bevy::audio::Decodable;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let provenance: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/fulp_audio_sources.json")).unwrap();
        let registered: HashSet<_> = selected::paths().collect();
        let credited: HashSet<_> = provenance["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["file"].as_str().unwrap())
            .collect();
        assert_eq!(
            registered, credited,
            "each approved import must be registered and have provenance"
        );
        for path in registered {
            let source = AudioSource {
                bytes: fs::read(root.join(path)).unwrap().into(),
            };
            let mut samples = source.decoder().peekable();
            assert!(samples.peek().is_some(), "{path} contains no samples");
            assert!(
                samples.all(|sample| sample.is_finite()),
                "{path} contains invalid samples"
            );
        }
    }

    #[test]
    fn every_imported_ss14_sound_exists_and_has_a_commercial_safe_credit_row() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sound_dir = root.join("assets/sounds/ss14");
        let credits = fs::read_to_string(root.join("CREDITS.md")).expect("CREDITS.md");

        let imported: HashSet<String> = fs::read_dir(&sound_dir)
            .expect("SS14 sound directory")
            .map(|entry| {
                entry
                    .expect("sound entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(imported.len(), SS14_FILES.len());

        for file in SS14_FILES {
            assert!(sound_dir.join(file).is_file(), "missing {file}");
            assert!(
                credits.contains(&format!("`ss14/{file}`")),
                "{file} has no credit row"
            );
        }
        for row in credits.lines().filter(|line| line.starts_with("| `ss14/")) {
            assert!(!row.contains("CC-BY-NC"), "noncommercial row: {row}");
            assert!(!row.contains("| Custom |"), "custom-license row: {row}");
        }
        for excluded in [
            "alien_spitacid.ogg",
            "pill_insert.ogg",
            "pill_remove.ogg",
            "ice_crit.ogg",
            "jet_injector.ogg",
        ] {
            assert!(!sound_dir.join(excluded).exists());
        }
    }

    #[test]
    fn pooled_variants_do_not_repeat_immediately() {
        let mut cursor = VariantCursor::default();
        for sound in [Sfx::RadiationPulse, Sfx::Cough, Sfx::GlassClunk] {
            let first = cursor.next(sound);
            let second = cursor.next(sound);
            assert_ne!(first, second, "{sound:?} repeated immediately");
            assert!(first < sound.variants());
            assert!(second < sound.variants());
        }
    }

    #[test]
    fn authority_plays_once_locally_and_sends_the_same_cue_to_clients_only() {
        let mut app = App::new();
        app.add_message::<EmitWorldSfx>()
            .add_message::<WorldSfx>()
            .add_message::<ToClients<WorldSfx>>()
            .init_resource::<VariantCursor>()
            .add_systems(Update, fanout_world_sfx);
        let request = EmitWorldSfx::new(Sfx::RadiationPulse, Vec3::new(1.0, 2.0, 3.0));
        app.world_mut().write_message(request);

        app.update();

        let local: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<WorldSfx>>()
            .drain()
            .collect();
        let remote: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ToClients<WorldSfx>>>()
            .drain()
            .collect();
        assert_eq!(local.len(), 1);
        assert_eq!(remote.len(), 1);
        assert!(matches!(
            remote[0].targets,
            SendTargets::AllExcept(ClientId::Server)
        ));
        assert_eq!(remote[0].message, local[0]);
    }

    #[test]
    fn authority_selects_one_identical_ambience_cue_for_host_and_clients() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Shift>()
            .insert_resource(AmbienceCooldown(Some(Timer::from_seconds(
                0.0,
                TimerMode::Once,
            ))))
            .add_message::<AmbienceCue>()
            .add_message::<ToClients<AmbienceCue>>()
            .add_systems(Update, schedule_ambience);

        app.update();

        let local: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<AmbienceCue>>()
            .drain()
            .collect();
        let remote: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ToClients<AmbienceCue>>>()
            .drain()
            .collect();
        assert_eq!(local.len(), 1);
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].message, local[0]);
        assert!(local[0].is_valid());
        assert!(matches!(
            remote[0].targets,
            SendTargets::AllExcept(ClientId::Server)
        ));
    }

    #[test]
    fn ambience_cues_reject_out_of_pool_indices() {
        assert!(AmbienceCue {
            pool: AmbiencePool::Calm,
            track: (CALM_AMBIENCE.len() - 1) as u8,
        }
        .is_valid());
        assert!(!AmbienceCue {
            pool: AmbiencePool::Calm,
            track: CALM_AMBIENCE.len() as u8,
        }
        .is_valid());
        assert!(!AmbienceCue {
            pool: AmbiencePool::Tense,
            track: TENSE_AMBIENCE.len() as u8,
        }
        .is_valid());
    }

    #[test]
    fn ambience_pool_tracks_the_existing_calm_and_tense_mood_rules() {
        let mut shift = Shift {
            accepting_orders: true,
            ..default()
        };
        assert_eq!(ambience_pool_for(&shift, false), AmbiencePool::Calm);
        assert_eq!(ambience_pool_for(&shift, true), AmbiencePool::Tense);
        shift.accepting_orders = false;
        assert_eq!(ambience_pool_for(&shift, false), AmbiencePool::Tense);
        shift.called = true;
        assert_eq!(ambience_pool_for(&shift, false), AmbiencePool::Calm);
    }

    #[test]
    fn machine_loops_follow_only_their_own_live_state() {
        assert_eq!(
            desired_machine_loops(MachineKind::Packager, true, false),
            (true, false)
        );
        assert_eq!(
            desired_machine_loops(MachineKind::ReactionChamber, false, true),
            (false, true)
        );
        assert_eq!(
            desired_machine_loops(MachineKind::ReactionChamber, false, false),
            (false, false)
        );
        assert_eq!(
            desired_machine_loops(MachineKind::Analyzer, false, true),
            (false, false),
            "a stray thermostat must not make another machine hum"
        );
    }

    #[test]
    fn machine_loop_queries_are_disjoint_at_runtime() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(sync_machine_loops);

        // Bevy validates query aliasing while a system is initialized. This
        // caught the runtime B0001 where the machine query read `Transform`
        // while the loop-player query could mutate the same component.
        schedule.initialize(&mut world).unwrap();
    }

    #[test]
    fn door_audio_fires_only_when_open_state_crosses_an_edge() {
        let mut app = App::new();
        app.add_message::<EmitWorldSfx>()
            .add_systems(Update, play_door_sfx);
        let door = app
            .world_mut()
            .spawn((
                Door {
                    open: false,
                    bridge_id: "test.bridge".to_string(),
                    along_x: true,
                    skin: crate::door::DoorSkin::Chemistry,
                    disabled_for: 0.0,
                },
                Transform::from_xyz(2.0, 0.0, 3.0),
            ))
            .id();

        // Loading a shut door establishes the baseline without a station-wide
        // chorus of close sounds.
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none());

        // An EMP timer write changes Door but not whether it is open.
        app.world_mut()
            .entity_mut(door)
            .get_mut::<Door>()
            .unwrap()
            .disabled_for = 4.0;
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none());

        app.world_mut()
            .entity_mut(door)
            .get_mut::<Door>()
            .unwrap()
            .open = true;
        app.update();
        let heard: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].sound, Sfx::DoorOpen);
        assert_eq!(heard[0].position, Vec3::new(2.0, 0.0, 3.0));
    }

    #[test]
    fn choking_repeats_on_a_long_cooldown_instead_of_every_frame() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .add_message::<EmitWorldSfx>()
            .add_systems(Update, play_status_sfx);

        let mut blood = Bloodstream::default();
        blood.0.add_status(StatusKind::Choking, 60.0, 1.0);
        app.world_mut()
            .spawn((Transform::from_xyz(2.0, 0.0, 3.0), blood));

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(1));
        app.update();
        let first: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].sound, Sfx::Cough);
        assert_eq!(first[0].position, Vec3::new(2.0, 0.0, 3.0));

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(1));
        app.update();
        assert!(app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none());

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(15));
        app.update();
        let repeated: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .collect();
        assert_eq!(repeated.len(), 1);
        assert_eq!(repeated[0].sound, Sfx::Cough);
    }
    #[test]
    fn cult_chapel_loop_replaces_phase_and_fades_out_after_public_state_removal() {
        use crate::cult::presentation::{RitualPhase, RitualPresentation};
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .insert_resource(SfxAssets::default())
            .add_systems(Update, sync_cult_loop);
        let state = app
            .world_mut()
            .spawn((
                RitualPresentation {
                    campaign: crate::arc::CampaignId(1),
                    phase: RitualPhase::Gathering,
                    seconds_left: 100,
                    treated: chem_sim::Units::ZERO,
                    needed: chem_sim::Units::ZERO,
                },
                Transform::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&CultLoop>()
                .iter(app.world())
                .count(),
            1
        );
        app.world_mut()
            .get_mut::<RitualPresentation>(state)
            .unwrap()
            .phase = RitualPhase::Finale;
        app.update();
        app.update();
        let loops: Vec<_> = app
            .world_mut()
            .query::<&CultLoop>()
            .iter(app.world())
            .map(|looped| looped.phase)
            .collect();
        assert_eq!(loops, vec![RitualPhase::Finale]);
        app.world_mut().despawn(state);
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&CultLoop>()
                .iter(app.world())
                .count(),
            0
        );
    }

    #[test]
    fn cult_sfx_fanout_plays_each_new_physical_cue_once_for_host_and_guest() {
        let mut app = App::new();
        app.add_message::<EmitWorldSfx>()
            .add_message::<WorldSfx>()
            .add_message::<ToClients<WorldSfx>>()
            .init_resource::<VariantCursor>()
            .add_systems(Update, fanout_world_sfx);
        let cues = [
            Sfx::CultNotice,
            Sfx::CultAttackWindup,
            Sfx::CultWardBreak,
            Sfx::CultSeal,
        ];
        for sound in cues {
            app.world_mut()
                .write_message(EmitWorldSfx::new(sound, Vec3::X));
        }
        app.update();
        let local: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<WorldSfx>>()
            .drain()
            .collect();
        let remote: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ToClients<WorldSfx>>>()
            .drain()
            .collect();
        assert_eq!(local.len(), 4);
        assert_eq!(remote.len(), 4);
        for (host, guest) in local.iter().zip(remote.iter()) {
            assert_eq!(*host, guest.message);
        }
        app.update();
        assert!(app.world().resource::<Messages<WorldSfx>>().is_empty());
    }

    #[test]
    fn cult_finale_selects_tense_ambience_during_an_otherwise_calm_shift() {
        use crate::cult::presentation::{RitualPhase, RitualPresentation};
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Shift>()
            .insert_resource(AmbienceCooldown(Some(Timer::from_seconds(
                0.0,
                TimerMode::Once,
            ))))
            .add_message::<AmbienceCue>()
            .add_message::<ToClients<AmbienceCue>>()
            .add_systems(Update, schedule_ambience);
        app.world_mut().spawn(RitualPresentation {
            campaign: crate::arc::CampaignId(1),
            phase: RitualPhase::Finale,
            seconds_left: 94,
            treated: chem_sim::Units::ZERO,
            needed: chem_sim::Units::whole(40),
        });
        app.update();
        let cue = app
            .world_mut()
            .resource_mut::<Messages<AmbienceCue>>()
            .drain()
            .next()
            .unwrap();
        assert_eq!(cue.pool, AmbiencePool::Tense);
    }

    #[test]
    fn cult_imports_have_assets_credits_and_pinned_provenance() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let credits = fs::read_to_string(root.join("CREDITS.md")).unwrap();
        let provenance = fs::read_to_string(root.join("tools/cult_audio_sources.json")).unwrap();
        for clip in [
            "notice",
            "attack_windup",
            "ward_break",
            "seal",
            "rite_ambience",
            "finale_ambience",
        ] {
            assert!(root
                .join(format!("assets/sounds/cult/{clip}.ogg"))
                .is_file());
            assert!(credits.contains(&format!("`cult/{clip}.ogg`")));
            assert!(provenance.contains(&format!("sounds/cult/{clip}.ogg")));
        }
        assert!(provenance.contains("1d99bd7f599fcd687fd563cbe01370d0b020e46f"));
    }
}
