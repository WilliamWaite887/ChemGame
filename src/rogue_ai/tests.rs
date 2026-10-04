use super::*;

use bevy::ecs::system::RunSystemOnce;
use rand::SeedableRng;

use crate::arc::{ArcLifecycle, Mode};
use crate::body::Body;
use crate::crew::CrewMember;
use crate::hazards::HazardFelt;
use crate::player::Chemist;

fn script() -> AiScript {
    ron::from_str(include_str!("../../assets/data/station.ai.ron")).expect("station.ai.ron parses")
}

fn ai_campaign() -> Campaign {
    let mut campaign = Campaign::new(AntagId::Ai, Mode::Chemist, 1);
    campaign.sole_mut().lifecycle = ArcLifecycle::Module;
    campaign
}

fn map_spots() -> CrisisSpots {
    CrisisSpots::authored()
}

fn chem() -> crate::chem_data::ChemDb {
    crate::chem_data::ChemDb(
        chem_sim::ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .expect("chemistry data parses"),
    )
}

fn rogue_progress(campaign: &Campaign) -> AiProgress {
    AiProgress {
        campaign: Some(campaign.sole().id),
        phase: AiPhase::Rogue,
        sync_left: 600.0,
        ..default()
    }
}

fn facing(at: Transform) -> Vec3 {
    at.rotation * Vec3::Z
}

// ---------------------------------------------------------------------------
// Data and placement
// ---------------------------------------------------------------------------

#[test]
fn the_data_file_and_the_map_agree_and_every_fixture_reaches_the_core() {
    let script = script();
    let spots = map_spots();
    assert!(spots.get(CORE).is_some(), "missing {CORE}");
    for fixture in &script.fixtures {
        assert!(
            spots.get(&fixture.id).is_some(),
            "{} has no map spot",
            fixture.id
        );
        assert!(
            DeviceRole::of_spot(&fixture.id).is_some(),
            "{} has no role",
            fixture.id
        );
        // Walk up: every chain ends at the core, without a cycle.
        let mut at = fixture.id.as_str();
        for _ in 0..=script.fixtures.len() {
            if at == CORE {
                break;
            }
            at = script
                .parent(at)
                .unwrap_or_else(|| panic!("{at} lists no parent"));
        }
        assert_eq!(at, CORE, "{} never reaches the core", fixture.id);
    }
    for (id, _) in spots.with_prefix("ai.") {
        assert!(
            id == CORE || script.fixtures.iter().any(|fixture| fixture.id == id),
            "{id} is on the map but not in station.ai.ron"
        );
    }
    // One terminal, one vent and one camera per department, as authored.
    for department in [
        "medical",
        "security",
        "engineering",
        "cargo",
        "service",
        "botany",
    ] {
        for prefix in [TERMINALS, VENTS, CAMERAS] {
            assert!(
                spots.get(&format!("{prefix}{department}")).is_some(),
                "{department} is missing its {prefix}"
            );
        }
    }
}

#[test]
fn wall_units_hang_on_a_wall_and_face_open_floor() {
    let script = script();
    let spots = map_spots();
    let solids = crate::lab::tb_map::authored_solid_colliders();
    let inside = |point: Vec3| {
        solids.iter().any(|(center, half)| {
            (point.x - center.x).abs() <= half.x
                && (point.z - center.z).abs() <= half.z
                && (point.y - center.y).abs() <= half.y
        })
    };
    for fixture in &script.fixtures {
        let at = spots.get(&fixture.id).unwrap();
        let front = facing(at);
        let behind = at.translation - front * 0.15;
        let ahead = at.translation + front * 0.5;
        assert!(inside(behind), "{} has no wall behind it", fixture.id);
        assert!(!inside(ahead), "{} faces into a wall", fixture.id);
    }
}

#[test]
fn vent_lanes_keep_clear_of_doorways() {
    let script = script();
    let spots = map_spots();
    let doors: Vec<Vec3> = spots
        .with_prefix("door.")
        .into_iter()
        .map(|(_, at)| at.translation)
        .collect();
    assert!(!doors.is_empty(), "the map's doors are spots too");
    for fixture in script.fixtures.iter().filter(|fixture| {
        DeviceRole::of_spot(&fixture.id).and_then(|r| r.attack_kind(&fixture.id))
            == Some(AttackKind::Lane)
    }) {
        let at = spots.get(&fixture.id).unwrap();
        let source = attacks::emitter(at);
        let front = facing(at);
        let side = Vec3::new(-front.z, 0.0, front.x);
        for along in [0.5, 1.5, 2.5, 3.5] {
            for across in [-0.8, 0.0, 0.8] {
                let point = source + front * along + side * across;
                for door in &doors {
                    let flat = Vec2::new(point.x - door.x, point.z - door.z).length();
                    assert!(
                        flat >= 1.5,
                        "{}'s lane covers a doorway at {door}",
                        fixture.id
                    );
                }
            }
        }
    }
}

#[test]
fn the_core_heads_the_bridge_between_two_concourses() {
    let core = map_spots().get(CORE).unwrap().translation;
    // Map (-94, 3270): the head of the Bridge, behind the command dais.
    assert!(
        (core.x - -81.75).abs() < 0.01 && (core.z - 2.35).abs() < 0.01,
        "{core}"
    );
    // Its two faces point along the concourses either side of its strip.
    let at = map_spots().get(CORE).unwrap();
    assert!(
        facing(at).z.abs() > 0.99,
        "core should face across the strip"
    );
}

// ---------------------------------------------------------------------------
// The tree
// ---------------------------------------------------------------------------

#[test]
fn spread_follows_the_tree_and_never_skips_a_parent() {
    let script = script();
    let spots = map_spots();
    let mut progress = rogue_progress(&ai_campaign());
    let mut rng = rand::rngs::StdRng::seed_from_u64(3);
    network::seize(&mut progress, &spots, &script, script.max_seized, &mut rng);
    assert_eq!(progress.fixtures.len(), script.max_seized);
    for (index, fixture) in progress.fixtures.iter().enumerate() {
        let parent = script.parent(&fixture.spot).unwrap();
        assert!(
            parent == CORE || progress.fixtures[..index].iter().any(|f| f.spot == parent),
            "{} seized before its parent {parent}",
            fixture.spot
        );
    }
    assert_eq!(progress.turned_with as usize, script.max_seized);
}

#[test]
fn isolating_a_hub_takes_its_whole_branch_offline() {
    let script = script();
    let mut progress = rogue_progress(&ai_campaign());
    for spot in [
        AIR_HUB,
        "ai.vent.medical",
        "ai.vent.cargo",
        "ai.terminal.bridge",
    ] {
        progress.fixtures.push(RogueFixture::seized(spot, 0));
    }
    assert!(network::isolate(&mut progress, &script, AIR_HUB));
    assert!(!progress.live(AIR_HUB));
    assert!(!progress.live("ai.vent.medical") && !progress.live("ai.vent.cargo"));
    assert!(progress.fixture("ai.vent.medical").unwrap().orphaned);
    assert!(
        progress.live("ai.terminal.bridge"),
        "other branches are untouched"
    );
    let eligible = network::eligible(&progress, &script);
    assert!(
        !eligible.iter().any(|id| id.starts_with("ai.vent.")
            && *id != "ai.vent.bridge_mid"
            && *id != "ai.vent.bridge_east"),
        "nothing below a cut hub can be seized: {eligible:?}"
    );
    assert!(
        !network::isolate(&mut progress, &script, AIR_HUB),
        "a pulled handle stays pulled"
    );
}

#[test]
fn spread_leans_towards_where_a_chemist_cut_something() {
    let script = script();
    let spots = map_spots();
    let mut progress = rogue_progress(&ai_campaign());
    for spot in ["ai.terminal.bridge", AIR_HUB, CAMERA_HUB] {
        progress.fixtures.push(RogueFixture::seized(spot, 0));
    }
    // Isolated beside the lab terminal: the next pick is near it.
    progress.pull = Some(spots.get(LAB_TERMINAL).unwrap().translation.to_array());
    let mut rng = rand::rngs::StdRng::seed_from_u64(9);
    network::seize(&mut progress, &spots, &script, 4, &mut rng);
    let picked = &progress.fixtures[3].spot;
    let pull = Vec3::from_array(progress.pull.unwrap());
    let distance = spots.get(picked).unwrap().translation.distance(pull);
    assert!(distance < 12.0, "{picked} is {distance:.1} m from the pull");
}

#[test]
fn spread_counts_on_from_the_turn_and_faster_with_two_chemists() {
    let script = script();
    let mut progress = rogue_progress(&ai_campaign());
    progress.turned_with = 3;
    progress.sync_left = script.sync_seconds;
    assert_eq!(network::wanted(&progress, &script, 1), 3);
    progress.sync_left = script.sync_seconds - script.spread_seconds * 2.0;
    let solo = network::wanted(&progress, &script, 1);
    let pair = network::wanted(&progress, &script, 2);
    assert_eq!(solo, 5);
    assert!(pair >= solo);
    progress.sync_left = 0.0;
    let all = (3 + (script.sync_seconds / script.spread_seconds) as usize).min(script.max_seized);
    assert_eq!(network::wanted(&progress, &script, 1), all);
    progress.turned_with = script.max_seized as u32;
    assert_eq!(
        network::wanted(&progress, &script, 1),
        script.max_seized,
        "capped"
    );
}

#[test]
fn trust_sets_how_long_it_drifts_and_how_hard_it_turns() {
    let script = script();
    let low = AiStation {
        trust: 0.0,
        ..default()
    };
    let high = AiStation {
        trust: 1.0,
        ..default()
    };
    assert!(script.drift_at(&high) > script.drift_at(&low));
    assert!(script.initial_at(0.0, 0) > script.initial_at(1.0, 0));
    assert_eq!(
        script.initial_at(1.0, 2),
        script.initial_at(1.0, 0) + 2,
        "fed requests add fixtures"
    );
    let relapse = AiStation {
        ending: Some(AiEnding::Restored),
        ..high.clone()
    };
    assert!(script.drift_at(&relapse) < script.drift_at(&high));
}

// ---------------------------------------------------------------------------
// Attacks
// ---------------------------------------------------------------------------

/// A seized fixture at the origin facing +Z, optionally a camera beside it,
/// and a chemist at `at`, run for a frame.
fn attack_app(spot: &str, camera: bool, at: Vec3) -> App {
    let campaign = ai_campaign();
    let mut spots = CrisisSpots::default();
    spots.insert(CORE, Transform::from_xyz(-20.0, 1.0, 0.0));
    spots.insert(spot, Transform::from_xyz(0.0, 0.5, 0.0));
    let mut progress = rogue_progress(&campaign);
    progress.fixtures.push(RogueFixture {
        attack: AttackPhase::Cooldown { left: 0.0 },
        ..RogueFixture::seized(spot, 0)
    });
    if camera {
        spots.insert("ai.camera.test", Transform::from_xyz(1.0, 2.5, 0.0));
        progress
            .fixtures
            .push(RogueFixture::seized("ai.camera.test", 0));
    }
    let mut app = App::new();
    app.insert_resource(campaign)
        .insert_resource(spots)
        .insert_resource(progress)
        .init_resource::<Time>()
        .init_resource::<RadioLog>()
        .add_message::<ToClients<HazardFelt>>()
        .add_systems(Update, attacks::attacks);
    app.world_mut().spawn((
        Chemist {
            client: ClientId::Server,
        },
        Body::default(),
        Transform::from_translation(at),
    ));
    app.update();
    app
}

fn warned(app: &App) -> bool {
    matches!(
        app.world().resource::<AiProgress>().fixtures[0].attack,
        AttackPhase::Warning { .. }
    )
}

#[test]
fn a_vent_only_fires_on_a_chemist_its_network_can_see() {
    // In the lane, but beyond the vent's own sensor.
    let lane = Vec3::new(0.0, 0.5, 3.6);
    assert!(
        !warned(&attack_app("ai.vent.test", false, lane)),
        "blind without a camera"
    );
    assert!(
        warned(&attack_app("ai.vent.test", true, lane)),
        "a live camera sees them"
    );
    // Right beside it, its own sensor is enough.
    assert!(warned(&attack_app(
        "ai.vent.test",
        false,
        Vec3::new(0.0, 0.5, 1.5)
    )));
    // Out of the lane, nothing, seen or not.
    assert!(!warned(&attack_app(
        "ai.vent.test",
        true,
        Vec3::new(2.5, 0.5, 2.0)
    )));
}

#[test]
fn the_lab_terminal_never_attacks() {
    assert!(warned(&attack_app(
        "ai.terminal.medical",
        false,
        Vec3::new(0.0, 0.5, 1.5)
    )));
    assert!(!warned(&attack_app(
        LAB_TERMINAL,
        true,
        Vec3::new(0.0, 0.5, 1.5)
    )));
}

#[test]
fn a_ceasefire_or_an_emp_keeps_a_fixture_quiet() {
    let campaign = ai_campaign();
    let mut app = attack_app("ai.terminal.medical", true, Vec3::new(0.0, 0.5, 1.5));
    let mut progress = rogue_progress(&campaign);
    progress.fixtures.push(RogueFixture {
        attack: AttackPhase::Cooldown { left: 0.0 },
        ..RogueFixture::seized("ai.terminal.medical", 0)
    });
    progress.ceasefires.push(Ceasefire {
        department: crate::orders::Department::Medical,
        left: 60.0,
    });
    app.insert_resource(progress);
    app.update();
    assert!(!warned(&app), "spared by a kept bargain");
    let mut progress = rogue_progress(&campaign);
    progress.fixtures.push(RogueFixture {
        attack: AttackPhase::Cooldown { left: 0.0 },
        silenced: 5.0,
        ..RogueFixture::seized("ai.terminal.medical", 0)
    });
    app.insert_resource(progress);
    app.update();
    assert!(!warned(&app), "silenced by a pulse");
}

#[test]
fn attacks_only_hit_the_committed_footprint_or_lane() {
    let emitter = Vec3::ZERO;
    let locked = Vec3::new(0.0, 0.0, 2.0);
    assert!(attacks::attack_hits(
        AttackKind::Floor,
        emitter,
        locked,
        Vec3::new(0.5, 0.0, 2.2)
    ));
    assert!(!attacks::attack_hits(
        AttackKind::Floor,
        emitter,
        locked,
        Vec3::new(1.2, 0.0, 2.0)
    ));
    assert!(attacks::attack_hits(
        AttackKind::Lane,
        emitter,
        locked,
        Vec3::new(0.5, 0.0, 2.2)
    ));
    assert!(!attacks::attack_hits(
        AttackKind::Lane,
        emitter,
        locked,
        Vec3::new(1.0, 0.0, 2.2)
    ));
    assert!(!attacks::attack_hits(
        AttackKind::Lane,
        emitter,
        locked,
        Vec3::new(0.0, 0.0, -1.0)
    ));
    assert!(!attacks::attack_hits(
        AttackKind::Lane,
        emitter,
        locked,
        Vec3::new(0.0, 2.0, 2.0)
    ));
    let wall = (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.5, 1.0, 0.1));
    assert!(!attacks::attack_exposes(
        AttackKind::Lane,
        emitter,
        locked,
        locked,
        [wall].into_iter()
    ));
    assert!(attacks::attack_exposes(
        AttackKind::Lane,
        emitter,
        locked,
        locked,
        std::iter::empty()
    ));
}

// ---------------------------------------------------------------------------
// Chemistry hooks
// ---------------------------------------------------------------------------

#[test]
fn an_emp_mix_only_fires_once_it_meets_the_coolant_loop() {
    let db = chem();
    let script = script();
    let mut dose = chem_sim::Solution::new(chem_sim::Units::whole(100));
    let _ = dose.add(db.reagent("uranium"), chem_sim::Units::whole(10));
    let _ = dose.add(db.reagent("aluminium"), chem_sim::Units::whole(10));
    let emp = |report: &chem_sim::ResolveReport| {
        report
            .effects
            .iter()
            .any(|effect| matches!(effect, chem_sim::ReactionEffect::Emp(_)))
    };
    let mut in_the_beaker = dose.clone();
    assert!(
        !emp(&chem_sim::resolve(&mut in_the_beaker, &db.reactions)),
        "safe to carry"
    );
    let mut inside = dose.clone();
    let _ = inside.add(
        db.reagent(&script.intake.loop_reagent),
        chem_sim::Units::whole(script.intake.loop_units as i32),
    );
    assert!(
        emp(&chem_sim::resolve(&mut inside, &db.reactions)),
        "fires inside the core"
    );
}

#[test]
fn a_wrong_advisory_contradicts_the_right_one() {
    let db = chem();
    let script = script();
    let recipe = db
        .reactions
        .iter()
        .find(|reaction| reaction.min_temp.is_some() && !reaction.reactants.is_empty())
        .expect("a heated recipe exists")
        .id;
    let mut rng = rand::rngs::StdRng::seed_from_u64(1);
    let right = console::advisory_text(&db, &script.lines, recipe, false, &mut rng);
    for _ in 0..8 {
        let wrong = console::advisory_text(&db, &script.lines, recipe, true, &mut rng);
        assert_ne!(right, wrong);
    }
    assert!(right.contains("above"), "{right}");
}

#[test]
fn the_ai_waits_until_its_purge_is_winnable() {
    let db = chem();
    let mut knowledge = crate::knowledge::Knowledge::new(&db);
    assert!(
        !counters_makeable(&knowledge, &db),
        "a fresh career cannot make an EMP"
    );
    knowledge.unlock_all(&db);
    assert!(counters_makeable(&knowledge, &db));
    let mut roster = vec![AntagId::Spy, AntagId::Ai];
    crate::arc::gate_ai(&mut roster, Some(&AiReady(false)));
    assert_eq!(roster, vec![AntagId::Spy]);
    let mut roster = vec![AntagId::Spy, AntagId::Ai];
    crate::arc::gate_ai(&mut roster, Some(&AiReady(true)));
    assert_eq!(roster.len(), 2);
}

#[test]
fn an_advisory_hint_never_reveals_more_than_the_book_holds() {
    let db = chem();
    let mut knowledge = crate::knowledge::Knowledge::new(&db);
    let reaction = knowledge.frontier(&db)[0];
    let before = knowledge.visible_hints(&db, reaction).len();
    while knowledge.grant_hint(&db, reaction) {}
    let after = knowledge.visible_hints(&db, reaction).len();
    assert!(after >= before);
    assert_eq!(after, db.reactions.get(reaction).hints.len());
    assert!(!knowledge.is_known(reaction), "a hint is not the recipe");
}

// ---------------------------------------------------------------------------
// Phases, purge and endings
// ---------------------------------------------------------------------------

fn phase_app(progress: AiProgress) -> App {
    let mut app = App::new();
    app.insert_resource(ai_campaign())
        .insert_resource(map_spots())
        .insert_resource(crate::threat::Authored(script()))
        .insert_resource(progress)
        .init_resource::<AiStation>()
        .init_resource::<Time>()
        .init_resource::<RadioLog>();
    app
}

#[test]
fn drift_turns_silently_and_seizes_its_opening_fixtures() {
    let campaign = ai_campaign();
    let mut app = phase_app(AiProgress {
        campaign: Some(campaign.sole().id),
        phase: AiPhase::Drift,
        drift_left: 0.0,
        sync_left: 600.0,
        fed: 1,
        ..default()
    });
    app.add_systems(Update, advance);
    app.update();
    let progress = app.world().resource::<AiProgress>();
    assert_eq!(progress.phase, AiPhase::Rogue);
    assert_eq!(progress.fixtures.len(), script().initial_at(0.5, 1));
    assert!(
        app.world().resource::<RadioLog>().entries.is_empty(),
        "the turn is not announced"
    );
}

#[test]
fn nobody_reports_the_ai_until_crew_can_see_it() {
    let campaign = ai_campaign();
    let mut app = phase_app(rogue_progress(&campaign));
    app.add_systems(Update, witness::report);
    app.update();
    assert!(app.world().resource::<RadioLog>().entries.is_empty());
    assert!(!app.world().resource::<AiProgress>().discovered);
    let core = map_spots().get(CORE).unwrap().translation;
    app.world_mut().spawn((
        CrewMember {
            name: "Officer Vale".into(),
            role: "Bridge".into(),
        },
        Transform::from_translation(core + Vec3::new(0.0, 0.0, 2.5)),
        Body::default(),
    ));
    // Sightings are checked twice a second.
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_millis(600));
    app.update();
    let progress = app.world().resource::<AiProgress>();
    assert!(progress.discovered);
    let line = &app
        .world()
        .resource::<RadioLog>()
        .entries
        .back()
        .unwrap()
        .text;
    assert!(line.contains("Bridge"), "{line}");
}

#[test]
fn the_purge_pauses_when_the_holder_walks_off_and_each_stage_brings_a_countermeasure() {
    let campaign = ai_campaign();
    let mut progress = rogue_progress(&campaign);
    progress.phase = AiPhase::Purge;
    progress.access = Access::Forced;
    let mut app = phase_app(progress);
    app.add_message::<ToClients<AiConsoleOpened>>()
        .add_message::<ToClients<HazardFelt>>()
        .add_systems(Update, purge::tick);
    let core = map_spots().get(CORE).unwrap().translation;
    let chemist = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Body::default(),
            Transform::from_translation(core + Vec3::new(0.0, 0.0, 1.6)),
        ))
        .id();
    app.world_mut().resource_mut::<AiProgress>().purge.holder = Some(chemist);
    let step = |app: &mut App, frames: usize| {
        for _ in 0..frames {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(250));
            app.update();
        }
    };
    step(&mut app, 20);
    let held = app.world().resource::<AiProgress>().purge.hold;
    assert!(held > 3.0, "holding at the console: {held}");
    // Walk away: the hold pauses, it does not reset.
    app.world_mut()
        .get_mut::<Transform>(chemist)
        .unwrap()
        .translation = core + Vec3::new(0.0, 0.0, 8.0);
    step(&mut app, 8);
    let progress = app.world().resource::<AiProgress>();
    assert!(progress.purge.holder.is_none());
    assert!((progress.purge.hold - held).abs() < 0.3, "paused at {held}");
    // Back, and holding to the end of the stage: the core overheats.
    app.world_mut()
        .get_mut::<Transform>(chemist)
        .unwrap()
        .translation = core + Vec3::new(0.0, 0.0, 1.6);
    app.world_mut().resource_mut::<AiProgress>().purge.holder = Some(chemist);
    step(&mut app, 40);
    let progress = app.world().resource::<AiProgress>();
    assert_eq!(progress.purge.stage, 1);
    assert_eq!(progress.damage, 1);
    assert!(matches!(
        progress.purge.counter,
        Countermeasure::Thermal { .. }
    ));
    let stalled = progress.purge.hold;
    step(&mut app, 8);
    assert_eq!(
        app.world().resource::<AiProgress>().purge.hold,
        stalled,
        "stalled until cooled"
    );
}

#[test]
fn wipe_resets_trust_and_restore_keeps_it() {
    let script = script();
    let mut station = AiStation {
        trust: 0.9,
        ..default()
    };
    station.after_purge(&script, AiEnding::Restored);
    assert!(station.trust >= 0.9);
    station.after_purge(&script, AiEnding::Wiped);
    assert_eq!(station.trust, script.trust.wiped_to);
    assert!(
        station.relearn_left > 0.0,
        "advisories rebuild after a wipe"
    );
    station.after_loss(&script);
    assert_eq!(station.trust, script.trust.lost_to);
    assert_eq!(station.ending, Some(AiEnding::Lost));
}

#[test]
fn a_seized_department_terminal_slows_its_department_until_spared() {
    let campaign = ai_campaign();
    let mut progress = rogue_progress(&campaign);
    progress
        .fixtures
        .push(RogueFixture::seized("ai.terminal.cargo", 0));
    let mut app = App::new();
    app.insert_resource(campaign)
        .insert_resource(progress)
        .init_resource::<crate::utility_ai::DepartmentSupplies>()
        .add_systems(Update, network::interference);
    app.update();
    let cargo = crate::orders::Department::Cargo;
    let supplies = app
        .world()
        .resource::<crate::utility_ai::DepartmentSupplies>();
    assert_eq!(supplies.interference(cargo), 1.0);
    assert!(supplies.pace_scale(cargo) > 1.0);
    app.world_mut()
        .resource_mut::<AiProgress>()
        .ceasefires
        .push(Ceasefire {
            department: cargo,
            left: 30.0,
        });
    app.update();
    assert_eq!(
        app.world()
            .resource::<crate::utility_ai::DepartmentSupplies>()
            .interference(cargo),
        0.0
    );
}

// ---------------------------------------------------------------------------
// The world projection
// ---------------------------------------------------------------------------

#[test]
fn the_station_has_its_fixtures_whether_or_not_the_ai_is_running() {
    let script = script();
    let mut app = App::new();
    app.insert_resource(Campaign::new(AntagId::Cult, Mode::Chemist, 0))
        .insert_resource(map_spots())
        .insert_resource(crate::threat::Authored(script.clone()))
        .init_resource::<AiProgress>()
        .add_systems(Update, sync_world);
    app.update();
    let world = app.world_mut();
    let devices: Vec<AiDevice> = world.query::<&AiDevice>().iter(world).cloned().collect();
    assert_eq!(devices.len(), 1 + script.fixtures.len());
    assert!(devices
        .iter()
        .all(|device| !device.rogue && !device.isolated && !device.glitch));
}

#[test]
fn fixtures_mirror_seizure_charging_isolation_and_drift() {
    let campaign = ai_campaign();
    let mut progress = rogue_progress(&campaign);
    progress.fixtures = vec![
        RogueFixture {
            isolated: true,
            ..RogueFixture::seized("ai.vent.engineering", 0)
        },
        RogueFixture {
            attack: AttackPhase::Warning {
                left: 1.0,
                target: [0.0; 3],
            },
            ..RogueFixture::seized("ai.terminal.cargo", 0)
        },
        RogueFixture {
            orphaned: true,
            ..RogueFixture::seized("ai.vent.cargo", 0)
        },
    ];
    let mut app = phase_app(progress);
    app.add_systems(Update, sync_world);
    app.update();
    let world = app.world_mut();
    let devices: Vec<AiDevice> = world.query::<&AiDevice>().iter(world).cloned().collect();
    let device = |spot: &str| devices.iter().find(|d| d.spot == spot).unwrap().clone();
    assert!(device("ai.vent.engineering").isolated && !device("ai.vent.engineering").rogue);
    assert!(device("ai.terminal.cargo").rogue && device("ai.terminal.cargo").charging);
    assert!(device("ai.vent.cargo").offline && !device("ai.vent.cargo").rogue);
    assert!(device(CORE).rogue);
    // Drifting, the consoles blink and nothing is seized.
    app.world_mut().resource_mut::<AiProgress>().phase = AiPhase::Drift;
    app.world_mut()
        .resource_mut::<AiProgress>()
        .fixtures
        .clear();
    app.update();
    let world = app.world_mut();
    let devices: Vec<AiDevice> = world.query::<&AiDevice>().iter(world).cloned().collect();
    assert!(devices
        .iter()
        .filter(|d| d.role == DeviceRole::Terminal)
        .all(|d| d.glitch && !d.rogue));
}

#[test]
fn isolation_handle_moves_through_live_ready_and_pulled_states() {
    let mut device = AiDevice {
        rogue: true,
        ..AiDevice::idle(CORE, DeviceRole::Core)
    };
    let live = handle_transform(&device).translation.y;
    let closed_cover = cover_transform(&device, 1).translation.y;
    device.exposed = true;
    assert!(cover_transform(&device, 1).translation.y < closed_cover);
    device.broken = true;
    let ready = handle_transform(&device).translation.y;
    device.isolated = true;
    let pulled = handle_transform(&device).translation.y;
    assert!(live > ready && ready > pulled);
    let vent = AiDevice::idle("ai.vent.test", DeviceRole::Vent);
    assert!(
        handle_transform(&vent).translation.y
            > handle_transform(&AiDevice {
                isolated: true,
                ..vent.clone()
            })
            .translation
            .y
    );
}

// ---------------------------------------------------------------------------
// Saves
// ---------------------------------------------------------------------------

#[test]
fn save_round_trip_keeps_the_arc_and_the_station() {
    let mut state = rogue_progress(&ai_campaign());
    state.fixtures.push(RogueFixture {
        orphaned: true,
        attack: AttackPhase::Recovery { left: 3.0 },
        ..RogueFixture::seized("ai.vent.medical", 0)
    });
    state.access = Access::Authorized;
    state.purge.stage = 2;
    state.purge.counter = Countermeasure::Shield;
    state.bargain = Some(Bargain {
        reagent: "silicon".into(),
        units: 25.0,
        department: crate::orders::Department::Cargo,
        honest: true,
        left: 100.0,
    });
    let saved: AiProgress = ron::from_str(&ron::to_string(&state).unwrap()).unwrap();
    assert_eq!(saved, state);
    let station = AiStation {
        trust: 0.3,
        ending: Some(AiEnding::Wiped),
        relearn_left: 50.0,
        ..default()
    };
    let saved: AiStation = ron::from_str(&ron::to_string(&station).unwrap()).unwrap();
    assert_eq!(saved, station);
}

#[test]
fn saves_from_earlier_ai_prototypes_still_load() {
    let relays = "(campaign: Some((3)), relays: (false, true), disruption_left: 0.0, damage: 1, \
                  isolated: false, sync_left: 300.0, warned: true, chemical_attempts: 1, \
                  effective_doses: 1, melee_attempts: 1, effective_hits: 1, \
                  attacks: (Cooldown(left: 1.0), Recovery(left: 2.0)))";
    let loaded: AiProgress = ron::from_str(relays).unwrap();
    assert_eq!(loaded.damage, 1);
    assert!(loaded.fixtures.is_empty());
    let spread = "(campaign: Some((4)), fixtures: [(spot: \"ai.vent.cargo\", isolated: false, \
                  attack: Cooldown(left: 2.0))], disruption_left: 0.0, damage: 0, isolated: false, \
                  sync_left: 200.0, warned: true, notice_stage: 1, chemical_attempts: 0, \
                  effective_doses: 0, melee_attempts: 0, effective_hits: 0)";
    let loaded: AiProgress = ron::from_str(spread).unwrap();
    assert_eq!(loaded.fixtures.len(), 1);
    assert!(!loaded.fixtures[0].orphaned);
    assert_eq!(loaded.phase, AiPhase::Drift);
}

#[test]
fn a_console_answers_status_in_every_department() {
    // The readout always lists all seven departments and the coolant loop,
    // which is the intake's only hint.
    let mut app = phase_app(AiProgress::default());
    let text = app
        .world_mut()
        .run_system_once(|world: console::ConsoleWorld| {
            let mut rng = rand::rngs::StdRng::seed_from_u64(2);
            console::status(&world, 0.0, &mut rng)
        })
        .unwrap();
    for department in crate::orders::Department::ALL {
        assert!(text.contains(&format!("{department:?}")), "{text}");
    }
    assert!(text.contains("iron"), "{text}");
}

#[test]
fn every_scheduled_system_has_disjoint_access() {
    // B0001 only fires when a system is first initialized, so a conflicting
    // pair of queries passes build, clippy and every test that never runs that
    // system. Initialize every one this module schedules.
    let mut world = World::new();
    let mut schedule = bevy::ecs::schedule::Schedule::default();
    schedule.add_systems((
        initialize,
        console::open,
        console::act,
        purge::intake,
        purge::pulses,
        receive_strikes,
        station::tick,
        advance,
        purge::request_authorization,
        purge::bank_authorization,
        purge::tick,
        attacks::attacks,
        witness::report,
        network::interference,
        sync_world,
        attacks::sync_warnings,
        witness::lead,
    ));
    schedule.add_systems((
        track_readiness,
        presentation::dress_devices,
        presentation::refresh_devices,
        presentation::dress_warnings,
    ));
    schedule.initialize(&mut world).expect("schedule builds");
}

#[test]
fn a_chemist_can_walk_right_up_to_the_core_on_either_side() {
    let areas = crate::lab::tb_map::authored_walkable_areas();
    let at = map_spots().get(CORE).unwrap();
    let solid = presentation::core_solid(&at);
    let face = at.rotation * Vec3::Z;
    for side in [-1.0_f32, 1.0] {
        // A body touching the box: half its depth, plus a player's radius.
        let standing = at.translation + face * side * (solid.half_extents.z + 0.4);
        let floor = Vec3::new(standing.x, 0.0, standing.z) + Vec3::Y * crate::player::EYE_HEIGHT;
        let held = areas.contain_on_surface(floor, 0.35, crate::player::EYE_HEIGHT);
        let moved = Vec2::new(held.x - floor.x, held.z - floor.z).length();
        assert!(
            moved < 0.05,
            "the floor beside the core pushes a chemist {moved:.2} m away"
        );
    }
}

#[test]
fn the_cores_own_box_does_not_stop_anyone_reaching_it() {
    let mut app = App::new();
    let at = map_spots().get(CORE).unwrap();
    let core = app
        .world_mut()
        .spawn((presentation::core_solid(&at), at))
        .id();
    let beside = at.translation + at.rotation * Vec3::Z * 0.8;
    app.world_mut().spawn((
        Chemist {
            client: ClientId::Server,
        },
        Body::default(),
        Transform::from_translation(beside),
    ));
    let reached = app
        .world_mut()
        .run_system_once(
            move |chemists: Query<(Entity, &Chemist)>,
                  actors: Query<(&Transform, &Body)>,
                  solids: Query<(Entity, &Transform, &crate::lab::Solid)>| {
                let target = at.translation;
                let own = console::valid_action(
                    ClientId::Server,
                    core,
                    target,
                    &chemists,
                    &actors,
                    &solids,
                    2.6,
                );
                let other = console::valid_action(
                    ClientId::Server,
                    Entity::PLACEHOLDER,
                    target,
                    &chemists,
                    &actors,
                    &solids,
                    2.6,
                );
                (own.is_some(), other.is_some())
            },
        )
        .unwrap();
    assert_eq!(
        reached,
        (true, false),
        "its own box is skipped, anyone else's is not"
    );
}

#[test]
fn each_terminal_offers_its_own_readout_and_only_the_lab_gives_advisories() {
    let mut app = phase_app(AiProgress::default());
    let menus = app
        .world_mut()
        .run_system_once(|world: console::ConsoleWorld, station: Res<AiStation>| {
            let progress = AiProgress::default();
            [
                LAB_TERMINAL,
                "ai.terminal.medical",
                "ai.terminal.bridge",
                CORE,
            ]
            .into_iter()
            .map(|spot| {
                let device = AiDevice::idle(spot, DeviceRole::of_spot(spot).unwrap());
                console::view(
                    &world,
                    &progress,
                    &station,
                    Entity::PLACEHOLDER,
                    &device,
                    None,
                )
                .actions
                .into_iter()
                .map(|(choice, _)| choice)
                .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
        })
        .unwrap();
    use AiConsoleChoice::*;
    assert_eq!(menus[0], vec![Status, Advisory], "lab");
    assert_eq!(menus[1], vec![Status, Department], "medical");
    assert_eq!(menus[2], vec![Status, Department], "bridge");
    assert_eq!(menus[3], vec![Status], "core");
}

#[test]
fn training_terminal_uses_real_interaction_and_only_normal_services() {
    let mut app = phase_app(rogue_progress(&ai_campaign()));
    app.insert_resource(crate::session::SessionKind::Training)
        .insert_resource(chem())
        .add_message::<FromClient<crate::interaction::InteractRequested>>()
        .add_message::<FromClient<AiConsoleAction>>()
        .add_message::<ToClients<AiConsoleOpened>>()
        .add_systems(
            Update,
            (training_terminal, console::open, console::act).chain(),
        );
    let at = map_spots().get(LAB_TERMINAL).unwrap();
    let client = ClientId::Client(app.world_mut().spawn_empty().id());
    let player = app
        .world_mut()
        .spawn((
            Chemist { client },
            Body::default(),
            Transform::from_translation(at.translation + at.rotation * Vec3::Z),
        ))
        .id();
    app.update();
    let target = app
        .world_mut()
        .query::<(Entity, &AiDevice)>()
        .single(app.world())
        .unwrap()
        .0;
    // Standing out of reach cannot open it.
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation += Vec3::X * 20.0;
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: crate::interaction::InteractRequested { target },
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<Messages<ToClients<AiConsoleOpened>>>()
            .len(),
        0
    );
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = at.translation + at.rotation * Vec3::Z;
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: crate::interaction::InteractRequested { target },
    });
    app.update();
    let opened = app
        .world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleOpened>>>()
        .drain()
        .last()
        .unwrap()
        .message;
    assert_eq!(opened.target, target);
    assert_eq!(
        opened
            .actions
            .iter()
            .map(|(choice, _)| *choice)
            .collect::<Vec<_>>(),
        vec![AiConsoleChoice::Status, AiConsoleChoice::Advisory]
    );
    assert!(opened.text.contains("Training connection"));
    for choice in [AiConsoleChoice::Status, AiConsoleChoice::Advisory] {
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: AiConsoleAction { target, choice },
        });
        app.update();
        let reply = app
            .world_mut()
            .resource_mut::<Messages<ToClients<AiConsoleOpened>>>()
            .drain()
            .last()
            .unwrap()
            .message;
        assert!(reply.text.contains(if choice == AiConsoleChoice::Advisory {
            "Practice advisory:"
        } else {
            "Medical"
        }));
        for spoiler in ["WIPE", "RESTORE", "purge", "seized", "retaliation"] {
            assert!(!reply.text.contains(spoiler));
        }
    }
    assert_eq!(app.world().resource::<AiStation>().hint_in, 0.0);
    assert_eq!(app.world().resource::<AiProgress>().consoles_opened, 0);
    app.update();
    assert_eq!(
        app.world_mut()
            .query::<&AiDevice>()
            .iter(app.world())
            .count(),
        1
    );
}
