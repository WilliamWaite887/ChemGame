use super::*;
use crate::arc::{AntagId, ArcLifecycle, Mode};
use std::time::Duration;

fn script() -> SpyScript {
    ron::from_str(include_str!("../../assets/data/station.spy.ron"))
        .expect("station.spy.ron parses")
}

fn arc_script() -> crate::arc::ArcScript {
    ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap()
}

const TRANSMITTER: Vec3 = Vec3::new(0.0, 0.0, -20.0);
const TAMPER: Vec3 = Vec3::new(10.0, 0.0, 0.0);
const LOCKER: Vec3 = Vec3::new(13.0, 0.0, 0.0);
const CACHE: Vec3 = Vec3::new(0.0, 0.0, 20.0);

fn app() -> App {
    let mut campaign = Campaign::new(AntagId::Spy, Mode::Chemist, 4);
    campaign.lifecycle = ArcLifecycle::Module;
    let mut spots = CrisisSpots::default();
    for (id, at) in [
        ("spy.transmitter", TRANSMITTER),
        ("spy.tamper", TAMPER),
        ("spy.locker", LOCKER),
        ("spy.cache", CACHE),
    ] {
        spots.insert(id, Transform::from_translation(at));
    }
    let mut app = App::new();
    app.insert_resource(threat::Authored(script()))
        .insert_resource(threat::Authored(arc_script()))
        .insert_resource(campaign)
        .insert_resource(spots)
        .insert_resource(MapReady)
        .init_resource::<SpyState>()
        .init_resource::<RadioLog>()
        .init_resource::<Time>()
        .add_message::<FromClient<InteractRequested>>()
        .add_systems(
            Update,
            (handle_spy_interactions, drive_operation, sync_world)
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
    app.world_mut().entity_mut(entity).remove::<Errand>();
}

fn chemist(app: &mut App, at: Vec3) -> Entity {
    app.world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Transform::from_translation(at),
            Body::default(),
        ))
        .id()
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

/// Brings the operative on station, walking to plant the transmitter.
fn start(app: &mut App) {
    app.update();
    app.world_mut()
        .resource_mut::<SpyState>()
        .0
        .as_mut()
        .unwrap()
        .begin_in = 0.0;
    step(app, 0.5);
    assert_eq!(op(app).phase, SpyPhase::PlantTransmitter);
    assert!(operative(app).is_some());
}

fn to_theft(app: &mut App) {
    start(app);
    teleport(app, TRANSMITTER);
    step(app, 10.0);
    assert_eq!(op(app).transmitter, TransmitterState::Planted);
    teleport(app, TAMPER);
    step(app, 16.0);
    assert_eq!(op(app).tamper, TamperState::Armed);
    assert_eq!(op(app).phase, SpyPhase::TheftAttempt);
}

fn to_carrying(app: &mut App) {
    to_theft(app);
    teleport(app, LOCKER);
    step(app, 12.0);
    assert_eq!(op(app).phase, SpyPhase::CarryingObjective);
}

#[test]
fn the_script_parses_and_names_every_site() {
    let script = script();
    for role in [
        SiteRole::Transmitter,
        SiteRole::Tamper,
        SiteRole::Locker,
        SiteRole::Cache,
    ] {
        assert!(script.sites.iter().any(|site| site.role == role));
    }
}

#[test]
fn an_uninterrupted_operation_extracts_the_cartridge_and_is_lost_once() {
    let mut app = app();
    to_carrying(&mut app);
    let carrier = operative(&mut app).unwrap();
    assert!(app.world().get::<CarriesCartridge>(carrier).is_some());
    let locker = device(&mut app, |d| matches!(d, SpyDevice::Locker { .. }));
    assert_eq!(
        app.world().get::<SpyDevice>(locker),
        Some(&SpyDevice::Locker {
            holds_cartridge: false
        })
    );
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| entry.text == script().lines.tamper_report));

    teleport(&mut app, TRANSMITTER);
    step(&mut app, 1.0);
    assert_eq!(op(&app).phase, SpyPhase::Extracting);
    step(&mut app, 90.0);
    assert_eq!(app.world().resource::<Campaign>().outcome, None);
    assert_eq!(op(&app).phase, SpyPhase::Extracting);
    step(&mut app, 62.0);

    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.outcome, Some(ArcOutcome::PlotSucceeded));
    assert_eq!(op(&app).cartridge, CartridgeCustody::Extracted);
    assert!(operative(&mut app).is_none());
    assert_eq!(
        cartridges(&mut app),
        0,
        "an extracted cartridge is not in the world"
    );
}

#[test]
fn nothing_progresses_while_the_operative_is_away_from_the_site() {
    let mut app = app();
    start(&mut app);
    step(&mut app, 60.0);
    assert_eq!(op(&app).transmitter, TransmitterState::None);
    assert_eq!(op(&app).work_left, None);
}

#[test]
fn cutting_the_tamper_costs_a_restock_and_the_last_one_ends_the_operation() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, TRANSMITTER);
    step(&mut app, 10.0);
    teleport(&mut app, TAMPER);
    step(&mut app, 1.0);
    assert_eq!(op(&app).tamper, TamperState::Installing);

    chemist(
        &mut app,
        TAMPER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    interact(&mut app, tamper);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::Restock);
    assert_eq!(op(&app).tamper_stock, 1);

    teleport(&mut app, CACHE);
    step(&mut app, 12.0);
    assert_eq!(op(&app).phase, SpyPhase::InstallTamper);
    teleport(&mut app, TAMPER);
    step(&mut app, 1.0);
    assert_eq!(op(&app).tamper_stock, 0);
    let tamper = device(&mut app, |d| matches!(d, SpyDevice::Tamper(_)));
    interact(&mut app, tamper);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::Withdrawing);

    teleport(&mut app, TRANSMITTER);
    step(&mut app, 0.5);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.outcome, Some(ArcOutcome::StoppedDirectly));
    assert_eq!(campaign.player_won(), Some(true));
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

    teleport(&mut app, TRANSMITTER);
    step(&mut app, 10.0);
    teleport(&mut app, TAMPER);
    step(&mut app, 1.0);
    interact(&mut app, locker);
    interact(&mut app, locker);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(
        cartridges(&mut app),
        1,
        "duplicate requests must not clone it"
    );
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, SpyPhase::Withdrawing);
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
    assert!(app.world().get::<Interactable>(carrier).is_some());

    interact(&mut app, carrier);
    interact(&mut app, carrier);
    step(&mut app, 0.5);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.outcome, Some(ArcOutcome::StoppedDirectly));
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert!(operative(&mut app).is_none());
    assert_eq!(cartridges(&mut app), 1);
}

#[test]
fn an_unexposed_casualty_is_not_a_hidden_species_scanner() {
    let mut app = app();
    start(&mut app);
    teleport(&mut app, TRANSMITTER);
    let body = operative(&mut app).unwrap();
    app.world_mut().get_mut::<Body>(body).unwrap().0.collapsed = true;
    chemist(
        &mut app,
        TRANSMITTER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    step(&mut app, 0.5);
    assert!(app.world().get::<Interactable>(body).is_none());
    interact(&mut app, body);
    assert_eq!(op(&app).custody, OperativeCustody::Free);
    assert_eq!(app.world().resource::<Campaign>().outcome, None);
}

#[test]
fn a_beaten_exposed_operative_surrenders_and_stops_fighting() {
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
}

#[test]
fn a_seized_transmitter_strands_the_carrier_without_a_loss() {
    let mut app = app();
    to_carrying(&mut app);
    chemist(
        &mut app,
        TRANSMITTER + Vec3::new(-1.0, crate::crew::BODY_OFFSET, 0.0),
    );
    let relay = device(&mut app, |d| matches!(d, SpyDevice::Transmitter(_)));
    interact(&mut app, relay);
    teleport(&mut app, TRANSMITTER);
    step(&mut app, 60.0);
    assert_eq!(op(&app).phase, SpyPhase::Stranded);
    assert_eq!(app.world().resource::<Campaign>().outcome, None);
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
    op.transmitter = TransmitterState::Seized;
    op.replan();
    assert_eq!(op.phase, SpyPhase::Withdrawing);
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
        .add_systems(
            Update,
            (
                support::bank_support,
                support::request_support,
                support::run_officer,
            )
                .chain()
                .run_if(spy_active),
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
    let campaign = app.world().resource::<Campaign>().id;
    app.world_mut()
        .write_message(crate::arc::CounterSupportApplied {
            campaign,
            antag: AntagId::Spy,
            step: 0,
        });
    app.update();
}

fn officer(app: &mut App) -> Option<Entity> {
    app.world_mut()
        .query_filtered::<Entity, With<support::SupportOfficer>>()
        .iter(app.world())
        .next()
}

/// Delivered support, the operative carrying at a transmitting relay, and
/// the officer standing beside them.
fn officer_at_the_relay(app: &mut App) -> Entity {
    to_carrying(app);
    deliver_support(app);
    assert_eq!(op(app).support.doses, 2);
    teleport(app, TRANSMITTER);
    step(app, 0.5);
    assert_eq!(op(app).phase, SpyPhase::Extracting);
    let dunn = officer(app).expect("Security answers a transmitting relay");
    assert!(
        op(app).exposed,
        "Security acting in person names the operative"
    );
    app.world_mut()
        .get_mut::<Transform>(dunn)
        .unwrap()
        .translation = Vec3::new(TRANSMITTER.x + 1.0, crate::crew::BODY_OFFSET, TRANSMITTER.z);
    app.world_mut().entity_mut(dunn).remove::<Errand>();
    dunn
}

#[test]
fn security_asks_for_a_sedative_only_once_the_tampering_is_known() {
    let mut app = support_app(1.0);
    start(&mut app);
    step(&mut app, 40.0);
    assert!(requests(&mut app).is_empty(), "nobody knows anything yet");

    teleport(&mut app, TRANSMITTER);
    step(&mut app, 10.0);
    teleport(&mut app, TAMPER);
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
fn undelivered_support_never_sends_anyone() {
    let mut app = support_app(1.0);
    to_carrying(&mut app);
    teleport(&mut app, TRANSMITTER);
    step(&mut app, 5.0);
    assert!(officer(&mut app).is_none());
}

#[test]
fn a_supplied_officer_sedates_and_secures_the_operative() {
    let mut app = support_app(1.0);
    officer_at_the_relay(&mut app);
    step(&mut app, 3.0);
    let campaign = app.world().resource::<Campaign>();
    assert_eq!(campaign.outcome, Some(ArcOutcome::StoppedDirectly));
    assert_eq!(campaign.player_won(), Some(true));
    assert_eq!(op(&app).custody, OperativeCustody::Secured);
    assert_eq!(op(&app).cartridge, CartridgeCustody::World);
    assert_eq!(cartridges(&mut app), 1);
    assert!(operative(&mut app).is_none());
    assert!(officer(&mut app).is_none());
}

#[test]
fn missed_attempts_spend_the_doses_and_leave_it_to_the_chemist() {
    let mut app = support_app(0.0);
    officer_at_the_relay(&mut app);
    step(&mut app, 6.0);
    assert_eq!(op(&app).support.doses, 0);
    assert!(
        officer(&mut app).is_none(),
        "an officer with nothing left goes home"
    );
    assert_eq!(app.world().resource::<Campaign>().outcome, None);
    let dry = script().support.dry_line;
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| entry.text == dry));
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
