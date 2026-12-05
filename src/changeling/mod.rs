//! The Changeling: a borrowed face, a real victim, a warned reveal and a
//! finite biological finish. Presentation and simulation slice of
//! `docs/antagonist-expansion-plan.md` section 8 (packets P7-P8), patched
//! after the second playtest (2026-10-02).
//!
//! Runs only for a campaign whose [`crate::arc::ArcLifecycle`] is `Module`,
//! which today means the debug antagonist test save.
//!
//! **Scope, by the plan's own reductions.** The impostor is a visitor under a
//! cover identity ("Courier Brandt"), not a copy of a resident, so no social
//! surface has to learn two names for one person. Its `CrewMember` name is its
//! own and never changes. A witnessed transformation and a physical tissue
//! scrap stand in for a DNA assay.
//!
//! **The loop.** It has fed, once, when the arc opens: a real resident is down
//! in the west maintenance hall with a scrap of skin beside them, and nobody
//! knows ([`take_victim`]). Their department notices they are missing and
//! says so. Whoever finds them reports it the ordinary way and Medical treats
//! them like anyone else; awake, they say who did it. The courier waits at
//! Service, then makes for the Receiving dock and works the hatch where anyone
//! can see and hear it; finishing is the loss. Confronting it with evidence,
//! or catching it at the hatch, makes it change in the open (a warning, never
//! damage) and fight with a committed strike. While anyone is fighting it, the
//! hatch waits. Put down after that, its tissue is exposed: chill it (anything
//! that chills), tear it open with blows while it is stiff, and seal it in the
//! containment case. Left alone, the tissue knits it back up, once. Security
//! answers a revealed organism and can finish it too, on a roll of the dice
//! ([`support`]).
//!
//! **Fairness.** Down or drugged before its reveal, the courier is an
//! ordinary casualty: Medical takes it like anyone else and nothing on it
//! gives the species away. Its prompt never changes with what it is, and it
//! never barks: the module owns everything it says.
//!
//! **Private versus public.** [`ChangelingState`] is host-only and saved in
//! `progress.ron`. Peers see [`ChangelingForm`] on the actor, the
//! [`ChangelingTissue`] knot, the [`TissueScrap`] and the [`ContainmentCase`].
//! [`sync_world`] rebuilds all of them from the saved operation, and
//! [`take_victim`] puts the victim back where they were left.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, DamageKind, ReagentEffect, StatusKind, Units};
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{ApplyHeldRequested, Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::combat::{CommittedStrike, InterventionGrounds};
use crate::containers::{item_in_hand, CarrySlot, Container, ContainerKind, InventorySlot};
use crate::crew::{
    CrewCollapseReported, CrewDef, CrewMember, CrewRoute, Errand, ErrandGoal, StationResident,
    UnannouncedCasualty,
};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::spy::{OperativeDef, StrikeDef};
use crate::threat;
use crate::utility_ai::reports::CasualtyReported;
use crate::utility_ai::{ControlOwner, Discharged, ReturnedOnDischarge, UtilityAgent};
use crate::AppState;

pub mod support;

pub struct ChangelingPlugin;

impl Plugin for ChangelingPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(threat::ScriptPlugin::<ChangelingScript>::new(
            "data/station.changeling.ron",
            "changeling.ron",
        ))
        .init_resource::<ChangelingState>()
        .add_message::<TissueHit>()
        .add_systems(OnEnter(AppState::Playing), presentation::load)
        .add_systems(
            Update,
            (
                (
                    handle_interactions,
                    apply_chemistry,
                    receive_strikes,
                    take_victim,
                    chemist_finds_victim,
                    drive_operation,
                    sync_world,
                    admit_to_medical,
                )
                    .chain()
                    .before(crate::utility_ai::UtilityAiSet::BuildContext)
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>)
                    .run_if(changeling_active),
                // Outside the active gate: the arc is already over when this
                // has work to do.
                clear_resolved
                    .run_if(is_authority)
                    .run_if(resource_exists::<MapReady>),
            )
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
        app.add_systems(
            Update,
            presentation::dress
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_or_trailer_session),
        );
        app.add_systems(
            PostUpdate,
            presentation::animate
                .after(bevy::app::AnimationSystems)
                .after(crate::character_animation::CharacterPoseApplied)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_or_trailer_session),
        );
        #[cfg(debug_assertions)]
        presentation::review::register(app);
        support::register(app);
    }
}

/// This save drew the replacement Changeling and its arc is still open.
fn changeling_active(campaign: Option<Res<Campaign>>) -> bool {
    campaign.is_some_and(|campaign| {
        campaign
            .module_arc(AntagId::Changeling)
            .is_some_and(|arc| arc.outcome.is_none())
    })
}

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

#[derive(Asset, TypePath, Deserialize, Clone, Debug)]
pub struct ChangelingScript {
    pub impostor: OperativeDef,
    /// Departments the resident it fed on is drawn from.
    pub victim_roles: Vec<String>,
    pub sites: Vec<SiteDef>,
    pub begin_after_seconds: f32,
    pub escape_after_seconds: f32,
    pub escape_work_seconds: f32,
    pub reveal_seconds: f32,
    pub strike: StrikeDef,
    pub witness_metres: f32,
    pub victim_brute: i32,
    pub victim_toxin: i32,
    pub regen_seconds: f32,
    pub suppression_seconds: f32,
    pub chill_units: f32,
    pub rupture_strikes: u8,
    pub starter_ice_units: i32,
    /// What the victim's department says while nobody knows where they are.
    pub missing: Vec<MissingLine>,
    pub security: support::SecurityDef,
    pub lines: Lines,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteRole {
    Cover,
    Victim,
    Departure,
    Case,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SiteDef {
    pub role: SiteRole,
    pub spot: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct MissingLine {
    /// Seconds after the victim was left.
    pub after: f32,
    pub line: String,
    #[serde(default)]
    pub localized: bool,
}

/// `{victim}` is the resident it fed on and `{where}` the room they were left
/// in, wherever either appears.
#[derive(Deserialize, Clone, Debug)]
pub struct Lines {
    pub victim_account: String,
    /// Whoever finds the victim, on the radio.
    pub victim_found: String,
    pub cover_chat: String,
    /// Its prompt once changed: what the crosshair names when you aim at it.
    pub revealed_label: String,
    /// Narration from here down: the Lab annunciator, never the courier.
    pub confronted: String,
    /// Down after the reveal, its tissue exposed.
    pub exposed: String,
    /// Standing, and worn half way down.
    pub flagging: String,
    /// The exposed tissue is about to knit it back up.
    pub knitting: String,
    pub regenerated: String,
    /// `{where}` is the room the hatch is heard in.
    pub escape_heard: String,
    pub escape_half: String,
    pub escape_final: String,
    /// `{where}` is the room it was seen leaving.
    pub departure_seen: String,
    /// Heard through a wall, not seen: the feed, then the victim knocking.
    /// `{where}` is where the sound came from.
    pub heard_feed: String,
    pub heard_knock: String,
    pub contained: String,
    pub escaped: String,
    pub scrap: String,
    /// The board's case line, one per thing the station has found out.
    pub lead_missing: String,
    pub lead_found: String,
    pub lead_attack: String,
    pub lead_named: String,
    pub lead_departed: String,
    pub lead_hatch: String,
    pub lead_revealed: String,
}

impl Lines {
    /// What the board says, from what the station has actually found out.
    fn lead(&self, op: &Operation, script: &ChangelingScript, victim: &str, victim_room: &str) -> Option<String> {
        let line = if op.resolved() {
            return None;
        } else if op.revealed {
            &self.lead_revealed
        } else if op.escape_warned {
            &self.lead_hatch
        } else if op.departure_seen {
            &self.lead_departed
        } else if op.victim != VictimState::Down {
            &self.lead_named
        } else if op.evidence {
            &self.lead_attack
        } else if op.victim_found {
            &self.lead_found
        } else if op.localized_report(script) {
            return Some(format!("{victim} was last seen {victim_room}."));
        } else if op.missing_said > 0 {
            &self.lead_missing
        } else {
            return None;
        };
        Some(fill(line, victim, victim_room))
    }
}

fn fill(line: &str, victim: &str, place: &str) -> String {
    line.replace("{victim}", victim).replace("{where}", place)
}

impl ChangelingScript {
    pub(crate) fn site(&self, spots: &CrisisSpots, role: SiteRole) -> Option<Vec3> {
        let def = self.sites.iter().find(|site| site.role == role)?;
        spots.get(&def.spot).map(|transform| transform.translation)
    }

    fn strike(&self) -> CommittedStrike {
        let s = self.strike;
        CommittedStrike::new(s.brute, s.reach, s.warning, s.recovery, s.every)
    }
}

pub(crate) type Script = threat::Authored<ChangelingScript>;

// ---------------------------------------------------------------------------
// Private, persisted state
// ---------------------------------------------------------------------------

/// The live organism, if this save has one. Host-only: never replicated.
#[derive(Resource, Default, Clone, Debug)]
pub struct ChangelingState(pub Option<Operation>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Not on the station yet.
    Arriving,
    /// Waiting at Service under its cover.
    Cover,
    /// Making for the dock and working its hatch.
    Escaping,
    Contained,
    Escaped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VictimState {
    /// Down, where they were left or in Medical's hands.
    Down,
    /// Awake, and has said what happened.
    Recovered,
    /// Old saves only: the synthetic victim who walked off.
    Gone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Operation {
    pub campaign: CampaignId,
    pub phase: Phase,
    /// Seconds until the current phase moves on by itself.
    pub clock: f32,
    /// Remaining hatch work. Kept through interruption; never reset.
    pub work_left: f32,
    /// Seconds of visible transformation still to play before it can strike.
    pub reveal_left: Option<f32>,
    /// Publicly revealed. Never reset.
    pub revealed: bool,
    /// The station has a lead: the victim's account or the scrap, seen.
    pub evidence: bool,
    pub escape_warned: bool,
    /// Regenerations it still has. One.
    pub regen_allowance: u8,
    /// Seconds until exposed tissue knits it back up.
    pub regen_left: Option<f32>,
    /// Seconds the tissue stays stiff with cold.
    pub suppressed_left: f32,
    /// Blows landed on stiff tissue. Durable.
    pub rupture: u8,
    pub victim: VictimState,
    /// The victim's injuries, kept so a reload can leave them as they were.
    #[serde(default)]
    pub victim_damage: Damage,
    /// The resident it fed on, by name: the same person all operation.
    #[serde(default)]
    pub victim_name: Option<String>,
    /// Somebody found the victim: a report, a fall someone saw, or treatment.
    #[serde(default)]
    pub victim_found: bool,
    /// Seconds the victim has been missing, and how many of their
    /// department's lines have been said.
    #[serde(default)]
    pub missing_for: f32,
    #[serde(default)]
    pub missing_said: u8,
    pub impostor_at: Option<[f32; 3]>,
    #[serde(default)]
    pub impostor_damage: Damage,
    /// The case and the ice were set out, once.
    pub kit_placed: bool,
    /// A crew member saw the courier leave its post.
    #[serde(default)]
    pub departure_seen: bool,
    /// Later hatch warnings already given: halfway, then nearly through.
    #[serde(default)]
    pub hatch_warnings: u8,
    /// Narration already given for this fall: down, then about to knit.
    #[serde(default)]
    pub exposed_said: bool,
    #[serde(default)]
    pub knitting_said: bool,
    /// Narration already given for this standing: worn half way down.
    #[serde(default)]
    pub flagging_said: bool,
    #[serde(default)]
    pub security: support::SecurityRecord,
    /// The struggle when it fed has been heard (or played to nobody). Once.
    #[serde(default)]
    pub feed_sounded: bool,
    /// Somebody on the crew said they heard something through the walls.
    #[serde(default)]
    pub heard_reported: bool,
    /// Sound clocks: thumps of the feed still to play and when, the next
    /// knock, the next creak of the borrowed body. A reload restarts them.
    #[serde(skip)]
    pub sounds: SoundClocks,
    /// For the playtest log; rebuilt every frame, never saved.
    #[serde(skip)]
    pub watch: Watch,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundClocks {
    feed_thumps: u8,
    feed_next: f32,
    knock_next: f32,
    settle_next: f32,
}

/// What the playtest log reports about the bodies, refreshed every frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Watch {
    pub impostor_room: String,
    pub impostor_state: &'static str,
    pub victim_room: String,
    /// Someone is fighting it at the hatch, so the work waits.
    pub engaged: bool,
}

impl Operation {
    pub(crate) fn localized_report(&self, script: &ChangelingScript) -> bool {
        script.missing.iter().take(usize::from(self.missing_said)).any(|report| report.localized)
    }

    fn new(campaign: CampaignId, script: &ChangelingScript) -> Self {
        Self {
            campaign,
            phase: Phase::Arriving,
            clock: script.begin_after_seconds,
            work_left: script.escape_work_seconds,
            reveal_left: None,
            revealed: false,
            evidence: false,
            escape_warned: false,
            regen_allowance: 1,
            regen_left: None,
            suppressed_left: 0.0,
            rupture: 0,
            victim: VictimState::Down,
            victim_damage: {
                let mut left = chem_sim::Vitals::default();
                left.apply(Damage::of(
                    DamageKind::Brute,
                    Units::whole(script.victim_brute),
                ));
                left.apply(Damage::of(
                    DamageKind::Toxin,
                    Units::whole(script.victim_toxin),
                ));
                left.damage
            },
            victim_name: None,
            victim_found: false,
            missing_for: 0.0,
            missing_said: 0,
            impostor_at: None,
            impostor_damage: Damage::default(),
            kit_placed: false,
            departure_seen: false,
            hatch_warnings: 0,
            exposed_said: false,
            knitting_said: false,
            flagging_said: false,
            security: support::SecurityRecord::default(),
            feed_sounded: false,
            heard_reported: false,
            sounds: SoundClocks::default(),
            watch: Watch::default(),
        }
    }

    fn resolved(&self) -> bool {
        matches!(self.phase, Phase::Contained | Phase::Escaped)
    }

    fn impostor_present(&self) -> bool {
        matches!(self.phase, Phase::Cover | Phase::Escaping)
    }

    fn ruptured(&self, script: &ChangelingScript) -> bool {
        self.rupture >= script.rupture_strikes
    }

    fn tissue(&self, script: &ChangelingScript) -> TissueState {
        if self.ruptured(script) {
            TissueState::Ruptured
        } else if self.suppressed_left > 0.0 {
            TissueState::Stiff
        } else {
            TissueState::Live
        }
    }

    /// A dose of chill landed on the exposed tissue.
    fn chill(&mut self, script: &ChangelingScript) -> bool {
        if self.ruptured(script) {
            return false;
        }
        self.suppressed_left = script.suppression_seconds;
        true
    }

    /// A validated blow landed on the exposed tissue. Only stiff tissue tears.
    fn strike(&mut self, script: &ChangelingScript) -> bool {
        if self.suppressed_left <= 0.0 || self.ruptured(script) {
            return false;
        }
        self.rupture += 1;
        true
    }

    /// Down after the reveal: counts the tissue's suppression down, and says
    /// whether the organism knits itself back up this tick.
    fn tick_exposed(&mut self, script: &ChangelingScript, dt: f32) -> bool {
        self.suppressed_left = (self.suppressed_left - dt).max(0.0);
        if self.ruptured(script) || self.regen_allowance == 0 {
            self.regen_left = None;
            return false;
        }
        let left = self.regen_left.get_or_insert(script.regen_seconds);
        // Cold holds it: the clock only runs while the tissue is live.
        if self.suppressed_left <= 0.0 {
            *left -= dt;
        }
        if *left > 0.0 {
            return false;
        }
        self.regen_allowance -= 1;
        self.regen_left = None;
        true
    }
}

// ---------------------------------------------------------------------------
// Public projection
// ---------------------------------------------------------------------------

/// On the actor: what anyone looking at it can see.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangelingForm {
    /// Changing right now: a warning, before it can strike.
    pub changing: bool,
    /// Changed. Public for good.
    pub revealed: bool,
    /// Rearing back for a blow that has not landed yet.
    pub winding: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TissueState {
    Live,
    Stiff,
    Ruptured,
}

/// The exposed knot at a downed, revealed organism's chest. A separate object
/// target: no `Body`, no Medical, no assault.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangelingTissue {
    pub campaign: u64,
    pub state: TissueState,
    pub rupture: u8,
}

impl ChangelingTissue {
    fn label(self) -> &'static str {
        match self.state {
            TissueState::Live => "A clenched knot of tissue, pulsing",
            TissueState::Stiff if self.rupture > 0 => "Tissue knot, stiff with cold and split",
            TissueState::Stiff => "Tissue knot, stiff with cold",
            TissueState::Ruptured => "Tissue knot, torn open",
        }
    }
}

/// The scrap of skin left beside the victim.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TissueScrap;

/// The board's case line, carried on the scrap: only what the station has
/// found out, in its own words. `None` posts nothing.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangelingLead(pub Option<String>);

/// The insulated case the tissue is sealed in. A pickable item: carried to
/// wherever the organism went down.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainmentCase {
    pub campaign: u64,
}

/// Host-only markers.
#[derive(Component)]
pub struct Impostor;

/// On the resident it fed on, for as long as the operation tracks them. A
/// marker only: they stay a resident throughout.
#[derive(Component)]
pub struct Victim;

/// Sent only by the melee validator, after hand, reach, occlusion, capacity
/// and cooldown have passed.
#[derive(Message, Clone, Copy, Debug)]
pub struct TissueHit {
    pub target: Entity,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const ARRIVE_METRES: f32 = 1.3;
const SAME_DECK_BAND: f32 = 1.2 + crate::crew::BODY_OFFSET;
/// Receiving's last warning comes with this much hatch work left.
const FINAL_HATCH_WARNING_SECONDS: f32 = 20.0;
/// The exposed knot warns this long before it knits the organism back up.
const KNIT_WARNING_SECONDS: f32 = 8.0;
/// Damage at which a standing, revealed organism visibly flags.
const FLAGGING_DAMAGE: i32 = 50;
/// One visible push and bang at the hatch this often at the start; at the end,
/// this share of it, so the banging quickens toward the loss.
const HATCH_BEAT_SECONDS: f32 = 1.6;
const HATCH_BEAT_FASTEST: f32 = 0.35;
/// How far through the walls the crew hear the feed and the knocking.
const HEAR_METRES: f32 = 12.0;
/// The feed: this many thumps, this far apart.
const FEED_THUMPS: u8 = 3;
const FEED_GAP_SECONDS: f32 = 0.7;
/// The victim's knocking: the gap starts here and widens as they fade, and
/// past `KNOCK_FAINT_AFTER` seconds missing it is fainter.
/// ponytail: flat constants; tune from a playtest.
const KNOCK_FIRST_GAP: f32 = 20.0;
const KNOCK_GAP_GROWTH: f32 = 0.15;
const KNOCK_FAINT_AFTER: f32 = 240.0;
/// How often the borrowed body creaks at its post, seconds.
const SETTLE_GAP: (f32, f32) = (30.0, 60.0);

fn at_site(from: Vec3, site: Vec3) -> bool {
    Vec2::new(from.x - site.x, from.z - site.z).length() <= ARRIVE_METRES
        && (from.y - site.y).abs() < SAME_DECK_BAND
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

fn able(body: &Body, blood: Option<&Bloodstream>) -> bool {
    !body.0.collapsed
        && !blood.is_some_and(|blood| {
            blood.0.incapacitated() || blood.0.status(StatusKind::Sedated).intensity > 0.0
        })
}

/// What the Lab annunciator says about something happening in the open.
fn narration(line: &str) -> RadioEntry {
    RadioEntry::new(RadioChannel::Lab, line.to_string()).negative()
}

/// Chilling reagent in a dose, weighted by purity: anything whose effects
/// include `Chilled`, so ice and cryostylane both count and no single
/// reagent name is a password.
fn chill_in(dose: &chem_sim::Solution, db: &ChemDb) -> f32 {
    dose.iter()
        .filter(|(id, _)| {
            db.reagents.get(*id).effects.iter().any(|effect| {
                matches!(
                    effect,
                    ReagentEffect::Status {
                        kind: StatusKind::Chilled,
                        ..
                    }
                )
            })
        })
        .map(|(id, units)| units.as_f32() * dose.purity_of(id))
        .sum()
}

fn finish(
    campaign: &mut Campaign,
    arc: Option<&crate::arc::ArcScript>,
    id: CampaignId,
    outcome: ArcOutcome,
    line: &str,
    radio: &mut RadioLog,
) {
    if let (Some(arc), Some(changeling)) = (arc, campaign.active_by_id_mut(id)) {
        crate::arc::finish_with_line(arc, changeling, outcome, radio, Some(line));
    }
}

// ---------------------------------------------------------------------------
// Player interactions
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn handle_interactions(
    mut commands: Commands,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    mut state: ResMut<ChangelingState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    chemists: Query<(Entity, &Chemist)>,
    bodies: Query<(&Transform, &Body), With<Chemist>>,
    solids: Query<(&Transform, &Solid)>,
    targets: Query<&Transform>,
    scraps: Query<(), With<TissueScrap>>,
    tissue: Query<(), With<ChangelingTissue>>,
    impostors: Query<(&Body, Option<&Bloodstream>), With<Impostor>>,
    inventory: Query<(Entity, &InventorySlot)>,
    cases: Query<(), With<ContainmentCase>>,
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
        let (Ok((from, body)), Ok(at)) = (bodies.get(player), targets.get(request.target)) else {
            continue;
        };
        let (from, at) = (from.translation, at.translation);
        if body.0.collapsed
            || !crate::interaction::authority_target_in_reach(from, at, crate::interaction::REACH)
            || !clear_line(from, at, &solids)
        {
            continue;
        }

        if scraps.contains(request.target) {
            op.evidence = true;
            radio.push(RadioEntry::new(RadioChannel::Lab, script.lines.scrap.clone()).silent());
            continue;
        }

        if let Ok((impostor_body, blood)) = impostors.get(request.target) {
            // Same prompt and the same patience whatever it is: only what the
            // station already knows changes the answer.
            if op.revealed || op.reveal_left.is_some() || !able(impostor_body, blood) {
                continue;
            }
            if op.evidence {
                op.reveal_left = Some(script.reveal_seconds);
                radio.push(narration(&script.lines.confronted).urgent());
            } else {
                crate::speech::say(
                    &mut commands,
                    request.target,
                    script.lines.cover_chat.clone(),
                    crate::speech::SpeechTone::Neutral,
                );
            }
            continue;
        }

        if tissue.contains(request.target) && op.ruptured(script) && !op.resolved() {
            let case = inventory.iter().find(|(item, slot)| {
                slot.owner == player
                    && matches!(slot.slot, CarrySlot::Hand(_))
                    && cases.contains(*item)
            });
            let Some((case, _)) = case else {
                radio.push(
                    RadioEntry::new(
                        RadioChannel::Lab,
                        "Torn open and still twitching. It needs sealing in something insulated.",
                    )
                    .silent(),
                );
                continue;
            };
            // One organism, one case: the occupied case leaves with it.
            op.phase = Phase::Contained;
            commands.entity(case).despawn();
            finish(
                &mut campaign,
                arc.as_deref().map(|a| &a.0),
                op.campaign,
                ArcOutcome::StoppedDirectly,
                &script.lines.contained,
                &mut radio,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_chemistry(
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    script: Option<Res<Script>>,
    db: Option<Res<ChemDb>>,
    mut state: ResMut<ChangelingState>,
    chemists: Query<(Entity, &Chemist)>,
    actors: Query<(&Transform, &Body)>,
    tissue: Query<&Transform, With<ChangelingTissue>>,
    solids: Query<(&Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    mut containers: Query<&mut Container>,
    mut radio: ResMut<RadioLog>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let (Some(script), Some(db), Some(op)) = (script, db, state.0.as_mut()) else {
        requests.clear();
        return;
    };
    let script = &script.0;
    for request in requests.read() {
        let Some(target) = request.target else {
            continue;
        };
        let Ok(at) = tissue.get(target) else {
            continue;
        };
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Ok((actor, body)) = actors.get(player) else {
            continue;
        };
        if body.0.collapsed && request.spray_payload.is_none() {
            continue;
        }
        let Some(item) = request
            .spray_payload
            .or_else(|| item_in_hand(player, request.hand, &inventory))
        else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(item) else {
            continue;
        };
        let kind = container.kind;
        let impact = request.spray_payload.is_some();
        if kind.is_spray() && !impact {
            continue;
        }
        if !matches!(
            kind,
            ContainerKind::Beaker
                | ContainerKind::LargeBeaker
                | ContainerKind::Bottle
                | ContainerKind::SprayBottle
        ) && !kind.is_spray()
        {
            continue;
        }
        let (from, to) = (actor.translation, at.translation);
        if !impact
            && (!crate::interaction::authority_target_in_reach(from, to, kind.reach())
                || !clear_line(from, to, &solids))
        {
            continue;
        }
        let (dose, _) = container.mutate(&db, |solution| solution.split(kind.application_dose()));
        if dose.is_empty() {
            continue;
        }
        let line = if chill_in(&dose, &db) >= script.chill_units && op.chill(script) {
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::TissueCrack, at.translation));
            }
            "The seam stiffens and goes grey with cold."
        } else {
            if let Some(sounds) = &mut sounds {
                sounds.write(EmitWorldSfx::new(Sfx::Splash, at.translation));
            }
            "It twitches away from the splash and keeps pulsing."
        };
        radio.push(RadioEntry::new(RadioChannel::Lab, line).silent());
    }
}

fn receive_strikes(
    mut hits: MessageReader<TissueHit>,
    script: Option<Res<Script>>,
    mut state: ResMut<ChangelingState>,
    tissue: Query<(&ChangelingTissue, Option<&Transform>)>,
    mut radio: ResMut<RadioLog>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        hits.clear();
        return;
    };
    for hit in hits.read() {
        if tissue
            .get(hit.target)
            .is_ok_and(|(knot, _)| knot.campaign != op.campaign.0)
        {
            continue;
        }
        let (line, sound) = if op.strike(&script.0) {
            if op.ruptured(&script.0) {
                ("The stiff knot splits wide open.", Sfx::TissueBurst)
            } else {
                ("It cracks under the blow.", Sfx::TissueCrack)
            }
        } else if op.ruptured(&script.0) {
            continue;
        } else {
            ("The knot flexes and throws off the blow.", Sfx::TissueHit)
        };
        if let (Some(sounds), Ok((_, Some(at)))) = (&mut sounds, tissue.get(hit.target)) {
            sounds.write(EmitWorldSfx::new(sound, at.translation));
        }
        radio.push(RadioEntry::new(RadioChannel::Lab, line).silent());
    }
}

// ---------------------------------------------------------------------------
// The victim
// ---------------------------------------------------------------------------

/// Residents it could have fed on: on their feet and at their own work.
#[allow(clippy::type_complexity)]
type Residents<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static mut Transform,
        &'static mut Body,
        Option<&'static Bloodstream>,
        &'static ControlOwner,
        Has<crate::social::NpcCommitment>,
        Has<CrewCollapseReported>,
    ),
    (
        With<StationResident>,
        With<UtilityAgent>,
        Without<Chemist>,
        Without<Solid>,
        Without<Impostor>,
        Without<Victim>,
    ),
>;

/// Leaves the resident it fed on down at the victim site, out of sight: when
/// the arc opens, and again after a reload (bodies are not saved, the damage
/// is). The same person all operation, picked once and saved by name. Never
/// in front of a chemist: they wait until nobody is looking.
///
/// From there everything is the ordinary path. A resident who falls where
/// nobody sees is a casualty nobody knows about (`crew::UnannouncedCasualty`)
/// until someone walks past, and Medical answers only once it is reported.
#[allow(clippy::too_many_arguments)]
fn take_victim(
    mut commands: Commands,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    mut state: ResMut<ChangelingState>,
    taken: Query<(), With<Victim>>,
    chemists: Query<&Transform, With<Chemist>>,
    solids: Query<(&Transform, &Solid)>,
    mut residents: Residents,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let script = &script.0;
    if op.resolved() || op.victim != VictimState::Down || !taken.is_empty() {
        return;
    }
    let Some(site) = script.site(&spots, SiteRole::Victim) else {
        return;
    };
    let free = |owner: &ControlOwner, committed: bool, hurt: bool| {
        *owner == ControlOwner::UtilityAction && !committed && !hurt
    };
    if op.victim_name.is_none() {
        let mut pool: Vec<&str> = residents
            .iter()
            .filter(|(_, member, _, body, blood, owner, committed, hurt)| {
                script.victim_roles.contains(&member.role)
                    && able(body, *blood)
                    && free(owner, *committed, *hurt)
            })
            .map(|(_, member, ..)| member.name.as_str())
            .collect();
        pool.sort_unstable();
        pool.dedup();
        if pool.is_empty() {
            return;
        }
        op.victim_name = Some(pool[op.campaign.0 as usize % pool.len()].to_string());
    }
    let Some(name) = op.victim_name.as_deref() else {
        return;
    };
    let Some((entity, _, mut transform, mut body, _, owner, committed, hurt)) = residents
        .iter_mut()
        .find(|(_, member, ..)| member.name == name)
    else {
        return;
    };
    let watched = chemists.iter().any(|chemist| {
        chemist.translation.distance(transform.translation) <= crate::arc::discovery::SIGHT_METRES
            && clear_line(chemist.translation, transform.translation, &solids)
    });
    if watched || !free(owner, committed, hurt) {
        return;
    }
    transform.translation = Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z);
    *body = Body::default();
    body.0.apply(op.victim_damage);
    commands.entity(entity).insert(Victim);
}

/// A chemist who comes across the victim calls it in, the same as a crew
/// member who finds them: the radio says so, the casualty is no longer
/// unknown (the same `CasualtyReported` a crew report files), and Medical,
/// having heard it, knows where to go.
#[allow(clippy::too_many_arguments)]
fn chemist_finds_victim(
    time: Res<Time>,
    script: Option<Res<Script>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<ChangelingState>,
    mut radio: ResMut<RadioLog>,
    mut reported: MessageWriter<CasualtyReported>,
    victims: Query<(Entity, &Transform, &Body, Option<&Bloodstream>, &CrewMember), With<Victim>>,
    chemists: Query<(Entity, &Transform, &Body, Option<&Bloodstream>), With<Chemist>>,
    solids: Query<(&Transform, &Solid)>,
    mut medics: Query<(&CrewMember, &mut crate::utility_ai::NpcMemory), Without<Victim>>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        return;
    };
    let script = &script.0;
    if op.resolved() || op.victim != VictimState::Down || op.victim_found {
        return;
    }
    let Ok((victim, at, body, blood, member)) = victims.single() else {
        return;
    };
    // Already up: `drive_operation` hears it from them.
    if able(body, blood) {
        return;
    }
    let at = at.translation;
    let finder = chemists.iter().find(|(_, chemist, body, blood)| {
        able(body, *blood)
            && chemist.translation.distance(at) <= crate::arc::discovery::SIGHT_METRES
            && (chemist.translation.y - at.y).abs() < SAME_DECK_BAND
            && clear_line(chemist.translation, at, &solids)
    });
    let Some((chemist, ..)) = finder else {
        return;
    };
    op.victim_found = true;
    let left_in = crate::arc::discovery::where_seen(areas.as_deref(), at);
    radio.push(
        RadioEntry::new(
            RadioChannel::Medical,
            fill(&script.lines.victim_found, &member.name, &left_in),
        )
        .speaker("Chemistry")
        .negative(),
    );
    reported.write(CasualtyReported {
        reporter: chemist,
        subject: victim,
        at,
        confidence: 1.0,
    });
    let now = time.elapsed_secs();
    for (medic, mut memory) in &mut medics {
        if medic.role != "Medical" {
            continue;
        }
        memory.remember(crate::utility_ai::MemoryFact {
            kind: crate::utility_ai::StimulusKind::Casualty,
            subject: Some(victim),
            actor: None,
            at,
            room_key: None,
            modality: crate::utility_ai::Modality::Heard,
            source: Some(chemist),
            confidence: 1.0,
            learned_at: now,
        });
    }
}

// ---------------------------------------------------------------------------
// The organism
// ---------------------------------------------------------------------------

type ImpostorQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static mut Body,
        Option<&'static mut Bloodstream>,
        Has<Errand>,
        Option<&'static CommittedStrike>,
        Has<ReturnedOnDischarge>,
        Has<Discharged>,
    ),
    (With<Impostor>, Without<Victim>),
>;

/// Crew who might see or say something. Never the courier or its victim.
type CrewWitnesses<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        Option<&'static Body>,
    ),
    (Without<Impostor>, Without<Victim>),
>;

type VictimQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Body,
        Option<&'static Bloodstream>,
        &'static CrewMember,
        Has<UnannouncedCasualty>,
        Has<CrewCollapseReported>,
    ),
    (With<Victim>, Without<Impostor>),
>;

/// Whoever could be fighting it: chemists, and the officers hunting it.
#[allow(clippy::type_complexity)]
type Fighters<'w, 's> = (
    Query<'w, 's, (&'static Transform, &'static Body), (With<Chemist>, Without<Impostor>)>,
    Query<'w, 's, &'static Transform, (With<support::ChangelingHunter>, Without<Impostor>)>,
);

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn drive_operation(
    mut commands: Commands,
    time: Res<Time>,
    (script, arc, db): (
        Option<Res<Script>>,
        Option<Res<crate::arc::Script>>,
        Option<Res<ChemDb>>,
    ),
    spots: Res<CrisisSpots>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<ChangelingState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut impostors: ImpostorQuery,
    victims: VictimQuery,
    (chemists, hunters): Fighters,
    crew: CrewWitnesses,
    (solids, smoke): (Query<(&Transform, &Solid)>, crate::air::SmokeSight),
    (mut reports, cases): (
        MessageReader<CasualtyReported>,
        Option<Res<crate::utility_ai::MedicalCaseLedger>>,
    ),
    (mut sounds, mut hatch_beat, mut sightings): (
        Option<ResMut<Messages<EmitWorldSfx>>>,
        Local<f32>,
        crate::arc::discovery::Sightings,
    ),
    mut leases: ResMut<crate::arc::director::PressureLeases>,
) {
    let reports: Vec<CasualtyReported> = reports.read().copied().collect();
    let Some(script) = script else { return };
    let script = &script.0;
    let dt = time.delta_secs();
    let where_seen = |at: Vec3| crate::arc::discovery::where_seen(areas.as_deref(), at);
    // The hatch is loud: Receiving hears it, whoever is watching.
    let receiving = |line: &str, at: Vec3| {
        RadioEntry::new(
            crate::radio::channel_for("Cargo"),
            line.replace("{where}", &where_seen(at)),
        )
        .speaker("Receiving")
        .negative()
    };
    let Some(arc_id) = campaign.module_arc(AntagId::Changeling).map(|arc| arc.id) else {
        return;
    };
    if state.0.as_ref().is_none_or(|op| op.campaign != arc_id) {
        state.0 = Some(Operation::new(arc_id, script));
    }
    let Some(op) = state.0.as_mut() else { return };
    if op.resolved() {
        return;
    }

    // The kit, once: a supplied case and a supplied way to chill, so the
    // required finish never waits on a vendor.
    if !op.kit_placed {
        if let (Some(case), Some(db)) = (script.site(&spots, SiteRole::Case), db.as_deref()) {
            op.kit_placed = true;
            commands.spawn((
                ContainmentCase { campaign: arc_id.0 },
                Transform::from_translation(case + Vec3::new(-0.4, 0.15, 0.0)),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
            let mut bottle = Container::new(ContainerKind::Bottle);
            let ice = db.reagent("ice");
            bottle.mutate(db, |solution| {
                let _ = solution.add(ice, Units::whole(script.starter_ice_units));
            });
            commands.spawn((
                bottle,
                Transform::from_translation(case + Vec3::new(0.4, 0.15, 0.0)),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
        }
    }

    // The victim: missing until somebody finds them, then a patient like
    // anyone else; awake, they say what happened.
    use crate::arc::discovery::WitnessFollowup;
    let victim_site = script.site(&spots, SiteRole::Victim);
    let left_in = victim_site.map_or_else(String::new, where_seen);
    if let Ok((victim, at, body, blood, member, unannounced, collapse_reported)) = victims.single()
    {
        op.victim_damage = body.0.damage;
        op.watch.victim_room = where_seen(at.translation);
        let say_it = |line: &str| fill(line, &member.name, &left_in);
        // What can be heard from where it left them, and the line for it.
        let mut noise: Option<(Sfx, &str)> = None;
        // The feed: a struggle against the wall, once, then nothing.
        if !op.feed_sounded {
            op.feed_sounded = true;
            op.sounds.feed_thumps = FEED_THUMPS;
            op.sounds.feed_next = 0.0;
        }
        if op.sounds.feed_thumps > 0 {
            op.sounds.feed_next -= dt;
            if op.sounds.feed_next <= 0.0 {
                op.sounds.feed_thumps -= 1;
                op.sounds.feed_next = FEED_GAP_SECONDS;
                noise = Some((Sfx::WallThump, &script.lines.heard_feed));
            }
        }
        if op.victim == VictimState::Down {
            let awake = able(body, blood);
            let reporter = reports
                .iter()
                .find(|report| report.subject == victim)
                .map(|report| report.reporter);
            // Medical answering an unreported casualty on its own (its alarm
            // horizon) finds them too: whoever comes to carry them off.
            let collected = cases.as_deref().and_then(|cases| {
                let case = cases.active().find(|case| case.patient == victim)?;
                match case.status {
                    crate::utility_ai::MedicalCaseStatus::AwaitingResponder => None,
                    crate::utility_ai::MedicalCaseStatus::Transporting { responder, .. } => {
                        Some(Some(responder))
                    }
                    _ => Some(None),
                }
            });
            let finder = reporter.or(collected.flatten());
            // Found: somebody reported them, saw them fall or came for them,
            // or they are up.
            if !op.victim_found
                && (awake
                    || reporter.is_some()
                    || collected.is_some()
                    || (collapse_reported && !unannounced))
            {
                op.victim_found = true;
                if !awake {
                    let line = say_it(&script.lines.victim_found);
                    let entry = match finder.and_then(|finder| crew.get(finder).ok()) {
                        Some((_, finder, from, _)) => {
                            let witness = crate::arc::discovery::Witness {
                                name: finder.name.clone(),
                                role: finder.role.clone(),
                            };
                            let followup = if victim_site.is_some_and(|site| {
                                at.translation.distance(site) <= 2.0
                                    && clear_line(from.translation, site, &solids)
                                    && !smoke.hides(from.translation, site)
                            }) {
                                WitnessFollowup::Sample
                            } else {
                                WitnessFollowup::RadioOnly
                            };
                            sightings.report(AntagId::Changeling, &witness, at.translation, line, followup)
                        }
                        None => RadioEntry::new(RadioChannel::Medical, line),
                    };
                    radio.push(entry.negative());
                }
            }
            if awake {
                op.victim = VictimState::Recovered;
                op.evidence = true;
                let account = say_it(&script.lines.victim_account);
                crate::speech::say(
                    &mut commands,
                    victim,
                    account.clone(),
                    crate::speech::SpeechTone::Urgent,
                );
                radio.push(
                    RadioEntry::new(crate::radio::channel_for(&member.role), account)
                        .speaker(member.name.clone())
                        .urgent(),
                );
            } else if !op.victim_found {
                // Their own department notices first, and says so.
                op.missing_for += dt;
                // Too weak to shout, they tap on a pipe: slower and fainter
                // the longer they lie there, until somebody comes.
                op.sounds.knock_next -= dt;
                if op.sounds.knock_next <= 0.0 && op.sounds.feed_thumps == 0 && noise.is_none() {
                    op.sounds.knock_next = KNOCK_FIRST_GAP + op.missing_for * KNOCK_GAP_GROWTH;
                    let knock = if op.missing_for > KNOCK_FAINT_AFTER {
                        Sfx::VictimKnockFaint
                    } else {
                        Sfx::VictimKnock
                    };
                    noise = Some((knock, &script.lines.heard_knock));
                }
                let due = script
                    .missing
                    .get(usize::from(op.missing_said))
                    .filter(|next| op.missing_for >= next.after);
                if let Some(next) = due {
                    let mut colleagues: Vec<_> = crew
                        .iter()
                        .filter(|(_, other, _, body)| {
                            other.role == member.role && !body.is_some_and(|body| body.0.collapsed)
                        })
                        .collect();
                    colleagues.sort_by(|a, b| a.1.name.cmp(&b.1.name));
                    if !colleagues.is_empty() {
                        let (speaker, colleague, seen_from, _) =
                            colleagues[usize::from(op.missing_said) % colleagues.len()];
                        op.missing_said += 1;
                        let line = say_it(&next.line);
                        // Someone gone missing is the first sign of it.
                        sightings.saw(
                            AntagId::Changeling,
                            &crate::arc::discovery::Witness {
                                name: colleague.name.clone(),
                                role: colleague.role.clone(),
                            },
                            seen_from.translation,
                            line.clone(),
                            WitnessFollowup::RadioOnly,
                        );
                        crate::speech::say(
                            &mut commands,
                            speaker,
                            line.clone(),
                            crate::speech::SpeechTone::Wary,
                        );
                        radio.push(
                            RadioEntry::new(crate::radio::channel_for(&colleague.role), line)
                                .speaker(colleague.name.clone()),
                        );
                    }
                }
            }
        }
        if let Some((sound, line)) = noise {
            if let Some(sounds) = sounds.as_deref_mut() {
                sounds.write(EmitWorldSfx::new(sound, at.translation));
            }
            if !op.heard_reported {
                let standing = crew
                    .iter()
                    .filter(|(_, _, _, body)| !body.is_some_and(|body| body.0.collapsed))
                    .map(|(_, member, transform, _)| (member, transform.translation));
                if let Some(witness) =
                    crate::arc::discovery::crew_hearing(at.translation, HEAR_METRES, standing)
                {
                    op.heard_reported = true;
                    radio.push(
                        sightings
                            .report(
                                AntagId::Changeling,
                                &witness,
                                at.translation,
                                line.replace("{where}", &where_seen(at.translation)),
                                WitnessFollowup::RadioOnly,
                            )
                            .negative(),
                    );
                }
            }
        }
    }

    match op.phase {
        Phase::Arriving => {
            op.clock -= dt;
            if op.clock <= 0.0 {
                op.phase = Phase::Cover;
                op.clock = script.escape_after_seconds;
            }
            return;
        }
        Phase::Cover if !op.revealed => {
            op.clock -= dt;
            // The hatch is a countdown to a loss: under another arc's urgent
            // phase it keeps its cover at Service, in plain sight, until there
            // is room. Found out, it runs regardless.
            if op.clock <= 0.0 && leases.room_for(op.campaign, chemists.iter().count()) {
                op.phase = Phase::Escaping;
            }
        }
        _ => {}
    }
    leases.set(op.campaign, op.phase == Phase::Escaping);

    let Ok((impostor, transform, mut body, blood, walking, strike, in_medical, discharged)) =
        impostors.single_mut()
    else {
        // `sync_world` spawns it; the operation waits one frame.
        return;
    };
    let at = transform.translation;
    op.impostor_at = Some(at.to_array());
    op.impostor_damage = body.0.damage;
    op.watch.impostor_room = where_seen(at);
    op.watch.impostor_state = if in_medical {
        "in_medical"
    } else if body.0.collapsed {
        "collapsed"
    } else if blood
        .as_deref()
        .is_some_and(|blood| blood.0.status(StatusKind::Sedated).intensity > 0.0)
    {
        "sedated"
    } else if blood
        .as_deref()
        .is_some_and(|blood| blood.0.status(StatusKind::Chilled).intensity > 0.0)
    {
        "chilled"
    } else {
        "standing"
    };
    op.watch.engaged = false;
    if discharged {
        commands.entity(impostor).remove::<Discharged>();
    }
    if in_medical {
        // An unexposed courier is a patient like anyone else. Nothing
        // progresses from a bed.
        return;
    }
    let busy = strike.is_some_and(CommittedStrike::busy);
    let can_act = able(&body, blood.as_deref());

    if !can_act {
        op.reveal_left = None;
        if !op.revealed {
            return;
        }
        if !op.exposed_said {
            op.exposed_said = true;
            radio.push(narration(&script.lines.exposed));
        }
        // Down in the open: the tissue is exposed. Torn open, it never gets
        // up again; otherwise it may knit itself back up, once.
        if op.ruptured(script) {
            if !body.0.collapsed {
                body.0
                    .apply(Damage::of(DamageKind::Brute, Units::whole(100)));
            }
            return;
        }
        if op.tick_exposed(script, dt) {
            *body = Body::default();
            if let Some(mut blood) = blood {
                *blood = Bloodstream::default();
            }
            radio.push(narration(&script.lines.regenerated).urgent());
        } else if !op.knitting_said
            && op.suppressed_left <= 0.0
            && op
                .regen_left
                .is_some_and(|left| left <= KNIT_WARNING_SECONDS)
        {
            op.knitting_said = true;
            radio.push(narration(&script.lines.knitting));
        }
        return;
    }
    // Standing: cold on a closed seam does nothing, and a new exposure starts
    // its own recovery clock and its own narration.
    if op.exposed_said {
        op.flagging_said = false;
    }
    op.suppressed_left = 0.0;
    op.regen_left = None;
    op.exposed_said = false;
    op.knitting_said = false;
    if op.revealed && !op.flagging_said && body.0.damage.total() >= Units::whole(FLAGGING_DAMAGE) {
        op.flagging_said = true;
        radio.push(narration(&script.lines.flagging));
    }

    if let Some(left) = op.reveal_left.as_mut() {
        *left -= dt;
        if *left > 0.0 {
            return;
        }
        op.reveal_left = None;
        op.revealed = true;
        if let Some(sounds) = &mut sounds {
            sounds.write(EmitWorldSfx::new(Sfx::ChangelingReveal, at));
        }
        // Found out: it makes for the dock.
        op.phase = Phase::Escaping;
    }

    let Some(departure) = script.site(&spots, SiteRole::Departure) else {
        return;
    };
    let goal = match op.phase {
        Phase::Escaping => departure,
        _ => match script.site(&spots, SiteRole::Cover) {
            Some(cover) => cover,
            None => return,
        },
    };
    if !at_site(at, goal) {
        // Leaving its post in a hurry is something people notice.
        if op.phase == Phase::Escaping && !op.revealed && !op.departure_seen {
            let standing = crew
                .iter()
                .filter(|(_, _, _, body)| !body.is_some_and(|body| body.0.collapsed))
                .map(|(_, member, transform, _)| (member, transform.translation));
            let sight = crate::arc::discovery::SIGHT_METRES;
            if let Some(witness) =
                crate::arc::discovery::crew_sighting(at, sight, standing, &solids, smoke.get())
            {
                op.departure_seen = true;
                radio.push(
                    sightings
                        .report(
                            AntagId::Changeling,
                            &witness,
                            at,
                            script
                                .lines
                                .departure_seen
                                .replace("{where}", &where_seen(at)),
                            WitnessFollowup::RadioOnly,
                        )
                        .negative(),
                );
            }
        }
        if !walking && !busy {
            crate::crew::send_on_errand_with_reach(
                &mut commands,
                impostor,
                ErrandGoal::Point(Vec3::new(goal.x, crate::crew::BODY_OFFSET, goal.z)),
                ARRIVE_METRES * 0.7,
            );
        }
        return;
    }
    if op.phase != Phase::Escaping || busy {
        // At its post the borrowed body shifts now and then: a creak only
        // someone standing beside it would catch.
        if op.phase == Phase::Cover && !op.revealed {
            op.sounds.settle_next -= dt;
            if op.sounds.settle_next <= 0.0 {
                op.sounds.settle_next =
                    SETTLE_GAP.0 + rand::random::<f32>() * (SETTLE_GAP.1 - SETTLE_GAP.0);
                if let Some(sounds) = sounds.as_deref_mut() {
                    sounds.write(EmitWorldSfx::new(Sfx::ChangelingSettle, at));
                }
            }
        }
        return;
    }

    // Working the hatch.
    if !op.escape_warned {
        op.escape_warned = true;
        radio.push(receiving(&script.lines.escape_heard, departure));
    }
    // Caught at it: it changes in the open.
    if !op.revealed && op.reveal_left.is_none() {
        let seen = chemists.iter().any(|(chemist, _)| {
            chemist.translation.distance(at) <= script.witness_metres
                && (chemist.translation.y - at.y).abs() < SAME_DECK_BAND
                && clear_line(chemist.translation, at, &solids)
                && !smoke.hides(chemist.translation, at)
        });
        if seen {
            op.reveal_left = Some(script.reveal_seconds);
            radio.push(narration(&script.lines.confronted).urgent());
            return;
        }
    }
    // Anyone close enough to hit it, or be hit, has its attention: the hatch
    // waits while it fights.
    let in_reach = |from: Vec3| {
        crate::interaction::authority_target_in_reach(from, at, script.strike.reach)
            && (from.y - at.y).abs() < SAME_DECK_BAND
            && clear_line(from, at, &solids)
    };
    op.watch.engaged = chemists
        .iter()
        .any(|(chemist, body)| !body.0.collapsed && in_reach(chemist.translation))
        || hunters.iter().any(|hunter| in_reach(hunter.translation));
    if op.watch.engaged {
        return;
    }
    op.work_left -= dt;
    // Working it where anyone can see and hear: a push at the panel and a
    // bang on the hatch, quicker the nearer it is to through.
    *hatch_beat -= dt;
    if *hatch_beat <= 0.0 {
        let left = (op.work_left / script.escape_work_seconds).clamp(0.0, 1.0);
        *hatch_beat = HATCH_BEAT_SECONDS * (HATCH_BEAT_FASTEST + (1.0 - HATCH_BEAT_FASTEST) * left);
        crate::stagecraft::action(
            &mut commands,
            crate::stagecraft::ActionCue {
                actor: impostor,
                item: None,
                kind: crate::stagecraft::ActionKind::Charge,
                target: departure,
            },
        );
        if let Some(sounds) = sounds.as_deref_mut() {
            sounds.write(EmitWorldSfx::new(Sfx::HatchBang, departure));
        }
    }
    // It keeps going, and Receiving keeps hearing it: halfway, then nearly
    // through.
    if op.hatch_warnings == 0 && op.work_left <= script.escape_work_seconds * 0.5 {
        op.hatch_warnings = 1;
        radio.push(receiving(&script.lines.escape_half, departure));
    }
    if op.hatch_warnings == 1 && op.work_left <= FINAL_HATCH_WARNING_SECONDS {
        op.hatch_warnings = 2;
        radio.push(receiving(&script.lines.escape_final, departure));
    }
    if op.work_left > 0.0 {
        return;
    }
    op.phase = Phase::Escaped;
    commands.entity(impostor).despawn();
    finish(
        &mut campaign,
        arc.as_deref().map(|a| &a.0),
        op.campaign,
        ArcOutcome::PlotSucceeded,
        &script.lines.escaped,
        &mut radio,
    );
}

// ---------------------------------------------------------------------------
// Making the world match the operation (also: reload)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_world(
    mut commands: Commands,
    script: Option<Res<Script>>,
    spots: Res<CrisisSpots>,
    state: Res<ChangelingState>,
    impostors: Query<
        (
            Entity,
            &Transform,
            &Body,
            Option<&Bloodstream>,
            Option<&ChangelingForm>,
            Option<&InterventionGrounds>,
            Option<&CommittedStrike>,
            Option<&Interactable>,
            Has<ReturnedOnDischarge>,
        ),
        With<Impostor>,
    >,
    mut scraps: Query<(Entity, &mut ChangelingLead), With<TissueScrap>>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut tissue: Query<
        (
            Entity,
            &mut ChangelingTissue,
            &mut Interactable,
            &mut Transform,
        ),
        Without<Impostor>,
    >,
    mut missing_reported: Local<bool>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_ref()) else {
        return;
    };
    let script = &script.0;
    let missing_reported = &mut *missing_reported;
    let missing = |role: SiteRole, reported: &mut bool| {
        if !*reported {
            *reported = true;
            error!("changeling: missing crisis spot for {role:?}; the operation is suspended");
        }
    };

    // The scrap beside where the victim was left. It carries the board's
    // case line, so a guest's board agrees.
    let victim_site = script.site(&spots, SiteRole::Victim);
    let victim_room = victim_site.map_or_else(String::new, |site| {
        crate::arc::discovery::where_seen(areas.as_deref(), site)
    });
    let victim = op.victim_name.as_deref().unwrap_or("Someone");
    let wanted_lead = ChangelingLead(script.lines.lead(op, script, victim, &victim_room));
    match (scraps.single_mut().ok(), op.resolved()) {
        (Some((scrap, ..)), true) => commands.entity(scrap).despawn(),
        (Some((_, mut lead)), false) => {
            if *lead != wanted_lead {
                *lead = wanted_lead;
            }
        }
        (None, false) => match victim_site {
            Some(site) => {
                commands.spawn((
                    TissueScrap,
                    wanted_lead,
                    Interactable::new("Scrap of pale skin"),
                    Transform::from_translation(Vec3::new(site.x + 0.7, 0.05, site.z)),
                    Visibility::default(),
                    Replicated,
                    crate::until_we_leave_the_lab(),
                ));
            }
            None => missing(SiteRole::Victim, missing_reported),
        },
        (None, true) => {}
    }

    // The organism.
    let impostor = impostors.single().ok();
    if !op.impostor_present() {
        if let Some((entity, ..)) = impostor {
            commands.entity(entity).despawn();
        }
        for (entity, ..) in &tissue {
            commands.entity(entity).despawn();
        }
        return;
    }
    let Some((entity, at, body, blood, form, grounds, strike, prompt, in_medical)) = impostor
    else {
        match script.site(&spots, SiteRole::Cover) {
            Some(cover) => spawn_impostor(&mut commands, script, op, cover),
            None => missing(SiteRole::Cover, missing_reported),
        }
        return;
    };
    let can_act = able(body, blood);
    let wanted_form = ChangelingForm {
        changing: op.reveal_left.is_some(),
        revealed: op.revealed,
        winding: strike.is_some_and(CommittedStrike::winding_up),
    };
    let mut entity_commands = commands.entity(entity);
    if form != Some(&wanted_form) {
        entity_commands.insert(wanted_form);
    }
    // Revealed is public grounds; the strike system may already have marked
    // it actively hostile, which stands.
    if op.revealed && grounds.is_none() {
        entity_commands.insert(InterventionGrounds::ExposedFleeing);
    }
    let wants_strike = op.revealed && can_act && !in_medical;
    if wants_strike && strike.is_none() {
        entity_commands.insert(script.strike());
    } else if !wants_strike && strike.is_some() {
        entity_commands.remove::<CommittedStrike>();
    }
    // The prompt is also what the crosshair aims with: no prompt, nothing to
    // punch or splash. Unchanged, it is a courier like any other: its name
    // while standing, and the crew's own casualty prompt if it goes down.
    // Changed and standing, it is named for what it is. Changed and down, the
    // exposed knot is the target, not the body.
    match (op.revealed, can_act, prompt) {
        (false, true, None) => {
            entity_commands.insert(Interactable::new(script.impostor.name.clone()));
        }
        (false, _, _) => {}
        (true, true, Some(prompt)) if prompt.label == script.lines.revealed_label => {}
        (true, true, _) => {
            entity_commands.insert(Interactable::new(script.lines.revealed_label.clone()));
        }
        (true, false, Some(_)) => {
            entity_commands.remove::<Interactable>();
        }
        (true, false, None) => {}
    }

    // The exposed tissue, at the chest of a downed, revealed organism.
    let exposed = op.revealed && !can_act;
    let chest = at.translation + Vec3::Y * 0.25;
    let wanted = ChangelingTissue {
        campaign: op.campaign.0,
        state: op.tissue(script),
        rupture: op.rupture,
    };
    match (tissue.iter_mut().next(), exposed) {
        (Some((knot, ..)), false) => commands.entity(knot).despawn(),
        (Some((_, mut current, mut interactable, mut transform)), true) => {
            if *current != wanted {
                *current = wanted;
                interactable.label = wanted.label().to_string();
            }
            if transform.translation.distance(chest) > 0.05 {
                transform.translation = chest;
            }
        }
        (None, true) => {
            commands.spawn((
                wanted,
                Interactable::new(wanted.label()),
                Transform::from_translation(chest),
                Visibility::default(),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
        }
        (None, false) => {}
    }
}

/// Contained or escaped: the organism, its tissue and the scrap leave with
/// the arc. The case and the ice stay where they were put, and the victim is
/// just a resident again, hurt or not.
#[allow(clippy::type_complexity)]
fn clear_resolved(
    mut commands: Commands,
    state: Res<ChangelingState>,
    owned: Query<Entity, Or<(With<Impostor>, With<TissueScrap>, With<ChangelingTissue>)>>,
    victims: Query<Entity, With<Victim>>,
) {
    if state.0.as_ref().is_some_and(Operation::resolved) {
        for entity in &owned {
            commands.entity(entity).despawn();
        }
        for entity in &victims {
            commands.entity(entity).remove::<Victim>();
        }
    }
}

fn spawn_impostor(commands: &mut Commands, script: &ChangelingScript, op: &Operation, cover: Vec3) {
    let def = CrewDef {
        name: script.impostor.name.clone(),
        role: script.impostor.role.clone(),
        color: script.impostor.color,
    };
    let entity = crate::crew::spawn_crew_member(commands, &def, 0.0);
    let at = op.impostor_at.map(Vec3::from_array).unwrap_or(Vec3::new(
        cover.x,
        crate::crew::BODY_OFFSET,
        cover.z,
    ));
    let mut body = Body::default();
    body.0.apply(op.impostor_damage);
    // Never a counter visitor: this module owns where it stands and walks.
    commands
        .entity(entity)
        .remove::<CrewRoute>()
        .remove::<crate::crew::NeedsDepartmentPlacement>()
        .insert((
            Impostor,
            body,
            Transform::from_translation(at),
            Interactable::new(script.impostor.name.clone()),
        ));
}

/// A down courier nobody has seen change is a casualty like anyone else:
/// Medical collects, beds and treats it. It is not a resident, so it is lent
/// Medical's control state for the stay and handed back on discharge
/// (`utility_ai::ReturnedOnDischarge`). A revealed organism is never
/// admitted: its tissue belongs to this module. The victim is a resident and
/// needs none of this.
#[allow(clippy::type_complexity)]
fn admit_to_medical(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<ChangelingState>,
    incidents: Option<ResMut<crate::utility_ai::IncidentLedger>>,
    mut created: MessageWriter<crate::utility_ai::IncidentCreated>,
    impostors: Query<
        (Entity, &Transform, &Body, Option<&Bloodstream>),
        (
            With<Impostor>,
            Without<ReturnedOnDischarge>,
            Without<Discharged>,
        ),
    >,
) {
    let (Some(op), Some(mut incidents)) = (state.0.as_ref(), incidents) else {
        return;
    };
    for (entity, transform, body, blood) in &impostors {
        if able(body, blood) || op.revealed || op.reveal_left.is_some() {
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
        let seed = op.campaign.0 ^ 0x4348_4c47 ^ 1;
        let mut control = crate::utility_ai::UtilityControlBundle::new(
            crate::utility_ai::UtilityAgent::new(seed, 0),
        );
        control.control = ControlOwner::MedicalTransport;
        commands
            .entity(entity)
            .remove::<Errand>()
            .remove::<CommittedStrike>()
            .insert((control, ReturnedOnDischarge));
    }
}

// ---------------------------------------------------------------------------
// Presentation is derived from public replicated form/tissue state.
// ---------------------------------------------------------------------------

pub(crate) mod presentation;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::discovery_app;
