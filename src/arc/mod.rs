//! The campaign arc: one main antagonist per save, and how a save ends.
//!
//! Until now every threat thread in this game ran forever. `antagonist` deals
//! contraband indefinitely, `security` raids indefinitely, `crisis` fires
//! indefinitely; `obsessed` and `cult` clamp at their last authored beat and
//! then repeat it. Nothing could ever be *finished*.
//!
//! This is the spine. Each save draws one main antagonist and tracks their
//! [`Campaign::plot`] — how close they are to their goal — on a 0..=100 meter
//! that the player is never shown directly. The save resolves exactly one of
//! three ways:
//!
//! - the plot reaches 100 and they get what they wanted ([`ArcOutcome::PlotSucceeded`]),
//! - they come for the lab and the chemist puts them down ([`ArcOutcome::StoppedDirectly`], see `crate::showdown`),
//! - the departments stop them on the strength of what the chemist supplied
//!   ([`ArcOutcome::StoppedByDepartments`], the counter-track below).
//!
//! **Which antagonist a save drew is hidden.** [`Reveal`] climbs from `Hidden`
//! through `Suspected` to `Named` as the plot advances, airing one authored
//! clue line per tier. That deliberately matches the philosophy
//! `crate::antagonist` already states in its own module doc — the tell is
//! ambient radio traffic, never a label on a screen.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

use chem_sim::Units;

use crate::chem_data::ChemDb;
use crate::crew::{CrewDef, CrewMember};
use crate::net::is_authority;
use crate::orders::{
    deliverable_amount, reference_category, CounterOrder, Order, OrderKind, OrderResolved, Shift,
    StationData,
};
use crate::radio::{RadioEntry, RadioLog};
use crate::shift::current_rules;
use crate::threat;
use crate::AppState;

mod debug_log;
pub mod director;
pub mod discovery;
pub(crate) mod incidents;
mod tells;
pub mod witness_visit;

pub use debug_log::header as log_header;

/// The top of the plot meter: the antagonist has what they wanted.
pub const PLOT_MAX: i32 = 100;

/// How long a minute is, for [`advance_plot`]'s drift.
const DRIFT_INTERVAL_SECONDS: f32 = 60.0;

pub struct ArcPlugin;

impl Plugin for ArcPlugin {
    fn build(&self, app: &mut App) {
        debug_log::register(app);
        director::register(app);
        tells::register(app);
        witness_visit::register(app);
        incidents::register(app);
        app.add_plugins(threat::ScriptPlugin::<ArcScript>::new(
            "data/station.arc.ron",
            "arc.ron",
        ))
        .init_resource::<ThwartedAntags>()
        .init_resource::<DriftClock>()
        .add_message::<CounterSupportApplied>()
        .add_server_message::<CampaignSync>(Channel::Ordered)
        .add_systems(
            Update,
            (
                (
                    assign_campaign,
                    advance_plot,
                    update_reveal,
                    // After the reveal, so the frame the track opens is
                    // the frame its clock arms.
                    generate_counter_orders,
                    resolve_campaign,
                    // After resolve_campaign, so a campaign that just
                    // resolved this very frame starts its cooldown timer
                    // from zero rather than being re-rolled a frame late.
                    reroll_campaign,
                    broadcast_campaign,
                    // After the broadcast, so a client that joined this
                    // frame is not also caught by the change-detection
                    // send and told twice.
                    sync_campaign_to_new_clients,
                )
                    .chain()
                    .run_if(is_authority),
                apply_campaign.run_if(in_state(ClientState::Connected)),
            )
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

/// Which main antagonist a save drew.
///
/// A named enum rather than an index into [`ArcScript::antagonists`]: the
/// index would silently re-point every existing save the first time the data
/// file is reordered, and this value is written to `progress.ron`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum AntagId {
    Cult,
    Spy,
    Changeling,
    Ai,
    Blob,
}

impl AntagId {
    pub const ALL: [AntagId; 5] = [
        AntagId::Cult,
        AntagId::Spy,
        AntagId::Changeling,
        AntagId::Ai,
        AntagId::Blob,
    ];

    /// The stable string written to the cross-save unlock file.
    pub fn key(self) -> &'static str {
        match self {
            AntagId::Cult => "Cult",
            AntagId::Spy => "Spy",
            AntagId::Changeling => "Changeling",
            AntagId::Ai => "Ai",
            AntagId::Blob => "Blob",
        }
    }

    pub fn from_key(key: &str) -> Option<AntagId> {
        AntagId::ALL.into_iter().find(|id| id.key() == key)
    }

    /// A short human name, for the menu.
    ///
    /// Deliberately not [`AntagDef::display`]: the menu runs before any asset
    /// has loaded, so it cannot read the script, and the load list still needs
    /// to be able to say which antagonist a finished save beat.
    pub fn label(self) -> &'static str {
        match self {
            AntagId::Cult => "the Cult",
            AntagId::Spy => "the Syndicate",
            AntagId::Changeling => "the Changeling",
            AntagId::Ai => "the AI",
            AntagId::Blob => "the Blob",
        }
    }
}

/// How much the station has worked out about who is behind it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub enum Reveal {
    /// Nobody has connected anything to anything.
    #[default]
    Hidden,
    /// The chatter has narrowed it to a kind of threat, not a name.
    Suspected,
    /// Named outright — it is on the standing board now.
    Named,
}

/// How an arc finished. Deliberately *not* "won"/"lost": which of these counts
/// as a win depends on which side the save is being played from — see
/// [`Campaign::player_won`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ArcOutcome {
    /// The antagonist completed its operation.
    PlotSucceeded,
    /// The showdown was won in the lab.
    StoppedDirectly,
    /// Every counter-track step was delivered.
    StoppedByDepartments,
    /// The operation was blocked, but the unidentified antagonist escaped.
    /// A partial victory: the objective is safe, nobody was caught.
    StoppedUncaught,
}

/// Which side this save is played from.
///
/// Playing as the antagonist was removed until the antagonists themselves
/// are finished. The enum stays because saves and arc history carry it; an
/// old antagonist-run save loads as a chemist career.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    #[serde(alias = "Antagonist")]
    Chemist,
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// This save's campaign.
///
/// A resource, so it does not replicate on its own — [`broadcast_campaign`]
/// and [`sync_campaign_to_new_clients`] carry it, the same shape
/// `orders::ShiftSync` and `knowledge::KnowledgeSync` already use, plus a
/// targeted send on connect that neither of those has and this needs: a guest
/// joining mid-arc must not spend up to a minute believing there is no
/// campaign at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignArc {
    #[serde(default = "default_campaign_id")]
    pub id: CampaignId,
    pub antag: AntagId,
    /// 0..=[`PLOT_MAX`]. Never shown as a number; its effects are the clue
    /// lines, the counter-track opening, and the showdown arming.
    pub plot: i32,
    /// One flag per [`AntagDef::counter_steps`] entry, in order.
    pub countered: Vec<bool>,
    pub reveal: Reveal,
    /// `Some` once the arc has resolved. The save stays playable afterwards —
    /// this only stops the arc systems and labels the save in the load list.
    pub outcome: Option<ArcOutcome>,
    pub mode: Mode,
    /// Discoverable objectives (for the Cult: wards) already neutralised, one
    /// slot per objective in the order they appeared. Kept here rather than in
    /// the ephemeral lab entities so closing the game cannot erase a ward the
    /// chemist earned. `alias` reads saves from when this was Cult-only.
    #[serde(default, alias = "cult_incidents")]
    pub objectives: Vec<bool>,
    /// Which activated objectives have received precise department intel.
    /// Parallel to `objectives`; old saves default to no reports.
    #[serde(default, alias = "cult_reported")]
    pub objective_intel: Vec<bool>,
    /// Whether `shift::record_thwarting` has already logged *this* arc's win
    /// to `saves/campaign.ron`. Lives here rather than as a session-global
    /// resource so it resets naturally with every new `Campaign` — including
    /// one [`reroll_campaign`] produces — instead of being permanently spent
    /// the first time any arc in the process's lifetime is won.
    #[serde(default)]
    pub thwarting_recorded: bool,
    /// Crew publicly identified as working for this antagonist — named by an
    /// investigation or by someone freed from them. Public on purpose: the
    /// standing board lists them so a chemist knows who to treat. Last field,
    /// because the wire format is positional.
    #[serde(default)]
    pub exposed: Vec<String>,
    /// Who owns this arc's pressure and ending. Old saves read as
    /// [`ArcLifecycle::Legacy`].
    #[serde(default)]
    pub lifecycle: ArcLifecycle,
    /// Its first witness has been to the lab and left their sample
    /// (`witness_visit`). Last field, because the wire format is positional.
    #[serde(default)]
    pub witness_came: bool,
    /// A crew member has seen it and said so, which is how the chemist hears
    /// of it. Read by the director's `known_to_player`. Last field, because
    /// the wire format is positional.
    #[serde(default)]
    pub sighted: bool,
    /// The latest actionable public lead and response for this encounter.
    #[serde(default)]
    pub(crate) incident: Option<incidents::Incident>,
}

/// Whether the shared spine or the antagonist's own module ends this arc.
///
/// A replacement module (`docs/antagonist-expansion-plan.md`) resolves its arc
/// from physical events, so the generic plot threshold must neither arm the old
/// showdown nor resolve it, and the old counter-track must not run beside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcLifecycle {
    /// Plot threshold, generic showdown and counter-track, as before.
    #[default]
    Legacy,
    /// The antagonist's own module writes the outcome through [`finish`].
    Module,
}

/// Antagonists whose own module ends their arc. The Cult still runs on the
/// shared plot/counter/showdown spine.
const REPLACEMENTS_READY: &[AntagId] = &[
    AntagId::Spy,
    AntagId::Blob,
    AntagId::Ai,
    AntagId::Changeling,
];

/// What a new or re-rolled campaign may draw from, and what the stability
/// director may bring in beside a live arc.
fn rollable(script: &Script) -> Vec<AntagId> {
    script.antagonists.iter().map(|def| def.id).collect()
}

/// Drops the rogue AI until its purge is winnable: until the chemists can
/// make an EMP and the coolant (see `rogue_ai::AiReady`). Missing means the
/// AI module is not running, so nothing is gated.
pub(crate) fn gate_ai(available: &mut Vec<AntagId>, ready: Option<&crate::rogue_ai::AiReady>) {
    if ready.is_some_and(|ready| !ready.0) {
        available.retain(|id| *id != AntagId::Ai);
    }
}

/// Which lifecycle a new arc gets.
fn lifecycle_for(antag: AntagId) -> ArcLifecycle {
    if REPLACEMENTS_READY.contains(&antag) {
        ArcLifecycle::Module
    } else {
        ArcLifecycle::Legacy
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CampaignId(pub u64);

fn default_campaign_id() -> CampaignId {
    CampaignId(1)
}

/// An arc this career has finished and replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedArc {
    pub id: CampaignId,
    pub antag: AntagId,
    pub outcome: ArcOutcome,
}

/// Collection-shaped campaign state. Current content keeps `max_active` at
/// one, while order/showdown identifiers and serialization no longer assume
/// that one is the permanent ceiling.
///
/// There is deliberately no "the" campaign: callers name the arc they mean,
/// by id, by antagonist, or by walking [`CampaignRoster::arcs`].
#[derive(Resource, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CampaignRoster {
    pub active: Vec<CampaignArc>,
    pub max_active: usize,
    /// Physical Cult damage belongs to the station, surviving arc replacement.
    pub cult_aftermath: crate::cult::aftermath::CultAftermath,
    /// Every arc this career has finished and replaced, oldest first. The
    /// live arcs' outcomes stay on them until they are replaced.
    pub completed: Vec<CompletedArc>,
    /// The id the next new arc takes. Never reused, even when several arcs
    /// end in the same frame.
    pub next_id: u64,
    // None exists only in older RON saves. An empty list is a real history:
    // undiscovered plots can finish without spending a walkthrough.
    first_incidents: Option<Vec<(AntagId, CampaignId)>>,
}

/// A saved arc as RON may hold it: older saves kept the career's history on
/// the arc itself. Read only from human-readable saves.
#[derive(Deserialize)]
struct ArcRecord {
    #[serde(default = "default_campaign_id")]
    id: CampaignId,
    antag: AntagId,
    plot: i32,
    countered: Vec<bool>,
    reveal: Reveal,
    outcome: Option<ArcOutcome>,
    #[serde(default)]
    mode: Mode,
    #[serde(default, alias = "cult_incidents")]
    objectives: Vec<bool>,
    #[serde(default, alias = "cult_reported")]
    objective_intel: Vec<bool>,
    #[serde(default)]
    thwarting_recorded: bool,
    #[serde(default)]
    history: Vec<(AntagId, Mode, ArcOutcome)>,
    #[serde(default)]
    exposed: Vec<String>,
    #[serde(default)]
    lifecycle: ArcLifecycle,
    #[serde(default)]
    witness_came: bool,
    #[serde(default)]
    sighted: bool,
    #[serde(default)]
    incident: Option<incidents::Incident>,
}

impl ArcRecord {
    fn into_arc(self) -> (CampaignArc, Vec<(AntagId, Mode, ArcOutcome)>) {
        (
            CampaignArc {
                id: self.id,
                antag: self.antag,
                plot: self.plot,
                countered: self.countered,
                reveal: self.reveal,
                outcome: self.outcome,
                mode: self.mode,
                objectives: self.objectives,
                objective_intel: self.objective_intel,
                thwarting_recorded: self.thwarting_recorded,
                exposed: self.exposed,
                lifecycle: self.lifecycle,
                witness_came: self.witness_came,
                sighted: self.sighted,
                incident: self.incident,
            },
            self.history,
        )
    }
}

/// Old saves recorded history without ids; arcs were numbered from 1 and
/// each re-roll took the next, so the n-th entry was arc n.
fn migrate_history(history: Vec<(AntagId, Mode, ArcOutcome)>) -> Vec<CompletedArc> {
    history
        .into_iter()
        .enumerate()
        .map(|(index, (antag, _, outcome))| CompletedArc {
            id: CampaignId(index as u64 + 1),
            antag,
            outcome,
        })
        .collect()
}

impl<'de> Deserialize<'de> for CampaignRoster {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // The `Compat` migration below exists to read *save files* written
        // before `active`/`max_active` existed, back when `CampaignArc`'s
        // fields sat flat on this resource — a shape that can only appear in
        // hand-editable, self-describing RON. `CampaignSync` puts this same
        // type on the replication wire too, encoded with postcard, which is
        // not self-describing: `deserialize_struct` there is a fixed-arity
        // positional read (see `postcard::Deserializer::deserialize_struct`,
        // which forwards straight to `deserialize_tuple(fields.len(), _)`),
        // so `#[serde(default)]` on `Compat`'s legacy-only fields is
        // silently meaningless: postcard demands every declared field be
        // physically present, but Serialize emits only the current shape. The result
        // was a guaranteed `Hit the end of buffer` on every join, since a
        // network peer can never have sent the flat legacy save shape in the
        // first place: nothing on the wire is a save file. Skip the
        // migration entirely for anything that isn't human-readable and read
        // the plain current shape instead.
        if !deserializer.is_human_readable() {
            #[derive(Deserialize)]
            struct Wire {
                active: Vec<CampaignArc>,
                max_active: usize,
                cult_aftermath: crate::cult::aftermath::CultAftermath,
                completed: Vec<CompletedArc>,
                next_id: u64,
                first_incidents: Option<Vec<(AntagId, CampaignId)>>,
            }
            let wire = Wire::deserialize(deserializer)?;
            return Ok(CampaignRoster {
                active: wire.active,
                max_active: wire.max_active,
                cult_aftermath: wire.cult_aftermath,
                completed: wire.completed,
                next_id: wire.next_id,
                first_incidents: wire.first_incidents,
            });
        }

        #[derive(Deserialize)]
        struct Compat {
            #[serde(default)]
            cult_aftermath: crate::cult::aftermath::CultAftermath,
            #[serde(default)]
            active: Vec<ArcRecord>,
            #[serde(default)]
            completed: Vec<CompletedArc>,
            #[serde(default)]
            next_id: u64,
            #[serde(default = "one_campaign")]
            max_active: usize,
            #[serde(default)]
            first_incidents: Option<Vec<(AntagId, CampaignId)>>,
            #[serde(default = "default_campaign_id")]
            id: CampaignId,
            #[serde(default = "default_antag")]
            antag: AntagId,
            #[serde(default)]
            plot: i32,
            #[serde(default)]
            countered: Vec<bool>,
            #[serde(default)]
            reveal: Reveal,
            #[serde(default)]
            outcome: Option<ArcOutcome>,
            #[serde(default)]
            mode: Mode,
            #[serde(default, alias = "cult_incidents")]
            objectives: Vec<bool>,
            #[serde(default, alias = "cult_reported")]
            objective_intel: Vec<bool>,
            #[serde(default)]
            thwarting_recorded: bool,
            #[serde(default)]
            history: Vec<(AntagId, Mode, ArcOutcome)>,
        }
        fn one_campaign() -> usize {
            1
        }
        fn default_antag() -> AntagId {
            AntagId::Cult
        }
        let compat = Compat::deserialize(deserializer)?;
        let mut completed = compat.completed;
        let mut roster = if !compat.active.is_empty() {
            let mut active = Vec::with_capacity(compat.active.len());
            for record in compat.active {
                let (arc, history) = record.into_arc();
                if completed.is_empty() {
                    completed = migrate_history(history);
                }
                active.push(arc);
            }
            CampaignRoster {
                active,
                max_active: compat.max_active.max(1),
                cult_aftermath: compat.cult_aftermath,
                completed,
                next_id: compat.next_id,
                first_incidents: compat.first_incidents,
            }
        } else {
            if completed.is_empty() {
                completed = migrate_history(compat.history);
            }
            CampaignRoster {
                active: vec![CampaignArc {
                    id: compat.id,
                    antag: compat.antag,
                    plot: compat.plot,
                    countered: compat.countered,
                    reveal: compat.reveal,
                    outcome: compat.outcome,
                    mode: compat.mode,
                    objectives: compat.objectives,
                    objective_intel: compat.objective_intel,
                    thwarting_recorded: compat.thwarting_recorded,
                    exposed: Vec::new(),
                    lifecycle: ArcLifecycle::Legacy,
                    witness_came: false,
                    sighted: false,
                    incident: None,
                }],
                max_active: 1,
                cult_aftermath: compat.cult_aftermath,
                completed,
                next_id: compat.next_id,
                first_incidents: compat.first_incidents,
            }
        };
        // Saves from before `next_id` existed: continue after every id used.
        let highest = roster
            .active
            .iter()
            .map(|arc| arc.id.0)
            .chain(roster.completed.iter().map(|arc| arc.id.0))
            .max()
            .unwrap_or(0);
        roster.next_id = roster.next_id.max(highest + 1);
        if roster.first_incidents.is_none() {
            let mut history = Vec::new();
            for (antag, id) in roster.completed.iter().map(|arc| (arc.antag, arc.id)).chain(
                roster.active.iter().filter(|arc| arc.outcome.is_some()).map(|arc| (arc.antag, arc.id)),
            ) {
                if !history.iter().any(|&(kind, _)| kind == antag) {
                    history.push((antag, id));
                }
            }
            roster.first_incidents = Some(history);
        }
        Ok(roster)
    }
}

impl CampaignArc {
    /// How many discoverable objectives have been neutralised. Every
    /// antagonist's showdown scales off this, so it is the one count.
    pub fn resolved_objectives(&self) -> usize {
        self.objectives.iter().filter(|done| **done).count()
    }

    /// Whether a replacement module, not the shared spine, ends this arc.
    pub fn module_owned(&self) -> bool {
        self.lifecycle == ArcLifecycle::Module
    }

    /// Whether the finished arc was a win *for the player*.
    pub fn player_won(&self) -> Option<bool> {
        Some(self.outcome? != ArcOutcome::PlotSucceeded)
    }

    /// Whether the counter-track has been completed in full.
    fn fully_countered(&self) -> bool {
        !self.countered.is_empty() && self.countered.iter().all(|done| *done)
    }

    /// Unresolved and run by the shared plot/counter/showdown spine.
    pub fn legacy_live(&self) -> bool {
        self.outcome.is_none() && !self.module_owned()
    }

    fn new(id: CampaignId, antag: AntagId, counter_steps: usize, lifecycle: ArcLifecycle) -> Self {
        CampaignArc {
            id,
            antag,
            plot: 0,
            countered: vec![false; counter_steps],
            reveal: Reveal::Hidden,
            outcome: None,
            mode: Mode::Chemist,
            objectives: Vec::new(),
            objective_intel: Vec::new(),
            thwarting_recorded: false,
            exposed: Vec::new(),
            lifecycle,
            witness_came: false,
            sighted: false,
            incident: None,
        }
    }

    /// Grows both parallel vectors to at least `len` slots, never shrinking.
    pub fn reserve_objectives(&mut self, len: usize) {
        if self.objectives.len() < len {
            self.objectives.resize(len, false);
        }
        if self.objective_intel.len() < len {
            self.objective_intel.resize(len, false);
        }
    }

    /// Marks `index` neutralised. `true` only the first time, so a caller
    /// prices its plot relief exactly once.
    pub fn resolve_objective(&mut self, index: usize) -> bool {
        self.reserve_objectives(index + 1);
        !std::mem::replace(&mut self.objectives[index], true)
    }
}

/// Existing callers keep the concise name while the serialized/resource
/// shape is now explicitly a roster.
pub type Campaign = CampaignRoster;

impl CampaignRoster {
    /// One-time conversion on load: an unresolved chemist arc saved under the
    /// old storyline, for an antagonist whose replacement has since shipped,
    /// is handed to that replacement. It starts from a fresh investigation (no
    /// reveal, no plot); `countered` is kept as the old department help, for
    /// the module to bank once as preparation (`spy`) or clear (`blob`).
    /// Resolved arcs and their history stay exactly as they were.
    pub fn adopt_replacements(&mut self) -> Vec<(CampaignId, AntagId)> {
        let mut adopted = Vec::new();
        for arc in &mut self.active {
            if arc.legacy_live()
                && arc.mode == Mode::Chemist
                && REPLACEMENTS_READY.contains(&arc.antag)
            {
                arc.lifecycle = ArcLifecycle::Module;
                arc.plot = 0;
                arc.reveal = Reveal::Hidden;
                adopted.push((arc.id, arc.antag));
            }
        }
        adopted
    }

    /// A roster holding one fresh legacy arc, id 1.
    pub fn new(antag: AntagId, mode: Mode, counter_steps: usize) -> Campaign {
        let _ = mode;
        CampaignRoster {
            active: vec![CampaignArc::new(
                default_campaign_id(),
                antag,
                counter_steps,
                ArcLifecycle::Legacy,
            )],
            max_active: 1,
            cult_aftermath: default(),
            completed: Vec::new(),
            next_id: default_campaign_id().0 + 1,
            first_incidents: Some(Vec::new()),
        }
    }

    pub(crate) fn first_incident(&self, antag: AntagId) -> Option<CampaignId> {
        self.first_incidents.as_ref()?.iter().find(|(kind, _)| *kind == antag).map(|(_, id)| *id)
    }

    pub(crate) fn remember_incident(&mut self, antag: AntagId, id: CampaignId) -> bool {
        if self.first_incident(antag).is_some() {
            return false;
        }
        self.first_incidents.get_or_insert_with(Vec::new).push((antag, id));
        true
    }

    pub(crate) fn incident_guide<'a>(&self, arc: &'a CampaignArc) -> Option<&'a incidents::Incident> {
        if arc.outcome.is_some() || self.first_incident(arc.antag) != Some(arc.id) {
            return None;
        }
        arc.incident.as_ref()
    }

    /// Every arc on the roster, resolved ones included until replaced.
    pub fn arcs(&self) -> std::slice::Iter<'_, CampaignArc> {
        self.active.iter()
    }

    pub fn arcs_mut(&mut self) -> std::slice::IterMut<'_, CampaignArc> {
        self.active.iter_mut()
    }

    pub fn active_by_id(&self, id: CampaignId) -> Option<&CampaignArc> {
        self.active.iter().find(|campaign| campaign.id == id)
    }

    pub fn active_by_id_mut(&mut self, id: CampaignId) -> Option<&mut CampaignArc> {
        self.active.iter_mut().find(|campaign| campaign.id == id)
    }

    /// This antagonist's arc, if the roster holds one. At most one per type.
    pub fn active_by_antag(&self, antag: AntagId) -> Option<&CampaignArc> {
        self.active.iter().find(|campaign| campaign.antag == antag)
    }

    pub fn active_by_antag_mut(&mut self, antag: AntagId) -> Option<&mut CampaignArc> {
        self.active
            .iter_mut()
            .find(|campaign| campaign.antag == antag)
    }

    /// This antagonist's arc when its own replacement module runs it.
    pub fn module_arc(&self, antag: AntagId) -> Option<&CampaignArc> {
        self.active_by_antag(antag).filter(|arc| arc.module_owned())
    }

    pub fn module_arc_mut(&mut self, antag: AntagId) -> Option<&mut CampaignArc> {
        self.active_by_antag_mut(antag)
            .filter(|arc| arc.module_owned())
    }

    /// The most recently started arc: what the save list names.
    pub fn newest(&self) -> Option<&CampaignArc> {
        self.active.iter().max_by_key(|arc| arc.id.0)
    }

    /// Whether any arc on the roster is still running.
    pub fn any_unresolved(&self) -> bool {
        self.active.iter().any(|arc| arc.outcome.is_none())
    }

    /// Starts a new arc with a fresh, never-reused id.
    fn begin(
        &mut self,
        antag: AntagId,
        counter_steps: usize,
        lifecycle: ArcLifecycle,
    ) -> CampaignId {
        let id = CampaignId(self.next_id);
        self.next_id += 1;
        self.active
            .push(CampaignArc::new(id, antag, counter_steps, lifecycle));
        id
    }

    /// Moves every resolved arc into the completed record.
    fn retire_resolved(&mut self) {
        let (done, live): (Vec<_>, Vec<_>) = std::mem::take(&mut self.active)
            .into_iter()
            .partition(|arc| arc.outcome.is_some());
        self.active = live;
        self.completed
            .extend(done.into_iter().map(|arc| CompletedArc {
                id: arc.id,
                antag: arc.antag,
                outcome: arc.outcome.expect("partitioned on outcome"),
            }));
    }

    /// Which antagonist, and how it went, *if the menu is allowed to say*.
    ///
    /// Reads the newest arc. `None` while it is still [`Reveal::Hidden`] and
    /// unresolved. The load list is the one surface that could hand the player
    /// the answer before they have even loaded the save, so the rule lives
    /// here — on the campaign itself — rather than being left to the menu to
    /// remember.
    pub fn menu_standing(&self) -> Option<(AntagId, Option<bool>)> {
        let arc = self.newest()?;
        if arc.reveal == Reveal::Hidden && arc.outcome.is_none() {
            return None;
        }
        Some((arc.antag, arc.player_won()))
    }

    /// The single arc a test built. Panics when the roster holds any other
    /// number: tests that mean "the arc" say so, production never may.
    #[cfg(test)]
    pub fn sole(&self) -> &CampaignArc {
        assert_eq!(self.active.len(), 1, "roster does not hold exactly one arc");
        &self.active[0]
    }

    #[cfg(test)]
    pub fn sole_mut(&mut self) -> &mut CampaignArc {
        assert_eq!(self.active.len(), 1, "roster does not hold exactly one arc");
        &mut self.active[0]
    }
}

/// Antagonists already thwarted in some earlier save on this machine.
///
/// Filled from `saves/campaign.ron` at load. Empty is the correct first-run
/// reading, and also what the headless tests get.
#[derive(Resource, Default, Clone, Debug)]
pub struct ThwartedAntags(pub Vec<AntagId>);

/// What the menu decided before the lab was built.
///
/// Absent means "roll a hidden chemist run", which is what the command-line
/// launch flags and every test get.
#[derive(Resource, Clone, Copy, Debug)]
pub struct CampaignChoice {
    /// Forced antagonist: the debug test save only. `None` for an ordinary
    /// run, where the whole point is not being told.
    pub antag: Option<AntagId>,
    /// A second forced antagonist running alongside `antag`: the debug
    /// overlap save only. Admitted only when the director accepts the pair.
    pub with: Option<AntagId>,
}

/// Accumulates sub-point drift so [`Campaign`] is only written when the
/// integer meter actually moves. Change detection drives the network send, so
/// a resource touched every frame would broadcast the campaign every frame.
#[derive(Resource, Default)]
pub struct DriftClock(f32);

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

/// `assets/data/station.arc.ron`, as written.
#[derive(Asset, TypePath, Deserialize)]
pub struct ArcScript {
    /// Plot points the antagonist gains per minute just by existing. They are
    /// working while you work; doing nothing is not neutral.
    pub drift_per_minute: i32,
    /// Gained per successful illicit delivery — you are supplying whoever is
    /// out there, whether or not you know who that is.
    pub plot_per_aid: i32,
    /// Gained when a department minor's shenanigan goes unaddressed.
    pub plot_per_ignored_shenanigan: i32,
    /// Applied per delivered counter-track step. Negative in the data; kept
    /// signed rather than subtracted at the call site so the direction is a
    /// content decision.
    pub plot_per_counter_step: i32,
    pub suspected_at: i32,
    pub named_at: i32,
    /// Where `crate::showdown` arms.
    pub showdown_at: i32,
    /// Multiplied onto the *current* legitimate order gap to space
    /// counter-track requests, the same way every other thread's own
    /// `gap_multiplier` works — so the counter-track keeps pace with the
    /// career ramp instead of becoming relatively rarer the longer you play.
    pub counter_gap_multiplier: (f32, f32),
    /// Numbers `crate::showdown` runs on. One shared block rather than
    /// per-antagonist copies: what differs between them is the *form* their
    /// confrontation takes, not how hard it hits.
    pub showdown: ShowdownTuning,
    pub antagonists: Vec<AntagDef>,
}

/// How the confrontation in `crate::showdown` behaves once it arms.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct ShowdownTuning {
    /// How long the chemist has before it is over.
    pub deadline_seconds: f32,
    /// Siege: seconds between vents.
    pub gas_every_seconds: f32,
    /// Siege: units of the harmful reagent each vent carries.
    pub gas_units: u32,
    /// Siege: how much counter-agent has to land to stop it.
    pub cure_units_needed: u32,
    /// Assailant: seconds between hits.
    pub hit_every_seconds: f32,
    /// Assailant: brute damage per hit. Well under the 100 that collapses a
    /// chemist, so the fight is a clock rather than a coin flip.
    pub hit_brute: i32,
    /// Pursuer metres per second. Below the chemist's own 4.2 m/s walk on
    /// purpose — you can back away from it, and a sprint (~6.5) loses it,
    /// but not while also standing at a ChemMaster 5000.
    pub speed: f32,
    /// How far, walking the nav graph, a pursuer can still sense its target.
    /// The target's concealment shrinks it. See `combat::run_pursuers`.
    pub leash_metres: f32,
    /// How long a pursuer stays lost before giving up and going home.
    /// Showdown finale fighters are relentless and never do.
    pub give_up_seconds: f32,
}

impl ArcScript {
    pub fn antagonist(&self, id: AntagId) -> Option<&AntagDef> {
        self.antagonists.iter().find(|def| def.id == id)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AntagDef {
    pub id: AntagId,
    /// What the station calls them once [`Reveal::Named`] is reached.
    pub display: String,
    /// What completing this antagonist's department support track means.
    /// Existing arcs retain their legacy order-only ending while active
    /// antagonist loops migrate one at a time.
    #[serde(default)]
    pub counter_role: CounterTrackRole,
    pub showdown: ShowdownForm,
    /// Aired the moment the confrontation arms — immediately, not delayed.
    pub showdown_line: String,
    /// Ordered. Delivering all of them is [`ArcOutcome::StoppedByDepartments`].
    pub counter_steps: Vec<CounterStepDef>,
    /// Aired on reaching [`Reveal::Suspected`] — narrows it to a kind of
    /// threat without naming one.
    pub suspected_line: String,
    /// The local department that noticed the clue, before Bridge is willing
    /// to make an official station-wide declaration.
    pub suspected_role: String,
    pub suspected_speaker: String,
    /// Aired on reaching [`Reveal::Named`].
    pub named_line: String,
    /// Aired when the plot reaches [`PLOT_MAX`].
    pub victory_line: String,
    /// Aired when they are stopped, either way.
    pub thwarted_line: String,
}

/// Whether a completed department track is an ending or preparation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum CounterTrackRole {
    /// Legacy behavior: every delivered step stops the antagonist.
    #[default]
    DepartmentVictory,
    /// Deliveries remain useful support but cannot end the arc themselves.
    SupportOnly,
}

/// A department support step landed for a specific campaign.
///
/// Active antagonist modules read this to turn generic deliveries into their
/// own kind of help without teaching the arc spine what a ritual mark, witness
/// or compromised machine is.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterSupportApplied {
    pub campaign: CampaignId,
    pub antag: AntagId,
    pub step: usize,
}

/// Which shape this antagonist's direct confrontation takes, and the content
/// that shape needs. See `crate::showdown`.
///
/// Each variant carries its own data rather than the two sharing one flat set
/// of fields: a siege has a map spot, a gas and a cure; an assailant has a
/// name and a colour, and neither has any use for the other's.
#[derive(Clone, Debug, Deserialize)]
pub enum ShowdownForm {
    /// The lab itself turns on you.
    Siege {
        /// Semantic map marker where the breach opens.
        spot: String,
        /// Vented into the room on a beat, through the ordinary smoke pipeline.
        gas_reagent: String,
        /// The *reference* reagent for what stops it — any member of its
        /// category counts, the same leniency an ordinary order has.
        cure_reagent: String,
    },
    /// A chemically sealed objective at an antagonist's exposed base. It
    /// shares siege hazards but its defenders are preparation, never the win
    /// condition, and it may be requested before the plot threshold.
    Ritual {
        spot: String,
        gas_reagent: String,
        cure_reagent: String,
        guard_spots: Vec<String>,
        guard_name: String,
    },
    /// A body walks in and comes for you.
    Assailant {
        /// Kept off `station.crew.ron` for the same reason every other
        /// synthetic visitor is: so the legitimate roster can never pick it.
        name: String,
        color: [f32; 3],
    },
}

#[derive(Clone, Debug, Deserialize)]
pub struct CounterStepDef {
    /// A crew role off `station.crew.ron`, exactly like every other visit
    /// def — the department asking is the department that voices it.
    pub role: String,
    /// The *reference* reagent. The spawned order is deliberately not
    /// `specific`, so `orders::reference_category` makes any member of this
    /// reagent's first category acceptable — the same leniency an ordinary
    /// request already has.
    pub reagent: String,
    pub amount: u32,
    pub plea: String,
    pub delivered_line: String,
}

/// This thread's authored script, once loaded.
pub type Script = threat::Authored<ArcScript>;

// ---------------------------------------------------------------------------
// Assignment
// ---------------------------------------------------------------------------

/// Which antagonist a fresh save should draw.
///
/// Prefers ones this machine has never beaten, so a new player meets each of
/// them before seeing a repeat, and falls back to the full roster once they
/// have all been thwarted rather than running out of game. Pure, so the
/// preference is testable without an `App` or a save file.
pub fn pick_antag(
    available: &[AntagId],
    thwarted: &[AntagId],
    rng: &mut impl Rng,
) -> Option<AntagId> {
    let unbeaten: Vec<AntagId> = available
        .iter()
        .copied()
        .filter(|id| !thwarted.contains(id))
        .collect();
    let pool = if unbeaten.is_empty() {
        available
    } else {
        &unbeaten
    };
    pool.choose(rng).copied()
}

/// Rolls this save's campaign, once, when there isn't one.
///
/// A save loaded from disk already inserted its `Campaign` in
/// `shift::load_progress`, so this only ever fires for a new one, or one saved
/// before its [`director::opening`] ended.
#[allow(clippy::too_many_arguments)]
fn assign_campaign(
    mut commands: Commands,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    thwarted: Res<ThwartedAntags>,
    choice: Option<Res<CampaignChoice>>,
    blob: Option<Res<crate::blob::Script>>,
    spy: Option<Res<crate::spy::Script>>,
    spots: Option<Res<crate::lab::CrisisSpots>>,
    ai_ready: Option<Res<crate::rogue_ai::AiReady>>,
    shift: Option<Res<crate::orders::Shift>>,
) {
    let (Some(script), None) = (script, campaign) else {
        return;
    };
    let choice = choice.map(|c| *c);
    // The director's opening holds the story back, and nothing arrives into a
    // closed lab; a forced debug save skips both.
    if choice.and_then(|c| c.antag).is_none()
        && shift
            .as_deref()
            .is_some_and(|shift| director::opening(shift) || !shift.accepting_orders)
    {
        return;
    }
    let second = choice.and_then(|c| c.with);
    // A forced pair is judged against both antagonists' authored sites, so
    // it waits for their scripts rather than passing on missing claims.
    if second.is_some() && (blob.is_none() || spy.is_none()) {
        return;
    }

    let mut available = rollable(&script);
    gate_ai(&mut available, ai_ready.as_deref());
    let antag = match choice.and_then(|c| c.antag) {
        Some(forced) => forced,
        None => {
            let Some(picked) = pick_antag(&available, &thwarted.0, &mut rand::rng()) else {
                warn!("station.arc.ron lists no antagonists — no campaign this save");
                return;
            };
            picked
        }
    };

    let steps = script
        .antagonist(antag)
        .map(|def| def.counter_steps.len())
        .unwrap_or(0);
    let lifecycle = lifecycle_for(antag);
    let mut campaign = Campaign::new(antag, Mode::Chemist, steps);
    for arc in campaign.arcs_mut() {
        arc.lifecycle = lifecycle;
    }
    // Logged, not aired: the radio must not know this yet. It goes to the
    // console because a developer needs to be able to see what a save rolled
    // without opening the save file.
    info!("campaign: {:?} ({:?})", antag, lifecycle);
    if let Some(second) = second {
        // Before the map loads there are no markers, so nothing clashes here;
        // a Blob still picks a tree clear of the first arc when it spawns.
        let spots = spots.as_deref().cloned().unwrap_or_default();
        let claims = director::claims(&spots, blob.as_deref(), None, spy.as_deref());
        match admit_pair(&script, &mut campaign, second, &claims) {
            Ok(()) => info!("campaign: {second:?} admitted alongside {antag:?}"),
            Err(why) => warn!("campaign: {second:?} refused alongside {antag:?}: {why:?}"),
        }
    }
    commands.insert_resource(campaign);
}

/// Adds a second forced arc to a fresh roster when the director accepts it
/// beside the first.
fn admit_pair(
    script: &ArcScript,
    roster: &mut CampaignRoster,
    second: AntagId,
    claims: &director::Claims,
) -> Result<(), director::Rejection> {
    let active: Vec<AntagId> = roster
        .arcs()
        .filter(|arc| arc.outcome.is_none())
        .map(|arc| arc.antag)
        .collect();
    director::candidate(second, &active, claims)?;
    let steps = script
        .antagonist(second)
        .map_or(0, |def| def.counter_steps.len());
    roster.begin(second, steps, lifecycle_for(second));
    roster.max_active = roster.max_active.max(roster.active.len());
    Ok(())
}

/// Re-rolls a resolved campaign into a fresh one, after the director's quiet
/// interval ([`director::QUIET_AFTER_RESOLUTION_SECONDS`]), so a resolved arc
/// does not sit quiet for the rest of the career. A closed lab holds it until
/// the sign goes back up.
///
/// The sibling of [`assign_campaign`], not a branch inside it — the two
/// conditions (`None` vs `Some(resolved)`) are mutually exclusive by
/// construction, so the two systems can never race over the same frame.
fn reroll_campaign(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<Campaign>>,
    thwarted: Res<ThwartedAntags>,
    ai_ready: Option<Res<crate::rogue_ai::AiReady>>,
    shift: Option<Res<crate::orders::Shift>>,
    mut cooldown: Local<Option<Timer>>,
) {
    let (Some(script), Some(mut campaign)) = (script, campaign) else {
        // No campaign at all yet (`assign_campaign` will roll one) — arm
        // fresh once a resolved one exists to actually replace.
        *cooldown = None;
        return;
    };
    // Replaces only once every arc has resolved. Admitting a second arc
    // alongside a live one is the director's job (`director`), not this one.
    if campaign.any_unresolved() {
        *cooldown = None;
        return;
    }

    let timer = cooldown.get_or_insert_with(|| {
        Timer::from_seconds(director::QUIET_AFTER_RESOLUTION_SECONDS, TimerMode::Once)
    });
    // `is_finished`, not `just_finished`: a quiet that ends while the sign is
    // down must still be finished when it goes back up.
    let closed = shift
        .as_deref()
        .is_some_and(|shift| !shift.accepting_orders);
    if !timer.tick(time.delta()).is_finished() || closed {
        return;
    }

    // Not the same antagonist straight back, unless it is the only one left.
    let ended: Vec<AntagId> = campaign.arcs().map(|arc| arc.antag).collect();
    let mut available = rollable(&script);
    gate_ai(&mut available, ai_ready.as_deref());
    if available.iter().any(|id| !ended.contains(id)) {
        available.retain(|id| !ended.contains(id));
    }
    let Some(antag) = pick_antag(&available, &thwarted.0, &mut rand::rng()) else {
        warn!("station.arc.ron lists no antagonists — cannot re-roll a campaign");
        return;
    };
    let steps = script
        .antagonist(antag)
        .map(|def| def.counter_steps.len())
        .unwrap_or(0);

    campaign.retire_resolved();
    campaign.begin(antag, steps, lifecycle_for(antag));
    // A forced debug pair is not carried into the career's next arc either.
    campaign.max_active = 1;
    *cooldown = None;

    info!("campaign re-rolled: {:?}", antag);
}

// ---------------------------------------------------------------------------
// The meter
// ---------------------------------------------------------------------------

/// Moves the plot meter, from every source that touches it.
///
/// Deliberately mode-agnostic: an illicit delivery helps the antagonist and a
/// counter step hurts them whichever side the player is on. Only
/// [`Campaign::player_won`] reads the result differently.
#[allow(clippy::too_many_arguments)]
fn advance_plot(
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<Campaign>>,
    mut drift: ResMut<DriftClock>,
    shift: Res<Shift>,
    mut resolved: MessageReader<OrderResolved>,
    mut support: MessageWriter<CounterSupportApplied>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut campaign)) = (script, campaign) else {
        resolved.clear();
        return;
    };
    if !campaign.any_unresolved() {
        resolved.clear();
        return;
    }

    // Time-based drift applies to every legacy arc: each antagonist works
    // on its own schedule.
    let mut drift_delta = 0;
    // Illicit aid helps whoever asked for it. No order carries its arc, so
    // it counts only when exactly one legacy arc could have been supplied;
    // with several it stays neutral rather than raising every hidden plot.
    let mut aid_delta = 0;

    // Drift, banked only in whole points. `Campaign` drives a network send off
    // change detection, so writing it every frame would broadcast it every
    // frame.
    //
    // Paused while the "not accepting requests" sign is down. The sign is the
    // only pacing control the player has, and it used to be a trap: it stops
    // every visitor including the counter-track's, so taking a breather shut
    // the one route to `StoppedByDepartments` while the antagonist carried on
    // working. Closing up is now genuinely neutral — you make no progress and
    // neither do they.
    if shift.accepting_orders {
        drift.0 += time.delta_secs();
        while drift.0 >= DRIFT_INTERVAL_SECONDS {
            drift.0 -= DRIFT_INTERVAL_SECONDS;
            drift_delta += script.drift_per_minute;
        }
    }

    let mut delivered_lines: Vec<String> = Vec::new();

    for report in resolved.read() {
        if !report.outcome.is_good() {
            continue;
        }
        match report.kind {
            OrderKind::Illicit => aid_delta += script.plot_per_aid,
            OrderKind::Counter => {
                if let Some((line, applied)) = apply_counter_report(&script, &mut campaign, report)
                {
                    delivered_lines.push(line);
                    support.write(applied);
                }
            }
            OrderKind::Normal | OrderKind::Crisis | OrderKind::Hostile | OrderKind::Personal => {}
        }
    }

    for line in delivered_lines.into_iter().filter(|line| !line.is_empty()) {
        radio.push(RadioEntry::new(crate::radio::RadioChannel::Common, line).positive());
    }

    // Worked out read-only first: a mutable borrow marks the campaign changed,
    // and every change is broadcast to guests.
    let supplied = aid_beneficiary(&campaign);
    let moves: Vec<(CampaignId, i32)> = campaign
        .arcs()
        .filter(|arc| arc.legacy_live())
        .map(|arc| {
            let aid = if Some(arc.id) == supplied {
                aid_delta
            } else {
                0
            };
            (arc.id, drift_delta + aid)
        })
        .filter(|(_, delta)| *delta != 0)
        .collect();
    for (id, delta) in moves {
        if let Some(arc) = campaign.active_by_id_mut(id) {
            arc.plot = (arc.plot + delta).clamp(0, PLOT_MAX);
        }
    }
}

/// The one legacy arc a generic illicit delivery can be credited to, or
/// `None` when there is no such arc or more than one.
pub(crate) fn aid_beneficiary(roster: &CampaignRoster) -> Option<CampaignId> {
    let mut live = roster.arcs().filter(|arc| arc.legacy_live());
    let only = live.next()?;
    live.next().is_none().then_some(only.id)
}

/// Applies one successful counter delivery to its owning arc. Live orders
/// always carry both the campaign and authored step; an old synthetic message
/// without identifiers goes to the unresolved arc with an outstanding step
/// for that role.
fn apply_counter_report(
    script: &ArcScript,
    roster: &mut CampaignRoster,
    report: &OrderResolved,
) -> Option<(String, CounterSupportApplied)> {
    let target_id = match report.campaign {
        Some(id) => id,
        None => {
            roster
                .arcs()
                .filter(|arc| arc.outcome.is_none())
                .find(|arc| {
                    script.antagonist(arc.antag).is_some_and(|def| {
                        def.counter_steps.iter().enumerate().any(|(index, step)| {
                            step.role == report.role && arc.countered.get(index) == Some(&false)
                        })
                    })
                })?
                .id
        }
    };
    let campaign = roster.active_by_id_mut(target_id)?;
    if campaign.outcome.is_some() {
        return None;
    }
    let def = script.antagonist(campaign.antag)?;
    let index = match report.counter_step {
        Some(index)
            if def.counter_steps.get(index).is_some()
                && campaign.countered.get(index).copied() == Some(false) =>
        {
            index
        }
        Some(_) => return None,
        None => {
            def.counter_steps
                .iter()
                .enumerate()
                .find(|(index, step)| {
                    step.role == report.role
                        && campaign.countered.get(*index).copied() == Some(false)
                })?
                .0
        }
    };
    *campaign.countered.get_mut(index)? = true;
    if def.counter_role == CounterTrackRole::DepartmentVictory && !campaign.module_owned() {
        campaign.plot = (campaign.plot + script.plot_per_counter_step).clamp(0, PLOT_MAX);
    }
    // A replacement module airs its own acknowledgement; the legacy line
    // describes a storyline that no longer runs.
    let line = if campaign.module_owned() {
        String::new()
    } else {
        def.counter_steps[index].delivered_line.clone()
    };
    Some((
        line,
        CounterSupportApplied {
            campaign: campaign.id,
            antag: campaign.antag,
            step: index,
        },
    ))
}

/// Moves the plot from outside this module.
///
/// Public because the sources that are not `OrderResolved`-shaped live in the
/// modules that own them — a main antagonist's own thread advancing, a
/// department minor being left to get on with it — and inverting that would
/// mean this module having to know about all of them. A resolved arc ignores
/// everything, which is the invariant worth having in one place.
pub fn nudge_plot(campaign: &mut CampaignArc, delta: i32) {
    if campaign.outcome.is_some() {
        return;
    }
    campaign.plot = (campaign.plot + delta).clamp(0, PLOT_MAX);
}

/// Raises the plot when a department minor is left to get on with it. Like
/// illicit aid, it helps the one legacy arc that could be exploiting it, or
/// nobody.
pub fn note_ignored_shenanigan(script: &ArcScript, campaign: &mut Campaign) {
    if let Some(arc) = aid_beneficiary(campaign).and_then(|id| campaign.active_by_id_mut(id)) {
        nudge_plot(arc, script.plot_per_ignored_shenanigan);
    }
}

// ---------------------------------------------------------------------------
// The counter-track
// ---------------------------------------------------------------------------

/// The clock between counter-track requests.
///
/// Only armed once the track opens, so a save that never reaches
/// [`Reveal::Suspected`] never pays for a timer it will not use.
#[derive(Resource)]
struct CounterSpawner {
    timer: Timer,
}

/// Sends the next department in to ask for what they have worked out they need.
///
/// The seventh instance of this codebase's standard threat-module spawner, and
/// deliberately the least original: a crew member off the ordinary roster, an
/// ordinary [`Order`], the ordinary counter/window pipeline. The only new part
/// is the [`CounterOrder`] marker, which is what lets [`advance_plot`] tell a
/// department's countermeasure from any other delivery.
///
/// The order is **not** `specific`, so `orders::reference_category` derives the
/// accepted category from the step's reference reagent — any member of it
/// resolves the step, exactly like an ordinary request.
#[allow(clippy::too_many_arguments)]
fn generate_counter_orders(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    station: Option<Res<StationData>>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    mut spawner: Option<ResMut<CounterSpawner>>,
    shift: Res<Shift>,
    active: Query<(), With<CounterOrder>>,
    waiting: Query<&CrewMember, crate::crew::NotResident>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let (Some(station), Some(script), Some(roster)) = (station, script, campaign) else {
        return;
    };
    // The track only exists once the station has worked out enough to know
    // what to ask for, and stops the moment the arc is over either way. A
    // replacement module asks for its own support; the legacy steps' prose
    // describes a storyline that no longer runs. With several legacy arcs
    // open, the oldest asks first: the track is one sequence at a time.
    let Some(campaign) = roster
        .arcs()
        .filter(|arc| arc.legacy_live() && arc.reveal >= Reveal::Suspected)
        .min_by_key(|arc| arc.id.0)
    else {
        return;
    };
    // Never two at once — the track is a sequence, not a queue.
    //
    // Deliberately *not* gated on `shift.accepting_orders`, unlike every other
    // spawner in the game. A department that has worked out what it needs to
    // stop the thing killing the station is not ordinary counter traffic, and
    // making the closed sign shut off the player's only route to
    // `StoppedByDepartments` turned the one pacing control they have into a
    // trap. `advance_plot` pauses the drift for the same reason, so closing up
    // stalls neither side.
    if !active.is_empty() {
        return;
    }

    let Some(spawner) = spawner.as_mut() else {
        // First arm, the frame the track opens.
        commands.insert_resource(CounterSpawner {
            timer: Timer::from_seconds(FIRST_COUNTER_SECONDS, TimerMode::Once),
        });
        return;
    };
    if !spawner.timer.tick(time.delta()).just_finished() {
        return;
    }

    let mut rng = rand::rng();
    let rules = current_rules(&station.config, &shift);
    spawner.timer = threat::roll_next_gap(&mut rng, &rules, script.counter_gap_multiplier);

    let Some(def) = script.antagonist(campaign.antag) else {
        return;
    };
    // Always the lowest outstanding index. `advance_plot` resolves a delivery
    // by finding the lowest outstanding step with a matching role, so the two
    // agree by construction as long as only one is ever live at a time —
    // which the `active` check above is what guarantees.
    let Some((step_index, step)) = def
        .counter_steps
        .iter()
        .enumerate()
        .find(|(index, _)| campaign.countered.get(*index).copied() == Some(false))
    else {
        return;
    };
    let Some(reagent) = db.reagents.id_of(&step.reagent) else {
        warn!("counter step names unknown reagent '{}'", step.reagent);
        return;
    };

    let candidates: Vec<&CrewDef> = station
        .crew
        .iter()
        .filter(|def| def.role == step.role)
        .collect();
    let Some(crew_def) = candidates.choose(&mut rng).copied() else {
        warn!(
            "no crew member with role '{}' to ask for a countermeasure",
            step.role
        );
        return;
    };

    // Generous, and its own range rather than the difficulty ramp's: a
    // counter step is the ending the player is working toward, and losing one
    // to a clock they never saw would be the worst possible way to lose it.
    let patience = rng.random_range(COUNTER_PATIENCE_SECONDS.0..=COUNTER_PATIENCE_SECONDS.1);
    let Some(mut context) = intake.admit_for(
        crate::order_intake::RequestSource::Counter,
        &crew_def.name,
        &mut spawner.timer,
        campaign.id,
    ) else {
        return;
    };
    // Saved with an accepted order, so a reload can put the step back.
    context.step = Some(step_index);
    let lane = waiting.iter().count() as f32 * 0.95;
    let Some(crew) =
        crate::crew::recall_or_spawn_crew_member(&mut commands, &mut residents, crew_def, lane)
    else {
        intake.cancel_admission(&crew_def.name);
        return;
    };

    let want_label = reference_category(&db, reagent)
        .map(|cat| cat.want_phrase().to_string())
        .unwrap_or_else(|| db.reagents.get(reagent).name.clone());
    let amount = deliverable_amount(&db, reagent, Units::whole(step.amount as i32));
    commands.entity(crew).insert((
        crate::order_intake::PendingOrder::new(
            Order {
                reagent,
                specific: false,
                minimum_purity: 0.0,
                amount,
                plea: step.plea.clone(),
                patience,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            },
            context,
        ),
        CounterOrder {
            campaign: campaign.id,
            step: step_index,
        },
        crate::interaction::Interactable::new("Waiting to speak"),
    ));

    info!(
        "counter-track: {} ({}) wants {} {}",
        crew_def.name, crew_def.role, amount, want_label
    );
}

/// How long after the track opens the first department turns up. Short — the
/// counter-track opening is the game telling the player there is something
/// they can *do*, and a long silence after that reads as nothing having
/// happened.
const FIRST_COUNTER_SECONDS: f32 = 20.0;

/// A counter step's deadline. Much longer than an ordinary order's, because
/// this is a route to an ending and may need a synthesis the player has not
/// done before.
const COUNTER_PATIENCE_SECONDS: (f32, f32) = (150.0, 240.0);

// ---------------------------------------------------------------------------
// The reveal
// ---------------------------------------------------------------------------

/// Climbs `Hidden → Suspected → Named` and airs one line on each step.
///
/// Monotonic on purpose: delivering a counter step pushes the plot back down,
/// but the station does not *un-work-out* what it already worked out.
fn update_reveal(
    script: Option<Res<Script>>,
    campaign: Option<ResMut<Campaign>>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        return;
    };
    // Found read-only first, so a quiet frame never marks the campaign changed.
    let due: Vec<CampaignId> = roster
        .arcs()
        .filter(|arc| arc.outcome.is_none() && reached(&script, arc.plot) > arc.reveal)
        .map(|arc| arc.id)
        .collect();
    for id in due {
        if let Some(entry) = roster
            .active_by_id_mut(id)
            .and_then(|campaign| reveal_step(&script, campaign))
        {
            radio.push(entry);
        }
    }
}

/// The reveal tier a plot value has earned.
fn reached(script: &ArcScript, plot: i32) -> Reveal {
    if plot >= script.named_at {
        Reveal::Named
    } else if plot >= script.suspected_at {
        Reveal::Suspected
    } else {
        Reveal::Hidden
    }
}

/// Moves one arc a tier up the reveal if its plot has earned it, and returns
/// the line to air.
fn reveal_step(script: &ArcScript, campaign: &mut CampaignArc) -> Option<RadioEntry> {
    if reached(script, campaign.plot) <= campaign.reveal {
        return None;
    }

    // Step one tier at a time, so a single large jump still airs the line the
    // player would otherwise never see.
    let next = match campaign.reveal {
        Reveal::Hidden => Reveal::Suspected,
        Reveal::Suspected => Reveal::Named,
        Reveal::Named => return None,
    };
    campaign.reveal = next;
    // A replacement module airs its own world-driven lines.
    if campaign.module_owned() {
        return None;
    }

    // The reveal itself climbs whether or not the antagonist is authored —
    // same reasoning as `advance_plot`'s: a missing entry in `station.arc.ron`
    // should cost the *line*, not stall the whole arc at `Hidden` with the
    // counter-track permanently shut behind it.
    let def = script.antagonist(campaign.antag)?;
    let line = match next {
        Reveal::Suspected => def.suspected_line.clone(),
        Reveal::Named => def.named_line.clone(),
        Reveal::Hidden => return None,
    };

    // Immediate rather than `PendingBroadcasts::push_delayed`: ordinary
    // chatter is delayed to feel like news arriving, but this is the station
    // realising something, and it should land when it happens.
    let entry = match next {
        Reveal::Named => RadioEntry::new(crate::radio::RadioChannel::Bridge, line)
            .speaker("Duty Officer")
            .negative()
            .station_wide(),
        Reveal::Suspected => RadioEntry::new(crate::radio::channel_for(&def.suspected_role), line)
            .speaker(&def.suspected_speaker)
            .negative(),
        Reveal::Hidden => unreachable!(),
    };
    Some(entry)
}

// ---------------------------------------------------------------------------
// The endings
// ---------------------------------------------------------------------------

/// Closes the arc the moment any of its three conditions is met.
///
/// [`ArcOutcome::StoppedDirectly`] is not decided here — `crate::showdown`
/// writes it directly, since only it knows how its own fight went.
fn resolve_campaign(
    script: Option<Res<Script>>,
    campaign: Option<ResMut<Campaign>>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        return;
    };
    // Only a replacement module's validated physical outcome ends its arc.
    // Found read-only first, so a quiet frame never marks the campaign changed.
    let ending: Vec<(CampaignId, ArcOutcome)> = roster
        .arcs()
        .filter(|arc| arc.legacy_live())
        .filter_map(|campaign| {
            let def = script.antagonist(campaign.antag)?;
            if campaign.plot >= PLOT_MAX && !matches!(def.showdown, ShowdownForm::Ritual { .. }) {
                Some((campaign.id, ArcOutcome::PlotSucceeded))
            } else if def.counter_role == CounterTrackRole::DepartmentVictory
                && campaign.fully_countered()
            {
                Some((campaign.id, ArcOutcome::StoppedByDepartments))
            } else {
                None
            }
        })
        .collect();
    for (id, outcome) in ending {
        if let Some(campaign) = roster.active_by_id_mut(id) {
            finish(&script, campaign, outcome, &mut radio);
        }
    }
}

/// Writes an outcome and airs its closing line, once.
///
/// Public so `crate::showdown` can end an arc it won or lost without
/// duplicating the "which line, and don't do it twice" rule.
pub fn finish(
    script: &ArcScript,
    campaign: &mut CampaignArc,
    outcome: ArcOutcome,
    radio: &mut RadioLog,
) {
    finish_with_line(script, campaign, outcome, radio, None);
}

/// [`finish`], airing a replacement module's own closing line instead of the
/// legacy one when it has one.
pub fn finish_with_line(
    script: &ArcScript,
    campaign: &mut CampaignArc,
    outcome: ArcOutcome,
    radio: &mut RadioLog,
    line: Option<&str>,
) {
    if campaign.outcome.is_some() {
        return;
    }
    campaign.outcome = Some(outcome);
    // A resolved arc should read as resolved, whichever way it went: the plot
    // meter is pinned so nothing downstream sees a half-finished campaign.
    if outcome == ArcOutcome::PlotSucceeded {
        campaign.plot = PLOT_MAX;
    }

    let Some(def) = script.antagonist(campaign.antag) else {
        return;
    };
    let won = campaign.player_won().unwrap_or(false);
    let text = match line {
        Some(line) => line.to_string(),
        None if outcome == ArcOutcome::PlotSucceeded => def.victory_line.clone(),
        None => def.thwarted_line.clone(),
    };
    let entry = RadioEntry::new(crate::radio::RadioChannel::Bridge, text)
        .speaker("Duty Officer")
        .station_wide();
    radio.push(if won {
        entry.positive()
    } else {
        entry.negative()
    });
    info!(
        "campaign resolved: {outcome:?} ({})",
        if won { "win" } else { "loss" }
    );
}

// ---------------------------------------------------------------------------
// Gating
// ---------------------------------------------------------------------------

/// Run condition: this save drew `id`, and its arc is still live.
///
/// What a main antagonist's own module hangs off, so the Cult's ritual thread
/// is silent in a save that drew the Spy. Department minors deliberately do
/// **not** use this — they run in every save.
pub fn is_active(id: AntagId) -> impl Fn(Option<Res<Campaign>>) -> bool + Clone {
    move |campaign: Option<Res<Campaign>>| {
        campaign.is_some_and(|c| {
            c.active_by_antag(id)
                .is_some_and(|arc| arc.outcome.is_none())
        })
    }
}

// ---------------------------------------------------------------------------
// Replication
// ---------------------------------------------------------------------------

/// The campaign, on the wire.
#[derive(Message, Serialize, Deserialize)]
pub struct CampaignSync(Campaign);

fn broadcast_campaign(
    campaign: Option<Res<Campaign>>,
    mut outgoing: MessageWriter<ToClients<CampaignSync>>,
) {
    let Some(campaign) = campaign else {
        return;
    };
    if !campaign.is_changed() {
        return;
    }
    outgoing.write(ToClients {
        // The host holds the authoritative copy; echoing to it would overwrite
        // the original with a copy of itself.
        targets: SendTargets::CLIENTS_ONLY,
        message: CampaignSync(campaign.clone()),
    });
}

/// Sends the campaign to whoever just joined.
///
/// Change detection alone is not enough here, and this is the exact bug shape
/// this project keeps hitting: the plot meter changes at most once a minute,
/// so a guest joining mid-arc would spend up to a minute with no campaign at
/// all — no standing-board entry, no alert lighting — and nothing would look
/// broken enough to notice.
///
/// Keyed on `AuthorizedClient` rather than `ConnectedClient` for the same
/// reason `player::spawn_joining_chemists` is: replicon drops targeted
/// messages until the client's protocol hash has been checked.
fn sync_campaign_to_new_clients(
    campaign: Option<Res<Campaign>>,
    joined: Query<Entity, Added<AuthorizedClient>>,
    mut outgoing: MessageWriter<ToClients<CampaignSync>>,
) {
    let Some(campaign) = campaign else {
        return;
    };
    for client in &joined {
        outgoing.write(ToClients {
            targets: SendTargets::Single(ClientId::Client(client)),
            message: CampaignSync(campaign.clone()),
        });
    }
}

/// Installs the campaign on a guest.
///
/// `insert_resource` rather than `ResMut`, because on a guest this resource
/// does not exist until the first sync arrives — `assign_campaign` is
/// authority-gated and never runs there.
fn apply_campaign(mut commands: Commands, mut incoming: MessageReader<CampaignSync>) {
    for sync in incoming.read() {
        commands.insert_resource(sync.0.clone());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uncaught_prevention_is_a_win_and_preserves_existing_outcome_encodings() {
        use super::{AntagId, ArcOutcome, Campaign, Mode};
        for (outcome, tag) in [
            (ArcOutcome::PlotSucceeded, 0),
            (ArcOutcome::StoppedDirectly, 1),
            (ArcOutcome::StoppedByDepartments, 2),
            (ArcOutcome::StoppedUncaught, 3),
        ] {
            let bytes = postcard::to_allocvec(&outcome).unwrap();
            assert_eq!(bytes, vec![tag]);
            assert_eq!(postcard::from_bytes::<ArcOutcome>(&bytes).unwrap(), outcome);
        }
        let mut campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 4);
        campaign.sole_mut().outcome = Some(ArcOutcome::StoppedUncaught);
        assert_eq!(campaign.sole().player_won(), Some(true));
        let bytes = postcard::to_allocvec(&campaign).unwrap();
        assert_eq!(postcard::from_bytes::<Campaign>(&bytes).unwrap(), campaign);
        let saved = ron::to_string(&campaign).unwrap();
        assert_eq!(ron::from_str::<Campaign>(&saved).unwrap(), campaign);
    }

    use super::*;
    use crate::orders::Outcome;
    use std::time::Duration;

    fn script() -> ArcScript {
        ron::from_str(include_str!("../../assets/data/station.arc.ron"))
            .expect("station.arc.ron should parse")
    }

    /// Just enough world to drive the meter: no renderer, no orders, no crew.
    fn arc_app(antag: AntagId) -> App {
        let steps = script()
            .antagonist(antag)
            .map(|def| def.counter_steps.len())
            .unwrap_or(0);
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .insert_resource(Campaign::new(antag, Mode::Chemist, steps))
            .init_resource::<DriftClock>()
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .init_resource::<ThwartedAntags>()
            // `advance_plot` reads the accepting-orders sign to decide whether
            // the drift runs at all — the sign now starts down by default, so
            // this test app opens it explicitly.
            .insert_resource(Shift {
                accepting_orders: true,
                ..Default::default()
            })
            .add_message::<OrderResolved>()
            .add_message::<CounterSupportApplied>()
            .add_systems(
                Update,
                (
                    advance_plot,
                    update_reveal,
                    resolve_campaign,
                    reroll_campaign,
                )
                    .chain(),
            );
        app
    }

    fn close_the_sign(app: &mut App) {
        app.world_mut().resource_mut::<Shift>().accepting_orders = false;
    }

    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    fn resolve(app: &mut App, role: &str, kind: OrderKind, outcome: Outcome) {
        app.world_mut().write_message(OrderResolved {
            name: "Someone".to_string(),
            role: role.to_string(),
            reagent: None,
            category: None,
            outcome,
            kind,
            quality: None,
            development: false,
            campaign: None,
            counter_step: None,
        });
        app.update();
    }

    fn plot(app: &App) -> i32 {
        app.world().resource::<Campaign>().sole().plot
    }

    fn lose_cult_finale(app: &mut App) {
        app.world_mut().resource_scope(|world, mut roster: Mut<Campaign>| {
            finish(
                &script(),
                roster.active_by_antag_mut(AntagId::Cult).unwrap(),
                ArcOutcome::PlotSucceeded,
                &mut world.resource_mut::<RadioLog>(),
            );
        });
    }

    // -- the meter ---------------------------------------------------------

    #[test]
    fn the_plot_drifts_upward_on_its_own() {
        // Doing nothing is not neutral — they are working while you work.
        let mut app = arc_app(AntagId::Cult);
        let per_minute = app.world().resource::<Script>().drift_per_minute;

        advance(&mut app, 60.0);

        assert_eq!(plot(&app), per_minute);
    }

    #[test]
    fn drift_below_a_whole_point_never_rewrites_the_campaign() {
        // `Campaign` drives a network send off change detection. A resource
        // touched every frame would broadcast the whole campaign every frame.
        let mut app = arc_app(AntagId::Cult);
        app.update();
        let before = app.world().resource_ref::<Campaign>().last_changed();

        advance(&mut app, 1.0);

        assert_eq!(
            app.world().resource_ref::<Campaign>().last_changed(),
            before,
            "a sub-minute tick must not mark the campaign changed"
        );
    }

    #[test]
    fn closing_the_sign_stops_the_drift() {
        // The sign is the only pacing control the player has. While it also
        // shut off the counter-track, taking a breather was strictly bad: the
        // antagonist kept working and the one route to stopping them was
        // closed. Closing up is now neutral on both sides.
        let mut app = arc_app(AntagId::Cult);
        close_the_sign(&mut app);

        advance(&mut app, 60.0 * 5.0);

        assert_eq!(plot(&app), 0, "the plot must not creep up while closed");
    }

    #[test]
    fn reopening_starts_the_drift_again() {
        let mut app = arc_app(AntagId::Cult);
        let per_minute = app.world().resource::<Script>().drift_per_minute;
        close_the_sign(&mut app);
        advance(&mut app, 60.0);

        app.world_mut().resource_mut::<Shift>().accepting_orders = true;
        advance(&mut app, 60.0);

        assert_eq!(
            plot(&app),
            per_minute,
            "exactly the open minute should have counted"
        );
    }

    #[test]
    fn an_unauthored_antagonist_still_drifts() {
        // This used to be a `let ... else { return; }` above the plot write, so
        // a campaign whose antagonist had no entry in `station.arc.ron` froze
        // the meter at zero forever and the arc could never resolve at all.
        let mut app = arc_app(AntagId::Cult);
        let per_minute = app.world().resource::<Script>().drift_per_minute;
        // A script with the roster emptied out — the shape a content bug takes.
        let mut stripped = script();
        stripped.antagonists.clear();
        app.insert_resource(threat::Authored(stripped));

        advance(&mut app, 60.0);

        assert_eq!(
            plot(&app),
            per_minute,
            "a missing definition should cost the counter-track, not the arc"
        );
    }

    #[test]
    fn a_successful_illicit_delivery_helps_them() {
        let mut app = arc_app(AntagId::Cult);
        let per_aid = app.world().resource::<Script>().plot_per_aid;

        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Success);

        assert_eq!(plot(&app), per_aid);
    }

    #[test]
    fn a_botched_illicit_delivery_helps_nobody() {
        let mut app = arc_app(AntagId::Cult);

        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Wrong);
        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Expired);

        assert_eq!(plot(&app), 0);
    }

    #[test]
    fn an_ordinary_delivery_never_touches_the_meter() {
        let mut app = arc_app(AntagId::Cult);

        resolve(&mut app, "Medical", OrderKind::Normal, Outcome::Success);
        resolve(&mut app, "Medical", OrderKind::Crisis, Outcome::Success);

        assert_eq!(plot(&app), 0);
    }

    #[test]
    fn identified_counter_deliveries_only_touch_their_own_arc() {
        let script = script();
        let mut first = Campaign::new(AntagId::Cult, Mode::Chemist, 2);
        first.sole_mut().id = CampaignId(41);
        first.sole_mut().plot = 30;
        let mut second = Campaign::new(AntagId::Spy, Mode::Chemist, 2)
            .active
            .pop()
            .unwrap();
        second.id = CampaignId(42);
        second.plot = 30;
        first.active.push(second);
        first.max_active = 2;

        let report = OrderResolved {
            name: "Engineer".to_string(),
            role: "Engineering".to_string(),
            reagent: None,
            category: None,
            outcome: Outcome::Success,
            kind: OrderKind::Counter,
            quality: None,
            development: false,
            campaign: Some(CampaignId(42)),
            counter_step: Some(0),
        };
        assert!(apply_counter_report(&script, &mut first, &report).is_some());

        let cult = first.active_by_id(CampaignId(41)).unwrap();
        let spy = first.active_by_id(CampaignId(42)).unwrap();
        assert_eq!(cult.countered, vec![false, false]);
        assert_eq!(cult.plot, 30);
        assert!(spy.countered[0]);
        assert_eq!(spy.plot, (30 + script.plot_per_counter_step).max(0));
    }

    #[test]
    fn a_legacy_singular_campaign_deserializes_as_a_one_entry_roster() {
        let legacy = Campaign::new(AntagId::Blob, Mode::Chemist, 3)
            .active
            .pop()
            .unwrap();
        let text = ron::to_string(&legacy).unwrap();
        let roster: CampaignRoster = ron::from_str(&text).unwrap();
        assert_eq!(roster.active, vec![legacy]);
        assert_eq!(roster.max_active, 1);
    }

    #[test]
    fn saves_from_before_objectives_were_generic_keep_their_wards() {
        let mut campaign = Campaign::new(AntagId::Cult, Mode::Chemist, 4);
        campaign.sole_mut().objectives = vec![true, false, true];
        campaign.sole_mut().objective_intel = vec![false, true, false];
        let current = ron::to_string(&campaign).unwrap();
        let legacy = current
            .replace("objectives:", "cult_incidents:")
            .replace("objective_intel:", "cult_reported:");
        assert_ne!(legacy, current);
        let roster: CampaignRoster = ron::from_str(&legacy).unwrap();
        assert_eq!(roster, campaign);

        // The flat pre-roster shape reads the old names too.
        let flat = ron::to_string(&campaign.active[0])
            .unwrap()
            .replace("objectives:", "cult_incidents:")
            .replace("objective_intel:", "cult_reported:");
        let roster: CampaignRoster = ron::from_str(&flat).unwrap();
        assert_eq!(roster.sole().objectives, vec![true, false, true]);
        assert_eq!(roster.sole().objective_intel, vec![false, true, false]);
    }

    #[test]
    fn resolving_an_objective_counts_once_and_grows_both_slots() {
        let mut campaign = Campaign::new(AntagId::Cult, Mode::Chemist, 4);
        assert!(campaign.sole_mut().resolve_objective(3));
        assert!(!campaign.sole_mut().resolve_objective(3));
        assert_eq!(campaign.sole().objectives, vec![false, false, false, true]);
        assert_eq!(campaign.sole().objective_intel.len(), 4);
        assert_eq!(campaign.sole().resolved_objectives(), 1);
        campaign.sole_mut().reserve_objectives(2);
        assert_eq!(
            campaign.sole().objectives.len(),
            4,
            "reserving never shrinks"
        );
    }

    #[test]
    fn campaign_roster_round_trips_through_the_actual_wire_format() {
        // Pins the bug `CampaignSync` shipped with: this type's `Deserialize`
        // is hand-written to migrate old *save files* (self-describing RON,
        // where a `#[serde(default)]` field is allowed to simply be absent)
        // into the current `active`/`max_active` shape. `CampaignSync` sends
        // this same type over the replication wire too, encoded with
        // postcard — not self-describing, so `deserialize_struct` there is a
        // fixed-arity positional read that has no concept of a defaulted or
        // missing field. Every host a guest joined logged "Hit the end of
        // buffer, expected more data" and silently dropped the campaign,
        // because the migration path was reading eleven fields postcard was
        // never going to supply. RON alone cannot catch this — only actually
        // going through postcard does.
        let campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 2);
        let bytes = postcard::to_allocvec(&campaign).expect("postcard serialize");
        let roster: CampaignRoster = postcard::from_bytes(&bytes).expect("postcard deserialize");
        assert_eq!(roster, campaign);
    }

    // -- several arcs on one roster (plan M1) ------------------------------

    /// `arc_app`'s Cult arc plus a second legacy arc.
    fn two_arc_app() -> App {
        let mut app = arc_app(AntagId::Cult);
        let steps = script()
            .antagonist(AntagId::Changeling)
            .map_or(0, |def| def.counter_steps.len());
        app.world_mut().resource_mut::<Campaign>().begin(
            AntagId::Changeling,
            steps,
            ArcLifecycle::Legacy,
        );
        app
    }

    fn plots(app: &App) -> Vec<i32> {
        app.world()
            .resource::<Campaign>()
            .arcs()
            .map(|arc| arc.plot)
            .collect()
    }

    #[test]
    fn drift_moves_every_legacy_arc() {
        let mut app = two_arc_app();
        advance(&mut app, DRIFT_INTERVAL_SECONDS + 0.01);
        let drift = script().drift_per_minute;
        assert_eq!(plots(&app), vec![drift, drift]);
    }

    #[test]
    fn illicit_aid_with_two_possible_beneficiaries_moves_neither() {
        let mut app = two_arc_app();
        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Success);
        assert_eq!(plots(&app), vec![0, 0], "no order says whose aid it was");
    }

    #[test]
    fn illicit_aid_reaches_the_one_legacy_arc_beside_a_module_arc() {
        let mut app = arc_app(AntagId::Cult);
        app.world_mut()
            .resource_mut::<Campaign>()
            .begin(AntagId::Spy, 0, ArcLifecycle::Module);
        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Success);
        assert_eq!(plots(&app), vec![script().plot_per_aid, 0]);
    }

    #[test]
    fn a_counter_delivery_lands_on_the_arc_it_names() {
        let mut app = arc_app(AntagId::Cult);
        let steps = script()
            .antagonist(AntagId::Spy)
            .map_or(0, |def| def.counter_steps.len());
        let spy = app.world_mut().resource_mut::<Campaign>().begin(
            AntagId::Spy,
            steps,
            ArcLifecycle::Legacy,
        );
        let role = script().antagonist(AntagId::Spy).unwrap().counter_steps[0]
            .role
            .clone();
        app.world_mut().write_message(OrderResolved {
            name: "Someone".to_string(),
            role,
            reagent: None,
            category: None,
            outcome: Outcome::Success,
            kind: OrderKind::Counter,
            quality: None,
            development: false,
            campaign: Some(spy),
            counter_step: Some(0),
        });
        app.update();
        let roster = app.world().resource::<Campaign>();
        assert!(roster.active_by_id(spy).unwrap().countered[0]);
        assert!(
            roster
                .active_by_antag(AntagId::Cult)
                .unwrap()
                .countered
                .iter()
                .all(|done| !done),
            "the other arc's track is untouched"
        );
    }

    #[test]
    fn an_arc_at_the_plot_maximum_ends_alone() {
        let mut app = two_arc_app();
        app.world_mut()
            .resource_mut::<Campaign>()
            .active_by_antag_mut(AntagId::Changeling)
            .unwrap()
            .plot = PLOT_MAX;
        app.update();
        let roster = app.world().resource::<Campaign>();
        let outcomes: Vec<_> = roster.arcs().map(|arc| arc.outcome).collect();
        assert_eq!(outcomes, vec![None, Some(ArcOutcome::PlotSucceeded)]);
    }

    #[test]
    fn arcs_ending_in_one_frame_keep_distinct_ids_and_the_next_is_new() {
        let mut app = two_arc_app();
        for arc in app.world_mut().resource_mut::<Campaign>().arcs_mut() {
            arc.plot = PLOT_MAX;
        }
        lose_cult_finale(&mut app);
        app.update();
        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
        let roster = app.world().resource::<Campaign>();
        let done: Vec<_> = roster.completed.iter().map(|arc| arc.id).collect();
        assert_eq!(done, vec![CampaignId(1), CampaignId(2)]);
        let fresh: Vec<_> = roster.arcs().map(|arc| arc.id).collect();
        assert_eq!(
            fresh,
            vec![CampaignId(3)],
            "never reuses a finished arc's id"
        );
        assert_eq!(roster.next_id, 4);
    }

    #[test]
    fn an_old_save_moves_arc_history_to_the_roster_and_keeps_ids_unique() {
        let old = "(active: [(id: (3), antag: Blob, plot: 5, countered: [], reveal: Hidden, \
                   outcome: None, mode: Chemist, history: [(Cult, Chemist, PlotSucceeded), \
                   (Spy, Chemist, StoppedDirectly)])], max_active: 1)";
        let roster: CampaignRoster = ron::from_str(old).unwrap();
        assert_eq!(
            roster.completed,
            vec![
                CompletedArc {
                    id: CampaignId(1),
                    antag: AntagId::Cult,
                    outcome: ArcOutcome::PlotSucceeded,
                },
                CompletedArc {
                    id: CampaignId(2),
                    antag: AntagId::Spy,
                    outcome: ArcOutcome::StoppedDirectly,
                },
            ]
        );
        assert_eq!(roster.next_id, 4);
        assert_eq!(roster.sole().plot, 5);
    }

    #[test]
    fn a_roster_with_history_round_trips_as_a_save_and_on_the_wire() {
        let mut campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 2);
        campaign.sole_mut().outcome = Some(ArcOutcome::StoppedDirectly);
        campaign.retire_resolved();
        campaign.begin(AntagId::Blob, 0, ArcLifecycle::Module);
        campaign
            .active_by_antag_mut(AntagId::Blob)
            .unwrap()
            .witness_came = true;
        let text = ron::to_string(&campaign).unwrap();
        assert_eq!(ron::from_str::<CampaignRoster>(&text).unwrap(), campaign);
        let bytes = postcard::to_allocvec(&campaign).unwrap();
        assert_eq!(
            postcard::from_bytes::<CampaignRoster>(&bytes).unwrap(),
            campaign
        );
    }

    #[test]
    fn the_meter_clamps_at_both_ends() {
        let mut app = arc_app(AntagId::Spy);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 2;

        // Down: a counter step is worth far more than 2 points.
        let role = app
            .world()
            .resource::<Script>()
            .antagonist(AntagId::Spy)
            .unwrap()
            .counter_steps[0]
            .role
            .clone();
        resolve(&mut app, &role, OrderKind::Counter, Outcome::Success);

        assert_eq!(plot(&app), 0, "the meter must not go negative");
    }

    // -- the counter-track -------------------------------------------------

    /// `arc_app` plus everything `generate_counter_orders` needs to spawn a
    /// crew member: the roster, the difficulty config, and a chemistry db.
    fn counter_app(antag: AntagId) -> App {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let crew: Vec<CrewDef> =
            ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
        let config: crate::orders::OrderConfig =
            ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap();

        let mut app = arc_app(antag);
        app.insert_resource(ChemDb(data))
            .insert_resource(StationData { crew, config })
            .init_resource::<Shift>()
            .add_systems(Update, generate_counter_orders);
        app
    }

    /// Drives the track open and past its first-arm delay.
    fn open_the_track(app: &mut App) {
        let suspected_at = app.world().resource::<Script>().suspected_at;
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = suspected_at;
        // One update to cross the reveal, one to arm the clock.
        app.update();
        app.update();
        advance(app, FIRST_COUNTER_SECONDS + 1.0);
    }

    #[test]
    fn the_counter_track_stays_shut_until_the_station_suspects_something() {
        let mut app = counter_app(AntagId::Cult);

        advance(&mut app, FIRST_COUNTER_SECONDS * 3.0);

        assert_eq!(
            app.world_mut()
                .query::<&CounterOrder>()
                .iter(app.world())
                .count(),
            0,
            "there is nothing to ask for before anyone knows there is a problem"
        );
    }

    #[test]
    fn the_track_opening_sends_the_first_department_in() {
        let mut app = counter_app(AntagId::Cult);
        open_the_track(&mut app);

        let mut counters = app.world_mut().query::<(
            &CounterOrder,
            &crate::order_intake::PendingOrder,
            &CrewMember,
        )>();
        let (_, order, member) = counters
            .iter(app.world())
            .next()
            .expect("a counter-track request should be at the counter");
        assert_eq!(
            order.context.greeting,
            crate::order_intake::GreetingKind::Campaign
        );
        assert_eq!(
            order.context.campaign,
            Some(app.world().resource::<Campaign>().sole().id)
        );

        let expected = app
            .world()
            .resource::<Script>()
            .antagonist(AntagId::Cult)
            .unwrap()
            .counter_steps[0]
            .role
            .clone();
        assert_eq!(
            member.role, expected,
            "the track runs in its authored order"
        );
        assert!(
            !order.order.specific,
            "a counter step must stay lenient, or it demands one exact reagent \
             instead of the category the department actually needs"
        );
    }

    #[test]
    fn the_counter_track_ignores_the_closed_sign() {
        // Every other spawner in the game stops at the sign. This one must not:
        // a department bringing the chemist the thing that stops the station
        // dying is not ordinary counter traffic, and gating it made the sign a
        // trap — the drift kept running while the only counter to it was shut.
        let mut app = counter_app(AntagId::Cult);
        close_the_sign(&mut app);
        open_the_track(&mut app);

        assert_eq!(
            app.world_mut()
                .query::<&CounterOrder>()
                .iter(app.world())
                .count(),
            1,
            "a countermeasure has to be able to reach a closed lab"
        );
    }

    #[test]
    fn only_one_department_asks_at_a_time() {
        let mut app = counter_app(AntagId::Cult);
        open_the_track(&mut app);

        // Long enough for several more gaps to have elapsed.
        advance(&mut app, 600.0);

        assert_eq!(
            app.world_mut()
                .query::<&CounterOrder>()
                .iter(app.world())
                .count(),
            1,
            "the counter-track is a sequence, not a queue"
        );
    }

    #[test]
    fn delivering_a_step_marks_it_and_pushes_the_plot_back() {
        let mut app = counter_app(AntagId::Spy);
        let before = {
            let suspected_at = app.world().resource::<Script>().suspected_at;
            app.world_mut().resource_mut::<Campaign>().sole_mut().plot = suspected_at;
            suspected_at
        };
        let role = app
            .world()
            .resource::<Script>()
            .antagonist(AntagId::Spy)
            .unwrap()
            .counter_steps[0]
            .role
            .clone();

        resolve(&mut app, &role, OrderKind::Counter, Outcome::Success);

        let campaign = app.world().resource::<Campaign>();
        assert!(
            campaign.sole().countered[0],
            "the step should be marked done"
        );
        assert!(
            campaign.sole().plot < before,
            "a delivered countermeasure has to actually set them back"
        );
    }

    #[test]
    fn a_botched_counter_step_leaves_it_outstanding() {
        let mut app = counter_app(AntagId::Cult);
        let role = app
            .world()
            .resource::<Script>()
            .antagonist(AntagId::Cult)
            .unwrap()
            .counter_steps[0]
            .role
            .clone();

        resolve(&mut app, &role, OrderKind::Counter, Outcome::Wrong);
        resolve(&mut app, &role, OrderKind::Counter, Outcome::Expired);

        assert!(
            !app.world().resource::<Campaign>().sole().countered[0],
            "only a delivery that actually landed should close a step"
        );
    }

    #[test]
    fn a_department_that_appears_twice_advances_one_step_per_delivery() {
        // The Syndicate's track asks Security twice. Matching by role must not
        // let one delivery close both.
        let script = script();
        let steps = &script.antagonist(AntagId::Spy).unwrap().counter_steps;
        let security: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.role == "Security")
            .map(|(index, _)| index)
            .collect();
        assert!(
            security.len() >= 2,
            "this test is pointless unless a role really does repeat"
        );

        let mut app = counter_app(AntagId::Spy);
        resolve(&mut app, "Security", OrderKind::Counter, Outcome::Success);

        let countered = app.world().resource::<Campaign>().sole().countered.clone();
        assert!(countered[security[0]]);
        assert!(
            !countered[security[1]],
            "one delivery closes one step, even when the role repeats"
        );
    }

    // -- the reveal --------------------------------------------------------

    #[test]
    fn the_reveal_climbs_one_tier_at_a_time_and_airs_each_line_once() {
        let mut app = arc_app(AntagId::Cult);
        let named_at = app.world().resource::<Script>().named_at;

        // Jump straight past both thresholds in one go: the player should
        // still get the Suspected line rather than skipping it.
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = named_at;
        app.update();
        assert_eq!(
            app.world().resource::<Campaign>().sole().reveal,
            Reveal::Suspected
        );
        app.update();
        assert_eq!(
            app.world().resource::<Campaign>().sole().reveal,
            Reveal::Named
        );

        let lines = app.world().resource::<RadioLog>().entries.len();
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<RadioLog>().entries.len(),
            lines,
            "a tier already reached must never air its line again"
        );
    }

    #[test]
    fn the_reveal_never_goes_backwards() {
        // Pushing the plot back down with a counter step does not un-work-out
        // what the station already worked out.
        let mut app = arc_app(AntagId::Cult);
        let named_at = app.world().resource::<Script>().named_at;
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = named_at;
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<Campaign>().sole().reveal,
            Reveal::Named
        );

        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 0;
        app.update();

        assert_eq!(
            app.world().resource::<Campaign>().sole().reveal,
            Reveal::Named
        );
    }

    // -- the endings -------------------------------------------------------

    #[test]
    fn the_plot_reaching_the_top_ends_the_arc() {
        let mut app = arc_app(AntagId::Spy);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = PLOT_MAX;

        app.update();

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, Some(ArcOutcome::PlotSucceeded));
        assert_eq!(
            campaign.sole().player_won(),
            Some(false),
            "in a chemist run, them getting what they wanted is a loss"
        );
    }

    #[test]
    fn the_plot_maximum_leaves_the_cult_outcome_to_the_ritual() {
        let mut app = arc_app(AntagId::Cult);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = PLOT_MAX;
        app.update();
        assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    }

    #[test]
    fn completing_the_counter_track_ends_the_arc() {
        let mut app = arc_app(AntagId::Spy);
        for flag in app
            .world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .countered
            .iter_mut()
        {
            *flag = true;
        }

        app.update();

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(
            campaign.sole().outcome,
            Some(ArcOutcome::StoppedByDepartments)
        );
        assert_eq!(campaign.sole().player_won(), Some(true));
    }

    #[test]
    fn completing_cult_support_neither_moves_plot_nor_ends_the_arc() {
        let mut app = arc_app(AntagId::Cult);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 40;
        for flag in app
            .world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .countered
            .iter_mut()
        {
            *flag = true;
        }

        app.update();

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().plot, 40);
        assert_eq!(campaign.sole().outcome, None);
    }

    #[test]
    fn an_outcome_is_written_once_and_stops_the_meter() {
        let mut app = arc_app(AntagId::Cult);
        lose_cult_finale(&mut app);
        app.update();
        let lines = app.world().resource::<RadioLog>().entries.len();

        // Everything that would normally move the meter, after the fact —
        // comfortably short of `reroll_campaign`'s own cooldown (which is
        // `a_resolved_campaign_re_rolls_into_a_fresh_one_after_its_cooldown`'s
        // own concern, not this test's), even accounting for `resolve`'s own
        // `app.update()` reusing this same unadvanced `Time` delta a second
        // time.
        advance(&mut app, 30.0);
        resolve(&mut app, "Service", OrderKind::Illicit, Outcome::Success);

        assert_eq!(
            app.world().resource::<RadioLog>().entries.len(),
            lines,
            "a resolved arc must not keep airing closing lines"
        );
        assert_eq!(plot(&app), PLOT_MAX);
    }

    // -- re-arc --------------------------------------------------------

    #[test]
    fn a_resolved_campaign_re_rolls_into_a_fresh_one_after_its_cooldown() {
        let mut app = arc_app(AntagId::Cult);
        let cult: crate::cult::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let aftermath = {
            let mut campaign = app.world_mut().resource_mut::<Campaign>();
            campaign
                .sole_mut()
                .objectives
                .resize(cult.guard_ward_index(0) + 1, false);
            let arc = campaign.active[0].clone();
            campaign.cult_aftermath.advance(&arc, &cult);
            campaign.cult_aftermath.sites[0].cleared = true;
            campaign.cult_aftermath.clone()
        };
        lose_cult_finale(&mut app);
        app.update();
        assert!(
            app.world().resource::<Campaign>().sole().outcome.is_some(),
            "the old arc should have resolved first"
        );

        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(
            campaign.sole().outcome,
            None,
            "a fresh arc has not resolved yet"
        );
        assert_eq!(
            campaign.cult_aftermath, aftermath,
            "re-arc retains physical cleanup history"
        );
        assert_eq!(campaign.sole().reveal, Reveal::Hidden);
        assert_eq!(
            campaign.completed,
            vec![CompletedArc {
                id: CampaignId(1),
                antag: AntagId::Cult,
                outcome: ArcOutcome::PlotSucceeded,
            }],
            "the old arc's outcome should be preserved in history, exactly once"
        );
    }

    #[test]
    fn re_arc_does_not_fire_before_its_own_cooldown_elapses() {
        let mut app = arc_app(AntagId::Cult);
        lose_cult_finale(&mut app);
        app.update();

        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS - 1.0);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(
            campaign.sole().outcome,
            Some(ArcOutcome::PlotSucceeded),
            "the resolved arc should still be sitting there, not yet replaced"
        );
        assert!(campaign.completed.is_empty());
    }

    #[test]
    fn a_closed_shop_holds_the_reroll_until_it_opens() {
        let mut app = arc_app(AntagId::Cult);
        lose_cult_finale(&mut app);
        app.update();
        close_the_sign(&mut app);
        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
        advance(&mut app, 600.0);
        assert_eq!(
            app.world().resource::<Campaign>().sole().outcome,
            Some(ArcOutcome::PlotSucceeded),
            "no new story while the sign is down"
        );

        app.world_mut().resource_mut::<Shift>().accepting_orders = true;
        app.update();
        assert_eq!(
            app.world().resource::<Campaign>().sole().outcome,
            None,
            "the held reroll lands on the first open frame"
        );
    }

    #[test]
    fn re_arc_respects_the_same_unbeaten_antagonist_bias_the_first_roll_uses() {
        // `reroll_campaign` reuses `pick_antag` directly, so this is really a
        // wiring check: the live `ThwartedAntags` resource actually reaches it.
        let mut app = arc_app(AntagId::Cult);
        lose_cult_finale(&mut app);
        app.world_mut().resource_mut::<ThwartedAntags>().0 = vec![
            AntagId::Cult,
            AntagId::Spy,
            AntagId::Changeling,
            AntagId::Ai,
        ];
        app.update();

        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);

        assert_eq!(
            app.world().resource::<Campaign>().sole().antag,
            AntagId::Blob,
            "the only antagonist not already thwarted should always be the re-roll"
        );
    }

    #[test]
    fn an_unresolved_campaign_never_re_arcs() {
        let mut app = arc_app(AntagId::Cult);

        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS * 2.0);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(
            campaign.sole().antag,
            AntagId::Cult,
            "still the original arc"
        );
        assert_eq!(campaign.sole().outcome, None);
    }

    #[test]
    fn an_old_antagonist_run_save_loads_as_a_chemist_career() {
        let mode: Mode = ron::from_str("Antagonist").unwrap();
        assert_eq!(mode, Mode::Chemist);
    }

    // -- assignment --------------------------------------------------------

    #[test]
    fn a_fresh_machine_can_draw_anyone() {
        let mut rng = rand::rng();
        let picked = pick_antag(&AntagId::ALL, &[], &mut rng);
        assert!(picked.is_some());
    }

    #[test]
    fn an_unbeaten_antagonist_is_preferred() {
        let mut rng = rand::rng();
        let thwarted = [
            AntagId::Cult,
            AntagId::Spy,
            AntagId::Changeling,
            AntagId::Ai,
        ];
        for _ in 0..50 {
            assert_eq!(
                pick_antag(&AntagId::ALL, &thwarted, &mut rng),
                Some(AntagId::Blob),
                "the only unbeaten antagonist should always be the draw"
            );
        }
    }

    #[test]
    fn beating_everyone_reopens_the_whole_roster() {
        let mut rng = rand::rng();
        assert!(
            pick_antag(&AntagId::ALL, &AntagId::ALL, &mut rng).is_some(),
            "running out of unbeaten antagonists must not mean running out of game"
        );
    }

    #[test]
    fn is_active_gates_on_this_saves_antagonist_and_an_unfinished_arc() {
        let live = Campaign::new(AntagId::Cult, Mode::Chemist, 3);
        let mut done = live.clone();
        done.sole_mut().outcome = Some(ArcOutcome::StoppedDirectly);

        let mut app = App::new();
        app.insert_resource(live);
        assert!(app.world_mut().run_system_cached(is_cult_active).unwrap());

        app.insert_resource(done);
        assert!(
            !app.world_mut().run_system_cached(is_cult_active).unwrap(),
            "a resolved arc must stop its antagonist's own thread"
        );
    }

    fn is_cult_active(campaign: Option<Res<Campaign>>) -> bool {
        is_active(AntagId::Cult)(campaign)
    }

    // -- content guardrails ------------------------------------------------

    #[test]
    fn every_antagonist_names_real_reagents_and_real_departments() {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let script = script();
        assert!(!script.antagonists.is_empty());

        for def in &script.antagonists {
            assert!(!def.display.trim().is_empty());
            assert!(!def.suspected_line.trim().is_empty());
            assert!(crate::orders::Department::from_role(&def.suspected_role).is_some());
            assert!(!def.suspected_speaker.trim().is_empty());
            assert!(!def.named_line.trim().is_empty());
            assert!(!def.victory_line.trim().is_empty());
            assert!(!def.thwarted_line.trim().is_empty());
            assert!(
                def.counter_steps.len() >= 2,
                "'{}' needs a counter-track long enough to be a route, not a button",
                def.display
            );
            for step in &def.counter_steps {
                assert!(
                    crate::orders::Department::from_role(&step.role).is_some(),
                    "'{}' names a role no department recognises",
                    step.role
                );
                let reagent = data
                    .reagents
                    .id_of(&step.reagent)
                    .unwrap_or_else(|| panic!("'{}' names no real reagent", step.reagent));
                assert!(
                    !data.reagents.get(reagent).categories.is_empty(),
                    "'{}' has no category, so a lenient counter order could not be graded",
                    step.reagent
                );
                assert!(!step.plea.trim().is_empty());
                assert!(!step.delivered_line.trim().is_empty());
            }
        }
    }

    #[test]
    fn every_antagonist_id_has_exactly_one_entry() {
        let script = script();
        for id in AntagId::ALL {
            assert_eq!(
                script.antagonists.iter().filter(|def| def.id == id).count(),
                1,
                "{id:?} must be authored exactly once"
            );
        }
    }

    #[test]
    fn the_reveal_thresholds_are_ordered_and_reachable() {
        let script = script();
        assert!(script.suspected_at < script.named_at);
        assert!(script.named_at < script.showdown_at);
        assert!(script.showdown_at < PLOT_MAX);
        assert!(
            script.drift_per_minute > 0,
            "a stalled meter can never resolve"
        );
        assert!(script.plot_per_aid > 0);
        assert!(
            script.plot_per_counter_step < 0,
            "a counter step has to push the plot back or the track is decoration"
        );
    }

    #[test]
    fn every_department_has_a_minor_antagonist_and_none_of_them_are_gated() {
        // The user requirement this milestone was built to: *every* department
        // keeps a permanent minor antagonist causing shenanigans, whichever
        // main antagonist a save happens to have drawn.
        //
        // Checked against the data rather than the module list, because the
        // module list is what would silently drift: adding a sixth thread and
        // pointing it at a department that already has one is the mistake, and
        // it shows up here as a duplicate.
        use crate::orders::Department;

        let mut covered: Vec<Department> = Vec::new();
        let mut claim = |role: &str, who: &str| {
            let department = Department::from_role(role)
                .unwrap_or_else(|| panic!("{who} names a role no department recognises"));
            assert!(
                !covered.contains(&department),
                "{department:?} has two minor threads — {who} is one too many"
            );
            covered.push(department);
        };

        let obsessed: crate::obsessed::ObsessedScript =
            ron::from_str(include_str!("../../assets/data/station.obsessed.ron")).unwrap();
        claim(&obsessed.role, "obsessed");

        let smuggler: crate::smuggler::SmugglerScript =
            ron::from_str(include_str!("../../assets/data/station.smuggler.ron")).unwrap();
        claim(&smuggler.role, "smuggler");

        let saboteur: crate::saboteur::SaboteurScript =
            ron::from_str(include_str!("../../assets/data/station.saboteur.ron")).unwrap();
        claim(&saboteur.role, "saboteur");

        let quack: crate::quack::QuackScript =
            ron::from_str(include_str!("../../assets/data/station.quack.ron")).unwrap();
        claim(&quack.role, "quack");

        let botanist: crate::botanist::BotanistScript =
            ron::from_str(include_str!("../../assets/data/station.botanist.ron")).unwrap();
        claim(&botanist.role, "botanist");

        // `rogue_security` is Security's, and is bespoke enough not to share
        // the others' script shape — it names no `role` field because it *is*
        // Security, by construction.
        covered.push(Department::Security);

        // Bridge is the one department without a minor thread, and it is not
        // reserved — it simply has not been authored yet. The department was
        // promoted out of `crew::fluff` when Odera and Sissel became core
        // characters, so it acquired a department page before it acquired any
        // trouble.
        //
        // This assert is two-sided ON PURPOSE. Botany used to sit here too, and
        // when its thread landed this test failed with "Botany now HAS a minor
        // thread", which is exactly what forced the entry's removal instead of
        // letting a stale exemption rot. Do not "fix" a failure here by
        // deleting the negative assert.
        const EXPECTED_GAP: [Department; 1] = [Department::Bridge];

        for department in Department::ALL {
            if EXPECTED_GAP.contains(&department) {
                assert!(
                    !covered.contains(&department),
                    "{department:?} now HAS a minor thread — delete it from EXPECTED_GAP"
                );
                continue;
            }
            assert!(
                covered.contains(&department),
                "{department:?} has nobody causing trouble in it"
            );
        }
    }

    #[test]
    fn an_antag_id_survives_a_round_trip_through_its_key() {
        // The key is what goes in the cross-save unlock file.
        for id in AntagId::ALL {
            assert_eq!(AntagId::from_key(id.key()), Some(id));
        }
        assert_eq!(AntagId::from_key("Nobody"), None);
    }

    // -- replacement lifecycle ---------------------------------------------

    fn module_owned_app(antag: AntagId) -> App {
        let mut app = arc_app(antag);
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .lifecycle = ArcLifecycle::Module;
        app
    }

    #[test]
    fn every_antagonist_but_the_cult_runs_its_own_module() {
        for antag in AntagId::ALL {
            let expected = if antag == AntagId::Cult {
                ArcLifecycle::Legacy
            } else {
                ArcLifecycle::Module
            };
            assert_eq!(lifecycle_for(antag), expected, "{antag:?}");
        }
        assert_eq!(
            rollable(&threat::Authored(script())),
            AntagId::ALL,
            "every build rolls all five"
        );
    }

    #[test]
    fn a_new_save_rolls_its_story_only_after_the_directors_opening_with_the_shop_open() {
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .init_resource::<ThwartedAntags>()
            .insert_resource(crate::orders::Shift {
                accepting_orders: true,
                station_age_seconds: 10 * 60,
                ..default()
            })
            .add_systems(Update, assign_campaign);
        app.update();
        assert!(app.world().get_resource::<Campaign>().is_none());

        let mut shift = app.world_mut().resource_mut::<crate::orders::Shift>();
        shift.station_age_seconds = director::GRACE_AGE_SECONDS;
        shift.succeeded = director::GRACE_DELIVERIES;
        shift.accepting_orders = false;
        app.update();
        assert!(
            app.world().get_resource::<Campaign>().is_none(),
            "the opening is over, but the sign is down"
        );

        app.world_mut()
            .resource_mut::<crate::orders::Shift>()
            .accepting_orders = true;
        app.update();
        assert!(app.world().get_resource::<Campaign>().is_some());
    }

    #[test]
    fn a_forced_test_save_gets_the_replacement_lifecycle() {
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .init_resource::<ThwartedAntags>()
            .insert_resource(CampaignChoice {
                antag: Some(AntagId::Spy),
                with: None,
            })
            .add_systems(Update, assign_campaign);
        app.update();
        assert!(app.world().resource::<Campaign>().sole().module_owned());
    }

    fn pair_app(antag: AntagId, with: AntagId, scripts: bool) -> App {
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .init_resource::<ThwartedAntags>()
            .insert_resource(CampaignChoice {
                antag: Some(antag),
                with: Some(with),
            })
            .add_systems(Update, assign_campaign);
        if scripts {
            let blob: crate::blob::BlobScript =
                ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap();
            let spy: crate::spy::SpyScript =
                ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
            app.insert_resource(threat::Authored(blob))
                .insert_resource(threat::Authored(spy));
        }
        app.update();
        app
    }

    #[test]
    fn the_debug_overlap_save_admits_spy_and_blob_as_two_module_arcs() {
        let app = pair_app(AntagId::Spy, AntagId::Blob, true);
        let roster = app.world().resource::<Campaign>();
        let arcs: Vec<_> = roster
            .arcs()
            .map(|arc| (arc.id, arc.antag, arc.lifecycle))
            .collect();
        assert_eq!(
            arcs,
            vec![
                (CampaignId(1), AntagId::Spy, ArcLifecycle::Module),
                (CampaignId(2), AntagId::Blob, ArcLifecycle::Module),
            ]
        );
        assert_eq!(roster.max_active, 2);
        assert_eq!(roster.next_id, 3);
    }

    #[test]
    fn a_forced_pair_waits_for_both_scripts_and_refuses_a_duplicate() {
        let app = pair_app(AntagId::Spy, AntagId::Blob, false);
        assert!(app.world().get_resource::<Campaign>().is_none());

        let app = pair_app(AntagId::Blob, AntagId::Blob, true);
        let roster = app.world().resource::<Campaign>();
        assert_eq!(roster.sole().antag, AntagId::Blob);
        assert_eq!(roster.max_active, 1);
    }

    #[test]
    fn the_cult_pairs_either_way_round() {
        let app = pair_app(AntagId::Spy, AntagId::Cult, true);
        let arcs: Vec<_> = app
            .world()
            .resource::<Campaign>()
            .arcs()
            .map(|arc| (arc.antag, arc.lifecycle))
            .collect();
        assert_eq!(
            arcs,
            [
                (AntagId::Spy, ArcLifecycle::Module),
                (AntagId::Cult, ArcLifecycle::Legacy)
            ]
        );
        for with in [
            AntagId::Spy,
            AntagId::Blob,
            AntagId::Ai,
            AntagId::Changeling,
        ] {
            let app = pair_app(AntagId::Cult, with, true);
            let arcs: Vec<_> = app
                .world()
                .resource::<Campaign>()
                .arcs()
                .map(|arc| (arc.antag, arc.lifecycle))
                .collect();
            assert_eq!(
                arcs,
                [
                    (AntagId::Cult, ArcLifecycle::Legacy),
                    (with, ArcLifecycle::Module)
                ]
            );
        }
    }

    #[test]
    fn one_arc_of_a_pair_ending_leaves_the_other_running() {
        let mut app = module_owned_app(AntagId::Spy);
        app.world_mut()
            .resource_mut::<Campaign>()
            .begin(AntagId::Blob, 0, ArcLifecycle::Module);
        app.world_mut()
            .resource_mut::<Campaign>()
            .active_by_antag_mut(AntagId::Spy)
            .unwrap()
            .outcome = Some(ArcOutcome::PlotSucceeded);
        app.update();
        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
        let roster = app.world().resource::<Campaign>();
        let arcs: Vec<_> = roster.arcs().map(|arc| (arc.antag, arc.outcome)).collect();
        assert_eq!(
            arcs,
            vec![
                (AntagId::Spy, Some(ArcOutcome::PlotSucceeded)),
                (AntagId::Blob, None),
            ],
            "the live Blob keeps its slot and the finished Spy is not replaced under it"
        );

        app.world_mut()
            .resource_mut::<Campaign>()
            .active_by_antag_mut(AntagId::Blob)
            .unwrap()
            .outcome = Some(ArcOutcome::StoppedDirectly);
        app.update();
        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
        let roster = app.world().resource::<Campaign>();
        assert_eq!(roster.sole().id, CampaignId(3));
        assert_eq!(roster.completed.len(), 2);
        assert_eq!(roster.max_active, 1, "the forced pair ends with its arcs");
    }

    #[test]
    fn a_spy_and_blob_pair_round_trips_as_a_save_and_on_the_wire() {
        let mut campaign = pair_app(AntagId::Spy, AntagId::Blob, true)
            .world()
            .resource::<Campaign>()
            .clone();
        let spy = campaign.active_by_antag_mut(AntagId::Spy).unwrap();
        spy.outcome = Some(ArcOutcome::StoppedByDepartments);
        spy.exposed.push("Deckhand Ro".into());
        campaign
            .active_by_antag_mut(AntagId::Blob)
            .unwrap()
            .resolve_objective(2);
        let text = ron::to_string(&campaign).unwrap();
        assert_eq!(ron::from_str::<CampaignRoster>(&text).unwrap(), campaign);
        let bytes = postcard::to_allocvec(&campaign).unwrap();
        assert_eq!(
            postcard::from_bytes::<CampaignRoster>(&bytes).unwrap(),
            campaign
        );
    }

    #[test]
    fn a_re_roll_never_brings_the_same_antagonist_straight_back() {
        for _ in 0..20 {
            let mut app = arc_app(AntagId::Blob);
            app.world_mut()
                .resource_mut::<Campaign>()
                .sole_mut()
                .outcome = Some(ArcOutcome::StoppedDirectly);
            app.update();
            advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
            assert_ne!(
                app.world().resource::<Campaign>().sole().antag,
                AntagId::Blob
            );
        }
    }

    #[test]
    fn a_re_roll_gets_the_lifecycle_of_what_it_drew() {
        let mut app = module_owned_app(AntagId::Spy);
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .outcome = Some(ArcOutcome::StoppedDirectly);
        app.update();
        advance(&mut app, director::QUIET_AFTER_RESOLUTION_SECONDS + 1.0);
        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().id, CampaignId(2));
        assert_eq!(
            campaign.sole().lifecycle,
            lifecycle_for(campaign.sole().antag)
        );
    }

    #[test]
    fn plot_maximum_cannot_end_a_module_owned_arc() {
        let mut app = module_owned_app(AntagId::Spy);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = PLOT_MAX;
        app.update();
        assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    }

    #[test]
    fn department_support_cannot_end_a_module_owned_arc() {
        let mut app = module_owned_app(AntagId::Spy);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 40;
        for flag in app
            .world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .countered
            .iter_mut()
        {
            *flag = true;
        }
        resolve(&mut app, "Security", OrderKind::Counter, Outcome::Success);
        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, None);
        assert!(
            campaign.sole().plot >= 40,
            "support must not also cut the plot"
        );
    }

    #[test]
    fn module_owned_support_is_reported_without_the_legacy_line() {
        let mut app = module_owned_app(AntagId::Spy);
        resolve(&mut app, "Security", OrderKind::Counter, Outcome::Success);
        assert!(app.world().resource::<Campaign>().sole().countered[0]);
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
        let applied = app
            .world()
            .resource::<Messages<CounterSupportApplied>>()
            .iter_current_update_messages()
            .count();
        assert_eq!(applied, 1, "the module still hears about it");
    }

    #[test]
    fn a_module_owned_arc_climbs_the_reveal_without_legacy_lines() {
        let mut app = module_owned_app(AntagId::Spy);
        let named_at = app.world().resource::<Script>().named_at;
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = named_at;
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<Campaign>().sole().reveal,
            Reveal::Named
        );
        assert!(app.world().resource::<RadioLog>().entries.is_empty());
    }

    #[test]
    fn a_module_owned_arc_gets_no_legacy_counter_requests() {
        let mut app = counter_app(AntagId::Spy);
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .lifecycle = ArcLifecycle::Module;
        open_the_track(&mut app);
        advance(&mut app, 600.0);
        let mut orders = app.world_mut().query::<&crate::orders::CounterOrder>();
        assert_eq!(orders.iter(app.world()).count(), 0);
    }

    #[test]
    fn the_lifecycle_survives_the_wire_and_old_saves_read_as_legacy() {
        let mut campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 2);
        campaign.sole_mut().lifecycle = ArcLifecycle::Module;
        let bytes = postcard::to_allocvec(&campaign).unwrap();
        let roster: CampaignRoster = postcard::from_bytes(&bytes).unwrap();
        assert!(roster.sole().module_owned());

        let text = ron::to_string(&Campaign::new(AntagId::Spy, Mode::Chemist, 2))
            .unwrap()
            .replace(",lifecycle:Legacy", "");
        assert!(!text.contains("lifecycle"));
        let old: CampaignRoster = ron::from_str(&text).unwrap();
        assert!(!old.sole().module_owned());
    }

    #[test]
    fn an_old_storyline_arc_is_handed_to_its_shipped_replacement_on_load() {
        let mut roster = Campaign::new(AntagId::Spy, Mode::Chemist, 4);
        {
            let spy = roster.sole_mut();
            spy.plot = 70;
            spy.reveal = Reveal::Named;
            spy.countered[1] = true;
        }
        for (antag, outcome) in [
            (AntagId::Blob, None),
            (AntagId::Cult, None),
            (AntagId::Ai, None),
            (AntagId::Changeling, Some(ArcOutcome::PlotSucceeded)),
        ] {
            let id = roster.begin(antag, 2, ArcLifecycle::Legacy);
            roster.active_by_id_mut(id).unwrap().outcome = outcome;
        }
        // A resolved old Spy arc is history, not an operation to restart.
        let done = roster.begin(AntagId::Spy, 2, ArcLifecycle::Legacy);
        roster.active_by_id_mut(done).unwrap().outcome = Some(ArcOutcome::StoppedDirectly);

        let adopted: Vec<_> = roster
            .adopt_replacements()
            .into_iter()
            .map(|a| a.1)
            .collect();
        assert_eq!(adopted, [AntagId::Spy, AntagId::Blob, AntagId::Ai]);
        let spy = roster.arcs().next().unwrap();
        assert!(spy.module_owned());
        assert_eq!((spy.plot, spy.reveal), (0, Reveal::Hidden));
        assert!(spy.countered[1], "old help is kept for the module to bank");
        // The Cult has no replacement; a resolved Changeling is history.
        for antag in [AntagId::Cult, AntagId::Changeling] {
            assert!(
                !roster.active_by_antag(antag).unwrap().module_owned(),
                "{antag:?}"
            );
        }
        assert!(!roster.active_by_id(done).unwrap().module_owned());
        assert!(roster.adopt_replacements().is_empty(), "once");
    }
}
