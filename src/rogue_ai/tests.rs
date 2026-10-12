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
    network::seize(
        &mut progress,
        &spots,
        &script,
        &[],
        script.max_seized,
        &mut rng,
    );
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
    let eligible = network::eligible(&progress, &script, &[]);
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
    network::seize(&mut progress, &spots, &script, &[], 4, &mut rng);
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
        .init_resource::<console::Sessions>()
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
    let target = app
        .world_mut()
        .spawn(AiDevice::idle(CORE, DeviceRole::Core))
        .id();
    app.world_mut()
        .resource_mut::<console::Sessions>()
        .begin(ClientId::Server, chemist, target);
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
    assert_eq!(loaded.drift_total, 0.0);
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
        console::close,
        console::refresh,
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
        presentation::dress_ducts,
        presentation::refresh_ducts,
    ));
    schedule.add_systems((
        ducts::toggle,
        ducts::sync,
        ducts::inject,
        ducts::flow,
        ducts::report,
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
    assert_eq!(
        menus[0],
        vec![Status, Advisory, Role, Request, History],
        "lab"
    );
    assert_eq!(
        menus[1],
        vec![Status, Department, Role, Request, History],
        "medical"
    );
    assert_eq!(
        menus[2],
        vec![Status, Department, Role, Request, History],
        "bridge"
    );
    assert_eq!(menus[3], vec![Status, Role, Request, History], "core");
}

#[test]
fn training_terminal_uses_real_interaction_and_only_normal_services() {
    let mut app = phase_app(rogue_progress(&ai_campaign()));
    app.insert_resource(crate::session::SessionKind::Training)
        .insert_resource(chem())
        .add_message::<FromClient<crate::interaction::InteractRequested>>()
        .add_message::<FromClient<AiConsoleAction>>()
        .add_message::<ToClients<AiConsoleOpened>>()
        .add_message::<ToClients<AiConsoleUpdated>>()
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
            message: AiConsoleAction {
                target,
                choice,
                session: opened.session,
            },
        });
        app.update();
        let reply = app
            .world_mut()
            .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
            .drain()
            .last()
            .unwrap()
            .message
            .0;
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

// Character, authority sessions and production action paths.
fn console_app(progress: AiProgress) -> (App, Entity, Entity) {
    let mut app = phase_app(progress);
    let db = chem();
    app.insert_resource(crate::knowledge::Knowledge::new(&db))
        .insert_resource(db)
        .add_message::<FromClient<crate::interaction::InteractRequested>>()
        .add_message::<FromClient<AiConsoleAction>>()
        .add_message::<FromClient<AiConsoleClosed>>()
        .add_message::<ToClients<AiConsoleOpened>>()
        .add_message::<ToClients<AiConsoleUpdated>>()
        .add_message::<ToClients<HazardFelt>>()
        .add_systems(
            Update,
            (
                console::close,
                console::open,
                console::act,
                purge::tick,
                console::refresh,
            )
                .chain(),
        );
    let at = map_spots().get(CORE).unwrap();
    let target = app
        .world_mut()
        .spawn((AiDevice::idle(CORE, DeviceRole::Core), at))
        .id();
    let player = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Body::default(),
            Transform::from_translation(at.translation + Vec3::Z * 1.6),
        ))
        .id();
    (app, target, player)
}

fn open_session(app: &mut App, target: Entity, client: ClientId) -> u64 {
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: crate::interaction::InteractRequested { target },
    });
    app.update();
    app.world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleOpened>>>()
        .drain()
        .last()
        .unwrap()
        .message
        .session
}

fn console_action(
    app: &mut App,
    target: Entity,
    client: ClientId,
    session: u64,
    choice: AiConsoleChoice,
) -> Option<AiConsoleOpened> {
    app.world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
        .clear();
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: AiConsoleAction {
            target,
            choice,
            session,
        },
    });
    app.update();
    app.world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
        .drain()
        .last()
        .map(|reply| reply.message.0)
}

#[test]
fn terminal_audio_requires_a_valid_reachable_session_and_does_not_replay_on_refresh() {
    use crate::audio::{EmitWorldSfx, Sfx};
    let (mut app, target, player) = console_app(AiProgress::default());
    app.add_message::<EmitWorldSfx>();
    let position = app.world().get::<Transform>(target).unwrap().translation;
    let session = open_session(&mut app, target, ClientId::Server);
    assert!(app.world().resource::<Messages<EmitWorldSfx>>().is_empty());
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Role,
    )
    .unwrap();
    let sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<EmitWorldSfx>>()
        .drain()
        .collect();
    assert_eq!(sounds, [EmitWorldSfx::new(Sfx::TerminalPrompt, position)]);
    app.update();
    assert!(app.world().resource::<Messages<EmitWorldSfx>>().is_empty());
    assert!(console_action(
        &mut app,
        target,
        ClientId::Server,
        session + 1,
        AiConsoleChoice::Role
    )
    .is_none());
    assert!(app.world().resource::<Messages<EmitWorldSfx>>().is_empty());
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation += Vec3::X * 10.0;
    assert!(console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Role
    )
    .is_none());
    assert!(app.world().resource::<Messages<EmitWorldSfx>>().is_empty());
}

#[test]
fn terminal_purge_audio_distinguishes_denial_processing_and_success() {
    use crate::audio::{EmitWorldSfx, Sfx};
    let (mut app, target, _) = console_app(AiProgress {
        campaign: Some(ai_campaign().sole().id),
        phase: AiPhase::Rogue,
        ..default()
    });
    app.add_message::<EmitWorldSfx>();
    let session = open_session(&mut app, target, ClientId::Server);
    let take = |app: &mut App| -> Vec<Sfx> {
        app.world_mut()
            .resource_mut::<Messages<EmitWorldSfx>>()
            .drain()
            .map(|cue| cue.sound)
            .collect()
    };
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::BeginPurge,
    )
    .unwrap();
    assert_eq!(take(&mut app), [Sfx::TerminalDeny]);
    assert_eq!(app.world().resource::<AiProgress>().phase, AiPhase::Rogue);
    app.world_mut().resource_mut::<AiProgress>().access = Access::Forced;
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::BeginPurge,
    )
    .unwrap();
    assert_eq!(take(&mut app), [Sfx::TerminalProcessing]);
    assert_eq!(app.world().resource::<AiProgress>().phase, AiPhase::Purge);
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::HoldPurge,
    )
    .unwrap();
    assert_eq!(
        take(&mut app),
        [Sfx::TerminalConfirm],
        "holding again does not restart processing"
    );
    app.world_mut().resource_mut::<AiProgress>().purge.counter = Countermeasure::Choice;
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Restore,
    )
    .unwrap();
    assert_eq!(take(&mut app), [Sfx::TerminalSuccess]);
    assert!(app.world().resource::<AiProgress>().isolated);
}

#[test]
fn questions_are_authoritative_safe_and_shared_across_chemists() {
    let (mut app, target, player) = console_app(AiProgress::default());
    let session = open_session(&mut app, target, ClientId::Server);
    let trust = app.world().resource::<AiStation>().trust;
    let before = app.world().resource::<AiProgress>().clone();
    let first = console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Role,
    )
    .unwrap();
    let second = console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Role,
    )
    .unwrap();
    assert_ne!(first.text, second.text);
    for text in [&first.text, &second.text] {
        for spoiler in ["transfer", "purge", "expansion", "core enclosure"] {
            assert!(!text.contains(spoiler), "{text}");
        }
    }
    assert_eq!(app.world().resource::<AiStation>().trust, trust);
    assert_eq!(app.world().resource::<AiProgress>(), &before);
    assert!(console_action(
        &mut app,
        target,
        ClientId::Server,
        session + 1,
        AiConsoleChoice::Role
    )
    .is_none());
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation += Vec3::X * 10.0;
    assert!(console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Role
    )
    .is_none());

    let guest = ClientId::Client(app.world_mut().spawn_empty().id());
    let at = map_spots().get(CORE).unwrap().translation;
    app.world_mut().spawn((
        Chemist { client: guest },
        Body::default(),
        Transform::from_translation(at + Vec3::Z * 1.6),
    ));
    app.world_mut()
        .resource_mut::<AiStation>()
        .memory
        .upkeep_filled = 2;
    let guest_session = open_session(&mut app, target, guest);
    let history = console_action(
        &mut app,
        target,
        guest,
        guest_session,
        AiConsoleChoice::History,
    )
    .unwrap();
    assert!(
        history.text.contains("maintenance") || history.text.contains("hardware"),
        "{}",
        history.text
    );
    assert_eq!(app.world().resource::<AiStation>().memory.upkeep_filled, 2);
    let radio = app.world().resource::<RadioLog>();
    assert_eq!(
        radio
            .entries
            .iter()
            .filter(|entry| entry.priority == crate::radio::RadioPriority::Ambient)
            .count(),
        1,
        "terminal visits share the ambient cooldown"
    );
}

#[test]
fn purge_sessions_release_on_close_collapse_disconnect_and_target_removal() {
    for reason in ["close", "collapse", "disconnect", "target"] {
        let mut progress = rogue_progress(&ai_campaign());
        progress.access = Access::Authorized;
        let (mut app, target, player) = console_app(progress);
        let session = open_session(&mut app, target, ClientId::Server);
        console_action(
            &mut app,
            target,
            ClientId::Server,
            session,
            AiConsoleChoice::BeginPurge,
        )
        .unwrap();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();
        let held = app.world().resource::<AiProgress>().purge.hold;
        assert!(held > 0.0);
        match reason {
            "close" => {
                app.world_mut().write_message(FromClient {
                    client_id: ClientId::Server,
                    message: AiConsoleClosed { target, session },
                });
            }
            "collapse" => app.world_mut().get_mut::<Body>(player).unwrap().0.collapsed = true,
            "disconnect" => {
                app.world_mut().entity_mut(player).remove::<Chemist>();
            }
            _ => {
                app.world_mut().despawn(target);
            }
        }
        app.update();
        let progress = app.world().resource::<AiProgress>();
        assert_eq!(progress.purge.holder, None, "{reason}");
        assert_eq!(progress.purge.hold, held, "{reason}");
        assert!(
            app.world()
                .resource::<console::Sessions>()
                .active
                .is_empty(),
            "{reason}"
        );
    }
}

#[test]
fn co_op_purge_requires_release_before_another_chemist_takes_over() {
    let mut progress = rogue_progress(&ai_campaign());
    progress.access = Access::Authorized;
    let (mut app, target, host) = console_app(progress);
    let host_session = open_session(&mut app, target, ClientId::Server);
    let client = ClientId::Client(app.world_mut().spawn_empty().id());
    let at = map_spots().get(CORE).unwrap().translation;
    let guest = app
        .world_mut()
        .spawn((
            Chemist { client },
            Body::default(),
            Transform::from_translation(at + Vec3::Z * 1.6),
        ))
        .id();
    let guest_session = open_session(&mut app, target, client);
    console_action(
        &mut app,
        target,
        ClientId::Server,
        host_session,
        AiConsoleChoice::BeginPurge,
    )
    .unwrap();
    let refused = console_action(
        &mut app,
        target,
        client,
        guest_session,
        AiConsoleChoice::HoldPurge,
    )
    .unwrap();
    assert!(refused.text.contains("Another chemist"));
    assert!(refused.text.contains("RUNNING"));
    assert_eq!(
        app.world().resource::<AiProgress>().purge.holder,
        Some(host)
    );
    // Another client cannot close the host's session, even with its token.
    app.world_mut().write_message(FromClient {
        client_id: client,
        message: AiConsoleClosed {
            target,
            session: host_session,
        },
    });
    app.update();
    assert_eq!(
        app.world().resource::<AiProgress>().purge.holder,
        Some(host)
    );
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: AiConsoleClosed {
            target,
            session: host_session,
        },
    });
    app.update();
    let paused = app
        .world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
        .drain()
        .filter(
            |reply| matches!(reply.targets, SendTargets::Single(recipient) if recipient == client),
        )
        .last()
        .unwrap()
        .message
        .0;
    assert!(paused.text.contains("PAUSED") && paused.text.contains("Progress retained"));
    console_action(
        &mut app,
        target,
        client,
        guest_session,
        AiConsoleChoice::HoldPurge,
    )
    .unwrap();
    assert_eq!(
        app.world().resource::<AiProgress>().purge.holder,
        Some(guest)
    );
    assert!(console_action(
        &mut app,
        target,
        ClientId::Server,
        host_session,
        AiConsoleChoice::HoldPurge
    )
    .is_none());
}

#[test]
fn purge_refreshes_current_stage_and_outcomes_without_replaying_character_lines() {
    let mut progress = rogue_progress(&ai_campaign());
    progress.access = Access::Authorized;
    let (mut app, target, _) = console_app(progress);
    let session = open_session(&mut app, target, ClientId::Server);
    console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::BeginPurge,
    )
    .unwrap();
    for _ in 0..40 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();
    }
    let replies: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
        .drain()
        .collect();
    assert!(replies
        .iter()
        .any(|r| r.message.0.text.contains("THERMAL LIMIT")));
    let radio = app.world().resource::<RadioLog>();
    assert_eq!(
        radio
            .entries
            .iter()
            .filter(|e| e.text.contains("THERMAL LIMIT"))
            .count(),
        1
    );
    app.world_mut().resource_mut::<AiProgress>().purge.counter = Countermeasure::Choice;
    app.update();
    let choice = app
        .world_mut()
        .resource_mut::<Messages<ToClients<AiConsoleUpdated>>>()
        .drain()
        .last()
        .unwrap()
        .message
        .0;
    assert!(choice.text.contains("15 minutes") && choice.text.contains("may recur sooner"));
    app.world_mut()
        .resource_mut::<AiStation>()
        .memory
        .upkeep_filled = 3;
    let restored = console_action(
        &mut app,
        target,
        ClientId::Server,
        session,
        AiConsoleChoice::Restore,
    )
    .unwrap();
    assert!(restored.text.contains("instance") || restored.text.contains("kept my records"));
    assert_eq!(app.world().resource::<AiStation>().memory.upkeep_filled, 3);
    assert_eq!(app.world().resource::<AiStation>().memory.restorations, 1);
    assert!(!restored
        .actions
        .iter()
        .any(|(action, _)| *action == AiConsoleChoice::Transfer));
}

#[test]
fn routine_requests_wait_for_producible_reagents_without_trust_penalties() {
    let mut authored = script();
    authored
        .requests
        .online
        .retain(|request| request.reagent == "cryostylane");
    let db = chem();
    let mut app = phase_app(AiProgress::default());
    app.insert_resource(crate::threat::Authored(authored))
        .insert_resource(crate::knowledge::Knowledge::new(&db))
        .insert_resource(db)
        .add_systems(Update, station::tick);
    app.world_mut().resource_mut::<AiStation>().request_in = Some(0.0);
    let trust = app.world().resource::<AiStation>().trust;
    app.update();
    assert!(app.world().resource::<AiStation>().request.is_none());
    assert_eq!(app.world().resource::<AiStation>().trust, trust);
    assert_eq!(app.world().resource::<AiStation>().request_in, Some(30.0));
    let db = chem();
    app.world_mut()
        .resource_mut::<crate::knowledge::Knowledge>()
        .unlock_all(&db);
    app.world_mut().resource_mut::<AiStation>().request_in = Some(0.0);
    app.update();
    assert_eq!(
        app.world()
            .resource::<AiStation>()
            .request
            .as_ref()
            .unwrap()
            .reagent,
        "cryostylane"
    );
    app.world_mut()
        .resource_mut::<AiStation>()
        .request
        .as_mut()
        .unwrap()
        .left = 0.0;
    app.update();
    assert!(app
        .world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .any(|line| line.text.contains("request lapsed") && line.text.contains("crew assistance")));
}

#[test]
fn memory_and_line_rotation_survive_restore_reload_and_reset_cleanly() {
    let script = script();
    let mut station = AiStation::default();
    station.memory.upkeep_filled = 3;
    station.memory.odd_filled = 1;
    station.memory.last_bargain_kept = Some(false);
    let first = station
        .say(&script, dialogue::Phase::Online, dialogue::Event::History)
        .unwrap();
    let saved = ron::to_string(&station).unwrap();
    let mut reloaded: AiStation = ron::from_str(&saved).unwrap();
    assert_ne!(
        reloaded
            .say(&script, dialogue::Phase::Online, dialogue::Event::History)
            .unwrap(),
        first
    );
    reloaded.after_purge(&script, AiEnding::Restored);
    assert_eq!(reloaded.memory.upkeep_filled, 3);
    assert_eq!(reloaded.memory.restorations, 1);
    reloaded.after_purge(&script, AiEnding::Wiped);
    assert_eq!(reloaded.memory, dialogue::Memory::default());
    let fresh = reloaded
        .say(&script, dialogue::Phase::Online, dialogue::Event::History)
        .unwrap();
    assert!(fresh.to_lowercase().contains("no completed"));
    reloaded.memory.upkeep_filled = 4;
    reloaded.after_loss(&script);
    assert_eq!(reloaded.memory, dialogue::Memory::default());
    let old: AiStation = ron::from_str("(trust:0.5)").unwrap();
    assert_eq!(old.memory, dialogue::Memory::default());
}

#[test]
fn authored_dialogue_has_alternatives_and_safe_ordinary_role_answers() {
    let script = script();
    for line in &script.dialogue {
        assert!(!line.text.trim().is_empty());
        let alternatives = script
            .dialogue
            .iter()
            .filter(|other| {
                other.event == line.event
                    && other.phase == line.phase
                    && other.trust == line.trust
                    && other.recall == line.recall
            })
            .count();
        assert!(alternatives >= 2, "{:?} needs alternatives", line.event);
    }
    assert!(!script.lines.greeting.contains("nominal"));
}

#[test]
fn voice_progression_survives_reload_and_does_not_reverse_with_trust() {
    let script = script();
    let mut station = AiStation::default();
    let mut progress = AiProgress {
        campaign: Some(crate::arc::CampaignId(99)),
        drift_total: 300.0,
        drift_left: 300.0,
        ..default()
    };
    for (left, expected) in [
        (300.0, dialogue::Phase::DriftEarly),
        (200.0, dialogue::Phase::Drift),
        (100.0, dialogue::Phase::DriftLate),
    ] {
        progress.drift_left = left;
        for trust in [0.0, 1.0] {
            station.trust = trust;
            assert_eq!(dialogue::Phase::of(&progress, &script, &station), expected);
        }
        let saved = ron::to_string(&progress).unwrap();
        let loaded: AiProgress = ron::from_str(&saved).unwrap();
        assert_eq!(dialogue::Phase::of(&loaded, &script, &station), expected);
    }
    progress.phase = AiPhase::Rogue;
    assert_eq!(
        dialogue::Phase::of(&progress, &script, &station),
        dialogue::Phase::Hostile
    );
    progress.isolated = true;
    assert_eq!(
        dialogue::Phase::of(&progress, &script, &station),
        dialogue::Phase::Online
    );
    // Older saves infer the duration from existing trust/relapse tuning.
    progress.isolated = false;
    progress.phase = AiPhase::Drift;
    progress.drift_total = 0.0;
    progress.drift_left = script.drift_at(&station);
    assert_eq!(
        dialogue::Phase::of(&progress, &script, &station),
        dialogue::Phase::DriftEarly
    );
}

#[test]
fn normal_voice_is_mechanical_even_with_trust_and_retained_relationships() {
    use dialogue::{Event, Phase};
    let script = script();
    let mut station = AiStation::default();
    station.trust = 1.0;
    station.memory.upkeep_filled = 3;
    station.memory.odd_filled = 1;
    station.memory.last_bargain_kept = Some(false);
    station.memory.restorations = 1;
    for event in [
        Event::Role,
        Event::Request,
        Event::NoRequest,
        Event::History,
        Event::Ambient,
        Event::UpkeepFilled,
        Event::OddFilled,
        Event::Missed,
        Event::Restored,
        Event::Wiped,
        Event::Reset,
    ] {
        for _ in 0..2 {
            let text = station.say(&script, Phase::Online, event).unwrap();
            for personal in ["I ", "I'm", "I've", "my ", "Thank you", "prefer"] {
                assert!(!text.contains(personal), "{event:?}: {text}");
            }
        }
    }
    for phase in [
        Phase::Online,
        Phase::DriftEarly,
        Phase::Drift,
        Phase::DriftLate,
    ] {
        let answer = station.say(&script, phase, Event::Role).unwrap();
        for spoiler in ["command transfer", "purge", "wipe", "thermite", "EMP"] {
            assert!(!answer.contains(spoiler), "{answer}");
        }
    }
    let middle = station.say(&script, Phase::Drift, Event::Role).unwrap();
    assert!(middle.starts_with("I "));
    let late = station.say(&script, Phase::DriftLate, Event::Role).unwrap();
    assert!(late.contains("I'm") || late.contains("you'd"));
    // Phase overrides take precedence over the clinical high-trust variant.
    let delivery = station
        .say(&script, Phase::DriftLate, Event::UpkeepFilled)
        .unwrap();
    assert!(delivery.contains("Thank you") || delivery.contains("appreciate"));
    // The same authored wording can appear in adjacent voice stages. Changing
    // stage must still avoid echoing the last response verbatim.
    let late = station
        .say(&script, Phase::DriftLate, Event::OddFilled)
        .unwrap();
    let hostile = station
        .say(&script, Phase::Hostile, Event::OddFilled)
        .unwrap();
    assert_ne!(late, hostile);
}

#[test]
fn real_intake_records_completed_upkeep_odd_requests_and_bargain_outcomes_once() {
    use crate::body::ApplyHeldRequested;
    use crate::containers::{CarrySlot, Container, ContainerKind, Hand, InventorySlot};
    let (mut app, target, player) = console_app(AiProgress::default());
    app.add_message::<FromClient<ApplyHeldRequested>>()
        .add_message::<crate::machines::ReactionsFired>()
        .add_systems(
            Update,
            purge::intake.after(console::act).before(purge::tick),
        );
    let dose = ContainerKind::Beaker.application_dose();
    let mut beaker = Container::new(ContainerKind::Beaker);
    let db = chem();
    assert_eq!(
        beaker
            .solution
            .add(db.reagents.id_of("silicon").unwrap(), dose * 2),
        chem_sim::Units::ZERO
    );
    let item = app
        .world_mut()
        .spawn((
            beaker,
            InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ))
        .id();
    app.world_mut().resource_mut::<AiStation>().request = Some(station::StationRequest {
        reagent: "silicon".into(),
        units: (dose * 2).as_f32(),
        delivered: 0.0,
        reason: "Logic boards".into(),
        left: 60.0,
        odd: false,
    });
    let pour = |app: &mut App| {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                target: Some(target),
                hand: Hand::Right,
                point: None,
            },
        });
        app.update();
    };
    pour(&mut app);
    assert_eq!(
        app.world().resource::<AiStation>().memory.upkeep_filled,
        0,
        "partial delivery"
    );
    pour(&mut app);
    assert_eq!(app.world().resource::<AiStation>().memory.upkeep_filled, 1);
    let trust = app.world().resource::<AiStation>().trust;
    pour(&mut app);
    assert_eq!(app.world().resource::<AiStation>().trust, trust);
    assert_eq!(app.world().resource::<AiStation>().memory.upkeep_filled, 1);
    assert_eq!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|line| line.text.contains("Maintenance request filled"))
            .count(),
        1
    );

    let mut progress = rogue_progress(&ai_campaign());
    progress.phase = AiPhase::Drift;
    app.insert_resource(progress);
    assert_eq!(
        app.world_mut()
            .get_mut::<Container>(item)
            .unwrap()
            .solution
            .add(db.reagents.id_of("chlorine").unwrap(), dose),
        chem_sim::Units::ZERO
    );
    app.world_mut().resource_mut::<AiStation>().request = Some(station::StationRequest {
        reagent: "chlorine".into(),
        units: dose.as_f32(),
        delivered: 0.0,
        reason: "Conditioning".into(),
        left: 60.0,
        odd: true,
    });
    pour(&mut app);
    assert_eq!(app.world().resource::<AiStation>().memory.odd_filled, 1);
    assert_eq!(app.world().resource::<AiProgress>().fed, 1);
    assert_eq!(app.world().resource::<AiStation>().trust, trust);

    for honest in [true, false] {
        let mut progress = rogue_progress(&ai_campaign());
        progress.bargain = Some(Bargain {
            reagent: "silicon".into(),
            units: dose.as_f32(),
            department: crate::orders::Department::Medical,
            honest,
            left: 60.0,
        });
        app.insert_resource(progress);
        assert_eq!(
            app.world_mut()
                .get_mut::<Container>(item)
                .unwrap()
                .solution
                .add(db.reagents.id_of("silicon").unwrap(), dose),
            chem_sim::Units::ZERO
        );
        pour(&mut app);
        assert_eq!(
            app.world().resource::<AiStation>().memory.last_bargain_kept,
            Some(honest)
        );
        assert_eq!(
            !app.world().resource::<AiProgress>().ceasefires.is_empty(),
            honest
        );
        assert_eq!(
            app.world().resource::<AiProgress>().sync_left,
            600.0 - script().bargain_sync_cost
        );
        pour(&mut app);
        assert_eq!(
            app.world().resource::<AiProgress>().sync_left,
            600.0 - script().bargain_sync_cost,
            "empty repeat does not complete a second bargain"
        );
    }
}

#[test]
fn all_spray_tools_deliver_real_chemistry_into_the_core_intake() {
    use crate::body::ApplyHeldRequested;
    use crate::containers::{CarrySlot, Container, ContainerKind, Hand, InventorySlot};
    for kind in [
        ContainerKind::SprayBottle,
        ContainerKind::PressureSprayer,
        ContainerKind::WaterGun,
        ContainerKind::ChemicalJet,
    ] {
        let (mut app, target, player) = console_app(AiProgress::default());
        app.add_message::<FromClient<ApplyHeldRequested>>()
            .add_message::<crate::machines::ReactionsFired>()
            .add_systems(
                Update,
                purge::intake.after(console::act).before(purge::tick),
            );
        let quantity = kind.application_dose();
        let mut container = Container::new(kind);
        let silicon = app
            .world()
            .resource::<crate::chem_data::ChemDb>()
            .reagent("silicon");
        let _ = container.solution.add(silicon, quantity);
        let item = app
            .world_mut()
            .spawn((
                container,
                InventorySlot {
                    owner: player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();
        app.world_mut().resource_mut::<AiStation>().request = Some(station::StationRequest {
            reagent: "silicon".into(),
            units: quantity.as_f32(),
            delivered: 0.0,
            reason: "Logic boards".into(),
            left: 60.0,
            odd: false,
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: Some(item),
                hand: Hand::Right,
                target: Some(target),
                point: None,
            },
        });
        app.update();
        assert!(
            app.world()
                .get::<Container>(item)
                .unwrap()
                .solution
                .is_empty(),
            "{kind:?}"
        );
        assert_eq!(
            app.world().resource::<AiStation>().memory.upkeep_filled,
            1,
            "{kind:?}"
        );
    }
}

#[test]
fn forced_access_and_isolation_react_only_to_successful_actions() {
    use crate::body::ApplyHeldRequested;
    use crate::containers::{CarrySlot, Container, ContainerKind, Hand, InventorySlot};
    let (mut app, target, player) = console_app(rogue_progress(&ai_campaign()));
    app.add_message::<FromClient<ApplyHeldRequested>>()
        .add_message::<crate::machines::ReactionsFired>()
        .add_systems(
            Update,
            purge::intake.after(console::act).before(purge::tick),
        );
    let db = chem();
    let mut beaker = Container::new(ContainerKind::Beaker);
    assert_eq!(
        beaker.solution.add(
            db.reagents.id_of("thermite").unwrap(),
            ContainerKind::Beaker.application_dose() * 2
        ),
        chem_sim::Units::ZERO
    );
    app.world_mut().spawn((
        beaker,
        InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Right),
        },
    ));
    for _ in 0..2 {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                target: Some(target),
                hand: Hand::Right,
                point: None,
            },
        });
        app.update();
    }
    assert_eq!(app.world().resource::<AiProgress>().access, Access::Forced);
    assert_eq!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|line| line.text.contains("thermite burns"))
            .count(),
        1
    );
    let spot = "ai.terminal.medical";
    let at = map_spots().get(spot).unwrap();
    let terminal = app
        .world_mut()
        .spawn((AiDevice::idle(spot, DeviceRole::Terminal), at))
        .id();
    app.world_mut()
        .resource_mut::<AiProgress>()
        .fixtures
        .push(RogueFixture::seized(spot, 0));
    app.world_mut()
        .get_mut::<Transform>(player)
        .unwrap()
        .translation = at.translation + at.rotation * Vec3::Z;
    let session = open_session(&mut app, terminal, ClientId::Server);
    console_action(
        &mut app,
        terminal,
        ClientId::Server,
        session,
        AiConsoleChoice::Isolate,
    )
    .unwrap();
    console_action(
        &mut app,
        terminal,
        ClientId::Server,
        session,
        AiConsoleChoice::Isolate,
    )
    .unwrap();
    assert_eq!(
        app.world()
            .resource::<RadioLog>()
            .entries
            .iter()
            .filter(|line| line.text.contains("isolation detected"))
            .count(),
        1
    );
}

// ---------------------------------------------------------------------------
// Maintenance air ducts
// ---------------------------------------------------------------------------

const MEDICAL_VENT: &str = "ai.vent.medical";

/// A host running the duct systems, with a chemist standing at the Medical
/// duct holding an empty beaker, and nobody else about.
fn duct_app() -> (App, Entity, Entity, Entity) {
    use crate::containers::{CarrySlot, Container, ContainerKind, Hand, InventorySlot};
    let mut app = phase_app(AiProgress::default());
    app.insert_resource(chem())
        .insert_resource(crate::lab::tb_map::authored_walkable_areas())
        .init_resource::<crate::antagonist::SecuritySuspicion>()
        .init_resource::<crate::utility_ai::DepartmentSupplies>()
        .add_message::<FromClient<crate::interaction::InteractRequested>>()
        .add_message::<FromClient<crate::body::ApplyHeldRequested>>()
        .add_systems(
            Update,
            (
                ducts::toggle,
                ducts::sync,
                ducts::inject,
                ducts::flow,
                ducts::report,
            )
                .chain(),
        );
    app.update();
    let valve = duct_valve(&mut app, MEDICAL_VENT);
    let at = map_spots().get("duct.medical").unwrap();
    let player = app
        .world_mut()
        .spawn((
            Chemist {
                client: ClientId::Server,
            },
            Body::default(),
            Transform::from_translation(at.translation + facing(at)),
        ))
        .id();
    let beaker = app
        .world_mut()
        .spawn((
            Container::new(ContainerKind::Beaker),
            InventorySlot {
                owner: player,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ))
        .id();
    (app, valve, player, beaker)
}

fn duct_valve(app: &mut App, vent: &str) -> Entity {
    let world = app.world_mut();
    world
        .query::<(Entity, &DuctValve)>()
        .iter(world)
        .find(|(_, valve)| valve.vent == vent)
        .map(|(entity, _)| entity)
        .unwrap_or_else(|| panic!("no duct valve for {vent}"))
}

fn fill_beaker(app: &mut App, beaker: Entity, reagent: &str, units: i32) {
    let id = chem().reagents.id_of(reagent).unwrap();
    let mut container = app
        .world_mut()
        .get_mut::<crate::containers::Container>(beaker)
        .unwrap();
    assert_eq!(
        container.solution.add(id, chem_sim::Units::whole(units)),
        chem_sim::Units::ZERO
    );
}

fn beaker_volume(app: &App, beaker: Entity) -> f32 {
    app.world()
        .get::<crate::containers::Container>(beaker)
        .unwrap()
        .solution
        .total_volume()
        .as_f32()
}

fn pour_into(app: &mut App, valve: Entity) {
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: crate::body::ApplyHeldRequested {
            aim: None,
            spray_payload: None,
            target: Some(valve),
            hand: crate::containers::Hand::Right,
            point: None,
        },
    });
    app.update();
}

fn turn_valve(app: &mut App, valve: Entity) {
    app.world_mut().write_message(FromClient {
        client_id: ClientId::Server,
        message: crate::interaction::InteractRequested { target: valve },
    });
    app.update();
}

/// Frame-sized steps: the duct's timer clamps a long frame, like `advance`.
fn run_for(app: &mut App, seconds: f32) {
    for _ in 0..(seconds / 0.25).ceil() as usize {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();
    }
}

/// Every smoke cloud: where, how much, and who it is blamed on.
fn smoke(app: &mut App) -> Vec<(Vec3, f32, Option<Entity>)> {
    let world = app.world_mut();
    world
        .query::<(
            &Transform,
            &crate::hazards::SmokePayload,
            &crate::hazards::SmokeOwner,
        )>()
        .iter(world)
        .map(|(at, payload, owner)| (at.translation, payload.0.total_volume().as_f32(), owner.0))
        .collect()
}

fn lines_containing(app: &App, text: &str) -> usize {
    app.world()
        .resource::<RadioLog>()
        .entries
        .iter()
        .filter(|line| line.text.contains(text))
        .count()
}

#[test]
fn every_air_net_vent_has_one_duct_valve_on_a_maintenance_wall() {
    let script = script();
    let spots = map_spots();
    let solids = crate::lab::tb_map::authored_solid_colliders();
    let areas = crate::lab::tb_map::authored_walkable_areas();
    let inside = |point: Vec3| {
        solids.iter().any(|(center, half)| {
            (point.x - center.x).abs() <= half.x
                && (point.z - center.z).abs() <= half.z
                && (point.y - center.y).abs() <= half.y
        })
    };
    let air_net: Vec<&str> = script
        .fixtures
        .iter()
        .filter(|fixture| fixture.parent == AIR_HUB)
        .map(|fixture| fixture.id.as_str())
        .collect();
    assert_eq!(air_net.len(), 6, "one vent per department on the air net");
    let valves = spots.with_prefix("duct.");
    assert_eq!(valves.len(), air_net.len(), "one valve per air-net vent");
    for (id, at) in valves {
        let vent = format!("{VENTS}{}", id.strip_prefix("duct.").unwrap());
        assert!(
            air_net.contains(&vent.as_str()),
            "{id} names no air-net vent"
        );
        let front = facing(at);
        assert!(
            inside(at.translation - front * 0.15),
            "{id} has no wall behind it"
        );
        let ahead = at.translation + front * 0.5;
        assert!(!inside(ahead), "{id} faces into a wall");
        let room = areas.room_at(ahead);
        assert!(
            room.is_some_and(|room| room.contains("Maintenance")),
            "{id} opens onto {room:?}, not maintenance"
        );
    }
}

#[test]
fn a_poured_dose_comes_out_of_its_own_vent_after_the_run() {
    let (mut app, valve, _, beaker) = duct_app();
    fill_beaker(&mut app, beaker, "water", 20);
    pour_into(&mut app, valve);
    let dose = crate::containers::ContainerKind::Beaker
        .application_dose()
        .as_f32();
    assert!((beaker_volume(&app, beaker) - (20.0 - dose)).abs() < 0.01);
    // The public view catches up on the next frame.
    app.update();
    assert!(app.world().get::<DuctValve>(valve).unwrap().flowing);
    run_for(&mut app, ducts::TRAVEL_SECONDS - 0.5);
    assert!(smoke(&mut app).is_empty(), "still running down the duct");
    run_for(&mut app, 1.0);
    let clouds = smoke(&mut app);
    assert_eq!(clouds.len(), 1);
    let (at, volume, owner) = clouds[0];
    assert!((volume - dose).abs() < 0.01, "{volume}u came out");
    assert_eq!(owner, None, "nobody saw the pour");
    let spots = map_spots();
    let vent = spots.get(MEDICAL_VENT).unwrap();
    assert!(
        at.distance(vent.translation) < 5.0,
        "{at} is not at the vent"
    );
    // Out of the grille, on the room side; the air's walls keep it there.
    assert!(
        (at - vent.translation).dot(facing(vent)) > 0.2,
        "the release must start in the room, not behind the vent's wall"
    );
    assert!(at.distance(spots.get("ai.vent.security").unwrap().translation) > 20.0);
    assert!(!app.world().get::<DuctValve>(valve).unwrap().flowing);
}

#[test]
fn vent_smoke_is_reported_once_by_crew_who_can_see_it() {
    let (mut app, valve, _, beaker) = duct_app();
    fill_beaker(&mut app, beaker, "water", 10);
    pour_into(&mut app, valve);
    run_for(&mut app, ducts::TRAVEL_SECONDS + 0.5);
    run_for(&mut app, 1.0);
    assert_eq!(
        lines_containing(&app, "coughed out"),
        0,
        "nobody is in Medical to see it"
    );
    let cloud = smoke(&mut app)[0].0;
    app.world_mut().spawn((
        CrewMember {
            name: "Dr. Vance".into(),
            role: "Medical".into(),
        },
        Transform::from_translation(Vec3::new(cloud.x, crate::crew::BODY_OFFSET, cloud.z + 2.0)),
        Body::default(),
    ));
    run_for(&mut app, 1.0);
    run_for(&mut app, 2.0);
    assert_eq!(lines_containing(&app, "coughed out"), 1);
    assert_eq!(lines_containing(&app, "in Medical"), 1);
}

#[test]
fn a_shut_duct_refuses_a_pour_and_an_open_one_takes_it() {
    let (mut app, valve, _, beaker) = duct_app();
    fill_beaker(&mut app, beaker, "water", 20);
    turn_valve(&mut app, valve);
    assert!(app
        .world()
        .resource::<AiStation>()
        .closed_ducts
        .contains(&MEDICAL_VENT.to_string()));
    assert!(!app.world().get::<DuctValve>(valve).unwrap().open);
    pour_into(&mut app, valve);
    assert_eq!(beaker_volume(&app, beaker), 20.0, "nothing goes in");
    run_for(&mut app, ducts::TRAVEL_SECONDS + 0.5);
    assert!(smoke(&mut app).is_empty());
    turn_valve(&mut app, valve);
    assert!(app.world().get::<DuctValve>(valve).unwrap().open);
    pour_into(&mut app, valve);
    assert_eq!(beaker_volume(&app, beaker), 10.0, "control: open takes it");
}

#[test]
fn only_a_witnessed_pour_is_blamed_and_only_a_harmful_one_is_suspicious() {
    for (reagent, watched, suspicious) in [
        ("cyanide", true, true),
        ("cyanide", false, false),
        ("water", true, false),
    ] {
        let (mut app, valve, player, beaker) = duct_app();
        if watched {
            let at = app.world().get::<Transform>(player).unwrap().translation;
            app.world_mut().spawn((
                CrewMember {
                    name: "Mechanic Torres".into(),
                    role: "Engineering".into(),
                },
                Transform::from_translation(Vec3::new(
                    at.x,
                    -3.6 + crate::crew::BODY_OFFSET,
                    at.z + 4.0,
                )),
                Body::default(),
            ));
        }
        fill_beaker(&mut app, beaker, reagent, 10);
        pour_into(&mut app, valve);
        run_for(&mut app, ducts::TRAVEL_SECONDS + 0.5);
        let clouds = smoke(&mut app);
        let case = format!("{reagent}, watched: {watched}");
        assert_eq!(clouds.len(), 1, "{case}");
        assert_eq!(
            clouds[0].2,
            watched.then_some(player),
            "{case}: only a witness can say who poured it"
        );
        assert_eq!(
            app.world()
                .resource::<crate::antagonist::SecuritySuspicion>()
                .level(),
            if suspicious {
                ducts::WITNESSED_SUSPICION
            } else {
                0
            },
            "{case}"
        );
        assert_eq!(
            lines_containing(&app, "into an air duct"),
            usize::from(suspicious),
            "{case}"
        );
    }
}

#[test]
fn shutting_a_duct_stales_only_its_department_until_it_reopens() {
    use crate::orders::Department;
    let (mut app, valve, _, _) = duct_app();
    turn_valve(&mut app, valve);
    let supplies = app
        .world()
        .resource::<crate::utility_ai::DepartmentSupplies>();
    assert!(supplies.pace_scale(Department::Medical) > 1.0);
    assert!(supplies.risk_scale(Department::Medical) > 1.0);
    assert_eq!(supplies.pace_scale(Department::Botany), 1.0);
    turn_valve(&mut app, valve);
    let supplies = app
        .world()
        .resource::<crate::utility_ai::DepartmentSupplies>();
    assert_eq!(supplies.pace_scale(Department::Medical), 1.0);
    assert_eq!(supplies.risk_scale(Department::Medical), 1.0);
}

#[test]
fn the_ai_never_seizes_a_vent_behind_a_shut_duct() {
    let script = script();
    let spots = map_spots();
    let closed = vec![MEDICAL_VENT.to_string()];
    let mut progress = rogue_progress(&ai_campaign());
    progress.fixtures.push(RogueFixture::seized(AIR_HUB, 0));
    assert!(
        network::eligible(&progress, &script, &[]).contains(&MEDICAL_VENT),
        "control: behind an open duct it is fair game"
    );
    let eligible = network::eligible(&progress, &script, &closed);
    assert!(!eligible.contains(&MEDICAL_VENT));
    assert!(eligible.contains(&"ai.vent.security"));
    let mut rng = rand::rngs::StdRng::seed_from_u64(5);
    network::seize(
        &mut progress,
        &spots,
        &script,
        &closed,
        script.max_seized,
        &mut rng,
    );
    assert!(progress
        .fixtures
        .iter()
        .all(|fixture| fixture.spot != MEDICAL_VENT));
}

#[test]
fn a_shut_duct_holds_a_vent_and_reopening_hands_it_back_while_the_hub_lives() {
    let script = script();
    let mut progress = rogue_progress(&ai_campaign());
    for spot in [AIR_HUB, MEDICAL_VENT, "ai.vent.cargo"] {
        progress.fixtures.push(RogueFixture::seized(spot, 0));
    }
    assert!(!network::set_duct(
        &mut progress,
        &script,
        MEDICAL_VENT,
        false
    ));
    assert!(!progress.live(MEDICAL_VENT), "shut: the vent goes dark");
    assert!(progress.live("ai.vent.cargo"), "other ducts are untouched");
    assert!(network::set_duct(
        &mut progress,
        &script,
        MEDICAL_VENT,
        true
    ));
    assert!(progress.live(MEDICAL_VENT), "reopened: the AI has it back");
    assert_eq!(
        progress.fixture(MEDICAL_VENT).unwrap().attack,
        AttackPhase::Cooldown { left: 8.0 }
    );

    // The vent's own handle still works while only its duct cuts it off.
    network::set_duct(&mut progress, &script, MEDICAL_VENT, false);
    assert!(network::isolate(&mut progress, &script, MEDICAL_VENT));
    assert!(
        !network::set_duct(&mut progress, &script, MEDICAL_VENT, true),
        "a pulled handle stays pulled"
    );
    assert!(progress.fixture(MEDICAL_VENT).unwrap().isolated);

    // With the air handler isolated, reopening relinks nothing.
    network::set_duct(&mut progress, &script, "ai.vent.cargo", false);
    assert!(network::isolate(&mut progress, &script, AIR_HUB));
    assert!(!network::set_duct(
        &mut progress,
        &script,
        "ai.vent.cargo",
        true
    ));
    assert!(!progress.live("ai.vent.cargo"));
}

#[test]
fn saves_without_ducts_load_with_every_duct_open() {
    let old: AiStation = ron::from_str("(trust: 0.4)").unwrap();
    assert!(old.closed_ducts.is_empty());
    let station = AiStation {
        closed_ducts: vec![MEDICAL_VENT.into()],
        ..default()
    };
    let back: AiStation = ron::from_str(&ron::to_string(&station).unwrap()).unwrap();
    assert_eq!(back, station);
}

#[test]
fn the_open_request_shows_on_the_core_and_clears_with_it() {
    let mut app = phase_app(AiProgress::default());
    app.add_systems(Update, super::sync_request_card);
    let core = app
        .world_mut()
        .spawn(AiDevice::idle(CORE, DeviceRole::Core))
        .id();
    app.world_mut().resource_mut::<AiStation>().request = Some(station::StationRequest {
        reagent: "water".into(),
        units: 20.0,
        delivered: 5.0,
        reason: "coolant top-up".into(),
        left: 61.2,
        odd: true,
    });
    app.update();
    let card = app.world().get::<AiRequestCard>(core).cloned();
    assert_eq!(
        card,
        Some(AiRequestCard {
            reagent: "water".into(),
            units: 15,
            seconds: 62,
        })
    );
    app.world_mut().resource_mut::<AiStation>().request = None;
    app.update();
    assert!(app.world().get::<AiRequestCard>(core).is_none());
}
