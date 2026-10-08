//! Replaceable trace contributions and bounded, physical resident arrests.
use super::*;
use crate::{
    arc::CampaignId,
    crew::{Errand, ErrandGoal, ErrandOutcome, ErrandResolved, StationResident},
    spy::{OperativeCustody, SpyPhase, SpyState},
    utility_ai::{ControlOwner, CurrentAction, LocomotionOwner, UtilityAgent},
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Investigation {
    pub campaign: CampaignId,
    /// Retain the operation's cover when a later campaign replaces SpyState.
    pub operative: String,
    pub arrests: Vec<WrongHold>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WrongHold {
    pub resident: String,
    pub remaining: f32,
    pub release_reason: Option<String>,
}

fn scores(
    state: &SecurityCaseState,
    case: &Investigation,
    script: &evidence::EvidenceScript,
) -> BTreeMap<String, f32> {
    let mut totals = BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    for trace in state
        .traces
        .iter()
        .filter(|t| t.campaign == case.campaign && t.delivered)
    {
        // Even a duplicate saved row cannot turn a copied report into evidence.
        if !seen.insert(trace.id) {
            continue;
        }
        if let Some(finding) = &trace.finding {
            if let Some(name) = script.suspect(finding, &case.operative) {
                *totals.entry(name.to_owned()).or_default() += finding.confidence.clamp(0.0, 100.0);
            }
        }
    }
    totals
}

pub(super) fn summary(state: &SecurityCaseState, script: &evidence::EvidenceScript) -> String {
    state
        .investigations
        .iter()
        .map(|case| docket(state, case, script))
        .collect::<Vec<_>>()
        .join("\n\n")
}
fn docket(
    state: &SecurityCaseState,
    case: &Investigation,
    script: &evidence::EvidenceScript,
) -> String {
    let mut text = format!("SUSPECTS — CASE {:016X}\nArrest requires {:.0} points from distinct traces. Each trace's latest finding replaces its previous contribution.", case.campaign.0, script.arrest_points);
    for (name, points) in scores(state, case, script) {
        text.push_str(&format!(
            "\n{name}: {points:.0}/{:.0} — {}",
            script.arrest_points,
            if points >= script.arrest_points {
                "arrest authorized"
            } else {
                "insufficient evidence"
            }
        ));
    }
    for arrest in &case.arrests {
        text.push_str(&format!(
            "\n{}: {}",
            arrest.resident,
            arrest.release_reason.as_ref().map_or_else(
                || format!("temporary hold, {:.0}s remaining", arrest.remaining.ceil()),
                |reason| format!("released — {reason}")
            )
        ));
    }
    text
}
pub(super) fn annotate(
    response: &mut CaseConversationOpened,
    state: &SecurityCaseState,
    script: &evidence::EvidenceScript,
) {
    if let Some(trace) = state.traces.iter().find(|t| t.id == response.case) {
        if let Some(case) = state
            .investigations
            .iter()
            .find(|c| c.campaign == trace.campaign)
        {
            response
                .text
                .push_str(&format!("\n\n{}", docket(state, case, script)));
        }
    }
}

#[derive(Component)]
pub(super) struct HeldResident {
    campaign: CampaignId,
}
#[derive(Component)]
struct ArrestWalk {
    campaign: CampaignId,
    suspect: String,
    target: Entity,
}

/// Rebuild transient custody from the world save before residents select work.
/// Emergency controllers retain ownership until their normal handoff completes.
#[allow(clippy::type_complexity)]
pub(super) fn restore_holds(
    mut commands: Commands,
    state: Res<SecurityCaseState>,
    mut residents: Query<
        (
            Entity,
            &CrewMember,
            Option<&HeldResident>,
            Option<&CurrentAction>,
            &mut ControlOwner,
            &mut LocomotionOwner,
            Has<NpcCommitment>,
        ),
        With<StationResident>,
    >,
) {
    for (entity, member, held, action, mut owner, mut locomotion, committed) in &mut residents {
        let active = state.investigations.iter().find(|case| {
            if held.is_some_and(|h| h.campaign != case.campaign) {
                return false;
            }
            case.arrests.iter().any(|a| {
                a.resident == member.name && a.remaining > 0.0 && a.release_reason.is_none()
            })
        });
        if matches!(
            *owner,
            ControlOwner::Incapacitated | ControlOwner::MedicalTransport
        ) {
            continue;
        }
        if let Some(case) = active {
            if held.is_none() && committed {
                continue;
            }
            if *owner == ControlOwner::UtilityAction {
                if crate::utility_ai::interrupt_utility_action(
                    &mut commands,
                    entity,
                    action,
                    &mut owner,
                    &mut locomotion,
                    ControlOwner::ScriptedErrand,
                    LocomotionOwner::None,
                )
                .is_err()
                {
                    continue;
                }
            }
            if *owner == ControlOwner::ScriptedErrand && held.is_none() {
                commands.entity(entity).remove::<CrewRoute>().insert((
                    HeldResident {
                        campaign: case.campaign,
                    },
                    NpcCommitment,
                    crate::spy::custody::Prisoner::temporary(),
                ));
            }
        } else if held.is_some() {
            // Only the commitment installed by this hold is removed.
            if *owner == ControlOwner::ScriptedErrand {
                let _ = crate::utility_ai::try_handoff(
                    &mut owner,
                    ControlOwner::ScriptedErrand,
                    ControlOwner::UtilityAction,
                );
                *locomotion = LocomotionOwner::None;
                commands.entity(entity).remove::<(Errand, CrewRoute)>();
            }
            commands
                .entity(entity)
                .remove::<(HeldResident, NpcCommitment, crate::spy::custody::Prisoner)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_plugins_have_compatible_update_ordering() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::state::app::StatesPlugin,
            bevy::asset::AssetPlugin::default(),
            RepliconPlugins,
        ))
        .init_state::<AppState>()
        .add_plugins((
            crate::crew::CrewPlugin,
            crate::utility_ai::UtilityAiPlugin,
            crate::world_state::WorldStatePlugin,
            crate::spy::SpyPlugin,
            SecurityCasePlugin,
        ));
        app.finish();
        app.cleanup();
        let mut schedule = app
            .world_mut()
            .resource_mut::<Schedules>()
            .remove(Update)
            .unwrap();
        schedule
            .initialize(app.world_mut())
            .expect("production schedule must have no ownership conflicts or ordering cycles");
    }
    #[test]
    fn a_private_operation_has_no_public_docket_until_a_trace_is_discovered() {
        let (mut app, _, _) = app();
        let script: crate::spy::SpyScript =
            ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
        let name = app
            .world()
            .resource::<SpyState>()
            .0
            .as_ref()
            .unwrap()
            .cover(&script)
            .name
            .clone();
        app.insert_resource(crate::threat::Authored(script));
        {
            let mut state = app.world_mut().resource_mut::<SecurityCaseState>();
            state.traces.clear();
            state.investigations.clear();
        }
        tick(&mut app, 0.1);
        assert!(app
            .world()
            .resource::<SecurityCaseState>()
            .investigations
            .is_empty());
        app.world_mut()
            .resource_mut::<SecurityCaseState>()
            .traces
            .push(trace(1, "space_lube", 95.0));
        tick(&mut app, 0.1);
        assert_eq!(
            app.world().resource::<SecurityCaseState>().investigations[0].operative,
            name
        );
    }
    #[test]
    fn surrender_alone_does_not_end_an_innocents_hold() {
        let (mut app, suspect, _) = app();
        arrest(&mut app);
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .custody = OperativeCustody::Surrendered;
        tick(&mut app, 1.0);
        assert!(
            app.world().resource::<SecurityCaseState>().investigations[0].arrests[0]
                .release_reason
                .is_none()
        );
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .custody = OperativeCustody::Secured;
        tick(&mut app, 0.1);
        tick(&mut app, 0.1);
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
    }
    #[test]
    fn campaign_end_releases_even_before_spy_phase_is_updated() {
        let (mut app, suspect, _) = app();
        arrest(&mut app);
        let mut campaign =
            crate::arc::Campaign::new(crate::arc::AntagId::Spy, crate::arc::Mode::Chemist, 4);
        campaign.sole_mut().id = CampaignId(9);
        campaign.sole_mut().outcome = Some(crate::arc::ArcOutcome::StoppedUncaught);
        app.insert_resource(campaign);
        tick(&mut app, 0.1);
        tick(&mut app, 0.1);
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
    }
    fn trace(id: u64, key: &str, confidence: f32) -> evidence::TraceCase {
        evidence::TraceCase {
            id,
            campaign: CampaignId(9),
            sample: id + 100,
            at: [0.0; 3],
            collected: true,
            delivered: true,
            retry_left: 0.0,
            next_revision: 1,
            kind: if id == 1 {
                evidence::TraceKind::Clamp
            } else {
                evidence::TraceKind::Crate
            },
            finding: Some(evidence::TraceFinding {
                report: id,
                scanned_at: 1.0,
                compound: Some(key.into()),
                reagent: Some(key.into()),
                source: None,
                confidence,
                revision: 1,
            }),
        }
    }
    fn docket() -> Investigation {
        Investigation {
            campaign: CampaignId(9),
            operative: "Kit Operator".into(),
            arrests: Vec::new(),
        }
    }
    #[test]
    fn independent_traces_cross_threshold_but_replacements_and_copies_do_not_stack() {
        let script = evidence::EvidenceScript::default();
        let case = docket();
        let mut state = SecurityCaseState {
            traces: vec![
                trace(1, "space_lube", 32.0),
                trace(2, "space_drugs", 32.0),
                trace(3, "space_lube", 32.0),
            ],
            ..default()
        };
        assert_eq!(scores(&state, &case, &script)["Kit Operator"], 96.0);
        state.traces = vec![trace(1, "space_lube", 95.0), trace(2, "space_drugs", 95.0)];
        assert_eq!(scores(&state, &case, &script)["Kit Operator"], 190.0);
        state.traces.push(state.traces[0].clone());
        assert_eq!(scores(&state, &case, &script)["Kit Operator"], 190.0);
        state.traces[1] = trace(2, "space_cleaner", 95.0);
        let corrected = scores(&state, &case, &script);
        assert_eq!(corrected["Kit Operator"], 95.0);
        assert_eq!(corrected["Janitor Malik"], 95.0);
        state.traces[1].finding = None;
        assert!(!scores(&state, &case, &script).contains_key("Janitor Malik"));
    }
    #[test]
    fn authored_stores_map_to_the_approved_people_and_legacy_findings() {
        let script = evidence::EvidenceScript::default();
        for (key, name) in [
            ("space_lube", "Kit Operator"),
            ("space_drugs", "Kit Operator"),
            ("space_cleaner", "Janitor Malik"),
            ("ethanol", "Steward Amari"),
            ("bicaridine", "Dr. Vance"),
            ("kelotane", "Nurse Okonkwo"),
            ("oil", "Tech Lindqvist"),
        ] {
            let finding = trace(1, key, 95.0).finding.unwrap();
            assert_eq!(script.suspect(&finding, "Kit Operator"), Some(name));
        }
        let mut old = trace(1, "space_lube", 95.0).finding.unwrap();
        old.reagent = None;
        old.source = Some("operative kit stores".into());
        assert_eq!(script.suspect(&old, "Kit Operator"), Some("Kit Operator"));
        old.confidence = f32::NAN;
        assert_eq!(script.suspect(&old, "Kit Operator"), None);
    }
    fn resident(app: &mut App, name: &str, role: &str, at: Vec3, id: u64) -> Entity {
        app.world_mut()
            .spawn((
                CrewMember {
                    name: name.into(),
                    role: role.into(),
                },
                StationResident,
                Body::default(),
                Bloodstream::default(),
                Transform::from_translation(at),
                crate::utility_ai::UtilityControlBundle::new(UtilityAgent::new(id, 0)),
            ))
            .id()
    }
    fn app() -> (App, Entity, Entity) {
        let mut app = App::new();
        let areas = crate::lab::WalkableAreas::from_floor_plan();
        let at = areas
            .regions()
            .iter()
            .find(|r| r.room.as_deref() == Some("Mixing Hall"))
            .unwrap()
            .bounds
            .center()
            .with_y(crate::crew::BODY_OFFSET);
        let op = ron::from_str("(campaign:(9),phase:TheftAttempt,begin_in:0.0,tamper_stock:2,disruption_stock:1,tamper:Armed,freight:None,cartridge:Locker,exposed:false,custody:Free,operative_at:None,tamper_reported:true,crate_noticed:false)").unwrap();
        app.init_resource::<Time>()
            .init_resource::<RadioLog>()
            .init_resource::<Shift>()
            .init_resource::<evidence::EvidenceScript>()
            .insert_resource(SpyState(Some(op)))
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
            .insert_resource(areas)
            .insert_resource(SecurityCaseState {
                traces: vec![
                    trace(1, "space_cleaner", 95.0),
                    trace(2, "space_cleaner", 95.0),
                ],
                investigations: vec![docket()],
                ..default()
            })
            .add_message::<ErrandResolved>()
            .add_systems(
                Update,
                (restore_holds, crate::crew::run_errands, update).chain(),
            );
        let suspect = resident(&mut app, "Janitor Malik", "Service", at, 1);
        let officer = resident(&mut app, "Officer Reyes", "Security", at + Vec3::X * 6.0, 2);
        (app, suspect, officer)
    }
    fn tick(app: &mut App, dt: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(dt));
        app.update();
    }
    fn arrest(app: &mut App) {
        for _ in 0..100 {
            tick(app, 0.2);
            if !app.world().resource::<SecurityCaseState>().investigations[0]
                .arrests
                .is_empty()
            {
                return;
            }
        }
        panic!("officer did not physically arrest the resident");
    }
    #[test]
    fn physical_wrong_arrest_preserves_resident_and_roster_and_charges_once() {
        let (mut app, suspect, officer) = app();
        // Standing is sparse in a fresh Shift. Seed the authored roster so
        // this checks preservation, rather than lazy creation of zero entries.
        {
            let mut shift = app.world_mut().resource_mut::<Shift>();
            for department in crate::orders::Department::ALL {
                shift.adjust(department, 0);
            }
            shift.adjust_npc("Janitor Malik", 4);
        }
        let before = app.world().resource::<Shift>().npc_standing.clone();
        tick(&mut app, 0.1);
        assert!(
            app.world().resource::<SecurityCaseState>().investigations[0]
                .arrests
                .is_empty()
        );
        assert!(app.world().get::<Errand>(officer).is_some());
        assert_eq!(app.world().resource::<Shift>().npc_standing, before);
        arrest(&mut app);
        assert!(app.world().get::<StationResident>(suspect).is_some());
        assert!(app.world().get::<NpcCommitment>(suspect).is_some());
        assert_eq!(
            app.world().get::<ControlOwner>(suspect),
            Some(&ControlOwner::ScriptedErrand)
        );
        let after = app.world().resource::<Shift>().npc_standing.clone();
        assert_eq!(after.len(), before.len());
        for name in crate::orders::Department::Security.members() {
            assert_eq!(
                after[*name],
                (before[*name] - 3).max(crate::orders::STANDING_FLOOR)
            );
        }
        assert_eq!(after["Janitor Malik"], before["Janitor Malik"]);
        tick(&mut app, 180.0);
        tick(&mut app, 0.1);
        tick(&mut app, 20.0);
        assert!(app.world().get_entity(suspect).is_ok());
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
        assert!(app
            .world()
            .get::<crate::spy::custody::Prisoner>(suspect)
            .is_none());
        assert_eq!(
            app.world().get::<ControlOwner>(suspect),
            Some(&ControlOwner::UtilityAction)
        );
        assert_eq!(app.world().resource::<Shift>().npc_standing, after);
        assert_eq!(
            app.world().resource::<SecurityCaseState>().investigations[0]
                .arrests
                .len(),
            1
        );
    }
    #[test]
    fn corrections_cancel_pending_arrests_and_release_actual_holds() {
        let (mut app, suspect, officer) = app();
        tick(&mut app, 0.1);
        app.world_mut().resource_mut::<SecurityCaseState>().traces[1].finding = None;
        tick(&mut app, 0.1);
        assert!(app.world().get::<Errand>(officer).is_none());
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
        assert!(
            app.world().resource::<SecurityCaseState>().investigations[0]
                .arrests
                .is_empty()
        );
        app.world_mut().resource_mut::<SecurityCaseState>().traces[1] =
            trace(2, "space_cleaner", 95.0);
        arrest(&mut app);
        app.world_mut().resource_mut::<SecurityCaseState>().traces[1] = trace(2, "water", 0.0);
        tick(&mut app, 0.1);
        tick(&mut app, 0.1);
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
        assert!(
            app.world().resource::<SecurityCaseState>().investigations[0].arrests[0]
                .release_reason
                .as_ref()
                .unwrap()
                .contains("corrected")
        );
    }
    #[test]
    fn saved_holds_resume_remaining_time_without_a_second_penalty() {
        let (mut app, suspect, _) = app();
        arrest(&mut app);
        tick(&mut app, 60.0);
        let encoded = ron::to_string(&*app.world().resource::<SecurityCaseState>()).unwrap();
        let saved: SecurityCaseState = ron::from_str(&encoded).unwrap();
        let remaining = saved.investigations[0].arrests[0].remaining;
        assert!((remaining - 120.0).abs() < 0.1);
        let standing = app.world().resource::<Shift>().npc_standing.clone();
        app.world_mut().entity_mut(suspect).remove::<(
            HeldResident,
            NpcCommitment,
            crate::spy::custody::Prisoner,
        )>();
        *app.world_mut().get_mut::<ControlOwner>(suspect).unwrap() = ControlOwner::UtilityAction;
        app.insert_resource(saved);
        tick(&mut app, 1.0);
        assert!(app.world().get::<NpcCommitment>(suspect).is_some());
        assert_eq!(app.world().resource::<Shift>().npc_standing, standing);
        assert!(
            (app.world().resource::<SecurityCaseState>().investigations[0].arrests[0].remaining
                - (remaining - 1.0))
                .abs()
                < 0.01
        );
    }
    #[test]
    fn case_end_releases_hold_and_emergency_control_is_respected() {
        let (mut app, suspect, _) = app();
        arrest(&mut app);
        *app.world_mut().get_mut::<ControlOwner>(suspect).unwrap() = ControlOwner::MedicalTransport;
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .phase = SpyPhase::Resolved;
        tick(&mut app, 0.1);
        tick(&mut app, 0.1);
        assert_eq!(
            app.world().get::<ControlOwner>(suspect),
            Some(&ControlOwner::MedicalTransport)
        );
        assert_eq!(
            app.world().resource::<SecurityCaseState>().investigations[0].arrests[0].remaining,
            0.0
        );
        *app.world_mut().get_mut::<ControlOwner>(suspect).unwrap() = ControlOwner::ScriptedErrand;
        tick(&mut app, 0.1);
        assert_eq!(
            app.world().get::<ControlOwner>(suspect),
            Some(&ControlOwner::UtilityAction)
        );
        assert!(app.world().get::<NpcCommitment>(suspect).is_none());
    }
    #[test]
    fn laboratory_authorization_is_retracted_without_erasing_a_direct_sighting() {
        let (mut app, _, _) = app();
        app.world_mut().resource_mut::<SecurityCaseState>().traces =
            vec![trace(1, "space_lube", 95.0), trace(2, "space_drugs", 95.0)];
        tick(&mut app, 0.1);
        assert!(
            app.world()
                .resource::<SpyState>()
                .0
                .as_ref()
                .unwrap()
                .evidence_named
        );
        app.world_mut().resource_mut::<SecurityCaseState>().traces[1].finding = None;
        tick(&mut app, 0.1);
        assert!(
            !app.world()
                .resource::<SpyState>()
                .0
                .as_ref()
                .unwrap()
                .evidence_named
        );
        app.world_mut()
            .resource_mut::<SpyState>()
            .0
            .as_mut()
            .unwrap()
            .exposed = true;
        tick(&mut app, 0.1);
        assert!(
            app.world()
                .resource::<SpyState>()
                .0
                .as_ref()
                .unwrap()
                .exposed
        );
    }
}

#[derive(SystemParam)]
pub(crate) struct ArrestWorld<'w, 's> {
    spy: ResMut<'w, SpyState>,
    campaign: Option<Res<'w, crate::arc::Campaign>>,
    script: Option<Res<'w, crate::spy::Script>>,
    evidence: Res<'w, evidence::EvidenceScript>,
    shift: ResMut<'w, Shift>,
    residents: Query<
        'w,
        's,
        (
            Entity,
            &'static CrewMember,
            &'static Transform,
            &'static Body,
            &'static Bloodstream,
            Has<NpcCommitment>,
            Option<&'static CurrentAction>,
            &'static mut ControlOwner,
            &'static mut LocomotionOwner,
            Has<UtilityAgent>,
        ),
        (With<StationResident>, Without<ArrestWalk>),
    >,
    walking: Query<
        'w,
        's,
        (
            Entity,
            &'static ArrestWalk,
            &'static Transform,
            &'static mut ControlOwner,
            &'static mut LocomotionOwner,
            Has<Errand>,
        ),
        Without<NpcCommitment>,
    >,
}

pub(crate) fn update(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<SecurityCaseState>,
    mut world: ArrestWorld,
    mut done: MessageReader<ErrandResolved>,
    mut radio: ResMut<RadioLog>,
    mut retry: Local<f32>,
) {
    if let (Some(op), Some(script)) = (world.spy.0.as_ref(), world.script.as_ref()) {
        if !state
            .investigations
            .iter()
            .any(|c| c.campaign == op.campaign)
            && state.traces.iter().any(|t| t.campaign == op.campaign)
        {
            state.investigations.push(Investigation {
                campaign: op.campaign,
                operative: op.cover(&script.0).name.clone(),
                arrests: Vec::new(),
            });
        }
    }
    let totals: Vec<_> = state
        .investigations
        .iter()
        .map(|c| (c.campaign, scores(&state, c, &world.evidence)))
        .collect();
    let live = world
        .spy
        .0
        .as_ref()
        .filter(|op| {
            op.phase != SpyPhase::Resolved
                && matches!(
                    op.custody,
                    OperativeCustody::Free | OperativeCustody::Surrendered
                )
                && world.campaign.as_ref().is_none_or(|c| {
                    c.active_by_id(op.campaign)
                        .is_some_and(|a| a.outcome.is_none())
                })
        })
        .map(|op| op.campaign);
    if let Some(op) = world.spy.0.as_mut() {
        let name = state
            .investigations
            .iter()
            .find(|c| c.campaign == op.campaign)
            .map(|c| &c.operative);
        let points = totals
            .iter()
            .find(|(id, _)| *id == op.campaign)
            .and_then(|(_, t)| name.and_then(|n| t.get(n)))
            .copied()
            .unwrap_or(0.0);
        op.evidence_named = live == Some(op.campaign) && points >= world.evidence.arrest_points;
    }
    for case in &mut state.investigations {
        for hold in case
            .arrests
            .iter_mut()
            .filter(|a| a.release_reason.is_none())
        {
            hold.remaining = (hold.remaining - time.delta_secs()).max(0.0);
            let points = totals
                .iter()
                .find(|(id, _)| *id == case.campaign)
                .and_then(|(_, t)| t.get(&hold.resident))
                .copied()
                .unwrap_or(0.0);
            let reason = if live != Some(case.campaign) {
                Some("the operative was caught or the operation ended")
            } else if points < world.evidence.arrest_points {
                Some("corrected evidence no longer supports the hold")
            } else if hold.remaining <= 0.0 {
                Some("the temporary hold expired")
            } else {
                None
            };
            if let Some(reason) = reason {
                hold.remaining = 0.0;
                hold.release_reason = Some(reason.into());
                radio.push(
                    RadioEntry::new(
                        crate::radio::RadioChannel::Security,
                        format!("{} is released: {reason}.", hold.resident),
                    )
                    .speaker(BEX),
                );
            }
        }
    }
    let finished: Vec<_> = done.read().copied().collect();
    let authorized = |campaign, name: &str| {
        live == Some(campaign)
            && totals
                .iter()
                .find(|(id, _)| *id == campaign)
                .and_then(|(_, t)| t.get(name))
                .is_some_and(|p| *p >= world.evidence.arrest_points)
            && state
                .investigations
                .iter()
                .find(|c| c.campaign == campaign)
                .is_some_and(|c| {
                    c.operative != name && !c.arrests.iter().any(|a| a.resident == name)
                })
    };
    let mut arrested = Vec::new();
    for (officer, walk, at, mut owner, mut locomotion, walking) in &mut world.walking {
        if matches!(
            *owner,
            ControlOwner::Incapacitated | ControlOwner::MedicalTransport
        ) {
            continue;
        }
        let outcome = finished
            .iter()
            .find(|d| d.walker == officer)
            .map(|d| d.outcome);
        let valid = authorized(walk.campaign, &walk.suspect);
        if valid && outcome.is_none() && walking {
            continue;
        }
        if valid && outcome == Some(ErrandOutcome::Arrived) {
            if let Ok((
                target,
                member,
                there,
                body,
                blood,
                committed,
                action,
                mut target_owner,
                mut target_locomotion,
                _,
            )) = world.residents.get_mut(walk.target)
            {
                if member.name == walk.suspect
                    && !committed
                    && *target_owner == ControlOwner::UtilityAction
                    && !body.0.collapsed
                    && !blood.0.incapacitated()
                    && there.translation.distance(at.translation) <= 2.0
                {
                    if crate::utility_ai::interrupt_utility_action(
                        &mut commands,
                        target,
                        action,
                        &mut target_owner,
                        &mut target_locomotion,
                        ControlOwner::ScriptedErrand,
                        LocomotionOwner::None,
                    )
                    .is_err()
                    {
                        continue;
                    }
                    arrested.push((walk.campaign, member.name.clone()));
                    commands.entity(target).remove::<CrewRoute>().insert((
                        HeldResident {
                            campaign: walk.campaign,
                        },
                        NpcCommitment,
                        crate::spy::custody::Prisoner::temporary(),
                    ));
                }
            }
        }
        commands.entity(officer).remove::<ArrestWalk>();
        if *owner == ControlOwner::ScriptedErrand {
            commands.entity(officer).remove::<Errand>();
            let _ = crate::utility_ai::try_handoff(
                &mut owner,
                ControlOwner::ScriptedErrand,
                ControlOwner::UtilityAction,
            );
            *locomotion = LocomotionOwner::None;
        }
    }
    for (campaign, name) in arrested {
        if let Some(case) = state
            .investigations
            .iter_mut()
            .find(|c| c.campaign == campaign)
        {
            if case.arrests.iter().any(|a| a.resident == name) {
                continue;
            }
            case.arrests.push(WrongHold {
                resident: name.clone(),
                remaining: world.evidence.hold_seconds,
                release_reason: None,
            });
            world.shift.adjust(
                crate::orders::Department::Security,
                -world.evidence.wrong_arrest_penalty,
            );
            radio.push(RadioEntry::new(crate::radio::RadioChannel::Security, format!("{name} has been arrested on laboratory evidence. Temporary hold: {:.0} seconds. Security standing -{} for an innocent arrest.", world.evidence.hold_seconds, world.evidence.wrong_arrest_penalty)).speaker(BEX).negative());
        }
    }
    *retry = (*retry - time.delta_secs()).max(0.0);
    if *retry > 0.0 || world.walking.iter().next().is_some() {
        return;
    }
    let Some(campaign) = live else {
        return;
    };
    let Some(case) = state.investigations.iter().find(|c| c.campaign == campaign) else {
        return;
    };
    let Some((_, points)) = totals.iter().find(|(id, _)| *id == campaign) else {
        return;
    };
    let target =
        world
            .residents
            .iter()
            .find(|(_, member, _, body, blood, committed, _, owner, ..)| {
                member.role != "Security"
                    && member.name != case.operative
                    && !committed
                    && **owner == ControlOwner::UtilityAction
                    && !body.0.collapsed
                    && !blood.0.incapacitated()
                    && points
                        .get(&member.name)
                        .is_some_and(|p| *p >= world.evidence.arrest_points)
                    && !case.arrests.iter().any(|a| a.resident == member.name)
            });
    let Some((target, member, there, ..)) = target else {
        return;
    };
    let name = member.name.clone();
    let there = there.translation;
    let officer = world
        .residents
        .iter_mut()
        .filter(
            |(_, m, _, body, blood, committed, action, owner, _, utility)| {
                m.role == "Security"
                    && m.name != BEX
                    && !body.0.collapsed
                    && !blood.0.incapacitated()
                    && !committed
                    && *utility
                    && **owner == ControlOwner::UtilityAction
                    && !action
                        .is_some_and(|a| a.bucket == crate::utility_ai::UtilityBucket::Emergency)
            },
        )
        .min_by(|a, b| {
            a.2.translation
                .distance_squared(there)
                .total_cmp(&b.2.translation.distance_squared(there))
        });
    if let Some((entity, _, _, _, _, _, action, mut owner, mut locomotion, _)) = officer {
        if crate::utility_ai::interrupt_utility_action(
            &mut commands,
            entity,
            action,
            &mut owner,
            &mut locomotion,
            ControlOwner::ScriptedErrand,
            LocomotionOwner::Errand,
        )
        .is_ok()
        {
            crate::crew::send_on_errand(&mut commands, entity, ErrandGoal::Target(target));
            commands.entity(entity).insert(ArrestWalk {
                campaign,
                suspect: name,
                target,
            });
        }
    }
    *retry = 10.0;
}
