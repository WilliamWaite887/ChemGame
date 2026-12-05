//! The showdown: when the antagonist stops working through other people.
//!
//! One of the three ways a save can end (see `crate::arc`). Arms once
//! [`crate::arc::Campaign::plot`] crosses `showdown_at` and runs exactly once
//! per save: win it and the arc closes as
//! [`ArcOutcome::StoppedDirectly`](crate::arc::ArcOutcome::StoppedDirectly);
//! lose it — by running out of time or by collapsing — and the plot is pushed
//! to the top and they get what they wanted.
//!
//! Two forms, declared per antagonist in `station.arc.ron`:
//!
//! - [`ShowdownForm::Siege`] — the lab itself turns on you. A [`Breach`] opens
//!   and vents a harmful payload on a beat, through the **entirely unmodified**
//!   `hazards::SmokeCloud` pipeline, and periodically claims a machine through
//!   the same `Machine::in_use_by` field co-op already uses for two chemists
//!   reaching for the ChemMaster 5000. You beat it by handing it enough of the
//!   authored counter-agent.
//! - [`ShowdownForm::Assailant`] — a body walks in and comes for you. Spawned
//!   through `spawn_crew_member` from a synthetic `CrewDef`, exactly like
//!   `security`'s raid officer and `rogue_security`'s shakedown officer already
//!   are, which means it is drawn on every peer by the existing `dress_crew`
//!   and carries a real `Body`/`Bloodstream`. **Every existing way to dose
//!   someone therefore works on it with no new code**: a syringe, a smoke cloud
//!   you set off yourself, or a spiked handover. You beat it by putting it
//!   down.
//!
//! The only genuinely new mechanic in the module is [`Pursuit`] — a walk
//! toward the nearest chemist, replacing the waypoint `CrewRoute` once the
//! assailant has finished pretending to be an ordinary visitor.

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Solution, Units};
use serde::{Deserialize, Serialize};

use crate::arc::{ArcOutcome, Campaign, Script, ShowdownForm};
use crate::audio::EmitWorldSfx;
use crate::body::Body;
use crate::chem_data::ChemDb;
use crate::combat::Pursuit;
use crate::containers::{active_hand_item, ActiveHand, Container, InventorySlot};
use crate::crew::{spawn_crew_member, CrewDef, CrewPhase, CrewRoute};
use crate::hazards::SmokeKind;
#[cfg(test)]
use crate::hazards::{SmokeCloud, SmokePayload};
use crate::interaction::{InteractRequested, Interactable};
use crate::lab::{CrisisSpots, MapReady};

use crate::net::is_authority;
use crate::player::Chemist;
use crate::radio::{RadioEntry, RadioLog};
use crate::AppState;

/// Radius of the disc a breach vents its gas into, metres.
const BREACH_SMOKE_RADIUS: f32 = 2.6;

pub struct ShowdownPlugin;

impl Plugin for ShowdownPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<EmitWorldSfx>()
            .add_message::<RequestShowdown>()
            .init_resource::<crate::arc::director::PressureLeases>()
            .add_systems(
                Update,
                (
                    (
                        arm_showdown.run_if(crate::session::career_session),
                        run_siege.run_if(crate::session::career_session),
                        handle_breach_delivery.run_if(crate::session::career_session),
                        sync_breach_prompt.run_if(crate::session::career_session),
                        turn_hostile_on_arrival.run_if(crate::session::career_session),
                        crate::combat::run_pursuers
                            .run_if(crate::session::career_or_trailer_session),
                        resolve_showdown.run_if(crate::session::career_session),
                    )
                        .chain()
                        .run_if(is_authority)
                        .run_if(resource_exists::<MapReady>),
                    // Presentation, on every peer. The assailant needs nothing
                    // here — it is a `CrewMember`, so `crew::dress_crew` already
                    // draws it — but a breach is not crew and has no mesh
                    // otherwise.
                    dress_breach.run_if(crate::session::career_session),
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Marks the thing a siege opens in the lab wall.
///
/// Replicated — a breach is the least secret thing in the game, and both
/// chemists have to be able to see and treat the same one.
#[derive(Component, Serialize, Deserialize)]
pub struct Breach;

/// Authority-only ownership for validating treatment requests against the live showdown.
#[derive(Component)]
struct BreachOwner(crate::arc::CampaignId);

/// Marks the crew entity that turned out not to be crew.
///
/// Replicated for the same reason as [`Breach`]: without it a guest would see
/// an ordinary crew member walking through the lab and taking chemical damage
/// for no visible reason.
#[derive(Component, Serialize, Deserialize)]
pub struct Assailant;

/// Requests this campaign's authored confrontation before its plot reaches
/// the automatic threshold. Antagonist modules own the prerequisites; the
/// shared showdown owns spawning, combat and resolution.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestShowdown {
    pub campaign: crate::arc::CampaignId,
}

/// The live showdown. Absent means none is running.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Showdown {
    /// Stable owner so a future second active campaign cannot resolve the
    /// wrong confrontation.
    pub(crate) campaign: crate::arc::CampaignId,
    /// Seconds left before the arc is lost.
    deadline: f32,
    /// Seconds until the next gas vent (siege only).
    next_vent: f32,
    /// Counter-agent landed so far (siege only).
    treated: Units,
    /// How much is needed (siege only).
    needed: Units,
    /// Ritual defenders can be disabled but never substitute for sealing the
    /// objective itself.
    ritual: bool,
}

/// Saved clock and seal progress. The altar and its defenders are embodied
/// again by `arm_showdown` once the station map is ready.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedRitual(Showdown);

impl SavedRitual {
    pub(crate) fn campaign(&self) -> crate::arc::CampaignId {
        self.0.campaign
    }
}

impl Showdown {
    pub(crate) fn save_ritual(&self) -> Option<SavedRitual> {
        self.ritual.then(|| SavedRitual(self.clone()))
    }

    #[cfg(test)]
    pub(crate) fn test_ritual(
        campaign: crate::arc::CampaignId,
        deadline: f32,
        treated: Units,
        needed: Units,
    ) -> Self {
        Self {
            campaign,
            deadline,
            next_vent: 12.0,
            treated,
            needed,
            ritual: true,
        }
    }
    /// Seconds left, and the cure landed against the cure needed. Read-only,
    /// for diagnostics (`cult::debug_log`).
    pub(crate) fn status(&self) -> (f32, Units, Units) {
        (self.deadline, self.treated, self.needed)
    }
}

pub(crate) fn seal_needed(script: &crate::arc::ArcScript, extra_wards: usize) -> Units {
    Units::whole((script.showdown.cure_units_needed as i32 - extra_wards as i32 * 2).max(6))
}

// ---------------------------------------------------------------------------
// Arming
// ---------------------------------------------------------------------------

/// Seconds each Masked-or-deeper convert takes off the finale's clock.
const CONVERT_HASTE_SECONDS: f32 = 6.0;
const MAX_CONVERT_HASTE_SECONDS: f32 = 30.0;

/// Residents who may be called to fight at the finale.
type TurnedResidents<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static crate::crew::CrewMember,
        &'static Body,
        &'static Transform,
        &'static crate::body::Bloodstream,
        Option<&'static mut Pursuit>,
        Option<&'static crate::utility_ai::CurrentAction>,
        &'static mut crate::utility_ai::ControlOwner,
        &'static mut crate::utility_ai::LocomotionOwner,
    ),
    With<crate::utility_ai::UtilityAgent>,
>;

/// Hands every standing Bound member of this campaign to relentless pursuit.
/// Returns how many answered.
fn join_the_finale(
    commands: &mut Commands,
    script: &crate::arc::ArcScript,
    campaign: &crate::arc::CampaignArc,
    allegiance: Option<&crate::allegiance::AllegianceLedger>,
    residents: &mut TurnedResidents,
    sounds: &mut Option<ResMut<Messages<EmitWorldSfx>>>,
) -> usize {
    let Some(ledger) = allegiance else {
        return 0;
    };
    let mut joined = 0;
    for (entity, member, body, at, blood, pursuit, action, mut owner, mut locomotion) in residents {
        if body.0.collapsed
            || blood.0.incapacitated()
            || ledger.rung(&member.name, campaign.antag, campaign.id)
                != Some(crate::allegiance::Rung::Bound)
        {
            continue;
        }
        if let Some(mut pursuit) = pursuit {
            pursuit.promote_cult_finale();
            joined += 1;
            continue;
        }
        if crate::utility_ai::interrupt_utility_action(
            commands,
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
        commands.entity(entity).insert(
            Pursuit::new(
                script.showdown.speed,
                script.showdown.hit_every_seconds,
                script.showdown.hit_brute,
            )
            .relentless()
            .with_notice(),
        );
        cue_cult_notice(commands, sounds, entity, at.translation);
        joined += 1;
    }
    joined
}

fn cue_cult_notice(
    commands: &mut Commands,
    sounds: &mut Option<ResMut<Messages<EmitWorldSfx>>>,
    actor: Entity,
    position: Vec3,
) {
    crate::cult::emit_sound(sounds, crate::audio::Sfx::CultNotice, position);
    crate::stagecraft::action(
        commands,
        crate::stagecraft::ActionCue {
            actor,
            item: None,
            kind: crate::stagecraft::ActionKind::CultNotice,
            target: position,
        },
    );
}

/// Opens the confrontation once the plot has climbed far enough.
///
/// Runs at most once per save: it refuses while a showdown is already live,
/// and the arc it belongs to resolves the moment this one ends either way, so
/// the `outcome.is_none()` check keeps it from re-arming afterwards.
#[allow(clippy::too_many_arguments)]
fn arm_showdown(
    mut commands: Commands,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    live: Option<Res<Showdown>>,
    restoring: Option<Res<SavedRitual>>,
    mut requested: MessageReader<RequestShowdown>,
    spots: Res<CrisisSpots>,
    mut missing_spot_reported: Local<bool>,
    mut radio: ResMut<RadioLog>,
    allegiance: Option<Res<crate::allegiance::AllegianceLedger>>,
    mut residents: TurnedResidents,
    mut leases: ResMut<crate::arc::director::PressureLeases>,
    chemists: Query<(), With<Chemist>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let (Some(script), Some(roster)) = (script, campaign) else {
        return;
    };
    if let Some(live) = live {
        // The confrontation holds the station's attention until it ends; the
        // director drops the hold once its arc resolves.
        leases.set(live.campaign, true);
        return;
    }
    let forced: Vec<crate::arc::CampaignId> =
        requested.read().map(|request| request.campaign).collect();
    // A replacement module owns its own confrontation; the generic one must
    // never run beside it for the same arc. One showdown at a time: the
    // oldest arc that has earned or requested one goes first. One that only
    // crossed the plot threshold waits while another arc's urgent phase has
    // the station's attention; one the player started goes ahead.
    let chemists = chemists.iter().count();
    let Some(campaign) = roster
        .arcs()
        .filter(|arc| arc.legacy_live())
        .filter(|arc| {
            restoring.as_ref().is_some_and(|rite| rite.campaign() == arc.id)
                || forced.contains(&arc.id)
                || (arc.plot >= script.showdown_at && leases.room_for(arc.id, chemists))
        })
        .min_by_key(|arc| arc.id.0)
    else {
        return;
    };
    let Some(def) = script.antagonist(campaign.antag) else {
        return;
    };

    match &def.showdown {
        ShowdownForm::Siege {
            cure_reagent, spot, ..
        } => {
            let Some(transform) = spots.get(spot) else {
                if !*missing_spot_reported {
                    error!("siege names missing crisis spot '{spot}'; skipping showdown");
                    *missing_spot_reported = true;
                }
                return;
            };
            commands.spawn((
                Breach,
                BreachOwner(campaign.id),
                transform,
                Visibility::default(),
                Interactable::new(format!("Treat it — {cure_reagent} or anything like it")),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));
        }
        ShowdownForm::Ritual {
            cure_reagent,
            spot,
            guard_spots,
            guard_name,
            ..
        } => {
            let Some(transform) = spots.get(spot) else {
                if !*missing_spot_reported {
                    error!("ritual names missing crisis spot '{spot}'; skipping showdown");
                    *missing_spot_reported = true;
                }
                return;
            };
            commands.spawn((
                Breach,
                BreachOwner(campaign.id),
                crate::cult::CultVisual(crate::cult::CultVisualId::FinaleFocus),
                transform,
                Visibility::default(),
                Interactable::new(format!(
                    "Seal the rite — {cure_reagent} or anything like it"
                )),
                Replicated,
                crate::until_we_leave_the_lab(),
            ));

            // The antagonist's own Bound people come to the rite first; hired
            // muscle only fills the gaps. Always at least one fighter.
            let joined = join_the_finale(
                &mut commands,
                &script,
                &campaign,
                allegiance.as_deref(),
                &mut residents,
                &mut sounds,
            );
            let wards = campaign.resolved_objectives();
            let extra = wards.saturating_sub(crate::cult::FINALE_WARDS);
            let count = guard_spots
                .len()
                .saturating_sub(extra / 3)
                .saturating_sub(joined)
                .max(usize::from(joined == 0));
            for guard_spot in guard_spots.iter().take(count) {
                let Some(guard_transform) = spots.get(guard_spot) else {
                    error!("ritual guard names missing crisis spot '{guard_spot}'; skipping guard");
                    continue;
                };
                let guard_def = CrewDef {
                    name: guard_name.clone(),
                    role: "Cult".to_string(),
                    color: [0.42, 0.05, 0.10],
                };
                let entity = spawn_crew_member(&mut commands, &guard_def, 0.0);
                cue_cult_notice(
                    &mut commands,
                    &mut sounds,
                    entity,
                    guard_transform.translation,
                );
                commands.entity(entity).remove::<CrewRoute>().insert((
                    guard_transform,
                    crate::cult::Cultist {
                        wards_incident: None,
                        tier: crate::cult::CultistTier::Blooded,
                    },
                    Pursuit::new(
                        script.showdown.speed,
                        script.showdown.hit_every_seconds,
                        script.showdown.hit_brute,
                    )
                    .relentless()
                    .with_notice(),
                    // Without one, Focus never locks on, so no punch lands.
                    Interactable::new(guard_name.clone()),
                    Replicated,
                ));
            }
        }
        ShowdownForm::Assailant { name, color } => {
            // A synthetic identity, never drawn from `station.crew.ron` — the
            // same rule `security::RaidOfficer` and `rogue_security` follow,
            // so the ordinary roster's own picks can never select it as a
            // legitimate requester.
            let def = CrewDef {
                name: name.clone(),
                role: "Security".to_string(),
                color: *color,
            };
            let entity = spawn_crew_member(&mut commands, &def, 0.0);
            commands.entity(entity).insert((
                Assailant,
                Interactable::new(name.clone()),
                Replicated,
            ));
        }
    }

    let ritual = matches!(def.showdown, ShowdownForm::Ritual { .. });
    let wards = campaign.resolved_objectives();
    let extra_wards = if ritual {
        wards.saturating_sub(crate::cult::FINALE_WARDS)
    } else {
        0
    };
    // Every visible convert still standing makes the rite quicker to finish.
    let congregation = allegiance.as_deref().map_or(0, |ledger| {
        ledger.count_at_least(campaign.antag, campaign.id, crate::allegiance::Rung::Open)
    });
    let haste = (congregation as f32 * CONVERT_HASTE_SECONDS).min(MAX_CONVERT_HASTE_SECONDS);
    leases.set(campaign.id, true);
    if let Some(saved) = restoring.filter(|rite| ritual && rite.campaign() == campaign.id) {
        commands.insert_resource(saved.0.clone());
        commands.remove_resource::<SavedRitual>();
        return;
    }
    commands.insert_resource(Showdown {
        campaign: campaign.id,
        deadline: script.showdown.deadline_seconds + extra_wards as f32 * 8.0 - haste,
        next_vent: script.showdown.gas_every_seconds + extra_wards as f32 * 1.5,
        treated: Units::whole(0),
        needed: seal_needed(&script, extra_wards),
        ritual,
    });
    // Immediate, not delayed: this is the one moment in the game where the
    // player needs to know *now*. `red_alert` rather than `station_wide` for
    // the same reason — it is the station's alert level going up, and it is
    // what puts the klaxon on every peer's speakers (`audio::play_radio_sfx`)
    // without this module needing a cue of its own.
    radio.push(
        RadioEntry::new(
            crate::radio::RadioChannel::Bridge,
            def.showdown_line.clone(),
        )
        .speaker("Duty Officer")
        .negative()
        .red_alert(),
    );
    info!("showdown armed: {:?}", campaign.antag);
}

// ---------------------------------------------------------------------------
// Siege
// ---------------------------------------------------------------------------

/// Vents gas on a beat and leans on the machines.
///
/// The gas goes out as an ordinary `hazards::SmokeCloud` + `SmokePayload`,
/// which is what makes it dose chemists *and* crew, drive the camera kick, and
/// replicate — all through code that already existed and is not touched here.
fn run_siege(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    showdown: Option<ResMut<Showdown>>,
    breaches: Query<&Transform, With<Breach>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let (Some(script), Some(roster), Some(mut showdown)) = (script, campaign, showdown) else {
        return;
    };
    let Some(campaign) = roster.active_by_id(showdown.campaign) else {
        return;
    };
    let Some(def) = script.antagonist(campaign.antag) else {
        return;
    };
    let gas_reagent = match &def.showdown {
        ShowdownForm::Siege { gas_reagent, .. } | ShowdownForm::Ritual { gas_reagent, .. } => {
            gas_reagent
        }
        ShowdownForm::Assailant { .. } => return,
    };
    let Ok(origin) = breaches.single().map(|t| t.translation) else {
        return;
    };

    showdown.next_vent -= time.delta_secs();
    if showdown.next_vent > 0.0 {
        return;
    }
    let wards = campaign.resolved_objectives();
    let extra = if showdown.ritual {
        wards.saturating_sub(crate::cult::FINALE_WARDS)
    } else {
        0
    };
    showdown.next_vent = script.showdown.gas_every_seconds + extra as f32 * 1.5;

    let Some(gas) = db.reagents.id_of(gas_reagent) else {
        warn!("siege names unknown gas reagent '{gas_reagent}'");
        return;
    };
    let mut payload = Solution::unbounded();
    let units = (script.showdown.gas_units as i32 - extra as i32).max(1);
    let _ = payload.add(gas, Units::whole(units));

    crate::cult::emit_sound(&mut sounds, crate::audio::Sfx::HazardSmoke, origin);
    crate::hazards::spawn_smoke(
        &mut commands,
        SmokeKind::Siege,
        BREACH_SMOKE_RADIUS,
        payload,
        None,
        origin,
    );
}

// The plan for this milestone also had a siege periodically claiming a machine
// through `Machine::in_use_by`, to make the lab stop feeling like somewhere
// calm to work. It is deliberately **not** built: that field is released by the
// chemist who took it, so a claim made on behalf of an entity that is about to
// be despawned has nothing to release it, and the failure mode is a ChemMaster 5000
// that is locked for the rest of the career. The gas and the clock are pressure
// enough, and they cannot strand anything.

/// Hands the breach whatever the chemist is carrying.
///
/// Deliberately **not** routed through `orders::complete_delivery`: that needs
/// a `CrewMember` and a `CrewRoute` to grade a `Handover` against, and a hole
/// in the wall is neither. It reuses the same *functions* instead —
/// `reference_category` for the leniency rule — so a breach accepts any member
/// of the counter-agent's category exactly like an ordinary lenient order does.
#[allow(clippy::too_many_arguments)]
fn handle_breach_delivery(
    db: Res<ChemDb>,
    script: Option<Res<Script>>,
    campaign: Option<Res<Campaign>>,
    showdown: Option<ResMut<Showdown>>,
    mut requests: MessageReader<FromClient<InteractRequested>>,
    breaches: Query<(&Transform, &BreachOwner), With<Breach>>,
    mut containers: Query<&mut Container>,
    active: Query<&ActiveHand>,
    inventory: Query<(Entity, &InventorySlot)>,
    chemists: crate::cult::InteractionActors,
    solids: Query<(&Transform, &crate::lab::Solid)>,
    mut radio: ResMut<RadioLog>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let (Some(script), Some(roster), Some(mut showdown)) = (script, campaign, showdown) else {
        requests.clear();
        return;
    };
    let Some(campaign) = roster.active_by_id(showdown.campaign) else {
        requests.clear();
        return;
    };
    let Some(def) = script.antagonist(campaign.antag) else {
        return;
    };
    let cure_reagent = match &def.showdown {
        ShowdownForm::Siege { cure_reagent, .. } | ShowdownForm::Ritual { cure_reagent, .. } => {
            cure_reagent
        }
        ShowdownForm::Assailant { .. } => return,
    };
    let Some(cure) = db.reagents.id_of(cure_reagent) else {
        warn!("siege names unknown cure reagent '{cure_reagent}'");
        return;
    };

    if campaign.outcome.is_some() {
        return;
    }
    let mut seen = std::collections::HashSet::new();
    for request in requests.read() {
        if showdown.treated >= showdown.needed {
            break;
        }
        let Ok((at, owner)) = breaches.get(request.target) else {
            continue;
        };
        if owner.0 != showdown.campaign {
            continue;
        }
        let Some(player) =
            crate::cult::interaction_player(&chemists, request.client_id, at.translation, &solids)
        else {
            continue;
        };
        if !seen.insert((player, request.target)) {
            continue;
        }
        let Some(container_entity) = active_hand_item(player, &active, &inventory) else {
            continue;
        };
        let Ok(mut container) = containers.get_mut(container_entity) else {
            continue;
        };

        let landed = crate::orders::category_units(&db, &container.solution, cure);
        if !landed.is_positive() {
            radio.push(
                RadioEntry::new(crate::radio::RadioChannel::Lab, format!(
                    "That mixture contains no matching chemistry. Bring {}u {} chemistry to finish sealing.",
                    (showdown.needed - showdown.treated).as_f32(),
                    crate::orders::reference_category(&db, cure).map(|category| category.label()).unwrap_or(cure_reagent)
                ))
                    .negative()
                    .urgent(),
            );
            continue;
        }

        let removed = crate::orders::consume_category_units(
            &db,
            &mut container.solution,
            cure,
            landed.min(showdown.needed - showdown.treated),
        );
        showdown.treated += removed;
        crate::cult::emit_sound(&mut sounds, crate::audio::Sfx::DirectPour, at.translation);
        crate::cult::emit_sound(
            &mut sounds,
            if !showdown.ritual {
                crate::audio::Sfx::Corrosion
            } else if showdown.treated >= showdown.needed {
                crate::audio::Sfx::CultSeal
            } else {
                crate::audio::Sfx::CultWardBreak
            },
            at.translation,
        );
        radio.push(
            RadioEntry::new(
                crate::radio::RadioChannel::Lab,
                if showdown.treated >= showdown.needed {
                    "It's stopped moving.".to_string()
                } else {
                    "It recoiled from that. Keep going.".to_string()
                },
            )
            .positive()
            .urgent(),
        );
    }
}

fn sync_breach_prompt(
    live: Option<Res<Showdown>>,
    roster: Option<Res<Campaign>>,
    script: Option<Res<Script>>,
    db: Res<ChemDb>,
    mut breaches: Query<&mut Interactable, With<Breach>>,
) {
    let (Some(live), Some(roster), Some(script)) = (live, roster, script) else {
        return;
    };
    let Some(arc) = roster.active_by_id(live.campaign) else {
        return;
    };
    let Some(def) = script.antagonist(arc.antag) else {
        return;
    };
    let reference = match &def.showdown {
        ShowdownForm::Siege { cure_reagent, .. } | ShowdownForm::Ritual { cure_reagent, .. } => {
            cure_reagent
        }
        _ => return,
    };
    let family = db
        .reagents
        .id_of(reference)
        .and_then(|id| crate::orders::reference_category(&db, id))
        .map(|category| category.label())
        .unwrap_or(reference);
    let label = format!(
        "Seal - {}u {family} chemistry remaining",
        (live.needed - live.treated).clamp_non_negative().as_f32()
    );
    for mut target in &mut breaches {
        if target.label != label {
            target.label.clone_from(&label);
        }
    }
}

// ---------------------------------------------------------------------------
// Assailant
// ---------------------------------------------------------------------------

/// A hostile-to-be that has not stopped being an ordinary visitor yet —
/// either the showdown's own [`Assailant`] or one of [`crate::cult::Cultist`]'s
/// finale muscle. Base-guard cultists never match this: they are stationed
/// directly with `Pursuit` absent and no `CrewRoute` to arrive on, and get
/// their own proximity-based aggro in `cult::aggro_cultists` instead.
type StillPretending<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static CrewRoute),
    (
        Or<(With<Assailant>, With<crate::cult::Cultist>)>,
        Without<Pursuit>,
    ),
>;

/// Drops the act once it has walked in.
///
/// It arrives like any other visitor — through the door, across to the
/// counter, on the ordinary `CrewRoute` — and only then stops being one. That
/// beat is the whole point: for a few seconds it is indistinguishable from
/// the crew, which is exactly what it has been all game.
fn turn_hostile_on_arrival(
    mut commands: Commands,
    script: Option<Res<Script>>,
    arrived: StillPretending,
) {
    let Some(script) = script else {
        return;
    };
    for (entity, route) in &arrived {
        if route.phase != CrewPhase::Waiting {
            continue;
        }
        commands.entity(entity).remove::<CrewRoute>().insert(
            Pursuit::new(
                script.showdown.speed,
                script.showdown.hit_every_seconds,
                script.showdown.hit_brute,
            )
            // The finale cannot be walked away from.
            .relentless(),
        );
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// Ends the showdown, and with it the arc.
///
/// Whichever way it goes, the entity is despawned and the resource removed.
/// That is deliberately unconditional: this project has already been bitten
/// once by a `security::RaidOfficer` that was never removed and sat in the lab
/// forever, and a showdown that leaves its breach behind would block every
/// future one on the `arm_showdown` guard.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn crossed_ritual_warning(before: f32, after: f32) -> Option<u16> {
    [10u16, 30, 60]
        .into_iter()
        .find(|threshold| before > f32::from(*threshold) && after <= f32::from(*threshold))
}

pub(crate) fn resolve_showdown(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    campaign: Option<ResMut<Campaign>>,
    showdown: Option<ResMut<Showdown>>,
    breaches: Query<Entity, With<Breach>>,
    assailants: Query<(Entity, &Body), With<Assailant>>,
    cultists: Query<(Entity, &Body, &crate::cult::Cultist)>,
    ritual_entities: Query<
        Entity,
        Or<(
            With<crate::cult::RitualAnchor>,
            With<crate::cult::RitualFocus>,
        )>,
    >,
    chemists: Query<&Body, (With<Chemist>, Without<Assailant>)>,
    mut radio: ResMut<RadioLog>,
    mut fighting_residents: Query<
        (
            Entity,
            &mut crate::utility_ai::ControlOwner,
            &mut crate::utility_ai::LocomotionOwner,
        ),
        (
            With<Pursuit>,
            Without<crate::cult::Cultist>,
            Without<Assailant>,
        ),
    >,
) {
    let (Some(script), Some(mut roster), Some(mut showdown)) = (script, campaign, showdown) else {
        return;
    };
    if roster.active_by_id(showdown.campaign).is_none() {
        commands.remove_resource::<Showdown>();
        return;
    }

    let before = showdown.deadline;
    showdown.deadline -= time.delta_secs();
    if showdown.ritual && showdown.treated < showdown.needed && showdown.deadline > 0.0 {
        if let Some(threshold) = crossed_ritual_warning(before, showdown.deadline) {
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Common,
                    format!("Chapel rite: {threshold} seconds remain. Seal it with chemistry now."),
                )
                .speaker("Duty Officer")
                .negative()
                .urgent()
                .station_wide(),
            );
        }
    }

    // Won: the breach is treated, the assailant is down, or every piece of
    // finale muscle is (`wards_incident: None` — a base guard still standing
    // does not block this; see the cleanup below for why that is fine).
    let treated = showdown.treated >= showdown.needed && !breaches.is_empty();
    let put_down = assailants.iter().any(|(_, body)| body.0.collapsed);
    let mut finale_muscle_exists = false;
    let mut finale_muscle_down = true;
    for (_, body, cultist) in &cultists {
        if cultist.wards_incident.is_some() {
            continue;
        }
        finale_muscle_exists = true;
        finale_muscle_down &= body.0.collapsed;
    }
    let cultists_down = finale_muscle_exists && finale_muscle_down;
    // Lost: the clock ran out, or every chemist in the lab is on the floor.
    let out_of_time = showdown.deadline <= 0.0;
    let overwhelmed = !chemists.is_empty() && chemists.iter().all(|body| body.0.collapsed);

    let outcome = if treated || put_down || (cultists_down && !showdown.ritual) {
        ArcOutcome::StoppedDirectly
    } else if out_of_time || overwhelmed {
        ArcOutcome::PlotSucceeded
    } else {
        return;
    };

    if let Some(campaign) = roster.active_by_id_mut(showdown.campaign) {
        crate::arc::finish(&script, campaign, outcome, &mut radio);
    }

    for breach in &breaches {
        commands.entity(breach).despawn();
    }
    for (assailant, _) in &assailants {
        commands.entity(assailant).despawn();
    }
    // Unconditional, and not filtered to finale muscle: once the arc ends,
    // any base guard from earlier escalation that was never put down goes
    // too — the Cult's presence in the lab is over either way.
    for (cultist, _, _) in &cultists {
        commands.entity(cultist).despawn();
    }
    for entity in &ritual_entities {
        commands.entity(entity).despawn();
    }
    // Crew who fought for them are people, not props: never despawned, only
    // handed back to their own lives.
    for (entity, mut owner, mut locomotion) in &mut fighting_residents {
        crate::combat::stand_down(
            &mut commands,
            entity,
            Some(&mut owner),
            Some(&mut locomotion),
            None,
        );
    }
    commands.remove_resource::<Showdown>();
}

// ---------------------------------------------------------------------------
// Presentation
// ---------------------------------------------------------------------------

/// Gives a breach something to look at, on whichever peer it appears for.
///
/// The assailant needs no equivalent: it is a `CrewMember`, so `dress_crew`
/// already draws it — which is most of why it is built that way.
fn dress_breach(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    new: Query<Entity, (Added<Breach>, Without<crate::cult::CultVisual>)>,
) {
    for entity in &new {
        commands.entity(entity).insert((
            Mesh3d(meshes.add(Sphere::new(0.55))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::srgb(0.20, 0.05, 0.08),
                emissive: LinearRgba::new(0.45, 0.05, 0.10, 1.0),
                perceptual_roughness: 0.9,
                ..default()
            })),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::{AntagId, ArcScript, Mode};
    use crate::combat::run_pursuers;
    use crate::hazards::HazardFelt;
    use crate::threat;
    use std::time::Duration;

    const TEST_BREACH_SPOT: Vec3 = Vec3::new(13.0, 1.0, -7.0);

    fn script() -> ArcScript {
        ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap()
    }

    fn data() -> chem_sim::ChemData {
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    /// A world with the arc already at the showdown threshold.
    fn showdown_app(antag: AntagId) -> App {
        let script = script();
        let steps = script.antagonist(antag).unwrap().counter_steps.len();
        let mut campaign = Campaign::new(antag, Mode::Chemist, steps);
        campaign.sole_mut().plot = script.showdown_at;
        let mut spots = CrisisSpots::default();
        spots.insert(
            "showdown.breach",
            Transform::from_translation(TEST_BREACH_SPOT),
        );
        spots.insert("cult.altar", Transform::from_translation(TEST_BREACH_SPOT));
        spots.insert("cult.finale_guard_1", Transform::from_xyz(11.0, 1.0, -7.0));
        spots.insert("cult.finale_guard_2", Transform::from_xyz(15.0, 1.0, -7.0));

        let mut app = App::new();
        app.insert_resource(ChemDb(data()))
            .insert_resource(threat::Authored(script))
            .insert_resource(campaign)
            .insert_resource(spots)
            .init_resource::<RadioLog>()
            .init_resource::<Time>()
            .init_resource::<crate::arc::director::PressureLeases>()
            .add_message::<ToClients<HazardFelt>>()
            .add_message::<FromClient<InteractRequested>>()
            .add_message::<RequestShowdown>()
            .add_systems(
                Update,
                (
                    arm_showdown,
                    run_siege,
                    turn_hostile_on_arrival,
                    run_pursuers,
                    resolve_showdown,
                )
                    .chain(),
            );
        app
    }

    fn advance(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    /// The Cult's showdown is a ritual; the Syndicate's is an assailant.
    const RITUAL: AntagId = AntagId::Cult;
    const ASSAILANT: AntagId = AntagId::Spy;

    #[test]
    fn a_ritual_opens_a_breach_the_chemist_can_reach() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);

        let mut breaches = app
            .world_mut()
            .query::<(&Breach, &Interactable, &Transform)>();
        let spawned: Vec<Vec3> = breaches
            .iter(app.world())
            .map(|(_, _, transform)| transform.translation)
            .collect();
        assert_eq!(spawned, vec![TEST_BREACH_SPOT]);
    }

    #[test]
    fn a_saved_ritual_rebuilds_the_altar_with_its_partial_seal_and_timers() {
        let mut app = showdown_app(AntagId::Cult);
        let mut ritual = Showdown::test_ritual(
            crate::arc::CampaignId(1), 47.0, Units::whole(14), Units::whole(38),
        );
        ritual.next_vent = 7.5;
        let saved = ron::to_string(&ritual.save_ritual().unwrap()).unwrap();
        app.insert_resource(ron::from_str::<SavedRitual>(&saved).unwrap());
        app.update();
        assert_eq!(*app.world().resource::<Showdown>(), ritual);
        assert!(!app.world().contains_resource::<SavedRitual>());
        let world = app.world_mut();
        assert_eq!(world.query::<&Breach>().iter(world).count(), 1);
    }

    #[test]
    fn an_automatic_showdown_waits_for_another_arcs_urgent_phase_but_a_chosen_one_does_not() {
        use crate::arc::director::PressureLeases;
        let other = crate::arc::CampaignId(99);
        let mut app = showdown_app(RITUAL);
        app.world_mut()
            .resource_mut::<PressureLeases>()
            .set(other, true);
        advance(&mut app, 0.1);
        assert!(app.world().get_resource::<Showdown>().is_none());

        // The player started it at the focus: that pressure is theirs to take.
        let cult = app.world().resource::<Campaign>().sole().id;
        app.world_mut()
            .write_message(RequestShowdown { campaign: cult });
        advance(&mut app, 0.1);
        assert!(app.world().get_resource::<Showdown>().is_some());
        assert!(app.world().resource::<PressureLeases>().room_for(cult, 1));

        let mut waited = showdown_app(RITUAL);
        waited
            .world_mut()
            .resource_mut::<PressureLeases>()
            .set(other, true);
        advance(&mut waited, 0.1);
        waited
            .world_mut()
            .resource_mut::<PressureLeases>()
            .set(other, false);
        advance(&mut waited, 0.1);
        assert!(
            waited.world().get_resource::<Showdown>().is_some(),
            "it arms as soon as the other arc's urgent phase ends"
        );
    }

    #[test]
    fn a_ritual_with_a_missing_spot_skips_until_the_map_supplies_it() {
        let mut app = showdown_app(RITUAL);
        app.insert_resource(CrisisSpots::default());

        advance(&mut app, 0.1);
        assert_eq!(
            app.world_mut().query::<&Breach>().iter(app.world()).count(),
            0
        );
        assert!(app.world().get_resource::<Showdown>().is_none());

        app.world_mut()
            .resource_mut::<CrisisSpots>()
            .insert("cult.altar", Transform::from_translation(TEST_BREACH_SPOT));
        advance(&mut app, 0.1);
        assert_eq!(
            app.world_mut().query::<&Breach>().iter(app.world()).count(),
            1,
            "a transiently incomplete map registry must not poison the showdown for the save"
        );
    }

    #[test]
    fn cult_wards_make_the_ritual_more_survivable() {
        let mut unwarded = showdown_app(RITUAL);
        let mut warded = showdown_app(RITUAL);
        warded
            .world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .objectives = vec![true; 6];
        advance(&mut unwarded, 0.1);
        advance(&mut warded, 0.1);
        let plain = unwarded.world().resource::<Showdown>();
        let safer = warded.world().resource::<Showdown>();
        assert!(safer.deadline > plain.deadline);
        assert!(safer.next_vent > plain.next_vent);
        assert!(safer.needed < plain.needed);
    }

    #[test]
    fn an_assailant_walks_in_before_it_turns() {
        let mut app = showdown_app(ASSAILANT);
        advance(&mut app, 0.1);

        let mut spawned = app.world_mut().query::<(&Assailant, &CrewRoute)>();
        assert_eq!(
            spawned.iter(app.world()).count(),
            1,
            "it should arrive on the ordinary crew route, indistinguishable from a visitor"
        );
        assert_eq!(
            app.world_mut()
                .query::<&Pursuit>()
                .iter(app.world())
                .count(),
            0,
            "it must not start hunting before it has even got through the door"
        );
    }

    #[test]
    fn an_assailant_that_has_arrived_drops_the_act() {
        let mut app = showdown_app(ASSAILANT);
        advance(&mut app, 0.1);

        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<Assailant>>()
            .iter(app.world())
            .next()
            .unwrap();
        app.world_mut().get_mut::<CrewRoute>(entity).unwrap().phase = CrewPhase::Waiting;
        advance(&mut app, 0.1);

        assert!(
            app.world().get::<Pursuit>(entity).is_some(),
            "reaching the counter is what turns it hostile"
        );
        assert!(
            app.world().get::<CrewRoute>(entity).is_none(),
            "the waypoint route has to go, or two systems fight over one transform"
        );
    }

    #[test]
    fn the_showdown_arms_once_and_only_once() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);
        advance(&mut app, 5.0);
        advance(&mut app, 5.0);

        assert_eq!(
            app.world_mut().query::<&Breach>().iter(app.world()).count(),
            1,
            "a second breach would mean the arc could be lost twice over"
        );
    }

    #[test]
    fn nothing_arms_below_the_threshold() {
        let mut app = showdown_app(RITUAL);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 0;

        advance(&mut app, 5.0);

        assert_eq!(
            app.world_mut().query::<&Breach>().iter(app.world()).count(),
            0
        );
    }

    #[test]
    fn a_module_owned_arc_never_gets_the_generic_showdown() {
        let mut app = showdown_app(ASSAILANT);
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .lifecycle = crate::arc::ArcLifecycle::Module;
        let campaign = app.world().resource::<Campaign>().sole().id;
        app.world_mut().write_message(RequestShowdown { campaign });

        advance(&mut app, 0.1);

        assert!(app.world().get_resource::<Showdown>().is_none());
        assert_eq!(
            app.world_mut()
                .query::<&Assailant>()
                .iter(app.world())
                .count(),
            0,
            "no legacy assailant may spawn beside the replacement"
        );
    }

    #[test]
    fn a_campaign_owned_request_arms_the_ritual_below_the_threshold() {
        let mut app = showdown_app(RITUAL);
        app.world_mut().resource_mut::<Campaign>().sole_mut().plot = 0;
        let campaign = app.world().resource::<Campaign>().sole().id;
        app.world_mut().write_message(RequestShowdown { campaign });

        advance(&mut app, 0.1);

        assert_eq!(
            app.world_mut().query::<&Breach>().iter(app.world()).count(),
            1
        );
        assert!(app.world().resource::<Showdown>().ritual);
    }

    #[test]
    fn a_siege_vents_on_its_beat() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);
        let every = app.world().resource::<Script>().showdown.gas_every_seconds;

        advance(&mut app, every + 0.1);

        let mut clouds = app.world_mut().query::<(&SmokeCloud, &SmokePayload)>();
        let (_, payload) = clouds
            .iter(app.world())
            .next()
            .expect("a siege should actually vent something");
        assert!(
            payload.0.total_volume().is_positive(),
            "an empty cloud is a light show — it has to carry a real dose"
        );
    }

    #[test]
    fn running_out_of_time_hands_them_the_win() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);
        let deadline = app.world().resource::<Script>().showdown.deadline_seconds;

        advance(&mut app, deadline + 1.0);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, Some(ArcOutcome::PlotSucceeded));
        assert_eq!(campaign.sole().player_won(), Some(false));
    }

    #[test]
    fn putting_the_assailant_down_wins_the_arc() {
        let mut app = showdown_app(ASSAILANT);
        advance(&mut app, 0.1);
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<Assailant>>()
            .iter(app.world())
            .next()
            .unwrap();

        // However the dose got there — syringe, smoke, a spiked handover — the
        // body is what this reads.
        app.world_mut().get_mut::<Body>(entity).unwrap().0.collapsed = true;
        advance(&mut app, 0.1);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, Some(ArcOutcome::StoppedDirectly));
        assert_eq!(campaign.sole().player_won(), Some(true));
    }

    #[test]
    fn a_finished_showdown_never_leaves_anything_behind() {
        // The `RaidOfficer`-stuck-in-the-lab regression, guarded on both forms.
        for antag in [RITUAL, ASSAILANT] {
            let mut app = showdown_app(antag);
            advance(&mut app, 0.1);
            if antag == RITUAL {
                app.world_mut().spawn(crate::cult::RitualFocus);
            }
            let deadline = app.world().resource::<Script>().showdown.deadline_seconds;

            advance(&mut app, deadline + 1.0);
            // A second update so the despawn commands have actually applied.
            advance(&mut app, 0.1);

            assert_eq!(
                app.world_mut().query::<&Breach>().iter(app.world()).count(),
                0,
                "{antag:?} left a breach in the wall after its arc ended"
            );
            assert_eq!(
                app.world_mut()
                    .query::<&Assailant>()
                    .iter(app.world())
                    .count(),
                0,
                "{antag:?} left an assailant standing after its arc ended"
            );
            assert_eq!(
                app.world_mut()
                    .query::<&crate::cult::Cultist>()
                    .iter(app.world())
                    .count(),
                0,
                "{antag:?} left a cultist standing after its arc ended"
            );
            assert_eq!(
                app.world_mut()
                    .query::<&crate::cult::RitualFocus>()
                    .iter(app.world())
                    .count(),
                0,
                "{antag:?} left a ritual interaction behind after its arc ended"
            );
            assert!(
                app.world().get_resource::<Showdown>().is_none(),
                "{antag:?} left its showdown resource live"
            );
        }
    }

    #[test]
    fn only_cult_gets_a_finale_cultist() {
        let mut cult_app = showdown_app(RITUAL);
        advance(&mut cult_app, 0.1);
        assert!(
            cult_app
                .world_mut()
                .query::<&crate::cult::Cultist>()
                .iter(cult_app.world())
                .count()
                > 0,
            "the Cult's ritual authors finale guard spots"
        );

        let mut assailant_app = showdown_app(ASSAILANT);
        advance(&mut assailant_app, 0.1);
        assert_eq!(
            assailant_app
                .world_mut()
                .query::<&crate::cult::Cultist>()
                .iter(assailant_app.world())
                .count(),
            0,
            "an Assailant-form antagonist has no ritual guards"
        );
    }

    #[test]
    fn putting_the_finale_cultists_down_does_not_replace_sealing_the_ritual() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);

        let cultists: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<crate::cult::Cultist>>()
            .iter(app.world())
            .collect();
        assert!(!cultists.is_empty());
        for entity in cultists {
            app.world_mut().get_mut::<Body>(entity).unwrap().0.collapsed = true;
        }
        advance(&mut app, 0.1);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, None);
        assert!(app.world().get_resource::<Showdown>().is_some());
    }

    #[test]
    fn completing_the_ritual_seal_stops_the_cult_directly() {
        let mut app = showdown_app(RITUAL);
        advance(&mut app, 0.1);
        let needed = app.world().resource::<Showdown>().needed;
        app.world_mut().resource_mut::<Showdown>().treated = needed;

        advance(&mut app, 0.1);

        let campaign = app.world().resource::<Campaign>();
        assert_eq!(campaign.sole().outcome, Some(ArcOutcome::StoppedDirectly));
        assert_eq!(campaign.sole().player_won(), Some(true));
    }

    #[test]
    fn wards_still_reduce_the_finale_cultist_count() {
        let mut unwarded = showdown_app(RITUAL);
        let mut warded = showdown_app(RITUAL);
        warded
            .world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .objectives = vec![true; 10];
        advance(&mut unwarded, 0.1);
        advance(&mut warded, 0.1);

        let plain = unwarded
            .world_mut()
            .query::<&crate::cult::Cultist>()
            .iter(unwarded.world())
            .count();
        let safer = warded
            .world_mut()
            .query::<&crate::cult::Cultist>()
            .iter(warded.world())
            .count();
        assert!(safer <= plain);
        assert!(
            safer >= 1,
            "a fully-warded save must still have someone to fight"
        );
    }

    #[test]
    fn every_antagonist_declares_a_workable_showdown() {
        let data = data();
        for def in &script().antagonists {
            assert!(!def.showdown_line.trim().is_empty());
            match &def.showdown {
                ShowdownForm::Siege {
                    spot,
                    gas_reagent,
                    cure_reagent,
                } => {
                    assert!(
                        !spot.trim().is_empty(),
                        "a siege needs an authored map spot"
                    );
                    let gas = data
                        .reagents
                        .id_of(gas_reagent.as_str())
                        .unwrap_or_else(|| panic!("'{gas_reagent}' names no real reagent"));
                    let cure = data
                        .reagents
                        .id_of(cure_reagent.as_str())
                        .unwrap_or_else(|| panic!("'{cure_reagent}' names no real reagent"));
                    assert!(
                        !data.reagents.get(cure).categories.is_empty(),
                        "'{cure_reagent}' has no category, so nothing could ever count as treating it"
                    );
                    assert_ne!(
                        gas, cure,
                        "a siege you cure with the thing it is gassing you with is a joke"
                    );
                }
                ShowdownForm::Ritual {
                    spot,
                    gas_reagent,
                    cure_reagent,
                    guard_spots,
                    guard_name,
                } => {
                    assert!(
                        !spot.trim().is_empty(),
                        "a ritual needs an authored map spot"
                    );
                    assert!(!guard_spots.is_empty(), "a ritual needs defenders");
                    assert!(!guard_name.trim().is_empty());
                    let gas = data
                        .reagents
                        .id_of(gas_reagent.as_str())
                        .unwrap_or_else(|| panic!("'{gas_reagent}' names no real reagent"));
                    let cure = data
                        .reagents
                        .id_of(cure_reagent.as_str())
                        .unwrap_or_else(|| panic!("'{cure_reagent}' names no real reagent"));
                    assert!(!data.reagents.get(cure).categories.is_empty());
                    assert_ne!(gas, cure);
                }
                ShowdownForm::Assailant { name, .. } => {
                    assert!(!name.trim().is_empty());
                    let roster: Vec<CrewDef> =
                        ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
                    assert!(
                        roster.iter().all(|member| member.name != *name),
                        "'{name}' is on the ordinary roster, so a legitimate order could pick it"
                    );
                }
            }
        }
    }

    #[test]
    fn the_showdown_tuning_is_survivable_and_winnable() {
        let showdown = script().showdown;
        assert!(
            showdown.deadline_seconds > 60.0,
            "no time to synthesise anything"
        );
        assert!(showdown.gas_every_seconds > 0.0);
        assert!(showdown.cure_units_needed > 0);
        assert!(showdown.hit_every_seconds > 0.0);
        assert!(
            showdown.hit_brute > 0 && showdown.hit_brute < 100,
            "a single hit must not be lethal, and a harmless one is not a threat"
        );
        assert!(showdown.speed > 0.0);
    }

    /// A resident Bound to the Cult, standing about under utility control.
    fn bound_resident(app: &mut App, name: &str) -> Entity {
        let campaign = app.world().resource::<Campaign>().sole().id;
        if app
            .world()
            .get_resource::<crate::allegiance::AllegianceLedger>()
            .is_none()
        {
            app.init_resource::<crate::allegiance::AllegianceLedger>();
        }
        app.world_mut()
            .resource_mut::<crate::allegiance::AllegianceLedger>()
            .nudge(
                name,
                AntagId::Cult,
                campaign,
                0.95,
                crate::allegiance::Caps {
                    members: 5,
                    bound: 5,
                },
            );
        let mut bundle = crate::utility_ai::UtilityControlBundle::new(
            crate::utility_ai::UtilityAgent::new(3, 0),
        );
        bundle.control = crate::utility_ai::ControlOwner::UtilityAction;
        app.world_mut()
            .spawn((
                crate::crew::CrewMember {
                    name: name.to_string(),
                    role: "Service".to_string(),
                },
                Transform::from_xyz(20.0, 1.0, 0.0),
                Body::default(),
                crate::body::Bloodstream::default(),
                bundle,
            ))
            .id()
    }

    fn synthetic_fighters(app: &mut App) -> usize {
        app.world_mut()
            .query::<&crate::cult::Cultist>()
            .iter(app.world())
            .count()
    }

    #[test]
    fn the_cults_own_bound_people_come_to_the_finale_before_hired_muscle() {
        let mut plain = showdown_app(RITUAL);
        advance(&mut plain, 0.1);
        let hired = synthetic_fighters(&mut plain);

        let mut app = showdown_app(RITUAL);
        let sato = bound_resident(&mut app, "Miner Sato");
        advance(&mut app, 0.1);
        assert_eq!(synthetic_fighters(&mut app), hired - 1);
        assert!(app.world().get::<Pursuit>(sato).is_some());
        assert_eq!(
            app.world().get::<crate::utility_ai::ControlOwner>(sato),
            Some(&crate::utility_ai::ControlOwner::Pursuit)
        );
        assert!(
            app.world().resource::<Showdown>().deadline
                < plain.world().resource::<Showdown>().deadline,
            "a congregation makes the rite quicker"
        );
    }

    #[test]
    fn a_finished_finale_hands_turned_residents_back_rather_than_despawning_them() {
        let mut app = showdown_app(RITUAL);
        let sato = bound_resident(&mut app, "Miner Sato");
        advance(&mut app, 0.1);
        let needed = app.world().resource::<Showdown>().needed;
        app.world_mut().resource_mut::<Showdown>().treated = needed;
        advance(&mut app, 0.1);

        assert!(app.world().get_resource::<Showdown>().is_none());
        assert!(
            app.world().get_entity(sato).is_ok(),
            "a crew member, not a prop"
        );
        assert!(app.world().get::<Pursuit>(sato).is_none());
        assert_eq!(
            app.world().get::<crate::utility_ai::ControlOwner>(sato),
            Some(&crate::utility_ai::ControlOwner::UtilityAction)
        );
    }
    include!("polish_tests.rs");
}
