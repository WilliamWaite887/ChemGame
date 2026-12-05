//! A ritual, escalating one delivery at a time.
//!
//! Same shape as [`crate::obsessed`] — one recurring identity, an authored
//! ordered chain rather than a random pool, advanced by matching the
//! resolution's name — but the payoff is different: the final stage asks
//! for a reagent that only exists as the product of real chemistry
//! (`flash_powder`, gated behind mixing aluminium, potassium and sulfur — see
//! `chem.reactions.ron`). Releasing it produces the reagent's genuine blinding
//! flash through the same authority-owned world-effect path as every other
//! spill. Nothing here reaches into hazards or special-cases the ritual ask.

pub mod aftermath;
mod debug_log;
pub(crate) mod presentation;
mod sightings;

use bevy::gltf::GltfAssetLabel;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::Units;
use rand::RngExt;
use serde::{Deserialize, Serialize};

use crate::body::Body;
use crate::chem_data::ChemDb;
#[cfg(test)]
use crate::containers::HeldBy;
use crate::containers::{active_hand_item, ActiveHand, Container, ContainerKind, InventorySlot};
use crate::crew::{spawn_crew_member, Ambient, CrewDef, CrewMember, CrewRoute};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady};

use crate::net::is_authority;
use crate::orders::{reference_category, OrderResolved, Shift, StationData};
use crate::player::Chemist;
use crate::radio::{channel_for, RadioEntry, RadioLog};
use crate::shift::current_rules;
use crate::threat;
use crate::AppState;

const REWARD_SPOT: Vec3 = Vec3::new(2.4, 1.0, 2.5);
const FIRST_WAVE_SECONDS: (f32, f32) = (360.0, 540.0);
const LATER_WAVE_SECONDS: (f32, f32) = (600.0, 840.0);
const CLOSED_CLOCK_SCALE: f32 = 0.5;
const WAVE_PLOT: i32 = 8;
const WARD_RELIEF: i32 = -4;
pub const FINALE_WARDS: usize = 5;

pub struct CultPlugin;

impl Plugin for CultPlugin {
    fn build(&self, app: &mut App) {
        aftermath::register(app);
        presentation::register(app);
        debug_log::register(app);
        app.add_plugins(threat::ScriptPlugin::<CultScript>::new(
            "data/station.cult.ron",
            "cult.ron",
        ))
        .init_resource::<CultProgress>()
        .init_resource::<CultIncidentsRestored>()
        .add_systems(Startup, load_cult_visuals)
        .add_systems(
            Update,
            reconcile_campaign
                .before(restore_incidents)
                .before(crate::utility_ai::UtilityAiSet::Observe)
                .after(threat::PromoteScripts)
                .run_if(is_authority)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            OnEnter(AppState::Playing),
            (arm_spawner, reset_incident_restore),
        )
        .add_systems(
            Update,
            (
                restore_incidents,
                handle_cult_resolution,
                advance_ritual_clock,
                generate_cult_visit,
                handle_counter_support,
                handle_incident_delivery,
                aggro_cultists,
                credit_defeated_guards,
                arm_hold_breaker,
                seed_converts,
                handle_freed_converts,
                expose_identified_converts,
                post_bound_converts,
                aggro_bound_converts,
                run_rites,
                expose_finale,
                start_finale,
                remember_started_finale,
            )
                .chain()
                .after(threat::PromoteScripts)
                .after(crate::utility_ai::UtilityAiSet::Resolve)
                .after(crate::allegiance::break_hold_by_chemistry)
                .run_if(is_authority)
                // Only in a save that actually drew the Cult. This thread
                // was a standalone Cargo curiosity before the campaign
                // arc existed; it is now the Cult's on-station presence,
                // and a save fighting the Syndicate should never see an
                // acolyte at the counter. Department minors deliberately
                // carry no equivalent gate — they run in every save.
                .run_if(crate::arc::is_active(crate::arc::AntagId::Cult))
                // Crisis markers are collected from the loaded map. No
                // authored consequence may fall back to the old lab-local
                // coordinates while that registry is incomplete.
                .run_if(resource_exists::<MapReady>)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
        app.add_systems(Update, dress_incidents.run_if(in_state(AppState::Playing)));
        sightings::register(app);
        app.add_systems(
            Update,
            release_closed_attendance
                .after(run_rites)
                .after(reconcile_campaign)
                .run_if(is_authority)
                .run_if(in_state(AppState::Playing))
                .run_if(crate::session::career_session),
        );
    }
}

/// Which authored stage fires next. Persisted, same as
/// `obsessed::ObsessedProgress`.
#[derive(Resource, Clone, Debug)]
pub struct CultProgress {
    /// The next timed wave/offer in `CultScript::stages`.
    pub next_stage: usize,
    /// Authority-only countdown for that wave.
    pub wave_remaining: f32,
    /// The one stage Corwin has already offered, if any.
    pub offered_stage: Option<usize>,
    /// Stable owner so a later campaign cannot inherit this one's timer.
    pub campaign: Option<crate::arc::CampaignId>,
    /// Department reports earned while no active objective needed one.
    pub banked_intel: usize,
    /// Once true, the campaign resumes at the confrontation on reload.
    pub finale_started: bool,
    /// How many landed waves have already planted their convert. Behind
    /// `next_stage` only while no eligible resident has been found yet.
    pub seeded: usize,
    /// Countdown to the next rite; zero means not yet rolled.
    pub rite_remaining: f32,
    /// Illicit product the player sold Corwin, banked as physical units the
    /// Cult doses into its rites. `(reagent key, units)`, oldest first.
    pub sacrament: Vec<(String, u32)>,
    /// Ward indices a crew member has actually seen and reported. Anything
    /// not in here has never been announced (see `sightings`).
    pub reported: Vec<usize>,
}

impl Default for CultProgress {
    fn default() -> Self {
        Self {
            next_stage: 0,
            wave_remaining: 0.0,
            offered_stage: None,
            campaign: None,
            banked_intel: 0,
            finale_started: false,
            seeded: 0,
            rite_remaining: 0.0,
            sacrament: Vec::new(),
            reported: Vec::new(),
        }
    }
}

/// `assets/data/station.cult.ron`, as written.
#[derive(Asset, TypePath, Deserialize)]
pub struct CultScript {
    /// The recurring acolyte, kept off `station.crew.ron` for the same
    /// reason `obsessed::ObsessedScript::name` is — see that module doc.
    pub name: String,
    pub role: String,
    pub color: [f32; 3],
    pub gap_multiplier: (f32, f32),
    /// Ordered — each successful delivery arms the next, higher-stakes
    /// stage. Declining or failing a stage simply grades like any other
    /// unfulfilled order and the ritual never advances.
    pub stages: Vec<CultStageDef>,
    /// The base's permanent focus — present from the moment the map loads,
    /// gated on no stage, treated exactly like any other
    /// [`CultIncidentDef`]. The one manifestation a diligent chemist could
    /// find and neutralise before Corwin ever makes a single ask.
    pub altar: CultIncidentDef,
    /// Secondary station contamination, introduced by the existing waves.
    #[serde(default)]
    pub defacements: Vec<aftermath::DefacementDef>,
    /// How the Cult takes ordinary crew. See [`ConversionDef`].
    #[serde(default)]
    pub conversion: ConversionDef,
}

/// How far, how fast, and how reversibly the Cult pulls residents in.
///
/// Every number here is content. `crate::allegiance` keeps the ladder; this
/// says what feeds it.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct ConversionDef {
    /// Most live members the Cult may have once `index + 1` waves have
    /// landed. Before the first wave it has none. Past the end, the last
    /// entry holds.
    pub cap_by_wave: Vec<usize>,
    /// Most Bound members at once.
    pub max_bound: usize,
    /// Residents who never turn — the people the station's response depends on.
    pub immune: Vec<String>,
    /// Devotion a wave plants in one resident, so a wave always leaves the
    /// Cult someone on the inside.
    pub seed_devotion: f32,
    /// Devotion one completed recruitment conversation adds, before the
    /// listener's own mood scales it.
    pub recruit_gain: f32,
    /// How much a listener already swimming in euphoria or hallucination
    /// multiplies that.
    pub suggestible_multiplier: f32,
    /// The reference reagent whose chemical family breaks a hold. Any member
    /// of its family counts.
    pub break_treatment: String,
    /// Absorbed units of that family it takes.
    pub break_amount: u32,
    /// Plot pressure relieved each time someone is freed.
    pub break_plot: i32,
    /// Seconds between rites, rolled in this range, while the Cult has a
    /// congregation of at least two.
    pub rite_every: (f32, f32),
    /// How long a rite stays open for converts to reach the Chapel.
    pub rite_seconds: f32,
    /// Devotion each attendee gains when a rite closes with enough of them.
    pub rite_gain: f32,
    /// Plot pressure a completed rite adds.
    pub rite_plot: i32,
    /// Units of banked sacrament each attendee is dosed with at a rite.
    pub sacrament_dose: u32,
}

impl Default for ConversionDef {
    fn default() -> Self {
        Self {
            cap_by_wave: vec![2, 4, 6],
            max_bound: 2,
            immune: Vec::new(),
            seed_devotion: 0.3,
            recruit_gain: 0.12,
            suggestible_multiplier: 2.0,
            break_treatment: "mannitol".to_string(),
            break_amount: 4,
            break_plot: -3,
            rite_every: (240.0, 360.0),
            rite_seconds: 150.0,
            rite_gain: 0.15,
            rite_plot: 2,
            sacrament_dose: 5,
        }
    }
}

impl ConversionDef {
    /// The allegiance caps once `waves` stages have landed.
    pub fn caps(&self, waves: usize) -> crate::allegiance::Caps {
        let members = match waves {
            0 => 0,
            landed => self
                .cap_by_wave
                .get(landed - 1)
                .or(self.cap_by_wave.last())
                .copied()
                .unwrap_or(0),
        };
        crate::allegiance::Caps {
            members,
            bound: self.max_bound,
        }
    }
}

impl CultScript {
    /// Every discoverable manifestation of the ritual — anchors, guards, and
    /// the altar alike — has one persistent slot in
    /// [`crate::arc::Campaign::objectives`], indexed so the vector always
    /// grows in exactly the order things actually appear for the player. The
    /// standing board reads its raw length as "how many have been found so
    /// far" (see `ui::arc_headline`), so an index scheme that reserved a
    /// later stage's slot before an earlier one existed would make the case
    /// file's total jump ahead of what the player could have discovered —
    /// this ordering is what keeps that from happening.
    ///
    /// The altar is unconditional — present in the world from the moment the
    /// map loads, gated on no stage — so it is also the very first slot.
    pub(crate) fn altar_ward_index() -> usize {
        0
    }

    /// Where a stage's own block starts: one slot after the altar, then
    /// every earlier stage's own incident count plus its one guard slot,
    /// summed in order. Deliberately **not** `1 + stage_index * 3` — this
    /// crate never assumes a stage carries exactly two incidents (see
    /// `save_restore_waits_for_the_map_and_never_wraps_incident_spots`,
    /// which authors more to prove positions stay stable regardless), so the
    /// block size has to come from what a stage actually declares.
    pub(crate) fn stage_ward_base(&self, stage_index: usize) -> usize {
        1 + self.stages[..stage_index]
            .iter()
            .map(|stage| stage.incidents.len() + 1)
            .sum::<usize>()
    }

    /// Where this stage's guard is credited — right after its own anchors.
    pub(crate) fn guard_ward_index(&self, stage_index: usize) -> usize {
        self.stage_ward_base(stage_index) + self.stages[stage_index].incidents.len()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CultStageDef {
    pub reagent: String,
    pub amount: u32,
    pub pretext: String,
    /// Aired the moment the stage is fulfilled — the ritual's own escalating
    /// commentary track.
    pub ritual_line: String,
    /// A small legitimate stock vial makes helping Corwin tempting without
    /// making it a free answer to the manifestation he just created.
    pub reward_reagent: String,
    pub reward_amount: u32,
    pub incidents: Vec<CultIncidentDef>,
    /// The cult member stationed at the base once this stage is fulfilled —
    /// mid-escalation combat, not just another passive anchor to treat.
    pub guard: CultGuardDef,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CultIncidentDef {
    pub name: String,
    pub visual: CultVisualId,
    pub clue: String,
    /// Semantic marker authored into the map. Keeping this in content rather
    /// than deriving it from the incident index makes saves stable when the
    /// station layout changes and lets each manifestation have a deliberate
    /// home.
    pub spot: String,
    /// A representative reagent. Its category is the answer; the player is
    /// never told this name in the incident UI or radio line.
    pub treatment: String,
    pub amount: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CultGuardDef {
    pub name: String,
    pub tier: CultistTier,
    /// Aired the moment the guard is placed — the same discovery convention
    /// as [`CultIncidentDef::clue`].
    pub clue: String,
    pub spot: String,
}

/// A physical, treatable consequence of an accepted Cult request.
#[derive(Component, Serialize, Deserialize)]
pub struct RitualAnchor {
    pub index: usize,
    pub name: String,
    pub clue: String,
    treatment: String,
    amount: Units,
}

/// Stable authored visual identity shared over the network. The GLB handle is
/// local presentation; this small enum is the replicated gameplay contract.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CultVisual(pub CultVisualId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CultVisualId {
    OuterAltarWard,
    WetChalkSigil,
    WhisperingResidue,
    BleedingOfferingBowl,
    ScorchedInvocation,
    AirlessCandle,
    RiftSealScar,
    FinaleFocus,
    PilgrimMarks,
    EtchedPanel,
    WaxShrine,
    OfferingCache,
    BoundVent,
    BloodRoot,
    ProcessionalBanner,
    RiftFracture,
}

impl CultVisualId {
    const ALL: [Self; 16] = [
        Self::OuterAltarWard,
        Self::WetChalkSigil,
        Self::WhisperingResidue,
        Self::BleedingOfferingBowl,
        Self::ScorchedInvocation,
        Self::AirlessCandle,
        Self::RiftSealScar,
        Self::FinaleFocus,
        Self::PilgrimMarks,
        Self::EtchedPanel,
        Self::WaxShrine,
        Self::OfferingCache,
        Self::BoundVent,
        Self::BloodRoot,
        Self::ProcessionalBanner,
        Self::RiftFracture,
    ];

    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::OuterAltarWard => "3dassets/station_starter_kit/glb/cult_outer_altar_ward.glb",
            Self::WetChalkSigil => "3dassets/station_starter_kit/glb/cult_wet_chalk_sigil.glb",
            Self::WhisperingResidue => {
                "3dassets/station_starter_kit/glb/cult_whispering_residue.glb"
            }
            Self::BleedingOfferingBowl => {
                "3dassets/station_starter_kit/glb/cult_bleeding_offering_bowl.glb"
            }
            Self::ScorchedInvocation => {
                "3dassets/station_starter_kit/glb/cult_scorched_invocation.glb"
            }
            Self::AirlessCandle => "3dassets/station_starter_kit/glb/cult_airless_candle.glb",
            Self::RiftSealScar => "3dassets/station_starter_kit/glb/cult_rift_seal_scar.glb",
            Self::FinaleFocus => "3dassets/station_starter_kit/glb/cult_finale_focus.glb",
            Self::PilgrimMarks => "3dassets/station_starter_kit/glb/cult_pilgrim_marks.glb",
            Self::EtchedPanel => "3dassets/station_starter_kit/glb/cult_etched_panel.glb",
            Self::WaxShrine => "3dassets/station_starter_kit/glb/cult_wax_shrine.glb",
            Self::OfferingCache => "3dassets/station_starter_kit/glb/cult_offering_cache.glb",
            Self::BoundVent => "3dassets/station_starter_kit/glb/cult_bound_vent.glb",
            Self::BloodRoot => "3dassets/station_starter_kit/glb/cult_blood_root.glb",
            Self::ProcessionalBanner => {
                "3dassets/station_starter_kit/glb/cult_processional_banner.glb"
            }
            Self::RiftFracture => "3dassets/station_starter_kit/glb/cult_rift_fracture.glb",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Resource)]
struct CultVisualAssets {
    scenes: [Handle<WorldAsset>; 16],
}

fn load_cult_visuals(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(CultVisualAssets {
        scenes: CultVisualId::ALL
            .map(|visual| assets.load(GltfAssetLabel::Scene(0).from_asset(visual.path()))),
    });
}

/// The exposed outer focus. Interacting starts the Chapel confrontation; it
/// is not itself the seal target, so the first interaction consumes nothing.
#[derive(Component, Serialize, Deserialize)]
pub struct RitualFocus;

/// Marks the recurring visitor whose ordinary Cargo model has the campaign's
/// deliberately subtle Corwin variation.
#[derive(Component, Serialize, Deserialize)]
pub struct CultHerald;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CultistTier {
    #[default]
    Watching,
    Silent,
    Blooded,
}

/// A hostile cult member. Reuses `combat::Pursuit` wholesale for
/// movement/combat — there is nothing cult-specific to duplicate there, so
/// defeating one is exactly like defeating `showdown::Assailant`: any dose
/// that flips `Body.collapsed` wins.
#[derive(Component, Serialize, Deserialize)]
pub struct Cultist {
    /// `Some(index)` credits `Campaign.objectives[index]` as a ward on
    /// collapse — a base guard defending Chapel/Quiet Room. `None` marks
    /// finale muscle, scored directly by `showdown::resolve_showdown` instead.
    pub wards_incident: Option<usize>,
    #[serde(default)]
    pub tier: CultistTier,
}

/// This thread's authored script, once loaded.
pub(crate) type Script = threat::Authored<CultScript>;

#[derive(Resource)]
struct CultSpawner {
    timer: Timer,
}

/// Restoration runs once per playing session, after the asynchronous script
/// asset has been promoted. Active anchors are session entities, while the
/// campaign only persists their resolved/not-resolved case-file entries.
#[derive(Resource, Default)]
pub(crate) struct CultIncidentsRestored(Option<crate::arc::CampaignId>);

fn reset_incident_restore(mut restored: ResMut<CultIncidentsRestored>) {
    restored.0 = None;
}

#[derive(Component, Clone, Copy)]
pub(crate) struct CultSiteOwner(pub crate::arc::CampaignId);

fn reconcile_campaign(
    mut commands: Commands,
    roster: Option<Res<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    mut restored: ResMut<CultIncidentsRestored>,
    sites: Query<Entity, Or<(With<RitualAnchor>, With<RitualFocus>, With<Cultist>)>>,
    mut actions: Query<&mut crate::utility_ai::CurrentAction>,
) {
    let Some(roster) = roster else {
        return;
    };
    let unresolved: Vec<_> = roster
        .active
        .iter()
        .filter(|arc| arc.antag == crate::arc::AntagId::Cult && arc.outcome.is_none())
        .collect();
    let owner = (unresolved.len() == 1).then(|| unresolved[0].id);
    let adopt = progress.campaign.is_none()
        && owner.is_some()
        && roster
            .cult_aftermath
            .wave_owner
            .is_none_or(|wave| Some(wave) == owner);
    if progress.campaign != owner && !adopt || owner.is_none() {
        *progress = CultProgress::default();
        finish_attendance(&mut actions, crate::utility_ai::ActionResult::Interrupted);
        commands.remove_resource::<RiteOpen>();
        commands.remove_resource::<crate::allegiance::HoldBreaker>();
        for entity in &sites {
            commands.entity(entity).despawn();
        }
        restored.0 = None;
    }
    progress.campaign = owner;
}

#[allow(clippy::too_many_arguments)]
fn restore_incidents(
    mut commands: Commands,
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    spots: Res<CrisisSpots>,
    anchors: Query<&RitualAnchor>,
    guards: Query<&Cultist>,
    ledger: Res<crate::allegiance::AllegianceLedger>,
    progress: Res<CultProgress>,
    mut restored: ResMut<CultIncidentsRestored>,
    mut radio: ResMut<RadioLog>,
) {
    // Only what a crew member has already seen is mentioned again; anything
    // else waits to be discovered.
    let known = |index: usize| progress.reported.contains(&index);
    let (Some(script), Some(roster)) = (script, campaign) else {
        return;
    };
    let Some(campaign) = cult_arc(&roster) else {
        return;
    };
    if restored.0 == Some(campaign.id) {
        return;
    }
    for (stage_index, stage) in script.stages.iter().enumerate() {
        let base = script.stage_ward_base(stage_index);
        for (offset, incident) in stage.incidents.iter().enumerate() {
            let index = base + offset;
            if campaign.objectives.get(index) != Some(&false)
                || anchors.iter().any(|anchor| anchor.index == index)
            {
                continue;
            }
            let Some(transform) = spots.get(&incident.spot) else {
                error!(
                    "cult incident '{}' names missing crisis spot '{}' during restore; skipping",
                    incident.name, incident.spot
                );
                continue;
            };
            commands.spawn((
                RitualAnchor {
                    index,
                    name: incident.name.clone(),
                    clue: incident.clue.clone(),
                    treatment: incident.treatment.clone(),
                    amount: Units::whole(incident.amount as i32),
                },
                CultSiteOwner(campaign.id),
                CultVisual(incident.visual),
                transform,
                Visibility::default(),
                Interactable::new(treatment_prompt(
                    &db,
                    &incident.name,
                    &incident.treatment,
                    incident.amount,
                )),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
            if known(index) {
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Lab,
                        if campaign.objective_intel.get(index) == Some(&true) {
                            objective_intel(&db, &script, index)
                                .unwrap_or_else(|| format!("The {} is still there.", incident.name))
                        } else {
                            "Something strange that was reported earlier is still there."
                                .to_string()
                        },
                    )
                    .negative(),
                );
            }
        }
    }
    // Guards — a live guard is a session entity exactly like an anchor; only
    // the ward flag persists. Gated on `Some(&false)` the same way anchors
    // are, so a stage that has never been reached (its slot never eagerly
    // grown into existence, see `spawn_stage_consequences`) is correctly
    // skipped rather than restored early.
    for (stage_index, stage) in script.stages.iter().enumerate() {
        let index = script.guard_ward_index(stage_index);
        if campaign.objectives.get(index) != Some(&false)
            || guards
                .iter()
                .any(|cultist| cultist.wards_incident == Some(index))
            || posted_convert(&ledger, campaign.id, index).is_some()
        {
            continue;
        }
        let Some(transform) = spots.get(&stage.guard.spot) else {
            error!(
                "cult guard '{}' names missing crisis spot '{}' during restore; skipping",
                stage.guard.name, stage.guard.spot
            );
            continue;
        };
        place_guard(&mut commands, &stage.guard, index, transform);
        if known(index) {
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    if campaign.objective_intel.get(index) == Some(&true) {
                        objective_intel(&db, &script, index)
                            .unwrap_or_else(|| stage.guard.clue.clone())
                    } else {
                        "The figure someone reported standing watch is still there.".to_string()
                    },
                )
                .negative(),
            );
        }
    }
    // The altar — unconditional, so it restores whenever it is not already
    // resolved, whether or not any stage has ever been reached. `!=
    // Some(&true)` deliberately accepts `None` (a fresh save, vector not yet
    // grown that far) as "should exist", unlike the stage-gated checks above.
    let altar_index = CultScript::altar_ward_index();
    if campaign.objectives.get(altar_index) != Some(&true)
        && !anchors.iter().any(|anchor| anchor.index == altar_index)
    {
        if let Some(transform) = spots.get(&script.altar.spot) {
            commands.spawn((
                RitualAnchor {
                    index: altar_index,
                    name: script.altar.name.clone(),
                    clue: script.altar.clue.clone(),
                    treatment: script.altar.treatment.clone(),
                    amount: Units::whole(script.altar.amount as i32),
                },
                CultSiteOwner(campaign.id),
                CultVisual(script.altar.visual),
                transform,
                Visibility::default(),
                Interactable::new(treatment_prompt(
                    &db,
                    &script.altar.name,
                    &script.altar.treatment,
                    script.altar.amount,
                )),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
            if known(altar_index) {
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Lab,
                        if campaign.objective_intel.get(altar_index) == Some(&true) {
                            objective_intel(&db, &script, altar_index)
                                .unwrap_or_else(|| script.altar.clue.clone())
                        } else {
                            "The stain someone reported in the Chapel is still there.".to_string()
                        },
                    )
                    .negative(),
                );
            }
        } else {
            error!(
                "cult altar names missing crisis spot '{}'; skipping",
                script.altar.spot
            );
        }
    }
    restored.0 = Some(campaign.id);
}

/// See `threat::arm_first_visit` for why this has to re-run on
/// `OnEnter(AppState::Playing)` every session rather than only once at
/// process start.
fn arm_spawner(mut commands: Commands) {
    threat::arm_first_visit(
        &mut commands,
        threat::MAIN_ANTAGONIST_FIRST_VISIT,
        |timer| CultSpawner { timer },
    );
}

#[allow(clippy::too_many_arguments)]
fn advance_ritual_clock(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    spots: Res<CrisisSpots>,
    script: Option<Res<Script>>,
    arc_script: Option<Res<crate::arc::Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    shift: Res<Shift>,
    mut radio: ResMut<RadioLog>,
    active_offers: Query<(Entity, &CrewMember), With<crate::orders::HostileOrder>>,
) {
    let (Some(script), Some(arc_script), Some(mut roster)) = (script, arc_script, campaign) else {
        return;
    };
    let Some(cult) = cult_arc(&roster) else {
        return;
    };
    let (cult_id, plot, resolved) = (cult.id, cult.plot, cult.outcome.is_some());

    if progress.finale_started {
        // Written only when it moves: every campaign change is broadcast.
        if plot < arc_script.showdown_at {
            if let Some(cult) = roster.active_by_id_mut(cult_id) {
                cult.plot = arc_script.showdown_at;
            }
        }
        return;
    }
    if progress.next_stage >= script.stages.len() || resolved {
        return;
    }
    if progress.wave_remaining <= 0.0 {
        progress.wave_remaining = roll_wave_delay(progress.next_stage);
        return;
    }

    if !tick_wave_clock(
        &mut progress.wave_remaining,
        time.delta_secs(),
        shift.accepting_orders,
    ) {
        return;
    }

    for (entity, crew) in &active_offers {
        if crew.name == script.name {
            commands.entity(entity).despawn();
        }
    }
    let stage_index = progress.next_stage;
    let Some(cult) = roster.active_by_id_mut(cult_id) else {
        return;
    };
    activate_stage(
        &mut commands,
        &db,
        &spots,
        &script,
        stage_index,
        cult,
        &mut progress,
        &mut radio,
        false,
        0,
    );
}

fn roll_wave_delay(stage: usize) -> f32 {
    let range = if stage == 0 {
        FIRST_WAVE_SECONDS
    } else {
        LATER_WAVE_SECONDS
    };
    rand::rng().random_range(range.0..=range.1)
}

fn tick_wave_clock(remaining: &mut f32, delta_seconds: f32, accepting_orders: bool) -> bool {
    let scale = if accepting_orders {
        1.0
    } else {
        CLOSED_CLOCK_SCALE
    };
    *remaining -= delta_seconds * scale;
    *remaining <= 0.0
}

fn enough_wards(campaign: &crate::arc::CampaignArc) -> bool {
    campaign.resolved_objectives() >= FINALE_WARDS
}

/// The Cult's arc on the roster, if it holds one.
fn cult_arc(campaign: &crate::arc::Campaign) -> Option<&crate::arc::CampaignArc> {
    campaign.active_by_antag(crate::arc::AntagId::Cult)
}

#[allow(clippy::too_many_arguments)]
fn generate_cult_visit(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    station: Option<Res<StationData>>,
    script: Option<Res<Script>>,
    mut spawner: Option<ResMut<CultSpawner>>,
    mut progress: ResMut<CultProgress>,
    shift: Res<Shift>,
    mut intake: crate::order_intake::Intake,
    mut residents: crate::crew::AvailableResidents,
) {
    let (Some(station), Some(script), Some(spawner)) = (station, script, spawner.as_mut()) else {
        return;
    };
    if progress.next_stage >= script.stages.len()
        || progress.offered_stage == Some(progress.next_stage)
    {
        return;
    }
    let mut rng = rand::rng();
    let rules = current_rules(&station.config, &shift);
    let Some(stage) = threat::due_visit(
        &time,
        &shift,
        &mut spawner.timer,
        &rules,
        &mut rng,
        script.gap_multiplier,
        threat::ChainProgress(progress.next_stage),
        &script.stages,
    ) else {
        return;
    };
    let Some(reagent) = db.reagents.id_of(&stage.reagent) else {
        warn!("cult stage names unknown reagent '{}'", stage.reagent);
        return;
    };

    // The Cult arc this progress belongs to (`advance_ritual_clock` sets it).
    let Some(cult_id) = progress.campaign else {
        return;
    };
    let Some(mut context) = intake.admit_for(
        crate::order_intake::RequestSource::Cult,
        &script.name,
        &mut spawner.timer,
        cult_id,
    ) else {
        return;
    };
    context.step = Some(progress.next_stage);
    let Some(visitor) = threat::dispatch_scripted_visit(
        &mut commands,
        &db,
        &mut rng,
        &rules,
        &mut residents,
        threat::ScriptedVisit {
            context,
            name: &script.name,
            role: &script.role,
            color: script.color,
            reagent,
            amount_units: stage.amount,
            plea: stage.pretext.clone(),
        },
    ) else {
        intake.cancel_admission(&script.name);
        return;
    };
    commands
        .entity(visitor)
        .insert((crate::orders::HostileOrder, CultHerald));
    progress.offered_stage = Some(progress.next_stage);

    info!("cult offer: {} stage {}", script.name, progress.next_stage);
}

/// Accelerates the ritual only on a successful delivery — matched by name for
/// the same reason `obsessed::handle_obsessed_resolution` is. Declining or
/// botching a stage spends that offer while the independent wave clock keeps
/// running.
#[allow(clippy::too_many_arguments)]
fn handle_cult_resolution(
    mut commands: Commands,
    db: Option<Res<ChemDb>>,
    spots: Option<Res<CrisisSpots>>,
    script: Option<Res<Script>>,
    arc_script: Option<Res<crate::arc::Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut resolved: MessageReader<OrderResolved>,
    mut progress: ResMut<CultProgress>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(db), Some(spots), Some(arc_script), Some(mut roster)) =
        (script, db, spots, arc_script, campaign)
    else {
        resolved.clear();
        return;
    };
    for report in resolved.read() {
        if report.name != script.name || report.kind != crate::orders::OrderKind::Hostile {
            continue;
        }
        let stage_index = progress.next_stage;
        if progress.offered_stage != Some(stage_index) || !report.outcome.is_good() {
            continue;
        }
        let Some(cult) = roster.active_by_antag_mut(crate::arc::AntagId::Cult) else {
            continue;
        };
        bank_sacrament(&db, &script, stage_index, &mut progress);
        activate_stage(
            &mut commands,
            &db,
            &spots,
            &script,
            stage_index,
            cult,
            &mut progress,
            &mut radio,
            true,
            arc_script.plot_per_aid,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn activate_stage(
    commands: &mut Commands,
    db: &ChemDb,
    spots: &CrisisSpots,
    script: &CultScript,
    stage_index: usize,
    campaign: &mut crate::arc::CampaignArc,
    progress: &mut CultProgress,
    radio: &mut RadioLog,
    reward: bool,
    aid_plot: i32,
) {
    let Some(stage) = script.stages.get(stage_index) else {
        return;
    };
    radio.push(
        RadioEntry::new(channel_for(&script.role), stage.ritual_line.clone())
            .speaker(&script.name)
            .negative(),
    );
    spawn_stage_consequences(
        commands,
        db,
        spots,
        script,
        stage,
        stage_index,
        campaign,
        reward,
    );
    while progress.banked_intel > 0 && reveal_next_objective(db, script, campaign, radio) {
        progress.banked_intel -= 1;
    }
    crate::arc::nudge_plot(campaign, WAVE_PLOT + aid_plot);
    progress.next_stage = stage_index + 1;
    progress.offered_stage = None;
    progress.wave_remaining = if progress.next_stage < script.stages.len() {
        roll_wave_delay(progress.next_stage)
    } else {
        0.0
    };
    info!("cult wave activated: stage {stage_index}");
}

#[allow(clippy::too_many_arguments)]
fn spawn_stage_consequences(
    commands: &mut Commands,
    db: &ChemDb,
    spots: &CrisisSpots,
    script: &CultScript,
    stage: &CultStageDef,
    stage_index: usize,
    campaign: &mut crate::arc::CampaignArc,
    reward: bool,
) {
    let base = script.stage_ward_base(stage_index);
    let guard_index = script.guard_ward_index(stage_index);
    // The guard's slot is always the last of this stage's three, so reserving
    // up to it also reserves the two anchors — one resize covers the block.
    campaign.reserve_objectives(guard_index + 1);
    for (offset, incident) in stage.incidents.iter().enumerate() {
        let index = base + offset;
        if campaign.objectives.get(index) == Some(&true) {
            continue;
        }
        let Some(transform) = spots.get(&incident.spot) else {
            error!(
                "cult incident '{}' names missing crisis spot '{}'; skipping",
                incident.name, incident.spot
            );
            continue;
        };
        commands.spawn((
            RitualAnchor {
                index,
                name: incident.name.clone(),
                clue: incident.clue.clone(),
                treatment: incident.treatment.clone(),
                amount: Units::whole(incident.amount as i32),
            },
            CultSiteOwner(campaign.id),
            CultVisual(incident.visual),
            transform,
            Visibility::default(),
            Interactable::new(treatment_prompt(
                &db,
                &incident.name,
                &incident.treatment,
                incident.amount,
            )),
            Replicated,
            crate::until_we_leave_the_lab(),
        ));
        // Announced only when someone actually sees it (`sightings`).
    }
    // The payment is physical stock at the counter, not an invisible bonus.
    if reward {
        if let Some(reagent) = db.reagents.id_of(&stage.reward_reagent) {
            let mut vial = Container::new(ContainerKind::Bottle);
            let _ = vial.solution.add_profiled(
                reagent,
                Units::whole(stage.reward_amount as i32),
                1.0,
                db.reagents.get(reagent).ph,
            );
            commands.spawn((
                vial,
                Transform::from_translation(REWARD_SPOT),
                Visibility::default(),
                Interactable::new(format!(
                    "Corwin's payment — {}",
                    db.reagents.get(reagent).name
                )),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
        }
    }
    spawn_stage_guard(commands, spots, &stage.guard, guard_index, campaign);
}

fn handle_counter_support(
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    mut support: MessageReader<crate::arc::CounterSupportApplied>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        support.clear();
        return;
    };
    for applied in support.read() {
        if applied.antag != crate::arc::AntagId::Cult {
            continue;
        }
        let Some(campaign) = roster.active_by_id_mut(applied.campaign) else {
            continue;
        };
        if reveal_next_objective(&db, &script, campaign, &mut radio) {
            continue;
        }
        // No sign left to read: the department's report names a person instead.
        if let Some(named) = deepest_unexposed(&ledger, campaign.id) {
            let line = format!(
                "The department's report keeps coming back to one name: {named}. They have been seen at the Chapel at odd hours."
            );
            expose(&mut ledger, campaign, &mut radio, &named, line);
            continue;
        }
        progress.banked_intel += 1;
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Common,
                "The department has banked its analysis. The next ritual sign will be easier to identify."
                    .to_string(),
            )
            .positive(),
        );
    }
}

fn reveal_next_objective(
    db: &ChemDb,
    script: &CultScript,
    campaign: &mut crate::arc::CampaignArc,
    radio: &mut RadioLog,
) -> bool {
    let active = campaign.objectives.len();
    campaign.objective_intel.resize(active, false);
    let Some(index) = campaign
        .objectives
        .iter()
        .enumerate()
        .find(|(index, resolved)| !**resolved && !campaign.objective_intel[*index])
        .map(|(index, _)| index)
    else {
        return false;
    };
    campaign.objective_intel[index] = true;
    let line = objective_intel(db, script, index).unwrap_or_else(|| {
        "A department report confirms another active ritual sign, but its analysis is incomplete."
            .to_string()
    });
    radio.push(
        RadioEntry::new(crate::radio::RadioChannel::Common, line)
            .positive()
            .urgent(),
    );
    true
}

fn objective_intel(db: &ChemDb, script: &CultScript, index: usize) -> Option<String> {
    if index == CultScript::altar_ward_index() {
        return Some(anchor_intel(db, &script.altar));
    }
    for (stage_index, stage) in script.stages.iter().enumerate() {
        let base = script.stage_ward_base(stage_index);
        if let Some(incident) = stage.incidents.get(index.checked_sub(base)?) {
            return Some(anchor_intel(db, incident));
        }
        if index == script.guard_ward_index(stage_index) {
            return Some(format!(
                "{} Security confirms this is a defender, not a bystander; incapacitating them will break another ward.",
                stage.guard.clue
            ));
        }
    }
    None
}

fn anchor_intel(db: &ChemDb, incident: &CultIncidentDef) -> String {
    let family = db
        .reagents
        .id_of(&incident.treatment)
        .and_then(|id| reference_category(db, id))
        .map(|category| category.label())
        .unwrap_or("matching");
    format!(
        "{} Department analysis points to the {family} chemical family.",
        incident.clue
    )
}

/// Stations this stage's guard at its authored spot, unless it is already
/// down. Mirrors the anchor loop's own "already resolved" skip above.
fn spawn_stage_guard(
    commands: &mut Commands,
    spots: &CrisisSpots,
    guard: &CultGuardDef,
    ward_index: usize,
    campaign: &crate::arc::CampaignArc,
) {
    if campaign.objectives.get(ward_index) == Some(&true) {
        return;
    }
    let Some(transform) = spots.get(&guard.spot) else {
        error!(
            "cult guard '{}' names missing crisis spot '{}'; skipping",
            guard.name, guard.spot
        );
        return;
    };
    place_guard(commands, guard, ward_index, transform);
    // Announced only when someone actually sees them (`sightings`).
}

/// Builds the stationed cult member itself — shared by a freshly-completed
/// stage and by save restore. A guard arrives like any other crew member
/// (`spawn_crew_member` gives it a `Body`/`Bloodstream`/`Replicated`/route),
/// then immediately stops being one: the arrival route is removed so it
/// stays put rather than walking to the counter, and `Ambient` excludes it
/// from every "how busy is the counter" count the same way a department
/// resident already is (see `crew::Ambient::new`'s own doc).
fn place_guard(
    commands: &mut Commands,
    guard: &CultGuardDef,
    ward_index: usize,
    transform: Transform,
) -> Entity {
    let def = CrewDef {
        name: guard.name.clone(),
        // Deliberately not a real department — `Department::from_role`
        // returns `None` for it everywhere that matters (standing/order
        // grading), and a guard is never routed through either, so this only
        // ever shows up as harmless "unrecognised role" behaviour, never a
        // panic. See the callers of `Department::from_role` across the crate.
        role: "Cult".to_string(),
        color: [0.42, 0.05, 0.10],
    };
    let entity = spawn_crew_member(commands, &def, 0.0);
    commands.entity(entity).remove::<CrewRoute>().insert((
        transform,
        Cultist {
            wards_incident: Some(ward_index),
            tier: guard.tier,
        },
        Ambient::new(0.0),
        // Without one, Focus never locks on, so no punch or splash lands.
        Interactable::new(guard.name.clone()),
        // Where it walks back to after a chase ends.
        crate::combat::Home(transform.translation),
    ));
    entity
}

/// How close a chemist has to wander before a stationed guard notices and
/// gives chase. A guard has no `CrewRoute` arrival beat to key off — it is
/// placed directly, never walked in — so this is its own trigger, distinct
/// from `showdown::turn_hostile_on_arrival`'s route-phase check.
const GUARD_AGGRO_RADIUS: f32 = 6.0;

/// A cultist that has not noticed anyone yet.
type IdleCultists<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Transform),
    (
        With<Cultist>,
        Without<crate::combat::Pursuit>,
        // Just gave up on someone; do not re-notice them on the next tick.
        Without<crate::combat::AggroCooldown>,
        // Still walking back to its post; it stands guard once it is there.
        Without<crate::crew::Errand>,
    ),
>;

pub(crate) fn aggro_cultists(
    mut commands: Commands,
    arc_script: Option<Res<crate::arc::Script>>,
    idle: IdleCultists,
    chemists: Query<(&Transform, &Body, &crate::body::Bloodstream), With<Chemist>>,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut sounds: Option<ResMut<Messages<crate::audio::EmitWorldSfx>>>,
) {
    let Some(arc_script) = arc_script else {
        return;
    };
    let tuning = arc_script.showdown;
    for (entity, transform) in &idle {
        let noticed = chemists.iter().any(|(at, body, blood)| {
            guard_sees(transform.translation, at.translation, body, blood, &solids)
        });
        if noticed {
            emit_sound(
                &mut sounds,
                crate::audio::Sfx::CultNotice,
                transform.translation,
            );
            commands.entity(entity).insert(
                crate::combat::Pursuit::new(
                    tuning.speed,
                    tuning.hit_every_seconds,
                    tuning.hit_brute,
                )
                .with_notice(),
            );
            crate::stagecraft::action(
                &mut commands,
                crate::stagecraft::ActionCue {
                    actor: entity,
                    item: None,
                    kind: crate::stagecraft::ActionKind::CultNotice,
                    target: transform.translation,
                },
            );
        }
    }
}

/// Puts down a base guard exactly like `showdown::Assailant` — any dose that
/// flips `Body.collapsed` wins — and credits its ward. Finale muscle
/// (`wards_incident: None`) is deliberately skipped here;
/// `showdown::resolve_showdown` scores those instead. Because `place_guard`
/// removed `CrewRoute` at spawn, `crew::handle_crew_collapse` (which needs
/// `&mut CrewRoute`) never fires for a guard — no spurious Medical-standing
/// penalty, matching how `Assailant`'s own collapse already never triggers
/// that either.
fn credit_defeated_guards(
    mut commands: Commands,
    mut campaign: Option<ResMut<crate::arc::Campaign>>,
    mut radio: ResMut<RadioLog>,
    // Unconditional, same as `showdown::resolve_showdown`'s own
    // `body.0.collapsed` check — a handful of live guards is cheap enough
    // that a `Changed<Body>` filter would only add a class of "did this fire
    // on the very frame the body actually collapsed" timing edge cases for
    // no real payoff.
    fallen: Query<(Entity, &Cultist, &Body)>,
) {
    let Some(campaign) = campaign.as_mut() else {
        return;
    };
    for (entity, cultist, body) in &fallen {
        let Some(index) = cultist.wards_incident else {
            continue;
        };
        if !body.0.collapsed {
            continue;
        }
        let Some(cult) = campaign.active_by_antag_mut(crate::arc::AntagId::Cult) else {
            continue;
        };
        if !cult.resolve_objective(index) {
            continue;
        }
        crate::arc::nudge_plot(cult, WARD_RELIEF);
        commands.entity(entity).despawn();
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Lab,
                "The guard goes down. Whatever it was protecting is exposed now.".to_string(),
            )
            .positive()
            .urgent(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn expose_finale(
    mut commands: Commands,
    script: Option<Res<Script>>,
    arc_script: Option<Res<crate::arc::Script>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    progress: Res<CultProgress>,
    spots: Res<CrisisSpots>,
    focuses: Query<(), With<RitualFocus>>,
    live: Option<Res<crate::showdown::Showdown>>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(arc_script), Some(roster)) = (script, arc_script, campaign) else {
        return;
    };
    let Some(campaign) = cult_arc(&roster) else {
        return;
    };
    if campaign.outcome.is_some()
        || progress.finale_started
        || live.is_some()
        || !focuses.is_empty()
        || !enough_wards(campaign)
        || campaign.plot >= arc_script.showdown_at
    {
        return;
    }
    let Some(transform) = spots.get(&script.altar.spot) else {
        error!(
            "cult finale names missing altar spot '{}'; cannot expose focus",
            script.altar.spot
        );
        return;
    };
    commands.spawn((
        RitualFocus,
        CultSiteOwner(campaign.id),
        CultVisual(CultVisualId::FinaleFocus),
        transform,
        Visibility::default(),
        Interactable::new("Break the exposed outer ward — this starts the final rite"),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));
    radio.push(
        RadioEntry::new(
            crate::radio::RadioChannel::Bridge,
            "The broken signs converge on the Chapel. The outer ward is exposed; Chemistry can force the rite into the open now."
                .to_string(),
        )
        .speaker("Duty Officer")
        .negative()
        .station_wide(),
    );
}

fn treatment_prompt(db: &ChemDb, name: &str, treatment: &str, amount: u32) -> String {
    let family = db
        .reagents
        .id_of(treatment)
        .and_then(|id| reference_category(db, id))
        .map(|family| family.label())
        .unwrap_or(treatment);
    format!("Treat {name} - {amount}u {family} chemistry")
}

pub(crate) fn emit_sound(
    sounds: &mut Option<ResMut<Messages<crate::audio::EmitWorldSfx>>>,
    sound: crate::audio::Sfx,
    position: Vec3,
) {
    if let Some(sounds) = sounds {
        sounds.write(crate::audio::EmitWorldSfx::new(sound, position));
    }
}

pub(crate) fn guard_sees(
    actor: Vec3,
    player: Vec3,
    body: &Body,
    blood: &crate::body::Bloodstream,
    solids: &Query<(&Transform, &crate::lab::Solid)>,
) -> bool {
    let radius = GUARD_AGGRO_RADIUS * (1.0 - blood.0.concealment());
    !body.0.collapsed
        && !blood.0.incapacitated()
        && actor.is_finite()
        && player.is_finite()
        && (actor.y - player.y).abs() < 1.5
        && actor.distance_squared(player) <= radius * radius
        && !solids.iter().any(|(at, solid)| {
            crate::interaction::authority_segment_blocked(
                actor,
                player,
                at.translation,
                solid.half_extents,
            )
        })
}

pub(crate) type InteractionActors<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Chemist,
        &'static Transform,
        &'static Body,
        &'static crate::body::Bloodstream,
    ),
>;

pub(crate) fn interaction_player(
    actors: &InteractionActors,
    client: ClientId,
    target: Vec3,
    solids: &Query<(&Transform, &crate::lab::Solid)>,
) -> Option<Entity> {
    let (entity, _, at, body, blood) = actors
        .iter()
        .find(|(_, player, _, _, _)| player.client == client)?;
    if body.0.collapsed
        || blood.0.incapacitated()
        || !crate::interaction::authority_target_in_reach(
            at.translation,
            target,
            crate::interaction::REACH,
        )
        || solids.iter().any(|(solid_at, solid)| {
            crate::interaction::authority_segment_blocked(
                at.translation,
                target,
                solid_at.translation,
                solid.half_extents,
            )
        })
    {
        return None;
    }
    Some(entity)
}

fn start_finale(
    mut commands: Commands,
    arc_script: Option<Res<crate::arc::Script>>,
    mut campaign: Option<ResMut<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    focuses: Query<(&Transform, &CultSiteOwner), With<RitualFocus>>,
    actors: InteractionActors,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut showdown: MessageWriter<crate::showdown::RequestShowdown>,
) {
    let (Some(arc_script), Some(campaign)) = (arc_script, campaign.as_mut()) else {
        requests.clear();
        return;
    };
    for request in requests.read() {
        let Ok((at, owner)) = focuses.get(request.target) else {
            continue;
        };
        if interaction_player(&actors, request.client_id, at.translation, &solids).is_none()
            || !cult_arc(campaign).is_some_and(|cult| {
                cult.outcome.is_none() && cult.id == owner.0 && enough_wards(cult)
            })
        {
            continue;
        }
        let Some(cult) = campaign.active_by_antag_mut(crate::arc::AntagId::Cult) else {
            continue;
        };
        progress.finale_started = true;
        cult.plot = cult.plot.max(arc_script.showdown_at);
        showdown.write(crate::showdown::RequestShowdown { campaign: cult.id });
        commands.entity(request.target).despawn();
        break;
    }
}

fn remember_started_finale(
    live: Option<Res<crate::showdown::Showdown>>,
    mut progress: ResMut<CultProgress>,
) {
    if live.is_some_and(|live| Some(live.campaign) == progress.campaign) {
        progress.finale_started = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_incident_delivery(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut campaign: Option<ResMut<crate::arc::Campaign>>,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    anchors: Query<(&RitualAnchor, &Transform, &CultSiteOwner)>,
    mut containers: Query<&mut Container>,
    active: Query<&ActiveHand>,
    inventory: Query<(Entity, &InventorySlot)>,
    chemists: InteractionActors,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut radio: ResMut<RadioLog>,
    mut progress: ResMut<CultProgress>,
    mut sounds: Option<ResMut<Messages<crate::audio::EmitWorldSfx>>>,
) {
    let Some(campaign) = campaign.as_mut() else {
        requests.clear();
        return;
    };
    let mut seen = std::collections::HashSet::new();
    for request in requests.read() {
        let Ok((anchor, at, owner)) = anchors.get(request.target) else {
            continue;
        };
        let Some(player) =
            interaction_player(&chemists, request.client_id, at.translation, &solids)
        else {
            continue;
        };
        if !seen.insert((player, request.target))
            || !cult_arc(campaign).is_some_and(|cult| cult.outcome.is_none() && cult.id == owner.0)
        {
            continue;
        }
        if !progress.reported.contains(&anchor.index) {
            progress.reported.push(anchor.index);
        }
        let Some(container_entity) = active_hand_item(player, &active, &inventory) else {
            let hint = db
                .reagents
                .id_of(&anchor.treatment)
                .and_then(|id| reference_category(&db, id))
                .map(|category| category.label())
                .unwrap_or("matching");
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    format!(
                        "{} Its residue requires {}u {hint} chemistry.",
                        anchor.clue,
                        anchor.amount.as_f32()
                    ),
                )
                .urgent(),
            );
            continue;
        };
        let Ok(mut container) = containers.get_mut(container_entity) else {
            continue;
        };
        let Some(treatment) = db.reagents.id_of(&anchor.treatment) else {
            continue;
        };
        let landed = crate::orders::category_units(&db, &container.solution, treatment);
        if landed < anchor.amount {
            let hint = reference_category(&db, treatment)
                .map(|category| category.label())
                .unwrap_or("a closer match");
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    format!(
                        "The {} rejects that mixture without taking it. It requires {}u {hint} chemistry.",
                        anchor.name, anchor.amount.as_f32()
                    ),
                )
                .negative(),
            );
            continue;
        }
        let Some(cult) = campaign.active_by_antag_mut(crate::arc::AntagId::Cult) else {
            continue;
        };
        if !cult.resolve_objective(anchor.index) {
            continue;
        }
        if anchor.index == CultScript::altar_ward_index() {
            // The altar is where the sacrament is kept.
            progress.sacrament.clear();
        }
        crate::arc::nudge_plot(cult, WARD_RELIEF);
        let removed = crate::orders::consume_category_units(
            &db,
            &mut container.solution,
            treatment,
            anchor.amount,
        );
        debug_assert_eq!(removed, anchor.amount);
        emit_sound(&mut sounds, crate::audio::Sfx::DirectPour, at.translation);
        emit_sound(
            &mut sounds,
            crate::audio::Sfx::CultWardBreak,
            at.translation,
        );
        commands.entity(request.target).despawn();
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Lab,
                format!(
                    "The {} gutters out. The ritual has lost some of its hold.",
                    anchor.name
                ),
            )
            .positive()
            .urgent(),
        );
    }
}

/// Whether `name` may ever be drawn in. Component-level exclusions — a
/// personal favour in progress, a private goal of their own — are the
/// caller's query filters; these are the ones that need content.
pub(crate) fn may_convert(
    script: &CultScript,
    social: Option<&crate::social::SocialState>,
    name: &str,
) -> bool {
    name != script.name
        && !script.conversion.immune.iter().any(|immune| immune == name)
        && !social
            .and_then(|social| social.resident_antagonist)
            .is_some_and(|resident| resident.resident() == name)
}

/// Keeps the generic hold-breaker pointed at this campaign's treatment.
fn arm_hold_breaker(
    mut commands: Commands,
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    current: Option<Res<crate::allegiance::HoldBreaker>>,
) {
    let (Some(script), Some(roster)) = (script, campaign) else {
        return;
    };
    let Some(campaign) = cult_arc(&roster) else {
        return;
    };
    if current.is_some_and(|breaker| breaker.campaign == campaign.id) {
        return;
    }
    let Some(treatment) = db.reagents.id_of(&script.conversion.break_treatment) else {
        warn!(
            "cult conversion names unknown break treatment '{}'",
            script.conversion.break_treatment
        );
        return;
    };
    commands.insert_resource(crate::allegiance::HoldBreaker {
        faction: crate::arc::AntagId::Cult,
        campaign: campaign.id,
        treatment,
        amount: Units::whole(script.conversion.break_amount as i32),
    });
}

/// Crew the Cult could plant a first seed in.
type Seedable<'w, 's> = Query<
    'w,
    's,
    (
        &'static CrewMember,
        &'static Body,
        &'static crate::body::Bloodstream,
    ),
    (
        With<crate::utility_ai::UtilityAgent>,
        With<crate::utility_ai::NpcJobProfile>,
        Without<crate::social::NpcCommitment>,
        Without<crate::utility_ai::CovertGoal>,
        Without<crate::spy::SpyOperative>,
    ),
>;

/// Each landed wave leaves the Cult one person on the inside.
///
/// Counted against `next_stage` rather than fired from `activate_stage`, so a
/// wave that lands before any resident is embodied — or a reload between the
/// two — still seeds exactly once.
fn seed_converts(
    script: Option<Res<Script>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    social: Option<Res<crate::social::SocialState>>,
    mut progress: ResMut<CultProgress>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    crew: Seedable,
    db: Res<ChemDb>,
    breaker: Option<Res<crate::allegiance::HoldBreaker>>,
) {
    let (Some(script), Some(roster)) = (script, campaign) else {
        return;
    };
    let Some(campaign) = cult_arc(&roster) else {
        return;
    };
    if campaign.outcome.is_some() || progress.finale_started {
        return;
    }
    let caps = script.conversion.caps(progress.next_stage);
    while progress.seeded < progress.next_stage {
        if ledger.count_at_least(
            crate::arc::AntagId::Cult,
            campaign.id,
            crate::allegiance::Rung::Hidden,
        ) >= caps.members
        {
            progress.seeded = progress.next_stage;
            return;
        }
        let mut candidates: Vec<&str> = crew
            .iter()
            .filter(|(_, body, blood)| {
                !body.0.collapsed
                    && !blood.0.incapacitated()
                    && !clear_headed(&db, breaker.as_deref(), blood)
            })
            .map(|(member, _, _)| member.name.as_str())
            .filter(|name| may_convert(&script, social.as_deref(), name))
            .filter(|name| {
                let broken = ledger
                    .get(name)
                    .is_some_and(|entry| entry.campaign == campaign.id && entry.broken);
                !broken
                    && ledger
                        .rung(name, crate::arc::AntagId::Cult, campaign.id)
                        .is_none()
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        // Deterministic per campaign and wave, but not the same resident in
        // every save.
        candidates.sort_unstable();
        let pick = (campaign.id.0 as usize + progress.seeded * 7) % candidates.len();
        let name = candidates[pick].to_string();
        ledger.nudge(
            &name,
            crate::arc::AntagId::Cult,
            campaign.id,
            script.conversion.seed_devotion,
            caps,
        );
        info!("cult seeded a convert: {name}");
        progress.seeded += 1;
    }
}

/// Publicly names `name` as a convert: the ledger remembers it, the standing
/// board lists it, and the station hears it once.
fn expose(
    ledger: &mut crate::allegiance::AllegianceLedger,
    campaign: &mut crate::arc::CampaignArc,
    radio: &mut RadioLog,
    name: &str,
    line: String,
) {
    if let Some(entry) = ledger.get_mut(name) {
        entry.exposed = true;
    }
    if !campaign.exposed.iter().any(|known| known == name) {
        campaign.exposed.push(name.to_string());
    }
    radio.push(
        RadioEntry::new(crate::radio::RadioChannel::Common, line)
            .positive()
            .urgent(),
    );
}

/// The unexposed convert someone on the inside would know best: whoever is
/// deepest in.
fn deepest_unexposed(
    ledger: &crate::allegiance::AllegianceLedger,
    campaign: crate::arc::CampaignId,
) -> Option<String> {
    ledger
        .active(crate::arc::AntagId::Cult, campaign)
        .filter(|(_, entry, _)| !entry.exposed)
        .max_by(|(a_name, a, _), (b_name, b, _)| {
            a.devotion
                .total_cmp(&b.devotion)
                .then_with(|| b_name.cmp(a_name))
        })
        .map(|(name, _, _)| name.clone())
}

/// An investigation that named someone who really has turned exposes them.
///
/// The first reader of `IncidentRecord::source` — the seam
/// `utility_ai::interviews` left for exactly this. The station only acts on a
/// name the witnesses produced; a wrongly named bystander is simply not a
/// convert, and nothing happens to them here.
fn expose_identified_converts(
    script: Option<Res<Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    incidents: Option<Res<crate::utility_ai::IncidentLedger>>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    crew: Query<&CrewMember>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(_), Some(mut roster), Some(incidents)) = (script, campaign, incidents) else {
        return;
    };
    let Some(cult_id) = cult_arc(&roster).map(|arc| arc.id) else {
        return;
    };
    let named: Vec<String> = incidents
        .active()
        .filter_map(|incident| incident.source)
        .filter_map(|source| crew.get(source).ok())
        .map(|member| member.name.clone())
        .filter(|name| {
            ledger
                .rung(name, crate::arc::AntagId::Cult, cult_id)
                .is_some()
                && ledger.get(name).is_some_and(|entry| !entry.exposed)
        })
        .collect();
    for name in named {
        let Some(cult) = roster.active_by_id_mut(cult_id) else {
            return;
        };
        expose(
            &mut ledger,
            cult,
            &mut radio,
            &name,
            format!(
                "Security's canvass points at {name}. Several witnesses saw them at the marks."
            ),
        );
    }
}

/// Who, if anyone, is Bound and holding objective slot `post`.
fn posted_convert(
    ledger: &crate::allegiance::AllegianceLedger,
    campaign: crate::arc::CampaignId,
    post: usize,
) -> Option<&String> {
    ledger
        .active(crate::arc::AntagId::Cult, campaign)
        .find(|(_, entry, rung)| {
            *rung == crate::allegiance::Rung::Bound && entry.post == Some(post)
        })
        .map(|(name, _, _)| name)
}

/// A Bound convert takes over a stage's guard post.
///
/// Stages are guarded by a synthetic acolyte from the moment they land; the
/// first time one of the Cult's own people is Bound, they relieve it. The
/// masked stranger in the Chapel becomes someone the chemist knows. A
/// synthetic guard mid-chase is left to finish first.
#[allow(clippy::too_many_arguments)]
fn post_bound_converts(
    mut commands: Commands,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    progress: Res<CultProgress>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    crew: Query<&CrewMember, With<crate::utility_ai::UtilityAgent>>,
    guards: Query<(Entity, &Cultist, Has<crate::combat::Pursuit>)>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        return;
    };
    let Some(cult_id) = cult_arc(&roster)
        .filter(|arc| arc.outcome.is_none())
        .map(|arc| arc.id)
    else {
        return;
    };
    if progress.finale_started {
        return;
    }
    for stage in 0..progress.next_stage.min(script.stages.len()) {
        let post = script.guard_ward_index(stage);
        if roster
            .active_by_id(cult_id)
            .is_none_or(|cult| cult.objectives.get(post) != Some(&false))
            || posted_convert(&ledger, cult_id, post).is_some()
        {
            continue;
        }
        let Some(name) = ledger
            .active(crate::arc::AntagId::Cult, cult_id)
            .filter(|(_, entry, rung)| {
                *rung == crate::allegiance::Rung::Bound && entry.post.is_none()
            })
            .map(|(name, _, _)| name.clone())
            .find(|name| crew.iter().any(|member| member.name == *name))
        else {
            return;
        };
        let synthetic = guards
            .iter()
            .find(|(_, cultist, _)| cultist.wards_incident == Some(post));
        if synthetic.is_some_and(|(_, _, chasing)| chasing) {
            continue;
        }
        if let Some((entity, _, _)) = synthetic {
            commands.entity(entity).despawn();
        }
        if let Some(entry) = ledger.get_mut(&name) {
            entry.post = Some(post);
        }
        let line = format!(
            "{} {name} has taken the guard's place. They are not answering to their own name.",
            script.stages[stage].guard.clue
        );
        if let Some(cult) = roster.active_by_id_mut(cult_id) {
            expose(&mut ledger, cult, &mut radio, &name, line);
        }
    }
}

/// Posted Bound converts notice a chemist the way a synthetic guard does,
/// and hand their body to [`crate::combat::Pursuit`] through the utility
/// ownership contract. The combat leash hands it back; their vigil walks them
/// back to their post.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn aggro_bound_converts(
    mut commands: Commands,
    script: Option<Res<Script>>,
    arc_script: Option<Res<crate::arc::Script>>,
    campaign: Option<Res<crate::arc::Campaign>>,
    ledger: Res<crate::allegiance::AllegianceLedger>,
    spots: Res<CrisisSpots>,
    mut sentries: Query<
        (
            Entity,
            &CrewMember,
            &Transform,
            Option<&crate::utility_ai::CurrentAction>,
            &mut crate::utility_ai::ControlOwner,
            &mut crate::utility_ai::LocomotionOwner,
        ),
        (
            With<crate::utility_ai::UtilityAgent>,
            Without<crate::combat::Pursuit>,
            Without<crate::combat::AggroCooldown>,
        ),
    >,
    chemists: Query<(&Transform, &Body, &crate::body::Bloodstream), With<Chemist>>,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut sounds: Option<ResMut<Messages<crate::audio::EmitWorldSfx>>>,
) {
    let (Some(script), Some(arc_script), Some(roster)) = (script, arc_script, campaign) else {
        return;
    };
    let Some(campaign) = cult_arc(&roster) else {
        return;
    };
    let tuning = arc_script.showdown;
    for (entity, member, at, action, mut owner, mut locomotion) in &mut sentries {
        let Some(post) = ledger
            .get(&member.name)
            .filter(|entry| entry.campaign == campaign.id)
            .and_then(|entry| entry.post)
        else {
            continue;
        };
        if ledger.rung(&member.name, crate::arc::AntagId::Cult, campaign.id)
            != Some(crate::allegiance::Rung::Bound)
        {
            continue;
        }
        // Only at their post: a Bound convert walking back from a chase is
        // not standing guard yet.
        let Some(post_at) = guard_spot_for(&script, post).and_then(|spot| spots.get(spot)) else {
            continue;
        };
        if at.translation.distance(post_at.translation) > POST_RADIUS {
            continue;
        }
        let noticed = chemists.iter().any(|(player, body, blood)| {
            guard_sees(at.translation, player.translation, body, blood, &solids)
        });
        if !noticed {
            continue;
        }
        if crate::utility_ai::interrupt_utility_action(
            &mut commands,
            entity,
            action,
            &mut owner,
            &mut locomotion,
            crate::utility_ai::ControlOwner::Pursuit,
            crate::utility_ai::LocomotionOwner::Pursuit,
        )
        .is_err()
        {
            continue;
        }
        emit_sound(&mut sounds, crate::audio::Sfx::CultNotice, at.translation);
        commands.entity(entity).insert(
            crate::combat::Pursuit::new(tuning.speed, tuning.hit_every_seconds, tuning.hit_brute)
                .with_notice(),
        );
        crate::stagecraft::action(
            &mut commands,
            crate::stagecraft::ActionCue {
                actor: entity,
                item: None,
                kind: crate::stagecraft::ActionKind::CultNotice,
                target: at.translation,
            },
        );
    }
}

/// How near its post a Bound convert must be to count as standing guard.
const POST_RADIUS: f32 = 2.5;

/// The authored map spot for objective slot `post`, when it is a guard's.
pub(crate) fn guard_spot_for(script: &CultScript, post: usize) -> Option<&str> {
    (0..script.stages.len())
        .find(|stage| script.guard_ward_index(*stage) == post)
        .map(|stage| script.stages[stage].guard.spot.as_str())
}

/// What a freed resident is worth: a name, or failing that a lead.
#[allow(clippy::too_many_arguments)]
fn handle_freed_converts(
    mut commands: Commands,
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    mut freed: MessageReader<crate::allegiance::HoldBroken>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        freed.clear();
        return;
    };
    for broken in freed.read() {
        if broken.faction != crate::arc::AntagId::Cult {
            continue;
        }
        let Some(campaign) = roster.active_by_id_mut(broken.campaign) else {
            continue;
        };
        if let Some(post) = broken.post {
            // A Bound defender on the floor is a guard down, exactly like a
            // synthetic one — minus the despawn: this is a crew member, and
            // Medical will come for them.
            if campaign.resolve_objective(post) {
                crate::arc::nudge_plot(campaign, WARD_RELIEF);
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Lab,
                        format!(
                            "{} goes down. Whatever they were guarding is exposed now.",
                            broken.name
                        ),
                    )
                    .positive()
                    .urgent(),
                );
            }
        }
        if broken.was != crate::allegiance::Rung::Bound {
            crate::speech::say(
                &mut commands,
                broken.entity,
                "...What was I doing in there? Who have I been talking to?",
                crate::speech::SpeechTone::Wary,
            );
        }
        crate::arc::nudge_plot(campaign, script.conversion.break_plot);
        // Free now; no longer a person of interest.
        campaign.exposed.retain(|name| *name != broken.name);

        // The one they would know best is whoever is deepest in.
        if let Some(named) = deepest_unexposed(&ledger, campaign.id) {
            let line = format!(
                "{} is coming out of it. They say {named} has been going to the Chapel too.",
                broken.name
            );
            expose(&mut ledger, campaign, &mut radio, &named, line);
            info!("cult convert freed: {} (was {:?})", broken.name, broken.was);
            continue;
        }
        let line = if reveal_next_objective(&db, &script, campaign, &mut radio) {
            format!(
                "{} is coming out of it, and remembers where the others have been working.",
                broken.name
            )
        } else {
            progress.banked_intel += 1;
            format!(
                "{} is coming out of it. What they remember will make the next sign easier to read.",
                broken.name
            )
        };
        radio.push(
            RadioEntry::new(crate::radio::RadioChannel::Common, line)
                .positive()
                .urgent(),
        );
        info!("cult convert freed: {} (was {:?})", broken.name, broken.was);
    }
}

/// Whether this body is swimming in something that makes it easy to talk
/// round — the chemistry the Cult feeds its congregation.
pub(crate) fn suggestible(blood: &crate::body::Bloodstream) -> bool {
    use chem_sim::StatusKind;
    [StatusKind::Euphoric, StatusKind::Hallucinating]
        .into_iter()
        .any(|kind| blood.0.status(kind).intensity > 0.0)
}

/// Fewest converts a rite needs in the pews to count.
const RITE_QUORUM: usize = 2;

/// A rite in progress. Authority-only and deliberately unsaved: a reload
/// mid-rite simply loses that gathering, the same as a fire drill.
#[derive(Resource, Debug)]
pub struct RiteOpen {
    pub campaign: crate::arc::CampaignId,
    pub remaining: f32,
    pub attendees: std::collections::BTreeMap<String, RiteAttendance>,
}

impl Default for RiteOpen {
    fn default() -> Self {
        Self {
            campaign: crate::arc::CampaignId(0),
            remaining: 0.0,
            attendees: Default::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RiteAttendance {
    pub pew: String,
    pub action_instance: u64,
}

/// Preventive chemistry is the same category match used to break a hold.
pub(crate) fn clear_headed(
    db: &ChemDb,
    breaker: Option<&crate::allegiance::HoldBreaker>,
    blood: &crate::body::Bloodstream,
) -> bool {
    breaker.is_some_and(|breaker| {
        crate::orders::category_units(db, &blood.0.blood, breaker.treatment).is_positive()
    })
}

fn release_closed_attendance(world: &mut World) {
    let closing = world
        .query::<&crate::utility_ai::CurrentAction>()
        .iter(world)
        .any(|action| {
            action.key.action == crate::utility_ai::UtilityActionId::AttendRite
                && action.phase == crate::utility_ai::ActionPhase::Resolving
        });
    if closing
        && world.contains_resource::<crate::utility_ai::ReservationBook>()
        && world.contains_resource::<Messages<crate::utility_ai::UtilityActionResolved>>()
    {
        world
            .run_system_cached(crate::utility_ai::resolve_reference_actions)
            .expect("normal utility resolver releases closed Cult attendance");
    }
}

fn finish_attendance(
    actions: &mut Query<&mut crate::utility_ai::CurrentAction>,
    result: crate::utility_ai::ActionResult,
) {
    for mut action in actions.iter_mut() {
        if action.key.action == crate::utility_ai::UtilityActionId::AttendRite {
            action.finish(result);
        }
    }
}

/// Banks a delivered stage's product as sacrament, when it is the kind of
/// thing a congregation takes. Flash powder is a component, not a sacrament.
fn bank_sacrament(db: &ChemDb, script: &CultScript, stage: usize, progress: &mut CultProgress) {
    let Some(stage) = script.stages.get(stage) else {
        return;
    };
    let illicit = db.reagents.id_of(&stage.reagent).is_some_and(|id| {
        db.reagents
            .get(id)
            .categories
            .contains(&chem_sim::Category::Illicit)
    });
    if illicit {
        progress
            .sacrament
            .push((stage.reagent.clone(), stage.amount));
    }
}

/// Opens a rite on the Cult's own clock, and settles it when it closes.
///
/// The clock only runs while there is a congregation to call. Attendance is
/// recorded by `utility_ai::cult_acts` as converts actually reach a pew;
/// this system only reads it.
#[allow(clippy::too_many_arguments)]
fn run_rites(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<crate::arc::Campaign>>,
    mut progress: ResMut<CultProgress>,
    mut ledger: ResMut<crate::allegiance::AllegianceLedger>,
    rite: Option<ResMut<RiteOpen>>,
    mut crew: Query<(
        Entity,
        &CrewMember,
        &mut crate::body::Bloodstream,
        &mut Body,
    )>,
    mut actions: Query<&mut crate::utility_ai::CurrentAction>,
    mut radio: ResMut<RadioLog>,
    transforms: Query<&Transform, With<CrewMember>>,
    spots: Res<crate::utility_ai::UtilitySpots>,
    owners: Query<&crate::utility_ai::ControlOwner>,
    mut sounds: Option<ResMut<Messages<crate::audio::EmitWorldSfx>>>,
) {
    let (Some(script), Some(mut roster)) = (script, campaign) else {
        return;
    };
    let Some((cult_id, resolved)) = cult_arc(&roster).map(|arc| (arc.id, arc.outcome.is_some()))
    else {
        return;
    };
    let def = &script.conversion;
    if resolved || progress.finale_started {
        if rite.is_some() {
            finish_attendance(&mut actions, crate::utility_ai::ActionResult::Interrupted);
            commands.remove_resource::<RiteOpen>();
        }
        return;
    }
    let Some(mut rite) = rite else {
        let congregation = ledger.count_at_least(
            crate::arc::AntagId::Cult,
            cult_id,
            crate::allegiance::Rung::Hidden,
        );
        if congregation < RITE_QUORUM {
            return;
        }
        if progress.rite_remaining <= 0.0 {
            progress.rite_remaining = rand::rng().random_range(def.rite_every.0..=def.rite_every.1);
            return;
        }
        progress.rite_remaining -= time.delta_secs();
        if progress.rite_remaining > 0.0 {
            return;
        }
        progress.rite_remaining = 0.0;
        commands.insert_resource(RiteOpen {
            remaining: def.rite_seconds,
            campaign: cult_id,
            attendees: Default::default(),
        });
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Lab,
                "Service reports the Chapel lights are on and the door is shut. Nobody booked it.",
            )
            .negative(),
        );
        info!("cult rite opened");
        return;
    };

    if rite.campaign != cult_id {
        finish_attendance(&mut actions, crate::utility_ai::ActionResult::Interrupted);
        commands.remove_resource::<RiteOpen>();
        return;
    }
    rite.attendees.retain(|name, attendance| {
        crew.iter().any(|(entity, member, blood, body)| {
            member.name == *name
                && owners
                    .get(entity)
                    .is_ok_and(|owner| *owner == crate::utility_ai::ControlOwner::UtilityAction)
                && !body.0.collapsed
                && !blood.0.incapacitated()
                && !blood.0.knocked_down()
                && ledger
                    .rung(name, crate::arc::AntagId::Cult, cult_id)
                    .is_some()
                && actions.get(entity).is_ok_and(|action| {
                    action.instance == attendance.action_instance
                        && action.key.action == crate::utility_ai::UtilityActionId::AttendRite
                        && action.phase == crate::utility_ai::ActionPhase::Performing
                        && action.phase_elapsed >= 20.0
                })
                && spots
                    .get(&attendance.pew)
                    .zip(transforms.get(entity).ok())
                    .is_some_and(|(pew, at)| {
                        at.translation.is_finite() && at.translation.distance(pew.at) <= 1.5
                    })
        })
    });
    rite.remaining -= time.delta_secs();
    if rite.remaining > 0.0 {
        return;
    }
    let attendees = std::mem::take(&mut rite.attendees);
    finish_attendance(&mut actions, crate::utility_ai::ActionResult::Completed);
    commands.remove_resource::<RiteOpen>();
    if attendees.len() < RITE_QUORUM {
        info!("cult rite closed without a quorum ({})", attendees.len());
        return;
    }

    let caps = def.caps(progress.next_stage);
    for (entity, member, mut blood, mut body) in &mut crew {
        if !attendees.get(&member.name).is_some_and(|attendance| {
            actions
                .get(entity)
                .is_ok_and(|action| action.instance == attendance.action_instance)
        }) {
            continue;
        }
        let multiplier = if suggestible(&blood) {
            def.suggestible_multiplier
        } else {
            1.0
        };
        ledger.nudge(
            &member.name,
            crate::arc::AntagId::Cult,
            cult_id,
            def.rite_gain * multiplier,
            caps,
        );
        // Served from the oldest stock first. Real volume: what one attendee
        // takes, the next cannot.
        let Some((key, units)) = progress.sacrament.first_mut() else {
            continue;
        };
        let Some(reagent) = db.reagents.id_of(key) else {
            progress.sacrament.remove(0);
            continue;
        };
        let served = (*units).min(def.sacrament_dose);
        *units -= served;
        if *units == 0 {
            progress.sacrament.remove(0);
        }
        let mut dose = chem_sim::Solution::unbounded();
        let _ = dose.add(reagent, Units::whole(served as i32));
        let blood = &mut blood.0;
        blood.receive(&mut dose, chem_sim::Route::Ingested, &mut body.0, &db);
        if served > 0 {
            if let Ok(at) = transforms.get(entity) {
                emit_sound(&mut sounds, crate::audio::Sfx::Drink, at.translation);
            }
        }
    }
    if let Some(cult) = roster.active_by_id_mut(cult_id) {
        crate::arc::nudge_plot(cult, def.rite_plot);
    }
    radio.push(
        RadioEntry::new(
            crate::radio::RadioChannel::Lab,
            format!(
                "Service: {} people came out of the Chapel together just now. None of them will say what it was.",
                attendees.len()
            ),
        )
        .negative()
        .urgent(),
    );
    info!("cult rite closed with {} attendees", attendees.len());
}

/// Attach the authored GLB as a child so the replicated gameplay transform
/// stays authoritative and presentation can later pulse/dissolve locally.
fn dress_incidents(
    mut commands: Commands,
    assets: Option<Res<CultVisualAssets>>,
    new: Query<(Entity, &CultVisual), Without<CultDressed>>,
) {
    let Some(assets) = assets else { return };
    for (entity, visual) in &new {
        commands.entity(entity).insert(CultDressed);
        commands.entity(entity).insert_if_new(Visibility::default());
        commands.spawn((
            Name::new(format!("Cult {:?} visual", visual.0)),
            WorldAssetRoot(assets.scenes[visual.0.index()].clone()),
            // Crisis spots use the same one-metre body-origin convention as
            // guards. Props are authored from the floor, so only their visual
            // child moves down; the replicated interaction root stays put.
            Transform::from_xyz(0.0, -1.0, 0.0),
            Visibility::default(),
            ChildOf(entity),
        ));
    }
}

#[derive(Component)]
struct CultDressed;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::{CarrySlot, Hand};
    use crate::orders::{Department, Outcome};
    use std::collections::HashSet;

    fn data() -> chem_sim::ChemData {
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    fn script() -> CultScript {
        ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap()
    }

    #[test]
    fn cult_ron_parses_and_the_identity_is_off_the_ordinary_roster() {
        let data = data();
        let script = script();
        assert!(!script.name.trim().is_empty());
        assert!(
            Department::from_role(&script.role).is_some(),
            "'{}' names a role no department recognises",
            script.role
        );
        assert!(
            script.stages.len() >= 2,
            "no escalation without at least two stages"
        );
        let roster: Vec<crate::crew::CrewDef> =
            ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
        assert!(roster.iter().all(|member| member.name != script.name));
        let mut spots = HashSet::new();
        for stage in &script.stages {
            assert!(
                data.reagents.id_of(&stage.reagent).is_some(),
                "'{}' names no real reagent",
                stage.reagent
            );
            assert!(!stage.pretext.trim().is_empty());
            assert!(!stage.ritual_line.trim().is_empty());
            assert_eq!(
                stage.incidents.len(),
                2,
                "each accepted deal must leave two leads"
            );
            assert!(data.reagents.id_of(&stage.reward_reagent).is_some());
            for incident in &stage.incidents {
                assert!(!incident.name.trim().is_empty());
                assert!(!incident.clue.trim().is_empty());
                assert!(!incident.spot.trim().is_empty());
                assert!(
                    spots.insert(incident.spot.as_str()),
                    "'{}' is reused; each manifestation needs its own authored place",
                    incident.spot
                );
                assert!(data.reagents.id_of(&incident.treatment).is_some());
                assert!(incident.amount > 0);
            }
            assert!(!stage.guard.name.trim().is_empty());
            assert!(!stage.guard.clue.trim().is_empty());
            assert!(!stage.guard.spot.trim().is_empty());
            assert!(
                spots.insert(stage.guard.spot.as_str()),
                "'{}' is reused; the guard needs its own authored place",
                stage.guard.spot
            );
            assert!(
                roster.iter().all(|member| member.name != stage.guard.name),
                "'{}' is on the ordinary roster, so a legitimate order could pick it",
                stage.guard.name
            );
        }
        assert!(!script.altar.name.trim().is_empty());
        assert!(!script.altar.clue.trim().is_empty());
        assert!(!script.altar.spot.trim().is_empty());
        assert!(
            spots.insert(script.altar.spot.as_str()),
            "'{}' is reused; the altar needs its own authored place",
            script.altar.spot
        );
        assert!(data.reagents.id_of(&script.altar.treatment).is_some());
        assert!(script.altar.amount > 0);

        let conversion = &script.conversion;
        assert!(
            data.reagents.id_of(&conversion.break_treatment).is_some(),
            "'{}' names no real reagent, so no convert could ever be freed",
            conversion.break_treatment
        );
        assert!(conversion.break_amount > 0);
        assert!(!conversion.cap_by_wave.is_empty());
        for immune in &conversion.immune {
            assert!(
                roster.iter().any(|member| &member.name == immune),
                "'{immune}' is not on the roster; the immunity protects nobody"
            );
        }

        let expected_visuals = [
            CultVisualId::WetChalkSigil,
            CultVisualId::WhisperingResidue,
            CultVisualId::BleedingOfferingBowl,
            CultVisualId::ScorchedInvocation,
            CultVisualId::AirlessCandle,
            CultVisualId::RiftSealScar,
        ];
        let authored_visuals: Vec<_> = script
            .stages
            .iter()
            .flat_map(|stage| stage.incidents.iter().map(|incident| incident.visual))
            .collect();
        assert_eq!(authored_visuals, expected_visuals);
        assert_eq!(script.altar.visual, CultVisualId::OuterAltarWard);
        assert_eq!(
            script
                .stages
                .iter()
                .map(|stage| stage.guard.tier)
                .collect::<Vec<_>>(),
            [
                CultistTier::Watching,
                CultistTier::Silent,
                CultistTier::Blooded
            ]
        );
    }

    #[test]
    fn every_cult_visual_is_a_valid_game_asset() {
        for visual in CultVisualId::ALL {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets")
                .join(visual.path());
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
            let gltf = bevy::gltf::gltf::Gltf::from_slice(&bytes)
                .unwrap_or_else(|error| panic!("{} is not valid glTF: {error}", path.display()));
            assert_eq!(
                gltf.scenes().count(),
                1,
                "{} needs one runtime scene",
                path.display()
            );
        }
    }

    #[test]
    fn the_final_stage_reagent_has_real_release_behavior() {
        // Proves the "real chemistry" claim in the module doc rather than
        // trusting its prose. Flash powder is now transportable until it is
        // released, so the hazard belongs to its product profile instead of
        // firing as a generic reaction smoke effect while it is prepared.
        let data = data();
        let script = script();
        let last = script.stages.last().expect("at least one stage");
        let reaction = data
            .reactions
            .iter()
            .find(|reaction| {
                reaction
                    .products
                    .iter()
                    .any(|(id, _)| data.reagents.get(*id).key == last.reagent)
            })
            .unwrap_or_else(|| panic!("'{}' is never produced by any reaction", last.reagent));
        let product = reaction
            .products
            .iter()
            .find_map(|(id, _)| (data.reagents.get(*id).key == last.reagent).then_some(*id))
            .expect("the reaction was selected by this product");
        assert!(
            data.reagents
                .get(product)
                .world_effects
                .iter()
                .copied()
                .any(chem_sim::WorldEffect::is_harmful),
            "'{}' needs a real hazardous release effect, or the finale is all bark",
            last.reagent
        );
    }

    fn resolution_app() -> App {
        let arc_script: crate::arc::ArcScript =
            ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap();
        let steps = arc_script
            .antagonist(crate::arc::AntagId::Cult)
            .unwrap()
            .counter_steps
            .len();
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .insert_resource(crate::threat::Authored(arc_script))
            .insert_resource(crate::arc::Campaign::new(
                crate::arc::AntagId::Cult,
                crate::arc::Mode::Chemist,
                steps,
            ))
            .insert_resource(ChemDb(data()))
            .insert_resource(CrisisSpots::default())
            .init_resource::<CultProgress>()
            .init_resource::<RadioLog>()
            .init_resource::<crate::allegiance::AllegianceLedger>()
            .add_message::<OrderResolved>()
            .add_systems(Update, handle_cult_resolution);
        app
    }

    fn resolve(app: &mut App, name: &str, outcome: Outcome) {
        let cult_name = app.world().resource::<Script>().name.clone();
        if name == cult_name {
            let stage = app.world().resource::<CultProgress>().next_stage;
            app.world_mut().resource_mut::<CultProgress>().offered_stage = Some(stage);
        }
        app.world_mut().write_message(OrderResolved {
            name: name.to_string(),
            role: "Cargo".to_string(),
            reagent: None,
            category: None,
            outcome,
            kind: crate::orders::OrderKind::Hostile,
            quality: None,
            development: false,
            campaign: None,
            counter_step: None,
        });
        app.update();
    }

    #[test]
    fn a_successful_stage_advances_the_ritual() {
        let mut app = resolution_app();
        let name = app.world().resource::<Script>().0.name.clone();

        resolve(&mut app, &name, Outcome::Success);

        assert_eq!(app.world().resource::<CultProgress>().next_stage, 1);
    }

    #[test]
    fn declining_a_stage_never_advances_the_ritual() {
        let mut app = resolution_app();
        let name = app.world().resource::<Script>().0.name.clone();

        resolve(&mut app, &name, Outcome::Expired);
        resolve(&mut app, &name, Outcome::Wrong);

        assert_eq!(
            app.world().resource::<CultProgress>().next_stage,
            0,
            "only a real, good delivery should move the ritual forward"
        );
    }

    #[test]
    fn an_unrelated_resolution_never_advances_the_ritual() {
        let mut app = resolution_app();

        resolve(&mut app, "Someone Else", Outcome::Success);

        assert_eq!(app.world().resource::<CultProgress>().next_stage, 0);
    }

    // -- the campaign arc --------------------------------------------------

    /// `resolution_app` with a live Cult campaign attached.
    fn campaign_app() -> App {
        let arc_script: crate::arc::ArcScript =
            ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap();
        let steps = arc_script
            .antagonist(crate::arc::AntagId::Cult)
            .unwrap()
            .counter_steps
            .len();

        let cult_script = script();
        let mut spots = CrisisSpots::default();
        for (index, incident) in cult_script
            .stages
            .iter()
            .flat_map(|stage| &stage.incidents)
            .enumerate()
        {
            spots.insert(
                incident.spot.clone(),
                Transform::from_xyz(index as f32 * 3.0, 1.0, index as f32 * -2.0),
            );
        }
        for (index, stage) in cult_script.stages.iter().enumerate() {
            spots.insert(
                stage.guard.spot.clone(),
                Transform::from_xyz(100.0 + index as f32 * 3.0, 1.0, -100.0),
            );
        }
        spots.insert(
            cult_script.altar.spot.clone(),
            Transform::from_xyz(200.0, 1.0, 200.0),
        );

        let mut app = resolution_app();
        app.insert_resource(crate::threat::Authored(arc_script))
            .insert_resource(crate::arc::Campaign::new(
                crate::arc::AntagId::Cult,
                crate::arc::Mode::Chemist,
                steps,
            ))
            .insert_resource(spots);
        app
    }

    #[test]
    fn a_fulfilled_stage_moves_the_ritual_toward_its_end() {
        let mut app = campaign_app();
        let name = app.world().resource::<Script>().0.name.clone();
        let per_aid = app.world().resource::<crate::arc::Script>().plot_per_aid;

        resolve(&mut app, &name, Outcome::Success);

        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            WAVE_PLOT + per_aid,
            "the ritual advancing is the Cult advancing — otherwise the whole \
             authored chain could run with the plot meter untouched"
        );
    }

    #[test]
    fn declining_a_stage_moves_nothing_at_all() {
        let mut app = campaign_app();
        let name = app.world().resource::<Script>().0.name.clone();

        resolve(&mut app, &name, Outcome::Wrong);

        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            0
        );
        assert_eq!(app.world().resource::<CultProgress>().next_stage, 0);
    }

    #[test]
    fn an_accepted_stage_creates_two_visible_incidents_and_a_reward() {
        let mut app = campaign_app();
        app.insert_resource(ChemDb(data()));
        let name = app.world().resource::<Script>().0.name.clone();
        resolve(&mut app, &name, Outcome::Success);
        app.world_mut().flush();
        let mut anchors = app.world_mut().query::<(&RitualAnchor, &Transform)>();
        let mut placed: Vec<(usize, Vec3)> = anchors
            .iter(app.world())
            .map(|(anchor, transform)| (anchor.index, transform.translation))
            .collect();
        placed.sort_by_key(|(index, _)| *index);
        assert_eq!(
            placed,
            vec![
                (1, Vec3::new(0.0, 1.0, 0.0)),
                (2, Vec3::new(3.0, 1.0, -2.0))
            ]
        );
        assert_eq!(
            app.world_mut()
                .query::<&Container>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives,
            // Index 0 is the altar's reserved slot — see
            // `CultScript::stage_ward_base` — resized-into alongside stage
            // 0's own two anchors and guard even though nothing has spawned
            // there yet.
            vec![false, false, false, false]
        );
    }

    #[test]
    fn a_missing_cult_spot_skips_only_that_manifestation() {
        let mut app = campaign_app();
        app.insert_resource(ChemDb(data()));
        let first = script().stages[0].incidents[0].clone();
        let mut spots = CrisisSpots::default();
        spots.insert(
            first.spot,
            Transform::from_translation(Vec3::new(9.0, 1.0, 4.0)),
        );
        app.insert_resource(spots);
        let name = app.world().resource::<Script>().0.name.clone();

        resolve(&mut app, &name, Outcome::Success);
        app.world_mut().flush();

        let mut anchors = app.world_mut().query::<(&RitualAnchor, &Transform)>();
        let spawned: Vec<(usize, Vec3)> = anchors
            .iter(app.world())
            .map(|(anchor, transform)| (anchor.index, transform.translation))
            .collect();
        assert_eq!(spawned, vec![(1, Vec3::new(9.0, 1.0, 4.0))]);
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives,
            vec![false, false, false, false],
            "the skipped flag stays unresolved so a later session can restore it"
        );
    }

    #[test]
    fn save_restore_waits_for_the_map_and_never_wraps_incident_spots() {
        let mut content = script();
        let template = content.stages[0].incidents[0].clone();
        for index in 6..8 {
            let mut extra = template.clone();
            extra.name = format!("Restored manifestation {index}");
            extra.spot = format!("cult.restore_{index}");
            content.stages.last_mut().unwrap().incidents.push(extra);
        }
        let incidents: Vec<CultIncidentDef> = content
            .stages
            .iter()
            .flat_map(|stage| stage.incidents.iter().cloned())
            .collect();
        assert!(incidents.len() > 6);

        let mut spots = CrisisSpots::default();
        let expected: Vec<Vec3> = incidents
            .iter()
            .enumerate()
            .map(|(index, incident)| {
                let position = Vec3::new(index as f32 * 2.0, 1.0, index as f32 * -3.0);
                spots.insert(incident.spot.clone(), Transform::from_translation(position));
                position
            })
            .collect();
        let mut campaign =
            crate::arc::Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 0);
        // Not `incidents.len()`: the ward vector also reserves the altar's
        // slot and one guard slot per stage (see `CultScript::guard_ward_index`),
        // and the padded last stage means its block is wider than the
        // shipped content's. The guard slot of the last stage is always the
        // highest index in the whole scheme.
        let vector_len = content.guard_ward_index(content.stages.len() - 1) + 1;
        campaign.sole_mut().objectives = vec![false; vector_len];

        let mut app = App::new();
        app.insert_resource(threat::Authored(content))
            .insert_resource(campaign)
            .insert_resource(ChemDb(data()))
            .insert_resource(spots)
            .init_resource::<CultIncidentsRestored>()
            .init_resource::<RadioLog>()
            .init_resource::<crate::allegiance::AllegianceLedger>()
            .init_resource::<CultProgress>()
            .add_systems(
                Update,
                restore_incidents.run_if(resource_exists::<MapReady>),
            );

        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&RitualAnchor>()
                .iter(app.world())
                .count(),
            0,
            "save entities must not restore against an incomplete map"
        );
        assert!(app.world().resource::<CultIncidentsRestored>().0.is_none());

        app.insert_resource(MapReady);
        app.update();

        let mut query = app.world_mut().query::<(&RitualAnchor, &Transform)>();
        let mut restored: Vec<(usize, Vec3)> = query
            .iter(app.world())
            .map(|(anchor, transform)| (anchor.index, transform.translation))
            .collect();
        restored.sort_by_key(|(index, _)| *index);
        assert_eq!(restored.len(), incidents.len());
        for ((index, actual), expected) in restored.iter().zip(expected) {
            assert_eq!(*actual, expected, "incident {index} reused another spot");
        }
    }

    #[test]
    fn treatment_accepts_a_category_peer_but_rejects_an_unrelated_chemical() {
        let db = ChemDb(data());
        let cure = db.reagents.id_of("dylovene").unwrap();
        let tricordrazine = db.reagents.id_of("tricordrazine").unwrap();
        let water = db.reagents.id_of("water").unwrap();
        let mut valid = chem_sim::Solution::unbounded();
        let mut invalid = chem_sim::Solution::unbounded();
        let _ = valid.add(tricordrazine, Units::whole(10));
        let _ = invalid.add(water, Units::whole(10));
        assert_eq!(
            crate::orders::category_units(&db, &valid, cure),
            Units::whole(10)
        );
        assert!(!crate::orders::category_units(&db, &invalid, cure).is_positive());
    }

    #[test]
    fn the_closed_lab_slows_the_ritual_clock_without_stopping_it() {
        let mut open = 10.0;
        let mut closed = 10.0;
        assert!(!tick_wave_clock(&mut open, 4.0, true));
        assert!(!tick_wave_clock(&mut closed, 4.0, false));
        assert_eq!(open, 6.0);
        assert_eq!(closed, 8.0);

        assert!(tick_wave_clock(&mut closed, 16.0, false));
    }

    #[test]
    fn wave_delays_use_the_authored_first_and_later_windows() {
        for _ in 0..64 {
            let first = roll_wave_delay(0);
            let later = roll_wave_delay(1);
            assert!((FIRST_WAVE_SECONDS.0..=FIRST_WAVE_SECONDS.1).contains(&first));
            assert!((LATER_WAVE_SECONDS.0..=LATER_WAVE_SECONDS.1).contains(&later));
        }
    }

    #[test]
    fn five_direct_interventions_expose_the_finale_but_four_do_not() {
        let mut campaign =
            crate::arc::Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().objectives = vec![true; FINALE_WARDS - 1];
        assert!(!enough_wards(campaign.sole()));
        campaign.sole_mut().objectives.push(true);
        assert!(enough_wards(campaign.sole()));
    }

    #[test]
    fn department_intel_reports_one_live_objective_at_a_time() {
        let db = ChemDb(data());
        let script = script();
        let mut campaign =
            crate::arc::Campaign::new(crate::arc::AntagId::Cult, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().objectives = vec![false, false, false];
        let mut radio = RadioLog::default();

        assert!(reveal_next_objective(
            &db,
            &script,
            campaign.sole_mut(),
            &mut radio
        ));
        assert_eq!(campaign.sole().objective_intel, vec![true, false, false]);
        assert!(reveal_next_objective(
            &db,
            &script,
            campaign.sole_mut(),
            &mut radio
        ));
        assert_eq!(campaign.sole().objective_intel, vec![true, true, false]);
    }

    // -- guards and the altar -----------------------------------------------

    #[test]
    fn a_fulfilled_stage_spawns_a_guard_at_its_authored_ward_index() {
        let mut app = campaign_app();
        app.insert_resource(ChemDb(data()));
        let name = app.world().resource::<Script>().0.name.clone();
        let expected_index = app.world().resource::<Script>().0.guard_ward_index(0);

        resolve(&mut app, &name, Outcome::Success);
        app.world_mut().flush();

        let mut guards = app.world_mut().query::<&Cultist>();
        let wards: Vec<Option<usize>> =
            guards.iter(app.world()).map(|c| c.wards_incident).collect();
        assert_eq!(wards, vec![Some(expected_index)]);
    }

    #[test]
    fn a_missing_guard_spot_skips_only_that_guard() {
        let mut app = campaign_app();
        app.insert_resource(ChemDb(data()));
        // A registry with the stage's two anchor spots but not its guard's.
        let cult_script = script();
        let mut spots = CrisisSpots::default();
        for incident in &cult_script.stages[0].incidents {
            spots.insert(incident.spot.clone(), Transform::from_xyz(1.0, 1.0, 1.0));
        }
        app.insert_resource(spots);
        let name = app.world().resource::<Script>().0.name.clone();
        let guard_index = cult_script.guard_ward_index(0);

        resolve(&mut app, &name, Outcome::Success);
        app.world_mut().flush();

        assert_eq!(
            app.world_mut()
                .query::<&Cultist>()
                .iter(app.world())
                .count(),
            0,
            "no map spot, no guard — but the anchors it did have a place for should still land"
        );
        assert_eq!(
            app.world_mut()
                .query::<&RitualAnchor>()
                .iter(app.world())
                .count(),
            2
        );
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives
                .get(guard_index),
            Some(&false),
            "the skipped guard's ward stays unresolved so a later session can restore it"
        );
    }

    #[test]
    fn putting_a_guard_down_credits_its_ward_and_despawns_it() {
        let mut app = campaign_app();
        app.add_systems(Update, credit_defeated_guards);
        let index = app.world().resource::<Script>().0.guard_ward_index(0);
        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .sole_mut()
            .objectives = vec![false; index + 1];
        let entity = app
            .world_mut()
            .spawn((
                Cultist {
                    wards_incident: Some(index),
                    tier: CultistTier::Watching,
                },
                Body::default(),
            ))
            .id();
        app.world_mut().get_mut::<Body>(entity).unwrap().0.collapsed = true;

        app.update();

        assert!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives[index]
        );
        assert_eq!(
            app.world_mut()
                .query::<&Cultist>()
                .iter(app.world())
                .count(),
            0,
            "a defeated guard should be gone, not left standing"
        );
    }

    #[test]
    fn an_idle_guard_notices_a_nearby_chemist_and_gives_chase() {
        let mut app = campaign_app();
        app.add_systems(Update, aggro_cultists);
        let near = app
            .world_mut()
            .spawn((
                Cultist {
                    wards_incident: Some(3),
                    tier: CultistTier::Watching,
                },
                Transform::from_xyz(0.0, 0.0, 0.0),
            ))
            .id();
        let far = app
            .world_mut()
            .spawn((
                Cultist {
                    wards_incident: Some(6),
                    tier: CultistTier::Silent,
                },
                Transform::from_xyz(0.0, 0.0, GUARD_AGGRO_RADIUS * 10.0),
            ))
            .id();
        app.world_mut().spawn((
            Chemist {
                client: bevy_replicon::prelude::ClientId::Server,
            },
            Transform::from_xyz(1.0, 0.0, 0.0),
            crate::body::Bloodstream::default(),
            Body::default(),
        ));

        app.update();

        assert!(
            app.world().get::<crate::combat::Pursuit>(near).is_some(),
            "a chemist standing right next to it should be noticed"
        );
        assert!(
            app.world().get::<crate::combat::Pursuit>(far).is_none(),
            "nothing should chase from clear across the map"
        );
    }

    #[test]
    fn saturn_x_concealment_shortens_hostile_visual_detection() {
        let mut app = campaign_app();
        app.add_systems(Update, aggro_cultists);
        let guard = app
            .world_mut()
            .spawn((
                Cultist {
                    wards_incident: Some(3),
                    tier: CultistTier::Watching,
                },
                Transform::from_xyz(0.0, 0.0, 0.0),
            ))
            .id();
        let mut blood = crate::body::Bloodstream::default();
        blood
            .0
            .add_status(chem_sim::StatusKind::Obscured, 10.0, 1.5);
        app.world_mut().spawn((
            Chemist {
                client: bevy_replicon::prelude::ClientId::Server,
            },
            Transform::from_xyz(4.0, 0.0, 0.0),
            blood,
            Body::default(),
        ));

        app.update();

        assert!(
            app.world().get::<crate::combat::Pursuit>(guard).is_none(),
            "a concealed chemist beyond the shortened radius should remain unnoticed"
        );
    }

    #[test]
    fn the_altar_is_restored_like_any_other_incident() {
        let mut app = campaign_app();
        app.insert_resource(MapReady);
        app.init_resource::<CultIncidentsRestored>();
        app.insert_resource(ChemDb(data()))
            .add_systems(Update, restore_incidents);

        app.update();
        app.world_mut().flush();

        let altar_index = CultScript::altar_ward_index();
        let mut anchors = app.world_mut().query::<&RitualAnchor>();
        let placed: Vec<usize> = anchors
            .iter(app.world())
            .map(|anchor| anchor.index)
            .collect();
        assert_eq!(
            placed,
            vec![altar_index],
            "the altar should exist from the start, unlike any stage-gated anchor"
        );
    }

    #[test]
    fn treating_the_altar_grants_its_own_ward() {
        let mut app = campaign_app();
        app.insert_resource(ChemDb(data()));
        app.insert_resource(MapReady);
        app.init_resource::<CultIncidentsRestored>();
        app.add_systems(
            Update,
            (restore_incidents, handle_incident_delivery).chain(),
        );
        app.add_message::<FromClient<InteractRequested>>();

        app.update();
        app.world_mut().flush();

        let altar_index = CultScript::altar_ward_index();
        let altar_entity = app
            .world_mut()
            .query::<(Entity, &RitualAnchor)>()
            .iter(app.world())
            .find(|(_, anchor)| anchor.index == altar_index)
            .map(|(entity, _)| entity)
            .expect("the altar should already be in the world");

        let cult_script = script();
        let treatment = data().reagents.id_of(&cult_script.altar.treatment).unwrap();
        let mut solution = chem_sim::Solution::unbounded();
        let _ = solution.add(treatment, Units::whole(cult_script.altar.amount as i32));
        let mut vial = Container::new(ContainerKind::Bottle);
        vial.solution = solution;
        let player = app
            .world_mut()
            .spawn((
                Chemist {
                    client: bevy_replicon::prelude::ClientId::Server,
                },
                ActiveHand::default(),
                Transform::from_xyz(200.0, 1.0, 200.0),
                Body::default(),
                crate::body::Bloodstream::default(),
            ))
            .id();
        app.world_mut().spawn((
            vial,
            HeldBy(player),
            InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ));
        app.world_mut().write_message(FromClient {
            client_id: bevy_replicon::prelude::ClientId::Server,
            message: InteractRequested {
                target: altar_entity,
            },
        });

        app.update();

        assert!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives[altar_index],
            "a properly-dosed altar should credit its ward exactly like any other incident"
        );
    }

    #[test]
    fn the_ritual_is_silent_in_a_save_that_drew_someone_else() {
        // The gate this thread gained when it was promoted from a Cargo
        // curiosity to one of the five main antagonists.
        let mut app = App::new();
        app.insert_resource(crate::arc::Campaign::new(
            crate::arc::AntagId::Spy,
            crate::arc::Mode::Chemist,
            4,
        ));
        assert!(
            !app.world_mut().run_system_cached(cult_runs).unwrap(),
            "a save fighting the Syndicate should never see an acolyte"
        );

        app.insert_resource(crate::arc::Campaign::new(
            crate::arc::AntagId::Cult,
            crate::arc::Mode::Chemist,
            4,
        ));
        assert!(app.world_mut().run_system_cached(cult_runs).unwrap());
    }

    fn cult_runs(campaign: Option<Res<crate::arc::Campaign>>) -> bool {
        crate::arc::is_active(crate::arc::AntagId::Cult)(campaign)
    }

    fn conversion_app() -> App {
        let mut app = App::new();
        app.insert_resource(threat::Authored(script()))
            .insert_resource(crate::arc::Campaign::new(
                crate::arc::AntagId::Cult,
                crate::arc::Mode::Chemist,
                4,
            ))
            .insert_resource(ChemDb(data()))
            .init_resource::<CultProgress>()
            .init_resource::<RadioLog>()
            .init_resource::<crate::allegiance::AllegianceLedger>()
            .add_message::<crate::allegiance::HoldBroken>()
            .add_systems(Update, (seed_converts, handle_freed_converts).chain());
        app
    }

    fn resident(app: &mut App, name: &str) -> Entity {
        app.world_mut()
            .spawn((
                Body::default(),
                crate::body::Bloodstream::default(),
                Transform::default(),
                CrewMember {
                    name: name.to_string(),
                    role: "Service".to_string(),
                },
                crate::utility_ai::UtilityControlBundle::new(crate::utility_ai::UtilityAgent::new(
                    name.len() as u64,
                    0,
                )),
                crate::utility_ai::NpcJobProfile::new(
                    crate::utility_ai::JobDomain::Service,
                    crate::utility_ai::NarrativeTier::Support,
                    [],
                ),
            ))
            .id()
    }

    fn members(app: &App) -> Vec<String> {
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        app.world()
            .resource::<crate::allegiance::AllegianceLedger>()
            .active(crate::arc::AntagId::Cult, campaign)
            .map(|(name, _, _)| name.clone())
            .collect()
    }

    #[test]
    fn each_landed_wave_plants_exactly_one_eligible_convert() {
        let mut app = conversion_app();
        resident(&mut app, "Warden Bex");
        app.update();
        assert!(members(&app).is_empty(), "no wave has landed yet");

        app.world_mut().resource_mut::<CultProgress>().next_stage = 1;
        app.update();
        assert!(
            members(&app).is_empty(),
            "the only resident is immune, so the seed waits"
        );
        assert_eq!(app.world().resource::<CultProgress>().seeded, 0);

        resident(&mut app, "Steward Amari");
        resident(&mut app, "Chef Dubois");
        app.update();
        app.update();
        assert_eq!(members(&app).len(), 1);
        assert_eq!(app.world().resource::<CultProgress>().seeded, 1);

        app.world_mut().resource_mut::<CultProgress>().next_stage = 2;
        app.update();
        assert_eq!(members(&app).len(), 2, "the second wave plants someone new");
        assert!(!members(&app).contains(&"Warden Bex".to_string()));
    }

    fn rite_app() -> App {
        let mut app = conversion_app();
        app.init_resource::<Time>()
            .init_resource::<crate::utility_ai::UtilitySpots>()
            .add_systems(
                Update,
                (
                    crate::utility_ai::cult_acts::record_rite_attendance,
                    run_rites,
                )
                    .chain()
                    .after(handle_freed_converts),
            );
        app
    }

    fn tick(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    fn turn(app: &mut App, name: &str, devotion: f32) {
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        app.world_mut()
            .resource_mut::<crate::allegiance::AllegianceLedger>()
            .nudge(
                name,
                crate::arc::AntagId::Cult,
                campaign,
                devotion,
                crate::allegiance::Caps {
                    members: 10,
                    bound: 10,
                },
            );
    }

    fn devotion(app: &App, name: &str) -> f32 {
        app.world()
            .resource::<crate::allegiance::AllegianceLedger>()
            .get(name)
            .map_or(0.0, |entry| entry.devotion)
    }

    fn qualify(app: &mut App, name: &str, pew: &str) {
        let entity = app
            .world_mut()
            .query::<(Entity, &CrewMember)>()
            .iter(app.world())
            .find(|(_, member)| member.name == name)
            .unwrap()
            .0;
        app.world_mut()
            .resource_mut::<crate::utility_ai::UtilitySpots>()
            .insert(pew, Vec3::ZERO, 1);
        app.world_mut()
            .entity_mut(entity)
            .insert(crate::utility_ai::test_rite_action(
                pew,
                entity.to_bits(),
                20.0,
            ));
    }

    fn open_rite(app: &mut App) {
        // Roll, then run the clock out.
        tick(app, 0.1);
        let remaining = app.world().resource::<CultProgress>().rite_remaining;
        assert!(
            remaining > 0.0,
            "a congregation of two starts the rite clock"
        );
        tick(app, remaining + 0.1);
        assert!(app.world().get_resource::<RiteOpen>().is_some());
    }

    #[test]
    fn no_rite_is_called_without_a_congregation() {
        let mut app = rite_app();
        turn(&mut app, "Ada", 0.3);
        tick(&mut app, 0.1);
        tick(&mut app, 10_000.0);
        assert!(app.world().get_resource::<RiteOpen>().is_none());
        assert_eq!(app.world().resource::<CultProgress>().rite_remaining, 0.0);
    }

    #[test]
    fn a_rite_with_a_quorum_deepens_its_attendees_once() {
        let mut app = rite_app();
        for name in ["Ada", "Bo", "Cy"] {
            let entity = resident(&mut app, name);
            app.world_mut()
                .entity_mut(entity)
                .insert((crate::body::Bloodstream::default(), Body::default()));
            turn(&mut app, name, 0.3);
        }
        open_rite(&mut app);
        qualify(&mut app, "Ada", "chapel.pew.1");
        qualify(&mut app, "Bo", "chapel.pew.2");
        let plot = app.world().resource::<crate::arc::Campaign>().sole().plot;
        let seconds = script().conversion.rite_seconds;
        tick(&mut app, seconds + 0.1);

        assert!(app.world().get_resource::<RiteOpen>().is_none());
        let gain = script().conversion.rite_gain;
        assert!((devotion(&app, "Ada") - (0.3 + gain)).abs() < 1e-4);
        assert!((devotion(&app, "Bo") - (0.3 + gain)).abs() < 1e-4);
        assert!(
            (devotion(&app, "Cy") - 0.3).abs() < 1e-4,
            "absent is absent"
        );
        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            plot + script().conversion.rite_plot
        );
    }

    #[test]
    fn a_rite_without_a_quorum_does_nothing() {
        let mut app = rite_app();
        turn(&mut app, "Ada", 0.3);
        turn(&mut app, "Bo", 0.3);
        open_rite(&mut app);
        resident(&mut app, "Ada");
        qualify(&mut app, "Ada", "chapel.pew.1");
        let plot = app.world().resource::<crate::arc::Campaign>().sole().plot;
        tick(&mut app, script().conversion.rite_seconds + 0.1);
        assert!((devotion(&app, "Ada") - 0.3).abs() < 1e-4);
        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            plot
        );
    }

    #[test]
    fn only_illicit_deliveries_become_sacrament_served_at_rites() {
        let db = ChemDb(data());
        let script = script();
        let mut progress = CultProgress::default();
        for stage in 0..script.stages.len() {
            bank_sacrament(&db, &script, stage, &mut progress);
        }
        assert!(
            progress
                .sacrament
                .iter()
                .all(|(key, _)| key != "flash_powder"),
            "the finale component is not a sacrament"
        );
        assert_eq!(
            progress.sacrament.first().map(|(key, _)| key.as_str()),
            Some("space_drugs")
        );

        let mut app = rite_app();
        app.world_mut().resource_mut::<CultProgress>().sacrament =
            vec![("space_drugs".to_string(), 7)];
        let mut bodies = Vec::new();
        for name in ["Ada", "Bo"] {
            let entity = resident(&mut app, name);
            app.world_mut()
                .entity_mut(entity)
                .insert((crate::body::Bloodstream::default(), Body::default()));
            bodies.push(entity);
            turn(&mut app, name, 0.3);
        }
        open_rite(&mut app);
        qualify(&mut app, "Ada", "chapel.pew.1");
        qualify(&mut app, "Bo", "chapel.pew.2");
        tick(&mut app, script.conversion.rite_seconds + 0.1);

        assert!(
            app.world().resource::<CultProgress>().sacrament.is_empty(),
            "seven units serve one full dose and one partial one, then run out"
        );
        for entity in bodies {
            assert!(!app
                .world()
                .get::<crate::body::Bloodstream>(entity)
                .unwrap()
                .0
                .is_empty());
        }
    }

    /// A save with stage one landed and its synthetic guard at post.
    fn posting_app() -> (App, Entity, usize) {
        let mut app = conversion_app();
        let post = script().guard_ward_index(0);
        app.world_mut().resource_mut::<CultProgress>().next_stage = 1;
        app.world_mut().resource_mut::<CultProgress>().seeded = 1;
        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .sole_mut()
            .reserve_objectives(post + 1);
        let guard = app
            .world_mut()
            .spawn(Cultist {
                wards_incident: Some(post),
                tier: CultistTier::Watching,
            })
            .id();
        app.add_systems(Update, post_bound_converts);
        (app, guard, post)
    }

    #[test]
    fn a_bound_convert_relieves_the_masked_stranger_at_a_guard_post() {
        let (mut app, guard, post) = posting_app();
        resident(&mut app, "Miner Sato");
        app.update();
        assert!(
            app.world().get_entity(guard).is_ok(),
            "nobody Bound yet, so the synthetic guard stays"
        );

        turn(&mut app, "Miner Sato", 0.95);
        app.update();
        assert!(app.world().get_entity(guard).is_err(), "relieved");
        let ledger = app
            .world()
            .resource::<crate::allegiance::AllegianceLedger>();
        assert_eq!(ledger.get("Miner Sato").unwrap().post, Some(post));
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .exposed,
            vec!["Miner Sato".to_string()],
            "the chemist can see who it is"
        );
    }

    #[test]
    fn a_guard_mid_chase_is_not_relieved_until_it_stops() {
        let (mut app, guard, _) = posting_app();
        resident(&mut app, "Miner Sato");
        turn(&mut app, "Miner Sato", 0.95);
        app.world_mut()
            .entity_mut(guard)
            .insert(crate::combat::Pursuit::new(1.0, 1.0, 1));
        app.update();
        assert!(app.world().get_entity(guard).is_ok());
    }

    #[test]
    fn a_posted_convert_going_down_breaks_their_ward_without_vanishing() {
        let (mut app, _, post) = posting_app();
        let sato = resident(&mut app, "Miner Sato");
        turn(&mut app, "Miner Sato", 0.95);
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        app.world_mut()
            .write_message(crate::allegiance::HoldBroken {
                name: "Miner Sato".to_string(),
                entity: sato,
                faction: crate::arc::AntagId::Cult,
                campaign,
                was: crate::allegiance::Rung::Bound,
                post: Some(post),
            });
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .objectives
                .get(post),
            Some(&true)
        );
        assert!(
            app.world().get_entity(sato).is_ok(),
            "a crew member is carried to Medical, never despawned"
        );
    }

    #[test]
    fn a_posted_convert_at_their_post_notices_a_chemist_and_gives_chase() {
        use crate::utility_ai::{ControlOwner, LocomotionOwner};
        let mut app = conversion_app();
        let arc_script: crate::arc::ArcScript =
            ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap();
        let post = script().guard_ward_index(0);
        let spot = script().stages[0].guard.spot.clone();
        let mut spots = CrisisSpots::default();
        spots.insert(spot, Transform::from_xyz(0.0, 1.0, 0.0));
        app.insert_resource(threat::Authored(arc_script))
            .insert_resource(spots)
            .add_message::<crate::stagecraft::ActionCue>()
            .add_systems(Update, aggro_bound_converts);
        let sato = resident(&mut app, "Miner Sato");
        app.world_mut()
            .entity_mut(sato)
            .insert(Transform::from_xyz(0.5, 1.0, 0.0));
        *app.world_mut().get_mut::<ControlOwner>(sato).unwrap() = ControlOwner::UtilityAction;
        turn(&mut app, "Miner Sato", 0.95);
        app.world_mut()
            .resource_mut::<crate::allegiance::AllegianceLedger>()
            .get_mut("Miner Sato")
            .unwrap()
            .post = Some(post);
        app.update();
        assert!(
            app.world().get::<crate::combat::Pursuit>(sato).is_none(),
            "nobody near"
        );

        app.world_mut().spawn((
            Chemist {
                client: bevy_replicon::prelude::ClientId::Server,
            },
            Transform::from_xyz(3.0, 1.0, 0.0),
            crate::body::Bloodstream::default(),
            Body::default(),
        ));
        app.update();
        assert!(app.world().get::<crate::combat::Pursuit>(sato).is_some());
        assert_eq!(
            app.world().get::<ControlOwner>(sato),
            Some(&ControlOwner::Pursuit)
        );
        assert_eq!(
            app.world().get::<LocomotionOwner>(sato),
            Some(&LocomotionOwner::Pursuit)
        );
    }

    #[test]
    fn with_no_sign_left_to_read_a_department_report_names_a_convert() {
        let mut app = conversion_app();
        app.add_message::<crate::arc::CounterSupportApplied>()
            .add_systems(Update, handle_counter_support);
        turn(&mut app, "Miner Sato", 0.3);
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        app.world_mut()
            .write_message(crate::arc::CounterSupportApplied {
                campaign,
                antag: crate::arc::AntagId::Cult,
                step: 0,
            });
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .exposed,
            vec!["Miner Sato".to_string()]
        );
        assert_eq!(app.world().resource::<CultProgress>().banked_intel, 0);
    }

    #[test]
    fn an_investigation_that_names_a_convert_exposes_them_and_no_one_else() {
        let mut app = conversion_app();
        app.init_resource::<crate::utility_ai::IncidentLedger>()
            .add_systems(Update, expose_identified_converts);
        let convert = resident(&mut app, "Miner Sato");
        let bystander = resident(&mut app, "Chef Dubois");
        turn(&mut app, "Miner Sato", 0.3);
        {
            let mut incidents = app
                .world_mut()
                .resource_mut::<crate::utility_ai::IncidentLedger>();
            for (subject, culprit) in [(convert, convert), (bystander, bystander)] {
                let id = incidents
                    .create(
                        crate::utility_ai::IncidentKind::Tampering,
                        crate::utility_ai::JobDomain::Service,
                        subject,
                        None,
                        Vec3::ZERO,
                        crate::utility_ai::Normalized::new(0.4).unwrap(),
                        0.0,
                    )
                    .unwrap();
                incidents.attribute(id, culprit).unwrap();
            }
        }
        app.update();
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::arc::Campaign>()
                .sole()
                .exposed,
            vec!["Miner Sato".to_string()],
            "a wrongly named bystander is not a convert, and is left alone"
        );
    }

    #[test]
    fn a_freed_convert_gives_up_the_deepest_hidden_name() {
        let mut app = conversion_app();
        let freed = resident(&mut app, "Chef Dubois");
        let campaign = app.world().resource::<crate::arc::Campaign>().sole().id;
        {
            let mut ledger = app
                .world_mut()
                .resource_mut::<crate::allegiance::AllegianceLedger>();
            let caps = crate::allegiance::Caps {
                members: 10,
                bound: 10,
            };
            ledger.nudge(
                "Steward Amari",
                crate::arc::AntagId::Cult,
                campaign,
                0.3,
                caps,
            );
            ledger.nudge("Miner Sato", crate::arc::AntagId::Cult, campaign, 0.7, caps);
        }
        app.world_mut()
            .resource_mut::<crate::arc::Campaign>()
            .sole_mut()
            .plot = 40;
        app.world_mut()
            .write_message(crate::allegiance::HoldBroken {
                name: "Chef Dubois".to_string(),
                entity: freed,
                faction: crate::arc::AntagId::Cult,
                campaign,
                was: crate::allegiance::Rung::Hidden,
                post: None,
            });
        app.update();

        let ledger = app
            .world()
            .resource::<crate::allegiance::AllegianceLedger>();
        assert!(ledger.get("Miner Sato").unwrap().exposed);
        assert!(!ledger.get("Steward Amari").unwrap().exposed);
        assert_eq!(
            app.world().resource::<crate::arc::Campaign>().sole().plot,
            40 + script().conversion.break_plot
        );
        assert!(app
            .world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .any(|entry| entry.text.contains("Miner Sato")));
    }
    include!("polish_tests.rs");
}
