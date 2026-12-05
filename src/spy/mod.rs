//! The Syndicate spy: a physical theft operation, the first replacement arc
//! from `docs/antagonist-expansion-plan.md` (section 5, packets P0–P1).
//!
//! Runs for a campaign whose [`crate::arc::ArcLifecycle`] is `Module`, which
//! is every Spy arc: the Spy is in `arc::REPLACEMENTS_READY` and the release
//! roster, and an unresolved legacy Spy arc is adopted on load.
//!
//! One operative under a service cover walks the whole operation in person:
//! tag an outgoing crate in Cargo, clamp a tamper module on the Bridge assay
//! locker, get the locker routine out of a Bridge resident (or lift a
//! keycard), open the locker, and stash the cartridge in the tagged crate.
//! Cargo's own dispatch work then ships it: the loss comes when Cargo has
//! sent out enough freight, not on a timer. Every step is visible work at a
//! real site and stops when they are interrupted.
//!
//! The player can stop it early (cut the tamper, search the crate, take the
//! cartridge into custody once the tampering is known), or catch them:
//! once exposed they are fair game ([`InterventionGrounds`]), strike back with
//! a warned [`CommittedStrike`], throw one smoke charge, and surrender when
//! beaten. Capture is an explicit secure interaction, never mere collapse.
//! Blocking a quiet attempt sends him back to cover work for a bounded pause.
//! Each retry spends another module. An unidentified escape is a partial win.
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
use crate::crew::{CrewDef, CrewRoute, StationResident};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::threat;
use crate::utility_ai::{
    ActionPhase, ControlOwner, CurrentAction, JobCapability, JobDomain, LocomotionOwner,
    NarrativeTier, NpcJobProfile, UtilityActionId, UtilityAgent, UtilityControlBundle,
};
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
        app.add_systems(
            PostUpdate,
            animate_carried_cartridges
                .after(bevy::app::AnimationSystems)
                .after(crate::character_animation::CharacterPoseApplied)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_or_trailer_session),
        );
        support::register(app);
        case::register(app);
        custody::register(app);
        #[cfg(debug_assertions)]
        visual_review::register(app);
        app.add_systems(
            Update,
            (
                (
                    handle_spy_interactions,
                    drive_operation,
                    dose::respond,
                    sync_world,
                )
                    .chain()
                    // The plan is settled before anyone scores this frame.
                    .before(crate::utility_ai::UtilityAiSet::BuildContext)
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(spy_active),
                acts::offer_spy_acts
                    .in_set(crate::utility_ai::OpportunityProviders)
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(spy_active),
                acts::apply_spy_acts
                    .in_set(crate::utility_ai::UtilityAiSet::Resolve)
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(spy_active),
                (
                    dress_spy_devices,
                    dress_cartridges,
                    dress_carried_cartridges,
                ),
                // Ungated, after the walk resolves, like `case::return_walkers`.
                hold_fighters.after(crate::utility_ai::UtilityAiSet::Navigate),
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
    /// Cover identities; each operation takes one ([`SpyOperation::cover`]).
    pub operatives: Vec<CoverDef>,
    pub sites: Vec<SiteDef>,
    pub begin_after_seconds: f32,
    pub work: WorkTimes,
    pub tamper_modules: u32,
    /// Cover work after a blocked attempt, before retrying or abandoning it.
    #[serde(default = "default_lie_low_seconds")]
    pub lie_low_seconds: f32,
    pub disruption_charges: u32,
    pub disruption_trigger_metres: f32,
    /// Radius the smoke charge bursts into; the air takes it from there.
    pub disruption_radius: f32,
    pub strike: StrikeDef,
    pub surrender_damage: f32,
    pub stranded_surrender_seconds: f32,
    /// How long he waits for privacy before a covert step (clamp, lift,
    /// locker) is done in front of whoever is watching.
    pub covert_patience_seconds: f32,
    /// Cargo dispatches after the stash before the tagged crate goes out.
    pub freight_dispatches: u32,
    pub witness_metres: f32,
    pub panel_check: PanelCheckDef,
    pub mark: MarkDef,
    pub lines: SpyLines,
    pub support: support::SupportDef,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OperativeDef {
    pub name: String,
    pub role: String,
    pub color: [f32; 3],
}

/// One cover identity for the operative.
#[derive(Deserialize, Clone, Debug)]
pub struct CoverDef {
    pub name: String,
    pub role: String,
    pub color: [f32; 3],
    /// How lines refer to them before a name is known: "technician".
    pub noun: String,
}

impl CoverDef {
    /// Fills `{name}`, `{role}` and `{noun}` in an authored line.
    pub fn fill(&self, line: &str) -> String {
        line.replace("{name}", &self.name)
            .replace("{role}", &self.role)
            .replace("{noun}", &self.noun)
    }
}

/// Working a Bridge resident for the locker routine, and the keycard lift
/// when that is closed to him.
#[derive(Deserialize, Clone, Debug)]
pub struct MarkDef {
    /// Finished conversations that give him the routine.
    pub conversations: u32,
    #[serde(alias = "talk_seconds")]
    pub dose_seconds: f32,
    pub lift_seconds: f32,
    /// The mark, talked to by the chemist once he has started on them.
    pub tells: String,
    #[serde(default)]
    pub dosing: dose::Dosing,
}

/// The fallback lead: a routine Engineering look at an unreported clamp.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct PanelCheckDef {
    pub after_seconds: f32,
    pub retry_seconds: f32,
}

fn default_lie_low_seconds() -> f32 {
    60.0
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteRole {
    /// The outgoing freight in Cargo's loading bay (map marker
    /// `spy.transmitter`, from when it was a relay).
    #[serde(alias = "Transmitter")]
    Freight,
    Tamper,
    Locker,
    Cache,
    /// The existing Cargo Receiving departure point, beyond the freight bay.
    Departure,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SiteDef {
    pub role: SiteRole,
    pub spot: String,
}

#[derive(Deserialize, Clone, Copy, Debug)]
pub struct WorkTimes {
    /// Tagging an outgoing crate.
    pub tag: f32,
    pub install: f32,
    pub restock: f32,
    pub theft: f32,
    /// Stashing the cartridge in the tagged crate.
    pub stash: f32,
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
    /// One urgent call to the chemists when the operative steals the cartridge.
    pub pulled_out: String,
    /// The chemist's own realisation, by what they caught the operative at:
    /// clamping or opening the locker, lifting a keycard, carrying the
    /// cartridge, or stashing it.
    pub exposed_at_work: String,
    pub exposed_lifting: String,
    pub exposed_carrying: String,
    pub exposed_stashing: String,
    /// A crew member who sees the operative carrying the cartridge.
    /// `{where}` is the room; this names them publicly.
    pub witnessed_carrying: String,
    /// A Cargo worker who notices the loaded crate's tag. A place, not a person.
    pub crate_notice: String,
    /// Security found the cartridge in the crate.
    pub crate_searched: String,
    pub surrendered: String,
    /// A named operative turning on a chemist who closed in.
    pub cornered: String,
    /// An exposed operative back on their feet after Medical: the warning
    /// that they are about to be trouble again.
    pub recovered: String,
    pub secured: String,
    pub withdrawn: String,
    pub extracted: String,
    /// Read off the cut clamp: points at the crate.
    pub clamp_tag: String,
    /// Read off the searched crate's tag: names the operative.
    pub crate_tag: String,
    pub canvass_named: String,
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
    #[serde(alias = "PlantTransmitter")]
    TagCrate,
    InstallTamper,
    /// Fetching another tamper module after one was cut.
    Restock,
    TheftAttempt,
    CarryingObjective,
    /// Stashed: waiting for Cargo to ship the crate.
    #[serde(alias = "Extracting")]
    Shipping,
    /// Holding the cartridge with the crate searched and nowhere to send it.
    Stranded,
    /// Gave up the operation and is leaving.
    Withdrawing,
    Resolved,
    /// Doing ordinary cover work after a blocked attempt; no plot acts offered.
    LyingLow,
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
pub enum CrateState {
    #[default]
    None,
    /// Tagged for pickup, still empty.
    #[serde(alias = "Planted")]
    Tagged,
    /// The cartridge is inside.
    #[serde(alias = "Transmitting")]
    Loaded,
    /// Opened and checked by the chemist or Security.
    #[serde(alias = "Seized")]
    Searched,
}

/// Where the one cartridge is. `World` means the world snapshot owns it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CartridgeCustody {
    Locker,
    Operative,
    /// Stashed in the tagged crate, waiting to ship.
    Crate,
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
    /// No longer used: step work is now timed by the utility action. Kept so
    /// saves from before then still load.
    #[serde(default)]
    pub work_left: Option<f32>,
    pub tamper_stock: u32,
    pub disruption_stock: u32,
    pub tamper: TamperState,
    #[serde(alias = "transmitter")]
    pub freight: CrateState,
    pub cartridge: CartridgeCustody,
    /// Publicly exposed by a witnessed act. Never reset.
    pub exposed: bool,
    /// Latest independent laboratory traces currently authorize an arrest.
    #[serde(default)]
    pub evidence_named: bool,
    /// The cartridge theft has prompted Bex's personal call. Saved once.
    #[serde(default)]
    pub pulled_out: bool,
    pub custody: OperativeCustody,
    /// Where the operative was last seen standing, for reload.
    pub operative_at: Option<[f32; 3]>,
    /// Injuries at last save, so a reload does not heal them.
    #[serde(default)]
    pub operative_damage: Damage,
    pub tamper_reported: bool,
    #[serde(alias = "extraction_warned")]
    pub crate_noticed: bool,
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
    /// Index into [`SpyScript::operatives`]. `None` on saves from before the
    /// covers varied, which were all the first one.
    #[serde(default)]
    pub operative: Option<usize>,
    /// Seconds spent stranded with the crate searched, towards giving up.
    #[serde(default)]
    pub stranded_for: f32,
    /// Seconds until the routine panel check, while a clamp goes unreported.
    #[serde(default)]
    pub panel_check_in: Option<f32>,
    /// Cargo dispatches left before the loaded crate goes out.
    #[serde(default)]
    pub dispatches_left: Option<u32>,
    /// Medical had them last tick; leaving its care starts the warned pause.
    #[serde(default)]
    pub was_in_medical: bool,
    /// The Bridge resident he works for the locker routine, by name so a
    /// reload finds them again.
    #[serde(default)]
    pub mark: Option<String>,
    /// Finished conversations with the mark.
    #[serde(default)]
    pub rapport: u32,
    /// Seconds before he tries the mark again.
    #[serde(default)]
    pub talk_cooldown: f32,
    /// The mark is no use to him: the chemist warned them, or they are gone.
    #[serde(default)]
    pub mark_lost: bool,
    /// Lifted a Bridge keycard instead.
    #[serde(default)]
    pub keycard: bool,
    /// Seconds spent waiting for privacy for the covert step in hand.
    #[serde(default)]
    pub covert_wait: f32,
    /// Saved pause, so reloading neither resets nor skips the cover work.
    #[serde(default)]
    pub lie_low_left: f32,
    /// One outside-sourced dose per operation; never replenished on reload.
    #[serde(default)]
    pub mark_dosed: bool,
    /// The victim's symptom complaint makes a blood assignment discoverable.
    #[serde(default)]
    pub blood_reported: bool,
    /// Only the substances the mark knowingly swallowed, never the hidden drug.
    #[serde(default)]
    pub known_intake: Vec<String>,
}

impl SpyOperation {
    pub(crate) fn new(campaign: CampaignId, script: &SpyScript) -> Self {
        Self {
            campaign,
            phase: SpyPhase::Cover,
            begin_in: script.begin_after_seconds,
            work_left: None,
            tamper_stock: script.tamper_modules,
            disruption_stock: script.disruption_charges,
            tamper: TamperState::None,
            freight: CrateState::None,
            cartridge: CartridgeCustody::Locker,
            exposed: false,
            evidence_named: false,
            pulled_out: false,
            custody: OperativeCustody::Free,
            operative_at: None,
            operative_damage: Damage::default(),
            tamper_reported: false,
            crate_noticed: false,
            support: support::SecuritySupport::default(),
            case: case::CaseFile::default(),
            recovering: 0.0,
            operative: Some(campaign.0 as usize % script.operatives.len().max(1)),
            stranded_for: 0.0,
            panel_check_in: None,
            dispatches_left: None,
            was_in_medical: false,
            mark: None,
            rapport: 0,
            talk_cooldown: 0.0,
            mark_lost: false,
            keycard: false,
            covert_wait: 0.0,
            lie_low_left: 0.0,
            mark_dosed: false,
            blood_reported: false,
            known_intake: Vec::new(),
        }
    }

    /// He knows how to get into the locker: talked out of the mark, or a
    /// lifted keycard.
    pub(super) fn has_access(&self, script: &SpyScript) -> bool {
        self.keycard || (!self.mark_lost && self.rapport >= script.mark.conversations)
    }

    /// This operation's cover identity.
    pub fn cover<'a>(&self, script: &'a SpyScript) -> &'a CoverDef {
        let index = self.operative.unwrap_or(0);
        script
            .operatives
            .get(index)
            .or(script.operatives.first())
            .expect("station.spy.ron lists at least one operative")
    }

    /// A witnessed act remains known; laboratory authorization is replaceable.
    pub(crate) fn identified(&self) -> bool {
        self.exposed || self.evidence_named
    }

    /// Whether the station has any reason to know something is being done
    /// to the Bridge: a reported or found clamp, the crate, or the operative
    /// themselves. One answer for Security's request, the locker and gossip.
    pub fn tampering_known(&self) -> bool {
        self.tamper_reported || self.case.clamp_read || self.case.crate_read || self.exposed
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
        (self.evidence_named
            && !self.exposed
            && self.cartridge == CartridgeCustody::Locker
            && self.custody == OperativeCustody::Free)
            || self.identified()
                && (self.custody == OperativeCustody::Surrendered
                    || (self.custody == OperativeCustody::Free && down))
    }

    /// The strategic re-plan: what the operative should do given what the
    /// player has done to the operation. Pure, so it is testable alone.
    fn replan(&mut self, script: &SpyScript) {
        use SpyPhase::*;
        if self.custody != OperativeCustody::Free
            || matches!(self.phase, Cover | Resolved | LyingLow | Stranded)
        {
            return;
        }
        if self.phase == Withdrawing {
            // Identification can arrive while he is walking out. He is still
            // a live arrest target, never an uncaught escape after being named.
            if self.identified() {
                self.phase = Stranded;
                self.work_left = None;
            }
            return;
        }
        let before = self.phase;
        let carrying = self.cartridge == CartridgeCustody::Operative;
        if self.cartridge == CartridgeCustody::Crate {
            // Stashed: nothing to change his mind about until it ships.
        } else if self.freight == CrateState::Searched && carrying {
            // A carrier cannot blend into cover work with the stolen objective.
            self.phase = Stranded;
        } else if !carrying && self.cartridge != CartridgeCustody::Locker {
            self.lie_low(script);
        } else if self.freight == CrateState::Searched {
            // An empty crate can be tagged again, but the fresh attempt must
            // spend another module, just like replacing a cut clamp.
            self.lie_low(script);
        } else if self.tamper == TamperState::Cut
            && matches!(self.phase, InstallTamper | TheftAttempt)
        {
            self.lie_low(script);
        } else if self.phase == InstallTamper
            && self.tamper == TamperState::None
            && self.tamper_stock == 0
        {
            self.lie_low(script);
        }
        if self.phase != before {
            self.work_left = None;
        }
    }

    fn lie_low(&mut self, script: &SpyScript) {
        self.phase = SpyPhase::LyingLow;
        self.lie_low_left = script.lie_low_seconds;
        self.covert_wait = 0.0;
    }

    /// Returns to the strategy after the saved cover-work pause. Retries are
    /// bounded by stock; an objective already in world custody is not cloned.
    fn advance_lie_low(&mut self, dt: f32) {
        if self.phase != SpyPhase::LyingLow {
            return;
        }
        self.lie_low_left = (self.lie_low_left - dt).max(0.0);
        if self.lie_low_left > 0.0 {
            return;
        }
        if self.cartridge != CartridgeCustody::Locker || self.tamper_stock == 0 {
            self.phase = if self.identified() {
                SpyPhase::Stranded
            } else {
                SpyPhase::Withdrawing
            };
        } else if self.freight == CrateState::Searched {
            self.freight = CrateState::None;
            self.tamper = TamperState::None;
            self.phase = SpyPhase::TagCrate;
        } else {
            self.phase = SpyPhase::Restock;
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
    Crate(CrateState),
}

impl SpyDevice {
    /// What a device is, as anyone can see it. Never what to do about it:
    /// the interact key is the verb.
    pub(crate) fn label(self) -> &'static str {
        match self {
            SpyDevice::Locker {
                holds_cartridge: true,
            } => "Restricted assay locker",
            SpyDevice::Locker { .. } => "Restricted assay locker (empty)",
            SpyDevice::Tamper(TamperState::Installing) => "Tamper module (being fitted)",
            SpyDevice::Tamper(TamperState::Armed) => "Tamper module, armed",
            SpyDevice::Tamper(_) => "Tamper module (cut)",
            SpyDevice::Crate(CrateState::Searched) => "Outgoing crate (opened)",
            SpyDevice::Crate(_) => "Outgoing crate",
        }
    }

    fn color(self) -> Color {
        match self {
            SpyDevice::Locker {
                holds_cartridge: true,
            } => Color::srgb(0.16, 0.54, 0.50),
            SpyDevice::Locker { .. } => Color::srgb(0.09, 0.13, 0.14),
            SpyDevice::Tamper(TamperState::Installing) => Color::srgb(0.85, 0.62, 0.18),
            SpyDevice::Tamper(TamperState::Armed) => Color::srgb(0.95, 0.45, 0.10),
            SpyDevice::Crate(_) => Color::srgb(0.55, 0.42, 0.26),
            _ => Color::srgb(0.18, 0.18, 0.20),
        }
    }

    fn size(self) -> Vec3 {
        match self {
            SpyDevice::Locker { .. } => Vec3::new(0.6, 1.2, 0.45),
            SpyDevice::Tamper(_) => Vec3::new(0.2, 0.12, 0.08),
            SpyDevice::Crate(_) => Vec3::new(0.6, 0.5, 0.6),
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

/// Opens the tagged crate. A stashed cartridge comes out beside it, and the
/// tag is read either way (`case`). Whether there was anything to find.
fn search_crate(commands: &mut Commands, op: &mut SpyOperation, at: Vec3) -> bool {
    op.freight = CrateState::Searched;
    op.dispatches_left = None;
    if op.cartridge != CartridgeCustody::Crate {
        return false;
    }
    op.cartridge = CartridgeCustody::World;
    spawn_cartridge(commands, op.campaign, Vec3::new(at.x + 0.6, 0.1, at.z));
    true
}

/// A secured operative with the cartridge already stashed tells them which
/// crate: the arc ends with it recovered, not shipped.
fn give_up_the_crate(
    commands: &mut Commands,
    script: &SpyScript,
    op: &mut SpyOperation,
    spots: &CrisisSpots,
) {
    if op.cartridge != CartridgeCustody::Crate {
        return;
    }
    let at = script.site(spots, SiteRole::Freight).unwrap_or_default();
    search_crate(commands, op, at);
}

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

const ARRIVE_METRES: f32 = 1.3;
const SAME_DECK_BAND: f32 = 1.2;

fn at_site(from: Vec3, site: Vec3) -> bool {
    Vec2::new(from.x - site.x, from.z - site.z).length() <= ARRIVE_METRES
        && (from.y - site.y).abs() < SAME_DECK_BAND + crate::crew::BODY_OFFSET
}

/// Players notice illicit work within a 120-degree horizontal view. The
/// authoritative body yaw follows view yaw even when standing still, and is
/// already shared by co-op; local camera pitch is deliberately irrelevant.
fn in_player_view(chemist: &Transform, target: Vec3) -> bool {
    let toward = (target - chemist.translation).with_y(0.0);
    let forward = (*chemist.forward()).with_y(0.0);
    if !toward.is_finite() || !forward.is_finite() {
        return false;
    }
    match (forward.try_normalize(), toward.try_normalize()) {
        (Some(forward), Some(toward)) => forward.dot(toward) >= 0.5,
        (Some(_), None) => true,
        _ => false,
    }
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

/// Medical has them: carried, bedded or being treated.
fn under_medical(owner: Option<&ControlOwner>) -> bool {
    owner.is_some_and(|owner| *owner == ControlOwner::MedicalTransport)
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
        Option<&'static CommittedStrike>,
        Option<&'static CurrentAction>,
        Option<&'static mut ControlOwner>,
        Option<&'static mut LocomotionOwner>,
        Has<Fighting>,
    ),
    With<SpyOperative>,
>;

type ChemistBodies<'w, 's> =
    Query<'w, 's, (Entity, &'static Transform, &'static Body), With<Chemist>>;

/// Host-only: a named operative who has turned on a chemist instead of
/// walking on. Scripted-errand control: he closes on them, then stands and
/// swings (his own `CommittedStrike`).
#[derive(Component)]
pub(crate) struct Fighting;

/// How close a chemist must come before a named operative turns to fight.
const FIGHT_METRES: f32 = 4.0;

/// Takes the operative into a fight with `chemist`, or keeps one going: he
/// closes on them, and once in reach stands still for his strike to land.
#[allow(clippy::too_many_arguments)]
fn fight(
    commands: &mut Commands,
    operative: Entity,
    at: Vec3,
    chemist: Entity,
    chemist_at: Vec3,
    reach: f32,
    fighting: bool,
    action: Option<&CurrentAction>,
    owner: &mut ControlOwner,
    locomotion: &mut LocomotionOwner,
) -> bool {
    if !fighting {
        if crate::utility_ai::interrupt_utility_action(
            commands,
            operative,
            action,
            owner,
            locomotion,
            ControlOwner::ScriptedErrand,
            LocomotionOwner::CrewRoute,
        )
        .is_err()
        {
            return false;
        }
        commands
            .entity(operative)
            .insert((Fighting, CrewRoute::standing()));
    }
    if *owner != ControlOwner::ScriptedErrand {
        return false;
    }
    let close = Vec2::new(chemist_at.x - at.x, chemist_at.z - at.z).length() <= reach * 0.8;
    if close && *locomotion == LocomotionOwner::Errand {
        commands
            .entity(operative)
            .remove::<crate::crew::Errand>()
            .insert(CrewRoute::standing());
        *locomotion = LocomotionOwner::CrewRoute;
    } else if !close && *locomotion == LocomotionOwner::CrewRoute {
        crate::crew::send_on_errand_with_reach(
            commands,
            operative,
            crate::crew::ErrandGoal::Target(chemist),
            reach * 0.6,
        );
        *locomotion = LocomotionOwner::Errand;
    }
    true
}

/// Back to his own business after a fight. Left for later while someone
/// else (Medical, incapacity) holds him.
fn stop_fighting(
    commands: &mut Commands,
    operative: Entity,
    owner: Option<&mut ControlOwner>,
    locomotion: Option<&mut LocomotionOwner>,
) -> bool {
    let (Some(owner), Some(locomotion)) = (owner, locomotion) else {
        return false;
    };
    if crate::utility_ai::try_handoff(
        owner,
        ControlOwner::ScriptedErrand,
        ControlOwner::UtilityAction,
    )
    .is_err()
    {
        return false;
    }
    *locomotion = LocomotionOwner::None;
    commands
        .entity(operative)
        .remove::<(Fighting, crate::crew::Errand, CrewRoute)>();
    true
}

/// A fighter's walk ended (he reached them, or lost the way): he stands,
/// before the ownership invariants see a scripted errand with no errand.
fn hold_fighters(
    mut commands: Commands,
    mut resolved: MessageReader<crate::crew::ErrandResolved>,
    mut fighters: Query<(&ControlOwner, &mut LocomotionOwner), With<Fighting>>,
) {
    for done in resolved.read() {
        let Ok((owner, mut locomotion)) = fighters.get_mut(done.walker) else {
            continue;
        };
        if *owner == ControlOwner::ScriptedErrand && *locomotion == LocomotionOwner::Errand {
            commands.entity(done.walker).insert(CrewRoute::standing());
            *locomotion = LocomotionOwner::CrewRoute;
        }
    }
}

/// Whether `action` is the operative visibly at work on `step` right now.
fn performing(action: Option<&CurrentAction>, step: acts::Step, campaign: CampaignId) -> bool {
    action.is_some_and(|action| {
        action.key.action == UtilityActionId::SpyAct
            && action.key.target_key == step.key(campaign)
            && action.phase == ActionPhase::Performing
    })
}

/// The operation's strategy, once a tick: when he arrives, what the plot
/// needs next, and what the world can see him doing. The doing itself is
/// `acts`: he walks and works as a utility resident, and this never moves him.
#[allow(clippy::too_many_arguments)]
fn drive_operation(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut leases: ResMut<PressureLeases>,
    arc: Option<Res<crate::arc::Script>>,
    mut operatives: OperativeQuery,
    chemists: ChemistBodies,
    solids: Query<(&Transform, &Solid)>,
    devices: Query<Entity, With<SpyDevice>>,
    residents: Query<&crate::crew::CrewMember, (With<StationResident>, Without<SpyOperative>)>,
    mut dispatched: MessageReader<crate::utility_ai::CargoJobCompleted>,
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
        // An earlier operation's fixtures stayed as its aftermath. A new one
        // starts from a clean Bridge and Cargo, so `sync_world` rebuilds them.
        if state.0.is_some() {
            for entity in &devices {
                commands.entity(entity).despawn();
            }
        }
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
        dispatched.clear();
        return;
    };
    // A loaded crate is the Spy's countdown to a loss.
    leases.set(arc_id, op.freight == CrateState::Loaded);
    // Cargo's own dispatch work is what ships it: each crate Cargo sends
    // out brings the tagged one closer to the door, whatever happens to him.
    let sent = dispatched
        .read()
        .filter(|job| job.kind == crate::utility_ai::CARGO_DISPATCH_JOB)
        .count() as u32;
    if op.cartridge == CartridgeCustody::Crate && op.phase != SpyPhase::Resolved {
        let left = op.dispatches_left.get_or_insert(script.freight_dispatches);
        *left = left.saturating_sub(sent);
        if *left == 0 {
            op.cartridge = CartridgeCustody::Extracted;
            op.dispatches_left = None;
            op.phase = SpyPhase::Resolved;
            op.custody = OperativeCustody::Withdrawn;
            leases.set(arc_id, false);
            if let Ok((operative, ..)) = operatives.single() {
                // Gone with it: there is nothing left for him here.
                commands.entity(operative).despawn();
            }
            if let (Some(arc), Some(spy)) = (&arc, campaign.active_by_id_mut(op.campaign)) {
                crate::arc::finish_with_line(
                    arc,
                    spy,
                    ArcOutcome::PlotSucceeded,
                    &mut radio,
                    Some(&op.cover(script).fill(&script.lines.extracted)),
                );
            }
            return;
        }
    }
    if op.phase == SpyPhase::Resolved {
        return;
    }
    if op.phase == SpyPhase::Cover {
        op.begin_in -= dt;
        if op.begin_in <= 0.0 {
            op.phase = SpyPhase::TagCrate;
        }
        return;
    }
    // His mark: one of the Bridge crew, the same one for the whole operation.
    match &op.mark {
        None => {
            let mut bridge: Vec<&str> = residents
                .iter()
                .filter(|member| member.role == "Bridge")
                .map(|member| member.name.as_str())
                .collect();
            bridge.sort_unstable();
            if bridge.is_empty() {
                // Nobody keeps the routine; the locker is his for the clamp.
                op.keycard = true;
            } else {
                op.mark = Some(bridge[op.campaign.0 as usize % bridge.len()].to_string());
            }
        }
        Some(mark) if !op.mark_lost => {
            if !residents.iter().any(|member| &member.name == mark) {
                op.mark_lost = true;
            }
        }
        Some(_) => {}
    }

    let Ok((
        operative,
        transform,
        body,
        blood,
        strike,
        action,
        mut owner,
        mut locomotion,
        fighting,
    )) = operatives.single_mut()
    else {
        // `sync_world` spawns them; the operation waits one frame.
        return;
    };
    let at = transform.translation;
    op.operative_at = Some(at.to_array());
    op.operative_damage = body.0.damage;
    let busy = strike.is_some_and(CommittedStrike::busy);
    let in_medical = under_medical(owner.as_deref());
    let can_act = able(body, blood);

    if op.was_in_medical && !in_medical {
        // Medical is done with them. They take a visible moment before they
        // are anyone's problem again, and an exposed one says so.
        op.recovering = RECOVERY_SECONDS;
        if op.exposed && op.custody == OperativeCustody::Free {
            crate::speech::say(
                &mut commands,
                operative,
                script.lines.recovered.clone(),
                crate::speech::SpeechTone::Urgent,
            );
        }
    }
    op.was_in_medical = in_medical;

    // What the station can see him doing. A clamp is "being fitted" from the
    // moment he starts on it, and costs a module then; coming back to one he
    // was already fitting costs nothing more.
    if op.phase == SpyPhase::InstallTamper && op.tamper == TamperState::None {
        if op.tamper_stock > 0 && performing(action, acts::Step::Fit, op.campaign) {
            op.tamper_stock -= 1;
            // Reported only when someone sees it (`case`).
            op.tamper = TamperState::Installing;
            // A replacement is a new visible clamp, not a new lab trace.
            // Resuming a half-fitted module never enters this branch.
            op.tamper_reported = false;
            op.panel_check_in = None;
        }
    }
    // A fight lasts only while he is free, on his feet and named.
    let mut fighting = fighting;
    if fighting
        && !(op.identified()
            && op.custody == OperativeCustody::Free
            && !in_medical
            && can_act
            && op.recovering <= 0.0)
        && stop_fighting(
            &mut commands,
            operative,
            owner.as_deref_mut(),
            locomotion.as_deref_mut(),
        )
    {
        fighting = false;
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

    if !can_act {
        // Down: they let go of the cartridge, and nothing progresses.
        if op.cartridge == CartridgeCustody::Operative {
            op.cartridge = CartridgeCustody::World;
            spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
        }
        return;
    }

    if op.identified() && body.0.total().as_f32() >= script.surrender_damage {
        surrender(
            &mut commands,
            script,
            op,
            operative,
            at,
            action,
            owner.as_deref_mut(),
            locomotion.as_deref_mut(),
        );
        return;
    }

    // Corrections can retract a quiet lab arrest before Security arrives.
    if op.evidence_named && !op.exposed && op.cartridge == CartridgeCustody::Locker {
        if let (Some(action), Some(locomotion)) = (action, locomotion.as_deref_mut()) {
            if action.key.action == UtilityActionId::SpyAct {
                crate::utility_ai::abandon_utility_action(
                    &mut commands,
                    operative,
                    action,
                    locomotion,
                );
            }
        }
        return;
    }

    // Witnessed illicit work exposes them. Tagging a crate or fetching kit
    // looks like ordinary work; clamping a panel, lifting a keycard, opening
    // the locker, or carrying or stashing the cartridge does not.
    let at_work = |step| performing(action, step, op.campaign);
    let illicit = op.cartridge == CartridgeCustody::Operative
        || at_work(acts::Step::Fit)
        || at_work(acts::Step::Open)
        || at_work(acts::Step::Lift);
    if !op.exposed && illicit {
        let seen = chemists.iter().any(|(_, chemist, chemist_body)| {
            !chemist_body.0.collapsed
                && chemist.translation.distance(at) <= script.witness_metres
                && in_player_view(chemist, at)
                && (chemist.translation.y - at.y).abs() < SAME_DECK_BAND + crate::crew::BODY_OFFSET
                && clear_line(chemist.translation, at, &solids)
        });
        if seen {
            op.exposed = true;
            let lines = &script.lines;
            let line = if at_work(acts::Step::Stash) {
                &lines.exposed_stashing
            } else if op.cartridge == CartridgeCustody::Operative {
                &lines.exposed_carrying
            } else if at_work(acts::Step::Lift) {
                &lines.exposed_lifting
            } else {
                &lines.exposed_at_work
            };
            radio.push(
                // The chemist saw it themselves; nobody radioed it in.
                RadioEntry::new(RadioChannel::Lab, op.cover(script).fill(line)).negative(),
            );
        }
    }

    // One smoke charge, thrown when someone closes in.
    if op.identified() && op.disruption_stock > 0 && !busy {
        let close = chemists.iter().any(|(_, chemist, chemist_body)| {
            !chemist_body.0.collapsed
                && chemist.translation.distance(at) <= script.disruption_trigger_metres
        });
        if close {
            // Committed the moment it leaves the hand: spent even if it misses
            // or the game is saved a frame later.
            op.disruption_stock -= 1;
            // Smoke with no chemistry in it: something to hide behind.
            crate::hazards::spawn_smoke(
                &mut commands,
                crate::hazards::SmokeKind::Obscurant,
                script.disruption_radius,
                Solution::unbounded(),
                None,
                at,
            );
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

    // Named and cornered: he turns on whoever closes in rather than walk on
    // with his back to them. Backing off far enough ends it.
    if op.identified() {
        let threat = chemists
            .iter()
            .filter(|(_, chemist, chemist_body)| {
                !chemist_body.0.collapsed
                    && chemist.translation.distance(at) <= FIGHT_METRES
                    && (chemist.translation.y - at.y).abs()
                        < SAME_DECK_BAND + crate::crew::BODY_OFFSET
                    && clear_line(chemist.translation, at, &solids)
            })
            .min_by(|a, b| {
                a.1.translation
                    .distance(at)
                    .total_cmp(&b.1.translation.distance(at))
            })
            .map(|(chemist, transform, _)| (chemist, transform.translation));
        match (threat, owner.as_deref_mut(), locomotion.as_deref_mut()) {
            (Some((chemist, chemist_at)), Some(owner), Some(locomotion)) => {
                let started = !fighting;
                if fight(
                    &mut commands,
                    operative,
                    at,
                    chemist,
                    chemist_at,
                    script.strike.reach,
                    fighting,
                    action,
                    owner,
                    locomotion,
                ) && started
                {
                    crate::speech::say(
                        &mut commands,
                        operative,
                        script.lines.cornered.clone(),
                        crate::speech::SpeechTone::Urgent,
                    );
                }
            }
            (None, owner, locomotion) if fighting => {
                stop_fighting(&mut commands, operative, owner, locomotion);
            }
            _ => {}
        }
    }

    // Changes of plan are the operative's own business; the station only
    // learns of them by seeing something (see `case`).
    op.replan(script);
    if op.phase == SpyPhase::LyingLow {
        // Drop only the old plot commitment. Ordinary cover work stays under
        // utility control, with its reservation cleanup handled centrally.
        if let (Some(action), Some(ControlOwner::UtilityAction), Some(locomotion)) =
            (action, owner.as_deref(), locomotion.as_deref_mut())
        {
            if action.key.action == UtilityActionId::SpyAct {
                crate::utility_ai::abandon_utility_action(
                    &mut commands,
                    operative,
                    action,
                    locomotion,
                );
            }
        }
        op.advance_lie_low(dt);
    }
    if op.phase == SpyPhase::TheftAttempt && op.tamper != TamperState::Armed {
        // No armed clamp to open it with: go back and fit one.
        op.phase = SpyPhase::InstallTamper;
    }

    op.talk_cooldown = (op.talk_cooldown - dt).max(0.0);

    // Nowhere left to send it: holding on only goes so long.
    if op.phase == SpyPhase::Stranded {
        op.stranded_for += dt;
        if op.stranded_for >= script.stranded_surrender_seconds {
            surrender(
                &mut commands,
                script,
                op,
                operative,
                at,
                action,
                owner.as_deref_mut(),
                locomotion.as_deref_mut(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Player interventions
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_spy_interactions(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<SpyState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    spots: Res<CrisisSpots>,
    chemists: Query<(Entity, &Chemist)>,
    chemist_bodies: Query<(&Transform, &Body), With<Chemist>>,
    solids: Query<(&Transform, &Solid)>,
    devices: Query<(&SpyDevice, &Transform)>,
    operatives: Query<
        (
            &Transform,
            &Body,
            Option<&Bloodstream>,
            Option<&ControlOwner>,
        ),
        With<SpyOperative>,
    >,
    residents: Query<
        (&crate::crew::CrewMember, &Transform),
        (With<StationResident>, Without<SpyOperative>),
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
                    op.tamper_reported = true;
                    radio.push(
                        RadioEntry::new(RadioChannel::Lab, "You cut the clamp loose. It's dead.")
                            .positive(),
                    );
                }
                SpyDevice::Crate(CrateState::Tagged | CrateState::Loaded)
                    if op.cartridge != CartridgeCustody::Extracted =>
                {
                    let found = search_crate(&mut commands, op, transform.translation);
                    radio.push(
                        RadioEntry::new(
                            RadioChannel::Lab,
                            if found {
                                "You pry the crate open. The assay cassette is packed in with the freight."
                            } else {
                                "You pry the crate open. Nothing in it but packing."
                            },
                        )
                        .positive(),
                    );
                }
                SpyDevice::Locker { .. } if op.cartridge == CartridgeCustody::Locker => {
                    // Only once someone has reason to: the tampering is what
                    // makes pulling a restricted sample defensible. A clamp on
                    // record still counts after the operative took it away.
                    if op.tamper == TamperState::None && !op.tampering_known() {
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

        // Talking to the mark once he has started on them: they mention it,
        // and are no use to him after.
        if let Ok((member, transform)) = residents.get(request.target) {
            if op.mark.as_ref() == Some(&member.name)
                && (op.rapport > 0 || op.mark_dosed)
                && !op.mark_lost
                && in_reach(transform.translation)
            {
                op.mark_lost = true;
                // On the log rather than a bubble: talking to a resident
                // already gets an ordinary reply, which would cover it.
                radio.push(
                    RadioEntry::new(RadioChannel::Lab, op.cover(script).fill(&script.mark.tells))
                        .speaker(&member.name),
                );
            }
            continue;
        }

        if let Ok((transform, body, blood, owner)) = operatives.get(request.target) {
            let down = helpless(body, blood, under_medical(owner));
            if !in_reach(transform.translation) || !op.securable(down) {
                continue;
            }
            let at = transform.translation;
            if op.cartridge == CartridgeCustody::Operative {
                op.cartridge = CartridgeCustody::World;
                spawn_cartridge(&mut commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
            }
            give_up_the_crate(&mut commands, script, op, &spots);
            op.custody = OperativeCustody::Secured;
            op.phase = SpyPhase::Resolved;
            op.work_left = None;
            custody::take_into_custody(
                &mut commands,
                request.target,
                body.0.collapsed,
                &op.cover(script).name,
            );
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
    mut operatives: Query<
        (
            Entity,
            &Body,
            Option<&Bloodstream>,
            Option<&InterventionGrounds>,
            Has<CommittedStrike>,
            Has<CarriesCartridge>,
            Option<&mut Interactable>,
            Option<&ControlOwner>,
        ),
        (With<SpyOperative>, Without<SpyDevice>),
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
    if op.freight != CrateState::None {
        want.push(SpyDevice::Crate(op.freight));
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
            SpyDevice::Crate(_) => SiteRole::Freight,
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
    let operative = operatives.single_mut().ok();
    if !op.operative_present() {
        if let Some((entity, ..)) = operative {
            commands.entity(entity).despawn();
        }
        return;
    }
    let Some((entity, body, blood, grounds, has_strike, carries, prompt, owner)) = operative else {
        spawn_operative(&mut commands, script, op);
        return;
    };

    let in_medical = under_medical(owner);
    let down = helpless(body, blood, in_medical);
    let wanted_grounds = match op.custody {
        OperativeCustody::Surrendered => Some(InterventionGrounds::Surrendered),
        _ if op.identified() && grounds != Some(&InterventionGrounds::ActivelyHostile) => {
            Some(InterventionGrounds::ExposedFleeing)
        }
        _ if grounds == Some(&InterventionGrounds::ExposedFleeing) && !op.identified() => None,
        _ => grounds.copied(),
    };
    let mut entity_commands = commands.entity(entity);
    if wanted_grounds.as_ref() != grounds {
        if let Some(wanted) = wanted_grounds {
            entity_commands.insert(wanted);
        } else {
            entity_commands.remove::<InterventionGrounds>();
        }
    }
    // No swing from a hospital bed, nor in the moment after getting out of one.
    let wants_strike = op.identified()
        && !(op.evidence_named && !op.exposed && op.cartridge == CartridgeCustody::Locker)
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
    // Named like any resident until there is cause to secure them: a crew
    // member nobody can point at would be a tell, and a sedative needs
    // something to aim at.
    let wanted_label = if op.securable(down) {
        SECURE_LABEL.to_string()
    } else {
        resident_label(op.cover(script))
    };
    match prompt {
        Some(mut prompt) if prompt.label != wanted_label => prompt.label = wanted_label,
        Some(_) => {}
        None => {
            entity_commands.insert(Interactable::new(wanted_label));
        }
    }
}

const SECURE_LABEL: &str = "Secure the operative";

/// The same "Name — Role" every station resident carries.
fn resident_label(cover: &CoverDef) -> String {
    format!("{} — {}", cover.name, cover.role)
}

/// Gives up where they stand: drops the cartridge, stops working for anyone,
/// says so. Off utility decisions for good: a surrendered operative waits to
/// be secured, they do not wander back to their cover job.
#[allow(clippy::too_many_arguments)]
fn surrender(
    commands: &mut Commands,
    script: &SpyScript,
    op: &mut SpyOperation,
    operative: Entity,
    at: Vec3,
    action: Option<&CurrentAction>,
    owner: Option<&mut ControlOwner>,
    locomotion: Option<&mut LocomotionOwner>,
) {
    op.custody = OperativeCustody::Surrendered;
    op.work_left = None;
    if op.cartridge == CartridgeCustody::Operative {
        op.cartridge = CartridgeCustody::World;
        spawn_cartridge(commands, op.campaign, Vec3::new(at.x, 0.1, at.z));
    }
    if let (Some(owner), Some(locomotion)) = (owner, locomotion) {
        if *owner == ControlOwner::ScriptedErrand {
            // Mid-fight, already ours: stop where he stands.
            commands
                .entity(operative)
                .remove::<(Fighting, crate::crew::Errand)>()
                .insert(CrewRoute::standing());
            *locomotion = LocomotionOwner::CrewRoute;
        } else if crate::utility_ai::interrupt_utility_action(
            commands,
            operative,
            action,
            owner,
            locomotion,
            ControlOwner::ScriptedErrand,
            LocomotionOwner::CrewRoute,
        )
        .is_ok()
        {
            commands.entity(operative).insert(CrewRoute::standing());
        }
    }
    crate::speech::say(
        commands,
        operative,
        script.lines.surrendered.clone(),
        crate::speech::SpeechTone::Wary,
    );
}

/// How long a discharged operative stands getting their bearings.
const RECOVERY_SECONDS: f32 = 6.0;

/// What the cover job lets him do between plot steps: the same kind of work
/// the station's own assistants do in that department, so he is busy, visible
/// and unremarkable. Never a department roster member, so no department's
/// saved standing changes shape because he arrived.
fn cover_profile(cover: &CoverDef) -> NpcJobProfile {
    let (domain, capabilities): (JobDomain, &[&str]) = match cover.role.as_str() {
        "Cargo" => (JobDomain::Cargo, &["cargo.operations"]),
        _ => (
            JobDomain::Engineering,
            &["engineering.inspect", "engineering.maintain"],
        ),
    };
    NpcJobProfile::new(
        domain,
        NarrativeTier::Support,
        capabilities.iter().map(|name| JobCapability::new(*name)),
    )
}

/// The operative's body: an ordinary utility resident in their cover role.
/// Medical treats them like anyone else when they go down (see
/// `crew::handle_crew_collapse`); custody stays with the operation throughout,
/// because treatment is not capture.
fn spawn_operative(commands: &mut Commands, script: &SpyScript, op: &SpyOperation) {
    let cover = op.cover(script);
    let def = CrewDef {
        name: cover.name.clone(),
        role: cover.role.clone(),
        color: cover.color,
    };
    let entity = crate::crew::spawn_crew_member(commands, &def, 0.0);
    let seed = crate::utility_ai::stable_text_key(&cover.name) ^ op.campaign.0;
    let mut control = UtilityControlBundle::new(UtilityAgent::new(seed, (seed % 500) as u16));
    let mut entity_commands = commands.entity(entity);
    entity_commands.remove::<CrewRoute>();
    if op.custody == OperativeCustody::Surrendered {
        // Still waiting to be secured after a reload: not back to work.
        control.control = ControlOwner::ScriptedErrand;
        control.locomotion = LocomotionOwner::CrewRoute;
        entity_commands.insert(CrewRoute::standing());
    }
    entity_commands.insert((
        SpyOperative,
        StationResident,
        control,
        cover_profile(cover),
        Interactable::new(resident_label(cover)),
    ));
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
struct SpyDeviceModel;

#[derive(Component)]
struct SpyDeviceDressed;

#[derive(Resource)]
struct SpyVisualAssets {
    locker: Handle<WorldAsset>,
    tamper: Handle<WorldAsset>,
    tamper_cut: Handle<WorldAsset>,
    crate_open: Handle<WorldAsset>,
    freight_crate: Handle<WorldAsset>,
    cartridge: Handle<WorldAsset>,
}

impl SpyVisualAssets {
    fn device(&self, device: SpyDevice) -> Handle<WorldAsset> {
        match device {
            SpyDevice::Locker { .. } => self.locker.clone(),
            SpyDevice::Tamper(TamperState::Cut) => self.tamper_cut.clone(),
            SpyDevice::Tamper(_) => self.tamper.clone(),
            SpyDevice::Crate(CrateState::Searched) => self.crate_open.clone(),
            SpyDevice::Crate(_) => self.freight_crate.clone(),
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
        tamper_cut: scene("spy_tamper_cut"),
        crate_open: scene("spy_crate_open"),
        // The station kit's own parcel, so it sits among the real freight.
        freight_crate: assets.load(
            GltfAssetLabel::Scene(0)
                .from_asset("3dassets/station_starter_kit/glb/decor_cargo_parcel.glb"),
        ),
        cartridge: scene("spy_assay_cartridge"),
    });
}

fn spy_emission(device: SpyDevice) -> LinearRgba {
    match device {
        SpyDevice::Tamper(TamperState::Installing | TamperState::Armed) => {
            LinearRgba::rgb(0.8, 0.24, 0.02)
        }
        _ => LinearRgba::BLACK,
    }
}

fn spy_indicator(device: SpyDevice) -> Transform {
    // GLBs face +Z. Mount lights in the lens/slot instead of behind the shell.
    match device {
        SpyDevice::Tamper(_) => {
            Transform::from_xyz(0.0, 0.028, 0.065).with_scale(Vec3::new(0.42, 0.65, 0.4))
        }
        SpyDevice::Locker { .. } => {
            Transform::from_xyz(0.0, 0.28, 0.278).with_scale(Vec3::new(1.8, 0.5, 0.3))
        }
        SpyDevice::Crate(_) => {
            Transform::from_xyz(0.0, 0.015, 0.235).with_scale(Vec3::new(0.8, 0.45, 0.3))
        }
    }
}

fn dress_spy_devices(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Option<Res<SpyVisualAssets>>,
    added: Query<(Entity, &SpyDevice), Without<SpyDeviceDressed>>,
    changed: Query<(&SpyDevice, &Children), Changed<SpyDevice>>,
    visuals: Query<&SpyDeviceVisual>,
    mut models: Query<&mut WorldAssetRoot, With<SpyDeviceModel>>,
) {
    let Some(assets) = assets else { return };
    for (entity, device) in &added {
        commands.entity(entity).insert(SpyDeviceDressed);
        commands.spawn((
            Name::new("Spy device model"),
            SpyDeviceModel,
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
            emissive: spy_emission(*device),
            perceptual_roughness: 0.6,
            ..default()
        });
        commands.spawn((
            SpyDeviceVisual(material.clone()),
            Mesh3d(meshes.add(Cuboid::from_size(Vec3::new(0.07, 0.04, 0.03)))),
            MeshMaterial3d(material),
            spy_indicator(*device),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
    for (device, children) in &changed {
        for child in children.iter() {
            if let Ok(mut model) = models.get_mut(child) {
                let wanted = assets.device(*device);
                if model.0 != wanted {
                    model.0 = wanted;
                }
            }
            if let Ok(visual) = visuals.get(child) {
                if let Some(mut material) = materials.get_mut(&visual.0) {
                    material.base_color = device.color();
                    material.emissive = spy_emission(*device);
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

mod acts;
mod case;
pub(crate) mod custody;
mod dose;
mod support;

#[cfg(debug_assertions)]
pub(crate) mod visual_review;

pub use case::SpyLead;
pub(crate) use case::lead as public_lead;

#[cfg(test)]
mod tests;

fn animate_carried_cartridges(
    children: Query<&Children>,
    nodes: Query<(&Transform, Option<&Name>, Option<&ChildOf>), Without<CarriedCartridgeVisual>>,
    mut visuals: Query<(&ChildOf, &mut Transform), With<CarriedCartridgeVisual>>,
) {
    for (parent, mut at) in &mut visuals {
        if let Some(hand) =
            crate::character_animation::actor_socket(parent.parent(), "hand.R", &children, &nodes)
        {
            at.translation = hand.translation + hand.rotation * Vec3::new(0.0, 0.03, 0.04);
            at.rotation = hand.rotation;
        }
    }
}
