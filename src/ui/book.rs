//! Pure presentation coverage for one recipe-book detail page.
//!
//! Rendering code is intentionally separate from this inventory: tests can
//! prove that every authored mechanical field has a visible destination
//! without constructing a Bevy `World` or comparing screenshots.

use super::{BookOrder, ChemDb};
use chem_sim::{Reaction, ReactionProcess, ReagentId, Units};

pub(super) struct RecipeInputGroup {
    pub(super) title: String,
    pub(super) inputs: Vec<(ReagentId, Units)>,
    pub(super) catalyst: bool,
}

pub(super) fn recipe_inputs(db: &ChemDb, recipe: &Reaction) -> Vec<RecipeInputGroup> {
    let mut groups = Vec::new();
    let mut add = |title: String, inputs: Vec<(ReagentId, Units)>, catalyst| {
        if !inputs.is_empty() {
            groups.push(RecipeInputGroup {
                title,
                inputs,
                catalyst,
            });
        }
    };
    match &recipe.process {
        ReactionProcess::Ambient => add("In one vessel".into(), recipe.reactants.clone(), false),
        ReactionProcess::Agitated { side_a, side_b } => {
            for (title, side) in [("Feed A", side_a), ("Feed B", side_b)] {
                let feed = side
                    .iter()
                    .copied()
                    .filter(|(id, _)| !recipe.catalysts.iter().any(|(catalyst, _)| catalyst == id));
                add(title.into(), feed.collect(), false);
            }
        }
        ReactionProcess::Staged => {
            let mut previous = std::collections::HashSet::new();
            for stage in db.reactions.stages(recipe.id) {
                let denominator = stage
                    .stage
                    .as_ref()
                    .map_or(Units::ONE, |stage| stage.public_scale_denominator);
                let inputs = stage
                    .reactants
                    .iter()
                    .copied()
                    .filter(|(id, _)| !previous.contains(id))
                    .map(|(id, amount)| {
                        let raw = i64::from(amount.raw()) * i64::from(denominator.raw())
                            / i64::from(Units::SCALE);
                        (id, Units::from_raw(raw as i32))
                    })
                    .collect();
                previous.extend(stage.product_ids());
                let title = stage
                    .stage
                    .as_ref()
                    .map_or("Stage", |stage| stage.title.as_str());
                add(title.into(), inputs, false);
            }
        }
    }
    add("Catalyst".into(), recipe.catalysts.clone(), true);
    groups
}

pub(super) fn recipe_station(recipe: &Reaction) -> &'static str {
    match recipe.process {
        ReactionProcess::Ambient if super::needs_reaction_chamber(recipe) => "Reaction Chamber",
        ReactionProcess::Ambient if !recipe.catalysts.is_empty() => {
            "Beaker or Synthesis bench catalyst bed"
        }
        ReactionProcess::Ambient => "ChemMaster 5000 or a beaker",
        _ => "Synthesis bench",
    }
}

pub(super) fn order_amount(
    db: &ChemDb,
    recipe: &Reaction,
    order: Option<&BookOrder>,
) -> Option<Units> {
    order
        .and_then(|order| order.recipe_goal(db, recipe))
        .map(|goal| goal.amount)
}

/// Search the public catalog. Hidden ingredients and hint text never affect the result.
pub(super) fn matches_query(db: &ChemDb, recipe: &Reaction, query: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let mut terms = String::new();
    for id in recipe.product_ids() {
        let reagent = db.reagents.get(id);
        terms.push_str(&reagent.name);
        terms.push(' ');
        if let Some(purpose) = &reagent.treats {
            terms.push_str(purpose);
            terms.push(' ');
        }
        for (_, use_case) in super::stocked_by(reagent) {
            terms.push_str(&use_case);
            terms.push(' ');
        }
    }
    for category in crate::knowledge::reaction_categories(db, recipe.id) {
        terms.push_str(category.label());
        terms.push(' ');
        terms.push_str(super::BookSection::Heading(*category).name());
        terms.push(' ');
    }
    let terms = terms.to_lowercase();
    query
        .split_whitespace()
        .all(|word| terms.contains(&word.to_lowercase()))
}

pub(super) fn query_rank(db: &ChemDb, recipe: &Reaction, query: &str) -> u8 {
    let query = query.trim().to_lowercase();
    if query.is_empty()
        || recipe
            .product_ids()
            .any(|id| db.reagents.get(id).name.to_lowercase().contains(&query))
    {
        return 0;
    }
    // A treatment category is stronger evidence of what the player wants than
    // a purpose line mentioning the same thing as a side effect.
    if crate::knowledge::reaction_categories(db, recipe.id)
        .iter()
        .any(|category| {
            category.label().to_lowercase().contains(&query)
                || super::BookSection::Heading(*category)
                    .name()
                    .to_lowercase()
                    .contains(&query)
        })
    {
        return 1;
    }
    2
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct RecipePresentation {
    pub(super) input_count: usize,
    pub(super) catalyst_count: usize,
    pub(super) temperature: String,
    pub(super) ph: Option<String>,
    pub(super) minimum_purity: Option<String>,
    pub(super) processing: String,
    pub(super) overheat: Option<String>,
    pub(super) profile: Option<ProfileCoverage>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProfileCoverage {
    pub(super) ph: f32,
    pub(super) controlled: bool,
    pub(super) explosive: bool,
    pub(super) bodily_effects: usize,
    pub(super) targeted_purges: usize,
    pub(super) overdose_effects: usize,
    pub(super) critical_effects: usize,
    pub(super) after_effects: usize,
    pub(super) has_body_routes: bool,
    pub(super) world_effects: usize,
}

impl RecipePresentation {
    pub(super) fn new(reaction: &Reaction, product: Option<&chem_sim::Reagent>) -> Self {
        Self {
            input_count: reaction.reactants.len() + reaction.catalysts.len(),
            catalyst_count: reaction.catalysts.len(),
            temperature: super::temperature_value(reaction),
            ph: (reaction.min_ph.is_some() || reaction.max_ph.is_some())
                .then(|| super::ph_value(reaction)),
            minimum_purity: reaction
                .min_purity
                .map(|minimum| format!("≥{:.0}%", minimum * 100.0)),
            processing: super::processing_value(reaction),
            overheat: reaction
                .overheat_temp
                .map(|threshold| format!("{threshold}: {}", super::overheat_explanation(reaction))),
            profile: product.map(ProfileCoverage::new),
        }
    }
}

impl ProfileCoverage {
    pub(super) fn new(reagent: &chem_sim::Reagent) -> Self {
        Self {
            ph: reagent.ph,
            controlled: reagent.controlled,
            explosive: reagent.explosive.is_some(),
            bodily_effects: reagent.effects.len(),
            targeted_purges: reagent.targeted_purges.len(),
            overdose_effects: reagent.overdose_effects.len(),
            critical_effects: reagent.critical_effects.len(),
            after_effects: reagent.after_effects.len(),
            has_body_routes: !reagent.effects.is_empty() || !reagent.overdose_effects.is_empty(),
            world_effects: reagent.world_effects.len(),
        }
    }
}
