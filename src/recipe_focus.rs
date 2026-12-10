//! Recipe focus: one recorded recipe the chemist is working toward, the
//! recorded prerequisites it needs, and how far the chemist's own batches
//! have got.
//!
//! A reading comes from the chemist's inventory, glassware they filled, or
//! the instrument they have open. Focus belongs to the local session.
use crate::{
    chem_data::ChemDb,
    containers::{Container, InSlot, InSlotB, InSlotC, LoadedBy},
    interaction::InteractionMode,
    knowledge::Knowledge,
    machines::{AgitationRun, Buffer, Machine, MachineKind},
    player::LocalPlayer,
};
use bevy::prelude::*;
use chem_sim::{
    Blocker, Reaction, ReactionActivation, ReactionId, ReactionProcess, ReagentId, Solution, Units,
};
use std::collections::HashSet;

/// A recipe scaled to whole-unit pours without rounding each input separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    pub output: Units,
    units_per_part: i64,
    part: i64,
}

pub(crate) fn common_amount(a: i64, b: i64) -> i64 {
    if b == 0 {
        a.abs()
    } else {
        common_amount(b, a % b)
    }
}

pub(crate) fn part_size(inputs: &[(ReagentId, Units)]) -> Units {
    let raw = inputs.iter().fold(0, |gcd, (_, amount)| {
        common_amount(gcd, i64::from(amount.raw()))
    });
    Units::from_raw(raw.max(1) as i32)
}

impl Batch {
    pub(crate) fn for_product(
        reaction: &Reaction,
        product: ReagentId,
        target: Units,
    ) -> Option<Self> {
        let &(_, made) = reaction
            .products
            .iter()
            .find(|(id, amount)| *id == product && amount.is_positive())?;
        let part = i64::from(part_size(&reaction.reactants).raw());
        let made_per_whole_part = i64::from(Units::SCALE) * i64::from(made.raw());
        let units_per_part = ((i64::from(target.raw()) * part + made_per_whole_part - 1)
            / made_per_whole_part)
            .max(1);
        let output = i32::try_from(units_per_part.checked_mul(made_per_whole_part)? / part).ok()?;
        Some(Self {
            output: Units::from_raw(output),
            units_per_part,
            part,
        })
    }

    pub(crate) fn input(self, authored: Units) -> Option<Units> {
        let numerator = i64::from(authored.raw()).checked_mul(self.units_per_part)?;
        let raw = numerator.checked_mul(i64::from(Units::SCALE))? / self.part;
        Some(Units::from_raw(i32::try_from(raw).ok()?))
    }
}

pub struct RecipeFocusPlugin;
impl Plugin for RecipeFocusPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FocusEvaluation>()
            .add_systems(
                Update,
                evaluate_local
                    .before(crate::bench::ui::BenchUiUpdate)
                    .run_if(resource_exists::<ChemDb>),
            )
            // A focus belongs to one session; the next save may not know it.
            .add_systems(
                OnExit(crate::AppState::Playing),
                |book: Option<ResMut<crate::ui::BookView>>,
                 mut evaluation: ResMut<FocusEvaluation>| {
                    if let Some(mut book) = book {
                        book.recipe_focus = default();
                    }
                    evaluation.0 = None;
                },
            );
    }
}

/// What this chemist is working toward. Lives in [`crate::ui::BookView`] but
/// is never touched by browsing: only the focus controls change it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecipeFocus {
    pub root: Option<ReactionId>,
    /// A step the chemist chose from the breadcrumb. Guidance stays on it
    /// instead of following missing prerequisites, until it leaves the chain.
    pub pinned: Option<ReactionId>,
}

impl RecipeFocus {
    pub fn focus(&mut self, root: ReactionId) {
        *self = Self {
            root: Some(root),
            pinned: None,
        };
    }
    /// Pinning the product itself means "I have the prerequisites".
    pub fn pin(&mut self, step: ReactionId) {
        self.pinned = Some(step);
    }
}

/// The latest reading for the local chemist's focus, recomputed every frame.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct FocusEvaluation(pub Option<Evaluation>);

/// One observed vessel: what is in it and any separate-preparation proof
/// running alongside it.
#[derive(Clone, Copy)]
pub struct Observed<'a> {
    pub solution: &'a Solution,
    pub activation: Option<&'a ReactionActivation>,
    pub(crate) machine: Option<(Entity, MachineKind)>,
    /// In the instrument the chemist has open, so preferred for readings.
    pub open: bool,
    /// Catalysts it reacts over without containing them: the catalyst bed of
    /// the bench this vessel feeds or reacts on.
    pub nearby: &'a [(ReagentId, Units, f32)],
    /// A stock tank: counts toward what the lab has, never the vessel being
    /// worked in.
    pub stock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The ChemMaster hands it over: a base reagent, or a stock tank holds it.
    Stock,
    /// Dispensed from the ChemMaster's Mastery tab.
    Mastered,
    /// Comes out of the Grinder.
    Grind,
    /// A recorded recipe.
    Make(ReactionId),
    /// Made by a recipe not yet recorded. Only its visible hints may be shown.
    Unknown(ReactionId),
    /// Nothing the lab can make or stock.
    Elsewhere,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub reagent: ReagentId,
    /// The authored ratio.
    pub ratio: Units,
    pub catalyst: bool,
    pub source: Source,
    /// The most of it in any one observed vessel.
    pub have: Units,
    /// Available in glassware or a working catalyst bed, ready for the batch.
    pub(crate) gathered: Units,
    /// Amount this batch needs. Catalysts keep their authored threshold.
    pub(crate) need: Option<Units>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Missing(Vec<ReagentId>),
    /// An agitated recipe's ingredients share one vessel without the
    /// separate preparation it needs. Presence is not preparation.
    Combined,
    Prepared,
    Reacting,
    /// A staged recipe with intermediate formed but not progressing.
    Paused {
        stage: String,
        blocker: Option<Blocker>,
    },
    Blocked(Blocker),
    Formed(Units),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Evaluation {
    pub root: ReactionId,
    /// Root first, current step last.
    pub path: Vec<ReactionId>,
    pub inputs: Vec<Input>,
    pub status: Status,
    /// What the best observed vessel (or prepared pair) would make, and the
    /// reactant that limits it.
    pub yields: Option<(Units, ReagentId)>,
    /// An unrecorded recipe the current step is waiting on.
    pub unknown: Option<ReactionId>,
    pub workstation: Option<MachineKind>,
    pub(crate) blocked_at: Option<(Entity, MachineKind)>,
    pub(crate) product: Option<ReagentId>,
    pub(crate) target: Option<Units>,
}

impl Evaluation {
    pub fn step(&self) -> ReactionId {
        *self.path.last().unwrap_or(&self.root)
    }
}

pub fn source(db: &ChemDb, knowledge: &Knowledge, reagent: ReagentId) -> Source {
    if knowledge.is_mastered_product(db, reagent) {
        return Source::Mastered;
    }
    if knowledge.is_reagent_unlocked(db, reagent) {
        return Source::Stock;
    }
    if db.reagents.get(reagent).from_produce {
        return Source::Grind;
    }
    match db.reactions.producer_of(reagent) {
        Some(reaction) if knowledge.is_known(reaction.id) => Source::Make(reaction.id),
        Some(reaction) => Source::Unknown(reaction.id),
        None => Source::Elsewhere,
    }
}

fn have(observed: &[Observed], reagent: ReagentId) -> Units {
    observed
        .iter()
        .map(|o| o.solution.volume_of(reagent))
        .max()
        .unwrap_or(Units::ZERO)
}

fn gathered(vessels: &[Observed], reagent: ReagentId, catalyst: bool) -> Units {
    let held = have(vessels, reagent);
    if !catalyst {
        return held;
    }
    vessels
        .iter()
        .flat_map(|vessel| vessel.nearby)
        .filter(|(id, _, _)| *id == reagent)
        .fold(held, |amount, (_, in_bed, _)| amount.max(*in_bed))
}

fn ingredients(reaction: &Reaction) -> impl Iterator<Item = (ReagentId, Units, bool)> + '_ {
    reaction
        .reactants
        .iter()
        .map(|&(id, amount)| (id, amount, false))
        .chain(
            reaction
                .catalysts
                .iter()
                .map(|&(id, amount)| (id, amount, true)),
        )
}

/// Recorded prerequisites, reachable from `from`, as paths. Stops at
/// unrecorded recipes, so they cannot steer anything.
fn path_to(
    db: &ChemDb,
    knowledge: &Knowledge,
    from: ReactionId,
    target: ReactionId,
    visited: &mut HashSet<ReactionId>,
) -> Option<Vec<ReactionId>> {
    if from == target {
        return Some(vec![from]);
    }
    if !visited.insert(from) {
        return None;
    }
    ingredients(db.reactions.get(from)).find_map(|(reagent, ..)| {
        let Source::Make(next) = source(db, knowledge, reagent) else {
            return None;
        };
        let mut rest = path_to(db, knowledge, next, target, visited)?;
        rest.insert(0, from);
        Some(rest)
    })
}

#[cfg(test)]
pub fn evaluate(
    db: &ChemDb,
    knowledge: &Knowledge,
    focus: RecipeFocus,
    observed: &[Observed],
) -> Option<Evaluation> {
    evaluate_for(db, knowledge, focus, observed, None)
}

fn evaluate_for(
    db: &ChemDb,
    knowledge: &Knowledge,
    focus: RecipeFocus,
    observed: &[Observed],
    target: Option<(ReagentId, Units)>,
) -> Option<Evaluation> {
    let root = focus.root.filter(|root| knowledge.is_known(*root))?;
    let vessels: Vec<Observed> = observed.iter().filter(|o| !o.stock).copied().collect();
    let stocked = |reagent, need| {
        observed
            .iter()
            .any(|o| o.stock && o.solution.volume_of(reagent) >= need)
    };
    let source = |db: &ChemDb, knowledge: &Knowledge, reagent, need: Option<Units>| {
        let direct = source(db, knowledge, reagent);
        if direct != Source::Mastered && stocked(reagent, need.unwrap_or(Units::from_raw(1))) {
            Source::Stock
        } else {
            direct
        }
    };
    let pinned = focus
        .pinned
        .and_then(|pin| path_to(db, knowledge, root, pin, &mut HashSet::new()));
    let mut path = pinned.clone().unwrap_or_else(|| vec![root]);
    let required = |current: ReactionId, target: Option<(ReagentId, Units)>, amount, catalyst| {
        if catalyst {
            Some(amount)
        } else {
            let (product, target) = target?;
            Batch::for_product(db.reactions.get(current), product, target)?.input(amount)
        }
    };
    let mut target = target;
    for pair in path.windows(2) {
        target = ingredients(db.reactions.get(pair[0])).find_map(|(id, amount, catalyst)| {
            if self::source(db, knowledge, id) == Source::Make(pair[1]) {
                required(pair[0], target, amount, catalyst).map(|need| (id, need))
            } else {
                None
            }
        });
    }
    // Follow missing recorded prerequisites unless the chemist pinned a step,
    // or the step in hand is already under way: a running batch consumes its
    // reactants, and that must not send the chemist back to make more.
    if pinned.is_none() {
        let mut visited: HashSet<_> = path.iter().copied().collect();
        loop {
            let current = db.reactions.get(*path.last().unwrap());
            let (status, _) = status_for(db, current, &vessels, target.map(|(product, _)| product));
            if matches!(status, Status::Reacting | Status::Paused { .. })
                || matches!(status, Status::Blocked(blocker) if is_operating_blocker(blocker))
                || match target {
                    Some((product, need)) => have(&vessels, product) >= need,
                    None => matches!(status, Status::Formed(_)),
                }
            {
                break;
            }
            let next = ingredients(current).find_map(|(reagent, amount, catalyst)| {
                let need = required(current.id, target, amount, catalyst);
                match source(db, knowledge, reagent, need) {
                    Source::Make(next)
                        if need.map_or_else(
                            || gathered(&vessels, reagent, catalyst) == Units::ZERO,
                            |need| gathered(&vessels, reagent, catalyst) < need,
                        ) && !visited.contains(&next) =>
                    {
                        Some((next, need.map(|need| (reagent, need))))
                    }
                    _ => None,
                }
            });
            let Some((next, next_target)) = next else {
                break;
            };
            visited.insert(next);
            path.push(next);
            target = next_target;
        }
    }
    let step = db.reactions.get(*path.last().unwrap());
    let inputs: Vec<Input> = ingredients(step)
        .map(|(reagent, ratio, catalyst)| {
            let need = required(step.id, target, ratio, catalyst);
            let gathered = gathered(&vessels, reagent, catalyst);
            Input {
                reagent,
                ratio,
                catalyst,
                source: source(db, knowledge, reagent, need),
                have: have(observed, reagent).max(gathered),
                gathered,
                need,
            }
        })
        .collect();
    let unknown = inputs.iter().find_map(|input| match input.source {
        Source::Unknown(reaction) if input.gathered < input.need.unwrap_or(Units::from_raw(1)) => {
            Some(reaction)
        }
        _ => None,
    });
    let product = target
        .map(|(product, _)| product)
        .or_else(|| step.product_ids().next());
    let (status, blocked_at) = status_for(db, step, &vessels, product);
    let workstation = workstation(step, &status, &inputs);
    Some(Evaluation {
        root,
        yields: yields(step, &working(&vessels, product), product),
        path,
        inputs,
        status,
        unknown,
        workstation,
        blocked_at,
        product,
        target: target.map(|(_, target)| target),
    })
}

/// Whether `reaction` may run in this vessel at all: agitated recipes only
/// with proof their sides were prepared apart.
fn allowed(reaction: &Reaction, activation: Option<&ReactionActivation>) -> bool {
    !matches!(reaction.process, ReactionProcess::Agitated { .. })
        || activation.is_some_and(|a| a.contains(reaction.id))
}

fn reacting(db: &ChemDb, reaction: &Reaction, observed: &Observed) -> bool {
    let running = |r: &Reaction| {
        r.rate.is_some()
            && r.max_scale_near(observed.solution, observed.nearby)
                .is_some()
    };
    match reaction.process {
        ReactionProcess::Staged => db.reactions.stages(reaction.id).any(running),
        _ => allowed(reaction, observed.activation) && running(reaction),
    }
}

/// Vessels holding more of the step's ingredients first, the open instrument
/// breaking ties.
fn best<'a, 'b>(reaction: &Reaction, observed: &'a [Observed<'b>]) -> Option<&'a Observed<'b>> {
    observed.iter().max_by_key(|o| {
        (
            ingredients(reaction)
                .filter(|(id, ..)| o.solution.volume_of(*id).is_positive())
                .count(),
            o.open,
        )
    })
}

/// Two separate vessels that, poured together, would start this agitated
/// recipe.
fn prepared_pair<'a, 'b>(
    db: &ChemDb,
    reaction: &Reaction,
    observed: &'a [Observed<'b>],
) -> Option<(&'a Observed<'b>, &'a Observed<'b>)> {
    let ReactionProcess::Agitated { .. } = reaction.process else {
        return None;
    };
    observed.iter().enumerate().find_map(|(i, a)| {
        observed[i + 1..].iter().find_map(|b| {
            db.reactions
                .activate_agitation(a.solution, b.solution)
                .contains(reaction.id)
                .then_some((a, b))
        })
    })
}

/// Vessels being prepared for a fresh batch. A bottle with leftovers must
/// not compete with the working vessel or count toward a new yield estimate.
fn working<'a>(observed: &[Observed<'a>], product: Option<ReagentId>) -> Vec<Observed<'a>> {
    observed
        .iter()
        .copied()
        .filter(|o| product.is_none_or(|id| !o.solution.volume_of(id).is_positive()))
        .collect()
}

pub(crate) fn is_operating_blocker(blocker: Blocker) -> bool {
    matches!(
        blocker,
        Blocker::TooCold(_)
            | Blocker::TooHot(_)
            | Blocker::TooAcidic(_)
            | Blocker::TooBasic(_)
            | Blocker::Impure(_)
    )
}

fn has_input(vessel: &Observed, id: ReagentId, amount: Units, catalyst: bool) -> bool {
    if catalyst {
        vessel.solution.contains_at_least(id, amount)
            || vessel
                .nearby
                .iter()
                .any(|&(near, have, _)| near == id && have >= amount)
    } else {
        vessel.solution.volume_of(id).is_positive()
    }
}

fn status_for(
    db: &ChemDb,
    reaction: &Reaction,
    observed: &[Observed],
    product: Option<ReagentId>,
) -> (Status, Option<(Entity, MachineKind)>) {
    let product = product.or_else(|| reaction.product_ids().next());
    if observed.iter().any(|o| reacting(db, reaction, o)) {
        return (Status::Reacting, None);
    }
    // A partly converted batch can still have every input it needs. Inspect it
    // before treating the material already made as a finished batch.
    if let Some((vessel, blocker)) = product
        .filter(|_| !matches!(reaction.process, ReactionProcess::Staged))
        .and_then(|product| {
            observed
                .iter()
                .filter(|vessel| {
                    vessel.solution.volume_of(product).is_positive()
                        && allowed(reaction, vessel.activation)
                        && ingredients(reaction)
                            .all(|(id, amount, catalyst)| has_input(vessel, id, amount, catalyst))
                })
                .filter_map(|vessel| {
                    let blocker = reaction.limit_near(vessel.solution, vessel.nearby).err()?;
                    is_operating_blocker(blocker).then_some((vessel, blocker))
                })
                .max_by_key(|(vessel, _)| (vessel.open, vessel.solution.volume_of(product)))
        })
    {
        return (Status::Blocked(blocker), vessel.machine);
    }
    let formed = product.map_or(Units::ZERO, |id| have(observed, id));
    let observed = &working(observed, product)[..];
    let stage_materials = db
        .reactions
        .stages(reaction.id)
        .flat_map(|stage| stage.product_ids());
    let started = ingredients(reaction)
        .map(|(id, ..)| id)
        .chain(stage_materials)
        .any(|id| have(observed, id).is_positive());
    if formed.is_positive() && !started {
        return (Status::Formed(formed), None);
    }
    if matches!(reaction.process, ReactionProcess::Staged) {
        // The latest stage whose intermediate is present is where it stalled.
        let stages: Vec<_> = db.reactions.stages(reaction.id).collect();
        for (index, stage) in stages.iter().enumerate().rev() {
            let Some(vessel) = observed.iter().find(|o| {
                stage.products.iter().any(|(id, _)| {
                    db.reactions.is_process_material(*id) && o.solution.volume_of(*id).is_positive()
                })
            }) else {
                continue;
            };
            let next = stages.get(index + 1).unwrap_or(stage);
            return (
                Status::Paused {
                    stage: next
                        .stage
                        .as_ref()
                        .map_or_else(String::new, |s| s.title.clone()),
                    blocker: next.limit_near(vessel.solution, vessel.nearby).err(),
                },
                vessel.machine,
            );
        }
    }
    if prepared_pair(db, reaction, observed).is_some() {
        return (Status::Prepared, None);
    }
    let Some(vessel) = best(reaction, observed) else {
        return (
            Status::Missing(reaction.reactants.iter().map(|(id, _)| *id).collect()),
            None,
        );
    };
    let missing: Vec<_> = ingredients(reaction)
        .filter(|&(id, amount, catalyst)| !has_input(vessel, id, amount, catalyst))
        .map(|(id, ..)| id)
        .collect();
    // A staged recipe feeds some inputs from vessels of their own, so an
    // input waiting in a second observed vessel is preparation, not absence.
    let fed = matches!(reaction.process, ReactionProcess::Staged)
        && missing.iter().all(|id| {
            observed
                .iter()
                .any(|o| o.solution.volume_of(*id).is_positive())
        });
    if fed && !missing.is_empty() {
        return (Status::Prepared, None);
    }
    if !missing.is_empty() {
        return (Status::Missing(missing), None);
    }
    if !allowed(reaction, vessel.activation) {
        return (Status::Combined, None);
    }
    let checked = match reaction.process {
        ReactionProcess::Staged => db
            .reactions
            .stages(reaction.id)
            .next()
            .map_or(Err(Blocker::NoReactants), |s| {
                s.limit_near(vessel.solution, vessel.nearby)
            }),
        _ => reaction.limit_near(vessel.solution, vessel.nearby),
    };
    match checked {
        Err(blocker) => (Status::Blocked(blocker), vessel.machine),
        Ok(_) => (Status::Prepared, None),
    }
}

fn yields(
    reaction: &Reaction,
    observed: &[Observed],
    product: Option<ReagentId>,
) -> Option<(Units, ReagentId)> {
    let product = product?;
    let &(_, amount) = reaction.products.iter().find(|(id, _)| *id == product)?;
    let limited = |solution: &Solution| {
        reaction
            .limit(solution)
            .ok()
            .map(|(scale, limiting)| (Units::from_f64(amount.as_f64() * scale.as_f64()), limiting))
    };
    // A prepared pair is read as the mixture it will become.
    let pair = observed.iter().enumerate().find_map(|(i, a)| {
        observed[i + 1..].iter().find_map(|b| {
            let mut mixed =
                Solution::new(a.solution.total_volume() + b.solution.total_volume() + Units::ONE);
            for (id, units) in a.solution.iter().chain(b.solution.iter()) {
                let _ = mixed.add(id, units);
            }
            mixed.temperature = a.solution.temperature;
            (!reaction.process.is_ambient())
                .then(|| limited(&mixed))
                .flatten()
                .filter(|_| {
                    !a.solution.is_empty()
                        && !b.solution.is_empty()
                        && reaction.limit(a.solution).is_err()
                        && reaction.limit(b.solution).is_err()
                })
        })
    });
    pair.or_else(|| best(reaction, observed).and_then(|o| limited(o.solution)))
}

/// Where the next thing the step needs gets done.
pub fn workstation(reaction: &Reaction, status: &Status, inputs: &[Input]) -> Option<MachineKind> {
    match status {
        Status::Missing(missing) => {
            let source =
                |id: &ReagentId| inputs.iter().find(|i| i.reagent == *id).map(|i| i.source);
            if missing.iter().any(|id| source(id) == Some(Source::Grind)) {
                Some(MachineKind::Grinder)
            } else if missing
                .iter()
                .any(|id| matches!(source(id), Some(Source::Stock | Source::Mastered)))
            {
                Some(MachineKind::ChemMaster5000)
            } else {
                None
            }
        }
        Status::Blocked(Blocker::Impure(_)) => Some(MachineKind::Analyzer),
        Status::Blocked(_) if !reaction.catalysts.is_empty() || !reaction.process.is_ambient() => {
            Some(MachineKind::SynthesisBench)
        }
        Status::Blocked(blocker) if is_operating_blocker(*blocker) => {
            Some(MachineKind::ReactionChamber)
        }
        Status::Paused { .. } => Some(MachineKind::SynthesisBench),
        Status::Combined | Status::Prepared
            if !matches!(reaction.process, ReactionProcess::Ambient) || !reaction.catalysts.is_empty() =>
        {
            Some(MachineKind::SynthesisBench)
        }
        _ => None,
    }
}

/// The local chemist's observed vessels, read into [`FocusEvaluation`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_local(
    db: Res<ChemDb>,
    knowledge: Option<Res<Knowledge>>,
    book: Option<Res<crate::ui::BookView>>,
    players: Query<(Entity, &InteractionMode), With<LocalPlayer>>,
    machines: Query<&Machine>,
    containers: Query<(
        Entity,
        &Container,
        Option<&LoadedBy>,
        Option<&InSlot>,
        Option<&InSlotB>,
        Option<&InSlotC>,
        Option<&crate::bench::InBench>,
        Option<&crate::bench::BenchAgitation>,
        Option<&crate::containers::InventorySlot>,
    )>,
    buffers: Query<(Entity, &Buffer)>,
    runs: Query<&AgitationRun>,
    mut out: ResMut<FocusEvaluation>,
) {
    let (Some(knowledge), Some(book)) = (knowledge, book) else {
        return;
    };
    let focus = book.active_recipe_focus();
    if focus.root.is_none() {
        if out.0.is_some() {
            out.0 = None;
        }
        return;
    }
    let local = players.iter().next();
    let open = local.and_then(|(_, mode)| mode.claimed_machine());
    let player = local.map(|(entity, _)| entity);
    let machine_at = |entity| Some((entity, machines.get(entity).ok()?.kind));
    let activations: Vec<_> = runs
        .iter()
        .map(|run| (run.destination, &run.activation))
        .collect();
    let activation_of = |entity: Entity| {
        activations
            .iter()
            .find(|(destination, _)| *destination == entity)
            .map(|(_, activation)| *activation)
    };
    // Each bench's catalyst bed, for the vessels that pour over it.
    let beds: Vec<(Entity, Vec<_>)> = containers
        .iter()
        .filter_map(|(_, container, _, _, _, _, bench, _, _)| {
            let bed = &container.solution;
            bench
                .filter(|slot| slot.socket == crate::bench::BenchSocket::Catalyst)
                .map(|slot| {
                    let contents = bed.iter().map(|(id, u)| (id, u, bed.purity_of(id)));
                    (slot.bench, contents.collect())
                })
        })
        .collect();
    let bed_of = |bench: Option<&crate::bench::InBench>| {
        bench
            .filter(|slot| {
                matches!(
                    slot.socket,
                    crate::bench::BenchSocket::FeedA
                        | crate::bench::BenchSocket::FeedB
                        | crate::bench::BenchSocket::Reaction
                )
            })
            .and_then(|slot| beds.iter().find(|(b, _)| *b == slot.bench))
            .map_or(&[][..], |(_, bed)| bed.as_slice())
    };
    let mut observed: Vec<Observed> = containers
        .iter()
        .filter_map(
            |(entity, container, loaded, a, b, c, bench, bench_run, inventory)| {
                let mounted = a
                    .map(|slot| slot.0)
                    .or_else(|| b.map(|slot| slot.0))
                    .or_else(|| c.map(|slot| slot.0))
                    .or_else(|| bench.map(|slot| slot.bench));
                let open = mounted.is_some() && mounted == open;
                let stock = container.kind == crate::containers::ContainerKind::StockTank;
                let personal = inventory.map_or_else(
                    || crate::inspection::loaded_by(loaded, player),
                    |slot| player == Some(slot.owner),
                );
                (stock || open || personal).then(|| Observed {
                    solution: &container.solution,
                    activation: bench_run.map(|r| &r.0).or_else(|| activation_of(entity)),
                    machine: mounted.and_then(machine_at),
                    open,
                    nearby: bed_of(bench),
                    stock,
                })
            },
        )
        .collect();
    observed.extend(
        buffers
            .iter()
            .filter(|(entity, _)| Some(*entity) == open)
            .map(|(entity, buffer)| Observed {
                solution: &buffer.0,
                activation: activation_of(entity),
                machine: machine_at(entity),
                open: true,
                nearby: &[],
                stock: false,
            }),
    );
    let next = evaluate_for(&db, &knowledge, focus, &observed, book.focus_batch(&db));
    if out.0 != next {
        out.0 = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> (ChemDb, Knowledge) {
        let data = chem_sim::ChemData::from_ron(
            include_str!("../assets/data/chem.reagents.ron"),
            include_str!("../assets/data/chem.reactions.ron"),
        )
        .unwrap();
        let knowledge = Knowledge::new(&data);
        (ChemDb(data), knowledge)
    }

    fn vessel(db: &ChemDb, contents: &[(&str, i32)]) -> Solution {
        let mut solution = Solution::new(Units::whole(200));
        for (name, amount) in contents {
            let _ = solution.add(db.reagent(name), Units::whole(*amount));
        }
        solution
    }

    fn seen(solutions: &[Solution]) -> Vec<Observed<'_>> {
        solutions
            .iter()
            .map(|solution| Observed {
                solution,
                activation: None,
                machine: None,
                open: false,
                nearby: &[],
                stock: false,
            })
            .collect()
    }

    fn reaction(db: &ChemDb, key: &str) -> ReactionId {
        db.reactions.find(key).unwrap().id
    }

    fn focused(root: ReactionId) -> RecipeFocus {
        RecipeFocus {
            root: Some(root),
            pinned: None,
        }
    }

    #[test]
    fn follows_a_missing_recorded_prerequisite_and_returns_when_it_exists() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        let inaprovaline = reaction(&db, "inaprovaline");
        knowledge.learn(bicaridine);
        let empty = evaluate(&db, &knowledge, focused(bicaridine), &[]).unwrap();
        assert_eq!(empty.path, vec![bicaridine, inaprovaline]);
        assert_eq!(empty.workstation, Some(MachineKind::ChemMaster5000));

        let made = [vessel(&db, &[("inaprovaline", 10)])];
        let back = evaluate(&db, &knowledge, focused(bicaridine), &seen(&made)).unwrap();
        assert_eq!(back.path, vec![bicaridine]);
        assert_eq!(back.status, Status::Missing(vec![db.reagent("carbon")]));
    }

    #[test]
    fn a_catalyst_in_the_bench_bed_counts_for_the_vessels_pouring_over_it() {
        let (db, mut knowledge) = data();
        let helbital = reaction(&db, "helbital");
        knowledge.learn(helbital);
        let copper = db.reagent("copper");
        let batch = [vessel(&db, &[("carbon", 5), ("fluorine", 5), ("sugar", 5)])];
        let alone = evaluate(&db, &knowledge, focused(helbital), &seen(&batch)).unwrap();
        assert_eq!(alone.status, Status::Missing(vec![copper]));

        let bed = [(copper, Units::whole(2), 1.0)];
        let over_bed = [Observed {
            solution: &batch[0],
            activation: None,
            machine: None,
            open: true,
            nearby: &bed,
            stock: false,
        }];
        let evaluation = evaluate(&db, &knowledge, focused(helbital), &over_bed).unwrap();
        assert!(
            !matches!(
                evaluation.status,
                Status::Missing(_) | Status::Blocked(Blocker::Catalyst(_))
            ),
            "{:?}",
            evaluation.status
        );
    }

    #[test]
    fn a_target_batch_follows_a_prerequisite_until_enough_is_prepared() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        let inaprovaline = reaction(&db, "inaprovaline");
        knowledge.learn(bicaridine);
        let target = Some((db.reagent("bicaridine"), Units::whole(30)));
        let partial = [vessel(&db, &[("inaprovaline", 5)])];
        let prep = evaluate_for(
            &db,
            &knowledge,
            focused(bicaridine),
            &seen(&partial),
            target,
        )
        .unwrap();
        assert_eq!(prep.step(), inaprovaline);
        assert!(prep.target.unwrap() > Units::whole(5));
        let enough = [vessel(&db, &[("inaprovaline", 30)])];
        let ready =
            evaluate_for(&db, &knowledge, focused(bicaridine), &seen(&enough), target).unwrap();
        assert_eq!(ready.step(), bicaridine);
    }

    #[test]
    fn stocked_tanks_and_mastered_products_skip_their_recipe_branches() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        let inaprovaline = db.reagent("inaprovaline");
        knowledge.learn(bicaridine);
        knowledge
            .mastery
            .downstream
            .insert("inaprovaline".into(), 3);
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &[]).unwrap();
        assert_eq!(
            evaluation.path.len(),
            2,
            "legacy ingredient mastery does not grant direct dispensing"
        );

        let mut tank = Solution::new(Units::whole(200));
        let _ = tank.add(inaprovaline, Units::whole(40));
        let stock = Observed {
            solution: &tank,
            activation: None,
            machine: None,
            open: false,
            nearby: &[],
            stock: true,
        };
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &[stock]).unwrap();
        assert_eq!(evaluation.path, vec![bicaridine]);
        let input = &evaluation.inputs[0];
        assert_eq!((input.reagent, input.source), (inaprovaline, Source::Stock));
        assert_eq!(input.have, Units::whole(40));
        assert!(
            matches!(evaluation.status, Status::Missing(_)),
            "a tank is never the vessel being worked in: {:?}",
            evaluation.status
        );
        knowledge.mastery.made_recipes.insert("inaprovaline".into());
        for _ in 0..5 {
            knowledge.credit_mastery(
                &db,
                [inaprovaline],
                crate::knowledge::mastery::Contribution::Order,
            );
        }
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &[]).unwrap();
        assert_eq!(evaluation.path, vec![bicaridine]);
        assert_eq!(evaluation.inputs[0].source, Source::Mastered);
        assert_eq!(evaluation.workstation, Some(MachineKind::ChemMaster5000));
    }

    #[test]
    fn an_unrecorded_prerequisite_stops_the_walk_and_steers_nothing() {
        let (db, mut knowledge) = data();
        let arithrazine = reaction(&db, "arithrazine");
        let hyronalin = reaction(&db, "hyronalin");
        knowledge.learn(arithrazine);
        let evaluation = evaluate(&db, &knowledge, focused(arithrazine), &[]).unwrap();
        assert_eq!(evaluation.path, vec![arithrazine]);
        assert_eq!(evaluation.unknown, Some(hyronalin));
        assert_eq!(evaluation.inputs[0].source, Source::Unknown(hyronalin));
        // The missing compound is not stock, so no machine is suggested for it.
        assert_eq!(evaluation.workstation, Some(MachineKind::ChemMaster5000));
        let only_unknown = workstation(
            db.reactions.get(arithrazine),
            &Status::Missing(vec![db.reagent("hyronalin")]),
            &evaluation.inputs,
        );
        assert_eq!(only_unknown, None);
        // An unrecorded root is not focusable at all.
        assert!(evaluate(&db, &knowledge, focused(reaction(&db, "dexalin")), &[]).is_none());
    }

    #[test]
    fn agitated_sides_poured_together_are_not_prepared() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        knowledge.learn(bicaridine);
        let together = [vessel(&db, &[("inaprovaline", 10), ("carbon", 10)])];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &seen(&together)).unwrap();
        assert_eq!(evaluation.status, Status::Combined);

        let apart = [
            vessel(&db, &[("inaprovaline", 10)]),
            vessel(&db, &[("carbon", 6)]),
        ];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &seen(&apart)).unwrap();
        assert_eq!(evaluation.status, Status::Prepared);
        assert_eq!(evaluation.workstation, Some(MachineKind::SynthesisBench));
        assert_eq!(
            evaluation.yields,
            Some((Units::whole(12), db.reagent("carbon"))),
            "the uneven pair is limited by carbon"
        );

        let activation = db.reactions.activate_agitation(&apart[0], &apart[1]);
        let running = [Observed {
            solution: &together[0],
            activation: Some(&activation),
            machine: None,
            open: true,
            nearby: &[],
            stock: false,
        }];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &running).unwrap();
        assert_eq!(evaluation.status, Status::Reacting);
    }

    #[test]
    fn a_running_batch_consuming_its_prerequisite_does_not_restart_preparation() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        knowledge.learn(bicaridine);
        let prepared = [
            vessel(&db, &[("inaprovaline", 10)]),
            vessel(&db, &[("carbon", 10)]),
        ];
        let activation = db.reactions.activate_agitation(&prepared[0], &prepared[1]);
        // Nearly all inaprovaline gone and some bicaridine formed, still running.
        let mut late = vessel(&db, &[("carbon", 2), ("bicaridine", 16)]);
        let _ = late.add(db.reagent("inaprovaline"), Units::from_f64(0.5));
        let running = [Observed {
            solution: &late,
            activation: Some(&activation),
            machine: None,
            open: false,
            nearby: &[],
            stock: false,
        }];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &running).unwrap();
        assert_eq!(evaluation.path, vec![bicaridine]);
        assert_eq!(evaluation.status, Status::Reacting);
        // Once it has run out, the product is what is reported, leftovers
        // and all - not a call to prepare more inaprovaline.
        let done = [vessel(&db, &[("bicaridine", 20), ("carbon", 2)])];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &seen(&done)).unwrap();
        assert_eq!(evaluation.path, vec![bicaridine]);
        assert_eq!(evaluation.status, Status::Formed(Units::whole(20)));

        // A bottle of it in hand does not hide the next batch being set up.
        let repeat = [
            vessel(&db, &[("bicaridine", 20)]),
            vessel(&db, &[("inaprovaline", 10)]),
            vessel(&db, &[("carbon", 10)]),
        ];
        let evaluation = evaluate(&db, &knowledge, focused(bicaridine), &seen(&repeat)).unwrap();
        assert_eq!(evaluation.status, Status::Prepared);
        assert_eq!(
            evaluation.yields.map(|(units, _)| units),
            Some(Units::whole(20))
        );
    }

    #[test]
    fn catalysts_and_heat_are_reported_as_blockers() {
        let (db, mut knowledge) = data();
        let dexalin = reaction(&db, "dexalin");
        knowledge.learn(dexalin);
        let oxygen = [vessel(&db, &[("oxygen", 10)])];
        let evaluation = evaluate(&db, &knowledge, focused(dexalin), &seen(&oxygen)).unwrap();
        assert_eq!(
            evaluation.status,
            Status::Missing(vec![db.reagent("plasma")]),
            "a catalyst that is absent is missing, not a condition"
        );

        let heated = db
            .reactions
            .iter()
            .find(|r| {
                r.min_temp
                    .is_some_and(|min| min > chem_sim::Kelvin::AMBIENT)
                    && r.max_ph.is_none()
                    && r.min_purity.is_none()
                    && r.min_ph.is_none()
                    && !r.residue
                    && r.process.is_ambient()
                    && r.catalysts.is_empty()
            })
            .unwrap();
        knowledge.learn(heated.id);
        let mut cold = Solution::new(Units::whole(200));
        for &(id, amount) in &heated.reactants {
            let _ = cold.add(id, amount * 5);
        }
        let evaluation = evaluate(&db, &knowledge, focused(heated.id), &seen(&[cold])).unwrap();
        assert_eq!(
            evaluation.status,
            Status::Blocked(Blocker::TooCold(heated.min_temp.unwrap()))
        );
        assert_eq!(evaluation.workstation, Some(MachineKind::ReactionChamber));
    }

    #[test]
    fn a_staged_recipe_reports_the_stage_it_stalled_before() {
        let (db, mut knowledge) = data();
        let agent = reaction(&db, "stabilizing_agent");
        knowledge.learn(agent);
        let fresh = [vessel(&db, &[("iron", 10), ("oxygen", 10)])];
        let evaluation = evaluate(&db, &knowledge, focused(agent), &seen(&fresh)).unwrap();
        assert_eq!(
            evaluation.status,
            Status::Missing(vec![db.reagent("hydrogen")])
        );

        let feeding = [
            vessel(&db, &[("saltwater", 20), ("water", 10)]),
            vessel(&db, &[("sugar", 4)]),
        ];
        let glucose = reaction(&db, "saline_glucose");
        knowledge.learn(glucose);
        let evaluation = evaluate(&db, &knowledge, focused(glucose), &seen(&feeding)).unwrap();
        assert_eq!(
            evaluation.status,
            Status::Prepared,
            "sugar waits in its own feed"
        );
        assert_eq!(evaluation.workstation, Some(MachineKind::SynthesisBench));
        assert_eq!(
            evaluation.yields.map(|(_, limiting)| limiting),
            Some(db.reagent("sugar"))
        );

        let unfinished = [vessel(&db, &[("stabilizing_agent_unfinished", 6)])];
        let evaluation = evaluate(&db, &knowledge, focused(agent), &seen(&unfinished)).unwrap();
        assert!(
            matches!(evaluation.status, Status::Reacting | Status::Paused { .. }),
            "{:?}",
            evaluation.status
        );
    }

    #[test]
    fn a_pinned_step_overrides_auto_follow_until_it_leaves_the_chain() {
        let (db, mut knowledge) = data();
        let bicaridine = reaction(&db, "bicaridine");
        let inaprovaline = reaction(&db, "inaprovaline");
        knowledge.learn(bicaridine);
        let made = [vessel(&db, &[("inaprovaline", 10)])];
        let mut focus = focused(bicaridine);
        focus.pin(inaprovaline);
        let evaluation = evaluate(&db, &knowledge, focus, &seen(&made)).unwrap();
        assert_eq!(evaluation.path, vec![bicaridine, inaprovaline]);

        focus.pin(bicaridine);
        let evaluation = evaluate(&db, &knowledge, focus, &[]).unwrap();
        assert_eq!(
            evaluation.path,
            vec![bicaridine],
            "pinning the root skips its prerequisites"
        );

        focus.pinned = Some(reaction(&db, "kelotane"));
        let evaluation = evaluate(&db, &knowledge, focus, &[]).unwrap();
        assert_eq!(
            evaluation.path,
            vec![bicaridine, inaprovaline],
            "a pin outside the chain is ignored"
        );
    }
}
