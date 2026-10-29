//! Security as a utility department: patrol, dispatch, evidence, and the
//! investigator role that `interviews.rs` has been publishing work for.
//!
//! **This is not `src/security_case`.** That module is the player-facing case
//! system — Security holding *the player's* batch, with a conversation UI,
//! replicated messages, and appeal actions. This adapter is the NPC-side
//! department: who staffs Security, what routine work they do, and who is
//! qualified to canvass witnesses. The two share a subject and nothing else,
//! and folding them together would put a replicated player conversation on the
//! same path as authority-only witness knowledge.
//!
//! Security's routine work is deliberately thin. A department whose job is
//! *noticing* should spend most of its time available rather than occupied:
//! patrol and dispatch exist so officers are somewhere plausible and moving,
//! and so that an interview ticket has someone free to claim it. Making the
//! routine dense would starve the thing the department exists for.

use bevy::prelude::*;
use chem_sim::{Category, Solution, Units};
use rand::prelude::*;

use super::department::{control_for_resident, DepartmentRoster};
use super::jobs::{take_completed_standing_posts, StandingPostCooldowns, UtilitySpots};
use super::security_asks::{SecurityAsks, SecurityFinds, KIT_CHECK_SECONDS, KIT_DRAW};
use super::supply::DepartmentSupplies;
use super::{
    stable_text_key, ActionResult, ActionTarget, DepartmentProblemCandidate,
    DepartmentProblemDirector, DepartmentProblemPolicy, IncidentCreated, IncidentKind,
    IncidentLedger, JobBoard, JobCapability, JobDomain, JobTicket, JobTicketId, JobTicketState,
    Normalized, ProblemPermitDecision, ReservationKey, UtilityActionId, UtilityActionResolved,
    UtilityBucket,
};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::containers::{Container, Stored};
use crate::crew::{CrewMember, CrewRoute, StationResident};
use crate::orders::Department;
use crate::radio::{RadioChannel, RadioEntry, RadioLog};

pub const SECURITY_SUPPORT: [&str; 2] = crate::crew::fluff::SECURITY_SUPPORT_NAMES;
const SECURITY_CORE: [&str; 2] = [crate::social::REYES, "Warden Bex"];

const PATROL_CAPABILITY: &str = "security.patrol";
const DISPATCH_CAPABILITY: &str = "security.dispatch";
const EVIDENCE_CAPABILITY: &str = "security.evidence";

/// Every Security worker can interview. Investigation is the department's
/// defining act, not a specialisation within it — a station where only one
/// officer could ask questions would stall whenever that officer was busy.
const SECURITY_CAPABILITIES: [&str; 5] = [
    PATROL_CAPABILITY,
    DISPATCH_CAPABILITY,
    EVIDENCE_CAPABILITY,
    super::interviews::INTERVIEW_CAPABILITY,
    super::aid::assessment_capability(JobDomain::Security),
];

pub(super) const SECURITY_ROSTER: DepartmentRoster = DepartmentRoster {
    domain: JobDomain::Security,
    core: &SECURITY_CORE,
    expected_core: 2,
    support: &SECURITY_SUPPORT,
    expected_support: 2,
    capabilities: &SECURITY_CAPABILITIES,
};

const DISPATCH_SPOT: &str = "security.dispatch";
const DESK_SPOT: &str = "security.desk";
const EVIDENCE_SPOT: &str = "security.evidence";
const KIT_SPOT: &str = "security.kit_check";

/// The authored spots this department reserves, released on shift reset.
const SECURITY_SPOTS: [&str; 5] = [
    DISPATCH_SPOT,
    DESK_SPOT,
    EVIDENCE_SPOT,
    KIT_SPOT,
    "security.interview.room",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SecurityJobKind {
    /// Staffing the dispatch console at the public checkpoint.
    ManDispatch,
    /// Working the officer desk bank: paperwork, log review.
    WorkDesk,
    /// Auditing the evidence locker in the secure back room.
    AuditEvidence,
    /// Checking the restraint kit at the equipment locker: what uses Security's
    /// store up between pursuits (`security_asks::KIT_DRAW`), and where its
    /// officers do daft things with it.
    CheckKit,
}

impl SecurityJobKind {
    fn id(self) -> &'static str {
        match self {
            Self::ManDispatch => "security.dispatch",
            Self::WorkDesk => "security.desk",
            Self::AuditEvidence => "security.evidence",
            Self::CheckKit => "security.kit_check",
        }
    }

    fn spot(self) -> &'static str {
        match self {
            Self::ManDispatch => DISPATCH_SPOT,
            Self::WorkDesk => DESK_SPOT,
            Self::CheckKit => KIT_SPOT,
            Self::AuditEvidence => EVIDENCE_SPOT,
        }
    }

    fn capability(self) -> &'static str {
        match self {
            Self::ManDispatch => DISPATCH_CAPABILITY,
            Self::WorkDesk | Self::CheckKit => PATROL_CAPABILITY,
            Self::AuditEvidence => EVIDENCE_CAPABILITY,
        }
    }

    /// All routine, all modest. Nothing here should ever outrank answering a
    /// question about an incident.
    fn urgency(self) -> f32 {
        match self {
            Self::ManDispatch => 0.45,
            Self::WorkDesk | Self::CheckKit => 0.3,
            Self::AuditEvidence => 0.35,
        }
    }

    fn seconds(self) -> f32 {
        match self {
            Self::ManDispatch => 12.0,
            Self::WorkDesk => 8.0,
            Self::AuditEvidence => 10.0,
            Self::CheckKit => 6.0,
        }
    }

    /// Only the kit can go wrong: see [`work_security_posts`].
    fn risk(self) -> Normalized {
        match self {
            Self::CheckKit => Normalized::new(KIT_CHECK_RISK).expect("normalized"),
            _ => Normalized::ZERO,
        }
    }
}

const SECURITY_JOBS: [SecurityJobKind; 4] = [
    SecurityJobKind::ManDispatch,
    SecurityJobKind::WorkDesk,
    SecurityJobKind::AuditEvidence,
    SecurityJobKind::CheckKit,
];

/// Authored chance a kit check goes wrong, before the director's own gates.
/// ponytail: the Security accident numbers below are first guesses; tune them
/// from a playtest log.
const KIT_CHECK_RISK: f32 = 0.12;
const SECURITY_PROBLEM_POLICY: DepartmentProblemPolicy = DepartmentProblemPolicy {
    domain: JobDomain::Security,
    opening_grace: 120.0,
    domain_cooldown: 240.0,
    actor_cooldown: 480.0,
    unresolved_cap: 1,
    window_cap: 2,
};
const KIT_TASTE_TEST: &str = "security.kit.taste_test";
const BATON_SLIP: &str = "security.kit.baton_slip";
/// What an officer swallows checking the kit is "still good".
const TASTE_UNITS: i32 = 3;
/// Chance an evidence audit ends with a taste of the evidence, and how much.
const EVIDENCE_SAMPLE_CHANCE: f32 = 0.04;
const EVIDENCE_SAMPLE_UNITS: i32 = 8;
/// Chance a finished patrol turns something up.
const PATROL_FIND_CHANCE: f32 = 0.04;

/// When the next kit check may go on the board. Host only.
#[derive(Resource, Default)]
struct KitCheck {
    next_at: f32,
}

const PATROL_KIND: &str = "security.station_patrol";

#[derive(Resource, Default)]
struct SecurityPatrol {
    cursor: usize,
    ready_at: f32,
}

fn patrol_ticket_id() -> JobTicketId {
    JobTicketId(stable_text_key(PATROL_KIND))
}

fn publish_patrol(
    time: Res<Time>,
    posts: Option<Res<crate::crew::CrewPosts>>,
    nav: Option<Res<crate::nav::NavGraph>>,
    patrol: Res<SecurityPatrol>,
    workers: Query<(&Transform, &super::NpcJobProfile), With<super::UtilityAgent>>,
    mut board: ResMut<JobBoard>,
) {
    let (Some(posts), Some(nav)) = (posts, nav) else {
        return;
    };
    if time.elapsed_secs() < patrol.ready_at || board.ticket(patrol_ticket_id()).is_some() {
        return;
    }
    let mut points: Vec<_> = posts
        .visit_points()
        .filter(|point| {
            workers.iter().any(|(at, profile)| {
                profile.primary == JobDomain::Security && nav.path(at.translation, *point).is_some()
            })
        })
        .collect();
    points.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then(a.z.total_cmp(&b.z))
            .then(a.y.total_cmp(&b.y))
    });
    points.dedup();
    if points.is_empty() {
        return;
    }
    let _ = board.publish(JobTicket {
        id: patrol_ticket_id(),
        domain: JobDomain::Security,
        kind: PATROL_KIND.into(),
        target: ActionTarget::Point(points[patrol.cursor % points.len()]),
        subject: None,
        reservation: ReservationKey(PATROL_KIND.into()),
        reservation_capacity: 1,
        bucket: UtilityBucket::Routine,
        urgency: Normalized::new(0.4).unwrap(),
        required_capability: JobCapability::new(PATROL_CAPABILITY),
        created_at: time.elapsed_secs(),
        deadline: None,
        risk: Normalized::ZERO,
        perform_seconds: 2.0,
        state: JobTicketState::Available,
    });
}

#[allow(clippy::too_many_arguments)]
fn apply_patrol_results(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    script: Option<Res<crate::threat::Authored<crate::security::SecurityScript>>>,
    mut finds: Option<ResMut<SecurityFinds>>,
    mut results: MessageReader<UtilityActionResolved>,
    mut patrol: ResMut<SecurityPatrol>,
    mut board: ResMut<JobBoard>,
) {
    let now = time.elapsed_secs();
    for result in results.read().filter(|result| {
        result.key.action == UtilityActionId::PerformJob
            && result.key.target_key == patrol_ticket_id().0
    }) {
        if result.result == ActionResult::Completed {
            if board
                .take_completed(patrol_ticket_id(), result.claim)
                .is_err()
            {
                continue;
            }
            // Now and then a patrol turns something up for the lab to
            // identify. The patrol is real; what it found is authored.
            if let (Some(db), Some(script), Some(finds)) =
                (db.as_deref(), script.as_deref(), finds.as_deref_mut())
            {
                let open = shift.as_deref().is_some_and(|shift| shift.accepting_orders);
                let mut rng = rand::rng();
                if open && finds.wants(now) && rng.random::<f32>() < PATROL_FIND_CHANCE {
                    if let Some(find) = script.finds.choose(&mut rng) {
                        let mut contents = Solution::unbounded();
                        for (key, units) in &find.parts {
                            if let Some(id) = db.reagents.id_of(key) {
                                let _ = contents.add(id, Units::whole(*units));
                            }
                        }
                        finds.offer(now, contents, format!("{} on patrol", find.what));
                    }
                }
            }
        } else if matches!(
            result.result,
            ActionResult::Unreachable | ActionResult::TimedOut | ActionResult::InvalidTarget
        ) {
            board.cancel(patrol_ticket_id());
        } else {
            continue;
        }
        patrol.cursor = patrol.cursor.wrapping_add(1);
        patrol.ready_at = time.elapsed_secs() + 10.0;
        if result.result == ActionResult::Completed {
            super::work_trace::applied(&mut commands, result);
        }
    }
}

fn security_ticket_id(kind: SecurityJobKind) -> JobTicketId {
    JobTicketId(stable_text_key(&format!("security.ticket.{}", kind.id())))
}

/// Publishes Security's standing routine work.
///
/// Unlike Engineering's asset-driven tickets, these are always available: the
/// checkpoint always wants staffing. They are republished whenever the board
/// is empty of them, which is what keeps an officer who finished an interview
/// from standing idle.
fn publish_security_tickets(
    time: Res<Time>,
    spots: Res<UtilitySpots>,
    cooldowns: Res<StandingPostCooldowns>,
    supplies: Option<Res<DepartmentSupplies>>,
    kit: Option<Res<KitCheck>>,
    mut board: ResMut<JobBoard>,
) {
    let now = time.elapsed_secs();
    for kind in SECURITY_JOBS {
        let id = security_ticket_id(kind);
        if board.ticket(id).is_some() {
            continue;
        }
        // An empty kit has nothing to check, and a checked one waits its turn.
        if kind == SecurityJobKind::CheckKit
            && (supplies
                .as_deref()
                .is_some_and(|supplies| supplies.level(Department::Security) < KIT_DRAW)
                || kit.as_deref().is_some_and(|kit| now < kit.next_at))
        {
            continue;
        }
        // After the `is_some` check deliberately, so
        // `security_publishes_its_routine_work_once_per_spot` keeps meaning
        // what it did: this gates *re*-advertising a worked post, not the
        // first publication.
        if !cooldowns.ready(id, now) {
            continue;
        }
        let Some(spot) = spots.get(kind.spot()) else {
            continue;
        };
        let _ = board.publish(JobTicket {
            id,
            domain: JobDomain::Security,
            kind: kind.id().into(),
            target: ActionTarget::Point(spot.at),
            // Routine station work at a known place: common knowledge, never
            // gated on whether the officer witnessed anything.
            subject: None,
            reservation: ReservationKey(format!("utility.spot.{}", kind.spot())),
            reservation_capacity: spot.capacity,
            bucket: UtilityBucket::Routine,
            urgency: Normalized::new(kind.urgency()).expect("Security urgency is normalized"),
            required_capability: JobCapability::new(kind.capability()),
            created_at: time.elapsed_secs(),
            deadline: None,
            risk: kind.risk(),
            perform_seconds: kind.seconds(),
            state: JobTicketState::Available,
        });
    }
}

/// Moves Security residents off the legacy ambient controller.
#[allow(clippy::type_complexity)]
fn activate_security_workers(
    mut commands: Commands,
    social: Option<Res<crate::social::SocialState>>,
    residents: Query<
        (
            Entity,
            &CrewMember,
            Option<&CrewRoute>,
            Option<&super::ControlOwner>,
        ),
        (
            With<crate::crew::Ambient>,
            Without<super::UtilityAgent>,
            Without<crate::crew::Errand>,
            Without<crate::combat::Pursuit>,
        ),
    >,
) {
    for (entity, member, route, owner) in &residents {
        // A resident mid-favor belongs to the social system until it releases
        // them; taking control here would strand that favor.
        if social.as_deref().is_some_and(|social| {
            social
                .active_favor
                .as_ref()
                .is_some_and(|favor| favor.owner == member.name)
        }) {
            continue;
        }
        let Some((control, profile)) =
            control_for_resident(&member.name, route, owner, SECURITY_ROSTER)
        else {
            continue;
        };
        commands
            .entity(entity)
            .insert((control, profile, StationResident));
    }
}

/// Releases a worked post so it can be staffed again.
///
/// See [`take_completed_standing_posts`] for why this had to exist: without it
/// a completed Security ticket stayed terminal on the board forever and the
/// department published its three posts exactly once per shift.
fn apply_security_post_results(
    mut commands: Commands,
    time: Res<Time>,
    mut results: MessageReader<UtilityActionResolved>,
    mut board: ResMut<JobBoard>,
    mut cooldowns: ResMut<StandingPostCooldowns>,
) {
    let completed: Vec<_> = results
        .read()
        .filter(|result| {
            result.key.action == UtilityActionId::PerformJob
                && result.result == ActionResult::Completed
                && SECURITY_JOBS
                    .iter()
                    .any(|kind| security_ticket_id(*kind).0 == result.key.target_key)
        })
        .map(|result| (JobTicketId(result.key.target_key), result.claim))
        .collect();
    let committed = take_completed_standing_posts(
        JobDomain::Security,
        &completed,
        &mut board,
        &mut cooldowns,
        time.elapsed_secs(),
    );
    for (id, claim) in committed {
        super::work_trace::applied(
            &mut commands,
            &UtilityActionResolved {
                agent: claim.agent,
                key: super::ActionKey {
                    action: UtilityActionId::PerformJob,
                    target_key: id.0,
                },
                claim,
                result: ActionResult::Completed,
            },
        );
    }
}

/// What can go wrong checking the kit. Both are an officer being daft with
/// the real kit in front of them: what they swallow is what Chemistry last
/// stocked, so pax is a funny story and sodium thiopental a Medical case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KitMishap {
    /// A taste, "to check it's still good".
    TasteTest,
    /// A baton dropped and caught with the face.
    BatonSlip,
}

/// Whether an officer helps themselves to this from the evidence locker.
fn tempting(db: &ChemDb, id: chem_sim::ReagentId) -> bool {
    let reagent = db.reagents.get(id);
    reagent.addictive > 0.0 || reagent.categories.contains(&Category::Illicit)
}

/// What a worked kit check or evidence audit does beyond the post itself.
///
/// A kit check draws Security's store and may go wrong under the director's
/// usual permit. An evidence audit may end with the officer sampling the
/// evidence: a real dose out of a real seized bottle, which is how Security
/// gets hooked and comes back to the counter as a customer
/// (`addiction::generate_addict_visits`).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn work_security_posts(
    mut commands: Commands,
    time: Res<Time>,
    stability: Res<crate::instability::StationStability>,
    db: Option<Res<ChemDb>>,
    (asks, mut supplies, mut kit): (
        Res<SecurityAsks>,
        Option<ResMut<DepartmentSupplies>>,
        ResMut<KitCheck>,
    ),
    (mut problems, mut incidents, mut created): (
        ResMut<DepartmentProblemDirector>,
        ResMut<IncidentLedger>,
        MessageWriter<IncidentCreated>,
    ),
    mut radio: Option<ResMut<RadioLog>>,
    mut results: MessageReader<UtilityActionResolved>,
    mut workers: Query<(&CrewMember, &Transform, &mut Body, &mut Bloodstream)>,
    lockers: Query<Entity, With<crate::security_case::CaseLocker>>,
    mut evidence: Query<
        (Entity, &mut Container, &Stored),
        (With<crate::security_case::CaseCustody>, Without<CrewMember>),
    >,
) {
    let Some(db) = db else {
        results.clear();
        return;
    };
    problems.ensure_policy(SECURITY_PROBLEM_POLICY);
    let now = time.elapsed_secs();
    let mut rng = rand::rng();
    let mut say = |line: String, speaker: &str, bad: bool| {
        if let Some(radio) = radio.as_deref_mut() {
            let entry = RadioEntry::new(RadioChannel::Security, line).speaker(speaker);
            radio.push(if bad { entry.negative() } else { entry });
        }
    };
    for result in results.read().filter(|result| {
        result.key.action == UtilityActionId::PerformJob && result.result == ActionResult::Completed
    }) {
        let agent = result.agent;
        if result.key.target_key == security_ticket_id(SecurityJobKind::CheckKit).0 {
            if let Some(supplies) = supplies.as_deref_mut() {
                let _ = supplies.draw(Department::Security, KIT_DRAW);
            }
            kit.next_at = now + KIT_CHECK_SECONDS;
            let Ok((member, at, mut body, mut blood)) = workers.get_mut(agent) else {
                continue;
            };
            let mishap = if rng.random::<f32>() < 0.6 {
                KitMishap::TasteTest
            } else {
                KitMishap::BatonSlip
            };
            let (problem, kind) = match mishap {
                KitMishap::TasteTest => (KIT_TASTE_TEST, IncidentKind::Poisoning),
                KitMishap::BatonSlip => (BATON_SLIP, IncidentKind::BruteInjury),
            };
            let ProblemPermitDecision::Permit(permit) = problems.request_permit(
                DepartmentProblemCandidate::new(
                    problem,
                    JobDomain::Security,
                    kind,
                    agent,
                    SecurityJobKind::CheckKit.risk(),
                    stable_text_key(&format!("{}:{problem}", member.name)),
                ),
                &stability,
                &incidents,
                now,
            ) else {
                continue;
            };
            let name = member.name.clone();
            let location = at.translation;
            match mishap {
                KitMishap::TasteTest => {
                    let mut dose = Solution::unbounded();
                    if let Some(id) = db.reagents.id_of(asks.kit()) {
                        let _ = dose.add(id, Units::whole(TASTE_UNITS));
                    }
                    let kit_name = db
                        .reagents
                        .id_of(asks.kit())
                        .map_or("the kit", |id| db.reagents.get(id).name.as_str());
                    let harmful = crate::chem_world::assess_exposure(
                        &dose,
                        chem_sim::Route::Ingested,
                        &body,
                        &blood,
                        &db,
                    )
                    .harmful;
                    let _ = blood
                        .0
                        .receive(&mut dose, chem_sim::Route::Ingested, &mut body.0, &db);
                    if !harmful {
                        say(
                            format!("{name} tasted the {kit_name} to check it was still good. Reports it is. Nobody else is to taste the kit."),
                            "Security Desk",
                            false,
                        );
                        problems.abort(permit);
                        continue;
                    }
                    let health = permit.stability().health();
                    let severity = Normalized::new(0.3 + (1.0 - health) * 0.3)
                        .expect("the clamped kit severity is normalized");
                    let Ok(id) = incidents.create(
                        IncidentKind::Poisoning,
                        JobDomain::Security,
                        agent,
                        None,
                        location,
                        severity,
                        now,
                    ) else {
                        problems.abort(permit);
                        continue;
                    };
                    let previously_collapsed = body.0.collapsed;
                    body.0.apply(chem_sim::Damage::of(
                        chem_sim::DamageKind::Toxin,
                        Units::whole(12 + ((1.0 - health) * 8.0).round() as i32),
                    ));
                    blood
                        .0
                        .reconcile_collapse(&mut body.0, previously_collapsed);
                    say(
                        format!("{name} tasted the {kit_name} to check it was still good. It was. Medical's been called."),
                        "Security Desk",
                        true,
                    );
                    problems.commit(permit);
                    created.write(IncidentCreated {
                        id,
                        kind: IncidentKind::Poisoning,
                        department: JobDomain::Security,
                        subject: agent,
                        location,
                        severity,
                    });
                }
                KitMishap::BatonSlip => {
                    // A real knock: Medical files it on its own if it is
                    // theirs (`crew::handle_crew_collapse`), and a bruise
                    // sends the officer to the lab instead.
                    let previously_collapsed = body.0.collapsed;
                    body.0.apply(chem_sim::Damage::of(
                        chem_sim::DamageKind::Brute,
                        Units::whole(rng.random_range(6..=12)),
                    ));
                    let concussed = rng.random::<f32>() < 0.35;
                    if concussed {
                        blood.0.concuss();
                    }
                    blood
                        .0
                        .reconcile_collapse(&mut body.0, previously_collapsed);
                    say(
                        format!("{name} dropped their baton and caught it with their face."),
                        "Security Desk",
                        concussed,
                    );
                    problems.commit(permit);
                }
            }
        } else if result.key.target_key == security_ticket_id(SecurityJobKind::AuditEvidence).0 {
            if rng.random::<f32>() >= EVIDENCE_SAMPLE_CHANCE {
                continue;
            }
            let Some(locker) = lockers.iter().next() else {
                continue;
            };
            let Some((bottle, mut container, _)) =
                evidence.iter_mut().find(|(_, container, stored)| {
                    stored.0 == locker
                        && container
                            .solution
                            .iter()
                            .any(|(id, amount)| amount.is_positive() && tempting(&db, id))
                })
            else {
                continue;
            };
            let Ok((_, _, mut body, mut blood)) = workers.get_mut(agent) else {
                continue;
            };
            let (mut dose, _) = container.mutate(&db, |solution| {
                solution.split(Units::whole(EVIDENCE_SAMPLE_UNITS))
            });
            let _ = blood
                .0
                .receive(&mut dose, chem_sim::Route::Ingested, &mut body.0, &db);
            if !container.solution.total_volume().is_positive() {
                commands.entity(bottle).despawn();
            }
            // Noticed now and then, never explained.
            if rng.random::<f32>() < 0.35 {
                say(
                    "Someone's been at the evidence locker again. It's lighter than I left it."
                        .into(),
                    "Warden Bex",
                    false,
                );
            }
        }
    }
}

fn reset_security_work(
    mut board: ResMut<JobBoard>,
    mut cooldowns: ResMut<StandingPostCooldowns>,
    mut reservations: ResMut<super::ReservationBook>,
    mut patrol: ResMut<SecurityPatrol>,
    mut kit: ResMut<KitCheck>,
) {
    *patrol = SecurityPatrol::default();
    *kit = KitCheck::default();
    reservations.release_key(&ReservationKey(PATROL_KIND.into()));
    cooldowns.clear();
    SECURITY_ROSTER
        .validate()
        .expect("the Security utility roster must be valid");
    board.remove_domain(JobDomain::Security);
    for spot in SECURITY_SPOTS {
        reservations.release_key(&ReservationKey(format!("utility.spot.{spot}")));
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<SecurityPatrol>()
        .init_resource::<KitCheck>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            reset_security_work
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            PreUpdate,
            activate_security_workers
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (publish_security_tickets, publish_patrol)
                .in_set(super::UtilityAiSet::BuildContext)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (
                apply_security_post_results,
                apply_patrol_results,
                work_security_posts,
            )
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

    #[test]
    fn resident_patrol_cycles_reachable_landmarks_with_one_claim_and_a_cooldown() {
        let mut app = App::new();
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: -10.0,
                max_x: 10.0,
                min_z: -5.0,
                max_z: 5.0,
            },
            Some("Hall".into()),
        );
        let nav = crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS);
        let mut posts = crate::crew::CrewPosts::default();
        for x in [-4.0, 4.0] {
            posts.add_visit(Vec3::new(x, crate::crew::BODY_OFFSET, 0.0), Quat::IDENTITY);
        }
        app.insert_resource(posts)
            .insert_resource(nav)
            .init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<SecurityPatrol>()
            .add_message::<UtilityActionResolved>()
            .add_systems(Update, (apply_patrol_results, publish_patrol).chain());
        let worker = app
            .world_mut()
            .spawn((
                super::super::UtilityAgent::new(1, 0),
                super::super::NpcJobProfile::new(
                    JobDomain::Security,
                    super::super::NarrativeTier::Support,
                    [JobCapability::new(PATROL_CAPABILITY)],
                ),
                Transform::from_xyz(0.0, crate::crew::BODY_OFFSET, 0.0),
            ))
            .id();
        app.update();
        let id = patrol_ticket_id();
        let first = app.world().resource::<JobBoard>().ticket(id).unwrap();
        assert_eq!(first.reservation_capacity, 1);
        assert_eq!(first.perform_seconds, 2.0);
        assert_eq!(
            first.target,
            ActionTarget::Point(Vec3::new(-4.0, crate::crew::BODY_OFFSET, 0.0))
        );
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        {
            let mut board = app.world_mut().resource_mut::<JobBoard>();
            board.claim(id, claim).unwrap();
            board.resolve(id, claim, ActionResult::Completed).unwrap();
        }
        app.world_mut().write_message(UtilityActionResolved {
            agent: worker,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();
        assert!(app.world().resource::<JobBoard>().ticket(id).is_none());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(9));
        app.update();
        assert!(app.world().resource::<JobBoard>().ticket(id).is_none());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(1));
        app.update();
        let next = app.world().resource::<JobBoard>().ticket(id).unwrap();
        assert_eq!(
            next.target,
            ActionTarget::Point(Vec3::new(4.0, crate::crew::BODY_OFFSET, 0.0))
        );
    }
    use crate::utility_ai::{jobs::NarrativeTier, ControlOwner};

    #[test]
    fn the_security_roster_is_valid_and_matches_the_authored_cast() {
        SECURITY_ROSTER.validate().unwrap();

        // The core pair must be the two Security names on the *authored*
        // customer roster, not a pair of string constants that drifted from
        // it. Engineering shipped a migration bug exactly this way.
        let roster = std::fs::read_to_string("assets/data/station.crew.ron")
            .expect("the authored crew roster is readable");
        for name in SECURITY_CORE {
            assert!(
                roster.contains(name),
                "{name} must exist on the authored crew roster"
            );
        }
        // Support workers must NOT be on it — that roster is the customer
        // list, and anyone added there starts phoning the lab for chemistry.
        for name in SECURITY_SUPPORT {
            assert!(
                !roster.contains(name),
                "{name} is support and must stay off the customer roster"
            );
        }
    }

    #[test]
    fn every_security_worker_can_interview() {
        // The investigator role is what `interviews.rs` publishes tickets for.
        // If no Security profile carried this capability those tickets would
        // sit unclaimable forever, and every canvass would silently stall.
        for name in SECURITY_CORE.iter().chain(SECURITY_SUPPORT.iter()) {
            let profile = SECURITY_ROSTER
                .profile_for(name)
                .expect("a roster member has a profile");
            assert!(
                profile.can_do(&JobCapability::new(
                    crate::utility_ai::interviews::INTERVIEW_CAPABILITY
                )),
                "{name} must be able to canvass witnesses"
            );
            assert!(profile.works_in(JobDomain::Security));
        }
    }

    #[test]
    fn core_and_support_differ_only_in_narrative_tier() {
        let core = SECURITY_ROSTER.profile_for(SECURITY_CORE[0]).unwrap();
        let support = SECURITY_ROSTER.profile_for(SECURITY_SUPPORT[0]).unwrap();
        assert_eq!(core.narrative_tier, NarrativeTier::Core);
        assert_eq!(support.narrative_tier, NarrativeTier::Support);
        // Content eligibility differs; simulation does not. A support officer
        // interviews exactly as well as a core one.
        assert_eq!(core.capabilities, support.capabilities);
        assert!(SECURITY_ROSTER.profile_for("Dr. Vance").is_none());
    }

    #[test]
    fn routine_security_work_never_outranks_an_interview() {
        // Interviews are published at `Important`; routine work must stay
        // below it, or an officer would tidy the evidence locker while a
        // witness waited to be asked what they saw.
        for kind in SECURITY_JOBS {
            assert!(
                kind.urgency() < 0.55,
                "{} must not compete with an interview",
                kind.id()
            );
        }
    }

    #[test]
    fn security_publishes_its_routine_work_once_per_spot() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<StandingPostCooldowns>()
            .add_systems(Update, publish_security_tickets);
        for kind in SECURITY_JOBS {
            app.world_mut()
                .resource_mut::<UtilitySpots>()
                .insert(kind.spot(), Vec3::ZERO, 1);
        }

        app.update();
        app.update();

        let board = app.world().resource::<JobBoard>();
        assert_eq!(
            board
                .iter()
                .filter(|t| t.domain == JobDomain::Security)
                .count(),
            SECURITY_JOBS.len(),
            "a second frame must not republish work already on the board"
        );
        assert!(
            board.iter().all(|ticket| ticket.subject.is_none()),
            "routine station work is common knowledge and must never be memory-gated"
        );
    }

    /// A worked post must go back on the board.
    ///
    /// Security had no `apply_*_job_results` system at all, so a completed
    /// ticket stayed `Completed(owner)` forever, the publisher's
    /// `board.ticket(id).is_some()` guard stayed true, and the department
    /// advertised its three posts exactly once per shift. Live, that was
    /// `Security 3/0` in all twenty-five snapshots of a 500-second run:
    /// available work that no officer ever claimed twice.
    ///
    /// Falsifies the results system: drop `apply_security_post_results` from
    /// the schedule and the ticket never returns.
    #[test]
    fn security_republishes_a_post_after_it_is_worked() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<StandingPostCooldowns>()
            .add_message::<UtilityActionResolved>()
            .add_systems(
                Update,
                (apply_security_post_results, publish_security_tickets).chain(),
            );
        for kind in SECURITY_JOBS {
            app.world_mut()
                .resource_mut::<UtilitySpots>()
                .insert(kind.spot(), Vec3::ZERO, 1);
        }
        app.update();

        // Work one post through to completion, exactly as the lifecycle does.
        let worker = app.world_mut().spawn_empty().id();
        let id = security_ticket_id(SecurityJobKind::ManDispatch);
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        {
            let mut board = app.world_mut().resource_mut::<JobBoard>();
            board.claim(id, claim).expect("the post is available");
            board
                .resolve(id, claim, ActionResult::Completed)
                .expect("the claim is ours");
        }
        app.world_mut().write_message(UtilityActionResolved {
            agent: worker,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });

        // Step in small frames past the cooldown rather than jumping it: a
        // single large advance can sail over the window under test.
        let mut back = false;
        for _ in 0..200 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            if app
                .world()
                .resource::<JobBoard>()
                .ticket(id)
                .is_some_and(|ticket| ticket.state == JobTicketState::Available)
            {
                back = true;
                break;
            }
        }
        assert!(
            back,
            "a completed Security post was never taken off the board, so it \
             could never be advertised again"
        );
    }

    /// The post must not be re-advertised the instant it is vacated.
    ///
    /// Without a cooldown the console reappears on the board the same frame the
    /// officer steps away from it, and the officer standing on it re-claims it
    /// immediately — legal, but it reads as a stuck loop and means an officer
    /// never walks anywhere. A department whose job is noticing has to move
    /// through rooms to notice anything.
    ///
    /// Falsifies the cooldown: remove the `cooldowns.ready` gate and the ticket
    /// is back on the very next frame.
    #[test]
    fn a_worked_security_post_is_not_immediately_re_advertised() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<StandingPostCooldowns>()
            .add_message::<UtilityActionResolved>()
            .add_systems(
                Update,
                (apply_security_post_results, publish_security_tickets).chain(),
            );
        for kind in SECURITY_JOBS {
            app.world_mut()
                .resource_mut::<UtilitySpots>()
                .insert(kind.spot(), Vec3::ZERO, 1);
        }
        app.update();

        let worker = app.world_mut().spawn_empty().id();
        let id = security_ticket_id(SecurityJobKind::ManDispatch);
        let claim = super::super::ReservationOwner {
            agent: worker,
            action_instance: 1,
        };
        {
            let mut board = app.world_mut().resource_mut::<JobBoard>();
            board.claim(id, claim).unwrap();
            board.resolve(id, claim, ActionResult::Completed).unwrap();
        }
        app.world_mut().write_message(UtilityActionResolved {
            agent: worker,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });

        // Just past the take, well inside the cooldown window.
        for _ in 0..10 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            assert!(
                app.world().resource::<JobBoard>().ticket(id).is_none(),
                "the vacated post was advertised again inside its cooldown, so \
                 the officer standing on it can simply retake it"
            );
        }
    }

    /// The join between this adapter and `interviews.rs`, end to end.
    ///
    /// Before Security existed, `interviews.rs` published `JobDomain::Security`
    /// tickets that *nobody on the station was qualified to claim* — every
    /// canvass would have stalled silently on frame one. This is the test that
    /// proves the department closes that loop, so it runs both modules'
    /// real systems rather than asserting on capability strings.
    #[test]
    fn a_security_officer_can_actually_claim_an_interview_ticket() {
        use crate::utility_ai::{IncidentKind, IncidentLedger, UtilityAgent, UtilityControlBundle};

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<IncidentLedger>()
            .init_resource::<crate::utility_ai::interviews::InvestigationLedger>()
            .add_systems(
                Update,
                (
                    crate::utility_ai::interviews::open_investigations,
                    crate::utility_ai::interviews::publish_interview_tickets,
                )
                    .chain(),
            );

        let culprit = app.world_mut().spawn(Transform::default()).id();
        let officer = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: SECURITY_CORE[0].into(),
                    role: "Security".into(),
                },
                Transform::default(),
                UtilityControlBundle::new(UtilityAgent::new(1, 0)),
                SECURITY_ROSTER
                    .profile_for(SECURITY_CORE[0])
                    .expect("an officer has a profile"),
            ))
            .id();

        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Tampering,
                JobDomain::Botany,
                culprit,
                None,
                Vec3::ZERO,
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .expect("the ledger has room");
        app.update();

        let profile = app
            .world()
            .get::<crate::utility_ai::NpcJobProfile>(officer)
            .expect("the officer carries a job profile");
        let board = app.world().resource::<JobBoard>();
        let claimable: Vec<_> = board.available_for(profile).collect();
        assert_eq!(
            claimable.len(),
            1,
            "the officer must be able to claim the interview the investigation published"
        );
        assert_eq!(claimable[0].domain, JobDomain::Security);
        assert_eq!(
            claimable[0].bucket,
            UtilityBucket::Important,
            "an interview outranks routine Security work"
        );
        // Qualified is not enough. A live officer carries an `NpcMemory` and is
        // perception-gated; this officer has none, so it never is. That is how
        // this test passed while every real officer refused the interview as
        // `Unaware` for a whole session. Ask as an officer who saw nothing.
        assert!(
            super::super::perception::may_respond_to(
                Some(&super::super::perception::NpcMemory::default()),
                claimable[0].subject,
                0.0,
            ),
            "an officer who witnessed nothing must still be able to take the case's interview"
        );
    }

    #[test]
    fn migration_respects_a_competing_controller() {
        let route = CrewRoute::standing();
        assert!(
            control_for_resident(SECURITY_CORE[0], Some(&route), None, SECURITY_ROSTER).is_some(),
            "an ambient officer migrates"
        );
        assert!(
            control_for_resident(
                SECURITY_CORE[0],
                Some(&route),
                Some(&ControlOwner::MedicalTransport),
                SECURITY_ROSTER,
            )
            .is_none(),
            "an officer being carried to Medical must not be seized by Security"
        );
    }
}
