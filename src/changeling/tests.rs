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

#[test]
fn an_operation_saved_before_the_real_victim_still_loads() {
    let (_, op) = fresh();
    let text = ron::to_string(&op).unwrap();
    let old = format!(
        "{},victim_linger:3.0,victim_admitted:true)",
        text.strip_suffix(')').unwrap()
    );
    let loaded = ron::from_str::<Operation>(&old).expect("the dropped fields are ignored");
    assert_eq!(loaded.victim_name, None);
}

// -- The live systems --------------------------------------------------------

const COVER: Vec3 = Vec3::new(10.0, 0.0, 0.0);
const VICTIM: Vec3 = Vec3::new(-10.0, 0.0, 0.0);
const DEPARTURE: Vec3 = Vec3::new(0.0, 0.0, -20.0);
const CASE: Vec3 = Vec3::new(3.0, 0.0, -20.0);

fn app() -> App {
    app_with(script())
}

fn app_with(script: ChangelingScript) -> App {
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
    app.insert_resource(threat::Authored(script))
        .insert_resource(threat::Authored(arc))
        .insert_resource(data())
        .insert_resource(campaign)
        .insert_resource(spots)
        .insert_resource(MapReady)
        .init_resource::<ChangelingState>()
        .init_resource::<crate::arc::director::PressureLeases>()
        .init_resource::<RadioLog>()
        .init_resource::<Time>()
        .add_message::<FromClient<InteractRequested>>()
        .add_message::<FromClient<ApplyHeldRequested>>()
        .add_message::<TissueHit>()
        .add_message::<EmitWorldSfx>()
        .add_message::<CasualtyReported>()
        .add_systems(
            Update,
            (
                (
                    handle_interactions,
                    apply_chemistry,
                    receive_strikes,
                    take_victim,
                    chemist_finds_victim,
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

/// A station resident at their own work, as `take_victim` finds them.
fn resident(app: &mut App, name: &str, role: &str, at: Vec3) -> Entity {
    app.world_mut()
        .spawn((
            CrewMember {
                name: name.into(),
                role: role.into(),
            },
            StationResident,
            crate::utility_ai::UtilityControlBundle::new(crate::utility_ai::UtilityAgent::new(
                7, 0,
            )),
            Transform::from_translation(Vec3::new(at.x, crate::crew::BODY_OFFSET, at.z)),
            Body::default(),
            Bloodstream::default(),
        ))
        .id()
}

/// Far from every site and every chemist the tests place.
const AT_WORK: Vec3 = Vec3::new(0.0, 0.0, 40.0);

fn collapsed(app: &App, entity: Entity) -> bool {
    app.world().get::<Body>(entity).unwrap().0.collapsed
}

fn flat(app: &App, entity: Entity) -> Vec3 {
    let at = app.world().get::<Transform>(entity).unwrap().translation;
    Vec3::new(at.x, 0.0, at.z)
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
    let bell = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 2.0);
    assert_eq!(count::<ContainmentCase>(&mut app), 1);
    assert_eq!(count::<Container>(&mut app), 1, "one bottle of ice");
    assert_eq!(count::<TissueScrap>(&mut app), 1);
    assert_eq!(one::<Victim>(&mut app), Some(bell), "a real resident");
    assert_eq!(op(&app).victim_name.as_deref(), Some("Loader Bell"));
    assert!(collapsed(&app, bell));
    assert!(
        flat(&app, bell).distance(VICTIM) < 0.1,
        "left at the victim site"
    );
    step(&mut app, 2.0);
    assert_eq!(count::<ContainmentCase>(&mut app), 1);
    assert_eq!(count::<Victim>(&mut app), 1);
}

#[test]
fn only_the_named_departments_are_fed_on() {
    let mut app = app();
    resident(&mut app, "Dr. Ames", "Medical", AT_WORK);
    step(&mut app, 2.0);
    assert_eq!(count::<Victim>(&mut app), 0);
    assert_eq!(op(&app).victim_name, None);
}

#[test]
fn nobody_vanishes_in_front_of_a_chemist() {
    let mut app = app();
    let bell = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    let player = chemist(&mut app, AT_WORK + Vec3::X * 3.0);
    step(&mut app, 2.0);
    assert_eq!(count::<Victim>(&mut app), 0);
    assert!(!collapsed(&app, bell));
    teleport(&mut app, player, Vec3::new(40.0, 0.0, -40.0));
    step(&mut app, 0.5);
    assert_eq!(
        one::<Victim>(&mut app),
        Some(bell),
        "taken once nobody looks"
    );
}

#[test]
fn a_treated_victim_names_the_courier() {
    let mut app = app();
    let bell = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 1.0);
    assert!(!op(&app).evidence);
    *app.world_mut().get_mut::<Body>(bell).unwrap() = Body::default();
    step(&mut app, 0.5);
    assert_eq!(op(&app).victim, VictimState::Recovered);
    assert!(op(&app).evidence && op(&app).victim_found);
    assert!(app.world().get::<crate::speech::Speech>(bell).is_some());
    assert!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .any(|entry| entry.speaker.as_deref() == Some("Loader Bell")
                && entry.text.contains("courier")),
        "and says it on the radio, where it reaches the chemist"
    );
    // Still a resident, going back to their life.
    step(&mut app, 30.0);
    assert!(app.world().get_entity(bell).is_ok());
}

/// Falsified by a feed nobody can hear, a listener who hears it and says
/// nothing (or says so twice), or a victim who never knocks.
#[test]
fn the_feed_and_then_the_knocking_are_heard_through_the_walls() {
    let mut app = app();
    resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    // Behind the wall from where it leaves them, inside earshot.
    resident(
        &mut app,
        "Officer Reyes",
        "Security",
        VICTIM + Vec3::new(6.0, 0.0, 0.0),
    );
    let mut heard = Vec::new();
    for _ in 0..40 {
        step(&mut app, 0.25);
        heard.extend(
            app.world_mut()
                .resource_mut::<Messages<EmitWorldSfx>>()
                .drain()
                .map(|sound| sound.sound),
        );
    }
    let thumps = heard
        .iter()
        .filter(|sound| **sound == Sfx::WallThump)
        .count();
    assert_eq!(thumps, usize::from(FEED_THUMPS), "the struggle, once");
    assert!(heard.contains(&Sfx::VictimKnock), "then the knocking");
    let reports = radio_lines(&app)
        .iter()
        .filter(|line| line.contains("hit the wall"))
        .count();
    assert_eq!(reports, 1, "whoever heard it says so, once");
    assert!(op(&app).heard_reported);
}

#[test]
fn their_department_notices_they_are_missing_until_someone_finds_them() {
    let mut app = app();
    let bell = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    let sato = resident(&mut app, "Miner Sato", "Cargo", Vec3::new(30.0, 0.0, 30.0));
    step(&mut app, 1.0);
    // Either can be the one it fed on (picked by campaign); the other misses them.
    let victim = one::<Victim>(&mut app).expect("one of them was taken");
    let colleague = if victim == bell { sato } else { bell };
    let name = |app: &App, who: Entity| app.world().get::<CrewMember>(who).unwrap().name.clone();
    let (victim_name, colleague_name) = (name(&app, victim), name(&app, colleague));
    let missing = script().missing;
    step(&mut app, missing[0].after);
    assert_eq!(op(&app).missing_said, 1);
    assert!(radio_lines(&app)
        .iter()
        .any(|line| line.contains(&format!("Has anyone seen {victim_name}"))));
    assert!(
        app.world()
            .get::<crate::speech::Speech>(colleague)
            .is_some(),
        "said aloud too"
    );
    let scrap = one::<TissueScrap>(&mut app).unwrap();
    assert!(app
        .world()
        .get::<ChangelingLead>(scrap)
        .unwrap()
        .0
        .as_deref()
        .is_some_and(|lead| lead.contains(&format!("{victim_name} has gone missing"))));

    // Found: the ordinary report route.
    app.world_mut().write_message(CasualtyReported {
        reporter: colleague,
        subject: victim,
        at: VICTIM,
        confidence: 1.0,
    });
    step(&mut app, 0.5);
    assert!(op(&app).victim_found);
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|entry| {
            entry.speaker.as_deref() == Some(colleague_name.as_str())
                && entry.text.contains("isn't theirs")
        }));
    step(&mut app, missing[missing.len() - 1].after);
    assert_eq!(
        op(&app).missing_said,
        1,
        "nobody misses someone already found"
    );
}

#[test]
fn a_chemist_finding_the_victim_radios_medical_once_and_stops_the_search() {
    use crate::utility_ai::{Modality, NpcMemory, StimulusKind};
    let mut app = app();
    let bell = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 0.5);
    resident(&mut app, "Miner Sato", "Cargo", Vec3::new(30.0, 0.0, 30.0));
    let medic = resident(&mut app, "Dr. Vance", "Medical", AT_WORK);
    let player = chemist(&mut app, VICTIM + Vec3::X * 30.0);
    step(&mut app, script().missing[0].after + 0.5);
    assert_eq!(op(&app).missing_said, 1);
    assert!(!op(&app).victim_found);

    teleport(&mut app, player, VICTIM + Vec3::X * 3.0);
    step(&mut app, 0.25);
    assert!(op(&app).victim_found);
    assert_eq!(op(&app).victim, VictimState::Down);
    assert!(
        !op(&app).evidence,
        "finding them does not identify the attacker"
    );
    let reports: Vec<_> = app
        .world()
        .resource::<Messages<CasualtyReported>>()
        .iter_current_update_messages()
        .copied()
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].reporter, player);
    assert_eq!(reports[0].subject, bell);
    assert_eq!(
        reports[0].at,
        app.world().get::<Transform>(bell).unwrap().translation
    );
    assert_eq!(reports[0].confidence, 1.0);
    let now = app.world().resource::<Time>().elapsed_secs();
    let fact = app
        .world()
        .get::<NpcMemory>(medic)
        .unwrap()
        .best_about(bell, StimulusKind::Casualty, now)
        .unwrap();
    assert_eq!(fact.at, reports[0].at);
    assert_eq!(fact.modality, Modality::Heard);
    assert_eq!(fact.source, Some(player));
    assert_eq!(fact.actor, None, "the finder is not the attacker");
    let found_lines = |app: &App| {
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|entry| {
                entry.speaker.as_deref() == Some("Chemistry")
                    && entry.channel == RadioChannel::Medical
            })
            .count()
    };
    assert_eq!(found_lines(&app), 1);
    step(&mut app, script().missing.last().unwrap().after);
    assert_eq!(op(&app).missing_said, 1);
    assert_eq!(found_lines(&app), 1);
    assert_eq!(
        app.world()
            .resource::<Messages<CasualtyReported>>()
            .iter_current_update_messages()
            .count(),
        0
    );
}

#[test]
fn chemists_must_be_conscious_on_the_same_deck_and_see_the_victim() {
    let mut app = app();
    resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 0.5);
    let player = chemist(&mut app, VICTIM + Vec3::X * 3.0);
    knock_down(&mut app, player);
    step(&mut app, 0.25);
    assert!(!op(&app).victim_found, "a collapsed chemist cannot radio");
    *app.world_mut().get_mut::<Body>(player).unwrap() = Body::default();
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation
        .y += 4.0;
    step(&mut app, 0.25);
    assert!(!op(&app).victim_found, "the victim is on a different deck");
    teleport(&mut app, player, VICTIM + Vec3::X * 3.0);
    let wall = app
        .world_mut()
        .spawn((
            Transform::from_translation(VICTIM + Vec3::new(1.5, crate::crew::BODY_OFFSET, 0.0)),
            Solid {
                half_extents: Vec3::new(0.2, 2.0, 3.0),
            },
        ))
        .id();
    step(&mut app, 0.25);
    assert!(!op(&app).victim_found, "a wall blocks discovery");
    app.world_mut().despawn(wall);
    step(&mut app, 0.25);
    assert!(
        op(&app).victim_found,
        "they report once the victim is visible"
    );
}

/// Shared with Medical's integration test: a real Changeling victim, an
/// approaching chemist, and a doctor too far away to witness the casualty.
pub(crate) fn discovery_app() -> (App, Entity, Entity) {
    let mut app = app();
    let victim = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 0.5);
    let medic = resident(&mut app, "Dr. Vance", "Medical", VICTIM + Vec3::X * 25.0);
    chemist(&mut app, VICTIM + Vec3::X * 3.0);
    (app, victim, medic)
}

#[test]
fn a_reload_leaves_the_victim_where_they_were() {
    let mut app = app();
    let first = resident(&mut app, "Loader Bell", "Cargo", AT_WORK);
    step(&mut app, 1.0);
    let saved = op(&app);

    // Bodies are not saved: the resident comes back healthy at work.
    let mut reloaded = self::app();
    let bell = resident(&mut reloaded, "Loader Bell", "Cargo", AT_WORK);
    reloaded.world_mut().resource_mut::<ChangelingState>().0 = Some(saved.clone());
    step(&mut reloaded, 0.5);
    assert_eq!(one::<Victim>(&mut reloaded), Some(bell));
    assert!(collapsed(&reloaded, bell));
    assert_eq!(
        app.world().get::<Body>(first).unwrap().0.damage,
        reloaded.world().get::<Body>(bell).unwrap().0.damage,
    );
    assert_eq!(
        op(&reloaded).victim,
        VictimState::Down,
        "not a free account"
    );
    assert!(!op(&reloaded).evidence);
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

    // Knocked down unexposed: an ordinary casualty, nothing more, and still
    // something anyone can aim a syringe at.
    knock_down(&mut app, courier);
    step(&mut app, 5.0);
    assert_eq!(count::<ChangelingTissue>(&mut app), 0);
    assert!(!op(&app).revealed);
    assert!(app.world().get::<Interactable>(courier).is_some());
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
    assert!(
        app.world().get::<crate::speech::Speech>(courier).is_none(),
        "the change is narrated, not spoken by the courier"
    );
    assert!(radio_lines(&app).contains(&script().lines.confronted));
    assert!(app.world().get::<CommittedStrike>(courier).is_none());

    step(&mut app, script().reveal_seconds);
    assert!(op(&app).revealed);
    assert_eq!(op(&app).phase, Phase::Escaping, "found out, it runs");
    assert!(app.world().get::<CommittedStrike>(courier).is_some());
    assert!(app.world().get::<InterventionGrounds>(courier).is_some());
    // Still something to aim at: the crosshair only targets a prompt, so
    // without one it could not be punched or splashed at all.
    assert_eq!(
        app.world()
            .get::<Interactable>(courier)
            .map(|prompt| prompt.label.as_str()),
        Some(script().lines.revealed_label.as_str())
    );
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

#[test]
fn it_keeps_its_cover_while_another_arc_holds_the_pressure_lease() {
    use crate::arc::director::PressureLeases;
    let mut app = app();
    arrived(&mut app);
    let other = crate::arc::CampaignId(99);
    app.world_mut()
        .resource_mut::<PressureLeases>()
        .set(other, true);
    edit(&mut app, |op| op.clock = 0.0);
    step(&mut app, 5.0);
    assert_eq!(
        op(&app).phase,
        Phase::Cover,
        "solo: one urgent phase at a time"
    );

    app.world_mut()
        .resource_mut::<PressureLeases>()
        .set(other, false);
    step(&mut app, 0.5);
    assert_eq!(op(&app).phase, Phase::Escaping);
    let me = op(&app).campaign;
    assert!(!app.world().resource::<PressureLeases>().room_for(other, 1));
    assert!(app.world().resource::<PressureLeases>().room_for(me, 1));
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
    let lead = |op: &Operation| script.lines.lead(op, &script, "Loader Bell", "in the west hall");
    assert_eq!(lead(&op), None, "nothing found, nothing posted");
    op.missing_said = 1;
    let missing = lead(&op).unwrap();
    assert!(missing.contains("Loader Bell") && !missing.contains("west hall"));
    op.victim_found = true;
    assert!(lead(&op).unwrap().contains("in the west hall"));
    op.evidence = true;
    assert!(lead(&op).unwrap().contains("stiff where it's cold"));
    op.victim = VictimState::Recovered;
    assert!(lead(&op).unwrap().starts_with("Loader Bell says"));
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
    assert!(
        app.world().get::<Interactable>(courier).is_none(),
        "down, the knot is the target, not the body"
    );
    let player = one::<Chemist>(&mut app).unwrap();
    let chest = app.world().get::<Transform>(knot).unwrap().translation;
    teleport(&mut app, player, chest + Vec3::X);
    app.world_mut()
        .resource_mut::<Messages<EmitWorldSfx>>()
        .drain()
        .for_each(drop);

    // Blows on live tissue do nothing.
    app.world_mut().write_message(TissueHit { target: knot });
    app.update();
    assert_eq!(op(&app).rupture, 0);
    let sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<EmitWorldSfx>>()
        .drain()
        .collect();
    assert_eq!(sounds.len(), 1);
    assert_eq!(sounds[0].sound, Sfx::TissueHit);
    assert_eq!(sounds[0].position, chest);

    // Ice, from a bottle in hand.
    let bottle = one::<Container>(&mut app).unwrap();
    app.world_mut().entity_mut(bottle).insert(InventorySlot {
        owner: player,
        slot: CarrySlot::Hand(Hand::Right),
    });
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: ApplyHeldRequested {
            aim: None,
            spray_payload: None,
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
    assert_eq!(
        app.world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .unwrap()
            .sound,
        Sfx::TissueCrack
    );
    let mut last = None;
    for _ in 0..script().rupture_strikes {
        app.world_mut().write_message(TissueHit { target: knot });
        app.update();
        last = app
            .world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .map(|sound| sound.sound);
    }
    assert!(op(&app).ruptured(&script()));
    assert_eq!(last, Some(Sfx::TissueBurst));
    app.world_mut().write_message(TissueHit { target: knot });
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .next()
            .is_none(),
        "an already ruptured knot does not burst twice"
    );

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
fn ranged_spray_tools_can_chill_exposed_tissue_without_replacing_the_containment_loop() {
    for kind in [
        ContainerKind::PressureSprayer,
        ContainerKind::WaterGun,
        ContainerKind::ChemicalJet,
    ] {
        let mut app = app();
        let courier = revealed(&mut app);
        knock_down(&mut app, courier);
        step(&mut app, 0.5);
        let knot = one::<ChangelingTissue>(&mut app).unwrap();
        let player = one::<Chemist>(&mut app).unwrap();
        let chest = app.world().get::<Transform>(knot).unwrap().translation;
        teleport(&mut app, player, chest + Vec3::X * (kind.reach() - 0.2));
        let bottle = one::<Container>(&mut app).unwrap();
        app.world_mut().get_mut::<Container>(bottle).unwrap().kind = kind;
        app.world_mut().entity_mut(bottle).insert(InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Right),
        });
        // A measured spray may need several presses to reach the authored chill threshold.
        for _ in 0..10 {
            app.world_mut().write_message(FromClient {
                client_id: ClientId::Server,
                message: ApplyHeldRequested {
                    aim: None,
                    spray_payload: Some(bottle),
                    hand: Hand::Right,
                    target: Some(knot),
                    point: None,
                },
            });
            app.update();
            if app.world().get::<ChangelingTissue>(knot).unwrap().state == TissueState::Stiff {
                break;
            }
        }
        assert_eq!(
            app.world().get::<ChangelingTissue>(knot).unwrap().state,
            TissueState::Stiff,
            "{kind:?}"
        );
        assert_eq!(
            op(&app).rupture,
            0,
            "cooling still needs strikes and containment"
        );
        assert_eq!(outcome(&app), None);
    }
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

#[test]
fn the_hatch_waits_while_someone_is_fighting_it() {
    let mut app = app();
    let courier = revealed(&mut app);
    let player = one::<Chemist>(&mut app).unwrap();
    teleport(&mut app, courier, DEPARTURE);
    teleport(&mut app, player, DEPARTURE + Vec3::X);
    step(&mut app, 10.0);
    assert!(op(&app).watch.engaged);
    assert_eq!(
        op(&app).work_left,
        script().escape_work_seconds,
        "toe to toe, it never gets back to the hatch"
    );

    // Step back out of its reach and it goes straight back to work.
    teleport(&mut app, player, DEPARTURE + Vec3::X * 5.0);
    step(&mut app, 5.0);
    assert!(!op(&app).watch.engaged);
    assert!(op(&app).work_left < script().escape_work_seconds - 4.0);
}

#[test]
fn going_down_and_getting_up_are_narrated() {
    let mut app = app();
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    step(&mut app, 0.5);
    let lines = script().lines;
    assert!(radio_lines(&app).contains(&lines.exposed));
    step(
        &mut app,
        script().regen_seconds - KNIT_WARNING_SECONDS + 0.5,
    );
    assert!(
        radio_lines(&app).contains(&lines.knitting),
        "a warning before it rises"
    );
    step(&mut app, KNIT_WARNING_SECONDS);
    assert!(radio_lines(&app).contains(&lines.regenerated));
    assert!(app.world().get::<crate::speech::Speech>(courier).is_none());
}

// -- Security ------------------------------------------------------------------

fn security_app(success_chance: f64) -> App {
    let mut script = script();
    script.security.success_chance = success_chance;
    let mut app = app_with(script);
    app.add_message::<crate::crew::ErrandResolved>()
        .add_systems(
            Update,
            (support::respond, support::return_walkers)
                .chain()
                .after(drive_operation)
                .run_if(changeling_active),
        );
    app
}

#[test]
fn officers_hunt_it_once_it_has_shown_itself() {
    let mut app = security_app(0.0);
    let reyes = resident(&mut app, "Officer Reyes", "Security", COVER + Vec3::Z * 4.0);
    step(&mut app, 1.0);
    assert!(
        app.world().get::<crate::combat::Pursuit>(reyes).is_none(),
        "a courier is no one's business"
    );

    revealed(&mut app);
    step(&mut app, 0.25);
    assert!(app.world().get::<crate::combat::Pursuit>(reyes).is_some());
    assert!(app
        .world()
        .get::<support::ChangelingHunter>(reyes)
        .is_some());
    assert_eq!(
        app.world().get::<ControlOwner>(reyes),
        Some(&ControlOwner::Pursuit)
    );
    assert!(radio_lines(&app).contains(&script().security.dispatched_line));
}

#[test]
fn a_distant_officer_walks_to_where_it_is_not_to_it() {
    let mut app = security_app(0.0);
    let courier = revealed(&mut app);
    assert!(
        app.world().get::<Errand>(courier).is_some(),
        "it is on its way to the dock"
    );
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
                .before(support::return_walkers),
        );
    let reyes = resident(
        &mut app,
        "Officer Reyes",
        "Security",
        COVER + Vec3::Z * 30.0,
    );
    step(&mut app, 0.25);
    // Too far to chase, so sent walking. Aimed at the courier itself, the walk
    // ends the same frame (a body on its own errand is no errand's goal) and
    // leaves a scripted officer with no errand: the 2026-10-02 crash.
    assert_eq!(
        app.world().get::<ControlOwner>(reyes),
        Some(&ControlOwner::ScriptedErrand)
    );
    let goal = app.world().get::<Errand>(reyes).map(Errand::goal);
    assert!(
        matches!(goal, Some(ErrandGoal::Point(_))),
        "walking toward a place, got {goal:?}"
    );
    let first = flat(&app, reyes);
    step(&mut app, 1.0);
    assert!(
        flat(&app, reyes).distance(first) > 1.0,
        "the walk keeps advancing while the organism is on its own errand"
    );
}

#[test]
fn an_officer_over_it_can_finish_it_on_a_good_roll() {
    let mut app = security_app(1.0);
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    resident(&mut app, "Officer Reyes", "Security", COVER + Vec3::X);
    step(&mut app, 0.5);
    assert_eq!(outcome(&app), Some(ArcOutcome::StoppedByDepartments));
    assert_eq!(op(&app).phase, Phase::Contained);
    assert!(radio_lines(&app)
        .iter()
        .any(|line| line.contains("Officer Reyes has it pinned")));
}

#[test]
fn security_gets_only_a_few_tries() {
    let mut app = security_app(0.0);
    let courier = revealed(&mut app);
    knock_down(&mut app, courier);
    resident(&mut app, "Officer Reyes", "Security", COVER + Vec3::X);
    step(&mut app, 0.5);
    assert_eq!(op(&app).security.attempts, 1);
    assert!(radio_lines(&app).contains(&script().security.missed_line));
    step(&mut app, script().security.retry_seconds + 0.5);
    assert_eq!(op(&app).security.attempts, 2);
    assert!(radio_lines(&app).contains(&script().security.spent_line));
    knock_down(&mut app, courier);
    step(&mut app, 30.0);
    assert_eq!(op(&app).security.attempts, 2, "no more rolls");
    assert_eq!(outcome(&app), None, "the finish is the chemist's again");
}
