use super::*;
use crate::arc::{AntagId, ArcLifecycle, Mode};
use crate::combat::Pursuit;
use crate::crew::Errand;
use crate::utility_ai::{
    ActionKey, ActionResult, ConsequenceFailure, ConsequenceResult, InterruptPolicy,
    ReservationOwner, UtilityActionResolved, UtilityBucket, UtilityConsequenceLedger,
    UtilityConsequenceResolved, UtilityOpportunityBuffer,
};
use acts::Step;
use std::time::Duration;

fn script() -> SpyScript {
    ron::from_str(include_str!("../../assets/data/station.spy.ron"))
        .expect("station.spy.ron parses")
}

fn arc_script() -> crate::arc::ArcScript {
    ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap()
}

const FREIGHT: Vec3 = Vec3::new(0.0, 0.0, -20.0);
const TAMPER: Vec3 = Vec3::new(10.0, 0.0, 0.0);
const LOCKER: Vec3 = Vec3::new(13.0, 0.0, 0.0);
const CACHE: Vec3 = Vec3::new(0.0, 0.0, 20.0);
const DEPARTURE: Vec3 = Vec3::new(-10.0, 0.0, -35.0);

/// Hands out a fresh action instance per injected completion, as the
/// selector would, so the acknowledgement ledger sees distinct claims.
#[derive(Resource, Default)]
struct Instances(u64);

fn app() -> App {
    let mut campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 4);
    campaign.sole_mut().lifecycle = ArcLifecycle::Module;
    let mut spots = CrisisSpots::default();
    for (id, at) in [
        ("spy.transmitter", FREIGHT),
        ("spy.tamper", TAMPER),
        ("spy.locker", LOCKER),
        ("spy.cache", CACHE),
        ("changeling.departure", DEPARTURE),
    ] {
        spots.insert(id, Transform::from_translation(at));
    }
    let mut app = App::new();
    app.insert_resource(threat::Authored(script()))
        .insert_resource(crate::chem_data::ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../assets/data/chem.reagents.ron"),
                include_str!("../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        ))
        .insert_resource(threat::Authored(arc_script()))
        .insert_resource(campaign)
        .insert_resource(spots)
        .insert_resource(MapReady)
        // No rooms: sight is range and walls only, which is all these
        // fixtures need.
        .init_resource::<crate::lab::WalkableAreas>()
        .init_resource::<SpyState>()
        .init_resource::<RadioLog>()
        .init_resource::<Time>()
        .init_resource::<PressureLeases>()
        .init_resource::<UtilityConsequenceLedger>()
        .init_resource::<UtilityOpportunityBuffer>()
        .init_resource::<Instances>()
        .add_message::<FromClient<InteractRequested>>()
        .add_message::<UtilityActionResolved>()
        .add_message::<UtilityConsequenceResolved>()
        .add_message::<crate::utility_ai::Stimulus>()
        .add_message::<crate::utility_ai::CargoJobCompleted>()
        .add_systems(
            Update,
            (
                crate::utility_ai::clear_opportunity_buffer,
                handle_spy_interactions,
                drive_operation,
                dose::respond,
                sync_world,
                case::update_case,
                acts::offer_spy_acts,
                acts::apply_spy_acts,
            )
                .chain()
                .run_if(spy_active),
        );
    app
}

fn step(app: &mut App, seconds: f32) {
    let mut left = seconds;
    while left > 0.0 {
        let dt = left.min(0.25);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        app.update();
        left -= dt;
    }
}

fn op(app: &App) -> SpyOperation {
    app.world()
        .resource::<SpyState>()
        .0
        .clone()
        .expect("an operation")
}

fn operative(app: &mut App) -> Option<Entity> {
    app.world_mut()
        .query_filtered::<Entity, With<SpyOperative>>()
        .iter(app.world())
        .next()
}

fn teleport(app: &mut App, site: Vec3) {
    let entity = operative(app).expect("operative on station");
    app.world_mut()
        .get_mut::<Transform>(entity)
        .unwrap()
        .translation = Vec3::new(site.x, crate::crew::BODY_OFFSET, site.z);
}

/// The selector reporting `step` finished: what the real utility pipeline
/// writes when the walk and the work are done.
fn act(app: &mut App, step: Step) -> ConsequenceResult {
    let spy = operative(app).expect("operative on station");
    let campaign = op(app).campaign;
    let instance = {
        let mut instances = app.world_mut().resource_mut::<Instances>();
        instances.0 += 1;
        instances.0
    };
    app.world_mut().write_message(UtilityActionResolved {
        agent: spy,
        key: ActionKey {
            action: UtilityActionId::SpyAct,
            target_key: step.key(campaign),
        },
        claim: ReservationOwner {
            agent: spy,
            action_instance: instance,
        },
        result: ActionResult::Completed,
    });
    app.update();
    app.world()
        .resource::<UtilityConsequenceLedger>()
        .entries(spy)
        .last()
        .expect("every completion is acknowledged")
        .result
}

/// The operative visibly at work on `step`, as the selector leaves him.
fn perform(app: &mut App, step: Step) {
    let spy = operative(app).expect("operative on station");
    let campaign = op(app).campaign;
    app.world_mut().entity_mut(spy).insert(CurrentAction {
        key: ActionKey {
            action: UtilityActionId::SpyAct,
            target_key: step.key(campaign),
        },
        bucket: UtilityBucket::Important,
        phase: ActionPhase::Performing,
        target: None,
        reservation: None,
        reservation_capacity: 1,
        elapsed: 0.0,
        phase_elapsed: 0.0,
        perform_for: 10.0,
        minimum_commitment: 10.0,
        timeout: 100.0,
        interrupt_policy: InterruptPolicy::Emergency,
        instance: 999,
        result: None,
    });
}

/// Off that step: walked away, or the action ended.
fn idle(app: &mut App) {
    let spy = operative(app).expect("operative on station");
    app.world_mut().entity_mut(spy).remove::<CurrentAction>();
}

/// What the operative was offered this frame, if anything.
fn offered(app: &mut App) -> Option<Step> {
    let spy = operative(app)?;
    let campaign = op(app).campaign;
    let offer = app
        .world()
        .resource::<UtilityOpportunityBuffer>()
        .for_agent(spy)
        .find(|offer| offer.action == UtilityActionId::SpyAct)?
        .target_key;
    [
        Step::Tag,
        Step::Fit,
        Step::Restock,
        Step::Dose,
        Step::Listen,
        Step::Lift,
        Step::Open,
        Step::Stash,
        Step::Hold,
        Step::Leave,
    ]
    .into_iter()
    .find(|step| step.key(campaign) == offer)
}

fn chemist(app: &mut App, at: Vec3) -> Entity {
    // Existing witness tests place a chemist looking at the operative.
    // Tests about looking away override this rotation explicitly.
    let target = operative(app)
        .and_then(|spy| app.world().get::<Transform>(spy))
        .map(|transform| transform.translation.with_y(at.y));
    let transform = Transform::from_translation(at);
    let transform = match target {
        Some(target) if target.distance_squared(at) > 0.001 => {
            transform.looking_at(target, Vec3::Y)
        }
        _ => transform,
    };
    app.world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            transform,
            Body::default(),
        ))
        .id()
}

/// An ordinary crew member standing somewhere: a possible witness.
fn bystander(app: &mut App, name: &str, role: &str, at: Vec3) -> Entity {
    app.world_mut()
        .spawn((
            crate::crew::CrewMember {
                name: name.into(),
                role: role.into(),
            },
            Transform::from_translation(Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z)),
            Body::default(),
        ))
        .id()
}

fn radio_has(app: &App, start: &str) -> bool {
    app.world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| entry.text.starts_with(start))
}

fn interact(app: &mut App, target: Entity) {
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: InteractRequested { target },
    });
    app.update();
}

fn device(app: &mut App, kind: fn(&SpyDevice) -> bool) -> Entity {
    app.world_mut()
        .query::<(Entity, &SpyDevice)>()
        .iter(app.world())
        .find(|(_, device)| kind(device))
        .map(|(entity, _)| entity)
        .expect("device present")
}

fn cartridges(app: &mut App) -> usize {
    app.world_mut()
        .query::<&AssayCartridge>()
        .iter(app.world())
        .count()
}

fn owner(app: &mut App) -> ControlOwner {
    let spy = operative(app).expect("operative on station");
    *app.world()
        .get::<ControlOwner>(spy)
        .expect("a utility resident")
}

fn set_owner(app: &mut App, to: ControlOwner) {
    let spy = operative(app).expect("operative on station");
    *app.world_mut().get_mut::<ControlOwner>(spy).unwrap() = to;
}

/// Brings the operative on station, due to plant the transmitter.
fn start(app: &mut App) {
    app.update();
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .begin_in = 0.0;
    step(app, 0.5);
    assert_eq!(op(app).phase, SpyPhase::TagCrate);
    assert!(operative(app).is_some());
}

/// Starts fitting the clamp, and leaves it half-fitted.
fn begin_fit(app: &mut App) {
    teleport(app, TAMPER);
    perform(app, Step::Fit);
    step(app, 0.25);
    assert_eq!(op(app).tamper, TamperState::Installing);
}

fn to_theft(app: &mut App) {
    start(app);
    teleport(app, FREIGHT);
    assert_eq!(act(app, Step::Tag), ConsequenceResult::Applied);
    assert_eq!(op(app).freight, CrateState::Tagged);
    begin_fit(app);
    assert_eq!(act(app, Step::Fit), ConsequenceResult::Applied);
    idle(app);
    assert_eq!(op(app).tamper, TamperState::Armed);
    assert_eq!(op(app).phase, SpyPhase::TheftAttempt);
}

fn to_carrying(app: &mut App) {
    to_theft(app);
    teleport(app, LOCKER);
    assert_eq!(act(app, Step::Open), ConsequenceResult::Applied);
    assert_eq!(op(app).phase, SpyPhase::CarryingObjective);
}

/// The cartridge packed into the tagged crate, waiting on Cargo.
fn to_stashed(app: &mut App) {
    to_carrying(app);
    teleport(app, FREIGHT);
    assert_eq!(act(app, Step::Stash), ConsequenceResult::Applied);
    assert_eq!(op(app).phase, SpyPhase::Shipping);
    assert_eq!(op(app).freight, CrateState::Loaded);
    assert_eq!(op(app).cartridge, CartridgeCustody::Crate);
}

/// Cargo finishing `count` jobs of `kind`.
fn cargo_work(app: &mut App, kind: &str, count: usize) {
    for _ in 0..count {
        app.world_mut()
            .write_message(crate::utility_ai::CargoJobCompleted {
                worker: Entity::PLACEHOLDER,
                kind: kind.into(),
                risk: crate::utility_ai::Normalized::ZERO,
            });
    }
    app.update();
}

/// Cargo sending `count` freight units out.
fn dispatch(app: &mut App, count: usize) {
    cargo_work(app, crate::utility_ai::CARGO_DISPATCH_JOB, count);
}

#[test]
fn the_script_parses_and_names_every_site() {
    let script = script();
    for role in [
        SiteRole::Freight,
        SiteRole::Tamper,
        SiteRole::Locker,
        SiteRole::Cache,
        SiteRole::Departure,
    ] {
        assert!(script.sites.iter().any(|site| site.role == role));
    }
}

#[test]
fn an_uninterrupted_operation_extracts_the_cartridge_and_is_lost_once() {
    let mut app = app();
    to_carrying(&mut app);
    // `sync_world` dresses the carrier on the frame after the act.
    app.update();
    let carrier = operative(&mut app).unwrap();
    assert!(app.world().get::<CarriesCartridge>(carrier).is_some());
    let locker = device(&mut app, |d| matches!(d, SpyDevice::Locker { .. }));
    assert_eq!(
        app.world().get::<SpyDevice>(locker),
        Some(&SpyDevice::Locker {
            holds_cartridge: false
        })
    );
    assert!(
        !op(&app).tamper_reported,
        "nobody was around to see the clamp, so nobody reported it"
    );

    teleport(&mut app, FREIGHT);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), Some(Step::Stash));
    assert_eq!(act(&mut app, Step::Stash), ConsequenceResult::Applied);
    assert_eq!(op(&app).cartridge, CartridgeCustody::Crate);
    idle(&mut app);
    step(&mut app, 0.25);
    assert_eq!(
        offered(&mut app),
        Some(Step::Hold),
        "he hangs about the crates until it goes"
    );
    let shipments = script().freight_dispatches as usize;
    dispatch(&mut app, shipments - 1);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    assert_eq!(op(&app).phase, SpyPhase::Shipping);
    dispatch(&mut app, 1);

    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.sole().outcome, Some(ArcOutcome::PlotSucceeded));
    assert_eq!(op(&app).cartridge, CartridgeCustody::Extracted);
    app.update();
    assert!(operative(&mut app).is_none());
    assert_eq!(
        cartridges(&mut app),
        0,
        "an extracted cartridge is not in the world"
    );
}

#[test]
fn old_storyline_help_is_banked_once_as_security_doses() {
    let fresh = {
        let mut app = app();
        app.update();
        op(&app).support
    };
    assert_eq!((fresh.doses, fresh.delivered), (0, false));

    // An arc handed over from the old storyline, with help already delivered.
    let mut app = app();
    let mut campaign = app.world_mut().resource_mut::<Campaign>();
    campaign.sole_mut().countered[2] = true;
    app.update();
    let support = op(&app).support;
    assert!(support.delivered, "Security does not ask again");
    assert_eq!(support.doses, script().support.doses);
    let countered = &app.world().resource::<Campaign>().sole().countered;
    assert!(
        !countered.contains(&true),
        "the credit is spent, and the module's own request slot is free"
    );
    step(&mut app, 1.0);
    assert_eq!(
        op(&app).support.doses,
        script().support.doses,
        "banked once"
    );
}

#[test]
fn a_solo_carrier_waits_by_the_crates_while_another_arc_is_urgent() {
    let mut app = app();
    let other = CampaignId(99);
    app.world_mut()
        .resource_mut::<PressureLeases>()
        .set(other, true);
    to_carrying(&mut app);
    teleport(&mut app, FREIGHT);
    step(&mut app, 30.0);
    assert_eq!(op(&app).freight, CrateState::Tagged);
    assert_eq!(
        offered(&mut app),
        Some(Step::Hold),
        "waiting by the crates, cartridge in hand"
    );
    assert_eq!(
        act(&mut app, Step::Stash),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized),
        "no countdown while deferred"
    );
    let carrier = operative(&mut app).expect("still on station");
    assert!(app.world().get::<CarriesCartridge>(carrier).is_some());

    app.world_mut()
        .resource_mut::<PressureLeases>()
        .set(other, false);
    idle(&mut app);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), Some(Step::Stash));
    assert_eq!(act(&mut app, Step::Stash), ConsequenceResult::Applied);
    step(&mut app, 0.25);
    assert_eq!(op(&app).freight, CrateState::Loaded);
    let spy = app.world().resource::<Campaign>().sole().id;
    assert!(!app.world().resource::<PressureLeases>().room_for(other, 1));
    assert!(app.world().resource::<PressureLeases>().room_for(spy, 1));
}

#[test]
fn nothing_progresses_while_the_operative_is_away_from_the_site() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, CACHE);
    assert_eq!(
        act(&mut app, Step::Tag),
        ConsequenceResult::Prevented(ConsequenceFailure::OutOfReach),
        "a finished walk that ended somewhere else plants nothing"
    );
    assert_eq!(op(&app).freight, CrateState::None);
    step(&mut app, 60.0);
    assert_eq!(
        op(&app).freight,
        CrateState::None,
        "time alone does nothing"
    );
}

#[test]
fn a_replayed_completion_advances_the_plot_once() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    let spy = operative(&mut app).unwrap();
    let campaign = op(&app).campaign;
    let resolved = UtilityActionResolved {
        agent: spy,
        key: ActionKey {
            action: UtilityActionId::SpyAct,
            target_key: Step::Tag.key(campaign),
        },
        claim: ReservationOwner {
            agent: spy,
            action_instance: 77,
        },
        result: ActionResult::Completed,
    };
    app.world_mut().write_message(resolved);
    app.update();
    assert_eq!(op(&app).phase, SpyPhase::InstallTamper);
    // The same claim again, after the plot moved on.
    app.world_mut().write_message(resolved);
    app.update();
    assert_eq!(
        app.world()
            .resource::<UtilityConsequenceLedger>()
            .entries(spy)
            .count(),
        1,
        "acknowledged once"
    );
    assert_eq!(op(&app).phase, SpyPhase::InstallTamper);
}

#[test]
fn a_step_belonging_to_another_operation_is_refused() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    let spy = operative(&mut app).unwrap();
    app.world_mut().write_message(UtilityActionResolved {
        agent: spy,
        key: ActionKey {
            action: UtilityActionId::SpyAct,
            target_key: Step::Tag.key(CampaignId(999)),
        },
        claim: ReservationOwner {
            agent: spy,
            action_instance: 5,
        },
        result: ActionResult::Completed,
    });
    app.update();
    assert_eq!(op(&app).freight, CrateState::None);
}

#[test]
fn he_will_not_clamp_or_open_anything_in_front_of_a_witness() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    teleport(&mut app, TAMPER + Vec3::new(0.0, 0.0, 3.0));
    // Planting is ordinary maintenance: no witness matters for that. Fitting
    // the clamp is not, so with a technician watching it is not offered.
    let watcher = bystander(&mut app, "Tech Lindqvist", "Engineering", TAMPER + Vec3::X);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), None, "he waits rather than risk it");

    teleport(&mut app, TAMPER);
    assert_eq!(
        act(&mut app, Step::Fit),
        ConsequenceResult::Prevented(ConsequenceFailure::Observed),
        "and calls it off at the last moment if someone is watching after all"
    );
    assert_eq!(op(&app).tamper, TamperState::None);

    app.world_mut().despawn(watcher);
    step(&mut app, 0.25);
    assert_eq!(
        offered(&mut app),
        Some(Step::Fit),
        "alone again: back to it"
    );
}

#[test]
fn the_crate_ships_on_cargos_work_whatever_happens_to_him() {
    let mut app = app();
    to_stashed(&mut app);
    cargo_work(&mut app, "cargo.sort", 5);
    assert_eq!(
        op(&app).dispatches_left,
        Some(script().freight_dispatches),
        "only freight going out moves it along"
    );
    // Down and out of it: the crate is still sitting in the bay.
    set_collapsed(&mut app, true);
    dispatch(&mut app, script().freight_dispatches as usize);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::PlotSucceeded)
    );
    assert_eq!(op(&app).cartridge, CartridgeCustody::Extracted);
}

#[test]
fn cutting_the_tamper_pauses_each_attempt_and_exhaustion_is_a_partial_win() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    begin_fit(&mut app);
    assert_eq!(op(&app).tamper_stock, 1);
    idle(&mut app);
    teleport(&mut app, CACHE);

    chemist(
        &mut app,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    interact(&mut app, tamper);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert_eq!(offered(&mut app), None, "only cover work during the pause");
    assert_eq!(op(&app).tamper_stock, 1);
    assert!(!op(&app).exposed);
    step(&mut app, script().lie_low_seconds - 2.0);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    step(&mut app, 2.0);
    assert_eq!(op(&app).phase, SpyPhase::Restock);

    teleport(&mut app, CACHE);
    assert_eq!(act(&mut app, Step::Restock), ConsequenceResult::Applied);
    assert_eq!(op(&app).phase, SpyPhase::InstallTamper);
    let chemist = app
        .world_mut()
        .query_filtered::<Entity, With<Chemist>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .get_mut::<Transform>(chemist)
        .unwrap()
        .translation = Vec3::new(-40.0, 0.93, 0.0);
    begin_fit(&mut app);
    assert_eq!(op(&app).tamper_stock, 0);
    idle(&mut app);
    teleport(&mut app, CACHE);
    app.world_mut()
        .get_mut::<Transform>(chemist)
        .unwrap()
        .translation = TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0);
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    step(&mut app, script().lie_low_seconds);
    assert_eq!(op(&app).phase, SpyPhase::Withdrawing);

    teleport(&mut app, DEPARTURE);
    assert_eq!(act(&mut app, Step::Leave), ConsequenceResult::Applied);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.sole().outcome, Some(ArcOutcome::StoppedUncaught));
    assert_eq!(campaign.sole().player_won(), Some(true));
    assert_eq!(op(&app).custody, OperativeCustody::Withdrawn);
}

#[test]
fn the_locker_opens_for_the_player_only_once_the_tampering_is_known() {
    let mut app = app();
    start(&mut app);
    let beside = LOCKER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0);
    chemist(&mut app, beside);
    step(&mut app, 0.5);
    let locker = device(&mut app, |d| matches!(d, SpyDevice::Locker { .. }));
    interact(&mut app, locker);
    assert_eq!(op(&app).cartridge, CartridgeCustody::Locker);
    assert_eq!(cartridges(&mut app), 0);

    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    begin_fit(&mut app);
    interact(&mut app, locker);
    interact(&mut app, locker);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(
        cartridges(&mut app),
        1,
        "duplicate requests must not clone it"
    );
    idle(&mut app);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert!(
        !op(&app).pulled_out,
        "safe player recovery is not a theft call"
    );
    assert!(!radio_has(&app, "The assay cartridge has been stolen"));
}

#[test]
fn a_remote_request_cannot_touch_the_operation() {
    let mut app = app();
    to_theft(&mut app);
    chemist(&mut app, Vec3::new(-40.0, 0.93, 0.0));
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    assert_eq!(op(&app).tamper, TamperState::Armed);
}

#[test]
fn a_nearby_interaction_cannot_cut_a_spy_device_through_a_wall() {
    let mut app = app();
    to_theft(&mut app);
    chemist(
        &mut app,
        TAMPER + Vec3::new(-1.5, crate::crew::BODY_OFFSET, 0.0),
    );
    app.world_mut().spawn((
        Transform::from_xyz(TAMPER.x - 0.75, 1.0, TAMPER.z),
        Solid {
            half_extents: Vec3::new(0.15, 1.0, 0.8),
        },
    ));
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    assert_eq!(op(&app).tamper, TamperState::Armed);
}

#[test]
fn a_witnessed_carrier_is_exposed_and_fair_game() {
    let mut app = app();
    to_carrying(&mut app);
    let carrier = operative(&mut app).unwrap();
    assert!(!op(&app).exposed);
    assert!(app.world().get::<InterventionGrounds>(carrier).is_none());

    chemist(
        &mut app,
        LOCKER + Vec3::new(-6.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut app, 0.5);
    assert!(op(&app).exposed);
    assert!(crate::combat::force_permitted(
        app.world().get::<InterventionGrounds>(carrier)
    ));
    assert!(app.world().get::<CommittedStrike>(carrier).is_some());
}

#[test]
fn player_sightings_require_the_approved_horizontal_view() {
    let mut app = app();
    to_carrying(&mut app);
    let player = chemist(
        &mut app,
        LOCKER + Vec3::new(0.0, crate::crew::BODY_OFFSET, 6.0),
    );
    for degrees in [180.0_f32, 61.0] {
        app.world_mut()
            .get_mut::<Transform>(player)
            .unwrap()
            .rotation = Quat::from_rotation_y(degrees.to_radians());
        step(&mut app, 0.5);
        assert!(!op(&app).exposed, "outside the view at {degrees} degrees");
    }
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .rotation = Quat::from_rotation_y(59.0_f32.to_radians());
    step(&mut app, 0.5);
    assert!(op(&app).exposed, "inside the view at 59 degrees");
}

#[test]
fn facing_the_carrier_does_not_bypass_walls_range_decks_or_collapse() {
    let mut app = app();
    to_carrying(&mut app);
    let player = chemist(
        &mut app,
        LOCKER + Vec3::new(0.0, crate::crew::BODY_OFFSET, 10.0),
    );
    step(&mut app, 0.5);
    assert!(!op(&app).exposed, "outside the nine-metre range");
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = LOCKER + Vec3::new(0.0, 4.0, 6.0);
    step(&mut app, 0.5);
    assert!(!op(&app).exposed, "on a different deck");
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation
        .y = crate::crew::BODY_OFFSET;
    app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true;
    step(&mut app, 0.5);
    assert!(!op(&app).exposed, "unconscious players cannot witness");
    app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = false;
    let wall = app
        .world_mut()
        .spawn((
            Transform::from_translation(LOCKER + Vec3::new(0.0, 1.0, 3.0)),
            Solid {
                half_extents: Vec3::new(1.0, 2.0, 0.2),
            },
        ))
        .id();
    step(&mut app, 0.5);
    assert!(!op(&app).exposed, "a wall still blocks the sighting");
    app.world_mut().despawn(wall);
    step(&mut app, 0.5);
    assert!(op(&app).exposed, "a clear view names the carrier");
}

#[test]
fn the_theft_call_addresses_both_chemists_once_and_survives_reload() {
    let mut app = app();
    to_theft(&mut app);
    let accounts = [
        crate::net::AccountId::from_bytes([7; 16]),
        crate::net::AccountId::from_bytes([8; 16]),
    ];
    for (index, account) in accounts.into_iter().enumerate() {
        let player = chemist(&mut app, Vec3::new(-40.0, 0.93, index as f32));
        app.world_mut()
            .entity_mut(player)
            .insert(crate::player::PlayerAccount(account));
    }
    teleport(&mut app, LOCKER);
    assert_eq!(act(&mut app, Step::Open), ConsequenceResult::Applied);
    let call = app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .find(|entry| entry.text.contains("The assay cartridge has been stolen"))
        .expect("the successful theft prompts Bex's urgent call");
    for account in accounts {
        assert!(call.text.contains(&crate::player::display_name(account)));
    }
    assert_eq!(call.speaker.as_deref(), Some("Warden Bex"));
    assert_eq!(call.channel, RadioChannel::Security);
    assert_eq!(call.priority, crate::radio::RadioPriority::Urgent);
    assert!(!call.text.contains(&op(&app).cover(&script()).name));
    assert!(
        !op(&app).exposed,
        "the theft alarm does not identify the operative"
    );
    assert_eq!(
        act(&mut app, Step::Open),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized)
    );
    let encoded = ron::to_string(&op(&app)).unwrap();
    let saved: SpyOperation = ron::from_str(&encoded).unwrap();
    assert!(saved.pulled_out);
    app.insert_resource(SpyState(Some(saved)));
    step(&mut app, 1.0);
    assert_eq!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|entry| entry.text.contains("The assay cartridge has been stolen"))
            .count(),
        1
    );
    let legacy: SpyOperation = ron::from_str(&encoded.replace(",pulled_out:true", "")).unwrap();
    assert!(!legacy.pulled_out, "older saves retain compatibility");
}

#[test]
fn an_unfinished_or_remote_theft_never_prompts_the_personal_call() {
    let mut app = app();
    to_theft(&mut app);
    assert!(!op(&app).pulled_out);
    assert_eq!(
        act(&mut app, Step::Open),
        ConsequenceResult::Prevented(ConsequenceFailure::OutOfReach)
    );
    assert!(!op(&app).pulled_out);
    assert!(!radio_has(&app, "The assay cartridge has been stolen"));
}

#[test]
fn a_downed_carrier_drops_one_cartridge_and_is_secured_exactly_once() {
    let mut app = app();
    to_carrying(&mut app);
    chemist(
        &mut app,
        LOCKER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut app, 0.5);
    assert!(op(&app).exposed);
    assert_eq!(op(&app).disruption_stock, 0, "they threw their one charge");

    let carrier = operative(&mut app).unwrap();
    app.world_mut()
        .get_mut::<Body>(carrier)
        .unwrap()
        .0
        .collapsed = true;
    step(&mut app, 0.5);
    step(&mut app, 0.5);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(cartridges(&mut app), 1);
    assert_eq!(
        app.world()
            .get::<Interactable>(carrier)
            .map(|prompt| prompt.label.as_str()),
        Some(SECURE_LABEL)
    );

    interact(&mut app, carrier);
    interact(&mut app, carrier);
    step(&mut app, 0.5);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.sole().outcome, Some(ArcOutcome::StoppedDirectly));
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert!(operative(&mut app).is_none());
    assert_eq!(cartridges(&mut app), 1);
}

#[test]
fn an_unexposed_casualty_is_not_a_hidden_species_scanner() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    let body = operative(&mut app).unwrap();
    app.world_mut().get_mut::<Body>(body).unwrap().0.collapsed = true;
    chemist(
        &mut app,
        FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut app, 0.5);
    assert_ne!(
        app.world()
            .get::<Interactable>(body)
            .map(|prompt| prompt.label.as_str()),
        Some(SECURE_LABEL),
        "an unexposed casualty is only a name, like anyone else on the floor"
    );
    interact(&mut app, body);
    assert_eq!(op(&app).custody, OperativeCustody::Free);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
}

#[test]
fn a_beaten_exposed_operative_surrenders_and_stops_working() {
    let mut app = app();
    to_carrying(&mut app);
    chemist(
        &mut app,
        LOCKER + Vec3::new(-6.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut app, 0.5);
    let carrier = operative(&mut app).unwrap();
    app.world_mut()
        .get_mut::<Body>(carrier)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(50),
        ));
    step(&mut app, 0.5);
    assert_eq!(op(&app).custody, OperativeCustody::Surrendered);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert!(app.world().get::<CommittedStrike>(carrier).is_none());
    assert_eq!(
        app.world().get::<InterventionGrounds>(carrier),
        Some(&InterventionGrounds::Surrendered)
    );
    assert_eq!(
        owner(&mut app),
        ControlOwner::ScriptedErrand,
        "off his cover job: he waits to be secured"
    );
    assert!(app.world().get::<CrewRoute>(carrier).is_some());
    assert_eq!(offered(&mut app), None);
}

#[test]
fn a_searched_crate_strands_the_carrier_without_a_loss() {
    let mut app = app();
    to_carrying(&mut app);
    chemist(
        &mut app,
        FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let tagged = device(&mut app, |d| matches!(d, SpyDevice::Crate(_)));
    interact(&mut app, tagged);
    assert!(radio_has(&app, "You pry the crate open. Nothing in it"));
    teleport(&mut app, FREIGHT);
    step(&mut app, 60.0);
    assert_eq!(op(&app).phase, SpyPhase::Stranded);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
}

#[test]
fn a_reload_rebuilds_the_operative_without_healing_or_refilling() {
    let mut first = app();
    to_carrying(&mut first);
    chemist(
        &mut first,
        LOCKER + Vec3::new(-6.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut first, 0.5);
    let carrier = operative(&mut first).unwrap();
    first
        .world_mut()
        .get_mut::<Body>(carrier)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(20),
        ));
    step(&mut first, 0.5);
    let saved = ron::to_string(&op(&first)).unwrap();

    let mut restored = app();
    restored.world_mut().resource_mut::<SpyState>().0 = Some(ron::from_str(&saved).unwrap());
    step(&mut restored, 0.5);
    step(&mut restored, 0.5);
    let again = operative(&mut restored).expect("rebuilt");
    let world = restored.world();
    assert!(world.get::<CarriesCartridge>(again).is_some());
    assert!(world.get::<CommittedStrike>(again).is_some());
    assert!(world.get::<Body>(again).unwrap().0.damage.brute >= chem_sim::Units::whole(20));
    assert!(
        world.get::<UtilityAgent>(again).is_some() && world.get::<StationResident>(again).is_some(),
        "back as the same ordinary resident"
    );
    let reloaded = op(&restored);
    assert_eq!(reloaded.disruption_stock, op(&first).disruption_stock);
    assert_eq!(reloaded.tamper_stock, op(&first).tamper_stock);
    assert_eq!(
        cartridges(&mut restored),
        0,
        "a carried cartridge is not re-created loose"
    );
}

#[test]
fn co_op_shortens_the_operatives_work() {
    assert_eq!(pressure_scale(0), 1.0);
    assert_eq!(pressure_scale(1), 1.0);
    assert!(pressure_scale(2) < 1.0);
    assert!(pressure_scale(8) >= 0.6);
}

#[test]
fn replan_never_revives_a_finished_or_withdrawing_operation() {
    let mut op = SpyOperation::new(CampaignId(1), &script());
    op.phase = SpyPhase::Withdrawing;
    op.freight = CrateState::Searched;
    op.replan(&script());
    assert_eq!(op.phase, SpyPhase::Withdrawing);
}

#[test]
fn an_empty_crate_search_pauses_then_retries_with_another_module() {
    let mut app = app();
    to_theft(&mut app);
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let tagged = device(&mut app, |d| matches!(d, SpyDevice::Crate(_)));
    interact(&mut app, tagged);
    step(&mut app, 0.25);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert_eq!(op(&app).cartridge, CartridgeCustody::Locker);
    assert_eq!(op(&app).tamper_stock, 1);
    assert_eq!(offered(&mut app), None);
    step(&mut app, script().lie_low_seconds - 2.0);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    step(&mut app, 2.0);
    assert_eq!(op(&app).phase, SpyPhase::TagCrate);
    assert_eq!(op(&app).tamper, TamperState::None);
    teleport(&mut app, FREIGHT);
    assert_eq!(act(&mut app, Step::Tag), ConsequenceResult::Applied);
    begin_fit(&mut app);
    assert_eq!(
        op(&app).tamper_stock,
        0,
        "a new crate route is not a free retry"
    );
    assert_eq!(act(&mut app, Step::Fit), ConsequenceResult::Applied);
}

#[test]
fn a_secured_cartridge_gives_an_unidentified_operative_one_pause_before_escape() {
    let mut app = app();
    to_theft(&mut app);
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        LOCKER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let locker = device(&mut app, |d| matches!(d, SpyDevice::Locker { .. }));
    interact(&mut app, locker);
    step(&mut app, 0.25);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert!(!op(&app).exposed);
    assert_eq!(cartridges(&mut app), 1);
    step(&mut app, script().lie_low_seconds - 2.0);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    step(&mut app, 2.0);
    assert_eq!(op(&app).phase, SpyPhase::Withdrawing);
    teleport(&mut app, DEPARTURE);
    assert_eq!(act(&mut app, Step::Leave), ConsequenceResult::Applied);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedUncaught)
    );
    assert_eq!(
        cartridges(&mut app),
        1,
        "abandoning the theft cannot clone its objective"
    );
}

#[test]
fn withdrawal_requires_the_departure_point_and_missing_or_failed_walks_do_not_escape() {
    let mut app = app();
    start(&mut app);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        let op = state.0.as_mut().unwrap();
        op.phase = SpyPhase::Withdrawing;
        op.tamper_stock = 0;
    }
    teleport(&mut app, FREIGHT);
    step(&mut app, 0.25);
    let spy = operative(&mut app).unwrap();
    let offer = app
        .world()
        .resource::<UtilityOpportunityBuffer>()
        .for_agent(spy)
        .find(|offer| offer.action == UtilityActionId::SpyAct)
        .unwrap();
    assert_eq!(
        offer.target,
        Some(crate::utility_ai::ActionTarget::Point(
            DEPARTURE.with_y(crate::crew::BODY_OFFSET)
        ))
    );
    assert_eq!(
        act(&mut app, Step::Leave),
        ConsequenceResult::Prevented(ConsequenceFailure::OutOfReach)
    );
    let campaign = op(&app).campaign;
    app.world_mut().write_message(UtilityActionResolved {
        agent: spy,
        key: ActionKey {
            action: UtilityActionId::SpyAct,
            target_key: Step::Leave.key(campaign),
        },
        claim: ReservationOwner {
            agent: spy,
            action_instance: 1000,
        },
        result: ActionResult::Unreachable,
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UtilityConsequenceLedger>()
            .entries(spy)
            .last()
            .unwrap()
            .result,
        ConsequenceResult::Prevented(ConsequenceFailure::Execution(ActionResult::Unreachable))
    );
    let spots = app.world().resource::<CrisisSpots>().clone();
    app.insert_resource(CrisisSpots::default());
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), None);
    assert_eq!(
        act(&mut app, Step::Leave),
        ConsequenceResult::Prevented(ConsequenceFailure::InvalidTarget)
    );
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    assert!(operative(&mut app).is_some());
    app.insert_resource(spots);
    teleport(&mut app, DEPARTURE);
    assert_eq!(act(&mut app, Step::Leave), ConsequenceResult::Applied);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedUncaught)
    );
}

#[test]
fn identification_during_withdrawal_prevents_even_a_finished_leave_act() {
    let mut app = app();
    start(&mut app);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        let op = state.0.as_mut().unwrap();
        op.phase = SpyPhase::Withdrawing;
        op.tamper_stock = 0;
        op.exposed = true;
    }
    teleport(&mut app, DEPARTURE);
    assert_eq!(
        act(&mut app, Step::Leave),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized)
    );
    assert_eq!(op(&app).phase, SpyPhase::Stranded);
    assert_eq!(op(&app).custody, OperativeCustody::Free);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    assert!(operative(&mut app).is_some());
    step(&mut app, script().stranded_surrender_seconds);
    assert_eq!(op(&app).custody, OperativeCustody::Surrendered);
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    chemist(&mut app, at + Vec3::X);
    interact(&mut app, spy);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedDirectly),
        "capture remains a full win"
    );
}

#[test]
fn a_named_operative_with_no_modules_remains_an_arrest_target() {
    let script = script();
    let mut op = SpyOperation::new(CampaignId(1), &script);
    op.phase = SpyPhase::TheftAttempt;
    op.tamper = TamperState::Cut;
    op.tamper_stock = 0;
    op.exposed = true;
    op.replan(&script);
    assert_eq!(op.phase, SpyPhase::LyingLow);
    op.advance_lie_low(script.lie_low_seconds);
    assert_eq!(op.phase, SpyPhase::Stranded);
    assert_eq!(acts::wanted(&op, &script), Some(Step::Hold));
}

#[test]
fn lying_low_cancels_the_plot_commitment_but_keeps_utility_control() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    begin_fit(&mut app);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        state.0.as_mut().unwrap().tamper = TamperState::Cut;
    }
    step(&mut app, 0.25);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    let spy = operative(&mut app).unwrap();
    assert!(app.world().get::<CurrentAction>(spy).is_none());
    assert_eq!(owner(&mut app), ControlOwner::UtilityAction);
    assert_eq!(
        app.world().get::<LocomotionOwner>(spy),
        Some(&LocomotionOwner::None)
    );
    assert_eq!(offered(&mut app), None);
    assert_eq!(
        act(&mut app, Step::Fit),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized)
    );
    assert_eq!(op(&app).tamper, TamperState::Cut);
}

#[test]
fn lying_low_preserves_cover_work_and_takes_no_urgent_pressure_lease() {
    let mut app = app();
    to_theft(&mut app);
    teleport(&mut app, CACHE);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        state.0.as_mut().unwrap().tamper = TamperState::Cut;
    }
    perform(&mut app, Step::Fit);
    let spy = operative(&mut app).unwrap();
    app.world_mut()
        .get_mut::<CurrentAction>(spy)
        .unwrap()
        .key
        .action = UtilityActionId::PerformJob;
    step(&mut app, 0.25);
    assert_eq!(op(&app).phase, SpyPhase::LyingLow);
    assert_eq!(
        app.world().get::<CurrentAction>(spy).unwrap().key.action,
        UtilityActionId::PerformJob,
        "ordinary work continues"
    );
    assert_eq!(offered(&mut app), None);
    assert!(app
        .world()
        .resource::<PressureLeases>()
        .room_for(CampaignId(999), 1));
}

#[test]
fn a_reload_keeps_the_remaining_pause_and_old_saves_default_to_no_pause() {
    let mut first = app();
    to_theft(&mut first);
    {
        let mut state = first.world_mut().resource_mut::<SpyState>();
        state.0.as_mut().unwrap().tamper = TamperState::Cut;
    }
    step(&mut first, 20.0);
    let saved = op(&first);
    assert_eq!(saved.phase, SpyPhase::LyingLow);
    assert!((saved.lie_low_left - 40.0).abs() < 0.01);
    let encoded = ron::to_string(&saved).unwrap();
    let mut restored = app();
    restored.world_mut().resource_mut::<SpyState>().0 = Some(ron::from_str(&encoded).unwrap());
    step(&mut restored, 1.0);
    assert_eq!(op(&restored).phase, SpyPhase::LyingLow);
    assert!(op(&restored).lie_low_left < saved.lie_low_left);
    assert_eq!(op(&restored).tamper_stock, saved.tamper_stock);
    step(&mut restored, saved.lie_low_left);
    assert_eq!(op(&restored).phase, SpyPhase::Restock);
    let (before_pause, _) = encoded.rsplit_once(",lie_low_left:").unwrap();
    let legacy = format!("{before_pause})");
    let old: SpyOperation = ron::from_str(&legacy).unwrap();
    assert_eq!(old.lie_low_left, 0.0);
}

#[test]
fn the_operative_is_an_ordinary_resident_with_a_cover_job() {
    let mut app = app();
    start(&mut app);
    let spy = operative(&mut app).unwrap();
    let cover = op(&app).cover(&script()).clone();
    let world = app.world();
    assert!(world.get::<StationResident>(spy).is_some());
    assert!(world.get::<UtilityAgent>(spy).is_some());
    let profile = world.get::<NpcJobProfile>(spy).expect("a cover job");
    let home = if cover.role == "Cargo" {
        JobDomain::Cargo
    } else {
        JobDomain::Engineering
    };
    assert_eq!(profile.primary, home);
    assert!(!profile.works_in(JobDomain::Security));
    assert_eq!(owner(&mut app), ControlOwner::UtilityAction);
    assert_eq!(
        offered(&mut app),
        Some(Step::Tag),
        "and a plot to get on with"
    );
}

// -- Security support: the order window as a remote control (rule 4G.2) ----

fn support_app(success: f64) -> App {
    let mut app = app();
    let data = chem_sim::ChemData::from_ron(
        include_str!("../../assets/data/chem.reagents.ron"),
        include_str!("../../assets/data/chem.reactions.ron"),
    )
    .unwrap();
    let crew: Vec<CrewDef> =
        ron::from_str(include_str!("../../assets/data/station.crew.ron")).unwrap();
    let config: crate::orders::OrderConfig =
        ron::from_str(include_str!("../../assets/data/station.orders.ron")).unwrap();
    app.insert_resource(crate::chem_data::ChemDb(data))
        .insert_resource(crate::orders::StationData { crew, config })
        .add_message::<crate::arc::CounterSupportApplied>()
        .add_message::<crate::crew::ErrandResolved>()
        .add_systems(
            Update,
            (
                (
                    support::bank_support,
                    support::request_support,
                    support::respond,
                )
                    .chain()
                    .run_if(spy_active),
                support::clear_resolved,
                case::return_walkers,
            )
                .chain()
                .after(acts::apply_spy_acts),
        );
    app.world_mut()
        .resource_mut::<threat::Authored<SpyScript>>()
        .0
        .support
        .success_chance = success;
    app
}

fn requests(app: &mut App) -> Vec<(crate::orders::Order, crate::orders::CounterOrder)> {
    app.world_mut()
        .query::<(
            &crate::order_intake::PendingOrder,
            &crate::orders::CounterOrder,
        )>()
        .iter(app.world())
        .map(|(pending, counter)| (pending.order.clone(), *counter))
        .collect()
}

fn deliver_support(app: &mut App) {
    let campaign = app.world().resource::<Campaign>().sole().id;
    app.world_mut()
        .write_message(crate::arc::CounterSupportApplied {
            campaign,
            antag: AntagId::Spy,
            step: 0,
        });
    app.update();
}

/// One of Security's own residents, at their own work.
fn officer(app: &mut App, name: &str, at: Vec3) -> Entity {
    let resident = bystander(app, name, "Security", at);
    app.world_mut().entity_mut(resident).insert((
        crate::crew::StationResident,
        crate::utility_ai::UtilityAgent::new(11, 0),
        crate::utility_ai::ControlOwner::UtilityAction,
        crate::utility_ai::LocomotionOwner::None,
        crate::body::Bloodstream::default(),
    ));
    resident
}

fn walking(app: &App, who: Entity) -> bool {
    app.world().get::<support::SpyWalk>(who).is_some()
}

fn hunting(app: &App, who: Entity) -> bool {
    app.world().get::<support::SpyPursuer>(who).is_some()
        && app.world().get::<crate::combat::Pursuit>(who).is_some()
        && app.world().get::<ControlOwner>(who) == Some(&ControlOwner::Pursuit)
}

/// `crew::run_errands` finishing a walk: there, and handed back.
fn arrive(app: &mut App, who: Entity, at: Vec3) {
    app.world_mut()
        .get_mut::<Transform>(who)
        .unwrap()
        .translation = Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z);
    app.world_mut().entity_mut(who).remove::<Errand>();
    app.world_mut().write_message(crate::crew::ErrandResolved {
        walker: who,
        outcome: crate::crew::ErrandOutcome::Arrived,
    });
}

/// The cartridge stashed, a Cargo worker who flags the crate, and a Security
/// officer who goes through it, followed by independent lab authorization.
fn officer_at_the_crate(app: &mut App) -> Entity {
    let reyes = officer(app, "Officer Reyes", CACHE + Vec3::new(0.0, 0.0, 10.0));
    to_stashed(app);
    deliver_support(app);
    assert_eq!(op(app).support.doses, 2);
    // Cargo's own people know what ought to be on the manifest.
    bystander(
        app,
        "Miner Sato",
        "Cargo",
        FREIGHT + Vec3::new(4.0, 0.0, 0.0),
    );
    step(app, 0.5);
    assert!(op(app).crate_noticed);
    assert!(
        walking(app, reyes),
        "Security goes to look at a flagged crate"
    );
    assert!(
        !op(app).exposed,
        "a crate names a place, not a person: someone has to go and look"
    );
    arrive(app, reyes, FREIGHT + Vec3::new(1.0, 0.0, 0.0));
    step(app, 0.75);
    assert_eq!(op(app).cartridge, CartridgeCustody::World, "found it");
    assert!(
        !op(app).exposed,
        "the routing tag still requires laboratory evidence"
    );
    assert!(radio_has(app, &script().lines.crate_searched));
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .evidence_named = true;
    step(app, 0.25);
    assert!(hunting(app, reyes), "and they go straight for him");
    reyes
}

#[test]
fn security_asks_for_a_sedative_only_once_the_tampering_is_known() {
    let mut app = support_app(1.0);
    start(&mut app);
    step(&mut app, 40.0);
    assert!(requests(&mut app).is_empty(), "nobody knows anything yet");

    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    begin_fit(&mut app);
    // A technician comes by while it is half on.
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(3.0, 0.0, 0.0),
    );
    step(&mut app, 1.0);
    assert!(op(&app).tamper_reported);
    step(&mut app, 25.0);
    let asked = requests(&mut app);
    assert_eq!(asked.len(), 1);
    let chloral = app
        .world()
        .resource::<crate::chem_data::ChemDb>()
        .reagent("chloral_hydrate");
    assert_eq!(asked[0].0.reagent, chloral);
    assert!(asked[0].0.specific, "a lookalike is not a sedative");
    assert_eq!(asked[0].1.campaign, op(&app).campaign);
    step(&mut app, 120.0);
    assert_eq!(requests(&mut app).len(), 1, "never two at once");
}

#[test]
fn an_unnamed_operative_is_left_alone() {
    let mut app = support_app(1.0);
    to_carrying(&mut app);
    teleport(&mut app, CACHE);
    // Close enough to the panel to be about, too far to see the carrier.
    let reyes = officer(&mut app, "Officer Reyes", TAMPER + Vec3::new(2.0, 0.0, 0.0));
    step(&mut app, 5.0);
    assert!(!walking(&app, reyes) && !hunting(&app, reyes));
}

#[test]
fn a_supplied_officer_sedates_and_secures_the_operative() {
    let mut app = support_app(1.0);
    let reyes = officer_at_the_crate(&mut app);
    // The chase itself is `combat::run_pursuers`; they have caught up.
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    step(&mut app, 3.0);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(
        campaign.sole().outcome,
        Some(ArcOutcome::StoppedByDepartments)
    );
    assert_eq!(campaign.sole().player_won(), Some(true));
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(cartridges(&mut app), 1);
    assert!(operative(&mut app).is_none());
    assert!(radio_has(&app, "Officer Reyes has"));
    step(&mut app, 0.25);
    assert!(!hunting(&app, reyes), "and goes back to work");
}

#[test]
fn missed_attempts_spend_the_doses_and_the_officers_brawl_on() {
    let mut app = support_app(0.0);
    let reyes = officer_at_the_crate(&mut app);
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    step(&mut app, 6.0);
    assert_eq!(op(&app).support.doses, 0);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
    let name = op(&app).cover(&script()).name.clone();
    let dry = script().support.dry_line.replace("{name}", &name);
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| entry.text == dry));
    assert!(hunting(&app, reyes), "no sedative left is not giving up");
}

#[test]
fn without_the_sedative_officers_beat_him_down_and_cuff_him() {
    let mut app = support_app(1.0);
    to_carrying(&mut app);
    let reyes = officer(&mut app, "Officer Reyes", LOCKER + Vec3::new(5.0, 0.0, 0.0));
    let bex = officer(&mut app, "Warden Bex", LOCKER + Vec3::new(6.0, 0.0, 0.0));
    let far = officer(&mut app, "Officer Hart", CACHE + Vec3::new(0.0, 0.0, 30.0));
    expose(&mut app);
    step(&mut app, 0.25);
    assert!(
        hunting(&app, reyes) && hunting(&app, bex),
        "two close by give chase"
    );
    assert!(!hunting(&app, far) && !walking(&app, far), "two is enough");
    let name = op(&app).cover(&script()).name.clone();
    assert!(radio_has(
        &app,
        &script().support.dispatched_line.replace("{name}", &name)
    ));

    // They catch him and land enough blows (`combat::run_pursuers`).
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    app.world_mut()
        .get_mut::<Body>(spy)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(script().surrender_damage as i32 + 5),
        ));
    step(&mut app, 0.5);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedByDepartments)
    );
    step(&mut app, 0.25);
    assert!(!hunting(&app, reyes) && !hunting(&app, bex));
}

#[test]
fn a_named_operative_nobody_is_near_is_fetched() {
    let mut app = support_app(1.0);
    let reyes = officer(&mut app, "Officer Reyes", CACHE + Vec3::new(0.0, 0.0, 30.0));
    to_carrying(&mut app);
    expose(&mut app);
    step(&mut app, 0.25);
    assert!(walking(&app, reyes) && !hunting(&app, reyes));
    assert_eq!(
        app.world().get::<ControlOwner>(reyes),
        Some(&ControlOwner::ScriptedErrand)
    );
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    arrive(&mut app, reyes, at + Vec3::new(3.0, 0.0, 0.0));
    step(&mut app, 0.5);
    assert!(hunting(&app, reyes), "there, they take up the chase");
}

#[test]
fn security_walks_over_while_the_named_operative_is_on_an_errand() {
    let mut app = support_app(1.0);
    to_carrying(&mut app);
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
    app.insert_resource(crate::nav::NavGraph::build(&areas, crate::nav::NAV_RADIUS))
        .insert_resource(areas)
        .add_systems(
            Update,
            crate::crew::run_errands
                .after(support::respond)
                .before(case::return_walkers),
        );
    let spy = operative(&mut app).unwrap();
    {
        let mut commands = app.world_mut().commands();
        crate::crew::send_on_urgent_errand(
            &mut commands,
            spy,
            crate::crew::ErrandGoal::Point(CACHE + Vec3::Y * crate::crew::BODY_OFFSET),
            0.3,
        );
    }
    app.world_mut().flush();
    app.world_mut()
        .entity_mut(spy)
        .insert(crate::utility_ai::LocomotionOwner::Errand);
    let start = CACHE + Vec3::Z * 30.0;
    let reyes = officer(&mut app, "Officer Reyes", start);
    expose(&mut app);
    step(&mut app, 0.25);
    assert!(
        app.world().get::<Errand>(spy).is_some(),
        "the target is also walking"
    );
    assert!(walking(&app, reyes));
    assert!(matches!(
        app.world().get::<Errand>(reyes).map(Errand::goal),
        Some(crate::crew::ErrandGoal::Point(_))
    ));
    assert_eq!(
        app.world().get::<ControlOwner>(reyes),
        Some(&ControlOwner::ScriptedErrand)
    );
    let after = app.world().get::<Transform>(reyes).unwrap().translation;
    assert!(
        after.z < start.z,
        "the real walk advances on its first frame"
    );
    // He reaches the cache while Security first walks to his last seen point,
    // then walks over again. Allow both real legs to finish.
    for _ in 0..160 {
        step(&mut app, 0.25);
        if hunting(&app, reyes) {
            break;
        }
    }
    assert!(
        hunting(&app, reyes),
        "walking over leads into pursuit; officer={:?}, operative={:?}, goal={:?}",
        app.world().get::<Transform>(reyes),
        app.world().get::<Transform>(spy),
        app.world().get::<Errand>(reyes).map(Errand::goal),
    );
}

#[test]
fn support_is_banked_once_and_survives_a_save() {
    let mut app = support_app(1.0);
    start(&mut app);
    deliver_support(&mut app);
    deliver_support(&mut app);
    assert_eq!(op(&app).support.doses, 2, "one delivery, one allotment");
    let saved: SpyOperation = ron::from_str(&ron::to_string(&op(&app)).unwrap()).unwrap();
    assert_eq!(saved.support, op(&app).support);
}

// -- Security's canvass ---------------------------------------------------------

fn cases_app() -> App {
    let mut app = app();
    app.init_resource::<crate::utility_ai::IncidentLedger>()
        .init_resource::<case::SpyCases>()
        .add_systems(Update, case::open_cases.after(case::update_case));
    app
}

fn spy_incidents(app: &App) -> Vec<crate::utility_ai::IncidentRecord> {
    app.world()
        .resource::<crate::utility_ai::IncidentLedger>()
        .active()
        .cloned()
        .collect()
}

#[test]
fn a_reported_clamp_and_the_emptied_locker_each_open_one_case() {
    let mut app = cases_app();
    to_carrying(&mut app);
    assert!(
        spy_incidents(&app).is_empty(),
        "nothing found, nothing to investigate"
    );
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(0.5, 0.0, 0.0),
    );
    teleport(&mut app, CACHE);
    step(&mut app, 2.0);
    assert!(op(&app).tamper_reported);
    let clamp = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    let locker = device(&mut app, |d| matches!(d, SpyDevice::Locker { .. }));
    let mut found: Vec<_> = spy_incidents(&app)
        .into_iter()
        .map(|case| (case.kind, case.subject))
        .collect();
    found.sort_by_key(|(kind, _)| *kind as u8);
    let mut wanted = vec![
        (crate::utility_ai::IncidentKind::Tampering, clamp),
        (crate::utility_ai::IncidentKind::Theft, locker),
    ];
    wanted.sort_by_key(|(kind, _)| *kind as u8);
    assert_eq!(found, wanted);
    step(&mut app, 5.0);
    assert_eq!(
        spy_incidents(&app).len(),
        2,
        "one case per thing, never per sighting"
    );
}

#[test]
fn a_canvass_attribution_does_not_replace_lab_identification() {
    let mut app = cases_app();
    to_theft(&mut app);
    let petrov = bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(0.5, 0.0, 0.0),
    );
    teleport(&mut app, CACHE);
    step(&mut app, 1.0);
    let case = spy_incidents(&app)[0].id;

    // A canvass that wrongly names the witness changes nothing.
    app.world_mut()
        .resource_mut::<crate::utility_ai::IncidentLedger>()
        .attribute(case, petrov)
        .unwrap();
    step(&mut app, 1.0);
    assert!(!op(&app).exposed);

    // The record keeps its first attribution, so test the true finding on
    // a fresh operation's case.
    let mut app = cases_app();
    to_theft(&mut app);
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(0.5, 0.0, 0.0),
    );
    teleport(&mut app, CACHE);
    step(&mut app, 1.0);
    let case = spy_incidents(&app)[0].id;
    let spy = operative(&mut app).unwrap();
    app.world_mut()
        .resource_mut::<crate::utility_ai::IncidentLedger>()
        .attribute(case, spy)
        .unwrap();
    step(&mut app, 0.5);
    assert!(!op(&app).exposed);
    let name = op(&app).cover(&script()).name.clone();
    assert!(!radio_has(
        &app,
        &script().lines.canvass_named.replace("{name}", &name)
    ));
    assert!(app.world().resource::<Campaign>().sole().exposed.is_empty());
}

#[test]
fn a_finished_operation_closes_its_cases() {
    // Ended as the live game ends it: the arc's outcome lands on the same tick
    // as `Resolved`, which switches `spy_active` off. Setting only the phase
    // once passed here while, live, the clamp's case stayed open all session.
    // A retired arc never reaches `Resolved` at all.
    for retired_from_outside in [false, true] {
        let mut app = cases_app();
        to_theft(&mut app);
        bystander(
            &mut app,
            "Engineer Petrov",
            "Engineering",
            TAMPER + Vec3::new(0.5, 0.0, 0.0),
        );
        step(&mut app, 1.0);
        assert!(!spy_incidents(&app).is_empty());
        if !retired_from_outside {
            app.world_mut()
                .resource_mut::<SpyState>()
                .0
                .as_mut()
                .unwrap()
                .phase = SpyPhase::Resolved;
        }
        app.world_mut()
            .resource_mut::<Campaign>()
            .sole_mut()
            .outcome = Some(ArcOutcome::StoppedByDepartments);
        step(&mut app, 0.25);
        assert!(
            spy_incidents(&app).is_empty(),
            "retired from outside: {retired_from_outside}"
        );
    }
}

// -- Evidence chain and public case line ------------------------------------

fn lead(app: &mut App) -> Option<SpyLead> {
    app.world_mut()
        .query::<&SpyLead>()
        .iter(app.world())
        .next()
        .copied()
}

#[test]
fn clamp_then_crate_opens_lab_leads_without_naming_anyone() {
    let mut app = app();
    to_theft(&mut app);
    // An ordinary technician who turns up at the panel afterwards. He is who
    // notices the clamp, and he must never be implicated for it.
    let petrov = bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(0.5, 0.0, 0.0),
    );
    step(&mut app, 0.75);
    assert_eq!(lead(&mut app), Some(SpyLead::ClampOnLocker));
    // The operative is elsewhere, so nobody witnesses them at work.
    teleport(&mut app, CACHE);
    let chemist = chemist(
        &mut app,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let clamp = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, clamp);
    step(&mut app, 0.5);
    assert!(op(&app).case.clamp_read);
    assert!(!op(&app).exposed, "a clamp names a place, not a person");
    assert_eq!(lead(&mut app), Some(SpyLead::CrateAtCargo));
    assert!(app.world().resource::<Campaign>().sole().exposed.is_empty());

    app.world_mut()
        .get_mut::<Transform>(chemist)
        .unwrap()
        .translation = FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0);
    let relay = device(&mut app, |d| matches!(d, SpyDevice::Crate(_)));
    interact(&mut app, relay);
    step(&mut app, 0.5);
    assert!(op(&app).case.crate_read);
    assert!(!op(&app).exposed);
    assert!(app.world().resource::<Campaign>().sole().exposed.is_empty());
    assert_ne!(lead(&mut app), Some(SpyLead::OperativeLoose));
    let hale = operative(&mut app).unwrap();
    assert!(!crate::combat::force_permitted(
        app.world().get::<InterventionGrounds>(hale)
    ));
    assert!(
        app.world().get::<InterventionGrounds>(petrov).is_none(),
        "proximity and role are not evidence"
    );
    let radio = &app.world().resource::<RadioLog>().entries;
    assert!(radio
        .iter()
        .any(|entry| entry.text == script().lines.clamp_tag));
    assert!(radio
        .iter()
        .any(|entry| entry.text == op(&app).cover(&script()).fill(&script().lines.crate_tag)));
}

#[test]
fn nothing_reaches_the_board_before_anything_is_found() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    assert_eq!(op(&app).freight, CrateState::Tagged);
    assert_eq!(lead(&mut app), Some(SpyLead::None));
    assert!(app.world().resource::<Campaign>().sole().exposed.is_empty());
}

#[test]
fn the_case_file_survives_a_save() {
    let mut first = app();
    to_theft(&mut first);
    teleport(&mut first, CACHE);
    chemist(
        &mut first,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let clamp = device(&mut first, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut first, clamp);
    step(&mut first, 0.5);
    let saved: SpyOperation = ron::from_str(&ron::to_string(&op(&first)).unwrap()).unwrap();
    assert!(saved.case.clamp_read);

    let mut restored = app();
    restored.world_mut().resource_mut::<SpyState>().0 = Some(saved);
    step(&mut restored, 1.0);
    assert_eq!(lead(&mut restored), Some(SpyLead::CrateAtCargo));
    let clamp_lines = restored
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .filter(|entry| entry.text == script().lines.clamp_tag)
        .count();
    assert_eq!(clamp_lines, 0, "a reload does not read the tag again");
}

// -- Discovery: reports come from people who noticed, and they only hint ---

#[test]
fn a_crew_member_who_sees_the_clamp_reports_what_they_saw() {
    let mut app = app();
    to_theft(&mut app);
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(3.0, 0.0, 0.0),
    );
    step(&mut app, 0.75);
    assert!(op(&app).tamper_reported);
    let entry = app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .find(|entry| entry.text.starts_with("Someone's had a panel open"))
        .cloned()
        .expect("the witness reported it");
    assert_eq!(entry.speaker.as_deref(), Some("Engineer Petrov"));
    for order in ["cut", "locker", "cartridge", "Chemistry,"] {
        assert!(!entry.text.contains(order), "{}", entry.text);
    }
}

#[test]
fn a_wall_hides_the_clamp_from_a_crew_member_next_door() {
    let mut app = app();
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        TAMPER + Vec3::new(3.0, 0.0, 0.0),
    );
    app.world_mut().spawn((
        Transform::from_translation(TAMPER + Vec3::new(1.5, 1.0, 0.0)),
        Solid {
            half_extents: Vec3::new(0.1, 2.0, 4.0),
        },
    ));
    to_theft(&mut app);
    assert!(!op(&app).tamper_reported);
}

#[test]
fn an_unnoticed_crate_raises_no_alarm_and_no_security() {
    let mut app = support_app(1.0);
    let reyes = officer(&mut app, "Officer Reyes", CACHE + Vec3::new(0.0, 0.0, 10.0));
    to_stashed(&mut app);
    deliver_support(&mut app);
    // Someone from outside Cargo has no idea what should be in the bay.
    bystander(
        &mut app,
        "Engineer Petrov",
        "Engineering",
        FREIGHT + Vec3::new(3.0, 0.0, 0.0),
    );
    step(&mut app, 5.0);
    assert!(!op(&app).crate_noticed);
    assert!(!walking(&app, reyes));

    bystander(
        &mut app,
        "Miner Sato",
        "Cargo",
        FREIGHT + Vec3::new(4.0, 0.0, 0.0),
    );
    step(&mut app, 1.0);
    assert!(op(&app).crate_noticed);
    assert!(radio_has(&app, "One of the outgoing crates"));
    assert!(walking(&app, reyes));
    assert!(matches!(lead(&mut app), Some(SpyLead::CrateLoaded(_))));
}

// -- Medical: treatment is not capture ----------------------------------------

fn set_collapsed(app: &mut App, down: bool) {
    let entity = operative(app).unwrap();
    app.world_mut().get_mut::<Body>(entity).unwrap().0.collapsed = down;
}

fn expose(app: &mut App) {
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .exposed = true;
}

#[test]
fn nothing_progresses_from_a_medical_bed() {
    let mut app = app();
    to_carrying(&mut app);
    expose(&mut app);
    set_collapsed(&mut app, true);
    step(&mut app, 0.5);
    assert_eq!(
        op(&app).cartridge,
        CartridgeCustody::World,
        "dropped on the way down"
    );

    // Medical has him now (`crew::handle_crew_collapse` opened the case; the
    // ward owns his body). Back on his feet in a bed, still going nowhere.
    set_owner(&mut app, ControlOwner::MedicalTransport);
    set_collapsed(&mut app, false);
    step(&mut app, 30.0);
    let spy = operative(&mut app).unwrap();
    assert_eq!(op(&app).phase, SpyPhase::CarryingObjective);
    assert!(
        app.world().get::<CommittedStrike>(spy).is_none(),
        "no swing from a bed"
    );
    assert_eq!(offered(&mut app), None, "no plot from a bed");
    assert_eq!(
        app.world()
            .get::<Interactable>(spy)
            .map(|prompt| prompt.label.as_str()),
        Some(SECURE_LABEL),
        "treatment is not capture, but a patient can still be secured"
    );
}

#[test]
fn an_exposed_operative_warns_and_pauses_after_discharge_before_fighting_again() {
    let mut app = app();
    to_carrying(&mut app);
    expose(&mut app);
    set_owner(&mut app, ControlOwner::MedicalTransport);
    step(&mut app, 0.5);
    set_owner(&mut app, ControlOwner::UtilityAction);
    step(&mut app, 0.25);

    let spy = operative(&mut app).unwrap();
    assert_eq!(
        app.world()
            .get::<crate::speech::Speech>(spy)
            .map(|line| line.text.as_str()),
        Some(script().lines.recovered.as_str())
    );
    assert!(op(&app).recovering > 0.0);
    step(&mut app, RECOVERY_SECONDS - 1.0);
    assert!(
        app.world().get::<CommittedStrike>(spy).is_none(),
        "warned first"
    );
    step(&mut app, 2.0);
    assert_eq!(op(&app).recovering, 0.0);
    assert!(
        app.world().get::<CommittedStrike>(spy).is_some(),
        "trouble again"
    );
}

#[test]
fn securing_a_patient_ends_the_operation() {
    let mut app = app();
    to_carrying(&mut app);
    expose(&mut app);
    set_owner(&mut app, ControlOwner::MedicalTransport);
    step(&mut app, 0.5);
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    chemist(&mut app, at + Vec3::X);
    interact(&mut app, spy);

    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert!(
        operative(&mut app).is_none(),
        "Medical closes a case whose patient is gone"
    );
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedDirectly)
    );
}

// -- Audit fixes (2026-10-02) ------------------------------------------------

#[test]
fn hunters_go_back_to_work_when_the_player_secures_the_operative_first() {
    let mut app = support_app(0.0);
    let reyes = officer_at_the_crate(&mut app);
    // Reyes is a way off when the chemist gets there first.
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = Vec3::new(FREIGHT.x + 6.0, crate::crew::BODY_OFFSET, FREIGHT.z);
    set_collapsed(&mut app, true);
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    chemist(&mut app, at + Vec3::X);
    step(&mut app, 0.25);
    interact(&mut app, spy);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    step(&mut app, 0.5);
    assert!(
        !hunting(&app, reyes),
        "nobody is left hunting for an operation that is over"
    );
}

#[test]
fn a_new_operation_starts_from_fresh_fixtures() {
    let mut app = app();
    to_theft(&mut app);
    assert_eq!(
        app.world_mut()
            .query::<&SpyDevice>()
            .iter(app.world())
            .count(),
        3
    );

    // The career's next Spy arc.
    app.world_mut().resource_mut::<Campaign>().sole_mut().id = CampaignId(7);
    step(&mut app, 0.5);
    let devices: Vec<SpyDevice> = app
        .world_mut()
        .query::<&SpyDevice>()
        .iter(app.world())
        .copied()
        .collect();
    assert_eq!(
        devices,
        vec![SpyDevice::Locker {
            holds_cartridge: true
        }],
        "no seized relay or cut clamp left over from the last one"
    );
}

#[test]
fn securing_him_after_the_stash_gives_up_the_crate() {
    let mut app = app();
    to_stashed(&mut app);
    expose(&mut app);
    set_collapsed(&mut app, true);
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    chemist(&mut app, at + Vec3::X);
    step(&mut app, 0.25);
    interact(&mut app, spy);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert_eq!(
        op(&app).cartridge,
        CartridgeCustody::World,
        "he tells them which crate"
    );
    assert_eq!(cartridges(&mut app), 1);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedDirectly)
    );
}

#[test]
fn coming_back_to_a_half_fitted_clamp_spends_no_second_module() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    begin_fit(&mut app);
    assert_eq!(op(&app).tamper_stock, 1);

    // Pulled away mid-fit, then back.
    idle(&mut app);
    teleport(&mut app, CACHE);
    step(&mut app, 1.0);
    begin_fit(&mut app);
    assert_eq!(op(&app).tamper_stock, 1);
    assert_eq!(act(&mut app, Step::Fit), ConsequenceResult::Applied);
    assert_eq!(op(&app).tamper, TamperState::Armed);
    assert_eq!(op(&app).tamper_stock, 1, "the same module, finished");
}

#[test]
fn a_clamp_the_chemist_found_alone_still_brings_security_to_the_window() {
    let mut app = support_app(1.0);
    to_theft(&mut app);
    assert!(!op(&app).tamper_reported, "no crew walked past");
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let clamp = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, clamp);
    step(&mut app, 25.0);
    assert_eq!(requests(&mut app).len(), 1);
}

#[test]
fn a_stranded_carrier_gives_up_after_a_while() {
    let mut app = app();
    to_carrying(&mut app);
    chemist(
        &mut app,
        FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let relay = device(&mut app, |d| matches!(d, SpyDevice::Crate(_)));
    interact(&mut app, relay);
    teleport(&mut app, FREIGHT);
    step(&mut app, 60.0);
    assert_eq!(op(&app).phase, SpyPhase::Stranded);
    let saved: SpyOperation = ron::from_str(&ron::to_string(&op(&app)).unwrap()).unwrap();
    assert!(saved.stranded_for > 0.0, "a reload keeps the wait so far");

    step(&mut app, script().stranded_surrender_seconds - 59.0);
    assert_eq!(op(&app).custody, OperativeCustody::Surrendered);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    let spy = operative(&mut app).unwrap();
    assert_eq!(
        app.world()
            .get::<Interactable>(spy)
            .map(|prompt| prompt.label.as_str()),
        Some(SECURE_LABEL),
        "giving up does not end it: someone still has to go and secure them"
    );
    assert_eq!(owner(&mut app), ControlOwner::ScriptedErrand);
    assert_eq!(app.world().resource::<Campaign>().sole().outcome, None);
}

#[test]
fn the_cover_is_fixed_by_the_campaign_and_old_saves_keep_hale() {
    let script = script();
    assert!(script.operatives.len() > 1);
    let one = SpyOperation::new(CampaignId(1), &script);
    let two = SpyOperation::new(CampaignId(2), &script);
    assert_eq!(
        one.cover(&script).name,
        SpyOperation::new(CampaignId(1), &script)
            .cover(&script)
            .name
    );
    assert_ne!(one.cover(&script).name, two.cover(&script).name);

    let mut old = one.clone();
    old.operative = None;
    assert_eq!(old.cover(&script).name, "Technician Hale");
    for cover in &script.operatives {
        let line = cover.fill(&script.support.halt_line);
        assert!(line.contains(&cover.name) && !line.contains('{'), "{line}");
        assert!(!script.lines.crate_tag.contains(&cover.name));
    }
}

#[test]
fn the_operative_carries_a_name_like_anyone_else_until_there_is_cause() {
    let mut app = app();
    start(&mut app);
    step(&mut app, 0.25);
    let spy = operative(&mut app).unwrap();
    let cover = op(&app).cover(&script()).clone();
    assert_eq!(
        app.world()
            .get::<Interactable>(spy)
            .map(|prompt| prompt.label.clone()),
        Some(format!("{} — {}", cover.name, cover.role))
    );
}

#[test]
fn device_labels_say_what_it_is_never_what_to_do() {
    for device in [
        SpyDevice::Locker {
            holds_cartridge: true,
        },
        SpyDevice::Locker {
            holds_cartridge: false,
        },
        SpyDevice::Tamper(TamperState::Installing),
        SpyDevice::Tamper(TamperState::Armed),
        SpyDevice::Tamper(TamperState::Cut),
        SpyDevice::Crate(CrateState::Tagged),
        SpyDevice::Crate(CrateState::Loaded),
        SpyDevice::Crate(CrateState::Searched),
    ] {
        let label = device.label().to_lowercase();
        for order in ["cut it", "seize it", "secure", " — "] {
            assert!(!label.contains(order), "{label}");
        }
    }
}

// -- The routine panel check ---------------------------------------------------

fn engineer(app: &mut App, name: &str, at: Vec3) -> Entity {
    let resident = bystander(app, name, "Engineering", at);
    app.world_mut().entity_mut(resident).insert((
        crate::crew::StationResident,
        crate::utility_ai::UtilityAgent::new(7, 0),
        crate::utility_ai::ControlOwner::UtilityAction,
        crate::utility_ai::LocomotionOwner::None,
    ));
    resident
}

#[test]
fn a_replacement_clamp_restarts_the_engineering_check_and_is_reported_again() {
    let mut app = app();
    app.add_message::<crate::crew::ErrandResolved>()
        .add_systems(
            Update,
            (case::run_panel_check, case::return_walkers)
                .chain()
                .after(case::update_case),
        );
    to_theft(&mut app);
    let checker = engineer(&mut app, "Mechanic Torres", TAMPER + Vec3::X);
    step(&mut app, 0.5);
    assert!(op(&app).tamper_reported);
    idle(&mut app);
    teleport(&mut app, CACHE);
    app.world_mut()
        .get_mut::<Transform>(checker)
        .unwrap()
        .translation = TAMPER + Vec3::Z * 30.0;
    app.world_mut().spawn((
        Transform::from_translation(TAMPER + Vec3::new(0.0, 1.0, 15.0)),
        Solid {
            half_extents: Vec3::new(10.0, 2.0, 0.1),
        },
    ));
    let player = chemist(
        &mut app,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let clamp = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, clamp);
    app.world_mut().despawn(player);
    step(&mut app, script().lie_low_seconds);
    assert_eq!(act(&mut app, Step::Restock), ConsequenceResult::Applied);
    assert!(
        op(&app).tamper_reported,
        "the first report remains until new work starts"
    );
    // An old check clock cannot make this replacement an immediate check.
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .panel_check_in = Some(0.0);
    begin_fit(&mut app);
    assert!(!op(&app).tamper_reported);
    assert!(op(&app).panel_check_in.unwrap() > script().panel_check.after_seconds - 1.0);
    assert!(app.world().get::<case::PanelCheck>(checker).is_none());
    assert_eq!(act(&mut app, Step::Fit), ConsequenceResult::Applied);
    idle(&mut app);
    teleport(&mut app, CACHE);
    step(&mut app, script().panel_check.after_seconds);
    assert!(app.world().get::<case::PanelCheck>(checker).is_some());
    assert!(
        !op(&app).tamper_reported,
        "the check must still physically arrive"
    );
    app.world_mut()
        .get_mut::<Transform>(checker)
        .unwrap()
        .translation = TAMPER + Vec3::new(1.0, crate::crew::BODY_OFFSET, 0.0);
    app.world_mut().entity_mut(checker).remove::<Errand>();
    app.world_mut().write_message(crate::crew::ErrandResolved {
        walker: checker,
        outcome: crate::crew::ErrandOutcome::Arrived,
    });
    step(&mut app, 0.5);
    assert!(op(&app).tamper_reported);
    assert_eq!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|entry| entry.text.contains("Someone's had a panel open"))
            .count(),
        2
    );
}

#[test]
fn an_unwitnessed_clamp_gets_a_routine_check_that_finds_it() {
    let mut app = app();
    app.add_message::<crate::crew::ErrandResolved>()
        .add_systems(
            Update,
            (case::run_panel_check, case::return_walkers)
                .chain()
                .after(case::update_case),
        );
    // Off in Engineering, with a wall between them and the panel.
    let far = TAMPER + Vec3::new(0.0, 0.0, 30.0);
    let checker = engineer(&mut app, "Mechanic Torres", far);
    app.world_mut().spawn((
        Transform::from_translation(TAMPER + Vec3::new(0.0, 1.0, 15.0)),
        Solid {
            half_extents: Vec3::new(10.0, 2.0, 0.1),
        },
    ));
    to_theft(&mut app);
    assert!(!op(&app).tamper_reported);
    assert!(
        app.world().get::<case::PanelCheck>(checker).is_none(),
        "not yet"
    );

    step(&mut app, script().panel_check.after_seconds);
    assert!(app.world().get::<case::PanelCheck>(checker).is_some());
    assert!(app.world().get::<Errand>(checker).is_some());
    assert_eq!(
        app.world().get::<crate::utility_ai::ControlOwner>(checker),
        Some(&crate::utility_ai::ControlOwner::ScriptedErrand)
    );
    assert!(!op(&app).tamper_reported, "setting off is not a report");
    assert!(!radio_has(&app, "Someone's had a panel open"));

    // They walk over (the walking itself is `crew::run_errands`).
    app.world_mut()
        .get_mut::<Transform>(checker)
        .unwrap()
        .translation = Vec3::new(TAMPER.x + 1.0, crate::crew::BODY_OFFSET, TAMPER.z);
    app.world_mut().entity_mut(checker).remove::<Errand>();
    app.world_mut().write_message(crate::crew::ErrandResolved {
        walker: checker,
        outcome: crate::crew::ErrandOutcome::Arrived,
    });
    step(&mut app, 0.5);
    assert!(op(&app).tamper_reported, "they saw it with their own eyes");
    assert!(app.world().get::<case::PanelCheck>(checker).is_none());
    assert_eq!(
        app.world().get::<crate::utility_ai::ControlOwner>(checker),
        Some(&crate::utility_ai::ControlOwner::UtilityAction),
        "and went back to their own work"
    );
}

#[test]
fn a_crew_member_who_sees_the_carrier_names_them_and_security_hears() {
    let mut app = app();
    to_carrying(&mut app);
    assert!(!op(&app).exposed);
    bystander(
        &mut app,
        "Clerk Nwosu",
        "Cargo",
        LOCKER + Vec3::new(-4.0, 0.0, 0.0),
    );
    step(&mut app, 0.75);
    assert!(op(&app).exposed, "seen walking off with it");
    let noun = op(&app).cover(&script()).noun.clone();
    let entry = app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        // They also notice the clamp right there; this is the other report.
        .find(|entry| {
            entry.speaker.as_deref() == Some("Clerk Nwosu") && entry.text.contains("sealed case")
        })
        .cloned()
        .expect("the witness said what they saw");
    assert!(
        entry.text.contains(&noun) && !entry.text.contains('{'),
        "{}",
        entry.text
    );
    assert_eq!(
        app.world().resource::<Campaign>().sole().exposed,
        vec![op(&app).cover(&script()).name.clone()]
    );
}

#[test]
fn searching_the_loaded_crate_recovers_the_cartridge_without_naming_him() {
    let mut app = app();
    to_stashed(&mut app);
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        FREIGHT + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let loaded = device(&mut app, |d| matches!(d, SpyDevice::Crate(_)));
    interact(&mut app, loaded);
    step(&mut app, 0.5);
    assert_eq!(op(&app).freight, CrateState::Searched);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(cartridges(&mut app), 1);
    assert!(op(&app).case.crate_read && !op(&app).exposed);
    assert!(radio_has(
        &app,
        "You pry the crate open. The assay cassette"
    ));
    dispatch(&mut app, script().freight_dispatches as usize);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        None,
        "an empty crate ships nothing"
    );
}

// -- Act 1: working the mark (phase 3) ----------------------------------------

/// Out of sight of the panel and the locker, so the clamp still goes on.
const BRIDGE_DESK: Vec3 = Vec3::new(-20.0, 0.0, 0.0);

/// One of the Bridge crew, on station before the operative arrives.
fn bridge_crew(app: &mut App, name: &str, at: Vec3) -> Entity {
    let resident = bystander(app, name, "Bridge", at);
    app.world_mut()
        .entity_mut(resident)
        .insert((crate::crew::StationResident, Bloodstream::default()));
    resident
}

fn mark_entity(app: &mut App) -> Entity {
    let name = op(app).mark.expect("a mark is chosen");
    app.world_mut()
        .query::<(Entity, &crate::crew::CrewMember)>()
        .iter(app.world())
        .find(|(_, member)| member.name == name)
        .map(|(entity, _)| entity)
        .unwrap()
}

/// Beside the mark, wherever they are.
fn beside(app: &mut App, who: Entity) {
    let at = app.world().get::<Transform>(who).unwrap().translation;
    teleport(app, at + Vec3::new(1.0, 0.0, 0.0));
}

fn metabolism_tick(app: &mut App, who: Entity) {
    app.world_mut()
        .resource_scope(|world, db: Mut<crate::chem_data::ChemDb>| {
            let mut q = world.query::<(&mut Body, &mut Bloodstream)>();
            let (mut body, mut blood) = q.get_mut(world, who).unwrap();
            chem_sim::metabolise(&mut body.0, &mut blood.0, &db.0);
        });
}

#[test]
fn he_doses_the_mark_and_gets_one_disclosure_after_real_absorption() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    assert_eq!(op(&app).mark.as_deref(), Some("Yeoman Sissel"));
    assert!(!op(&app).has_access(&script()));
    step(&mut app, 0.25);
    assert_eq!(
        offered(&mut app),
        Some(Step::Dose),
        "not straight to the locker"
    );

    let mark = mark_entity(&mut app);
    beside(&mut app, mark);
    assert_eq!(act(&mut app, Step::Dose), ConsequenceResult::Applied);
    assert!(op(&app).mark_dosed);
    assert_eq!(
        op(&app).rapport,
        0,
        "swallowing is not immediate absorption"
    );
    step(&mut app, 0.25);
    assert_eq!(
        offered(&mut app),
        Some(Step::Listen),
        "remain nearby while absorption begins"
    );
    metabolism_tick(&mut app, mark);
    step(&mut app, 0.25);
    assert!(op(&app).has_access(&script()));
    assert!(op(&app).blood_reported);
    assert!(app.world().get::<crate::speech::Speech>(mark).is_some());
    assert!(op(&app)
        .known_intake
        .iter()
        .all(|s| !s.contains("Space Drugs")));
    assert_eq!(offered(&mut app), Some(Step::Open));
}

#[test]
fn a_mark_who_walked_off_heard_nothing() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    teleport(&mut app, BRIDGE_DESK + Vec3::new(6.0, 0.0, 0.0));
    assert_eq!(
        act(&mut app, Step::Dose),
        ConsequenceResult::Prevented(ConsequenceFailure::OutOfReach)
    );
    assert_eq!(op(&app).rapport, 0);
}

#[test]
fn a_warned_mark_names_him_and_he_lifts_a_keycard_off_someone_else() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    let odera = bridge_crew(
        &mut app,
        "Helmsman Odera",
        BRIDGE_DESK + Vec3::new(0.0, 0.0, -15.0),
    );
    to_theft(&mut app);
    let mark = mark_entity(&mut app);
    let other = if mark == odera {
        bridge_crew(
            &mut app,
            "Ensign Park",
            BRIDGE_DESK + Vec3::new(0.0, 0.0, 15.0),
        )
    } else {
        odera
    };

    // Before he has asked them anything, talking to the mark is just talk.
    let at = app.world().get::<Transform>(mark).unwrap().translation;
    chemist(&mut app, at + Vec3::new(-1.0, 0.0, 0.0));
    interact(&mut app, mark);
    assert!(!op(&app).mark_lost);

    let player = app
        .world_mut()
        .query_filtered::<Entity, With<Chemist>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = CACHE;
    beside(&mut app, mark);
    assert_eq!(act(&mut app, Step::Dose), ConsequenceResult::Applied);
    idle(&mut app);
    teleport(&mut app, CACHE);
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = at + Vec3::new(-1.0, 0.0, 0.0);
    interact(&mut app, mark);
    assert!(op(&app).mark_lost, "warned, they are no use to him");
    let name = op(&app).cover(&script()).name.clone();
    let mark_name = op(&app).mark.clone().unwrap();
    let tell = app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .find(|entry| entry.speaker.as_deref() == Some(mark_name.as_str()))
        .cloned()
        .expect("the mark says who has been asking");
    assert!(tell.text.contains(&name), "{}", tell.text);
    assert!(!op(&app).exposed, "an odd question is not a crime");

    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), Some(Step::Lift));
    let spy = operative(&mut app).unwrap();
    let target = app
        .world()
        .resource::<UtilityOpportunityBuffer>()
        .for_agent(spy)
        .find(|offer| offer.action == UtilityActionId::SpyAct)
        .unwrap()
        .target;
    assert_eq!(
        target,
        Some(crate::utility_ai::ActionTarget::Entity(other)),
        "not the one who is wary of him"
    );
    beside(&mut app, other);
    assert_eq!(act(&mut app, Step::Lift), ConsequenceResult::Applied);
    assert!(op(&app).keycard);
    idle(&mut app);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), Some(Step::Open));
}

#[test]
fn the_victim_of_a_lift_is_not_a_witness_he_waits_out() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        state.0.as_mut().unwrap().mark_lost = true;
    }
    let mark = mark_entity(&mut app);
    beside(&mut app, mark);
    // Only the victim is about: that is fine.
    assert_eq!(act(&mut app, Step::Lift), ConsequenceResult::Applied);
}

#[test]
fn no_keycard_lifted_in_front_of_another_witness() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    {
        let mut state = app.world_mut().resource_mut::<SpyState>();
        state.0.as_mut().unwrap().mark_lost = true;
    }
    let mark = mark_entity(&mut app);
    bystander(
        &mut app,
        "Clerk Nwosu",
        "Cargo",
        BRIDGE_DESK + Vec3::new(3.0, 0.0, 0.0),
    );
    beside(&mut app, mark);
    assert_eq!(
        act(&mut app, Step::Lift),
        ConsequenceResult::Prevented(ConsequenceFailure::Observed)
    );
    assert!(!op(&app).keycard);
}

#[test]
fn the_mark_survives_a_save() {
    let mut app = app();
    bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    let mark = mark_entity(&mut app);
    beside(&mut app, mark);
    act(&mut app, Step::Dose);
    let saved: SpyOperation = ron::from_str(&ron::to_string(&op(&app)).unwrap()).unwrap();
    assert_eq!(saved.mark.as_deref(), Some("Yeoman Sissel"));
    assert_eq!(saved.rapport, 0);
    assert!(saved.mark_dosed);
    assert_eq!(saved.known_intake, op(&app).known_intake);
}

#[test]
fn dose_is_vetoed_by_a_witness_and_cannot_be_replayed_or_replenished() {
    let mut app = app();
    let mark = bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    beside(&mut app, mark);
    let witness = bystander(
        &mut app,
        "Clerk Nwosu",
        "Cargo",
        BRIDGE_DESK + Vec3::X * 3.0,
    );
    assert_eq!(
        act(&mut app, Step::Dose),
        ConsequenceResult::Prevented(ConsequenceFailure::Observed)
    );
    assert!(!op(&app).mark_dosed);
    assert!(app
        .world()
        .get::<Bloodstream>(mark)
        .unwrap()
        .0
        .stomach
        .is_empty());
    app.world_mut().despawn(witness);
    assert_eq!(act(&mut app, Step::Dose), ConsequenceResult::Applied);
    let stomach = app
        .world()
        .get::<Bloodstream>(mark)
        .unwrap()
        .0
        .stomach
        .clone();
    assert_eq!(
        act(&mut app, Step::Dose),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized)
    );
    assert_eq!(
        app.world().get::<Bloodstream>(mark).unwrap().0.stomach,
        stomach
    );
    let saved: SpyOperation = ron::from_str(&ron::to_string(&op(&app)).unwrap()).unwrap();
    app.insert_resource(SpyState(Some(saved)));
    assert_eq!(
        act(&mut app, Step::Dose),
        ConsequenceResult::Prevented(ConsequenceFailure::Unauthorized)
    );
}

#[test]
fn warning_after_euphoria_closes_access_and_preserves_the_blood_complaint() {
    let mut app = app();
    let mark = bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    beside(&mut app, mark);
    assert_eq!(act(&mut app, Step::Dose), ConsequenceResult::Applied);
    metabolism_tick(&mut app, mark);
    step(&mut app, 0.25);
    assert!(op(&app).has_access(&script()));
    teleport(&mut app, CACHE);
    chemist(&mut app, BRIDGE_DESK + Vec3::X);
    interact(&mut app, mark);
    assert!(op(&app).blood_reported);
    assert!(op(&app).mark_lost);
    assert!(!op(&app).has_access(&script()));
    assert_eq!(offered(&mut app), Some(Step::Lift));
}

#[test]
fn treatment_that_removes_the_drug_denies_disclosure_without_a_second_dose() {
    let mut app = app();
    let mark = bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    beside(&mut app, mark);
    act(&mut app, Step::Dose);
    app.world_mut()
        .get_mut::<Bloodstream>(mark)
        .unwrap()
        .0
        .stomach
        .clear();
    step(&mut app, 0.25);
    assert!(op(&app).mark_dosed);
    assert!(!op(&app).blood_reported);
    assert!(op(&app).mark_lost);
    assert_eq!(offered(&mut app), Some(Step::Lift));
}

#[test]
fn resident_medications_are_optional_real_ingested_chemistry() {
    let s = script();
    let db = crate::chem_data::ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    );
    assert_eq!(s.mark.dosing.medications.len(), 6);
    for profile in &s.mark.dosing.medications {
        let mut op = SpyOperation::new(CampaignId(9), &s);
        op.mark = Some(profile.resident.clone());
        let mut body = Body::default();
        let mut blood = Bloodstream::default();
        dose::ingest(&mut op, &s, &mut body, &mut blood, &db);
        assert!(blood.0.blood.is_empty());
        assert!(blood
            .0
            .stomach
            .volume_of(db.reagent("space_drugs"))
            .is_positive());
        assert_eq!(
            op.known_intake.len(),
            1 + usize::from(profile.dose.is_some())
        );
        if let Some(medication) = &profile.dose {
            assert!(blood
                .0
                .stomach
                .volume_of(db.reagent(&medication.reagent))
                .is_positive());
        }
        chem_sim::metabolise(&mut body.0, &mut blood.0, &db.0);
        assert!(blood.0.status(StatusKind::Euphoric).intensity > 0.0);
        assert_eq!(
            crate::character_animation::desired_character_animation(&blood.0, false),
            crate::character_animation::CharacterAnimation::TrackingNothing
        );
    }
}

#[test]
fn neither_dosing_nor_disclosure_reaches_through_a_wall() {
    let mut app = app();
    let mark = bridge_crew(&mut app, "Yeoman Sissel", BRIDGE_DESK);
    to_theft(&mut app);
    beside(&mut app, mark);
    let wall = app
        .world_mut()
        .spawn((
            Transform::from_xyz(BRIDGE_DESK.x + 0.5, 1.5, BRIDGE_DESK.z),
            Solid {
                half_extents: Vec3::new(0.15, 2.0, 0.8),
            },
        ))
        .id();
    assert_eq!(
        act(&mut app, Step::Dose),
        ConsequenceResult::Prevented(ConsequenceFailure::OutOfSight)
    );
    assert!(!op(&app).mark_dosed);
    app.world_mut().despawn(wall);
    assert_eq!(act(&mut app, Step::Dose), ConsequenceResult::Applied);
    app.world_mut().spawn((
        Transform::from_xyz(BRIDGE_DESK.x + 0.5, 1.5, BRIDGE_DESK.z),
        Solid {
            half_extents: Vec3::new(0.15, 2.0, 0.8),
        },
    ));
    metabolism_tick(&mut app, mark);
    step(&mut app, 0.25);
    assert!(op(&app).blood_reported);
    assert!(!op(&app).has_access(&script()));
}

#[test]
fn a_bridge_that_is_never_empty_does_not_stall_him_for_good() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, FREIGHT);
    act(&mut app, Step::Tag);
    teleport(&mut app, TAMPER + Vec3::new(0.0, 0.0, 3.0));
    // Someone always at their console.
    bystander(&mut app, "Ensign Park", "Bridge", TAMPER + Vec3::X);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), None, "at first he waits");
    step(&mut app, script().covert_patience_seconds);
    assert_eq!(offered(&mut app), Some(Step::Fit), "then takes the risk");
    teleport(&mut app, TAMPER);
    assert_eq!(act(&mut app, Step::Fit), ConsequenceResult::Applied);
    assert_eq!(op(&app).tamper, TamperState::Armed);
    assert_eq!(
        op(&app).covert_wait,
        0.0,
        "the next covert step waits afresh"
    );
}

#[test]
fn a_named_operative_turns_on_a_chemist_who_closes_in() {
    let mut app = app();
    to_carrying(&mut app);
    expose(&mut app);
    teleport(&mut app, CACHE);
    let spy = operative(&mut app).unwrap();
    step(&mut app, 0.25);
    assert_eq!(
        owner(&mut app),
        ControlOwner::UtilityAction,
        "nobody near: he walks on"
    );

    // Coming up behind him, a few metres back.
    let player = chemist(
        &mut app,
        CACHE + Vec3::new(0.0, crate::crew::BODY_OFFSET, 3.0),
    );
    step(&mut app, 0.25);
    assert_eq!(
        owner(&mut app),
        ControlOwner::ScriptedErrand,
        "he turns to fight"
    );
    assert!(
        app.world().get::<Errand>(spy).is_some(),
        "and closes on them"
    );

    // In reach: he stands and swings rather than walking.
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = CACHE + Vec3::new(0.0, crate::crew::BODY_OFFSET, 1.0);
    step(&mut app, 0.25);
    assert!(app.world().get::<Errand>(spy).is_none());
    assert!(app.world().get::<CrewRoute>(spy).is_some());
    assert_eq!(
        app.world().get::<LocomotionOwner>(spy),
        Some(&LocomotionOwner::CrewRoute)
    );

    // Backed right off: back to his own business.
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = CACHE + Vec3::new(0.0, crate::crew::BODY_OFFSET, 15.0);
    step(&mut app, 0.25);
    assert_eq!(owner(&mut app), ControlOwner::UtilityAction);
    assert!(app.world().get::<CrewRoute>(spy).is_none());
    assert!(app.world().get::<Errand>(spy).is_none());
}

#[test]
fn an_unnamed_operative_never_picks_a_fight() {
    let mut app = app();
    to_theft(&mut app);
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        CACHE + Vec3::new(0.0, crate::crew::BODY_OFFSET, 2.0),
    );
    step(&mut app, 0.5);
    assert_eq!(owner(&mut app), ControlOwner::UtilityAction);
}

#[test]
fn a_beaten_fighter_surrenders_and_stands_still() {
    let mut app = app();
    to_carrying(&mut app);
    expose(&mut app);
    teleport(&mut app, CACHE);
    chemist(
        &mut app,
        CACHE + Vec3::new(0.0, crate::crew::BODY_OFFSET, 1.0),
    );
    step(&mut app, 0.25);
    assert_eq!(owner(&mut app), ControlOwner::ScriptedErrand);
    let spy = operative(&mut app).unwrap();
    app.world_mut()
        .get_mut::<Body>(spy)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(script().surrender_damage as i32 + 5),
        ));
    step(&mut app, 0.25);
    assert_eq!(op(&app).custody, OperativeCustody::Surrendered);
    assert_eq!(owner(&mut app), ControlOwner::ScriptedErrand);
    assert!(app.world().get::<CrewRoute>(spy).is_some());
    assert!(app.world().get::<Errand>(spy).is_none());
}

#[test]
fn a_cuffed_operative_is_walked_through_booking_into_a_cell() {
    let mut app = support_app(1.0);
    let booking = Vec3::new(-96.0, 0.0, -6.5);
    let cell = Vec3::new(-103.0, 0.0, -6.125);
    let mut spots = crate::utility_ai::UtilitySpots::default();
    let desk = booking + Vec3::new(0.0, 0.0, -2.9);
    spots.insert("security.booking", booking, 1);
    spots.insert("security.booking.officer", desk, 1);
    spots.insert("security.cell.1", cell, 1);
    spots.insert("security.cell.2", cell + Vec3::new(-4.0, 0.0, 0.0), 1);
    app.insert_resource(spots).add_systems(
        Update,
        custody::escort_prisoners.after(case::return_walkers),
    );
    to_carrying(&mut app);
    let reyes = officer(&mut app, "Officer Reyes", LOCKER + Vec3::new(5.0, 0.0, 0.0));
    expose(&mut app);
    step(&mut app, 0.25);

    // Beaten into surrendering, on his feet, with Reyes standing over him.
    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    app.world_mut()
        .get_mut::<Body>(spy)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(script().surrender_damage as i32 + 5),
        ));
    step(&mut app, 0.5);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert!(operative(&mut app).is_none(), "no longer the operative");
    assert!(
        app.world().get_entity(spy).is_ok(),
        "but still on the station"
    );

    let goal = |app: &App, who: Entity| app.world().get::<Errand>(who).map(|errand| errand.goal());
    let to = |at: Vec3| {
        Some(crate::crew::ErrandGoal::Point(Vec3::new(
            at.x,
            crate::crew::BODY_OFFSET,
            at.z,
        )))
    };
    step(&mut app, 0.25);
    assert_eq!(goal(&app, spy), to(booking), "led to booking");
    assert_eq!(
        goal(&app, reyes),
        to(desk),
        "the officer who cuffed him goes behind the counter"
    );

    arrive(&mut app, spy, booking);
    arrive(&mut app, reyes, desk);
    step(&mut app, 5.0);
    assert_eq!(goal(&app, spy), to(cell), "then on into the first cell");
    assert!(walking(&app, reyes));

    arrive(&mut app, spy, cell);
    step(&mut app, 0.25);
    assert!(app.world().get::<Errand>(spy).is_none());
    assert!(
        app.world().get::<CrewRoute>(spy).is_some(),
        "and stays there"
    );
}

/// Beaten into surrendering is hurt, and live the crew pipeline files that as
/// an injury. The officer walks him to Medical, stands by while he is treated,
/// follows him to the bed, and only then walks him on to booking. Before
/// this, Medical refused him for the whole session.
#[test]
fn a_hurt_prisoner_is_guarded_through_medical_before_booking() {
    let mut app = support_app(1.0);
    let booking = Vec3::new(-96.0, 0.0, -6.5);
    let cell = Vec3::new(-103.0, 0.0, -6.125);
    let medical = Vec3::new(-60.0, 0.0, 10.0);
    let mut spots = crate::utility_ai::UtilitySpots::default();
    let desk = booking + Vec3::new(0.0, 0.0, -2.9);
    spots.insert("security.booking", booking, 1);
    spots.insert("security.booking.officer", desk, 1);
    spots.insert("security.cell.1", cell, 1);
    spots.insert("security.cell.2", cell + Vec3::new(-4.0, 0.0, 0.0), 1);
    let mut departments = crate::crew::Departments::default();
    departments.set("Medical".into(), medical);
    app.insert_resource(spots)
        .insert_resource(departments)
        .init_resource::<crate::utility_ai::IncidentLedger>()
        .add_systems(
            Update,
            custody::escort_prisoners.after(case::return_walkers),
        );
    to_carrying(&mut app);
    let reyes = officer(&mut app, "Officer Reyes", LOCKER + Vec3::new(5.0, 0.0, 0.0));
    expose(&mut app);
    step(&mut app, 0.25);

    let spy = operative(&mut app).unwrap();
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    app.world_mut()
        .get_mut::<Body>(spy)
        .unwrap()
        .0
        .apply(Damage::of(
            chem_sim::DamageKind::Brute,
            chem_sim::Units::whole(script().surrender_damage as i32 + 5),
        ));
    let injury = app
        .world_mut()
        .resource_mut::<crate::utility_ai::IncidentLedger>()
        .create(
            crate::utility_ai::IncidentKind::BruteInjury,
            crate::utility_ai::JobDomain::Engineering,
            spy,
            None,
            at,
            crate::utility_ai::Normalized::new(0.15).unwrap(),
            0.0,
        )
        .unwrap();
    step(&mut app, 0.5);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);

    let goal = |app: &App, who: Entity| app.world().get::<Errand>(who).map(|errand| errand.goal());
    let to = |at: Vec3| {
        Some(crate::crew::ErrandGoal::Point(Vec3::new(
            at.x,
            crate::crew::BODY_OFFSET,
            at.z,
        )))
    };
    let owner_of = |app: &App, who: Entity| app.world().get::<ControlOwner>(who).copied().unwrap();
    step(&mut app, 0.25);
    assert_eq!(goal(&app, spy), to(medical), "hurt: Medical first");
    assert_eq!(
        goal(&app, reyes),
        to(medical),
        "with the officer beside him"
    );
    assert!(
        !walking(&app, reyes),
        "a guard must not be handed back to their own work on arrival"
    );

    arrive(&mut app, spy, medical);
    arrive(&mut app, reyes, medical + Vec3::X);
    step(&mut app, 0.25);
    assert!(app
        .world()
        .get::<crate::utility_ai::BroughtInCustody>(spy)
        .is_some());
    assert_eq!(owner_of(&app, reyes), ControlOwner::ScriptedErrand);
    assert!(
        app.world().get::<CrewRoute>(reyes).is_some(),
        "standing by, which a scripted errand must own"
    );

    // Medical takes him and lays him on a bed across the room.
    let bed = medical + Vec3::new(6.0, 0.0, 0.0);
    *app.world_mut().get_mut::<ControlOwner>(spy).unwrap() = ControlOwner::MedicalTransport;
    app.world_mut()
        .get_mut::<Transform>(spy)
        .unwrap()
        .translation = Vec3::new(bed.x, crate::crew::BODY_OFFSET, bed.z);
    step(&mut app, 0.25);
    assert_eq!(
        goal(&app, reyes),
        to(bed),
        "his guard follows him to the bed"
    );
    arrive(&mut app, reyes, bed + Vec3::X);
    step(&mut app, 5.0);
    assert_eq!(
        owner_of(&app, reyes),
        ControlOwner::ScriptedErrand,
        "and stays through treatment"
    );

    // Discharged: the injury is closed and custody has him back.
    app.world_mut()
        .resource_mut::<crate::utility_ai::IncidentLedger>()
        .resolve(injury)
        .unwrap();
    *app.world_mut().get_mut::<ControlOwner>(spy).unwrap() = ControlOwner::ScriptedErrand;
    step(&mut app, 0.25);
    assert_eq!(goal(&app, spy), to(booking), "then on to booking");
    assert_eq!(goal(&app, reyes), to(desk), "by the same officer");
    assert!(walking(&app, reyes), "who is handed back once he is booked");
}

#[test]
fn lab_authorization_pauses_quiet_theft_and_security_fetches_him_without_a_fight() {
    let mut app = support_app(1.0);
    to_theft(&mut app);
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .evidence_named = true;
    teleport(&mut app, CACHE);
    step(&mut app, 0.25);
    assert_eq!(offered(&mut app), None);
    let spy = operative(&mut app).unwrap();
    assert!(app.world().get::<CommittedStrike>(spy).is_none());
    let reyes = officer(&mut app, "Officer Reyes", CACHE + Vec3::X * 8.0);
    step(&mut app, 0.25);
    assert!(app.world().get::<Errand>(reyes).is_some());
    assert!(app.world().get::<Pursuit>(reyes).is_none());
    assert_eq!(op(&app).custody, OperativeCustody::Free);
    let at = app.world().get::<Transform>(spy).unwrap().translation;
    app.world_mut()
        .get_mut::<Transform>(reyes)
        .unwrap()
        .translation = at + Vec3::X;
    step(&mut app, 0.25);
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert_eq!(op(&app).cartridge, CartridgeCustody::Locker);
    assert_eq!(
        app.world().resource::<Campaign>().sole().outcome,
        Some(ArcOutcome::StoppedByDepartments)
    );
}

#[test]
fn lab_identification_after_theft_uses_the_existing_security_hunt() {
    let mut app = support_app(1.0);
    to_carrying(&mut app);
    teleport(&mut app, CACHE);
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .evidence_named = true;
    let reyes = officer(&mut app, "Officer Reyes", CACHE + Vec3::X * 6.0);
    step(&mut app, 0.25);
    assert!(app.world().get::<Pursuit>(reyes).is_some());
    let spy = operative(&mut app).unwrap();
    assert!(app.world().get::<CommittedStrike>(spy).is_some());
    assert_eq!(op(&app).custody, OperativeCustody::Free);
}
