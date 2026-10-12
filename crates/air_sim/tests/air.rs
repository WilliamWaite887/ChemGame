//! Smoke spreading, thinning and moving with the air, on the shipped tuning.

use air_sim::{Air, LayerSpec, Params, Vent, VentKind};

#[derive(serde::Deserialize)]
struct TuningFile {
    sim: Params,
}

fn params() -> Params {
    ron::from_str::<TuningFile>(include_str!("../../../assets/data/station.air.ron"))
        .expect("station.air.ron should parse")
        .sim
}

/// Seconds of simulation, in steps.
fn steps(seconds: f32) -> usize {
    (seconds * params().step_hz) as usize
}

fn deck(width: usize, height: usize, floor: f32) -> LayerSpec {
    LayerSpec {
        origin: [0.0, 0.0],
        width,
        height,
        floor,
        ceiling: floor + 3.0,
    }
}

/// One deck, open everywhere inside its border.
fn room_with(params: Params, width: usize, height: usize) -> Air {
    let mut air = Air::new(params, vec![deck(width, height, 0.0)]).unwrap();
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            air.set_open(0, x, y, true);
        }
    }
    air
}

fn room(width: usize, height: usize) -> Air {
    room_with(params(), width, height)
}

/// World position of a cell's centre at standing height.
fn at(x: f32, y: f32) -> [f32; 3] {
    let cell = params().cell;
    [(x + 0.5) * cell, 1.5, (y + 0.5) * cell]
}

fn run(air: &mut Air, seconds: f32) {
    for _ in 0..steps(seconds) {
        air.step();
    }
}

/// Amount-weighted mean x of a plume, in cells.
fn centroid_x(air: &Air, id: air_sim::PlumeId) -> f32 {
    let (amount, bbox) = air.field(id, 0).unwrap();
    let width = air.layers()[0].spec().width;
    let (mut sum, mut weighted) = (0.0, 0.0);
    for y in bbox.y0..bbox.y1 {
        for x in bbox.x0..bbox.x1 {
            let a = amount[y * width + x];
            sum += a;
            weighted += a * x as f32;
        }
    }
    weighted / sum
}

fn no_dilution() -> Params {
    Params {
        dilution_half_life: 1e9,
        ..params()
    }
}

#[test]
fn the_shipped_tuning_is_stable() {
    params().validate().unwrap();
}

#[test]
fn smoke_is_conserved_while_it_spreads() {
    let mut air = room_with(no_dilution(), 40, 40);
    let id = air.plume(at(20.0, 20.0), 10.0, 0.0, 1.0);
    let mut removed = 0.0;
    for _ in 0..steps(30.0) {
        air.step();
        removed += air.take_removed(id);
    }
    let total = air.airborne(id) + removed;
    assert!(
        (total - 10.0).abs() < 1e-3,
        "10u in, {total}u accounted for"
    );
}

#[test]
fn smoke_spreads_out_from_its_source_strongest_at_the_centre() {
    let mut air = room(60, 60);
    let id = air.plume(at(30.0, 30.0), 10.0, 0.0, 0.5);
    run(&mut air, 2.0);
    let edge_early = air.concentration(id, at(36.0, 30.0));
    run(&mut air, 8.0);

    let centre = air.concentration(id, at(30.0, 30.0));
    let middle = air.concentration(id, at(33.0, 30.0));
    let edge = air.concentration(id, at(36.0, 30.0));
    assert!(
        centre > middle && middle > edge && edge > 0.0,
        "{centre} > {middle} > {edge}"
    );
    assert!(
        edge > edge_early,
        "the edge thickens as it spreads: {edge_early} then {edge}"
    );
}

#[test]
fn a_source_holds_a_gradient_and_thins_once_it_stops() {
    let mut air = room(80, 80);
    let id = air.plume(at(40.0, 40.0), 30.0, 10.0, 0.5);
    run(&mut air, 9.0);
    assert!(air.is_emitting(id));
    let near = air.concentration(id, at(40.0, 40.0));
    let far = air.concentration(id, at(46.0, 40.0));
    assert!(
        near > 3.0 * far,
        "steep while it is still producing: {near} vs {far}"
    );

    run(&mut air, 2.0);
    assert!(!air.is_emitting(id));
    let peak = air.concentration(id, at(40.0, 40.0));
    let airborne = air.airborne(id);
    run(&mut air, 20.0);
    let later_peak = air.concentration(id, at(40.0, 40.0));
    assert!(
        later_peak < 0.5 * peak,
        "the peak flattens: {peak} then {later_peak}"
    );
    assert!(air.airborne(id) < airborne, "and normal air dilutes it");
}

#[test]
fn more_chemical_makes_proportionally_more_potent_smoke() {
    let mut small = room(50, 50);
    let mut large = room(50, 50);
    let a = small.plume(at(25.0, 25.0), 10.0, 3.0, 1.0);
    let b = large.plume(at(25.0, 25.0), 30.0, 3.0, 1.0);
    run(&mut small, 12.0);
    run(&mut large, 12.0);
    for point in [at(25.0, 25.0), at(28.0, 26.0), at(31.0, 25.0)] {
        let (c10, c30) = (small.concentration(a, point), large.concentration(b, point));
        assert!(
            (c30 / c10 - 3.0).abs() < 0.01,
            "30u should be 3× 10u everywhere: {c10} vs {c30}"
        );
    }
}

#[test]
fn walls_stop_smoke() {
    let mut air = room(60, 30);
    for y in 1..29 {
        air.set_open(0, 30, y, false);
    }
    let id = air.plume(at(20.0, 15.0), 30.0, 2.0, 1.0);
    run(&mut air, 60.0);
    let (amount, _) = air.field(id, 0).unwrap();
    let beyond: f32 = (0..30)
        .flat_map(|y| (31..60).map(move |x| y * 60 + x))
        .map(|i| amount[i])
        .sum();
    assert_eq!(beyond, 0.0);
}

/// A wall at x = 30 with a three-cell doorway.
fn two_rooms() -> Air {
    let mut air = room(60, 30);
    for y in 1..29 {
        if !(14..17).contains(&y) {
            air.set_open(0, 30, y, false);
        }
    }
    air
}

fn beyond_the_door(air: &Air, id: air_sim::PlumeId) -> f32 {
    let Some((amount, _)) = air.field(id, 0) else {
        return 0.0;
    };
    (0..30)
        .flat_map(|y| (31..60).map(move |x| y * 60 + x))
        .map(|i| amount[i])
        .sum()
}

#[test]
fn an_open_door_passes_smoke_and_a_shut_one_stops_it() {
    let mut open = two_rooms();
    let id = open.plume(at(26.0, 15.0), 20.0, 2.0, 1.0);
    run(&mut open, 20.0);
    assert!(beyond_the_door(&open, id) > 0.1);

    let mut shut = two_rooms();
    for y in 14..17 {
        shut.set_open(0, 30, y, false);
    }
    let id = shut.plume(at(26.0, 15.0), 20.0, 2.0, 1.0);
    run(&mut shut, 20.0);
    assert_eq!(beyond_the_door(&shut, id), 0.0);
}

#[test]
fn shutting_a_door_on_smoke_loses_none_of_it() {
    let mut air = Air::new(no_dilution(), vec![deck(60, 30, 0.0)]).unwrap();
    for y in 1..29 {
        for x in 1..59 {
            air.set_open(0, x, y, x != 30 || (14..17).contains(&y));
        }
    }
    let id = air.plume(at(30.0, 15.0), 10.0, 0.0, 1.5);
    run(&mut air, 1.0);
    let mut removed = air.take_removed(id);
    for y in 14..17 {
        air.set_open(0, 30, y, false);
    }
    removed += air.take_removed(id);
    let total = air.airborne(id) + removed;
    assert!((total - 10.0).abs() < 1e-3, "{total}");
}

#[test]
fn a_sealed_room_stays_potent_longer_than_one_open_to_a_hall() {
    // A 10×10 room at the left of a long hall; the "door" is its whole right side.
    let build = |door_open: bool| {
        let mut air = Air::new(params(), vec![deck(80, 20, 0.0)]).unwrap();
        for y in 1..19 {
            for x in 1..79 {
                let wall = x == 12 && !(door_open && (7..13).contains(&y));
                air.set_open(0, x, y, !wall);
            }
        }
        air
    };
    let mut sealed = build(false);
    let mut open = build(true);
    let a = sealed.plume(at(6.0, 10.0), 20.0, 2.0, 1.0);
    let b = open.plume(at(6.0, 10.0), 20.0, 2.0, 1.0);
    run(&mut sealed, 40.0);
    run(&mut open, 40.0);
    let (in_sealed, in_open) = (
        sealed.concentration(a, at(6.0, 10.0)),
        open.concentration(b, at(6.0, 10.0)),
    );
    assert!(in_sealed > 1.2 * in_open, "{in_sealed} vs {in_open}");
}

#[test]
fn a_scrubber_draws_smoke_in_and_removes_it() {
    let mut with = room(40, 40);
    let mut without = room(40, 40);
    with.set_vents(&[Vent {
        at: at(30.0, 20.0),
        kind: VentKind::Scrubber,
        on: true,
    }]);
    let a = with.plume(at(22.0, 20.0), 20.0, 2.0, 1.0);
    let b = without.plume(at(22.0, 20.0), 20.0, 2.0, 1.0);
    let mut removed = 0.0;
    for _ in 0..steps(30.0) {
        with.step();
        without.step();
        removed += with.take_removed(a);
    }
    assert!(
        with.airborne(a) < 0.8 * without.airborne(b),
        "{} vs {}",
        with.airborne(a),
        without.airborne(b)
    );
    let (pulled, still) = (centroid_x(&with, a), centroid_x(&without, b));
    assert!(
        pulled > still + 0.3,
        "drawn toward the grille: {pulled} vs {still}"
    );
    let accounted = with.airborne(a) + removed;
    assert!((accounted - 20.0).abs() < 1e-2, "{accounted}");
}

#[test]
fn each_scrubber_tallies_what_it_filtered() {
    let mut air = room(40, 40);
    // Index 0 is a supply vent, 1 is off, 2 sits by the smoke.
    air.set_vents(&[
        Vent {
            at: at(5.0, 5.0),
            kind: VentKind::Supply,
            on: true,
        },
        Vent {
            at: at(35.0, 35.0),
            kind: VentKind::Scrubber,
            on: false,
        },
        Vent {
            at: at(24.0, 20.0),
            kind: VentKind::Scrubber,
            on: true,
        },
    ]);
    let id = air.plume(at(22.0, 20.0), 20.0, 1.0, 1.0);
    let (mut filtered, mut removed) = (0.0, 0.0);
    for _ in 0..steps(20.0) {
        air.step();
        removed += air.take_removed(id);
        for (index, units) in air.take_filtered(id) {
            assert_eq!(index, 2, "only the live scrubber filters");
            filtered += units;
        }
    }
    assert!(filtered > 1.0, "{filtered}");
    assert!(filtered <= removed + 1e-3, "{filtered} of {removed}");
}

#[test]
fn a_scrubber_clears_smoke_from_across_the_room() {
    let mut with = room(40, 24);
    let mut without = room(40, 24);
    with.set_vents(&[Vent {
        at: at(36.0, 12.0),
        kind: VentKind::Scrubber,
        on: true,
    }]);
    // 8 m from the grille.
    let a = with.plume(at(20.0, 12.0), 20.0, 2.0, 1.0);
    let b = without.plume(at(20.0, 12.0), 20.0, 2.0, 1.0);
    run(&mut with, 30.0);
    run(&mut without, 30.0);
    assert!(
        with.airborne(a) < 0.4 * without.airborne(b),
        "{} vs {}",
        with.airborne(a),
        without.airborne(b)
    );
}

#[test]
fn a_scrubber_does_not_draw_through_a_wall() {
    let wall = |air: &mut Air| {
        for y in 1..23 {
            air.set_open(0, 30, y, false);
        }
    };
    let mut with = room(60, 24);
    let mut without = room(60, 24);
    wall(&mut with);
    wall(&mut without);
    with.set_vents(&[Vent {
        at: at(33.0, 12.0),
        kind: VentKind::Scrubber,
        on: true,
    }]);
    let a = with.plume(at(26.0, 12.0), 20.0, 2.0, 1.0);
    let b = without.plume(at(26.0, 12.0), 20.0, 2.0, 1.0);
    run(&mut with, 20.0);
    run(&mut without, 20.0);
    assert!((with.airborne(a) - without.airborne(b)).abs() < 1e-3);
    assert!((centroid_x(&with, a) - centroid_x(&without, b)).abs() < 1e-3);
}

#[test]
fn a_supply_vent_blows_smoke_away_from_itself() {
    let mut with = room(40, 40);
    let mut without = room(40, 40);
    with.set_vents(&[Vent {
        at: at(14.0, 20.0),
        kind: VentKind::Supply,
        on: true,
    }]);
    let a = with.plume(at(18.0, 20.0), 20.0, 2.0, 1.0);
    let b = without.plume(at(18.0, 20.0), 20.0, 2.0, 1.0);
    run(&mut with, 15.0);
    run(&mut without, 15.0);
    let (blown, still) = (centroid_x(&with, a), centroid_x(&without, b));
    assert!(blown > still + 0.3, "{blown} vs {still}");
}

#[test]
fn a_blast_pushes_smoke_away() {
    let mut with = room(60, 40);
    let mut without = room(60, 40);
    let a = with.plume(at(30.0, 20.0), 20.0, 0.0, 1.5);
    let b = without.plume(at(30.0, 20.0), 20.0, 0.0, 1.5);
    run(&mut with, 1.0);
    run(&mut without, 1.0);
    for _ in 0..5 {
        with.blast(at(26.0, 20.0), 4.0, 3.0);
        with.step();
        without.step();
    }
    run(&mut with, 3.0);
    run(&mut without, 3.0);
    let (pushed, still) = (centroid_x(&with, a), centroid_x(&without, b));
    assert!(pushed > still + 0.3, "{pushed} vs {still}");
}

#[test]
fn still_air_stays_still() {
    let mut air = room_with(
        Params {
            source_push: 0.0,
            ..params()
        },
        40,
        40,
    );
    let id = air.plume(at(20.0, 20.0), 10.0, 2.0, 1.0);
    run(&mut air, 10.0);
    assert!(!air.air_moving(0));
    assert_eq!(air.wind(at(20.0, 20.0)), [0.0, 0.0]);
    assert!(air.airborne(id) > 0.0);
}

#[test]
fn a_closed_box_conserves_air_mass() {
    // The margin covers the whole box, so no reservoir air is ever touched.
    let mut air = room_with(
        Params {
            active_margin: 50.0,
            ..params()
        },
        30,
        30,
    );
    air.plume(at(15.0, 15.0), 5.0, 0.0, 1.0);
    air.step();
    let before = air.air_mass(0);
    air.blast(at(12.0, 15.0), 3.0, 2.0);
    run(&mut air, 10.0);
    let after = air.air_mass(0);
    assert!(
        ((after - before) / before).abs() < 1e-3,
        "{before} then {after}"
    );
}

#[test]
fn an_idle_sim_does_no_work() {
    let mut air = room(40, 40);
    assert!(air.is_idle());
    let id = air.plume(at(20.0, 20.0), 5.0, 0.0, 1.0);
    run(&mut air, 2.0);
    assert!(air.air_moving(0));
    air.remove(id);
    air.step();
    assert!(air.is_idle());
    assert!(!air.air_moving(0));
    assert_eq!(air.layer_bbox(0), None);
}

#[test]
fn take_removes_exactly_what_it_returns() {
    let mut air = room_with(no_dilution(), 40, 40);
    let id = air.plume(at(20.0, 20.0), 10.0, 0.0, 1.0);
    run(&mut air, 2.0);
    let before = air.airborne(id);
    let taken = air.take(id, at(20.3, 19.6), 0.5);
    assert!(taken > 0.0 && taken <= 0.5);
    assert!((before - air.airborne(id) - taken).abs() < 1e-5);
    assert_eq!(
        air.take(id, at(2.0, 2.0), 1.0),
        0.0,
        "nothing to take far away"
    );
}

#[test]
fn smoke_climbs_the_stairs_between_decks() {
    let mut air = Air::new(no_dilution(), vec![deck(30, 30, 0.0), deck(30, 30, -3.6)]).unwrap();
    for layer in 0..2 {
        for y in 1..29 {
            for x in 1..29 {
                air.set_open(layer, x, y, true);
            }
        }
    }
    air.add_portal((1, 15, 15), (0, 15, 15));
    let below = [7.75, -2.0, 7.75];
    let id = air.plume(below, 10.0, 0.0, 1.0);
    let mut removed = 0.0;
    for _ in 0..steps(20.0) {
        air.step();
        removed += air.take_removed(id);
    }
    assert!(air.field(id, 0).is_some(), "smoke reached the upper deck");
    assert!(air.concentration(id, at(15.0, 15.0)) > 0.0);
    let total = air.airborne(id) + removed;
    assert!((total - 10.0).abs() < 1e-3, "{total}");
}

#[test]
fn strong_forcing_stays_finite() {
    let mut air = room(40, 40);
    let id = air.plume(at(20.0, 20.0), 50.0, 1.0, 1.0);
    for n in 0..steps(5.0) {
        air.blast(at(18.0 + (n % 5) as f32, 20.0), 6.0, 100.0);
        air.step();
    }
    let (amount, _) = air.field(id, 0).unwrap();
    assert!(amount.iter().all(|a| a.is_finite() && *a >= 0.0));
    let wind = air.wind(at(20.0, 20.0));
    assert!(wind[0].is_finite() && wind[1].is_finite());
}

#[test]
fn a_stalled_frame_catches_up_only_a_few_steps() {
    let mut air = room(20, 20);
    air.plume(at(10.0, 10.0), 1.0, 0.0, 1.0);
    assert_eq!(air.advance(1.0), air_sim::MAX_CATCHUP_STEPS);
    assert_eq!(air.advance(0.0), 0, "the backlog is dropped, not carried");
}

#[test]
fn rescaling_follows_the_authoritative_total() {
    let mut air = room(40, 40);
    let id = air.plume(at(20.0, 20.0), 10.0, 0.0, 1.0);
    run(&mut air, 2.0);
    air.rescale(id, 4.0);
    assert!((air.airborne(id) - 4.0).abs() < 1e-4);
}

/// Prints the cost of a station-sized deck full of smoke. Run with
/// `cargo test -p air_sim -- --ignored --nocapture`.
#[test]
#[ignore]
fn station_sized_grid_steps_within_budget() {
    let mut air = room(260, 134);
    // Interior walls every 30 cells with doorways, roughly like rooms.
    for x in (30..260).step_by(30) {
        for y in 1..133 {
            if !(60..64).contains(&y) {
                air.set_open(0, x, y, false);
            }
        }
    }
    air.set_vents(&[
        Vent {
            at: at(15.0, 20.0),
            kind: VentKind::Supply,
            on: true,
        },
        Vent {
            at: at(100.0, 100.0),
            kind: VentKind::Scrubber,
            on: true,
        },
    ]);
    for n in 0..8 {
        air.plume(at(15.0 + n as f32 * 30.0, 67.0), 40.0, 20.0, 1.5);
    }
    run(&mut air, 30.0);
    let start = std::time::Instant::now();
    let count = 100;
    for _ in 0..count {
        air.step();
    }
    let per_step = start.elapsed().as_secs_f64() * 1000.0 / count as f64;
    println!("station-sized grid, 8 plumes: {per_step:.3} ms per step");
    assert!(per_step < 10.0, "{per_step} ms per step");
}
