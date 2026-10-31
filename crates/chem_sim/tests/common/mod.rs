//! A conditioned chemistry oracle, not a model of machine travel or player skill.
use chem_sim::{ChemData, Kelvin, ReactionEvent, Solution, Units};

pub fn process(data: &ChemData, key: &str, scale: f64) -> (Solution, Vec<ReactionEvent>) {
    let public = data.reactions.find(key).unwrap();
    let stages: Vec<_> = data.reactions.stages(public.id).collect();
    let mut vessel = Solution::new(Units::whole(1000));
    let mut introduced = std::collections::HashSet::new();
    let mut events = Vec::new();
    for &(id, u) in &public.catalysts {
        let _ = vessel.add_profiled(id, u, 1.0, data.reagents.get(id).ph);
    }
    for stage in stages {
        let metadata = stage.stage.as_ref().unwrap();
        let feed = metadata.feed_guard.as_ref().map(|g| g.reagent);
        let mut supply = Solution::new(Units::whole(1000));
        for &(id, u) in &stage.reactants {
            if !public.reactants.iter().any(|(r, _)| *r == id) || !introduced.insert(id) {
                continue;
            }
            let amount = Units::from_f64(u.as_f64() * scale);
            let target = if feed == Some(id) {
                &mut supply
            } else {
                &mut vessel
            };
            assert!(target
                .add_profiled(id, amount, 1.0, data.reagents.get(id).ph)
                .is_zero());
        }
        for _ in 0..100_000 {
            let temperature = stage
                .min_temp
                .map(|t| t.0 + 0.1)
                .unwrap_or(293.15)
                .min(stage.max_temp.map_or(f32::MAX, |t| t.0));
            supply.temperature = Kelvin(temperature);
            if !supply.is_empty() {
                let _ = supply.transfer_to(&mut vessel, Units::from_f64(0.05));
            }
            vessel.temperature = Kelvin(temperature);
            if let Some(ph) = stage
                .optimal_ph
                .or(stage.min_ph.map(|p| (p + stage.max_ph.unwrap_or(p)) * 0.5))
            {
                vessel.shift_ph(ph - vessel.ph());
            }
            let report = chem_sim::resolve_step(&mut vessel, &data.reactions, 0.1);
            assert!(!report.hit_iteration_cap, "{key}: {report:?}");
            assert!(
                !report
                    .effects
                    .iter()
                    .any(|e| matches!(e, chem_sim::ReactionEffect::Explosion(_))),
                "{key}: {report:?}"
            );
            events.extend(report.events);
            if supply.is_empty() && stage.max_scale(&vessel).is_none() {
                break;
            }
        }
        assert!(supply.is_empty(), "{key}: feed could not finish");
        assert!(stage.max_scale(&vessel).is_none(), "{key}: phase stalled");
    }
    (vessel, events)
}
