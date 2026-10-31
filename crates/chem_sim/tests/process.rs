mod common;
use chem_sim::*;
fn data() -> ChemData {
    ChemData::from_ron(
        include_str!("../../../assets/data/chem.reagents.ron"),
        include_str!("../../../assets/data/chem.reactions.ron"),
    )
    .unwrap()
}

#[test]
fn all_staged_methods_have_a_physical_path_and_one_public_completion() {
    let d = data();
    let staged: Vec<_> = d
        .reactions
        .iter()
        .filter(|r| matches!(r.process, ReactionProcess::Staged))
        .collect();
    assert_eq!(staged.len(), 11);
    assert_eq!(d.reactions.len(), 164);
    assert_eq!(d.reactions.recipe_count(), 147);
    for r in staged {
        let (s, events) = common::process(&d, &r.key, 5.0);
        let &(product, ratio) = r.products.first().unwrap();
        assert!(
            s.volume_of(product) > Units::ZERO,
            "{} did not finish: {s:?}",
            r.key
        );
        assert!(
            s.volume_of(product) <= ratio * 5,
            "{} created extra yield",
            r.key
        );
        assert!(
            events.iter().any(|e| e.reaction == r.id),
            "{} never reported completion",
            r.key
        );
        assert!(
            events.iter().all(|e| e.reaction == r.id),
            "private phases leaked as recipes"
        );
        for &(c, u) in &r.catalysts {
            assert_eq!(s.volume_of(c), u, "{} consumed a catalyst", r.key);
        }
    }
}

#[test]
fn saline_measured_feed_has_a_clear_quality_advantage_without_changing_yield() {
    let d = data();
    let sugar = d.reagent("sugar");
    let saline = d.reagent("saline_glucose");
    let make = || {
        let mut s = Solution::new(Units::whole(100));
        for (key, u) in [("saltwater", 25.0), ("water", 12.5)] {
            let _ = s.add_profiled(d.reagent(key), Units::from_f64(u), 0.8, 7.0);
        }
        s
    };
    let mut controlled = make();
    let mut source = Solution::new(Units::whole(50));
    let _ = source.add_profiled(sugar, Units::from_f64(12.5), 0.8, 7.0);
    let mut flow = MeteredFlow {
        rate: 2.0,
        target: Some(Units::from_f64(12.5)),
        running: true,
        ..Default::default()
    };
    for _ in 0..65 {
        flow.step(&mut source, &mut controlled, 0.1);
        resolve_step(&mut controlled, &d.reactions, 0.1);
    }
    let mut dumped = make();
    let _ = dumped.add_profiled(sugar, Units::from_f64(12.5), 0.8, 7.0);
    for _ in 0..100 {
        resolve_step(&mut dumped, &d.reactions, 0.1);
    }
    assert_eq!(controlled.volume_of(saline), Units::whole(50));
    assert_eq!(dumped.volume_of(saline), Units::whole(50));
    assert!((controlled.purity_of(saline) - 0.8).abs() < 0.001);
    assert!(dumped.purity_of(saline) < 0.7, "dumping lost no quality");
    assert_eq!(controlled.total_volume(), Units::whole(50));
}

#[test]
fn unfinished_material_survives_transfer_and_reload_without_finishing() {
    let d = data();
    let mut s = Solution::new(Units::whole(100));
    let id = d.reagent("synthflesh_unfinished");
    let _ = s.add_profiled(id, Units::whole(15), 0.8, 7.0);
    let encoded = postcard::to_stdvec(&s).unwrap();
    let mut restored: Solution = postcard::from_bytes(&encoded).unwrap();
    resolve_step(&mut restored, &d.reactions, 0.1);
    assert_eq!(restored.volume_of(id), Units::whole(15));
    let mut other = Solution::new(Units::whole(100));
    restored.transfer_to(&mut other, Units::whole(5));
    assert_eq!(other.volume_of(id), Units::whole(5));
    assert_eq!(other.purity_of(id), 0.8);
    other.temperature = Kelvin(330.0);
    for _ in 0..100 {
        resolve_step(&mut other, &d.reactions, 0.1);
    }
    assert_eq!(other.volume_of(d.reagent("synthflesh")), Units::ZERO);
    other.temperature = Kelvin(300.0);
    for _ in 0..10 {
        resolve_step(&mut other, &d.reactions, 0.1);
    }
    assert!(other.volume_of(d.reagent("synthflesh")) > Units::ZERO);
}

#[test]
fn staged_heat_and_detonation_are_published_before_completion() {
    let d = data();
    let mut s = Solution::new(Units::whole(100));
    for (key, u) in [
        ("pentaerythritol", 10),
        ("acetone", 10),
        ("nitric_acid", 1),
        ("stabilizing_agent", 1),
    ] {
        let _ = s.add_profiled(d.reagent(key), Units::whole(u), 1.0, 7.0);
    }
    s.temperature = Kelvin(440.0);
    s.shift_ph(7.0 - s.ph());
    let mut report = resolve_step(&mut s, &d.reactions, 0.1);
    assert!(s.temperature.0 > 440.0);
    assert!(report.events.is_empty());
    let immediate = report.take_material_report();
    assert!(immediate
        .effects
        .iter()
        .any(|e| matches!(e, ReactionEffect::Heat(_))));
    assert!(report.effects.is_empty());
    s.temperature = Kelvin(451.0);
    let mut report = resolve_step(&mut s, &d.reactions, 0.1);
    let immediate = report.take_material_report();
    assert!(immediate
        .effects
        .iter()
        .any(|e| matches!(e, ReactionEffect::Explosion(_))));
    assert!(s.is_empty());
    assert!(immediate.production.is_empty());
}

#[test]
fn high_quality_timed_routes_never_spend_the_other_half_on_the_inverse() {
    let d = data();
    for (good, bad) in [("aranesp", "epoetin_alfa"), ("happiness", "sadness")] {
        let r = d.reactions.find(good).unwrap();
        let mut s = Solution::new(Units::whole(100));
        for &(id, u) in &r.reactants {
            let _ = s.add_profiled(id, u * 5, 1.0, 7.0);
        }
        for &(id, u) in &r.catalysts {
            let _ = s.add_profiled(id, u, 1.0, 7.0);
        }
        s.temperature = r.min_temp.unwrap_or(Kelvin::AMBIENT);
        s.shift_ph(r.optimal_ph.unwrap_or(7.0) - s.ph());
        for _ in 0..500 {
            s.shift_ph(r.optimal_ph.unwrap_or(7.0) - s.ph());
            resolve_step(&mut s, &d.reactions, 0.1);
        }
        assert_eq!(
            s.volume_of(d.reagent(bad)),
            Units::ZERO,
            "{good} leaked inverse"
        );
        assert!(s.volume_of(d.reagent(good)) > Units::ZERO);
    }
}
