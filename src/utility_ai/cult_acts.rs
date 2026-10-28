//! What a resident who has turned for the Cult actually does.
//!
//! Same rule as [`super::covert`]: these are ordinary embodied actions that
//! happen to serve the Cult. A convert scores them alongside their own job,
//! walks there on the ordinary nav, and loses to a casualty like anyone else.
//! Nothing here moves a body or writes a transform.
//!
//! Whether someone is a convert at all lives in `allegiance::AllegianceLedger`
//! (authority-only); what the Cult wants from them lives in
//! `cult::ConversionDef` (content). This module is the bridge: it reads both
//! and publishes offers.

use bevy::prelude::*;

use super::{
    ActionResult, ActionTarget, Normalized, ReservationKey, UtilityActionId, UtilityActionResolved,
    UtilityAgent, UtilityBucket, UtilityOpportunity, UtilityOpportunityBuffer,
};
use crate::allegiance::{AllegianceLedger, HoldBreaker, Rung};
use crate::arc::{AntagId, Campaign};
use crate::body::Bloodstream;
use crate::chem_data::ChemDb;
use crate::crew::CrewMember;

/// How long the recruitment conversation takes, once face to face.
const RECRUIT_SECONDS: f32 = 4.0;
/// Farthest a convert will cross the station to start one, in metres.
const RECRUIT_REACH: f32 = 14.0;
/// How close the listener still has to be when the conversation ends. A
/// listener who walked off mid-sentence was not recruited.
const RECRUIT_RANGE: f32 = 3.0;
/// Seconds before the same convert works on the same listener again. Pressure
/// should build over a shift, not in one sitting.
const RECRUIT_PAIR_COOLDOWN: f32 = 150.0;
/// Base appeal before the listener's own mood scales it. Below ordinary work
/// on a busy department, above standing around. Offered in `Routine`, so it is
/// scaled by `ROUTINE_ANTAGONIST_SCALE`.
const RECRUIT_APPEAL: f32 = 0.45;
/// Where a rite is attended. Authored `utility_spot`s behind the front pews,
/// capacity one each, so a congregation fills the rows instead of stacking.
const PEWS: [&str; 6] = [
    "chapel.pew.1",
    "chapel.pew.2",
    "chapel.pew.3",
    "chapel.pew.4",
    "chapel.pew.5",
    "chapel.pew.6",
];
/// How long a convert must sit through the rite to count as present.
const ATTEND_SECONDS: f32 = 20.0;
/// How strongly a convert wants to answer the call. High: this is what they
/// have been waiting for. A hidden convert's `Routine` offer is scaled by
/// `ROUTINE_ANTAGONIST_SCALE`; an open one's `Important` offer is not.
const ATTEND_APPEAL: f32 = 0.85;
/// One stretch of vigil. Short enough that a Masked convert gets up to recruit
/// or deface between stretches rather than sitting forever.
const VIGIL_SECONDS: f32 = 30.0;
/// Below a rite and below recruiting someone they can see: vigil is what a
/// Masked convert does when there is nothing more pressing for the Cult.
const VIGIL_APPEAL: f32 = 0.4;
/// Long enough at the wall that a passer-by has a real chance to see it.
const DEFACE_SECONDS: f32 = 6.0;
/// Above a vigil, so a Masked convert gets up to do it; a Sympathizer weighs
/// it against their job like any Routine act, at `ROUTINE_ANTAGONIST_SCALE`.
const DEFACE_APPEAL: f32 = 0.6;

pub(super) fn register(app: &mut App) {
    app.init_resource::<RecruitCooldowns>()
        .init_resource::<PendingDefacers>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            clear_cooldowns
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            Update,
            (
                offer_recruitment,
                offer_rite_attendance,
                offer_vigil,
                offer_defacement,
            )
                .in_set(super::OpportunityProviders)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session)
                .run_if(crate::arc::is_active(AntagId::Cult)),
        )
        .add_systems(
            Update,
            (
                apply_recruitment,
                record_rite_attendance,
                apply_defacement,
                witness_defacements,
            )
                .chain()
                .after(super::resolve_reference_actions)
                .after(crate::allegiance::break_hold_by_chemistry)
                .in_set(super::UtilityAiSet::Resolve)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session)
                .run_if(crate::arc::is_active(AntagId::Cult)),
        );
}

/// Who recently worked on whom, so one listener is not talked at every frame.
#[derive(Resource, Default)]
struct RecruitCooldowns {
    recent: Vec<(Entity, Entity, f32)>,
}

impl RecruitCooldowns {
    fn ready(&self, actor: Entity, target: Entity, now: f32) -> bool {
        !self
            .recent
            .iter()
            .any(|(a, t, at)| *a == actor && *t == target && now - at < RECRUIT_PAIR_COOLDOWN)
    }

    fn note(&mut self, actor: Entity, target: Entity, now: f32) {
        self.recent.retain(|(a, t, at)| {
            !(*a == actor && *t == target) && now - at < RECRUIT_PAIR_COOLDOWN
        });
        self.recent.push((actor, target, now));
    }
}

fn clear_cooldowns(mut cooldowns: ResMut<RecruitCooldowns>, mut defacers: ResMut<PendingDefacers>) {
    cooldowns.recent.clear();
    defacers.0.clear();
}

/// Marks just put up by hand, waiting for their residue entity to exist so
/// witnesses have something to remember. `(spot, defacer, when)`.
#[derive(Resource, Default)]
struct PendingDefacers(Vec<(String, Entity, f32)>);

/// How long a finished defacement waits for its residue to appear.
const PENDING_DEFACER_SECONDS: f32 = 10.0;

/// Whether the listener's blood already carries what breaks a hold. Someone
/// with a clear head does not get talked into anything — which gives the
/// deconversion family a preventive use as well as a cure.
use crate::cult::clear_headed;

/// How far one conversation moves this listener. Mood matters: a euphoric or
/// hallucinating listener is easy, a paranoid one hard.
fn recruit_gain(def: &crate::cult::ConversionDef, blood: &Bloodstream) -> f32 {
    let multiplier = if crate::cult::suggestible(blood) {
        def.suggestible_multiplier
    } else {
        1.0
    };
    def.recruit_gain * super::social_disposition(blood) * multiplier
}

/// Listeners a convert could work on.
type Listeners<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Transform,
        &'static Bloodstream,
    ),
    (
        With<UtilityAgent>,
        With<super::NpcJobProfile>,
        Without<crate::social::NpcCommitment>,
        Without<super::CovertGoal>,
        // A Syndicate operative is already working for someone else.
        Without<crate::spy::SpyOperative>,
    ),
>;

/// Offers each Hidden or Open convert a conversation with the nearest
/// eligible resident they can see.
#[allow(clippy::too_many_arguments)]
fn offer_recruitment(
    time: Res<Time>,
    db: Res<ChemDb>,
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    script: Option<Res<crate::cult::Script>>,
    campaign: Option<Res<Campaign>>,
    progress: Res<crate::cult::CultProgress>,
    ledger: Res<AllegianceLedger>,
    breaker: Option<Res<HoldBreaker>>,
    social: Option<Res<crate::social::SocialState>>,
    cooldowns: Res<RecruitCooldowns>,
    sight: super::covert::CovertSight,
    actors: Query<(Entity, &CrewMember, &Transform), With<UtilityAgent>>,
    listeners: Listeners,
    bodies: Query<&crate::body::Body>,
) {
    let (Some(script), Some(campaign)) = (script, campaign) else {
        return;
    };
    let Some(campaign) = campaign.active_by_antag(AntagId::Cult) else {
        return;
    };
    if campaign.outcome.is_some() || progress.finale_started {
        return;
    }
    let caps = script.conversion.caps(progress.next_stage);
    if ledger.count_at_least(AntagId::Cult, campaign.id, Rung::Hidden) >= caps.members {
        return;
    }
    let now = time.elapsed_secs();
    let boxes = sight.boxes();

    for (actor, member, at) in &actors {
        // Bound members keep their post; recruiting is for those still able
        // to pass as ordinary crew, or not caring to.
        if !matches!(
            ledger.rung(&member.name, AntagId::Cult, campaign.id),
            Some(Rung::Hidden | Rung::Open)
        ) {
            continue;
        }
        let here = at.translation;
        let nearest = listeners
            .iter()
            .filter(|(target, listener, there, blood)| {
                *target != actor
                    && crate::cult::may_convert(&script, social.as_deref(), &listener.name)
                    && ledger
                        .get(&listener.name)
                        .is_none_or(|entry| entry.campaign != campaign.id || !entry.broken)
                    && ledger
                        .rung(&listener.name, AntagId::Cult, campaign.id)
                        .is_none()
                    && bodies.get(*target).is_ok_and(|body| !body.0.collapsed)
                    && !blood.0.incapacitated()
                    && !clear_headed(&db, breaker.as_deref(), blood)
                    && cooldowns.ready(actor, *target, now)
                    && there.translation.distance(here) <= RECRUIT_REACH
                    && sight.can_see(&boxes, here, there.translation)
            })
            .min_by(|(a, _, a_at, _), (b, _, b_at, _)| {
                a_at.translation
                    .distance_squared(here)
                    .total_cmp(&b_at.translation.distance_squared(here))
                    .then_with(|| a.to_bits().cmp(&b.to_bits()))
            });
        let Some((target, _, _, blood)) = nearest else {
            continue;
        };
        let appeal = super::antagonist_appeal(
            UtilityBucket::Routine,
            RECRUIT_APPEAL * super::social_disposition(blood),
        );
        buffer.offer(
            UtilityOpportunity::new(
                actor,
                UtilityActionId::Recruit,
                // Routine: talking someone round is done instead of ordinary
                // work, never instead of a casualty.
                UtilityBucket::Routine,
                // The listener itself, so the resolver knows who was talked to.
                target.to_bits(),
                appeal,
            )
            .with_target(ActionTarget::Entity(target))
            .with_reservation(
                ReservationKey(format!("cult.recruit.{:016x}", target.to_bits())),
                1,
            )
            .with_timing(RECRUIT_SECONDS, RECRUIT_SECONDS + 30.0),
        );
    }
}

/// A finished conversation moves the listener, if they were still there to
/// hear it and still open to it.
#[allow(clippy::too_many_arguments)]
fn apply_recruitment(
    time: Res<Time>,
    db: Res<ChemDb>,
    mut results: MessageReader<UtilityActionResolved>,
    script: Option<Res<crate::cult::Script>>,
    campaign: Option<Res<Campaign>>,
    progress: Res<crate::cult::CultProgress>,
    mut ledger: ResMut<AllegianceLedger>,
    breaker: Option<Res<HoldBreaker>>,
    mut cooldowns: ResMut<RecruitCooldowns>,
    crew: Query<(&CrewMember, &Transform, &Bloodstream)>,
    listeners: Listeners,
    bodies: Query<&crate::body::Body>,
    social: Option<Res<crate::social::SocialState>>,
) {
    let (Some(script), Some(campaign)) = (script, campaign) else {
        results.clear();
        return;
    };
    let Some(campaign) = campaign.active_by_antag(AntagId::Cult) else {
        results.clear();
        return;
    };
    let now = time.elapsed_secs();
    for result in results.read() {
        if result.key.action != UtilityActionId::Recruit {
            continue;
        }
        let Some(target) = Entity::try_from_bits(result.key.target_key) else {
            continue;
        };
        // Tried is tried: an interrupted pitch still spends the pair's
        // patience, so a player who breaks one up buys real time.
        cooldowns.note(result.agent, target, now);
        if result.result != ActionResult::Completed {
            continue;
        }
        let (Ok((actor, actor_at, actor_blood)), Ok((listener, listener_at, blood))) =
            (crew.get(result.agent), crew.get(target))
        else {
            continue;
        };
        if campaign.outcome.is_some()
            || progress.finale_started
            || actor_blood.0.incapacitated()
            || !bodies.get(result.agent).is_ok_and(|body| !body.0.collapsed)
            || !listeners.contains(target)
            || !bodies.get(target).is_ok_and(|body| !body.0.collapsed)
            || blood.0.incapacitated()
            || !crate::cult::may_convert(&script, social.as_deref(), &listener.name)
            || ledger
                .get(&listener.name)
                .is_some_and(|entry| entry.campaign == campaign.id && entry.broken)
            || ledger
                .rung(&listener.name, AntagId::Cult, campaign.id)
                .is_some()
            || ledger
                .rung(&actor.name, AntagId::Cult, campaign.id)
                .is_none()
            || actor_at.translation.distance(listener_at.translation) > RECRUIT_RANGE
            || clear_headed(&db, breaker.as_deref(), blood)
        {
            continue;
        }
        let changed = ledger.nudge(
            &listener.name,
            AntagId::Cult,
            campaign.id,
            recruit_gain(&script.conversion, blood),
            script.conversion.caps(progress.next_stage),
        );
        if let Some((from, to)) = changed {
            info!(
                "cult recruitment: {} moved {} from {from:?} to {to:?}",
                actor.name, listener.name
            );
        }
    }
}

/// While a rite is open, every convert who has not yet sat through it is
/// offered a pew. A Sympathizer weighs that against their shift; a Masked one
/// has stopped pretending there is a choice.
fn offer_rite_attendance(
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    spots: Res<super::UtilitySpots>,
    rite: Option<Res<crate::cult::RiteOpen>>,
    campaign: Option<Res<Campaign>>,
    ledger: Res<AllegianceLedger>,
    actors: Query<(Entity, &CrewMember), With<UtilityAgent>>,
) {
    let (Some(rite), Some(campaign)) = (rite, campaign) else {
        return;
    };
    let Some(campaign) = campaign.active_by_antag(AntagId::Cult) else {
        return;
    };
    for (actor, member) in &actors {
        let bucket = match ledger.rung(&member.name, AntagId::Cult, campaign.id) {
            Some(Rung::Hidden) => UtilityBucket::Routine,
            Some(Rung::Open) => UtilityBucket::Important,
            // Bound members hold their post; the rite is for the rest.
            Some(Rung::Bound) | None => continue,
        };
        if rite.attendees.contains_key(&member.name) {
            continue;
        }
        for pew in PEWS {
            let Some(spot) = spots.get(pew) else {
                continue;
            };
            buffer.offer(
                UtilityOpportunity::new(
                    actor,
                    UtilityActionId::AttendRite,
                    bucket,
                    super::stable_text_key(pew),
                    super::antagonist_appeal(bucket, ATTEND_APPEAL),
                )
                .with_target(ActionTarget::Point(spot.at))
                .with_reservation(ReservationKey(format!("utility.spot.{pew}")), spot.capacity)
                .with_timing(rite.remaining + 60.0, rite.remaining + 90.0),
            );
        }
    }
}

/// A Masked convert has stopped pretending to work. Their vigil sits in the
/// `Important` bucket, so ordinary Routine work never wins against it — only
/// an emergency does, the same as for anyone.
#[allow(clippy::too_many_arguments)]
fn offer_vigil(
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    spots: Res<super::UtilitySpots>,
    script: Option<Res<crate::cult::Script>>,
    posts: Option<Res<crate::lab::CrisisSpots>>,
    campaign: Option<Res<Campaign>>,
    ledger: Res<AllegianceLedger>,
    actors: Query<(Entity, &CrewMember), With<UtilityAgent>>,
) {
    let Some(campaign) = campaign else {
        return;
    };
    let Some(campaign) = campaign.active_by_antag(AntagId::Cult) else {
        return;
    };
    if campaign.outcome.is_some() {
        return;
    }
    for (actor, member) in &actors {
        let rung = ledger.rung(&member.name, AntagId::Cult, campaign.id);
        // A posted Bound convert stands at their post. This is also what
        // walks them back there after a chase gives up.
        let post = ledger.get(&member.name).and_then(|entry| entry.post);
        if let (Some(Rung::Bound), Some(post), Some(script), Some(posts)) =
            (rung, post, script.as_deref(), posts.as_deref())
        {
            if let Some(at) =
                crate::cult::guard_spot_for(script, post).and_then(|spot| posts.get(spot))
            {
                buffer.offer(
                    UtilityOpportunity::new(
                        actor,
                        UtilityActionId::KeepVigil,
                        UtilityBucket::Important,
                        post as u64,
                        Normalized::new(1.0).expect("a literal in range"),
                    )
                    .with_target(ActionTarget::Point(at.translation))
                    .with_reservation(ReservationKey(format!("cult.post.{post}")), 1)
                    .with_timing(VIGIL_SECONDS, VIGIL_SECONDS + 60.0),
                );
            }
            continue;
        }
        if !matches!(rung, Some(Rung::Open | Rung::Bound)) {
            continue;
        }
        for pew in PEWS {
            let Some(spot) = spots.get(pew) else {
                continue;
            };
            buffer.offer(
                UtilityOpportunity::new(
                    actor,
                    UtilityActionId::KeepVigil,
                    UtilityBucket::Important,
                    super::stable_text_key(pew),
                    Normalized::new(VIGIL_APPEAL).expect("a literal in range"),
                )
                .with_target(ActionTarget::Point(spot.at))
                .with_reservation(ReservationKey(format!("utility.spot.{pew}")), spot.capacity)
                .with_timing(VIGIL_SECONDS, VIGIL_SECONDS + 60.0),
            );
        }
    }
}

/// Offers each convert the next of the Cult's marks still waiting to go up.
///
/// A Sympathizer does it only unobserved — the same witness veto
/// `covert::offer_food_poisoning` uses — and backs off for a while after being
/// spooked. A Masked convert has stopped caring who sees.
#[allow(clippy::too_many_arguments)]
fn offer_defacement(
    time: Res<Time>,
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    campaign: Option<Res<Campaign>>,
    ledger: Res<AllegianceLedger>,
    spots: Option<Res<crate::lab::CrisisSpots>>,
    cooldowns: Res<super::covert::CovertCooldowns>,
    sight: super::covert::CovertSight,
    actors: Query<(Entity, &CrewMember, &Transform), With<UtilityAgent>>,
) {
    let (Some(roster), Some(spots)) = (campaign, spots) else {
        return;
    };
    let Some(campaign) = roster.active_by_antag(AntagId::Cult) else {
        return;
    };
    let now = time.elapsed_secs();
    let waiting: Vec<(String, Vec3)> = roster
        .cult_aftermath
        .unplaced(campaign.id)
        .filter_map(|record| {
            spots
                .get(&record.site.spot)
                .map(|at| (record.site.spot.clone(), at.translation))
        })
        .collect();
    if waiting.is_empty() {
        return;
    }
    for (actor, member, at) in &actors {
        let rung = ledger.rung(&member.name, AntagId::Cult, campaign.id);
        let bucket = match rung {
            Some(Rung::Hidden) => UtilityBucket::Routine,
            Some(Rung::Open) => UtilityBucket::Important,
            Some(Rung::Bound) | None => continue,
        };
        if cooldowns.blocked(actor, UtilityActionId::Deface, now) {
            continue;
        }
        let here = at.translation;
        for (spot, site) in &waiting {
            if rung == Some(Rung::Hidden) && sight.observed(actor, here, *site) {
                continue;
            }
            buffer.offer(
                UtilityOpportunity::new(
                    actor,
                    UtilityActionId::Deface,
                    bucket,
                    super::stable_text_key(spot),
                    super::antagonist_appeal(bucket, DEFACE_APPEAL),
                )
                .with_target(ActionTarget::Point(*site))
                .with_reservation(ReservationKey(format!("cult.deface.{spot}")), 1)
                .with_timing(DEFACE_SECONDS, DEFACE_SECONDS + 60.0),
            );
        }
    }
}

/// A finished defacement puts the mark up — unless a Sympathizer finds
/// someone watching at the last moment, in which case they walk away.
#[allow(clippy::too_many_arguments)]
fn apply_defacement(
    time: Res<Time>,
    mut results: MessageReader<UtilityActionResolved>,
    campaign: Option<ResMut<Campaign>>,
    ledger: Res<AllegianceLedger>,
    mut cooldowns: ResMut<super::covert::CovertCooldowns>,
    mut defacers: ResMut<PendingDefacers>,
    sight: super::covert::CovertSight,
    crew: Query<(&CrewMember, &Transform)>,
) {
    let Some(mut campaign) = campaign else {
        results.clear();
        return;
    };
    let now = time.elapsed_secs();
    let Some(owner) = campaign.active_by_antag(AntagId::Cult).map(|arc| arc.id) else {
        results.clear();
        return;
    };
    for result in results.read() {
        if result.key.action != UtilityActionId::Deface {
            continue;
        }
        if result.result != ActionResult::Completed {
            cooldowns.begin(result.agent, UtilityActionId::Deface, now);
            continue;
        }
        let Some(spot) = campaign
            .cult_aftermath
            .unplaced(owner)
            .find(|record| super::stable_text_key(&record.site.spot) == result.key.target_key)
            .map(|record| record.site.spot.clone())
        else {
            continue;
        };
        let Ok((member, at)) = crew.get(result.agent) else {
            continue;
        };
        let rung = ledger.rung(&member.name, AntagId::Cult, owner);
        if rung.is_none() {
            continue;
        }
        if rung == Some(Rung::Hidden)
            && sight.observed(result.agent, at.translation, at.translation)
        {
            cooldowns.begin(result.agent, UtilityActionId::Deface, now);
            continue;
        }
        if campaign.cult_aftermath.place(&spot, owner) {
            defacers.0.push((spot, result.agent, now));
        }
    }
}

/// The moment a hand-made mark exists, everyone who could see it happen
/// remembers who was at the wall, and the station opens a case.
///
/// Waits for the residue entity so memories and the incident are *about*
/// the mark, which is what lets an interview ask about this case rather than
/// whatever else the witness happened to see today.
#[allow(clippy::too_many_arguments)]
fn witness_defacements(
    time: Res<Time>,
    mut defacers: ResMut<PendingDefacers>,
    mut incidents: ResMut<super::IncidentLedger>,
    mut created: MessageWriter<super::IncidentCreated>,
    mut stimuli: MessageWriter<super::Stimulus>,
    fresh: Query<
        (Entity, &crate::cult::aftermath::CultResidue, &Transform),
        Added<crate::cult::aftermath::CultResidue>,
    >,
) {
    let now = time.elapsed_secs();
    for (residue, record, at) in &fresh {
        let Some(index) = defacers
            .0
            .iter()
            .position(|(spot, _, _)| *spot == record.spot)
        else {
            continue;
        };
        let (_, defacer, _) = defacers.0.remove(index);
        stimuli.write(
            super::Stimulus::new(super::StimulusKind::SuspiciousHandling, at.translation)
                .about(residue)
                .by(defacer)
                .with_strength(0.8),
        );
        let severity = Normalized::new(0.4).expect("a literal in range");
        if let Ok(id) = incidents.create(
            super::IncidentKind::Tampering,
            super::JobDomain::Service,
            residue,
            None,
            at.translation,
            severity,
            now,
        ) {
            created.write(super::IncidentCreated {
                id,
                kind: super::IncidentKind::Tampering,
                department: super::JobDomain::Service,
                subject: residue,
                location: at.translation,
                severity,
            });
        }
    }
    defacers
        .0
        .retain(|(_, _, when)| now - when < PENDING_DEFACER_SECONDS);
}

/// Someone who sat through their share of the rite is present for it.
pub(crate) fn record_rite_attendance(
    rite: Option<ResMut<crate::cult::RiteOpen>>,
    ledger: Res<AllegianceLedger>,
    spots: Res<super::UtilitySpots>,
    mut crew: Query<(
        &CrewMember,
        &Transform,
        &crate::body::Body,
        &Bloodstream,
        &super::ControlOwner,
        &mut super::CurrentAction,
    )>,
) {
    let Some(mut rite) = rite else {
        return;
    };
    let mut qualified = std::collections::BTreeMap::new();
    for (member, at, body, blood, owner, mut action) in &mut crew {
        if action.key.action != UtilityActionId::AttendRite {
            continue;
        }
        let pew = PEWS
            .iter()
            .find(|pew| super::stable_text_key(pew) == action.key.target_key);
        let valid = *owner == super::ControlOwner::UtilityAction
            && !body.0.collapsed
            && !blood.0.incapacitated()
            && !blood.0.knocked_down()
            && ledger
                .rung(&member.name, AntagId::Cult, rite.campaign)
                .is_some()
            && pew.and_then(|pew| spots.get(pew)).is_some_and(|spot| {
                at.translation.is_finite() && at.translation.distance(spot.at) <= 1.5
            });
        if action.phase == super::ActionPhase::Performing {
            if !valid {
                action.finish(ActionResult::Interrupted);
            } else if action.phase_elapsed >= ATTEND_SECONDS {
                qualified.insert(
                    member.name.clone(),
                    crate::cult::RiteAttendance {
                        pew: (*pew.unwrap()).to_string(),
                        action_instance: action.instance,
                    },
                );
            }
        }
    }
    rite.attendees = qualified;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arc::Mode;
    use crate::body::Body;
    use crate::utility_ai::{ActionKey, ReservationOwner, UtilityControlBundle};

    fn app() -> App {
        let mut script: crate::cult::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        script.conversion.immune = vec!["Warden Bex".to_string()];
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .insert_resource(crate::threat::Authored(script))
            .insert_resource(Campaign::new(AntagId::Cult, Mode::Chemist, 4))
            .insert_resource(crate::cult::CultProgress {
                next_stage: 1,
                ..default()
            })
            .insert_resource(areas)
            .init_resource::<AllegianceLedger>()
            .init_resource::<UtilityOpportunityBuffer>()
            .init_resource::<RecruitCooldowns>()
            .init_resource::<super::super::UtilitySpots>()
            .add_message::<UtilityActionResolved>()
            .add_systems(
                Update,
                (
                    offer_recruitment,
                    offer_rite_attendance,
                    offer_vigil,
                    apply_recruitment,
                    record_rite_attendance,
                )
                    .chain(),
            );
        {
            let mut spots = app.world_mut().resource_mut::<super::super::UtilitySpots>();
            for (index, pew) in PEWS.iter().enumerate() {
                spots.insert(*pew, Vec3::new(index as f32, 0.0, 0.0), 1);
            }
        }
        app
    }

    fn resident(app: &mut App, name: &str, at: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: name.to_string(),
                    role: "Service".to_string(),
                },
                Transform::from_translation(at),
                Body::default(),
                Bloodstream::default(),
                UtilityControlBundle::new(UtilityAgent::new(name.len() as u64, 0)),
                super::super::NpcJobProfile::new(
                    super::super::JobDomain::Service,
                    super::super::NarrativeTier::Support,
                    [],
                ),
            ))
            .id()
    }

    /// Inside the authored floor plan, where the covert tests also stage.
    fn lounge() -> Vec3 {
        Vec3::new(2.0, 0.0, 0.0)
    }

    fn convert(app: &mut App, name: &str, devotion: f32) {
        let campaign = app.world().resource::<Campaign>().sole().id;
        app.world_mut().resource_mut::<AllegianceLedger>().nudge(
            name,
            AntagId::Cult,
            campaign,
            devotion,
            crate::allegiance::Caps {
                members: 10,
                bound: 10,
            },
        );
    }

    fn offers_to(app: &App, actor: Entity) -> Vec<Entity> {
        app.world()
            .resource::<UtilityOpportunityBuffer>()
            .for_agent(actor)
            .filter(|offer| offer.action == UtilityActionId::Recruit)
            .map(|offer| Entity::from_bits(offer.target_key))
            .collect()
    }

    fn finish(app: &mut App, actor: Entity, target: Entity, result: ActionResult) {
        app.world_mut().write_message(UtilityActionResolved {
            agent: actor,
            key: ActionKey {
                action: UtilityActionId::Recruit,
                target_key: target.to_bits(),
            },
            claim: ReservationOwner {
                agent: actor,
                action_instance: 1,
            },
            result,
        });
    }

    #[test]
    fn a_convert_is_offered_the_nearest_eligible_listener_only() {
        let mut app = app();
        let at = lounge();
        let ada = resident(&mut app, "Ada", at);
        let bo = resident(&mut app, "Bo", at + Vec3::X);
        let _warden = resident(&mut app, "Warden Bex", at + Vec3::X * 0.5);
        let bystander = resident(&mut app, "Cy", at + Vec3::Z * 2.0);
        convert(&mut app, "Ada", 0.3);

        app.update();
        assert_eq!(
            offers_to(&app, ada),
            vec![bo],
            "immune crew are never approached"
        );
        assert!(
            offers_to(&app, bystander).is_empty(),
            "someone who has not turned recruits nobody"
        );
    }

    #[test]
    fn a_clear_head_or_a_full_cult_stops_recruitment() {
        let mut app = app();
        let at = lounge();
        let ada = resident(&mut app, "Ada", at);
        let bo = resident(&mut app, "Bo", at + Vec3::X);
        convert(&mut app, "Ada", 0.3);
        let treatment = app
            .world()
            .resource::<ChemDb>()
            .reagents
            .id_of("mannitol")
            .unwrap();
        let campaign = app.world().resource::<Campaign>().sole().id;
        app.insert_resource(HoldBreaker {
            faction: AntagId::Cult,
            campaign,
            treatment,
            amount: chem_sim::Units::whole(4),
        });
        let _ = app
            .world_mut()
            .get_mut::<Bloodstream>(bo)
            .unwrap()
            .0
            .blood
            .add(treatment, chem_sim::Units::whole(1));
        app.update();
        assert!(
            offers_to(&app, ada).is_empty(),
            "Bo is carrying the treatment"
        );

        app.world_mut()
            .resource_mut::<UtilityOpportunityBuffer>()
            .clear();
        app.world_mut()
            .resource_mut::<crate::cult::CultProgress>()
            .next_stage = 0;
        app.world_mut().remove_resource::<HoldBreaker>();
        app.update();
        assert!(
            offers_to(&app, ada).is_empty(),
            "before the first wave the cult has no room to grow"
        );
    }

    #[test]
    fn only_a_finished_face_to_face_conversation_moves_the_listener() {
        let mut app = app();
        let at = lounge();
        let ada = resident(&mut app, "Ada", at);
        let bo = resident(&mut app, "Bo", at + Vec3::X);
        convert(&mut app, "Ada", 0.3);

        finish(&mut app, ada, bo, ActionResult::Interrupted);
        app.update();
        let devotion = |app: &App| {
            app.world()
                .resource::<AllegianceLedger>()
                .get("Bo")
                .map_or(0.0, |entry| entry.devotion)
        };
        assert_eq!(devotion(&app), 0.0);
        // Offers are published before outcomes land, so look a frame later.
        app.world_mut()
            .resource_mut::<UtilityOpportunityBuffer>()
            .clear();
        app.update();
        assert!(
            offers_to(&app, ada).is_empty(),
            "an interrupted pitch still spends the pair's patience"
        );

        app.world_mut()
            .resource_mut::<RecruitCooldowns>()
            .recent
            .clear();
        finish(&mut app, ada, bo, ActionResult::Completed);
        app.update();
        let once = devotion(&app);
        assert!(once > 0.0);

        app.world_mut()
            .get_mut::<Transform>(bo)
            .unwrap()
            .translation = at + Vec3::X * 8.0;
        finish(&mut app, ada, bo, ActionResult::Completed);
        app.update();
        assert_eq!(
            devotion(&app),
            once,
            "a listener who walked off heard nothing"
        );
    }

    fn pew_offers(app: &App, actor: Entity) -> Vec<UtilityBucket> {
        app.world()
            .resource::<UtilityOpportunityBuffer>()
            .for_agent(actor)
            .filter(|offer| offer.action == UtilityActionId::AttendRite)
            .map(|offer| offer.bucket)
            .collect()
    }

    #[test]
    fn an_open_rite_calls_each_convert_by_rung() {
        let mut app = app();
        let at = lounge();
        let sympathizer = resident(&mut app, "Ada", at);
        let masked = resident(&mut app, "Bo", at);
        let bound = resident(&mut app, "Cy", at);
        let outsider = resident(&mut app, "Di", at);
        convert(&mut app, "Ada", 0.3);
        convert(&mut app, "Bo", 0.7);
        convert(&mut app, "Cy", 0.95);

        app.update();
        assert!(pew_offers(&app, sympathizer).is_empty(), "no rite, no call");

        app.insert_resource(crate::cult::RiteOpen {
            remaining: 60.0,
            campaign: app.world().resource::<Campaign>().sole().id,
            attendees: Default::default(),
        });
        app.world_mut()
            .resource_mut::<UtilityOpportunityBuffer>()
            .clear();
        app.update();
        let hidden = pew_offers(&app, sympathizer);
        assert_eq!(hidden.len(), PEWS.len(), "every pew is a choice");
        assert!(hidden
            .iter()
            .all(|bucket| *bucket == UtilityBucket::Routine));
        assert!(pew_offers(&app, masked)
            .iter()
            .all(|bucket| *bucket == UtilityBucket::Important));
        assert!(!pew_offers(&app, masked).is_empty());
        assert!(pew_offers(&app, bound).is_empty(), "Bound keep their post");
        assert!(pew_offers(&app, outsider).is_empty());
    }

    #[test]
    fn only_a_masked_convert_keeps_vigil_and_it_outranks_routine_work() {
        let mut app = app();
        let at = lounge();
        let sympathizer = resident(&mut app, "Ada", at);
        let masked = resident(&mut app, "Bo", at);
        convert(&mut app, "Ada", 0.3);
        convert(&mut app, "Bo", 0.7);
        app.update();
        let vigils = |app: &App, actor| {
            app.world()
                .resource::<UtilityOpportunityBuffer>()
                .for_agent(actor)
                .filter(|offer| offer.action == UtilityActionId::KeepVigil)
                .map(|offer| offer.bucket)
                .collect::<Vec<_>>()
        };
        assert!(
            vigils(&app, sympathizer).is_empty(),
            "a Sympathizer keeps working"
        );
        let masked_vigils = vigils(&app, masked);
        assert!(!masked_vigils.is_empty());
        assert!(masked_vigils
            .iter()
            .all(|bucket| *bucket == UtilityBucket::Important));
    }

    #[test]
    fn sitting_through_the_rite_is_what_counts_as_present() {
        let mut app = app();
        let ada = resident(&mut app, "Ada", Vec3::ZERO);
        convert(&mut app, "Ada", 0.3);
        app.insert_resource(crate::cult::RiteOpen {
            campaign: app.world().resource::<Campaign>().sole().id,
            remaining: 60.0,
            attendees: Default::default(),
        });
        app.world_mut()
            .entity_mut(ada)
            .insert(super::super::test_rite_action(PEWS[0], 1, 19.9));
        app.update();
        assert!(app
            .world()
            .resource::<crate::cult::RiteOpen>()
            .attendees
            .is_empty());
        app.world_mut()
            .get_mut::<super::super::CurrentAction>(ada)
            .unwrap()
            .phase_elapsed = 20.0;
        app.update();
        assert!(app
            .world()
            .resource::<crate::cult::RiteOpen>()
            .attendees
            .contains_key("Ada"));
        app.world_mut()
            .get_mut::<Transform>(ada)
            .unwrap()
            .translation = Vec3::X * 10.0;
        app.update();
        assert!(app
            .world()
            .resource::<crate::cult::RiteOpen>()
            .attendees
            .is_empty());
        assert_eq!(
            app.world()
                .get::<super::super::CurrentAction>(ada)
                .unwrap()
                .result,
            Some(ActionResult::Interrupted)
        );
    }

    const MARK: &str = "cult.scar.hall_marks";

    /// A live Cult campaign with one wave-one mark waiting to go up.
    fn deface_app() -> App {
        let mut app = app();
        let mark_at = lounge() + Vec3::X * 2.0;
        let mut spots = crate::lab::CrisisSpots::default();
        spots.insert(MARK, Transform::from_translation(mark_at));
        app.insert_resource(spots)
            .init_resource::<super::super::covert::CovertCooldowns>()
            .init_resource::<PendingDefacers>()
            .init_resource::<super::super::IncidentLedger>()
            .add_message::<super::super::IncidentCreated>()
            .add_message::<super::super::Stimulus>()
            .add_systems(
                Update,
                (
                    offer_defacement,
                    apply_defacement,
                    crate::cult::aftermath::reconcile_entities,
                    ApplyDeferred,
                    witness_defacements,
                )
                    .chain(),
            );
        let script: crate::cult::CultScript =
            ron::from_str(include_str!("../../assets/data/station.cult.ron")).unwrap();
        let mut campaign = app.world_mut().resource_mut::<Campaign>();
        campaign
            .sole_mut()
            .objectives
            .resize(script.guard_ward_index(0) + 1, false);
        let arc = campaign.active[0].clone();
        campaign.cult_aftermath.advance(&arc, &script);
        for record in &mut campaign.cult_aftermath.sites {
            record.placed = record.site.spot != MARK;
        }
        assert!(
            campaign.cult_aftermath.unplaced(arc.id).count() == 1,
            "wave one authors {MARK}"
        );
        app
    }

    fn deface_offers(app: &App, actor: Entity) -> usize {
        app.world()
            .resource::<UtilityOpportunityBuffer>()
            .for_agent(actor)
            .filter(|offer| offer.action == UtilityActionId::Deface)
            .count()
    }

    #[test]
    fn a_sympathizer_defaces_only_when_nobody_is_watching() {
        let mut app = deface_app();
        let ada = resident(&mut app, "Ada", lounge());
        convert(&mut app, "Ada", 0.3);
        app.update();
        assert_eq!(deface_offers(&app, ada), 1);

        resident(&mut app, "Bo", lounge() + Vec3::Z);
        app.world_mut()
            .resource_mut::<UtilityOpportunityBuffer>()
            .clear();
        app.update();
        assert_eq!(deface_offers(&app, ada), 0, "Bo would see it");

        // A Masked convert has stopped caring.
        convert(&mut app, "Ada", 0.4);
        app.world_mut()
            .resource_mut::<UtilityOpportunityBuffer>()
            .clear();
        app.update();
        assert_eq!(deface_offers(&app, ada), 1);
    }

    #[test]
    fn a_finished_defacement_puts_the_mark_up_and_opens_a_case() {
        let mut app = deface_app();
        let ada = resident(&mut app, "Ada", lounge());
        convert(&mut app, "Ada", 0.3);
        app.world_mut().write_message(UtilityActionResolved {
            agent: ada,
            key: ActionKey {
                action: UtilityActionId::Deface,
                target_key: super::super::stable_text_key(MARK),
            },
            claim: ReservationOwner {
                agent: ada,
                action_instance: 1,
            },
            result: ActionResult::Completed,
        });
        app.update();

        let campaign = app.world().resource::<Campaign>();
        assert!(campaign
            .cult_aftermath
            .unplaced(campaign.sole().id)
            .next()
            .is_none());
        let residue = app
            .world_mut()
            .query::<(Entity, &crate::cult::aftermath::CultResidue)>()
            .iter(app.world())
            .find(|(_, residue)| residue.spot == MARK)
            .map(|(entity, _)| entity)
            .expect("the mark is on the wall");
        let incidents = app.world().resource::<super::super::IncidentLedger>();
        let case = incidents
            .active()
            .find(|incident| incident.subject == residue)
            .expect("a hand-made mark is a case for Security");
        assert_eq!(case.kind, super::super::IncidentKind::Tampering);
        assert_eq!(case.source, None, "who did it is for witnesses to say");
        let seen: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<super::super::Stimulus>>()
            .drain()
            .collect();
        assert!(seen
            .iter()
            .any(|stimulus| stimulus.subject == Some(residue) && stimulus.actor == Some(ada)));
    }
    #[test]
    fn cult_completed_recruitment_revalidates_listener_protections() {
        for invalid in [
            "immune",
            "spy",
            "collapsed",
            "sedated",
            "chemistry",
            "already-member",
            "broken",
        ] {
            let mut app = app();
            let actor = resident(&mut app, "Ada", lounge());
            let name = if invalid == "immune" {
                "Warden Bex"
            } else {
                "Bo"
            };
            let listener = resident(&mut app, name, lounge());
            convert(&mut app, "Ada", 0.3);
            match invalid {
                "spy" => {
                    app.world_mut()
                        .entity_mut(listener)
                        .insert(crate::spy::SpyOperative);
                }
                "collapsed" => {
                    app.world_mut()
                        .get_mut::<Body>(listener)
                        .unwrap()
                        .0
                        .collapsed = true
                }
                "sedated" => app
                    .world_mut()
                    .get_mut::<Bloodstream>(listener)
                    .unwrap()
                    .0
                    .add_status(chem_sim::StatusKind::Sedated, 10.0, 3.0),
                "chemistry" => {
                    let reagent = app
                        .world()
                        .resource::<ChemDb>()
                        .reagents
                        .id_of("dylovene")
                        .unwrap();
                    app.insert_resource(HoldBreaker {
                        faction: AntagId::Cult,
                        campaign: app.world().resource::<Campaign>().sole().id,
                        treatment: reagent,
                        amount: chem_sim::Units::whole(10),
                    });
                    let _ = app
                        .world_mut()
                        .get_mut::<Bloodstream>(listener)
                        .unwrap()
                        .0
                        .blood
                        .add(reagent, chem_sim::Units::from_raw(1));
                }
                "already-member" => convert(&mut app, name, 0.3),
                "broken" => {
                    convert(&mut app, name, 0.3);
                    app.world_mut()
                        .resource_mut::<AllegianceLedger>()
                        .get_mut(name)
                        .unwrap()
                        .broken = true;
                }
                _ => {}
            }
            let before = app
                .world()
                .resource::<AllegianceLedger>()
                .get(name)
                .map(|entry| entry.devotion);
            finish(&mut app, actor, listener, ActionResult::Completed);
            assert_eq!(
                app.world()
                    .resource::<AllegianceLedger>()
                    .get(name)
                    .map(|entry| entry.devotion),
                before,
                "{invalid}"
            );
        }
    }
}
