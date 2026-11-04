//! Persistent manufacture and downstream-use evidence, independent of recipe discovery.
use super::Knowledge;
use crate::{
    chem_data::ChemDb,
    containers::{Container, LoadedBy},
    machines::ReactionsFired,
    radio::{RadioEntry, RadioLog},
};
use bevy::prelude::*;
use chem_sim::{ChemData, ReagentId, Units};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mastery {
    pub manufactured: BTreeSet<String>,
    pub downstream: BTreeMap<String, u8>,
    pub practice: BTreeMap<String, u32>,
    pub heated_batches: u32,
    /// Fitted to every bench (`bench::fit_purchased_modules`); each sells once.
    pub purchased_modules: BTreeSet<usize>,
}
impl Mastery {
    pub fn count(&self) -> usize {
        self.downstream.values().filter(|n| **n >= 3).count()
    }
    pub fn progress(&self, key: &str) -> u8 {
        self.downstream.get(key).copied().unwrap_or(0).min(3)
    }
    pub fn is_mastered(&self, key: &str) -> bool {
        self.progress(key) >= 3
    }
    pub fn module_available(&self, kind: crate::bench::BenchModuleKind) -> bool {
        use crate::bench::BenchModuleKind::*;
        match kind {
            HeatPlate => {
                self.practice.get("saline_glucose").copied().unwrap_or(0)
                    + self.practice.get("stabilizing_agent").copied().unwrap_or(0)
                    >= 2
            }
            DosingPump => self.count() >= 1,
            CoolingCoil => self.heated_batches >= 2,
            DualFeed => self.count() >= 3 && self.practice.len() >= 2,
        }
    }
}

/// One public method can earn one credit per physical vessel charge. Emptying
/// clears the marker; pumping, scanning, splitting and reconnecting do not.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ManufacturingBatch {
    pub methods: BTreeMap<String, BatchEvidence>,
    #[serde(default)]
    pub announced: BTreeSet<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BatchEvidence {
    pub produced: Units,
    pub clean: Units,
    pub high_quality: Units,
    pub consumed: BTreeMap<String, Units>,
    pub catalysts: BTreeMap<String, Units>,
    pub credited: bool,
    pub practice_credited: bool,
}

pub fn candidate(data: &ChemData, reagent: ReagentId) -> bool {
    let r = data.reagents.get(reagent);
    !r.dispensable
        && !r.material.residue
        && data
            .reactions
            .producer_of(reagent)
            .is_some_and(|p| !p.residue && !p.material_only)
        && (data.reactions.iter().any(|r| {
            !r.residue
                && !r.material_only
                && r.reactants
                    .iter()
                    .chain(&r.catalysts)
                    .any(|(id, _)| *id == reagent)
        }) || r.key == "pyrosium")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_manufacture(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut knowledge: ResMut<Knowledge>,
    mut events: MessageReader<ReactionsFired>,
    batches: Query<&ManufacturingBatch>,
    loaded: Query<&LoadedBy>,
    machines: Query<&crate::machines::Machine>,
    chemists: Query<(), With<crate::player::Chemist>>,
    mut radio: ResMut<RadioLog>,
) {
    let previously_available =
        crate::bench::BenchModuleKind::ALL.map(|m| knowledge.mastery.module_available(m));
    let mut pending = BTreeMap::<Entity, ManufacturingBatch>::new();
    for event in events.read() {
        if event.manufacture.is_empty()
            || event
                .source
                .is_some_and(|s| s.owner.is_some_and(|a| !chemists.contains(a)))
        {
            continue;
        }
        let player_made = loaded
            .get(event.container)
            .is_ok_and(|l| l.0.iter().any(|a| chemists.contains(*a)))
            || machines
                .get(event.container)
                .is_ok_and(|m| m.in_use_by.is_some_and(|a| chemists.contains(a)));
        if !player_made {
            continue;
        }
        let ledger = pending.entry(event.container).or_insert_with(|| {
            batches
                .get(event.container)
                .map_or_else(|_| ManufacturingBatch::default(), |b| b.clone())
        });
        for p in &event.manufacture {
            let recipe = db.reactions.get(p.reaction);
            if (recipe.residue && recipe.key != "pyrosium_heating")
                || recipe.material_only
                || !p.successful
            {
                continue;
            }
            let Some(&(product, _)) = recipe.products.first() else {
                continue;
            };
            let made = p
                .products
                .iter()
                .find_map(|(id, u)| (*id == product).then_some(*u))
                .unwrap_or(Units::ZERO);
            if !made.is_positive() {
                continue;
            }
            let e = ledger.methods.entry(recipe.key.clone()).or_default();
            e.produced += made;
            if p.purity + 0.000001 >= 0.5 {
                e.clean += made;
            }
            if p.purity + 0.000001 >= 0.7 {
                e.high_quality += made;
            }
            for &(id, u) in &p.consumed {
                *e.consumed
                    .entry(db.reagents.get(id).key.clone())
                    .or_default() += u;
            }
            for &(id, u) in &p.catalysts {
                let slot = e
                    .catalysts
                    .entry(db.reagents.get(id).key.clone())
                    .or_default();
                *slot = (*slot).max(u);
            }
            if e.produced >= Units::whole(5)
                && candidate(&db, product)
                && !knowledge
                    .mastery
                    .manufactured
                    .contains(&db.reagents.get(product).key)
            {
                knowledge
                    .mastery
                    .manufactured
                    .insert(db.reagents.get(product).key.clone());
            }
            if !e.credited && e.clean >= Units::whole(5) {
                e.credited = true;
                for (ingredient, amount) in e.consumed.iter().chain(&e.catalysts) {
                    let Some(id) = db.reagents.id_of(ingredient) else {
                        continue;
                    };
                    let minimum = recipe
                        .catalysts
                        .iter()
                        .find_map(|(r, u)| (*r == id).then_some(*u))
                        .unwrap_or(Units::ONE);
                    if *amount < minimum
                        || !candidate(&db, id)
                        || !knowledge.mastery.manufactured.contains(ingredient)
                    {
                        continue;
                    }
                    let count = knowledge
                        .mastery
                        .downstream
                        .entry(ingredient.clone())
                        .or_default();
                    if *count < 3 {
                        *count += 1;
                        if *count == 3 {
                            let name = &db.reagents.get(id).name;
                            radio.push(RadioEntry::new(
                                crate::radio::RadioChannel::Lab,
                                if knowledge.mastery.count()
                                    <= crate::machines::tanks::TANK_BAYS as usize
                                {
                                    format!(
                                        "{name} mastered. Another stock tank available from \
                                         Tech Lindqvist."
                                    )
                                } else {
                                    format!("{name} mastered.")
                                },
                            ));
                        }
                    }
                }
            }
            let staged = matches!(recipe.process, chem_sim::ReactionProcess::Staged);
            let practice_min =
                if recipe.key == "saline_glucose" || recipe.key == "stabilizing_agent" {
                    10
                } else {
                    5
                };
            if staged && !e.practice_credited && e.high_quality >= Units::whole(practice_min) {
                e.practice_credited = true;
                *knowledge
                    .mastery
                    .practice
                    .entry(recipe.key.clone())
                    .or_default() += 1;
                if db
                    .reactions
                    .stages(recipe.id)
                    .any(|r| r.min_temp.is_some_and(|t| t.0 > 293.15))
                {
                    knowledge.mastery.heated_batches += 1;
                }
            }
        }
    }
    for (entity, ledger) in pending {
        commands.entity(entity).insert(ledger);
    }
    for module in crate::bench::BenchModuleKind::ALL {
        if !previously_available[module.index()] && knowledge.mastery.module_available(module) {
            radio.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    format!("{} available from Tech Lindqvist.", module.label()),
                )
                .positive(),
            );
        }
    }
    // Clear only when the physical charge is empty, including idle reservoirs.
    // Deferring a clear until the next frame also closes out its final receipts.
}

#[allow(clippy::type_complexity)]
pub(super) fn clear_empty_batches(
    mut commands: Commands,
    batches: Query<
        (Entity, Option<&Container>, Option<&crate::machines::Buffer>),
        With<ManufacturingBatch>,
    >,
) {
    for (e, c, b) in &batches {
        if c.is_some_and(|c| c.solution.is_empty()) || b.is_some_and(|b| b.0.is_empty()) {
            commands.entity(e).remove::<ManufacturingBatch>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_replicon::prelude::ClientId;
    fn app() -> (App, Entity) {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let mut app = App::new();
        app.insert_resource(Knowledge::new(&data))
            .insert_resource(ChemDb(data))
            .init_resource::<RadioLog>()
            .add_message::<ReactionsFired>()
            .add_systems(Update, (record_manufacture, clear_empty_batches).chain());
        let actor = app
            .world_mut()
            .spawn(crate::player::Chemist {
                client: ClientId::Server,
            })
            .id();
        (app, actor)
    }
    fn charge(app: &mut App, actor: Entity) -> Entity {
        let mut c = Container::new(crate::containers::ContainerKind::LargeBeaker);
        let water = app.world().resource::<ChemDb>().reagent("water");
        let _ = c.solution.add(water, Units::ONE);
        app.world_mut().spawn((c, LoadedBy(vec![actor]))).id()
    }
    fn receipt(
        app: &mut App,
        container: Entity,
        key: &str,
        product_units: f64,
        purity: f32,
        success: bool,
    ) {
        let d = app.world().resource::<ChemDb>();
        let r = d.reactions.find(key).unwrap();
        let scale = product_units / r.products[0].1.as_f64();
        let p = chem_sim::ProductionEvent {
            reaction: r.id,
            consumed: r
                .reactants
                .iter()
                .map(|(id, u)| (*id, Units::from_f64(u.as_f64() * scale)))
                .collect(),
            catalysts: r.catalysts.clone(),
            products: vec![(r.products[0].0, Units::from_f64(product_units))],
            purity,
            successful: success,
        };
        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: vec![p],
            source: None,
            reactions: vec![],
            container,
            effects: vec![],
            distinct_reagents: 0,
        });
        app.update();
    }
    #[test]
    fn exactly_three_downstream_batches_master_an_ingredient() {
        let (mut app, actor) = app();
        let first = charge(&mut app, actor);
        receipt(&mut app, first, "bicaridine", 6.0, 0.8, true);
        for n in 1..=3 {
            let vessel = charge(&mut app, actor);
            // Pump quanta count as one public-method batch, with one credit.
            for _ in 0..60 {
                receipt(&mut app, vessel, "synthflesh", 0.1, 0.8, true);
            }
            assert_eq!(
                app.world()
                    .resource::<Knowledge>()
                    .mastery
                    .progress("bicaridine"),
                n
            );
            receipt(&mut app, vessel, "synthflesh", 6.0, 0.8, true);
            assert_eq!(
                app.world()
                    .resource::<Knowledge>()
                    .mastery
                    .progress("bicaridine"),
                n
            );
        }
        let d = app.world().resource::<ChemDb>();
        let k = app.world().resource::<Knowledge>();
        assert!(k.mastery.is_mastered("bicaridine"));
        assert!(
            !k.is_reagent_unlocked(d, d.reagent("bicaridine")),
            "mastered stock comes from a tank, never from nothing"
        );
        assert!(
            !k.mastery.is_mastered("synthflesh"),
            "a finished medicine with no downstream recipe was mastered"
        );
        let text = ron::to_string(&k.to_save(d)).unwrap();
        let restored = Knowledge::from_save(d, ron::from_str(&text).unwrap());
        assert_eq!(restored.mastery, k.mastery);
    }
    #[test]
    fn scans_failed_batches_and_npc_production_cannot_earn_mastery() {
        let (mut app, actor) = app();
        let vessel = charge(&mut app, actor);
        receipt(&mut app, vessel, "bicaridine", 10.0, 1.0, false);
        assert!(!app
            .world()
            .resource::<Knowledge>()
            .mastery
            .manufactured
            .contains("bicaridine"));
        app.world_mut().entity_mut(vessel).remove::<LoadedBy>();
        receipt(&mut app, vessel, "bicaridine", 10.0, 1.0, true);
        assert!(!app
            .world()
            .resource::<Knowledge>()
            .mastery
            .manufactured
            .contains("bicaridine"));
        let r = app
            .world()
            .resource::<ChemDb>()
            .reactions
            .find("bicaridine")
            .unwrap()
            .id;
        app.world_mut().write_message(ReactionsFired {
            chime: true,
            manufacture: vec![],
            source: None,
            reactions: vec![r],
            container: vessel,
            effects: vec![],
            distinct_reagents: 0,
        });
        app.update();
        assert!(app
            .world()
            .resource::<Knowledge>()
            .mastery
            .downstream
            .is_empty());
    }
    #[test]
    fn batch_credit_survives_reload_and_clears_only_when_the_charge_empties() {
        let (mut app, actor) = app();
        let proof = charge(&mut app, actor);
        receipt(&mut app, proof, "bicaridine", 6.0, 0.8, true);
        let vessel = charge(&mut app, actor);
        receipt(&mut app, vessel, "synthflesh", 6.0, 0.8, true);
        let encoded =
            ron::to_string(app.world().get::<ManufacturingBatch>(vessel).unwrap()).unwrap();
        app.world_mut()
            .entity_mut(vessel)
            .remove::<ManufacturingBatch>();
        app.world_mut()
            .entity_mut(vessel)
            .insert(ron::from_str::<ManufacturingBatch>(&encoded).unwrap());
        receipt(&mut app, vessel, "synthflesh", 6.0, 0.8, true);
        assert_eq!(
            app.world()
                .resource::<Knowledge>()
                .mastery
                .progress("bicaridine"),
            1
        );
        app.world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution
            .clear();
        app.update();
        assert!(app.world().get::<ManufacturingBatch>(vessel).is_none());
        let water = app.world().resource::<ChemDb>().reagent("water");
        let _ = app
            .world_mut()
            .get_mut::<Container>(vessel)
            .unwrap()
            .solution
            .add(water, Units::ONE);
        receipt(&mut app, vessel, "synthflesh", 6.0, 0.8, true);
        assert_eq!(
            app.world()
                .resource::<Knowledge>()
                .mastery
                .progress("bicaridine"),
            2
        );
    }
    #[test]
    fn catalyst_use_and_useful_pyrosium_heating_qualify_without_consuming_the_catalyst() {
        let (mut app, actor) = app();
        let a = charge(&mut app, actor);
        receipt(&mut app, a, "exotic_stabilizer", 6.0, 1.0, true);
        let b = charge(&mut app, actor);
        receipt(&mut app, b, "tatp", 6.0, 1.0, true);
        assert_eq!(
            app.world()
                .resource::<Knowledge>()
                .mastery
                .progress("exotic_stabilizer"),
            1
        );
        let p = charge(&mut app, actor);
        receipt(&mut app, p, "pyrosium", 6.0, 1.0, true);
        let heat = charge(&mut app, actor);
        receipt(&mut app, heat, "pyrosium_heating", 6.0, 1.0, true);
        assert_eq!(
            app.world()
                .resource::<Knowledge>()
                .mastery
                .progress("pyrosium"),
            1
        );
    }
    #[test]
    fn equipment_practice_requires_the_authored_volume_and_quality() {
        let (mut app, actor) = app();
        let a = charge(&mut app, actor);
        receipt(&mut app, a, "saline_glucose", 9.0, 0.8, true);
        assert!(!app
            .world()
            .resource::<Knowledge>()
            .mastery
            .module_available(crate::bench::BenchModuleKind::HeatPlate));
        receipt(&mut app, a, "saline_glucose", 1.0, 0.8, true);
        let b = charge(&mut app, actor);
        receipt(&mut app, b, "stabilizing_agent", 10.0, 0.6, true);
        assert!(!app
            .world()
            .resource::<Knowledge>()
            .mastery
            .module_available(crate::bench::BenchModuleKind::HeatPlate));
        let c = charge(&mut app, actor);
        receipt(&mut app, c, "stabilizing_agent", 10.0, 0.8, true);
        assert!(app
            .world()
            .resource::<Knowledge>()
            .mastery
            .module_available(crate::bench::BenchModuleKind::HeatPlate));
    }
    #[test]
    fn categories_do_not_determine_ingredient_mastery() {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        assert!(candidate(&data, data.reagent("bicaridine")));
        assert!(candidate(&data, data.reagent("exotic_stabilizer")));
        assert!(!candidate(&data, data.reagent("sugar")));
        assert!(!candidate(&data, data.reagent("slime_jelly")));
    }
    #[test]
    fn old_progress_defaults_and_purchase_gates_do_not_form_a_circle() {
        let mut m = Mastery::default();
        assert!(!m.module_available(crate::bench::BenchModuleKind::HeatPlate));
        m.practice.insert("saline_glucose".into(), 2);
        assert!(m.module_available(crate::bench::BenchModuleKind::HeatPlate));
        m.heated_batches = 2;
        assert!(m.module_available(crate::bench::BenchModuleKind::CoolingCoil));
    }
}
