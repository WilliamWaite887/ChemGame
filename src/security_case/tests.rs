use super::*;

pub(super) fn db() -> ChemDb {
    ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    )
}

pub(super) fn order(db: &ChemDb) -> Order {
    Order {
        reagent: db.reagent("kelotane"),
        specific: true,
        minimum_purity: 0.7,
        amount: Units::whole(20),
        plea: "A patient needs treatment for burns.".into(),
        patience: 180.0,
        waited: 0.0,
        remedy: None,
        preferred_form: None,
    }
}
pub(super) fn chemical(db: &ChemDb, key: &str) -> Container {
    let mut c = Container::new(ContainerKind::Beaker);
    let _ = c.solution.add(db.reagent(key), Units::whole(20));
    c
}
struct Fixture {
    app: App,
    player: Entity,
    officer: Entity,
    customer: Entity,
    batch: Entity,
    locker: Entity,
    warden: Entity,
}
fn fixture() -> Fixture {
    let db = db();
    let order = order(&db);
    let batch_contents = chemical(&db, "kelotane");
    let original = AnalysisReport::measure(&batch_contents.solution, &db, 33, 0.0, Some(11));
    let mut app = App::new();
    app.insert_resource(db)
        .init_resource::<crate::nav::NavGraph>()
        .init_resource::<Time>()
        .init_resource::<RadioLog>()
        .init_resource::<evidence::EvidenceScript>()
        .add_message::<FromClient<OpenOrderConversation>>()
        .add_message::<FromClient<InteractRequested>>()
        .add_message::<FromClient<CaseActionRequested>>()
        .add_message::<ToClients<CaseConversationOpened>>()
        .add_systems(Update, (open, actions, advance).chain());
    let player = app
        .world_mut()
        .spawn((
            crate::player::Chemist {
                client: ClientId::Server,
            },
            Transform::from_xyz(0.0, 0.93, 1.0),
            Body::default(),
            Bloodstream::default(),
        ))
        .id();
    let officer = app
        .world_mut()
        .spawn((
            CrewMember {
                name: REYES.into(),
                role: "Security".into(),
            },
            Transform::from_xyz(0.0, 0.93, 0.0),
            Body::default(),
            Bloodstream::default(),
            CrewRoute::standing(),
            CaseOfficer,
            PendingOrder::new(
                order.clone(),
                crate::order_intake::RequestContext {
                    id: 77,
                    source: RequestSource::Security,
                    campaign: None,
                    greeting: crate::order_intake::GreetingKind::Ordinary,
                    step: None,
                },
            ),
            AwaitingConversation {
                id: 77,
                arrived: true,
            },
        ))
        .id();
    let customer = app
        .world_mut()
        .spawn((
            order.clone(),
            CrewMember {
                name: "Dr. Vance".into(),
                role: "Medical".into(),
            },
        ))
        .id();
    let batch = app
        .world_mut()
        .spawn((
            batch_contents,
            SampleId(33),
            Transform::from_xyz(1.0, 1.0, 0.0),
        ))
        .id();
    let locker = app
        .world_mut()
        .spawn((CaseLocker, Transform::from_xyz(20.0, 0.45, 0.0)))
        .id();
    let warden = app
        .world_mut()
        .spawn((
            CaseWarden,
            CrewMember {
                name: BEX.into(),
                role: "Security".into(),
            },
            Transform::from_xyz(20.0, 0.93, 1.0),
            Body::default(),
            Bloodstream::default(),
        ))
        .id();
    app.insert_resource(SecurityCaseState {
        active: Some(SecurityCase {
            id: 11,
            stage: Stage::Greeting,
            customer: "Dr. Vance".into(),
            explanation: order.plea.clone(),
            requirements: "20u burn medication".into(),
            batch_description: "Beaker on Chemistry worktop".into(),
            batch: 33,
            sample: 22,
            original,
            reference: None,
            notice_left: 0.0,
            created_at: 0.0,
        }),
        ..default()
    });
    app.insert_resource(Runtime {
        customer: Some(customer),
        requester: Some(officer),
        target: Some(batch),
        inspection_target: Some(Vec3::new(0.0, 0.0, 0.0)),
        ..default()
    });
    Fixture {
        app,
        player,
        officer,
        customer,
        batch,
        locker,
        warden,
    }
}
fn tick(app: &mut App, seconds: f32) {
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_secs_f32(seconds));
    app.update();
}
fn talk(f: &mut Fixture) {
    f.app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: OpenOrderConversation {
            target: f.officer,
            id: 77,
        },
    });
    tick(&mut f.app, 0.01);
}
fn action(f: &mut Fixture, target: Entity, action: CaseAction) {
    f.app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: CaseActionRequested {
            target,
            case: 11,
            action,
        },
    });
    tick(&mut f.app, 0.01);
}
fn hold(f: &mut Fixture) {
    talk(f);
    action(f, f.officer, CaseAction::RecordHold);
}
fn at_warden(f: &mut Fixture) {
    f.app
        .world_mut()
        .get_mut::<Transform>(f.player)
        .unwrap()
        .translation = Vec3::new(20.0, 0.93, 2.0);
    f.app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: InteractRequested { target: f.warden },
    });
    tick(&mut f.app, 0.01);
}
fn stage(f: &Fixture) -> Stage {
    f.app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap()
        .stage
}

#[test]
fn legitimate_finished_batch_selection_excludes_urgency_contamination_and_controlled_chemistry() {
    let db = db();
    let mut order = order(&db);
    let mut c = chemical(&db, "kelotane");
    assert!(eligible(&c, &order, &db));
    order.waited = 91.0;
    assert!(!eligible(&c, &order, &db));
    order.waited = 0.0;
    let _ = c.solution.add(db.reagent("space_drugs"), Units::ONE);
    assert!(!eligible(&c, &order, &db));
    let mut illicit = order;
    illicit.reagent = db.reagent("space_drugs");
    assert!(!eligible(&chemical(&db, "space_drugs"), &illicit, &db));
}
#[test]
fn opening_and_explaining_never_seizes_or_pauses() {
    let mut f = fixture();
    talk(&mut f);
    let officer = f.officer;
    action(&mut f, officer, CaseAction::Grounds);
    assert_eq!(stage(&f), Stage::Greeting);
    assert!(f.app.world().get::<CaseCustody>(f.batch).is_none());
    assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
}
#[test]
fn acknowledgment_without_opening_cannot_seize() {
    let mut f = fixture();
    let officer = f.officer;
    action(&mut f, officer, CaseAction::RecordHold);
    assert_eq!(stage(&f), Stage::Greeting);
}
#[test]
fn physical_hold_conserves_liquid_and_only_holds_affected_order() {
    let mut f = fixture();
    hold(&mut f);
    assert_eq!(stage(&f), Stage::Custody);
    assert_eq!(
        f.app
            .world()
            .get::<Container>(f.batch)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(19)
    );
    assert_eq!(
        f.app.world().get::<CaseCustody>(f.batch),
        Some(&CaseCustody(11))
    );
    assert_eq!(
        f.app.world().get::<OrderHold>(f.customer),
        Some(&OrderHold(11))
    );
    let mut q = f.app.world_mut().query::<(&Container, &CaseSample)>();
    assert_eq!(
        q.iter(f.app.world())
            .map(|(c, _)| c.solution.total_volume())
            .sum::<Units>(),
        Units::ONE
    );
}
#[test]
fn refusal_gives_full_notice_without_instant_custody() {
    let mut f = fixture();
    talk(&mut f);
    let officer = f.officer;
    action(&mut f, officer, CaseAction::Refuse);
    assert_eq!(stage(&f), Stage::Notice);
    tick(&mut f.app, 44.0);
    assert_eq!(stage(&f), Stage::Notice);
    assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
    tick(&mut f.app, 1.1);
    assert_eq!(stage(&f), Stage::Custody);
    assert_eq!(f.app.world().resource::<SecurityCaseState>().refusals, 1);
}
#[test]
fn inaccessible_or_changed_target_withdraws_without_substitution() {
    for removed in [false, true] {
        let mut f = fixture();
        talk(&mut f);
        if removed {
            f.app.world_mut().entity_mut(f.batch).insert(InventorySlot {
                owner: f.player,
                slot: crate::containers::CarrySlot::Pack(2),
            });
        } else {
            f.app
                .world_mut()
                .get_mut::<Container>(f.batch)
                .unwrap()
                .solution
                .take(Units::ONE);
        }
        let officer = f.officer;
        action(&mut f, officer, CaseAction::RecordHold);
        assert!(f
            .app
            .world()
            .resource::<SecurityCaseState>()
            .active
            .is_none());
        assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
    }
}
#[test]
fn officer_cannot_seize_through_a_wall_or_across_a_room() {
    for wall in [false, true] {
        let mut f = fixture();
        talk(&mut f);
        if wall {
            f.app.world_mut().spawn((
                Transform::from_xyz(0.5, 1.0, 0.0),
                crate::lab::Solid {
                    half_extents: Vec3::new(0.1, 2.0, 2.0),
                },
            ));
        } else {
            f.app
                .world_mut()
                .get_mut::<Transform>(f.batch)
                .unwrap()
                .translation
                .x = 12.0;
        }
        let officer = f.officer;
        action(&mut f, officer, CaseAction::RecordHold);
        assert!(f.app.world().get::<CaseCustody>(f.batch).is_none());
        assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
    }
}
#[test]
fn authentic_report_releases_custody_but_timer_waits_for_collection() {
    let mut f = fixture();
    hold(&mut f);
    at_warden(&mut f);
    let report = f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap()
        .reference
        .clone()
        .unwrap();
    f.app.world_mut().spawn((
        report,
        InventorySlot {
            owner: f.player,
            slot: crate::containers::CarrySlot::Pack(1),
        },
        crate::labels::Label("this is a prank".into()),
    ));
    let warden = f.warden;
    action(&mut f, warden, CaseAction::PresentReport);
    assert_eq!(stage(&f), Stage::Released);
    assert!(f.app.world().get::<OrderHold>(f.customer).is_some());
    at_warden(&mut f);
    action(&mut f, warden, CaseAction::Collect);
    assert!(f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .is_none());
    assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
    assert_eq!(
        f.app
            .world()
            .get::<Container>(f.batch)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(20)
    );
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().cooldown,
        1200.0
    );
}
#[test]
fn mismatched_report_and_remote_appeal_are_rejected() {
    let mut f = fixture();
    hold(&mut f);
    at_warden(&mut f);
    let mut report = f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap()
        .reference
        .clone()
        .unwrap();
    report.sample += 1;
    f.app.world_mut().spawn((
        report,
        InventorySlot {
            owner: f.player,
            slot: crate::containers::CarrySlot::Pack(1),
        },
    ));
    let warden = f.warden;
    action(&mut f, warden, CaseAction::PresentReport);
    assert_eq!(stage(&f), Stage::Custody);
    f.app
        .world_mut()
        .get_mut::<Transform>(f.player)
        .unwrap()
        .translation = Vec3::ZERO;
    action(&mut f, warden, CaseAction::VerifyCustody);
    assert_eq!(stage(&f), Stage::Custody);
}
#[test]
fn lost_sample_has_honest_verification_without_recreating_liquid() {
    let mut f = fixture();
    hold(&mut f);
    let mut q = f
        .app
        .world_mut()
        .query_filtered::<Entity, With<CaseSample>>();
    let sample = q.single(f.app.world()).unwrap();
    f.app.world_mut().despawn(sample);
    at_warden(&mut f);
    let warden = f.warden;
    action(&mut f, warden, CaseAction::VerifyCustody);
    assert_eq!(stage(&f), Stage::Released);
    at_warden(&mut f);
    action(&mut f, warden, CaseAction::Collect);
    assert_eq!(
        f.app
            .world()
            .get::<Container>(f.batch)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(19)
    );
}
#[test]
fn duplicate_collection_cannot_duplicate_batch_or_close_another_case() {
    let mut f = fixture();
    hold(&mut f);
    at_warden(&mut f);
    let warden = f.warden;
    let report = f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap()
        .reference
        .clone()
        .unwrap();
    f.app.world_mut().spawn((
        report,
        InventorySlot {
            owner: f.player,
            slot: crate::containers::CarrySlot::Pack(1),
        },
    ));
    action(&mut f, warden, CaseAction::PresentReport);
    at_warden(&mut f);
    for _ in 0..2 {
        f.app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: CaseActionRequested {
                target: warden,
                case: 11,
                action: CaseAction::Collect,
            },
        });
    }
    tick(&mut f.app, 0.01);
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().history.len(),
        1
    );
    assert_eq!(
        f.app
            .world()
            .get::<Container>(f.batch)
            .unwrap()
            .solution
            .total_volume(),
        Units::whole(20)
    );
}
#[test]
fn abandon_is_explicit_and_resumes_order() {
    let mut f = fixture();
    hold(&mut f);
    at_warden(&mut f);
    let warden = f.warden;
    action(&mut f, warden, CaseAction::Abandon);
    assert!(f.app.world().get_entity(f.batch).is_err());
    assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
}
#[test]
fn case_snapshot_contains_stable_identifiers_not_runtime_order_entities() {
    let mut f = fixture();
    hold(&mut f);
    let state = f.app.world().resource::<SecurityCaseState>();
    let bytes = postcard::to_allocvec(state).unwrap();
    let loaded: SecurityCaseState = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(*state, loaded);
}
#[test]
fn report_requires_case_identity_and_unaltered_measurements() {
    let mut f = fixture();
    hold(&mut f);
    let case = f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap();
    let report = case.reference.as_ref().unwrap();
    assert!(valid_report(report, case));
    let mut wrong = report.clone();
    wrong.case = None;
    assert!(!valid_report(&wrong, case));
    let mut wrong = report.clone();
    wrong.chemicals[0].amount_raw += 1;
    assert!(!valid_report(&wrong, case));
}
#[test]
fn preserved_sample_requires_analysis_before_appeal() {
    let mut f = fixture();
    hold(&mut f);
    at_warden(&mut f);
    let warden = f.warden;
    action(&mut f, warden, CaseAction::VerifyCustody);
    assert_eq!(stage(&f), Stage::Custody);
    assert_eq!(f.app.world().resource::<SecurityCaseState>().complaints, 0);
}
#[test]
fn reference_sample_outside_reachable_floor_allows_custody_verification() {
    let mut f = fixture();
    hold(&mut f);
    let mut areas = crate::lab::WalkableAreas::default();
    areas.push(
        crate::lab::Bounds {
            min_x: -5.0,
            max_x: 25.0,
            min_z: -5.0,
            max_z: 5.0,
        },
        None,
    );
    f.app
        .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS));
    let sample = f
        .app
        .world_mut()
        .query_filtered::<Entity, With<CaseSample>>()
        .single(f.app.world())
        .unwrap();
    f.app
        .world_mut()
        .entity_mut(sample)
        .remove::<(InventorySlot, HeldBy)>()
        .insert(Transform::from_xyz(1000.0, -20.0, 1000.0));
    at_warden(&mut f);
    let warden = f.warden;
    action(&mut f, warden, CaseAction::VerifyCustody);
    assert_eq!(stage(&f), Stage::Released);
}
#[test]
fn visible_loose_reference_requires_report_but_sealed_wall_sample_can_be_recovered() {
    for blocked in [false, true] {
        let mut f = fixture();
        hold(&mut f);
        let mut areas = crate::lab::WalkableAreas::default();
        areas.push(
            crate::lab::Bounds {
                min_x: -5.0,
                max_x: 25.0,
                min_z: -5.0,
                max_z: 5.0,
            },
            None,
        );
        f.app
            .insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS));
        let sample = f
            .app
            .world_mut()
            .query_filtered::<Entity, With<CaseSample>>()
            .single(f.app.world())
            .unwrap();
        f.app
            .world_mut()
            .entity_mut(sample)
            .remove::<(InventorySlot, HeldBy)>()
            .insert(Transform::from_xyz(0.0, 1.0, 2.0));
        if blocked {
            f.app.world_mut().spawn((
                Transform::from_xyz(0.0, 1.0, 2.0),
                crate::lab::Solid {
                    half_extents: Vec3::splat(0.5),
                },
            ));
        }
        at_warden(&mut f);
        let warden = f.warden;
        action(&mut f, warden, CaseAction::VerifyCustody);
        assert_eq!(
            stage(&f),
            if blocked {
                Stage::Released
            } else {
                Stage::Custody
            }
        );
    }
}
#[test]
fn ordinary_cooling_does_not_invalidate_evidence_identity() {
    let mut f = fixture();
    hold(&mut f);
    let case = f
        .app
        .world()
        .resource::<SecurityCaseState>()
        .active
        .as_ref()
        .unwrap();
    let mut report = case.reference.clone().unwrap();
    report.temperature += 10.0;
    assert!(valid_report(&report, case));
}
#[test]
fn no_case_reconciliation_preserves_pending_admission_retry() {
    let mut app = App::new();
    app.init_resource::<SecurityCaseState>()
        .init_resource::<crate::crew::CrewPosts>()
        .insert_resource(Runtime {
            retry: Some(Timer::from_seconds(0.5, TimerMode::Once)),
            ..default()
        })
        .add_systems(Update, reconcile);
    app.world_mut()
        .resource_mut::<Runtime>()
        .retry
        .as_mut()
        .unwrap()
        .tick(std::time::Duration::from_millis(300));
    app.update();
    assert_eq!(
        app.world()
            .resource::<Runtime>()
            .retry
            .as_ref()
            .unwrap()
            .elapsed_secs(),
        0.3
    );
    app.world_mut()
        .resource_mut::<Runtime>()
        .retry
        .as_mut()
        .unwrap()
        .tick(std::time::Duration::from_millis(300));
    app.update();
    assert!(app
        .world()
        .resource::<Runtime>()
        .retry
        .as_ref()
        .unwrap()
        .is_finished());
}
#[test]
fn incapacitated_warden_allows_local_locker_recovery_for_lost_sample() {
    let mut f = fixture();
    hold(&mut f);
    let mut q = f
        .app
        .world_mut()
        .query_filtered::<Entity, With<CaseSample>>();
    let sample = q.single(f.app.world()).unwrap();
    f.app.world_mut().despawn(sample);
    f.app
        .world_mut()
        .get_mut::<Body>(f.warden)
        .unwrap()
        .0
        .collapsed = true;
    f.app
        .world_mut()
        .get_mut::<Transform>(f.player)
        .unwrap()
        .translation = Vec3::new(20.0, 0.93, 1.0);
    let locker = f.locker;
    f.app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: InteractRequested { target: locker },
    });
    tick(&mut f.app, 0.01);
    action(&mut f, locker, CaseAction::VerifyCustody);
    assert_eq!(stage(&f), Stage::Released);
}

#[test]
fn complaint_history_is_separate_from_department_standing_and_persists() {
    let state = SecurityCaseState {
        ordinary_deliveries: 3,
        cooperative_holds: 1,
        refusals: 2,
        complaints: 1,
        cooldown: 1200.0,
        ..default()
    };
    let saved = ron::to_string(&state).unwrap();
    let loaded: SecurityCaseState = ron::from_str(&saved).unwrap();
    assert_eq!(state, loaded);
}

fn clamp_case() -> evidence::TraceCase {
    evidence::TraceCase {
        id: 77,
        campaign: crate::arc::CampaignId(9),
        sample: 88,
        at: [0.0, 0.0, 0.0],
        collected: true,
        delivered: true,
        finding: None,
        retry_left: 0.0,
        next_revision: 0,
        kind: evidence::TraceKind::Clamp,
    }
}
fn clamp_report(db: &ChemDb, seconds: f64) -> AnalysisReport {
    AnalysisReport::measure(
        &evidence::swab(&evidence::EvidenceScript::default(), db).solution,
        db,
        88,
        seconds,
        Some(77),
    )
}
fn trace_action(f: &mut Fixture, client: ClientId, action: CaseAction) {
    f.app.world_mut().write_message(FromClient {
        client_id: client,
        message: CaseActionRequested {
            target: f.warden,
            case: 77,
            action,
        },
    });
    tick(&mut f.app, 0.01);
}
fn add_paper(f: &mut Fixture, owner: Entity, report: AnalysisReport) {
    f.app.world_mut().spawn((
        report,
        InventorySlot {
            owner,
            slot: crate::containers::CarrySlot::Pack(0),
        },
    ));
}

#[test]
fn clamp_raw_and_isolated_findings_use_authored_stores_and_volume() {
    let db = db();
    let script = evidence::EvidenceScript::default();
    let raw = clamp_report(&db, 1.0);
    assert_eq!(
        raw.chemicals.iter().map(|c| c.amount_raw).sum::<i32>(),
        Units::whole(10).raw()
    );
    let result = evidence::finding(&raw, &script);
    assert!((result.confidence - 32.0).abs() < 0.001);
    assert_eq!(result.source.as_deref(), Some("operative kit stores"));
    let mut isolate = raw.clone();
    isolate.chemicals.retain(|c| c.key == "space_cleaner");
    isolate.chemicals[0].purity = 0.95;
    assert_eq!(
        evidence::finding(&isolate, &script).source.as_deref(),
        Some("Service cleaning supplies")
    );
    assert!((evidence::finding(&isolate, &script).confidence - 95.0).abs() < 0.001);
    isolate.chemicals[0].amount_raw = Units::from_raw(25).raw();
    assert!((evidence::finding(&isolate, &script).confidence - 23.75).abs() < 0.001);
    isolate.chemicals[0].key = "water".into();
    assert_eq!(evidence::finding(&isolate, &script).confidence, 0.0);
    let mut tie = raw.clone();
    tie.chemicals.iter_mut().for_each(|c| c.amount_raw = 100);
    assert!(evidence::finding(&tie, &script).source.is_none());
    isolate.chemicals.clear();
    assert_eq!(evidence::finding(&isolate, &script).confidence, 0.0);
}

#[test]
fn bex_revises_one_trace_and_old_reprints_cannot_restore_an_older_finding() {
    let mut f = fixture();
    f.app
        .world_mut()
        .resource_mut::<SecurityCaseState>()
        .traces
        .push(clamp_case());
    let raw = clamp_report(f.app.world().resource::<ChemDb>(), 1.0);
    let player = f.player;
    add_paper(&mut f, player, raw.clone());
    at_warden(&mut f);
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().traces[0]
            .finding
            .as_ref()
            .unwrap()
            .confidence,
        32.0
    );
    let mut refined = raw.clone();
    refined.id = 1000;
    refined.scanned_at = 0.0;
    refined.revision = 1;
    refined.chemicals.retain(|c| c.key == "space_lube");
    refined.chemicals[0].purity = 0.95;
    let player = f.player;
    add_paper(&mut f, player, refined.clone());
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    let expected = f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .clone();
    for _ in 0..3 {
        trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    }
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().traces[0].finding,
        expected
    );
    // Take the newer paper away, then submit a fresh print of the old scan.
    let mut query = f.app.world_mut().query::<(Entity, &AnalysisReport)>();
    let papers: Vec<_> = query
        .iter(f.app.world())
        .filter(|(_, r)| r.id == refined.id)
        .map(|(e, _)| e)
        .collect();
    for paper in papers {
        f.app.world_mut().despawn(paper);
    }
    add_paper(&mut f, player, raw);
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().traces[0].finding,
        expected
    );
    assert_eq!(
        stage(&f),
        Stage::Greeting,
        "trace feedback must not affect a disputed batch"
    );
    assert_eq!(f.app.world().resource::<SecurityCaseState>().complaints, 0);
    assert!(f.app.world().get::<OrderHold>(f.customer).is_none());
}

#[test]
fn bex_requires_the_matching_paper_owner_hearing_range_and_an_awake_warden() {
    let mut f = fixture();
    f.app
        .world_mut()
        .resource_mut::<SecurityCaseState>()
        .traces
        .push(clamp_case());
    let mut report = clamp_report(f.app.world().resource::<ChemDb>(), 1.0);
    let player = f.player;
    add_paper(&mut f, player, report.clone());
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert!(f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .is_none());
    at_warden(&mut f);
    f.app
        .world_mut()
        .get_mut::<Body>(f.warden)
        .unwrap()
        .0
        .collapsed = true;
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert!(f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .is_none());
    f.app
        .world_mut()
        .get_mut::<Body>(f.warden)
        .unwrap()
        .0
        .collapsed = false;
    f.app
        .world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = Vec3::ZERO;
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert!(f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .is_none());
    at_warden(&mut f);
    // Reports in someone else's inventory and another sample's report do not count.
    let mut papers = f.app.world_mut().query::<(Entity, &AnalysisReport)>();
    let entities: Vec<_> = papers.iter(f.app.world()).map(|(e, _)| e).collect();
    for e in entities {
        f.app.world_mut().despawn(e);
    }
    report.sample += 1;
    add_paper(&mut f, player, report);
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert!(f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .is_none());
}

#[test]
fn co_op_report_copies_share_one_saved_finding() {
    let mut f = fixture();
    f.app
        .world_mut()
        .resource_mut::<SecurityCaseState>()
        .traces
        .push(clamp_case());
    let client_entity = f.app.world_mut().spawn_empty().id();
    let client = ClientId::Client(client_entity);
    let peer = f
        .app
        .world_mut()
        .spawn((
            crate::player::Chemist { client },
            Transform::from_xyz(20.0, 0.93, 2.0),
            Body::default(),
            Bloodstream::default(),
        ))
        .id();
    let report = clamp_report(f.app.world().resource::<ChemDb>(), 1.0);
    let player = f.player;
    add_paper(&mut f, player, report.clone());
    at_warden(&mut f);
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    f.app.world_mut().write_message(FromClient {
        client_id: client,
        message: InteractRequested { target: f.warden },
    });
    tick(&mut f.app, 0.01);
    let expected = f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .clone();
    trace_action(&mut f, client, CaseAction::PresentReport);
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().traces[0].finding,
        expected
    );
    f.app.world_mut().resource_mut::<SecurityCaseState>().traces[0].finding = None;
    trace_action(&mut f, client, CaseAction::PresentReport);
    assert!(
        f.app.world().resource::<SecurityCaseState>().traces[0]
            .finding
            .is_none(),
        "a peer cannot submit a paper in the host's inventory"
    );
    add_paper(&mut f, peer, report);
    trace_action(&mut f, client, CaseAction::PresentReport);
    let state = f.app.world().resource::<SecurityCaseState>();
    assert_eq!(state.traces[0].finding, expected);
    assert_eq!(
        *state,
        ron::from_str::<SecurityCaseState>(&ron::to_string(state).unwrap()).unwrap()
    );
    let summary = SecurityCaseSummary {
        traces: vec![77],
        text: "Clamp trace".into(),
        ..default()
    };
    assert_eq!(
        summary,
        postcard::from_bytes::<SecurityCaseSummary>(&postcard::to_allocvec(&summary).unwrap())
            .unwrap()
    );
    let legacy: SecurityCaseState = ron::from_str("(ordinary_deliveries:0,cooperative_holds:0,refusals:0,complaints:0,cooldown:600.0,active:None,history:[])").unwrap();
    assert!(legacy.traces.is_empty());
}

#[test]
fn clamp_review_and_disputed_batch_can_be_opened_without_releasing_custody() {
    let mut f = fixture();
    hold(&mut f);
    f.app
        .world_mut()
        .resource_mut::<SecurityCaseState>()
        .traces
        .push(clamp_case());
    let report = clamp_report(f.app.world().resource::<ChemDb>(), 1.0);
    let player = f.player;
    add_paper(&mut f, player, report);
    at_warden(&mut f);
    trace_action(&mut f, ClientId::Server, CaseAction::ReviewHold);
    let replies = f
        .app
        .world_mut()
        .resource_mut::<Messages<ToClients<CaseConversationOpened>>>()
        .drain()
        .collect::<Vec<_>>();
    assert_eq!(replies.last().unwrap().message.case, 11);
    let warden = f.warden;
    action(&mut f, warden, CaseAction::ReviewTrace);
    let replies = f
        .app
        .world_mut()
        .resource_mut::<Messages<ToClients<CaseConversationOpened>>>()
        .drain()
        .collect::<Vec<_>>();
    assert_eq!(replies.last().unwrap().message.case, 77);
    trace_action(&mut f, ClientId::Server, CaseAction::PresentReport);
    assert_eq!(stage(&f), Stage::Custody);
    assert_eq!(f.app.world().get::<CaseCustody>(f.batch).unwrap().0, 11);
    assert_eq!(f.app.world().get::<OrderHold>(f.customer).unwrap().0, 11);
    assert_eq!(f.app.world().resource::<SecurityCaseState>().complaints, 0);
}

#[test]
fn bex_switches_between_blood_and_clamp_and_rejects_the_other_samples_report() {
    let mut f = fixture();
    let mut blood = clamp_case();
    blood.id = 78;
    blood.sample = 89;
    blood.kind = evidence::TraceKind::Blood {
        resident: "Yeoman Sissel".into(),
        known_intake: vec!["a drink from Service (Ethanol)".into()],
    };
    f.app.world_mut().resource_mut::<SecurityCaseState>().traces = vec![clamp_case(), blood];
    let report = clamp_report(f.app.world().resource::<ChemDb>(), 1.0);
    let player = f.player;
    add_paper(&mut f, player, report);
    at_warden(&mut f);
    trace_action(&mut f, ClientId::Server, CaseAction::ReviewBlood);
    let replies = f
        .app
        .world_mut()
        .resource_mut::<Messages<ToClients<CaseConversationOpened>>>()
        .drain()
        .collect::<Vec<_>>();
    let response = &replies.last().unwrap().message;
    assert_eq!(response.case, 78);
    assert!(response
        .actions
        .iter()
        .any(|(a, _)| *a == CaseAction::ReviewTrace));
    assert!(!response.text.contains("Space Drugs"));
    let submit = |f: &mut Fixture| {
        f.app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: CaseActionRequested {
                target: f.warden,
                case: 78,
                action: CaseAction::PresentReport,
            },
        });
        tick(&mut f.app, 0.01);
    };
    submit(&mut f);
    assert!(f.app.world().resource::<SecurityCaseState>().traces[1]
        .finding
        .is_none());
    let db = f.app.world().resource::<ChemDb>();
    let mut isolate = chem_sim::Solution::unbounded();
    let _ = isolate.add_profiled(db.reagent("space_drugs"), Units::whole(3), 0.95, 7.0);
    let mut report = AnalysisReport::measure(&isolate, db, 89, 2.0, Some(78));
    report.revision = 1;
    add_paper(&mut f, player, report);
    submit(&mut f);
    let finding = f.app.world().resource::<SecurityCaseState>().traces[1]
        .finding
        .clone()
        .unwrap();
    assert_eq!(finding.confidence, 95.0);
    assert_eq!(finding.source.as_deref(), Some("operative kit stores"));
    for _ in 0..3 {
        submit(&mut f);
    }
    assert_eq!(
        f.app.world().resource::<SecurityCaseState>().traces[1]
            .finding
            .as_ref(),
        Some(&finding)
    );
    assert!(f.app.world().resource::<SecurityCaseState>().traces[0]
        .finding
        .is_none());
}

/// The spy operation a trace belongs to, still running unless `resolved`.
fn spy_operation(resolved: bool) -> crate::spy::SpyState {
    let script: crate::spy::SpyScript =
        ron::from_str(include_str!("../../assets/data/station.spy.ron")).unwrap();
    let mut op = crate::spy::SpyOperation::new(clamp_case().campaign, &script);
    if resolved {
        op.phase = crate::spy::SpyPhase::Resolved;
    }
    crate::spy::SpyState(Some(op))
}

/// A delivered trace holds Bex at her post only while its operation runs.
/// `delivered` never clears, so before this a single delivered trace kept her
/// out of the utility AI for the rest of the session.
#[test]
fn a_resolved_operation_releases_the_warden() {
    use bevy::ecs::system::RunSystemOnce;
    let mut f = fixture();
    let state = &mut *f.app.world_mut().resource_mut::<SecurityCaseState>();
    state.active = None;
    state.traces.push(clamp_case());
    // A recalled warden walks to her post on a route, as `reconcile` sends her.
    f.app
        .world_mut()
        .entity_mut(f.warden)
        .insert(CrewRoute::standing());
    f.app
        .insert_resource(crate::crew::CrewPosts::default())
        .insert_resource(spy_operation(false));
    f.app.world_mut().run_system_once(reconcile).unwrap();
    assert!(
        f.app.world().get::<CaseWarden>(f.warden).is_some(),
        "a live operation keeps her at her post"
    );

    f.app.insert_resource(spy_operation(true));
    f.app.world_mut().run_system_once(reconcile).unwrap();
    assert!(f.app.world().get::<CaseWarden>(f.warden).is_none());
}

#[test]
fn trace_assignment_recalls_the_existing_utility_warden_to_security() {
    use bevy::ecs::system::RunSystemOnce;
    let mut f = fixture();
    let state = &mut *f.app.world_mut().resource_mut::<SecurityCaseState>();
    state.active = None;
    state.traces.push(clamp_case());
    f.app.insert_resource(spy_operation(false));
    let post = Vec3::new(20.0, crate::crew::BODY_OFFSET, 0.0);
    let mut posts = crate::crew::CrewPosts::default();
    posts.set_work(BEX.into(), post);
    f.app.insert_resource(posts);
    f.app
        .world_mut()
        .entity_mut(f.warden)
        .remove::<CaseWarden>()
        .insert((
            Ambient::new(5.0),
            CrewRoute::standing(),
            crate::utility_ai::UtilityControlBundle::new(crate::utility_ai::UtilityAgent::new(
                4, 0,
            )),
        ));
    f.app.world_mut().run_system_once(reconcile).unwrap();
    assert!(f.app.world().get::<CaseWarden>(f.warden).is_some());
    assert!(f.app.world().get::<NpcCommitment>(f.warden).is_some());
    assert!(f.app.world().get::<Ambient>(f.warden).is_none());
    assert_eq!(
        f.app
            .world()
            .get::<crate::utility_ai::ControlOwner>(f.warden),
        Some(&crate::utility_ai::ControlOwner::OrderVisit)
    );
    assert_eq!(
        f.app
            .world()
            .get::<crate::utility_ai::LocomotionOwner>(f.warden),
        Some(&crate::utility_ai::LocomotionOwner::CrewRoute)
    );
}
