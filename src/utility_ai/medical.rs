//! Medical response built from real incident subjects and shared job tickets.
//!
//! The first slice deliberately keeps diagnosis simple: a responder reaches
//! the casualty, reserves a real bed, escorts the same entity to Medical, and
//! provides bounded standard burn care. More complex cases can branch into a
//! linked Chemistry request without changing custody or target identity.

use std::collections::HashMap;

use bevy::prelude::*;

use super::department::{control_for_resident, DepartmentRoster};
use super::jobs::{
    JobBoard, JobCapability, JobDomain, JobTicket, JobTicketId, JobTicketState, UtilitySpots,
};
use super::{
    interrupt_utility_action, stable_text_key, try_handoff, ActionResult, ActionTarget,
    ConsequenceFailure, ControlOwner, CurrentAction, IncidentCreated, IncidentKind, IncidentLedger,
    IncidentResolved, LocomotionOwner, Normalized, NpcActivity, NpcPosture, ReservationBook,
    ReservationKey, ReservationOwner, SuspendedUtilityControl, UtilityActionId,
    UtilityActionResolved, UtilityAgent, UtilityBucket, UtilityControlBundle,
};
use crate::crew::{
    recall_resident_for_order, send_on_errand_with_reach, Ambient, AvailableResidents, CrewMember,
    CrewRoute, Errand, ErrandGoal, ErrandOutcome, ErrandResolved, StationResident,
};
use crate::interaction::Interactable;
use crate::order_intake::{
    AcceptedOrder, AwaitingConversation, Intake, PendingOrder, RequestContext, RequestSource,
};
use crate::orders::{
    abandon_carried_fulfillment, CarryingFulfillment, CounterOrder, CrisisOrder, DevelopmentOrder,
    FulfillmentApplicationResult, FulfillmentApplied, HostileOrder, IllicitOrder, Order, OrderUse,
};
use chem_sim::{Route, Units};

const MEDICAL_CORE: [&str; 2] = ["Dr. Vance", crate::social::OKONKWO];
const MEDICAL_SUPPORT: [&str; 2] = crate::crew::fluff::MEDICAL_SUPPORT_NAMES;
const MEDICAL_RESPONSE_CAPABILITY: &str = "medical.response";
const MEDICAL_REQUEST_CAPABILITY: &str = "medical.request_treatment";
/// Administering a dose from the shelf. Medical's own skill, deliberately not
/// shared with the Cargo coworkers who may run a counter request: fetching a
/// batch from Chemistry is an errand, dosing a patient is not.
const MEDICAL_STOCK_CAPABILITY: &str = "medical.treat_from_stock";
const MEDICAL_CAPABILITIES: [&str; 4] = [
    MEDICAL_RESPONSE_CAPABILITY,
    MEDICAL_REQUEST_CAPABILITY,
    MEDICAL_STOCK_CAPABILITY,
    super::aid::assessment_capability(JobDomain::Medical),
];
pub(super) const MEDICAL_ROSTER: DepartmentRoster = DepartmentRoster {
    domain: JobDomain::Medical,
    core: &MEDICAL_CORE,
    expected_core: 2,
    support: &MEDICAL_SUPPORT,
    expected_support: 2,
    capabilities: &MEDICAL_CAPABILITIES,
};
const MEDICAL_BEDS: [&str; 2] = ["medical.bed.1", "medical.bed.2"];
const RESPONSE_SECONDS: f32 = 2.0;
const ASSESSMENT_SECONDS: f32 = 12.0;
const TREATMENT_REQUEST_RETRY_SECONDS: f32 = 5.0;
/// How long a treatment request waits after the medic who walked it over could
/// not hand it to the counter (queue full, or the handoff failed).
///
/// Reopening the ticket at once sent the next medic on the same walk into the
/// same full queue: four medics in 25 s in one live run, none of them useful.
const COUNTER_BUSY_RETRY_SECONDS: f32 = 10.0;
const TREATMENT_OBSERVATION_SECONDS: f32 = 45.0;
const TREATMENT_ORDER_AMOUNT: i32 = 10;
const TREATMENT_DOSE: i32 = 5;
const MAX_TREATMENT_ATTEMPTS: u8 = 3;
const STOCK_TREATMENT_SECONDS: f32 = 2.5;
const TRANSPORT_REACH: f32 = 0.3;
const TRANSPORT_INSTANCE_PREFIX: u64 = 0x4d45_4400_0000_0000;

/// How often a body still lying unattended re-announces itself, in seconds.
///
/// A collapse is not a one-frame event. The body stays on the floor, so anyone
/// who walks in afterwards can plainly see it — but the casualty stimulus was
/// emitted exactly once, at the instant the case opened, which made "was
/// somebody standing here on that precise tick" the entire question. A
/// casualty in an empty corridor therefore stayed unknown even after the
/// corridor filled up.
const CASUALTY_REANNOUNCE_SECONDS: f32 = 3.0;

/// How long a casualty may lie unanswered before it stops being one witness's
/// private knowledge, in seconds.
///
/// Perception is meant to decide how *fast* help arrives, not whether it ever
/// does. Without a horizon the failures compound into a permanent one: nobody
/// witnesses the collapse, so the response ticket names a subject nobody knows
/// about, so no responder may claim it, so the patient is never treated, never
/// discharged, and the incident behind them never resolves — leaving their
/// department reading `Emergency` forever with nothing at the scene to find.
///
/// Long enough that a witness who saw it still gets to be the one who answers,
/// which is the behaviour the subject gate exists to produce.
const UNANSWERED_ALARM_SECONDS: f32 = 45.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MedicalCaseId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MedicalCaseStatus {
    AwaitingResponder,
    Transporting { responder: Entity, bed: String },
    Admitted { bed: String },
    NeedsTreatment,
    TreatmentRequested { requester: Entity },
    RecoveringFromTreatment { requester: Entity },
    Escalated,
    Resolved,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MedicalCase {
    pub id: MedicalCaseId,
    pub incident: super::IncidentId,
    /// Additional reports about the same embodied casualty. They remain part
    /// of one case and resolve with it, so a second damage kind cannot reopen a
    /// stale case after the patient has already recovered.
    related_incidents: Vec<super::IncidentId>,
    pub patient: Entity,
    pub kind: IncidentKind,
    pub severity: Normalized,
    pub opened_at: f32,
    pub response_ticket: JobTicketId,
    pub request_ticket: JobTicketId,
    pub status: MedicalCaseStatus,
    source_entity: Entity,
    bed_claim: Option<ReservationOwner>,
    next_request_at: f32,
    treatment_attempts: u8,
    treatment_observation_elapsed: f32,
    treatment_baseline_damage: Option<Units>,
}

#[derive(Resource, Default)]
pub struct MedicalCaseLedger {
    cases: HashMap<MedicalCaseId, MedicalCase>,
}

impl MedicalCaseLedger {
    pub fn get(&self, id: MedicalCaseId) -> Option<&MedicalCase> {
        self.cases.get(&id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &MedicalCase> {
        self.cases.values()
    }

    pub fn active(&self) -> impl Iterator<Item = &MedicalCase> {
        self.cases
            .values()
            .filter(|case| case.status != MedicalCaseStatus::Resolved)
    }

    /// Whether help for this casualty is already under way: a responder has
    /// claimed the response, or the case has moved past awaiting one. Used to
    /// stop crew walking around retelling an alarm that has been answered.
    pub fn attended(&self, patient: Entity, board: &JobBoard) -> bool {
        self.active().any(|case| {
            case.patient == patient
                && (case.status != MedicalCaseStatus::AwaitingResponder
                    || board
                        .ticket(case.response_ticket)
                        .is_some_and(|ticket| ticket.state != JobTicketState::Available))
        })
    }

    fn contains_incident(&self, incident: super::IncidentId) -> bool {
        self.cases
            .values()
            .any(|case| case.incident == incident || case.related_incidents.contains(&incident))
    }

    fn case_for_ticket(&self, ticket: JobTicketId) -> Option<MedicalCaseId> {
        self.cases
            .values()
            .find(|case| case.response_ticket == ticket)
            .map(|case| case.id)
    }

    fn case_for_request_ticket(&self, ticket: JobTicketId) -> Option<MedicalCaseId> {
        self.cases
            .values()
            .find(|case| case.request_ticket == ticket)
            .map(|case| case.id)
    }
}

fn medical_kind_priority(kind: IncidentKind) -> u8 {
    match kind {
        IncidentKind::Poisoning | IncidentKind::Suffocation => 3,
        IncidentKind::BruteInjury => 2,
        IncidentKind::HeadInjury => 1,
        IncidentKind::Burn => 1,
        _ => 0,
    }
}

fn resolve_case_incidents(
    case: &MedicalCase,
    incidents: &mut IncidentLedger,
    resolved: &mut MessageWriter<IncidentResolved>,
) {
    for id in std::iter::once(case.incident).chain(case.related_incidents.iter().copied()) {
        if incidents.resolve(id).is_ok() {
            resolved.write(IncidentResolved { id });
        }
    }
}

/// Marks a real crew body as owned by an active Medical case. It is also the
/// one-controller exemption that lets an incapacitated passenger remain under
/// Medical transport rather than being reclaimed by generic incapacity logic.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MedicalPatient {
    pub(super) case: MedicalCaseId,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransportedPatient {
    pub(super) responder: Entity,
}

#[derive(Component, Clone, Debug)]
pub(super) struct MedicalTransportTask {
    pub(super) case: MedicalCaseId,
    pub(super) patient: Entity,
    pub(super) bed: String,
    pub(super) bed_at: Vec3,
    pub(super) bed_claim: ReservationOwner,
}

#[derive(Component, Clone, Copy, Debug)]
struct InpatientCare {
    case: MedicalCaseId,
    elapsed: f32,
    bed_claim: ReservationOwner,
}

/// Stable authority-side identity carried through the order pipeline so a
/// delivery outcome can be matched to one Medical case without guessing from
/// the requester's role or the patient's current location.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
struct MedicalCaseSource(MedicalCaseId);

/// Marks the resident temporarily representing a case at Chemistry. The order
/// components own the visit itself; this marker only lets Medical detect an
/// expired or otherwise abandoned request and retry it deliberately.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
struct MedicalTreatmentRequester {
    case: MedicalCaseId,
}

/// One-frame bridge between generic action cleanup and recalling that exact
/// completed utility actor into the existing order queue.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
struct PendingMedicalRequestStart {
    case: MedicalCaseId,
    ticket: JobTicketId,
    claim: ReservationOwner,
}

pub(super) fn register(app: &mut App) {
    // `treat_from_stock` doses patients directly. Registering the message here
    // too (it is idempotent) keeps the plugin standing on its own.
    // Parse and validate `station.medical.ron` now, so a broken table stops the
    // game at startup instead of leaving a casualty with nothing to ask for.
    MedicalTreatments::authored();
    app.add_message::<crate::chem_world::ChemicalExposure>()
        .init_resource::<MedicalCaseLedger>()
        .add_systems(
            OnEnter(crate::AppState::Playing),
            reset_medical_response
                .in_set(super::UtilityResetSet)
                .run_if(crate::net::is_authority),
        )
        .add_systems(
            PreUpdate,
            activate_medical_response
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (
                open_cases_from_reports,
                start_pending_medical_requests,
                tick_inpatient_care,
                observe_treatment_fulfillments,
                recover_linked_treatments,
                repair_interrupted_medical_cases,
            )
                .chain()
                .in_set(super::UtilityAiSet::MaintainNeeds)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (
                open_cases_from_incidents,
                reannounce_unattended_casualties,
                publish_medical_response_jobs,
                publish_treatment_request_jobs,
            )
                .chain()
                .in_set(super::UtilityAiSet::BuildContext)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (follow_medical_transport, finish_medical_transport)
                .chain()
                .after(crate::crew::run_errands)
                .in_set(super::UtilityAiSet::Attach)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            (
                begin_medical_transport,
                capture_completed_treatment_request,
                treat_from_stock,
            )
                .chain()
                .after(super::resolve_reference_actions)
                .in_set(super::UtilityAiSet::Resolve)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

fn reset_medical_response(
    mut commands: Commands,
    mut cases: ResMut<MedicalCaseLedger>,
    mut board: ResMut<JobBoard>,
    mut reservations: ResMut<ReservationBook>,
    sources: Query<Entity, With<MedicalCaseSource>>,
    requesters: Query<Entity, With<MedicalTreatmentRequester>>,
    pending_starts: Query<Entity, With<PendingMedicalRequestStart>>,
) {
    MEDICAL_ROSTER
        .validate()
        .expect("the Medical utility roster must be valid");
    for entity in &sources {
        commands.entity(entity).despawn();
    }
    for entity in &requesters {
        commands
            .entity(entity)
            .remove::<MedicalTreatmentRequester>();
    }
    for entity in &pending_starts {
        commands
            .entity(entity)
            .remove::<PendingMedicalRequestStart>();
    }
    *cases = MedicalCaseLedger::default();
    board.remove_domain(JobDomain::Medical);
    for bed in MEDICAL_BEDS {
        reservations.release_key(&ReservationKey(format!("utility.spot.{bed}")));
    }
}

fn activate_medical_response(
    mut commands: Commands,
    social: Option<Res<crate::social::SocialState>>,
    residents: Query<
        (
            Entity,
            &CrewMember,
            Option<&CrewRoute>,
            Option<&ControlOwner>,
        ),
        (
            With<Ambient>,
            Without<UtilityAgent>,
            Without<crate::social::NpcCommitment>,
            Without<crate::crew::Errand>,
            Without<crate::combat::Pursuit>,
        ),
    >,
) {
    for (entity, member, route, owner) in &residents {
        if social.as_deref().is_some_and(|social| {
            social
                .active_favor
                .as_ref()
                .is_some_and(|favor| favor.owner == member.name)
        }) {
            continue;
        }
        let Some((control, profile)) =
            control_for_resident(&member.name, route, owner, MEDICAL_ROSTER)
        else {
            continue;
        };
        commands
            .entity(entity)
            .insert((control, profile, StationResident));
    }
}

fn medical_incident(kind: IncidentKind) -> bool {
    matches!(
        kind,
        IncidentKind::Burn
            | IncidentKind::BruteInjury
            | IncidentKind::Poisoning
            | IncidentKind::HeadInjury
            | IncidentKind::Suffocation
    )
}

/// How sure a reporter must still be, on arrival, for their report to open a
/// case.
///
/// Above `reports::WORTH_REPORTING` (0.35) on purpose: a witness may cross the
/// room to mention something they half-saw, and that is worth other crew
/// hearing, but it should not by itself commit Medical to a patient.
pub(crate) const CONFIDENT_ENOUGH_TO_FILE: f32 = 0.5;

/// Opens an incident from a witness who walked over and said so.
///
/// The explicit incident-report path. Every other route into the ledger is a
/// system that *already knew* — a department adapter watching its own worker,
/// or `handle_crew_collapse` observing a body directly. This one requires a
/// person to have seen it, remembered it, crossed the station, and said it out
/// loud, which is the difference between a station that notices casualties and
/// one that is simply told about them.
///
/// The kind is diagnosed from the reported body's *actual* damage rather than
/// from what the reporter claimed, because a witness says "someone's down", not
/// "brute trauma, severity 0.6". Reporting is how the case is opened; the
/// diagnosis is still Medical's.
fn open_cases_from_reports(
    time: Res<Time>,
    mut reported: MessageReader<super::reports::CasualtyReported>,
    mut incidents: ResMut<IncidentLedger>,
    mut created: MessageWriter<IncidentCreated>,
    bodies: Query<(
        &crate::body::Body,
        Option<&crate::body::Bloodstream>,
        Option<&super::NpcJobProfile>,
    )>,
) {
    for report in reported.read() {
        // Nobody files a casualty report about themselves. A body that is down
        // is not walking across the station to say so, and treating one as a
        // report would let a collapse open its own case through this path —
        // exactly the omniscience the report route exists to remove.
        if report.reporter == report.subject {
            continue;
        }
        // A vague report is worth passing on but not worth opening a case on.
        // The threshold sits above `reports::WORTH_REPORTING`, so a witness may
        // still cross the room to mention something they are unsure of without
        // that alone committing Medical to a patient.
        if report.confidence < CONFIDENT_ENOUGH_TO_FILE {
            continue;
        }
        // A body a department adapter is already tracking needs no second case
        // — the same guard `handle_crew_collapse` uses, for the same reason.
        if incidents
            .active_for(report.subject)
            .any(|incident| medical_incident(incident.kind))
        {
            continue;
        }
        let Ok((body, blood, profile)) = bodies.get(report.subject) else {
            continue;
        };
        // A report about someone who has since got up is stale, not a case.
        // The walk takes time, and a station that opened a case for every
        // recovered stumble would fill Medical with people who are fine.
        //
        // "Got up" is the same question the collapse handler asks, so it uses
        // the same predicate. Asking it as `!collapsed` here was the second
        // half of the standing-casualty hole: a witness could cross the station
        // to report a burned colleague and have the report thrown away on
        // arrival because the victim was still on their feet.
        if !crate::crew::wants_medical_attention(body, blood) {
            continue;
        }
        let kind = crate::crew::utility_casualty_kind(body, blood);
        let severity = crate::crew::utility_casualty_severity(body);
        let department = profile.map_or(JobDomain::Medical, |profile| profile.primary);
        let Ok(id) = incidents.create(
            kind,
            department,
            report.subject,
            // The reporter is a witness, not a cause. Recording them as the
            // incident's source would make raising the alarm look like guilt.
            None,
            report.at,
            severity,
            time.elapsed_secs(),
        ) else {
            continue;
        };
        created.write(IncidentCreated {
            id,
            kind,
            department,
            subject: report.subject,
            location: report.at,
            severity,
        });
    }
}

#[allow(clippy::type_complexity)]
pub(super) fn open_cases_from_incidents(
    mut commands: Commands,
    mut witnessed: MessageWriter<super::Stimulus>,
    incidents: Res<IncidentLedger>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut reservations: ResMut<ReservationBook>,
    mut social: Option<ResMut<crate::social::SocialState>>,
    mut patients: Query<
        (
            Option<&CrewMember>,
            Option<&CurrentAction>,
            &mut ControlOwner,
            &mut LocomotionOwner,
            &mut NpcActivity,
            Option<&MedicalTransportTask>,
            Option<&CarryingFulfillment>,
            Option<&Transform>,
            Has<BroughtInCustody>,
        ),
        With<UtilityAgent>,
    >,
) {
    let mut new_incidents: Vec<_> = incidents
        .active()
        .filter(|incident| medical_incident(incident.kind))
        .filter(|incident| !cases.contains_incident(incident.id))
        .cloned()
        .collect();
    new_incidents.sort_by_key(|incident| incident.id);

    for incident in new_incidents {
        if let Some(active_case) = cases.cases.values_mut().find(|case| {
            case.patient == incident.subject && case.status != MedicalCaseStatus::Resolved
        }) {
            if !active_case.related_incidents.contains(&incident.id)
                && active_case.incident != incident.id
            {
                active_case.related_incidents.push(incident.id);
            }
            if medical_kind_priority(incident.kind) > medical_kind_priority(active_case.kind)
                || (incident.kind == active_case.kind
                    && incident.severity.get() > active_case.severity.get())
            {
                active_case.kind = incident.kind;
            }
            if incident.severity.get() > active_case.severity.get() {
                active_case.severity = incident.severity;
            }
            continue;
        }
        let id = MedicalCaseId(incident.id.0);
        let response_ticket =
            JobTicketId(stable_text_key("medical.respond") ^ incident.id.0.rotate_left(23));
        let request_ticket =
            JobTicketId(stable_text_key("medical.request") ^ incident.id.0.rotate_left(31));
        let Ok((
            member,
            action,
            mut owner,
            mut locomotion,
            mut activity,
            transport,
            carrying,
            transform,
            in_custody,
        )) = patients.get_mut(incident.subject)
        else {
            continue;
        };
        let accepted = match *owner {
            ControlOwner::UtilityAction => interrupt_utility_action(
                &mut commands,
                incident.subject,
                action,
                &mut owner,
                &mut locomotion,
                ControlOwner::MedicalTransport,
                LocomotionOwner::None,
            )
            .is_ok(),
            ControlOwner::Incapacitated => {
                let result = try_handoff(
                    &mut owner,
                    ControlOwner::Incapacitated,
                    ControlOwner::MedicalTransport,
                );
                if result.is_ok() {
                    *locomotion = LocomotionOwner::None;
                }
                result.is_ok()
            }
            ControlOwner::MedicalTransport => true,
            // Brought in by his guard. See `BroughtInCustody`.
            ControlOwner::ScriptedErrand if in_custody => {
                let result = try_handoff(
                    &mut owner,
                    ControlOwner::ScriptedErrand,
                    ControlOwner::MedicalTransport,
                );
                if result.is_ok() {
                    *locomotion = LocomotionOwner::None;
                }
                result.is_ok()
            }
            _ => false,
        };
        if !accepted {
            continue;
        }

        // A responder can itself become the next casualty. Abort the older
        // transport before admitting that body so one entity is never both a
        // Medical patient and an active transporter. The original patient
        // remains case-owned and is immediately eligible for a new responder.
        if let Some(transport) = transport.cloned() {
            reservations.release_owner(transport.bed_claim);
            if let Some(previous_case) = cases.cases.get_mut(&transport.case) {
                previous_case.status = MedicalCaseStatus::AwaitingResponder;
                previous_case.bed_claim = None;
            }
            commands
                .entity(transport.patient)
                .remove::<TransportedPatient>()
                .insert((NpcActivity::Helping, NpcPosture::Standing));
            commands
                .entity(incident.subject)
                .remove::<MedicalTransportTask>();
            // The same body is now the patient in its new case. It remains
            // Medical-owned, but it no longer owns the aborted responder's
            // movement lease.
            *locomotion = LocomotionOwner::None;
        }
        if let Some(carrying) = carrying {
            abandon_carried_fulfillment(
                &mut commands,
                incident.subject,
                carrying,
                transform.map_or(incident.location, |transform| transform.translation),
            );
        }
        // Private legacy visit payloads each own their own cancellation
        // semantics. These adapters make Medical admission the single revoke
        // point without leaking their components into the utility kernel.
        crate::antagonist::cancel_illicit_offer(&mut commands, incident.subject);
        crate::shift::cancel_glassware_delivery(&mut commands, incident.subject);
        crate::smuggler::cancel_smuggler_loitering(&mut commands, incident.subject);
        if let Some(social) = social.as_deref_mut() {
            if member.is_some_and(|member| {
                social
                    .active_favor
                    .as_ref()
                    .is_some_and(|favor| favor.owner == member.name)
            }) {
                social.active_favor = None;
            }
        }
        let source_entity = commands.spawn(MedicalCaseSource(id)).id();
        cases.cases.insert(
            id,
            MedicalCase {
                id,
                incident: incident.id,
                related_incidents: Vec::new(),
                patient: incident.subject,
                kind: incident.kind,
                severity: incident.severity,
                opened_at: incident.created_at,
                response_ticket,
                request_ticket,
                status: MedicalCaseStatus::AwaitingResponder,
                source_entity,
                bed_claim: None,
                next_request_at: incident.created_at,
                treatment_attempts: 0,
                treatment_observation_elapsed: 0.0,
                treatment_baseline_damage: None,
            },
        );
        // Announce the casualty so nearby crew can actually learn about it.
        // Whether anyone does is up to perception: an unseen collapse in an
        // empty room is remembered by nobody.
        if let Some(at) = transform.map(|transform| transform.translation) {
            witnessed.write(
                super::Stimulus::new(super::StimulusKind::Casualty, at)
                    .about(incident.subject)
                    .with_strength(incident.severity.get().clamp(0.2, 1.0)),
            );
        }
        *activity = NpcActivity::Helping;
        commands
            .entity(incident.subject)
            .remove::<CrewRoute>()
            .remove::<Errand>()
            // Kept through incapacity so a hunter can resume; a patient
            // cannot, and `invariants` forbids it under MedicalTransport.
            .remove::<crate::combat::Pursuit>()
            .remove::<super::SuspendedUtilityControl>()
            .remove::<Order>()
            .remove::<OrderUse>()
            .remove::<crate::orders::RetainsDelivery>()
            .remove::<PendingOrder>()
            .remove::<AcceptedOrder>()
            .remove::<AwaitingConversation>()
            .remove::<RequestContext>()
            .remove::<IllicitOrder>()
            .remove::<CrisisOrder>()
            .remove::<CounterOrder>()
            .remove::<HostileOrder>()
            .remove::<DevelopmentOrder>()
            .remove::<crate::security_case::OrderHold>()
            .remove::<crate::social::NpcCommitment>()
            .remove::<crate::social::PersonalFavor>()
            .remove::<crate::crew::ReturnsToDuty>()
            .remove::<crate::crew::AtCounter>()
            .remove::<crate::interaction::Interactable>()
            .remove::<MedicalTreatmentRequester>()
            .remove::<PendingMedicalRequestStart>()
            .insert((MedicalPatient { case: id }, NpcPosture::Standing));
    }
}

fn publish_medical_response_jobs(
    time: Res<Time>,
    cases: Res<MedicalCaseLedger>,
    mut board: ResMut<JobBoard>,
) {
    let now = time.elapsed_secs();
    for case in cases
        .active()
        .filter(|case| case.status == MedicalCaseStatus::AwaitingResponder)
    {
        // Naming the patient is what makes this ticket answerable only by
        // someone who saw or heard the collapse. Past the alarm horizon it
        // stops being named: an unanswered casualty becomes station work that
        // anyone in Medical may take, so a collapse nobody witnessed is
        // answered late rather than never.
        let subject = (now - case.opened_at < UNANSWERED_ALARM_SECONDS).then_some(case.patient);
        match board
            .ticket(case.response_ticket)
            .map(|ticket| (ticket.subject, ticket.state))
        {
            Some((held, _)) if held == subject => continue,
            // A claimed ticket already has a responder on their way, and
            // escalating out from under them would cancel the very rescue the
            // escalation exists to cause.
            Some((_, state)) if state != JobTicketState::Available => continue,
            Some(_) => {
                board.cancel(case.response_ticket);
            }
            None => {}
        }
        let urgency = 0.85 + case.severity.get() * 0.15;
        board
            .publish(JobTicket {
                id: case.response_ticket,
                domain: JobDomain::Medical,
                kind: format!("medical.respond.{}", case.id.0),
                target: ActionTarget::Entity(case.patient),
                subject,
                reservation: ReservationKey(format!("medical.patient.{}", case.id.0)),
                reservation_capacity: 1,
                bucket: UtilityBucket::Emergency,
                urgency: Normalized::new(urgency).expect("medical urgency is normalized"),
                required_capability: JobCapability::new(MEDICAL_RESPONSE_CAPABILITY),
                created_at: time.elapsed_secs(),
                deadline: Some(time.elapsed_secs() + 60.0),
                risk: Normalized::ZERO,
                perform_seconds: RESPONSE_SECONDS,
                state: JobTicketState::Available,
            })
            .expect("a case publishes at most one response ticket");
    }
}

/// Keeps a body that is still waiting for help perceivable to whoever walks in.
///
/// The one-shot announcement in `open_cases_from_incidents` models the *moment*
/// of collapse, which is right for the noise but wrong for the body: a casualty
/// on the floor is a standing fact about the room, and someone arriving a
/// minute later sees it just as plainly as someone who was already there. Only
/// cases still awaiting a responder re-announce — once a case is being
/// transported or treated, it is being handled, and repeating the alarm would
/// just pull more crew towards work already claimed.
///
/// Cheap by construction: `NpcMemory::remember` merges a repeat of the same
/// fact into the existing one, so re-announcing refreshes a witness's certainty
/// rather than filling their memory with copies of one body.
fn reannounce_unattended_casualties(
    time: Res<Time>,
    mut next_at: Local<f32>,
    cases: Res<MedicalCaseLedger>,
    mut witnessed: MessageWriter<super::Stimulus>,
    bodies: Query<&Transform>,
) {
    let now = time.elapsed_secs();
    if now < *next_at {
        return;
    }
    *next_at = now + CASUALTY_REANNOUNCE_SECONDS;
    for case in cases
        .active()
        .filter(|case| case.status == MedicalCaseStatus::AwaitingResponder)
    {
        let Ok(transform) = bodies.get(case.patient) else {
            continue;
        };
        witnessed.write(
            super::Stimulus::new(super::StimulusKind::Casualty, transform.translation)
                .about(case.patient)
                .with_strength(case.severity.get().clamp(0.2, 1.0)),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn begin_medical_transport(
    mut commands: Commands,
    mut completed: MessageReader<UtilityActionResolved>,
    spots: Res<UtilitySpots>,
    mut reservations: ResMut<ReservationBook>,
    mut board: ResMut<JobBoard>,
    mut cases: ResMut<MedicalCaseLedger>,
    patients: Query<&MedicalPatient>,
    mut responders: Query<
        (
            &Transform,
            &mut ControlOwner,
            &mut LocomotionOwner,
            &mut NpcActivity,
        ),
        (With<UtilityAgent>, Without<MedicalPatient>),
    >,
) {
    for result in completed.read() {
        if result.key.action != UtilityActionId::PerformJob
            || result.result != ActionResult::Completed
        {
            continue;
        }
        let ticket_id = JobTicketId(result.key.target_key);
        let Some(ticket) = board.ticket(ticket_id) else {
            continue;
        };
        if ticket.domain != JobDomain::Medical
            || ticket.state != JobTicketState::Completed(result.claim)
        {
            continue;
        }
        let Some(case_id) = cases.case_for_ticket(ticket_id) else {
            continue;
        };
        let Some(case) = cases.get(case_id).cloned() else {
            continue;
        };
        if board.take_completed(ticket_id, result.claim).is_err() {
            continue;
        }
        if case.status != MedicalCaseStatus::AwaitingResponder
            || patients.get(case.patient).is_err()
        {
            continue;
        }

        let bed_claim = ReservationOwner {
            agent: result.agent,
            action_instance: TRANSPORT_INSTANCE_PREFIX ^ case_id.0,
        };
        let bed = MEDICAL_BEDS.into_iter().find_map(|bed| {
            let spot = spots.get(bed)?;
            let key = ReservationKey(format!("utility.spot.{bed}"));
            reservations
                .reserve(key, spot.capacity, bed_claim)
                .ok()
                .map(|_| (bed.to_string(), spot.at))
        });
        let Some((bed, bed_at)) = bed else {
            continue;
        };

        let Ok((responder_at, mut owner, mut locomotion, mut activity)) =
            responders.get_mut(result.agent)
        else {
            reservations.release_owner(bed_claim);
            continue;
        };
        if try_handoff(
            &mut owner,
            ControlOwner::UtilityAction,
            ControlOwner::MedicalTransport,
        )
        .is_err()
        {
            reservations.release_owner(bed_claim);
            continue;
        }
        *locomotion = LocomotionOwner::MedicalTransport;
        *activity = NpcActivity::Traveling;
        let bed_at = bed_at.with_y(responder_at.translation.y);
        let active_case = cases
            .cases
            .get_mut(&case_id)
            .expect("the response case still exists");
        active_case.status = MedicalCaseStatus::Transporting {
            responder: result.agent,
            bed: bed.clone(),
        };
        active_case.bed_claim = Some(bed_claim);
        super::work_trace::applied(&mut commands, result);

        commands.entity(case.patient).insert(TransportedPatient {
            responder: result.agent,
        });
        commands.entity(result.agent).insert(MedicalTransportTask {
            case: case_id,
            patient: case.patient,
            bed,
            bed_at,
            bed_claim,
        });
        send_on_errand_with_reach(
            &mut commands,
            result.agent,
            ErrandGoal::Point(bed_at),
            TRANSPORT_REACH,
        );
    }
}

fn follow_medical_transport(
    transports: Query<
        (
            Entity,
            &MedicalTransportTask,
            &ControlOwner,
            &LocomotionOwner,
            &crate::body::Body,
            &crate::body::Bloodstream,
        ),
        Without<MedicalPatient>,
    >,
    passengers: Query<&TransportedPatient>,
    mut transforms: Query<&mut Transform>,
) {
    for (responder, transport, owner, locomotion, body, blood) in &transports {
        if *owner != ControlOwner::MedicalTransport
            || *locomotion != LocomotionOwner::MedicalTransport
            || body.0.collapsed
            || blood.0.incapacitated()
        {
            continue;
        }
        let Ok(passenger) = passengers.get(transport.patient) else {
            continue;
        };
        if passenger.responder != responder {
            continue;
        }
        let Ok([responder_at, mut patient_at]) =
            transforms.get_many_mut([responder, transport.patient])
        else {
            continue;
        };
        let y = patient_at.translation.y;
        let offset = responder_at.rotation * Vec3::new(-0.6, 0.0, -0.2);
        patient_at.translation = responder_at.translation + offset;
        patient_at.translation.y = y;
        patient_at.rotation = responder_at.rotation;
    }
}

#[allow(clippy::type_complexity)]
fn finish_medical_transport(
    mut commands: Commands,
    mut arrivals: MessageReader<ErrandResolved>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut reservations: ResMut<ReservationBook>,
    mut responders: Query<
        (
            &MedicalTransportTask,
            &mut ControlOwner,
            &mut LocomotionOwner,
            &mut NpcActivity,
        ),
        Without<MedicalPatient>,
    >,
    mut patients: Query<
        (
            &MedicalPatient,
            &mut Transform,
            &mut ControlOwner,
            &mut LocomotionOwner,
            &mut NpcActivity,
            &mut NpcPosture,
            Option<&TransportedPatient>,
        ),
        Without<MedicalTransportTask>,
    >,
) {
    for arrival in arrivals.read() {
        let Ok((transport, mut owner, mut locomotion, mut activity)) =
            responders.get_mut(arrival.walker)
        else {
            continue;
        };
        let transport = transport.clone();
        if *owner != ControlOwner::MedicalTransport
            || *locomotion != LocomotionOwner::MedicalTransport
        {
            continue;
        }

        let Ok((
            medical_patient,
            mut at,
            patient_owner,
            mut patient_locomotion,
            mut patient_activity,
            mut posture,
            transported,
        )) = patients.get_mut(transport.patient)
        else {
            abort_medical_transport(
                &mut commands,
                &mut cases,
                &mut reservations,
                arrival.walker,
                &transport,
                &mut owner,
                &mut locomotion,
                &mut activity,
                false,
            );
            continue;
        };
        let attached_to_this_responder =
            transported.is_some_and(|transported| transported.responder == arrival.walker);
        if medical_patient.case != transport.case
            || *patient_owner != ControlOwner::MedicalTransport
            || !attached_to_this_responder
        {
            abort_medical_transport(
                &mut commands,
                &mut cases,
                &mut reservations,
                arrival.walker,
                &transport,
                &mut owner,
                &mut locomotion,
                &mut activity,
                attached_to_this_responder,
            );
            continue;
        }

        match arrival.outcome {
            ErrandOutcome::Arrived => {
                let inpatient_claim = ReservationOwner {
                    agent: transport.patient,
                    action_instance: TRANSPORT_INSTANCE_PREFIX ^ transport.case.0,
                };
                let bed_key = ReservationKey(format!("utility.spot.{}", transport.bed));
                if reservations
                    .transfer(&bed_key, transport.bed_claim, inpatient_claim)
                    .is_err()
                {
                    *patient_activity = NpcActivity::Helping;
                    *posture = NpcPosture::Standing;
                    abort_medical_transport(
                        &mut commands,
                        &mut cases,
                        &mut reservations,
                        arrival.walker,
                        &transport,
                        &mut owner,
                        &mut locomotion,
                        &mut activity,
                        true,
                    );
                    continue;
                }
                *patient_locomotion = LocomotionOwner::None;
                commands
                    .entity(transport.patient)
                    .remove::<TransportedPatient>()
                    .remove::<Errand>()
                    .remove::<CrewRoute>();
                at.translation = transport.bed_at.with_y(at.translation.y);
                *patient_activity = NpcActivity::Resting;
                *posture = NpcPosture::Lying;
                let case = cases
                    .cases
                    .get_mut(&transport.case)
                    .expect("the transported case still exists");
                case.status = MedicalCaseStatus::Admitted { bed: transport.bed };
                case.bed_claim = Some(inpatient_claim);
                commands.entity(transport.patient).insert(InpatientCare {
                    case: transport.case,
                    elapsed: 0.0,
                    bed_claim: inpatient_claim,
                });
                release_medical_responder(
                    &mut commands,
                    arrival.walker,
                    &mut owner,
                    &mut locomotion,
                    &mut activity,
                );
            }
            ErrandOutcome::Unreachable => {
                *patient_activity = NpcActivity::Helping;
                *posture = NpcPosture::Standing;
                abort_medical_transport(
                    &mut commands,
                    &mut cases,
                    &mut reservations,
                    arrival.walker,
                    &transport,
                    &mut owner,
                    &mut locomotion,
                    &mut activity,
                    true,
                );
            }
        }
    }
}

fn release_medical_responder(
    commands: &mut Commands,
    responder: Entity,
    owner: &mut ControlOwner,
    locomotion: &mut LocomotionOwner,
    activity: &mut NpcActivity,
) {
    if try_handoff(
        owner,
        ControlOwner::MedicalTransport,
        ControlOwner::UtilityAction,
    )
    .is_err()
    {
        return;
    }
    *locomotion = LocomotionOwner::None;
    *activity = NpcActivity::Idle;
    commands
        .entity(responder)
        .remove::<MedicalTransportTask>()
        .remove::<Errand>()
        .insert(CrewRoute::standing());
}

#[allow(clippy::too_many_arguments)]
fn abort_medical_transport(
    commands: &mut Commands,
    cases: &mut MedicalCaseLedger,
    reservations: &mut ReservationBook,
    responder: Entity,
    transport: &MedicalTransportTask,
    owner: &mut ControlOwner,
    locomotion: &mut LocomotionOwner,
    activity: &mut NpcActivity,
    detach_patient: bool,
) {
    reservations.release_owner(transport.bed_claim);
    if let Some(case) = cases.cases.get_mut(&transport.case) {
        case.status = MedicalCaseStatus::AwaitingResponder;
        case.bed_claim = None;
    }
    if detach_patient {
        commands
            .entity(transport.patient)
            .remove::<TransportedPatient>()
            .insert((NpcActivity::Helping, NpcPosture::Standing));
    }
    release_medical_responder(commands, responder, owner, locomotion, activity);
}

#[allow(clippy::type_complexity)]
/// A patient some other system lent to Medical — an antagonist's operative,
/// say, who is not a station resident. On discharge they go back to that
/// system (marked [`Discharged`]) instead of joining the utility AI.
#[derive(Component)]
pub struct ReturnedOnDischarge;

/// Treated and released; the system that lent them to Medical takes them
/// back and removes this.
#[derive(Component)]
pub struct Discharged;

/// A prisoner Security has walked in for treatment, still in custody.
///
/// Medical takes him from his escort's scripted walk, which it refuses for any
/// other scripted walker, and on discharge hands him back to custody rather
/// than to the utility AI. A free decision would let him walk off. Without
/// this, a cuffed operative hurt in his arrest was refused every frame for the
/// rest of the session, and his open injury stopped every further accident in
/// the department he had posed as working for.
#[derive(Component)]
pub struct BroughtInCustody;

/// Whether `patient` has an open injury Medical would treat.
pub(crate) fn needs_treatment(incidents: &IncidentLedger, patient: Entity) -> bool {
    incidents
        .active_for(patient)
        .any(|incident| medical_incident(incident.kind))
}

/// Hands a treated patient back: to the utility AI, or to whichever system
/// lent them to Medical.
#[allow(clippy::too_many_arguments)]
fn discharge(
    commands: &mut Commands,
    entity: Entity,
    member: Option<&CrewMember>,
    returned: bool,
    in_custody: bool,
    owner: &mut ControlOwner,
    locomotion: &mut LocomotionOwner,
    activity: &mut NpcActivity,
    posture: &mut NpcPosture,
) {
    commands
        .entity(entity)
        .remove::<MedicalPatient>()
        .remove::<InpatientCare>()
        .remove::<TransportedPatient>();
    if returned {
        commands
            .entity(entity)
            .remove::<(UtilityControlBundle, ReturnedOnDischarge)>()
            .insert(Discharged);
        return;
    }
    // Back to custody, standing by the bed until his guard walks him on.
    if in_custody
        && try_handoff(
            owner,
            ControlOwner::MedicalTransport,
            ControlOwner::ScriptedErrand,
        )
        .is_ok()
    {
        *locomotion = LocomotionOwner::CrewRoute;
        *activity = NpcActivity::Idle;
        *posture = NpcPosture::Standing;
        commands
            .entity(entity)
            .remove::<BroughtInCustody>()
            .insert(CrewRoute::standing());
        return;
    }
    if *owner == ControlOwner::MedicalTransport {
        let _ = try_handoff(
            owner,
            ControlOwner::MedicalTransport,
            ControlOwner::UtilityAction,
        );
    }
    *locomotion = LocomotionOwner::None;
    *activity = NpcActivity::Idle;
    *posture = NpcPosture::Standing;
    commands.entity(entity).insert(CrewRoute::standing());
    if let Some(member) = member {
        commands.entity(entity).insert(Interactable::new(format!(
            "{} — {}",
            member.name, member.role
        )));
    }
}

#[allow(clippy::type_complexity)]
/// Admission provides diagnosis and a bed, never free chemical healing.
fn tick_inpatient_care(
    time: Res<Time>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut patients: Query<(&MedicalPatient, &mut InpatientCare)>,
) {
    for (patient, mut care) in &mut patients {
        care.elapsed += time.delta_secs();
        if care.case != patient.case || care.elapsed < ASSESSMENT_SECONDS {
            continue;
        }
        if let Some(case) = cases.cases.get_mut(&care.case) {
            if matches!(case.status, MedicalCaseStatus::Admitted { .. }) {
                case.status = MedicalCaseStatus::NeedsTreatment;
                case.next_request_at = time.elapsed_secs();
                care.elapsed = 0.0;
            }
        }
    }
}

/// The injuries a real accident can produce today, as `station.medical.ron`
/// names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
enum TreatedInjury {
    Burn,
    Trauma,
    Poison,
    Breathing,
    Concussion,
}

impl TreatedInjury {
    const ALL: [Self; 5] = [
        Self::Burn,
        Self::Trauma,
        Self::Poison,
        Self::Breathing,
        Self::Concussion,
    ];

    fn of(kind: IncidentKind) -> Option<Self> {
        match kind {
            IncidentKind::Burn => Some(Self::Burn),
            IncidentKind::BruteInjury => Some(Self::Trauma),
            IncidentKind::Poisoning => Some(Self::Poison),
            IncidentKind::Suffocation => Some(Self::Breathing),
            IncidentKind::HeadInjury => Some(Self::Concussion),
            _ => None,
        }
    }

    /// What a treatment for this injury has to do for the body.
    fn need(self) -> crate::orders::Need {
        use crate::orders::Need;
        match self {
            Self::Burn => Need::Burns,
            Self::Trauma => Need::Bleeding,
            Self::Poison => Need::Poisoning,
            Self::Breathing => Need::Breathing,
            Self::Concussion => Need::Concussion,
        }
    }
}

/// One thing Medical may ask Chemistry for. See `station.medical.ron`.
#[derive(Clone, Debug, serde::Deserialize)]
struct TreatmentTier {
    reagent: String,
    amount: i32,
    #[serde(default)]
    min_severity: f32,
    #[serde(default)]
    minimum_successes: u32,
    #[serde(default)]
    minimum_recipes_known: usize,
    #[serde(default)]
    exact: bool,
    #[serde(default)]
    minimum_purity: f32,
    /// Multiplies the request's patience. A 95% synthesis through the
    /// analyzer takes far longer than a starting recipe, and the fabricated
    /// orders these tiers replaced already carried these same scales.
    #[serde(default = "one")]
    patience_scale: f32,
    plea: String,
}

fn one() -> f32 {
    1.0
}

/// How long a grounded request waits at the counter, before its tier's scale.
/// Inside the ordinary orders' authored 135-230 s range.
const TREATMENT_PATIENCE_SECONDS: f32 = 180.0;

/// A read-only view of one grounded tier, for the order-pool content tests:
/// medical demand is now split between `station.orders.ron` and
/// `station.medical.ron`, and a test of "what the station asks for" has to
/// see both halves.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct GroundedTreatment {
    /// The forecast theme this injury answers to: burns, trauma, poison.
    pub theme: &'static str,
    pub reagent: String,
    pub minimum_successes: u32,
    pub minimum_recipes_known: usize,
    pub exact: bool,
    pub minimum_purity: f32,
    pub amount: i32,
    pub patience_scale: f32,
}

#[cfg(test)]
pub(crate) fn grounded_treatments() -> Vec<GroundedTreatment> {
    MedicalTreatments::authored()
        .injuries
        .iter()
        .flat_map(|entry| {
            let theme = match entry.injury {
                TreatedInjury::Burn => "burns",
                TreatedInjury::Trauma => "trauma",
                TreatedInjury::Poison => "poison",
                TreatedInjury::Breathing => "asphyxiation",
                TreatedInjury::Concussion => "concussion",
            };
            entry.tiers.iter().map(move |tier| GroundedTreatment {
                theme,
                reagent: tier.reagent.clone(),
                minimum_successes: tier.minimum_successes,
                minimum_recipes_known: tier.minimum_recipes_known,
                exact: tier.exact,
                minimum_purity: tier.minimum_purity,
                amount: tier.amount,
                patience_scale: tier.patience_scale,
            })
        })
        .collect()
}

impl TreatmentTier {
    /// A tier that asks for nothing in particular can come off the shelf. One
    /// that names an exact reagent or a purity is made to spec at the counter.
    fn shelf_may_serve(&self) -> bool {
        !self.exact && self.minimum_purity <= 0.0
    }

    fn plea_for(&self, patient: &str) -> String {
        self.plea.replace("{patient}", patient)
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
struct InjuryTreatment {
    injury: TreatedInjury,
    route: Route,
    tiers: Vec<TreatmentTier>,
}

/// What Medical asks Chemistry for, per injury — `station.medical.ron`.
#[derive(Clone, Debug, serde::Deserialize)]
struct MedicalTreatments {
    injuries: Vec<InjuryTreatment>,
}

impl MedicalTreatments {
    /// Parsed once, validated, and cached. Embedded, so a broken file is a
    /// startup failure rather than a medic asking for nothing.
    fn authored() -> &'static Self {
        static AUTHORED: std::sync::OnceLock<MedicalTreatments> = std::sync::OnceLock::new();
        AUTHORED.get_or_init(|| {
            let table: MedicalTreatments =
                ron::from_str(include_str!("../../assets/data/station.medical.ron"))
                    .expect("station.medical.ron is valid RON");
            table
                .validate()
                .expect("station.medical.ron must describe treatable injuries");
            table
        })
    }

    /// Structure only; whether each reagent exists and heals the right damage
    /// needs the chemistry data, and is pinned by a test instead.
    fn validate(&self) -> Result<(), String> {
        for injury in TreatedInjury::ALL {
            let count = self
                .injuries
                .iter()
                .filter(|entry| entry.injury == injury)
                .count();
            if count != 1 {
                return Err(format!("{injury:?} is listed {count} times, not once"));
            }
        }
        for entry in &self.injuries {
            let Some(first) = entry.tiers.first() else {
                return Err(format!("{:?} has no tiers", entry.injury));
            };
            if first.min_severity > 0.0
                || first.minimum_successes > 0
                || first.minimum_recipes_known > 0
            {
                return Err(format!(
                    "{:?}'s first tier is gated; it is the fallback every casualty must reach",
                    entry.injury
                ));
            }
            let mut previous = 0.0;
            for tier in &entry.tiers {
                if !(0.0..=1.0).contains(&tier.min_severity) || tier.min_severity < previous {
                    return Err(format!(
                        "{}: min_severity must be within 0..1 and never decrease",
                        tier.reagent
                    ));
                }
                previous = tier.min_severity;
                if tier.amount <= 0 || !(0.0..=1.0).contains(&tier.minimum_purity) {
                    return Err(format!("{}: bad amount or purity", tier.reagent));
                }
                if !tier.plea.contains("{patient}") {
                    return Err(format!("{}: the plea must name the patient", tier.reagent));
                }
            }
        }
        Ok(())
    }

    fn injury(&self, kind: IncidentKind) -> Option<&InjuryTreatment> {
        let injury = TreatedInjury::of(kind)?;
        self.injuries.iter().find(|entry| entry.injury == injury)
    }

    /// The most serious tier this case and this career warrant.
    ///
    /// Walks the authored list and keeps the last tier the patient is hurt
    /// enough for and the career has earned — so a late career's severe burn
    /// asks for Lenturi while an early one's asks for dermaline. A lenient tier
    /// is asked for whether or not the chemist can make it yet: the case needs
    /// what it needs, and a weaker member of the category is still accepted as
    /// a stopgap (see `orders::STOPGAP_STANDING`). Only a tier naming an exact
    /// reagent or purity must be makeable, since nothing else could satisfy
    /// it. Falls back to the first tier, ungated by construction: a real
    /// casualty always produces a request.
    fn tier_for(
        &self,
        kind: IncidentKind,
        severity: f32,
        succeeded: u32,
        recipes_known: usize,
        makeable: impl Fn(&str) -> bool,
    ) -> Option<&TreatmentTier> {
        let entry = self.injury(kind)?;
        entry
            .tiers
            .iter()
            .filter(|tier| {
                severity >= tier.min_severity
                    && succeeded >= tier.minimum_successes
                    && recipes_known >= tier.minimum_recipes_known
                    && (tier.shelf_may_serve() || makeable(&tier.reagent))
            })
            .last()
            .or_else(|| entry.tiers.first())
    }
}

/// The tier for one case, read against the live career.
///
/// Without a `Shift` or `Knowledge` (headless tests) the career counts as new
/// and everything as makeable, so only severity and the ungated tiers decide.
fn chosen_tier(
    case: &MedicalCase,
    shift: Option<&crate::orders::Shift>,
    knowledge: Option<&crate::knowledge::Knowledge>,
    db: Option<&crate::chem_data::ChemDb>,
) -> Option<&'static TreatmentTier> {
    let makeable = knowledge
        .zip(db)
        .map(|(knowledge, db)| knowledge.available_reagents(db));
    MedicalTreatments::authored().tier_for(
        case.kind,
        case.severity.get(),
        shift.map_or(0, |shift| shift.succeeded),
        knowledge.map_or(0, crate::knowledge::Knowledge::known_count),
        |reagent| {
            makeable.as_ref().zip(db).is_none_or(|(makeable, db)| {
                db.reagents
                    .id_of(reagent)
                    .is_some_and(|id| makeable.contains(&id))
            })
        },
    )
}

/// The reference treatment for an injury — its first tier — and how it is
/// given. What shelf stock is matched against, by category.
fn treatment_reagent(kind: IncidentKind) -> (&'static str, Route) {
    MedicalTreatments::authored()
        .injury(kind)
        .map(|entry| (entry.tiers[0].reagent.as_str(), entry.route))
        .unwrap_or(("inaprovaline", Route::Injected))
}

/// How much is still wrong, on the measure treatment should bring down. A
/// concussion has no damage channel, so its measure is the seconds left on it.
fn treatment_damage(
    kind: IncidentKind,
    body: &crate::body::Body,
    blood: Option<&crate::body::Bloodstream>,
) -> Units {
    match kind {
        IncidentKind::Burn => body.0.damage.burn,
        IncidentKind::BruteInjury => body.0.damage.brute,
        IncidentKind::Poisoning => body.0.damage.toxin,
        IncidentKind::Suffocation => body.0.damage.oxygen,
        IncidentKind::HeadInjury => Units::from_f64(blood.map_or(0.0, |blood| {
            blood.0.status(chem_sim::StatusKind::Concussed).remaining as f64
        })),
        _ => body.0.damage.total(),
    }
}

/// Whether a reagent named on a label treats this kind of injury.
///
/// Reads the **label**, never the contents — staff choose stock by what is
/// written on the bottle, exactly as they judge a donation. A bottle labelled
/// kelotane that holds something else is picked for a burn anyway, and the
/// chemistry decides what happens next. Any reagent in the same category as
/// the reference treatment qualifies, the same leniency a counter order grades
/// with.
pub(super) fn label_treats(db: &crate::chem_data::ChemDb, label: &str, kind: IncidentKind) -> bool {
    let Some(injury) = TreatedInjury::of(kind) else {
        return false;
    };
    let treats = crate::orders::Remedy::Treat(injury.need());
    let label = label.to_lowercase();
    db.reagents.iter().any(|reagent| {
        (label.contains(&reagent.name.to_lowercase())
            || label.contains(&reagent.key.to_lowercase()))
            && treats.accepts(reagent)
    })
}

/// The injuries Medical treats from its shelf, with the name the Crew menu
/// shows. Only kinds a real accident can produce belong here — the page must
/// never offer readiness for an injury the station cannot cause.
const SHELF_INJURIES: [(IncidentKind, &str); 5] = [
    (IncidentKind::Burn, "Burns"),
    (IncidentKind::BruteInjury, "Trauma"),
    (IncidentKind::Poisoning, "Poison"),
    (IncidentKind::Suffocation, "Breathing"),
    (IncidentKind::HeadInjury, "Concussion"),
];

/// How ready the shelf is for each injury, counted the way a medic reaches for
/// stock: by label, in whole doses. Shares [`label_treats`] and the dose size
/// with [`treat_from_stock`] so the menu can never promise a dose the medics
/// would not actually find.
pub(super) fn shelf_readiness(
    intakes: &super::aid::AidIntakes,
    db: &crate::chem_data::ChemDb,
) -> Vec<super::aid::StockReading> {
    SHELF_INJURIES
        .iter()
        .map(|(kind, name)| {
            let batches: Vec<_> = intakes
                .shelf(JobDomain::Medical)
                .filter(|batch| {
                    batch
                        .provenance
                        .claimed_label
                        .as_deref()
                        .is_some_and(|label| label_treats(db, label, *kind))
                })
                .collect();
            let remaining = batches.iter().fold(Units::ZERO, |sum, batch| {
                sum + batch.contents.total_volume()
            });
            // Partial bottles are shown as remaining liquid, never promised as a
            // complete dose. Staff do not mix unrelated batches to fabricate one.
            let doses = batches
                .iter()
                .map(|batch| {
                    (batch.contents.total_volume().raw() / super::medical_stock::DOSE.raw()) as u32
                })
                .sum();
            let partial = remaining - super::medical_stock::DOSE * doses as i32;
            // A bottle counts toward every class it treats, so one that topped
            // up an emptier class can hold more than this one's shelf: it
            // reads full, and drops only once use brings it under.
            let capacity = super::medical_stock::DOSE * super::aid::MEDICAL_SHELF_DOSES as i32;
            let (remaining, doses, partial) = if remaining > capacity {
                (capacity, super::aid::MEDICAL_SHELF_DOSES, Units::ZERO)
            } else {
                (remaining, doses, partial)
            };
            let shared = batches.iter().any(|batch| {
                SHELF_INJURIES
                    .iter()
                    .filter(|(kind, _)| {
                        batch
                            .provenance
                            .claimed_label
                            .as_deref()
                            .is_some_and(|label| label_treats(db, label, *kind))
                    })
                    .count()
                    > 1
            });
            super::aid::StockReading {
                injury: (*name).to_string(),
                level: super::aid::StockLevel::from_doses(doses),
                doses,
                remaining,
                partial,
                incoming: Units::ZERO,
                shared,
                ..Default::default()
            }
        })
        .collect()
}

/// Staff may use specialist stock too, provided they have the required
/// named medicine and validated purity evidence. A label is not an analysis.
fn case_shelf_dose_for(
    intakes: &super::aid::AidIntakes,
    db: &crate::chem_data::ChemDb,
    case: &MedicalCase,
    shift: Option<&crate::orders::Shift>,
    knowledge: Option<&crate::knowledge::Knowledge>,
) -> Option<super::aid::AidBatchId> {
    let tier = chosen_tier(case, shift, knowledge, Some(db))?;
    intakes
        .shelf(JobDomain::Medical)
        .find(|batch| {
            if batch.contents.total_volume() < super::medical_stock::DOSE {
                return false;
            }
            let Some(label) = batch.provenance.claimed_label.as_deref() else {
                return false;
            };
            if !label_treats(db, label, case.kind) {
                return false;
            }
            let requested = db.reagents.get(db.reagent(&tier.reagent));
            if tier.exact
                && !label
                    .to_lowercase()
                    .contains(&requested.name.to_lowercase())
                && !label.to_lowercase().contains(&requested.key.to_lowercase())
            {
                return false;
            }
            tier.minimum_purity <= 0.0
                || batch.verified.as_ref().is_some_and(|report| {
                    report.certifies_remaining(&batch.contents, db)
                        && report.chemicals.iter().any(|chemical| {
                            chemical.key == tier.reagent
                                && chemical.purity + f32::EPSILON >= tier.minimum_purity
                        })
                })
        })
        .map(|batch| batch.id)
}

fn stock_ticket_id(case: MedicalCaseId) -> JobTicketId {
    JobTicketId(stable_text_key(&format!(
        "medical.treat_from_stock.{}",
        case.0
    )))
}

/// Publishes the work of treating a case: a medic dosing the patient from the
/// shelf when the shelf can cover it, otherwise a request to Chemistry.
///
/// The shelf is checked *first*. That is the point of stocking Medical — a
/// player who keeps it supplied sees routine casualties handled without a
/// counter visit, and only severe cases, or ones the shelf has nothing for,
/// reach them.
fn publish_treatment_request_jobs(
    time: Res<Time>,
    cases: Res<MedicalCaseLedger>,
    mut board: ResMut<JobBoard>,
    intakes: Option<Res<super::aid::AidIntakes>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
) {
    let now = time.elapsed_secs();
    for case in cases.iter() {
        let stock_ticket = stock_ticket_id(case.id);
        let from_stock = case.status == MedicalCaseStatus::NeedsTreatment
            && intakes
                .as_deref()
                .zip(db.as_deref())
                .is_some_and(|(intakes, db)| {
                    case_shelf_dose_for(intakes, db, case, shift.as_deref(), knowledge.as_deref())
                        .is_some()
                });
        // Withdraw shelf work nobody has started once it no longer applies —
        // the shelf ran dry or the case moved on. A medic already walking over
        // keeps their claim and finds out at the bedside.
        if !from_stock
            && board
                .ticket(stock_ticket)
                .is_some_and(|ticket| ticket.state == JobTicketState::Available)
        {
            board.cancel(stock_ticket);
        }
        if case.status != MedicalCaseStatus::NeedsTreatment || now < case.next_request_at {
            continue;
        }
        if from_stock {
            // Stock arrived after the counter request was posted. Switch to
            // the shelf if nobody has set off for Chemistry yet; if someone
            // has, let that errand finish rather than yank them back.
            match board.ticket(case.request_ticket).map(|ticket| ticket.state) {
                Some(JobTicketState::Available) => {
                    board.cancel(case.request_ticket);
                }
                Some(_) => continue,
                None => {}
            }
            if board.ticket(stock_ticket).is_none() {
                board
                    .publish(JobTicket {
                        id: stock_ticket,
                        domain: JobDomain::Medical,
                        kind: format!("medical.treat_from_stock.{}", case.id.0),
                        // Admission leaves the patient standing at the bed's
                        // floor spot, so the body itself is a reachable target;
                        // the kernel budgets body clearance for it.
                        target: ActionTarget::Entity(case.patient),
                        subject: None,
                        reservation: ReservationKey(format!(
                            "medical.treat_from_stock.{}",
                            case.id.0
                        )),
                        reservation_capacity: 1,
                        bucket: UtilityBucket::Important,
                        urgency: Normalized::new(0.75 + case.severity.get() * 0.2)
                            .expect("stock-treatment urgency is normalized"),
                        required_capability: JobCapability::new(MEDICAL_STOCK_CAPABILITY),
                        created_at: now,
                        deadline: None,
                        risk: Normalized::ZERO,
                        perform_seconds: STOCK_TREATMENT_SECONDS,
                        state: JobTicketState::Available,
                    })
                    .expect("the stock ticket id was just checked");
            }
            continue;
        }
        // A medic is already on their way with a dose. Sending somebody to the
        // counter as well would make the player brew for a solved case.
        if board.ticket(stock_ticket).is_some() {
            continue;
        }
        if board.ticket(case.request_ticket).is_some() {
            continue;
        }
        board
            .publish(JobTicket {
                id: case.request_ticket,
                domain: JobDomain::Medical,
                kind: format!("medical.request_treatment.{}", case.id.0),
                target: ActionTarget::Entity(case.patient),
                // The patient walks itself to the clinic; it needs no witness.
                subject: None,
                reservation: ReservationKey(format!("medical.request_treatment.{}", case.id.0)),
                reservation_capacity: 1,
                bucket: UtilityBucket::Important,
                urgency: Normalized::new(0.75 + case.severity.get() * 0.2)
                    .expect("treatment-request urgency is normalized"),
                required_capability: JobCapability::new(MEDICAL_REQUEST_CAPABILITY),
                created_at: now,
                deadline: Some(now + 90.0),
                risk: Normalized::ZERO,
                perform_seconds: 1.5,
                state: JobTicketState::Available,
            })
            .expect("a Medical case publishes at most one treatment-request ticket");
    }
}

/// A medic who reached the bedside doses the patient from the shelf.
///
/// The bottle is chosen *here*, at the bedside, not when the ticket was
/// published: two medics can set off for two patients on the strength of one
/// last dose, and only the first to arrive gets it. The second finds nothing,
/// the case stays `NeedsTreatment`, and the next publish sends it to the
/// counter. No reservation is needed because resolution is one system.
///
/// The dose goes through [`crate::orders::administer_dose`], the same judgement
/// a counter delivery gets, and the case moves on through
/// [`record_treatment_outcome`], the same rules. A bottle that fails its
/// patient is thrown out so nobody reaches for it again, and the dose's harm is
/// attributed to whoever donated it — staff acted on their label.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn treat_from_stock(
    mut commands: Commands,
    time: Res<Time>,
    mut completed: MessageReader<UtilityActionResolved>,
    mut board: ResMut<JobBoard>,
    mut cases: ResMut<MedicalCaseLedger>,
    intakes: Option<ResMut<super::aid::AidIntakes>>,
    db: Option<Res<crate::chem_data::ChemDb>>,
    shift: Option<Res<crate::orders::Shift>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
    mut exposures: MessageWriter<crate::chem_world::ChemicalExposure>,
    mut patients: Query<
        (&mut crate::body::Body, &mut crate::body::Bloodstream),
        With<MedicalPatient>,
    >,
    chemists: Query<(Entity, Option<&crate::player::PlayerAccount>), With<crate::player::Chemist>>,
) {
    let (Some(mut intakes), Some(db)) = (intakes, db) else {
        return;
    };
    for result in completed.read() {
        if result.key.action != UtilityActionId::PerformJob
            || result.result != ActionResult::Completed
        {
            continue;
        }
        let ticket_id = JobTicketId(result.key.target_key);
        let ours = board.ticket(ticket_id).is_some_and(|ticket| {
            ticket.required_capability == JobCapability::new(MEDICAL_STOCK_CAPABILITY)
                && ticket.state == JobTicketState::Completed(result.claim)
        });
        if !ours {
            continue;
        }
        let _ = board.take_completed(ticket_id, result.claim);

        let Some(case) = cases
            .iter()
            .find(|case| stock_ticket_id(case.id) == ticket_id)
            .cloned()
        else {
            continue;
        };
        if case.status != MedicalCaseStatus::NeedsTreatment {
            continue;
        }
        let Some(batch) =
            case_shelf_dose_for(&intakes, &db, &case, shift.as_deref(), knowledge.as_deref())
        else {
            continue;
        };
        let Ok((mut body, mut blood)) = patients.get_mut(case.patient) else {
            continue;
        };
        // Rebind saved contributions to the returning account, never to an
        // unrelated player who inherited the old transient entity id.
        let supplier = intakes.get(batch).and_then(|batch| {
            if let Some(account) = batch.contributor_account {
                chemists
                    .iter()
                    .find(|(_, player)| player.is_some_and(|player| player.0 == account))
                    .map(|(entity, _)| entity)
            } else {
                chemists
                    .contains(batch.provenance.contributor)
                    .then_some(batch.provenance.contributor)
            }
        });
        let Ok(dose) = intakes.take_dose(batch, Units::whole(TREATMENT_DOSE)) else {
            continue;
        };
        let (_, route) = treatment_reagent(case.kind);
        let outcome = crate::orders::administer_dose(
            dose,
            route,
            supplier,
            case.patient,
            true,
            &mut body,
            &mut blood,
            &db,
            &mut exposures,
        );
        if !outcome.is_clean_help() {
            // Already `Used` if that was the last of it, which is fine.
            let _ = intakes.advance(batch, super::aid::AidState::Disposed);
        }
        let baseline = Some(treatment_damage(case.kind, &body, Some(&blood)));
        let active_case = cases
            .cases
            .get_mut(&case.id)
            .expect("the stock-treated case still exists");
        active_case.treatment_attempts = active_case.treatment_attempts.saturating_add(1);
        super::work_trace::applied(&mut commands, result);
        record_treatment_outcome(
            active_case,
            result.agent,
            outcome.is_clean_help(),
            baseline,
            time.elapsed_secs(),
        );
    }
}

/// Captures the exact actor and action instance chosen by utility selection.
/// The actual order recall starts next frame, after generic action cleanup has
/// removed the actor's finished `CurrentAction` and travel state.
fn capture_completed_treatment_request(
    mut commands: Commands,
    mut completed: MessageReader<UtilityActionResolved>,
    cases: Res<MedicalCaseLedger>,
    board: Res<JobBoard>,
) {
    for result in completed.read() {
        if result.key.action != UtilityActionId::PerformJob
            || result.result != ActionResult::Completed
        {
            continue;
        }
        let ticket_id = JobTicketId(result.key.target_key);
        let Some(ticket) = board.ticket(ticket_id) else {
            continue;
        };
        if ticket.domain != JobDomain::Medical
            || ticket.required_capability != JobCapability::new(MEDICAL_REQUEST_CAPABILITY)
            || ticket.state != JobTicketState::Completed(result.claim)
        {
            continue;
        }
        let Some(case_id) = cases.case_for_request_ticket(ticket_id) else {
            continue;
        };
        if cases
            .get(case_id)
            .is_none_or(|case| case.status != MedicalCaseStatus::NeedsTreatment)
        {
            continue;
        }
        commands
            .entity(result.agent)
            .insert(PendingMedicalRequestStart {
                case: case_id,
                ticket: ticket_id,
                claim: result.claim,
            });
    }
}

/// Complex cases enter the same conversation and physical handoff pipeline as
/// every other Chemistry request. The requester is the actor selected by the
/// shared utility/job system, not a hardcoded name chosen by the case adapter.
#[allow(clippy::too_many_arguments)]
fn start_pending_medical_requests(
    mut commands: Commands,
    time: Res<Time>,
    db: Res<crate::chem_data::ChemDb>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut board: ResMut<JobBoard>,
    mut intake: Intake,
    mut residents: AvailableResidents,
    starts: Query<(Entity, &PendingMedicalRequestStart), Without<CurrentAction>>,
    patients: Query<(&Transform, &CrewMember), With<MedicalPatient>>,
    shift: Option<Res<crate::orders::Shift>>,
    knowledge: Option<Res<crate::knowledge::Knowledge>>,
) {
    for (selected_requester, start) in &starts {
        let Some(case) = cases.get(start.case).cloned() else {
            board.cancel(start.ticket);
            commands
                .entity(selected_requester)
                .remove::<PendingMedicalRequestStart>();
            continue;
        };
        if case.status != MedicalCaseStatus::NeedsTreatment {
            board.cancel(start.ticket);
            commands
                .entity(selected_requester)
                .remove::<PendingMedicalRequestStart>();
            continue;
        }
        let Ok((patient_at, patient_member)) = patients.get(case.patient) else {
            continue;
        };
        let Ok((_, requester_member, ..)) = residents.get_mut(selected_requester) else {
            defer_treatment_request(
                &mut commands,
                &mut board,
                &mut cases,
                selected_requester,
                start,
                time.elapsed_secs(),
                ConsequenceFailure::HandoffFailed,
            );
            continue;
        };
        let requester_name = requester_member.name.clone();
        let requester_role = requester_member.role.clone();

        let mut retry = Timer::from_seconds(0.0, TimerMode::Once);
        let Some(context) = intake.admit(
            RequestSource::MedicalCase,
            &requester_name,
            &mut retry,
            false,
        ) else {
            defer_treatment_request(
                &mut commands,
                &mut board,
                &mut cases,
                selected_requester,
                start,
                time.elapsed_secs(),
                ConsequenceFailure::QueueFull,
            );
            continue;
        };
        let recalled = recall_resident_for_order(
            &mut commands,
            &mut residents,
            &requester_name,
            &requester_role,
            0.0,
        );
        if recalled != Some(selected_requester) {
            intake.cancel_admission(&requester_name);
            defer_treatment_request(
                &mut commands,
                &mut board,
                &mut cases,
                selected_requester,
                start,
                time.elapsed_secs(),
                ConsequenceFailure::HandoffFailed,
            );
            continue;
        }
        if board.take_completed(start.ticket, start.claim).is_err() {
            intake.cancel_admission(&requester_name);
            commands
                .entity(selected_requester)
                .remove::<PendingMedicalRequestStart>();
            continue;
        }

        // What to ask for comes from `station.medical.ron`: the most serious
        // tier this patient's injury and this career warrant. The request is
        // grounded twice over — a real casualty, and a plea that names them.
        let (_, route) = treatment_reagent(case.kind);
        let tier = chosen_tier(&case, shift.as_deref(), knowledge.as_deref(), Some(&db));
        let wanted_potency = tier
            .filter(|tier| !tier.exact)
            .map_or(0, |tier| db.reagents.get(db.reagent(&tier.reagent)).potency);
        let order = match tier {
            Some(tier) => {
                let reagent = db.reagent(&tier.reagent);
                Order {
                    reagent,
                    specific: tier.exact,
                    minimum_purity: tier.minimum_purity,
                    amount: crate::orders::deliverable_amount(
                        &db,
                        reagent,
                        Units::whole(tier.amount),
                    ),
                    plea: tier.plea_for(&patient_member.name),
                    patience: TREATMENT_PATIENCE_SECONDS * tier.patience_scale.max(0.25),
                    waited: 0.0,
                    // Judged by what the patient's body needs, not by shelf
                    // heading: anything that treats it is right.
                    remedy: TreatedInjury::of(case.kind)
                        .filter(|_| !tier.exact)
                        .map(|injury| crate::orders::Remedy::Treat(injury.need())),
                        preferred_form: None,
                }
            }
            // Only reachable for an injury kind the table does not cover,
            // which `medical_incident` already keeps out of this path.
            None => Order {
                reagent: db.reagent(treatment_reagent(case.kind).0),
                specific: false,
                minimum_purity: 0.0,
                amount: Units::whole(TREATMENT_ORDER_AMOUNT),
                plea: format!(
                    "{} needs treatment in Medical. I will carry it back and use it on them.",
                    patient_member.name
                ),
                patience: 180.0,
                waited: 0.0,
                remedy: None,
                preferred_form: None,
            },
        };
        super::work_trace::applied(
            &mut commands,
            &UtilityActionResolved {
                agent: selected_requester,
                key: super::ActionKey {
                    action: UtilityActionId::PerformJob,
                    target_key: start.ticket.0,
                },
                claim: start.claim,
                result: ActionResult::Completed,
            },
        );
        commands.entity(selected_requester).insert((
            PendingOrder::new(order, context),
            OrderUse::medical(
                case.patient,
                Some(case.source_entity),
                patient_at.translation,
                route,
                Units::whole(TREATMENT_DOSE),
            )
            .wanting_potency(wanted_potency)
            .returning_to_stock(
                TreatedInjury::of(case.kind)
                    .expect("supported medical case")
                    .need(),
            ),
            MedicalTreatmentRequester { case: start.case },
            Interactable::new(format!("{requester_name} - treatment request")),
        ));
        commands
            .entity(selected_requester)
            .remove::<PendingMedicalRequestStart>();

        let active_case = cases
            .cases
            .get_mut(&start.case)
            .expect("the treatment case still exists");
        active_case.status = MedicalCaseStatus::TreatmentRequested {
            requester: selected_requester,
        };
        active_case.treatment_attempts = active_case.treatment_attempts.saturating_add(1);
    }
}

/// The completed request could not reach the counter. Withdraw the ticket and
/// let `publish_treatment_request_jobs` post a fresh one after a backoff,
/// rather than reopening it for the next medic to walk into the same wall.
/// The case itself is untouched and stays `NeedsTreatment`.
fn defer_treatment_request(
    commands: &mut Commands,
    board: &mut JobBoard,
    cases: &mut MedicalCaseLedger,
    requester: Entity,
    start: &PendingMedicalRequestStart,
    now: f32,
    reason: ConsequenceFailure,
) {
    let _ = board.take_completed(start.ticket, start.claim);
    if let Some(case) = cases.cases.get_mut(&start.case) {
        case.next_request_at = now + COUNTER_BUSY_RETRY_SECONDS;
    }
    super::work_trace::prevented(
        commands,
        &UtilityActionResolved {
            agent: requester,
            key: super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: start.ticket.0,
            },
            claim: start.claim,
            result: ActionResult::Completed,
        },
        reason,
    );
    commands
        .entity(requester)
        .remove::<PendingMedicalRequestStart>();
}

/// Converts arrival-side chemistry facts into Medical state. A merely accepted
/// order is not a cure: contaminated, illicit, overdosed, empty, or missing-
/// target applications keep the incident open and can exhaust retries.
fn observe_treatment_fulfillments(
    mut commands: Commands,
    time: Res<Time>,
    mut applied: MessageReader<FulfillmentApplied>,
    mut cases: ResMut<MedicalCaseLedger>,
    patients: Query<(&crate::body::Body, Option<&crate::body::Bloodstream>), With<MedicalPatient>>,
) {
    for report in applied.read() {
        let Some(source) = report.source else {
            continue;
        };
        let Some(case_id) = cases
            .cases
            .values()
            .find(|case| case.source_entity == source)
            .map(|case| case.id)
        else {
            continue;
        };
        let Some(snapshot) = cases.get(case_id).cloned() else {
            continue;
        };
        if snapshot.patient != report.beneficiary
            || !matches!(
                snapshot.status,
                MedicalCaseStatus::TreatmentRequested { requester }
                    if requester == report.carrier
            )
        {
            continue;
        }

        commands
            .entity(report.carrier)
            .remove::<MedicalTreatmentRequester>();
        let clean_helpful_application = report.result == FulfillmentApplicationResult::Applied
            && report.helpful
            && !report.harmful
            && !report.illicit
            && !report.overdose;
        let baseline = patients
            .get(snapshot.patient)
            .ok()
            .map(|(body, blood)| treatment_damage(snapshot.kind, body, blood));
        let active_case = cases
            .cases
            .get_mut(&case_id)
            .expect("the treatment case still exists");
        record_treatment_outcome(
            active_case,
            report.carrier,
            clean_helpful_application,
            baseline,
            time.elapsed_secs(),
        );
    }
}

/// Moves a case on after one treatment attempt, however it was administered.
///
/// Shared by the counter delivery and the Medical shelf so both obey the same
/// rules: a clean, helpful dose starts the observation window (the case only
/// resolves once the damage actually falls), anything else retries, and the
/// attempt cap escalates rather than looping forever.
fn record_treatment_outcome(
    case: &mut MedicalCase,
    carrier: Entity,
    clean_helpful_application: bool,
    baseline: Option<Units>,
    now: f32,
) {
    if clean_helpful_application {
        case.status = MedicalCaseStatus::RecoveringFromTreatment { requester: carrier };
        case.treatment_baseline_damage = baseline;
        case.treatment_observation_elapsed = 0.0;
    } else if case.treatment_attempts >= MAX_TREATMENT_ATTEMPTS {
        case.status = MedicalCaseStatus::Escalated;
    } else {
        case.status = MedicalCaseStatus::NeedsTreatment;
        case.next_request_at = now + TREATMENT_REQUEST_RETRY_SECONDS;
    }
}

#[allow(clippy::type_complexity)]
fn recover_linked_treatments(
    mut commands: Commands,
    time: Res<Time>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut incidents: ResMut<IncidentLedger>,
    mut reservations: ResMut<ReservationBook>,
    mut resolved: MessageWriter<IncidentResolved>,
    mut patients: Query<(
        Entity,
        Option<&CrewMember>,
        &MedicalPatient,
        &InpatientCare,
        &crate::body::Body,
        Option<&crate::body::Bloodstream>,
        &mut ControlOwner,
        &mut LocomotionOwner,
        &mut NpcActivity,
        &mut NpcPosture,
        Has<ReturnedOnDischarge>,
        Has<BroughtInCustody>,
    )>,
) {
    for (
        entity,
        member,
        patient,
        care,
        body,
        blood,
        mut owner,
        mut locomotion,
        mut activity,
        mut posture,
        returned,
        in_custody,
    ) in &mut patients
    {
        let Some(snapshot) = cases.get(patient.case).cloned() else {
            continue;
        };
        if !matches!(
            snapshot.status,
            MedicalCaseStatus::RecoveringFromTreatment { .. }
        ) {
            continue;
        }
        let current_damage = treatment_damage(snapshot.kind, body, blood);
        let improved = snapshot
            .treatment_baseline_damage
            .is_some_and(|baseline| current_damage < baseline);
        if !improved {
            let active_case = cases
                .cases
                .get_mut(&patient.case)
                .expect("the treatment case still exists");
            active_case.treatment_observation_elapsed += time.delta_secs();
            if active_case.treatment_observation_elapsed >= TREATMENT_OBSERVATION_SECONDS {
                active_case.treatment_baseline_damage = None;
                active_case.treatment_observation_elapsed = 0.0;
                if active_case.treatment_attempts >= MAX_TREATMENT_ATTEMPTS {
                    active_case.status = MedicalCaseStatus::Escalated;
                } else {
                    active_case.status = MedicalCaseStatus::NeedsTreatment;
                    active_case.next_request_at =
                        time.elapsed_secs() + TREATMENT_REQUEST_RETRY_SECONDS;
                }
            }
            continue;
        }

        if body.0.collapsed || blood.is_some_and(|blood| blood.0.incapacitated()) {
            let active_case = cases
                .cases
                .get_mut(&patient.case)
                .expect("the treatment case still exists");
            active_case.treatment_baseline_damage = None;
            active_case.treatment_observation_elapsed = 0.0;
            if active_case.treatment_attempts >= MAX_TREATMENT_ATTEMPTS {
                active_case.status = MedicalCaseStatus::Escalated;
            } else {
                active_case.status = MedicalCaseStatus::NeedsTreatment;
                active_case.next_request_at = time.elapsed_secs() + TREATMENT_REQUEST_RETRY_SECONDS;
            }
            continue;
        }

        resolve_case_incidents(&snapshot, &mut incidents, &mut resolved);
        let active_case = cases
            .cases
            .get_mut(&patient.case)
            .expect("the treatment case still exists");
        active_case.status = MedicalCaseStatus::Resolved;
        active_case.bed_claim = None;
        reservations.release_owner(care.bed_claim);
        commands.entity(snapshot.source_entity).despawn();
        discharge(
            &mut commands,
            entity,
            member,
            returned,
            in_custody,
            &mut owner,
            &mut locomotion,
            &mut activity,
            &mut posture,
        );
    }
}

/// Reopens a case when its conversation/order vanished before producing an
/// arrival-side outcome. This closes the gap between order expiry and the
/// Medical state machine without introducing a second request queue.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn repair_interrupted_medical_cases(
    mut commands: Commands,
    time: Res<Time>,
    mut cases: ResMut<MedicalCaseLedger>,
    mut incidents: ResMut<IncidentLedger>,
    mut board: ResMut<JobBoard>,
    mut reservations: ResMut<ReservationBook>,
    mut resolved: MessageWriter<IncidentResolved>,
    living: Query<()>,
    mut responders: Query<
        (
            Option<&MedicalTransportTask>,
            &mut ControlOwner,
            &mut LocomotionOwner,
            &mut NpcActivity,
            Option<&crate::body::Body>,
            Option<&crate::body::Bloodstream>,
            Option<&mut SuspendedUtilityControl>,
        ),
        (With<UtilityAgent>, Without<MedicalPatient>),
    >,
    requesters: Query<
        (Has<PendingOrder>, Has<Order>, Has<CarryingFulfillment>),
        With<MedicalTreatmentRequester>,
    >,
    mut patients: Query<(
        &MedicalPatient,
        Option<&TransportedPatient>,
        &mut NpcActivity,
        &mut NpcPosture,
    )>,
) {
    let case_ids: Vec<_> = cases.active().map(|case| case.id).collect();
    for case_id in case_ids {
        let Some(snapshot) = cases.get(case_id).cloned() else {
            continue;
        };

        if living.get(snapshot.patient).is_err() {
            if let Some(claim) = snapshot.bed_claim {
                reservations.release_owner(claim);
            }
            board.cancel(snapshot.response_ticket);
            board.cancel(snapshot.request_ticket);
            board.cancel(stock_ticket_id(snapshot.id));
            resolve_case_incidents(&snapshot, &mut incidents, &mut resolved);
            if let Ok(mut source) = commands.get_entity(snapshot.source_entity) {
                source.despawn();
            }
            if let MedicalCaseStatus::TreatmentRequested { requester } = snapshot.status {
                if let Ok(mut requester) = commands.get_entity(requester) {
                    requester.remove::<MedicalTreatmentRequester>();
                }
            }
            let case = cases
                .cases
                .get_mut(&case_id)
                .expect("the missing-patient case still exists");
            case.status = MedicalCaseStatus::Resolved;
            case.bed_claim = None;
            continue;
        }

        if let MedicalCaseStatus::Transporting { responder, .. } = snapshot.status {
            let mut transport_is_live = false;
            let mut remove_medical_errand = false;
            if let Ok((
                transport,
                mut owner,
                mut locomotion,
                mut activity,
                body,
                blood,
                suspended,
            )) = responders.get_mut(responder)
            {
                transport_is_live = transport.is_some_and(|transport| transport.case == case_id)
                    && *owner == ControlOwner::MedicalTransport
                    && *locomotion == LocomotionOwner::MedicalTransport
                    && !body.is_some_and(|body| body.0.collapsed)
                    && !blood.is_some_and(|blood| blood.0.incapacitated());
                if !transport_is_live {
                    let suspended_medical = suspended
                        .as_deref()
                        .is_some_and(|suspended| suspended.owner == ControlOwner::MedicalTransport);
                    remove_medical_errand = *owner == ControlOwner::MedicalTransport
                        || *locomotion == LocomotionOwner::MedicalTransport
                        || suspended_medical;
                    match *owner {
                        ControlOwner::MedicalTransport => {
                            if try_handoff(
                                &mut owner,
                                ControlOwner::MedicalTransport,
                                ControlOwner::UtilityAction,
                            )
                            .is_ok()
                            {
                                *locomotion = LocomotionOwner::None;
                                *activity = NpcActivity::Idle;
                            }
                        }
                        ControlOwner::Incapacitated => {
                            if let Some(mut suspended) = suspended {
                                if suspended.owner == ControlOwner::MedicalTransport {
                                    suspended.owner = ControlOwner::UtilityAction;
                                    suspended.locomotion = LocomotionOwner::None;
                                }
                            }
                        }
                        _ if *locomotion == LocomotionOwner::MedicalTransport => {
                            *locomotion = LocomotionOwner::None;
                        }
                        _ => {}
                    }
                }
            }
            if !transport_is_live {
                if let Ok(mut responder_commands) = commands.get_entity(responder) {
                    responder_commands.remove::<MedicalTransportTask>();
                    if remove_medical_errand {
                        responder_commands.remove::<Errand>();
                    }
                }
                if let Some(claim) = snapshot.bed_claim {
                    reservations.release_owner(claim);
                }
                if let Ok((patient, passenger, mut activity, mut posture)) =
                    patients.get_mut(snapshot.patient)
                {
                    if patient.case == case_id
                        && passenger.is_some_and(|passenger| passenger.responder == responder)
                    {
                        *activity = NpcActivity::Helping;
                        *posture = NpcPosture::Standing;
                        commands
                            .entity(snapshot.patient)
                            .remove::<TransportedPatient>();
                    }
                }
                let case = cases
                    .cases
                    .get_mut(&case_id)
                    .expect("the interrupted transport case still exists");
                case.status = MedicalCaseStatus::AwaitingResponder;
                case.bed_claim = None;
            }
            continue;
        }

        if let MedicalCaseStatus::TreatmentRequested { requester } = snapshot.status {
            let request_is_live = requesters
                .get(requester)
                .is_ok_and(|(pending, accepted, carrying)| pending || accepted || carrying);
            if request_is_live {
                continue;
            }
            if let Ok(mut entity) = commands.get_entity(requester) {
                entity.remove::<MedicalTreatmentRequester>();
            }
            let case = cases
                .cases
                .get_mut(&case_id)
                .expect("the interrupted request case still exists");
            if case.treatment_attempts >= MAX_TREATMENT_ATTEMPTS {
                case.status = MedicalCaseStatus::Escalated;
            } else {
                case.status = MedicalCaseStatus::NeedsTreatment;
                case.next_request_at = time.elapsed_secs() + TREATMENT_REQUEST_RETRY_SECONDS;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utility_ai::NpcJobProfile;

    fn medical_profile(name: &str) -> Option<NpcJobProfile> {
        MEDICAL_ROSTER.profile_for(name)
    }
    use crate::body::{Bloodstream, Body};
    use crate::crew::{CrewPosts, ErrandResolved};
    use crate::utility_ai::{
        begin_reference_actions, consume_utility_arrivals, perform_reference_actions,
        resolve_reference_actions, select_reference_actions, sync_utility_incapacity,
        tick_current_actions, UtilityDecisionLog,
    };

    /// Builds an app with only the report-to-incident system.
    fn report_filing_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<IncidentLedger>()
            .add_message::<super::super::reports::CasualtyReported>()
            .add_message::<IncidentCreated>()
            .add_systems(Update, open_cases_from_reports);
        app
    }

    fn file_report(app: &mut App, reporter: Entity, subject: Entity) {
        app.world_mut()
            .write_message(super::super::reports::CasualtyReported {
                reporter,
                subject,
                at: Vec3::ZERO,
                confidence: 0.9,
            });
        app.update();
    }

    fn spawn_collapsed(app: &mut App) -> Entity {
        let mut body = Body::default();
        body.0.collapsed = true;
        app.world_mut().spawn((body, Bloodstream::default())).id()
    }

    /// A report about a body that is genuinely down opens a case; one about
    /// somebody who has since got up does not.
    ///
    /// The walk takes real time, so a stale report is the ordinary case rather
    /// than an edge case. Without the second half a station would accumulate
    /// Medical cases for everyone who ever stumbled and recovered — and
    /// falsification confirmed nothing else pins it.
    #[test]
    fn a_report_opens_a_case_only_while_the_subject_is_actually_down() {
        let mut app = report_filing_app();
        let reporter = app.world_mut().spawn_empty().id();
        let victim = spawn_collapsed(&mut app);
        file_report(&mut app, reporter, victim);
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .active_for(victim)
                .count(),
            1,
            "a witness reporting a real casualty must open a case"
        );

        let mut app = report_filing_app();
        let reporter = app.world_mut().spawn_empty().id();
        let fine = app
            .world_mut()
            .spawn((Body::default(), Bloodstream::default()))
            .id();
        file_report(&mut app, reporter, fine);
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .active_for(fine)
                .count(),
            0,
            "a stale report about someone who got up must not open a case"
        );
    }

    /// A half-glimpsed report is worth saying but not worth a case file.
    ///
    /// Confidence decays during the walk, so the number that matters is what
    /// the witness still believed on arrival — not what sent them.
    #[test]
    fn an_unsure_report_is_passed_on_without_opening_a_case() {
        let mut app = report_filing_app();
        let reporter = app.world_mut().spawn_empty().id();
        let victim = spawn_collapsed(&mut app);
        app.world_mut()
            .write_message(super::super::reports::CasualtyReported {
                reporter,
                subject: victim,
                at: Vec3::ZERO,
                // Above `WORTH_REPORTING`, below `CONFIDENT_ENOUGH_TO_FILE`:
                // worth crossing the room for, not worth a patient.
                confidence: 0.4,
            });
        app.update();

        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .active_for(victim)
                .count(),
            0,
            "an unsure witness must not commit Medical to a case on their own"
        );
    }

    /// A collapsed body does not file its own report.
    #[test]
    fn a_casualty_cannot_be_its_own_reporter() {
        let mut app = report_filing_app();
        let victim = spawn_collapsed(&mut app);
        file_report(&mut app, victim, victim);

        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .active_for(victim)
                .count(),
            0,
            "someone on the floor is not walking over to report themselves"
        );
    }

    /// The reporter is a witness, not a cause.
    ///
    /// Recording them as the incident's source would make raising the alarm
    /// look like guilt — and `interviews` reads exactly that field when
    /// deciding who to name.
    #[test]
    fn filing_a_report_never_attributes_the_incident_to_the_reporter() {
        let mut app = report_filing_app();
        let reporter = app.world_mut().spawn_empty().id();
        let victim = spawn_collapsed(&mut app);
        file_report(&mut app, reporter, victim);

        let ledger = app.world().resource::<IncidentLedger>();
        let incident = ledger
            .active_for(victim)
            .next()
            .expect("the case was opened");
        assert_eq!(
            incident.source, None,
            "the person who raised the alarm must not be recorded as its cause"
        );
        assert_eq!(incident.subject, victim);
    }

    #[test]
    fn a_chemist_discovering_the_changeling_victim_brings_a_distant_medic() {
        let (mut app, patient, responder) = crate::changeling::discovery_app();
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: -60.0,
                max_x: 60.0,
                min_z: -60.0,
                max_z: 60.0,
            },
            None,
        );
        app.init_resource::<CrewPosts>()
            .init_resource::<crate::crew::Departments>()
            .init_resource::<ReservationBook>()
            .init_resource::<UtilityDecisionLog>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<ErrandResolved>()
            .add_message::<UtilityActionResolved>()
            .add_message::<IncidentCreated>()
            .add_message::<super::super::Stimulus>()
            .add_systems(
                Update,
                (
                    tick_current_actions,
                    open_cases_from_reports,
                    open_cases_from_incidents,
                    publish_medical_response_jobs,
                    select_reference_actions,
                    begin_reference_actions,
                    crate::crew::run_errands,
                    consume_utility_arrivals,
                    perform_reference_actions,
                    resolve_reference_actions,
                    begin_medical_transport,
                )
                    .chain(),
            );
        app.world_mut().resource_mut::<UtilitySpots>().insert(
            MEDICAL_BEDS[0],
            Vec3::new(3.0, 0.0, 0.0),
            1,
        );
        app.world_mut()
            .entity_mut(responder)
            .insert(medical_profile("Dr. Vance").unwrap());
        assert!(app
            .world()
            .get::<super::super::NpcMemory>(responder)
            .unwrap()
            .best_about(patient, super::super::StimulusKind::Casualty, 0.5)
            .is_none());

        // No perception pass or injected report: the chemist's actual discovery
        // must tell the doctor, file the case, and permit the response ticket.
        for _ in 0..300 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            if app.world().get::<MedicalTransportTask>(responder).is_some() {
                break;
            }
        }
        let cases: Vec<_> = app
            .world()
            .resource::<MedicalCaseLedger>()
            .active()
            .collect();
        assert_eq!(cases.len(), 1, "the discovery files exactly one case");
        assert_eq!(cases[0].patient, patient);
        assert!(
            matches!(cases[0].status,
            MedicalCaseStatus::Transporting { responder: who, .. } if who == responder),
            "the distant doctor reaches and collects the victim: {:?}",
            cases[0].status
        );
        assert!(
            app.world()
                .resource::<crate::changeling::ChangelingState>()
                .0
                .as_ref()
                .unwrap()
                .victim_found
        );
        assert!(
            app.world().resource::<Time>().elapsed_secs() < UNANSWERED_ALARM_SECONDS,
            "the radio report brings help before the fallback alarm"
        );
    }

    #[test]
    fn medical_responder_escorts_the_exact_casualty_to_a_reserved_bed() {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        app.init_resource::<Time>()
            .init_resource::<CrewPosts>()
            .init_resource::<crate::crew::Departments>()
            .init_resource::<ReservationBook>()
            .init_resource::<UtilityDecisionLog>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<ErrandResolved>()
            .add_message::<UtilityActionResolved>()
            .add_message::<IncidentResolved>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    sync_utility_incapacity,
                    tick_current_actions,
                    tick_inpatient_care,
                    open_cases_from_incidents,
                    // A response ticket names its patient, so a responder must
                    // actually perceive the casualty before it may answer. Dr.
                    // Vance stands two metres away and does.
                    crate::utility_ai::perception::witness_stimuli,
                    publish_medical_response_jobs,
                    select_reference_actions,
                    ApplyDeferred,
                    begin_reference_actions,
                    ApplyDeferred,
                    crate::crew::run_errands,
                    consume_utility_arrivals,
                    follow_medical_transport,
                    finish_medical_transport,
                    perform_reference_actions,
                    resolve_reference_actions,
                    begin_medical_transport,
                    ApplyDeferred,
                )
                    .chain(),
            );
        app.world_mut().resource_mut::<UtilitySpots>().insert(
            MEDICAL_BEDS[0],
            Vec3::new(3.0, 0.0, 0.0),
            1,
        );
        app.world_mut().resource_mut::<UtilitySpots>().insert(
            MEDICAL_BEDS[1],
            Vec3::new(3.0, 0.0, 2.0),
            1,
        );

        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(7, 0)),
            ))
            .id();
        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .apply(chem_sim::Damage::of(
                chem_sim::DamageKind::Burn,
                chem_sim::Units::whole(18),
            ));
        let responder = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Dr. Vance".into(),
                    role: "Medical".into(),
                },
                Transform::from_xyz(-4.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(11, 0)),
                medical_profile("Dr. Vance").unwrap(),
            ))
            .id();
        let incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                Vec3::new(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Normalized::new(0.35).unwrap(),
                0.0,
            )
            .unwrap();

        for _ in 0..500 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            if app.world().get::<MedicalTransportTask>(responder).is_some() {
                break;
            }
        }
        assert!(
            app.world().get::<MedicalTransportTask>(responder).is_some(),
            "the responder never began the transport leg",
        );
        app.world_mut()
            .get_mut::<Body>(responder)
            .unwrap()
            .0
            .collapsed = true;
        let paused_at = app.world().get::<Transform>(responder).unwrap().translation;
        for _ in 0..10 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
        }
        assert_eq!(
            app.world().get::<Transform>(responder).unwrap().translation,
            paused_at,
            "a collapsed responder must not keep dragging the patient",
        );
        assert!(app.world().get::<MedicalTransportTask>(responder).is_some());
        assert!(app.world().get::<Errand>(responder).is_some());
        assert_eq!(
            app.world().get::<ControlOwner>(responder),
            Some(&ControlOwner::Incapacitated),
        );
        app.world_mut()
            .get_mut::<Body>(responder)
            .unwrap()
            .0
            .collapsed = false;

        let mut observed_laying_in_bed = false;
        let mut observed_patient_owned_bed = false;
        for _ in 0..2_000 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
            observed_laying_in_bed |= app.world().get::<NpcPosture>(patient)
                == Some(&NpcPosture::Lying)
                && app.world().get::<InpatientCare>(patient).is_some();
            observed_patient_owned_bed |= app.world().resource::<ReservationBook>().is_reserved_by(
                &ReservationKey(format!("utility.spot.{}", MEDICAL_BEDS[0])),
                ReservationOwner {
                    agent: patient,
                    action_instance: TRANSPORT_INSTANCE_PREFIX ^ incident.0,
                },
            );
            if app
                .world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(incident.0))
                .is_some_and(|case| case.status == MedicalCaseStatus::NeedsTreatment)
            {
                break;
            }
        }

        let case_debug = app
            .world()
            .resource::<MedicalCaseLedger>()
            .get(MedicalCaseId(incident.0))
            .cloned();
        let tickets_debug: Vec<_> = app.world().resource::<JobBoard>().iter().cloned().collect();
        assert!(
            observed_laying_in_bed,
            "the patient never occupied a bed; case={case_debug:?}, tickets={tickets_debug:?}, patient_at={:?}, patient_owner={:?}, responder_at={:?}, responder_owner={:?}, responder_errand={}, transport_task={}",
            app.world().get::<Transform>(patient),
            app.world().get::<ControlOwner>(patient),
            app.world().get::<Transform>(responder),
            app.world().get::<ControlOwner>(responder),
            app.world().get::<Errand>(responder).is_some(),
            app.world().get::<MedicalTransportTask>(responder).is_some(),
        );
        assert!(
            observed_patient_owned_bed,
            "the admitted patient must own the bed after responder handoff",
        );
        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(incident.0))
                .unwrap()
                .status,
            MedicalCaseStatus::NeedsTreatment,
        );
        assert_eq!(
            app.world().get::<Body>(patient).unwrap().0.damage.burn,
            chem_sim::Units::whole(18),
            "admission must not heal burns without consuming medicine",
        );
        assert_eq!(
            app.world().get::<ControlOwner>(patient),
            Some(&ControlOwner::MedicalTransport),
        );
        assert_eq!(
            app.world().get::<NpcPosture>(patient),
            Some(&NpcPosture::Lying),
        );
        assert_eq!(
            app.world().get::<ControlOwner>(responder),
            Some(&ControlOwner::UtilityAction),
        );
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            1,
            "the patient keeps the bed while waiting for medicine",
        );
        assert!(app.world().resource::<JobBoard>().is_empty());
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Active,
        );
    }

    #[test]
    fn a_full_counter_withdraws_the_request_and_backs_off_instead_of_reopening_it() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<JobBoard>()
            .add_message::<UtilityActionResolved>()
            .add_message::<super::super::UtilityConsequenceResolved>()
            .init_resource::<super::super::UtilityConsequenceLedger>()
            .init_resource::<crate::order_intake::IntakeState>()
            .insert_resource(crate::chem_data::ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_systems(
                Update,
                (
                    publish_treatment_request_jobs,
                    capture_completed_treatment_request,
                    ApplyDeferred,
                    start_pending_medical_requests,
                    ApplyDeferred,
                )
                    .chain(),
            );

        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(4.0, crate::crew::BODY_OFFSET, 2.0),
                MedicalPatient {
                    case: MedicalCaseId(41),
                },
            ))
            .id();
        let source = app
            .world_mut()
            .spawn(MedicalCaseSource(MedicalCaseId(41)))
            .id();
        let requester = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Loader Bell".into(),
                    role: "Cargo".into(),
                },
                Body::default(),
                Bloodstream::default(),
                Ambient::new(30.0),
                StationResident,
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(99, 0)),
                NpcJobProfile::new(
                    JobDomain::Cargo,
                    super::super::NarrativeTier::Support,
                    [
                        JobCapability::new("cargo.operations"),
                        JobCapability::new(MEDICAL_REQUEST_CAPABILITY),
                    ],
                )
                .with_cross_training([JobDomain::Medical]),
            ))
            .id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                MedicalCaseId(41),
                MedicalCase {
                    id: MedicalCaseId(41),
                    incident: super::super::IncidentId(41),
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.65).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(401),
                    request_ticket: JobTicketId(402),
                    status: MedicalCaseStatus::NeedsTreatment,
                    source_entity: source,
                    bed_claim: None,
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );

        // Two customers already wait at the counter, which is the intake's
        // limit. This is what the live run hit: every medic who walked the
        // request over found the queue full.
        let db = app.world().resource::<crate::chem_data::ChemDb>();
        let waiting_order = Order {
            reagent: db.reagent("dermaline"),
            specific: false,
            minimum_purity: 0.0,
            amount: Units::whole(5),
            plea: "waiting".into(),
            patience: 600.0,
            waited: 0.0,
            remedy: None,
            preferred_form: None,
        };
        for (index, name) in ["Waiting One", "Waiting Two"].into_iter().enumerate() {
            app.world_mut().spawn((
                CrewMember {
                    name: name.into(),
                    role: "Service".into(),
                },
                PendingOrder::new(
                    waiting_order.clone(),
                    RequestContext {
                        id: index as u64 + 1,
                        source: RequestSource::MedicalCase,
                        campaign: None,
                        greeting: crate::order_intake::GreetingKind::Ordinary,
                        step: None,
                    },
                ),
            ));
        }

        app.update();
        let claim = ReservationOwner {
            agent: requester,
            action_instance: 55,
        };
        app.world_mut()
            .resource_mut::<JobBoard>()
            .claim(JobTicketId(402), claim)
            .unwrap();
        app.world_mut()
            .resource_mut::<JobBoard>()
            .resolve(JobTicketId(402), claim, ActionResult::Completed)
            .unwrap();
        app.world_mut().write_message(UtilityActionResolved {
            agent: requester,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: 402,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();

        assert!(
            app.world().get::<PendingOrder>(requester).is_none(),
            "a full counter cannot take the request"
        );
        assert!(
            app.world()
                .resource::<JobBoard>()
                .ticket(JobTicketId(402))
                .is_none(),
            "the request is withdrawn, not reopened for the next medic to walk into the same queue"
        );
        let acknowledged: Vec<_> = app
            .world()
            .resource::<super::super::UtilityConsequenceLedger>()
            .entries(requester)
            .map(|entry| entry.result)
            .collect();
        assert_eq!(
            acknowledged,
            vec![super::super::ConsequenceResult::Prevented(
                ConsequenceFailure::QueueFull
            )],
            "the log must say why the walk achieved nothing"
        );
        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(41))
                .unwrap()
                .status,
            MedicalCaseStatus::NeedsTreatment,
            "the patient still needs treatment"
        );

        // Not reposted before the backoff...
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(
                COUNTER_BUSY_RETRY_SECONDS * 0.5,
            ));
        app.update();
        assert!(app
            .world()
            .resource::<JobBoard>()
            .ticket(JobTicketId(402))
            .is_none());

        // ...and reposted once it has passed.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(
                COUNTER_BUSY_RETRY_SECONDS,
            ));
        app.update();
        assert_eq!(
            app.world()
                .resource::<JobBoard>()
                .ticket(JobTicketId(402))
                .map(|ticket| ticket.state),
            Some(JobTicketState::Available),
        );
    }

    /// An answered casualty is not worth reporting. `attended` is what the
    /// report provider asks.
    #[test]
    fn a_casualty_is_attended_once_a_responder_claims_it_or_the_case_moves_on() {
        let mut cases = MedicalCaseLedger::default();
        let mut board = JobBoard::default();
        let mut world = World::new();
        let patient = world.spawn_empty().id();
        let source = world.spawn_empty().id();
        let case = |status| MedicalCase {
            id: MedicalCaseId(7),
            incident: super::super::IncidentId(7),
            related_incidents: Vec::new(),
            patient,
            kind: IncidentKind::Burn,
            severity: Normalized::new(0.5).unwrap(),
            opened_at: 0.0,
            response_ticket: JobTicketId(71),
            request_ticket: JobTicketId(72),
            status,
            source_entity: source,
            bed_claim: None,
            next_request_at: 0.0,
            treatment_attempts: 0,
            treatment_observation_elapsed: 0.0,
            treatment_baseline_damage: None,
        };
        cases
            .cases
            .insert(MedicalCaseId(7), case(MedicalCaseStatus::AwaitingResponder));
        board
            .publish(JobTicket {
                id: JobTicketId(71),
                domain: JobDomain::Medical,
                kind: "medical.respond.7".into(),
                target: ActionTarget::Entity(patient),
                subject: Some(patient),
                reservation: ReservationKey("medical.respond.7".into()),
                reservation_capacity: 1,
                bucket: UtilityBucket::Emergency,
                urgency: Normalized::ONE,
                required_capability: JobCapability::new("medical.respond"),
                created_at: 0.0,
                deadline: None,
                risk: Normalized::ZERO,
                perform_seconds: 1.0,
                state: JobTicketState::Available,
            })
            .unwrap();
        assert!(
            !cases.attended(patient, &board),
            "nobody has answered yet; the alarm still needs raising"
        );

        let responder = world.spawn_empty().id();
        board
            .claim(
                JobTicketId(71),
                ReservationOwner {
                    agent: responder,
                    action_instance: 1,
                },
            )
            .unwrap();
        assert!(cases.attended(patient, &board), "a responder is on the way");

        board.cancel(JobTicketId(71));
        cases
            .cases
            .insert(MedicalCaseId(7), case(MedicalCaseStatus::NeedsTreatment));
        assert!(
            cases.attended(patient, &board),
            "the patient is in Medical's hands"
        );

        let stranger = world.spawn_empty().id();
        assert!(!cases.attended(stranger, &board));
    }

    #[test]
    fn severe_case_recalls_a_real_cargo_coworker_into_the_shared_order_queue() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<JobBoard>()
            .add_message::<UtilityActionResolved>()
            .insert_resource(crate::chem_data::ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_systems(
                Update,
                (
                    publish_treatment_request_jobs,
                    capture_completed_treatment_request,
                    ApplyDeferred,
                    start_pending_medical_requests,
                    ApplyDeferred,
                )
                    .chain(),
            );

        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(4.0, crate::crew::BODY_OFFSET, 2.0),
                MedicalPatient {
                    case: MedicalCaseId(41),
                },
            ))
            .id();
        let source = app
            .world_mut()
            .spawn(MedicalCaseSource(MedicalCaseId(41)))
            .id();
        let requester = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Loader Bell".into(),
                    role: "Cargo".into(),
                },
                Body::default(),
                Bloodstream::default(),
                Ambient::new(30.0),
                StationResident,
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(99, 0)),
                NpcJobProfile::new(
                    JobDomain::Cargo,
                    super::super::NarrativeTier::Support,
                    [
                        JobCapability::new("cargo.operations"),
                        JobCapability::new(MEDICAL_REQUEST_CAPABILITY),
                    ],
                )
                .with_cross_training([JobDomain::Medical]),
            ))
            .id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                MedicalCaseId(41),
                MedicalCase {
                    id: MedicalCaseId(41),
                    incident: super::super::IncidentId(41),
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.65).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(401),
                    request_ticket: JobTicketId(402),
                    status: MedicalCaseStatus::NeedsTreatment,
                    source_entity: source,
                    bed_claim: None,
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );

        app.update();

        let claim = ReservationOwner {
            agent: requester,
            action_instance: 55,
        };
        let ticket = app
            .world()
            .resource::<JobBoard>()
            .ticket(JobTicketId(402))
            .unwrap();
        assert!(ticket.available_to(app.world().get::<NpcJobProfile>(requester).unwrap()));
        app.world_mut()
            .resource_mut::<JobBoard>()
            .claim(JobTicketId(402), claim)
            .unwrap();
        app.world_mut()
            .resource_mut::<JobBoard>()
            .resolve(JobTicketId(402), claim, ActionResult::Completed)
            .unwrap();
        app.world_mut().write_message(UtilityActionResolved {
            agent: requester,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: 402,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();

        let pending = app
            .world()
            .get::<PendingOrder>(requester)
            .expect("the Cargo coworker should enter the normal conversation queue");
        assert_eq!(pending.context.source, RequestSource::MedicalCase);
        assert!(pending.order.plea.contains("Miner Sato"));
        // A 0.65 burn on a new career asks for the deep-burn tier by name,
        // from `station.medical.ron`, not a hardcoded kelotane.
        let db = app.world().resource::<crate::chem_data::ChemDb>();
        assert_eq!(pending.order.reagent, db.reagent("dermaline"));
        assert!(
            !pending.order.specific,
            "an ungated tier is not an exact order"
        );
        let use_context = app.world().get::<OrderUse>(requester).unwrap();
        assert_eq!(use_context.beneficiary, patient);
        assert_eq!(use_context.source, Some(source));
        assert_eq!(use_context.use_destination.x, 4.0);
        assert_eq!(
            app.world().get::<ControlOwner>(requester),
            Some(&ControlOwner::OrderVisit),
        );
        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(41))
                .unwrap()
                .status,
            MedicalCaseStatus::TreatmentRequested { requester },
        );
    }

    #[test]
    fn simultaneous_injury_kinds_open_only_one_active_case_for_a_patient() {
        let mut app = App::new();
        app.init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<ReservationBook>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(Update, (open_cases_from_incidents, ApplyDeferred).chain());
        let patient = app
            .world_mut()
            .spawn(UtilityControlBundle::new(UtilityAgent::new(44, 0)))
            .id();
        let mut incident_ids = Vec::new();
        for kind in [IncidentKind::Burn, IncidentKind::Poisoning] {
            incident_ids.push(
                app.world_mut()
                    .resource_mut::<IncidentLedger>()
                    .create(
                        kind,
                        JobDomain::Cargo,
                        patient,
                        None,
                        Vec3::ZERO,
                        Normalized::new(0.5).unwrap(),
                        0.0,
                    )
                    .unwrap(),
            );
        }

        app.update();

        let cases = app.world().resource::<MedicalCaseLedger>();
        assert_eq!(cases.active().count(), 1);
        let case = cases.active().next().expect("one aggregate case");
        assert_eq!(case.kind, IncidentKind::Poisoning);
        assert_eq!(case.related_incidents.len(), 1);
        assert!(incident_ids
            .iter()
            .all(|incident| cases.contains_incident(*incident)));
        assert_eq!(
            app.world()
                .get::<MedicalPatient>(patient)
                .map(|patient| patient.case),
            Some(case.id),
        );
    }

    /// A prisoner his guard has brought in is taken from that scripted walk;
    /// any other scripted walker is still left alone. The control matters: a
    /// cuffed operative was refused under exactly this owner for a whole
    /// live session.
    #[test]
    fn medical_takes_a_prisoner_from_his_guard_and_no_other_scripted_walker() {
        for brought in [true, false] {
            let mut app = App::new();
            app.init_resource::<IncidentLedger>()
                .init_resource::<MedicalCaseLedger>()
                .init_resource::<ReservationBook>()
                .add_message::<crate::utility_ai::Stimulus>()
                .add_systems(Update, (open_cases_from_incidents, ApplyDeferred).chain());
            let mut control = UtilityControlBundle::new(UtilityAgent::new(46, 0));
            control.control = ControlOwner::ScriptedErrand;
            control.locomotion = LocomotionOwner::CrewRoute;
            let patient = app.world_mut().spawn((control, CrewRoute::standing())).id();
            if brought {
                app.world_mut().entity_mut(patient).insert(BroughtInCustody);
            }
            app.world_mut()
                .resource_mut::<IncidentLedger>()
                .create(
                    IncidentKind::BruteInjury,
                    JobDomain::Engineering,
                    patient,
                    None,
                    Vec3::ZERO,
                    Normalized::new(0.15).unwrap(),
                    0.0,
                )
                .unwrap();

            app.update();

            let world = app.world();
            assert_eq!(
                world.get::<MedicalPatient>(patient).is_some(),
                brought,
                "brought in: {brought}"
            );
            assert_eq!(
                world.get::<ControlOwner>(patient),
                Some(if brought {
                    &ControlOwner::MedicalTransport
                } else {
                    &ControlOwner::ScriptedErrand
                })
            );
        }
    }

    /// A hunter that goes down keeps its `Pursuit` through incapacity so it can
    /// resume. Admission is where that hunt ends: a Medical patient carrying
    /// one trips `invariants`' "Medical-owned actor carries unrelated action
    /// state" the frame after a Bound convert is knocked out.
    #[test]
    fn admitting_a_downed_pursuer_ends_its_pursuit() {
        let mut app = App::new();
        app.init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<ReservationBook>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(Update, (open_cases_from_incidents, ApplyDeferred).chain());
        let mut control = UtilityControlBundle::new(UtilityAgent::new(45, 0));
        control.control = ControlOwner::Incapacitated;
        control.locomotion = LocomotionOwner::None;
        let hunter = app
            .world_mut()
            .spawn((
                control,
                crate::combat::Pursuit::new(3.0, 1.5, 5),
                super::super::SuspendedUtilityControl {
                    owner: ControlOwner::Pursuit,
                    locomotion: LocomotionOwner::Pursuit,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::BruteInjury,
                JobDomain::Security,
                hunter,
                None,
                Vec3::ZERO,
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .unwrap();

        app.update();

        assert_eq!(
            app.world().get::<ControlOwner>(hunter),
            Some(&ControlOwner::MedicalTransport)
        );
        assert!(
            app.world().get::<crate::combat::Pursuit>(hunter).is_none(),
            "a Medical patient must not still be hunting"
        );
    }

    #[test]
    fn a_responder_who_becomes_a_casualty_requeues_the_old_patient_and_bed() {
        let mut app = App::new();
        app.init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<ReservationBook>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(Update, (open_cases_from_incidents, ApplyDeferred).chain());

        let old_case = MedicalCaseId(61);
        let mut responder_control = UtilityControlBundle::new(UtilityAgent::new(61, 0));
        responder_control.control = ControlOwner::MedicalTransport;
        responder_control.locomotion = LocomotionOwner::MedicalTransport;
        responder_control.activity = NpcActivity::Traveling;
        let responder = app
            .world_mut()
            .spawn((
                responder_control,
                Transform::from_translation(Vec3::X),
                Body::default(),
                Bloodstream::default(),
            ))
            .id();
        let old_claim = ReservationOwner {
            agent: responder,
            action_instance: 61,
        };
        let mut patient_control = UtilityControlBundle::new(UtilityAgent::new(62, 0));
        patient_control.control = ControlOwner::MedicalTransport;
        patient_control.activity = NpcActivity::Helping;
        let old_patient = app
            .world_mut()
            .spawn((
                patient_control,
                MedicalPatient { case: old_case },
                TransportedPatient { responder },
            ))
            .id();
        app.world_mut()
            .entity_mut(responder)
            .insert(MedicalTransportTask {
                case: old_case,
                patient: old_patient,
                bed: "medical.bed.1".into(),
                bed_at: Vec3::new(4.0, 0.0, 0.0),
                bed_claim: old_claim,
            });
        {
            let mut commands = app.world_mut().commands();
            crate::crew::send_on_errand(
                &mut commands,
                responder,
                crate::crew::ErrandGoal::Point(Vec3::new(4.0, 0.0, 0.0)),
            );
        }
        app.world_mut().flush();
        app.world_mut()
            .resource_mut::<ReservationBook>()
            .reserve(
                ReservationKey("utility.spot.medical.bed.1".into()),
                1,
                old_claim,
            )
            .unwrap();

        let old_incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                old_patient,
                None,
                Vec3::ZERO,
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .unwrap();
        let source = app.world_mut().spawn(MedicalCaseSource(old_case)).id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                old_case,
                MedicalCase {
                    id: old_case,
                    incident: old_incident,
                    related_incidents: Vec::new(),
                    patient: old_patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.5).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(610),
                    request_ticket: JobTicketId(611),
                    status: MedicalCaseStatus::Transporting {
                        responder,
                        bed: "medical.bed.1".into(),
                    },
                    source_entity: source,
                    bed_claim: Some(old_claim),
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );
        let new_incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::BruteInjury,
                JobDomain::Medical,
                responder,
                None,
                Vec3::X,
                Normalized::new(0.6).unwrap(),
                1.0,
            )
            .unwrap();

        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(old_case)
                .unwrap()
                .status,
            MedicalCaseStatus::AwaitingResponder,
        );
        assert!(app.world().get::<TransportedPatient>(old_patient).is_none());
        assert!(app.world().get::<MedicalTransportTask>(responder).is_none());
        assert!(app.world().get::<crate::crew::Errand>(responder).is_none());
        assert_eq!(
            app.world().get::<LocomotionOwner>(responder),
            Some(&LocomotionOwner::None),
        );
        assert_eq!(
            app.world()
                .get::<MedicalPatient>(responder)
                .map(|patient| patient.case),
            Some(MedicalCaseId(new_incident.0)),
        );
        assert!(!app.world().resource::<ReservationBook>().is_reserved_by(
            &ReservationKey("utility.spot.medical.bed.1".into()),
            old_claim,
        ));
    }

    #[test]
    fn interrupted_collapsed_responder_recovers_to_utility_not_orphaned_transport() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<ReservationBook>()
            .init_resource::<JobBoard>()
            .add_message::<IncidentResolved>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    sync_utility_incapacity,
                    repair_interrupted_medical_cases,
                    ApplyDeferred,
                )
                    .chain(),
            );

        let case_id = MedicalCaseId(63);
        let mut responder_control = UtilityControlBundle::new(UtilityAgent::new(63, 0));
        responder_control.control = ControlOwner::Incapacitated;
        responder_control.activity = NpcActivity::Down;
        let mut collapsed = Body::default();
        collapsed.0.collapsed = true;
        let responder = app
            .world_mut()
            .spawn((
                responder_control,
                collapsed,
                Bloodstream::default(),
                super::super::SuspendedUtilityControl {
                    owner: ControlOwner::MedicalTransport,
                    locomotion: LocomotionOwner::MedicalTransport,
                },
            ))
            .id();
        let bed_claim = ReservationOwner {
            agent: responder,
            action_instance: 63,
        };
        let mut patient_control = UtilityControlBundle::new(UtilityAgent::new(64, 0));
        patient_control.control = ControlOwner::MedicalTransport;
        patient_control.activity = NpcActivity::Helping;
        let patient = app
            .world_mut()
            .spawn((
                patient_control,
                MedicalPatient { case: case_id },
                TransportedPatient { responder },
            ))
            .id();
        app.world_mut()
            .entity_mut(responder)
            .insert(MedicalTransportTask {
                case: case_id,
                patient,
                bed: "medical.bed.1".into(),
                bed_at: Vec3::new(4.0, 0.0, 0.0),
                bed_claim,
            });
        {
            let mut commands = app.world_mut().commands();
            crate::crew::send_on_errand(
                &mut commands,
                responder,
                crate::crew::ErrandGoal::Point(Vec3::new(4.0, 0.0, 0.0)),
            );
        }
        app.world_mut().flush();
        app.world_mut()
            .resource_mut::<ReservationBook>()
            .reserve(
                ReservationKey("utility.spot.medical.bed.1".into()),
                1,
                bed_claim,
            )
            .unwrap();
        let incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                Vec3::ZERO,
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .unwrap();
        let source = app.world_mut().spawn(MedicalCaseSource(case_id)).id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                case_id,
                MedicalCase {
                    id: case_id,
                    incident,
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.5).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(630),
                    request_ticket: JobTicketId(631),
                    status: MedicalCaseStatus::Transporting {
                        responder,
                        bed: "medical.bed.1".into(),
                    },
                    source_entity: source,
                    bed_claim: Some(bed_claim),
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );

        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(case_id)
                .unwrap()
                .status,
            MedicalCaseStatus::AwaitingResponder,
        );
        assert!(app.world().get::<MedicalTransportTask>(responder).is_none());
        assert!(app.world().get::<crate::crew::Errand>(responder).is_none());
        assert!(app.world().get::<TransportedPatient>(patient).is_none());
        let suspended = app
            .world()
            .get::<super::super::SuspendedUtilityControl>(responder)
            .unwrap();
        assert_eq!(suspended.owner, ControlOwner::UtilityAction);
        assert_eq!(suspended.locomotion, LocomotionOwner::None);
        assert!(!app.world().resource::<ReservationBook>().is_reserved_by(
            &ReservationKey("utility.spot.medical.bed.1".into()),
            bed_claim,
        ));

        app.world_mut()
            .get_mut::<Body>(responder)
            .unwrap()
            .0
            .collapsed = false;
        app.update();

        assert_eq!(
            app.world().get::<ControlOwner>(responder),
            Some(&ControlOwner::UtilityAction),
        );
        assert_eq!(
            app.world().get::<LocomotionOwner>(responder),
            Some(&LocomotionOwner::None),
        );
        assert!(app
            .world()
            .get::<super::super::SuspendedUtilityControl>(responder)
            .is_none());
    }

    fn treatment_outcome_app(
        attempts: u8,
    ) -> (App, Entity, Entity, Entity, super::super::IncidentId) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<IncidentLedger>()
            .init_resource::<ReservationBook>()
            .init_resource::<JobBoard>()
            .add_message::<FulfillmentApplied>()
            .add_message::<IncidentResolved>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    observe_treatment_fulfillments,
                    recover_linked_treatments,
                    repair_interrupted_medical_cases,
                    ApplyDeferred,
                )
                    .chain(),
            );
        let case_id = MedicalCaseId(77);
        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Patient Rowan".into(),
                    role: "Cargo".into(),
                },
                Body::default(),
                MedicalPatient { case: case_id },
                InpatientCare {
                    case: case_id,
                    elapsed: 0.0,
                    bed_claim: ReservationOwner {
                        agent: Entity::from_bits(900),
                        action_instance: 77,
                    },
                },
                ControlOwner::MedicalTransport,
                LocomotionOwner::None,
                NpcActivity::Resting,
                NpcPosture::Lying,
            ))
            .id();
        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .damage
            .burn = Units::whole(30);
        let requester = app
            .world_mut()
            .spawn(MedicalTreatmentRequester { case: case_id })
            .id();
        let source = app.world_mut().spawn(MedicalCaseSource(case_id)).id();
        let incident = app
            .world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                Vec3::ZERO,
                Normalized::new(0.65).unwrap(),
                0.0,
            )
            .unwrap();
        let bed_claim = ReservationOwner {
            agent: Entity::from_bits(900),
            action_instance: 77,
        };
        app.world_mut()
            .resource_mut::<ReservationBook>()
            .reserve(
                ReservationKey("utility.spot.medical.bed.1".into()),
                1,
                bed_claim,
            )
            .unwrap();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                case_id,
                MedicalCase {
                    id: case_id,
                    incident,
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.65).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(770),
                    request_ticket: JobTicketId(771),
                    status: MedicalCaseStatus::TreatmentRequested { requester },
                    source_entity: source,
                    bed_claim: Some(bed_claim),
                    next_request_at: 0.0,
                    treatment_attempts: attempts,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );
        (app, patient, requester, source, incident)
    }

    #[test]
    fn clean_linked_treatment_resolves_only_after_the_patient_actually_improves() {
        let (mut app, patient, requester, source, incident) = treatment_outcome_app(1);
        app.world_mut().write_message(FulfillmentApplied {
            carrier: requester,
            beneficiary: patient,
            source: Some(source),
            result: FulfillmentApplicationResult::Applied,
            helpful: true,
            harmful: false,
            illicit: false,
            overdose: false,
        });

        app.update();
        assert!(matches!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::RecoveringFromTreatment { requester: observed }
                if observed == requester
        ));
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Active,
            "delivery alone must not close the case",
        );

        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .damage
            .burn = Units::whole(29);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.1));
        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::Resolved,
        );
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Resolved,
        );
        assert!(app.world().get::<MedicalPatient>(patient).is_none());
        assert!(app.world().get::<Interactable>(patient).is_some());
        assert_eq!(
            app.world().get::<ControlOwner>(patient),
            Some(&ControlOwner::UtilityAction),
        );
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            0,
        );
        assert!(app.world().get_entity(source).is_err());
    }

    #[test]
    fn a_lent_patient_goes_back_to_its_owner_not_to_the_utility_ai() {
        let (mut app, patient, requester, source, _) = treatment_outcome_app(1);
        app.world_mut().entity_mut(patient).insert((
            super::super::UtilityAgent::new(1, 0),
            super::super::NpcNeeds::default(),
            ReturnedOnDischarge,
        ));
        app.world_mut().write_message(FulfillmentApplied {
            carrier: requester,
            beneficiary: patient,
            source: Some(source),
            result: FulfillmentApplicationResult::Applied,
            helpful: true,
            harmful: false,
            illicit: false,
            overdose: false,
        });
        app.update();
        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .damage
            .burn = Units::whole(29);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.1));
        app.update();

        let world = app.world();
        assert!(world.get::<MedicalPatient>(patient).is_none());
        assert!(world.get::<Discharged>(patient).is_some(), "handed back");
        assert!(world.get::<ReturnedOnDischarge>(patient).is_none());
        assert!(world.get::<super::super::UtilityAgent>(patient).is_none());
        assert!(world.get::<ControlOwner>(patient).is_none());
        assert!(
            world.get::<CrewRoute>(patient).is_none(),
            "no resident's route"
        );
        assert!(world.get::<Interactable>(patient).is_none());
    }

    /// A prisoner goes back to custody's scripted control, standing, keeping
    /// his resident components, and never via the utility AI, whose free
    /// decision would let him walk off.
    #[test]
    fn a_treated_prisoner_goes_back_to_custody_not_to_the_utility_ai() {
        let (mut app, patient, requester, source, _) = treatment_outcome_app(1);
        app.world_mut().entity_mut(patient).insert(BroughtInCustody);
        app.world_mut().write_message(FulfillmentApplied {
            carrier: requester,
            beneficiary: patient,
            source: Some(source),
            result: FulfillmentApplicationResult::Applied,
            helpful: true,
            harmful: false,
            illicit: false,
            overdose: false,
        });
        app.update();
        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .damage
            .burn = Units::whole(29);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.1));
        app.update();

        let world = app.world();
        assert!(world.get::<MedicalPatient>(patient).is_none());
        assert!(world.get::<BroughtInCustody>(patient).is_none());
        assert_eq!(
            world.get::<ControlOwner>(patient),
            Some(&ControlOwner::ScriptedErrand)
        );
        assert_eq!(
            world.get::<LocomotionOwner>(patient),
            Some(&LocomotionOwner::CrewRoute),
            "a scripted errand must own a route"
        );
        assert!(world.get::<CrewRoute>(patient).is_some());
    }

    #[test]
    fn partial_improvement_never_discharges_a_still_collapsed_patient() {
        let (mut app, patient, requester, source, incident) = treatment_outcome_app(1);
        app.world_mut().write_message(FulfillmentApplied {
            carrier: requester,
            beneficiary: patient,
            source: Some(source),
            result: FulfillmentApplicationResult::Applied,
            helpful: true,
            harmful: false,
            illicit: false,
            overdose: false,
        });
        app.update();

        {
            let mut body = app.world_mut().get_mut::<Body>(patient).unwrap();
            body.0.damage.burn = Units::whole(29);
            body.0.collapsed = true;
        }
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.1));
        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::NeedsTreatment,
        );
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Active,
        );
        assert!(app.world().get::<MedicalPatient>(patient).is_some());
        assert!(app.world().get::<InpatientCare>(patient).is_some());
        assert!(app.world().get::<Interactable>(patient).is_none());
        assert_eq!(
            app.world().get::<NpcPosture>(patient),
            Some(&NpcPosture::Lying),
        );
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            1,
        );
    }

    #[test]
    fn harmful_linked_treatment_keeps_the_patient_admitted_and_reopens_the_request() {
        let (mut app, patient, requester, source, incident) = treatment_outcome_app(1);
        app.world_mut().write_message(FulfillmentApplied {
            carrier: requester,
            beneficiary: patient,
            source: Some(source),
            result: FulfillmentApplicationResult::Applied,
            helpful: true,
            harmful: true,
            illicit: false,
            overdose: false,
        });

        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::NeedsTreatment,
        );
        assert!(app.world().get::<MedicalPatient>(patient).is_some());
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Active,
        );
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            1,
        );
    }

    #[test]
    fn vanished_treatment_request_reopens_without_resolving_the_case() {
        let (mut app, patient, _, _, incident) = treatment_outcome_app(1);

        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::NeedsTreatment,
        );
        assert!(app.world().get::<MedicalPatient>(patient).is_some());
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Active,
        );
    }

    #[test]
    fn missing_patient_closes_the_case_and_releases_its_bed_claim() {
        let (mut app, patient, _, source, incident) = treatment_outcome_app(1);
        app.world_mut().despawn(patient);

        app.update();

        assert_eq!(
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(77))
                .unwrap()
                .status,
            MedicalCaseStatus::Resolved,
        );
        assert_eq!(
            app.world()
                .resource::<IncidentLedger>()
                .get(incident)
                .unwrap()
                .status,
            super::super::IncidentStatus::Resolved,
        );
        assert_eq!(
            app.world()
                .resource::<ReservationBook>()
                .active_claim_count(),
            0,
        );
        assert!(app.world().get_entity(source).is_err());
    }

    /// A responder carrying a patient has to be able to walk down a corridor.
    ///
    /// `follow_medical_transport` pins the passenger 0.63 m from the carrier —
    /// **inside** the 0.72 m crowd spacing — so the pair is permanently in a
    /// state that body avoidance treats as too close, and the carrier may only
    /// move in directions that increase a separation the carry offset holds
    /// constant. Whether that jams depends entirely on *which side* the
    /// passenger is held: behind, and every forward step increases separation
    /// and is allowed; in front, and no forward step ever is.
    ///
    /// It is currently behind, so carrying works. This test exists to keep it
    /// that way, because the failure mode is not a limp — it is a transport
    /// that never arrives, times out at the 45-second errand deadline, resets
    /// its case to "awaiting responder", and republishes the ticket forever.
    ///
    /// A corridor rather than open floor on purpose: in a room a blocked
    /// carrier can sidestep and still make headway, so an open-floor version of
    /// this test passes either way and proves nothing.
    #[test]
    fn a_responder_carrying_a_patient_can_actually_walk() {
        // A corridor, not an open room. In open floor a blocked carrier can
        // sidestep around its own passenger and still make headway, which is
        // why this went unnoticed: the failure needs walls close enough that
        // "move only away from the body beside you" has nowhere to go. The
        // width is 1.2 m — a body is kept `BODY_RADIUS` (0.35) off each wall,
        // leaving 0.5 m of lateral room against a passenger held 0.6 m to the
        // side.
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: 0.0,
                max_x: 14.0,
                min_z: 0.0,
                max_z: 1.2,
            },
            Some("corridor".into()),
        );
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::npc_motion::NpcMotion>()
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<ErrandResolved>()
            .add_systems(
                Update,
                (
                    crate::npc_motion::snapshot,
                    crate::crew::run_errands,
                    follow_medical_transport,
                )
                    .chain(),
            );

        let start = Vec3::new(1.0, crate::crew::BODY_OFFSET, 0.6);
        let bed = Vec3::new(11.0, crate::crew::BODY_OFFSET, 0.6);
        let responder = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Dr. Vance".into(),
                    role: "Medical".into(),
                },
                Transform::from_translation(start),
                Body::default(),
                Bloodstream::default(),
                ControlOwner::MedicalTransport,
                LocomotionOwner::MedicalTransport,
            ))
            .id();
        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_translation(start),
                Body::default(),
                Bloodstream::default(),
                MedicalPatient {
                    case: MedicalCaseId(1),
                },
                TransportedPatient { responder },
            ))
            .id();
        app.world_mut()
            .entity_mut(responder)
            .insert(MedicalTransportTask {
                case: MedicalCaseId(1),
                patient,
                bed: MEDICAL_BEDS[0].into(),
                bed_at: bed,
                bed_claim: ReservationOwner {
                    agent: responder,
                    action_instance: 1,
                },
            });
        {
            let mut commands = app.world_mut().commands();
            send_on_errand_with_reach(
                &mut commands,
                responder,
                ErrandGoal::Point(bed),
                TRANSPORT_REACH,
            );
        }
        app.world_mut().flush();

        for _ in 0..200 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
        }

        let ended_at = app
            .world()
            .get::<Transform>(responder)
            .map(|at| at.translation)
            .expect("the responder still exists");
        let travelled = ended_at.distance(start);
        let short_of_bed = Vec3::new(ended_at.x - bed.x, 0.0, ended_at.z - bed.z).length();
        assert!(
            short_of_bed <= TRANSPORT_REACH * 2.0,
            "a responder carrying a patient stopped {short_of_bed} short of the \
             bed after 20 seconds (walking {travelled} in total) — the person \
             they are holding is blocking them",
        );
        // The geometric fact the whole thing rests on, pinned so it cannot be
        // changed by accident: the passenger must trail the carrier along the
        // direction of travel. Move them in front and the carrier is blocked by
        // the person they are holding on every step.
        let carrier = app.world().get::<Transform>(responder).unwrap().translation;
        let passenger = app.world().get::<Transform>(patient).unwrap().translation;
        let travel = Vec3::new(bed.x - start.x, 0.0, bed.z - start.z).normalize();
        let along = (passenger - carrier).dot(travel);
        assert!(
            along < 0.0,
            "the passenger is carried {along} *ahead* of their carrier along \
             the direction of travel; body spacing then blocks every forward \
             step and the transport can never arrive",
        );
    }

    /// The response half of the pipeline with **no perception system
    /// registered at all**, so every agent's memory stays empty for the whole
    /// run no matter where they stand.
    ///
    /// That isolates one guarantee: when nobody can learn about the casualty by
    /// any route, the only thing left that can free the response ticket is the
    /// alarm horizon. The other route — someone walking in later and seeing the
    /// body — is proved separately by
    /// `a_body_left_on_the_floor_is_seen_by_whoever_walks_in_later`, and the two
    /// must hold independently or an unwitnessed collapse depends on luck.
    fn unwitnessed_response_app() -> (App, Entity, Entity) {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        app.init_resource::<Time>()
            .init_resource::<CrewPosts>()
            .init_resource::<crate::crew::Departments>()
            .init_resource::<ReservationBook>()
            .init_resource::<UtilityDecisionLog>()
            .init_resource::<JobBoard>()
            .init_resource::<UtilitySpots>()
            .init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .add_message::<ErrandResolved>()
            .add_message::<UtilityActionResolved>()
            .add_message::<IncidentResolved>()
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    sync_utility_incapacity,
                    tick_current_actions,
                    open_cases_from_incidents,
                    publish_medical_response_jobs,
                    select_reference_actions,
                    ApplyDeferred,
                    begin_reference_actions,
                    ApplyDeferred,
                    crate::crew::run_errands,
                    consume_utility_arrivals,
                    perform_reference_actions,
                    resolve_reference_actions,
                    begin_medical_transport,
                    ApplyDeferred,
                )
                    .chain(),
            );
        app.world_mut().resource_mut::<UtilitySpots>().insert(
            MEDICAL_BEDS[0],
            Vec3::new(3.0, 0.0, 0.0),
            1,
        );

        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(7, 0)),
            ))
            .id();
        app.world_mut()
            .get_mut::<Body>(patient)
            .unwrap()
            .0
            .apply(chem_sim::Damage::of(
                chem_sim::DamageKind::Burn,
                chem_sim::Units::whole(18),
            ));
        // Standing right next to the body and still unable to answer is the
        // point: the gate is what this responder *knows*, not how far away
        // they are, so the horizon is the only variable in this test.
        let responder = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Dr. Vance".into(),
                    role: "Medical".into(),
                },
                Transform::from_xyz(-4.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(11, 0)),
                medical_profile("Dr. Vance").unwrap(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                Vec3::new(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Normalized::new(0.35).unwrap(),
                0.0,
            )
            .unwrap();
        (app, patient, responder)
    }

    fn advance(app: &mut App, seconds: f32) {
        let steps = (seconds / 0.1).round() as usize;
        for _ in 0..steps {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(0.1));
            app.update();
        }
    }

    fn response_ticket(app: &App) -> JobTicket {
        let case = app
            .world()
            .resource::<MedicalCaseLedger>()
            .active()
            .next()
            .cloned()
            .expect("the incident opened a case");
        app.world()
            .resource::<JobBoard>()
            .ticket(case.response_ticket)
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "an awaiting case publishes a response ticket; case status was {:?}",
                    case.status
                )
            })
    }

    /// A casualty nobody saw is answered late, never not at all.
    ///
    /// This is the bug a real playtest surfaced as "it said emergency on Cargo
    /// and when I went there I didn't see anything abnormal": the response
    /// ticket named a patient no Medical worker had witnessed, so it could
    /// never be claimed, the patient was never treated or discharged, and the
    /// incident behind them stayed open forever — pinning the department's
    /// condition at `Emergency` with nothing at the scene to find.
    ///
    /// Both halves are asserted on purpose. Dropping the first would let a fix
    /// that simply deletes the subject gate pass, and that gate is what stops
    /// the whole crew converging on a collapse nobody witnessed.
    #[test]
    fn an_unwitnessed_casualty_is_answered_once_the_alarm_horizon_passes() {
        let (mut app, patient, responder) = unwitnessed_response_app();

        advance(&mut app, UNANSWERED_ALARM_SECONDS - 1.0);
        let ticket = response_ticket(&app);
        assert_eq!(
            ticket.subject,
            Some(patient),
            "before the horizon the ticket must still name its patient, so only \
             a witness may answer it"
        );
        assert_eq!(
            ticket.state,
            JobTicketState::Available,
            "no responder knows about this casualty, so nobody may claim it yet"
        );
        assert!(
            app.world().get::<MedicalTransportTask>(responder).is_none(),
            "a responder who never perceived the collapse must not be treating it"
        );

        // Stepped rather than jumped: the moment the ticket loses its subject a
        // responder may take it, and once they finish responding the ticket is
        // gone. A single long advance sails straight past the state under test.
        let mut escalated = false;
        for _ in 0..20 {
            advance(&mut app, 0.1);
            let board_ticket = app
                .world()
                .resource::<JobBoard>()
                .ticket(ticket.id)
                .cloned();
            escalated |= board_ticket.is_some_and(|held| held.subject.is_none());
            if escalated {
                break;
            }
        }
        assert!(
            escalated,
            "past the horizon an unanswered casualty must become station work \
             anyone in Medical can answer"
        );

        advance(&mut app, 30.0);
        assert!(
            app.world().get::<MedicalTransportTask>(responder).is_some(),
            "once the alarm is common knowledge the casualty must actually get \
             a responder"
        );
    }

    /// Escalation must never reopen work somebody is already doing.
    ///
    /// The horizon rewrites the ticket, and rewriting means cancel-and-publish.
    /// Doing that to a claimed ticket would cancel the very rescue the horizon
    /// exists to cause — and it would do so at exactly the moment a slow
    /// responder was finally arriving.
    #[test]
    fn the_alarm_horizon_leaves_a_ticket_a_responder_already_holds_alone() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<JobBoard>()
            .init_resource::<MedicalCaseLedger>()
            .add_systems(Update, publish_medical_response_jobs);
        let patient = app.world_mut().spawn_empty().id();
        let source = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                MedicalCaseId(9),
                MedicalCase {
                    id: MedicalCaseId(9),
                    incident: super::super::IncidentId(9),
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(0.4).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(901),
                    request_ticket: JobTicketId(902),
                    status: MedicalCaseStatus::AwaitingResponder,
                    source_entity: source,
                    bed_claim: None,
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );
        app.update();

        let holder = ReservationOwner {
            agent: app.world_mut().spawn_empty().id(),
            action_instance: 77,
        };
        app.world_mut()
            .resource_mut::<JobBoard>()
            .claim(JobTicketId(901), holder)
            .expect("a witness claims the response ticket before the horizon");

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(
                UNANSWERED_ALARM_SECONDS + 10.0,
            ));
        app.update();

        let board = app.world().resource::<JobBoard>();
        let ticket = board
            .ticket(JobTicketId(901))
            .expect("the horizon must not delete a ticket somebody is answering");
        assert_eq!(
            ticket.state,
            JobTicketState::Claimed(holder),
            "the responder already on their way must keep their claim"
        );
        assert_eq!(
            ticket.subject,
            Some(patient),
            "a ticket in hand is not rewritten underneath its holder"
        );
    }

    /// A body on the floor is a standing fact about the room, not a noise that
    /// happened once.
    ///
    /// The casualty stimulus used to be emitted only at the instant the case
    /// opened, which made "was somebody standing here on that exact tick" the
    /// whole question. Someone walking into the room a moment later saw
    /// nothing, because there was nothing left to see.
    ///
    /// This route needs no horizon: it is the fast path, and it is what keeps
    /// the horizon a backstop rather than the normal way help arrives.
    #[test]
    fn a_body_left_on_the_floor_is_seen_by_whoever_walks_in_later() {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        app.init_resource::<Time>()
            .init_resource::<ReservationBook>()
            .init_resource::<IncidentLedger>()
            .init_resource::<MedicalCaseLedger>()
            .insert_resource(areas)
            .add_message::<crate::utility_ai::Stimulus>()
            .add_systems(
                Update,
                (
                    // Production order: Observe before BuildContext. Reading
                    // first is what makes the arrival below genuinely late —
                    // with the order flipped, a newcomer could still pick up
                    // the opening announcement out of the message buffer.
                    crate::utility_ai::perception::witness_stimuli,
                    open_cases_from_incidents,
                    reannounce_unattended_casualties,
                )
                    .chain(),
            );
        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Miner Sato".into(),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(7, 0)),
            ))
            .id();
        app.world_mut()
            .resource_mut::<IncidentLedger>()
            .create(
                IncidentKind::Burn,
                JobDomain::Cargo,
                patient,
                None,
                Vec3::new(-2.0, crate::crew::BODY_OFFSET, 0.0),
                Normalized::new(0.5).unwrap(),
                0.0,
            )
            .unwrap();
        advance(&mut app, 0.5);

        let newcomer = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: "Dr. Vance".into(),
                    role: "Medical".into(),
                },
                Transform::from_xyz(-2.5, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
                CrewRoute::standing(),
                UtilityControlBundle::new(UtilityAgent::new(11, 0)),
            ))
            .id();
        advance(&mut app, 0.2);
        let now = app.world().resource::<Time>().elapsed_secs();
        assert!(
            !app.world()
                .get::<crate::utility_ai::perception::NpcMemory>(newcomer)
                .unwrap()
                .knows_about(patient, now),
            "the newcomer arrived after the collapse and must not have picked \
             the opening announcement out of the message buffer"
        );

        advance(&mut app, CASUALTY_REANNOUNCE_SECONDS + 0.5);
        let now = app.world().resource::<Time>().elapsed_secs();
        assert!(
            app.world()
                .get::<crate::utility_ai::perception::NpcMemory>(newcomer)
                .unwrap()
                .knows_about(patient, now),
            "a body still lying in plain sight must be visible to whoever walks in"
        );
    }

    // ---- What a real casualty asks Chemistry for (`station.medical.ron`) ----

    fn chemistry() -> chem_sim::ChemData {
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap()
    }

    /// A medic must never carry back a batch that cannot help. Every tier
    /// names a reagent that exists and heals the damage of the injury it is
    /// listed under. Falsified by listing, say, antihol under Burn.
    #[test]
    fn every_tier_heals_the_injury_it_is_listed_under() {
        let chemistry = chemistry();
        for entry in &MedicalTreatments::authored().injuries {
            let need = crate::orders::Remedy::Treat(entry.injury.need());
            for tier in &entry.tiers {
                let id = chemistry
                    .reagents
                    .id_of(&tier.reagent)
                    .unwrap_or_else(|| panic!("{} is not a reagent", tier.reagent));
                assert!(
                    need.accepts(chemistry.reagents.get(id)),
                    "{} is a {:?} tier but does not treat it",
                    tier.reagent,
                    entry.injury
                );
            }
        }
    }

    /// The tier follows the patient and the career: a mild burn early on asks
    /// for kelotane, a deep one for dermaline, and the same deep burn late in a
    /// career for the mastery batch. A tier the chemist cannot make is passed
    /// over for the best one they can.
    ///
    /// Falsified by returning the first tier always (the career never
    /// matters), or by ignoring `makeable` (the last case asks for Lenturi).
    #[test]
    fn the_tier_follows_the_injury_and_the_career() {
        let table = MedicalTreatments::authored();
        let everything = |_: &str| true;
        let tier = |severity, succeeded, recipes, makeable: &dyn Fn(&str) -> bool| {
            table
                .tier_for(IncidentKind::Burn, severity, succeeded, recipes, makeable)
                .unwrap()
                .reagent
                .clone()
        };
        assert_eq!(tier(0.2, 0, 0, &everything), "kelotane");
        assert_eq!(tier(0.9, 0, 0, &everything), "dermaline");
        assert_eq!(tier(0.9, 60, 24, &everything), "lenturi");
        assert_eq!(
            tier(0.9, 60, 24, &|reagent: &str| reagent != "lenturi"),
            "rezadone",
            "an exact tier the chemist cannot make yet is passed over",
        );
        assert_eq!(
            tier(0.9, 0, 0, &|reagent: &str| reagent == "kelotane"),
            "dermaline",
            "a lenient tier is asked for even unmade: kelotane is only a stopgap",
        );
    }

    /// A real casualty always produces a request, even one the chemist cannot
    /// make anything for yet: the most serious lenient tier, never an exact
    /// one nobody could fill.
    #[test]
    fn a_casualty_nobody_can_treat_yet_still_asks_for_a_lenient_tier() {
        let asked = MedicalTreatments::authored()
            .tier_for(IncidentKind::Poisoning, 1.0, 999, 999, |_| false)
            .unwrap();
        assert_eq!(asked.reagent, "tricordrazine");
        assert!(asked.shelf_may_serve());
    }

    /// The loaded table passes its own validation, and the validation
    /// actually refuses something — a gated first tier would leave early
    /// casualties with no request at all.
    #[test]
    fn a_gated_first_tier_is_refused_at_startup() {
        assert!(MedicalTreatments::authored().validate().is_ok());
        let mut broken = MedicalTreatments::authored().clone();
        broken.injuries[0].tiers[0].minimum_successes = 5;
        assert!(broken.validate().is_err());
    }

    // ---- Treating from Medical's shelf -------------------------------------

    fn stock_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MedicalCaseLedger>()
            .init_resource::<JobBoard>()
            .init_resource::<super::super::aid::AidIntakes>()
            .add_message::<UtilityActionResolved>()
            .add_message::<crate::chem_world::ChemicalExposure>()
            .insert_resource(crate::chem_data::ChemDb(
                chem_sim::ChemData::from_ron(
                    include_str!("../../assets/data/chem.reagents.ron"),
                    include_str!("../../assets/data/chem.reactions.ron"),
                )
                .unwrap(),
            ))
            .add_systems(
                Update,
                (publish_treatment_request_jobs, treat_from_stock).chain(),
            );
        app
    }

    /// An admitted, burned patient whose case is waiting on treatment.
    fn burned_patient(app: &mut App, case: u64, severity: f32) -> Entity {
        let mut body = Body::default();
        body.0.damage.burn = Units::whole(40);
        let patient = app
            .world_mut()
            .spawn((
                CrewMember {
                    name: format!("Patient {case}"),
                    role: "Cargo".into(),
                },
                Transform::from_xyz(3.0, crate::crew::BODY_OFFSET, 0.0),
                body,
                Bloodstream::default(),
                MedicalPatient {
                    case: MedicalCaseId(case),
                },
            ))
            .id();
        let source = app
            .world_mut()
            .spawn(MedicalCaseSource(MedicalCaseId(case)))
            .id();
        app.world_mut()
            .resource_mut::<MedicalCaseLedger>()
            .cases
            .insert(
                MedicalCaseId(case),
                MedicalCase {
                    id: MedicalCaseId(case),
                    incident: super::super::IncidentId(case),
                    related_incidents: Vec::new(),
                    patient,
                    kind: IncidentKind::Burn,
                    severity: Normalized::new(severity).unwrap(),
                    opened_at: 0.0,
                    response_ticket: JobTicketId(case * 10),
                    request_ticket: JobTicketId(case * 10 + 1),
                    status: MedicalCaseStatus::NeedsTreatment,
                    source_entity: source,
                    bed_claim: None,
                    next_request_at: 0.0,
                    treatment_attempts: 0,
                    treatment_observation_elapsed: 0.0,
                    treatment_baseline_damage: None,
                },
            );
        patient
    }

    /// Puts a bottle on Medical's shelf the way the live aid chain does:
    /// offered, accepted, paid, shelved.
    fn shelve(app: &mut App, label: Option<&str>, reagent: &str, units: i32) {
        let id = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagents
            .id_of(reagent)
            .unwrap();
        let mut contents = chem_sim::Solution::unbounded();
        let _ = contents.add(id, Units::whole(units));
        let mut intakes = app
            .world_mut()
            .resource_mut::<super::super::aid::AidIntakes>();
        let batch = intakes
            .offer(
                JobDomain::Medical,
                super::super::aid::AidProvenance {
                    contributor: Entity::from_bits(1),
                    claimed_label: label.map(str::to_string),
                    offered_at: 0.0,
                    domain: JobDomain::Medical,
                },
                contents,
            )
            .unwrap();
        intakes.assess(batch, Ok(())).unwrap();
        intakes.claim_payout(batch).unwrap();
        intakes.shelve_settled();
    }

    /// Stands in for the kernel: a medic claimed the ticket, walked to the
    /// bedside and performed.
    fn medic_finishes(app: &mut App, ticket: JobTicketId, medic: Entity) {
        let claim = ReservationOwner {
            agent: medic,
            action_instance: ticket.0,
        };
        let mut board = app.world_mut().resource_mut::<JobBoard>();
        board
            .claim(ticket, claim)
            .expect("the ticket was available");
        board
            .resolve(ticket, claim, ActionResult::Completed)
            .unwrap();
        app.world_mut().write_message(UtilityActionResolved {
            agent: medic,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: ticket.0,
            },
            claim,
            result: ActionResult::Completed,
        });
        app.update();
    }

    fn case_status(app: &App, case: u64) -> MedicalCaseStatus {
        app.world()
            .resource::<MedicalCaseLedger>()
            .get(MedicalCaseId(case))
            .unwrap()
            .status
            .clone()
    }

    fn has_ticket(app: &App, ticket: JobTicketId) -> bool {
        app.world().resource::<JobBoard>().ticket(ticket).is_some()
    }

    /// The point of stocking Medical: a routine casualty is dosed from the
    /// shelf and nobody comes to the counter.
    ///
    /// Falsified by forcing `from_stock` to false in
    /// `publish_treatment_request_jobs`: the counter request (ticket 11) is
    /// published instead and the first assert fails.
    #[test]
    fn a_routine_burn_is_treated_from_stock_without_a_counter_visit() {
        let mut app = stock_app();
        let patient = burned_patient(&mut app, 1, 0.5);
        shelve(&mut app, Some("Kelotane"), "kelotane", 15);
        app.update();

        assert!(has_ticket(&app, stock_ticket_id(MedicalCaseId(1))));
        assert!(
            !has_ticket(&app, JobTicketId(11)),
            "a stocked shelf means no counter request for a routine case",
        );

        let medic = app.world_mut().spawn_empty().id();
        medic_finishes(&mut app, stock_ticket_id(MedicalCaseId(1)), medic);

        assert!(matches!(
            case_status(&app, 1),
            MedicalCaseStatus::RecoveringFromTreatment { requester } if requester == medic
        ));
        let kelotane = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagents
            .id_of("kelotane")
            .unwrap();
        assert!(
            app.world()
                .get::<Bloodstream>(patient)
                .unwrap()
                .0
                .contents()
                .iter()
                .any(|(id, units)| *id == kelotane && units.is_positive()),
            "the dose went into the patient, not into a ledger",
        );
        let intakes = app.world().resource::<super::super::aid::AidIntakes>();
        let bottle = intakes.shelf(JobDomain::Medical).next().unwrap();
        assert_eq!(
            bottle.contents.total_volume(),
            Units::whole(10),
            "one dose was drawn and the rest stays on the shelf",
        );
    }

    /// The other half of "routine from stock, severe from you". Paired with
    /// the test above, which is its positive control: same shelf, same
    /// injury, only the severity and the career differ.
    ///
    /// "Severe" means the tier this case asks for names an exact reagent or a
    /// purity (`station.medical.ron`), which a career has to have earned: at
    /// 60 successes a 0.9 burn asks for clean Rezadone, and no labelled bottle
    /// of kelotane on the shelf is that. A brand-new career has no such tier
    /// yet, and would be treated from the shelf.
    #[test]
    fn a_severe_case_still_comes_to_the_counter_with_stock_on_the_shelf() {
        let mut app = stock_app();
        app.init_resource::<crate::orders::Shift>();
        app.world_mut()
            .resource_mut::<crate::orders::Shift>()
            .succeeded = 60;
        burned_patient(&mut app, 2, 0.9);
        shelve(&mut app, Some("Kelotane"), "kelotane", 15);
        app.update();

        assert!(has_ticket(&app, JobTicketId(21)), "the counter is asked");
        assert!(!has_ticket(&app, stock_ticket_id(MedicalCaseId(2))));
    }

    /// Staff never dose a patient from a bottle they cannot name. Falsified by
    /// letting an unlabelled batch through `case_shelf_dose_for`: the stock ticket
    /// appears.
    #[test]
    fn an_unlabelled_bottle_is_never_used_on_a_patient() {
        let mut app = stock_app();
        burned_patient(&mut app, 3, 0.5);
        shelve(&mut app, None, "kelotane", 15);
        app.update();

        assert!(!has_ticket(&app, stock_ticket_id(MedicalCaseId(3))));
        assert!(has_ticket(&app, JobTicketId(31)));
    }

    /// Stock is chosen by what the label says it treats, with the same
    /// category leniency a counter order grades with — and a label naming
    /// something for a different injury is not a burn treatment.
    #[test]
    fn a_label_is_read_for_its_category_not_its_exact_name() {
        let app = stock_app();
        let db = app.world().resource::<crate::chem_data::ChemDb>();
        assert!(label_treats(db, "Dermaline (burns)", IncidentKind::Burn));
        assert!(label_treats(db, "KELOTANE", IncidentKind::Burn));
        assert!(!label_treats(db, "Bicaridine", IncidentKind::Burn));
        assert!(!label_treats(db, "for burns", IncidentKind::Burn));
    }

    /// A bottle labelled kelotane that holds water: staff believe the label,
    /// dose the patient, and it does nothing. That bottle is thrown out and
    /// the case falls through to the counter. Falsified by removing the
    /// disposal: the second publish finds the same bad bottle and sends a
    /// medic back to it instead of asking the counter.
    #[test]
    fn a_mislabelled_bottle_fails_once_then_the_counter_is_asked() {
        let mut app = stock_app();
        burned_patient(&mut app, 4, 0.5);
        shelve(&mut app, Some("Kelotane"), "water", 30);
        app.update();

        let medic = app.world_mut().spawn_empty().id();
        medic_finishes(&mut app, stock_ticket_id(MedicalCaseId(4)), medic);
        assert_eq!(case_status(&app, 4), MedicalCaseStatus::NeedsTreatment);
        assert_eq!(
            app.world()
                .resource::<super::super::aid::AidIntakes>()
                .shelf(JobDomain::Medical)
                .count(),
            0,
            "the bad bottle is off the shelf",
        );

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(
                TREATMENT_REQUEST_RETRY_SECONDS + 0.1,
            ));
        app.update();
        assert!(
            has_ticket(&app, JobTicketId(41)),
            "now the counter is asked"
        );
        assert!(!has_ticket(&app, stock_ticket_id(MedicalCaseId(4))));
    }

    /// Two patients, one last dose. Both medics set off; only the first to
    /// the bedside gets it. The second patient is not charged an attempt for
    /// an empty shelf, and goes to the counter.
    #[test]
    fn two_medics_never_draw_the_last_dose_twice() {
        let mut app = stock_app();
        burned_patient(&mut app, 5, 0.5);
        burned_patient(&mut app, 6, 0.5);
        shelve(&mut app, Some("Kelotane"), "kelotane", 5);
        app.update();
        assert!(has_ticket(&app, stock_ticket_id(MedicalCaseId(5))));
        assert!(has_ticket(&app, stock_ticket_id(MedicalCaseId(6))));

        // Claim both before either finishes, as two medics walking at once do.
        let first = app.world_mut().spawn_empty().id();
        let second = app.world_mut().spawn_empty().id();
        let second_claim = ReservationOwner {
            agent: second,
            action_instance: 6,
        };
        app.world_mut()
            .resource_mut::<JobBoard>()
            .claim(stock_ticket_id(MedicalCaseId(6)), second_claim)
            .unwrap();
        medic_finishes(&mut app, stock_ticket_id(MedicalCaseId(5)), first);

        {
            let mut board = app.world_mut().resource_mut::<JobBoard>();
            board
                .resolve(
                    stock_ticket_id(MedicalCaseId(6)),
                    second_claim,
                    ActionResult::Completed,
                )
                .unwrap();
        }
        app.world_mut().write_message(UtilityActionResolved {
            agent: second,
            key: super::super::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: stock_ticket_id(MedicalCaseId(6)).0,
            },
            claim: second_claim,
            result: ActionResult::Completed,
        });
        app.update();

        assert!(matches!(
            case_status(&app, 5),
            MedicalCaseStatus::RecoveringFromTreatment { .. }
        ));
        let late = app
            .world()
            .resource::<MedicalCaseLedger>()
            .get(MedicalCaseId(6))
            .unwrap()
            .clone();
        assert_eq!(late.status, MedicalCaseStatus::NeedsTreatment);
        assert_eq!(
            late.treatment_attempts, 0,
            "an empty shelf is not a failed treatment"
        );
        app.update();
        assert!(
            has_ticket(&app, JobTicketId(61)),
            "the second patient goes to the counter"
        );
    }

    /// The tests above hand the ticket to a bare entity, which bypasses the
    /// roster. This pins that the real staff — built from `MEDICAL_ROSTER`,
    /// as the live game builds them — can actually claim shelf work. Without
    /// it a missing capability would leave every stock ticket unclaimed with
    /// no error. Falsified by dropping `MEDICAL_STOCK_CAPABILITY` from
    /// `MEDICAL_CAPABILITIES`.
    #[test]
    fn every_real_medic_can_treat_from_the_shelf() {
        let mut app = stock_app();
        burned_patient(&mut app, 8, 0.5);
        shelve(&mut app, Some("Kelotane"), "kelotane", 15);
        app.update();
        let ticket = app
            .world()
            .resource::<JobBoard>()
            .ticket(stock_ticket_id(MedicalCaseId(8)))
            .unwrap()
            .clone();
        for name in MEDICAL_CORE.iter().chain(MEDICAL_SUPPORT.iter()) {
            let profile = medical_profile(name).expect("rostered");
            assert!(
                ticket.available_to(&profile),
                "{name} cannot treat from stock"
            );
        }
    }

    fn readiness(app: &App) -> Vec<(String, super::super::aid::StockLevel)> {
        shelf_readiness(
            app.world().resource::<super::super::aid::AidIntakes>(),
            app.world().resource::<crate::chem_data::ChemDb>(),
        )
        .into_iter()
        .map(|reading| (reading.injury, reading.level))
        .collect()
    }

    /// The menu must say what staff would say, and staff read labels. A bottle
    /// of water labelled kelotane reads as burn stock; a bottle of real
    /// dylovene with nothing written on it does not count for anything. Counting
    /// contents instead would tell every client which bottle is fake.
    ///
    /// Falsified by counting unlabelled stock, or by reading contents instead
    /// of `label_treats`: Poison stops reading "out".
    #[test]
    fn readiness_counts_what_staff_can_read_not_what_is_in_the_bottle() {
        use super::super::aid::StockLevel;
        let mut app = stock_app();
        shelve(&mut app, Some("Kelotane"), "water", 10);
        shelve(&mut app, None, "dylovene", 30);

        assert_eq!(
            readiness(&app),
            vec![
                ("Burns".to_string(), StockLevel::Stocked),
                ("Trauma".to_string(), StockLevel::Out),
                ("Poison".to_string(), StockLevel::Out),
                ("Breathing".to_string(), StockLevel::Out),
                ("Concussion".to_string(), StockLevel::Out),
            ],
        );
    }

    /// Only complete 5u doses are promised; a partial remainder stays physical.
    #[test]
    fn a_used_up_bottle_drops_readiness_to_out() {
        use super::super::aid::StockLevel;
        let reading = |app: &App| {
            shelf_readiness(
                app.world().resource::<super::super::aid::AidIntakes>(),
                app.world().resource::<crate::chem_data::ChemDb>(),
            )[1]
            .clone()
        };
        let mut app = stock_app();
        shelve(&mut app, Some("Bicaridine"), "bicaridine", 6);
        assert_eq!(reading(&app).doses, 1);
        assert_eq!(reading(&app).partial, Units::whole(1));
        assert_eq!(reading(&app).level, StockLevel::Low);
        let bottle = app
            .world()
            .resource::<super::super::aid::AidIntakes>()
            .shelf(JobDomain::Medical)
            .next()
            .unwrap()
            .id;
        app.world_mut()
            .resource_mut::<super::super::aid::AidIntakes>()
            .take_dose(bottle, super::super::medical_stock::DOSE)
            .unwrap();
        assert_eq!(reading(&app).level, StockLevel::Out);
        assert_eq!(reading(&app).doses, 0);
        assert_eq!(reading(&app).remaining, Units::whole(1));
        assert_eq!(reading(&app).partial, Units::whole(1));
        assert_eq!(
            app.world()
                .resource::<super::super::aid::AidIntakes>()
                .get(bottle)
                .unwrap()
                .contents
                .total_volume(),
            Units::whole(1)
        );
    }

    /// You stock Medical while a case is already waiting on the counter.
    /// Nobody has set off yet, so Medical switches to the shelf and the
    /// counter request is withdrawn.
    #[test]
    fn stock_arriving_mid_case_replaces_an_unclaimed_counter_request() {
        let mut app = stock_app();
        burned_patient(&mut app, 7, 0.5);
        app.update();
        assert!(has_ticket(&app, JobTicketId(71)));

        shelve(&mut app, Some("Kelotane"), "kelotane", 15);
        app.update();
        assert!(!has_ticket(&app, JobTicketId(71)));
        assert!(has_ticket(&app, stock_ticket_id(MedicalCaseId(7))));
    }
    #[test]
    fn suitable_verified_specialist_stock_is_used_instead_of_ordering_again() {
        let mut app = stock_app();
        app.insert_resource(crate::orders::Shift {
            succeeded: 35,
            ..default()
        });
        burned_patient(&mut app, 31, 0.7);
        shelve(&mut app, Some("Rezadone"), "rezadone", 10);
        let db = crate::chem_data::ChemDb(chemistry());
        let batch = app
            .world()
            .resource::<super::super::AidIntakes>()
            .shelf(JobDomain::Medical)
            .next()
            .unwrap();
        let id = batch.id;
        let report =
            crate::analysis_reports::AnalysisReport::measure(&batch.contents, &db, 77, 0.0, None);
        app.world_mut()
            .resource_mut::<super::super::AidIntakes>()
            .note_evidence(id, Some(&report), None, &db);
        app.update();
        assert!(has_ticket(&app, stock_ticket_id(MedicalCaseId(31))));
        assert!(
            !has_ticket(&app, JobTicketId(311)),
            "no duplicate fresh-batch request"
        );
        let medic = app.world_mut().spawn_empty().id();
        medic_finishes(&mut app, stock_ticket_id(MedicalCaseId(31)), medic);
        assert_eq!(
            app.world()
                .resource::<super::super::AidIntakes>()
                .get(id)
                .unwrap()
                .contents
                .total_volume(),
            Units::whole(5)
        );
        assert!(matches!(
            case_status(&app, 31),
            MedicalCaseStatus::RecoveringFromTreatment { .. }
        ));
        assert!(app
            .world()
            .resource::<super::super::AidIntakes>()
            .get(id)
            .unwrap()
            .verified
            .is_some());
    }

    #[test]
    fn unverified_specialist_stock_cannot_satisfy_a_purity_controlled_case() {
        let mut app = stock_app();
        app.insert_resource(crate::orders::Shift {
            succeeded: 35,
            ..default()
        });
        burned_patient(&mut app, 32, 0.7);
        shelve(&mut app, Some("Rezadone"), "rezadone", 10);
        app.update();
        assert!(!has_ticket(&app, stock_ticket_id(MedicalCaseId(32))));
        assert!(has_ticket(
            &app,
            app.world()
                .resource::<MedicalCaseLedger>()
                .get(MedicalCaseId(32))
                .unwrap()
                .request_ticket
        ));
        assert_eq!(
            app.world()
                .resource::<super::super::AidIntakes>()
                .shelf(JobDomain::Medical)
                .next()
                .unwrap()
                .contents
                .total_volume(),
            Units::whole(10)
        );
    }
    #[test]
    fn saved_stock_rebinds_the_donor_account_without_blame_from_reused_entities() {
        for donor_connected in [true, false] {
            let mut app = stock_app();
            burned_patient(&mut app, 40, 0.5);
            shelve(&mut app, Some("Kelotane"), "kelotane", 10);
            let account = crate::net::AccountId::from_bytes([42; 16]);
            let decoy = app
                .world_mut()
                .spawn((
                    crate::player::Chemist {
                        client: bevy_replicon::prelude::ClientId::Server,
                    },
                    crate::player::PlayerAccount(crate::net::AccountId::from_bytes([1; 16])),
                ))
                .id();
            let id = app
                .world()
                .resource::<super::super::AidIntakes>()
                .shelf(JobDomain::Medical)
                .next()
                .unwrap()
                .id;
            let db = crate::chem_data::ChemDb(chemistry());
            app.world_mut()
                .resource_mut::<super::super::AidIntakes>()
                .note_evidence(id, None, Some(account), &db);
            let records = app
                .world()
                .resource::<super::super::AidIntakes>()
                .snapshot();
            app.world_mut()
                .resource_mut::<super::super::AidIntakes>()
                .restore(&records, decoy);
            let donor = donor_connected.then(|| {
                app.world_mut()
                    .spawn((
                        crate::player::Chemist {
                            client: bevy_replicon::prelude::ClientId::Client(decoy),
                        },
                        crate::player::PlayerAccount(account),
                    ))
                    .id()
            });
            app.update();
            let medic = app.world_mut().spawn_empty().id();
            medic_finishes(&mut app, stock_ticket_id(MedicalCaseId(40)), medic);
            let exposures: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<crate::chem_world::ChemicalExposure>>()
                .drain()
                .collect();
            assert_eq!(exposures.len(), 1);
            assert_eq!(
                exposures[0].actor, donor,
                "account ownership survives reload or a disconnected donor"
            );
            assert_ne!(exposures[0].actor, Some(decoy));
        }
    }
}
