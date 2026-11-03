//! Runs reactions to completion in a solution.

use crate::reaction::{
    Reaction, ReactionActivation, ReactionEffect, ReactionId, ReactionProcess, ReactionSet,
};
use crate::reagent::ReagentId;
use crate::solution::Solution;
use crate::thermal::Overheat;
use crate::units::{Kelvin, Units};

/// Recipes can form cycles (A makes B, B makes A). Without a cap the resolver
/// would spin forever and take the game with it.
pub const MAX_ITERATIONS: usize = 128;

/// One reaction firing.
#[derive(Clone, Debug, PartialEq)]
pub struct ReactionEvent {
    pub reaction: ReactionId,
    /// The multiplier it ran at. A 1:1:1 recipe firing at 15 consumed 15u of
    /// each reactant.
    pub scale: Units,
}

/// What happened during a call to [`resolve`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolveReport {
    pub materials: Vec<crate::MaterialEvent>,
    pub stages: Vec<crate::StageEvent>,
    pub production: Vec<crate::ProductionEvent>,
    pub immediate_effects: Vec<ReactionEffect>,
    pub events: Vec<ReactionEvent>,
    /// True if the resolver stopped at [`MAX_ITERATIONS`] with reactions still
    /// pending — almost always a cycle in the data.
    pub hit_iteration_cap: bool,
    pub effects: Vec<ReactionEffect>,
    /// Reactions that ran hot enough to lose yield. The chemist has already
    /// paid for these in reactants; the machine panel is how they find out.
    pub overheated: Vec<ReactionId>,
    /// Reaction-units each catalyst from [`crate::ReactionEnvironment::catalysts`]
    /// carried, so its owner can wear it.
    pub catalysed: Vec<(ReagentId, Units)>,
    /// Distinct reagents present the instant this call started, before
    /// anything reacted. `chem_sim` has no opinion on what this is *for* —
    /// it is just a fact about the input — but it is what the game layer
    /// uses to tell a focused experiment from a shotgun dump: a chain built
    /// one add at a time never has more present at once than the widest
    /// single reaction's own reactant count, because the resolver eagerly
    /// consumes intermediates as they form. Only a pile of reagents that
    /// *don't* react with each other can push this high.
    pub distinct_reagents: usize,
}

impl ResolveReport {
    /// Separate material effects from recipe-discovery batching. They scale with
    /// actual progress and must be delivered now, not banked until a fuel runs out.
    pub fn take_material_report(&mut self) -> Self {
        let materials = std::mem::take(&mut self.materials);
        let mut effects = std::mem::take(&mut self.immediate_effects);
        for effect in &effects {
            if let Some(i) = self.effects.iter().position(|e| e == effect) {
                self.effects.remove(i);
            }
        }
        for event in &materials {
            for effect in crate::material::effects(event) {
                if let Some(index) = self.effects.iter().position(|e| *e == effect) {
                    effects.push(self.effects.remove(index));
                }
            }
        }
        Self {
            materials,
            stages: std::mem::take(&mut self.stages),
            production: std::mem::take(&mut self.production),
            effects,
            distinct_reagents: self.distinct_reagents,
            ..Default::default()
        }
    }
    pub fn reacted(&self) -> bool {
        !self.events.is_empty()
            || !self.materials.is_empty()
            || !self.stages.is_empty()
            || !self.production.is_empty()
    }

    /// Distinct reactions that fired, in order of first firing. This is the
    /// hook recipe discovery hangs off.
    pub fn fired_reactions(&self) -> Vec<ReactionId> {
        let mut seen = Vec::new();
        for event in &self.events {
            if !seen.contains(&event.reaction) {
                seen.push(event.reaction);
            }
        }
        seen
    }
}

/// Reacts `solution` until nothing more can happen.
///
/// Each pass picks the single best applicable ambient reaction — highest
/// priority, ties broken by definition order — and runs it as far as it will
/// go. Looping afterwards still makes ambient chains work. Recipes marked
/// [`ReactionProcess::Agitated`] are invisible here; use
/// [`resolve_with_activation`] with provenance captured before mixing them.
///
/// Ignores authored reaction rates for tools and offline chemistry queries.
/// Live bodies use [`resolve_in_environment`] with their finite metabolism beat;
/// live containers use [`resolve_step`] or [`resolve_step_with_activation`].
pub fn resolve(solution: &mut Solution, reactions: &ReactionSet) -> ResolveReport {
    resolve_step_inner(solution, reactions, f32::INFINITY, None)
}

/// Reacts `solution` to completion, including recipes unlocked by
/// `activation`.
///
/// This is the no-clock counterpart to [`resolve_step_with_activation`]. A
/// Mixing Chamber normally wants the stepped form; this form is useful to
/// headless simulations and tools that deliberately do not model elapsed
/// wall-clock time.
pub fn resolve_with_activation(
    solution: &mut Solution,
    reactions: &ReactionSet,
    activation: &ReactionActivation,
) -> ResolveReport {
    resolve_step_inner(solution, reactions, f32::INFINITY, Some(activation))
}

/// Advances `solution` by `dt` seconds.
///
/// Identical to [`resolve`] except that a reaction naming a [`Reaction::rate`]
/// may only advance `rate * dt` reaction-units in this call — in total, however
/// many passes it takes — and is then set aside so the loop can get on with
/// whatever else the beaker can do. A reaction with no rate is unaffected and
/// still completes inside this one call. Like [`resolve`], this entry point
/// only permits ambient reactions.
///
/// `dt` of `0.0` therefore means "run the instant chemistry and leave the slow
/// chemistry where it is", which is precisely what a beaker being poured into
/// wants: the pour must not silently advance a batch by a frame's worth on the
/// strength of having been touched.
pub fn resolve_step(solution: &mut Solution, reactions: &ReactionSet, dt: f32) -> ResolveReport {
    resolve_step_inner(solution, reactions, dt, None)
}

/// Advances ordinary chemistry and any agitated recipes named by
/// `activation` by `dt` seconds.
///
/// The activation is proof about the two solutions *before* they were mixed;
/// it does not get reconstructed from `solution`. This is what makes staged
/// mixing enforceable instead of being a UI convention. The caller should
/// retain the same token across ticks, and discard it once
/// [`is_reacting_with_activation`] becomes false.
pub fn resolve_step_with_activation(
    solution: &mut Solution,
    reactions: &ReactionSet,
    dt: f32,
    activation: &ReactionActivation,
) -> ResolveReport {
    resolve_step_inner(solution, reactions, dt, Some(activation))
}

fn resolve_step_inner(
    solution: &mut Solution,
    reactions: &ReactionSet,
    dt: f32,
    activation: Option<&ReactionActivation>,
) -> ResolveReport {
    resolve_in_environment(
        solution,
        reactions,
        dt,
        activation,
        &mut crate::ReactionEnvironment::room(dt),
    )
}

/// Shared chemistry entry point. The caller owns finite environmental contact budgets.
pub fn resolve_in_environment(
    solution: &mut Solution,
    reactions: &ReactionSet,
    dt: f32,
    activation: Option<&ReactionActivation>,
    environment: &mut crate::ReactionEnvironment,
) -> ResolveReport {
    let mut report = ResolveReport {
        distinct_reagents: solution.len(),
        ..Default::default()
    };
    // How much of each rated reaction's allowance this call has already used.
    // Without it a rate-capped reaction would simply be picked again on the
    // next pass and run its whole allowance up to `MAX_ITERATIONS` times over.
    let mut spent: Vec<(usize, Units)> = Vec::new();
    let mut material_spent = Vec::new();

    for _ in 0..MAX_ITERATIONS {
        if let Some(event) =
            reactions
                .materials
                .advance(solution, dt, environment, &mut material_spent, false)
        {
            report.effects.extend(crate::material::effects(&event));
            report.materials.push(event);
            continue;
        }
        let Some((execution, reaction, scale)) = best_reaction(
            solution,
            reactions,
            dt,
            &spent,
            activation,
            &environment.catalysts,
        ) else {
            if let Some(event) =
                reactions
                    .materials
                    .advance(solution, dt, environment, &mut material_spent, true)
            {
                report.effects.extend(crate::material::effects(&event));
                report.materials.push(event);
                continue;
            }
            return report;
        };
        match spent.iter_mut().find(|(id, _)| *id == execution) {
            Some((_, total)) => *total += scale,
            None => spent.push((execution, scale)),
        }
        let overheated = reaction.is_overheated(solution.temperature);
        let mut product_purity = reaction.product_purity(solution);
        let off_spec = reaction
            .stage
            .as_ref()
            .and_then(|s| s.feed_guard.as_ref())
            .is_some_and(|g| {
                solution.volume_of(g.reagent).as_f32() / solution.total_volume().as_f32().max(0.01)
                    > g.maximum_fraction
            });
        let waste = reaction
            .stage
            .as_ref()
            .and_then(|s| s.feed_guard.as_ref())
            .and_then(|g| g.waste)
            .filter(|_| off_spec);
        if off_spec && waste.is_none() {
            product_purity *= 0.5;
        }
        // A catalyst found only nearby caps what it makes at its own purity.
        let catalysed: Vec<_> = reaction
            .catalysts
            .iter()
            .filter(|&&(id, required)| !solution.contains_at_least(id, required))
            .filter_map(|&(id, required)| {
                environment
                    .catalysts
                    .iter()
                    .find(|&&(near, amount, _)| near == id && amount >= required)
            })
            .map(|&(id, _, purity)| (id, purity))
            .collect();
        for &(_, purity) in &catalysed {
            product_purity = product_purity.min(purity);
        }
        let before_products: Vec<_> = reaction
            .products
            .iter()
            .map(|(id, _)| (*id, solution.volume_of(*id)))
            .collect();
        let effects_start = report.effects.len();
        apply(
            solution,
            reaction,
            scale,
            reaction.yield_factor(solution.temperature),
            product_purity,
            waste,
        );
        if reaction.ph_shift != 0.0 {
            solution.shift_ph(reaction.ph_shift * scale.as_f32());
        }
        for (id, _) in catalysed {
            match report.catalysed.iter_mut().find(|(used, _)| *used == id) {
                Some((_, total)) => *total += scale,
                None => report.catalysed.push((id, scale)),
            }
        }
        let finished = reaction
            .stage
            .as_ref()
            .is_none_or(|s| s.role == crate::StageRole::Finish);
        if let Some(stage) = &reaction.stage {
            report.stages.push(crate::StageEvent {
                reaction: reaction.id,
                stage: stage.ordinal,
                scale,
                off_spec,
            });
            if stage.warm_tradeoff {
                let loss = Units::from_f64(
                    (0.1 + 0.025
                        * (solution.temperature.0
                            - reaction.min_temp.unwrap_or(solution.temperature).0)
                            .max(0.0)) as f64
                        * dt.clamp(0.0, 10.0) as f64,
                );
                if let (Some(&(input, _)), Some(waste)) =
                    (reaction.reactants.first(), reactions.spent_medium)
                {
                    let purity = solution.purity_of(input);
                    let removed = solution.remove(input, loss);
                    let _ = solution.add_profiled(waste, removed, purity, 7.0);
                }
            }
        }
        if finished {
            let public_scale = reaction.stage.as_ref().map_or(scale, |s| {
                scale.scaled(Units::ONE, s.public_scale_denominator)
            });
            report.events.push(ReactionEvent {
                reaction: reaction.id,
                scale: public_scale,
            });
            let public = reactions.get(reaction.id);
            report.production.push(crate::ProductionEvent {
                reaction: reaction.id,
                consumed: public
                    .reactants
                    .iter()
                    .map(|(id, u)| (*id, u.scaled(public_scale, Units::ONE)))
                    .collect(),
                catalysts: public.catalysts.clone(),
                products: before_products
                    .iter()
                    .map(|(id, before)| {
                        (
                            *id,
                            (solution.volume_of(*id) - *before).clamp_non_negative(),
                        )
                    })
                    .collect(),
                purity: product_purity,
                successful: !off_spec
                    && !overheated
                    && reaction.yield_factor(solution.temperature) == Units::ONE,
            });
        }
        if overheated && !report.overheated.contains(&reaction.id) {
            report.overheated.push(reaction.id);
        }
        for effect in &reaction.effects {
            match effect {
                ReactionEffect::Heat(kelvin_per_unit) => {
                    report.effects.push(effect.clone());
                    solution.temperature =
                        Kelvin(solution.temperature.0 + kelvin_per_unit * scale.as_f32());
                }
                ReactionEffect::ExplosionProfile { strength, modifier } => {
                    report.effects.push(ReactionEffect::Explosion(
                        strength * scale.as_f32() + modifier,
                    ));
                }
                ReactionEffect::PulseProfile {
                    kind,
                    strength,
                    modifier,
                } => {
                    report.effects.push(ReactionEffect::Pulse {
                        kind: *kind,
                        power: strength * scale.as_f32() + modifier,
                    });
                }
                ReactionEffect::EmpProfile { strength, modifier } => {
                    report
                        .effects
                        .push(ReactionEffect::Emp(strength * scale.as_f32() + modifier));
                }
                ReactionEffect::ElectricProfile { strength, modifier } => {
                    report.effects.push(ReactionEffect::Electric(
                        strength * scale.as_f32() + modifier,
                    ));
                }
                ReactionEffect::Smoke(_)
                | ReactionEffect::Burn(_)
                | ReactionEffect::Explosion(_)
                | ReactionEffect::Pulse { .. }
                | ReactionEffect::Emp(_)
                | ReactionEffect::Electric(_) => {
                    report.effects.push(effect.clone());
                }
            }
        }

        if reaction.stage.is_some() {
            report
                .immediate_effects
                .extend_from_slice(&report.effects[effects_start..]);
        }
        // A runaway exothermic reaction is the one failure that does not wait
        // for the chemist to notice. Handled after the heat above, so a
        // reaction can cook itself into its own detonation in a single pass.
        if reaction.is_overheated(solution.temperature) {
            match reaction.overheat {
                Overheat::Detonate { power } => {
                    report.effects.push(ReactionEffect::Explosion(power));
                    if reaction.stage.is_some() {
                        report
                            .immediate_effects
                            .push(ReactionEffect::Explosion(power));
                    }
                    for p in &mut report.production {
                        p.successful = false;
                    }
                    solution.clear();
                    return report;
                }
                Overheat::Ruin => {
                    solution.clear();
                    return report;
                }
                Overheat::ReducedYield { .. } => {}
            }
        }
    }

    // Fell out of the loop still having work to do.
    report.hit_iteration_cap = true;
    report
}

/// Whether a rated reaction can still make progress in `solution`.
///
/// The question "is this batch finished?", answerable from the solution and
/// the chemistry alone. That matters in the game layer: a client holds both,
/// so it can tell a chemist their beaker is still working without the
/// authority replicating a per-frame flag to say so.
///
/// Only rated reactions count. An unrated one is never *part-way* through —
/// it completes inside the call that noticed it could happen — so a solution
/// where one can run is a solution nobody has resolved yet, which is a bug
/// elsewhere rather than a batch in progress.
pub fn is_reacting(solution: &Solution, reactions: &ReactionSet) -> bool {
    is_reacting_inner(solution, reactions, None)
}

/// Whether a rated ambient or activated agitated reaction can still advance.
///
/// This is the completion check paired with
/// [`resolve_step_with_activation`].
pub fn is_reacting_with_activation(
    solution: &Solution,
    reactions: &ReactionSet,
    activation: &ReactionActivation,
) -> bool {
    is_reacting_inner(solution, reactions, Some(activation))
}

fn is_reacting_inner(
    solution: &Solution,
    reactions: &ReactionSet,
    activation: Option<&ReactionActivation>,
) -> bool {
    reactions.materials.active(solution)
        || reactions.physical_reactions().any(|reaction| {
            process_allows(reaction, activation)
                && reaction.rate.is_some()
                && reaction.max_scale(solution).is_some()
        })
}

/// Highest-priority applicable reaction, ties broken by definition order so
/// the outcome is always deterministic.
///
/// A rated reaction that has already used its whole allowance for this step is
/// skipped rather than returned at zero scale — so a slow reaction cannot
/// block a fast one that happens to sit below it in priority and wants
/// entirely different reagents.
fn best_reaction<'a>(
    solution: &Solution,
    reactions: &'a ReactionSet,
    dt: f32,
    spent: &[(usize, Units)],
    activation: Option<&ReactionActivation>,
    nearby: &[(ReagentId, Units, f32)],
) -> Option<(usize, &'a Reaction, Units)> {
    let mut best: Option<(usize, &Reaction, Units)> = None;
    for (execution, reaction) in reactions.physical_reactions().enumerate() {
        if !process_allows(reaction, activation) {
            continue;
        }
        let Some(scale) = reaction.max_scale_near(solution, nearby) else {
            continue;
        };
        // A higher-priority valid route owns this quantum even after spending its
        // rate allowance. Independent chemistry remains free to proceed.
        if reaction.competition_group.as_ref().is_some_and(|group| {
            reactions.physical_reactions().any(|other| {
                other.priority > reaction.priority
                    && other.competition_group.as_ref() == Some(group)
                    && process_allows(other, activation)
                    && other.max_scale_near(solution, nearby).is_some()
            })
        }) {
            continue;
        }
        let scale = match reaction.step_limit(dt, solution.temperature) {
            Some(limit) => {
                let used = spent
                    .iter()
                    .find(|(id, _)| *id == execution)
                    .map(|(_, total)| *total)
                    .unwrap_or(Units::ZERO);
                scale.min((limit - used).clamp_non_negative())
            }
            None => scale,
        };
        if !scale.is_positive() {
            continue;
        }
        let better = match best {
            Some((_, current, _)) => reaction.priority > current.priority,
            None => true,
        };
        if better {
            best = Some((execution, reaction, scale));
        }
    }
    best
}

fn process_allows(reaction: &Reaction, activation: Option<&ReactionActivation>) -> bool {
    if reaction.material_only {
        return false;
    }
    match reaction.process {
        ReactionProcess::Ambient => true,
        ReactionProcess::Staged => false,
        ReactionProcess::Agitated { .. } => activation.is_some_and(|it| it.contains(reaction.id)),
    }
}

/// Consumes reactants and adds products. Catalysts are untouched by design.
///
/// `yield_factor` scales the **products only**. Reactants are always consumed
/// in full: an overheated reaction wastes what it was given, which is the whole
/// point of letting one overheat rather than simply stopping it.
fn apply(
    solution: &mut Solution,
    reaction: &Reaction,
    scale: Units,
    yield_factor: Units,
    product_purity: f32,
    waste: Option<crate::ReagentId>,
) {
    for &(id, required) in &reaction.reactants {
        let consumed = required.scaled(scale, Units::ONE);
        let removed = solution.remove(id, consumed);
        debug_assert_eq!(
            removed, consumed,
            "reaction '{}' consumed less than its scale allowed",
            reaction.key
        );
    }
    // Reactants are removed first, so products are never rejected for want of
    // space the reaction itself just freed.
    for &(id, produced) in &reaction.products {
        let amount = produced
            .scaled(scale, Units::ONE)
            .scaled(yield_factor, Units::ONE);
        let _overflow = solution.add_profiled(
            waste.unwrap_or(id),
            amount,
            product_purity,
            reaction.product_ph(id),
        );
    }
}
