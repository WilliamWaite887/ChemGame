//! Spoken reports: how knowledge travels between crew members.
//!
//! Before this module, memory was a dead end. A witness who saw a collapse and
//! could not reach it kept the only copy of that fact and walked away with it,
//! because [`Modality::Told`] was modelled but nothing ever published one. The
//! station therefore had two failure modes at once: an emergency nobody could
//! answer, and a witness with no way to raise the alarm.
//!
//! A report is a *physical, spoken act*, not a state transfer. The reporter
//! walks to someone, says a line the player can hear, and only then does the
//! listener learn anything. That constraint is deliberate and load-bearing:
//!
//! - It cannot leak. A report reaches exactly the listener that was walked to,
//!   plus whoever else genuinely overhears it through [`witness_stimuli`]. It
//!   is never a broadcast.
//! - It is observable. A player watching the room sees the alarm being raised
//!   and can act on the same information, rather than crew silently converging.
//! - It is interruptible. A reporter that is knocked out mid-errand never
//!   delivers, and the fact stays where it was.
//!
//! Hearsay is deliberately weaker than sight. A told fact carries reduced
//! confidence and keeps its teller, so a later Security interview can separate
//! "I saw it" from "Vale told me" — and so a chain of retellings decays instead
//! of laundering a rumour into certainty.

use bevy::prelude::*;

use super::jobs::{JobBoard, JobTicketState, NpcJobProfile};
use super::medical::MedicalCaseLedger;
use super::perception::{MemoryFact, Modality, NpcMemory, StimulusKind};
use super::{
    stable_text_key, ActionResult, ActionTarget, Normalized, ReservationKey, UtilityActionId,
    UtilityActionResolved, UtilityAgent, UtilityBucket, UtilityOpportunity,
    UtilityOpportunityBuffer,
};
use crate::crew::CrewMember;

/// How long delivering a report takes, in seconds.
const REPORT_SECONDS: f32 = 3.0;

/// A witness only bothers to report something it is reasonably sure of. Below
/// this, a half-glimpsed thing is not worth crossing the station for.
const WORTH_REPORTING: f32 = 0.35;

/// A listener already this certain learns nothing from being told.
///
/// Without this, two witnesses to the same collapse would report it to each
/// other forever. The gap must exceed the confidence penalty below, or a told
/// fact could immediately justify a return report.
const ALREADY_KNOWS: f32 = 0.5;

/// What a told fact retains of the teller's own certainty.
///
/// Strictly less than one so a chain of retellings decays. Hearsay about
/// hearsay is worth progressively less, which is what stops a rumour from
/// hardening into fact by circulating.
const HEARSAY_RETENTION: f32 = 0.6;

/// How much better than what a listener already holds a telling must be.
///
/// Without this a reporter below `ALREADY_KNOWS / HEARSAY_RETENTION` (0.83)
/// could never lift a listener past `ALREADY_KNOWS`, so it re-told the same
/// person every few seconds for the rest of the shift. The margin also stops a
/// witness still looking at the body, whose memory keeps refreshing, re-telling
/// the moment the listener's copy decays at all.
const RETELL_GAIN: f32 = 0.1;

/// Whether telling a listener who holds `held` would teach them anything, from
/// a reporter who is `certainty` sure. Shared by the offer and the delivery so
/// the two can never disagree about who still needs telling.
fn would_learn(held: Option<f32>, certainty: f32) -> bool {
    let told = certainty * HEARSAY_RETENTION;
    held.is_none_or(|held| held < ALREADY_KNOWS && held + RETELL_GAIN < told)
}

/// How far a reporter will walk to tell someone, in metres. Beyond this it is
/// not worth abandoning a post for.
const REPORT_RANGE: f32 = 20.0;

/// Which kinds of knowledge a crew member will cross a room to pass on.
///
/// Deliberately narrow. Ordinary crew raise alarms about danger; they do not
/// file reports about a meal being served. `SuspiciousHandling` is excluded on
/// purpose — an ordinary worker who half-saw something odd is not a witness
/// with a theory, and turning every glimpse into a station-wide accusation
/// would make the antagonist unplayable. Security interviews are the intended
/// route for that, and they pull rather than push.
fn worth_reporting(kind: StimulusKind) -> bool {
    matches!(
        kind,
        StimulusKind::Casualty | StimulusKind::Hazard | StimulusKind::CallForHelp
    )
}

/// Offers each holder of an urgent fact the chance to go and tell someone.
///
/// The offer is `Important`, not `Emergency`: raising the alarm matters more
/// than routine work but must never outrank actually treating the casualty. A
/// responder who can reach the patient should go to the patient. Hearsay passed
/// to a bystander who cannot act is only `Routine`, and an answered casualty is
/// not reported at all.
#[allow(clippy::type_complexity)]
fn offer_reports(
    time: Res<Time>,
    mut buffer: ResMut<UtilityOpportunityBuffer>,
    crew: Query<
        (
            Entity,
            &CrewMember,
            &Transform,
            &NpcMemory,
            Option<&NpcJobProfile>,
        ),
        With<UtilityAgent>,
    >,
    jobs: Option<Res<JobBoard>>,
    cases: Option<Res<MedicalCaseLedger>>,
) {
    let now = time.elapsed_secs();

    // Collected first so a reporter can be matched against listeners without
    // holding two borrows of the same query.
    let everyone: Vec<(
        Entity,
        &CrewMember,
        Vec3,
        &NpcMemory,
        Option<&NpcJobProfile>,
    )> = crew
        .iter()
        .map(|(entity, member, transform, memory, profile)| {
            (entity, member, transform.translation, memory, profile)
        })
        .collect();

    for (reporter, _, at, memory, _) in &everyone {
        // Sorted by confidence so the most certain fact is the one carried,
        // and so a fixed world produces a stable offer order.
        let mut worth: Vec<&MemoryFact> = memory
            .recall(now)
            .filter(|fact| worth_reporting(fact.kind))
            .filter(|fact| fact.confidence_at(now) >= WORTH_REPORTING)
            .collect();
        worth.sort_by(|a, b| {
            b.confidence_at(now)
                .total_cmp(&a.confidence_at(now))
                .then_with(|| a.kind.cmp(&b.kind))
        });

        for fact in worth {
            let Some(subject) = fact.subject else {
                continue;
            };
            // An answered alarm is not worth carrying any further. Without
            // this, a medic who had already reached the patient spent the next
            // minute walking to everyone in range to tell them about it, and
            // each of them then did the same.
            if fact.kind == StimulusKind::Casualty
                && cases
                    .as_deref()
                    .zip(jobs.as_deref())
                    .is_some_and(|(cases, jobs)| cases.attended(subject, jobs))
            {
                continue;
            }
            let certainty = fact.confidence_at(now);

            // Open work about this subject, if the station already has any.
            // Someone who could take it is the person worth telling.
            let open_work: Vec<_> = jobs
                .as_deref()
                .map(|jobs| {
                    jobs.iter()
                        .filter(|ticket| {
                            ticket.subject == Some(subject)
                                && ticket.state == JobTicketState::Available
                        })
                        .collect()
                })
                .unwrap_or_default();
            let can_act = |profile: Option<&NpcJobProfile>| {
                profile.is_some_and(|profile| {
                    open_work.iter().any(|ticket| ticket.available_to(profile))
                })
            };

            // Find a crew member who does not already know this, is not the
            // subject of it, and is not the reporter itself. Someone who can
            // act on it comes first, then the nearest; ties break on name so
            // the choice is reproducible.
            let mut listeners: Vec<(Entity, &CrewMember, Vec3, bool)> = everyone
                .iter()
                .filter(|(other, _, _, _, _)| other != reporter && *other != subject)
                .filter(|(_, _, _, their_memory, _)| {
                    would_learn(
                        their_memory
                            .best_about(subject, fact.kind, now)
                            .map(|held| held.confidence_at(now)),
                        certainty,
                    )
                })
                .filter(|(_, _, their_at, _, _)| their_at.distance(*at) <= REPORT_RANGE)
                .map(|(entity, other, their_at, _, profile)| {
                    (*entity, *other, *their_at, can_act(*profile))
                })
                .collect();
            if listeners.is_empty() {
                continue;
            }
            listeners.sort_by(|(_, a, a_at, a_acts), (_, b, b_at, b_acts)| {
                b_acts
                    .cmp(a_acts)
                    .then_with(|| a_at.distance(*at).total_cmp(&b_at.distance(*at)))
                    .then_with(|| a.name.cmp(&b.name))
            });
            let (listener, _, listener_at, listener_acts) = listeners[0];

            // Raising the alarm outranks routine work when it reaches someone
            // who can answer it, or when it is the witness's own first-hand
            // account. Passing hearsay on to another bystander is still worth
            // doing, but not worth dropping a job for: that is what turned one
            // casualty into a station-wide chain of retellings.
            let bucket = if listener_acts || fact.modality != Modality::Told {
                UtilityBucket::Important
            } else {
                UtilityBucket::Routine
            };

            // Urgency is the reporter's own certainty. Someone who barely heard
            // a bang is less driven to raise the alarm than an eyewitness.
            let appeal = Normalized::new(certainty.clamp(0.0, 1.0))
                .expect("decayed confidence is already within the normalized range");
            buffer.offer(
                UtilityOpportunity::new(
                    *reporter,
                    UtilityActionId::ReportIncident,
                    bucket,
                    stable_text_key(&format!(
                        "report.{:016x}.{:016x}",
                        listener.to_bits(),
                        subject.to_bits()
                    )),
                    appeal,
                )
                // Walking to the listener's live position, not a fixed spot: a
                // report is delivered to a person, who moves.
                .with_target(ActionTarget::Point(listener_at))
                .with_reservation(
                    ReservationKey(format!("report.listener.{:016x}", listener.to_bits())),
                    1,
                )
                .with_timing(REPORT_SECONDS, REPORT_SECONDS + 30.0),
            );
            // One report at a time. Carrying the single most urgent fact keeps
            // a witness from queueing up a monologue.
            break;
        }
    }
}

/// Delivers a completed report: the reporter speaks, and whoever it was walked
/// to learns the fact as hearsay.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn deliver_reports(
    mut commands: Commands,
    time: Res<Time>,
    mut results: MessageReader<UtilityActionResolved>,
    mut witnessed: MessageWriter<super::Stimulus>,
    mut filed: MessageWriter<CasualtyReported>,
    // One query, used twice in sequence: reading the reporter's fact and then
    // writing to listeners are disjoint in time but not in the component set,
    // so two overlapping queries would be a `B0001` access conflict.
    mut crew: Query<(Entity, &Transform, &mut NpcMemory), With<UtilityAgent>>,
    members: Query<&crate::crew::CrewMember>,
    speech: Option<Res<crate::threat::Authored<crate::speech::SpeechScript>>>,
) {
    let now = time.elapsed_secs();

    for result in results.read() {
        if result.key.action != UtilityActionId::ReportIncident
            || result.result != ActionResult::Completed
        {
            continue;
        }

        // Re-read the fact at delivery rather than trusting the one that
        // justified the errand. The walk takes time, and confidence decays
        // during it; a reporter states what it still believes on arrival. The
        // borrow ends here so listeners can be written below.
        let Some((here, fact)) = crew.get(result.agent).ok().and_then(|(_, at, memory)| {
            let fact = memory
                .recall(now)
                .filter(|fact| worth_reporting(fact.kind) && fact.subject.is_some())
                .max_by(|a, b| a.confidence_at(now).total_cmp(&b.confidence_at(now)))
                .copied()?;
            Some((at.translation, fact))
        }) else {
            continue;
        };

        // The report is spoken aloud, so the player hears the alarm being
        // raised rather than watching crew converge in silence.
        if let Some((line, tone)) = members.get(result.agent).ok().and_then(|member| {
            crate::speech::report_line(speech.as_ref().map(|script| &script.0), member, fact.kind)
        }) {
            crate::speech::say(&mut commands, result.agent, line, tone);
        }

        // Whoever the reporter actually reached learns it. Proximity at the
        // moment of delivery is the test, so a listener who wandered off is
        // simply not told — the errand was spent and the fact stays put.
        let mut told_anyone = false;
        for (listener, listener_at, mut their_memory) in &mut crew {
            if listener == result.agent {
                continue;
            }
            if listener_at.translation.distance(here) > CONVERSATION_RANGE {
                continue;
            }
            if !would_learn(
                their_memory
                    .best_about(fact.subject.expect("filtered above"), fact.kind, now)
                    .map(|held| held.confidence_at(now)),
                fact.confidence_at(now),
            ) {
                continue;
            }
            their_memory.remember(MemoryFact {
                kind: fact.kind,
                subject: fact.subject,
                // Hearsay does not carry the actor. Being told a body went down
                // is not being told who put it there.
                actor: None,
                at: fact.at,
                room_key: fact.room_key,
                modality: Modality::Told,
                source: Some(result.agent),
                confidence: (fact.confidence_at(now) * HEARSAY_RETENTION).clamp(0.0, 1.0),
                learned_at: now,
            });
            told_anyone = true;
        }

        // A spoken alarm is itself perceivable, so anyone in earshot who was
        // not the intended listener may still overhear it. This runs through
        // the ordinary perception path rather than a second delivery rule.
        if told_anyone {
            witnessed.write(
                super::Stimulus::new(StimulusKind::CallForHelp, here)
                    .by(result.agent)
                    .with_strength(0.5),
            );
        }

        // A casualty told to someone who can act on it becomes a formal record.
        //
        // This is the explicit incident-report action: a witness crossing the
        // station and saying "someone's down" is what puts the casualty on the
        // books, rather than the ledger knowing on its own. `filed` never
        // overwrites — `IncidentLedger::create` is the same call every
        // department adapter makes, and `already_tracked` below stops a second
        // report of the same body opening a duplicate case.
        if fact.kind == StimulusKind::Casualty {
            filed.write(CasualtyReported {
                reporter: result.agent,
                subject: fact.subject.expect("filtered above"),
                at: fact.at,
                confidence: fact.confidence_at(now),
            });
        }
    }
}

/// A witness formally reported a casualty they actually saw.
///
/// Separate from the memory exchange above because the two answer different
/// questions: telling a colleague spreads knowledge, filing opens a case. A
/// station where the second happened automatically would not need witnesses at
/// all, which is the thing P6 exists to stop.
#[derive(Message, Clone, Copy, Debug)]
pub struct CasualtyReported {
    pub reporter: Entity,
    pub subject: Entity,
    pub at: Vec3,
    /// How sure the reporter still was on arrival. Carried so a later
    /// investigation can weigh a confident report against a vague one.
    pub confidence: f32,
}

/// How close a listener must be to actually be told. Conversational distance,
/// not earshot: a report is delivered to someone, and overhearing is handled
/// separately by the perception layer.
const CONVERSATION_RANGE: f32 = 3.0;

pub(super) fn register(app: &mut App) {
    app.add_message::<CasualtyReported>()
        .add_systems(
            Update,
            offer_reports
                .in_set(super::OpportunityProviders)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            deliver_reports
                .after(super::resolve_reference_actions)
                .in_set(super::UtilityAiSet::Resolve)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utility_ai::{ActionKey, UtilityControlBundle};

    fn seen(subject: Entity, confidence: f32, at: f32) -> MemoryFact {
        MemoryFact {
            kind: StimulusKind::Casualty,
            subject: Some(subject),
            actor: None,
            at: Vec3::ZERO,
            room_key: None,
            modality: Modality::Seen,
            source: None,
            confidence,
            learned_at: at,
        }
    }

    /// Builds an app running only the delivery half, which is where knowledge
    /// actually moves. The offer half is exercised separately.
    fn delivery_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<UtilityActionResolved>()
            .add_message::<super::super::Stimulus>()
            .add_message::<CasualtyReported>()
            .add_systems(Update, deliver_reports);
        app
    }

    fn crew_at(app: &mut App, seed: u64, x: f32) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: format!("Crew {seed}"),
                    role: "Service".into(),
                },
                Transform::from_xyz(x, 0.0, 0.0),
                UtilityControlBundle::new(UtilityAgent::new(seed, 0)),
            ))
            .id()
    }

    fn finish_report(app: &mut App, agent: Entity) {
        app.world_mut().write_message(UtilityActionResolved {
            agent,
            key: ActionKey {
                action: UtilityActionId::ReportIncident,
                target_key: 0,
            },
            claim: super::super::ReservationOwner {
                agent,
                action_instance: 1,
            },
            result: ActionResult::Completed,
        });
        app.update();
    }

    /// The explicit incident-report action: telling someone puts the casualty
    /// on the books.
    ///
    /// Every other route into the incident ledger is a system that already
    /// knew — a department adapter watching its own worker, or
    /// `handle_crew_collapse` observing a body directly. This is the one that
    /// requires a person to have seen it and said so, which is what makes
    /// perception load-bearing rather than decorative.
    #[test]
    fn a_delivered_casualty_report_is_filed_for_medical() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let _listener = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));

        finish_report(&mut app, reporter);

        let filed: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<CasualtyReported>>()
            .drain()
            .collect();
        assert_eq!(filed.len(), 1, "delivering the report must file it");
        assert_eq!(filed[0].subject, victim, "the report is about the casualty");
        assert_eq!(
            filed[0].reporter, reporter,
            "the witness who walked over is the reporter"
        );
        assert!(
            filed[0].confidence > 0.0,
            "a filed report carries how sure the witness still was"
        );
    }

    /// A hazard is worth telling a colleague about, but it is not a casualty
    /// and must not open a Medical case.
    #[test]
    fn a_hazard_report_is_not_filed_as_a_casualty() {
        let mut app = delivery_app();
        let subject = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let _listener = crew_at(&mut app, 2, 1.0);

        let mut fact = seen(subject, 1.0, 0.0);
        fact.kind = StimulusKind::Hazard;
        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(fact);

        finish_report(&mut app, reporter);

        assert!(
            app.world_mut()
                .resource_mut::<Messages<CasualtyReported>>()
                .drain()
                .next()
                .is_none(),
            "a broken machine is not a patient"
        );
    }

    /// The whole point of the module: a fact that lived in one head reaches
    /// another, and does so as weaker, attributed hearsay rather than as a
    /// clone of the original sighting.
    #[test]
    fn a_delivered_report_moves_knowledge_as_attributed_hearsay() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let listener = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));

        assert!(
            !app.world()
                .get::<NpcMemory>(listener)
                .unwrap()
                .knows_about(victim, 0.0),
            "the listener must start out ignorant, or this test proves nothing"
        );

        finish_report(&mut app, reporter);

        let told = app
            .world()
            .get::<NpcMemory>(listener)
            .unwrap()
            .best_about(victim, StimulusKind::Casualty, 0.0)
            .copied()
            .expect("the listener must have been told");
        assert_eq!(told.modality, Modality::Told);
        assert_eq!(
            told.source,
            Some(reporter),
            "hearsay must keep its teller so an interview can trace it"
        );
        assert!(
            told.confidence < 1.0,
            "hearsay must be weaker than the sighting it came from"
        );
        assert_eq!(
            told.actor, None,
            "being told a body went down is not being told who did it"
        );
    }

    /// A report is a spoken act delivered to whoever was reached, never a
    /// broadcast. This is the property that keeps knowledge physical.
    #[test]
    fn a_report_does_not_reach_someone_across_the_station() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let nearby = crew_at(&mut app, 2, 1.0);
        let far = crew_at(&mut app, 3, 40.0);

        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        finish_report(&mut app, reporter);

        // Positive control: without this, the negative assertion below would
        // pass just as well on a delivery system that did nothing at all.
        assert!(
            app.world()
                .get::<NpcMemory>(nearby)
                .unwrap()
                .knows_about(victim, 0.0),
            "someone standing next to the reporter must be told"
        );
        assert!(
            !app.world()
                .get::<NpcMemory>(far)
                .unwrap()
                .knows_about(victim, 0.0),
            "a report must not teleport across the station"
        );
    }

    /// Retelling must decay. Otherwise a rumour launders itself into certainty
    /// by circulating, and hearsay becomes as good as having been there.
    #[test]
    fn retelling_decays_rather_than_hardening_into_fact() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let first = crew_at(&mut app, 1, 0.0);
        let second = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(first)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        finish_report(&mut app, first);

        let after_one = app
            .world()
            .get::<NpcMemory>(second)
            .unwrap()
            .best_about(victim, StimulusKind::Casualty, 0.0)
            .unwrap()
            .confidence;

        // The second crew member now retells it to a third.
        let third = crew_at(&mut app, 3, 1.5);
        finish_report(&mut app, second);

        let after_two = app
            .world()
            .get::<NpcMemory>(third)
            .unwrap()
            .best_about(victim, StimulusKind::Casualty, 0.0)
            .expect("the third crew member must have been told")
            .confidence;

        assert!(
            after_two < after_one,
            "each retelling must lose confidence: {after_two} should be below {after_one}"
        );
    }

    /// Someone who already knows is not told again.
    ///
    /// The failure this pins is erosion, not demotion: `NpcMemory::remember`
    /// already keeps the stronger fact, so re-telling an eyewitness cannot
    /// downgrade them. What the gate prevents is a *sufficiently informed*
    /// listener being re-told repeatedly, each retelling refreshing
    /// `learned_at` and resetting the decay clock on secondhand knowledge — so
    /// a rumour two people keep repeating would never fade.
    #[test]
    fn someone_who_already_knows_is_not_told_again() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let listener = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        // The listener already holds a confident secondhand account, above the
        // threshold at which another telling would add anything.
        app.world_mut()
            .get_mut::<NpcMemory>(listener)
            .unwrap()
            .remember(MemoryFact {
                modality: Modality::Told,
                source: Some(reporter),
                confidence: 0.9,
                ..seen(victim, 0.9, 0.0)
            });

        // Time passes, so a fresh telling would visibly reset the decay clock.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(30));
        finish_report(&mut app, reporter);

        let held = app
            .world()
            .get::<NpcMemory>(listener)
            .unwrap()
            .best_about(victim, StimulusKind::Casualty, 30.0)
            .copied()
            .unwrap();
        assert_eq!(
            held.learned_at, 0.0,
            "a listener who already knows must not have their decay clock reset"
        );
    }

    /// Positive control for the gate above: a listener who is *not* already
    /// sure does get told, so the assertion there cannot pass merely because
    /// delivery failed for some unrelated reason.
    #[test]
    fn a_listener_who_is_unsure_is_still_told() {
        let mut app = delivery_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let reporter = crew_at(&mut app, 1, 0.0);
        let listener = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(reporter)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        // Faint secondhand knowledge, below `ALREADY_KNOWS`.
        app.world_mut()
            .get_mut::<NpcMemory>(listener)
            .unwrap()
            .remember(MemoryFact {
                modality: Modality::Told,
                source: Some(reporter),
                confidence: 0.2,
                ..seen(victim, 0.2, 0.0)
            });

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(30));
        finish_report(&mut app, reporter);

        let held = app
            .world()
            .get::<NpcMemory>(listener)
            .unwrap()
            .best_about(victim, StimulusKind::Casualty, 30.0)
            .copied()
            .unwrap();
        assert_eq!(
            held.learned_at, 30.0,
            "an unsure listener must be brought up to date by a fresh report"
        );
    }

    /// The offer half: a witness who knows something urgent is given the
    /// chance to go and tell someone, and a witness with nothing to say is not.
    #[test]
    fn only_a_witness_with_urgent_news_is_offered_a_report() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<UtilityOpportunityBuffer>()
            .add_systems(Update, offer_reports);

        let victim = app.world_mut().spawn(Transform::default()).id();
        let witness = crew_at(&mut app, 1, 0.0);
        let uninformed = crew_at(&mut app, 2, 1.0);

        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        app.update();

        let buffer = app.world().resource::<UtilityOpportunityBuffer>();
        assert!(
            buffer
                .for_agent(witness)
                .any(|offer| offer.action == UtilityActionId::ReportIncident),
            "a witness holding urgent news must be offered the chance to report it"
        );
        assert!(
            buffer.for_agent(uninformed).next().is_none(),
            "a crew member who knows nothing has nothing to report"
        );
    }

    /// The ReportIncident loop from a playtest: Miner Sato, 0.36 sure of a
    /// casualty, told the same listener every ~3.5s for five minutes, because
    /// hearsay at 0.36 × 0.6 never reached `ALREADY_KNOWS`. Once told, the
    /// listener must stop being offered.
    #[test]
    fn a_vague_witness_does_not_retell_the_same_listener() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<UtilityOpportunityBuffer>()
            .add_systems(Update, offer_reports);

        let victim = app.world_mut().spawn(Transform::default()).id();
        let witness = crew_at(&mut app, 1, 0.0);
        let listener = crew_at(&mut app, 2, 1.0);
        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(seen(victim, 0.36, 0.0));
        // What one delivery leaves behind: the witness's certainty as hearsay.
        app.world_mut()
            .get_mut::<NpcMemory>(listener)
            .unwrap()
            .remember(MemoryFact {
                modality: Modality::Told,
                source: Some(witness),
                confidence: 0.36 * HEARSAY_RETENTION,
                ..seen(victim, 0.36, 0.0)
            });
        app.update();

        assert!(
            app.world()
                .resource::<UtilityOpportunityBuffer>()
                .for_agent(witness)
                .next()
                .is_none(),
            "a listener already told everything this witness knows is not told again"
        );
        assert!(
            would_learn(None, 0.36),
            "someone who knows nothing still is"
        );
    }

    /// A half-glimpsed thing is not worth abandoning a post for. Without this
    /// floor, the faintest trace of a memory would send someone across the
    /// station to report a maybe.
    #[test]
    fn a_barely_perceived_thing_is_not_worth_reporting() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<UtilityOpportunityBuffer>()
            .add_systems(Update, offer_reports);

        let victim = app.world_mut().spawn(Transform::default()).id();
        let unsure = crew_at(&mut app, 1, 0.0);
        let confident = crew_at(&mut app, 2, 1.0);
        crew_at(&mut app, 3, 2.0);

        app.world_mut()
            .get_mut::<NpcMemory>(unsure)
            .unwrap()
            .remember(seen(victim, WORTH_REPORTING - 0.1, 0.0));
        app.world_mut()
            .get_mut::<NpcMemory>(confident)
            .unwrap()
            .remember(seen(victim, WORTH_REPORTING + 0.1, 0.0));
        app.update();

        let buffer = app.world().resource::<UtilityOpportunityBuffer>();
        // Positive control: the same setup just above the floor does offer,
        // so the negative below cannot pass because offers are broken.
        assert!(
            buffer.for_agent(confident).next().is_some(),
            "a witness just above the floor must still be offered a report"
        );
        assert!(
            buffer.for_agent(unsure).next().is_none(),
            "a barely perceived thing must not send someone across the station"
        );
    }

    /// A report offer must never outrank treating the casualty itself.
    #[test]
    fn a_report_is_important_but_never_an_emergency() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<UtilityOpportunityBuffer>()
            .add_systems(Update, offer_reports);

        let victim = app.world_mut().spawn(Transform::default()).id();
        let witness = crew_at(&mut app, 1, 0.0);
        crew_at(&mut app, 2, 1.0);
        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        app.update();

        let bucket = app
            .world()
            .resource::<UtilityOpportunityBuffer>()
            .for_agent(witness)
            .next()
            .expect("the witness must have been offered a report")
            .bucket;
        assert_eq!(
            bucket,
            UtilityBucket::Important,
            "raising the alarm must lose to actually treating the patient"
        );
    }

    fn offer_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<UtilityOpportunityBuffer>()
            .init_resource::<JobBoard>()
            .add_systems(Update, offer_reports);
        app
    }

    /// An open Medical response about `victim`, takeable by `medic_capability`.
    fn respond_ticket(app: &mut App, victim: Entity) -> super::super::jobs::JobCapability {
        use super::super::jobs::{JobCapability, JobDomain, JobTicket, JobTicketId};
        let capability = JobCapability::new("medical.respond");
        app.world_mut()
            .resource_mut::<JobBoard>()
            .publish(JobTicket {
                id: JobTicketId(1),
                domain: JobDomain::Medical,
                kind: "medical.respond.1".into(),
                target: ActionTarget::Entity(victim),
                subject: Some(victim),
                reservation: ReservationKey("medical.respond.1".into()),
                reservation_capacity: 1,
                bucket: UtilityBucket::Emergency,
                urgency: Normalized::ONE,
                required_capability: capability.clone(),
                created_at: 0.0,
                deadline: None,
                risk: Normalized::ZERO,
                perform_seconds: 1.0,
                state: JobTicketState::Available,
            })
            .unwrap();
        capability
    }

    fn offered_report(app: &App, reporter: Entity) -> Option<UtilityOpportunity> {
        app.world()
            .resource::<UtilityOpportunityBuffer>()
            .for_agent(reporter)
            .find(|offer| offer.action == UtilityActionId::ReportIncident)
            .cloned()
    }

    fn told(subject: Entity, confidence: f32, at: f32) -> MemoryFact {
        MemoryFact {
            modality: Modality::Told,
            ..seen(subject, confidence, at)
        }
    }

    /// The alarm goes to someone who can answer it before a closer bystander.
    #[test]
    fn a_responder_is_told_before_a_closer_bystander() {
        use super::super::jobs::{JobDomain, NarrativeTier};
        let mut app = offer_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        let capability = respond_ticket(&mut app, victim);
        let witness = crew_at(&mut app, 1, 0.0);
        crew_at(&mut app, 2, 1.0);
        let medic = crew_at(&mut app, 3, 8.0);
        app.world_mut().entity_mut(medic).insert(NpcJobProfile::new(
            JobDomain::Medical,
            NarrativeTier::Support,
            [capability],
        ));
        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(told(victim, 1.0, 0.0));
        app.update();

        let offer = offered_report(&app, witness).expect("the witness should report");
        assert_eq!(
            offer.reservation,
            Some(ReservationKey(format!(
                "report.listener.{:016x}",
                medic.to_bits()
            ))),
            "the medic, not the nearer bystander, is the one worth walking to"
        );
        assert_eq!(offer.bucket, UtilityBucket::Important);
    }

    /// From a live run: hearsay passed bystander to bystander pulled a Cargo
    /// clerk off a 0.94 job. Retelling to someone who cannot act is still worth
    /// doing, but only instead of idling.
    #[test]
    fn hearsay_to_a_bystander_does_not_outrank_work() {
        let mut app = offer_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        respond_ticket(&mut app, victim);
        let witness = crew_at(&mut app, 1, 0.0);
        crew_at(&mut app, 2, 1.0);
        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(told(victim, 1.0, 0.0));
        app.update();

        let offer = offered_report(&app, witness).expect("hearsay is still passed on");
        assert_eq!(offer.bucket, UtilityBucket::Routine);
    }

    /// A first-hand witness still raises the alarm urgently, to anyone: that
    /// is how a casualty nobody has recorded reaches the books at all.
    #[test]
    fn a_first_hand_witness_still_raises_the_alarm_to_a_bystander() {
        let mut app = offer_app();
        let victim = app.world_mut().spawn(Transform::default()).id();
        respond_ticket(&mut app, victim);
        let witness = crew_at(&mut app, 1, 0.0);
        crew_at(&mut app, 2, 1.0);
        app.world_mut()
            .get_mut::<NpcMemory>(witness)
            .unwrap()
            .remember(seen(victim, 1.0, 0.0));
        app.update();

        let offer = offered_report(&app, witness).expect("the eyewitness reports");
        assert_eq!(offer.bucket, UtilityBucket::Important);
    }

    /// Only urgent knowledge is worth crossing a room for. In particular
    /// `SuspiciousHandling` is excluded, so an ordinary worker's half-glimpse
    /// never becomes a station-wide accusation.
    #[test]
    fn only_urgent_kinds_are_worth_reporting() {
        assert!(worth_reporting(StimulusKind::Casualty));
        assert!(worth_reporting(StimulusKind::Hazard));
        assert!(worth_reporting(StimulusKind::CallForHelp));
        assert!(!worth_reporting(StimulusKind::SuspiciousHandling));
        assert!(!worth_reporting(StimulusKind::Food));
    }
}
