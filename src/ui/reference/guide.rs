//! Local advice derived from the same orders and vessels the player can read.
use super::super::*;
use super::analysis;
use super::waypoint::Destination;
use super::Tab;
use crate::{
    analysis_reports::{AnalysisOrder, SampleId},
    crew::AtCounter,
    lab::DeliveryLane,
    order_intake::AcceptedOrder,
    orders::{self, OrderKind, Remedy},
    recipe_focus::{is_operating_blocker, Batch, Evaluation, Source, Status},
};
use bevy::ecs::system::SystemParam;
use chem_sim::{Reaction, ReactionProcess, Solution};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrderKey {
    pub(in crate::ui) entity: Entity,
    pub(in crate::ui) sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    UseBatch(ReagentId),
    Dispense(ReagentId),
    DrawStock(ReagentId),
    Recipe(ReactionId, ReagentId),
    Analysis,
}

impl Method {
    pub(in crate::ui) fn product(self) -> Option<ReagentId> {
        match self {
            Self::UseBatch(id) | Self::Dispense(id) | Self::DrawStock(id) | Self::Recipe(_, id) => {
                Some(id)
            }
            Self::Analysis => None,
        }
    }

    pub(in crate::ui) fn reaction(self) -> Option<ReactionId> {
        match self {
            Self::Recipe(reaction, _) => Some(reaction),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrderGoal {
    pub(in crate::ui) key: OrderKey,
    pub(in crate::ui) method: Method,
    pub(in crate::ui) amount: Units,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choice {
    pub(super) method: Method,
    pub(super) title: String,
    pub(super) reason: String,
    pub(super) reward: Option<Medal>,
    effort: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct OrderPage {
    pub(super) key: OrderKey,
    pub(super) name: String,
    pub(super) requirements: String,
    pub(super) amount: Units,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Advice {
    pub(super) page: OrderPage,
    pub(super) choices: Vec<Choice>,
    pub(super) study: Option<ReactionId>,
    pub(super) missing: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Phase {
    Prepare,
    Fix,
    Wait,
    Package,
    Deliver,
    AtWindow,
    Analyze,
    ReturnSample,
    Returned,
    Complete,
    Closed,
    Restock,
    Restocked,
}

impl Phase {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Prepare => "Next step",
            Self::Fix => "Needs attention",
            Self::Wait => "In progress",
            Self::Package => "Package",
            Self::Deliver => "Ready to deliver",
            Self::AtWindow => "At the window",
            Self::Analyze => "Analyze the sample",
            Self::ReturnSample => "Return the sample",
            Self::Returned => "Sample returned",
            Self::Complete => "Batch ready",
            Self::Closed => "Order closed",
            Self::Restock => "Medical restock",
            Self::Restocked => "Stocked",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Instruction {
    pub(super) phase: Phase,
    pub(super) text: String,
    pub(super) destination: Option<Destination>,
}

impl Instruction {
    pub(super) fn new(phase: Phase, text: impl Into<String>) -> Self {
        Self {
            phase,
            text: text.into(),
            destination: None,
        }
    }

    fn at(self, kind: MachineKind) -> Self {
        self.toward(Destination::Equipment(kind))
    }

    pub(super) fn toward(mut self, destination: impl Into<Option<Destination>>) -> Self {
        self.destination = destination.into();
        self
    }
}

#[derive(Resource, Default, PartialEq, Eq)]
pub(in crate::ui) struct Readout {
    pub(in crate::ui) orders: Vec<OrderPage>,
    pub(in crate::ui) advice: Option<Advice>,
    pub(in crate::ui) instruction: Option<Instruction>,
    returned: Option<OrderKey>,
}

impl Readout {
    pub(in crate::ui) fn phase(&self) -> Option<Phase> {
        self.instruction.as_ref().map(|step| step.phase)
    }

    pub(in crate::ui) fn at_handoff(&self, kind: MachineKind) -> bool {
        matches!(
            (self.phase(), kind),
            (Some(Phase::Package), MachineKind::Packager)
                | (
                    Some(Phase::Deliver | Phase::AtWindow),
                    MachineKind::Packager | MachineKind::DeliveryWindow
                )
                | (Some(Phase::Analyze), MachineKind::Analyzer)
                | (
                    Some(Phase::ReturnSample),
                    MachineKind::Analyzer | MachineKind::DeliveryWindow
                )
        )
    }
}

type Accepted<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CrewMember,
        &'static Order,
        &'static AcceptedOrder,
        Option<&'static AtCounter>,
        Has<crate::security_case::OrderHold>,
    ),
>;

#[derive(SystemParam)]
pub(in crate::ui) struct WorldView<'w, 's> {
    orders: Accepted<'w, 's>,
    players: Query<'w, 's, (Entity, &'static InteractionMode), With<LocalPlayer>>,
    analysis_orders: Query<'w, 's, &'static AnalysisOrder>,
    analysis: analysis::Lab<'w, 's>,
    containers: Query<
        'w,
        's,
        (
            &'static Container,
            Option<&'static InventorySlot>,
            Option<&'static crate::containers::LoadedBy>,
            Option<&'static InSlot>,
            Option<&'static InSlotB>,
            Option<&'static InSlotC>,
            Option<&'static crate::bench::InBench>,
        ),
    >,
    packagers: Query<'w, 's, &'static crate::machines::ContainerStock>,
    machines: Query<
        'w,
        's,
        (
            &'static Machine,
            Option<&'static DeliveryLane>,
            Option<&'static Transform>,
        ),
    >,
    buffers: Query<
        'w,
        's,
        (
            Entity,
            &'static Buffer,
            Option<&'static crate::containers::LoadedBy>,
            Has<crate::machines::Filling>,
        ),
    >,
    bench_states: Query<'w, 's, &'static crate::bench::BenchState>,
    produce: Query<
        'w,
        's,
        (
            &'static crate::produce::Produce,
            Option<&'static InventorySlot>,
        ),
    >,
    catalog: Option<Res<'w, ProduceCatalog>>,
    delivery_stations: Option<Res<'w, crate::lab::DeliveryStations>>,
}

#[derive(Clone, Copy)]
struct BenchWork<'a> {
    state: &'a crate::bench::BenchState,
    feeds: [Option<&'a Container>; 2],
    reactor: Option<&'a Container>,
    catalyst: Option<&'a Container>,
    collection: Option<&'a Container>,
}

impl WorldView<'_, '_> {
    fn bench(&self, opened: Option<Entity>) -> Option<BenchWork<'_>> {
        use crate::bench::BenchSocket::{Catalyst, Collection, FeedA, FeedB, Reaction};
        let opened = opened?;
        let state = self.bench_states.get(opened).ok()?;
        let mut work = BenchWork {
            state,
            feeds: [None; 2],
            reactor: None,
            catalyst: None,
            collection: None,
        };
        for (container, _, _, _, _, _, slot) in &self.containers {
            match slot
                .filter(|slot| slot.bench == opened)
                .map(|slot| slot.socket)
            {
                Some(FeedA) => work.feeds[0] = Some(container),
                Some(FeedB) => work.feeds[1] = Some(container),
                Some(Reaction) => work.reactor = Some(container),
                Some(Catalyst) => work.catalyst = Some(container),
                Some(Collection) => work.collection = Some(container),
                _ => {}
            }
        }
        Some(work)
    }
}

#[derive(Clone, Copy)]
struct Vessel<'a> {
    solution: &'a Solution,
    kind: ContainerKind,
    place: VesselPlace,
    machine: Option<Entity>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VesselPlace {
    Carried,
    Tray(DeliveryLane),
    Nearby,
    BenchFeed(crate::bench::BenchSocket),
    BenchCollection,
    Reactor,
    Packager { filling: bool },
    Mounted(MachineKind),
}

impl Vessel<'_> {
    fn destination(self) -> Option<Destination> {
        self.machine.map(Destination::Machine).or_else(|| {
            let kind = match self.place {
                VesselPlace::BenchFeed(_) | VesselPlace::BenchCollection | VesselPlace::Reactor => {
                    MachineKind::SynthesisBench
                }
                VesselPlace::Packager { .. } => MachineKind::Packager,
                VesselPlace::Mounted(kind) => kind,
                VesselPlace::Tray(lane) => return Some(Destination::Window(lane)),
                VesselPlace::Carried | VesselPlace::Nearby => return None,
            };
            Some(Destination::Equipment(kind))
        })
    }
}

#[derive(Default)]
struct Supplies<'a> {
    vessels: Vec<Vessel<'a>>,
    tanks: Vec<&'a Container>,
    forms: HashSet<ContainerKind>,
    produce: HashMap<ReagentId, Units>,
    bench: Option<BenchWork<'a>>,
}

impl<'a> Supplies<'a> {
    fn read(world: &'a WorldView, player: Entity, open: Option<Entity>) -> Self {
        let mut supplies = Self::default();
        supplies.bench = world.bench(open);
        for (container, inventory, loaded, a, b, c, bench) in &world.containers {
            if container.kind == ContainerKind::StockTank {
                supplies.tanks.push(container);
                continue;
            }
            let carried = inventory.is_some_and(|slot| slot.owner == player);
            if inventory.is_some() && !carried {
                continue;
            }
            let in_open = open.is_some_and(|machine| {
                a.is_some_and(|slot| slot.0 == machine)
                    || b.is_some_and(|slot| slot.0 == machine)
                    || c.is_some_and(|slot| slot.0 == machine)
                    || bench.is_some_and(|slot| slot.bench == machine)
            });
            if carried || in_open || crate::inspection::loaded_by(loaded, Some(player)) {
                let machine = a
                    .map(|slot| slot.0)
                    .or_else(|| b.map(|slot| slot.0))
                    .or_else(|| c.map(|slot| slot.0));
                let mounted = machine.and_then(|machine| world.machines.get(machine).ok());
                let place = if carried {
                    VesselPlace::Carried
                } else if let Some(slot) = bench {
                    use crate::bench::BenchSocket::*;
                    match slot.socket {
                        Reaction => VesselPlace::Reactor,
                        Collection => VesselPlace::BenchCollection,
                        FeedA | FeedB => VesselPlace::BenchFeed(slot.socket),
                        Catalyst => continue,
                    }
                } else if let Some((machine, lane, at)) = mounted {
                    if machine.kind == MachineKind::DeliveryWindow {
                        let lane = lane.copied().or_else(|| {
                            world.delivery_stations.as_deref()?.lane_at(at?.translation)
                        });
                        VesselPlace::Tray(lane.unwrap_or_default())
                    } else {
                        VesselPlace::Mounted(machine.kind)
                    }
                } else {
                    VesselPlace::Nearby
                };
                supplies.vessels.push(Vessel {
                    solution: &container.solution,
                    kind: container.kind,
                    place,
                    machine: if carried {
                        None
                    } else {
                        bench.map(|slot| slot.bench).or(machine)
                    },
                });
            }
        }
        for (machine, buffer, loaded, filling) in &world.buffers {
            if (open == Some(machine) || crate::inspection::loaded_by(loaded, Some(player)))
                && world
                    .machines
                    .get(machine)
                    .is_ok_and(|(machine, ..)| machine.kind == MachineKind::Packager)
            {
                supplies.vessels.push(Vessel {
                    solution: &buffer.0,
                    kind: ContainerKind::LargeBeaker,
                    place: VesselPlace::Packager { filling },
                    machine: Some(machine),
                });
            }
        }
        supplies.forms.extend(
            crate::machines::packaging::FORMS
                .into_iter()
                .filter(|&form| world.packagers.iter().any(|stock| stock.count(form) > 0)),
        );
        if let Some(catalog) = world.catalog.as_deref() {
            for (produce, _) in world
                .produce
                .iter()
                .filter(|(_, slot)| slot.is_none_or(|slot| slot.owner == player))
            {
                for (id, amount) in catalog.get(produce.0).yields_at(produce.1) {
                    *supplies.produce.entry(id).or_default() += amount;
                }
            }
        }
        supplies
    }

    fn has_input(&self, db: &ChemDb, knowledge: &Knowledge, id: ReagentId, amount: Units) -> bool {
        knowledge.is_reagent_unlocked(db, id)
            || self
                .tanks
                .iter()
                .any(|tank| tank.solution.volume_of(id) >= amount)
            || self
                .vessels
                .iter()
                .any(|vessel| vessel.solution.volume_of(id) >= amount)
            || self
                .produce
                .get(&id)
                .is_some_and(|&yielded| yielded >= amount)
    }
}

#[derive(Clone, Copy)]
struct Request<'a> {
    key: OrderKey,
    name: &'a str,
    order: &'a Order,
    lane: Option<DeliveryLane>,
    on_hold: bool,
    sample: Option<SampleId>,
}

impl Request<'_> {
    fn page(self, db: &ChemDb) -> OrderPage {
        let mut requirements = crate::order_intake::requirements(self.order, db);
        if self.order.remedy.is_some() && self.order.minimum_purity > 0.0 {
            requirements.push_str(&format!(
                ". At least {:.0}% purity",
                self.order.minimum_purity * 100.0
            ));
        }
        if self.on_hold {
            requirements.push_str(" (on hold)");
        }
        OrderPage {
            key: self.key,
            name: self.name.into(),
            requirements,
            amount: self.order.amount,
        }
    }
}

pub(in crate::ui) fn update(
    db: Res<ChemDb>,
    knowledge: Res<Knowledge>,
    book: Res<BookView>,
    focus: Option<Res<crate::recipe_focus::FocusEvaluation>>,
    world: WorldView,
    mut readout: ResMut<Readout>,
    mut synthesis_steps: Local<Option<HashMap<ReagentId, u32>>>,
) {
    let Some((player, mode)) = world.players.iter().next() else {
        return;
    };
    let in_reference = matches!(
        *mode,
        InteractionMode::UsingMachine(_) | InteractionMode::ReadingBook(_)
    );
    let state = &book.notebook;
    let active = book.guide_active();
    let mut next = Readout::default();
    if in_reference || active {
        let mut orders: Vec<_> = world
            .orders
            .iter()
            .map(|(entity, member, order, accepted, at, on_hold)| Request {
                key: OrderKey {
                    entity,
                    sequence: accepted.sequence,
                },
                name: &member.name,
                order,
                lane: at.map(|counter| counter.0),
                on_hold,
                sample: world
                    .analysis_orders
                    .get(entity)
                    .ok()
                    .filter(|analysis| analysis.sequence == accepted.sequence)
                    .map(|analysis| analysis.sample),
            })
            .collect();
        orders.sort_by_key(|order| (order.key.sequence, order.key.entity));
        if in_reference {
            next.orders = orders.iter().map(|order| order.page(&db)).collect();
        }
        let selected = (in_reference && state.tab == Tab::Orders)
            .then_some(state.order)
            .flatten()
            .and_then(|key| orders.iter().find(|order| order.key == key).copied());
        let evaluation = focus
            .as_deref()
            .and_then(|focus| focus.0.as_ref())
            .filter(|focus| Some(focus.root) == book.active_recipe_focus().root);
        if selected.is_some() || state.goal.is_some() {
            let open = mode.claimed_machine();
            let supplies = if selected
                .is_some_and(|request| request.order.remedy != Some(Remedy::Analysis))
                || state
                    .goal
                    .is_some_and(|goal| goal.method != Method::Analysis)
            {
                Supplies::read(&world, player, open)
            } else {
                Supplies::default()
            };
            let steps = synthesis_steps.get_or_insert_with(|| db.synthesis_steps());
            if let Some(order) = selected {
                next.advice = Some(advise(&db, &knowledge, order, &supplies, steps));
            }
            if let Some(goal) = state.goal {
                let returned = goal.method == Method::Analysis
                    && (readout.returned == Some(goal.key)
                        || world
                            .analysis_orders
                            .get(goal.key.entity)
                            .is_ok_and(|analysis| {
                                analysis.sequence == goal.key.sequence && analysis.returned
                            }));
                next.returned = returned.then_some(goal.key);
                next.instruction = Some(if returned {
                    Instruction::new(
                        Phase::Returned,
                        "Security received the original sample and its report.",
                    )
                } else {
                    orders
                        .iter()
                        .find(|request| request.key == goal.key)
                        .map_or_else(
                            || {
                                Instruction::new(
                                    Phase::Closed,
                                    "This request is no longer open. You can choose another order.",
                                )
                            },
                            |order| {
                                if order.on_hold {
                                    Instruction::new(
                                        Phase::Wait,
                                        format!(
                                            "This order is on hold. Return when {} is available.",
                                            order.name
                                        ),
                                    )
                                } else if goal.method == Method::Analysis {
                                    world.analysis.instruction(
                                        &db,
                                        player,
                                        open,
                                        (order.key.entity, order.name, order.lane),
                                        order.sample,
                                    )
                                } else {
                                    order_instruction(
                                        &db,
                                        *order,
                                        goal.method,
                                        evaluation,
                                        &supplies,
                                        &orders,
                                        steps,
                                    )
                                }
                            },
                        )
                });
            }
        }
        if state.goal.is_none() {
            next.instruction = evaluation.map(|evaluation| {
                if matches!(&evaluation.status, Status::Missing(_))
                    && book.active_recipe_focus().pinned.is_none()
                {
                    if let Some((product, amount)) = book
                        .focus_batch(&db)
                        .filter(|&(id, _)| knowledge.is_mastered_product(&db, id))
                    {
                        return dispense_instruction(&db, product, amount);
                    }
                }
                recipe_instruction(&db, evaluation, world.bench(mode.claimed_machine()))
            });
        }
        if let Some(instruction) = state.mentor.instruction() {
            next.instruction = Some(instruction.clone());
        }
    }
    if *readout != next {
        *readout = next;
    }
}

struct Missing {
    reason: String,
    study: Option<ReactionId>,
}

fn prep_steps(
    db: &ChemDb,
    knowledge: &Knowledge,
    supplies: &Supplies,
    reaction: &Reaction,
    output: ReagentId,
    target: Units,
    visiting: &mut HashSet<ReactionId>,
) -> Result<usize, Missing> {
    let no_batch = || Missing {
        reason: "This method needs more material than a single batch can hold.".into(),
        study: None,
    };
    let batch = Batch::for_product(reaction, output, target).ok_or_else(no_batch)?;
    let total_input: i64 = reaction
        .reactants
        .iter()
        .map(|(_, amount)| i64::from(batch.input(*amount).map_or(i32::MAX, Units::raw)))
        .sum();
    let capacity = i64::from(ContainerKind::LargeBeaker.capacity().raw());
    if total_input > capacity || i64::from(batch.output.raw()) > capacity {
        return Err(no_batch());
    }
    if !visiting.insert(reaction.id) {
        return Err(Missing {
            reason: "This method needs an ingredient you have not made yet.".into(),
            study: None,
        });
    }
    let own_steps = match reaction.process {
        ReactionProcess::Staged => db.reactions.stages(reaction.id).count().max(1),
        ReactionProcess::Agitated { .. } => 2,
        ReactionProcess::Ambient => 1 + usize::from(needs_reaction_chamber(reaction)),
    };
    let count = reaction
        .reactants
        .iter()
        .map(|&(id, amount)| (id, batch.input(amount)))
        .chain(
            reaction
                .catalysts
                .iter()
                .map(|&(id, amount)| (id, Some(amount))),
        )
        .try_fold(own_steps, |count, (id, required)| {
            let required = required.ok_or_else(no_batch)?;
            if supplies.has_input(db, knowledge, id, required) {
                return Ok(count);
            }
            let source = crate::recipe_focus::source(db, knowledge, id);
            let Source::Make(parent) = source else {
                let name = &db.reagents.get(id).name;
                return Err(Missing {
                    reason: format!("You still need {required} of {name}."),
                    study: match source {
                        Source::Unknown(id) => Some(id),
                        _ => None,
                    },
                });
            };
            prep_steps(
                db,
                knowledge,
                supplies,
                db.reactions.get(parent),
                id,
                required,
                visiting,
            )
            .map(|cost| count + cost)
        });
    visiting.remove(&reaction.id);
    count
}

fn product_solution(db: &ChemDb, product: ReagentId, amount: Units, purity: f32) -> Solution {
    let mut solution = Solution::new(amount);
    let _ = solution.add_profiled(product, amount, purity, db.reagents.get(product).ph);
    solution
}

fn advise(
    db: &ChemDb,
    knowledge: &Knowledge,
    request: Request,
    supplies: &Supplies,
    steps: &HashMap<ReagentId, u32>,
) -> Advice {
    let order = request.order;
    let mut advice = Advice {
        page: request.page(db),
        choices: Vec::new(),
        study: None,
        missing: None,
    };
    if order.remedy == Some(Remedy::Analysis) {
        advice.choices.push(Choice {
            method: Method::Analysis,
            title: "Analyze the original sample".into(),
            reason: "Return the sample with its printed report clipped to the bottle.".into(),
            reward: None,
            effort: 0,
        });
        return advice;
    }
    let wanted = orders::wanted_for(order, OrderKind::Normal, db);
    let book_order = BookOrder {
        entity: request.key.entity,
        sequence: request.key.sequence,
        label: String::new(),
        wanted,
        amount: order.amount,
        minimum_purity: order.minimum_purity,
        success_base: orders::reputation_delta(
            orders::Outcome::Success,
            order.waited,
            order.patience,
            1,
        ),
    };
    let mut add = |method: Method, verb: &str, reason: &str, effort| {
        let Some(product) = method.product() else {
            return;
        };
        advice.choices.push(Choice {
            method,
            title: format!("{verb} {}", db.reagents.get(product).name),
            reason: reason.into(),
            reward: book_order.tier_for(db, product),
            effort,
        });
    };
    for vessel in &supplies.vessels {
        let packed = crate::machines::packaging::FORMS.contains(&vessel.kind)
            && deliverable(order, *vessel, db, steps);
        let can_package = !chem_sim::is_reacting(vessel.solution, &db.reactions)
            && choose_package(db, order, vessel.solution, &supplies.forms, steps).is_some();
        if packed || can_package {
            if let Some((id, _)) = vessel
                .solution
                .iter()
                .find(|(id, _)| wanted.accepts(db, *id))
            {
                add(
                    Method::UseBatch(id),
                    "Use",
                    if packed {
                        "You have a package that meets the order."
                    } else {
                        "You have a batch ready to package for this order."
                    },
                    0,
                );
            }
        }
    }
    let matches = |id| {
        wanted.accepts(db, id) && wanted.mixture_ok(&product_solution(db, id, order.amount, 1.0))
    };
    for reagent in db.reagents.iter().filter(|reagent| matches(reagent.id)) {
        let id = reagent.id;
        if knowledge.is_reagent_unlocked(db, id)
            && knowledge.dispense_purity() >= order.minimum_purity
        {
            add(
                Method::Dispense(id),
                "Dispense",
                if reagent.dispensable {
                    "Available directly at the ChemMaster 5000."
                } else {
                    "Available in the ChemMaster 5000's Mastery tab."
                },
                1,
            );
        } else if supplies.tanks.iter().any(|tank| {
            tank.solution.volume_of(id) >= order.amount
                && tank.solution.purity_of(id) >= order.minimum_purity
                && wanted.mixture_ok(&tank.solution)
        }) {
            add(
                Method::DrawStock(id),
                "Draw",
                "A stock tank already holds enough for this order.",
                1,
            );
        }
    }
    let mut visible_hint: Option<(ReactionId, bool)> = None;
    for reaction in db.reactions.iter().filter(|reaction| !reaction.residue) {
        for product in reaction.product_ids().filter(|&product| matches(product)) {
            if !knowledge.is_known(reaction.id) {
                let revealed = !knowledge.visible_hints(db, reaction.id).is_empty();
                if visible_hint.is_none_or(|(_, current)| revealed && !current) {
                    visible_hint = Some((reaction.id, revealed));
                }
                continue;
            }
            match prep_steps(
                db,
                knowledge,
                supplies,
                reaction,
                product,
                order.amount,
                &mut HashSet::new(),
            ) {
                Ok(cost) => add(
                    Method::Recipe(reaction.id, product),
                    "Make",
                    "You can make this with available ingredients.",
                    cost + 1,
                ),
                Err(missing)
                    if advice.missing.is_none()
                        || (advice.study.is_none() && missing.study.is_some()) =>
                {
                    advice.study = missing.study;
                    advice.missing = Some(missing.reason);
                }
                Err(_) => {}
            }
        }
    }
    advice
        .choices
        .sort_by(|a, b| a.effort.cmp(&b.effort).then_with(|| a.title.cmp(&b.title)));
    advice.choices.dedup_by_key(|choice| choice.method);
    if advice.choices.is_empty() {
        advice.study = advice.study.or(visible_hint.map(|(id, _)| id));
        if advice.missing.is_none() {
            advice.missing = Some(if advice.study.is_some() {
                "You need to record a method that can fill this order.".into()
            } else {
                "No available supply or recorded method can fill this order right now.".into()
            });
        }
    }
    advice
}

fn deliverable(
    order: &Order,
    vessel: Vessel,
    db: &ChemDb,
    steps: &HashMap<ReagentId, u32>,
) -> bool {
    orders::predict(order, vessel.solution, vessel.kind, db, steps)
        .outcome
        .is_good()
        && !chem_sim::is_reacting(vessel.solution, &db.reactions)
}

fn packaged_portion(
    db: &ChemDb,
    order: &Order,
    solution: &Solution,
    form: ContainerKind,
    steps: &HashMap<ReagentId, u32>,
) -> bool {
    if !crate::machines::packaging::FORMS.contains(&form)
        || form.capacity() < order.amount
        || solution.total_volume() < order.amount
        || (form.charge_fuse().is_some()
            && !solution
                .iter()
                .any(|(id, _)| db.reagents.get(id).explosive.is_some()))
    {
        return false;
    }
    let mut remaining = solution.clone();
    let mut portion = Solution::new(form.capacity());
    remaining.transfer_to(&mut portion, order.amount);
    orders::predict(order, &portion, form, db, steps)
        .outcome
        .is_good()
}

fn delivery_instruction(
    db: &ChemDb,
    request: Request,
    orders: &[Request],
    vessel: Vessel,
) -> Instruction {
    let name = request.name;
    let shared = orders.iter().any(|other| {
        other.key != request.key
            && other.lane == request.lane
            && other.order.remaining() <= request.order.remaining()
            && orders::grade(
                orders::wanted_for(other.order, OrderKind::Normal, db),
                other.order.amount,
                vessel.solution,
                vessel.kind,
                db,
            )
            .0 != orders::Outcome::Wrong
    });
    let lane = request.lane.filter(|_| !shared);
    let text = match lane {
        Some(DeliveryLane::Public) => {
            format!("Put the batch in a tray at the Delivery Window for {name}.")
        }
        Some(DeliveryLane::Medical) => {
            format!("Put the batch in a tray at the Medical Delivery Window for {name}.")
        }
        None => format!("Hold the batch in your active hand and interact with {name}."),
    };
    Instruction::new(Phase::Deliver, text).toward(lane.map(Destination::Window))
}

fn dispense_instruction(db: &ChemDb, product: ReagentId, amount: Units) -> Instruction {
    let reagent = db.reagents.get(product);
    let name = &reagent.name;
    let location = if reagent.dispensable {
        "at the ChemMaster 5000"
    } else {
        "from the ChemMaster 5000's Mastery tab"
    };
    Instruction::new(
        Phase::Prepare,
        format!("Load a clean vessel and dispense {amount} of {name} {location}."),
    )
    .at(MachineKind::ChemMaster5000)
}

fn order_instruction(
    db: &ChemDb,
    request: Request,
    method: Method,
    evaluation: Option<&Evaluation>,
    supplies: &Supplies,
    orders: &[Request],
    steps: &HashMap<ReagentId, u32>,
) -> Instruction {
    let order = request.order;
    if supplies
        .bench
        .is_some_and(|bench| bench.state.collection.running)
        && supplies.vessels.iter().any(|vessel| {
            matches!(
                vessel.place,
                VesselPlace::Reactor | VesselPlace::BenchCollection
            ) && vessel
                .solution
                .volume_of(method.product().unwrap_or(order.reagent))
                .is_positive()
        })
    {
        return Instruction::new(
            Phase::Wait,
            "Wait for Collection to finish moving the batch.",
        );
    }
    let ready = supplies
        .vessels
        .iter()
        .copied()
        .filter(|&vessel| {
            crate::machines::packaging::FORMS.contains(&vessel.kind)
                && deliverable(order, vessel, db, steps)
        })
        .min_by_key(|vessel| {
            let finished = matches!(vessel.place, VesselPlace::Carried | VesselPlace::Tray(_));
            let preferred = order.preferred_form == Some(vessel.kind);
            (!finished, !preferred)
        });
    if let Some(vessel) = ready {
        if matches!(vessel.place, VesselPlace::Tray(lane) if Some(lane) == request.lane) {
            return Instruction::new(
                Phase::AtWindow,
                format!(
                    "Leave the batch in the tray for {} to collect.",
                    request.name
                ),
            );
        }
        return match vessel.place {
            VesselPlace::Carried => delivery_instruction(db, request, orders, vessel),
            _ => Instruction::new(
                Phase::Prepare,
                take_batch(vessel.place, supplies.bench, order.amount)
                    .unwrap_or_else(|| "Pick up the package to continue.".into()),
            )
            .toward(vessel.destination()),
        };
    }
    let stable = || {
        supplies
            .vessels
            .iter()
            .copied()
            .filter(|vessel| !chem_sim::is_reacting(vessel.solution, &db.reactions))
    };
    if let Some((vessel, form)) = stable()
        .filter_map(|vessel| {
            let form = choose_package(db, order, vessel.solution, &supplies.forms, steps)?;
            Some((vessel, form))
        })
        .min_by_key(|(vessel, _)| match vessel.place {
            VesselPlace::Packager { .. } => 0,
            VesselPlace::Mounted(MachineKind::Packager) => 1,
            VesselPlace::Carried => 2,
            _ => 3,
        })
    {
        let amount = order.amount;
        let package = |text| Instruction::new(Phase::Package, text);
        let packager = |text| package(text).at(MachineKind::Packager);
        return match vessel.place {
            VesselPlace::Packager { filling: true } => Instruction::new(
                Phase::Package,
                "Wait for the Packager to finish filling the package.",
            ),
            _ if !supplies.forms.contains(&form) => packager(format!(
                "Restock {} at the Packager so you can package {amount}.",
                form.label().to_lowercase()
            )),
            VesselPlace::Packager { filling: false } => package(format!(
                "Select {} and {amount}, then press Package.",
                form.label()
            ))
            .toward(vessel.destination()),
            VesselPlace::Mounted(MachineKind::Packager) => {
                Instruction::new(Phase::Package, "Choose Pour into vessel at the Packager.")
                    .toward(vessel.destination())
            }
            VesselPlace::Carried => packager(format!(
                "Load the batch into the Packager. Package {amount} in a {} before delivery.",
                form.label().to_lowercase()
            )),
            _ => package(
                take_batch(vessel.place, supplies.bench, amount)
                    .unwrap_or_else(|| "Pick up the batch and take it to the Packager.".into()),
            )
            .toward(vessel.destination()),
        };
    }

    let product = method.product().unwrap();
    let name = &db.reagents.get(product).name;
    let mut issue = None;
    for vessel in stable().filter(|vessel| vessel.solution.volume_of(product) >= order.amount) {
        if vessel.solution.len() > 1 {
            let mut isolated = Solution::unbounded();
            let _ = isolated.add_profiled(
                product,
                order.amount,
                vessel.solution.purity_of(product),
                vessel.solution.reagent_ph(product),
            );
            isolated.temperature = vessel.solution.temperature;
            if choose_package(db, order, &isolated, &supplies.forms, steps).is_some() {
                return separation_step(vessel, supplies.bench, product, name, order.amount);
            }
        }
        issue = match orders::predict(order, vessel.solution, vessel.kind, db, steps).outcome {
            orders::Outcome::Impure => Some(
                Instruction::new(
                    Phase::Fix,
                    format!(
                        "Purify {name} at the Analyzer to at least {:.0}%.",
                        order.minimum_purity * 100.0
                    ),
                )
                .at(MachineKind::Analyzer),
            ),
            orders::Outcome::Overdose => Some(
                Instruction::new(
                    Phase::Fix,
                    format!(
                        "Use the Packager to measure {} into a suitable package.",
                        order.amount
                    ),
                )
                .at(MachineKind::Packager),
            ),
            orders::Outcome::Wrong => Some(Instruction::new(
                Phase::Fix,
                "Check the batch pH against the order before delivery.",
            )),
            outcome if outcome.is_good() => Some(Instruction::new(
                Phase::Fix,
                format!(
                    "The Packager has no form that can hold {} for this order.",
                    order.amount
                ),
            )),
            _ => issue,
        };
    }
    if let Some(issue) = issue {
        return issue;
    }
    match method {
        Method::Recipe(reaction, _) => evaluation
            .filter(|evaluation| evaluation.root == reaction)
            .map(|evaluation| recipe_instruction(db, evaluation, supplies.bench))
            .unwrap_or_else(|| {
                Instruction::new(
                    Phase::Prepare,
                    format!("Prepare {} of {name}.", order.amount),
                )
            }),
        Method::Dispense(id) => dispense_instruction(db, id, order.amount),
        Method::DrawStock(_) => {
            if supplies
                .tanks
                .iter()
                .any(|tank| tank.solution.volume_of(product) >= order.amount)
            {
                Instruction::new(
                    Phase::Prepare,
                    format!(
                        "Draw {} of {name} from its tank at the ChemMaster 5000.",
                        order.amount
                    ),
                )
                .at(MachineKind::ChemMaster5000)
            } else {
                Instruction::new(
                    Phase::Fix,
                    format!(
                        "The stock tank is short of {name}. Open Orders to choose another method."
                    ),
                )
            }
        }
        Method::UseBatch(_) => Instruction::new(
            Phase::Fix,
            format!(
                "Find the batch with {} of {name}, or choose another method in Orders.",
                order.amount
            ),
        ),
        Method::Analysis => unreachable!(),
    }
}

fn choose_package(
    db: &ChemDb,
    order: &Order,
    solution: &Solution,
    in_stock: &HashSet<ContainerKind>,
    steps: &HashMap<ReagentId, u32>,
) -> Option<ContainerKind> {
    let suitable = order
        .preferred_form
        .into_iter()
        .chain([
            ContainerKind::Bottle,
            ContainerKind::BulkContainer,
            ContainerKind::Syringe,
            ContainerKind::Pill,
            ContainerKind::Patch,
        ])
        .filter(|form| packaged_portion(db, order, solution, *form, steps));
    suitable
        .clone()
        .find(|form| in_stock.contains(form))
        .or_else(|| suitable.into_iter().next())
}

fn take_batch(place: VesselPlace, bench: Option<BenchWork>, amount: Units) -> Option<String> {
    let text = match place {
        VesselPlace::Reactor => match bench {
            Some(bench) if bench.collection.is_some_and(|c| c.solution.available_volume() >= amount) =>
                format!("Set Collection to {amount} and press Collect at the Synthesis Bench."),
            _ => format!("Load a clean container with room for {amount} at Collection on the Synthesis Bench."),
        },
        VesselPlace::BenchFeed(socket) => {
            let label = socket.label();
            if bench.is_some_and(|bench| bench.state.feeds[socket.index()].running) {
                format!("Stop {label} at the Synthesis Bench to recover the batch.")
            } else {
                format!("Select a clean beaker and press Return on {label} at the Synthesis Bench.")
            }
        }
        VesselPlace::BenchCollection => "Use Eject at Collection to take the batch from the Synthesis Bench.".into(),
        VesselPlace::Mounted(machine) => format!("Eject the container from the {}.", machine.label()),
        VesselPlace::Tray(_) => "Take the container out of the delivery tray.".into(),
        VesselPlace::Nearby => "Pick up the container holding the batch.".into(),
        VesselPlace::Carried | VesselPlace::Packager { .. } => return None,
    };
    Some(text)
}

fn separation_step(
    vessel: Vessel,
    bench: Option<BenchWork>,
    product: ReagentId,
    name: &str,
    amount: Units,
) -> Instruction {
    if let Some(take) = take_batch(vessel.place, bench, vessel.solution.total_volume()) {
        return Instruction::new(
            Phase::Fix,
            format!("{take} Separate {name} at the Synthesis Bench."),
        )
        .toward(vessel.destination());
    }
    if matches!(vessel.place, VesselPlace::Packager { .. }) {
        return Instruction::new(Phase::Fix, format!("Load a clean beaker and use Fill Beaker at the Packager. Take it to the Synthesis Bench to separate {name}.")).toward(vessel.destination());
    }
    let Some(bench) = bench else {
        return Instruction::new(
            Phase::Fix,
            format!("Take the mixture to the Synthesis Bench to separate {amount} of {name}."),
        )
        .at(MachineKind::SynthesisBench);
    };
    let feed = bench
        .feeds
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(index, feed)| {
            let contents = &feed?.solution;
            let present = contents.volume_of(product);
            let needed = (amount - present).clamp_non_negative();
            (!bench.state.feeds[index].running
                && contents.total_volume() == present
                && contents.available_volume() >= needed)
                .then_some((index, present, needed))
        })
        .max_by_key(|(index, present, _)| (*present, std::cmp::Reverse(*index)));
    let text = if let Some((index, _, needed)) = feed {
        let socket = [
            crate::bench::BenchSocket::FeedA,
            crate::bench::BenchSocket::FeedB,
        ][index];
        format!(
            "Use Add reagent on {} to separate {needed} of {name}.",
            socket.label()
        )
    } else {
        format!("Stop a feed and use Return to empty it into a spare container before separating {name}.")
    };
    Instruction::new(Phase::Fix, text).at(MachineKind::SynthesisBench)
}

fn recipe_instruction(
    db: &ChemDb,
    evaluation: &Evaluation,
    bench: Option<BenchWork>,
) -> Instruction {
    let reaction = db.reactions.get(evaluation.step());
    let product = evaluation.product.map_or_else(
        || product_name(db, reaction.id),
        |id| db.reagents.get(id).name.clone(),
    );
    let prepare = |text| Instruction::new(Phase::Prepare, text);
    let fix = |text| Instruction::new(Phase::Fix, text);
    let reagents = &db.reagents;
    let target = evaluation.target.map_or_else(
        || product.clone(),
        |amount| format!("{amount} of {product}"),
    );
    let staged = matches!(reaction.process, ReactionProcess::Staged);
    let separate = matches!(reaction.process, ReactionProcess::Agitated { .. });
    let catalytic = !reaction.catalysts.is_empty();
    let bench_controls = staged
        || separate
        || catalytic
        || matches!(
            evaluation.blocked_at,
            Some((_, MachineKind::SynthesisBench))
        );
    match &evaluation.status {
        Status::Reacting => {
            return Instruction::new(
                Phase::Wait,
                format!("Let the reaction finish making {product}."),
            )
        }
        Status::Formed(made) if evaluation.target.is_none_or(|target| *made >= target) => {
            return Instruction::new(Phase::Complete, format!("You have {made} of {product}. Package it at the Packager before serving a customer."))
        }
        Status::Paused { stage, blocker } => {
            if matches!(blocker, Some(chem_sim::Blocker::Catalyst(_))) && catalytic {
                return catalyst_bed_step(db, reaction, bench).unwrap_or_else(|| {
                    prepare(format!("Run a feed over the Catalyst bed to resume {stage}."))
                        .at(MachineKind::SynthesisBench)
                });
            }
            if let Some(chem_sim::Blocker::Missing(id)) = blocker {
                let name = &reagents.get(*id).name;
                let amount = evaluation
                    .inputs
                    .iter()
                    .find(|input| input.reagent == *id)
                    .and_then(|input| input.need)
                    .map_or_else(String::new, |amount| format!("{amount} of "));
                return fix(format!(
                    "Feed {amount}{name} into the Synthesis Bench to resume {stage}."
                )).at(MachineKind::SynthesisBench);
            }
            if let Some(blocker) = blocker {
                return blocker_instruction(db, *blocker, true, evaluation.blocked_at);
            }
            return prepare(format!("Resume {stage} at the Synthesis Bench."))
                .at(MachineKind::SynthesisBench);
        }
        Status::Blocked(blocker) if !catalytic || is_operating_blocker(*blocker) => {
            return blocker_instruction(db, *blocker, bench_controls, evaluation.blocked_at);
        }
        _ => {}
    }
    if catalytic {
        if let Some(bench) = bench {
            // A dry chamber or a carried mix can report a missing catalyst even
            // when the bed is correctly stocked. Read operating conditions in
            // the reactor and let actual feed flow activate the bed.
            if let (Some(reactor), Some(bed)) = (bench.reactor, bench.catalyst) {
                let adjacent: Vec<_> = bed
                    .solution
                    .iter()
                    .map(|(id, u)| (id, u, bed.solution.purity_of(id)))
                    .collect();
                if let Err(
                    blocker @ (chem_sim::Blocker::TooCold(_)
                    | chem_sim::Blocker::TooHot(_)
                    | chem_sim::Blocker::TooAcidic(_)
                    | chem_sim::Blocker::TooBasic(_)
                    | chem_sim::Blocker::Impure(_)),
                ) = reaction.limit_near(&reactor.solution, &adjacent)
                {
                    return blocker_instruction(db, blocker, true, evaluation.blocked_at);
                }
            }
            if !staged && bench.state.feeds.iter().any(|feed| feed.running) {
                if let Some(step) = catalyst_bed_step(db, reaction, Some(bench)) {
                    return step;
                }
                if !separate {
                    return feed_instruction(
                        db,
                        evaluation,
                        Some(bench),
                        &[&reaction.reactants],
                        &target,
                    );
                }
            }
        }
    }
    if let ReactionProcess::Agitated { side_a, side_b } = &reaction.process {
        if bench.is_some_and(|bench| bench.state.feeds.iter().any(|feed| feed.running)) {
            return feed_instruction(db, evaluation, bench, &[side_a, side_b], &target);
        }
    }
    let next = evaluation
        .inputs
        .iter()
        .filter(|input| input.gathered < input.need.unwrap_or(Units::from_raw(1)))
        .min_by_key(|input| !input.catalyst);
    if let Some(input) = next {
        let name = &reagents.get(input.reagent).name;
        let amount = input.need.map_or_else(String::new, |need| {
            format!("{} of ", (need - input.gathered).clamp_non_negative())
        });
        return match input.source {
            Source::Stock if reagents.get(input.reagent).dispensable && input.catalyst => {
                prepare(format!("At ChemMaster, dispense {amount}{name} into a clean beaker for the Catalyst bed."))
                    .at(MachineKind::ChemMaster5000)
            }
            Source::Stock if reagents.get(input.reagent).dispensable => {
                prepare(format!("Dispense {amount}{name} at the ChemMaster 5000."))
                    .at(MachineKind::ChemMaster5000)
            }
            Source::Stock => prepare(format!(
                "Draw {amount}{name} from its stock tank at the ChemMaster 5000."
            )).at(MachineKind::ChemMaster5000),
            Source::Mastered => {
                let destination = if input.catalyst {
                    " into a clean beaker for the Catalyst bed"
                } else {
                    ""
                };
                prepare(format!(
                    "At the ChemMaster 5000, use Mastery to dispense {amount}{name}{destination}."
                ))
                .at(MachineKind::ChemMaster5000)
            }
            Source::Grind => prepare(format!("Use the Grinder to get {amount}{name}."))
                .at(MachineKind::Grinder),
            Source::Make(_) => prepare(format!(
                "Make {amount}{name} first, then return to {product}. Use the recipe steps below."
            )),
            Source::Unknown(_) => fix(format!(
                "Study how to make {name} in the Field Manual before continuing."
            )),
            Source::Elsewhere => fix(format!("Find a source of {amount}{name} to continue.")),
        };
    }
    if catalytic {
        if let Some(step) = catalyst_bed_step(db, reaction, bench) {
            return step;
        }
        if !staged && !separate {
            return feed_instruction(db, evaluation, bench, &[&reaction.reactants], &target);
        }
    }
    if let ReactionProcess::Agitated { side_a, side_b } = &reaction.process {
        feed_instruction(db, evaluation, bench, &[side_a, side_b], &target)
    } else if staged {
        prepare(format!(
            "Use Add reagent on a feed at the Synthesis Bench to prepare the first stage of {target}."
        )).at(MachineKind::SynthesisBench)
    } else if needs_reaction_chamber(reaction) {
        prepare(format!(
            "Load the prepared mixture into the Reaction Chamber to make {target}."
        ))
        .at(MachineKind::ReactionChamber)
    } else {
        prepare(format!(
            "Combine the measured ingredients in a clean vessel to make {target}."
        ))
    }
}

fn catalyst_bed_step(
    db: &ChemDb,
    reaction: &Reaction,
    bench: Option<BenchWork>,
) -> Option<Instruction> {
    let Some(bench) = bench else {
        return Some(
            Instruction::new(
                Phase::Prepare,
                "Take the ingredients to the Synthesis Bench. Load the Catalyst bed first.",
            )
            .at(MachineKind::SynthesisBench),
        );
    };
    let bed = bench.catalyst.map(|container| &container.solution);
    if bed.is_some_and(|bed| {
        bed.iter()
            .any(|(id, _)| !reaction.catalysts.iter().any(|(wanted, _)| *wanted == id))
    }) {
        return Some(
            Instruction::new(
                Phase::Fix,
                "Use Clear bed to remove the previous catalyst before starting this batch.",
            )
            .at(MachineKind::SynthesisBench),
        );
    }
    reaction.catalysts.iter().find_map(|&(id, required)| {
        let present = bed.map_or(Units::ZERO, |bed| bed.volume_of(id));
        (present < required).then(|| {
            Instruction::new(
                Phase::Prepare,
                format!(
                    "Use Add catalyst in the Catalyst bed to pour {} of {}.",
                    required - present,
                    db.reagents.get(id).name
                ),
            )
            .at(MachineKind::SynthesisBench)
        })
    })
}

fn feed_instruction(
    db: &ChemDb,
    evaluation: &Evaluation,
    bench: Option<BenchWork>,
    sides: &[&[(ReagentId, Units)]],
    target: &str,
) -> Instruction {
    let Some(bench) = bench else {
        return Instruction::new(
            Phase::Prepare,
            "Open the Synthesis Bench with your ingredients. Use Add reagent to fill its feeds from a carried container.",
        ).at(MachineKind::SynthesisBench);
    };
    let labels = ["Feed A", "Feed B"];
    for (index, side) in sides.iter().copied().enumerate() {
        let label = labels[index];
        let feed = bench.feeds[index].map(|container| &container.solution);
        if feed.is_some_and(|feed| {
            feed.iter()
                .any(|(id, _)| !side.iter().any(|(allowed, _)| *allowed == id))
        }) {
            let text = if bench.state.feeds[index].running {
                format!("Stop {label} so you can recover its contents.")
            } else {
                format!("Select a container with room below, then use Return on {label}.")
            };
            return Instruction::new(Phase::Fix, text).at(MachineKind::SynthesisBench);
        }
        // A running feed has already begun moving its measured charge.
        if bench.state.feeds[index].running {
            continue;
        }
        for &(id, _) in side {
            let required = evaluation
                .inputs
                .iter()
                .find(|input| input.reagent == id)
                .and_then(|input| input.need);
            let present = feed.map_or(Units::ZERO, |feed| feed.volume_of(id));
            if present < required.unwrap_or(Units::from_raw(1)) {
                let name = &db.reagents.get(id).name;
                let quantity =
                    required.map_or_else(String::new, |needed| format!("{} of ", needed - present));
                return Instruction::new(
                    Phase::Prepare,
                    format!("Use Add reagent on {label} to pour {quantity}{name}."),
                )
                .at(MachineKind::SynthesisBench);
            }
        }
    }
    let open = bench.state.feeds.each_ref().map(|feed| feed.running);
    if sides.len() == 1 {
        return if open[0] {
            Instruction::new(
                Phase::Wait,
                format!("Let Feed A run over the Catalyst bed to make {target}."),
            )
        } else {
            Instruction::new(
                Phase::Prepare,
                "Open Feed A so the mixture flows over the Catalyst bed into the reactor.",
            )
            .at(MachineKind::SynthesisBench)
        };
    }
    match open {
        [true, true] => {
            Instruction::new(Phase::Wait, format!("Let both feeds run to make {target}."))
        }
        [true, false] => Instruction::new(
            Phase::Prepare,
            "Open Feed B now so both feeds run together.",
        )
        .at(MachineKind::SynthesisBench),
        [false, true] => Instruction::new(
            Phase::Prepare,
            "Open Feed A now so both feeds run together.",
        )
        .at(MachineKind::SynthesisBench),
        [false, false] => Instruction::new(
            Phase::Prepare,
            "Open Feed A and Feed B together so their streams meet in the reactor.",
        )
        .at(MachineKind::SynthesisBench),
    }
}

fn blocker_instruction(
    db: &ChemDb,
    blocker: chem_sim::Blocker,
    on_bench: bool,
    loaded: Option<(Entity, MachineKind)>,
) -> Instruction {
    use chem_sim::Blocker;
    let station = match blocker {
        Blocker::Impure(_) => Some(MachineKind::Analyzer),
        _ if on_bench => Some(MachineKind::SynthesisBench),
        _ if is_operating_blocker(blocker) => Some(MachineKind::ReactionChamber),
        _ => None,
    };
    let text = match blocker {
        Blocker::TooCold(min) if on_bench => {
            format!("Open Conditions on the Reactor and warm the mixture to at least {min}.")
        }
        Blocker::TooHot(max) if on_bench => {
            format!("Open Conditions on the Reactor and cool the mixture to {max} or lower.")
        }
        Blocker::TooCold(min) => {
            format!("Warm the mixture to at least {min} at the Reaction Chamber.")
        }
        Blocker::TooHot(max) => {
            format!("Cool the mixture to {max} or lower at the Reaction Chamber.")
        }
        Blocker::TooAcidic(min) if on_bench => format!(
            "Open Conditions on the Reactor and use Basic +1 pH to reach pH {min:.1} or higher."
        ),
        Blocker::TooBasic(max) if on_bench => format!(
            "Open Conditions on the Reactor and use Acidic -1 pH to reach pH {max:.1} or lower."
        ),
        Blocker::TooAcidic(min) => {
            format!("Use Basic buffer at the Reaction Chamber to raise the batch to pH {min:.1} or higher.")
        }
        Blocker::TooBasic(max) => {
            format!("Use Acidic buffer at the Reaction Chamber to lower the batch to pH {max:.1} or below.")
        }
        Blocker::Impure(min) => format!(
            "Purify the input at the Analyzer to at least {:.0}% before mixing.",
            min * 100.0
        ),
        Blocker::Catalyst(id) => format!(
            "Add the listed amount of {} as a catalyst.",
            db.reagents.get(id).name
        ),
        Blocker::Missing(id) => format!("Add the listed amount of {}.", db.reagents.get(id).name),
        Blocker::NoReactants => "Load the ingredients into a clean vessel.".into(),
    };
    Instruction::new(Phase::Fix, text).toward(station.map(|kind| match loaded {
        Some((entity, current)) if kind == current => Destination::Machine(entity),
        _ => Destination::Equipment(kind),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (ChemDb, Knowledge) {
        let db = ChemDb(
            chem_sim::ChemData::from_ron(
                include_str!("../../../assets/data/chem.reagents.ron"),
                include_str!("../../../assets/data/chem.reactions.ron"),
            )
            .unwrap(),
        );
        let knowledge = Knowledge::new(&db.0);
        (db, knowledge)
    }

    fn order(db: &ChemDb, key: &str, amount: i32) -> Order {
        Order {
            reagent: db.reagent(key),
            specific: true,
            minimum_purity: 0.0,
            amount: Units::whole(amount),
            plea: String::new(),
            patience: 240.0,
            waited: 0.0,
            remedy: None,
            preferred_form: None,
        }
    }

    fn request(order: &Order) -> Request<'_> {
        Request {
            key: OrderKey {
                entity: Entity::PLACEHOLDER,
                sequence: 7,
            },
            name: "Dr. Vance",
            order,
            lane: Some(DeliveryLane::Medical),
            on_hold: false,
            sample: None,
        }
    }

    #[test]
    fn a_guest_guide_follows_the_original_sample_from_pickup_to_confirmed_return() {
        use crate::analysis_reports::{
            AnalysisReport, AnalyzerSnapshot, ClippedReport, ReportOutput,
        };
        use crate::containers::ActiveHand;

        let (db, knowledge) = fixture();
        let mut request = order(&db, "water", 1);
        request.remedy = Some(Remedy::Analysis);
        let mut sample = Container::new(ContainerKind::Bottle);
        assert!(sample
            .solution
            .add(db.reagent("water"), Units::whole(4))
            .is_zero());
        let proof = AnalysisReport::measure(&sample.solution, &db, 71, 1.0, None);
        let id = SampleId(71);
        let mut app = App::new();
        app.insert_resource(db)
            .insert_resource(knowledge)
            .init_resource::<BookView>()
            .init_resource::<Readout>()
            .add_systems(Update, update);
        let world = app.world_mut();
        let player = world
            .spawn((
                LocalPlayer,
                InteractionMode::ReadingBook(None),
                ActiveHand(Hand::Right),
            ))
            .id();
        let officer = world
            .spawn((
                CrewMember {
                    name: "Officer Bex".into(),
                    role: "Security".into(),
                },
                request,
                AcceptedOrder { sequence: 1 },
                AnalysisOrder {
                    sequence: 1,
                    sample: id,
                    returned: false,
                },
                AtCounter(DeliveryLane::Public),
            ))
            .id();
        let analyzer = world.spawn(Machine::new(MachineKind::Analyzer)).id();
        let key = OrderKey {
            entity: officer,
            sequence: 1,
        };
        {
            let mut book = world.resource_mut::<BookView>();
            book.notebook.tab = Tab::Orders;
            book.notebook.order = Some(key);
        }
        app.update();
        let advice = app.world().resource::<Readout>().advice.as_ref().unwrap();
        assert_eq!(advice.choices.len(), 1);
        assert_eq!(advice.choices[0].method, Method::Analysis);
        assert!(!advice.page.requirements.contains("1u"));
        app.world_mut().resource_mut::<BookView>().notebook.goal = Some(OrderGoal {
            key,
            method: Method::Analysis,
            amount: Units::ONE,
        });
        let set_mode = |app: &mut App, mode| {
            app.world_mut().entity_mut(player).insert(mode);
        };
        set_mode(&mut app, InteractionMode::Roaming);
        let check = |app: &mut App, expected: &str, destination| {
            app.update();
            let step = app
                .world()
                .resource::<Readout>()
                .instruction
                .as_ref()
                .unwrap();
            assert!(step.text.contains(expected), "actual step: {}", step.text);
            assert_eq!(step.destination, destination);
        };

        check(
            &mut app,
            "delivery counter",
            Some(Destination::Window(DeliveryLane::Public)),
        );
        let other_player = app.world_mut().spawn_empty().id();
        let original = app
            .world_mut()
            .spawn((
                sample,
                id,
                InventorySlot {
                    owner: other_player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();
        check(&mut app, "Someone else has the original sample", None);
        app.world_mut()
            .entity_mut(original)
            .remove::<InventorySlot>();
        check(
            &mut app,
            "pick up the original sample",
            Some(Destination::Item(original)),
        );
        app.world_mut().entity_mut(original).insert(InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Right),
        });
        check(
            &mut app,
            "load it into the Analyzer",
            Some(Destination::Equipment(MachineKind::Analyzer)),
        );
        app.world_mut()
            .entity_mut(original)
            .remove::<InventorySlot>()
            .insert(InSlot(analyzer));
        check(
            &mut app,
            "Open the Analyzer",
            Some(Destination::Machine(analyzer)),
        );
        set_mode(&mut app, InteractionMode::UsingMachine(analyzer));
        check(
            &mut app,
            "Press Analyze",
            Some(Destination::Machine(analyzer)),
        );

        let mut wrong = proof.clone();
        wrong.sample = 72;
        app.world_mut()
            .entity_mut(analyzer)
            .insert(AnalyzerSnapshot {
                item: original,
                report: wrong.clone(),
            });
        check(
            &mut app,
            "Press Analyze",
            Some(Destination::Machine(analyzer)),
        );
        app.world_mut()
            .entity_mut(analyzer)
            .insert(AnalyzerSnapshot {
                item: original,
                report: proof.clone(),
            });
        check(
            &mut app,
            "Press Print Report",
            Some(Destination::Machine(analyzer)),
        );
        let paper = app
            .world_mut()
            .spawn((proof.clone(), ReportOutput(analyzer)))
            .id();
        check(
            &mut app,
            "pick up the printed report",
            Some(Destination::Item(paper)),
        );
        app.world_mut()
            .entity_mut(paper)
            .remove::<ReportOutput>()
            .insert(InventorySlot {
                owner: player,
                slot: CarrySlot::Pack(0),
            });
        check(&mut app, "Use Eject", Some(Destination::Machine(analyzer)));
        set_mode(&mut app, InteractionMode::Roaming);
        app.world_mut()
            .entity_mut(original)
            .remove::<InSlot>()
            .insert((
                InventorySlot {
                    owner: player,
                    slot: CarrySlot::Hand(Hand::Right),
                },
                ClippedReport(wrong),
            ));
        check(
            &mut app,
            "in one hand and its printed report in the other",
            None,
        );
        app.world_mut().entity_mut(paper).insert(InventorySlot {
            owner: player,
            slot: CarrySlot::Hand(Hand::Left),
        });
        check(&mut app, "Right-click to clip", None);
        app.world_mut().despawn(paper);
        app.world_mut()
            .entity_mut(original)
            .insert(ClippedReport(proof));
        app.world_mut()
            .entity_mut(player)
            .insert(ActiveHand(Hand::Left));
        check(&mut app, "in your active hand", None);
        app.world_mut()
            .entity_mut(player)
            .insert(ActiveHand(Hand::Right));
        check(
            &mut app,
            "Use E on Officer Bex",
            Some(Destination::Person(officer)),
        );
        assert_eq!(
            app.world().resource::<Readout>().phase(),
            Some(Phase::ReturnSample)
        );

        app.world_mut()
            .entity_mut(officer)
            .remove::<(Order, AcceptedOrder)>();
        check(&mut app, "no longer open", None);
        assert_eq!(
            app.world().resource::<Readout>().phase(),
            Some(Phase::Closed)
        );
        app.world_mut()
            .get_mut::<AnalysisOrder>(officer)
            .unwrap()
            .returned = true;
        check(&mut app, "Security received", None);
        assert_eq!(
            app.world().resource::<Readout>().phase(),
            Some(Phase::Returned)
        );
        app.world_mut().despawn(officer);
        check(&mut app, "Security received", None);
    }

    #[test]
    fn a_partly_formed_batch_guides_the_player_to_correct_ph_in_its_chamber() {
        use crate::containers::LoadedBy;
        use crate::recipe_focus::{evaluate_local, FocusEvaluation};

        let (db, mut knowledge) = fixture();
        let recipe = db.reactions.find("calomel").unwrap().id;
        knowledge.learn(recipe);
        let mut beaker = Container::new(ContainerKind::Beaker);
        for (name, amount) in [("calomel", 11.0), ("mercury", 9.5), ("chlorine", 9.5)] {
            assert!(beaker
                .solution
                .add_profiled(db.reagent(name), Units::from_f64(amount), 0.73, 4.98)
                .is_zero());
        }
        beaker.solution.temperature = Kelvin(403.0);

        let mut book = BookView::default();
        book.recipe_focus.focus(recipe);
        let mut app = App::new();
        app.insert_resource(db)
            .insert_resource(knowledge)
            .insert_resource(book)
            .init_resource::<Readout>()
            .init_resource::<FocusEvaluation>()
            .add_systems(Update, (evaluate_local, update).chain());
        let player = app
            .world_mut()
            .spawn((LocalPlayer, InteractionMode::Roaming))
            .id();
        let chamber = app
            .world_mut()
            .spawn(Machine::new(MachineKind::ReactionChamber))
            .id();
        let beaker = app
            .world_mut()
            .spawn((beaker, InSlot(chamber), LoadedBy(vec![player])))
            .id();

        app.update();
        let step = app
            .world()
            .resource::<Readout>()
            .instruction
            .as_ref()
            .unwrap();
        assert_eq!(step.phase, Phase::Fix);
        assert!(
            step.text.contains("Basic buffer") && step.text.contains("pH 5.0"),
            "{}",
            step.text
        );
        assert_eq!(step.destination, Some(Destination::Machine(chamber)));

        app.world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .buffer_ph(
                crate::machines::BUFFER_PH_STEP,
                crate::machines::BUFFER_PURITY_COST,
            );
        app.update();
        let step = app
            .world()
            .resource::<Readout>()
            .instruction
            .as_ref()
            .unwrap();
        assert_eq!(step.phase, Phase::Wait);
        assert_eq!(step.destination, None);

        app.world_mut()
            .get_mut::<Container>(beaker)
            .unwrap()
            .solution
            .shift_ph(5.0);
        app.update();
        let step = app
            .world()
            .resource::<Readout>()
            .instruction
            .as_ref()
            .unwrap();
        assert_eq!(step.phase, Phase::Fix);
        assert!(
            step.text.contains("Acidic buffer") && step.text.contains("pH 10.0"),
            "{}",
            step.text
        );
        assert_eq!(step.destination, Some(Destination::Machine(chamber)));
    }

    #[test]
    fn one_mixed_source_is_ready_to_add_to_both_fixed_feeds() {
        use crate::recipe_focus::{evaluate, Observed, RecipeFocus};
        let (db, mut knowledge) = fixture();
        knowledge.unlock_all(&db.0);
        let recipe = db.reactions.find("potassium_iodide").unwrap();
        let potassium = db.reagent("potassium");
        let iodine = db.reagent("iodine");
        let amount = Units::whole(10);
        let mut beaker = Container::new(ContainerKind::Beaker);
        let _ = beaker.solution.add(potassium, amount);
        let _ = beaker.solution.add(iodine, amount);
        let mut evaluation = evaluate(
            &db,
            &knowledge,
            RecipeFocus {
                root: Some(recipe.id),
                pinned: None,
            },
            &[Observed {
                solution: &beaker.solution,
                activation: None,
                machine: None,
                open: false,
                nearby: &[],
                stock: false,
            }],
        )
        .unwrap();
        for input in &mut evaluation.inputs {
            input.need = Some(amount);
        }
        assert_eq!(evaluation.status, Status::Combined);
        assert!(recipe_instruction(&db, &evaluation, None)
            .text
            .contains("carried container"));
        let mut a = Container::new(ContainerKind::LargeBeaker);
        let mut b = Container::new(ContainerKind::LargeBeaker);
        let state = crate::bench::BenchState::default();
        let next = |a: &Container, b: &Container| {
            recipe_instruction(
                &db,
                &evaluation,
                Some(BenchWork {
                    state: &state,
                    feeds: [Some(a), Some(b)],
                    reactor: None,
                    catalyst: None,
                    collection: None,
                }),
            )
            .text
        };
        assert!(next(&a, &b).contains("Feed A to pour 10u of Potassium"));
        let _ = a.solution.add(potassium, amount);
        assert!(next(&a, &b).contains("Feed B to pour 10u of Iodine"));
        let _ = b.solution.add(iodine, amount);
        assert!(next(&a, &b).starts_with("Open Feed A and Feed B together"));
    }

    #[test]
    fn recommends_visible_batches_then_stock_and_recorded_methods() {
        let (db, knowledge) = fixture();
        let steps = db.synthesis_steps();
        let wanted = order(&db, "dylovene", 20);
        let id = wanted.reagent;
        let mut supplies = Supplies::default();

        let advice = advise(&db, &knowledge, request(&wanted), &supplies, &steps);
        assert!(matches!(advice.choices[0].method, Method::Recipe(_, product) if product == id));

        let mut tank = Container::new(ContainerKind::StockTank);
        tank.solution = product_solution(&db, id, Units::whole(30), 0.98);
        supplies.tanks.push(&tank);
        let advice = advise(&db, &knowledge, request(&wanted), &supplies, &steps);
        assert_eq!(advice.choices[0].method, Method::DrawStock(id));

        let batch = product_solution(&db, id, wanted.amount, 0.98);
        supplies.vessels.push(Vessel {
            solution: &batch,
            kind: ContainerKind::Bottle,
            place: VesselPlace::Carried,
            machine: None,
        });
        let advice = advise(&db, &knowledge, request(&wanted), &supplies, &steps);
        assert_eq!(advice.choices[0].method, Method::UseBatch(id));

        let raw = order(&db, "oxygen", 10);
        let advice = advise(&db, &knowledge, request(&raw), &supplies, &steps);
        assert_eq!(advice.choices[0].method, Method::Dispense(raw.reagent));
    }

    #[test]
    fn mastery_dispensing_is_offered_only_at_sufficient_calibration() {
        let (db, mut knowledge) = fixture();
        let mut wanted = order(&db, "bicaridine", 10);
        let product = wanted.reagent;
        knowledge.learn(db.reactions.find("bicaridine").unwrap().id);
        knowledge.mastery.made_recipes.insert("bicaridine".into());
        for _ in 0..5 {
            knowledge.credit_mastery(
                &db,
                [product],
                crate::knowledge::mastery::Contribution::Order,
            );
        }
        let supplies = Supplies::default();
        let steps = db.synthesis_steps();
        wanted.minimum_purity = knowledge.dispense_purity();
        let advice = advise(&db, &knowledge, request(&wanted), &supplies, &steps);
        assert_eq!(advice.choices[0].method, Method::Dispense(product));
        assert!(dispense_instruction(&db, product, wanted.amount)
            .text
            .contains("Mastery tab"));

        wanted.minimum_purity += 0.01;
        let advice = advise(&db, &knowledge, request(&wanted), &supplies, &steps);
        assert!(advice
            .choices
            .iter()
            .all(|choice| choice.method != Method::Dispense(product)));
    }

    #[test]
    fn a_locked_exact_recipe_only_offers_to_study() {
        let (db, knowledge) = fixture();
        let order = order(&db, "dermaline", 10);
        let advice = advise(
            &db,
            &knowledge,
            request(&order),
            &Supplies::default(),
            &HashMap::new(),
        );
        assert!(advice.choices.is_empty());
        assert_eq!(
            advice.study,
            Some(db.reactions.find("dermaline").unwrap().id)
        );
        let note = advice.missing.unwrap();
        assert!(note.contains("record a method"), "{note}");
        assert!(!note.contains("Oxygen"), "{note}");
    }

    #[test]
    fn guide_follows_a_valid_batch_through_packager_and_to_the_medical_window() {
        let (db, _) = fixture();
        let mut order = order(&db, "dylovene", 20);
        order.minimum_purity = 0.9;
        let id = order.reagent;
        let mixture = product_solution(&db, id, Units::whole(30), 0.95);
        let dose = product_solution(&db, id, order.amount, 0.95);
        let mut supplies = Supplies {
            forms: HashSet::from([ContainerKind::Bottle]),
            ..default()
        };
        let next = |supplies: &Supplies| {
            order_instruction(
                &db,
                request(&order),
                Method::UseBatch(id),
                None,
                supplies,
                &[],
                &HashMap::new(),
            )
        };
        supplies.vessels.push(Vessel {
            solution: &mixture,
            kind: ContainerKind::Beaker,
            place: VesselPlace::Carried,
            machine: None,
        });
        assert!(next(&supplies)
            .text
            .contains("Load the batch into the Packager"));
        assert_eq!(
            next(&supplies).destination,
            Some(Destination::Equipment(MachineKind::Packager))
        );
        let packager = Entity::from_raw_u32(31).unwrap();
        supplies.vessels[0].place = VesselPlace::Mounted(MachineKind::Packager);
        supplies.vessels[0].machine = Some(packager);
        assert!(next(&supplies).text.contains("Pour into vessel"));
        assert_eq!(
            next(&supplies).destination,
            Some(Destination::Machine(packager))
        );
        supplies.vessels[0].place = VesselPlace::Packager { filling: false };
        assert!(next(&supplies).text.contains("Select Bottle and 20u"));
        supplies.vessels[0].place = VesselPlace::Carried;
        supplies.vessels[0].machine = None;
        supplies.vessels.push(Vessel {
            solution: &dose,
            kind: ContainerKind::Bottle,
            place: VesselPlace::Carried,
            machine: None,
        });
        let deliver = next(&supplies);
        assert_eq!(deliver.phase, Phase::Deliver);
        assert_eq!(
            deliver.destination,
            Some(Destination::Window(DeliveryLane::Medical))
        );
        assert!(
            deliver.text.contains("Medical Delivery Window"),
            "{}",
            deliver.text
        );
    }

    #[test]
    fn unsuitable_preference_does_not_block_a_valid_container_and_bad_batch_is_rejected() {
        let (db, _) = fixture();
        let mut order = order(&db, "dylovene", 20);
        order.preferred_form = Some(ContainerKind::Syringe);
        order.minimum_purity = 0.95;
        let id = order.reagent;
        let good = product_solution(&db, id, order.amount, 1.0);
        let impure = product_solution(&db, id, order.amount, 0.65);
        let mut supplies = Supplies {
            forms: HashSet::from([ContainerKind::Syringe, ContainerKind::Bottle]),
            ..default()
        };
        let next = |supplies: &Supplies| {
            order_instruction(
                &db,
                request(&order),
                Method::UseBatch(id),
                None,
                supplies,
                &[],
                &HashMap::new(),
            )
        };
        supplies.vessels.push(Vessel {
            solution: &good,
            kind: ContainerKind::Beaker,
            place: VesselPlace::Carried,
            machine: None,
        });
        assert_eq!(next(&supplies).phase, Phase::Package);
        assert!(next(&supplies).text.contains("bottle"));
        supplies.forms.remove(&ContainerKind::Bottle);
        assert!(next(&supplies).text.contains("Restock bottle"));
        supplies.vessels[0].kind = ContainerKind::Bottle;
        assert_eq!(next(&supplies).phase, Phase::Deliver);
        supplies.vessels[0].solution = &impure;
        let fix = next(&supplies);
        assert_eq!(fix.phase, Phase::Fix);
        assert!(fix.text.contains("95%"), "{}", fix.text);
    }

    #[test]
    fn the_order_guide_recovers_a_separated_reagent_from_the_bench() {
        use crate::bench::BenchSocket;
        let (db, _) = fixture();
        let order = order(&db, "dylovene", 20);
        let mut mixed = product_solution(&db, order.reagent, order.amount, 1.0);
        let _ = mixed.set_max_volume(ContainerKind::Beaker.capacity());
        assert!(mixed.add(db.reagent("water"), order.amount).is_zero());
        let isolated = product_solution(&db, order.reagent, order.amount, 1.0);
        let next = |supplies: &Supplies| {
            order_instruction(
                &db,
                request(&order),
                Method::UseBatch(order.reagent),
                None,
                supplies,
                &[],
                &HashMap::new(),
            )
        };
        let mut supplies = Supplies {
            forms: HashSet::from([ContainerKind::Bottle]),
            vessels: vec![Vessel {
                solution: &mixed,
                kind: ContainerKind::Beaker,
                place: VesselPlace::Mounted(MachineKind::ChemMaster5000),
                machine: None,
            }],
            ..default()
        };
        let recover = next(&supplies);
        assert_eq!(recover.phase, Phase::Fix);
        assert!(
            recover.text.contains("Eject")
                && recover
                    .text
                    .contains("Separate Dylovene at the Synthesis Bench")
        );
        supplies.vessels[0].place = VesselPlace::Carried;
        let a = Container::new(ContainerKind::LargeBeaker);
        let state = crate::bench::BenchState::default();
        supplies.bench = Some(BenchWork {
            state: &state,
            feeds: [Some(&a), None],
            reactor: None,
            catalyst: None,
            collection: None,
        });
        assert!(next(&supplies)
            .text
            .contains("Add reagent on Feed A to separate 20u of Dylovene"));
        supplies.vessels.push(Vessel {
            solution: &isolated,
            kind: ContainerKind::LargeBeaker,
            place: VesselPlace::BenchFeed(BenchSocket::FeedA),
            machine: None,
        });
        assert!(next(&supplies).text.contains("Return on Feed A"));
    }

    #[test]
    fn helbital_defaults_to_measured_copper_in_the_catalyst_bed_then_feed_a() {
        use crate::recipe_focus::{evaluate, Observed, RecipeFocus};
        let (db, mut knowledge) = fixture();
        knowledge.unlock_all(&db.0);
        let reaction = db.reactions.find("helbital").unwrap();
        let copper = db.reagent("copper");
        let mut reactants = Solution::unbounded();
        for &(id, _) in &reaction.reactants {
            let _ = reactants.add(id, Units::whole(5));
        }
        let mut catalyst = Solution::unbounded();
        let _ = catalyst.add(copper, Units::ONE);
        let observed = [&reactants, &catalyst].map(|solution| Observed {
            solution,
            activation: None,
            machine: None,
            open: false,
            nearby: &[],
            stock: false,
        });
        let mut evaluation = evaluate(
            &db,
            &knowledge,
            RecipeFocus {
                root: Some(reaction.id),
                pinned: None,
            },
            &observed,
        )
        .unwrap();
        for input in &mut evaluation.inputs {
            input.need = Some(if input.catalyst {
                Units::ONE
            } else {
                Units::whole(5)
            });
        }
        assert!(recipe_instruction(&db, &evaluation, None)
            .text
            .contains("Load the Catalyst bed first"));
        let state = crate::bench::BenchState::default();
        let mut a = Container::new(ContainerKind::LargeBeaker);
        let mut bed = Container::new(ContainerKind::Beaker);
        let next = |bed: &Container, a: &Container| {
            recipe_instruction(
                &db,
                &evaluation,
                Some(BenchWork {
                    state: &state,
                    feeds: [Some(a), None],
                    reactor: None,
                    catalyst: Some(bed),
                    collection: None,
                }),
            )
        };
        assert!(
            next(&bed, &a).text.contains("Add catalyst")
                && next(&bed, &a).text.contains("1u of Copper")
        );
        bed.solution = catalyst;
        assert!(next(&bed, &a).text.contains("Add reagent on Feed A"));
        a.solution = reactants;
        assert!(next(&bed, &a).text.contains("Open Feed A"));
    }

    #[test]
    fn replacing_an_accepted_order_cannot_reuse_the_old_guide() {
        let mut app = App::new();
        super::super::super::design_preview::resources(&mut app);
        super::super::super::design_preview::prepare(&mut app, "mixing-start");
        let world = app.world_mut();
        let order = order(world.resource::<ChemDb>(), "oxygen", 10);
        let reagent = order.reagent;
        let entity = world
            .spawn((
                CrewMember {
                    name: "Alex".into(),
                    role: "Cargo".into(),
                },
                order,
                AcceptedOrder { sequence: 1 },
            ))
            .id();
        world.resource_mut::<BookView>().notebook.goal = Some(OrderGoal {
            key: OrderKey {
                entity,
                sequence: 1,
            },
            method: Method::Dispense(reagent),
            amount: Units::whole(10),
        });
        app.update();
        assert_eq!(
            app.world().resource::<Readout>().phase(),
            Some(Phase::Prepare)
        );
        // The authority can finish the old order while this player is at their bench.
        app.world_mut()
            .entity_mut(entity)
            .insert(AcceptedOrder { sequence: 2 });
        app.update();
        assert_eq!(
            app.world().resource::<Readout>().phase(),
            Some(Phase::Closed)
        );
        assert_eq!(
            app.world().resource::<BookView>().matching_order(|key| {
                app.world()
                    .get::<AcceptedOrder>(key.entity)
                    .is_some_and(|order| order.sequence == key.sequence)
            }),
            None,
            "the Full Book and instrument previews must also release the old order"
        );
    }
}
