//! Recipe mastery earned by supplying the lab, with manual manufacture as proof.
use super::Knowledge;
use crate::{
    chem_data::ChemDb,
    containers::{Container, LoadedBy},
    machines::ReactionsFired,
    radio::{RadioEntry, RadioLog},
};
use bevy::prelude::*;
use chem_sim::{ChemData, Reaction, ReagentId, Units};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mastery {
    #[serde(default)]
    pub made_recipes: BTreeSet<String>,
    #[serde(default)]
    progress: BTreeMap<String, u8>,
    /// Legacy manufacturing proof, keyed by primary product rather than method.
    pub manufactured: BTreeSet<String>,
    /// Legacy ingredient mastery. Kept as a floor for earned bench eligibility.
    pub downstream: BTreeMap<String, u8>,
    pub practice: BTreeMap<String, u32>,
    pub heated_batches: u32,
    /// Fitted to every bench (`bench::fit_purchased_modules`); each sells once.
    pub purchased_modules: BTreeSet<usize>,
}
impl Mastery {
    fn bench_mastery_count(&self) -> usize {
        let recipes = self.progress.values().filter(|&&n| n >= 100).count();
        let legacy = self.downstream.values().filter(|&&n| n >= 3).count();
        recipes.max(legacy)
    }

    pub fn progress(&self, key: &str) -> u8 {
        self.progress.get(key).copied().unwrap_or(0).min(100)
    }

    pub fn is_mastered(&self, key: &str) -> bool {
        self.progress(key) == 100
    }

    pub(super) fn restore_proof(&mut self, data: &ChemData) {
        self.made_recipes.extend(
            self.manufactured
                .iter()
                .filter_map(|product| data.reagents.id_of(product))
                .filter_map(|product| recipe_for(data, product))
                .map(|recipe| recipe.key.clone()),
        );
        self.made_recipes.extend(
            self.practice
                .iter()
                .filter(|(_, batches)| **batches > 0)
                .filter_map(|(method, _)| data.reactions.find(method))
                .filter(|recipe| eligible(data, recipe))
                .map(|recipe| recipe.key.clone()),
        );
        self.progress.retain(|key, _| {
            data.reactions
                .find(key)
                .is_some_and(|recipe| eligible(data, recipe))
        });
    }

    pub fn module_available(&self, kind: crate::bench::BenchModuleKind) -> bool {
        use crate::bench::BenchModuleKind::*;
        match kind {
            HeatPlate => {
                self.practice.get("saline_glucose").copied().unwrap_or(0)
                    + self.practice.get("stabilizing_agent").copied().unwrap_or(0)
                    >= 2
            }
            DosingPump => self.bench_mastery_count() >= 1,
            CoolingCoil => self.heated_batches >= 2,
            DualFeed => self.bench_mastery_count() >= 3 && self.practice.len() >= 2,
        }
    }
}

/// Bench practice and the completion chime are tracked per physical charge.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ManufacturingBatch {
    pub methods: BTreeMap<String, BatchEvidence>,
    #[serde(default)]
    pub announced: BTreeSet<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchEvidence {
    /// Positive production in an older world save proves the method was made.
    pub produced: Units,
    pub high_quality: Units,
    pub practice_credited: bool,
}

pub(crate) fn recipe_for(data: &ChemData, reagent: ReagentId) -> Option<&Reaction> {
    if reagent.index() >= data.reagents.len() {
        return None;
    }
    let r = data.reagents.get(reagent);
    if r.dispensable || r.material.residue {
        return None;
    }
    data.reactions
        .producer_of(reagent)
        .filter(|recipe| !recipe.residue && !recipe.material_only)
}

pub(crate) fn eligible(data: &ChemData, recipe: &Reaction) -> bool {
    recipe.products.first().is_some_and(|&(product, _)| {
        recipe_for(data, product).is_some_and(|producer| producer.id == recipe.id)
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Contribution {
    Order,
    Donation,
}

impl Contribution {
    pub(crate) const fn points(self) -> u8 {
        match self {
            Self::Order => 20,
            Self::Donation => 10,
        }
    }
}

impl Knowledge {
    /// One contribution visits each known method at most once, even when
    /// several products or branches need the same input.
    pub(crate) fn credit_mastery(
        &mut self,
        data: &ChemData,
        supplied: impl IntoIterator<Item = ReagentId>,
        contribution: Contribution,
    ) -> Vec<RadioEntry> {
        let before = crate::bench::BenchModuleKind::ALL.map(|m| self.mastery.module_available(m));
        let mut remaining: Vec<_> = supplied.into_iter().collect();
        let mut visited = BTreeSet::new();
        let mut unlocked = Vec::new();
        while let Some(reagent) = remaining.pop() {
            let Some(recipe) = recipe_for(data, reagent) else {
                continue;
            };
            if !self.is_known(recipe.id) || !visited.insert(recipe.id) {
                continue;
            }
            remaining.extend(
                recipe
                    .reactants
                    .iter()
                    .chain(&recipe.catalysts)
                    .map(|&(id, _)| id),
            );
            if self.mastery.made_recipes.contains(&recipe.key) {
                let percent = self.mastery.progress.entry(recipe.key.clone()).or_default();
                if *percent < 100 {
                    *percent = (*percent + contribution.points()).min(100);
                    if *percent == 100 {
                        unlocked.push(data.reagents.get(reagent).name.as_str());
                    }
                }
            }
        }
        let mut notices = Vec::new();
        if !unlocked.is_empty() {
            unlocked.sort_unstable();
            notices.push(
                RadioEntry::new(
                    crate::radio::RadioChannel::Lab,
                    format!(
                        "Mastered {}. Available at the ChemMaster.",
                        unlocked.join(", ")
                    ),
                )
                .positive(),
            );
        }
        notices.extend(module_notices(&self.mastery, before));
        notices
    }
}

fn module_notices(
    mastery: &Mastery,
    before: [bool; crate::bench::BenchModuleKind::ALL.len()],
) -> impl Iterator<Item = RadioEntry> + '_ {
    crate::bench::BenchModuleKind::ALL
        .into_iter()
        .filter(move |&module| !before[module.index()] && mastery.module_available(module))
        .map(|module| {
            RadioEntry::new(
                crate::radio::RadioChannel::Lab,
                format!("{} available from Tech Lindqvist.", module.label()),
            )
            .positive()
        })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_manufacture(
    mut commands: Commands,
    db: Res<ChemDb>,
    mut knowledge: ResMut<Knowledge>,
    mut events: MessageReader<ReactionsFired>,
    batches: Query<&ManufacturingBatch>,
    restored: Query<&ManufacturingBatch, Added<ManufacturingBatch>>,
    loaded: Query<&LoadedBy>,
    machines: Query<&crate::machines::Machine>,
    chemists: Query<(), With<crate::player::Chemist>>,
    mut radio: ResMut<RadioLog>,
) {
    for batch in &restored {
        for (key, evidence) in &batch.methods {
            if evidence.produced.is_positive()
                && db
                    .reactions
                    .find(key)
                    .is_some_and(|recipe| eligible(&db, recipe))
                && !knowledge.mastery.made_recipes.contains(key)
            {
                knowledge.mastery.made_recipes.insert(key.clone());
            }
        }
    }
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
        for p in &event.manufacture {
            let recipe = db.reactions.get(p.reaction);
            if recipe.residue || recipe.material_only || !p.successful {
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
            if eligible(&db, recipe) && !knowledge.mastery.made_recipes.contains(&recipe.key) {
                knowledge.mastery.made_recipes.insert(recipe.key.clone());
            }
            if !matches!(recipe.process, chem_sim::ReactionProcess::Staged)
                || p.purity + 0.000001 < 0.7
            {
                continue;
            }
            let ledger = pending
                .entry(event.container)
                .or_insert_with(|| batches.get(event.container).cloned().unwrap_or_default());
            let e = ledger.methods.entry(recipe.key.clone()).or_default();
            e.high_quality += made;
            let practice_min =
                if recipe.key == "saline_glucose" || recipe.key == "stabilizing_agent" {
                    10
                } else {
                    5
                };
            if !e.practice_credited && e.high_quality >= Units::whole(practice_min) {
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
    for entry in module_notices(&knowledge.mastery, previously_available) {
        radio.push(entry);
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
    fn four_orders_and_two_donations_master_the_product_and_its_precursor() {
        let (mut app, actor) = app();
        let vessel = charge(&mut app, actor);
        receipt(&mut app, vessel, "inaprovaline", 6.0, 0.8, true);
        receipt(&mut app, vessel, "bicaridine", 6.0, 0.8, true);
        app.world_mut()
            .resource_scope(|world, mut knowledge: Mut<Knowledge>| {
                let db = world.resource::<ChemDb>();
                let product = db.reagent("bicaridine");
                let input = db.reagent("inaprovaline");
                knowledge.learn(db.reactions.find("bicaridine").unwrap().id);
                knowledge.learn(db.reactions.find("inaprovaline").unwrap().id);
                for (contribution, expected) in [
                    (Contribution::Order, 20),
                    (Contribution::Order, 40),
                    (Contribution::Donation, 50),
                    (Contribution::Order, 70),
                    (Contribution::Order, 90),
                    (Contribution::Donation, 100),
                ] {
                    let notices =
                        knowledge.credit_mastery(db, [product, product, input], contribution);
                    assert_eq!(knowledge.mastery.progress("bicaridine"), expected);
                    assert_eq!(knowledge.mastery.progress("inaprovaline"), expected);
                    assert_eq!(knowledge.is_reagent_unlocked(db, product), expected == 100);
                    if expected < 100 {
                        assert!(notices.is_empty());
                    } else {
                        assert_eq!(
                            notices.len(),
                            2,
                            "mastery and the Dosing Pump are announced"
                        );
                    }
                }
                assert!(knowledge
                    .credit_mastery(db, [product], Contribution::Order)
                    .is_empty());
                let save = knowledge.to_save(db);
                let disk = ron::to_string(&save).unwrap();
                let restored = Knowledge::from_save(db, ron::from_str(&disk).unwrap());
                assert_eq!(restored.mastery, knowledge.mastery);
            });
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
            .made_recipes
            .contains("bicaridine"));
        app.world_mut().entity_mut(vessel).remove::<LoadedBy>();
        receipt(&mut app, vessel, "bicaridine", 10.0, 1.0, true);
        assert!(!app
            .world()
            .resource::<Knowledge>()
            .mastery
            .made_recipes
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
            .made_recipes
            .is_empty());
    }
    #[test]
    fn saved_bench_evidence_proves_the_method_and_prevents_repeated_practice() {
        let (mut app, actor) = app();
        let vessel = charge(&mut app, actor);
        let encoded = r#"(methods:{"synthflesh":(produced:6,clean:6,high_quality:6,credited:true,practice_credited:true)})"#;
        app.world_mut()
            .entity_mut(vessel)
            .insert(ron::from_str::<ManufacturingBatch>(&encoded).unwrap());
        receipt(&mut app, vessel, "synthflesh", 6.0, 0.8, true);
        let mastery = &app.world().resource::<Knowledge>().mastery;
        assert!(mastery.made_recipes.contains("synthflesh"));
        assert!(mastery.practice.is_empty());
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
                .practice
                .get("synthflesh"),
            Some(&1)
        );
    }
    #[test]
    fn a_known_catalyst_counts_after_it_is_made_even_if_the_product_is_unproven() {
        let (mut app, actor) = app();
        let vessel = charge(&mut app, actor);
        receipt(&mut app, vessel, "stabilizing_agent", 1.0, 0.8, true);
        app.world_mut()
            .resource_scope(|world, mut knowledge: Mut<Knowledge>| {
                let db = world.resource::<ChemDb>();
                let product = db.reagent("sorium");
                knowledge.learn(db.reactions.find("sorium").unwrap().id);
                knowledge.credit_mastery(db, [product], Contribution::Order);
                assert_eq!(knowledge.mastery.progress("stabilizing_agent"), 0);
                knowledge.learn(db.reactions.find("stabilizing_agent").unwrap().id);
                knowledge.credit_mastery(db, [product], Contribution::Order);
                assert_eq!(knowledge.mastery.progress("stabilizing_agent"), 20);
                assert_eq!(knowledge.mastery.progress("sorium"), 0);
            });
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
    fn finished_recipes_and_precursors_are_eligible_for_mastery() {
        let data = ChemData::from_ron(
            include_str!("../../assets/data/chem.reagents.ron"),
            include_str!("../../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        assert!(recipe_for(&data, data.reagent("bicaridine")).is_some());
        assert!(recipe_for(&data, data.reagent("synthflesh")).is_some());
        assert!(recipe_for(&data, data.reagent("sugar")).is_none());
        assert!(recipe_for(&data, data.reagent("slime_jelly")).is_none());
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

    #[test]
    fn old_manufacture_and_module_eligibility_do_not_grant_recipe_progress() {
        let (app, _) = app();
        let db = app.world().resource::<ChemDb>();
        let old = r#"(known:["bicaridine", "stabilizing_agent"],mastery:(manufactured:["bicaridine"],downstream:{"bicaridine":3,"kelotane":3,"inaprovaline":3},practice:{"saline_glucose":1,"stabilizing_agent":1},heated_batches:0,purchased_modules:[0]))"#;
        let knowledge = Knowledge::from_save(db, ron::from_str(old).unwrap());
        assert!(knowledge.mastery.made_recipes.contains("bicaridine"));
        assert!(knowledge.mastery.made_recipes.contains("stabilizing_agent"));
        assert_eq!(knowledge.mastery.progress("bicaridine"), 0);
        assert!(!knowledge.is_reagent_unlocked(db, db.reagent("bicaridine")));
        assert!(knowledge
            .mastery
            .module_available(crate::bench::BenchModuleKind::DosingPump));
        assert!(knowledge
            .mastery
            .module_available(crate::bench::BenchModuleKind::DualFeed));
        assert!(knowledge.mastery.purchased_modules.contains(&0));
    }
}
