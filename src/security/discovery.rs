//! Physical discovery, separate from the private chemistry used to qualify it.
use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use chem_sim::{Category, ReagentId, StatusKind};
use rand::prelude::*;

use super::{officer_reads_the_labels, reads_as, Reads, Script};
use crate::body::{Bloodstream, Body};
use crate::chem_data::ChemDb;
use crate::chem_world::ChemicalPuddle;
use crate::containers::{Container, HeldBy, InSlot, InSlotB, InSlotC, InventorySlot, Stored};
use crate::crew::CrewMember;
use crate::lab::{Solid, WalkableAreas};
use crate::orders::{Department, Shift};
use crate::radio::{RadioChannel, RadioEntry, RadioLog};
use crate::utility_ai::{
    self as ai, ActionResult, ActionTarget, JobBoard, JobCapability, JobDomain, JobTicket,
    JobTicketId, JobTicketState, Normalized, ReservationKey, UtilityActionId,
    UtilityActionResolved, UtilityBucket,
};

const INSPECT_KIND: &str = "security.inspect_drugs";
const MAX_INSPECTIONS: usize = 1;
const ROUTINE_CHECK_COOLDOWN: f32 = 60.0;
const INSPECTION_REACH: f32 = 1.85;

#[derive(Default)]
struct Episode {
    reported: bool,
    clear_since: Option<f32>,
}

/// Authority-only episodes survive officer changes and physical evidence moves.
#[derive(Resource, Default)]
pub(crate) struct DrugObservations {
    episodes: HashMap<Entity, Episode>,
    symptoms: HashMap<Entity, HashMap<StatusKind, f32>>,
    examined_until: HashMap<Entity, f32>,
    routine_ready_at: f32,
    // Keep the bottle identity separate from JobTicket::subject: subject-bearing
    // work requires incident memory, whereas routine glassware checks do not.
    inspection_subjects: HashMap<JobTicketId, Entity>,
}

fn visible_symptom(kind: StatusKind) -> bool {
    matches!(
        kind,
        StatusKind::Hastened
            | StatusKind::Sluggish
            | StatusKind::Sedated
            | StatusKind::Drunk
            | StatusKind::Unsteady
            | StatusKind::Paranoid
            | StatusKind::Hallucinating
            | StatusKind::Euphoric
    )
}

impl DrugObservations {
    /// Called around real metabolism, including the last active/comedown tick.
    /// The expiry is bounded by the illicit symptom's timer: legal drugs cannot
    /// perpetually refresh a past illicit episode.
    pub(crate) fn record_symptoms(
        &mut self,
        who: Entity,
        blood: &chem_sim::Bloodstream,
        applications: impl IntoIterator<Item = (ReagentId, StatusKind, f32)>,
        db: &ChemDb,
        now: f32,
    ) {
        for (id, kind, seconds) in applications {
            if !visible_symptom(kind)
                || !db.reagents.get(id).categories.contains(&Category::Illicit)
            {
                continue;
            }
            let state = blood.status(kind);
            if state.intensity > 0.0 && state.remaining > 0.0 {
                let until = now + seconds.min(state.remaining) / kind.decay();
                let held = self
                    .symptoms
                    .entry(who)
                    .or_default()
                    .entry(kind)
                    .or_default();
                *held = held.max(until);
            }
        }
    }

    fn qualify(&mut self, who: Entity, qualifies: bool, now: f32, rearm: f32) {
        let episode = self.episodes.entry(who).or_default();
        if episode
            .clear_since
            .is_some_and(|since| now - since >= rearm)
        {
            episode.reported = false;
        }
        if qualifies {
            episode.clear_since = None;
        } else {
            let since = *episode.clear_since.get_or_insert(now);
            if now - since >= rearm {
                episode.reported = false;
            }
        }
    }

    fn claim(&mut self, who: Entity) -> bool {
        let episode = self.episodes.entry(who).or_default();
        if episode.reported {
            return false;
        }
        episode.reported = true;
        true
    }

    /// Merging a witnessed spill into an older, clean entity must not create
    /// another discovery of the same physical evidence.
    pub(crate) fn merge_spills(&mut self, keep: Entity, consume: Entity) {
        if let Some(other) = self.episodes.remove(&consume) {
            let held = self.episodes.entry(keep).or_default();
            held.reported |= other.reported;
            held.clear_since = None;
        }
        if let Some(until) = self.examined_until.remove(&consume) {
            let held = self.examined_until.entry(keep).or_default();
            *held = held.max(until);
        }
    }
}

fn alert(
    member: &CrewMember,
    body: Option<&Body>,
    blood: Option<&Bloodstream>,
    addictions: Option<&crate::addiction::Addictions>,
    script: Option<&crate::addiction::Script>,
) -> bool {
    Department::from_role(&member.role) == Some(Department::Security)
        && !body.is_some_and(|body| body.0.collapsed)
        && !blood.is_some_and(|blood| blood.0.incapacitated())
        && !addictions.zip(script).is_some_and(|(habits, script)| {
            habits
                .0
                .get(&member.name)
                .is_some_and(|habit| habit.weight >= script.hooked_at)
        })
}

fn announce(
    commands: &mut Commands,
    officer: Entity,
    name: &str,
    line: String,
    radio: &mut RadioLog,
    suspicion: &mut crate::antagonist::SecuritySuspicion,
    points: i32,
) {
    crate::speech::say(
        commands,
        officer,
        line.clone(),
        crate::speech::SpeechTone::Wary,
    );
    radio.push(
        RadioEntry::new(RadioChannel::Security, line)
            .speaker(name)
            .negative(),
    );
    crate::antagonist::nudge_suspicion(suspicion, points.max(0));
}

pub(super) fn notice_high(
    mut commands: Commands,
    time: Res<Time>,
    script: Option<Res<Script>>,
    areas: Option<Res<WalkableAreas>>,
    solids: Query<(&Transform, &Solid)>,
    addictions: Option<Res<crate::addiction::Addictions>>,
    addiction_script: Option<Res<crate::addiction::Script>>,
    officers: Query<(
        Entity,
        &CrewMember,
        &Transform,
        Option<&Body>,
        Option<&Bloodstream>,
    )>,
    people: Query<(Entity, &Transform, &Bloodstream, Option<&CrewMember>)>,
    mut observations: ResMut<DrugObservations>,
    mut suspicion: ResMut<crate::antagonist::SecuritySuspicion>,
    mut radio: ResMut<RadioLog>,
) {
    let (Some(script), Some(areas)) = (script, areas) else {
        return;
    };
    let now = time.elapsed_secs();
    let boxes: Vec<_> = solids
        .iter()
        .map(|(at, solid)| (at.translation, solid.half_extents))
        .collect();
    for (who, at, blood, member) in &people {
        let high = observations.symptoms.get(&who).is_some_and(|symptoms| {
            symptoms
                .iter()
                .any(|(kind, until)| *until > now && blood.0.status(*kind).intensity > 0.0)
        });
        observations.qualify(who, high, now, script.rearm_seconds);
        if !high || observations.episodes[&who].reported {
            continue;
        }
        // Officers do not report officers, however high. Security sampling
        // its own evidence locker is Security's business.
        if member
            .is_some_and(|member| Department::from_role(&member.role) == Some(Department::Security))
        {
            continue;
        }
        let hidden = blood.0.concealment();
        if let Some((officer, officer_name, ..)) =
            officers
                .iter()
                .find(|(officer, member, observer, body, blood)| {
                    *officer != who
                        && alert(
                            member,
                            *body,
                            *blood,
                            addictions.as_deref(),
                            addiction_script.as_deref(),
                        )
                        && ai::can_see(
                            observer.translation,
                            at.translation,
                            &areas,
                            &boxes,
                            ai::concealed_sight_range(hidden, 1.0),
                        )
                })
        {
            if observations.claim(who) {
                let subject = member.map_or("a chemist", |member| member.name.as_str());
                let room = areas.room_at(at.translation).unwrap_or("the station");
                announce(
                    &mut commands,
                    officer,
                    &officer_name.name,
                    format!(
                        "Dispatch, {subject} looks drugged in {room}. Chemistry may need a check."
                    ),
                    &mut radio,
                    &mut suspicion,
                    script.discovery_points,
                );
            }
        }
    }
    observations.symptoms.retain(|who, kinds| {
        let Ok((_, _, blood, _)) = people.get(*who) else {
            return false;
        };
        kinds.retain(|kind, until| *until > now && blood.0.status(*kind).intensity > 0.0);
        !kinds.is_empty()
    });
}

type Loose<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Container,
        Option<&'static crate::labels::Label>,
    ),
    (
        Without<HeldBy>,
        Without<InventorySlot>,
        Without<InSlot>,
        Without<InSlotB>,
        Without<InSlotC>,
        Without<Stored>,
        Without<crate::security_case::CaseCustody>,
        Without<crate::security_case::CaseSample>,
    ),
>;

fn illicit(db: &ChemDb, solution: &chem_sim::Solution) -> bool {
    solution.iter().any(|(id, volume)| {
        volume.is_positive() && db.reagents.get(id).categories.contains(&Category::Illicit)
    })
}

fn inspection_id(who: Entity) -> JobTicketId {
    JobTicketId(ai::stable_text_key(&format!(
        "security.inspect.{:016x}",
        who.to_bits()
    )))
}

fn publish_inspections(
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    script: Option<Res<Script>>,
    areas: Option<Res<WalkableAreas>>,
    nav: Option<Res<crate::nav::NavGraph>>,
    solids: Query<(&Transform, &Solid)>,
    containers: Loose,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    all_containers: Query<(Entity, &Container)>,
    officers: Query<
        (&CrewMember, &Transform, Option<&Body>, Option<&Bloodstream>),
        With<ai::UtilityAgent>,
    >,
    (addictions, addiction_script): (
        Option<Res<crate::addiction::Addictions>>,
        Option<Res<crate::addiction::Script>>,
    ),
    mut observations: ResMut<DrugObservations>,
    mut board: ResMut<JobBoard>,
    mut actions: Query<&mut ai::CurrentAction>,
) {
    let (Some(db), Some(script), Some(areas), Some(nav)) = (db, script, areas, nav) else {
        return;
    };
    let now = time.elapsed_secs();
    for (who, container) in &all_containers {
        observations.qualify(
            who,
            illicit(&db, &container.solution),
            now,
            script.rearm_seconds,
        );
    }
    let boxes: Vec<_> = solids
        .iter()
        .map(|(at, solid)| (at.translation, solid.half_extents))
        .collect();
    let mut targets: Vec<_> = containers
        .iter()
        .map(|(who, at, container, _)| (who, at.translation, &container.solution))
        .chain(
            puddles
                .iter()
                .filter(|(_, _, puddle)| puddle.on_floor())
                .map(|(who, at, puddle)| (who, at.translation, &puddle.solution)),
        )
        .collect();
    targets.sort_by_key(|(who, ..)| who.to_bits());
    let live: HashSet<_> = targets.iter().map(|(who, ..)| *who).collect();
    let canceled: Vec<_> = board
        .iter()
        .filter(|ticket| ticket.kind == INSPECT_KIND)
        .filter(|ticket| {
            ticket.deadline.is_some_and(|deadline| deadline <= now)
                || match ticket.target {
                    ActionTarget::Point(_) => observations
                        .inspection_subjects
                        .get(&ticket.id)
                        .is_none_or(|who| !live.contains(who)),
                    ActionTarget::Entity(who) => !live.contains(&who),
                }
        })
        .map(|ticket| ticket.id)
        .collect();
    for id in canceled {
        // Closing the ticket must also end its walk. Ordinary utility travel
        // suspends the action timeout while moving and otherwise keeps going.
        for mut action in &mut actions {
            if action.key.action == UtilityActionId::PerformJob && action.key.target_key == id.0 {
                action.finish(ActionResult::TimedOut);
            }
        }
        board.cancel(id);
        observations.inspection_subjects.remove(&id);
        observations.routine_ready_at = now + ROUTINE_CHECK_COOLDOWN;
    }
    if now < observations.routine_ready_at {
        return;
    }
    for (who, point, solution) in targets {
        observations.qualify(who, illicit(&db, solution), now, script.rearm_seconds);
        if observations.episodes[&who].reported
            || observations
                .examined_until
                .get(&who)
                .is_some_and(|until| *until > now)
            || board.ticket(inspection_id(who)).is_some()
            || board
                .iter()
                .filter(|ticket| ticket.kind == INSPECT_KIND)
                .count()
                >= MAX_INSPECTIONS
        {
            continue;
        }
        // Publishing depends on seeing glassware/liquid, never on its secret contents.
        // Inspect from adjacent open floor rather than inside the bottle's table.
        let approach = nav.standable_goal(point);
        if approach.xz().distance(point.xz()) > INSPECTION_REACH {
            continue;
        }
        let visible = officers.iter().any(|(member, observer, body, blood)| {
            alert(
                member,
                body,
                blood,
                addictions.as_deref(),
                addiction_script.as_deref(),
            ) && ai::can_see(observer.translation, point, &areas, &boxes, ai::SIGHT_RANGE)
                && nav.path(observer.translation, approach).is_some()
        });
        if !visible {
            continue;
        }
        let published = board.publish(JobTicket {
            id: inspection_id(who),
            domain: JobDomain::Security,
            kind: INSPECT_KIND.into(),
            // The room is public knowledge once an officer reports the visible object.
            target: ActionTarget::Point(approach),
            subject: None,
            reservation: ReservationKey(INSPECT_KIND.into()),
            reservation_capacity: 1,
            bucket: UtilityBucket::Routine,
            urgency: Normalized::new(0.55).unwrap(),
            required_capability: JobCapability::new("security.patrol"),
            created_at: now,
            deadline: Some(now + 15.0),
            risk: Normalized::ZERO,
            perform_seconds: 2.0,
            state: JobTicketState::Available,
        });
        if published.is_ok() {
            observations
                .inspection_subjects
                .insert(inspection_id(who), who);
        }
    }
    // Keep hidden/stored entities' episode credit; prune only despawned entities.
}

pub(super) fn apply_inspections(
    mut commands: Commands,
    time: Res<Time>,
    db: Option<Res<ChemDb>>,
    script: Option<Res<Script>>,
    areas: Option<Res<WalkableAreas>>,
    solids: Query<(&Transform, &Solid)>,
    containers: Loose,
    puddles: Query<(Entity, &Transform, &ChemicalPuddle)>,
    officers: Query<(&CrewMember, &Transform, Option<&Body>, Option<&Bloodstream>)>,
    addictions: Option<Res<crate::addiction::Addictions>>,
    addiction_script: Option<Res<crate::addiction::Script>>,
    mut results: MessageReader<UtilityActionResolved>,
    mut board: ResMut<JobBoard>,
    mut observations: ResMut<DrugObservations>,
    (shift, mut radio, mut suspicion, mut finds): (
        Res<Shift>,
        ResMut<RadioLog>,
        ResMut<crate::antagonist::SecuritySuspicion>,
        Option<ResMut<crate::utility_ai::security_asks::SecurityFinds>>,
    ),
) {
    let (Some(db), Some(script), Some(areas)) = (db, script, areas) else {
        return;
    };
    let boxes: Vec<_> = solids
        .iter()
        .map(|(at, solid)| (at.translation, solid.half_extents))
        .collect();
    for result in results
        .read()
        .filter(|result| result.key.action == UtilityActionId::PerformJob)
    {
        let id = JobTicketId(result.key.target_key);
        if !board
            .ticket(id)
            .is_some_and(|ticket| ticket.kind == INSPECT_KIND)
        {
            continue;
        }
        observations.routine_ready_at = time.elapsed_secs() + ROUTINE_CHECK_COOLDOWN;
        if result.result != ActionResult::Completed {
            if board
                .ticket(id)
                .is_some_and(|ticket| ticket.state == JobTicketState::Available)
            {
                if let Some(ticket) = board.cancel(id) {
                    if let Some(who) = observations.inspection_subjects.remove(&ticket.id) {
                        observations
                            .examined_until
                            .insert(who, time.elapsed_secs() + script.rearm_seconds);
                    }
                }
            }
            continue;
        }
        let Ok(ticket) = board.take_completed(id, result.claim) else {
            continue;
        };
        let Some(who) = observations.inspection_subjects.remove(&ticket.id) else {
            continue;
        };
        let now = time.elapsed_secs();
        observations
            .examined_until
            .insert(who, now + script.rearm_seconds);
        let Ok((member, officer_at, body, blood)) = officers.get(result.agent) else {
            continue;
        };
        if !alert(
            member,
            body,
            blood,
            addictions.as_deref(),
            addiction_script.as_deref(),
        ) {
            continue;
        }
        let point = containers
            .get(who)
            .ok()
            .map(|(_, at, _, _)| at.translation)
            .or_else(|| puddles.get(who).ok().map(|(_, at, _)| at.translation));
        let Some(point) = point else {
            continue;
        };
        let visible = officer_at.translation.xz().distance(point.xz()) <= INSPECTION_REACH
            && (officer_at.translation.y - point.y).abs() < 1.1
            && ai::can_see(
                officer_at.translation,
                point,
                &areas,
                &boxes,
                ai::SIGHT_RANGE,
            )
            && !boxes.iter().any(|(at, half)| {
                crate::interaction::authority_segment_blocked(
                    officer_at.translation + Vec3::Y * 0.65,
                    point,
                    *at,
                    *half,
                )
            });
        if !visible {
            continue;
        }
        let found = if let Ok((_, _, container, label)) = containers.get(who) {
            let uncovered = reads_as(&db, &container.solution, label) != Reads::Covered
                || officer_reads_the_labels(
                    shift.standing(Department::Security),
                    rand::rng().random(),
                );
            illicit(&db, &container.solution) && uncovered
        } else {
            puddles
                .get(who)
                .ok()
                .is_some_and(|(_, _, puddle)| illicit(&db, &puddle.solution))
        };
        // Outside Chemistry, a loose drug or a spill nobody has explained is
        // bagged for the lab to identify (`utility_ai::security_asks`).
        let room = areas.room_at(point);
        let in_chemistry =
            room.is_some_and(|room| crate::lab::ROOMS.iter().any(|r| r.name == room));
        if let (false, Some(finds)) = (in_chemistry, finds.as_deref_mut()) {
            let place = room.unwrap_or("a corridor");
            let bagged = match containers.get(who) {
                Ok((_, _, container, _)) => found.then(|| {
                    (
                        container.solution.clone(),
                        format!("a bottle lying loose in {place}"),
                    )
                }),
                Err(_) => puddles
                    .get(who)
                    .ok()
                    .filter(|(_, _, puddle)| {
                        puddle.solution.iter().any(|(id, amount)| {
                            amount.is_positive() && db.reagents.get(id).key != "water"
                        })
                    })
                    .map(|(_, _, puddle)| (puddle.solution.clone(), format!("a spill in {place}"))),
            };
            if let Some((sample, what)) = bagged {
                finds.offer_from(who, time.elapsed_secs(), sample, what);
            }
        }
        if found && observations.claim(who) {
            let room = areas.room_at(point).unwrap_or("the station");
            announce(
                &mut commands,
                result.agent,
                &member.name,
                format!("Dispatch, illicit chemicals found in {room}. Log a Chemistry inspection."),
                &mut radio,
                &mut suspicion,
                script.discovery_points,
            );
        }
    }
}

fn prune_observations(mut observations: ResMut<DrugObservations>, entities: Query<Entity>) {
    observations
        .episodes
        .retain(|who, _| entities.contains(*who));
    observations
        .examined_until
        .retain(|who, _| entities.contains(*who));
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<DrugObservations>()
        .add_systems(
            Update,
            (notice_high, prune_observations)
                .chain()
                .after(crate::body::run_metabolism)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            publish_inspections
                .in_set(ai::UtilityAiSet::BuildContext)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        )
        .add_systems(
            Update,
            apply_inspections
                .after(ai::UtilityAiSet::Resolve)
                .run_if(crate::net::is_authority)
                .run_if(in_state(crate::AppState::Playing))
                .run_if(crate::session::career_session),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chem_sim::{Route, Solution, Units};

    fn app() -> App {
        let mut areas = WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: -20.0,
                max_x: 20.0,
                min_z: -10.0,
                max_z: 10.0,
            },
            Some("Service".into()),
        );
        let nav = crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS);
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let script: super::super::SecurityScript =
            ron::from_str(include_str!("../../assets/data/station.security.ron")).unwrap();
        let mut app = App::new();
        app.insert_resource(db)
            .insert_resource(crate::threat::Authored(script))
            .insert_resource(areas)
            .insert_resource(nav)
            .init_resource::<Time>()
            .init_resource::<DrugObservations>()
            .init_resource::<crate::body::MetabolismClock>()
            .init_resource::<crate::antagonist::SecuritySuspicion>()
            .init_resource::<Shift>()
            .init_resource::<RadioLog>()
            .init_resource::<JobBoard>()
            .add_message::<UtilityActionResolved>();
        app
    }

    fn person(app: &mut App, name: &str, role: &str, x: f32) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: name.into(),
                    role: role.into(),
                },
                Transform::from_xyz(x, crate::crew::BODY_OFFSET, 0.0),
                Body::default(),
                Bloodstream::default(),
            ))
            .id()
    }

    fn dose(app: &mut App, who: Entity, key: &str, route: Route) {
        let db = ChemDb(app.world().resource::<ChemDb>().0.clone());
        let mut solution = Solution::unbounded();
        let _ = solution.add(db.reagent(key), Units::whole(10));
        let world = app.world_mut();
        let mut body = world.get::<Body>(who).unwrap().0;
        world
            .get_mut::<Bloodstream>(who)
            .unwrap()
            .0
            .receive(&mut solution, route, &mut body, &db);
        world.get_mut::<Body>(who).unwrap().0 = body;
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    fn pressure(app: &App) -> i32 {
        app.world()
            .resource::<crate::antagonist::SecuritySuspicion>()
            .level()
    }

    #[test]
    fn first_dose_resident_visitor_and_player_are_discovered_once_across_officers() {
        let mut app = app();
        app.add_systems(Update, (crate::body::run_metabolism, notice_high).chain());
        person(&mut app, "Reyes", "Security", 0.0);
        person(&mut app, "Bex", "Security", -1.0);
        let resident = person(&mut app, "Resident", "Service", 1.0);
        app.world_mut()
            .entity_mut(resident)
            .insert(crate::crew::StationResident);
        let visitor = person(&mut app, "Visitor", "Cargo", 2.0);
        let player = person(&mut app, "Player", "Chemistry", 3.0);
        app.world_mut()
            .entity_mut(player)
            .remove::<CrewMember>()
            .insert(crate::player::Chemist {
                client: bevy_replicon::prelude::ClientId::Server,
            });
        for who in [resident, visitor, player] {
            dose(&mut app, who, "space_drugs", Route::Injected);
        }
        step(&mut app, 2.1);
        assert_eq!(pressure(&app), 15);
        step(&mut app, 2.1);
        assert_eq!(pressure(&app), 15);
        assert_eq!(app.world().resource::<RadioLog>().entries.len(), 3);
    }

    #[test]
    fn legal_effects_unabsorbed_drugs_and_unrelated_symptoms_are_not_high() {
        for (drug, route) in [
            ("hyperzine", Route::Injected),
            ("space_drugs", Route::Ingested),
            ("krokodil", Route::Injected),
        ] {
            let mut app = app();
            app.add_systems(Update, (crate::body::run_metabolism, notice_high).chain());
            person(&mut app, "Reyes", "Security", 0.0);
            let who = person(&mut app, "Subject", "Service", 1.0);
            dose(&mut app, who, drug, route);
            app.world_mut()
                .get_mut::<Bloodstream>(who)
                .unwrap()
                .0
                .add_status(StatusKind::Hastened, 30.0, 1.0);
            step(&mut app, if route == Route::Ingested { 0.1 } else { 2.1 });
            assert_eq!(pressure(&app), 0, "{drug} through {route:?}");
        }
    }

    #[test]
    fn sightings_require_an_alert_unhooked_officer_range_visibility_and_concealment() {
        for mode in 0..6 {
            let mut app = app();
            app.add_systems(Update, (crate::body::run_metabolism, notice_high).chain());
            let officer = person(&mut app, "Reyes", "Security", 0.0);
            let who = person(
                &mut app,
                "Subject",
                "Service",
                if mode == 0 { 12.0 } else { 3.0 },
            );
            dose(&mut app, who, "space_drugs", Route::Injected);
            match mode {
                1 => {
                    app.world_mut().spawn((
                        Transform::from_xyz(1.5, 1.0, 0.0),
                        Solid {
                            half_extents: Vec3::new(0.2, 3.0, 4.0),
                        },
                    ));
                }
                2 => {
                    app.world_mut()
                        .get_mut::<Bloodstream>(officer)
                        .unwrap()
                        .0
                        .add_status(StatusKind::Sedated, 60.0, 4.0);
                }
                3 => {
                    app.world_mut()
                        .get_mut::<Body>(officer)
                        .unwrap()
                        .0
                        .collapsed = true;
                    app.world_mut()
                        .get_mut::<Body>(officer)
                        .unwrap()
                        .0
                        .damage
                        .brute = Units::whole(100);
                }
                4 => {
                    let script: crate::addiction::AddictionScript =
                        ron::from_str(include_str!("../../assets/data/station.addiction.ron"))
                            .unwrap();
                    let mut habits = crate::addiction::Addictions::default();
                    habits.0.insert(
                        "Reyes".into(),
                        crate::addiction::Habit {
                            reagent: "space_drugs".into(),
                            weight: script.hooked_at + 1.0,
                            dry_for: 0.0,
                            withdrawn: false,
                        },
                    );
                    app.insert_resource(habits)
                        .insert_resource(crate::threat::Authored(script));
                }
                5 => {
                    app.world_mut()
                        .get_mut::<Bloodstream>(who)
                        .unwrap()
                        .0
                        .add_status(StatusKind::Obscured, 60.0, 2.0);
                }
                _ => {}
            }
            step(&mut app, 2.1);
            assert_eq!(pressure(&app), 0, "mode {mode}");
        }
    }

    #[test]
    fn lingering_illicit_symptoms_survive_clearance_but_legal_refresh_cannot_extend_provenance() {
        let mut app = app();
        app.add_systems(Update, (crate::body::run_metabolism, notice_high).chain());
        let who = person(&mut app, "Subject", "Service", 1.0);
        dose(&mut app, who, "space_drugs", Route::Injected);
        step(&mut app, 2.1);
        app.world_mut()
            .get_mut::<Bloodstream>(who)
            .unwrap()
            .0
            .blood
            .clear();
        person(&mut app, "Reyes", "Security", 0.0);
        step(&mut app, 0.1);
        assert_eq!(pressure(&app), 5);
        let expiry =
            app.world().resource::<DrugObservations>().symptoms[&who][&StatusKind::Euphoric];
        app.world_mut()
            .get_mut::<Bloodstream>(who)
            .unwrap()
            .0
            .add_status(StatusKind::Euphoric, 90.0, 2.0);
        step(&mut app, 9.0);
        assert!(app.world().resource::<Time>().elapsed_secs() > expiry);
        assert!(!app
            .world()
            .resource::<DrugObservations>()
            .symptoms
            .contains_key(&who));
    }

    #[test]
    fn a_new_high_requires_ten_clear_seconds_and_cannot_report_itself() {
        let mut app = app();
        app.add_systems(Update, (crate::body::run_metabolism, notice_high).chain());
        let officer = person(&mut app, "Reyes", "Security", 0.0);
        dose(&mut app, officer, "space_drugs", Route::Injected);
        step(&mut app, 2.1);
        assert_eq!(pressure(&app), 0);
        let who = person(&mut app, "Subject", "Service", 1.0);
        dose(&mut app, who, "space_drugs", Route::Injected);
        step(&mut app, 2.1);
        assert_eq!(pressure(&app), 5);
        app.world_mut().get_mut::<Bloodstream>(who).unwrap().0 = Default::default();
        step(&mut app, 0.1);
        step(&mut app, 10.1);
        dose(&mut app, who, "space_drugs", Route::Injected);
        step(&mut app, 2.1);
        assert_eq!(pressure(&app), 10);
    }

    fn bottle(app: &mut App, key: &str) -> Entity {
        let mut container = Container::new(crate::containers::ContainerKind::LargeBeaker);
        let _ = container.solution.add(
            app.world().resource::<ChemDb>().reagent(key),
            Units::whole(10),
        );
        app.world_mut()
            .spawn((container, Transform::from_xyz(1.0, 0.7, 0.0)))
            .id()
    }

    fn inspection_app() -> (App, Entity) {
        let mut app = app();
        let officer = person(&mut app, "Reyes", "Security", 0.0);
        app.world_mut()
            .entity_mut(officer)
            .insert(ai::UtilityAgent::new(1, 0));
        app.add_systems(Update, (publish_inspections, apply_inspections).chain());
        (app, officer)
    }

    fn complete(app: &mut App, officer: Entity, subject: Entity) {
        let id = inspection_id(subject);
        let claim = ai::ReservationOwner {
            agent: officer,
            action_instance: 1,
        };
        let mut board = app.world_mut().resource_mut::<JobBoard>();
        board.claim(id, claim).unwrap();
        board.resolve(id, claim, ActionResult::Completed).unwrap();
        app.world_mut().write_message(UtilityActionResolved {
            agent: officer,
            key: ai::ActionKey {
                action: UtilityActionId::PerformJob,
                target_key: id.0,
            },
            claim,
            result: ActionResult::Completed,
        });
        step(app, 0.1);
    }

    #[test]
    fn glassware_on_a_table_gets_an_adjacent_floor_destination() {
        let (mut app, officer) = inspection_app();
        let bottle = bottle(&mut app, "water");
        // The visible room includes the table, but its occupied footprint is
        // absent from navigable floor. Glassware sits at x=1, open aisle x>=2.
        let mut floor = WalkableAreas::default();
        floor.push(
            crate::lab::Bounds {
                min_x: 2.0,
                max_x: 20.0,
                min_z: -10.0,
                max_z: 10.0,
            },
            Some("Service".into()),
        );
        app.insert_resource(crate::nav::NavGraph::build(&floor, crate::nav::NAV_RADIUS));
        app.world_mut()
            .get_mut::<Transform>(officer)
            .unwrap()
            .translation
            .x = 3.0;
        step(&mut app, 0.1);
        let ticket = app
            .world()
            .resource::<JobBoard>()
            .ticket(inspection_id(bottle))
            .unwrap();
        let ActionTarget::Point(approach) = ticket.target else {
            panic!("expected open floor");
        };
        assert!(approach.x > 2.0);
        assert!(approach.xz().distance(Vec2::new(1.0, 0.0)) <= INSPECTION_REACH);
        app.world_mut()
            .get_mut::<Transform>(officer)
            .unwrap()
            .translation
            .x = approach.x;
        complete(&mut app, officer, bottle);
        assert_eq!(pressure(&app), 0);
    }

    #[test]
    fn routine_check_does_not_recruit_a_squad_or_chain_through_every_bottle() {
        let (mut app, officer) = inspection_app();
        let first = bottle(&mut app, "water");
        let second = bottle(&mut app, "water");
        person(&mut app, "Novak", "Security", 0.0);
        person(&mut app, "Dlamini", "Security", 0.0);
        step(&mut app, 0.1);
        let board = app.world().resource::<JobBoard>();
        assert_eq!(
            board
                .iter()
                .filter(|ticket| ticket.kind == INSPECT_KIND)
                .count(),
            1
        );
        let ticket = board
            .iter()
            .find(|ticket| ticket.kind == INSPECT_KIND)
            .unwrap();
        let selected = *app
            .world()
            .resource::<DrugObservations>()
            .inspection_subjects
            .get(&ticket.id)
            .unwrap();
        assert!(selected == first || selected == second);
        let other = if selected == first { second } else { first };
        assert_eq!(ticket.subject, None);
        assert_eq!(
            app.world()
                .resource::<DrugObservations>()
                .inspection_subjects
                .get(&ticket.id),
            Some(&selected)
        );
        assert!(matches!(ticket.target, ActionTarget::Point(_)));
        complete(&mut app, officer, selected);
        step(&mut app, 1.0);
        assert!(app
            .world()
            .resource::<JobBoard>()
            .ticket(inspection_id(other))
            .is_none());
        assert_eq!(pressure(&app), 0);
        step(&mut app, ROUTINE_CHECK_COOLDOWN);
        assert_eq!(
            app.world()
                .resource::<JobBoard>()
                .iter()
                .filter(|ticket| ticket.kind == INSPECT_KIND)
                .count(),
            1
        );
    }

    #[test]
    fn expired_routine_walk_closes_and_cools_down_instead_of_recruiting_again() {
        let (mut app, officer) = inspection_app();
        let bottle = bottle(&mut app, "water");
        step(&mut app, 0.1);
        let id = inspection_id(bottle);
        app.world_mut()
            .resource_mut::<JobBoard>()
            .claim(
                id,
                ai::ReservationOwner {
                    agent: officer,
                    action_instance: 1,
                },
            )
            .unwrap();
        app.world_mut()
            .entity_mut(officer)
            .insert(ai::CurrentAction {
                key: ai::ActionKey {
                    action: UtilityActionId::PerformJob,
                    target_key: id.0,
                },
                bucket: UtilityBucket::Routine,
                phase: ai::ActionPhase::Traveling,
                target: None,
                reservation: None,
                reservation_capacity: 1,
                elapsed: 0.0,
                phase_elapsed: 0.0,
                perform_for: 2.0,
                minimum_commitment: 0.0,
                timeout: 62.0,
                interrupt_policy: ai::InterruptPolicy::Emergency,
                instance: 1,
                result: None,
            });
        assert!(app
            .world()
            .resource::<JobBoard>()
            .ticket(inspection_id(bottle))
            .is_some());
        step(&mut app, 16.0);
        let action = app.world().get::<ai::CurrentAction>(officer).unwrap();
        assert_eq!(action.phase, ai::ActionPhase::Resolving);
        assert_eq!(action.result, Some(ActionResult::TimedOut));
        assert!(app
            .world()
            .resource::<JobBoard>()
            .ticket(inspection_id(bottle))
            .is_none());
        step(&mut app, 1.0);
        assert!(app
            .world()
            .resource::<JobBoard>()
            .ticket(inspection_id(bottle))
            .is_none());
        assert_eq!(pressure(&app), 0);
    }

    #[test]
    fn examination_is_physical_and_publishing_does_not_reveal_contents() {
        for key in ["space_drugs", "water", "ephedrine", "empty"] {
            let (mut app, officer) = inspection_app();
            let bottle = bottle(&mut app, if key == "empty" { "water" } else { key });
            if key == "empty" {
                app.world_mut()
                    .get_mut::<Container>(bottle)
                    .unwrap()
                    .solution
                    .clear();
            }
            step(&mut app, 0.1);
            assert_eq!(pressure(&app), 0);
            assert_eq!(
                app.world()
                    .resource::<JobBoard>()
                    .ticket(inspection_id(bottle))
                    .unwrap()
                    .perform_seconds,
                2.0
            );
            complete(&mut app, officer, bottle);
            assert_eq!(pressure(&app), if key == "space_drugs" { 5 } else { 0 });
            step(&mut app, 12.0);
            assert_eq!(pressure(&app), if key == "space_drugs" { 5 } else { 0 });
        }
    }

    #[test]
    fn cleanup_range_and_label_cover_are_rechecked_when_examination_finishes() {
        for mode in 0..4 {
            let (mut app, officer) = inspection_app();
            let bottle = bottle(&mut app, "space_drugs");
            step(&mut app, 0.1);
            match mode {
                0 => app
                    .world_mut()
                    .get_mut::<Container>(bottle)
                    .unwrap()
                    .solution
                    .clear(),
                1 => {
                    app.world_mut()
                        .get_mut::<Transform>(officer)
                        .unwrap()
                        .translation
                        .x = 5.0
                }
                2 => {
                    app.world_mut()
                        .entity_mut(bottle)
                        .insert(crate::labels::Label("bicaridine".into()));
                    app.world_mut()
                        .resource_mut::<Shift>()
                        .adjust(Department::Security, 6);
                }
                3 => {
                    app.world_mut().spawn((
                        Transform::from_xyz(0.5, 1.0, 0.0),
                        Solid {
                            half_extents: Vec3::new(0.1, 2.0, 3.0),
                        },
                    ));
                }
                _ => unreachable!(),
            }
            complete(&mut app, officer, bottle);
            assert_eq!(pressure(&app), 0, "mode {mode}");
        }
    }

    #[test]
    fn a_spill_is_discovered_once_and_merging_carries_its_credit() {
        let (mut app, officer) = inspection_app();
        let db = app.world().resource::<ChemDb>();
        let mut liquid = Solution::unbounded();
        let _ = liquid.add(db.reagent("space_drugs"), Units::whole(10));
        let spill = app
            .world_mut()
            .spawn((
                ChemicalPuddle::from_solution(liquid, None),
                Transform::from_xyz(1.0, 0.0, 0.0),
            ))
            .id();
        step(&mut app, 0.1);
        complete(&mut app, officer, spill);
        assert_eq!(pressure(&app), 5);
        let keep = app.world_mut().spawn_empty().id();
        let mut observations = app.world_mut().resource_mut::<DrugObservations>();
        observations.merge_spills(keep, spill);
        assert!(!observations.claim(keep));
        assert!(!observations.episodes.contains_key(&spill));
    }

    #[test]
    fn starting_another_career_discards_discovery_credit_and_lingering_provenance() {
        let mut app = app();
        let who = person(&mut app, "Subject", "Service", 1.0);
        {
            let mut observations = app.world_mut().resource_mut::<DrugObservations>();
            observations.claim(who);
            observations
                .symptoms
                .entry(who)
                .or_default()
                .insert(StatusKind::Euphoric, 100.0);
            observations.examined_until.insert(who, 10.0);
        }
        crate::session::clear_session_state(app.world_mut());
        let observations = app.world().resource::<DrugObservations>();
        assert!(observations.episodes.is_empty());
        assert!(observations.symptoms.is_empty());
        assert!(observations.examined_until.is_empty());
    }
}
