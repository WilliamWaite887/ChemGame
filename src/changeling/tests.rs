use super::*;
use crate::arc::{ArcLifecycle, Mode};
use crate::containers::Hand;
use std::time::Duration;

fn script() -> ChangelingScript {
    ron::from_str(include_str!("../../assets/data/station.changeling.ron"))
        .expect("station.changeling.ron parses")
}

fn data() -> ChemDb {
    ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap(),
    )
}

#[test]
fn the_plugin_builds_its_whole_schedule() {
    // Every other test drives chosen systems; this builds all of them, the
    // presentation ones included, so a query conflict (B0001) or a missing
    // resource surfaces here rather than on the first real frame.
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), ChangelingPlugin));
    app.update();
    assert!(app.world().get_resource::<ChangelingState>().is_some());
}

// -- The organism's rules, alone ---------------------------------------------

fn fresh() -> (ChangelingScript, Operation) {
    let script = script();
    let op = Operation::new(CampaignId(1), &script);
    (script, op)
}

#[test]
fn the_script_names_every_site_and_the_map_has_them() {
    let script = script();
    let spots = CrisisSpots::authored();
    for role in [
        SiteRole::Cover,
        SiteRole::Victim,
        SiteRole::Departure,
        SiteRole::Case,
    ] {
        assert!(script.site(&spots, role).is_some(), "{role:?}");
    }
    assert!(
        script.strike.warning >= 1.0,
        "authored with at least the second of warning a new strike keeps"
    );
}

#[test]
fn only_chilled_tissue_tears_and_a_tear_is_permanent() {
    let (script, mut op) = fresh();
    assert!(!op.strike(&script), "blows glance off live tissue");
    assert!(op.chill(&script));
    for _ in 0..script.rupture_strikes {
        assert!(op.strike(&script));
    }
    assert!(op.ruptured(&script));
    // The cold wears off; the tear does not.
    op.tick_exposed(&script, script.suppression_seconds + 1.0);
    assert_eq!(op.tissue(&script), TissueState::Ruptured);
    assert!(!op.chill(&script) && !op.strike(&script));
}

#[test]
fn partial_rupture_survives_the_cold_wearing_off() {
    let (script, mut op) = fresh();
    op.chill(&script);
    op.strike(&script);
    op.tick_exposed(&script, script.suppression_seconds + 0.5);
    assert_eq!(op.tissue(&script), TissueState::Live);
    assert_eq!(op.rupture, 1);
    assert!(!op.strike(&script), "it needs chilling again first");
}

#[test]
fn it_regenerates_once_and_cold_holds_the_clock() {
    let (script, mut op) = fresh();
    op.chill(&script);
    // Chilled for the whole suppression: the recovery clock does not move.
    assert!(!op.tick_exposed(&script, script.suppression_seconds - 0.1));
    assert_eq!(op.regen_left, Some(script.regen_seconds));
    op.tick_exposed(&script, 0.2);
    assert!(
        op.tick_exposed(&script, script.regen_seconds),
        "knits up once"
    );
    assert_eq!(op.regen_allowance, 0);
    assert!(
        !op.tick_exposed(&script, script.regen_seconds * 10.0),
        "and never again"
    );
}

#[test]
fn a_torn_knot_never_regenerates() {
    let (script, mut op) = fresh();
    op.chill(&script);
    for _ in 0..script.rupture_strikes {
        op.strike(&script);
    }
    assert!(!op.tick_exposed(&script, script.regen_seconds * 10.0));
    assert_eq!(
        op.regen_allowance, 1,
        "the allowance is not what stopped it"
    );
}

#[test]
fn anything_that_chills_counts_and_nothing_else_does() {
    let db = data();
    let dose = |id: &str| {
        let mut solution = chem_sim::Solution::unbounded();
        let _ = solution.add(db.reagent(id), Units::whole(5));
        chill_in(&solution, &db)
    };
    assert!(dose("ice") >= script().chill_units);
    assert!(dose("cryostylane") >= script().chill_units);
    assert_eq!(dose("water"), 0.0);
    assert_eq!(dose("space_cleaner"), 0.0);
}

#[test]
fn the_operation_round_trips_as_a_save() {
    let (script, mut op) = fresh();
    op.revealed = true;
    op.chill(&script);
    op.strike(&script);
    op.regen_allowance = 0;
    op.work_left = 33.0;
    let text = ron::to_string(&op).unwrap();
    assert_eq!(ron::from_str::<Operation>(&text).unwrap(), op);
}

// -- The live systems --------------------------------------------------------

const COVER: Vec3 = Vec3::new(10.0, 0.0, 0.0);
const VICTIM: Vec3 = Vec3::new(-10.0, 0.0, 0.0);
const DEPARTURE: Vec3 = Vec3::new(0.0, 0.0, -20.0);
const CASE: Vec3 = Vec3::new(3.0, 0.0, -20.0);

fn app() -> App {
    let mut campaign = Campaign::new(AntagId::Changeling, Mode::Chemist, 0);
    campaign.sole_mut().lifecycle = ArcLifecycle::Module;
    let mut spots = CrisisSpots::default();
    for (id, at) in [
        ("changeling.cover", COVER),
        ("changeling.victim", VICTIM),
        ("changeling.departure", DEPARTURE),
        ("changeling.case", CASE),
    ] {
        spots.insert(id, Transform::from_translation(at));
    }
    let arc: crate::arc::ArcScript =
        ron::from_str(include_str!("../../assets/data/station.arc.ron")).unwrap();
    let mut app = App::new();
    app.insert_resource(threat::Authored(script()))
        .insert_resource(threat::Authored(arc))
        .insert_resource(data())
        .insert_resource(campaign)
        .insert_resource(spots)
        .insert_resource(MapReady)
        .init_resource::<ChangelingState>()
        .init_resource::<RadioLog>()
        .init_resource::<Time>()
        .add_message::<FromClient<InteractRequested>>()
        .add_message::<FromClient<ApplyHeldRequested>>()
        .add_message::<TissueHit>()
        .add_systems(
            Update,
            (
                (
                    handle_interactions,
                    apply_chemistry,
                    receive_strikes,
                    drive_operation,
                    sync_world,
                )
                    .chain()
                    .run_if(changeling_active),
                clear_resolved,
            )
                .chain(),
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

fn op(app: &App) -> Operation {
    app.world()
        .resource::<ChangelingState>()
        .0
        .clone()
        .expect("an operation")
}

fn edit(app: &mut App, change: impl FnOnce(&mut Operation)) {
    change(
        app.world_mut()
            .resource_mut::<ChangelingState>()
            .0
            .as_mut()
            .unwrap(),
    );
}

fn one<C: Component>(app: &mut App) -> Option<Entity> {
    app.world_mut()
        .query_filtered::<Entity, With<C>>()
        .iter(app.world())
        .next()
}

fn count<C: Component>(app: &mut App) -> usize {
    app.world_mut()
        .query_filtered::<(), With<C>>()
        .iter(app.world())
        .count()
}

fn outcome(app: &App) -> Option<ArcOutcome> {
    app.world().resource::<Campaign>().sole().outcome
}

fn teleport(app: &mut App, entity: Entity, to: Vec3) {
    app.world_mut()
        .get_mut::<Transform>(entity)
        .unwrap()
        .translation = Vec3::new(to.x, crate::crew::BODY_OFFSET, to.z);
    app.world_mut().entity_mut(entity).remove::<Errand>();
}

fn chemist(app: &mut App, at: Vec3) -> Entity {
    app.world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Transform::from_translation(Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z)),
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

fn knock_down(app: &mut App, entity: Entity) {
    app.world_mut()
        .get_mut::<Body>(entity)
        .unwrap()
        .0
        .apply(Damage::of(DamageKind::Brute, Units::whole(100)));
}

/// On station at Service, under cover.
fn arrived(app: &mut App) -> Entity {
    app.update();
    edit(app, |op| op.clock = 0.0);
    step(app, 0.5);
    assert_eq!(op(app).phase, Phase::Cover);
    one::<Impostor>(app).expect("the courier is on station")
}

/// Revealed by a confrontation with evidence in hand.
fn revealed(app: &mut App) -> Entity {
    let courier = arrived(app);
    teleport(app, courier, COVER);
    chemist(app, COVER + Vec3::X);
    edit(app, |op| op.evidence = true);
    interact(app, courier);
    step(app, script().reveal_seconds + 0.5);
    assert!(op(app).revealed);
    courier
}

#[test]
fn the_kit_and_the_victim_are_set_out_once() {
    let mut app = app();
    step(&mut app, 2.0);
    assert_eq!(count::<ContainmentCase>(&mut app), 1);
    assert_eq!(count::<Container>(&mut app), 1, "one bottle of ice");
    assert_eq!(count::<Victim>(&mut app), 1);
    assert_eq!(count::<TissueScrap>(&mut app), 1);
    let victim = one::<Victim>(&mut app).unwrap();
    assert!(app.world().get::<Body>(victim).unwrap().0.collapsed);
    step(&mut app, 2.0);
    assert_eq!(count::<ContainmentCase>(&mut app), 1);
}

#[test]
fn a_treated_victim_names_the_courier() {
    let mut app = app();
    step(&mut app, 1.0);
    assert!(!op(&app).evidence);
    let victim = one::<Victim>(&mut app).unwrap();
    *app.world_mut().get_mut::<Body>(victim).unwrap() = Body::default();
    step(&mut app, 0.5);
    assert_eq!(op(&app).victim, VictimState::Recovered);
    assert!(op(&app).evidence);
    assert!(app.world().get::<crate::speech::Speech>(victim).is_some());

    // They stay long enough to be heard, then leave.
    step(&mut app, VICTIM_LINGER_SECONDS - 1.0);
    assert_eq!(count::<Victim>(&mut app), 1);
    step(&mut app, 2.0);
    assert_eq!(op(&app).victim, VictimState::Gone);
    assert_eq!(count::<Victim>(&mut app), 0);
}

#[test]
fn without_evidence_the_courier_is_just_a_courier() {
    let mut app = app();
    let courier = arrived(&mut app);
    teleport(&mut app, courier, COVER);
    chemist(&mut app, COVER + Vec3::X);
    interact(&mut app, courier);
    step(&mut app, 5.0);
    assert!(!op(&app).revealed && op(&app).reveal_left.is_none());
    assert!(app
        .world()
        .get::<ChangelingForm>(courier)
        .is_none_or(|f| !f.changing));

    // Knocked down unexposed: an ordinary casualty, nothing more.
    knock_down(&mut app, courier);
    step(&mut app, 5.0);
    assert_eq!(count::<ChangelingTissue>(&mut app), 0);
    assert!(!op(&app).revealed);
}

#[test]
fn confronted_with_evidence_it_changes_first_and_then_fights() {
    let mut app = app();
    let courier = arrived(&mut app);
    teleport(&mut app, courier, COVER);
    // The scrap is evidence.
    let scrap = one::<TissueScrap>(&mut app).unwrap();
    let scrap_at = app.world().get::<Transform>(scrap).unwrap().translation;
    let player = chemist(&mut app, scrap_at + Vec3::Z * 0.5);
    interact(&mut app, scrap);
    assert!(op(&app).evidence);

    teleport(&mut app, player, COVER + Vec3::X);
    interact(&mut app, courier);
    step(&mut app, 0.25);
    let form = *app.world().get::<ChangelingForm>(courier).unwrap();
    assert!(form.changing && !form.revealed, "a warning first");
    assert!(app.world().get::<CommittedStrike>(courier).is_none());

    step(&mut app, script().reveal_seconds);
    assert!(op(&app).revealed);
    assert_eq!(op(&app).phase, Phase::Escaping, "found out, it runs");
    assert!(app.world().get::<CommittedStrike>(courier).is_some());
    assert!(app.world().get::<InterventionGrounds>(courier).is_some());
}

#[test]
fn uninterrupted_it_leaves_by_the_dock_after_a_warning() {
    let mut app = app();
    let courier = arrived(&mut app);
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, Phase::Escaping);
    teleport(&mut app, courier, DEPARTURE);
    step(&mut app, 1.0);
    assert!(op(&app).escape_warned);
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| entry.text.starts_with("Receiving's outer hatch")));
    step(&mut app, script().escape_work_seconds);
    assert_eq!(outcome(&app), Some(ArcOutcome::PlotSucceeded));
    assert_eq!(count::<Impostor>(&mut app), 0);
    assert_eq!(count::<Victim>(&mut app), 0);
    // Receiving heard it start, keep going, and nearly finish: three times.
    let heard = app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .filter(|entry| entry.text.contains("hatch"))
        .count();
    assert_eq!(heard, 4, "three warnings, then the loss itself");
    assert_eq!(op(&app).hatch_warnings, 2);
}

fn radio_lines(app: &App) -> Vec<String> {
    app.world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .map(|entry| entry.text.clone())
        .collect()
}

#[test]
fn a_crew_member_sees_it_leave_its_post() {
    let mut app = app();
    let courier = arrived(&mut app);
    teleport(&mut app, courier, COVER);
    app.world_mut().spawn((
        crate::crew::CrewMember {
            name: "Cook Ames".into(),
            role: "Service".into(),
        },
        Transform::from_translation(COVER + Vec3::new(4.0, crate::crew::BODY_OFFSET, 0.0)),
    ));
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 1.0);
    assert!(op(&app).departure_seen);
    assert!(radio_lines(&app)
        .iter()
        .any(|line| line.contains("walked off in a hurry")));
}

#[test]
fn nobody_there_means_nobody_reports_it_leaving() {
    let mut app = app();
    let courier = arrived(&mut app);
    teleport(&mut app, courier, COVER);
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 5.0);
    assert!(!op(&app).departure_seen);
}

#[test]
fn the_board_line_follows_only_what_the_station_found_out() {
    let (script, mut op) = fresh();
    let lead = |op: &Operation| script.lines.lead(op, "in the west hall");
    assert_eq!(lead(&op), None, "nothing found, nothing posted");
    op.evidence = true;
    assert!(lead(&op).unwrap().contains("in the west hall"));
    op.victim = VictimState::Recovered;
    assert_eq!(lead(&op).as_deref(), Some(script.lines.lead_named.as_str()));
    op.departure_seen = true;
    assert_eq!(
        lead(&op).as_deref(),
        Some(script.lines.lead_departed.as_str())
    );
    op.escape_warned = true;
    assert_eq!(lead(&op).as_deref(), Some(script.lines.lead_hatch.as_str()));
    op.revealed = true;
    assert_eq!(
        lead(&op).as_deref(),
        Some(script.lines.lead_revealed.as_str())
    );
    op.phase = Phase::Contained;
    assert_eq!(lead(&op), None);
}

#[test]
fn the_board_line_rides_on_the_scrap() {
    let mut app = app();
    step(&mut app, 1.0);
    let scrap = one::<TissueScrap>(&mut app).unwrap();
    assert_eq!(app.world().get::<ChangelingLead>(scrap).unwrap().0, None);
    edit(&mut app, |op| op.evidence = true);
    step(&mut app, 0.5);
    assert!(app
        .world()
        .get::<ChangelingLead>(scrap)
        .unwrap()
        .0
        .is_some());
}

#[test]
fn hatch_work_pauses_while_it_is_down_and_never_resets() {
    let mut app = app();
    let courier = arrived(&mut app);
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 0.5);
    teleport(&mut app, courier, DEPARTURE);
    step(&mut app, 30.0);
    let left = op(&app).work_left;
    knock_down(&mut app, courier);
    step(&mut app, 60.0);
    assert_eq!(op(&app).work_left, left);
    assert_eq!(outcome(&app), None);
}

#[test]
fn caught_at_the_hatch_it_changes_in_the_open() {
    let mut app = app();
    let courier = arrived(&mut app);
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 0.5);
    teleport(&mut app, courier, DEPARTURE);
    step(&mut app, 1.0);
    chemist(&mut app, DEPARTURE + Vec3::X * 3.0);
    step(&mut app, script().reveal_seconds + 0.5);
    assert!(op(&app).revealed);
}

#[test]
fn the_full_finish_chills_tears_and_seals_it() {
    let mut app = app();
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    step(&mut app, 0.5);
    let knot = one::<ChangelingTissue>(&mut app).expect("the tissue is exposed");
    let player = one::<Chemist>(&mut app).unwrap();
    let chest = app.world().get::<Transform>(knot).unwrap().translation;
    teleport(&mut app, player, chest + Vec3::X);

    // Blows on live tissue do nothing.
    app.world_mut().write_message(TissueHit { target: knot });
    app.update();
    assert_eq!(op(&app).rupture, 0);

    // Ice, from a bottle in hand.
    let bottle = one::<Container>(&mut app).unwrap();
    app.world_mut().entity_mut(bottle).insert(InventorySlot {
        owner: player,
        slot: CarrySlot::Hand(Hand::Right),
    });
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: ApplyHeldRequested {
            hand: Hand::Right,
            target: Some(knot),
            point: None,
        },
    });
    app.update();
    assert_eq!(
        app.world().get::<ChangelingTissue>(knot).unwrap().state,
        TissueState::Stiff
    );
    for _ in 0..script().rupture_strikes {
        app.world_mut().write_message(TissueHit { target: knot });
        app.update();
    }
    assert!(op(&app).ruptured(&script()));

    // Sealing needs the case in hand.
    interact(&mut app, knot);
    assert_eq!(outcome(&app), None);
    let case = one::<ContainmentCase>(&mut app).unwrap();
    app.world_mut().entity_mut(case).insert(InventorySlot {
        owner: player,
        slot: CarrySlot::Hand(Hand::Left),
    });
    interact(&mut app, knot);
    assert_eq!(outcome(&app), Some(ArcOutcome::StoppedDirectly));
    app.update();
    assert_eq!(count::<Impostor>(&mut app), 0);
    assert_eq!(count::<ChangelingTissue>(&mut app), 0);
    assert_eq!(
        count::<ContainmentCase>(&mut app),
        0,
        "the case went with it"
    );
}

#[test]
fn left_alone_it_gets_up_once_then_stays_down() {
    let mut app = app();
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    step(&mut app, script().regen_seconds + 1.0);
    assert!(!app.world().get::<Body>(courier).unwrap().0.collapsed);
    assert_eq!(op(&app).regen_allowance, 0);
    assert_eq!(count::<ChangelingTissue>(&mut app), 0, "the seam closed");

    knock_down(&mut app, courier);
    step(&mut app, script().regen_seconds * 3.0);
    assert!(app.world().get::<Body>(courier).unwrap().0.collapsed);
    assert_eq!(count::<ChangelingTissue>(&mut app), 1);
}

#[test]
fn a_reload_rebuilds_the_organism_without_renewing_anything() {
    let mut app = app();
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    step(&mut app, 0.5);
    edit(&mut app, |op| {
        op.rupture = 2;
        op.regen_allowance = 0;
    });
    step(&mut app, 0.5);
    let saved = op(&app);

    let mut reloaded = self::app();
    reloaded.world_mut().resource_mut::<ChangelingState>().0 = Some(saved.clone());
    step(&mut reloaded, 0.5);
    let courier = one::<Impostor>(&mut reloaded).expect("rebuilt");
    assert!(reloaded.world().get::<Body>(courier).unwrap().0.collapsed);
    assert_eq!(count::<ChangelingTissue>(&mut reloaded), 1);
    assert_eq!(op(&reloaded).rupture, 2);
    assert_eq!(op(&reloaded).regen_allowance, 0);
    assert_eq!(
        count::<ContainmentCase>(&mut reloaded),
        0,
        "the kit is the world snapshot's, never re-issued"
    );
}
