//! The Changeling: a borrowed face, a real victim, a warned reveal and a
//! finite biological finish. First greybox slice of
//! `docs/antagonist-expansion-plan.md` section 8 (packets P7-P8).
//!
//! Runs only for a campaign whose [`crate::arc::ArcLifecycle`] is `Module`,
//! which today means the debug antagonist test save.
//!
//! **Scope, by the plan's own reductions.** The impostor is a visitor under a
//! cover identity ("Courier Vance"), not a copy of a resident, so no social
//! surface has to learn two names for one person. Its `CrewMember` name is its
//! own and never changes. A witnessed transformation and a physical tissue
//! scrap stand in for a DNA assay.
//!
//! **The loop.** The copying has already happened when the arc opens: the
//! victim is down in the west maintenance hall, a scrap of skin beside them.
//! Treated (by the chemist or by Medical), they say who did it. The courier
//! waits at Service, then makes for the Receiving dock and works the hatch;
//! finishing is the loss. Confronting it with evidence, or catching it at the
//! hatch, makes it change in the open (a warning, never damage) and fight
//! with a committed strike. Put down after that, its tissue is exposed: chill
//! it (anything that chills), tear it open with blows while it is stiff, and
//! seal it in the containment case. Left alone, the tissue knits it back up,
//! once.
//!
//! **Fairness.** Down or drugged before its reveal, the courier is an
//! ordinary casualty: Medical takes it like anyone else and nothing on it
//! gives the species away. Its prompt never changes with what it is.
//!
//! **Private versus public.** [`ChangelingState`] is host-only and saved in
//! `progress.ron`. Peers see [`ChangelingForm`] on the actor, the
//! [`ChangelingTissue`] knot, the [`TissueScrap`] and the [`ContainmentCase`].
//! [`sync_world`] rebuilds all of them from the saved operation.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, DamageKind, ReagentEffect, StatusKind, Units};
use serde::{Deserialize, Serialize};

use crate::arc::{AntagId, ArcOutcome, Campaign, CampaignId};
use crate::body::{ApplyHeldRequested, Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::combat::{CommittedStrike, InterventionGrounds};
use crate::containers::{item_in_hand, CarrySlot, Container, ContainerKind, InventorySlot};
use crate::crew::{CrewDef, CrewRoute, Errand, ErrandGoal};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady, Solid};
use crate::machines::chemist_entity;
use crate::net::is_authority;
use crate::player::Chemist;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::spy::{OperativeDef, StrikeDef};
use crate::threat;
use crate::utility_ai::{Discharged, ReturnedOnDischarge};
use crate::AppState;

pub struct ChangelingPlugin;

impl Plugin for ChangelingPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(threat::ScriptPlugin::<ChangelingScript>::new(
            "data/station.changeling.ron",
            "changeling.ron",
        ))
        .init_resource::<ChangelingState>()
        .add_message::<TissueHit>()
        .add_systems(
            Update,
            (
                (
                    handle_interactions,
                    apply_chemistry,
                    receive_strikes,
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
                (dress_forms, dress_tissue, dress_items),
            )
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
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
    pub victim: OperativeDef,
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
pub struct Lines {
    pub victim_account: String,
    pub cover_chat: String,
    pub confronted: String,
    /// `{where}` is the room the hatch is heard in.
    pub escape_heard: String,
    pub escape_half: String,
    pub escape_final: String,
    /// `{where}` is the room it was seen leaving.
    pub departure_seen: String,
    pub regenerated: String,
    pub contained: String,
    pub escaped: String,
    pub scrap: String,
    /// The board's case line, one per thing the station has found out.
    /// `{where}` in `lead_attack` is the victim's room.
    pub lead_attack: String,
    pub lead_named: String,
    pub lead_departed: String,
    pub lead_hatch: String,
    pub lead_revealed: String,
}

impl Lines {
    /// What the board says, from what the station has actually found out.
    fn lead(&self, op: &Operation, victim_room: &str) -> Option<String> {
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
        } else {
            return None;
        };
        Some(line.replace("{where}", victim_room))
    }
}

impl ChangelingScript {
    fn site(&self, spots: &CrisisSpots, role: SiteRole) -> Option<Vec3> {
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
    /// Down where they were left.
    Down,
    /// Treated and has said what happened; leaving.
    Recovered,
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
    /// Seconds a recovered victim stays after speaking, so the account is
    /// heard before they go.
    #[serde(default)]
    pub victim_linger: f32,
    #[serde(default)]
    pub victim_damage: Damage,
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
    /// The victim is in Medical's hands (for the playtest log).
    #[serde(default)]
    pub victim_admitted: bool,
}

impl Operation {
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
            victim_linger: 0.0,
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
            impostor_at: None,
            impostor_damage: Damage::default(),
            kit_placed: false,
            departure_seen: false,
            hatch_warnings: 0,
            victim_admitted: false,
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
/// A recovered victim leaves once no chemist is this close...
const VICTIM_LEAVES_METRES: f32 = 14.0;
/// ...and not before they have had time to say what happened.
const VICTIM_LINGER_SECONDS: f32 = 12.0;
/// Receiving's last warning comes with this much hatch work left.
const FINAL_HATCH_WARNING_SECONDS: f32 = 20.0;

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
                crate::speech::say(
                    &mut commands,
                    request.target,
                    script.lines.confronted.clone(),
                    crate::speech::SpeechTone::Urgent,
                );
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
        if body.0.collapsed {
            continue;
        }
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
        ) {
            continue;
        }
        let (from, to) = (actor.translation, at.translation);
        if !crate::interaction::authority_target_in_reach(from, to, kind.reach())
            || !clear_line(from, to, &solids)
        {
            continue;
        }
        let (dose, _) = container.mutate(&db, |solution| solution.split(kind.application_dose()));
        let line = if chill_in(&dose, &db) >= script.chill_units && op.chill(script) {
            "The seam stiffens and goes grey with cold."
        } else {
            "It twitches away from the splash and keeps pulsing."
        };
        radio.push(RadioEntry::new(RadioChannel::Lab, line).silent());
    }
}

fn receive_strikes(
    mut hits: MessageReader<TissueHit>,
    script: Option<Res<Script>>,
    mut state: ResMut<ChangelingState>,
    tissue: Query<&ChangelingTissue>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(op)) = (script, state.0.as_mut()) else {
        hits.clear();
        return;
    };
    for hit in hits.read() {
        if tissue
            .get(hit.target)
            .is_ok_and(|knot| knot.campaign != op.campaign.0)
        {
            continue;
        }
        let line = if op.strike(&script.0) {
            if op.ruptured(&script.0) {
                "The stiff knot splits wide open."
            } else {
                "It cracks under the blow."
            }
        } else if op.ruptured(&script.0) {
            continue;
        } else {
            "The knot flexes and throws off the blow."
        };
        radio.push(RadioEntry::new(RadioChannel::Lab, line).silent());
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

/// Crew who might see the courier leave. Never the courier or its victim.
type CrewWitnesses<'w, 's> = Query<
    'w,
    's,
    (
        &'static crate::crew::CrewMember,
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
        Has<ReturnedOnDischarge>,
        Has<Discharged>,
    ),
    (With<Victim>, Without<Impostor>),
>;

#[allow(clippy::too_many_arguments)]
fn drive_operation(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    arc: Option<Res<crate::arc::Script>>,
    db: Option<Res<ChemDb>>,
    spots: Res<CrisisSpots>,
    areas: Option<Res<crate::lab::WalkableAreas>>,
    mut state: ResMut<ChangelingState>,
    mut campaign: ResMut<Campaign>,
    mut radio: ResMut<RadioLog>,
    mut impostors: ImpostorQuery,
    victims: VictimQuery,
    chemists: Query<&Transform, With<Chemist>>,
    crew: CrewWitnesses,
    solids: Query<(&Transform, &Solid)>,
) {
    let Some(script) = script else { return };
    let script = &script.0;
    let dt = time.delta_secs();
    // The hatch is loud: Receiving hears it, whoever is watching.
    let receiving = |line: &str, at: Vec3| {
        let place = crate::arc::discovery::where_seen(areas.as_deref(), at);
        RadioEntry::new(
            crate::radio::channel_for("Cargo"),
            line.replace("{where}", &place),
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

    // The victim: treated, they say what happened, once, then leave.
    if let Ok((victim, at, body, blood, in_medical, discharged)) = victims.single() {
        op.victim_damage = body.0.damage;
        op.victim_admitted = in_medical;
        if discharged {
            commands.entity(victim).remove::<Discharged>();
        }
        match op.victim {
            VictimState::Down if able(body, blood) && !in_medical => {
                op.victim = VictimState::Recovered;
                op.victim_linger = VICTIM_LINGER_SECONDS;
                op.evidence = true;
                crate::speech::say(
                    &mut commands,
                    victim,
                    script.lines.victim_account.clone(),
                    crate::speech::SpeechTone::Urgent,
                );
            }
            VictimState::Recovered => {
                op.victim_linger -= dt;
                let watched = chemists
                    .iter()
                    .any(|c| c.translation.distance(at.translation) < VICTIM_LEAVES_METRES);
                if op.victim_linger <= 0.0 && !watched {
                    op.victim = VictimState::Gone;
                }
            }
            _ => {}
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
            if op.clock <= 0.0 {
                op.phase = Phase::Escaping;
            }
        }
        _ => {}
    }

    let Ok((impostor, transform, mut body, blood, walking, strike, in_medical, discharged)) =
        impostors.single_mut()
    else {
        // `sync_world` spawns it; the operation waits one frame.
        return;
    };
    let at = transform.translation;
    op.impostor_at = Some(at.to_array());
    op.impostor_damage = body.0.damage;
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
            crate::speech::say(
                &mut commands,
                impostor,
                script.lines.regenerated.clone(),
                crate::speech::SpeechTone::Urgent,
            );
        }
        return;
    }
    // Standing: cold on a closed seam does nothing, and a new exposure starts
    // its own recovery clock.
    op.suppressed_left = 0.0;
    op.regen_left = None;

    if let Some(left) = op.reveal_left.as_mut() {
        *left -= dt;
        if *left > 0.0 {
            return;
        }
        op.reveal_left = None;
        op.revealed = true;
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
                .filter(|(_, _, body)| !body.is_some_and(|body| body.0.collapsed))
                .map(|(member, transform, _)| (member, transform.translation));
            let sight = crate::arc::discovery::SIGHT_METRES;
            if let Some(witness) =
                crate::arc::discovery::crew_sighting(at, sight, standing, &solids)
            {
                op.departure_seen = true;
                let place = crate::arc::discovery::where_seen(areas.as_deref(), at);
                radio.push(
                    crate::arc::discovery::report(
                        &witness,
                        script.lines.departure_seen.replace("{where}", &place),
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
        return;
    }

    // Working the hatch.
    if !op.escape_warned {
        op.escape_warned = true;
        radio.push(receiving(&script.lines.escape_heard, departure));
    }
    // Caught at it: it changes in the open.
    if !op.revealed && op.reveal_left.is_none() {
        let seen = chemists.iter().any(|chemist| {
            chemist.translation.distance(at) <= script.witness_metres
                && (chemist.translation.y - at.y).abs() < SAME_DECK_BAND
                && clear_line(chemist.translation, at, &solids)
        });
        if seen {
            op.reveal_left = Some(script.reveal_seconds);
            crate::speech::say(
                &mut commands,
                impostor,
                script.lines.confronted.clone(),
                crate::speech::SpeechTone::Urgent,
            );
            return;
        }
    }
    op.work_left -= dt;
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
            Has<CommittedStrike>,
            Has<Interactable>,
            Has<ReturnedOnDischarge>,
        ),
        With<Impostor>,
    >,
    victims: Query<Entity, With<Victim>>,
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

    // The victim and the scrap beside them.
    let victim_here = !op.resolved() && op.victim != VictimState::Gone;
    match (victims.single().ok(), victim_here) {
        (Some(victim), false) => commands.entity(victim).despawn(),
        (None, true) => match script.site(&spots, SiteRole::Victim) {
            Some(site) => spawn_victim(&mut commands, script, op, site),
            None => missing(SiteRole::Victim, missing_reported),
        },
        _ => {}
    }
    // The scrap carries the board's case line, so a guest's board agrees.
    let victim_site = script.site(&spots, SiteRole::Victim);
    let victim_room = victim_site.map_or_else(String::new, |site| {
        crate::arc::discovery::where_seen(areas.as_deref(), site)
    });
    let wanted_lead = ChangelingLead(script.lines.lead(op, &victim_room));
    match (scraps.single_mut().ok(), op.resolved()) {
        (Some((scrap, ..)), true) => commands.entity(scrap).despawn(),
        (Some((_, mut lead)), false) => {
            if *lead != wanted_lead {
                *lead = wanted_lead;
            }
        }
        (None, false) => {
            if let Some(site) = victim_site {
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
        }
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
    let Some((entity, at, body, blood, form, grounds, has_strike, prompt, in_medical)) = impostor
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
    if wants_strike && !has_strike {
        entity_commands.insert(script.strike());
    } else if !wants_strike && has_strike {
        entity_commands.remove::<CommittedStrike>();
    }
    // The same prompt on a courier and on the thing wearing one.
    let wants_prompt = !op.revealed && can_act;
    if wants_prompt && !prompt {
        entity_commands.insert(Interactable::new(script.impostor.name.clone()));
    } else if !wants_prompt && prompt {
        entity_commands.remove::<Interactable>();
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

/// Contained or escaped: the organism, its tissue, the scrap and the victim
/// leave with the arc. The case and the ice stay where they were put.
#[allow(clippy::type_complexity)]
fn clear_resolved(
    mut commands: Commands,
    state: Res<ChangelingState>,
    owned: Query<
        Entity,
        Or<(
            With<Impostor>,
            With<Victim>,
            With<TissueScrap>,
            With<ChangelingTissue>,
        )>,
    >,
) {
    if state.0.as_ref().is_some_and(Operation::resolved) {
        for entity in &owned {
            commands.entity(entity).despawn();
        }
    }
}

fn spawn_actor(commands: &mut Commands, def: &OperativeDef) -> Entity {
    let def = CrewDef {
        name: def.name.clone(),
        role: def.role.clone(),
        color: def.color,
    };
    let entity = crate::crew::spawn_crew_member(commands, &def, 0.0);
    // Never a counter visitor: this module owns where it stands and walks.
    commands.entity(entity).remove::<CrewRoute>();
    entity
}

fn spawn_impostor(commands: &mut Commands, script: &ChangelingScript, op: &Operation, cover: Vec3) {
    let entity = spawn_actor(commands, &script.impostor);
    let at = op.impostor_at.map(Vec3::from_array).unwrap_or(Vec3::new(
        cover.x,
        crate::crew::BODY_OFFSET,
        cover.z,
    ));
    let mut body = Body::default();
    body.0.apply(op.impostor_damage);
    commands
        .entity(entity)
        .remove::<crate::crew::NeedsDepartmentPlacement>()
        .insert((
            Impostor,
            body,
            Transform::from_translation(at),
            Interactable::new(script.impostor.name.clone()),
        ));
}

fn spawn_victim(commands: &mut Commands, script: &ChangelingScript, op: &Operation, site: Vec3) {
    let entity = spawn_actor(commands, &script.victim);
    let mut body = Body::default();
    body.0.apply(op.victim_damage);
    commands
        .entity(entity)
        .remove::<crate::crew::NeedsDepartmentPlacement>()
        .insert((
            Victim,
            body,
            Transform::from_translation(Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z)),
        ));
}

/// A down victim, or a down courier nobody has seen change, is a casualty
/// like anyone else: Medical collects, beds and treats them. Neither is a
/// resident, so each is lent Medical's control state for the stay and handed
/// back on discharge (`utility_ai::ReturnedOnDischarge`). A revealed
/// organism is never admitted: its tissue belongs to this module.
#[allow(clippy::type_complexity)]
fn admit_to_medical(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<ChangelingState>,
    incidents: Option<ResMut<crate::utility_ai::IncidentLedger>>,
    mut created: MessageWriter<crate::utility_ai::IncidentCreated>,
    actors: Query<
        (
            Entity,
            &Transform,
            &Body,
            Option<&Bloodstream>,
            Has<Impostor>,
        ),
        (
            Or<(With<Impostor>, With<Victim>)>,
            Without<ReturnedOnDischarge>,
            Without<Discharged>,
        ),
    >,
) {
    let (Some(op), Some(mut incidents)) = (state.0.as_ref(), incidents) else {
        return;
    };
    for (entity, transform, body, blood, impostor) in &actors {
        if able(body, blood) || (impostor && (op.revealed || op.reveal_left.is_some())) {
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
        let seed = op.campaign.0 ^ 0x4348_4c47 ^ u64::from(impostor);
        let mut control = crate::utility_ai::UtilityControlBundle::new(
            crate::utility_ai::UtilityAgent::new(seed, 0),
        );
        control.control = crate::utility_ai::ControlOwner::MedicalTransport;
        commands
            .entity(entity)
            .remove::<Errand>()
            .remove::<CommittedStrike>()
            .insert((control, ReturnedOnDischarge));
    }
}

// ---------------------------------------------------------------------------
// Presentation (every peer). Greybox: primitive shapes until the P8 assets.
// ---------------------------------------------------------------------------

#[derive(Component)]
struct FormVisual;

/// The unfolded forearm: a pale segmented limb off the right shoulder.
fn dress_forms(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    forms: Query<(Entity, &ChangelingForm), Changed<ChangelingForm>>,
    visuals: Query<(Entity, &ChildOf), With<FormVisual>>,
) {
    for (entity, form) in &forms {
        for (visual, parent) in &visuals {
            if parent.parent() == entity {
                commands.entity(visual).despawn();
            }
        }
        if !(form.changing || form.revealed) {
            continue;
        }
        // Half-unfolded while changing, fully out once changed.
        let length = if form.revealed { 0.95 } else { 0.45 };
        let material = materials.add(StandardMaterial {
            base_color: Color::srgb(0.86, 0.82, 0.72),
            perceptual_roughness: 0.7,
            ..default()
        });
        for segment in 0..3 {
            let t = segment as f32 / 3.0;
            commands.spawn((
                FormVisual,
                Mesh3d(meshes.add(Cuboid::new(0.09, length / 3.0, 0.09))),
                MeshMaterial3d(material.clone()),
                Transform::from_xyz(0.32 + t * 0.12, 0.45 - t * length, -0.08 - t * 0.15)
                    .with_rotation(Quat::from_rotation_x(-0.5 - t * 0.4)),
                Visibility::Inherited,
                ChildOf(entity),
            ));
        }
    }
}

#[derive(Component)]
struct TissueVisual(Handle<StandardMaterial>);

fn tissue_color(knot: &ChangelingTissue) -> Color {
    match knot.state {
        TissueState::Live => Color::srgb(0.78, 0.52, 0.52),
        TissueState::Stiff => Color::srgb(0.66, 0.72, 0.78),
        TissueState::Ruptured => Color::srgb(0.30, 0.18, 0.18),
    }
}

fn dress_tissue(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    added: Query<(Entity, &ChangelingTissue), Added<ChangelingTissue>>,
    changed: Query<(&ChangelingTissue, &Children), Changed<ChangelingTissue>>,
    visuals: Query<&TissueVisual>,
) {
    for (entity, knot) in &added {
        let material = materials.add(StandardMaterial {
            base_color: tissue_color(knot),
            perceptual_roughness: 0.5,
            ..default()
        });
        commands.entity(entity).insert(Visibility::default());
        commands.spawn((
            TissueVisual(material.clone()),
            Mesh3d(meshes.add(Sphere::new(0.16))),
            MeshMaterial3d(material),
            Transform::from_scale(Vec3::new(1.2, 0.7, 1.0)),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
    for (knot, children) in &changed {
        for child in children.iter() {
            if let Ok(visual) = visuals.get(child) {
                if let Some(mut material) = materials.get_mut(&visual.0) {
                    material.base_color = tissue_color(knot);
                }
            }
        }
    }
}

#[derive(Component)]
struct ItemDressed;

fn dress_items(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    cases: Query<Entity, (With<ContainmentCase>, Without<ItemDressed>)>,
    scraps: Query<Entity, (With<TissueScrap>, Without<ItemDressed>)>,
) {
    for entity in &cases {
        commands.entity(entity).insert(ItemDressed);
        crate::containers::dress_item_visual(
            &mut commands,
            entity,
            meshes.add(Cuboid::new(0.42, 0.22, 0.30)),
            materials.add(StandardMaterial {
                base_color: Color::srgb(0.62, 0.66, 0.68),
                perceptual_roughness: 0.4,
                ..default()
            }),
            "Containment case",
        );
    }
    for entity in &scraps {
        commands.entity(entity).insert(ItemDressed);
        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(0.22, 0.02, 0.14))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::srgb(0.86, 0.80, 0.72),
                perceptual_roughness: 0.8,
                ..default()
            })),
            Transform::default(),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
}

#[cfg(test)]
mod tests;
